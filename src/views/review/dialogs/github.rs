//! A real guide of a connected pull request and the PR reader keep one review: the
//! pending review the reader shows. The guide's unsent comments are mirrored there as they
//! change, and the reader's own notes come back into the guide (adopted as its line comments),
//! so a comment written on either side shows on both.
//!
//! Post review submits that review through the reader's own path, then reads back what it
//! became on GitHub (`PostedComment::github`). A follow-up sends only `Review::outgoing`: new
//! comments in a new review, and each edited one as an update of what it became (the review
//! comment, or the summary of the review that carried it), never a second copy. The demo
//! workspace (`Review::real` is `None`) keeps its mock post.

use std::collections::BTreeSet;
use std::thread::JoinHandle;

use super::submit::with_severity;
use super::{Open, record_post};
use crate::github::{Edit, Inline, Landed, Repo};
use crate::guide::{
    CommentKind, LineComment, PostMark, PostedComment, PostedReview, Review, ReviewAction, ReviewTarget, Severity, Side, Submitted,
};
use crate::state::State;
use crate::views::pull_requests::{ReviewKind, pending};
use rune::Tx;

/// The pull request the open review is a real guide of. It posts only to GitHub, never
/// through the mock, so it counts even when that PR isn't connected (posting then says why
/// it can't).
pub(super) fn pr(s: &State) -> Option<u32> {
    match s.review.as_ref()? {
        Review {
            target: ReviewTarget::PullRequest(n),
            real: Some(_),
            ..
        } => Some(*n),
        _ => None,
    }
}

/// The connected PR `n` is the reviewer's own.
pub(super) fn own(s: &State, n: u32) -> bool {
    pending::title(s, n).is_some_and(|(_, _, mine)| mine)
}

fn kind(action: ReviewAction) -> ReviewKind {
    match action {
        ReviewAction::Approve => ReviewKind::Approve,
        ReviewAction::RequestChanges => ReviewKind::RequestChanges,
        ReviewAction::Comment => ReviewKind::Comment,
    }
}

/// A chapter's name as its comments are headed: "Everything else" and "Tests" follow the
/// guide's chapters.
fn chapter(r: &Review, section: usize) -> &str {
    let sections = r.guide.as_ref().map_or(&[][..], |g| &g.sections[..]);
    match sections.get(section) {
        Some(sec) => &sec.title,
        None if section == sections.len() => "Everything else",
        None if section == sections.len() + 1 => "Tests",
        None => "Chapter",
    }
}

/// The guide's part of the review summary: its comments on the whole change, then each
/// chapter's under the chapter's name, each with its severity. Only what isn't on the pull
/// request yet.
fn body(r: &Review) -> String {
    // An edited comment updates the summary it went out in: it isn't added again.
    let unsent = |id: u64, text: &str, severity| r.post_mark(id, text, severity) == PostMark::Unsent;
    let mut parts: Vec<String> = r
        .global_comments
        .iter()
        .filter(|c| unsent(c.id, &c.text, c.severity))
        .map(|c| with_severity(&c.text, c.severity))
        .collect();
    let chapters = r
        .section_comments
        .iter()
        .filter(|c| unsent(c.id, &c.text, c.severity));
    let mut order: Vec<usize> = Vec::new();
    for c in chapters.clone() {
        if !order.contains(&c.section) {
            order.push(c.section);
        }
    }
    for section in order {
        let texts: Vec<String> = chapters
            .clone()
            .filter(|c| c.section == section)
            .map(|c| with_severity(&c.text, c.severity))
            .collect();
        parts.push(format!("**{}**\n{}", chapter(r, section), texts.join("\n")));
    }
    parts.join("\n\n")
}

/// A post past the submit button: what it sends and how far it got (`DialogsUi::flight`;
/// `sending` is what the dialog shows of it).
pub(super) struct Flight {
    n: u32,
    /// The repository posted to: what lands is recorded in its PR `n`'s memory when that
    /// review is no longer on show.
    repo: Repo,
    action: ReviewAction,
    /// Comments the new review carries, recorded once it lands.
    news: Vec<PostedComment>,
    /// The file of each new line comment, to learn what it became.
    paths: Vec<(u64, String)>,
    /// Edited comments (each with its GitHub id), recorded once their updates went through.
    edits: Vec<PostedComment>,
    changes: Vec<Edit>,
    /// Edited comments not sent: Slice never learned what they became on GitHub.
    unknown: usize,
    stage: Stage,
}

