//! `slice-app api`: the self-hosted API Bot App's command line.

use crate::{SPEC, auth, build, config, install, now, poll, secrets, setup};
use slice_app_kit::AppSpec;
use slice_app_kit::cli::{self, Failed};
use std::io::Read;
use std::process::ExitCode;

const USAGE: &str = "usage: slice-app api [--config <path> | --app <name>] <run | poll-once | check | status [--json] | pause [--api <id> | <owner/name> | --all] [--by <name>] | resume [--api <id> | <owner/name> | --all] [--by <name>] | confirm-drop <api-id> | log [<owner/name>] | secret <set <NAME> | list> | export | upgrade> | slice-app api --app <name> uninstall | slice-app api install | slice-app api apps | slice-app api setup [--port <n>] [--owner <login> [--org]]";

pub fn run_cli(args: Vec<String>, all_specs: &[&AppSpec]) -> ExitCode {
    cli::finish(&SPEC, "API Bot App", run(args, all_specs))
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
    Status { json: bool },
    Install,
    Setup {
        port: u16,
        owner: Option<slice_core::merge_app::Owner>,
    },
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
                crate::form_page,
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
        | Command::Apps => unreachable!(),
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
        Command::Status { json } => cli::print_status(
            &SPEC,
            "API Bot App",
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
        ("status", []) => Ok(Command::Status { json: false }),
        ("status", [flag]) if flag == "--json" => Ok(Command::Status { json: true }),
        ("install", []) => Ok(Command::Install),
        ("upgrade", []) => Ok(Command::Upgrade),
        ("uninstall", []) => Ok(Command::Uninstall),
        ("apps", []) => Ok(Command::Apps),
        ("export", []) => Ok(Command::Export),
        ("setup", rest) => {
            let (port, owner) = cli::parse_setup_args(rest, USAGE)?;
            Ok(Command::Setup { port, owner })
        }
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
