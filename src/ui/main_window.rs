//! The main window. It's made when you open it and thrown away when you close it, so an idle Murmur only
//! keeps the tray icon and the recorder.

use super::{home, on_ui, settings, setup, theme, Answer, Api, App, Block, Choice, Entry, Line, MainWindow, Meeting, ModeRow, ModelRow, Pair, Theme};
use crate::audio::{cues, files};
use crate::data::{History, Mode, Preset, RecordingMeta, Replacement, SettingsFile, Snippet, Store};
use crate::engine::{self, deepgram, models};
use crate::meetings::{self, notes, notion, store};
use crate::platform::{self, Permission};
use crate::{audio, dictation, hotkeys, prefs, prompts, updates};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

/// What's typed in the search field of the page that's open.
static QUERY: Mutex<String> = Mutex::new(String::new());
static ANSWERS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
/// Whether a key is saved. The window asks often and the keychain is slow.
static KEYS: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);

const LANGUAGES: [&str; 23] = ["en", "ar", "da", "de", "el", "es", "fr", "he", "hi", "id", "it", "ja", "ko", "nl", "pl", "pt", "ru", "sv", "tr", "uk", "ur", "vi", "zh"];

pub(super) fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

pub(super) fn choice(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Choice {
    Choice { id: id.into(), label: label.into() }
}

pub(super) fn pages(f: impl FnOnce(Api) + Send + 'static) {
    on_ui(move |a| {
        if let Some(w) = &a.main {
            f(w.global::<Api>());
        }
    });
}

pub(super) fn show_game(api: Api) {
    api.set_game(engine::game().unwrap_or_default().into());
}

pub(super) fn show_updates(api: Api) {
    let (text, ready) = updates::status();
    api.set_update_status(text.into());
    api.set_update_ready(ready);
}

/// Opens the window, on a page if one is named, and brings it to the front.
pub fn open(page: &str) {
    let page = page.to_string();
    on_ui(move |a| {
        if a.main.is_none() {
            match create() {
                Ok(w) => a.main = Some(w),
                Err(e) => return log::error!("window: {e}"),
            }
        }
        let Some(w) = &a.main else { return };
        platform::set_in_dock(true);
        w.global::<Theme>().set_choice(theme());
        w.global::<Theme>().set_still(platform::reduce_motion());
        if let Err(e) = w.show() {
            return log::error!("window: {e}");
        }
        use slint::winit_030::WinitWindowAccessor;
        if !prefs::is_preview() {
            w.window().with_winit_window(|w| w.focus_window());
        }
        title_bar(w);
        home::touched(true);
        let page = if page.is_empty() { w.global::<Api>().get_page().to_string() } else { page };
        std::thread::spawn(move || go(&page));
    });
}

fn title_bar(w: &MainWindow) {
    use slint::winit_030::WinitWindowAccessor;
    w.window().with_winit_window(|w| {
        super::set_look(w);
        #[cfg(target_os = "macos")] // Windows has its acrylic
        w.set_blur(true);
        if let Some(v) = super::native(w) {
            platform::glass_window(v);
        }
    });
    let api = w.global::<Api>();
    api.set_shown(api.get_shown() + 1);
}

fn close(a: &mut App) {
    hotkeys::stop_capture();
    setup::listen(false);
    a.main = None;
    a.clock.stop();
    *settings::MODE.lock().unwrap() = None;
    ANSWERS.lock().unwrap().clear();
    super::home::forget_previews();
    platform::set_in_dock(false);
}

fn go(page: &str) {
    QUERY.lock().unwrap().clear();
    let p = SharedString::from(page);
    pages(move |api| api.set_page(p));
    load(page);
    settings_changed();
}

/// Fills in the page that's showing. Reads files, so never on the main thread.
fn load(page: &str) {
    match page {
        "home" => load_home(),
        "history" => load_history(),
        "meetings" => load_meetings(),
        "settings" => {
            let found = audio::input_devices();
            pages(move |api| {
                let system = std::iter::once(choice("", "Same as the system"));
                api.set_microphones(model(system.chain(found.iter().map(|d| choice(d.as_str(), d.as_str()))).collect()));
            });
        }
        _ => {}
    }
}

fn reload(page: &'static str) {
    pages(move |api| {
        if api.get_page() == page {
            std::thread::spawn(move || load(page));
        }
    });
}

pub fn history_changed() {
    reload("home");
    reload("history");
}

pub fn live_lines_changed() {
    let lines = lines(meetings::live::lines());
    pages(|api| api.set_live_lines(model(lines)));
}

fn lines(all: Vec<store::Line>) -> Vec<Line> {
    all.into_iter().map(|l| Line { at: store::clock(l.at).into(), seconds: l.at as i32, me: l.who == "Me", who: l.who.into(), text: l.text.into() }).collect()
}

pub fn meetings_changed() {
    on_ui(|a| a.tray.set_in_meeting(meetings::recording().is_some()));
    reload("meetings");
}

fn day(d: chrono::NaiveDate) -> String {
    let today = chrono::Local::now().date_naive();
    match (today - d).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => d.format("%A").to_string(),
        _ if d.format("%Y").to_string() == today.format("%Y").to_string() => d.format("%-d %B").to_string(),
        _ => d.format("%-d %B %Y").to_string(),
    }
}

