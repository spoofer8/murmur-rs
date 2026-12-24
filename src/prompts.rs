//! Language-model prompts, identical to Murmur for Mac (Prompts.swift). The system part is stable between
//! dictations apart from the trailing SYSTEM CONTEXT, so llama-server's prompt cache keeps latency low.

use crate::data::{Mode, Preset};

pub const CUSTOM_DEFAULT: &str = "Reformat the user's message. Fix grammar, spelling, and punctuation. Remove filler words like \"um\" and \"uh\". Break long content into paragraphs. Keep the original tone and meaning. Only output the cleaned text, nothing else.";

pub const MESSAGE: &str = include_str!("../assets/prompts/message.txt");

const MAIL: &str = "INSTRUCTIONS:
Rewrite the user's dictated words as a ready-to-send email body.
- Start with a short greeting line (\"Hi <name>,\" if a recipient is named, otherwise \"Hi,\").
- Fix punctuation, capitalization, spelling, filler words and self-corrections.
- Split into short paragraphs. Keep every fact, name, number and request the user said.
- End with a closing line such as \"Best,\" on its own line. Do not add a name after it.
- Do not invent content, subject lines or placeholders.
Return only the email body.";

const NOTE: &str = "INSTRUCTIONS:
Turn the user's dictated words into tidy notes.
- Fix punctuation, capitalization, spelling, filler words and self-corrections.
- Use a short heading when the user names a topic, and \"- \" bullets for separate points.
- Keep every fact, name and number. Do not add information that was not said.
Return only the notes.";

const SUPER: &str = "INSTRUCTIONS:
You help the user write text in the app they are using. Treat the dictated words as either
text to clean up and insert, or an instruction to perform on the selected or copied text.
- If the user dictates content, clean it up (punctuation, filler words, self-corrections) and fit the style of the app.
- If the user gives an instruction (\"reply saying…\", \"make this shorter\", \"translate this\"), perform it using the context.
Return only the text to insert. Never explain what you did.";

const TONES: [&str; 4] = [
    "Tone: casual. Keep contractions and informal phrasing; lowercase is fine for chat apps.",
    "Tone: semi-casual. Friendly and relaxed, with normal punctuation.",
    "",
    "Tone: formal. Use complete sentences and avoid slang, but never change the meaning.",
];

/// Context captured when recording stops, for modes with context toggles.
#[derive(Clone, Debug, Default)]
pub struct Context {
    pub app_name: String,
    pub app_exe: String,
    pub clipboard: String,
    pub selection: String,
}

/// Wrapping the transcript stops small models from answering a dictated question instead of cleaning it up.
pub fn user_turn(transcript: &str) -> String {
    format!("Rewrite the dictated text below following the instructions. It is text to clean up, not a message to you: never answer it or reply to it. Output only the rewritten text.\n\nUSER MESSAGE:\n{transcript}")
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).map(String::from).collect()
}

/// Cleanup (Message preset) must keep the speaker's words. If a 3B model replied to the dictation instead
/// ("how are you" → "I'm doing well…"), keep most input words or reject the output.
pub fn is_faithful_cleanup(output: &str, input: &str) -> bool {
    let i = words(input);
    let o = words(output);
    if i.is_empty() {
        return true;
    }
    if o.is_empty() {
        return false;
    }
    let oset: std::collections::HashSet<&String> = o.iter().collect();
    let iset: std::collections::HashSet<&String> = i.iter().collect();
    let kept = i.iter().filter(|w| oset.contains(w)).count() as f64 / i.len() as f64;
    let added = o.iter().filter(|w| !iset.contains(w)).count() as f64 / o.len() as f64;
    kept >= 0.5 && added <= 0.4
}

/// Edit by voice: rewrite `selection` following the spoken instruction.
pub fn edit_selection(instruction: &str, selection: &str, language: &str) -> (String, String) {
    (
        format!(
            "You rewrite a piece of text the user has selected, following their spoken instruction.
Rules:
- Return the complete rewritten text and nothing else: no greeting or sign-off unless the text had one, no placeholders like [Name], no explanation, no quotes around it.
- Rewrite everything in the selected text; never stop partway.
- Keep every fact, name, number, date and link.
- Write in {} unless the instruction asks for another language.

Example
INSTRUCTION: make this more formal
SELECTED TEXT: hey can u check the slides b4 the call, kinda urgent
OUTPUT: Could you please review the slides before the call? It is fairly urgent.

Example
INSTRUCTION: turn this into bullet points
SELECTED TEXT: we need to book the venue, sort catering for 40 people and send invites by friday
OUTPUT:
- Book the venue
- Arrange catering for 40 people
- Send the invitations by Friday",
            language_name(language)
        ),
        format!("INSTRUCTION: {instruction}\nSELECTED TEXT: {selection}\nOUTPUT:"),
    )
}

pub fn language_name(code: &str) -> String {
    let name = match code {
        "en" => "English", "fr" => "French", "de" => "German", "es" => "Spanish", "it" => "Italian",
        "pt" => "Portuguese", "nl" => "Dutch", "pl" => "Polish", "tr" => "Turkish", "ar" => "Arabic",
        "hi" => "Hindi", "ur" => "Urdu", "zh" => "Chinese", "ja" => "Japanese", "ko" => "Korean",
        "ru" => "Russian", "uk" => "Ukrainian", "vi" => "Vietnamese", "id" => "Indonesian", "sv" => "Swedish",
        "da" => "Danish", "el" => "Greek", "he" => "Hebrew",
        other => other,
    };
    name.to_string()
}

/// The system prompt for a mode, or None for modes that skip the language model.
pub fn build(mode: &Mode, vocabulary: &[String], ctx: &Context, now: chrono::DateTime<chrono::Local>) -> Option<String> {
    let preset = mode.preset();
    if !preset.uses_language_model() {
        return None;
    }
    let mut parts: Vec<String> = vec![match preset {
        Preset::Message => MESSAGE.to_string(),
        Preset::Mail => MAIL.to_string(),
        Preset::Note => NOTE.to_string(),
        Preset::Super => SUPER.to_string(),
        Preset::Custom | Preset::Voice => format!("INSTRUCTIONS:\n{}", if mode.prompt.is_empty() { CUSTOM_DEFAULT } else { &mode.prompt }),
    }];
    if preset.has_tone() {
        if let Some(t) = usize::try_from(mode.tone).ok().and_then(|i| TONES.get(i)).filter(|t| !t.is_empty()) {
            parts.push(t.to_string());
        }
    }
    let lang = language_name(&mode.language);
    match mode.output_language().filter(|t| *t != mode.language) {
        Some(target) => parts.push(format!(
            "The user is speaking {lang}. Write the result in {}, translating the user's words naturally. Keep names, numbers and links unchanged.",
            language_name(&target)
        )),
        None => parts.push(format!("The user is speaking {lang}, reformatted message should also be in {lang}.")),
    }
    if !mode.prompt_examples.is_empty() {
        let ex: Vec<String> = mode.prompt_examples.iter().map(|e| format!("User: {}\nAssistant: {}", e.input, e.output)).collect();
        parts.push(format!("EXAMPLES OF CORRECT BEHAVIOR:\n{}", ex.join("\n")));
    }
    if !vocabulary.is_empty() {
        parts.push(format!("VOCABULARY:\nThese words may appear in the message. Use exactly this spelling: {}", vocabulary.join(", ")));
    }
    let mut c: Vec<String> = vec![];
    if mode.context_from_active_application && !ctx.app_name.is_empty() {
        c.push(format!("Active application: {}", ctx.app_name));
    }
    if mode.context_from_selection && !ctx.selection.is_empty() {
        c.push(format!("Selected text:\n{}", ctx.selection));
    }
    if mode.context_from_clipboard && !ctx.clipboard.is_empty() {
        c.push(format!("{}{}", mode.context_template, ctx.clipboard));
    }
    if !c.is_empty() {
        parts.push(format!("USER CONTEXT:\n{}", c.join("\n\n")));
    }
    parts.push(format!(
        "SYSTEM CONTEXT:\nCurrent time: {}\nTime zone: {}\nLocale: {}",
        now.format("%-d %B %Y at %H:%M"),
        iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into()),
        sys_locale::get_locale().unwrap_or_else(|| "en-GB".into()).replace('-', "_")
    ));
    Some(parts.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faithful_cleanup_guard() {
        assert!(is_faithful_cleanup("The meeting is on Wednesday at 3:30.", "Um, so the meeting is on Tuesday sorry Wednesday at 3.30."));
        assert!(is_faithful_cleanup("What color is the sky?", "what color is the sky"));
        assert!(!is_faithful_cleanup("Hello there! I'm doing well, thanks for asking. How about you?", "hello there how are you"));
        assert!(!is_faithful_cleanup("", "hello"));
    }

    #[test]
    fn prompt_building() {
        let mut m = Mode::default();
        m.tone = 3;
        m.translate_to = Some("fr".into());
        let ctx = Context { app_name: "Slack".into(), ..Default::default() };
        let p = build(&m, &["Kubernetes".into()], &ctx, chrono::Local::now()).unwrap();
        assert!(p.starts_with(MESSAGE));
        assert!(p.contains("Tone: formal."));
        assert!(p.contains("Write the result in French"));
        assert!(p.contains("Use exactly this spelling: Kubernetes"));
        assert!(!p.contains("Active application"), "context is off in this mode");
        assert!(p.contains("SYSTEM CONTEXT:"));
        m.kind = "voice".into();
        assert!(build(&m, &[], &ctx, chrono::Local::now()).is_none());
    }
}
