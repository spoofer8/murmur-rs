//! Tiny Aya through the bundled llama-server: a separate process, so unloading returns all its memory.

use serde_json::json;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder().http_status_as_error(false).proxy(None).timeout_global(Some(Duration::from_secs(300))).build().into()
});

pub struct Server {
    child: Child,
    port: u16,
    _leash: crate::platform::Leash,
}

impl Server {
    /// Starts llama-server on a free local port and waits until the model is loaded.
    pub fn start(dir: &Path, model: &Path) -> Result<Server, String> {
        Self::start_on(dir, model, true).or_else(|e| {
            log::warn!("Tiny Aya on the GPU: {e}; trying the CPU");
            Self::start_on(dir, model, false)
        })
    }

    fn start_on(dir: &Path, model: &Path, gpu: bool) -> Result<Server, String> {
        let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
        let threads = std::thread::available_parallelism().map(|n| n.get().saturating_sub(2).max(1)).unwrap_or(4);
        let mut cmd = Command::new(dir.join(if cfg!(windows) { "llama-server.exe" } else { "llama-server" }));
        cmd.current_dir(dir)
            .arg("-m").arg(model)
            .args(["--host", "127.0.0.1", "--port", &port.to_string(), "-c", "8192", "-b", "2048", "-ub", "512"])
            // Tiny Aya uses sliding-window attention; a full cache allows reusing the prompt prefix.
            .args(["-np", "1", "--swa-full", "--no-webui", "-t", &threads.to_string(), "-ngl", if gpu { "999" } else { "0" }])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        super::no_window(&mut cmd);
        let child = cmd.spawn().map_err(|e| format!("Couldn't start the language engine: {e}"))?;
        let _leash = crate::platform::bind_child_to_app(&child);
        let mut server = Server { child, port, _leash };
        let url = format!("http://127.0.0.1:{port}/health");
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(120) {
            if let Ok(Some(status)) = server.child.try_wait() {
                return Err(format!("Tiny Aya stopped while loading ({status})."));
            }
            if AGENT.get(&url).call().is_ok_and(|r| r.status().is_success()) {
                return Ok(server);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err("Tiny Aya took too long to load.".into())
    }

    /// Greedy chat completion with the model's own chat template.
    pub fn complete(&self, system: &str, user: &str, max_tokens: usize) -> Result<String, String> {
        let body = json!({
            "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
            "temperature": 0.0, "top_k": 1, "max_tokens": max_tokens, "cache_prompt": true,
        });
        let mut r = AGENT.post(format!("http://127.0.0.1:{}/v1/chat/completions", self.port)).send_json(&body).map_err(|e| format!("Tiny Aya didn't answer: {e}"))?;
        let ok = r.status().is_success();
        let v: serde_json::Value = r.body_mut().read_json().map_err(|e| e.to_string())?;
        if !ok {
            return Err(format!("Tiny Aya failed: {}", v["error"]["message"].as_str().unwrap_or("unknown error")));
        }
        Ok(v["choices"][0]["message"]["content"].as_str().unwrap_or("").trim().to_string())
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
