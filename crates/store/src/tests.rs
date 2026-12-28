use std::{fs, path::Path};

use homepigeon_core::channel::ChannelId;

use super::*;

const V1: &[&str] = &["CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT;"];
const V2: &[&str] = &[V1[0], "ALTER TABLE settings ADD COLUMN note TEXT;"];
const V2_BROKEN: &[&str] = &[
    V1[0],
    "ALTER TABLE settings ADD COLUMN note TEXT; INSERT INTO missing VALUES (1);",
];
const DAY: Duration = Duration::from_secs(86_400);

fn sql(store: &Store, statements: &str) {
    store.connection().execute_batch(statements).unwrap();
}

fn count(store: &Store, table: &str) -> i64 {
    store
        .connection()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

pub fn line() -> ChannelId {
    ChannelId::new("line")
}

/// Links an official account, whose agent has the same name.
pub fn link(store: &Store, id: &str) -> i64 {
    let Saved::Done(agent) = store
        .add_agent(id, "claude", Path::new("/work"), false)
        .unwrap()
    else {
        panic!("the name is taken");
    };
    let account = LineAccount {
        channel: ChannelId::new(id),
        ..LineAccount::new(format!("U-{id}"), "@id".into(), format!("name of {id}"))
    };
    assert_eq!(
        store.add_line_account(&account, agent).unwrap(),
        Linked::Done
    );
    agent
}

/// Every file in the directory with its contents.
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                fs::read(&p).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

fn contains(dir: &Path, needle: &str) -> bool {
    snapshot(dir)
        .iter()
        .any(|(_, bytes)| bytes.windows(needle.len()).any(|w| w == needle.as_bytes()))
}

#[test]
fn data_survives_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let id = store.installation_id().unwrap();
    store.set_setting("k", "old").unwrap();
    store.set_setting("k", "new").unwrap();
    drop(store);

    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.setting("k").unwrap().as_deref(), Some("new"));
    assert_eq!(store.setting("missing").unwrap(), None);
    assert_eq!(store.installation_id().unwrap(), id);
    assert_eq!(id.len(), 16);
    assert!(migrate::backups(dir.path()).unwrap().is_empty());
}

#[test]
fn upgrading_keeps_the_data_and_leaves_a_usable_backup() {
    let dir = tempfile::tempdir().unwrap();
    Store::open_with(dir.path(), V1)
        .unwrap()
        .set_setting("k", "v")
        .unwrap();

    let store = Store::open_with(dir.path(), V2).unwrap();
    assert_eq!(store.setting("k").unwrap().as_deref(), Some("v"));
    sql(&store, "UPDATE settings SET note = 'added'");
    drop(store);

    // Restoring the backup is how an owner goes back to the old version.
    let backups = migrate::backups(dir.path()).unwrap();
    assert_eq!(backups.len(), 1);
    let restored = tempfile::tempdir().unwrap();
    fs::copy(&backups[0], restored.path().join(FILE_NAME)).unwrap();
    let old = Store::open_with(restored.path(), V1).unwrap();
    assert_eq!(old.setting("k").unwrap().as_deref(), Some("v"));
}

#[test]
fn the_first_format_is_upgraded_with_its_decisions() {
    let dir = tempfile::tempdir().unwrap();
    let old = Store::open_with(dir.path(), &migrate::MIGRATIONS[..1]).unwrap();
    add_run(&old, 1, "succeeded", 1, "text");
    drop(old);
    let store = Store::open(dir.path()).unwrap();
    let approvals = store.run_details(1).unwrap().unwrap().approvals;
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0].1, ApprovalState::Allowed);
    assert_eq!(store.granted_in(1).unwrap(), 0);
}

#[test]
fn a_failed_upgrade_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    Store::open_with(dir.path(), V1)
        .unwrap()
        .set_setting("k", "v")
        .unwrap();
    for _ in 0..5 {
        assert!(Store::open_with(dir.path(), V2_BROKEN).is_err());
    }
    // Repeated failures do not pile up backups.
    assert_eq!(migrate::backups(dir.path()).unwrap().len(), 3);

    let store = Store::open_with(dir.path(), V1).unwrap();
    assert_eq!(store.setting("k").unwrap().as_deref(), Some("v"));
    assert!(
        store
            .connection()
            .prepare("SELECT note FROM settings")
            .is_err()
    );
}

