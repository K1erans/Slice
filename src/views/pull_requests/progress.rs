//! Per-PR file progress and unpublished inline notes. Only a connected review
//! writes to disk. A file can move in the list without losing its viewed mark.
use super::{PrTab, PullRequestsUi};
use crate::github::{Inline, Repo};
use crate::state::{FileDiff, PullRequest, State};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize, Default)]
pub(super) struct Record {
    pub viewed: BTreeMap<String, String>,
    pub notes: Vec<Note>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Note {
    pub line: Inline,
    fingerprint: String,
    #[serde(skip)]
    pub outdated: bool,
}

impl Note {
    pub fn new(line: Inline, f: &FileDiff) -> Self {
        Self {
            line,
            fingerprint: fingerprint(f),
            outdated: false,
        }
    }
}

fn fingerprint(f: &FileDiff) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(f.blob.as_deref().unwrap_or("").as_bytes());
    hash.update(&[0]);
    hash.update(f.unified.as_bytes());
    hash.finalize().to_hex().to_string()
}

impl Record {
    fn reconcile(&mut self, files: &[FileDiff]) {
        let hashes: BTreeMap<_, _> = files
            .iter()
            .filter(|f| !f.unified.is_empty() || f.blob.is_some())
            .map(|f| (f.path.as_str(), fingerprint(f)))
            .collect();
        self.viewed.retain(|path, stamp| hashes.get(path.as_str()) == Some(stamp));
        for note in &mut self.notes {
            note.outdated = hashes.get(note.line.path.as_str()) != Some(&note.fingerprint);
        }
    }
}

impl PullRequestsUi {
    pub(super) fn notes(&self, n: u32) -> &[Note] {
        self.records.get(&n).map_or(&[], |r| &r.notes)
    }
    pub(super) fn viewed(&self, n: u32, path: &str) -> bool {
        self.records.get(&n).is_some_and(|r| r.viewed.contains_key(path))
    }
    pub(super) fn count(&self, n: u32) -> usize {
        self.records.get(&n).map_or(0, |r| r.viewed.len())
    }
}

pub(super) fn pr(s: &State, n: u32) -> Option<&PullRequest> {
    s.github
        .live
        .as_ref()
        .map_or(&s.pull_requests, |l| &l.prs)
        .iter()
        .find(|p| p.number == n)
}

pub(super) fn toggle(s: &mut State, n: u32, i: usize) {
    let Some(p) = pr(s, n) else { return };
    let Some(file) = p.files.get(i) else { return };
    let path = file.path.clone();
    let done = s.prs_ui.viewed(n, &path);
    let stamp = fingerprint(file);
    let next = if !done && (s.prs_ui.tab == PrTab::Guided || s.prs_ui.hide_viewed && s.prs_ui.focus_file == Some(i)) {
        (i + 1..p.files.len())
            .chain(0..i)
            .find(|j| !s.prs_ui.viewed(n, &p.files[*j].path) && super::file_list::matches(&s.prs_ui, n, &p.files[*j]))
    } else {
        None
    };
    let ui = &mut s.prs_ui;
    let reviewed = &mut ui.records.entry(n).or_default().viewed;
    if done {
        reviewed.remove(&path);
    } else {
        reviewed.insert(path, stamp);
        if ui.tab == PrTab::Guided {
            ui.step = next.unwrap_or(i);
        } else if ui.hide_viewed && ui.focus_file == Some(i) {
            ui.focus_file = next;
        }
    }
    save(s, n);
}

fn path_for(dir: &Path, repo: &Repo, n: u32) -> PathBuf {
    let key = format!("github.com/{}/{}/{}", repo.login, repo.name, n).to_lowercase();
    dir.join("reviews").join(format!("{}.json", blake3::hash(key.as_bytes())))
}

/// Read the pending list on the inbox worker so unopened PRs can appear after a restart.
pub(super) fn pending_index(repo: &Repo, prs: &[PullRequest]) -> std::collections::BTreeSet<u32> {
    let Some(dir) = crate::theme::store::config_dir() else {
        return Default::default();
    };
    prs.iter()
        .filter(|p| read(&path_for(&dir, repo, p.number)).is_ok_and(|r| !r.notes.is_empty()))
        .map(|p| p.number)
        .collect()
}

fn read(path: &Path) -> io::Result<Record> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Record::default()),
        Err(e) => Err(e),
    }
}

fn write(path: &Path, data: &Record) -> io::Result<()> {
    if data.notes.is_empty() && data.viewed.is_empty() {
        return match fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            r => r,
        };
    }
    fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let result = (|| {
        file.write_all(&serde_json::to_vec(data)?)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub(super) fn restore(ui: &mut PullRequestsUi, repo: &Repo, p: &PullRequest) -> io::Result<()> {
    let n = p.number;
    if let std::collections::btree_map::Entry::Vacant(entry) = ui.records.entry(n)
        && let Some(dir) = crate::theme::store::config_dir()
    {
        entry.insert(read(&path_for(&dir, repo, n))?);
    }
    if let Some(r) = ui.records.get_mut(&n) {
        r.reconcile(&p.files);
    }
    Ok(())
}

pub(super) fn save(s: &mut State, n: u32) {
    let Some(live) = &s.github.live else { return };
    if live.selected != Some(n) {
        return;
    }
    let Some(record) = s.prs_ui.records.get(&n) else { return };
    if let Some(dir) = crate::theme::store::config_dir()
        && let Err(e) = write(&path_for(&dir, &live.repo, n), record)
    {
        s.github.error = Some(format!("Could not save review progress. {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restart_retains_only_unchanged_files_and_keeps_old_notes_for_review() {
        let path = std::env::temp_dir().join(format!("slice-notes-{}.json", std::process::id()));
        let a = FileDiff::new("a.rs", "+a");
        let b = FileDiff::new("b.rs", "+b");
        let note = Note::new(
            Inline {
                path: "a.rs".into(),
                left: false,
                start: 1,
                end: 1,
                body: "old".into(),
            },
            &a,
        );
        let record = Record {
            viewed: [(a.path.clone(), fingerprint(&a)), (b.path.clone(), fingerprint(&b))].into(),
            notes: vec![note],
        };
        write(&path, &record).unwrap();
        let mut loaded = read(&path).unwrap();
        fs::remove_file(path).unwrap();
        loaded.reconcile(&[b, FileDiff::new("a.rs", "+updated")]);
        assert!(loaded.viewed.contains_key("b.rs"));
        assert!(!loaded.viewed.contains_key("a.rs"));
        assert!(loaded.notes[0].outdated);
        assert_eq!(loaded.notes[0].line.body, "old");
    }
}
