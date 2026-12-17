//! Read by risk: the one-way deep read (call stack, evidence, pseudocode),
//! the two-way skim panel (code folded, "Read the code anyway"), the two-way
//! multiple-choice check and the one-way written prompts (with mock Jev).
//! Ported from guided-review `src/web/DeepRead.tsx` and `src/server/jev.ts`.
//!
//! Jev is a mock here: [`mock_grade`] grades an answer deterministically
//! against the guide's own answer, after a short fake delay. The delay is
//! resolved by [`poll`] (call it from `review::poll`) and, as a fallback, by
//! any handler in this file.
//!
//! OWNER: whiteboard/deep-read agent.

use std::collections::{BTreeMap, BTreeSet};
use std::thread::{self, JoinHandle};

use rune::{El, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ControlSize, Kit, Link, LinkUnderline, Spinner, TextArea};

use super::whiteboard::atoms::*;
use super::whiteboard::reveal;
use crate::guide::{
    Attempt, CallFrame, CodeRef, DeepRead, Door, DoorKind, JevVerdict, Provenance, Review, ReviewStatus, Section, WrittenPrompt,
};
use crate::icons;
use crate::jev::{self, Ask, Grade};
use crate::state::*;
use crate::theme::{colors, size, ty};

/// At most this many tries: the first, then one more after re-reading.
pub const MAX_ATTEMPTS: usize = 2;

/// Lucide `eye-off`.
static EYE_OFF: rune::Icon = rune::Icon {
    name: "slice-review-eye-off",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="M10.733 5.076a10.744 10.744 0 0 1 11.205 6.575 1 1 0 0 1 0 .696 10.747 10.747 0 0 1-1.444 2.49" /><path d="M14.084 14.158a3 3 0 0 1-4.242-4.242" /><path d="M17.479 17.499a10.75 10.75 0 0 1-15.417-5.151 1 1 0 0 1 0-.696 10.75 10.75 0 0 1 4.446-5.143" /><path d="m2 2 20 20" /></g>"#,
};
/// Fake Jev latency, in seconds.
pub const JEV_DELAY: f64 = 1.4;

/// A written answer waiting for its mock Jev verdict.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingGrade {
    pub chapter: usize,
    pub prompt: usize,
    pub attempt: usize,
    pub due: f64,
}

/// A real guide's written answer on its way to Jev and back.
pub struct Grading {
    pub chapter: usize,
    pub prompt: usize,
    pub attempt: usize,
    /// The answer sent: a grade lands only on the attempt that still says this.
    text: String,
    job: JoinHandle<Result<Grade, String>>,
}

#[derive(Default)]
pub struct DeepReadUi {
    /// Written-prompt drafts: (chapter, prompt) -> text.
    pub drafts: BTreeMap<(usize, usize), TextEdit>,
    /// Files opened from a ref chip (`whiteboard::reveal`): a second try at a
    /// written answer opens once one of the guide answer's files is here.
    pub opened: BTreeSet<String>,
    /// Answers Jev is "checking".
    pub pending: Vec<PendingGrade>,
    /// A real guide's answers Jev is grading, off the UI thread.
    pub grading: Vec<Grading>,
    /// A real grade that failed: (chapter, prompt, attempt) -> why, in a sentence.
    pub failed: BTreeMap<(usize, usize, usize), String>,
    /// Tests: the key and server a real grade uses instead of the keychain and `jev::BASE`.
    #[cfg(test)]
    pub jev_test: Option<(String, String)>,
}

// ---------------------------------------------------------------------------
// Model helpers

fn ready_review(s: &State) -> Option<&Review> {
    s.review.as_ref().filter(|r| r.status == ReviewStatus::Ready)
}

fn chapter(s: &State, i: usize) -> Option<(&Review, &Section, &DeepRead)> {
    let r = ready_review(s)?;
    let sec = r.guide.as_ref()?.sections.get(i)?;
    let dr = sec.deep_read.as_ref()?;
    Some((r, sec, dr))
}

fn door_kind(sec: &Section) -> Option<DoorKind> {
    sec.door.as_ref().map(|d| d.kind)
}

/// Jev's verdict, deterministically: an answer naming the key ideas of the
/// guide's answer matches; a very short one is generic; one naming some of
/// them partly matches; one naming none contradicts the code.
pub fn mock_grade(answer: &str, guide_answer: &str) -> JevVerdict {
    // Each group is one key idea; any of its words names it.
    const GROUPS: &[&[&str]] = &[
        &["lost", "gone", "deleted", "disappear", "vanish"],
        &["backfill"],
        &["drop"],
        &["idempot", "key", "dedup"],
        &["same amount", "genuine", "collapse", "share", "same key"],
        &["gap", "before", "after", "between", "order", "again"],
        &["ledger"],
        &["throw", "error", "emit"],
    ];
    let a = answer.to_lowercase();
    let g = guide_answer.to_lowercase();
    if a.split_whitespace().count() < 6 {
        return JevVerdict::Generic;
    }
    let relevant: Vec<&&[&str]> = GROUPS.iter().filter(|grp| grp.iter().any(|w| g.contains(w))).collect();
    let hits = relevant.iter().filter(|grp| grp.iter().any(|w| a.contains(w))).count();
    match hits {
        0 => JevVerdict::Contradicts,
        1 => JevVerdict::Partly,
        _ if hits * 2 >= relevant.len().min(4) => JevVerdict::Matches,
        _ => JevVerdict::Partly,
    }
}

/// The web's GRADE_TEXT: (label, badge, hint), and mock (match, specificity) scores.
fn grade_text(v: JevVerdict) -> (&'static str, BadgeVariant, &'static str, f32, f32) {
    match v {
        JevVerdict::Matches => (
            "Matches the code",
            BadgeVariant::Success,
            "Your explanation describes what this code does, and not what any code does.",
            0.94,
            0.88,
        ),
        JevVerdict::Generic => (
            "True but generic",
            BadgeVariant::Warning,
            "It would describe other code in this change just as well. Say what this code does specifically.",
            0.81,
            0.04,
        ),
        JevVerdict::Partly => (
            "Partly matches",
            BadgeVariant::Warning,
            "Some of it fits the code. Compare with the guide’s answer and the lines it points at.",
            0.58,
            0.41,
        ),
        JevVerdict::Contradicts => (
            "Doesn’t match the code",
            BadgeVariant::Danger,
            "The code doesn’t do what you describe. Re-read the lines below the guide’s answer.",
            0.12,
            -0.05,
        ),
    }
}

/// Jev's scores as the web shows them: "Jev · match 0.94 · specific +0.88".
fn score_text(matched: f32, specific: f32) -> String {
    format!("Jev · match {matched:.2} · specific {}{specific:.2}", if specific >= 0.0 { "+" } else { "" })
}

/// The latest try contradicts the code or is generic: one more try is offered.
pub fn needs_retry(attempts: &[Attempt]) -> bool {
    matches!(attempts.last().and_then(|a| a.verdict), Some(JevVerdict::Contradicts | JevVerdict::Generic))
}

/// Resolve every pending grade due by `now`, and every real grade Jev has
/// answered. Returns true if any changed.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let graded = poll_real(s, now, tx);
    poll_mock(s, now, tx) || graded
}

