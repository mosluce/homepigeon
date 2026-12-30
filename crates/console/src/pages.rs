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
use homepigeon_broker::{show_input, summary, visible};
use homepigeon_core::agent::AgentError;
use homepigeon_engine::{
    AgentKind, AgentState, AutostartState, ChannelId, DirReport, Download, Engine, Finding,
    Folders, Item, Offer, Overview, Platform, PublicKind, PublicState, Refused, Step, Which,
};
use homepigeon_store::{AgentProfile, ApprovalState, Grant, RunDetails, RunRecord, RunState};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;

use crate::{
    Shared,
    accounts::{AccountForm, AgentChoice, agent_choices, answers},
    auth::{Flash, SessionId, is_live},
    parts::{
        AccountView, AppState, Headline, Part, Route, Value, account_views, app_state,
        environment_parts, headline, is_ready, platform_parts, public_name, public_part, routes,
        sandbox_part, shared_parts,
    },
    scope::SandboxView,
};

pub type Console = State<Arc<Shared>>;
pub type Session = Extension<SessionId>;

const PAGE: u32 = 30;

/// What the setting forms need.
pub struct Forms {
    pub o: Overview,
    pub flash: Flash,
    /// The one that the forms are about. Without one, they add one.
    pub account: Option<ChannelId>,
    /// The agents that could answer in it.
    pub choices: Vec<AgentChoice>,
}

/// One of the agent programs, and what to do to use it.
struct PlatformForm {
    p: Platform,
    flash: Flash,
}

impl PlatformForm {
    fn parts(&self) -> Vec<Part> {
        let mut parts = platform_parts(&self.p);
        parts.extend(sandbox_part(&self.p));
        parts
    }

