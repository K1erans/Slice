//! Requests this run added to the Slice server: Ask AI conversations on the host, connector
//! commands, coding-tool session ids and commits.
use super::*;

/// A fake Claude Code that talks: it records its pid, answers "answer <n>" to the n-th prompt
/// after one read, starts a sleeper and answers nothing for a prompt with "Hang" in it, and
/// acknowledges an interrupt.
const FAKE_TALKER: &str = r#"#!/bin/sh
echo $$ >> "$HOME/pids"
echo '{"type":"system","subtype":"init"}'
n=0
while IFS= read -r line; do
  case "$line" in
    *'"control_request"'*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"slice-interrupt"}}' ;;
    *Hang*) sleep 60 & ;;
    *)
      n=$((n+1))
      echo "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"name\":\"Read\",\"input\":{\"file_path\":\"$PWD/README\"}}]}}"
      echo "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"answer $n\"}"
      ;;
  esac
done
"#;

/// The real `slice-server` on a fake host whose harness fixture holds [`FAKE_TALKER`].
struct Talker {
    fixture: tempfile::TempDir,
    ssh: FakeSsh,
    client: Arc<Client>,
    repo: Repo,
}

impl Talker {
    /// `detached`: as under sshd, the server outlives a killed ssh until its input closes.
    fn new(name: &str, detached: bool) -> Talker {
        let fixture = tempfile::tempdir().unwrap();
        let claude = fixture.path().join("claude");
        fs::write(&claude, FAKE_TALKER).unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
        let login = format!(
            "SLICE_HARNESS_FIXTURE='{}'; export SLICE_HARNESS_FIXTURE; ",
            fixture.path().display()
        );
        let ssh = if detached {
            FakeSsh::detached(&login)
        } else {
            FakeSsh::login(&login)
        };
        let client = Arc::new(Client::new(
            host(name),
            ssh.transport(servers(server_binary())),
        ));
        client.connect().unwrap();
        Talker {
            fixture,
            ssh,
            client,
            repo: repo(),
        }
    }

    fn start(&self, cwd: &Path) -> crate::local::Conversation {
        let tools = slice_core::harness::Tools::fixture(Path::new("/nonexistent"));
        api(&self.client)
            .start_job(&tools, job_request(cwd))
            .unwrap()
    }

