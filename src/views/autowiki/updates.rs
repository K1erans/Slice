//! The Updates list: how the wiki is kept current, what an update is doing now or waits for, and what every one before
//! did and why. Reached from the foot of the page list.
//!
//! [`standing`] turns [`Updates`] into the one thing to say; the foot says it in a word or two, the card in full.

mod runs;
mod scenes;
pub mod settings;

use rune::{El, Icon, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Spinner};
use slice_core::wiki::judge::Check;
use slice_core::wiki::merged::Merged;
use slice_core::wiki::setup::Updates as When;
use slice_core::wiki::{Page, PageId, age};

pub use runs::{open_update, outcome_words};
pub use scenes::*;

use super::custom::{self, CustomTab};
use super::freshness::{pending, update_button};
use super::setup::{counted, tool};
use super::sources;
use super::{Confirm, Mode, is_narrow, offers, open_page, ordered, setup};
use crate::autowiki::now;
use crate::autowiki::record::{Outcome, UpdateRecord};
use crate::autowiki::update::{self, Block, Running, Stage, Updates};
use crate::icons;
use crate::state::{PrFilter, Route, State};
use crate::theme::{colors, size, ty};
use crate::ui;

/// From this much room the settings stand beside the list. With less they open above it.
const BESIDE_FROM: f32 = 820.0;
/// The widest the list gets, and the settings beside it.
const LIST_W: f32 = 760.0;
const SETTINGS_W: f32 = 264.0;
const DAY: u64 = 24 * 60 * 60;

/// What this screen keeps between frames.
#[derive(Default)]
pub struct UpdatesUi {
    list: runs::List,
    settings: settings::Edit,
    /// Where they don't fit beside the list, the settings are open above it.
    settings_open: bool,
    /// What the due time last read as, to draw again when it changes.
    due: String,
}

