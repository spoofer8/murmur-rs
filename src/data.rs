//! Murmur's files, in the same layout and JSON shapes as the original Murmur (and Superwhisper):
//! `~/murmur-rs/modes/<key>.json`, `settings/settings.json`, `recordings/<unix-ts>/meta.json`, `models/`.

use chrono::NaiveDateTime;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::path::PathBuf;

// MARK: paths

pub fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

/// Murmur's data folder. `MURMUR_HOME` moves everything elsewhere, for tests.
pub fn root() -> PathBuf {
    match std::env::var_os("MURMUR_HOME") {
        Some(d) => PathBuf::from(d).join("murmur"),
        None => home().join("murmur-rs"),
    }
}

/// The original Murmur's folder. Only ever read.
pub fn original_root() -> PathBuf {
    match std::env::var_os("MURMUR_HOME") {
        Some(d) => PathBuf::from(d).join("original"),
        None => home().join("murmur"),
    }
}

/// First run: copies modes, vocabulary, history and meetings from the original Murmur. Files that already
/// exist here are kept, and nothing in the original folder changes.
pub fn import_original() -> usize {
    fn copy(from: &std::path::Path, to: &std::path::Path, n: &mut usize) {
        for e in std::fs::read_dir(from).into_iter().flatten().flatten() {
            let (src, dst) = (e.path(), to.join(e.file_name()));
            if src.is_dir() {
                copy(&src, &dst, n);
            } else if !dst.exists() && std::fs::create_dir_all(to).is_ok() && std::fs::copy(&src, &dst).is_ok() {
                *n += 1;
            }
        }
    }
    let mut n = 0;
    for part in ["modes", "settings", "recordings", "meetings", "meeting-templates"] {
        copy(&original_root().join(part), &root().join(part), &mut n);
    }
    n
}

pub fn dir(name: &str) -> PathBuf {
    let d = root().join(name);
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn settings_file() -> PathBuf {
    dir("settings").join("settings.json")
}

pub fn write_json<T: Serialize>(path: &std::path::Path, value: &T) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(tmp, path)
}

// MARK: modes

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    Message,
    Voice,
    Mail,
    Note,
    Super,
    Custom,
}

