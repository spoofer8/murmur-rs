//! The local models and their downloads into `models/<id>/`. A model the original Murmur already
//! downloaded into `~/murmur/models` is used from there and never changed or deleted.

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Voice,
    Language,
    /// Words on screen while you speak.
    Live,
    /// Tells speakers apart in meetings.
    Speakers,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Model {
    pub id: &'static str,
    pub name: &'static str,
    pub maker: &'static str,
    pub about: &'static str,
    pub kind: Kind,
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

pub const PARAKEET: Model = Model {
    id: "parakeet-tdt-0.6b-v3-q4_k_m",
    name: "Parakeet",
    maker: "NVIDIA",
    about: "Light and quick. English and 24 other European languages.",
    kind: Kind::Voice,
    url: "https://huggingface.co/handy-computer/parakeet-tdt-0.6b-v3-gguf/resolve/main/parakeet-tdt-0.6b-v3-Q4_K_M.gguf",
    size: 485_425_504,
    sha256: "b68557be1e3c40207fd7c4bd9d63f1d3316b963f15325bfb0cc16a8bb0ffd181",
};

pub const COHERE: Model = Model {
    id: "cohere-transcribe-q8_0",
    name: "Cohere Transcribe",
    maker: "Cohere",
    about: "Most accurate offline. 14 languages, including Arabic, Chinese and Japanese.",
    kind: Kind::Voice,
    url: "https://huggingface.co/handy-computer/cohere-transcribe-03-2026-gguf/resolve/main/cohere-transcribe-03-2026-Q8_0.gguf",
    size: 2_410_655_232,
    sha256: "931916663432fd895423a4291a8400221802b288967ca2d435fc5e3141c9e71e",
};

pub const TINY_AYA: Model = Model {
    id: "tiny-aya-global-q4_k_m",
    name: "Tiny Aya",
    maker: "Cohere",
    about: "Cleans up dictation and writes meeting notes. Non-commercial licence.",
    kind: Kind::Language,
    url: "https://huggingface.co/CohereLabs/tiny-aya-global-GGUF/resolve/main/tiny-aya-global-q4_k_m.gguf",
    size: 2_143_977_056,
    sha256: "d01d995272af305b2b843efcff8a10cf9869cf53e764cb72b0e91b777484570a",
};

pub const NEMOTRON: Model = Model {
    id: "nemotron-streaming-en-q8_0",
    name: "Nemotron Streaming",
    maker: "NVIDIA",
    about: "Shows your words while you speak. English only.",
    kind: Kind::Live,
    url: "https://huggingface.co/handy-computer/nemotron-speech-streaming-en-0.6b-gguf/resolve/main/nemotron-speech-streaming-en-0.6b-Q8_0.gguf",
    size: 729_650_176,
    sha256: "90d8c89714cd31efc88be62a40c6b2bea57e0cc2063af1ffe2c28f1a228ca110",
};

pub const SORTFORMER: Model = Model {
    id: "sortformer-4spk-v2.1-q8_0",
    name: "Sortformer",
    maker: "NVIDIA",
    about: "Tells up to four people apart in meetings.",
    kind: Kind::Speakers,
    url: "https://huggingface.co/handy-computer/diar_streaming_sortformer_4spk-v2.1-gguf/resolve/main/diar_streaming_sortformer_4spk-v2.1-Q8_0.gguf",
    size: 139_310_336,
    sha256: "a5dacdc650790266c7a362e54e6bf51952015487edaa606c4e11632bc32442a9",
};

pub const ALL: [Model; 5] = [PARAKEET, COHERE, TINY_AYA, NEMOTRON, SORTFORMER];

/// Languages Cohere Transcribe accepts (it needs the language set explicitly).
const COHERE_LANGUAGES: [&str; 14] = ["en", "fr", "de", "es", "it", "pt", "nl", "pl", "el", "ar", "ja", "zh", "ko", "vi"];

impl Model {
    fn file(&self) -> &'static str {
        self.url.rsplit('/').next().unwrap_or(self.id)
    }

    fn own_path(&self) -> PathBuf {
        crate::data::dir("models").join(self.id).join(self.file())
    }

    /// The downloaded file: Murmur's own copy, or the original app's.
    pub fn path(&self) -> Option<PathBuf> {
        let complete = |p: &PathBuf| std::fs::metadata(p).is_ok_and(|m| m.len() == self.size);
        [self.own_path(), crate::data::original_root().join("models").join(self.id).join(self.file())].into_iter().find(complete)
    }

    pub fn is_installed(&self) -> bool {
        self.path().is_some()
    }

    /// True when the only copy belongs to the original app, so it can't be deleted from here.
    pub fn is_borrowed(&self) -> bool {
        self.path().is_some_and(|p| p != self.own_path())
    }

    /// The language to ask the model for: "" lets Parakeet work it out by itself.
    pub fn language<'a>(&self, wanted: &'a str) -> &'a str {
        match self.id {
            id if id == COHERE.id && COHERE_LANGUAGES.contains(&wanted) => wanted,
            id if id == COHERE.id => "en",
            _ => "",
        }
    }
}

