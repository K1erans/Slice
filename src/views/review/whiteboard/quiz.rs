//! "Defend it" (one question at a time, graded the moment you answer, with the
//! lines that prove it) and the misread confirm. Ported from
//! guided-review `src/web/Whiteboard.tsx` (`QuizDialog`) and `App.tsx`.
//!
//! OWNER: whiteboard/deep-read agent.

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit};

use super::atoms::*;
use super::{reveal, whiteboard_of};
use crate::guide::{QuizKind, Whiteboard};
use crate::icons;
use crate::state::*;
use crate::theme::{primary_kit, colors, size, ty};
use crate::ui;

/// Quiz progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuizScore {
    pub answered: usize,
    pub correct: usize,
    pub total: usize,
}

pub fn quiz_score(w: &Whiteboard, answers: &[Option<usize>]) -> QuizScore {
    let mut sc = QuizScore { answered: 0, correct: 0, total: w.quiz.len() };
    for (i, q) in w.quiz.iter().enumerate() {
        if let Some(a) = answers.get(i).copied().flatten() {
            sc.answered += 1;
            if a == q.answer {
                sc.correct += 1;
            }
        }
    }
    sc
}

/// The web's KIND_LABEL.
fn kind_label(k: QuizKind) -> &'static str {
    match k {
        QuizKind::Why => "Why this",
        QuizKind::Tradeoff => "Why this, not that",
        QuizKind::Fails => "Where it fails",
        QuizKind::Attack => "Misuse",
        QuizKind::Behaviour => "Behaviour",
    }
}

fn answer(s: &mut State, q: usize, choice: usize) {
    let Some(r) = s.review.as_mut() else { return };
    let len = r.guide.as_ref().and_then(|g| g.whiteboard.as_ref()).map_or(0, |w| w.quiz.len());
    if r.quiz_answers.len() < len {
        r.quiz_answers.resize(len, None);
    }
    if let Some(slot) = r.quiz_answers.get_mut(q) {
        if slot.is_none() {
            *slot = Some(choice);
        }
    }
}

fn reset(s: &mut State) {
    if let Some(r) = s.review.as_mut() {
        for a in &mut r.quiz_answers {
            *a = None;
        }
    }
    s.review_ui.whiteboard.quiz_at = 0;
}

fn close(s: &mut State) {
    s.review_ui.whiteboard.quiz_open = false;
}

/// Ref chips inside the dialog: close it, then reveal.
fn dialog_refs(key: &str, refs: &[crate::guide::CodeRef]) -> El {
    let m = colors();
    if refs.is_empty() {
        return text("no code linked").font(ty::META).color(m.fg_faint);
    }
    let mut r = row().gap(4.0).flex_wrap().min_w(0.0);
    for (n, cr) in refs.iter().enumerate() {
        let c = cr.clone();
        r = r.child(chip(format!("{key}/ref/{n}"), short_ref(cr), cr.label(), move |s: &mut State, tx: &mut Tx| {
            close(s);
            reveal(s, &c, tx);
        }));
    }
    r
}