#[test]
fn newer_data_is_refused_and_left_untouched() {
    let refused = |dir: &Path| {
        assert!(matches!(
            Store::open_with(dir, V1),
            Err(StoreError::TooNew {
                found: 2,
                supported: 1
            })
        ));
    };
    // SQLite may leave an empty log and a rebuildable index next to the
    // database, so compare the files that hold data.
    let data = |dir: &Path| {
        let mut files = snapshot(dir);
        files.retain(|(name, bytes)| !name.ends_with("-shm") && !bytes.is_empty());
        files
    };

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_with(dir.path(), V2).unwrap();
    store.set_setting("k", "v").unwrap();
    // While the newer version is open, or after it crashed, its data is still
    // in the write-ahead log.
    let before = data(dir.path());
    assert_eq!(before.len(), 2);
    refused(dir.path());
    assert_eq!(data(dir.path()), before);

    drop(store);
    let before = data(dir.path());
    assert_eq!(before.len(), 1);
    refused(dir.path());
    assert_eq!(data(dir.path()), before);

    let store = Store::open_with(dir.path(), V2).unwrap();
    assert_eq!(store.setting("k").unwrap().as_deref(), Some("v"));
}

#[test]
fn another_programs_database_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE_NAME);
    Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE theirs (x)")
        .unwrap();
    let before = snapshot(dir.path());
    assert!(matches!(
        Store::open(dir.path()),
        Err(StoreError::NotOurs(_))
    ));
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn an_interrupted_first_start_recovers() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(FILE_NAME), "").unwrap();
    Store::open(dir.path()).unwrap();

    // Cut off after switching to WAL but before the tables were created.
    let dir = tempfile::tempdir().unwrap();
    Connection::open(dir.path().join(FILE_NAME))
        .unwrap()
        .pragma_update(None, "journal_mode", "WAL")
        .unwrap();
    Store::open(dir.path()).unwrap();
}

#[test]
fn the_schema_rejects_impossible_states() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    link(&store, "line");
    add_run(&store, 1, "running", 0, "secret");
    let rejected = [
        "INSERT INTO owner VALUES ('unknown', 'u', 0)",
        "INSERT INTO owner VALUES ('line', 'u', 0); INSERT INTO owner VALUES ('line', 'v', 0)",
        "INSERT INTO line_accounts (channel_id, bot_user_id, basic_id, name, created_at)
         VALUES ('other', 'U-line', '', '', 0)",
        "INSERT INTO events (channel_id, event_id, sender_id, chat_id, kind, occurred_at, received_at)
         VALUES ('line', 'e1', 'u', 'u', 'text', 0, 0)",
        "INSERT INTO events (id, channel_id, event_id, sender_id, chat_id, kind, occurred_at, received_at)
         VALUES (2, 'line', 'e2', 'u', 'u', 'text', 0, 0);
         INSERT INTO runs (event_id, channel_id, chat_id, state, created_at)
         VALUES (2, 'line', 'u', 'running', 0)",
        "INSERT INTO approvals (id, run_id, tool, created_at) VALUES ('a', 99, 'Bash', 0)",
        "INSERT INTO approvals (id, run_id, tool, state, created_at) VALUES ('a', 1, 'Bash', 'allowed', 0)",
    ];
    for statement in rejected {
        let result = store.connection().execute_batch(statement);
        assert!(
            matches!(&result, Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)),
            "{statement}: {result:?}"
        );
    }
}

/// Adds an event, its run, a reply and an approval, all at `at` milliseconds.
fn add_run(store: &Store, n: i64, state: &str, at: i64, text: &str) {
    let finished = if matches!(state, "queued" | "running") {
        "NULL".to_string()
    } else {
        at.to_string()
    };
    sql(
        store,
        &format!(
            "INSERT INTO events VALUES ({n}, 'line', 'e{n}', 'u', 'u', 'text', '{text}', 'tok', {at}, {at}, {at});
             INSERT INTO runs (id, event_id, channel_id, chat_id, state, session_id, error,
                               created_at, started_at, finished_at) VALUES ({n}, {n}, 'line', 'u', '{state}', 's', NULL, {at}, {at}, {finished});
             INSERT INTO outbox VALUES ({n}, {n}, 'line', 'u', '{text}', 'delivered', 0, 0, {at}, {at});
             INSERT INTO approvals (id, run_id, tool, input, state, created_at, decided_at)
                 VALUES ('a{n}', {n}, 'Bash', '{text}', 'allowed', {at}, {at});"
        ),
    );
}

