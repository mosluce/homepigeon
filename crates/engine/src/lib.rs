//! Puts the parts together: runs the channel, the agent and the tunnel as the
//! settings say, and changes those settings for the local console.

mod agent;
mod environment;
mod folders;
mod overview;
mod public;
mod rich_menu;
mod service;
mod settings;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use homepigeon_autostart::Autostart;
pub use homepigeon_autostart::State as AutostartState;
use homepigeon_broker::Broker;
use homepigeon_channel_line::client::{ApiError, Client};
use homepigeon_core::{agent::Agent, sensitive::Sensitive, tunnel::Tunnel};
#[cfg(target_os = "linux")]
use homepigeon_store::secrets::{OwnerConsent, SecretFile};
use homepigeon_store::{
    Gatekeeper, Store, StoreError,
    secrets::{SecretError, SecretStore, SystemKeychain},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::agent::{CurrentAgent, SignIn};
pub use crate::{
    agent::{AgentKind, AgentState},
    environment::{Environment, Finding, Item},
    folders::{Folder, Folders},
    overview::{Overview, Step},
    public::{Download, PublicKind, PublicSettings, PublicState},
    service::LineState,
    settings::{DirReport, LineAccount},
};

const LINE_ACCOUNT: &str = "line_account";
#[cfg(target_os = "linux")]
const SECRETS_IN_FILE: &str = "secrets_in_file";
/// Whether LINE has reached this computer with the current settings.
const LINK_VERIFIED: &str = "link_verified";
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
    pub agent: Arc<dyn Agent>,
    pub tunnel: Arc<dyn Tunnel>,
}

pub struct Engine {
    autostart: Autostart,
    store: Arc<Store>,
    dir: PathBuf,
    gatekeeper: Gatekeeper,
    agent: Arc<CurrentAgent>,
    /// Held during a check, with the time when the last one ended.
    agent_check: tokio::sync::Mutex<Option<Instant>>,
    sign_in: Mutex<SignIn>,
    environment: Mutex<Environment>,
    fakes: Option<Fakes>,
    secrets: tokio::sync::Mutex<Option<Arc<dyn SecretStore>>>,
    no_keychain: Mutex<bool>,
    /// Shown until it is used or expires.
    pairing_code: Mutex<Option<Sensitive<String>>>,
    line: watch::Sender<LineState>,
    broker: Mutex<Option<Arc<Broker>>>,
    public: Mutex<PublicState>,
    download: Mutex<Download>,
    /// Held while the rich menu is changed.
    rich_menu: tokio::sync::Mutex<()>,
    /// Signal that the settings of a part changed.
    line_settings: watch::Sender<()>,
    public_settings: watch::Sender<()>,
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
        let agent = fakes.as_ref().map(|fakes| fakes.agent.clone());
        Ok(Self {
            autostart,
            gatekeeper: Gatekeeper::new(store.clone(), PAIRED_NOTICE)?,
            environment: Mutex::new(Environment::of(&approver)),
            agent: Arc::new(CurrentAgent::new(store.clone(), approver, agent)),
            agent_check: tokio::sync::Mutex::default(),
            sign_in: Mutex::default(),
            store,
            dir,
            fakes,
            secrets: tokio::sync::Mutex::default(),
            no_keychain: Mutex::default(),
            pairing_code: Mutex::default(),
            line: watch::Sender::new(LineState::NotConfigured),
            broker: Mutex::default(),
            public: Mutex::new(PublicState::NotConfigured),
            download: Mutex::new(Download::Idle),
            rich_menu: tokio::sync::Mutex::default(),
            line_settings: watch::Sender::new(()),
            public_settings: watch::Sender::new(()),
        })
    }

    /// Works until `shutdown`, which also stops the agent and the tunnel.
    pub async fn run(&self, shutdown: CancellationToken) {
        tokio::join!(
            async {
                tokio::select! {
                    result = self.check_agent() => {
                        if let Err(error) = result {
                            tracing::error!(%error, "the agent could not be checked");
                        }
                    }
                    () = shutdown.cancelled() => {}
                }
            },
            self.serve_line(&shutdown),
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
