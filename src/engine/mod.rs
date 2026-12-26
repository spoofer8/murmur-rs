//! Owns the local models: they load when a dictation needs them and are freed after a few idle minutes.
//! Both engines are separate processes, so "freed" means the memory really goes back to the system.

pub mod deepgram;
pub mod llm;
pub mod models;
pub mod transcribe;
pub mod worker;

use models::{Model, NEMOTRON, TINY_AYA};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use worker::{Request, Worker};

static VOICE: Mutex<Option<Worker>> = Mutex::new(None);
static LLM: Mutex<Option<llm::Server>> = Mutex::new(None);
/// Bumped by every use; a pending unload only runs if nothing used the models since.
static USES: AtomicU64 = AtomicU64::new(0);

/// The folder with the bundled `transcribe` and `llama` engines.
pub fn dir() -> &'static Path {
    static DIR: LazyLock<PathBuf> = LazyLock::new(|| {
        if let Some(d) = std::env::var_os("MURMUR_ENGINES") {
            return d.into();
        }
        let exe = std::env::current_exe().unwrap_or_default();
        let here = exe.parent().unwrap_or(Path::new("."));
        if cfg!(target_os = "macos") { here.join("../Frameworks") } else { here.join("engines") }
    });
    &DIR
}

/// Keeps helper processes from flashing a console window on Windows.
pub fn no_window(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(cmd, 0x0800_0000);
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Runs one request on the voice helper, starting it if needed and once more if it had died.
fn voice(req: &Request, samples: &[f32]) -> Result<worker::Reply, String> {
    USES.fetch_add(1, Ordering::Relaxed);
    let mut slot = VOICE.lock().unwrap();
    for attempt in 0..2 {
        if !slot.as_mut().is_some_and(|w| w.is_alive()) {
            *slot = Some(Worker::start(dir())?);
        }
        let w = slot.as_mut().unwrap();
        let r = w.call(req, samples);
        if r.is_ok() || w.is_alive() || attempt == 1 {
            return r;
        }
        log::warn!("the voice helper died; restarting it");
    }
    unreachable!()
}

fn installed(m: &Model) -> Result<PathBuf, String> {
    m.path().ok_or_else(|| format!("{} isn't downloaded. Get it in Models.", m.name))
}

/// Speech to text with a mode's voice model, in the cloud or on this computer.
pub fn transcribe(voice_model: &str, samples: &[f32], language: &str, vocabulary: &[String]) -> Result<String, String> {
    if voice_model == deepgram::MODEL_ID {
        return deepgram::transcribe(samples, language, vocabulary);
    }
    let m = models::find(voice_model).unwrap_or(models::COHERE);
    let req = Request::Run { model: installed(&m)?, language: m.language(language).into() };
    Ok(voice(&req, samples)?.text)
}

/// Meetings: who spoke when in a 16 kHz 16-bit recording.
pub fn diarize(pcm: &Path) -> Result<Vec<transcribe::Turn>, String> {
    Ok(voice(&Request::Diarize { model: installed(&models::SORTFORMER)?, pcm: pcm.into() }, &[])?.turns)
}

pub fn voice_model_name(id: &str) -> &'static str {
    if id == deepgram::MODEL_ID { deepgram::NAME } else { models::find(id).unwrap_or(models::COHERE).name }
}

/// What's missing before a voice model can be used, as a sentence to show; None when it's ready.
pub fn missing(voice_model: &str) -> Option<String> {
    if voice_model == deepgram::MODEL_ID {
        return crate::platform::secret("Deepgram").is_none().then(|| "Add your Deepgram API key in Models.".into());
    }
    installed(&models::find(voice_model).unwrap_or(models::COHERE)).err()
}