/// The day above the first row of each day, and nothing above the others.
fn first_of_day(last: &mut String, d: chrono::NaiveDate) -> SharedString {
    let name = day(d);
    let new = *last != name;
    *last = name;
    if new { last.as_str().into() } else { "".into() }
}

// MARK: history

static RANGE: Mutex<String> = Mutex::new(String::new());

fn load_home() {
    let all = History::list();
    let today = chrono::Local::now().date_naive();
    let range = Some(RANGE.lock().unwrap().clone()).filter(|r| !r.is_empty()).unwrap_or("all".into());
    let (stats, days, recent) = (home::stats(&all, &range, today), home::days(&all, today), rows(all.into_iter().take(4)));
    pages(move |api| {
        api.set_range(range.into());
        api.set_stats(stats);
        api.set_days(model(days));
        api.set_recent(model(recent));
    });
}

fn load_history() {
    let q = QUERY.lock().unwrap().trim().to_lowercase();
    let rows = rows(History::list().into_iter().filter(|m| {
        q.is_empty() || [&m.result, &m.raw_result, &m.app_name].iter().any(|t| t.to_lowercase().contains(&q))
    }));
    pages(move |api| api.set_entries(model(rows)));
}

fn rows(all: impl Iterator<Item = RecordingMeta>) -> Vec<Entry> {
    let mut last = String::new();
    all.map(|m| {
        let empty = m.result.is_empty();
        let mut about = vec![format!("{} in {:.1} s", m.model_name, m.processing_time as f64 / 1000.0)];
        if !m.language_model_name.is_empty() {
            about.push(format!("{} in {:.1} s", m.language_model_name, m.language_model_processing_time as f64 / 1000.0));
        }
        about.push(format!("{} mode", m.mode_name));
        about.push(format!("{} s of speech", (m.duration as f64 / 1000.0).round()));
        let text = match m.voice_command.as_deref() {
            Some("undo") => "Undid the last dictation".to_string(),
            _ if empty && m.raw_result.is_empty() && m.processing_time == 0 => "Not transcribed. Open it and choose Process again.".into(),
            _ if empty => "Nothing was heard".into(),
            _ => m.result.clone(),
        };
        Entry {
            day: first_of_day(&mut last, m.datetime.date()),
            time: m.datetime.format("%H:%M").to_string().into(),
            app: m.app_name.into(),
            heard: if m.raw_result == m.result { "".into() } else { m.raw_result.into() },
            // Closed rows are one line.
            line: text.split_whitespace().collect::<Vec<_>>().join(" ").into(),
            text: text.into(),
            model: about.join("  ·  ").into(),
            id: m.folder.into(),
            empty,
        }
    }).collect()
}

