//! Settings → Server Apps: manage Slice's self-hosted GitHub Apps (`slice-app merge`, `slice-app api`, …)
//! grouped by server host, with one server-wide upgrade per host, per-App status/pause/removal, API Bot
//! server secrets (`auth_env`), and a unified Set up an App form.
//!
//! The page only draws [`crate::merge_app::MergeApps`] and [`crate::api_app::ApiApps`] and calls their
//! methods; every SSH and GitHub call runs in those models.

use std::time::Duration;

use rune::{El, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Field, Kit, SegmentedControl,
    TextInput,
};
use slice_core::api_bot::valid_auth_env;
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

/// Which self-hosted App family is selected or shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AppKind {
    #[default]
    Merge,
    ApiBot,
}

impl AppKind {
    const ALL: [Self; 2] = [Self::Merge, Self::ApiBot];

    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => "Merge App",
            Self::ApiBot => "API Bot",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Merge => "merge App",
            Self::ApiBot => "API Bot App",
        }
    }

    fn permissions_summary(self) -> &'static str {
        match self {
            Self::Merge => {
                "Contents, PRs & checks write — merges pull requests your automatic rules mark ready."
            }
            Self::ApiBot => {
                "Read-only code & Issues write — polls external APIs 24/7, isolated from merge permissions."
            }
        }
    }

    fn owner_help(self) -> &'static str {
        match self {
            Self::Merge => {
                "The user or organization whose repositories it merges. GitHub only lets an App this private serve its owner."
            }
            Self::ApiBot => {
                "The user or organization whose repositories it monitors. GitHub only lets an App this private serve its owner."
            }
        }
    }

    fn done_next(self) -> &'static str {
        match self {
            Self::Merge => "Next, choose the repositories it may merge in.",
            Self::ApiBot => {
                "Next, install it on your repositories (and <org>/.github for org-wide APIs)."
            }
        }
    }

    fn replaced_capability(self) -> &'static str {
        match self {
            Self::Merge => "can merge",
            Self::ApiBot => "can still poll and file issues",
        }
    }

    fn remove_effect(self) -> &'static str {
        match self {
            Self::Merge => "Then it no longer merges anything.",
            Self::ApiBot => "Then it no longer polls APIs or files issues.",
        }
    }
}

/// View-local fields for Settings → Server Apps, kept while Settings is open.
#[derive(Default)]
pub struct ServerAppsUi {
    /// Which App type is selected in the Set up form.
    pub setup_kind: AppKind,
    /// The GitHub account the App is for.
    pub owner: TextEdit,
    /// The server, as `ssh` names it.
    pub host: TextEdit,
    /// The App whose Stop and remove asks for confirmation.
    pub confirm_remove: Option<(AppKind, AppName)>,
    /// API Bot server secrets (`auth_env`) form fields.
    pub secret_name: TextEdit,
    pub secret_host: TextEdit,
    pub secret_value: TextEdit,
}

/// A status read younger than this isn't read again when the page opens.
const FRESH: Duration = Duration::from_secs(30);
/// At most this many of the user's servers are offered as choices; any other is typed.
const HOST_CHOICES: usize = 6;
/// Why Set up again and Create on GitHub are off while an upgrade runs.
const UPGRADING: &str = "Wait for the upgrade to finish: both install slice-app on a server.";

// ---------------------------------------------------------------------------
// Reads of the rest of the app

fn any_busy(s: &State) -> bool {
    s.merge_apps.busy() || s.api_apps.busy()
}

fn any_upgrading(s: &State) -> bool {
    s.merge_apps.upgrading.is_some() || s.api_apps.upgrading.is_some()
}

/// Whether an upgrade is currently running on `host` (via any App on that host).
fn upgrading_host(s: &State, host: &Host) -> bool {
    let merge = s.merge_apps.upgrading.as_ref().is_some_and(|app| {
        s.merge_apps
            .list
            .iter()
            .any(|a| &a.app == app && &a.host == host)
    });
    let api = s.api_apps.upgrading.as_ref().is_some_and(|app| {
        s.api_apps
            .list
            .iter()
            .any(|a| &a.app == app && &a.host == host)
    });
    merge || api
}

/// Upgrade error associated with any App on `host`.
fn host_upgrade_error<'a>(s: &'a State, host: &Host) -> Option<&'a str> {
    if let Some((app, err)) = &s.merge_apps.upgrade_error
        && s.merge_apps
            .list
            .iter()
            .any(|a| &a.app == app && &a.host == host)
    {
        return Some(err.as_str());
    }
    if let Some((app, err)) = &s.api_apps.upgrade_error
        && s.api_apps
            .list
            .iter()
            .any(|a| &a.app == app && &a.host == host)
    {
        return Some(err.as_str());
    }
    None
}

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

/// Known SSH hosts: servers already running a Slice App first, then remote repositories (open one first), each once.
fn known_hosts(s: &State) -> Vec<Host> {
    let mut hosts: Vec<Host> = Vec::new();
    let mut push = |h: &Host| {
        if !hosts.contains(h) {
            hosts.push(h.clone());
        }
    };
    for a in s.merge_apps.list.iter().chain(&s.api_apps.list) {
        if a.replaced_by.is_none() {
            push(&a.host);
        }
    }
    let open = s.local.location().into_iter();
    let mut remembered: Vec<&Location> = s.local.paths.values().collect();
    remembered.sort_by_key(|l| match l {
        Location::Remote { host, .. } => host.as_str().to_owned(),
        Location::Local(_) => String::new(),
    });
    for location in open.chain(remembered) {
        if let Location::Remote { host, .. } = location {
            push(host);
        }
    }
    hosts
}

/// The form's owner, or why it can't be used. Empty: `Ok(None)`.
fn owner_input(ui: &ServerAppsUi) -> Result<Option<String>, String> {
    let owner = ui.owner.text.trim();
    if owner.is_empty() {
        return Ok(None);
    }
    Login::parse(owner)
        .map(|l| Some(l.as_str().to_owned()))
        .map_err(|_| {
            "A GitHub account name has only letters, digits, - and _, at most 39.".to_owned()
        })
}

/// The form's server, or why it can't be used. Empty: `Ok(None)`.
fn host_input(ui: &ServerAppsUi) -> Result<Option<Host>, String> {
    let host = ui.host.text.trim();
    if host.is_empty() {
        return Ok(None);
    }
    Host::parse(host).map(Some)
}

fn status_reading<'a>(s: &'a State, kind: AppKind, app: &AppName) -> Option<&'a Reading<Status>> {
    match kind {
        AppKind::Merge => s.merge_apps.status.get(app),
        AppKind::ApiBot => s.api_apps.status.get(app),
    }
}

