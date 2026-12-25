//! Collect line comments locally, then publish them with one review decision.
use super::{ReviewKind, progress, workspace::Dialog};
use crate::github::Inline;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::{icons, ui};
use rune::{El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Kit, RadioGroup, RadioItem, TextArea};

pub(super) fn queue(s: &mut State, tx: &mut Tx) {
    let Some(d) = s.prs_ui.line_draft.as_ref() else { return };
    let Some(line) = super::read_line(s) else { return };
    let n = d.number;
    let Some(p) = progress::pr(s, n) else { return };
    if !super::can_review(s, p) || s.github.busy() {
        return;
    }
    let Some(f) = p.files.iter().find(|f| f.path == line.path) else {
        return;
    };
    let note = progress::Note::new(line, f);
    super::cancel_line_comment(s);
    append(s, n, note, tx);
}

pub(super) fn append(s: &mut State, n: u32, note: progress::Note, tx: &mut Tx) {
    let notes = &mut s.prs_ui.records.entry(n).or_default().notes;
    notes.push(note);
    if notes.len() == 1 && s.prs_ui.review.text.is_empty() {
        s.prs_ui.review_kind = ReviewKind::Comment;
    }
    progress::save(s, n);
    s.toast("Added to pending review", false, tx);
}

pub(super) fn open(s: &mut State, n: u32) {
    if !s.github.busy() {
        s.github.dialog = Some(Dialog::Review(n));
    }
}

