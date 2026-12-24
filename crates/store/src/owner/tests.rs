use homepigeon_core::channel::{ChatKind, EventId, ReplyHandle};

use super::*;
use crate::tests::{line, link};

const NOTICE: &str = "paired!";

struct Fixture {
    gatekeeper: Gatekeeper,
    store: Arc<Store>,
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        link(&store, "line");
        Self {
            gatekeeper: Gatekeeper::new(store.clone(), line(), NOTICE).unwrap(),
            store,
            dir,
        }
    }

    fn paired_with(user: &str) -> Self {
        let fixture = Self::new();
        fixture.pair(user);
        fixture
    }

    fn code(&self) -> String {
        self.gatekeeper.start_pairing(true).unwrap().into_exposed()
    }

    fn pair(&self, user: &str) {
        let code = self.code();
        self.say(&format!("pair-{user}-{code}"), user, &code);
        assert_eq!(self.owner().as_deref(), Some(user));
        let event = self.store.next_event(&line()).unwrap().unwrap();
        self.store.finish_event(event.id).unwrap();
        self.sql("DELETE FROM outbox");
    }

    fn say(&self, id: &str, user: &str, text: &str) {
        self.say_at(id, user, text, SystemTime::now());
    }

    fn say_at(&self, id: &str, user: &str, text: &str, now: SystemTime) {
        self.gatekeeper
            .accept_at(vec![event(id, user, text)], now)
            .unwrap();
    }

    fn owner(&self) -> Option<String> {
        let current = self.gatekeeper.owner().borrow().clone();
        // What is announced must be what is stored.
        assert_eq!(
            read_owner(&self.store.connection(), &line()).unwrap(),
            current
        );
        current.map(|owner| owner.as_str().to_string())
    }

    fn next_body(&self) -> Option<InboundBody> {
        Some(self.store.next_event(&line()).unwrap()?.body)
    }

    fn sql(&self, statements: &str) {
        self.store.connection().execute_batch(statements).unwrap();
    }

    fn count(&self, query: &str) -> i64 {
        self.store
            .connection()
            .query_row(&format!("SELECT count(*) FROM {query}"), [], |r| r.get(0))
            .unwrap()
    }
}

fn event(id: &str, user: &str, text: &str) -> Inbound {
    Inbound {
        event_id: EventId::new(id),
        channel: ChannelId::new("line"),
        sender: SenderId::new(user),
        chat: ChatId::new(user),
        chat_kind: ChatKind::Direct,
        occurred_at: SystemTime::now(),
        reply: Some(ReplyHandle::new("token")),
        body: InboundBody::Text(Sensitive::new(text.into())),
    }
}

fn text(value: &str) -> InboundBody {
    InboundBody::Text(Sensitive::new(value.into()))
}

/// Any code but the right one.
fn wrong(code: &str) -> &'static str {
    if code == "0000-0000" {
        "1111-1111"
    } else {
        "0000-0000"
    }
}

#[test]
fn everyone_is_refused_before_pairing() {
    let f = Fixture::new();
    f.say("e1", "stranger", "rm -rf /");
    f.say("e2", "stranger", "ABCD-EFGH");
    assert_eq!(f.count("events"), 0);
    assert_eq!(f.owner(), None);
    assert_eq!(f.gatekeeper.pairing_status(), PairingStatus::Idle);
}

#[test]
fn a_strangers_message_never_reaches_the_disk() {
    let f = Fixture::paired_with("owner");
    f.say("e1", "stranger", "STRANGER-SECRET");
    f.say("e2", "owner", "OWNER-MESSAGE");
    let on_disk = |needle: &str| {
        std::fs::read_dir(f.dir.path()).unwrap().any(|entry| {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
        })
    };
    assert!(on_disk("OWNER-MESSAGE"));
    assert!(!on_disk("STRANGER-SECRET"));
    assert!(!on_disk("stranger"));
    assert_eq!(f.next_body(), Some(text("OWNER-MESSAGE")));
}

#[test]
fn the_same_user_id_on_another_channel_is_a_stranger() {
    let f = Fixture::paired_with("owner");
    let mut other = event("e1", "owner", "hi");
    other.channel = ChannelId::new("elsewhere");
    f.gatekeeper
        .accept_at(vec![other], SystemTime::now())
        .unwrap();
    assert_eq!(f.next_body(), None);
}

