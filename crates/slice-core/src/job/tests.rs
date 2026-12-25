//! Jobs driven through fake `claude` and `codex` scripts that speak each protocol, run by
//! [`Tools::fixture`] in the scripts' own folder, which doubles as the checkout.
use super::*;
use crate::harness::tests::Scripts;
use serde_json::{Value, json};
use std::{fs, path::Path, time::Instant};

mod clean_copy;
mod usage;

const WAIT: Duration = Duration::from_secs(10);

fn request(harness: Harness, cwd: &Path) -> JobRequest {
    JobRequest {
        harness,
        model: None,
        effort: None,
        cwd: cwd.to_owned(),
        prompt: "Write the guide.".into(),
        schema: Some(json!({"type": "object"})),
        policy: Policy::ReadOnly,
        limit_secs: 60,
    }
}

/// A fake Claude Code: records argv, pid, working directory and every stdin line in its HOME,
/// then runs `turn` for each user message. A control request is acknowledged, then `interrupt`
/// runs. After stdin closes, `end` runs.
fn claude(scripts: &Scripts, turn: &str, interrupt: &str, end: &str) {
    scripts.script(
        "claude",
        &format!(
            r#"printf '%s\n' "$@" > "$HOME/argv"
env > "$HOME/env"
pwd > "$HOME/cwd"
echo $$ > "$HOME/pid"
echo '{{"type":"system","subtype":"init"}}'
turn() {{
{turn}
}}
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$HOME/stdin"
  case "$line" in
    *'"control_request"'*)
      echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"slice-interrupt"}}}}'
      {interrupt}
      ;;
    *) turn ;;
  esac
done
{end}"#
        ),
    );
}

const TOOL_USE: &str = r#"echo "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"name\":\"Read\",\"input\":{\"file_path\":\"$PWD/src/auth.rs\"}},{\"type\":\"tool_use\",\"name\":\"Bash\",\"input\":{\"command\":\"git log --oneline\",\"description\":\"Log\"}}]}}""#;
const RESULT: &str = r#"echo '{"type":"result","subtype":"success","is_error":false,"result":"{\"title\":\"T\"}","structured_output":{"title":"T"}}'"#;

/// A fake Codex app-server: answers initialize, thread/start and turn/start, then runs `turn`
/// for each turn. turn/interrupt completes the turn as interrupted.
fn codex(scripts: &Scripts, turn: &str) {
    scripts.script(
        "codex",
        &format!(
            r#"printf '%s\n' "$@" > "$HOME/argv"
pwd > "$HOME/cwd"
echo $$ > "$HOME/pid"
turn() {{
{turn}
}}
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$HOME/stdin"
  id=$(printf '%s' "$line" | sed -n 's/^{{"id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) echo "{{\"id\":$id,\"result\":{{\"userAgent\":\"fake\"}}}}" ;;
    *'"method":"config/read"'*) echo "{{\"id\":$id,\"result\":{{\"config\":{{\"web_search\":\"live\",\"mcp_servers\":{{\"docs\":{{\"command\":\"docs-mcp\",\"enabled\":true}},\"my server\":{{\"url\":\"https://mcp.example\"}}}}}}}}}}" ;;
    *'"method":"thread/start"'*) echo "{{\"id\":$id,\"result\":{{\"thread\":{{\"id\":\"th\"}}}}}}" ;;
    *'"method":"turn/start"'*)
      echo "{{\"id\":$id,\"result\":{{\"turn\":{{\"id\":\"tu$id\",\"status\":\"inProgress\"}}}}}}"
      echo "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"th\",\"turn\":{{\"id\":\"tu$id\"}}}}}}"
      turn ;;
    *'"method":"turn/interrupt"'*)
      echo "{{\"id\":$id,\"result\":{{}}}}"
      echo '{{"method":"item/completed","params":{{"threadId":"th","item":{{"type":"agentMessage","phase":"final_answer","text":"{{\"late\":true}}"}}}}}}'
      echo '{{"method":"turn/completed","params":{{"threadId":"th","turn":{{"id":"x","status":"interrupted"}}}}}}' ;;
  esac
done"#
        ),
    );
}

const CODEX_READ: &str = r#"echo "{\"method\":\"item/started\",\"params\":{\"threadId\":\"th\",\"item\":{\"type\":\"commandExecution\",\"command\":\"/bin/bash -lc 'cat src/auth.rs'\",\"commandActions\":[{\"type\":\"read\",\"command\":\"cat src/auth.rs\",\"name\":\"auth.rs\",\"path\":\"$PWD/src/auth.rs\"},{\"type\":\"unknown\",\"command\":\"git log --oneline\"}]}}}"
echo '{"method":"item/started","params":{"threadId":"other","item":{"type":"commandExecution","command":"elsewhere","commandActions":[]}}}'"#;

fn codex_answer(text: &str) -> String {
    let item = json!({"method": "item/completed", "params": {"threadId": "th",
        "item": {"type": "agentMessage", "phase": "final_answer", "text": text}}});
    format!(
        "printf '%s\\n' '{}'\nprintf '%s\\n' '{}'",
        item.to_string().replace('\'', r"'\''"),
        r#"{"method":"turn/completed","params":{"threadId":"th","turn":{"id":"t","status":"completed"}}}"#
    )
}

/// Every event until `Finished`, which must come within [`WAIT`].
fn events(job: &Job) -> Vec<JobEvent> {
    let start = Instant::now();
    let mut out = Vec::new();
    while start.elapsed() < WAIT {
        match job.next(Duration::from_millis(100)) {
            Some(JobEvent::Finished) => return out,
            Some(event) => out.push(event),
            None => {}
        }
    }
    panic!("no Finished within {WAIT:?}; got {out:?}");
}

/// Events until the first result or error.
fn until_answer(job: &Job) -> Vec<JobEvent> {
    let start = Instant::now();
    let mut out = Vec::new();
    while start.elapsed() < WAIT {
        if let Some(event) = job.next(Duration::from_millis(100)) {
            let done = matches!(
                event,
                JobEvent::Result(_) | JobEvent::Error(_) | JobEvent::Finished
            );
            out.push(event);
            if done {
                return out;
            }
        }
    }
    panic!("no answer within {WAIT:?}; got {out:?}");
}

fn read(scripts: &Scripts, name: &str) -> String {
    fs::read_to_string(scripts.dir.join(name)).unwrap_or_default()
}

