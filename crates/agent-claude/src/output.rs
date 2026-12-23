//! Reads the CLI's `stream-json` output.

use homepigeon_core::{
    agent::{AgentError, RunOutcome, SessionId, ToolServer},
    sensitive::Sensitive,
};
use serde::Deserialize;

const MAX_REASON: usize = 500;

/// Only the fields we use. Unknown event types and fields are expected, since
/// the CLI updates itself.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Event {
    System {
        #[serde(default)]
        subtype: String,
        session_id: Option<String>,
        #[serde(default)]
        mcp_servers: Vec<Server>,
    },
    Result(RunResult),
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Server {
    name: String,
    status: String,
}

#[derive(Deserialize)]
struct RunResult {
    #[serde(default)]
    is_error: bool,
    #[serde(default)]
    result: String,
    #[serde(default)]
    errors: Vec<String>,
}

pub struct Started {
    pub session: SessionId,
    pub missing: Vec<ToolServer>,
}

#[derive(Default)]
pub struct Transcript {
    session: Option<SessionId>,
    result: Option<RunResult>,
}

impl Transcript {
    /// Takes one line. Returns the session when the CLI first names it.
    pub fn read(&mut self, line: &[u8]) -> Option<Started> {
        match serde_json::from_slice(line).ok()? {
            Event::System {
                subtype,
                session_id: Some(id),
                mcp_servers,
            } if subtype == "init" && self.session.is_none() => {
                let session = SessionId::new(id);
                self.session = Some(session.clone());
                let missing = mcp_servers
                    .into_iter()
                    .filter(|server| server.status != "connected")
                    .map(|Server { name, status }| ToolServer { name, status })
                    .collect();
                Some(Started { session, missing })
            }
            Event::Result(result) => {
                self.result = Some(result);
                None
            }
            _ => None,
        }
    }

    pub fn has_result(&self) -> bool {
        self.result.is_some()
    }

    pub fn finish(self, stderr: &str, resumed: bool) -> Result<RunOutcome, AgentError> {
        let reason = match (self.result, self.session) {
            (Some(result), Some(session)) if !result.is_error => {
                return Ok(RunOutcome {
                    session,
                    reply: Sensitive::new(result.result),
                });
            }
            (Some(result), _) if !result.result.is_empty() => result.result,
            (Some(result), _) if !result.errors.is_empty() => result.errors.join("\n"),
            _ => stderr.trim().to_string(),
        };
        // The CLI reports these only as text.
        if resumed && reason.starts_with("No conversation found") {
            return Err(AgentError::SessionNotFound);
        }
        if reason.starts_with("Not logged in") {
            return Err(AgentError::NotSignedIn);
        }
        Err(AgentError::Failed(Sensitive::new(summarize(&reason))))
    }
}

/// Shortens an error and removes anything that looks like an Anthropic key.
fn summarize(reason: &str) -> String {
    let words: Vec<_> = reason
        .split(' ')
        .map(|word| match word.find("sk-ant-") {
            Some(start) => format!("{}[redacted]", &word[..start]),
            None => word.to_string(),
        })
        .collect();
    let reason = words.join(" ");
    match reason.char_indices().nth(MAX_REASON) {
        Some((end, _)) => format!("{}…", &reason[..end]),
        None => reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_summaries_are_short_and_hold_no_keys() {
        assert_eq!(
            summarize("bad key: sk-ant-api03-abc_DEF used"),
            "bad key: [redacted] used"
        );
        assert_eq!(
            summarize("x-api-key=sk-ant-1\nnext"),
            "x-api-key=[redacted]"
        );
        assert_eq!(summarize(&"字".repeat(501)).chars().count(), 501);
        assert_eq!(summarize("short"), "short");
    }
}
