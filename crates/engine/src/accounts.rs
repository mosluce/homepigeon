//! The LINE official accounts. Each has a task of its own, so that a problem
//! with one, or a change to it, does not touch the others.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use homepigeon_broker::{Allowed, Broker, Limits, Push};
use homepigeon_channel_line::{
    LineChannel,
    client::{ApiError, BotInfo, Client},
    link::{LinkState, Pace, WebhookLink},
};
use homepigeon_core::{
    agent::ApprovalId,
    channel::{Channel, ChannelId},
    sensitive::Sensitive,
};
use homepigeon_store::{
    AgentProfile, Choice, Gatekeeper, LineAccount, Linked, Note, PairingStatus, StartPairingError,
    Store, StoreError, secrets::SecretName,
};
use tokio::{sync::watch, task::JoinSet, time::sleep};
use tokio_util::sync::CancellationToken;

use crate::{Engine, Field, PAIRED_NOTICE, RETRY, Refused, agents, blocking, lock};

const CRASHED: &str = "執行時發生內部錯誤，會自動重試。";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineState {
    Starting,
    Running,
    Problem(String),
}

/// What is running for one account.
pub(crate) struct Account {
    id: ChannelId,
    gatekeeper: Gatekeeper,
    /// Shown until it is used or expires.
    pairing_code: Mutex<Option<Sensitive<String>>>,
    state: Mutex<LineState>,
    webhook: watch::Sender<LinkState>,
    link: Mutex<Option<Arc<WebhookLink>>>,
    broker: Mutex<Option<Arc<Broker>>>,
    /// Held while the rich menu is changed.
    pub(crate) rich_menu: tokio::sync::Mutex<()>,
    /// Signal that the credentials changed.
    changed: watch::Sender<()>,
    stop: CancellationToken,
}

impl Account {
    pub fn new(store: &Arc<Store>, id: ChannelId) -> Result<Arc<Self>, StoreError> {
        Ok(Arc::new(Self {
            gatekeeper: Gatekeeper::new(store.clone(), id.clone(), PAIRED_NOTICE)?,
            id,
            pairing_code: Mutex::default(),
            state: Mutex::new(LineState::Starting),
            webhook: watch::Sender::new(LinkState::NoTunnel),
            link: Mutex::default(),
            broker: Mutex::default(),
            rich_menu: tokio::sync::Mutex::default(),
            changed: watch::Sender::new(()),
            stop: CancellationToken::new(),
        }))
    }

    fn broker(&self) -> Option<Arc<Broker>> {
        lock(&self.broker).clone()
    }
}

/// One official account, for showing.
pub struct LineOverview {
    pub account: LineAccount,
    /// The one that answers.
    pub agent: Option<AgentProfile>,
    pub working_dir_exists: bool,
    /// The names of other accounts whose agents work in the same directory, or
    /// in one inside the other.
    pub same_dir: Vec<String>,
    pub state: LineState,
    pub webhook: LinkState,
    /// The webhook of another service that the owner replaced.
    pub replaced_webhook: Option<String>,
    pub paired: bool,
    pub pairing: PairingStatus,
    /// Only while it can be used.
    pub pairing_code: Option<Sensitive<String>>,
    pub push: Push,
    pub push_quota_exhausted: bool,
    pub queued: u32,
    /// What the agent may do here without asking.
    pub allowed: Allowed,
}

impl LineOverview {
    pub fn id(&self) -> &str {
        self.account.channel.as_str()
    }

    /// The setup of this account is finished.
    pub fn is_done(&self) -> bool {
        self.account.verified && self.paired
    }