fn poll_mock(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let (due, keep): (Vec<PendingGrade>, Vec<PendingGrade>) = s.review_ui.deep.pending.drain(..).partition(|p| p.due <= now);
    s.review_ui.deep.pending = keep;
    if due.is_empty() {
        return false;
    }
    let Some(r) = s.review.as_mut() else { return true };
    for p in due {
        let Some(answer) = r
            .guide
            .as_ref()
            .and_then(|g| g.sections.get(p.chapter))
            .and_then(|sec| sec.deep_read.as_ref())
            .and_then(|d| d.prompts.get(p.prompt))
            .map(|wp| wp.answer.clone())
        else {
            continue;
        };
        let Some(tries) = r.attempts.get_mut(&p.chapter).and_then(|v| v.get_mut(p.prompt)) else { continue };
        if let Some(a) = tries.get_mut(p.attempt) {
            a.verdict = Some(mock_grade(&a.text, &answer));
        }
        // Bring the verdict on screen: the second-try box when one opens, else the grade.
        let key = format!("review/dr/{}/written/{}", p.chapter, p.prompt);
        let retry = tries.len() < MAX_ATTEMPTS && needs_retry(tries);
        tx.scroll_into_view(if retry { format!("{key}/retry") } else { format!("{key}/attempt/{}/jev", p.attempt) });
    }
    true
}

/// Land each grade Jev has answered on its attempt, or its error beside it.
fn poll_real(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if s.review_ui.deep.grading.is_empty() {
        return false;
    }
    let (done, waiting): (Vec<Grading>, Vec<Grading>) = s.review_ui.deep.grading.drain(..).partition(|g| g.job.is_finished());
    s.review_ui.deep.grading = waiting;
    if !s.review_ui.deep.grading.is_empty() {
        tx.wake_at(now + 0.05);
    }
    if done.is_empty() {
        return false;
    }
    for g in done {
        let result = g.job.join().unwrap_or_else(|_| Err("Jev grading stopped.".into()));
        let Some(tries) = s.review.as_mut().and_then(|r| r.attempts.get_mut(&g.chapter)).and_then(|v| v.get_mut(g.prompt)) else {
            continue;
        };
        // A new review, or this answer was replaced since: the grade is for something no longer here.
        let Some(a) = tries.get_mut(g.attempt).filter(|a| a.text == g.text) else { continue };
        let key = format!("review/dr/{}/written/{}", g.chapter, g.prompt);
        match result {
            Ok(grade) => {
                a.verdict = Some(verdict_of(grade));
                let retry = tries.len() < MAX_ATTEMPTS && needs_retry(tries);
                tx.scroll_into_view(if retry { format!("{key}/retry") } else { format!("{key}/attempt/{}/jev", g.attempt) });
            }
            Err(e) => {
                s.review_ui.deep.failed.insert((g.chapter, g.prompt, g.attempt), e);
                tx.scroll_into_view(format!("{key}/attempt/{}/jev", g.attempt));
            }
        }
    }
    true
}

fn verdict_of(grade: Grade) -> JevVerdict {
    match grade {
        Grade::Match => JevVerdict::Matches,
        Grade::Partial => JevVerdict::Partly,
        Grade::Generic => JevVerdict::Generic,
        Grade::Miss => JevVerdict::Contradicts,
    }
}

/// Send attempt `attempt` of a real guide's prompt `p` to Jev, off the UI thread: the reviewer's
/// answer, the code its prompt points at, and a control from another changed file. Reading the
/// key can wait on a keyring prompt, so that happens off the UI thread too.
fn start_grade(s: &mut State, chapter: usize, p: usize, attempt: usize, tx: &mut Tx) {
    let Some(r) = s.review.as_ref() else { return };
    let Some(wp) = r.guide.as_ref().and_then(|g| g.sections.get(chapter)).and_then(|sec| sec.deep_read.as_ref()).and_then(|d| d.prompts.get(p))
    else {
        return;
    };
    let Some(text) = r.attempts.get(&chapter).and_then(|v| v.get(p)).and_then(|v| v.get(attempt)).map(|a| a.text.clone()) else { return };
    let skipped = r.real.as_ref().map_or(&[][..], |real| real.skipped.as_slice());
    let chapter_files: Vec<&str> = r.guide.as_ref().map_or_else(Vec::new, |g| g.sections[chapter].diffs.iter().map(|d| d.file.as_str()).collect());
    let (path, code) = code_for_refs(&r.files, &wp.refs).unwrap_or_default();
    let control = control_code(&r.files, &path, &chapter_files, skipped);
    let (question, expected) = (wp.question.clone(), wp.answer.clone());
    #[cfg(test)]
    let (key, base) = s.review_ui.deep.jev_test.clone().map_or((None, jev::BASE.to_owned()), |(k, b)| (Some(k), b));
    #[cfg(not(test))]
    let (key, base): (Option<String>, String) = (None, jev::BASE.to_owned());
    let answer = text.clone();
    let job = thread::spawn(move || {
        let key = key.or_else(jev::load_key).ok_or("Slice can’t find your Jev key. Connect Jev again in Settings.")?;
        let ask = Ask { question: &question, expected: &expected, answer: &answer, code: &code, control: &control };
        jev::grade(&key, &ask, &base)
    });
    let ui = &mut s.review_ui.deep;
    ui.failed.remove(&(chapter, p, attempt));
    ui.grading.push(Grading { chapter, prompt: p, attempt, text, job });
    tx.wake_at(tx.clock() + 0.05);
}

/// "Grade again" after a failed grade.
fn regrade(s: &mut State, chapter: usize, p: usize, attempt: usize, tx: &mut Tx) {
    if s.settings.guide.jev_key.is_some() && !grading(s, chapter, p, attempt) {
        start_grade(s, chapter, p, attempt, tx);
    }
}

fn grading(s: &State, chapter: usize, p: usize, attempt: usize) -> bool {
    s.review_ui.deep.grading.iter().any(|g| g.chapter == chapter && g.prompt == p && g.attempt == attempt)
}

/// The most code sent for one side of a grade.
const MAX_CODE: usize = 24_000;

/// A unified diff's hunks: (first new-side line, new-side line count, the hunk's lines).
fn hunks(unified: &str) -> Vec<(u32, u32, Vec<&str>)> {
    let mut out: Vec<(u32, u32, Vec<&str>)> = Vec::new();
    for l in unified.lines() {
        if let Some(rest) = l.strip_prefix("@@") {
            let plus = rest.split_whitespace().find(|t| t.starts_with('+')).unwrap_or("+1");
            let mut it = plus[1..].split(',');
            let start = it.next().and_then(|n| n.parse().ok()).unwrap_or(1);
            let count = it.next().and_then(|n| n.parse().ok()).unwrap_or(1);
            out.push((start, count, Vec::new()));
        } else if let Some(h) = out.last_mut()
            && !l.starts_with("+++")
            && !l.starts_with("---")
        {
            h.2.push(l);
        }
    }
    out
}

/// The new side of a hunk: added and unchanged lines, in order.
fn hunk_code(lines: &[&str]) -> String {
    let kept: Vec<&str> = lines.iter().filter(|l| !l.starts_with('-') && !l.starts_with('\\')).map(|l| l.get(1..).unwrap_or("")).collect();
    kept.join("\n")
}

fn capped(code: String) -> String {
    if code.chars().count() <= MAX_CODE { code } else { code.chars().take(MAX_CODE).collect() }
}

/// The code a written answer is about (the reference app's `codeForRefs`): the new side of every
/// hunk the first ref in the change touches. `None` when no ref touches a hunk.
pub(super) fn code_for_refs(files: &[FileDiff], refs: &[CodeRef]) -> Option<(String, String)> {
    refs.iter().find_map(|cr| {
        let file = files.iter().find(|f| f.path == cr.file)?;
        let touched: Vec<String> =
            hunks(&file.unified).iter().filter(|(start, count, _)| cr.start < start + count && cr.end >= *start).map(|h| hunk_code(&h.2)).collect();
        (!touched.is_empty()).then(|| (cr.file.clone(), capped(touched.join("\n\n"))))
    })
}

