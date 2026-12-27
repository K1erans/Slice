//! The Open remote tab of the Add repository dialog: a remote from the dropdown, then Open one
//! of its repositories, or Clone or Create one in a folder on it, over SSH. Without a remote it
//! is the Add remote form.

use rune::{El, Icon, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{
    Field, IconButton, IconButtonVariant, Kit, SegmentedControl, Select, SelectAppearance,
    SelectOption, TextInput,
};
use slice_core::find::{self, Listing};
use std::path::{Path, PathBuf};

use super::{
    AddRepoUi, AddTab, clone_url, create_form, create_name, join, parse_url, submit, url_error, valid_name,
};
use crate::icons;
use crate::local::{self, Location, Open};
use crate::remote::Host;
use crate::remotes::{self, Look};
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;

/// What the remote tab does on the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RemoteMode {
    #[default]
    Open,
    Clone,
    Create,
}

impl RemoteMode {
    const ALL: [RemoteMode; 3] = [RemoteMode::Open, RemoteMode::Clone, RemoteMode::Create];
    fn label(self) -> &'static str {
        match self {
            RemoteMode::Open => "Open",
            RemoteMode::Clone => "Clone",
            RemoteMode::Create => "Create",
        }
    }
    /// The field that takes focus when this choice is picked.
    fn first_field(self) -> &'static str {
        match self {
            RemoteMode::Open => "add-repo/remote-path",
            RemoteMode::Clone => "add-repo/remote-url",
            RemoteMode::Create => "add-repo/name",
        }
    }
}

/// The most rows the list of repositories draws; the filter reaches the others.
const ROWS: usize = 100;
const SELECT: &str = "add-repo/remote-host";
/// The dropdown's last item. A host can't contain a space, so this is never one.
const ADD: &str = "add remote";

/// Looks at the chosen remote's repositories, once each time the dialog opens or it is chosen.
pub(super) fn look(s: &mut State, tx: &mut Tx) {
    let ui = &s.add_repo_ui;
    if !ui.open || ui.tab != AddTab::Remote || ui.remote != RemoteMode::Open || ui.host == ui.looked {
        return;
    }
    s.add_repo_ui.looked = s.add_repo_ui.host.clone();
    if let Some(host) = s.add_repo_ui.host.clone() {
        remotes::look(s, &host, tx);
    }
}

fn look_again(s: &mut State, tx: &mut Tx) {
    if let Some(host) = s.add_repo_ui.host.clone() {
        remotes::look(s, &host, tx);
    }
}

fn seen(s: &State) -> Option<&Look> {
    remotes::seen(s, s.add_repo_ui.host.as_ref()?)
}

/// Whether the Add remote form shows: asked for, or there is no remote to choose.
fn adding(ui: &AddRepoUi) -> bool {
    ui.adding || ui.host.is_none()
}

/// The field to start in.
pub(super) fn first_field(ui: &AddRepoUi) -> &'static str {
    if adding(ui) { "add-repo/host" } else { ui.remote.first_field() }
}

fn choose(s: &mut State, id: &str, tx: &mut Tx) {
    s.local.error = None;
    let ui = &mut s.add_repo_ui;
    ui.remote_open = false;
    ui.adding = id == ADD;
    if ui.adding {
        remotes::clear_new(s);
        return tx.focus("add-repo/host", false);
    }
    let Ok(host) = Host::parse(id) else { return };
    if ui.host.as_ref() != Some(&host) {
        ui.host = Some(host);
        ui.remote_path = TextEdit::default();
        ui.picked = None;
        // Looks again even at one already seen: it may have changed.
        ui.looked = None;
    }
}

/// Adds the typed remote and shows its repositories.
fn add_remote(s: &mut State, tx: &mut Tx) {
    if let Some(host) = remotes::add(s, tx) {
        let ui = &mut s.add_repo_ui;
        ui.adding = false;
        ui.looked = Some(host.clone());
        ui.host = Some(host);
        ui.remote_path = TextEdit::default();
        ui.picked = None;
        tx.focus("add-repo/remote-path", false);
    }
}

/// Why `typed` can't be a path on the host (`empty` when it's blank after a submit). The path
/// is the host's, so `~` would expand on the wrong computer: only absolute paths are accepted.
fn host_path_error(typed: &str, checked: bool, empty: &'static str) -> Option<&'static str> {
    let t = typed.trim();
    if t.is_empty() {
        return checked.then_some(empty);
    }
    if t.starts_with('~') {
        Some("Enter the full path. Slice doesn't expand “~” on the host.")
    } else if !Path::new(t).is_absolute() {
        Some("Enter an absolute path that starts with “/”.")
    } else {
        None
    }
}

/// The path to open: the picked repository's, or a full one that was typed.
fn open_path(ui: &AddRepoUi) -> Option<PathBuf> {
    ui.picked.clone().or_else(|| {
        let typed = ui.remote_path.text.trim().trim_end_matches('/');
        typed.starts_with('/').then(|| typed.into())
    })
}

fn remote_dir_error(ui: &AddRepoUi) -> Option<&'static str> {
    host_path_error(
        &ui.remote_dir.text,
        ui.remote_checked,
        "Enter a folder on the host.",
    )
}

