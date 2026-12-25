//! What reached the default branch since a commit: its merged PRs, however they were merged, and the commits pushed
//! without one. Reads only; called on worker threads.

use super::merge::actor;
use super::{Repo, Result, commits, get, list, number, read, unix};
use serde_json::Value;
use slice_core::wiki::merged::{DirectCommit, Merged, MergedPr, Said};
use std::collections::{HashMap, HashSet};

/// The most commits looked up. Beyond them [`Merged::cut`] is set.
const COMMITS: usize = 400;
/// Commits whose pull requests one request asks for.
const LOOKUP: usize = 40;
/// The most requests that follow a commit through its pull requests, 20 each.
const FOLLOWED: usize = 5;
/// Pull requests read in one request.
const PAGE: usize = 10;
/// The most bytes of one description, of one pull request's commit messages, and of its discussion: as much as a
/// prompt takes of each, which is `PART` in `slice_core::wiki::merged`. Change the two together.
const PART: usize = 20_000;
/// The most bytes of all of them together: they travel to a remote repository's host with every job. Each pull request
/// gets an even share. A prompt takes far less, its own `ALL`.
const ALL: usize = 2_000_000;
/// The most changed files of one pull request, which is also GitHub's limit, and of all of them together.
const FILES: usize = 3_000;
const ALL_FILES: usize = 40_000;

/// What a discussion is made of, each part with how many of its newest entries one request reads and with their fields.
const TALKS: [(&str, u32, &str); 3] = [
    (
        "comments",
        100,
        "author { __typename login } authorAssociation body createdAt",
    ),
    (
        "reviews",
        100,
        "author { __typename login } authorAssociation body state submittedAt",
    ),
    (
        "reviewThreads",
        50,
        "comments(first: 100) { nodes { author { __typename login } authorAssociation body state createdAt } }",
    ),
];
/// Once this many entries by [`ours`] are read, earlier ones aren't looked for.
const HEARD: usize = 100;
/// The most requests for the earlier entries of one discussion. Anyone can write there, so it may never end.
const EARLIER: usize = 4;

/// The default branch as GitHub has it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub branch: String,
    /// Its newest commit, in full.
    pub commit: String,
}

/// What a look back from the default branch found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Since {
    Merged(Box<Merged>),
    /// The "older" commit already has the newer one: whoever asks has seen less of the branch.
    Ahead,
    /// The older commit isn't on the branch any more.
    Rewritten,
}

/// A commit of the branch: its id and message.
type Landed = (String, String);

/// What the branch gained, as its comparison with the older commit says.
struct Range {
    /// Oldest first.
    landed: Vec<Landed>,
    /// There are more commits than Slice reads.
    cut: bool,
    /// The paths that differ, old names too: GitHub gives the first 300 files.
    files: Vec<String>,
}

/// A merged pull request that has a commit of the branch.
struct Owner {
    number: u32,
    /// Its newest commit when it merged.
    head: String,
    /// The commit that brought it into the branch: the merge commit, the squashed one, or the last of the rebased.
    merge: Option<String>,
    /// By [`ours`].
    trusted: bool,
}

impl Head {
    /// From a reply that has the repository's `defaultBranchRef`. `None`: it doesn't say.
    pub(super) fn of(data: &Value) -> Option<Head> {
        let branch = &data["repository"]["defaultBranchRef"];
        Some(Head {
            branch: branch["name"].as_str().filter(|n| !n.is_empty())?.into(),
            commit: full_id(&branch["target"]["oid"]).ok()?,
        })
    }
}

