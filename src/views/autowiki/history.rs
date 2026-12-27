//! A page's History: its revisions newest first (author, age, summary, +/−), and the
//! picked revision's changes against the one before it, drawn by the shared diff view
//! (`views::diff`) when split, and with whole paragraphs ([`change`]) when unified, as the
//! toolbar says. Any older revision can be restored, which saves its text as a new revision.

use std::sync::Arc;

use rune::{El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Kit};
use slice_core::wiki::{Page, Revision, age};

use super::sources::{author_mark, find_github, made_for, made_with};
use super::{back_to_page, change, freshness, restore, updates};
use crate::autowiki::now;
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;
use crate::views::diff;

/// Unchanged lines kept around each change.
const CONTEXT: usize = 3;

// ---------------------------------------------------------------------------
// Line diff

fn lines(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    s.strip_suffix('\n').unwrap_or(s).split('\n').collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Same,
    Del,
    Add,
}

/// The edit script from `a` to `b` (longest common subsequence), as ops with the line
/// each one draws.
pub fn script<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<(Op, &'a str)> {
    let (n, m) = (a.len(), b.len());
    // lcs[i][j]: common lines of a[i..] and b[j..].
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::with_capacity(n + m);
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            out.push((Op::Same, a[i]));
            i += 1;
            j += 1;
        } else if j < m && (i == n || lcs[i][j + 1] >= lcs[i + 1][j]) {
            out.push((Op::Add, b[j]));
            j += 1;
        } else {
            out.push((Op::Del, a[i]));
            i += 1;
        }
    }
    // Within a run of changes, removals read better before additions.
    let mut k = 0;
    while k < out.len() {
        if out[k].0 == Op::Same {
            k += 1;
            continue;
        }
        let end = out[k..].iter().position(|o| o.0 == Op::Same).map_or(out.len(), |p| k + p);
        out[k..end].sort_by_key(|o| o.0 == Op::Add);
        k = end;
    }
    out
}

/// `old` → `new` as hunks only (from the first `@@`), the form `FileDiff` holds.
pub fn unified(old: &str, new: &str) -> String {
    hunks(old, new, CONTEXT)
}

/// The same with `context` unchanged lines around each change.
fn hunks(old: &str, new: &str, context: usize) -> String {
    let (a, b) = (lines(old), lines(new));
    let ops = script(&a, &b);
    let changed: Vec<usize> = ops.iter().enumerate().filter(|(_, o)| o.0 != Op::Same).map(|(i, _)| i).collect();
    let mut out = String::new();
    let mut ci = 0;
    while ci < changed.len() {
        let start = changed[ci].saturating_sub(context);
        // Grow the hunk while the next change is close enough to share context.
        let mut last = changed[ci];
        // As git does: when the unchanged lines between two changes are all context.
        while ci + 1 < changed.len() && changed[ci + 1] - last - 1 <= 2 * context {
            ci += 1;
            last = changed[ci];
        }
        let end = (last + context + 1).min(ops.len());
        let before = |op: Op| ops[..start].iter().filter(|o| o.0 == Op::Same || o.0 == op).count();
        let (old_before, new_before) = (before(Op::Del), before(Op::Add));
        let old_n = ops[start..end].iter().filter(|o| o.0 != Op::Add).count();
        let new_n = ops[start..end].iter().filter(|o| o.0 != Op::Del).count();
        let at = |before: usize, n: usize| if n == 0 { before } else { before + 1 };
        out.push_str(&format!("@@ -{},{old_n} +{},{new_n} @@\n", at(old_before, old_n), at(new_before, new_n)));
        for (op, l) in &ops[start..end] {
            out.push(match op {
                Op::Same => ' ',
                Op::Del => '-',
                Op::Add => '+',
            });
            out.push_str(l);
            out.push('\n');
        }
        ci += 1;
    }
    out
}

/// The file name a page's Markdown would have in a GitHub wiki repository.
fn file_name(title: &str) -> String {
    format!("{}.md", title.trim().replace(' ', "-"))
}

/// Revision `i` of `page` against the one before it (nothing, for the first).
pub fn revision_diff(page: &Page, i: usize) -> FileDiff {
    let r = &page.revisions[i];
    let old = if i == 0 { "" } else { page.revisions[i - 1].body.as_str() };
    page_diff(&r.title, old, &r.body, CONTEXT)
}

