//! Two official accounts at the same time. Neither may notice the other.

use homepigeon_core::testing::Sent;

use super::{delivery::quick, *};

fn asks(agent: &str, command: &str) -> String {
    format!(
        "「{agent}」需要你的同意才能執行：Bash\n\ncommand：{command} [允許一次] [這次工作都允許] [1 小時內都允許] [拒絕]"
    )
}

async fn two(limits: Limits) -> (Fixture, Fixture) {
    let a = Fixture::with(limits).await;
    let b = a.beside("b", "乙").await;
    (a, b)
}

#[tokio::test]
async fn a_busy_account_does_not_delay_the_other() {
    let (a, b) = two(Limits {
        queue: 1,
        ..Limits::default()
    })
    .await;
    a.say("hang").await;
    a.runs(1).await;
    a.say("waits").await;
    a.say("too many").await;
    a.expect(&["已排隊", "排隊的訊息太多"]).await;
    b.say("hi").await;
    // Not even a word about waiting.
    b.expect(&["echo hi"]).await;
    b.say("hang").await;
    b.runs(3).await;
    assert_eq!(a.states(), ["running", "queued"]);
    assert_eq!(b.states(), ["succeeded", "running"]);

    b.say("/status").await;
    let status = b.expect(&["執行中"]).await;
    assert!(status[0].contains("排隊中：0 則"), "{status:?}");
    assert!(status[0].contains("\nAgent：乙\n"));

    a.say("/stop").await;
    a.expect(&["已停止", "echo waits"]).await;
    assert_eq!(b.states(), ["succeeded", "running"]);
    assert_eq!(b.outbox().len(), 0);
}

#[tokio::test]
async fn an_open_request_does_not_take_the_handles_of_the_other() {
    let (a, b) = two(Limits::default()).await;
    a.say("ask ls").await;
    a.sees(&[&asks("甲", "ls")]).await;
    // These bring more handles than `b` needs.
    b.say("one").await;
    b.sees(&["echo one"]).await;
    b.say("two").await;
    b.sees(&["echo one", "echo two"]).await;
    // Here it is an ordinary message, because nothing is asked.
    b.say("允許").await;
    b.sees(&["echo one", "echo two", "echo 允許"]).await;

    // The button of one means nothing in the other.
    b.send("me", InboundBody::Action(a.button(0))).await;
    let mut seen = vec!["echo one", "echo two", "echo 允許", "這個請求已失效"];
    b.sees(&seen).await;
    let request = asks("乙", "rm");
    b.say("ask rm").await;
    seen.push(&request);
    b.sees(&seen).await;
    a.sees(&[&asks("甲", "ls")]).await;
    // Nor does its broker decide for the other.
    let request = a.store.pending_approvals(&a.id).unwrap().remove(0).request;
    let foreign = b.broker.as_ref().unwrap();
    assert!(!foreign.decide(request.id, true).await.unwrap());

    a.say("/stop").await;
    a.sees(&[&asks("甲", "ls"), "已停止"]).await;
    assert_eq!(b.store.pending_approvals(&b.id).unwrap().len(), 1);
    b.send("me", InboundBody::Action(b.button(0))).await;
    seen.push("[Allow]");
    b.sees(&seen).await;

    let tokens = |f: &Fixture| -> Vec<_> {
        let token = |sent| match sent {
            Sent::Reply { token, .. } => Some(token),
            _ => None,
        };
        f.channel.sent().into_iter().filter_map(token).collect()
    };
    // The pairing, the request and the end of the run.
    assert_eq!(tokens(&a), ["token 1", "token 2", "token 3"]);
}

#[tokio::test]
async fn changing_the_agent_or_the_owner_stops_only_one() {
    let (a, b) = two(Limits::default()).await;
    let next = a.add("丙", "main");
    for f in [&a, &b] {
        f.say("ask ls").await;
        let since = Instant::now();
        while f.store.pending_approvals(&f.id).unwrap().is_empty() {
            assert!(since.elapsed() < Duration::from_secs(5));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    assert_eq!(a.choose(next).await, Choice::Changed(1));
    assert_eq!(a.states(), ["stopped"]);
    a.say("hang").await;
    a.runs(3).await;
    a.gatekeeper.unpair().unwrap();
    assert_eq!(a.states(), ["stopped", "stopped"]);

    assert_eq!(b.states(), ["running"]);
    assert!(b.gatekeeper.owner().borrow().is_some());
    b.send("me", InboundBody::Action(b.button(0))).await;
    b.sees(&[&asks("乙", "ls"), "[Allow]"]).await;
}

#[tokio::test]
async fn a_restart_of_one_leaves_the_other_running() {
    let (mut a, b) = two(quick(100)).await;
    a.say("hang").await;
    a.runs(1).await;
    b.say("slow").await;
    b.sees(&["處理中"]).await;
    a.shut_down().await;
    a.start();
    assert_eq!(a.states(), ["interrupted"]);
    assert_eq!(b.states(), ["running"]);
    b.agent.release.notify_one();
    b.settled("pending", 2).await;
    assert_eq!(b.states(), ["succeeded"]);
}

#[tokio::test]
async fn one_agent_keeps_a_conversation_for_each_account() {
    let (a, b) = two(Limits::default()).await;
    assert_eq!(b.choose(1).await, Choice::Changed(0));
    a.say("a1").await;
    a.expect(&["echo a1"]).await;
    b.say("b1").await;
    b.expect(&["（現在由「甲」回覆"]).await;
    a.say("a2").await;
    a.expect(&["echo a2"]).await;
    b.say("b2").await;
    b.expect(&["echo b2"]).await;
    let [one, two] = ["session-1", "session-2"].map(|id| Some(id.to_string()));
    assert_eq!(a.sessions_seen(), [None, None, one.clone(), two]);
    b.say("/new").await;
    b.expect(&["已開始新的對話"]).await;
    a.say("a3").await;
    a.expect(&["echo a3"]).await;
    assert_eq!(a.sessions_seen().pop(), Some(one));
}

#[tokio::test]
async fn a_code_works_only_in_its_own_account() {
    let (a, b) = two(Limits::default()).await;
    b.gatekeeper.unpair().unwrap();
    let code = b.gatekeeper.start_pairing(false).unwrap();
    // `a` belongs to somebody, who may say anything.
    a.say_as("stranger", code.expose()).await;
    assert_eq!(
        a.gatekeeper.owner().borrow().as_ref().unwrap().as_str(),
        "me"
    );
    assert!(b.gatekeeper.owner().borrow().is_none());
    a.gatekeeper.unpair().unwrap();
    a.say_as("stranger", code.expose()).await;
    assert!(a.gatekeeper.owner().borrow().is_none());
    b.say_as("me", code.expose()).await;
    assert!(b.gatekeeper.owner().borrow().is_some());
    assert!(a.gatekeeper.owner().borrow().is_none());
}
