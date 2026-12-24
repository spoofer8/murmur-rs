//! Capture to 16 kHz mono (a microphone, or what the speakers play), the level envelope behind the
//! waveform, and the speech checks. Recordings are stored as Ogg Opus.

pub mod cues;
pub mod files;
pub mod opus;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const RATE: u32 = 16_000;

/// 0…1 loudness of a slice: RMS in dBFS mapped from −55…−10 dB.
pub fn level(x: &[f32]) -> f32 {
    if x.is_empty() {
        return 0.0;
    }
    let rms = (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
    ((20.0 * rms.max(1e-7).log10() + 55.0) / 45.0).clamp(0.0, 1.0)
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// Drops leading/trailing audio quieter than `threshold` (RMS over 20 ms frames), keeping 200 ms of padding.
pub fn trim_silence(x: &[f32]) -> Vec<f32> {
    let frame = (RATE as usize) / 50;
    let pad = (RATE as usize) / 5;
    if x.len() <= frame * 2 {
        return x.to_vec();
    }
    let loud = |i: usize| rms(&x[i..(i + frame).min(x.len())]) > 0.01;
    let first = (0..x.len()).step_by(frame).find(|&i| loud(i));
    let last = (0..x.len()).step_by(frame).rev().find(|&i| loud(i));
    match (first, last) {
        (Some(f), Some(l)) => x[f.saturating_sub(pad)..(l + frame + pad).min(x.len())].to_vec(),
        _ => x.to_vec(),
    }
}

/// At least 250 ms of 20 ms frames that stand out as speech: above 0.01 RMS, or for a quiet
/// microphone above 0.002 RMS and 4× its own background level. Speech models hallucinate
/// ("Thank you.") on near-silence, so silent recordings never reach them.
pub fn has_speech(x: &[f32]) -> bool {
    let frame = (RATE as usize) / 50;
    let mut frames: Vec<f32> = x.chunks_exact(frame).map(rms).collect();
    if frames.is_empty() {
        return false;
    }
    let loud = |t: f32, f: &[f32]| f.iter().filter(|r| **r > t).count() as f64 * 0.02 >= 0.25;
    if loud(0.01, &frames) {
        return true;
    }
    let all = frames.clone();
    frames.sort_by(f32::total_cmp);
    let floor = frames[frames.len() / 5];
    loud((floor * 4.0).max(0.002), &all)
}

/// Scales so the peak sits at −1 dBFS (only amplifies quiet recordings, up to 10×).
pub fn normalize(x: &[f32]) -> Vec<f32> {
    let peak = peak(x);
    if peak <= 1e-4 {
        return x.to_vec();
    }
    let gain = (0.89 / peak).min(10.0);
    if gain > 1.0 { x.iter().map(|v| v * gain).collect() } else { x.to_vec() }
}

// MARK: pitch bands

pub const BANDS: usize = 20;
const WINDOW: usize = 512; // 32 ms

/// How loud each pitch band is, 0…1, from 100 Hz to 6 kHz: what the visualizers move to.
pub fn bands(x: &[f32]) -> [f32; BANDS] {
    let mut out = [0.0; BANDS];
    let Some(x) = x.len().checked_sub(WINDOW).map(|from| &x[from..]) else { return out };
    // A plain radix-2 Fourier transform.
    let turn = |k: usize, n: usize| (-std::f32::consts::TAU * k as f32 / n as f32).sin_cos();
    let mut f: Vec<(f32, f32)> = (0..WINDOW).map(|i| {
        let from = i.reverse_bits() >> (usize::BITS - WINDOW.trailing_zeros());
        (x[from] * (0.5 + 0.5 * turn(from, WINDOW).1 * -1.0), 0.0)
    }).collect();
    let mut n = 2;
    while n <= WINDOW {
        for block in f.chunks_exact_mut(n) {
            let (a, b) = block.split_at_mut(n / 2);
            for k in 0..n / 2 {
                let (sin, cos) = turn(k, n);
                let t = (b[k].0 * cos - b[k].1 * sin, b[k].0 * sin + b[k].1 * cos);
                (a[k], b[k]) = ((a[k].0 + t.0, a[k].1 + t.1), (a[k].0 - t.0, a[k].1 - t.1));
            }
        }
        n *= 2;
    }
    let bin = |hz: f32| (hz * WINDOW as f32 / RATE as f32) as usize;
    let mut from = bin(100.0);
    for (i, b) in out.iter_mut().enumerate() {
        let hz = 100.0 * 60f32.powf((i + 1) as f32 / BANDS as f32);
        let to = bin(hz).max(from + 1);
        let power = f[from..to].iter().map(|c| c.0 * c.0 + c.1 * c.1).fold(0.0, f32::max).sqrt() * 4.0 / WINDOW as f32;
        // High notes are quieter in speech, so they're lifted to be seen.
        let lift = 14.0 * i as f32 / BANDS as f32;
        *b = ((20.0 * power.max(1e-7).log10() + lift + 62.0) / 48.0).clamp(0.0, 1.0);
        from = to;
    }
    out
}

// MARK: level meter

/// 100 Hz loudness envelope for the waveforms: fast attack so every syllable shows, slower release.
#[derive(Default)]
pub struct LevelMeter {
    pending: Vec<f32>,
    env: f32,
    frames: Vec<f32>,
    /// The last moment of sound, for its pitch.
    recent: Vec<f32>,
}

impl LevelMeter {
    pub const FRAME: usize = 160; // 10 ms at 16 kHz

    pub fn push(&mut self, samples: &[f32]) {
        self.pending.extend_from_slice(samples);
        self.recent.extend_from_slice(samples);
        self.recent.drain(..self.recent.len().saturating_sub(WINDOW));
        let mut used = 0;
        while self.pending.len() - used >= Self::FRAME {
            let l = level(&self.pending[used..used + Self::FRAME]);
            self.env += (l - self.env) * if l > self.env { 0.6 } else { 0.18 };
            self.frames.push(self.env);
            used += Self::FRAME;
        }
        self.pending.drain(..used);
    }

    /// Envelope frames since the last call.
    pub fn take(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.frames)
    }
}

// MARK: recorder

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// A microphone by name; "" is the system default.
    Microphone(String),
    /// Everything the default speakers play.
    Speakers,
}

