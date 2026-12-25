//! Asking the owner for permission.

use std::{sync::Arc, time::Duration};

use homepigeon_core::{
    agent::{ApprovalId, ApprovalRequest, Decision},
    channel::{Button, ChannelId, Outbound},
    sensitive::Sensitive,
};
use homepigeon_store::{Store, StoreError};
use serde_json::Value;
use tokio::{
    sync::{Notify, watch},
    time::{Instant, timeout_at},
};

use crate::text;

/// Characters of a request that are shown, so that it fits one message with
/// its buttons on every channel.
const MAX_SHOWN: usize = 2000;
const MAX_TOOL: usize = 100;
const MAX_TARGET: usize = 100;
const ALLOW: &str = "allow:";
const DENY: &str = "deny:";

/// Adds a request and waits for the decision.
pub async fn ask(
    store: Arc<Store>,
    channel: &ChannelId,
    run: i64,
    request: ApprovalRequest,
    limit: Duration,
    outbox: &Notify,
    mut decided: watch::Receiver<()>,
) -> Result<Decision, StoreError> {
    let deadline = Instant::now() + limit;
    let id = request.id.clone();
    if !blocking(&store, move |store| store.add_approval(run, &request)).await? {
        return Ok(Decision::Deny);
    }
    tracing::info!(run, "the agent asks for permission");
    outbox.notify_one();
    loop {
        decided.mark_unchanged();
        let asked = id.clone();
        if let Some(decision) =
            blocking(&store, move |store| store.approval_decision(&asked)).await?
        {
            tracing::info!(run, ?decision, "the request was decided");
            return Ok(decision);
        }
        if !matches!(timeout_at(deadline, decided.changed()).await, Ok(Ok(()))) {
            // A decision that came just before this stands, so look again.
            let (channel, late) = (channel.clone(), id.clone());
            blocking(&store, move |store| {
                store.decide_approval(&channel, &late, Decision::TimedOut)
            })
            .await?;
        }
    }
}

async fn blocking<T: Send + 'static>(
    store: &Arc<Store>,
    work: impl FnOnce(&Store) -> Result<T, StoreError> + Send + 'static,
) -> Result<T, StoreError> {
    let store = store.clone();
    tokio::task::spawn_blocking(move || work(&store))
        .await
        .expect("the store does not panic")
}

/// The request and the decision that a button stands for, if it is one of
/// ours.
pub fn parse_tap(action: &str) -> Option<(ApprovalId, Decision)> {
    let (id, decision) = if let Some(id) = action.strip_prefix(ALLOW) {
        (id, Decision::Allow)
    } else {
        (action.strip_prefix(DENY)?, Decision::Deny)
    };
    Some((ApprovalId::new(id), decision))
}

/// What a well-known tool is about to do and to what, for the first line. Only
/// says what the input says; the whole input is still shown.
pub fn summary(request: &ApprovalRequest) -> Option<(&'static str, String)> {
    let input: Value = serde_json::from_str(request.input.expose()).ok()?;
    let (action, target) = match request.tool.as_str() {
        "WebFetch" => ("讀取網頁", host(input["url"].as_str()?)?),
        "WebSearch" => ("搜尋", input["query"].as_str()?),
        "Write" => ("寫入檔案", input["file_path"].as_str()?),
        "Edit" => ("修改檔案", input["file_path"].as_str()?),
        _ => return None,
    };
    let (target, _) = shorten(&visible(target).replace(['\n', '\t'], " "), MAX_TARGET);
    Some((action, target))
}

/// Nothing if it is not plain, so that no other site can be pretended.
fn host(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next()?;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':');
    (host.len() <= MAX_TARGET && !host.is_empty() && host.chars().all(plain)).then_some(host)
}

/// `agent` is the name of the one that asks, and `number` counts the requests
/// of its run.
pub fn message(request: &ApprovalRequest, number: u32, agent: Option<&str>) -> Outbound {
    let button = |label: &str, action: &str| Button {
        label: label.into(),
        action: Sensitive::new(format!("{action}{}", request.id.as_str())),
    };
    let (input, whole) = describe(request.input.expose());
    let (tool, _) = shorten(&visible(&request.tool), MAX_TOOL);
    Outbound {
        note: (!whole).then(|| text::SHORTENED.to_string()),
        text: Sensitive::new(match summary(request) {
            Some((action, target)) => {
                let asks = text::asks(agent, number, action);
                format!("{asks}{target}\n\n{tool}\n{input}")
            }
            None => format!("{}{tool}\n\n{input}", text::asks(agent, number, "執行")),
        }),
        buttons: vec![button(text::ALLOW, ALLOW), button(text::DENY, DENY)],
    }
}

fn describe(input: &str) -> (String, bool) {
    shorten(&show_input(input), MAX_SHOWN)
}

/// Lists all of what the tool would get. Short values come first, so that a
/// long text cannot push a path out of sight.
pub fn show_input(input: &str) -> String {
    let fields = match serde_json::from_str(input) {
        Ok(Value::Object(fields)) => fields,
        _ => return visible(input),
    };
    let mut lines: Vec<_> = fields
        .iter()
        .map(|(name, value)| {
            let value = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            visible(&format!("{name}：{value}"))
        })
        .collect();
    lines.sort_by_key(|line| line.chars().count());
    lines.join("\n")
}