impl Repo {
    /// What reached `branch` after commit `from`, up to `to`. Each PR and each commit once.
    pub fn merged_since(&self, branch: &str, from: &str, to: &str) -> Result<Since> {
        let (from, to) = (commits::commit_id(from)?, commits::commit_id(to)?);
        let mut merged = Merged {
            from: from.to_owned(),
            to: to.to_owned(),
            ..Merged::default()
        };
        if from == to {
            return Ok(Since::Merged(Box::new(merged)));
        }
        if !crate::merge_queue::reaches_github() {
            return Err("Tests don't reach GitHub.".into());
        }
        let range = match self.landed_since(from, to)? {
            Ok(range) => range,
            Err(since) => return Ok(since),
        };
        let (owners, unfollowed) = self.owners(branch, &range.landed)?;
        merged.cut = range.cut || unfollowed;
        // Each pull request, with the messages of the commits it brought.
        let mut messages: HashMap<u32, Vec<&str>> = HashMap::new();
        let mut numbers: Vec<u32> = Vec::new();
        for ((id, message), brought) in range.landed.iter().zip(brought_by(&range, &owners)) {
            if brought.is_empty() {
                merged.direct.push(DirectCommit {
                    id: id.clone(),
                    message: clip(message, PART.min(ALL / COMMITS)),
                });
            }
            for n in brought {
                if !numbers.contains(&n) {
                    numbers.push(n);
                }
                messages.entry(n).or_default().push(message);
            }
        }
        let part = PART.min(ALL / 3 / numbers.len().max(1));
        let files = FILES.min(ALL_FILES / numbers.len().max(1));
        // The paths of `prs`. `None`: some aren't known, so any path may be theirs.
        let mut touched = (!merged.cut).then(HashSet::new);
        for page in numbers.chunks(PAGE) {
            let data = read(&details(page), self.variables(None))?;
            for &n in page {
                let pr = &data["repository"][format!("pr{n}")];
                if number(pr)? != n {
                    return Err("GitHub returned another pull request.".into());
                }
                let paths = self.files_of(pr, n)?;
                match (&paths, &mut touched) {
                    // At GitHub's limit there may be more.
                    (Some(paths), Some(all)) if paths.len() < FILES => all.extend(paths.clone()),
                    _ => touched = None,
                }
                let paths = paths.unwrap_or_default();
                let discussion = self.discussion(pr, n, part)?;
                let mut pr = pull_request(pr, n, part, &messages[&n], discussion, paths);
                pr.files.truncate(files);
                merged.prs.push(pr);
            }
        }
        if let Some(touched) = touched {
            let files = range.files.into_iter();
            merged.direct_files = files.filter(|path| !touched.contains(path)).collect();
        }
        merged.prs.sort_by_key(|pr| pr.merged_at);
        Ok(Since::Merged(Box::new(merged)))
    }

    /// What came after `from` up to `to`. The inner `Err`: `from` isn't an ancestor of `to`.
    fn landed_since(&self, from: &str, to: &str) -> Result<std::result::Result<Range, Since>> {
        let mut landed: Vec<Landed> = Vec::new();
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        let mut total = 0;
        for page in 1..=COMMITS.div_ceil(100) {
            let endpoint = format!(
                "repos/{}/compare/{from}...{to}?per_page=100&page={page}",
                self.name
            );
            let reply = match get(&endpoint) {
                Err(e) if e.contains("(HTTP 404)") => {
                    // GitHub also says this about a repository the account can't see. With the new commit there, it is
                    // the old one that is gone.
                    return match get(&format!("repos/{}/git/commits/{to}", self.name)) {
                        Ok(_) => Ok(Err(Since::Rewritten)),
                        Err(_) => Err(e),
                    };
                }
                reply => reply?,
            };
            match reply["status"].as_str() {
                Some("ahead" | "identical") => {}
                Some("behind") => return Ok(Err(Since::Ahead)),
                Some("diverged") => return Ok(Err(Since::Rewritten)),
                _ => return Err("GitHub did not compare the commits.".into()),
            }
            let commits = reply["commits"]
                .as_array()
                .ok_or("GitHub did not return the commits.")?;
            total = reply["total_commits"]
                .as_u64()
                .ok_or("GitHub did not count the commits.")?;
            // Only the first page has them.
            if let Some(changed) = reply["files"].as_array() {
                files.extend(names(changed));
            }
            for commit in commits {
                let id = full_id(&commit["sha"])?;
                if seen.insert(id.clone()) {
                    landed.push((id, text(&commit["commit"], "message")));
                }
            }
            if commits.is_empty() || landed.len() as u64 >= total {
                break;
            }
        }
        let cut = (landed.len() as u64) < total;
        Ok(Ok(Range { landed, cut, files }))
    }