/// Code from the change the answer is not about (`controlCode`): the largest hunk of another file,
/// files outside the chapter first. Never a file left out of what was sent. Empty when there is none.
pub(super) fn control_code(files: &[FileDiff], target: &str, avoid: &[&str], skipped: &[String]) -> String {
    let others: Vec<&FileDiff> = files.iter().filter(|f| f.path != target && !skipped.contains(&f.path)).collect();
    let ordered = others.iter().filter(|f| !avoid.contains(&f.path.as_str())).chain(others.iter().filter(|f| avoid.contains(&f.path.as_str())));
    for f in ordered {
        let Some(biggest) = hunks(&f.unified).into_iter().max_by_key(|h| h.2.len()) else { continue };
        let code = hunk_code(&biggest.2);
        if code.trim().lines().count() >= 3 {
            return capped(code);
        }
    }
    String::new()
}

/// Answer a two-way chapter check (graded at once, can't be changed).
pub fn answer_check(s: &mut State, chapter: usize, q: usize, choice: usize) {
    let Some(r) = s.review.as_mut() else { return };
    let n = r
        .guide
        .as_ref()
        .and_then(|g| g.sections.get(chapter))
        .and_then(|sec| sec.deep_read.as_ref())
        .map_or(0, |d| d.checks.len());
    if q >= n {
        return;
    }
    let answers = r.check_answers.entry(chapter).or_insert_with(|| vec![None; n]);
    if answers.len() < n {
        answers.resize(n, None);
    }
    if answers[q].is_none() {
        answers[q] = Some(choice);
    }
}

/// Whether prompt `p` of `chapter` takes another answer now (first try, or a
/// second after a contradicting/generic verdict and re-reading its lines).
fn can_answer(s: &State, chapter: usize, p: usize, wp: &WrittenPrompt) -> (bool, bool) {
    let attempts = s
        .review
        .as_ref()
        .and_then(|r| r.attempts.get(&chapter))
        .and_then(|v| v.get(p))
        .map(|v| v.as_slice())
        .unwrap_or(&[]);
    if attempts.is_empty() {
        return (true, true);
    }
    let retry = attempts.len() < MAX_ATTEMPTS && needs_retry(attempts);
    let reread = wp.refs.iter().any(|r| s.review_ui.deep.opened.contains(&r.file));
    (retry, retry && reread)
}

/// Save the draft of prompt `p` as an attempt; with Jev on, grade it after [`JEV_DELAY`].
pub fn submit_attempt(s: &mut State, chapter: usize, p: usize, tx: &mut Tx) {
    poll(s, tx.clock(), tx);
    let Some(wp) = s
        .review
        .as_ref()
        .and_then(|r| r.guide.as_ref())
        .and_then(|g| g.sections.get(chapter))
        .and_then(|sec| sec.deep_read.as_ref())
        .and_then(|d| d.prompts.get(p))
        .cloned()
    else {
        return;
    };
    let n_prompts = s.review.as_ref().and_then(|r| r.guide.as_ref()).map_or(0, |g| {
        g.sections[chapter].deep_read.as_ref().map_or(0, |d| d.prompts.len())
    });
    if !can_answer(s, chapter, p, &wp).1 {
        return;
    }
    let draft = s.review_ui.deep.drafts.get(&(chapter, p)).map(|t| t.text.trim().to_owned()).unwrap_or_default();
    if draft.is_empty() {
        return;
    }
    let real = s.review.as_ref().is_some_and(|r| r.real.is_some());
    // The demo grades with its simulated Jev; a real guide with Jev when it is connected.
    let jev = !real && s.settings.guide.jev;
    let real_jev = real && s.settings.guide.jev_key.is_some();
    let Some(r) = s.review.as_mut() else { return };
    let per_prompt = r.attempts.entry(chapter).or_insert_with(|| vec![Vec::new(); n_prompts]);
    if per_prompt.len() < n_prompts {
        per_prompt.resize(n_prompts, Vec::new());
    }
    per_prompt[p].push(Attempt { text: draft, verdict: None });
    let attempt = per_prompt[p].len() - 1;
    s.review_ui.deep.drafts.remove(&(chapter, p));
    if jev {
        let due = tx.clock() + JEV_DELAY;
        s.review_ui.deep.pending.push(PendingGrade { chapter, prompt: p, attempt, due });
        tx.wake_at(due);
    }
    if real_jev {
        start_grade(s, chapter, p, attempt, tx);
    }
    // The locked answer and the guide's answer open where the box was.
    tx.scroll_into_view(format!("review/dr/{chapter}/written/{p}/attempt/{attempt}"));
}

