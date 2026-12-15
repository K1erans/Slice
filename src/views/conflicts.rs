//! Merge conflicts (Route::Conflicts, `s.merge`): a banner ("Merging origin/main into
//! kk/…", "n of m files resolved"), conflicted files in the middle list, and each
//! conflict block of the selected file as Ours / Theirs panes, each with its own
//! Use ours / Use theirs button (plus Use both) and a result preview. Footer: Abort
//! merge, Continue merge.
//!
//! Local choices are previews until the user stages the file.
//! [`start`] is the trigger (the toolbar's Pull on a diverged branch calls it).

use rune::{El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, SegmentedControl};

use crate::icons;
use crate::local::{self, Action};
use crate::state::*;
use crate::theme::{colors, size, tint, ty};
use crate::ui;
use crate::views::diff;

/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct ConflictsUi {
    /// Index into `merge.files` of the file shown in the detail pane.
    pub selected: usize,
    /// The "Abort merge?" confirmation is open.
    pub confirm_abort: bool,
}

/// Carry pending previews across staging a different file in this operation.
pub fn retain_choices(old: &MergeInProgress, new: &mut MergeInProgress) {
    if old.from != new.from || old.into != new.into { return; }
    for file in &mut new.files {
        let Some(previous) = old.files.iter().find(|f| f.path == file.path) else { continue };
        if previous.hunks.len() == file.hunks.len() && previous.hunks.iter().zip(&file.hunks)
            .all(|(a, b)| a.line == b.line && a.ours == b.ours && a.theirs == b.theirs) {
            file.hunks.clone_from(&previous.hunks);
        }
    }
}

fn resolved_count(m: &MergeInProgress) -> usize {
    m.files.iter().filter(|f| f.resolved()).count()
}

fn all_resolved(m: &MergeInProgress) -> bool {
    m.files.iter().all(ConflictFile::resolved)
}

/// The merged text of one block for a resolution.
fn result_text(h: &ConflictHunk) -> Option<String> {
    Some(match h.resolution? {
        Resolution::Ours | Resolution::Manual => h.ours.clone(),
        Resolution::Theirs => h.theirs.clone(),
        Resolution::Both if h.ours.is_empty() || h.ours.ends_with('\n') => format!("{}{}", h.ours, h.theirs),
        Resolution::Both => format!("{}\n{}", h.ours, h.theirs),
    })
}

fn resolution_label(r: Option<Resolution>) -> &'static str {
    match r {
        None => "Unresolved",
        // `Manual` is what "Use ours for the rest" leaves: say what it is.
        Some(Resolution::Ours | Resolution::Manual) => "Using ours",
        Some(Resolution::Theirs) => "Using theirs",
        Some(Resolution::Both) => "Using both",
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let Some(merge) = &s.merge else { return empty(s, k) };
    abort_dialog(s, merge, k, layer);
    let m = colors();
    let sel = s.conflicts_ui.selected.min(merge.files.len().saturating_sub(1));
    let list = col()
        .key("conflicts/list-pane")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(list_header(&plural(merge.files.len(), "conflicted file", "conflicted files")))
        .child(file_list(merge, sel, k));
    let detail = match merge.files.get(sel) {
        Some(f) => detail(s, merge, sel, f, k),
        None => col().grow(1.0),
    };
    col()
        .key("conflicts")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(banner(s, merge, k))
        .child(row().key("conflicts/panes").w_full().grow(1.0).min_h(0.0).child(list).child(detail))
        .child(if s.is_local() { local_footer(merge, k) } else { footer(merge, k) })
}

// ---------------------------------------------------------------------------
// Banner and footer

