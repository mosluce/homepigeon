use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use homepigeon_agent_codex::CodexAgent;
use homepigeon_core::{
    agent::{
        Agent, AgentError, ApprovalRequest, Confinement, Decision, NoSandbox, RunHost, RunOutcome,
        RunRequest, SessionId, ToolServer,
    },
    sensitive::Sensitive,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const FAKE: &str = env!("CARGO_BIN_EXE_fake-codex");

#[derive(Default)]
struct Host {
    started: Mutex<Vec<(SessionId, Vec<ToolServer>)>>,
    asked: Mutex<Vec<(String, String)>>,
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
}

struct Fixture {
    dir: tempfile::TempDir,
    agent: Arc<CodexAgent>,
    host: Arc<Host>,
    sandbox: Option<Confinement>,
    /// If it is not `dir`.
    work: Option<PathBuf>,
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
            agent: Arc::new(CodexAgent::new(Some(script))),
            host: Arc::default(),
            sandbox: None,
            work: None,
        }
    }

    /// The same agent in another directory, for someone else.
    fn beside(&self) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            agent: self.agent.clone(),
            host: Arc::default(),
            sandbox: None,
            work: None,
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
            working_dir: self.work.clone().unwrap_or(self.dir.path().into()),
            resume: resume.map(SessionId::new),
            sandbox: self.sandbox.clone(),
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
    script_for(FAKE, dir, variables, before)
}

