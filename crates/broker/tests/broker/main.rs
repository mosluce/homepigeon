mod approval;
mod delivery;
mod side_by_side;

use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use async_trait::async_trait;
use homepigeon_broker::{Broker, Limits};
use homepigeon_core::{
    agent::{
        Agent, AgentError, AgentInfo, ApprovalId, ApprovalRequest, Confinement, Decision,
        NoSandbox, Platforms, RunHost, RunOutcome, RunRequest, SessionId,
    },
    channel::{
        ChannelId, ChatId, ChatKind, EventId, EventSink, Inbound, InboundBody, ReplyHandle,
        SenderId,
    },
    sensitive::Sensitive,
    testing::FakeChannel,
};
use homepigeon_store::{
    Choice, Gatekeeper, LineAccount, Linked, Saved, Scope, SharedFolder, Store,
};
use tokio::{sync::Notify, task::JoinHandle};
use tokio_util::sync::CancellationToken;

/// Echoes, unless the prompt asks for something else.
#[derive(Default)]
struct ScriptedAgent {
    /// Prompt, resumed session and directory of every run.
    seen: Mutex<Vec<(String, Option<String>, String)>>,
    /// The sandbox of the last run.
    sandbox: Mutex<Option<Confinement>>,
    ended: Mutex<VecDeque<String>>,
    release: Notify,
    decisions: Mutex<Vec<Decision>>,
}

#[async_trait]
impl Agent for ScriptedAgent {
    async fn probe(&self) -> Result<AgentInfo, AgentError> {
        unreachable!()
    }