    /// For each of `landed`, the pull requests that have it and merged into this repository's `branch`. One can also
    /// have merged in a fork or into another branch, and its commits came here some other way. True: a commit is in
    /// more pull requests than Slice follows, so one may be missing.
    fn owners(&self, branch: &str, landed: &[Landed]) -> Result<(Vec<Vec<Owner>>, bool)> {
        let mut owners: Vec<Vec<Owner>> = landed.iter().map(|_| Vec::new()).collect();
        // Commits to ask about, each with where its list goes on.
        let mut asking: Vec<(usize, Option<String>)> =
            (0..landed.len()).map(|at| (at, None)).collect();
        for _ in 0..FOLLOWED {
            let mut more = Vec::new();
            for page in asking.chunks(LOOKUP) {
                let ids = page
                    .iter()
                    .map(|(at, after)| (landed[*at].0.as_str(), after.as_deref()));
                let data = read(&lookup(ids), self.variables(None))?;
                // GitHub follows a repository's old name and answers with its new one.
                let name = &data["repository"]["nameWithOwner"];
                let here = |pr: &Value| {
                    pr["state"] == "MERGED"
                        && pr["baseRefName"] == branch
                        && name.is_string()
                        && pr["baseRepository"]["nameWithOwner"] == *name
                };
                for (i, (at, _)) in page.iter().enumerate() {
                    let found = &data["repository"][format!("c{i}")]["associatedPullRequests"];
                    let prs = found["nodes"]
                        .as_array()
                        .ok_or("GitHub did not look up a commit's pull requests.")?;
                    for pr in prs.iter().filter(|pr| here(pr)) {
                        owners[*at].push(Owner {
                            number: number(pr)?,
                            head: text(pr, "headRefOid"),
                            merge: pr["mergeCommit"]["oid"].as_str().map(str::to_owned),
                            trusted: ours(pr),
                        });
                    }
                    let info = &found["pageInfo"];
                    if info["hasNextPage"] == true {
                        more.push((*at, info["endCursor"].as_str().map(str::to_owned)));
                    }
                }
            }
            asking = more;
            if asking.is_empty() {
                break;
            }
        }
        Ok((owners, !asking.is_empty()))
    }

    /// The paths pull request `n` changed, and the old names of those it renamed. `None`: GitHub didn't say.
    fn files_of(&self, pr: &Value, n: u32) -> Result<Option<Vec<String>>> {
        let Some(nodes) = pr["files"]["nodes"].as_array() else {
            return Ok(None);
        };
        // Only the REST list has old names, and it has every page.
        if pr["files"]["pageInfo"]["hasNextPage"] != true
            && nodes.iter().all(|f| f["changeType"] != "RENAMED")
        {
            let paths = nodes.iter().map(|f| text(f, "path"));
            return Ok(Some(paths.filter(|p| !p.is_empty()).collect()));
        }
        let files = list(&format!("repos/{}/pulls/{n}/files", self.name))?;
        Ok(Some(names(&files).collect()))
    }

    /// What the author of pull request `n` and [`our`](ours) people said on it, oldest first, with at most `part` bytes.
    /// No bots, and nothing the reader hasn't sent yet. `pr` has the newest entries. Anyone can add more of them, so when
    /// few are by our people the earlier ones are read too.
    fn discussion(&self, pr: &Value, n: u32, part: usize) -> Result<Vec<Said>> {
        let mut heard = entries(pr, &pr["author"]);
        let mut earlier = before(pr);
        for _ in 0..EARLIER {
            if earlier.is_empty() || heard.iter().filter(|entry| ours(entry)).count() >= HEARD {
                break;
            }
            let query = format!(
                "query MergedDiscussion($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{
                  pullRequest(number: {n}) {{ number {earlier} }} }} }}"
            );
            let data = read(&query, self.variables(None))?;
            let page = &data["repository"]["pullRequest"];
            if number(page)? != n {
                return Err("GitHub returned another pull request.".into());
            }
            heard.extend(entries(page, &pr["author"]));
            earlier = before(page);
        }
        heard.sort_by_key(|entry| time(&entry["createdAt"]).max(time(&entry["submittedAt"])));
        let said = heard.iter().map(|entry| Said {
            by: text(&entry["author"], "login"),
            text: clip(&shown(&text(entry, "body")), usize::MAX),
        });
        Ok(shared(part, said.collect()))
    }
}