/// New-side line numbers added by a unified diff.
fn added_lines(unified: &str) -> BTreeSet<u32> {
    let mut out = BTreeSet::new();
    let mut line = 0u32;
    for l in unified.lines() {
        if let Some(rest) = l.strip_prefix("@@") {
            // @@ -a,b +c,d @@
            if let Some(plus) = rest.split_whitespace().find(|t| t.starts_with('+')) {
                line = plus[1..].split(',').next().and_then(|n| n.parse().ok()).unwrap_or(1);
            }
        } else if l.starts_with("+++") || l.starts_with("---") {
        } else if l.starts_with('+') {
            out.insert(line);
            line += 1;
        } else if l.starts_with('-') || l.starts_with('\\') {
        } else {
            line += 1;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Pieces

/// A chapter's change as pseudocode: comments dimmed, `# new` / `# changed` /
/// `# removed` marks shown as tinted lines with a tag.
pub fn pseudocode(key: &str, src: &str, label_text: Option<&str>) -> Option<El> {
    if src.trim().is_empty() {
        return None;
    }
    let m = colors();
    let mut lines = col().w_full().min_w(0.0).py(6.0);
    for (n, line) in src.split('\n').enumerate() {
        let (body, mark) = split_marker(line);
        let (code, comment) = match body.find('#').or_else(|| body.find("//")) {
            Some(i) => (body[..i].to_owned(), body[i..].to_owned()),
            None => (body.clone(), String::new()),
        };
        let shown = if code.is_empty() && comment.is_empty() { " ".to_owned() } else { code };
        let mut content = rune::Span::new(0, shown.len()).color(m.fg);
        content.mono = true;
        let mut txt = shown.clone();
        let mut sp = vec![content];
        if !comment.is_empty() {
            let start = txt.len();
            txt.push_str(&comment);
            let mut c = rune::Span::new(start, txt.len()).color(m.fg_faint);
            c.mono = true;
            sp.push(c);
        }
        // Wrapped, as the web's `whitespace-pre-wrap`: no sideways scroll, so a
        // marked line's band and its tag span the whole block.
        let mut r = row()
            .key(format!("{key}/line/{n}"))
            .w_full()
            .min_h(20.0)
            .px(12.0)
            .gap(8.0)
            .items_start()
            .child(rune::rich(txt, sp).font(ty::MONO.lh(20.0)).wrap().grow(1.0).shrink().min_w(0.0));
        if let Some(mk) = mark {
            let c = match mk {
                "new" => m.success,
                "changed" => m.warning,
                _ => m.danger,
            };
            r = r.fill(crate::theme::tint(m.bg, c, 0.08)).border_sides([0.0, 0.0, 0.0, 2.0], c).child(
                row()
                    .key("tag")
                    .h(16.0)
                    .mt(2.0)
                    .px(4.0)
                    .radius(size::RADIUS_SM)
                    .fill(crate::theme::tint(m.bg, c, 0.16))
                    .center()
                    .child(text(mk).font(ty::META.lh(14.0)).color(c)),
            );
        }
        lines = lines.child(r);
    }
    let mut c = col().key(key.to_owned()).w_full().gap(6.0);
    if let Some(l) = label_text {
        c = c.child(label(l));
    }
    Some(
        c.child(
            col()
                .w_full()
                .min_w(0.0)
                .radius(size::RADIUS_MD)
                .border(1.0, m.border)
                .border_layout()
                .fill(m.bg)
                .clip_rounded(size::RADIUS_MD)
                .child(lines),
        ),
    )
}

/// A trailing `# new` / `# changed` / `# removed` (optionally `# new, note`):
/// (line without the mark, plus the note as a comment; the mark).
fn split_marker(line: &str) -> (String, Option<&'static str>) {
    let idx = line.rfind('#').map(|i| (i, 1)).or_else(|| line.rfind("//").map(|i| (i, 2)));
    if let Some((i, w)) = idx {
        let after = line[i + w..].trim_start();
        let lower = after.to_lowercase();
        for mk in ["new", "changed", "removed"] {
            if lower.starts_with(mk) && !lower[mk.len()..].starts_with(|c: char| c.is_alphanumeric()) {
                let note = after[mk.len()..].trim_start_matches([',', ':', ';']).trim();
                let mut body = line[..i].trim_end().to_owned();
                if !note.is_empty() {
                    body.push_str("  # ");
                    body.push_str(note);
                }
                return (body, Some(mk));
            }
        }
    }
    (line.to_owned(), None)
}

/// A deep-read panel: neutral border; a one-way (`deep`) one gets a danger stripe.
fn panel_frame(key: String, deep: bool, body: El) -> El {
    let m = colors();
    stripe_box(deep.then_some(m.danger), m.surface, size::RADIUS_LG, body.w_full().padding(16.0)).key(key)
}

/// Icon, title and helper text: the first line of every panel here.
fn panel_head(icon: &'static rune::Icon, tint: rune::Color, title: &str, help: &str) -> El {
    let m = colors();
    row()
        .w_full()
        .gap(8.0)
        .items_start()
        .child(row().h(20.0).center().child(rune::icon(icon, 16.0).color(tint)))
        .child(
            Rich::new()
                .push(title, m.fg, Some(500.0))
                .push("  ", m.fg, None)
                .push(help, m.fg_muted, None)
                .build(ty::LABEL)
                .grow(1.0)
                .shrink(),
        )
}

/// A numbered step title: "① Merge danger".
pub(super) fn step(n: usize, title: &str) -> El {
    let m = colors();
    row()
        .gap(8.0)
        .center_y()
        .child(
            row()
                .size(18.0, 18.0)
                .radius(9.0)
                .fill(m.muted)
                .center()
                .child(text(n.to_string()).font(ty::META.lh(14.0)).color(m.fg)),
        )
        .child(text(title.to_owned()).font(ty::LABEL_MEDIUM).color(m.fg))
}

fn danger_block(door: &Door, k: &Kit) -> El {
    let m = colors();
    let row_of = |dt: &str, dd: El| {
        row()
            .w_full()
            .gap(12.0)
            .items_start()
            .child(text(dt.to_owned()).font(SMALL).color(m.fg_muted).w(120.0))
            .child(col().grow(1.0).min_w(0.0).child(dd))
    };
    let mut c = col().w_full().gap(8.0).pl(28.0);
    if !door.reason.is_empty() {
        c = c.child(row_of("Why one-way", md(&door.reason, SMALL, m.fg_muted).w_full()));
    }
    if !door.blast_radius.is_empty() {
        c = c.child(row_of(
            "Blast radius",
            row().child(super::chapters::blast_badge(&door.blast_radius, false, k)),
        ));
    }
    if !door.ramifications.is_empty() {
        c = c.child(row_of("What could break", md(&door.ramifications, SMALL, m.fg_muted).w_full()));
    }
    c
}

fn call_stack(key: &str, review: &Review, frames: &[CallFrame], k: &Kit) -> El {
    let m = colors();
    let mut list = col().w_full().pl(28.0);
    let last = frames.len().saturating_sub(1);
    for (n, f) in frames.iter().enumerate() {
        let file = review.file(&f.file);
        let in_change = file.is_some();
        let changed_here = file.is_some_and(|fd| {
            let added = added_lines(&fd.unified);
            f.line > 0 && (f.line..f.line + 3).any(|l| added.contains(&l))
        });
        let node_c = if changed_here {
            m.danger
        } else if in_change {
            m.fg_muted
        } else {
            m.border_strong
        };
        let name = f.file.rsplit('/').next().unwrap_or(&f.file);
        let loc = if f.line > 0 { format!("{name}:{}", f.line) } else { name.to_owned() };
        let mut head = row()
            .w_full()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(text(f.func.clone()).font(ty::MONO.lh(20.0)).color(m.fg));
        head = head.child(if in_change {
            let cr = CodeRef { file: f.file.clone(), start: f.line.max(1), end: f.line.max(1) };
            let help = cr.label();
            chip(format!("{key}/frame/{n}/ref"), loc, help, move |s: &mut State, tx: &mut Tx| reveal(s, &cr, tx))
        } else {
            text(loc)
                .font(ty::META_MONO)
                .color(m.fg_muted)
                .help(format!("{} is not part of this change", f.file))
        });
        if changed_here {
            head = head.child(Badge::new("changed here").variant(BadgeVariant::Danger).build(k));
        }
        let mut body = col().grow(1.0).min_w(0.0).gap(2.0).pb(if n == last { 0.0 } else { 10.0 }).child(head);
        if !f.note.is_empty() {
            body = body.child(md(&f.note, SMALL, m.fg_muted).w_full());
        }
        let rail = col()
            .w(12.0)
            .h_full()
            .items_center()
            .child(row().h(20.0).center().child(rune::el().size(9.0, 9.0).radius(4.5).fill(node_c)))
            .child(rune::el().w(1.0).grow(1.0).fill(if n == last { m.surface } else { m.border }));
        let fr = row().key(format!("{key}/frame/{n}")).w_full().gap(12.0).items_stretch().child(rail).child(body);
        list = list.child(fr);
    }
    list
}

fn evidence_block(ev: &crate::guide::ChangeEvidence) -> El {
    let m = colors();
    let card = |l: &str, body: &str, stripe: rune::Color| {
        col().grow(1.0).w(0.0).min_w(0.0).child(stripe_box(
            Some(stripe),
            m.bg,
            size::RADIUS_MD,
            col()
                .padding(12.0)
                .gap(4.0)
                .child(label(l))
                .child(md(if body.is_empty() { "—" } else { body }, SMALL, m.fg).w_full()),
        ))
    };
    let mut c = col()
        .w_full()
        .gap(8.0)
        .pl(28.0)
        .child(row().w_full().gap(8.0).items_stretch().child(card("Before", &ev.before, m.border_strong)).child(card("After", &ev.after, m.success)));
    c = c.child(if ev.proof.is_empty() {
        row()
            .gap(6.0)
            .items_start()
            .child(row().h(20.0).center().child(rune::icon(&TRIANGLE_ALERT, 14.0).color(m.warning)))
            .child(
                text("No test in this change proves it. Take the behaviour on trust, or ask for one.")
                    .font(SMALL)
                    .color(m.fg)
                    .wrap()
                    .grow(1.0)
                    .shrink(),
            )
    } else {
        Rich::new().push("Proved by ", m.fg_muted, None).push(&ev.proof, m.fg, None).build(SMALL).w_full()
    });
    c
}

// ---------------------------------------------------------------------------
// Public views

/// One-way act 1, "Understand": the merge danger, how the code is reached and
/// the evidence, before any code.
pub fn understand(s: &State, chapter_i: usize, k: &Kit) -> Option<El> {
    let (review, sec, dr) = chapter(s, chapter_i)?;
    if door_kind(sec) != Some(DoorKind::OneWay) {
        return None;
    }
    let door = sec.door.as_ref()?;
    let m = colors();
    let key = format!("review/dr/{chapter_i}/deep");
    let mut n = 0;
    let mut next = || {
        n += 1;
        n
    };
    let mut p = col().gap(16.0).child(panel_head(
        &FOOTPRINTS,
        m.danger,
        "One-way door: read it properly",
        "Hard to undo, so this one gets the full read.",
    ));
    p = p.child(col().w_full().gap(8.0).child(step(next(), "Merge danger")).child(danger_block(door, k)));
    if !dr.call_stack.is_empty() {
        p = p.child(
            col()
                .key(format!("{key}/stack"))
                .w_full()
                .gap(8.0)
                .child(step(next(), "How this code is reached"))
                .child(call_stack(&key, review, &dr.call_stack, k)),
        );
    }
    if let Some(ev) = dr.evidence.as_ref().filter(|e| !e.before.is_empty() || !e.after.is_empty()) {
        p = p.child(col().key(format!("{key}/evidence")).w_full().gap(8.0).child(step(next(), "Evidence")).child(evidence_block(ev)));
    }
    p = p.child(
        text(if dr.prompts.is_empty() {
            "Now read the code with that map."
        } else {
            "Now read the code with that map, then explain it in your own words."
        })
        .key(format!("{key}/handoff"))
        .font(ty::META)
        .color(m.fg_faint)
        .wrap(),
    );
    Some(col().w_full().padding(20.0).child(panel_frame(key, true, p)))
}

/// One-way act 3, "Explain it": the written prompts, graded by Jev when it is on.
pub fn explain(s: &State, chapter_i: usize, k: &Kit) -> Option<El> {
    let (review, sec, dr) = chapter(s, chapter_i)?;
    if door_kind(sec) != Some(DoorKind::OneWay) || dr.prompts.is_empty() {
        return None;
    }
    Some(col().w_full().padding(20.0).child(written_prompts(s, review, chapter_i, dr, k)))
}

/// A two-way chapter reads from its skim panel ([`two_way_panel`]): the code
/// stays folded behind pseudocode and decisions. False when the guide has
/// neither for it (a local review's plain guide), so nothing may claim the
/// code is folded.
pub fn skims(s: &State, chapter_i: usize) -> bool {
    let Some(g) = ready_review(s).and_then(|r| r.guide.as_ref()) else { return false };
    g.sections
        .get(chapter_i)
        .is_some_and(|sec| door_kind(sec) == Some(DoorKind::TwoWay) && (sec.deep_read.is_some() || g.whiteboard.is_some()))
}

/// A two-way chapter's screen: the pseudocode and the decisions that touch its
/// files, then the files folded behind "Read the code anyway". `None` when
/// there is nothing to read instead of the code (no deep read, no whiteboard).
pub fn two_way_panel(s: &State, chapter_i: usize, k: &Kit) -> Option<El> {
    let r = ready_review(s)?;
    let g = r.guide.as_ref()?;
    let sec = g.sections.get(chapter_i)?;
    if !skims(s, chapter_i) {
        return None;
    }
    let shown = r.code_shown.contains(&chapter_i);
    let m = colors();
    let key = format!("review/dr/{chapter_i}/skim");
    let files: Vec<&str> = sec.diffs.iter().map(|d| d.file.as_str()).collect();
    // The decisions on these files, as F lists them: the ones you didn't make
    // (a stated one was your own call; the Whiteboard tab still lists it). Only
    // stated ones touch them: show those.
    let decisions: Vec<usize> = g.whiteboard.as_ref().map_or_else(Vec::new, |w| {
        let touching: Vec<usize> =
            (0..w.decisions.len()).filter(|i| w.decisions[*i].refs.iter().any(|cr| files.contains(&cr.file.as_str()))).collect();
        let unmade: Vec<usize> = touching.iter().copied().filter(|i| w.decisions[*i].provenance != Provenance::Stated).collect();
        if unmade.is_empty() { touching } else { unmade }
    });

    let mut p = col().w_full();
    if let Some(pc) = sec.deep_read.as_ref().and_then(|d| pseudocode(&format!("{key}/pseudo"), &d.pseudocode, Some("What it does"))) {
        p = p.child(pc);
    }
    if let (Some(w), false) = (g.whiteboard.as_ref(), decisions.is_empty()) {
        // One line each, as the web's SkimPanel: pill, then "area: choice". The
        // rest ("If wrong", the lines) is on the Whiteboard tab, a press away.
        let mut list = col().key(format!("{key}/decisions")).w_full().gap(2.0).mt(12.0);
        for i in decisions {
            let d = &w.decisions[i];
            let mut tip = format!("{}: {}", d.area, d.choice.replace('`', ""));
            if !d.matters.is_empty() {
                tip.push_str(&format!("\nIf wrong, {}", d.matters.replace('`', "")));
            }
            tip.push_str("\nOpen it on the whiteboard");
            list = list.child(pressable(
                row()
                    .key(format!("{key}/decision/{i}"))
                    .role("button")
                    .label(format!("Open decision: {}", d.area))
                    .help(tip)
                    .w_full()
                    .min_h(26.0)
                    .px(4.0)
                    .gap(10.0)
                    .items_center()
                    .radius(size::RADIUS_SM)
                    .child(row().w(64.0).min_w(64.0).child(pill(d.provenance, k)))
                    .child(
                        Rich::new()
                            .push(&format!("{}: ", d.area), m.fg_muted, None)
                            .push(&d.choice, m.fg, None)
                            .build(ty::LABEL)
                            .truncate()
                            .grow(1.0)
                            .shrink(),
                    )
                    .on_press(move |s: &mut State| super::chapters::show_decision(s, i)),
                k,
            ));
        }
        p = p.child(list);
    } else {
        p = p.child(
            text("No whiteboard decision touches these files; the chapter overview is the defense.")
                .font(SMALL)
                .color(m.fg_muted)
                .wrap()
                .mt(12.0),
        );
    }

    // The files, folded, and "Read the code anyway".
    let mut chips = row().gap(4.0).flex_wrap().min_w(0.0).shrink();
    let (mut adds, mut dels) = (0, 0);
    for (n, f) in files.iter().enumerate() {
        if let Some(fd) = r.file(f) {
            adds += fd.additions();
            dels += fd.deletions();
        }
        let cr = CodeRef { file: (*f).to_owned(), start: 1, end: 1 };
        let name = f.rsplit('/').next().unwrap_or(f).to_owned();
        chips = chips.child(chip(format!("{key}/file/{n}"), name, (*f).to_owned(), move |s: &mut State, tx: &mut Tx| {
            show_code(s, chapter_i);
            reveal(s, &cr, tx);
        }));
    }
    let mono = ty::META_MONO;
    let mut counts = row().gap(4.0);
    if adds > 0 {
        counts = counts.child(text(format!("+{adds}")).font(mono).color(m.success));
    }
    if dels > 0 {
        counts = counts.child(text(format!("−{dels}")).font(mono).color(m.danger));
    }
    p = p.child(
        row()
            .key(format!("{key}/foot"))
            .w_full()
            .mt(10.0)
            .pt(10.0)
            .gap(12.0)
            .center_y()
            .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
            .child(chips)
            .child(counts)
            .child(spacer())
            .child(
                Button::new(if shown { "Fold the code" } else { "Read the code anyway" })
                    .icon(if shown { &EYE_OFF } else { &icons::EYE })
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut State| toggle_code(s, chapter_i))
                    .build(k)
                    .key(format!("{key}/show-code")),
            ),
    );
    Some(panel_frame(key, false, p))
}

/// "Read the code anyway" / "Fold the code" on a two-way chapter.
fn toggle_code(s: &mut State, chapter_i: usize) {
    if let Some(r) = s.review.as_mut() {
        if !r.code_shown.remove(&chapter_i) {
            r.code_shown.insert(chapter_i);
        }
    }
}

/// "Read the code anyway": unfold a two-way chapter's files.
pub fn show_code(s: &mut State, chapter_i: usize) {
    if let Some(r) = s.review.as_mut() {
        r.code_shown.insert(chapter_i);
    }
}

/// After a two-way chapter's code: the "Did you get it?" check. (A one-way
/// chapter's written prompts are its own act, [`explain`].)
pub fn code_tail(s: &State, chapter_i: usize, k: &Kit) -> Option<El> {
    let (review, sec, dr) = chapter(s, chapter_i)?;
    match door_kind(sec)? {
        DoorKind::TwoWay if !dr.checks.is_empty() => Some(chapter_check(review, chapter_i, dr, k)),
        _ => None,
    }
}

/// Two-way: one multiple-choice question, graded on the spot.
fn chapter_check(review: &Review, chapter_i: usize, dr: &DeepRead, k: &Kit) -> El {
    let _ = k;
    let m = colors();
    let key = format!("review/dr/{chapter_i}/check");
    let answers = review.check_answers.get(&chapter_i).cloned().unwrap_or_default();
    let get = |q: usize| answers.get(q).copied().flatten();
    let done = (0..dr.checks.len()).all(|q| get(q).is_some());
    let right = dr.checks.iter().enumerate().filter(|(q, c)| get(*q) == Some(c.answer)).count();
    let help = if done {
        format!("{right} of {} matched the code.", dr.checks.len())
    } else if dr.checks.len() == 1 {
        "One question on this chapter, before you tick it reviewed.".to_owned()
    } else {
        format!("{} questions on this chapter, before you tick it reviewed.", dr.checks.len())
    };
    let mut p = col().gap(12.0).child(panel_head(&icons::CHECK, m.fg_muted, "Did you get it?", &help));
    for (qi, q) in dr.checks.iter().enumerate() {
        let chosen = get(qi);
        let answered = chosen.is_some();
        let mut block = col()
            .key(format!("{key}/{qi}"))
            .w_full()
            .gap(8.0)
            .child(md(&q.question, QUESTION, m.fg).w_full());
        let mut opts = col().w_full().gap(6.0);
        for i in shuffled_order(&q.question, q.options.len()) {
            opts = opts.child(option_row(
                format!("{key}/{qi}/option/{i}"),
                &q.options[i],
                i == q.answer,
                chosen == Some(i),
                answered,
                ty::LABEL,
                move |s: &mut State, tx: &mut Tx| {
                    answer_check(s, chapter_i, qi, i);
                    tx.scroll_into_view(format!("review/dr/{chapter_i}/check/{qi}/feedback"));
                },
            ));
        }
        block = block.child(opts);
        if let Some(c) = chosen {
            let ok = c == q.answer;
            let mut fb = col().key(format!("{key}/{qi}/feedback")).w_full().gap(4.0).child(
                Rich::new()
                    .push(if ok { "Solid. " } else { "Not quite. " }, if ok { m.success } else { m.danger }, Some(500.0))
                    .push(&q.explanation, m.fg_muted, None)
                    .build(SMALL)
                    .w_full(),
            );
            fb = fb.child(ref_chips(&format!("{key}/{qi}"), &q.refs));
            block = block.child(fb);
        }
        p = p.child(block);
    }
    panel_frame(key, false, p)
}

/// One-way: questions answered in the reviewer's own words.
fn written_prompts(s: &State, review: &Review, chapter_i: usize, dr: &DeepRead, k: &Kit) -> El {
    let m = colors();
    let key = format!("review/dr/{chapter_i}/written");
    let attempts = review.attempts.get(&chapter_i);
    let tries = |p: usize| attempts.and_then(|v| v.get(p)).map(|v| v.as_slice()).unwrap_or(&[]);
    let done = (0..dr.prompts.len()).all(|p| !tries(p).is_empty());
    let help = if done {
        "Your answers go to the agent next to the guide’s."
    } else {
        "In your own words. Your answer is locked when you save it; then you see the guide’s."
    };
    let mut p = col().gap(20.0).child(panel_head(&PEN_LINE, m.fg_muted, "Explain it", help));
    for (pi, wp) in dr.prompts.iter().enumerate() {
        p = p.child(prompt_item(s, chapter_i, pi, wp, tries(pi), &key, k));
    }
    panel_frame(key, true, p)
}

fn answer_box(s: &State, chapter_i: usize, pi: usize, key: String, placeholder: &str, button: &str, enabled: bool, k: &Kit) -> El {
    let empty = TextEdit::default();
    let edit = s.review_ui.deep.drafts.get(&(chapter_i, pi)).unwrap_or(&empty);
    let has_text = !edit.text.trim().is_empty();
    col()
        .w_full()
        .gap(6.0)
        .child(
            TextArea::new(edit)
                .placeholder(placeholder)
                .label(format!("Your answer {}", pi + 1))
                .width(None)
                .rows(3)
                .read_only(!enabled)
                .return_inserts_newline(true)
                .on_edit(move |s: &mut State| s.review_ui.deep.drafts.entry((chapter_i, pi)).or_default())
                .on_submit(move |s: &mut State, tx: &mut Tx| submit_attempt(s, chapter_i, pi, tx))
                .build(k)
                .key(format!("{key}/input")),
        )
        .child(
            row().w_full().justify_end().child(
                Button::new(button.to_owned())
                    .control_size(ControlSize::Small)
                    .disabled(!enabled || !has_text)
                    .on_press(move |s: &mut State, tx: &mut Tx| submit_attempt(s, chapter_i, pi, tx))
                    .build(k)
                    .key(format!("{key}/save")),
            ),
        )
}

fn grade_line(s: &State, chapter_i: usize, pi: usize, ai: usize, a: &Attempt, k: &Kit) -> Option<El> {
    let m = colors();
    let real = s.review.as_ref().is_some_and(|r| r.real.is_some());
    let key = format!("review/dr/{chapter_i}/written/{pi}/attempt/{ai}");
    match a.verdict {
        // Jev's real answer is the grade alone: the scores beside a demo verdict are samples.
        Some(v) if real => {
            let (l, variant, hint, ..) = grade_text(v);
            Some(
                col()
                    .key(format!("{key}/jev"))
                    .w_full()
                    .gap(4.0)
                    .mt(6.0)
                    .child(row().child(Badge::new(l).variant(variant).build(k)))
                    .child(text(hint).font(SMALL).color(m.fg_muted).wrap()),
            )
        }
        Some(v) => {
            let (l, variant, hint, mt, sp) = grade_text(v);
            Some(
                col()
                    .key(format!("review/dr/{chapter_i}/written/{pi}/attempt/{ai}/jev"))
                    .w_full()
                    .gap(4.0)
                    .mt(6.0)
                    .child(
                        // The web's GradeLine: the verdict, Jev's scores in mono, the hint.
                        row()
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .flex_wrap()
                            .child(Badge::new(l).variant(variant).build(k))
                            .child(
                                text(score_text(mt, sp))
                                    .key("scores")
                                    .font(ty::META_MONO)
                                    .color(m.fg_faint)
                                    .nowrap()
                                    .help("Jev: how well your explanation describes this code, and how much better than other code in the change"),
                            ),
                    )
                    .child(text(hint).font(SMALL).color(m.fg_muted).wrap()),
            )
        }
        None if s.review_ui.deep.pending.iter().any(|p| p.chapter == chapter_i && p.prompt == pi && p.attempt == ai)
            || grading(s, chapter_i, pi, ai) =>
        {
            Some(
            row()
                .key(format!("review/dr/{chapter_i}/written/{pi}/attempt/{ai}/jev"))
                .mt(6.0)
                .gap(8.0)
                .center_y()
                .child(Spinner::new().size(12.0).color(m.fg_muted).build(k))
                .child(text("Checking your answer against the code with Jev…").font(SMALL).color(m.fg_muted)),
            )
        }
        None if real => {
            if let Some(e) = s.review_ui.deep.failed.get(&(chapter_i, pi, ai)) {
                return Some(
                    row()
                        .key(format!("{key}/jev/error"))
                        .w_full()
                        .mt(6.0)
                        .gap(8.0)
                        .items_start()
                        .child(row().h(20.0).center().child(rune::icon(&TRIANGLE_ALERT, 13.0).color(m.danger)))
                        .child(
                            Rich::new()
                                .push("Jev couldn’t grade this answer. ", m.fg, Some(500.0))
                                .push(e, m.fg_muted, None)
                                .build(SMALL)
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0),
                        )
                        .child(
                            Button::new("Grade again")
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut State, tx: &mut Tx| regrade(s, chapter_i, pi, ai, tx))
                                .build(k)
                                .key(format!("{key}/jev/again")),
                        ),
                );
            }
            if s.settings.guide.jev_key.is_some() {
                return None;
            }
            Some(
                row().mt(6.0).child(
                    Link::new("Connect Jev to grade answers")
                        .underline(LinkUnderline::Always)
                        .on_press(|s: &mut State| crate::views::settings::open(s, SettingsTab::GuidedReview))
                        .build(k)
                        .key(format!("{key}/connect-jev")),
                ),
            )
        }
        None => None,
    }
}

