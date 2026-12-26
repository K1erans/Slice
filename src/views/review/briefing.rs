//! The Briefing: the first screen of a review. Left, the guide's title,
//! intent, facts and overview, and "Look here first" from the whiteboard.
//! Right, "The plan": the last review to settle, every chapter with its door
//! and how many screens it takes, then Everything else, Tests and Defend it.

use rune::{El, Tx, col, el, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, Checkbox, ControlSize, Keybind, Kit};

use super::chapters::{self, kinds};
use super::frame::{self, EXPLAIN, LeftTab, READ, Stop, UNDERSTAND};
use super::whiteboard::{self, atoms::*};
use crate::guide::{CarryDecision, CarryStatus, CodeRef, DoorKind, Guide, Provenance, Review, ReviewTarget};
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, tint, ty};
use crate::ui;

/// A row title in the plan.
const PLAN_TITLE: rune::tok::TextStyle = rune::tok::TextStyle::new(14.0, 600.0).lh(20.0).tracking(-0.1);
/// Vertical padding of a plan row (F: 62pt rows), and of a chapter row.
const PLAN_ROW_PY: f32 = 10.0;
const CHAPTER_ROW_PY: f32 = 11.0;

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

// ---------------------------------------------------------------------------
// Left: the briefing

pub fn left(s: &State, r: &Review, g: &Guide, k: &Kit) -> El {
    let m = colors();
    let n = g.sections.len();
    let mut source = format!("Written by {}", r.engine);
    if r.cached {
        source.push_str(" · cached guide");
    }
    let facts = row()
        .key("review/brief/facts")
        .gap(8.0)
        .items_center()
        .flex_wrap()
        .child(text(plural(n, "chapter", "chapters")).font(ty::META).color(m.fg_muted))
        .child(text("·").font(ty::META).color(m.fg_faint))
        .child(text(plural(r.files.len(), "file", "files")).font(ty::META).color(m.fg_muted))
        .child(text("·").font(ty::META).color(m.fg_faint))
        .child(text(source).font(ty::META).color(m.fg_muted))
        .child(g.plan.as_ref().map_or_else(el, |p| whiteboard::plan_tag(p, false, k).key("review/brief/plan")));

    let mut c = col()
        .key("review/brief")
        .w_full()
        .gap(10.0)
        .px(24.0)
        .pt(20.0)
        .pb(16.0)
        .child(text(g.title.clone()).font(ty::H1).color(m.fg).wrap().selectable(true));
    if !g.intent.is_empty() {
        c = c.child(kinds::inline(&g.intent, ty::BODY, m.fg_muted));
    }
    c = c.child(facts);
    if let Some(d) = doors(r, g, k) {
        c = c.child(d.mt(4.0));
    }
    if let Some(ov) = g.overview.as_ref().filter(|o| !o.trim().is_empty()) {
        c = c.child(
            col()
                .key("review/brief/overview")
                .w_full()
                .gap(6.0)
                .pt(6.0)
                .child(ui::eyebrow("Overview"))
                .child(kinds::prose(ov, ty::BODY, m.fg)),
        );
    }
    if let Some(l) = look_here_first(s, r, g, k) {
        c = c.child(l.mt(6.0));
    }
    if !r.global_comments.is_empty() {
        c = c.child(
            row()
                .key("review/brief/global")
                .gap(8.0)
                .center_y()
                .child(rune::icon(&icons::MESSAGE_SQUARE, 13.0).color(m.fg_muted))
                .child(
                    text(format!("{} on the whole change", plural(r.global_comments.len(), "comment", "comments")))
                        .font(ty::LABEL)
                        .color(m.fg_muted),
                )
                .child(Button::new("Open").control_size(ControlSize::Small).on_press(|s: &mut State| frame::show_tab(s, LeftTab::Global)).build(k).key("review/brief/global/open")),
        );
    }
    c
}

