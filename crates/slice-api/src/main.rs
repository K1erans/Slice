//! `slice-api`: the self-hosted API Bot App's command line.

use slice_api::{SPEC, auth, build, config, install, now, poll, secrets, service, setup, status};
use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: slice-api [--config <path> | --app <name>] <run | poll-once | check | status [--json] | pause [--api <id> | <owner/name> | --all] [--by <name>] | resume [--api <id> | <owner/name> | --all] [--by <name>] | confirm-drop <api-id> | log [<owner/name>] | secret <set <NAME> | list> | export | upgrade> | slice-api --app <name> uninstall | slice-api install | slice-api apps | slice-api setup [--port <n>] [--owner <login> [--org]]";

const NO_SUCH_APP: u8 = 3;

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failed::Error(e)) => {
            eprintln!("slice-api: {e}");
            ExitCode::FAILURE
        }
        Err(Failed::NoSuchApp(app)) => {
            eprintln!("slice-api: The API Bot App {app} isn't installed on this server.");
            ExitCode::from(NO_SUCH_APP)
        }
    }
}

enum Failed {
    Error(String),
    NoSuchApp(slice_core::merge_app::AppName),
}

impl From<String> for Failed {
    fn from(e: String) -> Failed {
        Failed::Error(e)
    }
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
    SecretSet(String),
    SecretList,
    ConfirmDrop(String),
    Export,
    Upgrade,
    Uninstall,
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
                slice_api::form_page,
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
                println!("{}", status.sentence_for("API Bot App", "this server"));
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
        Command::SecretSet(name) => {
            let mut buf = String::new();
            std::io::stdin()
                .take(16 * 1024)
                .read_to_string(&mut buf)
                .map_err(|e| format!("Can't read secret from stdin: {e}"))?;
            secrets::set(&config.effective_secrets_path(), &name, &buf)?;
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
        ("setup", rest) => setup_args(rest),
        ("secret", [sub, name]) if sub == "set" => Ok(Command::SecretSet(name.clone())),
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
