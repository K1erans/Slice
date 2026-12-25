//! Guided review page (Route::Review): the review header, the status pages
//! (idle "Review a pull request", fetching, generating, error, done), the
//! stack bar and banners, and the review lifecycle (`start`, `poll`).
//! The guide itself is drawn by the submodules. See docs/GUIDED_REVIEW.md.
//!
//! OWNER: review shell agent. Submodules have their own owners.
//!
//! Shell files: this one (state, lifecycle, page frame, scenes, tests),
//! `review/shell_header.rs` (52pt header, stack bar, posted banner),
//! `review/shell_pages.rs` (idle / working / error / done pages, skeleton) and
//! `review/shell_guide.rs` (the small mock guides and progress logs).

use std::cell::RefCell;
use std::collections::BTreeMap;

use rune::{El, Key, KeyEvent, ScrollSource, TextEdit, Tx, col};
use rune_kit::Kit;

use crate::guide::{Review, ReviewStatus, ReviewTarget, StackLayer, Submitted};
use crate::mock_guide;
use crate::state::*;
use crate::theme::colors;

pub mod briefing;
pub mod chapters;
pub(crate) mod checkout;
#[cfg(test)]
mod checkout_tests;
pub mod deep_read;
pub mod dialogs;
pub mod frame;
pub mod job;
pub mod memory;
pub mod selection;
pub mod whiteboard;

pub(crate) mod shell_guide;
pub(crate) mod shell_header;
pub(crate) mod shell_pages;

pub(crate) use shell_header::ARROW_RIGHT;

/// View-local state of the whole review page; one field per submodule.
#[derive(Default)]
pub struct ReviewUi {
    checkout: Option<checkout::Walk>,
    /// The guide of a real target (local changes, a branch, a connected pull request).
    pub real: Option<job::Session>,
    /// Review tools shows on the review page for this local target (local changes or a branch)
    /// instead of the walkthrough or the guide.
    pub tools: Option<ReviewTarget>,
    /// Tests: the harness tools and store a real guide uses instead of this computer's.
    #[cfg(test)]
    pub engine: Option<job::Engine>,
    /// Where review memory of local changes and branches is written; `None` is the config
    /// folder's `reviews` (tests point it at a folder of their own).
    pub memory_dir: Option<std::path::PathBuf>,
    pub shell: ShellUi,
    pub chapters: chapters::ChaptersUi,
    pub deep: deep_read::DeepReadUi,
    pub whiteboard: whiteboard::WhiteboardUi,
    pub dialogs: dialogs::DialogsUi,
    pub memory: memory::MemoryUi,
    pub frame: frame::FrameUi,
    /// The file, chapter and comment the reader is on, kept across Guided and Diff.
    pub selection: selection::Selection,
}

impl ReviewUi {
    /// The real-repository walkthrough is open (Back from a guide returns to it).
    pub fn checkout_open(&self) -> bool {
        self.checkout.is_some()
    }
}

/// Retain the reading position alongside each guide when switching PRs.
struct CachedGuide {
    review: Review,
    frame: frame::FrameUi,
    chapter: usize,
}

/// The shell's own view-local state.
#[derive(Default)]
pub struct ShellUi {
    /// The chapter the header's progress pips point at (others may read it:
    /// [`active_chapter`] / [`set_active_chapter`]).
    pub active_chapter: usize,
    /// The idle page's pull request link field, and its error.
    pub link: TextEdit,
    pub link_error: Option<String>,
    /// The progress lines the fake agent still prints, in order.
    script: Vec<String>,
    /// When the next progress line appears, and when the last one did.
    next_step: f64,
    last_step_at: f64,
    /// Clock at the last poll (drives the heartbeat).
    now: f64,
    /// Guides written earlier, by target: reopening one is a "cached guide".
    cache: Vec<CachedGuide>,
    /// The "Review posted to #n" banner was dismissed.
    banner_dismissed: bool,
    /// The next guide fails to generate (error scene and tests).
    fail_next: bool,
    /// The error page's raw "Details" are unfolded.
    pub error_details_open: bool,
    /// What a composer held when it was cancelled, by composer, so Esc and
    /// Cancel lose nothing (see [`drafts::keep`]).
    pub kept_drafts: BTreeMap<String, String>,
    /// Clock when a composer, a dialog or the picker last closed. An Esc right
    /// after it is the same reflex and doesn't also leave the chapter.
    pub closed_at: Option<f64>,
    /// A dialog, the quiz or the misread confirm was open at the last poll.
    overlay_open: bool,
}

/// Seconds "Opening the pull request" takes.
const FETCH_SECS: f64 = 1.2;

const ERROR_TEXT: &str = "claude exited with code 1\n\nAPI Error: 529 {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\nThe agent stopped before it wrote the guide. Nothing was posted.";

// ---------------------------------------------------------------------------
// Page

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    if let Some(target) = s.review_ui.tools.as_ref().filter(|_| s.is_local()) {
        return crate::views::pull_requests::review_tools_page(s, target, k, layer);
    }
    if let Some(x) = job::shown(s).filter(|_| !job::ready_shown(s)) {
        return shell_pages::real(s, x, k, layer);
    }
    if s.is_local() && !job::ready_shown(s) {
        return checkout::view(s, k);
    }
    let review = s.review.as_ref();
    let done = review.and_then(done_screen_kind);
    // Which comments are already on the pull request, for their cards this frame.
    dialogs::posted::begin_frame(s);

    let mut page = col().key("review").grow(1.0).min_w(0.0).h_full().min_h(0.0).fill(m.bg);
    page = page.child(shell_header::header(s, k, done.is_some()));

    let body: El = match (review, done) {
        (Some(r), Some(_)) => shell_pages::done(s, r, k),
        (None, _) => shell_pages::idle(s, k),
        (Some(r), None) => {
            if let Some(bar) = shell_header::stack_bar(s, r, k) {
                page = page.child(bar);
            }
            if let Some(banner) = shell_header::posted_banner(s, r, k) {
                page = page.child(banner);
            }
            if let Some(banner) = shell_header::out_of_date_banner(s, k) {
                page = page.child(banner);
            }
            if let Some(line) = shell_header::older_words_line(s) {
                page = page.child(line);
            }
            match &r.status {
                ReviewStatus::Idle => shell_pages::idle(s, k),
                ReviewStatus::Fetching { .. } => shell_pages::fetching(s, k),
                ReviewStatus::Generating { started, progress, .. } => {
                    let ui = &s.review_ui.shell;
                    shell_pages::generating(s, r, progress, ui.now - started, ui.now - ui.last_step_at, k)
                }
                ReviewStatus::Error(e) => shell_pages::error(s, e, k),
                ReviewStatus::Ready => ready(s, k, layer),
            }
        }
    };
    page = page.child(body);

    dialogs::overlays(s, k, layer);
    whiteboard::overlays(s, k, layer);
    page
}

/// The ready layout: the chapter bar and one fixed card, one screen at a
/// time (see [`frame`]). The page itself does not scroll.
fn ready(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    frame::view(s, k, layer)
}

/// Which done screen to show instead of the review. A post inside a stack
/// stays on the review with a banner instead.
fn done_screen_kind(r: &Review) -> Option<&Submitted> {
    match &r.submitted {
        Some(Submitted::Posted { .. }) if in_stack(r) => None,
        other => other.as_ref(),
    }
}

fn in_stack(r: &Review) -> bool {
    r.stack.as_ref().is_some_and(|st| st.len() > 1)
}

