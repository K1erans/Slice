//! Settings → Merge App (AM-31 to AM-34): the Apps this Slice set up with their status and Pause everything, and Set
//! up merge App (owner, server, Create on GitHub, deploy, Install on repositories). Lane U1.
//!
//! The page only draws [`crate::merge_app::MergeApps`] and calls its methods; every SSH and GitHub call runs there.

use std::time::Duration;

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Field, Kit, TextInput};
use slice_core::merge_app::{AppName, Login, Service, Status, install_url};

use super::{group, page_title};
use crate::accounts::Provider;
use crate::local::Location;
use crate::merge_app::{
    Reading, SetUp, Setup, Step, VERSION, carried, outdated, version_line, viewer,
};
use crate::remote::Host;
use crate::state::*;
use crate::theme::{colors, ty};
use crate::ui;

/// The Set up form's fields, kept while Settings is open.
#[derive(Default)]
pub struct MergeAppUi {
    /// The GitHub account the App is for.
    pub owner: TextEdit,
    /// The server, as `ssh` names it.
    pub host: TextEdit,
    /// The App whose Stop and remove asks for confirmation.
    pub confirm_remove: Option<AppName>,
}

/// A status read younger than this isn't read again when the page opens.
const FRESH: Duration = Duration::from_secs(30);
/// At most this many of the user's servers are offered as choices; any other is typed.
const HOST_CHOICES: usize = 6;
/// Why Set up again and Create on GitHub are off while an upgrade runs.
const UPGRADING: &str = "Wait for the upgrade to finish: both install the merge App on a server.";

// ---------------------------------------------------------------------------
// Reads of the rest of the app

/// The connected repository's owner, else the signed-in GitHub account.
fn suggested_owner(s: &State) -> Option<String> {
    s.github
        .live
        .as_ref()
        .and_then(|live| {
            live.repo
                .name
                .split_once('/')
                .map(|(owner, _)| owner.to_owned())
        })
        .or_else(|| s.accounts.connected(Provider::GitHub).map(str::to_owned))
}

/// The hosts of the user's remote repositories, the open one first, each once.
fn known_hosts(s: &State) -> Vec<Host> {
    let mut hosts: Vec<Host> = Vec::new();
    let open = s.local.location().into_iter();
    let mut remembered: Vec<&Location> = s.local.paths.values().collect();
    remembered.sort_by_key(|l| match l {
        Location::Remote { host, .. } => host.as_str().to_owned(),
        Location::Local(_) => String::new(),
    });
    for location in open.chain(remembered) {
        if let Location::Remote { host, .. } = location
            && !hosts.contains(host)
        {
            hosts.push(host.clone());
        }
    }
    hosts
}

/// The form's owner, or why it can't be used. Empty: `Ok(None)`.
fn owner_input(ui: &MergeAppUi) -> Result<Option<String>, String> {
    let owner = ui.owner.text.trim();
    if owner.is_empty() {
        return Ok(None);
    }
    Login::parse(owner)
        .map(|l| Some(l.as_str().to_owned()))
        .map_err(|_| "A GitHub account name has only letters, digits, - and _, at most 39.".to_owned())
}

/// The form's server, or why it can't be used. Empty: `Ok(None)`.
fn host_input(ui: &MergeAppUi) -> Result<Option<Host>, String> {
    let host = ui.host.text.trim();
    if host.is_empty() {
        return Ok(None);
    }
    Host::parse(host).map(Some)
}

// ---------------------------------------------------------------------------
// Actions

/// The page opened: fill the form's empty fields and read the status of each App not read lately.
fn opened(s: &mut State) {
    prefill(s);
    let stale: Vec<AppName> = s
        .merge_apps
        .list
        .iter()
        .map(|a| a.app.clone())
        .filter(|app| match s.merge_apps.status.get(app) {
            None | Some(Reading::Failed(_)) => true,
            Some(Reading::Loading) => false,
            Some(Reading::Read { at, again, .. }) => !again && at.elapsed() > FRESH,
        })
        .collect();
    for app in &stale {
        s.merge_apps.refresh(app);
    }
}

/// Fills an empty owner with the connected repository's owner, and an empty server with the open repository's host
/// (else the first known one).
fn prefill(s: &mut State) {
    let owner = suggested_owner(s);
    let host = known_hosts(s).into_iter().next();
    let ui = &mut s.settings_ui.merge_app;
    if ui.owner.text.trim().is_empty()
        && let Some(owner) = owner
    {
        ui.owner = TextEdit::new(&owner);
    }
    if ui.host.text.trim().is_empty()
        && let Some(host) = host
    {
        ui.host = TextEdit::new(host.as_str());
    }
}

/// Create on GitHub: starts the setup when both fields hold something usable and no setup or upgrade runs.
fn create(s: &mut State) {
    let ui = &s.settings_ui.merge_app;
    if let (Ok(Some(owner)), Ok(Some(host))) = (owner_input(ui), host_input(ui))
        && !s.merge_apps.busy()
    {
        s.merge_apps.start_setup(owner, host);
    }
}

fn pick_host(s: &mut State, host: &Host) {
    s.settings_ui.merge_app.host = TextEdit::new(host.as_str());
}