fn prompt_item(s: &State, chapter_i: usize, pi: usize, wp: &WrittenPrompt, tries: &[Attempt], key: &str, k: &Kit) -> El {
    let m = colors();
    let key = format!("{key}/{pi}");
    let question = md(&wp.question, QUESTION, m.fg).w_full();
    if tries.is_empty() {
        return col().key(key.clone()).w_full().gap(8.0).child(question).child(answer_box(
            s,
            chapter_i,
            pi,
            key,
            "Explain it as you would at a whiteboard",
            "Save and see the guide’s answer",
            true,
            k,
        ));
    }
    let box_ = |l: &str, body: El| {
        col()
            .w_full()
            .padding(12.0)
            .gap(4.0)
            .radius(size::RADIUS_MD)
            .border(1.0, m.border)
            .fill(m.bg)
            .child(label(l))
            .child(body)
    };
    let mut mine = col().grow(1.0).w(0.0).min_w(0.0).gap(8.0);
    for (ai, a) in tries.iter().enumerate() {
        let l = if tries.len() == 1 {
            "Your answer"
        } else if ai == 0 {
            "Your first answer"
        } else {
            "After re-reading"
        };
        let mut body = col().w_full().child(text(a.text.clone()).font(SMALL).color(m.fg).wrap());
        if let Some(g) = grade_line(s, chapter_i, pi, ai, a, k) {
            body = body.child(g);
        }
        let b = box_(l, body).key(format!("{key}/attempt/{ai}"));
        mine = mine.child(if ai + 1 == tries.len() { b.grow(1.0) } else { b });
    }
    let mut guide_body = col().w_full().gap(8.0).child(md(&wp.answer, SMALL, m.fg).w_full());
    if !wp.refs.is_empty() {
        guide_body = guide_body.child(ref_chips(&format!("{key}/guide"), &wp.refs));
    }
    let guide = col().grow(1.0).w(0.0).min_w(0.0).child(box_("The guide’s answer", guide_body).key(format!("{key}/guide")).grow(1.0));

    let mut item = col()
        .key(key.clone())
        .w_full()
        .gap(8.0)
        .child(question)
        .child(row().key("pair").w_full().gap(8.0).items_stretch().child(mine).child(guide));

    let (retry, unlocked) = can_answer(s, chapter_i, pi, wp);
    if retry {
        let note = if unlocked {
            "Explain it again now you’ve read the code. Both answers go to the agent."
        } else {
            "Open the lines the guide’s answer points at first, then explain it again. Your first answer stays as it is."
        };
        item = item.child(stripe_box(
            Some(m.warning),
            m.surface,
            size::RADIUS_MD,
            col()
                .w_full()
                .gap(8.0)
                .padding(12.0)
                .child(Rich::new().push("Try again. ", m.fg, Some(500.0)).push(note, m.fg_muted, None).build(SMALL).w_full())
                .child(answer_box(
                    s,
                    chapter_i,
                    pi,
                    format!("{key}/retry"),
                    if unlocked { "Your explanation, after re-reading" } else { "Read the code first: open a line link above" },
                    "Save my second answer",
                    unlocked,
                    k,
                )),
        )
        .key(format!("{key}/retry")));
    }
    item
}

