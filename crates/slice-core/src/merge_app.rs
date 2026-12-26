//! The merge App's setup and control surface, shared by Slice (the desktop) and `slice-merge` (the server).
//!
//! - Creating the App (AM-31, AM-36): GitHub's manifest flow. [`Callback`] listens on 127.0.0.1, serves
//!   [`form_page`] (a form that posts [`manifest`] to GitHub) at [`Callback::start_url`], and returns the `code`
//!   GitHub redirects back with. Exchanging the code (`POST /app-manifests/{code}/conversions`, see
//!   [`conversion_path`]) is the caller's: Slice goes through `gh`, the server through its own HTTPS client. The
//!   answer parses into [`Created`], whose private key is a [`Secret`].
//! - Deploying (AM-32): Slice uploads the `slice-merge` binary and runs `slice-merge install` on the server with a
//!   [`Bundle`] as JSON on stdin. The key travels only there, never in an argument or a file on the laptop.
//! - Status, pause and log (AM-33 to AM-35): `slice-merge --app <name> status --json` prints a [`Status`];
//!   `pause`/`resume` change [`Pause`]; `log` prints [`Entry`] JSON lines.
//!
//! One server can run several Apps (one per GitHub account). Each has its own folder and service, named after its
//! [`AppName`] (GitHub's slug for the App).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[cfg(test)]
mod tests;
mod web;

/// Where Slice installs the unified server App binary (`slice-app`) on a server, relative to `$HOME`.
/// Every self-hosted Slice GitHub App (`slice-merge`, `slice-api`, …) runs this single binary.
pub const BIN: &str = ".local/share/slice/app/slice-app";
/// Where an upload is staged before `install` copies it to [`BIN`], relative to `$HOME`: `<STAGING>/<build id>/slice-app`.
pub const STAGING: &str = ".local/share/slice/app";
/// Previous build filename beside [`BIN`], used for automatic upgrade rollback.
pub const PREV_BIN: &str = "slice-app.prev";
/// Legacy standalone binary path for `slice-merge` before unified `slice-app` migration.
pub const LEGACY_MERGE_BIN: &str = ".local/share/slice/merge/slice-merge";
/// Legacy standalone binary path for `slice-api` before unified `slice-app` migration.
pub const LEGACY_API_BIN: &str = ".local/share/slice/api/slice-api";

/// A GitHub App's slug, which names the App's folders and service on the server: 1 to 64 of `a-z`, `0-9` and `-`,
/// not starting with `-`. It is safe in a path, a service name and a shell word.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AppName(String);