/// For each commit of `range`, the pull requests of its `owners` that brought it into the branch.
///
/// GitHub also marks a pull request merged when its commits reach the branch some other way: with another pull request,
/// or by a push. That is an indirect merge. Anyone can open a pull request on a commit that is someone else's, and then it
/// "merges" along with theirs. So one by an outsider counts only when a commit was made to merge it: its merge commit isn't
/// its own head and belongs to no other pull request, one of ours first and then the one that was opened first.
///
/// Whoever wrote it, its merge commit has to be in the range. One that was squashed earlier has its own commits land later,
/// when a branch built on them merges.
fn brought_by(range: &Range, owners: &[Vec<Owner>]) -> Vec<Vec<u32>> {
    let commits = range.landed.iter().zip(owners);
    let at: HashMap<&str, &Vec<Owner>> = commits.map(|((id, _), o)| (id.as_str(), o)).collect();
    let counts = |pr: &Owner| {
        let Some(merge) = &pr.merge else {
            return pr.trusted;
        };
        let Some(there) = at.get(merge.as_str()) else {
            return range.cut;
        };
        let same = there.iter().filter(|other| other.merge == pr.merge);
        let first = same.min_by_key(|other| (!other.trusted, other.number));
        pr.trusted || (*merge != pr.head && first.is_some_and(|first| first.number == pr.number))
    };
    let counting = |owners: &Vec<Owner>| {
        let owners = owners.iter().filter(|pr| counts(pr));
        owners.map(|pr| pr.number).collect()
    };
    owners.iter().map(counting).collect()
}

/// The paths of files as GitHub's REST API lists them, old names too.
fn names(files: &[Value]) -> impl Iterator<Item = String> {
    let names = files
        .iter()
        .flat_map(|f| [text(f, "filename"), text(f, "previous_filename")]);
    names.filter(|name| !name.is_empty())
}

/// The pull requests each commit is in: its id, and the cursor its list goes on from. The ids are hex.
fn lookup<'a>(commits: impl Iterator<Item = (&'a str, Option<&'a str>)>) -> String {
    let commits: String = commits
        .enumerate()
        .map(|(i, (id, after))| {
            let after = after.map_or_else(String::new, |cursor| format!(", after: {}", Value::from(cursor)));
            format!(
                "c{i}: object(oid: \"{id}\") {{ ... on Commit {{ associatedPullRequests(first: 20{after}) {{
                  pageInfo {{ hasNextPage endCursor }}
                  nodes {{
                    number state baseRefName baseRepository {{ nameWithOwner }}
                    headRefOid mergeCommit {{ oid }} author {{ __typename login }} authorAssociation
                  }}
                }} }} }}\n"
            )
        })
        .collect();
    format!(
        "query MergedCommits($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ nameWithOwner {commits} }} }}"
    )
}

/// The pull requests `numbers`, each under the alias `pr<n>`. Discussions are read from their end, where decisions are.
fn details(numbers: &[u32]) -> String {
    let talks = TALKS.map(|talk| read_talk(talk, "")).concat();
    let prs: String = numbers
        .iter()
        .map(|n| {
            format!(
                "pr{n}: pullRequest(number: {n}) {{
                  number title body mergedAt author {{ __typename login }} authorAssociation
                  commits(first: 100) {{ nodes {{ commit {{ message }} }} }}
                  files(first: 100) {{ pageInfo {{ hasNextPage }} nodes {{ path changeType }} }}
                  {talks}
                }}\n"
            )
        })
        .collect();
    format!(
        "query MergedPullRequests($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ {prs} }} }}"
    )
}

/// The newest entries of one of [`TALKS`], from the cursor in `before` on.
fn read_talk((name, last, fields): (&str, u32, &str), before: &str) -> String {
    format!(
        "{name}(last: {last}{before}) {{ pageInfo {{ hasPreviousPage startCursor }} nodes {{ {fields} }} }}\n"
    )
}

/// What to ask for the entries before those that `pr` has. Empty: there are none.
fn before(pr: &Value) -> String {
    let parts = TALKS.into_iter().filter_map(|talk| {
        let info = &pr[talk.0]["pageInfo"];
        let cursor = info["startCursor"].as_str();
        let cursor = cursor.filter(|_| info["hasPreviousPage"] == true)?;
        Some(read_talk(
            talk,
            &format!(", before: {}", Value::from(cursor)),
        ))
    });
    parts.collect()
}

/// Pull request `n`, with at most `part` bytes of each kind of text. `landed`: the messages of the commits it brought into
/// the branch. An outsider's own commits may never have got there, so only these speak for theirs.
fn pull_request(
    pr: &Value,
    n: u32,
    part: usize,
    landed: &[&str],
    discussion: Vec<Said>,
    files: Vec<String>,
) -> MergedPr {
    let trusted = ours(pr);
    let messages: Vec<String> = match trusted {
        true => {
            let commits = nodes(&pr["commits"]).iter();
            commits.map(|c| text(&c["commit"], "message")).collect()
        }
        false => landed.iter().map(|m| (*m).to_owned()).collect(),
    };
    let title = text(pr, "title");
    let title: Vec<&str> = title.split_whitespace().collect();
    MergedPr {
        trusted,
        number: n,
        title: clip(&title.join(" "), 500),
        body: clip(&shown(&text(pr, "body")), part),
        author: actor(&pr["author"]).unwrap_or_else(|| "ghost".into()),
        merged_at: time(&pr["mergedAt"]),
        commits: within(part, messages.into_iter()),
        discussion,
        files,
    }
}