#[test]
fn clean_up_removes_only_expired_data() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let now = SystemTime::now();
    let ago = |days: u32| unix_millis(now - days * DAY);
    add_run(&store, 1, "succeeded", ago(31), "old");
    add_run(&store, 2, "succeeded", ago(29), "recent");
    add_run(&store, 3, "running", ago(31), "active");
    add_run(&store, 4, "succeeded", ago(31), "waiting");
    sql(
        &store,
        &format!(
            "UPDATE outbox SET state = 'pending', delivered_at = NULL, created_at = {} WHERE id = 4;
             INSERT INTO outbox VALUES (5, NULL, 'line', 'u', 'uncollected', 'pending', 0, 0, {}, NULL);
             INSERT INTO events VALUES (6, 'line', 'e6', 'u', 'u', 'text', 'unprocessed', NULL, 0, 0, NULL);",
            ago(6),
            ago(8),
        ),
    );

    let cleaned = store.clean_up(now, Retention::default()).unwrap();
    assert_eq!(
        cleaned,
        Cleaned {
            messages: 3, // 1, 3 (delivered long ago) and 5
            events: 1,
            backups: 0
        }
    );
    let left: Vec<i64> = {
        let connection = store.connection();
        let mut query = connection
            .prepare("SELECT id FROM events ORDER BY id")
            .unwrap();
        let rows = query.query_map([], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    assert_eq!(left, [2, 3, 4, 6]);
    assert_eq!(count(&store, "runs"), 3);
    assert_eq!(count(&store, "approvals"), 3);
}

#[test]
fn the_console_sees_runs_with_everything_that_belongs_to_them() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    for (n, state) in [(1, "succeeded"), (2, "failed"), (3, "running")] {
        add_run(&store, n, state, n * 1000, &format!("text {n}"));
    }
    sql(
        &store,
        "INSERT INTO run_tool_servers VALUES (2, 'Gmail', 'needs-auth')",
    );
    let ids = |before, limit| -> Vec<_> {
        let runs = store.recent_runs(before, limit).unwrap();
        runs.iter().map(|run| run.id).collect()
    };
    assert_eq!(ids(None, 2), [3, 2]);
    assert_eq!(ids(Some(2), 2), [1]);
    assert_eq!(store.running_runs().unwrap()[0].id, 3);

    let RunDetails {
        run,
        messages,
        approvals,
    } = store.run_details(2).unwrap().unwrap();
    assert_eq!(run.state, RunState::Failed);
    assert_eq!(run.prompt.expose(), "text 2");
    assert_eq!(run.finished_at, Some(UNIX_EPOCH + Duration::from_secs(2)));
    assert_eq!(run.missing[0].name, "Gmail");
    assert_eq!(
        messages,
        [homepigeon_core::sensitive::Sensitive::new(
            "text 2".to_string()
        )]
    );
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0].1, ApprovalState::Allowed);
    assert!(store.run_details(9).unwrap().is_none());
}

#[test]
fn erasing_history_leaves_no_trace_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    {
        // An upgrade backup that contains a message.
        let old = Store::open(dir.path()).unwrap();
        add_run(&old, 1, "succeeded", 1, "ERASE-ME-PLEASE");
        migrate::back_up(&old.connection(), dir.path(), 1).unwrap();
    }
    let store = Store::open(dir.path()).unwrap();
    add_run(&store, 2, "running", 2, "STILL-NEEDED");
    store.set_setting("k", "v").unwrap();
    assert!(contains(dir.path(), "ERASE-ME-PLEASE"));

    store.erase_history().unwrap();

    assert!(!contains(dir.path(), "ERASE-ME-PLEASE"));
    assert!(migrate::backups(dir.path()).unwrap().is_empty());
    assert!(contains(dir.path(), "STILL-NEEDED"));
    assert_eq!(count(&store, "runs"), 1);
    // Both ids remain, so redelivered events are still recognised.
    assert_eq!(count(&store, "events"), 2);
    assert_eq!(store.setting("k").unwrap().as_deref(), Some("v"));
}

mod inbox {
    use homepigeon_core::{
        agent::{ApprovalId, ApprovalRequest, Decision, SessionId, ToolServer},
        channel::{
            ChannelId, ChatId, ChatKind, EventId, Inbound, InboundBody, ReplyHandle, SenderId,
        },
        sensitive::Sensitive,
    };

    use super::*;

    const MAX_AGE: Duration = Duration::from_secs(600);