fn open_link(s: &mut State, url: &str, tx: &mut Tx) {
    if tx.open_url(url).is_err() {
        s.toast(
            "Slice couldn’t open the link. Copy it into your browser.",
            true,
            tx,
        );
    }
}

/// Stop and remove, confirmed: pauses `app` as the viewer (else its owner), stops it on its server and forgets it.
fn remove(s: &mut State, app: &AppName) {
    s.settings_ui.merge_app.confirm_remove = None;
    let by = viewer(s).or_else(|| {
        let owner = s.merge_apps.list.iter().find(|a| &a.app == app)?;
        Login::parse(&owner.owner).ok()
    });
    if let Some(by) = by {
        s.merge_apps.remove(app, &by);
    }
}

/// Pause everything (`pause`, keeping branches updated when the switch says so) or resume it on `app`'s server, as
/// the viewer.
fn send(s: &mut State, app: &AppName, pause: bool) {
    let Some(by) = viewer(s) else {
        return;
    };
    if s.merge_apps.sending.is_some() {
        return;
    }
    if pause {
        let keep = s.merge_apps.keeps_updating_branches(app);
        s.merge_apps.pause(app, None, by.as_str(), keep);
    } else {
        s.merge_apps.resume(app, None, by.as_str());
    }
}

// ---------------------------------------------------------------------------
// View

/// "Everything is paused by kk · 5 min ago", on the server's clock, then "· still updating branches" when the pause
/// keeps them updated.
fn paused_line(status: &Status) -> Option<String> {
    let p = status.pause.all.as_ref()?;
    let ago = crate::views::review::dialogs::posted::ago((status.now - p.at) as f64);
    let updating = if p.keep_updating_branches {
        " · still updating branches"
    } else {
        ""
    };
    Some(format!(
        "Everything is paused by {} · {ago}{updating}",
        p.by
    ))
}

/// The App's status sentence and its colour: the read's sentence, "Reading…" while the first read runs, or the
/// read's error.
fn status_text(s: &State, a: &SetUp) -> (String, rune::Color) {
    let m = colors();
    match s.merge_apps.status.get(&a.app) {
        None | Some(Reading::Loading) => (
            format!("Reading its status on {}…", a.host.as_str()),
            m.fg_muted,
        ),
        Some(Reading::Read { value, .. }) => {
            let color = if value.healthy() {
                m.fg_muted
            } else {
                m.warning
            };
            (value.sentence(a.host.as_str()), color)
        }
        Some(Reading::Failed(e)) => (e.clone(), m.danger),
    }
}

/// `b` with [`UPGRADING`] as its tooltip while an upgrade runs.
fn upgrade_help(s: &State, b: Button) -> Button {
    if s.merge_apps.upgrading.is_some() {
        b.help(UPGRADING)
    } else {
        b
    }
}

fn small(label: impl Into<String>, variant: ButtonVariant) -> Button {
    Button::new(label.into())
        .variant(variant)
        .control_size(ControlSize::Small)
}

/// Upgrade to this Slice's version, when the App runs another: "Upgrading…" while it runs. Otherwise Finish install
/// when its service isn't running (an install closed before it finished, or a service that stopped):
/// "Finishing…" while it runs. Both upgrade in place, which writes a missing service and starts it. Off while any
/// upgrade or setup runs.
fn upgrade_button(s: &State, a: &SetUp, status: Option<&Status>, k: &Kit, key: &str) -> Option<El> {
    let status = status?;
    let this = s.merge_apps.upgrading.as_ref() == Some(&a.app);
    let (label, name) = match (outdated(status), this) {
        (true, true) => ("Upgrading…".to_owned(), "upgrade"),
        (true, false) => (format!("Upgrade to {}", carried()), "upgrade"),
        (false, _) if status.service == Service::Running => return None,
        (false, true) => ("Finishing…".to_owned(), "finish"),
        (false, false) => ("Finish install".to_owned(), "finish"),
    };
    let app = a.app.clone();
    Some(
        small(label, ButtonVariant::Neutral)
            .disabled(s.merge_apps.busy())
            .on_press(move |s: &mut State| match name {
                "finish" => s.merge_apps.finish_install(&app),
                _ => s.merge_apps.upgrade(&app),
            })
            .build(k)
            .key(format!("{key}/{name}")),
    )
}

/// Where GitHub keeps the App's Delete button, for the sentences that ask the user to delete it there.
fn delete_on_github(app: &AppName) -> String {
    format!("Delete it on GitHub too: Developer settings → GitHub Apps → {app} → Advanced.")
}

/// The name line: the App's name, a badge when one is given, then "owner · on host".
fn name_line(a: &SetUp, badge: Option<El>, m: &crate::theme::Colors) -> El {
    row()
        .gap(6.0)
        .center_y()
        .min_w(0.0)
        .child(
            text(a.app.to_string())
                .font(ty::LABEL_MEDIUM)
                .color(m.fg)
                .truncate(),
        )
        .children(badge)
        .child(ui::meta_dot())
        .child(
            text(format!("{} · on {}", a.owner, a.host.as_str()))
                .font(ty::META)
                .color(m.fg_muted)
                .truncate(),
        )
}

