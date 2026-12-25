//! What the broker itself says to the owner.

use std::time::Duration;

use homepigeon_core::agent::AgentError;
use homepigeon_store::Workload;

pub const TEXT_ONLY: &str = "目前只支援文字訊息。";
pub const QUEUED: &str = "已排隊，會在前面的工作結束後執行。";
pub const QUEUE_FULL: &str =
    "排隊的訊息太多，這則沒有收下。請稍後再傳送一次，或以 /stop 停止目前的工作。";
pub const NOTHING_TO_STOP: &str = "目前沒有執行中的工作。";
pub const STOPPED: &str = "已停止。";
pub const NEW_CONVERSATION: &str = "已開始新的對話。";
pub const INTERRUPTED: &str =
    "執行中的工作因 homepigeon 結束而中斷，不會自動重新執行。需要的話請再傳送一次。";
pub const EXPIRED: &str = "這則訊息等待太久，沒有執行。需要的話請再傳送一次。";
pub const NO_AGENT: &str = "尚未完成 agent 的設定。請先在電腦上開啟 homepigeon 主控台完成設定。";
pub const WORKING_DIR_GONE: &str =
    "找不到選定的工作目錄，沒有執行。請在電腦上的 homepigeon 主控台重新選擇。";
pub const SETTING_CHANGED: &str = "（工作目錄已變更，這是新的對話。）";
pub const NO_REPLY: &str = "（已完成，沒有文字回覆。）";
pub const WORKING: &str = "處理中，完成後點「查看結果」就會收到回覆。";
pub const SHOW_RESULT: &str = "查看結果";
pub const CONTINUE: &str = "繼續";
pub const NOTHING_TO_SHOW: &str = "目前沒有等待查看的結果。";
pub const MAYBE_DUPLICATE: &str = "（上次傳送時連線中斷，以下內容可能重複。）";
pub const ALLOW: &str = "允許";
pub const DENY: &str = "拒絕";
pub const SHORTENED: &str =
    "內容過長，以下已截短。允許前，請先在電腦上的 homepigeon 主控台查看完整內容。";
pub const REQUEST_GONE: &str = "這個請求已失效，沒有改變任何結果。";
pub const CRASHED: &str = "執行時發生內部錯誤。";

pub fn timed_out(limit: Duration) -> String {
    format!("執行超過 {}，已自動停止。", duration(limit))
}

pub fn unanswered(requests: usize) -> String {
    format!("（有 {requests} 個操作因為等待同意逾時而沒有執行。）")
}

pub fn took_over(agent: &str, stopped: u32) -> String {
    let stopped = match stopped {
        0 => String::new(),
        runs => format!("先前的 {runs} 個工作已停止。"),
    };
    format!("（現在由「{agent}」回覆，這是新的對話。{stopped}）")
}

/// `number` tells the requests of one run apart.
pub fn asks(agent: Option<&str>, number: u32, action: &str) -> String {
    let agent = agent.map(|name| format!("「{name}」")).unwrap_or_default();
    let number = match number {
        0 | 1 => String::new(),
        number => format!("第 {number} 個請求："),
    };
    format!("{number}{agent}需要你的同意才能{action}：")
}

pub fn status(running_for: Option<Duration>, work: Workload, agent: Option<&str>) -> String {
    let running = match running_for {
        Some(time) => format!("執行中，已經過 {}", duration(time)),
        None => "目前沒有執行中的工作".to_string(),
    };
    let approval = if work.approvals > 0 { "是" } else { "否" };
    let agent = agent
        .map(|name| format!("\nAgent：{name}"))
        .unwrap_or_default();
    format!(
        "{running}\n排隊中：{} 則\n等待核准：{approval}{agent}",
        work.queued
    )
}

pub fn agent_error(error: &AgentError) -> String {
    match error {
        AgentError::NotFound => {
            "電腦上找不到 agent 程式。請在 homepigeon 主控台確認安裝與路徑。".into()
        }
        AgentError::TooOld { found, required } => {
            format!("Agent 版本 {found} 過舊，請更新到 {required} 以上。")
        }
        AgentError::NotSignedIn => "Agent 尚未登入。請在電腦上完成登入，再傳送一次。".into(),
        AgentError::SessionNotFound => {
            "先前的對話已不存在，無法延續。請傳送 /new 開始新的對話，再重新傳送這則訊息。".into()
        }
        AgentError::Cancelled => STOPPED.into(),
        AgentError::Failed(reason) if reason.expose().is_empty() => "執行失敗。".into(),
        AgentError::Failed(reason) => format!("執行失敗：{}", reason.expose()),
    }
}

fn duration(time: Duration) -> String {
    match (time.as_secs() / 60, time.as_secs() % 60) {
        (0, seconds) => format!("{seconds} 秒"),
        (minutes, 0) => format!("{minutes} 分鐘"),
        (minutes, seconds) => format!("{minutes} 分 {seconds} 秒"),
    }
}