#[derive(Default)]
struct Shared {
    samples: Vec<f32>,
    /// Samples already handed out and dropped by `drain`.
    drained: usize,
    meter: LevelMeter,
    resampler: Resampler,
    /// Set when the device stopped or changed format and has to be opened again.
    broken: bool,
}

/// The system can hold an audio call for as long as a permission question is unanswered.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);

enum Cmd {
    Start(Source, Sender<Result<String, String>>),
    Stop(Sender<()>),
}

/// Records one source, mixed to mono and resampled to 16 kHz as it arrives. The device is opened, run and
/// closed on one long-lived thread: on Windows the audio session belongs to the thread that opened it.
/// The device is only open while recording.
pub struct Recorder {
    tx: Sender<Cmd>,
    shared: Arc<Mutex<Shared>>,
    pub device_name: String,
}

impl Default for Recorder {
    fn default() -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (tx, rx) = std::sync::mpsc::channel();
        let for_thread = shared.clone();
        std::thread::Builder::new().name("audio".into()).spawn(move || run(rx, for_thread)).expect("audio thread");
        Recorder { tx, shared, device_name: String::new() }
    }
}

fn run(rx: Receiver<Cmd>, shared: Arc<Mutex<Shared>>) {
    // Held only to keep the device open; replacing it closes the previous one.
    let mut open_now: Option<(cpal::Stream, Source)> = None;
    loop {
        let cmd = match &open_now {
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(_) => rx.recv_timeout(Duration::from_millis(250)),
        };
        match cmd {
            Ok(Cmd::Start(source, reply)) => {
                open_now = None;
                *shared.lock().unwrap() = Shared::default();
                let _ = reply.send(open(&shared, &source).map(|(stream, name)| {
                    open_now = Some((stream, source));
                    name
                }));
            }
            Ok(Cmd::Stop(reply)) => {
                open_now = None;
                let _ = reply.send(());
            }
            Err(RecvTimeoutError::Timeout) => {
                // AirPods switch to their call profile when the microphone opens, which ends the stream.
                // Open the device again and carry on with what was already recorded.
                let broken = std::mem::take(&mut shared.lock().unwrap().broken);
                if let (true, Some((_, source))) = (broken, open_now.as_ref()) {
                    let source = source.clone();
                    match open(&shared, &source) {
                        Ok((stream, name)) => {
                            log::info!("reopened {name:?} after it changed");
                            open_now = Some((stream, source));
                        }
                        Err(e) => {
                            log::warn!("{source:?}: {e}; trying again");
                            shared.lock().unwrap().broken = true;
                        }
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

pub fn input_devices() -> Vec<String> {
    let names = cpal::default_host().input_devices().map(|it| it.filter_map(|d| d.description().ok().map(|x| x.name().to_string())).collect());
    names.unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn touch(source: Source) {
    let mut r = Recorder::default();
    if r.start(source).is_ok() {
        std::thread::sleep(Duration::from_millis(300));
        r.stop();
    }
}

/// Opens and closes the default microphone, so macOS asks for permission.
#[cfg(target_os = "macos")]
pub fn touch_microphone() {
    touch(Source::Microphone(String::new()));
}

/// The same for recording calls.
#[cfg(target_os = "macos")]
pub fn touch_speakers() {
    touch(Source::Speakers);
}

/// Averages the channels and resamples to 16 kHz. Averaging over each step (instead of picking points)
/// keeps high frequencies from folding back into speech.
#[derive(Default)]
struct Resampler {
    sum: f32,
    weight: f32,
}

impl Resampler {
    fn push(&mut self, frames: impl Iterator<Item = f32>, step: f32, out: &mut Vec<f32>) {
        for v in frames {
            let mut left = 1.0;
            while self.weight + left >= step {
                let part = step - self.weight;
                out.push((self.sum + v * part) / step);
                left -= part;
                self.sum = 0.0;
                self.weight = 0.0;
            }
            self.sum += v * left;
            self.weight += left;
        }
    }
}

pub fn resample(mono: &[f32], rate: u32) -> Vec<f32> {
    if rate == RATE {
        return mono.to_vec();
    }
    let mut out = Vec::with_capacity((mono.len() as u64 * RATE as u64 / rate as u64) as usize + 1);
    Resampler::default().push(mono.iter().copied(), rate as f32 / RATE as f32, &mut out);
    out
}

/// Opens and starts a device. Runs on the audio thread.
fn open(shared: &Arc<Mutex<Shared>>, source: &Source) -> Result<(cpal::Stream, String), String> {
    let host = cpal::default_host();
    let name_of = |d: &cpal::Device| d.description().map(|x| x.name().to_string()).unwrap_or_default();
    let (device, config) = match source {
        // Opening the output device for input records what it plays, on Mac and Windows alike.
        Source::Speakers => {
            let d = host.default_output_device().ok_or("No speakers found.")?;
            let c = d.default_output_config();
            (d, c)
        }
        Source::Microphone(name) => {
            let chosen = host.input_devices().ok().filter(|_| !name.is_empty()).and_then(|mut all| all.find(|d| name_of(d) == *name));
            let d = chosen.or_else(|| host.default_input_device()).ok_or("No microphone found.")?;
            let c = d.default_input_config();
            (d, c)
        }
    };
    let name = name_of(&device);
    let supported = config.map_err(|e| format!("{name} isn't available: {e}"))?;
    let channels = supported.channels().max(1) as usize;
    let step = supported.sample_rate() as f32 / RATE as f32;
    log::info!("{source:?} {name:?}: {} Hz, {channels} ch, {:?}", supported.sample_rate(), supported.sample_format());
    shared.lock().unwrap().resampler = Resampler::default();
    let (sink, failed) = (shared.clone(), shared.clone());
    let on_error = move |e: cpal::Error| {
        use cpal::ErrorKind::*;
        log::warn!("audio device: {e}");
        if matches!(e.kind(), DeviceChanged | DeviceNotAvailable | StreamInvalidated | HostUnavailable) {
            failed.lock().unwrap().broken = true;
        }
    };
    macro_rules! stream {
        ($t:ty, $to_f32:expr) => {{
            let mut out = Vec::new();
            let on_data = move |d: &[$t], _: &cpal::InputCallbackInfo| {
                out.clear();
                let mut s = sink.lock().unwrap();
                let mono = d.chunks_exact(channels).map(|c| c.iter().map(|v| $to_f32(*v)).sum::<f32>() / channels as f32);
                s.resampler.push(mono, step, &mut out);
                s.meter.push(&out);
                s.samples.extend_from_slice(&out);
            };
            device.build_input_stream(supported.config(), on_data, on_error, None)
        }};
    }
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => stream!(f32, |v: f32| v),
        cpal::SampleFormat::I16 => stream!(i16, |v: i16| v as f32 / 32_768.0),
        cpal::SampleFormat::I32 => stream!(i32, |v: i32| v as f32 / 2_147_483_648.0),
        cpal::SampleFormat::I24 => stream!(cpal::I24, |v: cpal::I24| v.inner() as f32 / 8_388_608.0),
        f => return Err(format!("{name} uses an unsupported format ({f:?}).")),
    };
    let stream = stream.map_err(|e| format!("Couldn't open {name}: {e}"))?;
    stream.play().map_err(|e| format!("Couldn't start {name}: {e}"))?;
    Ok((stream, name))
}

impl Recorder {
    pub fn start(&mut self, source: Source) -> Result<(), String> {
        #[cfg(debug_assertions)]
        if let (Source::Microphone(_), Some(file)) = (&source, std::env::var_os("MURMUR_FAKE_MIC")) {
            return self.start_fake(files::read(file.as_ref())?);
        }
        let (reply, rx) = std::sync::mpsc::channel();
        self.tx.send(Cmd::Start(source, reply)).map_err(|e| e.to_string())?;
        match rx.recv_timeout(ANSWER_LIMIT) {
            Ok(opened) => self.device_name = opened?,
            Err(_) => {
                // Leave the stuck thread behind; it closes the device if it ever gets it open.
                *self = Recorder::default();
                return Err("The system's audio isn't responding. Check for a permission question waiting on screen.".into());
            }
        }
        Ok(())
    }

    /// Debug builds only: plays a file into the recorder at normal speed, to test without making a sound.
    #[cfg(debug_assertions)]
    fn start_fake(&mut self, samples: Vec<f32>) -> Result<(), String> {
        *self.shared.lock().unwrap() = Shared::default();
        self.device_name = "Test file".into();
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            for (i, c) in samples.chunks(480).enumerate() {
                std::thread::sleep((started + Duration::from_millis(30 * (i as u64 + 1))).saturating_duration_since(std::time::Instant::now()));
                let mut s = shared.lock().unwrap();
                s.meter.push(c);
                s.samples.extend_from_slice(c);
            }
        });
        Ok(())
    }

    /// Stops and returns everything recorded and not yet drained.
    pub fn stop(&mut self) -> Vec<f32> {
        let (reply, rx) = std::sync::mpsc::channel();
        let stopped = self.tx.send(Cmd::Stop(reply)).is_ok() && rx.recv_timeout(ANSWER_LIMIT).is_ok();
        let samples = std::mem::take(&mut self.shared.lock().unwrap().samples);
        if !stopped {
            log::warn!("{:?} didn't close in time", self.device_name);
            *self = Recorder::default();
        }
        samples
    }

    /// Samples from position `from` (counted since the start), without removing them.
    pub fn since(&self, from: usize) -> Vec<f32> {
        let s = self.shared.lock().unwrap();
        s.samples[from.saturating_sub(s.drained).min(s.samples.len())..].to_vec()
    }

    /// Takes what has been recorded so far, so hours of audio never sit in memory.
    pub fn drain(&self) -> Vec<f32> {
        let mut s = self.shared.lock().unwrap();
        s.drained += s.samples.len();
        std::mem::take(&mut s.samples)
    }

    /// How loud it has been since the last call, and the pitch bands right now. None when nothing new came in.
    pub fn heard(&self) -> Option<(f32, [f32; BANDS])> {
        let mut s = self.shared.lock().unwrap();
        let level = s.meter.take().into_iter().reduce(f32::max)?;
        let recent = s.meter.recent.clone();
        drop(s);
        Some((level, bands(&recent)))
    }
}

pub fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0f32, |m, v| m.max(v.abs()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_meter_envelope() {
        let mut m = LevelMeter::default();
        let silence = vec![0f32; 8_000];
        let loud: Vec<f32> = (0..3_200).map(|i| (i as f32 * 0.3).sin() * 0.5).collect();
        for c in silence.chunks(1_234) {
            m.push(c);
        }
        m.push(&loud);
        m.push(&silence);
        let v = m.take();
        assert_eq!(v.len(), (8_000 + 3_200 + 8_000) / 160);
        assert!(v[52] > 0.7, "loud within 30 ms of onset");
        assert!(v[70] > 0.5, "still falling one frame after it stops");
        assert!(v[94] < 0.1, "gone within ~250 ms");
    }

    #[test]
    fn finds_the_pitch() {
        let tone = |hz: f32| (0..800).map(|i| (i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin() * 0.3).collect::<Vec<_>>();
        let loudest = |x: &[f32]| bands(x).iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        let (low, mid, high) = (loudest(&tone(200.0)), loudest(&tone(1_000.0)), loudest(&tone(4_000.0)));
        assert!(low < mid && mid < high, "{low} {mid} {high}");
        assert!(bands(&tone(1_000.0))[mid] > 0.8);
        assert!(bands(&tone(1_000.0))[19] < 0.2, "a pure tone stays in its own band");
        assert_eq!(bands(&[0.0; 600]), [0.0; BANDS]);
        assert_eq!(bands(&[0.5; 10]), [0.0; BANDS], "too short to tell");
    }

    #[test]
    fn trim_and_speech() {
        let mut x = vec![0f32; 16_000];
        x.extend((0..8_000).map(|i| (i as f32 * 0.2).sin() * 0.3));
        x.extend(vec![0f32; 16_000]);
        assert!(has_speech(&x));
        let t = trim_silence(&x);
        assert!(t.len() < 8_000 + 2 * 3_200 + 400 && t.len() >= 8_000);
        assert!(!has_speech(&vec![0.001; 32_000]));
        // A quiet microphone: speech at RMS ~0.005 over a 0.0005 background.
        let mut q: Vec<f32> = (0..16_000).map(|i| (i as f32 * 1.7).sin() * 0.0007).collect();
        q.extend((0..8_000).map(|i| (i as f32 * 0.2).sin() * 0.007));
        assert!(has_speech(&q));
        // Steady background noise alone isn't speech.
        assert!(!has_speech(&(0..32_000).map(|i| (i as f32 * 1.7).sin() * 0.004).collect::<Vec<f32>>()));
    }

    #[test]
    fn resamples_any_rate_without_drift() {
        for rate in [48_000u32, 44_100, 24_000, 16_000, 8_000] {
            let tone: Vec<f32> = (0..rate * 2).map(|i| (i as f32 / rate as f32 * 300.0 * std::f32::consts::TAU).sin()).collect();
            let y = resample(&tone, rate);
            assert!((y.len() as i64 - 32_000).abs() < 40, "{rate}: {}", y.len());
            assert!(peak(&y) > 0.95, "{rate}");
        }
        // Split across callbacks gives the same result as all at once.
        let x: Vec<f32> = (0..44_100).map(|i| (i as f32 * 0.05).sin()).collect();
        let (mut r, mut out) = (Resampler::default(), vec![]);
        for c in x.chunks(441) {
            r.push(c.iter().copied(), 44_100.0 / 16_000.0, &mut out);
        }
        assert_eq!(out, resample(&x, 44_100));
    }

    /// Records 2 s from the default microphone and the speakers. Run by hand.
    #[test]
    #[ignore]
    fn records_from_real_devices() {
        for source in [Source::Microphone(String::new()), Source::Speakers] {
            let mut r = Recorder::default();
            r.start(source.clone()).unwrap();
            std::thread::sleep(Duration::from_secs(2));
            let x = r.stop();
            println!("{source:?} {:?}: {} samples, peak {:.4}", r.device_name, x.len(), peak(&x));
            assert!(x.len() > 24_000);
        }
    }
}
