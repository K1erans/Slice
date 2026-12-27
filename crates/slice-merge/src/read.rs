//! AM-22's reads: one repository's rules file, review settings file and open pull requests, from GitHub into slice-core snapshots.
//!
//! Every REST read is conditional ([`Github::get`]), so an unchanged repository costs only 304s. GitHub's 404s have no
//! ETag, so a missing rules or review settings file is remembered with the commit it's missing at, and not asked for
//! again until the default branch moves ([`Reader::file`]). GraphQL fills what
//! REST lacks (review decision, unresolved threads, reviewers' write access, required checks, force pushes onto the
//! head), once per pull request whose REST reads changed, whose last read failed partway or that was read again before a
//! merge, or 10 minutes after its last GraphQL read.
//!
//! Without a rules file there is nothing to judge, only a check run saying so: then a pull request is just its head
//! commit from the list and the App's own check run ([`PrReader::head_only`]).
//!
//! Every fact about the code is read for the head sha `/pulls/{n}` gave, so a push mid-read can't mix two heads:
//! changed files and diffs come from `compare/{base sha}...{head}` (or, when it lists 300 and may be cut short,
//! from `/pulls/{n}/files`, read whole up to GitHub's 3,000 and trusted only if the head hasn't moved), check runs, statuses and suites from
//! `commits/{head}`, and required checks from GraphQL's object for that head. A base sha older than the base branch
//! can only add files to the diff (the head's merges of newer base commits), the safe side. The rest is per pull
//! request, not per commit: labels, body and mergeable state (the same `/pulls/{n}` reply as the head), comments
//! (each with its own times), reviews (each names the commit it reviewed) and the review decision and threads, which
//! GitHub resets or keeps across pushes by branch protection's own rules.

use crate::github::{Auth, Error, Github, Reply, Token};
use serde_json::Value;
use slice_core::rules::{Mergeable, ReviewDecision, RulesFile, SETTINGS_PATH, SettingsFile, Snapshot};
use std::collections::HashMap;

mod graphql;
mod rest;
#[cfg(test)]
mod tests;

pub(crate) use rest::decode_base64;

/// How long a pull request's GraphQL facts are kept while its REST reads stay unchanged.
const GRAPHQL_EVERY: i64 = 600;

/// The shared rules file, read only from the default branch.
pub const RULES_PATH: &str = ".github/slice-merge.yml";
/// The App's check run.
pub use slice_core::rules::app_report::CHECK_NAME;

/// One repository as GitHub shows it now.
#[derive(Clone, Debug, PartialEq)]
pub struct RepoRead {
    /// The default branch (`main`).
    pub default_branch: String,
    /// The rules file on the default branch.
    pub rules: RulesFile,
    /// The review settings file on the default branch.
    pub settings: SettingsFile,
    /// Open pull requests, by number, but those that couldn't be read. When `rules` is Missing, each one's snapshot
    /// holds only its head.
    pub prs: Vec<PrRead>,
    /// Each pull request left out of `prs`: its number, and a line saying which and why.
    pub errors: Vec<(u64, String)>,
}

/// One open pull request.
#[derive(Clone, Debug, PartialEq)]
pub struct PrRead {
    /// Its number.
    pub number: u64,
    /// Every fact but `jev` (the poller asks [`crate::jev`]), `head_since` included.
    pub snapshot: Snapshot,
    /// Each changed file's diff, for Jev.
    pub patches: Vec<FilePatch>,
    /// The App's own `Slice merge` check run on the head, left out of `snapshot.checks`.
    pub own_check: Option<OwnCheck>,
    /// Whether branch protection or a ruleset requires the App's own `Slice merge` check run on this pull request.
    /// `None` when this read didn't ask the ruleset, or GitHub didn't answer.
    pub own_check_required: Option<bool>,
    /// The base commit `/pulls/{n}` gave: a new one (the base branch moved on) is worth another merge attempt.
    pub base_sha: String,
    /// The commit the diff starts from (`compare`'s merge base, else the base commit): removed lines are read there.
    pub merge_base: String,
}

/// One changed file's diff as GitHub sent it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePatch {
    /// The path in the head commit.
    pub path: String,
    /// The path before a rename or copy; `None` when the file kept its path.
    pub previous: Option<String>,
    /// The unified diff hunks (REST `patch`). `None` when GitHub sent none (binary, or too large).
    pub patch: Option<String>,
}