pub(super) fn quiz_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let ui = &s.review_ui.whiteboard;
    if !ui.quiz_open {
        return;
    }
    let Some(w) = whiteboard_of(s) else { return };
    let Some(review) = s.review.as_ref() else { return };
    if w.quiz.is_empty() {
        return;
    }
    let m = colors();
    let ck = primary_kit(k);
    let sc = quiz_score(w, &review.quiz_answers);
    let at = ui.quiz_at.min(w.quiz.len());

    if at >= w.quiz.len() {
        // Summary.
        let mut list = col().key("review/wb/quiz/summary").w_full().gap(8.0);
        for (i, q) in w.quiz.iter().enumerate() {
            let right = review.quiz_answers.get(i).copied().flatten() == Some(q.answer);
            let (ic, c) = if right { (&icons::CHECK, m.success) } else { (&icons::X, m.danger) };
            let mut body = col().grow(1.0).min_w(0.0).gap(2.0).child(md(&q.question, ty::LABEL, m.fg).w_full());
            if !right {
                body = body.child(
                    Rich::new().push("Answer: ", m.fg_muted, None).push(&q.options[q.answer], m.fg_muted, None).build(ty::LABEL).w_full(),
                );
            }
            let mut item = row()
                .key(format!("review/wb/quiz/summary/{i}"))
                .w_full()
                .gap(12.0)
                .items_start()
                .px(12.0)
                .py(8.0)
                .radius(size::RADIUS_MD)
                .border(1.0, m.border)
                .child(row().h(20.0).center().child(row().size(16.0, 16.0).radius(8.0).fill(c.alpha(0.18)).center().child(rune::icon(ic, 10.0).color(c))))
                .child(body);
            if !right {
                item = item.child(dialog_refs(&format!("review/wb/quiz/summary/{i}"), &q.refs));
            }
            list = list.child(item);
        }
        let footer = row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                Button::new("Start over")
                    .variant(ButtonVariant::GhostMuted)
                    .on_press(reset)
                    .build(k)
                    .key("review/wb/quiz/reset"),
            )
            .child(spacer())
            .child(
                Button::new("Done")
                    .variant(ButtonVariant::Contrast)
                    .on_press(close)
                    .build(&ck)
                    .key("review/wb/quiz/done"),
            );
        Dialog::new("review/wb/quiz", format!("You defended {} of {}", sc.correct, sc.total))
            .description("Each question was graded against the code. Re-read the lines behind any you missed.")
            .width(640.0)
            .fit()
            .body_padded(true)
            .body_scrollable(true)
            .open(true)
            .on_close(close)
            .child(list)
            .footer(footer)
            .build(k, layer);
        return;
    }

    let q = &w.quiz[at];
    let chosen = review.quiz_answers.get(at).copied().flatten();
    let answered = chosen.is_some();
    let mut options = col().key(format!("review/wb/quiz/{at}/options")).w_full().gap(8.0).mt(16.0);
    for i in shuffled_order(&q.question, q.options.len()) {
        options = options.child(option_row(
            format!("review/wb/quiz/{at}/option/{i}"),
            &q.options[i],
            i == q.answer,
            chosen == Some(i),
            answered,
            ty::LABEL.lh(20.0),
            move |s: &mut State, _: &mut Tx| answer(s, at, i),
        ));
    }
    let mut body = col()
        .w_full()
        .child(md(&q.question, ty::QUESTION, m.fg).w_full().key(format!("review/wb/quiz/{at}/question")))
        .child(options);
    if let Some(c) = chosen {
        let right = c == q.answer;
        let tone = if right { m.success } else { m.danger };
        // A filled block, no border: the chosen option already carries the red or green ring.
        let mut fb = col()
            .key(format!("review/wb/quiz/{at}/feedback"))
            .w_full()
            .mt(16.0)
            .px(12.0)
            .py(12.0)
            .gap(4.0)
            .radius(size::RADIUS_MD)
            .fill(m.bg)
            .child(text(if right { "Solid." } else { "Not quite." }).font(ty::LABEL_MEDIUM).color(tone));
        if !q.explanation.is_empty() {
            fb = fb.child(md(&q.explanation, ty::LABEL, m.fg_muted).w_full());
        }
        fb = fb.child(
            row()
                .mt(4.0)
                .gap(8.0)
                .center_y()
                .child(text(if right { "In the code:" } else { "Re-read:" }).font(ty::META).color(m.fg_faint))
                .child(dialog_refs(&format!("review/wb/quiz/{at}"), &q.refs)),
        );
        body = body.child(fb);
    }

    // The running score on the left (Whiteboard.tsx); Start over is on the summary only.
    let mut footer = row().w_full().gap(8.0).center_y();
    if sc.answered > 0 {
        footer = footer.child(
            text(format!("{} right so far", sc.correct)).key("review/wb/quiz/score").font(ty::META_MONO).color(m.fg_faint),
        );
    }
    footer = footer.child(spacer());
    if at > 0 {
        footer = footer.child(
            Button::new("Back")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| s.review_ui.whiteboard.quiz_at = s.review_ui.whiteboard.quiz_at.saturating_sub(1))
                .build(k)
                .key("review/wb/quiz/back"),
        );
    }
    footer = footer.child(
        ui::primary_when_actionable(
            Button::new(if at + 1 < w.quiz.len() { "Next question" } else { "See how you did" })
                .disabled(!answered)
                .on_press(|s: &mut State| s.review_ui.whiteboard.quiz_at += 1),
            answered,
            k,
        )
        .key("review/wb/quiz/next"),
    );

    Dialog::new("review/wb/quiz", "Defend it")
        .description(format!("Question {} of {} · {}", at + 1, w.quiz.len(), kind_label(q.kind)))
        .width(640.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .open(true)
        .on_close(close)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

pub(super) fn misread_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(i) = s.review_ui.whiteboard.misread_confirm else { return };
    let Some(g) = s.review.as_ref().and_then(|r| r.guide.as_ref()) else { return };
    let Some(sec) = g.sections.get(i) else { return };
    let m = colors();
    let actions = row()
        .w_full()
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Mark reviewed anyway")
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut State| mark_reviewed_anyway(s, i))
                .build(k)
                .key("review/wb/misread/anyway"),
        )
        .child(
            Button::new("Re-read and try again")
                .variant(ButtonVariant::Contrast)
                .on_press(move |s: &mut State, tx: &mut Tx| reread(s, i, tx))
                .build(&primary_kit(k))
                .key("review/wb/misread/reread"),
        );
    Dialog::new("review/wb/misread", "Your explanation doesn’t match the code yet")
        .description(format!(
            "Jev says your answer on “{}” contradicts what its code does. It’s a one-way door: hard to undo once merged.",
            sec.title
        ))
        .width(540.0)
        .fit()
        .body_padded(true)
        .open(true)
        .on_close(|s: &mut State| {
            s.review_ui.whiteboard.misread_confirm = None;
            s.review_ui.chapters.advance_after_confirm = None;
        })
        .child(
            text("Re-read the lines the guide’s answer points at and try again, or mark it reviewed anyway. Either way, your answer and Jev’s verdict go to the agent.")
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap(),
        )
        .footer(actions)
        .build(k, layer);
}