pub(crate) fn pr_number(r: &Review) -> Option<u32> {
    match r.target {
        ReviewTarget::PullRequest(n) => Some(n),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Things other areas call

pub(crate) fn pr_guide(s: &State, number: u32) -> Option<&Review> {
    s.review.iter().chain(s.review_ui.shell.cache.iter().map(|c| &c.review))
        .find(|r| pr_number(r) == Some(number))
}

/// The chapter the header's progress pips point at.
#[allow(dead_code)]
pub fn active_chapter(s: &State) -> usize {
    s.review_ui.shell.active_chapter
}

pub fn set_active_chapter(s: &mut State, i: usize) {
    s.review_ui.shell.active_chapter = i;
}

/// Write the guide again for the open review (Regenerate dialog, Try again).
/// Comments stay; the guide and its progress log start over.
pub fn regenerate(s: &mut State, tx: &mut Tx) {
    if s.review.as_ref().is_some_and(|r| r.real.is_some()) {
        return job::regenerate(s, tx);
    }
    let Some(r) = s.review.as_mut() else { return };
    r.guide = None;
    r.cached = false;
    r.submitted = None;
    begin_generating(s, tx.clock(), tx);
}

/// Show the source picker even if the last guide was for a branch or local work.
pub fn choose_source(s: &mut State) {
    s.review_ui.checkout = None;
    save_stack_progress(s);
    stash_current(s);
    s.navigate(Route::Review);
}

pub(super) fn has_local_review(s: &State) -> bool {
    s.review_ui.checkout.is_some() || s.review.as_ref().is_some_and(|r| pr_number(r).is_none())
}

/// Keep a PR guide cached while opening the local or branch source picker.
pub fn local_sources(s: &mut State) {
    if s.review.as_ref().and_then(pr_number).is_some() {
        choose_source(s);
    } else {
        s.navigate(Route::Review);
    }
}

/// Open a guided review of `target` and navigate to it (fetch → generate → ready).
pub fn start(s: &mut State, target: ReviewTarget, tx: &mut Tx) {
    if s.is_local() {
        // The walkthrough takes the page; a guide being written keeps going.
        if let Some(x) = s.review_ui.real.as_mut() {
            x.shown = false;
        }
        return checkout::start(s, target, tx);
    }
    s.navigate(Route::Review);
    if let Some(r) = &s.review {
        if r.target == target && r.submitted.is_none() && !matches!(r.status, ReviewStatus::Error(_)) {
            return;
        }
    }
    let number = match target {
        ReviewTarget::PullRequest(n) => Some(n),
        _ => None,
    };
    // A stack carries over when stepping to one of its layers.
    let stack = save_stack_progress(s).filter(|st| number.is_some_and(|n| st.iter().any(|l| l.number == n)));
    stash_current(s);
    reset_view_state(s);

    let ui = &mut s.review_ui.shell;
    ui.banner_dismissed = false;
    ui.link_error = None;

    if let Some(i) = ui.cache.iter().position(|c| c.review.target == target) {
        let CachedGuide { review: mut r, frame, chapter } = ui.cache.remove(i);
        s.review_ui.frame = frame;
        ui.active_chapter = chapter;
        r.cached = true;
        r.status = ReviewStatus::Ready;
        r.submitted = None;
        if stack.is_some() {
            r.stack = stack;
        }
        s.review = Some(r);
        return;
    }

    let mut r = Review::new(target.clone(), files_for(s, &target));
    r.engine = format!("Claude · {}", s.settings.guide.model);
    r.instructions = s.settings.guide.instructions.clone();
    r.stack = stack;
    s.review = Some(r);
    let now = tx.clock();
    if number.is_some() {
        let until = now + FETCH_SECS;
        if let Some(r) = s.review.as_mut() {
            r.status = ReviewStatus::Fetching { until };
        }
        tx.wake_at(until);
    } else {
        begin_generating(s, now, tx);
    }
}

/// Called from `state::poll` every wake: advances fetching/generating.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = job::poll(s, now, tx);
    changed |= job::remember::poll(s, now, tx);
    if s.is_local() {
        changed |= checkout::poll(s, now, tx);
        if !job::ready_shown(s) {
            return changed;
        }
    }
    watch_overlays(s, now);
    let moved = whiteboard::track_reveal(s);
    let advanced = poll_guide(s, now, tx);
    changed || moved || advanced
}

/// Advances fetching and generating.
fn poll_guide(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let Some(r) = s.review.as_mut() else { return false };
    match &mut r.status {
        ReviewStatus::Fetching { until } => {
            if now >= *until {
                begin_generating(s, now, tx);
                true
            } else {
                tx.wake_at(*until);
                false
            }
        }
        ReviewStatus::Generating { until, progress, .. } => {
            let ui = &mut s.review_ui.shell;
            let mut changed = false;
            while now >= ui.next_step && progress.len() < ui.script.len() {
                progress.push(ui.script[progress.len()].clone());
                ui.last_step_at = ui.next_step;
                ui.next_step += shell_guide::STEP;
                changed = true;
            }
            if progress.len() >= ui.script.len() && now >= *until {
                finish(s);
                return true;
            }
            // The heartbeat ticks once a second.
            if now.floor() != ui.now.floor() {
                changed = true;
            }
            ui.now = now;
            let next = if progress.len() < ui.script.len() { ui.next_step.min(*until) } else { *until };
            tx.wake_at(next.min(now.floor() + 1.0));
            changed
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Keys

/// How long after a composer, a dialog or the picker closes an Esc still
/// counts as part of closing it (the double-Esc reflex).
const ESC_REFLEX_SECS: f64 = 1.0;

/// A dialog, the quiz or the misread confirm is open: the keys are theirs.
fn overlay_open(s: &State) -> bool {
    let ui = &s.review_ui;
    ui.dialogs.open != dialogs::Open::None || ui.whiteboard.quiz_open || ui.whiteboard.misread_confirm.is_some()
}

/// Note when a dialog closes (`poll` runs before the next key arrives).
fn watch_overlays(s: &mut State, now: f64) {
    let open = overlay_open(s);
    let ui = &mut s.review_ui.shell;
    if ui.overlay_open && !open {
        ui.closed_at = Some(now);
    }
    ui.overlay_open = open;
}

/// The frame is on screen and nothing is open over it.
fn frame_keys_free(s: &State) -> bool {
    s.route == Route::Review
        && s.review.as_ref().is_some_and(|r| r.status == ReviewStatus::Ready && r.guide.is_some() && done_screen_kind(r).is_none())
        && !overlay_open(s)
}

/// The review's keys (`app::on_key` routes here, after the app's own chords;
/// a focused control gets its keys first).
///
/// J / K or ] / [ chapter, H / L or ← / → screen, W whiteboard, Esc back.
/// Typing never drives the guide by accident:
/// - while a text field has focus every key is the field's;
/// - while a composer is open on this screen, typed text goes into it;
/// - Caps Lock doesn't switch the letters off.
///
/// Esc closes one thing at a time: the picker, an open composer (its text is
/// kept), then, in one column, the guide tab back to the work, and only then
/// goes to the Briefing. An Esc right after something closed does nothing more.
pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.review_ui.tools.is_some() && s.is_local() {
        let plain = !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.shift);
        if ev.key == Key::Escape && plain && !tx.text_focused() {
            checkout::leave_tools(s);
            return true;
        }
        return false;
    }
    if job::shown(s).is_some() && !job::ready_shown(s) {
        let plain = !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.shift);
        if ev.key == Key::Escape && plain && !tx.text_focused() {
            job::back(s);
            return true;
        }
        return false;
    }
    if s.is_local() && !job::ready_shown(s) {
        return !tx.text_focused() && checkout::on_key(s, ev, tx);
    }
    if tx.text_focused() || !frame_keys_free(s) {
        return false;
    }
    let m = ev.mods;
    let plain = !(m.cmd || m.ctrl || m.alt);
    // AltGr (Ctrl+Alt) types characters on some layouts, the brackets among them.
    let typing = plain || (m.ctrl && m.alt);
    match &ev.key {
        Key::Escape if plain && !m.shift => escape(s, ev, tx),
        Key::Text(t) if typing => typed(s, t, ev, tx),
        Key::Left | Key::Right if plain && !m.shift => {
            if !s.review_ui.frame.picker_open {
                frame::step_screen(s, if ev.key == Key::Right { 1 } else { -1 });
            }
            true
        }
        _ => frame::on_key(s, ev, tx),
    }
}

fn escape(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.review_ui.frame.picker_open {
        frame::bar::close_picker(s, tx);
        return true;
    }
    if let Some(w) = drafts::open_here(s) {
        drafts::close(s, w, tx);
        return true;
    }
    let now = tx.clock();
    if s.review_ui.shell.closed_at.is_some_and(|t| (0.0..ESC_REFLEX_SECS).contains(&(now - t))) {
        return true;
    }
    if frame::is_compact(s) && s.review_ui.frame.show_left {
        // One column: the guide tab is over the work. Back to the work first.
        frame::show_work(s);
        return true;
    }
    frame::on_key(s, ev, tx)
}

fn typed(s: &mut State, t: &str, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.review_ui.frame.picker_open {
        // The picker's list has the keys while it is open; hand them back to it.
        frame::bar::focus_picker(s, tx);
        return true;
    }
    if let Some(w) = drafts::open_here(s) {
        drafts::type_into(s, w, t, tx);
        return true;
    }
    match t {
        "]" => frame::step_stop(s, 1),
        "[" => frame::step_stop(s, -1),
        _ => {
            // Caps Lock types capitals without Shift: they are the same keys.
            let lower = t.to_lowercase();
            if lower == t {
                return frame::on_key(s, ev, tx);
            }
            return frame::on_key(s, &KeyEvent { key: Key::Text(lower), mods: ev.mods }, tx);
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Composer drafts: which composer is open, what it held, what opened it

/// The review's three composers (line, chapter, whole change) seen from
/// outside `chapters`: which one is open on the screen in view, the text a
/// cancelled one held, and the control that gets focus back when one closes.
/// The composer itself is drawn by `chapters::comments`.
pub(crate) mod drafts {
    use rune::{TextEdit, Tx};

    use super::chapters;
    use super::frame::{self, LeftTab, Stop};
    use crate::guide::Guide;
    use crate::state::*;

    /// Key of the line / range composer (one, wherever it opens).
    pub const LINE_COMPOSER: &str = "review/composer";
    /// Key of the "Comment on the whole change" composer.
    pub const GLOBAL_COMPOSER: &str = "review/global/composer";

    /// Key of the chapter composer on card `ci`.
    pub fn chapter_composer(ci: usize) -> String {
        format!("review/card/{ci}/composer")
    }

    /// The composers of the review.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Which {
        /// On a line or a range ([`LINE_COMPOSER`]).
        Line,
        /// On card `ci` ([`chapter_composer`]).
        Chapter(usize),
        /// On the whole change ([`GLOBAL_COMPOSER`]).
        Global,
    }

    impl Which {
        pub fn key(self) -> String {
            match self {
                Which::Line => LINE_COMPOSER.into(),
                Which::Chapter(ci) => chapter_composer(ci),
                Which::Global => GLOBAL_COMPOSER.into(),
            }
        }

        pub fn of_key(key: &str) -> Option<Which> {
            if key == LINE_COMPOSER {
                Some(Which::Line)
            } else if key == GLOBAL_COMPOSER {
                Some(Which::Global)
            } else {
                let ci = key.strip_prefix("review/card/")?.strip_suffix("/composer")?;
                ci.parse().ok().map(Which::Chapter)
            }
        }

        fn text(self, s: &mut State) -> &mut TextEdit {
            let ui = &mut s.review_ui.chapters;
            match self {
                Which::Line => &mut ui.draft_text,
                Which::Chapter(_) => &mut ui.section_text,
                Which::Global => &mut ui.global_text,
            }
        }

        /// The saved comment this composer is editing, if it isn't writing a new one.
        pub fn editing(self, s: &State) -> Option<u64> {
            let ui = &s.review_ui.chapters;
            match self {
                Which::Line => ui.draft.as_ref().and_then(|d| d.editing),
                Which::Chapter(_) => ui.section_draft.and_then(|(_, e)| e),
                Which::Global => ui.global_draft.flatten(),
            }
        }

        pub fn is_open(self, s: &State) -> bool {
            let ui = &s.review_ui.chapters;
            match self {
                Which::Line => ui.draft.is_some(),
                Which::Chapter(ci) => ui.section_draft.is_some_and(|(c, _)| c == ci),
                Which::Global => ui.global_draft.is_some(),
            }
        }
    }

    /// Whether card `ci` holds `path`.
    fn card_has_file(g: &Guide, ci: usize, path: &str) -> bool {
        let n = g.sections.len();
        if ci < n {
            g.sections[ci].diffs.iter().any(|d| d.file == path)
        } else if ci == n {
            g.unplaced.iter().any(|f| f == path)
        } else {
            g.tests.iter().any(|d| d.file == path)
        }
    }

    /// The composer open on the screen in view, if any: the line composer in the
    /// code on show, else the chapter's or the Global comment tab's.
    pub fn open_here(s: &State) -> Option<Which> {
        let r = s.review.as_ref()?;
        let g = r.guide.as_ref()?;
        let ui = &s.review_ui.chapters;
        let (stop, act) = frame::current(s);
        let compact = frame::is_compact(s);
        let guide_shown = !compact || s.review_ui.frame.show_left;
        let work_shown = !compact || !s.review_ui.frame.show_left;
        let tab = frame::left_tab(s, r, g, stop);
        if frame::showing_full_diff(s) && ui.draft.is_some() {
            return Some(Which::Line);
        }
        if let Stop::Card(ci) = stop {
            let code_on_show = work_shown && (frame::acts_of(g, ci) == 1 || act == frame::READ);
            if ui.draft.as_ref().is_some_and(|d| code_on_show && card_has_file(g, ci, &d.file)) {
                return Some(Which::Line);
            }
            if Which::Chapter(ci).is_open(s) && guide_shown && tab == LeftTab::Main {
                return Some(Which::Chapter(ci));
            }
        }
        (ui.global_draft.is_some() && guide_shown && tab == LeftTab::Global).then_some(Which::Global)
    }

    /// Where a composer's draft is kept. The line composer has one key wherever it
    /// opens, so its drafts are told apart by the line they sit under.
    fn draft_id(s: &State, w: Which) -> String {
        match (w, s.review_ui.chapters.draft.as_ref()) {
            (Which::Line, Some(d)) => format!("{LINE_COMPOSER}|{}|{:?}|{}", d.file, d.side, d.end),
            _ => w.key(),
        }
    }

    /// Put aside what composer `w` holds, before it closes without saving. An
    /// edit of a saved comment isn't kept: the comment itself is still there.
    pub fn keep(s: &mut State, w: Which) {
        if !w.is_open(s) || w.editing(s).is_some() {
            return;
        }
        let id = draft_id(s, w);
        let held = w.text(s).text.clone();
        let kept = &mut s.review_ui.shell.kept_drafts;
        if held.trim().is_empty() {
            kept.remove(&id);
        } else {
            kept.insert(id, held);
        }
    }

    /// Composer `w` is being saved: nothing is kept for it any more.
    pub fn forget(s: &mut State, w: Which) {
        if w.is_open(s) && w.editing(s).is_none() {
            let id = draft_id(s, w);
            s.review_ui.shell.kept_drafts.remove(&id);
        }
    }

    /// What was put aside for composer `w`, where it is open now.
    pub fn kept(s: &State, w: Which) -> Option<String> {
        s.review_ui.shell.kept_drafts.get(&draft_id(s, w)).cloned()
    }

    /// Composer `w` just opened empty: give it back what it held when it was cancelled.
    pub fn restore(s: &mut State, w: Which) {
        if !w.is_open(s) || w.editing(s).is_some() || !w.text(s).text.is_empty() {
            return;
        }
        if let Some(held) = kept(s, w) {
            let field = w.text(s);
            *field = TextEdit::new(held);
            field.focused = true;
        }
    }

    /// The control that opened composer `w`, and takes focus back when it closes:
    /// the line's number, the "Comment on …" row, or the comment's Edit button.
    pub fn opener(s: &State, w: Which) -> Option<String> {
        let editing = w.editing(s);
        Some(match (w, editing) {
            (Which::Line, Some(id)) => format!("review/lc/{id}/edit"),
            (Which::Line, None) => {
                let d = s.review_ui.chapters.draft.as_ref()?;
                let fi = s.review.as_ref()?.files.iter().position(|f| f.path == d.file)?;
                chapters::gutter_key(fi, d.side, d.end)
            }
            (Which::Chapter(_), Some(id)) => format!("review/sc/{id}/edit"),
            (Which::Chapter(ci), None) => format!("review/card/{ci}/comment"),
            (Which::Global, Some(id)) => format!("review/gc/{id}/edit"),
            (Which::Global, None) => "review/global/add".into(),
        })
    }

    /// Close composer `w` without saving, keeping what it holds (the review's Esc
    /// while the composer is open but doesn't have focus).
    pub fn close(s: &mut State, w: Which, tx: &mut Tx) {
        let back = opener(s, w);
        keep(s, w);
        let ui = &mut s.review_ui.chapters;
        match w {
            Which::Line => {
                ui.draft = None;
                ui.draft_text = TextEdit::default();
            }
            Which::Chapter(_) => {
                ui.section_draft = None;
                ui.section_text = TextEdit::default();
            }
            Which::Global => {
                ui.global_draft = None;
                ui.global_text = TextEdit::default();
            }
        }
        closed(s, back, tx);
    }

    /// A composer just closed: note when (an Esc right after is the same reflex,
    /// see `review::on_key`) and hand focus back to what opened it.
    pub fn closed(s: &mut State, back: Option<String>, tx: &mut Tx) {
        s.review_ui.shell.closed_at = Some(tx.clock());
        if let Some(key) = back {
            let ring = tx.by_keys();
            tx.focus(key, ring);
        }
    }

    /// Typed text that reached the review's keys while composer `w` is open:
    /// it belongs in the composer, which takes focus and comes into view.
    pub fn type_into(s: &mut State, w: Which, typed: &str, tx: &mut Tx) {
        let field = w.text(s);
        field.insert(typed);
        field.focused = true;
        let key = w.key();
        tx.focus(format!("{key}/input"), false);
        tx.scroll_into_view(key);
    }
}

// ---------------------------------------------------------------------------
// Scroll memory: each pane reopens where it was left

thread_local! {
    /// Where each pane of the open review was scrolled to, by [`scroll_slot`].
    /// A scroll observer can't write to `State`, so the offsets live here.
    static SCROLL: RefCell<BTreeMap<String, f32>> = const { RefCell::new(BTreeMap::new()) };
}

/// What shares one remembered offset. A work pane is per screen. The guide
/// column's tabs show the same text on every act of a chapter (Chapter) or on
/// every stop (Whiteboard, Last review, Global comment), so they share theirs.
fn scroll_slot(key: &str) -> String {
    if let Some((id, tab)) = key.strip_prefix("review/left/scroll/").and_then(|rest| rest.split_once('/')) {
        return match tab {
            "Main" => format!("review/left/scroll/{}/Main", id.split('.').next().unwrap_or(id)),
            _ => format!("review/left/scroll/{tab}"),
        };
    }
    key.to_owned()
}

fn forget_scroll() {
    SCROLL.with(|m| m.borrow_mut().clear());
}

/// Reset per-guide screen state when a newly generated or restored guide lands in the frame
/// (including Regenerate, where chapter/decision/prompt indices may have changed).
pub(super) fn reset_guide_screen_state(s: &mut State) {
    s.review_ui.frame = Default::default();
    s.review_ui.shell.active_chapter = 0;
    let ch = &mut s.review_ui.chapters;
    ch.draft = None;
    ch.draft_text = Default::default();
    ch.section_draft = None;
    ch.section_text = Default::default();
    ch.global_draft = None;
    ch.global_text = Default::default();
    ch.highlight = None;
    ch.seen_reveal = None;
    ch.scroll_to = None;
    ch.advance_after_confirm = None;
    let wb = &mut s.review_ui.whiteboard;
    wb.open_decision = None;
    wb.hardest_shown = false;
    wb.hardest_graded = None;
    wb.quiz_open = false;
    wb.quiz_at = 0;
    wb.misread_confirm = None;
    wb.revealed = None;
    wb.reveal_from = None;
    let deep = &mut s.review_ui.deep;
    deep.drafts.clear();
    deep.pending.clear();
    deep.grading.clear();
    deep.failed.clear();
    // Chapter drafts are keyed only by chapter index, which may refer to a different chapter in a new guide.
    s.review_ui
        .shell
        .kept_drafts
        .retain(|key, _| !key.starts_with("review/card/"));
}

/// Reset all per-guide view state when switching to a different target's guide.
pub(super) fn reset_view_state(s: &mut State) {
    reset_guide_screen_state(s);
    s.review_ui.chapters = Default::default();
    s.review_ui.whiteboard = Default::default();
    s.review_ui.deep.opened.clear();
    s.review_ui.shell.kept_drafts.clear();
    s.review_ui.shell.closed_at = None;
    forget_scroll();
}

/// Where the pane keyed `key` was left.
#[cfg(test)]
pub(crate) fn remembered_scroll(key: &str) -> Option<f32> {
    SCROLL.with(|m| m.borrow().get(&scroll_slot(key)).copied())
}

/// Make the scroll viewport `pane`, keyed `key`, reopen where it was left:
/// leaving a screen (L then H, Esc then J, another route and back) no longer
/// loses the reader's place. A reveal that is on its way (`chapters.scroll_to`)
/// wins over the remembered offset.
///
/// Call it on the viewport itself, before a kit scroll bar wraps it.
pub(crate) fn remember_scroll(key: &str, pane: El) -> El {
    let slot = scroll_slot(key);
    let key = key.to_owned();
    let restore_slot = slot.clone();
    pane.chain_scroll_offset(move |at| {
        // `None` is a first layout, a resize or a rebuilt handler: not the
        // reader moving, and on a fresh pane it would overwrite the place.
        if at.source == ScrollSource::None {
            return;
        }
        SCROLL.with(|m| {
            let mut m = m.borrow_mut();
            match m.get_mut(&slot) {
                Some(y) => *y = at.offset[1],
                None => {
                    m.insert(slot.clone(), at.offset[1]);
                }
            }
        });
    })
    .on_mount(move |s: &mut State, tx: &mut Tx| {
        if s.review_ui.chapters.scroll_to.is_some() {
            return;
        }
        let y = SCROLL.with(|m| m.borrow().get(&restore_slot).copied());
        if let Some(y) = y.filter(|y| *y > 0.5) {
            tx.scroll_to_y(key.clone(), y);
        }
    })
}

// ---------------------------------------------------------------------------
// Lifecycle internals

/// Patch for a target: the PR's files, the working tree, or the branch's own commits.
fn files_for(s: &State, target: &ReviewTarget) -> Vec<FileDiff> {
    match target {
        ReviewTarget::PullRequest(1485) => shell_guide::pr_1485_files(),
        ReviewTarget::PullRequest(n) => {
            s.pull_requests.iter().find(|p| p.number == *n).map(|p| p.files.clone()).unwrap_or_default()
        }
        ReviewTarget::LocalChanges => s.changes.iter().map(|c| c.diff.clone()).collect(),
        ReviewTarget::Branch => {
            let mut files: Vec<FileDiff> = Vec::new();
            let mut own: Vec<&Commit> = s.commits.iter().filter(|c| c.unpushed).collect();
            if own.is_empty() {
                own = s.commits.iter().take(1).collect();
            }
            for c in own.iter().rev() {
                for f in &c.files {
                    files.retain(|g| g.path != f.path);
                    files.push(f.clone());
                }
            }
            files
        }
    }
}

/// Start (or restart) "Writing the guide" for `s.review`.
fn begin_generating(s: &mut State, now: f64, tx: &mut Tx) {
    s.review_ui.frame = Default::default();
    forget_scroll();
    let Some(r) = s.review.as_mut() else { return };
    let script: Vec<String> = match r.target {
        ReviewTarget::PullRequest(1482) => mock_guide::PROGRESS.iter().map(|l| l.to_string()).collect(),
        ReviewTarget::PullRequest(_) => shell_guide::progress_lines(&r.files, true),
        _ => shell_guide::progress_lines(&r.files, false),
    };
    let first = now + 0.2;
    let until = first + script.len() as f64 * shell_guide::STEP;
    r.status = ReviewStatus::Generating { started: now, until, progress: Vec::new() };
    let ui = &mut s.review_ui.shell;
    ui.script = script;
    ui.next_step = first;
    ui.last_step_at = now;
    ui.now = now;
    tx.wake_at(first);
}

/// Generation is done: fill the guide (or fail).
fn finish(s: &mut State) {
    let fail = std::mem::take(&mut s.review_ui.shell.fail_next);
    let title_intent = match s.review.as_ref().map(|r| r.target.clone()) {
        Some(ReviewTarget::PullRequest(n)) => {
            let (title, body) = match s.pull_requests.iter().find(|p| p.number == n) {
                Some(p) => (p.title.clone(), p.body.clone()),
                None => {
                    let layer = mock_guide::pr_1482_stack().into_iter().find(|l| l.number == n);
                    let title = layer.map(|l| l.title).unwrap_or_else(|| format!("Pull request #{n}"));
                    (title.clone(), title)
                }
            };
            let intent = body.split("\n\n").next().unwrap_or(&title).trim().to_owned();
            (title, intent)
        }
        Some(ReviewTarget::LocalChanges) => {
            ("Local changes".to_owned(), format!("Uncommitted work on {}. Review it before you commit.", s.branch().name))
        }
        Some(ReviewTarget::Branch) => {
            (s.branch().name.clone(), format!("Everything on {} since it left main.", s.branch().name))
        }
        None => return,
    };
    let Some(r) = s.review.as_mut() else { return };
    if fail {
        r.status = ReviewStatus::Error(ERROR_TEXT.into());
        return;
    }
    if r.files.is_empty() {
        r.status = ReviewStatus::Error("There is nothing to review: the diff is empty.".into());
        return;
    }
    fill_ready(r, title_intent);
    if !s.settings.guide.use_plan {
        // Settings → Guide → "Read my plan" off: nothing was checked against it.
        if let Some(g) = s.review.as_mut().and_then(|r| r.guide.as_mut()) {
            g.plan = None;
            if let Some(w) = g.whiteboard.as_mut() {
                w.deviations.clear();
            }
        }
    }
}

/// Fill a review's guide and the per-guide state, and mark it Ready.
fn fill_ready(r: &mut Review, (title, intent): (String, String)) {
    if r.target == ReviewTarget::PullRequest(1482) {
        r.guide = Some(mock_guide::pr_1482_guide());
        r.carry_over = mock_guide::pr_1482_carry_over();
        r.round_at = "2 days ago".into();
    } else {
        r.guide = Some(shell_guide::small_guide(&title, &intent, &r.files));
    }
    let in_mock_stack = pr_number(r).is_some_and(|n| mock_guide::pr_1482_stack().iter().any(|l| l.number == n));
    if r.stack.is_none() && in_mock_stack {
        r.stack = Some(mock_guide::pr_1482_stack());
    }
    let g = r.guide.as_ref().expect("guide just set");
    r.reviewed = vec![false; g.sections.len()];
    r.quiz_answers = vec![None; g.whiteboard.as_ref().map_or(0, |w| w.quiz.len())];
    r.status = ReviewStatus::Ready;
}

/// Write the open review's progress into its stack layer, and return the stack.
fn save_stack_progress(s: &mut State) -> Option<Vec<StackLayer>> {
    let r = s.review.as_mut()?;
    let n = pr_number(r);
    let reviewed = r.reviewed_count();
    let chapters = r.guide.as_ref().map(|g| g.sections.len());
    let posted = r.has_posted();
    let st = r.stack.as_mut()?;
    if let Some(l) = st.iter_mut().find(|l| Some(l.number) == n) {
        if let Some(c) = chapters {
            l.reviewed = reviewed;
            l.chapters = c;
        }
        l.posted |= posted;
    }
    Some(st.clone())
}

/// Keep the open review's guide for next time (a "cached guide").
fn stash_current(s: &mut State) {
    // A real guide stays with its session (`job`), not in the demo's cache.
    if s.review.as_ref().is_some_and(|r| r.real.is_some()) {
        return;
    }
    let Some(mut r) = s.review.take() else { return };
    if r.guide.is_none() {
        return;
    }
    match r.submitted.take() {
        // Printed: its comments and ticks went with it.
        Some(Submitted::Printed { .. }) => {
            r.line_comments.clear();
            r.section_comments.clear();
            r.global_comments.clear();
            r.reviewed.iter_mut().for_each(|x| *x = false);
        }
        // Posted: the comments stay, marked as posted (`Review::posted` says
        // which), so coming back shows what is on the pull request and a
        // follow-up sends only what is new.
        Some(Submitted::Posted { .. }) | None => {}
    }
    let cache = &mut s.review_ui.shell.cache;
    cache.retain(|c| c.review.target != r.target);
    let mut frame = std::mem::take(&mut s.review_ui.frame);
    frame.picker_open = false;
    frame.ready_focused = false;
    cache.push(CachedGuide { review: r, frame, chapter: s.review_ui.shell.active_chapter });
}

/// Local / branch "Approve" and "Send feedback": print the review.
fn print_review(s: &mut State, approved: bool) {
    let Some(r) = s.review.as_mut() else { return };
    if r.guide.is_none() {
        return;
    }
    let comments = r.total_comments();
    r.submitted = Some(Submitted::Printed { approved, comments });
    // A real guide's review was sent: the next revision carries it over.
    job::remember::record_round(s, None);
}

/// "Finish stack": print the whole stack's feedback.
fn finish_stack(s: &mut State) {
    let Some(r) = s.review.as_ref() else { return };
    // What is already on a pull request is not printed again: only the
    // comments still to post (all of an unposted layer's; the new and the
    // edited of a posted one).
    let comments = r.unsent().total()
        + s.review_ui.shell.cache.iter().map(|c| &c.review).filter(|r| r.stack.is_some()).map(|r| r.unsent().total()).sum::<usize>();
    if let Some(r) = s.review.as_mut() {
        r.submitted = Some(Submitted::Printed { approved: comments == 0, comments });
    }
}

/// Done screen "Back to pull requests" / "Back to changes".
fn leave(s: &mut State) {
    if s.review.as_ref().is_some_and(|r| r.real.is_some()) {
        return job::back(s);
    }
    save_stack_progress(s);
    match s.review.as_ref().and_then(pr_number) {
        Some(n) if s.pull_requests.iter().any(|p| p.number == n) => crate::views::pull_requests::guided::back(s),
        Some(_) => s.navigate(Route::PullRequests(PrFilter::WaitingOnYou)),
        None => s.navigate(Route::Changes),
    }
    stash_current(s);
}

/// Error page "Try again".
fn retry(s: &mut State, tx: &mut Tx) {
    match job::shown(s).map(|x| &x.phase) {
        Some(job::Phase::Unreadable(_)) => job::reread(s, tx),
        Some(_) => job::generate(s, tx),
        None => regenerate(s, tx),
    }
}

/// The review as Markdown: decision, summary comments, chapter comments, line comments.
fn review_markdown(s: &State, r: &Review) -> String {
    let with = |text: &str, sev: crate::guide::Severity| match sev {
        crate::guide::Severity::ShouldFix => text.trim().to_owned(),
        other => format!("**{}:** {}", other.label(), text.trim()),
    };
    let title = r.guide.as_ref().map_or_else(|| "Review".to_owned(), |g| g.title.clone());
    let mut out = format!("# {title}\n\n{}\n", shell_header::source_line(s, r));
    if let Some(Submitted::Printed { approved, .. }) = &r.submitted {
        out.push_str(if *approved { "\nDecision: approve\n" } else { "\nDecision: feedback\n" });
    }
    // What is already on the pull request, as it reads here, is not printed again.
    let unposted = |id: u64, text: &str, sev: crate::guide::Severity| r.post_mark(id, text, sev) != crate::guide::PostMark::Posted;
    let globals: Vec<_> = r.global_comments.iter().filter(|c| unposted(c.id, &c.text, c.severity)).collect();
    let sections: Vec<_> = r.section_comments.iter().filter(|c| unposted(c.id, &c.text, c.severity)).collect();
    let lines: Vec<_> = r.line_comments.iter().filter(|c| unposted(c.id, &c.text, c.severity)).collect();
    if !globals.is_empty() {
        out.push_str("\n## Summary\n\n");
        for c in &globals {
            out.push_str(&format!("{}\n\n", with(&c.text, c.severity)));
        }
    }
    if !sections.is_empty() {
        out.push_str("\n## Chapters\n\n");
        for c in &sections {
            let chapter = r.guide.as_ref().and_then(|g| g.sections.get(c.section)).map_or("Chapter", |sec| sec.title.as_str());
            out.push_str(&format!("- {chapter}: {}\n", with(&c.text, c.severity)));
        }
    }
    if !lines.is_empty() {
        out.push_str("\n## Lines\n\n");
        for c in &lines {
            let at = if c.end > c.start { format!("{}:{}-{}", c.file, c.start, c.end) } else { format!("{}:{}", c.file, c.start) };
            out.push_str(&format!("- `{at}`: {}\n", with(&c.text, c.severity)));
        }
    }
    out
}

/// Printed done screen "Copy review": the review as Markdown on the clipboard.
fn copy_review(s: &mut State, tx: &mut Tx) {
    let Some(r) = s.review.as_ref() else { return };
    let md = review_markdown(s, r);
    tx.copy(md);
    s.toast("Review copied as Markdown", false, tx);
}

// ---------------------------------------------------------------------------
// Scenes (no Tx: build the states directly)

fn scene_review(s: &mut State, target: ReviewTarget) -> &mut Review {
    s.route = Route::Review;
    let files = files_for(s, &target);
    let mut r = Review::new(target, files);
    r.engine = format!("Claude · {}", s.settings.guide.model);
    s.review = Some(r);
    s.review.as_mut().expect("just set")
}

fn scene_ready(s: &mut State, target: ReviewTarget) {
    let title = match &target {
        ReviewTarget::PullRequest(n) => s.pull_requests.iter().find(|p| p.number == *n).map(|p| p.title.clone()),
        _ => None,
    }
    .unwrap_or_else(|| "Local changes".into());
    let intent = format!("Uncommitted work on {}. Review it before you commit.", s.branch().name);
    let r = scene_review(s, target);
    fill_ready(r, (title, intent));
}

pub fn scene_idle(s: &mut State) {
    s.route = Route::Review;
    s.review = None;
}

pub fn scene_fetching(s: &mut State) {
    let r = scene_review(s, ReviewTarget::PullRequest(1482));
    r.status = ReviewStatus::Fetching { until: 1.0e9 };
}

pub fn scene_generating(s: &mut State) {
    let r = scene_review(s, ReviewTarget::PullRequest(1482));
    let shown = 8;
    r.status = ReviewStatus::Generating {
        started: -72.0,
        until: 1.0e9,
        progress: mock_guide::PROGRESS[..shown].iter().map(|l| l.to_string()).collect(),
    };
    let ui = &mut s.review_ui.shell;
    ui.script = mock_guide::PROGRESS.iter().map(|l| l.to_string()).collect();
    ui.next_step = 1.0e9;
    ui.last_step_at = -14.0;
    ui.now = 0.0;
}

pub fn scene_error(s: &mut State) {
    let r = scene_review(s, ReviewTarget::PullRequest(1482));
    r.status = ReviewStatus::Error(ERROR_TEXT.into());
}

pub fn scene_ready_pr(s: &mut State) {
    scene_ready(s, ReviewTarget::PullRequest(1482));
    if let Some(r) = s.review.as_mut() {
        r.reviewed[0] = true;
    }
    s.review_ui.shell.active_chapter = 1;
}

pub fn scene_local(s: &mut State) {
    scene_ready(s, ReviewTarget::LocalChanges);
}

pub fn scene_done_posted(s: &mut State) {
    scene_ready(s, ReviewTarget::PullRequest(1482));
    if let Some(r) = s.review.as_mut() {
        r.stack = None;
        r.record_post(0.0, crate::guide::ReviewAction::Comment, true);
        r.submitted = Some(Submitted::Posted { action: crate::guide::ReviewAction::Comment, inline: 3 });
    }
}

pub fn scene_done_printed(s: &mut State) {
    scene_ready(s, ReviewTarget::LocalChanges);
    if let Some(r) = s.review.as_mut() {
        r.submitted = Some(Submitted::Printed { approved: true, comments: 0 });
    }
}

pub fn scene_stack_banner(s: &mut State) {
    scene_ready(s, ReviewTarget::PullRequest(1482));
    if let Some(r) = s.review.as_mut() {
        r.record_post(0.0, crate::guide::ReviewAction::Comment, true);
        r.submitted = Some(Submitted::Posted { action: crate::guide::ReviewAction::Comment, inline: 2 });
    }
}

// ---------------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime};

    use super::*;
    use crate::guide::GlobalComment;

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

    fn status(rt: &Runtime<State>) -> ReviewStatus {
        rt.state.review.as_ref().expect("a review is open").status.clone()
    }

    #[test]
    fn pr_review_fetches_generates_then_is_ready() {
        let mut rt = app();
        rt.update(|s, tx| start(s, ReviewTarget::PullRequest(1482), tx));
        run(&mut rt, 0.2);
        assert_eq!(rt.state.route, Route::Review);
        assert!(matches!(status(&rt), ReviewStatus::Fetching { .. }));

        run(&mut rt, 1.5);
        let ReviewStatus::Generating { progress, .. } = status(&rt) else { panic!("generating after the fetch") };
        assert!(!progress.is_empty(), "progress lines appear");

        run(&mut rt, 8.0);
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.status, ReviewStatus::Ready);
        let g = r.guide.as_ref().expect("a guide");
        assert_eq!(r.reviewed.len(), g.sections.len());
        assert!(r.stack.is_some(), "#1482 sits in a stack");
        assert!(!r.carry_over.is_empty());
    }

    #[test]
    fn local_changes_get_a_small_guide_and_print_on_approve() {
        let mut rt = app();
        rt.update(|s, tx| start(s, ReviewTarget::LocalChanges, tx));
        run(&mut rt, 0.2);
        assert!(matches!(status(&rt), ReviewStatus::Generating { .. }), "no fetch for local changes");
        run(&mut rt, 6.0);
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.status, ReviewStatus::Ready);
        let g = r.guide.as_ref().unwrap();
        assert_eq!(g.sections.len(), 2, "two chapters");
        assert!(r.stack.is_none());

        // Send feedback needs a comment; Approve prints.
        assert!(rt.find("review/send-feedback").is_some());
        rt.click("review/approve");
        run(&mut rt, 0.2);
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.submitted, Some(Submitted::Printed { approved: true, comments: 0 }));
        assert!(rt.find("review/done").is_some(), "the done screen shows");

        rt.click("review/done/back");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.route, Route::Changes);
    }

    #[test]
    fn send_feedback_prints_the_comments() {
        let mut rt = app();
        rt.update(|s, tx| start(s, ReviewTarget::LocalChanges, tx));
        run(&mut rt, 6.0);
        rt.update(|s, _| {
            let r = s.review.as_mut().unwrap();
            r.global_comments.push(GlobalComment { id: 1, text: "Name it timeout".into(), severity: Default::default() });
        });
        run(&mut rt, 0.1);
        rt.click("review/send-feedback");
        run(&mut rt, 0.2);
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.submitted, Some(Submitted::Printed { approved: false, comments: 1 }));
    }

    #[test]
    fn reopening_the_same_target_uses_the_cached_guide() {
        let mut rt = app();
        rt.update(|s, tx| start(s, ReviewTarget::LocalChanges, tx));
        run(&mut rt, 6.0);
        rt.update(|s, tx| start(s, ReviewTarget::PullRequest(1479), tx));
        run(&mut rt, 0.1);
        assert!(matches!(status(&rt), ReviewStatus::Fetching { .. }));
        rt.update(|s, tx| start(s, ReviewTarget::LocalChanges, tx));
        run(&mut rt, 0.1);
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.status, ReviewStatus::Ready, "straight to ready");
        assert!(r.cached);
    }

    #[test]
    fn a_failed_guide_can_be_tried_again() {
        let mut rt = app();
        rt.update(|s, tx| {
            s.review_ui.shell.fail_next = true;
            start(s, ReviewTarget::LocalChanges, tx);
        });
        run(&mut rt, 6.0);
        assert!(matches!(status(&rt), ReviewStatus::Error(_)));
        rt.click("review/try-again");
        run(&mut rt, 6.0);
        assert_eq!(status(&rt), ReviewStatus::Ready);
    }

    #[test]
    fn stack_layers_swap_the_pull_request() {
        let mut rt = app();
        rt.update(scene_ready_pr_tx);
        run(&mut rt, 0.2);
        rt.click("review/stack/1485");
        run(&mut rt, 0.2);
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.target, ReviewTarget::PullRequest(1485));
        assert!(r.stack.is_some(), "the stack carries over");
        run(&mut rt, 8.0);
        assert_eq!(status(&rt), ReviewStatus::Ready);
        let layer = rt.state.review.as_ref().unwrap().stack.as_ref().unwrap().iter().find(|l| l.number == 1482).cloned();
        assert_eq!(layer.unwrap().reviewed, 1, "#1482's progress was kept");
    }

    fn scene_ready_pr_tx(s: &mut State, _tx: &mut Tx) {
        scene_ready_pr(s);
    }

    #[test]
    fn idle_link_opens_known_prs_and_names_unknown_ones() {
        let mut rt = app();
        rt.update(|s, _| scene_idle(s));
        run(&mut rt, 0.2);
        rt.update(|s, _| s.review_ui.shell.link = TextEdit::new("#9999"));
        run(&mut rt, 0.1);
        rt.click("review/link-open");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.shell.link_error.as_deref(), Some("Could not open that pull request: #9999 was not found."));
        rt.update(|s, _| s.review_ui.shell.link = TextEdit::new("https://github.com/acme/payments-api/pull/1485"));
        run(&mut rt, 0.1);
        rt.click("review/link-open");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review.as_ref().map(|r| r.target.clone()), Some(ReviewTarget::PullRequest(1485)));
    }

    #[test]
    fn printed_review_can_be_copied() {
        let mut rt = app();
        rt.update(|s, _| scene_done_printed(s));
        run(&mut rt, 0.2);
        rt.click("review/done/copy");
        run(&mut rt, 0.2);
        assert!(rt.state.toasts.iter().any(|t| t.message.contains("copied")));
    }

    // --- Keys, composers and scroll memory on the Ready frame ---

    use rune::{Key, KeyEvent, Mods};

    use super::frame::{LeftTab, Stop};

    fn ready(size: (f32, f32)) -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime(size, Env::new(true, 1.0));
        rt.update(|s, _| dialogs::ready_1482(s));
        run(&mut rt, 0.2);
        rt
    }

    fn press(rt: &mut Runtime<State>, key: Key) {
        rt.key(KeyEvent { key, mods: Mods::default() });
        run(rt, 0.1);
    }

    fn type_text(rt: &mut Runtime<State>, text: &str) {
        for c in text.chars() {
            press(rt, Key::Text(c.to_string()));
        }
    }

    fn at(rt: &Runtime<State>) -> (Stop, usize) {
        frame::current(&rt.state)
    }

    fn focused(rt: &Runtime<State>) -> Vec<String> {
        rt.elements().into_iter().filter(|e| e.focused).filter_map(|e| e.key).collect()
    }

    /// Whether focus is on, or inside, the element keyed `key` (a text field's
    /// focus is on its inner input).
    fn focus_in(rt: &Runtime<State>, key: &str) -> bool {
        let seg = key.replace('/', "%2F");
        rt.elements().into_iter().any(|e| e.focused && e.path.contains(&seg))
    }

    /// The first line number of the code on show that takes a comment.
    fn a_line(rt: &Runtime<State>) -> String {
        rt.elements()
            .into_iter()
            .filter_map(|e| e.key)
            .find(|k| {
                k.strip_prefix("review/f")
                    .and_then(|r| r.split_once("/a"))
                    .is_some_and(|(f, n)| f.parse::<usize>().is_ok() && n.parse::<u32>().is_ok())
            })
            .expect("a commentable line is on show")
    }

    #[test]
    fn brackets_arrows_and_caps_lock_drive_the_guide() {
        let mut rt = ready((1440.0, 900.0));
        // Caps Lock: a capital with no Shift held is still the J key.
        press(&mut rt, Key::Text("J".into()));
        assert_eq!(at(&rt), (Stop::Card(0), 0));
        press(&mut rt, Key::Text("]".into()));
        assert_eq!(at(&rt), (Stop::Card(1), 0));
        press(&mut rt, Key::Right);
        assert_eq!(at(&rt), (Stop::Card(1), frame::READ), "→ is L: the next screen");
        press(&mut rt, Key::Left);
        assert_eq!(at(&rt), (Stop::Card(1), 0), "← is H");
        press(&mut rt, Key::Text("[".into()));
        assert_eq!(at(&rt), (Stop::Card(0), 0));
        // Shift+J is not J.
        rt.key(KeyEvent { key: Key::Text("J".into()), mods: Mods { shift: true, ..Mods::default() } });
        run(&mut rt, 0.1);
        assert_eq!(at(&rt), (Stop::Card(0), 0));
    }

    #[test]
    fn typing_a_line_comment_never_moves_the_guide() {
        let mut rt = ready((1440.0, 900.0));
        rt.update(|s, _| frame::go(s, Stop::Card(1), frame::READ));
        run(&mut rt, 0.2);
        let line = a_line(&rt);
        rt.click(&line);
        run(&mut rt, 0.2);
        assert!(rt.find("review/composer").is_some());
        assert!(focus_in(&rt, "review/composer/input"), "the composer has the keyboard: {:?}", focused(&rt));
        type_text(&mut rt, "why jwhl");
        assert_eq!(at(&rt), (Stop::Card(1), frame::READ), "J W H L typed into a comment stay in the comment");
        assert_eq!(rt.state.review_ui.frame.left, LeftTab::Main);
        assert_eq!(rt.state.review_ui.chapters.draft_text.text, "why jwhl");
    }

    #[test]
    fn a_composer_that_lost_focus_still_takes_what_is_typed() {
        let mut rt = ready((1440.0, 900.0));
        rt.update(|s, _| frame::go(s, Stop::Card(1), frame::READ));
        run(&mut rt, 0.2);
        rt.click("review/card/1/comment");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.chapters.section_draft, Some((1, None)));
        // A click on empty space drops focus; the composer is still open.
        rt.update(|_, tx| tx.blur());
        run(&mut rt, 0.1);
        assert!(!focus_in(&rt, "review/card/1/composer"), "{:?}", focused(&rt));
        type_text(&mut rt, "wh");
        assert_eq!(at(&rt), (Stop::Card(1), frame::READ), "H did not step back");
        assert_eq!(rt.state.review_ui.frame.left, LeftTab::Main, "W did not open the whiteboard");
        assert_eq!(rt.state.review_ui.chapters.section_text.text, "wh", "the letters went into the composer");
        assert!(focus_in(&rt, "review/card/1/composer/input"), "which has the keyboard again");
    }

    #[test]
    fn esc_closes_one_thing_at_a_time_and_keeps_the_comment() {
        let mut rt = ready((1440.0, 900.0));
        rt.update(|s, _| frame::go(s, Stop::Card(1), frame::READ));
        run(&mut rt, 0.2);
        rt.click("review/card/1/comment");
        run(&mut rt, 0.2);
        type_text(&mut rt, "why here");
        assert_eq!(rt.state.review_ui.chapters.section_text.text, "why here");

        press(&mut rt, Key::Escape);
        assert_eq!(rt.state.review_ui.chapters.section_draft, None, "Esc closes the composer");
        assert_eq!(at(&rt), (Stop::Card(1), frame::READ));
        assert!(focused(&rt).iter().any(|k| k == "review/card/1/comment"), "focus is back on what opened it: {:?}", focused(&rt));
        // The reflex second Esc does not also leave the chapter.
        press(&mut rt, Key::Escape);
        assert_eq!(at(&rt), (Stop::Card(1), frame::READ), "a second Esc right after is swallowed");
        // A deliberate Esc later still goes to the Briefing.
        run(&mut rt, 1.2);
        press(&mut rt, Key::Escape);
        assert_eq!(at(&rt), (Stop::Briefing, 0));

        // Nothing was lost: the composer opens with the text it held.
        rt.update(|s, _| frame::go(s, Stop::Card(1), frame::READ));
        run(&mut rt, 0.2);
        rt.click("review/card/1/comment");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.chapters.section_text.text, "why here");
        // Saving it clears the kept draft.
        rt.click("review/card/1/composer/save");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review.as_ref().unwrap().section_comments.len(), 1);
        assert!(rt.state.review_ui.shell.kept_drafts.is_empty());
        rt.click("review/card/1/comment");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.chapters.section_text.text, "", "a new comment starts empty");
    }

    #[test]
    fn esc_closes_an_open_composer_that_lost_focus() {
        let mut rt = ready((1440.0, 900.0));
        rt.click("review/tab/global");
        run(&mut rt, 0.2);
        rt.click("review/global/add");
        run(&mut rt, 0.2);
        type_text(&mut rt, "jolly well done");
        assert_eq!(at(&rt), (Stop::Briefing, 0), "typing a global comment stays on the Briefing");
        assert_eq!(rt.state.review_ui.chapters.global_text.text, "jolly well done");
        rt.update(|_, tx| tx.blur());
        run(&mut rt, 0.1);
        press(&mut rt, Key::Escape);
        assert_eq!(rt.state.review_ui.chapters.global_draft, None);
        assert_eq!(rt.state.review_ui.frame.left, LeftTab::Global, "Esc closed the composer, not the tab");
        rt.click("review/global/add");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.chapters.global_text.text, "jolly well done", "and kept what it held");
    }

    #[test]
    fn a_line_comment_draft_is_kept_per_line() {
        let mut rt = ready((1440.0, 900.0));
        rt.update(|s, _| frame::go(s, Stop::Card(1), frame::READ));
        run(&mut rt, 0.2);
        let line = a_line(&rt);
        rt.click(&line);
        run(&mut rt, 0.2);
        type_text(&mut rt, "racy");
        rt.click("review/composer/cancel");
        run(&mut rt, 0.2);
        assert!(rt.state.review_ui.chapters.draft.is_none());
        rt.click(&line);
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.chapters.draft_text.text, "racy", "Cancel kept the text for this line");
    }

    #[test]
    fn the_picker_works_from_the_keyboard() {
        let mut rt = ready((1440.0, 900.0));
        rt.click("review/bar/picker");
        run(&mut rt, 0.2);
        assert!(rt.state.review_ui.frame.picker_open);
        assert!(focused(&rt).iter().any(|k| k == "review/picker/briefing"), "focus moves into the list: {:?}", focused(&rt));

        // Arrows move the highlight; they don't jump or close the list.
        press(&mut rt, Key::Down);
        press(&mut rt, Key::Down);
        assert!(rt.state.review_ui.frame.picker_open);
        assert_eq!(at(&rt), (Stop::Briefing, 0));
        assert!(focused(&rt).iter().any(|k| k == "review/picker/1"), "two rows down: {:?}", focused(&rt));
        // J / K move it too, and never change chapter behind the list.
        press(&mut rt, Key::Text("k".into()));
        assert!(focused(&rt).iter().any(|k| k == "review/picker/0"), "{:?}", focused(&rt));
        assert_eq!(at(&rt), (Stop::Briefing, 0));
        press(&mut rt, Key::Text("j".into()));
        press(&mut rt, Key::Text("w".into()));
        assert_eq!(rt.state.review_ui.frame.left, LeftTab::Main, "W is not the whiteboard while the list is open");
        // Enter opens the row.
        press(&mut rt, Key::Enter);
        assert_eq!(at(&rt), (Stop::Card(1), 0));
        assert!(!rt.state.review_ui.frame.picker_open);

        // Esc closes it, stays put, and hands focus back to the trigger.
        rt.click("review/bar/picker");
        run(&mut rt, 0.2);
        press(&mut rt, Key::Escape);
        assert!(!rt.state.review_ui.frame.picker_open);
        assert_eq!(at(&rt), (Stop::Card(1), 0));
        assert!(focused(&rt).iter().any(|k| k == "review/bar/picker"), "{:?}", focused(&rt));
        // Tab closes it too, instead of walking on with the list still open.
        rt.click("review/bar/picker");
        run(&mut rt, 0.2);
        press(&mut rt, Key::Tab);
        assert!(!rt.state.review_ui.frame.picker_open);
    }

    #[test]
    fn in_one_column_esc_goes_back_to_the_work_first() {
        let mut rt = ready((960.0, 600.0));
        rt.update(|s, _| {
            frame::go(s, Stop::Card(1), frame::READ);
            frame::show_tab(s, LeftTab::LastReview);
        });
        run(&mut rt, 0.2);
        assert!(frame::is_compact(&rt.state) && rt.state.review_ui.frame.show_left);
        press(&mut rt, Key::Escape);
        assert_eq!(at(&rt), (Stop::Card(1), frame::READ), "still in the chapter");
        assert!(!rt.state.review_ui.frame.show_left, "back on the code");
        press(&mut rt, Key::Escape);
        assert_eq!(at(&rt), (Stop::Briefing, 0), "then the Briefing");
    }

    #[test]
    fn a_pane_reopens_where_it_was_left() {
        let mut rt = ready((1440.0, 900.0));
        rt.update(|s, _| frame::go(s, Stop::Card(1), frame::READ));
        run(&mut rt, 0.2);
        let pane = "review/work/scroll/1.1";
        assert!(rt.find(pane).is_some());
        rt.update(|_, tx| tx.scroll_to_y("review/work/scroll/1.1", 240.0));
        run(&mut rt, 0.2);
        let y = rt.scroll_offset_f64(pane).expect("the pane scrolls").1;
        assert!((y - 240.0).abs() < 1.0, "scrolled to {y}");
        assert_eq!(remembered_scroll(pane).map(f32::round), Some(240.0));

        // L then H: the code is where it was.
        press(&mut rt, Key::Text("l".into()));
        assert!(rt.find(pane).is_none(), "another screen's pane");
        press(&mut rt, Key::Text("h".into()));
        run(&mut rt, 0.2);
        let back = rt.scroll_offset_f64(pane).expect("the pane is back").1;
        assert!((back - 240.0).abs() < 1.0, "reopened at {back}, not at the top");

        // Esc, then back by the picker's keys: the same.
        run(&mut rt, 1.2);
        press(&mut rt, Key::Escape);
        assert_eq!(at(&rt), (Stop::Briefing, 0));
        rt.update(|s, _| frame::go_stop(s, Stop::Card(1)));
        run(&mut rt, 0.2);
        let again = rt.scroll_offset_f64(pane).expect("the pane is back").1;
        assert!((again - 240.0).abs() < 1.0, "reopened at {again}");
    }

    #[test]
    fn panes_share_their_place_where_they_show_the_same_text() {
        assert_eq!(scroll_slot("review/work/scroll/1.1"), "review/work/scroll/1.1", "the work is per screen");
        assert_eq!(scroll_slot("review/left/scroll/1.0/Main"), scroll_slot("review/left/scroll/1.2/Main"), "a chapter's tab, on every act");
        assert_ne!(scroll_slot("review/left/scroll/1.0/Main"), scroll_slot("review/left/scroll/2.0/Main"));
        assert_eq!(scroll_slot("review/left/scroll/briefing/LastReview"), scroll_slot("review/left/scroll/1.1/LastReview"));
        assert_eq!(scroll_slot("review/left/scroll/wb"), "review/left/scroll/wb");
    }

    #[test]
    fn a_reference_in_another_chapter_offers_the_way_back() {
        let mut rt = ready((1440.0, 900.0));
        rt.update(|s, _| frame::go(s, Stop::Card(1), frame::EXPLAIN));
        run(&mut rt, 0.2);
        assert!(rt.find("review/bar/back").is_none());
        // The client lives in chapter 01; the reader is on chapter 02 · Explain it.
        rt.update(|s, tx| {
            let cr = crate::guide::CodeRef { file: mock_guide::CLIENT.into(), start: 29, end: 31 };
            whiteboard::reveal(s, &cr, tx);
        });
        run(&mut rt, 0.3);
        assert_eq!(at(&rt), (Stop::Card(0), 0), "the lines are in chapter 01");
        assert_eq!(whiteboard::came_from(&rt.state), Some((Stop::Card(1), frame::EXPLAIN)));
        assert!(rt.find("review/bar/back").is_some(), "the bar offers the way back");
        rt.click("review/bar/back");
        run(&mut rt, 0.2);
        assert_eq!(at(&rt), (Stop::Card(1), frame::EXPLAIN));
        assert!(rt.find("review/bar/back").is_none());

        // The same reference pressed again works again; moving on by other
        // means forgets where it was pressed.
        rt.update(|s, tx| {
            let cr = crate::guide::CodeRef { file: mock_guide::CLIENT.into(), start: 29, end: 31 };
            whiteboard::reveal(s, &cr, tx);
        });
        run(&mut rt, 0.3);
        assert!(rt.find("review/bar/back").is_some());
        press(&mut rt, Key::Text("j".into()));
        press(&mut rt, Key::Text("k".into()));
        assert_eq!(at(&rt), (Stop::Card(0), 0));
        assert!(rt.find("review/bar/back").is_none(), "back on the same screen later, the offer is gone");
    }

    #[test]
    fn after_a_post_in_a_stack_next_in_stack_leads() {
        let mut rt = app();
        rt.update(|s, _| scene_stack_banner(s));
        run(&mut rt, 0.2);
        assert!(rt.find("review/banner/next").is_some());
        rt.click("review/post");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.dialogs.open, dialogs::Open::None, "Posted is not a second post");
    }

    #[test]
    fn a_guide_reads_the_plan_only_when_the_setting_is_on() {
        let mut rt = app();
        rt.update(|s, tx| start(s, ReviewTarget::PullRequest(1482), tx));
        run(&mut rt, 8.0);
        let g = rt.state.review.as_ref().unwrap().guide.as_ref().unwrap();
        assert!(g.plan.is_some(), "read my plan is on by default");

        let mut rt = app();
        rt.update(|s, tx| {
            s.settings.guide.use_plan = false;
            start(s, ReviewTarget::PullRequest(1482), tx);
        });
        run(&mut rt, 8.0);
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.status, ReviewStatus::Ready);
        let g = r.guide.as_ref().unwrap();
        assert!(g.plan.is_none(), "no plan read");
        assert!(g.whiteboard.as_ref().unwrap().deviations.is_empty(), "so nothing is \"not what you planned\"");
    }
}
