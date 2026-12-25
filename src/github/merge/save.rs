//! Saving the shared rules file (AM-18), or any repository file by path (the review settings): whether the default
//! branch takes a direct commit, and the save itself, as a commit or as a pull request. Writes are never retried.

use serde_json::{Value, json};

use super::super::{Repo, Result, api, encode, get};
use super::{RULES_PATH, SaveHow, Saved};
use slice_core::rules::SETTINGS_PATH;
use slice_core::wiki::setup::WIKI_SETUP_PATH;

/// Ruleset rules that refuse a plain commit to the branch, or that Slice treats as doing so.
const BLOCKING_RULES: [&str; 5] = [
    "pull_request",
    "update",
    "non_fast_forward",
    "required_status_checks",
    "required_deployments",
];

impl Repo {
    /// Whether branch protection or a ruleset guards the default branch, so a direct commit would be refused.
    pub fn base_protected(&self) -> Result<bool> {
        let base = encode(&self.base);
        let branch = get(&format!("repos/{}/branches/{base}", self.name))?;
        let protected = branch["protected"]
            .as_bool()
            .ok_or("GitHub did not say whether the branch is protected.")?;
        let rules = get(&format!("repos/{}/rules/branches/{base}", self.name))?;
        Ok(protected || ruled(&rules)?)
    }

    /// Writes `yaml` to the file at `path` (from the repository root): [`RULES_PATH`] or the review settings file.
    /// `blob` is the sha of the version it replaces (`None`: creating the file); GitHub refuses the write if the file
    /// changed since. A pull request's branch is named after the file (`slice/merge-rules-<time>`,
    /// `slice/review-settings-<time>`). A write: never retried.
    pub fn save_file(
        &self,
        path: &str,
        yaml: &str,
        blob: Option<&str>,
        how: &SaveHow,
    ) -> Result<Saved> {
        match how {
            SaveHow::Commit { message } => {
                let commit = self.put_file(path, yaml, blob, message, &self.base)?;
                let sha = commit["commit"]["sha"]
                    .as_str()
                    .ok_or("GitHub did not return the commit.")?;
                Ok(Saved::Committed {
                    commit: sha.to_owned(),
                })
            }
            SaveHow::PullRequest { title, body } => {
                let head = get(&format!(
                    "repos/{}/git/ref/heads/{}",
                    self.name,
                    encode(&self.base)
                ))?;
                let sha = head["object"]["sha"]
                    .as_str()
                    .ok_or("GitHub did not return the default branch's head.")?;
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let branch = format!("slice/{}-{secs}", branch_name(path));
                let reference = json!({"ref": format!("refs/heads/{branch}"), "sha": sha});
                api(
                    "POST",
                    &format!("repos/{}/git/refs", self.name),
                    Some(reference),
                    false,
                )?;
                let left = |e: String| {
                    format!("{e} Slice made the branch {branch} on GitHub and left it there.")
                };
                self.put_file(path, yaml, blob, title, &branch)
                    .map_err(left)?;
                let pr = json!({"title": title, "body": body, "head": branch, "base": self.base});
                let opened = api(
                    "POST",
                    &format!("repos/{}/pulls", self.name),
                    Some(pr),
                    false,
                )
                .map_err(left)?;
                let number = opened["number"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| left("GitHub did not return the pull request.".into()))?;
                let url = opened["html_url"].as_str().map_or_else(
                    || format!("https://github.com/{}/pull/{number}", self.name),
                    str::to_owned,
                );
                Ok(Saved::Opened { number, url })
            }
        }
    }

    /// One contents PUT of the file at `path` on `branch`.
    fn put_file(
        &self,
        path: &str,
        yaml: &str,
        blob: Option<&str>,
        message: &str,
        branch: &str,
    ) -> Result<Value> {
        let mut body =
            json!({"message": message, "content": base64(yaml.as_bytes()), "branch": branch});
        if let Some(blob) = blob {
            body["sha"] = json!(blob);
        }
        api(
            "PUT",
            &format!("repos/{}/contents/{path}", self.name),
            Some(body),
            false,
        )
    }
}

/// A save's branch name for the file at `path`.
fn branch_name(path: &str) -> &'static str {
    match path {
        RULES_PATH => "merge-rules",
        SETTINGS_PATH => "review-settings",
        WIKI_SETUP_PATH => "wiki-setup",
        _ => "file",
    }
}

/// Whether the rules GitHub applies to a branch (`GET rules/branches/<branch>`) include one in [`BLOCKING_RULES`].
fn ruled(rules: &Value) -> Result<bool> {
    let rules = rules
        .as_array()
        .ok_or("GitHub did not return the branch's rules.")?;
    Ok(rules.iter().any(|r| {
        r["type"]
            .as_str()
            .is_some_and(|t| BLOCKING_RULES.contains(&t))
    }))
}

/// Standard base64 with padding, as the contents API takes a file.
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc_4648() {
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
            ("rules: []\n", "cnVsZXM6IFtdCg=="),
        ] {
            assert_eq!(base64(plain.as_bytes()), coded, "{plain:?}");
        }
        assert_eq!(base64(&[0xff, 0xfe, 0x00]), "//4A");
        assert_eq!(base64("é".as_bytes()), "w6k=");
    }

    #[test]
    fn only_rules_that_stop_a_commit_count() {
        assert_eq!(ruled(&json!([])), Ok(false));
        assert_eq!(
            ruled(&json!([{"type": "deletion"}, {"type": "required_linear_history"}])),
            Ok(false)
        );
        for t in BLOCKING_RULES {
            assert_eq!(
                ruled(&json!([{"type": "creation"}, {"type": t}])),
                Ok(true),
                "{t}"
            );
        }
        assert_eq!(ruled(&json!([{"type": null}, {}])), Ok(false));
        assert!(ruled(&json!({"message": "Not Found"})).is_err());
    }
}
