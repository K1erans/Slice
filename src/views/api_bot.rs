//! API Bot (Route::ApiBot): placeholder page. For now it only shows an empty state
//! saying the page is coming; the real content lands here later.

use rune::{El, col};
use rune_kit::Kit;

use crate::icons;
use crate::state::{Route, State};
use crate::ui::{self, EmptyKind};

pub fn view(_s: &State, _k: &Kit, _layer: &mut Vec<El>) -> El {
    col().key("api-bot").w_full().h_full().min_h(0.0).min_w(0.0).child(ui::empty_state(
        "api-bot/empty",
        EmptyKind::Detail,
        &icons::BOT,
        "API Bot is coming",
        "This page is a placeholder for now.",
        None,
    ))
}

/// Headless scene setup: the API Bot page.
pub fn scene(s: &mut State) {
    s.route = Route::ApiBot;
}
