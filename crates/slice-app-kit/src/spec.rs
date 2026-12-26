//! Static identity and server layout for one self-hosted Slice GitHub App family.

/// Describes one self-hosted Slice GitHub App family (`slice-merge`, `slice-api`, ...).
#[derive(Clone, Copy, Debug)]
pub struct AppSpec {
    /// Program / binary name: `"slice-merge"`.
    pub program: &'static str,
    /// Lowercase noun for user-facing sentences: `"merge App"`.
    pub label: &'static str,
    /// Installed binary path relative to `$HOME`: `".local/share/slice/merge/slice-merge"`.
    pub bin: &'static str,
    /// Staging folder relative to `$HOME`: `".local/share/slice/merge"`.
    pub staging: &'static str,
    /// Previous build filename beside `bin`: `"slice-merge.prev"`.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{install, paths, service};
    use slice_core::merge_app::AppName;
    use std::path::{Path, PathBuf};

    const API_SPEC: AppSpec = AppSpec {
        program: "slice-api",
        label: "API Bot App",
        bin: ".local/share/slice/api/slice-api",
        staging: ".local/share/slice/api",
        prev_bin: "slice-api.prev",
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
        assert!(unit.contains("slice/api/slice-api"));
        assert!(!unit.contains("slice-merge"), "{unit}");

        let plist = service::plist(&API_SPEC, &job).unwrap();
        assert!(plist.contains("<string>dev.slice.api.slice-api-acme</string>"));
        assert!(!plist.contains("slice-merge"), "{plist}");

        assert_eq!(
            paths::app_of(&API_SPEC, Path::new("/s/slice-api")).as_str(),
            "slice-api"
        );
        assert_eq!(
            install::prev_path(&API_SPEC, Path::new("/a/slice-api")),
            PathBuf::from("/a/slice-api.prev")
        );
    }
}
