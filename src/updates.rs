//! Keeps Murmur up to date from its public releases. A new version is downloaded and checked in the background,
//! then put in place when you press Restart, or the next time Murmur starts.

use crate::{dictation, meetings, platform, prefs, ui};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const LATEST: &str = "https://api.github.com/repos/spoofer8/murmur-rs/releases/latest";
const FILES: &str = "https://github.com/spoofer8/murmur-rs/releases/download/";
pub const FILE: &str = if cfg!(windows) { "Murmur-RS-windows-setup.exe" } else { "Murmur-RS-mac.dmg" };
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What Settings says about updates, and whether one is waiting for a restart.
static STATUS: Mutex<(String, bool)> = Mutex::new((String::new(), false));

pub fn status() -> (String, bool) {
    STATUS.lock().unwrap().clone()
}

fn say(text: &str, ready: bool) {
    *STATUS.lock().unwrap() = (text.into(), ready);
    ui::updates_changed();
}

fn folder() -> PathBuf {
    prefs::app_dir().join("update")
}

/// "v1.2.3" or "1.2.3" as numbers, so 0.10.0 counts as newer than 0.9.0.
fn numbers(version: &str) -> Option<[u32; 3]> {
    let parts: Option<Vec<u32>> = version.strip_prefix('v').unwrap_or(version).split('.').map(|p| p.parse().ok()).collect();
    parts?.try_into().ok()
}

#[derive(Debug, PartialEq)]
struct Release {
    version: String,
    url: String,
    size: u64,
    sha256: String,
}

/// The newest release, when it's newer than `have` and has a file for this system.
fn newer(latest: &serde_json::Value, have: &str) -> Result<Option<Release>, String> {
    let version = latest["tag_name"].as_str().unwrap_or_default().trim_start_matches('v');
    let found = numbers(version).ok_or("GitHub's answer made no sense.")?;
    if Some(found) <= numbers(have) {
        return Ok(None);
    }
    let Some(file) = latest["assets"].as_array().and_then(|a| a.iter().find(|f| f["name"] == FILE)) else { return Ok(None) };
    let text = |key: &str| file[key].as_str().unwrap_or_default();
    match (text("browser_download_url"), file["size"].as_u64(), text("digest").strip_prefix("sha256:")) {
        (url, Some(size), Some(sha256)) if url.starts_with(FILES) => {
            Ok(Some(Release { version: version.into(), url: url.into(), size, sha256: sha256.into() }))
        }
        _ => Err("The new version can't be checked, so it wasn't installed.".into()),
    }
}