impl AppName {
    pub fn parse(s: &str) -> Result<AppName, String> {
        let ok = !s.is_empty()
            && s.len() <= 64
            && !s.starts_with('-')
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if ok {
            Ok(AppName(s.to_string()))
        } else {
            Err(format!(
                "{:?} isn't a GitHub App name (a-z, 0-9 and -)",
                trimmed(s)
            ))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for AppName {
    type Error = String;
    fn try_from(s: String) -> Result<AppName, String> {
        AppName::parse(&s)
    }
}

impl From<AppName> for String {
    fn from(name: AppName) -> String {
        name.0
    }
}

impl fmt::Display for AppName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A repository, `owner/name`, with only GitHub's characters (`A-Z a-z 0-9 - _ .`), neither part `.` or `..`: safe
/// as a shell word.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RepoName(String);

impl RepoName {
    pub fn parse(s: &str) -> Result<RepoName, String> {
        let ok = |p: &str| {
            !p.is_empty()
                && p.len() <= 100
                && p != "."
                && p != ".."
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        };
        match s.split_once('/') {
            Some((o, n)) if ok(o) && ok(n) => Ok(RepoName(s.to_string())),
            _ => Err(format!("{:?} isn't a repository (owner/name)", trimmed(s))),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A GitHub login (`A-Z a-z 0-9 -`, at most 39, and `_` before an Enterprise Managed User's short code): who paused,
/// as the log and banner show it. Safe as a shell word.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Login(String);

impl Login {
    pub fn parse(s: &str) -> Result<Login, String> {
        let ok = !s.is_empty()
            && s.len() <= 39
            && !s.starts_with(['-', '_'])
            && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
        if ok {
            Ok(Login(s.to_string()))
        } else {
            Err(format!("{:?} isn't a GitHub login", trimmed(s)))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// At most 60 printable characters of untrusted text, for an error message.
fn trimmed(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(60).collect()
}

/// Key material: the App's private key or its webhook secret. Its `Debug` never shows the value, it has no
/// `Display`, and its bytes are zeroed when it's dropped. It serializes as a plain string, for [`Bundle`] only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Secret {
        Secret(value)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        // SAFETY: zero bytes are valid UTF-8.
        unsafe { self.0.as_mut_vec() }.fill(0);
    }
}

/// The GitHub account an App is created under: the owner of the repositories it will serve. A private App can only
/// be installed on its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub login: String,
    /// An organization (`/organizations/<login>/settings/apps/new`), else a user (`/settings/apps/new`).
    pub org: bool,
}

/// The App GitHub created, from the manifest conversion's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    /// The App's ID.
    pub id: u64,
    pub name: AppName,
    /// The owner's login.
    pub owner: String,
    /// The App's page on GitHub.
    pub html_url: String,
    /// The private key, PEM.
    pub key: Secret,
    /// GitHub always makes one; kept on the server for turning webhooks on later.
    pub webhook_secret: Option<Secret>,
}

impl Created {
    /// Parses `POST /app-manifests/{code}/conversions`'s JSON. The error never holds the key.
    pub fn parse(json: &str) -> Result<Created, String> {
        use serde_json::Value;
        let bad = |what: &str| format!("GitHub's answer for the new App has no {what}.");
        // Parse into a Value, not a struct: serde's type errors quote the value, and that may be the key.
        let mut v: Value = serde_json::from_str(json)
            .map_err(|_| "GitHub's answer for the new App isn't JSON.".to_string())?;
        if !v.is_object() {
            return Err("GitHub's answer for the new App isn't a JSON object.".into());
        }
        // Move the key strings into `Secret`s first, so they're zeroed whatever happens next.
        let mut take_secret = |field: &str| match v[field].take() {
            Value::String(s) => Ok(Some(Secret::new(s))),
            Value::Null => Ok(None),
            _ => Err(bad(field)),
        };
        let key = take_secret("pem")?
            .filter(|k| !k.expose().trim().is_empty())
            .ok_or_else(|| bad("private key"))?;
        let webhook_secret = take_secret("webhook_secret")?;
        drop(take_secret("client_secret"));
        let text = |field: &str| v[field].as_str().filter(|s| !s.is_empty());
        let id = v["id"].as_u64().ok_or_else(|| bad("App ID"))?;
        let slug = text("slug").ok_or_else(|| bad("slug"))?;
        let name = AppName::parse(slug).map_err(|_| {
            "GitHub's answer for the new App has a slug Slice can't use.".to_string()
        })?;
        let owner = v["owner"]["login"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| bad("owner"))?
            .to_string();
        let html_url = text("html_url").ok_or_else(|| bad("page URL"))?.to_string();
        Ok(Created {
            id,
            name,
            owner,
            html_url,
            key,
            webhook_secret,
        })
    }

    /// What `slice-merge install` needs from this App.
    pub fn bundle(&self) -> Bundle {
        Bundle {
            app: self.name.clone(),
            app_id: self.id,
            owner: self.owner.clone(),
            key: self.key.clone(),
            webhook_secret: self.webhook_secret.clone(),
        }
    }
}

/// What Slice sends on `slice-merge install`'s stdin, as JSON: GitHub's one-time manifest code and the owner it
/// was made for. The server exchanges the code for the App's key itself (`POST /app-manifests/{code}/conversions`),
/// so the key never reaches the laptop. Install makes the checks that don't need the App's name before it spends the
/// code; Slice doesn't keep the code after a failed deploy, so Try again starts a new App.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    /// The `code` GitHub's redirect brought back; a credential until it's used.
    pub code: Secret,
    /// The owner's login, for messages and for Slice's record.
    pub owner: String,
}

/// What `slice-merge install` installs once it holds the key: from a [`Grant`] it exchanged, or from
/// `slice-merge setup`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    pub app: AppName,
    pub app_id: u64,
    /// The owner's login, for messages.
    pub owner: String,
    /// The private key, PEM. Written 0600 on the server.
    pub key: Secret,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_secret: Option<Secret>,
}

/// Whether the App's service runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Service {
    Running,
    /// Installed but not running (stopped, or not started yet).
    Stopped,
    /// The service manager says it failed: its words.
    Failed {
        detail: String,
    },
    /// No service is installed for this App.
    NotInstalled,
    /// The service manager couldn't be asked: why.
    Unknown {
        detail: String,
    },
}

/// A release build: the release workflow's run number and commit (`SLICE_BUILD_NUMBER` and `SLICE_BUILD_SHA` at
/// compile time). Slice and the `slice-merge` it carries share one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Build {
    pub number: u64,
    /// The commit, 40 hex digits.
    pub sha: String,
}

impl Build {
    /// The build named by `number` and `sha` as the release workflow sets them: `None` when either is missing, the
    /// number isn't one, or the sha isn't 40 hex digits.
    pub fn from_env(number: Option<&str>, sha: Option<&str>) -> Option<Build> {
        let number = number?.trim().parse().ok()?;
        let sha = sha?.trim();
        (sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())).then(|| Build {
            number,
            sha: sha.to_ascii_lowercase(),
        })
    }
}

/// What `slice-merge --app <name> status --json` prints (one line) and `install` prints when it's done.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub app: AppName,
    pub app_id: u64,
    /// `slice-merge`'s version.
    pub version: String,
    /// The release build `slice-merge` came from; `None` for a development build, or from a server older than the
    /// field. Slice compares builds when both sides have one, else versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<Build>,
    pub service: Service,
    /// Seconds between polls.
    pub interval_secs: u64,
    /// When the last poll finished, Unix seconds on the server's clock. `None`: no poll yet.
    pub last_poll: Option<i64>,
    /// The last poll's error, if it failed (rate limit included).
    pub last_error: Option<String>,
    pub pause: Pause,
    /// Linux: whether systemd keeps the user's services running after they log out. `Some(false)`: the App stops
    /// when the last session ends; see [`Status::sentence`]. `None` on macOS or when unknown.
    pub linger: Option<bool>,
    /// The server's clock when this was printed, so "last poll 12 s ago" doesn't depend on the laptop's clock.
    pub now: i64,
}

