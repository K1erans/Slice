//! Results of the real review tools: AI review and Custom review findings, the Code tour and
//! Semantic changes.
use rune_kit::{IconButton, IconButtonVariant};

use super::real::{self, Panel};
use super::real_view::results_head;
use super::*;
use crate::ai::{self, Tool};
use crate::guide::{ReviewTarget, Severity};
use crate::views::review::job;

// ---------------------------------------------------------------------------
// Findings

fn severity_ink(sev: Severity) -> rune::Color {
    let m = colors();
    match sev {
        Severity::Blocking => m.danger,
        Severity::ShouldFix => m.warning,
        Severity::Nit => m.fg_muted,
    }
}

fn lines_label(f: &ai::Finding) -> String {
    if f.start == f.end {
        format!("{}:{}", f.file, f.start)
    } else {
        format!("{}:{}–{}", f.file, f.start, f.end)
    }
}

pub(super) fn findings(s: &State, p: &Panel, tool: Tool, r: &ai::Report, old: bool, k: &Kit) -> El {
    let m = colors();
    let target = p.target.clone();
    let slot = p.slot(tool);
    let mut content = col()
        .key("tools/findings")
        .w_full()
        .gap(14.0)
        .child(results_head(p, tool, old, k));
    let mut about = vec![format!(
        "Reviewed by {}",
        if r.reviewers.is_empty() {
            "no reviewer".into()
        } else {
            r.reviewers.join(" · ")
        }
    )];
    if r.round > 1 {
        about.push(format!("round {}", r.round));
    }
    content = content.child(hint(about.join(" · ")));
    if r.dropped > 0 {
        content = content.child(
            hint(format!(
                "{} finding{} left out: {} named lines outside the change or didn’t parse.",
                r.dropped,
                if r.dropped == 1 { "" } else { "s" },
                if r.dropped == 1 { "it" } else { "they" }
            ))
            .key("tools/dropped"),
        );
    }
    let open = r
        .findings
        .iter()
        .filter(|f| f.state != ai::State::Dismissed)
        .count();
    let dismissed = r.findings.len() - open;
    let queued: Vec<String> = r
        .findings
        .iter()
        .filter(|f| f.state == ai::State::Queued)
        .map(|f| f.id.clone())
        .collect();
    let pr = match target {
        ReviewTarget::PullRequest(n) => Some(n),
        _ => None,
    };
    let mut bar = actions()
        .child(
            text(format!("Findings  {open}"))
                .font(ty::ROW_TITLE)
                .color(m.fg),
        )
        .child(spacer());
    if dismissed > 0 {
        let t = target.clone();
        bar = bar.child(
            Button::new(if slot.show_dismissed {
                "Hide dismissed".to_string()
            } else {
                format!("Show dismissed ({dismissed})")
            })
            .variant(ButtonVariant::Ghost)
            .on_press(move |s: &mut State| {
                if let Some(p) = real::panel_mut(s, &t) {
                    p.slots[real::slot_of(tool)].show_dismissed ^= true;
                }
            })
            .build(k)
            .key("tools/dismissed"),
        );
    }
    // Without a pending review, queued findings go out through a connector.
    if pr.is_none() && !queued.is_empty() {
        let t = target.clone();
        bar = bar.child(
            Button::new(format!("Send queued ({}) to…", queued.len()))
                .icon(&icons::SEND)
                .on_press(move |s: &mut State| real::send(s, &t, tool, &queued))
                .build(k)
                .key("tools/send-queued"),
        );
    }
    content = content.child(bar);
    if r.findings.is_empty() {
        content = content.child(hint(
            "No findings. The reviewers found nothing to flag in this change.",
        ));
    }
    let files = p.setup().map(|s| &s.files[..]).unwrap_or_default();
    for (i, f) in r.findings.iter().enumerate() {
        if f.state == ai::State::Dismissed && !slot.show_dismissed {
            continue;
        }
        content = content.child(finding(s, p, tool, i, f, files, pr, old, k));
    }
    content
}