/// Where a wiki's updates stand, in the order in which it matters.
#[derive(Clone, Copy)]
pub enum Standing<'a> {
    Running(&'a Running),
    /// Another window runs one.
    Elsewhere,
    /// A rebuild ended half way. It goes on when a person says so.
    HalfRebuilt(&'a UpdateRecord),
    /// Slice can't read what merged: the repository's inbox isn't connected.
    NotConnected,
    Rewritten,
    Trouble(&'a str),
    /// The newest update found this many pages, more than it may change without asking.
    OverLimit(usize),
    Paused,
    /// Slice hasn't read what merged yet.
    NotRead,
    /// The newest update ended early: why.
    Stopped(&'a str),
    /// The newest update is done but for this many pages it couldn't bring up to date.
    Failed(usize),
    /// One starts by itself, at this Unix time.
    Due(u64),
    /// Merges wait for a person.
    Waiting,
    /// Everything is checked, and this many suggestions wait for a person.
    Review(usize),
    Current,
}

/// Slice can read what merged: this repository's inbox is connected.
fn reads(s: &State) -> bool {
    update::active(s) || s.autowiki_ui.sample_runner.is_some()
}

/// Slice has read everything that merged. Before that nobody knows whether the wiki, or a page, is current.
pub fn looked(s: &State) -> bool {
    reads(s) && s.autowiki.updates.caught_up()
}

/// Updates start by themselves.
fn automatic(u: &Updates) -> bool {
    u.settings.when != When::Manual && !u.processed.as_ref().is_some_and(|done| done.paused)
}

/// The pages with something to settle, in the list's order, and then the pages to add.
fn suggestions(s: &State) -> Vec<PageId> {
    let pages = ordered(s).into_iter().filter(|p| pending(p).is_some());
    let pages = pages.map(|p| p.id);
    pages.chain(offers(s).map(|offer| offer.id)).collect()
}

/// The pages with a custom question that waits for an answer.
fn unanswered(s: &State) -> impl Iterator<Item = &Page> {
    let pages = s.autowiki.pages.iter();
    pages.filter(|p| p.archived.is_none() && !p.unanswered.is_empty())
}

/// What merged and isn't in the wiki yet.
fn waiting(u: &Updates) -> Option<&Merged> {
    let merged = u.waiting.as_ref()?;
    (!merged.prs.is_empty() || !merged.direct.is_empty()).then_some(merged)
}

pub fn standing(s: &State) -> Standing<'_> {
    let u = &s.autowiki.updates;
    if let Some(running) = &u.running {
        return Standing::Running(running);
    }
    if u.elsewhere {
        return Standing::Elsewhere;
    }
    let newest = u.past.first().map(|(_, record)| record);
    let half = |r: &&UpdateRecord| r.rebuild && r.finished.is_none() && r.waits.is_none();
    if let Some(rebuild) = newest.filter(half) {
        return Standing::HalfRebuilt(rebuild);
    }
    let paused = u.processed.as_ref().is_some_and(|done| done.paused);
    if !reads(s) {
        return if paused {
            Standing::Paused
        } else {
            Standing::NotConnected
        };
    }
    match &u.blocked {
        Some(Block::Rewritten) => return Standing::Rewritten,
        Some(Block::Trouble(why)) => return Standing::Trouble(why),
        None => {}
    }
    if let Some(judged) = newest.and_then(|r| r.waits.as_ref()) {
        let changes = |c: &Check| matches!(c, Check::Change | Check::Archive);
        let pages = judged.pages.iter().filter(|p| changes(&p.check)).count();
        return Standing::OverLimit(pages + judged.create.len());
    }
    if paused {
        return Standing::Paused;
    }
    if let Some(due) = u.due {
        return Standing::Due(due);
    }
    if let Some(why) = newest.and_then(|r| r.stopped.as_deref()) {
        return Standing::Stopped(why);
    }
    let failed = newest.map_or(0, |r| r.count(|o| matches!(o, Outcome::Failed { .. })));
    match suggestions(s).len() {
        _ if waiting(u).is_some() => Standing::Waiting,
        _ if !looked(s) => Standing::NotRead,
        _ if failed > 0 => Standing::Failed(failed),
        0 => Standing::Current,
        n => Standing::Review(n),
    }
}

/// The open wiki is one that updates keep, so it has this screen.
pub fn kept(s: &State) -> bool {
    let u = &s.autowiki.updates;
    let any = u.processed.is_some() || u.running.is_some() || u.elsewhere || !u.past.is_empty();
    any && !s.autowiki.pages.is_empty()
}

/// The title of pull request `n`, from any update that covers it or will.
pub fn pr_title(s: &State, n: u32) -> Option<&str> {
    let u = &s.autowiki.updates;
    let merged = u.waiting.iter().flat_map(|m| &m.prs);
    let mut merged = merged.map(|pr| (pr.number, pr.title.as_str()));
    let running = u.running.iter().map(|r| &r.record);
    let covered = running.chain(u.past.iter().map(|(_, r)| r));
    let mut covered = covered.flat_map(|r| r.prs.iter().map(|(n, title)| (*n, title.as_str())));
    let found = merged
        .find(|(number, _)| *number == n)
        .or_else(|| covered.find(|(number, _)| *number == n));
    found.map(|(_, title)| title)
}

/// Why no update can be started from a button now.
pub fn cannot_start(s: &State) -> Option<String> {
    blocked(s, update::cannot_start)
}

/// The same for **Rebuild**, which also helps when an update can't.
fn cannot_rebuild(s: &State) -> Option<String> {
    blocked(s, update::cannot_rebuild)
}

fn blocked(s: &State, why: impl Fn(&State) -> Option<String>) -> Option<String> {
    let u = &s.autowiki.updates;
    if u.running.is_some() {
        Some("An update is running".to_owned())
    } else if u.elsewhere {
        Some("Another Slice window is updating this wiki".to_owned())
    } else if s.autowiki_ui.sample_runner.is_some() {
        None
    } else {
        why(s)
    }
}

pub fn show(s: &mut State) {
    s.autowiki_ui.mode = Mode::Updates;
}

fn close(s: &mut State) {
    s.autowiki_ui.mode = Mode::Read;
}

/// Keeps the due time and the number fields as they are. True when something on screen changed.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    if s.route != Route::AutoWiki {
        return false;
    }
    settings::sync(s);
    let due = match standing(s) {
        Standing::Due(at) => {
            tx.wake_after(std::time::Duration::from_secs(10));
            until(at, now())
        }
        _ => String::new(),
    };
    let changed = s.autowiki_ui.updates.due != due;
    s.autowiki_ui.updates.due = due;
    changed
}