impl Status {
    /// Nothing needs a look: the service runs, polled within 3 intervals without an error (or hasn't polled yet),
    /// and (on Linux) it keeps running after logout. Exactly when [`Status::sentence`] is the plain "running" one;
    /// the queue and Settings both use it.
    pub fn healthy(&self) -> bool {
        self.service == Service::Running
            && self.last_error.is_none()
            && !self.stale()
            && self.linger != Some(false)
    }

    /// The last poll is more than 3 intervals old.
    fn stale(&self) -> bool {
        self.last_poll
            .is_some_and(|last| self.age(last) > self.interval_secs.max(1).saturating_mul(3))
    }

    /// Seconds from `at` to `now`, 0 for a time ahead of the server's clock.
    fn age(&self, at: i64) -> u64 {
        u64::try_from(self.now.saturating_sub(at)).unwrap_or(0)
    }

    /// Parses `status --json` or `install`'s output: the last non-empty line (a login banner may come first).
    pub fn parse(stdout: &str) -> Result<Status, String> {
        let line = stdout
            .lines()
            .map(str::trim)
            .rfind(|l| !l.is_empty())
            .ok_or_else(|| "slice-merge printed no status.".to_string())?;
        serde_json::from_str(line).map_err(|e| {
            format!(
                "slice-merge's status isn't readable ({}).",
                trimmed(&e.to_string())
            )
        })
    }