/// The entries of `pr`'s discussion that count: those by its `author` and by [`our`](ours) people that say something.
fn entries(pr: &Value, author: &Value) -> Vec<Value> {
    let counts = |entry: &&Value| {
        let by = &entry["author"];
        entry["state"] != "PENDING"
            && !text(entry, "body").trim().is_empty()
            && (ours(entry) || (person(by) && by["login"] == author["login"]))
    };
    let threads = nodes(&pr["reviewThreads"]).iter();
    let parts = [&pr["comments"], &pr["reviews"]].into_iter();
    let all = parts.chain(threads.map(|thread| &thread["comments"]));
    all.flat_map(nodes).filter(counts).cloned().collect()
}

/// Whether `entry`, a pull request or something said on one, is by a person of the repository: its owner, a member of its
/// organization, or a collaborator. Only they and its author can change the text later.
fn ours(entry: &Value) -> bool {
    let association = entry["authorAssociation"].as_str();
    person(&entry["author"]) && matches!(association, Some("OWNER" | "MEMBER" | "COLLABORATOR"))
}

/// Not a bot or a deleted account.
fn person(by: &Value) -> bool {
    by["login"].is_string() && by["__typename"] != "Bot"
}

/// `text` without its HTML comments. GitHub doesn't show them, so whoever approved the pull request never saw them. One
/// that isn't closed hides the rest.
fn shown(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, hidden)) = rest.split_once("<!--") {
        out.push_str(before);
        rest = hidden.split_once("-->").map_or("", |(_, after)| after);
    }
    out + rest
}

/// `messages` that say something, cleaned, until `most` bytes are full.
fn within(most: usize, messages: impl Iterator<Item = String>) -> Vec<String> {
    let mut left = most;
    let messages = messages.map(|message| {
        let message = clip(&message, left);
        left -= message.len();
        message
    });
    messages.filter(|message| !message.is_empty()).collect()
}

/// `said` within `most` bytes. Everyone gets an even share, and who needs less leaves the rest to the others. Of one
/// person's words, the first ones stay.
fn shared(most: usize, mut said: Vec<Said>) -> Vec<Said> {
    let mut sizes: HashMap<String, usize> = HashMap::new();
    for one in &said {
        *sizes.entry(one.by.clone()).or_default() += one.text.len();
    }
    let mut people: Vec<(usize, String)> = sizes.into_iter().map(|(by, size)| (size, by)).collect();
    people.sort();
    let (mut left, mut waiting) = (most, people.len());
    let mut shares: HashMap<String, usize> = HashMap::new();
    for (size, by) in people {
        let share = size.min(left / waiting);
        left -= share;
        waiting -= 1;
        shares.insert(by, share);
    }
    said.retain_mut(|one| {
        let share = shares.get_mut(&one.by).expect("everyone has a share");
        let whole = one.text.len();
        one.text = clip(&one.text, *share);
        // Once something is cut, scraps of what follows say nothing.
        *share = if one.text.len() < whole {
            0
        } else {
            *share - whole
        };
        !one.text.is_empty()
    });
    said
}

/// `text` trimmed, without control and invisible characters but line breaks and tabs, and at most `most` bytes long.
fn clip(text: &str, most: usize) -> String {
    let mut text = commits::clean(text.trim(), true);
    text.truncate(text.floor_char_boundary(most));
    text.truncate(text.trim_end().len());
    text
}

/// A full commit id: SHA-1 or SHA-256 in hex.
fn full_id(v: &Value) -> Result<String> {
    v.as_str()
        .filter(|id| matches!(id.len(), 40 | 64) && commits::commit_id(id).is_ok())
        .map(str::to_owned)
        .ok_or_else(|| "GitHub did not return a commit id.".into())
}

fn nodes(v: &Value) -> &[Value] {
    v["nodes"].as_array().map_or(&[], Vec::as_slice)
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_owned()
}

/// Unix seconds, 0 when GitHub gave no time.
fn time(v: &Value) -> u64 {
    let at = v.as_str().and_then(unix);
    at.and_then(|at| at.try_into().ok()).unwrap_or(0)
}
