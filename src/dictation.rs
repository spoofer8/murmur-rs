//! Dictation from key press to pasted text: record → transcribe → replacements → optional cleanup → paste → save.

use crate::audio::{self, cues::Cue, Source};
use crate::data::{apply_replacements, History, Mode, Preset, RecordingMeta, Segment, Store};
use crate::engine::{self, models};
use crate::{corrections, extras, hotkeys, paster, platform, prefs, prompts, ui};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Idle,
    Recording,
    Transcribing,
    Processing,
}

struct Current {
    mode: Mode,
    /// Edit by voice: the text that was selected when the shortcut was pressed.
    editing: Option<String>,
    app: platform::App,
    started: Instant,
}

struct Last {
    /// What was pasted, with the space or small letter that made it fit.
    text: String,
    result: String,
    app: String,
}

static PHASE: Mutex<Phase> = Mutex::new(Phase::Idle);
static RECORDER: LazyLock<Mutex<audio::Recorder>> = LazyLock::new(Default::default);
static CURRENT: Mutex<Option<Current>> = Mutex::new(None);
static LAST: Mutex<Option<Last>> = Mutex::new(None);

pub fn phase() -> Phase {
    *PHASE.lock().unwrap()
}

fn set_phase(p: Phase) {
    *PHASE.lock().unwrap() = p;
    ui::phase_changed(p);
}

/// Moves from one phase to the next, or returns false if something else got there first.
fn advance(from: Phase, to: Phase) -> bool {
    let mut p = PHASE.lock().unwrap();
    let ok = *p == from;
    if ok {
        *p = to;
        drop(p);
        ui::phase_changed(to);
    }
    ok
}

pub fn run_action(a: hotkeys::Action) {
    use hotkeys::Action::*;
    match a {
        PushStart => start(None, None),
        PushEnd => stop(),
        Toggle => toggle(None),
        Mode(key) => toggle(Some(key)),
        Cancel => cancel(),
        Edit if phase() == Phase::Recording => stop(),
        Edit => edit(),
        PasteLast => paste_last(),
        UndoLast => undo_last(),
    }
}

pub fn toggle(mode_key: Option<String>) {
    match phase() {
        Phase::Idle => start(mode_key, None),
        Phase::Recording => stop(),
        _ => {}
    }
}

/// Edit by voice: takes the selection, then records an instruction ("make this more formal").
fn edit() {
    let selection = paster::selected_text().trim().to_string();
    if selection.is_empty() {
        audio::cues::play(Cue::Error);
        return ui::toast("Select some text first", "Edit by voice rewrites the text you have selected.");
    }
    start(None, Some(selection));
}

