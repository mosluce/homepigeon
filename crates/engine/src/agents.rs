//! The agents that the owner set up, and which one answers.

use std::path::Path;

use homepigeon_broker::visible;
use homepigeon_core::channel::ChannelId;
use homepigeon_store::{AgentProfile, Choice, Removal, Saved};

use crate::{
    AgentKind, DirReport, Engine, LINE_CHANNEL, Refused, lock,
    platform::{AGENT_KIND, active_kind},
};

const MAX_NAME: usize = 40;

/// Which agent to save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    /// The one of the setup, which gets the name of its kind.
    First,
    New(AgentKind),
    Existing(i64),
}

impl Engine {
    /// What the owner has to know before the agent is saved. Finds mistakes
    /// before that. Holds no report if the directory stays the same.
    pub async fn inspect_agent(
        &self,
        which: Which,
        name: &str,
        dir: &str,
    ) -> Result<(AgentKind, Option<DirReport>), Refused> {
        let agents = self.db(|store| store.agents()).await?;
        let (kind, before) = match which {
            Which::First => (self.first_kind().await?, None),
            Which::New(kind) => (kind, None),
            Which::Existing(id) => {
                let agent = agents.iter().find(|agent| agent.id == id);
                let agent = agent.ok_or_else(gone)?;
                let kind = AgentKind::parse(&agent.kind).ok_or_else(gone)?;
                (kind, Some(agent))
            }
        };
        if which != Which::First {
            let name = check_name(name)?;
            let taken = |agent: &&AgentProfile| {
                agent.name.eq_ignore_ascii_case(name) && Some(agent.id) != before.map(|a| a.id)
            };
            if agents.iter().any(|agent| taken(&agent)) {
                return Err(name_taken());
            }
        }
        let report = self.inspect_dir(dir).await?;
        let same = before.is_some_and(|agent| agent.working_dir == report.path);
        Ok((kind, (!same).then_some(report)))
    }

    /// Only call this after the owner saw the report and agreed. The first
    /// agent also answers from then on.
    pub async fn save_agent(&self, which: Which, name: &str, dir: &str) -> Result<(), Refused> {
        let dir = self.inspect_dir(dir).await?.path;
        let (kind, name) = match which {
            Which::First => {
                let kind = self.first_kind().await?;
                (Some(kind), kind.name())
            }
            Which::New(kind) => (Some(kind), check_name(name)?),
            Which::Existing(_) => (None, check_name(name)?),
        };
        let name = name.to_string();
        let saved = self
            .db(move |store| match (which, kind) {
                (Which::Existing(id), _) => store.change_agent(id, &name, &dir),
                (_, Some(kind)) => {
                    let line = ChannelId::new(LINE_CHANNEL);
                    let saved = store.add_agent(&name, kind.as_str(), &dir, Some(&line))?;
                    // The setup is past this.
                    store.set_setting(AGENT_KIND, "")?;
                    Ok(saved)
                }
                (_, None) => Ok(Saved::Gone),
            })
            .await?;
        match saved {
            Saved::Done(_) => {}
            Saved::NameTaken => return Err(name_taken()),
            Saved::Gone => return Err(gone()),
        }
        // Nothing may be known yet about a program that is new here.
        if let Which::New(kind) = which {
            self.check_soon(kind);
        }
        Ok(())
    }

    async fn first_kind(&self) -> Result<AgentKind, Refused> {
        if !self.db(|store| store.agents()).await?.is_empty() {
            return Err(Refused::invalid("已經有 agent，請在設定修改。"));
        }
        let kind = self.db(active_kind).await?;
        kind.ok_or_else(|| Refused::invalid("請先選擇 agent。"))
    }

    /// Keeps the files, the history and the sign-in.
    pub async fn remove_agent(&self, id: i64) -> Result<(), Refused> {
        match self.db(move |store| store.remove_agent(id)).await? {
            Removal::Removed => Ok(()),
            Removal::Gone => Err(gone()),
            Removal::InUse => Err(Refused::invalid(
                "這個 agent 正在回覆官方帳號。請先改由其他 agent 回覆。",
            )),
        }
    }

    /// Lets this agent answer the official account. See
    /// [`homepigeon_store::Store::choose_agent`].
    pub async fn answer_with(&self, id: i64, consent: bool) -> Result<Choice, Refused> {
        let line = ChannelId::new(LINE_CHANNEL);
        let broker = lock(&self.broker).clone();
        let choice = match broker {
            Some(broker) => broker.choose_agent(line, id, consent).await?,
            None => {
                self.db(move |store| store.choose_agent(&line, id, consent))
                    .await?
            }
        };
        match choice {
            Choice::Gone => Err(gone()),
            choice => Ok(choice),
        }
    }
}

fn gone() -> Refused {
    Refused::invalid("這個 agent 已經不存在。")
}

fn name_taken() -> Refused {
    Refused::invalid("已經有同名的 agent，請換一個名稱。")
}

/// The name is shown next to permission requests, so it must not pretend to
/// be anything else.
fn check_name(name: &str) -> Result<&str, Refused> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Refused::invalid("請填入 agent 的名稱。"));
    }
    if name.chars().count() > MAX_NAME {
        return Err(Refused::Invalid(format!("名稱最多 {MAX_NAME} 個字。")));
    }
    if visible(name) != name || name.contains(['\n', '\t']) {
        return Err(Refused::invalid("名稱含有無法使用的字元。"));
    }
    Ok(name)
}

pub(crate) fn dir_exists(agent: &AgentProfile) -> bool {
    Path::new(&agent.working_dir).is_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_short_and_shows_what_it_is() {
        assert_eq!(check_name(" 工作 a ").unwrap(), "工作 a");
        assert!(check_name(&"字".repeat(40)).is_ok());
        for wrong in [
            "",
            " \n",
            "a\nb",
            "a\u{202e}b",
            "a\u{200b}",
            &"字".repeat(41),
        ] {
            assert!(check_name(wrong).is_err(), "{wrong:?}");
        }
    }
}