/// Why the typed URL can't be cloned on the host. Git there would read `~` as a folder name.
fn remote_url_error(ui: &AddRepoUi) -> Option<&'static str> {
    let t = ui.url.text.trim();
    if t.is_empty() {
        ui.remote_checked.then_some("Enter the repository URL.")
    } else if t.starts_with('~') {
        Some("Enter the full path. Slice doesn't expand “~” on the host.")
    } else if let Some(e) = url_error(ui) {
        Some(e)
    } else if !parse_url(t).is_some_and(|(_, name)| valid_name(&name)) {
        Some("Check the repository name in the URL.")
    } else {
        None
    }
}

fn name_error(ui: &AddRepoUi) -> Option<&'static str> {
    let name = create_name(ui);
    if name.is_empty() {
        ui.remote_checked
            .then_some("Enter a name for the repository.")
    } else {
        (!valid_name(&name)).then_some("Choose a single folder name.")
    }
}

/// The new repository's name: the URL's for Clone, the typed one for Create.
fn new_name(ui: &AddRepoUi) -> Option<String> {
    match ui.remote {
        RemoteMode::Open => None,
        RemoteMode::Clone => parse_url(&ui.url.text).map(|(_, name)| name),
        RemoteMode::Create => Some(create_name(ui)).filter(|n| !n.is_empty()),
    }
}

/// The primary button: (label, enabled). For Clone and Create it enables once anything is
/// typed, so a submit can say what's missing.
pub(super) fn primary(s: &State) -> (String, bool) {
    let ui = &s.add_repo_ui;
    let typed = |e: &TextEdit| !e.text.trim().is_empty();
    if adding(ui) {
        return ("Add remote".into(), typed(&s.remotes.new));
    }
    match ui.remote {
        RemoteMode::Open => {
            let path = open_path(ui).is_some();
            let failed = seen(s).is_some_and(|l| !l.running() && matches!(l.answer, Some(Err(_))));
            if failed && !path {
                ("Try again".into(), true)
            } else {
                ("Add repository".into(), path)
            }
        }
        RemoteMode::Clone => ("Clone".into(), typed(&ui.url) || typed(&ui.remote_dir)),
        RemoteMode::Create => (
            "Create repository".into(),
            typed(&ui.name) || typed(&ui.remote_dir),
        ),
    }
}

/// The footer preview: `host:<destination>` for Clone and Create, once the host, the folder
/// and the name are ones a submit would use.
pub(super) fn preview(ui: &AddRepoUi) -> Option<String> {
    let host = ui.host.as_ref().filter(|_| !ui.adding)?;
    let name = new_name(ui)?;
    let name_error = match ui.remote {
        RemoteMode::Clone => remote_url_error(ui),
        _ => name_error(ui),
    };
    let dir = ui.remote_dir.text.trim();
    (!dir.is_empty() && remote_dir_error(ui).is_none() && name_error.is_none())
        .then(|| format!("{}:{}", host.as_str(), join(dir, &name)))
}

/// The title and stage while the host works.
pub(super) fn opening(ui: &AddRepoUi) -> (String, Option<String>) {
    let host = ui.host.as_ref().map_or("", Host::as_str);
    let name = new_name(ui).unwrap_or_default();
    match ui.remote {
        RemoteMode::Open => {
            let name = open_path(ui).map(|p| folder(&p)).unwrap_or_default();
            (
                format!("Opening {name}"),
                Some(format!("Connecting to {host}…")),
            )
        }
        RemoteMode::Clone => (format!("Cloning {name} on {host}…"), None),
        RemoteMode::Create => (format!("Creating {name} on {host}…"), None),
    }
}

/// What to open on the host, or `None` when a field says what's wrong.
fn source(s: &State) -> Option<Open> {
    let ui = &s.add_repo_ui;
    let dir = || {
        remote_dir_error(ui)
            .is_none()
            .then(|| PathBuf::from(ui.remote_dir.text.trim()))
    };
    match ui.remote {
        RemoteMode::Open => open_path(ui).map(Open::Existing),
        RemoteMode::Clone => {
            let dir = dir();
            let name = new_name(ui).filter(|_| remote_url_error(ui).is_none())?;
            Some(Open::Clone {
                url: clone_url(&ui.url.text),
                dest: dir?.join(name),
            })
        }
        RemoteMode::Create => {
            let dir = dir();
            name_error(ui).is_none().then_some(())?;
            super::create_source(s, dir?).ok()
        }
    }
}

/// Adds the typed remote, or opens, clones or creates on the chosen one. Shows what's wrong
/// and starts nothing otherwise.
pub(super) fn submit_remote(s: &mut State, tx: &mut Tx) {
    if adding(&s.add_repo_ui) {
        return add_remote(s, tx);
    }
    s.add_repo_ui.remote_checked = true;
    match (s.add_repo_ui.host.clone(), source(s)) {
        (Some(host), Some(source)) => local::open_remote(s, host, source, tx),
        (_, None) if s.add_repo_ui.remote == RemoteMode::Open => look_again(s, tx),
        _ => {}
    }
}

