//! Config root, state folders and App discovery for one [`AppSpec`].

use crate::AppSpec;
use crate::fs::home_or_root;
use slice_core::merge_app::AppName;
use std::path::{Path, PathBuf};

/// `$XDG_CONFIG_HOME/<dir_name>`, else `~/.config/<dir_name>`.
pub fn root(spec: &AppSpec) -> PathBuf {
    match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir).join(spec.dir_name),
        None => home_or_root().join(".config").join(spec.dir_name),
    }
}

/// One App's config folder: `<root>/apps/<app>`.
pub fn app_dir(spec: &AppSpec, app: &AppName) -> PathBuf {
    root(spec).join("apps").join(app.as_str())
}

/// `$XDG_STATE_HOME/<dir_name>`, else `~/.local/state/<dir_name>`.
pub fn default_state_dir(spec: &AppSpec) -> PathBuf {
    match std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir).join(spec.dir_name),
        None => home_or_root().join(".local/state").join(spec.dir_name),
    }
}

/// One App's state folder: `<default_state_dir>/apps/<app>`.
pub fn app_state_dir(spec: &AppSpec, app: &AppName) -> PathBuf {
    default_state_dir(spec).join("apps").join(app.as_str())
}

/// The Apps installed here for `spec`: every `<root>/apps/<name>` with a `config.json`, sorted.
pub fn apps(spec: &AppSpec) -> Vec<AppName> {
    apps_in(&root(spec).join("apps"))
}

/// The folders in `dir` named like an App that hold a `config.json`, sorted.
pub fn apps_in(dir: &Path) -> Vec<AppName> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut apps: Vec<AppName> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let app = AppName::parse(entry.file_name().to_str()?).ok()?;
            entry.path().join("config.json").is_file().then_some(app)
        })
        .collect();
    apps.sort();
    apps
}

/// The config file to read, in order: `explicit` (`--config`); `app`'s, `<root>/apps/<app>/config.json`;
/// `$<spec.config_env>`; the only App's when [`apps`] finds exactly one; else `<root>/config.json`.
pub fn config_path(
    spec: &AppSpec,
    explicit: Option<&Path>,
    app: Option<&AppName>,
) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        return Ok(p.to_path_buf());
    }
    if let Some(app) = app {
        let path = app_dir(spec, app).join("config.json");
        if path.is_file() {
            return Ok(path);
        }
        return Err(match apps(spec).as_slice() {
            [] => format!(
                "There's no {} named {app} on this server, and none is installed.",
                spec.label
            ),
            apps => format!(
                "There's no {} named {app} on this server. Its Apps are: {}.",
                spec.label,
                names(apps)
            ),
        });
    }
    if let Some(p) = std::env::var_os(spec.config_env).filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    match apps(spec).as_slice() {
        [] => Ok(root(spec).join("config.json")),
        [only] => Ok(app_dir(spec, only).join("config.json")),
        apps => Err(format!(
            "This server runs several {}s ({}); pick one with --app <name>.",
            spec.label,
            names(apps)
        )),
    }
}

/// The App `state_dir` belongs to: its folder's name when `install` made it (`.../apps/<app>`), else
/// `spec.default_app` for a config made by hand.
pub fn app_of(spec: &AppSpec, state_dir: &Path) -> AppName {
    state_dir
        .parent()
        .filter(|p| p.file_name().is_some_and(|n| n == "apps"))
        .and_then(|_| AppName::parse(state_dir.file_name()?.to_str()?).ok())
        .unwrap_or_else(|| AppName::parse(spec.default_app).expect("a valid default App name"))
}

fn names(apps: &[AppName]) -> String {
    apps.iter()
        .map(AppName::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_are_the_named_folders_with_a_config_sorted() {
        let dir = tempfile::tempdir().unwrap();
        assert!(apps_in(&dir.path().join("missing")).is_empty());
        for (name, config) in [
            ("zeta", true),
            ("alpha", true),
            ("empty", false),
            ("Bad Name", true),
            ("-x", true),
        ] {
            let app = dir.path().join(name);
            std::fs::create_dir(&app).unwrap();
            if config {
                std::fs::write(app.join("config.json"), "{}").unwrap();
            }
        }
        std::fs::write(dir.path().join("file"), "").unwrap();
        let names: Vec<_> = apps_in(dir.path()).iter().map(|a| a.to_string()).collect();
        assert_eq!(names, ["alpha", "zeta"]);
    }
}