/// Plays audio from `seconds`, or stops it when it's the one already playing.
fn play(id: String, file: Option<std::path::PathBuf>, seconds: usize) {
    std::thread::spawn(move || {
        let Some(file) = file else { return super::toast("Can't play it", "The audio is gone.") };
        match files::read_part(&file, seconds) {
            Err(e) => super::toast("Can't play it", &e),
            Ok(samples) => {
                let shown = SharedString::from(&id);
                pages(move |api| api.set_playing(shown));
                cues::play_recording(samples, || pages(|api| api.set_playing("".into())));
            }
        }
    });
}

fn stop_playing(api: &Api) {
    cues::stop_recording();
    api.set_playing("".into());
}

// MARK: meetings

fn load_meetings() {
    let q = QUERY.lock().unwrap().clone();
    let now = meetings::recording();
    let working = meetings::working().unwrap_or_default();
    let mut last = String::new();
    let rows: Vec<Meeting> = store::search(&q).into_iter().filter(|h| now.as_ref().is_none_or(|n| n.id != h.record.id)).map(|h| Meeting {
        day: first_of_day(&mut last, h.record.started().date_naive()),
        detail: detail(&h.record).into(),
        id: h.record.id.into(),
        title: h.record.title.into(),
        snippet: h.snippet.into(),
    }).collect();
    if now.is_some() {
        live_lines_changed();
    }
    let own = now.as_ref().and_then(|n| store::find(&n.id)).and_then(|r| r.private_notes).unwrap_or_default();
    on_ui(move |a| {
        let Some(w) = &a.main else { return };
        let api = w.global::<Api>();
        api.set_meetings(model(rows));
        api.set_working_id(working.0.into());
        api.set_working(working.1.into());
        if let Some(n) = now.clone() {
            if api.get_meeting_id().is_empty() && !api.get_recording() {
                api.set_meeting(Meeting { id: n.id.as_str().into(), title: n.title.into(), ..Default::default() });
                api.set_own_notes(own.into());
            }
            api.set_recording_id(n.id.into());
            api.set_elapsed(store::clock(n.since.elapsed().as_secs()).into());
            a.clock.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || {
                pages(move |api| api.set_elapsed(store::clock(n.since.elapsed().as_secs()).into()));
            });
        } else {
            a.clock.stop();
        }
        api.set_recording(now.is_some());
        let open = api.get_meeting_id().to_string();
        std::thread::spawn(move || show_meeting(&open));
    });
}

fn detail(r: &store::Record) -> String {
    let mut parts = vec![r.started().format("%H:%M").to_string()];
    if r.seconds > 0 {
        parts.push(if r.seconds < 90 { format!("{} s", r.seconds) } else { format!("{} min", (r.seconds + 30) / 60) });
    }
    if !r.app_name.is_empty() {
        parts.push(r.app_name.clone());
    }
    if r.failed {
        parts.push("Not transcribed".into());
    }
    parts.join("  ·  ")
}

/// Loads one meeting's notes and transcript into the open page.
fn show_meeting(id: &str) {
    let Some(r) = store::find(id) else { return };
    let mut problems: Vec<String> = r.error.iter().cloned().chain(r.warnings.clone()).collect();
    problems.dedup();
    let mut blocks = blocks(&r.notes());
    if blocks.first().is_some_and(|b| b.kind == "h1" && b.text == r.title.as_str()) {
        blocks.remove(0); // the page already shows the meeting's name
    }
    let lines = lines(store::lines(&r.transcript()));
    let speakers: Vec<SharedString> = r.speakers().into_iter().filter(|s| s != "Me").map(Into::into).collect();
    let answers = answers();
    let shown = Meeting { id: r.id.as_str().into(), title: r.title.as_str().into(), detail: format!("{}  ·  {}", r.started().format("%A %-d %B"), detail(&r)).into(), ..Default::default() };
    pages(move |api| {
        api.set_meeting(shown.clone());
        api.set_meeting_problem(problems.join(" ").into());
        api.set_notes(model(blocks));
        api.set_lines(model(lines));
        api.set_speakers(model(speakers));
        api.set_answers(model(answers));
        api.set_meeting_id(shown.id);
    });
}

fn plain(s: &str) -> String {
    s.replace("**", "").replace('`', "")
}