enum Stage {
    /// Reading back again what the last post became, before planning this one: its read-back
    /// failed, and an edit needs one of its ids.
    Learn(JoinHandle<crate::github::Result<Landed>>),
    /// The review is with the PR reader's submit.
    Review,
    /// The review landed as `posted[index]` (none for edits alone): reading back what
    /// it became, then sending the edits.
    Work { index: Option<usize>, job: JoinHandle<Work> },
}

struct Work {
    landed: Option<crate::github::Result<Landed>>,
    /// The indexes of the edits not sent: where their text is in the summary is unclear.
    edited: crate::github::Result<Vec<usize>>,
}

/// Mirror the open real guide's unsent comments into its connected PR's pending review, after
/// taking in what the reader did there. Not while a post is out: the reader's submit clears
/// the notes it sent, which is not the reader removing them.
fn sync(s: &mut State, tx: &mut Tx) {
    let Some(n) = pr(s) else { return };
    // Its line numbers are another patch's, or its PR another repository's.
    if pending::guide_behind(s, n) || elsewhere(s, n) {
        return;
    }
    if s.review_ui.dialogs.sending.is_none() {
        adopt(s, n, tx);
    }
    let Some(r) = s.review.as_ref() else { return };
    let lines = r
        .line_comments
        .iter()
        .filter(|c| r.post_mark(c.id, &c.text, c.severity) == PostMark::Unsent)
        .map(|c| (c.id, inline_of(c)))
        .collect();
    let body = body(r);
    pending::mirror(s, n, lines, body);
}

fn inline_of(c: &LineComment) -> Inline {
    Inline {
        body: with_severity(&c.text, c.severity),
        path: c.file.clone(),
        left: c.side == Side::Deletions,
        start: c.start,
        end: c.end,
    }
}

/// A note's body as a comment's text and severity: the reverse of [`with_severity`].
fn parse_severity(body: &str) -> (String, Severity) {
    for severity in [Severity::Blocking, Severity::Nit, Severity::ShouldFix] {
        if let Some(text) = body.trim().strip_prefix(&format!("**{}:** ", severity.label())) {
            return (text.trim().to_owned(), severity);
        }
    }
    (body.trim().to_owned(), Severity::ShouldFix)
}

fn set_lines(c: &mut LineComment, line: &Inline) {
    let (text, severity) = parse_severity(&line.body);
    c.file = line.path.clone();
    c.side = if line.left { Side::Deletions } else { Side::Additions };
    c.start = line.start;
    c.end = line.end;
    c.text = text;
    c.severity = severity;
}

/// The reader's side of the one review: their own notes become the guide's line comments, and
/// what they edited or removed of the guide's is edited or removed here too.
fn adopt(s: &mut State, n: u32, tx: &mut Tx) {
    let Some(r) = s.review.as_ref() else { return };
    let unsent: BTreeSet<u64> = r
        .line_comments
        .iter()
        .filter(|c| r.post_mark(c.id, &c.text, c.severity) == PostMark::Unsent)
        .map(|c| c.id)
        .collect();
    // Above every id the review has used, the posted log's included: a new comment must never
    // read as an edit of a posted one.
    let posted = r.posted.iter().flat_map(|p| p.comment_ids()).max().map_or(0, |id| id + 1);
    let mut next = crate::views::review::chapters::next_id(s).max(posted);
    let changes = pending::take_reader_changes(s, n, &unsent, || {
        next += 1;
        next - 1
    });
    // An edit open on a comment the reader removed has nothing left to save into.
    let editing = s.review_ui.chapters.draft.as_ref().and_then(|d| d.editing);
    if editing.is_some_and(|id| changes.removed.contains(&id)) {
        crate::views::review::chapters::lines::cancel_draft(s);
        s.toast("The comment you were editing was removed in Files, so its edit was closed.", true, tx);
    }
    let Some(r) = s.review.as_mut() else { return };
    r.line_comments.retain(|c| !changes.removed.contains(&c.id));
    for (id, line) in &changes.edited {
        if let Some(c) = r.line_comments.iter_mut().find(|c| c.id == *id) {
            set_lines(c, line);
        }
    }
    for (id, line) in &changes.adopted {
        let mut c = LineComment {
            id: *id,
            file: String::new(),
            side: Side::Additions,
            start: 0,
            end: 0,
            text: String::new(),
            severity: Severity::ShouldFix,
            from_last_round: false,
        };
        set_lines(&mut c, line);
        r.line_comments.push(c);
    }
}