/// A real pull request's doors: the one its author declared in the Merge
/// Danger section beside the ones the guide assessed per chapter, and a
/// callout when the author says two-way but a chapter is one-way.
fn doors(r: &Review, g: &Guide, k: &Kit) -> Option<El> {
    let real = r.real.as_ref()?;
    if !matches!(r.target, ReviewTarget::PullRequest(_)) {
        return None;
    }
    let m = colors();
    let declared = match real.declared {
        Some(kind) => chapters::door_badge(kind, k),
        None => Badge::new("Not declared")
            .high_contrast()
            .build(k)
            .help("The pull request has no Merge Danger section that says one-way or two-way."),
    };
    let count = |kind: Option<DoorKind>| g.sections.iter().filter(|sec| sec.door.as_ref().map(|d| d.kind) == kind).count();
    let mut assessed = row().key("review/brief/doors/assessed").gap(6.0).center_y().flex_wrap();
    for kind in [Some(DoorKind::OneWay), Some(DoorKind::TwoWay), None] {
        let n = count(kind);
        if n == 0 {
            continue;
        }
        let badge = kind.map_or_else(|| chapters::unclassified_badge(k), |kind| chapters::door_badge(kind, k));
        assessed = assessed.child(row().gap(4.0).center_y().child(badge).child(text(n.to_string()).font(ty::META).color(m.fg_muted)));
    }
    let side = |label_: &str, body: El| row().gap(8.0).center_y().child(text(label_.to_owned()).font(ty::META).color(m.fg_muted)).child(body);
    let mut c = col().key("review/brief/doors").w_full().gap(8.0).child(
        row()
            .w_full()
            .gap(16.0)
            .center_y()
            .flex_wrap()
            .child(side("Author declared", declared).key("review/brief/doors/declared"))
            .child(side("Guide assessed", assessed)),
    );
    let first_one_way = g.sections.iter().position(|sec| sec.door.as_ref().is_some_and(|d| d.kind == DoorKind::OneWay));
    if let (Some(DoorKind::TwoWay), Some(ci)) = (real.declared, first_one_way) {
        c = c.child(stripe_box(
            Some(m.danger),
            m.bg,
            size::RADIUS_MD,
            row()
                .key("review/brief/doors/mismatch")
                .w_full()
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .child(rune::icon(&TRIANGLE_ALERT, 14.0).color(m.danger))
                .child(
                    text(format!("Author says two-way · the guide found a one-way door in chapter {}", ci + 1))
                        .font(ty::LABEL_MEDIUM)
                        .color(m.fg)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    Button::new("Open chapter")
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State| frame::go_stop(s, Stop::Card(ci)))
                        .build(k)
                        .key("review/brief/doors/mismatch/open"),
                ),
        ));
    }
    Some(c)
}

/// "→ 02": the chapter a ref lives in, as a link that shows its lines.
fn chapter_links(key: &str, g: &Guide, refs: &[CodeRef], k: &Kit) -> El {
    let m = colors();
    let mut out = row().gap(2.0).center_y();
    let mut seen: Vec<usize> = Vec::new();
    for (j, cr) in refs.iter().enumerate() {
        let Some(ci) = g.sections.iter().position(|sec| sec.diffs.iter().any(|d| d.file == cr.file)) else { continue };
        if seen.contains(&ci) {
            continue;
        }
        seen.push(ci);
        let c = cr.clone();
        out = out.child(pressable(
            row()
                .key(format!("{key}/ref/{j}"))
                .role("link")
                .label(format!("Show {} in chapter {:02}", c.label(), ci + 1))
                .help(c.label())
                .h(18.0)
                .px(4.0)
                .gap(2.0)
                .center_y()
                .radius(size::RADIUS_SM)
                .child(rune::icon(&super::ARROW_RIGHT, 10.0).color(m.fg_faint))
                .child(text(format!("{:02}", ci + 1)).font(ty::META_MONO).color(m.fg_muted))
                .on_press(move |s: &mut State, tx: &mut Tx| whiteboard::reveal(s, &c, tx)),
            k,
        ));
    }
    out
}