/// How long until `at`: "8 min", "5 hours", "a moment".
fn until(at: u64, now: u64) -> String {
    let left = at.saturating_sub(now);
    // Rounded up: "in 1 min" until it starts.
    let minutes = left.div_ceil(60);
    match minutes {
        0 => "a moment".to_owned(),
        1..60 => format!("{minutes} min"),
        60..2_880 => counted((minutes / 60) as usize, "hour"),
        _ => counted((left / DAY) as usize, "day"),
    }
}

// ---------------------------------------------------------------------------
// In the page list

/// The row below the pages that leads here, with where things stand.
pub fn foot(s: &State, k: &Kit) -> Option<El> {
    if !kept(s) {
        return None;
    }
    let m = colors();
    let u = &s.autowiki.updates;
    let standing = standing(s);
    let (said, color) = match standing {
        Standing::Running(r) => (stage(r).0.to_owned(), m.fg_muted),
        Standing::Elsewhere => ("In another window".to_owned(), m.fg_muted),
        Standing::HalfRebuilt(_) => ("Rebuild stopped".to_owned(), m.warning),
        Standing::NotConnected => ("Not connected".to_owned(), m.fg_muted),
        Standing::NotRead => ("Checking".to_owned(), m.fg_muted),
        Standing::Review(n) => (format!("{n} to review"), m.fg),
        Standing::Rewritten => ("Needs a rebuild".to_owned(), m.warning),
        Standing::Trouble(_) => ("Can't update".to_owned(), m.warning),
        Standing::OverLimit(n) => (
            format!(
                "{} {}",
                counted(n, "page"),
                if n == 1 { "waits" } else { "wait" }
            ),
            m.warning,
        ),
        Standing::Paused => ("Paused".to_owned(), m.fg_muted),
        Standing::Stopped(_) => ("Stopped".to_owned(), m.warning),
        Standing::Failed(n) => (format!("{n} failed"), m.danger),
        Standing::Due(at) => (format!("In {}", until(at, now())), m.fg_muted),
        Standing::Waiting => (merges_waiting(u), m.fg_muted),
        Standing::Current => {
            let waiting = custom::waiting_count(s);
            let unanswered = unanswered(s).count();
            if waiting > 0 {
                (counted(waiting, "question"), m.fg)
            } else if unanswered > 0 {
                (format!("{} waiting", counted(unanswered, "page")), m.fg_muted)
            } else {
                ("Current".to_owned(), m.fg_muted)
            }
        }
    };
    let lead = match standing {
        Standing::Running(_) | Standing::NotRead => {
            Spinner::new().size(13.0).color(m.fg_muted).build(k)
        }
        _ => rune::icon(&icons::REFRESH_CW, 14.0).color(m.fg_muted),
    };
    let on = s.autowiki_ui.mode == Mode::Updates && s.autowiki_ui.editor.is_none();
    let open = row()
        .key("autowiki/updates/open")
        .role("button")
        .label(format!("Updates: {said}"))
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(size::RADIUS_MD)
        .fill(if on {
            m.muted
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(show)
        .child(lead)
        .child(
            text("Updates")
                .font(if on { ty::LABEL_MEDIUM } else { ty::LABEL })
                .color(m.fg)
                .nowrap(),
        )
        .child(rune::spacer())
        .child(
            text(said)
                .font(ty::META)
                .color(color)
                .truncate()
                .shrink()
                .min_w(0.0),
        );
    Some(
        col()
            .key("autowiki/updates/foot")
            .w_full()
            .px(8.0)
            .py(8.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
            .child(ui::pressable(open, k)),
    )
}

// ---------------------------------------------------------------------------
// The screen

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let beside = s.autowiki_ui.detail_w >= BESIDE_FROM;
    let open = s.autowiki_ui.updates.settings_open;
    let mut buttons = row().gap(8.0);
    if !beside {
        buttons = buttons.child(
            Button::new("Settings")
                .icon(&icons::SETTINGS)
                .variant(if open {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Ghost
                })
                .expanded(open)
                .on_press(|s: &mut State| {
                    let ui = &mut s.autowiki_ui.updates;
                    ui.settings_open = !ui.settings_open;
                })
                .build(k)
                .key("autowiki/updates/settings-toggle"),
        );
    }
    buttons = buttons
        .child(
            Button::new("Setup")
                .icon(&icons::LIST)
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| custom::open(s, CustomTab::Questions))
                .build(k)
                .key("autowiki/updates/custom-setup"),
        )
        .child(
            Button::new("Back to the wiki")
                .icon(&icons::BOOK_TEXT)
                .on_press(close)
                .build(k)
                .key("autowiki/updates/close"),
        );
    let heading = col()
        .gap(6.0)
        .child(
            text("Updates")
                .font(ty::H1)
                .color(m.fg)
                .role("heading"),
        )
        .child(
            text("When pull requests merge, AutoWiki checks every page they could affect. This is what it did, and why.")
                .font(ty::BODY)
                .color(m.fg_muted)
                .wrap(),
        );
    let head = if is_narrow(s) {
        col().gap(12.0).child(heading.w_full()).child(buttons)
    } else {
        row()
            .gap(24.0)
            .items_start()
            .child(heading.grow(1.0).shrink().min_w(0.0))
            .child(buttons)
    };
    let mut list = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .max_w(LIST_W)
        .gap(28.0)
        .child(card(s, k));
    if let Some(ask) = custom::waiting_card(s, k) {
        list = list.child(ask);
    }
    if open && !beside {
        list = list.child(settings::view(s, k, layer));
    }
    list = list.child(runs::view(s, k));
    let mut body = row().w_full().gap(28.0).items_start().child(list);
    if beside {
        body = body.child(col().w(SETTINGS_W).child(settings::view(s, k, layer)));
    }
    let wide = LIST_W + if beside { SETTINGS_W + 28.0 } else { 0.0 };
    col()
        .key("autowiki/updates")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .on_mount(sources::find_github)
        .child(
            col()
                .w_full()
                .px(size::DETAIL_PX)
                .pt(size::DETAIL_PT)
                .pb(48.0)
                .child(
                    col()
                        .w_full()
                        .max_w(wide)
                        .gap(24.0)
                        .child(head.w_full())
                        .child(body),
                ),
        )
}

/// What a running update does now, in a word and in a sentence.
fn stage(r: &Running) -> (&'static str, String) {
    if r.stopping {
        return (
            "Stopping",
            "Pages that are done stay as they are now.".to_owned(),
        );
    }
    match r.stage {
        Stage::Gathering => (
            "Reading what merged",
            "Slice makes a clean copy of the branch and reads the merged pull requests.".to_owned(),
        ),
        Stage::Judging => (
            "Checking pages",
            format!(
                "{} decides which pages the changes touch.",
                tool(&r.record.runner)
            ),
        ),
        Stage::Editing => (
            "Updating pages",
            "Each page is saved as soon as it is checked.".to_owned(),
        ),
    }
}

/// Where things stand now, and the one thing to do about it.
fn card(s: &State, k: &Kit) -> El {
    let m = colors();
    let u = &s.autowiki.updates;
    let icon = |i: &'static Icon, color| ui::icon(i, color);
    let update = |words: &str| update_button(s, words, "autowiki/updates/now", k);
    let standing = standing(s);
    let mut below = None;
    let (lead, title, says, action): (El, String, String, Option<El>) = match standing {
        Standing::Running(r) => {
            let (title, says) = stage(r);
            let stop = Button::new(if r.stopping { "Stopping…" } else { "Stop" })
                .control_size(ControlSize::Small)
                .disabled(r.stopping)
                .help("Stop this update. Pages that are done stay.")
                .on_press(update::stop)
                .build(k)
                .key("autowiki/updates/stop");
            below = runs::at_work(s, r, k);
            let title = match (r.stopping, r.stage) {
                (false, Stage::Editing) => {
                    let all = &r.record;
                    let changing = runs::changing(all).count() + all.created.len();
                    let left = all.count(|o| matches!(o, Outcome::Waiting));
                    let at = (changing + 1)
                        .saturating_sub(left)
                        .clamp(1, changing.max(1));
                    format!("{title}: {at} of {}", changing.max(1))
                }
                _ => title.to_owned(),
            };
            (
                Spinner::new().size(15.0).color(m.fg_muted).build(k),
                title,
                says,
                Some(stop),
            )
        }
        Standing::Elsewhere => (
            icon(&icons::PENCIL, m.fg_muted),
            "Another window is updating the wiki".to_owned(),
            "Its pages show here as they are saved.".to_owned(),
            None,
        ),
        Standing::HalfRebuilt(r) => {
            let go = Button::new("Go on")
                .control_size(ControlSize::Small)
                .disabled(cannot_rebuild(s).is_some())
                .help(
                    cannot_rebuild(s).unwrap_or_else(|| "Write the pages that are left".to_owned()),
                )
                .on_press(update::rebuild);
            let go = ui::primary_when_actionable(go, cannot_rebuild(s).is_none(), k)
                .key("autowiki/updates/go-on");
            (
                icon(&icons::CIRCLE_ALERT, m.warning),
                "The rebuild stopped halfway".to_owned(),
                half_rebuilt(r),
                Some(if reads(s) {
                    // The way back to ordinary updates, for who doesn't want the rest.
                    row().gap(8.0).child(update("Update now")).child(go)
                } else {
                    connect(k)
                }),
            )
        }
        Standing::NotConnected => (
            icon(&icons::HISTORY, m.fg_muted),
            "Not connected to GitHub".to_owned(),
            format!(
                "Slice reads what merged through this repository's inbox. Connect it to keep the wiki current.{}",
                last_update(u)
            ),
            Some(connect(k)),
        ),
        Standing::NotRead => (
            Spinner::new().size(15.0).color(m.fg_muted).build(k),
            "Checking what merged".to_owned(),
            format!(
                "Slice is reading what changed since the wiki was last checked.{}",
                last_update(u)
            ),
            Some(update("Update now")),
        ),
        Standing::Rewritten => {
            let rebuild = Button::new("Rebuild…")
                .control_size(ControlSize::Small)
                .disabled(cannot_rebuild(s).is_some())
                .help(cannot_rebuild(s).unwrap_or_else(|| "Write every page again".to_owned()))
                .on_press(|s: &mut State| s.autowiki_ui.confirm = Some(Confirm::Rebuild));
            (
                icon(&icons::CIRCLE_ALERT, m.warning),
                "The branch's history was rewritten".to_owned(),
                "The commit this wiki was last checked against is gone, so Slice can't tell what changed since. A rebuild writes every page again from the newest commit.".to_owned(),
                Some(
                    ui::primary_when_actionable(rebuild, cannot_rebuild(s).is_none(), k)
                        .key("autowiki/updates/rebuild"),
                ),
            )
        }
        Standing::Trouble(why) => (
            icon(&icons::CIRCLE_ALERT, m.warning),
            "Updates can't run now".to_owned(),
            format!("{} Slice tries again by itself.", sentence(why)),
            Some(update("Try again")),
        ),
        Standing::OverLimit(n) => {
            let pages = counted(n, "page");
            let go = Button::new(format!("Update {pages}"))
                .control_size(ControlSize::Small)
                .disabled(cannot_start(s).is_some())
                .help(cannot_start(s).unwrap_or_else(|| "Go on with this update".to_owned()))
                .on_press(update::go_on);
            (
                icon(&icons::CIRCLE_ALERT, m.warning),
                format!("{pages} {} updating", if n == 1 { "needs" } else { "need" }),
                format!(
                    "That is more than the {} an update may change without asking, so none was changed yet.",
                    counted(u.settings.limits.pages_per_update as usize, "page")
                ),
                Some(
                    ui::primary_when_actionable(go, cannot_start(s).is_none(), k)
                        .key("autowiki/updates/go-on"),
                ),
            )
        }
        Standing::Paused => (
            icon(&icons::MINUS, m.fg_muted),
            "Automatic updates are paused".to_owned(),
            match waiting(u) {
                _ if !reads(s) => {
                    "Slice isn't connected to GitHub, so it can't see what merged since.".to_owned()
                }
                Some(merged) => format!(
                    "{} since. You can still update it yourself.",
                    merges(merged)
                ),
                None if looked(s) => "Nothing merged since the last check.".to_owned(),
                None => "Slice is reading what merged since the last check.".to_owned(),
            },
            Some(
                row()
                    .gap(8.0)
                    .children(match waiting(u) {
                        _ if !reads(s) => Some(connect(k)),
                        Some(_) => Some(update("Update now")),
                        None => None,
                    })
                    .child(
                        Button::new("Resume")
                            .control_size(ControlSize::Small)
                            .help("Let updates start by themselves again")
                            .on_press(|s: &mut State, tx: &mut Tx| update::pause(s, false, tx))
                            .build(k)
                            .key("autowiki/updates/resume"),
                    ),
            ),
        ),
        Standing::Stopped(why) => (
            icon(&icons::CIRCLE_ALERT, m.warning),
            "The last update stopped early".to_owned(),
            format!(
                "{} {}",
                sentence(why),
                if automatic(u) {
                    "The next merge starts another, or try again now."
                } else {
                    "Try again when you're ready."
                }
            ),
            Some(update("Try again")),
        ),
        Standing::Failed(n) => (
            icon(&icons::CIRCLE_ALERT, m.danger),
            format!("{} couldn't be updated", counted(n, "page")),
            format!(
                "Everything else that merged is checked. {}",
                if automatic(u) {
                    "The next update tries again."
                } else {
                    "Try again when you're ready."
                }
            ),
            Some(update("Try again")),
        ),
        Standing::Due(at) => (
            icon(&icons::HISTORY, m.fg_muted),
            format!("Updates in {}", until(at, now())),
            match waiting(u) {
                Some(merged) if u.settings.when == When::AfterMerges => {
                    format!(
                        "{}. Slice waits a little, so merges close together make one update.",
                        merges(merged)
                    )
                }
                Some(merged) => format!("{}.", merges(merged)),
                None => "Slice looks at what merged then.".to_owned(),
            },
            Some(update("Update now")),
        ),
        Standing::Waiting => (
            icon(&icons::HISTORY, m.fg_muted),
            waiting(u).map(merges).unwrap_or_default(),
            why_waiting(u, now()),
            Some(update("Update now")),
        ),
        Standing::Review(n) => {
            let review = Button::new("Review")
                .control_size(ControlSize::Small)
                .help("Open the first one")
                .on_press(review);
            (
                icon(&icons::FILE_PEN, m.fg),
                suggested(n),
                format!("Everything that merged is checked.{}", last_update(u)),
                Some(ui::primary_when_actionable(review, true, k).key("autowiki/updates/review")),
            )
        }
        Standing::Current => {
            let unanswered_pages = unanswered(s).count();
            if unanswered_pages > 0 {
                (
                    icon(&icons::HISTORY, m.fg_muted),
                    format!(
                        "{unanswered_pages} {} waiting for answers",
                        if unanswered_pages == 1 { "page" } else { "pages" }
                    ),
                    if unanswered(s).any(Page::untried) {
                        "New custom questions were added since the last update.".to_owned()
                    } else {
                        "AutoWiki looked and changed nothing. The answers may already be in the wiki, or the repository may not have them.".to_owned()
                    },
                    Some(update("Update now")),
                )
            } else {
                (
                    icon(&icons::CIRCLE_CHECK, m.success),
                    "The wiki is current".to_owned(),
                    match last_update(u) {
                        last if last.is_empty() => "Nothing merged since it was written.".to_owned(),
                        last => format!("Everything that merged is checked.{last}"),
                    },
                    None,
                )
            }
        }
    };
    if below.is_none() && !matches!(standing, Standing::Running(_)) {
        below = waiting(u).map(|merged| waiting_list(s, merged, k));
    }
    let narrow = is_narrow(s);
    // Why its button is off, unless the card says that already.
    let stuck = match standing {
        _ if action.is_none() || !reads(s) => None,
        Standing::Running(_) | Standing::Trouble(_) | Standing::Review(_) => None,
        Standing::HalfRebuilt(_) | Standing::Rewritten => cannot_rebuild(s),
        _ => cannot_start(s),
    };
    let mut words = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(title)
                .key("autowiki/updates/title")
                .font(ty::ROW_TITLE)
                .color(m.fg)
                .wrap(),
        )
        .child(
            text(says)
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap()
                .selectable(true),
        );
    if let Some(why) = stuck {
        words = words.child(text(sentence(&why)).font(ty::LABEL).color(m.warning).wrap());
    }
    let (action, under) = if narrow {
        (None, action)
    } else {
        (action, None)
    };
    let words = words.children(under.map(|a| row().pt(8.0).child(a)));
    let head = row()
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(12.0)
        .items_start()
        .child(row().w(16.0).h(22.0).center().child(lead))
        .child(words)
        .children(action);
    let mut c = col()
        .key("autowiki/updates/standing")
        .w_full()
        .radius(size::RADIUS_LG)
        .fill(m.surface)
        .border(1.0, m.border)
        .clip_rounded(size::RADIUS_LG)
        .child(head);
    if let Some(below) = below {
        c = c.child(below.w_full().border_sides([1.0, 0.0, 0.0, 0.0], m.border));
    }
    let n = suggestions(s).len();
    if n > 0 && !matches!(standing, Standing::Review(_)) {
        let line = row()
            .key("autowiki/updates/review")
            .role("button")
            .label(format!("{}: review", suggested(n)))
            .w_full()
            .px(16.0)
            .py(10.0)
            .gap(12.0)
            .items_center()
            .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
            .on_press(review)
            .child(
                row()
                    .w(16.0)
                    .center()
                    .child(rune::icon(&icons::FILE_PEN, 14.0).color(m.fg)),
            )
            .child(
                text(suggested(n))
                    .font(ty::LABEL)
                    .color(m.fg)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(rune::icon(&icons::CHEVRON_RIGHT, 14.0).color(m.fg_faint));
        c = c.child(ui::pressable(line, k));
    }
    c
}

/// Opens the first page with something to settle.
fn review(s: &mut State) {
    if let Some(id) = suggestions(s).first() {
        open_page(s, *id);
    }
}

/// "2 suggestions wait for you".
fn suggested(n: usize) -> String {
    let verb = if n == 1 { "waits" } else { "wait" };
    format!("{} {verb} for you", counted(n, "suggestion"))
}

/// Goes to the inbox, where this repository is connected.
fn connect(k: &Kit) -> El {
    Button::new("Connect GitHub")
        .icon(&icons::LINK)
        .control_size(ControlSize::Small)
        .help("Open Pull requests, where you connect this repository")
        .on_press(|s: &mut State| {
            // A remote repository connects itself. A local one is named by its folder.
            let folder = s
                .local
                .target
                .as_ref()
                .map(|t| t.root.to_string_lossy().into_owned());
            if let (Some(folder), None) = (folder, s.local.remote()) {
                s.github.path = TextEdit::new(folder);
            }
            s.navigate(Route::PullRequests(PrFilter::All));
        })
        .build(k)
        .key("autowiki/updates/connect")
}

/// " The last update was 12 min ago.", or nothing before the first.
fn last_update(u: &Updates) -> String {
    let at = u.past.first().and_then(|(_, r)| r.finished);
    at.map_or_else(String::new, |at| {
        format!(" The last update was {}.", age(at, now()))
    })
}

/// Why a rebuild ended half way, how far it is and what is left.
fn half_rebuilt(r: &UpdateRecord) -> String {
    let all = r.pages.len() + r.created.len();
    let left = r.count(|o| matches!(o, Outcome::Waiting));
    let why = r
        .stopped
        .as_deref()
        .map(|why| format!("{} ", sentence(why)));
    let far = match all {
        0 => "No page was written again yet.".to_owned(),
        _ => format!(
            "{} of {} {} done, and the rest takes about {}.",
            all - left,
            counted(all, "page"),
            if all - left == 1 { "is" } else { "are" },
            counted(2 * left, "AI job")
        ),
    };
    format!(
        "{}{far} It goes on when you say so.",
        why.unwrap_or_default()
    )
}

/// `why` with a full stop.
fn sentence(why: &str) -> String {
    let why = why.trim_end();
    let ends = why.ends_with(['.', '!', '?', '…']);
    format!("{why}{}", if ends { "" } else { "." })
}

/// "2 pull requests merged", "1 pull request and 3 commits merged".
fn merges(merged: &Merged) -> String {
    let prs = (!merged.prs.is_empty()).then(|| counted(merged.prs.len(), "pull request"));
    let direct = (!merged.direct.is_empty()).then(|| counted(merged.direct.len(), "commit"));
    let verb = if merged.prs.is_empty() {
        "pushed"
    } else {
        "merged"
    };
    let what: Vec<String> = prs.into_iter().chain(direct).collect();
    format!("{} {verb}", what.join(" and "))
}

/// "2 merges waiting", for the foot of the list.
fn merges_waiting(u: &Updates) -> String {
    let Some(merged) = waiting(u) else {
        return String::new();
    };
    let what = match merged.prs.len() {
        0 => counted(merged.direct.len(), "commit"),
        n => counted(n, "merge"),
    };
    format!("{what} waiting")
}

/// Why merges wait and nothing starts by itself.
fn why_waiting(u: &Updates, now: u64) -> String {
    let limit = u.settings.limits.updates_per_day as usize;
    let today = u.past.iter().map(|(_, r)| r);
    let today = today.filter(|r| !r.asked && r.started + DAY > now).count();
    if u.settings.when == When::Manual {
        "This wiki updates only when you ask.".to_owned()
    } else if today >= limit {
        format!(
            "{} ran by themselves in the last 24 hours, which is the limit.",
            counted(today, "update")
        )
    } else {
        "Update the wiki when you're ready.".to_owned()
    }
}

/// The merged pull requests an update would cover.
fn waiting_list(s: &State, merged: &Merged, k: &Kit) -> El {
    let prs = merged.prs.iter().map(|pr| (pr.number, pr.title.as_str()));
    runs::pr_rows(
        s,
        "autowiki/updates/waiting",
        prs.collect(),
        merged.direct.len(),
        k,
    )
    .px(16.0)
    .py(10.0)
}

// ---------------------------------------------------------------------------
// Rebuild

pub fn rebuild_dialog(
    s: &State,
    close: impl Fn(&mut State) + Clone + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let pages = s.autowiki.pages.iter().filter(|p| p.archived.is_none());
    let (all, yours) = pages.fold((0, 0), |(all, yours), p| {
        let you = p.owner() == slice_core::wiki::Owner::You;
        (all + 1, yours + usize::from(you))
    });
    let who = setup::runner(s).map_or_else(|_| String::new(), |(r, _)| format!(" on {}", tool(&r)));
    let mut says = format!(
        "This writes {} again and takes about {} AI jobs{who}. Every page keeps its history.",
        counted(all, "page"),
        2 * all
    );
    if yours > 0 {
        says.push_str(&format!(
            " {} you or your team edited {} a proposal instead.",
            counted(yours, "page"),
            if yours == 1 { "gets" } else { "get" }
        ));
    }
    ui::confirm_dialog(
        "autowiki/rebuild",
        "Rebuild the wiki?",
        "Rebuild",
        ui::ConfirmTone::Primary,
    )
    .description(says)
    .on_confirm(|s: &mut State, tx: &mut Tx| {
        s.autowiki_ui.confirm = None;
        update::rebuild(s, tx);
    })
    .build(close, k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_left_reads_short() {
        let at = |left| until(1_000_000 + left, 1_000_000);
        assert_eq!(
            [
                0,
                1,
                60,
                61,
                8 * 60,
                59 * 60 + 1,
                5 * 3600,
                47 * 3600,
                3 * DAY
            ]
            .map(at),
            [
                "a moment", "1 min", "1 min", "2 min", "8 min", "1 hour", "5 hours", "47 hours",
                "3 days"
            ]
        );
        assert_eq!(until(5, 1_000), "a moment", "it is due already");
    }
}