pub fn find(id: &str) -> Option<Model> {
    // The Mac app's MLX build of the same model.
    let id = if id == "cohere-transcribe-mlx-8bit" { COHERE.id } else { id };
    ALL.into_iter().find(|m| m.id == id)
}

/// Downloads under way: how much is done (0…1). Removing an entry cancels that download.
static ACTIVE: LazyLock<Mutex<HashMap<&'static str, f32>>> = LazyLock::new(Default::default);

pub fn progress(m: &Model) -> Option<f32> {
    ACTIVE.lock().unwrap().get(m.id).copied()
}

pub fn cancel(m: &Model) {
    ACTIVE.lock().unwrap().remove(m.id);
}

/// Downloads on this thread and calls `changed` as it goes. Continues a partial download, checks the
/// size and SHA-256, then moves the file into place.
pub fn download(m: Model, changed: impl Fn()) -> Result<(), String> {
    if ACTIVE.lock().unwrap().insert(m.id, 0.0).is_some() {
        return Ok(());
    }
    let result = fetch(&m, &changed);
    ACTIVE.lock().unwrap().remove(m.id);
    changed();
    result
}

fn fetch(m: &Model, changed: &impl Fn()) -> Result<(), String> {
    let dest = m.own_path();
    std::fs::create_dir_all(dest.parent().unwrap()).map_err(|e| e.to_string())?;
    let part = dest.with_extension("part");
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 18];
    let mut got = 0u64;
    if let Ok(mut f) = std::fs::File::open(&part) {
        while let Ok(n @ 1..) = f.read(&mut buf) {
            hasher.update(&buf[..n]);
            got += n as u64;
        }
    }
    if got < m.size {
        let mut req = ureq::get(m.url);
        if got > 0 {
            req = req.header("Range", format!("bytes={got}-"));
        }
        let resp = req.call().map_err(|e| format!("Download failed: {e}"))?;
        let resuming = got > 0 && resp.status().as_u16() == 206;
        if !resuming {
            hasher = Sha256::new();
            got = 0;
        }
        let mut file = std::fs::OpenOptions::new().create(true).write(true).append(resuming).truncate(!resuming).open(&part).map_err(|e| e.to_string())?;
        let mut body = resp.into_body().into_reader();
        let mut shown = -1;
        loop {
            let n = body.read(&mut buf).map_err(|e| format!("Download interrupted: {e}. Try again to carry on where it stopped."))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).map_err(|e| format!("Couldn't save the model: {e}"))?;
            hasher.update(&buf[..n]);
            got += n as u64;
            let pct = (got * 100 / m.size) as i32;
            if pct != shown {
                shown = pct;
                match ACTIVE.lock().unwrap().get_mut(m.id) {
                    Some(p) => *p = got as f32 / m.size as f32,
                    None => return Err(String::new()), // cancelled; the part file stays for next time
                }
                changed();
            }
        }
    }
    let hex: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != m.size || hex != m.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err("The downloaded file is damaged. Try again.".into());
    }
    std::fs::rename(&part, &dest).map_err(|e| e.to_string())
}

/// Deletes Murmur's own copy only.
pub fn delete(m: &Model) {
    let _ = std::fs::remove_file(m.own_path());
    let _ = std::fs::remove_dir(m.own_path().parent().unwrap());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_and_ids() {
        assert_eq!(COHERE.language("ar"), "ar");
        assert_eq!(COHERE.language("sv"), "en");
        assert_eq!(PARAKEET.language("fr"), "");
        assert_eq!(find("cohere-transcribe-mlx-8bit"), Some(COHERE));
        assert_eq!(find("nova-3"), None);
        assert_eq!(PARAKEET.file(), "parakeet-tdt-0.6b-v3-Q4_K_M.gguf");
    }
}
