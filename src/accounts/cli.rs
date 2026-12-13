//! Provider CLIs own credentials and browser authorization. Only validated
//! identity labels, one-time GitHub codes and repository names cross into Slice.
use super::Provider;
use serde_json::Value;
#[cfg(test)]
use std::path::PathBuf;
use std::{sync::atomic::AtomicBool, time::Duration};

mod process;

#[derive(Clone, Default)]
pub struct Tools {
    #[cfg(test)]
    fixture: Option<PathBuf>,
}

const CHECK: Duration = Duration::from_secs(20);
const SIGN_IN: Duration = Duration::from_secs(15 * 60);
const GITHUB_ERROR: &str =
    "Cannot verify GitHub. Check your connection and run gh auth status, then try again.";
const CLAUDE_ERROR: &str =
    "Cannot verify Claude Code. Run claude auth status in a terminal, then try again.";

#[derive(Debug, PartialEq, Eq)]
pub enum Listing {
    AccountChanged,
    Names(Vec<String>),
}

impl Tools {
    pub(super) fn installed(&self, provider: Provider) -> bool {
        self.provider(provider).is_ok()
    }

    #[cfg(test)]
    pub fn fixture(dir: &std::path::Path) -> Self {
        Self {
            fixture: Some(dir.to_owned()),
        }
    }

    /// Only an explicit signed-out response permits starting a new login.
    pub fn status(
        &self,
        provider: Provider,
        cancel: &AtomicBool,
    ) -> Result<Option<String>, String> {
        let args: &[&str] = match provider {
            Provider::GitHub => &["api", "--hostname", "github.com", "user"],
            Provider::Codex => &["login", "status"],
            Provider::Claude => &["auth", "status"],
        };
        let cmd = self.provider(provider)?;
        let output = process::run(cmd, args, CHECK, cancel, |_| {})?;
        let success = output.status.success();
        match provider {
            Provider::GitHub => {
                if output.status.code() == Some(4) {
                    return Ok(None);
                }
                if success
                    && let Ok(value) = serde_json::from_slice::<Value>(&output.stdout)
                    && let Some(login) = value["login"].as_str().filter(|s| valid_owner(s))
                {
                    return Ok(Some(login.to_owned()));
                }
                Err(GITHUB_ERROR.into())
            }
            Provider::Codex => {
                // Codex writes its mode to stderr and does not identify the ChatGPT user.
                let message = String::from_utf8_lossy(&output.stderr);
                let stdout = String::from_utf8_lossy(&output.stdout);
                let mut lines = message
                    .lines()
                    .chain(stdout.lines())
                    .map(str::trim)
                    .filter(|line| !line.is_empty() && !line.starts_with("WARNING:"));
                match (lines.next(), lines.next(), output.status.code()) {
                    (Some("Logged in using ChatGPT" | "Logged in with ChatGPT"), None, Some(0)) => {
                        return Ok(Some("ChatGPT".into()));
                    }
                    (Some("Not logged in"), None, Some(1)) => return Ok(None),
                    _ => {}
                }
                Err(if success {
                    "Codex uses a different sign-in method. Connect ChatGPT in Codex first. Your current login is unchanged."
                } else {
                    "Cannot verify Codex. Run codex login status in a terminal, then try again."
                }.into())
            }
            Provider::Claude => {
                let value: Value =
                    serde_json::from_slice(&output.stdout).map_err(|_| CLAUDE_ERROR)?;
                match (value["loggedIn"].as_bool(), output.status.code()) {
                    (Some(false), Some(1))
                        if value["authMethod"].is_null() || value["authMethod"] == "none" =>
                    {
                        Ok(None)
                    }
                    (Some(true), Some(0)) => {
                        let method = match value["authMethod"].as_str() {
                            Some("claude.ai" | "oauth_token") => "Claude Code",
                            Some("api_key") => "Claude Code (API key)",
                            Some("third_party") => "Claude Code (third party)",
                            _ => return Err(CLAUDE_ERROR.into()),
                        };
                        if value["email"].is_null() {
                            return Ok(Some(method.into()));
                        }
                        let email = value["email"]
                            .as_str()
                            .filter(|s| valid_email(s))
                            .ok_or(CLAUDE_ERROR)?;
                        Ok(Some(email.to_owned()))
                    }
                    _ => Err(CLAUDE_ERROR.into()),
                }
            }
        }
    }

