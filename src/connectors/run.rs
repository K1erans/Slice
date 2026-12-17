//! Where a filled-in connector command runs. Background runs it through the repository's
//! backend (this computer, or the repository host) and keeps its output. Terminal opens the
//! reviewer's terminal on it, over `ssh -t` for a remote repository.
//!
//! A terminal, and ssh on the host, run their command through a shell, so there every word is
//! quoted: the prompt is always one literal argument, whatever it holds.

use std::path::Path;
use std::process::{Command, Stdio};

use slice_core::exec::CommandRun;

use crate::local::Location;

/// How long a background command may run before it is stopped.
pub const LIMIT_SECS: u64 = 120;

/// How Terminal mode opens a terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opener {
    /// macOS: Terminal, through `osascript`.
    MacTerminal,
    /// A terminal program, with any arguments of its own, run as `<program> … -e <command…>`
    /// (Linux `$TERMINAL`; tests' fake).
    Program(String),
    /// `xdg-terminal-exec <command…>`, when `$TERMINAL` isn't set.
    XdgTerminalExec,
}

impl Opener {
    /// The reviewer's terminal on this computer.
    pub fn system() -> Opener {
        if cfg!(target_os = "macos") {
            return Opener::MacTerminal;
        }
        Opener::from_terminal(&std::env::var("TERMINAL").unwrap_or_default())
    }

    /// The opener a `$TERMINAL` value names. It may carry arguments (`kitty --single-instance`);
    /// `xdg-terminal-exec` takes the command without `-e`.
    pub fn from_terminal(value: &str) -> Opener {
        let words: Vec<&str> = value.split_whitespace().collect();
        match words[..] {
            [] => Opener::XdgTerminalExec,
            [one] if Path::new(one).file_name() == Some("xdg-terminal-exec".as_ref()) => {
                Opener::XdgTerminalExec
            }
            _ => Opener::Program(words.join(" ")),
        }
    }
}

/// `word` as one word for the reviewer's shell, which may be sh, bash, zsh or fish (a host's
/// login shell, macOS Terminal): single-quoted, with `'` written `'"'"'` and `\` written
/// `'"\\"'`. fish reads `\'` and `\\` inside single quotes as escapes, so neither character is
/// left inside them.
pub fn quote(word: &str) -> String {
    let mut out = String::with_capacity(word.len() + 2);
    out.push('\'');
    for c in word.chars() {
        match c {
            '\'' => out.push_str(r#"'"'"'"#),
            '\\' => out.push_str(r#"'"\\"'"#),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// A shell line that runs `argv` in `cwd`: `cd -- '<cwd>' && exec '<program>' '<arg>'…`.
pub fn script(cwd: &Path, argv: &[String]) -> String {
    let words: Vec<String> = argv.iter().map(|w| quote(w)).collect();
    format!(
        "cd -- {} && exec {}",
        quote(&cwd.to_string_lossy()),
        words.join(" ")
    )
}

/// The command the terminal runs: `sh -c <script>` here, or `ssh -t … <host> <script>` for a
/// remote repository, so the tool starts in the repository folder on its machine. ssh hands
/// its command to the host's shell, which reads the script's quotes.
pub fn inner(at: &Location, argv: &[String]) -> Vec<String> {
    let line = script(at.path(), argv);
    match at {
        Location::Local(_) => vec!["sh".into(), "-c".into(), line],
        Location::Remote { host, .. } => {
            // A visible terminal can answer ssh's own questions, so unlike the server
            // connection this doesn't need batch mode; it still forwards nothing.
            let mut v: Vec<String> = [
                "ssh",
                "-t",
                "-o",
                "ForwardAgent=no",
                "-o",
                "ForwardX11=no",
                "-o",
                "ClearAllForwardings=yes",
                "--",
            ]
            .map(String::from)
            .to_vec();
            v.push(host.as_str().to_owned());
            v.push(line);
            v
        }
    }
}

/// AppleScript's string literal for `s`.
fn applescript_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The argument list that opens `opener` on `inner`.
pub fn terminal_argv(opener: &Opener, inner: Vec<String>) -> Vec<String> {
    match opener {
        Opener::MacTerminal => {
            let line: Vec<String> = inner.iter().map(|w| quote(w)).collect();
            vec![
                "osascript".into(),
                "-e".into(),
                format!(
                    "tell application \"Terminal\" to do script {}",
                    applescript_string(&line.join(" "))
                ),
                "-e".into(),
                "tell application \"Terminal\" to activate".into(),
            ]
        }
        Opener::Program(p) => p
            .split_whitespace()
            .map(String::from)
            .chain(["-e".to_owned()])
            .chain(inner)
            .collect(),
        Opener::XdgTerminalExec => ["xdg-terminal-exec".to_owned()]
            .into_iter()
            .chain(inner)
            .collect(),
    }
}

/// Starts `argv` and leaves it running: the terminal is the reviewer's now.
pub fn launch(argv: &[String]) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let (program, args) = argv.split_first().ok_or("There is no terminal to open.")?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                format!("{program} was not found. Set $TERMINAL to your terminal.")
            }
            _ if slice_core::exec::too_long(&e) => "The prompt is too long to pass to a terminal. Use a Background connector without {prompt}, so the prompt goes on stdin.".to_owned(),
            _ => format!("{program} could not start."),
        })?;
    // Reaped when it ends, so no zombie stays behind.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// The request a background send runs, on the machine that holds `at`.
pub fn background(at: &Location, argv: Vec<String>, stdin: Option<String>) -> CommandRun {
    CommandRun {
        cwd: at.path().to_path_buf(),
        argv,
        stdin,
        limit_secs: LIMIT_SECS,
    }
}
