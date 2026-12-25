//! GitHub.com pull requests. Called on worker threads only. Authentication stays
//! with gh and Git. Every request names the repository explicitly. Git runs on the
//! repository's machine through its backend; `gh` always runs on this computer.
use std::io::Write;
use std::process::{Command, Stdio};

use crate::local::Location;
use crate::state::{FileDiff, PrComment, PullRequest, Verdict};
use serde_json::{Value, json};

mod commits;
mod graphql;
mod merge;
pub(crate) mod merge_app;
pub mod merged;

pub use merge::{BotPost, Fetched, FilePatch, HeadFiles, PrRead, RULES_PATH, RulesRead, SaveHow, Saved};

pub type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug)]
pub struct Repo {
    /// The checkout's toplevel on the machine that holds it.
    pub location: Location,
    pub name: String,
    pub login: String,
    pub branch: String,
    pub commit: String,
    pub base: String,
    pub methods: Vec<Method>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Merge,
    Squash,
    Rebase,
}

/// A merge rule's method as GitHub's merge API spells it.
impl From<slice_core::rules::Method> for Method {
    fn from(m: slice_core::rules::Method) -> Self {
        match m {
            slice_core::rules::Method::Squash => Self::Squash,
            slice_core::rules::Method::Merge => Self::Merge,
            slice_core::rules::Method::Rebase => Self::Rebase,
        }
    }
}

