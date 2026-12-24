//! What the computer needs before the setup makes sense.

use std::{path::Path, sync::Arc, time::Duration};

use homepigeon_channel_line::client::ApiError;
use homepigeon_core::sensitive::Sensitive;
use homepigeon_store::secrets::SecretName;
use tokio::net::TcpListener;

use crate::{Engine, LineState, Refused, YES, lock, platform::active_kind};

/// The owner has seen the results.
pub(crate) const CONFIRMED: &str = "environment_confirmed";

/// Between the results, so that the owner can follow.
const PACE: Duration = Duration::from_millis(600);

/// The text is for the owner.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Finding {
    /// Its turn has not come yet.
    #[default]
    Waiting,
    Checking,
    Fine,
    Problem(String),
    /// The owner wants to solve the problem later.
    Skipped(String),
}

impl Finding {
    fn is_done(&self) -> bool {
        matches!(self, Self::Fine | Self::Skipped(_))
    }
}

/// What is checked after the agent, in this order. None of it is needed to go
/// on, because a later step deals with it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Secrets,
    Line,
    Port,
}

impl Item {
    pub const ALL: [Self; 3] = [Self::Secrets, Self::Line, Self::Port];
}

/// Everything except for the agent, which has its own state.
#[derive(Debug, Clone, Default)]
pub struct Environment {
    /// Whether the program is where it can stay.
    pub place: Finding,
    findings: [Finding; Item::ALL.len()],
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

    pub fn finding(&self, item: Item) -> &Finding {
        &self.findings[item as usize]
    }

    fn current(&mut self) -> Option<(Item, &mut Finding)> {
        Item::ALL
            .into_iter()
            .zip(&mut self.findings)
            .find(|(_, finding)| !finding.is_done())
    }

    /// Takes the next item if nothing stands in its way.
    fn take_next(&mut self) -> Option<Item> {
        let (item, finding) = self.current()?;
        (*finding == Finding::Waiting).then(|| {
            *finding = Finding::Checking;
            item
        })
    }

    pub fn is_done(&self, agent_ready: bool) -> bool {
        agent_ready && self.place == Finding::Fine && self.findings.iter().all(Finding::is_done)
    }
}

impl Engine {
    /// Goes on with the check while the owner looks at it, one item after the
    /// other, until there is a problem. Changes nothing on the computer.
    pub async fn go_on_checking(self: &Arc<Self>) -> Result<(), Refused> {
        self.watch_platforms();
        let ready = self.is_agent_ready().await?;
        let next = {
            let mut environment = lock(&self.environment);
            if !ready || environment.place != Finding::Fine {
                return Ok(());
            }
            environment.take_next()
        };
        let Some(mut item) = next else { return Ok(()) };
        let engine = self.clone();
        tokio::spawn(async move {
            loop {
                let (finding, ()) = tokio::join!(engine.check(item), engine.pause());
                let mut environment = lock(&engine.environment);
                environment.findings[item as usize] = finding;
                match environment.take_next() {
                    Some(next) => item = next,
                    None => return,
                }
            }
        });
        Ok(())
    }

    async fn pause(&self) {
        if self.fakes.is_none() {
            tokio::time::sleep(PACE).await;
        }
    }

    /// Checks again what stopped the check.
    pub async fn check_again(self: &Arc<Self>) -> Result<(), Refused> {
        if !self.is_agent_ready().await? {
            if let Some(kind) = self.db(active_kind).await? {
                self.check_soon(kind);
            }
            return Ok(());
        }
        if let Some((_, finding @ Finding::Problem(_))) = lock(&self.environment).current() {
            *finding = Finding::Waiting;
        }
        self.go_on_checking().await
    }

    /// Leaves the current problem for later, if it is one that can wait.
    pub async fn skip_check(self: &Arc<Self>) -> Result<(), Refused> {
        if let Some((_, finding)) = lock(&self.environment).current()
            && let Finding::Problem(problem) = finding
        {
            *finding = Finding::Skipped(std::mem::take(problem));
        }
        self.go_on_checking().await
    }

    async fn check(&self, item: Item) -> Finding {
        match item {
            Item::Secrets => {
                // Reads what is not there yet. The system may ask the owner.
                let found = self
                    .with_secrets(|secrets| secrets.get(SecretName::LineChannelSecret))
                    .await;
                finding(found.map(drop).map_err(|error| error.to_string()))
            }
            Item::Line => self.check_line().await,
            Item::Port => self.check_port().await,
        }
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

    /// Ends this step of the setup.
    pub async fn confirm_environment(&self) -> Result<(), Refused> {
        let ready = self.is_agent_ready().await?;
        let done = lock(&self.environment).is_done(ready);
        if !done {
            return Err(Refused::invalid("檢查還沒完成。"));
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
    fn a_problem_stops_the_check_until_it_is_skipped() {
        let mut environment = Environment::of(Path::new("/bin/homepigeon"));
        assert_eq!(environment.take_next(), Some(Item::Secrets));
        // Only one at a time.
        assert_eq!(environment.take_next(), None);
        environment.findings[0] = Finding::Problem("x".into());
        assert_eq!(environment.take_next(), None);
        environment.findings[0] = Finding::Skipped("x".into());
        assert_eq!(environment.take_next(), Some(Item::Line));
        environment.findings[1] = Finding::Fine;
        environment.findings[2] = Finding::Fine;
        assert!(environment.is_done(true) && !environment.is_done(false));
    }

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