/// A coral or gold line in a row.
fn line(key: String, words: String, color: rune::Color) -> El {
    text(words)
        .key(key)
        .font(ty::LABEL)
        .color(color)
        .wrap()
        .w_full()
}

/// An App a later setup replaced: its status, a gold line saying it still runs and what to do, and Stop and remove
/// from server ("Removing…" while it runs).
fn replaced_row(s: &State, a: &SetUp, by: &AppName, k: &Kit) -> El {
    let m = colors();
    let key = format!("settings/merge-app/app/{}", a.app);
    let (sentence, color) = status_text(s, a);
    let badge = Badge::new("Replaced")
        .variant(BadgeVariant::Warning)
        .build(k)
        .key(format!("{key}/replaced"));
    let remove = remove_button(s, a, k, &key);
    let mut info = col()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(name_line(a, Some(badge), &m))
        .child(line(format!("{key}/status"), sentence, color))
        .child(line(
            format!("{key}/replaced-line"),
            format!(
                "Replaced by {by}, but it still runs on {} and can merge. Stop it there, then delete it on GitHub.",
                a.host.as_str()
            ),
            m.warning,
        ));
    if let Some(e) = remove_error(s, a) {
        info = info.child(line(format!("{key}/remove-error"), e.clone(), m.danger));
    }
    col()
        .key(key.clone())
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(10.0)
        .child(info)
        .child(
            row()
                .key(format!("{key}/actions"))
                .flex_wrap()
                .gap(4.0)
                .center_y()
                .child(remove),
        )
}

/// Stop and remove from server…, which asks first ("Removing…" while it runs).
fn remove_button(s: &State, a: &SetUp, k: &Kit, key: &str) -> El {
    let this = s.merge_apps.removing.as_ref() == Some(&a.app);
    let label = if this {
        "Removing…"
    } else {
        "Stop and remove from server…"
    };
    let app = a.app.clone();
    small(label, ButtonVariant::Danger)
        .disabled(s.merge_apps.busy())
        .on_press(move |s: &mut State| s.settings_ui.merge_app.confirm_remove = Some(app.clone()))
        .build(k)
        .key(format!("{key}/remove"))
}

/// The last Stop and remove's error, when it was `a`'s.
fn remove_error<'a>(s: &'a State, a: &SetUp) -> Option<&'a String> {
    s.merge_apps
        .remove_error
        .as_ref()
        .filter(|(x, _)| *x == a.app)
        .map(|(_, e)| e)
}

/// One App: its name, owner and server, its version next to Slice's, status sentence, who paused, and its buttons.
fn app_row(s: &State, a: &SetUp, k: &Kit) -> El {
    if let Some(by) = &a.replaced_by {
        return replaced_row(s, a, by, k);
    }
    let m = colors();
    let key = format!("settings/merge-app/app/{}", a.app);
    let (sentence, color) = status_text(s, a);
    let status = match s.merge_apps.status.get(&a.app) {
        Some(Reading::Read { value, .. }) => Some(value),
        _ => None,
    };
    let paused = status.is_some_and(|st| st.pause.all.is_some());
    let sending = s.merge_apps.sending.as_ref().filter(|x| x.app == a.app);
    let viewer = viewer(s);
    let pause_label = match sending {
        Some(x) if x.pause => "Pausing…",
        Some(_) => "Resuming…",
        None if paused => "Resume everything",
        None => "Pause everything",
    };
    let app = a.app.clone();
    let pause = small(pause_label, ButtonVariant::Neutral)
        .disabled(status.is_none() || viewer.is_none() || s.merge_apps.sending.is_some())
        .on_press(move |s: &mut State| send(s, &app, !paused))
        .build(k)
        .key(format!("{key}/pause"));
    // Beside Pause everything while nothing is paused: whether that pause still lets the App update branches.
    let keep = (status.is_some() && !paused).then(|| {
        crate::views::pull_requests::auto_merge::live::app::keep_switch(
            s,
            &a.app,
            k,
            format!("{key}/keep-updating"),
            ty::COUNT,
        )
    });
    let url = install_url(&a.app);
    let install = small("Install on repositories", ButtonVariant::Ghost)
        .on_press(move |s: &mut State, tx: &mut Tx| open_link(s, &url, tx))
        .build(k)
        .key(format!("{key}/install"));
    let (owner, host) = (a.owner.clone(), a.host.clone());
    // Off while a setup or an upgrade runs: each installs slice-merge on a server.
    let again = upgrade_help(s, small("Set up again", ButtonVariant::Ghost))
        .disabled(s.merge_apps.busy())
        .on_press(move |s: &mut State| s.merge_apps.start_setup(owner.clone(), host.clone()))
        .build(k)
        .key(format!("{key}/again"));

    let mut info = col()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(name_line(a, None, &m).children(status.map(|st| {
            let color = if outdated(st) { m.warning } else { m.fg_muted };
            row().gap(6.0).center_y().child(ui::meta_dot()).child(
                text(version_line(st))
                    .key(format!("{key}/version"))
                    .font(ty::META)
                    .color(color)
                    .truncate(),
            )
        })))
        .child(
            text(sentence)
                .key(format!("{key}/status"))
                .font(ty::LABEL)
                .color(color)
                .wrap()
                .w_full(),
        );
    if let Some((_, e)) = s
        .merge_apps
        .upgrade_error
        .as_ref()
        .filter(|(x, _)| *x == a.app)
    {
        info = info.child(
            text(e.clone())
                .key(format!("{key}/upgrade-error"))
                .font(ty::LABEL)
                .color(m.danger)
                .wrap()
                .w_full(),
        );
    }
    if let Some(line) = status.and_then(paused_line) {
        info = info.child(
            text(line)
                .key(format!("{key}/paused"))
                .font(ty::LABEL)
                .color(m.warning)
                .wrap()
                .w_full(),
        );
    }
    if let Some(e) = remove_error(s, a) {
        info = info.child(line(format!("{key}/remove-error"), e.clone(), m.danger));
    }
    let upgrade = upgrade_button(s, a, status, k, &key);
    // A status read that failed (the App isn't there, or its install never finished) gets a way out.
    let remove = matches!(s.merge_apps.status.get(&a.app), Some(Reading::Failed(_)))
        .then(|| remove_button(s, a, k, &key));
    // The App's own controls, then its setup links under them, both from the left on every row.
    let controls = row()
        .flex_wrap()
        .gap(4.0)
        .center_y()
        .children(upgrade)
        .child(pause)
        .children(keep.map(|k| k.mx(8.0)))
        .children(remove);
    let links = row()
        .flex_wrap()
        .gap(4.0)
        .center_y()
        .child(install)
        .child(again);
    col()
        .key(key.clone())
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(10.0)
        .child(info)
        .child(
            col()
                .key(format!("{key}/actions"))
                .w_full()
                .gap(8.0)
                .child(controls)
                .child(links),
        )
}

