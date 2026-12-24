//! Meeting notes and questions, written by Tiny Aya, your own Claude login, or an OpenAI-compatible server.

use super::store::Record;
use crate::{engine, platform, prefs};
use serde_json::json;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Tiny Aya reads 8K tokens; about four characters each leaves room for the instructions and the answer.
const CHUNK: usize = 16_000;
const STOPPED: &str = "Stopped.";

pub fn writer_name() -> String {
    let p = prefs::get().meetings;
    match p.notes.as_str() {
        "claude" => "Claude".into(),
        "openai" => p.openai_model,
        _ => engine::models::TINY_AYA.name.into(),
    }
}

fn ask_model(system: &str, user: &str, max_tokens: usize) -> Result<String, String> {
    let (p, stops) = (prefs::get().meetings, super::stops());
    let answer = match p.notes.as_str() {
        "claude" => claude(system, user),
        "openai" => openai(&p.openai_endpoint, &p.openai_model, system, user),
        _ => engine::complete(system, user, max_tokens),
    }?;
    if super::stops() != stops {
        return Err(STOPPED.into());
    }
    if answer.trim().is_empty() { Err("The notes model returned nothing.".into()) } else { Ok(answer.trim().to_string()) }
}

/// Shortens a transcript that's too long for Tiny Aya, part by part.
fn fit(text: &str) -> Result<String, String> {
    let (mut text, stops) = (text.to_string(), super::stops());
    while prefs::get().meetings.notes == "aya" && text.chars().count() > CHUNK {
        let mut parts = vec![];
        for (i, part) in chunks(&text, CHUNK).iter().enumerate() {
            if super::stops() != stops {
                return Err(STOPPED.into());
            }
            let system = "You condense one part of a meeting transcript into dense notes. Keep every topic, decision, task (with who owns it and any deadline), open question and number. Keep who said what. Return only short bullet points.";
            parts.push(format!("Part {}:\n{}", i + 1, engine::complete(system, part, 1200)?));
        }
        let shorter = parts.join("\n\n");
        if shorter.len() >= text.len() {
            break;
        }
        text = shorter;
    }
    Ok(text)
}

/// Splits on line breaks, so nobody is cut off mid-sentence (a single endless line is split hard).
fn chunks(text: &str, size: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut used = 0;
    for line in text.lines() {
        let chars: Vec<char> = line.chars().collect();
        for part in chars.chunks(size - 1) {
            if used + part.len() + 1 > size {
                out.push(String::new());
                used = 0;
            }
            let last = out.last_mut().unwrap();
            last.extend(part);
            last.push('\n');
            used += part.len() + 1;
        }
    }
    out.retain(|c| !c.trim().is_empty());
    out
}

pub fn write(r: &Record, template: &str) -> Result<String, String> {
    let p = prefs::get().meetings;
    let mut system = super::store::template(template).prompt;
    system += &format!("\n\nThe meeting was \"{}\", on {}. Work out dates like \"next Friday\" from that.", r.title, r.started().format("%A %-d %B %Y at %H:%M"));
    system += "\nEach line of the transcript starts with the time and who is speaking. \"Me\" is the person who recorded the meeting.";
    system += &format!("\nWrite in {}. Return only the finished Markdown, with no introduction or comments.", p.notes_language);
    let mut material = fit(&r.transcript())?;
    if let Some(own) = r.private_notes.as_ref().filter(|n| !n.trim().is_empty()) {
        material = format!("Notes I took during the meeting:\n{own}\n\nTranscript:\n{material}");
    }
    Ok(without_fence(&ask_model(&system, &material, 2000)?))
}

/// Models sometimes wrap the whole answer in a code block.
fn without_fence(s: &str) -> String {
    let inner = s.strip_prefix("```markdown").or_else(|| s.strip_prefix("```md")).or_else(|| s.strip_prefix("```")).and_then(|r| r.trim_end().strip_suffix("```"));
    inner.unwrap_or(s).trim().to_string()
}

/// Answers a question about one meeting. `history` is the conversation so far, oldest first.
pub fn ask(r: &Record, question: &str, history: &[(String, String)]) -> Result<String, String> {
    let system = "You answer questions about one meeting, using only the material you're given. Be brief and specific. Say who said it and when, like [12:34], when that helps. If the material doesn't say, answer that it wasn't covered. Reply in plain Markdown.";
    let mut user = format!("Meeting: {}, {}\n\nNotes:\n{}\n\n", r.title, r.started().format("%A %-d %B %Y at %H:%M"), r.notes());
    if let Some(own) = &r.private_notes {
        user += &format!("My own notes:\n{own}\n\n");
    }
    let transcript = if super::recording().is_some_and(|n| n.id == r.id) {
        user += "The meeting is still going; this is what's been said so far.\n";
        super::live::lines().iter().map(|l| l.to_string() + "\n").collect()
    } else {
        r.transcript()
    };
    user += &format!("Transcript:\n{}\n\n", fit(&transcript)?);
    for (q, a) in history {
        user += &format!("Question: {q}\nAnswer: {a}\n\n");
    }
    ask_model(system, &format!("{user}Question: {question}"), 800)
}