    /// One plain sentence for the queue header and Settings: "Merge App: running on devbox, last poll 12 s ago.", or
    /// why it needs a look. Delegates to [`Status::sentence_for`].
    pub fn sentence(&self, host: &str) -> String {
        self.sentence_for("Merge App", host)
    }

    /// [`Status::sentence`] parameterized by App display title (e.g. `"Merge App"` or `"API Bot App"`).
    pub fn sentence_for(&self, title: &str, host: &str) -> String {
        let mut out = match &self.service {
            Service::Running => self.poll_sentence_for(title, host),
            Service::Stopped => format!("{title} on {host} is stopped."),
            Service::Failed { detail } => format!("{title} on {host} failed: {}.", words(detail)),
            Service::NotInstalled => format!("{title} isn't installed on {host}."),
            Service::Unknown { detail } => {
                format!(
                    "{title} on {host}: its service can't be checked ({}).",
                    words(detail)
                )
            }
        };
        if self.linger == Some(false) {
            out.push_str(&format!(
                " It stops when you log out of {host}. Run sudo loginctl enable-linger $USER there."
            ));
        }
        out
    }

    /// The running service's sentence: how long since the last poll, and whether that is too long (3 intervals).
    fn poll_sentence_for(&self, title: &str, host: &str) -> String {
        let error = self.last_error.as_deref().map(words);
        let Some(last) = self.last_poll else {
            return match error {
                Some(e) => format!("{title} on {host} hasn't polled yet: {e}."),
                None => format!("{title}: running on {host}, no poll yet."),
            };
        };
        let age = ago(self.age(last));
        match (self.stale(), error) {
            (true, Some(e)) => format!("{title} on {host} hasn't polled for {age}: {e}."),
            (true, None) => format!("{title} on {host} hasn't polled for {age}."),
            (false, Some(e)) => {
                format!("{title}: running on {host}, last poll {age} ago failed: {e}.")
            }
            (false, None) => format!("{title}: running on {host}, last poll {age} ago."),
        }
    }
}

/// The App's manifest for GitHub's manifest flow (AM-31): a private App named `Slice merge (<owner>)` (cut to
/// GitHub's 34 characters), read and write contents, pull requests and checks, read statuses and metadata, no
/// events and an inactive webhook, redirecting to `redirect_url`.
pub fn manifest(owner: &Owner, redirect_url: &str) -> serde_json::Value {
    const PREFIX: &str = "Slice merge (";
    let room = 34 - PREFIX.len() - 1;
    let login: String = owner.login.chars().take(room).collect();
    let homepage = format!("https://github.com/{}", owner.login);
    serde_json::json!({
        "name": format!("{PREFIX}{login})"),
        "url": homepage,
        // GitHub needs a webhook URL even when the webhook is off.
        "hook_attributes": {"url": homepage, "active": false},
        "redirect_url": redirect_url,
        "public": false,
        "default_permissions": {
            "contents": "write",
            "pull_requests": "write",
            "checks": "write",
            "statuses": "read",
            "metadata": "read",
        },
        "default_events": [],
    })
}

/// Where the form posts: `https://github.com/settings/apps/new?state=<state>` or
/// `https://github.com/organizations/<login>/settings/apps/new?state=<state>`.
pub fn new_app_url(owner: &Owner, state: &str) -> String {
    let state = web::percent_encode(state);
    if owner.org {
        let login = web::percent_encode(&owner.login);
        format!("https://github.com/organizations/{login}/settings/apps/new?state={state}")
    } else {
        format!("https://github.com/settings/apps/new?state={state}")
    }
}

