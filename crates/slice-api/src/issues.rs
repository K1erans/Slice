//! Batched idempotent GitHub Issue filing and 30-day / 7-day sunset reminders for `slice-api`.
//!
//! Every auto-filed issue embeds a hidden HTML marker (`<!-- slice-api:id=<batch-id> -->`). `slice-api` checks
//! both open and closed issues before creating one so restarts never create duplicates and closed issues are never
//! reopened.

use serde::{Deserialize, Serialize};
use serde_json::json;
use slice_app_kit::github::{Auth, Github, Token, status_error};
use slice_core::api_bot::{ApiChange, ChangeKind, Evidence, SearchMatch};

/// One existing `api-bot` issue read from GitHub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedIssue {
    pub number: u64,
    pub html_url: String,
    pub state: String,
    pub body: String,
}

/// Per-issue linkage returned by [`ensure_batch_issues`] so each alert links to its own exact GitHub Issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueLink {
    pub change_ids: Vec<String>,
    pub number: u64,
    pub url: String,
    pub closed: bool,
    pub created: bool,
}

/// Outcome of ensuring an auto-filed issue for a batch of changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssueOutcome {
    Created { number: u64, url: String },
    AlreadyOpen { number: u64, url: String },
    ClosedByHuman { number: u64 },
}

/// Hidden HTML marker embedding a batch ID inside the GitHub Issue body.
pub fn issue_marker(batch_id: &str) -> String {
    format!("<!-- slice-api:id={batch_id} -->")
}

/// Hidden HTML marker for a sunset reminder comment (`"30d"` or `"7d"`).
pub fn reminder_marker(window: &str) -> String {
    format!("<!-- slice-api:reminder={window} -->")
}

/// Deterministic batch ID for a set of changes detected for one API.
pub fn batch_id(api_id: &str, changes: &[ApiChange]) -> String {
    let mut ids: Vec<&str> = changes.iter().map(|c| c.id.as_str()).collect();
    ids.sort();
    let mut h = blake3::Hasher::new();
    h.update(api_id.as_bytes());
    for id in ids {
        h.update(b"\0");
        h.update(id.as_bytes());
    }
    h.finalize().to_hex()[..16].to_string()
}

/// Lists all issues (open + closed) with label `api-bot` on `repo`.
pub fn list_api_bot_issues(
    github: &Github,
    token: &Token,
    repo: &str,
) -> Result<Vec<TrackedIssue>, String> {
    let (items, _) = github
        .get_all(
            Auth::Token(token),
            &format!("/repos/{repo}/issues?state=all&labels=api-bot&per_page=100"),
        )
        .map_err(|e| format!("Can't list api-bot issues on {repo}: {e}"))?;
    let mut out = Vec::new();
    for item in items {
        if item.get("pull_request").is_some() {
            continue;
        }
        let Some(number) = item["number"].as_u64() else {
            continue;
        };
        out.push(TrackedIssue {
            number,
            html_url: item["html_url"].as_str().unwrap_or_default().to_string(),
            state: item["state"].as_str().unwrap_or("open").to_string(),
            body: item["body"].as_str().unwrap_or_default().to_string(),
        });
    }
    Ok(out)
}

/// Inputs to [`ensure_batch_issue`].
pub struct BatchIssue<'a> {
    pub repo: &'a str,
    pub api_name: &'a str,
    pub api_id: &'a str,
    pub changes: &'a [ApiChange],
    pub matches: &'a [SearchMatch],
    pub existing: &'a [TrackedIssue],
}

