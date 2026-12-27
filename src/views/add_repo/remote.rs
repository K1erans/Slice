//! The Open remote tab of the Add repository dialog: a host, then Open a path on it, or Clone
//! or Create a repository in a folder on it, over SSH.

use rune::{El, Icon, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{Field, Kit, SegmentedControl, TextInput};
use std::path::{Path, PathBuf};

use super::{
    AddRepoUi, clone_url, create_form, create_name, join, parse_url, submit, url_error, valid_name,
};
use crate::icons;
use crate::local::{self, Location, Open};
use crate::remote::Host;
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

/// Why the typed host can't be used (`None` while valid, or empty before a submit).
fn host_error(ui: &AddRepoUi) -> Option<String> {
    let t = ui.host.text.trim();
    if t.is_empty() && !ui.remote_checked {
        return None;
    }
    Host::parse(t).err()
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

fn remote_path_error(ui: &AddRepoUi) -> Option<&'static str> {
    host_path_error(
        &ui.remote_path.text,
        ui.remote_checked,
        "Enter the repository's path on the host.",
    )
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

/// The primary button: (label, enabled). It enables once anything is typed, so a submit can
/// say what's missing.
pub(super) fn primary(ui: &AddRepoUi) -> (String, bool) {
    let typed = |e: &TextEdit| !e.text.trim().is_empty();
    match ui.remote {
        RemoteMode::Open => (
            "Add repository".into(),
            typed(&ui.host) || typed(&ui.remote_path),
        ),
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
    let host = Host::parse(ui.host.text.trim()).ok()?;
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
    let host = ui.host.text.trim();
    let name = new_name(ui).unwrap_or_default();
    match ui.remote {
        RemoteMode::Open => {
            let t = ui.remote_path.text.trim();
            let name = Path::new(t)
                .file_name()
                .map_or_else(|| t.to_owned(), |n| n.to_string_lossy().into_owned());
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
        RemoteMode::Open => remote_path_error(ui)
            .is_none()
            .then(|| Open::Existing(PathBuf::from(ui.remote_path.text.trim()))),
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

/// Open, clone or create on the typed host, or show what's wrong and start nothing.
pub(super) fn submit_remote(s: &mut State, tx: &mut Tx) {
    s.add_repo_ui.remote_checked = true;
    let host = Host::parse(s.add_repo_ui.host.text.trim());
    let (Ok(host), Some(source)) = (host, source(s)) else {
        return;
    };
    local::open_remote(s, host, source, tx);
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
    let host_err = host_error(ui);
    let host = Field::new()
        .label("Host")
        .control(
            TextInput::new(&ui.host)
                .label("Host")
                .placeholder("devbox or user@devbox")
                .text_style(ty::LABEL_MONO)
                .height(size::ROW_H)
                .width(None)
                .invalid(host_err.is_some())
                .on_edit(|s: &mut State| &mut s.add_repo_ui.host)
                .on_submit(submit)
                .build(k)
                .key("add-repo/host"),
        )
        .error_opt(host_err)
        .build(k);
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
    col()
        .key("add-repo/remote")
        .w_full()
        .gap(16.0)
        .child(host)
        .child(modes)
        // Create is taller than the fixed dialog: its fields scroll under Host.
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(body.w_full()),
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

fn open_body(s: &State, k: &Kit) -> El {
    let m = colors();
    let ui = &s.add_repo_ui;
    let path_err = remote_path_error(ui);
    let path = Field::new()
        .label("Path on the host")
        .control(
            input(
                &ui.remote_path,
                "Path on the host",
                "/home/you/project",
                &icons::FOLDER_OPEN,
                path_err,
                |s| &mut s.add_repo_ui.remote_path,
            )
            .build(k)
            .key("add-repo/remote-path"),
        )
        .error_opt(path_err)
        .build(k);
    let (typed_host, typed_path) = (
        ui.host.text.trim(),
        ui.remote_path.text.trim().trim_end_matches('/'),
    );
    let mut recent = ui::pages_listbox("add-repo/remote-recent", "Recent remote repositories")
        .w_full()
        .gap(2.0);
    let mut remembered = 0;
    for i in 0..s.repos.len() {
        let Some(Location::Remote { host, path }) = s.local.paths.get(&i) else {
            continue;
        };
        remembered += 1;
        let (h, p) = (
            host.as_str().to_owned(),
            path.to_string_lossy().into_owned(),
        );
        let label = format!("{h}:{p}");
        let selected = typed_host == h && typed_path == p;
        let row_el = row()
            .key(format!("add-repo/remote-recent/{i}"))
            .label(label.clone())
            .w_full()
            .h(size::ROW_H)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .child(ui::icon(&icons::FOLDER_GIT_2, m.fg_muted))
            .child(
                text(label)
                    .font(ty::MONO)
                    .color(m.fg)
                    .grow(1.0)
                    .shrink()
                    .truncate(),
            )
            .on_press(move |s: &mut State| {
                s.add_repo_ui.host = TextEdit::new(&h);
                s.add_repo_ui.remote_path = TextEdit::new(&p);
            });
        recent = recent.child(ui::pages_list_option(row_el, k, selected));
    }

    col()
        .key("add-repo/remote-open")
        .w_full()
        .gap(16.0)
        .child(path)
        .child(
            text("Any host in your SSH configuration works, including Tailscale names and Cloudflare Tunnel hosts that use a ProxyCommand.")
                .key("add-repo/remote-hint")
                .font(ty::META)
                .color(m.fg_muted)
                .wrap(),
        )
        .children((remembered > 0).then(|| {
            col()
                .w_full()
                .gap(8.0)
                .child(ui::eyebrow("Recent remote repositories"))
                .child(recent)
        }))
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
        rt.click("sidebar/repo");
        run(rt, 0.2);
        rt.click("add-repo/from-picker");
        run(rt, 0.2);
        rt.click(&format!("segments/#0/segment{}", AddTab::Remote.index()));
        run(rt, 0.2);
        assert_eq!(rt.state.add_repo_ui.tab, AddTab::Remote);
    }

    fn type_remote(rt: &mut Runtime<State>, host: &str, path: &str) {
        rt.state.add_repo_ui.host = TextEdit::new(host);
        rt.state.add_repo_ui.remote_path = TextEdit::new(path);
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
        for key in [
            "add-repo/host",
            "add-repo/remote-modes",
            "add-repo/remote-path",
            "add-repo/remote-hint",
        ] {
            assert!(rt.find(key).is_some(), "missing {key}");
        }
        assert!(
            rt.elements().iter().any(|e| e
                .text
                .as_deref()
                .is_some_and(|t| t.contains("SSH configuration")
                    && t.contains("Tailscale")
                    && t.contains("Cloudflare Tunnel")))
        );
        assert!(!shows(&rt, "Coming later") && !shows(&rt, "Clone on a repository host"));
        pick(&mut rt, RemoteMode::Clone);
        for key in [
            "add-repo/host",
            "add-repo/remote-url",
            "add-repo/remote-dir",
        ] {
            assert!(rt.find(key).is_some(), "Clone: missing {key}");
        }
        assert!(shows(&rt, "Folder on the host") && rt.find("add-repo/remote-path").is_none());
        pick(&mut rt, RemoteMode::Create);
        for key in [
            "add-repo/host",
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
            rt.state.add_repo_ui.host = TextEdit::new("devbox");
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
        // A bad host stops a valid Create too.
        rt.state.add_repo_ui.host = TextEdit::new("-oProxyCommand=x");
        rt.state.add_repo_ui.name = TextEdit::new("app");
        rt.state.add_repo_ui.remote_dir = TextEdit::new("/srv");
        run(&mut rt, 0.1);
        refused(
            &mut rt,
            "Create on a bad host",
            "A host can't start with “-”.",
        );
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
            s.add_repo_ui.host = TextEdit::new(" slice-test.invalid ");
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
        let fill = |rt: &mut Runtime<State>, host: &str, field: &str, dir: &str| {
            rt.update(|s, _| {
                let ui = &mut s.add_repo_ui;
                ui.host = TextEdit::new(host);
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
            for (host, name, dir) in [
                ("", field, "/srv/work"),
                ("   ", field, "/srv/work"),
                ("-oProxyCommand=x", field, "/srv/work"),
                ("dev box", field, "/srv/work"),
                ("devbox", field, "~"),
                ("devbox", field, "~/src"),
                ("devbox", field, "srv"),
                ("devbox", field, ""),
                ("devbox", "..", "/srv/work"),
                ("devbox", "", "/srv/work"),
            ] {
                assert_eq!(
                    fill(&mut rt, host, name, dir),
                    None,
                    "{mode:?} {host:?} {name:?} {dir:?}"
                );
            }
            assert_eq!(
                fill(&mut rt, " devbox ", field, " /srv/work/ "),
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
            ui.host = TextEdit::new("devbox");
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
    fn invalid_hosts_and_paths_say_why_inline_and_start_nothing() {
        let dir = std::env::temp_dir().join(format!("slice-remote-host-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("X");
        let mut rt = app();
        let active = rt.state.active_repo;
        remote_tab(&mut rt);
        let injected = format!("-oProxyCommand=touch {}", marker.display());
        for (host, path, error) in [
            (
                injected.as_str(),
                "/srv/app",
                "A host can't start with “-”.",
            ),
            (
                "a b",
                "/srv/app",
                "A host can't contain spaces or control characters.",
            ),
            ("", "/srv/app", "Enter a host."),
            (
                "devbox",
                "srv/app",
                "Enter an absolute path that starts with “/”.",
            ),
            (
                "devbox",
                "~/x",
                "Enter the full path. Slice doesn't expand “~” on the host.",
            ),
            ("devbox", "", "Enter the repository's path on the host."),
        ] {
            type_remote(&mut rt, host, path);
            rt.click("add-repo/submit");
            run(&mut rt, 0.2);
            assert!(shows(&rt, error), "{host:?} {path:?} shows {error:?}");
            assert!(
                !rt.state.local.busy() && !rt.state.local.opening,
                "{host:?} {path:?} starts nothing"
            );
            assert!(rt.state.add_repo_ui.open && rt.state.active_repo == active);
        }
        assert!(!marker.exists(), "no ssh option ran");
        std::fs::remove_dir_all(&dir).unwrap();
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
    fn remembered_remote_repositories_list_as_host_path_and_name_their_host_in_the_picker() {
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
        assert!(shows(&rt, "devbox:/srv/app"));
        rt.click(&format!("add-repo/remote-recent/{i}"));
        run(&mut rt, 0.1);
        assert_eq!(
            (
                rt.state.add_repo_ui.host.text.as_str(),
                rt.state.add_repo_ui.remote_path.text.as_str()
            ),
            ("devbox", "/srv/app")
        );
    }
}