/// "Look here first", from the whiteboard: plan deviations, the weakest point
/// and the decisions nobody made, each with the chapter it points at.
fn look_here_first(s: &State, r: &Review, g: &Guide, k: &Kit) -> Option<El> {
    let w = g.whiteboard.as_ref()?;
    let m = colors();
    let flagged_ds: Vec<usize> = (0..w.decisions.len()).filter(|i| flagged(w.decisions[*i].provenance)).collect();
    let item = |key: String, body: El| {
        row().key(key).w_full().gap(8.0).items_start().child(dot(true)).child(col().grow(1.0).min_w(0.0).child(body))
    };
    // The sentence, then its "→ 02" at the end of its last line (not on a line of its own).
    let with_links = |sentence: El, links: El| row().w_full().gap(4.0).items_end().child(sentence.grow(1.0).shrink().min_w(0.0)).child(links);
    let mut list = col().w_full().gap(8.0).pt(6.0);
    for (n, dv) in w.deviations.iter().enumerate() {
        let planned = if dv.planned.is_empty() { "not in the plan" } else { dv.planned.as_str() };
        list = list.child(item(
            format!("review/brief/look/deviation/{n}"),
            with_links(
                Rich::new()
                    .push("Not what you planned. ", m.fg, Some(500.0))
                    .push("You planned: ", m.fg_muted, None)
                    .push(planned, m.fg, None)
                    .push(" It does: ", m.fg_muted, None)
                    .push(&dv.built, m.fg, None)
                    .build(SMALL),
                chapter_links(&format!("review/brief/look/deviation/{n}"), g, &dv.refs, k),
            ),
        ));
    }
    if !w.weakest_point.is_empty() {
        let refs: Vec<CodeRef> = w.deviations.iter().flat_map(|d| d.refs.clone()).take(1).collect();
        list = list.child(item(
            "review/brief/look/weakest".into(),
            with_links(
                Rich::new().push("Weakest point. ", m.fg, Some(500.0)).push(&w.weakest_point, m.fg_muted, None).build(SMALL),
                chapter_links("review/brief/look/weakest", g, &refs, k),
            ),
        ));
    }
    for i in flagged_ds {
        let d = &w.decisions[i];
        let link = pressable(
            row()
                .key(format!("review/brief/look/decision/{i}"))
                .role("link")
                .label(format!("Open decision: {}", d.area))
                .radius(size::RADIUS_SM)
                .border_sides([0.0, 0.0, 1.0, 0.0], m.border_strong)
                .child(text(d.area.clone()).font(ty::LABEL_MEDIUM).color(m.fg).nowrap())
                .on_press(move |s: &mut State| chapters::show_decision(s, i)),
            k,
        );
        list = list.child(item(
            format!("review/brief/look/flagged/{i}"),
            col()
                .w_full()
                .gap(2.0)
                .child(
                    row()
                        .w_full()
                        .gap(4.0)
                        .items_start()
                        .flex_wrap()
                        .child(link)
                        .child(text("was nobody’s explicit call:").font(SMALL).color(m.fg_muted)),
                )
                .child(with_links(md(&d.choice, SMALL, m.fg_muted), chapter_links(&format!("review/brief/look/flagged/{i}"), g, &d.refs, k))),
        ));
    }
    let mut also = Vec::new();
    if !w.failures.is_empty() {
        also.push(plural(w.failures.len(), "way it fails", "ways it fails"));
    }
    if !w.not_verified.is_empty() {
        also.push(plural(w.not_verified.len(), "thing this diff does not verify", "things this diff does not verify"));
    }
    if !w.hardest_question.0.is_empty() {
        also.push("the question to be ready for".into());
    }
    if !also.is_empty() {
        let last = also.pop().unwrap_or_default();
        let joined = if also.is_empty() { last } else { format!("{} and {last}", also.join(", ")) };
        list = list.child(
            row()
                .w_full()
                .gap(8.0)
                .items_start()
                .child(dot(false))
                .child(text(format!("Also on the whiteboard: {joined}.")).font(SMALL).color(m.fg_muted).wrap().grow(1.0).shrink()),
        );
    }

    let default = w.decisions.iter().filter(|d| d.provenance == Provenance::Default).count();
    let guess = w.decisions.iter().filter(|d| d.provenance == Provenance::Guess).count();
    let mut counts = row()
        .gap(6.0)
        .center_y()
        .child(rune::icon(&PRESENTATION, 13.0).color(m.fg_muted))
        .child(text(plural(w.decisions.len(), "decision", "decisions")).font(ty::META).color(m.fg_muted));
    if default + guess > 0 {
        let mut parts = Vec::new();
        if default > 0 {
            parts.push(format!("{default} default"));
        }
        if guess > 0 {
            parts.push(format!("{guess} guess"));
        }
        counts = counts.child(text(parts.join(", ")).font(ty::META).color(m.warning));
    }
    let mut foot = row()
        .w_full()
        .gap(8.0)
        .pt(8.0)
        .mt(2.0)
        .center_y()
        .flex_wrap()
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        .child(counts)
        .child(spacer())
        .child(
            Button::new("Open the whiteboard")
                .control_size(ControlSize::Small)
                .trailing(Keybind::new(&["W"]).build(k))
                .on_press(|s: &mut State| frame::show_tab(s, LeftTab::Whiteboard))
                .build(k)
                .key("review/brief/whiteboard"),
        );
    if let Some(label) = frame::defend_label(g, r) {
        foot = foot.child(
            Button::new(label)
                .icon(&SWORDS)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| whiteboard::open_quiz(s))
                .build(k)
                .key("review/brief/defend"),
        );
    }
    let _ = s;
    Some(stripe_box(
        Some(m.warning),
        m.bg,
        size::RADIUS_MD,
        col()
            .key("review/brief/look")
            .w_full()
            .padding(12.0)
            .child(row().w_full().center_y().child(label("Look here first")).child(spacer()).child(text("from the whiteboard").font(ty::META).color(m.fg_faint)))
            .child(list)
            .child(foot),
    ))
}

// ---------------------------------------------------------------------------
// Right: the plan