/// The App's own check run on a head.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnCheck {
    /// The check run's ID.
    pub id: u64,
    /// `queued`, `in_progress` or `completed`.
    pub status: String,
    /// `success`, `neutral`, `failure`, ... when completed.
    pub conclusion: Option<String>,
    /// Its output title.
    pub title: String,
    /// Its output summary.
    pub summary: String,
    /// Its output text: the App's report for Slice ([`slice_core::rules::app_report`]).
    pub text: String,
}

impl OwnCheck {
    /// Whether it already passes on GitHub (`success`, `neutral` or `skipped`), so it can't be why GitHub reports
    /// `mergeable_state == "blocked"`.
    pub fn passing(&self) -> bool {
        self.status == "completed"
            && matches!(
                self.conclusion.as_deref(),
                Some("success" | "neutral" | "skipped")
            )
    }
}

/// Whether GitHub's `Blocked` mergeable state could be caused only by the App's own `Slice merge` check not passing yet.
pub(crate) fn maybe_own_blocked(
    own_check: Option<&OwnCheck>,
    mergeable: Mergeable,
    review_decision: Option<ReviewDecision>,
) -> bool {
    !own_check.is_some_and(OwnCheck::passing)
        && mergeable == Mergeable::Blocked
        && !matches!(
            review_decision,
            Some(ReviewDecision::ReviewRequired | ReviewDecision::ChangesRequested)
        )
}

/// Reads repositories, remembering each pull request's GraphQL facts and which files are missing between polls.
#[derive(Default)]
pub struct Reader {
    /// (`owner/name`, number) -> when GraphQL was read, and what it said.
    graphql: HashMap<(String, u64), (i64, graphql::Extras)>,
    /// (`owner/name`, path) of each file missing when last read -> the commit it's known to be missing at, if any.
    missing: HashMap<(String, &'static str), Option<String>>,
    /// This App's ID, to tell a ruleset's check pinned to another App apart. `None`: any pinned one counts.
    app_id: Option<u64>,
}

impl Reader {
    /// A reader with nothing remembered.
    pub fn new() -> Reader {
        Reader::default()
    }

    /// [`Reader::new`] for the App with this ID.
    pub fn of_app(app_id: u64) -> Reader {
        Reader {
            app_id: Some(app_id),
            ..Reader::default()
        }
    }

    /// Forgets pull request `n`'s GraphQL facts, so its next read asks for them. For after a [`recheck`]: that took
    /// any changed REST reply, and the next poll would see it as unchanged.
    pub fn forget(&mut self, repo: &str, n: u64) {
        self.graphql.remove(&(repo.to_string(), n));
    }

    /// Reads `repo` (`owner/name`) as an installation. `bot_login` is the App's (`<slug>[bot]`), to tell its own check
    /// run apart. An error reading the repository, its rules or review settings file (other than 404) or its pull
    /// request list is `Err`;
    /// the poller skips the repository this round. A pull request that can't be read is left out and named in
    /// `errors`.
    pub fn repo(
        &mut self,
        gh: &Github,
        token: &Token,
        repo: &str,
        bot_login: &str,
        now: i64,
    ) -> Result<RepoRead, Error> {
        let auth = Auth::Token(token);
        let info = gh.get(auth, &format!("/repos/{repo}"))?;
        let default_branch = info.body["default_branch"]
            .as_str()
            .ok_or_else(|| Error::Decode(format!("{repo} has no default branch")))?
            .to_string();
        let mut tip = Tip::Unread;
        let mut rules = self.file(gh, auth, repo, &default_branch, &mut tip, RULES_PATH)?;
        let at_tip = matches!(tip, Tip::At(_));
        let settings = self.file(gh, auth, repo, &default_branch, &mut tip, SETTINGS_PATH)?;
        // The settings are the branch's then, which may have moved on from the commit the rules were read at.
        if at_tip && matches!(tip, Tip::Unusable) {
            rules = self.file(gh, auth, repo, &default_branch, &mut tip, RULES_PATH)?;
        }
        let rules = rules.map_or(RulesFile::Missing, |b| rest::rules_file(&b));
        let settings = settings.map_or(SettingsFile::Missing, |b| rest::settings_file(&b));
        let (list, _) = gh.get_all(
            auth,
            &format!("/repos/{repo}/pulls?state=open&per_page=100"),
        )?;
        let mut open =
            list.iter()
                .map(|pr| {
                    pr["number"].as_u64().map(|n| (n, pr)).ok_or_else(|| {
                        Error::Decode(format!("a pull request in {repo} has no number"))
                    })
                })
                .collect::<Result<Vec<(u64, &Value)>, Error>>()?;
        open.sort_by_key(|(n, _)| *n);
        open.dedup_by_key(|(n, _)| *n);
        // `head_only` reads check runs without reading GraphQL again when they changed, and the next read sees them
        // as unchanged: facts kept past it could name yesterday's required checks once a rules file is added.
        let no_rules = rules == RulesFile::Missing;
        self.graphql.retain(|(r, n), _| {
            r != repo || (!no_rules && open.binary_search_by_key(n, |(n, _)| *n).is_ok())
        });
        let mut read = PrReader {
            gh,
            auth,
            repo,
            bot_login,
            app_id: self.app_id,
            now,
            access: HashMap::new(),
            branch_requires_own: HashMap::new(),
        };
        let mut prs = Vec::new();
        let mut errors = Vec::new();
        for (n, listed) in open {
            let pr = match no_rules {
                true => read.head_only(n, listed),
                false => read.pr(&mut self.graphql, n),
            };
            match pr {
                Ok(pr) => prs.push(pr),
                Err(e) => errors.push((n, format!("Can't read pull request #{n} in {repo}: {e}"))),
            }
        }
        Ok(RepoRead {
            default_branch,
            rules,
            settings,
            prs,
            errors,
        })
    }

