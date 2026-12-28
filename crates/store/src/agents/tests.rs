use std::{fs, path::Path};

use homepigeon_core::{
    agent::{ApprovalId, ApprovalRequest, Decision, SessionId},
    sensitive::Sensitive,
};

use super::*;
use crate::{
    Queueing, RunEnd, SavedSession, StartedRun, StoreError, migrate,
    tests::{line, link},
};

/// The format before there were agents.
fn old(dir: &Path, statements: &str) {
    let store = Store::open_with(dir, &migrate::MIGRATIONS[..1]).unwrap();
    store.connection().execute_batch(statements).unwrap();
}

fn set(settings: &[(&str, &str)]) -> String {
    let set = |(key, value): &(&str, &str)| {
        format!("INSERT INTO settings (key, value) VALUES ('{key}', '{value}');")
    };
    settings.iter().map(set).collect()
}

fn texts(store: &Store, query: &str) -> Vec<String> {
    let connection = store.connection();
    let mut query = connection.prepare(query).unwrap();
    let rows = query.query_map([], |row| row.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

#[test]
fn an_upgrade_makes_an_agent_of_a_finished_setup() {
    const CLAUDE: (&str, &str) = ("agent_program", "/bin/claude");
    const CODEX: (&str, &str) = ("codex_program", "/bin/codex");
    const DIR: (&str, &str) = ("working_dir", "/work");
    const SESSIONS: &str = "
        INSERT INTO sessions VALUES ('line', 'a', 'one', '/work', 1);
        INSERT INTO sessions VALUES ('line', 'b', 'codex:two', '/work', 1);";
    let claude = Some(("Claude Code", "claude"));
    let codex = Some(("Codex", "codex"));
    let cases: [(&[_], _, &[&str], Option<&str>); 9] = [
        (&[], None, &[], None),
        // Before there was a choice.
        (&[CLAUDE, DIR], claude, &["one"], None),
        (&[("agent_kind", "claude"), DIR], claude, &["one"], None),
        (
            &[("agent_kind", "codex"), CLAUDE, CODEX, DIR],
            codex,
            &["two"],
            None,
        ),
        // Not finished: goes on with what was chosen.
        (&[CLAUDE], None, &[], Some("claude")),
        (&[("agent_kind", "codex")], None, &[], Some("codex")),
        // The choice was taken back.
        (&[("agent_kind", ""), CLAUDE, DIR], None, &[], Some("")),
        // The agent never worked, so none was chosen.
        (&[DIR], None, &[], None),
        // Changed to one that is not installed yet.
        (
            &[("agent_kind", "codex"), CLAUDE, DIR],
            codex,
            &["two"],
            None,
        ),
    ];
    for (settings, agent, sessions, kind) in cases {
        let dir = tempfile::tempdir().unwrap();
        old(dir.path(), &(set(settings) + SESSIONS));
        let store = Store::open_with(dir.path(), &migrate::MIGRATIONS[..2]).unwrap();
        // As text, because later formats know more about an agent.
        let found = "SELECT name || ',' || kind || ',' || working_dir FROM agents";
        let expected = agent.map(|(name, kind)| format!("{name},{kind},/work"));
        assert_eq!(
            texts(&store, found),
            Vec::from_iter(expected),
            "{settings:?}"
        );
        let answers = texts(
            &store,
            "SELECT channel_id FROM channel_agents JOIN agents ON id = agent_id",
        );
        assert_eq!(answers, Vec::from_iter(agent.map(|_| "line")));
        let left = texts(&store, "SELECT session_id FROM sessions");
        assert_eq!(left, sessions, "{settings:?}");
        assert_eq!(store.setting("agent_kind").unwrap().as_deref(), kind);
        assert_eq!(store.setting("working_dir").unwrap(), None);
        for (key, value) in [CLAUDE, CODEX] {
            let expected = settings.contains(&(key, value)).then_some(value);
            assert_eq!(store.setting(key).unwrap().as_deref(), expected);
        }
        assert_eq!(migrate::backups(dir.path()).unwrap().len(), 1);
    }
}

#[test]
fn an_upgrade_keeps_the_queue_the_history_and_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let mut data = set(&[
        ("agent_kind", "codex"),
        ("working_dir", "/work"),
        (
            "line_account",
            r#"{"user_id":"U","basic_id":"@a","name":"A"}"#,
        ),
    ]);
    data += "INSERT INTO owner VALUES (1, 'line', 'me', 1);";
    for (id, state, finished) in [(1, "succeeded", "3"), (2, "queued", "NULL")] {
        data += &format!(
            "INSERT INTO events VALUES ({id}, 'line', 'e{id}', 'me', 'me', 'text', 't{id}', NULL, 1, 1, 1);
             INSERT INTO runs VALUES ({id}, {id}, 'line', 'me', '{state}', NULL, NULL, 1, NULL, {finished});"
        );
    }
    old(dir.path(), &data);
    let store = Store::open(dir.path()).unwrap();
    let history = store.recent_runs(None, 10).unwrap();
    let agents: Vec<_> = history.iter().map(|run| run.agent.as_deref()).collect();
    // Who did the finished one is not known.
    assert_eq!(agents, [Some("Codex"), None]);
    assert!(history.iter().all(|run| !run.agent_removed));
    let run = store.start_next_run(&line()).unwrap().unwrap();
    assert_eq!(run.agent.unwrap().name, "Codex");
    assert_eq!(run.took_over, None);
    assert_eq!(texts(&store, "SELECT sender_id FROM owner"), ["me"]);
}

#[test]
fn a_failed_upgrade_leaves_the_old_data_and_a_backup() {
    let dir = tempfile::tempdir().unwrap();
    // Is in the way after the first table was made.
    let data = set(&[("agent_kind", "codex"), ("working_dir", "/work")])
        + "CREATE TABLE channel_agents (x TEXT) STRICT;";
    old(dir.path(), &data);
    assert!(matches!(
        Store::open(dir.path()),
        Err(StoreError::Sqlite(_))
    ));
    let backups = migrate::backups(dir.path()).unwrap();
    assert_eq!(backups.len(), 1);
    let restored = tempfile::tempdir().unwrap();
    fs::copy(&backups[0], restored.path().join("homepigeon.db")).unwrap();
    for dir in [dir.path(), restored.path()] {
        let store = Store::open_with(dir, &migrate::MIGRATIONS[..1]).unwrap();
        let dir = store.setting("working_dir").unwrap();
        assert_eq!(dir.as_deref(), Some("/work"));
        assert!(store.agents().is_err());
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    store: Store,
    a: i64,
    b: i64,
}

impl Fixture {
    /// Two agents, of which `a` answers.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = link(&store, "line");
        store.change_agent(a, "a", Path::new("/work")).unwrap();
        let b = match store.add_agent("b", "claude", Path::new("/work"), false) {
            Ok(Saved::Done(id)) => id,
            other => panic!("{other:?}"),
        };
        Self {
            _dir: dir,
            store,
            a,
            b,
        }
    }

    fn queue(&self, event: i64) -> i64 {
        let insert = format!(
            "INSERT INTO events (id, channel_id, event_id, sender_id, chat_id, kind, body,
                                 occurred_at, received_at)
             VALUES ({event}, 'line', 'e{event}', 'me', 'me', 'text', 't', 1, 1)"
        );
        self.store.connection().execute(&insert, []).unwrap();
        match self.store.queue_run(event, 10, "waits").unwrap() {
            Queueing::Queued(run) => run,
            other => panic!("{other:?}"),
        }
    }

    fn start(&self) -> StartedRun {
        self.store.start_next_run(&line()).unwrap().unwrap()
    }

    fn choose(&self, id: i64, consent: bool) -> Choice {
        self.store.choose_agent(&line(), id, consent).unwrap()
    }
}