fn list(s: &State, k: &Kit) -> El {
    let m = colors();
    let mut rows: Vec<El> = if s.merge_apps.list.is_empty() {
        vec![
            row()
                .key("settings/merge-app/empty")
                .w_full()
                .px(16.0)
                .py(14.0)
                .child(
                    text("No merge App yet. Set one up below.")
                        .font(ty::LABEL)
                        .color(m.fg_muted),
                ),
        ]
    } else {
        s.merge_apps.list.iter().map(|a| app_row(s, a, k)).collect()
    };
    if viewer(s).is_none() && !s.merge_apps.list.is_empty() {
        rows.push(
            row()
                .key("settings/merge-app/no-login")
                .w_full()
                .px(16.0)
                .py(12.0)
                .child(
                    text(
                        "Connect GitHub to pause or resume from here: the App records who did it.",
                    )
                    .font(ty::META)
                    .color(m.fg_muted)
                    .wrap()
                    .w_full(),
                ),
        );
    }
    if let Some(gone) = &s.merge_apps.removed {
        rows.push(
            row()
                .key("settings/merge-app/removed")
                .w_full()
                .px(16.0)
                .py(12.0)
                .gap(16.0)
                .center_y()
                .child(
                    text(format!(
                        "{} is stopped on {} and its folder there is kept aside. {}",
                        gone.app,
                        gone.host.as_str(),
                        delete_on_github(&gone.app)
                    ))
                    .font(ty::LABEL)
                    .color(m.warning)
                    .wrap()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
                )
                .child(
                    small("Dismiss", ButtonVariant::Ghost)
                        .on_press(|s: &mut State| s.merge_apps.dismiss_removed())
                        .build(k)
                        .key("settings/merge-app/removed/dismiss"),
                ),
        );
    }
    if let Some(e) = &s.merge_apps.store_error {
        rows.push(
            row()
                .key("settings/merge-app/store-error")
                .w_full()
                .px(16.0)
                .py(12.0)
                .child(
                    text(e.clone())
                        .font(ty::LABEL)
                        .color(m.warning)
                        .wrap()
                        .w_full(),
                ),
        );
    }
    if let Some(e) = &s.merge_apps.send_error {
        rows.push(
            row()
                .key("settings/merge-app/send-error")
                .w_full()
                .px(16.0)
                .py(12.0)
                .child(
                    text(e.clone())
                        .font(ty::LABEL)
                        .color(m.danger)
                        .wrap()
                        .w_full(),
                ),
        );
    }
    group("settings/merge-app/list", "Your merge Apps", rows)
}