    /// `path`'s contents reply on `branch`, the default branch; `None` when the file is missing.
    ///
    /// A file that was missing last time is looked for at the branch's tip commit: still missing while the tip is a
    /// commit it's known to be missing at, else read at that commit, never at the branch, which may have moved since.
    /// Only GitHub's plain "Not Found" says a commit lacks the file: a commit GitHub doesn't know yet is a 404 too.
    /// With no usable tip, the file is read at the branch and nothing is known of any commit.
    fn file(
        &mut self,
        gh: &Github,
        auth: Auth,
        repo: &str,
        branch: &str,
        tip: &mut Tip,
        path: &'static str,
    ) -> Result<Option<Value>, Error> {
        // `Err` holds the message of a 404.
        let read = |at: &str| {
            let url = format!("/repos/{repo}/contents/{path}?ref={}", encode(at, false));
            match gh.get(auth, &url) {
                Ok(reply) => Ok(Ok(reply.body)),
                Err(Error::Status {
                    status: 404,
                    message,
                }) => Ok(Err(message)),
                Err(e) => Err(e),
            }
        };
        let key = (repo.to_string(), path);
        if let Some(missing_at) = self.missing.get(&key) {
            if matches!(tip, Tip::Unread) {
                *tip = Tip::read(gh, auth, repo, branch);
            }
            if let Tip::At(sha) = &*tip {
                if missing_at.as_ref() == Some(sha) {
                    return Ok(None);
                }
                match read(sha)? {
                    Ok(body) => {
                        self.missing.remove(&key);
                        return Ok(Some(body));
                    }
                    Err(message) if message == "Not Found" => {
                        self.missing.insert(key, Some(sha.clone()));
                        return Ok(None);
                    }
                    // Both files at the branch then, not one of them at an older commit.
                    Err(_) => *tip = Tip::Unusable,
                }
            }
        }
        match read(branch)? {
            Ok(body) => {
                self.missing.remove(&key);
                Ok(Some(body))
            }
            Err(_) => {
                self.missing.insert(key, None);
                Ok(None)
            }
        }
    }
}

/// The default branch's tip commit in one poll of one repository, read once and only for a file missing last time.
enum Tip {
    /// Not asked for yet.
    Unread,
    /// Its sha.
    At(String),
    /// GitHub didn't say, or doesn't know the commit yet.
    Unusable,
}

impl Tip {
    fn read(gh: &Github, auth: Auth, repo: &str, branch: &str) -> Tip {
        match gh.get(
            auth,
            &format!("/repos/{repo}/git/ref/heads/{}", encode(branch, false)),
        ) {
            Ok(reply) => match rest::text(&reply.body["object"]["sha"]) {
                "" => Tip::Unusable,
                sha => Tip::At(sha.to_string()),
            },
            Err(_) => Tip::Unusable,
        }
    }
}

/// Reads pull request `n` of `repo` again right before the App merges it, as [`Reader::repo`] does but with GraphQL
/// read afresh, since the verdict came from facts read earlier in the poll. `Ok(Err(why))` when it no longer stands
/// at `was`'s head on `base_sha` of `was`'s base branch (a `base_branch` rule judged that name); the rest is the
/// rules' to judge again.
pub fn recheck(
    gh: &Github,
    token: &Token,
    repo: &str,
    bot_login: &str,
    n: u64,
    was: &Snapshot,
    base_sha: &str,
) -> Result<Result<PrRead, String>, Error> {
    let mut read = PrReader {
        gh,
        auth: Auth::Token(token),
        repo,
        bot_login,
        app_id: None,
        now: crate::now(),
        access: HashMap::new(),
        branch_requires_own: HashMap::new(),
    };
    let pull = gh.get(read.auth, &format!("/repos/{repo}/pulls/{n}"))?;
    let p = &pull.body;
    let why = if rest::text(&p["head"]["sha"]) != was.head {
        "its head moved"
    } else if rest::text(&p["base"]["ref"]) != was.base {
        "its base branch changed"
    } else if rest::text(&p["base"]["sha"]).trim() != base_sha {
        "its base moved"
    } else {
        return read.pr_from(&mut HashMap::new(), n, pull).map(Ok);
    };
    Ok(Err(format!("{why} since the verdict")))
}

/// One poll of one repository's pull requests.
struct PrReader<'a> {
    gh: &'a Github,
    auth: Auth<'a>,
    repo: &'a str,
    bot_login: &'a str,
    /// See [`Reader::app_id`].
    app_id: Option<u64>,
    now: i64,
    /// Login -> their role in the repository, looked up once per poll.
    access: HashMap<String, Access>,
    /// Base branch -> whether a repository ruleset requires `Slice merge`, looked up at most once per poll when a
    /// blocked pull request has no passing `Slice merge` check run yet. `None`: GitHub didn't answer.
    branch_requires_own: HashMap<String, Option<bool>>,
}

