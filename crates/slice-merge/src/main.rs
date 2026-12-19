//! `slice-merge`: the merge App's command line.
//!
//! ```text
//! slice-merge [--config <path>] run                      poll and merge until stopped
//! slice-merge [--config <path>] check                    print the installations and repositories the App can see
//! slice-merge [--config <path>] pause  [<owner/name> | --all] [--by <name>]
//! slice-merge [--config <path>] resume [<owner/name> | --all] [--by <name>]
//! slice-merge [--config <path>] log    [<owner/name>]    print the decision log as JSON lines
//! ```

use slice_merge::{auth, config, now, poll, state};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: slice-merge [--config <path>] <run | check | pause [<owner/name> | --all] [--by <name>] | resume [<owner/name> | --all] [--by <name>] | log [<owner/name>]>";

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("slice-merge: {e}");
            ExitCode::FAILURE
        }
    }
}

/// A command line, checked before the config is read.
enum Command {
    Run,
    Check,
    Pause { target: Option<String>, by: String },
    Resume { target: Option<String>, by: String },
    Log(Option<String>),
}

fn run(mut args: Vec<String>) -> Result<(), String> {
    let mut explicit = None;
    if args.first().map(String::as_str) == Some("--config") {
        if args.len() < 2 {
            return Err(USAGE.into());
        }
        explicit = Some(PathBuf::from(args.remove(1)));
        args.remove(0);
    }
    let command = parse(&args)?;
    let config = config::load(&config::path(explicit.as_deref()))?;
    match command {
        Command::Run => poll::Poller::new(config)?.run(),
        Command::Check => {
            print!("{}", auth::check(&config, now())?);
            Ok(())
        }
        Command::Pause { target, by } => {
            state::pause(&config.state_dir, target.as_deref(), &by, now())?;
            println!("Paused {}", what(&target));
            log_change(&config.state_dir, target, state::Event::Pause { by })
        }
        Command::Resume { target, by } => {
            state::resume(&config.state_dir, target.as_deref())?;
            println!("Resumed {}", what(&target));
            log_change(&config.state_dir, target, state::Event::Resume { by })
        }
        Command::Log(repo) => {
            for line in state::read_log(&config.state_dir, repo.as_deref())? {
                println!("{line}");
            }
            Ok(())
        }
    }
}

/// The command in `args` (after `--config <path>`), or the usage line.
fn parse(args: &[String]) -> Result<Command, String> {
    let Some((command, rest)) = args.split_first() else {
        return Err(USAGE.into());
    };
    match (command.as_str(), rest) {
        ("run", []) => Ok(Command::Run),
        ("check", []) => Ok(Command::Check),
        ("pause", rest) => {
            let (target, by) = target_and_by(rest)?;
            Ok(Command::Pause { target, by })
        }
        ("resume", rest) => {
            let (target, by) = target_and_by(rest)?;
            Ok(Command::Resume { target, by })
        }
        ("log", []) => Ok(Command::Log(None)),
        ("log", [repo]) if valid_repo(repo) => Ok(Command::Log(Some(repo.clone()))),
        _ => Err(USAGE.into()),
    }
}

/// A pause or resume's target as the CLI prints it.
fn what(target: &Option<String>) -> &str {
    target.as_deref().unwrap_or("every repository")
}

/// Logs a pause or resume of `target` ([`state::EVERY_REPO`] for everything).
fn log_change(dir: &Path, target: Option<String>, event: state::Event) -> Result<(), String> {
    let entry = state::Entry {
        at: now(),
        repo: target.unwrap_or_else(|| state::EVERY_REPO.into()),
        pr: None,
        head: None,
        event,
    };
    state::append(dir, &entry)
}

/// `[<owner/name> | --all] [--by <name>]`: the repository (`None` for `--all`) and who's asking (`$USER` when `--by`
/// is missing or blank, else `unknown`).
fn target_and_by(rest: &[String]) -> Result<(Option<String>, String), String> {
    let mut target: Option<Option<String>> = None;
    let mut by = None;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--all" if target.is_none() => target = Some(None),
            "--by" if by.is_none() && i + 1 < rest.len() => {
                by = Some(rest[i + 1].clone());
                i += 1;
            }
            repo if target.is_none() && valid_repo(repo) => target = Some(Some(repo.to_string())),
            _ => return Err(USAGE.into()),
        }
        i += 1;
    }
    let target = target.ok_or_else(|| USAGE.to_string())?;
    let by = by
        .filter(|b| !b.trim().is_empty())
        .or_else(|| std::env::var("USER").ok())
        .filter(|b| !b.trim().is_empty())
        .unwrap_or_else(|| "unknown".into());
    Ok((target, by))
}

/// `owner/name` with GitHub's characters, neither part `.` or `..`.
fn valid_repo(s: &str) -> bool {
    let ok = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    matches!(s.split_once('/'), Some((o, n)) if ok(o) && ok(n))
}
