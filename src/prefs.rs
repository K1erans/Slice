//! App preferences that survive a restart: clone folder, default branch, diff font size,
//! whitespace display, opt-in background fetch, diff layout, sidebar visibility and discard
//! confirmation, in `<config>/settings.json`.
//!
//! Best effort, like [`crate::guide::prefs`]: a missing or unreadable file gives the defaults,
//! so a broken file can never stop Slice starting, and the next save replaces it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::remote::Host;
use crate::state::{DiffMode, Settings, State};
use crate::views::settings::{DIFF_FONT_MAX, DIFF_FONT_MIN};

const FILE: &str = "settings.json";
const MAX_FILE_BYTES: u64 = 64 * 1024;
pub const CLONE_DIR_MAX: usize = 4096;
pub const DEFAULT_BRANCHES: &[&str] = &["main", "master", "trunk", "develop"];
pub const DEFAULT_BRANCH: &str = "main";
pub const DEFAULT_CLONE_DIR: &str = "~/Code";
pub const DEFAULT_DIFF_FONT_SIZE: u32 = 12;
pub const DEFAULT_DIFF_MODE: &str = "unified";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub default_branch: String,
    pub clone_dir: String,
    pub remotes: Vec<String>,
    pub auto_fetch: bool,
    pub confirm_discard: bool,
    pub diff_font_size: u32,
    pub show_whitespace: bool,
    pub diff_mode: String,
    pub sidebar_visible: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            default_branch: DEFAULT_BRANCH.into(),
            clone_dir: DEFAULT_CLONE_DIR.into(),
            remotes: Vec::new(),
            auto_fetch: false,
            confirm_discard: true,
            diff_font_size: DEFAULT_DIFF_FONT_SIZE,
            show_whitespace: false,
            diff_mode: DEFAULT_DIFF_MODE.into(),
            sidebar_visible: true,
        }
    }
}

fn diff_mode_slug(mode: DiffMode) -> &'static str {
    match mode {
        DiffMode::Unified => "unified",
        DiffMode::Split => "split",
    }
}

fn parse_diff_mode(raw: &str) -> DiffMode {
    match raw.trim() {
        "split" => DiffMode::Split,
        _ => DiffMode::Unified,
    }
}

