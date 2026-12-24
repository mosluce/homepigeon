//! Everything the console shows about the current state.

use homepigeon_broker::{PUSH, PUSH_QUOTA_EXHAUSTED, Push, WORKING_DIR};
use homepigeon_channel_line::link::REPLACED_WEBHOOK;
use homepigeon_core::{agent::AgentError, sensitive::Sensitive};
use homepigeon_store::{PairingStatus, PendingApproval, RunRecord};

use crate::{
    AgentKind, AgentState, Download, Engine, Environment, LINE_ACCOUNT, LINK_VERIFIED, LineAccount,
    LineState, PublicSettings, PublicState, Refused, YES,
    agent::{Chosen, SignIn},
    environment::CONFIRMED,
    lock,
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
    /// The owner has seen it, or used a version that did not show it.
    pub environment_confirmed: bool,
    pub agent_kind: Option<AgentKind>,
    pub agent: AgentState,
    /// Set once the agent worked.
    pub agent_program: Option<String>,
    pub signing_in: bool,
    pub sign_in_failed: bool,
    pub working_dir: Option<String>,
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
    /// The first step that is not finished. Only what the owner has to do
    /// counts, so a short interruption does not start the setup again.
    pub fn next_step(&self) -> Option<Step> {
        [
            (Step::Agent, self.agent_kind.is_some()),
            (
                Step::Environment,
                self.environment_confirmed && self.agent_program.is_some(),
            ),
            (Step::WorkingDir, self.working_dir.is_some()),
            (Step::Line, self.account.is_some()),
            (Step::Public, self.public.kind.is_some() && self.verified),
            (Step::Pairing, self.paired),
        ]
        .into_iter()
        .find_map(|(step, done)| (!done).then_some(step))
    }

    /// Whether the owner is still in the first setup. Pairing ends it. What is
    /// missing after a later change, such as LINE reaching a new URL, is
    /// trouble with that setting and does not lead through the setup again.
    pub fn in_setup(&self) -> bool {
        !self.paired && self.next_step().is_some()
    }
}

impl Engine {
    pub async fn overview(&self) -> Result<Overview, Refused> {
        let public = self.public_settings().await?;
        let mut overview = self
            .db(move |store| {
                let working_dir = store.setting(WORKING_DIR)?;
                let (agent_kind, agent_program) = match Chosen::load(store)? {
                    Some(chosen) => (Some(chosen.kind), chosen.program),
                    None => (None, None),
                };
                Ok(Overview {
                    environment: Environment::default(),
                    environment_confirmed: working_dir.is_some()
                        || store.setting(CONFIRMED)?.is_some(),
                    agent_kind,
                    agent: AgentState::Checking,
                    agent_program,
                    signing_in: false,
                    sign_in_failed: false,
                    working_dir_exists: working_dir
                        .as_ref()
                        .is_some_and(|dir| std::path::Path::new(dir).is_dir()),
                    working_dir,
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
        overview.agent = self.agent.state.borrow().clone();
        let signed_out = overview.agent == AgentState::Problem(AgentError::NotSignedIn);
        match &*lock(&self.sign_in) {
            SignIn::Running(_) => overview.signing_in = signed_out,
            SignIn::Failed => overview.sign_in_failed = signed_out,
            SignIn::Idle => {}
        }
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