#[test]
fn the_right_code_pairs_and_is_not_passed_on() {
    let f = Fixture::new();
    let changes = f.gatekeeper.owner();
    let code = f.code();
    f.say("e1", "me", &code);

    assert_eq!(f.owner().as_deref(), Some("me"));
    assert!(changes.has_changed().unwrap());
    assert_eq!(f.gatekeeper.pairing_status(), PairingStatus::Idle);
    let stored = f.store.next_event(&line()).unwrap().unwrap();
    assert_eq!(
        stored.body,
        InboundBody::Action(Sensitive::new(PAIRED_ACTION.into()))
    );
    assert!(stored.reply.is_some());
    f.store.finish_event(stored.id).unwrap();
    assert_eq!(
        f.count("outbox WHERE body = 'paired!' AND chat_id = 'me'"),
        1
    );

    // LINE delivers the same event again, now that its sender is the owner.
    f.say("e1", "me", &code);
    assert_eq!(f.next_body(), None);
    assert_eq!(f.count("outbox"), 1);

    let reopened = Gatekeeper::new(f.store.clone(), line(), NOTICE).unwrap();
    assert_eq!(reopened.owner().borrow().as_ref().unwrap().as_str(), "me");
}

#[test]
fn a_code_works_once() {
    let f = Fixture::new();
    let code = f.code();
    f.say("e1", "me", &code);
    f.say("e2", "other", &code);
    assert_eq!(f.owner().as_deref(), Some("me"));
}

#[test]
fn a_code_expires_after_ten_minutes() {
    let f = Fixture::new();
    let start = SystemTime::now();
    let minutes = |m: u64| start + Duration::from_secs(m * 60);
    let code = f.gatekeeper.start_pairing_at(false, start).unwrap();
    f.say_at("e1", "me", code.expose(), minutes(10));
    assert_eq!(f.owner(), None);
    assert_eq!(f.gatekeeper.status_at(minutes(10)), PairingStatus::Expired);

    let code = f.gatekeeper.start_pairing_at(false, start).unwrap();
    f.say_at("e2", "me", code.expose(), minutes(9));
    assert_eq!(f.owner().as_deref(), Some("me"));
}

#[test]
fn a_new_code_replaces_the_old_one() {
    let f = Fixture::new();
    let old = f.code();
    let new = f.code();
    f.say("e1", "me", &old);
    assert_eq!(f.owner(), None);
    f.say("e2", "me", &new);
    assert_eq!(f.owner().as_deref(), Some("me"));

    let cancelled = f.code();
    f.gatekeeper.cancel_pairing();
    f.say("e3", "other", &cancelled);
    assert_eq!(f.owner().as_deref(), Some("me"));
}

#[test]
fn ten_wrong_codes_lock_pairing() {
    let f = Fixture::new();
    let code = f.code();
    for i in 0..9 {
        f.say(&format!("w{i}"), &format!("guesser{i}"), wrong(&code));
        // Small talk is not an attempt.
        f.say(&format!("h{i}"), "someone", "你好，請問有營業嗎");
    }
    assert!(matches!(
        f.gatekeeper.pairing_status(),
        PairingStatus::Waiting { .. }
    ));
    f.say("w9", "guesser", wrong(&code));
    assert_eq!(f.gatekeeper.pairing_status(), PairingStatus::Locked);
    f.say("late", "guesser", &code);
    assert_eq!(f.owner(), None);

    let fresh = f.code();
    f.say("ok", "me", &fresh);
    assert_eq!(f.owner().as_deref(), Some("me"));
}

#[test]
fn guesses_in_one_delivery_are_counted() {
    let f = Fixture::new();
    let code = f.code();
    let mut events: Vec<_> = (0..10)
        .map(|i| event(&format!("w{i}"), "guesser", wrong(&code)))
        .collect();
    events.push(event("right", "guesser", &code));
    f.gatekeeper.accept_at(events, SystemTime::now()).unwrap();
    assert_eq!(f.owner(), None);
}

#[test]
fn replacing_the_owner_needs_confirmation_and_a_successful_pairing() {
    let f = Fixture::paired_with("old");
    assert!(matches!(
        f.gatekeeper.start_pairing(false),
        Err(StartPairingError::WouldReplaceOwner)
    ));
    let code = f.code();
    // Until then the old owner keeps working, even with code-like messages.
    f.say("e1", "old", wrong(&code));
    assert_eq!(f.next_body(), Some(text(wrong(&code))));
    f.say("e2", "new", &code);
    assert_eq!(f.owner().as_deref(), Some("new"));
    f.say("e3", "old", "still there?");
    assert_eq!(f.count("events WHERE event_id = 'e3'"), 0);
}

fn queue(f: &Fixture, event: i64) -> i64 {
    match f.store.queue_run(event, 10, "wait").unwrap() {
        crate::Queueing::Queued(run) => run,
        other => panic!("{other:?}"),
    }
}

