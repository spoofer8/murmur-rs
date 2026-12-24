//! Voice commands and snippets, the same rules as Murmur for Mac (DictationExtras.swift).

use crate::data::{replace_whole_words, Snippet};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Debug, PartialEq)]
pub struct CommandResult {
    pub text: String,
    pub undo_last_dictation: bool,
}

static ERASE_ONLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:scratch|delete|undo) that$").unwrap());
static ERASE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[,;:]?\s*\b(?:scratch|delete|undo) that\b[.,!?;:]*").unwrap());
static PARAGRAPH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[,;:]?\s*\b(?:new|next) paragraph\b[.,!?;:]*\s*").unwrap());
static LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[,;:]?\s*\b(?:new|next) line\b[.,!?;:]*\s*").unwrap());

fn ends_sentence(c: char) -> bool {
    ".!?\n".contains(c)
}

fn capitalize_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// "new line", "new paragraph", and "scratch that" / "delete that" / "undo that" (removes the sentence
/// before it). Said on their own, the last three undo the previous dictation instead.
pub fn apply_voice_commands(input: &str) -> CommandResult {
    let bare: String = input.to_lowercase().chars().filter(|c| c.is_alphabetic() || *c == ' ').collect();
    if ERASE_ONLY.is_match(bare.trim()) {
        return CommandResult { text: String::new(), undo_last_dictation: true };
    }
    let mut text = input.to_string();
    // "…tomorrow at five. Actually six, scratch that." → "…tomorrow at five."
    while let Some(m) = ERASE.find(&text) {
        let mut before = text[..m.start()].trim_end_matches([' ', ',', ';', ':']).to_string();
        // Drop back to the previous sentence end (keeping its punctuation) or line break.
        let body = match before.chars().last() {
            Some(c) if ".!?".contains(c) => &before[..before.len() - c.len_utf8()],
            _ => &before[..],
        };
        before = match body.char_indices().rev().find(|(_, c)| ends_sentence(*c)) {
            Some((i, c)) => body[..i + c.len_utf8()].to_string(),
            None => String::new(),
        };
        let mut after = text[m.end()..].trim_start_matches(' ').to_string();
        if before.is_empty() || before.chars().last().is_some_and(ends_sentence) {
            after = capitalize_first(&after);
        }
        let sep = if before.is_empty() || before.ends_with('\n') || after.is_empty() { "" } else { " " };
        text = format!("{before}{sep}{after}");
    }
    // "first point new paragraph second point" → "first point\n\nsecond point"
    text = PARAGRAPH.replace_all(&text, "\n\n").into_owned();
    text = LINE.replace_all(&text, "\n").into_owned();
    // Capitalise the first letter after each line break.
    let mut out = String::with_capacity(text.len());
    let mut cap_next = false;
    for ch in text.chars() {
        if cap_next && ch.is_alphabetic() {
            out.extend(ch.to_uppercase());
            cap_next = false;
            continue;
        }
        out.push(ch);
        if ch == '\n' {
            cap_next = true;
        } else if !ch.is_whitespace() {
            cap_next = false;
        }
    }
    CommandResult { text: out.trim_matches(' ').to_string(), undo_last_dictation: false }
}

fn normalized(s: &str) -> String {
    s.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The snippet text when the whole dictation is a trigger ("my address", "insert my address").
pub fn whole_snippet(text: &str, snippets: &[Snippet]) -> Option<String> {
    let n = normalized(text);
    snippets
        .iter()
        .find(|s| {
            let t = normalized(&s.trigger);
            !t.is_empty() && (n == t || n == format!("insert {t}") || n == format!("paste {t}"))
        })
        .map(|s| s.text.clone())
}

/// Replaces triggers inside `text` with ⟦1⟧, ⟦2⟧… so the cleanup model leaves them alone.
pub fn protect_snippets(text: &str, snippets: &[Snippet]) -> (String, HashMap<String, String>) {
    let mut out = text.to_string();
    let mut map = HashMap::new();
    let mut sorted: Vec<&Snippet> = snippets.iter().filter(|s| !normalized(&s.trigger).is_empty()).collect();
    sorted.sort_by_key(|s| std::cmp::Reverse(s.trigger.chars().count()));
    for s in sorted {
        let words: Vec<String> = normalized(&s.trigger).split(' ').map(regex::escape).collect();
        let Ok(re) = Regex::new(&format!(r"(?i)(?:insert\s+)?{}", words.join(r"[\s,.-]+"))) else { continue };
        out = replace_whole_words(&re, &out, |_| {
            let key = format!("⟦{}⟧", map.len() + 1);
            map.insert(key.clone(), s.text.clone());
            key
        });
    }
    (out, map)
}

/// Swaps placeholders back. None when the cleanup model dropped or changed one.
pub fn restore_snippets(text: &str, map: &HashMap<String, String>) -> Option<String> {
    let mut out = text.to_string();
    for (k, v) in map {
        if !out.contains(k.as_str()) {
            return None;
        }
        out = out.replace(k.as_str(), v);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(s: &str) -> String {
        apply_voice_commands(s).text
    }

    #[test]
    fn voice_commands() {
        assert_eq!(cmd("First point. New paragraph. Second point."), "First point.\n\nSecond point.");
        assert_eq!(cmd("Milk, new line eggs, new line bread"), "Milk\nEggs\nBread");
        assert_eq!(cmd("See you at five. Actually make it six, scratch that."), "See you at five.");
        assert_eq!(cmd("Send it today scratch that tomorrow."), "Tomorrow.");
        assert!(apply_voice_commands("Scratch that.").undo_last_dictation);
        assert!(apply_voice_commands("undo that").undo_last_dictation);
        assert_eq!(cmd("The new line manager starts Monday."), "The\nManager starts Monday."); // known limit
        assert_eq!(cmd("Nothing to do here."), "Nothing to do here.");
    }

    #[test]
    fn snippets() {
        let s = vec![
            Snippet { id: String::new(), trigger: "my address".into(), text: "1 Infinite Loop, Cupertino".into() },
            Snippet { id: String::new(), trigger: "calendar link".into(), text: "https://cal.com/me".into() },
        ];
        assert_eq!(whole_snippet("My address.", &s).as_deref(), Some("1 Infinite Loop, Cupertino"));
        assert_eq!(whole_snippet("Insert my address", &s).as_deref(), Some("1 Infinite Loop, Cupertino"));
        assert_eq!(whole_snippet("What's my address?", &s), None);
        let (p, map) = protect_snippets("Book here: calendar link. Ship to my address", &s);
        assert_eq!(p, "Book here: ⟦1⟧. Ship to ⟦2⟧");
        assert_eq!(restore_snippets("Book here: ⟦1⟧. Ship to ⟦2⟧.", &map).as_deref(), Some("Book here: https://cal.com/me. Ship to 1 Infinite Loop, Cupertino."));
        assert_eq!(restore_snippets("Book here. Ship to ⟦2⟧.", &map), None);
    }
}
