//! REST bodies -> slice-core's snapshot parts. Pure: the caller does the reading.

use super::graphql::Extras;
use super::{CHECK_NAME, FilePatch, OwnCheck};
use crate::github::unix_time;
use base64::Engine;
use serde_json::Value;
use slice_core::rules::{
    Changed, CheckKind, CheckState, Comment, CommitCheck, Mergeable, ParseError, ParseOptions,
    Poster, PrState, Review, ReviewState, RulesFile, SettingsFile, parse, parse_settings,
};
use std::collections::{HashMap, HashSet};

/// `compare` lists at most this many changed files; a list that long may be cut short.
pub(super) const MAX_COMPARE_FILES: usize = 300;
/// `pulls/{n}/files` lists at most this many changed files; a list that long may be cut short.
pub(super) const MAX_PULL_FILES: usize = 3_000;
/// The largest rules or review settings file read.
const MAX_RULES_BYTES: usize = 1 << 20;

/// The prefix of the statuses Slice posts, whose poster's role matters.
pub(super) const SLICE_STATUS_PREFIX: &str = "Slice /";

/// `/repos/{r}/contents/{RULES_PATH}`'s body as a rules file.
pub(super) fn rules_file(body: &Value) -> RulesFile {
    match file_text(body, "The rules file") {
        Ok(text) => match parse(&text, ParseOptions::default()) {
            Ok(rules) => RulesFile::Rules(rules),
            Err(e) => RulesFile::Broken(e),
        },
        Err(e) => RulesFile::Broken(e),
    }
}

/// `/repos/{r}/contents/{SETTINGS_PATH}`'s body as a review settings file.
pub(super) fn settings_file(body: &Value) -> SettingsFile {
    match file_text(body, "The review settings file").and_then(|text| parse_settings(&text)) {
        Ok(settings) => SettingsFile::Settings(settings),
        Err(e) => SettingsFile::Broken(e),
    }
}

/// A contents reply's text; an error at line 1 when it isn't a readable text file. `name` starts each message.
fn file_text(body: &Value, name: &str) -> Result<String, ParseError> {
    contents_text(body, name).map_err(|message| ParseError {
        line: 1,
        column: 1,
        message,
    })
}

/// Decodes base64 `content` from a GitHub `/contents/` reply. `None` when the encoding isn't
/// base64 or the payload isn't valid base64.
pub(crate) fn decode_base64(body: &Value) -> Option<Vec<u8>> {
    if body["encoding"] != "base64" {
        return None;
    }
    let encoded: Vec<u8> = body["content"]
        .as_str()?
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD.decode(encoded).ok()
}

fn contents_text(body: &Value, name: &str) -> Result<String, String> {
    if body.is_array() {
        return Err(format!("{name} is a folder, not a file"));
    }
    if body["type"] != "file" {
        return Err(format!("{name} isn't a plain file"));
    }
    if body["encoding"] != "base64" {
        return Err(format!(
            "GitHub didn't send the text of {}; keep it under 1 MiB",
            name.to_lowercase()
        ));
    }
    let bytes = decode_base64(body).ok_or_else(|| {
        format!(
            "GitHub sent {} in a form that couldn't be decoded",
            name.to_lowercase()
        )
    })?;
    if bytes.len() > MAX_RULES_BYTES {
        return Err(format!("{name} is over 1 MiB"));
    }
    String::from_utf8(bytes).map_err(|_| format!("{name} isn't UTF-8 text"))
}

/// Draft, or open (the list holds open pull requests only).
pub(super) fn state(pull: &Value) -> PrState {
    match (
        pull["draft"] == true,
        pull["merged"] == true,
        text(&pull["state"]),
    ) {
        (_, true, _) => PrState::Merged,
        (_, _, "closed") => PrState::Closed,
        (true, _, _) => PrState::Draft,
        _ => PrState::Open,
    }
}

/// From a fork: the head repository is gone or isn't the base repository.
pub(super) fn fork(pull: &Value) -> bool {
    let head = &pull["head"]["repo"]["full_name"];
    head.is_null() || *head != pull["base"]["repo"]["full_name"]
}

/// `mergeable_state` with `has_hooks` folded into Clean.
pub(super) fn mergeable(pull: &Value) -> Mergeable {
    match text(&pull["mergeable_state"]) {
        "clean" | "has_hooks" => Mergeable::Clean,
        "unstable" => Mergeable::Unstable,
        "blocked" => Mergeable::Blocked,
        "behind" => Mergeable::Behind,
        "dirty" => Mergeable::Dirty,
        "draft" => Mergeable::Draft,
        _ => Mergeable::Unknown,
    }
}