impl Preset {
    pub fn from_type(t: &str) -> Preset {
        match t {
            "message" => Preset::Message,
            "voice" => Preset::Voice,
            "mail" => Preset::Mail,
            "note" => Preset::Note,
            "super" => Preset::Super,
            _ => Preset::Custom,
        }
    }
    pub fn has_tone(self) -> bool {
        matches!(self, Preset::Message | Preset::Mail | Preset::Note)
    }
    pub fn uses_language_model(self) -> bool {
        self != Preset::Voice
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PromptExample {
    pub id: String,
    pub input: String,
    pub output: String,
}

/// One mode file. Field names match Superwhisper's schema; unknown fields are ignored and missing ones defaulted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Mode {
    pub key: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub icon_name: String,
    pub description: String,
    pub prompt: String,
    pub prompt_examples: Vec<PromptExample>,
    pub language: String,
    #[serde(rename = "voiceModelID")]
    pub voice_model_id: String,
    #[serde(rename = "languageModelID")]
    pub language_model_id: String,
    pub activation_apps: Vec<String>,
    pub activation_sites: Vec<String>,
    pub autocapitalize_insert: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_paste: Option<bool>,
    pub context_from_active_application: bool,
    pub context_from_clipboard: bool,
    pub context_from_selection: bool,
    pub context_template: String,
    pub diarize: bool,
    pub literal_punctuation: bool,
    pub realtime_output: bool,
    pub script: String,
    pub script_enabled: bool,
    pub translate_to_english: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translate_to: Option<String>,
    pub use_system_audio: bool,
    pub tone: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound_while_recording: Option<String>,
    pub version: i32,
}

impl Default for Mode {
    fn default() -> Self {
        Mode {
            key: "default".into(),
            name: "Semi-formal".into(),
            kind: "message".into(),
            icon_name: String::new(),
            description: String::new(),
            prompt: String::new(),
            prompt_examples: vec![],
            language: "en".into(),
            voice_model_id: crate::engine::models::PARAKEET.id.into(),
            language_model_id: crate::engine::models::TINY_AYA.id.into(),
            activation_apps: vec![],
            activation_sites: vec![],
            autocapitalize_insert: true,
            auto_paste: None,
            context_from_active_application: false,
            context_from_clipboard: false,
            context_from_selection: false,
            context_template: "Use the copied text as context to complete this task.\n\nCopied text: ".into(),
            diarize: false,
            literal_punctuation: false,
            realtime_output: false,
            script: String::new(),
            script_enabled: false,
            translate_to_english: false,
            translate_to: None,
            use_system_audio: false,
            tone: 2,
            sound_while_recording: None,
            version: 1,
        }
    }
}

impl Mode {
    pub fn preset(&self) -> Preset {
        Preset::from_type(&self.kind)
    }
    /// Translate as you dictate: the language the result is written in (None = same as `language`).
    pub fn output_language(&self) -> Option<String> {
        self.translate_to.clone().or_else(|| self.translate_to_english.then(|| "en".to_string()))
    }
    pub fn is_meeting(&self) -> bool {
        self.kind == "meeting"
    }
    pub fn new(key: &str, name: &str, preset: Preset) -> Mode {
        let mut m = Mode { key: key.into(), name: name.into(), kind: serde_json::to_value(preset).unwrap().as_str().unwrap().into(), ..Default::default() };
        if preset == Preset::Custom {
            m.prompt = crate::prompts::CUSTOM_DEFAULT.into();
        }
        if preset == Preset::Super {
            m.context_from_active_application = true;
            m.context_from_clipboard = true;
            m.context_from_selection = true;
        }
        m
    }
}

// MARK: settings.json

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Replacement {
    pub id: String,
    pub original: String,
    pub with: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Snippet {
    pub id: String,
    pub trigger: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SettingsFile {
    pub mode_keys: Vec<String>,
    #[serde(rename = "favoriteModelIDs")]
    pub favorite_model_ids: Vec<String>,
    pub replacements: Vec<Replacement>,
    pub vocabulary: Vec<String>,
    pub snippets: Vec<Snippet>,
}

impl Default for SettingsFile {
    fn default() -> Self {
        SettingsFile { mode_keys: vec!["default".into()], favorite_model_ids: vec![], replacements: vec![], vocabulary: vec![], snippets: vec![] }
    }
}

// MARK: store

/// Modes and settings.json, read from disk on every change so edits from the UI and the pipeline agree.
pub struct Store;

impl Store {
    pub fn settings() -> SettingsFile {
        std::fs::read(settings_file()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
    }

    pub fn save_settings(s: &SettingsFile) {
        let _ = write_json(&settings_file(), s);
    }

    /// Modes in the user's order; the default mode always exists.
    pub fn modes() -> Vec<Mode> {
        let dir = dir("modes");
        let mut modes: Vec<Mode> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok())
            .collect();
        if !modes.iter().any(|m| m.key == "default") {
            let d = Mode::default();
            let _ = write_json(&dir.join("default.json"), &d);
            modes.push(d);
        }
        let order = Self::settings().mode_keys;
        modes.sort_by_key(|m| (order.iter().position(|k| *k == m.key).unwrap_or(usize::MAX), m.name.clone()));
        modes
    }

    pub fn save_mode(m: &Mode) -> Result<(), String> {
        if m.key.is_empty() || m.key.contains(['/', '\\', '.']) {
            return Err("Invalid mode key".into());
        }
        write_json(&dir("modes").join(format!("{}.json", m.key)), m).map_err(|e| e.to_string())?;
        let mut s = Self::settings();
        if !s.mode_keys.contains(&m.key) {
            s.mode_keys.push(m.key.clone());
            Self::save_settings(&s);
        }
        Ok(())
    }

    pub fn delete_mode(key: &str) {
        if key == "default" || key.contains(['/', '\\', '.']) {
            return;
        }
        let _ = std::fs::remove_file(dir("modes").join(format!("{key}.json")));
        let mut s = Self::settings();
        s.mode_keys.retain(|k| k != key);
        Self::save_settings(&s);
        if crate::prefs::get().active_mode_key == key {
            crate::prefs::update(|p| p.active_mode_key = "default".into());
        }
    }

    pub fn active_mode() -> Mode {
        let key = crate::prefs::get().active_mode_key;
        let modes = Self::modes();
        modes.iter().find(|m| m.key == key).cloned().unwrap_or_else(|| modes.into_iter().next().unwrap_or_default())
    }

    /// The mode whose activation list names the foreground app (by .exe name), else the active mode.
    pub fn mode_for_app(exe: Option<&str>) -> Mode {
        if let Some(exe) = exe {
            if let Some(m) = Self::modes().into_iter().find(|m| !m.is_meeting() && m.activation_apps.iter().any(|a| a.eq_ignore_ascii_case(exe))) {
                return m;
            }
        }
        Self::active_mode()
    }
}

// MARK: recordings

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// `recordings/<unix-ts>/meta.json`. Field names follow Superwhisper's meta.json.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordingMeta {
    #[serde(skip_deserializing)]
    pub folder: String,
    #[serde(serialize_with = "ser_local", deserialize_with = "de_local")]
    pub datetime: NaiveDateTime,
    pub duration: i64,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_command: Option<String>,
    pub mode_key: String,
    pub mode_name: String,
    pub model_key: String,
    pub model_name: String,
    pub language_model_key: String,
    pub language_model_name: String,
    pub language_selected: String,
    pub raw_result: String,
    pub llm_result: String,
    pub result: String,
    pub segments: Vec<Segment>,
    pub prompt: String,
    pub processing_time: i64,
    pub language_model_processing_time: i64,
    pub recording_device: String,
    pub app_name: String,
    #[serde(rename = "appBundleID")]
    pub app_bundle_id: String,
    pub app_version: String,
}

impl Default for RecordingMeta {
    fn default() -> Self {
        RecordingMeta {
            folder: String::new(),
            datetime: chrono::Local::now().naive_local(),
            duration: 0,
            kind: "dictation".into(),
            voice_command: None,
            mode_key: "default".into(),
            mode_name: String::new(),
            model_key: String::new(),
            model_name: String::new(),
            language_model_key: String::new(),
            language_model_name: String::new(),
            language_selected: "en".into(),
            raw_result: String::new(),
            llm_result: String::new(),
            result: String::new(),
            segments: vec![],
            prompt: String::new(),
            processing_time: 0,
            language_model_processing_time: 0,
            recording_device: String::new(),
            app_name: String::new(),
            app_bundle_id: String::new(),
            app_version: env!("CARGO_PKG_VERSION").into(),
        }
    }
}

const LOCAL_FMT: &str = "%Y-%m-%dT%H:%M:%S";

fn ser_local<S: Serializer>(d: &NaiveDateTime, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&d.format(LOCAL_FMT).to_string())
}

fn de_local<'de, D: Deserializer<'de>>(d: D) -> Result<NaiveDateTime, D::Error> {
    let s = String::deserialize(d)?;
    Ok(NaiveDateTime::parse_from_str(&s, LOCAL_FMT).unwrap_or_default())
}

/// The recordings folder, newest first.
pub struct History;

impl History {
    pub fn list() -> Vec<RecordingMeta> {
        let mut items: Vec<RecordingMeta> = std::fs::read_dir(dir("recordings"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let mut m: RecordingMeta = serde_json::from_slice(&std::fs::read(e.path().join("meta.json")).ok()?).ok()?;
                m.folder = e.file_name().to_string_lossy().into_owned();
                Some(m)
            })
            .collect();
        items.sort_by(|a, b| b.datetime.cmp(&a.datetime));
        items
    }

