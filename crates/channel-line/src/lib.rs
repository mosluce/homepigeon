//! LINE Messaging API adapter.

pub mod client;
mod format;
pub mod link;
mod message;
pub mod rich_menu;
mod webhook;

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use homepigeon_core::{
    channel::{
        Channel, ChannelError, ChannelId, ChatId, EventSink, Outbound, ReplyHandle, SendError,
    },
    sensitive::Sensitive,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::client::Client;

/// Path of the webhook below the public URL.
pub const WEBHOOK_PATH: &str = "/line/webhook";

pub struct LineChannel {
    id: ChannelId,
    channel_secret: Sensitive<String>,
    client: Client,
    listener: Mutex<Option<TcpListener>>,
}

impl LineChannel {
    /// `listener` is what the tunnel exposes. It serves the webhook and a
    /// health check, and nothing else.
    pub fn new(
        id: ChannelId,
        channel_secret: Sensitive<String>,
        client: Client,
        listener: TcpListener,
    ) -> Self {
        Self {
            id,
            channel_secret,
            client,
            listener: Mutex::new(Some(listener)),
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
        let listener = self
            .listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .ok_or_else(|| ChannelError("it was already started".into()))?;
        let router = webhook::router(self.id.clone(), self.channel_secret.clone(), sink);
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
            .map_err(|error| ChannelError(error.to_string()))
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
