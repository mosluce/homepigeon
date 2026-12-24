//! Keeps the LINE channel and the broker running with the current settings.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use homepigeon_broker::{Broker, Limits};
use homepigeon_channel_line::LineChannel;
use homepigeon_core::{
    channel::{Channel, ChannelId},
    sensitive::Sensitive,
};
use homepigeon_store::secrets::SecretName;
use tokio::{
    net::TcpListener,
    sync::watch,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{Engine, LINE_ACCOUNT, RETRY, Refused, lock, settings::LineAccount};

/// For connections that do not end on their own.
const CLOSING: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineState {
    NotConfigured,
    Starting,
    /// The webhook listens here.
    Running(SocketAddr),
    Problem(String),
    /// The port of the webhook cannot be used.
    NoPort(String),
}

struct Credentials {
    channel_secret: Sensitive<String>,
    access_token: Sensitive<String>,
}

impl Engine {
    pub(crate) async fn serve_line(&self, shutdown: &CancellationToken) {
        while !shutdown.is_cancelled() {
            // A change from here on is noticed.
            let mut changed = self.line_settings.subscribe();
            let problem = match self.credentials().await {
                Ok(None) => {
                    self.line.send_replace(LineState::NotConfigured);
                    tokio::select! {
                        _ = changed.changed() => {}
                        () = shutdown.cancelled() => {}
                    }
                    continue;
                }
                Ok(Some(credentials)) => self.serve(credentials, &mut changed, shutdown).await,
                Err(error) => Some(LineState::Problem(error.to_string())),
            };
            if let Some(problem) = problem {
                tracing::warn!(?problem, "the LINE channel does not run");
                self.line.send_replace(problem);
                tokio::select! {
                    () = sleep(RETRY) => {}
                    _ = changed.changed() => {}
                    () = shutdown.cancelled() => {}
                }
            }
        }
    }

    async fn credentials(&self) -> Result<Option<Credentials>, Refused> {
        let account = self.db(|store| store.setting(LINE_ACCOUNT)).await?;
        if account.as_deref().and_then(LineAccount::parse).is_none() {
            return Ok(None);
        }
        self.line.send_replace(LineState::Starting);
        let (secret, token) = self
            .with_secrets(|secrets| {
                Ok((
                    secrets.get(SecretName::LineChannelSecret)?,
                    secrets.get(SecretName::LineAccessToken)?,
                ))
            })
            .await?;
        match (secret, token) {
            (Some(channel_secret), Some(access_token)) => Ok(Some(Credentials {
                channel_secret,
                access_token,
            })),
            _ => Err(Refused::invalid("找不到 LINE 憑證，請重新設定。")),
        }
    }

    /// Runs until the settings change or `shutdown`, or returns the problem.
    async fn serve(
        &self,
        credentials: Credentials,
        changed: &mut watch::Receiver<()>,
        shutdown: &CancellationToken,
    ) -> Option<LineState> {
        let port = match self.public_settings().await {
            Ok(settings) => settings.port,
            Err(error) => return Some(LineState::Problem(error.to_string())),
        };
        // Only reachable from this computer; the tunnel does the rest.
        let listener = match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => listener,
            Err(error) => {
                tracing::warn!(%error, port, "the webhook port cannot be used");
                return Some(LineState::NoPort(format!(
                    "無法使用連接埠 {port}，可能已有其他程式在使用。請在公開網址的設定換一個。"
                )));
            }
        };
        let address = listener.local_addr().ok()?;
        let (Ok(client), Ok(link_client)) = (
            self.line_client(credentials.access_token.clone()),
            self.line_client(credentials.access_token),
        ) else {
            return Some(LineState::Problem("無法準備連線到 LINE。".into()));
        };
        let channel = Arc::new(LineChannel::new(
            ChannelId::new("line"),
            credentials.channel_secret,
            client,
            listener,
        ));
        let broker = Arc::new(Broker::new(
            self.store.clone(),
            self.gatekeeper.clone(),
            self.agent.clone(),
            vec![channel.clone()],
            Limits::default(),
        ));
        *lock(&self.broker) = Some(broker.clone());
        self.line.send_replace(LineState::Running(address));
        tracing::info!(%address, "the LINE webhook is ready");

        let stop = shutdown.child_token();
        let receive = async {
            let running = channel.run(Arc::new(self.gatekeeper.clone()), stop.clone());
            tokio::pin!(running);
            let result = tokio::select! {
                result = &mut running => result,
                () = stop.cancelled() => timeout(CLOSING, running).await.unwrap_or(Ok(())),
            };
            stop.cancel();
            result.err().map(|error| error.to_string())
        };
        let work = async {
            let result = broker.run(stop.clone()).await;
            stop.cancel();
            result.err().map(|error| error.to_string())
        };
        let watch_settings = async {
            tokio::select! {
                _ = changed.changed() => stop.cancel(),
                () = stop.cancelled() => {}
            }
        };
        let (receive, work, (), ()) = tokio::join!(
            receive,
            Box::pin(work),
            self.serve_public(address, link_client, &stop),
            watch_settings,
        );
        *lock(&self.broker) = None;
        receive.or(work).map(|error| {
            tracing::error!(error, "the LINE channel stopped");
            LineState::Problem("執行時發生內部錯誤，會自動重試。".into())
        })
    }
}
