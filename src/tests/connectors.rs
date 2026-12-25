//! Connectors: command lines split and filled without a shell, sends to fake commands that
//! record their argv, stdin and folder, a fake terminal, the send log, and the settings page
//! and Send dialog headless. No real tool is ever run.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use rune::Runtime;
use slice_core::harness::Harness;

use super::{app, run};
use crate::connectors::expand::parse;
use crate::connectors::{
    self, Connector, Entry, Feedback, Item, Log, Mode, Opener, Outcome, Phase, Place, TEMPLATES,
    Values, check,
};
use crate::guide::Severity;
use crate::local::{Backend, Location};
use crate::remote::Host;
use crate::state::{Route, SettingsTab, State};

/// Everything a shell would act on, and more: it must reach the tool as one argument, unchanged.
const NASTY: &str = "Fix it; rm -rf / $(touch pwned) `id` && echo \"quoted\" 'single' \\ back\nsecond line\n  padded  ";

fn values(prompt: &str) -> Values {
    Values {
        prompt: prompt.into(),
        repo: "/home/kk/ledger".into(),
        branch: "kk/ledger".into(),
        pr: Some(12),
        session: Some("sess-1".into()),
    }
}

fn connector(command: &str, mode: Mode, session: Option<Harness>) -> Connector {
    Connector {
        id: "c1".into(),
        name: "Tool".into(),
        command: command.into(),
        mode,
        session,
    }
}

fn words(command: &str, v: &Values) -> Vec<String> {
    parse(command).unwrap().fill(v).unwrap().argv
}

// ---------------------------------------------------------------------------
// Expansion

#[test]
fn templates_expand_to_their_commands() {
    let v = values("the feedback");
    let claude = Connector::from_template(0);
    assert_eq!(
        (claude.name.as_str(), claude.mode, claude.session),
        ("Claude Code", Mode::Terminal, Some(Harness::Claude))
    );
    let e = check(&claude).unwrap().fill(&v).unwrap();
    assert_eq!(e.argv, ["claude", "--resume", "sess-1", "the feedback"]);
    assert_eq!(e.stdin, None);

    let codex = Connector::from_template(1);
    assert_eq!(
        check(&codex).unwrap().fill(&v).unwrap().argv,
        ["codex", "resume", "sess-1", "the feedback"]
    );

    let t3 = Connector::from_template(2);
    assert_eq!((t3.mode, t3.session), (Mode::Background, None));
    let e = check(&t3).unwrap().fill(&v).unwrap();
    assert_eq!(e.argv, ["wino", "thread", "start", "/home/kk/ledger", "-"]);
    assert_eq!(
        e.stdin.as_deref(),
        Some("the feedback"),
        "no {{prompt}}: the prompt goes on stdin"
    );

    let custom = Connector::from_template(TEMPLATES.len());
    assert!(
        custom.command.is_empty() && check(&custom).is_err(),
        "a custom connector starts empty"
    );
    assert_ne!(
        Connector::from_template(0).id,
        Connector::from_template(0).id,
        "every connector gets its own id"
    );
}

#[test]
fn a_placeholder_fills_inside_its_word_and_is_never_split_again() {
    let v = values(NASTY);
    assert_eq!(
        words("tool --message={prompt} {pr}", &v),
        ["tool".to_owned(), format!("--message={NASTY}"), "12".into()]
    );
    assert_eq!(words("tool \"{prompt}\"", &v), ["tool", NASTY]);
    assert_eq!(
        words("tool '{prompt}'", &v),
        ["tool", NASTY],
        "placeholders fill inside single quotes too"
    );
    assert_eq!(
        words("tool {repo}/bin {branch}", &v),
        ["tool", "/home/kk/ledger/bin", "kk/ledger"]
    );
    // A value that looks like a placeholder or a quote is only text.
    let v = Values {
        prompt: "{repo} 'x' \"y\"".into(),
        ..values("")
    };
    assert_eq!(words("tool {prompt}", &v), ["tool", "{repo} 'x' \"y\""]);
    // Empty and huge prompts are still one argument.
    assert_eq!(words("tool {prompt}", &values("")), ["tool", ""]);
    let huge = "x".repeat(200_000);
    assert_eq!(words("tool {prompt}", &values(&huge))[1].len(), 200_000);
}