/// The form: owner, server and Create on GitHub.
fn form(s: &State, k: &Kit) -> Vec<El> {
    let m = colors();
    let ui = &s.settings_ui.merge_app;
    let owner = owner_input(ui);
    let host = host_input(ui);

    let owner_field = Field::new()
        .control(
            TextInput::new(&ui.owner)
                .label("GitHub account")
                .placeholder("your-login or your-org")
                .spellcheck(false)
                .width(None)
                .invalid(owner.is_err())
                .on_edit(|s: &mut State| &mut s.settings_ui.merge_app.owner)
                .build(k)
                .key("settings/merge-app/owner"),
        )
        .error_opt(owner.as_ref().err().cloned())
        .build(k)
        .key("settings/merge-app/owner-field");
    let mut owner_help =
        "The user or organization whose repositories it merges. GitHub only lets an App this private serve its owner."
            .to_owned();
    if let Ok(Some(o)) = &owner
        && let Some(existing) = s.merge_apps.for_owner(o)
    {
        owner_help = format!(
            "{} already has {} on {}. Setting up again creates a new App; the old one stays listed until you stop and remove it.",
            existing.owner,
            existing.app,
            existing.host.as_str()
        );
    }

    let host_field = Field::new()
        .control(
            TextInput::new(&ui.host)
                .label("Server")
                .placeholder("devbox or user@host")
                .text_style(ty::MONO)
                .spellcheck(false)
                .width(None)
                .invalid(host.is_err())
                .on_edit(|s: &mut State| &mut s.settings_ui.merge_app.host)
                .build(k)
                .key("settings/merge-app/host"),
        )
        .error_opt(host.as_ref().err().cloned())
        .build(k)
        .key("settings/merge-app/host-field");
    let typed = host.as_ref().ok().cloned().flatten();
    let choices: Vec<El> = known_hosts(s)
        .into_iter()
        .take(HOST_CHOICES)
        .enumerate()
        .map(|(i, h)| {
            let chosen = typed.as_ref() == Some(&h);
            let label = h.as_str().to_owned();
            small(
                label,
                if chosen {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Ghost
                },
            )
            .on_press(move |s: &mut State| pick_host(s, &h))
            .build(k)
            .key(format!("settings/merge-app/host-choice/{i}"))
        })
        .collect();
    let mut server = col().w_full().gap(8.0).child(host_field);
    if !choices.is_empty() {
        server = server.child(
            row()
                .gap(4.0)
                .center_y()
                .child(
                    text("Your servers")
                        .font(ty::META)
                        .color(m.fg_muted)
                        .mr(4.0),
                )
                .children(choices),
        );
    }

    let ready = matches!((&owner, &host), (Ok(Some(_)), Ok(Some(_)))) && !s.merge_apps.busy();
    let create_button = ui::primary_when_actionable(
        upgrade_help(s, Button::new("Create on GitHub"))
            .disabled(!ready)
            .on_press(create),
        ready,
        k,
    )
    .key("settings/merge-app/create");
    vec![
        super::setting_block(
            "settings/merge-app/owner-row",
            "Owner",
            None,
            Some(&owner_help),
            owner_field,
        ),
        super::setting_block(
            "settings/merge-app/host-row",
            "Server",
            None,
            Some("A computer you reach with ssh that stays on. The App runs there as your user's service."),
            server,
        ),
        row()
            .key("settings/merge-app/create-row")
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(16.0)
            .center_y()
            .child(
                text("GitHub opens in your browser to create the App. The server collects its key from GitHub; the key never reaches this computer.")
                    .font(ty::META)
                    .color(m.fg_muted)
                    .wrap()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(create_button),
    ]
}

/// A step's heading, what it means, and its buttons.
fn step_block(key: &str, title: String, body: El, buttons: Vec<El>) -> El {
    let m = colors();
    col()
        .key(format!("settings/merge-app/step/{key}"))
        .w_full()
        .px(16.0)
        .py(16.0)
        .gap(12.0)
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(
                    text(title)
                        .font(ty::LABEL_MEDIUM)
                        .color(m.fg)
                        .wrap()
                        .w_full(),
                )
                .child(body),
        )
        .children((!buttons.is_empty()).then(|| row().gap(8.0).center_y().children(buttons)))
}

fn body(line: String, color: rune::Color) -> El {
    text(line).font(ty::LABEL).color(color).wrap().w_full()
}

