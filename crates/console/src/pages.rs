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
    LineState, Overview, Platform, PublicKind, PublicState, Refused, Step, Which,
};
use homepigeon_store::{
    AgentProfile, ApprovalState, PairingStatus, RunDetails, RunRecord, RunState,
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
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
}

impl Part {
    fn new(name: impl Into<String>, level: &'static str, text: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            level,
            text: text.into(),
            hint: String::new(),
        }
    }

    fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }
}

/// What the setting forms need.
struct Forms {
    o: Overview,
    flash: Flash,
}

/// One of the agent programs, and what to do to use it.
struct PlatformForm {
    p: Platform,
    /// A path that did not work.
    typed: Option<String>,
}

impl PlatformForm {
    fn parts(&self) -> Vec<Part> {
        platform_parts(&self.p)
    }

    fn kind(&self) -> &'static str {
        self.p.kind.as_str()
    }

    fn name(&self) -> &'static str {
        self.p.kind.name()
    }

    fn program(&self) -> &str {
        let program = self.typed.as_ref().or(self.p.program.as_ref());
        program.map_or("", String::as_str)
    }

    fn is_checking(&self) -> bool {
        self.p.used && self.p.state == AgentState::Checking
    }

    /// What to run in a terminal to install or update the program, and where
    /// to read about it.
    fn install(&self) -> Option<(&'static str, &'static str)> {
        let missing = matches!(
            self.p.state,
            AgentState::Problem(AgentError::NotFound | AgentError::TooOld { .. })
        );
        (self.p.used && missing)
            .then(|| (self.p.kind.install_command(), self.p.kind.install_guide()))
    }

    fn install_question(&self) -> Option<&'static str> {
        self.p.kind.install_question()
    }

    /// The command to sign in with a terminal, if that is what is missing.
    fn sign_in(&self) -> Option<&'static str> {
        (self.p.used && self.p.state == AgentState::Problem(AgentError::NotSignedIn))
            .then(|| self.p.kind.sign_in_command())
    }

    fn terminal(&self) -> &'static str {
        if cfg!(windows) {
            "PowerShell"
        } else {
            "終端機"
        }
    }
}

fn kind_name(kind: &str) -> &str {
    AgentKind::parse(kind).map_or(kind, |kind| kind.name())
}

fn is_ready(o: &Overview) -> bool {
    matches!(o.platform(), Some(p) if matches!(p.state, AgentState::Ready(_)))
}

impl Forms {
    fn platform_form(&self, p: &Platform) -> PlatformForm {
        let about = self.flash.about == p.kind.as_str();
        PlatformForm {
            p: p.clone(),
            typed: about.then(|| self.flash.input.clone()),
        }
    }

    fn platforms(&self) -> Vec<PlatformForm> {
        let all = self.o.platforms.iter();
        all.map(|p| self.platform_form(p)).collect()
    }

    /// The one that the setup is about.
    fn platform(&self) -> Option<PlatformForm> {
        self.o.platform().map(|p| self.platform_form(p))
    }

    /// Whether the agent answers the official account.
    fn answers(&self, agent: &AgentProfile) -> bool {
        self.o.agent.as_ref().is_some_and(|a| a.id == agent.id)
    }

