//! Everything the console shows about the current state.

use std::net::SocketAddr;

use homepigeon_core::channel::ChannelId;
use homepigeon_store::{AgentProfile, PendingApproval, RunRecord};

use crate::{
    AgentKind, Download, Engine, Environment, LineOverview, Platform, PublicSettings, PublicState,
    Refused, environment::CONFIRMED, lock, platform::active_kind,
};

/// The steps of the setup, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Agent,
    Environment,
    WorkingDir,
    Line,
    Public,
    Pairing,
}

pub struct Overview {
    pub environment: Environment,
    /// The owner has seen it.
    pub environment_confirmed: bool,
    pub platforms: [Platform; 2],
    /// The kind that the setup is about.
    pub agent_kind: Option<AgentKind>,
    pub agents: Vec<AgentProfile>,
    /// The oldest first.
    pub accounts: Vec<LineOverview>,
    pub no_keychain: bool,
    /// Where the webhooks can be reached on this computer.
    pub listening: Option<SocketAddr>,
    pub public: PublicSettings,
    pub public_state: PublicState,
    pub download: Download,
    /// At most one for each account.
    pub running: Vec<RunRecord>,
    pub approvals: Vec<PendingApproval>,
}

impl Overview {
    pub fn account(&self, id: &ChannelId) -> Option<&LineOverview> {
        self.accounts
            .iter()
            .find(|line| line.account.channel == *id)
    }

    /// The account that the setup is about: the one that has come furthest.
    pub fn setup_account(&self) -> Option<&LineOverview> {
        let verified = self.accounts.iter().find(|line| line.account.verified);
        verified.or(self.accounts.first())
    }

    /// Of the kind that the setup is about.
    pub fn platform(&self) -> Option<&Platform> {
        self.agent_kind.map(|kind| &self.platforms[kind as usize])
    }

    /// The first step that is not finished, until one account can be used.
    /// Only what the owner has to do counts, so a short interruption does not
    /// start the setup again.
    pub fn next_step(&self) -> Option<Step> {
        if self.public.kind.is_some() && self.accounts.iter().any(LineOverview::is_done) {
            return None;
        }
        let verified = self
            .setup_account()
            .is_some_and(|line| line.account.verified);
        [
            (Step::Agent, self.agent_kind.is_some()),
            (
                Step::Environment,
                (self.environment_confirmed || !self.agents.is_empty())
                    && self.platform().is_some_and(|p| p.program.is_some()),
            ),
            (Step::WorkingDir, !self.agents.is_empty()),
            (Step::Line, !self.accounts.is_empty()),
            (Step::Public, self.public.kind.is_some() && verified),
            (Step::Pairing, false),
        ]
        .into_iter()
        .find_map(|(step, done)| (!done).then_some(step))
    }

    /// Whether the owner is still in the first setup. Pairing ends it. What is
    /// missing after a later change, such as LINE reaching a new URL, is
    /// trouble with that setting and does not lead through the setup again.
    pub fn in_setup(&self) -> bool {
        !self.accounts.iter().any(|line| line.paired) && self.next_step().is_some()
    }
}

impl Engine {
    pub async fn overview(&self) -> Result<Overview, Refused> {
        let public = self.public_settings().await?;
        let programs = self.programs.clone();
        let mut overview = self
            .db(move |store| {
                let accounts = store.line_accounts()?;
                Ok(Overview {
                    environment: Environment::default(),
                    environment_confirmed: store.setting(CONFIRMED)?.is_some(),
                    platforms: [
                        programs.of(AgentKind::Claude).show(store)?,
                        programs.of(AgentKind::Codex).show(store)?,
                    ],
                    agent_kind: active_kind(store)?,
                    agents: store.agents()?,
                    accounts: accounts
                        .into_iter()
                        .map(|account| LineOverview::read(store, account))
                        .collect::<Result<_, _>>()?,
                    no_keychain: false,
                    listening: None,
                    public,
                    public_state: PublicState::NotConfigured,
                    download: Download::Idle,
                    running: store.running_runs()?,
                    approvals: store.all_pending_approvals()?,
                })
            })
            .await?;
        overview.environment = lock(&self.environment).clone();
        overview.no_keychain = *lock(&self.no_keychain);
        overview.listening = *lock(&self.listening);
        overview.public_state = self.public_state();
        overview.download = self.download_state();
        for line in &mut overview.accounts {
            // It may have been removed in the meantime.
            if let Ok(account) = self.account(&line.account.channel) {
                line.complete(&account).await?;
            }
        }
        Ok(overview)
    }
}
