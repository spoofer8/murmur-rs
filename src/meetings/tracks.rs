//! The two halves of a call on disk (your microphone, everyone else) as raw 16 kHz 16-bit audio. Written as
//! the call goes on, so hours of audio never sit in memory and a crash loses nothing.

use crate::audio::{opus::Encoder, RATE};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Instant;

pub struct Writer {
    file: File,
    written: u64,
    started: Instant,
    heard: bool,
}

impl Writer {
    pub fn new(path: &Path, started: Instant) -> std::io::Result<Writer> {
        Ok(Writer { file: File::create(path)?, written: 0, started, heard: false })
    }

    /// Adds what was recorded since the last call. A device that went away, or Windows speakers with nothing
    /// playing, leave a hole; it's filled with silence so both halves stay in step.
    pub fn add(&mut self, samples: &[f32]) -> std::io::Result<()> {
        let now = (self.started.elapsed().as_secs_f64() * RATE as f64) as u64;
        let hole = now.saturating_sub(self.written + samples.len() as u64);
        if hole > RATE as u64 / 2 {
            self.append(&vec![0.0; hole as usize])?;
        }
        self.heard |= samples.iter().any(|v| *v != 0.0);
        self.append(samples)
    }

    fn append(&mut self, samples: &[f32]) -> std::io::Result<()> {
        self.written += samples.len() as u64;
        self.file.write_all(&to_bytes(samples))
    }

    /// False when the device only ever sent pure silence.
    pub fn heard(&self) -> bool {
        self.heard
    }
}

fn to_bytes(samples: &[f32]) -> Vec<u8> {
    samples.iter().flat_map(|v| ((v.clamp(-1.0, 1.0) * 32_767.0) as i16).to_le_bytes()).collect()
}

pub struct Track {
    file: File,
    pub len: usize,
}

impl Track {
    pub fn open(path: &Path) -> Option<Track> {
        let file = File::open(path).ok()?;
        let len = file.metadata().ok()?.len() as usize / 2;
        (len > 0).then_some(Track { file, len })
    }

    /// `n` samples from `from`, padded with silence past the end.
    pub fn read(&mut self, from: usize, n: usize) -> Vec<f32> {
        let mut bytes = Vec::with_capacity(n * 2);
        if self.file.seek(SeekFrom::Start(from as u64 * 2)).is_ok() {
            let _ = (&mut self.file).take(n as u64 * 2).read_to_end(&mut bytes);
        }
        let mut out: Vec<f32> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0).collect();
        out.resize(n, 0.0);
        out
    }
}

pub fn save(path: &Path, samples: &[f32]) -> Result<(), String> {
    std::fs::write(path, to_bytes(samples)).map_err(|e| e.to_string())
}

const BLOCK: usize = RATE as usize; // one second