/// Files (or finds) GitHub Issue(s) for `req.changes`, returning exact per-change linkages so covered changes
/// link to their existing issues and uncovered changes link to the newly filed issue.
pub fn ensure_batch_issues(
    github: &Github,
    token: &Token,
    req: &BatchIssue<'_>,
) -> Result<Vec<IssueLink>, String> {
    let BatchIssue {
        repo,
        api_name,
        api_id,
        changes,
        matches,
        existing,
    } = *req;
    let bid = batch_id(api_id, changes);
    let marker = issue_marker(&bid);
    if let Some(found) = existing.iter().find(|i| i.body.contains(&marker)) {
        return Ok(vec![IssueLink {
            change_ids: changes.iter().map(|c| c.id.clone()).collect(),
            number: found.number,
            url: found.html_url.clone(),
            closed: found.state == "closed",
            created: false,
        }]);
    }

    let mut links: Vec<IssueLink> = Vec::new();
    let mut uncovered: Vec<ApiChange> = Vec::new();
    for c in changes {
        let single = issue_marker(&c.id);
        if let Some(found) = existing.iter().find(|i| i.body.contains(&single)) {
            if let Some(link) = links.iter_mut().find(|l| l.number == found.number) {
                link.change_ids.push(c.id.clone());
            } else {
                links.push(IssueLink {
                    change_ids: vec![c.id.clone()],
                    number: found.number,
                    url: found.html_url.clone(),
                    closed: found.state == "closed",
                    created: false,
                });
            }
        } else {
            uncovered.push(c.clone());
        }
    }
    if uncovered.is_empty() {
        return Ok(links);
    }

    let eff_bid = batch_id(api_id, &uncovered);
    let eff_marker = issue_marker(&eff_bid);
    if let Some(found) = existing.iter().find(|i| i.body.contains(&eff_marker)) {
        links.push(IssueLink {
            change_ids: uncovered.iter().map(|c| c.id.clone()).collect(),
            number: found.number,
            url: found.html_url.clone(),
            closed: found.state == "closed",
            created: false,
        });
        return Ok(links);
    }

    let breaking = uncovered
        .iter()
        .filter(|c| c.kind == ChangeKind::Breaking)
        .count();
    let deprecations = uncovered
        .iter()
        .filter(|c| c.kind == ChangeKind::Deprecation)
        .count();
    let title = if breaking > 0 && deprecations > 0 {
        format!("[API Bot] {api_name}: {breaking} breaking, {deprecations} deprecation(s)")
    } else if breaking > 0 {
        format!("[API Bot] {api_name}: {breaking} breaking change(s)")
    } else if deprecations > 0 {
        format!("[API Bot] {api_name}: {deprecations} deprecation(s)")
    } else {
        format!("[API Bot] {api_name}: {} update(s)", uncovered.len())
    };

    let body = render_issue_body(&eff_bid, api_name, &uncovered, matches);
    let reply = github
        .send(
            Auth::Token(token),
            "POST",
            &format!("/repos/{repo}/issues"),
            &json!({
                "title": title,
                "body": body,
                "labels": ["api-bot"],
            }),
        )
        .map_err(|e| format!("Couldn't create issue on {repo}: {e}"))?;
    if !(200..300).contains(&reply.status) {
        return Err(format!(
            "GitHub refused to create issue on {repo}: {}",
            status_error(reply.status, &reply.body)
        ));
    }
    let number = reply.body["number"]
        .as_u64()
        .ok_or_else(|| format!("GitHub issue reply on {repo} had no number"))?;
    let url = reply.body["html_url"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    links.push(IssueLink {
        change_ids: uncovered.into_iter().map(|c| c.id).collect(),
        number,
        url,
        closed: false,
        created: true,
    });
    Ok(links)
}

/// Files (or finds) one batched GitHub Issue for `req.changes` on `req.repo`. Never duplicates and never reopens
/// a closed issue.
pub fn ensure_batch_issue(
    github: &Github,
    token: &Token,
    req: &BatchIssue<'_>,
) -> Result<IssueOutcome, String> {
    let links = ensure_batch_issues(github, token, req)?;
    if let Some(created) = links.iter().find(|l| l.created) {
        return Ok(IssueOutcome::Created {
            number: created.number,
            url: created.url.clone(),
        });
    }
    if let Some(first) = links.first() {
        return Ok(if first.closed {
            IssueOutcome::ClosedByHuman {
                number: first.number,
            }
        } else {
            IssueOutcome::AlreadyOpen {
                number: first.number,
                url: first.url.clone(),
            }
        });
    }
    Err("No changes provided for issue batch".into())
}

/// Checks if an open issue has a sunset date within 30 days or 7 days and posts one idempotent reminder comment +
/// `sunset-soon` label.
pub fn maybe_post_sunset_reminder(
    github: &Github,
    token: &Token,
    repo: &str,
    issue_number: u64,
    api_name: &str,
    sunset_date: &str,
    now_secs: i64,
) -> Result<Option<&'static str>, String> {
    let Some(days_left) = days_until_iso_date(sunset_date, now_secs) else {
        return Ok(None);
    };
    let window = if (0..=7).contains(&days_left) {
        "7d"
    } else if (8..=30).contains(&days_left) {
        "30d"
    } else {
        return Ok(None);
    };
    let marker = reminder_marker(window);
    let (comments, _) = github
        .get_all(
            Auth::Token(token),
            &format!("/repos/{repo}/issues/{issue_number}/comments?per_page=100"),
        )
        .map_err(|e| format!("Can't read comments on {repo}#{issue_number}: {e}"))?;
    if comments
        .iter()
        .any(|c| c["body"].as_str().unwrap_or_default().contains(&marker))
    {
        return Ok(None);
    }

    let body = format!(
        "**Sunset reminder:** `{api_name}` deprecation sunset is on **{sunset_date}** ({days_left} day(s) remaining).\n\n{marker}"
    );
    let reply = github
        .send(
            Auth::Token(token),
            "POST",
            &format!("/repos/{repo}/issues/{issue_number}/comments"),
            &json!({ "body": body }),
        )
        .map_err(|e| format!("Can't post sunset reminder on {repo}#{issue_number}: {e}"))?;
    if !(200..300).contains(&reply.status) {
        return Err(format!(
            "GitHub refused sunset reminder on {repo}#{issue_number}: {}",
            status_error(reply.status, &reply.body)
        ));
    }
    let _ = github.send(
        Auth::Token(token),
        "POST",
        &format!("/repos/{repo}/issues/{issue_number}/labels"),
        &json!({ "labels": ["sunset-soon"] }),
    );
    Ok(Some(window))
}

