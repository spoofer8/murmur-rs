//! Local speech models through transcribe.cpp 0.6, loaded at runtime from the bundled `transcribe` folder.
//! Only the voice helper process (`worker.rs`) uses this, so its memory goes back when that process exits.
//! Loading the library at runtime (not linking it) keeps its ggml DLLs separate from llama-server's.

use libloading::Library;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;

const BACKEND_AUTO: c_int = 0;
const BACKEND_CPU: c_int = 1;
const ERR_OUTPUT_TRUNCATED: c_int = 18;
const ERR_OUTPUT_REPETITION: c_int = 19;

#[repr(C)]
struct LoadParams {
    struct_size: u64,
    backend: c_int,
    device: *mut c_void,
    no_mmap: bool,
    metadata_only: bool,
}

#[repr(C)]
struct RunParams {
    struct_size: u64,
    task: c_int,
    timestamps: c_int,
    pnc: c_int,
    itn: c_int,
    diarize: c_int,
    language: *const c_char,
    target_language: *const c_char,
    keep_special_tags: bool,
    family: *const c_void,
    spec_k_drafts: i32,
    vocabulary: *const *const c_char,
    n_vocabulary: i32,
    prompt: *const c_char,
    prefix: *const c_char,
    transcript_style: c_int,
}

#[repr(C)]
struct StreamParams {
    struct_size: u64,
    family: *const c_void,
    commit_policy: c_int,
    stable_prefix_agreement_n: u32,
}

#[repr(C)]
struct StreamText {
    struct_size: u64,
    full_text: *const c_char,
    full_text_bytes: u64,
    committed_text: *const c_char,
    committed_text_bytes: u64,
    tentative_text: *const c_char,
    tentative_text_bytes: u64,
    raw_tentative_start_bytes: u64,
}

/// transcribe.h's `struct transcribe_ext` (16 bytes with padding).
#[repr(C)]
struct Ext {
    size: u64,
    kind: u32,
}

/// parakeet.h's cache-aware streaming knob: the header struct, then the lookahead at offset 16.
#[repr(C)]
struct ParakeetStreamExt {
    ext: Ext,
    att_context_right: i32,
}

#[repr(C)]
struct SpeakerRow {
    struct_size: u64,
    t0_ms: i64,
    t1_ms: i64,
    speaker_id: i32,
    p: f32,
}

type Status = c_int;

/// The library's entry points, resolved once.
pub struct Lib {
    _lib: Library,
    status_string: unsafe extern "C" fn(c_int) -> *const c_char,
    abi_size: unsafe extern "C" fn(c_int) -> usize,
    load_params_init: unsafe extern "C" fn(*mut LoadParams),
    run_params_init: unsafe extern "C" fn(*mut RunParams),
    open: unsafe extern "C" fn(*const c_char, *const LoadParams, *const c_void, *mut *mut c_void) -> Status,
    session_free: unsafe extern "C" fn(*mut c_void),
    run: unsafe extern "C" fn(*mut c_void, *const f32, c_int, *const RunParams) -> Status,
    full_text: unsafe extern "C" fn(*const c_void) -> *const c_char,
    get_model: unsafe extern "C" fn(*const c_void) -> *const c_void,
    model_backend: unsafe extern "C" fn(*const c_void) -> *const c_char,
    stream_params_init: unsafe extern "C" fn(*mut StreamParams),
    stream_text_init: unsafe extern "C" fn(*mut StreamText),
    stream_begin: unsafe extern "C" fn(*mut c_void, *const RunParams, *const StreamParams) -> Status,
    stream_feed: unsafe extern "C" fn(*mut c_void, *const f32, c_int, *mut c_void) -> Status,
    stream_get_text: unsafe extern "C" fn(*const c_void, *mut StreamText) -> Status,
    stream_reset: unsafe extern "C" fn(*mut c_void),
    parakeet_stream_ext_init: unsafe extern "C" fn(*mut ParakeetStreamExt),
    model_load: unsafe extern "C" fn(*const c_char, *const LoadParams, *mut *mut c_void) -> Status,
    model_free: unsafe extern "C" fn(*mut c_void),
    diarize_session_init: unsafe extern "C" fn(*mut c_void, *const c_void, *mut *mut c_void) -> Status,
    diarize_session_free: unsafe extern "C" fn(*mut c_void),
    diarize_run: unsafe extern "C" fn(*mut c_void, *const f32, c_int, *const c_void) -> Status,
    diarize_n_segments: unsafe extern "C" fn(*const c_void) -> c_int,
    speaker_segment_init: unsafe extern "C" fn(*mut SpeakerRow),
    diarize_get_segment: unsafe extern "C" fn(*const c_void, c_int, *mut SpeakerRow) -> Status,
}

