//! Custom AutoWiki setup (WK-20 to WK-23): custom questions & sections, standing instructions,
//! project notes, Questions for you, copying setups across repositories, and reading/approving/sharing
//! `.github/slice-wiki.yml` with untrusted-file approval and hard limit clamping.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use rune::Tx;
use slice_core::harness::Harness;
use slice_core::wiki::plan::Planned;
use slice_core::wiki::proposal::{self, Change, Edits};
use slice_core::wiki::setup::{self, DefaultId, Group, Note, Setup, WIKI_SETUP_PATH};
use slice_core::wiki::{
    Offered, Origin, Page, PageId, Proposal, Question, QuestionState, Signed, Text, Written,
    link_name,
};

use super::first::{First, Row};
use super::{Ask, Slot, Store, new_id, now};
use crate::github::{Fetched, RulesRead, Saved};
use crate::state::State;

/// Where the repository's shared `.github/slice-wiki.yml` on the default branch stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RepoSetup {
    #[default]
    Unread,
    /// Default branch has no `.github/slice-wiki.yml`.
    Missing,
    /// Found a valid `.github/slice-wiki.yml` whose hash has not been approved or dismissed yet.
    Pending {
        read: RulesRead,
        setup: Setup,
        hash: String,
        /// True when a previous version of the file was approved and it has now changed.
        changed: bool,
    },
    /// User approved this version of `.github/slice-wiki.yml`.
    Approved {
        read: RulesRead,
        setup: Setup,
        hash: String,
    },
    /// User chose to keep using this device's setup for this version of `.github/slice-wiki.yml`.
    Dismissed { read: RulesRead, hash: String },
    /// `.github/slice-wiki.yml` exists on the default branch but failed to parse or couldn't be read.
    Broken { read: RulesRead, why: String },
    /// Reading `.github/slice-wiki.yml` from GitHub failed.
    Error(String),
}

impl RepoSetup {
    /// The last read blob & YAML text for diffing/sharing, if known.
    pub fn read(&self) -> Option<&RulesRead> {
        match self {
            RepoSetup::Pending { read, .. }
            | RepoSetup::Approved { read, .. }
            | RepoSetup::Dismissed { read, .. }
            | RepoSetup::Broken { read, .. } => Some(read),
            RepoSetup::Unread | RepoSetup::Missing | RepoSetup::Error(_) => None,
        }
    }

    pub fn blob(&self) -> Option<String> {
        self.read().and_then(|r| r.blob.clone())
    }
}

/// Background reader for `.github/slice-wiki.yml`.
#[derive(Default)]
pub struct RepoSetupWork {
    reading: Option<Receiver<crate::github::Result<Fetched>>>,
    /// Last default-branch commit we started reading `.github/slice-wiki.yml` for.
    last_commit: Option<String>,
    /// Optional canned fetch answer in tests/scenes.
    #[cfg(test)]
    pub canned: Option<crate::github::Result<Fetched>>,
}

impl RepoSetupWork {
    /// Whether `.github/slice-wiki.yml` should be fetched for `commit` given `current` state:
    /// true when never read, when the last read failed (`Error`), or when the default branch moved.
    pub fn needs_refresh(&self, commit: Option<&str>, current: &RepoSetup) -> bool {
        let unchanged = commit.is_some()
            && self.last_commit.as_deref() == commit
            && !matches!(current, RepoSetup::Unread | RepoSetup::Error(_));
        !unchanged
    }
}

#[cfg(test)]
impl RepoSetupWork {
    pub fn set_reading_for_test(&mut self, result: crate::github::Result<Fetched>) {
        let (send, recv) = mpsc::channel();
        let _ = send.send(result);
        self.reading = Some(recv);
    }

    pub fn set_last_commit_for_test(&mut self, commit: Option<&str>) {
        self.last_commit = commit.map(str::to_owned);
    }
}

/// Formats `unix_secs` as UTC `YYYY-MM-DD`.
pub fn date_of(unix_secs: u64) -> String {
    let z = (unix_secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Current UTC date (`YYYY-MM-DD`).
pub fn today() -> String {
    date_of(now())
}

/// Starts reading `.github/slice-wiki.yml` from the connected inbox's default branch.
pub fn refresh_repo_setup(s: &mut State, tx: &mut Tx) {
    if !crate::views::pull_requests::has_wiki(s) {
        return;
    }
    let Some(live) = &s.github.live else {
        return;
    };
    if s.autowiki.repo_setup_work.reading.is_some() {
        return;
    }
    #[cfg(test)]
    if let Some(canned) = s.autowiki.repo_setup_work.canned.clone() {
        let (send, recv) = mpsc::channel();
        let _ = send.send(canned);
        s.autowiki.repo_setup_work.reading = Some(recv);
        tx.request_poll();
        return;
    }
    if !crate::merge_queue::reaches_github() {
        return;
    }
    let repo = live.repo.clone();
    let (send, recv) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(repo.fetch_file(WIKI_SETUP_PATH));
    });
    s.autowiki.repo_setup_work.reading = Some(recv);
    tx.request_poll();
}