/// What a post of PR `n` sends now: the new comments (those it can carry: a line on a file of
/// the PR, a chapter or global comment only with a summary to carry it) and the edited ones,
/// each with the GitHub change that updates it. An edit whose GitHub id was never learned is
/// left out (`unknown`): never sent as a second copy.
fn plan(s: &State, n: u32) -> Option<Plan> {
    let r = s.review.as_ref()?;
    let files = s.github.live.as_ref().and_then(|l| l.prs.iter().find(|p| p.number == n)).map(|p| &p.files[..]).unwrap_or(&[]);
    let with_summary = !s.prs_ui.review.text.trim().is_empty();
    let mut plan = Plan::default();
    for mut c in r.outgoing() {
        if !c.update {
            let file = r.line_comments.iter().find(|l| l.id == c.id).map(|l| &l.file);
            let carried = match c.kind {
                CommentKind::Line => file.is_some_and(|file| files.iter().any(|f| &f.path == file)),
                CommentKind::Chapter | CommentKind::Global => with_summary,
            };
            if carried {
                if let (CommentKind::Line, Some(file)) = (c.kind, file) {
                    plan.paths.push((c.id, file.clone()));
                }
                plan.news.push(c);
            }
            continue;
        }
        let sent = r.last_sent(c.id).expect("an edit was sent before");
        let Some(id) = sent.github.clone() else {
            plan.unknown.push(c.id);
            continue;
        };
        let new = with_severity(&c.text, c.severity);
        // What it is on GitHub decides how it is updated: a posted line comment kept as a
        // general one (its file left the PR) is still that review comment.
        plan.changes.push(match sent.kind {
            CommentKind::Line => Edit::Comment { id: id.clone(), body: new },
            CommentKind::Chapter | CommentKind::Global => {
                Edit::Summary { id: id.clone(), old: with_severity(&sent.text, sent.severity), new }
            }
        });
        c.kind = sent.kind;
        c.github = Some(id);
        plan.edits.push(c);
    }
    Some(plan)
}

/// What a post sends ([`plan`]).
#[derive(Default)]
struct Plan {
    news: Vec<PostedComment>,
    paths: Vec<(u64, String)>,
    edits: Vec<PostedComment>,
    changes: Vec<Edit>,
    /// Edited comments whose GitHub id is unknown.
    unknown: Vec<u64>,
}

/// The post needs a new review on the pull request: it is the first, carries something new,
/// or changes the decision. Edits alone go out as updates only.
fn needs_review(s: &State, action: ReviewAction, news: &[PostedComment]) -> bool {
    let standing = s.review.as_ref().and_then(|r| r.last_post()).map(|p| p.action);
    standing.is_none()
        || !news.is_empty()
        || !s.prs_ui.review.text.trim().is_empty()
        || (action != ReviewAction::Comment && Some(action) != standing)
}

/// The inbox shows another repository than the one the open guide's PR `n` is of: it was
/// switched to one with a PR of the same number.
fn elsewhere(s: &State, n: u32) -> bool {
    s.github
        .live
        .as_ref()
        .is_some_and(|l| !crate::views::review::job::remember::session_of(s, &l.repo, n))
}

