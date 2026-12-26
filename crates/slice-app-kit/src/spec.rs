//! Static identity and server layout for one self-hosted Slice GitHub App family.

use std::path::Path;

/// Describes one self-hosted Slice GitHub App family (`slice-merge`, `slice-api`, ...).
#[derive(Clone, Copy, Debug)]
pub struct AppSpec {
    /// Logical program name used for User-Agent, error prefixes, and pause/setup text: `"slice-merge"`.
    pub program: &'static str,
    /// Multi-call subcommand under `slice-app`: `"merge"`, `"api"`, ... (empty only for standalone test specs).
    pub subcommand: &'static str,
    /// Lowercase noun for user-facing sentences: `"merge App"`.
    pub label: &'static str,
    /// Installed binary path relative to `$HOME`: `".local/share/slice/app/slice-app"`.
    pub bin: &'static str,
    /// Legacy standalone binary path relative to `$HOME` (migrated on upgrade): `".local/share/slice/merge/slice-merge"`.
    pub legacy_bin: &'static str,
    /// Staging folder relative to `$HOME`: `".local/share/slice/app"`.
    pub staging: &'static str,
    /// Previous build filename beside `bin`: `"slice-app.prev"`.
    pub prev_bin: &'static str,
    /// Folder name under `$XDG_CONFIG_HOME` / `~/.config` and `$XDG_STATE_HOME` / `~/.local/state`.
    pub dir_name: &'static str,
    /// Env var overriding the config path: `"SLICE_MERGE_CONFIG"`.
    pub config_env: &'static str,
    /// Env var overriding GitHub's API URL during `install` / `setup`: `"SLICE_MERGE_API_URL"`.
    pub api_url_env: &'static str,
    /// Env var overriding `systemctl` / `loginctl` / `launchctl` folder in tests: `"SLICE_MERGE_TOOLS"`.
    pub tools_env: &'static str,
    /// Env var overriding upgrade watch seconds in tests: `"SLICE_MERGE_WATCH_SECS"`.
    pub watch_env: &'static str,
    /// systemd unit prefix: `"slice-merge-"` -> `slice-merge-<app>.service`.
    pub unit_prefix: &'static str,
    /// systemd unit description prefix: `"Slice merge App"`.
    pub unit_description: &'static str,
    /// launchd label prefix: `"dev.slice.merge."` -> `dev.slice.merge.<app>`.
    pub launchd_prefix: &'static str,
    /// Default App name when a config was made by hand outside `apps/<app>`: `"slice-merge"`.
    pub default_app: &'static str,
    /// Sentence appended when a setup code from Slice is refused: `"Start Set up merge App again."`.
    pub setup_again: &'static str,
}

impl AppSpec {
    /// Executable filename at the end of [`Self::bin`] (e.g. `"slice-app"`).
    pub fn bin_file_name(&self) -> &str {
        Path::new(self.bin)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(self.program)
    }

    /// Legacy staging directory (`legacy_bin`'s parent), if distinct from [`Self::staging`].
    pub fn legacy_staging(&self) -> Option<&str> {
        let dir = Path::new(self.legacy_bin).parent()?.to_str()?;
        (!dir.is_empty() && dir != self.staging).then_some(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{install, paths, service};
    use slice_core::merge_app::AppName;
    use std::path::{Path, PathBuf};

    const API_SPEC: AppSpec = AppSpec {
        program: "slice-api",
        subcommand: "api",
        label: "API Bot App",
        bin: slice_core::merge_app::BIN,
        legacy_bin: slice_core::merge_app::LEGACY_API_BIN,
        staging: slice_core::merge_app::STAGING,
        prev_bin: slice_core::merge_app::PREV_BIN,
        dir_name: "slice-api",
        config_env: "SLICE_API_CONFIG",
        api_url_env: "SLICE_API_API_URL",
        tools_env: "SLICE_API_TOOLS",
        watch_env: "SLICE_API_WATCH_SECS",
        unit_prefix: "slice-api-",
        unit_description: "Slice API Bot App",
        launchd_prefix: "dev.slice.api.",
        default_app: "slice-api",
        setup_again: "Start Set up API Bot App again.",
    };

    #[test]
    fn a_second_app_spec_never_leaks_slice_merge_names() {
        let app = AppName::parse("slice-api-acme").unwrap();
        let job = service::Job {
            app: app.clone(),
            bin: PathBuf::from("/home/u").join(API_SPEC.bin),
            config: PathBuf::from("/home/u/.config/slice-api/apps/slice-api-acme/config.json"),
            state_dir: PathBuf::from("/home/u/.local/state/slice-api/apps/slice-api-acme"),
        };
        let unit = service::unit(&API_SPEC, &job).unwrap();
        assert!(unit.contains("Description=Slice API Bot App slice-api-acme"));
        assert!(unit.contains("slice/app/slice-app\" api --config"));
        assert!(!unit.contains("slice-merge"), "{unit}");

        let plist = service::plist(&API_SPEC, &job).unwrap();
        assert!(plist.contains("<string>dev.slice.api.slice-api-acme</string>"));
        assert!(plist.contains("<string>api</string>"));
        assert!(!plist.contains("slice-merge"), "{plist}");

        assert_eq!(
            paths::app_of(&API_SPEC, Path::new("/s/slice-api")).as_str(),
            "slice-api"
        );
        assert_eq!(
            install::prev_path(&API_SPEC, Path::new("/a/slice-app")),
            PathBuf::from("/a/slice-app.prev")
        );
        assert_eq!(API_SPEC.bin_file_name(), "slice-app");
        assert_eq!(API_SPEC.legacy_staging(), Some(".local/share/slice/api"));
    }
}
