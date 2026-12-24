//! What the program asks before it acts.

use homepigeon_core::{
    agent::{ApprovalId, ApprovalRequest, RunHost},
    sensitive::Sensitive,
};
use serde_json::{Map, Value, json};

use crate::turn::Turn;

enum Kind {
    /// Of a command or a file change.
    Action,
    McpTool,
    /// More access for the rest of the turn.
    Permissions(Value),
}

pub struct Question {
    kind: Kind,
    tool: String,
    input: Value,
}

/// `None` if this is no question that the owner can answer, or if it does not
/// show what would happen.
pub fn read(method: &str, params: &Value, turn: &Turn) -> Option<Question> {
    let (kind, tool, input) = match method {
        "item/commandExecution/requestApproval" => {
            let network = &params["networkApprovalContext"];
            if network.is_object() {
                let input = pick(network, &["host", "protocol"]);
                (Kind::Action, "Network".to_string(), input)
            } else {
                params["command"].as_str()?;
                let input = pick(params, &["command", "cwd", "reason"]);
                (Kind::Action, "Shell".into(), input)
            }
        }
        "item/fileChange/requestApproval" => {
            let changes = turn.change(params["itemId"].as_str()?)?.as_array()?;
            let mut input = pick(params, &["reason", "grantRoot"]);
            let (mut files, mut diffs) = (Vec::new(), Vec::new());
            for change in changes {
                let path = change["path"].as_str()?;
                let kind = change["kind"]["type"].as_str()?;
                files.push(match change["kind"]["move_path"].as_str() {
                    Some(target) => format!("{kind} {path} → {target}"),
                    None => format!("{kind} {path}"),
                });
                diffs.push(change["diff"].as_str()?);
            }
            if files.is_empty() {
                return None;
            }
            input["files"] = files.join("\n").into();
            input["diff"] = diffs.join("\n").into();
            (Kind::Action, "Edit".into(), input)
        }
        "mcpServer/elicitation/request" => {
            let meta = &params["_meta"];
            if meta["codex_approval_kind"] != "mcp_tool_call" {
                return None;
            }
            let server = params["serverName"].as_str()?;
            // Without a name, the message is all there is to show.
            let tool = match meta["tool_name"].as_str() {
                Some(tool) => format!("{server} / {tool}"),
                None => server.to_string(),
            };
            let input = match &meta["tool_params"] {
                input @ Value::Object(_) => input.clone(),
                _ => json!({ "message": params["message"].as_str()? }),
            };
            (Kind::McpTool, tool, input)
        }
        "item/permissions/requestApproval" => {
            let wanted = params["permissions"].clone();
            let mut input = pick(params, &["cwd", "reason"]);
            input["permissions"] = wanted.clone();
            (Kind::Permissions(wanted), "Permissions".into(), input)
        }
        _ => return None,
    };
    Some(Question { kind, tool, input })
}

/// How to say no to what [`read`] does not understand, if the program would
/// not take an error for an answer.
pub fn refusal(method: &str) -> Option<Value> {
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            Some(json!({ "decision": "decline" }))
        }
        "mcpServer/elicitation/request" => Some(json!({ "action": "decline", "content": null })),
        "item/permissions/requestApproval" => Some(json!({ "permissions": {} })),
        _ => None,
    }
}

fn pick(from: &Value, names: &[&str]) -> Value {
    let picked: Map<_, _> = names
        .iter()
        .filter(|name| !from[**name].is_null())
        .map(|name| (name.to_string(), from[*name].clone()))
        .collect();
    picked.into()
}

impl Question {
    pub async fn put(self, host: &dyn RunHost) -> Value {
        let request = ApprovalRequest {
            id: ApprovalId::new(uuid::Uuid::new_v4().to_string()),
            tool: self.tool.clone(),
            input: Sensitive::new(self.input.to_string()),
        };
        self.answer(host.decide(request).await.is_allowed())
    }

    /// Only ever for this one action, not for later ones like it.
    pub fn answer(self, allowed: bool) -> Value {
        match (self.kind, allowed) {
            (Kind::Action, true) => json!({ "decision": "accept" }),
            (Kind::Action, false) => json!({ "decision": "decline" }),
            (Kind::McpTool, true) => json!({ "action": "accept", "content": {} }),
            (Kind::McpTool, false) => json!({ "action": "decline", "content": null }),
            (Kind::Permissions(wanted), true) => json!({ "permissions": wanted, "scope": "turn" }),
            (Kind::Permissions(_), false) => json!({ "permissions": {} }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_cannot_be_shown_is_not_asked() {
        let turn = Turn::default();
        let read = |method, params| read(method, &params, &turn).is_some();
        assert!(!read(
            "item/fileChange/requestApproval",
            json!({ "itemId": "unknown" })
        ));
        assert!(!read(
            "item/commandExecution/requestApproval",
            json!({ "itemId": "x", "kind": "writeStdin" })
        ));
        assert!(!read(
            "mcpServer/elicitation/request",
            json!({ "serverName": "s", "message": "Your password?", "_meta": null })
        ));
        assert!(!read("item/tool/requestUserInput", json!({})));
        for method in [
            "item/fileChange/requestApproval",
            "mcpServer/elicitation/request",
            "item/permissions/requestApproval",
        ] {
            let refusal = refusal(method).unwrap().to_string();
            assert!(!refusal.contains("accept"), "{refusal}");
        }
    }

    #[test]
    fn a_file_change_names_every_file() {
        let mut turn = Turn::default();
        let changes = json!([
            { "path": "/a", "kind": { "type": "add" }, "diff": "hello" },
            { "path": "/b", "kind": { "type": "update", "move_path": "/c" }, "diff": "@@" },
        ]);
        let item = json!({ "type": "fileChange", "id": "i", "changes": changes });
        turn.notice("item/started", &json!({ "item": item }));
        let asked = read(
            "item/fileChange/requestApproval",
            &json!({ "itemId": "i", "reason": null }),
            &turn,
        )
        .unwrap();
        assert_eq!(asked.tool, "Edit");
        assert_eq!(
            asked.input,
            json!({ "files": "add /a\nupdate /b → /c", "diff": "hello\n@@" })
        );
    }
}