// ---------------------------------------------------------------------------
// Scenes (`app::SCENES`, "review whiteboard + deep read")

use super::frame::{self, Stop};
use super::whiteboard::ready_1482;

/// The one-way chapter (#2: the table is dropped), act 1: Understand.
pub fn scene_deep_read(s: &mut State) {
    ready_1482(s);
    frame::go(s, Stop::Card(1), frame::UNDERSTAND);
}

/// The two-way chapter (#1) skimmed: code folded behind the decisions.
pub fn scene_skim(s: &mut State) {
    ready_1482(s);
    frame::go(s, Stop::Card(0), 0);
}

/// The two-way check answered (wrongly), graded with its explanation.
pub fn scene_check_answered(s: &mut State) {
    ready_1482(s);
    answer_check(s, 0, 0, 1);
    frame::go(s, Stop::Card(0), 0);
    super::chapters::scene_scroll(s, "review/dr/0/check", 12.0);
}

/// One-way written prompts: the first answered (guide's answer shown), the second being typed.
pub fn scene_written_prompt(s: &mut State) {
    ready_1482(s);
    if let Some(r) = s.review.as_mut() {
        r.attempts.insert(
            1,
            vec![
                vec![Attempt {
                    text: "It's lost: the backfill already ran, the old code keeps writing rows, and 0042 drops the table with them.".into(),
                    verdict: None,
                }],
                Vec::new(),
            ],
        );
    }
    s.review_ui.deep.drafts.insert((1, 1), TextEdit::new("The idempotency key is derived from the payment and amount, so"));
    frame::go(s, Stop::Card(1), frame::EXPLAIN);
}

