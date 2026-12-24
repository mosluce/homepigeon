//! The state of everything, one line for each part.

use homepigeon_broker::visible;
use homepigeon_channel_line::link::LinkState;
use homepigeon_core::{agent::AgentError, tunnel::TunnelStatus};
use homepigeon_engine::{
    AgentState, Finding, Item, LineOverview, LineState, Overview, Platform, PublicKind, PublicState,
};
use serde::Serialize;

use crate::accounts::quoted;

/// One line of the status.
pub struct Part {
    pub name: String,
    /// `ok`, `busy`, `bad`, `todo`, `note` or `off`.
    pub level: &'static str,
    pub text: String,
    /// What to do about it.
    pub hint: String,
}

impl Part {
    pub fn new(name: impl Into<String>, level: &'static str, text: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            level,
            text: text.into(),
            hint: String::new(),
        }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }
}

pub fn is_ready(o: &Overview) -> bool {
    matches!(o.platform(), Some(p) if matches!(p.state, AgentState::Ready(_)))
}

/// The program, and then its sign-in if it got that far.
pub fn platform_parts(p: &Platform) -> Vec<Part> {
    let name = p.kind.name();
    if !p.used {
        return vec![Part::new(name, "off", "未使用")];
    }
    let sign_in = |level, text: &str| Part::new(format!("登入 {name}"), level, text);
    match &p.state {
        AgentState::Checking => vec![Part::new(name, "busy", "檢查中")],
        AgentState::Ready(info) => {
            let text = format!("{}（{}）", info.version, info.program.display());
            vec![Part::new(name, "ok", text), sign_in("ok", "已登入")]
        }
        AgentState::Problem(error) => match error {
            AgentError::NotFound => vec![Part::new(name, "todo", "這台電腦還沒有安裝")],
            AgentError::TooOld { found, required } => {
                let text = format!("目前是 {found}，需要更新到 {required} 以上");
                vec![Part::new(name, "todo", text)]
            }
            AgentError::NotSignedIn => vec![
                Part::new(name, "ok", "已安裝"),
                if p.signing_in {
                    sign_in("busy", "請在瀏覽器完成登入")
                } else {
                    sign_in("todo", "尚未登入")
                },
            ],
            AgentError::Failed(reason) => vec![
                Part::new(name, "bad", "無法檢查")
                    .hint(format!("程式回報：{}", visible(reason.expose()))),
            ],
            AgentError::SessionNotFound | AgentError::Cancelled => {
                vec![Part::new(name, "bad", "無法檢查")]
            }
        },
    }
}

/// What is finished and what is being done, but not what comes later.
pub fn environment_parts(o: &Overview) -> Vec<Part> {
    if let Finding::Problem(problem) = &o.environment.place {
        return vec![Part::new("安裝位置", "bad", problem.clone())];
    }
    let mut parts = o.platform().map(platform_parts).unwrap_or_default();
    if !is_ready(o) {
        return parts;
    }
    for item in Item::ALL {
        let (name, fine) = match item {
            Item::Secrets => ("金鑰儲存區", "可以使用"),
            Item::Line => ("連線到 LINE", "可以連線"),
            Item::Port => ("接收訊息的連接埠", "可以使用"),
        };
        let part = match o.environment.finding(item) {
            Finding::Waiting => break,
            Finding::Checking => Part::new(name, "busy", "檢查中"),
            Finding::Fine => Part::new(name, "ok", fine),
            Finding::Problem(problem) => Part::new(name, "todo", problem.clone()),
            Finding::Skipped(problem) => Part::new(name, "note", format!("已略過：{problem}")),
        };
        let part = match (item, part.level) {
            (Item::Secrets, "busy" | "todo") => {
                part.hint("LINE 憑證會存在系統的金鑰儲存區。如果系統詢問是否允許存取，請選擇允許。")
            }
            _ => part,
        };
        parts.push(part);
    }
    parts
}