/// Label names.
pub(super) fn labels(pull: &Value) -> Vec<String> {
    list(&pull["labels"])
        .filter_map(|l| l["name"].as_str().map(str::to_string))
        .collect()
}

/// A file's diff: delegates to `slice_core::rules::jev::listed_patch` so the App and Slice classify renames and
/// binaries identically.
fn patch(f: &Value) -> Option<String> {
    slice_core::rules::jev::listed_patch(
        f["patch"].as_str(),
        f["status"].as_str().unwrap_or_default(),
        f["additions"].as_u64().unwrap_or(0),
        f["deletions"].as_u64().unwrap_or(0),
    )
}

/// A list of changed files as `compare` or `pulls/{n}/files` gives it.
#[derive(Debug, Default)]
pub(super) struct Listed {
    /// Each file's path and line counts.
    pub changed: Vec<Changed>,
    /// Old paths of renamed files.
    pub moved_from: Vec<String>,
    /// Each file's diff.
    pub patches: Vec<FilePatch>,
}

/// The changed files in `files`, a list GitHub sent whole.
pub(super) fn listed(files: &[Value]) -> Listed {
    Listed {
        changed: files
            .iter()
            .map(|f| Changed {
                path: text(&f["filename"]).to_string(),
                added: count(&f["additions"]),
                removed: count(&f["deletions"]),
            })
            .collect(),
        moved_from: files
            .iter()
            .filter_map(|f| f["previous_filename"].as_str().map(str::to_string))
            .collect(),
        patches: files
            .iter()
            .map(|f| FilePatch {
                path: text(&f["filename"]).to_string(),
                previous: f["previous_filename"].as_str().map(str::to_string),
                patch: patch(f),
            })
            .collect(),
    }
}

/// The authors of approving reviews GraphQL said nothing about (it lists the first 100 reviews only), each once.
pub(super) fn approvers_unknown<'a>(reviews: &'a [Value], extras: &Extras) -> Vec<&'a str> {
    let mut logins: Vec<&str> = Vec::new();
    for r in reviews {
        let known = r["id"]
            .as_u64()
            .is_some_and(|id| extras.can_write.contains_key(&id));
        let login = login(&r["user"]);
        if text(&r["state"]) == "APPROVED"
            && !known
            && !login.is_empty()
            && !logins.contains(&login)
        {
            logins.push(login);
        }
    }
    logins
}

/// Submitted reviews, oldest first as GitHub lists them; pending ones left out. Write access comes from GraphQL's
/// answer for the review, else from `writers` (login -> can push), else none.
pub(super) fn reviews(
    reviews: &[Value],
    extras: &Extras,
    writers: &HashMap<String, bool>,
) -> Vec<Review> {
    reviews
        .iter()
        .filter_map(|r| {
            let state = match text(&r["state"]) {
                "APPROVED" => ReviewState::Approved,
                "CHANGES_REQUESTED" => ReviewState::ChangesRequested,
                "COMMENTED" => ReviewState::Commented,
                "DISMISSED" => ReviewState::Dismissed,
                _ => return None,
            };
            let can_write = r["id"]
                .as_u64()
                .and_then(|id| extras.can_write.get(&id).copied())
                .or_else(|| writers.get(login(&r["user"])).copied())
                .unwrap_or(false);
            Some(Review {
                author: login(&r["user"]).to_string(),
                state,
                commit: text(&r["commit_id"]).to_string(),
                body: text(&r["body"]).to_string(),
                can_write,
                submitted_at: time(&r["submitted_at"]),
            })
        })
        .collect()
}

/// The check runs on the head, without the App's own, and the App's own run.
pub(super) fn check_runs(
    runs: &[Value],
    bot_login: &str,
    extras: &Extras,
) -> (Vec<CommitCheck>, Option<OwnCheck>) {
    let mut checks = Vec::new();
    let mut own: Option<OwnCheck> = None;
    for run in runs {
        let name = text(&run["name"]).to_string();
        let poster = run["app"]["slug"].as_str().map(|slug| Poster {
            login: format!("{slug}[bot]"),
            maintainer: false,
        });
        let output = &run["output"];
        if name == CHECK_NAME && poster.as_ref().is_some_and(|p| p.login == bot_login) {
            let Some(id) = run["id"].as_u64() else {
                continue;
            };
            // Should there be more than one, the newest (highest ID) is the one to update.
            if own.as_ref().is_none_or(|o| o.id < id) {
                own = Some(OwnCheck {
                    id,
                    status: text(&run["status"]).to_string(),
                    conclusion: run["conclusion"].as_str().map(str::to_string),
                    title: text(&output["title"]).to_string(),
                    summary: text(&output["summary"]).to_string(),
                    text: text(&output["text"]).to_string(),
                });
            }
            continue;
        }
        let state = match (text(&run["status"]), text(&run["conclusion"])) {
            ("completed", "success" | "neutral" | "skipped") => CheckState::Passed,
            ("completed", "cancelled") => CheckState::Cancelled,
            ("completed", _) => CheckState::Failed,
            _ => CheckState::Pending,
        };
        let updated_at = match run["completed_at"].as_str() {
            Some(_) => time(&run["completed_at"]),
            None => time(&run["started_at"]),
        };
        checks.push(CommitCheck {
            required: extras.required.contains(&(CheckKind::Run, name.clone())),
            name,
            kind: CheckKind::Run,
            state,
            commit: text(&run["head_sha"]).to_string(),
            poster,
            description: text(&output["title"]).to_string(),
            summary: text(&output["summary"]).to_string(),
            updated_at,
            suite: suite(run),
        });
    }
    (checks, own)
}