pub fn plan(s: &State, r: &Review, g: &Guide, k: &Kit) -> El {
    let m = colors();
    let mut c = col().key("review/plan").w_full();
    if let Some(l) = last_review_row(r, k) {
        c = c.child(l);
    }
    c = c.child(group_head("Chapters", "the door decides how many screens"));
    for ci in 0..g.sections.len() {
        c = c.child(chapter_row(s, r, g, ci, k));
    }
    let n = g.sections.len();
    let mut then = Vec::new();
    if !g.unplaced.is_empty() {
        let files: Vec<&FileDiff> = g.unplaced.iter().filter_map(|f| r.file(f)).collect();
        let generated: Vec<&&FileDiff> = files.iter().filter(|f| kinds::is_generated(&f.path, &f.unified)).collect();
        let what = if !generated.is_empty() && generated.len() == g.unplaced.len() {
            format!(
                "{} folded: {}",
                plural(generated.len(), "generated file", "generated files"),
                generated.iter().map(|f| f.path.rsplit('/').next().unwrap_or(&f.path)).collect::<Vec<_>>().join(", ")
            )
        } else {
            format!("{} the guide did not place in a chapter", plural(g.unplaced.len(), "file", "files"))
        };
        // A real guide's unplaced files are ones it missed: the files left out of what was sent aren't among them.
        let what = if r.real.is_some() { format!("{} missed by the guide", plural(g.unplaced.len(), "file", "files")) } else { what };
        let (a, d) = files.iter().fold((0, 0), |(a, d), f| (a + f.additions(), d + f.deletions()));
        then.push(stop_row(format!("review/plan/{n}"), &kinds::KIND_GENERATED, "Everything else", text(what).font(SMALL).color(m.fg_muted).wrap(), stats(a, d), Stop::Card(n), k));
    }
    if let Some(row_) = skipped_row(r) {
        then.push(row_);
    }
    if !g.tests.is_empty() {
        let files: Vec<&FileDiff> = g.tests.iter().filter_map(|t| r.file(&t.file)).collect();
        let (a, d) = files.iter().fold((0, 0), |(a, d), f| (a + f.additions(), d + f.deletions()));
        let first = g.tests_overview.split(". ").next().unwrap_or("").trim().trim_end_matches('.').to_owned();
        let what = if first.is_empty() {
            plural(g.tests.len(), "test file", "test files")
        } else {
            format!("{}. {first}.", plural(g.tests.len(), "test file", "test files"))
        };
        then.push(stop_row(format!("review/plan/{}", n + 1), &kinds::KIND_TEST, "Tests", md(&what, SMALL, m.fg_muted).w_full(), stats(a, d), Stop::Card(n + 1), k));
    }
    if let Some(w) = g.whiteboard.as_ref().filter(|w| !w.quiz.is_empty()) {
        let sc = whiteboard::quiz_score(w, &r.quiz_answers);
        let mut kinds_ = Vec::new();
        for q in &w.quiz {
            let l = match q.kind {
                crate::guide::QuizKind::Why | crate::guide::QuizKind::Tradeoff => "why it works this way",
                crate::guide::QuizKind::Fails | crate::guide::QuizKind::Attack => "where it fails",
                crate::guide::QuizKind::Behaviour => "what it does",
            };
            if !kinds_.contains(&l) {
                kinds_.push(l);
            }
        }
        let last = kinds_.pop().unwrap_or("what it does");
        let on = if kinds_.is_empty() { last.to_owned() } else { format!("{} and {last}", kinds_.join(", ")) };
        let defend = pressable(
            row()
                .key("review/plan/defend")
                .role("button")
                .label("Defend it")
                .w_full()
                .px(20.0)
                .py(PLAN_ROW_PY)
                .gap(14.0)
                .items_start()
                .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
                .child(row().h(20.0).center_y().child(rune::icon(&SWORDS, 15.0).color(m.fg_muted)))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text("Defend it").font(PLAN_TITLE).color(m.fg))
                        .child(text(format!("{} on {on}.", plural(sc.total, "question", "questions"))).font(SMALL).color(m.fg_muted).wrap()),
                )
                .child(row().h(20.0).center_y().child(text(format!("{}/{}", sc.answered, sc.total)).font(ty::META).color(m.fg_muted)))
                .on_press(|s: &mut State| whiteboard::open_quiz(s)),
            k,
        );
        then.push(defend);
    }
    if !then.is_empty() {
        c = c.child(group_head("Then", "so nothing is skipped"));
        for t in then {
            c = c.child(t);
        }
    }
    c
}

/// "Left out of what was sent": a real guide's noise and generated files, by
/// name. Not a stop: the guide never saw them, and Diff shows their lines.
fn skipped_row(r: &Review) -> Option<El> {
    let skipped = &r.real.as_ref()?.skipped;
    if skipped.is_empty() {
        return None;
    }
    let m = colors();
    let names: Vec<&str> = skipped.iter().map(|p| p.rsplit('/').next().unwrap_or(p)).collect();
    let shown = if names.len() > 4 { format!("{}, and {} more", names[..3].join(", "), names.len() - 3) } else { names.join(", ") };
    let (a, d) = skipped.iter().filter_map(|p| r.file(p)).fold((0, 0), |(a, d), f| (a + f.additions(), d + f.deletions()));
    let mut counts = row().gap(6.0);
    if a > 0 {
        counts = counts.child(text(format!("+{a}")).font(ty::META_MONO).color(m.fg_faint));
    }
    if d > 0 {
        counts = counts.child(text(format!("−{d}")).font(ty::META_MONO).color(m.fg_faint));
    }
    Some(
        row()
            .key("review/plan/skipped")
            .w_full()
            .px(20.0)
            .py(PLAN_ROW_PY)
            .gap(14.0)
            .items_start()
            .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
            .child(row().h(20.0).center_y().child(rune::icon(&kinds::KIND_GENERATED, 15.0).color(m.fg_faint)))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text("Left out of what was sent").font(PLAN_TITLE).color(m.fg_muted))
                    .child(
                        text(format!("{}: {shown}. Noise and generated files, never sent to the guide.", plural(skipped.len(), "file", "files")))
                            .font(SMALL)
                            .color(m.fg_muted)
                            .wrap(),
                    ),
            )
            .child(row().h(20.0).center_y().child(counts)),
    )
}

fn group_head(title: &str, hint: &str) -> El {
    let m = colors();
    row()
        .w_full()
        .h(28.0)
        .px(20.0)
        .center_y()
        .fill(m.pane)
        .border_sides([1.0, 0.0, 1.0, 0.0], m.border)
        .child(ui::eyebrow(title))
        .child(spacer())
        .child(text(hint.to_owned()).font(ty::META).color(m.fg_faint))
}

