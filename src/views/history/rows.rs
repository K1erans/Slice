//! One commit in the History list, on one 52pt row: avatar; the summary with its ↑ / PR / tag
//! markers over "author · age — first message line"; then line counts, file count and short
//! SHA in aligned columns. Return or a click opens the commit.

use std::hash::Hash;

use rune::{El, KeyEvent, col, row, text};
use rune_kit::Kit;

use super::{on_row_key, open, row_key};
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;
use crate::views::diff;

/// Fixed height of one History commit row (used by `El::virtual_rows`).
pub const ROW_H: f32 = 52.0;

/// Column widths, so counts and SHAs line up down the list (also while counts load).
const STATS_W: f32 = 112.0;
const FILES_W: f32 = 56.0;
const SHA_W: f32 = 60.0;

/// Everything [`view`] reads, as the version of the `rune::memo` around a row. Anything new
/// it reads must join this, or the list keeps showing the old row.
pub fn version(s: &State, c: &Commit, selected: bool) -> impl Hash {
    let text = (&c.sha, &c.summary, &c.description, &c.author, &c.author_initials, &c.age, &c.tags);
    // `generation` stands for the colours and the kit.
    (text, s.is_unpushed(c), totals(s, c), selected, crate::theme::generation())
}

/// Lines added, lines deleted and files changed, once they load.
pub(super) fn totals(s: &State, c: &Commit) -> Option<(usize, usize, usize)> {
    // Real patches are size-limited previews. Only Git knows their full counts.
    if s.is_local() && c.stats.is_none() {
        return None;
    }
    let files = c.file_stats()?;
    Some((files.iter().map(|f| f.additions).sum(), files.iter().map(|f| f.deletions).sum(), files.len()))
}

pub fn view(s: &State, c: &Commit, selected: bool, k: &Kit) -> El {
    crate::profiler::record_history_row_built();
    let m = colors();
    let mut summary = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text(c.summary.clone()).font(ty::LABEL_MEDIUM).color(m.fg).truncate().shrink().min_w(0.0));
    if s.is_unpushed(c) {
        summary = summary.child(ui::unpushed_marker());
    }
    if let Some(n) = c.pull_request() {
        summary = summary.child(pill(&icons::GIT_PULL_REQUEST, &format!("#{n}")));
    }
    for tag in &c.tags {
        summary = summary.child(pill(&icons::TAG, tag));
    }
    let mut meta = format!("{} · {}", c.author, c.age);
    if let Some(line) = c.description.lines().map(str::trim).find(|l| !l.is_empty()) {
        meta = format!("{meta} — {line}");
    }
    let title = col()
        .grow(1.0)
        .min_w(0.0)
        .child(summary)
        .child(text(meta).font(ty::META).color(m.fg_muted).truncate());

    let (stats, count) = match totals(s, c) {
        Some((adds, dels, n)) => (
            Some(row().gap(6.0).center_y().child(diff::stats(adds, dels)).child(diff::stat_bar(adds, dels))),
            Some(text(if n == 1 { "1 file".to_owned() } else { format!("{n} files") }).font(ty::COUNT).color(m.fg_muted)),
        ),
        None => (None, None),
    };

    let sha = c.sha.clone();
    let key_sha = c.sha.clone();
    let e = row()
        .key(row_key(&c.sha))
        .label(c.summary.clone())
        .w_full()
        .h(ROW_H)
        .px(10.0)
        .gap(12.0)
        .center_y()
        .child(ui::avatar(&c.author_initials, 24.0, true))
        .child(title)
        .child(row().w(STATS_W).justify_end().children(stats))
        .child(row().w(FILES_W).justify_end().children(count))
        .child(row().w(SHA_W).justify_end().child(text(c.short_sha().to_owned()).font(ty::META_MONO).color(m.fg_faint)));
    ui::pages_list_option(e, k, selected)
        .press_on_return()
        .on_key(move |s: &mut State, ev: &KeyEvent, tx: &mut rune::Tx| on_row_key(s, &key_sha, ev, tx))
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            tx.instant();
            open(s, sha.clone());
        })
}

/// A small outlined label with an icon: a PR number or a tag.
fn pill(icon: &'static rune::Icon, label: &str) -> El {
    let m = colors();
    row()
        .h(18.0)
        .px(5.0)
        .gap(4.0)
        .center_y()
        .radius(size::RADIUS_SM)
        .border(1.0, m.border_strong)
        .child(rune::icon(icon, 11.0).color(m.fg_muted))
        .child(text(label.to_owned()).font(ty::META_MONO).color(m.fg_muted))
}