impl Method {
    pub const ALL: [Self; 3] = [Self::Merge, Self::Squash, Self::Rebase];
    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => "Merge commit",
            Self::Squash => "Squash",
            Self::Rebase => "Rebase",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Squash => "squash",
            Self::Rebase => "rebase",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Inline {
    pub body: String,
    pub path: String,
    pub left: bool,
    pub start: u32,
    pub end: u32,
}

impl Inline {
    fn payload(&self) -> Value {
        let side = if self.left { "LEFT" } else { "RIGHT" };
        let mut data = json!({"body":self.body,"path":self.path,"side":side,"line":self.end});
        if self.start < self.end {
            data["start_side"] = json!(side);
            data["start_line"] = json!(self.start);
        }
        data
    }
}

#[derive(Debug)]
pub enum Action {
    Comment(String),
    Review {
        event: &'static str,
        body: String,
        comments: Vec<Inline>,
    },
    Line(Inline),
    Close,
    Merge(Method),
    Create {
        title: String,
        body: String,
        base: String,
    },
    Push,
    /// Review-thread writes, by the thread's GraphQL node id.
    Resolve(String),
    Reopen(String),
    Reply {
        thread: String,
        body: String,
    },
}

fn run(mut cmd: Command, input: Option<Value>) -> Result<String> {
    let program = cmd.get_program().to_string_lossy().to_string();
    let mut child = cmd
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start {program}. {e}"))?;
    let sent = if let Some(body) = input {
        child.stdin.take().unwrap().write_all(body.to_string().as_bytes())
    } else {
        Ok(())
    };
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let error = String::from_utf8_lossy(&out.stderr);
        let detail = error.trim().chars().take(420).collect::<String>();
        return Err(if detail.is_empty() {
            format!("{program} failed ({})", out.status)
        } else {
            detail
        });
    }
    sent.map_err(|e| e.to_string())?;
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

fn gh_command() -> Command {
    gh_command_with(
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// Resolves `gh` on `path_env` first, then the standard user and Homebrew folders Finder omits
/// (`slice_core::harness::fallback_bin_dirs`), and passes the extended `PATH` without clearing
/// the rest of the environment.
fn gh_command_with(
    path_env: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Command {
    use std::path::PathBuf;
    let home = home.map(PathBuf::from);
    let mut paths: Vec<PathBuf> = Vec::new();
    for dir in std::env::split_paths(path_env.unwrap_or_default())
        .chain(slice_core::harness::fallback_bin_dirs(home.as_deref()))
    {
        if !dir.is_absolute() || paths.contains(&dir) {
            continue;
        }
        paths.push(dir);
    }
    let exe = paths.iter().map(|dir| dir.join("gh")).find(|p| {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            if !p.metadata().is_ok_and(|m| m.is_file()) {
                return false;
            }
            let Ok(c_path) = std::ffi::CString::new(p.as_os_str().as_bytes()) else {
                return false;
            };
            unsafe extern "C" {
                fn access(path: *const std::ffi::c_char, mode: std::ffi::c_int) -> std::ffi::c_int;
            }
            const X_OK: std::ffi::c_int = 1;
            // SAFETY: `c_path` is a NUL-terminated path and `access` only queries permissions.
            unsafe { access(c_path.as_ptr(), X_OK) == 0 }
        }
        #[cfg(not(unix))]
        {
            p.is_file()
        }
    });
    let mut cmd = match exe {
        Some(path) => Command::new(path),
        None => Command::new("gh"),
    };
    if let Ok(joined) = std::env::join_paths(&paths) {
        cmd.env("PATH", joined);
    }
    cmd
}

fn api(method: &str, endpoint: &str, body: Option<Value>, pages: bool) -> Result<Value> {
    let mut cmd = gh_command();
    cmd.args(["api", "--hostname", "github.com", "--method", method, endpoint]);
    if pages {
        cmd.args(["--paginate", "--slurp"]);
    }
    if body.is_some() {
        cmd.args(["--input", "-"]);
    }
    let raw = run(cmd, body)?;
    serde_json::from_str(&raw).map_err(|e| format!("Invalid GitHub response. {e}"))
}

/// One GraphQL request through `gh api graphql`, the body on stdin.
fn graphql(query: &str, variables: Value) -> Result<Value> {
    graphql::data(api("POST", "graphql", Some(graphql::body(query, variables)), false)?)
}

/// A read that GitHub's gateway timed out is tried once more. Writes never are.
fn read(query: &str, variables: Value) -> Result<Value> {
    graphql(query, variables.clone()).or_else(|e| {
        if graphql::transient(&e) {
            graphql(query, variables)
        } else {
            Err(e)
        }
    })
}

fn get(endpoint: &str) -> Result<Value> {
    api("GET", endpoint, None, false)
}
fn list(endpoint: &str) -> Result<Vec<Value>> {
    let pages = api("GET", &format!("{endpoint}?per_page=100"), None, true)?;
    let pages: Vec<Vec<Value>> = serde_json::from_value(pages).map_err(|e| e.to_string())?;
    Ok(pages.into_iter().flatten().collect())
}

/// The changed files of the pull request at REST `endpoint` (`repos/<name>/pulls/<n>`).
fn files(endpoint: &str) -> Result<Vec<FileDiff>> {
    list(&format!("{endpoint}/files"))?
        .iter()
        .map(|f| {
            let mut file = FileDiff::new(&required(f, "filename")?, f["patch"].as_str().unwrap_or(""));
            file.blob = f["sha"].as_str().map(str::to_owned);
            file.previous = f["previous_filename"].as_str().map(str::to_owned);
            Ok(file)
        })
        .collect()
}

/// Runs three reads at once and waits for all of them. One that panics is an error like any other.
fn together<A: Send, B: Send, C: Send>(
    a: impl FnOnce() -> Result<A> + Send,
    b: impl FnOnce() -> Result<B> + Send,
    c: impl FnOnce() -> Result<C> + Send,
) -> (Result<A>, Result<B>, Result<C>) {
    fn joined<T>(read: std::thread::ScopedJoinHandle<'_, Result<T>>) -> Result<T> {
        read.join().unwrap_or_else(|_| Err("GitHub worker stopped.".into()))
    }
    std::thread::scope(|scope| {
        let (a, b, c) = (scope.spawn(a), scope.spawn(b), scope.spawn(c));
        (joined(a), joined(b), joined(c))
    })
}

/// [`Repo::detail`]'s reads put together, with errors in that order. `meta` gives the REST pull request as it was after
/// the files were read: the last check that they are of the head and base GraphQL named.
fn whole(
    n: u32,
    (mut pr, sha, changed): (PullRequest, String, Option<u64>),
    files: Result<Vec<FileDiff>>,
    comments: Result<Vec<Value>>,
    reviews: Result<Vec<Value>>,
    meta: impl FnOnce() -> Result<Value>,
) -> Result<(PullRequest, String)> {
    pr.files = files?;
    if changed.is_some_and(|count| count != pr.files.len() as u64) {
        return Err("GitHub returned an incomplete file list. Review this PR on GitHub.".into());
    }
    // Inline review comments live in `threads`; the timeline keeps the rest.
    let mut feed = comments?;
    feed.extend(reviews?);
    feed.sort_by(|a, b| timestamp(a).cmp(timestamp(b)));
    pr.comments = feed.iter().filter_map(comment).collect();
    let meta = meta()?;
    if number(&meta)? != n || meta["head"]["sha"] != sha.as_str() || meta["base"]["ref"] != pr.base.as_str() {
        return Err("This pull request changed while loading. Refresh to load the latest version.".into());
    }
    Ok((pr, sha))
}

pub(crate) fn slug(url: &str) -> Result<String> {
    let error = "Choose a Git checkout with a github.com origin (HTTPS or SSH).";
    let rest = ["https://github.com/", "git@github.com:", "ssh://git@github.com/"]
        .into_iter()
        .find_map(|prefix| url.strip_prefix(prefix))
        .ok_or(error)?
        .trim_end_matches('/');
    let name = rest.strip_suffix(".git").unwrap_or(rest);
    if name.split('/').count() != 2
        || name
            .split('/')
            .any(|s| matches!(s, "" | "." | "..") || !s.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)))
    {
        return Err(error.into());
    }
    Ok(name.to_owned())
}

fn required(v: &Value, key: &str) -> Result<String> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(String::from)
        .ok_or_else(|| format!("GitHub did not return {key}."))
}