/// Gives `old` one of everything.
fn add_work(f: &Fixture) {
    f.say("queued", "old", "a");
    let queued = f.store.next_event(&line()).unwrap().unwrap();
    queue(f, queued.id);
    f.say("done", "old", "b");
    let done = f.store.next_event(&line()).unwrap().unwrap();
    let run = queue(f, done.id);
    f.say("unread", "old", "c");
    f.sql(&format!(
        "UPDATE runs SET state = 'running' WHERE id = {run};
         INSERT INTO approvals (id, run_id, tool, created_at) VALUES ('a', {run}, 'Bash', 0);
         INSERT INTO outbox (run_id, channel_id, chat_id, body, created_at)
         VALUES ({run}, 'line', 'old', 'result', 0);
         INSERT INTO sessions VALUES ('line', 'old', 's', '/', 0);
         -- Its events were cleaned up long ago.
         INSERT INTO sessions VALUES ('line', 'old-chat', 's', '/', 0);"
    ));
}

fn assert_nothing_left_for_old(f: &Fixture) {
    assert_eq!(
        f.count("events WHERE processed_at IS NULL AND sender_id = 'old'"),
        0
    );
    assert_eq!(f.count("runs WHERE state = 'stopped'"), 2);
    assert_eq!(f.count("runs"), 2);
    assert_eq!(f.count("approvals WHERE state = 'void'"), 1);
    assert_eq!(f.count("outbox WHERE chat_id = 'old'"), 0);
    assert_eq!(f.count("sessions"), 0);
}

#[test]
fn a_new_owner_inherits_nothing() {
    let f = Fixture::paired_with("old");
    add_work(&f);
    let mut changes = f.gatekeeper.owner();
    changes.mark_unchanged();
    let code = f.code();
    f.say("pair", "new", &code);
    assert_nothing_left_for_old(&f);
    assert!(changes.has_changed().unwrap());
    assert_eq!(f.count("outbox WHERE chat_id = 'new'"), 1);
}

#[test]
fn unpairing_stops_everything_and_refuses_everyone() {
    let f = Fixture::paired_with("old");
    add_work(&f);
    let code = f.code();
    f.gatekeeper.unpair().unwrap();
    assert_nothing_left_for_old(&f);
    assert_eq!(f.owner(), None);
    // A code from before does not survive either.
    f.say("e1", "old", &code);
    f.say("e2", "old", "hello");
    assert_eq!(f.owner(), None);
    assert_eq!(f.next_body(), None);
    f.gatekeeper.unpair().unwrap();
}

#[test]
fn pairing_the_same_owner_again_keeps_their_work() {
    let f = Fixture::paired_with("old");
    add_work(&f);
    let mut changes = f.gatekeeper.owner();
    changes.mark_unchanged();
    let code = f.code();
    f.say("again", "old", &code);
    assert!(!changes.has_changed().unwrap());
    assert_eq!(f.count("runs WHERE state = 'queued'"), 1);
    assert_eq!(f.count("sessions"), 2);
    assert_eq!(f.count("outbox WHERE body = 'paired!'"), 1);
}

#[test]
fn a_failed_pairing_can_be_repeated() {
    let f = Fixture::new();
    let code = f.code();
    f.sql("ALTER TABLE outbox RENAME TO gone");
    let result = f
        .gatekeeper
        .accept_at(vec![event("e1", "me", &code)], SystemTime::now());
    assert!(result.is_err());
    assert_eq!(f.owner(), None);
    f.sql("ALTER TABLE gone RENAME TO outbox");
    f.say("e1", "me", &code);
    assert_eq!(f.owner().as_deref(), Some("me"));
}

#[test]
fn codes_are_varied_and_forgiving_to_type() {
    let f = Fixture::new();
    let codes: std::collections::HashSet<_> = (0..200).map(|_| f.code()).collect();
    assert_eq!(codes.len(), 200);
    let characters: std::collections::HashSet<_> = codes.iter().flat_map(|c| c.chars()).collect();
    assert_eq!(characters.len(), 33); // The alphabet and the dash.

    let expected = Some(*b"0A1BC123");
    for typed in [
        "0A1B-C123",
        " 0a1bc123\n",
        "OalB ClZ3".replace('Z', "2").as_str(),
    ] {
        assert_eq!(parse_code(typed), expected, "{typed}");
    }
    for other in [
        "",
        "0A1B-C12",
        "0A1B-C1234",
        "0A1B-C12U",
        "你好你好你好你好",
    ] {
        assert_eq!(parse_code(other), None, "{other}");
    }
}