fn read_status<'a>(s: &'a State, kind: AppKind, app: &AppName) -> Option<&'a Status> {
    match status_reading(s, kind, app) {
        Some(Reading::Read { value, .. }) => Some(value),
        _ => None,
    }
}

/// Unique servers that host at least one installed App, in first-seen order.
fn server_hosts(s: &State) -> Vec<Host> {
    let mut hosts = Vec::new();
    for a in s.merge_apps.list.iter().chain(&s.api_apps.list) {
        if !hosts.contains(&a.host) {
            hosts.push(a.host.clone());
        }
    }
    hosts
}

// ---------------------------------------------------------------------------
// Actions

/// The page opened: fill the form's empty fields and read the status of each App not read lately.
fn opened(s: &mut State) {
    prefill(s);
    let stale_merge: Vec<AppName> = s
        .merge_apps
        .list
        .iter()
        .map(|a| a.app.clone())
        .filter(|app| is_stale(s.merge_apps.status.get(app)))
        .collect();
    for app in &stale_merge {
        s.merge_apps.refresh(app);
    }
    let stale_api: Vec<AppName> = s
        .api_apps
        .list
        .iter()
        .map(|a| a.app.clone())
        .filter(|app| is_stale(s.api_apps.status.get(app)))
        .collect();
    for app in &stale_api {
        s.api_apps.refresh(app);
    }
}

fn is_stale(reading: Option<&Reading<Status>>) -> bool {
    match reading {
        None | Some(Reading::Failed(_)) => true,
        Some(Reading::Loading) => false,
        Some(Reading::Read { at, again, .. }) => !again && at.elapsed() > FRESH,
    }
}

