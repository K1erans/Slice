//! GitHub `gh` helpers for API Bot: reading `.github/slice-apis.yml` from `<org>/.github` and `<repo>`,
//! creating/commenting/closing/syncing `api-bot` issues, sharing local `apis.yml` via commit or pull request,
//! formatting migration briefs, and assembling org-wide blast radius tables.

use crate::api_bot::store::PendingSharePr;
use crate::remote::api_app::ExportedState;
use serde_json::{Value, json};
use slice_core::api_bot::{
    APIS_PATH, AlertRecord, ApiChange, ChangeKind, Evidence, ImpactReport, ImpactVerdict,
    RegistryFile, TriageStatus, parse_registry,
};
use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};

/// One row in the Org-wide blast radius table for a given API or change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrgRepoImpact {
    pub repo: String,
    pub api_id: String,
    pub verdict: ImpactVerdict,
    pub call_sites: usize,
    pub issue_number: Option<u64>,
    pub issue_url: Option<String>,
    pub is_current_repo: bool,
}

/// One existing GitHub `api-bot` issue read via `gh`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GhIssue {
    pub number: u64,
    pub state: String,
    pub url: String,
    pub body: String,
}

fn gh_api(method: &str, endpoint: &str, input: Option<&Value>) -> Result<Value, String> {
    let mut cmd = Command::new("gh");
    cmd.args(["api", "--hostname", "github.com", "--method", method, endpoint]);
    if input.is_some() {
        cmd.args(["--input", "-"]);
    }
    let mut child = cmd
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "Slice needs the GitHub CLI (`gh`) installed and signed in.".to_string())?;
    if let (Some(body), Some(mut stdin)) = (input, child.stdin.take()) {
        let bytes = serde_json::to_vec(body).map_err(|e| e.to_string())?;
        let _ = stdin.write_all(&bytes);
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("Failed running gh: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            format!("gh exited with status {}", out.status)
        } else {
            err
        });
    }
    if out.stdout.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("GitHub returned unexpected JSON for {endpoint}: {e}"))
}

/// Reads `.github/slice-apis.yml` from `repo`'s default branch (`RegistryFile::Missing` on 404).
pub fn read_registry_from_github(repo: &str) -> (RegistryFile, Option<String>) {
    match gh_api("GET", &format!("repos/{repo}/contents/{APIS_PATH}"), None) {
        Ok(val) => {
            let sha = val["sha"].as_str().map(str::to_string);
            let Some(encoded) = val["content"].as_str() else {
                return (RegistryFile::Missing, sha);
            };
            match decode_base64_utf8(encoded) {
                Ok(text) => match parse_registry(&text) {
                    Ok(reg) => (RegistryFile::Loaded(reg), sha),
                    Err(e) => (RegistryFile::Broken(e), sha),
                },
                Err(_) => (RegistryFile::Missing, sha),
            }
        }
        Err(_) => (RegistryFile::Missing, None),
    }
}

fn gh_api_paginated(endpoint: &str) -> Result<Vec<Value>, String> {
    let out = Command::new("gh")
        .args([
            "api",
            "--hostname",
            "github.com",
            "--paginate",
            "--slurp",
            endpoint,
        ])
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .map_err(|_| "Slice needs the GitHub CLI (`gh`) installed and signed in.".to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            format!("gh exited with status {}", out.status)
        } else {
            err
        });
    }
    let pages: Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("GitHub returned unexpected JSON for {endpoint}: {e}"))?;
    let mut items = Vec::new();
    if let Some(arr) = pages.as_array() {
        for page in arr {
            if let Some(inner) = page.as_array() {
                items.extend(inner.iter().cloned());
            } else {
                items.push(page.clone());
            }
        }
    }
    Ok(items)
}

