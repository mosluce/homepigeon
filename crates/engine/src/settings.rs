//! The changes that the owner can make in the local console.

use std::path::{Path, PathBuf};

use homepigeon_autostart::{Autostart, State};
use homepigeon_broker::{PUSH, Push, WORKING_DIR};
use homepigeon_channel_line::client::ApiError;
use homepigeon_core::{agent::ApprovalId, sensitive::Sensitive};
use homepigeon_store::{RunDetails, RunRecord, StartPairingError, Store, secrets::SecretName};
use serde::{Deserialize, Serialize};

use crate::{AGENT_PROGRAM, AgentState, Engine, LINE_ACCOUNT, LINK_VERIFIED, Refused, lock};
#[cfg(target_os = "linux")]
use crate::{SECRETS_IN_FILE, YES};

/// What the agent runs or obeys without asking, if it is in the directory.
const PROJECT_FILES: [&str; 3] = [
    ".claude/settings.json",
    ".claude/settings.local.json",
    ".mcp.json",
];

/// The official account, for showing. Holds no secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineAccount {
    pub user_id: String,
    pub basic_id: String,
    pub name: String,
}

impl LineAccount {
    pub(crate) fn parse(setting: &str) -> Option<Self> {
        serde_json::from_str(setting).ok()
    }
}

/// What the owner should know before choosing a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirReport {
    pub path: PathBuf,
    /// Settings in it that can start programs or allow actions.
    pub project_files: Vec<&'static str>,
    /// It holds more than one project, such as the home directory.
    pub broad: bool,
}

impl Engine {
    /// Whether the broker starts at sign-in, and the program that would.
    pub async fn autostart(&self) -> (Result<State, Refused>, PathBuf) {
        let state = self.with_autostart(Autostart::state).await;
        (state, self.autostart.program().to_path_buf())
    }

    pub async fn set_autostart(&self, on: bool) -> Result<(), Refused> {
        let set = if on {
            Autostart::enable
        } else {
            Autostart::disable
        };
        self.with_autostart(set).await
    }

