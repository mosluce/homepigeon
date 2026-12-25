//! The public URL: which one the owner chose, and what is running for it.

use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use homepigeon_core::{
    sensitive::Sensitive,
    tunnel::{Tunnel, TunnelStatus},
};
use homepigeon_store::secrets::SecretName;
use homepigeon_tunnel::{Cloudflared, OwnUrl, PublicUrl, Release};
use tokio::{
    net::TcpListener,
    sync::watch,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{Engine, Field, RETRY, Refused, YES, lock};

const KIND: &str = "public_kind";
const URL: &str = "public_url";
const PORT: &str = "webhook_port";
const TOKEN_SAVED: &str = "tunnel_token_saved";
/// Fixed, because named tunnels and the user's own proxies have to point at
/// it. Not registered for anything else.
const DEFAULT_PORT: u16 = 47_381;
/// For connections that do not end on their own.
const CLOSING: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicKind {
    /// A temporary cloudflared URL without an account.
    Quick,
    /// The user's cloudflared tunnel.
    Named,
    /// Something else that the user takes care of.
    Own,
}

impl PublicKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quick => "quick",
            Self::Named => "named",
            Self::Own => "own",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Quick, Self::Named, Self::Own]
            .into_iter()
            .find(|kind| kind.as_str() == text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicSettings {
    pub kind: Option<PublicKind>,
    /// Empty for quick tunnels.
    pub url: String,
    pub port: u16,
    pub token_saved: bool,
}

#[derive(Clone)]
pub enum PublicState {
    NotConfigured,
    /// It has to be installed, or downloaded with the owner's consent.
    NeedsCloudflared,
    Problem(String),
    Running(watch::Receiver<TunnelStatus>),
}

/// Of cloudflared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Download {
    Idle,
    /// Bytes so far.
    Running(u64),
    Failed(String),
}

enum Plan {
    Wait(PublicState),
    Run(Arc<dyn Tunnel>),
}

impl Engine {
    pub async fn public_settings(&self) -> Result<PublicSettings, Refused> {
        let (kind, url, port, token) = self
            .db(|store| {
                Ok((
                    store.setting(KIND)?,
                    store.setting(URL)?,
                    store.setting(PORT)?,
                    store.setting(TOKEN_SAVED)?,
                ))
            })
            .await?;
        Ok(PublicSettings {
            kind: kind.as_deref().and_then(PublicKind::parse),
            url: url.unwrap_or_default(),
            port: port
                .and_then(|port| port.parse().ok())
                .unwrap_or(DEFAULT_PORT),
            token_saved: token.as_deref() == Some(YES),
        })
    }

    /// `token` may be empty to keep the one that is stored.
    pub async fn set_public(
        &self,
        kind: PublicKind,
        url: &str,
        token: Sensitive<String>,
        port: u16,
    ) -> Result<(), Refused> {
        let before = self.public_settings().await?;
        let url = if kind == PublicKind::Quick {
            String::new()
        } else {
            PublicUrl::parse(url)
                .map_err(|_| {
                    Refused::field(Field::Url, "網址的格式應為 https://bot.example.com。")
                })?
                .as_str()
                .to_string()
        };
        let mut token_saved = before.token_saved;
        if kind == PublicKind::Named {
            if !token.expose().trim().is_empty() {
                let token = tunnel_token(token.expose()).ok_or_else(|| {
                    Refused::field(
                        Field::TunnelToken,
                        "這不是 cloudflared 的 tunnel token，請從 Cloudflare 重新複製。",
                    )
                })?;
                self.with_secrets(move |secrets| secrets.set(&SecretName::TunnelToken, &token))
                    .await?;
                token_saved = true;
            } else if !token_saved {
                return Err(Refused::field(Field::TunnelToken, "請填入 tunnel token。"));
            }
        } else if token_saved {
            self.with_secrets(|secrets| secrets.delete(&SecretName::TunnelToken))
                .await?;
            token_saved = false;
        }
        self.db(move |store| {
            store.set_setting(KIND, kind.as_str())?;
            store.set_setting(URL, &url)?;
            store.set_setting(PORT, &port.to_string())?;
            store.set_setting(TOKEN_SAVED, if token_saved { YES } else { "" })?;
            store.verify_all_again()
        })
        .await?;
        if port == before.port {
            self.public_settings.send_replace(());
        } else {
            self.port_settings.send_replace(());
        }
        Ok(())
    }