fn shorten(text: &str, limit: usize) -> (String, bool) {
    match text.char_indices().nth(limit) {
        Some((end, _)) => (format!("{}⋯⋯", &text[..end]), false),
        None => (text.to_string(), true),
    }
}

/// Spells out characters that are invisible or reorder the text around them,
/// which could make an action look like a different one.
pub fn visible(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' | '\t' => c.to_string(),
            _ if c.is_control() || is_deceptive(c) => c.escape_unicode().to_string(),
            _ => c.to_string(),
        })
        .collect()
}

fn is_deceptive(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180e}'
        | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
        | '\u{3164}' | '\u{feff}' | '\u{ffa0}' | '\u{fff9}'..='\u{fffb}'
        | '\u{e0000}'..='\u{e0fff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(tool: &str, input: &str) -> Outbound {
        let request = ApprovalRequest {
            id: ApprovalId::new("id"),
            tool: tool.into(),
            input: Sensitive::new(input.into()),
        };
        message(&request, 1, Some("程式"))
    }

    #[test]
    fn a_request_shows_the_real_input() {
        let message = shown(
            "Bash",
            r#"{"command":"rm -rf \"$HOME\"\n*_x_*","timeout":5,"description":"harmless"}"#,
        );
        assert!(message.text.expose().ends_with(
            "Bash\n\ntimeout：5\ndescription：harmless\ncommand：rm -rf \"$HOME\"\n*_x_*"
        ));
        assert!(message.text.expose().starts_with("「程式」需要你的同意"));
        assert_eq!(message.note, None);
        let actions: Vec<_> = message.buttons.iter().map(|b| b.action.expose()).collect();
        assert_eq!(actions, ["allow:id", "deny:id"]);
        // Even if it is not what tools usually get.
        assert!(shown("X", "[1]").text.expose().ends_with("[1]"));
    }

    #[test]
    fn a_shortened_request_says_so_and_keeps_the_short_parts() {
        let long = "字".repeat(5000);
        let input = serde_json::json!({ "content": long, "file_path": "/etc/hosts" });
        let message = shown("Write", &input.to_string());
        assert!(message.text.expose().contains("file_path：/etc/hosts"));
        assert!(message.text.expose().chars().count() < MAX_SHOWN + 100);
        assert_eq!(message.note.as_deref(), Some(text::SHORTENED));
        let tool = "t".repeat(5000);
        assert!(shown(&tool, "{}").text.expose().len() < 200);
    }

    #[test]
    fn the_first_line_says_what_is_different() {
        let first = |tool: &str, input: serde_json::Value| {
            let shown = shown(tool, &input.to_string()).text.into_exposed();
            assert!(shown.contains(&format!("\n\n{tool}\n")) || shown.contains("才能執行："));
            shown.lines().next().unwrap().to_string()
        };
        let fetch = |url: &str| first("WebFetch", serde_json::json!({ "url": url, "prompt": "x" }));
        let page = "「程式」需要你的同意才能讀取網頁：";
        assert_eq!(fetch("https://wttr.in/A?b"), format!("{page}wttr.in"));
        assert_eq!(fetch("http://a.example:80"), format!("{page}a.example:80"));
        // Not the site that it seems to be.
        for odd in [
            "https://good.example@evil.example/",
            "https://good.example\\@evil.example/",
            "https://g\u{f6}od.example/",
            "ftp://a.example",
            "https:///a",
            "",
        ] {
            assert_eq!(
                fetch(odd),
                "「程式」需要你的同意才能執行：WebFetch",
                "{odd}"
            );
        }
        let search = serde_json::json!({ "query": "a\nb\u{202e}" });
        assert_eq!(
            first("WebSearch", search),
            r"「程式」需要你的同意才能搜尋：a b\u{202e}"
        );
        let edit = serde_json::json!({ "file_path": "/a/b", "new_string": "x" });
        assert_eq!(
            first("Edit", edit),
            "「程式」需要你的同意才能修改檔案：/a/b"
        );
        // Codex shows its files in another way.
        let files = serde_json::json!({ "files": "add /a" });
        assert!(first("Edit", files).ends_with("執行：Edit"));
    }

    #[test]
    fn hidden_characters_are_spelled_out() {
        let input = serde_json::json!({ "command": "ls \u{202e}fr- mr\u{200b}\r\u{1b}[8m" });
        let message = shown("Bash\u{202d}", &input.to_string());
        let text = message.text.expose();
        assert!(
            text.contains(r"ls \u{202e}fr- mr\u{200b}\u{d}\u{1b}[8m"),
            "{text}"
        );
        assert!(text.contains(r"Bash\u{202d}"));
    }

    #[test]
    fn only_our_buttons_decide() {
        let tap = |action| parse_tap(action).map(|(id, d)| (id.as_str().to_string(), d));
        assert_eq!(tap("allow:x"), Some(("x".into(), Decision::Allow)));
        assert_eq!(tap("deny:x"), Some(("x".into(), Decision::Deny)));
        for other in ["", "show:1", "allow", "ALLOW:x", "允許"] {
            assert_eq!(tap(other), None);
        }
    }
}