    pub(crate) fn read(store: &Store, account: LineAccount) -> Result<Self, StoreError> {
        let id = &account.channel;
        let agent = store.channel_agent(id)?;
        let mut same_dir = Vec::new();
        if let Some(agent) = &agent {
            same_dir = sharing(store, agent, Some(id))?;
        }
        Ok(Self {
            working_dir_exists: agent.as_ref().is_some_and(agents::dir_exists),
            agent,
            same_dir,
            state: LineState::Starting,
            webhook: LinkState::NoTunnel,
            replaced_webhook: store.note(id, Note::WebhookReplaced)?,
            paired: false,
            pairing: PairingStatus::Idle,
            pairing_code: None,
            push: Push::from_setting(store.note(id, Note::Push)?.as_deref()),
            push_quota_exhausted: store.note(id, Note::PushQuotaExhausted)?.is_some(),
            queued: store.workload(id)?.queued,
            allowed: Allowed {
                yolo: store.yolo(id)?,
                ..Allowed::default()
            },
            account,
        })
    }

    /// Adds what is not in the store.
    pub(crate) async fn complete(&mut self, account: &Account) -> Result<(), StoreError> {
        self.state = lock(&account.state).clone();
        self.webhook = account.webhook.borrow().clone();
        self.paired = account.gatekeeper.owner().borrow().is_some();
        self.pairing = account.gatekeeper.pairing_status();
        if matches!(self.pairing, PairingStatus::Waiting { .. }) {
            self.pairing_code = lock(&account.pairing_code).clone();
        }
        if let Some(broker) = account.broker() {
            self.allowed = broker.allowed().await?;
        }
        Ok(())
    }
}

struct Credentials {
    channel_secret: Sensitive<String>,
    access_token: Sensitive<String>,
}

/// Changes by the owner.
impl Engine {
    /// Links another account if LINE accepts the token. `agent` answers in it,
    /// and may be left out if there is only one.
    pub async fn add_line(
        &self,
        channel_secret: Sensitive<String>,
        access_token: Sensitive<String>,
        agent: Option<i64>,
    ) -> Result<LineAccount, Refused> {
        let agent = match (agent, &*self.db(Store::agents).await?) {
            (Some(agent), _) => agent,
            (None, [only]) => only.id,
            (None, []) => return Err(Refused::invalid("請先設定 agent。")),
            (None, _) => return Err(Refused::invalid("請選擇由哪個 agent 回覆。")),
        };
        let (credentials, info) = self.ask_line(channel_secret, access_token).await?;
        // Finds out whether there is a place for them before anything is saved.
        self.secrets().await?;
        let account = LineAccount::new(info.user_id, info.basic_id, info.display_name);
        let new = account.clone();
        match self
            .db(move |store| store.add_line_account(&new, agent))
            .await?
        {
            Linked::Done => {}
            Linked::AgentGone => return Err(agents::gone()),
            Linked::Already(_) => {
                return Err(Refused::Invalid(format!(
                    "「{}」已經連結。要更新它的憑證，請到它自己的頁面。",
                    account.name
                )));
            }
        }
        let store = self.store.clone();
        let id = account.channel.clone();
        let running = blocking(&self.store, move |_| Account::new(&store, id)).await?;
        if let Err(error) = self.save_credentials(&account.channel, credentials).await {
            // Without them there is nothing that could be used.
            let gatekeeper = running.gatekeeper.clone();
            blocking(&self.store, move |_| gatekeeper.remove_account()).await?;
            return Err(error);
        }
        lock(&self.accounts).push(running);
        self.accounts_changed.send_replace(());
        Ok(account)
    }

    /// Replaces the credentials of an account, but not with those of another.
    pub async fn update_line(
        &self,
        id: &ChannelId,
        channel_secret: Sensitive<String>,
        access_token: Sensitive<String>,
    ) -> Result<(), Refused> {
        let running = self.account(id)?;
        let key = id.clone();
        let before = self.db(move |store| store.line_account(&key)).await?;
        let mut account = before.ok_or_else(gone)?;
        let (credentials, info) = self.ask_line(channel_secret, access_token).await?;
        if info.user_id != account.user_id {
            return Err(Refused::Invalid(format!(
                "這是另一個官方帳號「{}」的憑證，沒有儲存。要使用它，請新增官方帳號。",
                info.display_name
            )));
        }
        self.save_credentials(id, credentials).await?;
        (account.basic_id, account.name) = (info.basic_id, info.display_name);
        self.db(move |store| store.change_line_account(&account))
            .await?;
        running.changed.send_replace(());
        Ok(())
    }

