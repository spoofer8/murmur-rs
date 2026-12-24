//! Meeting records (`meetings/<id>.json`, the original Murmur's format), their files, search and templates.

use crate::data::{self, write_json};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Record {
    pub id: String,
    pub title: String,
    pub app_name: String,
    /// "2026-12-24T09:30:00Z"
    pub date: String,
    pub failed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub private_notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes_template: Option<String>,
    /// Length in seconds. Missing in the original's records.
    pub seconds: u64,
}

impl Record {
    pub fn new(app: &str, title: &str) -> Record {
        let now = chrono::Utc::now();
        // Unique enough for one computer: the time in nanoseconds plus this process.
        let id = format!("{:x}-{:x}", now.timestamp_nanos_opt().unwrap_or_default(), std::process::id());
        Record { id, title: title.into(), app_name: app.into(), date: now.format("%Y-%m-%dT%H:%M:%SZ").to_string(), ..Default::default() }
    }

    pub fn started(&self) -> chrono::DateTime<chrono::Local> {
        chrono::DateTime::parse_from_rfc3339(&self.date).map(|d| d.into()).unwrap_or_default()
    }

    pub fn transcript(&self) -> String {
        read(&self.transcript_path)
    }

    pub fn notes(&self) -> String {
        read(&self.notes_path)
    }

    /// The unprocessed microphone and call audio. They're deleted once the meeting has been transcribed.
    pub fn tracks(&self) -> [PathBuf; 2] {
        ["mic", "call"].map(|t| folder("recordings").join(format!("{}_{t}.pcm", self.id)))
    }

    /// Where this meeting's files go: "20261224_0930_weekly_sync_18a2f3".
    pub fn stem(&self) -> String {
        let slug: String = self.title.to_lowercase().chars().map(|c| if c == ' ' { '_' } else { c }).filter(|c| c.is_alphanumeric() || "-_".contains(*c)).take(60).collect();
        let slug = if slug.is_empty() { "meeting".into() } else { slug };
        let unique: String = self.id.chars().filter(|c| *c != '-').rev().take(8).collect();
        format!("{}_{slug}_{}", self.started().format("%Y%m%d_%H%M"), unique.to_lowercase())
    }

    pub fn write_transcript(&mut self, text: &str) -> Result<(), String> {
        let path = self.transcript_path.clone().filter(|p| p.starts_with(data::root())).unwrap_or_else(|| folder("protocols").join(self.stem() + ".txt"));
        write_private(&path, text)?;
        self.transcript_path = Some(path);
        Ok(())
    }

    pub fn write_notes(&mut self, text: &str) -> Result<(), String> {
        let path = self.notes_path.clone().filter(|p| p.starts_with(data::root())).unwrap_or_else(|| folder("protocols").join(self.stem() + ".md"));
        write_private(&path, text)?;
        self.notes_path = Some(path);
        Ok(())
    }

    /// The speakers in the transcript, in order of appearance.
    pub fn speakers(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for l in lines(&self.transcript()) {
            if !l.who.is_empty() && !out.contains(&l.who) {
                out.push(l.who);
            }
        }
        out
    }

    /// Gives a speaker a name, in the transcript and in the notes.
    pub fn rename_speaker(&mut self, from: &str, to: &str) -> Result<(), String> {
        let to = to.trim().replace([':', '[', ']', '\n'], "");
        if to.is_empty() || to == from {
            return Ok(());
        }
        let renamed: String = lines(&self.transcript()).into_iter().map(|mut l| {
            if l.who == from {
                l.who = to.clone();
            }
            l.to_string() + "\n"
        }).collect();
        self.write_transcript(&renamed)?;
        let notes = self.notes();
        if !notes.is_empty() {
            let whole = regex::Regex::new(&format!(r"\b{}\b", regex::escape(from))).map_err(|e| e.to_string())?;
            self.write_notes(&whole.replace_all(&notes, regex::NoExpand(&to)))?;
        }
        Ok(())
    }
}

/// Meetings are private: only you can read the files.
fn write_private(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|e| format!("Couldn't save {}: {e}", path.display()))?;
    #[cfg(unix)]
    let _ = std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    Ok(())
}

