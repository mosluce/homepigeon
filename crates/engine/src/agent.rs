//! The agent that the owner chose, and its sign-in.

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use homepigeon_agent_claude::ClaudeAgent;
use homepigeon_agent_codex::CodexAgent;
use homepigeon_core::agent::{
    Agent, AgentError, AgentInfo, ApprovalRequest, Decision, RunHost, RunOutcome, RunRequest,
    SessionId, ToolServer,
};
use homepigeon_store::{Store, StoreError};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{Engine, Refused, blocking, lock, settings::unquote};

const AGENT_KIND: &str = "agent_kind";
/// Marks the conversations of Codex. Those of Claude Code have no mark.
const CODEX: &str = "codex:";
/// Between checks while the owner installs the agent or signs in elsewhere.
const RECHECK: Duration = Duration::from_secs(3);
/// For signing in with a browser.
const SIGN_IN_LIMIT: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentKind {
    Claude,
    Codex,
}

impl AgentKind {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }

    /// As its maker recommends for this system.
    pub fn install_command(self) -> &'static str {
        match (self, cfg!(windows)) {
            (Self::Claude, false) => "curl -fsSL https://claude.ai/install.sh | bash",
            (Self::Claude, true) => "irm https://claude.ai/install.ps1 | iex",
            (Self::Codex, false) => "curl -fsSL https://chatgpt.com/codex/install.sh | sh",
            (Self::Codex, true) => {
                "powershell -ExecutionPolicy ByPass -c \"irm https://chatgpt.com/codex/install.ps1 | iex\""
            }
        }
    }

    /// What the installer asks at its end, if saying yes starts the agent there.
    pub fn install_question(self) -> Option<&'static str> {
        match self {
            Self::Claude => None,
            Self::Codex => Some("Start Codex now?"),
        }
    }

    pub fn install_guide(self) -> &'static str {
        match self {
            Self::Claude => "https://code.claude.com/docs/en/setup",
            Self::Codex => "https://learn.chatgpt.com/docs/codex/cli",
        }
    }

    pub fn sign_in_command(self) -> &'static str {
        match self {
            Self::Claude => "claude auth login",
            Self::Codex => "codex login",
        }
    }

    /// Where the path of its program is saved.
    fn program_setting(self) -> &'static str {
        match self {
            Self::Claude => "agent_program",
            Self::Codex => "codex_program",
        }
    }
}

/// What the settings say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Chosen {
    pub kind: AgentKind,
    /// Set once it worked.
    pub program: Option<String>,
}

