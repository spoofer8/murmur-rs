//! Puts text into the app in front: clipboard, then a synthesised paste, then the clipboard is put back.

use crate::platform;
use std::time::Duration;

/// Returns false when the text was only copied (pasting is off, or Murmur isn't allowed to).
pub fn insert(text: &str, paste: bool, auto_send: bool) -> bool {
    let saved = (paste && crate::prefs::get().keep_clipboard).then(platform::clipboard_save);
    if !platform::clipboard_set(text) || !paste || !platform::can_paste() {
        return false;
    }
    platform::wait_modifiers_released(600);
    let seq = platform::clipboard_seq();
    platform::send_paste();
    platform::mark_typing();
    if auto_send {
        std::thread::sleep(Duration::from_millis(120));
        platform::send_enter();
    }
    if let Some(saved) = saved {
        std::thread::spawn(move || {
            // Give the app time to read the clipboard; leave it alone if something else was copied since.
            std::thread::sleep(Duration::from_millis(600));
            if platform::clipboard_seq() == seq {
                platform::clipboard_restore(saved);
            }
        });
    }
    true
}

/// The selected text in the app in front: asked for directly where possible, else by a copy that puts
/// the clipboard back.
pub fn selected_text() -> String {
    if let Some(s) = platform::focused_selection().filter(|s| !s.is_empty()) {
        return s;
    }
    if !platform::can_paste() {
        return String::new();
    }
    let saved = platform::clipboard_save();
    let before = platform::clipboard_seq();
    platform::wait_modifiers_released(600);
    platform::send_copy();
    for _ in 0..15 {
        std::thread::sleep(Duration::from_millis(30));
        if platform::clipboard_seq() != before {
            std::thread::sleep(Duration::from_millis(20));
            let copied = platform::clipboard_text();
            platform::clipboard_restore(saved);
            return copied;
        }
    }
    String::new()
}

/// Makes a dictation follow on from `before`, the text left of the cursor: a space between words, and a small
/// first letter in the middle of a sentence.
pub fn fit(text: &str, before: Option<&str>) -> String {
    let spaced = |c: char| !('\u{2E80}'..='\u{A4CF}').contains(&c); // Chinese and Japanese aren't
    let ends_word = |c: char| spaced(c) && (c.is_alphanumeric() || ".,!?;:)]}%…".contains(c));
    let apart = before.and_then(|b| b.chars().last()).is_some_and(ends_word) && text.chars().next().is_some_and(|c| spaced(c) && c.is_alphanumeric());
    let text = adjust_capitalization(text, before);
    if apart { format!(" {text}") } else { text }
}

fn adjust_capitalization(text: &str, before: Option<&str>) -> String {
    let mid = before.map(|b| b.trim_end_matches([' ', '\t'])).and_then(|b| b.chars().last()).is_some_and(|c| !".!?\n:".contains(c));
    let word: String = text.chars().take_while(|c| c.is_alphabetic() || *c == '\'').collect();
    let mut rest = text.chars();
    match rest.next() {
        // "I", acronyms and names with inner capitals stay as they are.
        Some(f) if mid && f.is_uppercase() && word != "I" && !word.starts_with("I'") && !word.chars().skip(1).any(char::is_uppercase) => {
            f.to_lowercase().collect::<String>() + rest.as_str()
        }
        _ => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::adjust_capitalization as adj;

    #[test]
    fn capitalization() {
        assert_eq!(adj("Hello there", Some("I said ")), "hello there");
        assert_eq!(adj("Hello there", Some("Done. ")), "Hello there");
        assert_eq!(adj("Hello there", Some("")), "Hello there");
        assert_eq!(adj("Hello there", None), "Hello there");
        assert_eq!(adj("I'm here", Some("and ")), "I'm here");
        assert_eq!(adj("NASA called", Some("and ")), "NASA called");
    }

    #[test]
    fn spaces_between_dictations() {
        use super::fit;
        assert_eq!(fit("Please send it.", Some("the dog.")), " Please send it.");
        assert_eq!(fit("With Sarah", Some("a meeting")), " with Sarah");
        for before in ["", "Done. ", "one\n", "say \"", "(", "https://"] {
            assert!(!fit("Hello", Some(before)).starts_with(' '), "{before:?}");
        }
        assert_eq!(fit("。", Some("said")), "。");
        assert_eq!(fit("今日は", Some("東京。")), "今日は");
        assert_eq!(fit("Hello", None), "Hello");
    }
}