/// Whether `pid` has stopped within a moment: a killed process takes a few ticks to die.
fn gone(pid: &str) -> bool {
    let start = Instant::now();
    while alive(pid) {
        if start.elapsed() > Duration::from_secs(1) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// Whether `pid` still runs (a zombie has finished), through `ps`: macOS has no /proc.
fn alive(pid: &str) -> bool {
    let pid = pid.trim();
    pid.parse::<u32>().is_ok_and(|pid| pid > 0)
        && std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .is_ok_and(|out| {
                let stat = String::from_utf8_lossy(&out.stdout);
                out.status.success() && !stat.trim().is_empty() && !stat.trim().starts_with('Z')
            })
}

#[test]
fn alive_sees_a_running_process_and_not_a_finished_one() {
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pid = child.id().to_string();
    assert!(alive(&pid), "a running process is alive");
    child.kill().unwrap();
    // Killed but not yet reaped: a zombie, which has finished.
    let start = Instant::now();
    while alive(&pid) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "a zombie is not alive"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait().unwrap();
    assert!(!alive(&pid), "a reaped process is gone");
    assert!(
        !alive("") && !alive("0") && !alive("-1"),
        "no pid is no process"
    );
}

fn kind(events: &[JobEvent]) -> Option<JobErrorKind> {
    events.iter().find_map(|e| match e {
        JobEvent::Error(e) => Some(e.kind),
        _ => None,
    })
}

fn results(events: &[JobEvent]) -> Vec<&JobOutput> {
    events
        .iter()
        .filter_map(|e| match e {
            JobEvent::Result(o) => Some(o),
            _ => None,
        })
        .collect()
}

fn progress_lines(events: &[JobEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            JobEvent::Progress(p) => Some(p.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn claude_streams_progress_then_the_structured_result() {
    let scripts = Scripts::new();
    claude(&scripts, &format!("{TOOL_USE}\n{RESULT}"), "", "");
    let job = scripts
        .tools()
        .start_job(request(Harness::Claude, &scripts.dir))
        .unwrap();
    let got = until_answer(&job);
    assert_eq!(
        progress_lines(&got),
        ["Read: src/auth.rs", "Bash: git log --oneline"]
    );
    assert_eq!(
        results(&got),
        [&JobOutput {
            structured: Some(json!({"title": "T"})),
            text: r#"{"title":"T"}"#.into(),
            usage: None,
        }]
    );
    job.close();
    assert_eq!(events(&job), []);
    assert_eq!(job.next(Duration::ZERO), Some(JobEvent::Finished));
    assert_eq!(read(&scripts, "cwd").trim(), scripts.dir.to_str().unwrap());
    let stdin: Value =
        serde_json::from_str(read(&scripts, "stdin").lines().next().unwrap()).unwrap();
    assert_eq!(
        stdin,
        json!({"type": "user", "message": {"role": "user", "content": "Write the guide."},
            "parent_tool_use_id": null, "session_id": ""})
    );
}

#[test]
fn the_agents_git_never_rewrites_the_index() {
    let scripts = Scripts::new();
    claude(&scripts, RESULT, "", "");
    let r = request(Harness::Claude, &scripts.dir);
    scripts.tools().run_job(r, &AtomicBool::new(false), |_| {}).unwrap();
    assert!(read(&scripts, "env").lines().any(|l| l == "GIT_OPTIONAL_LOCKS=0"));
}

#[test]
fn claude_passes_the_read_only_tool_policy_and_never_a_bypass() {
    let scripts = Scripts::new();
    claude(&scripts, RESULT, "", "");
    let tools = scripts.tools();
    let argv = |policy, model: Option<&str>, effort: Option<&str>, schema| {
        let mut r = request(Harness::Claude, &scripts.dir);
        r.policy = policy;
        r.model = model.map(Into::into);
        r.effort = effort.map(Into::into);
        r.schema = schema;
        tools.run_job(r, &AtomicBool::new(false), |_| {}).unwrap();
        // The session closes after the answer: wait for the script to have written argv.
        std::thread::sleep(Duration::from_millis(50));
        read(&scripts, "argv")
            .lines()
            .map(String::from)
            .collect::<Vec<_>>()
    };
    let args = argv(
        Policy::ReadOnly,
        Some("sonnet"),
        None,
        Some(json!({"type": "object"})),
    );
    let value = |flag: &str| {
        let at = args
            .iter()
            .position(|a| a == flag)
            .unwrap_or_else(|| panic!("{flag} in {args:?}"));
        args[at + 1].clone()
    };
    for flag in [
        "-p",
        "--verbose",
        "--no-session-persistence",
        "--strict-mcp-config",
    ] {
        assert!(args.iter().any(|a| a == flag), "{flag} in {args:?}");
    }
    assert_eq!(value("--input-format"), "stream-json");
    assert_eq!(value("--output-format"), "stream-json");
    assert_eq!(value("--json-schema"), r#"{"type":"object"}"#);
    assert_eq!(value("--model"), "sonnet");
    assert!(!args.iter().any(|a| a == "--effort"));
    assert_eq!(value("--permission-mode"), "dontAsk");
    assert_eq!(value("--tools"), "Agent,Bash,Read,Glob,Grep");
    // No user, project or local settings, so no allow rule, hook or plugin of theirs.
    assert_eq!(value("--setting-sources"), "");
    assert_eq!(
        serde_json::from_str::<Value>(&value("--settings")).unwrap(),
        json!({"disableAllHooks": true})
    );
    assert!(value("--append-system-prompt").starts_with("Shell access in this session is limited"));
    let allowed = value("--allowedTools");
    let allowed: Vec<&str> = allowed.split(',').collect();
    assert_eq!(allowed[..4], ["Agent", "Read", "Glob", "Grep"]);
    assert!(
        allowed[4..].iter().all(|a| a.starts_with("Bash(git ")),
        "{allowed:?}"
    );
    for read_only in [
        "status",
        "diff",
        "log",
        "show",
        "blame",
        "merge-base",
        "rev-parse",
        "ls-files",
        "ls-tree",
    ] {
        assert!(
            allowed.contains(&format!("Bash(git {read_only}:*)").as_str()),
            "{read_only}"
        );
    }
    let denied = value("--disallowedTools");
    for tool in [
        "Edit",
        "Write",
        "NotebookEdit",
        "WebFetch",
        "WebSearch",
        "Bash(curl:*)",
        "Bash(wget:*)",
        "Bash(sh:*)",
        "Bash(bash:*)",
        "Bash(python3:*)",
        "Bash(git -c *)",
        "Bash(gh api *)",
        "Bash(git * --no-index*)",
        "Bash(git -C *)",
        "Read(~/.claude/.credentials.json)",
        "Read(~/.claude.json)",
        "Read(~/.codex/**)",
        "Read(~/.ssh/**)",
        "Read(~/.config/gh/**)",
        "Read(~/.aws/**)",
        "Read(~/.netrc)",
    ] {
        assert!(denied.split(',').any(|d| d == tool), "{tool} in {denied}");
    }
    let bypass = |args: &[String]| {
        args.iter().any(|a| {
            a.contains("dangerously")
                || a.contains("bypassPermissions")
                || a.contains("yolo")
                || a == "acceptEdits"
                || a == "--permission-prompt-tool"
        })
    };
    assert!(!bypass(&args), "{args:?}");

    let pr = argv(Policy::ReadOnlyPr, None, Some("high"), None);
    assert!(!bypass(&pr));
    let at = pr.iter().position(|a| a == "--allowedTools").unwrap();
    assert!(
        pr[at + 1].ends_with(",Bash(gh pr view:*),Bash(gh pr diff:*)"),
        "{}",
        pr[at + 1]
    );
    assert!(
        !args.iter().any(|a| a.contains("gh pr")),
        "ReadOnly allows no gh"
    );
    assert!(!pr.iter().any(|a| a == "--model" || a == "--json-schema"));
    let at = pr.iter().position(|a| a == "--effort").unwrap();
    assert_eq!(pr[at + 1], "high");
}

#[test]
fn claude_text_only_result_has_no_structured_answer() {
    let scripts = Scripts::new();
    let text = r#"printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"```json\n{\"title\": \"T\",}\n```"}'"#;
    claude(&scripts, text, "", "");
    let got = scripts
        .tools()
        .run_job(
            request(Harness::Claude, &scripts.dir),
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
    assert_eq!(got.structured, None);
    assert_eq!(got.text, "```json\n{\"title\": \"T\",}\n```");
}

#[test]
fn claude_takes_another_turn_in_the_same_session() {
    let scripts = Scripts::new();
    claude(
        &scripts,
        r#"n=$(grep -c '"type":"user"' "$HOME/stdin")
echo "{\"type\":\"result\",\"is_error\":false,\"result\":\"turn $n\",\"structured_output\":{\"turn\":$n}}""#,
        "",
        "",
    );
    let job = scripts
        .tools()
        .start_job(request(Harness::Claude, &scripts.dir))
        .unwrap();
    let first = until_answer(&job);
    assert_eq!(results(&first)[0].structured, Some(json!({"turn": 1})));
    job.send("  And the tests?  \n").unwrap();
    let second = until_answer(&job);
    assert_eq!(results(&second)[0].text, "turn 2");
    job.close();
    assert_eq!(events(&job), []);
    let lines: Vec<Value> = read(&scripts, "stdin")
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1]["message"]["content"], "  And the tests?  \n");
    assert!(job.send("after close").is_err());
}

#[test]
fn a_repeated_result_line_adds_nothing() {
    let scripts = Scripts::new();
    claude(&scripts, &format!("{RESULT}\n{RESULT}\n{RESULT}"), "", "");
    // A limit too large for the clock is no limit, not a crash.
    let mut r = request(Harness::Claude, &scripts.dir);
    r.limit_secs = u64::MAX;
    let job = scripts.tools().start_job(r).unwrap();
    assert_eq!(results(&until_answer(&job)).len(), 1);
    job.close();
    assert_eq!(events(&job), []);
}

#[test]
fn send_waits_for_the_running_turn() {
    let scripts = Scripts::new();
    claude(&scripts, TOOL_USE, "", "");
    let job = scripts
        .tools()
        .start_job(request(Harness::Claude, &scripts.dir))
        .unwrap();
    assert!(job.send("too soon").is_err());
}

#[test]
fn cancel_interrupts_kills_the_group_and_drops_the_late_result() {
    let scripts = Scripts::new();
    // The turn starts a grandchild and never answers. The interrupt brings a late answer, and
    // after its input closes the tool hangs on, so only a kill ends it.
    claude(
        &scripts,
        &format!("{TOOL_USE}\nsleep 60 &\necho $! > \"$HOME/grandchild\""),
        RESULT,
        "trap '' INT TERM HUP\nsleep 60",
    );
    let job = scripts
        .tools()
        .start_job(request(Harness::Claude, &scripts.dir))
        .unwrap();
    assert!(matches!(job.next(WAIT), Some(JobEvent::Progress(_))));
    let start = Instant::now();
    job.cancel();
    job.cancel();
    assert_eq!(events(&job), []);
    let took = start.elapsed();
    assert!(
        took >= Duration::from_millis(1900) && took < Duration::from_secs(5),
        "{took:?}"
    );
    let stdin = read(&scripts, "stdin");
    assert!(stdin.contains(r#""subtype":"interrupt""#), "{stdin}");
    assert!(gone(&read(&scripts, "pid")));
    assert!(gone(&read(&scripts, "grandchild")));
    assert_eq!(job.next(Duration::ZERO), Some(JobEvent::Finished));
    assert!(job.send("more").is_err());
}

#[test]
fn cancel_of_a_tool_that_exits_needs_no_kill() {
    let scripts = Scripts::new();
    claude(&scripts, TOOL_USE, RESULT, "");
    let job = scripts
        .tools()
        .start_job(request(Harness::Claude, &scripts.dir))
        .unwrap();
    assert!(matches!(job.next(WAIT), Some(JobEvent::Progress(_))));
    let start = Instant::now();
    job.cancel();
    assert_eq!(events(&job), []);
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn dropping_a_job_stops_its_process() {
    let scripts = Scripts::new();
    claude(&scripts, TOOL_USE, "", "");
    let job = scripts
        .tools()
        .start_job(request(Harness::Claude, &scripts.dir))
        .unwrap();
    assert!(matches!(job.next(WAIT), Some(JobEvent::Progress(_))));
    let pid = read(&scripts, "pid");
    drop(job);
    let start = Instant::now();
    while alive(&pid) && start.elapsed() < WAIT {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive(&pid));
}

#[test]
fn a_non_zero_exit_after_the_result_is_no_error() {
    let scripts = Scripts::new();
    claude(&scripts, &format!("{RESULT}\nexit 3"), "", "");
    let job = scripts
        .tools()
        .start_job(request(Harness::Claude, &scripts.dir))
        .unwrap();
    let got = events(&job);
    assert_eq!(results(&got).len(), 1);
    assert_eq!(kind(&got), None);
}

#[test]
fn a_non_zero_exit_without_a_result_fails() {
    let scripts = Scripts::new();
    claude(&scripts, "echo 'segfault in module' >&2\nexit 2", "", "");
    let job = scripts
        .tools()
        .start_job(request(Harness::Claude, &scripts.dir))
        .unwrap();
    let got = events(&job);
    assert_eq!(kind(&got), Some(JobErrorKind::Failed));
    let JobEvent::Error(e) = &got[0] else {
        panic!("{got:?}")
    };
    assert_eq!(e.message, "Claude Code stopped with an error.");
}

#[test]
fn an_exit_without_an_answer_is_invalid_output() {
    for turn in [
        // Malformed and unrelated lines, then a clean exit.
        "echo 'not json'\necho '{\"type\":\"result\"'\necho '[]'\necho '{}'\nexit 0",
        // A result with nothing in it.
        r#"echo '{"type":"result","is_error":false,"result":"  "}'"#,
        r#"echo '{"type":"result","is_error":true,"subtype":"error_max_structured_output_retries"}'"#,
    ] {
        let scripts = Scripts::new();
        claude(&scripts, turn, "", "");
        let got = scripts.tools().run_job(
            request(Harness::Claude, &scripts.dir),
            &AtomicBool::new(false),
            |_| {},
        );
        assert_eq!(got.unwrap_err().kind, JobErrorKind::InvalidOutput, "{turn}");
    }
}

#[test]
fn a_line_over_eight_megabytes_is_invalid_output() {
    let scripts = Scripts::new();
    claude(
        &scripts,
        &format!("head -c 9000000 /dev/zero | tr '\\0' a\necho\n{RESULT}"),
        "",
        "",
    );
    let got = scripts.tools().run_job(
        request(Harness::Claude, &scripts.dir),
        &AtomicBool::new(false),
        |_| {},
    );
    assert_eq!(got.unwrap_err().kind, JobErrorKind::InvalidOutput);
}

#[test]
fn sign_in_and_limit_errors_are_named() {
    for (turn, expected) in [
        (
            r#"echo '{"type":"result","is_error":true,"subtype":"success","result":"Not logged in · Please run /login"}'
exit 1"#,
            JobErrorKind::SignedOut,
        ),
        (
            "echo 'API Error: 401 {\"error\":\"unauthorized\"}' >&2\nexit 1",
            JobErrorKind::SignedOut,
        ),
        (
            r#"echo '{"type":"result","is_error":true,"subtype":"success","result":"API Error: 529 Overloaded","api_error_status":529}'"#,
            JobErrorKind::Limited,
        ),
        (
            "echo 'You have hit your usage limit' >&2\nexit 1",
            JobErrorKind::Limited,
        ),
        (
            r#"echo '{"type":"result","is_error":true,"subtype":"error_during_execution","result":"Tool loop"}'"#,
            JobErrorKind::Failed,
        ),
    ] {
        let scripts = Scripts::new();
        claude(&scripts, turn, "", "");
        let e = scripts
            .tools()
            .run_job(
                request(Harness::Claude, &scripts.dir),
                &AtomicBool::new(false),
                |_| {},
            )
            .unwrap_err();
        assert_eq!(e.kind, expected, "{turn}");
        assert!(!e.message.contains("API Error"), "{}", e.message);
        if expected == JobErrorKind::Failed {
            assert_eq!(
                e.message,
                "Claude Code stopped with an error: \u{201c}Tool loop\u{201d}"
            );
        }
    }
}

#[test]
fn the_limit_stops_the_job() {
    let scripts = Scripts::new();
    claude(
        &scripts,
        &format!("{TOOL_USE}\nsleep 60 &\necho $! > \"$HOME/grandchild\""),
        RESULT,
        "",
    );
    let mut r = request(Harness::Claude, &scripts.dir);
    r.limit_secs = 1;
    let start = Instant::now();
    let job = scripts.tools().start_job(r).unwrap();
    let got = events(&job);
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(progress_lines(&got).len(), 2);
    assert_eq!(
        got.last(),
        Some(&JobEvent::Error(JobError {
            kind: JobErrorKind::TimedOut,
            message: "Claude Code took longer than 1 second and was stopped.".into()
        }))
    );
    assert!(results(&got).is_empty());
    assert!(gone(&read(&scripts, "pid")));
    assert!(gone(&read(&scripts, "grandchild")));
}

#[test]
fn the_limit_names_minutes() {
    assert_eq!(
        timed_out(Harness::Codex, 20 * 60).message,
        "Codex took longer than 20 minutes and was stopped."
    );
    assert_eq!(
        timed_out(Harness::Claude, 90).message,
        "Claude Code took longer than 90 seconds and was stopped."
    );
}

#[test]
fn a_missing_tool_or_checkout_never_starts() {
    let scripts = Scripts::new();
    let e = scripts
        .tools()
        .start_job(request(Harness::Claude, &scripts.dir))
        .err()
        .unwrap();
    assert_eq!(e.kind, JobErrorKind::NotInstalled);
    assert_eq!(
        e.message,
        "Claude Code is not installed. Install it and make sure claude is on your PATH, then try again."
    );
    claude(&scripts, RESULT, "", "");
    for cwd in [
        "relative/dir",
        "/nonexistent/slice-checkout",
        "/etc/hostname",
    ] {
        let e = scripts
            .tools()
            .start_job(request(Harness::Claude, Path::new(cwd)))
            .err()
            .unwrap();
        assert_eq!(e.kind, JobErrorKind::Failed, "{cwd}");
    }
    for bad in ["--dangerously-skip-permissions", "", "a b", "x\ny"] {
        let mut r = request(Harness::Claude, &scripts.dir);
        r.model = Some(bad.into());
        assert_eq!(
            scripts.tools().start_job(r).err().unwrap().kind,
            JobErrorKind::Failed,
            "{bad:?}"
        );
    }
    assert_eq!(read(&scripts, "argv"), "", "nothing ran");
}

#[test]
fn run_job_reports_progress_and_stops_on_cancel() {
    let scripts = Scripts::new();
    claude(
        &scripts,
        &format!("{TOOL_USE}\nsleep 0.3\n{RESULT}"),
        "",
        "",
    );
    let mut seen = Vec::new();
    let out = scripts
        .tools()
        .run_job(
            request(Harness::Claude, &scripts.dir),
            &AtomicBool::new(false),
            |p| seen.push(p.to_owned()),
        )
        .unwrap();
    assert_eq!(seen, ["Read: src/auth.rs", "Bash: git log --oneline"]);
    assert_eq!(out.structured, Some(json!({"title": "T"})));

    // A tool that ignores its closed input: cancel returns once the kill has ended it.
    let scripts = Scripts::new();
    claude(&scripts, TOOL_USE, "", "trap '' INT TERM HUP\nsleep 60");
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    let e = scripts
        .tools()
        .run_job(request(Harness::Claude, &scripts.dir), &cancel, |_| {
            cancel.store(true, Ordering::Release)
        })
        .unwrap_err();
    assert_eq!(e.kind, JobErrorKind::Cancelled);
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );
    assert!(!alive(&read(&scripts, "pid")), "gone when run_job returns");
    let pre = AtomicBool::new(true);
    let e = scripts
        .tools()
        .run_job(request(Harness::Claude, &scripts.dir), &pre, |_| {})
        .unwrap_err();
    assert_eq!(e.kind, JobErrorKind::Cancelled);
}

#[test]
fn claude_permission_prompts_are_refused() {
    let scripts = Scripts::new();
    claude(
        &scripts,
        &format!(
            "echo '{{\"type\":\"control_request\",\"request_id\":\"p1\",\"request\":{{\"subtype\":\"can_use_tool\",\"tool_name\":\"Write\"}}}}'\nIFS= read -r answer\nprintf '%s\\n' \"$answer\" > \"$HOME/answer\"\n{RESULT}"
        ),
        "",
        "",
    );
    scripts
        .tools()
        .run_job(
            request(Harness::Claude, &scripts.dir),
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
    let answer: Value = serde_json::from_str(&read(&scripts, "answer")).unwrap();
    assert_eq!(answer["type"], "control_response");
    assert_eq!(answer["response"]["request_id"], "p1");
    assert_eq!(answer["response"]["response"]["behavior"], "deny");
}

#[test]
fn codex_streams_progress_then_the_structured_result() {
    let scripts = Scripts::new();
    codex(
        &scripts,
        &format!("{CODEX_READ}\n{}", codex_answer(r#"{"title":"T"}"#)),
    );
    let mut r = request(Harness::Codex, &scripts.dir);
    r.model = Some("gpt-5".into());
    r.effort = Some("high".into());
    let job = scripts.tools().start_job(r).unwrap();
    let got = until_answer(&job);
    assert_eq!(
        progress_lines(&got),
        ["Read: src/auth.rs", "Bash: git log --oneline"]
    );
    assert_eq!(
        results(&got),
        [&JobOutput {
            structured: Some(json!({"title": "T"})),
            text: r#"{"title":"T"}"#.into(),
            usage: None,
        }]
    );
    job.close();
    assert_eq!(events(&job), []);
    assert_eq!(
        read(&scripts, "argv"),
        "app-server\n--disable\napps\n--disable\nplugins\n--disable\nhooks\n--disable\nbrowser_use\n--disable\ncomputer_use\n--disable\nimage_generation\n"
    );
    assert_eq!(read(&scripts, "cwd").trim(), scripts.dir.to_str().unwrap());
    let sent: Vec<Value> = read(&scripts, "stdin")
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(sent[0]["method"], "initialize");
    assert_eq!(sent[1], json!({"method": "initialized"}));
    assert_eq!(
        sent[2],
        json!({"id": 3, "method": "config/read", "params": {"cwd": scripts.dir}})
    );
    // Every MCP server the config names is off, and web search with them.
    assert_eq!(
        sent[3]["params"],
        json!({"cwd": scripts.dir, "sandbox": "read-only", "approvalPolicy": "never",
            "ephemeral": true, "model": "gpt-5", "config": {"web_search": "disabled",
            "mcp_servers": {"docs": {"enabled": false}, "my server": {"enabled": false}}}})
    );
    assert_eq!(
        sent[4]["params"],
        json!({"threadId": "th", "input": [{"type": "text", "text": "Write the guide."}],
            "approvalPolicy": "never", "sandboxPolicy": {"type": "readOnly", "networkAccess": false},
            "outputSchema": {"type": "object"}, "effort": "high"})
    );
    assert_eq!(sent.len(), 5);
}

#[test]
fn codex_text_only_and_near_json_answers() {
    let scripts = Scripts::new();
    codex(&scripts, &codex_answer("```json\n{\"title\": \"T\",}\n```"));
    let out = scripts
        .tools()
        .run_job(
            request(Harness::Codex, &scripts.dir),
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
    assert_eq!(
        out,
        JobOutput {
            structured: None,
            text: "```json\n{\"title\": \"T\",}\n```".into(),
            usage: None,
        }
    );

    codex(&scripts, &codex_answer(r#"{"title":"T"}"#));
    let mut r = request(Harness::Codex, &scripts.dir);
    r.schema = None;
    let out = scripts
        .tools()
        .run_job(r, &AtomicBool::new(false), |_| {})
        .unwrap();
    assert_eq!(out.structured, None, "no schema, no structured answer");
    assert_eq!(out.text, r#"{"title":"T"}"#);
}

#[test]
fn codex_prefers_the_final_answer_over_commentary() {
    let scripts = Scripts::new();
    let commentary = json!({"method": "item/completed", "params": {"threadId": "th",
        "item": {"type": "agentMessage", "phase": "commentary", "text": "Looking."}}});
    let after = json!({"method": "item/completed", "params": {"threadId": "th",
        "item": {"type": "agentMessage", "phase": "commentary", "text": "Done."}}});
    let answer = codex_answer(r#"{"title":"T"}"#);
    let (final_item, completed) = answer.split_once('\n').unwrap();
    codex(
        &scripts,
        &format!("echo '{commentary}'\n{final_item}\necho '{after}'\n{completed}"),
    );
    let out = scripts
        .tools()
        .run_job(
            request(Harness::Codex, &scripts.dir),
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
    assert_eq!(out.text, r#"{"title":"T"}"#);
}

#[test]
fn codex_takes_another_turn_in_the_same_thread() {
    let scripts = Scripts::new();
    codex(&scripts, &codex_answer("answer"));
    let job = scripts
        .tools()
        .start_job(request(Harness::Codex, &scripts.dir))
        .unwrap();
    assert_eq!(results(&until_answer(&job))[0].text, "answer");
    job.send("Next?").unwrap();
    assert_eq!(results(&until_answer(&job))[0].text, "answer");
    job.close();
    assert_eq!(events(&job), []);
    let turns: Vec<Value> = read(&scripts, "stdin")
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|m| m["method"] == "turn/start")
        .collect();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1]["params"]["input"][0]["text"], "Next?");
    assert_eq!(turns[1]["params"]["threadId"], "th");
}

#[test]
fn codex_cancel_interrupts_the_turn_and_drops_its_answer() {
    let scripts = Scripts::new();
    codex(&scripts, CODEX_READ);
    let job = scripts
        .tools()
        .start_job(request(Harness::Codex, &scripts.dir))
        .unwrap();
    assert!(matches!(job.next(WAIT), Some(JobEvent::Progress(_))));
    let start = Instant::now();
    job.cancel();
    assert_eq!(events(&job), []);
    assert!(start.elapsed() < Duration::from_secs(3));
    let interrupt = read(&scripts, "stdin")
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|m| m["method"] == "turn/interrupt")
        .unwrap();
    assert_eq!(
        interrupt["params"],
        json!({"threadId": "th", "turnId": "tu4"})
    );
    assert!(gone(&read(&scripts, "pid")));
}

#[test]
fn codex_declines_every_approval() {
    let scripts = Scripts::new();
    let requests = [
        r#"{"id":"a1","method":"item/commandExecution/requestApproval","params":{"threadId":"th"}}"#,
        r#"{"id":"a2","method":"item/fileChange/requestApproval","params":{"threadId":"th"}}"#,
        r#"{"id":"a3","method":"execCommandApproval","params":{}}"#,
        r#"{"id":"a4","method":"account/chatgptAuthTokens/refresh","params":{}}"#,
    ];
    let mut turn = String::new();
    for (i, r) in requests.iter().enumerate() {
        turn +=
            &format!("echo '{r}'\nIFS= read -r a\nprintf '%s\\n' \"$a\" > \"$HOME/answer{i}\"\n");
    }
    turn += &codex_answer("ok");
    codex(&scripts, &turn);
    scripts
        .tools()
        .run_job(
            request(Harness::Codex, &scripts.dir),
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
    let answer = |i: usize| -> Value {
        serde_json::from_str(&read(&scripts, &format!("answer{i}"))).unwrap()
    };
    assert_eq!(
        answer(0),
        json!({"id": "a1", "result": {"decision": "decline"}})
    );
    assert_eq!(
        answer(1),
        json!({"id": "a2", "result": {"decision": "decline"}})
    );
    assert_eq!(
        answer(2),
        json!({"id": "a3", "result": {"decision": "denied"}})
    );
    assert_eq!(answer(3)["id"], "a4");
    assert_eq!(answer(3)["error"]["code"], -32601);
}

#[test]
fn codex_errors_are_named() {
    let failed = |info: &str, message: &str| {
        format!(
            "echo '{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"th\",\"turn\":{{\"id\":\"t\",\"status\":\"failed\",\"error\":{{\"message\":\"{message}\",\"codexErrorInfo\":{info}}}}}}}}}'"
        )
    };
    for (turn, expected) in [
        (failed(r#""usageLimitExceeded""#, "You hit your usage limit."), JobErrorKind::Limited),
        (failed(r#"{"httpConnectionFailed":{"httpStatusCode":429}}"#, "busy"), JobErrorKind::Limited),
        (failed(r#""unauthorized""#, "Sign in again."), JobErrorKind::SignedOut),
        (failed("null", "stream disconnected"), JobErrorKind::Failed),
        (
            r#"echo '{"method":"error","params":{"threadId":"th","willRetry":false,"error":{"message":"Quota exceeded."}}}'
echo '{"method":"turn/completed","params":{"threadId":"th","turn":{"id":"t","status":"failed"}}}'"#
                .into(),
            JobErrorKind::Limited,
        ),
        (r#"echo '{"method":"turn/completed","params":{"threadId":"th","turn":{"id":"t","status":"completed"}}}'"#.into(), JobErrorKind::InvalidOutput),
        ("exit 0".into(), JobErrorKind::InvalidOutput),
        ("echo 'Error: Not logged in' >&2\nexit 1".into(), JobErrorKind::SignedOut),
    ] {
        let scripts = Scripts::new();
        codex(&scripts, &turn);
        let e = scripts
            .tools()
            .run_job(request(Harness::Codex, &scripts.dir), &AtomicBool::new(false), |_| {})
            .unwrap_err();
        assert_eq!(e.kind, expected, "{turn}");
    }
}

#[test]
fn codex_request_errors_end_the_session() {
    let scripts = Scripts::new();
    scripts.script(
        "codex",
        r#"IFS= read -r line
echo '{"id":1,"error":{"code":-32000,"message":"Not logged in. Run codex login."}}'
IFS= read -r line || true"#,
    );
    let e = scripts
        .tools()
        .run_job(
            request(Harness::Codex, &scripts.dir),
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap_err();
    assert_eq!(e.kind, JobErrorKind::SignedOut);
    assert_eq!(
        e.message,
        "Codex is not signed in. Sign in to Codex, then try again."
    );
}

#[test]
fn progress_lines_are_one_clean_line() {
    assert_eq!(
        progress("Read", Some("/repo/src/a.rs"), "/repo"),
        "Read: src/a.rs"
    );
    assert_eq!(
        progress("Read", Some("/repository/a.rs"), "/repo"),
        "Read: /repository/a.rs"
    );
    assert_eq!(progress("Glob", Some("  "), "/repo"), "Glob");
    assert_eq!(
        progress(
            "Bash",
            Some("git log\n--oneline\u{202e}\u{1b}[31m  x\u{200b}y"),
            "/repo"
        ),
        "Bash: git log --oneline [31m xy"
    );
    let long = progress("Bash", Some(&"é".repeat(500)), "/repo");
    assert_eq!(long.chars().count(), 120);
    assert!(long.starts_with("Bash: é"));
    assert_eq!(clean("\n\t a  b \r\n", 120), "a b");
    assert_eq!(clean("", 120), "");
}

#[test]
fn quoted_reasons_never_carry_secrets() {
    let e = error(
        Harness::Codex,
        JobErrorKind::Failed,
        Some("bad token sk-abc"),
    );
    assert_eq!(e.message, "Codex stopped with an error.");
    let e = error(Harness::Codex, JobErrorKind::Failed, Some(&"x".repeat(500)));
    assert!(e.message.chars().count() < 160);
}

#[test]
fn quoted_reasons_are_plain_words_only() {
    let quoted = |reason: &str| {
        let message = error(Harness::Claude, JobErrorKind::Failed, Some(reason)).message;
        message != "Claude Code stopped with an error."
    };
    for plain in [
        "Tool loop",
        "The model's context window is full (try a shorter prompt).",
        "Could not reach api.example.com: connection refused",
        "  padded\n reason  ",
    ] {
        assert!(quoted(plain), "{plain:?}");
    }
    for secret in [
        "ghp_0123456789abcdefghijABCDEFGHIJ012345 rejected",
        "github_pat_11ABCDEFG0123456789_abcdefghij",
        "Bad JWT eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abc",
        "xoxb-1234567890-1234567890-abcdefghijklmnop",
        "AKIAIOSFODNN7EXAMPLE was refused",
        "Failed to fetch https://user:hunter2@example.com/repo",
        "secret: {\"value\": 1}",
        "line <b>markup</b>",
        "",
        "   ",
    ] {
        assert!(!quoted(secret), "{secret:?}");
    }
}

#[test]
fn a_zero_limit_never_starts() {
    let scripts = Scripts::new();
    claude(&scripts, RESULT, "", "");
    let mut r = request(Harness::Claude, &scripts.dir);
    r.limit_secs = 0;
    let e = scripts.tools().start_job(r).err().unwrap();
    assert_eq!(e.kind, JobErrorKind::Failed);
    assert_eq!(read(&scripts, "argv"), "", "nothing ran");
}

#[test]
fn claude_error_kinds_come_from_the_api_status_first() {
    for (status, text, expected) in [
        (
            429,
            "Request failed: authentication header present",
            JobErrorKind::Limited,
        ),
        (
            401,
            "We hit a rate limit while refreshing",
            JobErrorKind::SignedOut,
        ),
        (403, "Forbidden", JobErrorKind::SignedOut),
        (529, "Unauthorized retry budget", JobErrorKind::Limited),
        // No kind in the status: the text decides.
        (500, "Overloaded", JobErrorKind::Limited),
        (400, "Bad request", JobErrorKind::Failed),
    ] {
        let scripts = Scripts::new();
        let line = json!({"type": "result", "is_error": true, "subtype": "success",
            "result": text, "api_error_status": status});
        claude(&scripts, &format!("printf '%s\\n' '{line}'"), "", "");
        let e = scripts
            .tools()
            .run_job(
                request(Harness::Claude, &scripts.dir),
                &AtomicBool::new(false),
                |_| {},
            )
            .unwrap_err();
        assert_eq!(e.kind, expected, "{status} {text}");
    }
}

#[test]
fn claude_denies_credential_folders_where_the_environment_moves_them() {
    let r = request(Harness::Claude, Path::new("/repo"));
    let denied = |env: &[(&str, &str)]| {
        let args = claude::args(&r, |var| {
            env.iter()
                .find(|(k, _)| *k == var)
                .map(|(_, v)| v.to_string())
        })
        .unwrap();
        let at = args.iter().position(|a| a == "--disallowedTools").unwrap();
        args[at + 1]
            .split(',')
            .map(String::from)
            .collect::<Vec<_>>()
    };
    let base = denied(&[]);
    assert!(base.contains(&"Read(~/.codex/**)".to_owned()));
    let moved = denied(&[
        ("CLAUDE_CONFIG_DIR", "/home/u/.local/state/claude/"),
        ("CODEX_HOME", "/srv/my codex"),
        ("GH_CONFIG_DIR", "/etc/gh"),
    ]);
    for rule in [
        "Read(//home/u/.local/state/claude/.credentials.json)",
        "Read(//home/u/.local/state/claude/.claude.json)",
        "Read(//srv/my codex/**)",
        "Read(//etc/gh/**)",
    ] {
        assert!(moved.contains(&rule.to_owned()), "{rule} in {moved:?}");
    }
    assert_eq!(moved.len(), base.len() + 4);
    // Relative or empty values add no absolute-path rule.
    for dir in ["relative/codex", ""] {
        assert_eq!(denied(&[("CODEX_HOME", dir)]), base, "{dir:?}");
    }
    // An absolute path that cannot be safely written as a permission rule refuses the job.
    for dir in [
        "/a,Bash(rm:*)",
        "/x)",
        "/*",
        "/srv/my codex[1]",
        "/srv/my codex?",
    ] {
        assert!(
            claude::args(&r, |var| (var == "CODEX_HOME").then(|| dir.to_owned())).is_err(),
            "{dir:?}"
        );
    }
}

#[test]
fn codex_without_its_config_never_starts_a_thread() {
    for answer in [
        r#"{"id":3,"result":{}}"#,
        r#"{"id":3,"error":{"code":-32601,"message":"Unknown method"}}"#,
    ] {
        let scripts = Scripts::new();
        scripts.script(
            "codex",
            &format!(
                r#"while IFS= read -r line; do
  printf '%s\n' "$line" >> "$HOME/stdin"
  case "$line" in
    *'"method":"initialize"'*) echo '{{"id":1,"result":{{}}}}' ;;
    *'"method":"config/read"'*) echo '{answer}' ;;
  esac
done"#
            ),
        );
        let e = scripts
            .tools()
            .run_job(
                request(Harness::Codex, &scripts.dir),
                &AtomicBool::new(false),
                |_| {},
            )
            .unwrap_err();
        assert!(
            matches!(e.kind, JobErrorKind::InvalidOutput | JobErrorKind::Failed),
            "{e:?}"
        );
        assert!(
            !read(&scripts, "stdin").contains("thread/start"),
            "{answer}"
        );
    }
}

/// Kills, when dropped, the process whose pid the file holds: one the job could not reach.
struct KillOnDrop(std::path::PathBuf);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Ok(pid) = fs::read_to_string(&self.0) {
            let _ = std::process::Command::new("kill")
                .args(["-9", pid.trim()])
                .status();
        }
    }
}

#[test]
fn a_process_in_its_own_session_holding_output_never_delays_finished() {
    // The turn leaves a process in a session of its own (out of the group's reach) that
    // holds stdout open.
    let setsid = "setsid sh -c 'echo $$ > \"$HOME/setsid\"; exec sleep 30' &\nwhile [ ! -s \"$HOME/setsid\" ]; do sleep 0.01; done";
    // On cancel, and the tool ignores its closed input: killed after the grace.
    let scripts = Scripts::new();
    let _setsid = KillOnDrop(scripts.dir.join("setsid"));
    claude(
        &scripts,
        &format!("{TOOL_USE}\n{setsid}"),
        "",
        "trap '' INT TERM HUP\nsleep 60",
    );
    let job = scripts
        .tools()
        .start_job(request(Harness::Claude, &scripts.dir))
        .unwrap();
    assert!(matches!(job.next(WAIT), Some(JobEvent::Progress(_))));
    let start = Instant::now();
    job.cancel();
    assert_eq!(events(&job), []);
    let took = start.elapsed();
    assert!(took < Duration::from_secs(4), "{took:?}");
    assert!(gone(&read(&scripts, "pid")));

    // After the answer, once the tool exits by itself.
    let scripts = Scripts::new();
    let _setsid = KillOnDrop(scripts.dir.join("setsid"));
    claude(&scripts, &format!("{setsid}\n{RESULT}"), "", "");
    let job = scripts
        .tools()
        .start_job(request(Harness::Claude, &scripts.dir))
        .unwrap();
    assert_eq!(results(&until_answer(&job)).len(), 1);
    let start = Instant::now();
    job.close();
    assert_eq!(events(&job), []);
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
}

/// Claude Code's rule match as the deny list relies on it: `Bash(cmd:*)` is a prefix, `*` any run of characters.
fn rule_matches(rule: &str, tool: &str, input: &str) -> bool {
    let Some(pattern) = rule
        .strip_prefix(tool)
        .and_then(|r| r.strip_prefix('('))
        .and_then(|r| r.strip_suffix(')'))
    else {
        return false;
    };
    let pattern = pattern
        .strip_suffix(":*")
        .map_or(pattern.to_owned(), |p| format!("{p}*"));
    fn glob(p: &[u8], s: &[u8]) -> bool {
        match p.split_first() {
            None => s.is_empty(),
            Some((b'*', rest)) => (0..=s.len()).any(|i| glob(rest, &s[i..])),
            Some((c, rest)) => s.first() == Some(c) && glob(rest, &s[1..]),
        }
    }
    glob(pattern.as_bytes(), input.as_bytes())
}

fn policy_rules(policy: Policy, flag: &str) -> Vec<String> {
    let mut r = request(Harness::Claude, Path::new("/repo"));
    r.policy = policy;
    let args = claude::args(&r, |_| None).unwrap();
    let at = args.iter().position(|a| a == flag).unwrap();
    args[at + 1].split(',').map(String::from).collect()
}

fn refused(policy: Policy, tool: &str, input: &str) -> bool {
    policy_rules(policy, "--disallowedTools")
        .iter()
        .any(|rule| rule_matches(rule, tool, input))
}

fn allowed(policy: Policy, tool: &str, input: &str) -> bool {
    policy_rules(policy.clone(), "--allowedTools")
        .iter()
        .any(|rule| rule == tool || rule_matches(rule, tool, input))
        && !refused(policy, tool, input)
}

#[test]
fn claude_refuses_git_and_gh_that_read_or_reach_outside_the_checkout() {
    for command in [
        "git blame -L1,1 --contents /etc/passwd -- README.md",
        "git blame --contents=/etc/passwd README.md",
        "git blame --contents /etc/hostname README.md",
        "git blame README.md --contents /etc/passwd",
        // Git takes any unique prefix of a long option.
        "git blame --cont /etc/passwd README.md",
    ] {
        assert!(!allowed(Policy::ReadOnlyPr, "Bash", command), "{command}");
    }
    for command in [
        "gh pr view --web 1",
        "gh pr view 1 --web",
        "gh pr view -w 1",
        "gh pr view 1 -w",
        "gh pr view 1 -cw",
        "gh pr view -R other/repo 1",
        "gh pr view 1 --repo other/repo",
        "gh pr view 1 --repo=other/repo",
        "gh pr view https://github.com/other/repo/pull/1",
        "gh pr view 1 https://evil.example/x",
        "gh pr diff --web 1",
        "gh pr diff 1 -w",
        "gh pr diff -R other/repo 1",
        "gh pr diff https://github.com/other/repo/pull/1",
    ] {
        assert!(!allowed(Policy::ReadOnlyPr, "Bash", command), "{command}");
    }
    // What a guide needs still runs.
    for command in [
        "git blame -L10,20 src/web-view.rs",
        "git diff HEAD",
        "git log --oneline -n 20",
        "git show HEAD:src/a.rs",
        "gh pr view 12",
        "gh pr view 12 --comments",
        "gh pr view 12 --json title,body",
        "gh pr diff 12",
        "gh pr diff 12 --name-only",
        "gh pr view fix-workflow",
    ] {
        assert!(allowed(Policy::ReadOnlyPr, "Bash", command), "{command}");
    }
}

#[test]
fn claude_refuses_reading_more_credentials_and_slices_own_settings() {
    for path in [
        "~/.config/slice/jev-key",
        "~/.config/slice/guide.json",
        "~/.git-credentials",
        "~/.gnupg/private-keys-v1.d/a.key",
        "~/.config/gcloud/credentials.db",
        "~/.docker/config.json",
        "~/.kube/config",
    ] {
        assert!(refused(Policy::ReadOnly, "Read", path), "{path}");
    }
    assert!(!refused(Policy::ReadOnly, "Read", "src/a.rs"));
}

#[test]
fn claude_denies_slices_settings_where_the_environment_moves_them() {
    let r = request(Harness::Claude, Path::new("/repo"));
    let args = claude::args(&r, |var| match var {
        "SLICE_CONFIG_DIR" => Some("/srv/slice".into()),
        "XDG_CONFIG_HOME" => Some("/home/u/cfg/".into()),
        _ => None,
    })
    .unwrap();
    let at = args.iter().position(|a| a == "--disallowedTools").unwrap();
    let denied: Vec<&str> = args[at + 1].split(',').collect();
    for rule in ["Read(//srv/slice/**)", "Read(//home/u/cfg/slice/**)"] {
        assert!(denied.contains(&rule), "{rule} in {denied:?}");
    }
}

#[test]
fn codex_answers_with_a_null_error_are_no_failure() {
    let scripts = Scripts::new();
    codex(&scripts, &codex_answer(r#"{"title":"T"}"#));
    let path = scripts.dir.join("codex");
    let script = fs::read_to_string(&path).unwrap();
    let with_null = script.replace(r#"\"result\":"#, r#"\"error\":null,\"result\":"#);
    assert_ne!(script, with_null);
    fs::write(&path, with_null).unwrap();
    let output = scripts
        .tools()
        .run_job(
            request(Harness::Codex, &scripts.dir),
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
    assert_eq!(output.structured, Some(json!({"title": "T"})));
}

#[test]
fn progress_lines_drop_invisible_characters() {
    assert_eq!(
        progress(
            "Read",
            Some(
                "a\u{e0041}\u{e0042}b\u{ad}c\u{180e}d\u{34f}e\u{fe0f}f\u{2064}g\u{3164}h\u{1d173}i\u{e0001}j"
            ),
            "/repo"
        ),
        "Read: abcdefghij"
    );
    assert_eq!(clean("a\u{2028}b\u{2029}c", 120), "abc");
}
