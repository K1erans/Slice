//! Mila — a git desktop client (mila.red). Local Git, demo workspace and opt-in GitHub inbox.
//!
//! Headless checks (debug builds): `target/debug/mila --list-scenes`,
//! `target/debug/mila --snap out.png --scene history --settle`,
//! `target/debug/mila --tree tree.json --scene changes`.

mod app;
mod github;
mod local;
mod icons;
mod guide;
mod mock;
mod mock_context;
mod mock_guide;
mod mock_autowiki;
mod state;
mod theme;
mod ui;
mod views;
#[cfg(any(target_os = "macos", all(test, unix)))]
mod updates;

use rune::AppSpec;

use state::State;

#[cfg(test)]
mod tests;

/// The app definition, shared by `main` and the headless tests.
fn spec() -> AppSpec<State> {
    AppSpec::<State> {
        min_size: Some((960.0, 600.0)),
        fonts: theme::FONTS,
        families: theme::FAMILIES,
        poll: Some(state::poll),
        on_key: Some(app::on_key),
        scenes: app::SCENES,
        ..AppSpec::new("Mila", (1440.0, 900.0), State::new, app::view)
    }
}

/// Reverse-DNS app ID from the mila.red domain. Wayland `app_id` / X11
/// `WM_CLASS`; must match `assets/red.mila.Mila.desktop` so the launcher and
/// compositor tie the window to its entry and icon.
const APP_ID: &str = "red.mila.Mila";

fn main() {
    #[cfg(any(target_os = "macos", all(test, unix)))]
    if updates::start() { return; }
    rune::set_app_id(APP_ID);
    rune::run(spec());
}
