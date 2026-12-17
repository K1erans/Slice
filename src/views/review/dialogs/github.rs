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

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::thread::JoinHandle;

use super::submit::with_severity;
use super::{Open, record_post};
use crate::github::{Edit, Inline, Landed};
use crate::guide::{
    CommentKind, LineComment, PostMark, PostedComment, Review, ReviewAction, ReviewTarget, Severity, Side, Submitted,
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

/// A post past the submit button: what it sends and how far it got. Held here rather than in
/// `DialogsUi` (`sending` is its flag there) because it owns a worker thread.
struct Flight {
    n: u32,
    action: ReviewAction,
    /// Comments the new review carries, recorded once it lands.
    news: Vec<PostedComment>,
    /// Edited comments (each with its GitHub id), recorded once their updates went through.
    edits: Vec<PostedComment>,
    changes: Vec<Edit>,
    stage: Stage,
}

enum Stage {
    /// The review is with the PR reader's submit.
    Review,
    /// The review landed as `Review::posted[index]` (none for edits alone): reading back what
    /// it became, then sending the edits.
    Work { index: Option<usize>, job: JoinHandle<Work> },
}

struct Work {
    landed: Option<crate::github::Result<Landed>>,
    edited: crate::github::Result<()>,
}

thread_local! {
    static FLIGHT: RefCell<Option<Flight>> = const { RefCell::new(None) };
}

/// Mirror the open real guide's unsent comments into its connected PR's pending review, after
/// taking in what the reader did there. Not while a post is out: the reader's submit clears
/// the notes it sent, which is not the reader removing them.
fn sync(s: &mut State) {
    let Some(n) = pr(s) else { return };
    if s.review_ui.dialogs.sending.is_none() {
        adopt(s, n);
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
fn adopt(s: &mut State, n: u32) {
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
/// each with the GitHub change that updates it. Fails when an edited comment's GitHub id
/// was never learned.
fn plan(s: &State, n: u32) -> Result<Plan, &'static str> {
    let r = s.review.as_ref().ok_or("No review is open")?;
    let files = s.github.live.as_ref().and_then(|l| l.prs.iter().find(|p| p.number == n)).map(|p| &p.files[..]).unwrap_or(&[]);
    let with_summary = !s.prs_ui.review.text.trim().is_empty();
    let (mut news, mut edits, mut changes) = (Vec::new(), Vec::new(), Vec::new());
    for mut c in r.outgoing() {
        if !c.update {
            let carried = match c.kind {
                CommentKind::Line => r.line_comments.iter().any(|l| l.id == c.id && files.iter().any(|f| f.path == l.file)),
                CommentKind::Chapter | CommentKind::Global => with_summary,
            };
            if carried {
                news.push(c);
            }
            continue;
        }
        let sent = r.last_sent(c.id).expect("an edit was sent before");
        let id = sent.github.clone().ok_or("Slice didn’t learn which GitHub comment an edited one became: edit it on GitHub")?;
        let new = with_severity(&c.text, c.severity);
        changes.push(match c.kind {
            CommentKind::Line => Edit::Comment { id: id.clone(), body: new },
            CommentKind::Chapter | CommentKind::Global => {
                Edit::Summary { id: id.clone(), old: with_severity(&sent.text, sent.severity), new }
            }
        });
        c.github = Some(id);
        edits.push(c);
    }
    Ok(Plan { news, edits, changes })
}

/// What a post sends ([`plan`]).
struct Plan {
    news: Vec<PostedComment>,
    edits: Vec<PostedComment>,
    changes: Vec<Edit>,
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

/// Why the pending review can't be posted as `action` now, or `None` when it can.
pub(super) fn blocked(s: &State, n: u32, action: ReviewAction) -> Option<&'static str> {
    let Plan { news, edits, .. } = match plan(s, n) {
        Ok(plan) => plan,
        Err(why) => return pending::blocked(s, n, kind(action)).or(Some(why)),
    };
    // Edits alone send no review, so the reader's rule that a review needs a summary doesn't
    // apply to them (Approve is the kind it is not asked of).
    let checked = if needs_review(s, action, &news) { kind(action) } else { ReviewKind::Approve };
    if let Some(why) = pending::blocked(s, n, checked) {
        return Some(why);
    }
    if !edits.is_empty() || needs_review(s, action, &news) && (!news.is_empty() || !s.prs_ui.review.text.trim().is_empty()) {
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

/// "Post review": send PR `n`'s pending review with the guide's latest comments in it, and the
/// edits of what is already posted.
pub(super) fn post(s: &mut State, n: u32, tx: &mut Tx) {
    if s.review_ui.dialogs.sending.is_some() {
        return;
    }
    let action = s.review_ui.dialogs.action.unwrap_or(ReviewAction::Comment);
    sync(s);
    if blocked(s, n, action).is_some() {
        return;
    }
    let Ok(Plan { news, edits, changes }) = plan(s, n) else { return };
    let inline = news.iter().filter(|c| c.kind == CommentKind::Line).count();
    let stage = if needs_review(s, action, &news) {
        if !pending::submit(s, n, kind(action), tx) {
            return;
        }
        Stage::Review
    } else {
        s.github.error = None;
        tx.wake_at(tx.clock() + 0.05);
        work(s, n, None, false, changes.clone())
    };
    s.review_ui.dialogs.sending = Some((action, inline));
    let flight = Flight { n, action, news, edits, changes, stage };
    FLIGHT.with(|f| *f.borrow_mut() = Some(flight));
}

/// The worker that reads back what the review became (`read`) and sends the edits.
fn work(s: &State, n: u32, index: Option<usize>, read: bool, changes: Vec<Edit>) -> Stage {
    let repo = s.github.live.as_ref().map(|l| l.repo.clone());
    let job = std::thread::spawn(move || {
        let Some(repo) = repo else {
            return Work { landed: None, edited: Err("Open this pull request in Pull requests to post".into()) };
        };
        let landed = read.then(|| repo.landed(n));
        Work { landed, edited: repo.edit(&changes) }
    });
    Stage::Work { index, job }
}

/// Keep the frame coming while a post's worker runs. `dialogs::poll` calls [`poll`] without
/// the transaction, so the age clock's tick ([`super::posted::tick`]) asks for the wake.
pub(super) fn wake(now: f64, tx: &mut Tx) {
    if FLIGHT.with(|f| matches!(f.borrow().as_ref().map(|f| &f.stage), Some(Stage::Work { .. }))) {
        tx.wake_at(now + 0.05);
    }
}

/// Record on the open review that a post to PR `n` landed at `now` with `comments`. A plain
/// Comment leaves the decision already posted standing. Returns its index in the posted log.
fn record(s: &mut State, n: u32, now: f64, action: ReviewAction, comments: Vec<PostedComment>) -> Option<usize> {
    if pr(s) != Some(n) {
        return None;
    }
    let r = s.review.as_ref()?;
    let standing = r.last_post().map(|p| p.action);
    let submitted = r.submitted.clone();
    let action = match standing {
        Some(standing) if action == ReviewAction::Comment => standing,
        _ => action,
    };
    record_post(s, now, action, true)?;
    let r = s.review.as_mut()?;
    // The done screen waits until the whole post is through.
    r.submitted = submitted;
    let last = r.posted.last_mut()?;
    last.comments = comments;
    Some(r.posted.len() - 1)
}

/// Each new comment of `posted` gets the GitHub id of what it became: a line comment the
/// review comment on its file with its body (in order, for twins), the others the review.
fn learn(r: &mut Review, index: usize, landed: Landed) {
    let lines: Vec<(u64, String, String)> =
        r.line_comments.iter().map(|c| (c.id, c.file.clone(), with_severity(&c.text, c.severity))).collect();
    let Some(posted) = r.posted.get_mut(index) else { return };
    let mut left = landed.comments;
    for c in &mut posted.comments {
        c.github = match c.kind {
            CommentKind::Line => lines.iter().find(|(id, ..)| *id == c.id).and_then(|(_, path, body)| {
                let at = left.iter().position(|(_, p, b)| p == path && b.trim() == body.trim())?;
                Some(left.remove(at).0)
            }),
            CommentKind::Chapter | CommentKind::Global => Some(landed.review.clone()),
        };
    }
}

/// Keep the pending review in step with the guide, and move a post along: once the review is
/// accepted, record it and read back what it became while the edits go out; once those are
/// through, the done screen says what went out. Refused, the dialog stays with the reason and
/// nothing refused is recorded.
pub(super) fn poll(s: &mut State, now: f64) -> bool {
    let mut changed = false;
    if s.review_ui.dialogs.sending.is_some()
        && let Some(flight) = FLIGHT.with(|f| f.borrow_mut().take())
    {
        changed = true;
        if let Some(flight) = advance(s, now, flight) {
            changed = false;
            FLIGHT.with(|f| *f.borrow_mut() = Some(flight));
        }
    }
    sync(s);
    changed
}

/// One step of `flight`; `Some` while it is still out.
fn advance(s: &mut State, now: f64, mut flight: Flight) -> Option<Flight> {
    let n = flight.n;
    match flight.stage {
        Stage::Review if pending::sending(s) => return Some(flight),
        Stage::Review if s.github.error.is_some() => {
            s.review_ui.dialogs.sending = None;
            return None;
        }
        Stage::Review => {
            let index = record(s, n, now, flight.action, std::mem::take(&mut flight.news));
            let read = index.is_some_and(|i| s.review.as_ref().is_some_and(|r| !r.posted[i].comments.is_empty()));
            flight.stage = work(s, n, index, read, flight.changes.clone());
            return Some(flight);
        }
        Stage::Work { ref job, .. } if !job.is_finished() => return Some(flight),
        Stage::Work { index, job } => {
            let work = job.join().unwrap_or_else(|_| Work {
                landed: None,
                edited: Err("GitHub worker stopped. Refresh to check the result.".into()),
            });
            let same = pr(s) == Some(n);
            // Not knowing what the review became only means a later edit of it can't be sent.
            if let (true, Some(i), Some(Ok(landed)), Some(r)) = (same, index, work.landed, s.review.as_mut()) {
                learn(r, i, landed);
            }
            s.review_ui.dialogs.sending = None;
            if let Err(e) = work.edited {
                s.github.error = Some(e);
                return None;
            }
            let edits = std::mem::take(&mut flight.edits);
            if !edits.is_empty() && same {
                match index {
                    Some(i) => {
                        if let Some(p) = s.review.as_mut().and_then(|r| r.posted.get_mut(i)) {
                            p.comments.extend(edits);
                        }
                    }
                    None => {
                        record(s, n, now, flight.action, edits);
                    }
                }
            }
            s.review_ui.dialogs.open = Open::None;
            if same && let Some(r) = s.review.as_mut() {
                let action = r.last_post().map_or(flight.action, |p| p.action);
                let inline = r.posted.last().map_or(0, |p| p.comments.iter().filter(|c| c.kind == CommentKind::Line && !c.update).count());
                r.submitted = Some(Submitted::Posted { action, inline });
            }
        }
    }
    None
}