/// One login's role in a repository.
#[derive(Clone, Copy, Debug, Default)]
struct Access {
    /// The maintain or admin role.
    maintainer: bool,
    /// Can push: the write, maintain or admin role.
    write: bool,
}

impl PrReader<'_> {
    fn pr(
        &mut self,
        cache: &mut HashMap<(String, u64), (i64, graphql::Extras)>,
        n: u64,
    ) -> Result<PrRead, Error> {
        let pull = self
            .gh
            .get(self.auth, &format!("/repos/{}/pulls/{n}", self.repo))?;
        self.pr_from(cache, n, pull)
    }

    /// Pull request `n` as far as a repository without a rules file needs it, from `listed`, its entry in the list:
    /// its head and the App's own check run there. Every other fact is left unknown.
    fn head_only(&self, n: u64, listed: &Value) -> Result<PrRead, Error> {
        let head = self.head(n, listed)?;
        let (runs, _) = self.gh.get_all(self.auth, &self.check_runs_path(&head))?;
        let (_, own_check) = rest::check_runs(&runs, self.bot_login, &graphql::Extras::default());
        Ok(PrRead {
            number: n,
            snapshot: Snapshot {
                head,
                ..Snapshot::default()
            },
            patches: Vec::new(),
            own_check,
            own_check_required: None,
            base_sha: String::new(),
            merge_base: String::new(),
        })
    }

    /// The head commit of `pull`, pull request `n`.
    fn head(&self, n: u64, pull: &Value) -> Result<String, Error> {
        match rest::text(&pull["head"]["sha"]) {
            "" => Err(Error::Decode(format!(
                "pull request {n} in {} has no head commit",
                self.repo
            ))),
            sha => Ok(sha.to_string()),
        }
    }

    fn check_runs_path(&self, head: &str) -> String {
        format!(
            "/repos/{}/commits/{head}/check-runs?per_page=100",
            self.repo
        )
    }

    /// The rest of [`PrReader::pr`], from `pull`, the `/pulls/{n}` reply. When it fails before the GraphQL facts are
    /// known to be current, `cache` forgets them: a changed REST reply it already took is unchanged to the next read.
    fn pr_from(
        &mut self,
        cache: &mut HashMap<(String, u64), (i64, graphql::Extras)>,
        n: u64,
        pull: Reply,
    ) -> Result<PrRead, Error> {
        let key = (self.repo.to_string(), n);
        let known = cache.remove(&key);
        let base = format!("/repos/{}", self.repo);
        let head = self.head(n, &pull.body)?;
        let base_sha = rest::text(&pull.body["base"]["sha"]).trim();
        if base_sha.is_empty() {
            return Err(Error::Decode(format!(
                "pull request {n} in {} has no base commit",
                self.repo
            )));
        }
        // The diff of `head` itself: `/pulls/{n}/files` is the diff when it's read, maybe of a newer head already.
        // From the base sha, not the branch: no name to encode, and the reply never changes, so it stays a 304.
        let compare = self.gh.get(
            self.auth,
            &format!(
                "{base}/compare/{}...{}",
                encode(base_sha, false),
                encode(&head, false)
            ),
        )?;
        let mut fresh = pull.fresh || compare.fresh;
        let merge_base = match rest::text(&compare.body["merge_base_commit"]["sha"]).trim() {
            "" => base_sha.to_string(),
            sha => sha.to_string(),
        };
        let base_sha = base_sha.to_string();
        let files = match compare.body["files"].as_array() {
            None => Files::Unknown,
            Some(list) if list.len() < rest::MAX_COMPARE_FILES => Files::Listed(rest::listed(list)),
            // `compare` cut the list short: the pull request's own list goes further.
            Some(_) => self.pull_files(n, &head, &mut fresh)?,
        };
        let mut all = |path: String| -> Result<Vec<Value>, Error> {
            let (items, page_fresh) = self.gh.get_all(self.auth, &path)?;
            fresh |= page_fresh;
            Ok(items)
        };
        let reviews = all(format!("{base}/pulls/{n}/reviews?per_page=100"))?;
        let comments = all(format!("{base}/issues/{n}/comments?per_page=100"))?;
        let runs = all(self.check_runs_path(&head))?;
        let statuses = all(format!("{base}/commits/{head}/statuses?per_page=100"))?;
        let suites = all(format!("{base}/commits/{head}/check-suites?per_page=100"))?;

        let known = known.filter(|(at, extras)| {
            !fresh && self.now - at < GRAPHQL_EVERY && extras.head.as_deref() == Some(head.as_str())
        });
        let current = match known {
            Some(known) => known,
            None => (
                self.now,
                graphql::read(self.gh, self.auth, self.repo, n, &head, self.bot_login)?,
            ),
        };
        // Before the role lookups: one that keeps failing mustn't cost a GraphQL query per poll.
        let extras = cache.entry(key).or_insert(current).1.clone();

        let statuses = rest::newest_statuses(&statuses);
        let mut maintainers = HashMap::new();
        for login in rest::slice_status_posters(&statuses) {
            maintainers.insert(login.to_string(), self.access(login)?.maintainer);
        }
        // GraphQL knows the write access of the first 100 reviews only: ask about every other approver.
        let mut writers = HashMap::new();
        for login in rest::approvers_unknown(&reviews, &extras) {
            writers.insert(login.to_string(), self.access(login)?.write);
        }
        let (mut checks, own_check) = rest::check_runs(&runs, self.bot_login, &extras);
        checks.extend(rest::statuses(&statuses, &head, &extras, &maintainers));
        checks.sort_by_key(|c| c.updated_at);
        let (files, too_many_files, moved_from, patches) = match files {
            Files::Listed(l) => (Some(l.changed), false, l.moved_from, l.patches),
            Files::Unknown => (None, false, vec![], vec![]),
            Files::TooMany => (None, true, vec![], vec![]),
        };
        let p = &pull.body;
        let base_ref = rest::text(&p["base"]["ref"]).to_string();
        let mergeable = rest::mergeable(p);
        let own_check_required = if extras.own_required {
            Some(true)
        } else if maybe_own_blocked(own_check.as_ref(), mergeable, extras.review_decision) {
            self.branch_requires_own(&base_ref)
        } else {
            None
        };
        let head_since = rest::earliest_suite(&suites).max(extras.pushed_onto(&head));
        let snapshot = Snapshot {
            author: rest::login(&p["user"]).to_string(),
            base: base_ref,
            head_ref: rest::text(&p["head"]["ref"]).to_string(),
            head_since,
            state: rest::state(p),
            fork: rest::fork(p),
            body: rest::text(&p["body"]).to_string(),
            labels: rest::labels(p),
            files,
            too_many_files,
            moved_from,
            mergeable,
            review_decision: extras.review_decision,
            reviews: rest::reviews(&reviews, &extras, &writers),
            unresolved_threads: extras.unresolved_threads,
            checks,
            comments: rest::comments(&comments),
            viewer: None,
            assessed: None,
            jev: Vec::new(),
            head,
        };
        Ok(PrRead {
            number: n,
            snapshot,
            patches,
            own_check,
            own_check_required,
            base_sha,
            merge_base,
        })
    }

    /// The changed files from `/pulls/{n}/files`, read when `compare` listed too many to be whole. That list is the
    /// diff when it's read, so `/pulls/{n}` is read again after it: a head other than `head` means the list may be of
    /// another head, and the files count as not read this pass.
    fn pull_files(&self, n: u64, head: &str, fresh: &mut bool) -> Result<Files, Error> {
        let base = format!("/repos/{}/pulls/{n}", self.repo);
        let (list, page_fresh) = self
            .gh
            .get_all(self.auth, &format!("{base}/files?per_page=100"))?;
        *fresh |= page_fresh;
        if list.len() >= rest::MAX_PULL_FILES {
            return Ok(Files::TooMany);
        }
        let now = self.gh.get(self.auth, &base)?;
        if rest::text(&now.body["head"]["sha"]) != head {
            return Ok(Files::Unknown);
        }
        Ok(Files::Listed(rest::listed(&list)))
    }

    /// `login`'s role in the repository. Not a collaborator (404): none.
    fn access(&mut self, login: &str) -> Result<Access, Error> {
        if let Some(&known) = self.access.get(login) {
            return Ok(known);
        }
        let path = format!(
            "/repos/{}/collaborators/{}/permission",
            self.repo,
            encode(login, false)
        );
        let access = match self.gh.get(self.auth, &path) {
            Ok(reply) => {
                let role = reply.body["role_name"].as_str();
                let permission = reply.body["permission"].as_str();
                Access {
                    maintainer: matches!(role, Some("admin" | "maintain")),
                    write: matches!(role, Some("admin" | "maintain" | "write"))
                        || matches!(permission, Some("admin" | "maintain" | "write")),
                }
            }
            Err(Error::Status { status: 404, .. }) => Access::default(),
            Err(e) => return Err(e),
        };
        self.access.insert(login.to_string(), access);
        Ok(access)
    }

    /// Whether a repository ruleset on `branch` requires `Slice merge` from this App or from any (one pinned to another
    /// App's `integration_id` doesn't count) (`GET /repos/{repo}/rules/branches/{branch}`,
    /// which needs only `metadata: read`). A 404 is a no; any other error, on any page, is `None`: not known.
    fn branch_requires_own(&mut self, branch: &str) -> Option<bool> {
        if branch.is_empty() {
            return None;
        }
        if let Some(&known) = self.branch_requires_own.get(branch) {
            return known;
        }
        let path = format!(
            "/repos/{}/rules/branches/{}?per_page=100",
            self.repo,
            encode(branch, false)
        );
        let required = match self.gh.get_all(self.auth, &path) {
            Ok((rules, _)) => Some(rules.iter().any(|rule| {
                rule["type"] == "required_status_checks"
                    && rest::list(&rule["parameters"]["required_status_checks"]).any(|check| {
                        check["context"] == CHECK_NAME
                            && (check["integration_id"].as_u64())
                                .is_none_or(|id| self.app_id.is_none_or(|own| own == id))
                    })
            })),
            Err(Error::Status { status: 404, .. }) => Some(false),
            Err(_) => None,
        };
        self.branch_requires_own.insert(branch.to_string(), required);
        required
    }
}

/// What was learnt of a pull request's changed files.
enum Files {
    /// The whole list.
    Listed(rest::Listed),
    /// Not known this pass: GitHub sent no list, or the head moved while it was read.
    Unknown,
    /// More than GitHub lists ([`rest::MAX_PULL_FILES`]).
    TooMany,
}

/// `text` percent-encoded for a URL path segment or query value (preserving `/` when `keep_slashes`).
pub(crate) fn encode(text: &str, keep_slashes: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) || (keep_slashes && b == b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