/// The way from the internet to this computer, which all accounts share.
pub fn public_parts(o: &Overview) -> Vec<Part> {
    const URL: &str = "公開網址";
    let tunnel = match &o.public_state {
        PublicState::NotConfigured if o.public.kind.is_none() => {
            return vec![Part::new(URL, "off", "尚未設定")];
        }
        PublicState::NotConfigured if o.accounts.is_empty() => {
            return vec![Part::new(URL, "off", "連結官方帳號後才會啟動")];
        }
        PublicState::NotConfigured => return vec![Part::new(URL, "busy", "準備中")],
        PublicState::NeedsCloudflared => {
            return vec![
                Part::new(URL, "bad", "這台電腦沒有 cloudflared")
                    .hint("請在公開網址的設定同意下載，或自行安裝。"),
            ];
        }
        PublicState::Problem(problem) => return vec![Part::new(URL, "bad", problem.clone())],
        PublicState::Running(tunnel) => tunnel.borrow().clone(),
    };
    vec![match tunnel {
        TunnelStatus::Starting => Part::new(URL, "busy", "連線中，通常需要不到一分鐘"),
        TunnelStatus::Online { public_url } => Part::new(URL, "ok", public_url),
        TunnelStatus::Offline { reason } => {
            Part::new(URL, "bad", format!("離線：{reason}")).hint(match o.public.kind {
                Some(PublicKind::Quick) => {
                    "會自動重試。臨時網址不保證可用；如果一直連不上，請改用自己的 Cloudflare Tunnel 或自備網址。"
                        .to_string()
                }
                Some(PublicKind::Named) => format!(
                    "會自動重試。請確認 token 正確，且 Cloudflare 上的 hostname 指向 http://127.0.0.1:{}。",
                    o.public.port
                ),
                _ => format!(
                    "會自動重試。請確認你的網址會轉送到 http://127.0.0.1:{}。",
                    o.public.port
                ),
            })
        }
    }]
}

pub fn webhook_part(line: &LineOverview) -> Part {
    const WEBHOOK: &str = "LINE webhook";
    match &line.webhook {
        LinkState::NoTunnel => Part::new(WEBHOOK, "off", "等待公開網址"),
        LinkState::Checking => Part::new(WEBHOOK, "busy", "請 LINE 測試連線中"),
        LinkState::NeedsConsent { .. } => {
            Part::new(WEBHOOK, "bad", "官方帳號目前使用其他服務的 webhook")
                .hint("請在官方帳號的設定確認是否改用這台電腦。")
        }
        LinkState::WebhookOff => Part::new(WEBHOOK, "bad", "官方帳號沒有開啟「Use webhook」")
            .hint("請到 LINE Developers 的 Messaging API 分頁，或 LINE Official Account Manager 的「設定 → 回應設定」開啟 Webhook。開啟後會自動偵測。"),
        LinkState::Problem(problem) => {
            Part::new(WEBHOOK, "bad", problem.clone()).hint("會自動重試。")
        }
        LinkState::Connected { webhook_url } => Part::new(WEBHOOK, "ok", webhook_url.clone()),
    }
}

/// What belongs to one account.
pub fn account_parts(line: &LineOverview) -> Vec<Part> {
    let agent = match &line.agent {
        None => Part::new("Agent", "todo", "尚未選擇"),
        Some(agent) => {
            let dir = agent.working_dir.display();
            if !line.working_dir_exists {
                let text = format!("找不到「{}」的工作目錄 {dir}", agent.name);
                Part::new("Agent", "bad", text).hint("請在設定重新選擇，在那之前不會執行任何工作。")
            } else {
                let part = Part::new("Agent", "ok", format!("由「{}」在 {dir} 回覆", agent.name));
                if line.same_dir.is_empty() {
                    part
                } else {
                    part.hint(same_dir_warning(&line.same_dir))
                }
            }
        }
    };
    let state = match &line.state {
        LineState::Problem(problem) => {
            Part::new("LINE", "bad", problem.clone()).hint("會自動重試。")
        }
        LineState::Running => Part::new("LINE", "ok", "已啟動"),
        LineState::Starting => {
            Part::new("LINE", "busy", "啟動中").hint("如果系統詢問是否允許存取金鑰，請選擇允許。")
        }
    };
    let paired = if line.paired {
        Part::new("配對", "ok", "已配對，只接受這個 LINE 帳號的訊息")
    } else {
        Part::new("配對", "todo", "尚未配對，不接受任何人的訊息")
    };
    let mut parts = vec![agent, state, webhook_part(line), paired];
    if line.push_quota_exhausted {
        parts.push(
            Part::new("通知", "bad", "官方帳號的訊息額度已用完")
                .hint("結果仍會保留，在 LINE 點「查看結果」或傳送任何訊息即可取得。"),
        );
    }
    parts
}