    /// The fake harness processes started so far, once there are `count`.
    fn pids(&self, count: usize) -> Vec<String> {
        let file = self.fixture.path().join("pids");
        let start = std::time::Instant::now();
        loop {
            let pids = fs::read_to_string(&file).unwrap_or_default();
            if pids.lines().count() >= count {
                return pids.lines().map(str::to_owned).collect();
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "no harness started"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Whether any process in group `pid` is still alive.
fn group_alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", "--", &format!("-{pid}")])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn group_dies(pid: &str) {
    let start = std::time::Instant::now();
    while group_alive(pid) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the fake harness {pid} still runs"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One turn's progress lines and answer.
fn answer(c: &crate::local::Conversation) -> (Vec<String>, String) {
    use slice_core::job::JobEvent;
    let mut seen = Vec::new();
    let start = std::time::Instant::now();
    loop {
        match c.next(Duration::from_millis(100)) {
            Some(JobEvent::Progress(line)) => seen.push(line),
            Some(JobEvent::Result(output)) => return (seen, output.text),
            None if start.elapsed() < Duration::from_secs(20) => {}
            other => panic!("{other:?} after {seen:?}"),
        }
    }
}

/// The events up to and including `Finished`.
fn until_finished(c: &crate::local::Conversation) -> Vec<slice_core::job::JobEvent> {
    use slice_core::job::JobEvent;
    let mut events = Vec::new();
    let start = std::time::Instant::now();
    loop {
        match c.next(Duration::from_millis(100)) {
            Some(JobEvent::Finished) => return events,
            Some(event) => events.push(event),
            None => assert!(start.elapsed() < Duration::from_secs(20), "{events:?}"),
        }
    }
}

#[test]
fn a_conversation_on_the_host_takes_two_turns_in_one_session() {
    use slice_core::job::JobEvent;
    let t = Talker::new("fake-talk", false);
    let c = t.start(&t.repo.root);
    assert_eq!(
        answer(&c),
        (vec!["Read: README".to_owned()], "answer 1".to_owned())
    );
    c.send("And the tests?").unwrap();
    assert_eq!(answer(&c).1, "answer 2");
    // One harness process heard both turns.
    let pid = t.pids(1);
    assert_eq!(pid.len(), 1);
    c.close();
    assert_eq!(until_finished(&c), []);
    assert!(
        !group_alive(&pid[0]),
        "the host answers once the tool is gone"
    );
    assert_eq!(c.next(Duration::ZERO), Some(JobEvent::Finished));
    assert_eq!(c.send("More?").unwrap_err(), "This session has ended.");
    assert_eq!(t.pids(1).len(), 1);

    // A folder that isn't a checkout's root is refused there, and nothing runs.
    let c = t.start(&t.repo.root.join(".git"));
    let events = until_finished(&c);
    assert!(
        matches!(&events[..], [JobEvent::Error(e)] if e.message == "The folder isn't the root of a Git checkout."),
        "{events:?}"
    );
    assert_eq!(t.pids(1).len(), 1);
    assert!(t.client.connection().is_some());
}

#[test]
fn cancel_or_drop_ends_a_conversation_on_the_host_and_its_harness() {
    use slice_core::job::JobEvent;
    let t = Talker::new("fake-talk-cancel", false);
    let c = t.start(&t.repo.root);
    answer(&c);
    c.send("Hang on this one").unwrap();
    // A turn while one runs is refused, as on this computer.
    assert_eq!(
        c.send("Too soon").unwrap_err(),
        "Wait for the answer before sending another message."
    );
    let pid = t.pids(1);
    c.cancel();
    // Only `Finished` after a cancel, at once.
    assert_eq!(c.next(Duration::ZERO), Some(JobEvent::Finished));
    assert_eq!(c.send("More?").unwrap_err(), "This session has ended.");
    group_dies(&pid[0]);

    let c = t.start(&t.repo.root);
    answer(&c);
    let pid = t.pids(2);
    drop(c);
    group_dies(&pid[1]);
    assert!(t.client.connection().is_some());
}

#[test]
fn losing_the_connection_ends_a_conversation_and_its_harness_on_the_host() {
    use slice_core::job::JobEvent;
    let t = Talker::new("fake-talk-lost", true);
    let c = t.start(&t.repo.root);
    answer(&c);
    c.send("Hang on this one").unwrap();
    let pid = t.pids(1);
    // ssh dies and the client lets the connection go; the server sees its input end.
    let connection = t.client.connection().unwrap();
    connection.garbled();
    *lock(&t.client.live) = None;
    drop(connection);
    let events = until_finished(&c);
    assert!(
        matches!(&events[..], [JobEvent::Error(e)] if e.message == "Lost connection to fake-talk-lost."),
        "{events:?}"
    );
    group_dies(&pid[0]);
    assert_eq!(c.send("More?").unwrap_err(), "This session has ended.");
    drop(c);
    let _ = &t.ssh;
}

#[test]
fn commands_sessions_and_commits_run_on_the_host() {
    use slice_core::exec::CommandRun;
    let t = Talker::new("fake-host-reads", false);
    let backend = api(&t.client);
    let root = &t.repo.root;

    // The user's own command, an argument list with its input, in the checkout.
    let run = |argv: &[&str], stdin: Option<&str>| CommandRun {
        cwd: root.clone(),
        argv: argv.iter().map(|s| s.to_string()).collect(),
        stdin: stdin.map(str::to_owned),
        limit_secs: 60,
    };
    let output = backend
        .run_command(
            &run(
                &[
                    "/bin/sh",
                    "-c",
                    "pwd -P; cat; printf '%s|' \"$@\" >&2",
                    "sh",
                    "a b",
                    HOSTILE,
                ],
                Some("the prompt"),
            ),
            &AtomicBool::new(false),
        )
        .unwrap();
    let real = fs::canonicalize(root).unwrap();
    assert_eq!(output.stdout, format!("{}\nthe prompt", real.display()));
    assert_eq!(output.stderr, format!("a b|{HOSTILE}|"));
    assert_eq!(output.code, Some(0));
    no_pwned(&[root]);
    let mut elsewhere = run(&["/bin/true"], None);
    elsewhere.cwd = root.join(".git");
    assert_eq!(
        backend
            .run_command(&elsewhere, &AtomicBool::new(false))
            .unwrap_err(),
        "The folder isn't the root of a Git checkout."
    );

    // Cancelling stops it and its group on the host.
    let pid = t.fixture.path().join("command.pid");
    let script = format!(
        "echo $$ > '{0}.tmp'; mv '{0}.tmp' '{0}'; sleep 60",
        pid.display()
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let (stop, waiting) = (cancel.clone(), pid.clone());
    let watcher = std::thread::spawn(move || {
        while !waiting.exists() {
            std::thread::sleep(Duration::from_millis(20));
        }
        stop.store(true, Ordering::Relaxed);
    });
    let started = std::time::Instant::now();
    let e = backend
        .run_command(&run(&["/bin/sh", "-c", &script], None), &cancel)
        .unwrap_err();
    watcher.join().unwrap();
    assert_eq!(e, "The connector was cancelled.");
    assert!(started.elapsed() < Duration::from_secs(10));
    group_dies(fs::read_to_string(&pid).unwrap().trim());

    // The newest Claude Code session in this checkout, from the host's own home.
    let slug: String = root
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let projects = t.ssh.home().join(".claude/projects").join(slug);
    fs::create_dir_all(&projects).unwrap();
    let record = serde_json::json!({"type": "system", "cwd": root, "gitBranch": "main"});
    fs::write(
        projects.join("0199aaaa-1111-2222-3333-444455556666.jsonl"),
        format!("{record}\n"),
    )
    .unwrap();
    let claude = slice_core::harness::Harness::Claude;
    assert_eq!(
        backend.session(root, "main", claude).unwrap().as_deref(),
        Some("0199aaaa-1111-2222-3333-444455556666")
    );
    assert_eq!(
        backend
            .session(root, "main", slice_core::harness::Harness::Codex)
            .unwrap(),
        None
    );
    assert!(backend.session(&root.join("gone"), "main", claude).is_err());

    // Commits since a base, newest first.
    for name in ["a", "b"] {
        fs::write(root.join(name), name).unwrap();
        t.repo.git(&["add", name]);
        t.repo.git(&["commit", "-m", &format!("add {name}")]);
    }
    let commits = backend.commits(root, "HEAD~2").unwrap();
    let summaries: Vec<_> = commits.iter().map(|c| c.summary.as_str()).collect();
    assert_eq!(summaries, ["add b", "add a"]);
    assert_eq!(
        backend.commits(root, "--output=PWNED").unwrap_err(),
        "The comparison base is not valid."
    );
    no_pwned(&[root]);
    assert!(t.client.connection().is_some());
}

#[test]
fn this_computer_answers_sessions_and_commits_in_process() {
    let repo = repo();
    let backend = Backend::Local;
    let commits = backend.commits(&repo.root, "HEAD").unwrap();
    assert!(commits.is_empty());
    assert_eq!(
        backend.commits(&repo.root, "-p").unwrap_err(),
        "The comparison base is not valid."
    );
    assert!(
        backend
            .session(
                &repo.root.join("gone"),
                "main",
                slice_core::harness::Harness::Claude
            )
            .is_err()
    );
}

#[test]
fn replies_to_the_new_requests_beyond_their_limits_end_the_connection() {
    use slice_core::exec::{CommandOutput, CommandRun, OUTPUT_CAP};
    let session = || Request::Session {
        root: "/srv/repo".into(),
        branch: "main".into(),
        harness: slice_core::harness::Harness::Claude,
    };
    for (name, id) in [
        ("fake-session-option", "-rf"),
        ("fake-session-space", "a b"),
        ("fake-session-empty", ""),
        ("fake-session-bidi", "a\u{202e}b"),
    ] {
        reply_ends_the_connection(name, session(), Response::Session(Ok(Some(id.into()))));
    }
    let (_repo, snapshot) = real_snapshot();
    // As `read::commits` gives one: without files or counts.
    let mut commit = snapshot.commits[0].clone();
    commit.files.clear();
    commit.stats = None;
    let commits = || Request::Commits {
        root: "/srv/repo".into(),
        base: "main".into(),
    };
    let mut short = commit.clone();
    short.sha = "abc".into();
    let mut with_files = commit.clone();
    with_files.files = snapshot.commits[0].files.clone();
    assert!(!with_files.files.is_empty());
    for (name, list) in [
        ("fake-commits-sha", vec![short]),
        ("fake-commits-files", vec![with_files]),
        ("fake-commits-many", vec![commit.clone(); 101]),
    ] {
        reply_ends_the_connection(name, commits(), Response::Commits(Ok(list)));
    }
    let output = |stdout: String| CommandOutput {
        code: Some(0),
        stdout,
        stderr: String::new(),
    };
    let command = || Request::RunCommand {
        run: CommandRun {
            cwd: "/srv/repo".into(),
            argv: vec!["true".into()],
            stdin: None,
            limit_secs: 5,
        },
    };
    reply_ends_the_connection(
        "fake-command-long",
        command(),
        Response::RunCommand(Ok(output("é".repeat(OUTPUT_CAP + 1)))),
    );
    let repos = |path: &str, branch: &str, n: usize| {
        let found = slice_core::find::Found {
            path: path.into(),
            branch: branch.into(),
        };
        Response::Repositories(Ok(slice_core::find::Listing {
            repos: vec![found; n],
            partial: false,
        }))
    };
    for (name, reply) in [
        ("fake-repos-relative", repos("code/app", "main", 1)),
        ("fake-repos-lines", repos("/srv/a\nb", "main", 1)),
        ("fake-repos-branch", repos("/srv/app", &"b".repeat(256), 1)),
        ("fake-repos-many", repos("/srv/app", "main", slice_core::find::MOST + 1)),
    ] {
        reply_ends_the_connection(name, Request::Repositories, reply);
    }
    // Answers to another request.
    reply_ends_the_connection(
        "fake-turn-closed",
        Request::Turn {
            id: 1,
            prompt: "Hi".into(),
        },
        Response::Closed,
    );
    reply_ends_the_connection(
        "fake-job-answer",
        Request::Job {
            request: job_request(Path::new("/srv/repo")),
        },
        Response::Answer(slice_core::job::JobOutput {
            structured: None,
            text: "x".into(),
            usage: None,
        }),
    );

    // At the limits, they pass.
    let ok = |name: &str, request: Request, reply: Response| {
        let dir = tempfile::tempdir().unwrap();
        let ssh = FakeSsh::new();
        let client = Arc::new(Client::new(
            host(name),
            ssh.transport(replying(dir.path(), &reply)),
        ));
        client.connect().unwrap();
        client.request(request).unwrap()
    };
    let id = "0199aaaa-1111-2222-3333-444455556666";
    assert!(matches!(
        ok("fake-session-good", session(), Response::Session(Ok(Some(id.into())))),
        Response::Session(Ok(Some(got))) if got == id
    ));
    assert!(matches!(
        ok(
            "fake-repos-full",
            Request::Repositories,
            repos("/srv/app", "", slice_core::find::MOST)
        ),
        Response::Repositories(Ok(l)) if l.repos.len() == slice_core::find::MOST
    ));
    assert!(matches!(
        ok("fake-commits-full", commits(), Response::Commits(Ok(vec![commit; 100]))),
        Response::Commits(Ok(list)) if list.len() == 100
    ));
    assert!(matches!(
        ok(
            "fake-command-full",
            command(),
            Response::RunCommand(Ok(output("é".repeat(OUTPUT_CAP))))
        ),
        Response::RunCommand(Ok(_))
    ));
}

#[test]
fn a_conversation_reply_that_makes_no_sense_ends_the_connection() {
    use slice_core::job::{JobErrorKind, JobEvent};
    let start = |client: &Arc<Client>| {
        let tools = slice_core::harness::Tools::fixture(Path::new("/nonexistent"));
        api(client)
            .start_job(&tools, job_request(Path::new("/srv/repo")))
            .unwrap()
    };
    for (name, reply) in [
        ("fake-talk-bidi", "{'JobProgress': 'Read: \\u202egnp.exe'}"),
        ("fake-talk-prompt", "{'Prompt': {'Code': 'ABCD-1234'}}"),
        (
            "fake-talk-job",
            "{'Job': {'Ok': {'structured': None, 'text': 'x'}}}",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (_ssh, client) = signing(dir.path(), name, &format!("    send(id, {reply})"));
        let c = start(&client);
        let events = until_finished(&c);
        assert!(
            matches!(&events[..], [JobEvent::Error(e)] if e.message == format!("Lost connection to {name}.")),
            "{name}: {events:?}"
        );
        assert!(client.connection().is_none(), "{name}");
    }
    // The host's own error ends the session, bounded, and keeps the connection.
    let dir = tempfile::tempdir().unwrap();
    let (_ssh, client) = signing(
        dir.path(),
        "fake-talk-error",
        "    send(id, {'Answer': {'structured': None, 'text': 'one'}})\n    send(id, {'Conversation': {'Err': {'kind': 'Limited', 'message': 'Busy. ' + 'x' * 2000}}})",
    );
    let c = start(&client);
    let events = until_finished(&c);
    let [JobEvent::Result(first), JobEvent::Error(e)] = &events[..] else {
        panic!("{events:?}")
    };
    assert_eq!(first.text, "one");
    assert_eq!(e.kind, JobErrorKind::Limited);
    assert_eq!(e.message.chars().count(), 1001);
    assert_eq!(c.send("More?").unwrap_err(), "This session has ended.");
    assert!(client.connection().is_some());
}

#[test]
fn a_mac_with_the_previous_protocol_gets_this_version_uploaded() {
    let repo = repo();
    let ssh = mac();
    slice_app(&ssh.home(), &fake_server_text(VERSION - 1, "    pass"));
    let client = Arc::new(Client::new(
        host("fake-mac-v4"),
        ssh.transport(bundled_for_mac()),
    ));
    client.connect().unwrap();
    let bundled = BuildId::of(&fs::read(server_binary()).unwrap());
    assert!(ssh.commands().contains(&command(Script::Install(&bundled))));
    assert_eq!(api(&client).snapshot(&repo.root).unwrap().changes.len(), 0);
}

/// Opt-in: `SLICE_SSH_E2E=1 cargo test --locked remote::tests::host_requests::conversation_over_real_ssh -- --test-threads=1`.
/// Two turns in one session on a user-mode sshd's host, then a close that leaves no harness.
#[test]
fn conversation_over_real_ssh() {
    if std::env::var_os("SLICE_SSH_E2E").is_none_or(|v| v != "1") {
        eprintln!("skipped: set SLICE_SSH_E2E=1 to run the ssh end-to-end test");
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let claude = fixture.path().join("claude");
    fs::write(&claude, FAKE_TALKER).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let sshd = Sshd::start_with(&format!(
        "SetEnv SLICE_HARNESS_FIXTURE={}\n",
        fixture.path().display()
    ));
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let dir = installed(&home, &build());
    let created: Vec<PathBuf> = dir
        .ancestors()
        .take(3)
        .filter(|d| !d.exists())
        .map(PathBuf::from)
        .collect();
    let client = Client::register(&host(Sshd::HOST), sshd.transport(servers(server_binary())));
    let repo = repo();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.connect().unwrap();
        let tools = slice_core::harness::Tools::fixture(Path::new("/nonexistent"));
        let c = api(&client)
            .start_job(&tools, job_request(&repo.root))
            .unwrap();
        assert_eq!(answer(&c).1, "answer 1");
        c.send("And the tests?").unwrap();
        assert_eq!(answer(&c).1, "answer 2");
        let pids = fs::read_to_string(fixture.path().join("pids")).unwrap();
        assert_eq!(pids.lines().count(), 1);
        c.close();
        assert_eq!(until_finished(&c), []);
        group_dies(pids.trim());
    }));
    kill_servers(&dir);
    if let Some(top) = created.last() {
        let _ = fs::remove_dir_all(top);
    }
    drop(sshd);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
