//! Shared PR navigation. Demo chapters use the full guide reader. A connected
//! PR steps through actual GitHub patches, sharing drafts with Files changed.
use super::{PrTab, file_diff};
use crate::guide::ReviewTarget;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::{icons, ui};
use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Kit};

const PLAY: rune::Icon = rune::Icon {
    name: "slice-start-review",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M6 4.5a1.5 1.5 0 0 1 2.27-1.29l12 7.5a1.5 1.5 0 0 1 0 2.58l-12 7.5A1.5 1.5 0 0 1 6 19.5Z"/>"#,
};

pub(crate) fn focused(s: &State) -> bool {
    s.route == Route::Review
        && s.prs_ui.return_filter.is_some()
        && s.review.as_ref().is_some_and(|r| matches!(r.target, ReviewTarget::PullRequest(_)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Progress {
    Start,
    Resume(usize, usize),
    Changed,
    Complete,
}

fn progress(s: &State, p: &PullRequest) -> Progress {
    let (done, total) = if s.github.live.is_some() {
        let ui = &s.prs_ui;
        if ui.guide_revision.is_some() && ui.guide_revision != ui.revision {
            return Progress::Changed;
        }
        let done = ui.count(p.number);
        if ui.guide_revision.is_none() && done == 0 {
            return Progress::Start;
        }
        (done, p.files.len())
    } else {
        let Some(r) = crate::views::review::pr_guide(s, p.number) else {
            return Progress::Start;
        };
        if r.files.len() != p.files.len()
            || r.files
                .iter()
                .zip(&p.files)
                .any(|(a, b)| a.path != b.path || a.blob != b.blob || a.unified != b.unified)
        {
            return Progress::Changed;
        }
        match r.status {
            crate::guide::ReviewStatus::Error(_) => return Progress::Start,
            crate::guide::ReviewStatus::Ready => {}
            _ => return Progress::Resume(0, 0),
        }
        if r.submitted.is_some() || (r.has_posted() && r.unsent().is_empty()) {
            return Progress::Complete;
        }
        (r.reviewed_count(), r.reviewed.len())
    };
    if total > 0 && done == total {
        Progress::Complete
    } else {
        Progress::Resume(done, total)
    }
}

pub(super) fn primary(s: &State, p: &PullRequest) -> bool {
    super::writable(s, p)
        && matches!(s.prs_ui.tab, PrTab::Conversation | PrTab::Files)
        && s.prs_ui.notes(p.number).is_empty()
        && !p.files.is_empty()
        && progress(s, p) != Progress::Complete
}

pub(super) fn paired(s: &State) -> bool {
    s.settings.review_layout == ReviewLayout::Paired
}

/// A connected PR in the inbox, when the paired layout shows its tabs on the guide page.
pub(crate) fn live_pr(s: &State, n: u32) -> Option<&PullRequest> {
    s.github.live.as_ref().filter(|_| paired(s))?.prs.iter().find(|p| p.number == n)
}

/// The guided review button sits in the tab strip beside Diff (the demo's paired layout). A
/// connected PR keeps it beside the title: its strip carries the Guided review tab instead.
pub(super) fn button_in_tabs(s: &State) -> bool {
    paired(s) && s.github.live.is_none()
}

/// Paired guided review: a ready guide on the guide page draws the full diff beside it, for
/// the demo's PRs and for real local changes, branches and connected PRs.
pub(crate) fn paired_review(s: &State) -> bool {
    focused(s) || crate::views::review::job::ready_shown(s)
}

/// A connected PR has a guide session (written, being written, or its summary card): the tab
/// strip offers it as Guided review.
fn has_guide(s: &State, n: u32) -> bool {
    s.github.live.is_some() && crate::views::review::job::session_for(s, &ReviewTarget::PullRequest(n)).is_some()
}

/// Guided → a PR tab: note where the reader was, leave the guide page, and carry the open
/// line comment to the Files tab.
fn leave_guide(s: &mut State) {
    use crate::views::review::{job, selection};
    let Some(target) = job::shown(s).map(|x| x.target.clone()) else {
        return back(s);
    };
    let draft = job::ready_shown(s).then(|| {
        selection::note_frame(s);
        selection::take_draft(s)
    });
    let behind =
        matches!(target, ReviewTarget::PullRequest(n) if super::pending::guide_behind(s, n));
    job::back(s);
    if let (ReviewTarget::PullRequest(n), Some(Some((d, text)))) = (target, draft) {
        // Its lines are an older patch's: the text comes along, to be put on the new lines.
        s.prs_ui.line_draft = if behind {
            s.github.error =
                Some("This patch changed. Select the lines again to attach your draft.".into());
            None
        } else {
            Some(super::LineDraft {
                number: n,
                file: d.file,
                side: d.side,
                start: d.start,
                end: d.end,
            })
        };
        s.prs_ui.line_text = text;
        // A suggestion left in Files was another draft's.
        s.prs_ui.suggestion = None;
    }
}

/// The Files tab opens: show the selected file of this PR (the chapter's, or the comment's).
fn open_files(s: &mut State, n: u32) {
    let sel = &s.review_ui.selection;
    if sel.target != Some(ReviewTarget::PullRequest(n)) {
        return;
    }
    let Some(file) = sel.file.clone() else { return };
    if let Some(i) = super::progress::pr(s, n).and_then(|p| p.files.iter().position(|f| f.path == file)) {
        s.prs_ui.focus_file = Some(i);
        s.prs_ui.file_search.clear();
        s.prs_ui.hide_viewed = false;
    }
}

/// A PR tab → the guide: note the Files tab's file and open composer, then show the guide page
/// (the same session, never a new run) on the chapter holding that file.
fn open_guide(s: &mut State, n: u32, tx: &mut Tx) {
    use crate::views::review::{job, selection};
    let target = ReviewTarget::PullRequest(n);
    let ui = &s.prs_ui;
    let file = super::progress::pr(s, n)
        .and_then(|p| ui.focus_file.and_then(|i| p.files.get(i)))
        .map(|f| f.path.clone());
    // A guide on an older patch can't hold lines picked on this one: the draft stays in Files.
    let behind = super::pending::guide_behind(s, n);
    let lines = ui
        .line_draft
        .as_ref()
        .filter(|d| d.number == n && !behind)
        .map(|d| selection::Focus::Lines {
            file: d.file.clone(),
            side: d.side,
            start: d.start,
            end: d.end,
        });
    if let Some(file) = file {
        selection::pick_file(s, &target, &file);
    }
    selection::pick_lines(s, &target, lines);
    job::open(s, target, tx);
    if job::ready_shown(s) {
        let held = s.prs_ui.line_draft.is_some();
        selection::open_frame(s);
        if held && s.prs_ui.line_draft.is_none() {
            carry_suggestion(s);
        }
    }
}

/// A draft that moved to the guide takes its suggested edit along, as the suggestion block it
/// is posted as: left in Files, it would go out with the next lines picked there.
fn carry_suggestion(s: &mut State) {
    let Some(edit) = s.prs_ui.suggestion.take() else {
        return;
    };
    let text = &mut s.review_ui.chapters.draft_text;
    let mut body = text.text.trim_end().to_owned();
    if !body.is_empty() {
        body.push_str("\n\n");
    }
    body.push_str(&super::pending::suggestion_block(&edit.text));
    text.replace_text(&body);
}

pub(super) fn button(s: &State, p: &PullRequest, k: &Kit) -> El {
    let n = p.number;
    let state = match progress(s, p) {
        Progress::Start if has_guide(s, n) => Progress::Resume(0, 0),
        state => state,
    };
    let (label, icon) = match state {
        Progress::Start if s.github.live.is_none() && s.settings.review_layout == ReviewLayout::SideBySide => {
            ("Guide + diff".into(), &PLAY)
        }
        Progress::Start if button_in_tabs(s) && s.prs_ui.detail_width < 590.0 => ("Guided review".into(), &PLAY),
        Progress::Start => ("Start guided review".into(), &PLAY),
        Progress::Resume(_, 0) => ("Resume review".into(), &PLAY),
        Progress::Resume(done, total) => (format!("Resume review · {done}/{total}"), &PLAY),
        Progress::Changed => ("Review new changes".into(), &icons::REFRESH_CW),
        Progress::Complete => ("Review complete".into(), &icons::CIRCLE_CHECK),
    };
    let enabled = !p.files.is_empty() && !s.github.busy();
    let button = Button::new(label)
        .icon(icon)
        .disabled(!enabled)
        .help(if p.files.is_empty() {
            "No changed files to review"
        } else {
            "Open guided review (Ctrl+R)"
        })
        .on_press(move |s: &mut State, tx: &mut Tx| open(s, n, tx));
    ui::primary_when_actionable(button, enabled && primary(s, p), k).key("prs/guided-review")
}

pub fn open(s: &mut State, n: u32, tx: &mut Tx) {
    let Some(p) = super::progress::pr(s, n) else { return };
    if p.files.is_empty() || s.github.busy() {
        return;
    }
    // A connected PR's guide is where its review continues: the same session, not the stepper.
    if has_guide(s, n) {
        return open_guide(s, n, tx);
    }
    let changed = progress(s, p) == Progress::Changed;
    if let Some(live) = &s.github.live {
        if live.selected == Some(n) && live.sha.is_some() {
            let start = (changed || s.prs_ui.guide_revision.is_none())
                .then(|| p.files.iter().position(|f| !s.prs_ui.viewed(n, &f.path)).unwrap_or(0));
            let ui = &mut s.prs_ui;
            if ui.tab != PrTab::Guided {
                ui.guide_origin = Some(ui.tab);
            }
            if let Some(i) = start {
                ui.step = i;
                ui.file_search.clear();
                ui.hide_viewed = false;
            }
            ui.guide_revision = live.sha.clone();
            ui.tab = PrTab::Guided;
        }
    } else {
        let patch = changed.then(|| p.files.clone());
        if let Route::PullRequests(filter) = s.route {
            s.prs_ui.return_filter = Some(filter);
        }
        s.prs_ui.reader_navigation = false;
        super::select(s, n);
        crate::views::review::start(s, ReviewTarget::PullRequest(n), tx);
        if let Some(files) = patch
            && let Some(r) = &mut s.review
        {
            r.files = files;
            r.reviewed.clear();
            s.review_ui.shell.active_chapter = 0;
            crate::views::review::regenerate(s, tx);
        }
    }
}

pub fn shortcut(s: &mut State, tx: &mut Tx) {
    let filter = if let Some(live) = &s.github.live {
        live.filter
    } else if let Route::PullRequests(f) = s.route {
        f
    } else {
        return;
    };
    if let Some(p) = super::shown_for(s, filter) {
        open(s, p.number, tx);
    } else if s.github.live.is_none() {
        s.navigate(Route::Review);
    }
}

pub fn back(s: &mut State) {
    if let Some(n) = s.review.as_ref().and_then(crate::views::review::pr_number)
        && s.pull_requests.iter().any(|p| p.number == n)
    {
        s.open_pull_request(n);
        if let Some(f) = s.prs_ui.return_filter.take()
            && super::listed(s, f).iter().any(|p| p.number == n)
        {
            s.navigate(Route::PullRequests(f));
        }
    } else {
        s.navigate(Route::PullRequests(PrFilter::All));
    }
}

pub(crate) fn tabs(s: &State, p: &PullRequest, active: PrTab, compact: bool, tools: bool, k: &Kit) -> El {
    let m = colors();
    let n = p.number;
    let mut tabs = row()
        .key("prs/sections")
        .role("tablist")
        .label("Pull request sections")
        .gap(2.0)
        .center_y()
        .padding(3.0)
        .radius(size::RADIUS_LG)
        .fill(m.raised);
    for (tab, label, key, count) in [
        (PrTab::Conversation, "Conversation", "prs/conversation", p.comments.len()),
        (PrTab::Files, "Diff", "prs/files", p.files.len()),
        (PrTab::Guided, "Guided review", "prs/guide-tab", 0),
        (PrTab::Tools, "Review tools", "prs/tools-tab", 0),
    ] {
        let guide = has_guide(s, n) && paired(s);
        if tab == PrTab::Guided && !(active == tab && paired(s) || guide) {
            continue;
        }
        if tab == PrTab::Tools && !tools {
            continue;
        }
        let selected = tab == active;
        let ink = if selected { m.fg } else { m.fg_muted };
        let caption = match (compact, tab) {
            (true, PrTab::Guided) => "Guide",
            (true, PrTab::Tools) => "Tools",
            _ => label,
        };
        let mut section = row()
            .key(key)
            .role("tab")
            .label(label)
            .help(if tab == PrTab::Files { "View the regular file diff" } else { label })
            .focus_selected(selected)
            .center_y()
            .gap(5.0)
            .px(if compact { 6.0 } else { 9.0 })
            .h(28.0)
            .radius(size::RADIUS_MD)
            .children((tab == PrTab::Tools && !compact).then(|| rune::icon(&icons::SPARKLES, 14.0).color(ink)))
            .child(text(caption).font(ty::LABEL_MEDIUM).color(ink))
            .children(ui::count_chip(if compact { 0 } else { count }));
        if selected {
            section = section.fill(m.muted).border(1.0, m.border_strong);
        }
        let section = ui::pressable(section, k).on_press(move |s: &mut State, tx: &mut Tx| {
            // On the "posted" page the Guided review tab is still the selected one; pressing it goes back to the guide.
            let done = s.review.as_ref().is_some_and(|r| r.submitted.is_some());
            if selected && !(tab == PrTab::Guided && guide && done) {
                return;
            }
            if tab == PrTab::Guided && guide {
                return open_guide(s, n, tx);
            }
            if s.prs_ui.tab == PrTab::Files || tab == PrTab::Files {
                tx.instant();
            }
            if s.route == Route::Review {
                leave_guide(s);
            }
            if tab == PrTab::Tools {
                super::tools::open(s, n);
            } else {
                s.prs_ui.tab = tab;
            }
            if tab == PrTab::Files {
                open_files(s, n);
            }
        });
        tabs = tabs.child(section);
        if tab == PrTab::Files && active != PrTab::Guided && button_in_tabs(s) {
            tabs = tabs.child(button(s, p, k));
        }
    }
    tabs
}

pub(super) fn files(s: &State, p: &PullRequest, k: &Kit) -> El {
    let m = colors();
    let ui = &s.prs_ui;
    let n = p.number;
    let Some(i) = super::file_list::guided_step(ui, p) else {
        let label = if p.files.is_empty() {
            "No changed files to review."
        } else if ui.count(n) == p.files.len() && ui.hide_viewed {
            "All files reviewed."
        } else {
            "No matching files."
        };
        return text(label).font(ty::BODY).color(m.fg_muted).padding(24.0);
    };
    let visible = |j: &usize| super::file_list::matches(ui, n, &p.files[*j]);
    let prev = (0..i).rev().find(visible);
    let next = (i + 1..p.files.len()).find(visible);
    let total = p.files.len();
    let file = &p.files[i];
    let done = ui.viewed(n, &file.path);
    let controls = row()
        .w_full()
        .center_y()
        .gap(6.0)
        .flex_wrap()
        .child(text(format!("File {} of {total}", i + 1)).font(ty::LABEL_SEMIBOLD).color(m.fg))
        .child(spacer())
        .child(
            Button::new(if crate::views::review::job::session_for(s, &ReviewTarget::PullRequest(n)).is_some() {
                "Open guide"
            } else {
                "Generate guide"
            })
            .icon(&icons::SPARKLES)
            .variant(ButtonVariant::Ghost)
            .help("Write a guide to this pull request with your coding tool")
            .on_press(move |s: &mut State, tx: &mut Tx| crate::views::review::job::open(s, ReviewTarget::PullRequest(n), tx))
            .build(k)
            .key("prs/generate-guide"),
        )
        .child(
            Button::new("Previous")
                .variant(ButtonVariant::Ghost)
                .disabled(prev.is_none())
                .on_press(move |s: &mut State| s.prs_ui.step = prev.unwrap_or(i))
                .build(k)
                .key("prs/previous"),
        )
        .child(
            Button::new(if done { "Reviewed" } else { "Mark reviewed" })
                .icon(&icons::CHECK)
                .on_press(move |s: &mut State| super::progress::toggle(s, n, i))
                .build(k)
                .key("prs/mark"),
        )
        .child(
            Button::new("Next")
                .variant(ButtonVariant::Ghost)
                .disabled(next.is_none())
                .on_press(move |s: &mut State| s.prs_ui.step = next.unwrap_or(i))
                .build(k)
                .key("prs/next"),
        );
    let patch = if file.unified.is_empty() {
        text(format!("{} · No patch available from GitHub.", file.path))
            .font(ty::LABEL)
            .color(m.fg_muted)
            .wrap()
    } else {
        file_diff(s, p.number, i, file, k)
    };
    col()
        .key("prs/steps")
        .w_full()
        .gap(12.0)
        .px(size::DETAIL_PX)
        .py(16.0)
        .child(controls)
        .child(patch)
}