fn number(v: &Value) -> Result<u32> {
    v["number"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| "Missing pull request number.".into())
}

fn login() -> Result<String> {
    required(&get("user")?, "login")
}

/// The GraphQL variables naming repository `name` (`owner/name`).
fn variables(name: &str) -> Value {
    let (owner, name) = name.split_once('/').unwrap_or((name, ""));
    json!({"owner":owner,"name":name})
}

/// Every page of repository `name`'s open PRs, as GitHub sent them.
fn list_pages(name: &str) -> Result<Vec<Value>> {
    let mut pages = vec![];
    let mut vars = variables(name);
    for _ in 0..25 {
        let data = read(graphql::LIST, vars.clone())?;
        let next = graphql::next_page(&data);
        pages.push(data);
        match next {
            Some(cursor) if vars["after"] != cursor.as_str() => vars["after"] = json!(cursor),
            _ => break,
        }
    }
    Ok(pages)
}

/// The PRs in `pages`, in order, as `login` sees them.
fn listed(pages: &[Value], login: &str) -> Result<Vec<PullRequest>> {
    let mut prs = vec![];
    for page in pages {
        prs.extend(graphql::list(page, login)?);
    }
    Ok(prs)
}
pub use slice_core::initials;

impl Repo {
    /// Reads the checkout on its own machine, which also canonicalizes its path there.
    /// A host whose connection was lost is reconnected first. With the open PRs and the default branch, as
    /// [`Repo::list`] gives them.
    pub fn connect(location: Location) -> Result<(Self, Vec<PullRequest>, Option<merged::Head>)> {
        let backend = location.backend();
        backend.connect()?;
        let checkout = backend.checkout(location.path())?;
        let name = slug(&checkout.origin)?;
        // Together, not in turn. Errors are taken in this order, whichever read ends first.
        let endpoint = format!("repos/{name}");
        let (login, info, pages) = together(login, || get(&endpoint), || list_pages(&name));
        let (login, info) = (login?, info?);
        if !required(&info, "full_name")?.eq_ignore_ascii_case(&name) {
            return Err("The repository moved. Update origin first.".into());
        }
        let methods = Method::ALL
            .into_iter()
            .filter(|m| {
                let key = match m {
                    Method::Merge => "allow_merge_commit",
                    Method::Squash => "allow_squash_merge",
                    Method::Rebase => "allow_rebase_merge",
                };
                info[key] != false
            })
            .collect();
        let repo = Self {
            location: location.at(checkout.path),
            name,
            login,
            branch: checkout.branch,
            commit: checkout.head,
            base: required(&info, "default_branch")?,
            methods,
        };
        let pages = pages?;
        let head = pages.first().and_then(merged::Head::of);
        let prs = listed(&pages, &repo.login)?;
        Ok((repo, prs, head))
    }

    /// The open PRs, newest first, with checks: one GraphQL request per 40 PRs (up to 1,000), no Git. Whether each can
    /// merge comes with its detail. And where the default branch was when the read began, if GitHub said.
    pub fn list(&self) -> Result<(Vec<PullRequest>, Option<merged::Head>)> {
        let pages = list_pages(&self.name)?;
        let head = pages.first().and_then(merged::Head::of);
        Ok((listed(&pages, &self.login)?, head))
    }

    /// Where the default branch is, if GitHub says: one small request.
    pub fn head(&self) -> Result<Option<merged::Head>> {
        Ok(merged::Head::of(&read(
            graphql::DEFAULT_BRANCH,
            self.variables(None),
        )?))
    }

    pub fn url(&self, n: u32) -> String {
        format!("https://github.com/{}/pull/{n}", self.name)
    }

    fn variables(&self, n: Option<u32>) -> Value {
        let mut vars = variables(&self.name);
        if let Some(n) = n {
            vars["n"] = json!(n);
        }
        vars
    }

    /// One PR in any state (open, draft, closed, merged). Checks, threads and readiness come
    /// from GraphQL; files, top-level comments and review verdicts from REST. Fails if the
    /// head moved while reading.
    pub fn detail(&self, n: u32) -> Result<(PullRequest, String)> {
        let endpoint = format!("repos/{}/pulls/{n}", self.name);
        let first = self.summary_of(n)?;
        // Together, not in turn: the head check below covers all three, so it stays last. Errors
        // are taken in this order, whichever read ends first.
        let (files, comments, reviews) = together(
            || files(&endpoint),
            || list(&format!("repos/{}/issues/{n}/comments", self.name)),
            || list(&format!("{endpoint}/reviews")),
        );
        whole(n, first, files, comments, reviews, || get(&endpoint))
    }