#[test]
fn another_agent_takes_over_only_with_consent_and_from_the_start() {
    let f = Fixture::new();
    let done = f.queue(1);
    assert_eq!(f.start().agent.unwrap().id, f.a);
    let session = SavedSession {
        id: SessionId::new("s"),
        working_dir: "/work".into(),
    };
    f.store.set_run_session(done, &session, &[]).unwrap();
    assert!(
        f.store
            .finish_run(done, RunEnd::Succeeded, "result")
            .unwrap()
    );
    let running = f.queue(2);
    assert!(f.start().session.is_some());
    let request = ApprovalRequest {
        id: ApprovalId::new("r"),
        tool: "Bash".into(),
        input: Sensitive::new("{}".into()),
    };
    assert!(f.store.add_approval(running, &request).unwrap());
    f.queue(3);

    assert_eq!(f.choose(f.a, true), Choice::Same);
    assert_eq!(f.choose(99, true), Choice::Gone);
    assert_eq!(f.choose(f.b, false), Choice::WouldStop(2));
    // So far nothing has happened.
    assert!(f.store.is_running(running).unwrap());
    let pending = f.store.pending_approvals(&line()).unwrap();
    assert_eq!(pending[0].agent.as_deref(), Some("a"));
    assert_eq!(f.store.channel_agent(&line()).unwrap().unwrap().id, f.a);

    assert_eq!(f.choose(f.b, true), Choice::Changed(2));
    assert!(!f.store.is_running(running).unwrap());
    assert!(f.store.start_next_run(&line()).unwrap().is_none());
    let allowed = f
        .store
        .decide_approval(&line(), &request.id, Decision::Allow);
    assert!(!allowed.unwrap());
    // What the old agent still says about them is dropped, but not what it
    // finished before.
    f.store.set_run_session(running, &session, &[]).unwrap();
    let late = f.store.finish_run(running, RunEnd::Succeeded, "late");
    assert!(!late.unwrap());
    assert_eq!(texts(&f.store, "SELECT body FROM outbox"), ["result"]);

    // The count stays until the owner was told, whoever answers by then.
    assert_eq!(f.choose(f.a, false), Choice::Changed(0));
    let next = f.queue(4);
    let run = f.start();
    assert!(run.session.is_none());
    assert_eq!((run.agent.unwrap().id, run.took_over), (f.a, Some(2)));
    f.store
        .finish_run(next, RunEnd::Interrupted, "cut off")
        .unwrap();
    let next = f.queue(5);
    assert_eq!(f.start().took_over, Some(2));
    f.store.finish_run(next, RunEnd::Succeeded, "told").unwrap();
    f.queue(6);
    assert_eq!(f.start().took_over, None);
}