// The library is thread-safe for distinct sessions; Murmur uses one session behind a mutex.
unsafe impl Send for Lib {}
unsafe impl Sync for Lib {}

impl Lib {
    /// Loads `transcribe.dll` / `libtranscribe.dylib` from `dir` and registers its compute backends.
    pub fn load(dir: &Path) -> Result<Lib, String> {
        let file = if cfg!(windows) { "transcribe.dll" } else if cfg!(target_os = "macos") { "libtranscribe.dylib" } else { "libtranscribe.so" };
        let path = dir.join(file);
        let lib = unsafe { open_library(&path) }.map_err(|e| format!("Couldn't load {}: {e}", path.display()))?;
        unsafe {
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get(concat!($name, "\0").as_bytes()).map_err(|e| format!("{}: {e}", $name))?
                };
            }
            let init_backends: unsafe extern "C" fn(*const c_char) -> Status = sym!("transcribe_init_backends");
            let me = Lib {
                status_string: sym!("transcribe_status_string"),
                abi_size: sym!("transcribe_abi_struct_size"),
                load_params_init: sym!("transcribe_model_load_params_init"),
                run_params_init: sym!("transcribe_run_params_init"),
                open: sym!("transcribe_open"),
                session_free: sym!("transcribe_session_free"),
                run: sym!("transcribe_run"),
                full_text: sym!("transcribe_full_text"),
                get_model: sym!("transcribe_get_model"),
                model_backend: sym!("transcribe_model_backend"),
                stream_params_init: sym!("transcribe_stream_params_init"),
                stream_text_init: sym!("transcribe_stream_text_init"),
                stream_begin: sym!("transcribe_stream_begin"),
                stream_feed: sym!("transcribe_stream_feed"),
                stream_get_text: sym!("transcribe_stream_get_text"),
                stream_reset: sym!("transcribe_stream_reset"),
                parakeet_stream_ext_init: sym!("transcribe_parakeet_stream_ext_init"),
                model_load: sym!("transcribe_model_load_file"),
                model_free: sym!("transcribe_model_free"),
                diarize_session_init: sym!("transcribe_diarize_session_init"),
                diarize_session_free: sym!("transcribe_diarize_session_free"),
                diarize_run: sym!("transcribe_diarize_run"),
                diarize_n_segments: sym!("transcribe_diarize_n_segments"),
                speaker_segment_init: sym!("transcribe_speaker_segment_init"),
                diarize_get_segment: sym!("transcribe_diarize_get_segment"),
                _lib: lib,
            };
            // Our struct views must match the library's before any is passed across.
            for (which, size) in [
                (0, std::mem::size_of::<LoadParams>()),
                (2, std::mem::size_of::<RunParams>()),
                (3, std::mem::size_of::<StreamParams>()),
                (10, std::mem::size_of::<StreamText>()),
                (14, std::mem::size_of::<SpeakerRow>()),
            ] {
                let theirs = (me.abi_size)(which);
                if theirs != size {
                    return Err(format!("transcribe.cpp ABI mismatch (struct {which}: {theirs} vs {size})"));
                }
            }
            // Dynamic-backend builds load ggml-vulkan / ggml-cpu-* from the library's folder; a no-op otherwise.
            let d = CString::new(dir.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
            let rc = init_backends(d.as_ptr());
            if rc != 0 {
                return Err(format!("No compute backend: {}", me.status(rc)));
            }
            Ok(me)
        }
    }

    fn status(&self, rc: Status) -> String {
        unsafe { CStr::from_ptr((self.status_string)(rc)).to_string_lossy().into_owned() }
    }
}