    /// [`Repo::detail`] for a PR whose list row named `head` and `base` before this call: all reads start at once.
    /// The files belong to them because GitHub named the same two before the files (the row) and after them (the
    /// check, which starts when the files end). GraphQL can answer on either side of the files, so when it names others
    /// the files are read again, and checked again, as `detail` does.
    pub fn detail_listed(&self, n: u32, head: &str, base: &str) -> Result<(PullRequest, String)> {
        let endpoint = format!("repos/{}/pulls/{n}", self.name);
        let ((first, checked), comments, reviews) = std::thread::scope(|scope| {
            let first = scope.spawn(|| self.summary_of(n));
            let (checked, comments, reviews) = together(
                || files(&endpoint).map(|files| (files, get(&endpoint))),
                || list(&format!("repos/{}/issues/{n}/comments", self.name)),
                || list(&format!("{endpoint}/reviews")),
            );
            let first = first.join().unwrap_or_else(|_| Err("GitHub worker stopped.".into()));
            ((first, checked), comments, reviews)
        });
        let first = first?;
        if first.1 != head || first.0.base != base {
            return whole(n, first, files(&endpoint), comments, reviews, || get(&endpoint));
        }
        let (files, meta) = checked?;
        whole(n, first, Ok(files), comments, reviews, || meta)
    }

    /// What GraphQL gives of PR `n`, its head sha and how many files it changes.
    pub fn summary_of(&self, n: u32) -> Result<(PullRequest, String, Option<u64>)> {
        graphql::detail(&read(graphql::DETAIL, self.variables(Some(n)))?, &self.login, n)
    }

    /// PR `n`'s changed files with their patches, as [`Repo::detail`] reads them, at head commit `head`. REST GETs
    /// only. Fails if the head is no longer `head`.
    pub fn files_at(&self, n: u32, head: &str) -> Result<Vec<FileDiff>> {
        let endpoint = format!("repos/{}/pulls/{n}", self.name);
        let files = files(&endpoint)?;
        if get(&endpoint)?["head"]["sha"] != head {
            return Err("This pull request changed while loading. Refresh to load the latest version.".into());
        }
        Ok(files)
    }

    /// A PR's commits, newest first, at most 100, without files. REST GET only.
    pub fn commits(&self, n: u32) -> Result<Vec<slice_core::Commit>> {
        commits::list(api("GET", &format!("repos/{}/pulls/{n}/commits?per_page=100", self.name), None, true)?)
    }

    /// One commit's files with their patches, read like [`Repo::detail`] reads a PR's.
    pub fn commit_files(&self, sha: &str) -> Result<Vec<FileDiff>> {
        let sha = commits::commit_id(sha)?;
        let pages = api("GET", &format!("repos/{}/commits/{sha}?per_page=100", self.name), None, true)?;
        commits::files(pages, sha)
    }

    /// Publishes a commit status on `sha` (`POST repos/{name}/statuses/{sha}`): `state` success, pending, failure or
    /// error. A write: never retried.
    pub fn set_status(&self, sha: &str, context: &str, state: &str, description: &str) -> Result<()> {
        let sha = commits::commit_id(sha)?;
        let body = json!({"state": state, "context": context, "description": description});
        api("POST", &format!("repos/{}/statuses/{sha}", self.name), Some(body), false).map(|_| ())
    }

    pub fn apply(&self, action: Action, n: u32, sha: &str, base: &str) -> Result<Option<u32>> {
        if login()? != self.login {
            return Err("GitHub account changed. Refresh first.".into());
        }
        // Thread writes don't depend on the reviewed commit.
        let thread = match &action {
            Action::Resolve(id) => Some((graphql::RESOLVE, json!({"thread":id}))),
            Action::Reopen(id) => Some((graphql::REOPEN, json!({"thread":id}))),
            Action::Reply { thread, body } => Some((graphql::REPLY, json!({"thread":thread,"body":body}))),
            _ => None,
        };
        if let Some((mutation, variables)) = thread {
            graphql(mutation, variables)?;
            return Ok(None);
        }
        if matches!(action, Action::Push | Action::Create { .. }) {
            let backend = self.location.backend();
            backend.connect()?;
            let checkout = backend.checkout(self.location.path())?;
            if self.branch.is_empty()
                || self.commit.is_empty()
                || checkout.branch != self.branch
                || checkout.head != self.commit
                || !slug(&checkout.origin)?.eq_ignore_ascii_case(&self.name)
            {
                return Err("The checkout changed. Refresh before continuing.".into());
            }
            if matches!(action, Action::Push) {
                if !slug(&checkout.push)?.eq_ignore_ascii_case(&self.name) {
                    return Err("The push destination differs from the connected repository.".into());
                }
                // The repository's machine re-reads every field and pushes with its own Git.
                backend.push(&checkout)?;
                return Ok(None);
            }
            let head = encode(&self.branch);
            let remote = get(&format!("repos/{}/git/ref/heads/{head}", self.name))
                .map_err(|e| format!("Check that {} has been pushed. {e}", self.branch))?;
            if remote["object"]["sha"] != self.commit {
                return Err("Local and remote commits differ. Sync the branch before creating a PR.".into());
            }
        } else {
            check_head(&get(&format!("repos/{}/pulls/{n}", self.name))?, sha, base)?;
        }
        let (method, endpoint, body) = request(&action, n, sha, &self.branch);
        let result = api(method, &format!("repos/{}/{endpoint}", self.name), Some(body), false)?;
        match action {
            Action::Merge(_) if result["merged"] != true => Err("GitHub did not merge this pull request.".into()),
            Action::Close if result["state"] != "closed" => Err("GitHub did not close this pull request.".into()),
            Action::Create { .. } => number(&result).map(Some),
            _ => Ok(None),
        }
    }
}

