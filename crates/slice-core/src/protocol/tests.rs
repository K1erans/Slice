use super::*;
use crate::fixture::Repo;
use crate::harness::tests::{CODEX_SHAPED, GITHUB_SHAPED, Scripts};
use crate::job::{JobError, JobErrorKind, JobRequest, Policy};
use std::fs;
use std::io::{PipeReader, PipeWriter};
use std::path::Path;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

mod wiki;

/// A `serve` running on pipes, with the client's ends.
struct Session {
    input: Option<PipeWriter>,
    output: PipeReader,
    server: JoinHandle<io::Result<()>>,
}

impl Session {
    fn start() -> Session {
        Session::with(Tools::system())
    }

    fn with(tools: Tools) -> Session {
        let (input_r, input) = io::pipe().unwrap();
        let (output, output_w) = io::pipe().unwrap();
        let server = std::thread::spawn(move || serve(input_r, output_w, "build-id", tools));
        Session {
            input: Some(input),
            output,
            server,
        }
    }

    fn hello() -> Session {
        Session::hello_with(Tools::system())
    }

    fn hello_with(tools: Tools) -> Session {
        let mut s = Session::with(tools);
        s.send(1, &Request::Hello { version: VERSION });
        assert!(matches!(s.next(), (1, Response::Hello { .. })));
        s
    }

    fn send(&mut self, id: u64, request: &Request) {
        let bytes = encode(id, request).unwrap();
        write_frame(self.input.as_mut().unwrap(), &bytes).unwrap();
    }

    fn raw(&mut self, bytes: &[u8]) {
        write_frame(self.input.as_mut().unwrap(), bytes).unwrap();
    }

    fn next(&mut self) -> (u64, Response) {
        let envelope = receive::<Response>(&mut self.output).unwrap().unwrap();
        (envelope.id, envelope.body)
    }

    fn call(&mut self, id: u64, request: &Request) -> Response {
        self.send(id, request);
        let (got, response) = self.next();
        assert_eq!(got, id);
        response
    }

    /// Closes the input and returns what `serve` returned.
    fn close(mut self) -> io::Result<()> {
        drop(self.input.take());
        self.server.join().unwrap()
    }
}

fn snapshot(s: &mut Session, id: u64, root: &Path) -> Snapshot {
    match s.call(
        id,
        &Request::Snapshot {
            path: root.to_owned(),
        },
    ) {
        Response::Snapshot(Ok(snapshot)) => snapshot,
        other => panic!("{other:?}"),
    }
}

