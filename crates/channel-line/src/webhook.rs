//! Receives webhooks: verify, store, and only then acknowledge.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, UNIX_EPOCH},
};

use axum::{
    Router,
    body::{HttpBody, to_bytes},
    extract::{Request, State},
    http::{Method, StatusCode},
    routing::get,
};
use base64::{Engine, prelude::BASE64_STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use homepigeon_core::{
    channel::{
        ChannelError, ChannelId, ChatId, ChatKind, EventId, EventSink, Inbound, InboundBody,
        ReplyHandle, SenderId,
    },
    sensitive::Sensitive,
};
use homepigeon_store::LEGACY_ACCOUNT;
use serde::Deserialize;
use sha2::Sha256;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

const MAX_BODY: usize = 1024 * 1024;

/// Where LINE sends the messages of an account, below the public URL.
pub fn webhook_path(account: &ChannelId) -> String {
    match account.as_str() {
        // Set at LINE before there were several.
        LEGACY_ACCOUNT => "/line/webhook".into(),
        id => format!("/line/{id}/webhook"),
    }
}

struct Webhook {
    channel: ChannelId,
    channel_secret: Sensitive<String>,
    sink: Arc<dyn EventSink>,
}

/// What the tunnel exposes: the webhooks of all accounts that are running, and
/// a health check. Accounts can come and go while it is served.
#[derive(Default)]
pub struct Webhooks {
    /// By path.
    accounts: Mutex<HashMap<String, Arc<Webhook>>>,
}

impl Webhooks {
    pub async fn serve(
        self: &Arc<Self>,
        listener: TcpListener,
        shutdown: CancellationToken,
    ) -> std::io::Result<()> {
        let instance = uuid::Uuid::new_v4().to_string();
        let router = Router::new()
            // Tells whether a public URL leads to this very process.
            .route("/healthz", get(async move || instance))
            .fallback(receive)
            .with_state(self.clone());
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
    }

    /// Passes the events of an account on until the result is dropped.
    pub(crate) fn open(
        self: &Arc<Self>,
        channel: ChannelId,
        channel_secret: Sensitive<String>,
        sink: Arc<dyn EventSink>,
    ) -> Result<Open, ChannelError> {
        let path = webhook_path(&channel);
        let mut accounts = self.accounts();
        if accounts.contains_key(&path) {
            return Err(ChannelError("it was already started".into()));
        }
        let webhook = Webhook {
            channel,
            channel_secret,
            sink,
        };
        accounts.insert(path.clone(), Arc::new(webhook));
        Ok(Open {
            webhooks: self.clone(),
            path,
        })
    }

    fn accounts(&self) -> MutexGuard<'_, HashMap<String, Arc<Webhook>>> {
        self.accounts.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) struct Open {
    webhooks: Arc<Webhooks>,
    path: String,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.webhooks.accounts().remove(&self.path);
    }
}

async fn receive(State(webhooks): State<Arc<Webhooks>>, request: Request) -> StatusCode {
    let (head, body) = request.into_parts();
    let webhook = webhooks.accounts().get(head.uri.path()).cloned();
    // Says nothing about which accounts there are.
    let Some(webhook) = webhook.filter(|_| head.method == Method::POST) else {
        return StatusCode::NOT_FOUND;
    };
    // Turn away what cannot be valid before reading its body.
    let Some(signature) = head.headers.get("x-line-signature") else {
        tracing::warn!("webhook refused: no signature");
        return StatusCode::UNAUTHORIZED;
    };
    if body.size_hint().lower() > MAX_BODY as u64 {
        return StatusCode::PAYLOAD_TOO_LARGE;
    }
    // Also stops a body that does not announce its size.
    let Ok(body) = to_bytes(body, MAX_BODY).await else {
        return StatusCode::PAYLOAD_TOO_LARGE;
    };
    if !is_authentic(webhook.channel_secret.expose(), &body, signature.as_bytes()) {
        tracing::warn!("webhook refused: wrong signature");
        return StatusCode::UNAUTHORIZED;
    }
    let Ok(payload) = serde_json::from_slice::<Payload>(&body) else {
        tracing::warn!("webhook refused: unexpected format");
        return StatusCode::BAD_REQUEST;
    };
    let events: Vec<_> = payload
        .events
        .into_iter()
        .filter_map(|event| convert(&webhook.channel, event))
        .collect();
    if events.is_empty() {
        return StatusCode::OK;
    }
    match webhook.sink.accept(events).await {
        Ok(()) => StatusCode::OK,
        // LINE sends it again if redelivery is turned on.
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// Checks the signature over the exact bytes received, in constant time.
fn is_authentic(channel_secret: &str, body: &[u8], signature: &[u8]) -> bool {
    let Ok(signature) = BASE64_STANDARD.decode(signature) else {
        return false;
    };
    let mut mac =
        Hmac::<Sha256>::new_from_slice(channel_secret.as_bytes()).expect("any key length works");
    mac.update(body);
    mac.verify_slice(&signature).is_ok()
}

#[derive(Deserialize)]
struct Payload {
    /// Kept raw so that one unfamiliar event does not block the others.
    events: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    mode: String,
    timestamp: u64,
    source: Source,
    webhook_event_id: String,
    reply_token: Option<String>,
    message: Option<Message>,
    postback: Option<Postback>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Source {
    #[serde(rename = "type")]
    kind: String,
    user_id: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    #[serde(rename = "type")]
    kind: String,
    text: Option<String>,
}

#[derive(Deserialize)]
struct Postback {
    data: String,
}

/// Returns `None` for everything except messages and button taps in a
/// one-to-one chat.
fn convert(channel: &ChannelId, event: serde_json::Value) -> Option<Inbound> {
    // Follows, joins and future event types can lack fields we need.
    let event: Event = serde_json::from_value(event).ok()?;
    // In standby mode another service answers this chat.
    if event.mode != "active" || event.source.kind != "user" {
        return None;
    }
    let user = event.source.user_id?;
    let body = match event.kind.as_str() {
        "message" => match event.message? {
            Message {
                kind,
                text: Some(text),
            } if kind == "text" => InboundBody::Text(Sensitive::new(text)),
            _ => InboundBody::Unsupported,
        },
        "postback" => InboundBody::Action(Sensitive::new(event.postback?.data)),
        _ => return None,
    };
    Some(Inbound {
        event_id: EventId::new(event.webhook_event_id),
        channel: channel.clone(),
        sender: SenderId::new(user.clone()),
        chat: ChatId::new(user),
        chat_kind: ChatKind::Direct,
        occurred_at: UNIX_EPOCH.checked_add(Duration::from_millis(event.timestamp))?,
        reply: event.reply_token.map(ReplyHandle::new),
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_match_lines_algorithm() {
        // Computed with: printf '{"events":[]}' | openssl dgst -sha256 -hmac secret -binary | base64
        let signature = b"pkK1lVPJPiJ+wPLziRD79xIxohl8AImYM8AEeM7IbzQ=";
        let body = br#"{"events":[]}"#;
        assert!(is_authentic("secret", body, signature));
        assert!(!is_authentic("other", body, signature));
        assert!(!is_authentic("secret", b"{\"events\": []}", signature));
        assert!(!is_authentic("secret", body, &signature[..20]));
        assert!(!is_authentic("secret", body, b""));
        assert!(!is_authentic("secret", body, b"not base64!"));
    }
}