/// "Mark reviewed anyway": `reviewed[chapter] = true`. When the confirm came
/// from "Reviewed & next", it carries on to the next stop as that button would.
pub(super) fn mark_reviewed_anyway(s: &mut State, chapter: usize) {
    s.review_ui.whiteboard.misread_confirm = None;
    let advance = s.review_ui.chapters.advance_after_confirm.take() == Some(chapter);
    if let Some(r) = s.review.as_mut() {
        if r.reviewed.len() <= chapter {
            r.reviewed.resize(chapter + 1, false);
        }
        r.reviewed[chapter] = true;
    }
    if advance {
        crate::views::review::chapters::move_on_from(s, chapter);
    }
}

/// "Re-read and try again": open the lines the contradicted answer's guide
/// answer points at (which also unlocks the second try).
fn reread(s: &mut State, chapter: usize, tx: &mut Tx) {
    s.review_ui.whiteboard.misread_confirm = None;
    s.review_ui.chapters.advance_after_confirm = None;
    let target = s.review.as_ref().and_then(|r| {
        let prompts = &r.guide.as_ref()?.sections.get(chapter)?.deep_read.as_ref()?.prompts;
        let attempts = r.attempts.get(&chapter)?;
        let p = attempts.iter().position(|a| a.last().and_then(|x| x.verdict) == Some(crate::guide::JevVerdict::Contradicts))?;
        prompts.get(p)?.refs.first().cloned()
    });
    if let Some(cr) = target {
        reveal(s, &cr, tx);
    }
}

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime};

    use super::*;

    fn app() -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
        rt.update(|s, _| super::super::scene_quiz(s));
        for _ in 0..12 {
            rt.frame(1.0 / 60.0);
        }
        rt
    }

    #[test]
    fn a_question_screen_shows_the_score_not_start_over() {
        let mut rt = app();
        assert_eq!(rt.state.review_ui.whiteboard.quiz_at, 0);
        assert!(rt.find("review/wb/quiz/score").is_none(), "no score before an answer");
        rt.click("review/wb/quiz/0/option/0");
        for _ in 0..6 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("review/wb/quiz/score").is_some(), "“N right so far”");
        assert!(rt.find("review/wb/quiz/reset").is_none(), "Start over is on the summary only");
    }
}
