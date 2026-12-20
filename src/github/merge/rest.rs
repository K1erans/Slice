//! The REST replies the merge queue reads when GitHub's one GraphQL query didn't hold a list in full: every review,
//! comment and label of a busy pull request, and the head commit's check runs and statuses. They fill the same
//! [`Snapshot`](slice_core::rules::Snapshot) fields the GraphQL reply fills, the way the merge App reads them
//! (`crates/slice-merge/src/read/rest.rs`), so both judge the same facts.

use super::AppRun;
use super::snapshots::actor_login;
use crate::github::unix;
use serde_json::Value;
use slice_core::rules::{
    self, CheckKind, CheckState, Comment, CommitCheck, Poster, Review, ReviewState,
};
use std::collections::{HashMap, HashSet};

/// Submitted reviews, oldest first as GitHub lists them; pending ones left out. `can_write` holds each reviewer's
/// push access by login; one not in it has none.
pub(super) fn reviews(entries: &[Value], can_write: &HashMap<String, bool>) -> Vec<Review> {
    entries
        .iter()
        .filter_map(|r| {
            let state = match r["state"].as_str()? {
                "APPROVED" => ReviewState::Approved,
                "CHANGES_REQUESTED" => ReviewState::ChangesRequested,
                "COMMENTED" => ReviewState::Commented,
                "DISMISSED" => ReviewState::Dismissed,
                _ => return None,
            };
            let author = login(&r["user"]);
            Some(Review {
                can_write: can_write.get(&author).copied().unwrap_or(false),
                author,
                state,
                commit: text(&r["commit_id"]),
                body: text(&r["body"]),
                submitted_at: time(&r["submitted_at"]).unwrap_or(0),
            })
        })
        .collect()
}

/// The reviewers whose push access a [`reviews`] list needs, each once. A deleted account (`ghost`) and a bot, which
/// can't push, are never asked.
pub(super) fn reviewers(entries: &[Value]) -> Vec<String> {
    let mut seen = HashSet::new();
    entries
        .iter()
        .filter_map(|r| actor_login(&r["user"], &r["user"]["type"]))
        .filter(|l| !l.ends_with("[bot]") && seen.insert(l.clone()))
        .collect()
}

/// Whether a `collaborators/{login}/permission` reply lets that login push: write, maintain or admin.
pub(super) fn can_push(reply: &Value) -> bool {
    matches!(
        reply["role_name"].as_str(),
        Some("admin" | "maintain" | "write")
    ) || matches!(reply["permission"].as_str(), Some("admin" | "write"))
}

/// Issue comments, each with its own times.
pub(super) fn comments(entries: &[Value]) -> Vec<Comment> {
    entries
        .iter()
        .map(|c| {
            let created_at = time(&c["created_at"]).unwrap_or(0);
            Comment {
                author: login(&c["user"]),
                body: text(&c["body"]),
                created_at,
                updated_at: time(&c["updated_at"]).unwrap_or(created_at),
            }
        })
        .collect()
}

/// Label names; blank ones left out.
pub(super) fn labels(entries: &[Value]) -> Vec<String> {
    entries
        .iter()
        .map(|l| text(&l["name"]))
        .filter(|l| !l.is_empty())
        .collect()
}

/// `head`'s check runs, and the `Slice merge` runs among them (whichever App posted each) with their text. `required`
/// names the checks branch protection requires, as GraphQL said. A completed run with a conclusion this doesn't know
/// fails, as the merge App reads it.
pub(super) fn check_runs(
    runs: &[Value],
    head: &str,
    required: &HashSet<(CheckKind, String)>,
) -> (Vec<CommitCheck>, Vec<AppRun>) {
    let mut app_runs = Vec::new();
    let checks = runs
        .iter()
        .map(|run| {
            let name = text(&run["name"]);
            let slug = run["app"]["slug"].as_str().filter(|s| !s.is_empty());
            if name.trim() == rules::app_report::CHECK_NAME
                && let (Some(slug), Some(id)) = (slug, run["id"].as_u64())
            {
                app_runs.push(AppRun {
                    slug: slug.to_owned(),
                    id,
                    text: Some(text(&run["output"]["text"])),
                    version: String::new(),
                });
            }
            let state = match (run["status"].as_str(), run["conclusion"].as_str()) {
                (Some("completed"), Some("success" | "neutral" | "skipped")) => CheckState::Passed,
                (Some("completed"), Some("cancelled")) => CheckState::Cancelled,
                (Some("completed"), _) => CheckState::Failed,
                _ => CheckState::Pending,
            };
            let suite = match (run["app"]["id"].as_u64(), run["check_suite"]["id"].as_u64()) {
                (Some(app), Some(id)) => format!("{app}/{id}"),
                _ => String::new(),
            };
            CommitCheck {
                required: required.contains(&(CheckKind::Run, name.trim().to_owned())),
                name,
                kind: CheckKind::Run,
                state,
                commit: head.to_owned(),
                poster: slug.map(|slug| Poster {
                    login: format!("{slug}[bot]"),
                    maintainer: false,
                }),
                description: text(&run["output"]["title"]),
                summary: text(&run["output"]["summary"]),
                updated_at: time(&run["completed_at"])
                    .or_else(|| time(&run["started_at"]))
                    .unwrap_or(0),
                suite,
            }
        })
        .collect();
    (checks, app_runs)
}

/// `head`'s statuses, each context's newest only. `statuses` is GitHub's list, newest first.
pub(super) fn statuses(
    statuses: &[Value],
    head: &str,
    required: &HashSet<(CheckKind, String)>,
) -> Vec<CommitCheck> {
    let mut seen = HashSet::new();
    statuses
        .iter()
        .filter(|s| seen.insert(text(&s["context"])))
        .map(|s| {
            let name = text(&s["context"]);
            CommitCheck {
                required: required.contains(&(CheckKind::Status, name.trim().to_owned())),
                kind: CheckKind::Status,
                state: match s["state"].as_str() {
                    Some("success") => CheckState::Passed,
                    Some("failure" | "error") => CheckState::Failed,
                    _ => CheckState::Pending,
                },
                commit: head.to_owned(),
                poster: actor_login(&s["creator"], &s["creator"]["type"]).map(|login| Poster {
                    login,
                    maintainer: false,
                }),
                description: text(&s["description"]),
                summary: String::new(),
                updated_at: time(&s["updated_at"])
                    .or_else(|| time(&s["created_at"]))
                    .unwrap_or(0),
                suite: String::new(),
                name,
            }
        })
        .collect()
}

/// A REST `user`'s login as rules spell it; a deleted account is `ghost`, as on GitHub.
fn login(user: &Value) -> String {
    actor_login(user, &user["type"]).unwrap_or_else(|| "ghost".into())
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn time(v: &Value) -> Option<i64> {
    unix(v.as_str()?)
}

#[cfg(test)]
mod tests;
