//! What the program reports while it works on a prompt.

use std::collections::{BTreeMap, HashMap};

use homepigeon_core::agent::{AgentError, ToolServer};
use serde_json::Value;

use crate::failed;

#[derive(Default)]
pub struct Turn {
    /// The conversation. Helpers of the agent have their own.
    thread: String,
    /// Each with its phase.
    said: Vec<(String, String)>,
    /// File changes by their item, since the question about one only names it.
    changes: HashMap<String, Value>,
    servers: BTreeMap<String, String>,
    end: Option<Value>,
}

impl Turn {
    pub fn follow(&mut self, thread: String) {
        self.thread = thread;
    }

    /// Unknown methods and fields are expected, since the program updates
    /// itself.
    pub fn notice(&mut self, method: &str, params: &Value) {
        let item = &params["item"];
        let ours = params["threadId"] == *self.thread && !self.thread.is_empty();
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        match method {
            "item/started" if item["type"] == "fileChange" => {
                self.changes
                    .insert(text(&item["id"]), item["changes"].clone());
            }
            "item/completed" if item["type"] == "fileChange" => {
                self.changes.remove(&text(&item["id"]));
            }
            "item/completed" if ours && item["type"] == "agentMessage" => {
                self.said.push((text(&item["phase"]), text(&item["text"])));
            }
            "turn/completed" if ours => self.end = Some(params["turn"].clone()),
            "mcpServer/startupStatus/updated" => {
                let status = if params["failureReason"] == "reauthenticationRequired" {
                    "needs-auth".into()
                } else {
                    text(&params["status"])
                };
                self.servers.insert(text(&params["name"]), status);
            }
            _ => {}
        }
    }

    pub fn change(&self, item: &str) -> Option<&Value> {
        self.changes.get(item)
    }

    pub fn is_over(&self) -> bool {
        self.end.is_some()
    }

    pub fn has_servers(&self) -> bool {
        !self.servers.is_empty()
    }

    pub fn missing_servers(&self) -> Vec<ToolServer> {
        self.servers
            .iter()
            .filter(|(_, status)| *status != "ready" && *status != "starting")
            .map(|(name, status)| ToolServer {
                name: name.clone(),
                status: status.clone(),
            })
            .collect()
    }

    pub fn result(&self) -> Result<String, AgentError> {
        let turn = self.end.as_ref().unwrap_or(&Value::Null);
        if turn["status"] == "completed" {
            return Ok(self.reply());
        }
        let error = &turn["error"];
        let info = &error["codexErrorInfo"];
        let unauthorized = info == "unauthorized"
            || info
                .as_object()
                .is_some_and(|info| info.values().any(|v| v["httpStatusCode"] == 401));
        if unauthorized {
            return Err(AgentError::NotSignedIn);
        }
        Err(failed(
            error["message"]
                .as_str()
                .unwrap_or("the turn did not finish"),
        ))
    }

    fn reply(&self) -> String {
        let answers: Vec<_> = self
            .said
            .iter()
            .filter(|(phase, _)| phase == "final_answer" || phase == "partial_answer")
            .map(|(_, text)| text.as_str())
            .collect();
        if answers.is_empty() {
            // Not every model tells what kind of text it is.
            return self.said.last().map_or(String::new(), |(_, t)| t.clone());
        }
        answers.join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn turn(said: &[(Value, &str)]) -> Turn {
        let mut turn = Turn::default();
        turn.follow("t".into());
        for (phase, text) in said {
            let item = json!({ "type": "agentMessage", "id": "m", "phase": phase, "text": text });
            turn.notice("item/completed", &json!({ "threadId": "t", "item": item }));
            // What a helper says is not for the owner.
            let item = json!({ "type": "agentMessage", "phase": "final_answer", "text": "no" });
            turn.notice("item/completed", &json!({ "threadId": "u", "item": item }));
        }
        turn
    }

    #[test]
    fn the_reply_is_the_answer_without_the_commentary() {
        let said = turn(&[
            (json!("commentary"), "looking"),
            (json!("partial_answer"), "one"),
            (json!("final_answer"), "two"),
        ]);
        assert_eq!(said.reply(), "one\n\ntwo");
        assert_eq!(turn(&[(json!(null), "a"), (json!(null), "b")]).reply(), "b");
        assert_eq!(turn(&[]).reply(), "");
    }

    #[test]
    fn only_the_end_of_our_own_turn_counts() {
        let mut turn = turn(&[]);
        let end = |thread| json!({ "threadId": thread, "turn": { "status": "completed" } });
        turn.notice("turn/completed", &end("u"));
        assert!(!turn.is_over());
        turn.notice("turn/completed", &end("t"));
        assert!(turn.is_over() && turn.result().is_ok());
    }
}