pub fn start(mode_key: Option<String>, editing: Option<String>) {
    if phase() != Phase::Idle {
        return;
    }
    let app = platform::foreground_app().unwrap_or_default();
    let mut mode = mode_key.and_then(|k| Store::modes().into_iter().find(|m| m.key == k)).unwrap_or_else(|| Store::mode_for_app(Some(&app.id)));
    mode.voice_model_id = engine::voice_model_now(&mode.voice_model_id);
    if let Some(problem) = engine::missing(&mode.voice_model_id) {
        audio::cues::play(Cue::Error);
        return ui::toast_open("Can't dictate yet", &problem, "models");
    }
    let p = prefs::get();
    if !advance(Phase::Idle, Phase::Recording) {
        return;
    }
    let source = if mode.use_system_audio { Source::Speakers } else { Source::Microphone(p.microphone.clone()) };
    if let Err(e) = RECORDER.lock().unwrap().start(source) {
        return fail("Couldn't start recording", &e);
    }
    audio::cues::play(Cue::Start);
    hotkeys::set_recording(true);
    let system = if editing.is_some() {
        Some(prompts::edit_selection("", "", &mode.language).0)
    } else {
        instructions(&mode, &app)
    };
    engine::prepare(mode.voice_model_id.clone(), system);
    let live = editing.is_none() && engine::live_available(&mode.language);
    let level = match mode.sound_while_recording.as_deref().unwrap_or(&p.playback_while_recording) {
        "mute" => Some(0.0),
        "lower" => Some(0.3),
        _ => None,
    };
    let started = Instant::now();
    *CURRENT.lock().unwrap() = Some(Current { mode, editing, app, started });
    std::thread::spawn(move || {
        let mut lowered = level.is_none();
        while phase() == Phase::Recording {
            // The start sound finishes before other audio is turned down.
            if !lowered && started.elapsed() > Duration::from_millis(350) {
                lowered = true;
                platform::set_output_volume(level);
            }
            let heard = RECORDER.lock().unwrap().heard();
            if let Some((level, bands)) = heard {
                ui::hear(level, bands);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        platform::set_output_volume(None);
    });
    if live {
        std::thread::spawn(|| {
            show_live_text();
            // This can be the last use of the models: a slow first load outlasts a short dictation.
            engine::schedule_unload();
        });
    }
}

/// What Tiny Aya is told to do with your words, if this mode tidies them.
fn instructions(mode: &Mode, app: &platform::App) -> Option<String> {
    if engine::game().is_some() {
        return None;
    }
    let ctx = prompts::Context { app_name: app.name.clone(), app_exe: app.id.clone(), ..Default::default() };
    prompts::build(mode, &Store::settings().vocabulary, &ctx, chrono::Local::now())
}

/// Loads the models before your first try, which would otherwise wait for them.
pub fn warm_up() {
    let mut mode = Store::active_mode();
    mode.voice_model_id = engine::voice_model_now(&mode.voice_model_id);
    if engine::missing(&mode.voice_model_id).is_none() {
        engine::prepare(mode.voice_model_id.clone(), instructions(&mode, &Default::default()));
        // On a new PC the graphics driver prepares itself during a model's first runs, a different part for short
        // and long ones, and your words would wait up to 8 s for that. Silence gets it over with, unless you're already speaking.
        for seconds in [1, 8] {
            if mode.voice_model_id != engine::deepgram::MODEL_ID && phase() == Phase::Idle {
                let _ = engine::transcribe(&mode.voice_model_id, &vec![0.0; seconds * audio::RATE as usize], &mode.language, &[]);
            }
        }
        engine::schedule_unload();
    }
}

/// Feeds what you're saying to the live model. Loads it first if needed, then catches up from the beginning.
fn show_live_text() {
    if let Err(e) = engine::live_begin() {
        return log::warn!("live text: {e}");
    }
    let (mut at, mut shown) = (0, String::new());
    while phase() == Phase::Recording {
        let audio = RECORDER.lock().unwrap().since(at);
        at += audio.len();
        match engine::live_feed(&audio) {
            Ok(text) if !audio.is_empty() && text != shown => {
                ui::live_text(&text);
                shown = text;
            }
            Ok(_) => {}
            Err(e) => {
                log::warn!("live text: {e}");
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    engine::live_end();
}

fn end_recording() -> (Vec<f32>, Option<Current>, String) {
    hotkeys::set_recording(false);
    let mut r = RECORDER.lock().unwrap();
    (r.stop(), CURRENT.lock().unwrap().take(), r.device_name.clone())
}

pub fn cancel() {
    if advance(Phase::Recording, Phase::Idle) {
        end_recording();
        engine::schedule_unload();
    }
}

pub fn stop() {
    if !advance(Phase::Recording, Phase::Transcribing) {
        return;
    }
    let p = prefs::get();
    let auto_send = p.hold_shift_auto_send && platform::shift_down();
    let (samples, current, device) = end_recording();
    audio::cues::play(Cue::Stop);
    let Some(current) = current else { return set_phase(Phase::Idle) };
    let duration = (samples.len() as f64 / audio::RATE as f64 * 1000.0) as i64;
    if current.started.elapsed() > Duration::from_secs(1) && audio::peak(&samples) == 0.0 {
        // Pure digital silence never comes from a working microphone.
        return fail(&format!("{device} is silent"), "Choose another microphone in Settings, or check Murmur is allowed to use it.");
    }
    if duration <= 300 || !audio::has_speech(&samples) {
        set_phase(Phase::Idle);
        if duration > 300 {
            audio::cues::play(Cue::Nothing);
        }
        return engine::schedule_unload();
    }
    std::thread::spawn(move || {
        let samples = tidy(samples, &p);
        let ctx = prompts::Context {
            app_name: current.app.name,
            app_exe: current.app.id,
            clipboard: if current.mode.context_from_clipboard { platform::clipboard_text() } else { String::new() },
            selection: if current.mode.context_from_selection && current.editing.is_none() { paster::selected_text() } else { String::new() },
        };
        let mut meta = RecordingMeta { folder: History::new_folder(), duration, recording_device: device, app_name: ctx.app_name.clone(), app_bundle_id: ctx.app_exe.clone(), ..Default::default() };
        let (folder, copy) = (meta.folder.clone(), samples.clone());
        std::thread::spawn(move || save_audio(&folder, &copy));
        match current.editing {
            Some(selection) => finish_edit(&samples, &selection, &current.mode, &mut meta),
            None => finish(&samples, &current.mode, &ctx, &mut meta, "dictation", auto_send),
        }
        engine::schedule_unload();
    });
}

/// Quiet recordings are brought up first, so trimming the silence doesn't cut quiet speech.
fn tidy(mut samples: Vec<f32>, p: &prefs::Prefs) -> Vec<f32> {
    if p.dynamic_normalization || audio::peak(&samples) < 0.1 {
        samples = audio::normalize(&samples);
    }
    if p.silence_removal { audio::trim_silence(&samples) } else { samples }
}

fn save_audio(folder: &str, samples: &[f32]) {
    let saved = History::folder_path(folder).ok_or("bad folder".to_string()).and_then(|d| std::fs::write(d.join("output.opus"), audio::opus::encode(samples)?).map_err(|e| e.to_string()));
    if let Err(e) = saved {
        log::error!("couldn't save the recording: {e}");
    }
}

fn finish(samples: &[f32], mode: &Mode, ctx: &prompts::Context, meta: &mut RecordingMeta, kind: &str, auto_send: bool) {
    meta.kind = kind.into();
    if let Err(e) = recognise(samples, mode, ctx, meta) {
        // Keep the recording: History → Process again can still turn it into text.
        meta.result = String::new();
        History::save(meta);
        ui::history_changed();
        return fail("Transcription failed", &format!("{e} The recording is saved in History."));
    }
    History::save(meta);
    ui::history_changed();
    if meta.voice_command.as_deref() == Some("undo") && kind == "dictation" {
        set_phase(Phase::Idle);
        return undo_last();
    }
    if meta.result.is_empty() {
        set_phase(Phase::Idle);
        return audio::cues::play(Cue::Nothing);
    }
    let mut text = meta.result.clone();
    let dictated = kind == "dictation";
    if dictated && mode.autocapitalize_insert {
        text = paster::fit(&text, platform::text_before_cursor().as_deref());
    }
    if dictated && ui::wrote(&text) {
        return set_phase(Phase::Idle);
    }
    let paste = dictated && mode.auto_paste.unwrap_or(prefs::get().paste_result);
    let pasted = paster::insert(&text, paste, auto_send);
    set_phase(Phase::Idle);
    if dictated {
        *LAST.lock().unwrap() = Some(Last { text: text.clone(), result: meta.result.clone(), app: ctx.app_exe.clone() });
    }
    if pasted {
        corrections::watch(&text, |word, heard| {
            ui::toast_action(&format!("Add \"{word}\" to vocabulary?"), &format!("You changed \"{heard}\"."), "Add", move || {
                let mut s = Store::settings();
                s.vocabulary.push(word);
                Store::save_settings(&s);
                ui::settings_changed();
            });
        });
    } else {
        audio::cues::play(Cue::Done);
        ui::toast("Copied", if paste { "Murmur needs the Accessibility permission to paste for you." } else { "Your text is on the clipboard." });
    }
}

/// Edit by voice: the voice model hears the instruction, Tiny Aya rewrites the selection, the result replaces it.
fn finish_edit(samples: &[f32], selection: &str, mode: &Mode, meta: &mut RecordingMeta) {
    let edit = |meta: &mut RecordingMeta| -> Result<(), String> {
        meta.kind = "edit".into();
        meta.mode_key = mode.key.clone();
        meta.mode_name = "Edit".into();
        meta.model_key = mode.voice_model_id.clone();
        meta.model_name = engine::voice_model_name(&mode.voice_model_id).into();
        let t = Instant::now();
        meta.raw_result = engine::transcribe(&mode.voice_model_id, samples, &mode.language, &Store::settings().vocabulary)?;
        meta.processing_time = t.elapsed().as_millis() as i64;
        if meta.raw_result.is_empty() {
            return Ok(());
        }
        set_phase(Phase::Processing);
        let (system, user) = prompts::edit_selection(&meta.raw_result, selection, &mode.language);
        let t = Instant::now();
        meta.llm_result = engine::complete(&system, &user, selection.chars().count().max(256))?;
        meta.language_model_processing_time = t.elapsed().as_millis() as i64;
        meta.language_model_key = models::TINY_AYA.id.into();
        meta.language_model_name = models::TINY_AYA.name.into();
        meta.prompt = format!("{system}\n\n{user}");
        meta.result = meta.llm_result.clone();
        Ok(())
    };
    let done = edit(meta);
    History::save(meta);
    ui::history_changed();
    match done {
        Err(e) => fail("Edit failed", &e),
        Ok(()) if meta.result.is_empty() => {
            set_phase(Phase::Idle);
            audio::cues::play(Cue::Nothing);
        }
        Ok(()) => {
            let pasted = paster::insert(&meta.result, true, false);
            set_phase(Phase::Idle);
            *LAST.lock().unwrap() = Some(Last { text: meta.result.clone(), result: meta.result.clone(), app: meta.app_bundle_id.clone() });
            if !pasted {
                ui::toast("Copied", "Murmur couldn't replace the selection. Paste it instead.");
            }
        }
    }
}

fn fail(title: &str, e: &str) {
    log::error!("{title}: {e}");
    hotkeys::set_recording(false);
    set_phase(Phase::Idle);
    audio::cues::play(Cue::Error);
    ui::toast(title, e);
    engine::schedule_unload();
}

/// Turns audio into finished text and fills in `meta`.
fn recognise(samples: &[f32], mode: &Mode, ctx: &prompts::Context, meta: &mut RecordingMeta) -> Result<(), String> {
    let settings = Store::settings();
    meta.mode_key = mode.key.clone();
    meta.mode_name = mode.name.clone();
    meta.model_key = mode.voice_model_id.clone();
    meta.model_name = engine::voice_model_name(&mode.voice_model_id).into();
    meta.language_selected = mode.language.clone();
    let t = Instant::now();
    let raw = engine::transcribe(&mode.voice_model_id, samples, &mode.language, &settings.vocabulary)?;
    meta.processing_time = t.elapsed().as_millis() as i64;
    log::info!("{} heard {:.1} s in {} ms", meta.model_name, samples.len() as f64 / audio::RATE as f64, meta.processing_time);
    meta.raw_result = raw.clone();
    if raw.is_empty() {
        return Ok(());
    }
    meta.segments = vec![Segment { start: 0.0, end: meta.duration as f64 / 1000.0, text: raw.clone() }];
    let commands = prefs::get().voice_commands;
    let heard = apply_replacements(&settings.replacements, &raw);
    if commands && extras::apply_voice_commands(&heard).undo_last_dictation {
        meta.voice_command = Some("undo".into());
        return Ok(());
    }
    if let Some(snippet) = extras::whole_snippet(&heard, &settings.snippets) {
        meta.voice_command = Some("snippet".into());
        meta.result = snippet;
        return Ok(());
    }
    let (mut result, placeholders) = extras::protect_snippets(&heard, &settings.snippets);
    if let Some(system) = prompts::build(mode, &settings.vocabulary, ctx, chrono::Local::now()).filter(|_| models::TINY_AYA.is_installed() && engine::game().is_none()) {
        set_phase(Phase::Processing);
        let t = Instant::now();
        match engine::complete(&system, &prompts::user_turn(&result), result.chars().count().max(256)) {
            Ok(output) => {
                meta.language_model_processing_time = t.elapsed().as_millis() as i64;
                meta.language_model_key = models::TINY_AYA.id.into();
                meta.language_model_name = models::TINY_AYA.name.into();
                meta.prompt = system;
                meta.llm_result = output.clone();
                // Translation changes every word, so the "kept the speaker's words" check can't apply.
                let translating = mode.output_language().is_some_and(|t| t != mode.language);
                let faithful = translating || mode.preset() != Preset::Message || prompts::is_faithful_cleanup(&output, &result);
                if !output.is_empty() && faithful && extras::restore_snippets(&output, &placeholders).is_some() {
                    result = apply_replacements(&settings.replacements, &output);
                }
            }
            // The transcript is still worth pasting when the cleanup model fails.
            Err(e) => log::warn!("cleanup: {e}"),
        }
    }
    result = extras::restore_snippets(&result, &placeholders).unwrap_or(result);
    meta.result = if commands { extras::apply_voice_commands(&result).text } else { result };
    Ok(())
}

/// Pastes the last result again.
pub fn paste_last() {
    if phase() != Phase::Idle {
        return;
    }
    let last = LAST.lock().unwrap().as_ref().map(|l| l.result.clone());
    match last.or_else(|| History::list().into_iter().map(|m| m.result).find(|r| !r.is_empty())) {
        Some(text) => {
            let fits = Store::active_mode().autocapitalize_insert;
            let text = if fits { paster::fit(&text, platform::text_before_cursor().as_deref()) } else { text };
            paster::insert(&text, true, false);
        }
        None => ui::toast("Nothing to paste", "Dictate something first."),
    }
}

/// Takes the last dictation back out of the app it was pasted into.
pub fn undo_last() {
    let Some(last) = LAST.lock().unwrap().take() else {
        return ui::toast("Nothing to undo", "There's no recent dictation.");
    };
    if platform::foreground_app().is_some_and(|a| a.id == last.app) && platform::remove_just_pasted(&last.text) {
        audio::cues::play(Cue::Done);
    } else {
        audio::cues::play(Cue::Error);
        ui::toast("Couldn't undo", "The text has changed since it was pasted.");
    }
}

/// Transcribes an audio file with the active mode and puts the text on the clipboard.
pub fn transcribe_file(path: std::path::PathBuf) {
    if !advance(Phase::Idle, Phase::Transcribing) {
        return;
    }
    std::thread::spawn(move || {
        let mode = Store::active_mode();
        match audio::files::read(&path) {
            Err(e) => fail("Couldn't open that file", &e),
            Ok(samples) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let mut meta = RecordingMeta { folder: History::new_folder(), duration: samples.len() as i64 / 16, recording_device: name, ..Default::default() };
                save_audio(&meta.folder, &samples);
                finish(&samples, &mode, &Default::default(), &mut meta, "file", false);
                engine::schedule_unload();
            }
        }
    });
}

/// History → Process again: uses the mode's current settings on the saved audio.
pub fn reprocess(folder: String) {
    let Some(mut meta) = History::list().into_iter().find(|m| m.folder == folder) else { return };
    let Some(audio) = History::audio(&folder) else {
        return ui::toast("Can't process again", "This recording's audio is gone.");
    };
    if !advance(Phase::Idle, Phase::Transcribing) {
        return;
    }
    std::thread::spawn(move || {
        let mode = Store::modes().into_iter().find(|m| m.key == meta.mode_key).unwrap_or_else(Store::active_mode);
        let ctx = prompts::Context { app_name: meta.app_name.clone(), app_exe: meta.app_bundle_id.clone(), ..Default::default() };
        meta.voice_command = None;
        match audio::files::read(&audio).and_then(|s| recognise(&s, &mode, &ctx, &mut meta)) {
            Ok(()) => {
                History::save(&meta);
                set_phase(Phase::Idle);
                ui::history_changed();
            }
            Err(e) => fail("Couldn't process it again", &e),
        }
        engine::schedule_unload();
    });
}