fn hook(repo: &Repo, script: &str) {
    let path = repo.root.join(".git/hooks/pre-commit");
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn frames_round_trip() {
    let mut buf = Vec::new();
    write_frame(&mut buf, b"{}").unwrap();
    write_frame(&mut buf, b"").unwrap();
    assert_eq!(&buf[..4], &[0, 0, 0, 2]);
    let mut r = &buf[..];
    assert_eq!(read_frame(&mut r).unwrap().unwrap(), b"{}");
    assert_eq!(read_frame(&mut r).unwrap().unwrap(), b"");
    assert!(read_frame(&mut r).unwrap().is_none());

    let mut buf = Vec::new();
    let request = Request::Stats {
        root: "/srv/a b".into(),
        shas: vec!["ab".into()],
    };
    write_frame(&mut buf, &encode(7, &request).unwrap()).unwrap();
    let envelope = receive::<Request>(&mut &buf[..]).unwrap().unwrap();
    assert_eq!(envelope.id, 7);
    assert!(
        matches!(envelope.body, Request::Stats { root, shas } if root == Path::new("/srv/a b") && shas == ["ab"])
    );
}

#[test]
fn oversized_frames_are_refused_both_ways() {
    let big = vec![b' '; MAX_FRAME + 1];
    assert!(write_frame(&mut Vec::new(), &big).is_err());
    let err = encode(1, &"x".repeat(MAX_FRAME)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    let header = ((MAX_FRAME + 1) as u32).to_be_bytes();
    let err = read_frame(&mut &header[..]).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);

    let mut s = Session::hello();
    s.input.as_mut().unwrap().write_all(&header).unwrap();
    let start = Instant::now();
    wait_for("serve to close", || s.server.is_finished());
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(s.close().unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn an_answer_too_large_for_a_frame_goes_out_as_an_error() {
    let output = Arc::new(Mutex::new(Vec::new()));
    let huge = Response::Apply(Err("x".repeat(MAX_FRAME)));
    reply(&output, 9, &huge).unwrap();
    let bytes = output.lock().unwrap().clone();
    let envelope = receive::<Response>(&mut &bytes[..]).unwrap().unwrap();
    assert_eq!(envelope.id, 9);
    assert!(
        matches!(&envelope.body, Response::Error(e) if e == "The answer is larger than Slice can receive.")
    );
}

#[test]
fn an_answer_that_cant_be_encoded_goes_out_as_an_error() {
    use std::os::unix::ffi::OsStrExt;
    let output = Arc::new(Mutex::new(Vec::new()));
    let odd = PathBuf::from(std::ffi::OsStr::from_bytes(b"/srv/caf\xe9"));
    reply(&output, 4, &Response::Prepare(Ok(odd))).unwrap();
    let bytes = output.lock().unwrap().clone();
    let envelope = receive::<Response>(&mut &bytes[..]).unwrap().unwrap();
    assert_eq!(envelope.id, 4);
    assert!(
        matches!(&envelope.body, Response::Error(e) if e.starts_with("The Slice server couldn't send its answer.")),
        "{:?}",
        envelope.body
    );
}

#[test]
fn a_checkout_of_a_folder_whose_path_isnt_utf8_is_answered() {
    use std::os::unix::ffi::OsStrExt;
    let place = Repo::new();
    let odd = place.root.join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
    fs::create_dir(&odd).unwrap();
    crate::git(&odd, &["init", "-q", "-b", "main"]).unwrap();
    crate::git(&odd, &["remote", "add", "origin", "/srv/one.git"]).unwrap();
    let link = place.root.join("link");
    std::os::unix::fs::symlink(&odd, &link).unwrap();
    let mut s = Session::hello();
    let reply = s.call(2, &Request::Checkout { path: link });
    assert!(matches!(reply, Response::Checkout(Err(_))), "{reply:?}");
    s.close().unwrap();
}

#[test]
fn hello_reports_version_build_and_platform() {
    let mut s = Session::start();
    match s.call(4, &Request::Hello { version: VERSION }) {
        Response::Hello {
            version,
            build,
            os,
            arch,
        } => {
            assert_eq!(version, VERSION);
            assert_eq!(build, "build-id");
            assert_eq!(
                (os.as_str(), arch.as_str()),
                (std::env::consts::OS, std::env::consts::ARCH)
            );
        }
        other => panic!("{other:?}"),
    }
    s.close().unwrap();
}

#[test]
fn the_first_request_must_be_hello() {
    let mut s = Session::start();
    let response = s.call(1, &Request::Snapshot { path: "/".into() });
    assert!(matches!(response, Response::Error(_)));
    assert!(s.close().is_err());
}

#[test]
fn an_unknown_request_gets_an_error_and_the_connection_stays() {
    let mut s = Session::hello();
    s.raw(br#"{"id":2,"body":{"Run":{"command":"touch PWNED"}}}"#);
    assert!(matches!(s.next(), (2, Response::Error(_))));
    s.raw(br#"{"id":3,"body":{"Snapshot":{"path":7}}}"#);
    assert!(matches!(s.next(), (3, Response::Error(_))));
    assert!(matches!(
        s.call(4, &Request::Hello { version: VERSION }),
        Response::Hello { .. }
    ));
    s.close().unwrap();
}

#[test]
fn a_garbled_envelope_closes_the_connection() {
    let mut s = Session::hello();
    s.raw(b"not json at all");
    wait_for("serve to close", || s.server.is_finished());
    assert_eq!(s.close().unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn snapshot_apply_patch_and_stats_run_on_the_repository() {
    let repo = Repo::new();
    fs::write(repo.root.join("$(touch PWNED); x"), "hello\n").unwrap();
    let mut s = Session::hello();
    let snap = snapshot(&mut s, 2, &repo.root);
    assert_eq!(snap.changes.len(), 1);
    let stage = Request::Apply {
        target: snap.target.clone(),
        action: Action::Stage(vec!["$(touch PWNED); x".into()]),
    };
    assert!(matches!(s.call(3, &stage), Response::Apply(Ok(()))));

    // The old target is stale now: the write is refused exactly as it is locally.
    let again = Request::Apply {
        target: snap.target,
        action: Action::Commit("first".into()),
    };
    let Response::Apply(Err(stale)) = s.call(4, &again) else {
        panic!()
    };
    assert_eq!(
        stale,
        "The repository changed outside Slice. Review the refreshed changes and try again."
    );

    let snap = snapshot(&mut s, 5, &repo.root);
    let commit = Request::Apply {
        target: snap.target,
        action: Action::Commit("first".into()),
    };
    assert!(matches!(s.call(6, &commit), Response::Apply(Ok(()))));
    let head = repo.git(&["rev-parse", "HEAD"]);
    let Response::Patch(Ok(files)) = s.call(
        7,
        &Request::Patch {
            root: repo.root.clone(),
            sha: head.clone(),
        },
    ) else {
        panic!()
    };
    assert_eq!(files.len(), 1);
    let Response::Stats(Ok(stats)) = s.call(
        8,
        &Request::Stats {
            root: repo.root.clone(),
            shas: vec![head.clone()],
        },
    ) else {
        panic!()
    };
    assert_eq!(stats[&head][0].path, "$(touch PWNED); x");
    s.close().unwrap();
    assert!(!repo.root.join("PWNED").exists());
    assert!(!Path::new("PWNED").exists());
}

#[test]
fn dirty_and_check_out_pr_run_on_the_repository() {
    let origin = Repo::new();
    origin.git(&["commit", "--allow-empty", "-m", "base"]);
    origin.git(&["update-ref", "refs/pull/3/head", "HEAD"]);
    let repo = Repo::new();
    let url = format!("file://{}", origin.root.display());
    repo.git(&["remote", "add", "origin", &url]);
    fs::write(repo.root.join("x"), "").unwrap();
    let mut s = Session::hello();
    let dirty = Request::Dirty {
        path: repo.root.clone(),
    };
    assert!(matches!(s.call(2, &dirty), Response::Dirty(Ok(1))));
    let head = inbox::PrHead {
        number: 3,
        branch: "feature".into(),
        fork: true,
        sha: origin.git(&["rev-parse", "HEAD"]),
    };
    let check_out = Request::CheckOutPr {
        path: repo.root.clone(),
        head: head.clone(),
    };
    assert!(matches!(s.call(3, &check_out), Response::CheckOutPr(Ok(b)) if b == "pr/3"));
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), head.sha);
    s.close().unwrap();
}

#[test]
fn requests_on_one_connection_run_at_once() {
    let repo = Repo::new();
    fs::write(repo.root.join("a"), "a\n").unwrap();
    repo.git(&["add", "a"]);
    repo.git(&["commit", "-m", "base"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let gate = repo.root.join(".git/gate");
    hook(
        &repo,
        &format!("while [ ! -e '{}' ]; do sleep 0.05; done", gate.display()),
    );
    fs::write(repo.root.join("b"), "b\n").unwrap();
    repo.git(&["add", "b"]);

    let mut s = Session::hello();
    let snap = snapshot(&mut s, 2, &repo.root);
    s.send(
        3,
        &Request::Apply {
            target: snap.target,
            action: Action::Commit("blocked".into()),
        },
    );
    s.send(
        4,
        &Request::Stats {
            root: repo.root.clone(),
            shas: vec![head],
        },
    );
    // Stats answers while the commit waits in its hook.
    assert!(matches!(s.next(), (4, Response::Stats(Ok(_)))));
    fs::write(&gate, "").unwrap();
    assert!(matches!(s.next(), (3, Response::Apply(Ok(())))));
    s.close().unwrap();
}

#[test]
fn closing_the_input_stops_running_git() {
    let repo = Repo::new();
    fs::write(repo.root.join("a"), "a\n").unwrap();
    repo.git(&["add", "a"]);
    let pid_file = repo.root.join(".git/hook-pid");
    hook(
        &repo,
        &format!("echo $$ > '{}'; exec sleep 60", pid_file.display()),
    );

    let mut s = Session::hello();
    let snap = snapshot(&mut s, 2, &repo.root);
    s.send(
        3,
        &Request::Apply {
            target: snap.target,
            action: Action::Commit("never".into()),
        },
    );
    wait_for("the hook to start", || {
        fs::read_to_string(&pid_file).is_ok_and(|p| p.ends_with('\n'))
    });
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_owned();

    let start = Instant::now();
    s.close().unwrap();
    assert!(start.elapsed() < Duration::from_secs(10));
    let alive = || {
        let mut kill = std::process::Command::new("kill");
        kill.args(["-0", &pid]).stderr(std::process::Stdio::null());
        kill.status().unwrap().success()
    };
    wait_for("the hook to die", || !alive());
    assert_eq!(repo.git(&["rev-list", "--all"]), "");
}

#[test]
fn only_eof_between_frames_is_clean() {
    let mut frame = Vec::new();
    write_frame(&mut frame, b"hello").unwrap();
    assert_eq!(read_frame(&mut &frame[..0]).unwrap(), None);
    for end in 1..frame.len() {
        let err = read_frame(&mut &frame[..end]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof, "{end} bytes");
    }
}

#[test]
fn a_banner_before_the_marker_is_skipped() {
    let mut stream = b"Welcome to devbox\n\x00not yet".to_vec();
    stream.extend_from_slice(MARKER);
    write_frame(&mut stream, b"{}").unwrap();
    let mut r = &stream[..];
    skip_to_marker(&mut r).unwrap();
    assert_eq!(read_frame(&mut r).unwrap().unwrap(), b"{}");
}

#[test]
fn a_banner_that_ends_in_most_of_the_marker_cant_start_the_protocol_early() {
    let mut stream = b"Welcome to devbox\n".to_vec();
    stream.extend_from_slice(&MARKER[..MARKER.len() - 1]);
    announce(&mut stream).unwrap();
    write_frame(&mut stream, b"{}").unwrap();
    let mut r = &stream[..];
    skip_to_marker(&mut r).unwrap();
    assert_eq!(read_frame(&mut r).unwrap().unwrap(), b"{}");
}

#[test]
fn a_banner_of_exactly_the_limit_still_reaches_the_server() {
    let mut stream = vec![b'x'; MARKER_WITHIN];
    announce(&mut stream).unwrap();
    write_frame(&mut stream, b"{}").unwrap();
    let mut r = &stream[..];
    skip_to_marker(&mut r).unwrap();
    assert_eq!(read_frame(&mut r).unwrap().unwrap(), b"{}");
}

#[test]
fn output_without_the_marker_is_refused_within_the_limit() {
    let banner = vec![b'x'; MARKER_WITHIN + MARKER.len() + 10];
    let err = skip_to_marker(&mut &banner[..]).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    let err = skip_to_marker(&mut &b"short banner"[..]).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
}

/// Whether any process in group `pid` is still alive.
fn group_alive(pid: &str) -> bool {
    let mut kill = std::process::Command::new("kill");
    kill.args(["-0", "--", &format!("-{pid}")])
        .stderr(std::process::Stdio::null());
    kill.status().unwrap().success()
}

/// Checks that every group was killed. A killed process still counts as alive until it is
/// reaped, so this waits a moment, far less than the fixtures' `sleep 60`.
fn assert_killed(groups: &[String]) {
    let start = Instant::now();
    while groups.iter().any(|p| group_alive(p)) {
        assert!(start.elapsed() < Duration::from_secs(10), "still alive");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A Codex fixture whose sign-in prints a code, records its process group and then waits.
fn waiting_sign_in(scripts: &Scripts) {
    scripts.script(
        "codex",
        r#"echo $$ > "$HOME/pid.tmp"; mv "$HOME/pid.tmp" "$HOME/pid"
        sleep 60 &
        echo 'Enter code: ABCD-12345'
        wait"#,
    );
}

fn sign_in_pid(scripts: &Scripts) -> String {
    let pid = scripts.dir.join("pid");
    wait_for("the sign-in to start", || pid.exists());
    fs::read_to_string(pid).unwrap().trim().to_owned()
}

#[test]
fn harness_status_runs_the_fixture_tools() {
    let scripts = Scripts::new();
    scripts.script("codex", "echo Logged in using ChatGPT >&2");
    let mut s = Session::hello_with(scripts.tools());
    let codex = s.call(
        2,
        &Request::Harness {
            harness: Harness::Codex,
        },
    );
    assert!(matches!(codex, Response::Harness(Ok(HarnessStatus::SignedIn(l))) if l == "ChatGPT"));
    let claude = s.call(
        3,
        &Request::Harness {
            harness: Harness::Claude,
        },
    );
    assert!(matches!(
        claude,
        Response::Harness(Ok(HarnessStatus::NotInstalled))
    ));
    s.close().unwrap();
}

#[test]
fn answer_leaves_harness_requests_to_serve() {
    for request in [
        Request::Harness {
            harness: Harness::Codex,
        },
        Request::SignIn {
            harness: Harness::Codex,
        },
        Request::Cancel { id: 1 },
        Request::Job {
            request: job_request(Path::new("/srv/repo")),
        },
    ] {
        assert!(matches!(answer(request), Response::Error(_)));
    }
}

#[test]
fn sign_in_relays_links_and_codes_then_its_result() {
    for (output, first, second) in [
        (
            GITHUB_SHAPED,
            Prompt::Code("ABCD-1234".into()),
            Prompt::Url("https://github.com/login/device".into()),
        ),
        (
            CODEX_SHAPED,
            Prompt::Url("https://auth.openai.com/codex/device".into()),
            Prompt::Code("ABCD-12345".into()),
        ),
    ] {
        let scripts = Scripts::new();
        scripts.script(
            "codex",
            &format!("echo 'Open http://evil.example/device'\n{output}\necho Done"),
        );
        let mut s = Session::hello_with(scripts.tools());
        s.send(
            5,
            &Request::SignIn {
                harness: Harness::Codex,
            },
        );
        assert!(matches!(s.next(), (5, Response::Prompt(p)) if p == first));
        assert!(matches!(s.next(), (5, Response::Prompt(p)) if p == second));
        let (id, last) = s.next();
        assert_eq!(id, 5);
        assert!(matches!(last, Response::SignIn(Ok(()))), "{last:?}");
        s.close().unwrap();
    }
}

#[test]
fn a_sign_in_that_prints_only_plain_http_relays_nothing() {
    let scripts = Scripts::new();
    scripts.script("codex", "echo 'Open http://example.org/device'; exit 1");
    let mut s = Session::hello_with(scripts.tools());
    let reply = s.call(
        2,
        &Request::SignIn {
            harness: Harness::Codex,
        },
    );
    assert!(matches!(reply, Response::SignIn(Err(e)) if e.contains("codex login --device-auth")));
    s.close().unwrap();
}

#[test]
fn claude_code_sign_in_answers_with_the_terminal_command() {
    let mut s = Session::hello_with(Scripts::new().tools());
    let reply = s.call(
        2,
        &Request::SignIn {
            harness: Harness::Claude,
        },
    );
    assert!(matches!(reply, Response::SignIn(Err(e)) if e.contains("claude auth login")));
    s.close().unwrap();
}

#[test]
fn cancel_stops_the_sign_in_and_its_process_group() {
    let scripts = Scripts::new();
    waiting_sign_in(&scripts);
    let mut s = Session::hello_with(scripts.tools());
    s.send(
        7,
        &Request::SignIn {
            harness: Harness::Codex,
        },
    );
    assert!(matches!(s.next(), (7, Response::Prompt(Prompt::Code(_)))));
    let pid = sign_in_pid(&scripts);
    assert!(group_alive(&pid));

    // Another sign-in waits its turn, and cancelling an unknown id changes nothing.
    let busy = s.call(
        8,
        &Request::SignIn {
            harness: Harness::Codex,
        },
    );
    assert!(matches!(busy, Response::SignIn(Err(_))));
    assert!(matches!(
        s.call(9, &Request::Cancel { id: 99 }),
        Response::Cancelled
    ));
    assert!(group_alive(&pid));

    s.send(10, &Request::Cancel { id: 7 });
    let mut replies = [s.next(), s.next()];
    replies.sort_by_key(|(id, _)| *id);
    assert!(matches!(&replies[0], (7, Response::SignIn(Err(e))) if e == "Sign-in cancelled."));
    assert!(matches!(replies[1], (10, Response::Cancelled)));
    wait_for("the sign-in's group to die", || !group_alive(&pid));

    // The slot is free again.
    scripts.script("codex", "echo Done");
    let again = s.call(
        11,
        &Request::SignIn {
            harness: Harness::Codex,
        },
    );
    assert!(matches!(again, Response::SignIn(Ok(()))));
    s.close().unwrap();
}

#[test]
fn closing_the_connection_stops_a_running_sign_in() {
    let scripts = Scripts::new();
    waiting_sign_in(&scripts);
    let mut s = Session::hello_with(scripts.tools());
    s.send(
        2,
        &Request::SignIn {
            harness: Harness::Codex,
        },
    );
    assert!(matches!(s.next(), (2, Response::Prompt(_))));
    let pid = sign_in_pid(&scripts);
    let start = Instant::now();
    s.close().unwrap();
    assert!(start.elapsed() < Duration::from_secs(5));
    wait_for("the sign-in's group to die", || !group_alive(&pid));
}

fn job_request(cwd: &Path) -> JobRequest {
    JobRequest {
        harness: Harness::Claude,
        model: None,
        effort: None,
        cwd: cwd.to_owned(),
        prompt: "Write the guide.".into(),
        schema: None,
        policy: Policy::ReadOnly,
        limit_secs: 60,
    }
}

/// A fake Claude Code that appends its pid to `$HOME/pids`, runs `turn` for each prompt,
/// acknowledges an interrupt and runs `end` once its input closes.
fn fake_claude(scripts: &Scripts, turn: &str, end: &str) {
    scripts.script(
        "claude",
        &format!(
            r#"echo $$ >> "$HOME/pids"
echo '{{"type":"system","subtype":"init"}}'
while IFS= read -r line; do
  case "$line" in
    *'"control_request"'*) echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"slice-interrupt"}}}}' ;;
    *)
{turn}
      ;;
  esac
done
{end}"#
        ),
    );
}

const TOOL_USE: &str = r#"echo "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"name\":\"Read\",\"input\":{\"file_path\":\"$PWD/src/auth.rs\"}}]}}""#;
const RESULT: &str = r#"echo '{"type":"result","subtype":"success","is_error":false,"result":"{\"title\":\"T\"}","structured_output":{"title":"T"}}'"#;
/// Works forever: a grandchild sleeps, the tool ignores signals once its input closes.
const STUCK: &str = "trap '' INT TERM HUP\nsleep 60";

fn pids(scripts: &Scripts, count: usize) -> Vec<String> {
    let file = scripts.dir.join("pids");
    wait_for("the jobs to start", || {
        fs::read_to_string(&file).is_ok_and(|p| p.lines().count() >= count)
    });
    fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_job_streams_progress_then_its_result() {
    let scripts = Scripts::new();
    let repo = Repo::new();
    fake_claude(&scripts, &format!("{TOOL_USE}\n{RESULT}"), "");
    let mut s = Session::hello_with(scripts.tools());
    s.send(
        5,
        &Request::Job {
            request: job_request(&repo.root),
        },
    );
    assert!(matches!(s.next(), (5, Response::JobProgress(l)) if l == "Read: src/auth.rs"));
    let (id, last) = s.next();
    assert_eq!(id, 5);
    let Response::Job(Ok(output)) = last else {
        panic!("{last:?}")
    };
    assert_eq!(output.structured, Some(serde_json::json!({"title": "T"})));
    // Progress keeps the request waiting on the client; the answer ends it.
    assert!(Response::JobProgress("x".into()).interim());
    assert!(!Response::Job(Err(cancelled())).interim());
    s.close().unwrap();
}

fn cancelled() -> JobError {
    JobError {
        kind: JobErrorKind::Cancelled,
        message: "The job was cancelled.".into(),
    }
}

#[test]
fn cancel_stops_one_job_and_its_process_group_and_leaves_the_others() {
    let scripts = Scripts::new();
    let repo = Repo::new();
    fake_claude(&scripts, &format!("{TOOL_USE}\nsleep 60 &"), STUCK);
    let mut s = Session::hello_with(scripts.tools());
    for id in [7, 8] {
        s.send(
            id,
            &Request::Job {
                request: job_request(&repo.root),
            },
        );
    }
    let mut started = [s.next().0, s.next().0];
    started.sort();
    assert_eq!(started, [7, 8]);
    let both = pids(&scripts, 2);
    assert!(both.iter().all(|p| group_alive(p)));

    // Cancelling an unknown id changes nothing.
    assert!(matches!(
        s.call(9, &Request::Cancel { id: 99 }),
        Response::Cancelled
    ));
    s.send(10, &Request::Cancel { id: 7 });
    let mut replies = [s.next(), s.next()];
    replies.sort_by_key(|(id, _)| *id);
    assert!(
        matches!(&replies[0], (7, Response::Job(Err(e))) if *e == cancelled()),
        "{replies:?}"
    );
    assert!(matches!(replies[1], (10, Response::Cancelled)));
    // The cancelled job's group goes; the other job runs on.
    wait_for("one group to die", || {
        both.iter().filter(|p| group_alive(p)).count() == 1
    });
    // Nothing more comes for job 7: the next reply answers the next request.
    std::thread::sleep(Duration::from_millis(300));
    assert!(matches!(
        s.call(11, &Request::Hello { version: VERSION }),
        Response::Hello { .. }
    ));
    let start = Instant::now();
    s.close().unwrap();
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_killed(&both);
}

#[test]
fn closing_the_connection_stops_every_running_job_before_serve_returns() {
    let scripts = Scripts::new();
    let repo = Repo::new();
    fake_claude(&scripts, &format!("{TOOL_USE}\nsleep 60 &"), STUCK);
    let mut s = Session::hello_with(scripts.tools());
    for id in [2, 3, 4] {
        s.send(
            id,
            &Request::Job {
                request: job_request(&repo.root),
            },
        );
    }
    for _ in 0..3 {
        assert!(matches!(s.next().1, Response::JobProgress(_)));
    }
    let all = pids(&scripts, 3);
    let start = Instant::now();
    s.close().unwrap();
    assert!(start.elapsed() < Duration::from_secs(10));
    // Killed by the time `serve` returns, not left to end by themselves.
    assert_killed(&all);
}

#[test]
fn a_job_runs_only_at_the_full_path_of_a_checkout_root() {
    let scripts = Scripts::new();
    fake_claude(&scripts, RESULT, "");
    let repo = Repo::new();
    fs::create_dir(repo.root.join("sub")).unwrap();
    let plain = Scripts::new();
    let mut s = Session::hello_with(scripts.tools());
    for (id, cwd) in [
        (2, PathBuf::from("relative/repo")),
        (3, PathBuf::from("")),
        (4, repo.root.join("sub")),
        (5, repo.root.join(".git")),
        (6, plain.dir.clone()),
        (7, PathBuf::from("/nonexistent/slice-checkout")),
        (8, PathBuf::from(" /srv/repo ")),
    ] {
        let reply = s.call(
            id,
            &Request::Job {
                request: job_request(&cwd),
            },
        );
        assert!(
            matches!(&reply, Response::Job(Err(e)) if e.kind == JobErrorKind::Failed && e.message == "The folder isn't the root of a Git checkout."),
            "{cwd:?}: {reply:?}"
        );
    }
    assert!(!scripts.dir.join("pids").exists(), "nothing ran");
    // The root itself runs.
    let reply = s.call(
        9,
        &Request::Job {
            request: job_request(&repo.root),
        },
    );
    assert!(matches!(reply, Response::Job(Ok(_))), "{reply:?}");
    s.close().unwrap();
}

#[test]
fn a_job_with_a_missing_tool_says_so() {
    let repo = Repo::new();
    let mut s = Session::hello_with(Scripts::new().tools());
    let reply = s.call(
        2,
        &Request::Job {
            request: job_request(&repo.root),
        },
    );
    assert!(
        matches!(&reply, Response::Job(Err(e)) if e.kind == JobErrorKind::NotInstalled),
        "{reply:?}"
    );
    s.close().unwrap();
}

#[test]
fn context_and_worktree_patch_run_on_the_repository() {
    let repo = Repo::new();
    fs::write(
        repo.root.join("GLOSSARY.md"),
        "# Terms\n\n**Door**: a decision.\n",
    )
    .unwrap();
    fs::write(
        repo.root.join("gen.rs"),
        "// @generated by a tool\nfn x() {}\n",
    )
    .unwrap();
    fs::write(repo.root.join("a.txt"), "one\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    fs::write(repo.root.join("a.txt"), "one\ntwo\n").unwrap();
    let mut s = Session::hello();
    let reply = s.call(
        2,
        &Request::Context {
            path: repo.root.clone(),
            branch: "main".into(),
            paths: vec!["gen.rs".into(), "a.txt".into()],
            plan: false,
        },
    );
    let Response::Context(Ok(context)) = reply else {
        panic!("{reply:?}")
    };
    assert!(context.glossary.is_some_and(|g| g.contains("**Door**")));
    assert_eq!(context.generated, ["gen.rs"]);
    assert_eq!(context.plan, None);

    let target = snapshot(&mut s, 3, &repo.root).target;
    let reply = s.call(4, &Request::WorktreePatch { target });
    let Response::WorktreePatch(Ok(files)) = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "a.txt");
    assert!(files[0].unified.contains("+two"));
    s.close().unwrap();
}

// --- Conversations, commands, sessions and commits ----------------------------------

/// A turn that answers "answer <n>" for the n-th prompt and records each prompt line.
const NUMBERED: &str = r#"printf '%s\n' "$line" >> "$HOME/prompts"
n=$((${n:-0}+1))
echo "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"answer $n\"}""#;

fn answer_text(response: &Response) -> &str {
    match response {
        Response::Answer(output) => &output.text,
        other => panic!("{other:?}"),
    }
}

/// The next `count` replies, sorted by id; replies to one id keep their order.
fn replies(s: &mut Session, count: usize) -> Vec<(u64, Response)> {
    let mut got: Vec<_> = (0..count).map(|_| s.next()).collect();
    got.sort_by_key(|(id, _)| *id);
    got
}

fn converse(s: &mut Session, id: u64, cwd: &Path) {
    s.send(
        id,
        &Request::Conversation {
            request: job_request(cwd),
        },
    );
}

fn turn(id: u64, prompt: &str) -> Request {
    Request::Turn {
        id,
        prompt: prompt.into(),
    }
}

#[test]
fn a_conversation_answers_each_turn_in_one_session_then_closes() {
    let scripts = Scripts::new();
    let repo = Repo::new();
    fake_claude(&scripts, &format!("{TOOL_USE}\n{NUMBERED}"), "");
    let mut s = Session::hello_with(scripts.tools());
    converse(&mut s, 5, &repo.root);
    assert!(matches!(s.next(), (5, Response::JobProgress(l)) if l == "Read: src/auth.rs"));
    let (id, first) = s.next();
    assert_eq!((id, answer_text(&first)), (5, "answer 1"));
    // An answer keeps the request open on the client.
    assert!(first.interim());

    // The turn's own progress can reach the client before its acknowledgement: replies are
    // matched by id, not order.
    s.send(6, &turn(5, "And the tests?"));
    let got = replies(&mut s, 3);
    let (acks, got): (Vec<_>, Vec<_>) = got.into_iter().partition(|(id, _)| *id == 6);
    assert!(matches!(&acks[..], [(6, Response::Turn(Ok(())))]), "{acks:?}");
    assert!(matches!(&got[0], (5, Response::JobProgress(_))), "{got:?}");
    assert_eq!(answer_text(&got[1].1), "answer 2");
    // One process heard both prompts.
    let pid = pids(&scripts, 1);
    assert_eq!(pid.len(), 1);
    let prompts = fs::read_to_string(scripts.dir.join("prompts")).unwrap();
    assert_eq!(prompts.lines().count(), 2);
    assert!(prompts.contains("And the tests?"));

    // A turn for a conversation that isn't running.
    assert!(matches!(
        s.call(8, &turn(99, "Hello?")),
        Response::Turn(Err(e)) if e == "This session has ended."
    ));
    s.send(9, &Request::Close { id: 5 });
    let got = replies(&mut s, 2);
    assert!(
        matches!(&got[0], (5, Response::Conversation(Ok(())))),
        "{got:?}"
    );
    assert!(matches!(&got[1], (9, Response::Closed)));
    assert!(!Response::Conversation(Ok(())).interim());
    // The tool is gone by the time the end is sent, and the session takes no more turns.
    assert_killed(std::slice::from_ref(&pid[0]));
    assert!(matches!(
        s.call(10, &turn(5, "More?")),
        Response::Turn(Err(e)) if e == "This session has ended."
    ));
    // Closing one that isn't running is harmless.
    assert!(matches!(
        s.call(11, &Request::Close { id: 5 }),
        Response::Closed
    ));
    s.close().unwrap();
}

#[test]
fn cancel_ends_a_conversation_and_its_process_group() {
    let scripts = Scripts::new();
    let repo = Repo::new();
    fake_claude(&scripts, &format!("{TOOL_USE}\nsleep 60 &"), STUCK);
    let mut s = Session::hello_with(scripts.tools());
    converse(&mut s, 5, &repo.root);
    assert!(matches!(s.next(), (5, Response::JobProgress(_))));
    // A turn while one is running is refused; the running one goes on.
    assert!(matches!(
        s.call(6, &turn(5, "Too soon")),
        Response::Turn(Err(e)) if e == "Wait for the answer before sending another message."
    ));
    let pid = pids(&scripts, 1);
    s.send(6, &Request::Cancel { id: 5 });
    let got = replies(&mut s, 2);
    assert!(
        matches!(&got[0], (5, Response::Conversation(Err(e))) if *e == cancelled()),
        "{got:?}"
    );
    assert!(matches!(got[1], (6, Response::Cancelled)));
    wait_for("the conversation's group to die", || !group_alive(&pid[0]));
    // Nothing more comes for it.
    assert!(matches!(
        s.call(7, &Request::Hello { version: VERSION }),
        Response::Hello { .. }
    ));
    s.close().unwrap();
}

#[test]
fn closing_the_connection_ends_every_conversation_before_serve_returns() {
    let scripts = Scripts::new();
    let repo = Repo::new();
    fake_claude(&scripts, &format!("{NUMBERED}\nsleep 60 &"), STUCK);
    let mut s = Session::hello_with(scripts.tools());
    converse(&mut s, 2, &repo.root);
    converse(&mut s, 3, &repo.root);
    for _ in 0..2 {
        assert!(matches!(s.next().1, Response::Answer(_)));
    }
    // Idle between turns, each holds a live tool until the connection goes.
    let all = pids(&scripts, 2);
    assert!(all.iter().all(|p| group_alive(p)));
    let start = Instant::now();
    s.close().unwrap();
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_killed(&all);
}

#[test]
fn a_conversation_ends_at_its_limit() {
    let scripts = Scripts::new();
    let repo = Repo::new();
    fake_claude(&scripts, NUMBERED, "");
    let mut s = Session::hello_with(scripts.tools());
    let mut request = job_request(&repo.root);
    request.limit_secs = 1;
    s.send(4, &Request::Conversation { request });
    assert_eq!(answer_text(&s.next().1), "answer 1");
    let pid = pids(&scripts, 1);
    let (id, end) = s.next();
    assert_eq!(id, 4);
    assert!(
        matches!(&end, Response::Conversation(Err(e)) if e.kind == JobErrorKind::TimedOut),
        "{end:?}"
    );
    assert_killed(std::slice::from_ref(&pid[0]));
    s.close().unwrap();
}

#[test]
fn a_conversation_starts_only_at_a_checkout_root_with_its_tool() {
    let repo = Repo::new();
    let scripts = Scripts::new();
    fake_claude(&scripts, NUMBERED, "");
    let mut s = Session::hello_with(scripts.tools());
    for (id, cwd) in [
        (2, repo.root.join(".git")),
        (3, PathBuf::from("relative")),
        (4, PathBuf::from(" /srv/repo ")),
    ] {
        converse(&mut s, id, &cwd);
        let reply = s.next();
        assert!(
            matches!(&reply, (got, Response::Conversation(Err(e))) if *got == id && e.message == "The folder isn't the root of a Git checkout."),
            "{cwd:?}: {reply:?}"
        );
    }
    assert!(!scripts.dir.join("pids").exists(), "nothing ran");
    s.close().unwrap();

    let mut s = Session::hello_with(Scripts::new().tools());
    converse(&mut s, 2, &repo.root);
    assert!(
        matches!(s.next(), (2, Response::Conversation(Err(e))) if e.kind == JobErrorKind::NotInstalled)
    );
    s.close().unwrap();
}

fn command(cwd: &Path, argv: &[&str], stdin: Option<&str>) -> Request {
    Request::RunCommand {
        run: CommandRun {
            cwd: cwd.to_owned(),
            argv: argv.iter().map(|s| s.to_string()).collect(),
            stdin: stdin.map(str::to_owned),
            limit_secs: 60,
        },
    }
}

#[test]
fn run_command_runs_in_the_checkout_root_with_its_input() {
    let repo = Repo::new();
    let mut s = Session::hello();
    let script = r#"pwd -P; cat; printf '%s|' "$@" >&2; exit 3"#;
    let reply = s.call(
        2,
        &command(
            &repo.root,
            &["/bin/sh", "-c", script, "sh", "two words", "$(touch PWNED)"],
            Some("the prompt\n"),
        ),
    );
    let Response::RunCommand(Ok(output)) = reply else {
        panic!("{reply:?}")
    };
    let root = fs::canonicalize(&repo.root).unwrap();
    assert_eq!(output.code, Some(3));
    assert_eq!(output.stdout, format!("{}\nthe prompt\n", root.display()));
    assert_eq!(output.stderr, "two words|$(touch PWNED)|");
    assert!(!repo.root.join("PWNED").exists());
    // Only at a checkout's full root, and a missing program says so.
    for (id, cwd) in [(3, repo.root.join(".git")), (4, PathBuf::from("relative"))] {
        assert!(matches!(
            s.call(id, &command(&cwd, &["/bin/true"], None)),
            Response::RunCommand(Err(e)) if e == "The folder isn't the root of a Git checkout."
        ));
    }
    assert!(matches!(
        s.call(5, &command(&repo.root, &["slice-no-such-program"], None)),
        Response::RunCommand(Err(e)) if e == "slice-no-such-program was not found."
    ));
    assert!(matches!(
        s.call(6, &command(&repo.root, &[], None)),
        Response::RunCommand(Err(_))
    ));
    // `answer` alone can't run one: a command needs the connection to be cancelled.
    assert!(matches!(
        answer(command(&repo.root, &["/bin/true"], None)),
        Response::Error(_)
    ));
    s.close().unwrap();
}

fn stuck_command(repo: &Repo, pid: &Path) -> Request {
    let script = format!(
        "echo $$ > '{0}.tmp'; mv '{0}.tmp' '{0}'; sleep 60",
        pid.display()
    );
    command(&repo.root, &["/bin/sh", "-c", &script], None)
}

#[test]
fn cancel_or_disconnect_stops_a_command_and_its_group() {
    let repo = Repo::new();
    let scripts = Scripts::new();
    let pid = scripts.dir.join("pid");
    let mut s = Session::hello();
    s.send(2, &stuck_command(&repo, &pid));
    wait_for("the command to start", || pid.exists());
    let first = fs::read_to_string(&pid).unwrap().trim().to_owned();
    s.send(3, &Request::Cancel { id: 2 });
    let got = replies(&mut s, 2);
    assert!(
        matches!(&got[0], (2, Response::RunCommand(Err(e))) if e == "The connector was cancelled."),
        "{got:?}"
    );
    assert_killed(std::slice::from_ref(&first));

    fs::remove_file(&pid).unwrap();
    s.send(4, &stuck_command(&repo, &pid));
    wait_for("the command to start", || pid.exists());
    let second = fs::read_to_string(&pid).unwrap().trim().to_owned();
    let start = Instant::now();
    s.close().unwrap();
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_killed(std::slice::from_ref(&second));
}

#[test]
fn commits_and_session_run_on_the_repository() {
    let repo = Repo::new();
    repo.git(&["config", "commit.gpgsign", "false"]);
    for name in ["a", "b", "c"] {
        fs::write(repo.root.join(name), name).unwrap();
        repo.git(&["add", name]);
        repo.git(&["commit", "-m", &format!("add {name}")]);
    }
    let base = repo.git(&["rev-parse", "HEAD~2"]).trim().to_owned();
    let mut s = Session::hello();
    let reply = s.call(
        2,
        &Request::Commits {
            root: repo.root.clone(),
            base: base.clone(),
        },
    );
    let Response::Commits(Ok(commits)) = reply else {
        panic!("{reply:?}")
    };
    let summaries: Vec<_> = commits.iter().map(|c| c.summary.as_str()).collect();
    assert_eq!(summaries, ["add c", "add b"]);
    // A base that git would read as an option never reaches it.
    for (id, base) in [(3, "--output=PWNED"), (4, "-p"), (5, "")] {
        assert!(matches!(
            s.call(id, &Request::Commits { root: repo.root.clone(), base: base.into() }),
            Response::Commits(Err(e)) if e == "The comparison base is not valid."
        ));
    }
    assert!(!repo.root.join("PWNED").exists());
    assert!(matches!(
        s.call(
            6,
            &Request::Commits {
                root: repo.root.clone(),
                base: "no-such-ref".into()
            }
        ),
        Response::Commits(Err(_))
    ));
    assert!(matches!(
        s.call(
            7,
            &Request::Session {
                root: repo.root.join("gone"),
                branch: "main".into(),
                harness: Harness::Claude,
            }
        ),
        Response::Session(Err(_))
    ));
    s.close().unwrap();
}
