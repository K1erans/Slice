//! Terminal setup (`<program> setup`), run on the server itself.
//!
//! It first checks the server as `<program> install` does (`install::preflight`), then asks for the owner
//! (a user or an organization) on the terminal, binds [`slice_core::merge_app::Callback`] on `127.0.0.1:<port>`, and
//! prints the URL to open, with the `ssh -L <port>:127.0.0.1:<port> <server>` line for a browser on another machine.
//! When GitHub redirects back, it exchanges the code over HTTPS ([`slice_core::merge_app::conversion_path`]),
//! installs the App with [`crate::install::install`], and prints the status and the install page
//! ([`slice_core::merge_app::install_url`]).

use crate::AppSpec;
use crate::github::{Auth, Github, status_error};
use crate::install::ConfigMeta;
use crate::service::Tools;
use slice_core::merge_app::{Build, Callback, Created, Login, Owner, conversion_path, install_url};
use std::io::{BufRead, Write};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// GitHub's API, unless `$<spec.api_url_env>` names another (a test's fake GitHub).
const API_URL: &str = "https://api.github.com";
/// How long setup waits for GitHub's redirect.
const WAIT: Duration = Duration::from_secs(3600);

/// Runs the terminal setup for `spec` and `owner`, asking for the owner when `None`.
pub fn run(
    spec: &AppSpec,
    port: u16,
    owner: Option<Owner>,
    form_page: impl Fn(&Owner, &str, &str) -> String,
    validate_config: impl Fn(&str) -> Result<ConfigMeta, String>,
    version: &str,
    build: Option<Build>,
) -> Result<(), String> {
    run_with_peers(
        spec,
        &[spec],
        port,
        owner,
        form_page,
        validate_config,
        version,
        build,
    )
}

/// Like [`run`], restarting any running Apps across `all_specs` that already run the shared binary when it changes.
#[allow(clippy::too_many_arguments)]
pub fn run_with_peers(
    spec: &AppSpec,
    all_specs: &[&AppSpec],
    port: u16,
    owner: Option<Owner>,
    form_page: impl Fn(&Owner, &str, &str) -> String,
    validate_config: impl Fn(&str) -> Result<ConfigMeta, String>,
    version: &str,
    build: Option<Build>,
) -> Result<(), String> {
    let api = Github::with_user_agent(
        &api_url(spec, std::env::var(spec.api_url_env).ok())?,
        spec.program,
    );
    // What would stop the install, checked before GitHub's page opens and its code is spent.
    let tools = Tools::system(spec);
    crate::install::preflight(spec, &tools)?;
    let owner = match owner {
        Some(owner) => owner,
        None => ask_owner(&mut std::io::stdin().lock())?,
    };
    let callback = Callback::bind(port)?;
    let port = callback.port();
    let host = host();
    let page = form_page(&owner, &callback.redirect_url(), callback.state());
    println!(
        "Open {} in a browser to create the {} for {}.",
        callback.start_url(),
        spec.label,
        owner.login
    );
    println!(
        "From a browser on another machine, run this there first: ssh -L {port}:127.0.0.1:{port} {}@{}",
        user(),
        host
    );
    println!("Waiting up to an hour for GitHub (Ctrl+C stops).");
    let code = callback.wait(&page, Instant::now() + WAIT, &AtomicBool::new(false))?;
    let again = format!("Run {} setup again.", spec.program);
    let created = convert(&api, &code, &again).map_err(|e| e.error)?;
    println!(
        "GitHub created the App {}. Installing it here.",
        created.name
    );
    let status = crate::install::install_with_peers(
        spec,
        all_specs,
        &created.bundle(),
        &code,
        &tools,
        &validate_config,
        version,
        build,
    )?;
    drop(created);
    println!("{}", status.sentence(&host));
    println!(
        "Now install the App on your repositories: {}",
        install_url(&status.app)
    );
    Ok(())
}

