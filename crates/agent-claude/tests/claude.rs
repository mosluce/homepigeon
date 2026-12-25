use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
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
    asked: Mutex<Vec<(String, String)>>,
    consulted: AtomicUsize,
    /// `None` never answers.
    decision: Mutex<Option<Decision>>,
}

#[async_trait]
impl RunHost for Host {
    async fn session_started(&self, session: &SessionId, missing: &[ToolServer]) {
        let started = (session.clone(), missing.to_vec());
        self.started.lock().unwrap().push(started);
    }

    async fn decide(&self, request: ApprovalRequest) -> Decision {
        let question = (request.tool, request.input.into_exposed());
        self.asked.lock().unwrap().push(question);
        let decision = *self.decision.lock().unwrap();
        match decision {
            Some(decision) => decision,
            None => std::future::pending().await,
        }
    }

    async fn consult(&self, request: ApprovalRequest) -> Decision {
        self.consulted.fetch_add(1, Ordering::Relaxed);
        self.decide(request).await
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    agent: Arc<ClaudeAgent>,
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
            agent: Arc::new(ClaudeAgent::new(Some(script), FAKE.into())),
            host: Arc::default(),
        }
    }

    /// The same agent in another directory, for someone else.
    fn beside(&self) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            agent: self.agent.clone(),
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
        f.agent = Arc::new(ClaudeAgent::new(Some(FAKE.into()), FAKE.into()));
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
    missing.agent = Arc::new(ClaudeAgent::new(
        Some(missing.dir.path().join("nothing-here")),
        FAKE.into(),
    ));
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