/// The running or finished setup.
fn step(s: &State, setup: &Setup, k: &Kit) -> El {
    let m = colors();
    let host = setup.host.as_str();
    match &setup.step {
        Step::Preparing => step_block(
            "preparing",
            format!("Getting {host} ready"),
            body(
                format!(
                    "Checking {host} and copying the App there, so GitHub only creates it once the server can run it. This takes a few seconds."
                ),
                m.fg_muted,
            ),
            vec![
                small("Cancel", ButtonVariant::Ghost)
                    .on_press(|s: &mut State| s.merge_apps.cancel_setup())
                    .build(k)
                    .key("settings/merge-app/cancel"),
            ],
        ),
        Step::Creating { url } => {
            let url = url.clone();
            step_block(
                "creating",
                format!("Creating the App for {} on GitHub", setup.owner),
                body(
                    "Finish on the GitHub page in your browser. Slice continues when GitHub sends you back.".into(),
                    m.fg_muted,
                ),
                vec![
                    small("Open GitHub again", ButtonVariant::Neutral)
                        .on_press(move |s: &mut State, tx: &mut Tx| open_link(s, &url, tx))
                        .build(k)
                        .key("settings/merge-app/reopen"),
                    small("Cancel", ButtonVariant::Ghost)
                        .on_press(|s: &mut State| s.merge_apps.cancel_setup())
                        .build(k)
                        .key("settings/merge-app/cancel"),
                ],
            )
        }
        Step::Deploying => step_block(
            "deploying",
            format!("Installing the App on {host}"),
            body(
                format!(
                    "Copying the App to {host}, which collects its key from GitHub and starts its service. This takes a few seconds."
                ),
                m.fg_muted,
            ),
            vec![],
        ),
        Step::Done { set_up, status } => {
            let url = install_url(&set_up.app);
            let color = if status.healthy() {
                m.fg_muted
            } else {
                m.warning
            };
            let install = ui::primary_when_actionable(
                Button::new("Install on repositories")
                    .on_press(move |s: &mut State, tx: &mut Tx| open_link(s, &url, tx)),
                true,
                k,
            )
            .key("settings/merge-app/done/install");
            step_block(
                "done",
                format!("{} is set up", set_up.app),
                col()
                    .w_full()
                    .gap(2.0)
                    .child(body(status.sentence(host), color).key("settings/merge-app/done/status"))
                    .child(body(
                        "Next, choose the repositories it may merge in.".into(),
                        m.fg_muted,
                    )),
                vec![
                    install,
                    Button::new("Close")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut State| s.merge_apps.cancel_setup())
                        .build(k)
                        .key("settings/merge-app/close"),
                ],
            )
        }
        Step::Unfinished {
            set_up,
            error,
            key_saved: false,
        } => {
            let app = set_up.app.clone();
            let forgetting = s.merge_apps.removing.as_ref() == Some(&app);
            let error = match &s.merge_apps.remove_error {
                Some((x, e)) if *x == app => e.clone(),
                _ => error.clone(),
            };
            let forget = ui::primary_when_actionable(
                Button::new(if forgetting {
                    "Forgetting…"
                } else {
                    "Forget it"
                })
                .disabled(s.merge_apps.busy())
                .on_press(move |s: &mut State| remove(s, &app)),
                !s.merge_apps.busy(),
                k,
            )
            .key("settings/merge-app/forget");
            step_block(
                "unfinished",
                format!("{} can't run", set_up.app),
                col()
                    .w_full()
                    .gap(2.0)
                    .child(body(error, m.danger).key("settings/merge-app/unfinished/error"))
                    .child(
                        body(
                            format!(
                                "GitHub created it, but its key never reached {host}, so it can't be finished. Forget it here, then set up again. {}",
                                delete_on_github(&set_up.app)
                            ),
                            m.fg_muted,
                        )
                        .key("settings/merge-app/unfinished/lost"),
                    ),
                vec![
                    forget,
                    Button::new("Close")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut State| s.merge_apps.cancel_setup())
                        .build(k)
                        .key("settings/merge-app/close"),
                ],
            )
        }
        Step::Unfinished { set_up, error, .. } => {
            let app = set_up.app.clone();
            let finishing = s.merge_apps.upgrading.as_ref() == Some(&app);
            let error = match &s.merge_apps.upgrade_error {
                Some((x, e)) if *x == app => e.clone(),
                _ => error.clone(),
            };
            let finish = ui::primary_when_actionable(
                Button::new(if finishing {
                    "Finishing…"
                } else {
                    "Finish install"
                })
                .disabled(s.merge_apps.busy())
                .on_press(move |s: &mut State| s.merge_apps.finish_install(&app)),
                !s.merge_apps.busy(),
                k,
            )
            .key("settings/merge-app/finish");
            step_block(
                "unfinished",
                format!("{} isn't running yet", set_up.app),
                col()
                    .w_full()
                    .gap(2.0)
                    .child(body(error, m.danger).key("settings/merge-app/unfinished/error"))
                    .child(body(
                        format!(
                            "GitHub created it and {host} has its key, so Slice keeps it in the list. Fix what the error says, then finish the install."
                        ),
                        m.fg_muted,
                    )),
                vec![
                    finish,
                    Button::new("Close")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut State| s.merge_apps.cancel_setup())
                        .build(k)
                        .key("settings/merge-app/close"),
                ],
            )
        }
        Step::Failed(e) => {
            let (owner, host) = (setup.owner.clone(), setup.host.clone());
            let mut text = col()
                .w_full()
                .gap(2.0)
                .child(body(e.clone(), m.danger).key("settings/merge-app/failed/error"));
            if s.merge_apps.keeps_code(&setup.owner) {
                text = text.child(
                    body(
                        "GitHub already created the App. Try again installs that one, without opening GitHub, for up to an hour.".into(),
                        m.fg_muted,
                    )
                    .key("settings/merge-app/failed/kept"),
                );
            }
            step_block(
                "failed",
                "Setup stopped".into(),
                text,
                vec![
                    small("Try again", ButtonVariant::Neutral)
                        .on_press(move |s: &mut State| {
                            s.merge_apps.start_setup(owner.clone(), host.clone())
                        })
                        .build(k)
                        .key("settings/merge-app/retry"),
                    small("Close", ButtonVariant::Ghost)
                        .on_press(|s: &mut State| s.merge_apps.cancel_setup())
                        .build(k)
                        .key("settings/merge-app/close"),
                ],
            )
        }
    }
}

