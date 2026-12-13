//! Slice — a git desktop client. Local Git, demo workspace and opt-in GitHub inbox.
//!
//! Headless checks (debug builds): `target/debug/slice --list-scenes`,
//! `target/debug/slice --snap out.png --scene history --settle`,
//! `target/debug/slice --tree tree.json --scene changes`.

mod accounts;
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
            state
        },
        ..spec()
    }
}

/// The Wayland app ID and X11 WM_CLASS match the launcher in `assets/slice.desktop`.
const APP_ID: &str = "slice";

fn main() {
    #[cfg(any(target_os = "macos", all(test, unix)))]
    if updates::start() { return; }
    rune::set_app_id(APP_ID);
    let scene = cfg!(debug_assertions) && std::env::args_os().any(|arg| arg == "--scene");
    rune::run(if scene { spec() } else { startup_spec() });
}