#[test]
fn a_change_that_fails_halfway_changes_nothing() {
    let f = Fixture::new();
    let run = f.queue(1);
    f.start();
    let trouble = "CREATE TRIGGER trouble BEFORE UPDATE ON channel_agents
                   BEGIN SELECT RAISE(ABORT, 'trouble'); END";
    f.store.connection().execute(trouble, []).unwrap();
    assert!(f.store.choose_agent(&line(), f.b, true).is_err());
    assert!(f.store.is_running(run).unwrap());
    assert_eq!(f.store.channel_agent(&line()).unwrap().unwrap().id, f.a);
}

#[test]
fn names_are_unique_and_the_agent_in_use_stays() {
    let f = Fixture::new();
    let dir = Path::new("/other");
    let taken = f.store.add_agent("A", "codex", dir, false).unwrap();
    assert_eq!(taken, Saved::NameTaken);
    assert_eq!(
        f.store.change_agent(f.b, "a", dir).unwrap(),
        Saved::NameTaken
    );
    // Also just another way to write its own name.
    let renamed = f.store.change_agent(f.b, "B", dir).unwrap();
    assert_eq!(renamed, Saved::Done(f.b));
    assert_eq!(f.store.agent(f.b).unwrap().unwrap().working_dir, dir);

    let run = f.queue(1);
    f.start();
    f.store
        .finish_run(run, RunEnd::Succeeded, "result")
        .unwrap();
    assert_eq!(f.store.remove_agent(f.a).unwrap(), Removal::InUse);
    assert_eq!(f.choose(f.b, false), Choice::Changed(0));
    assert_eq!(f.store.remove_agent(f.a).unwrap(), Removal::Removed);
    assert_eq!(f.store.remove_agent(f.a).unwrap(), Removal::Gone);
    assert_eq!(f.store.change_agent(f.a, "x", dir).unwrap(), Saved::Gone);
    let history = f.store.recent_runs(None, 10).unwrap();
    assert_eq!(history[0].agent.as_deref(), Some("a"));
    assert!(history[0].agent_removed);
    // A later agent never gets the old id.
    let next = f.store.add_agent("c", "claude", dir, false).unwrap();
    assert!(matches!(next, Saved::Done(id) if id > f.b));
}