/// A path's last folder, or all of it when it has none.
fn folder(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// A text field on the remote tab.
fn input(
    edit: &TextEdit,
    label: &str,
    placeholder: &str,
    icon: &'static Icon,
    error: Option<&str>,
    field: fn(&mut State) -> &mut TextEdit,
) -> TextInput {
    TextInput::new(edit)
        .label(label)
        .placeholder(placeholder)
        .leading_icon(icon)
        .text_style(ty::LABEL_MONO)
        .height(size::ROW_H)
        .width(None)
        .invalid(error.is_some())
        .on_edit(field)
        .on_submit(submit)
}

/// A host folder field: "Folder on the host" for Clone, "Location on the host" for Create.
fn dir_field(ui: &AddRepoUi, k: &Kit, label: &str) -> El {
    let err = remote_dir_error(ui);
    Field::new()
        .label(label)
        .control(
            input(
                &ui.remote_dir,
                label,
                "/home/you/code",
                &icons::FOLDER_OPEN,
                err,
                |s| &mut s.add_repo_ui.remote_dir,
            )
            .build(k)
            .key("add-repo/remote-dir"),
        )
        .error_opt(err)
        .build(k)
}

pub(super) fn remote_tab(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let ui = &s.add_repo_ui;
    let hosts = remotes::all(s);
    let current = ui.host.as_ref().map(Host::as_str);
    let mut options: Vec<_> = hosts
        .iter()
        .map(|h| SelectOption::new(h.as_str(), h.as_str()))
        .collect();
    options.push(SelectOption::new(ADD, "Add remote…"));
    let select = Select::options(SELECT, &options)
        .current(if ui.adding { Some(ADD) } else { current })
        .label("Remote")
        .appearance(SelectAppearance::Field)
        .icon(&icons::SERVER)
        .fill()
        .match_trigger_width()
        .open(ui.remote_open)
        .on_toggle(|s: &mut State| s.add_repo_ui.remote_open = !s.add_repo_ui.remote_open)
        .on_close(|s: &mut State| s.add_repo_ui.remote_open = false)
        .on_choose(choose)
        .build(k, layer);
    let tab = col().key("add-repo/remote").w_full().gap(16.0);
    if adding(ui) {
        return tab
            .children((!hosts.is_empty()).then_some(select))
            .child(new_form(s, k));
    }
    let modes = SegmentedControl::new(
        &RemoteMode::ALL.map(RemoteMode::label),
        RemoteMode::ALL.iter().position(|m| *m == ui.remote),
    )
    .label("On the host")
    .fit()
    .on_pick(|s: &mut State, i: usize, tx: &mut Tx| {
        let mode = RemoteMode::ALL[i];
        s.add_repo_ui.remote = mode;
        s.add_repo_ui.remote_checked = false;
        s.local.error = None;
        tx.focus(mode.first_field(), false);
    })
    .build(k)
    .key("add-repo/remote-modes");
    let body = match ui.remote {
        RemoteMode::Open => open_body(s, k),
        RemoteMode::Clone => clone_body(s, k),
        RemoteMode::Create => create_form(
            s,
            k,
            layer,
            name_error(ui),
            dir_field(ui, k, "Location on the host"),
        ),
    };
    let head = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(col().grow(1.0).shrink().min_w(0.0).child(select))
        .child(modes);
    tab.child(head).child(if ui.remote == RemoteMode::Open {
        // The list scrolls in its own box, so the field above it stays in view.
        body.grow(1.0).min_h(0.0)
    } else {
        // Create is taller than the fixed dialog: its fields scroll.
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(body.w_full())
    })
}

/// The Add remote form: one host.
fn new_form(s: &State, k: &Kit) -> El {
    let error = remotes::new_error(s);
    let host = Field::new()
        .label("Host")
        .control(
            input(
                &s.remotes.new,
                "Host",
                "devbox or user@devbox",
                &icons::SERVER,
                error.as_deref(),
                |s| &mut s.remotes.new,
            )
            .build(k)
            .key("add-repo/host"),
        )
        .error_opt(error)
        .build(k);
    col()
        .key("add-repo/remote-new")
        .w_full()
        .gap(16.0)
        .child(host)
        .child(
            text("Slice connects over SSH and lists the repositories there. Any host in your SSH configuration works, including Tailscale names and Cloudflare Tunnel hosts that use a ProxyCommand.")
                .key("add-repo/remote-hint")
                .font(ty::META)
                .color(colors().fg_muted)
                .wrap(),
        )
        .child(
            text("Manage your remotes in Settings → Remotes.")
                .font(ty::META)
                .color(colors().fg_muted),
        )
}

fn clone_body(s: &State, k: &Kit) -> El {
    let ui = &s.add_repo_ui;
    let err = remote_url_error(ui);
    let url = Field::new()
        .label("Repository URL")
        .control(
            input(
                &ui.url,
                "Repository URL",
                "https://github.com/owner/repo or owner/repo",
                &icons::LINK,
                err,
                |s| &mut s.add_repo_ui.url,
            )
            .build(k)
            .key("add-repo/remote-url"),
        )
        .error_opt(err)
        .build(k);
    let connected = s
        .accounts
        .connected(crate::accounts::Provider::GitHub)
        .is_some();
    col()
        .key("add-repo/remote-clone")
        .w_full()
        .gap(16.0)
        .child(url)
        .child(dir_field(ui, k, "Folder on the host"))
        .child(
            text("The host clones with its own Git credentials.")
                .font(ty::META)
                .color(colors().fg_muted),
        )
        .children(connected.then(|| crate::views::welcome::github_repositories(s, k)))
}

/// Open: the remote's repositories to pick from, or a full path typed above them.
fn open_body(s: &State, k: &Kit) -> El {
    let m = colors();
    let ui = &s.add_repo_ui;
    let look = seen(s);
    let running = look.is_none_or(Look::running);
    let field = TextInput::new(&ui.remote_path)
        .label("Filter repositories or enter a path")
        .placeholder("Filter, or enter a full path")
        .leading_icon(&icons::SEARCH)
        .width(None)
        .on_edit(|s: &mut State| &mut s.add_repo_ui.remote_path)
        .on_change(|s: &mut State, _: &mut Tx| s.add_repo_ui.picked = None)
        .on_submit(submit)
        .build(k)
        .key("add-repo/remote-path");
    let refresh = IconButton::new(&icons::REFRESH_CW)
        .variant(IconButtonVariant::GhostMuted)
        .label("Look again")
        .disabled(running)
        .on_press(look_again)
        .build(k)
        .key("add-repo/remote-refresh");
    let field = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(col().grow(1.0).min_w(0.0).child(field))
        .child(refresh);
    let note = |t: &str| {
        text(t.to_owned())
            .font(ty::LABEL)
            .color(m.fg_muted)
            .align(rune::Align::Center)
            .wrap()
    };
    let centred = |key: &str, child: El| {
        col()
            .key(key.to_owned())
            .w_full()
            .grow(1.0)
            .center()
            .px(24.0)
            .gap(12.0)
            .child(child)
    };
    let host = ui.host.as_ref().map_or("", Host::as_str);
    let mut more = None;
    let content = match look.and_then(|l| l.answer.as_ref()) {
        // A failure gives way to the try that follows it; a list stays until the new one.
        Some(Err(e)) if !running => centred(
            "add-repo/remote-failed",
            note(e).color(m.danger),
        ),
        None | Some(Err(_)) => centred(
            "add-repo/remote-looking",
            note(&format!("Looking for repositories on {host}…")),
        ),
        Some(Ok(l)) if l.repos.is_empty() => centred(
            "add-repo/remote-none",
            note(if l.partial {
                "Slice ran out of time before it found a repository. Enter a full path to open one."
            } else {
                "No repositories in the home folder. Enter a full path to open one from somewhere else."
            }),
        ),
        Some(Ok(l)) => {
            let (list, note) = found_list(s, l, k);
            more = note;
            list
        }
    };
    col()
        .key("add-repo/remote-open")
        .w_full()
        .gap(8.0)
        .child(field)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(88.0)
                .radius(size::RADIUS_LG)
                .border(1.0, m.border)
                .padding(4.0)
                .scroll(ScrollSpec::default())
                .child(content),
        )
        .children(more.map(|t| {
            text(t)
                .key("add-repo/remote-more")
                .font(ty::META)
                .color(m.fg_muted)
        }))
}