/// Why the pending review can't be posted as `action` now, or `None` when it can.
pub(super) fn blocked(s: &State, n: u32, action: ReviewAction) -> Option<&'static str> {
    if elsewhere(s, n) {
        return Some("This guide is for a pull request in another repository");
    }
    if pending::guide_behind(s, n) {
        return Some("This pull request changed. Wait for the guide to catch up, or regenerate it");
    }
    let Some(Plan { news, edits, unknown, .. }) = plan(s, n) else {
        return pending::blocked(s, n, kind(action)).or(Some("No review is open"));
    };
    // Edits alone send no review, so the reader's rule that a review needs a summary doesn't
    // apply to them (Approve is the kind it is not asked of).
    let checked = if needs_review(s, action, &news) { kind(action) } else { ReviewKind::Approve };
    if let Some(why) = pending::blocked(s, n, checked) {
        return Some(why);
    }
    // An edit whose id is unknown: posting reads back again what it became.
    if !edits.is_empty()
        || !unknown.is_empty()
        || needs_review(s, action, &news) && (!news.is_empty() || !s.prs_ui.review.text.trim().is_empty())
    {
        return None;
    }
    let standing = s.review.as_ref().and_then(|r| r.last_post()).map(|p| p.action);
    match (standing, action) {
        (Some(ReviewAction::Approve), ReviewAction::Approve) => Some("You already approved this pull request, and there is nothing new to post"),
        (Some(standing), a) if a != ReviewAction::Comment && a != standing => None,
        (Some(_), _) => Some("Nothing new to post: add a comment or a summary first"),
        (None, ReviewAction::Approve) => None,
        (None, _) => Some("Add a comment or a summary first"),
    }
}

/// How many inline comments the post carries: the guide's and the reader's alike.
pub(super) fn inline(s: &State, n: u32) -> usize {
    pending::inline_count(s, n)
}

/// The sentence for edits that weren't sent because their GitHub ids are unknown.
fn unknown_text(count: usize) -> String {
    match count {
        1 => "Slice couldn’t find one edited comment on GitHub, so that edit wasn’t sent. Edit it on GitHub.".into(),
        n => format!("Slice couldn’t find {n} edited comments on GitHub, so those edits weren’t sent. Edit them on GitHub."),
    }
}

/// The last post's comments still without a GitHub id: its read-back failed.
fn unlearned(r: &Review) -> bool {
    r.posted.last().is_some_and(|p| p.comments.iter().any(|c| c.github.is_none()))
}

/// "Post review": send PR `n`'s pending review with the guide's latest comments in it, and the
/// edits of what is already posted. An edit of a comment whose GitHub id is unknown first
/// reads back again what the last post became.
pub(super) fn post(s: &mut State, n: u32, tx: &mut Tx) {
    if s.review_ui.dialogs.sending.is_some() {
        return;
    }
    let action = s.review_ui.dialogs.action.unwrap_or(ReviewAction::Comment);
    sync(s, tx);
    if blocked(s, n, action).is_some() {
        return;
    }
    let Some(repo) = s.github.live.as_ref().map(|l| l.repo.clone()) else { return };
    s.review_ui.dialogs.held = None;
    let relearn = plan(s, n).is_some_and(|p| !p.unknown.is_empty()) && s.review.as_ref().is_some_and(unlearned);
    let flight = if relearn {
        s.github.error = None;
        let reader = repo.clone();
        let job = std::thread::spawn(move || reader.landed(n));
        tx.wake_at(tx.clock() + 0.05);
        Some(Flight {
            n,
            repo,
            action,
            news: Vec::new(),
            paths: Vec::new(),
            edits: Vec::new(),
            changes: Vec::new(),
            unknown: 0,
            stage: Stage::Learn(job),
        })
    } else {
        send(s, n, repo, action, tx)
    };
    if let Some(flight) = flight {
        s.review_ui.dialogs.sending = Some((action, flight.news.iter().filter(|c| c.kind == CommentKind::Line).count()));
        s.review_ui.dialogs.flight = Some(flight);
    }
}

/// Start sending what [`plan`] holds now. `None` when nothing could go.
fn send(s: &mut State, n: u32, repo: Repo, action: ReviewAction, tx: &mut Tx) -> Option<Flight> {
    let Plan { news, paths, edits, changes, unknown } = plan(s, n)?;
    let stage = if needs_review(s, action, &news) {
        if !pending::submit(s, n, kind(action), tx) {
            return None;
        }
        Stage::Review
    } else {
        s.github.error = None;
        tx.wake_at(tx.clock() + 0.05);
        work(&repo, n, None, false, changes.clone())
    };
    Some(Flight { n, repo, action, news, paths, edits, changes, unknown: unknown.len(), stage })
}

