//! Feedback from a guided review: everything not yet on the pull request, or one chapter's
//! comments. Only a review of real code has a repository to send from; the demo has none.

use super::{Feedback, Item, Place};
use crate::guide::{PostMark, Review, ReviewTarget};
use crate::state::State;

/// Where `target` lives: a connected pull request's checkout (on its head branch), or the open
/// repository (on its branch). `None` in the demo workspace, and for a pull request no longer in
/// the inbox: its head branch isn't known, and the checkout's would pick the wrong session.
pub fn place_of(s: &State, target: &ReviewTarget) -> Option<Place> {
    match target {
        ReviewTarget::PullRequest(n) => {
            let live = s.github.live.as_ref()?;
            let branch = live.prs.iter().find(|p| p.number == *n)?.head_ref.clone();
            Some(Place {
                location: live.repo.location.clone(),
                branch,
                pr: Some(*n),
            })
        }
        ReviewTarget::LocalChanges | ReviewTarget::Branch => {
            let branch = s.local.target.as_ref()?.branch.clone();
            Some(Place {
                location: s.local.location()?.clone(),
                branch,
                pr: None,
            })
        }
    }
}

/// A chapter's name as its comments are headed, like the guide's own posts.
fn chapter_name(r: &Review, section: usize) -> String {
    let sections = r.guide.as_ref().map_or(&[][..], |g| &g.sections[..]);
    match sections.get(section) {
        Some(sec) => sec.title.clone(),
        None if section == sections.len() => "Everything else".into(),
        None if section == sections.len() + 1 => "Tests".into(),
        None => "Chapter".into(),
    }
}

fn target_label(s: &State, r: &Review, place: &Place) -> String {
    match r.target {
        ReviewTarget::PullRequest(n) => match s.github.live.as_ref() {
            Some(live) => format!("Pull request #{n} in {}", live.repo.name),
            None => format!("Pull request #{n}"),
        },
        ReviewTarget::LocalChanges => format!("Local changes on {}", place.branch),
        ReviewTarget::Branch => format!("Branch {}", place.branch),
    }
}

fn with_items(s: &State, r: &Review, items: Vec<Item>) -> Option<Feedback> {
    r.real.as_ref()?;
    // The inbox was switched to another repository with a PR of the same number: its checkout
    // and sessions aren't this review's.
    if let (ReviewTarget::PullRequest(n), Some(live)) = (&r.target, &s.github.live)
        && !crate::views::review::job::remember::session_of(s, &live.repo, *n)
    {
        return None;
    }
    let place = place_of(s, &r.target)?;
    let title = r
        .guide
        .as_ref()
        .map_or_else(|| "Review feedback".to_owned(), |g| g.title.clone());
    Some(Feedback {
        title,
        target: target_label(s, r, &place),
        items,
        place,
    })
}

/// The open real review's comments that aren't on the pull request yet (all of them for local
/// changes and branches), in the review's order: the whole change, chapters, lines.
pub fn review_feedback(s: &State) -> Option<Feedback> {
    let r = s.review.as_ref()?;
    let unsent = |id: u64, text: &str, sev| r.post_mark(id, text, sev) != PostMark::Posted;
    let globals = r
        .global_comments
        .iter()
        .filter(|c| unsent(c.id, &c.text, c.severity))
        .map(|c| Item {
            key: String::new(),
            file: None,
            lines: None,
            severity: Some(c.severity),
            source: None,
            chapter: None,
            text: c.text.clone(),
        });
    let chapters = r
        .section_comments
        .iter()
        .filter(|c| unsent(c.id, &c.text, c.severity))
        .map(|c| chapter_item(r, c));
    let lines = r
        .line_comments
        .iter()
        .filter(|c| unsent(c.id, &c.text, c.severity))
        .map(|c| Item {
            key: String::new(),
            file: Some(c.file.clone()),
            lines: Some((c.start, c.end)),
            severity: Some(c.severity),
            source: None,
            chapter: None,
            text: c.text.clone(),
        });
    let items: Vec<Item> = globals
        .chain(chapters)
        .chain(lines)
        .map(Item::keyed)
        .collect();
    if items.is_empty() {
        return None;
    }
    with_items(s, r, items)
}

fn chapter_item(r: &Review, c: &crate::guide::SectionComment) -> Item {
    Item {
        key: String::new(),
        file: None,
        lines: None,
        severity: Some(c.severity),
        source: None,
        chapter: Some(chapter_name(r, c.section)),
        text: c.text.clone(),
    }
    .keyed()
}

/// Every comment on chapter `section` of the open real review.
pub fn chapter_feedback(s: &State, section: usize) -> Option<Feedback> {
    let r = s.review.as_ref()?;
    let items: Vec<Item> = r
        .section_comments
        .iter()
        .filter(|c| c.section == section)
        .map(|c| chapter_item(r, c))
        .collect();
    if items.is_empty() {
        return None;
    }
    with_items(s, r, items)
}