    async fn run(
        &self,
        request: RunRequest,
        host: Arc<dyn RunHost>,
        cancel: CancellationToken,
    ) -> Result<RunOutcome, AgentError> {
        *self.sandbox.lock().unwrap() = request.sandbox.clone();
        let prompt = request.prompt.into_exposed();
        let number = {
            let mut seen = self.seen.lock().unwrap();
            let resume = request.resume.as_ref().map(|s| s.as_str().to_string());
            let dir = request.working_dir.to_string_lossy().into_owned();
            seen.push((prompt.clone(), resume, dir));
            seen.len()
        };
        if prompt == "lost" {
            return Err(AgentError::SessionNotFound);
        }
        if prompt == "open" {
            return Err(AgentError::NoSandbox(NoSandbox::NotInstalled));
        }
        if prompt == "moved" {
            return Err(AgentError::FolderMoved("/shared/a".into()));
        }
        let session = request
            .resume
            .unwrap_or_else(|| SessionId::new(format!("session-{number}")));
        host.session_started(&session, &[]).await;
        match prompt.as_str() {
            "hang" => {
                cancel.cancelled().await;
                self.ended.lock().unwrap().push_back(prompt);
                return Err(AgentError::Cancelled);
            }
            "slow" => self.release.notified().await,
            // Finishes in spite of being cancelled.
            "stubborn" => cancel.cancelled().await,
            "panic" => panic!("on purpose"),
            // Asks only when it is told to.
            _ if prompt.starts_with("late ") => {
                self.release.notified().await;
                let what = prompt.replace("late ", "");
                let request = ApprovalRequest {
                    id: ApprovalId::new(format!("{number}-{what}")),
                    tool: "Bash".into(),
                    input: Sensitive::new(format!(r#"{{"command":"{what}"}}"#)),
                };
                host.decide(request).await;
            }
            // Asks for one thing after the other until it is stopped.
            "busy" => {
                for n in 0.. {
                    let request = ApprovalRequest {
                        id: ApprovalId::new(format!("{number}-{n}")),
                        tool: "Bash".into(),
                        input: Sensitive::new("{}".into()),
                    };
                    tokio::select! {
                        _ = host.decide(request) => {}
                        () = cancel.cancelled() => return Err(AgentError::Cancelled),
                    }
                }
            }
            _ if prompt.starts_with("question ") => {
                let request = ApprovalRequest {
                    id: ApprovalId::new(format!("{number}-question")),
                    tool: "Question".into(),
                    input: Sensitive::new("{}".into()),
                };
                host.consult(request).await;
            }
            // Asks for as many things at once as there are words after it.
            _ if prompt.starts_with("ask ") => {
                let ask = |what: &str| {
                    host.decide(ApprovalRequest {
                        id: ApprovalId::new(format!("{number}-{what}")),
                        tool: "Bash".into(),
                        input: Sensitive::new(format!(r#"{{"command":"{what}"}}"#)),
                    })
                };
                let mut words = prompt.split(' ').skip(1);
                let first = ask(words.next().unwrap());
                let decisions = match words.next() {
                    Some(second) => {
                        let later = async {
                            // Lets the first one be stored first.
                            tokio::time::sleep(Duration::from_millis(500)).await;
                            ask(second).await
                        };
                        let (first, second) = tokio::join!(first, later);
                        vec![first, second]
                    }
                    None => vec![first.await],
                };
                self.decisions.lock().unwrap().extend(&decisions);
                if cancel.is_cancelled() {
                    return Err(AgentError::Cancelled);
                }
                return Ok(RunOutcome {
                    session,
                    reply: Sensitive::new(format!("{decisions:?}")),
                });
            }
            "limit" => {
                let reason = "usage limit reached".to_string();
                return Err(AgentError::Failed(Sensitive::new(reason)));
            }
            _ => {}
        }
        Ok(RunOutcome {
            session,
            reply: Sensitive::new(format!("echo {prompt}")),
        })
    }
}

/// One agent for each kind that the tests use.
struct Programs {
    main: Arc<ScriptedAgent>,
    other: Arc<ScriptedAgent>,
}

impl Platforms for Programs {
    fn get(&self, kind: &str) -> Option<Arc<dyn Agent>> {
        match kind {
            "main" => Some(self.main.clone()),
            "other" => Some(self.other.clone()),
            _ => None,
        }
    }
}

/// One official account with its broker.
struct Fixture {
    id: ChannelId,
    dir: Arc<tempfile::TempDir>,
    work: Arc<tempfile::TempDir>,
    store: Arc<Store>,
    gatekeeper: Gatekeeper,
    agent: Arc<ScriptedAgent>,
    /// Does not answer before it is chosen.
    other: Arc<ScriptedAgent>,
    channel: Arc<FakeChannel>,
    limits: Limits,
    broker: Option<Arc<Broker>>,
    running: Option<(CancellationToken, JoinHandle<()>)>,
    events: Mutex<u32>,
}

impl Fixture {
    async fn new() -> Self {
        Self::with(Limits::default()).await
    }

    async fn with(limits: Limits) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let work = tempfile::tempdir().unwrap();
        let agents = [Arc::default(), Arc::default()];
        Self::build("line", "甲", limits, dir.into(), work.into(), store, agents).await
    }

    /// Another account on the same computer, with an agent of its own.
    async fn beside(&self, id: &str, agent: &str) -> Self {
        let (dir, work) = (self.dir.clone(), self.work.clone());
        let agents = [self.agent.clone(), self.other.clone()];
        let store = self.store.clone();
        Self::build(id, agent, self.limits, dir, work, store, agents).await
    }

    async fn build(
        id: &str,
        agent_name: &str,
        limits: Limits,
        dir: Arc<tempfile::TempDir>,
        work: Arc<tempfile::TempDir>,
        store: Arc<Store>,
        [agent, other]: [Arc<ScriptedAgent>; 2],
    ) -> Self {
        let channel = ChannelId::new(id);
        let mut f = Self {
            gatekeeper: Gatekeeper::new(store.clone(), channel.clone(), "paired").unwrap(),
            id: channel,
            dir,
            store,
            agent,
            other,
            channel: Arc::new(FakeChannel::new(id)),
            limits,
            broker: None,
            running: None,
            events: Mutex::default(),
            work,
        };
        let answers = f.add(agent_name, "main");
        let account = LineAccount {
            channel: f.id.clone(),
            ..LineAccount::new(id.into(), id.into(), id.into())
        };
        let linked = f.store.add_line_account(&account, answers).unwrap();
        assert_eq!(linked, Linked::Done);
        f.start();
        f.pair("me").await;
        f
    }

    fn work_in(&self, dir: &Path) {
        let saved = self.store.change_agent(1, "甲", dir).unwrap();
        assert_eq!(saved, Saved::Done(1));
    }

    fn add(&self, name: &str, kind: &str) -> i64 {
        let dir = self.work.path();
        match self.store.add_agent(name, kind, dir, false).unwrap() {
            Saved::Done(id) => id,
            other => panic!("{other:?}"),
        }
    }

    fn agent_id(&self) -> i64 {
        self.store.channel_agent(&self.id).unwrap().unwrap().id
    }

    fn is_yolo(&self) -> bool {
        let agent = self.store.channel_agent(&self.id).unwrap();
        agent.unwrap().yolo
    }

    /// For the agent that answers here.
    async fn yolo(&self, on: bool) {
        let agent = self.agent_id();
        assert!(self.store.set_yolo(agent, on).unwrap());
        let broker = self.broker.as_ref().unwrap();
        broker.yolo_changed(agent, on).await.unwrap();
    }

    async fn choose(&self, agent: i64) -> Choice {
        let broker = self.broker.as_ref().unwrap();
        broker.choose_agent(agent, true).await.unwrap()
    }

    fn start(&mut self) {
        let shutdown = CancellationToken::new();
        let broker = Arc::new(Broker::new(
            self.store.clone(),
            self.gatekeeper.clone(),
            Arc::new(Programs {
                main: self.agent.clone(),
                other: self.other.clone(),
            }),
            self.channel.clone(),
            self.limits,
        ));
        self.broker = Some(broker.clone());
        let token = shutdown.clone();
        let task = tokio::spawn(async move { broker.run(token).await.unwrap() });
        self.running = Some((shutdown, task));
    }

    async fn shut_down(&mut self) {
        let (shutdown, task) = self.running.take().unwrap();
        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the broker did not stop")
            .unwrap();
    }

    async fn pair(&self, user: &str) {
        let code = self.gatekeeper.start_pairing(true).unwrap();
        let paired = || {
            self.messages()
                .iter()
                .filter(|m| m.text.expose() == "paired")
                .count()
        };
        let before = paired();
        self.say_as(user, code.expose()).await;
        let since = Instant::now();
        while paired() == before {
            assert!(since.elapsed() < Duration::from_secs(5), "not paired");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        self.sql()
            .execute(
                "DELETE FROM outbox WHERE body = 'paired' AND channel_id = ?1",
                [self.id.as_str()],
            )
            .unwrap();
    }

    async fn say(&self, text: &str) {
        self.say_as("me", text).await;
    }

    async fn say_as(&self, user: &str, text: &str) {
        self.send(user, InboundBody::Text(Sensitive::new(text.into())))
            .await;
    }

    async fn send(&self, user: &str, body: InboundBody) {
        let number = {
            let mut events = self.events.lock().unwrap();
            *events += 1;
            *events
        };
        let event = Inbound {
            event_id: EventId::new(number.to_string()),
            channel: self.id.clone(),
            sender: SenderId::new(user),
            chat: ChatId::new(user),
            chat_kind: ChatKind::Direct,
            occurred_at: SystemTime::now(),
            reply: Some(ReplyHandle::new(format!("token {number}"))),
            body,
        };
        self.gatekeeper.accept(vec![event]).await.unwrap();
    }

    fn sql(&self) -> rusqlite::Connection {
        let connection = rusqlite::Connection::open(self.dir.path().join("homepigeon.db")).unwrap();
        connection.busy_timeout(Duration::from_secs(5)).unwrap();
        connection
    }

    fn outbox(&self) -> Vec<String> {
        let connection = self.sql();
        let mut query = connection
            .prepare("SELECT body FROM outbox WHERE channel_id = ?1 ORDER BY id")
            .unwrap();
        let rows = query
            .query_map([self.id.as_str()], |row| row.get(0))
            .unwrap();
        rows.map(Result::unwrap).collect()
    }

    /// Waits for exactly these answers, each given by how it starts, and
    /// takes them away.
    async fn expect(&self, starts: &[&str]) -> Vec<String> {
        let since = Instant::now();
        loop {
            let found = self.outbox();
            if found.len() >= starts.len() {
                let same = found.iter().zip(starts).all(|(f, s)| f.starts_with(s));
                assert!(found.len() == starts.len() && same, "{found:?}");
                self.sql()
                    .execute(
                        "DELETE FROM outbox WHERE channel_id = ?1",
                        [self.id.as_str()],
                    )
                    .unwrap();
                return found;
            }
            assert!(since.elapsed() < Duration::from_secs(5), "only {found:?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Waits until this many runs were given to the agent.
    async fn runs(&self, number: usize) {
        let since = Instant::now();
        while self.agent.seen.lock().unwrap().len() < number {
            assert!(since.elapsed() < Duration::from_secs(5), "too few runs");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn sessions_seen(&self) -> Vec<Option<String>> {
        let seen = self.agent.seen.lock().unwrap();
        seen.iter().map(|run| run.1.clone()).collect()
    }

    fn states(&self) -> Vec<String> {
        let connection = self.sql();
        let mut query = connection
            .prepare("SELECT state FROM runs WHERE channel_id = ?1 ORDER BY id")
            .unwrap();
        let rows = query
            .query_map([self.id.as_str()], |row| row.get(0))
            .unwrap();
        rows.map(Result::unwrap).collect()
    }
}

#[tokio::test]
async fn a_chat_continues_one_conversation_until_new() {
    let mut f = Fixture::new().await;
    f.say("a").await;
    f.expect(&["echo a"]).await;
    f.say("b").await;
    f.expect(&["echo b"]).await;
    f.shut_down().await;
    f.start();
    f.say("c").await;
    f.expect(&["echo c"]).await;
    f.say(" /new ").await;
    f.expect(&["已開始新的對話"]).await;
    f.say("d").await;
    f.expect(&["echo d"]).await;
    let first = Some("session-1".to_string());
    assert_eq!(f.sessions_seen(), [None, first.clone(), first, None]);
}

#[tokio::test]
async fn new_waits_for_earlier_messages() {
    let f = Fixture::new().await;
    f.say("hang").await;
    f.runs(1).await;
    f.say("a").await;
    f.say("/new").await;
    f.say("b").await;
    f.expect(&["已排隊", "已排隊", "已排隊"]).await;
    f.say("/stop").await;
    f.expect(&["已停止", "echo a", "已開始", "echo b"]).await;
    let first = Some("session-1".to_string());
    assert_eq!(f.sessions_seen(), [None, first, None]);
}

#[tokio::test]
async fn stop_and_status_do_not_wait() {
    let f = Fixture::new().await;
    f.say("/stop").await;
    f.expect(&["目前沒有執行中"]).await;
    f.say("/status").await;
    f.expect(&["目前沒有執行中的工作\n排隊中：0 則\n等待核准：否\nAgent：甲"])
        .await;
    f.say("hang").await;
    f.runs(1).await;
    f.say("next").await;
    f.say("/status").await;
    let answers = f.expect(&["已排隊", "執行中，已經過 0 秒"]).await;
    assert!(answers[1].contains("排隊中：1 則"));
    f.say("/stop").await;
    f.expect(&["已停止", "echo next"]).await;
    assert_eq!(f.states(), ["stopped", "succeeded"]);
}

#[tokio::test]
async fn a_full_queue_refuses_messages() {
    let f = Fixture::with(Limits {
        queue: 1,
        ..Limits::default()
    })
    .await;
    f.say("hang").await;
    f.runs(1).await;
    f.say("fits").await;
    f.say("too many").await;
    f.expect(&["已排隊", "排隊的訊息太多"]).await;
    f.say("/stop").await;
    f.expect(&["已停止", "echo fits"]).await;
}

#[tokio::test]
async fn the_agent_never_runs_without_a_usable_directory() {
    let f = Fixture::new().await;
    f.sql().execute("DELETE FROM channel_agents", []).unwrap();
    f.say("a").await;
    f.expect(&["尚未完成 agent 的設定"]).await;
    let sql = "INSERT INTO channel_agents (channel_id, agent_id) VALUES ('line', 1)";
    f.sql().execute(sql, []).unwrap();
    f.work_in(&f.work.path().join("gone"));
    f.say("b").await;
    f.expect(&["找不到選定的工作目錄"]).await;
    assert_eq!(f.sessions_seen().len(), 0);
}

#[tokio::test]
async fn another_directory_means_a_new_conversation() {
    let f = Fixture::new().await;
    f.say("a").await;
    f.expect(&["echo a"]).await;
    let other = tempfile::tempdir().unwrap();
    f.work_in(other.path());
    f.say("b").await;
    let answers = f.expect(&["（工作目錄已變更"]).await;
    assert!(answers[0].ends_with("echo b"));
    f.say("c").await;
    f.expect(&["echo c"]).await;
    assert_eq!(f.sessions_seen(), [None, None, Some("session-2".into())]);
}

#[tokio::test]
async fn a_failed_run_is_explained_and_the_next_one_works() {
    let f = Fixture::new().await;
    f.say("lost").await;
    f.expect(&["先前的對話已不存在"]).await;
    f.say("limit").await;
    f.expect(&["執行失敗：usage limit reached"]).await;
    f.say("panic").await;
    f.expect(&["執行時發生內部錯誤"]).await;
    f.send("me", InboundBody::Unsupported).await;
    f.expect(&["目前只支援文字"]).await;
    f.say("ok").await;
    f.expect(&["echo ok"]).await;
    assert_eq!(f.states(), ["failed", "failed", "failed", "succeeded"]);
}

#[tokio::test]
async fn the_agent_gets_the_scope_that_its_owner_chose() {
    let f = Fixture::new().await;
    f.say("a").await;
    f.expect(&["echo a"]).await;
    assert_eq!(*f.agent.sandbox.lock().unwrap(), None);

    let folder = SharedFolder {
        path: "/shared/a".into(),
        writable: true,
    };
    let scope = Scope {
        sandbox: true,
        folders: vec![folder.clone()],
    };
    f.store.set_scope(f.agent_id(), &scope, true).unwrap();
    f.say("b").await;
    f.expect(&["（「甲」看得到的範圍已縮小"]).await;
    let sandbox = f.agent.sandbox.lock().unwrap().clone().unwrap();
    assert_eq!(sandbox.folders, [folder]);

    f.say("open").await;
    let said = f.expect(&["沙箱無法使用，沒有執行"]).await;
    assert!(said[0].contains("bubblewrap"));
    f.say("moved").await;
    f.expect(&["資料夾「/shared/a」"]).await;
}

#[tokio::test]
async fn a_run_has_a_time_limit() {
    let f = Fixture::with(Limits {
        run: Duration::from_millis(100),
        ..Limits::default()
    })
    .await;
    f.say("hang").await;
    f.expect(&["執行超過"]).await;
    assert_eq!(f.states(), ["failed"]);
}

#[tokio::test]
async fn shutting_down_stops_the_agent_and_keeps_the_queue() {
    let mut f = Fixture::new().await;
    f.say("hang").await;
    f.runs(1).await;
    f.say("later").await;
    f.expect(&["已排隊"]).await;
    f.shut_down().await;
    assert_eq!(f.agent.ended.lock().unwrap().len(), 1);
    f.expect(&["執行中的工作因 homepigeon 結束而中斷"]).await;
    assert_eq!(f.states(), ["interrupted", "queued"]);
    f.start();
    f.expect(&["echo later"]).await;
}

#[tokio::test]
async fn a_crash_of_the_broker_is_reported_after_the_restart() {
    let mut f = Fixture::new().await;
    f.say("hang").await;
    f.runs(1).await;
    // Dropped without a chance to save anything.
    let (_, task) = f.running.take().unwrap();
    task.abort();
    let _ = task.await;
    assert_eq!(f.states(), ["running"]);
    f.start();
    f.expect(&["執行中的工作因 homepigeon 結束而中斷"]).await;
    f.say("next").await;
    f.expect(&["echo next"]).await;
    assert_eq!(f.sessions_seen().len(), 2);
}

#[tokio::test]
async fn a_former_owners_run_is_stopped_and_its_result_dropped() {
    for prompt in ["hang", "stubborn"] {
        let f = Fixture::new().await;
        f.say(prompt).await;
        f.runs(1).await;
        f.say("queued").await;
        f.expect(&["已排隊"]).await;
        f.pair("you").await;
        // The new owner starts from nothing, in a conversation of their own.
        f.say_as("you", "hi").await;
        f.expect(&["echo hi"]).await;
        assert_eq!(f.sessions_seen(), [None, None]);
        assert_eq!(f.states(), ["stopped", "stopped", "succeeded"]);
    }
}

#[tokio::test]
async fn unpairing_stops_the_run() {
    let f = Fixture::new().await;
    f.say("hang").await;
    f.runs(1).await;
    f.gatekeeper.unpair().unwrap();
    let since = Instant::now();
    while f.agent.ended.lock().unwrap().is_empty() {
        assert!(since.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(f.outbox().len(), 0);
}

#[tokio::test]
async fn another_agent_starts_only_after_the_one_before_has_ended() {
    for (prompt, stopped) in [("hang", 2), ("stubborn", 2), ("ask x", 2), ("", 0)] {
        let f = Fixture::new().await;
        // The same program, so that a mixed-up conversation would show.
        let next = f.add("乙", "main");
        f.say("before").await;
        f.expect(&["echo before"]).await;
        if !prompt.is_empty() {
            f.say(prompt).await;
            f.runs(2).await;
            f.say("queued").await;
            f.expect(&["已排隊"]).await;
        }
        assert_eq!(f.choose(next).await, Choice::Changed(stopped));
        f.say("hi").await;
        let answer = f.expect(&["（現在由「乙」回覆，這是新的對話。"]).await;
        assert!(answer[0].ends_with("\n\necho hi"), "{answer:?}");
        assert_eq!(answer[0].contains("先前的 2 個工作已停止"), stopped == 2);
        f.say("again").await;
        f.expect(&["echo again"]).await;

        let sessions = f.sessions_seen();
        let first = sessions.len() - 2;
        assert_eq!(sessions[first], None);
        assert_eq!(sessions[first + 1], Some(format!("session-{}", first + 1)));
        let seen = f.agent.seen.lock().unwrap();
        assert!(seen.iter().all(|run| run.0 != "queued"));
    }
}

#[tokio::test]
async fn coming_back_to_an_agent_starts_a_new_conversation() {
    let mut f = Fixture::new().await;
    let next = f.add("乙", "other");
    f.say("a").await;
    f.expect(&["echo a"]).await;
    f.choose(next).await;
    f.say("b").await;
    f.expect(&["（現在由「乙」回覆"]).await;
    f.say("/status").await;
    let status = f.expect(&["目前沒有執行中"]).await;
    assert!(status[0].contains("\nAgent：乙\n"));
    // The one that answers now goes on.
    assert_eq!(f.choose(next).await, Choice::Same);
    f.shut_down().await;
    f.start();
    f.say("c").await;
    f.expect(&["echo c"]).await;
    f.choose(1).await;
    f.say("d").await;
    f.expect(&["（現在由「甲」回覆"]).await;
    assert_eq!(f.sessions_seen(), [None, None]);
    let other: Vec<_> = f.other.seen.lock().unwrap().clone();
    assert_eq!(other[0].1, None);
    assert_eq!(other[1].1.as_deref(), Some("session-1"));
}
