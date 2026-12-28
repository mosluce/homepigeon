//! Puts the parts together: runs the channels, the agents and the tunnel as the
//! settings say, and changes those settings for the local console.

mod accounts;
mod agents;
mod environment;
mod folders;
mod overview;
mod platform;
mod public;
mod rich_menu;
mod scope;
mod settings;

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use homepigeon_autostart::Autostart;
pub use homepigeon_autostart::State as AutostartState;
pub use homepigeon_broker::Allowed;
use homepigeon_channel_line::{
    Webhooks,
    client::{ApiError, Client},
};
pub use homepigeon_core::channel::ChannelId;
use homepigeon_core::{
    agent::Agent,
    sensitive::Sensitive,
    tunnel::{Tunnel, TunnelStatus},
};
pub use homepigeon_store::LineAccount;
#[cfg(target_os = "linux")]
use homepigeon_store::secrets::{OwnerConsent, SecretFile};
use homepigeon_store::{
    Store, StoreError,
    secrets::{SecretError, SecretStore, SystemKeychain},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{accounts::Account, platform::Programs};
pub use crate::{
    accounts::{LineOverview, LineState},
    agents::{AgentReport, Offer, Which},
    environment::{Environment, Finding, Item},
    folders::{Folder, Folders},
    overview::{Overview, Step},
    platform::{AgentKind, AgentState, Platform},
    public::{Download, PublicKind, PublicSettings, PublicState},
    scope::ScopeChange,
    settings::DirReport,
};

#[cfg(target_os = "linux")]
const SECRETS_IN_FILE: &str = "secrets_in_file";
const YES: &str = "yes";

const PAIRED_NOTICE: &str = "配對完成。現在可以直接傳送訊息，由電腦上的 agent 回覆。\n\n/new 開始新的對話\n/stop 停止目前的工作\n/status 查看狀態";

/// Before trying again what failed.
const RETRY: Duration = Duration::from_secs(10);

/// What the owner has to fill in differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    ChannelSecret,
    AccessToken,
    Url,
    TunnelToken,
    Port,
}

/// Why a change was not made. The text is for the owner.
#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error("{0}")]
    Invalid(String),
    #[error("{1}")]
    Field(Field, String),
    /// Secrets can only be kept in a plain file, which needs the owner's
    /// consent through [`Engine::allow_secrets_file`].
    #[error("這台電腦沒有可用的金鑰服務，需要你先決定如何保存憑證。")]
    NoKeychain,
    #[error("無法讀寫 homepigeon 的資料，請查看 log。")]
    Store(#[from] StoreError),
}

impl Refused {
    fn invalid(text: impl Into<String>) -> Self {
        Self::Invalid(text.into())
    }

    fn field(field: Field, text: impl Into<String>) -> Self {
        Self::Field(field, text.into())
    }
}

/// Stand-ins for everything outside this process.
#[doc(hidden)]
#[derive(Clone)]
pub struct Fakes {
    pub line_api: String,
    pub secrets: Result<Arc<dyn SecretStore>, SecretError>,
    /// In the order of [`AgentKind::ALL`].
    pub agents: [Arc<dyn Agent>; 2],
    pub tunnel: Arc<dyn Tunnel>,
}

pub struct Engine {
    autostart: Autostart,
    store: Arc<Store>,
    dir: PathBuf,
    programs: Arc<Programs>,
    environment: Mutex<Environment>,
    fakes: Option<Fakes>,
    secrets: tokio::sync::Mutex<Option<Arc<dyn SecretStore>>>,
    no_keychain: Mutex<bool>,
    /// The oldest first.
    accounts: Mutex<Vec<Arc<Account>>>,
    accounts_changed: watch::Sender<()>,
    webhooks: Arc<Webhooks>,
    /// Where they can be reached on this computer.
    listening: Mutex<Option<SocketAddr>>,
    public: Mutex<PublicState>,
    /// The one that runs. Each time it is started, this is another one.
    tunnel: watch::Sender<Option<watch::Receiver<TunnelStatus>>>,
    download: Mutex<Download>,
    /// Signals that the public address changed, or the port behind it.
    public_settings: watch::Sender<()>,
    port_settings: watch::Sender<()>,
    /// Held while what an agent can see is changed.
    scopes: tokio::sync::Mutex<()>,
}

impl Engine {
    /// `dir` is the data directory. `approver` is a program that serves
    /// `homepigeon_agent_claude::APPROVAL_COMMAND`.
    pub fn new(
        store: Arc<Store>,
        dir: PathBuf,
        approver: PathBuf,
        autostart: Autostart,
    ) -> Result<Self, StoreError> {
        Self::build(store, dir, approver, autostart, None)
    }

