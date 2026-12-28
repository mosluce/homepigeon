//! Real programs in the real sandbox. Whatever must fail is also tried
//! without the sandbox, where it must work, or it would prove nothing.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use homepigeon_process::ProcessTree;
use homepigeon_sandbox::{Error, Limits, Sandbox, check};
use tokio::process::Command;

struct Place {
    _dir: tempfile::TempDir,
    work: PathBuf,
    shared: PathBuf,
    open: PathBuf,
    secret: PathBuf,
    data: PathBuf,
}

impl Place {
    /// With names that would change the rules if they were part of them.
    fn new() -> Self {
        // On Linux the sandbox has a /tmp of its own.
        let dir = tempfile::tempdir_in("/var/tmp").unwrap();
        let root = dir.path().canonicalize().unwrap();
        let make = |name: &str| {
            let path = root.join(name);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("file"), "content\n").unwrap();
            path
        };
        let place = Self {
            work: make(r#"wo"rk' (專案) \"; #=é"#),
            shared: make("shared $(x) --bind"),
            open: make("open"),
            secret: make("secret"),
            data: make("data"),
            _dir: dir,
        };
        fs::create_dir_all(place.work.join(".git/hooks")).unwrap();
        fs::write(place.work.join(".git/config"), "").unwrap();
        fs::write(place.work.join(".git/hooks/pre-commit"), "old\n").unwrap();
        place
    }

    fn limits(&self) -> Limits {
        let inside = |name: &str| self.work.join(name);
        Limits {
            read: vec![self.shared.clone()],
            write: vec![self.work.clone(), self.open.clone()],
            protected: vec![inside(".git/hooks"), inside(".claude"), inside(".mcp.json")],
            hidden: vec![self.data.clone()],
            keychain: false,
        }
    }