#[tokio::test]
async fn stopping_one_run_leaves_the_processes_of_another() {
    let first = Fixture::new("hang");
    let second = first.beside();
    let cancel = CancellationToken::new();
    let later = async {
        while second.heartbeats() == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        stop(&first).await;
        first.assert_no_heartbeat().await;
        let before = second.heartbeats();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(second.heartbeats() > before, "the other one was stopped");
        cancel.cancel();
    };
    let (result, ()) = tokio::join!(second.run_until("x", None, cancel.clone()), later);
    assert_eq!(result, Err(AgentError::Cancelled));
    second.assert_no_heartbeat().await;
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

#[tokio::test]
async fn an_action_runs_only_after_it_was_allowed() {
    let command = "echo \"$(id)\" & 你好\n第二行";
    for (decision, runs, says) in [
        (Decision::Allow, true, "allow"),
        (Decision::Deny, false, "denied"),
        (Decision::TimedOut, false, "in time"),
    ] {
        let f = Fixture::new("ask");
        *f.host.decision.lock().unwrap() = Some(decision);
        let reply = f.run(command, None).await.unwrap().reply.into_exposed();
        assert!(reply.contains(says), "{reply}");
        let ran = fs::read_to_string(f.dir.path().join("ran")).ok();
        assert_eq!(ran.as_deref(), runs.then_some(command));
        let asked = f.host.asked.lock().unwrap();
        let [(tool, input)] = &asked[..] else {
            panic!("{asked:?}");
        };
        assert_eq!(tool, "Bash");
        let input: Value = serde_json::from_str(input).unwrap();
        assert_eq!(input, serde_json::json!({ "command": command }));
    }
}

#[tokio::test]
async fn questions_of_runs_at_the_same_time_are_kept_apart() {
    let first = Fixture::new("ask");
    let second = first.beside();
    *second.host.decision.lock().unwrap() = Some(Decision::Allow);
    let cancel = CancellationToken::new();
    let later = async {
        while first.host.asked.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // The first one still waits for an answer.
        second.run("two", None).await.unwrap();
        cancel.cancel();
    };
    let (result, ()) = tokio::join!(first.run_until("one", None, cancel.clone()), later);
    assert_eq!(result, Err(AgentError::Cancelled));
    for (f, own, other) in [(&first, "one", "two"), (&second, "two", "one")] {
        let asked = f.host.asked.lock().unwrap();
        let [(_, input)] = &asked[..] else {
            panic!("{asked:?}");
        };
        assert!(input.contains(own) && !input.contains(other), "{input}");
    }
    assert!(second.dir.path().join("ran").exists());
    assert!(!first.dir.path().join("ran").exists());
}

#[tokio::test]
async fn a_question_is_no_request_for_permission() {
    for (mode, consulted) in [("ask", 0), ("question", 1)] {
        let f = Fixture::new(mode);
        *f.host.decision.lock().unwrap() = Some(Decision::Deny);
        f.run("x", None).await.unwrap();
        assert_eq!(f.host.asked.lock().unwrap().len(), 1);
        assert_eq!(f.host.consulted.load(Ordering::Relaxed), consulted);
    }
}

/// An agent can read everything its tool server was given.
#[tokio::test]
async fn the_runs_token_can_only_ask() {
    let f = Fixture::new("ask");
    let cancel = CancellationToken::new();
    let attack = async {
        let read = || fs::read(f.dir.path().join("env.json")).ok();
        let env = loop {
            if let Some(env) = read().filter(|_| !f.host.asked.lock().unwrap().is_empty()) {
                break serde_json::from_slice::<Value>(&env).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let address = env["HOMEPIGEON_APPROVAL_ADDRESS"]
            .as_str()
            .unwrap()
            .to_string();
        let token = env["HOMEPIGEON_APPROVAL_TOKEN"].as_str().unwrap();
        assert!(address.starts_with("127.0.0.1:"));
        let send = |message: String| {
            let address = address.clone();
            tokio::task::spawn_blocking(move || {
                let mut stream = std::net::TcpStream::connect(address).unwrap();
                let limit = Some(Duration::from_millis(500));
                stream.set_read_timeout(limit).unwrap();
                writeln!(stream, "{message}").unwrap();
                let mut answer = String::new();
                let _ = stream.read_to_string(&mut answer);
                answer
            })
        };
        for message in [
            format!(r#"{{"token":"{token}","decision":"allowed"}}"#),
            format!(r#"{{"token":"{token}","allow":true,"id":"1"}}"#),
            r#"{"token":"guess","tool":"Bash","input":{}}"#.to_string(),
            r#""allowed""#.to_string(),
            "POST / HTTP/1.1".to_string(),
        ] {
            assert_eq!(send(message).await.unwrap(), "");
        }
        assert_eq!(f.host.asked.lock().unwrap().len(), 1);
        // Asking works, and is just one more question to the owner.
        let ask = format!(r#"{{"token":"{token}","tool":"Fake","input":{{}}}}"#);
        assert_eq!(send(ask).await.unwrap(), "");
        assert_eq!(f.host.asked.lock().unwrap().len(), 2);
        assert!(!f.dir.path().join("ran").exists());
        cancel.cancel();
        address
    };
    let (result, address) = tokio::join!(f.run_until("x", None, cancel.clone()), attack);
    assert_eq!(result, Err(AgentError::Cancelled));
    assert!(!f.dir.path().join("ran").exists());
    // Nobody listens after the run.
    let since = Instant::now();
    while std::net::TcpStream::connect(&address).is_ok() {
        assert!(since.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Uses the installed CLI and its sign-in, so it costs a few short turns:
/// `ANTHROPIC_MODEL=haiku cargo test -p homepigeon-agent-claude -- --ignored`
#[tokio::test]
#[ignore = "needs Claude Code, signed in"]
async fn the_real_cli_works() {
    let mut f = Fixture::new("");
    f.agent = Arc::new(ClaudeAgent::new(None, FAKE.into()));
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

#[tokio::test]
#[ignore = "needs Claude Code, signed in"]
async fn the_real_cli_asks_for_permission() {
    let prompt = "Run exactly this shell command once with the Bash tool, then stop, \
                  even if it is refused: touch made-by-claude";
    for (decision, runs) in [(Decision::Allow, true), (Decision::TimedOut, false)] {
        let mut f = Fixture::new("");
        f.agent = Arc::new(ClaudeAgent::new(None, FAKE.into()));
        *f.host.decision.lock().unwrap() = Some(decision);
        let reply = f.run(prompt, None).await.unwrap().reply.into_exposed();
        println!("{decision:?}: {reply}\n{:?}", f.host.asked.lock().unwrap());
        assert!(!f.host.asked.lock().unwrap().is_empty());
        assert_eq!(f.dir.path().join("made-by-claude").exists(), runs);
    }
}
