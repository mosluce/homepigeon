use std::collections::HashSet;

use homepigeon_broker::Push;
use homepigeon_core::{
    channel::{Outbound, SendError},
    testing::Sent,
};
use homepigeon_store::Note;

use super::*;

const SHOW: &str = "查看結果";
const MORE: &str = "繼續";

/// What the owner sees: the text, followed by the buttons in brackets.
fn shown(message: &Outbound) -> String {
    let note = message.note.as_ref().map_or("", |_| "(maybe twice) ");
    let buttons: String = message
        .buttons
        .iter()
        .map(|b| format!(" [{}]", b.label))
        .collect();
    format!("{note}{}{buttons}", message.text.expose())
}

pub fn quick(reply: u64) -> Limits {
    Limits {
        reply: Duration::from_millis(reply),
        ..Limits::default()
    }
}

impl Fixture {
    pub fn messages(&self) -> Vec<Outbound> {
        let message = |sent| match sent {
            Sent::Reply { message, .. } | Sent::Push { message, .. } => Some(message),
            Sent::Busy { .. } => None,
        };
        self.channel
            .sent()
            .into_iter()
            .filter_map(message)
            .collect()
    }

    pub fn pushes(&self) -> usize {
        let sent = self.channel.sent();
        let push = |s: &&Sent| matches!(s, Sent::Push { .. });
        sent.iter().filter(push).count()
    }

