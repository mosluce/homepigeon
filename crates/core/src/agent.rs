//! Agent command line programs such as Claude Code and Codex.

use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::{id, sensitive::Sensitive};

id!(
    /// A conversation, as identified by the agent.
    SessionId
);
id!(
    /// One permission request. Must be unguessable.
    ApprovalId
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentInfo {
    pub program: PathBuf,
    pub version: String,
}

#[derive(Debug, Clone)]
pub struct RunRequest {
    pub prompt: Sensitive<String>,
    pub working_dir: PathBuf,
    /// The conversation to continue, or `None` to start a new one.
    pub resume: Option<SessionId>,
    /// Without it, the agent sees as much as its owner.
    pub sandbox: Option<Confinement>,
}

/// What an agent in the sandbox sees besides its working directory, which it
/// may also change. All paths must be real, without links.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Confinement {
    pub folders: Vec<SharedFolder>,
    /// Never visible, even inside a directory that is.
    pub hidden: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedFolder {
    pub path: PathBuf,
    pub writable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    pub session: SessionId,
    pub reply: Sensitive<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub id: ApprovalId,
    pub tool: String,
    /// The exact tool input as JSON, which is what runs if approved.
    pub input: Sensitive<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
    /// Nobody answered in time. The action must not run.
    TimedOut,
}

impl Decision {
    pub fn is_allowed(self) -> bool {
        matches!(self, Self::Allow)
    }
}

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum AgentError {
    #[error("the agent program was not found")]
    NotFound,
    #[error("the agent version {found} is older than the required {required}")]
    TooOld { found: String, required: String },
    #[error("the agent is not signed in")]
    NotSignedIn,
    #[error("the session to continue no longer exists")]
    SessionNotFound,
    #[error("the run was stopped")]
    Cancelled,
    /// The agent was not started.
    #[error("the sandbox cannot be used: {0:?}")]
    NoSandbox(NoSandbox),
    /// It is gone, or leads somewhere else, or must not be shown any more.
    /// The agent was not started.
    #[error("a directory of the agent is not where it was")]
    FolderMoved(PathBuf),
    /// The reason is for the owner only, since it can quote the conversation.
    #[error("the agent failed")]
    Failed(Sensitive<String>),
}

/// Why a program cannot be kept in the sandbox on this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoSandbox {
    /// Not on this operating system, or not for this agent.
    Unsupported,
    /// Bubblewrap is missing.
    NotInstalled,
    /// The operating system does not let bubblewrap work.
    NotPermitted,
    /// It does not hold what it should. The log has the reason.
    Broken,
}

/// A tool server or connector that is not usable in a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolServer {
    pub name: String,
    /// As reported by the agent, for example `needs-auth` or `pending`.
    pub status: String,
}

/// What an agent needs from the broker during a run.
#[async_trait]
pub trait RunHost: Send + Sync {
    /// Called as soon as the agent confirms its session, so the conversation
    /// survives a crash later in the run. `missing` lists the tool servers
    /// that the agent has to do without.
    async fn session_started(&self, session: &SessionId, missing: &[ToolServer]);

    /// Asks the owner. Any failure to get an answer must be a refusal.
    async fn decide(&self, request: ApprovalRequest) -> Decision;

    /// Like [`Self::decide`], for a tool that wants an answer from the owner
    /// and not just permission. What they allowed before does not cover it.
    async fn consult(&self, request: ApprovalRequest) -> Decision {
        self.decide(request).await
    }
}

#[async_trait]
pub trait Agent: Send + Sync {
    /// Finds the program and checks that it can be used.
    async fn probe(&self) -> Result<AgentInfo, AgentError>;

    /// Tries on this computer whether the sandbox holds, without the model.
    async fn check_sandbox(&self) -> Result<(), AgentError> {
        Err(AgentError::NoSandbox(NoSandbox::Unsupported))
    }

    /// Runs one prompt to completion. If the request asks for a sandbox that
    /// does not work, nothing is started. Cancelling must end the agent and all
    /// of its child processes before this returns.
    async fn run(
        &self,
        request: RunRequest,
        host: Arc<dyn RunHost>,
        cancel: CancellationToken,
    ) -> Result<RunOutcome, AgentError>;

    /// Lets the program sign in its user, which opens a browser, and returns
    /// when that is over. What it says must not be read or logged.
    async fn sign_in(&self, _cancel: CancellationToken) -> Result<(), AgentError> {
        Err(AgentError::NotSignedIn)
    }
}

/// The agent programs there are, by the name of their kind.
pub trait Platforms: Send + Sync {
    fn get(&self, kind: &str) -> Option<Arc<dyn Agent>>;
}
