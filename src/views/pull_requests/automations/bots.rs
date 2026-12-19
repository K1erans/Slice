//! Recent bot posts on the connected repository, read once when a bot score row or the review settings need them:
//! the From picker lists the bots, and each bot template in the review settings is live-tested against its bot's
//! posts (AM-17).
//!
//! The read runs on its own thread ([`want`]); [`poll`] takes its answer on a later frame. The page also keeps the
//! bot score and Jev rows' second fields here (`fields`), since a condition has only one text in the editor.

use std::sync::mpsc::{Receiver, TryRecvError, channel};

use rune::{TextEdit, Tx};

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
    /// The second and third fields of bot score and Jev rows (from, minimum), by condition.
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
    /// A bot score's or Jev's minimum.
    Minimum,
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

    /// `bot`'s newest post on each pull request, newest first. Logins compare trimmed and ignoring case.
    pub(super) fn newest_by(&self, bot: &str) -> Vec<&BotPost> {
        let bot = bot.trim();
        let mut out: Vec<&BotPost> = Vec::new();
        for post in self.posts.iter().flatten() {
            if post.author.eq_ignore_ascii_case(bot) && !out.iter().any(|p| p.pr == post.pr) {
                out.push(post);
            }
        }
        out.sort_by_key(|p| std::cmp::Reverse(p.at));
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