/// The repositories that match the field, and a line for those the list leaves out.
fn found_list(s: &State, listing: &Listing, k: &Kit) -> (El, Option<String>) {
    let m = colors();
    let ui = &s.add_repo_ui;
    let q = ui.remote_path.text.trim().to_lowercase();
    let matches: Vec<_> = listing
        .repos
        .iter()
        .enumerate()
        .filter(|(_, r)| r.path.to_string_lossy().to_lowercase().contains(&q))
        .collect();
    let mut list = ui::pages_listbox("add-repo/remote-found", "Repositories on the remote")
        .w_full()
        .gap(2.0);
    for (i, repo) in matches.iter().take(ROWS) {
        let path = repo.path.to_string_lossy().into_owned();
        let added = s.local.paths.values().any(|l| {
            matches!(l, Location::Remote { host, path } if Some(host) == ui.host.as_ref() && *path == repo.path)
        });
        let quiet = |t: &str| text(t.to_owned()).font(ty::META).color(m.fg_muted);
        let picked = repo.path.clone();
        let row_el = row()
            .key(format!("add-repo/remote-found/{i}"))
            .label(path.clone())
            .w_full()
            .h(44.0)
            .px(8.0)
            .gap(12.0)
            .center_y()
            .child(ui::icon(&icons::FOLDER_GIT_2, m.fg_muted))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(text(folder(&repo.path)).font(ty::LABEL_MEDIUM).color(m.fg).truncate())
                    .child(quiet(&path).truncate()),
            )
            .children((!repo.branch.is_empty()).then(|| {
                row()
                    .max_w(180.0)
                    .gap(4.0)
                    .center_y()
                    .child(ui::icon(&icons::GIT_BRANCH, m.fg_muted))
                    .child(quiet(&repo.branch).shrink().min_w(0.0).truncate())
            }))
            .children(added.then(|| quiet("Added")))
            .on_press(move |s: &mut State| {
                s.local.error = None;
                s.add_repo_ui.picked = Some(picked.clone());
            });
        let selected = open_path(ui).as_ref() == Some(&repo.path);
        list = list.child(ui::pages_list_option(row_el, k, selected));
    }
    if matches.is_empty() {
        let none = if q.starts_with('/') {
            "Not in the list. Add repository opens this path."
        } else {
            "No repositories match."
        };
        list = list.child(
            row()
                .key("add-repo/remote-found/empty")
                .w_full()
                .h(44.0)
                .center()
                .child(text(none).font(ty::LABEL).color(m.fg_muted)),
        );
    }
    let more = if matches.len() > ROWS {
        Some(format!("Showing {ROWS} of {}. Filter to see the rest.", matches.len()))
    } else {
        listing
            .partial
            .then(|| "There may be more on this remote. Enter a full path to open one.".to_owned())
    };
    (list, more)
}

// ---------------------------------------------------------------------------
// Scenes

/// The dialog on the remote `devbox`, whose look gave `answer` (`None`: still looking).
fn scene(s: &mut State, answer: Option<Result<Listing, String>>) {
    let host = Host::parse("devbox").expect("valid host");
    s.settings.remotes = vec![host.clone(), Host::parse("studio").expect("valid host")];
    remotes::stage(s, &host, answer);
    super::scene_open(s, AddTab::Remote);
    s.add_repo_ui.looked = Some(host);
}