#[allow(clippy::too_many_arguments)]
fn finding(
    s: &State,
    p: &Panel,
    tool: Tool,
    i: usize,
    f: &ai::Finding,
    files: &[FileDiff],
    pr: Option<u32>,
    old: bool,
    k: &Kit,
) -> El {
    let m = colors();
    // Queued, but its note was removed from the pending review: open again, so it can be added back.
    let state = match (f.state, pr) {
        (ai::State::Queued, Some(n)) if !real::in_review(s, n, f) => ai::State::Open,
        (state, _) => state,
    };
    let (label, ink) = match state {
        ai::State::Dismissed => ("Dismissed", m.fg_muted),
        ai::State::Queued => ("Queued", m.success),
        ai::State::Open => (f.severity.label(), severity_ink(f.severity)),
    };
    let source = format!(
        "{} · {}",
        job::engine_label(f.source.harness, f.source.model.as_deref()),
        f.source.reviewer
    );
    let mut item = card()
        .key(format!("tools/finding/{i}"))
        .child(
            actions()
                .child(rune::el().size(7.0, 7.0).radius(4.0).fill(ink))
                .child(text(label).font(ty::LABEL_MEDIUM).color(ink))
                .children((state != ai::State::Open).then(|| hint(f.severity.label())))
                .child(
                    text(lines_label(f))
                        .font(ty::META_MONO)
                        .color(m.fg_muted)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                )
                .child(spacer())
                .child(hint(source)),
        )
        .child(
            text(f.title.clone())
                .font(ty::ROW_TITLE)
                .color(m.fg)
                .wrap()
                .selectable(true),
        )
        .child(note(f.body.clone()));
    // An older revision's line numbers would point into today's code: no snippet, only the file.
    let expanded = !old && p.slot(tool).expanded.as_deref() == Some(f.id.as_str());
    let file = files.iter().position(|x| x.path == f.file);
    if expanded && let Some(at) = file {
        item = item.child(explore::snippet(&files[at], f.start, f.end));
    }
    let (t, id) = (p.target.clone(), f.id.clone());
    let mut bar = actions();
    if !old {
        bar = bar.child(
            Button::new(if expanded { "Hide code" } else { "View code" })
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut State| {
                    if let Some(p) = real::panel_mut(s, &t) {
                        let e = &mut p.slots[real::slot_of(tool)].expanded;
                        *e = if e.as_deref() == Some(id.as_str()) {
                            None
                        } else {
                            Some(id.clone())
                        };
                    }
                })
                .build(k)
                .key(format!("tools/code/{i}")),
        );
    }
    if expanded || old {
        let (t, path) = (p.target.clone(), f.file.clone());
        bar = bar.child(
            Button::new("Open file")
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut State, tx: &mut Tx| open_file(s, &t, &path, tx))
                .build(k)
                .key(format!("tools/open/{i}")),
        );
    }
    bar = bar.child(spacer());
    let (t, id) = (p.target.clone(), f.id.clone());
    bar = bar.child(
        IconButton::new(&icons::SEND)
            .variant(IconButtonVariant::GhostMuted)
            .label("Send to…")
            .help("Send to…: this finding to one of your connectors")
            .on_press(move |s: &mut State| real::send(s, &t, tool, std::slice::from_ref(&id)))
            .build(k)
            .key(format!("tools/send/{i}")),
    );
    if state != ai::State::Queued {
        let (t, id) = (p.target.clone(), f.id.clone());
        let next = if state == ai::State::Dismissed {
            ai::State::Open
        } else {
            ai::State::Dismissed
        };
        bar = bar.child(
            Button::new(if state == ai::State::Dismissed {
                "Restore"
            } else {
                "Dismiss"
            })
            .variant(ButtonVariant::Ghost)
            .on_press(move |s: &mut State| real::set_state(s, &t, tool, &id, next))
            .build(k)
            .key(format!("tools/dismiss/{i}")),
        );
    }
    // An older revision's lines may name other code now: Send to… only.
    let can_add = !old && state == ai::State::Open && pr.is_none_or(|n| real::can_queue(s, n, f));
    if can_add {
        let (t, id) = (p.target.clone(), f.id.clone());
        bar = bar.child(
            Button::new("Add to review")
                .icon(&icons::PLUS)
                .help(if pr.is_some() {
                    "Add it to your pending review"
                } else {
                    "Mark it to send to a connector"
                })
                .on_press(move |s: &mut State, tx: &mut Tx| real::queue(s, &t, tool, &id, tx))
                .build(k)
                .key(format!("tools/queue/{i}")),
        );
    }
    item.child(bar)
}

