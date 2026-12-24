//! Learn from corrections: for 45 s after a paste, watches the text field. When you retype a word Murmur got
//! wrong (a name, a term), offers to add your spelling to the vocabulary.

use crate::platform;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static WATCH: AtomicU64 = AtomicU64::new(0);

pub fn watch(pasted: &str, offer: impl FnOnce(String, String) + Send + 'static) {
    let turn = WATCH.fetch_add(1, Ordering::Relaxed) + 1;
    let words = split(pasted);
    if words.len() < 2 || !crate::prefs::get().learn_corrections {
        return;
    }
    std::thread::spawn(move || {
        let Some(field) = platform::focused_field() else { return };
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(1500));
            if WATCH.load(Ordering::Relaxed) != turn {
                return;
            }
            let Some(now) = field.text() else { return };
            if let Some((word, heard)) = correction(&words, &split(&now)) {
                let known = crate::data::Store::settings().vocabulary;
                if !known.iter().any(|k| k.eq_ignore_ascii_case(&word)) {
                    offer(word, heard);
                    return;
                }
            }
        }
    });
}

fn split(s: &str) -> Vec<String> {
    s.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_string()).filter(|w| !w.is_empty()).collect()
}

/// Finds the pasted words in the field and returns the first one you changed to a likely name or term.
fn correction(pasted: &[String], now: &[String]) -> Option<(String, String)> {
    let same = |a: &String, b: &String| a.to_lowercase() == b.to_lowercase();
    let n = pasted.len();
    let score = |w: &[String]| w.iter().zip(pasted).filter(|(a, b)| same(a, b)).count();
    let best = now.windows(n).max_by_key(|w| score(w))?;
    // Mostly the same words, but not all: something was corrected in place.
    if score(best) < n.saturating_sub(2).max(2) || score(best) == n {
        return None;
    }
    best.iter().zip(pasted).filter(|(a, b)| !same(a, b)).find_map(|(new, old)| {
        let upper = |s: &str| s.chars().next().is_some_and(char::is_uppercase);
        // Names are often misheard far off ("Shivon" for "Siobhan"); other terms must stay close.
        let name = upper(new) && upper(old);
        let term = upper(new) || new.chars().any(|c| c.is_numeric()) || new.chars().skip(1).any(char::is_uppercase);
        // "dog.Please" is the word before running into it, not a new spelling.
        let glued = new.to_lowercase().strip_suffix(&old.to_lowercase()).is_some_and(|b| b.ends_with(|c: char| !c.is_alphanumeric()));
        (new.chars().count() >= 2 && !glued && term && (name || close(old, new))).then(|| (new.clone(), old.clone()))
    })
}

/// Edit distance of at most half the longer word (and always allowing two).
fn close(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.to_lowercase().chars().collect(), b.to_lowercase().chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (above + 1).min(row[j] + 1).min(diagonal + usize::from(ca != cb));
            diagonal = above;
        }
    }
    row[b.len()] <= (a.len().max(b.len()) / 2).max(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix(pasted: &str, now: &str) -> Option<(String, String)> {
        correction(&split(pasted), &split(now))
    }

    #[test]
    fn finds_corrected_names() {
        let got = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(fix("Send it to Shivon today please.", "Hi! Send it to Siobhan today please."), got("Siobhan", "Shivon"));
        assert_eq!(fix("deploy it to cooler fi now", "deploy it to Coolify fi now"), got("Coolify", "cooler"));
        assert_eq!(fix("I went to the shop today", "I went to the store today"), None, "ordinary rewording isn't a correction");
        assert_eq!(fix("I went to the shop", "I went to the shop"), None);
        assert_eq!(fix("Please send the report today", "the lazy dog.Please send the report today"), None, "text that was already there");
        assert_eq!(fix("hello there my friend", "something else entirely was typed here"), None);
    }
}