    fn kind_name<'a>(&self, agent: &'a AgentProfile) -> &'a str {
        kind_name(&agent.kind)
    }

    fn environment(&self) -> Vec<Part> {
        environment_parts(&self.o)
    }

    /// Whether the check can end.
    fn may_continue(&self) -> bool {
        self.o.environment.is_done(is_ready(&self.o))
    }

    /// The check goes on by itself, so the page should keep up with it.
    fn is_checking(&self) -> bool {
        match self.o.platform().map(|p| &p.state) {
            Some(AgentState::Checking) => true,
            Some(AgentState::Ready(_)) => {
                self.o.next_step() == Some(Step::Environment)
                    && self.o.environment.place == Finding::Fine
                    && !self.may_continue()
                    && !self.may_skip()
            }
            None | Some(AgentState::Problem(_)) => false,
        }
    }

    /// Whether the check stopped at something that can wait.
    fn may_skip(&self) -> bool {
        is_ready(&self.o)
            && self.o.environment.place == Finding::Fine
            && Item::ALL
                .iter()
                .any(|item| matches!(self.o.environment.finding(*item), Finding::Problem(_)))
    }

    /// Whether anything stops the check. Signing in has its own buttons.
    fn may_check_again(&self) -> bool {
        self.may_skip()
            || matches!(self.o.platform().map(|p| &p.state),
                Some(AgentState::Problem(e)) if *e != AgentError::NotSignedIn)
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

    fn has_kind(&self, kind: &str) -> bool {
        self.o.public.kind.is_some_and(|k| k.as_str() == kind)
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

    /// Quick tunnels come without any promise, so offer the other ways.
    fn quick_fails(&self) -> bool {
        self.has_kind("quick")
            && matches!(&self.o.public_state, PublicState::Running { tunnel, .. }
                if matches!(*tunnel.borrow(), TunnelStatus::Offline { .. }))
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

    fn push_is(&self, push: &str) -> bool {
        self.o.push == Push::from_setting(Some(push))
    }
}

/// The program, and then its sign-in if it got that far.
fn platform_parts(p: &Platform) -> Vec<Part> {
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
fn environment_parts(o: &Overview) -> Vec<Part> {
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

fn public_parts(o: &Overview) -> Vec<Part> {
    const URL: &str = "公開網址";
    const WEBHOOK: &str = "LINE webhook";
    if let LineState::Problem(problem) = &o.line {
        return vec![Part::new(URL, "off", "等待 LINE 啟動").hint(problem.clone())];
    }
    let (tunnel, webhook) = match &o.public_state {
        PublicState::NotConfigured if o.public.kind.is_none() => {
            return vec![Part::new(URL, "off", "尚未設定")];
        }
        PublicState::NotConfigured => return vec![Part::new(URL, "busy", "準備中")],
        PublicState::NeedsCloudflared => {
            return vec![
                Part::new(URL, "bad", "這台電腦沒有 cloudflared")
                    .hint("請在公開網址的設定同意下載，或自行安裝。"),
            ];
        }
        PublicState::Problem(problem) => return vec![Part::new(URL, "bad", problem.clone())],
        PublicState::Running {
            tunnel, webhook, ..
        } => (tunnel.borrow().clone(), webhook.borrow().clone()),
    };
    let tunnel = match tunnel {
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
    };
    let webhook = match webhook {
        LinkState::NoTunnel => Part::new(WEBHOOK, "off", "等待公開網址"),
        LinkState::Checking => Part::new(WEBHOOK, "busy", "請 LINE 測試連線中"),
        LinkState::NeedsConsent { .. } => {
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
    vec![tunnel, webhook]
}

fn all_parts(o: &Overview) -> Vec<Part> {
    let mut parts = vec![match &o.agent {
        None => Part::new("Agent", "off", "尚未設定"),
        Some(agent) => {
            let dir = agent.working_dir.display();
            if o.working_dir_exists {
                Part::new("Agent", "ok", format!("由「{}」在 {dir} 回覆", agent.name))
            } else {
                let text = format!("找不到「{}」的工作目錄 {dir}", agent.name);
                Part::new("Agent", "bad", text).hint("請在設定重新選擇，在那之前不會執行任何工作。")
            }
        }
    }];
    if let Some(platform) = o.platform() {
        // One line is enough here.
        let mut lines = platform_parts(platform);
        if lines.len() > 1 {
            lines.remove(usize::from(is_ready(o)));
        }
        parts.extend(lines);
    }
    let account = o.account.as_ref().map(|a| a.name.as_str());
    parts.push(match (&o.line, account) {
        (LineState::Problem(problem), _) => {
            Part::new("LINE", "bad", problem.clone()).hint("會自動重試。")
        }
        (LineState::Running(_), Some(name)) => Part::new("LINE", "ok", name),
        (_, Some(name)) => Part::new("LINE", "busy", format!("{name}（啟動中）"))
            .hint("如果系統詢問是否允許存取金鑰，請選擇允許。"),
        (_, None) => Part::new("LINE", "off", "尚未設定"),
    });
    parts.extend(public_parts(o));
    parts.push(if o.paired {
        Part::new("配對", "ok", "已配對，只接受這個 LINE 帳號的訊息")
    } else {
        Part::new("配對", "off", "尚未配對，不接受任何人的訊息")
    });
    if o.push_quota_exhausted {
        parts.push(
            Part::new("通知", "bad", "官方帳號的訊息額度已用完")
                .hint("結果仍會保留，在 LINE 點「查看結果」或傳送任何訊息即可取得。"),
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

fn app_state(o: &Overview) -> AppState {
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
    let parts = all_parts(o);
    if let Some(part) = parts
        .iter()
        .find(|part| matches!(part.level, "bad" | "todo"))
    {
        return state("attention", format!("{}需要處理", part.name));
    }
    if parts.iter().any(|part| part.level == "busy") {
        return state("busy", "連線中".into());
    }
    state(
        "ok",
        if o.running.is_some() {
            "正在處理訊息"
        } else {
            "已連線"
        }
        .into(),
    )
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
    /// Empty if it is not known.
    agent: String,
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
            agent: match (&run.agent, run.agent_removed) {
                (Some(name), true) => format!("{name}（已移除）"),
                (Some(name), false) => name.clone(),
                (None, _) => String::new(),
            },
            missing: missing.collect(),
        }
    }
}

struct ApprovalView {
    id: String,
    /// The agent that asks.
    agent: String,
    tool: String,
    input: String,
    state: &'static str,
}

impl ApprovalView {
    fn new(
        request: &homepigeon_core::agent::ApprovalRequest,
        agent: Option<&str>,
        state: ApprovalState,
    ) -> Self {
        Self {
            id: request.id.as_str().to_string(),
            agent: agent.map_or("Agent".into(), |name| format!("「{name}」")),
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

#[derive(Template)]
#[template(path = "status.html")]
struct StatusPage {
    flash: Flash,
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
    target: Target,
}

#[derive(Template)]
#[template(path = "working_dir.html")]
struct WorkingDirPage {
    flash: Flash,
    agent: AgentKind,
    path: String,
    project_files: Vec<&'static str>,
    broad: bool,
    target: Target,
}

#[derive(Template)]
#[template(path = "agent.html")]
struct AgentPage {
    flash: Flash,
    target: Target,
    /// The one to change.
    agent: Option<AgentProfile>,
    answers: bool,
    path: String,
    kinds: [AgentKind; 2],
}

#[derive(Template)]
#[template(path = "answer.html")]
struct AnswerPage {
    agent: AgentProfile,
    before: String,
    runs: u32,
}

pub fn encode(text: &str) -> String {
    utf8_percent_encode(text, NON_ALPHANUMERIC).to_string()
}

/// Which agent a folder is chosen for, on the way through the pages. All empty
/// in the setup.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Target {
    /// The id of the one to change.
    pub agent: String,
    pub name: String,
    pub kind: String,
}

impl Target {
    pub fn is_first(&self) -> bool {
        self.agent.is_empty() && self.name.is_empty() && self.kind.is_empty()
    }

    pub fn which(&self) -> Result<Which, Refused> {
        if self.is_first() {
            return Ok(Which::First);
        }
        if !self.agent.is_empty() {
            let id = self.agent.parse().map(Which::Existing);
            return id.map_err(|_| Refused::Invalid("這個 agent 已經不存在。".into()));
        }
        let kind = AgentKind::parse(&self.kind).map(Which::New);
        kind.ok_or_else(|| Refused::Invalid("請選擇平台。".into()))
    }

    /// To add to a link that has a path.
    pub fn query(&self) -> String {
        let fields = [
            ("agent", &self.agent),
            ("name", &self.name),
            ("kind", &self.kind),
        ];
        let fields = fields.into_iter().filter(|(_, value)| !value.is_empty());
        fields
            .map(|(name, value)| format!("&{name}={}", encode(value)))
            .collect()
    }

    /// Where the agent is changed.
    pub fn page(&self, path: &str) -> String {
        format!("agent?path={}{}", encode(path), self.query())
    }

    /// Where the owner came from.
    fn back(&self) -> String {
        if self.is_first() {
            "./".into()
        } else {
            self.page("")
        }
    }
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
    Ok(Redirect::to(if overview.next_step().is_some() {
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
        shared.engine.go_on_checking().await?;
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
    Ok(show(&StatusPage {
        flash: take_flash(&shared, &session, &headers),
        parts: all_parts(&o),
        unfinished: o.next_step().is_some(),
        running: o.running.as_ref().map(RunView::new),
        queued: o.queued,
        approvals: o
            .approvals
            .iter()
            .map(|a| ApprovalView::new(&a.request, a.agent.as_deref(), ApprovalState::Pending))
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
pub struct WhichRun {
    id: i64,
}

pub async fn run(
    State(shared): Console,
    Query(which): Query<WhichRun>,
) -> Result<Response, Failed> {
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
            .map(|(request, state)| ApprovalView::new(request, run.agent.as_deref(), *state))
            .collect(),
    }))
}

pub async fn settings(
    State(shared): Console,
    Extension(session): Session,
    headers: HeaderMap,
) -> Result<Response, Failed> {
    shared.engine.watch_platforms();
    let o = shared.engine.overview().await?;
    let flash = take_flash(&shared, &session, &headers);
    let (autostart, program) = shared.engine.autostart().await;
    Ok(show(&SettingsPage {
        f: Forms { o, flash },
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
    #[serde(flatten)]
    target: Target,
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
        target: browse.target,
    }))
}

/// Adds an agent, or changes the one with the id.
pub async fn agent(
    State(shared): Console,
    Extension(session): Session,
    Query(Browse {
        path, mut target, ..
    }): Query<Browse>,
    headers: HeaderMap,
) -> Result<Response, Failed> {
    let o = shared.engine.overview().await?;
    let found = |id: i64| o.agents.iter().find(|agent| agent.id == id);
    let agent = target.agent.parse().ok().and_then(found);
    let mut path = path;
    match agent {
        Some(agent) => {
            if target.name.is_empty() {
                target.name = agent.name.clone();
            }
            if path.is_empty() {
                path = agent.working_dir.to_string_lossy().into_owned();
            }
            target.kind = String::new();
        }
        None if !target.agent.is_empty() => return Ok(StatusCode::NOT_FOUND.into_response()),
        None if AgentKind::parse(&target.kind).is_none() => {
            let used = o.platforms.iter().find(|p| p.used);
            target.kind = used.map_or("claude", |p| p.kind.as_str()).into();
        }
        None => {}
    }
    Ok(show(&AgentPage {
        flash: take_flash(&shared, &session, &headers),
        answers: agent.is_some() && agent.map(|a| a.id) == o.agent.as_ref().map(|a| a.id),
        agent: agent.cloned(),
        target,
        path,
        kinds: AgentKind::ALL,
    }))
}

/// Before runs are stopped to let another agent answer.
pub async fn confirm_answer(shared: &Shared, agent: i64, runs: u32) -> Response {
    let o = match shared.engine.overview().await {
        Ok(o) => o,
        Err(error) => return Failed(error).into_response(),
    };
    let Some(agent) = o.agents.into_iter().find(|a| a.id == agent) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    show(&AnswerPage {
        agent,
        before: o.agent.map(|a| a.name).unwrap_or_default(),
        runs,
    })
}

pub fn confirm_working_dir(agent: AgentKind, report: &DirReport, target: Target) -> Response {
    show(&WorkingDirPage {
        flash: Flash::default(),
        agent,
        path: report.path.to_string_lossy().into_owned(),
        project_files: report.project_files.clone(),
        broad: report.broad,
        target,
    })
}