/// Refreshes `.github/slice-wiki.yml` when AutoWiki is open or active and the default branch moved to a new commit,
/// it has never been read, or the last read failed.
pub fn refresh_repo_setup_for_head(s: &mut State, commit: Option<&str>, tx: &mut Tx) {
    let relevant = s.route == crate::state::Route::AutoWiki
        || !s.autowiki.pages.is_empty()
        || super::update::active(s);
    if !relevant {
        return;
    }
    if !s
        .autowiki
        .repo_setup_work
        .needs_refresh(commit, &s.autowiki.repo_setup)
    {
        return;
    }
    if let Some(sha) = commit {
        s.autowiki.repo_setup_work.last_commit = Some(sha.to_owned());
    }
    refresh_repo_setup(s, tx);
}

/// Polls an in-flight `.github/slice-wiki.yml` read and reconciles it with stored approval state.
pub fn poll_repo_setup(s: &mut State, now_clock: f64, tx: &mut Tx) -> bool {
    let Some(rx) = &s.autowiki.repo_setup_work.reading else {
        return false;
    };
    let fetched = match rx.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Empty) => {
            tx.wake_at(now_clock + 0.1);
            return false;
        }
        Err(TryRecvError::Disconnected) => Err("GitHub worker stopped.".into()),
    };
    s.autowiki.repo_setup_work.reading = None;
    apply_fetched_repo_setup(s, fetched);
    true
}

/// Applies a fetched `.github/slice-wiki.yml` result, enforcing approval-before-use.
pub fn apply_fetched_repo_setup(s: &mut State, fetched: crate::github::Result<Fetched>) {
    let approved = s.autowiki.updates.repo_setup_state.approved_setup.clone();
    let dismissed = s.autowiki.updates.repo_setup_state.dismissed_setup.clone();
    let was_changed_hash = match &s.autowiki.repo_setup {
        RepoSetup::Pending {
            hash,
            changed: true,
            ..
        } => Some(hash.clone()),
        _ => None,
    };

    match fetched {
        Err(why) => {
            s.autowiki.repo_setup = RepoSetup::Error(why);
        }
        Ok(Fetched::Unreadable { read, why }) => {
            s.autowiki.repo_setup = RepoSetup::Broken { read, why };
            if approved.is_some() {
                clear_approved(s);
            }
        }
        Ok(Fetched::Read(read)) => {
            let Some(yaml) = read.yaml.as_deref() else {
                s.autowiki.repo_setup = RepoSetup::Missing;
                if approved.is_some() {
                    clear_approved(s);
                }
                return;
            };
            let hash = setup::hash(yaml);
            match setup::parse(yaml) {
                Err(err) => {
                    s.autowiki.repo_setup = RepoSetup::Broken {
                        read,
                        why: format!("line {}: {}", err.line, err.message),
                    };
                    if approved.as_deref() != Some(hash.as_str()) && approved.is_some() {
                        clear_approved(s);
                    }
                }
                Ok(parsed) => {
                    if approved.as_deref() == Some(hash.as_str()) {
                        s.autowiki.repo_setup = RepoSetup::Approved {
                            read,
                            setup: parsed,
                            hash,
                        };
                    } else if dismissed.as_deref() == Some(hash.as_str()) {
                        s.autowiki.repo_setup = RepoSetup::Dismissed { read, hash };
                    } else {
                        let changed = approved.is_some()
                            || was_changed_hash.as_deref() == Some(hash.as_str());
                        if approved.is_some() {
                            // Do not keep using an older approved copy while the changed file waits for review.
                            clear_approved(s);
                        }
                        s.autowiki.repo_setup = RepoSetup::Pending {
                            read,
                            setup: parsed,
                            hash,
                            changed,
                        };
                    }
                }
            }
        }
    }
}

fn clear_approved(s: &mut State) {
    s.autowiki.updates.repo_setup_state.approved_setup = None;
    s.autowiki.updates.setup = s.autowiki.updates.device_setup.clone();
    s.autowiki.updates.settings = super::update::Settings::of(&s.autowiki.updates.setup);
    if s.autowiki.store().is_some() {
        s.autowiki
            .change_beside(|store| store.clear_repo_setup().map(|()| None));
    }
}