fn banner(s: &State, merge: &MergeInProgress, k: &Kit) -> El {
    let m = colors();
    let (done, total) = (resolved_count(merge), merge.files.len());
    let finished = if s.is_local() { total == 0 } else { done == total };
    // The kit Callout's calm tone surfaces, not an ad-hoc mix: the same weight as the
    // warning on Settings → Git and the review banner.
    let tone = if finished { &k.c.success } else { &k.c.warning };
    row()
        .key("conflicts/banner")
        .w_full()
        .h(size::TOOLBAR_H)
        .px(16.0)
        .gap(12.0)
        .center_y()
        .fill(tone.bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], tone.border)
        .child(ui::icon(&icons::GIT_MERGE, tone.icon))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(if s.is_local() { format!("{} on {}", merge.from, merge.into) } else { format!("Merging {} into {}", merge.from, merge.into) })
                        .key("conflicts/banner/title")
                        .font(ty::LABEL_SEMIBOLD)
                        .color(m.fg)
                        .truncate(),
                )
                .child(
                    text(if s.is_local() && finished {
                        "Review staged changes before continuing."
                    } else if s.is_local() {
                        "Choose a resolution and stage each file."
                    } else if finished {
                        "All conflicts resolved. Continue the merge to commit it."
                    } else {
                        "Choose a side for each conflict, then continue the merge."
                    })
                    .font(ty::META)
                    .color(m.fg_muted)
                    .truncate(),
                ),
        )
        .child(
            text(if s.is_local() { plural(total, "file left", "files left") } else { format!("{done} of {total} files resolved") })
                .key("conflicts/banner/count")
                .font(ty::LABEL_MEDIUM)
                .color(m.fg)
                .nowrap(),
        )
}

fn operation(merge: &MergeInProgress) -> Option<&'static str> {
    if merge.from.starts_with("Merge · ") { Some("merge") }
    else if merge.from.starts_with("Revert · ") { Some("revert") }
    else { None }
}

fn local_footer(merge: &MergeInProgress, k: &Kit) -> El {
    let row = row().key("conflicts/footer").w_full().min_h(56.0).px(16.0).gap(8.0).center_y()
        .fill(colors().pane).border_sides([1.0, 0.0, 0.0, 0.0], colors().border);
    let Some(op) = operation(merge) else {
        return row.child(text("Stage the resolved files, then review Changes or finish the operation in Git.")
            .font(ty::META).color(colors().fg_muted).wrap());
    };
    row.child(Button::new(format!("Abort {op}…")).variant(ButtonVariant::Ghost)
            .on_press(|s: &mut State| s.conflicts_ui.confirm_abort = true).build(k).key("conflicts/abort"))
        .child(spacer())
        .child(Button::new(format!("Continue {op}")).icon(&icons::GIT_MERGE).disabled(!merge.files.is_empty())
            .on_press(continue_merge).build(k).key("conflicts/continue"))
}

fn footer(merge: &MergeInProgress, k: &Kit) -> El {
    let m = colors();
    let ready = all_resolved(merge);
    let open: usize = merge.files.iter().flat_map(|f| &f.hunks).filter(|h| h.resolution.is_none()).count();
    let open_files = merge.files.iter().filter(|f| !f.resolved()).count();
    let hint = if ready {
        format!("Creates the commit “Merge {} into {}”.", merge.from, merge.into)
    } else {
        format!("{} left in {}", plural(open, "conflict", "conflicts"), plural(open_files, "file", "files"))
    };
    let cont = Button::new("Continue merge").icon(&icons::GIT_MERGE).disabled(!ready).on_press(continue_merge);
    // The one primary button only once there is something to continue.
    let cont = if ready {
        cont.variant(ButtonVariant::Contrast).build(&crate::theme::primary_kit(k))
    } else {
        cont.build(k)
    };
    row()
        .key("conflicts/footer")
        .w_full()
        .h(56.0)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .fill(m.pane)
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        .child(
            Button::new("Abort merge…")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| s.conflicts_ui.confirm_abort = true)
                .build(k)
                .key("conflicts/abort"),
        )
        .child(spacer())
        .child(text(hint).key("conflicts/footer/hint").font(ty::META).color(m.fg_muted).truncate().shrink().min_w(0.0))
        .child(cont.key("conflicts/continue"))
}

