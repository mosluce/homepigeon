use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use homepigeon_agent_claude::ClaudeAgent;
use homepigeon_core::{
    agent::{
        Agent, AgentError, ApprovalRequest, Decision, RunHost, RunOutcome, RunRequest, SessionId,
        ToolServer,
    },
    sensitive::Sensitive,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

const FAKE: &str = env!("CARGO_BIN_EXE_fake-claude");

#[derive(Default)]
struct Host {
    started: Mutex<Vec<(SessionId, Vec<ToolServer>)>>,
}

#[async_trait]
impl RunHost for Host {
    async fn session_started(&self, session: &SessionId, missing: &[ToolServer]) {
        let started = (session.clone(), missing.to_vec());
        self.started.lock().unwrap().push(started);
    }

    async fn decide(&self, _: ApprovalRequest) -> Decision {
        Decision::Deny
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    agent: ClaudeAgent,
    host: Arc<Host>,
}

impl Fixture {
    fn new(mode: &str) -> Self {
        Self::with(&[("FAKE_MODE", mode)], "")
    }

    /// Starts the fake through a script, like an npm installation does.
    fn with(variables: &[(&str, &str)], before: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = script(dir.path(), variables, before);
        Self {
            dir,
            agent: ClaudeAgent::new(Some(script)),
            host: Arc::default(),
        }
    }

    async fn run(&self, prompt: &str, resume: Option<&str>) -> Result<RunOutcome, AgentError> {
        self.run_until(prompt, resume, CancellationToken::new())
            .await
    }

    async fn run_until(
        &self,
        prompt: &str,
        resume: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<RunOutcome, AgentError> {
        let request = RunRequest {
            prompt: Sensitive::new(prompt.into()),
            working_dir: self.dir.path().to_path_buf(),
            resume: resume.map(SessionId::new),
        };
        let run = self.agent.run(request, self.host.clone(), cancel);
        tokio::time::timeout(Duration::from_secs(40), run)
            .await
            .expect("the run never ended")
    }

    fn heartbeats(&self) -> u64 {
        fs::metadata(self.dir.path().join("heartbeat")).map_or(0, |m| m.len())
    }

    async fn assert_no_heartbeat(&self) {
        let before = self.heartbeats();
        assert!(before > 0, "the grandchild never ran");
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(self.heartbeats(), before, "the grandchild is still running");
    }
}

#[cfg(unix)]
fn script(dir: &Path, variables: &[(&str, &str)], before: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join("claude");
    let set: String = variables
        .iter()
        .map(|(k, v)| format!("export {k}='{v}'\n"))
        .collect();
    fs::write(
        &path,
        format!("#!/bin/sh\n{before}\n{set}exec '{FAKE}' \"$@\"\n"),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[cfg(windows)]
fn script(dir: &Path, variables: &[(&str, &str)], before: &str) -> PathBuf {
    let path = dir.join("claude.cmd");
    let set: String = variables
        .iter()
        .map(|(k, v)| format!("@set \"{k}={v}\"\r\n"))
        .collect();
    fs::write(&path, format!("{before}\r\n{set}@\"{FAKE}\" %*\r\n")).unwrap();
    path
}

fn failure(result: Result<RunOutcome, AgentError>) -> String {
    match result {
        Err(AgentError::Failed(reason)) => reason.into_exposed(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_prompt_gets_an_answer_and_a_session() {
    let f = Fixture::new("");
    let outcome = f.run("哈囉", None).await.unwrap();
    assert_eq!(outcome.reply.expose(), "哈囉");
    assert_eq!(outcome.session, SessionId::new("new-session"));
    let needs_auth = ToolServer {
        name: "mail".into(),
        status: "needs-auth".into(),
    };
    assert_eq!(
        *f.host.started.lock().unwrap(),
        [(SessionId::new("new-session"), vec![needs_auth])]
    );
}

#[tokio::test]
async fn the_cli_gets_the_expected_options_and_never_the_prompt() {
    let f = Fixture::new("");
    f.run("PROMPT", Some("abc")).await.unwrap();
    let seen = fs::read(f.dir.path().join("seen.json")).unwrap();
    let seen: Value = serde_json::from_slice(&seen).unwrap();
    let args = seen["args"].to_string();
    assert!(args.contains(r#""--permission-mode","manual""#), "{args}");
    assert!(args.contains(r#""--resume","abc""#), "{args}");
    assert!(!args.contains("PROMPT"));
    assert!(!args.contains("--bare") && !args.contains("--strict-mcp-config"));
    assert_eq!(seen["blocking"], "0");
    // This test may itself run inside Claude Code.
    assert_eq!(seen["nested"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn special_characters_arrive_unchanged() {
    let long = "很長的內容 ".repeat(50_000);
    for prompt in [
        "\"q\" 'q' & | > < ^ ! ; $(id) `id` %PATH% !PATH! \\ \\\\ * ? ~ #",
        "第一行\n第二行\r\n\n  縮排\t結尾\n",
        "👨‍👩‍👧 é 𠮷",
        "--help",
        "-p",
        &long,
    ] {
        // Once through a script and once directly.
        let mut f = Fixture::new("");
        assert_eq!(f.run(prompt, None).await.unwrap().reply.expose(), prompt);
        f.agent = ClaudeAgent::new(Some(FAKE.into()));
        assert_eq!(f.run(prompt, None).await.unwrap().reply.expose(), prompt);
    }
}

#[tokio::test]
async fn failures_are_told_apart() {
    let lost = Fixture::new("no-session").run("x", Some("x")).await;
    assert_eq!(lost, Err(AgentError::SessionNotFound));
    let signed_out = Fixture::new("signed-out").run("x", None).await;
    assert_eq!(signed_out, Err(AgentError::NotSignedIn));
    let limit = failure(Fixture::new("limit").run("x", None).await);
    assert_eq!(limit, "You've hit your limit");
    let crash = failure(Fixture::new("crash").run("x", None).await);
    assert_eq!(crash, "boom [redacted]");

    let mut missing = Fixture::new("");
    missing.agent = ClaudeAgent::new(Some(missing.dir.path().join("nothing-here")));
    assert_eq!(missing.run("x", None).await, Err(AgentError::NotFound));
}

#[tokio::test]
async fn probing_checks_the_version_and_the_sign_in() {
    let info = Fixture::new("").agent.probe().await.unwrap();
    assert_eq!(info.version, "9.0.0");
    assert!(info.program.is_absolute());
    let signed_out = Fixture::new("signed-out").agent.probe().await;
    assert_eq!(signed_out, Err(AgentError::NotSignedIn));
    let old = Fixture::with(&[("FAKE_VERSION", "2.1.9 (Claude Code)")], "");
    assert!(matches!(
        old.agent.probe().await,
        Err(AgentError::TooOld { found, .. }) if found == "2.1.9"
    ));
    let other = Fixture::with(&[("FAKE_VERSION", "something else")], "");
    assert!(matches!(
        other.agent.probe().await,
        Err(AgentError::Failed(_))
    ));
}

/// Cancels once the grandchild is running, and returns how long stopping took.
async fn stop(f: &Fixture) -> Duration {
    let cancel = CancellationToken::new();
    let stopped = async {
        while f.heartbeats() == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        cancel.cancel();
        Instant::now()
    };
    let (result, since) = tokio::join!(f.run_until("x", None, cancel.clone()), stopped);
    assert_eq!(result, Err(AgentError::Cancelled));
    since.elapsed()
}

#[tokio::test]
async fn stopping_ends_the_whole_process_tree() {
    let f = Fixture::new("hang");
    assert!(stop(&f).await < Duration::from_secs(5));
    f.assert_no_heartbeat().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_cli_that_ignores_the_request_to_stop_is_killed_with_its_children() {
    // An ignored signal stays ignored in everything the script starts.
    let f = Fixture::with(&[("FAKE_MODE", "hang")], "trap '' TERM");
    assert!(stop(&f).await < Duration::from_secs(10));
    f.assert_no_heartbeat().await;
}

#[tokio::test]
async fn an_answer_counts_even_if_the_cli_does_not_exit() {
    let f = Fixture::new("linger");
    assert_eq!(f.run("x", None).await.unwrap().reply.expose(), "done");
}

#[tokio::test]
async fn a_crash_is_noticed_even_if_a_child_keeps_the_output_open() {
    let f = Fixture::new("orphan");
    let started = Instant::now();
    failure(f.run("x", None).await);
    assert!(started.elapsed() < Duration::from_secs(20));
}

/// Uses the installed CLI and its sign-in, so it costs a few short turns:
/// `ANTHROPIC_MODEL=haiku cargo test -p homepigeon-agent-claude -- --ignored`
#[tokio::test]
#[ignore = "needs Claude Code, signed in"]
async fn the_real_cli_works() {
    let mut f = Fixture::new("");
    f.agent = ClaudeAgent::default();
    println!("{:?}", f.agent.probe().await.unwrap());

    let first = f
        .run("Remember the word \"$(echo x) & %PATH%\". Answer OK.", None)
        .await
        .unwrap();
    println!(
        "not connected: {:?}",
        f.host.started.lock().unwrap()[0].1.len()
    );
    let second = f
        .run(
            "Which text did I ask you to remember? Repeat it exactly.",
            Some(first.session.as_str()),
        )
        .await
        .unwrap();
    assert_eq!(second.session, first.session);
    let reply = second.reply.expose();
    assert!(reply.contains("$(echo x) & %PATH%"), "{reply}");

    let unknown = "00000000-0000-4000-8000-000000000000";
    let lost = f.run("hi", Some(unknown)).await;
    assert_eq!(lost, Err(AgentError::SessionNotFound));
}
