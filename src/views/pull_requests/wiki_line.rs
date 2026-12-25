//! What the wiki made of a merged pull request: one quiet line under its header, which opens that update.

use rune::{El, Tx, row, text};
use rune_kit::Kit;

use crate::autowiki::record::UpdateRecord;
use crate::icons;
use crate::state::{PrState, PullRequest, State};
use crate::theme::{colors, size, ty};
use crate::ui;
use crate::views::autowiki::updates::{open_update, outcome_words};

/// The newest update of the open wiki that covered `p`, and its number.
fn covered<'a>(s: &'a State, p: &PullRequest) -> Option<(u32, &'a UpdateRecord)> {
    let live = s
        .github
        .live
        .as_ref()
        .filter(|_| p.state == PrState::Merged)?;
    // The inbox may show another repository than the one that is open here.
    let here = s
        .local
        .location()
        .is_none_or(|open| *open == live.repo.location);
    let record = s.autowiki.updates_of(p.number).next().filter(|_| here)?;
    let past = s.autowiki.updates.past.iter();
    let (n, _) = past.into_iter().find(|(_, r)| std::ptr::eq(r, record))?;
    Some((*n, record))
}

/// `None` when no update covered it.
pub fn view(s: &State, p: &PullRequest, k: &Kit) -> Option<El> {
    let (n, record) = covered(s, p)?;
    let m = colors();
    let said = outcome_words(record);
    let mut words = said.clone();
    if let Some(first) = words.get_mut(..1) {
        first.make_ascii_lowercase();
    }
    let line = row()
        .key("prs/wiki")
        .role("link")
        .label(format!("Wiki: {words}. Open the update"))
        .h(24.0)
        .px(6.0)
        .ml(-6.0)
        .gap(6.0)
        .items_center()
        .min_w(0.0)
        .radius(size::RADIUS_SM)
        .on_press(move |s: &mut State, tx: &mut Tx| open_update(s, n, tx))
        .child(rune::icon(&icons::BOOK_TEXT, 13.0).color(m.fg_muted))
        .child(
            text(format!("Wiki: {words}"))
                .font(ty::LABEL)
                .color(m.fg_muted)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(rune::icon(&icons::CHEVRON_RIGHT, 12.0).color(m.fg_faint));
    Some(row().w_full().child(ui::pressable(line, k)))
}

/// A merged PR that an update covered.
pub fn scene_wiki_line(s: &mut State) {
    super::open::scene_merged(s);
    let route = s.route.clone();
    crate::views::autowiki::updates::scene_list(s);
    s.route = route;
    for (_, record) in &mut s.autowiki.updates.past {
        for (n, _) in &mut record.prs {
            if *n == crate::mock_autowiki::updates::TIMEOUT.0 {
                *n = 1450;
            }
        }
    }
}