/// The `claude` command. Apps opened from the Dock don't get the terminal's PATH, so look in the usual places.
fn claude_command() -> Option<PathBuf> {
    let home = crate::data::home();
    let name = if cfg!(windows) { ["claude.exe", "claude.cmd"] } else { ["claude", "claude"] };
    let mut places: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    places.extend([".local/bin", ".claude/local", "AppData/Roaming/npm", ".bun/bin", ".volta/bin"].map(|p| home.join(p)));
    places.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    places.iter().flat_map(|d| name.map(|n| d.join(n))).find(|p| p.is_file())
}

fn claude(system: &str, user: &str) -> Result<String, String> {
    let exe = claude_command().ok_or("Claude Code isn't installed. Install it, or pick another model in Meeting settings.")?;
    let mut cmd = platform::separate(&exe);
    // The transcript is other people's words: no tools and none of your own setup, so nothing in it can act.
    cmd.args(["-p", "--output-format", "text", "--model", "sonnet", "--safe-mode", "--tools", "", "--no-session-persistence"]);
    cmd.env_remove("CLAUDECODE").current_dir(std::env::temp_dir());
    if let Some(dir) = exe.parent() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let all = std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&path));
        cmd.env("PATH", std::env::join_paths(all).unwrap_or(path.clone()));
    }
    engine::no_window(&mut cmd);
    run(cmd, format!("{system}\n\n{user}"), Duration::from_secs(600)).map_err(|e| if e == STOPPED { e } else { format!("Claude couldn't answer: {e}") })
}

/// Gives a program its input and returns what it prints. Ends it when you press Stop or after `limit`.
fn run(mut cmd: Command, input: String, limit: Duration) -> Result<String, String> {
    fn read(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut all = vec![];
            let _ = pipe.read_to_end(&mut all);
            String::from_utf8_lossy(&all).trim().to_string()
        })
    }
    let (started, stops) = (Instant::now(), super::stops());
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().unwrap();
    std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let (out, err) = (read(child.stdout.take().unwrap()), read(child.stderr.take().unwrap()));
    let ended = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        let late = started.elapsed() > limit;
        if late || super::stops() != stops {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if late { format!("no answer after {} minutes.", limit.as_secs() / 60) } else { STOPPED.into() });
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    if ended.success() {
        return Ok(out);
    }
    Err(if err.is_empty() { out } else { err }.chars().take(300).collect())
}

fn openai(endpoint: &str, model: &str, system: &str, user: &str) -> Result<String, String> {
    if endpoint.is_empty() || model.is_empty() {
        return Err("Add the server address and model name in Meeting settings.".into());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(600))).build().into();
    let mut req = agent.post(format!("{}/chat/completions", endpoint.trim_end_matches('/')));
    if let Some(key) = platform::secret("OpenAI") {
        req = req.header("Authorization", format!("Bearer {key}"));
    }
    let body = json!({"model": model, "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}]});
    let mut res = req.send_json(&body).map_err(|e| format!("Couldn't reach {endpoint}: {e}"))?;
    let status = res.status();
    let v: serde_json::Value = res.body_mut().read_json().map_err(|e| format!("{endpoint} sent something unexpected: {e}"))?;
    match v["choices"][0]["message"]["content"].as_str() {
        Some(t) if status.is_success() => Ok(t.into()),
        _ => Err(format!("{endpoint} said {status}: {}", v["error"]["message"].as_str().unwrap_or("no answer"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn ends_a_program_that_never_answers() {
        let sh = |script: &str, limit| {
            let mut c = Command::new("/bin/sh");
            c.args(["-c", script]);
            run(c, "x".repeat(200_000), Duration::from_millis(limit))
        };
        assert_eq!(sh("wc -c | tr -d ' '", 5_000).unwrap(), "200000");
        assert_eq!(sh("echo no login >&2; exit 1", 5_000).unwrap_err(), "no login");
        let started = Instant::now();
        assert!(sh("exec sleep 20", 200).unwrap_err().starts_with("no answer"));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn splits_long_transcripts_between_lines() {
        let t: String = (0..100).map(|i| format!("[00:{i:02}] Me: line number {i}\n")).collect();
        let c = chunks(&t, 500);
        assert!(c.len() > 4 && c.iter().all(|c| c.len() <= 500 && c.starts_with('[')));
        assert_eq!(c.concat(), t);
        assert_eq!(chunks(&"é".repeat(1_000), 300).len(), 4);
        assert!(chunks("\n\n", 10).is_empty());
    }

    #[test]
    fn unwraps_code_blocks() {
        assert_eq!(without_fence("```markdown\n# Hi\n```"), "# Hi");
        assert_eq!(without_fence("# Hi\n```\ncode\n```"), "# Hi\n```\ncode\n```");
    }
}
