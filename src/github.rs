//! GitHub.com pull requests. Called on worker threads only. Authentication stays
//! with gh and Git. Every request names the repository explicitly.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::state::{ChecksState, FileDiff, PrComment, PrState, PullRequest};
use serde_json::{Value, json};

pub type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug)]
pub struct Repo {
    pub path: PathBuf,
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

fn git(path: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(path).args(args);
    run(cmd, None).map(|s| s.trim_end().to_owned())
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
pub fn initials(name: &str) -> String {
    name.chars().take(2).collect::<String>().to_uppercase()
}

impl Repo {
    pub fn connect(path: PathBuf) -> Result<(Self, Vec<PullRequest>)> {
        let path = path.canonicalize().map_err(|e| format!("Check the repository folder. {e}"))?;
        let name = slug(&git(&path, &["remote", "get-url", "origin"])?)?;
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
        let branch = git(&path, &["branch", "--show-current"])?;
        let commit = git(&path, &["rev-parse", "--verify", "HEAD"]).unwrap_or_default();
        let repo = Self {
            path,
            name,
            login,
            branch,
            commit,
            base: required(&info, "default_branch")?,
            methods,
        };
        let prs = list(&format!("repos/{}/pulls", repo.name))?
            .iter()
            .map(|v| repo.summary(v))
            .collect::<Result<_>>()?;
        Ok((repo, prs))
    }

    fn summary(&self, v: &Value) -> Result<PullRequest> {
        let author = v["user"]["login"].as_str().unwrap_or("ghost").to_owned();
        let mine = author.eq_ignore_ascii_case(&self.login);
        let requested = v["requested_reviewers"]
            .as_array()
            .is_some_and(|rs| rs.iter().any(|r| r["login"] == self.login));
        let mut head = required(&v["head"], "ref")?;
        if v["head"]["repo"]["full_name"]
            .as_str()
            .is_none_or(|n| !n.eq_ignore_ascii_case(&self.name))
        {
            head = v["head"]["label"].as_str().unwrap_or(&head).to_owned();
        }
        Ok(PullRequest {
            number: number(v)?,
            title: required(v, "title")?,
            body: v["body"].as_str().unwrap_or("").into(),
            author_initials: initials(&author),
            author,
            head,
            base: required(&v["base"], "ref")?,
            state: if v["draft"] == true { PrState::Draft } else { PrState::Open },
            checks: ChecksState::Pending,
            age: date(&v["created_at"]),
            additions: v["additions"].as_u64().unwrap_or(0) as usize,
            deletions: v["deletions"].as_u64().unwrap_or(0) as usize,
            review_requested: requested,
            mine,
            unread: false,
            comments: vec![],
            files: vec![],
        })
    }

    pub fn detail(&self, n: u32) -> Result<(PullRequest, String)> {
        let endpoint = format!("repos/{}/pulls/{n}", self.name);
        let meta = get(&endpoint)?;
        if meta["state"] != "open" || number(&meta)? != n {
            return Err("This PR is no longer open. Refresh the list.".into());
        }
        let sha = required(&meta["head"], "sha")?;
        let mut pr = self.summary(&meta)?;
        for f in list(&format!("{endpoint}/files"))? {
            let mut file = FileDiff::new(&required(&f, "filename")?, f["patch"].as_str().unwrap_or(""));
            file.blob = f["sha"].as_str().map(str::to_owned);
            pr.files.push(file);
        }
        if meta["changed_files"].as_u64().is_some_and(|count| count != pr.files.len() as u64) {
            return Err("GitHub returned an incomplete file list. Review this PR on GitHub.".into());
        }
        let mut feed = list(&format!("repos/{}/issues/{n}/comments", self.name))?;
        feed.extend(list(&format!("{endpoint}/comments"))?);
        feed.extend(list(&format!("{endpoint}/reviews"))?);
        feed.sort_by(|a, b| timestamp(a).cmp(timestamp(b)));
        pr.comments = feed.iter().filter_map(comment).collect();
        check_head(&get(&endpoint)?, &sha, &pr.base)?;
        Ok((pr, sha))
    }

    pub fn apply(&self, action: Action, n: u32, sha: &str, base: &str) -> Result<Option<u32>> {
        if login()? != self.login {
            return Err("GitHub account changed. Refresh first.".into());
        }
        if matches!(action, Action::Push | Action::Create { .. }) {
            if self.branch.is_empty()
                || self.commit.is_empty()
                || git(&self.path, &["branch", "--show-current"])? != self.branch
                || git(&self.path, &["rev-parse", "--verify", "HEAD"])? != self.commit
                || !slug(&git(&self.path, &["remote", "get-url", "origin"])?)?.eq_ignore_ascii_case(&self.name)
            {
                return Err("The checkout changed. Refresh before continuing.".into());
            }
            if matches!(action, Action::Push) {
                let url = git(&self.path, &["remote", "get-url", "--push", "--all", "origin"])?;
                if !slug(&url)?.eq_ignore_ascii_case(&self.name) {
                    return Err("The push destination differs from the connected repository.".into());
                }
                git(
                    &self.path,
                    &[
                        "push",
                        "--no-force",
                        "--no-follow-tags",
                        &url,
                        &format!("{}:refs/heads/{}", self.commit, self.branch),
                    ],
                )?;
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
    }
}

fn timestamp(v: &Value) -> &str {
    v["submitted_at"].as_str().or_else(|| v["created_at"].as_str()).unwrap_or("")
}
fn date(v: &Value) -> String {
    v.as_str().unwrap_or("").chars().take(10).collect()
}
fn comment(v: &Value) -> Option<PrComment> {
    let author = v["user"]["login"].as_str().unwrap_or("ghost").to_owned();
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
    let location = v["path"].as_str().and_then(|path| {
        v["line"]
            .as_u64()
            .or_else(|| v["original_line"].as_u64())
            .map(|line| (path.to_owned(), line as u32))
    });
    Some(PrComment {
        author_initials: initials(&author),
        author,
        age: timestamp(v).chars().take(16).collect::<String>().replace('T', " "),
        body,
        location,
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