pub fn same_dir_warning(names: &[String]) -> String {
    format!(
        "與{}的工作目錄相同，或其中一個包含另一個。兩邊會同時執行，可能修改到相同的檔案。",
        quoted(names)
    )
}

/// What the accounts have in common.
pub fn shared_parts(o: &Overview) -> Vec<Part> {
    let mut parts = Vec::new();
    for platform in &o.platforms {
        let answers = |line: &LineOverview| {
            let agent = line.agent.as_ref();
            agent.is_some_and(|agent| agent.kind == platform.kind.as_str())
        };
        let in_setup = o.accounts.is_empty() && o.agent_kind == Some(platform.kind);
        if !in_setup && !o.accounts.iter().any(answers) {
            continue;
        }
        // One line is enough here.
        let mut lines = platform_parts(platform);
        if lines.len() > 1 {
            lines.remove(usize::from(matches!(platform.state, AgentState::Ready(_))));
        }
        parts.extend(lines);
    }
    parts.extend(public_parts(o));
    if o.accounts.is_empty() {
        parts.push(Part::new("LINE 官方帳號", "off", "尚未設定"));
    }
    parts
}

/// One official account in a list.
pub struct AccountView {
    pub id: String,
    pub name: String,
    pub basic_id: String,
    pub queued: u32,
    pub parts: Vec<Part>,
}

impl AccountView {
    /// What matters most.
    pub fn summary(&self) -> Part {
        match worst(&self.parts) {
            Some(part) => Part::new(
                &*self.name,
                part.level,
                format!("{}：{}", part.name, part.text),
            ),
            None => Part::new(&*self.name, "ok", "可以使用"),
        }
    }
}

pub fn account_views(o: &Overview) -> Vec<AccountView> {
    let view = |line: &LineOverview| AccountView {
        id: line.id().into(),
        name: line.account.name.clone(),
        basic_id: line.account.basic_id.clone(),
        queued: line.queued,
        parts: account_parts(line),
    };
    o.accounts.iter().map(view).collect()
}

/// The first one that needs the owner, or else that is not ready yet.
fn worst(parts: &[Part]) -> Option<&Part> {
    let find = |levels: &[&str]| parts.iter().find(|part| levels.contains(&part.level));
    find(&["bad", "todo"]).or_else(|| find(&["busy"]))
}

/// For the icon of the desktop app. Holds nothing from the messages.
#[derive(Serialize)]
pub struct AppState {
    /// `setup`, `attention`, `busy` or `ok`.
    level: &'static str,
    text: String,
}

pub fn app_state(o: &Overview) -> AppState {
    let state = |level, text: String| AppState { level, text };
    if let Finding::Problem(_) = o.environment.place {
        return state("attention", "請先移到「應用程式」再開啟".into());
    }
    if o.next_step().is_some() {
        return state("setup", "需要完成設定".into());
    }
    if !o.approvals.is_empty() {
        return state("attention", "有操作等待你決定".into());
    }
    // What they share comes first, because it explains the rest.
    let several = o.accounts.len() > 1;
    let mut found = vec![(String::new(), shared_parts(o))];
    for line in &o.accounts {
        let name = visible(&line.account.name);
        let of = if several {
            format!("「{name}」的")
        } else {
            String::new()
        };
        found.push((of, account_parts(line)));
    }
    let mut busy = false;
    for (of, parts) in &found {
        match worst(parts) {
            Some(part) if part.level == "busy" => busy = true,
            Some(part) => return state("attention", format!("{of}{}需要處理", part.name)),
            None => {}
        }
    }
    if busy {
        return state("busy", "連線中".into());
    }
    let working = !o.running.is_empty();
    state(
        "ok",
        if working {
            "正在處理訊息"
        } else {
            "已連線"
        }
        .into(),
    )
}
