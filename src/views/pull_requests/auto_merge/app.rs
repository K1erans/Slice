//! The merge App in the live queue (AM-33 to AM-35): its status line, Pause this repository and Pause everything,
//! the banner while either is paused, and its decision log in the History panel.
//!
//! It only draws [`crate::merge_app::MergeApps`] and calls its methods; SSH stays there.

use super::{Ui, ui_mut};
use crate::merge_app::{Reading, SetUp, viewer};
use crate::state::{SettingsTab, State};
use crate::theme::{colors, ty};
use crate::views::review::dialogs::posted::ago;
use crate::{icons, ui};
use rune::{El, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Callout, IconButton, IconButtonVariant, Kit};
use slice_core::merge_app::{EVERY_REPO, Entry, Event, Pauser, Status};
use std::time::{SystemTime, UNIX_EPOCH};

/// The History panel shows at most this many entries, newest first.
pub(crate) const SHOWN: usize = 200;

/// The connected repository (`owner/name`) and the App that serves its owner, if this Slice set one up.
fn served(s: &State) -> Option<(&str, &SetUp)> {
    let repo = s.github.live.as_ref()?.repo.name.as_str();
    let owner = repo.split('/').next()?;
    Some((repo, s.merge_apps.for_owner(owner)?))
}

/// The App's status, when a read has answered.
fn status<'a>(s: &'a State, app: &SetUp) -> Option<(&'a Status, i64)> {
    match s.merge_apps.status.get(&app.app)? {
        Reading::Read { value, at, .. } => Some((value, value.now + at.elapsed().as_secs() as i64)),
        _ => None,
    }
}

/// The server's clock now: from the last status read, else this machine's.
fn now(s: &State, app: &SetUp) -> i64 {
    status(s, app).map_or_else(
        || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64)
        },
        |(_, now)| now,
    )
}

/// After each inbox refresh: reads the App's status again, and its log while the History panel is open.
pub(crate) fn refreshed(s: &mut State) {
    let Some((repo, app)) = served(s) else {
        return;
    };
    let (repo, app) = (repo.to_owned(), app.app.clone());
    s.merge_apps.refresh(&app);
    if s.prs_ui.auto_merge.live.log {
        s.merge_apps.read_log(&app, &repo);
    }
}

/// Opens or closes the History panel; opening reads the log.
fn toggle_log(s: &mut State) {
    let open = !ui_mut(s).log;
    ui_mut(s).log = open;
    if !open {
        return;
    }
    if let Some((repo, app)) = served(s) {
        let (repo, app) = (repo.to_owned(), app.app.clone());
        s.merge_apps.read_log(&app, &repo);
    }
}

/// Pauses or resumes `repo` (`None`: everything) as the viewer.
fn send(s: &mut State, pause: bool, repo: Option<String>) {
    let Some((_, app)) = served(s) else {
        return;
    };
    let app = app.app.clone();
    let Some(by) = viewer(s) else {
        return;
    };
    if pause {
        s.merge_apps.pause(&app, repo.as_deref(), by.as_str());
    } else {
        s.merge_apps.resume(&app, repo.as_deref(), by.as_str());
    }
}

fn plain(words: String, color: rune::Color) -> El {
    text(words)
        .font(ty::LABEL)
        .color(color)
        .wrap()
        .shrink()
        .min_w(0.0)
}

/// Why Pause and Resume can't be pressed now, if they can't.
#[derive(Clone, Copy)]
enum Busy {
    Free,
    Sending,
    /// No GitHub login to record the pause as.
    Anonymous,
}

impl Busy {
    fn of(sending: bool, anonymous: bool) -> Busy {
        if sending {
            Busy::Sending
        } else if anonymous {
            Busy::Anonymous
        } else {
            Busy::Free
        }
    }

    /// `b`, disabled with the reason, or pressable.
    fn apply(self, b: Button, press: impl Fn(&mut State) + 'static) -> Button {
        match self {
            Busy::Free => b.on_press(move |s: &mut State| press(s)),
            Busy::Sending => b.disabled(true).help("A pause or resume is on its way."),
            Busy::Anonymous => b
                .disabled(true)
                .help("Connect GitHub first: the merge App records who paused or resumed it."),
        }
    }
}