fn scope(folders: &[(&str, bool)]) -> Scope {
    let folder = |(path, writable): &(&str, bool)| SharedFolder {
        path: path.into(),
        writable: *writable,
    };
    Scope {
        sandbox: true,
        folders: folders.iter().map(folder).collect(),
    }
}

#[test]
fn an_upgrade_leaves_the_agents_without_a_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_with(dir.path(), &migrate::MIGRATIONS[..4]).unwrap();
    let agent = "INSERT INTO agents (name, kind, working_dir, created_at, yolo)
                 VALUES ('a', 'claude', '/work', 1, 1);
                 INSERT INTO channel_agents VALUES ('line', 1, 3);";
    store.connection().execute_batch(agent).unwrap();
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    let agent = store.channel_agent(&line()).unwrap().unwrap();
    assert_eq!((agent.name.as_str(), agent.yolo), ("a", true));
    assert_eq!(agent.scope, Scope::default());
    // What was not told yet still means the same.
    let told = "SELECT stopped_runs || ',' || narrowed FROM channel_agents";
    assert_eq!(texts(&store, told), ["3,0"]);
}

#[test]
fn a_failed_upgrade_to_the_sandbox_leaves_the_agents() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_with(dir.path(), &migrate::MIGRATIONS[..4]).unwrap();
    // Is in the way after the first column was added.
    let data = "INSERT INTO agents (name, kind, working_dir, created_at)
                VALUES ('a', 'claude', '/work', 1);
                CREATE TABLE agent_folders (x TEXT) STRICT;";
    store.connection().execute_batch(data).unwrap();
    drop(store);
    assert!(Store::open(dir.path()).is_err());
    let store = Store::open_with(dir.path(), &migrate::MIGRATIONS[..4]).unwrap();
    assert_eq!(texts(&store, "SELECT name FROM agents"), ["a"]);
    let added = "SELECT name FROM pragma_table_info('agents') WHERE name = 'sandbox'";
    assert!(texts(&store, added).is_empty());
    assert_eq!(migrate::backups(dir.path()).unwrap().len(), 1);
}

#[test]
fn only_less_than_before_is_narrower() {
    let off = Scope::default();
    let shut_off = |folders| Scope {
        sandbox: false,
        ..scope(folders)
    };
    let (read, write) = (&[("/a", false)], &[("/a", true)]);
    for (before, after, narrower) in [
        (off.clone(), scope(&[]), true),
        // Folders do nothing without the sandbox.
        (shut_off(write), scope(write), true),
        (shut_off(write), off.clone(), false),
        (scope(write), off, false),
        (scope(&[]), scope(read), false),
        (scope(read), scope(write), false),
        (scope(write), scope(read), true),
        (scope(read), scope(&[]), true),
        (scope(read), scope(&[("/b", true)]), true),
        (scope(read), scope(&[("/a", false), ("/b", true)]), false),
    ] {
        let found = after.is_narrower_than(&before);
        assert_eq!(found, narrower, "{before:?} to {after:?}");
    }
}

#[test]
fn folders_belong_to_one_agent_and_go_with_it() {
    let f = Fixture::new();
    let set = |id, scope: &Scope| f.store.set_scope(id, scope, false).unwrap();
    let both = scope(&[("/b 'x' 中", true), ("/a", false)]);
    assert_eq!(set(f.b, &both), Choice::Changed(0));
    let sorted = scope(&[("/a", false), ("/b 'x' 中", true)]);
    let found = |id| f.store.agent(id).unwrap().unwrap().scope;
    assert_eq!(found(f.b), sorted);
    assert_eq!(found(f.a), Scope::default());
    let all = f.store.agents().unwrap();
    assert_eq!(all[1].scope, sorted);
    // Another order is no change.
    assert_eq!(set(f.b, &both), Choice::Same);
    assert_eq!(set(99, &both), Choice::Gone);
    // Other changes keep it.
    f.store.change_agent(f.b, "c", Path::new("/new")).unwrap();
    assert_eq!(found(f.b), sorted);
    // The same path twice is a mistake, and nothing of it is saved.
    let twice = scope(&[("/x", false), ("/x", true)]);
    assert!(f.store.set_scope(f.b, &twice, true).is_err());
    assert_eq!(found(f.b), sorted);

    assert_eq!(f.store.remove_agent(f.b).unwrap(), Removal::Removed);
    assert!(texts(&f.store, "SELECT path FROM agent_folders").is_empty());
}