/// Open file: the file in Files changed (a pull request) or in the patch walkthrough.
fn open_file(s: &mut State, target: &ReviewTarget, path: &str, tx: &mut Tx) {
    match target {
        ReviewTarget::PullRequest(n) => {
            if let Some(i) = super::super::progress::pr(s, *n)
                .and_then(|p| p.files.iter().position(|f| f.path == path))
            {
                show_file(s, i);
            }
        }
        _ => crate::views::review::checkout::show_path(s, target.clone(), path, tx),
    }
}

// ---------------------------------------------------------------------------
// Code tour and Semantic changes

fn file<'a>(p: &'a Panel, path: &str) -> Option<&'a FileDiff> {
    p.setup()?.files.iter().find(|f| f.path == path)
}

fn set_slot(s: &mut State, target: &ReviewTarget, tool: Tool, f: impl FnOnce(&mut real::Slot)) {
    if let Some(p) = real::panel_mut(s, target) {
        f(&mut p.slots[real::slot_of(tool)]);
    }
}

pub(super) fn tour(p: &Panel, stops: &[ai::Stop], old: bool, k: &Kit) -> El {
    let m = colors();
    let target = p.target.clone();
    let slot = p.slot(Tool::Tour);
    let mut body = col()
        .key("tools/tour")
        .w_full()
        .gap(12.0)
        .child(results_head(p, Tool::Tour, old, k));
    let total = stops.len();
    let i = slot.stop.min(total.saturating_sub(1));
    let Some(stop) = stops.get(i) else {
        return body.child(hint("The tour has no stops for this change."));
    };
    let mut track = actions().gap(4.0);
    for j in 0..total {
        let ink = if j == i {
            m.primary
        } else if slot.visited.contains(&j) {
            m.success
        } else {
            m.muted
        };
        let segment = col()
            .h(16.0)
            .grow(1.0)
            .center()
            .key(format!("tools/stop/{j}"))
            .label(format!("Stop {}", j + 1))
            .child(row().h(4.0).w_full().radius(3.0).fill(ink));
        let t = target.clone();
        track = track.child(ui::pressable(segment, k).on_press(move |s: &mut State| {
            set_slot(s, &t, Tool::Tour, |slot| {
                slot.stop = j;
                slot.revealed = false;
            })
        }));
    }
    let t = target.clone();
    let path = stop.file.clone();
    body = body
        .child(actions().child(hint(format!("Stop {} of {total}", i + 1))))
        .child(track)
        .child(title(stop.title.clone()))
        .child(note(stop.narration.clone()))
        .child(
            actions()
                .child(
                    text(stop.file.clone())
                        .font(ty::LABEL_MONO)
                        .color(m.fg_muted)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .child(spacer())
                .child(
                    Button::new("Open file")
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut State, tx: &mut Tx| open_file(s, &t, &path, tx))
                        .build(k)
                        .key("tools/tour/open"),
                ),
        )
        .children(
            file(p, &stop.file)
                .filter(|_| !old)
                .map(|f| explore::snippet(f, stop.start, stop.end)),
        );
    let revealed = slot.revealed;
    let (t1, t2, t3) = (target.clone(), target.clone(), target.clone());
    body.child(
        card()
            .child(ui::eyebrow("Checkpoint"))
            .child(note(stop.question.clone()))
            .children(revealed.then(|| hint(stop.answer.clone())))
            .child(
                actions()
                    .child(
                        Button::new(if revealed {
                            "Hide answer"
                        } else {
                            "Reveal answer"
                        })
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| {
                            set_slot(s, &t1, Tool::Tour, |slot| slot.revealed ^= true)
                        })
                        .build(k)
                        .key("tools/reveal"),
                    )
                    .child(spacer())
                    .child(
                        Button::new("Previous")
                            .disabled(i == 0)
                            .on_press(move |s: &mut State| {
                                set_slot(s, &t2, Tool::Tour, |slot| {
                                    slot.stop = i.saturating_sub(1);
                                    slot.revealed = false;
                                })
                            })
                            .build(k)
                            .key("tools/previous"),
                    )
                    .child(
                        Button::new(if i + 1 == total {
                            "Finish tour"
                        } else {
                            "Next stop"
                        })
                        .on_press(move |s: &mut State| {
                            set_slot(s, &t3, Tool::Tour, |slot| {
                                if !slot.visited.contains(&i) {
                                    slot.visited.push(i);
                                }
                                slot.revealed = false;
                                slot.stop = if i + 1 < total { i + 1 } else { 0 };
                            })
                        })
                        .build(k)
                        .key("tools/next"),
                    ),
            ),
    )
    .children((slot.visited.len() >= total).then(|| {
        text("Tour complete · All stops visited")
            .font(ty::LABEL_MEDIUM)
            .color(m.success)
    }))
}