    fn kind(&self) -> &'static str {
        self.p.kind.as_str()
    }

    fn name(&self) -> &'static str {
        self.p.kind.name()
    }

    fn program(&self) -> &str {
        let current = self.p.program.as_deref().unwrap_or_default();
        self.flash.typed(self.kind()).unwrap_or(current)
    }

    /// Whether the path that was typed is wrong.
    fn is_wrong(&self) -> bool {
        self.flash.item == self.kind() && self.flash.wrong("program").is_some()
    }

    fn value(&self) -> Value {
        if !self.p.used {
            return Value("off", "未使用".into());
        }
        Value::new(&self.parts(), self.kind(), "已登入")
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

pub fn kind_name(kind: &str) -> &str {
    AgentKind::parse(kind).map_or(kind, |kind| kind.name())
}

impl Forms {
    fn platform_form(&self, p: &Platform) -> PlatformForm {
        PlatformForm {
            p: p.clone(),
            flash: self.flash.clone(),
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

    /// The accounts that the agent answers.
    fn answers(&self, agent: &AgentProfile) -> String {
        answers(&self.o, agent.id)
    }

    fn accounts(&self) -> Vec<AccountView> {
        account_views(&self.o)
    }

    fn sandbox(&self, agent: &AgentProfile) -> SandboxView {
        SandboxView::new(&self.o, agent)
    }

    pub fn account(&self) -> Option<AccountForm<'_>> {
        let line = self.o.account(self.account.as_ref()?)?;
        Some(AccountForm { o: &self.o, line })
    }

    /// The credentials of the account were deleted.
    pub fn no_credentials(&self) -> bool {
        self.account().is_some_and(|a| a.no_credentials())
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

    fn public(&self) -> Part {
        public_part(&self.o)
    }

    fn public_value(&self) -> Value {
        let kind = public_name(self.o.public.kind);
        let part = public_part(&self.o);
        if part.level == "busy" {
            return Value("busy", format!("{kind}，連線中"));
        }
        Value::new(&[part], "public", format!("{kind}，已連線"))
    }

    pub fn has_kind(&self, kind: &str) -> bool {
        self.o.public.kind.is_some_and(|k| k.as_str() == kind)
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

    fn typed_dir(&self) -> &str {
        self.flash.typed("working-dir").unwrap_or_default()
    }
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
    /// The official account. Empty if it is not known.
    account: String,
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
            account: match (&run.account, run.account_removed) {
                (Some(name), true) => format!("「{name}」（已移除）"),
                (Some(name), false) => format!("「{name}」"),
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
    /// The official account it works for. Empty if the page says it already.
    account: String,
    tool: String,
    /// What it wants to do and to what, if that is known.
    summary: Option<(&'static str, String)>,
    /// Which one of its run this is, from 1.
    number: u32,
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
            account: String::new(),
            tool: visible(&request.tool),
            summary: summary(request),
            number: 1,
            input: show_input(request.input.expose()),
            state: match state {
                ApprovalState::Pending => "等待決定",
                ApprovalState::Allowed => "已允許",
                ApprovalState::Granted(Grant::Run) => "自動允許（這次工作都允許）",
                ApprovalState::Granted(Grant::Hour) => "自動允許（1 小時內都允許）",
                ApprovalState::Granted(Grant::Yolo) => "自動允許（yolo 模式）",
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
            "environment" => self.f.o.agent_kind.map_or("", AgentKind::as_str),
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
    routes: Vec<Route>,
    parts: Vec<Part>,
    accounts: Vec<AccountView>,
    /// Agents that do not ask.
    yolo: Vec<AgentProfile>,
    unfinished: bool,
    running: Vec<RunView>,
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
    sandbox: Offer,
    target: Target,
}

#[derive(Template)]
#[template(path = "agent.html")]
struct AgentPage {
    flash: Flash,
    target: Target,
    /// The one to change.
    agent: Option<AgentProfile>,
    /// The accounts that it answers.
    answers: String,
    sandbox: Option<SandboxView>,
    /// Shared with other agents, but not with this one.
    suggested: Vec<String>,
    path: String,
    kinds: [AgentKind; 2],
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
    /// Not empty if the folder is shared with the agent, instead of being where
    /// it works.
    pub shared: String,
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
            ("shared", &self.shared),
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

    fn is_shared(&self) -> bool {
        !self.shared.is_empty()
    }

    /// Where the owner came from.
    fn back(&self) -> String {
        if self.is_first() {
            "./".into()
        } else if self.is_shared() {
            format!("agent?agent={}#sandbox", encode(&self.agent))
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
    let account = o.setup_account().map(|line| line.account.channel.clone());
    Ok(show(&SetupPage {
        f: Forms {
            choices: agent_choices(&shared, &o, account.as_ref(), &flash.input).await?,
            account,
            o,
            flash,
        },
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
        headline: headline(&o),
        routes: routes(&o),
        parts: shared_parts(&o),
        accounts: account_views(&o),
        yolo: o.agents.iter().filter(|a| a.yolo).cloned().collect(),
        unfinished: o.in_setup(),
        running: o.running.iter().map(RunView::new).collect(),
        approvals: o
            .approvals
            .iter()
            .map(|a| {
                let state = ApprovalState::Pending;
                let account = o.account(&a.channel);
                ApprovalView {
                    number: a.number,
                    account: account.map_or(String::new(), |line| line.account.name.clone()),
                    ..ApprovalView::new(&a.request, a.agent.as_deref(), state)
                }
            })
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
    shared.engine.watch_platforms();
    let o = shared.engine.overview().await?;
    let flash = take_flash(&shared, &session, &headers);
    let (autostart, program) = shared.engine.autostart().await;
    // The settings of the only account are here, too.
    let account = match &*o.accounts {
        [line] => Some(line.account.channel.clone()),
        _ => None,
    };
    let choices = match &account {
        Some(id) => agent_choices(&shared, &o, Some(id), "").await?,
        None => Vec::new(),
    };
    Ok(show(&SettingsPage {
        f: Forms {
            o,
            flash,
            account,
            choices,
        },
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
        answers: agent.map_or(String::new(), |agent| answers(&o, agent.id)),
        sandbox: agent.map(|agent| SandboxView::new(&o, agent)),
        suggested: agent.map_or(Vec::new(), |agent| suggested(&o, agent)),
        agent: agent.cloned(),
        target,
        path,
        kinds: AgentKind::ALL,
    }))
}

fn suggested(o: &Overview, agent: &AgentProfile) -> Vec<String> {
    let own = &agent.scope.folders;
    let folders = o.agents.iter().flat_map(|agent| &agent.scope.folders);
    let mut paths: Vec<_> = folders
        .map(|folder| &folder.path)
        .filter(|path| !own.iter().any(|folder| folder.path == **path))
        .map(|path| path.display().to_string())
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

pub fn confirm_working_dir(
    agent: AgentKind,
    report: &DirReport,
    sandbox: Offer,
    target: Target,
) -> Response {
    show(&WorkingDirPage {
        flash: Flash::default(),
        agent,
        path: report.path.to_string_lossy().into_owned(),
        project_files: report.project_files.clone(),
        broad: report.broad,
        sandbox,
        target,
    })
}
