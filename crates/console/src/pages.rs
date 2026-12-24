//! The pages, rendered on the server.

use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};

use askama::Template;
use axum::{
    Extension, Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use homepigeon_broker::{Push, show_input, visible};
use homepigeon_channel_line::link::LinkState;
use homepigeon_core::{agent::AgentError, tunnel::TunnelStatus};
use homepigeon_engine::{
    AgentKind, AgentState, AutostartState, DirReport, Download, Engine, Finding, Folders, Item,
    LineState, Overview, PublicKind, PublicState, Refused, Step,
};
use homepigeon_store::{ApprovalState, PairingStatus, RunDetails, RunRecord, RunState};
use serde::{Deserialize, Serialize};

use crate::{
    Shared,
    auth::{Flash, SessionId, is_live},
};

type Console = State<Arc<Shared>>;
type Session = Extension<SessionId>;

const PAGE: u32 = 30;

/// One line of the status.
struct Part {
    name: String,
    /// `ok`, `busy`, `bad`, `todo`, `note` or `off`.
    level: &'static str,
    text: String,
    /// What to do about it.
    hint: String,
    station: Station,
    /// The setting where it can be changed, or empty.
    item: &'static str,
}

/// Where a message passes on its way, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Station {
    Owner,
    Account,
    Url,
    Computer,
    Agent,
}

impl Part {
    fn new(name: impl Into<String>, level: &'static str, text: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            level,
            text: text.into(),
            hint: String::new(),
            station: Station::Agent,
            item: "agent",
        }
    }

    fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    fn at(mut self, station: Station, item: &'static str) -> Self {
        (self.station, self.item) = (station, item);
        self
    }

    fn is_problem(&self) -> bool {
        matches!(self.level, "bad" | "todo")
    }
}

/// What the setting forms need.
struct Forms {
    o: Overview,
    flash: Flash,
}

impl Forms {
    fn agent(&self) -> Vec<Part> {
        agent_parts(&self.o)
    }

    fn environment(&self) -> Vec<Part> {
        environment_parts(&self.o)
    }

    /// Whether the check can end.
    fn may_continue(&self) -> bool {
        self.o.environment.is_done(&self.o.agent)
    }

    /// The check goes on by itself, so the page should keep up with it.
    fn is_checking(&self) -> bool {
        match self.o.agent {
            AgentState::Checking => true,
            AgentState::Ready(_) => {
                self.o.next_step() == Some(Step::Environment)
                    && self.o.environment.place == Finding::Fine
                    && !self.may_continue()
                    && !self.may_skip()
            }
            AgentState::NotChosen | AgentState::Problem(_) => false,
        }
    }

    /// Whether the check stopped at something that can wait.
    fn may_skip(&self) -> bool {
        matches!(self.o.agent, AgentState::Ready(_))
            && self.o.environment.place == Finding::Fine
            && Item::ALL
                .iter()
                .any(|item| matches!(self.o.environment.finding(*item), Finding::Problem(_)))
    }

    /// Whether anything stops the check. Signing in has its own buttons.
    fn may_check_again(&self) -> bool {
        self.may_skip()
            || matches!(&self.o.agent, AgentState::Problem(e) if *e != AgentError::NotSignedIn)
    }

