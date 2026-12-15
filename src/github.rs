//! GitHub.com pull requests. Called on worker threads only. Authentication stays
//! with gh and Git. Every request names the repository explicitly. Git runs on the
//! repository's machine through its backend; `gh` always runs on this computer.
use std::io::Write;
use std::process::{Command, Stdio};

use crate::local::Location;
use crate::state::{FileDiff, PrComment, PullRequest};
use serde_json::{Value, json};

mod graphql;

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

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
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
    #[allow(dead_code)] // Lane B (review threads) sends these.
    Resolve(String),
    #[allow(dead_code)]
    Reopen(String),
    #[allow(dead_code)]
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

fn api(method: &str, endpoint: &str, body: Option<Value>, pages: bool) -> Result<Value> {
    let mut cmd = Command::new("gh");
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

fn get(endpoint: &str) -> Result<Value> {
    api("GET", endpoint, None, false)
}
fn list(endpoint: &str) -> Result<Vec<Value>> {
    let pages = api("GET", &format!("{endpoint}?per_page=100"), None, true)?;
    let pages: Vec<Vec<Value>> = serde_json::from_value(pages).map_err(|e| e.to_string())?;
    Ok(pages.into_iter().flatten().collect())
}

fn slug(url: &str) -> Result<String> {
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
pub use slice_core::initials;

impl Repo {
    /// Reads the checkout on its own machine, which also canonicalizes its path there.
    /// A host whose connection was lost is reconnected first.
    pub fn connect(location: Location) -> Result<(Self, Vec<PullRequest>)> {
        let backend = location.backend();
        backend.connect()?;
        let checkout = backend.checkout(location.path())?;
        let name = slug(&checkout.origin)?;
        let login = login()?;
        let info = get(&format!("repos/{name}"))?;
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
        let prs = repo.list()?;
        Ok((repo, prs))
    }

    /// The open PRs (up to 100, newest first) with checks and readiness: one GraphQL
    /// request, no Git.
    pub fn list(&self) -> Result<Vec<PullRequest>> {
        let data = graphql(graphql::LIST, self.variables(None))?;
        graphql::list(&data, &self.login)
    }

    #[allow(dead_code)] // Lane D (Open on GitHub) uses it.
    pub fn url(&self, n: u32) -> String {
        format!("https://github.com/{}/pull/{n}", self.name)
    }

    fn variables(&self, n: Option<u32>) -> Value {
        let (owner, name) = self.name.split_once('/').unwrap_or((&self.name, ""));
        let mut vars = json!({"owner":owner,"name":name});
        if let Some(n) = n {
            vars["n"] = json!(n);
        }
        vars
    }

    /// One PR in any state (open, draft, closed, merged). Checks, threads and readiness come
    /// from GraphQL; files, top-level comments and review verdicts from REST. Fails if the
    /// head moved while reading.
    pub fn detail(&self, n: u32) -> Result<(PullRequest, String)> {
        let data = graphql(graphql::DETAIL, self.variables(Some(n)))?;
        let (mut pr, sha, changed) = graphql::detail(&data, &self.login, n)?;
        let endpoint = format!("repos/{}/pulls/{n}", self.name);
        for f in list(&format!("{endpoint}/files"))? {
            let mut file = FileDiff::new(&required(&f, "filename")?, f["patch"].as_str().unwrap_or(""));
            file.blob = f["sha"].as_str().map(str::to_owned);
            pr.files.push(file);
        }
        if changed.is_some_and(|count| count != pr.files.len() as u64) {
            return Err("GitHub returned an incomplete file list. Review this PR on GitHub.".into());
        }
        // Inline review comments live in `threads`; the timeline keeps the rest.
        let mut feed = list(&format!("repos/{}/issues/{n}/comments", self.name))?;
        feed.extend(list(&format!("{endpoint}/reviews"))?);
        feed.sort_by(|a, b| timestamp(a).cmp(timestamp(b)));
        pr.comments = feed.iter().filter_map(comment).collect();
        let meta = get(&endpoint)?;
        if number(&meta)? != n || meta["head"]["sha"] != sha.as_str() || meta["base"]["ref"] != pr.base.as_str() {
            return Err("This pull request changed while loading. Refresh to load the latest version.".into());
        }
        Ok((pr, sha))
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
/// A top-level comment or review verdict for the timeline.
fn comment(v: &Value) -> Option<PrComment> {
    let author = v["user"]["login"].as_str().unwrap_or("ghost").to_owned();
    let bot = v["user"]["type"] == "Bot" || author.ends_with("[bot]");
    let body = v["body"].as_str().unwrap_or("");
    let label = match v["state"].as_str() {
        Some("APPROVED") => "Approved",
        Some("CHANGES_REQUESTED") => "Requested changes",
        Some("DISMISSED") => "Review dismissed",
        _ => "",
    };
    let body = [label, body].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n");
    if body.is_empty() {
        return None;
    }
    Some(PrComment {
        author_initials: initials(&author),
        author,
        age: timestamp(v).chars().take(16).collect::<String>().replace('T', " "),
        body,
        location: None,
        bot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