impl Prefs {
    fn from_state(s: &State) -> Self {
        Self {
            default_branch: s.settings.default_branch.clone(),
            clone_dir: s.settings.clone_dir.clone(),
            remotes: s.settings.remotes.iter().map(|h| h.as_str().to_owned()).collect(),
            auto_fetch: s.settings.auto_fetch,
            confirm_discard: s.settings.confirm_discard,
            diff_font_size: s.settings.diff_font_size,
            show_whitespace: s.settings.show_whitespace,
            diff_mode: diff_mode_slug(s.diff_mode).into(),
            sidebar_visible: s.sidebar_visible,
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
        let diff_mode = diff_mode_slug(parse_diff_mode(&self.diff_mode)).into();
        Self {
            default_branch,
            clone_dir,
            remotes: hosts(&self.remotes).iter().map(|h| h.as_str().to_owned()).collect(),
            auto_fetch: self.auto_fetch,
            confirm_discard: self.confirm_discard,
            diff_font_size: self.diff_font_size.clamp(DIFF_FONT_MIN, DIFF_FONT_MAX),
            show_whitespace: self.show_whitespace,
            diff_mode,
            sidebar_visible: self.sidebar_visible,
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

/// Loads the saved preferences and applies them onto `state`.
pub fn apply(state: &mut State) {
    let p = path().map(|p| load_from(&p)).unwrap_or_default();
    apply_state(state, p);
}

pub fn apply_state(state: &mut State, p: Prefs) {
    let p = p.clean();
    apply_prefs(&mut state.settings, &p);
    state.diff_mode = parse_diff_mode(&p.diff_mode);
    state.sidebar_visible = p.sidebar_visible;
}

fn apply_prefs(settings: &mut Settings, p: &Prefs) {
    settings.default_branch = p.default_branch.clone();
    settings.clone_dir = p.clone_dir.clone();
    settings.remotes = hosts(&p.remotes);
    settings.auto_fetch = p.auto_fetch;
    settings.confirm_discard = p.confirm_discard;
    settings.diff_font_size = p.diff_font_size;
    settings.show_whitespace = p.show_whitespace;
}

/// Saves the persisted preferences from `state`. A failure leaves them working until quit.
pub fn save(state: &State) {
    if let Some(p) = path()
        && let Err(e) = save_to(&p, state)
    {
        eprintln!("Could not save Slice settings to {}: {e}", p.display());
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

pub fn save_to(path: &Path, state: &State) -> io::Result<()> {
    let p = Prefs::from_state(state).clean();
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
        let mut st = State::new();
        st.settings.remotes = vec![Host::parse("devbox").unwrap(), Host::parse("me@studio").unwrap()];
        save_to(&path, &st).unwrap();
        assert_eq!(load_from(&path).remotes, ["devbox", "me@studio"]);
        fs::write(&path, r#"{"clone_dir":"/srv","remotes":["-oX=y","devbox","a b","devbox"]}"#).unwrap();
        let prefs = load_from(&path);
        assert_eq!((prefs.clone_dir.as_str(), prefs.remotes), ("/srv", vec!["devbox".to_owned()]));
    }

    #[test]
    fn prefs_round_trip() {
        let (_dir, path) = file();
        let mut s = State::new();
        s.settings.default_branch = "trunk".into();
        s.settings.clone_dir = "/srv/repos".into();
        s.settings.auto_fetch = true;
        s.settings.confirm_discard = false;
        s.settings.diff_font_size = 15;
        s.settings.show_whitespace = true;
        s.diff_mode = DiffMode::Split;
        s.sidebar_visible = false;
        save_to(&path, &s).unwrap();

        let mut loaded = State::new();
        apply_state(&mut loaded, load_from(&path));
        assert_eq!(loaded.settings.default_branch, "trunk");
        assert_eq!(loaded.settings.clone_dir, "/srv/repos");
        assert!(loaded.settings.auto_fetch);
        assert!(!loaded.settings.confirm_discard);
        assert_eq!(loaded.settings.diff_font_size, 15);
        assert!(loaded.settings.show_whitespace);
        assert_eq!(loaded.diff_mode, DiffMode::Split);
        assert!(!loaded.sidebar_visible);
    }

    #[test]
    fn prefs_file_is_private_and_atomic() {
        let (_dir, path) = file();
        let s = State::new();
        save_to(&path, &s).unwrap();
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
        let mut s = State::new();
        s.settings.diff_font_size = 14;
        save_to(&path, &s).unwrap();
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
            "diff_mode": "diagonal",
            "unknown": 42,
        });
        fs::write(&path, json.to_string()).unwrap();
        let p = load_from(&path);
        assert_eq!(p.default_branch, DEFAULT_BRANCH);
        assert_eq!(p.clone_dir, DEFAULT_CLONE_DIR);
        assert_eq!(p.diff_font_size, DIFF_FONT_MAX);
        assert!(p.show_whitespace);
        assert!(!p.auto_fetch, "opt-in default");
        assert!(p.confirm_discard, "safe default");
        assert_eq!(p.diff_mode, DEFAULT_DIFF_MODE);
        assert!(p.sidebar_visible, "visible by default");

        let small = serde_json::json!({
            "default_branch": " develop ",
            "clone_dir": "  ~/src  ",
            "diff_font_size": 2,
            "diff_mode": " split ",
            "sidebar_visible": false,
        });
        fs::write(&path, small.to_string()).unwrap();
        let p = load_from(&path);
        assert_eq!(p.default_branch, "develop");
        assert_eq!(p.clone_dir, "~/src");
        assert_eq!(p.diff_font_size, DIFF_FONT_MIN);
        assert_eq!(p.diff_mode, "split");
        assert!(!p.sidebar_visible);
    }
}