/// Stop and remove's confirmation.
fn confirm_remove(s: &State, app: &AppName, k: &Kit, layer: &mut Vec<El>) {
    let Some(a) = s.merge_apps.list.iter().find(|a| &a.app == app) else {
        return;
    };
    let target = app.clone();
    ui::confirm_dialog(
        "settings/merge-app/confirm-remove",
        format!("Stop and remove {app}?"),
        "Stop and remove",
        ui::ConfirmTone::Danger,
    )
    .description(format!(
        "Slice pauses it, stops its service on {} and moves its folder there aside, key included. Then it no longer merges anything. {}",
        a.host.as_str(),
        delete_on_github(app)
    ))
    .enabled(!s.merge_apps.busy())
    .on_confirm(move |s: &mut State| remove(s, &target))
    .build(
        |s: &mut State| s.settings_ui.merge_app.confirm_remove = None,
        k,
        layer,
    );
}

pub(crate) fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    if let Some(app) = &s.settings_ui.merge_app.confirm_remove {
        confirm_remove(s, app, k, layer);
    }
    let setup = match &s.merge_apps.setup {
        Some(setup) => vec![step(s, setup, k)],
        None => form(s, k),
    };
    col()
        .key("settings/merge-app")
        .w_full()
        .gap(28.0)
        .on_mount(|s: &mut State, _: &mut Tx| opened(s))
        .child(page_title(
            "Merge App",
            "A GitHub App on your own server that merges pull requests your rules mark ready, also while this computer sleeps.",
        ))
        .child(list(s, k))
        .child(group("settings/merge-app/setup", "Set up merge App", setup))
}

// ---------------------------------------------------------------------------
// Scenes

fn app(owner: &str, name: &str, id: u64, host: &str) -> SetUp {
    SetUp {
        owner: owner.into(),
        app: AppName::parse(name).expect("scene App name"),
        app_id: id,
        host: Host::parse(host).expect("scene host"),
        replaced_by: None,
    }
}

/// A running App's status as `status --json` reports it: last poll 12 s ago.
fn status(set_up: &SetUp) -> Status {
    let now = 1_766_000_000;
    Status {
        app: set_up.app.clone(),
        app_id: set_up.app_id,
        version: VERSION.into(),
        build: None,
        service: Service::Running,
        interval_secs: 30,
        last_poll: Some(now - 12),
        last_error: None,
        pause: Default::default(),
        linger: Some(true),
        now,
    }
}

fn read<T>(value: T) -> Reading<T> {
    Reading::Read {
        value,
        at: std::time::Instant::now(),
        again: false,
    }
}

fn open(s: &mut State) {
    super::open(s, SettingsTab::MergeApp);
    prefill(s);
}

/// No App yet; the owner comes from the connected repository.
pub fn scene_empty(s: &mut State) {
    s.settings_ui.merge_app = MergeAppUi {
        owner: TextEdit::new("acme"),
        host: TextEdit::new("devbox"),
        ..MergeAppUi::default()
    };
    open(s);
}

/// Three Apps: one running, one stopped that also stops at logout, and one with everything paused.
pub fn scene_list(s: &mut State) {
    let kk = app("kk", "slice-merge-kk", 101, "devbox");
    let acme = app("acme", "slice-merge-acme", 102, "build-01");
    let labs = app("acme-labs", "slice-merge-acme-labs", 103, "devbox");
    let mut stopped = status(&acme);
    stopped.service = Service::Stopped;
    stopped.last_poll = Some(stopped.now - 3 * 3600);
    stopped.linger = Some(false);
    let mut paused = status(&labs);
    paused.pause.all = Some(slice_core::merge_app::Pauser {
        by: "kk".into(),
        at: paused.now - 5 * 60,
        keep_updating_branches: false,
    });
    let apps = &mut s.merge_apps;
    apps.status.insert(kk.app.clone(), read(status(&kk)));
    apps.status.insert(acme.app.clone(), read(stopped));
    apps.status.insert(labs.app.clone(), read(paused));
    apps.list = vec![kk, acme, labs];
    s.settings_ui.merge_app = MergeAppUi {
        owner: TextEdit::new("kk"),
        host: TextEdit::new("devbox"),
        ..MergeAppUi::default()
    };
    open(s);
}

fn with_setup(s: &mut State, step: Step) {
    s.merge_apps.setup = Some(Setup {
        owner: "acme".into(),
        host: Host::parse("devbox").expect("scene host"),
        step,
    });
    open(s);
}

/// The browser is on GitHub's Create page.
pub fn scene_creating(s: &mut State) {
    with_setup(
        s,
        Step::Creating {
            url: "http://127.0.0.1:49152/start?state=scene".into(),
        },
    );
}

/// Copying the App to the server.
pub fn scene_deploying(s: &mut State) {
    with_setup(s, Step::Deploying);
}

/// Running on the server; next, install it on repositories.
pub fn scene_done(s: &mut State) {
    let set_up = app("acme", "slice-merge-acme", 102, "devbox");
    let status = status(&set_up);
    s.merge_apps
        .status
        .insert(set_up.app.clone(), read(status.clone()));
    s.merge_apps.list = vec![set_up.clone()];
    with_setup(
        s,
        Step::Done {
            set_up,
            status: Box::new(status),
        },
    );
}

