//! Messaging channels such as LINE.

use std::{sync::Arc, time::SystemTime};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::{id, sensitive::Sensitive};

id!(
    /// A configured channel, for example one LINE Official Account.
    ChannelId
);
id!(
    /// A person, as identified by the channel.
    SenderId
);
id!(
    /// A conversation, as identified by the channel.
    ChatId
);
id!(
    /// Identifies an event across redeliveries.
    EventId
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKind {
    Direct,
    Group,
}

/// Permission to answer one event for free. Deliberately not `Clone`, and
/// consumed by [`Channel::reply`], so it cannot be spent twice by mistake.
#[derive(Debug, PartialEq, Eq)]
pub struct ReplyHandle(Sensitive<String>);

impl ReplyHandle {
    pub fn new(token: impl Into<String>) -> Self {
        Self(Sensitive::new(token.into()))
    }

    pub fn into_token(self) -> Sensitive<String> {
        self.0
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum InboundBody {
    Text(Sensitive<String>),
    /// Data carried by a button this program sent earlier.
    Action(Sensitive<String>),
    /// Something the channel can carry but this program does not handle.
    Unsupported,
}

#[derive(Debug)]
pub struct Inbound {
    pub event_id: EventId,
    pub channel: ChannelId,
    pub sender: SenderId,
    pub chat: ChatId,
    pub chat_kind: ChatKind,
    pub occurred_at: SystemTime,
    pub reply: Option<ReplyHandle>,
    pub body: InboundBody,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Button {
    pub label: String,
    pub action: Sensitive<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outbound {
    /// A short remark by the broker, shown apart from the text.
    pub note: Option<String>,
    pub text: Sensitive<String>,
    pub buttons: Vec<Button>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SendError {
    #[error("the reply handle is expired or already used")]
    HandleRejected,
    #[error("the message quota is used up")]
    QuotaExceeded,
    /// The channel definitely did not accept the message.
    #[error("the channel rejected the message: {0}")]
    Rejected(String),
    /// The message may or may not have arrived, so a retry can duplicate it.
    #[error("the connection failed before the channel confirmed the message")]
    Uncertain,
}

#[derive(Debug, thiserror::Error)]
#[error("the event could not be stored")]
pub struct NotStored;

/// Receives events from channels.
#[async_trait]
pub trait EventSink: Send + Sync {
    /// Returns `Ok` only once the events are durable. A channel must not
    /// acknowledge an event to its platform before that.
    async fn accept(&self, events: Vec<Inbound>) -> Result<(), NotStored>;
}

#[derive(Debug, thiserror::Error)]
#[error("channel failed: {0}")]
pub struct ChannelError(pub String);

#[async_trait]
pub trait Channel: Send + Sync {
    fn id(&self) -> &ChannelId;

    /// Receives events until `shutdown` is cancelled.
    async fn run(
        &self,
        sink: Arc<dyn EventSink>,
        shutdown: CancellationToken,
    ) -> Result<(), ChannelError>;

    /// Converts an agent's Markdown reply to this channel's plain text and
    /// splits it into parts that each fit one [`Outbound`] with a note and
    /// buttons.
    fn paginate(&self, markdown: &str) -> Vec<String>;

    /// Answers an event. Does not count towards a message quota.
    async fn reply(&self, handle: ReplyHandle, message: &Outbound) -> Result<(), SendError>;

    /// Sends an unprompted message. May count towards a message quota, so
    /// callers must check that the owner turned notifications on.
    async fn push(&self, chat: &ChatId, message: &Outbound) -> Result<(), SendError>;

    /// Shows or extends a "working" indicator. Best effort.
    async fn show_busy(&self, chat: &ChatId) -> Result<(), SendError>;
}