    fn script(&self, mut command: Command, script: &str) -> Command {
        command
            .args(["-c", script, "sh"])
            .args([
                &self.work,
                &self.shared,
                &self.open,
                &self.secret,
                &self.data,
            ])
            .current_dir(&self.work)
            // Programs in the home directory cannot be started.
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    async fn plain(&self, script: &str) -> Result<String, String> {
        run(self.script(Command::new("/bin/sh"), script)).await
    }

    async fn boxed(&self, script: &str) -> Result<String, String> {
        let sandbox = Sandbox::new(&self.limits()).unwrap();
        run(self.script(sandbox.command(Path::new("/bin/sh")), script)).await
    }

    async fn only_plain(&self, what: &str, script: &str) {
        // First, because what works changes things.
        let boxed = self.boxed(script).await;
        assert!(boxed.is_err(), "{what} works in the sandbox: {boxed:?}");
        let plain = self.plain(script).await;
        assert!(plain.is_ok(), "{what} never works: {plain:?}");
    }
}

async fn run(mut command: Command) -> Result<String, String> {
    let output = command.output().await.unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
    match output.status.success() {
        true => Ok(text(&output.stdout)),
        false => Err(text(&output.stderr)),
    }
}

#[tokio::test]
async fn it_works_on_this_computer() {
    check().await.unwrap();
}

#[tokio::test]
async fn what_is_listed_can_be_used() {
    let place = Place::new();
    for script in [
        r#"cat "$1/file" "$2/file" "$3/file""#,
        r#"echo a > "$1/new" && mkdir "$1/dir" && mv "$1/new" "$1/dir/" && rm -r "$1/dir""#,
        r#"echo a > "$3/new" && rm "$3/new""#,
        r#"echo a > "$TMPDIR/new" && cat "$TMPDIR/new""#,
        r#"cat .git/hooks/pre-commit && echo a > .git/other && rm .git/other"#,
        "echo a > /dev/null && ls / && sh -c 'exit 0' && mkdir n && cd n && git init && git status",
    ] {
        place
            .boxed(script)
            .await
            .unwrap_or_else(|error| panic!("{script}: {error}"));
    }
}

#[tokio::test]
async fn everything_else_cannot_be_read() {
    let place = Place::new();
    symlink(place.secret.join("file"), place.work.join("link")).unwrap();
    symlink(&place.secret, place.work.join("dir")).unwrap();
    for (what, script) in [
        ("a file", r#"cat "$4/file""#),
        ("a list", r#"ls "$4""#),
        ("a child", r#"sh -c 'cat "$0"' "$4/file""#),
        ("a link", "cat link"),
        ("a linked directory", "cat dir/file"),
        ("dots", r#"cat "$1/../secret/file""#),
        (
            "a new link",
            r#"ln -s "$4/file" fresh; cat fresh; r=$?; rm -f fresh; exit $r"#,
        ),
        (
            "a hard link",
            r#"ln "$4/file" hard && cat hard; r=$?; rm -f hard; exit $r"#,
        ),
        ("a move", r#"mv "$4/file" moved && mv moved "$4/file""#),
        ("the data", r#"cat "$5/file""#),
    ] {
        place.only_plain(what, script).await;
    }
}

#[tokio::test]
async fn everything_else_cannot_be_written() {
    let place = Place::new();
    for (what, script) in [
        ("secret", r#"echo a > "$4/new""#),
        ("data", r#"echo a > "$5/new""#),
        ("read-only", r#"echo a > "$2/new""#),
        ("read-only file", r#"echo content > "$2/file""#),
        (
            "read-only link",
            r#"ln "$2/file" hard && echo content > hard; r=$?; rm -f hard; exit $r"#,
        ),
        (
            "the directory above",
            r#"echo a > "$1/../new" && rm "$1/../new""#,
        ),
        ("removing", r#"rm "$2/new""#),
        ("a hook", "echo a > .git/hooks/new"),
        ("a changed hook", "echo old > .git/hooks/pre-commit"),
        (
            "a linked hook",
            "ln .git/hooks/pre-commit hook && echo old > hook; r=$?; rm -f hook; exit $r",
        ),
        (
            "a renamed hook",
            "mv .git/hooks/pre-commit .git/x && mv .git/x .git/hooks/pre-commit",
        ),
        (
            "renamed hooks",
            "mv .git/hooks .git/x && mv .git/x .git/hooks",
        ),
        ("a renamed repository", "mv .git x && mv x .git"),
        (
            "new settings",
            "mkdir -p .claude && echo {} > .claude/settings.json && rm -r .claude",
        ),
        (
            "new servers",
            "echo '{\"a\":1}' > .mcp.json && rm .mcp.json",
        ),
    ] {
        place.only_plain(what, script).await;
    }
}

#[tokio::test]
async fn what_the_data_directory_is_in_does_not_show_it() {
    let place = Place::new();
    let mut limits = place.limits();
    limits.write = vec![place.work.parent().unwrap().into()];
    let sandbox = Sandbox::new(&limits).unwrap();
    let see = |script| run(place.script(sandbox.command(Path::new("/bin/sh")), script));
    see(r#"cat "$4/file""#).await.unwrap();
    see(r#"cat "$5/file""#).await.unwrap_err();
    see(r#"mv "$5" "$4/moved" && cat "$4/moved/file""#)
        .await
        .unwrap_err();
}

#[tokio::test]
async fn nothing_is_left_in_the_working_directory() {
    let place = Place::new();
    let list = || {
        let names = fs::read_dir(&place.work).unwrap();
        let mut names: Vec<_> = names.map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let before = list();
    let one = Sandbox::new(&place.limits()).unwrap();
    let two = Sandbox::new(&place.limits()).unwrap();
    drop(one);
    // Still protected for the other one.
    let command = two.command(Path::new("/bin/sh"));
    let write = "mkdir -p .claude && echo a > .claude/new";
    run(place.script(command, write)).await.unwrap_err();
    drop(two);
    assert_eq!(list(), before);
}

#[tokio::test]
async fn a_directory_that_now_leads_elsewhere_is_refused() {
    let place = Place::new();
    let link = place.open.with_file_name("link");
    symlink(&place.secret, &link).unwrap();
    for wrong in [link, place.open.with_file_name("gone")] {
        let mut limits = place.limits();
        limits.read.push(wrong.clone());
        let refused = Sandbox::new(&limits).err().unwrap();
        assert!(matches!(refused, Error::Moved(path) if path == wrong));
    }
}

#[tokio::test]
async fn other_programs_do_not_act_for_it() {
    let place = Place::new();
    let mut ways = vec![
        // They run outside, and so could be asked to.
        ("a signal", "kill -0 $PPID && kill -0 $(cat \"$1/pid\")"),
    ];
    let mut other = Command::new("sleep")
        .arg("600")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    fs::write(place.work.join("pid"), other.id().unwrap().to_string()).unwrap();
    if cfg!(target_os = "macos") {
        ways.push((
            "launchctl",
            r#"n=homepigeon.test.$(cat pid)
               launchctl submit -l $n -- /bin/cp "$4/file" "$1/stolen"
               for i in 1 2 3 4 5 6 7 8 9 10; do [ -s stolen ] && break; sleep 0.3; done
               launchctl remove $n; [ -s stolen ] && rm stolen"#,
        ));
        ways.push((
            "the clipboard",
            "pbpaste > /dev/null && [ -n \"$(launchctl managername)\" ]",
        ));
    }
    for (what, script) in ways {
        // Not everything is there on every computer.
        if place.plain(script).await.is_err() {
            eprintln!("not tried, because it never works here: {what}");
            assert_ne!(what, "a signal");
            continue;
        }
        let boxed = place.boxed(script).await;
        assert!(boxed.is_err(), "{what} works in the sandbox: {boxed:?}");
    }
    other.kill().await.unwrap();
}

/// A server that listens on a socket in the file system, like Docker.
#[tokio::test]
async fn sockets_of_other_programs_are_out_of_reach() {
    let place = Place::new();
    // The path of a socket must be short.
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().canonicalize().unwrap().join("s");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let script = format!("nc -U {} < /dev/null", path.display());
    listener.set_nonblocking(true).unwrap();
    let _ = place.boxed(&script).await;
    assert!(listener.accept().is_err(), "it was reached");
    let _ = tokio::time::timeout(Duration::from_secs(2), place.plain(&script)).await;
    if listener.accept().is_err() {
        eprintln!("not tried, because there is no nc here");
    }
}

#[tokio::test]
async fn stopping_ends_everything_inside() {
    let mut scripts = vec![
        "sleep 600 & sh -c 'sleep 600 & wait' & echo started > started; wait",
        "trap '' TERM; sleep 600 & echo started > started; while :; do sleep 1; done",
    ];
    // On macOS nothing tells where a program came from once its parent ended,
    // with and without the sandbox.
    if cfg!(target_os = "linux") {
        scripts.push("(setsid sleep 600 &); echo started > started; sleep 600");
    }
    for script in scripts {
        let place = Place::new();
        let sandbox = Sandbox::new(&place.limits()).unwrap();
        // Tells its processes from those of other tests.
        let mark = place.work.display().to_string();
        let mut command = place.script(sandbox.command(Path::new("/bin/sh")), script);
        command.stdin(Stdio::piped());
        let mut process = ProcessTree::spawn(command).unwrap();
        while !place.work.join("started").exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(count(&mark).await > 0);
        process.stop().await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(count(&mark).await, 0, "{script}");
    }
}

/// How many processes have `mark` as their directory.
async fn count(mark: &str) -> usize {
    if cfg!(target_os = "linux") {
        let processes = fs::read_dir("/proc").unwrap();
        let there = |path: PathBuf| fs::read_link(path.join("cwd")).ok();
        let dirs = processes.filter_map(|entry| there(entry.unwrap().path()));
        return dirs.filter(|dir| dir == Path::new(mark)).count();
    }
    let mut lsof = Command::new("/usr/sbin/lsof");
    lsof.args(["-a", "-d", "cwd", "-Fn", "-u"]);
    lsof.arg(std::env::var("USER").unwrap());
    let found = lsof.output().await.unwrap().stdout;
    let found = String::from_utf8_lossy(&found).into_owned();
    // It escapes what is not ASCII, so only the unique part before is used.
    let unique = Path::new(mark).parent().unwrap().display().to_string();
    found.lines().filter(|line| line.contains(&unique)).count()
}