/// The page [`Callback`] serves at its start URL: a form holding [`manifest`] that posts itself to
/// [`new_app_url`], with a button for browsers that block the automatic post. Everything in it is escaped.
pub fn form_page(owner: &Owner, redirect_url: &str, state: &str) -> String {
    form_page_for_manifest(owner, &manifest(owner, redirect_url).to_string(), state)
}

/// [`form_page`] for any custom GitHub App manifest JSON (such as `Slice API Bot`).
pub fn form_page_for_manifest(owner: &Owner, manifest_json: &str, state: &str) -> String {
    web::form_page(&new_app_url(owner, state), manifest_json)
}

/// `app-manifests/<code>/conversions`, for `gh api` or an HTTPS client. Refuses a code with anything but
/// `A-Z a-z 0-9 - _`.
pub fn conversion_path(code: &str) -> Result<String, String> {
    if is_code(code) {
        Ok(format!("app-manifests/{code}/conversions"))
    } else {
        Err("GitHub's code for the new App has characters Slice can't use.".into())
    }
}

/// A manifest code GitHub could have sent: 1 to 200 of `A-Z a-z 0-9 - _`.
fn is_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 200
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Untrusted text for a sentence: one line, at most 200 characters, no trailing full stop.
fn words(s: &str) -> String {
    let one_line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = one_line.chars().take(200).collect();
    cut.trim_end_matches('.').to_string()
}

/// "12 s", "6 min", "2 h", "3 d".
fn ago(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3_600 => format!("{} min", secs / 60),
        3_600..86_400 => format!("{} h", secs / 3_600),
        _ => format!("{} d", secs / 86_400),
    }
}

/// GitHub's page for installing the App on repositories: `https://github.com/apps/<name>/installations/new`.
pub fn install_url(name: &AppName) -> String {
    format!("https://github.com/apps/{name}/installations/new")
}

/// A one-shot listener on 127.0.0.1 for the manifest flow: serves the form page at `/` and takes GitHub's redirect
/// to `/done?code=..&state=..`, checking `state`. Anything else gets 404.
pub struct Callback {
    listener: std::net::TcpListener,
    state: String,
}

impl Callback {
    /// Listens on 127.0.0.1:`port` (0: any free port) with a fresh random state.
    pub fn bind(port: u16) -> Result<Callback, String> {
        let listener = std::net::TcpListener::bind(("127.0.0.1", port))
            .and_then(|l| l.set_nonblocking(true).map(|()| l))
            .map_err(|e| format!("Slice can't listen on 127.0.0.1:{port} ({e})."))?;
        Ok(Callback {
            listener,
            state: web::random_state()?,
        })
    }

    pub fn port(&self) -> u16 {
        self.listener.local_addr().map(|a| a.port()).unwrap_or(0)
    }

    /// The state token GitHub must send back.
    pub fn state(&self) -> &str {
        &self.state
    }

