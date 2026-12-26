//! `slice-merge`: the merge App's command line.
//!
//! ```text
//! slice-merge [--config <path> | --app <name>] run       poll and merge until stopped
//! slice-merge [--config <path> | --app <name>] check     print the installations and repositories the App can see
//! slice-merge [--config <path> | --app <name>] status [--json]   the service, last poll and pause
//! slice-merge [--config <path> | --app <name>] pause  [<owner/name> | --all] [--by <name>] [--keep-updating-branches]
//! slice-merge [--config <path> | --app <name>] resume [<owner/name> | --all] [--by <name>]
//! slice-merge [--config <path> | --app <name>] log    [<owner/name>]    print the decision log as JSON lines
//! slice-merge [--config <path> | --app <name>] upgrade   install this build in place and restart the running Apps (Slice runs this)
//! slice-merge --app <name> uninstall                     stop the App's service and move its folder aside (Slice runs this)
//! slice-merge install                                    install or upgrade an App from a Grant on stdin (Slice runs this)
//! slice-merge apps                                       print the Apps installed here, their IDs and codes' fingerprints, as JSON (Slice runs this)
//! slice-merge setup [--port <n>] [--owner <login> [--org]]   create an App on GitHub and install it here (AM-36)
//! ```
//!
//! `--app <name>` picks one App's config when the server runs several; with one App it can be left out
//! ([`config::path`]).
//!
//! Exit status: 0 on success, 1 for any error (one sentence on stderr), 3 when `--app <name>` names no App installed
//! on this server ("The merge App <name> isn't installed on this server."; for `uninstall`, when neither its folder nor
//! its service is here). A failed `install` that spent GitHub's code also prints [`install::Failure::report`] on
//! stdout.

use slice_merge::{SPEC, auth, build, config, install, now, poll, service, setup, state, status};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: slice-merge [--config <path> | --app <name>] <run | check | status [--json] | pause [<owner/name> | --all] [--by <name>] [--keep-updating-branches] | resume [<owner/name> | --all] [--by <name>] | log [<owner/name>] | upgrade> | slice-merge --app <name> uninstall | slice-merge install | slice-merge apps | slice-merge setup [--port <n>] [--owner <login> [--org]]";

/// The exit status for `--app <name>` when no such App is installed here.
const NO_SUCH_APP: u8 = 3;

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failed::Error(e)) => {
            eprintln!("slice-merge: {e}");
            ExitCode::FAILURE
        }
        Err(Failed::NoSuchApp(app)) => {
            eprintln!("slice-merge: The merge App {app} isn't installed on this server.");
            ExitCode::from(NO_SUCH_APP)
        }
    }
}

/// Why a command failed.
enum Failed {
    Error(String),
    /// `--app <name>` names no App here.
    NoSuchApp(slice_core::merge_app::AppName),
}

impl From<String> for Failed {
    fn from(e: String) -> Failed {
        Failed::Error(e)
    }
}

/// A command line, checked before the config is read.
enum Command {
    Run,
    Check,
    Status {
        json: bool,
    },
    Install,
    Setup {
        port: u16,
        owner: Option<slice_core::merge_app::Owner>,
    },
    Pause {
        target: Option<String>,
        by: String,
        /// The App still brings branches up to date while paused.
        keep_updating_branches: bool,
    },
    Resume {
        target: Option<String>,
        by: String,
    },
    Log(Option<String>),
    /// Installs this build in place for every App here and prints the App's status.
    Upgrade,
    /// Stops `--app`'s service and moves its folder aside.
    Uninstall,
    /// Prints the Apps installed here.
    Apps,
}