/// Approves the pending `.github/slice-wiki.yml` so AutoWiki uses it (with limits clamped to device limits).
pub fn approve_repo_setup(s: &mut State, tx: &mut Tx) {
    let RepoSetup::Pending {
        read, setup, hash, ..
    } = s.autowiki.repo_setup.clone()
    else {
        return;
    };
    let Some(yaml) = read.yaml.clone() else {
        return;
    };
    let eff = setup::effective(&s.autowiki.updates.device_setup, Some(&setup));
    s.autowiki.updates.setup = eff.clone();
    s.autowiki.updates.settings = super::update::Settings::of(&eff);
    s.autowiki.updates.repo_setup_state.approved_setup = Some(hash.clone());
    s.autowiki.updates.repo_setup_state.dismissed_setup = None;
    let groups = eff.groups.clone();
    let tool = active_harness(s);
    s.autowiki.repo_setup = RepoSetup::Approved {
        read,
        setup,
        hash: hash.clone(),
    };
    if s.autowiki.store().is_some() {
        let sync_pages = !s.autowiki.pages.is_empty() && !groups.is_empty();
        s.autowiki.change_beside(move |store| {
            store.approve_repo_setup(&hash, &yaml)?;
            if sync_pages {
                sync_groups_in_store(store, &groups, tool);
            }
            Ok(Some("Using the repository's AutoWiki setup".into()))
        });
        tx.request_poll();
    } else {
        if !s.autowiki.pages.is_empty() && !groups.is_empty() {
            sync_groups_in_memory(&mut s.autowiki.pages, &groups, tool);
        }
        s.toast("Using the repository's AutoWiki setup", false, tx);
    }
}

/// Keeps the device's own setup and ignores this version of `.github/slice-wiki.yml` until it changes.
/// Works both from a pending review banner and when opting out of an approved repository setup.
pub fn dismiss_repo_setup(s: &mut State, tx: &mut Tx) {
    let (read, hash) = match s.autowiki.repo_setup.clone() {
        RepoSetup::Pending { read, hash, .. } | RepoSetup::Approved { read, hash, .. } => {
            (read, hash)
        }
        _ => return,
    };
    s.autowiki.updates.setup = s.autowiki.updates.device_setup.clone();
    s.autowiki.updates.settings = super::update::Settings::of(&s.autowiki.updates.setup);
    s.autowiki.updates.repo_setup_state.approved_setup = None;
    s.autowiki.updates.repo_setup_state.dismissed_setup = Some(hash.clone());
    s.autowiki.repo_setup = RepoSetup::Dismissed {
        read,
        hash: hash.clone(),
    };
    if s.autowiki.store().is_some() {
        s.autowiki.change_beside(move |store| {
            store.dismiss_repo_setup(&hash)?;
            Ok(Some("Keeping this device's AutoWiki setup".into()))
        });
        tx.request_poll();
    } else {
        s.toast("Keeping this device's AutoWiki setup", false, tx);
    }
}

/// Applies `edit` to the device's `setup.yml` (and in-memory copy), recomputing the effective setup.
fn mutate_device_setup(
    s: &mut State,
    tx: &mut Tx,
    toast: Option<String>,
    edit: impl Fn(&mut Setup) + Send + Clone + 'static,
) {
    edit(&mut s.autowiki.updates.device_setup);
    recompute_effective(s);
    let repo_name = s
        .github
        .live
        .as_ref()
        .filter(|_| crate::views::pull_requests::has_wiki(s))
        .map(|l| l.repo.name.clone())
        .filter(|name| {
            s.autowiki.updates.repo_setup_state.repo_name.as_deref() != Some(name.as_str())
        });
    if let Some(name) = &repo_name {
        s.autowiki.updates.repo_setup_state.repo_name = Some(name.clone());
    }
    if s.autowiki.store().is_some() {
        let toast_clone = toast.clone();
        s.autowiki.change_beside(move |store| {
            store.change_setup(edit)?;
            if let Some(name) = &repo_name {
                let _ = store.remember_repo_name(name);
            }
            Ok(toast_clone)
        });
        tx.request_poll();
    } else if let Some(msg) = toast {
        s.toast(msg, false, tx);
    }
}

pub(super) fn recompute_effective(s: &mut State) {
    let repo = match &s.autowiki.repo_setup {
        RepoSetup::Approved { setup, .. } => Some(setup),
        _ => None,
    };
    let eff = setup::effective(&s.autowiki.updates.device_setup, repo);
    s.autowiki.updates.setup = eff.clone();
    s.autowiki.updates.settings = super::update::Settings::of(&eff);
}

fn active_harness(s: &State) -> Harness {
    super::first::runner(s)
        .map(|(r, _)| r.harness)
        .unwrap_or(Harness::Claude)
}

/// Toggles a default page id on or off in the device setup.
pub fn toggle_default(s: &mut State, id: DefaultId, tx: &mut Tx) {
    mutate_device_setup(s, tx, None, move |setup| {
        if let Some(pos) = setup.off.iter().position(|other| *other == id) {
            setup.off.remove(pos);
        } else {
            setup.off.push(id);
        }
    });
}

