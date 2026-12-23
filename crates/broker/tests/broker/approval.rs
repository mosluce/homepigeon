use homepigeon_broker::{PUSH, Push};
use homepigeon_core::channel::SendError;

use super::{delivery::quick, *};

const ASKS: &str = "需要你的同意才能執行：Bash\n\ncommand：";

fn asks(command: &str) -> String {
    format!("{ASKS}{command} [允許] [拒絕]")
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
        while self.store.pending_approvals().unwrap().len() != number {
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
    let (allow, deny) = (f.button(0), f.button(1));
    f.act(allow.clone()).await;
    f.sees(&[&asks("ls"), "[Allow]"]).await;

    // The next request has to be decided anew.
    f.say("ask rm").await;
    f.sees(&[&asks("ls"), "[Allow]", &asks("rm")]).await;
    assert_ne!(f.button(0), allow);
    f.act(f.button(1)).await;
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
    f.sees(&[&asks("one"), &asks("two")]).await;
    f.act(f.button(1)).await;
    f.sees(&[&asks("one"), &asks("two"), "[Allow, Deny]"]).await;
}

#[tokio::test]
async fn a_request_without_a_handle_waits_for_any_message() {
    let f = Fixture::with(quick(150)).await;
    f.say("slow").await;
    f.runs(1).await;
    f.say("ask ls").await;
    f.sees(&["已排隊", "處理中"]).await;
    f.agent.release.notify_one();
    f.asked(1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(f.pushes(), 0);
    // It goes before the result that is waiting too.
    f.act(f.button(0)).await;
    f.sees(&["已排隊", "處理中", &asks("ls")]).await;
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
    f.act(f.button(1)).await;
    f.sees(&[&request, &request, "執行中", &request, "[Deny]"])
        .await;
    assert_eq!(f.sessions_seen().len(), 1);
}

#[tokio::test]
async fn no_answer_means_no() {
    let f = Fixture::with(Limits {
        approval: Duration::from_millis(200),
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
    let id = f.store.pending_approvals().unwrap()[0].request.id.clone();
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
        f.store.set_setting(PUSH, push.as_setting()).unwrap();
        f.say("slow").await;
        f.runs(1).await;
        f.say("ask ls").await;
        f.sees(&["已排隊", "處理中"]).await;
        // Failing once must not lead to a stream of attempts.
        f.agent.release.notify_one();
        f.asked(1).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let is_request = |m: &homepigeon_core::channel::Outbound| m.buttons.len() == 2;
        let shown = f.messages().iter().filter(|m| is_request(m)).count();
        assert_eq!(shown, pushes, "{push:?}");
    }
}

#[tokio::test]
async fn a_request_that_could_not_be_sent_is_shown_the_next_time() {
    let f = Fixture::new().await;
    f.channel.fail_next(SendError::HandleRejected);
    f.say("ask ls").await;
    f.asked(1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    f.sees(&[]).await;
    f.act(Sensitive::new("show".into())).await;
    f.sees(&[&asks("ls")]).await;
}