/// Reads an arbitrary UTF-8 file from a GitHub repository (`Ok(None)` when absent).
pub fn read_file_from_github(
    repo: &str,
    path: &str,
    git_ref: Option<&str>,
) -> Result<Option<String>, String> {
    let clean = path.trim_start_matches('/');
    let endpoint = match git_ref {
        Some(r) => format!("repos/{repo}/contents/{clean}?ref={r}"),
        None => format!("repos/{repo}/contents/{clean}"),
    };
    let val = match gh_api("GET", &endpoint, None) {
        Ok(v) => v,
        Err(e) if e.contains("404") || e.contains("Not Found") => return Ok(None),
        Err(e) => return Err(e),
    };
    let Some(encoded) = val["content"].as_str() else {
        return Err(format!("{repo}:{path} is not a readable text file"));
    };
    decode_base64_utf8(encoded).map(Some)
}

/// Fetches recent GitHub releases for an SDK repository (`github:owner/repo` or `owner/repo`).
pub fn list_github_releases(sdk_repo: &str) -> Result<Value, String> {
    let repo = sdk_repo.strip_prefix("github:").unwrap_or(sdk_repo);
    gh_api("GET", &format!("repos/{repo}/releases?per_page=20"), None)
}

/// Checks whether a pull request is `"MERGED"`, `"CLOSED"`, or `"OPEN"`.
pub fn pr_state(repo: &str, number: u64) -> Option<String> {
    let val = gh_api("GET", &format!("repos/{repo}/pulls/{number}"), None).ok()?;
    if val["merged"].as_bool() == Some(true) {
        return Some("MERGED".into());
    }
    val["state"].as_str().map(|s| s.to_ascii_uppercase())
}

/// Lists all open + closed issues labeled `api-bot` on `repo` (paginated across all pages).
pub fn list_api_bot_issues(repo: &str) -> Result<Vec<GhIssue>, String> {
    let items = gh_api_paginated(&format!(
        "repos/{repo}/issues?state=all&labels=api-bot&per_page=100"
    ))?;
    let mut out = Vec::new();
    for item in items {
        if item.get("pull_request").is_some() {
            continue;
        }
        let Some(number) = item["number"].as_u64() else {
            continue;
        };
        out.push(GhIssue {
            number,
            state: item["state"].as_str().unwrap_or("open").to_string(),
            url: item["html_url"].as_str().unwrap_or_default().to_string(),
            body: item["body"].as_str().unwrap_or_default().to_string(),
        });
    }
    Ok(out)
}

/// Creates a GitHub Issue on `repo` for one alert (used in desktop-only mode or for AI-verified prose alerts).
pub fn create_issue(
    repo: &str,
    api_name: &str,
    change: &ApiChange,
    impact: &ImpactReport,
) -> Result<(u64, String), String> {
    let kind_word = match change.kind {
        ChangeKind::Breaking => "breaking change",
        ChangeKind::Deprecation => "deprecation",
        ChangeKind::Behavior => "behavior change",
        ChangeKind::Additive => "update",
    };
    let title = format!("[API Bot] {api_name}: {kind_word} — {}", truncate(&change.summary, 72));
    let body = format_migration_brief(api_name, None, change, impact);
    let reply = gh_api(
        "POST",
        &format!("repos/{repo}/issues"),
        Some(&json!({
            "title": title,
            "body": body,
            "labels": ["api-bot"],
        })),
    )?;
    let number = reply["number"]
        .as_u64()
        .ok_or_else(|| "GitHub issue reply had no number.".to_string())?;
    let url = reply["html_url"].as_str().unwrap_or_default().to_string();
    Ok((number, url))
}

/// Posts AI-verified `file:line` call sites onto an existing auto-filed issue `#N`.
pub fn post_call_sites_comment(
    repo: &str,
    issue_number: u64,
    api_name: &str,
    impact: &ImpactReport,
) -> Result<(), String> {
    let mut body = format!(
        "### Affected call sites verified by Slice ({api_name})\n\n{}\n\n",
        impact.explanation
    );
    if impact.call_sites.is_empty() {
        body.push_str("No specific call sites were cited.\n");
    } else {
        for site in &impact.call_sites {
            body.push_str(&format!(
                "- `{}:{}` — `{}`\n",
                site.path,
                site.start_line,
                site.excerpt.replace('`', "'")
            ));
        }
    }
    gh_api(
        "POST",
        &format!("repos/{repo}/issues/{issue_number}/comments"),
        Some(&json!({ "body": body })),
    )?;
    Ok(())
}