/// The API to exchange the code with: `var` when set (checked like config.json's `api_url`), else GitHub's.
fn api_url(spec: &AppSpec, var: Option<String>) -> Result<String, String> {
    let Some(url) = var.filter(|v| !v.is_empty()) else {
        return Ok(API_URL.into());
    };
    if crate::fs::safe_url(&url) {
        Ok(url)
    } else {
        Err(format!(
            "{} must start with https:// (plain http:// only for 127.0.0.1, [::1] or localhost).",
            spec.api_url_env
        ))
    }
}

/// Asks for the owner's login and whether it's an organization.
fn ask_owner(input: &mut impl BufRead) -> Result<Owner, String> {
    let login = prompt(
        input,
        "GitHub user or organization that owns the repositories: ",
    )?;
    let login = Login::parse(login.trim())?.as_str().to_string();
    let org = prompt(input, &format!("Is {login} an organization? [y/N] "))?;
    let org = matches!(org.trim().to_ascii_lowercase().as_str(), "y" | "yes");
    Ok(Owner { login, org })
}

/// Prints `question` and reads one line. The end of input is an error: there's no one to ask.
fn prompt(input: &mut impl BufRead, question: &str) -> Result<String, String> {
    print!("{question}");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    match input.read_line(&mut line) {
        Ok(0) => Err(
            "setup needs the owner: run it on a terminal or pass --owner <login> [--org].".into(),
        ),
        Ok(_) => Ok(line),
        Err(e) => Err(format!("Can't read the terminal: {e}")),
    }
}

/// Exchanges GitHub's one-time manifest `code` for the new App, key included, at GitHub's API (or
/// `$<spec.api_url_env>`'s). `<program> install` uses this for the code Slice sends; `again` ends the sentence for a
/// code GitHub refuses, saying how to start over.
pub(crate) fn exchange(spec: &AppSpec, code: &str, again: &str) -> Result<Created, Unexchanged> {
    let unspent = |error| Unexchanged {
        error,
        spent: false,
    };
    let api = Github::with_user_agent(
        &api_url(spec, std::env::var(spec.api_url_env).ok()).map_err(unspent)?,
        spec.program,
    );
    convert(&api, code, again)
}

/// Why [`exchange`] got no App.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unexchanged {
    /// One sentence; never the code or the key.
    pub error: String,
    /// GitHub took the code (refused it as used or expired, or converted it and its answer was unreadable), so
    /// trying it again can't work. A network error or GitHub's own failure leaves it usable.
    pub spent: bool,
}

/// [`exchange`] at `api`. The error never holds the code or the key.
fn convert(api: &Github, code: &str, again: &str) -> Result<Created, Unexchanged> {
    let fail = |error: String, spent: bool| Unexchanged { error, spent };
    let path = format!("/{}", conversion_path(code).map_err(|e| fail(e, false))?);
    // GitHub's words or a network error may quote the URL, and the code is in it.
    let scrub = |text: String| text.replace(code, "<code>");
    let reply = api
        .send(Auth::None, "POST", &path, &serde_json::json!({}))
        .map_err(|e| fail(scrub(format!("GitHub didn't create the App: {e}.")), false))?;
    match reply.status {
        201 => Created::parse(&reply.body.to_string()).map_err(|e| fail(e, true)),
        404 | 422 => Err(fail(
            format!(
                "GitHub didn't accept the setup code: it was already used or is more than an hour old. {again}"
            ),
            true,
        )),
        status => {
            let error = status_error(status, &reply.body);
            Err(fail(
                scrub(format!("GitHub didn't create the App: {error}.")),
                false,
            ))
        }
    }
}

/// Who runs this, for the ssh line.
fn user() -> String {
    std::env::var("USER")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| "<user>".into())
}

/// This machine's name, for the ssh line.
fn host() -> String {
    std::process::Command::new("uname")
        .arg("-n")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "<this server>".into())
}