/// Adds a standing instruction to the device setup. Returns true if it was new and added.
pub fn add_instruction(s: &mut State, text: &str, tx: &mut Tx) -> bool {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return false;
    }
    if s.autowiki
        .updates
        .device_setup
        .instructions
        .iter()
        .any(|old| old.eq_ignore_ascii_case(&text))
    {
        s.toast("That instruction is already listed", false, tx);
        return false;
    }
    let added = text.clone();
    mutate_device_setup(
        s,
        tx,
        Some("Added standing instruction".into()),
        move |setup| {
            setup::add_instruction(setup, &added);
        },
    );
    true
}

/// Removes the standing instruction at `index`.
pub fn remove_instruction(s: &mut State, index: usize, tx: &mut Tx) {
    let Some(target) = s
        .autowiki
        .updates
        .device_setup
        .instructions
        .get(index)
        .cloned()
    else {
        return;
    };
    mutate_device_setup(s, tx, None, move |setup| {
        setup.instructions.retain(|i| i != &target);
    });
}

/// Adds a project note to the device setup. Returns true when added.
pub fn add_note(s: &mut State, text: &str, by: &str, tx: &mut Tx) -> bool {
    let text = text.trim().to_owned();
    let by = if by.trim().is_empty() {
        "Unknown".to_owned()
    } else {
        by.trim().to_owned()
    };
    if text.is_empty() {
        return false;
    }
    let note = Note {
        text,
        by,
        on: today(),
    };
    if s.autowiki
        .updates
        .device_setup
        .notes
        .iter()
        .any(|old| old.text.trim() == note.text)
    {
        s.toast("That note is already saved", false, tx);
        return false;
    }
    let saved_note = note.clone();
    mutate_device_setup(s, tx, Some("Saved project note".into()), move |setup| {
        setup::add_note(setup, saved_note.clone());
    });
    true
}

/// Removes the project note at `index`.
pub fn remove_note(s: &mut State, index: usize, tx: &mut Tx) {
    let Some(target) = s.autowiki.updates.device_setup.notes.get(index).cloned() else {
        return;
    };
    mutate_device_setup(s, tx, None, move |setup| {
        setup.notes.retain(|n| n != &target);
    });
}

/// Answers a waiting "Question for you": saves the answer as a project note and marks the question answered.
pub fn answer_question(s: &mut State, id: PageId, answer: &str, by: &str, tx: &mut Tx) -> bool {
    let answer = answer.trim().to_owned();
    if answer.is_empty() {
        return false;
    }
    let by = if by.trim().is_empty() {
        "Unknown".to_owned()
    } else {
        by.trim().to_owned()
    };
    let on = today();
    let at = now();
    let Some(q) = s
        .autowiki
        .updates
        .questions
        .iter_mut()
        .find(|q| q.id == id && q.waiting())
    else {
        return false;
    };
    q.state = QuestionState::Answered { at };
    setup::add_note(
        &mut s.autowiki.updates.device_setup,
        Note {
            text: answer.clone(),
            by: by.clone(),
            on: on.clone(),
        },
    );
    recompute_effective(s);
    if s.autowiki.store().is_some() {
        s.autowiki.change_beside(move |store| {
            store.answer_question(id, &answer, &by, &on, at)?;
            Ok(Some("Saved answer as a project note".into()))
        });
        tx.request_poll();
    } else {
        s.toast("Saved answer as a project note", false, tx);
    }
    true
}

/// Skips a waiting "Question for you" for good so it never returns.
pub fn skip_question(s: &mut State, id: PageId, tx: &mut Tx) {
    let at = now();
    let Some(q) = s
        .autowiki
        .updates
        .questions
        .iter_mut()
        .find(|q| q.id == id && q.waiting())
    else {
        return;
    };
    q.state = QuestionState::Skipped { at };
    if s.autowiki.store().is_some() {
        s.autowiki.change_beside(move |store| {
            store.skip_question(id, at)?;
            Ok(None)
        });
        tx.request_poll();
    }
}

/// Answers a gap listed on a page by saving a project note.
pub fn answer_gap(s: &mut State, answer: &str, by: &str, tx: &mut Tx) -> bool {
    add_note(s, answer, by, tx)
}