/// Notes as headings, points and paragraphs. The page draws these itself.
fn blocks(markdown: &str) -> Vec<Block> {
    markdown.lines().map(str::trim).filter(|l| !l.is_empty() && !l.chars().all(|c| "-|: ".contains(c))).map(|l| {
        let (kind, text) = if let Some(t) = l.strip_prefix("# ") {
            ("h1", t.to_string())
        } else if l.starts_with("##") {
            ("h2", l.trim_start_matches('#').trim().to_string())
        } else if let Some(t) = ["- [ ] ", "- [x] ", "- [X] "].iter().find_map(|p| l.strip_prefix(p)) {
            ("todo", t.to_string())
        } else if let Some(t) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
            ("item", t.to_string())
        } else if l.starts_with('|') {
            ("item", l.trim_matches('|').split('|').map(str::trim).collect::<Vec<_>>().join("  ·  "))
        } else {
            ("p", l.to_string())
        };
        Block { kind: kind.into(), text: plain(&text).into() }
    }).collect()
}

fn with_open_meeting(f: impl FnOnce(store::Record) + Send + 'static) {
    pages(move |api| {
        let id = api.get_meeting_id().to_string();
        std::thread::spawn(move || store::find(&id).map(f));
    });
}

/// About the open meeting, or the one that's being recorded.
fn ask(question: String) {
    pages(|api| api.set_thinking(true));
    with_current_meeting(move |r| {
        let history = ANSWERS.lock().unwrap().clone();
        let answer = notes::ask(&r, &question, &history).unwrap_or_else(|e| format!("That didn't work. {e}"));
        ANSWERS.lock().unwrap().push((question, answer));
        engine::schedule_unload();
        let answers = answers();
        pages(|api| {
            api.set_thinking(false);
            api.set_answers(model(answers));
        });
    });
}

fn answers() -> Vec<Answer> {
    ANSWERS.lock().unwrap().iter().map(|(q, a)| Answer { question: q.into(), answer: plain(a).into() }).collect()
}

/// The recording in progress, unless a meeting is open.
fn current(api: &Api) -> String {
    let open = api.get_meeting_id();
    if open.is_empty() { api.get_recording_id().into() } else { open.into() }
}

fn with_current_meeting(f: impl FnOnce(store::Record) + Send + 'static) {
    pages(move |api| {
        let id = current(&api);
        std::thread::spawn(move || store::find(&id).map(f));
    });
}

// MARK: settings, modes, words, models

fn about(m: &Mode) -> &'static str {
    match m.preset() {
        Preset::Voice => "Exactly what you said",
        Preset::Message => "A tidy message",
        Preset::Mail => "An email",
        Preset::Note => "A structured note",
        Preset::Super => "Adapts to the app you're in",
        Preset::Custom => "Your own instructions",
    }
}

