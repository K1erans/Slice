//! `slice-app merge`: the merge App's command line.

use crate::{SPEC, auth, build, config, install, now, poll, setup, state};
use slice_app_kit::AppSpec;
use slice_app_kit::cli::{self, Failed};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: slice-app merge [--config <path> | --app <name>] <run | check | status [--json] | pause [<owner/name> | --all] [--by <name>] [--keep-updating-branches] | resume [<owner/name> | --all] [--by <name>] | log [<owner/name>] | upgrade> | slice-app merge --app <name> uninstall | slice-app merge install | slice-app merge apps | slice-app merge setup [--port <n>] [--owner <login> [--org]]";

pub fn run_cli(args: Vec<String>, all_specs: &[&AppSpec]) -> ExitCode {
    cli::finish(&SPEC, "merge App", run(args, all_specs))
}

enum Command {
    Run,
    Check,
    Status { json: bool },
    Install,
    Setup {
        port: u16,
        owner: Option<slice_core::merge_app::Owner>,
    },
    Pause {
        target: Option<String>,
        by: String,
        keep_updating_branches: bool,
    },
    Resume {
        target: Option<String>,
        by: String,
    },
    Log(Option<String>),
    Upgrade,
    Uninstall,
    Apps,
}

fn run(mut args: Vec<String>, all_specs: &[&AppSpec]) -> Result<(), Failed> {
    let (explicit, app) = cli::strip_selector(&mut args, USAGE)?;
    let command = parse(&args)?;
    match command {
        Command::Install if explicit.is_none() && app.is_none() => {
            return cli::run_install(
                &SPEC,
                all_specs,
                parse_meta,
                env!("CARGO_PKG_VERSION"),
                build(),
            );
        }
        Command::Setup { port, owner } if explicit.is_none() && app.is_none() => {
            return Ok(setup::run_with_peers(
                &SPEC,
                all_specs,
                port,
                owner,
                slice_core::merge_app::form_page,
                parse_meta,
                env!("CARGO_PKG_VERSION"),
                build(),
            )?);
        }
        Command::Apps if explicit.is_none() && app.is_none() => {
            cli::print_apps(&SPEC);
            return Ok(());
        }
        Command::Install | Command::Setup { .. } | Command::Apps => {
            return Err(Failed::Error(USAGE.into()));
        }
        Command::Uninstall => {
            let app = app.ok_or_else(|| Failed::Error(USAGE.into()))?;
            return cli::run_uninstall(&SPEC, &app);
        }
        _ => {}
    }
    if let Some(app) = app
        .as_ref()
        .filter(|app| !config::app_dir(app).join("config.json").is_file())
    {
        return Err(Failed::NoSuchApp(app.clone()));
    }
    let config = config::load(&config::path(explicit.as_deref(), app.as_ref())?);
    if let Command::Upgrade = command {
        return cli::run_upgrade(
            &SPEC,
            all_specs,
            app.as_ref(),
            config.map(meta_of),
            env!("CARGO_PKG_VERSION"),
            build(),
        );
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

fn run_command(command: Command, config: config::Config) -> Result<(), String> {
    match command {
        Command::Install
        | Command::Setup { .. }
        | Command::Upgrade
        | Command::Uninstall
        | Command::Apps => unreachable!("handled above"),
        Command::Run => poll::Poller::new(config)?.run(),
        Command::Status { json } => cli::print_status(
            &SPEC,
            "merge App",
            &meta_of(config),
            env!("CARGO_PKG_VERSION"),
            build(),
            now(),
            json,
        ),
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
        ("setup", rest) => {
            let (port, owner) = cli::parse_setup_args(rest, USAGE)?;
            Ok(Command::Setup { port, owner })
        }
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

fn what(target: &Option<String>) -> &str {
    target.as_deref().unwrap_or("every repository")
}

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

fn valid_repo(s: &str) -> bool {
    slice_core::merge_app::RepoName::parse(s).is_ok()
}
