//! Runs the Codex CLI that the user installed and signed in to, through
//! `codex app-server`, the interface that OpenAI documents for other programs.
//!
//! The broker never touches the sign-in: it starts the unmodified program and
//! the program finds its own credentials.

mod locate;
mod question;
mod sandbox;
mod server;
mod turn;

use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use homepigeon_core::{
    agent::{Agent, AgentError, AgentInfo, NoSandbox, RunHost, RunOutcome, RunRequest, SessionId},
    sensitive::Sensitive,
};
use homepigeon_process::{parse_version, succeeds};
use serde_json::{Value, json};
use tokio::{process::Command, time::timeout};
use tokio_util::sync::CancellationToken;

use crate::{sandbox::Confined, server::Server};

/// The oldest version this was tested with.
const MIN_VERSION: [u32; 3] = [0, 180, 0];
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REASON: usize = 500;

/// Set for the commands that a surrounding Codex session runs.
const SESSION_VARIABLES: [&str; 4] = [
    "CODEX_INTERNAL_ORIGINATOR_OVERRIDE",
    "CODEX_SANDBOX",
    "CODEX_SANDBOX_NETWORK_DISABLED",
    "CODEX_THREAD_ID",
];

pub struct CodexAgent {
    program: Option<PathBuf>,
}

impl CodexAgent {
    /// Uses `program` if given, and otherwise looks in the usual places.
    pub fn new(program: Option<PathBuf>) -> Self {
        Self { program }
    }

    fn program(&self) -> Result<PathBuf, AgentError> {
        match &self.program {
            Some(path) => path.is_file().then(|| path.clone()),
            None => locate::find(),
        }
        .ok_or(AgentError::NotFound)
    }
}

/// Started directly, never through a shell.
fn command(program: &Path, directory: &Path) -> Command {
    let mut command = Command::new(program);
    for name in SESSION_VARIABLES {
        command.env_remove(name);
    }
    command.current_dir(directory);
    command
}

/// What the agent may do. Given each time, so that settings which skip the
/// questions do not apply. Reading needs no permission. Codex would also
/// start to trust the settings inside a directory that it may write to.
fn permissions(directory: &Path) -> Result<Value, AgentError> {
    Ok(json!({
        "cwd": text(directory)?,
        "sandbox": "read-only",
        "approvalPolicy": "on-request",
        "approvalsReviewer": "user",
    }))
}

fn text(path: &Path) -> Result<&str, AgentError> {
    path.to_str()
        .ok_or_else(|| failed("the working directory has characters that cannot be used"))
}

fn failed(reason: &str) -> AgentError {
    AgentError::Failed(Sensitive::new(summarize(reason)))
}

fn spawn_error(error: &io::Error) -> AgentError {
    match error.kind() {
        io::ErrorKind::NotFound => AgentError::NotFound,
        _ => failed(&format!("the program could not be started: {error}")),
    }
}

