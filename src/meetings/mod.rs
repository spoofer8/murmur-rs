//! Meetings: records your microphone and the call, then transcribes, tells speakers apart and writes notes.

pub mod detect;
pub mod live;
pub mod notes;
pub mod notion;
pub mod store;
mod tracks;

use crate::audio::{files, Recorder, Source, RATE};
use crate::engine::{self, models};
use crate::{prefs, ui};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use store::{Line, Record};
use tracks::{pieces, Piece, Track, Writer};

/// Four hours: a recording someone forgot about.
const LONGEST: Duration = Duration::from_secs(4 * 3600);

#[derive(Clone, Debug, PartialEq)]
pub struct Now {
    pub id: String,
    pub app: String,
    pub title: String,
    pub since: Instant,
}

struct Live {
    now: Now,
    /// Started for a call, so it stops when the call does.
    for_call: bool,
    stop: Sender<bool>, // true keeps the recording
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);
/// What's happening to a meeting after it was recorded: (id, "Transcribing 40%").
static WORKING: Mutex<Option<(String, String)>> = Mutex::new(None);
static BUSY: Mutex<()> = Mutex::new(());
/// How often Stop was pressed. Work that sees it change gives up.
static STOPS: AtomicU32 = AtomicU32::new(0);

pub fn recording() -> Option<Now> {
    LIVE.lock().unwrap().as_ref().map(|l| l.now.clone())
}

pub fn working() -> Option<(String, String)> {
    WORKING.lock().unwrap().clone()
}

fn stage(id: &str, text: &str) {
    *WORKING.lock().unwrap() = (!text.is_empty()).then(|| (id.to_string(), text.to_string()));
    ui::meetings_changed();
}

/// Starts recording. `app` is the call app, or "" for a meeting in the room.
pub fn start(app: &str, title: &str, for_call: bool) {
    let mut live = LIVE.lock().unwrap();
    if live.is_some() {
        return;
    }
    let record = Record::new(app, if title.is_empty() { "Meeting" } else { title });
    let since = Instant::now();
    let (stop, stopped) = channel();
    let now = Now { id: record.id.clone(), app: app.into(), title: record.title.clone(), since };
    *live = Some(Live { now, for_call, stop });
    drop(live);
    std::thread::spawn(move || {
        let kept = record_until(&record, since, stopped);
        let now = LIVE.lock().unwrap().take().map(|l| l.now);
        ui::meetings_changed();
        match kept {
            Err(e) => ui::toast("Couldn't record the meeting", &e),
            Ok(None) => store::delete(&record.id),
            Ok(Some(warnings)) => {
                // Take over a new title, or notes typed while it was recording.
                let mut r = store::find(&record.id).unwrap_or(record);
                r.title = now.map_or(r.title, |n| n.title);
                r.seconds = since.elapsed().as_secs();
                r.warnings = warnings;
                store::save(&r);
                process(&r.id);
            }
        }
    });
    ui::meetings_changed();
}