// ---------------------------------------------------------------------------
// Middle list

fn list_header(label: &str) -> El {
    row()
        .key("conflicts/header")
        .w_full()
        .h(size::PANE_HEADER_H)
        .px(16.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], colors().border)
        .child(text(label.to_owned()).font(ty::LABEL_MEDIUM).color(colors().fg))
}

fn file_list(merge: &MergeInProgress, sel: usize, k: &Kit) -> El {
    let rows: Vec<El> = merge.files.iter().enumerate().map(|(i, f)| file_row(i, f, i == sel, k)).collect();
    ui::pages_listbox("conflicts/files", "Conflicted files")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(8.0)
        .gap(2.0)
        .scroll(ScrollSpec::default())
        .children(rows)
}

fn file_row(i: usize, f: &ConflictFile, selected: bool, k: &Kit) -> El {
    let m = colors();
    let done = f.hunks.iter().filter(|h| h.resolution.is_some()).count();
    let mark = if !f.hunks.is_empty() && f.resolved() {
        ui::icon(&icons::CIRCLE_CHECK, m.success)
    } else {
        ui::icon(&icons::CIRCLE_ALERT, m.warning)
    };
    let n = f.hunks.len();
    let row_el = col()
        .key(format!("conflicts/file/{i}"))
        .label(f.path.clone())
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(2.0)
        .on_press(move |s: &mut State| s.conflicts_ui.selected = i)
        .child(row().w_full().gap(8.0).center_y().child(mark).child(diff::path_label(&f.path).grow(1.0).shrink().min_w(0.0)))
        .child(
            text(if n == 0 { "External resolution needed".into() } else { format!("{done} of {n} resolved") })
                .font(ty::META)
                .color(if f.resolved() { m.success } else { m.fg_muted })
                .pl(24.0),
        );
    ui::pages_list_option(row_el, k, selected)
}

// ---------------------------------------------------------------------------
// Detail