pub(super) fn footer(s: &State, p: &PullRequest, k: &Kit) -> El {
    let n = p.number;
    let m = colors();
    let notes = s.prs_ui.notes(n);
    let count = notes.len();
    let stale = notes.iter().any(|note| note.outdated);
    let label = if stale {
        "Outdated comments".into()
    } else {
        match count {
            0 => "Select lines to comment".to_owned(),
            1 => "1 pending comment".to_owned(),
            _ => format!("{count} pending comments"),
        }
    };
    let button = Button::new(if count > 0 { "Finish review" } else { "Review changes" })
        .icon(&icons::GIT_PULL_REQUEST)
        .on_press(move |s: &mut State| open(s, n));
    row()
        .key("prs/review-footer")
        .w_full()
        .h(58.0)
        .center_y()
        .gap(9.0)
        .px(18.0)
        .fill(m.surface)
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        .child(ui::icon(&icons::MESSAGE_SQUARE, if count > 0 { m.warning } else { m.fg_muted }))
        .child(
            text(label)
                .font(ty::LABEL_MEDIUM)
                .color(if count > 0 { m.fg } else { m.fg_muted })
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(spacer())
        .child(ui::primary_when_actionable(button, !super::guided::primary(s, p), k).key("prs/finish"))
}

fn note_card(note: &progress::Note, action: El) -> El {
    let m = colors();
    let c = &note.line;
    let side = if c.left { "removed" } else { "added" };
    let range = if c.start == c.end {
        c.end.to_string()
    } else {
        format!("{}–{}", c.start, c.end)
    };
    col()
        .w_full()
        .padding(10.0)
        .radius(size::RADIUS_MD)
        .fill(m.muted)
        .gap(4.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(6.0)
                .child(
                    text(format!("{} · {side} {range}", c.path))
                        .font(ty::META_MONO)
                        .color(m.fg_muted)
                        .shrink()
                        .min_w(0.0)
                        .truncate()
                        .help(c.path.clone()),
                )
                .child(spacer())
                .child(action),
        )
        .children(note.outdated.then(|| {
            text("Outdated · Copy this note, remove it and select the new lines.")
                .font(ty::META)
                .color(m.warning)
                .wrap()
        }))
        .children((note.outdated && !note.excerpt.is_empty()).then(|| {
            col()
                .w_full()
                .gap(2.0)
                .child(text("Written on").font(ty::META).color(m.fg_muted))
                .child(text(note.excerpt.clone()).font(ty::MONO).color(m.fg_muted).wrap().selectable(true))
        }))
        .child(body(&c.body))
}

/// A GitHub suggestion replacing the selected lines with `code`; empty deletes them. The
/// fence outruns every backtick run in `code`, so a replacement holding ``` stays inside it.
pub(super) fn suggestion_block(code: &str) -> String {
    let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    if code.is_empty() {
        format!("{fence}suggestion\n{fence}")
    } else {
        format!("{fence}suggestion\n{code}\n{fence}")
    }
}

/// Splits a note's body written by [`suggestion_block`] into its comment and replacement.
fn split_suggestion(body: &str) -> Option<(&str, &str)> {
    let inner = body.trim_end_matches('`');
    let fence = &body[inner.len()..];
    if fence.len() < 3 {
        return None;
    }
    let open = format!("{fence}suggestion\n");
    let at = inner.rfind(&open)?;
    if !body[..at].is_empty() && !body[..at].ends_with('\n') {
        return None;
    }
    let code = &inner[at + open.len()..];
    Some((&body[..at], code.strip_suffix('\n').unwrap_or(code)))
}

/// A note's text, with a suggested edit shown as its replacement or as a deletion.
pub(super) fn body(body: &str) -> El {
    let m = colors();
    let suggestion = split_suggestion(body);
    if let Some((comment, code)) = suggestion {
        col()
            .w_full()
            .gap(6.0)
            .children(
                (!comment.trim().is_empty())
                    .then(|| text(comment.trim().to_owned()).font(ty::LABEL).color(m.fg).wrap().selectable(true)),
            )
            .child(
                text(if code.is_empty() {
                    "Delete selected lines"
                } else {
                    "Suggested replacement"
                })
                .font(ty::META)
                .color(m.fg_muted),
            )
            .children((!code.is_empty()).then(|| text(code.to_owned()).font(ty::MONO).color(m.success).wrap().selectable(true)))
    } else {
        text(body.to_owned()).font(ty::LABEL).color(m.fg).wrap().selectable(true)
    }
}

/// Keep private notes distinct from the public conversation.
pub(super) fn preview(s: &State, p: &PullRequest, k: &Kit) -> El {
    let m = colors();
    let mut list = col().key("prs/unsent").w_full().gap(8.0).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(ui::icon(&icons::MESSAGE_SQUARE, m.warning))
            .child(text("Your unpublished comments").font(ty::LABEL_SEMIBOLD).color(m.fg)),
    );
    for (index, note) in s.prs_ui.notes(p.number).iter().enumerate() {
        let file = p.files.iter().position(|f| f.path == note.line.path);
        let open = Button::new("View file")
            .variant(ButtonVariant::Ghost)
            .disabled(file.is_none())
            .on_press(move |s: &mut State| {
                s.prs_ui.file_search.clear();
                s.prs_ui.hide_viewed = false;
                s.prs_ui.focus_file = file;
                s.prs_ui.step = file.unwrap_or(0);
                s.prs_ui.tab = super::PrTab::Files;
            })
            .build(k)
            .key(format!("prs/view-note/{index}"));
        list = list.child(note_card(note, open));
    }
    list
}