    /// `http://127.0.0.1:<port>/`: open this in a browser.
    pub fn start_url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port())
    }

    /// `http://127.0.0.1:<port>/done`: the manifest's `redirect_url`.
    pub fn redirect_url(&self) -> String {
        format!("http://127.0.0.1:{}/done", self.port())
    }

    /// Serves `page` at `/` until GitHub's redirect brings a code with the right state, then answers it with a "Go
    /// back to Slice" page and returns the code. Gives up at `deadline` or when `cancel` is set (checked at least
    /// every 200 ms). A wrong or missing state is answered with an error page and waited past; GitHub's `error`
    /// parameter (the person cancelled) ends the wait with its words when the state is right. A request whose `Host`
    /// isn't `127.0.0.1:<port>` gets 400. Each connection is served on its own thread and gets about a second to send
    /// its request, so idle connections can't hold up the redirect.
    pub fn wait(
        &self,
        page: &str,
        deadline: std::time::Instant,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<String, String> {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let expect = Arc::new(web::Expect {
            page: page.to_string(),
            state: self.state.clone(),
            host: format!("127.0.0.1:{}", self.port()),
        });
        let busy = Arc::new(AtomicUsize::new(0));
        let (done, outcome) = std::sync::mpsc::channel();
        loop {
            if let Some(why) = web::stopped(deadline, cancel) {
                return Err(why);
            }
            if let Ok(result) = outcome.try_recv() {
                return result;
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if busy.fetch_add(1, Ordering::SeqCst) >= web::MAX_CONNECTIONS {
                        busy.fetch_sub(1, Ordering::SeqCst);
                        continue;
                    }
                    let (expect, held, done) = (expect.clone(), busy.clone(), done.clone());
                    let spawned = std::thread::Builder::new()
                        .name("merge-app-callback".into())
                        .spawn(move || {
                            if let Some(result) = web::serve(stream, &expect) {
                                let _ = done.send(result);
                            }
                            held.fetch_sub(1, Ordering::SeqCst);
                        });
                    if spawned.is_err() {
                        busy.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    match outcome.recv_timeout(std::time::Duration::from_millis(50)) {
                        Ok(result) => return result,
                        Err(_) => continue,
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("Slice stopped listening for GitHub ({e}).")),
            }
        }
    }
}

// --- Pause and decision log (moved from slice-merge's state.rs; the files' formats are unchanged) ---

/// The repository name of log entries about every repository: a pause or resume of everything, or an error that
/// isn't about one repository.
pub const EVERY_REPO: &str = "*";

/// Who paused, and when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pauser {
    /// Their name, as given to `slice-merge pause --by`, else `$USER`.
    pub by: String,
    /// Unix seconds.
    pub at: i64,
    /// The App still brings branches up to date while this pause holds; it never merges. Off unless asked for
    /// (`slice-merge pause --keep-updating-branches`), and left out of the file when off, so older files read the same.
    #[serde(default, skip_serializing_if = "is_false")]
    pub keep_updating_branches: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// `pause.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    /// Everything is paused.
    pub all: Option<Pauser>,
    /// Paused repositories, `owner/name`, lowercased (an older file may hold other cases; they match too).
    pub repos: BTreeMap<String, Pauser>,
}

impl Pause {
    /// The pause `repo` obeys: `all` first, then the repository itself, whatever the case of either name (GitHub's
    /// names ignore case). When `all` keeps updating branches and the repository's own pause doesn't, the stricter
    /// repository pause is the one obeyed: branches are updated only when every pause covering `repo` allows it.
    pub fn for_repo(&self, repo: &str) -> Option<&Pauser> {
        let own = self
            .repos
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(repo))
            .map(|(_, pauser)| pauser);
        match (&self.all, own) {
            (Some(all), Some(own)) if all.keep_updating_branches && !own.keep_updating_branches => {
                Some(own)
            }
            (Some(all), _) => Some(all),
            (None, own) => own,
        }
    }
}

/// One line of the decision log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Unix seconds.
    pub at: i64,
    /// `owner/name`.
    pub repo: String,
    /// The pull request, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    /// The head commit judged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// What happened.
    #[serde(flatten)]
    pub event: Event,
}

/// What a log line records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// A pull request's verdict changed. `verdict`: ready, waiting, blocked, none (no rule applies) or error.
    Verdict {
        verdict: String,
        rule: Option<String>,
        reasons: Vec<String>,
    },
    /// A merge attempt. `outcome`: merged, head_moved, refused, failed or cancelled (paused).
    Merge {
        method: String,
        outcome: String,
        message: String,
        /// For `merged`: one line per thing the rule checked that held, as the PR comment lists them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        met: Vec<String>,
    },
    /// A branch update. `outcome`: requested, refused, failed or cancelled.
    UpdateBranch { outcome: String, message: String },
    /// Someone paused the repository (or everything: repo [`EVERY_REPO`]).
    Pause { by: String },
    /// Someone resumed it.
    Resume { by: String },
    /// Something went wrong reading or writing GitHub.
    Error { message: String },
}
