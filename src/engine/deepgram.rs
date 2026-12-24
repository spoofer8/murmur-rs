//! Deepgram Nova 3: cloud speech-to-text, so dictation works without a downloaded voice model.

use std::sync::LazyLock;
use std::time::Duration;

pub const MODEL_ID: &str = "nova-3";
pub const NAME: &str = "Nova 3";
const HOST: &str = "https://api.deepgram.com";

static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(60)))
        .max_idle_age(Duration::from_secs(50))
        .build()
        .into()
});

/// Opens the secure connection while you're still speaking, so the upload starts the moment you stop.
pub fn warm() {
    if let Ok(mut r) = AGENT.get(HOST).call() {
        let _ = r.body_mut().read_to_string();
    }
}

pub fn transcribe(samples: &[f32], language: &str, vocabulary: &[String]) -> Result<String, String> {
    let key = crate::platform::secret("Deepgram").ok_or("Add your Deepgram API key in Models.")?;
    let audio = crate::audio::opus::encode(samples)?;
    let send = || {
        let mut r = AGENT
            .post(format!("{HOST}/v1/listen"))
            .query("model", MODEL_ID)
            .query("smart_format", "true")
            .query("language", language)
            .header("Authorization", format!("Token {key}"))
            .header("Content-Type", "audio/ogg");
        for word in vocabulary.iter().take(100) {
            r = r.query("keyterm", word);
        }
        r.send(&audio[..])
    };
    // A connection the server closed while idle fails at once; a second try opens a new one.
    let mut reply = send().or_else(|_| send()).map_err(|e| format!("Couldn't reach Deepgram: {e}"))?;
    let status = reply.status().as_u16();
    let body: serde_json::Value = reply.body_mut().read_json().unwrap_or_default();
    match status {
        200 => Ok(body["results"]["channels"][0]["alternatives"][0]["transcript"].as_str().unwrap_or("").trim().to_string()),
        401 => Err("Deepgram rejected the API key. Check it in Models.".into()),
        408 => Err("The upload to Deepgram was too slow. Check your internet connection.".into()),
        s => Err(format!("Deepgram error {s}. {}", body["err_msg"].as_str().unwrap_or(""))),
    }
}