pub(super) fn dialog(s: &State, n: u32, k: &Kit, layer: &mut Vec<El>) {
    let Some(p) = progress::pr(s, n) else { return };
    let m = colors();
    let ui = &s.prs_ui;
    let notes = ui.notes(n);
    let kind = ui.review_kind;
    let repo = s.github.live.as_ref().map_or_else(|| "Demo".to_owned(), |l| l.repo.name.clone());
    let mut dialog = ui::confirm_dialog("prs/pending", format!("Review #{n}"), "Submit review", ui::ConfirmTone::Primary)
        .width(560.0)
        .description(format!("{repo} · {}", p.title))
        .enabled(super::can_submit(s, p));
    if !notes.is_empty() {
        let mut list = col().w_full().max_h(156.0).scroll(ScrollSpec::default()).gap(8.0);
        for (index, note) in notes.iter().enumerate() {
            list = list.child(note_card(
                note,
                Button::new("Remove")
                    .variant(ButtonVariant::Ghost)
                    .disabled(s.github.busy())
                    .on_press(move |s: &mut State| {
                        if let Some(r) = s.prs_ui.records.get_mut(&n)
                            && index < r.notes.len()
                        {
                            r.notes.remove(index);
                            if r.notes.is_empty() && super::current_filter(s) == Some(PrFilter::Pending) {
                                if let Some(live) = &mut s.github.live {
                                    live.filter = PrFilter::All;
                                } else {
                                    s.open_pull_request(n);
                                }
                            }
                            progress::save(s, n);
                        }
                    })
                    .build(k)
                    .key(format!("prs/remove/{index}")),
            ));
        }
        dialog = dialog.child(list);
    }
    let mut verdicts = RadioGroup::new();
    for verdict in ReviewKind::ALL {
        verdicts =
            verdicts.item(RadioItem::new(verdict.label(), verdict == kind).on_select(move |s: &mut State| s.prs_ui.review_kind = verdict));
    }
    dialog = dialog.child(verdicts.build(k)).child(
        TextArea::new(&ui.review)
            .label("Review summary")
            .width(None)
            .rows(2)
            .placeholder(if kind.needs_summary() && notes.is_empty() {
                "Summary required"
            } else {
                "Optional summary"
            })
            .return_inserts_newline(true)
            .on_edit(|s: &mut State| &mut s.prs_ui.review)
            .build(k)
            .key("prs/pending-summary"),
    );
    if let Some(message) = &s.github.error {
        dialog = dialog.child(super::controls::error(message));
    }
    dialog
        .footer_lead(
            text(if notes.len() == 1 {
                "1 inline comment".to_string()
            } else {
                format!("{} inline comments", notes.len())
            })
            .font(ty::META)
            .color(m.fg_muted),
        )
        .on_confirm(move |s: &mut State, tx: &mut Tx| super::submit_review(s, n, tx))
        .build(
            |s: &mut State| {
                s.github.dialog = None;
                s.github.error = None;
            },
            k,
            layer,
        );
}

/// The connected PR `n` with its detail loaded and its pending review in memory: where a
/// guide's comments can go.
pub(crate) fn connected(s: &State, n: u32) -> bool {
    s.github.live.as_ref().is_some_and(|l| l.selected == Some(n) && l.sha.is_some()) && s.prs_ui.records.contains_key(&n)
}

/// The open real guide of PR `n` shows another patch than the connected PR's: its line numbers
/// are an older revision's (it is catching up after a push, or its read failed).
pub(crate) fn guide_behind(s: &State, n: u32) -> bool {
    let Some(r) = s
        .review
        .as_ref()
        .filter(|r| r.real.is_some() && r.target == crate::guide::ReviewTarget::PullRequest(n))
    else {
        return false;
    };
    let Some(p) = progress::pr(s, n).filter(|_| connected(s, n)) else {
        return false;
    };
    r.files.iter().any(|f| {
        p.files
            .iter()
            .any(|now| now.path == f.path && now.unified != f.unified)
    })
}