/// What turns the text `old` of page `title` into `new`.
pub fn page_diff(title: &str, old: &str, new: &str, context: usize) -> FileDiff {
    let mut f = FileDiff::new(&file_name(title), &hunks(old, new, context));
    // Knowing the whole page lets the unchanged lines around a change expand, and colours a line as what it is: from a
    // few lines alone, the end of a code block reads as the start of one. (Not for a page that was or became empty:
    // there is nothing around.)
    if !old.is_empty() && !new.is_empty() {
        let mut head = new.to_owned();
        if !head.ends_with('\n') {
            head.push('\n');
        }
        f.head = Some(Arc::from(head));
    }
    f
}

// ---------------------------------------------------------------------------
// View

/// Index in `page.revisions` of the picked revision (the newest by default).
pub fn picked(s: &State, page: &Page) -> usize {
    let sel = s.autowiki_ui.revision;
    page.revisions.iter().position(|r| Some(r.id) == sel).unwrap_or(page.revisions.len() - 1)
}

pub fn view(s: &State, page: &Page, k: &Kit) -> El {
    let m = colors();
    let at = picked(s, page);
    let n = page.revisions.len();
    let header = col()
        .key("autowiki/history/header")
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(ui::eyebrow("History"))
                .child(spacer())
                .child(
                    Button::new("Back to page")
                        .variant(ButtonVariant::Ghost)
                        .icon(&icons::FILE_TEXT)
                        .shortcut(crate::app::keys::AUTOWIKI_CANCEL)
                        .on_press(back_to_page)
                        .build(k)
                        .key("autowiki/history/back"),
                ),
        )
        .child(text(page.title().to_owned()).font(ty::H1).color(m.fg).wrap().selectable(true))
        .child(
            text(format!("{n} revision{} · {}", if n == 1 { "" } else { "s" }, file_name(page.title())))
                .font(ty::META)
                .color(m.fg_muted),
        );

    let mut list = ui::pages_listbox("autowiki/revisions", "Revisions")
        .w_full()
        .gap(2.0)
        .padding(4.0)
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .fill(m.pane);
    for i in (0..n).rev() {
        list = list.child(revision_row(page, i, i == at, k));
    }

    let body = col()
        .key(format!("autowiki/history/{}", page.id))
        .w_full()
        .px(size::DETAIL_PX)
        .pt(size::DETAIL_PT)
        .pb(40.0)
        .gap(16.0)
        .child(header)
        .child(list)
        .child(changes(s, page, at, k));
    col()
        .key("autowiki/history")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(body)
}

/// One revision: avatar, summary (or "No summary"), "author · age · Revision n", +/−,
/// "Current" on the newest.
fn revision_row(page: &Page, i: usize, selected: bool, k: &Kit) -> El {
    let m = colors();
    let r = &page.revisions[i];
    let current = i + 1 == page.revisions.len();
    let f = revision_diff(page, i);
    let when = age(r.at, now());
    let summary = if r.summary.is_empty() {
        text("No summary").font(ty::LABEL).color(m.fg_faint).truncate()
    } else {
        text(r.summary.clone()).font(ty::LABEL_MEDIUM).color(m.fg).truncate()
    };
    let mut top = row().w_full().gap(8.0).items_center().child(summary.grow(1.0).shrink().min_w(0.0));
    if current {
        top = top.child(Badge::new("Current").variant(BadgeVariant::Neutral).build(k));
    }
    let meta = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(text(format!("{}{} · {when} · Revision {}", r.author, made_with(r), i + 1)).font(ty::META).color(m.fg_muted).truncate().grow(1.0).shrink().min_w(0.0))
        .children(for_prs(r))
        .child(diff::stats(f.additions(), f.deletions()));
    let id = r.id;
    let e = row()
        .key(format!("autowiki/rev/{id}"))
        .label(format!("Revision {} by {}, {when}", i + 1, r.author))
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(10.0)
        .items_center()
        .child(author_mark(r, 24.0))
        .child(col().grow(1.0).min_w(0.0).gap(2.0).child(top).child(meta))
        .on_press(move |s: &mut State| s.autowiki_ui.revision = Some(id));
    ui::pages_list_option(e, k, selected).press_on_return()
}

/// "#1524", or "3 pull requests": what merged that AutoWiki made the revision for.
fn for_prs(r: &Revision) -> Option<El> {
    let m = colors();
    let words = match made_for(r) {
        [] => return None,
        [one] => text(format!("#{one}")).font(ty::META_MONO),
        many => text(format!("{} pull requests", many.len())).font(ty::META),
    };
    let icon = rune::icon(&icons::GIT_PULL_REQUEST, 11.0).color(m.fg_muted);
    Some(row().gap(4.0).items_center().mr(6.0).child(icon).child(words.color(m.fg_muted).nowrap()))
}