/// A check run's `<app id>/<check suite id>`, the same string Slice builds from GraphQL; empty when GitHub sent
/// either id without a number.
fn suite(run: &Value) -> String {
    match (run["app"]["id"].as_u64(), run["check_suite"]["id"].as_u64()) {
        (Some(app), Some(suite)) => format!("{app}/{suite}"),
        _ => String::new(),
    }
}

/// Each context's newest status. `statuses` is GitHub's list, newest first.
pub(super) fn newest_statuses(statuses: &[Value]) -> Vec<&Value> {
    let mut seen = HashSet::new();
    statuses
        .iter()
        .filter(|s| seen.insert(text(&s["context"])))
        .collect()
}

/// The logins whose role matters: creators of `Slice /` statuses.
pub(super) fn slice_status_posters<'a>(statuses: &[&'a Value]) -> Vec<&'a str> {
    statuses
        .iter()
        .filter(|s| text(&s["context"]).starts_with(SLICE_STATUS_PREFIX))
        .filter_map(|s| s["creator"]["login"].as_str())
        .collect()
}

/// Statuses on `head`; `maintainers` holds the role of each `Slice /` status's creator.
pub(super) fn statuses(
    statuses: &[&Value],
    head: &str,
    extras: &Extras,
    maintainers: &HashMap<String, bool>,
) -> Vec<CommitCheck> {
    statuses
        .iter()
        .map(|s| {
            let name = text(&s["context"]).to_string();
            let slice = name.starts_with(SLICE_STATUS_PREFIX);
            let poster = s["creator"]["login"].as_str().map(|login| Poster {
                login: login.to_string(),
                maintainer: slice && maintainers.get(login).copied().unwrap_or(false),
            });
            let state = match text(&s["state"]) {
                "success" => CheckState::Passed,
                "pending" => CheckState::Pending,
                _ => CheckState::Failed,
            };
            CommitCheck {
                required: extras.required.contains(&(CheckKind::Status, name.clone())),
                name,
                kind: CheckKind::Status,
                state,
                commit: head.to_string(),
                poster,
                description: text(&s["description"]).to_string(),
                summary: String::new(),
                updated_at: time(&s["updated_at"]),
                suite: String::new(),
            }
        })
        .collect()
}

/// Issue comments.
pub(super) fn comments(comments: &[Value]) -> Vec<Comment> {
    comments
        .iter()
        .map(|c| {
            let created_at = time(&c["created_at"]);
            Comment {
                author: login(&c["user"]).to_string(),
                body: text(&c["body"]).to_string(),
                created_at,
                updated_at: c["updated_at"]
                    .as_str()
                    .and_then(unix_time)
                    .unwrap_or(created_at),
            }
        })
        .collect()
}

/// The earliest `created_at` among the head's check suites. GitHub creates a suite per app when a commit is first
/// pushed, unless the repository turned that app's `auto_trigger_checks` off. A sha first pushed on another branch,
/// then fast-forwarded onto this one, keeps that older suite's time (no force push marks the move): the poller closes
/// that gap with when it first saw the head.
pub(super) fn earliest_suite(suites: &[Value]) -> Option<i64> {
    suites
        .iter()
        .filter_map(|s| s["created_at"].as_str().and_then(unix_time))
        .min()
}

/// A string field, or "" when it is null or absent.
pub(super) fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// A user object's login.
pub(super) fn login(user: &Value) -> &str {
    text(&user["login"])
}

/// An array's items; none when it isn't one.
pub(super) fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn count(value: &Value) -> usize {
    value
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0)
}

/// A GitHub time in Unix seconds; 0 (long ago) when absent or unreadable.
fn time(value: &Value) -> i64 {
    value.as_str().and_then(unix_time).unwrap_or(0)
}
