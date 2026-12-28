//! `slice-app merge`: the merge App's command line.

use crate::{SPEC, auth, build, config, install, now, poll, state};
use slice_app_kit::AppSpec;
use slice_app_kit::cli::AppCli;
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: slice-app merge [--config <path> | --app <name>] <run | check | status [--json] | pause [<owner/name> | --all] [--by <name>] [--keep-updating-branches] | resume [<owner/name> | --all] [--by <name>] | log [<owner/name>] | upgrade> | slice-app merge --app <name> uninstall | slice-app merge install | slice-app merge apps | slice-app merge setup [--port <n>] [--owner <login> [--org]]";

pub fn run_cli(args: Vec<String>, all_specs: &[&AppSpec]) -> ExitCode {
    AppCli {
        spec: &SPEC,
        usage: USAGE,
        version: env!("CARGO_PKG_VERSION"),
        build: build(),
        form_page: slice_core::merge_app::form_page,
        parse_meta,
        load: config::load,
        meta: meta_of,
    }
    .run(args, all_specs, parse, run_command)
}

enum Command {
    Run,
    Check,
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
        Command::Run => poll::Poller::new(config)?.run(),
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