    fn agent_name(&self) -> &'static str {
        name_of(self.o.agent_kind)
    }

    fn agent_command(&self) -> &'static str {
        self.o.agent_kind.map_or("", AgentKind::as_str)
    }

    /// What to run in a terminal to install or update the agent, and where to
    /// read about it.
    fn install(&self) -> Option<(&'static str, &'static str)> {
        let kind = self.o.agent_kind?;
        matches!(
            self.o.agent,
            AgentState::Problem(AgentError::NotFound | AgentError::TooOld { .. })
        )
        .then(|| (kind.install_command(), kind.install_guide()))
    }

    fn install_question(&self) -> Option<&'static str> {
        self.o.agent_kind?.install_question()
    }

    /// The command to sign in with a terminal, if that is what is missing.
    fn sign_in(&self) -> Option<&'static str> {
        let kind = self.o.agent_kind?;
        (self.o.agent == AgentState::Problem(AgentError::NotSignedIn))
            .then(|| kind.sign_in_command())
    }

    fn terminal(&self) -> &'static str {
        if cfg!(windows) {
            "PowerShell"
        } else {
            "終端機"
        }
    }

    fn agents(&self) -> [(AgentKind, &'static str); 2] {
        AgentKind::ALL.map(|kind| {
            let maker = match kind {
                AgentKind::Claude => "Anthropic 的 agent，使用你的 Claude 帳號。",
                AgentKind::Codex => "OpenAI 的 agent，使用你的 ChatGPT 帳號。",
            };
            (kind, maker)
        })
    }

    fn public(&self) -> Vec<Part> {
        public_parts(&self.o)
    }

    /// The webhook of another service that is still set at LINE.
    fn foreign_webhook(&self) -> Option<String> {
        match &self.o.public_state {
            PublicState::Running { webhook, .. } => match &*webhook.borrow() {
                LinkState::NeedsConsent { current } => Some(current.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    fn needs_cloudflared(&self) -> bool {
        matches!(self.o.public_state, PublicState::NeedsCloudflared)
    }

    fn release(&self) -> Option<(String, &'static str, String)> {
        let release = Engine::cloudflared_release()?;
        Some((megabytes(release.size), release.version, release.url))
    }

    fn downloaded(&self) -> Option<String> {
        match self.o.download {
            Download::Running(bytes) => Some(megabytes(bytes)),
            _ => None,
        }
    }

    fn download_error(&self) -> &str {
        match &self.o.download {
            Download::Failed(reason) => reason,
            _ => "",
        }
    }

    fn pairing_code(&self) -> &str {
        self.o.pairing_code.as_ref().map_or("", |c| c.expose())
    }

    fn pairing_note(&self) -> &'static str {
        match self.o.pairing {
            PairingStatus::Expired => "配對碼已過期，請重新產生。",
            PairingStatus::Locked => "錯誤嘗試太多次，配對碼已失效，請重新產生。",
            PairingStatus::Idle | PairingStatus::Waiting { .. } => "",
        }
    }

    fn pairing_minutes(&self) -> u64 {
        match self.o.pairing {
            PairingStatus::Waiting { expires_at } => expires_at
                .duration_since(SystemTime::now())
                .unwrap_or_default()
                .as_secs()
                .div_ceil(60),
            _ => 0,
        }
    }

    fn public_kind(&self) -> &str {
        if self.flash.error && !self.flash.kind.is_empty() {
            return &self.flash.kind;
        }
        self.o.public.kind.map_or("quick", PublicKind::as_str)
    }

    fn public_url(&self) -> &str {
        self.flash.typed("public").unwrap_or(&self.o.public.url)
    }

    fn public_port(&self) -> String {
        if self.flash.error && !self.flash.port.is_empty() {
            return self.flash.port.clone();
        }
        self.o.public.port.to_string()
    }

    fn typed_program(&self) -> &str {
        let current = self.o.agent_program.as_deref().unwrap_or_default();
        self.flash.typed("agent").unwrap_or(current)
    }

    fn typed_dir(&self) -> &str {
        let current = self.o.working_dir.as_deref().unwrap_or_default();
        self.flash.typed("working-dir").unwrap_or(current)
    }

    /// What a setting is now, in one line.
    fn value(&self, item: &str) -> Value {
        let parts = all_parts(&self.o);
        let mut own = parts.iter().filter(|part| part.item == item);
        if let Some(part) = own.clone().find(|part| part.is_problem()) {
            return Value(part.level, part.text.clone());
        }
        let Some(part) = own.next() else {
            return Value("off", "尚未設定".into());
        };
        let text = match (item, part.level, &self.o.account) {
            ("public", "ok", _) => format!("{}，已連線", kind_name(self.o.public.kind)),
            ("public", "busy", _) => format!("{}，連線中", kind_name(self.o.public.kind)),
            ("line", "ok", Some(account)) => {
                format!("已連結「{}」（{}）", account.name, account.basic_id)
            }
            ("pairing", "ok", _) => "已配對一個 LINE 帳號".into(),
            ("agent", "ok", _) => "已登入".into(),
            _ => part.text.clone(),
        };
        Value(part.level, text)
    }

    fn push_is(&self, push: &str) -> bool {
        self.o.push == Push::from_setting(Some(push))
    }
}

/// The level as in [`Part`], and the text.
struct Value(&'static str, String);

fn kind_name(kind: Option<PublicKind>) -> &'static str {
    match kind {
        Some(PublicKind::Quick) => "臨時網址",
        Some(PublicKind::Named) => "自己的 Cloudflare Tunnel",
        Some(PublicKind::Own) => "自備網址",
        None => "尚未設定",
    }
}

fn name_of(kind: Option<AgentKind>) -> &'static str {
    kind.map_or("Agent", AgentKind::name)
}

/// The agent, and then its sign-in if it got that far.
fn agent_parts(o: &Overview) -> Vec<Part> {
    let name = name_of(o.agent_kind);
    let sign_in = |level, text: &str| Part::new(format!("登入 {name}"), level, text);
    match &o.agent {
        AgentState::NotChosen => vec![Part::new(name, "off", "尚未選擇")],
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
                if o.signing_in {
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
fn environment_parts(o: &Overview) -> Vec<Part> {
    if let Finding::Problem(problem) = &o.environment.place {
        return vec![Part::new("安裝位置", "bad", problem.clone())];
    }
    let mut parts = agent_parts(o);
    if !matches!(o.agent, AgentState::Ready(_)) {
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

fn public_parts(o: &Overview) -> Vec<Part> {
    const URL: &str = "公開網址";
    const WEBHOOK: &str = "LINE webhook";
    match &o.line {
        LineState::Problem(problem) => {
            let part = Part::new(URL, "off", "等待 LINE 啟動").hint(problem.clone());
            return vec![part.at(Station::Url, "public")];
        }
        LineState::NoPort(problem) => {
            return vec![Part::new(URL, "bad", problem.clone()).at(Station::Url, "public")];
        }
        LineState::NotConfigured | LineState::Starting | LineState::Running(_) => {}
    }
    let url = |level, text: String| Part::new(URL, level, text).at(Station::Url, "public");
    let (tunnel, webhook) = match &o.public_state {
        PublicState::NotConfigured if o.public.kind.is_none() => {
            return vec![url("off", "尚未設定".into())];
        }
        PublicState::NotConfigured => return vec![url("busy", "準備中".into())],
        PublicState::NeedsCloudflared => {
            return vec![
                url("bad", "這台電腦沒有 cloudflared".into())
                    .hint("請在公開網址的設定同意下載，或自行安裝。"),
            ];
        }
        PublicState::Problem(problem) => return vec![url("bad", problem.clone())],
        PublicState::Running {
            tunnel, webhook, ..
        } => (tunnel.borrow().clone(), webhook.borrow().clone()),
    };
    let tunnel = match tunnel {
        TunnelStatus::Starting => url("busy", "連線中，通常需要不到一分鐘".into()),
        TunnelStatus::Online { public_url } => url("ok", public_url),
        TunnelStatus::Offline { reason } => {
            url("bad", format!("離線：{reason}")).hint(match o.public.kind {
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
    };
    let needs_consent = matches!(webhook, LinkState::NeedsConsent { .. });
    let webhook = match webhook {
        LinkState::NoTunnel => Part::new(WEBHOOK, "off", "等待公開網址"),
        LinkState::Checking => Part::new(WEBHOOK, "busy", "請 LINE 測試連線中"),
        LinkState::NeedsConsent { .. } => {
            // The consent is asked for there.
            Part::new(WEBHOOK, "bad", "官方帳號目前使用其他服務的 webhook")
                .hint("請在公開網址的設定確認是否改用這台電腦。")
        }
        LinkState::WebhookOff => Part::new(WEBHOOK, "bad", "官方帳號沒有開啟「Use webhook」")
            .hint("請到 LINE Developers 的 Messaging API 分頁，或 LINE Official Account Manager 的「設定 → 回應設定」開啟 Webhook。開啟後會自動偵測。"),
        LinkState::Problem(problem) => {
            Part::new(WEBHOOK, "bad", problem).hint("會自動重試。")
        }
        LinkState::Connected { webhook_url } => Part::new(WEBHOOK, "ok", webhook_url),
    };
    let item = match webhook.level {
        "bad" if needs_consent => "public",
        _ => "",
    };
    vec![tunnel, webhook.at(Station::Account, item)]
}

fn all_parts(o: &Overview) -> Vec<Part> {
    // One line is enough here.
    let mut parts = agent_parts(o);
    if parts.len() > 1 {
        let ready = matches!(o.agent, AgentState::Ready(_));
        parts.remove(usize::from(ready));
    }
    let dir = match &o.working_dir {
        None => Part::new("工作目錄", "off", "尚未選擇"),
        Some(dir) if o.working_dir_exists => Part::new("工作目錄", "ok", dir.clone()),
        Some(dir) => Part::new("工作目錄", "bad", format!("找不到 {dir}"))
            .hint("請在設定重新選擇，在那之前不會執行任何工作。"),
    };
    parts.push(dir.at(Station::Computer, "working-dir"));
    let account = o.account.as_ref().map(|a| a.name.as_str());
    let line = match (&o.line, account) {
        (LineState::Problem(problem), _) => {
            Part::new("LINE", "bad", problem.clone()).hint("會自動重試。")
        }
        (LineState::NoPort(_), _) => Part::new("LINE", "off", "等待連接埠"),
        (LineState::Running(_), Some(name)) => Part::new("LINE", "ok", name),
        (_, Some(name)) => Part::new("LINE", "busy", format!("{name}（啟動中）"))
            .hint("如果系統詢問是否允許存取金鑰，請選擇允許。"),
        (_, None) => Part::new("LINE", "off", "尚未設定"),
    };
    parts.push(line.at(Station::Account, "line"));
    parts.extend(public_parts(o));
    let pairing = if o.paired {
        Part::new("配對", "ok", "已配對，只接受這個 LINE 帳號的訊息")
    } else {
        Part::new("配對", "off", "尚未配對，不接受任何人的訊息")
    };
    parts.push(pairing.at(Station::Owner, "pairing"));
    if o.push_quota_exhausted {
        parts.push(
            Part::new("通知", "bad", "官方帳號的訊息額度已用完")
                .hint("結果仍會保留，在 LINE 點「查看結果」或傳送任何訊息即可取得。")
                .at(Station::Account, "push"),
        );
    }
    parts
}

/// For the icon of the desktop app. Holds nothing from the messages.
#[derive(Serialize)]
pub struct AppState {
    /// `setup`, `attention`, `busy` or `ok`.
    level: &'static str,
    text: String,
}

/// What the owner most needs to know. The icon and the status page both say it.
enum Now<'a> {
    Misplaced,
    Setup,
    Approval,
    Problem(&'a Part),
    Connecting,
    Working,
    Connected,
}

impl<'a> Now<'a> {
    fn new(o: &Overview, parts: &'a [Part]) -> Self {
        if let Finding::Problem(_) = o.environment.place {
            return Self::Misplaced;
        }
        if o.in_setup() {
            return Self::Setup;
        }
        if !o.approvals.is_empty() {
            return Self::Approval;
        }
        if let Some(part) = parts.iter().find(|part| part.is_problem()) {
            return Self::Problem(part);
        }
        if parts.iter().any(|part| part.level == "busy") {
            return Self::Connecting;
        }
        if o.running.is_some() {
            Self::Working
        } else {
            Self::Connected
        }
    }
}

fn app_state(o: &Overview) -> AppState {
    let state = |level, text: String| AppState { level, text };
    match Now::new(o, &all_parts(o)) {
        Now::Misplaced => state("attention", MISPLACED.into()),
        Now::Setup => state("setup", "需要完成設定".into()),
        Now::Approval => state("attention", "有操作等待你決定".into()),
        Now::Problem(part) => state("attention", format!("{}需要處理", part.name)),
        Now::Connecting => state("busy", "連線中".into()),
        Now::Working => state("ok", "正在處理訊息".into()),
        Now::Connected => state("ok", "已連線".into()),
    }
}

const MISPLACED: &str = "請先移到「應用程式」再開啟";

/// The top of the status page.
struct Headline {
    title: String,
    text: String,
}

fn headline(o: &Overview, parts: &[Part]) -> Headline {
    let agent = name_of(o.agent_kind);
    let (title, text) = match Now::new(o, parts) {
        Now::Misplaced => (MISPLACED.into(), String::new()),
        Now::Setup => ("還有設定沒有完成".into(), String::new()),
        Now::Approval => (
            format!("{agent} 等你決定"),
            "決定之前不會執行這個操作，逾時就不執行。".into(),
        ),
        Now::Problem(part) => {
            let title = match (part.item, part.station) {
                ("push", _) => "官方帳號的訊息額度已用完",
                (_, Station::Owner | Station::Account | Station::Url) => "現在收不到 LINE 的訊息",
                (_, Station::Computer | Station::Agent) => "現在無法處理訊息",
            };
            (title.into(), String::new())
        }
        Now::Connecting => ("正在連線".into(), String::new()),
        Now::Working => (format!("{agent} 正在處理"), String::new()),
        Now::Connected => {
            let account = o.account.as_ref().map_or("", |a| a.name.as_str());
            let text = format!("從 LINE 傳給「{account}」，由 {agent} 回覆。");
            ("已連線，等你傳訊息".into(), text)
        }
    };
    Headline { title, text }
}

/// One station as shown on the way.
struct Stop {
    name: &'static str,
    level: &'static str,
    text: String,
    /// The pigeon is here.
    is_here: bool,
}

/// The way of a message. What only waits for an earlier part is no problem of
/// its own, so that one cause does not mark several stations.
fn route(o: &Overview, parts: &[Part]) -> Vec<Stop> {
    let rank = |level: &str| match level {
        "bad" | "todo" => 3,
        "busy" => 2,
        "ok" => 1,
        _ => 0,
    };
    // At home, unless it works or cannot get past something.
    let here = match Now::new(o, parts) {
        Now::Approval | Now::Working => Station::Agent,
        Now::Problem(part) => part.station,
        _ => Station::Computer,
    };
    [
        (Station::Owner, "你的 LINE"),
        (Station::Account, "官方帳號"),
        (Station::Url, "公開網址"),
        (Station::Computer, "這台電腦"),
        (Station::Agent, name_of(o.agent_kind)),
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
            ("busy", Station::Agent) if o.signing_in => "登入中",
            ("busy", Station::Agent) => "檢查中",
            ("busy", _) => "連線中",
            ("ok", Station::Owner) => "已配對",
            ("ok", Station::Account) => o.account.as_ref().map_or("", |a| a.name.as_str()),
            ("ok", Station::Url) => kind_name(o.public.kind),
            ("ok", Station::Computer) => o.working_dir.as_deref().map_or("", folder_name),
            ("ok", Station::Agent) => "已登入",
            (_, Station::Owner) => "尚未配對",
            (_, Station::Account) if o.account.is_some() => "等待中",
            (_, Station::Url) if o.public.kind.is_some() => "等待中",
            _ => "尚未設定",
        };
        Stop {
            name,
            level: if level == "todo" { "bad" } else { level },
            text: text.into(),
            is_here: station == here,
        }
    })
    .into()
}

fn is_offline(o: &Overview) -> bool {
    matches!(&o.public_state, PublicState::Running { tunnel, .. }
        if matches!(*tunnel.borrow(), TunnelStatus::Offline { .. }))
}

/// The last part of a path, which says enough when there is little room.
fn folder_name(path: &str) -> &str {
    let name = std::path::Path::new(path).file_name();
    name.and_then(|name| name.to_str()).unwrap_or(path)
}

pub async fn app(State(shared): Console) -> Result<Json<AppState>, Failed> {
    Ok(Json(app_state(&shared.engine.overview().await?)))
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

fn ago(time: SystemTime) -> String {
    let passed = SystemTime::now().duration_since(time).unwrap_or_default();
    match passed.as_secs() {
        0..60 => "剛剛".into(),
        seconds @ 60..3600 => format!("{} 分鐘前", seconds / 60),
        seconds @ 3600..86400 => format!("{} 小時前", seconds / 3600),
        seconds => format!("{} 天前", seconds / 86400),
    }
}

fn lasted(time: Duration) -> String {
    match (time.as_secs() / 60, time.as_secs() % 60) {
        (0, seconds) => format!("{seconds} 秒"),
        (minutes, seconds) => format!("{minutes} 分 {seconds} 秒"),
    }
}

/// A run as shown in lists.
struct RunView {
    id: i64,
    state: &'static str,
    level: &'static str,
    prompt: String,
    when: String,
    lasted: String,
    missing: Vec<String>,
}

impl RunView {
    fn new(run: &RunRecord) -> Self {
        let (state, level) = match run.state {
            RunState::Queued => ("排隊中", "off"),
            RunState::Running => ("執行中", "busy"),
            RunState::Succeeded => ("完成", "ok"),
            RunState::Failed => ("失敗", "bad"),
            RunState::Stopped => ("已停止", "off"),
            RunState::Interrupted => ("中斷", "bad"),
            RunState::Expired => ("過久未執行", "off"),
        };
        let end = run.finished_at.unwrap_or_else(SystemTime::now);
        let time = run.started_at.and_then(|at| end.duration_since(at).ok());
        let missing = run.missing.iter().map(|server| {
            let status = match server.status.as_str() {
                "needs-auth" => "需要在 agent 重新授權",
                "pending" => "沒有在時限內連線",
                "failed" => "連線失敗",
                other => other,
            };
            format!("{}：{status}", server.name)
        });
        Self {
            id: run.id,
            state,
            level,
            prompt: run.prompt.expose().clone(),
            when: ago(run.created_at),
            lasted: time.map(lasted).unwrap_or_default(),
            missing: missing.collect(),
        }
    }
}

struct ApprovalView {
    id: String,
    tool: String,
    input: String,
    state: &'static str,
}

impl ApprovalView {
    fn new(request: &homepigeon_core::agent::ApprovalRequest, state: ApprovalState) -> Self {
        Self {
            id: request.id.as_str().to_string(),
            tool: visible(&request.tool),
            input: show_input(request.input.expose()),
            state: match state {
                ApprovalState::Pending => "等待決定",
                ApprovalState::Allowed => "已允許",
                ApprovalState::Denied => "已拒絕",
                ApprovalState::TimedOut => "逾時，沒有執行",
                ApprovalState::Void => "已失效，沒有執行",
            },
        }
    }
}

#[derive(Template)]
#[template(path = "setup.html")]
struct SetupPage {
    f: Forms,
    step: &'static str,
    steps: Vec<(&'static str, &'static str)>,
}

impl SetupPage {
    /// Whether the form with the wrong input is not on this page.
    fn flash_on_top(&self) -> bool {
        let item = match self.step {
            "environment" => "agent",
            step => step,
        };
        self.f.flash.field.is_empty() || self.f.flash.item != item
    }
}

#[derive(Template)]
#[template(path = "status.html")]
struct StatusPage {
    flash: Flash,
    headline: Headline,
    route: Vec<Stop>,
    parts: Vec<Part>,
    unfinished: bool,
    running: Option<RunView>,
    queued: u32,
    approvals: Vec<ApprovalView>,
    recent: Vec<RunView>,
}

#[derive(Template)]
#[template(path = "history.html")]
struct HistoryPage {
    flash: Flash,
    runs: Vec<RunView>,
    older: Option<i64>,
}

#[derive(Template)]
#[template(path = "run.html")]
struct RunPage {
    flash: Flash,
    run: RunView,
    messages: Vec<String>,
    approvals: Vec<ApprovalView>,
}

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsPage {
    f: Forms,
    /// The setting that is unfolded.
    open: String,
    autostart: AutostartState,
    /// Why it is not known.
    autostart_problem: String,
    program: String,
}

#[derive(Template)]
#[template(path = "folders.html")]
struct FoldersPage {
    flash: Flash,
    folders: Folders,
    with_hidden: bool,
}

#[derive(Template)]
#[template(path = "working_dir.html")]
struct WorkingDirPage {
    flash: Flash,
    agent: AgentKind,
    path: String,
    project_files: Vec<&'static str>,
    broad: bool,
}

pub fn show(page: &impl Template) -> Response {
    match page.render() {
        Ok(html) => Html(html).into_response(),
        Err(error) => {
            tracing::error!(%error, "a page could not be rendered");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

pub struct Failed(Refused);

impl From<Refused> for Failed {
    fn from(error: Refused) -> Self {
        Self(error)
    }
}

impl IntoResponse for Failed {
    fn into_response(self) -> Response {
        // Its text for the owner does not name the cause.
        tracing::error!(error = ?self.0, "a page could not be prepared");
        (StatusCode::INTERNAL_SERVER_ERROR, self.0.to_string()).into_response()
    }
}

/// The message is for the owner, so the script must not use it up.
pub fn take_flash(shared: &Shared, session: &SessionId, headers: &HeaderMap) -> Flash {
    if is_live(headers) {
        Flash::default()
    } else {
        shared.access.take_flash(session)
    }
}

pub async fn home(State(shared): Console) -> Result<Redirect, Failed> {
    let overview = shared.engine.overview().await?;
    Ok(Redirect::to(if overview.in_setup() {
        "setup"
    } else {
        "status"
    }))
}

pub async fn setup(
    State(shared): Console,
    Extension(session): Session,
    headers: HeaderMap,
) -> Result<Response, Failed> {
    let o = shared.engine.overview().await?;
    let next = o.next_step();
    if next == Some(Step::Environment) {
        shared.engine.go_on_checking();
    }
    let name = |step| match step {
        Step::Agent => ("agent", "選擇 agent"),
        Step::Environment => ("environment", "檢查環境"),
        Step::WorkingDir => ("working-dir", "工作目錄"),
        Step::Line => ("line", "LINE 憑證"),
        Step::Public => ("public", "公開網址"),
        Step::Pairing => ("pairing", "配對"),
    };
    let steps = [
        Step::Agent,
        Step::Environment,
        Step::WorkingDir,
        Step::Line,
        Step::Public,
        Step::Pairing,
    ]
    .map(|step| {
        let state = match next {
            Some(next) if step > next => "todo",
            Some(next) if step == next => "now",
            _ => "done",
        };
        (name(step).1, state)
    });
    let flash = take_flash(&shared, &session, &headers);
    Ok(show(&SetupPage {
        f: Forms { o, flash },
        step: next.map_or("finished", |step| name(step).0),
        steps: steps.into(),
    }))
}

pub async fn status(
    State(shared): Console,
    Extension(session): Session,
    headers: HeaderMap,
) -> Result<Response, Failed> {
    let o = shared.engine.overview().await?;
    let recent = shared.engine.runs(None, 5).await?;
    let parts = all_parts(&o);
    Ok(show(&StatusPage {
        flash: take_flash(&shared, &session, &headers),
        headline: headline(&o, &parts),
        route: route(&o, &parts),
        parts,
        unfinished: o.in_setup(),
        running: o.running.as_ref().map(RunView::new),
        queued: o.queued,
        approvals: o
            .approvals
            .iter()
            .map(|a| ApprovalView::new(&a.request, ApprovalState::Pending))
            .collect(),
        recent: recent.iter().map(RunView::new).collect(),
    }))
}

#[derive(Deserialize)]
pub struct Older {
    before: Option<i64>,
}

pub async fn history(
    State(shared): Console,
    Extension(session): Session,
    Query(older): Query<Older>,
    headers: HeaderMap,
) -> Result<Response, Failed> {
    let runs = shared.engine.runs(older.before, PAGE).await?;
    Ok(show(&HistoryPage {
        flash: take_flash(&shared, &session, &headers),
        older: runs
            .last()
            .filter(|_| runs.len() == PAGE as usize)
            .map(|r| r.id),
        runs: runs.iter().map(RunView::new).collect(),
    }))
}

#[derive(Deserialize)]
pub struct Which {
    id: i64,
}

pub async fn run(State(shared): Console, Query(which): Query<Which>) -> Result<Response, Failed> {
    let Some(RunDetails {
        run,
        messages,
        approvals,
    }) = shared.engine.run_details(which.id).await?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    Ok(show(&RunPage {
        flash: Flash::default(),
        run: RunView::new(&run),
        messages: messages.into_iter().map(|m| m.into_exposed()).collect(),
        approvals: approvals
            .iter()
            .map(|(request, state)| ApprovalView::new(request, *state))
            .collect(),
    }))
}

#[derive(Deserialize)]
pub struct Unfolded {
    #[serde(default)]
    open: String,
}

pub async fn settings(
    State(shared): Console,
    Extension(session): Session,
    Query(unfolded): Query<Unfolded>,
    headers: HeaderMap,
) -> Result<Response, Failed> {
    shared.engine.watch_agent();
    let o = shared.engine.overview().await?;
    let flash = take_flash(&shared, &session, &headers);
    let (autostart, program) = shared.engine.autostart().await;
    Ok(show(&SettingsPage {
        f: Forms { o, flash },
        open: unfolded.open,
        autostart_problem: autostart
            .as_ref()
            .map_or_else(|e| e.to_string(), |_| "".into()),
        autostart: autostart.unwrap_or(AutostartState::Off),
        program: program.display().to_string(),
    }))
}

#[derive(Deserialize)]
pub struct Browse {
    #[serde(default)]
    path: String,
    #[serde(default)]
    hidden: Option<String>,
}

pub async fn folders(
    State(shared): Console,
    Extension(session): Session,
    Query(browse): Query<Browse>,
    headers: HeaderMap,
) -> Result<Response, Failed> {
    let with_hidden = browse.hidden.is_some();
    let folders = shared.engine.folders(&browse.path, with_hidden).await?;
    Ok(show(&FoldersPage {
        flash: take_flash(&shared, &session, &headers),
        folders,
        with_hidden,
    }))
}

pub fn confirm_working_dir(agent: AgentKind, report: &DirReport) -> Response {
    show(&WorkingDirPage {
        flash: Flash::default(),
        agent,
        path: report.path.to_string_lossy().into_owned(),
        project_files: report.project_files.clone(),
        broad: report.broad,
    })
}
