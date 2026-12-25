//! Custom review's rules: the reviewer's standing instructions for one repository.
//!
//! Stored at `<config>/rules/<the Location's key>.json`, one list per repository like the jobs store's folders.
//! Without a config folder (always under test) they are kept in memory only. A file that can't be read is renamed
//! to `.bad` and the list starts empty.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::local::Location;

/// The most rules a repository keeps, and the longest rule.
const MAX_RULES: usize = 50;
const RULE_MAX_CHARS: usize = 2_000;

#[derive(Clone, Debug, Default)]
pub struct Rules {
    path: Option<PathBuf>,
    list: Vec<String>,
    /// True when an existing file could neither be read nor moved aside to `.bad`.
    blocked: bool,
}

impl Rules {
    /// The repository's rules, from the config folder when there is one.
    pub fn open(location: &Location) -> Rules {
        match crate::theme::store::config_dir() {
            Some(config) => Rules::at(
                config
                    .join("rules")
                    .join(format!("{}.json", crate::jobs::location_key(location))),
            ),
            None => Rules::default(),
        }
    }

    /// The rules stored in `path`.
    pub fn at(path: PathBuf) -> Rules {
        let (list, blocked) = read(&path);
        Rules {
            path: Some(path),
            list,
            blocked,
        }
    }

    pub fn list(&self) -> &[String] {
        &self.list
    }

    /// Replaces the rules: each trimmed, empty and repeated ones left out. Saved when there is a file.
    pub fn set(&mut self, rules: &[String]) -> io::Result<()> {
        if self.blocked {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Existing custom review rules file could not be read or moved aside.",
            ));
        }
        self.list = clean(rules);
        match &self.path {
            Some(path) => crate::private_file::write(path, &serde_json::to_vec(&self.list)?),
            None => Ok(()),
        }
    }
}

/// Rules as sent: trimmed, capped, without empty or repeated ones.
pub(super) fn clean(rules: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for rule in rules {
        let rule: String = rule.trim().chars().take(RULE_MAX_CHARS).collect();
        let rule = rule.trim_end().to_owned();
        if !rule.is_empty() && !out.contains(&rule) && out.len() < MAX_RULES {
            out.push(rule);
        }
    }
    out
}

/// The rules as one numbered text, for the prompt.
pub(super) fn numbered(rules: &[String]) -> String {
    rules
        .iter()
        .enumerate()
        .map(|(i, r)| format!("Rule {}:\n{r}", i + 1))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// "Rule: <the rule's first line>", a finding's reviewer.
pub(super) fn reviewer(rule: &str) -> String {
    let first = rule
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    let first = super::parse::line(Some(&serde_json::Value::from(first)), 80);
    format!("Rule: {first}")
}

fn read(path: &Path) -> (Vec<String>, bool) {
    let parsed = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Vec<String>>(&bytes).map_err(io::Error::from),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (Vec::new(), false),
        Err(e) => Err(e),
    };
    match parsed {
        Ok(list) => (clean(&list), false),
        Err(_) => {
            let blocked = fs::rename(path, path.with_extension("json.bad")).is_err();
            (Vec::new(), blocked)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn an_unreadable_rules_file_is_moved_aside_not_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("rules.json");
        fs::write(&path, r#"["Keep SQL parameterized"]"#).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        let mut rules = Rules::at(path.clone());
        assert!(rules.list().is_empty());
        let bad = path.with_extension("json.bad");
        assert!(bad.exists(), "unreadable file moved to .bad");
        fs::set_permissions(&bad, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            fs::read_to_string(&bad).unwrap(),
            r#"["Keep SQL parameterized"]"#
        );
        rules.set(&["New rule".into()]).unwrap();
        assert_eq!(Rules::at(path).list(), ["New rule"]);
    }
}