/// Adds a custom question under `(group, title)` in `setup.yml`, and wires it into either:
/// - the active outline (when planning a first wiki),
/// - an existing page (`existing_page` or title match), or
/// - a new AutoWiki-managed page in the wiki.
pub fn add_custom_question(
    s: &mut State,
    group: &str,
    title: &str,
    question: &str,
    existing_page: Option<PageId>,
    by: Signed,
    tx: &mut Tx,
) -> Result<(), String> {
    let (group, title) = if let Some(id) = existing_page
        && let Some(page) = s.autowiki.page(id)
    {
        (page.group.clone(), page.title().to_owned())
    } else {
        (group.trim().to_owned(), title.trim().to_owned())
    };
    let question = question.split_whitespace().collect::<Vec<_>>().join(" ");
    // Validate on a scratch clone first so nothing mutates on error.
    let mut trial = s.autowiki.updates.device_setup.clone();
    setup::add_question(&mut trial, &group, &title, &question)?;

    let (g_save, t_save, q_save) = (group.clone(), title.clone(), question.clone());
    mutate_device_setup(s, tx, None, move |setup| {
        let _ = setup::add_question(setup, &g_save, &t_save, &q_save);
    });

    // If an outline is open, add the question straight into it.
    if let First::Planned(proposed) = &mut s.autowiki.first {
        let key = link_name(&title);
        if let Some(row) = proposed
            .rows
            .iter_mut()
            .find(|r| link_name(&r.plan.title) == key)
        {
            row.on = true;
            if !row
                .plan
                .questions
                .iter()
                .any(|q| q.eq_ignore_ascii_case(&question))
            {
                row.plan.questions.push(question);
            }
        } else {
            proposed.rows.push(Row {
                on: true,
                plan: Planned {
                    default: None,
                    title,
                    group,
                    questions: vec![question],
                    start_from: Vec::new(),
                },
                left_out: None,
            });
        }
        s.toast("Added question to the outline", false, tx);
        return Ok(());
    }

    // Otherwise attach it to the matching live page, or create one for AutoWiki to fill on update.
    let target = existing_page
        .and_then(|id| s.autowiki.page(id))
        .or_else(|| s.autowiki.find(&title))
        .map(|p| (p.id, p.current().id, p.title().to_owned()));
    if let Some((id, base, name)) = target {
        let q = question.clone();
        s.autowiki.start(
            Ask::Edit {
                id,
                base,
                change: Box::new(move |page| {
                    let has = page.questions.iter().any(|old| match old {
                        Question::Own(text) => text.eq_ignore_ascii_case(&q),
                        _ => false,
                    });
                    if !has {
                        page.questions.push(Question::Own(q.clone()));
                        if !page
                            .unanswered
                            .iter()
                            .any(|old| old.eq_ignore_ascii_case(&q))
                        {
                            page.unanswered.push(q);
                        }
                    }
                    true
                }),
            },
            Slot::default(),
        );
        s.autowiki.updates.work.dirty = true;
        s.toast(format!("Added question to {name}"), false, tx);
        tx.request_poll();
    } else if !s.autowiki.pages.is_empty() {
        let order = s
            .autowiki
            .pages
            .iter()
            .filter(|p| p.group == group)
            .map(|p| p.order.saturating_add(1))
            .max()
            .unwrap_or(0);
        let origin = Origin::AutoWiki(Written {
            prs: Vec::new(),
            commit: String::new(),
            tool: active_harness(s),
            model: None,
        });
        let text = Text {
            title: title.clone(),
            body: format!("AutoWiki will answer \"{question}\" on the next update.\n"),
            summary: "Added custom question".into(),
        };
        let page = Page {
            questions: vec![Question::Own(question.clone())],
            unanswered: vec![question],
            ..Page::new(new_id(), &group, order, text, by, origin)
        };
        s.autowiki
            .start(Ask::Create(Box::new(page)), Slot::default());
        s.autowiki.updates.work.dirty = true;
        s.toast(format!("Added page {title}"), false, tx);
        tx.request_poll();
    } else {
        s.toast("Saved custom question", false, tx);
    }
    Ok(())
}