fn stats(a: usize, d: usize) -> El {
    let m = colors();
    let mut r = row().gap(6.0);
    if a > 0 {
        r = r.child(text(format!("+{a}")).font(ty::META_MONO).color(m.success));
    }
    if d > 0 {
        r = r.child(text(format!("−{d}")).font(ty::META_MONO).color(m.danger));
    }
    r
}

/// "From your last review · 2 days ago · 6 to settle: 3 on lines, … 0/6 settled ›".
fn last_review_row(r: &Review, k: &Kit) -> Option<El> {
    if r.carry_over.is_empty() {
        return None;
    }
    let m = colors();
    let total = r.carry_over.len();
    let settled = r.carry_over.iter().filter(|e| e.decision != CarryDecision::Pending).count();
    let pending: Vec<_> = r.carry_over.iter().filter(|e| e.decision == CarryDecision::Pending).collect();
    let gone = pending.iter().filter(|e| e.status == CarryStatus::Gone).count();
    let here: Vec<_> = pending.iter().filter(|e| e.status != CarryStatus::Gone).collect();
    let on_lines = here.iter().filter(|e| e.on_lines()).count();
    let on_chapters = here.iter().filter(|e| matches!(e.place, crate::guide::CarryPlace::Chapter(_))).count();
    let general = here.len() - on_lines - on_chapters;
    let what = if pending.is_empty() {
        "Every comment is settled.".to_owned()
    } else {
        let mut parts = Vec::new();
        // One line in the plan: "6 to settle: 3 on lines, 1 on a chapter, 1 general, 1 gone from the diff."
        if on_lines > 0 {
            parts.push(format!("{on_lines} on lines"));
        }
        if on_chapters > 0 {
            parts.push(plural(on_chapters, "on a chapter", "on chapters"));
        }
        if general > 0 {
            parts.push(format!("{general} general"));
        }
        if gone > 0 {
            parts.push(format!("{gone} gone from the diff"));
        }
        format!("{} to settle: {}.", pending.len(), parts.join(", "))
    };
    let heading = super::memory::heading(r);
    let unsent = heading != "From your last review";
    Some(pressable(
        row()
            .key("review/plan/last-review")
            .role("button")
            .label(heading)
            .w_full()
            .px(20.0)
            .py(PLAN_ROW_PY)
            .gap(14.0)
            .items_start()
            .child(row().h(20.0).center_y().child(rune::icon(&icons::HISTORY, 15.0).color(m.fg_muted)))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(text(heading).font(PLAN_TITLE).color(m.fg))
                            .child(text(if unsent { String::new() } else { r.round_at.clone() }).font(ty::META).color(m.fg_muted)),
                    )
                    .child(text(what).font(SMALL).color(m.fg_muted).wrap()),
            )
            .child(
                row()
                    .h(20.0)
                    .gap(8.0)
                    .center_y()
                    .child(text(format!("{settled}/{total} settled")).font(ty::META).color(m.fg_muted))
                    .child(rune::icon(&icons::CHEVRON_RIGHT, 13.0).color(m.fg_muted)),
            )
            .on_press(|s: &mut State| frame::show_tab(s, LeftTab::LastReview)),
        k,
    ))
}