    /// Creates `recordings/<unix-ts>/` and returns its folder name.
    pub fn new_folder() -> String {
        let base = dir("recordings");
        let mut ts = chrono::Utc::now().timestamp();
        while base.join(ts.to_string()).exists() {
            ts += 1;
        }
        let _ = std::fs::create_dir_all(base.join(ts.to_string()));
        ts.to_string()
    }

    pub fn folder_path(folder: &str) -> Option<PathBuf> {
        (!folder.is_empty() && folder.chars().all(|c| c.is_ascii_digit())).then(|| dir("recordings").join(folder))
    }

    /// The saved audio, in Murmur's own format or one of the older apps'.
    pub fn audio(folder: &str) -> Option<PathBuf> {
        let dir = Self::folder_path(folder)?;
        ["output.opus", "output.m4a", "output.wav"].iter().map(|f| dir.join(f)).find(|p| p.exists())
    }

    pub fn save(m: &RecordingMeta) {
        if let Some(p) = Self::folder_path(&m.folder) {
            let _ = write_json(&p.join("meta.json"), m);
        }
    }

    pub fn delete(folder: &str) {
        if let Some(p) = Self::folder_path(folder) {
            let _ = std::fs::remove_dir_all(p);
        }
    }
}

// MARK: replacements

/// Whole-word, case-insensitive, longest original first.
pub fn apply_replacements(items: &[Replacement], text: &str) -> String {
    let mut sorted: Vec<&Replacement> = items.iter().filter(|r| !r.original.is_empty()).collect();
    sorted.sort_by_key(|r| std::cmp::Reverse(r.original.chars().count()));
    let mut out = text.to_string();
    for r in sorted {
        if let Ok(re) = regex::Regex::new(&format!("(?i){}", regex::escape(&r.original))) {
            out = replace_whole_words(&re, &out, |_| r.with.clone());
        }
    }
    out
}

/// Replaces matches of `re` that aren't glued to letters or digits on either side.
pub fn replace_whole_words(re: &regex::Regex, text: &str, mut with: impl FnMut(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut at = 0;
    while let Some(m) = re.find_at(text, at) {
        let before_ok = text[..m.start()].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let after_ok = text[m.end()..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok && !m.is_empty() {
            out.push_str(&text[last..m.start()]);
            out.push_str(&with(m.as_str()));
            last = m.end();
            at = m.end();
        } else {
            at = m.start() + text[m.start()..].chars().next().map_or(1, |c| c.len_utf8());
        }
        if at >= text.len() {
            break;
        }
    }
    out.push_str(&text[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rep(o: &str, w: &str) -> Replacement {
        Replacement { id: String::new(), original: o.into(), with: w.into() }
    }

    #[test]
    fn replacements_are_whole_word_case_insensitive_longest_first() {
        let r = vec![rep("super whisper", "Superwhisper"), rep("super", "SUPER")];
        assert_eq!(apply_replacements(&r, "I use Super Whisper daily"), "I use Superwhisper daily");
        assert_eq!(apply_replacements(&r, "superb"), "superb");
        assert_eq!(apply_replacements(&[rep("a.b", "$1")], "x a.b y"), "x $1 y");
    }

    #[test]
    fn decodes_superwhisper_mode_file() {
        let json = r#"{"key":"custom","name":"Message","type":"message","languageModelID":"sl-1","prompt":"x","autoPaste":false,"activationApps":[]}"#;
        let m: Mode = serde_json::from_str(json).unwrap();
        assert_eq!(m.preset(), Preset::Message);
        assert_eq!(m.auto_paste, Some(false));
        assert_eq!(m.language, "en");
        assert_eq!(m.tone, 2);
        let back: Mode = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn meta_round_trips_local_time() {
        let json = r#"{"datetime":"2026-11-12T16:54:01","duration":1200,"result":"hi"}"#;
        let m: RecordingMeta = serde_json::from_str(json).unwrap();
        assert_eq!(m.datetime.format(LOCAL_FMT).to_string(), "2026-11-12T16:54:01");
        assert!(serde_json::to_string(&m).unwrap().contains(r#""datetime":"2026-11-12T16:54:01""#));
    }
}