    fn event(id: &str, age: Duration) -> Inbound {
        Inbound {
            event_id: EventId::new(id),
            channel: ChannelId::new("line"),
            sender: SenderId::new("u"),
            chat: ChatId::new("u"),
            chat_kind: ChatKind::Direct,
            occurred_at: SystemTime::now() - age,
            reply: Some(ReplyHandle::new("token")),
            body: InboundBody::Text(Sensitive::new(format!("text of {id}"))),
        }
    }

    fn record(store: &Store, events: Vec<Inbound>) -> usize {
        let mut connection = store.connection();
        let transaction = connection.transaction().unwrap();
        let new = events
            .into_iter()
            .filter_map(|e| {
                crate::events::insert(&transaction, e)
                    .unwrap()
                    .then_some(())
            })
            .count();
        transaction.commit().unwrap();
        new
    }

    fn next_id(store: &Store) -> Option<String> {
        let event = store.next_event(&line()).unwrap()?;
        Some(event.event_id.as_str().to_string())
    }

    #[test]
    fn events_are_handled_once_and_in_order_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let reopen = || Store::open(dir.path()).unwrap();
        let fresh = |id| event(id, Duration::ZERO);

        // Stopped after storing: the event is still there, with its content.
        assert_eq!(record(&reopen(), vec![fresh("a"), fresh("b")]), 2);
        let store = reopen();
        let first = store.next_event(&line()).unwrap().unwrap();
        assert_eq!(first.event_id.as_str(), "a");
        assert_eq!(first.reply, Some(ReplyHandle::new("token")));
        assert_eq!(
            first.body,
            InboundBody::Text(Sensitive::new("text of a".into()))
        );

        // Redelivered before it was handled.
        assert_eq!(record(&store, vec![fresh("a"), fresh("c")]), 1);
        assert!(matches!(
            store.queue_run(first.id, 10, "").unwrap(),
            Queueing::Queued(_)
        ));
        drop(store);

        // Stopped after queueing: one queued run, not handled again.
        let store = reopen();
        assert_eq!(
            store.queue_run(first.id, 10, "").unwrap(),
            Queueing::AlreadyHandled
        );
        assert_eq!(record(&store, vec![fresh("a")]), 0);
        assert_eq!(count(&store, "runs WHERE state = 'queued'"), 1);
        assert_eq!(next_id(&store).as_deref(), Some("b"));

