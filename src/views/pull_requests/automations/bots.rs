//! Recent bot posts on the connected repository, read once when a bot score row or the review settings need them:
//! the From picker lists the bots, and each bot template in the review settings is live-tested against its bot's
//! posts (AM-17).
//!
//! The read runs on its own thread ([`want`]); [`poll`] takes its answer on a later frame. The page also keeps the
//! bot score row's second fields and the Jev statements' numbers here (`fields`), since a condition has only one text in the editor.

use std::sync::mpsc::{Receiver, TryRecvError, channel};

use rune::{TextEdit, Tx};
use slice_core::rules;

use crate::github::BotPost;
use crate::state::State;

/// How many of the repository's most recently updated pull requests the read looks at.
pub(super) const RECENT: usize = 20;

/// The page's bot posts (`AutomationsUi.bots`).
#[derive(Default)]
pub(super) struct Bots {
    /// `None` until a read finishes; then the posts, newest first.
    pub(super) posts: Option<Vec<crate::github::BotPost>>,
    /// Why the last read failed.
    pub(super) error: Option<String>,
    /// The read in flight.
    reading: Option<Receiver<Result<Vec<BotPost>, String>>>,
    /// The bot score row's second and third fields (from, minimum) and each Jev statement's number, by condition.
    pub(super) fields: Vec<Field>,
    /// Stands in for an extra field when its condition no longer exists (a stale handler).
    pub(super) spare: TextEdit,
}

/// One extra field of condition `index` in the draft of rule `rule`.
pub(super) struct Field {
    pub(super) rule: String,
    pub(super) index: usize,
    pub(super) slot: Slot,
    pub(super) edit: TextEdit,
    /// The value the condition held when this text last applied to it. A field whose condition no longer holds it
    /// is stale (the editor was reopened, the condition replaced) and gives way to the condition's value.
    pub(super) applied: String,
}

/// Which extra field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Slot {
    /// A bot score's bot login.
    From,
    /// A bot score's minimum.
    Minimum,
    /// The number of a Jev condition's statement at this index: its minimum or maximum.
    Statement(usize),
}

impl Bots {
    /// Reading now: started and not answered.
    pub(super) fn loading(&self) -> bool {
        self.reading.is_some()
    }

    /// The distinct bots that posted, most recent first, with how many pull requests each posted on.
    pub(super) fn logins(&self) -> Vec<(String, usize)> {
        let mut out: Vec<(String, Vec<u32>)> = Vec::new();
        for post in self.posts.iter().flatten() {
            match out
                .iter_mut()
                .find(|(login, _)| login.eq_ignore_ascii_case(&post.author))
            {
                Some((_, prs)) => {
                    if !prs.contains(&post.pr) {
                        prs.push(post.pr);
                    }
                }
                None => out.push((post.author.clone(), vec![post.pr])),
            }
        }
        out.into_iter().map(|(l, prs)| (l, prs.len())).collect()
    }

    /// What the merge rules read from `bot`'s posts with `template`, per pull request `bot` posted on: the score in
    /// its newest post the template matches, as `bot::check` takes the newest post with a score; `None` when no post
    /// there matches. Newest pull request first, by `bot`'s newest post there. Logins compare trimmed and ignoring
    /// case.
    pub(super) fn scores(&self, bot: &str, template: &str) -> Vec<(u32, Option<f64>)> {
        let bot = bot.trim();
        let mut by: Vec<&BotPost> = self
            .posts
            .iter()
            .flatten()
            .filter(|p| p.author.eq_ignore_ascii_case(bot))
            .collect();
        by.sort_by_key(|p| std::cmp::Reverse(p.at));
        let mut out: Vec<(u32, Option<f64>)> = Vec::new();
        for post in by {
            let found = || rules::bot::find(&rules::bot::clean(&post.text), template);
            match out.iter_mut().find(|(pr, _)| *pr == post.pr) {
                Some((_, score @ None)) => *score = found(),
                Some(_) => {}
                None => out.push((post.pr, found())),
            }
        }
        out
    }
}

/// Starts reading the bot posts once per page visit, when the repository is connected and no read has run.
pub(super) fn want(s: &mut State, tx: &mut Tx) {
    let Some(repo) = s.github.live.as_ref().map(|l| l.repo.clone()) else {
        return;
    };
    if !crate::merge_queue::reaches_github() {
        return;
    }
    let bots = &mut s.automations_ui.bots;
    if bots.posts.is_some() || bots.error.is_some() || bots.reading.is_some() {
        return;
    }
    let (send, read) = channel();
    std::thread::spawn(move || {
        let _ = send.send(repo.bot_posts(RECENT));
    });
    bots.reading = Some(read);
    tx.wake_at(tx.clock() + 0.05);
}

/// Takes the read's answer when it has come. True when something changed.
pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let bots = &mut s.automations_ui.bots;
    let Some(read) = &bots.reading else {
        return false;
    };
    match read.try_recv() {
        Ok(Ok(posts)) => {
            bots.posts = Some(posts);
            bots.error = None;
        }
        Ok(Err(e)) => bots.error = Some(e),
        Err(TryRecvError::Disconnected) => {
            bots.error = Some("The read of recent bot posts stopped.".into());
        }
        Err(TryRecvError::Empty) => {
            tx.wake_at(tx.clock() + 0.1);
            return false;
        }
    }
    bots.reading = None;
    true
}