/// Shows changed settings everywhere: the window, the tray menu and the appearance.
pub fn settings_changed() {
    std::thread::spawn(|| {
        let p = prefs::get();
        if !p.onboarded {
            // A voice model that's here already counts as chosen.
            models::ALL.iter().filter(|m| m.kind == models::Kind::Voice && m.is_installed()).for_each(|m| use_if_nothing_works(m.id));
        }
        let (words, all) = (Store::settings(), Store::modes());
        let modes: Vec<ModeRow> = all.iter().filter(|m| !m.is_meeting()).map(|m| ModeRow { key: m.key.as_str().into(), name: m.name.as_str().into(), about: about(m).into(), active: m.key == p.active_mode_key }).collect();
        let open = settings::MODE.lock().unwrap().clone().unwrap_or_default();
        let running = platform::visible_apps();
        let ready = |name: &str, ready: bool| if ready { name.to_string() } else { format!("{name} (not set up)") };
        let mut voices = vec![choice(deepgram::MODEL_ID, ready(deepgram::NAME, has_key("Deepgram")))];
        voices.extend(models::ALL.iter().filter(|m| m.kind == models::Kind::Voice).map(|m| choice(m.id, ready(m.name, m.is_installed()))));
        let rows: Vec<ModelRow> = models::ALL.iter().map(|m| ModelRow {
            id: m.id.into(), name: m.name.into(), maker: m.maker.into(), about: m.about.into(),
            job: match m.kind { models::Kind::Voice => "voice", models::Kind::Language => "writing", models::Kind::Live => "live", models::Kind::Speakers => "speakers" }.into(),
            size: if m.size > 1_000_000_000 { format!("{:.1} GB", m.size as f64 / 1e9) } else { format!("{} MB", m.size / 1_000_000) }.into(),
            installed: m.is_installed(), borrowed: m.is_borrowed(), progress: models::progress(m).unwrap_or(-1.0),
        }).collect();
        let voice_ready = engine::missing(&Store::active_mode().voice_model_id).is_none();
        let downloading = rows.iter().filter(|r| r.job == "voice").map(|r| r.progress).fold(-1.0, f32::max);
        let templates = store::templates();
        let styles: Vec<Pair> = templates.iter().filter(|t| store::is_yours(t)).map(|t| Pair { id: t.key.as_str().into(), first: t.name.as_str().into(), second: t.prompt.as_str().into() }).collect();
        let templates: Vec<Choice> = templates.into_iter().map(|t| choice(t.key, t.name)).collect();
        on_ui(move |a| {
            a.tray.set_modes(model(modes.clone()));
            let Some(w) = &a.main else { return };
            w.global::<Theme>().set_choice(theme());
            title_bar(w);
            let api = w.global::<Api>();
            api.set_modes(model(modes));
            api.set_mode_apps(model(open.activation_apps.iter().map(|id| choice(id.as_str(), running.iter().find(|r| r.id.eq_ignore_ascii_case(id)).map_or(id.as_str(), |r| r.name.as_str()))).collect()));
            api.set_running_apps(model(running.iter().map(|r| choice(r.id.as_str(), r.name.as_str())).collect()));
            api.set_voices(model(voices));
            api.set_installed(rows.iter().filter(|m| m.installed).count() as i32);
            api.set_models(model(rows));
            api.set_voice_ready(voice_ready);
            api.set_voice_progress(downloading);
            api.set_templates(model(templates));
            api.set_own_templates(model(styles));
            api.set_vocabulary(model(words.vocabulary.iter().map(Into::into).collect()));
            api.set_replacements(model(words.replacements.iter().map(|r| Pair { id: r.id.as_str().into(), first: r.original.as_str().into(), second: r.with.as_str().into() }).collect()));
            api.set_snippets(model(words.snippets.iter().map(|s| Pair { id: s.id.as_str().into(), first: s.trigger.as_str().into(), second: s.text.as_str().into() }).collect()));
            api.set_rev(api.get_rev() + 1);
        });
    });
}

fn has_key(name: &str) -> bool {
    *KEYS.lock().unwrap().get_or_insert_default().entry(name.into()).or_insert_with(|| platform::secret(name).is_some())
}

/// A voice model that was just set up replaces a default one that can't be used.
fn use_if_nothing_works(voice_model: &str) {
    let mut m = Store::active_mode();
    if engine::missing(&m.voice_model_id).is_some() && engine::missing(voice_model).is_none() {
        m.voice_model_id = voice_model.into();
        let _ = Store::save_mode(&m);
    }
}

fn change_words(f: impl FnOnce(&mut SettingsFile)) {
    let mut s = Store::settings();
    f(&mut s);
    Store::save_settings(&s);
    settings_changed();
}

fn new_id() -> String {
    format!("{:x}", chrono::Utc::now().timestamp_micros())
}

fn open_mode(mode: Option<Mode>) {
    let key = SharedString::from(mode.as_ref().map_or("", |m| m.key.as_str()));
    *settings::MODE.lock().unwrap() = mode;
    pages(move |api| api.set_mode_key(key));
    settings_changed();
}

fn change_apps(f: impl FnOnce(&mut Vec<String>)) {
    if let Some(m) = settings::MODE.lock().unwrap().as_mut() {
        f(&mut m.activation_apps);
        let _ = Store::save_mode(m);
    }
    settings_changed();
}

