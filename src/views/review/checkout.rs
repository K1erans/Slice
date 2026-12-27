//! A read-only patch walkthrough for the local checkout. A partly staged path
//! has two independent steps, so reviewing the index never hides a later edit.
use super::{shell_header, shell_pages};
use crate::guide::ReviewTarget;
use crate::local::{self, Target, actions::REMOTE_PREFIX};
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::views::{diff, toolbar};
use crate::{icons, ui};
use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, IconButton, IconButtonVariant, Kit};
use std::thread::{self, JoinHandle};

pub(super) struct Walk {
    snapshot: Target,
    source: ReviewTarget,
    caption: String,
    patches: Patches,
    step: usize,
    /// Open file from Review tools: the step to show once the patches are read.
    want: Option<String>,
}

enum Patches {
    Reading(JoinHandle<local::Result<Vec<FileDiff>>>),
    Failed(String),
    Ready(Vec<Step>),
}

struct Step {
    file: FileDiff,
    kind: &'static str,
    reviewed: bool,
}

impl Step {
    fn new(file: FileDiff, kind: &'static str) -> Self {
        Self {
            file,
            kind,
            reviewed: false,
        }
    }
}

fn committed(files: Vec<FileDiff>) -> Patches {
    Patches::Ready(files.into_iter().map(|file| Step::new(file, "Committed")).collect())
}

pub(crate) fn comparison(s: &State, target: &Target) -> Option<(String, String)> {
    let exists = |name: &str| s.branches.iter().any(|b| b.name == name);
    let candidates = [s.settings.default_branch.as_str(), "main", "master", "trunk"];
    let default = candidates.into_iter().find(|name| exists(name));
    if let Some(name) = default
        && name != target.branch
    {
        return Some((name.into(), format!("refs/heads/{name}")));
    }
    let remote = target.remote.as_deref()?;
    // A fresh single-branch checkout might only have a remote default branch.
    let names = candidates
        .into_iter()
        .filter(|_| default.is_none())
        .chain(target.upstream.as_deref());
    for name in names {
        let label = format!("{remote}/{name}");
        if exists(&format!("{REMOTE_PREFIX}{label}")) {
            return Some((label.clone(), format!("refs/remotes/{label}")));
        }
    }
    None
}

pub(super) fn start(s: &mut State, source: ReviewTarget, tx: &mut Tx) {
    let Some(snapshot) = s.local.target.clone() else { return };
    let (caption, patches) = match source {
        ReviewTarget::PullRequest(_) => return s.navigate(Route::PullRequests(PrFilter::All)),
        ReviewTarget::LocalChanges => {
            let mut steps = Vec::new();
            for entry in &s.local.entries {
                if let Some(file) = &entry.staged {
                    steps.push(Step::new(file.clone(), "Staged"));
                }
                if let Some(file) = &entry.unstaged {
                    steps.push(Step::new(file.clone(), if entry.conflict { "Unmerged" } else { "Unstaged" }));
                }
            }
            ("Local changes".into(), Patches::Ready(steps))
        }
        ReviewTarget::Branch => {
            if snapshot.head.is_empty() {
                (
                    "Current branch".into(),
                    Patches::Failed("There are no commits on this branch yet.".into()),
                )
            } else if let Some((name, reference)) = comparison(s, &snapshot)
                && let Some(backend) = s.local.location().map(local::Location::backend)
            {
                let target = snapshot.clone();
                let job = thread::spawn(move || backend.branch_patch(&target, &reference));
                tx.wake_at(tx.clock() + 0.05);
                (format!("Compared with {name}"), Patches::Reading(job))
            } else {
                let tip = &s.commits[0];
                (format!("Latest commit · {}", tip.short_sha()), committed(tip.files.clone()))
            }
        }
    };
    s.review_ui.checkout = Some(Walk {
        snapshot,
        source,
        caption,
        patches,
        step: 0,
        want: None,
    });
    s.review_ui.tools = None;
    s.navigate(Route::Review);
}

