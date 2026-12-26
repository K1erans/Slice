//! Shared CLI plumbing for Slice's self-hosted server Apps (`slice-merge`, `slice-api`): exit codes,
//! `--config`/`--app` selector stripping, `setup` flag parsing, and `install`/`apps`/`uninstall`/`upgrade`/`status`
//! command execution.

use crate::install::{self, ConfigMeta};
use crate::paths;
use crate::service;
use crate::spec::AppSpec;
use crate::status;
use slice_core::merge_app::{AppName, Build, Login, Owner};
use std::path::PathBuf;
use std::process::ExitCode;

/// Exit status when `--app <name>` names no App installed on this server.
pub const NO_SUCH_APP: u8 = 3;

/// Why a CLI command failed.
pub enum Failed {
    Error(String),
    /// `--app <name>` names no App here.
    NoSuchApp(AppName),
}

impl From<String> for Failed {
    fn from(e: String) -> Failed {
        Failed::Error(e)
    }
}

/// Formats `result` to stderr and returns the corresponding [`ExitCode`].
pub fn finish(spec: &AppSpec, label: &str, result: Result<(), Failed>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failed::Error(e)) => {
            eprintln!("{}: {e}", spec.program);
            ExitCode::FAILURE
        }
        Err(Failed::NoSuchApp(app)) => {
            eprintln!(
                "{}: The {label} {app} isn't installed on this server.",
                spec.program
            );
            ExitCode::from(NO_SUCH_APP)
        }
    }
}

/// Strips a leading `--config <path>` or `--app <name>` selector from `args`.
pub fn strip_selector(
    args: &mut Vec<String>,
    usage: &str,
) -> Result<(Option<PathBuf>, Option<AppName>), Failed> {
    let mut explicit = None;
    let mut app = None;
    match args.first().map(String::as_str) {
        Some("--config") if args.len() >= 2 => {
            explicit = Some(PathBuf::from(args.remove(1)));
            args.remove(0);
        }
        Some("--app") if args.len() >= 2 => {
            app = Some(AppName::parse(&args.remove(1))?);
            args.remove(0);
        }
        Some("--config" | "--app") => return Err(Failed::Error(usage.into())),
        _ => {}
    }
    Ok((explicit, app))
}

/// Parses `setup [--port <n>] [--owner <login> [--org]]`.
pub fn parse_setup_args(rest: &[String], usage: &str) -> Result<(u16, Option<Owner>), String> {
    let (mut port, mut login, mut org) = (None, None, false);
    let mut args = rest.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" if port.is_none() => {
                port = Some(args.next().and_then(|p| p.parse().ok()).ok_or(usage)?);
            }
            "--owner" if login.is_none() => login = Some(args.next().ok_or(usage)?.clone()),
            "--org" if !org => org = true,
            _ => return Err(usage.into()),
        }
    }
    let owner = match login {
        Some(login) => Some(Owner {
            login: Login::parse(&login)?.as_str().to_string(),
            org,
        }),
        None if org => return Err(usage.into()),
        None => None,
    };
    Ok((port.unwrap_or(0), owner))
}

/// Runs `install` from stdin and prints the resulting JSON status (or failure report).
pub fn run_install(
    spec: &AppSpec,
    all_specs: &[&AppSpec],
    parse_meta: fn(&str) -> Result<ConfigMeta, String>,
    version: &str,
    build: Option<Build>,
) -> Result<(), Failed> {
    let st = install::run_with_peers(
        spec,
        all_specs,
        std::io::stdin().lock(),
        parse_meta,
        version,
        build,
    )
    .map_err(|failure| {
        if let Some(report) = failure.report() {
            println!("{report}");
        }
        Failed::Error(failure.error)
    })?;
    println!(
        "{}",
        serde_json::to_string(&st).map_err(|e| e.to_string())?
    );
    Ok(())
}

/// Prints the JSON array of installed Apps on this server (`apps`).
pub fn print_apps(spec: &AppSpec) {
    let apps: Vec<_> = install::listed(spec)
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
}

/// Runs `--app <name> uninstall`.
pub fn run_uninstall(spec: &AppSpec, app: &AppName) -> Result<(), Failed> {
    let dir = paths::app_dir(spec, app);
    if std::fs::symlink_metadata(&dir).is_err() && !service::installed(spec, app) {
        return Err(Failed::NoSuchApp(app.clone()));
    }
    match install::uninstall(spec, app, &service::Tools::system(spec))? {
        Some(aside) => println!(
            "Stopped {app} and moved its folder to {}. Delete the App on GitHub too.",
            aside.display()
        ),
        None => println!(
            "Stopped {app}; its folder was gone already. Delete the App on GitHub too."
        ),
    }
    Ok(())
}

/// Runs `upgrade` across `all_specs` and prints the JSON status.
pub fn run_upgrade(
    spec: &AppSpec,
    all_specs: &[&AppSpec],
    app: Option<&AppName>,
    meta: Result<ConfigMeta, String>,
    version: &str,
    build: Option<Build>,
) -> Result<(), Failed> {
    let st = install::upgrade_all(
        spec,
        app,
        meta,
        all_specs,
        version,
        build,
        &service::Tools::system(spec),
    )?;
    println!(
        "{}",
        serde_json::to_string(&st).map_err(|e| e.to_string())?
    );
    Ok(())
}

/// Prints `status` as JSON or human-readable lines.
pub fn print_status(
    spec: &AppSpec,
    label: &str,
    meta: &ConfigMeta,
    version: &str,
    build: Option<Build>,
    now: i64,
    json: bool,
) -> Result<(), String> {
    let st = status::read_with(
        spec,
        meta.app_id,
        &meta.state_dir,
        meta.interval_secs,
        version,
        build,
        now,
        &service::Tools::system(spec),
    );
    if json {
        println!("{}", serde_json::to_string(&st).map_err(|e| e.to_string())?);
    } else {
        println!("{}", st.sentence_for(label, "this server"));
        for line in status::pause_lines(&st.pause) {
            println!("{line}");
        }
    }
    Ok(())
}
