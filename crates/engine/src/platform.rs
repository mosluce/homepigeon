//! The agent programs on this computer, each with its own sign-in. All agents
//! of the same kind share one.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use homepigeon_agent_claude::ClaudeAgent;
use homepigeon_agent_codex::CodexAgent;
use homepigeon_core::agent::{
    Agent, AgentError, AgentInfo, NoSandbox, Platforms, RunHost, RunOutcome, RunRequest,
};
use homepigeon_store::{Store, StoreError};
use tokio_util::sync::CancellationToken;

use crate::{Engine, Refused, blocking, lock, scope, settings::unquote};

/// What the setup is about, before there is an agent.
pub(crate) const AGENT_KIND: &str = "agent_kind";
/// Between checks while the owner installs a program or signs in elsewhere.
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

/// The kind that the setup is about: the one that answers in the first account,
/// or that will, or that the owner chose.
pub(crate) fn active_kind(store: &Store) -> Result<Option<AgentKind>, StoreError> {
    let answers = match store.line_accounts()?.first() {
        Some(account) => store.channel_agent(&account.channel)?,
        None => store.agents()?.into_iter().next(),
    };
    let kind = match answers {
        Some(agent) => Some(agent.kind),
        None => store.setting(AGENT_KIND)?,
    };
    Ok(kind.as_deref().and_then(AgentKind::parse))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentState {
    Checking,
    Ready(AgentInfo),
    Problem(AgentError),
}

/// One of the programs, for showing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Platform {
    pub kind: AgentKind,
    /// The owner chose it at some time. Others are never run, so there is
    /// nothing to say about them.
    pub used: bool,
    pub state: AgentState,
    /// Whether its agents can use the sandbox, as tried on this computer.
    pub sandbox: Option<Result<(), NoSandbox>>,
    /// Set once it worked.
    pub program: Option<String>,
    pub signing_in: bool,
    pub sign_in_failed: bool,
}

#[derive(Debug, Default)]
enum SignIn {
    #[default]
    Idle,
    Running(CancellationToken),
    /// Ended without a sign-in.
    Failed,
}

pub(crate) struct Program {
    kind: AgentKind,
    store: Arc<Store>,
    approver: PathBuf,
    /// Where homepigeon keeps its data.
    data: PathBuf,
    fake: Option<Arc<dyn Agent>>,
    state: Mutex<AgentState>,
    sandbox: Mutex<Option<Result<(), NoSandbox>>>,
    /// Held during a check, with the time when the last one ended.
    checked: tokio::sync::Mutex<Option<Instant>>,
    sign_in: Mutex<SignIn>,
    /// The owner wants to use it, but no setting says so yet.
    added: AtomicBool,
}

impl Program {
    /// Without a path, it looks in the usual places.
    fn at(&self, path: Option<PathBuf>) -> Arc<dyn Agent> {
        match (&self.fake, self.kind) {
            (Some(fake), _) => fake.clone(),
            (None, AgentKind::Claude) => Arc::new(ClaudeAgent::new(path, self.approver.clone())),
            (None, AgentKind::Codex) => Arc::new(CodexAgent::new(path)),
        }
    }

    async fn path(&self) -> Result<Option<String>, StoreError> {
        let setting = self.kind.program_setting();
        blocking(&self.store, move |store| store.setting(setting)).await
    }

    async fn save_path(&self, info: &AgentInfo) -> Result<(), StoreError> {
        let setting = self.kind.program_setting();
        let path = info.program.to_string_lossy().into_owned();
        blocking(&self.store, move |store| store.set_setting(setting, &path)).await
    }

    /// Looks it up every time, so that changing it needs no restart.
    async fn current(&self) -> Arc<dyn Agent> {
        let path = self
            .path()
            .await
            .inspect_err(|error| tracing::error!(%error, "the agent setting cannot be read"))
            .ok()
            .flatten();
        self.at(path.map(PathBuf::from))
    }

    fn note(&self, state: AgentState) {
        *lock(&self.state) = state;
    }

    pub fn is_ready(&self) -> bool {
        matches!(*lock(&self.state), AgentState::Ready(_))
    }

    fn is_used(&self, store: &Store) -> Result<bool, StoreError> {
        let kind = self.kind.as_str();
        Ok(self.added.load(Ordering::Relaxed)
            || store.setting(self.kind.program_setting())?.is_some()
            || store.setting(AGENT_KIND)?.as_deref() == Some(kind)
            || store.agents()?.iter().any(|agent| agent.kind == kind))
    }

    pub fn show(&self, store: &Store) -> Result<Platform, StoreError> {
        let state = lock(&self.state).clone();
        let signed_out = state == AgentState::Problem(AgentError::NotSignedIn);
        let sign_in = lock(&self.sign_in);
        Ok(Platform {
            kind: self.kind,
            used: self.is_used(store)?,
            program: store.setting(self.kind.program_setting())?,
            signing_in: signed_out && matches!(*sign_in, SignIn::Running(_)),
            sign_in_failed: signed_out && matches!(*sign_in, SignIn::Failed),
            sandbox: *lock(&self.sandbox),
            state,
        })
    }