/// Renders Markdown for an auto-filed API Bot issue.
pub fn render_issue_body(
    bid: &str,
    api_name: &str,
    changes: &[ApiChange],
    matches: &[SearchMatch],
) -> String {
    let mut out = format!("Detected upstream API change(s) for **{api_name}**.\n\n### What changed\n\n");
    for c in changes.iter().take(25) {
        let tag = match c.kind {
            ChangeKind::Breaking => "BREAKING",
            ChangeKind::Deprecation => "DEPRECATION",
            ChangeKind::Behavior => "BEHAVIOR",
            ChangeKind::Additive => "ADDITIVE",
        };
        let sunset = c
            .sunset_date
            .as_deref()
            .map(|s| format!(" *(sunset: {s})*"))
            .unwrap_or_default();
        out.push_str(&format!("- **[{tag}]** {}{sunset}\n", c.summary));
        match &c.evidence {
            Evidence::SpecDiff { before, after } => {
                out.push_str(&format!("  - Before: `{before}` → After: `{after}`\n"));
            }
            Evidence::QuotedExcerpt { quote, url, .. } => {
                let single: String = quote.lines().take(3).collect::<Vec<_>>().join(" ");
                out.push_str(&format!("  - > {single}\n"));
                if let Some(u) = url {
                    out.push_str(&format!("  - Source: {u}\n"));
                }
            }
        }
    }
    if changes.len() > 25 {
        out.push_str(&format!("\n*…and {} more changes.*\n", changes.len() - 25));
    }
    if !matches.is_empty() {
        out.push_str("\n### Matched references in default branch\n\n");
        for m in matches.iter().take(15) {
            out.push_str(&format!("- `{}:{}` — `{}`\n", m.path, m.line, m.text.replace('`', "'")));
        }
    }
    out.push_str(&format!(
        "\nOpen **More tools → API Bot** in Slice for AI-verified call sites and a migration brief.\n\n{}\n",
        issue_marker(bid)
    ));
    for c in changes {
        out.push_str(&issue_marker(&c.id));
        out.push('\n');
    }
    out
}

/// Whole days from `now_secs` until an ISO date `YYYY-MM-DD` (negative once `now_secs` is past `YYYY-MM-DD 00:00:00Z`).
pub fn days_until_iso_date(date: &str, now_secs: i64) -> Option<i64> {
    let ts = slice_app_kit::github::unix_time(&format!("{}T00:00:00Z", date.trim()))?;
    Some((ts - now_secs).div_euclid(86_400))
}

#[cfg(test)]
mod tests {
    use super::*;
    use slice_app_kit::testing::FakeGithub;
    use slice_core::api_bot::Detection;

    fn sample_change(sunset: Option<&str>) -> ApiChange {
        ApiChange {
            id: "abcd1234abcd1234".into(),
            api_id: "stripe".into(),
            source_label: "OpenAPI".into(),
            kind: ChangeKind::Deprecation,
            summary: "Endpoint `POST /v1/tokens` is deprecated".into(),
            targets: vec!["/v1/tokens".into()],
            sunset_date: sunset.map(str::to_string),
            evidence: Evidence::SpecDiff {
                before: "deprecated=false".into(),
                after: "deprecated=true".into(),
            },
            detection: Detection::Deterministic,
            detected_at: 1_700_000_000,
        }
    }

