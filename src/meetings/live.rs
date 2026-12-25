//! What's been said so far, while a meeting is still going. It's read from the recording on disk, a few
//! seconds behind. The finished transcript is made again from the whole recording afterwards.

use super::store::{Line, Record};
use super::tracks::{pieces, Track};
use crate::audio::{normalize, RATE};
use crate::engine::{self, models};
use crate::{prefs, ui};
use std::sync::Mutex;
use std::time::Duration;

static LINES: Mutex<Vec<Line>> = Mutex::new(Vec::new());

pub fn lines() -> Vec<Line> {
    LINES.lock().unwrap().clone()
}

/// Follows a recording until it ends.
pub fn follow(r: &Record) {
    LINES.lock().unwrap().clear();
    let (id, [mic, call]) = (r.id.clone(), r.tracks());
    std::thread::spawn(move || {
        // The call first, so your microphone can be checked against it for echo.
        let mut sides = [(call, "Speaker", 0), (mic, "Me", 0)];
        while super::recording().is_some_and(|n| n.id == id) {
            std::thread::sleep(Duration::from_secs(2));
            // Looked at each time, so it can be switched on in the middle of a meeting.
            // During a game it waits, and catches up afterwards.
            if !prefs::get().meetings.live_transcript || !models::PARAKEET.is_installed() || engine::game().is_some() {
                continue;
            }
            for (file, who, done) in &mut sides {
                let Some(mut track) = Track::open(file) else { continue };
                if let Err(e) = catch_up(&mut track, who, done) {
                    return log::warn!("live transcript: {e}");
                }
            }
        }
    });
}

/// Transcribes the sentences finished since `done`.
fn catch_up(track: &mut Track, who: &str, done: &mut usize) -> Result<(), String> {
    const SECOND: usize = RATE as usize;
    let found = pieces(track, *done, &[]);
    if found.is_empty() {
        // Only silence. The last second may be the start of a word.
        *done = (*done).max(track.len.saturating_sub(SECOND));
    }
    for p in found {
        if p.to + SECOND > track.len {
            break; // still talking
        }
        *done = p.to;
        let audio = normalize(&track.read(p.from, p.to - p.from));
        let text = engine::transcribe(models::PARAKEET.id, &audio, &prefs::get().meetings.language, &[])?;
        let mut lines = LINES.lock().unwrap();
        let at = (p.from / SECOND) as u64;
        let echo = who == "Me" && prefs::get().meetings.cancel_echo;
        if text.trim().is_empty() || echo && is_echo(&text, lines.iter().filter(|l| l.who != "Me" && l.at + 30 > at)) {
            continue;
        }
        // The two sides are read in turn, so a line can belong before the last one.
        let i = lines.partition_point(|l| l.at <= at);
        lines.insert(i, Line { at, who: who.into(), text: text.trim().into() });
        drop(lines);
        ui::live_lines_changed();
    }
    Ok(())
}

/// Whether your microphone only picked up what the others just said through the speakers.
fn is_echo<'a>(text: &str, heard: impl Iterator<Item = &'a Line>) -> bool {
    let words = |s: &str| -> Vec<String> { s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(Into::into).collect() };
    let heard: Vec<String> = heard.flat_map(|l| words(&l.text)).collect();
    let mine = words(text);
    mine.iter().filter(|w| heard.contains(w)).count() * 10 >= mine.len() * 7
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_out_echo_but_not_answers() {
        let said = [Line { at: 3, who: "Speaker".into(), text: "Who can write the job advert?".into() }];
        assert!(is_echo("who can write the job adverts", said.iter()));
        assert!(!is_echo("I will write the job advert and send it by Thursday.", said.iter()));
        assert!(!is_echo("Good morning.", [].iter()));
    }
}