    /// Checks the program that is set, or looks for it if it is gone.
    async fn check(&self) -> Result<(), Refused> {
        let mut checked = self.checked.lock().await;
        self.note(AgentState::Checking);
        *lock(&self.sandbox) = None;
        let result = self.look().await;
        *checked = Some(Instant::now());
        result
    }

    async fn check_if_used(self: Arc<Self>) {
        let program = self.clone();
        let result = match blocking(&self.store, move |store| program.is_used(store)).await {
            Ok(true) => self.check().await,
            Ok(false) => Ok(()),
            Err(error) => Err(error.into()),
        };
        if let Err(error) = result {
            tracing::error!(%error, "the agent could not be checked");
        }
    }

    async fn look(&self) -> Result<(), Refused> {
        let path = self.path().await?;
        let state = match self.at(path.clone().map(PathBuf::from)).probe().await {
            Err(AgentError::NotFound) if path.is_some() => self.at(None).probe().await,
            result => result,
        };
        let is_there = matches!(state, Ok(_) | Err(AgentError::NotSignedIn));
        if is_there && lock(&self.sandbox).is_none() {
            // Why it does not work is kept for whoever looks.
            let _ = self.try_sandbox().await;
        }
        self.note(match state {
            Ok(info) => {
                self.forget_failed_sign_in();
                if path.as_deref() != info.program.to_str() {
                    self.save_path(&info).await?;
                }
                AgentState::Ready(info)
            }
            Err(error) => AgentState::Problem(error),
        });
        Ok(())
    }

    /// Tries it right now.
    pub async fn try_sandbox(&self) -> Result<(), AgentError> {
        let result = self.current().await.check_sandbox().await;
        self.note_sandbox(&result);
        result
    }

    fn note_sandbox<T>(&self, result: &Result<T, AgentError>) {
        let known = match result {
            Ok(_) => Ok(()),
            Err(AgentError::NoSandbox(why)) => Err(*why),
            // Something else went wrong, which says nothing about it.
            Err(_) => return,
        };
        *lock(&self.sandbox) = Some(known);
    }

    /// Checks again if the owner may have solved the problem elsewhere.
    fn watch(self: &Arc<Self>) {
        let waiting = matches!(
            &*lock(&self.state),
            AgentState::Problem(
                AgentError::NotFound | AgentError::NotSignedIn | AgentError::TooOld { .. }
            )
        );
        if !waiting {
            return;
        }
        let program = self.clone();
        tokio::spawn(async move {
            let Ok(mut checked) = program.checked.try_lock() else {
                return;
            };
            if checked.is_some_and(|last| last.elapsed() < RECHECK) {
                return;
            }
            let this = program.clone();
            let result = match blocking(&program.store, move |store| this.is_used(store)).await {
                Ok(true) => program.look().await,
                Ok(false) => return,
                Err(error) => Err(error.into()),
            };
            if let Err(error) = result {
                tracing::error!(%error, "the agent could not be checked");
            }
            *checked = Some(Instant::now());
        });
    }

    fn start_sign_in(self: &Arc<Self>) {
        let cancel = CancellationToken::new();
        {
            let mut sign_in = lock(&self.sign_in);
            if matches!(*sign_in, SignIn::Running(_)) {
                return;
            }
            *sign_in = SignIn::Running(cancel.clone());
        }
        let program = self.clone();
        tokio::spawn(async move {
            let limit = tokio::spawn({
                let cancel = cancel.clone();
                async move {
                    tokio::time::sleep(SIGN_IN_LIMIT).await;
                    cancel.cancel();
                }
            });
            let result = program.current().await.sign_in(cancel.clone()).await;
            limit.abort();
            tracing::info!(
                agent = program.kind.as_str(),
                done = result.is_ok(),
                "the sign-in ended"
            );
            // Also after a failure, since the owner may have signed in elsewhere.
            if let Err(error) = program.check().await {
                tracing::error!(%error, "the agent could not be checked");
            }
            let mut sign_in = lock(&program.sign_in);
            // Taken back means that the owner knows, or that another one runs.
            if matches!(&*sign_in, SignIn::Running(token) if *token == cancel) {
                *sign_in = match result {
                    Ok(()) => SignIn::Idle,
                    Err(_) => SignIn::Failed,
                };
            }
        });
    }

    fn forget_failed_sign_in(&self) {
        let mut sign_in = lock(&self.sign_in);
        if matches!(*sign_in, SignIn::Failed) {
            *sign_in = SignIn::Idle;
        }
    }

    fn cancel_sign_in(&self) {
        if let SignIn::Running(cancel) = std::mem::take(&mut *lock(&self.sign_in)) {
            cancel.cancel();
        }
    }
}

#[async_trait]
impl Agent for Program {
    async fn probe(&self) -> Result<AgentInfo, AgentError> {
        self.current().await.probe().await
    }

    async fn check_sandbox(&self) -> Result<(), AgentError> {
        self.current().await.check_sandbox().await
    }

