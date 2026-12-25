//! Keeps the webhook URL that LINE has for an account pointing at the tunnel.

use std::{sync::Arc, time::Duration};

use homepigeon_core::{channel::ChannelId, tunnel::TunnelStatus};
use homepigeon_store::{Note, Store, StoreError};
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use crate::{
    client::{ApiError, Client},
    webhook_path,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkState {
    /// There is no public URL at the moment.
    NoTunnel,
    Checking,
    /// The account already sends its messages elsewhere. Nothing is changed
    /// until [`WebhookLink::allow_replacing`] is called with this URL.
    NeedsConsent {
        current: String,
    },
    /// The owner has to turn on "Use webhook", for which there is no API.
    WebhookOff,
    Problem(String),
    Connected {
        webhook_url: String,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// While everything is fine.
    pub calm: Duration,
    /// While waiting for the owner.
    pub waiting: Duration,
    /// After a failure. It doubles.
    pub retry: Duration,
    /// LINE allows 60 tests per hour.
    pub longest_retry: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            calm: Duration::from_secs(10 * 60),
            waiting: Duration::from_secs(20),
            retry: Duration::from_secs(5),
            longest_retry: Duration::from_secs(90),
        }
    }
}

pub struct WebhookLink {
    client: Client,
    store: Arc<Store>,
    account: ChannelId,
    pace: Pace,
    consent: Notify,
}

#[derive(Debug, thiserror::Error)]
enum LinkError {
    #[error(transparent)]
    Line(#[from] ApiError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl WebhookLink {
    pub fn new(client: Client, store: Arc<Store>, account: ChannelId, pace: Pace) -> Self {
        Self {
            client,
            store,
            account,
            pace,
            consent: Notify::new(),
        }
    }

    /// The owner agrees to replace `current`, and only that.
    pub async fn allow_replacing(&self, current: String) -> Result<(), StoreError> {
        self.db(move |store, account| store.set_note(account, Note::WebhookConsent, &current))
            .await?;
        self.consent.notify_one();
        Ok(())
    }

    /// Follows the tunnel until `shutdown`.
    pub async fn run(
        &self,
        mut tunnel: watch::Receiver<TunnelStatus>,
        state: watch::Sender<LinkState>,
        shutdown: CancellationToken,
    ) {
        // The URL that LINE has reached.
        let mut tested = None;
        let mut retry = self.pace.retry;
        loop {
            let status = tunnel.borrow_and_update().clone();
            let (new, pause) = match status {
                TunnelStatus::Online { public_url } => {
                    let url = format!("{public_url}{}", webhook_path(&self.account));
                    if tested.as_ref() != Some(&url) {
                        tested = None;
                        state.send_if_modified(|old| {
                            // What the owner has to do stays visible.
                            let busy =
                                matches!(old, LinkState::NoTunnel | LinkState::Connected { .. });
                            if busy {
                                *old = LinkState::Checking;
                            }
                            busy
                        });
                    }
                    let new = self.link(&url, &mut tested).await.unwrap_or_else(|error| {
                        tracing::warn!(%error, "the webhook could not be linked");
                        LinkState::Problem(explain(&error))
                    });
                    let pause = match new {
                        LinkState::Connected { .. } => self.pace.calm,
                        LinkState::Problem(_) => {
                            let pause = retry;
                            retry = (retry * 2).min(self.pace.longest_retry);
                            pause
                        }
                        _ => self.pace.waiting,
                    };
                    if !matches!(new, LinkState::Problem(_)) {
                        retry = self.pace.retry;
                    }
                    (new, pause)
                }
                // Only the tunnel can change that.
                TunnelStatus::Starting | TunnelStatus::Offline { .. } => {
                    (LinkState::NoTunnel, Duration::MAX)
                }
            };
            state.send_if_modified(|old| {
                let changed = *old != new;
                if changed {
                    *old = new;
                }
                changed
            });
            tokio::select! {
                changed = tunnel.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    retry = self.pace.retry;
                }
                () = self.consent.notified() => {}
                () = tokio::time::sleep(pause) => {}
                () = shutdown.cancelled() => return,
            }
        }
    }

    async fn link(&self, url: &str, tested: &mut Option<String>) -> Result<LinkState, LinkError> {
        let endpoint = self.client.webhook_endpoint().await?;
        let mut active = endpoint.as_ref().is_some_and(|e| e.active);
        let current = endpoint.map(|e| e.url).unwrap_or_default();
        if current != url {
            let (ours, consent) = self
                .db(|store, account| {
                    Ok((
                        store.note(account, Note::WebhookOurs)?,
                        store.note(account, Note::WebhookConsent)?,
                    ))
                })
                .await?;
            let ours = ours.unwrap_or_default();
            let foreign = !current.is_empty() && !ours.lines().any(|line| line == current);
            if foreign && consent.as_ref() != Some(&current) {
                return Ok(LinkState::NeedsConsent { current });
            }
            let last = ours.lines().next().unwrap_or_default();
            let ours = if last == url {
                ours
            } else {
                format!("{url}\n{last}")
            };
            self.db(move |store, account| {
                if foreign {
                    store.set_note(account, Note::WebhookReplaced, &current)?;
                    // For this one time.
                    store.set_note(account, Note::WebhookConsent, "")?;
                }
                store.set_note(account, Note::WebhookOurs, &ours)
            })
            .await?;
            self.client.set_webhook_endpoint(url).await?;
            tracing::info!("LINE's webhook URL was updated");
            *tested = None;
            let endpoint = self.client.webhook_endpoint().await?;
            active = endpoint.is_some_and(|e| e.active);
        }
        if !active {
            return Ok(LinkState::WebhookOff);
        }
        if tested.as_deref() != Some(url) {
            let test = self.client.test_webhook(url).await?;
            if test.status_code == 401 {
                return Ok(LinkState::Problem(
                    "簽章不符，channel secret 可能有誤，請重新設定。".into(),
                ));
            }
            if !test.success {
                let reason = format!("{} {}", test.reason, test.detail);
                return Ok(LinkState::Problem(format!(
                    "LINE 無法連到這台電腦：{}",
                    reason.trim()
                )));
            }
            *tested = Some(url.to_string());
        }
        Ok(LinkState::Connected {
            webhook_url: url.to_string(),
        })
    }

    async fn db<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Store, &ChannelId) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let (store, account) = (self.store.clone(), self.account.clone());
        tokio::task::spawn_blocking(move || work(&store, &account))
            .await
            .expect("the store does not panic")
    }
}

fn explain(error: &LinkError) -> String {
    match error {
        LinkError::Line(ApiError::InvalidToken) => {
            "LINE 不接受 channel access token，請重新設定。".into()
        }
        LinkError::Line(ApiError::Unreachable | ApiError::NoAnswer) => {
            "連不上 LINE，請檢查網路。".into()
        }
        LinkError::Line(error) => format!("LINE 回報錯誤：{error}"),
        LinkError::Store(_) => "無法讀寫設定。".into(),
    }
}