/// The picked revision's changes: a heading with Restore, a rename note, the diff.
fn changes(s: &State, page: &Page, i: usize, k: &Kit) -> El {
    let m = colors();
    let r = &page.revisions[i];
    let current = i + 1 == page.revisions.len();
    let what = if i == 0 { "Created the page".to_owned() } else { format!("Changes in revision {}", i + 1) };
    let mut head = row().w_full().gap(8.0).items_center().flex_wrap().child(text(what).font(ty::ROW_TITLE).color(m.fg).grow(1.0));
    if current {
        head = head.child(text("This is the page as it is now").font(ty::META).color(m.fg_muted));
    } else {
        let (id, rev) = (page.id, r.id);
        head = head.child(
            Button::new("Restore this revision")
                .icon(&icons::ROTATE_CCW)
                .help("Save this revision's text as a new revision")
                .on_press(move |s: &mut State, tx: &mut Tx| restore(s, id, rev, tx))
                .build(k)
                .key("autowiki/restore"),
        );
    }
    let mut c = col().key("autowiki/changes").w_full().gap(12.0).pt(8.0).on_mount(find_github).child(head);
    let prs = made_for(r);
    if !prs.is_empty() {
        let line = row().gap(6.0).items_center().flex_wrap().child(rune::icon(&icons::GIT_PULL_REQUEST, 14.0).color(m.fg_muted));
        let title = match prs {
            [one] => updates::pr_title(s, *one),
            _ => None,
        };
        let title = title.map(|t| text(t.to_owned()).font(ty::LABEL).color(m.fg_muted).truncate().shrink().min_w(0.0));
        c = c.child(line.children(freshness::prs(s, prs, "autowiki/changes", k)).children(title));
    }
    if i > 0 && page.revisions[i - 1].title != r.title {
        c = c.child(
            row()
                .key("autowiki/renamed")
                .gap(6.0)
                .items_center()
                .child(rune::icon(&icons::FILE_PEN, 14.0).color(m.fg_muted))
                .child(text(format!("Renamed from “{}” to “{}”", page.revisions[i - 1].title, r.title)).font(ty::LABEL).color(m.fg_muted).wrap()),
        );
    }
    let f = revision_diff(page, i);
    let key = format!("autowiki/diff/{}/{}", page.id, r.id);
    let drawn = match s.diff_mode {
        // Side by side, each side is too narrow for a paragraph either way.
        DiffMode::Split => diff::file_diff_virtual(s, &key, &f, s.diff_mode, k),
        // Inside the card's own border, which its fill would cover.
        DiffMode::Unified => col().w_full().min_w(0.0).padding(1.0).child(diff::file_header(&key, &f, k)).child(change::view(&format!("{key}/body"), &f).corners([0.0, 0.0, size::RADIUS_LG - 1.0, size::RADIUS_LG - 1.0])),
    };
    c.child(
        col()
            .key("autowiki/diff-card")
            .w_full()
            .min_w(0.0)
            .radius(size::RADIUS_LG)
            .border(1.0, m.border)
            .clip_rounded(size::RADIUS_LG)
            .child(drawn),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::diff::model::{consistent, parsed};

    #[test]
    fn unified_diffs_have_context_and_agree_with_the_page() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n";
        let new = "a\nb\nc\nD\ne\nf\ng\nh\ni\nj\nk\n";
        let u = unified(old, new);
        assert_eq!(u, "@@ -1,10 +1,11 @@\n a\n b\n c\n-d\n+D\n e\n f\n g\n h\n i\n j\n+k\n");
        assert_eq!(unified(old, old), "", "no changes, no hunks");

        // Far-apart changes make two hunks.
        let long: String = (1..=30).map(|n| format!("{n}\n")).collect();
        let edited: String = (1..=30)
            .map(|n| match n {
                3 => "three\n".to_owned(),
                27 => "twenty-seven\n".to_owned(),
                n => format!("{n}\n"),
            })
            .collect();
        let u = unified(&long, &edited);
        assert_eq!(u.matches("@@ -").count(), 2);
    }

    #[test]
    fn every_mock_revision_diff_is_consistent() {
        for page in crate::mock_autowiki::pages(now()) {
            for i in 0..page.revisions.len() {
                let f = revision_diff(&page, i);
                let p = parsed(&f);
                assert!(!p.hunks.is_empty(), "{} revision {i} shows changes", page.title());
                if f.head.is_some() {
                    consistent(&p).unwrap_or_else(|e| panic!("{} revision {i}: {e}", page.title()));
                    assert_eq!(f.base().as_deref(), Some(page.revisions[i - 1].body.as_str()), "the old side rebuilds revision {}", i - 1);
                }
            }
        }
    }
}