#[test]
fn words_split_like_a_shell_would() {
    let v = values("p");
    assert_eq!(
        words("  a   b\tc\n d  ", &v),
        ["a", "b", "c", "d"],
        "padding and any whitespace separate words"
    );
    assert_eq!(
        words("a 'b c' \"d \\\"e\\\" \\\\f $g\" h\\ i '' x''y", &v),
        ["a", "b c", "d \"e\" \\f $g", "h i", "", "xy"]
    );
    assert_eq!(
        words("jq '{a: 1}' {x y} {", &v),
        ["jq", "{a: 1}", "{x", "y}", "{"],
        "a brace not around a name is text"
    );
    assert_eq!(words("say 'it'\"'\"'s'", &v), ["say", "it's"]);
}

#[test]
fn bad_command_lines_say_why() {
    let err = |command: &str, mode: Mode, session: Option<Harness>| {
        check(&connector(command, mode, session)).unwrap_err()
    };
    assert_eq!(
        err("tool 'open", Mode::Background, None),
        "A single quote isn't closed."
    );
    assert_eq!(
        err("tool \"open {prompt}", Mode::Background, None),
        "A double quote isn't closed."
    );
    assert!(
        err("tool {prmpt}", Mode::Background, None).starts_with("{prmpt} isn't a placeholder.")
    );
    assert_eq!(err("", Mode::Background, None), "Enter a command.");
    assert_eq!(err("   \n ", Mode::Background, None), "Enter a command.");
    assert_eq!(
        err("{prompt} x", Mode::Background, None),
        "The command has to start with a program, not {prompt}."
    );
    // A PR author picks the branch name, and a session id comes from a file: neither names the
    // program.
    assert_eq!(
        err("{branch} x {prompt}", Mode::Background, None),
        "The command has to start with a program, not {branch}."
    );
    assert_eq!(
        err(
            "tool-{session} {prompt}",
            Mode::Background,
            Some(Harness::Claude)
        ),
        "The command has to start with a program, not {session}."
    );
    assert!(
        err("tool --go", Mode::Terminal, None).starts_with("A terminal connector needs {prompt}")
    );
    assert_eq!(
        err("tool {session} {prompt}", Mode::Terminal, None),
        "Choose whose session {session} names."
    );
    assert!(
        check(&connector("tool --go", Mode::Background, None)).is_ok(),
        "background without {{prompt}} uses stdin"
    );
    assert!(check(&connector("{repo}/bin/tool {prompt}", Mode::Terminal, None)).is_ok());
}

#[test]
fn a_value_the_send_does_not_have_is_an_error() {
    let t = parse("tool {pr} {session}").unwrap();
    let v = Values {
        pr: None,
        ..values("p")
    };
    assert!(t.fill(&v).unwrap_err().contains("{pr}"));
    let v = Values {
        session: None,
        ..values("p")
    };
    assert!(t.fill(&v).unwrap_err().contains("{session}"));
}

#[test]
fn a_branch_that_looks_like_an_option_is_refused() {
    // check-ref-format allows `--upload-pack=x`; as an argument a tool would read it as an option.
    let t = parse("git fetch origin {branch}").unwrap();
    for branch in ["--upload-pack=touch PWNED", "-x"] {
        let v = Values {
            branch: branch.into(),
            ..values("p")
        };
        assert_eq!(
            t.fill(&v).unwrap_err(),
            format!("The branch {branch} starts with -, so it isn't sent as an argument.")
        );
    }
    let v = Values {
        branch: "kk/fix-x".into(),
        ..values("p")
    };
    assert_eq!(t.fill(&v).unwrap().argv[3], "kk/fix-x");
}

// ---------------------------------------------------------------------------
// Fakes

/// A temp folder that is removed when the test ends.
fn temp(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("slice-connectors-{name}-"))
        .tempdir()
        .unwrap()
}

/// An executable shell script at `dir/name`.
fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A fake tool that records its arguments (NUL-separated), folder and stdin in `out`.
fn recorder(dir: &Path, name: &str, out: &Path) -> PathBuf {
    let out = out.display();
    script(
        dir,
        name,
        &format!(
            "printf '%s\\0' \"$@\" > '{out}/argv'\npwd > '{out}/cwd'\ncat > '{out}/stdin'\necho \"thread t-42 started\"\n"
        ),
    )
}

fn argv(out: &Path) -> Vec<String> {
    let raw = fs::read_to_string(out.join("argv")).unwrap();
    raw.strip_suffix('\0')
        .unwrap_or(&raw)
        .split('\0')
        .map(str::to_owned)
        .collect()
}

