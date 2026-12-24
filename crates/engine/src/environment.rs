//! What the computer needs before the setup makes sense.

use std::{path::Path, sync::Arc};

use homepigeon_channel_line::client::ApiError;
use homepigeon_core::sensitive::Sensitive;
use homepigeon_store::secrets::SecretName;
use homepigeon_tunnel::{Cloudflared, Release};
use tokio::net::TcpListener;

use crate::{AgentState, Engine, LineState, Refused, YES, lock};

/// The owner has seen the results.
pub(crate) const CONFIRMED: &str = "environment_confirmed";

/// The text is for the owner.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Finding {
    #[default]
    Checking,
    Fine,
    Problem(String),
}

/// Everything except for the agent, which has its own state.
#[derive(Debug, Clone, Default)]
pub struct Environment {
    begun: bool,
    /// Whether the program is where it can stay.
    pub place: Finding,
    pub secrets: Finding,
    pub port: Finding,
    pub line: Finding,
    /// `None` until it is known.
    pub cloudflared: Option<bool>,
}

impl Environment {
    pub(crate) fn of(program: &Path) -> Self {
        let place = if on_disk_image(program) {
            Finding::Problem(
                "homepigeon 正從安裝用的映像檔執行。請先結束它，把 homepigeon 拖到「應用程式」，再從那裡開啟。".into(),
            )
        } else {
            Finding::Fine
        };
        Self {
            place,
            ..Self::default()
        }
    }

    /// Whether the setup can go on. The rest can be solved later, or in one of
    /// the next steps.
    pub fn allows(&self, agent: &AgentState) -> bool {
        matches!(agent, AgentState::Ready(_)) && self.place == Finding::Fine
    }
}

impl Engine {
    /// Checks once, when the owner first looks at the results. The agent was
    /// checked at the start, and doing it again would take back its result.
    pub fn begin_environment_check(self: &Arc<Self>) {
        if !std::mem::replace(&mut lock(&self.environment).begun, true) {
            let engine = self.clone();
            tokio::spawn(async move { engine.check_environment().await });
        }
    }

    pub fn repeat_environment_check(self: &Arc<Self>) {
        // Right away, so that no page still shows what was before.
        self.agent.state.send_replace(AgentState::Checking);
        *lock(&self.environment) = Environment {
            begun: true,
            ..Environment::of(&self.approver)
        };
        let engine = self.clone();
        tokio::spawn(async move {
            let (agent, ()) = tokio::join!(engine.check_agent(), engine.check_environment());
            if let Err(error) = agent {
                tracing::error!(%error, "the agent could not be checked");
            }
        });
    }

    pub fn environment(&self) -> Environment {
        lock(&self.environment).clone()
    }

    /// Changes nothing on the computer.
    async fn check_environment(&self) {
        let note = |write: &dyn Fn(&mut Environment)| write(&mut lock(&self.environment));
        tokio::join!(
            async {
                // Reads what is not there yet. The system may ask the owner.
                let found = self
                    .with_secrets(|secrets| secrets.get(SecretName::LineChannelSecret))
                    .await;
                let finding = finding(found.map(drop).map_err(|error| error.to_string()));
                note(&|e| e.secrets = finding.clone());
            },
            async {
                let finding = self.check_port().await;
                note(&|e| e.port = finding.clone());
            },
            async {
                let finding = self.check_line().await;
                note(&|e| e.line = finding.clone());
            },
            async {
                let programs = self.dir.join("bin");
                let find = move || {
                    Cloudflared::find()
                        .or_else(|| Release::for_this_computer()?.installed(&programs))
                        .is_some()
                };
                let found = tokio::task::spawn_blocking(find).await.unwrap_or(false);
                note(&|e| e.cloudflared = Some(found));
            },
        );
    }

    async fn check_port(&self) -> Finding {
        // Then it is ours.
        if matches!(*self.line.borrow(), LineState::Running(_)) {
            return Finding::Fine;
        }
        let port = match self.public_settings().await {
            Ok(settings) => settings.port,
            Err(error) => return Finding::Problem(error.to_string()),
        };
        finding(
            TcpListener::bind(("127.0.0.1", port))
                .await
                .map(drop)
                .map_err(|_| {
                    format!("連接埠 {port} 已被其他程式使用。可以在「公開網址」的步驟換一個。")
                }),
        )
    }

    /// An answer is enough, so nothing about the owner is sent.
    async fn check_line(&self) -> Finding {
        let answer = match self.line_client(Sensitive::new("check".into())) {
            Ok(client) => client.bot_info().await.map(drop),
            Err(error) => Err(error),
        };
        match answer {
            Err(ApiError::Unreachable | ApiError::NoAnswer) => Finding::Problem(
                "無法連線到 LINE（api.line.me）。請檢查網路、防火牆或 proxy。".into(),
            ),
            _ => Finding::Fine,
        }
    }

    /// Ends the first step of the setup.
    pub async fn confirm_environment(&self) -> Result<(), Refused> {
        if !self.environment().allows(&self.agent.state.borrow()) {
            return Err(Refused::invalid("請先處理標示為異常的必要項目。"));
        }
        self.db(|store| store.set_setting(CONFIRMED, YES)).await?;
        Ok(())
    }
}

fn finding(result: Result<(), String>) -> Finding {
    result.map_or_else(Finding::Problem, |()| Finding::Fine)
}

/// Whether it is an app that is not installed yet. macOS runs a downloaded one
/// from a random place, and the image goes away when it is ejected.
fn on_disk_image(program: &Path) -> bool {
    let text = program.to_string_lossy();
    text.contains(".app/Contents/MacOS/")
        && (text.contains("/AppTranslocation/") || text.starts_with("/Volumes/homepigeon"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_that_was_not_moved_is_noticed() {
        for (program, expected) in [
            (
                "/Applications/homepigeon.app/Contents/MacOS/homepigeon",
                false,
            ),
            (
                "/Volumes/homepigeon/homepigeon.app/Contents/MacOS/homepigeon",
                true,
            ),
            (
                "/Volumes/homepigeon 1/homepigeon.app/Contents/MacOS/homepigeon",
                true,
            ),
            (
                "/Volumes/Work/homepigeon.app/Contents/MacOS/homepigeon",
                false,
            ),
            ("/Volumes/homepigeon-src/target/debug/homepigeon", false),
            (
                "/private/var/folders/x/T/AppTranslocation/1/d/homepigeon.app/Contents/MacOS/homepigeon",
                true,
            ),
        ] {
            assert_eq!(on_disk_image(Path::new(program)), expected, "{program}");
        }
    }
}
