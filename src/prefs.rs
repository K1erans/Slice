//! App preferences that survive a restart: clone folder, default branch, diff font size,
//! whitespace display and opt-in background fetch, in `<config>/settings.json`.
//!
//! Best effort, like [`crate::guide::prefs`]: a missing or unreadable file gives the defaults,
//! so a broken file can never stop Slice starting, and the next save replaces it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::remote::Host;
use crate::state::Settings;
use crate::views::settings::{DIFF_FONT_MAX, DIFF_FONT_MIN};

const FILE: &str = "settings.json";
const MAX_FILE_BYTES: u64 = 64 * 1024;
pub const CLONE_DIR_MAX: usize = 4096;
pub const DEFAULT_BRANCHES: &[&str] = &["main", "master", "trunk", "develop"];
pub const DEFAULT_BRANCH: &str = "main";
pub const DEFAULT_CLONE_DIR: &str = "~/Code";
pub const DEFAULT_DIFF_FONT_SIZE: u32 = 12;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub default_branch: String,
    pub clone_dir: String,
    pub remotes: Vec<String>,
    pub auto_fetch: bool,
    pub diff_font_size: u32,
    pub show_whitespace: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            default_branch: DEFAULT_BRANCH.into(),
            clone_dir: DEFAULT_CLONE_DIR.into(),
            remotes: Vec::new(),
            auto_fetch: false,
            diff_font_size: DEFAULT_DIFF_FONT_SIZE,
            show_whitespace: false,
        }
    }
}

impl Prefs {
    fn from_settings(s: &Settings) -> Self {
        Self {
            default_branch: s.default_branch.clone(),
            clone_dir: s.clone_dir.clone(),
            remotes: s.remotes.iter().map(|h| h.as_str().to_owned()).collect(),
            auto_fetch: s.auto_fetch,
            diff_font_size: s.diff_font_size,
            show_whitespace: s.show_whitespace,
        }
    }

    fn clean(self) -> Self {
        let default_branch = self.default_branch.trim();
        let default_branch = if DEFAULT_BRANCHES.contains(&default_branch) {
            default_branch.to_owned()
        } else {
            DEFAULT_BRANCH.into()
        };
        let clone_dir = self.clone_dir.trim();
        let clone_dir = if clone_dir.is_empty()
            || clone_dir.len() > CLONE_DIR_MAX
            || clone_dir.contains(['\n', '\r', '\0'])
        {
            DEFAULT_CLONE_DIR.into()
        } else {
            clone_dir.to_owned()
        };
        Self {
            default_branch,
            clone_dir,
            remotes: hosts(&self.remotes).iter().map(|h| h.as_str().to_owned()).collect(),
            auto_fetch: self.auto_fetch,
            diff_font_size: self.diff_font_size.clamp(DIFF_FONT_MIN, DIFF_FONT_MAX),
            show_whitespace: self.show_whitespace,
        }
    }
}

/// The saved remotes Slice can use, each once. A bad one is dropped, not the whole file.
fn hosts(saved: &[String]) -> Vec<Host> {
    let mut hosts = Vec::new();
    for host in saved.iter().filter_map(|h| Host::parse(h).ok()) {
        if !hosts.contains(&host) && hosts.len() < crate::remotes::MOST {
            hosts.push(host);
        }
    }
    hosts
}

fn path() -> Option<PathBuf> {
    crate::theme::store::config_dir().map(|d| d.join(FILE))
}

/// Loads the saved preferences and applies them onto `settings`.
pub fn apply(settings: &mut Settings) {
    let p = path().map(|p| load_from(&p)).unwrap_or_default();
    apply_prefs(settings, p);
}

pub fn apply_prefs(settings: &mut Settings, p: Prefs) {
    let p = p.clean();
    settings.default_branch = p.default_branch;
    settings.clone_dir = p.clone_dir;
    settings.remotes = hosts(&p.remotes);
    settings.auto_fetch = p.auto_fetch;
    settings.diff_font_size = p.diff_font_size;
    settings.show_whitespace = p.show_whitespace;
}

/// Saves the persisted preferences from `settings`. A failure leaves them working until quit.
pub fn save(settings: &Settings) {
    if let Some(p) = path() {
        let _ = save_to(&p, settings);
    }
}