/// Gets ready while you're still speaking: opens the cloud connection or loads the local models. Tiny Aya
/// also reads its instructions (`system`) now, so only your words are left to read when you stop.
pub fn prepare(voice_model: String, system: Option<String>) {
    USES.fetch_add(1, Ordering::Relaxed);
    if let Some(system) = system.filter(|_| TINY_AYA.is_installed()) {
        std::thread::spawn(move || drop(with_server(|s| s.complete(&system, "", 1))));
    }
    std::thread::spawn(move || {
        if voice_model == deepgram::MODEL_ID {
            deepgram::warm();
        } else if let Some(model) = models::find(&voice_model).and_then(|m| m.path()) {
            let _ = voice(&Request::Load { model }, &[]);
        }
    });
}

fn with_server<T>(f: impl Fn(&llm::Server) -> Result<T, String>) -> Result<T, String> {
    USES.fetch_add(1, Ordering::Relaxed);
    let model = installed(&TINY_AYA)?;
    let mut slot = LLM.lock().unwrap();
    if !slot.as_mut().is_some_and(|s| s.is_alive()) {
        let t = std::time::Instant::now();
        *slot = Some(llm::Server::start(&dir().join("llama"), &model)?);
        log::info!("Tiny Aya loaded in {} ms", t.elapsed().as_millis());
    }
    f(slot.as_ref().unwrap())
}

pub fn complete(system: &str, user: &str, max_tokens: usize) -> Result<String, String> {
    with_server(|s| s.complete(system, user, max_tokens))
}

// MARK: live text

pub fn live_available(language: &str) -> bool {
    language == "en" && crate::prefs::get().live_text && NEMOTRON.is_installed() && game().is_none()
}

pub fn live_begin() -> Result<(), String> {
    voice(&Request::LiveBegin { model: installed(&NEMOTRON)? }, &[]).map(|_| ())
}

pub fn live_feed(samples: &[f32]) -> Result<String, String> {
    voice(&Request::LiveFeed { model: installed(&NEMOTRON)? }, samples).map(|r| r.text)
}

pub fn live_end() {
    if let Some(model) = NEMOTRON.path() {
        let _ = voice(&Request::LiveEnd { model }, &[]);
    }
}

// MARK: unloading

pub fn unload_all() {
    // Not while either is mid-answer: a busy lock means the models are in use.
    for busy in [VOICE.try_lock().map(|mut v| *v = None).is_err(), LLM.try_lock().map(|mut l| *l = None).is_err()] {
        if busy {
            log::info!("a model is in use; it stays loaded");
        }
    }
}

static GAME: Mutex<Option<String>> = Mutex::new(None);

/// The game that's running, when game mode is on. Only what a dictation can't do without gets loaded during one.
pub fn game() -> Option<String> {
    GAME.lock().unwrap().clone()
}

/// The voice model for a dictation that starts now. A game can switch it to the cloud's, for that dictation only:
/// your mode keeps its own model, so the next one after the game is back to normal.
pub fn voice_model_now(usual: &str) -> String {
    let cloud = game().is_some() && crate::prefs::get().cloud_in_games && missing(deepgram::MODEL_ID).is_none();
    if cloud { deepgram::MODEL_ID } else { usual }.into()
}

/// Windows: frees the models while a game is running.
pub fn make_room_for_games() {
    if cfg!(not(windows)) {
        return;
    }
    std::thread::spawn(|| {
        let mut seen = 0;
        loop {
            std::thread::sleep(Duration::from_secs(5));
            let now = if crate::prefs::get().game_mode { crate::platform::running_game() } else { None };
            let before = std::mem::replace(&mut *GAME.lock().unwrap(), now.clone());
            if now != before {
                log::info!("game mode: {}", now.as_deref().unwrap_or("off"));
                crate::ui::game_changed();
            }
            // A dictation that's going on, or was in the last five seconds, may still need them.
            let uses = USES.load(Ordering::Relaxed);
            if now.is_some() && uses == seen && crate::dictation::phase() == crate::dictation::Phase::Idle {
                unload_all();
            }
            seen = uses;
        }
    });
}