/// Checking the server and copying the App there, before GitHub.
pub fn scene_preparing(s: &mut State) {
    with_setup(s, Step::Preparing);
}

/// GitHub made the App but its service didn't start: Finish install.
pub fn scene_unfinished(s: &mut State) {
    let set_up = app("acme", "slice-merge-acme", 102, "devbox");
    s.merge_apps.list = vec![set_up.clone()];
    s.merge_apps.status.insert(
        set_up.app.clone(),
        Reading::Failed("The merge App on devbox said: systemctl --user restart slice-merge-slice-merge-acme.service failed: Failed to connect to bus: No medium found".into()),
    );
    with_setup(
        s,
        Step::Unfinished {
            set_up,
            error: "The merge App on devbox said: systemctl --user restart slice-merge-slice-merge-acme.service failed: Failed to connect to bus: No medium found".into(),
            key_saved: true,
        },
    );
}

/// GitHub made the App but its key never reached the server: Forget it. The App that runs for acme stays.
pub fn scene_unfinished_lost(s: &mut State) {
    let live = app("acme", "slice-merge-acme", 102, "devbox");
    let lost = app("acme", "slice-merge-acme-2", 105, "devbox");
    s.merge_apps
        .status
        .insert(live.app.clone(), read(status(&live)));
    s.merge_apps.status.insert(
        lost.app.clone(),
        Reading::Failed("The merge App isn't installed on devbox.".into()),
    );
    s.merge_apps.list = vec![live, lost.clone()];
    with_setup(
        s,
        Step::Unfinished {
            set_up: lost,
            error: "The merge App on devbox said: Can't create the App folder /home/kk/.config/slice-merge/apps/slice-merge-acme-2: No space left on device (os error 28)".into(),
            key_saved: false,
        },
    );
}

/// The install failed before the server spent GitHub's code: Try again installs the same App.
pub fn scene_failed_kept(s: &mut State) {
    s.merge_apps.keep_code_for_scene("acme", None);
    with_setup(
        s,
        Step::Failed("Slice couldn't copy the merge App to devbox. Check the free space in your home folder there.".into()),
    );
}

/// Set up again made a new App for kk: the old one is listed as replaced until it is stopped and removed.
pub fn scene_replaced(s: &mut State) {
    let mut old = app("kk", "slice-merge-kk", 101, "devbox");
    let new = app("kk", "slice-merge-kk-2", 104, "build-01");
    old.replaced_by = Some(new.app.clone());
    let apps = &mut s.merge_apps;
    apps.status.insert(old.app.clone(), read(status(&old)));
    apps.status.insert(new.app.clone(), read(status(&new)));
    apps.list = vec![old, new];
    s.settings_ui.merge_app = MergeAppUi {
        owner: TextEdit::new("kk"),
        host: TextEdit::new("devbox"),
        ..MergeAppUi::default()
    };
    open(s);
}

/// Stop and remove asks first.
pub fn scene_replaced_confirm(s: &mut State) {
    scene_replaced(s);
    s.settings_ui.merge_app.confirm_remove = Some(s.merge_apps.list[0].app.clone());
}

/// The old App is stopped and forgotten: delete it on GitHub too.
pub fn scene_removed(s: &mut State) {
    scene_replaced(s);
    let old = s.merge_apps.list.remove(0);
    s.merge_apps.removed = Some(old);
}

/// The deploy failed: no binary for the server's platform.
pub fn scene_failed(s: &mut State) {
    with_setup(
        s,
        Step::Failed(
            "No slice-merge for Linux arm64 on this computer. Put one in ~/.config/slice/merge-app/linux-aarch64/.".into(),
        ),
    );
}

/// One App on `devbox`, read with `status`.
fn one_app(s: &mut State, status: impl FnOnce(&SetUp) -> Status) {
    let kk = app("kk", "slice-merge-kk", 101, "devbox");
    s.merge_apps
        .status
        .insert(kk.app.clone(), read(status(&kk)));
    s.merge_apps.list = vec![kk];
    s.settings_ui.merge_app = MergeAppUi {
        owner: TextEdit::new("kk"),
        host: TextEdit::new("devbox"),
        ..MergeAppUi::default()
    };
    open(s);
}

/// The App runs this Slice's version: no Upgrade.
pub fn scene_current(s: &mut State) {
    one_app(s, status);
}

/// The App runs an older version than this Slice's: Upgrade to it.
pub fn scene_upgrade(s: &mut State) {
    one_app(s, |a| Status {
        version: "0.0.9".into(),
        ..status(a)
    });
}

/// The upgrade is on its way to the server.
pub fn scene_upgrading(s: &mut State) {
    scene_upgrade(s);
    s.merge_apps.upgrading = Some(s.merge_apps.list[0].app.clone());
}

/// The upgrade failed: its sentence under the status.
pub fn scene_upgrade_failed(s: &mut State) {
    scene_upgrade(s);
    let app = s.merge_apps.list[0].app.clone();
    s.merge_apps.upgrade_error = Some((
        app,
        "ssh: connect to host devbox port 22: Connection refused".into(),
    ));
}