    pub fn public_state(&self) -> PublicState {
        lock(&self.public).clone()
    }

    pub fn download_state(&self) -> Download {
        lock(&self.download).clone()
    }

    /// The version to download if cloudflared is not installed.
    pub fn cloudflared_release() -> Option<Release> {
        Release::for_this_computer()
    }

    /// Only call this after the owner agreed. Goes on in the background.
    pub fn download_cloudflared(self: &Arc<Self>) -> Result<(), Refused> {
        let release = Release::for_this_computer()
            .ok_or_else(|| Refused::invalid("沒有適合這台電腦的 cloudflared，請自行安裝。"))?;
        {
            let mut state = lock(&self.download);
            if matches!(*state, Download::Running(_)) {
                return Ok(());
            }
            *state = Download::Running(0);
        }
        let engine = self.clone();
        tokio::spawn(async move {
            let progress = |bytes| *lock(&engine.download) = Download::Running(bytes);
            let result = release.download(&engine.programs(), progress).await;
            *lock(&engine.download) = match result {
                Ok(_) => Download::Idle,
                Err(error) => {
                    tracing::warn!(%error, "cloudflared was not installed");
                    Download::Failed(match error {
                        homepigeon_tunnel::DownloadError::Network(_) => {
                            "下載失敗，請檢查網路後再試一次。".into()
                        }
                        homepigeon_tunnel::DownloadError::WrongFile => {
                            "下載的檔案與預期不符，已刪除且沒有執行。".into()
                        }
                        homepigeon_tunnel::DownloadError::Io(_) => {
                            "無法儲存 cloudflared，請檢查磁碟空間。".into()
                        }
                    })
                }
            };
            engine.public_settings.send_replace(());
        });
        Ok(())
    }

    fn programs(&self) -> PathBuf {
        self.dir.join("bin")
    }

    async fn plan(&self) -> Result<Plan, Refused> {
        let settings = self.public_settings().await?;
        let Some(kind) = settings.kind else {
            return Ok(Plan::Wait(PublicState::NotConfigured));
        };
        if let Some(fakes) = &self.fakes {
            return Ok(Plan::Run(fakes.tunnel.clone()));
        }
        let url =
            || PublicUrl::parse(&settings.url).map_err(|_| Refused::invalid("請重新設定網址。"));
        if kind == PublicKind::Own {
            return Ok(Plan::Run(Arc::new(OwnUrl::new(url()?))));
        }
        let programs = self.programs();
        let find = move || {
            Cloudflared::find().or_else(|| Release::for_this_computer()?.installed(&programs))
        };
        let program = tokio::task::spawn_blocking(find).await.ok().flatten();
        let Some(program) = program else {
            return Ok(Plan::Wait(PublicState::NeedsCloudflared));
        };
        if kind == PublicKind::Quick {
            return Ok(Plan::Run(Arc::new(Cloudflared::quick(program))));
        }
        let token = self
            .with_secrets(|secrets| secrets.get(&SecretName::TunnelToken))
            .await?
            .ok_or_else(|| Refused::invalid("找不到 tunnel token，請重新設定。"))?;
        Ok(Plan::Run(Arc::new(Cloudflared::named(
            program,
            token,
            url()?,
        ))))
    }

    /// Receives the webhooks of all accounts, and runs the tunnel to them, as
    /// long as there is an account.
    pub(crate) async fn serve_webhooks(&self, shutdown: &CancellationToken) {
        while !shutdown.is_cancelled() {
            // A change from here on is noticed.
            let mut accounts = self.accounts_changed.subscribe();
            let mut port = self.port_settings.subscribe();
            let mut retry = false;
            if !lock(&self.accounts).is_empty() {
                let stop = shutdown.child_token();
                let problem = self.listen(&mut accounts, &mut port, &stop).await;
                retry = problem.is_some();
                *lock(&self.public) = match problem {
                    Some(problem) => PublicState::Problem(problem),
                    None => PublicState::NotConfigured,
                };
                if !retry {
                    continue;
                }
            }
            tokio::select! {
                () = sleep(RETRY), if retry => {}
                _ = accounts.changed() => {}
                _ = port.changed() => {}
                () = shutdown.cancelled() => {}
            }
        }
    }