/// The worker that reads back what the review became (`read`) and sends the edits.
fn work(repo: &Repo, n: u32, index: Option<usize>, read: bool, changes: Vec<Edit>) -> Stage {
    let repo = repo.clone();
    let job = std::thread::spawn(move || {
        let landed = read.then(|| repo.landed(n));
        Work { landed, edited: repo.edit(&changes) }
    });
    Stage::Work { index, job }
}

/// The flight's pull request is the review on show (else what lands goes to its memory).
fn on_show(s: &State, f: &Flight) -> bool {
    pr(s) == Some(f.n) && crate::views::review::job::remember::session_of(s, &f.repo, f.n)
}

/// Change the flight's PR's posted log: the open review's when it is on show, else the one in
/// its memory.
fn change_log<R>(s: &mut State, f: &Flight, change: impl FnOnce(&mut Vec<PostedReview>) -> R) -> Option<R> {
    if on_show(s, f) {
        return s.review.as_mut().map(|r| change(&mut r.posted));
    }
    crate::views::review::job::remember::posted_away(s, &f.repo, f.n, change)
}

/// Record that a post of the flight's landed at `now` with `comments`. A plain Comment leaves
/// the decision already posted standing. Returns its index in the posted log.
fn record(s: &mut State, f: &Flight, now: f64, comments: Vec<PostedComment>) -> Option<usize> {
    let decision = |posted: &[PostedReview]| match posted.last().map(|p| p.action) {
        Some(standing) if f.action == ReviewAction::Comment => standing,
        _ => f.action,
    };
    if !on_show(s, f) {
        let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        return change_log(s, f, |posted| {
            let action = decision(posted);
            posted.push(PostedReview { at: now, unix, action, comments });
            posted.len() - 1
        });
    }
    let r = s.review.as_ref()?;
    let action = decision(&r.posted);
    let submitted = r.submitted.clone();
    record_post(s, now, action, true)?;
    let r = s.review.as_mut()?;
    // The done screen waits until the whole post is through.
    r.submitted = submitted;
    let last = r.posted.last_mut()?;
    last.comments = comments;
    Some(r.posted.len() - 1)
}

/// The comments of `posted` without a GitHub id get the id of what it became: a line comment
/// the review comment on its file (`paths`) with its body (in order, for twins), the others
/// the review. Nothing is learned unless every such line comment is found there: a reply
/// that isn't this review teaches nothing.
fn learn(posted: &mut PostedReview, paths: &[(u64, String)], landed: Landed) -> bool {
    let mut left = landed.comments;
    let mut found = Vec::new();
    for c in posted.comments.iter().filter(|c| c.github.is_none()) {
        let id = match c.kind {
            CommentKind::Line => {
                let body = with_severity(&c.text, c.severity);
                let path = paths.iter().find(|(id, _)| *id == c.id).map(|(_, p)| p);
                let at = path.and_then(|path| left.iter().position(|(_, p, b)| p == path && b.trim() == body.trim()));
                match at {
                    Some(at) => left.remove(at).0,
                    None => return false,
                }
            }
            CommentKind::Chapter | CommentKind::Global => landed.review.clone(),
        };
        found.push((c.id, id));
    }
    for c in &mut posted.comments {
        if c.github.is_none()
            && let Some(at) = found.iter().position(|(id, _)| *id == c.id)
        {
            c.github = Some(found.remove(at).1);
        }
    }
    true
}

/// Keep the pending review in step with the guide, and move a post along: once the review is
/// accepted, record it and read back what it became while the edits go out; once those are
/// through, the done screen says what went out. Refused, the dialog stays with the reason and
/// nothing refused is recorded.
pub(super) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if s.review_ui.dialogs.sending.is_some()
        && let Some(flight) = s.review_ui.dialogs.flight.take()
    {
        changed = true;
        if let Some(flight) = advance(s, now, flight, tx) {
            changed = false;
            // Keep the frame coming while its worker runs.
            if !matches!(flight.stage, Stage::Review) {
                tx.wake_at(now + 0.05);
            }
            s.review_ui.dialogs.flight = Some(flight);
        }
    }
    sync(s, tx);
    changed
}