/// Closes GitHub Issue `#N` on `repo` when the user dismisses an alert with *"Also close #N on GitHub"*.
pub fn close_issue(repo: &str, issue_number: u64) -> Result<(), String> {
    gh_api(
        "PATCH",
        &format!("repos/{repo}/issues/{issue_number}"),
        Some(&json!({ "state": "closed" })),
    )?;
    Ok(())
}

/// Shares `.github/slice-apis.yml` to `repo` either directly on `default_branch` or via a pull request.
pub fn share_manifest(
    repo: &str,
    yaml: &str,
    existing_sha: Option<&str>,
    as_pr: bool,
) -> Result<Option<PendingSharePr>, String> {
    let info = gh_api("GET", &format!("repos/{repo}"), None)?;
    let default_branch = info["default_branch"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("main");
    let content_b64 = encode_base64(yaml.as_bytes());

    if !as_pr {
        let mut payload = json!({
            "message": "chore(api-bot): update .github/slice-apis.yml",
            "content": content_b64,
            "branch": default_branch,
        });
        if let Some(sha) = existing_sha {
            payload["sha"] = json!(sha);
        }
        gh_api("PUT", &format!("repos/{repo}/contents/{APIS_PATH}"), Some(&payload))?;
        return Ok(None);
    }

    let head = gh_api(
        "GET",
        &format!("repos/{repo}/git/ref/heads/{default_branch}"),
        None,
    )?;
    let base_sha = head["object"]["sha"]
        .as_str()
        .ok_or_else(|| "Couldn't read default branch SHA.".to_string())?;
    let branch = format!(
        "api-bot/share-registry-{}",
        &blake3::hash(yaml.as_bytes()).to_hex()[..6]
    );
    gh_api(
        "POST",
        &format!("repos/{repo}/git/refs"),
        Some(&json!({
            "ref": format!("refs/heads/{branch}"),
            "sha": base_sha,
        })),
    )?;
    let mut payload = json!({
        "message": "chore(api-bot): share .github/slice-apis.yml",
        "content": content_b64,
        "branch": branch,
    });
    if let Some(sha) = existing_sha {
        payload["sha"] = json!(sha);
    }
    gh_api("PUT", &format!("repos/{repo}/contents/{APIS_PATH}"), Some(&payload))?;

    let pr = gh_api(
        "POST",
        &format!("repos/{repo}/pulls"),
        Some(&json!({
            "title": "Share API Bot registry (.github/slice-apis.yml)",
            "head": branch,
            "base": default_branch,
            "body": "Shares the repository's external API registry for Slice API Bot.",
        })),
    )?;
    let number = pr["number"]
        .as_u64()
        .ok_or_else(|| "GitHub pull request reply had no number.".to_string())?;
    let url = pr["html_url"].as_str().unwrap_or_default().to_string();
    Ok(Some(PendingSharePr {
        number,
        url,
        branch,
        shared_entries: Vec::new(),
    }))
}

/// Formats a ready-to-paste Markdown migration brief for Claude Code / Codex / Cursor.
pub fn format_migration_brief(
    api_name: &str,
    pin: Option<&str>,
    change: &ApiChange,
    impact: &ImpactReport,
) -> String {
    let mut out = format!("# API Migration Brief — {api_name}\n\n");
    out.push_str(&format!("**Summary:** {}\n", change.summary));
    if let Some(p) = pin {
        out.push_str(&format!("**Pinned version:** `{p}`\n"));
    }
    if let Some(s) = &change.sunset_date {
        out.push_str(&format!("**Sunset date:** `{s}`\n"));
    }
    out.push_str("\n## Upstream evidence\n\n");
    match &change.evidence {
        Evidence::SpecDiff { before, after } => {
            out.push_str(&format!("- Before: `{before}`\n- After: `{after}`\n"));
        }
        Evidence::QuotedExcerpt { quote, url, .. } => {
            out.push_str(&format!("> {quote}\n"));
            if let Some(u) = url {
                out.push_str(&format!("\nSource: {u}\n"));
            }
        }
    }
    out.push_str(&format!("\n## Impact on this repository\n\n{}\n", impact.explanation));
    if !impact.call_sites.is_empty() {
        out.push_str("\n## Affected call sites\n\n");
        for site in &impact.call_sites {
            out.push_str(&format!(
                "- `{}:{}` — `{}`\n",
                site.path,
                site.start_line,
                site.excerpt.replace('`', "'")
            ));
        }
    }
    out.push_str(&format!(
        "\n<!-- slice-api:id={} -->\n",
        change.id
    ));
    out
}

/// Assembles the Org-wide blast radius table combining open-repo AI-verified alerts with `slice-api` server-exported
/// org alerts and subscribed repos.
pub fn build_org_blast_radius(
    current_repo: &str,
    current_alerts: &[AlertRecord],
    exported: Option<&ExportedState>,
) -> Vec<OrgRepoImpact> {
    let mut by_key: BTreeMap<(String, String), OrgRepoImpact> = BTreeMap::new();

    if let Some(exp) = exported {
        for (repo, api_ids) in &exp.repo_apis {
            for api_id in api_ids {
                by_key.insert(
                    (api_id.clone(), repo.clone()),
                    OrgRepoImpact {
                        repo: repo.clone(),
                        api_id: api_id.clone(),
                        verdict: ImpactVerdict::NotUsedHere,
                        call_sites: 0,
                        issue_number: None,
                        issue_url: None,
                        is_current_repo: repo.eq_ignore_ascii_case(current_repo),
                    },
                );
            }
        }
        for (repo, alerts) in &exp.alerts {
            for alert in alerts {
                if !matches!(alert.triage, TriageStatus::Open) {
                    continue;
                }
                let key = (alert.change.api_id.clone(), repo.clone());
                let entry = by_key.entry(key).or_insert_with(|| OrgRepoImpact {
                    repo: repo.clone(),
                    api_id: alert.change.api_id.clone(),
                    verdict: alert.impact.verdict,
                    call_sites: alert.impact.call_sites.len(),
                    issue_number: alert.issue_number,
                    issue_url: alert.issue_url.clone(),
                    is_current_repo: repo.eq_ignore_ascii_case(current_repo),
                });
                if verdict_rank(alert.impact.verdict) < verdict_rank(entry.verdict) {
                    entry.verdict = alert.impact.verdict;
                }
                entry.call_sites = entry.call_sites.max(alert.impact.call_sites.len());
                if entry.issue_number.is_none() {
                    entry.issue_number = alert.issue_number;
                    entry.issue_url = alert.issue_url.clone();
                }
            }
        }
    }

    // Current repo's AI-verified verdicts override server heuristics.
    for alert in current_alerts {
        if !matches!(alert.triage, TriageStatus::Open) {
            continue;
        }
        let key = (alert.change.api_id.clone(), current_repo.to_string());
        let entry = by_key.entry(key).or_insert_with(|| OrgRepoImpact {
            repo: current_repo.to_string(),
            api_id: alert.change.api_id.clone(),
            verdict: alert.impact.verdict,
            call_sites: alert.impact.call_sites.len(),
            issue_number: alert.issue_number,
            issue_url: alert.issue_url.clone(),
            is_current_repo: true,
        });
        if verdict_rank(alert.impact.verdict) <= verdict_rank(entry.verdict) {
            entry.verdict = alert.impact.verdict;
        }
        entry.call_sites = entry.call_sites.max(alert.impact.call_sites.len());
        if alert.issue_number.is_some() {
            entry.issue_number = alert.issue_number;
            entry.issue_url = alert.issue_url.clone();
        }
    }

    let mut out: Vec<OrgRepoImpact> = by_key.into_values().collect();
    out.sort_by(|a, b| {
        a.api_id
            .cmp(&b.api_id)
            .then_with(|| verdict_rank(a.verdict).cmp(&verdict_rank(b.verdict)))
            .then_with(|| a.repo.cmp(&b.repo))
    });
    out
}

fn verdict_rank(v: ImpactVerdict) -> u8 {
    match v {
        ImpactVerdict::AffectsBreaking => 0,
        ImpactVerdict::AffectsDeprecation => 1,
        ImpactVerdict::NeedsCheck => 2,
        ImpactVerdict::Relevant => 3,
        ImpactVerdict::NotUsedHere => 4,
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max.saturating_sub(1)).collect::<String>())
    }
}

