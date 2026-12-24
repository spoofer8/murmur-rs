//! Reads and changes settings by path, so each row in the window only names what it controls:
//! "/sounds" and "/meetings/detect" are preferences, "mode/name" belongs to the mode that's open.

use crate::data::{Mode, Preset, Store};
use crate::{hotkeys, platform, prefs, prompts};
use serde_json::Value;
use std::sync::Mutex;

/// The mode being edited.
pub static MODE: Mutex<Option<Mode>> = Mutex::new(None);

fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        None | Some(Value::Null) => String::new(),
        Some(v) => v.to_string(),
    }
}

pub fn get(path: &str) -> String {
    match path.strip_prefix("mode/") {
        Some(field) => {
            let mode = MODE.lock().unwrap();
            let v = mode.as_ref().and_then(|m| serde_json::to_value(m).ok()).unwrap_or_default();
            text(v.get(field))
        }
        None => text(serde_json::to_value(prefs::get()).unwrap_or_default().pointer(path)),
    }
}

/// `text` as the type the old value had. Nothing chosen is null where there was no value.
fn typed(old: &Value, new: &str) -> Value {
    match old {
        Value::Bool(_) => Value::Bool(new == "true"),
        Value::Number(_) => new.parse::<i64>().map_or(old.clone(), |n| n.into()),
        Value::Null if new.is_empty() => Value::Null,
        _ => Value::String(new.into()),
    }
}

fn changed<T: serde::Serialize + serde::de::DeserializeOwned>(all: &T, path: &str, new: &str) -> Result<T, String> {
    let mut v = serde_json::to_value(all).map_err(|e| e.to_string())?;
    let (parent, field) = path.rsplit_once('/').ok_or("not a setting")?;
    let parent = v.pointer_mut(parent).and_then(Value::as_object_mut).ok_or("not a setting")?;
    let old = parent.get(field).cloned().unwrap_or_default();
    let value = if field == "translateTo" && new.is_empty() { Value::Null } else { typed(&old, new) };
    if parent.get(field).is_none() && new.is_empty() {
        return serde_json::from_value(v).map_err(|e| e.to_string());
    }
    parent.insert(field.into(), value);
    serde_json::from_value(v).map_err(|e| e.to_string())
}

pub fn set(path: &str, new: &str) {
    if let Some(field) = path.strip_prefix("mode/") {
        let mut open = MODE.lock().unwrap();
        let Some(mode) = open.as_mut() else { return };
        match changed(mode, &format!("/{field}"), new) {
            Err(e) => log::error!("{path}: {e}"),
            Ok(mut m) => {
                if m.preset() == Preset::Custom && m.prompt.is_empty() && field == "type" {
                    m.prompt = prompts::CUSTOM_DEFAULT.into();
                }
                if let Err(e) = Store::save_mode(&m) {
                    log::error!("couldn't save the mode: {e}");
                }
                *mode = m;
            }
        }
    } else {
        match changed(&prefs::get(), path, new) {
            Err(e) => log::error!("{path}: {e}"),
            Ok(p) => prefs::update(|old| *old = p),
        }
        if path == "/launchAtLogin" {
            platform::set_launch_at_login(new == "true");
        }
        hotkeys::configure();
    }
    super::settings_changed();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_settings_by_path() {
        let p = prefs::Prefs::default();
        assert!(!changed(&p, "/sounds", "false").unwrap().sounds);
        assert_eq!(changed(&p, "/unloadAfterSeconds", "60").unwrap().unload_after_seconds, 60);
        assert_eq!(changed(&p, "/unloadAfterSeconds", "soon").unwrap().unload_after_seconds, 300);
        assert_eq!(changed(&p, "/meetings/detect", "off").unwrap().meetings.detect, "off");
        let with = changed(&p, "/modeShortcuts/mode-1", "Ctrl+M").unwrap();
        assert_eq!(with.mode_shortcuts["mode-1"], "Ctrl+M");
        assert!(changed(&p, "/modeShortcuts/mode-1", "").unwrap().mode_shortcuts.is_empty());
        assert!(changed(&p, "/nothing/here", "x").is_err());
        let m = Mode::new("a", "A", Preset::Message);
        let m = changed(&m, "/translateTo", "fr").unwrap();
        assert_eq!(m.translate_to.as_deref(), Some("fr"));
        assert_eq!(changed(&m, "/translateTo", "").unwrap().translate_to, None);
        assert_eq!(changed(&m, "/tone", "3").unwrap().tone, 3);
        // Every setting the window names has to exist.
        let known = serde_json::to_value(&p).unwrap();
        let mode = serde_json::to_value(&m).unwrap();
        let ui = include_str!("../../ui/settings.slint");
        let paths: Vec<&str> = ui.split("path: \"").skip(1).map(|s| s.split('"').next().unwrap()).collect();
        assert!(paths.len() > 30);
        for path in paths.iter().filter(|p| **p != "/modeShortcuts/") {
            match path.strip_prefix("mode/") {
                Some(f) => assert!(mode.get(f).is_some(), "{path}"),
                None => assert!(known.pointer(path).is_some(), "{path}"),
            }
        }
    }
}