#[test]
fn less_to_see_stops_the_work_in_every_channel() {
    let f = Fixture::new();
    let other = ChannelId::new("other");
    link(&f.store, "other");
    f.store.choose_agent(&other, f.a, true).unwrap();
    link(&f.store, "third");
    // So that what is left to tell is only about the sandbox.
    let told = "UPDATE channel_agents SET stopped_runs = NULL";
    f.store.connection().execute(told, []).unwrap();
    f.store
        .connection()
        .execute_batch(
            "INSERT INTO sessions VALUES ('line', 'me', 's1', '/work', 1);
             INSERT INTO sessions VALUES ('other', 'me', 's2', '/work', 1);
             INSERT INTO sessions VALUES ('third', 'me', 's3', '/work', 1);",
        )
        .unwrap();
    let running = f.queue(1);
    f.start();
    f.queue(2);
    let sessions = || texts(&f.store, "SELECT session_id FROM sessions ORDER BY 1");

    let narrow = scope(&[("/shared", true)]);
    let set = |scope: &Scope, consent| f.store.set_scope(f.a, scope, consent).unwrap();
    assert_eq!(set(&narrow, false), Choice::WouldStop(2));
    assert!(f.store.is_running(running).unwrap());
    assert_eq!(sessions(), ["s1", "s2", "s3"]);
    assert!(!f.store.agent(f.a).unwrap().unwrap().scope.sandbox);

    assert_eq!(set(&narrow, true), Choice::Changed(2));
    assert!(!f.store.is_running(running).unwrap());
    // The third is answered by another agent.
    assert_eq!(sessions(), ["s3"]);
    assert!(f.store.start_next_run(&line()).unwrap().is_none());

    let next = f.queue(3);
    let run = f.start();
    assert_eq!((run.took_over, run.narrowed), (None, Some(2)));
    assert_eq!(run.agent.unwrap().scope, narrow);
    // More to see leaves the run and the conversation alone.
    let session = SavedSession {
        id: SessionId::new("new"),
        working_dir: "/work".into(),
    };
    f.store.set_run_session(next, &session, &[]).unwrap();
    let wide = scope(&[("/more", false), ("/shared", true)]);
    assert_eq!(set(&wide, false), Choice::Changed(0));
    assert!(f.store.is_running(next).unwrap());
    f.store.finish_run(next, RunEnd::Succeeded, "told").unwrap();
    f.queue(4);
    let run = f.start();
    assert_eq!((run.took_over, run.narrowed), (None, None));
    assert_eq!(run.session, Some(session));
}

#[test]
fn another_agent_is_the_news_even_if_it_also_sees_less() {
    let f = Fixture::new();
    let told = |f: &Fixture, event| {
        let run = f.queue(event);
        let started = f.start();
        f.store.finish_run(run, RunEnd::Succeeded, "told").unwrap();
        (started.took_over, started.narrowed)
    };
    told(&f, 1);
    f.choose(f.b, true);
    f.store.set_scope(f.b, &scope(&[]), true).unwrap();
    assert_eq!(told(&f, 2), (Some(0), None));

    f.queue(3);
    f.store
        .set_scope(f.b, &scope(&[("/a", true)]), true)
        .unwrap();
    f.store.set_scope(f.b, &scope(&[]), true).unwrap();
    f.choose(f.a, true);
    assert_eq!(told(&f, 4), (Some(1), None));
}

#[test]
fn a_scope_that_fails_halfway_changes_nothing() {
    let f = Fixture::new();
    let run = f.queue(1);
    f.start();
    let trouble = "CREATE TRIGGER trouble BEFORE INSERT ON agent_folders
                   BEGIN SELECT RAISE(ABORT, 'trouble'); END";
    f.store.connection().execute(trouble, []).unwrap();
    let narrow = scope(&[("/a", false)]);
    assert!(f.store.set_scope(f.a, &narrow, true).is_err());
    assert!(f.store.is_running(run).unwrap());
    let agent = f.store.agent(f.a).unwrap().unwrap();
    assert_eq!(agent.scope, Scope::default());
}