fn detail(s: &State, merge: &MergeInProgress, fi: usize, f: &ConflictFile, k: &Kit) -> El {
    let m = colors();
    let mut body = col()
        .key(format!("conflicts/detail/{fi}"))
        .w_full()
        .px(size::DETAIL_PX)
        .pt(size::DETAIL_PT)
        .pb(40.0)
        .gap(16.0)
        .child(file_header(s, merge, fi, f, k));
    for (hi, h) in f.hunks.iter().enumerate() {
        body = body.child(hunk_card(s, merge, fi, hi, f.hunks.len(), h, k));
    }
    col()
        .key("conflicts/detail")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(m.bg)
        .child(col().key("conflicts/detail-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(body))
}

/// Path and meta on the first row; the layout toggle and the file action on the second,
/// so the path keeps its width at the minimum window.
fn file_header(s: &State, merge: &MergeInProgress, fi: usize, f: &ConflictFile, k: &Kit) -> El {
    let m = colors();
    let layout = SegmentedControl::new(&["Split", "Stacked"], Some(if s.diff_mode == DiffMode::Split { 0 } else { 1 }))
        .label("Conflict layout")
        .icons(&[Some(&icons::COLUMNS_2), Some(&icons::ROWS_2)])
        .fit()
        .on_pick(|s: &mut State, i: usize, _tx: &mut Tx| {
            s.diff_mode = if i == 0 { DiffMode::Split } else { DiffMode::Unified };
        })
        .build(k)
        .key("conflicts/layout");
    if s.is_local() && f.hunks.is_empty() {
        return col().w_full().gap(12.0)
            .child(text(f.path.clone()).font(ty::ROW_TITLE).color(m.fg).wrap())
            .child(text("Resolve this file outside Slice and refresh. Mark it resolved to stage its current contents or deletion.")
                .font(ty::BODY).color(m.fg_muted).wrap())
            .child(Button::new("Mark resolved…").on_press(move |s: &mut State, tx: &mut Tx| stage_file(s, fi, tx))
                .build(k).key("conflicts/mark-resolved"));
    }
    let open = f.hunks.iter().filter(|h| h.resolution.is_none()).count();
    let action = if open == 0 {
        Button::new("Reset")
            .variant(ButtonVariant::Outline)
            .icon(&icons::ROTATE_CCW)
            .on_press(move |s: &mut State| reset_file(s, fi))
            .build(k)
            .key("conflicts/reset")
    } else {
        // Says exactly what it does: our side for every block still open.
        Button::new(if open == 1 { "Use ours for the last one".to_owned() } else { format!("Use ours for the {open} left") })
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut State, tx: &mut Tx| mark_resolved(s, fi, tx))
            .build(k)
            .key("conflicts/mark-resolved")
    };
    let n = f.hunks.len();
    let stage = (s.is_local() && open == 0).then(|| {
        Button::new("Stage resolution").on_press(move |s: &mut State, tx: &mut Tx| stage_file(s, fi, tx))
            .build(k).key("conflicts/stage")
    });
    col()
        .w_full()
        .gap(12.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .child(text(f.path.clone()).font(ty::ROW_TITLE).color(m.fg).truncate())
                .child(
                    text(format!("{} · Ours is {}, theirs is {}", plural(n, "conflict", "conflicts"), merge.into, merge.from))
                        .font(ty::META)
                        .color(m.fg_muted)
                        .wrap()
                        .w_full(),
                ),
        )
        .child(row().w_full().gap(8.0).center_y().flex_wrap().child(layout).child(spacer()).child(action).children(stage))
}

#[allow(clippy::too_many_arguments)]
fn hunk_card(s: &State, merge: &MergeInProgress, fi: usize, hi: usize, n: usize, h: &ConflictHunk, k: &Kit) -> El {
    let m = colors();
    let key = format!("conflicts/hunk/{fi}/{hi}");
    let chosen = h.resolution;
    let state_color = if chosen.is_some() { m.success } else { m.fg_muted };
    let head = row()
        .w_full()
        .h(size::PANE_HEADER_H)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .fill(m.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(text(format!("Conflict {} of {n}", hi + 1)).font(ty::LABEL_MEDIUM).color(m.fg))
        .child(text(format!("line {}", h.line)).font(ty::META).color(m.fg_muted))
        .child(spacer())
        .child(
            row()
                .key(format!("{key}/state"))
                .gap(4.0)
                .center_y()
                .child(ui::icon(if chosen.is_some() { &icons::CIRCLE_CHECK } else { &icons::CIRCLE_ALERT }, if chosen.is_some() { m.success } else { m.warning }))
                .child(text(resolution_label(chosen)).font(ty::LABEL).color(state_color)),
        );

    // The choices are the point of the page: Regular buttons on each side's own header.
    let choice = |label: &'static str, r: Resolution, suffix: &str| {
        let on = chosen == Some(r);
        let b = Button::new(label).pressed(on).variant(if on { ButtonVariant::Outline } else { ButtonVariant::Neutral });
        let b = if on { b.icon(&icons::CHECK) } else { b };
        b.on_press(move |s: &mut State| resolve(s, fi, hi, r)).build(k).key(format!("{key}/{suffix}"))
    };
    let ours_on = matches!(chosen, Some(Resolution::Ours | Resolution::Both | Resolution::Manual));
    let theirs_on = matches!(chosen, Some(Resolution::Theirs | Resolution::Both));
    let ours = side(
        &format!("{key}/ours"),
        &format!("Ours ({})", merge.into),
        &h.ours,
        ours_on,
        chosen.is_some(),
        choice("Use ours", Resolution::Ours, "use-ours"),
    );
    let theirs = side(
        &format!("{key}/theirs"),
        &format!("Theirs ({})", merge.from),
        &h.theirs,
        theirs_on,
        chosen.is_some(),
        choice("Use theirs", Resolution::Theirs, "use-theirs"),
    );
    let panes = if s.diff_mode == DiffMode::Split {
        row().w_full().gap(12.0).items_start().child(ours.grow(1.0).w(0.0).min_w(0.0)).child(theirs.grow(1.0).w(0.0).min_w(0.0))
    } else {
        col().w_full().gap(12.0).child(ours.w_full()).child(theirs.w_full())
    };
    let both = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(choice("Use both", Resolution::Both, "use-both"))
        .child(text("Ours first, then theirs.").font(ty::META).color(m.fg_muted).truncate().shrink().min_w(0.0));

    col()
        .key(key.clone())
        .w_full()
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .fill(m.bg)
        .clip_rounded(size::RADIUS_LG)
        .child(head)
        .child(col().w_full().padding(16.0).gap(12.0).child(panes).child(both).child(preview(&key, merge, h)))
}

/// Code lines in mono that wrap (with the indentation kept) instead of being cut off.
fn code_lines(key: &str, body: &str, color: impl Fn(&str) -> rune::Color) -> El {
    let mut lines = col().w_full().py(4.0);
    for (i, l) in body.lines().enumerate() {
        let l = l.replace('\t', "    ");
        // The indent is its own unwrapped run, so a continuation hangs under the code.
        let rest = l.trim_start();
        let indent = &l[..l.len() - rest.len()];
        let c = color(&l);
        lines = lines.child(
            row()
                .key(format!("{key}/l{i}"))
                .w_full()
                .min_h(22.0)
                .px(12.0)
                .children((!indent.is_empty()).then(|| text(indent.to_owned()).font(ty::MONO).color(c).nowrap()))
                .child(text(rest.to_owned()).font(ty::MONO).color(c).wrap().grow(1.0).min_w(0.0)),
        );
    }
    lines
}

/// One side of a conflict: label and its Use button over its lines in mono. `on`: this
/// side is in the result.
fn side(key: &str, label: &str, body: &str, on: bool, decided: bool, use_btn: El) -> El {
    let m = colors();
    let border = if on { tint(m.border, m.success, 0.45) } else { m.border };
    let fg = if decided && !on { m.fg_muted } else { m.fg };
    let head = row()
        .w_full()
        .h(size::PANE_HEADER_H)
        .pl(12.0)
        .pr(8.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(text(label.to_owned()).font(ty::LABEL_MEDIUM).color(if on { m.fg } else { m.fg_muted }).truncate().grow(1.0).shrink().min_w(0.0))
        .child(use_btn);
    col()
        .key(key.to_owned())
        .min_w(0.0)
        .radius(size::RADIUS_MD)
        .border(1.0, border)
        .fill(if on { tint(m.surface, m.success, 0.04) } else { m.surface })
        .clip_rounded(size::RADIUS_MD)
        .child(head)
        .child(code_lines(key, body, |_| fg))
}

/// What the merged file will contain here: the chosen text, or the conflict markers.
fn preview(key: &str, merge: &MergeInProgress, h: &ConflictHunk) -> El {
    let m = colors();
    let (body, unresolved) = match result_text(h) {
        Some(t) => (t, false),
        None => {
            let ours = h.ours.strip_suffix('\n').unwrap_or(&h.ours);
            let theirs = h.theirs.strip_suffix('\n').unwrap_or(&h.theirs);
            (format!("<<<<<<< {}\n{ours}\n=======\n{theirs}\n>>>>>>> {}", merge.into, merge.from), true)
        }
    };
    let lines = code_lines(&format!("{key}/result"), &body, |l| {
        let marker = unresolved && (l.starts_with("<<<<<<<") || l.starts_with("=======") || l.starts_with(">>>>>>>"));
        if marker { m.warning } else { m.fg }
    });
    col()
        .key(format!("{key}/result"))
        .w_full()
        .gap(8.0)
        .child(ui::eyebrow(if unresolved { "Result (still conflicted)" } else { "Result" }))
        .child(col().w_full().radius(size::RADIUS_MD).border(1.0, m.border).fill(m.pane).child(lines))
}

/// No merge in progress: the same two-pane frame as Stashes and Tags.
fn empty(s: &State, k: &Kit) -> El {
    let m = colors();
    let list = col()
        .key("conflicts/list-pane")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(list_header("No conflicts"));
    let action = Button::new("Show an example conflict")
        .variant(ButtonVariant::Neutral)
        .on_press(start)
        .build(k)
        .key("conflicts/simulate");
    let detail = col().key("conflicts/empty-pane").grow(1.0).min_w(0.0).h_full().fill(m.bg).child(ui::empty_state(
        "conflicts/empty",
        ui::EmptyKind::Detail,
        &icons::GIT_MERGE,
        "No merge in progress",
        "When a pull or merge stops on conflicts, the files to resolve show up here.",
        (!s.is_local()).then_some(action),
    ));
    row().key("conflicts").grow(1.0).min_w(0.0).h_full().min_h(0.0).child(list).child(detail)
}

fn abort_dialog(s: &State, merge: &MergeInProgress, k: &Kit, layer: &mut Vec<El>) {
    if !s.conflicts_ui.confirm_abort {
        return;
    }
    let op = operation(merge).unwrap_or("merge");
    let close = |s: &mut State| s.conflicts_ui.confirm_abort = false;
    let footer = row()
        .gap(8.0)
        .child(Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(close).build(k).key("conflicts/abort/cancel"))
        .child(
            Button::new(format!("Abort {op}"))
                .variant(ButtonVariant::Danger)
                .on_press(abort)
                .build(k)
                .key("conflicts/abort/confirm"),
        );
    Dialog::new("conflicts/abort-dialog", format!("Abort {op}?"))
        .description(if s.is_local() {
            let count = s.included_count();
            let mut warning = format!("Abort the {op} on {}? Git can discard all resolutions and staged changes, including unrelated edits.", merge.into);
            if count > 0 {
                let names = s.changes.iter().filter(|f| f.included).take(3)
                    .map(|f| f.path.chars().take(50).collect::<String>()).collect::<Vec<_>>().join(", ");
                warning.push_str(&format!(" Review the {count} staged files in Changes, including {names}."));
            }
            warning
        } else {
            format!("{} goes back to where it was before merging {}. Conflicts you resolved will be lost.", merge.into, merge.from)
        })
        .width(440.0)
        .fit()
        .open(true)
        .on_close(close)
        .footer(footer)
        .build(k, layer);
}

// ---------------------------------------------------------------------------
// Actions (mock)

/// Start a mock merge that stops on conflicts and show it.
pub fn start(s: &mut State, tx: &mut rune::Tx) {
    if s.is_local() { return; }
    let mut merge = crate::mock::merge_conflicts();
    merge.into = s.branch().name.clone();
    let n = merge.files.len();
    s.merge = Some(merge);
    s.conflicts_ui = ConflictsUi::default();
    s.navigate(Route::Conflicts);
    s.toast(format!("Merge stopped: {n} files have conflicts"), true, tx);
}

fn stage_file(s: &mut State, fi: usize, tx: &mut Tx) {
    let Some(file) = s.merge.as_ref().and_then(|m| m.files.get(fi)).cloned() else { return };
    if file.hunks.is_empty() {
        let message = format!("Mark {} resolved and stage its current contents or deletion?", file.path);
        local::confirm(s, Action::Resolve(file), message);
    } else {
        local::dispatch(s, Action::Resolve(file), tx);
    }
}

fn resolve(s: &mut State, fi: usize, hi: usize, r: Resolution) {
    if let Some(h) = s.merge.as_mut().and_then(|m| m.files.get_mut(fi)).and_then(|f| f.hunks.get_mut(hi)) {
        h.resolution = Some(r);
    }
}

/// "Use ours for the n left": our side for every block still open (labelled "Using ours").
fn mark_resolved(s: &mut State, fi: usize, tx: &mut Tx) {
    let Some(f) = s.merge.as_mut().and_then(|m| m.files.get_mut(fi)) else { return };
    for h in &mut f.hunks {
        h.resolution.get_or_insert(Resolution::Manual);
    }
    let path = f.path.clone();
    if s.is_local() {
        s.toast(format!("Review and stage the resolution for {path}"), false, tx);
        return;
    }
    // Move on to the next file that still has conflicts.
    if let Some(next) = s.merge.as_ref().and_then(|m| m.files.iter().position(|f| !f.resolved())) {
        s.conflicts_ui.selected = next;
    }
    s.toast(format!("Used our side for the rest of {path}"), false, tx);
}

fn reset_file(s: &mut State, fi: usize) {
    if let Some(f) = s.merge.as_mut().and_then(|m| m.files.get_mut(fi)) {
        f.hunks.iter_mut().for_each(|h| h.resolution = None);
    }
}

/// Confirmed Abort: drop the merge and go back to Changes.
fn abort(s: &mut State, tx: &mut Tx) {
    s.conflicts_ui.confirm_abort = false;
    if s.is_local() {
        return local::dispatch(s, Action::Abort, tx);
    }
    let Some(merge) = s.merge.take() else { return };
    s.navigate(Route::Changes);
    s.toast(format!("Aborted merging {} into {}", merge.from, merge.into), false, tx);
}

/// Continue merge: once every block is resolved, commit the merge (unpushed) and
/// show it in History.
pub fn continue_merge(s: &mut State, tx: &mut Tx) {
    if s.is_local() {
        if s.merge.as_ref().is_some_and(|m| m.files.is_empty() && operation(m).is_some()) {
            local::dispatch(s, Action::Continue, tx);
        }
        return;
    }
    if !s.merge.as_ref().is_some_and(all_resolved) {
        return;
    }
    let Some(merge) = s.merge.take() else { return };
    let summary = format!("Merge {} into {}", merge.from, merge.into);
    let files: Vec<FileDiff> = merge.files.iter().map(merged_diff).collect();
    let paths: Vec<&str> = merge.files.iter().map(|f| f.path.as_str()).collect();
    let sha = mock_sha(&summary, s.commits.len());
    s.commits.insert(
        0,
        Commit {
            stats: None,
            sha: sha.clone(),
            summary: summary.clone(),
            description: format!("# Conflicts:\n#\t{}", paths.join("\n#\t")),
            author: s.account.login.clone(),
            author_initials: s.account.initials.clone(),
            age: "just now".into(),
            unpushed: true,
            tags: Vec::new(),
            files,
        },
    );
    let b = s.branch_mut();
    b.behind = 0;
    b.ahead += 1;
    b.last_commit_summary = summary.clone();
    b.last_commit_age = "just now".into();
    s.conflicts_ui = ConflictsUi::default();
    crate::views::history::show_commit(s, sha);
    s.toast(format!("Merged {} into {}", merge.from, merge.into), false, tx);
}

/// The merge commit's diff of one file against their side: theirs out, result in.
fn merged_diff(f: &ConflictFile) -> FileDiff {
    let mut out = String::new();
    for h in &f.hunks {
        let result = result_text(h).unwrap_or_default();
        let (old, new) = (h.theirs.lines().count(), result.lines().count());
        out.push_str(&format!("@@ -{},{old} +{},{new} @@\n", h.line, h.line));
        for l in h.theirs.lines() {
            out.push_str(&format!("-{l}\n"));
        }
        for l in result.lines() {
            out.push_str(&format!("+{l}\n"));
        }
    }
    FileDiff::new(&f.path, &out)
}

/// A deterministic, fake 40-hex SHA.
fn mock_sha(seed: &str, salt: usize) -> String {
    use std::hash::{Hash, Hasher};
    let mut out = String::new();
    for round in 0..3u8 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (seed, salt, round, "merge").hash(&mut h);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out.truncate(40);
    out
}

// ---------------------------------------------------------------------------
// Headless scenes (registered in `app::SCENES`)

fn scene_merge(s: &mut State) {
    s.merge = Some(crate::mock::merge_conflicts());
    s.route = Route::Conflicts;
}

/// The first file resolved, the second still open (and selected).
pub fn scene_partial(s: &mut State) {
    scene_merge(s);
    if let Some(m) = s.merge.as_mut() {
        m.files[0].hunks[0].resolution = Some(Resolution::Ours);
        m.files[0].hunks[1].resolution = Some(Resolution::Theirs);
    }
    s.conflicts_ui.selected = 1;
}

/// Every block resolved: Continue merge is enabled (accented).
pub fn scene_resolved(s: &mut State) {
    scene_merge(s);
    if let Some(m) = s.merge.as_mut() {
        m.files[0].hunks[0].resolution = Some(Resolution::Ours);
        m.files[0].hunks[1].resolution = Some(Resolution::Both);
        m.files[1].hunks[0].resolution = Some(Resolution::Theirs);
    }
}

/// No merge in progress.
pub fn scene_empty(s: &mut State) {
    s.merge = None;
    s.route = Route::Conflicts;
}

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime};

    use crate::state::{Route, State};

    fn app() -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn run(rt: &mut Runtime<State>, secs: f64) {
        for _ in 0..(secs * 60.0).ceil() as usize {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn resolving_all_and_continuing_adds_a_merge_commit() {
        let mut rt = app();
        super::scene_merge(&mut rt.state);
        run(&mut rt, 0.2);
        let commits = rt.state.commits.len();

        rt.click("conflicts/continue");
        run(&mut rt, 0.2);
        assert!(rt.state.merge.is_some(), "Continue is disabled while conflicts remain");

        rt.click("conflicts/hunk/0/0/use-ours");
        run(&mut rt, 0.2);
        // The second block is below the fold now that the choices are full-size.
        super::resolve(&mut rt.state, 0, 1, crate::state::Resolution::Both);
        run(&mut rt, 0.2);
        rt.click("conflicts/file/1");
        run(&mut rt, 0.2);
        rt.click("conflicts/hunk/1/0/use-theirs");
        run(&mut rt, 0.2);
        assert!(rt.state.merge.as_ref().unwrap().files.iter().all(|f| f.resolved()));

        rt.click("conflicts/continue");
        run(&mut rt, 0.2);
        let s = &rt.state;
        assert!(s.merge.is_none());
        assert_eq!(s.route, Route::History);
        assert_eq!(s.commits.len(), commits + 1);
        assert_eq!(s.commits[0].summary, "Merge origin/main into kk/ledger-timeout-config");
        assert!(s.commits[0].unpushed);
        assert!(!s.toasts.is_empty());
    }

    #[test]
    fn mark_resolved_and_abort() {
        let mut rt = app();
        super::scene_merge(&mut rt.state);
        run(&mut rt, 0.2);
        rt.click("conflicts/mark-resolved");
        run(&mut rt, 0.2);
        assert!(rt.state.merge.as_ref().unwrap().files[0].resolved());
        assert_eq!(rt.state.conflicts_ui.selected, 1, "moves on to the next file");
        rt.click("conflicts/abort");
        run(&mut rt, 0.3);
        rt.click("conflicts/abort/confirm");
        run(&mut rt, 0.3);
        assert!(rt.state.merge.is_none());
        assert_eq!(rt.state.route, Route::Changes);
    }
}