/// Frees the models once they've been idle for the time set in Settings (0 keeps them loaded).
pub fn schedule_unload() {
    let secs = crate::prefs::get().unload_after_seconds;
    if secs == 0 {
        return;
    }
    let seen = USES.load(Ordering::Relaxed);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(secs as u64));
        if USES.load(Ordering::Relaxed) == seen {
            unload_all();
        }
    });
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::audio;

    /// Speech made with macOS `say`, as 16 kHz samples.
    pub fn spoken(text: &str, voice: &str) -> Vec<f32> {
        let f = std::env::temp_dir().join(format!("murmur-say-{voice}-{}.wav", std::process::id()));
        let ok = std::process::Command::new("say").args(["-v", voice, "--data-format=LEI16@16000", "-o"]).arg(&f).arg(text).status().unwrap();
        assert!(ok.success());
        let x = audio::files::read(&f).unwrap();
        let _ = std::fs::remove_file(f);
        x
    }

    fn timed<T>(what: &str, f: impl FnOnce() -> T) -> T {
        let t = std::time::Instant::now();
        let r = f();
        println!("{what}: {} ms", t.elapsed().as_millis());
        r
    }

    /// Needs the downloaded models (MURMUR_HOME, MURMUR_ENGINES). Run by hand:
    /// `cargo test --release real_ -- --ignored --nocapture --test-threads 1`
    #[test]
    #[ignore]
    fn real_voice_models() {
        let x = spoken("The quick brown fox jumps over the lazy dog. Please send the report to Sarah before Friday.", "Samantha");
        println!("audio: {:.1} s", x.len() as f32 / 16_000.0);
        for m in [models::PARAKEET, models::COHERE] {
            timed("load", || voice(&Request::Load { model: installed(&m).unwrap() }, &[]).map(|r| println!("{} on {}", m.name, r.text)).unwrap());
            for _ in 0..3 {
                let text = timed(m.name, || transcribe(m.id, &x, "en", &[]).unwrap());
                println!("  {text}");
                assert!(text.to_lowercase().contains("lazy dog") && text.contains("Friday"), "{text}");
            }
        }
        unload_all();
        assert!(VOICE.lock().unwrap().is_none());
    }

    #[test]
    #[ignore]
    fn real_live_text() {
        let x = spoken("Words should appear on the screen while I am still talking to the computer.", "Samantha");
        timed("begin", || live_begin().unwrap());
        let mut last = String::new();
        for c in x.chunks(1_920).chain([&[0f32; 16_000][..]]) {
            last = live_feed(c).unwrap();
        }
        println!("{last}");
        live_end();
        assert!(last.to_lowercase().contains("still talking"), "{last}");
    }

    #[test]
    #[ignore]
    fn real_speakers() {
        let mut x = vec![];
        for (t, v) in [("Good morning everyone, shall we start with the budget for next year?", "Samantha"), ("Yes, I think we should cut the travel costs and hire one more engineer.", "Daniel"), ("That sounds sensible to me. Let us look at the numbers again on Thursday.", "Samantha")] {
            x.extend(spoken(t, v));
            x.extend([0f32; 8_000]);
        }
        let f = std::env::temp_dir().join("murmur-speakers.pcm");
        std::fs::write(&f, x.iter().flat_map(|v| ((v * 32_767.0) as i16).to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        let turns = timed("diarize", || diarize(&f).unwrap());
        println!("{turns:?}");
        let who: std::collections::HashSet<_> = turns.iter().map(|t| t.2).collect();
        assert_eq!(who.len(), 2);
    }

    #[test]
    #[ignore]
    fn real_language_model() {
        timed("load", || with_server(|_| Ok(())).unwrap());
        let mode = crate::data::Mode { kind: "message".into(), ..crate::data::Store::active_mode() };
        let system = crate::prompts::build(&mode, &[], &Default::default(), chrono::Local::now()).unwrap();
        for _ in 0..2 {
            let out = timed("cleanup", || complete(&system, &crate::prompts::user_turn("um so I think we should uh meet on tuesday no wait wednesday at three"), 256).unwrap());
            println!("  {out}");
            assert!(out.to_lowercase().contains("wednesday"));
        }
        unload_all();
        assert!(LLM.lock().unwrap().is_none());
    }
}