/// Removes a custom question from `setup.yml` and from its page. If the page has no questions left, AutoWiki proposes
/// archiving it.
pub fn remove_custom_question(s: &mut State, title: &str, question: &str, tx: &mut Tx) {
    let (t_save, q_save) = (title.to_owned(), question.to_owned());
    mutate_device_setup(s, tx, None, move |setup| {
        setup::remove_question(setup, &t_save, &q_save);
    });
    let Some(page) = s.autowiki.find(title) else {
        return;
    };
    let (id, base) = (page.id, page.current().id);
    let commit = page
        .baseline
        .clone()
        .or_else(|| {
            s.autowiki
                .updates
                .processed
                .as_ref()
                .map(|p| p.commit.clone())
        })
        .unwrap_or_default();
    let q_drop = question.trim().to_owned();
    let tool = active_harness(s);
    let at = now();
    s.autowiki.start(
        Ask::Edit {
            id,
            base,
            change: Box::new(move |page| {
                let before = page.questions.len();
                page.questions.retain(|old| match old {
                    Question::Own(text) => !text.trim().eq_ignore_ascii_case(&q_drop),
                    Question::Default(_) => true,
                });
                page.unanswered
                    .retain(|old| !old.trim().eq_ignore_ascii_case(&q_drop));
                page.tried
                    .retain(|old| !old.trim().eq_ignore_ascii_case(&q_drop));
                if page.questions.len() == before {
                    return false;
                }
                if page.archived.is_none() {
                    if page.questions.is_empty() {
                        page.proposal = Some(Proposal {
                            base: page.current().id,
                            what: Offered::Archive,
                            reason: "All questions were removed from this page.".into(),
                            written: Written {
                                prs: Vec::new(),
                                commit,
                                tool,
                                model: None,
                            },
                            before: page.baseline.clone(),
                            at,
                        });
                    } else if let Some(old_block) = find_answer_block(&page.current().body, &q_drop)
                    {
                        let change = Change {
                            old: old_block,
                            new: String::new(),
                            pr: None,
                            sources: Vec::new(),
                        };
                        if proposal::apply(&page.current().body, std::slice::from_ref(&change))
                            .is_some()
                        {
                            page.proposal = Some(Proposal {
                                base: page.current().id,
                                what: Offered::Edit(Edits {
                                    changes: vec![change],
                                    sources: BTreeMap::new(),
                                    reasons: page.reasons.clone(),
                                }),
                                reason: format!("Removed question: {q_drop}"),
                                written: Written {
                                    prs: Vec::new(),
                                    commit,
                                    tool,
                                    model: None,
                                },
                                before: page.baseline.clone(),
                                at,
                            });
                        }
                    }
                }
                true
            }),
        },
        Slot::default(),
    );
    s.toast("Removed question", false, tx);
    tx.request_poll();
}

/// Finds a unique block in `body` answering `question` (placeholder line, matching Markdown heading section, or
/// single matching paragraph) so removing one question from a multi-question page proposes removing its answer.
fn find_answer_block(body: &str, question: &str) -> Option<String> {
    let q = question.trim();
    if q.is_empty() {
        return None;
    }
    let placeholder_nl = format!("AutoWiki will answer \"{q}\" on the next update.\n");
    if body.matches(&placeholder_nl).count() == 1 {
        return Some(placeholder_nl);
    }
    let placeholder = format!("AutoWiki will answer \"{q}\" on the next update.");
    if body.matches(&placeholder).count() == 1 {
        return Some(placeholder);
    }
    let q_norm = norm_words(q);
    // Check Markdown sections (`## Heading` .. next heading of same or higher level).
    let lines: Vec<&str> = body.split_inclusive('\n').collect();
    let mut section_matches = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        let level = trimmed.bytes().take_while(|&b| b == b'#').count();
        if level == 0 || level > 6 || !trimmed.as_bytes().get(level).is_some_and(|&b| b == b' ') {
            continue;
        }
        let heading = trimmed[level..].trim();
        let h_norm = norm_words(heading);
        if !h_norm.is_empty()
            && (h_norm == q_norm || h_norm.contains(&q_norm) || q_norm.contains(&h_norm))
        {
            let mut end = i + 1;
            while end < lines.len() {
                let next = lines[end].trim_start();
                let next_level = next.bytes().take_while(|&b| b == b'#').count();
                if next_level > 0
                    && next_level <= level
                    && next.as_bytes().get(next_level).is_some_and(|&b| b == b' ')
                {
                    break;
                }
                end += 1;
            }
            section_matches.push(lines[i..end].concat());
        }
    }
    if section_matches.len() == 1 {
        let block = section_matches.remove(0);
        if body.matches(&block).count() == 1 {
            return Some(block);
        }
    }
    // Check individual paragraphs mentioning the question or all of its distinctive words.
    let q_lower = q.to_lowercase();
    let words: Vec<String> = q_norm
        .split_whitespace()
        .filter(|w| w.len() >= 4)
        .map(str::to_owned)
        .collect();
    let paras: Vec<&str> = body
        .split("\n\n")
        .filter(|p| !p.trim().is_empty())
        .collect();
    let exact: Vec<&str> = paras
        .iter()
        .copied()
        .filter(|p| p.to_lowercase().contains(&q_lower))
        .collect();
    if exact.len() == 1 && body.matches(exact[0]).count() == 1 {
        return Some(exact[0].to_owned());
    }
    if words.len() >= 2 {
        let by_words: Vec<&str> = paras
            .iter()
            .copied()
            .filter(|p| {
                let pl = p.to_lowercase();
                words.iter().all(|w| pl.contains(w.as_str()))
            })
            .collect();
        if by_words.len() == 1 && body.matches(by_words[0]).count() == 1 {
            return Some(by_words[0].to_owned());
        }
    }
    None
}