fn create() -> Result<MainWindow, slint::PlatformError> {
    let w = MainWindow::new()?;
    w.window().on_close_requested(|| {
        on_ui(close);
        slint::CloseRequestResponse::HideWindow
    });
    use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
    w.window().on_winit_window_event(|w, e| {
        super::redraw_once_visible(w, e);
        if matches!(e, WindowEvent::Focused(false)) {
            // Waiting for a new shortcut would take the next key from the app you went to.
            hotkeys::stop_capture();
            pages(|api| api.set_capturing("".into()));
        }
        match e {
            // Nothing moves in a window you aren't using.
            &WindowEvent::Focused(on) => home::touched(on || prefs::is_preview()),
            WindowEvent::CursorMoved { .. } | WindowEvent::KeyboardInput { .. } | WindowEvent::MouseWheel { .. } => home::touched(true),
            WindowEvent::ThemeChanged(_) => settings_changed(),
            _ => {}
        }
        EventResult::Propagate
    });
    let api = w.global::<Api>();
    api.set_mac(cfg!(target_os = "macos"));
    api.set_version(updates::VERSION.into());
    show_updates(w.global::<Api>());
    show_game(w.global::<Api>());
    api.on_check_for_update(|| drop(std::thread::spawn(updates::check)));
    api.on_restart_to_update(|| drop(std::thread::spawn(updates::restart)));
    api.set_glass(platform::has_glass());
    let window = w.as_weak();
    api.on_pane(move |name, x, y, width, height, radius| {
        let Some(w) = window.upgrade() else { return };
        w.window().with_winit_window(|w| {
            if let Some(v) = super::native(w) {
                platform::glass_pane(v, &name, [x, y, width, height].map(f64::from), radius as f64);
            }
        });
    });
    let mut languages: Vec<Choice> = LANGUAGES.iter().map(|l| choice(*l, prompts::language_name(l))).collect();
    languages[1..].sort_by(|a, b| a.label.cmp(&b.label));
    api.set_languages(model(languages.clone()));
    languages.insert(0, choice("", "The language I speak"));
    api.set_targets(model(languages));
    connect(&api);
    home::connect(&api, w.as_weak());
    Ok(w)
}