pub fn load_from(path: &Path) -> Prefs {
    if fs::metadata(path).is_ok_and(|m| m.len() > MAX_FILE_BYTES) {
        return Prefs::default();
    }
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Prefs>(&b).ok())
        .unwrap_or_default()
        .clean()
}

pub fn save_to(path: &Path, settings: &Settings) -> io::Result<()> {
    let p = Prefs::from_settings(settings).clean();
    crate::private_file::write(path, &serde_json::to_vec_pretty(&p)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("slice").join(FILE);
        (dir, path)
    }

    #[test]
    fn remotes_round_trip_and_a_bad_one_is_dropped_alone() {
        let (_dir, path) = file();
        let mut st = crate::mock::settings();
        st.remotes = vec![Host::parse("devbox").unwrap(), Host::parse("me@studio").unwrap()];
        save_to(&path, &st).unwrap();
        assert_eq!(load_from(&path).remotes, ["devbox", "me@studio"]);
        fs::write(&path, r#"{"clone_dir":"/srv","remotes":["-oX=y","devbox","a b","devbox"]}"#).unwrap();
        let prefs = load_from(&path);
        assert_eq!((prefs.clone_dir.as_str(), prefs.remotes), ("/srv", vec!["devbox".to_owned()]));
    }

    #[test]
    fn prefs_round_trip() {
        let (_dir, path) = file();
        let mut st = crate::mock::settings();
        st.default_branch = "trunk".into();
        st.clone_dir = "/srv/repos".into();
        st.auto_fetch = true;
        st.diff_font_size = 15;
        st.show_whitespace = true;
        save_to(&path, &st).unwrap();

        let mut loaded = crate::mock::settings();
        apply_prefs(&mut loaded, load_from(&path));
        assert_eq!(loaded.default_branch, "trunk");
        assert_eq!(loaded.clone_dir, "/srv/repos");
        assert!(loaded.auto_fetch);
        assert_eq!(loaded.diff_font_size, 15);
        assert!(loaded.show_whitespace);
    }

    #[test]
    fn prefs_file_is_private_and_atomic() {
        let (_dir, path) = file();
        let st = crate::mock::settings();
        save_to(&path, &st).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(
            fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1,
            "no temp file left"
        );
    }

    #[test]
    fn prefs_missing_or_corrupt_file_gives_defaults() {
        let (_dir, path) = file();
        assert_eq!(load_from(&path), Prefs::default());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        for bad in [
            "",
            "{",
            "not json",
            "[1,2]",
            "{\"diff_font_size\": \"big\"}",
            "\u{0}\u{1}",
        ] {
            fs::write(&path, bad).unwrap();
            assert_eq!(load_from(&path), Prefs::default(), "bad: {bad:?}");
        }
        let mut st = crate::mock::settings();
        st.diff_font_size = 14;
        save_to(&path, &st).unwrap();
        assert_eq!(load_from(&path).diff_font_size, 14);
    }

    #[test]
    fn prefs_partial_and_odd_values_are_cleaned() {
        let (_dir, path) = file();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let json = serde_json::json!({
            "default_branch": "  --evil ",
            "clone_dir": "  ~/work\n/bad  ",
            "diff_font_size": 99,
            "show_whitespace": true,
            "unknown": 42,
        });
        fs::write(&path, json.to_string()).unwrap();
        let p = load_from(&path);
        assert_eq!(p.default_branch, DEFAULT_BRANCH);
        assert_eq!(p.clone_dir, DEFAULT_CLONE_DIR);
        assert_eq!(p.diff_font_size, DIFF_FONT_MAX);
        assert!(p.show_whitespace);
        assert!(!p.auto_fetch, "opt-in default");

        let small = serde_json::json!({
            "default_branch": " develop ",
            "clone_dir": "  ~/src  ",
            "diff_font_size": 2,
        });
        fs::write(&path, small.to_string()).unwrap();
        let p = load_from(&path);
        assert_eq!(p.default_branch, "develop");
        assert_eq!(p.clone_dir, "~/src");
        assert_eq!(p.diff_font_size, DIFF_FONT_MIN);
    }
}