fn read(path: &Option<PathBuf>) -> String {
    path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default()
}

pub fn folder(name: &str) -> PathBuf {
    data::dir(&format!("meetings/{name}"))
}

/// One line of a transcript: `[01:05] Sarah: Let's start.`
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub at: u64,
    pub who: String,
    pub text: String,
}

impl std::fmt::Display for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "[{}] {}{}", clock(self.at), if self.who.is_empty() { String::new() } else { format!("{}: ", self.who) }, self.text)
    }
}

pub fn clock(s: u64) -> String {
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) }
}

pub fn lines(transcript: &str) -> Vec<Line> {
    transcript.lines().filter_map(|l| {
        let (time, rest) = l.trim().strip_prefix('[')?.split_once("] ")?;
        let at = time.split(':').try_fold(0u64, |a, p| p.parse::<u64>().ok().map(|v| a * 60 + v))?;
        let (who, text) = rest.split_once(": ").filter(|(w, _)| w.len() <= 60).unwrap_or(("", rest));
        Some(Line { at, who: who.into(), text: text.into() })
    }).collect()
}

/// Imported records point into the original Murmur's folder, which is never written to. Uses the copies here.
fn localise(p: &mut Option<PathBuf>) {
    if let Some(rest) = p.as_ref().and_then(|p| p.strip_prefix(data::original_root()).ok()) {
        *p = Some(data::root().join(rest)).filter(|p| p.exists());
    }
}

pub fn list() -> Vec<Record> {
    let mut all: Vec<Record> = std::fs::read_dir(data::dir("meetings")).into_iter().flatten().flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice::<Record>(&std::fs::read(e.path()).ok()?).ok())
        .filter(|r| !r.id.is_empty())
        .collect();
    for r in &mut all {
        localise(&mut r.notes_path);
        localise(&mut r.transcript_path);
        localise(&mut r.audio_path);
    }
    all.sort_by(|a, b| b.date.cmp(&a.date));
    all
}

pub fn find(id: &str) -> Option<Record> {
    list().into_iter().find(|r| r.id == id)
}

fn file(id: &str) -> Option<PathBuf> {
    let safe = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    safe.then(|| data::dir("meetings").join(format!("{id}.json")))
}

pub fn save(r: &Record) {
    if let Some(Err(e)) = file(&r.id).map(|f| write_json(&f, r)) {
        log::error!("couldn't save the meeting: {e}");
    }
}

/// Deletes a meeting with its notes, transcript and audio (only ever files in Murmur RS's own folder).
pub fn delete(id: &str) {
    let Some(r) = find(id) else { return };
    let ours = data::root();
    let kept = [r.notes_path.clone(), r.transcript_path.clone(), r.audio_path.clone()].into_iter().flatten().chain(r.tracks());
    for f in kept.filter(|f| f.starts_with(&ours)) {
        let _ = std::fs::remove_file(f);
    }
    if let Some(f) = file(id) {
        let _ = std::fs::remove_file(f);
    }
}

pub struct Hit {
    pub record: Record,
    pub snippet: String,
}

/// Searches titles, apps, your notes, the meeting notes and the transcript.
pub fn search(query: &str) -> Vec<Hit> {
    let q = query.trim().to_lowercase();
    list().into_iter().filter_map(|r| {
        if q.is_empty() {
            return Some(Hit { record: r, snippet: String::new() });
        }
        let own = r.private_notes.clone().unwrap_or_default();
        let found = [r.transcript(), r.notes(), own].iter().find_map(|t| snippet(&q, t));
        let named = r.title.to_lowercase().contains(&q) || r.app_name.to_lowercase().contains(&q);
        (found.is_some() || named).then(|| Hit { record: r, snippet: found.unwrap_or_default() })
    }).collect()
}

/// The line containing `q` (already lowercase), cut to about 100 characters around it.
fn snippet(q: &str, text: &str) -> Option<String> {
    let line = text.lines().find(|l| l.to_lowercase().contains(q))?.trim();
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= 110 {
        return Some(line.into());
    }
    let at = line.to_lowercase().find(q).map_or(0, |b| line.to_lowercase()[..b].chars().count());
    let (from, to) = (at.saturating_sub(40), (at + q.chars().count() + 60).min(chars.len()));
    let cut: String = chars[from.min(to)..to].iter().collect();
    Some(format!("{}{cut}{}", if from > 0 { "…" } else { "" }, if to < chars.len() { "…" } else { "" }))
}