/// One chapter in the plan: number, title, door and blast radius, how many
/// screens, files and lines, the pins, and for a one-way door its three acts.
fn chapter_row(s: &State, r: &Review, g: &Guide, ci: usize, k: &Kit) -> El {
    let m = colors();
    let sec = &g.sections[ci];
    let reviewed = r.reviewed.get(ci).copied().unwrap_or(false);
    let one_way = frame::door_of(g, ci) == Some(DoorKind::OneWay);
    let acts = frame::acts_of(g, ci);
    let files: Vec<&FileDiff> = sec.diffs.iter().filter_map(|d| r.file(&d.file)).collect();
    let (a, d) = files.iter().fold((0, 0), |(a, d), f| (a + f.additions(), d + f.deletions()));

    let mut tags = row().gap(8.0).center_y().flex_wrap();
    if let Some(door) = sec.door.as_ref() {
        tags = tags.child(chapters::door_badge(door.kind, k));
        if !door.blast_radius.is_empty() {
            tags = tags.child(chapters::blast_badge(&door.blast_radius, true, k));
        }
    } else if r.real.is_some() {
        tags = tags.child(chapters::unclassified_badge(k).key(format!("review/plan/{ci}/unclassified")));
    }
    let mut meta = vec![plural(acts, "screen", "screens")];
    // Only a chapter that reads from pseudocode and decisions folds its code;
    // a local review's guide has neither, so its code is open.
    if frame::skims(g, ci) && !r.code_shown.contains(&ci) {
        meta.push("code folded".into());
    }
    if ci + 1 == g.sections.len() && sec.door.is_none() {
        meta.clear();
        meta.push("1 screen".into());
    }
    // A chapter without a door call says what it is for instead (F: "typing glue for chapter 01's emit").
    if let Some(role) = sec.role.as_ref().filter(|r| sec.door.is_none() && !r.is_empty()) {
        meta.push(role.replace('`', ""));
    }
    meta.push(plural(sec.diffs.len(), "file", "files"));
    tags = tags.child(text(meta.join(" · ")).font(ty::META).color(m.fg_muted)).child(stats(a, d));

    let title = text(sec.title.clone()).font(PLAN_TITLE).color(if reviewed { m.fg_muted } else { m.fg }).wrap();
    let mut body = col().grow(1.0).min_w(0.0).gap(6.0).child(title).child(tags);
    if one_way {
        if let Some(door) = sec.door.as_ref().filter(|d| !d.reason.is_empty()) {
            body = body.child(md(&door.reason, SMALL, m.fg_muted).w_full());
        }
        if acts > 1 {
            body = body.child(act_chips(s, r, g, ci, k));
        }
    }
    if let Some(p) = pins_line(r, g, ci, k) {
        body = body.child(p);
    }

    let open = row()
        .key(format!("review/plan/{ci}/open"))
        .role("button")
        .label(format!("Open chapter {:02}: {}", ci + 1, sec.title))
        .grow(1.0)
        .min_w(0.0)
        .gap(14.0)
        .items_start()
        .child(row().h(20.0).w(22.0).center_y().child(text(format!("{:02}", ci + 1)).font(ty::META_MONO).color(m.fg_muted)))
        .child(body)
        .on_press(move |s: &mut State| frame::go_stop(s, Stop::Card(ci)));
    // A bare box in a fixed trailing column (its name stays for screen readers).
    // A one-way door is ticked in the chapter, once it has been read: from here
    // it can only be unticked (guided-review keeps the tick on the open card).
    let gated = one_way && !reviewed && !opened(s, ci);
    let mut tick = Checkbox::new(reviewed).label(format!("Chapter {:02} reviewed", ci + 1)).hide_label().disabled(gated);
    if !gated {
        tick = tick.on_toggle(move |s: &mut State| chapters::toggle_reviewed(s, ci));
    }
    let mut tick = tick.build(k).key(format!("review/plan/{ci}/reviewed"));
    if gated {
        tick = tick.help("A one-way door is ticked in the chapter, after you read it");
    }
    let mut row_ = row()
        .key(format!("review/plan/{ci}"))
        .w_full()
        .pl(18.0)
        .pr(20.0)
        .py(CHAPTER_ROW_PY)
        .gap(12.0)
        .items_start()
        .border_sides([0.0, 0.0, 1.0, 2.0], m.border)
        .hover_fill(m.hover)
        .child(keyable(open, k))
        .child(row().w(20.0).h(20.0).center().child(tick));
    if one_way && !reviewed {
        row_ = row_.fill(tint(m.surface, m.danger, 0.05)).border_sides([0.0, 0.0, 1.0, 2.0], m.border);
        row_ = row().w_full().items_stretch().child(el().w(2.0).fill(m.danger)).child(row_.pl(16.0).border_sides([0.0, 0.0, 1.0, 0.0], m.border).grow(1.0).min_w(0.0));
    } else {
        row_ = row_.border_sides([0.0, 0.0, 1.0, 0.0], m.border).pl(20.0);
    }
    row_
}

/// The reader has had chapter `ci` on show (any of its screens).
fn opened(s: &State, ci: usize) -> bool {
    s.review_ui.frame.acts.contains_key(&ci)
}

/// "1 Understand › 2 Read the code in full › 3 Explain it 2 answers": jump to an act.
fn act_chips(s: &State, r: &Review, g: &Guide, ci: usize, k: &Kit) -> El {
    let m = colors();
    let acts = frame::acts_of(g, ci);
    let answers = g.sections[ci].deep_read.as_ref().map_or(0, |d| d.prompts.len());
    let answered = r.attempts.get(&ci).map_or(0, |v| v.iter().filter(|a| !a.is_empty()).count());
    let _ = s;
    let mut out = row().gap(6.0).center_y().flex_wrap();
    for a in 0..acts {
        if a > 0 {
            out = out.child(rune::icon(&icons::CHEVRON_RIGHT, 11.0).color(m.fg_faint));
        }
        let (label_, meta) = match a {
            UNDERSTAND => ("Understand", String::new()),
            READ => ("Read the code", "in full".to_owned()),
            EXPLAIN => ("Explain it", if answered > 0 { format!("{answered}/{answers}") } else { plural(answers, "answer", "answers") }),
            _ => ("", String::new()),
        };
        let mut c = row()
            .key(format!("review/plan/{ci}/act/{a}"))
            .role("button")
            .label(format!("Open {label_}"))
            .h(26.0)
            .pl(4.0)
            .pr(10.0)
            .gap(6.0)
            .center_y()
            .radius(13.0)
            .border(1.0, m.border)
            .fill(m.bg)
            .child(
                row()
                    .size(18.0, 18.0)
                    .radius(9.0)
                    .fill(m.muted)
                    .center()
                    .child(text((a + 1).to_string()).font(ty::META.lh(14.0)).color(m.fg)),
            )
            .child(text(label_).font(ty::LABEL_MEDIUM).color(m.fg));
        if !meta.is_empty() {
            c = c.child(text(meta).font(ty::META).color(m.fg_muted));
        }
        out = out.child(pressable(c.on_press(move |s: &mut State| frame::go(s, Stop::Card(ci), a)), k));
    }
    out
}

