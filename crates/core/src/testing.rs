//! In-memory fakes of the adapter traits.

use std::{
    collections::VecDeque,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{
    agent::{
        Agent, AgentError, AgentInfo, ApprovalRequest, RunHost, RunOutcome, RunRequest, SessionId,
    },
    channel::{
        Channel, ChannelError, ChannelId, ChatId, EventSink, Inbound, Outbound, ReplyHandle,
        SendError,
    },
    sensitive::Sensitive,
    tunnel::{Tunnel, TunnelError, TunnelStatus},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sent {
    Reply { token: String, message: Outbound },
    Push { chat: ChatId, message: Outbound },
    Busy { chat: ChatId },
}

/// Delivers queued events once and records everything sent.
pub struct FakeChannel {
    id: ChannelId,
    inbox: Mutex<Vec<Inbound>>,
    sent: Mutex<Vec<Sent>>,
    failures: Mutex<VecDeque<SendError>>,
}

impl FakeChannel {
    pub fn new(id: &str) -> Self {
        Self {
            id: ChannelId::new(id),
            inbox: Mutex::default(),
            sent: Mutex::default(),
            failures: Mutex::default(),
        }
    }

    pub fn queue(&self, event: Inbound) {
        self.inbox.lock().unwrap().push(event);
    }

    /// Makes the next reply or push fail.
    pub fn fail_next(&self, error: SendError) {
        self.failures.lock().unwrap().push_back(error);
    }

    /// How many of them have not happened yet.
    pub fn failures_left(&self) -> usize {
        self.failures.lock().unwrap().len()
    }

    pub fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    fn deliver(&self, sent: Sent) -> Result<(), SendError> {
        if let Some(error) = self.failures.lock().unwrap().pop_front() {
            return Err(error);
        }
        self.sent.lock().unwrap().push(sent);
        Ok(())
    }
}

#[async_trait]
impl Channel for FakeChannel {
    fn id(&self) -> &ChannelId {
        &self.id
    }

    async fn run(
        &self,
        sink: Arc<dyn EventSink>,
        shutdown: CancellationToken,
    ) -> Result<(), ChannelError> {
        let events = std::mem::take(&mut *self.inbox.lock().unwrap());
        sink.accept(events)
            .await
            .map_err(|e| ChannelError(e.to_string()))?;
        shutdown.cancelled().await;
        Ok(())
    }

    /// Form feeds separate the pages.
    fn paginate(&self, markdown: &str) -> Vec<String> {
        markdown.split('\u{c}').map(str::to_string).collect()
    }

    async fn reply(&self, handle: ReplyHandle, message: &Outbound) -> Result<(), SendError> {
        self.deliver(Sent::Reply {
            token: handle.into_token().into_exposed(),
            message: message.clone(),
        })
    }

    async fn push(&self, chat: &ChatId, message: &Outbound) -> Result<(), SendError> {
        self.deliver(Sent::Push {
            chat: chat.clone(),
            message: message.clone(),
        })
    }

    async fn show_busy(&self, chat: &ChatId) -> Result<(), SendError> {
        self.sent
            .lock()
            .unwrap()
            .push(Sent::Busy { chat: chat.clone() });
        Ok(())
    }
}

/// Echoes the prompt, after asking for approval if one was configured.
#[derive(Default)]
pub struct FakeAgent {
    pub approval: Option<ApprovalRequest>,
}

#[async_trait]
impl Agent for FakeAgent {
    async fn probe(&self) -> Result<AgentInfo, AgentError> {
        Ok(AgentInfo {
            program: PathBuf::from("fake-agent"),
            version: "0.0.0".into(),
        })
    }

    async fn run(
        &self,
        request: RunRequest,
        host: Arc<dyn RunHost>,
        cancel: CancellationToken,
    ) -> Result<RunOutcome, AgentError> {
        let session = request
            .resume
            .unwrap_or_else(|| SessionId::new("fake-session"));
        host.session_started(&session, &[]).await;
        let mut reply = request.prompt.into_exposed();
        if let Some(approval) = self.approval.clone() {
            let decision = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(AgentError::Cancelled),
                decision = host.decide(approval) => decision,
            };
            reply.push_str(if decision.is_allowed() {
                " (ran)"
            } else {
                " (refused)"
            });
        }
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        Ok(RunOutcome {
            session,
            reply: Sensitive::new(reply),
        })
    }
}

/// Reports a fixed URL until shut down.
pub struct FakeTunnel {
    pub public_url: String,
}

#[async_trait]
impl Tunnel for FakeTunnel {
    async fn run(
        &self,
        _target: SocketAddr,
        status: watch::Sender<TunnelStatus>,
        shutdown: CancellationToken,
    ) -> Result<(), TunnelError> {
        status.send_replace(TunnelStatus::Online {
            public_url: self.public_url.clone(),
        });
        shutdown.cancelled().await;
        status.send_replace(TunnelStatus::Offline {
            reason: "stopped".into(),
        });
        Ok(())
    }
}
