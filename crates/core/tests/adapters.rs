//! Drives the fakes through the traits, as trait objects, the way the broker will.

use std::{
    sync::{Arc, Mutex},
    time::SystemTime,
};

use async_trait::async_trait;
use homepigeon_core::{
    agent::{
        Agent, AgentError, ApprovalId, ApprovalRequest, Decision, RunHost, RunRequest, SessionId,
        ToolServer,
    },
    channel::{
        Channel, ChannelId, ChatId, ChatKind, EventId, EventSink, Inbound, InboundBody, NotStored,
        Outbound, ReplyHandle, SendError, SenderId,
    },
    sensitive::Sensitive,
    testing::{FakeAgent, FakeChannel, FakeTunnel, Sent},
    tunnel::{Tunnel, TunnelStatus},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

struct Host {
    decision: Decision,
    sessions: Mutex<Vec<SessionId>>,
}

#[async_trait]
impl RunHost for Host {
    async fn session_started(&self, session: &SessionId, _missing: &[ToolServer]) {
        self.sessions.lock().unwrap().push(session.clone());
    }

    async fn decide(&self, _request: ApprovalRequest) -> Decision {
        self.decision
    }
}

fn host(decision: Decision) -> Arc<Host> {
    Arc::new(Host {
        decision,
        sessions: Mutex::default(),
    })
}

fn request(resume: Option<SessionId>) -> RunRequest {
    RunRequest {
        prompt: Sensitive::new("hello".into()),
        working_dir: ".".into(),
        resume,
        sandbox: None,
    }
}

fn message(text: &str) -> Outbound {
    Outbound {
        note: None,
        text: Sensitive::new(text.into()),
        buttons: vec![],
    }
}

#[derive(Default)]
struct Sink {
    fail: bool,
    events: Mutex<Vec<Inbound>>,
}

#[async_trait]
impl EventSink for Sink {
    async fn accept(&self, events: Vec<Inbound>) -> Result<(), NotStored> {
        if self.fail {
            return Err(NotStored);
        }
        self.events.lock().unwrap().extend(events);
        Ok(())
    }
}

fn event() -> Inbound {
    Inbound {
        event_id: EventId::new("e1"),
        channel: ChannelId::new("line"),
        sender: SenderId::new("u1"),
        chat: ChatId::new("u1"),
        chat_kind: ChatKind::Direct,
        occurred_at: SystemTime::now(),
        reply: Some(ReplyHandle::new("token-1")),
        body: InboundBody::Text(Sensitive::new("hi".into())),
    }
}

#[tokio::test]
async fn a_channel_hands_events_to_the_sink_and_replies() {
    let fake = Arc::new(FakeChannel::new("line"));
    fake.queue(event());
    let channel: Arc<dyn Channel> = fake.clone();
    let sink = Arc::new(Sink::default());
    let shutdown = CancellationToken::new();
    shutdown.cancel();
    channel.run(sink.clone(), shutdown).await.unwrap();

    let received = sink.events.lock().unwrap().pop().unwrap();
    channel
        .reply(received.reply.unwrap(), &message("ok"))
        .await
        .unwrap();
    assert_eq!(
        fake.sent(),
        [Sent::Reply {
            token: "token-1".into(),
            message: message("ok")
        }]
    );
}

#[tokio::test]
async fn a_channel_reports_events_that_were_not_stored() {
    let fake = FakeChannel::new("line");
    fake.queue(event());
    let sink = Arc::new(Sink {
        fail: true,
        ..Sink::default()
    });
    assert!(fake.run(sink, CancellationToken::new()).await.is_err());
}

#[tokio::test]
async fn a_failed_send_is_not_recorded_as_sent() {
    let fake = FakeChannel::new("line");
    fake.fail_next(SendError::HandleRejected);
    let result = fake.reply(ReplyHandle::new("t"), &message("ok")).await;
    assert_eq!(result, Err(SendError::HandleRejected));
    assert!(fake.sent().is_empty());
}

#[tokio::test]
async fn an_agent_continues_the_requested_session() {
    let agent: Arc<dyn Agent> = Arc::new(FakeAgent::default());
    let host = host(Decision::Deny);
    let session = SessionId::new("s1");
    let outcome = agent
        .run(
            request(Some(session.clone())),
            host.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.session, session);
    assert_eq!(*host.sessions.lock().unwrap(), [session]);
}

#[tokio::test]
async fn only_an_explicit_allow_runs_the_action() {
    let agent = FakeAgent {
        approval: Some(ApprovalRequest {
            id: ApprovalId::new("a1"),
            tool: "Bash".into(),
            input: Sensitive::new("{}".into()),
        }),
    };
    for (decision, expected) in [
        (Decision::Allow, "hello (ran)"),
        (Decision::Deny, "hello (refused)"),
        (Decision::TimedOut, "hello (refused)"),
    ] {
        let outcome = agent
            .run(request(None), host(decision), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(outcome.reply.expose(), expected);
    }
}

#[tokio::test]
async fn a_cancelled_run_reports_it() {
    let cancel = CancellationToken::new();
    cancel.cancel();
    let result = FakeAgent::default()
        .run(request(None), host(Decision::Allow), cancel)
        .await;
    assert_eq!(result, Err(AgentError::Cancelled));
}

#[tokio::test]
async fn a_tunnel_reports_its_url_and_then_goes_offline() {
    let tunnel: Arc<dyn Tunnel> = Arc::new(FakeTunnel {
        public_url: "https://example.test".into(),
    });
    let (tx, mut rx) = watch::channel(TunnelStatus::Starting);
    let shutdown = CancellationToken::new();
    let task = tokio::spawn({
        let shutdown = shutdown.clone();
        async move {
            tunnel
                .run("127.0.0.1:1".parse().unwrap(), tx, shutdown)
                .await
        }
    });
    rx.changed().await.unwrap();
    assert_eq!(
        *rx.borrow_and_update(),
        TunnelStatus::Online {
            public_url: "https://example.test".into()
        }
    );
    shutdown.cancel();
    task.await.unwrap().unwrap();
    assert!(matches!(*rx.borrow(), TunnelStatus::Offline { .. }));
}