fn connect(api: &Api) {
    api.on_get(|path, _| settings::get(&path).into());
    api.on_set(|path, value| settings::set(&path, &value));
    api.on_label(|all, id| slint::Model::iter(&all).find(|c| c.id == id).map(|c| c.label).unwrap_or_default());
    api.on_pretty(|s| hotkeys::pretty(&s).into());
    api.on_capture(|path| {
        let shown = path.clone();
        pages(move |api| api.set_capturing(shown));
        hotkeys::capture(move |keys| {
            pages(|api| api.set_capturing("".into()));
            if let Some(k) = keys {
                settings::set(&path, &k);
            }
        });
    });
    api.on_set_range(|id| {
        *RANGE.lock().unwrap() = id.into();
        reload("home");
    });
    api.on_open_page(|page| drop(std::thread::spawn(move || go(&page))));
    api.on_search(|q| {
        *QUERY.lock().unwrap() = q.into();
        reload("history");
        reload("meetings");
    });
    api.on_copy(|t| {
        platform::clipboard_set(&t);
    });
    api.on_play(|id| pages(move |api| {
        let mine = api.get_playing() == id;
        stop_playing(&api);
        if !mine {
            play(id.to_string(), History::audio(&id), 0);
        }
    }));
    api.on_process_again(|id| dictation::reprocess(id.into()));
    api.on_delete_entry(|id| {
        History::delete(&id);
        history_changed();
    });
    api.on_open_file(|| pages(|api| {
        let meeting = api.get_page() == "meetings";
        std::thread::spawn(move || match platform::pick_file(&files::EXTENSIONS) {
            Some(f) if meeting => meetings::import(f),
            Some(f) => dictation::transcribe_file(f),
            None => {}
        });
    }));

    api.on_record(|title| meetings::start("", &title, false));
    api.on_stop_recording(meetings::stop);
    api.on_open_meeting(|id| {
        ANSWERS.lock().unwrap().clear();
        pages(move |api| {
            stop_playing(&api);
            if id.is_empty() {
                api.set_meeting_id("".into());
                api.set_answers(model(vec![]));
                api.set_recording(false); // so the recording in progress gets its own title and notes back
                reload("meetings");
            } else {
                std::thread::spawn(move || show_meeting(&id));
            }
        });
    });
    api.on_rename_meeting(move |title| pages(move |api| meetings::rename(&current(&api), &title)));
    api.on_set_own_notes(move |text| pages(move |api| meetings::change(&current(&api), |r| r.private_notes = Some(text.to_string()).filter(|t| !t.trim().is_empty()))));
    api.on_rename_speaker(|from, to| with_open_meeting(move |mut r| {
        if from == to {
            return;
        }
        match r.rename_speaker(&from, &to) {
            Ok(()) => show_meeting(&r.id),
            Err(e) => super::toast("Couldn't rename the speaker", &e),
        }
    }));
    api.on_write_notes(|template| with_open_meeting(move |r| meetings::rewrite_notes(&r.id, &template)));
    api.on_copy_meeting(|what| with_open_meeting(move |r| {
        platform::clipboard_set(&if what == "transcript" { r.transcript() } else { r.notes() });
        super::toast("Copied", &r.title);
    }));
    api.on_send_to_notion(|| with_open_meeting(|r| match notion::export(&r) {
        Ok(link) => super::toast_action("Sent to Notion", &r.title, "Open", move || platform::open(&link)),
        Err(e) => super::toast("Couldn't send it to Notion", &e),
    }));
    api.on_transcribe_again(|| with_open_meeting(|r| meetings::process(&r.id)));
    api.on_cancel_processing(meetings::cancel_processing);
    api.on_delete_meeting(|| with_open_meeting(|r| {
        store::delete(&r.id);
        pages(|api| {
            stop_playing(&api);
            api.set_meeting_id("".into());
        });
        meetings_changed();
    }));
    api.on_ask(|q| ask(q.into()));
    api.on_play_meeting(|seconds| pages(move |api| {
        let playing = !api.get_playing().is_empty();
        stop_playing(&api);
        if seconds > 0 || !playing {
            with_open_meeting(move |r| play(r.id, r.audio_path, seconds as usize));
        }
    }));

    api.on_open_mode(|key| open_mode(Store::modes().into_iter().find(|m| m.key == key.as_str())));
    api.on_new_mode(|| {
        let mut m = Mode::new(&format!("mode-{}", new_id()), "New mode", Preset::Message);
        let now = Store::active_mode();
        (m.voice_model_id, m.language) = (now.voice_model_id, now.language);
        match Store::save_mode(&m) {
            Ok(()) => open_mode(Some(m)),
            Err(e) => super::toast("Couldn't make a mode", &e),
        }
    });
    api.on_delete_mode(|| {
        let key = settings::MODE.lock().unwrap().as_ref().map(|m| m.key.clone()).unwrap_or_default();
        Store::delete_mode(&key);
        settings::set(&format!("/modeShortcuts/{key}"), "");
        open_mode(None);
    });
    api.on_add_app(|id| change_apps(|apps| {
        if !apps.iter().any(|a| a.eq_ignore_ascii_case(&id)) {
            apps.push(id.into());
        }
    }));
    api.on_remove_app(|id| change_apps(|apps| apps.retain(|a| *a != id.as_str())));

    api.on_add_word(|w| change_words(|s| {
        let w = w.trim().to_string();
        if !w.is_empty() && !s.vocabulary.iter().any(|v| v.eq_ignore_ascii_case(&w)) {
            s.vocabulary.push(w);
        }
    }));
    api.on_remove_word(|w| change_words(|s| s.vocabulary.retain(|v| *v != w.as_str())));
    api.on_save_pair(|kind, id, first, second| if kind.starts_with("style") {
        // The prompt is saved as you type, which mustn't redraw the field you're typing in.
        match kind.as_str() {
            "style-name" => store::change_template(store::template(&id), |t| t.name = first.into()),
            "style-prompt" => return store::change_template(store::template(&id), |t| t.prompt = second.into()),
            // Starts as a copy of the summary, which shows what works.
            _ => store::change_template(store::template("summary"), |t| (t.key, t.name) = (format!("mine-{}", new_id()), "My style".into())),
        }
        settings_changed();
    } else { change_words(|s| {
        let id = if id.is_empty() { new_id() } else { id.to_string() };
        if kind == "snippet" {
            let new = Snippet { id: id.clone(), trigger: first.into(), text: second.into() };
            match s.snippets.iter_mut().find(|x| x.id == id) {
                Some(old) => *old = new,
                None => s.snippets.push(new),
            }
        } else {
            let new = Replacement { id: id.clone(), original: first.into(), with: second.into() };
            match s.replacements.iter_mut().find(|x| x.id == id) {
                Some(old) => *old = new,
                None => s.replacements.push(new),
            }
        }
    }) });
    api.on_remove_pair(|kind, id| change_words(|s| {
        if kind == "style" {
            store::delete_template(&id);
            if prefs::get().meetings.template == id.as_str() {
                prefs::update(|p| p.meetings.template = "summary".into());
            }
        }
        s.snippets.retain(|x| x.id != id.as_str());
        s.replacements.retain(|x| x.id != id.as_str());
    }));

    api.on_download(|id| {
        let Some(m) = models::find(&id) else { return };
        std::thread::spawn(move || {
            match models::download(m, settings_changed) {
                Ok(()) if m.is_installed() => use_if_nothing_works(m.id),
                Err(e) if !e.is_empty() => super::toast(&format!("Couldn't download {}", m.name), &e),
                _ => {}
            }
            settings_changed();
        });
    });
    api.on_cancel_download(|id| {
        if let Some(m) = models::find(&id) {
            models::cancel(&m);
        }
    });
    api.on_delete_model(|id| {
        if let Some(m) = models::find(&id) {
            engine::unload_all();
            models::delete(&m);
            settings_changed();
        }
    });
    api.on_has_key(|name, _| has_key(&name));
    api.on_save_key(|name, key| {
        if let Err(e) = platform::set_secret(&name, &key) {
            super::toast("Couldn't save the key", &e);
        }
        KEYS.lock().unwrap().take();
        use_if_nothing_works(deepgram::MODEL_ID);
        settings_changed();
    });

    api.on_listen(setup::listen);
    api.on_hold(setup::hold);
    api.on_warm_up(|| drop(std::thread::spawn(dictation::warm_up)));
    api.on_allow(|what| platform::request(match what.as_str() {
        "microphone" => Permission::Microphone,
        "typing" => Permission::Accessibility,
        _ => Permission::SystemAudio,
    }));
    api.on_check_permissions(|| pages(|api| {
        api.set_microphone_allowed(platform::permitted(Permission::Microphone));
        api.set_typing_allowed(platform::permitted(Permission::Accessibility));
        api.set_calls_allowed(platform::permitted(Permission::SystemAudio));
    }));
    api.on_open_data_folder(|| platform::reveal(&crate::data::root()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_become_blocks() {
        let b = blocks("# Title\n\n## Decided\n- **Budget**: 40\n- [ ] Write it\n| A | B |\n|---|---|\n---\nText");
        let got: Vec<_> = b.iter().map(|b| (b.kind.as_str(), b.text.as_str())).collect();
        assert_eq!(got, [("h1", "Title"), ("h2", "Decided"), ("item", "Budget: 40"), ("todo", "Write it"), ("item", "A  ·  B"), ("p", "Text")]);
    }

    #[test]
    fn days_are_named_once() {
        let today = chrono::Local::now().date_naive();
        let mut last = String::new();
        assert_eq!(first_of_day(&mut last, today), "Today");
        assert_eq!(first_of_day(&mut last, today), "");
        assert_eq!(first_of_day(&mut last, today - chrono::Days::new(1)), "Yesterday");
        assert_eq!(day(chrono::NaiveDate::from_ymd_opt(2020, 3, 5).unwrap()), "5 March 2020");
    }
}