/// Bring a guide's comments into PR `n`'s pending review: `lines` (guide comment id and its
/// inline note) as notes, `body` (its chapter and summary comments) as a block of the review
/// summary. Applies only what changed since the last call, then saves. A line on a file the
/// PR doesn't have is left out.
pub(crate) fn mirror(s: &mut State, n: u32, lines: Vec<(u64, Inline)>, body: String) {
    if !connected(s, n) {
        return;
    }
    let ui = &mut s.prs_ui;
    let record = ui.records.get_mut(&n).expect("connected");
    let same = record.guide.body == body
        && record.guide.lines.len() == lines.len()
        && record.guide.lines.iter().zip(&lines).all(|(a, b)| a.0 == b.0 && same_line(&a.1, &b.1));
    if same {
        return;
    }
    let Some(p) = progress::pr(s, n) else { return };
    let files = p.files.clone();
    let ui = &mut s.prs_ui;
    let record = ui.records.get_mut(&n).expect("connected");
    let old = std::mem::take(&mut record.guide.lines);
    let mut dirty = false;
    for (id, _) in &old {
        if !lines.iter().any(|(new, _)| new == id) {
            let before = record.notes.len();
            record.notes.retain(|note| note.guide != Some(*id));
            dirty |= record.notes.len() != before;
        }
    }
    let mut mirrored = Vec::with_capacity(lines.len());
    for (id, line) in lines {
        if old.iter().any(|(was, before)| *was == id && same_line(before, &line)) {
            // Keep only entries that still have a note, so an entry saved without one while
            // files were absent is retried once the file returns instead of looking removed.
            if record.notes.iter().any(|note| note.guide == Some(id)) {
                mirrored.push((id, line));
                continue;
            }
        }
        let at = record.notes.iter().position(|note| note.guide == Some(id));
        let Some(f) = files.iter().find(|f| f.path == line.path) else {
            // Keep any existing note and leave a new comment unmirrored while its file is absent,
            // so a temporary blank file list never causes take_reader_changes to delete it.
            if let Some(at) = at {
                mirrored.push((id, record.notes[at].line.clone()));
            }
            continue;
        };
        let mut note = progress::Note::new(line.clone(), f);
        note.guide = Some(id);
        match at {
            Some(at) => record.notes[at] = note,
            None => record.notes.push(note),
        }
        mirrored.push((id, line));
        dirty = true;
    }
    dirty |= mirrored.len() != old.len()
        || mirrored
            .iter()
            .zip(&old)
            .any(|(a, b)| a.0 != b.0 || !same_line(&a.1, &b.1));
    record.guide.lines = mirrored;
    if record.guide.body != body {
        let summary = splice(&ui.review.text, &record.guide.body, &body);
        if summary != ui.review.text {
            ui.review.replace_text(&summary);
        }
        record.guide.body = body;
        dirty = true;
    }
    if dirty {
        progress::save(s, n);
    }
}

/// What the reader did in PR `n`'s pending review since the guide last mirrored into it, for
/// the guide to take in (one comment store): their own notes, adopted (each is tagged with the
/// id it gets from `ids`, so [`mirror`] keeps it in step from now on), mirrored notes they
/// edited, and mirrored notes they removed. The mirror record is updated to match, so the next
/// [`mirror`] changes nothing the reader did. Outdated notes are left where they are: they
/// can't go on their lines.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct ReaderChanges {
    pub adopted: Vec<(u64, Inline)>,
    pub edited: Vec<(u64, Inline)>,
    pub removed: Vec<u64>,
}

///
/// `unsent`: the guide's line comments still to post. A mirrored line that is no longer one
/// of them (posted, or on a file the PR doesn't have) is not the reader's doing.
pub(crate) fn take_reader_changes(
    s: &mut State,
    n: u32,
    unsent: &std::collections::BTreeSet<u64>,
    mut ids: impl FnMut() -> u64,
) -> ReaderChanges {
    let mut out = ReaderChanges::default();
    if !connected(s, n) {
        return out;
    }
    let Some(p) = progress::pr(s, n) else { return out };
    let files: Vec<String> = p.files.iter().map(|f| f.path.clone()).collect();
    let record = s.prs_ui.records.get_mut(&n).expect("connected");
    let mut mirrored = std::mem::take(&mut record.guide.lines);
    mirrored.retain_mut(|(id, line)| match record.notes.iter().find(|note| note.guide == Some(*id)) {
        _ if !unsent.contains(id) || !files.contains(&line.path) => true,
        None => {
            out.removed.push(*id);
            false
        }
        Some(note) if !same_line(&note.line, line) => {
            *line = note.line.clone();
            out.edited.push((*id, note.line.clone()));
            true
        }
        Some(_) => true,
    });
    for note in record.notes.iter_mut().filter(|note| note.guide.is_none() && !note.outdated) {
        let id = ids();
        note.guide = Some(id);
        mirrored.push((id, note.line.clone()));
        out.adopted.push((id, note.line.clone()));
    }
    record.guide.lines = mirrored;
    if out != ReaderChanges::default() {
        progress::save(s, n);
    }
    out
}