/// Takes the other side out of your microphone when the call played through the speakers.
pub fn cancel_echo(mic: &Path, call: &Path) -> Result<(), String> {
    use sonora::{config::EchoCanceller, AudioProcessing, Config, StreamConfig};
    let (Some(mut m), Some(mut c)) = (Track::open(mic), Track::open(call)) else { return Ok(()) };
    let shape = StreamConfig::new(RATE, 1);
    let config = Config { echo_canceller: Some(EchoCanceller::default()), ..Default::default() };
    let mut aec = AudioProcessing::builder().config(config).capture_config(shape).render_config(shape).build();
    let cleaned = mic.with_extension("tmp");
    let mut out = BufWriter::new(File::create(&cleaned).map_err(|e| e.to_string())?);
    const STEP: usize = RATE as usize / 100;
    let mut frame = [0f32; STEP];
    for at in (0..m.len).step_by(BLOCK) {
        let (mine, theirs) = (m.read(at, BLOCK), c.read(at, BLOCK));
        for (a, b) in mine.chunks_exact(STEP).zip(theirs.chunks_exact(STEP)) {
            aec.process_render_f32(&[b], &mut [&mut frame]).map_err(|e| format!("{e:?}"))?;
            aec.process_capture_f32(&[a], &mut [&mut frame]).map_err(|e| format!("{e:?}"))?;
            out.write_all(&to_bytes(&frame)).map_err(|e| e.to_string())?;
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    std::fs::rename(&cleaned, mic).map_err(|e| e.to_string())
}

/// Both halves in one small audio file to listen back to.
pub fn mix(mic: &Path, call: &Path, to: &Path) -> Result<(), String> {
    let (mut a, mut b) = (Track::open(mic), Track::open(call));
    let len = a.as_ref().map_or(0, |t| t.len).max(b.as_ref().map_or(0, |t| t.len));
    let mut out = Encoder::new(BufWriter::new(File::create(to).map_err(|e| e.to_string())?))?;
    for at in (0..len).step_by(BLOCK) {
        let n = BLOCK.min(len - at);
        let mut x = a.as_mut().map_or_else(|| vec![0.0; n], |t| t.read(at, n));
        if let Some(t) = b.as_mut() {
            x.iter_mut().zip(t.read(at, n)).for_each(|(v, w)| *v = (*v + w).clamp(-1.0, 1.0));
        }
        out.push(&x)?;
    }
    out.finish()
}

/// A stretch of speech in samples, and who said it (None: not told apart).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Piece {
    pub from: usize,
    pub to: usize,
    pub who: Option<i32>,
}

const FRAME: usize = RATE as usize / 50; // 20 ms
const LONGEST: usize = 28 * 50;

/// Finds where someone is speaking and splits it into pieces a voice model can take: at pauses, where the
/// speaker changes (`turns`, in milliseconds), and at the quietest moment of anything too long. Looks from
/// `start` on.
pub fn pieces(track: &mut Track, start: usize, turns: &[(i64, i64, i32)]) -> Vec<Piece> {
    let mut loud = Vec::with_capacity(track.len.saturating_sub(start) / FRAME + 1);
    for at in (start..track.len).step_by(BLOCK) {
        loud.extend(track.read(at, BLOCK).chunks_exact(FRAME).map(|f| (f.iter().map(|v| v * v).sum::<f32>() / FRAME as f32).sqrt()));
    }
    split(&loud, turns).into_iter().map(|p| Piece { from: start + p.from * FRAME, to: (start + p.to * FRAME).min(track.len), who: p.who }).filter(|p| p.from < p.to).collect()
}

fn split(loud: &[f32], turns: &[(i64, i64, i32)]) -> Vec<Piece> {
    let mut sorted: Vec<f32> = loud.iter().copied().filter(|v| *v > 1e-5).collect();
    sorted.sort_by(f32::total_cmp);
    let floor = sorted.get(sorted.len() / 10).copied().unwrap_or(0.0);
    let limit = (floor * 3.0).clamp(0.0015, 0.015);
    // Speech with pauses under 0.7 s is one stretch; anything under 0.2 s is a click or a cough.
    let mut stretches: Vec<(usize, usize, usize)> = vec![];
    for (i, _) in loud.iter().enumerate().filter(|(_, v)| **v > limit) {
        match stretches.last_mut() {
            Some(s) if i - s.1 <= 35 => (s.1, s.2) = (i + 1, s.2 + 1),
            _ => stretches.push((i, i + 1, 1)),
        }
    }
    let mut turns: Vec<_> = turns.iter().map(|t| (t.0 as usize / 20, t.1 as usize / 20, t.2)).collect();
    turns.sort();
    let mut out: Vec<Piece> = vec![];
    for (from, to, _) in stretches.into_iter().filter(|s| s.2 >= 10) {
        let first = out.len();
        let (mut who, mut next) = (None, 0);
        for i in from..to {
            while next < turns.len() && turns[next].1 <= i {
                next += 1;
            }
            // Between turns the last speaker keeps the floor, so no words are lost.
            who = turns[next..].iter().take_while(|t| t.0 <= i).find(|t| t.1 > i).map(|t| t.2).or(who);
            match out[first..].last_mut() {
                Some(p) if p.who == who || p.who.is_none() => (p.to, p.who) = (i + 1, who),
                _ => out.push(Piece { from: i, to: i + 1, who }),
            }
        }
        // A sliver under 0.4 s isn't a change of speaker.
        let mut i = first;
        while i < out.len() {
            if out.len() - first > 1 && out[i].to - out[i].from < 20 {
                let p = out.remove(i);
                if i > first {
                    out[i - 1].to = p.to;
                } else {
                    out[i].from = p.from;
                }
            } else {
                i += 1;
            }
        }
        // A little room around the words, where there is any.
        out[first].from = from.saturating_sub(8);
        out.last_mut().unwrap().to = (to + 8).min(loud.len());
    }
    let mut short = vec![];
    for mut p in out {
        while p.to - p.from > LONGEST {
            let cut = (p.from + LONGEST - 400..p.from + LONGEST).min_by(|a, b| loud[*a].total_cmp(&loud[*b])).unwrap();
            short.push(Piece { to: cut, ..p });
            p.from = cut;
        }
        short.push(p);
    }
    short
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loudness(parts: &[(usize, f32)]) -> Vec<f32> {
        parts.iter().flat_map(|&(n, v)| std::iter::repeat_n(v, n)).collect()
    }

    #[test]
    fn splits_at_pauses_speakers_and_length() {
        // 2 s quiet, 4 s speech, 0.4 s pause, 2 s speech, 2 s quiet, a click, quiet, 60 s speech.
        let l = loudness(&[(100, 0.0004), (200, 0.1), (20, 0.0004), (100, 0.1), (100, 0.0004), (2, 0.5), (100, 0.0004), (3000, 0.1)]);
        let p = split(&l, &[]);
        assert_eq!((p[0].from, p[0].to), (92, 428), "a short pause doesn't split");
        assert!(p[1..].iter().all(|p| p.to - p.from <= LONGEST) && p.len() >= 4, "{p:?}");
        assert_eq!(p[1].from, 614, "the click is ignored");
        assert!(p.windows(2).skip(1).all(|w| w[0].to == w[1].from), "nothing is lost between cuts");
        // Two speakers in one stretch, with a gap between their turns and a sliver of a third.
        let two = split(&l[..430], &[(2_000, 4_000, 1), (4_200, 4_300, 3), (4_400, 8_400, 2)]);
        assert_eq!(two.iter().map(|p| p.who).collect::<Vec<_>>(), [Some(1), Some(2)], "{two:?}");
        assert_eq!(two[0].to, two[1].from);
        assert!(split(&loudness(&[(500, 0.0)]), &[]).is_empty());
    }

    #[test]
    fn echo_is_removed_and_your_voice_kept() {
        let d = std::env::temp_dir().join(format!("murmur-aec-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (mic, call) = (d.join("mic.pcm"), d.join("call.pcm"));
        let mut seed = 7u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as f32 / 65_536.0 - 0.5
        };
        // Speech-like bursts from the other side; the microphone hears them 40 ms later, at a third.
        let theirs: Vec<f32> = (0..160_000).map(|i| if i / 6_000 % 2 == 0 { noise() * 0.5 } else { 0.0 }).collect();
        let echo: Vec<f32> = (0..160_000).map(|i| if i < 640 { 0.0 } else { theirs[i - 640] * 0.33 }).collect();
        save(&call, &theirs).unwrap();
        save(&mic, &echo).unwrap();
        cancel_echo(&mic, &call).unwrap();
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let left = Track::open(&mic).unwrap().read(80_000, 80_000);
        assert!(rms(&left) < rms(&echo[80_000..]) * 0.1, "echo {} → {}", rms(&echo[80_000..]), rms(&left));
        // With nothing playing, your own voice comes through.
        let voice: Vec<f32> = (0..160_000).map(|i| (i as f32 * 0.1).sin() * 0.2).collect();
        save(&call, &vec![0.0; 160_000]).unwrap();
        save(&mic, &voice).unwrap();
        cancel_echo(&mic, &call).unwrap();
        let kept = Track::open(&mic).unwrap().read(80_000, 80_000);
        assert!(rms(&kept) > rms(&voice) * 0.7, "{}", rms(&kept));
        mix(&mic, &call, &d.join("mix.opus")).unwrap();
        let heard = crate::audio::files::read(&d.join("mix.opus")).unwrap();
        assert_eq!(heard.len(), 160_000);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn holes_are_filled_with_silence() {
        let f = std::env::temp_dir().join(format!("murmur-hole-{}.pcm", std::process::id()));
        let mut w = Writer::new(&f, Instant::now() - std::time::Duration::from_secs(3)).unwrap();
        w.add(&[0.5; 1_600]).unwrap();
        let mut t = Track::open(&f).unwrap();
        assert!((48_000..49_000).contains(&t.len), "{}", t.len);
        assert_eq!(t.read(1_000, 1)[0], 0.0);
        assert!(t.read(t.len - 100, 1)[0] > 0.4);
        std::fs::remove_file(f).unwrap();
    }
}
