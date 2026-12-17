//! The connected repository's automations (Route::Automations): the rule list, the rule editor with its live
//! preview, and the run log.
//!
//! CHECKPOINT STUB: lane `ui` builds this page.

use rune::{El, col};
use rune_kit::Kit;

use crate::state::State;

pub fn view(_s: &State, _k: &Kit, _layer: &mut Vec<El>) -> El {
    col().key("automations").w_full().h_full().min_h(0.0).min_w(0.0)
}