fn run(mut args: Vec<String>) -> Result<(), Failed> {
    let mut explicit = None;
    let mut app = None;
    match args.first().map(String::as_str) {
        Some("--config") if args.len() >= 2 => {
            explicit = Some(PathBuf::from(args.remove(1)));
            args.remove(0);
        }
        Some("--app") if args.len() >= 2 => {
            app = Some(slice_core::merge_app::AppName::parse(&args.remove(1))?);
            args.remove(0);
        }
        Some("--config" | "--app") => return Err(Failed::Error(USAGE.into())),
        _ => {}
    }
    let command = parse(&args)?;
    match command {
        Command::Install if explicit.is_none() && app.is_none() => {
            let status = install::run(
                &SPEC,
                std::io::stdin().lock(),
                parse_meta,
                env!("CARGO_PKG_VERSION"),
                build(),
            )
            .map_err(|failure| {
                if let Some(report) = failure.report() {
                    println!("{report}");
                }
                Failed::Error(failure.error)
            })?;
            println!(
                "{}",
                serde_json::to_string(&status).map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        Command::Setup { port, owner } if explicit.is_none() && app.is_none() => {
            return Ok(setup::run(
                &SPEC,
                port,
                owner,
                slice_core::merge_app::form_page,
                parse_meta,
                env!("CARGO_PKG_VERSION"),
                build(),
            )?);
        }
        Command::Apps if explicit.is_none() && app.is_none() => {
            let apps: Vec<_> = install::listed(&SPEC)
                .into_iter()
                .map(|l| {
                    serde_json::json!({
                        "app": l.app.as_str(),
                        "app_id": l.app_id,
                        "code_fingerprint": l.code_fingerprint,
                    })
                })
                .collect();
            println!("{}", serde_json::Value::Array(apps));
            return Ok(());
        }
        Command::Install | Command::Setup { .. } | Command::Apps => {
            return Err(Failed::Error(USAGE.into()));
        }
        Command::Uninstall if app.is_none() => return Err(Failed::Error(USAGE.into())),
        _ => {}
    }
    if let (Command::Uninstall, Some(app)) = (&command, &app) {
        // No config needed: a broken or missing one is no reason to keep the App's service or key here.
        let dir = config::app_dir(app);
        if std::fs::symlink_metadata(&dir).is_err() && !service::installed(&SPEC, app) {
            return Err(Failed::NoSuchApp(app.clone()));
        }
        match install::uninstall(&SPEC, app, &service::Tools::system(&SPEC))? {
            Some(aside) => println!(
                "Stopped {app} and moved its folder to {}. Delete the App on GitHub too.",
                aside.display()
            ),
            None => println!(
                "Stopped {app}; its folder was gone already. Delete the App on GitHub too."
            ),
        }
        return Ok(());
    }
    if let Some(app) = app
        .as_ref()
        .filter(|app| !config::app_dir(app).join("config.json").is_file())
    {
        return Err(Failed::NoSuchApp(app.clone()));
    }
    let config = config::load(&config::path(explicit.as_deref(), app.as_ref())?);
    if let Command::Upgrade = command {
        // Upgrade runs with the App's config broken too: the other Apps still get the build.
        let status = install::upgrade(
            &SPEC,
            app.as_ref(),
            config.map(meta_of),
            env!("CARGO_PKG_VERSION"),
            build(),
            &service::Tools::system(&SPEC),
        )?;
        println!(
            "{}",
            serde_json::to_string(&status).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    Ok(run_command(command, config?)?)
}

fn meta_of(c: config::Config) -> install::ConfigMeta {
    install::ConfigMeta {
        app_id: c.app_id,
        state_dir: c.state_dir,
        interval_secs: c.interval_secs,
    }
}

fn parse_meta(text: &str) -> Result<install::ConfigMeta, String> {
    config::parse(text).map(meta_of)
}

/// Runs a command that needs the App's config.
fn run_command(command: Command, config: config::Config) -> Result<(), String> {
    match command {
        Command::Install
        | Command::Setup { .. }
        | Command::Upgrade
        | Command::Uninstall
        | Command::Apps => {
            unreachable!("handled above")
        }
        Command::Run => poll::Poller::new(config)?.run(),
        Command::Status { json } => {
            let status = status::read_with(
                &SPEC,
                config.app_id,
                &config.state_dir,
                config.interval_secs,
                env!("CARGO_PKG_VERSION"),
                build(),
                now(),
                &service::Tools::system(&SPEC),
            );
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&status).map_err(|e| e.to_string())?
                );
            } else {
                println!("{}", status.sentence("this server"));
                for line in status::pause_lines(&status.pause) {
                    println!("{line}");
                }
            }
            Ok(())
        }
        Command::Check => {
            print!(
                "{}",
                auth::check(
                    config.app_id,
                    &config.key_path,
                    &config.api_url,
                    SPEC.program,
                    now(),
                )?
            );
            Ok(())
        }
        Command::Pause {
            target,
            by,
            keep_updating_branches,
        } => {
            state::pause(
                &config.state_dir,
                target.as_deref(),
                &by,
                keep_updating_branches,
                now(),
            )?;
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
        ("status", []) => Ok(Command::Status { json: false }),
        ("status", [flag]) if flag == "--json" => Ok(Command::Status { json: true }),
        ("install", []) => Ok(Command::Install),
        ("upgrade", []) => Ok(Command::Upgrade),
        ("uninstall", []) => Ok(Command::Uninstall),
        ("apps", []) => Ok(Command::Apps),
        ("setup", rest) => setup_args(rest),
        ("pause", rest) => {
            let keep = |a: &&String| *a == "--keep-updating-branches";
            let flags = rest.iter().filter(keep).count();
            if flags > 1 {
                return Err(USAGE.into());
            }
            let rest: Vec<String> = rest.iter().filter(|a| !keep(a)).cloned().collect();
            let (target, by) = target_and_by(&rest)?;
            Ok(Command::Pause {
                target,
                by,
                keep_updating_branches: flags == 1,
            })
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

/// `setup`'s `[--port <n>] [--owner <login> [--org]]`, in any order.
fn setup_args(rest: &[String]) -> Result<Command, String> {
    let (mut port, mut login, mut org) = (None, None, false);
    let mut args = rest.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" if port.is_none() => {
                port = Some(args.next().and_then(|p| p.parse().ok()).ok_or(USAGE)?);
            }
            "--owner" if login.is_none() => login = Some(args.next().ok_or(USAGE)?.clone()),
            "--org" if !org => org = true,
            _ => return Err(USAGE.into()),
        }
    }
    let owner = match login {
        Some(login) => Some(slice_core::merge_app::Owner {
            login: slice_core::merge_app::Login::parse(&login)?
                .as_str()
                .to_string(),
            org,
        }),
        None if org => return Err(USAGE.into()),
        None => None,
    };
    Ok(Command::Setup {
        port: port.unwrap_or(0),
        owner,
    })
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

/// `owner/name` with GitHub's characters, neither part `.` or `..` ([`slice_core::merge_app::RepoName`]).
fn valid_repo(s: &str) -> bool {
    slice_core::merge_app::RepoName::parse(s).is_ok()
}