/// Shortens an error and removes anything that looks like an OpenAI key.
fn summarize(reason: &str) -> String {
    let words: Vec<_> = reason
        .split(' ')
        .map(|word| match word.find("sk-") {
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

async fn version(program: &Path) -> Result<[u32; 3], AgentError> {
    let mut command = command(program, &std::env::temp_dir());
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = timeout(PROBE_TIMEOUT, command.output())
        .await
        .map_err(|_| failed("the program did not answer"))?
        .map_err(|error| spawn_error(&error))?;
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .strip_prefix("codex-cli ")
        .and_then(parse_version)
        .ok_or_else(|| failed("the program does not look like Codex"))
}

#[async_trait]
impl Agent for CodexAgent {
    async fn probe(&self) -> Result<AgentInfo, AgentError> {
        let program = self.program()?;
        let version = version(&program).await?;
        let show = |[a, b, c]: [u32; 3]| format!("{a}.{b}.{c}");
        if version < MIN_VERSION {
            return Err(AgentError::TooOld {
                found: show(version),
                required: show(MIN_VERSION),
            });
        }
        let mut server = Server::start(command(&program, &std::env::temp_dir()), None)?;
        let ready = timeout(PROBE_TIMEOUT, server.greet())
            .await
            .unwrap_or_else(|_| Err(failed("the program did not answer")));
        server.end().await;
        ready?;
        Ok(AgentInfo {
            program,
            version: show(version),
        })
    }

    async fn check_sandbox(&self) -> Result<(), AgentError> {
        let program = self.program()?;
        let confined = Confined::new(&program, None)?;
        let command = confined.command(command(&program, &std::env::temp_dir()));
        let mut server = Server::start(command, None)?;
        server.experimental = true;
        let result = async {
            server.hello().await?;
            confined.check(&mut server).await
        }
        .await;
        server.end().await;
        result
    }

    async fn run(
        &self,
        request: RunRequest,
        host: Arc<dyn RunHost>,
        cancel: CancellationToken,
    ) -> Result<RunOutcome, AgentError> {
        let program = self.program()?;
        let mut start = command(&program, &request.working_dir);
        let confined = match &request.sandbox {
            Some(sandbox) => {
                let confined = Confined::new(&program, Some((&request.working_dir, sandbox)))?;
                start = confined.command(start);
                Some(confined)
            }
            None => None,
        };
        let mut server = Server::start(start, Some(host.clone()))?;
        server.experimental = confined.is_some();
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => None,
            result = converse(&mut server, request, confined.as_ref(), &*host) => Some(result),
        };
        match result {
            Some(Err(error @ AgentError::NoSandbox(_))) => {
                server.stop().await;
                Err(error)
            }
            Some(result) => {
                server.end().await;
                result
            }
            None => {
                server.stop().await;
                Err(AgentError::Cancelled)
            }
        }
    }

    async fn sign_in(&self, cancel: CancellationToken) -> Result<(), AgentError> {
        let mut command = command(&self.program()?, &std::env::temp_dir());
        command.arg("login");
        match succeeds(command, &cancel).await {
            Ok(Some(true)) => Ok(()),
            Ok(Some(false)) => Err(AgentError::NotSignedIn),
            Ok(None) => Err(AgentError::Cancelled),
            Err(error) => Err(spawn_error(&error)),
        }
    }
}

async fn converse(
    server: &mut Server,
    request: RunRequest,
    confined: Option<&Confined>,
    host: &dyn RunHost,
) -> Result<RunOutcome, AgentError> {
    server.greet().await?;
    let mut params = match confined {
        Some(confined) => {
            confined.check(server).await?;
            confined.permissions(server, &request.working_dir).await?
        }
        None => permissions(&request.working_dir)?,
    };
    let thread = if let Some(session) = &request.resume {
        params["threadId"] = session.as_str().into();
        params["excludeTurns"] = true.into();
        server.call("thread/resume", params).await?
    } else {
        server.call("thread/start", params).await?
    };
    let thread = match thread {
        Ok(result) => result["thread"]["id"].as_str().map(str::to_string),
        // The program reports this only as text.
        Err(reason) if request.resume.is_some() && reason.contains("no rollout found") => {
            return Err(AgentError::SessionNotFound);
        }
        Err(reason) => return Err(failed(&reason)),
    }
    .ok_or_else(|| failed("the program did not name the conversation"))?;
    let session = SessionId::new(thread.clone());
    host.session_started(&session, &[]).await;

    let text = request.prompt.into_exposed();
    let params = json!({
        "threadId": thread,
        "input": [{ "type": "text", "text": text }],
    });
    server.turn.follow(thread);
    server
        .call("turn/start", params)
        .await?
        .map_err(|reason| failed(&reason))?;
    while !server.turn.is_over() {
        server.step().await?;
        if confined.is_some() {
            no_servers(server)?;
        }
    }
    // They connect during the turn, so this was not known before.
    let missing = server.turn.missing_servers();
    if !missing.is_empty() {
        host.session_started(&session, &missing).await;
    }
    let reply = server.turn.result()?;
    Ok(RunOutcome {
        session,
        reply: Sensitive::new(reply),
    })
}

/// Tool servers run outside of the program's sandbox, so they are all turned
/// off. A later version could still start one from somewhere new.
fn no_servers(server: &Server) -> Result<(), AgentError> {
    if server.turn.has_servers() {
        tracing::warn!("a tool server was started in spite of the sandbox");
        return Err(AgentError::NoSandbox(NoSandbox::Broken));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_summaries_are_short_and_hold_no_keys() {
        assert_eq!(
            summarize("bad key: sk-proj-abc used"),
            "bad key: [redacted] used"
        );
        assert_eq!(summarize(&"字".repeat(501)).chars().count(), 501);
    }
}