pub fn scene_new(s: &mut State) {
    super::scene_open(s, AddTab::Remote);
}

pub fn scene_looking(s: &mut State) {
    scene(s, None);
}

pub(crate) fn sample_listing() -> Listing {
    let repos = [
        ("/home/kk/code/payments-api", "feat/ledger-retries"),
        ("/home/kk/code/mobile-app", "main"),
        ("/home/kk/code/infra/terraform", "staging"),
        ("/home/kk/dotfiles", "main"),
        ("/home/kk/code/website", ""),
        ("/home/kk/code/rune-playground", "main"),
        ("/home/kk/src/advent-of-code", "2026"),
    ]
    .map(|(path, branch)| find::Found {
        path: path.into(),
        branch: branch.into(),
    });
    Listing {
        repos: repos.into(),
        partial: false,
    }
}

pub fn scene_found(s: &mut State) {
    scene(s, Some(Ok(sample_listing())));
    s.add_repo_ui.picked = Some("/home/kk/code/mobile-app".into());
}

pub fn scene_dropdown(s: &mut State) {
    scene_found(s);
    s.add_repo_ui.remote_open = true;
}

pub fn scene_none(s: &mut State) {
    scene(s, Some(Ok(Listing::default())));
}

pub fn scene_failed(s: &mut State) {
    let error = "Slice can't reach devbox. Check that it's on and that ssh devbox works in Terminal.";
    scene(s, Some(Err(error.into())));
}

#[cfg(test)]
mod tests {
    use rune::{Runtime, TextEdit};

    use super::super::AddTab;
    use super::super::tests::{app, run};
    use super::RemoteMode;
    use crate::local::Location;
    use crate::remote::Host;
    use crate::state::*;

