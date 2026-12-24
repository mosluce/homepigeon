//! LINE Messaging API adapter.

pub mod client;
mod format;
pub mod link;
mod message;
pub mod rich_menu;
mod webhook;

use std::sync::Arc;

use async_trait::async_trait;
use homepigeon_core::{
    channel::{
        Channel, ChannelError, ChannelId, ChatId, EventSink, Outbound, ReplyHandle, SendError,
    },
    sensitive::Sensitive,
};
use tokio_util::sync::CancellationToken;

use crate::client::Client;
pub use crate::webhook::{Webhooks, webhook_path};

/// One official account.
pub struct LineChannel {
    id: ChannelId,
    channel_secret: Sensitive<String>,
    client: Client,
    webhooks: Arc<Webhooks>,
}

impl LineChannel {
    /// Receives through `webhooks`, which someone else has to serve.
    pub fn new(
        id: ChannelId,
        channel_secret: Sensitive<String>,
        client: Client,
        webhooks: Arc<Webhooks>,
    ) -> Self {
        Self {
            id,
            channel_secret,
            client,
            webhooks,
        }
    }
}

#[async_trait]
impl Channel for LineChannel {
    fn id(&self) -> &ChannelId {
        &self.id
    }

    async fn run(
        &self,
        sink: Arc<dyn EventSink>,
        shutdown: CancellationToken,
    ) -> Result<(), ChannelError> {
        let (id, secret) = (self.id.clone(), self.channel_secret.clone());
        let _open = self.webhooks.open(id, secret, sink)?;
        shutdown.cancelled().await;
        Ok(())
    }

    fn paginate(&self, markdown: &str) -> Vec<String> {
        format::paginate(markdown)
    }

    async fn reply(&self, handle: ReplyHandle, message: &Outbound) -> Result<(), SendError> {
        self.client
            .reply(&handle.into_token(), message::render(message)?)
            .await
    }

    async fn push(&self, chat: &ChatId, message: &Outbound) -> Result<(), SendError> {
        self.client
            .push(chat.as_str(), message::render(message)?)
            .await
    }

    async fn show_busy(&self, chat: &ChatId) -> Result<(), SendError> {
        self.client.show_loading(chat.as_str()).await
    }
}
