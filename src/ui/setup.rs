//! Setting up: the microphone test, and trying a dictation inside the setup card.

use super::main_window::{choice, model, pages};
use crate::audio::{self, Recorder, Source};
use crate::{dictation, platform, prefs};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// Odd while the microphone test runs. Each start and stop moves it on, which ends the test before it.
static TEST: AtomicU32 = AtomicU32::new(0);

pub fn listening() -> bool {
    TEST.load(Ordering::Relaxed) % 2 == 1
}

/// Shows your voice from the chosen microphone. Nothing is kept. Only on the main thread.
pub fn listen(on: bool) {
    let now = following(TEST.load(Ordering::Relaxed), on);
    TEST.store(now, Ordering::Relaxed);
    pages(|api| api.set_heard(false));
    if !on {
        return;
    }
    super::home::touched(true);
    std::thread::spawn(move || {
        let found = audio::input_devices();
        pages(move |api| api.set_microphones(model(std::iter::once(choice("", "Same as the system")).chain(found.iter().map(|d| choice(d.as_str(), d.as_str()))).collect())));
        let mut mic = Recorder::default();
        if let Err(e) = mic.start(Source::Microphone(prefs::get().microphone)) {
            return super::toast("Couldn't use the microphone", &e);
        }
        let (mut last, mut heard) = (vec![], false);
        while TEST.load(Ordering::Relaxed) == now {
            last.extend(mic.drain());
            let old = last.len().saturating_sub(audio::RATE as usize);
            last.drain(..old);
            if !heard && audio::has_speech(&last) {
                heard = true;
                pages(|api| api.set_heard(true));
            }
            if let Some((level, bands)) = mic.heard() {
                super::hear(level, bands);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        mic.stop();
    });
}

fn following(t: u32, on: bool) -> u32 {
    if (t % 2 == 1) == on { t.wrapping_add(2) } else { t.wrapping_add(1) }
}

/// Holding the key on screen is the same as holding the real one.
pub fn hold(down: bool) {
    std::thread::spawn(move || if down { dictation::start(None, None) } else { dictation::stop() });
}

/// While setting up, types what you just said into the card. True when that's where it belongs: Murmur itself is in
/// front, so there's nowhere to paste it.
pub fn wrote(text: &str) -> bool {
    if prefs::get().onboarded {
        return false;
    }
    let letters: Vec<char> = text.trim().chars().collect();
    let each = if platform::reduce_motion() { letters.len() } else { letters.len().div_ceil(45) }.max(1);
    let show = move |n: usize| {
        let so_far: String = letters.iter().take(n).collect();
        pages(move |api| api.set_tried(so_far.into()));
        n < letters.len()
    };
    // The first letters go now, so the card never thinks it heard nothing.
    if show(each) {
        std::thread::spawn(move || {
            let mut n = each;
            while show(n) {
                std::thread::sleep(Duration::from_millis(16));
                n += each;
            }
        });
    }
    prefs::is_preview() || platform::foreground_app().is_some_and(|a| a.pid == std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_microphone_test_ends_the_one_before() {
        for t in [0, 1, 2, 7, u32::MAX] {
            for on in [true, false] {
                assert_eq!(following(t, on) % 2 == 1, on, "{t} {on}");
                assert_ne!(following(t, on), t);
            }
        }
    }
}