/// Jev on: one answer contradicts the code (second try offered), one matches.
pub fn scene_jev_verdict(s: &mut State) {
    ready_1482(s);
    s.settings.guide.jev = true;
    if let Some(r) = s.review.as_mut() {
        r.attempts.insert(
            1,
            vec![
                vec![Attempt {
                    text: "Nothing: the migration copies any remaining rows into the ledger before dropping the table.".into(),
                    verdict: Some(JevVerdict::Contradicts),
                }],
                vec![Attempt {
                    text: "Every call uses the same key for a payment and amount, so the ledger dedupes the second copy; two genuine refunds of the same amount collapse.".into(),
                    verdict: Some(JevVerdict::Matches),
                }],
            ],
        );
    }
    frame::go(s, Stop::Card(1), frame::EXPLAIN);
}

/// A real guide's one-way answer without Jev: locked, the guide's answer beside it, and the way to connect Jev.
pub fn scene_guide_jev_off(s: &mut State) {
    real_explain(s, None);
}

/// A real guide's one-way answer graded by Jev.
pub fn scene_guide_jev_graded(s: &mut State) {
    s.settings.guide.jev_key = Some(crate::jev::KeyStore::Keychain);
    real_explain(s, Some(JevVerdict::Matches));
}

fn real_explain(s: &mut State, verdict: Option<JevVerdict>) {
    super::briefing::sample::ready(s, crate::guide::ReviewTarget::PullRequest(212), Some(DoorKind::TwoWay));
    if let Some(r) = s.review.as_mut() {
        r.attempts.insert(
            1,
            vec![vec![Attempt {
                text: "The session is deleted under the request, so its next call is refused and the user has to sign in again.".into(),
                verdict,
            }]],
        );
    }
    frame::go(s, Stop::Card(1), frame::EXPLAIN);
}

#[cfg(test)]
mod tests {
    use rune::{Cx, Env, Key, KeyEvent, Mods, Runtime};

    use super::*;
    use crate::mock_guide::{BACKFILL, MIGRATION};