pub(super) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let Some(walk) = &mut s.review_ui.checkout else { return false };
    if Some(&walk.snapshot) != s.local.target.as_ref() {
        let source = walk.source.clone();
        s.review_ui.checkout = None;
        if s.route == Route::Review {
            // Review tools stay open over the walkthrough read again.
            let tools = s.review_ui.tools.take();
            start(s, source, tx);
            s.review_ui.tools = tools;
        }
        return true;
    }
    let Patches::Reading(job) = &walk.patches else { return false };
    if !job.is_finished() {
        tx.wake_at(now + 0.05);
        return false;
    }
    let Patches::Reading(job) = std::mem::replace(&mut walk.patches, Patches::Ready(Vec::new())) else {
        unreachable!()
    };
    walk.patches = match job.join() {
        Ok(Ok(files)) => committed(files),
        Ok(Err(error)) => Patches::Failed(error),
        Err(_) => Patches::Failed("Could not load the branch comparison.".into()),
    };
    if let Some(path) = walk.want.take() {
        select_path(s, &path, tx);
    }
    true
}

/// The step showing `path`, if the patches are read.
fn select_path(s: &mut State, path: &str, tx: &mut Tx) {
    let i = match s.review_ui.checkout.as_ref().map(|w| &w.patches) {
        Some(Patches::Ready(steps)) => steps.iter().position(|st| st.file.path == path),
        _ => None,
    };
    if let Some(i) = i {
        select(s, i, tx);
    }
}

/// Open file in Review tools: the walkthrough of `target` at `path`.
pub(crate) fn show_path(s: &mut State, target: ReviewTarget, path: &str, tx: &mut Tx) {
    if s.review_ui.checkout.as_ref().is_none_or(|w| w.source != target) {
        start(s, target, tx);
    }
    s.review_ui.tools = None;
    if let Some(x) = s.review_ui.real.as_mut() {
        x.shown = false;
    }
    s.navigate(Route::Review);
    if let Some(walk) = &mut s.review_ui.checkout
        && matches!(walk.patches, Patches::Reading(_))
    {
        walk.want = Some(path.to_owned());
        return;
    }
    select_path(s, path, tx);
}

/// The Guided review tab: the target's guide when there is one, else its walkthrough.
fn show_guide(s: &mut State, target: &ReviewTarget, tx: &mut Tx) {
    s.review_ui.tools = None;
    if super::job::session_for(s, target).is_some() {
        return super::job::open(s, target.clone(), tx);
    }
    if s.review_ui.checkout.as_ref().is_none_or(|w| w.source != *target) {
        start(s, target.clone(), tx);
    }
}

/// The Review tools tab: the tools of `target` take the review page.
fn show_tools(s: &mut State, target: &ReviewTarget) {
    if let Some(x) = s.review_ui.real.as_mut() {
        x.shown = false;
    }
    crate::views::pull_requests::open_review_tools(s, target.clone());
    s.review_ui.tools = Some(target.clone());
    s.navigate(Route::Review);
}

/// Back from Review tools: to the changes or the branch.
pub(super) fn leave_tools(s: &mut State) {
    let branch = s.review_ui.tools.take() == Some(ReviewTarget::Branch);
    s.navigate(if branch {
        Route::Branch(s.current_branch)
    } else {
        Route::Changes
    });
}

/// Guided review | Review tools, on the review page of local changes and a branch.
pub(crate) fn tabs(s: &State, target: &ReviewTarget, tools: bool, k: &Kit) -> El {
    let m = colors();
    let mut tabs = row()
        .key("review/tabs")
        .role("tablist")
        .label("Review methods")
        .gap(2.0)
        .center_y()
        .padding(3.0)
        .radius(size::RADIUS_LG)
        .fill(m.raised);
    let compact = crate::views::review::frame::is_compact(s);
    for (is_tools, label, short, key) in [
        (false, "Guided review", "Guide", "review/tab/guide"),
        (true, "Review tools", "Tools", "review/tab/tools"),
    ] {
        let selected = is_tools == tools;
        let ink = if selected { m.fg } else { m.fg_muted };
        let mut tab = row()
            .key(key)
            .role("tab")
            .label(label)
            .focus_selected(selected)
            .center_y()
            .gap(5.0)
            .px(if compact { 6.0 } else { 9.0 })
            .h(28.0)
            .radius(size::RADIUS_MD)
            .children((is_tools && !compact).then(|| rune::icon(&icons::SPARKLES, 14.0).color(ink)))
            .child(text(if compact { short } else { label }).font(ty::LABEL_MEDIUM).color(ink));
        if selected {
            tab = tab.fill(m.muted).border(1.0, m.border_strong);
        }
        let target = target.clone();
        tabs = tabs.child(ui::pressable(tab, k).on_press(move |s: &mut State, tx: &mut Tx| {
            if selected {
                return;
            }
            if is_tools {
                show_tools(s, &target);
            } else {
                show_guide(s, &target, tx);
            }
        }));
    }
    tabs
}

