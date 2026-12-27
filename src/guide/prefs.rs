//! Guided review settings that survive a restart: each harness's model and effort, the standing
//! instructions, test placement, "Read my plan", "Fold generated files", and where the Jev key is
//! kept (never the key itself), in `<config>/guide.json`.
//!
//! Best effort, like the theme files: a missing or unreadable file gives the defaults, so a broken
//! file can never stop Slice starting, and the next save replaces it. The keychain is never read
//! here; whether Jev is connected is what was last saved.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{GuideSettings, HarnessChoice, TestsMode};
use crate::jev::KeyStore;

const FILE: &str = "guide.json";
/// The longest standing instructions Slice sends (`GUIDE_EXTRA_INSTRUCTIONS_MAX_CHARS`).
pub const INSTRUCTIONS_MAX: usize = 12_000;
/// What each CLI accepts for `--effort` / `effort` (RUN research/protocol.md).
pub const CLAUDE_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
pub const CODEX_EFFORTS: &[&str] = &["low", "medium", "high"];

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Prefs {
    claude: HarnessChoice,
    codex: HarnessChoice,
    instructions: String,
    tests: Option<String>,
    read_plan: bool,
    fold_generated: bool,
    /// "keychain" or "file"; absent when Jev isn't connected.
    jev_key: Option<String>,
}

impl Default for Prefs {
    fn default() -> Self {
        let d = GuideSettings::default();
        Self {
            claude: d.claude,
            codex: d.codex,
            instructions: d.instructions,
            tests: Some(tests_slug(d.tests).into()),
            read_plan: d.read_plan,
            fold_generated: d.fold_generated,
            jev_key: None,
        }
    }
}

fn tests_slug(mode: TestsMode) -> &'static str {
    match mode {
        TestsMode::Last => "last",
        TestsMode::Hide => "hide",
        TestsMode::Inline => "inline",
    }
}

fn parse_tests(raw: Option<&str>) -> TestsMode {
    match raw.map(str::trim) {
        Some("hide") => TestsMode::Hide,
        Some("inline") => TestsMode::Inline,
        _ => TestsMode::Last,
    }
}

fn path() -> Option<PathBuf> {
    crate::theme::store::config_dir().map(|d| d.join(FILE))
}

/// The saved settings, or the defaults when there are none or they can't be read.
pub fn load() -> GuideSettings {
    path().map(|p| load_from(&p)).unwrap_or_default()
}

/// Saves the persisted part of `g`. A failure leaves the settings working until Slice quits.
pub fn save(g: &GuideSettings) {
    if let Some(p) = path()
        && let Err(e) = save_to(&p, g)
    {
        eprintln!("Could not save guided review settings to {}: {e}", p.display());
    }
}

pub fn load_from(path: &Path) -> GuideSettings {
    let p: Prefs = fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    GuideSettings {
        claude: clean(p.claude, CLAUDE_EFFORTS),
        codex: clean(p.codex, CODEX_EFFORTS),
        instructions: p.instructions.chars().take(INSTRUCTIONS_MAX).collect(),
        tests: parse_tests(p.tests.as_deref()),
        read_plan: p.read_plan,
        fold_generated: p.fold_generated,
        jev_key: match p.jev_key.as_deref() {
            Some("keychain") => Some(KeyStore::Keychain),
            Some("file") => Some(KeyStore::File),
            _ => None,
        },
        ..GuideSettings::default()
    }
}

pub fn save_to(path: &Path, g: &GuideSettings) -> io::Result<()> {
    let p = Prefs {
        claude: g.claude.clone(),
        codex: g.codex.clone(),
        instructions: g.instructions.clone(),
        tests: Some(tests_slug(g.tests).into()),
        read_plan: g.read_plan,
        fold_generated: g.fold_generated,
        jev_key: g.jev_key.map(|k| match k {
            KeyStore::Keychain => "keychain".into(),
            KeyStore::File => "file".into(),
        }),
    };
    crate::private_file::write(path, &serde_json::to_vec_pretty(&p)?)
}