fn button(label: &str, key: &str, busy: Busy, k: &Kit, press: impl Fn(&mut State) + 'static) -> El {
    busy.apply(Button::new(label).variant(ButtonVariant::Ghost), press)
        .build(k)
        .key(key.to_owned())
}

/// The line under the queue's description: the App's status sentence with History and the pause buttons, or a
/// quiet Set up merge App link when no App serves this owner.
pub(super) fn line(s: &State, ui: &Ui, k: &Kit) -> El {
    let m = colors();
    let mut line = row()
        .key("queue/app")
        .w_full()
        .gap(8.0)
        .center_y()
        .min_h(32.0);
    let Some((repo, app)) = served(s) else {
        let owner = s
            .github
            .live
            .as_ref()
            .and_then(|l| l.repo.name.split('/').next())
            .unwrap_or_default();
        let setup = Button::new("Set up merge App")
            .variant(ButtonVariant::Ghost)
            .icon(&icons::SETTINGS)
            .help("Create and deploy a merge App in Settings → Merge App")
            .on_press(|s: &mut State| crate::views::settings::open(s, SettingsTab::MergeApp))
            .build(k)
            .key("queue/app/setup");
        return line
            .child(ui::icon(&icons::GIT_MERGE, m.fg_muted))
            .child(plain(
                format!("No merge App runs for {owner}, so automatic rules don't merge yet."),
                m.fg_muted,
            ))
            .child(setup);
    };
    let host = app.host.as_str();
    let (icon, color, words) = match s.merge_apps.status.get(&app.app) {
        None | Some(Reading::Loading) => (
            &icons::GIT_MERGE,
            m.fg_muted,
            format!("Merge App on {host}: reading its status"),
        ),
        Some(Reading::Failed(why)) => (&icons::CIRCLE_ALERT, m.danger, why.trim().to_owned()),
        Some(Reading::Read { value, .. }) => {
            if value.healthy() {
                (&icons::CIRCLE_CHECK, m.success, value.sentence(host))
            } else {
                (&icons::CIRCLE_ALERT, m.warning, value.sentence(host))
            }
        }
    };
    line = line
        .child(ui::icon(icon, color))
        .child(plain(words, m.fg_muted).key("queue/app/status"))
        .child(spacer());
    let sending = s.merge_apps.sending.as_ref();
    if let Some(go) = sending {
        let what = match (go.pause, go.repo.is_some()) {
            (true, true) => "Pausing this repository",
            (true, false) => "Pausing everything",
            (false, true) => "Resuming this repository",
            (false, false) => "Resuming everything",
        };
        line = line.child(
            text(what)
                .font(ty::META)
                .color(m.fg_muted)
                .key("queue/app/sending"),
        );
    }
    let busy = sending.is_some();
    let anonymous = viewer(s).is_none();
    if let Some((status, _)) = status(s, app)
        && status.pause.all.is_none()
    {
        if status.pause.for_repo(repo).is_none() {
            let r = repo.to_owned();
            line = line.child(button(
                "Pause this repository",
                "queue/app/pause",
                Busy::of(busy, anonymous),
                k,
                move |s| send(s, true, Some(r.clone())),
            ));
        }
        line = line.child(button(
            "Pause everything",
            "queue/app/pause-all",
            Busy::of(busy, anonymous),
            k,
            |s| send(s, true, None),
        ));
    }
    let history = Button::new("History")
        .icon(&icons::HISTORY)
        .variant(if ui.log {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::Ghost
        })
        .help(if ui.log {
            "Hide the merge App's history"
        } else {
            "What the merge App decided and did in this repository"
        })
        .on_press(toggle_log)
        .build(k)
        .key("queue/app/history");
    let mut out = col().w_full().gap(2.0).child(line.child(history));
    if let Some(why) = &s.merge_apps.send_error {
        out = out.child(
            row()
                .key("queue/app/send-error")
                .w_full()
                .gap(8.0)
                .child(ui::icon(&icons::CIRCLE_ALERT, m.danger).mt(2.0))
                .child(plain(why.trim().to_owned(), m.danger)),
        );
    }
    out
}

