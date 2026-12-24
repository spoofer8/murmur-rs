//! Sends a meeting's notes and transcript to a Notion page.

use super::store::Record;
use serde_json::{json, Value};
use std::time::Duration;

const VERSION: &str = "2022-06-28";

/// The page ID at the end of a Notion link.
fn page_id(link: &str) -> Option<String> {
    let path = link.split(['?', '#']).next()?;
    let hex: String = path.rsplit('/').next()?.chars().filter(|c| *c != '-').collect();
    let id = hex.get(hex.len().checked_sub(32)?..)?;
    id.chars().all(|c| c.is_ascii_hexdigit()).then(|| id.to_string())
}

fn call(method: &str, path: &str, body: &Value) -> Result<Value, String> {
    let key = crate::platform::secret("Notion").ok_or("Add your Notion key in Meeting settings.")?;
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(60))).build().into();
    let url = format!("https://api.notion.com/v1/{path}");
    let req = if method == "PATCH" { agent.patch(url) } else { agent.post(url) };
    let mut r = req.header("Authorization", format!("Bearer {key}")).header("Notion-Version", VERSION).send_json(body).map_err(|e| format!("Couldn't reach Notion: {e}"))?;
    let ok = r.status().is_success();
    let v: Value = r.body_mut().read_json().map_err(|e| e.to_string())?;
    if ok { Ok(v) } else { Err(format!("Notion said: {}", v["message"].as_str().unwrap_or("something went wrong"))) }
}

/// Creates a page for the meeting under the page chosen in Settings and returns its link.
pub fn export(r: &Record) -> Result<String, String> {
    let link = crate::prefs::get().meetings.notion_page;
    let parent = page_id(&link).ok_or("Paste the link of the Notion page to save meetings under, in Meeting settings.")?;
    let mut blocks = to_blocks(&r.notes());
    blocks.push(block("heading_2", "Transcript"));
    blocks.extend(r.transcript().lines().filter(|l| !l.trim().is_empty()).map(|l| block("paragraph", l)));
    // Notion takes 100 blocks at a time.
    let mut parts = blocks.chunks(100);
    let title = format!("{} ({})", r.title, r.started().format("%-d %b %Y"));
    let page = call("POST", "pages", &json!({
        "parent": {"page_id": parent},
        "properties": {"title": {"title": [{"text": {"content": title}}]}},
        "children": parts.next().unwrap_or_default(),
    }))?;
    let id = page["id"].as_str().ok_or("Notion didn't return the new page.")?;
    for part in parts {
        call("PATCH", &format!("blocks/{id}/children"), &json!({ "children": part }))?;
    }
    Ok(page["url"].as_str().unwrap_or_default().into())
}

fn block(kind: &str, text: &str) -> Value {
    json!({"object": "block", "type": kind, kind: {"rich_text": rich(text)}})
}

/// Markdown bold becomes Notion bold. Notion allows 2000 characters in each piece of text.
fn rich(text: &str) -> Vec<Value> {
    let mut out = vec![];
    for (i, part) in text.split("**").enumerate() {
        let chars: Vec<char> = part.chars().collect();
        for c in chars.chunks(1900) {
            out.push(json!({"type": "text", "text": {"content": c.iter().collect::<String>()}, "annotations": {"bold": i % 2 == 1}}));
        }
    }
    out
}

fn to_blocks(markdown: &str) -> Vec<Value> {
    markdown.lines().map(str::trim).filter(|l| !l.is_empty()).filter_map(|l| {
        let numbered = l.split_once(". ").filter(|(n, _)| n.len() < 4 && n.chars().all(|c| c.is_ascii_digit()));
        Some(if let Some(t) = l.strip_prefix("### ") {
            block("heading_3", t)
        } else if let Some(t) = l.strip_prefix("## ") {
            block("heading_2", t)
        } else if let Some(t) = l.strip_prefix("# ") {
            block("heading_1", t)
        } else if let Some((done, t)) = [("- [ ] ", false), ("- [x] ", true), ("- [X] ", true)].iter().find_map(|(p, d)| Some((*d, l.strip_prefix(p)?))) {
            json!({"object": "block", "type": "to_do", "to_do": {"rich_text": rich(t), "checked": done}})
        } else if let Some(t) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
            block("bulleted_list_item", t)
        } else if let Some((_, t)) = numbered {
            block("numbered_list_item", t)
        } else if l.chars().all(|c| c == '-') {
            json!({"object": "block", "type": "divider", "divider": {}})
        } else if l.starts_with('|') {
            if l.chars().all(|c| "|-: ".contains(c)) {
                return None;
            }
            // A table row reads fine as a line of text.
            block("bulleted_list_item", &l.trim_matches('|').split('|').map(str::trim).collect::<Vec<_>>().join(" · "))
        } else {
            block("paragraph", l)
        })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_page_links() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(page_id(&format!("https://www.notion.so/me/Meetings-{id}?pvs=4")).unwrap(), id);
        assert_eq!(page_id("01234567-89ab-cdef-0123-456789abcdef").unwrap(), id);
        assert_eq!(page_id("https://notion.so/Meetings"), None);
        assert_eq!(page_id(""), None);
    }

    #[test]
    fn markdown_becomes_blocks() {
        let b = to_blocks("# Title\n\nSome **bold** text\n- [ ] Task\n- point\n1. one\n---\n| A | B |\n|---|---|\n| c | d |");
        let kinds: Vec<_> = b.iter().map(|b| b["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["heading_1", "paragraph", "to_do", "bulleted_list_item", "numbered_list_item", "divider", "bulleted_list_item", "bulleted_list_item"]);
        assert_eq!(b[1]["paragraph"]["rich_text"][1]["annotations"]["bold"], true);
        assert_eq!(rich(&"é".repeat(4_000)).len(), 3);
    }
}