    async fn with_autostart<T: Send + 'static>(
        &self,
        work: fn(&Autostart) -> Result<T, homepigeon_autostart::Error>,
    ) -> Result<T, Refused> {
        let autostart = self.autostart.clone();
        tokio::task::spawn_blocking(move || work(&autostart))
            .await
            .expect("the autostart does not panic")
            .map_err(|error| {
                tracing::warn!(%error, "the autostart failed");
                Refused::Invalid(error.to_string())
            })
    }

    /// Checks the agent that is set, or looks for one if there is none or it
    /// is gone.
    pub async fn check_agent(&self) -> Result<(), Refused> {
        self.agent.state.send_replace(AgentState::Checking);
        let saved = self.db(|store| store.setting(AGENT_PROGRAM)).await?;
        let program = saved.clone().map(PathBuf::from);
        let state = match self.agent.with(program).probe().await {
            Err(homepigeon_core::agent::AgentError::NotFound) if saved.is_some() => {
                self.agent.with(None).probe().await
            }
            result => result,
        };
        match state {
            Ok(info) => {
                let found = info.program.to_string_lossy().into_owned();
                if saved.as_ref() != Some(&found) {
                    self.db(move |store| store.set_setting(AGENT_PROGRAM, &found))
                        .await?;
                }
                self.agent.state.send_replace(AgentState::Ready(info));
            }
            Err(error) => {
                self.agent.state.send_replace(AgentState::Problem(error));
            }
        }
        Ok(())
    }

    /// Uses this program from now on if it works.
    pub async fn set_agent(&self, program: &str) -> Result<(), Refused> {
        let program = PathBuf::from(unquote(program));
        if !program.is_absolute() {
            return Err(Refused::invalid("請填入完整的絕對路徑。"));
        }
        let info = self
            .agent
            .with(Some(program))
            .probe()
            .await
            .map_err(|error| Refused::Invalid(homepigeon_broker::agent_error(&error)))?;
        let found = info.program.to_string_lossy().into_owned();
        self.db(move |store| store.set_setting(AGENT_PROGRAM, &found))
            .await?;
        self.agent.state.send_replace(AgentState::Ready(info));
        Ok(())
    }

    pub async fn inspect_dir(&self, path: &str) -> Result<DirReport, Refused> {
        let path = PathBuf::from(unquote(path));
        if !path.is_absolute() {
            return Err(Refused::invalid("請填入完整的絕對路徑。"));
        }
        // The setting is text, and it must lead back to the same directory.
        if path.to_str().is_none() {
            return Err(Refused::invalid("路徑含有無法使用的字元。"));
        }
        tokio::task::spawn_blocking(move || inspect(path))
            .await
            .expect("looking at a directory does not panic")
            .ok_or_else(|| Refused::invalid("找不到這個資料夾，請先建立它。"))
    }

    /// Only call this after the owner saw the report and agreed.
    pub async fn set_working_dir(&self, path: &str) -> Result<(), Refused> {
        let path = self.inspect_dir(path).await?.path;
        self.db(move |store| store.set_setting(WORKING_DIR, &path.to_string_lossy()))
            .await?;
        Ok(())
    }

    /// Saves the credentials if LINE accepts the token. Another account than
    /// before also ends the pairing, since LINE knows people by other ids there.
    pub async fn set_line(
        &self,
        channel_secret: Sensitive<String>,
        access_token: Sensitive<String>,
    ) -> Result<LineAccount, Refused> {
        let trimmed = |text: Sensitive<String>| Sensitive::new(text.expose().trim().to_string());
        let (channel_secret, access_token) = (trimmed(channel_secret), trimmed(access_token));
        let secret = channel_secret.expose();
        if secret.len() != 32 || !secret.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Refused::invalid(
                "Channel secret 應為 32 個英數字元，請重新複製。",
            ));
        }
        let token = access_token.expose();
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Refused::invalid(
                "Channel access token 的格式不正確，請重新複製。",
            ));
        }
        let info = match self.line_client(access_token.clone()) {
            Ok(client) => client.bot_info().await,
            Err(error) => Err(error),
        }
        .map_err(|error| {
            Refused::invalid(match error {
                ApiError::InvalidToken => "LINE 不接受這個 channel access token，沒有儲存。",
                ApiError::Unreachable | ApiError::NoAnswer => {
                    "連不上 LINE，沒有儲存。請檢查網路後再試一次。"
                }
                _ => "LINE 回報錯誤，沒有儲存。請稍後再試一次。",
            })
        })?;
        let account = LineAccount {
            user_id: info.user_id,
            basic_id: info.basic_id,
            name: info.display_name,
        };

        self.with_secrets(move |secrets| {
            secrets.set(SecretName::LineChannelSecret, &channel_secret)?;
            secrets.set(SecretName::LineAccessToken, &access_token)
        })
        .await?;
        let before = self.db(|store| store.setting(LINE_ACCOUNT)).await?;
        let another = before
            .as_deref()
            .and_then(LineAccount::parse)
            .is_some_and(|before| before.user_id != account.user_id);
        if another {
            self.unpair().await?;
        }
        let setting = serde_json::to_string(&account).expect("plain text fields");
        self.db(move |store| {
            store.set_setting(LINK_VERIFIED, "")?;
            store.set_setting(LINE_ACCOUNT, &setting)
        })
        .await?;
        self.line_settings.send_replace(());
        Ok(account)
    }

    /// The owner agrees to keep secrets in a file only they can read.
    pub async fn allow_secrets_file(&self) -> Result<(), Refused> {
        #[cfg(target_os = "linux")]
        {
            self.db(|store| store.set_setting(SECRETS_IN_FILE, YES))
                .await?;
            *self.secrets.lock().await = None;
            *lock(&self.no_keychain) = false;
            self.line_settings.send_replace(());
            Ok(())
        }
        #[cfg(not(target_os = "linux"))]
        Err(Refused::invalid("這台電腦使用系統的金鑰儲存區。"))
    }

    /// The code is then part of the overview.
    pub async fn start_pairing(&self, replace_owner: bool) -> Result<(), Refused> {
        let gatekeeper = self.gatekeeper.clone();
        let code = tokio::task::spawn_blocking(move || gatekeeper.start_pairing(replace_owner))
            .await
            .expect("pairing does not panic")
            .map_err(|error| match error {
                StartPairingError::WouldReplaceOwner => {
                    Refused::invalid("已有配對的帳號，請先確認要更換。")
                }
                StartPairingError::Store(error) => Refused::Store(error),
            })?;
        *lock(&self.pairing_code) = Some(code);
        Ok(())
    }

    pub fn cancel_pairing(&self) {
        self.gatekeeper.cancel_pairing();
        *lock(&self.pairing_code) = None;
    }

    pub async fn unpair(&self) -> Result<(), Refused> {
        let gatekeeper = self.gatekeeper.clone();
        tokio::task::spawn_blocking(move || gatekeeper.unpair())
            .await
            .expect("pairing does not panic")?;
        *lock(&self.pairing_code) = None;
        Ok(())
    }

    pub async fn set_push(&self, push: Push) -> Result<(), Refused> {
        self.db(move |store| store.set_setting(PUSH, push.as_setting()))
            .await?;
        Ok(())
    }

    /// Returns `false` if the request had already been decided or ended.
    pub async fn decide(&self, id: ApprovalId, allow: bool) -> Result<bool, Refused> {
        let broker = lock(&self.broker).clone();
        Ok(match broker {
            Some(broker) => broker.decide(id, allow).await?,
            None => false,
        })
    }

    /// Returns `false` if the run had already ended.
    pub async fn stop(&self, run: i64) -> Result<bool, Refused> {
        let broker = lock(&self.broker).clone();
        Ok(match broker {
            Some(broker) => broker.stop(run).await?,
            None => false,
        })
    }

    /// The newest first, below the id `before`.
    pub async fn runs(&self, before: Option<i64>, limit: u32) -> Result<Vec<RunRecord>, Refused> {
        Ok(self
            .db(move |store| store.recent_runs(before, limit))
            .await?)
    }

    pub async fn run_details(&self, run: i64) -> Result<Option<RunDetails>, Refused> {
        Ok(self.db(move |store| store.run_details(run)).await?)
    }

    pub async fn erase_history(&self) -> Result<(), Refused> {
        Ok(self.db(Store::erase_history).await?)
    }
}