fn same_line(a: &Inline, b: &Inline) -> bool {
    (a.body.as_str(), a.path.as_str(), a.left, a.start, a.end) == (b.body.as_str(), b.path.as_str(), b.left, b.start, b.end)
}

/// `summary` with the guide's block `old` replaced by `new`, or `new` added at its end when
/// `old` is no longer there as written. Blocks are set apart by a blank line.
fn splice(summary: &str, old: &str, new: &str) -> String {
    let join = |parts: [&str; 3]| parts.into_iter().map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
    match summary.find(old).filter(|_| !old.is_empty()) {
        Some(at) => join([&summary[..at], new, &summary[at + old.len()..]]),
        None if new.is_empty() => summary.to_owned(),
        None => join([summary, new, ""]),
    }
}

/// Why PR `n`'s pending review can't be submitted as `kind` now, or `None` when it can.
pub(crate) fn blocked(s: &State, n: u32, kind: ReviewKind) -> Option<&'static str> {
    let Some(p) = progress::pr(s, n).filter(|_| connected(s, n)) else {
        return Some("Open this pull request in Pull requests to post");
    };
    if p.mine {
        return Some("GitHub does not let you review your own pull request");
    }
    if !matches!(p.state, PrState::Open | PrState::Draft) {
        return Some("This pull request is closed");
    }
    if s.github.busy() {
        return Some("Waiting for GitHub");
    }
    if s.prs_ui.notes(n).iter().any(|note| note.outdated) {
        return Some("A pending comment is outdated: redo it in Pull requests first");
    }
    if super::summary_missing(s, n, kind) {
        return Some("Add a summary first");
    }
    None
}

/// Submit PR `n`'s pending review as `kind` through the reader's own path. True when it went
/// out to GitHub; [`sending`] says when it is back.
pub(crate) fn submit(s: &mut State, n: u32, kind: ReviewKind, tx: &mut Tx) -> bool {
    if blocked(s, n, kind).is_some() {
        return false;
    }
    s.prs_ui.review_kind = kind;
    super::submit_review(s, n, tx);
    sending(s)
}

/// A write to GitHub is in flight.
pub(crate) fn sending(s: &State) -> bool {
    s.github.progress == Some(super::workspace::SENDING)
}

/// How many inline comments PR `n`'s pending review holds.
pub(crate) fn inline_count(s: &State, n: u32) -> usize {
    s.prs_ui.notes(n).len()
}

/// The connected PR `n`: its repository's name and the PR, for a dialog's description.
pub(crate) fn title(s: &State, n: u32) -> Option<(String, String, bool)> {
    let live = s.github.live.as_ref()?;
    let p = live.prs.iter().find(|p| p.number == n)?;
    Some((live.repo.name.clone(), p.title.clone(), p.mine))
}

/// Connected PR #1482's files with line 30 of `client.ts` picked and a suggested edit open.
pub fn scene_live_suggestion(s: &mut State) {
    super::scene_live_list(s);
    s.prs_ui.tab = super::PrTab::Files;
    s.prs_ui.line_draft = Some(super::LineDraft {
        number: 1482,
        file: crate::mock_guide::CLIENT.into(),
        side: crate::guide::Side::Additions,
        start: 30,
        end: 30,
    });
    s.prs_ui.line_text = rune::TextEdit::new("Two refunds of one payment need their own keys.");
    s.prs_ui.suggestion = Some(rune::TextEdit::new("    const idempotencyKey = `refund:${paymentId}:${refundId}`;"));
}