// MARK: templates

/// What the notes should look like. Yours are saved as `meeting-templates/<key>.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Template {
    pub key: String,
    pub name: String,
    pub prompt: String,
}

pub fn templates() -> Vec<Template> {
    let built_in = |key: &str, name: &str, prompt: &str| Template { key: key.into(), name: name.into(), prompt: prompt.into() };
    let mut all = vec![
        built_in("summary", "Summary", include_str!("../../assets/prompts/notes-summary.txt")),
        built_in("actions", "Action items", include_str!("../../assets/prompts/notes-actions.txt")),
        built_in("email", "Follow-up email", include_str!("../../assets/prompts/notes-email.txt")),
    ];
    let mut own: Vec<Template> = std::fs::read_dir(data::dir("meeting-templates")).into_iter().flatten().flatten()
        .filter_map(|e| serde_json::from_slice::<Template>(&std::fs::read(e.path()).ok()?).ok())
        .filter(|t| !t.key.is_empty() && !t.prompt.trim().is_empty() && !all.iter().any(|b| b.key == t.key))
        .collect();
    own.sort_by_key(|t| t.name.to_lowercase());
    all.extend(own);
    all
}

pub fn template(key: &str) -> Template {
    let mut all = templates();
    let i = all.iter().position(|t| t.key == key).unwrap_or(0);
    all.swap_remove(i)
}

fn template_file(key: &str) -> Option<PathBuf> {
    let safe = !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && !key.contains("..");
    safe.then(|| data::dir("meeting-templates").join(format!("{key}.json")))
}

/// Whether it can be changed; the ones that come with Murmur can't.
pub fn is_yours(t: &Template) -> bool {
    template_file(&t.key).is_some_and(|f| f.exists())
}

pub fn change_template(t: Template, f: impl FnOnce(&mut Template)) {
    let mut t = t;
    f(&mut t);
    if let Some(Err(e)) = template_file(&t.key).map(|f| write_json(&f, &t)) {
        log::error!("couldn't save the template: {e}");
    }
}

pub fn delete_template(key: &str) {
    if let Some(f) = template_file(key) {
        let _ = std::fs::remove_file(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_lines() {
        let t = "[00:07] S2: Hello there: friend\n[1:02:03] Me: Right.\nnot a line\n[00:09] no speaker";
        let l = lines(t);
        assert_eq!(l.len(), 3);
        assert_eq!((l[0].at, l[0].who.as_str(), l[0].text.as_str()), (7, "S2", "Hello there: friend"));
        assert_eq!(l[1].at, 3723);
        assert_eq!(l[2].who, "");
        assert_eq!(l.iter().map(|l| l.to_string() + "\n").collect::<String>(), "[00:07] S2: Hello there: friend\n[1:02:03] Me: Right.\n[00:09] no speaker\n");
    }

    #[test]
    fn snippets_centre_on_the_match() {
        let long = format!("{} budget {}", "a".repeat(200), "b".repeat(200));
        let s = snippet("budget", &long).unwrap();
        assert!(s.starts_with('…') && s.ends_with('…') && s.contains("budget") && s.chars().count() < 115);
        assert_eq!(snippet("x", "nothing"), None);
        assert!(snippet("é", &"É café ".repeat(40)).is_some(), "cuts between characters, not bytes");
    }

    #[test]
    fn reads_the_original_format() {
        let r: Record = serde_json::from_str(r#"{"appName":"Zoom","date":"2026-11-13T15:47:00Z","failed":false,"id":"D2C8E266-CC9F-4D2E-9036-F41B17FA40EC","title":"Weekly Sync / Q4","warnings":[],"participants":["A"]}"#).unwrap();
        assert!(r.stem().starts_with("20261113_1547_weekly_sync__q4_"), "{}", r.stem());
        assert!(file(&r.id).is_some() && file("../x").is_none() && template_file("../x").is_none() && template_file("..").is_none());
    }
}