/// The chapter's pins in one line, loudest first: plan deviations, then the
/// decisions nobody made, then the last review (its severity when blocking).
fn pins_line(r: &Review, g: &Guide, ci: usize, k: &Kit) -> Option<El> {
    let pins = chapters::pins(r, g, ci);
    if pins.is_empty() {
        return None;
    }
    let m = colors();
    let mut out = row().gap(8.0).center_y().flex_wrap().child(rune::icon(&chapters::PIN, 12.0).color(m.fg_faint));
    let deviations = pins.iter().filter(|p| matches!(p, chapters::Pin::Deviation(_))).count();
    if deviations > 0 {
        out = out.child(Badge::new("Not what you planned").variant(BadgeVariant::Warning).build(k));
    }
    for p in pins.iter().filter(|p| matches!(p, chapters::Pin::Decision(_))) {
        out = out.child(
            row().gap(6.0).center_y().child(chapters::pin_badge(r, g, p, k)).child(text(chapters::pin_title(r, g, p)).font(SMALL).color(m.fg_muted).nowrap()),
        );
    }
    let carried: Vec<&crate::guide::CarryEntry> = pins
        .iter()
        .filter_map(|p| match p {
            chapters::Pin::Carry(id) => r.carry_over.iter().find(|e| e.id == *id),
            _ => None,
        })
        .collect();
    if !carried.is_empty() {
        let from = if carried.len() == 1 { "from last review".to_owned() } else { format!("{} from last review", carried.len()) };
        let mut c = row().gap(6.0).center_y();
        if let Some(blocking) = carried.iter().find(|e| e.severity == crate::guide::Severity::Blocking) {
            c = c.child(chapters::pin_badge(r, g, &chapters::Pin::Carry(blocking.id), k));
        } else {
            c = c.child(rune::icon(&icons::HISTORY, 12.0).color(m.fg_muted));
        }
        out = out.child(c.child(text(from).font(SMALL).color(m.fg_muted).nowrap()));
    }
    Some(out)
}

/// Everything else / Tests in the plan.
fn stop_row(key: String, icon: &'static rune::Icon, title: &str, what: El, stats_: El, stop: Stop, k: &Kit) -> El {
    let m = colors();
    pressable(
        row()
            .key(key)
            .role("button")
            .label(format!("Open {title}"))
            .w_full()
            .px(20.0)
            .py(PLAN_ROW_PY)
            .gap(14.0)
            .items_start()
            .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
            .child(row().h(20.0).center_y().child(rune::icon(icon, 15.0).color(m.fg_muted)))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(title.to_owned()).font(PLAN_TITLE).color(m.fg))
                    .child(what),
            )
            .child(row().h(20.0).center_y().child(stats_))
            .on_press(move |s: &mut State| frame::go_stop(s, stop)),
        k,
    )
}

// ---------------------------------------------------------------------------
// A real guide (scenes and tests): what `format::parse` makes of a harness's answer

/// The changed files of the sample: two chapters with doors, one without, one
/// file the guide missed, and two files left out of what was sent.
pub mod sample {
    use crate::guide::{DoorKind, RealGuide, Review, ReviewStatus, ReviewTarget, StackLayer};
    use crate::jobs::Revision;
    use crate::state::{FileDiff, Route, State};

    pub const TOKEN: &str = "src/auth/token.rs";
    pub const SESSION: &str = "src/auth/session.rs";
    pub const LOG: &str = "src/log.rs";
    pub const ROUTES: &str = "src/api/routes.rs";
    pub const LOCK: &str = "Cargo.lock";
    pub const BUNDLE: &str = "web/app.min.js";

    pub fn files() -> Vec<FileDiff> {
        vec![
            FileDiff::new(TOKEN, "@@ -1,3 +1,5 @@\n pub fn ttl() -> u64 {\n-    3600\n+    let ttl = config::ttl_secs();\n+    ttl.clamp(60, 86_400)\n }\n"),
            FileDiff::new(
                SESSION,
                "@@ -0,0 +1,7 @@\n+pub fn revoke_all(user: &User) {\n+    for session in sessions(user) {\n+        session.delete();\n+    }\n+    audit(\"sessions revoked\");\n+    notify(user);\n+}\n",
            ),
            FileDiff::new(LOG, "@@ -4,2 +4,3 @@\n pub fn audit(what: &str) {\n+    tracing::info!(what);\n }\n"),
            FileDiff::new(ROUTES, "@@ -10,2 +10,3 @@\n     .route(\"/login\", login)\n+    .route(\"/logout-all\", logout_all)\n }\n"),
            FileDiff::new(LOCK, "@@ -1,1 +1,1 @@\n-version = 3\n+version = 4\n"),
            FileDiff::new(BUNDLE, "@@ -1,1 +1,1 @@\n-a()\n+b()\n"),
        ]
    }