    #[doc(hidden)]
    pub fn for_test(store: Arc<Store>, dir: PathBuf, fakes: Fakes) -> Result<Self, StoreError> {
        let autostart = Autostart::for_test(dir.join("homepigeon"), dir.join("autostart"));
        Self::build(store, dir, PathBuf::new(), autostart, Some(fakes))
    }

    fn build(
        store: Arc<Store>,
        dir: PathBuf,
        approver: PathBuf,
        autostart: Autostart,
        fakes: Option<Fakes>,
    ) -> Result<Self, StoreError> {
        let accounts = store
            .line_accounts()?
            .into_iter()
            .map(|account| Account::new(&store, account.channel))
            .collect::<Result<_, _>>()?;
        let agents = fakes.as_ref().map(|fakes| fakes.agents.clone());
        Ok(Self {
            autostart,
            environment: Mutex::new(Environment::of(&approver)),
            programs: Arc::new(Programs::new(&store, &approver, &dir, agents)),
            store,
            dir,
            fakes,
            secrets: tokio::sync::Mutex::default(),
            no_keychain: Mutex::default(),
            accounts: Mutex::new(accounts),
            accounts_changed: watch::Sender::new(()),
            webhooks: Arc::default(),
            listening: Mutex::default(),
            public: Mutex::new(PublicState::NotConfigured),
            tunnel: watch::Sender::new(None),
            download: Mutex::new(Download::Idle),
            public_settings: watch::Sender::new(()),
            port_settings: watch::Sender::new(()),
            scopes: tokio::sync::Mutex::default(),
        })
    }

    /// Works until `shutdown`, which also stops the agents and the tunnel.
    pub async fn run(self: &Arc<Self>, shutdown: CancellationToken) {
        tokio::join!(
            async {
                tokio::select! {
                    () = self.check_platforms() => {}
                    () = shutdown.cancelled() => {}
                }
            },
            self.delete_leftover_credentials(),
            self.serve_accounts(&shutdown),
            self.serve_webhooks(&shutdown),
        );
    }

    async fn db<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Store) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        blocking(&self.store, work).await
    }

    fn line_client(&self, token: Sensitive<String>) -> Result<Client, ApiError> {
        match &self.fakes {
            Some(fakes) => Client::with_base_url(token, &fakes.line_api),
            None => Client::new(token),
        }
    }

    /// Opened on first use, because the system may ask the user about it.
    async fn secrets(&self) -> Result<Arc<dyn SecretStore>, Refused> {
        let mut opened = self.secrets.lock().await;
        if let Some(secrets) = &*opened {
            return Ok(secrets.clone());
        }
        let secrets = self.open_secrets().await?;
        *opened = Some(secrets.clone());
        *lock(&self.no_keychain) = false;
        Ok(secrets)
    }

    async fn open_secrets(&self) -> Result<Arc<dyn SecretStore>, Refused> {
        // Asked first: what was put into the file has to be found there.
        #[cfg(target_os = "linux")]
        if self
            .db(|store| store.setting(SECRETS_IN_FILE))
            .await?
            .is_some()
        {
            return Ok(Arc::new(SecretFile::new(&self.dir, OwnerConsent)));
        }
        let result = match &self.fakes {
            Some(fakes) => fakes.secrets.clone(),
            None => {
                let id = self.db(Store::installation_id).await?;
                tokio::task::spawn_blocking(move || SystemKeychain::open(&id))
                    .await
                    .expect("the keychain does not panic")
                    .map(|keychain| Arc::new(keychain) as Arc<dyn SecretStore>)
            }
        };
        result.map_err(|error| {
            tracing::warn!(%error, "the keychain cannot be used");
            if cfg!(target_os = "linux") && matches!(error, SecretError::Unavailable(_)) {
                *lock(&self.no_keychain) = true;
                Refused::NoKeychain
            } else {
                keychain_failed()
            }
        })
    }

    async fn with_secrets<T: Send + 'static>(
        &self,
        work: impl FnOnce(&dyn SecretStore) -> Result<T, SecretError> + Send + 'static,
    ) -> Result<T, Refused> {
        let secrets = self.secrets().await?;
        tokio::task::spawn_blocking(move || work(&*secrets))
            .await
            .expect("the keychain does not panic")
            .map_err(|error| {
                tracing::warn!(%error, "the keychain failed");
                keychain_failed()
            })
    }
}

fn keychain_failed() -> Refused {
    Refused::invalid("無法使用系統的金鑰儲存區。請確認它已解鎖，並允許 homepigeon 存取。")
}

async fn blocking<T: Send + 'static>(
    store: &Arc<Store>,
    work: impl FnOnce(&Store) -> Result<T, StoreError> + Send + 'static,
) -> Result<T, StoreError> {
    let store = store.clone();
    tokio::task::spawn_blocking(move || work(&store))
        .await
        .expect("the store does not panic")
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