/// One step of `flight`; `Some` while it is still out.
fn advance(s: &mut State, now: f64, mut flight: Flight, tx: &mut Tx) -> Option<Flight> {
    let n = flight.n;
    let stage = std::mem::replace(&mut flight.stage, Stage::Review);
    match stage {
        Stage::Learn(job) if !job.is_finished() => flight.stage = Stage::Learn(job),
        Stage::Learn(job) => {
            s.review_ui.dialogs.sending = None;
            // Read only: left for another review, nothing is lost.
            if !on_show(s, &flight) {
                return None;
            }
            if let (Ok(Ok(landed)), Some(r)) = (job.join(), s.review.as_mut()) {
                let paths: Vec<(u64, String)> = r.line_comments.iter().map(|c| (c.id, c.file.clone())).collect();
                if let Some(last) = r.posted.last_mut() {
                    learn(last, &paths, landed);
                }
            }
            if blocked(s, n, flight.action).is_some() {
                return None;
            }
            let next = send(s, n, flight.repo, flight.action, tx)?;
            let inline = next.news.iter().filter(|c| c.kind == CommentKind::Line).count();
            s.review_ui.dialogs.sending = Some((next.action, inline));
            return Some(next);
        }
        Stage::Review if pending::sending(s) => {}
        Stage::Review if s.github.error.is_some() => {
            s.review_ui.dialogs.sending = None;
            return None;
        }
        Stage::Review => {
            let news = std::mem::take(&mut flight.news);
            let read = !news.is_empty();
            let index = record(s, &flight, now, news);
            flight.stage = work(&flight.repo, n, index, read && index.is_some(), flight.changes.clone());
        }
        Stage::Work { index, job } if !job.is_finished() => flight.stage = Stage::Work { index, job },
        Stage::Work { index, job } => {
            finish(s, now, flight, index, job, tx);
            return None;
        }
    }
    Some(flight)
}

/// The flight's worker is through: learn what the review became, record the edits that
/// went, and show the done screen, or say what didn't go.
fn finish(s: &mut State, now: f64, mut flight: Flight, index: Option<usize>, job: JoinHandle<Work>, tx: &mut Tx) {
    let work = job.join().unwrap_or_else(|_| Work {
        landed: None,
        edited: Err("GitHub worker stopped. Refresh to check the result.".into()),
    });
    s.review_ui.dialogs.sending = None;
    // Not knowing what the review became only means a later post reads it back again.
    if let (Some(i), Some(Ok(landed))) = (index, work.landed) {
        let paths = std::mem::take(&mut flight.paths);
        change_log(s, &flight, |posted| posted.get_mut(i).map(|p| learn(p, &paths, landed)));
    }
    let unsure = match work.edited {
        Ok(unsure) => unsure,
        Err(e) => {
            s.github.error = Some(e);
            return;
        }
    };
    // An edit not sent stays unsent, as one whose id is unknown.
    let edits: Vec<PostedComment> = std::mem::take(&mut flight.edits)
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !unsure.contains(i))
        .map(|(_, c)| c)
        .collect();
    flight.unknown += unsure.len();
    let edits_sent = edits.len();
    if !edits.is_empty() {
        match index {
            Some(i) => {
                change_log(s, &flight, |posted| posted.get_mut(i).map(|p| p.comments.extend(edits)));
            }
            None => {
                record(s, &flight, now, edits);
            }
        }
    }
    // The rest went out; the dialog stays with the reason the unknown edits didn't.
    if flight.unknown > 0 {
        s.review_ui.dialogs.held = Some(unknown_text(flight.unknown));
        return;
    }
    s.review_ui.dialogs.open = Open::None;
    // Updates alone are no new review: the guide stays, its header back to Posted ✓.
    if index.is_none() {
        let n = edits_sent;
        let what = if n == 1 { "1 comment".to_owned() } else { format!("{n} comments") };
        s.toast(format!("{what} updated on GitHub"), false, tx);
        return;
    }
    if on_show(s, &flight)
        && let Some(r) = s.review.as_mut()
    {
        let action = r.last_post().map_or(flight.action, |p| p.action);
        let inline = r.posted.last().map_or(0, |p| p.comments.iter().filter(|c| c.kind == CommentKind::Line && !c.update).count());
        r.submitted = Some(Submitted::Posted { action, inline });
    }
}