    /// The harness's answer: chapter 1 two-way, chapter 2 one-way with a written
    /// prompt, chapter 3 with no door call. `routes.rs` is in no chapter.
    pub const ANSWER: &str = r#"{
      "title": "Revoke every session when a password changes",
      "intent": "A changed password now signs the user out everywhere, and token lifetimes come from config.",
      "sections": [
        {
          "title": "Token lifetime comes from config",
          "overview": "The hard-coded hour becomes a configured value, clamped to a day.",
          "diffs": [{ "file": "src/auth/token.rs", "summary": "Reads the TTL from config." }],
          "door": { "kind": "two-way", "reason": "A config default, easy to change back.", "blastRadius": "Small", "ramifications": "Tokens live longer or shorter than intended." }
        },
        {
          "title": "Sessions are revoked on a password change",
          "overview": "Every session of the user is deleted, then the user is told.",
          "diffs": [{ "file": "src/auth/session.rs", "summary": "Adds revoke_all." }],
          "door": { "kind": "one-way", "reason": "Deleted sessions can't be restored.", "blastRadius": "Large", "ramifications": "Every signed-in device is signed out." },
          "deepRead": {
            "pseudocode": "for each session of user:  # new\n  delete it\naudit and notify",
            "callStack": [{ "fn": "POST /password", "file": "src/api/password.rs", "line": 12, "note": "After the new hash is saved." }, { "fn": "revoke_all", "file": "src/auth/session.rs", "line": 1, "note": "" }],
            "checks": [],
            "evidence": { "before": "Old sessions stayed signed in.", "after": "Every session is deleted.", "proof": "" },
            "prompts": [{ "question": "What happens to a session that is mid-request when revoke_all runs?", "answer": "It is deleted under the request: the next call with its cookie is refused, and the user has to sign in again.", "refs": [{ "file": "src/auth/session.rs", "start": 2, "end": 4 }] }]
          }
        },
        {
          "title": "Audit lines go to tracing",
          "overview": "The audit helper also logs through tracing.",
          "diffs": [{ "file": "src/log.rs", "summary": "Logs the audit line." }],
          "door": { "kind": "sideways", "reason": "", "blastRadius": "", "ramifications": "" }
        }
      ],
      "unplacedFiles": []
    }"#;

    /// Every changed path, and the ones left out of what was sent.
    pub fn changed() -> (Vec<String>, Vec<String>) {
        let all = files().into_iter().map(|f| f.path).collect();
        (all, vec![LOCK.to_owned(), BUNDLE.to_owned()])
    }

    /// A Ready review of a real guide on `target`, on Route::Review. A pull request gets `declared` as
    /// its Merge Danger door.
    pub fn ready(s: &mut State, target: ReviewTarget, declared: Option<DoorKind>) {
        let (changed, skipped) = changed();
        let sent: Vec<String> = changed.into_iter().filter(|p| !skipped.contains(p)).collect();
        let raw: serde_json::Value = serde_json::from_str(ANSWER).expect("the sample answer is JSON");
        let g = crate::guide::format::parse(
            Some(&raw),
            "",
            &sent,
            &skipped,
            crate::guide::TestsMode::Last,
        )
            .expect("the sample answer is a guide");
        let revision = match target {
            ReviewTarget::PullRequest(number) => Revision::PullRequest { number, head: "9f2c1ab".into() },
            ReviewTarget::Branch => Revision::Branch { name: "revoke-sessions".into(), head: "9f2c1ab".into() },
            ReviewTarget::LocalChanges => Revision::LocalChanges { hash: "4be1".into() },
        };
        let pr = matches!(target, ReviewTarget::PullRequest(_));
        // The header reads a pull request's branches from its stack; one layer draws no stack bar.
        let stack = match target {
            ReviewTarget::PullRequest(number) => Some(vec![StackLayer {
                number,
                title: g.title.clone(),
                head: "revoke-sessions".into(),
                base: "main".into(),
                one_way: g.sections.iter().any(|c| c.door.as_ref().is_some_and(|d| d.kind == DoorKind::OneWay)),
                reviewed: 0,
                chapters: g.sections.len(),
                posted: false,
            }]),
            _ => None,
        };
        let mut r = Review::new(target, files());
        r.stack = stack;
        r.status = ReviewStatus::Ready;
        r.engine = "Claude Code · sonnet".into();
        r.reviewed = vec![false; g.sections.len()];
        r.quiz_answers = vec![None; g.whiteboard.as_ref().map_or(0, |w| w.quiz.len())];
        r.guide = Some(g);
        r.real = Some(RealGuide {
            harness: slice_core::harness::Harness::Claude,
            model: Some("sonnet".into()),
            place: "This computer".into(),
            revision,
            skipped,
            declared: if pr { declared } else { None },
        });
        s.review = Some(r);
        s.route = Route::Review;
        s.review_ui.frame = Default::default();
    }
}

/// A pull request whose author declared a two-way door, where the guide found a one-way one.
pub fn scene_guide_doors(s: &mut State) {
    sample::ready(s, crate::guide::ReviewTarget::PullRequest(212), Some(DoorKind::TwoWay));
    // A compact window opens on the plan: show the briefing, where the doors are.
    frame::show_tab(s, LeftTab::Main);
}