/// Waits for `path` to be written (a terminal runs on its own).
fn wait_for(path: &Path) -> String {
    let start = Instant::now();
    loop {
        if let Ok(s) = fs::read_to_string(path)
            && !s.is_empty()
        {
            return s;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{} was never written",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn place(repo: &Path) -> Place {
    Place {
        location: Location::Local(repo.to_path_buf()),
        branch: "kk/ledger".into(),
        pr: Some(12),
    }
}

fn deliver(c: &Connector, place: &Place, prompt: &str, opener: &Opener) -> Outcome {
    connectors::deliver(
        c,
        place,
        prompt,
        opener,
        &Backend::Local,
        &AtomicBool::new(false),
    )
}

// ---------------------------------------------------------------------------
// Running

#[test]
fn the_t3_template_runs_in_the_background_with_the_prompt_on_stdin() {
    let (bin, repo) = (temp("bin"), temp("repo it's \"here\""));
    let wino = recorder(bin.path(), "wino", bin.path());
    let mut c = Connector::from_template(2);
    c.command = c.command.replacen("wino", &wino.display().to_string(), 1);
    let out = deliver(&c, &place(repo.path()), NASTY, &Opener::XdgTerminalExec);
    let Outcome::Sent { output } = out else {
        panic!("{out:?}")
    };
    assert_eq!(output.stdout, "thread t-42 started\n");
    let repo_path = repo.path().canonicalize().unwrap().display().to_string();
    assert_eq!(
        argv(bin.path()),
        ["thread", "start", &repo.path().display().to_string(), "-"]
    );
    assert_eq!(
        fs::read_to_string(bin.path().join("stdin")).unwrap(),
        NASTY,
        "the prompt, byte for byte"
    );
    assert_eq!(
        fs::read_to_string(bin.path().join("cwd")).unwrap().trim(),
        repo_path,
        "run in the repository"
    );
}

#[test]
fn a_failing_or_missing_command_fails_with_why_and_its_output() {
    let (bin, repo) = (temp("bin"), temp("repo"));
    let tool = script(
        bin.path(),
        "tool",
        "echo 'partial' ; echo 'no server running' >&2; exit 3\n",
    );
    let c = connector(
        &format!("{} {{prompt}}", tool.display()),
        Mode::Background,
        None,
    );
    let Outcome::Failed { reason, output } =
        deliver(&c, &place(repo.path()), "p", &Opener::XdgTerminalExec)
    else {
        panic!()
    };
    assert_eq!(reason, format!("{} exited with code 3.", tool.display()));
    let output = output.unwrap();
    assert_eq!(
        (output.code, output.stdout.as_str(), output.stderr.as_str()),
        (Some(3), "partial\n", "no server running\n")
    );

    let c = connector(
        "slice-no-such-tool-anywhere {prompt}",
        Mode::Background,
        None,
    );
    let out = deliver(&c, &place(repo.path()), "p", &Opener::XdgTerminalExec);
    assert_eq!(
        out,
        Outcome::Failed {
            reason: "slice-no-such-tool-anywhere was not found.".into(),
            output: None
        }
    );

    let c = connector("tool 'open", Mode::Background, None);
    assert_eq!(
        deliver(&c, &place(repo.path()), "p", &Opener::XdgTerminalExec),
        Outcome::Failed {
            reason: "A single quote isn't closed.".into(),
            output: None
        }
    );
}

#[test]
fn a_prompt_too_long_for_one_argument_says_to_use_stdin() {
    // 4 MiB is over Linux's limit for one argument (32 pages: 2 MiB with 64 KiB pages) and macOS's
    // 1 MiB for all arguments together.
    let (bin, repo) = (temp("bin"), temp("repo"));
    let tool = script(bin.path(), "tool", "exit 0\n");
    let huge = "x".repeat(4 << 20);
    let c = connector(
        &format!("{} {{prompt}}", tool.display()),
        Mode::Background,
        None,
    );
    assert_eq!(
        deliver(&c, &place(repo.path()), &huge, &Opener::XdgTerminalExec),
        Outcome::Failed {
            reason: "The prompt is too long to pass as an argument. Use a Background connector without {prompt}, so the prompt goes on stdin.".into(),
            output: None
        }
    );
    let c = connector(
        &format!("{} {{prompt}}", tool.display()),
        Mode::Terminal,
        None,
    );
    let term = script(bin.path(), "term", "exit 0\n");
    let opener = Opener::Program(term.display().to_string());
    assert_eq!(
        deliver(&c, &place(repo.path()), &huge, &opener),
        Outcome::Failed {
            reason: "The prompt is too long to pass to a terminal. Use a Background connector without {prompt}, so the prompt goes on stdin.".into(),
            output: None
        }
    );
}

#[test]
fn a_session_connector_without_a_session_says_none_was_found() {
    let repo = temp("repo");
    let out = deliver(
        &Connector::from_template(0),
        &place(repo.path()),
        "p",
        &Opener::XdgTerminalExec,
    );
    assert_eq!(
        out,
        Outcome::Failed {
            reason: "No Claude Code session was found in this repository.".into(),
            output: None
        }
    );
}

#[test]
fn a_terminal_connector_opens_the_terminal_on_the_tool_in_the_repository() {
    let (bin, repo, out) = (
        temp("bin"),
        temp("repo with 'quotes' and $(x)"),
        temp("out"),
    );
    let tool = recorder(bin.path(), "tool", out.path());
    // A fake terminal: records how it was asked to open, then runs the command like `-e` would.
    let term = script(
        bin.path(),
        "term",
        &format!(
            "printf '%s\\0' \"$@\" > '{}/term'\n[ \"$1\" = -e ] && shift\nexec \"$@\" < /dev/null\n",
            out.path().display()
        ),
    );
    let c = connector(
        &format!("{} --note {{prompt}} --branch={{branch}}", tool.display()),
        Mode::Terminal,
        None,
    );
    let opener = Opener::Program(term.display().to_string());
    assert_eq!(
        deliver(&c, &place(repo.path()), NASTY, &opener),
        Outcome::Opened
    );
    let term_argv = wait_for(&out.path().join("term"));
    assert!(
        term_argv.starts_with("-e\0sh\0-c\0cd -- '"),
        "{term_argv:?}"
    );
    wait_for(&out.path().join("cwd"));
    assert_eq!(argv(out.path()), ["--note", NASTY, "--branch=kk/ledger"]);
    assert_eq!(
        fs::read_to_string(out.path().join("cwd")).unwrap().trim(),
        repo.path().canonicalize().unwrap().display().to_string()
    );
}

#[test]
fn every_word_is_single_quoted_for_the_shell_that_runs_it() {
    // `'` and `\` are written outside the single quotes: fish reads `\'` and `\\` inside them as
    // escapes, sh doesn't, and the line may reach either (a host's login shell, macOS Terminal).
    assert_eq!(connectors::run::quote("it's"), r#"'it'"'"'s'"#);
    assert_eq!(connectors::run::quote(r"a\b\"), r#"'a'"\\"'b'"\\"''"#);
    assert_eq!(connectors::run::quote(""), "''");
    // The host's shell reads the line ssh hands it: run it through sh the way the host would.
    let (bin, out, repo) = (temp("bin"), temp("out"), temp("dir 'x' $(y) `z`;"));
    let tool = recorder(bin.path(), "tool", out.path());
    let argv_in = [
        tool.display().to_string(),
        NASTY.to_owned(),
        "'".into(),
        String::new(),
        r"x\'; touch PWNED #".into(),
        "trailing \\".into(),
        r#"\\'"\"#.into(),
    ];
    let line = connectors::run::script(repo.path(), &argv_in);
    // fish only where it is installed; sh and bash always.
    let shells = ["sh", "bash", "fish"]
        .into_iter()
        .filter(|sh| *sh != "fish" || std::process::Command::new(sh).arg("-v").output().is_ok());
    for sh in shells {
        let _ = fs::remove_file(out.path().join("argv"));
        let status = std::process::Command::new(sh)
            .args(["-c", &line])
            .current_dir(out.path())
            .stdin(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "{sh}");
        assert_eq!(argv(out.path()), argv_in[1..], "{sh}");
        assert_eq!(
            fs::read_to_string(out.path().join("cwd")).unwrap().trim(),
            repo.path().canonicalize().unwrap().display().to_string(),
            "{sh}"
        );
        assert!(!repo.path().join("PWNED").exists(), "{sh}");
    }
}

#[test]
fn terminals_open_with_the_right_arguments() {
    let local = Location::Local("/home/kk/ledger".into());
    let argv = vec!["claude".to_owned(), "it's".to_owned()];
    let inner = connectors::inner(&local, &argv);
    assert_eq!(
        inner,
        [
            "sh",
            "-c",
            r#"cd -- '/home/kk/ledger' && exec 'claude' 'it'"'"'s'"#
        ]
    );
    assert_eq!(
        connectors::terminal_argv(&Opener::Program("foot".into()), inner.clone())[..3],
        ["foot", "-e", "sh"]
    );
    assert_eq!(
        connectors::terminal_argv(&Opener::XdgTerminalExec, inner.clone())[..2],
        ["xdg-terminal-exec", "sh"]
    );
    let mac = connectors::terminal_argv(&Opener::MacTerminal, inner);
    assert_eq!(mac[0], "osascript");
    assert_eq!(
        mac[2],
        r#"tell application "Terminal" to do script "'sh' '-c' 'cd -- '\"'\"'/home/kk/ledger'\"'\"' && exec '\"'\"'claude'\"'\"' '\"'\"'it'\"'\"'\"'\"'\"'\"'\"'\"'s'\"'\"''""#
    );

    // A remote repository: ssh -t to the host, the tool started in the repository folder there.
    let remote = Location::Remote {
        host: Host::parse("devbox").unwrap(),
        path: "/srv/ledger".into(),
    };
    let inner = connectors::inner(&remote, &argv);
    assert_eq!(inner[..2], ["ssh", "-t"]);
    let dashes = inner.iter().position(|w| w == "--").unwrap();
    assert_eq!(
        inner[dashes + 1..],
        [
            "devbox".to_owned(),
            r#"cd -- '/srv/ledger' && exec 'claude' 'it'"'"'s'"#.to_owned()
        ]
    );
    assert!(
        !inner.iter().any(|w| w == "-A" || w == "-X"),
        "nothing is forwarded"
    );
}

#[test]
fn a_remote_background_send_runs_in_the_repository_folder_on_the_host() {
    let remote = Location::Remote {
        host: Host::parse("devbox").unwrap(),
        path: "/srv/ledger".into(),
    };
    let run = connectors::background(&remote, vec!["wino".into(), "-".into()], Some("p".into()));
    assert_eq!(run.cwd, PathBuf::from("/srv/ledger"));
    assert_eq!(run.argv, ["wino", "-"]);
    assert_eq!(run.stdin.as_deref(), Some("p"));
    assert!(run.limit_secs > 0);
}

// ---------------------------------------------------------------------------
// Markdown, keys and the log

fn item(file: Option<&str>, lines: Option<(u32, u32)>, chapter: Option<&str>, text: &str) -> Item {
    Item {
        key: String::new(),
        file: file.map(str::to_owned),
        lines,
        severity: Some(Severity::Blocking),
        source: None,
        chapter: chapter.map(str::to_owned),
        text: text.into(),
    }
    .keyed()
}

fn feedback(items: Vec<Item>, repo: &Path) -> Feedback {
    Feedback {
        title: "Refunds move to the ledger".into(),
        target: "Pull request #12 in acme/ledger".into(),
        items,
        place: place(repo),
    }
}

#[test]
fn the_markdown_is_exactly_what_is_sent() {
    let mut finding = item(
        Some("src/refund.rs"),
        Some((30, 32)),
        Some("Refunds"),
        "Give refunds  their own timeout.\u{202e}evil",
    );
    finding.source = Some("Security (Claude · opus)".into());
    let items = vec![
        item(
            None,
            None,
            Some("Refunds"),
            "  Say what happens in flight.\u{7}  ",
        ),
        finding,
        item(None, None, None, "Nice."),
    ];
    let md = connectors::markdown(&feedback(items, Path::new("/r")));
    assert_eq!(
        md,
        "# Refunds move to the ledger\n\nPull request #12 in acme/ledger. 3 items.\n\
         \n## 1. Chapter: Refunds\n\nBlocking\n\nSay what happens in flight.\n\
         \n## 2. `src/refund.rs:30-32`\n\nBlocking · Security (Claude · opus) · Chapter: Refunds\n\nGive refunds  their own timeout.evil\n\
         \n## 3. The whole change\n\nBlocking\n\nNice.\n"
    );
    let one = connectors::markdown(&feedback(
        vec![item(Some("a.rs"), Some((4, 4)), None, "x")],
        Path::new("/r"),
    ));
    assert!(one.contains("1 item.") && one.contains("`a.rs:4`"), "{one}");
}

#[test]
fn an_items_key_is_a_fingerprint_of_what_it_says() {
    let a = item(Some("a.rs"), Some((1, 2)), None, "Fix it.");
    assert_eq!(
        a.key,
        item(Some("a.rs"), Some((1, 2)), None, "  Fix it.\n").key,
        "padding aside, the same"
    );
    assert_ne!(
        a.key,
        item(Some("a.rs"), Some((1, 2)), None, "Fix it now.").key
    );
    assert_ne!(a.key, item(Some("b.rs"), Some((1, 2)), None, "Fix it.").key);
    assert_ne!(a.key, item(Some("a.rs"), Some((1, 3)), None, "Fix it.").key);
    assert!(!a.key.is_empty());
}

fn entry(connector: &str, keys: &[&str], outcome: Outcome) -> Entry {
    Entry {
        connector: connector.into(),
        command: format!("{connector} {{prompt}}"),
        scope: String::new(),
        keys: keys.iter().map(|k| k.to_string()).collect(),
        at: 1,
        outcome,
    }
}

#[test]
fn the_log_counts_only_what_reached_that_connector() {
    let items: Vec<Item> = ["a", "b", "c"]
        .iter()
        .map(|t| item(None, None, None, t))
        .collect();
    let mut log = Log::default();
    log.record(entry("t3", &[&items[0].key], Outcome::Opened));
    log.record(entry(
        "t3",
        &[&items[1].key],
        Outcome::Failed {
            reason: "x".into(),
            output: None,
        },
    ));
    log.record(entry(
        "claude",
        &[&items[2].key],
        Outcome::Sent {
            output: Default::default(),
        },
    ));
    assert_eq!(
        log.already_sent("t3", "t3 {prompt}", "", &items),
        1,
        "a failed send didn't reach it; another connector's doesn't count"
    );
    assert_eq!(log.already_sent("claude", "claude {prompt}", "", &items), 1);
    assert_eq!(log.already_sent("codex", "codex {prompt}", "", &items), 0);
    assert_eq!(log.of("t3").count(), 2);
    // Deleted and added again with the same command: a new id, the same history.
    assert_eq!(log.already_sent("new-id", "t3 {prompt}", "", &items), 1);
    assert_eq!(log.already_sent("new-id", "other {prompt}", "", &items), 0);
    for _ in 0..500 {
        log.record(entry("x", &["k"], Outcome::Opened));
    }
    assert!(log.entries.len() <= 200, "the log keeps the newest entries");
}

#[test]
fn connectors_and_their_log_are_kept_privately_and_a_broken_file_moves_aside() {
    let dir = temp("config");
    let mut c = connectors::Connectors::at(dir.path().to_path_buf());
    assert!(c.list.is_empty());
    c.add(Connector::from_template(2)).unwrap();
    let id = c.list[0].id.clone();
    c.edit(&id, |k| k.name = "T3".into()).unwrap();
    let again = connectors::Connectors::at(dir.path().to_path_buf());
    assert_eq!(again.list, c.list);
    let file = dir.path().join("connectors.json");
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    fs::write(&file, "{not json").unwrap();
    fs::create_dir_all(dir.path().join("connectors")).unwrap();
    fs::write(dir.path().join("connectors/log.json"), "[").unwrap();
    let broken = connectors::Connectors::at(dir.path().to_path_buf());
    assert!(broken.list.is_empty() && broken.log.entries.is_empty());
    assert_eq!(
        fs::read_to_string(dir.path().join("connectors.json.bad")).unwrap(),
        "{not json"
    );
    assert!(dir.path().join("connectors/log.json.bad").exists());
    assert!(!file.exists());
}

// ---------------------------------------------------------------------------
// The Send dialog and its entry points

/// The Send dialog's scene (a connected PR's real guide with three unsent comments), its
/// repository a temp folder and T3 Code's `wino` a fake that records what it got.
fn send_scene(repo: &Path, bin: &Path) -> Runtime<State> {
    let mut rt = app();
    let wino = recorder(bin, "wino", bin);
    rt.update(|s, _| {
        crate::views::review::dialogs::send::scene_send(s);
        if let Some(live) = s.github.live.as_mut() {
            live.repo.location = Location::Local(repo.to_path_buf());
        }
        let feedback = connectors::review_feedback(s).unwrap();
        connectors::open_send(s, feedback);
        connectors::pick(s, "t3");
        let c = s.connectors.list.iter_mut().find(|c| c.id == "t3").unwrap();
        c.command = format!("{} thread start {{repo}} -", wino.display());
    });
    run(&mut rt, 0.3);
    rt
}

fn sent(rt: &mut Runtime<State>) -> Outcome {
    let start = Instant::now();
    loop {
        run(rt, 0.05);
        if let Some(Phase::Done { outcome, .. }) =
            rt.state.connectors.send.as_ref().map(|x| &x.phase)
        {
            return outcome.clone();
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the send never finished"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_send_dialog_previews_sends_and_asks_before_sending_the_same_again() {
    let (repo, bin) = (temp("repo"), temp("bin"));
    let mut rt = send_scene(repo.path(), bin.path());
    assert!(rt.find("review/send/preview").is_some());
    assert!(rt.find("review/send/connectors").is_some());
    let x = rt.state.connectors.send.as_ref().unwrap();
    assert_eq!(
        x.feedback.items.len(),
        3,
        "everything unsent: the whole change, a chapter, a line"
    );
    let markdown = x.markdown.clone();
    assert!(markdown.contains("## 3. `"), "{markdown}");

    rt.click("review/send/send");
    assert_eq!(
        sent(&mut rt),
        Outcome::Sent {
            output: connectors::Output {
                code: Some(0),
                stdout: "thread t-42 started\n".into(),
                stderr: String::new()
            }
        }
    );
    assert_eq!(
        fs::read_to_string(bin.path().join("stdin")).unwrap(),
        markdown,
        "the preview is exactly what was sent"
    );
    run(&mut rt, 0.1);
    assert!(rt.find("review/send/output").is_some(), "the output shows");
    assert_eq!(rt.state.connectors.log.of("t3").count(), 1);
    rt.click("review/send/close");
    run(&mut rt, 0.1);
    assert!(rt.state.connectors.send.is_none());

    // The same feedback again: never silently.
    fs::remove_file(bin.path().join("stdin")).unwrap();
    rt.click("review/send-to");
    run(&mut rt, 0.2);
    rt.update(|s, _| connectors::pick(s, "t3"));
    run(&mut rt, 0.1);
    rt.click("review/send/send");
    run(&mut rt, 0.2);
    assert!(matches!(
        rt.state.connectors.send.as_ref().unwrap().phase,
        Phase::Confirm { already: 3 }
    ));
    assert!(
        rt.find("review/send/note").is_some(),
        "Already sent to T3 Code"
    );
    assert!(!bin.path().join("stdin").exists(), "nothing went out yet");
    rt.click("review/send/send");
    assert!(matches!(sent(&mut rt), Outcome::Sent { .. }));
    assert!(bin.path().join("stdin").exists());
    assert_eq!(rt.state.connectors.log.of("t3").count(), 2);
}

#[test]
fn a_chapter_sends_its_own_comments_and_the_demo_has_no_send() {
    let (repo, bin) = (temp("repo"), temp("bin"));
    let mut rt = send_scene(repo.path(), bin.path());
    rt.update(|s, _| {
        s.connectors.send = None;
        crate::views::review::dialogs::send::send_chapter_of(s, 2);
    });
    let x = rt.state.connectors.send.as_ref().unwrap();
    assert_eq!(x.feedback.items.len(), 1);
    assert!(x.feedback.items[0].chapter.is_some());
    assert_eq!(x.feedback.place.pr, Some(1482));

    // The demo workspace: no repository to send from, so no Send to….
    let mut rt = app();
    rt.update(|s, _| {
        crate::views::review::dialogs::ready_1482(s);
        s.review
            .as_mut()
            .unwrap()
            .global_comments
            .push(crate::guide::GlobalComment {
                id: 9,
                text: "x".into(),
                severity: Severity::Nit,
            });
    });
    run(&mut rt, 0.3);
    assert!(rt.find("review/send-to").is_none());
    assert!(connectors::review_feedback(&rt.state).is_none());
}

#[test]
fn with_no_connectors_the_dialog_points_to_settings() {
    let (repo, bin) = (temp("repo"), temp("bin"));
    let mut rt = send_scene(repo.path(), bin.path());
    rt.update(|s, _| {
        s.connectors.list.clear();
        let f = connectors::review_feedback(s).unwrap();
        connectors::open_send(s, f);
    });
    run(&mut rt, 0.2);
    assert!(rt.find("review/send/send").is_none());
    rt.click("review/send/add");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.route, Route::Settings(SettingsTab::Connectors));
}

#[test]
fn settings_adds_edits_validates_and_deletes_connectors() {
    let mut rt =
        rune::App::new(crate::spec()).headless_runtime((1440.0, 2000.0), rune::Env::new(true, 1.0));
    rt.frame(0.0);
    rt.update(|s, _| crate::views::settings::open(s, SettingsTab::Connectors));
    run(&mut rt, 0.2);
    assert!(rt.find("settings/connectors/empty").is_some());
    rt.click("settings/connectors/template/2");
    run(&mut rt, 0.2);
    let id = rt.state.connectors.list[0].id.clone();
    assert_eq!(
        rt.state.connectors.list[0].command,
        "wino thread start {repo} -"
    );
    assert!(
        rt.find("settings/connectors/editor").is_some(),
        "the new connector opens in the editor"
    );

    // Terminal mode needs {prompt}: the page says so.
    rt.click("settings/connectors/mode/segment0");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.connectors.list[0].mode, Mode::Terminal);
    assert!(
        rt.find(&format!("settings/connectors/{id}/error"))
            .is_some()
    );

    rt.click("settings/connectors/command");
    run(&mut rt, 0.1);
    super::type_text(&mut rt, " '{prompt}");
    assert_eq!(
        rt.state.connectors.list[0].command,
        "wino thread start {repo} - '{prompt}"
    );
    assert!(
        rt.find(&format!("settings/connectors/{id}/error"))
            .is_some(),
        "an unclosed quote"
    );
    super::type_text(&mut rt, "'");
    assert!(check(&rt.state.connectors.list[0]).is_ok());
    assert!(
        rt.find(&format!("settings/connectors/{id}/error"))
            .is_none()
    );

    rt.click(&format!("settings/connectors/{id}/delete"));
    run(&mut rt, 0.2);
    assert!(rt.state.connectors.list.is_empty());
    assert!(rt.find("settings/connectors/editor").is_none());
}

#[test]
fn terminal_values_with_arguments_and_xdg_terminal_exec_open_the_right_way() {
    assert_eq!(Opener::from_terminal(""), Opener::XdgTerminalExec);
    assert_eq!(Opener::from_terminal("  xdg-terminal-exec "), Opener::XdgTerminalExec);
    assert_eq!(Opener::from_terminal("/usr/bin/xdg-terminal-exec"), Opener::XdgTerminalExec);
    let kitty = Opener::from_terminal(" kitty  --single-instance ");
    assert_eq!(
        connectors::terminal_argv(&kitty, vec!["sh".into(), "-c".into(), "x".into()]),
        ["kitty", "--single-instance", "-e", "sh", "-c", "x"]
    );
}

#[test]
fn a_comment_sent_from_one_place_is_new_everywhere_else() {
    let items = vec![item(None, None, None, "Add a test.")];
    let pr12 = place(Path::new("/a"));
    let pr13 = Place {
        pr: Some(13),
        ..pr12.clone()
    };
    let other_repo = place(Path::new("/b"));
    let branch = |name: &str| Place {
        branch: name.into(),
        pr: None,
        ..pr12.clone()
    };
    let mut log = Log::default();
    log.record(Entry {
        scope: pr12.scope(),
        ..entry("t3", &[&items[0].key], Outcome::Opened)
    });
    log.record(Entry {
        scope: branch("kk/one").scope(),
        ..entry("t3", &[&items[0].key], Outcome::Opened)
    });
    let sent = |p: &Place| log.already_sent("t3", "t3 {prompt}", &p.scope(), &items);
    assert_eq!(sent(&pr12), 1, "the pull request that got it asks again");
    assert_eq!(sent(&pr13), 0, "another pull request in the repository");
    assert_eq!(
        sent(&other_repo),
        0,
        "the same pull request number in another repository"
    );
    assert_eq!(sent(&branch("kk/one")), 1);
    assert_eq!(sent(&branch("kk/two")), 0, "another branch");
    // A connector deleted and added again with the same command still knows, in that place.
    assert_eq!(
        log.already_sent("new-id", "t3 {prompt}", &pr12.scope(), &items),
        1
    );

    // An entry from a log written before Slice kept the place counts everywhere, as it did.
    let old: Log = serde_json::from_str(&format!(
        r#"{{"entries":[{{"connector":"t3","command":"t3 {{prompt}}","keys":["{}"],"at":1,"outcome":"opened"}}]}}"#,
        items[0].key
    ))
    .unwrap();
    assert_eq!(
        old.already_sent("t3", "t3 {prompt}", &pr13.scope(), &items),
        1
    );
}