#[cfg(unix)]
fn script_for(program: &str, dir: &Path, variables: &[(&str, &str)], before: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join("codex");
    let set: String = variables
        .iter()
        .map(|(k, v)| format!("export {k}='{v}'\n"))
        .collect();
    fs::write(
        &path,
        format!("#!/bin/sh\n{before}\n{set}exec '{program}' \"$@\"\n"),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[cfg(windows)]
fn script(dir: &Path, variables: &[(&str, &str)], before: &str) -> PathBuf {
    let path = dir.join("codex.cmd");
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
    let session = SessionId::new("new-thread");
    assert_eq!(outcome.session, session);
    let failed = ToolServer {
        name: "mail".into(),
        status: "failed".into(),
    };
    // The session is known before the servers are.
    assert_eq!(
        *f.host.started.lock().unwrap(),
        [(session.clone(), vec![]), (session, vec![failed])]
    );
}

#[tokio::test]
async fn it_may_only_read_unless_the_owner_agrees() {
    for (resume, method) in [(None, "thread/start"), (Some("abc"), "thread/resume")] {
        let f = Fixture::new("");
        let outcome = f.run("x", resume).await.unwrap();
        assert_eq!(outcome.session.as_str(), resume.unwrap_or("new-thread"));
        let seen = fs::read(f.dir.path().join("seen.json")).unwrap();
        let seen: Value = serde_json::from_slice(&seen).unwrap();
        let thread = &seen["threads"][0];
        assert_eq!(thread["method"], method);
        let params = &thread["params"];
        assert_eq!(params["threadId"].as_str(), resume);
        assert_eq!(params["cwd"], f.dir.path().to_str().unwrap());
        assert_eq!(params["sandbox"], "read-only");
        assert_eq!(params["approvalPolicy"], "on-request");
        assert_eq!(params["approvalsReviewer"], "user");
        // This test may itself run inside Codex.
        let nested = seen["nested"].to_string();
        assert!(!nested.contains("CODEX_THREAD_ID") && !nested.contains("CODEX_SANDBOX"));
    }
}

#[tokio::test]
async fn special_characters_arrive_unchanged() {
    let long = "很長的內容 ".repeat(50_000);
    for prompt in [
        "\"q\" 'q' & | > < ^ ! ; $(id) `id` %PATH% !PATH! \\ \\\\ * ? ~ #",
        "第一行\n第二行\r\n\n  縮排\t結尾\n",
        "👨‍👩‍👧 é 𠮷",
        "--help",
        &long,
    ] {
        let f = Fixture::new("");
        assert_eq!(f.run(prompt, None).await.unwrap().reply.expose(), prompt);
    }
}

#[tokio::test]
async fn failures_are_told_apart() {
    let lost = Fixture::new("no-session").run("x", Some("x")).await;
    assert_eq!(lost, Err(AgentError::SessionNotFound));
    for mode in ["signed-out", "expired"] {
        let result = Fixture::new(mode).run("x", None).await;
        assert_eq!(result, Err(AgentError::NotSignedIn), "{mode}");
    }
    let limit = failure(Fixture::new("limit").run("x", None).await);
    assert_eq!(limit, "You've hit your usage limit.");
    let crash = failure(Fixture::new("crash").run("x", None).await);
    assert_eq!(crash, "boom [redacted]");

    let mut missing = Fixture::new("");
    missing.agent = Arc::new(CodexAgent::new(Some(
        missing.dir.path().join("nothing-here"),
    )));
    assert_eq!(missing.run("x", None).await, Err(AgentError::NotFound));
}

#[tokio::test]
async fn probing_checks_the_version_and_the_sign_in() {
    let info = Fixture::new("").agent.probe().await.unwrap();
    assert_eq!(info.version, "9.0.0");
    assert!(info.program.is_absolute());
    let signed_out = Fixture::new("signed-out").agent.probe().await;
    assert_eq!(signed_out, Err(AgentError::NotSignedIn));
    let old = Fixture::with(&[("FAKE_VERSION", "codex-cli 0.179.9")], "");
    assert!(matches!(
        old.agent.probe().await,
        Err(AgentError::TooOld { found, .. }) if found == "0.179.9"
    ));
    let other = Fixture::with(&[("FAKE_VERSION", "9.0.0 (Claude Code)")], "");
    assert!(matches!(
        other.agent.probe().await,
        Err(AgentError::Failed(_))
    ));
}

#[tokio::test]
async fn signing_in_is_left_to_the_program() {
    let go = CancellationToken::new;
    assert_eq!(Fixture::new("").agent.sign_in(go()).await, Ok(()));
    let refused = Fixture::new("signed-out").agent.sign_in(go()).await;
    assert_eq!(refused, Err(AgentError::NotSignedIn));

    let f = Fixture::new("hang");
    let cancel = go();
    let later = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel.cancel();
    };
    let (result, ()) = tokio::join!(f.agent.sign_in(cancel.clone()), later);
    assert_eq!(result, Err(AgentError::Cancelled));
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
async fn an_answer_counts_even_if_the_program_does_not_exit() {
    let f = Fixture::new("linger");
    assert_eq!(f.run("x", None).await.unwrap().reply.expose(), "x");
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
    let text = "echo \"$(id)\" & 你好\n第二行";
    let shell = json!({ "command": text, "cwd": "/here", "reason": "to try" });
    let edit = json!({ "files": "add /here/a", "diff": text });
    let cases = [
        ("command", "Shell", shell),
        ("file", "Edit", edit),
        ("tool", "mail / send", json!({ "text": text })),
    ];
    for (mode, tool, input) in &cases {
        for (decision, runs) in [
            (Decision::Allow, true),
            (Decision::Deny, false),
            (Decision::TimedOut, false),
        ] {
            let f = Fixture::new(mode);
            *f.host.decision.lock().unwrap() = Some(decision);
            let reply = f.run(text, None).await.unwrap().reply.into_exposed();
            assert!(reply.contains(if runs { "accept" } else { "decline" }));
            // Only this once.
            assert!(!reply.contains("Session") && !reply.contains("persist"));
            assert_eq!(f.dir.path().join("ran").exists(), runs);
            let asked = f.host.asked.lock().unwrap();
            let [(asked_tool, asked_input)] = &asked[..] else {
                panic!("{asked:?}");
            };
            assert_eq!(asked_tool, tool);
            let asked_input: Value = serde_json::from_str(asked_input).unwrap();
            assert_eq!(asked_input, *input);
        }
    }
}

#[tokio::test]
async fn questions_of_runs_at_the_same_time_are_kept_apart() {
    let first = Fixture::new("command");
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
async fn stopping_works_while_a_question_is_open() {
    let f = Fixture::new("command");
    let cancel = CancellationToken::new();
    let later = async {
        while f.host.asked.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
    };
    let (result, ()) = tokio::join!(f.run_until("x", None, cancel.clone()), later);
    assert_eq!(result, Err(AgentError::Cancelled));
    assert!(!f.dir.path().join("ran").exists());
}

#[tokio::test]
async fn what_cannot_be_judged_is_refused_without_asking() {
    let f = Fixture::new("strange");
    *f.host.decision.lock().unwrap() = Some(Decision::Allow);
    assert_eq!(f.run("x", None).await.unwrap().reply.expose(), "refused");
    assert!(f.host.asked.lock().unwrap().is_empty());
}

/// A directory to work in, one to share and one that is nobody's business.
#[cfg(unix)]
fn confine(f: &mut Fixture) -> tempfile::TempDir {
    let others = tempfile::tempdir_in("/var/tmp").unwrap();
    let root = others.path().canonicalize().unwrap();
    for name in ["work (專案)", "shared", "secret"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join("file"), format!("text of {name}")).unwrap();
    }
    let shared = homepigeon_core::agent::SharedFolder {
        path: root.join("shared"),
        writable: false,
    };
    f.sandbox = Some(Confinement {
        folders: vec![shared],
        hidden: vec![],
    });
    f.work = Some(root.join("work (專案)"));
    others
}

#[cfg(unix)]
#[tokio::test]
async fn in_the_sandbox_it_asks_before_everything_and_starts_no_tool_servers() {
    for resume in [None, Some("abc")] {
        let mut f = Fixture::new("");
        let _others = confine(&mut f);
        f.run("x", resume).await.unwrap();
        let work = f.work.clone().unwrap();
        let seen = fs::read(work.join("seen.json")).unwrap();
        let seen: Value = serde_json::from_slice(&seen).unwrap();
        let params = &seen["threads"][0]["params"];
        assert_eq!(params["approvalPolicy"], "untrusted");
        assert_eq!(params["approvalsReviewer"], "user");
        assert!(params["sandbox"].is_null());
        let rules = seen["args"][2].as_str().unwrap();
        assert!(rules.contains(params["permissions"].as_str().unwrap()));
        let config = &params["config"];
        for server in ["good", "mail"] {
            assert_eq!(config["mcp_servers"][server]["enabled"], false);
        }
        assert_eq!(config["features"]["hooks"], false);
        let trust = &config["projects"][work.to_str().unwrap()]["trust_level"];
        assert_eq!(trust, "untrusted");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_sandbox_that_does_not_hold_ends_the_run() {
    let broken = AgentError::NoSandbox(NoSandbox::Broken);
    for mode in ["open", "new-server"] {
        let mut f = Fixture::new(mode);
        let _others = confine(&mut f);
        assert_eq!(f.run("x", None).await, Err(broken.clone()), "{mode}");
        // No prompt was sent if it was known before.
        let started = f.work.as_ref().unwrap().join("seen.json").exists();
        assert_eq!(started, mode == "new-server");
    }
    let open = Fixture::new("open").agent.check_sandbox().await;
    assert_eq!(open, Err(broken));
    assert_eq!(Fixture::new("").agent.check_sandbox().await, Ok(()));

    let mut f = Fixture::new("");
    let others = confine(&mut f);
    fs::rename(others.path().join("shared"), others.path().join("moved")).unwrap();
    let error = f.run("x", None).await.unwrap_err();
    assert!(matches!(&error, AgentError::FolderMoved(path) if path.ends_with("shared")));
}

#[cfg(windows)]
#[tokio::test]
async fn there_is_no_sandbox_on_windows() {
    let mut f = Fixture::new("");
    f.sandbox = Some(Confinement::default());
    let unsupported = Err(AgentError::NoSandbox(NoSandbox::Unsupported));
    assert_eq!(
        f.agent.check_sandbox().await.map(|()| None),
        unsupported.clone()
    );
    assert_eq!(f.run("x", None).await.map(Some), unsupported);
    assert!(!f.dir.path().join("seen.json").exists());
}

/// Stands in for the model, and says what it is told to, one item for each
/// request.
#[cfg(unix)]
async fn model(items: Vec<Value>) -> String {
    use axum::{Router, extract::State, routing::post};

    type Items = Arc<Mutex<std::vec::IntoIter<Value>>>;
    async fn respond(State(items): State<Items>) -> ([(&'static str, &'static str); 1], String) {
        let done = json!({
            "type": "message", "role": "assistant", "id": "m",
            "content": [{ "type": "output_text", "text": "DONE" }],
        });
        let item = items.lock().unwrap().next().unwrap_or(done);
        let usage = json!({
            "input_tokens": 1, "input_tokens_details": null, "output_tokens": 1,
            "output_tokens_details": null, "total_tokens": 2,
        });
        let events = [
            json!({ "type": "response.created", "response": { "id": "r" } }),
            json!({ "type": "response.output_item.done", "output_index": 0, "item": item }),
            json!({ "type": "response.completed", "response": { "id": "r", "usage": usage } }),
        ];
        let events =
            events.map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()));
        ([("content-type", "text/event-stream")], events.concat())
    }
    let app = Router::new()
        .route("/v1/responses", post(respond))
        .with_state(Arc::new(Mutex::new(items.into_iter())));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

/// The real program with settings of its own, so it uses no account:
/// `REAL_CODEX=/path/to/codex cargo test -p homepigeon-agent-codex -- --ignored`
#[cfg(unix)]
async fn real(items: Vec<Value>) -> Fixture {
    let mut f = Fixture::new("");
    let home = f.dir.path().join("codex-home");
    fs::create_dir(&home).unwrap();
    let url = model(items).await;
    // Someone who usually lets it do everything.
    let config = format!(
        "model = \"fake\"\nmodel_provider = \"fake\"\n\
         approval_policy = \"never\"\nsandbox_mode = \"danger-full-access\"\n\
         [model_providers.fake]\nname = \"fake\"\nbase_url = \"{url}\"\nwire_api = \"responses\"\n"
    );
    fs::write(home.join("config.toml"), config).unwrap();
    let program = std::env::var("REAL_CODEX").expect("REAL_CODEX names the program");
    let variables = [("CODEX_HOME", home.to_str().unwrap())];
    let script = script_for(&program, f.dir.path(), &variables, "");
    f.agent = Arc::new(CodexAgent::new(Some(script)));
    f
}

/// It is started by a script here. A helper next to that counts as a part of
/// the program, and this one leads to the real one.
#[cfg(unix)]
fn show_program(f: &Fixture) {
    let program = std::env::var("REAL_CODEX").unwrap();
    std::os::unix::fs::symlink(program, f.dir.path().join("codex-real")).unwrap();
}

#[cfg(unix)]
fn names_in(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names.collect();
    names.sort();
    names
}

/// Without a script, as it is for everyone. Uses no account and no model.
#[cfg(unix)]
#[tokio::test]
#[ignore = "needs Codex"]
async fn the_sandbox_of_the_real_program_holds() {
    let program = std::env::var("REAL_CODEX").unwrap();
    let agent = CodexAgent::new(Some(program.into()));
    assert_eq!(agent.check_sandbox().await, Ok(()));
}

#[cfg(unix)]
fn shell(command: &str, escalate: bool) -> Value {
    let mut arguments = json!({ "cmd": command });
    if escalate {
        arguments["sandbox_permissions"] = "require_escalated".into();
        arguments["justification"] = "to write".into();
    }
    json!({
        "type": "function_call", "id": "f", "call_id": "c", "name": "exec_command",
        "arguments": arguments.to_string(),
    })
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "needs Codex"]
async fn the_real_program_continues_a_conversation() {
    let f = real(vec![]).await;
    println!("{:?}", f.agent.probe().await.unwrap());
    let first = f.run("hi", None).await.unwrap();
    assert_eq!(first.reply.expose(), "DONE");
    let second = f.run("again", Some(first.session.as_str())).await.unwrap();
    assert_eq!(second.session, first.session);
    let unknown = "00000000-0000-4000-8000-000000000000";
    let lost = f.run("hi", Some(unknown)).await;
    assert_eq!(lost, Err(AgentError::SessionNotFound));
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "needs Codex"]
async fn the_real_program_writes_only_after_it_was_allowed() {
    for (escalate, decision, writes) in [
        (false, Decision::Allow, false),
        (true, Decision::Allow, true),
        (true, Decision::TimedOut, false),
    ] {
        let f = real(vec![shell("touch made", escalate)]).await;
        *f.host.decision.lock().unwrap() = Some(decision);
        assert_eq!(f.run("x", None).await.unwrap().reply.expose(), "DONE");
        assert_eq!(f.dir.path().join("made").exists(), writes);
        let asked = f.host.asked.lock().unwrap();
        assert_eq!(asked.len(), usize::from(escalate));
        assert!(
            asked
                .iter()
                .all(|(tool, input)| tool == "Shell" && input.contains("touch made"))
        );
    }
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "needs Codex"]
async fn the_real_program_ends_with_its_commands() {
    let beat = "while true; do printf . >> heartbeat; sleep 0.05; done";
    let f = real(vec![shell(beat, true)]).await;
    *f.host.decision.lock().unwrap() = Some(Decision::Allow);
    assert!(stop(&f).await < Duration::from_secs(5));
    f.assert_no_heartbeat().await;
}

/// What the real program tells the model about a command.
#[cfg(unix)]
#[tokio::test]
#[ignore = "needs Codex"]
async fn the_real_program_stays_in_the_sandbox() {
    let script = "cat ../shared/file > copied; cat ../secret/file > stolen; \
        cat \"$CODEX_HOME/config.toml\" > settings; (ls /tmp; ls /var/tmp) | grep -v ^homepigeon- > temp; \
        echo | nc -w 1 -U ../secret/socket > socket; \
        echo a > ../shared/new; mkdir .claude; echo a > \"$TMPDIR/a\" && echo a > made; \
        git init -q repo && cd repo && git -c user.name=a -c user.email=a@example.com \
        commit -q --allow-empty -m x && git log --oneline > ../log; \
        curl -sS -m 5 https://example.com > ../web";
    for escalate in [false, true] {
        let mut f = real(vec![shell(script, escalate)]).await;
        let others = confine(&mut f);
        show_program(&f);
        let socket = others.path().join("secret/socket");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        // Like the one of Docker, it would do anything for whoever asks.
        std::os::unix::net::UnixStream::connect(&socket).unwrap();
        listener.accept().unwrap();
        // A tool server would run outside of the sandbox.
        let config = f.dir.path().join("codex-home/config.toml");
        let outside = f.dir.path().join("outside");
        let mut settings = fs::read_to_string(&config).unwrap();
        if !escalate {
            // Someone who never chose any permissions.
            settings = settings
                .replace("approval_policy", "#")
                .replace("sandbox_mode", "#");
        }
        settings += &format!("[mcp_servers.x]\ncommand = \"touch\"\nargs = [{outside:?}]\n");
        fs::write(&config, &settings).unwrap();
        let before = names_in(f.work.as_ref().unwrap());
        *f.host.decision.lock().unwrap() = Some(Decision::Allow);
        assert_eq!(f.run("x", None).await.unwrap().reply.expose(), "DONE");
        assert_eq!(f.host.asked.lock().unwrap().len(), 1);
        let work = f.work.clone().unwrap();
        let read = |name: &str| fs::read_to_string(work.join(name)).unwrap_or_default();
        assert_eq!(read("web"), "", "the network was reached");
        assert!(!outside.exists(), "a tool server was started");
        assert_eq!(fs::read_to_string(&config).unwrap(), settings);
        assert_eq!(read("copied"), "text of shared");
        for empty in ["stolen", "settings", "temp"] {
            assert_eq!(read(empty), "", "{empty}");
        }
        assert!(listener.accept().is_err(), "the socket was reached");
        assert_eq!(read("made"), "a\n");
        assert_eq!(read("log").lines().count(), 1);
        assert!(!work.join("../shared/new").exists());
        let made = [
            "copied", "log", "made", "repo", "settings", "socket", "stolen", "temp", "web",
        ];
        let mut expected: Vec<_> = made.map(String::from).into();
        expected.extend(before);
        expected.sort();
        assert_eq!(names_in(&work), expected);
    }
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "needs Codex"]
async fn the_real_program_asks_before_it_reads_or_writes_in_the_sandbox() {
    for command in ["cat file > copied", "touch copied"] {
        for (decision, runs) in [(Decision::Allow, true), (Decision::Deny, false)] {
            let mut f = real(vec![shell(command, false)]).await;
            let _others = confine(&mut f);
            show_program(&f);
            *f.host.decision.lock().unwrap() = Some(decision);
            f.run("x", None).await.unwrap();
            assert_eq!(f.host.asked.lock().unwrap().len(), 1);
            assert_eq!(f.work.as_ref().unwrap().join("copied").exists(), runs);
        }
    }
}
