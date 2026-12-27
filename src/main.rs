//! Slice — a git desktop client. Local Git, demo workspace and opt-in GitHub inbox.
//!
//! Headless checks (debug builds): `target/debug/slice --list-scenes`,
//! `target/debug/slice --snap out.png --scene history --settle`,
//! `target/debug/slice --tree tree.json --scene changes`.

mod accounts;
mod ai;
mod api_app;
mod api_bot;
mod automations;
mod autowiki;
mod app;
mod connectors;
mod crash;
mod github;
mod local;
mod merge_app;
mod merge_queue;
mod icons;
mod guide;
mod history;
mod jev;
mod jobs;
mod mock;
mod mock_context;
mod mock_guide;
mod mock_autowiki;
mod prefs;
mod private_file;
mod profiler;
mod remote;
mod remotes;
mod slots;
mod state;
mod theme;
mod ui;
mod views;
#[cfg(any(target_os = "macos", all(test, unix)))]
mod updates;

use rune::{AppSpec, Chrome};

use state::State;

#[cfg(test)]
mod tests;

/// Base app for explicitly selected scenes and demo interaction tests.
fn spec() -> AppSpec<State> {
    AppSpec::<State> {
        min_size: Some((960.0, 600.0)),
        fonts: theme::FONTS,
        families: theme::FAMILIES,
        poll: Some(state::poll),
        on_key: Some(app::on_key),
        scenes: app::SCENES,
        ..AppSpec::new("Slice", (1440.0, 900.0), State::new, app::view)
    }
}

/// Start real launches in Welcome. Named scenes supply their own initial route.
fn startup_spec() -> AppSpec<State> {
    AppSpec {
        init: || {
            let mut state = State::new();
            let icon = icons::app_icon(state.settings.theme().palette.is_light());
            if let Err(error) = rune::set_app_icon_choice(icon) {
                eprintln!("Could not set the Slice app icon: {error}");
            }
            state.route = state::Route::Welcome;
            state.accounts = accounts::Accounts::restore();
            if state.accounts.step == accounts::Step::Repository {
                state.local.queue_last_repo();
            }
            if std::env::args_os().any(|a| a == "--profiler")
                || std::env::var_os("SLICE_PROFILER").is_some_and(|v| !v.is_empty() && v != "0")
            {
                views::profiler::open(&mut state);
            }
            state
        },
        ..spec()
    }
}

/// macOS: no titlebar band. The content fills the window and the traffic lights sit in the
/// 52pt header row, centred on it. The header in the top-left corner leaves room for them
/// (`ui::leading`), and only header bands marked `.window_drag()` move the window, so the
/// buttons under AppKit's titlebar stay clickable.
const MAC_CHROME: Chrome = Chrome {
    full_size_content: true,
    traffic_lights: Some((16.0, (theme::size::TOOLBAR_H - Chrome::TRAFFIC_LIGHT) / 2.0)),
    drag_regions: true,
};

/// Other platforms keep their native frame and report no traffic lights, also in headless
/// runs. `--chrome` previews the Mac window from any platform.
fn chrome() -> Chrome {
    if cfg!(target_os = "macos") || std::env::args_os().any(|arg| arg == "--chrome") {
        MAC_CHROME
    } else {
        Chrome { full_size_content: false, traffic_lights: None, drag_regions: false }
    }
}

/// The Wayland app ID and X11 WM_CLASS match the launcher in `assets/slice.desktop`.
const APP_ID: &str = "slice";

/// `path` with the standard user and Homebrew folders it lacks added at the end.
fn full_path(
    path: Option<&std::ffi::OsStr>,
    home: Option<&std::path::Path>,
) -> Option<std::ffi::OsString> {
    let mut dirs: Vec<_> = std::env::split_paths(path.unwrap_or_default())
        // An empty entry means the current folder.
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect();
    for dir in slice_core::harness::fallback_bin_dirs(home) {
        if !dirs.contains(&dir) { dirs.push(dir); }
    }
    std::env::join_paths(dirs).ok()
}

fn main() {
    // Finder and non-interactive ssh start Slice with a minimal PATH. Git needs the full one for
    // git-lfs, hooks and signing, and Slice for Homebrew's `gh`.
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    if let Some(path) = full_path(std::env::var_os("PATH").as_deref(), home.as_deref()) {
        // SAFETY: the first thing `main` does, before any other thread exists.
        unsafe { std::env::set_var("PATH", path) };
    }
    crash::install();
    // Slice's server mode: Slice on another computer runs `slice --slice-server-stdio` over
    // ssh to use this one as a repository host. No GUI starts.
    if std::env::args_os().skip(1).eq(["--slice-server-stdio"]) {
        use slice_core::{harness::Tools, protocol::serve_stdio};
        slice_core::wiki::copy::sweep_in_background();
        if let Err(e) = serve_stdio(Tools::system()) {
            eprintln!("slice: {e}");
            std::process::exit(1);
        }
        return;
    }
    #[cfg(any(target_os = "macos", all(test, unix)))]
    if updates::start() { return; }
    rune::set_app_id(APP_ID);
    profiler::init_ui_thread();
    let scene = cfg!(debug_assertions) && std::env::args_os().any(|arg| arg == "--scene");
    if scene {
        profiler::set_recording(false);
    } else {
        slice_core::wiki::copy::sweep_in_background();
    }
    rune::App::new(if scene { spec() } else { startup_spec() })
        .chrome(chrome())
        .on_frame_observation_when(profiler::frame_gate(), profiler::on_observation)
        .on_quit(|s, _| {
            if let Some(path) = std::env::var_os("SLICE_TRACE_OUT")
                && !path.is_empty()
            {
                let json = profiler::export_chrome_trace_json();
                if let Err(e) = std::fs::write(&path, json) {
                    eprintln!("Could not write trace to {}: {e}", std::path::Path::new(&path).display());
                }
            }
            // The guide's memory first: a pull request's lives in its inbox record, which the inbox flush writes.
            views::settings::flush(s);
            views::review::job::remember::flush(s);
            views::pull_requests::flush(s);
            views::autowiki::drafts::flush(s);
            autowiki::first::quit(s);
            autowiki::update::quit(s);
        })
        .run();
}

#[cfg(test)]
mod path_tests {
    use super::full_path;
    use std::{ffi::OsStr, path::Path};

    #[test]
    fn a_finder_launch_gains_homebrew_after_the_folders_it_had() {
        let path = full_path(Some(OsStr::new("/usr/bin:/bin:/usr/sbin:/sbin")), Some(Path::new("/Users/u")));
        assert_eq!(
            path.unwrap(),
            "/usr/bin:/bin:/usr/sbin:/sbin:/Users/u/.local/bin:/opt/homebrew/bin:/usr/local/bin"
        );
    }

    #[test]
    fn a_complete_path_keeps_its_order() {
        let full = "/custom:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin";
        assert_eq!(full_path(Some(OsStr::new(full)), None).unwrap(), full);
    }

    #[test]
    fn a_missing_path_never_means_the_current_folder() {
        assert_eq!(full_path(None, None).unwrap(), "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin");
    }
}