/// A change to something a review already put on a pull request, by its GraphQL node id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    /// Replace an inline review comment's body.
    Comment { id: String, body: String },
    /// In review `id`'s summary, replace the text `old` with `new` (a chapter or global
    /// comment it carried). The rest of the summary stays as GitHub has it.
    Summary { id: String, old: String, new: String },
}

/// The reviewer's latest review on a pull request, as GitHub has it: its node id and its
/// inline comments (node id, path, body) in GitHub's order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Landed {
    pub review: String,
    pub comments: Vec<(String, String, String)>,
}

impl Repo {
    /// The review this account last left on PR `n`: read right after posting one, to learn
    /// the ids of what it became.
    pub fn landed(&self, n: u32) -> Result<Landed> {
        let mut vars = self.variables(Some(n));
        vars["login"] = json!(self.login);
        graphql::landed(&read(graphql::LANDED, vars)?)
    }

    /// Apply `edits` in order. Each is safe to repeat: a summary whose old text is gone and
    /// whose new text is there is left alone, and a comment gets the same body again. Returns
    /// the indexes of the summary edits not sent because their old text is in the summary more
    /// than once: Slice can't tell which is the comment.
    pub fn edit(&self, edits: &[Edit]) -> Result<Vec<usize>> {
        if edits.is_empty() {
            return Ok(Vec::new());
        }
        if login()? != self.login {
            return Err("GitHub account changed. Refresh first.".into());
        }
        let mut unsure = Vec::new();
        for (i, edit) in edits.iter().enumerate() {
            match edit {
                Edit::Comment { id, body } => {
                    graphql(graphql::UPDATE_COMMENT, json!({"id":id,"body":body}))?;
                }
                Edit::Summary { id, old, new } => {
                    let body = graphql::review_body(&read(graphql::REVIEW_BODY, json!({"id":id}))?)?;
                    match replace_once(&body, old, new) {
                        Replaced::Body(body) => {
                            graphql(graphql::UPDATE_REVIEW, json!({"id":id,"body":body}))?;
                        }
                        Replaced::Unchanged => {}
                        Replaced::Unsure => unsure.push(i),
                    }
                }
            }
        }
        Ok(unsure)
    }
}

/// A summary edit's outcome ([`replace_once`]).
#[derive(Debug, PartialEq, Eq)]
enum Replaced {
    Body(String),
    /// Nothing to change: `new` is already there in its place, or `old` is gone (rewritten on
    /// GitHub, so left as it is).
    Unchanged,
    /// `old` is there more than once: the comment can't be told from the rest.
    Unsure,
}

/// `body` with `old` replaced by `new`. `old` counts only as whole lines (a chapter or global
/// comment is its own lines of the summary), and only when it is there once: the same words in
/// another chapter, the reader's own text, or a longer comment are never rewritten.
fn replace_once(body: &str, old: &str, new: &str) -> Replaced {
    if old.is_empty() || old == new {
        return Replaced::Unchanged;
    }
    // A match lying wholly inside a match of the other text is part of it, not a copy: `old`
    // inside a `new` already there (a rerun after `old` grew into `new`), and `new` inside the
    // `old` it is cut down from ("Add tests." in "Add tests.\nCover refunds.").
    let inside = |at: usize, len: usize, of: &[usize], of_len: usize| {
        len < of_len && of.iter().any(|&o| o <= at && at + len <= o + of_len)
    };
    let all_news = lines_at(body, new);
    let all_olds = lines_at(body, old);
    let news: Vec<usize> = all_news
        .iter()
        .copied()
        .filter(|&at| !inside(at, new.len(), &all_olds, old.len()))
        .collect();
    let olds: Vec<usize> = all_olds
        .iter()
        .copied()
        .filter(|&at| !inside(at, old.len(), &all_news, new.len()))
        .collect();
    match (&olds[..], news.is_empty()) {
        ([], _) => Replaced::Unchanged,
        // `new` is there too (written on GitHub by hand, or the reader's own words): either could
        // be the comment.
        ([_], false) => Replaced::Unsure,
        ([at], true) => Replaced::Body(format!("{}{new}{}", &body[..*at], &body[at + old.len()..])),
        _ => Replaced::Unsure,
    }
}