impl Chosen {
    pub fn load(store: &Store) -> Result<Option<Self>, StoreError> {
        let kind = match store.setting(AGENT_KIND)? {
            Some(kind) => AgentKind::parse(&kind),
            // Before there was a choice, it was always this one.
            None => store
                .setting(AgentKind::Claude.program_setting())?
                .map(|_| AgentKind::Claude),
        };
        let Some(kind) = kind else { return Ok(None) };
        let program = store.setting(kind.program_setting())?;
        Ok(Some(Self { kind, program }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentState {
    NotChosen,
    Checking,
    Ready(AgentInfo),
    Problem(AgentError),
}

#[derive(Debug, Default)]
pub(crate) enum SignIn {
    #[default]
    Idle,
    Running(CancellationToken),
    /// Ended without a sign-in.
    Failed,
}

/// Looks up the agent for every run, so that changing it needs no restart.
pub struct CurrentAgent {
    store: Arc<Store>,
    approver: PathBuf,
    fake: Option<Arc<dyn Agent>>,
    pub state: watch::Sender<AgentState>,
}

impl CurrentAgent {
    pub fn new(store: Arc<Store>, approver: PathBuf, fake: Option<Arc<dyn Agent>>) -> Self {
        Self {
            store,
            approver,
            fake,
            state: watch::Sender::new(AgentState::Checking),
        }
    }

    /// Without a program, it looks in the usual places.
    fn with(&self, kind: AgentKind, program: Option<PathBuf>) -> Arc<dyn Agent> {
        match (&self.fake, kind) {
            (Some(fake), _) => fake.clone(),
            (None, AgentKind::Claude) => Arc::new(ClaudeAgent::new(program, self.approver.clone())),
            (None, AgentKind::Codex) => Arc::new(CodexAgent::new(program)),
        }
    }

    async fn chosen(&self) -> Option<Chosen> {
        blocking(&self.store, Chosen::load)
            .await
            .inspect_err(|error| tracing::error!(%error, "the agent setting cannot be read"))
            .ok()
            .flatten()
    }

    async fn current(&self) -> Result<(AgentKind, Arc<dyn Agent>), AgentError> {
        let chosen = self.chosen().await.ok_or(AgentError::NotFound)?;
        let program = chosen.program.map(PathBuf::from);
        Ok((chosen.kind, self.with(chosen.kind, program)))
    }

    /// Only if the owner did not choose another agent in the meantime.
    async fn note(&self, kind: AgentKind, state: AgentState) {
        if self.chosen().await.is_some_and(|now| now.kind == kind) {
            self.state.send_replace(state);
        }
    }
}

/// Marks the sessions on their way to the broker.
struct Marking(Arc<dyn RunHost>);

fn mark(session: &SessionId) -> SessionId {
    SessionId::new(format!("{CODEX}{}", session.as_str()))
}

#[async_trait]
impl RunHost for Marking {
    async fn session_started(&self, session: &SessionId, missing: &[ToolServer]) {
        self.0.session_started(&mark(session), missing).await;
    }

    async fn decide(&self, request: ApprovalRequest) -> Decision {
        self.0.decide(request).await
    }
}

#[async_trait]
impl Agent for CurrentAgent {
    async fn probe(&self) -> Result<AgentInfo, AgentError> {
        self.current().await?.1.probe().await
    }

    async fn run(
        &self,
        mut request: RunRequest,
        host: Arc<dyn RunHost>,
        cancel: CancellationToken,
    ) -> Result<RunOutcome, AgentError> {
        let (kind, agent) = self.current().await?;
        let result = match kind {
            AgentKind::Claude => {
                let marked = |id: &SessionId| id.as_str().starts_with(CODEX);
                if request.resume.as_ref().is_some_and(marked) {
                    return Err(AgentError::SessionNotFound);
                }
                agent.run(request, host, cancel).await
            }
            AgentKind::Codex => {
                if let Some(session) = &request.resume {
                    let id = session.as_str().strip_prefix(CODEX);
                    let id = id.ok_or(AgentError::SessionNotFound)?;
                    request.resume = Some(SessionId::new(id));
                }
                let result = agent.run(request, Arc::new(Marking(host)), cancel).await;
                result.map(|outcome| RunOutcome {
                    session: mark(&outcome.session),
                    ..outcome
                })
            }
        };
        // A run tells more reliably than a check whether the agent works.
        match &result {
            Err(
                error
                @ (AgentError::NotFound | AgentError::NotSignedIn | AgentError::TooOld { .. }),
            ) => self.note(kind, AgentState::Problem(error.clone())).await,
            Ok(_) if matches!(*self.state.borrow(), AgentState::Problem(_)) => {
                if let Ok(info) = agent.probe().await {
                    self.note(kind, AgentState::Ready(info)).await;
                }
            }
            _ => {}
        }
        result
    }

    async fn knows(&self, session: &SessionId) -> bool {
        let codex = session.as_str().starts_with(CODEX);
        self.chosen()
            .await
            .is_none_or(|now| codex == (now.kind == AgentKind::Codex))
    }
}

impl Engine {
    /// `None` takes the choice back. Nothing is checked before there is one.
    pub async fn choose_agent(self: &Arc<Self>, kind: Option<AgentKind>) -> Result<(), Refused> {
        self.cancel_sign_in();
        let setting = kind.map_or("", AgentKind::as_str);
        self.db(move |store| store.set_setting(AGENT_KIND, setting))
            .await?;
        self.agent.state.send_replace(match kind {
            Some(_) => AgentState::Checking,
            None => AgentState::NotChosen,
        });
        self.check_agent_soon();
        Ok(())
    }

    /// Checks again without waiting for the result.
    pub fn check_agent_soon(self: &Arc<Self>) {
        let engine = self.clone();
        tokio::spawn(async move {
            if let Err(error) = engine.check_agent().await {
                tracing::error!(%error, "the agent could not be checked");
            }
        });
    }

    /// Checks the agent that is set, or looks for it if it is gone.
    pub async fn check_agent(&self) -> Result<(), Refused> {
        let mut last = self.agent_check.lock().await;
        self.agent.state.send_replace(AgentState::Checking);
        let result = self.look_at_agent().await;
        *last = Some(Instant::now());
        result
    }

    async fn look_at_agent(&self) -> Result<(), Refused> {
        let Some(Chosen { kind, program }) = self.db(Chosen::load).await? else {
            self.agent.state.send_replace(AgentState::NotChosen);
            return Ok(());
        };
        let agent = self.agent.with(kind, program.clone().map(PathBuf::from));
        let state = match agent.probe().await {
            Err(AgentError::NotFound) if program.is_some() => {
                self.agent.with(kind, None).probe().await
            }
            result => result,
        };
        let state = match state {
            Ok(info) => {
                self.forget_failed_sign_in();
                let found = info.program.to_string_lossy().into_owned();
                if program.as_ref() != Some(&found) {
                    self.db(move |store| store.set_setting(kind.program_setting(), &found))
                        .await?;
                }
                AgentState::Ready(info)
            }
            Err(error) => AgentState::Problem(error),
        };
        self.agent.note(kind, state).await;
        Ok(())
    }

    /// While the owner looks at a page that asks them to install the agent or
    /// to sign in, notices when that is done.
    pub fn watch_agent(self: &Arc<Self>) {
        let waiting = matches!(
            &*self.agent.state.borrow(),
            AgentState::Problem(
                AgentError::NotFound | AgentError::NotSignedIn | AgentError::TooOld { .. }
            )
        );
        if !waiting {
            return;
        }
        let engine = self.clone();
        tokio::spawn(async move {
            let Ok(mut last) = engine.agent_check.try_lock() else {
                return;
            };
            if last.is_some_and(|last| last.elapsed() < RECHECK) {
                return;
            }
            if let Err(error) = engine.look_at_agent().await {
                tracing::error!(%error, "the agent could not be checked");
            }
            *last = Some(Instant::now());
        });
    }

    /// Uses this program from now on if it works.
    pub async fn set_agent(&self, program: &str) -> Result<(), Refused> {
        let program = PathBuf::from(unquote(program));
        if !program.is_absolute() {
            return Err(Refused::invalid("請填入完整的絕對路徑。"));
        }
        let Some(Chosen { kind, .. }) = self.db(Chosen::load).await? else {
            return Err(Refused::invalid("請先選擇 agent。"));
        };
        let _checking = self.agent_check.lock().await;
        let info = self
            .agent
            .with(kind, Some(program))
            .probe()
            .await
            .map_err(|error| Refused::Invalid(homepigeon_broker::agent_error(&error)))?;
        let found = info.program.to_string_lossy().into_owned();
        self.db(move |store| store.set_setting(kind.program_setting(), &found))
            .await?;
        self.agent.note(kind, AgentState::Ready(info)).await;
        Ok(())
    }

    /// Starts the agent's own sign-in, which opens a browser. Nothing that it
    /// says is read.
    pub async fn start_sign_in(self: &Arc<Self>) -> Result<(), Refused> {
        let (kind, agent) = self
            .agent
            .current()
            .await
            .map_err(|_| Refused::invalid("請先選擇 agent。"))?;
        let cancel = CancellationToken::new();
        {
            let mut sign_in = lock(&self.sign_in);
            if matches!(*sign_in, SignIn::Running(_)) {
                return Ok(());
            }
            *sign_in = SignIn::Running(cancel.clone());
        }
        let engine = self.clone();
        tokio::spawn(async move {
            let limit = tokio::spawn({
                let cancel = cancel.clone();
                async move {
                    tokio::time::sleep(SIGN_IN_LIMIT).await;
                    cancel.cancel();
                }
            });
            let result = agent.sign_in(cancel.clone()).await;
            limit.abort();
            tracing::info!(
                agent = kind.as_str(),
                done = result.is_ok(),
                "the sign-in ended"
            );
            // Also after a failure, since the owner may have signed in elsewhere.
            if let Err(error) = engine.check_agent().await {
                tracing::error!(%error, "the agent could not be checked");
            }
            let mut sign_in = lock(&engine.sign_in);
            // Taken back means that the owner knows, or that another one runs.
            if matches!(&*sign_in, SignIn::Running(token) if *token == cancel) {
                *sign_in = match result {
                    Ok(()) => SignIn::Idle,
                    Err(_) => SignIn::Failed,
                };
            }
        });
        Ok(())
    }

    fn forget_failed_sign_in(&self) {
        let mut sign_in = lock(&self.sign_in);
        if matches!(*sign_in, SignIn::Failed) {
            *sign_in = SignIn::Idle;
        }
    }

    pub fn cancel_sign_in(&self) {
        if let SignIn::Running(cancel) = std::mem::take(&mut *lock(&self.sign_in)) {
            cancel.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_used_claude_code_before_there_was_a_choice_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(Chosen::load(&store).unwrap(), None);
        store.set_setting("agent_program", "/bin/claude").unwrap();
        let chosen = |kind, program: Option<&str>| {
            Some(Chosen {
                kind,
                program: program.map(str::to_string),
            })
        };
        let claude = chosen(AgentKind::Claude, Some("/bin/claude"));
        assert_eq!(Chosen::load(&store).unwrap(), claude);
        // Each agent keeps its own program.
        store.set_setting(AGENT_KIND, "codex").unwrap();
        assert_eq!(
            Chosen::load(&store).unwrap(),
            chosen(AgentKind::Codex, None)
        );
        store.set_setting(AGENT_KIND, "claude").unwrap();
        assert_eq!(Chosen::load(&store).unwrap(), claude);
        store.set_setting(AGENT_KIND, "").unwrap();
        assert_eq!(Chosen::load(&store).unwrap(), None);
    }
}
