//! Turns an [`Outbound`] into LINE message objects.

use homepigeon_core::channel::{Outbound, SendError};
use serde_json::{Value, json};

use crate::format::{MAX_MESSAGES, MAX_TEXT, split, units};

// Limits of the buttons template, which stays in the chat and works on every
// device. Quick replies would vanish with the next message.
const MAX_BUTTONS: usize = 4;
const MAX_BUTTON_TEXT: usize = 160;
const MAX_LABEL: usize = 20;
const MAX_ACTION: usize = 300;
const BUTTONS_CAPTION: &str = "請選擇：";

/// Fails rather than dropping part of a message.
pub fn render(message: &Outbound) -> Result<Vec<Value>, SendError> {
    let text = message.text.expose().trim_end();
    let plain = |text: &str| json!({ "type": "text", "text": text });
    let mut messages: Vec<_> = message.note.iter().map(|note| plain(note)).collect();
    let template = |caption: &str| {
        let actions: Vec<_> = message
            .buttons
            .iter()
            .map(|button| {
                json!({
                    "type": "postback",
                    "label": button.label,
                    "data": button.action.expose(),
                    "displayText": button.label,
                })
            })
            .collect();
        json!({
            "type": "template",
            "altText": caption,
            "template": { "type": "buttons", "text": caption, "actions": actions },
        })
    };

    let reason = if message.buttons.len() > MAX_BUTTONS {
        Some("too many buttons")
    } else if message
        .buttons
        .iter()
        .any(|b| b.label.is_empty() || units(&b.label) > MAX_LABEL)
    {
        Some("a button label is empty or too long")
    } else if message
        .buttons
        .iter()
        .any(|b| units(b.action.expose()) > MAX_ACTION)
    {
        Some("a button's data is too long")
    } else if text.trim().is_empty() {
        Some("the message is empty")
    } else {
        None
    };
    if let Some(reason) = reason {
        return Err(SendError::Rejected(reason.into()));
    }

    if !message.buttons.is_empty() && units(text) <= MAX_BUTTON_TEXT {
        messages.push(template(text));
        return Ok(messages);
    }
    let parts = split(text, MAX_TEXT)
        .into_iter()
        .map(str::trim_end)
        .filter(|part| !part.trim().is_empty())
        .map(plain);
    messages.extend(parts);
    if !message.buttons.is_empty() {
        messages.push(template(BUTTONS_CAPTION));
    }
    if messages.len() > MAX_MESSAGES {
        return Err(SendError::Rejected("the message is too long".into()));
    }
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use homepigeon_core::{channel::Button, sensitive::Sensitive};

    use super::*;
    use crate::format::paginate;

    fn outbound(text: &str, labels: &[&str]) -> Outbound {
        Outbound {
            note: None,
            text: Sensitive::new(text.into()),
            buttons: labels
                .iter()
                .map(|label| Button {
                    label: (*label).into(),
                    action: Sensitive::new(format!("do:{label}")),
                })
                .collect(),
        }
    }

    #[test]
    fn a_short_text_with_buttons_is_one_message() {
        let messages = render(&outbound("執行中", &["查看結果"])).unwrap();
        assert_eq!(
            messages,
            [json!({
                "type": "template",
                "altText": "執行中",
                "template": {
                    "type": "buttons",
                    "text": "執行中",
                    "actions": [{
                        "type": "postback", "label": "查看結果",
                        "data": "do:查看結果", "displayText": "查看結果",
                    }],
                },
            })]
        );
    }

    #[test]
    fn every_page_fits_in_one_reply_with_buttons() {
        let long = "字".repeat(47_000) + "\n\n" + &"word ".repeat(9_000);
        let pages = paginate(&long);
        assert!(pages.len() > 2);
        for page in pages {
            let mut message = outbound(&page, &["繼續"]);
            message.note = Some("note".into());
            let messages = render(&message).unwrap();
            assert_eq!(messages[0]["text"], "note");
            assert!(messages.len() <= MAX_MESSAGES);
            assert_eq!(messages.last().unwrap()["type"], "template");
        }
    }

    #[test]
    fn messages_line_would_refuse_are_reported() {
        let long_label = "a".repeat(21);
        for bad in [
            outbound(" \n", &[]),
            outbound("x", &["1", "2", "3", "4", "5"]),
            outbound("x", &[&long_label]),
            outbound("x", &[""]),
            outbound(&"x".repeat(MAX_TEXT * MAX_MESSAGES + 1), &[]),
        ] {
            assert!(matches!(render(&bad), Err(SendError::Rejected(_))));
        }
    }
}
