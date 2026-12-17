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
        let list = read(&path);
        Rules {
            path: Some(path),
            list,
        }
    }

    pub fn list(&self) -> &[String] {
        &self.list
    }

    /// Replaces the rules: each trimmed, empty and repeated ones left out. Saved when there is a file.
    pub fn set(&mut self, rules: &[String]) -> io::Result<()> {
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

fn read(path: &Path) -> Vec<String> {
    match fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<Vec<String>>(&bytes) {
            Ok(list) => clean(&list),
            Err(_) => {
                let _ = fs::rename(path, path.with_extension("json.bad"));
                Vec::new()
            }
        },
        Err(_) => Vec::new(),
    }
}