/// Connected Pending reviews: a queued note on `client.ts` that a new push made outdated,
/// with the lines it was written on.
pub fn scene_live_outdated_note(s: &mut State) {
    super::scene_live_list(s);
    let p = progress::pr(s, 1482).unwrap();
    let file = p.files.iter().find(|f| f.path == crate::mock_guide::CLIENT).unwrap();
    let line = crate::github::Inline {
        body: "Two refunds of one payment share this key.".into(),
        path: file.path.clone(),
        left: false,
        start: 29,
        end: 30,
    };
    let mut note = progress::Note::new(line, file);
    note.outdated = true;
    s.prs_ui.records.entry(1482).or_default().notes.push(note);
    s.github.live.as_mut().unwrap().filter = PrFilter::Pending;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replacement_holding_a_fence_gets_a_longer_one_and_reads_back_whole() {
        assert_eq!(suggestion_block(""), "```suggestion\n```");
        assert_eq!(suggestion_block("let a = `b`;"), "```suggestion\nlet a = `b`;\n```");
        let code = "/// ```\n/// f()\n/// ```";
        let block = suggestion_block(code);
        assert_eq!(block, format!("````suggestion\n{code}\n````"));
        let body = format!("Fix the doc\n\n{block}");
        assert_eq!(split_suggestion(&body), Some(("Fix the doc\n\n", code)));
        assert_eq!(split_suggestion(&suggestion_block("")), Some(("", "")));
        assert_eq!(split_suggestion("Ends with `code`"), None);
        assert_eq!(split_suggestion("Plain ```"), None);
    }

    #[test]
    fn the_guide_block_is_replaced_in_place_and_the_rest_kept() {
        assert_eq!(splice("", "", "A"), "A");
        assert_eq!(splice("Mine.", "", "A"), "Mine.\n\nA");
        assert_eq!(splice("Mine.\n\nA\n\nAfter.", "A", "B"), "Mine.\n\nB\n\nAfter.");
        assert_eq!(splice("Mine.\n\nA\n\nAfter.", "A", ""), "Mine.\n\nAfter.");
        assert_eq!(splice("A", "A", ""), "");
        assert_eq!(splice("Rewritten by hand", "A", ""), "Rewritten by hand", "nothing to take out");
        assert_eq!(splice("Rewritten by hand", "A", "B"), "Rewritten by hand\n\nB", "a changed block is added");
        assert_eq!(splice("  \n", "", "A"), "A", "a blank summary is no summary");
    }

    #[test]
    fn a_guide_comment_written_while_a_file_is_absent_survives_when_the_file_returns() {
        let mut s = State::new();
        super::super::scene_live_list(&mut s);
        let n = 1482;
        s.prs_ui.records.entry(n).or_default();
        assert!(connected(&s, n), "setup: PR detail loaded with a pending record");

        let existing = crate::github::Inline {
            body: "Initial note.".into(),
            path: crate::mock_guide::CLIENT.into(),
            left: false,
            start: 28,
            end: 28,
        };
        mirror(&mut s, n, vec![(1, existing.clone())], String::new());
        assert_eq!(s.prs_ui.notes(n).len(), 1);

        let saved_files = s
            .github
            .live
            .as_mut()
            .unwrap()
            .prs
            .iter_mut()
            .find(|p| p.number == n)
            .map(|p| std::mem::take(&mut p.files))
            .unwrap();
        let edited = crate::github::Inline {
            body: "Edited while files absent.".into(),
            ..existing
        };
        let added = crate::github::Inline {
            body: "Check idempotency key.".into(),
            path: crate::mock_guide::CLIENT.into(),
            left: false,
            start: 29,
            end: 30,
        };
        mirror(
            &mut s,
            n,
            vec![(1, edited.clone()), (2, added.clone())],
            String::new(),
        );
        assert_eq!(s.prs_ui.notes(n).len(), 1, "existing note is kept, not removed");

        s.github
            .live
            .as_mut()
            .unwrap()
            .prs
            .iter_mut()
            .find(|p| p.number == n)
            .unwrap()
            .files = saved_files;

        let unsent = std::collections::BTreeSet::from([1, 2]);
        let changes = take_reader_changes(&mut s, n, &unsent, || 99);
        assert!(changes.removed.is_empty(), "neither comment looks removed");
        assert!(changes.edited.is_empty(), "existing note does not look reader-edited");

        mirror(&mut s, n, vec![(1, edited.clone()), (2, added)], String::new());
        assert_eq!(s.prs_ui.notes(n).len(), 2);
        assert_eq!(s.prs_ui.notes(n)[0].line.body, edited.body);
        assert_eq!(s.prs_ui.notes(n)[1].guide, Some(2));
    }
}