/// Where `text` is in `body` as whole lines: from a line's start to a line's end.
fn lines_at(body: &str, text: &str) -> Vec<usize> {
    body.match_indices(text)
        .map(|(at, _)| at)
        .filter(|&at| {
            let end = at + text.len();
            (at == 0 || body[..at].ends_with('\n'))
                && (end == body.len() || body[end..].starts_with(['\n', '\r']))
        })
        .collect()
}

fn encode(name: &str) -> String {
    name.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_./~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn check_head(meta: &Value, sha: &str, base: &str) -> Result<()> {
    if sha.is_empty() || meta["state"] != "open" || meta["head"]["sha"] != sha || meta["base"]["ref"] != base {
        return Err("This pull request changed. Refresh and review the latest version.".into());
    }
    Ok(())
}

fn request(action: &Action, n: u32, sha: &str, branch: &str) -> (&'static str, String, Value) {
    let pr = format!("pulls/{n}");
    match action {
        Action::Comment(body) => ("POST", format!("issues/{n}/comments"), json!({"body":body})),
        Action::Review { event, body, comments } => {
            let mut data = json!({"event":event,"body":body,"commit_id":sha});
            if !comments.is_empty() {
                data["comments"] = Value::Array(comments.iter().map(Inline::payload).collect());
            }
            ("POST", format!("{pr}/reviews"), data)
        }
        Action::Line(note) => {
            let mut data = note.payload();
            data["commit_id"] = json!(sha);
            ("POST", format!("{pr}/comments"), data)
        }
        Action::Close => ("PATCH", pr, json!({"state":"closed"})),
        Action::Merge(method) => ("PUT", format!("{pr}/merge"), json!({"sha":sha,"merge_method":method.key()})),
        Action::Create { title, body, base } => ("POST", "pulls".into(), json!({"head":branch,"base":base,"title":title,"body":body})),
        Action::Push => unreachable!("Git handles pushes"),
        Action::Resolve(_) | Action::Reopen(_) | Action::Reply { .. } => unreachable!("GraphQL handles threads"),
    }
}

fn timestamp(v: &Value) -> &str {
    v["submitted_at"].as_str().or_else(|| v["created_at"].as_str()).unwrap_or("")
}

/// Seconds since the Unix epoch of GitHub's `2026-12-14T09:10:00Z`; None if it is not one.
fn unix(iso: &str) -> Option<i64> {
    let b = iso.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| iso.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from 1970-01-01 to the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?)
}

/// How long before `now` (Unix seconds) GitHub's timestamp `iso` was: "4 min ago",
/// "2 hours ago". Empty when GitHub sent none.
pub fn ago_at(iso: &str, now: i64) -> String {
    unix(iso).map_or_else(String::new, |at| crate::views::review::dialogs::posted::ago((now - at) as f64))
}

/// [`ago_at`] against the clock.
pub(crate) fn ago(iso: &str) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    ago_at(iso, now)
}