    /// Mounts this area's per-chapter views for every chapter.
    fn view(s: &State, _cx: &mut Cx<State>) -> El {
        let k = crate::theme::kit();
        let mut c = col().key("t").w_full().gap(12.0).padding(16.0);
        let n = s.review.as_ref().and_then(|r| r.guide.as_ref()).map_or(0, |g| g.sections.len());
        for i in 0..n {
            for e in [understand(s, i, &k), two_way_panel(s, i, &k), code_tail(s, i, &k), explain(s, i, &k)].into_iter().flatten() {
                c = c.child(e);
            }
        }
        rune_kit::root(col().key("scroll").w_full().h_full().scroll(rune::ScrollSpec::default()).child(c), Vec::new())
    }

    fn rt(jev: bool) -> Runtime<State> {
        let mut s = State::new();
        ready_1482(&mut s);
        s.settings.guide.jev = jev;
        let mut rt = Runtime::new(s, view, (1100.0, 3000.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn run(rt: &mut Runtime<State>, secs: f64) {
        for _ in 0..(secs * 60.0).ceil() as usize {
            rt.frame(1.0 / 60.0);
        }
    }

    fn type_text(rt: &mut Runtime<State>, s: &str) {
        rt.key(KeyEvent { key: Key::Text(s.into()), mods: Mods::default() });
        run(rt, 0.1);
    }

    fn attempts(rt: &Runtime<State>, ch: usize, p: usize) -> Vec<Attempt> {
        rt.state.review.as_ref().unwrap().attempts.get(&ch).and_then(|v| v.get(p)).cloned().unwrap_or_default()
    }

    #[test]
    fn mock_grade_is_deterministic() {
        let g = &crate::mock_guide::pr_1482_guide();
        let a = &g.sections[1].deep_read.as_ref().unwrap().prompts[0].answer;
        assert_eq!(mock_grade("lost", a), JevVerdict::Generic);
        assert_eq!(
            mock_grade("It is lost: the backfill already finished and the migration drops the table before anyone copies it again.", a),
            JevVerdict::Matches
        );
        assert_eq!(mock_grade("The migration copies everything over safely and nothing breaks here at all.", a), JevVerdict::Contradicts);
        assert_eq!(mock_grade("Probably the backfill handles it somehow, I would guess so anyway.", a), JevVerdict::Partly);
    }

    #[test]
    fn check_is_graded_once() {
        let mut rt = rt(false);
        assert!(rt.find("review/dr/0/skim").is_some(), "two-way chapter is folded");
        rt.click("review/dr/0/check/0/option/1");
        assert_eq!(rt.state.review.as_ref().unwrap().check_answers.get(&0), Some(&vec![Some(1)]));
        assert!(rt.find("review/dr/0/check/0/feedback").is_some());
        // A graded check can't be changed.
        rt.click("review/dr/0/check/0/option/0");
        assert_eq!(rt.state.review.as_ref().unwrap().check_answers.get(&0), Some(&vec![Some(1)]));
    }

    #[test]
    fn read_the_code_anyway_unfolds() {
        let mut rt = rt(false);
        rt.click("review/dr/0/skim/show-code");
        assert!(rt.state.review.as_ref().unwrap().code_shown.contains(&0));
        assert!(rt.find("review/dr/0/skim").is_some(), "the decisions stay beside the code");
        rt.click("review/dr/0/skim/show-code");
        assert!(!rt.state.review.as_ref().unwrap().code_shown.contains(&0), "and it folds again");
        assert!(rt.find("review/dr/1/deep").is_some(), "one-way chapter gets the deep read");
    }

    #[test]
    fn written_prompt_without_jev_shows_the_guides_answer() {
        let mut rt = rt(false);
        rt.click("review/dr/1/written/0/input");
        type_text(&mut rt, "It is lost because the backfill already ran and the table is dropped.");
        rt.click("review/dr/1/written/0/save");
        let a = attempts(&rt, 1, 0);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].verdict, None, "no Jev, no verdict");
        assert!(rt.find("review/dr/1/written/0/guide").is_some());
        assert!(rt.find("review/dr/1/written/0/retry").is_none(), "no second try without a verdict");
    }

    #[test]
    fn written_prompt_with_jev_allows_one_retry_after_rereading() {
        let mut rt = rt(true);
        rt.click("review/dr/1/written/0/input");
        type_text(&mut rt, "Nothing happens, the migration copies the remaining rows safely first.");
        rt.click("review/dr/1/written/0/save");
        assert_eq!(attempts(&rt, 1, 0)[0].verdict, None, "pending");
        assert!(rt.find("review/dr/1/written/0/attempt/0/jev").is_some(), "checking line");
        // The shell's poll calls `deep_read::poll`; drive it here.
        run(&mut rt, JEV_DELAY + 0.2);
        let now = rt.clock();
        rt.update(|s, tx| {
            poll(s, now, tx);
        });
        rt.frame(0.1);
        assert_eq!(attempts(&rt, 1, 0)[0].verdict, Some(JevVerdict::Contradicts));
        assert!(rt.state.review.as_ref().unwrap().chapter_misread(1));

        // Second try is locked until the guide's lines are opened.
        assert!(rt.find("review/dr/1/written/0/retry").is_some());
        rt.update(|s, _| {
            s.review_ui.deep.drafts.insert((1, 0), TextEdit::new("It is lost: the backfill ran before, the old code keeps writing, then the drop removes it."));
        });
        rt.frame(0.1);
        rt.click("review/dr/1/written/0/retry/save");
        assert_eq!(attempts(&rt, 1, 0).len(), 1, "locked");
        rt.click("review/dr/1/written/0/guide/ref/0");
        assert!(rt.state.review_ui.deep.opened.contains(BACKFILL) || rt.state.review_ui.deep.opened.contains(MIGRATION));
        rt.click("review/dr/1/written/0/retry/save");
        assert_eq!(attempts(&rt, 1, 0).len(), 2);
        run(&mut rt, JEV_DELAY + 0.2);
        let now = rt.clock();
        rt.update(|s, tx| {
            poll(s, now, tx);
        });
        rt.frame(0.1);
        assert_eq!(attempts(&rt, 1, 0)[1].verdict, Some(JevVerdict::Matches));
        assert!(rt.find("review/dr/1/written/0/retry").is_none(), "max 2 attempts");
    }

    #[test]
    fn jev_scores_show_inline() {
        assert_eq!(score_text(0.94, 0.88), "Jev · match 0.94 · specific +0.88");
        assert_eq!(score_text(0.12, -0.05), "Jev · match 0.12 · specific -0.05");
        let mut rt = rt(true);
        rt.update(|s, _| {
            s.review.as_mut().unwrap().attempts.insert(
                1,
                vec![vec![Attempt { text: "x".into(), verdict: Some(JevVerdict::Matches) }], Vec::new()],
            );
        });
        rt.frame(0.1);
        assert!(rt.find("review/dr/1/written/0/attempt/0/jev/scores").is_some(), "the scores sit beside the verdict");
    }

    #[test]
    fn understand_hands_off_to_the_code() {
        let rt = rt(false);
        assert!(rt.find("review/dr/1/deep/handoff").is_some());
    }

    #[test]
    fn skims_only_with_something_to_read_instead_of_the_code() {
        let mut s = State::new();
        ready_1482(&mut s);
        assert!(skims(&s, 0), "the two-way chapter reads from pseudocode and decisions");
        assert!(!skims(&s, 1), "the one-way chapter gets the deep read");
        if let Some(g) = s.review.as_mut().and_then(|r| r.guide.as_mut()) {
            g.whiteboard = None;
            g.sections[0].deep_read = None;
        }
        assert!(!skims(&s, 0), "a plain guide (local review) shows the code: nothing is folded");
    }

    #[test]
    fn pseudocode_marks() {
        assert_eq!(split_marker("  key = x   # new").1, Some("new"));
        assert_eq!(split_marker("  rows = all()  # every status").1, None);
        assert_eq!(split_marker("a # changed, errors only logged").0, "a  # errors only logged");
        assert!(added_lines("@@ -0,0 +1,3 @@\n+a\n+b\n+c\n").contains(&3));
    }
}