/// "kk paused it 5 min ago".
fn who(p: &Pauser, now: i64) -> String {
    format!("{} paused it {}.", p.by.trim(), ago((now - p.at) as f64))
}

/// The banner while the repository or everything is paused, with Resume.
pub(super) fn banner(s: &State, k: &Kit) -> Option<El> {
    let (repo, app) = served(s)?;
    let (status, now) = status(s, app)?;
    let busy = Busy::of(s.merge_apps.sending.is_some(), viewer(s).is_none());
    let (title, pauser, key, label, target) = if let Some(p) = &status.pause.all {
        (
            "Auto-merge is paused for every repository".to_owned(),
            p,
            "queue/app/resume-all",
            "Resume everything",
            None,
        )
    } else {
        let p = status.pause.for_repo(repo)?;
        (
            format!("Auto-merge is paused for {repo}"),
            p,
            "queue/app/resume",
            "Resume",
            Some(repo.to_owned()),
        )
    };
    let resume = busy.apply(Button::new(label).icon(&icons::ROTATE_CCW), move |s| {
        send(s, false, target.clone())
    });
    Some(
        Callout::warning()
            .title(title)
            .description(format!(
                "{} The merge App doesn't merge or update branches until someone resumes it.",
                who(pauser, now)
            ))
            .action(resume.build(k).key(key))
            .build(k)
            .key("queue/app/paused"),
    )
}

/// What a log entry says, with its icon and colour.
fn describe(e: &Entry) -> (&'static rune::Icon, rune::Color, String) {
    let m = colors();
    let pr =
        e.pr.map_or_else(|| "A pull request".to_owned(), |n| format!("#{n}"));
    let first = |v: &[String]| {
        v.iter()
            .map(|r| r.trim())
            .find(|r| !r.is_empty())
            .map(str::to_owned)
    };
    let with = |head: String, why: &str| {
        let why = why.trim();
        if why.is_empty() {
            format!("{head}.")
        } else {
            format!("{head}: {why}")
        }
    };
    let whom = if e.repo == EVERY_REPO {
        "everything"
    } else {
        "this repository"
    };
    match &e.event {
        Event::Verdict {
            verdict, reasons, ..
        } => match verdict.as_str() {
            "ready" => (&icons::CIRCLE_CHECK, m.success, format!("{pr} is Ready.")),
            "waiting" => (
                &icons::HISTORY,
                m.warning,
                with(
                    format!("{pr} is Waiting"),
                    &first(reasons).unwrap_or_default(),
                ),
            ),
            "blocked" => (
                &icons::CIRCLE_X,
                m.danger,
                with(
                    format!("{pr} is Blocked"),
                    &first(reasons).unwrap_or_default(),
                ),
            ),
            "none" => (
                &icons::CIRCLE_DOT,
                m.fg_muted,
                format!("No merge rule applies to {pr}."),
            ),
            other => (
                &icons::CIRCLE_ALERT,
                m.danger,
                with(
                    format!("{pr} couldn't be judged ({})", other.trim()),
                    &first(reasons).unwrap_or_default(),
                ),
            ),
        },
        Event::Merge {
            method,
            outcome,
            message,
        } => match outcome.as_str() {
            "merged" => (
                &icons::GIT_MERGE,
                m.success,
                format!("Merged {pr} ({}).", method.trim()),
            ),
            "head_moved" => (
                &icons::CIRCLE_ALERT,
                m.warning,
                format!("Didn't merge {pr}: new commits arrived. It's judged again."),
            ),
            "cancelled" => (
                &icons::CIRCLE_DOT,
                m.fg_muted,
                format!("Didn't merge {pr}: auto-merge is paused."),
            ),
            "refused" => (
                &icons::CIRCLE_X,
                m.danger,
                with(format!("GitHub refused to merge {pr}"), message),
            ),
            _ => (
                &icons::CIRCLE_X,
                m.danger,
                with(format!("Merging {pr} failed"), message),
            ),
        },
        Event::UpdateBranch { outcome, message } => match outcome.as_str() {
            "requested" => (
                &icons::REFRESH_CW,
                m.fg_muted,
                format!("Asked GitHub to update {pr}'s branch."),
            ),
            "cancelled" => (
                &icons::CIRCLE_DOT,
                m.fg_muted,
                format!("Didn't update {pr}'s branch: auto-merge is paused."),
            ),
            _ => (
                &icons::CIRCLE_ALERT,
                m.warning,
                with(format!("Couldn't update {pr}'s branch"), message),
            ),
        },
        Event::Pause { by } => (
            &icons::USER,
            m.fg_muted,
            format!("{} paused {whom}.", by.trim()),
        ),
        Event::Resume { by } => (
            &icons::USER,
            m.fg_muted,
            format!("{} resumed {whom}.", by.trim()),
        ),
        Event::Error { message } => (
            &icons::CIRCLE_ALERT,
            m.danger,
            with("Error".into(), message),
        ),
    }
}

