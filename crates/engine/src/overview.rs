//! Everything the console shows about the current state.

use homepigeon_broker::{PUSH, PUSH_QUOTA_EXHAUSTED, Push};
use homepigeon_channel_line::link::REPLACED_WEBHOOK;
use homepigeon_core::{channel::ChannelId, sensitive::Sensitive};
use homepigeon_store::{AgentProfile, PairingStatus, PendingApproval, RunRecord};

use crate::{
    AgentKind, Download, Engine, Environment, LINE_ACCOUNT, LINE_CHANNEL, LINK_VERIFIED,
    LineAccount, LineState, Platform, PublicSettings, PublicState, Refused, YES,
    agents::dir_exists, environment::CONFIRMED, lock, platform::active_kind,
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
    /// The kind that answers, or that the owner chose in the setup.
    pub agent_kind: Option<AgentKind>,
    /// The one that answers.
    pub agent: Option<AgentProfile>,
    pub agents: Vec<AgentProfile>,
    pub working_dir_exists: bool,
    pub account: Option<LineAccount>,
    pub no_keychain: bool,
    pub line: LineState,
    pub public: PublicSettings,
    pub public_state: PublicState,
    pub download: Download,
    /// The webhook of another service that the owner replaced.
    pub replaced_webhook: Option<String>,
    /// LINE has reached this computer with the current settings.
    pub verified: bool,
    pub paired: bool,
    pub pairing: PairingStatus,
    /// Only while it can be used.
    pub pairing_code: Option<Sensitive<String>>,
    pub push: Push,
    pub push_quota_exhausted: bool,
    pub running: Option<RunRecord>,
    pub queued: u32,
    pub approvals: Vec<PendingApproval>,
}

impl Overview {
    /// Of the kind that answers.
    pub fn platform(&self) -> Option<&Platform> {
        self.agent_kind.map(|kind| &self.platforms[kind as usize])
    }

    /// The first step that is not finished. Only what the owner has to do
    /// counts, so a short interruption does not start the setup again.
    pub fn next_step(&self) -> Option<Step> {
        [
            (Step::Agent, self.agent_kind.is_some()),
            (
                Step::Environment,
                (self.environment_confirmed || self.agent.is_some())
                    && self.platform().is_some_and(|p| p.program.is_some()),
            ),
            (Step::WorkingDir, self.agent.is_some()),
            (Step::Line, self.account.is_some()),
            (Step::Public, self.public.kind.is_some() && self.verified),
            (Step::Pairing, self.paired),
        ]
        .into_iter()
        .find_map(|(step, done)| (!done).then_some(step))
    }
}

impl Engine {
    pub async fn overview(&self) -> Result<Overview, Refused> {
        let public = self.public_settings().await?;
        let programs = self.programs.clone();
        let mut overview = self
            .db(move |store| {
                let agent = store.channel_agent(&ChannelId::new(LINE_CHANNEL))?;
                Ok(Overview {
                    environment: Environment::default(),
                    environment_confirmed: store.setting(CONFIRMED)?.is_some(),
                    platforms: [
                        programs.of(AgentKind::Claude).show(store)?,
                        programs.of(AgentKind::Codex).show(store)?,
                    ],
                    agent_kind: active_kind(store)?,
                    working_dir_exists: agent.as_ref().is_some_and(dir_exists),
                    agent,
                    agents: store.agents()?,
                    account: store
                        .setting(LINE_ACCOUNT)?
                        .as_deref()
                        .and_then(LineAccount::parse),
                    no_keychain: false,
                    line: LineState::NotConfigured,
                    public,
                    public_state: PublicState::NotConfigured,
                    download: Download::Idle,
                    replaced_webhook: store.setting(REPLACED_WEBHOOK)?,
                    verified: store.setting(LINK_VERIFIED)?.as_deref() == Some(YES),
                    paired: false,
                    pairing: PairingStatus::Idle,
                    pairing_code: None,
                    push: Push::from_setting(store.setting(PUSH)?.as_deref()),
                    push_quota_exhausted: store
                        .setting(PUSH_QUOTA_EXHAUSTED)?
                        .is_some_and(|since| !since.is_empty()),
                    running: store.running_run()?,
                    queued: store.workload()?.queued,
                    approvals: store.pending_approvals()?,
                })
            })
            .await?;
        overview.environment = lock(&self.environment).clone();
        overview.no_keychain = *lock(&self.no_keychain);
        overview.line = self.line.borrow().clone();
        overview.public_state = self.public_state();
        overview.download = self.download_state();
        overview.paired = self.gatekeeper.owner().borrow().is_some();
        overview.pairing = self.gatekeeper.pairing_status();
        if matches!(overview.pairing, PairingStatus::Waiting { .. }) {
            overview.pairing_code = lock(&self.pairing_code).clone();
        }
        Ok(overview)
    }
}