#[cfg(windows)]
unsafe fn open_library(path: &Path) -> Result<Library, libloading::Error> {
    // Resolve transcribe.dll's own ggml*.dll from its folder, not the app folder.
    const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;
    libloading::os::windows::Library::load_with_flags(path, LOAD_WITH_ALTERED_SEARCH_PATH).map(Into::into)
}

#[cfg(not(windows))]
unsafe fn open_library(path: &Path) -> Result<Library, libloading::Error> {
    Library::new(path)
}

/// One loaded model with its session. Dropping it frees the weights (and the GPU memory they used).
pub struct Session<'a> {
    lib: &'a Lib,
    ptr: *mut c_void,
}

unsafe impl Send for Session<'_> {}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Device {
    Gpu,
    Cpu,
}

impl<'a> Session<'a> {
    pub fn open(lib: &'a Lib, model: &Path, device: Device) -> Result<Self, String> {
        let path = CString::new(model.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        unsafe {
            let mut p: LoadParams = std::mem::zeroed();
            (lib.load_params_init)(&mut p);
            // AUTO tries discrete GPUs before integrated ones, then the CPU.
            p.backend = if device == Device::Cpu { BACKEND_CPU } else { BACKEND_AUTO };
            let mut ptr = std::ptr::null_mut();
            let rc = (lib.open)(path.as_ptr(), &p, std::ptr::null(), &mut ptr);
            if rc != 0 {
                return Err(format!("Couldn't load the voice model: {}", lib.status(rc)));
            }
            Ok(Session { lib, ptr })
        }
    }

    /// "vulkan", "cpu", "metal"…
    pub fn backend(&self) -> String {
        unsafe {
            let m = (self.lib.get_model)(self.ptr);
            let s = (self.lib.model_backend)(m);
            if s.is_null() { String::new() } else { CStr::from_ptr(s).to_string_lossy().into_owned() }
        }
    }

    /// Transcribes 16 kHz mono samples. `language` is a code the model accepts, or "" to let it decide.
    pub fn transcribe(&mut self, samples: &[f32], language: &str) -> Result<String, String> {
        if samples.is_empty() {
            return Ok(String::new());
        }
        let lang = CString::new(language).map_err(|e| e.to_string())?;
        unsafe {
            let mut p: RunParams = std::mem::zeroed();
            (self.lib.run_params_init)(&mut p);
            if !language.is_empty() {
                p.language = lang.as_ptr();
            }
            let rc = (self.lib.run)(self.ptr, samples.as_ptr(), samples.len() as c_int, &p);
            // Truncated output or the repetition guard: the partial transcript is still readable.
            if rc != 0 && rc != ERR_OUTPUT_TRUNCATED && rc != ERR_OUTPUT_REPETITION {
                return Err(format!("Transcription failed: {}", self.lib.status(rc)));
            }
            Ok(text((self.lib.full_text)(self.ptr)))
        }
    }
}

unsafe fn text(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().trim().to_string() }
}

/// (start ms, end ms, speaker number from 1)
pub type Turn = (i64, i64, i32);

