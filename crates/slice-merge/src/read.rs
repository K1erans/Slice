//! AM-22's reads: one repository's rules file, review settings file and open pull requests, from GitHub into slice-core snapshots.
//!
//! Every REST read is conditional ([`Github::get`]), so an unchanged repository costs only 304s. GraphQL fills what
//! REST lacks (review decision, unresolved threads, reviewers' write access, required checks, force pushes onto the
//! head), once per pull request whose REST reads changed, or 10 minutes after its last GraphQL read.
//!
//! Every fact about the code is read for the head sha `/pulls/{n}` gave, so a push mid-read can't mix two heads:
//! changed files and diffs come from `compare/{base sha}...{head}`, check runs, statuses and suites from
//! `commits/{head}`, and required checks from GraphQL's object for that head. A base sha older than the base branch
//! can only add files to the diff (the head's merges of newer base commits), the safe side. The rest is per pull
//! request, not per commit: labels, body and mergeable state (the same `/pulls/{n}` reply as the head), comments
//! (each with its own times), reviews (each names the commit it reviewed) and the review decision and threads, which
//! GitHub resets or keeps across pushes by branch protection's own rules.

use crate::github::{Auth, Error, Github, Token};
use serde_json::Value;
use slice_core::rules::{RulesFile, SETTINGS_PATH, SettingsFile, Snapshot};
use std::collections::HashMap;

mod graphql;
mod rest;
#[cfg(test)]
mod tests;

/// How long a pull request's GraphQL facts are kept while its REST reads stay unchanged.
const GRAPHQL_EVERY: i64 = 600;

/// The shared rules file, read only from the default branch.
pub const RULES_PATH: &str = ".github/slice-merge.yml";
/// The App's check run.
pub const CHECK_NAME: &str = "Slice merge";

/// One repository as GitHub shows it now.
#[derive(Clone, Debug, PartialEq)]
pub struct RepoRead {
    /// The default branch (`main`).
    pub default_branch: String,
    /// The rules file on the default branch.
    pub rules: RulesFile,
    /// The review settings file on the default branch.
    pub settings: SettingsFile,
    /// Open pull requests, by number, but those that couldn't be read.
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
}

/// One changed file's diff as GitHub sent it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePatch {
    /// The path in the head commit.
    pub path: String,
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
}

/// Reads repositories, remembering each pull request's GraphQL facts between polls.
#[derive(Default)]
pub struct Reader {
    /// (`owner/name`, number) -> when GraphQL was read, and what it said.
    graphql: HashMap<(String, u64), (i64, graphql::Extras)>,
}

