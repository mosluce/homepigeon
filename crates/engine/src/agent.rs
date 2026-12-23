//! The agent that the settings currently name.

use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;
use homepigeon_agent_claude::ClaudeAgent;
use homepigeon_core::agent::{Agent, AgentError, AgentInfo, RunHost, RunOutcome, RunRequest};
use homepigeon_store::Store;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{AGENT_PROGRAM, blocking};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentState {
    Checking,
    Ready(AgentInfo),
    Problem(AgentError),
}

/// Looks up the program for every run, so that changing it needs no restart.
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

    pub fn with(&self, program: Option<PathBuf>) -> Arc<dyn Agent> {
        match &self.fake {
            Some(fake) => fake.clone(),
            None => Arc::new(ClaudeAgent::new(program, self.approver.clone())),
        }
    }

    async fn current(&self) -> Arc<dyn Agent> {
        let program = blocking(&self.store, |store| store.setting(AGENT_PROGRAM)).await;
        // Without a setting, or if it cannot be read, look in the usual places.
        self.with(program.ok().flatten().map(PathBuf::from))
    }
}

#[async_trait]
impl Agent for CurrentAgent {
    async fn probe(&self) -> Result<AgentInfo, AgentError> {
        self.current().await.probe().await
    }

    async fn run(
        &self,
        request: RunRequest,
        host: Arc<dyn RunHost>,
        cancel: CancellationToken,
    ) -> Result<RunOutcome, AgentError> {
        let agent = self.current().await;
        let result = agent.run(request, host, cancel).await;
        // A run tells more reliably than a check whether the agent works.
        match &result {
            Err(
                error
                @ (AgentError::NotFound | AgentError::NotSignedIn | AgentError::TooOld { .. }),
            ) => {
                self.state.send_replace(AgentState::Problem(error.clone()));
            }
            Ok(_) if matches!(*self.state.borrow(), AgentState::Problem(_)) => {
                if let Ok(info) = agent.probe().await {
                    self.state.send_replace(AgentState::Ready(info));
                }
            }
            _ => {}
        }
        result
    }
}