    /// Stops the work of an account and deletes everything of it except for
    /// the history.
    pub async fn remove_line(&self, id: &ChannelId) -> Result<(), Refused> {
        let account = self.account(id)?;
        let gatekeeper = account.gatekeeper.clone();
        // First, so that the secrets are found again if deleting them fails.
        blocking(&self.store, move |_| gatekeeper.remove_account()).await?;
        account.stop.cancel();
        lock(&self.accounts).retain(|other| other.id != *id);
        self.accounts_changed.send_replace(());
        self.delete_credentials(id).await;
        Ok(())
    }

    async fn ask_line(
        &self,
        channel_secret: Sensitive<String>,
        access_token: Sensitive<String>,
    ) -> Result<(Credentials, BotInfo), Refused> {
        let trimmed = |text: Sensitive<String>| Sensitive::new(text.expose().trim().to_string());
        let (channel_secret, access_token) = (trimmed(channel_secret), trimmed(access_token));
        let secret = channel_secret.expose();
        if secret.len() != 32 || !secret.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Refused::field(
                Field::ChannelSecret,
                "Channel secret 應為 32 個英數字元，請重新複製。",
            ));
        }
        let token = access_token.expose();
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Refused::field(
                Field::AccessToken,
                "Channel access token 的格式不正確，請重新複製。",
            ));
        }
        let info = match self.line_client(access_token.clone()) {
            Ok(client) => client.bot_info().await,
            Err(error) => Err(error),
        }
        .map_err(|error| {
            Refused::invalid(match error {
                ApiError::InvalidToken => {
                    return Refused::field(
                        Field::AccessToken,
                        "LINE 不接受這個 channel access token，沒有儲存。",
                    );
                }
                ApiError::Unreachable | ApiError::NoAnswer => {
                    "連不上 LINE，沒有儲存。請檢查網路後再試一次。"
                }
                _ => "LINE 回報錯誤，沒有儲存。請稍後再試一次。",
            })
        })?;
        let credentials = Credentials {
            channel_secret,
            access_token,
        };
        Ok((credentials, info))
    }

    async fn save_credentials(
        &self,
        id: &ChannelId,
        credentials: Credentials,
    ) -> Result<(), Refused> {
        let id = id.clone();
        self.with_secrets(move |secrets| {
            let secret = SecretName::LineChannelSecret(id.clone());
            secrets.set(&secret, &credentials.channel_secret)?;
            secrets.set(&SecretName::LineAccessToken(id), &credentials.access_token)
        })
        .await
    }

    /// Of a removed account. After a failure the next start tries again.
    async fn delete_credentials(&self, id: &ChannelId) {
        let account = id.clone();
        let deleted = self
            .with_secrets(move |secrets| {
                secrets.delete(&SecretName::LineChannelSecret(account.clone()))?;
                secrets.delete(&SecretName::LineAccessToken(account))
            })
            .await;
        let account = id.clone();
        let noted = match deleted {
            Ok(()) => self
                .db(move |store| store.secrets_deleted(&account))
                .await
                .map_err(Refused::from),
            Err(error) => Err(error),
        };
        if let Err(error) = noted {
            tracing::error!(%error, "the secrets of a removed account could not be deleted yet");
        }
    }

    /// Lets this agent answer the official account. See
    /// [`homepigeon_store::Store::choose_agent`].
    pub async fn answer_with(
        &self,
        id: &ChannelId,
        agent: i64,
        consent: bool,
    ) -> Result<Choice, Refused> {
        let choice = match self.account(id)?.broker() {
            Some(broker) => broker.choose_agent(agent, consent).await?,
            None => {
                let id = id.clone();
                self.db(move |store| store.choose_agent(&id, agent, consent))
                    .await?
            }
        };
        match choice {
            Choice::Gone => Err(agents::gone()),
            choice => Ok(choice),
        }
    }

    /// The names of accounts, except for `id`, whose agents work in the same
    /// directory as `agent`, or in one inside the other.
    pub async fn same_dir(
        &self,
        id: Option<&ChannelId>,
        agent: i64,
    ) -> Result<Vec<String>, Refused> {
        let id = id.cloned();
        let names = self.db(move |store| match store.agent(agent)? {
            Some(agent) => sharing(store, &agent, id.as_ref()),
            None => Ok(Vec::new()),
        });
        Ok(names.await?)
    }

    /// The code is then part of the overview.
    pub async fn start_pairing(&self, id: &ChannelId, replace_owner: bool) -> Result<(), Refused> {
        let account = self.account(id)?;
        let gatekeeper = account.gatekeeper.clone();
        let code = tokio::task::spawn_blocking(move || gatekeeper.start_pairing(replace_owner))
            .await
            .expect("pairing does not panic")
            .map_err(|error| match error {
                StartPairingError::WouldReplaceOwner => {
                    Refused::invalid("已有配對的帳號，請先確認要更換。")
                }
                StartPairingError::Store(error) => Refused::Store(error),
            })?;
        *lock(&account.pairing_code) = Some(code);
        Ok(())
    }

    pub fn cancel_pairing(&self, id: &ChannelId) -> Result<(), Refused> {
        let account = self.account(id)?;
        account.gatekeeper.cancel_pairing();
        *lock(&account.pairing_code) = None;
        Ok(())
    }

    pub async fn unpair(&self, id: &ChannelId) -> Result<(), Refused> {
        let account = self.account(id)?;
        let gatekeeper = account.gatekeeper.clone();
        blocking(&self.store, move |_| gatekeeper.unpair()).await?;
        *lock(&account.pairing_code) = None;
        Ok(())
    }

    pub async fn set_push(&self, id: &ChannelId, push: Push) -> Result<(), Refused> {
        let id = self.account(id)?.id.clone();
        self.db(move |store| store.set_note(&id, Note::Push, push.as_setting()))
            .await?;
        Ok(())
    }

    /// Whether the agent may do everything in this account without asking,
    /// until this is turned off or the owner of the account changes.
    pub async fn set_yolo(&self, id: &ChannelId, on: bool) -> Result<(), Refused> {
        let account = self.account(id)?;
        match account.broker() {
            Some(broker) => broker.set_yolo(on).await?,
            None => {
                let id = id.clone();
                self.db(move |store| store.set_yolo(&id, on)).await?;
            }
        }
        tracing::info!(account = id.as_str(), on, "the yolo mode was set");
        Ok(())
    }

    /// Asks again for everything in this account. Returns `false` if that was
    /// so already.
    pub async fn ask_again(&self, id: &ChannelId) -> Result<bool, Refused> {
        if let Some(broker) = self.account(id)?.broker() {
            return Ok(broker.ask_again().await?);
        }
        let key = id.clone();
        let yolo = self.db(move |store| store.yolo(&key)).await?;
        if yolo {
            self.set_yolo(id, false).await?;
        }
        Ok(yolo)
    }

    /// The owner agrees that LINE stops sending messages of this account to
    /// `current`.
    pub async fn replace_webhook(&self, id: &ChannelId, current: String) -> Result<(), Refused> {
        let link = lock(&self.account(id)?.link).clone();
        if let Some(link) = link {
            link.allow_replacing(current).await?;
        }
        Ok(())
    }

    /// Returns `false` if the request had already been decided or ended.
    pub async fn decide(&self, request: ApprovalId, allow: bool) -> Result<bool, Refused> {
        // Each only decides what is its own.
        for broker in self.brokers() {
            if broker.decide(request.clone(), allow).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Returns `false` if the run had already ended.
    pub async fn stop(&self, run: i64) -> Result<bool, Refused> {
        for broker in self.brokers() {
            if broker.stop(run).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn brokers(&self) -> Vec<Arc<Broker>> {
        let accounts = lock(&self.accounts);
        accounts.iter().filter_map(|a| a.broker()).collect()
    }

    pub(crate) fn account(&self, id: &ChannelId) -> Result<Arc<Account>, Refused> {
        let accounts = lock(&self.accounts);
        let found = accounts.iter().find(|account| account.id == *id);
        found.cloned().ok_or_else(gone)
    }

    /// Reads the credentials again everywhere.
    #[cfg(target_os = "linux")]
    pub(crate) fn restart_accounts(&self) {
        for account in lock(&self.accounts).iter() {
            account.changed.send_replace(());
        }
    }
}

/// Keeping them running.
impl Engine {
    /// What removing an account could not finish.
    pub(crate) async fn delete_leftover_credentials(&self) {
        match self.db(Store::accounts_with_secrets_left).await {
            Ok(accounts) => {
                for id in accounts {
                    self.delete_credentials(&id).await;
                }
            }
            Err(error) => tracing::error!(%error, "removed accounts could not be read"),
        }
    }

    /// Runs all accounts, including those that are added, until `shutdown`.
    pub(crate) async fn serve_accounts(self: &Arc<Self>, shutdown: &CancellationToken) {
        let mut changed = self.accounts_changed.subscribe();
        let mut started = HashSet::new();
        let mut tasks = JoinSet::new();
        while !shutdown.is_cancelled() {
            let accounts = lock(&self.accounts).clone();
            for account in accounts {
                if started.insert(account.id.clone()) {
                    tasks.spawn(self.clone().run_account(account));
                }
            }
            tokio::select! {
                _ = changed.changed() => {}
                () = shutdown.cancelled() => {}
            }
        }
        for account in lock(&self.accounts).iter() {
            account.stop.cancel();
        }
        while tasks.join_next().await.is_some() {}
    }

    /// Until the account is stopped.
    async fn run_account(self: Arc<Self>, account: Arc<Account>) {
        while !account.stop.is_cancelled() {
            // A change from here on is noticed.
            let mut changed = account.changed.subscribe();
            *lock(&account.state) = LineState::Starting;
            let problem = match self.credentials(&account.id).await {
                Err(error) => Some(error.to_string()),
                Ok(credentials) => {
                    let stop = account.stop.child_token();
                    // In a task of its own, so that a crash ends only this.
                    let serving = self
                        .clone()
                        .serve(account.clone(), credentials, stop.clone());
                    let mut serving = tokio::spawn(serving);
                    let result = tokio::select! {
                        result = &mut serving => result,
                        _ = changed.changed() => {
                            stop.cancel();
                            serving.await
                        }
                    };
                    result.unwrap_or_else(|error| {
                        tracing::error!(%error, "an account crashed");
                        Some(CRASHED.into())
                    })
                }
            };
            *lock(&account.broker) = None;
            *lock(&account.link) = None;
            account.webhook.send_replace(LinkState::NoTunnel);
            if let Some(problem) = problem {
                tracing::warn!(
                    account = account.id.as_str(),
                    problem,
                    "an account does not run"
                );
                *lock(&account.state) = LineState::Problem(problem);
                tokio::select! {
                    () = sleep(RETRY) => {}
                    _ = changed.changed() => {}
                    () = account.stop.cancelled() => {}
                }
            }
        }
    }

    async fn credentials(&self, id: &ChannelId) -> Result<Credentials, Refused> {
        let id = id.clone();
        let found = self
            .with_secrets(move |secrets| {
                Ok((
                    secrets.get(&SecretName::LineChannelSecret(id.clone()))?,
                    secrets.get(&SecretName::LineAccessToken(id))?,
                ))
            })
            .await?;
        match found {
            (Some(channel_secret), Some(access_token)) => Ok(Credentials {
                channel_secret,
                access_token,
            }),
            _ => Err(Refused::invalid("找不到 LINE 憑證，請重新設定。")),
        }
    }

    /// Runs until `stop`, or returns the problem.
    async fn serve(
        self: Arc<Self>,
        account: Arc<Account>,
        credentials: Credentials,
        stop: CancellationToken,
    ) -> Option<String> {
        let (Ok(client), Ok(link_client)) = (
            self.line_client(credentials.access_token.clone()),
            self.line_client(credentials.access_token),
        ) else {
            return Some("無法準備連線到 LINE。".into());
        };
        let channel = Arc::new(LineChannel::new(
            account.id.clone(),
            credentials.channel_secret,
            client,
            self.webhooks.clone(),
        ));
        let broker = Arc::new(Broker::new(
            self.store.clone(),
            account.gatekeeper.clone(),
            self.programs.clone(),
            channel.clone(),
            Limits::default(),
        ));
        *lock(&account.broker) = Some(broker.clone());
        *lock(&account.state) = LineState::Running;
        tracing::info!(account = account.id.as_str(), "an account is ready");

        let receive = async {
            let sink = Arc::new(account.gatekeeper.clone());
            let result = channel.run(sink, stop.clone()).await;
            stop.cancel();
            result.err().map(|error| error.to_string())
        };
        let work = async {
            let result = broker.run(stop.clone()).await;
            stop.cancel();
            result.err().map(|error| error.to_string())
        };
        let (receive, work, ()) = tokio::join!(
            receive,
            work,
            self.follow_tunnel(&account, link_client, &stop)
        );
        receive.or(work).map(|error| {
            tracing::error!(error, "an account stopped");
            CRASHED.into()
        })
    }

    /// Tells LINE about the public URL, whenever a tunnel is started.
    async fn follow_tunnel(&self, account: &Account, client: Client, stop: &CancellationToken) {
        let link = Arc::new(WebhookLink::new(
            client,
            self.store.clone(),
            account.id.clone(),
            Pace::default(),
        ));
        *lock(&account.link) = Some(link.clone());
        let mut tunnels = self.tunnel.subscribe();
        while !stop.is_cancelled() {
            let tunnel = tunnels.borrow_and_update().clone();
            account.webhook.send_replace(LinkState::NoTunnel);
            let round = stop.child_token();
            let work = async {
                if let Some(tunnel) = tunnel {
                    tokio::join!(
                        link.run(tunnel, account.webhook.clone(), round.clone()),
                        self.remember_success(account, &round),
                    );
                }
            };
            let next = async {
                tokio::select! {
                    _ = tunnels.changed() => {}
                    () = stop.cancelled() => {}
                }
                round.cancel();
            };
            tokio::join!(work, next);
        }
    }

    async fn remember_success(&self, account: &Account, round: &CancellationToken) {
        let mut state = account.webhook.subscribe();
        let connected = state.wait_for(|state| matches!(state, LinkState::Connected { .. }));
        let connected = tokio::select! {
            result = connected => result.is_ok(),
            () = round.cancelled() => false,
        };
        let id = account.id.clone();
        if connected && let Err(error) = self.db(move |store| store.set_verified(&id)).await {
            tracing::error!(%error, "the finished setup could not be saved");
        }
    }
}

fn gone() -> Refused {
    Refused::invalid("這個官方帳號已經不存在。")
}

fn sharing(
    store: &Store,
    agent: &AgentProfile,
    except: Option<&ChannelId>,
) -> Result<Vec<String>, StoreError> {
    let dir = real(&agent.working_dir);
    let mut names = Vec::new();
    for account in store.line_accounts()? {
        if Some(&account.channel) == except {
            continue;
        }
        if let Some(other) = store.channel_agent(&account.channel)? {
            let other = real(&other.working_dir);
            if dir.starts_with(&other) || other.starts_with(&dir) {
                names.push(account.name);
            }
        }
    }
    Ok(names)
}

/// Follows links, so that the same directory is recognised.
fn real(dir: &Path) -> PathBuf {
    dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf())
}