    /// Runs until `stop`, the last account is removed or the port changes, or
    /// returns the problem.
    async fn listen(
        &self,
        accounts: &mut watch::Receiver<()>,
        port_settings: &mut watch::Receiver<()>,
        stop: &CancellationToken,
    ) -> Option<String> {
        let port = match self.public_settings().await {
            Ok(settings) => settings.port,
            Err(error) => return Some(error.to_string()),
        };
        // Only reachable from this computer; the tunnel does the rest.
        let listener = match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => listener,
            Err(error) => {
                tracing::warn!(%error, port, "the webhook port cannot be used");
                return Some(format!(
                    "無法使用連接埠 {port}，可能已有其他程式在使用。請在公開網址的設定換一個。"
                ));
            }
        };
        let address = listener.local_addr().ok()?;
        *lock(&self.listening) = Some(address);
        tracing::info!(%address, "the webhooks can be reached");
        let receive = async {
            let running = self.webhooks.serve(listener, stop.clone());
            tokio::pin!(running);
            let result = tokio::select! {
                result = &mut running => result,
                () = stop.cancelled() => timeout(CLOSING, running).await.unwrap_or(Ok(())),
            };
            stop.cancel();
            result.err().map(|error| {
                tracing::error!(%error, "the webhooks cannot be received");
                "執行時發生內部錯誤，會自動重試。".to_string()
            })
        };
        let watch = async {
            while !stop.is_cancelled() {
                tokio::select! {
                    _ = accounts.changed() => {
                        if lock(&self.accounts).is_empty() {
                            stop.cancel();
                        }
                    }
                    _ = port_settings.changed() => stop.cancel(),
                    () = stop.cancelled() => {}
                }
            }
        };
        let (problem, (), ()) = tokio::join!(receive, self.serve_public(address, stop), watch);
        *lock(&self.listening) = None;
        problem
    }

    /// Runs the chosen tunnel to `target`.
    async fn serve_public(&self, target: SocketAddr, stop: &CancellationToken) {
        while !stop.is_cancelled() {
            // A change from here on is noticed.
            let mut changed = self.public_settings.subscribe();
            let state = match self.plan().await {
                Ok(Plan::Wait(state)) => state,
                Err(error) => PublicState::Problem(error.to_string()),
                Ok(Plan::Run(tunnel)) => {
                    let round = stop.child_token();
                    let (status, statuses) = watch::channel(TunnelStatus::Starting);
                    *lock(&self.public) = PublicState::Running(statuses.clone());
                    // Every account tells LINE about it.
                    self.tunnel.send_replace(Some(statuses));
                    let run = async {
                        while !round.is_cancelled() {
                            let result = tunnel.run(target, status.clone(), round.clone()).await;
                            if let Err(error) = result {
                                tracing::error!(%error, "the tunnel stopped");
                                status.send_replace(TunnelStatus::Offline {
                                    reason: "發生內部錯誤，會自動重試".into(),
                                });
                                tokio::select! {
                                    () = sleep(RETRY) => {}
                                    () = round.cancelled() => {}
                                }
                            }
                        }
                    };
                    let watch_settings = async {
                        tokio::select! {
                            _ = changed.changed() => round.cancel(),
                            () = round.cancelled() => {}
                        }
                    };
                    tokio::join!(run, watch_settings);
                    self.tunnel.send_replace(None);
                    continue;
                }
            };
            let retry = matches!(state, PublicState::Problem(_));
            *lock(&self.public) = state;
            tokio::select! {
                () = sleep(RETRY), if retry => {}
                _ = changed.changed() => {}
                () = stop.cancelled() => {}
            }
        }
    }
}

/// Finds the token in what Cloudflare offers to copy, which is a command.
fn tunnel_token(text: &str) -> Option<Sensitive<String>> {
    text.split_whitespace().rev().find_map(|word| {
        let decoded = BASE64_STANDARD.decode(word).ok()?;
        let token: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
        ["a", "t", "s"]
            .iter()
            .all(|key| token[key].is_string())
            .then(|| Sensitive::new(word.to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tunnel_token_is_found_in_the_copied_command() {
        let token = BASE64_STANDARD.encode(r#"{"a":"1","t":"2","s":"3"}"#);
        let found = |text: &str| tunnel_token(text).map(Sensitive::into_exposed);
        assert_eq!(found(&format!(" {token}\n")), Some(token.clone()));
        let command = format!("sudo cloudflared service install {token}");
        assert_eq!(found(&command), Some(token));
        let other = BASE64_STANDARD.encode(r#"{"a":"1"}"#);
        for bad in ["", "eyJh", "cloudflared tunnel run", &other] {
            assert_eq!(found(bad), None, "{bad}");
        }
    }
}
