//! The state of everything, one line for each part, and what it means together.

use std::path::Path;

use homepigeon_broker::visible;
use homepigeon_channel_line::link::LinkState;
use homepigeon_core::{agent::AgentError, tunnel::TunnelStatus};
use homepigeon_engine::{
    AgentState, Allowed, Finding, Item, LineOverview, LineState, Overview, Platform, PublicKind,
    PublicState,
};
use serde::Serialize;

use crate::{
    accounts::quoted,
    pages::encode,
    scope::{SandboxView, explain},
};

/// One line of the status.
pub struct Part {
    pub name: String,
    /// `ok`, `busy`, `bad`, `todo`, `note` or `off`.
    pub level: &'static str,
    pub text: String,
    /// What to do about it.
    pub hint: String,
    pub station: Station,
    /// The setting that it is about, or empty.
    pub item: &'static str,
    /// Where it can be changed, or empty.
    pub link: String,
}

/// Where a message passes on its way, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Station {
    Owner,
    Account,
    Url,
    Computer,
    Agent,
}

impl Part {
    pub fn new(name: impl Into<String>, level: &'static str, text: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            level,
            text: text.into(),
            hint: String::new(),
            station: Station::Agent,
            item: "",
            link: String::new(),
        }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    fn at(mut self, station: Station, item: &'static str, link: String) -> Self {
        (self.station, self.item, self.link) = (station, item, link);
        self
    }

    /// For what all accounts share.
    fn shared(self, station: Station, item: &'static str) -> Self {
        self.at(station, item, format!("settings?open={item}#{item}"))
    }

    pub fn is_problem(&self) -> bool {
        matches!(self.level, "bad" | "todo")
    }
}

/// Where a setting of an account is. The settings show them all if there is
/// only one account, or else each account has a page.
pub fn account_link(o: &Overview, id: &str, item: &str, open: bool) -> String {
    let (page, more) = match &*o.accounts {
        [_] => ("settings".to_string(), '?'),
        _ => (format!("account?id={}", encode(id)), '&'),
    };
    let open = if open {
        format!("{more}open={item}")
    } else {
        String::new()
    };
    format!("{page}{open}#{item}")
}

pub fn is_ready(o: &Overview) -> bool {
    matches!(o.platform(), Some(p) if matches!(p.state, AgentState::Ready(_)))
}

/// The program, and then its sign-in if it got that far.
pub fn platform_parts(p: &Platform) -> Vec<Part> {
    let parts = program_parts(p).into_iter();
    parts
        .map(|part| part.shared(Station::Agent, p.kind.as_str()))
        .collect()
}

/// Whether its agents can use the sandbox, if that is known.
pub fn sandbox_part(p: &Platform) -> Option<Part> {
    let part = match p.sandbox.filter(|_| p.used)? {
        Ok(()) => Part::new("沙箱", "ok", "可以使用"),
        Err(why) => Part::new("沙箱", "note", "沒有沙箱").hint(explain(why)),
    };
    Some(part.shared(Station::Agent, p.kind.as_str()))
}