    fn shows(rt: &Runtime<State>, label: &str) -> bool {
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref() == Some(label))
    }

    /// The Add repository dialog on its Open remote tab, opened through the sidebar picker.
    fn remote_tab(rt: &mut Runtime<State>) {
        rt.update(|s, _| s.settings.remotes = vec![host("devbox")]);
        open_tab(rt);
        assert_eq!(rt.state.add_repo_ui.host, Some(host("devbox")));
    }

    fn host(name: &str) -> Host {
        Host::parse(name).unwrap()
    }

    fn open_tab(rt: &mut Runtime<State>) {
        rt.click("sidebar/repo");
        run(rt, 0.2);
        rt.click("add-repo/from-picker");
        run(rt, 0.2);
        rt.click(&format!("segments/#0/segment{}", AddTab::Remote.index()));
        run(rt, 0.2);
        assert_eq!(rt.state.add_repo_ui.tab, AddTab::Remote);
    }

    fn type_remote(rt: &mut Runtime<State>, name: &str, path: &str) {
        rt.update(|s, _| {
            s.add_repo_ui.host = Some(host(name));
            s.add_repo_ui.remote_path = TextEdit::new(path);
        });
        run(rt, 0.1);
    }

    /// Picks Open, Clone or Create on the remote tab.
    fn pick(rt: &mut Runtime<State>, mode: RemoteMode) {
        let i = RemoteMode::ALL.iter().position(|m| *m == mode).unwrap();
        rt.click(&format!("add-repo/remote-modes/segment{i}"));
        run(rt, 0.2);
        assert_eq!(rt.state.add_repo_ui.remote, mode);
    }

    #[test]
    fn the_remote_tab_shows_host_open_clone_and_create_and_no_planned_actions() {
        let mut rt = app();
        remote_tab(&mut rt);
        for key in ["add-repo/remote-modes", "add-repo/remote-path"] {
            assert!(rt.find(key).is_some(), "missing {key}");
        }
        assert!(shows(&rt, "devbox") && rt.find("add-repo/host").is_none());
        assert!(!shows(&rt, "Coming later") && !shows(&rt, "Clone on a repository host"));
        pick(&mut rt, RemoteMode::Clone);
        for key in [
            "add-repo/remote-url",
            "add-repo/remote-dir",
        ] {
            assert!(rt.find(key).is_some(), "Clone: missing {key}");
        }
        assert!(shows(&rt, "Folder on the host") && rt.find("add-repo/remote-path").is_none());
        pick(&mut rt, RemoteMode::Create);
        for key in [
            "add-repo/name",
            "add-repo/description",
            "add-repo/remote-dir",
            "add-repo/readme",
            "add-repo/gitignore-trigger",
            "add-repo/license-trigger",
        ] {
            assert!(rt.find(key).is_some(), "Create: missing {key}");
        }
        assert!(shows(&rt, "Location on the host"));
        assert_eq!(
            rt.state.add_repo_ui.tab,
            AddTab::Remote,
            "still the remote tab"
        );
    }

    /// Fills Clone or Create, submits, and checks `error` shows and nothing started.
    fn refused(rt: &mut Runtime<State>, what: &str, error: &str) {
        rt.click("add-repo/submit");
        run(rt, 0.2);
        assert!(shows(rt, error), "{what} shows {error:?}");
        assert!(
            !rt.state.local.busy() && !rt.state.local.opening,
            "{what} starts nothing"
        );
        assert!(rt.state.add_repo_ui.open && rt.state.add_repo_ui.tab == AddTab::Remote);
    }

    #[test]
    fn clone_and_create_say_what_is_wrong_and_start_nothing() {
        let mut rt = app();
        let active = rt.state.active_repo;
        remote_tab(&mut rt);
        pick(&mut rt, RemoteMode::Clone);
        let unsafe_url = "Use HTTPS or SSH without passwords, query strings or fragments.";
        for (url, dir, error) in [
            ("", "/srv", "Enter the repository URL."),
            ("acme/app", "", "Enter a folder on the host."),
            (
                "acme/app",
                "srv",
                "Enter an absolute path that starts with “/”.",
            ),
            (
                "acme/app",
                "~/src",
                "Enter the full path. Slice doesn't expand “~” on the host.",
            ),
            ("https://me:pw@github.com/acme/app", "/srv", unsafe_url),
            ("-oProxyCommand=touch/x", "/srv", unsafe_url),
            ("https://github.com/acme/app?x=1", "/srv", unsafe_url),
            (
                "~/app.git",
                "/srv",
                "Enter the full path. Slice doesn't expand “~” on the host.",
            ),
            (
                "https://github.com/acme/..",
                "/srv",
                "Check the repository name in the URL.",
            ),
        ] {
            rt.state.add_repo_ui.url = TextEdit::new(url);
            rt.state.add_repo_ui.remote_dir = TextEdit::new(dir);
            run(&mut rt, 0.1);
            refused(&mut rt, &format!("Clone {url:?} into {dir:?}"), error);
        }
        pick(&mut rt, RemoteMode::Create);
        for (name, dir, error) in [
            ("   ", "/srv", "Enter a name for the repository."),
            ("..", "/srv", "Choose a single folder name."),
            ("a/b", "/srv", "Choose a single folder name."),
            ("app", "srv", "Enter an absolute path that starts with “/”."),
            (
                "app",
                " ~ ",
                "Enter the full path. Slice doesn't expand “~” on the host.",
            ),
            ("app", "", "Enter a folder on the host."),
        ] {
            rt.state.add_repo_ui.name = TextEdit::new(name);
            rt.state.add_repo_ui.remote_dir = TextEdit::new(dir);
            run(&mut rt, 0.1);
            refused(&mut rt, &format!("Create {name:?} in {dir:?}"), error);
        }
        assert_eq!(rt.state.active_repo, active);
    }

    #[test]
    fn clone_previews_host_and_destination_and_a_failure_keeps_the_dialog() {
        let mut rt = app();
        let (active, repos) = (rt.state.active_repo, rt.state.repos.len());
        remote_tab(&mut rt);
        pick(&mut rt, RemoteMode::Clone);
        // Padded input is trimmed; `owner/repo` is GitHub shorthand.
        rt.update(|s, _| {
            s.add_repo_ui.host = Some(host("slice-test.invalid"));
            s.add_repo_ui.url = TextEdit::new("  acme/app  ");
            s.add_repo_ui.remote_dir = TextEdit::new(" /srv/work/ ");
        });
        run(&mut rt, 0.1);
        assert!(
            shows(&rt, "slice-test.invalid:/srv/work/app"),
            "the footer preview"
        );
        assert_eq!(
            super::source(&rt.state).map(|o| format!("{o:?}")),
            Some(format!(
                "{:?}",
                crate::local::Open::Clone {
                    url: "https://github.com/acme/app".into(),
                    dest: "/srv/work/app".into()
                }
            ))
        );
        rt.click("add-repo/submit");
        // The host can't resolve, so on a slow machine the click's own frame may already
        // have collected the failed clone.
        assert!(
            rt.state.local.busy() || rt.state.local.opening || rt.state.local.error.is_some(),
            "the clone started"
        );
        rt.frame(0.0);
        if rt.state.local.opening {
            assert!(shows(&rt, "Cloning app on slice-test.invalid…"));
        }
        crate::local::tests::settle(&mut rt);
        let s = &rt.state;
        assert!(s.local.error.is_some(), "the failure is reported");
        assert!(!s.is_local() && s.active_repo == active && s.repos.len() == repos);
        assert!(
            s.add_repo_ui.open && s.add_repo_ui.remote == RemoteMode::Clone,
            "the dialog stays for another try"
        );
    }

    /// The footer preview names only a destination Slice would use: never an empty or bad
    /// host, a folder it would refuse, or a name that isn't one folder.
    #[test]
    fn the_footer_preview_shows_only_a_valid_host_folder_and_name() {
        let mut rt = app();
        remote_tab(&mut rt);
        let fill = |rt: &mut Runtime<State>, field: &str, dir: &str| {
            rt.update(|s, _| {
                let ui = &mut s.add_repo_ui;
                ui.url = TextEdit::new(field);
                ui.name = TextEdit::new(field);
                ui.remote_dir = TextEdit::new(dir);
            });
            run(rt, 0.1);
            rt.find("add-repo/preview")
                .is_some()
                .then(|| super::preview(&rt.state.add_repo_ui).unwrap())
        };
        for mode in [RemoteMode::Clone, RemoteMode::Create] {
            pick(&mut rt, mode);
            let field = if mode == RemoteMode::Clone {
                "acme/app"
            } else {
                "app"
            };
            for (name, dir) in [
                (field, "~"),
                (field, "~/src"),
                (field, "srv"),
                (field, ""),
                ("..", "/srv/work"),
                ("", "/srv/work"),
            ] {
                assert_eq!(fill(&mut rt, name, dir), None, "{mode:?} {name:?} {dir:?}");
            }
            assert_eq!(
                fill(&mut rt, field, " /srv/work/ "),
                Some("devbox:/srv/work/app".into()),
                "{mode:?}"
            );
        }
        // Open has no destination to preview.
        pick(&mut rt, RemoteMode::Open);
        type_remote(&mut rt, "devbox", "/srv/work/app");
        assert!(rt.find("add-repo/preview").is_none());
    }

    #[test]
    fn create_previews_host_and_destination_with_the_default_branch() {
        let mut rt = app();
        rt.state.settings.default_branch = "trunk".into();
        remote_tab(&mut rt);
        pick(&mut rt, RemoteMode::Create);
        rt.update(|s, _| {
            let ui = &mut s.add_repo_ui;
            ui.name = TextEdit::new(" my  tools ");
            ui.description = TextEdit::new("$(touch PWNED)");
            ui.remote_dir = TextEdit::new("/srv");
            ui.gitignore = "Rust".into();
            ui.license = "MIT".into();
        });
        run(&mut rt, 0.1);
        assert!(shows(&rt, "devbox:/srv/my-tools"));
        assert_eq!(
            super::source(&rt.state).map(|o| format!("{o:?}")),
            Some(format!(
                "{:?}",
                crate::local::Open::Create {
                    dest: "/srv/my-tools".into(),
                    branch: "trunk".into(),
                    readme: Some("# my-tools\n\n$(touch PWNED)\n".into()),
                    ignore: "Rust".into(),
                    license: "MIT".into(),
                }
            ))
        );
    }

    #[test]
    fn picking_a_github_repository_fills_the_remote_clone_url() {
        let mut rt = app();
        remote_tab(&mut rt);
        pick(&mut rt, RemoteMode::Clone);
        rt.update(|s, tx| {
            s.accounts.repos = crate::accounts::Repositories::Ready(vec!["acme/app".into()]);
            crate::accounts::clone_repo(s, "acme/app", tx);
        });
        run(&mut rt, 0.1);
        let ui = &rt.state.add_repo_ui;
        assert_eq!(
            (ui.tab, ui.remote, ui.url.text.as_str()),
            (
                AddTab::Remote,
                RemoteMode::Clone,
                "https://github.com/acme/app"
            )
        );
    }

    #[test]
    fn without_a_remote_the_tab_adds_one_and_shows_its_repositories() {
        let mut rt = app();
        open_tab(&mut rt);
        assert!(rt.find("add-repo/remote-modes").is_none(), "nothing to open yet");
        assert_eq!(super::primary(&rt.state), ("Add remote".into(), false));
        for (typed, error) in [
            ("-oProxyCommand=touch X", "A host can't start with “-”."),
            ("a b", "A host can't contain spaces or control characters."),
        ] {
            rt.update(|s, _| s.remotes.new = TextEdit::new(typed));
            rt.click("add-repo/submit");
            run(&mut rt, 0.1);
            assert!(shows(&rt, error), "{typed:?} shows {error:?}");
            assert!(rt.state.settings.remotes.is_empty() && rt.state.add_repo_ui.host.is_none());
        }
        rt.update(|s, _| s.remotes.new = TextEdit::new(" devbox "));
        rt.click("add-repo/submit");
        run(&mut rt, 0.1);
        assert_eq!(rt.state.settings.remotes, [host("devbox")]);
        assert_eq!(rt.state.add_repo_ui.host, Some(host("devbox")));
        assert!(rt.find("add-repo/remote-path").is_some() && rt.find("add-repo/host").is_none());
        // Its own list, and the same host again is refused.
        rt.update(|s, tx| super::choose(s, super::ADD, tx));
        rt.update(|s, _| s.remotes.new = TextEdit::new("devbox"));
        run(&mut rt, 0.1);
        assert!(shows(&rt, "This remote is already added."));
    }

    #[test]
    fn the_dropdown_changes_the_remote_and_leaves_the_add_form() {
        let mut rt = app();
        remote_tab(&mut rt);
        rt.update(|s, _| s.settings.remotes.push(host("studio")));
        listed(&mut rt, "devbox", &["/srv/app".into()]);
        rt.click("add-repo/remote-found/0");
        rt.update(|s, tx| super::choose(s, super::ADD, tx));
        run(&mut rt, 0.1);
        assert!(rt.find("add-repo/host").is_some());
        rt.update(|s, tx| super::choose(s, "devbox", tx));
        run(&mut rt, 0.1);
        assert!(rt.find("add-repo/host").is_none(), "back to the list");
        assert!(super::primary(&rt.state).1, "the picked repository is kept");
        rt.update(|s, tx| super::choose(s, "studio", tx));
        run(&mut rt, 0.1);
        assert!(!shows(&rt, "/srv/app"), "one remote's list never shows under another");
        assert!(super::open_path(&rt.state.add_repo_ui).is_none());
    }

    #[test]
    fn a_remote_that_cannot_be_reached_says_why_and_can_be_tried_again() {
        let mut rt = app();
        remote_tab(&mut rt);
        let answer = Some(Err("No route.".to_owned()));
        rt.update(|s, _| crate::remotes::stage(s, &host("devbox"), answer));
        run(&mut rt, 0.1);
        assert!(shows(&rt, "No route."));
        assert_eq!(super::primary(&rt.state), ("Try again".into(), true));
        // A full path can still be opened.
        type_remote(&mut rt, "devbox", "/srv/app/");
        assert_eq!(super::primary(&rt.state), ("Add repository".into(), true));
        assert_eq!(super::open_path(&rt.state.add_repo_ui), Some("/srv/app".into()));
    }

    /// The remote `name` with these repositories, as if Slice had just looked.
    fn listed(rt: &mut Runtime<State>, name: &str, paths: &[String]) {
        let repos = paths.iter().map(|p| slice_core::find::Found {
            path: p.into(),
            branch: "main".into(),
        });
        let listing = super::Listing {
            repos: repos.collect(),
            partial: false,
        };
        rt.update(|s, _| {
            crate::remotes::stage(s, &host(name), Some(Ok(listing)));
            s.add_repo_ui.host = Some(host(name));
            s.add_repo_ui.looked = Some(host(name));
        });
        run(rt, 0.1);
    }

    #[test]
    fn a_picked_repository_or_a_full_path_can_be_added() {
        let mut rt = app();
        remote_tab(&mut rt);
        listed(&mut rt, "devbox", &["/srv/app".into(), "/srv/web".into()]);
        assert_eq!(super::primary(&rt.state), ("Add repository".into(), false));
        rt.click("add-repo/remote-found/1");
        run(&mut rt, 0.1);
        assert_eq!(super::open_path(&rt.state.add_repo_ui), Some("/srv/web".into()));
        assert_eq!(super::primary(&rt.state), ("Add repository".into(), true));
        rt.update(|s, _| s.add_repo_ui.picked = None);
        type_remote(&mut rt, "devbox", "web");
        assert!(shows(&rt, "/srv/web") && !shows(&rt, "/srv/app"));
        assert!(!super::primary(&rt.state).1, "a filter isn't a path");
        type_remote(&mut rt, "devbox", "/opt/tool");
        assert!(shows(&rt, "Not in the list. Add repository opens this path."));
        assert!(super::primary(&rt.state).1);
    }

    #[test]
    fn a_long_list_shows_its_first_rows_and_the_filter_reaches_the_rest() {
        let mut rt = app();
        remote_tab(&mut rt);
        let paths: Vec<_> = (0..130).map(|i| format!("/srv/repo-{i}")).collect();
        listed(&mut rt, "devbox", &paths);
        assert!(shows(&rt, "Showing 100 of 130. Filter to see the rest."));
        assert!(rt.find("add-repo/remote-found/129").is_none());
        rt.update(|s, _| s.add_repo_ui.remote_path = TextEdit::new("REPO-129"));
        run(&mut rt, 0.1);
        assert!(shows(&rt, "/srv/repo-129") && !shows(&rt, "/srv/repo-0"));
        rt.update(|s, _| s.add_repo_ui.remote_path = TextEdit::new("nothing"));
        run(&mut rt, 0.1);
        assert!(shows(&rt, "No repositories match."));
    }

    #[test]
    fn a_valid_host_and_path_start_opening_and_a_failure_keeps_the_demo() {
        let mut rt = app();
        let (active, repos) = (rt.state.active_repo, rt.state.repos.len());
        remote_tab(&mut rt);
        // `.invalid` never resolves, so a real transport fails fast too.
        type_remote(&mut rt, "slice-test.invalid", "/srv/app/");
        rt.click("add-repo/submit");
        // As for the clone above: the click's own frame may already have collected the failure.
        assert!(
            rt.state.local.busy() || rt.state.local.opening || rt.state.local.error.is_some(),
            "the open started"
        );
        rt.frame(0.0);
        if rt.state.local.opening {
            assert!(shows(&rt, "Opening app") && shows(&rt, "Connecting to slice-test.invalid…"));
        }
        crate::local::tests::settle(&mut rt);
        let s = &rt.state;
        assert!(s.local.error.is_some(), "the failure is reported");
        assert!(
            !s.is_local() && s.active_repo == active && s.repos.len() == repos,
            "the demo stays open"
        );
        assert!(s.add_repo_ui.open, "the dialog stays for another try");
    }

    #[test]
    fn remembered_remote_repositories_name_their_host_in_the_picker_and_make_it_a_remote() {
        let mut rt = app();
        let i = rt.state.repos.len();
        rt.update(|s, _| {
            s.repos.push(Repo {
                name: "app".into(),
                owner: "Remote repository".into(),
                host: "devbox".into(),
            });
            s.local.paths.insert(
                i,
                Location::Remote {
                    host: Host::parse("devbox").unwrap(),
                    path: "/srv/app".into(),
                },
            );
        });
        run(&mut rt, 0.1);
        rt.click("sidebar/repo");
        run(&mut rt, 0.2);
        assert!(
            rt.elements().iter().any(|e| !e.exiting
                && (e.text.as_deref() == Some("app · Remote repository · devbox")
                    || e.label.as_deref() == Some("app · Remote repository · devbox"))),
            "the picker names the host"
        );
        assert!(!shows(&rt, "/srv/app"), "never shown as a local path");
        rt.click("add-repo/from-picker");
        run(&mut rt, 0.2);
        assert!(
            rt.find(&format!("add-repo/recent/{i}")).is_none(),
            "not a local folder"
        );
        rt.click(&format!("segments/#0/segment{}", AddTab::Remote.index()));
        run(&mut rt, 0.2);
        assert_eq!(rt.state.add_repo_ui.host, Some(host("devbox")), "its host is a remote");
        listed(&mut rt, "devbox", &["/srv/app".into()]);
        assert!(shows(&rt, "Added"));
    }
}