    pub fn login(
        &self,
        provider: Provider,
        cancel: &AtomicBool,
        code: impl Fn(String),
    ) -> Result<(), String> {
        let (args, fallback): (&[&str], _) = match provider {
            // With no TTY, gh prints the device prompt and waits for approval.
            // Leave its Git protocol and credential helper prompts disabled.
            Provider::GitHub => (
                &[
                    "auth",
                    "login",
                    "--hostname",
                    "github.com",
                    "--web",
                    "--skip-ssh-key",
                ],
                "gh auth login",
            ),
            Provider::Codex => (&["login"], "codex login"),
            Provider::Claude => (&["auth", "login"], "claude auth login"),
        };
        let mut sent = false;
        let output = process::run(self.provider(provider)?, args, SIGN_IN, cancel, |line| {
            if provider == Provider::GitHub
                && !sent
                && let Some(value) = device_code(line)
            {
                sent = true;
                code(value.to_owned());
            }
        })?;
        if output.status.success() {
            return Ok(());
        }
        Err(format!(
            "{} sign-in did not finish. Try again or run {fallback} in a terminal.",
            provider.name()
        ))
    }

    pub fn open_device(&self) -> Result<(), String> {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let failed = "Open https://github.com/login/device in your browser.";
        let cmd = self.command(opener).ok_or(failed)?;
        process::open_browser(cmd).map_err(|_| failed.into())
    }

    pub fn repos(&self, expected: &str, cancel: &AtomicBool) -> Result<Listing, String> {
        // Return the viewer alongside *each* page, since another app can switch
        // the active CLI account between checking a login and listing repos.
        const QUERY: &str = "query=query($endCursor: String) {
            viewer {
                login
                repositories(first: 100, after: $endCursor, orderBy: {field: PUSHED_AT, direction: DESC}) {
                    nodes { nameWithOwner }
                    pageInfo { hasNextPage endCursor }
                }
            }
        }";
        const FAILED: &str =
            "Cannot load repositories. Check your GitHub connection and try again.";
        let result = process::run(
            self.provider(Provider::GitHub)?,
            &[
                "api",
                "--hostname",
                "github.com",
                "graphql",
                "-f",
                QUERY,
                "--paginate",
                "--slurp",
            ],
            Duration::from_secs(60),
            cancel,
            |_| {},
        )?;
        if !result.status.success() {
            return Err(FAILED.into());
        }
        let pages: Vec<Value> = serde_json::from_slice(&result.stdout).map_err(|_| FAILED)?;
        if pages.is_empty() {
            return Err(FAILED.into());
        }
        let mut names = Vec::new();
        let mut skipped = false;
        for page in pages {
            if !page["errors"].is_null() {
                return Err(FAILED.into());
            }
            let viewer = &page["data"]["viewer"];
            let login = viewer["login"]
                .as_str()
                .filter(|s| valid_owner(s))
                .ok_or(FAILED)?;
            if login != expected {
                return Ok(Listing::AccountChanged);
            }
            for item in viewer["repositories"]["nodes"].as_array().ok_or(FAILED)? {
                if let Some(name) = item["nameWithOwner"].as_str().filter(|s| valid_repo(s)) {
                    names.push(name.to_owned());
                } else {
                    skipped = true;
                }
            }
        }
        if skipped && names.is_empty() {
            return Err("None of the returned repositories have supported names.".into());
        }
        Ok(Listing::Names(names))
    }
}

// Display a plain email address only. An OAuth URL can also contain an @.
fn valid_email(s: &str) -> bool {
    let Some((user, domain)) = s.split_once('@') else {
        return false;
    };
    s.len() <= 254
        && !user.is_empty()
        && user.len() <= 64
        && user.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+' | 0x27 | b'%')
        })
        && domain.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn valid_owner(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn valid_repo(s: &str) -> bool {
    s.split_once('/').is_some_and(|(owner, repo)| {
        valid_owner(owner)
            && !matches!(repo, "" | "." | ".." | ".git")
            && repo.len() <= 100
            && !repo.starts_with('-')
            && repo
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    })
}

fn device_code(line: &str) -> Option<&str> {
    let value = line
        .split_once("one-time code: ")
        .map(|(_, v)| v.trim())
        .or_else(|| {
            line.split_once("One-time code (")?
                .1
                .strip_suffix(") copied to clipboard")
        })?;
    (value.len() == 9
        && value.bytes().enumerate().all(|(i, b)| {
            if i == 4 {
                b == b'-'
            } else {
                b.is_ascii_digit() || b.is_ascii_uppercase()
            }
        }))
    .then_some(value)
}

#[cfg(all(test, unix))]
mod tests;
