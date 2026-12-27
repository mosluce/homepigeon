use homepigeon_broker::Push;
use homepigeon_core::channel::SendError;
use homepigeon_store::Note;

use super::{delivery::quick, *};

const ASKS: &str = "「甲」需要你的同意才能執行：Bash\n\ncommand：";

fn asks(command: &str) -> String {
    format!("{ASKS}{command} [允許一次] [這次工作都允許] [1 小時內都允許] [拒絕]")
}

impl Fixture {
    async fn act(&self, action: Sensitive<String>) {
        self.send("me", InboundBody::Action(action)).await;
    }

    fn decisions(&self) -> Vec<Decision> {
        self.agent.decisions.lock().unwrap().clone()
    }

    async fn asked(&self, number: usize) {
        let since = Instant::now();
        while self.store.pending_approvals(&self.id).unwrap().len() != number {
            assert!(since.elapsed() < Duration::from_secs(5));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

#[tokio::test]
async fn the_owner_decides_with_the_buttons() {
    let f = Fixture::new().await;
    f.say("ask ls").await;
    f.sees(&[&asks("ls")]).await;
    let (allow, deny) = (f.button(0), f.button(3));
    f.act(allow.clone()).await;
    f.sees(&[&asks("ls"), "[Allow]"]).await;

    // The next request has to be decided anew.
    f.say("ask rm").await;
    f.sees(&[&asks("ls"), "[Allow]", &asks("rm")]).await;
    assert_ne!(f.button(0), allow);
    f.act(f.button(3)).await;
    f.sees(&[&asks("ls"), "[Allow]", &asks("rm"), "[Deny]"])
        .await;

    // Used buttons change nothing.
    for old in [allow, deny] {
        f.act(old).await;
    }
    let gone = "這個請求已失效";
    f.sees(&[&asks("ls"), "[Allow]", &asks("rm"), "[Deny]", gone, gone])
        .await;
    assert_eq!(f.decisions(), [Decision::Allow, Decision::Deny]);
}

#[tokio::test]
async fn requests_made_at_once_are_shown_one_after_the_other() {
    let f = Fixture::new().await;
    f.say("ask one two").await;
    f.sees(&[&asks("one")]).await;
    f.asked(2).await;
    f.act(f.button(0)).await;
    let second = format!("第 2 個請求：{}", asks("two"));
    f.sees(&[&asks("one"), &second]).await;
    f.act(f.button(3)).await;
    f.sees(&[&asks("one"), &second, "[Allow, Deny]"]).await;
}

#[tokio::test]
async fn a_request_without_a_handle_waits_for_any_message() {
    let f = Fixture::with(quick(150)).await;
    f.say("late ls").await;
    f.sees(&["處理中"]).await;
    f.agent.release.notify_one();
    f.asked(1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(f.pushes(), 0);
    f.act(f.button(0)).await;
    f.sees(&["處理中", &asks("ls")]).await;
}

#[tokio::test]
async fn words_do_not_approve() {
    let f = Fixture::new().await;
    f.say("ask ls").await;
    let request = asks("ls");
    f.sees(&[&request]).await;
    f.say("允許").await;
    f.sees(&[&request, &request]).await;
    // Its own answer, not the request, and the way back to the request.
    f.say("/status").await;
    f.sees(&[&request, &request, "執行中"]).await;
    let status = f.messages().pop().unwrap();
    assert!(status.text.expose().contains("等待核准：是"));
    f.act(f.button(0)).await;
    f.sees(&[&request, &request, "執行中", &request]).await;
    assert_eq!(f.decisions(), []);
    // The word was not passed on to the agent.
    f.act(f.button(3)).await;
    f.sees(&[&request, &request, "執行中", &request, "[Deny]"])
        .await;
    assert_eq!(f.sessions_seen().len(), 1);
}

#[tokio::test]
async fn no_answer_means_no() {
    let f = Fixture::with(Limits {
        approval: Duration::from_millis(1000),
        ..Limits::default()
    })
    .await;
    f.say("ask ls").await;
    f.sees(&[&asks("ls")]).await;
    let allow = f.button(0);
    f.settled("pending", 1).await;
    f.act(allow).await;
    f.sees(&[&asks("ls"), "[TimedOut]\n\n（有 1 個操作"]).await;
    assert_eq!(f.decisions(), [Decision::TimedOut]);
}

#[tokio::test]
async fn stopping_refuses_open_requests() {
    let f = Fixture::new().await;
    f.say("ask ls").await;
    f.sees(&[&asks("ls")]).await;
    let allow = f.button(0);
    f.say("/stop").await;
    f.sees(&[&asks("ls"), "已停止"]).await;
    f.act(allow).await;
    f.sees(&[&asks("ls"), "已停止", "這個請求已失效"]).await;
    assert_eq!(f.decisions(), [Decision::Deny]);
}

#[tokio::test]
async fn a_restart_refuses_open_requests() {
    let mut f = Fixture::new().await;
    f.say("ask ls").await;
    f.sees(&[&asks("ls")]).await;
    let allow = f.button(0);
    let (_, task) = f.running.take().unwrap();
    task.abort();
    let _ = task.await;
    f.start();
    f.act(allow).await;
    f.settled("delivered", 1).await;
    f.act(Sensitive::new("show".into())).await;
    f.sees(&[&asks("ls"), "執行中的工作因", "這個請求已失效"])
        .await;
    assert_eq!(f.sessions_seen().len(), 1);
}

#[tokio::test]
async fn only_the_owner_can_decide_and_only_real_requests() {
    let f = Fixture::new().await;
    f.say("ask ls").await;
    f.sees(&[&asks("ls")]).await;
    let allow = f.button(0);
    f.send("stranger", InboundBody::Action(allow.clone())).await;
    for forged in ["allow:", "allow:1", "allow:1-ls ", "allow:' OR 1=1 --"] {
        f.act(Sensitive::new(forged.into())).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(f.decisions(), []);

    // A former owner's request cannot be decided by the next one.
    f.pair("you").await;
    let before = f.messages().len();
    f.send("you", InboundBody::Action(allow)).await;
    let since = Instant::now();
    while f.messages().len() == before {
        assert!(since.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let last = f.messages().pop().unwrap();
    assert!(last.text.expose().starts_with("這個請求已失效"));
    assert_ne!(f.decisions(), [Decision::Allow]);
}

#[tokio::test]
async fn the_console_can_decide() {
    let f = Fixture::new().await;
    f.say("ask ls").await;
    f.sees(&[&asks("ls")]).await;
    let broker = f.broker.as_ref().unwrap();
    let id = f.store.pending_approvals(&f.id).unwrap()[0]
        .request
        .id
        .clone();
    assert!(broker.decide(id.clone(), true).await.unwrap());
    assert!(!broker.decide(id, false).await.unwrap());
    f.settled("pending", 1).await;
    assert_eq!(f.decisions(), [Decision::Allow]);
}

#[tokio::test]
async fn requests_are_pushed_only_if_the_owner_wants_that() {
    for (push, pushes) in [
        (Push::Off, 0),
        (Push::Approvals, 1),
        (Push::ApprovalsAndResults, 1),
    ] {
        let f = Fixture::with(quick(100)).await;
        f.store
            .set_note(&f.id, Note::Push, push.as_setting())
            .unwrap();
        f.say("late ls").await;
        f.sees(&["處理中"]).await;
        f.agent.release.notify_one();
        f.asked(1).await;
        let request = asks("ls");
        let expected = ["處理中", &request];
        f.sees(&expected[..1 + pushes]).await;
        // Once is enough.
        tokio::time::sleep(Duration::from_millis(200)).await;
        f.sees(&expected[..1 + pushes]).await;
        assert_eq!(f.pushes(), pushes, "{push:?}");
    }
}

#[tokio::test]
async fn a_request_that_could_not_be_sent_is_shown_the_next_time() {
    let f = Fixture::new().await;
    f.channel.fail_next(SendError::HandleRejected);
    f.say("ask ls").await;
    f.failed_down_to(0).await;
    f.sees(&[]).await;
    f.act(Sensitive::new("show".into())).await;
    f.sees(&[&asks("ls")]).await;
}

/// Places among the buttons.
const RUN: usize = 1;
const HOUR: usize = 2;

impl Fixture {
    async fn ends_with(&self, end: &str) {
        let since = Instant::now();
        loop {
            let last = self.messages().pop();
            let last = last.map(|m| m.text.expose().clone()).unwrap_or_default();
            if last.ends_with(end) {
                return;
            }
            assert!(since.elapsed() < Duration::from_secs(5), "{last}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Uses the button for an hour on the first request of a new run.
    async fn allow_hour(&self) {
        self.say("ask first").await;
        self.asked(1).await;
        let id = self.store.pending_approvals(&self.id).unwrap()[0]
            .request
            .id
            .clone();
        let action = format!("allow-hour:{}", id.as_str());
        self.act(Sensitive::new(action)).await;
    }

    /// Whether the agent has to ask for its next request. Denies it if so.
    async fn has_to_ask(&self) -> bool {
        let before = self.decisions().len();
        self.say("ask next").await;
        let since = Instant::now();
        loop {
            if self.decisions().len() > before {
                return false;
            }
            if let Some(pending) = self.store.pending_approvals(&self.id).unwrap().pop() {
                let broker = self.broker.as_ref().unwrap();
                broker.decide(pending.request.id, false).await.unwrap();
                while self.decisions().len() == before {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                return true;
            }
            assert!(since.elapsed() < Duration::from_secs(5));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Until the run is over for the broker as well.
    async fn idle(&self) {
        let since = Instant::now();
        while self.store.workload(&self.id).unwrap().unfinished.is_some()
            || self.broker.as_ref().unwrap().allowed().await.unwrap().run
        {
            assert!(since.elapsed() < Duration::from_secs(5));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

#[tokio::test]
async fn a_whole_run_can_be_allowed() {
    let f = Fixture::new().await;
    // The second one is made while the first one waits, or right after it.
    f.say("ask one two").await;
    f.sees(&[&asks("one")]).await;
    f.act(f.button(RUN)).await;
    f.sees(&[&asks("one"), "[Allow, Allow]\n\n（自動允許了 1 個操作。）"])
        .await;
    f.idle().await;
    assert!(f.has_to_ask().await);
}

#[tokio::test]
async fn a_request_that_already_waits_is_covered_too() {
    let f = Fixture::new().await;
    f.say("ask one two").await;
    f.asked(2).await;
    f.sees(&[&asks("one")]).await;
    f.act(f.button(RUN)).await;
    f.sees(&[&asks("one"), "[Allow, Allow]\n\n（自動允許了 1 個操作。）"])
        .await;
}

#[tokio::test]
async fn an_hour_covers_later_runs_until_stop() {
    let f = Fixture::new().await;
    f.allow_hour().await;
    f.ends_with("[Allow]\n\n（接下來 60 分鐘內的操作都不會詢問，傳送 /stop 可提前結束。）")
        .await;
    assert!(!f.has_to_ask().await);
    f.ends_with(
        "（自動允許了 1 個操作。接下來 60 分鐘內的操作都不會詢問，傳送 /stop 可提前結束。）",
    )
    .await;
    f.say("/status").await;
    f.ends_with("自動允許：還有 60 分鐘").await;
    f.idle().await;
    // Also without a run.
    f.say("/stop").await;
    f.ends_with("已結束自動允許，之後的操作會再詢問你。").await;
    f.say("/status").await;
    f.ends_with("自動允許：否").await;
    assert!(f.has_to_ask().await);
}

#[tokio::test]
async fn an_hour_ends() {
    let f = Fixture::with(Limits {
        grant: Duration::from_millis(300),
        ..Limits::default()
    })
    .await;
    f.allow_hour().await;
    f.ends_with("可提前結束。）").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(f.has_to_ask().await);
}

#[tokio::test]
async fn another_setting_or_a_restart_ends_the_hour() {
    let mut f = Fixture::new().await;
    let hour = async |f: &Fixture| {
        f.allow_hour().await;
        f.ends_with("可提前結束。）").await;
        f.idle().await;
    };
    hour(&f).await;
    // Not about an agent that works for others.
    f.broker.as_ref().unwrap().agent_changed(99).await;
    assert!(!f.has_to_ask().await);
    f.idle().await;
    f.broker.as_ref().unwrap().agent_changed(1).await;
    assert!(f.has_to_ask().await);
    f.idle().await;

    // Also if the first agent comes back.
    hour(&f).await;
    let other = f.add("乙", "other");
    for agent in [other, 1] {
        assert_eq!(f.choose(agent).await, Choice::Changed(0));
    }
    assert!(f.has_to_ask().await);
    f.idle().await;

    hour(&f).await;
    let other = tempfile::tempdir().unwrap();
    f.work_in(other.path());
    assert!(f.has_to_ask().await);
    f.idle().await;

    hour(&f).await;
    f.shut_down().await;
    f.start();
    assert!(f.has_to_ask().await);
    f.idle().await;

    // Even if the same person comes back.
    hour(&f).await;
    f.gatekeeper.unpair().unwrap();
    f.pair("me").await;
    assert!(f.has_to_ask().await);
}

#[tokio::test]
async fn an_hour_allowed_after_a_change_covers_only_that_run() {
    let f = Fixture::new().await;
    f.say("ask one two").await;
    f.sees(&[&asks("one")]).await;
    let broker = f.broker.as_ref().unwrap();
    broker.agent_changed(1).await;
    f.act(f.button(HOUR)).await;
    f.sees(&[&asks("one"), "[Allow, Allow]\n\n（自動允許了 1 個操作。）"])
        .await;
    f.idle().await;
    assert!(f.has_to_ask().await);
}

#[tokio::test]
async fn asking_again_does_not_end_the_run() {
    let f = Fixture::new().await;
    f.say("ask one two").await;
    f.sees(&[&asks("one")]).await;
    let broker = f.broker.as_ref().unwrap();
    assert!(!broker.ask_again().await);
    f.act(f.button(HOUR)).await;
    let since = Instant::now();
    while !broker.ask_again().await {
        assert!(since.elapsed() < Duration::from_secs(5));
        tokio::task::yield_now().await;
    }
    let second = format!("第 2 個請求：{}", asks("two"));
    f.sees(&[&asks("one"), &second]).await;
}

#[tokio::test]
async fn used_buttons_and_words_allow_nothing_more() {
    let f = Fixture::new().await;
    f.say("ask first").await;
    f.ends_with("command：first").await;
    for word in ["允許一次", "這次工作都允許", "1 小時內都允許"] {
        f.say(word).await;
    }
    let old = [f.button(RUN), f.button(HOUR)];
    f.act(f.button(0)).await;
    f.ends_with("[Allow]").await;
    f.idle().await;
    for button in old {
        f.act(button).await;
    }
    f.ends_with("這個請求已失效，沒有改變任何結果。").await;
    assert!(f.has_to_ask().await);
    assert_eq!(f.sessions_seen().len(), 2);
}

#[tokio::test]
async fn a_question_is_never_answered_without_the_owner() {
    let f = Fixture::new().await;
    f.allow_hour().await;
    f.ends_with("可提前結束。）").await;
    f.say("question red?").await;
    f.asked(1).await;
}

#[tokio::test]
async fn nothing_is_allowed_after_asking_again() {
    let f = Fixture::new().await;
    for _ in 0..5 {
        f.allow_hour().await;
        f.ends_with("可提前結束。）").await;
        f.idle().await;
        f.say("busy").await;
        let granted = || -> i64 {
            f.sql()
                .query_row(
                    "SELECT count(*) FROM approvals WHERE granted IS NOT NULL",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        };
        let (before, since) = (granted(), Instant::now());
        while granted() < before + 5 {
            assert!(since.elapsed() < Duration::from_secs(5));
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        // While it asks for the next one.
        assert!(f.broker.as_ref().unwrap().ask_again().await);
        let after = granted();
        f.asked(1).await;
        assert_eq!(granted(), after);
        f.say("/stop").await;
        f.idle().await;
    }
}

#[tokio::test]
async fn every_result_tells_what_was_allowed() {
    for (run, end) in [(30_000, "已停止。"), (1500, "執行超過")] {
        let f = Fixture::with(Limits {
            run: Duration::from_millis(run),
            ..Limits::default()
        })
        .await;
        f.say("busy").await;
        f.asked(1).await;
        let id = f.store.pending_approvals(&f.id).unwrap()[0]
            .request
            .id
            .clone();
        let action = format!("allow-run:{}", id.as_str());
        f.act(Sensitive::new(action)).await;
        if end == "已停止。" {
            let since = Instant::now();
            while f.store.granted_in(1).unwrap() == 0 {
                assert!(since.elapsed() < Duration::from_secs(5));
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            f.say("/stop").await;
        }
        f.ends_with(" 個操作。）").await;
        let last = f.messages().pop().unwrap().text.into_exposed();
        assert!(
            last.contains(end) && last.contains("\n\n（自動允許了 "),
            "{last}"
        );
    }
}

#[tokio::test]
async fn the_yolo_mode_asks_nothing_until_it_is_turned_off() {
    let mut f = Fixture::new().await;
    // Off at first. Turning it on also answers what already waits.
    f.say("ask one two").await;
    f.asked(2).await;
    f.yolo(true).await;
    f.idle().await;
    assert_eq!(f.decisions(), [Decision::Allow, Decision::Allow]);
    assert_eq!(f.store.granted_in(1).unwrap(), 2);

    // Neither of these is about the setting.
    f.say("/stop").await;
    let other = tempfile::tempdir().unwrap();
    f.work_in(other.path());
    f.shut_down().await;
    f.start();
    assert!(!f.has_to_ask().await);
    f.idle().await;
    f.say("/status").await;
    // An earlier result can be delivered first, so look at what was answered.
    let since = Instant::now();
    let status = "自動允許：全部（yolo 模式，可在主控台關閉）";
    while !f.outbox().iter().any(|text| text.ends_with(status)) {
        assert!(since.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    f.yolo(false).await;
    assert!(f.has_to_ask().await);
    f.idle().await;

    // The next owner does not inherit it.
    f.yolo(true).await;
    f.gatekeeper.unpair().unwrap();
    f.pair("me").await;
    assert!(f.has_to_ask().await);
}

#[tokio::test]
async fn the_yolo_mode_does_not_answer_questions() {
    let f = Fixture::new().await;
    f.yolo(true).await;
    f.say("question red?").await;
    f.asked(1).await;
}

#[tokio::test]
async fn what_is_allowed_in_one_account_is_not_in_another() {
    let f = Fixture::new().await;
    let g = f.beside("second", "乙").await;
    f.allow_hour().await;
    f.ends_with("可提前結束。）").await;
    f.idle().await;
    assert!(g.has_to_ask().await);
    g.idle().await;
    assert!(!f.has_to_ask().await);
    f.idle().await;

    g.yolo(true).await;
    assert!(!g.has_to_ask().await);
    g.idle().await;
    assert!(f.broker.as_ref().unwrap().ask_again().await);
    assert!(f.has_to_ask().await);
    f.idle().await;
    assert!(!g.has_to_ask().await);
    g.idle().await;

    // Another owner of one account changes nothing in the other.
    f.gatekeeper.unpair().unwrap();
    assert!(g.is_yolo());
    g.gatekeeper.unpair().unwrap();
    assert!(!g.is_yolo());
}

#[tokio::test]
async fn the_yolo_mode_belongs_to_the_agent_wherever_it_answers() {
    let f = Fixture::new().await;
    let g = f.beside("second", "乙").await;
    let (first, second) = (f.agent_id(), g.agent_id());
    f.yolo(true).await;
    assert!(!f.has_to_ask().await);
    f.idle().await;
    assert!(g.has_to_ask().await);
    g.idle().await;

    // The other account gets it with the agent, and loses it with that.
    g.choose(first).await;
    assert!(!g.has_to_ask().await);
    g.idle().await;
    g.choose(second).await;
    assert!(g.has_to_ask().await);
    g.idle().await;

    // Turning it off is about both, and also ends the hour behind it.
    f.yolo(false).await;
    f.allow_hour().await;
    f.idle().await;
    g.choose(first).await;
    f.yolo(true).await;
    f.yolo(false).await;
    g.broker
        .as_ref()
        .unwrap()
        .yolo_changed(first, false)
        .await
        .unwrap();
    assert!(f.has_to_ask().await);
    f.idle().await;
    assert!(g.has_to_ask().await);
}