/// Records both sides to disk. Returns None when the recording was thrown away.
fn record_until(record: &Record, since: Instant, stopped: std::sync::mpsc::Receiver<bool>) -> Result<Option<Vec<String>>, String> {
    let [mic_file, call_file] = record.tracks();
    let mut warnings = vec![];
    let mut open = |source: Source, file: &std::path::Path, what: &str| -> Result<Option<(Recorder, Writer)>, String> {
        let mut r = Recorder::default();
        match r.start(source) {
            Ok(()) => Ok(Some((r, Writer::new(file, since).map_err(|e| format!("Couldn't write the recording: {e}"))?))),
            Err(e) => {
                log::warn!("{what}: {e}");
                warnings.push(format!("{what} wasn't recorded. {e}"));
                Ok(None)
            }
        }
    };
    let mic = open(Source::Microphone(prefs::get().microphone), &mic_file, "Your microphone")?;
    let call = open(Source::Speakers, &call_file, "The other side of the call")?;
    let mut parts: Vec<_> = [mic, call].into_iter().collect();
    if parts.iter().all(Option::is_none) {
        return Err(warnings.join(" "));
    }
    // Saved from the start: after a crash it shows up as a meeting you can still transcribe.
    store::save(&Record { failed: true, error: Some("Murmur stopped before this meeting was finished.".into()), ..record.clone() });
    ui::meetings_changed();
    log::info!("recording a meeting");
    live::follow(record);
    let keep = loop {
        let end = stopped.recv_timeout(Duration::from_millis(500));
        for (r, w) in parts.iter_mut().flatten() {
            w.add(&r.drain()).map_err(|e| format!("Couldn't write the recording: {e}"))?;
        }
        match end {
            Err(RecvTimeoutError::Timeout) if since.elapsed() < LONGEST => {}
            Err(_) => break true,
            Ok(keep) => break keep,
        }
    };
    for (i, part) in parts.iter_mut().enumerate() {
        if let Some((r, w)) = part {
            w.add(&r.stop()).map_err(|e| format!("Couldn't write the recording: {e}"))?;
            if !w.heard() && i == 0 {
                warnings.push("Your microphone was silent the whole time.".into());
            }
        }
    }
    Ok(keep.then_some(warnings))
}

pub fn stop(keep: bool) {
    if let Some(l) = LIVE.lock().unwrap().as_ref() {
        let _ = l.stop.send(keep);
    }
}

fn call_ended(app: &str) {
    let mine = LIVE.lock().unwrap().as_ref().is_some_and(|l| l.for_call && l.now.app == app);
    if mine {
        log::info!("the {app} call ended");
        stop(true);
    }
}

/// Renames a meeting, also while it's being recorded.
pub fn rename(id: &str, title: &str) {
    let title = title.trim();
    if title.is_empty() {
        return;
    }
    if let Some(l) = LIVE.lock().unwrap().as_mut().filter(|l| l.now.id == id) {
        l.now.title = title.into();
    }
    change(id, |r| r.title = title.into());
}

pub fn change(id: &str, f: impl FnOnce(&mut Record)) {
    if let Some(mut r) = store::find(id) {
        f(&mut r);
        store::save(&r);
    }
}

/// Adds an audio or video file as a meeting.
pub fn import(path: std::path::PathBuf) {
    std::thread::spawn(move || {
        let title = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let mut r = Record::new("", &title);
        match files::read(&path).and_then(|x| tracks::save(&r.tracks()[1], &x).map(|_| x.len())) {
            Err(e) => ui::toast("Couldn't open that file", &e),
            Ok(samples) => {
                r.seconds = samples as u64 / RATE as u64;
                store::save(&r);
                process(&r.id);
            }
        }
    });
}

pub fn cancel_processing() {
    STOPS.fetch_add(1, Ordering::Relaxed);
}

fn stops() -> u32 {
    STOPS.load(Ordering::Relaxed)
}

/// Transcribes a recorded meeting and writes its notes. Meetings wait their turn.
pub fn process(id: &str) {
    let id = id.to_string();
    std::thread::spawn(move || {
        let _turn = BUSY.lock().unwrap();
        let Some(mut r) = store::find(&id) else { return };
        r.failed = false;
        r.error = None;
        if let Err(e) = transcribe(&mut r) {
            log::error!("meeting: {e}");
            r.failed = true;
            r.error = Some(e.clone());
            ui::toast("Couldn't transcribe the meeting", &e);
        }
        store::save(&r);
        if !r.failed && !r.transcript().is_empty() && prefs::get().meetings.notes != "none" {
            stage(&id, "Writing notes");
            let template = prefs::get().meetings.template;
            match write_notes(&mut r, &template) {
                Ok(()) => ui::toast_open("Your notes are ready", &r.title, "meetings"),
                Err(e) => {
                    log::error!("notes: {e}");
                    r.warnings.push(format!("The notes weren't written. {e}"));
                    ui::toast("Couldn't write the notes", &e);
                }
            }
            store::save(&r);
        }
        stage(&id, "");
        engine::schedule_unload();
    });
}