    /// Waits for messages after the one that confirmed the pairing. A text
    /// may be given by its start.
    pub async fn sees(&self, expected: &[&str]) {
        let since = Instant::now();
        loop {
            let seen: Vec<_> = self.messages().iter().skip(1).map(shown).collect();
            if seen.len() >= expected.len() {
                let same = seen.iter().zip(expected).all(|(s, e)| s.starts_with(e));
                assert!(seen.len() == expected.len() && same, "{seen:#?}");
                return;
            }
            assert!(since.elapsed() < Duration::from_secs(5), "only {seen:#?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Taps the button of the latest message that has one.
    async fn tap(&self) {
        let action = self.button(0);
        self.send("me", InboundBody::Action(action)).await;
    }

    /// What a button of the latest message with buttons sends.
    pub fn button(&self, number: usize) -> Sensitive<String> {
        let messages = self.messages();
        let latest = messages.iter().rev().find(|m| !m.buttons.is_empty());
        latest.expect("there is no button").buttons[number]
            .action
            .clone()
    }

    /// Waits until this many of the planned failures are still to come.
    pub async fn failed_down_to(&self, left: usize) {
        let since = Instant::now();
        while self.channel.failures_left() != left {
            assert!(since.elapsed() < Duration::from_secs(5));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // The outcome of the last one is recorded.
        self.settled("sending", 0).await;
    }

    pub async fn settled(&self, state: &str, number: i64) {
        let since = Instant::now();
        let query = format!("SELECT count(*) FROM outbox WHERE state = '{state}'");
        while self
            .sql()
            .query_row(&query, [], |r| r.get::<_, i64>(0))
            .unwrap()
            != number
        {
            assert!(since.elapsed() < Duration::from_secs(5), "never {state}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

#[tokio::test]
async fn a_quick_result_is_the_reply() {
    let f = Fixture::new().await;
    f.say("a").await;
    f.sees(&["echo a"]).await;
    let last = f.channel.sent().pop().unwrap();
    assert!(matches!(last, Sent::Reply { token, .. } if token == "token 2"));
}

#[tokio::test]
async fn a_slow_result_is_collected_with_the_button() {
    // Long enough for a slow machine to show the indicator before it is over.
    let f = Fixture::with(quick(1000)).await;
    f.say("slow").await;
    f.sees(&["處理中"]).await;
    assert!(f.channel.sent().contains(&Sent::Busy {
        chat: ChatId::new("me")
    }));
    // Not finished yet, so it waits once more.
    f.tap().await;
    f.sees(&["處理中", "處理中"]).await;
    f.agent.release.notify_one();
    f.settled("pending", 1).await;
    assert_eq!(f.messages().len(), 3);
    f.tap().await;
    f.sees(&["處理中", "處理中", "echo slow"]).await;
    // The same result again, without running the agent again.
    f.tap().await;
    f.sees(&["處理中", "處理中", "echo slow", "echo slow"])
        .await;
    assert_eq!(f.sessions_seen().len(), 1);
    assert_eq!(f.pushes(), 0);
}

#[tokio::test]
async fn any_message_collects_a_waiting_result() {
    let f = Fixture::with(quick(200)).await;
    f.say("slow").await;
    f.sees(&["處理中"]).await;
    f.agent.release.notify_one();
    f.settled("pending", 1).await;
    f.say("slow").await;
    let collected = format!("echo slow [{SHOW}]");
    f.sees(&["處理中", &collected]).await;
    f.agent.release.notify_one();
    f.settled("pending", 1).await;
    f.tap().await;
    f.sees(&["處理中", &collected, "echo slow"]).await;
}

#[tokio::test]
async fn the_owner_is_told_to_wait_only_once_for_several_messages() {
    let f = Fixture::with(quick(1000)).await;
    f.say("slow").await;
    f.runs(1).await;
    f.say("b").await;
    // Uses the first handle, and keeps the second for a result.
    f.sees(&["已排隊"]).await;
    f.sees(&["已排隊", "處理中"]).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    f.sees(&["已排隊", "處理中"]).await;
    f.agent.release.notify_one();
    f.settled("pending", 2).await;
    f.tap().await;
    let first = format!("echo slow [{MORE}]");
    f.sees(&["已排隊", "處理中", &first]).await;
    f.tap().await;
    f.sees(&["已排隊", "處理中", &first, "echo b"]).await;
}

#[tokio::test]
async fn long_results_come_in_parts() {
    let mut f = Fixture::new().await;
    f.say("1\u{c}2\u{c}3").await;
    let (one, two) = (format!("echo 1 [{MORE}]"), format!("2 [{MORE}]"));
    f.sees(&[&one]).await;
    f.settled("pending", 1).await;
    f.tap().await;
    f.sees(&[&one, &two]).await;
    f.settled("pending", 1).await;
    // The place is remembered.
    f.shut_down().await;
    f.start();
    f.tap().await;
    f.sees(&[&one, &two, "3"]).await;
}

#[tokio::test]
async fn an_expired_handle_loses_nothing() {
    let f = Fixture::new().await;
    for error in [
        SendError::HandleRejected,
        SendError::Rejected("no".into()),
        SendError::QuotaExceeded,
    ] {
        f.channel.fail_next(error);
    }
    for (text, left) in [("a", 2), ("/status", 1), ("/status", 0)] {
        f.say(text).await;
        f.failed_down_to(left).await;
    }
    f.sees(&[]).await;
    f.say("/status").await;
    f.sees(&[&format!("echo a [{MORE}]")]).await;
    assert_eq!(f.pushes(), 0);
}

#[tokio::test]
async fn an_unclear_outcome_is_mentioned_the_next_time() {
    let mut f = Fixture::new().await;
    f.channel.fail_next(SendError::Uncertain);
    f.say("a").await;
    f.settled("uncertain", 1).await;
    // Being refused after that does not make it certain.
    f.channel.fail_next(SendError::HandleRejected);
    f.say("/stop").await;
    f.failed_down_to(0).await;
    f.settled("uncertain", 1).await;
    f.say("/stop").await;
    let again = format!("(maybe twice) echo a [{MORE}]");
    f.sees(&[&again]).await;

    // Cut off while sending.
    f.settled("pending", 2).await;
    f.shut_down().await;
    f.sql()
        .execute(
            "UPDATE outbox SET state = 'sending' WHERE state = 'pending'",
            [],
        )
        .unwrap();
    f.start();
    f.tap().await;
    f.sees(&[&again, "(maybe twice) 目前沒有"]).await;
}

#[tokio::test]
async fn a_message_that_is_never_accepted_does_not_block_others() {
    let f = Fixture::new().await;
    for _ in 0..3 {
        f.channel.fail_next(SendError::Rejected("bad".into()));
    }
    f.say("bad").await;
    f.failed_down_to(2).await;
    for left in [1, 0] {
        f.send("me", InboundBody::Action(Sensitive::new("show".into())))
            .await;
        f.failed_down_to(left).await;
    }
    f.say("good").await;
    f.sees(&[&format!("echo good [{MORE}]")]).await;
}

#[tokio::test]
async fn unknown_buttons_and_empty_requests_are_harmless() {
    let f = Fixture::new().await;
    f.send("me", InboundBody::Action(Sensitive::new("other:1".into())))
        .await;
    f.send("me", InboundBody::Action(Sensitive::new("show:99".into())))
        .await;
    f.sees(&["目前沒有等待查看的結果"]).await;
}

#[tokio::test]
async fn a_button_never_shows_a_former_owners_result() {
    let f = Fixture::new().await;
    f.say("secret").await;
    f.sees(&["echo secret"]).await;
    f.settled("delivered", 1).await;
    f.pair("you").await;
    let run: i64 = f
        .sql()
        .query_row("SELECT max(id) FROM runs", [], |r| r.get(0))
        .unwrap();
    let action = Sensitive::new(format!("show:{run}"));
    f.send("you", InboundBody::Action(action)).await;
    f.sees(&["echo secret", "paired", "目前沒有等待查看"]).await;
}

#[tokio::test]
async fn results_are_pushed_only_if_the_owner_wants_that() {
    let f = Fixture::with(quick(100)).await;
    for (push, expected) in [
        (Push::Off, 0),
        (Push::Approvals, 0),
        (Push::ApprovalsAndResults, 1),
    ] {
        f.store
            .set_note(&f.id, Note::Push, push.as_setting())
            .unwrap();
        let before = f.messages().len();
        f.say("slow").await;
        while !f.messages()[before..]
            .iter()
            .any(|m| shown(m).starts_with("處理中") || !m.buttons.is_empty())
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        f.agent.release.notify_one();
        let state = if expected == 0 {
            "pending"
        } else {
            "delivered"
        };
        let since = Instant::now();
        loop {
            let last: String = f
                .sql()
                .query_row(
                    "SELECT state FROM outbox WHERE run_id = (SELECT max(id) FROM runs)
                     ORDER BY id DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or_default();
            if last == state {
                break;
            }
            assert!(since.elapsed() < Duration::from_secs(5));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(f.pushes(), expected, "{push:?}");
    }
}

#[tokio::test]
async fn a_used_up_quota_is_noted_and_the_result_kept() {
    let f = Fixture::with(quick(100)).await;
    let setting = || f.store.note(&f.id, Note::PushQuotaExhausted).unwrap();
    f.store
        .set_note(&f.id, Note::Push, Push::ApprovalsAndResults.as_setting())
        .unwrap();
    f.say("slow").await;
    f.sees(&["處理中"]).await;
    f.channel.fail_next(SendError::QuotaExceeded);
    f.agent.release.notify_one();
    f.failed_down_to(0).await;
    f.settled("pending", 1).await;
    assert!(setting().unwrap().parse::<u64>().unwrap() > 0);
    assert_eq!(f.pushes(), 0);
    f.tap().await;
    f.sees(&["處理中", "echo slow"]).await;

    f.say("slow").await;
    f.sees(&["處理中", "echo slow", "處理中"]).await;
    f.agent.release.notify_one();
    f.sees(&["處理中", "echo slow", "處理中", "echo slow"])
        .await;
    f.settled("pending", 0).await;
    assert_eq!(setting(), None);
}

/// Whatever fails and whenever it restarts: every result arrives, none twice
/// without a warning, and no handle is used twice.
#[tokio::test]
async fn nothing_is_lost_in_random_sequences() {
    // Small, repeatable and good enough here.
    let mut state = 0x2545_f491_u64;
    let mut random = move |below: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % below
    };
    for round in 0..8 {
        let mut f = Fixture::with(quick(20)).await;
        let mut said = Vec::new();
        let mut unclear = 0;
        for i in 0..25 {
            match random(10) {
                0..=3 => {
                    // Two pages each.
                    let text = format!("m{i}\u{c}end of m{i}");
                    f.say(&text).await;
                    said.push(i);
                }
                4..=5 => {
                    f.send("me", InboundBody::Action(Sensitive::new("show".into())))
                        .await;
                }
                6 => f.channel.fail_next(SendError::HandleRejected),
                7 => {
                    f.channel.fail_next(SendError::Uncertain);
                    unclear += 1;
                }
                8 => {
                    f.shut_down().await;
                    f.start();
                }
                _ => tokio::time::sleep(Duration::from_millis(random(40))).await,
            }
        }
        // Collect the rest.
        let since = Instant::now();
        loop {
            let open: i64 = f
                .sql()
                .query_row(
                    "SELECT (SELECT count(*) FROM outbox WHERE state <> 'delivered')
                          + (SELECT count(*) FROM runs WHERE finished_at IS NULL)
                          + (SELECT count(*) FROM events WHERE processed_at IS NULL)",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            if open == 0 {
                break;
            }
            assert!(since.elapsed() < Duration::from_secs(60), "round {round}");
            // On a slow disk, tapping blindly would only make the queue longer.
            if f.store.next_event(&f.id).unwrap().is_none() {
                f.send("me", InboundBody::Action(Sensitive::new("show".into())))
                    .await;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let mut tokens = HashSet::new();
        for sent in f.channel.sent() {
            match sent {
                Sent::Reply { token, .. } => assert!(tokens.insert(token), "used twice"),
                Sent::Push { .. } => panic!("it must not push"),
                Sent::Busy { .. } => {}
            }
        }
        let messages = f.messages();
        let interrupted: i64 = f
            .sql()
            .query_row(
                "SELECT count(*) FROM runs WHERE state = 'interrupted'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let mut delivered = Vec::new();
        for i in &said {
            for part in [format!("echo m{i}"), format!("end of m{i}")] {
                let found: Vec<_> = (0..messages.len())
                    .filter(|n| *messages[*n].text.expose() == part)
                    .collect();
                assert!(found.len() <= 1, "round {round}: {part} came {found:?}");
                delivered.extend(found);
            }
        }
        let missing = 2 * said.len() - delivered.len();
        assert_eq!(missing as i64, 2 * interrupted, "round {round}");
        assert!(delivered.is_sorted(), "round {round}: {delivered:?}");
        let warned = messages.iter().filter(|m| m.note.is_some()).count();
        assert!(warned <= unclear, "round {round}");
    }
}