/// A top-level comment or review verdict for the timeline.
fn comment(v: &Value) -> Option<PrComment> {
    let author = v["user"]["login"].as_str().unwrap_or("ghost").to_owned();
    let bot = v["user"]["type"] == "Bot" || author.ends_with("[bot]");
    let body = v["body"].as_str().unwrap_or("").to_owned();
    let verdict = match v["state"].as_str() {
        Some("APPROVED") => Some(Verdict::Approved),
        Some("CHANGES_REQUESTED") => Some(Verdict::ChangesRequested),
        Some("DISMISSED") => Some(Verdict::Dismissed),
        _ => None,
    };
    if body.is_empty() && verdict.is_none() {
        return None;
    }
    Some(PrComment {
        author_initials: initials(&author),
        author,
        age: ago(timestamp(v)),
        at: timestamp(v).to_owned(),
        verdict,
        body,
        location: None,
        bot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_that_panics_is_an_error_and_keeps_the_others() {
        let (a, b, c) = together(
            || Err::<(), _>("No files".into()),
            || -> Result<()> { panic!("expected in this test") },
            || Ok(3),
        );
        assert_eq!(a, Err("No files".into()));
        assert_eq!(b, Err("GitHub worker stopped.".into()));
        assert_eq!(c, Ok(3));
    }

    #[test]
    fn only_single_github_origins_are_accepted() {
        for url in [
            "git@github.com:org/one.git",
            "ssh://git@github.com/org/one",
            "https://github.com/org/one.git",
        ] {
            assert_eq!(slug(url).unwrap(), "org/one");
        }
        for url in [
            "https://github.com.example.org/org/one",
            "https://github.com/../one",
            "https://github.com/org/one\nhttps://github.com/org/two",
            "git@github.com:org/repo/extra",
        ] {
            assert!(slug(url).is_err());
        }
    }

    #[test]
    fn merge_methods_pin_the_reviewed_head() {
        for (method, key) in Method::ALL.into_iter().zip(["merge", "squash", "rebase"]) {
            let (verb, path, body) = request(&Action::Merge(method), 9, "abc", "");
            assert_eq!((verb, path.as_str()), ("PUT", "pulls/9/merge"));
            assert_eq!(body, json!({"merge_method":key,"sha":"abc"}));
        }
        assert!(
            check_head(
                &json!({"state":"open","head":{"sha":"abc"},"base":{"ref":"release"}}),
                "abc",
                "main"
            )
            .is_err()
        );
    }

    #[test]
    fn timeline_entries_keep_the_time_and_show_a_relative_age_and_verdict() {
        let review = json!({"user":{"login":"ben","type":"User"},"body":"","state":"APPROVED","submitted_at":"2026-12-14T15:40:00Z"});
        let c = comment(&review).unwrap();
        assert_eq!((c.at.as_str(), c.verdict, c.body.as_str()), ("2026-12-14T15:40:00Z", Some(Verdict::Approved), ""));
        assert!(c.age.ends_with(" ago") || c.age == "just now", "{}", c.age);
        let note = json!({"user":{"login":"sam"},"body":"Hi","created_at":"2026-12-14T09:10:00Z"});
        let c = comment(&note).unwrap();
        assert_eq!((c.at.as_str(), c.verdict, c.body.as_str()), ("2026-12-14T09:10:00Z", None, "Hi"));
        assert!(comment(&json!({"user":{"login":"x"},"body":"","state":"COMMENTED"})).is_none());

        let now = unix("2026-12-14T16:00:00Z").unwrap();
        assert_eq!(unix("1970-01-02T00:00:01Z"), Some(86_401));
        assert_eq!(unix("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(ago_at("2026-12-14T15:40:00Z", now), "20 min ago");
        assert_eq!(ago_at("2026-12-14T09:10:00Z", now), "6 hours ago");
        assert_eq!(ago_at("2026-12-12T09:10:00Z", now), "2 days ago");
        assert_eq!(ago_at("", now), "");
        assert_eq!(ago_at("yesterday", now), "");
    }

    #[test]
    fn a_summary_edit_replaces_only_the_old_text_once() {
        let body = "Mine.\n\n**Chapter**\nSplit it.";
        assert_eq!(
            replace_once(body, "Split it.", "Split it in two."),
            Replaced::Body("Mine.\n\n**Chapter**\nSplit it in two.".into())
        );
        assert_eq!(
            replace_once("Rewritten on GitHub", "Split it.", "Two."),
            Replaced::Unchanged,
            "gone: left alone"
        );
        assert_eq!(replace_once("Same", "Same", "Same"), Replaced::Unchanged);
        let Replaced::Body(grown) =
            replace_once("A\n\nSplit it.", "Split it.", "Split it. Also here.")
        else {
            panic!()
        };
        assert_eq!(grown, "A\n\nSplit it. Also here.");
        assert_eq!(
            replace_once(&grown, "Split it.", "Split it. Also here."),
            Replaced::Unchanged,
            "a rerun changes nothing"
        );
        let Replaced::Body(longer) =
            replace_once("A\n\nSplit it.", "Split it.", "Split it.\nAnd test it.")
        else {
            panic!()
        };
        assert_eq!(
            replace_once(&longer, "Split it.", "Split it.\nAnd test it."),
            Replaced::Unchanged,
            "nor when it grew a line"
        );
        assert_eq!(
            replace_once("Split it.", "Split it.", "Split"),
            Replaced::Body("Split".into())
        );
        assert_eq!(
            replace_once("Split", "Split it.", "Split"),
            Replaced::Unchanged
        );
        // Cut down to its first line: the rest goes, and a rerun changes nothing.
        let Replaced::Body(shorter) = replace_once(
            "A\n\nAdd tests.\nCover refunds.",
            "Add tests.\nCover refunds.",
            "Add tests.",
        ) else {
            panic!("a shorter edit is sent")
        };
        assert_eq!(shorter, "A\n\nAdd tests.");
        assert_eq!(
            replace_once(&shorter, "Add tests.\nCover refunds.", "Add tests."),
            Replaced::Unchanged
        );
        assert_eq!(replace_once("x", "", "y"), Replaced::Unchanged);
        assert_eq!(
            replace_once("A\r\n\r\nSplit it.\r\n", "Split it.", "Two."),
            Replaced::Body("A\r\n\r\nTwo.\r\n".into())
        );
    }

    #[test]
    fn a_summary_edit_never_rewrites_text_it_cant_tell_is_the_comment() {
        // The same words in another chapter, or in the reader's own text: not sent.
        let twice = "Add tests.\n\n**First**\nAdd tests.\n\n**Second**\nAdd tests.";
        assert_eq!(
            replace_once(twice, "Add tests.", "Add tests for refunds."),
            Replaced::Unsure
        );
        assert_eq!(
            replace_once(
                "Add tests.\n\n**Chapter**\nAdd tests.",
                "Add tests.",
                "Cover it."
            ),
            Replaced::Unsure
        );
        // Inside a longer comment or line: not the comment, so only the whole line is.
        let inside =
            "Mine: Add tests. Please.\n\n**First**\nAdd tests. And docs.\n\n**Second**\nAdd tests.";
        assert_eq!(
            replace_once(inside, "Add tests.", "Cover it."),
            Replaced::Body("Mine: Add tests. Please.\n\n**First**\nAdd tests. And docs.\n\n**Second**\nCover it.".into())
        );
        assert_eq!(
            replace_once("**Nit:** Add tests. Now.", "Add tests.", "Cover it."),
            Replaced::Unchanged,
            "only part of a line"
        );
        // The chapter line already rewritten to `new` on GitHub by hand: the one `old` left is
        // the reader's own text, so it stays.
        assert_eq!(
            replace_once(
                "Add tests.\n\n**Chapter**\nCover refunds.",
                "Add tests.",
                "Cover refunds."
            ),
            Replaced::Unsure
        );
    }

    #[test]
    fn range_comments_keep_side_path_and_body() {
        let action = Action::Line(Inline {
            body: "@file\ntext".into(),
            path: "a b.rs".into(),
            left: true,
            start: 4,
            end: 6,
        });
        let (_, _, body) = request(&action, 8, "a1", "");
        assert_eq!(
            body,
            json!({"body":"@file\ntext","path":"a b.rs","commit_id":"a1","line":6,"side":"LEFT","start_line":4,"start_side":"LEFT"})
        );
    }

    #[cfg(unix)]
    #[test]
    fn gh_falls_back_to_user_and_homebrew_paths_after_path() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let local_bin = home.join(".local/bin");
        let path_bin = tmp.path().join("path-bin");
        let empty = tmp.path().join("empty");
        std::fs::create_dir_all(&local_bin).unwrap();
        std::fs::create_dir_all(&path_bin).unwrap();
        std::fs::create_dir_all(&empty).unwrap();
        let make_gh = |dir: &std::path::Path| {
            let p = dir.join("gh");
            std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let fallback_gh = make_gh(&local_bin);
        let cmd = gh_command_with(Some(empty.as_os_str()), Some(home.as_os_str()));
        assert_eq!(cmd.get_program(), fallback_gh.as_os_str());
        let env_path = cmd
            .get_envs()
            .find(|(k, _)| *k == "PATH")
            .and_then(|(_, v)| v)
            .expect("extended PATH");
        let dirs: Vec<std::path::PathBuf> = std::env::split_paths(env_path).collect();
        assert!(dirs.contains(&local_bin));
        assert!(dirs.contains(&std::path::PathBuf::from("/opt/homebrew/bin")));
        let path_gh = make_gh(&path_bin);
        let cmd = gh_command_with(Some(path_bin.as_os_str()), Some(home.as_os_str()));
        assert_eq!(cmd.get_program(), path_gh.as_os_str(), "PATH wins over fallback");
        // A file with no execute bits is unconditionally rejected in favor of fallback_gh.
        std::fs::set_permissions(&path_gh, std::fs::Permissions::from_mode(0o644)).unwrap();
        let cmd = gh_command_with(Some(path_bin.as_os_str()), Some(home.as_os_str()));
        assert_eq!(cmd.get_program(), fallback_gh.as_os_str());
        // A file executable only by others (0641) is skipped whenever the OS refuses execution.
        std::fs::set_permissions(&path_gh, std::fs::Permissions::from_mode(0o641)).unwrap();
        let can_exec = Command::new(&path_gh).output().is_ok();
        let cmd = gh_command_with(Some(path_bin.as_os_str()), Some(home.as_os_str()));
        if can_exec {
            assert_eq!(cmd.get_program(), path_gh.as_os_str());
        } else {
            assert_eq!(cmd.get_program(), fallback_gh.as_os_str());
        }
    }
}
