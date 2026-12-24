//! The voice helper: this same program run as `murmur-rs --worker voice`. It holds the speech models, so
//! ending it hands every byte of model and GPU memory back, and a crash in it can't take Murmur down.
//!
//! Each request is a JSON header plus raw samples; each reply is JSON. Lengths are little-endian u32.

use super::transcribe::{diarize, Device, Lib, Session, Turn};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Load { model: PathBuf },
    Run { model: PathBuf, language: String },
    LiveBegin { model: PathBuf },
    LiveFeed { model: PathBuf },
    LiveEnd { model: PathBuf },
    /// The helper reads the recording itself, so Murmur never holds an hour of audio.
    Diarize { model: PathBuf, pcm: PathBuf },
}

#[derive(Serialize, Deserialize, Default, Debug)]
#[serde(default)]
pub struct Reply {
    pub error: Option<String>,
    pub turns: Vec<Turn>,
    pub text: String,
}

fn write_block(w: &mut impl Write, b: &[u8]) -> std::io::Result<()> {
    w.write_all(&(b.len() as u32).to_le_bytes())?;
    w.write_all(b)
}

fn read_block(r: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut n = [0u8; 4];
    r.read_exact(&mut n)?;
    let mut b = vec![0u8; u32::from_le_bytes(n) as usize];
    r.read_exact(&mut b)?;
    Ok(b)
}

/// Murmur's end of the pipe. Dropping it ends the helper.
pub struct Worker {
    child: Child,
    to: Option<BufWriter<ChildStdin>>,
    from: BufReader<ChildStdout>,
}

impl Worker {
    pub fn start(engines: &Path) -> Result<Worker, String> {
        let mut exe = std::env::current_exe().map_err(|e| e.to_string())?;
        if cfg!(test) {
            // The app itself, not the test runner.
            exe = exe.ancestors().map(|a| a.join("murmur-rs")).find(|p| p.is_file()).expect("run cargo build first");
        }
        let mut cmd = Command::new(exe);
        cmd.args(["--worker", "voice"]).arg(engines).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        super::no_window(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| format!("Couldn't start the voice helper: {e}"))?;
        let to = child.stdin.take().map(BufWriter::new);
        let from = BufReader::new(child.stdout.take().ok_or("The voice helper has no output.")?);
        Ok(Worker { child, to, from })
    }

    pub fn call(&mut self, req: &Request, samples: &[f32]) -> Result<Reply, String> {
        let gone = |e: std::io::Error| format!("The voice helper stopped: {e}");
        let to = self.to.as_mut().ok_or("The voice helper stopped.")?;
        write_block(to, &serde_json::to_vec(req).map_err(|e| e.to_string())?).map_err(gone)?;
        let bytes: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
        write_block(to, &bytes).map_err(gone)?;
        to.flush().map_err(gone)?;
        let reply: Reply = serde_json::from_slice(&read_block(&mut self.from).map_err(gone)?).map_err(|e| e.to_string())?;
        match reply.error {
            Some(e) => Err(e),
            None => Ok(reply),
        }
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.to = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The helper's main loop. Ends when Murmur closes the pipe, including when Murmur crashes.
pub fn serve(engines: &Path) {
    let lib = Lib::load(&engines.join("transcribe"));
    let mut sessions = Sessions::new();
    let (mut input, mut output) = (BufReader::new(std::io::stdin().lock()), BufWriter::new(std::io::stdout().lock()));
    while let (Ok(head), Ok(raw)) = (read_block(&mut input), read_block(&mut input)) {
        let samples: Vec<f32> = raw.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let reply = match (&lib, serde_json::from_slice::<Request>(&head)) {
            (Err(e), _) => Err(e.clone()),
            (_, Err(e)) => Err(e.to_string()),
            (Ok(lib), Ok(req)) => handle(lib, &mut sessions, req, &samples),
        };
        let reply = reply.unwrap_or_else(|e| Reply { error: Some(e), ..Default::default() });
        let Ok(bytes) = serde_json::to_vec(&reply) else { break };
        if write_block(&mut output, &bytes).and_then(|_| output.flush()).is_err() {
            break;
        }
    }
}

type Sessions<'a> = HashMap<PathBuf, Session<'a>>;

/// The loaded model, loading it first if needed: on the GPU, or the processor when that fails.
fn session<'a, 's>(lib: &'a Lib, all: &'s mut Sessions<'a>, model: &Path) -> Result<&'s mut Session<'a>, String> {
    if !all.contains_key(model) {
        let s = Session::open(lib, model, Device::Gpu).or_else(|e| Session::open(lib, model, Device::Cpu).map_err(|_| e))?;
        all.insert(model.to_path_buf(), s);
    }
    all.get_mut(model).ok_or_else(|| "The voice model isn't loaded.".to_string())
}

fn handle<'a>(lib: &'a Lib, all: &mut Sessions<'a>, req: Request, samples: &[f32]) -> Result<Reply, String> {
    let mut reply = Reply::default();
    match req {
        Request::Load { model } => reply.text = session(lib, all, &model)?.backend(),
        Request::Run { model, language } => reply.text = session(lib, all, &model)?.transcribe(samples, &language)?,
        // 160 ms chunks: words appear as you say them.
        Request::LiveBegin { model } => session(lib, all, &model)?.stream_begin(1)?,
        Request::LiveFeed { model } => reply.text = session(lib, all, &model)?.stream_feed(samples)?,
        Request::LiveEnd { model } => session(lib, all, &model)?.stream_reset(),
        Request::Diarize { model, pcm } => {
            let bytes = std::fs::read(pcm).map_err(|e| format!("Couldn't read the recording: {e}"))?;
            let samples: Vec<f32> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0).collect();
            drop(bytes);
            reply.turns = diarize(lib, &model, &samples)?;
        }
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_round_trip() {
        let mut b = vec![];
        write_block(&mut b, b"hello").unwrap();
        write_block(&mut b, b"").unwrap();
        let mut r = &b[..];
        assert_eq!(read_block(&mut r).unwrap(), b"hello");
        assert_eq!(read_block(&mut r).unwrap(), b"");
        assert!(read_block(&mut r).is_err(), "a closed pipe ends the loop");
    }
}
