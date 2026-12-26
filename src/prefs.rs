//! App preferences, in `prefs.json` in the system's app-data folder. Modes, vocabulary and history live
//! in the data folder instead (see `data.rs`).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{LazyLock, RwLock};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    pub onboarded: bool,
    pub active_mode_key: String,
    pub theme: String, // system | light | dark
    /// Show the recorder while dictating.
    pub show_recorder: bool,
    pub small_recorder: bool,
    /// How the recorder draws your voice, and its colours: ids from `ui/visualizer.rs`.
    pub visualizer: String,
    pub visualizer_colour: String,
    /// Your words on the recorder while you speak (English, when the live model is downloaded).
    pub live_text: bool,
    pub push_to_talk: String, // a key name such as "RightCmd", or "" for none
    pub shortcut_toggle: String,
    pub shortcut_edit: String,
    pub shortcut_paste_last: String,
    pub shortcut_undo_last: String,
    /// Mode key → shortcut that dictates with that mode.
    pub mode_shortcuts: std::collections::BTreeMap<String, String>,
    pub voice_commands: bool,
    pub learn_corrections: bool,
    pub paste_result: bool,
    pub keep_clipboard: bool,
    pub hold_shift_auto_send: bool,
    pub silence_removal: bool,
    pub dynamic_normalization: bool,
    pub sounds: bool,
    pub sound_volume: f32,
    pub playback_while_recording: String, // keep | lower | mute
    pub microphone: String,               // "" = system default
    pub launch_at_login: bool,
    pub auto_update: bool,
    /// Free idle local models after this long; 0 keeps them loaded.
    pub unload_after_seconds: u32,
    /// Windows: unload the models while a game is running.
    pub game_mode: bool,
    /// Windows: dictate with Deepgram during a game, so no voice model has to load. Off unless you ask: it sends your voice out.
    pub cloud_in_games: bool,
    pub meetings: MeetingPrefs,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct MeetingPrefs {
    pub detect: String, // off | ask | record
    /// Apps never to ask about again.
    pub never: Vec<String>,
    pub voice_model: String,
    pub language: String,
    pub identify_speakers: bool,
    pub cancel_echo: bool,
    /// Show what's being said while the meeting is still going.
    pub live_transcript: bool,
    pub notes: String, // aya | claude | openai | none
    pub notes_language: String,
    pub template: String,
    pub openai_endpoint: String,
    pub openai_model: String,
    pub notion_page: String,
}

impl Default for MeetingPrefs {
    fn default() -> Self {
        MeetingPrefs {
            detect: "ask".into(),
            never: vec![],
            voice_model: crate::engine::models::PARAKEET.id.into(),
            language: "en".into(),
            identify_speakers: true,
            cancel_echo: true,
            live_transcript: false,
            notes: "aya".into(),
            notes_language: "English".into(),
            template: "summary".into(),
            openai_endpoint: "http://localhost:11434/v1".into(),
            openai_model: String::new(),
            notion_page: String::new(),
        }
    }
}

impl Default for Prefs {
    fn default() -> Self {
        let mac = cfg!(target_os = "macos");
        let key = |m: &str, w: &str| if mac { m.to_string() } else { w.to_string() };
        Prefs {
            onboarded: false,
            active_mode_key: "default".into(),
            theme: "system".into(),
            show_recorder: true,
            small_recorder: false,
            visualizer: "aurora".into(),
            visualizer_colour: "mono".into(),
            live_text: true,
            push_to_talk: key("RightCmd", "RightCtrl"),
            shortcut_toggle: key("Alt+Space", "Ctrl+Shift+Space"),
            shortcut_edit: key("Alt+Cmd+E", "Ctrl+Alt+E"),
            shortcut_paste_last: key("Alt+Cmd+V", "Ctrl+Alt+V"),
            shortcut_undo_last: key("Alt+Cmd+Z", "Ctrl+Alt+Z"),
            mode_shortcuts: Default::default(),
            voice_commands: true,
            learn_corrections: true,
            paste_result: true,
            keep_clipboard: true,
            hold_shift_auto_send: false,
            silence_removal: true,
            dynamic_normalization: false,
            sounds: true,
            sound_volume: 0.6,
            playback_while_recording: "lower".into(),
            microphone: String::new(),
            launch_at_login: false,
            auto_update: true,
            unload_after_seconds: 300,
            game_mode: true,
            cloud_in_games: false,
            meetings: MeetingPrefs::default(),
        }
    }
}

/// A test copy opened next to the installed app: it stays away from saved keys and the Dock.
pub fn is_preview() -> bool {
    cfg!(debug_assertions) && std::env::var_os("MURMUR_PREVIEW").is_some()
}

/// Preferences and the log.
pub fn app_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("MURMUR_HOME") {
        return PathBuf::from(d).join("app");
    }
    let base = if cfg!(windows) { std::env::var_os("APPDATA").map(PathBuf::from) } else { None };
    base.unwrap_or_else(|| crate::data::home().join("Library/Application Support")).join("Murmur RS")
}

static PREFS: LazyLock<RwLock<Prefs>> =
    LazyLock::new(|| RwLock::new(std::fs::read(app_dir().join("prefs.json")).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()));

pub fn get() -> Prefs {
    PREFS.read().unwrap().clone()
}

/// Runs `copy` and carries over your settings from the original Murmur, the first time only: later, a recording
/// you deleted here would come back. Saving the settings comes last, so a first run that was cut short starts again.
pub fn on_first_run(copy: impl FnOnce() -> usize) -> usize {
    if app_dir().join("prefs.json").exists() {
        return 0;
    }
    let copied = copy();
    let theirs = if std::env::var_os("MURMUR_HOME").is_some() { serde_json::json!({}) } else { crate::platform::original_settings() };
    let theirs = serde_json::from_value(theirs).unwrap_or_else(|e| {
        log::warn!("the original's settings: {e}");
        Prefs::default()
    });
    update(|p| *p = theirs);
    copied
}

/// Changes and saves the preferences.
pub fn update(f: impl FnOnce(&mut Prefs)) {
    let mut p = PREFS.write().unwrap();
    f(&mut p);
    let _ = std::fs::create_dir_all(app_dir());
    if let Err(e) = crate::data::write_json(&app_dir().join("prefs.json"), &*p) {
        log::error!("couldn't save preferences: {e}");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_update_never_sends_your_voice_out_by_itself() {
        let old: super::Prefs = serde_json::from_str(r#"{"gameMode":true}"#).unwrap();
        assert!(old.game_mode && !old.cloud_in_games);
    }
}