impl Reader {
    /// A reader with nothing remembered.
    pub fn new() -> Reader {
        Reader::default()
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
        let contents = |path: &str| {
            let at = format!(
                "/repos/{repo}/contents/{path}?ref={}",
                encode(&default_branch)
            );
            match gh.get(auth, &at) {
                Ok(reply) => Ok(Some(reply.body)),
                Err(Error::Status { status: 404, .. }) => Ok(None),
                Err(e) => Err(e),
            }
        };
        let rules = contents(RULES_PATH)?.map_or(RulesFile::Missing, |b| rest::rules_file(&b));
        let settings =
            contents(SETTINGS_PATH)?.map_or(SettingsFile::Missing, |b| rest::settings_file(&b));
        let (list, _) = gh.get_all(
            auth,
            &format!("/repos/{repo}/pulls?state=open&per_page=100"),
        )?;
        let mut numbers = list
            .iter()
            .map(|pr| {
                pr["number"]
                    .as_u64()
                    .ok_or_else(|| Error::Decode(format!("a pull request in {repo} has no number")))
            })
            .collect::<Result<Vec<u64>, Error>>()?;
        numbers.sort_unstable();
        numbers.dedup();
        self.graphql
            .retain(|(r, n), _| r != repo || numbers.binary_search(n).is_ok());
        let mut read = PrReader {
            gh,
            auth,
            repo,
            bot_login,
            now,
            maintainers: HashMap::new(),
        };
        let mut prs = Vec::new();
        let mut errors = Vec::new();
        for &n in &numbers {
            match read.pr(&mut self.graphql, n) {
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
}

/// One poll of one repository's pull requests.
struct PrReader<'a> {
    gh: &'a Github,
    auth: Auth<'a>,
    repo: &'a str,
    bot_login: &'a str,
    now: i64,
    /// Login -> has the maintain or admin role, looked up once per poll.
    maintainers: HashMap<String, bool>,
}

impl PrReader<'_> {
    fn pr(
        &mut self,
        cache: &mut HashMap<(String, u64), (i64, graphql::Extras)>,
        n: u64,
    ) -> Result<PrRead, Error> {
        let base = format!("/repos/{}", self.repo);
        let pull = self.gh.get(self.auth, &format!("{base}/pulls/{n}"))?;
        let head = rest::text(&pull.body["head"]["sha"]).to_string();
        if head.is_empty() {
            return Err(Error::Decode(format!(
                "pull request {n} in {} has no head commit",
                self.repo
            )));
        }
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
            &format!("{base}/compare/{}...{}", encode(base_sha), encode(&head)),
        )?;
        let mut fresh = pull.fresh || compare.fresh;
        let mut all = |path: String| -> Result<Vec<Value>, Error> {
            let (items, page_fresh) = self.gh.get_all(self.auth, &path)?;
            fresh |= page_fresh;
            Ok(items)
        };
        let reviews = all(format!("{base}/pulls/{n}/reviews?per_page=100"))?;
        let comments = all(format!("{base}/issues/{n}/comments?per_page=100"))?;
        let runs = all(format!("{base}/commits/{head}/check-runs?per_page=100"))?;
        let statuses = all(format!("{base}/commits/{head}/statuses?per_page=100"))?;
        let suites = all(format!("{base}/commits/{head}/check-suites?per_page=100"))?;

        let key = (self.repo.to_string(), n);
        let due = cache.get(&key).is_none_or(|(at, extras)| {
            fresh || self.now - at >= GRAPHQL_EVERY || extras.head.as_deref() != Some(head.as_str())
        });
        if due {
            let extras = graphql::read(self.gh, self.auth, self.repo, n, &head)?;
            cache.insert(key.clone(), (self.now, extras));
        }
        let (_, extras) = &cache[&key];

        let statuses = rest::newest_statuses(&statuses);
        for login in rest::slice_status_posters(&statuses) {
            self.maintainer(login)?;
        }
        let (mut checks, own_check) = rest::check_runs(&runs, self.bot_login, extras);
        checks.extend(rest::statuses(&statuses, &head, extras, &self.maintainers));
        checks.sort_by_key(|c| c.updated_at);
        let (files, moved_from, patches) = rest::files(&compare.body);
        let p = &pull.body;
        let head_since = rest::earliest_suite(&suites).max(extras.pushed_onto(&head));
        let snapshot = Snapshot {
            author: rest::login(&p["user"]).to_string(),
            base: rest::text(&p["base"]["ref"]).to_string(),
            head_ref: rest::text(&p["head"]["ref"]).to_string(),
            head_since,
            state: rest::state(p),
            fork: rest::fork(p),
            body: rest::text(&p["body"]).to_string(),
            labels: rest::labels(p),
            files,
            moved_from,
            mergeable: rest::mergeable(p),
            review_decision: extras.review_decision,
            reviews: rest::reviews(&reviews, extras),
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
        })
    }

    /// Whether `login` has the maintain or admin role. Not a collaborator (404): no.
    fn maintainer(&mut self, login: &str) -> Result<bool, Error> {
        if let Some(&known) = self.maintainers.get(login) {
            return Ok(known);
        }
        let path = format!(
            "/repos/{}/collaborators/{}/permission",
            self.repo,
            encode(login)
        );
        let maintainer = match self.gh.get(self.auth, &path) {
            Ok(reply) => matches!(reply.body["role_name"].as_str(), Some("admin" | "maintain")),
            Err(Error::Status { status: 404, .. }) => false,
            Err(e) => return Err(e),
        };
        self.maintainers.insert(login.to_string(), maintainer);
        Ok(maintainer)
    }
}

/// `text` percent-encoded for a URL path segment or query value: everything but RFC 3986's unreserved characters.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}
