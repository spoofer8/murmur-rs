//! Murmur's own short sounds, made in code, and playback of saved recordings.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::channel;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cue {
    Start,
    Stop,
    Done,
    Nothing,
    Error,
}

const RATE: u32 = 48_000;

/// Soft mallet notes: (start in seconds, pitch in Hz, loudness).
fn notes(cue: Cue) -> &'static [(f32, f32, f32)] {
    match cue {
        Cue::Start => &[(0.0, 587.3, 0.7), (0.07, 880.0, 0.8)],
        Cue::Stop => &[(0.0, 880.0, 0.7), (0.07, 587.3, 0.7)],
        Cue::Done => &[(0.0, 784.0, 0.7), (0.09, 1174.7, 0.6)],
        Cue::Nothing => &[(0.0, 392.0, 0.6)],
        Cue::Error => &[(0.0, 330.0, 0.8), (0.13, 262.0, 0.8)],
    }
}

fn render(cue: Cue) -> Vec<f32> {
    let list = notes(cue);
    let length = list.last().map_or(0.0, |n| n.0) + 0.28;
    let mut out = vec![0f32; (length * RATE as f32) as usize];
    for &(at, pitch, loud) in list {
        let from = (at * RATE as f32) as usize;
        for (i, v) in out[from..].iter_mut().enumerate() {
            let t = i as f32 / RATE as f32;
            let w = t * pitch * std::f32::consts::TAU;
            // A 4 ms attack avoids a click; the fourth harmonic dies first, like a struck bar.
            let env = (t / 0.004).min(1.0) * (-t * 18.0).exp() * (1.0 - t / 0.28).max(0.0);
            *v += (w.sin() + 0.18 * (w * 4.0).sin() * (-t * 30.0).exp()) * env * loud * 0.35;
        }
    }
    out
}

pub fn play(cue: Cue) {
    let p = crate::prefs::get();
    if p.sounds && p.sound_volume > 0.0 {
        std::thread::spawn(move || output(render(cue), RATE, p.sound_volume, None));
    }
}

/// Bumped to stop the recording that's playing.
static PLAYING: AtomicU64 = AtomicU64::new(0);

pub fn stop_recording() {
    PLAYING.fetch_add(1, Ordering::Relaxed);
}

/// Plays a recording until it ends or another one starts, then calls `done`.
pub fn play_recording(samples: Vec<f32>, done: impl FnOnce() + Send + 'static) {
    let turn = PLAYING.fetch_add(1, Ordering::Relaxed) + 1;
    std::thread::spawn(move || {
        output(samples, super::RATE, 1.0, Some(turn));
        if PLAYING.load(Ordering::Relaxed) == turn {
            done();
        }
    });
}

/// Plays mono samples on the default speakers and returns when they've finished.
fn output(samples: Vec<f32>, rate: u32, volume: f32, turn: Option<u64>) {
    let Some(device) = cpal::default_host().default_output_device() else { return };
    let Ok(config) = device.default_output_config() else { return };
    let (channels, step) = (config.channels().max(1) as usize, rate as f64 / config.sample_rate() as f64);
    let length = Duration::from_secs_f64(samples.len() as f64 / rate as f64);
    let (tx, rx) = channel();
    let mut at = 0f64;
    let write = move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
        let stopped = turn.is_some_and(|t| PLAYING.load(Ordering::Relaxed) != t);
        for frame in out.chunks_mut(channels) {
            let i = at as usize;
            let v = if stopped { 0.0 } else { samples.get(i).map_or(0.0, |a| a + (samples.get(i + 1).unwrap_or(&0.0) - a) * at.fract() as f32) };
            frame.fill(v * volume);
            at += step;
        }
        if stopped || at as usize > samples.len() {
            let _ = tx.send(());
        }
    };
    // cpal hands out f32 on macOS and in Windows' shared mode.
    match device.build_output_stream(config.config(), write, |e| log::warn!("speakers: {e}"), None) {
        Ok(stream) if stream.play().is_ok() => {
            let _ = rx.recv_timeout(length + Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(60)); // let the last buffer reach the speakers
        }
        Ok(_) => {}
        Err(e) => log::warn!("couldn't play a sound: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_are_short_and_never_clip() {
        for c in [Cue::Start, Cue::Stop, Cue::Done, Cue::Nothing, Cue::Error] {
            let x = render(c);
            let peak = crate::audio::peak(&x);
            assert!((0.1..0.8).contains(&peak), "{c:?} {peak}");
            assert!(x.len() < RATE as usize / 2 && x.last().unwrap().abs() < 0.001, "{c:?} ends in silence");
        }
    }
}