    #[test]
    fn idempotent_creation_respects_closed_issues_and_posts_sunset_reminder_once() {
        let gh = FakeGithub::start();
        let client = Github::new(&gh.url);
        let token = Token::new("tok", 0);
        let change = sample_change(Some("2027-01-10"));
        let bid = batch_id("stripe", std::slice::from_ref(&change));

        // 1. Creates a new issue when none exists
        gh.route(
            "POST",
            "/repos/acme/billing/issues",
            201,
            json!({"number": 42, "html_url": "https://github.com/acme/billing/issues/42"}),
        );
        let out = ensure_batch_issue(
            &client,
            &token,
            &BatchIssue {
                repo: "acme/billing",
                api_name: "Stripe",
                api_id: "stripe",
                changes: std::slice::from_ref(&change),
                matches: &[],
                existing: &[],
            },
        )
        .unwrap();
        assert_eq!(
            out,
            IssueOutcome::Created {
                number: 42,
                url: "https://github.com/acme/billing/issues/42".into()
            }
        );

        // 2. Closed issue with the same marker -> never reopens or creates a duplicate
        let closed = vec![TrackedIssue {
            number: 42,
            html_url: "https://github.com/acme/billing/issues/42".into(),
            state: "closed".into(),
            body: format!("body\n{}", issue_marker(&bid)),
        }];
        let out2 = ensure_batch_issue(
            &client,
            &token,
            &BatchIssue {
                repo: "acme/billing",
                api_name: "Stripe",
                api_id: "stripe",
                changes: std::slice::from_ref(&change),
                matches: &[],
                existing: &closed,
            },
        )
        .unwrap();
        assert_eq!(out2, IssueOutcome::ClosedByHuman { number: 42 });
        assert_eq!(gh.requests_to("POST", "/repos/acme/billing/issues").len(), 1);

        // 3. Sunset reminder at 5 days remaining posts once
        let now_5d_before =
            slice_app_kit::github::unix_time("2027-01-05T00:00:00Z").unwrap();
        gh.route("GET", "/repos/acme/billing/issues/42/comments?per_page=100", 200, json!([]));
        gh.route("POST", "/repos/acme/billing/issues/42/comments", 201, json!({"id": 1}));
        gh.route("POST", "/repos/acme/billing/issues/42/labels", 200, json!([]));
        let w = maybe_post_sunset_reminder(
            &client,
            &token,
            "acme/billing",
            42,
            "Stripe",
            "2027-01-10",
            now_5d_before,
        )
        .unwrap();
        assert_eq!(w, Some("7d"));

        // Second run sees existing marker -> no duplicate comment
        gh.route(
            "GET",
            "/repos/acme/billing/issues/42/comments?per_page=100",
            200,
            json!([{"body": format!("reminder {}", reminder_marker("7d"))}]),
        );
        let w2 = maybe_post_sunset_reminder(
            &client,
            &token,
            "acme/billing",
            42,
            "Stripe",
            "2027-01-10",
            now_5d_before,
        )
        .unwrap();
        assert_eq!(w2, None);

        // 4. Finding #14: 1 hour AFTER sunset must be negative (never "0 day(s) remaining")
        let after_sunset =
            slice_app_kit::github::unix_time("2027-01-10T01:00:00Z").unwrap();
        assert_eq!(days_until_iso_date("2027-01-10", after_sunset), Some(-1));
        let w3 = maybe_post_sunset_reminder(
            &client,
            &token,
            "acme/billing",
            42,
            "Stripe",
            "2027-01-10",
            after_sunset,
        )
        .unwrap();
        assert_eq!(w3, None);
    }

    #[test]
    fn closed_sibling_does_not_suppress_new_change_in_same_batch() {
        let gh = FakeGithub::start();
        let client = Github::new(&gh.url);
        let token = Token::new("tok", 0);
        let old_change = sample_change(None);
        let mut new_change = sample_change(None);
        new_change.id = "ffff9999ffff9999".into();
        new_change.summary = "Endpoint `POST /v1/charges` removed".into();

        let closed_old = vec![TrackedIssue {
            number: 77,
            html_url: "https://github.com/acme/billing/issues/77".into(),
            state: "closed".into(),
            body: format!("old\n{}", issue_marker(&old_change.id)),
        }];
        gh.route(
            "POST",
            "/repos/acme/billing/issues",
            201,
            json!({"number": 78, "html_url": "https://github.com/acme/billing/issues/78"}),
        );
        let out = ensure_batch_issue(
            &client,
            &token,
            &BatchIssue {
                repo: "acme/billing",
                api_name: "Stripe",
                api_id: "stripe",
                changes: &[old_change, new_change],
                matches: &[],
                existing: &closed_old,
            },
        )
        .unwrap();
        assert_eq!(
            out,
            IssueOutcome::Created {
                number: 78,
                url: "https://github.com/acme/billing/issues/78".into()
            }
        );
        let posts = gh.requests_to("POST", "/repos/acme/billing/issues");
        assert_eq!(posts.len(), 1);
        assert!(posts[0].body.contains("POST /v1/charges"));
        assert!(!posts[0].body.contains("POST /v1/tokens"));
    }
}