fn entry(i: usize, e: &Entry, now: i64) -> El {
    let m = colors();
    let (icon, color, words) = describe(e);
    let mut meta = vec![ago((now - e.at) as f64)];
    if let Event::Verdict {
        rule: Some(rule), ..
    } = &e.event
        && !rule.trim().is_empty()
    {
        meta.push(rule.trim().to_owned());
    }
    if let Some(head) = &e.head {
        meta.push(head.trim().chars().take(7).collect());
    }
    row()
        .key(format!("queue/log/{i}"))
        .w_full()
        .gap(8.0)
        .px(16.0)
        .py(8.0)
        .border_sides([1., 0., 0., 0.], m.border)
        .child(ui::icon(icon, color).mt(2.0))
        .child(
            col()
                .min_w(0.0)
                .w(0.0)
                .grow(1.0)
                .gap(2.0)
                .child(plain(words, m.fg))
                .child(
                    text(meta.join("  ·  "))
                        .font(ty::META)
                        .color(m.fg_muted)
                        .wrap(),
                ),
        )
}

fn note(key: &str, words: String, color: rune::Color) -> El {
    row()
        .key(key.to_owned())
        .w_full()
        .px(16.0)
        .py(12.0)
        .child(plain(words, color))
}

/// The History panel beside the queue: the App's decision log for this repository, newest first.
pub(super) fn panel(s: &State, k: &Kit) -> Option<El> {
    if !s.prs_ui.auto_merge.live.log {
        return None;
    }
    let (repo, app) = served(s)?;
    let m = colors();
    let close = IconButton::new(&icons::X)
        .variant(IconButtonVariant::GhostMuted)
        .label("Close the history")
        .on_press(toggle_log)
        .build(k)
        .key("queue/log/close");
    let head = row()
        .w_full()
        .h(52.0)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .child(text("History").font(ty::LABEL_SEMIBOLD).color(m.fg))
        .child(spacer())
        .child(close);
    let mut list = col()
        .key("queue/log")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default());
    let key = (app.app.clone(), repo.to_owned());
    list = match s.merge_apps.logs.get(&key) {
        None | Some(Reading::Loading) => list.child(note(
            "queue/log/loading",
            format!("Reading the history from {}", app.host.as_str()),
            m.fg_muted,
        )),
        Some(Reading::Failed(why)) => {
            list.child(note("queue/log/failed", why.trim().to_owned(), m.danger))
        }
        Some(Reading::Read { value, .. }) if value.is_empty() => list.child(note(
            "queue/log/empty",
            "Nothing yet. Verdict changes, merges, branch updates and pauses show here.".into(),
            m.fg_muted,
        )),
        Some(Reading::Read { value, .. }) => {
            let now = now(s, app);
            let mut list = list;
            for (i, e) in value.iter().rev().take(SHOWN).enumerate() {
                list = list.child(entry(i, e, now));
            }
            list
        }
    };
    Some(
        col()
            .key("queue/history")
            .w(340.0)
            .h_full()
            .min_h(0.0)
            .fill(m.pane)
            .border_sides([0., 0., 0., 1.], m.border)
            .child(head)
            .child(list),
    )
}
