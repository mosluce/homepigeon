//! Runs the Claude Code CLI that the user installed and signed in to.
//!
//! The broker never touches the sign-in: it starts the unmodified program and
//! the program finds its own credentials.

mod approval;
mod locate;
mod output;

use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use homepigeon_core::{
    agent::{Agent, AgentError, AgentInfo, RunHost, RunOutcome, RunRequest},
    sensitive::Sensitive,
};
use homepigeon_process::ProcessTree;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::{Instant, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{approval::Desk, output::Transcript};

pub use crate::approval::{APPROVAL_COMMAND, serve_approvals};

/// The oldest version this was tested with.
const MIN_VERSION: [u32; 3] = [2, 1, 357];
/// How long the first turn may wait for tool servers. Without waiting,
/// claude.ai connectors are often missing from it.
const CONNECT_TIMEOUT_MS: &str = "15000";
/// After its answer the CLI may still run hooks.
const EXIT_GRACE: Duration = Duration::from_secs(10);
/// After it exited, for output that is still in the pipe.
const DRAIN: Duration = Duration::from_secs(2);
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const STDERR_LIMIT: usize = 8 * 1024;

/// Set by a surrounding Claude Code session, and would make ours look nested.
/// Other `CLAUDE_*` variables can hold the user's own provider settings.
const SESSION_VARIABLES: [&str; 9] = [
    "CLAUDECODE",
    "CLAUDE_AGENT_SDK_VERSION",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_PID",
];

pub struct ClaudeAgent {
    program: Option<PathBuf>,
    approver: PathBuf,
}

impl ClaudeAgent {
    /// Uses `program` if given, and otherwise looks in the usual places.
    /// `approver` is a program that calls [`serve_approvals`] when started with
    /// [`APPROVAL_COMMAND`].
    pub fn new(program: Option<PathBuf>, approver: PathBuf) -> Self {
        Self { program, approver }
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
fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    for name in SESSION_VARIABLES {
        command.env_remove(name);
    }
    command
}

/// Runs a short command that does not talk to the model.
async fn query(program: &Path, args: &[&str]) -> Result<String, AgentError> {
    let mut command = command(program);
    command
        .args(args)
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = timeout(PROBE_TIMEOUT, command.output())
        .await
        .map_err(|_| failed("the program did not answer"))?
        .map_err(|error| spawn_error(&error))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn failed(reason: &str) -> AgentError {
    AgentError::Failed(Sensitive::new(reason.to_string()))
}

fn spawn_error(error: &io::Error) -> AgentError {
    match error.kind() {
        io::ErrorKind::NotFound => AgentError::NotFound,
        _ => failed(&format!("the program could not be started: {error}")),
    }
}

fn parse_version(text: &str) -> Option<[u32; 3]> {
    let mut numbers = text.split_whitespace().next()?.splitn(3, '.');
    let mut next = || {
        let part = numbers.next()?;
        let digits = part.find(|c: char| !c.is_ascii_digit());
        part[..digits.unwrap_or(part.len())].parse().ok()
    };
    Some([next()?, next()?, next()?])
}

#[async_trait]
impl Agent for ClaudeAgent {
    async fn probe(&self) -> Result<AgentInfo, AgentError> {
        let program = self.program()?;
        let answer = query(&program, &["--version"]).await?;
        let version = parse_version(&answer)
            .ok_or_else(|| failed("the program does not look like Claude Code"))?;
        let show = |[a, b, c]: [u32; 3]| format!("{a}.{b}.{c}");
        if version < MIN_VERSION {
            return Err(AgentError::TooOld {
                found: show(version),
                required: show(MIN_VERSION),
            });
        }
        let status = query(&program, &["auth", "status"]).await?;
        // Only a clear "no" counts. The answer also names the account, so it
        // must not be logged.
        let signed_out = serde_json::from_str::<serde_json::Value>(&status)
            .is_ok_and(|status| status["loggedIn"] == false);
        if signed_out {
            return Err(AgentError::NotSignedIn);
        }
        Ok(AgentInfo {
            program,
            version: show(version),
        })
    }

    async fn run(
        &self,
        request: RunRequest,
        host: Arc<dyn RunHost>,
        cancel: CancellationToken,
    ) -> Result<RunOutcome, AgentError> {
        let program = self.program()?;
        let desk = Desk::open(&self.approver, host.clone())
            .await
            .map_err(|error| failed(&format!("permission requests cannot be handled: {error}")))?;
        let mut command = command(&program);
        command
            .args(["-p", "--output-format", "stream-json", "--verbose"])
            // Overrides a default of skipping permission checks.
            .args(["--permission-mode", "manual"])
            // In addition to the user's own tool servers.
            .arg("--mcp-config")
            .arg(desk.config())
            .args(["--permission-prompt-tool", &Desk::tool()])
            .env("MCP_CONNECTION_NONBLOCKING", "0")
            .env("MCP_CONNECT_TIMEOUT_MS", CONNECT_TIMEOUT_MS)
            .current_dir(&request.working_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(session) = &request.resume {
            command.args(["--resume", session.as_str()]);
        }
        let mut process = ProcessTree::spawn(command).map_err(|error| spawn_error(&error))?;

        // Written from its own task, because a long prompt fills the pipe
        // before the CLI starts reading. A failure shows in the result.
        let mut stdin = process.stdin();
        let prompt = request.prompt;
        let writer = tokio::spawn(async move {
            let _ = stdin.write_all(prompt.expose().as_bytes()).await;
        });
        let stderr = tokio::spawn(read_tail(process.stderr()));
        let mut stdout = BufReader::new(process.stdout());

        let mut transcript = Transcript::default();
        let mut line = Vec::new();
        let mut exited = false;
        let mut give_up: Option<Instant> = None;
        loop {
            let deadline = give_up.unwrap_or_else(Instant::now);
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    process.stop().await;
                    return Err(AgentError::Cancelled);
                }
                // Dropping this future keeps what was read in `line`.
                read = stdout.read_until(b'\n', &mut line) => {
                    let end = !matches!(read, Ok(n) if n > 0);
                    if let Some(started) = transcript.read(&line) {
                        host.session_started(&started.session, &started.missing).await;
                    }
                    line.clear();
                    if end {
                        break;
                    }
                    if transcript.has_result() {
                        give_up = Some(Instant::now() + EXIT_GRACE);
                    }
                }
                () = process.wait(), if !exited => {
                    exited = true;
                    // A process it left behind can keep the pipe open.
                    give_up = Some(Instant::now() + DRAIN);
                }
                () = sleep_until(deadline), if give_up.is_some() => break,
            }
        }
        if !exited {
            let deadline = give_up.unwrap_or_else(|| Instant::now() + EXIT_GRACE);
            tokio::select! {
                () = process.wait() => {}
                () = cancel.cancelled() => {
                    process.stop().await;
                    return Err(AgentError::Cancelled);
                }
                () = sleep_until(deadline) => process.stop().await,
            }
        }
        writer.abort();
        let stderr = timeout(DRAIN, stderr).await;
        let stderr = stderr.ok().and_then(Result::ok).unwrap_or_default();
        transcript.finish(&stderr, request.resume.is_some())
    }
}

/// Keeps the last part of a stream, reading all of it so that the writer
/// never blocks.
async fn read_tail(mut stream: impl AsyncRead + Unpin) -> String {
    let mut tail = Vec::new();
    let mut buffer = [0; 4096];
    while let Ok(n @ 1..) = stream.read(&mut buffer).await {
        tail.extend_from_slice(&buffer[..n]);
        let excess = tail.len().saturating_sub(STDERR_LIMIT);
        tail.drain(..excess);
    }
    String::from_utf8_lossy(&tail).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_from_the_clis_answer() {
        assert_eq!(parse_version("2.1.357 (Claude Code)\n"), Some([2, 1, 357]));
        assert_eq!(parse_version("3.0.0-beta.1"), Some([3, 0, 0]));
        for other in ["", "claude", "2.1", "v2.1.0"] {
            assert_eq!(parse_version(other), None, "{other}");
        }
        assert!([2, 2, 0] > MIN_VERSION && [2, 1, 99] < MIN_VERSION);
    }
}