pub(super) fn semantic(s: &State, p: &Panel, changes: &[ai::Change], old: bool, k: &Kit) -> El {
    let m = colors();
    let slot = p.slot(Tool::Semantic);
    let mut list = col()
        .key("tools/semantic")
        .w_full()
        .gap(12.0)
        .child(results_head(p, Tool::Semantic, old, k))
        .child(hint("The behaviour that changed across files."));
    if changes.is_empty() {
        list = list.child(hint("No changes in behaviour were found."));
    }
    for (i, c) in changes.iter().enumerate() {
        // An older revision's change may not be in today's patch.
        let patch = file(p, &c.file).filter(|_| !old);
        let expanded = patch.is_some() && slot.open_change == Some(i);
        let t = p.target.clone();
        let place = if c.start == 0 {
            c.file.clone()
        } else {
            format!("{}:{}", c.file, c.start)
        };
        list = list.child(
            card()
                .key(format!("tools/change/{i}"))
                .child(ui::eyebrow(&c.kind))
                .child(text(c.name.clone()).font(ty::ROW_TITLE).color(m.fg).wrap())
                .children((!c.before.is_empty()).then(|| {
                    text(format!("−  {}", c.before))
                        .font(ty::LABEL_MONO)
                        .color(m.danger)
                        .wrap()
                }))
                .children((!c.after.is_empty()).then(|| {
                    text(format!("+  {}", c.after))
                        .font(ty::LABEL_MONO)
                        .color(m.success)
                        .wrap()
                }))
                .child(
                    actions()
                        .child(
                            text(place)
                                .font(ty::LABEL_MONO)
                                .color(m.fg_muted)
                                .truncate()
                                .shrink()
                                .min_w(0.0),
                        )
                        .child(spacer())
                        .children(patch.is_some().then(|| {
                            Button::new(if expanded { "Hide patch" } else { "Show patch" })
                                .on_press(move |s: &mut State| {
                                    set_slot(s, &t, Tool::Semantic, |slot| {
                                        slot.open_change = (!expanded).then_some(i)
                                    })
                                })
                                .build(k)
                                .key(format!("tools/change/{i}/patch"))
                        })),
                )
                .children(patch.filter(|_| expanded).map(|f| {
                    crate::views::diff::file_diff_virtual(s, &format!("tools/patch/{i}"), f, s.diff_mode, k)
                })),
        );
    }
    list
}