fn write_notes(r: &mut Record, template: &str) -> Result<(), String> {
    let text = notes::write(r, template)?;
    r.write_notes(&text)?;
    r.notes_model = Some(notes::writer_name());
    r.notes_template = Some(store::template(template).name);
    Ok(())
}

/// Writes the notes again, with another template or model.
pub fn rewrite_notes(id: &str, template: &str) {
    let (id, template) = (id.to_string(), template.to_string());
    std::thread::spawn(move || {
        let _turn = BUSY.lock().unwrap();
        let Some(mut r) = store::find(&id) else { return };
        stage(&id, "Writing notes");
        match write_notes(&mut r, &template) {
            Ok(()) => store::save(&r),
            Err(e) => {
                log::error!("notes: {e}");
                ui::toast("Couldn't write the notes", &e);
            }
        }
        stage(&id, "");
        engine::schedule_unload();
    });
}

fn transcribe(r: &mut Record) -> Result<(), String> {
    let p = prefs::get().meetings;
    if let Some(problem) = engine::missing(&p.voice_model) {
        return Err(problem);
    }
    let (started, stops_before) = (Instant::now(), stops());
    let [mic, call] = r.tracks();
    stage(&r.id, "Preparing");
    let mix = store::folder("recordings").join(r.stem() + ".opus");
    if mic.exists() || call.exists() {
        tracks::mix(&mic, &call, &mix)?;
        r.audio_path = Some(mix);
    } else if let Some(audio) = r.audio_path.as_ref().filter(|a| a.exists()) {
        // Transcribing an older meeting again: only the mix is left.
        tracks::save(&call, &files::read(audio)?)?;
    } else {
        return Err("This meeting's audio is gone.".into());
    }
    if p.cancel_echo {
        if let Err(e) = tracks::cancel_echo(&mic, &call) {
            log::warn!("echo: {e}");
        }
    }
    let mut turns = vec![];
    if p.identify_speakers && models::SORTFORMER.is_installed() && Track::open(&call).is_some() {
        stage(&r.id, "Telling speakers apart");
        turns = engine::diarize(&call).unwrap_or_else(|e| {
            log::warn!("{e}");
            r.warnings.push("Speakers couldn't be told apart.".into());
            vec![]
        });
    }
    let mut work: Vec<(Piece, bool)> = vec![];
    let (mut mine, mut theirs) = (Track::open(&mic), Track::open(&call));
    work.extend(mine.iter_mut().flat_map(|t| pieces(t, 0, &[])).map(|p| (p, true)));
    work.extend(theirs.iter_mut().flat_map(|t| pieces(t, 0, &turns)).map(|p| (p, false)));
    work.sort_by_key(|(p, _)| p.from);
    let mut order: Vec<i32> = vec![];
    let mut out: Vec<Line> = vec![];
    let vocabulary = crate::data::Store::settings().vocabulary;
    for (i, (piece, me)) in work.iter().enumerate() {
        if stops() != stops_before {
            return Err("Stopped. Your recording is kept, so you can try again.".into());
        }
        stage(&r.id, &format!("Transcribing {}%", i * 100 / work.len()));
        let track = if *me { mine.as_mut() } else { theirs.as_mut() };
        let audio = crate::audio::normalize(&track.unwrap().read(piece.from, piece.to - piece.from));
        let text = engine::transcribe(&p.voice_model, &audio, &p.language, &vocabulary)?;
        if text.trim().is_empty() {
            continue;
        }
        let who = match piece.who {
            _ if *me => "Me".to_string(),
            None => "Speaker".into(),
            Some(n) => {
                if !order.contains(&n) {
                    order.push(n);
                }
                format!("Speaker {}", order.iter().position(|o| *o == n).unwrap() + 1)
            }
        };
        let at = piece.from as u64 / RATE as u64;
        match out.last_mut() {
            // The same person carrying on is the same line, up to a paragraph.
            Some(l) if l.who == who && l.text.len() < 400 && i > 0 && piece.from.saturating_sub(work[i - 1].0.to) < 2 * RATE as usize => {
                l.text = format!("{} {}", l.text, text.trim());
            }
            _ => out.push(Line { at, who, text: text.trim().into() }),
        }
    }
    if out.is_empty() {
        r.warnings.push("Nobody was heard speaking.".into());
    }
    r.write_transcript(&out.iter().map(|l| l.to_string() + "\n").collect::<String>())?;
    log::info!("transcribed a {} s meeting in {:.1} s", r.seconds, started.elapsed().as_secs_f32());
    for t in [mic, call] {
        let _ = std::fs::remove_file(t);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::tests::spoken;

    /// Needs the downloaded models; see `engine::tests`.
    #[test]
    #[ignore]
    fn real_meeting() {
        let talk = [
            ("Samantha", "Good morning everyone. Shall we start with the budget for next year? I would like to agree a number today."),
            ("Me", "Good morning. I looked at the figures last night, and I think forty thousand pounds is realistic."),
            ("Rishi", "I agree with forty thousand, but only if we cut the travel costs and hire one more engineer in March."),
            ("Samantha", "That sounds sensible. Let us decide on forty thousand then. Who can write the job advert?"),
            ("Me", "I will write the job advert and send it to everyone by Thursday."),
            ("Rishi", "Great. We still do not know whether the office lease will be renewed. Can someone ask the landlord?"),
            ("Samantha", "I will ask the landlord, and we will talk again next Monday."),
        ];
        let (mut mic, mut call) = (vec![], vec![]);
        for (who, text) in talk {
            let x = spoken(text, if who == "Me" { "Daniel" } else { who });
            let quiet = vec![0f32; x.len()];
            let (a, b) = if who == "Me" { (&x, &quiet) } else { (&quiet, &x) };
            mic.extend(a);
            call.extend(b);
            mic.extend([0f32; 9_600]);
            call.extend([0f32; 9_600]);
        }
        // The call plays out loud and leaks into the microphone 60 ms later.
        for i in 960..mic.len() {
            mic[i] += call[i - 960] * 0.25;
        }
        let mut r = Record::new("Zoom", "Budget meeting");
        r.seconds = mic.len() as u64 / 16_000;
        let [m, c] = r.tracks();
        tracks::save(&m, &mic).unwrap();
        tracks::save(&c, &call).unwrap();
        let t = Instant::now();
        transcribe(&mut r).unwrap();
        println!("{} s of meeting transcribed in {:.1} s\n{}", r.seconds, t.elapsed().as_secs_f32(), r.transcript());
        assert_eq!(r.speakers(), ["Speaker 1", "Me", "Speaker 2"]);
        assert!(r.tracks().iter().all(|t| !t.exists()) && r.audio_path.as_ref().unwrap().exists());
        r.rename_speaker("Speaker 2", "Rishi").unwrap();
        for template in ["summary", "actions", "email"] {
            let t = Instant::now();
            write_notes(&mut r, template).unwrap();
            println!("---- {template} ({:.1} s)\n{}", t.elapsed().as_secs_f32(), r.notes());
        }
        println!("---- question\n{}", notes::ask(&r, "Who is writing the job advert, and by when?", &[]).unwrap());
        store::save(&r);
        assert_eq!(store::search("landlord").iter().filter(|h| h.record.id == r.id).count(), 1);
        store::delete(&r.id);
        assert!(store::find(&r.id).is_none() && !r.audio_path.unwrap().exists());
        engine::unload_all();
    }
}