/// The header of Review tools on the review page.
fn tools_header(bar: El, s: &State, target: &ReviewTarget, k: &Kit) -> El {
    let m = colors();
    let branch = *target == ReviewTarget::Branch;
    let caption = s.local.target.as_ref().map(|t| {
        if branch { format!("{} · Branch changes", t.branch) } else { format!("{} · Local changes", t.branch) }
    });
    bar.child(
        IconButton::new(&shell_header::CHEVRON_LEFT)
            .variant(IconButtonVariant::GhostMuted)
            .label(if branch { "Back to branches" } else { "Back to changes" })
            .on_press(leave_tools)
            .build(k)
            .key("prs/back"),
    )
    .child(
        col()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .child(text("Review tools").font(ty::LABEL_SEMIBOLD).color(m.fg))
            .children(caption.map(|c| text(c).key("review/source").font(ty::META_MONO).color(m.fg_muted).truncate())),
    )
    .child(tabs(s, target, true, k))
}

fn back(s: &mut State) {
    let branch = s.review_ui.checkout.take().is_some_and(|w| w.source == ReviewTarget::Branch);
    s.navigate(if branch {
        Route::Branch(s.current_branch)
    } else {
        Route::Changes
    });
}

fn select(s: &mut State, i: usize, tx: &mut Tx) {
    if let Some(walk) = &mut s.review_ui.checkout
        && let Patches::Ready(steps) = &walk.patches
        && i < steps.len()
    {
        walk.step = i;
        tx.scroll_into_view(format!("review/path/{i}"));
    }
}

pub(super) fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.ctrl || ev.mods.cmd || ev.mods.alt {
        return false;
    }
    if ev.key == Key::Escape {
        back(s);
        return true;
    }
    let Some(walk) = &s.review_ui.checkout else { return false };
    let step = walk.step;
    let direction = match &ev.key {
        Key::Left => -1,
        Key::Right => 1,
        Key::Text(t) if matches!(t.as_str(), "k" | "h" | "[") => -1,
        Key::Text(t) if matches!(t.as_str(), "j" | "l" | "]") => 1,
        _ => return false,
    };
    select(s, step.saturating_add_signed(direction), tx);
    true
}

pub(super) fn header(bar: El, s: &State, k: &Kit) -> El {
    let m = colors();
    if let Some(target) = &s.review_ui.tools {
        return tools_header(bar, s, target, k);
    }
    let walk = s.review_ui.checkout.as_ref();
    let branch = walk.is_some_and(|w| w.source == ReviewTarget::Branch);
    let mut bar = bar
        .child(
            IconButton::new(&shell_header::CHEVRON_LEFT)
                .variant(IconButtonVariant::GhostMuted)
                .label(if branch { "Back to branches" } else { "Back to changes" })
                .on_press(back)
                .build(k)
                .key("prs/back"),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(text("Guided review").font(ty::LABEL_SEMIBOLD).color(m.fg))
                .children(walk.map(|w| {
                    text(format!("{} · {}", w.snapshot.branch, w.caption))
                        .key("review/source")
                        .font(ty::META_MONO)
                        .color(m.fg_muted)
                        .truncate()
                })),
        );
    if let Some(w) = walk {
        let source = w.source.clone();
        let label = if super::job::session_for(s, &source).is_some() { "Open guide" } else { "Generate guide" };
        bar = bar
            .child(tabs(s, &source, false, k))
            .child(
                Button::new(label)
                    .icon(&icons::SPARKLES)
                    .help("Write a guide to these changes with your coding tool")
                    .on_press(move |s: &mut State, tx: &mut Tx| super::job::open(s, source.clone(), tx))
                    .build(k)
                    .key("review/generate-guide"),
            )
            .child(
                Button::new("Change source")
                    .variant(ButtonVariant::Ghost)
                    .on_press(super::choose_source)
                    .build(k)
                    .key("review/source-picker"),
            )
            .child(toolbar::diff_toggle(s, k));
    }
    bar
}