        for expected in ["b", "c"] {
            let event = store.next_event(&line()).unwrap().unwrap();
            assert_eq!(event.event_id.as_str(), expected);
            store.finish_event(event.id).unwrap();
        }
        assert_eq!(next_id(&store), None);
        assert_eq!(count(&store, "runs"), 1);
    }

    #[test]
    fn messages_that_waited_too_long_are_reported_instead_of_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let minutes = |n: u64| Duration::from_secs(n * 60);
        let mut sticker = event("old-sticker", minutes(11));
        sticker.body = InboundBody::Unsupported;
        record(
            &store,
            vec![
                event("old-queued", minutes(12)),
                event("old", minutes(11)),
                sticker,
                event("recent", minutes(9)),
            ],
        );
        let queued = store.next_event(&line()).unwrap().unwrap();
        store.queue_run(queued.id, 10, "").unwrap();

        let expire = || {
            store
                .expire_waiting(&line(), SystemTime::now(), MAX_AGE, "not run")
                .unwrap()
        };
        assert_eq!(expire(), 2);
        assert_eq!(expire(), 0);
        assert_eq!(count(&store, "runs WHERE state = 'expired'"), 2);
        assert_eq!(
            count(
                &store,
                "outbox WHERE body = 'not run' AND state = 'pending'"
            ),
            2
        );
        assert_eq!(next_id(&store).as_deref(), Some("recent"));
    }

    /// Queues a run for each event and returns the outcomes.
    fn queue(store: &Store, ids: &[&str]) -> Vec<Queueing> {
        let queue_one = |id: &&str| {
            record(store, vec![event(id, Duration::ZERO)]);
            let event = store.next_event(&line()).unwrap().unwrap();
            let outcome = store.queue_run(event.id, 2, "wait").unwrap();
            store.finish_event(event.id).unwrap();
            outcome
        };
        ids.iter().map(queue_one).collect()
    }

    #[test]
    fn the_queue_is_limited_and_says_so_when_other_work_goes_first() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        queue(&store, &["a"]);
        assert_eq!(count(&store, "outbox"), 0);
        assert!(store.start_next_run(&line()).unwrap().is_some());

        // The running one does not take a place.
        let outcomes = queue(&store, &["b", "c", "d"]);
        assert!(matches!(
            outcomes[..],
            [Queueing::Queued(_), Queueing::Queued(_), Queueing::Full]
        ));
        assert_eq!(count(&store, "outbox WHERE body = 'wait'"), 2);
        assert_eq!(store.workload(&line()).unwrap().queued, 2);
        assert_eq!(count(&store, "runs"), 3);
    }

    #[test]
    fn a_run_is_saved_only_while_it_is_running() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        queue(&store, &["a", "b"]);
        let run = store.start_next_run(&line()).unwrap().unwrap();
        assert_eq!(run.prompt.expose(), "text of a");
        assert!(run.session.is_none());
        let session = SavedSession {
            id: SessionId::new("s"),
            working_dir: "/work".into(),
        };
        let servers = [ToolServer {
            name: "mail".into(),
            status: "needs-auth".into(),
        }];
        store.set_run_session(run.id, &session, &servers).unwrap();
        assert_eq!(count(&store, "run_tool_servers"), 1);
        assert!(store.is_running(run.id).unwrap());
        assert!(store.finish_run(run.id, RunEnd::Succeeded, "done").unwrap());
        assert!(!store.is_running(run.id).unwrap());

        // Too late.
        assert!(!store.finish_run(run.id, RunEnd::Failed, "again").unwrap());
        let other = SavedSession {
            id: SessionId::new("late"),
            ..session.clone()
        };
        store.set_run_session(run.id, &other, &[]).unwrap();

        let next = store.start_next_run(&line()).unwrap().unwrap();
        assert_eq!(next.session, Some(session));
        assert_eq!(count(&store, "outbox WHERE body = 'again'"), 0);
        store.clear_session(&next.channel, &next.chat).unwrap();
        assert_eq!(count(&store, "sessions"), 0);
    }

    #[test]
    fn a_run_cut_off_by_a_crash_is_reported_and_not_repeated() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        queue(&store, &["a"]);
        let run = store.start_next_run(&line()).unwrap().unwrap().id;
        sql(
            &store,
            &format!(
                "INSERT INTO approvals (id, run_id, tool, created_at) VALUES ('x', {run}, 'Bash', 0)"
            ),
        );
        assert_eq!(store.workload(&line()).unwrap().approvals, 1);
        drop(store);

        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.interrupt_running(&line(), "cut off").unwrap(), 1);
        assert_eq!(store.interrupt_running(&line(), "cut off").unwrap(), 0);
        assert!(store.start_next_run(&line()).unwrap().is_none());
        assert_eq!(count(&store, "runs WHERE state = 'interrupted'"), 1);
        assert_eq!(count(&store, "outbox WHERE body = 'cut off'"), 1);
        assert_eq!(store.workload(&line()).unwrap().approvals, 0);
    }

    fn request(id: &str) -> ApprovalRequest {
        ApprovalRequest {
            id: ApprovalId::new(id),
            tool: "Bash".into(),
            input: Sensitive::new("{}".into()),
        }
    }

    #[test]
    fn a_request_is_decided_once_and_only_while_its_run_lasts() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        queue(&store, &["a"]);
        let run = store.start_next_run(&line()).unwrap().unwrap().id;
        let id = |id: &str| ApprovalId::new(id);
        for name in ["1", "2", "3"] {
            assert!(store.add_approval(run, &request(name)).unwrap());
        }
        assert!(store.add_approval(run, &request("1")).is_err());
        assert_eq!(store.pending_approvals(&line()).unwrap().len(), 3);
        assert_eq!(store.approval_decision(&id("1")).unwrap(), None);

        // The first decision stands.
        assert!(
            store
                .decide_approval(&line(), &id("1"), Decision::Deny)
                .unwrap()
        );
        assert!(
            !store
                .decide_approval(&line(), &id("1"), Decision::Allow)
                .unwrap()
        );
        assert!(
            !store
                .decide_approval(&line(), &id("unknown"), Decision::Allow)
                .unwrap()
        );
        assert!(
            store
                .decide_approval(&line(), &id("2"), Decision::TimedOut)
                .unwrap()
        );
        assert!(
            !store
                .decide_approval(&line(), &id("2"), Decision::Allow)
                .unwrap()
        );

        store.finish_run(run, RunEnd::Failed, "").unwrap();
        assert!(
            !store
                .decide_approval(&line(), &id("3"), Decision::Allow)
                .unwrap()
        );
        assert!(!store.add_approval(run, &request("4")).unwrap());
        for (name, decision) in [
            ("1", Decision::Deny),
            ("2", Decision::TimedOut),
            ("3", Decision::Deny),
        ] {
            assert_eq!(store.approval_decision(&id(name)).unwrap(), Some(decision));
        }
    }

    #[test]
    fn requests_are_granted_only_while_undecided_and_running() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        queue(&store, &["a"]);
        let run = store.start_next_run(&line()).unwrap().unwrap().id;
        let id = |id: &str| ApprovalId::new(id);
        let (by_run, by_hour) = (Grant::Run, Grant::Hour);
        assert!(store.add_granted(run, &request("1"), by_run).unwrap());
        assert!(store.pending_approvals(&line()).unwrap().is_empty());
        for name in ["2", "3", "4"] {
            store.add_approval(run, &request(name)).unwrap();
        }
        assert!(store.grant_pending(&id("2"), by_hour).unwrap());
        assert!(!store.grant_pending(&id("2"), by_run).unwrap());
        store
            .decide_approval(&line(), &id("3"), Decision::Deny)
            .unwrap();
        assert!(!store.grant_pending(&id("3"), by_run).unwrap());
        assert_eq!(store.granted_in(run).unwrap(), 2);

        store.finish_run(run, RunEnd::Succeeded, "").unwrap();
        assert!(!store.grant_pending(&id("4"), by_run).unwrap());
        assert!(!store.add_granted(run, &request("5"), by_run).unwrap());
        let details = store.run_details(run).unwrap().unwrap();
        let states: Vec<_> = details.approvals.iter().map(|a| a.1).collect();
        assert_eq!(
            states,
            [
                ApprovalState::Granted(by_run),
                ApprovalState::Granted(by_hour),
                ApprovalState::Denied,
                ApprovalState::Void
            ]
        );
    }

    #[test]
    fn the_yolo_mode_allows_nothing_once_it_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut agents = Vec::new();
        for name in ["a", "b"] {
            store.add_agent(name, "claude", dir.path(), false).unwrap();
            agents.push(store.agents().unwrap().pop().unwrap());
        }
        let (agent, other) = (agents[0].id, agents[1].id);
        assert!(!agents[0].yolo);
        store.choose_agent(&line(), agent, false).unwrap();
        queue(&store, &["a"]);
        let run = store.start_next_run(&line()).unwrap().unwrap().id;
        store.add_approval(run, &request("1")).unwrap();
        let add = |name: &str| store.add_granted(run, &request(name), Grant::Yolo).unwrap();
        let grant = || {
            store
                .grant_pending(&ApprovalId::new("1"), Grant::Yolo)
                .unwrap()
        };

        assert!(store.set_yolo(other, true).unwrap());
        assert!(!add("2") && !grant());
        assert!(store.set_yolo(agent, true).unwrap());
        assert!(add("2") && grant());
        assert!(store.set_yolo(agent, false).unwrap());
        assert!(!add("3"));
        assert!(!store.set_yolo(99, true).unwrap());
    }

    #[test]
    fn a_tap_counts_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        queue(&store, &["a"]);
        let run = store.start_next_run(&line()).unwrap().unwrap().id;
        store.add_approval(run, &request("1")).unwrap();
        let tap = |name: &str| {
            record(&store, vec![event(name, Duration::ZERO)]);
            store.next_event(&line()).unwrap().unwrap().id
        };
        let id = ApprovalId::new("1");
        let allow = |tap| {
            store
                .tap_approval(tap, &id, Decision::Allow, "gone")
                .unwrap()
        };
        let first = tap("first");
        assert!(allow(first));
        // The same event again, and another one that is too late.
        assert!(!allow(first));
        assert!(!allow(tap("second")));
        assert_eq!(count(&store, "outbox WHERE body = 'gone'"), 1);
    }

    #[test]
    fn a_tap_from_another_chat_decides_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        queue(&store, &["a"]);
        let run = store.start_next_run(&line()).unwrap().unwrap().id;
        store.add_approval(run, &request("1")).unwrap();
        let mut other = event("tap", Duration::ZERO);
        other.chat = ChatId::new("elsewhere");
        record(&store, vec![other]);
        let tap = store.next_event(&line()).unwrap().unwrap().id;
        let id = ApprovalId::new("1");
        assert!(
            !store
                .tap_approval(tap, &id, Decision::Allow, "gone")
                .unwrap()
        );
        assert_eq!(store.approval_decision(&id).unwrap(), None);
        assert_eq!(count(&store, "outbox WHERE body = 'gone'"), 1);
    }
}