    async fn run(
        &self,
        mut request: RunRequest,
        host: Arc<dyn RunHost>,
        cancel: CancellationToken,
    ) -> Result<RunOutcome, AgentError> {
        scope::confirm(&mut request, &self.data).await?;
        let agent = self.current().await;
        let sandboxed = request.sandbox.is_some();
        let result = agent.run(request, host, cancel).await;
        if sandboxed {
            self.note_sandbox(&result);
        }
        // A run tells more reliably than a check whether the agent works.
        match &result {
            Err(
                error
                @ (AgentError::NotFound | AgentError::NotSignedIn | AgentError::TooOld { .. }),
            ) => self.note(AgentState::Problem(error.clone())),
            Ok(_) if matches!(*lock(&self.state), AgentState::Problem(_)) => {
                if let Ok(info) = agent.probe().await {
                    self.note(AgentState::Ready(info));
                }
            }
            _ => {}
        }
        result
    }
}

/// In the order of [`AgentKind::ALL`].
pub(crate) struct Programs([Arc<Program>; 2]);

impl Programs {
    pub fn new(
        store: &Arc<Store>,
        approver: &Path,
        data: &Path,
        fakes: Option<[Arc<dyn Agent>; 2]>,
    ) -> Self {
        Self(AgentKind::ALL.map(|kind| {
            Arc::new(Program {
                kind,
                store: store.clone(),
                approver: approver.into(),
                data: data.into(),
                fake: fakes.as_ref().map(|fakes| fakes[kind as usize].clone()),
                state: Mutex::new(AgentState::Checking),
                sandbox: Mutex::default(),
                checked: tokio::sync::Mutex::default(),
                sign_in: Mutex::default(),
                added: AtomicBool::new(false),
            })
        }))
    }

    pub fn of(&self, kind: AgentKind) -> &Arc<Program> {
        &self.0[kind as usize]
    }
}

impl Platforms for Programs {
    fn get(&self, kind: &str) -> Option<Arc<dyn Agent>> {
        Some(self.of(AgentKind::parse(kind)?).clone())
    }
}

impl Engine {
    /// The first step of the setup. `None` takes the choice back. Nothing is
    /// checked before there is one.
    pub async fn choose_agent(&self, kind: Option<AgentKind>) -> Result<(), Refused> {
        if !self.db(Store::agents).await?.is_empty() {
            return Err(Refused::invalid("已經有 agent，請在設定新增或更換。"));
        }
        if let Some(before) = self.db(active_kind).await?
            && kind != Some(before)
        {
            self.programs.of(before).cancel_sign_in();
        }
        let setting = kind.map_or("", AgentKind::as_str);
        self.db(move |store| store.set_setting(AGENT_KIND, setting))
            .await?;
        if let Some(kind) = kind {
            self.check_soon(kind);
        }
        Ok(())
    }

    /// Checks again without waiting for the result.
    pub(crate) fn check_soon(&self, kind: AgentKind) {
        let program = self.programs.of(kind);
        program.note(AgentState::Checking);
        tokio::spawn(program.clone().check_if_used());
    }

    /// Checks everything that the owner uses.
    pub(crate) async fn check_platforms(&self) {
        let [claude, codex] = self.programs.0.clone();
        tokio::join!(claude.check_if_used(), codex.check_if_used());
    }

    /// Checks the program again. From then on it counts as used.
    pub fn check_platform(&self, kind: AgentKind) {
        self.programs.of(kind).added.store(true, Ordering::Relaxed);
        self.check_soon(kind);
    }

    /// While the owner looks at a page that asks them to install a program or
    /// to sign in, notices when that is done.
    pub fn watch_platforms(&self) {
        for program in &self.programs.0 {
            program.watch();
        }
    }

    /// Uses this program from now on if it works.
    pub async fn set_program(&self, kind: AgentKind, path: &str) -> Result<(), Refused> {
        let path = PathBuf::from(unquote(path));
        if !path.is_absolute() {
            return Err(Refused::invalid("請填入完整的絕對路徑。"));
        }
        let program = self.programs.of(kind);
        let _checking = program.checked.lock().await;
        let info = program
            .at(Some(path))
            .probe()
            .await
            .map_err(|error| Refused::Invalid(homepigeon_broker::agent_error(&error)))?;
        program.save_path(&info).await?;
        let _ = program.try_sandbox().await;
        program.note(AgentState::Ready(info));
        Ok(())
    }

    /// Starts the program's own sign-in, which opens a browser. Nothing that
    /// it says is read.
    pub async fn start_sign_in(&self, kind: AgentKind) -> Result<(), Refused> {
        let program = self.programs.of(kind).clone();
        let this = program.clone();
        if !self.db(move |store| this.is_used(store)).await? {
            return Err(Refused::invalid("請先選擇或加入這個平台。"));
        }
        program.start_sign_in();
        Ok(())
    }

    pub fn cancel_sign_in(&self, kind: AgentKind) {
        self.programs.of(kind).cancel_sign_in();
    }

    /// Whether the program works that the setup is about.
    pub(crate) async fn is_agent_ready(&self) -> Result<bool, Refused> {
        let kind = self.db(active_kind).await?;
        Ok(kind.is_some_and(|kind| self.programs.of(kind).is_ready()))
    }
}