pub(super) fn view(s: &State, k: &Kit) -> El {
    let m = colors();
    let page = col()
        .key("review")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(m.bg)
        .child(shell_header::header(s, k, false));
    let Some(walk) = &s.review_ui.checkout else {
        return page.child(shell_pages::idle(s, k));
    };
    let message = |label: &str| {
        col()
            .grow(1.0)
            .w_full()
            .center()
            .padding(24.0)
            .child(text(label.to_owned()).font(ty::BODY).color(m.fg_muted).wrap())
    };
    let steps = match &walk.patches {
        Patches::Reading(_) => return page.child(message("Reading branch changes…")),
        Patches::Failed(error) => return page.child(message(error)),
        Patches::Ready(v) if v.is_empty() => return page.child(message("No changes to review.")),
        Patches::Ready(v) => v,
    };
    let done = steps.iter().filter(|p| p.reviewed).count();
    let i = walk.step;
    let current = &steps[i];
    let mut list = ui::list_body("review/file-list", "Patches to review");
    for (j, step) in steps.iter().enumerate() {
        let file = &step.file;
        let path = &file.path;
        let (icon, ink) = if step.reviewed {
            (&icons::CIRCLE_CHECK, m.success)
        } else {
            (&icons::FILE_DIFF, m.fg_muted)
        };
        list = list.child(
            ui::list_row(format!("review/path/{j}"), format!("{} · {path}", step.kind), j == i, k)
                .help(path.clone())
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(ui::icon(icon, ink))
                        .child(
                            text(path.clone())
                                .font(ty::LABEL_MEDIUM)
                                .color(m.fg)
                                .truncate()
                                .min_w(0.0)
                                .shrink()
                                .grow(1.0),
                        )
                        .child(diff::stats(file.additions(), file.deletions())),
                )
                .child(text(step.kind).font(ty::META).color(m.fg_muted).ml(24.0))
                .on_press(move |s: &mut State, tx: &mut Tx| select(s, j, tx)),
        );
    }
    let files = col()
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(
            ui::list_header("review/progress").child(
                text(format!("{done} of {} reviewed", steps.len()))
                    .font(ty::LABEL_SEMIBOLD)
                    .color(m.fg),
            ),
        )
        .child(list);
    let controls = ui::list_header("review/steps")
        .child(text(format!("{} / {}", i + 1, steps.len())).font(ty::LABEL).color(m.fg_muted))
        .child(spacer())
        .child(
            Button::new("Previous")
                .variant(ButtonVariant::Ghost)
                .disabled(i == 0)
                .on_press(move |s: &mut State, tx: &mut Tx| select(s, i.saturating_sub(1), tx))
                .build(k)
                .key("review/previous"),
        )
        .child(
            Button::new(if current.reviewed { "Reviewed" } else { "Mark reviewed" })
                .icon(&icons::CHECK)
                .on_press(|s: &mut State| {
                    if let Some(walk) = &mut s.review_ui.checkout
                        && let Patches::Ready(v) = &mut walk.patches
                    {
                        v[walk.step].reviewed ^= true;
                    }
                })
                .build(k)
                .key("review/mark"),
        )
        .child(
            Button::new("Next")
                .variant(ButtonVariant::Ghost)
                .disabled(i + 1 == steps.len())
                .on_press(move |s: &mut State, tx: &mut Tx| select(s, i + 1, tx))
                .build(k)
                .key("review/next"),
        );
    let detail = col().grow(1.0).min_w(0.0).h_full().min_h(0.0).child(controls).child(
        col()
            .key(format!("review/step/{i}"))
            .grow(1.0)
            .w_full()
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(diff::file_diff_virtual(s, &format!("review/file/{i}"), &current.file, s.diff_mode, k)),
    );
    page.child(row().grow(1.0).min_h(0.0).w_full().child(files).child(detail))
}