/// Fills an empty owner with the connected repository's owner, and an empty server with the first known host.
pub(crate) fn prefill(s: &mut State) {
    let owner = suggested_owner(s);
    let host = known_hosts(s).into_iter().next();
    let ui = &mut s.settings_ui.server_apps;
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

fn setup_running(setup: &Setup) -> bool {
    matches!(
        setup.step,
        Step::Preparing | Step::Creating { .. } | Step::Deploying
    )
}

fn start_setup(s: &mut State, kind: AppKind, owner: String, host: Host) {
    if any_busy(s) {
        return;
    }
    s.settings_ui.server_apps.setup_kind = kind;
    match kind {
        AppKind::Merge => {
            if !s.api_apps.busy() {
                s.api_apps.setup = None;
            }
            s.merge_apps.start_setup(owner, host);
        }
        AppKind::ApiBot => {
            if !s.merge_apps.busy() {
                s.merge_apps.setup = None;
            }
            s.api_apps.start_setup(owner, host);
        }
    }
}

/// Create on GitHub: starts setup for the chosen `AppKind` when both fields are valid and nothing is busy.
fn create(s: &mut State) {
    let ui = &s.settings_ui.server_apps;
    let kind = ui.setup_kind;
    if let (Ok(Some(owner)), Ok(Some(host))) = (owner_input(ui), host_input(ui)) {
        start_setup(s, kind, owner, host);
    }
}

/// Picks which active App on `host` should drive a server-wide `slice-app` upgrade:
/// prefer a running App (outdated running first, then current running) ahead of stopped Apps so upgrading a host
/// never unexpectedly starts a stopped peer, then any outdated App, then any active App.
pub(crate) fn pick_upgrade_target(s: &State, host: &Host) -> Option<(AppKind, AppName)> {
    let candidates = s
        .merge_apps
        .list
        .iter()
        .filter(|a| &a.host == host && a.replaced_by.is_none())
        .map(|a| (AppKind::Merge, a))
        .chain(
            s.api_apps
                .list
                .iter()
                .filter(|a| &a.host == host && a.replaced_by.is_none())
                .map(|a| (AppKind::ApiBot, a)),
        );
    let mut best: Option<(u8, AppKind, AppName)> = None;
    for (kind, a) in candidates {
        let rank = match read_status(s, kind, &a.app) {
            Some(st) if outdated(st) && st.service == Service::Running => 0,
            Some(st) if st.service == Service::Running => 1,
            Some(st) if outdated(st) => 2,
            _ => 3,
        };
        if best.as_ref().is_none_or(|(r, _, _)| rank < *r) {
            best = Some((rank, kind, a.app.clone()));
            if rank == 0 {
                break;
            }
        }
    }
    best.map(|(_, kind, app)| (kind, app))
}

/// Upgrades the shared `slice-app` binary on `host` once, restarting every running Slice App on that server.
fn upgrade_host(s: &mut State, host: &Host) {
    if any_busy(s) {
        return;
    }
    let Some((kind, app)) = pick_upgrade_target(s, host) else {
        return;
    };
    if let Some((err_app, _)) = &s.merge_apps.upgrade_error
        && s.merge_apps
            .list
            .iter()
            .any(|a| &a.app == err_app && &a.host == host)
    {
        s.merge_apps.upgrade_error = None;
    }
    if let Some((err_app, _)) = &s.api_apps.upgrade_error
        && s.api_apps
            .list
            .iter()
            .any(|a| &a.app == err_app && &a.host == host)
    {
        s.api_apps.upgrade_error = None;
    }
    match kind {
        AppKind::Merge => s.merge_apps.upgrade(&app),
        AppKind::ApiBot => s.api_apps.upgrade(&app),
    }
}

fn pick_host(s: &mut State, host: &Host) {
    s.settings_ui.server_apps.host = TextEdit::new(host.as_str());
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
fn remove(s: &mut State, kind: AppKind, app: &AppName) {
    s.settings_ui.server_apps.confirm_remove = None;
    let list = match kind {
        AppKind::Merge => &s.merge_apps.list,
        AppKind::ApiBot => &s.api_apps.list,
    };
    let by = viewer(s).or_else(|| {
        let owner = list.iter().find(|a| &a.app == app)?;
        Login::parse(&owner.owner).ok()
    });
    if let Some(by) = by {
        match kind {
            AppKind::Merge => s.merge_apps.remove(app, &by),
            AppKind::ApiBot => s.api_apps.remove(app, &by),
        }
    }
}

fn send_pause(s: &mut State, kind: AppKind, app: &AppName, pause: bool) {
    let Some(by) = viewer(s) else {
        return;
    };
    match kind {
        AppKind::Merge => {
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
        AppKind::ApiBot => {
            if s.api_apps.sending {
                return;
            }
            if pause {
                s.api_apps.pause(app, None, by.as_str());
            } else {
                s.api_apps.resume(app, None, by.as_str());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// View helpers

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

fn status_text(s: &State, kind: AppKind, a: &SetUp) -> (String, rune::Color) {
    let m = colors();
    match status_reading(s, kind, &a.app) {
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
            let sentence = match kind {
                AppKind::Merge => value.sentence(a.host.as_str()),
                AppKind::ApiBot => value.sentence_for("API Bot App", a.host.as_str()),
            };
            (sentence, color)
        }
        Some(Reading::Failed(e)) => (e.clone(), m.danger),
    }
}

fn upgrade_help(s: &State, b: Button) -> Button {
    if any_upgrading(s) {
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

fn delete_on_github(app: &AppName) -> String {
    format!("Delete it on GitHub too: Developer settings → GitHub Apps → {app} → Advanced.")
}

fn line(key: String, words: String, color: rune::Color) -> El {
    text(words)
        .key(key)
        .font(ty::LABEL)
        .color(color)
        .wrap()
        .w_full()
}

fn notice_row(key: &str, words: String, color: rune::Color) -> El {
    row()
        .key(key)
        .w_full()
        .px(16.0)
        .py(12.0)
        .child(text(words).font(ty::LABEL).color(color).wrap().w_full())
}

fn remove_error<'a>(s: &'a State, kind: AppKind, a: &SetUp) -> Option<&'a String> {
    let slot = match kind {
        AppKind::Merge => &s.merge_apps.remove_error,
        AppKind::ApiBot => &s.api_apps.remove_error,
    };
    slot.as_ref()
        .filter(|(x, _)| *x == a.app)
        .map(|(_, e)| e)
}

fn remove_button(s: &State, kind: AppKind, a: &SetUp, k: &Kit, key: &str) -> El {
    let this = match kind {
        AppKind::Merge => s.merge_apps.removing.as_ref() == Some(&a.app),
        AppKind::ApiBot => s.api_apps.removing.as_ref() == Some(&a.app),
    };
    let label = if this {
        "Removing…"
    } else {
        "Stop and remove from server…"
    };
    let app = a.app.clone();
    small(label, ButtonVariant::Danger)
        .disabled(any_busy(s))
        .on_press(move |s: &mut State| {
            s.settings_ui.server_apps.confirm_remove = Some((kind, app.clone()));
        })
        .build(k)
        .key(format!("{key}/remove"))
}

fn finish_install_button(
    s: &State,
    kind: AppKind,
    a: &SetUp,
    status: Option<&Status>,
    k: &Kit,
    key: &str,
) -> Option<El> {
    let status = status?;
    // Outdated hosts upgrade via the single server-header Upgrade button; here we only offer Finish install
    // when the build matches Slice's but this App's service isn't running.
    if outdated(status) || status.service == Service::Running {
        return None;
    }
    let this = match kind {
        AppKind::Merge => s.merge_apps.upgrading.as_ref() == Some(&a.app),
        AppKind::ApiBot => s.api_apps.upgrading.as_ref() == Some(&a.app),
    };
    let label = if this { "Finishing…" } else { "Finish install" };
    let app = a.app.clone();
    Some(
        small(label, ButtonVariant::Neutral)
            .disabled(any_busy(s))
            .on_press(move |s: &mut State| match kind {
                AppKind::Merge => s.merge_apps.finish_install(&app),
                AppKind::ApiBot => s.api_apps.finish_install(&app),
            })
            .build(k)
            .key(format!("{key}/finish")),
    )
}

// ---------------------------------------------------------------------------
// Server header & App rows

/// One server's header row: host name, shared `slice-app` build status, and a single Upgrade button for all Apps
/// running on that host.
fn server_header(s: &State, host: &Host, k: &Kit) -> El {
    let m = colors();
    let key = format!("settings/server-apps/server/{}", host.as_str());

    let mut statuses: Vec<&Status> = Vec::new();
    for a in s.merge_apps.list.iter().filter(|a| &a.host == host && a.replaced_by.is_none()) {
        if let Some(st) = read_status(s, AppKind::Merge, &a.app) {
            statuses.push(st);
        }
    }
    for a in s.api_apps.list.iter().filter(|a| &a.host == host && a.replaced_by.is_none()) {
        if let Some(st) = read_status(s, AppKind::ApiBot, &a.app) {
            statuses.push(st);
        }
    }
    let outdated_st = statuses.iter().copied().find(|st| outdated(st));
    let representative = outdated_st.or_else(|| statuses.first().copied());
    let this_upgrading = upgrading_host(s, host);
    let upgrade_btn = outdated_st.is_some().then(|| {
        let label = if this_upgrading {
            "Upgrading…".to_owned()
        } else {
            format!("Upgrade to {}", carried())
        };
        let host_clone = host.clone();
        small(label, ButtonVariant::Neutral)
            .disabled(any_busy(s))
            .on_press(move |s: &mut State| upgrade_host(s, &host_clone))
            .build(k)
            .key(format!("{key}/upgrade"))
    });

    let mut header = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(text(host.as_str()).font(ty::MONO).color(m.fg))
        .children(representative.map(|st| {
            let color = if outdated(st) { m.warning } else { m.fg_muted };
            row().gap(6.0).center_y().child(ui::meta_dot()).child(
                text(version_line(st))
                    .key(format!("{key}/version"))
                    .font(ty::META)
                    .color(color)
                    .truncate(),
            )
        }))
        .child(spacer())
        .children(upgrade_btn);

    if let Some(err) = host_upgrade_error(s, host) {
        header = col()
            .w_full()
            .gap(4.0)
            .child(header)
            .child(line(format!("{key}/upgrade-error"), err.to_owned(), m.danger));
    }

    row()
        .key(key)
        .w_full()
        .px(16.0)
        .py(10.0)
        .fill(m.pane)
        .child(header)
}

fn name_line(kind: AppKind, a: &SetUp, extra_badge: Option<El>, m: &crate::theme::Colors, k: &Kit) -> El {
    let kind_badge = Badge::new(kind.label())
        .variant(BadgeVariant::Subtle)
        .build(k);
    row()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .min_w(0.0)
        .child(kind_badge)
        .child(
            text(a.app.to_string())
                .font(ty::LABEL_MEDIUM)
                .color(m.fg)
                .truncate(),
        )
        .children(extra_badge)
        .child(ui::meta_dot())
        .child(
            text(a.owner.clone())
                .font(ty::META)
                .color(m.fg_muted)
                .truncate(),
        )
}

fn replaced_row(s: &State, kind: AppKind, a: &SetUp, by: &AppName, k: &Kit) -> El {
    let m = colors();
    let key = format!("settings/server-apps/app/{}", a.app);
    let (sentence, color) = status_text(s, kind, a);
    let badge = Badge::new("Replaced")
        .variant(BadgeVariant::Warning)
        .build(k)
        .key(format!("{key}/replaced"));
    let remove = remove_button(s, kind, a, k, &key);
    let mut info = col()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(name_line(kind, a, Some(badge), &m, k))
        .child(line(format!("{key}/status"), sentence, color))
        .child(line(
            format!("{key}/replaced-line"),
            format!(
                "Replaced by {by}, but it still runs on {} and {}. Stop it there, then delete it on GitHub.",
                a.host.as_str(),
                kind.replaced_capability()
            ),
            m.warning,
        ));
    if let Some(e) = remove_error(s, kind, a) {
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

fn app_row(s: &State, kind: AppKind, a: &SetUp, k: &Kit) -> El {
    if let Some(by) = &a.replaced_by {
        return replaced_row(s, kind, a, by, k);
    }
    let m = colors();
    let key = format!("settings/server-apps/app/{}", a.app);
    let (sentence, color) = status_text(s, kind, a);
    let status = read_status(s, kind, &a.app);
    let paused = status.is_some_and(|st| st.pause.all.is_some());
    let viewer = viewer(s);

    let (sending_any, pause_label) = match kind {
        AppKind::Merge => {
            let sending = s.merge_apps.sending.as_ref().filter(|x| x.app == a.app);
            let label = match sending {
                Some(x) if x.pause => "Pausing…",
                Some(_) => "Resuming…",
                None if paused => "Resume everything",
                None => "Pause everything",
            };
            (s.merge_apps.sending.is_some(), label)
        }
        AppKind::ApiBot => {
            let label = if paused {
                "Resume everything"
            } else {
                "Pause everything"
            };
            (s.api_apps.sending, label)
        }
    };
    let app = a.app.clone();
    let pause = small(pause_label, ButtonVariant::Neutral)
        .disabled(status.is_none() || viewer.is_none() || sending_any)
        .on_press(move |s: &mut State| send_pause(s, kind, &app, !paused))
        .build(k)
        .key(format!("{key}/pause"));

    // Keep updating branches switch applies only to Merge App rows while not paused.
    let keep = (kind == AppKind::Merge && status.is_some() && !paused).then(|| {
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
    let again = upgrade_help(s, small("Set up again", ButtonVariant::Ghost))
        .disabled(any_busy(s))
        .on_press(move |s: &mut State| start_setup(s, kind, owner.clone(), host.clone()))
        .build(k)
        .key(format!("{key}/again"));

    let mut info = col()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(name_line(kind, a, None, &m, k))
        .child(line(format!("{key}/status"), sentence, color));
    if let Some(paused_text) = status.and_then(paused_line) {
        info = info.child(line(format!("{key}/paused"), paused_text, m.warning));
    }
    if let Some(e) = remove_error(s, kind, a) {
        info = info.child(line(format!("{key}/remove-error"), e.clone(), m.danger));
    }

    let finish = finish_install_button(s, kind, a, status, k, &key);
    let show_remove = kind == AppKind::ApiBot
        || matches!(status_reading(s, kind, &a.app), Some(Reading::Failed(_)));
    let remove = show_remove.then(|| remove_button(s, kind, a, k, &key));

    let controls = row()
        .flex_wrap()
        .gap(4.0)
        .center_y()
        .children(finish)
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
    let hosts = server_hosts(s);
    let mut rows: Vec<El> = if hosts.is_empty() {
        vec![
            row()
                .key("settings/server-apps/empty")
                .w_full()
                .px(16.0)
                .py(14.0)
                .child(
                    text("No server Apps yet. Set one up below.")
                        .font(ty::LABEL)
                        .color(m.fg_muted),
                ),
        ]
    } else {
        let mut out = Vec::new();
        for host in &hosts {
            out.push(server_header(s, host, k));
            for a in s.merge_apps.list.iter().filter(|a| &a.host == host) {
                out.push(app_row(s, AppKind::Merge, a, k));
            }
            for a in s.api_apps.list.iter().filter(|a| &a.host == host) {
                out.push(app_row(s, AppKind::ApiBot, a, k));
            }
        }
        out
    };

    if viewer(s).is_none() && !hosts.is_empty() {
        rows.push(
            row()
                .key("settings/server-apps/no-login")
                .w_full()
                .px(16.0)
                .py(12.0)
                .child(
                    text("Connect GitHub to pause or resume from here: the App records who did it.")
                        .font(ty::META)
                        .color(m.fg_muted)
                        .wrap()
                        .w_full(),
                ),
        );
    }
    if let Some((kind, gone)) = s
        .merge_apps
        .removed
        .as_ref()
        .map(|g| (AppKind::Merge, g))
        .or_else(|| s.api_apps.removed.as_ref().map(|g| (AppKind::ApiBot, g)))
    {
        rows.push(
            row()
                .key("settings/server-apps/removed")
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
                        .on_press(move |s: &mut State| match kind {
                            AppKind::Merge => s.merge_apps.dismiss_removed(),
                            AppKind::ApiBot => s.api_apps.dismiss_removed(),
                        })
                        .build(k)
                        .key("settings/server-apps/removed/dismiss"),
                ),
        );
    }
    if let Some(e) = &s.merge_apps.store_error {
        rows.push(notice_row("settings/server-apps/store-error", e.clone(), m.warning));
    }
    if let Some(e) = &s.api_apps.store_error {
        rows.push(notice_row(
            "settings/server-apps/api-store-error",
            e.clone(),
            m.warning,
        ));
    }
    if let Some(e) = &s.merge_apps.send_error {
        rows.push(notice_row("settings/server-apps/send-error", e.clone(), m.danger));
    }
    if let Some(e) = &s.api_apps.send_error {
        rows.push(notice_row(
            "settings/server-apps/api-send-error",
            e.clone(),
            m.danger,
        ));
    }
    group("settings/server-apps/list", "Your servers & Apps", rows)
}

// ---------------------------------------------------------------------------
// API Bot secrets (`auth_env`)

fn secrets_section(s: &State, k: &Kit) -> Option<El> {
    let active = s.api_apps.list.iter().find(|a| a.replaced_by.is_none())?;
    let m = colors();
    let ui_state = &s.settings_ui.server_apps;
    let app_name = active.app.clone();
    let host_label = active.host.as_str().to_string();
    let saved_names: Vec<String> = match s.api_apps.secrets.get(&active.app) {
        Some(Reading::Read { value, .. }) => value.clone(),
        _ => Vec::new(),
    };
    let name_ok = valid_auth_env(ui_state.secret_name.text.trim());
    let val_ok = !ui_state.secret_value.text.trim().is_empty();
    let can_save = name_ok && val_ok && !s.api_apps.sending;

    let mut rows = vec![
        col()
            .key("settings/server-apps/secrets-form")
            .w_full()
            .px(16.0)
            .py(14.0)
            .gap(10.0)
            .child(
                text(format!(
                    "Store private OpenAPI / partner auth tokens for {} on {host_label} (mode 0600, piped via stdin). Only the variable name is committed to `.github/slice-apis.yml`.",
                    active.app
                ))
                .font(ty::META)
                .color(m.fg_muted)
                .wrap()
                .w_full(),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .flex_wrap()
                    .child(
                        Field::new()
                            .label("Variable name")
                            .control(
                                TextInput::new(&ui_state.secret_name)
                                    .placeholder("ACME_DOCS_TOKEN")
                                    .width(None)
                                    .on_edit(|s: &mut State| {
                                        &mut s.settings_ui.server_apps.secret_name
                                    })
                                    .build(k)
                                    .key("settings/server-apps/secret-name"),
                            )
                            .build(k)
                            .grow(1.0)
                            .min_w(160.0),
                    )
                    .child(
                        Field::new()
                            .label("Allowed host (recommended)")
                            .control(
                                TextInput::new(&ui_state.secret_host)
                                    .placeholder("docs.partner.example")
                                    .width(None)
                                    .on_edit(|s: &mut State| {
                                        &mut s.settings_ui.server_apps.secret_host
                                    })
                                    .build(k)
                                    .key("settings/server-apps/secret-host"),
                            )
                            .build(k)
                            .grow(1.0)
                            .min_w(160.0),
                    )
                    .child(
                        Field::new()
                            .label("Secret value")
                            .control(
                                TextInput::new(&ui_state.secret_value)
                                    .placeholder("Bearer token")
                                    .secure()
                                    .width(None)
                                    .on_edit(|s: &mut State| {
                                        &mut s.settings_ui.server_apps.secret_value
                                    })
                                    .build(k)
                                    .key("settings/server-apps/secret-value"),
                            )
                            .build(k)
                            .grow(1.0)
                            .min_w(160.0),
                    ),
            )
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        small(format!("Save secret on {host_label}"), ButtonVariant::Neutral)
                            .disabled(!can_save)
                            .on_press(move |s: &mut State| {
                                let name = s
                                    .settings_ui
                                    .server_apps
                                    .secret_name
                                    .text
                                    .trim()
                                    .to_string();
                                let allowed = s
                                    .settings_ui
                                    .server_apps
                                    .secret_host
                                    .text
                                    .trim()
                                    .to_string();
                                let allowed = (!allowed.is_empty()).then_some(allowed);
                                let val = s
                                    .settings_ui
                                    .server_apps
                                    .secret_value
                                    .text
                                    .trim()
                                    .to_string();
                                s.settings_ui.server_apps.secret_value.clear();
                                s.api_apps.secret_set(&app_name, &name, allowed, val);
                            })
                            .build(k)
                            .key("settings/server-apps/secret-save"),
                    )
                    .children(s.api_apps.secret_notice.as_ref().map(|n| {
                        text(n).font(ty::META).color(m.success).wrap()
                    })),
            ),
    ];

    if !saved_names.is_empty() {
        let mut badges = row().gap(6.0).flex_wrap().center_y();
        for name in saved_names {
            badges = badges.child(Badge::new(name).variant(BadgeVariant::Neutral).build(k));
        }
        rows.push(
            col()
                .w_full()
                .px(16.0)
                .py(12.0)
                .gap(6.0)
                .child(ui::eyebrow("Saved secrets on server"))
                .child(badges),
        );
    }
    Some(group(
        "settings/server-apps/secrets",
        "API Bot secrets (auth_env)",
        rows,
    ))
}

// ---------------------------------------------------------------------------
// Set up an App form & step blocks

fn form(s: &State, k: &Kit) -> Vec<El> {
    let m = colors();
    let ui = &s.settings_ui.server_apps;
    let kind = ui.setup_kind;
    let owner = owner_input(ui);
    let host = host_input(ui);

    let kind_idx = AppKind::ALL.iter().position(|&v| v == kind);
    let kind_picker = SegmentedControl::new(&["Merge App", "API Bot"], kind_idx)
        .label("App type")
        .fit()
        .on_pick(|s: &mut State, i: usize, _: &mut Tx| {
            s.settings_ui.server_apps.setup_kind = AppKind::ALL[i];
        })
        .build(k)
        .key("settings/server-apps/kind");

    let owner_field = Field::new()
        .control(
            TextInput::new(&ui.owner)
                .label("GitHub account")
                .placeholder("your-login or your-org")
                .spellcheck(false)
                .width(None)
                .invalid(owner.is_err())
                .on_edit(|s: &mut State| &mut s.settings_ui.server_apps.owner)
                .build(k)
                .key("settings/server-apps/owner"),
        )
        .error_opt(owner.as_ref().err().cloned())
        .build(k)
        .key("settings/server-apps/owner-field");

    let mut owner_help = kind.owner_help().to_owned();
    if let Ok(Some(o)) = &owner {
        let existing = match kind {
            AppKind::Merge => s.merge_apps.for_owner(o),
            AppKind::ApiBot => s.api_apps.for_owner(o),
        };
        if let Some(existing) = existing {
            owner_help = format!(
                "{} already has {} on {}. Setting up again creates a new App; the old one stays listed until you stop and remove it.",
                existing.owner,
                existing.app,
                existing.host.as_str()
            );
        }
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
                .on_edit(|s: &mut State| &mut s.settings_ui.server_apps.host)
                .build(k)
                .key("settings/server-apps/host"),
        )
        .error_opt(host.as_ref().err().cloned())
        .build(k)
        .key("settings/server-apps/host-field");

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
            .key(format!("settings/server-apps/host-choice/{i}"))
        })
        .collect();
    let mut server = col().w_full().gap(8.0).child(host_field);
    if !choices.is_empty() {
        server = server.child(
            row()
                .gap(4.0)
                .flex_wrap()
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

    let ready = matches!((&owner, &host), (Ok(Some(_)), Ok(Some(_)))) && !any_busy(s);
    let create_button = ui::primary_when_actionable(
        upgrade_help(s, Button::new("Create on GitHub"))
            .disabled(!ready)
            .on_press(create),
        ready,
        k,
    )
    .key("settings/server-apps/create");

    vec![
        super::setting_row(
            "settings/server-apps/kind-row",
            "App type",
            None,
            Some(kind.permissions_summary()),
            kind_picker,
        ),
        super::setting_block(
            "settings/server-apps/owner-row",
            "Owner",
            None,
            Some(&owner_help),
            owner_field,
        ),
        super::setting_block(
            "settings/server-apps/host-row",
            "Server",
            None,
            Some("A computer you reach with ssh that stays on. Each App runs as its own user service sharing one slice-app binary."),
            server,
        ),
        row()
            .key("settings/server-apps/create-row")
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

fn step_block(key: &str, title: String, body: El, buttons: Vec<El>) -> El {
    let m = colors();
    col()
        .key(format!("settings/server-apps/step/{key}"))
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

fn cancel_setup(s: &mut State, kind: AppKind) {
    match kind {
        AppKind::Merge => s.merge_apps.cancel_setup(),
        AppKind::ApiBot => s.api_apps.cancel_setup(),
    }
}

fn close_button(kind: AppKind, k: &Kit) -> El {
    Button::new("Close")
        .variant(ButtonVariant::Ghost)
        .on_press(move |s: &mut State| cancel_setup(s, kind))
        .build(k)
        .key("settings/server-apps/close")
}

fn step(s: &State, kind: AppKind, setup: &Setup, k: &Kit) -> El {
    let m = colors();
    let host = setup.host.as_str();
    match &setup.step {
        Step::Preparing => step_block(
            "preparing",
            format!("Getting {host} ready"),
            body(
                format!(
                    "Checking {host} and copying slice-app there, so GitHub only creates the {} once the server can run it. This takes a few seconds.",
                    kind.noun()
                ),
                m.fg_muted,
            ),
            vec![
                small("Cancel", ButtonVariant::Ghost)
                    .on_press(move |s: &mut State| cancel_setup(s, kind))
                    .build(k)
                    .key("settings/server-apps/cancel"),
            ],
        ),
        Step::Creating { url } => {
            let url = url.clone();
            step_block(
                "creating",
                format!("Creating the {} for {} on GitHub", kind.noun(), setup.owner),
                body(
                    "Finish on the GitHub page in your browser. Slice continues when GitHub sends you back.".into(),
                    m.fg_muted,
                ),
                vec![
                    small("Open GitHub again", ButtonVariant::Neutral)
                        .on_press(move |s: &mut State, tx: &mut Tx| open_link(s, &url, tx))
                        .build(k)
                        .key("settings/server-apps/reopen"),
                    small("Cancel", ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| cancel_setup(s, kind))
                        .build(k)
                        .key("settings/server-apps/cancel"),
                ],
            )
        }
        Step::Deploying => step_block(
            "deploying",
            format!("Installing the {} on {host}", kind.noun()),
            body(
                format!(
                    "Installing slice-app on {host}, which collects the App's key from GitHub and starts its service. This takes a few seconds."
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
            let sentence = match kind {
                AppKind::Merge => status.sentence(host),
                AppKind::ApiBot => status.sentence_for("API Bot App", host),
            };
            let install = ui::primary_when_actionable(
                Button::new("Install on repositories")
                    .on_press(move |s: &mut State, tx: &mut Tx| open_link(s, &url, tx)),
                true,
                k,
            )
            .key("settings/server-apps/done/install");
            step_block(
                "done",
                format!("{} is set up", set_up.app),
                col()
                    .w_full()
                    .gap(2.0)
                    .child(body(sentence, color).key("settings/server-apps/done/status"))
                    .child(body(kind.done_next().into(), m.fg_muted)),
                vec![install, close_button(kind, k)],
            )
        }
        Step::Unfinished {
            set_up,
            error,
            key_saved,
        } => {
            let app = set_up.app.clone();
            let (title, action, hint) = if *key_saved {
                let finishing = match kind {
                    AppKind::Merge => s.merge_apps.upgrading.as_ref() == Some(&app),
                    AppKind::ApiBot => s.api_apps.upgrading.as_ref() == Some(&app),
                };
                let action = ui::primary_when_actionable(
                    Button::new(if finishing {
                        "Finishing…"
                    } else {
                        "Finish install"
                    })
                    .disabled(any_busy(s))
                    .on_press(move |s: &mut State| match kind {
                        AppKind::Merge => s.merge_apps.finish_install(&app),
                        AppKind::ApiBot => s.api_apps.finish_install(&app),
                    }),
                    !any_busy(s),
                    k,
                )
                .key("settings/server-apps/finish");
                let hint = body(
                    format!(
                        "GitHub created it and {host} has its key, so Slice keeps it in the list. Fix what the error says, then finish the install."
                    ),
                    m.fg_muted,
                );
                (format!("{} isn't running yet", set_up.app), action, hint)
            } else {
                let forgetting = match kind {
                    AppKind::Merge => s.merge_apps.removing.as_ref() == Some(&app),
                    AppKind::ApiBot => s.api_apps.removing.as_ref() == Some(&app),
                };
                let action = ui::primary_when_actionable(
                    Button::new(if forgetting {
                        "Forgetting…"
                    } else {
                        "Forget it"
                    })
                    .disabled(any_busy(s))
                    .on_press(move |s: &mut State| remove(s, kind, &app)),
                    !any_busy(s),
                    k,
                )
                .key("settings/server-apps/forget");
                let hint = body(
                    format!(
                        "GitHub created it, but its key never reached {host}, so it can't be finished. Forget it here, then set up again. {}",
                        delete_on_github(&set_up.app)
                    ),
                    m.fg_muted,
                )
                .key("settings/server-apps/unfinished/lost");
                (format!("{} can't run", set_up.app), action, hint)
            };
            let latest = match (kind, *key_saved) {
                (AppKind::Merge, true) => &s.merge_apps.upgrade_error,
                (AppKind::Merge, false) => &s.merge_apps.remove_error,
                (AppKind::ApiBot, true) => &s.api_apps.upgrade_error,
                (AppKind::ApiBot, false) => &s.api_apps.remove_error,
            };
            let error = match latest {
                Some((x, e)) if *x == set_up.app => e.clone(),
                _ => error.clone(),
            };
            step_block(
                "unfinished",
                title,
                col()
                    .w_full()
                    .gap(2.0)
                    .child(body(error, m.danger).key("settings/server-apps/unfinished/error"))
                    .child(hint),
                vec![action, close_button(kind, k)],
            )
        }
        Step::Failed(e) => {
            let kept = (kind == AppKind::Merge && s.merge_apps.keeps_code(&setup.owner)).then(|| {
                body(
                    "GitHub already created the App. Try again installs that one, without opening GitHub, for up to an hour.".into(),
                    m.fg_muted,
                )
                .key("settings/server-apps/failed/kept")
            });
            stopped(kind, setup, e, kept, None, k)
        }
        Step::Unchecked { on, error } => {
            let on = on.as_str();
            let risk = body(
                format!(
                    "That install may have put an App on {on}. Set up anyway creates a new one on {host} without checking. If the older App is there, it keeps running and {}: delete it on GitHub.",
                    kind.replaced_capability()
                ),
                m.warning,
            )
            .key("settings/server-apps/unchecked/risk");
            let anyway = (kind == AppKind::Merge).then(|| {
                small("Set up anyway", ButtonVariant::Neutral)
                    .on_press(|s: &mut State| s.merge_apps.set_up_anyway())
            });
            stopped(kind, setup, error, Some(risk), anyway, k)
        }
    }
}

fn stopped(
    kind: AppKind,
    setup: &Setup,
    error: &str,
    more: Option<El>,
    anyway: Option<Button>,
    k: &Kit,
) -> El {
    let (owner, host) = (setup.owner.clone(), setup.host.clone());
    let mut buttons = vec![
        small("Try again", ButtonVariant::Neutral)
            .on_press(move |s: &mut State| start_setup(s, kind, owner.clone(), host.clone()))
            .build(k)
            .key("settings/server-apps/retry"),
    ];
    buttons.extend(anyway.map(|b| b.build(k).key("settings/server-apps/anyway")));
    buttons.push(
        small("Close", ButtonVariant::Ghost)
            .on_press(move |s: &mut State| cancel_setup(s, kind))
            .build(k)
            .key("settings/server-apps/close"),
    );
    step_block(
        "failed",
        "Setup stopped".into(),
        col()
            .w_full()
            .gap(2.0)
            .child(body(error.to_owned(), colors().danger).key("settings/server-apps/failed/error"))
            .children(more),
        buttons,
    )
}

fn confirm_remove(s: &State, kind: AppKind, app: &AppName, k: &Kit, layer: &mut Vec<El>) {
    let list = match kind {
        AppKind::Merge => &s.merge_apps.list,
        AppKind::ApiBot => &s.api_apps.list,
    };
    let Some(a) = list.iter().find(|a| &a.app == app) else {
        return;
    };
    let target = app.clone();
    ui::confirm_dialog(
        "settings/server-apps/confirm-remove",
        format!("Stop and remove {app}?"),
        "Stop and remove",
        ui::ConfirmTone::Danger,
    )
    .description(format!(
        "Slice pauses it, stops its service on {} and moves its folder there aside, key included. {} {}",
        a.host.as_str(),
        kind.remove_effect(),
        delete_on_github(app)
    ))
    .enabled(!any_busy(s))
    .on_confirm(move |s: &mut State| remove(s, kind, &target))
    .build(
        |s: &mut State| s.settings_ui.server_apps.confirm_remove = None,
        k,
        layer,
    );
}

pub(crate) fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    if let Some((kind, app)) = &s.settings_ui.server_apps.confirm_remove {
        confirm_remove(s, *kind, app, k, layer);
    }
    let active_setup = [
        s.merge_apps
            .setup
            .as_ref()
            .map(|setup| (AppKind::Merge, setup)),
        s.api_apps
            .setup
            .as_ref()
            .map(|setup| (AppKind::ApiBot, setup)),
    ]
    .into_iter()
    .flatten()
    .max_by_key(|(kind, setup)| {
        (
            setup_running(setup),
            *kind == s.settings_ui.server_apps.setup_kind,
            *kind == AppKind::Merge,
        )
    });
    let setup = match active_setup {
        Some((kind, setup)) => vec![step(s, kind, setup, k)],
        None => form(s, k),
    };
    col()
        .key("settings/server-apps")
        .w_full()
        .gap(28.0)
        .on_mount(|s: &mut State, _: &mut Tx| opened(s))
        .child(page_title(
            "Server Apps",
            "Self-hosted GitHub Apps on your own server — least-privilege services sharing one slice-app binary and upgrade.",
        ))
        .child(list(s, k))
        .children(secrets_section(s, k))
        .child(group("settings/server-apps/setup", "Set up an App", setup))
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
    super::open_server_apps(s, AppKind::Merge);
    prefill(s);
}

/// No server Apps set up yet, with the form ready to fill.
pub fn scene_empty(s: &mut State) {
    s.settings_ui.server_apps = ServerAppsUi {
        owner: TextEdit::new("acme"),
        host: TextEdit::new("devbox"),
        ..ServerAppsUi::default()
    };
    open(s);
}

/// One server (`devbox`) running both Merge App and API Bot App, plus saved API Bot secrets.
pub fn scene_multi_app(s: &mut State) {
    let m = app("acme", "slice-merge-acme", 101, "devbox");
    let a = app("acme", "slice-api-acme", 202, "devbox");
    let mut api_st = status(&a);
    api_st.interval_secs = 6 * 3600;
    api_st.last_poll = Some(api_st.now - 840);
    s.merge_apps.status.insert(m.app.clone(), read(status(&m)));
    s.merge_apps.list = vec![m];
    s.api_apps.status.insert(a.app.clone(), read(api_st));
    s.api_apps
        .secrets
        .insert(a.app.clone(), read(vec!["STRIPE_DOCS_TOKEN".into()]));
    s.api_apps.list = vec![a];
    s.settings_ui.server_apps = ServerAppsUi {
        owner: TextEdit::new("acme"),
        host: TextEdit::new("devbox"),
        ..ServerAppsUi::default()
    };
    open(s);
}

/// Three merge Apps across servers: one healthy, one stopped, one paused.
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
    s.settings_ui.server_apps = ServerAppsUi {
        owner: TextEdit::new("kk"),
        host: TextEdit::new("devbox"),
        ..ServerAppsUi::default()
    };
    open(s);
}

/// API Bot tab pre-selected in the Set up form.
pub fn scene_api_bot(s: &mut State) {
    scene_empty(s);
    super::open_server_apps(s, AppKind::ApiBot);
}

/// Checking the server before GitHub's page opens.
pub fn scene_preparing(s: &mut State) {
    scene_empty(s);
    s.merge_apps.setup = Some(Setup {
        owner: "acme".into(),
        host: Host::parse("devbox").unwrap(),
        step: Step::Preparing,
    });
}

/// Waiting for GitHub to finish creating the App in the browser.
pub fn scene_creating(s: &mut State) {
    scene_empty(s);
    s.merge_apps.setup = Some(Setup {
        owner: "acme".into(),
        host: Host::parse("devbox").unwrap(),
        step: Step::Creating {
            url: "http://127.0.0.1:4242/start".into(),
        },
    });
}

/// Copying slice-app to the server and starting its service.
pub fn scene_deploying(s: &mut State) {
    scene_empty(s);
    s.merge_apps.setup = Some(Setup {
        owner: "acme".into(),
        host: Host::parse("devbox").unwrap(),
        step: Step::Deploying,
    });
}

/// The App is installed and running; next is choosing its repositories on GitHub.
pub fn scene_done(s: &mut State) {
    scene_empty(s);
    let set_up = app("acme", "slice-merge-acme", 202, "devbox");
    let st = status(&set_up);
    s.merge_apps.status.insert(set_up.app.clone(), read(st.clone()));
    s.merge_apps.list = vec![set_up.clone()];
    s.merge_apps.setup = Some(Setup {
        owner: "acme".into(),
        host: set_up.host.clone(),
        step: Step::Done {
            set_up,
            status: Box::new(st),
        },
    });
}

/// GitHub created the App and the server saved its key, then its service wouldn't start.
pub fn scene_unfinished(s: &mut State) {
    scene_empty(s);
    let set_up = app("acme", "slice-merge-acme", 202, "devbox");
    let mut st = status(&set_up);
    st.service = Service::Stopped;
    s.merge_apps.list = vec![set_up.clone()];
    s.merge_apps.status.insert(set_up.app.clone(), read(st));
    s.merge_apps.setup = Some(Setup {
        owner: "acme".into(),
        host: set_up.host.clone(),
        step: Step::Unfinished {
            set_up,
            error: "The merge App on devbox said: systemctl --user restart failed: Failed to connect to bus.".into(),
            key_saved: true,
        },
    });
}

/// GitHub created the App, then the install stopped before the key reached the server.
pub fn scene_unfinished_lost(s: &mut State) {
    scene_empty(s);
    let live = app("acme", "slice-merge-acme", 202, "devbox");
    let lost = app("acme", "slice-merge-acme-2", 203, "devbox");
    s.merge_apps.status.insert(live.app.clone(), read(status(&live)));
    s.merge_apps.status.insert(
        lost.app.clone(),
        Reading::Failed("The merge App isn't installed on devbox.".into()),
    );
    s.merge_apps.list = vec![live, lost.clone()];
    s.merge_apps.setup = Some(Setup {
        owner: "acme".into(),
        host: lost.host.clone(),
        step: Step::Unfinished {
            set_up: lost,
            error: "The merge App on devbox said: No space left on device.".into(),
            key_saved: false,
        },
    });
}

/// Setup stopped after GitHub created the App while the code is still usable.
pub fn scene_failed_kept(s: &mut State) {
    scene_failed(s);
    s.merge_apps.keep_code_for_scene("acme", None);
}

/// A replaced App waiting to be stopped and removed beside its replacement.
pub fn scene_replaced(s: &mut State) {
    let mut old = app("kk", "slice-merge-kk", 101, "devbox");
    let new = app("kk", "slice-merge-kk-2", 102, "devbox");
    old.replaced_by = Some(new.app.clone());
    let apps = &mut s.merge_apps;
    apps.status.insert(old.app.clone(), read(status(&old)));
    apps.status.insert(new.app.clone(), read(status(&new)));
    apps.list = vec![old, new];
    open(s);
}

/// The confirmation dialog for stopping and removing a replaced App.
pub fn scene_replaced_confirm(s: &mut State) {
    scene_replaced(s);
    s.settings_ui.server_apps.confirm_remove =
        Some((AppKind::Merge, s.merge_apps.list[0].app.clone()));
}

/// The note after Stop and remove took the replaced App off its server.
pub fn scene_removed(s: &mut State) {
    scene_replaced(s);
    let old = s.merge_apps.list.remove(0);
    s.merge_apps.removed = Some(old);
}

/// An App running the same version as Slice: no Upgrade button.
pub fn scene_current(s: &mut State) {
    scene_empty(s);
    let kk = app("kk", "slice-merge-kk", 101, "devbox");
    s.merge_apps.status.insert(kk.app.clone(), read(status(&kk)));
    s.merge_apps.list = vec![kk];
}

/// A server running an older build than Slice: gold build line and one server-level Upgrade button.
pub fn scene_upgrade(s: &mut State) {
    let kk = app("kk", "slice-merge-kk", 101, "devbox");
    let mut old = status(&kk);
    old.version = "0.0.9".into();
    old.build = Some(slice_core::merge_app::Build {
        number: 412,
        sha: "abc1234".into(),
    });
    s.merge_apps.status.insert(kk.app.clone(), read(old));
    s.merge_apps.list = vec![kk];
    open(s);
}

/// While the server upgrade runs: Upgrading… on the server header, Set up again and Create on GitHub disabled.
pub fn scene_upgrading(s: &mut State) {
    scene_upgrade(s);
    s.merge_apps.upgrading = Some(s.merge_apps.list[0].app.clone());
}

/// After an upgrade failed: the error sits in coral under the server header.
pub fn scene_upgrade_failed(s: &mut State) {
    scene_upgrade(s);
    let app = s.merge_apps.list[0].app.clone();
    s.merge_apps.upgrade_error = Some((
        app,
        "The upload of the merge App to devbox was cut off, so Slice didn't install it. Try again."
            .into(),
    ));
}

/// Setup stopped with a server error.
pub fn scene_failed(s: &mut State) {
    scene_empty(s);
    s.merge_apps.setup = Some(Setup {
        owner: "acme".into(),
        host: Host::parse("devbox").unwrap(),
        step: Step::Failed(
            "Slice can't find the host devbox. Check the name or your SSH config.".into(),
        ),
    });
}

/// An earlier install's answer was lost and that server can't be asked now.
pub fn scene_unchecked(s: &mut State) {
    scene_empty(s);
    s.merge_apps.setup = Some(Setup {
        owner: "acme".into(),
        host: Host::parse("devbox").unwrap(),
        step: Step::Unchecked {
            on: Host::parse("build-01").unwrap(),
            error: "Slice has to check build-01 first, where the last install's answer was lost: Slice can't reach build-01.".into(),
        },
    });
}