/// A hand-edited file can't ask a CLI for an effort it rejects: padding is trimmed, an empty
/// model means the tool's default, and an unknown effort is dropped.
fn clean(c: HarnessChoice, efforts: &[&str]) -> HarnessChoice {
    let model = c
        .model
        .map(|m| m.trim().to_owned())
        .filter(|m| !m.is_empty());
    let effort = c
        .effort
        .map(|e| e.trim().to_owned())
        .filter(|e| efforts.contains(&e.as_str()));
    HarnessChoice { model, effort }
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
    fn prefs_round_trip() {
        let (_dir, path) = file();
        let g = GuideSettings {
            claude: HarnessChoice {
                model: Some("opus".into()),
                effort: Some("xhigh".into()),
            },
            codex: HarnessChoice {
                model: Some("gpt-5.5".into()),
                effort: Some("high".into()),
            },
            instructions: "Put migrations first.\n".into(),
            tests: TestsMode::Hide,
            read_plan: true,
            fold_generated: false,
            jev_key: Some(KeyStore::File),
            ..Default::default()
        };
        save_to(&path, &g).unwrap();

        let back = load_from(&path);
        assert_eq!(back.claude, g.claude);
        assert_eq!(back.codex, g.codex);
        assert_eq!(back.instructions, g.instructions);
        assert_eq!(back.tests, TestsMode::Hide);
        assert!(back.read_plan);
        assert!(!back.fold_generated);
        assert_eq!(back.jev_key, Some(KeyStore::File));
        // Demo-only settings aren't kept.
        assert_eq!(back.model, GuideSettings::default().model);

        for mode in [TestsMode::Last, TestsMode::Hide, TestsMode::Inline] {
            let mut m = g.clone();
            m.tests = mode;
            save_to(&path, &m).unwrap();
            assert_eq!(load_from(&path).tests, mode);
        }
    }

    #[test]
    fn prefs_file_is_private_and_holds_no_key() {
        let (_dir, path) = file();
        let g = GuideSettings {
            jev_key: Some(KeyStore::Keychain),
            ..Default::default()
        };
        save_to(&path, &g).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"keychain\""), "{text}");
        assert_eq!(
            fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1,
            "no temp file left"
        );
        assert_eq!(load_from(&path).jev_key, Some(KeyStore::Keychain));
    }

    #[test]
    fn prefs_missing_or_corrupt_file_gives_defaults() {
        let (_dir, path) = file();
        let defaults = |g: GuideSettings| {
            let d = GuideSettings::default();
            assert_eq!(g.claude, d.claude);
            assert_eq!(g.codex, d.codex);
            assert_eq!(g.instructions, d.instructions);
            assert_eq!(g.read_plan, d.read_plan);
            assert_eq!(g.fold_generated, d.fold_generated);
            assert_eq!(g.jev_key, None);
        };
        defaults(load_from(&path));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        for bad in [
            "",
            "{",
            "not json",
            "[1,2]",
            "{\"claude\": 3}",
            "{\"read_plan\": true, \"read_plan\": true}",
            "\u{0}\u{1}",
        ] {
            fs::write(&path, bad).unwrap();
            defaults(load_from(&path));
        }
        // A corrupt file is replaced by the next save.
        let g = GuideSettings {
            read_plan: true,
            ..Default::default()
        };
        save_to(&path, &g).unwrap();
        assert!(load_from(&path).read_plan);
    }

    #[test]
    fn prefs_partial_and_odd_values_are_cleaned() {
        let (_dir, path) = file();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let huge = "x".repeat(INSTRUCTIONS_MAX + 50);
        let json = serde_json::json!({
            "claude": { "model": "  opus  ", "effort": "max" },
            "codex": { "model": "   ", "effort": "xhigh" },
            "instructions": huge,
            "tests": "bogus",
            "jev_key": "somewhere",
            "unknown": true,
        });
        fs::write(&path, json.to_string()).unwrap();
        let g = load_from(&path);
        assert_eq!(
            g.claude,
            HarnessChoice {
                model: Some("opus".into()),
                effort: Some("max".into())
            }
        );
        // Codex takes no xhigh, and a blank model is Codex's own default.
        assert_eq!(g.codex, HarnessChoice::default());
        assert_eq!(g.instructions.chars().count(), INSTRUCTIONS_MAX);
        assert_eq!(g.tests, TestsMode::Last);
        assert_eq!(g.jev_key, None);
        // Missing fields keep their defaults.
        assert!(g.fold_generated);
        assert!(!g.read_plan);
    }
}