fn program_parts(p: &Platform) -> Vec<Part> {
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
            // None of these comes from looking for the program.
            AgentError::SessionNotFound
            | AgentError::Cancelled
            | AgentError::NoSandbox(_)
            | AgentError::FolderMoved(_) => {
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
            // The choice is made where the credentials are entered.
            (Item::Secrets, "todo") if o.no_keychain => part.hint(
                "可以先略過。填寫 LINE 憑證時，再選擇安裝金鑰服務，或改存在只有你能讀取的檔案。",
            ),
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
pub fn public_part(o: &Overview) -> Part {
    url_part(o).shared(Station::Url, "public")
}

fn url_part(o: &Overview) -> Part {
    const URL: &str = "公開網址";
    let tunnel = match &o.public_state {
        PublicState::NotConfigured if o.public.kind.is_none() => {
            return Part::new(URL, "off", "尚未設定");
        }
        PublicState::NotConfigured if o.accounts.is_empty() => {
            return Part::new(URL, "off", "連結官方帳號後才會啟動");
        }
        PublicState::NotConfigured => return Part::new(URL, "busy", "準備中"),
        PublicState::NeedsCloudflared => {
            return Part::new(URL, "bad", "這台電腦沒有 cloudflared")
                .hint("請在公開網址的設定同意下載，或自行安裝。");
        }
        PublicState::Problem(problem) => return Part::new(URL, "bad", problem.clone()),
        PublicState::Running(tunnel) => tunnel.borrow().clone(),
    };
    match tunnel {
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
    }
}

pub fn webhook_part(o: &Overview, line: &LineOverview) -> Part {
    let link = account_link(o, line.id(), "webhook", true);
    link_part(line).at(Station::Account, "webhook", link)
}

fn link_part(line: &LineOverview) -> Part {
    const WEBHOOK: &str = "LINE webhook";
    match &line.webhook {
        LinkState::NoTunnel => Part::new(WEBHOOK, "off", "等待公開網址"),
        LinkState::Checking => Part::new(WEBHOOK, "busy", "請 LINE 測試連線中"),
        LinkState::NeedsConsent { .. } => {
            Part::new(WEBHOOK, "bad", "官方帳號目前使用其他服務的 webhook")
                .hint("請在設定的「Webhook」確認是否改用這台電腦。")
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
pub fn account_parts(o: &Overview, line: &LineOverview) -> Vec<Part> {
    let link = |item| account_link(o, line.id(), item, true);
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
        LineState::NoCredentials => {
            let text = format!("找不到「{}」的憑證", line.account.name);
            Part::new("LINE", "bad", text).hint("請在設定的「憑證」重新輸入。")
        }
        LineState::Running => Part::new("LINE", "ok", "已啟動"),
        LineState::Starting => {
            Part::new("LINE", "busy", "啟動中").hint("如果系統詢問是否允許存取金鑰，請選擇允許。")
        }
    };
    let agent = agent.at(
        Station::Computer,
        "answer",
        match &line.agent {
            Some(agent) if !line.working_dir_exists => format!("agent?agent={}", agent.id),
            _ => link("answer"),
        },
    );
    let state = state.at(Station::Account, "line", link("line"));
    let paired = if line.paired {
        Part::new("配對", "ok", "已配對，只接受這個 LINE 帳號的訊息")
    } else {
        // In the setup it comes last, so it is no problem yet.
        let level = if o.in_setup() { "off" } else { "todo" };
        Part::new("配對", level, "尚未配對，不接受任何人的訊息")
    };
    let paired = paired.at(Station::Owner, "pairing", link("pairing"));
    let mut parts = vec![agent];
    parts.extend(line.agent.as_ref().map(|agent| {
        let view = SandboxView::new(o, agent);
        Part::new("沙箱", view.level, view.text).hint(view.hint).at(
            Station::Computer,
            "",
            format!("agent?agent={}#sandbox", agent.id),
        )
    }));
    parts.extend([state, webhook_part(o, line), paired]);
    if line.push_quota_exhausted {
        parts.push(
            Part::new("通知", "bad", "官方帳號的訊息額度已用完")
                .hint("結果仍會保留，在 LINE 點「查看結果」或傳送任何訊息即可取得。")
                .at(Station::Account, "push", link("push")),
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
    parts.push(public_part(o));
    if o.accounts.is_empty() {
        let line = Part::new("LINE 官方帳號", "off", "尚未設定");
        parts.push(line.at(Station::Account, "", String::new()));
    }
    parts
}

/// One official account in a list.
pub struct AccountView {
    pub id: String,
    pub name: String,
    pub basic_id: String,
    /// The one that answers.
    pub agent: String,
    pub queued: u32,
    pub yolo: bool,
    /// What the owner allowed in LINE without asking, or empty.
    pub allowed: String,
    pub parts: Vec<Part>,
}

impl AccountView {
    /// To name it before something of its own, if there are several.
    pub fn title(&self, accounts: usize) -> String {
        if accounts > 1 {
            format!("「{}」的", self.name)
        } else {
            String::new()
        }
    }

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
        agent: agent_name(line).into(),
        queued: line.queued,
        yolo: line.allowed.yolo,
        allowed: match line.allowed {
            Allowed {
                hour: Some(left), ..
            } => format!(
                "接下來 {} 分鐘內的所有操作",
                left.as_millis().div_ceil(60_000)
            ),
            Allowed { run: true, .. } => "這次工作的所有操作".into(),
            _ => String::new(),
        },
        parts: account_parts(o, line),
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

/// What the owner most needs to know. The icon and the status page both say it.
enum Now {
    Misplaced,
    Setup,
    Approval,
    /// The name of the account, if it is only about one of several.
    Problem(String, Part),
    Connecting,
    Working,
    Connected,
}

impl Now {
    fn new(o: &Overview) -> Self {
        if let Finding::Problem(_) = o.environment.place {
            return Self::Misplaced;
        }
        if o.in_setup() {
            return Self::Setup;
        }
        if !o.approvals.is_empty() {
            return Self::Approval;
        }
        // What they share comes first, because it explains the rest.
        let several = o.accounts.len() > 1;
        let accounts = o.accounts.iter().map(|line| {
            let name = visible(&line.account.name);
            let of = if several { name } else { String::new() };
            (of, account_parts(o, line))
        });
        let mut busy = false;
        for (of, parts) in std::iter::once((String::new(), shared_parts(o))).chain(accounts) {
            busy |= parts.iter().any(|part| part.level == "busy");
            if let Some(part) = parts.into_iter().find(Part::is_problem) {
                return Self::Problem(of, part);
            }
        }
        if busy {
            Self::Connecting
        } else if o.running.is_empty() {
            Self::Connected
        } else {
            Self::Working
        }
    }
}

const MISPLACED: &str = "請先移到「應用程式」再開啟";

pub fn app_state(o: &Overview) -> AppState {
    let state = |level, text: String| AppState { level, text };
    match Now::new(o) {
        Now::Misplaced => state("attention", MISPLACED.into()),
        Now::Setup => state("setup", "需要完成設定".into()),
        Now::Approval => state("attention", "有操作等待你決定".into()),
        Now::Problem(of, part) if of.is_empty() => {
            state("attention", format!("{}需要處理", part.name))
        }
        Now::Problem(of, part) => state("attention", format!("「{of}」的{}需要處理", part.name)),
        Now::Connecting => state("busy", "連線中".into()),
        Now::Working => state("ok", "正在處理訊息".into()),
        Now::Connected => state("ok", "已連線".into()),
    }
}

/// The top of the status page.
pub struct Headline {
    pub title: String,
    pub text: String,
}

pub fn headline(o: &Overview) -> Headline {
    let (title, text) = match Now::new(o) {
        Now::Misplaced => (MISPLACED.into(), String::new()),
        Now::Setup => ("還有設定沒有完成".into(), String::new()),
        Now::Approval => (
            match &*o.approvals {
                [one] => format!("{} 等你決定", one.agent.as_deref().unwrap_or("Agent")),
                several => format!("有 {} 個操作等你決定", several.len()),
            },
            "決定之前不會執行這個操作，逾時就不執行。".into(),
        ),
        Now::Problem(of, part) => {
            let title = match (part.item, part.station) {
                ("push", _) => "官方帳號的訊息額度已用完",
                (_, Station::Owner | Station::Account | Station::Url) => "現在收不到 LINE 的訊息",
                (_, Station::Computer | Station::Agent) => "現在無法處理訊息",
            };
            let of = if of.is_empty() {
                of
            } else {
                format!("「{of}」：")
            };
            (format!("{of}{title}"), String::new())
        }
        Now::Connecting => ("正在連線".into(), String::new()),
        Now::Working => (
            match &*o.running {
                [one] => format!("{} 正在處理", one.agent.as_deref().unwrap_or("Agent")),
                several => format!("正在處理 {} 個工作", several.len()),
            },
            String::new(),
        ),
        Now::Connected => (
            "已連線，等你傳訊息".into(),
            match &*o.accounts {
                [line] => format!(
                    "從 LINE 傳給「{}」，由 {} 回覆。",
                    line.account.name,
                    agent_name(line)
                ),
                several => format!("{} 個官方帳號都可以使用。", several.len()),
            },
        ),
    };
    Headline { title, text }
}

fn agent_name(line: &LineOverview) -> &str {
    line.agent.as_ref().map_or("Agent", |agent| &agent.name)
}

/// One station as shown on the way.
pub struct Stop {
    pub name: String,
    pub level: &'static str,
    pub text: String,
    /// The pigeon is here.
    pub is_here: bool,
}

/// The way of the messages of one account.
pub struct Route {
    /// The account, if there are several.
    pub name: String,
    pub link: String,
    pub stops: Vec<Stop>,
}

/// One for each account, or an empty one for the setup.
pub fn routes(o: &Overview) -> Vec<Route> {
    if o.accounts.is_empty() {
        return vec![Route {
            name: String::new(),
            link: String::new(),
            stops: stops(o, None),
        }];
    }
    let several = o.accounts.len() > 1;
    let route = |line: &LineOverview| Route {
        name: if several {
            line.account.name.clone()
        } else {
            String::new()
        },
        link: format!("account?id={}", encode(line.id())),
        stops: stops(o, Some(line)),
    };
    o.accounts.iter().map(route).collect()
}

/// What only waits for an earlier part is no problem of its own, so that one
/// cause does not mark several stations.
fn stops(o: &Overview, line: Option<&LineOverview>) -> Vec<Stop> {
    let rank = |level: &str| match level {
        "bad" | "todo" => 3,
        "busy" => 2,
        "ok" => 1,
        _ => 0,
    };
    let agent = line.and_then(|line| line.agent.as_ref());
    let kind = agent.map(|agent| agent.kind.as_str());
    let kind = kind.or(o.agent_kind.map(|kind| kind.as_str()));
    let platform = o.platforms.iter().find(|p| Some(p.kind.as_str()) == kind);
    let mut parts = vec![public_part(o)];
    parts.extend(line.map(|line| account_parts(o, line)).unwrap_or_default());
    parts.extend(platform.map(platform_parts).unwrap_or_default());

    // At home, unless it works or cannot get past something.
    let id = line.map(|line| &line.account.channel);
    let here = if o.in_setup() {
        Station::Computer
    } else if o.approvals.iter().any(|a| Some(&a.channel) == id) {
        Station::Agent
    } else if let Some(part) = parts.iter().find(|part| part.is_problem()) {
        part.station
    } else if o.running.iter().any(|run| Some(&run.channel) == id) {
        Station::Agent
    } else {
        Station::Computer
    };
    let agent_name = match (agent, platform) {
        (Some(agent), _) => agent.name.as_str(),
        (None, Some(p)) => p.kind.name(),
        (None, None) => "Agent",
    };
    [
        (Station::Owner, "你的 LINE"),
        (Station::Account, "官方帳號"),
        (Station::Url, "公開網址"),
        (Station::Computer, "這台電腦"),
        (Station::Agent, agent_name),
    ]
    .map(|(station, name)| {
        let level = parts
            .iter()
            .filter(|part| part.station == station)
            .map(|part| part.level)
            .max_by_key(|level| rank(level))
            .unwrap_or("off");
        let text = match (level, station) {
            ("bad" | "todo", Station::Url) if is_offline(o) => "離線",
            ("bad" | "todo", _) => "需要處理",
            ("busy", Station::Agent) if platform.is_some_and(|p| p.signing_in) => "登入中",
            ("busy", Station::Agent) => "檢查中",
            ("busy", _) => "連線中",
            ("ok", Station::Owner) => "已配對",
            ("ok", Station::Account) => line.map_or("", |line| &line.account.name),
            ("ok", Station::Url) => public_name(o.public.kind),
            ("ok", Station::Computer) => agent.map_or("", |agent| folder_name(&agent.working_dir)),
            ("ok", Station::Agent) => "已登入",
            (_, Station::Owner) => "尚未配對",
            (_, Station::Account) if line.is_some() => "等待中",
            (_, Station::Url) if o.public.kind.is_some() => "等待中",
            _ => "尚未設定",
        };
        Stop {
            name: name.into(),
            level: if level == "todo" { "bad" } else { level },
            text: text.into(),
            is_here: station == here,
        }
    })
    .into()
}

fn is_offline(o: &Overview) -> bool {
    matches!(&o.public_state, PublicState::Running(tunnel)
        if matches!(*tunnel.borrow(), TunnelStatus::Offline { .. }))
}

/// The last part of a path, which says enough when there is little room.
fn folder_name(path: &Path) -> &str {
    let name = path.file_name().and_then(|name| name.to_str());
    name.or(path.to_str()).unwrap_or_default()
}

pub fn public_name(kind: Option<PublicKind>) -> &'static str {
    match kind {
        Some(PublicKind::Quick) => "臨時網址",
        Some(PublicKind::Named) => "自己的 Cloudflare Tunnel",
        Some(PublicKind::Own) => "自備網址",
        None => "尚未設定",
    }
}

/// What a setting is now, in one line.
pub struct Value(pub &'static str, pub String);

impl Value {
    /// The first problem, or else what the setting is when it is fine.
    pub fn new(parts: &[Part], item: &str, fine: impl Into<String>) -> Self {
        let mut own = parts.iter().filter(|part| part.item == item);
        let problem = own.clone().find(|part| part.is_problem());
        match problem.or_else(|| own.next()) {
            Some(part) if part.level == "ok" => Self("ok", fine.into()),
            Some(part) => Self(part.level, part.text.clone()),
            None => Self("off", "尚未設定".into()),
        }
    }
}