fn download(r: &Release, to: &Path) -> Result<(), String> {
    let reply = ureq::get(&r.url).config().timeout_global(Some(Duration::from_secs(1800))).build().call();
    let mut body = reply.map_err(|e| format!("Couldn't download the update: {e}"))?.into_body().into_reader().take(r.size + 1);
    let mut file = std::fs::File::create(to).map_err(|e| e.to_string())?;
    let (mut hasher, mut buf) = (Sha256::new(), vec![0u8; 1 << 18]);
    loop {
        let n = body.read(&mut buf).map_err(|e| format!("Couldn't download the update: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| format!("Couldn't save the update: {e}"))?;
    }
    let hex: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if hex == r.sha256 { Ok(()) } else { Err("The update arrived damaged. Murmur will try again.".into()) }
}

/// The version that's downloaded, checked and ready to install.
fn waiting() -> Option<String> {
    let version = std::fs::read_to_string(folder().join("version")).ok()?;
    (numbers(&version) > numbers(VERSION)).then_some(version)
}

fn fetch() -> Result<Option<String>, String> {
    let have = waiting();
    let reply = ureq::get(LATEST).config().timeout_global(Some(Duration::from_secs(30))).build().call();
    let latest = match reply {
        Err(ureq::Error::StatusCode(404)) => return Ok(have), // nothing released yet
        r => r.and_then(|mut r| r.body_mut().read_json()).map_err(|e| format!("Couldn't check for updates: {e}"))?,
    };
    let Some(release) = newer(&latest, have.as_deref().unwrap_or(VERSION))? else { return Ok(have) };
    log::info!("downloading version {}", release.version);
    say(&format!("Downloading {}…", release.version), false);
    let dir = folder();
    platform::clear_update(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    download(&release, &dir.join(FILE))?;
    platform::unpack_update(&dir)?;
    // Written last: an update without it was never finished.
    std::fs::write(dir.join("version"), &release.version).map_err(|e| e.to_string())?;
    Ok(Some(release.version))
}

/// Looks for a new version, and downloads it if there is one. Takes a while.
pub fn check() {
    static ONE: Mutex<()> = Mutex::new(());
    let Ok(_one) = ONE.try_lock() else { return };
    if let Err(e) = platform::can_update() {
        return say(&e, false);
    }
    let before = waiting();
    say("Checking…", false);
    match fetch() {
        Ok(None) => say("You have the newest version.", false),
        Ok(Some(v)) => {
            say(&format!("Version {v} is ready. Restart Murmur to use it."), true);
            if before.as_ref() != Some(&v) {
                log::info!("version {v} is ready");
                while busy() {
                    std::thread::sleep(Duration::from_secs(5));
                }
                ui::toast_action(&format!("Murmur RS {v} is ready"), "Restart now, or get it next time Murmur starts.", "Restart", restart);
            }
        }
        Err(e) => {
            log::warn!("update: {e}");
            say(&e, before.is_some());
        }
    }
}

/// Checks soon after Murmur starts, then a few times a day.
pub fn watch() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(20));
        loop {
            if prefs::get().auto_update {
                check();
            }
            std::thread::sleep(Duration::from_secs(6 * 3600));
        }
    });
}

fn busy() -> bool {
    dictation::phase() != dictation::Phase::Idle || meetings::recording().is_some() || meetings::working().is_some()
}

/// Puts the waiting update in place. When this works, Murmur has to quit, and the new version opens by itself.
fn install() -> Result<(), String> {
    // Gone before trying, so an update that can't be installed never stops Murmur from starting.
    std::fs::remove_file(folder().join("version")).map_err(|e| e.to_string())?;
    platform::install_update(&folder())
}

pub fn restart() {
    if busy() {
        return ui::toast("Murmur is busy", "Restart once your dictation or meeting is finished.");
    }
    match install() {
        Ok(()) => ui::quit(),
        Err(e) => {
            log::error!("update: {e}");
            say(&e, false);
            ui::toast("Couldn't update Murmur", &e);
        }
    }
}

/// At start-up: installs an update that's waiting (true: quit now), and tidies up after the last one.
pub fn install_waiting() -> bool {
    if prefs::get().auto_update && waiting().is_some() {
        match install() {
            Ok(()) => return true,
            Err(e) => log::error!("update: {e}"),
        }
    }
    platform::clear_update(&folder());
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_newer_release_that_can_be_checked_counts() {
        let release = |tag: &str, file: &str, url: &str, digest: serde_json::Value| {
            json!({ "tag_name": tag, "assets": [{ "name": "notes.txt" }, { "name": file, "browser_download_url": url, "size": 5, "digest": digest }] })
        };
        let url = format!("{FILES}v0.10.0/{FILE}");
        let good = release("v0.10.0", FILE, &url, json!("sha256:ab"));
        let expected = Release { version: "0.10.0".into(), url: url.clone(), size: 5, sha256: "ab".into() };
        assert_eq!(newer(&good, "0.9.9"), Ok(Some(expected)));
        assert_eq!(newer(&good, "0.10.0"), Ok(None));
        assert_eq!(newer(&good, "1.0.0"), Ok(None));
        // Not there yet for this system.
        assert_eq!(newer(&release("v0.10.0", "other", &url, json!("sha256:ab")), "0.9.9"), Ok(None));
        // No checksum, a file from somewhere else, or no answer at all.
        assert!(newer(&release("v0.10.0", FILE, &url, json!(null)), "0.9.9").is_err());
        assert!(newer(&release("v0.10.0", FILE, "https://example.com/x", json!("sha256:ab")), "0.9.9").is_err());
        assert!(newer(&json!({}), "0.9.9").is_err());
    }
}