fn decode_base64_utf8(input: &str) -> Result<String, String> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    for chunk in clean.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        let a = val(chunk[0]).ok_or_else(|| "invalid base64".to_string())?;
        let b = val(chunk[1]).ok_or_else(|| "invalid base64".to_string())?;
        out.push(((a << 2) | (b >> 4)) as u8);
        if chunk.len() > 2 && chunk[2] != b'=' {
            let c = val(chunk[2]).ok_or_else(|| "invalid base64".to_string())?;
            out.push((((b & 0xf) << 4) | (c >> 2)) as u8);
            if chunk.len() > 3 && chunk[3] != b'=' {
                let d = val(chunk[3]).ok_or_else(|| "invalid base64".to_string())?;
                out.push((((c & 0x3) << 6) | d) as u8);
            }
        }
    }
    String::from_utf8(out).map_err(|_| "not UTF-8".into())
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips() {
        let s = "version: 1\napis:\n  - id: stripe\n";
        assert_eq!(decode_base64_utf8(&encode_base64(s.as_bytes())).unwrap(), s);
    }

    #[test]
    fn blast_radius_merges_server_repos_and_current_ai_verdicts() {
        let mut exported = ExportedState::default();
        exported.repo_apis.insert("acme/billing".into(), vec!["stripe".into()]);
        exported.repo_apis.insert("acme/checkout".into(), vec!["stripe".into()]);
        exported.repo_apis.insert("acme/marketing".into(), vec!["stripe".into()]);
        let current = vec![AlertRecord {
            change: ApiChange {
                id: "c1".into(),
                api_id: "stripe".into(),
                source_label: "OpenAPI".into(),
                kind: ChangeKind::Deprecation,
                summary: "POST /v1/tokens deprecated".into(),
                targets: vec!["/v1/tokens".into()],
                sunset_date: Some("2027-01-01".into()),
                evidence: Evidence::SpecDiff {
                    before: "deprecated=false".into(),
                    after: "deprecated=true".into(),
                },
                detection: slice_core::api_bot::Detection::Deterministic,
                detected_at: 100,
            },
            impact: ImpactReport {
                verdict: ImpactVerdict::AffectsDeprecation,
                explanation: "Used in billing".into(),
                call_sites: vec![slice_core::api_bot::CallSite {
                    path: "src/pay.ts".into(),
                    start_line: 10,
                    end_line: 10,
                    excerpt: "fetch('/v1/tokens')".into(),
                }],
                ai_verified: true,
            },
            issue_number: Some(42),
            issue_url: Some("https://github.com/acme/billing/issues/42".into()),
            triage: TriageStatus::Open,
        }];

        let rows = build_org_blast_radius("acme/billing", &current, Some(&exported));
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].repo, "acme/billing");
        assert_eq!(rows[0].verdict, ImpactVerdict::AffectsDeprecation);
        assert_eq!(rows[0].issue_number, Some(42));
        assert_eq!(rows[1].verdict, ImpactVerdict::NotUsedHere);
    }
}