fn norm_words(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Copies questions, instructions and settings from `source` into this repository's setup, leaving project notes behind.
/// Also applies copied custom questions onto existing pages (or creates missing custom pages) and queues them for answers.
pub fn copy_setup_from(s: &mut State, source: &Setup, from_name: &str, tx: &mut Tx) {
    let copied = setup::copy_from(&s.autowiki.updates.device_setup, source);
    let groups = copied.groups.clone();
    let tool = active_harness(s);
    let label = from_name.to_owned();
    let sync_pages = !s.autowiki.pages.is_empty() && !groups.is_empty();
    s.autowiki.updates.device_setup = copied.clone();
    recompute_effective(s);
    if s.autowiki.store().is_some() {
        let toast = format!("Copied setup from {label} (kept this repository's notes)");
        s.autowiki.change_beside(move |store| {
            store.change_setup(|setup| *setup = copied.clone())?;
            if sync_pages {
                sync_groups_in_store(store, &groups, tool);
            }
            Ok(Some(toast))
        });
        s.autowiki.updates.work.dirty = true;
        tx.request_poll();
    } else {
        if sync_pages {
            sync_groups_in_memory(&mut s.autowiki.pages, &groups, tool);
        }
        s.autowiki.updates.work.dirty = true;
        s.toast(
            format!("Copied setup from {label} (kept this repository's notes)"),
            false,
            tx,
        );
    }
}

/// Applies custom sections/pages from `groups` onto `store`'s pages: attaches any missing questions to existing
/// pages and creates missing custom pages, queueing every newly added question in `page.unanswered`.
pub fn sync_groups_in_store(store: &Store, groups: &[Group], tool: Harness) {
    let (pages, _) = store.load(Vec::new());
    if pages.is_empty() {
        return;
    }
    let at = now();
    let by = Signed {
        name: "AutoWiki".into(),
        initials: "A".into(),
        at,
    };
    let mut orders: BTreeMap<String, u32> = BTreeMap::new();
    for p in &pages {
        let next = p.order.saturating_add(1);
        orders
            .entry(p.group.clone())
            .and_modify(|cur| *cur = (*cur).max(next))
            .or_insert(next);
    }
    for group in groups {
        let g = group.name.trim();
        if g.is_empty() {
            continue;
        }
        for own in &group.pages {
            let title = own.title.trim();
            if title.is_empty() || own.questions.is_empty() {
                continue;
            }
            let key = link_name(title);
            if let Some(existing) = pages
                .iter()
                .find(|p| p.archived.is_none() && link_name(p.title()) == key)
            {
                let qs = own.questions.clone();
                let _ = store.revisit(existing.id, |page| {
                    for q in &qs {
                        let has = page.questions.iter().any(|old| match old {
                            Question::Own(text) => text.eq_ignore_ascii_case(q),
                            _ => false,
                        });
                        if !has {
                            page.questions.push(Question::Own(q.clone()));
                            if !page
                                .unanswered
                                .iter()
                                .any(|old| old.eq_ignore_ascii_case(q))
                            {
                                page.unanswered.push(q.clone());
                            }
                        }
                    }
                });
            } else {
                let order = *orders.entry(g.to_owned()).or_insert(0);
                *orders.get_mut(g).unwrap() = order.saturating_add(1);
                let page =
                    placeholder_custom_page(g, order, title, &own.questions, by.clone(), tool);
                let _ = store.create(&page);
            }
        }
    }
}

fn sync_groups_in_memory(pages: &mut Vec<Page>, groups: &[Group], tool: Harness) {
    if pages.is_empty() {
        return;
    }
    let by = Signed {
        name: "AutoWiki".into(),
        initials: "A".into(),
        at: now(),
    };
    for group in groups {
        let g = group.name.trim();
        if g.is_empty() {
            continue;
        }
        for own in &group.pages {
            let title = own.title.trim();
            if title.is_empty() || own.questions.is_empty() {
                continue;
            }
            let key = link_name(title);
            if let Some(existing) = pages
                .iter_mut()
                .find(|p| p.archived.is_none() && link_name(p.title()) == key)
            {
                for q in &own.questions {
                    let has = existing.questions.iter().any(|old| match old {
                        Question::Own(text) => text.eq_ignore_ascii_case(q),
                        _ => false,
                    });
                    if !has {
                        existing.questions.push(Question::Own(q.clone()));
                        if !existing
                            .unanswered
                            .iter()
                            .any(|old| old.eq_ignore_ascii_case(q))
                        {
                            existing.unanswered.push(q.clone());
                        }
                    }
                }
            } else {
                let order = pages
                    .iter()
                    .filter(|p| p.group == g)
                    .map(|p| p.order.saturating_add(1))
                    .max()
                    .unwrap_or(0);
                pages.push(placeholder_custom_page(
                    g,
                    order,
                    title,
                    &own.questions,
                    by.clone(),
                    tool,
                ));
            }
        }
    }
}

fn placeholder_custom_page(
    group: &str,
    order: u32,
    title: &str,
    questions: &[String],
    by: Signed,
    tool: Harness,
) -> Page {
    let origin = Origin::AutoWiki(Written {
        prs: Vec::new(),
        commit: String::new(),
        tool,
        model: None,
    });
    let body = questions
        .iter()
        .map(|q| format!("AutoWiki will answer \"{q}\" on the next update.\n"))
        .collect::<String>();
    let text = Text {
        title: title.to_owned(),
        body,
        summary: "Added custom question".into(),
    };
    Page {
        questions: questions.iter().cloned().map(Question::Own).collect(),
        unanswered: questions.to_vec(),
        ..Page::new(new_id(), group, order, text, by, origin)
    }
}

/// Lists other repositories on this computer that have a readable AutoWiki setup.
pub fn other_setups(s: &State) -> Vec<(String, Setup)> {
    s.autowiki
        .store()
        .map(Store::other_setups)
        .unwrap_or_default()
}

/// Opens the shared previewed commit-or-PR save dialog for `.github/slice-wiki.yml`.
pub fn share_setup(s: &mut State, include_notes: bool, tx: &mut Tx) -> Result<(), String> {
    if !crate::views::pull_requests::has_wiki(s) || s.github.live.is_none() {
        return Err("Connect this repository's GitHub inbox to share the setup.".into());
    }
    match &s.autowiki.repo_setup {
        RepoSetup::Broken { why, .. } => {
            return Err(format!(
                "Fix {WIKI_SETUP_PATH} on GitHub first ({why}). Slice won't overwrite a file it can't read."
            ));
        }
        RepoSetup::Unread => {
            refresh_repo_setup(s, tx);
            return Err(format!(
                "Still reading {WIKI_SETUP_PATH} from GitHub. Try again in a moment."
            ));
        }
        RepoSetup::Error(why) => {
            return Err(format!(
                "Slice couldn't read {WIKI_SETUP_PATH} from GitHub ({why}). Refresh the inbox first."
            ));
        }
        RepoSetup::Missing
        | RepoSetup::Pending { .. }
        | RepoSetup::Approved { .. }
        | RepoSetup::Dismissed { .. } => {}
    }
    let to_share = setup::for_sharing(&s.autowiki.updates.device_setup, include_notes);
    let yaml = setup::to_yaml(&to_share)
        .map_err(|e| format!("Slice can't write this setup file: {e}."))?;
    let read = s.autowiki.repo_setup.read();
    let old = read.and_then(|r| r.yaml.clone()).unwrap_or_default();
    let blob = read.and_then(|r| r.blob.clone());
    if yaml == old {
        return Err(format!("Nothing changed in {WIKI_SETUP_PATH}."));
    }
    let warning =
        (!include_notes && !s.autowiki.updates.device_setup.notes.is_empty()).then(|| {
            "Project notes are left out. Tick “Include project notes” to share them too.".into()
        });
    crate::views::pull_requests::automations::merge::save::open(
        s,
        crate::views::pull_requests::automations::merge::save::File {
            path: WIKI_SETUP_PATH,
            yaml,
            old,
            blob,
        },
        format!("Share AutoWiki setup to {WIKI_SETUP_PATH}"),
        "Add AutoWiki setup".into(),
        warning,
    );
    tx.request_poll();
    Ok(())
}

/// Called by the shared save dialog after `.github/slice-wiki.yml` was committed or opened as a PR.
pub fn shared_saved(s: &mut State, yaml: &str, saved: &Saved, tx: &mut Tx) {
    match saved {
        Saved::Committed { .. } => {
            // The user just committed this exact file: approve it right away so they aren't asked to review their own commit.
            let hash = setup::hash(yaml);
            if let Ok(parsed) = setup::parse(yaml) {
                let branch = s
                    .github
                    .live
                    .as_ref()
                    .map(|l| l.repo.base.clone())
                    .unwrap_or_else(|| "main".into());
                let read = RulesRead {
                    branch,
                    yaml: Some(yaml.to_owned()),
                    blob: None,
                };
                let eff = setup::effective(&s.autowiki.updates.device_setup, Some(&parsed));
                s.autowiki.updates.setup = eff.clone();
                s.autowiki.updates.settings = super::update::Settings::of(&eff);
                s.autowiki.updates.repo_setup_state.approved_setup = Some(hash.clone());
                s.autowiki.updates.repo_setup_state.dismissed_setup = None;
                s.autowiki.repo_setup = RepoSetup::Approved {
                    read,
                    setup: parsed,
                    hash: hash.clone(),
                };
                let yaml_owned = yaml.to_owned();
                if s.autowiki.store().is_some() {
                    s.autowiki.change_beside(move |store| {
                        store.approve_repo_setup(&hash, &yaml_owned)?;
                        Ok(None)
                    });
                    tx.request_poll();
                }
            }
        }
        Saved::Opened { number, url } => {
            s.autowiki_ui.shared_pr = Some((*number, url.clone()));
        }
    }
}