/// Who spoke when, for up to four speakers (Sortformer). Loads the model, runs once and frees it.
pub fn diarize(lib: &Lib, model: &Path, samples: &[f32]) -> Result<Vec<Turn>, String> {
    let path = CString::new(model.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
    unsafe {
        let mut p: LoadParams = std::mem::zeroed();
        (lib.load_params_init)(&mut p);
        let (mut m, mut s) = (std::ptr::null_mut(), std::ptr::null_mut());
        let mut rc = (lib.model_load)(path.as_ptr(), &p, &mut m);
        if rc == 0 {
            rc = (lib.diarize_session_init)(m, std::ptr::null(), &mut s);
        }
        if rc == 0 {
            rc = (lib.diarize_run)(s, samples.as_ptr(), samples.len() as c_int, std::ptr::null());
        }
        let mut out = vec![];
        if rc == 0 {
            for i in 0..(lib.diarize_n_segments)(s) {
                let mut r: SpeakerRow = std::mem::zeroed();
                (lib.speaker_segment_init)(&mut r);
                if (lib.diarize_get_segment)(s, i, &mut r) == 0 {
                    out.push((r.t0_ms, r.t1_ms, r.speaker_id));
                }
            }
        }
        if !s.is_null() {
            (lib.diarize_session_free)(s);
        }
        if !m.is_null() {
            (lib.model_free)(m);
        }
        if rc == 0 { Ok(out) } else { Err(format!("Couldn't tell speakers apart: {}", lib.status(rc))) }
    }
}

impl Session<'_> {
    /// Starts a live stream (streaming models only); feed it with `feed`, end it with `reset`.
    /// `lookahead` picks Nemotron's latency setting: 13 (1.12 s chunks, the default), 6, 1 (160 ms) or 0.
    pub fn stream_begin(&mut self, lookahead: i32) -> Result<(), String> {
        unsafe {
            let mut ext: ParakeetStreamExt = std::mem::zeroed();
            (self.lib.parakeet_stream_ext_init)(&mut ext);
            // The init stamps its own sizeof; a different value means our layout is wrong.
            if ext.ext.size != std::mem::size_of::<ParakeetStreamExt>() as u64 {
                return Err(format!("transcribe.cpp ABI mismatch (parakeet stream ext: {} vs {})", ext.ext.size, std::mem::size_of::<ParakeetStreamExt>()));
            }
            ext.att_context_right = lookahead;
            let mut p: StreamParams = std::mem::zeroed();
            (self.lib.stream_params_init)(&mut p);
            p.family = &ext as *const ParakeetStreamExt as *const c_void;
            let rc = (self.lib.stream_begin)(self.ptr, std::ptr::null(), &p);
            if rc != 0 {
                return Err(format!("Live text unavailable: {}", self.lib.status(rc)));
            }
            Ok(())
        }
    }

    /// Feeds 16 kHz mono audio and returns the current hypothesis.
    pub fn stream_feed(&mut self, samples: &[f32]) -> Result<String, String> {
        if samples.is_empty() {
            return Ok(String::new());
        }
        unsafe {
            let rc = (self.lib.stream_feed)(self.ptr, samples.as_ptr(), samples.len() as c_int, std::ptr::null_mut());
            if rc != 0 {
                return Err(format!("Live text failed: {}", self.lib.status(rc)));
            }
            let mut t: StreamText = std::mem::zeroed();
            (self.lib.stream_text_init)(&mut t);
            if (self.lib.stream_get_text)(self.ptr, &mut t) != 0 || t.full_text.is_null() {
                return Ok(String::new());
            }
            let bytes = std::slice::from_raw_parts(t.full_text as *const u8, t.full_text_bytes as usize);
            Ok(String::from_utf8_lossy(bytes).trim().to_string())
        }
    }

    pub fn stream_reset(&mut self) {
        unsafe { (self.lib.stream_reset)(self.ptr) }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn extension_layout_matches_c() {
        assert_eq!(std::mem::size_of::<super::ParakeetStreamExt>(), 24);
        assert_eq!(std::mem::offset_of!(super::ParakeetStreamExt, att_context_right), 16);
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        unsafe { (self.lib.session_free)(self.ptr) }
    }
}
