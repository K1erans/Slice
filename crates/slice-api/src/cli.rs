//! `slice-app api`: the self-hosted API Bot App's command line.

use crate::{SPEC, auth, build, config, install, now, poll, secrets};
use slice_app_kit::AppSpec;
use slice_app_kit::cli::AppCli;
use std::io::Read;
use std::process::ExitCode;

const USAGE: &str = "usage: slice-app api [--config <path> | --app <name>] <run | poll-once | check | status [--json] | pause [--api <id> | <owner/name> | --all] [--by <name>] | resume [--api <id> | <owner/name> | --all] [--by <name>] | confirm-drop <api-id> | log [<owner/name>] | secret <set <NAME> | list> | export | upgrade> | slice-app api --app <name> uninstall | slice-app api install | slice-app api apps | slice-app api setup [--port <n>] [--owner <login> [--org]]";

pub fn run_cli(args: Vec<String>, all_specs: &[&AppSpec]) -> ExitCode {
    AppCli {
        spec: &SPEC,
        usage: USAGE,
        version: env!("CARGO_PKG_VERSION"),
        build: build(),
        form_page: crate::form_page,
        parse_meta,
        load: config::load,
        meta: meta_of,
    }
    .run(args, all_specs, parse, run_command)
}

enum PauseTarget {
    All,
    Repo(String),
    Api(String),
}

enum Command {
    Run,
    PollOnce,
    Check,
    Pause { target: PauseTarget, by: String },
    Resume { target: PauseTarget, by: String },
    Log(Option<String>),
    SecretSet {
        name: String,
        host: Option<String>,
        repo: Option<String>,
    },
    SecretList,
    ConfirmDrop(String),
    Export,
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
        Command::PollOnce => {
            let state = poll::Poller::new(config.clone())?.poll_once(now())?;
            let paused = poll::read_api_pause(&config.state_dir)
                .map(|p| p.apis.into_keys().collect())
                .unwrap_or_default();
            println!(
                "{}",
                serde_json::to_string(&state.to_export_view(paused))
                    .map_err(|e| e.to_string())?
            );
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
        Command::Pause { target, by } => match target {
            PauseTarget::All => {
                slice_app_kit::pause::pause(&SPEC, &config.state_dir, None, &by, false, now())?;
                println!("Paused every repository");
                poll::log_pause_change(&config.state_dir, None, None, "pause", &by, now())
            }
            PauseTarget::Repo(repo) => {
                slice_app_kit::pause::pause(
                    &SPEC,
                    &config.state_dir,
                    Some(&repo),
                    &by,
                    false,
                    now(),
                )?;
                println!("Paused {repo}");
                poll::log_pause_change(&config.state_dir, Some(repo), None, "pause", &by, now())
            }
            PauseTarget::Api(api_id) => {
                poll::pause_api(&config.state_dir, &api_id, &by, now())?;
                println!("Paused API {api_id}");
                poll::log_pause_change(
                    &config.state_dir,
                    None,
                    Some(api_id),
                    "pause_api",
                    &by,
                    now(),
                )
            }
        },
        Command::Resume { target, by } => match target {
            PauseTarget::All => {
                slice_app_kit::pause::resume(&SPEC, &config.state_dir, None)?;
                println!("Resumed every repository");
                poll::log_pause_change(&config.state_dir, None, None, "resume", &by, now())
            }
            PauseTarget::Repo(repo) => {
                slice_app_kit::pause::resume(&SPEC, &config.state_dir, Some(&repo))?;
                println!("Resumed {repo}");
                poll::log_pause_change(&config.state_dir, Some(repo), None, "resume", &by, now())
            }
            PauseTarget::Api(api_id) => {
                poll::resume_api(&config.state_dir, &api_id)?;
                println!("Resumed API {api_id}");
                poll::log_pause_change(
                    &config.state_dir,
                    None,
                    Some(api_id),
                    "resume_api",
                    &by,
                    now(),
                )
            }
        },
        Command::Log(repo) => {
            for line in poll::read_log(&config.state_dir, repo.as_deref())? {
                println!("{line}");
            }
            Ok(())
        }
        Command::SecretSet { name, host, repo } => {
            let mut buf = String::new();
            std::io::stdin()
                .take(16 * 1024)
                .read_to_string(&mut buf)
                .map_err(|e| format!("Can't read secret from stdin: {e}"))?;
            secrets::set_scoped(
                &config.effective_secrets_path(),
                &name,
                &buf,
                host.as_deref(),
                repo.as_deref(),
            )?;
            println!("Saved secret {name}");
            Ok(())
        }
        Command::SecretList => {
            let names = secrets::list(&config.effective_secrets_path())?;
            println!(
                "{}",
                serde_json::to_string(&names).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        Command::ConfirmDrop(api_id) => {
            poll::confirm_drop(&config.state_dir, &api_id)?;
            println!("Confirmed drop for {api_id}");
            Ok(())
        }
        Command::Export => {
            let view = poll::export_view(&config.state_dir);
            println!(
                "{}",
                serde_json::to_string(&view).map_err(|e| e.to_string())?
            );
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
        ("poll-once", []) => Ok(Command::PollOnce),
        ("check", []) => Ok(Command::Check),
        ("export", []) => Ok(Command::Export),
        ("secret", [sub, name, extra @ ..]) if sub == "set" => {
            let mut host = None;
            let mut repo = None;
            let mut i = 0;
            while i < extra.len() {
                match extra[i].as_str() {
                    "--host" if host.is_none() && i + 1 < extra.len() => {
                        host = Some(extra[i + 1].clone());
                        i += 1;
                    }
                    "--repo" if repo.is_none() && i + 1 < extra.len() => {
                        if !valid_repo(&extra[i + 1]) {
                            return Err(format!("invalid repo `{}`", extra[i + 1]));
                        }
                        repo = Some(extra[i + 1].clone());
                        i += 1;
                    }
                    _ => return Err(USAGE.into()),
                }
                i += 1;
            }
            Ok(Command::SecretSet {
                name: name.clone(),
                host,
                repo,
            })
        }
        ("secret", [sub]) if sub == "list" => Ok(Command::SecretList),
        ("confirm-drop", [id]) if slice_core::api_bot::manifest::valid_api_id(id) => {
            Ok(Command::ConfirmDrop(id.clone()))
        }
        ("pause", rest) => {
            let (target, by) = pause_target_and_by(rest)?;
            Ok(Command::Pause { target, by })
        }
        ("resume", rest) => {
            let (target, by) = pause_target_and_by(rest)?;
            Ok(Command::Resume { target, by })
        }
        ("log", []) => Ok(Command::Log(None)),
        ("log", [repo]) if valid_repo(repo) => Ok(Command::Log(Some(repo.clone()))),
        _ => Err(USAGE.into()),
    }
}

fn pause_target_and_by(rest: &[String]) -> Result<(PauseTarget, String), String> {
    let mut target: Option<PauseTarget> = None;
    let mut by = None;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--all" if target.is_none() => target = Some(PauseTarget::All),
            "--api" if target.is_none() && i + 1 < rest.len() => {
                let id = &rest[i + 1];
                if !slice_core::api_bot::manifest::valid_api_id(id) {
                    return Err(format!("invalid api id `{id}`"));
                }
                target = Some(PauseTarget::Api(id.clone()));
                i += 1;
            }
            "--by" if by.is_none() && i + 1 < rest.len() => {
                by = Some(rest[i + 1].clone());
                i += 1;
            }
            repo if target.is_none() && valid_repo(repo) => {
                target = Some(PauseTarget::Repo(repo.to_string()))
            }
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