/// File managers copy paths with quotes.
pub(crate) fn unquote(path: &str) -> &str {
    let path = path.trim();
    ['"', '\'']
        .into_iter()
        .find_map(|quote| path.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(path)
}

fn inspect(path: PathBuf) -> Option<DirReport> {
    if !path.is_dir() {
        return None;
    }
    let real = |path: &Path| path.canonicalize().ok();
    let home = std::env::home_dir().and_then(|home| real(&home));
    let broad = match (real(&path), home) {
        // Also everything above the home directory.
        (Some(path), Some(home)) => home.starts_with(&path),
        _ => path.parent().is_none(),
    };
    Some(DirReport {
        project_files: PROJECT_FILES
            .into_iter()
            .filter(|file| path.join(file).exists())
            .collect(),
        broad: broad || path.parent().is_none(),
        path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_is_reported_with_what_makes_it_risky() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_path_buf();
        let plain = inspect(path.clone()).unwrap();
        assert!(plain.project_files.is_empty() && !plain.broad);
        std::fs::create_dir(path.join(".claude")).unwrap();
        std::fs::write(path.join(".claude/settings.json"), "{}").unwrap();
        std::fs::write(path.join(".mcp.json"), "{}").unwrap();
        let risky = inspect(path.clone()).unwrap();
        assert_eq!(risky.project_files, [".claude/settings.json", ".mcp.json"]);
        assert_eq!(inspect(path.join(".mcp.json")), None);

        let home = std::env::home_dir().unwrap();
        assert!(inspect(home.clone()).unwrap().broad);
        assert!(inspect(home.parent().unwrap().into()).unwrap().broad);
    }

    #[test]
    fn copied_paths_lose_their_quotes() {
        assert_eq!(unquote(" \"C:\\a b\" \n"), "C:\\a b");
        assert_eq!(unquote("'/a'"), "/a");
        assert_eq!(unquote("/a'b"), "/a'b");
    }
}
