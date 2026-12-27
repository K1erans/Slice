//! Add repository dialog: Clone (URL or your repos), Open a local folder,
//! Create a new repository, Open a remote repository over SSH. Opened from the
//! repo picker and the Welcome page.
//!
//! Typed destinations use the system Git client. Sample rows are available
//! only inside the demo and never make a network request.

use rune::{El, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, Dialog, Field, Kit, Progress, SegmentedControl, Select, SelectAppearance,
    TextInput,
};
use std::path::PathBuf;

use crate::icons;
use crate::local::{self, Open, expand};
use crate::state::*;
use crate::theme::{self, colors, size, ty};
use crate::ui;

pub(crate) mod remote;

/// Which tab of the dialog is showing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AddTab {
    #[default]
    Clone,
    Local,
    /// A repository on a repository host, over SSH. Next to Open local: both open a checkout.
    Remote,
    Create,
}

impl AddTab {
    const ALL: [AddTab; 4] = [AddTab::Clone, AddTab::Local, AddTab::Remote, AddTab::Create];
    fn label(self) -> &'static str {
        match self {
            AddTab::Clone => "Clone",
            AddTab::Local => "Open local",
            AddTab::Create => "Create",
            AddTab::Remote => "Open remote",
        }
    }
    fn index(self) -> usize {
        Self::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }
}

/// View-local state of the dialog (embedded in `State`).
#[derive(Default)]
pub struct AddRepoUi {
    pub open: bool,
    pub tab: AddTab,
    /// Opened from the Welcome page: finishing also completes onboarding.
    pub from_welcome: bool,
    // Clone
    pub url: TextEdit,
    // Open local
    pub local_path: TextEdit,
    // Create
    pub name: TextEdit,
    pub description: TextEdit,
    pub location: TextEdit,
    pub readme: bool,
    pub gitignore: String,
    pub license: String,
    pub gitignore_open: bool,
    pub license_open: bool,
    // Open remote (Clone and Create there share the URL, name, description and templates above)
    pub host: Option<crate::remote::Host>,
    /// The Add remote form shows instead of the chosen remote.
    adding: bool,
    remote_open: bool,
    /// The remote whose repositories were looked for since the dialog opened.
    looked: Option<crate::remote::Host>,
    pub remote: remote::RemoteMode,
    /// Open's one field: filters the list, or holds a full path.
    pub remote_path: TextEdit,
    /// The repository picked in the list.
    picked: Option<PathBuf>,
    /// The folder on the host that Clone and Create put the new repository in.
    pub remote_dir: TextEdit,
    /// Submitted once: empty fields now say what they need.
    remote_checked: bool,
}

impl AddRepoUi {
    pub(crate) fn select_github_repo(&mut self, full: &str) {
        self.url = TextEdit::new(format!("https://github.com/{full}"));
    }
}

/// "Your repositories" on github.com (mock): owner, name, description, private.
const GITIGNORES: &[&str] = &["None", "Rust", "Node", "Python", "Go", "C++"];
const LICENSES: &[&str] = &["None", "MIT", "Apache-2.0", "GPL-3.0", "BSD-3-Clause", "Unlicense"];

/// The dialog keeps one height on every tab and state, so nothing jumps under the pointer
/// (capped by the window, so it still fits at 960×600).
const DIALOG_H: f32 = 600.0;

// ---------------------------------------------------------------------------
// Public API

/// Open the dialog (on its Clone tab).
pub fn open(s: &mut State, tx: &mut Tx) {
    open_tab(s, AddTab::Clone, false, tx);
}

/// Open the dialog on `tab`. `from_welcome` makes finishing also complete onboarding.
pub fn open_tab(s: &mut State, tab: AddTab, from_welcome: bool, tx: &mut Tx) {
    s.local.error = None;
    let clone_dir = s.settings.clone_dir.clone();
    let host = crate::remotes::first(s);
    crate::remotes::clear_new(s);
    let ui = &mut s.add_repo_ui;
    **ui = AddRepoUi { open: true, tab, from_welcome, ..Default::default() };
    ui.host = host;
    ui.location = TextEdit::new(&clone_dir);
    ui.readme = true;
    ui.gitignore = "None".into();
    ui.license = "None".into();
    focus_tab(s, tx);
}

/// Open the dialog on the repositories of the remote `host`.
pub fn open_on(s: &mut State, host: crate::remote::Host, tx: &mut Tx) {
    open_tab(s, AddTab::Remote, false, tx);
    s.add_repo_ui.host = Some(host);
}

/// Look at the chosen remote's repositories.
pub fn poll(s: &mut State, tx: &mut Tx) {
    remote::look(s, tx);
}

/// Footer row for the sidebar's repository picker: "Add repository…".
pub fn picker_footer(k: &Kit) -> El {
    let m = colors();
    // Left-aligned like the repository rows above it.
    row().w_full().padding(4.0).border_sides([1.0, 0.0, 0.0, 0.0], m.border).child(
        Button::new("Add repository…")
            .variant(ButtonVariant::Ghost)
            .icon(&icons::PLUS)
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.sidebar_ui.repo_picker.close();
                open(s, tx);
            })
            .build(k)
            .key("add-repo/from-picker"),
    )
}

// ---------------------------------------------------------------------------
// Derived values

/// (owner, name) from a clone URL: `https://github.com/o/n(.git)`, `git@github.com:o/n.git` or `o/n`.
pub fn parse_url(url: &str) -> Option<(String, String)> {
    if !local::safe_clone_url(url.trim()) {
        return None;
    }
    let u = url.trim().trim_end_matches('/');
    let u = u.strip_suffix(".git").unwrap_or(u);
    let u = u.rsplit_once(':').filter(|(a, _)| a.contains('@')).map(|(_, b)| b).unwrap_or(u);
    let mut parts = u.rsplit('/');
    let name = parts.next()?.trim();
    let owner = parts.next()?.trim();
    let ok = |p: &str| !p.is_empty() && !p.contains(' ') && !p.contains(':');
    (ok(name) && ok(owner)).then(|| (owner.to_owned(), name.to_owned()))
}

fn join(dir: &str, name: &str) -> String {
    format!("{}/{}", dir.trim().trim_end_matches('/'), name)
}

/// Whether `name` can be a single new folder.
fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | ".." | ".git") && !name.contains(['/', '\\', '\0'])
}

/// A typed clone URL as Git gets it: `owner/repo` is shorthand for GitHub.
fn clone_url(text: &str) -> String {
    let url = text.trim();
    if !url.contains(':') && !url.starts_with(['/', '.', '~']) && url.matches('/').count() == 1 {
        format!("https://github.com/{url}")
    } else {
        url.to_owned()
    }
}

/// The Create form's new repository in `dir`, or why its name can't be a folder.
fn create_source(s: &State, dir: PathBuf) -> Result<Open, &'static str> {
    let ui = &s.add_repo_ui;
    let name = create_name(ui);
    if !valid_name(&name) {
        return Err("Choose a single folder name.");
    }
    let readme = ui.readme.then(|| format!("# {name}\n\n{}\n", ui.description.text.trim()));
    Ok(Open::Create {
        dest: dir.join(name),
        branch: s.settings.default_branch.clone(),
        readme,
        ignore: ui.gitignore.clone(),
        license: ui.license.clone(),
    })
}

fn create_name(ui: &AddRepoUi) -> String {
    ui.name.text.split_whitespace().collect::<Vec<_>>().join("-")
}

/// What the primary button would do now: (label, enabled).
fn primary(s: &State) -> (String, bool) {
    let ui = &s.add_repo_ui;
    if s.local.opening {
        let l = match (ui.tab, ui.remote) {
            (AddTab::Clone, _) | (AddTab::Remote, remote::RemoteMode::Clone) => "Cloning…",
            (AddTab::Create, _) | (AddTab::Remote, remote::RemoteMode::Create) => "Creating…",
            (AddTab::Local | AddTab::Remote, _) => "Opening…",
        };
        return (l.into(), false);
    }
    match ui.tab {
        AddTab::Clone => ("Clone".into(), parse_url(&ui.url.text).is_some()),
        AddTab::Local => ("Add repository".into(), !ui.local_path.text.trim().is_empty()),
        AddTab::Create => ("Create repository".into(), !create_name(ui).is_empty() && !ui.location.text.trim().is_empty()),
        AddTab::Remote => remote::primary(s),
    }
}

// ---------------------------------------------------------------------------
// Actions

fn focus_tab(s: &State, tx: &mut Tx) {
    let key = match s.add_repo_ui.tab {
        AddTab::Clone => "add-repo/url",
        AddTab::Local => "add-repo/path",
        AddTab::Create => "add-repo/name",
        AddTab::Remote => remote::first_field(&s.add_repo_ui),
    };
    tx.focus(key, false);
}

fn close(s: &mut State) {
    if s.local.opening {
        return;
    }
    s.add_repo_ui.open = false;
    s.add_repo_ui.gitignore_open = false;
    s.add_repo_ui.license_open = false;
}

/// Why the typed clone URL can't be used (`None` while empty or valid).
fn url_error(ui: &AddRepoUi) -> Option<&'static str> {
    let t = ui.url.text.trim();
    if !local::safe_clone_url(t) {
        return Some("Use HTTPS or SSH without passwords, query strings or fragments.");
    }
    (!t.is_empty() && parse_url(t).is_none())
        .then_some("Use https://github.com/owner/repo, git@github.com:owner/repo or owner/repo")
}

/// Hand the typed path or URL to Git.
pub fn submit(s: &mut State, tx: &mut Tx) {
    if !primary(s).1 {
        return;
    }
    let ui = &s.add_repo_ui;
    match ui.tab {
        AddTab::Local => return local::open(s, Open::Existing(expand(&ui.local_path.text)), tx),
        AddTab::Remote => return remote::submit_remote(s, tx),
        AddTab::Create => match create_source(s, expand(&ui.location.text)) {
            Ok(source) => return local::open(s, source, tx),
            Err(e) => {
                s.local.error = Some(e.into());
                return;
            }
        },
        AddTab::Clone => {
            let (_, name) = parse_url(&ui.url.text).expect("valid url");
            if !valid_name(&name) || s.settings.clone_dir.trim().is_empty() {
                s.local.error = Some("Check the repository name and clone folder in Settings → Git.".into());
                return;
            }
            let mut url = clone_url(&ui.url.text);
            if url.starts_with("~/") {
                url = expand(&url).display().to_string();
            }
            let dest = expand(&s.settings.clone_dir).join(name);
            local::open(s, Open::Clone { url, dest }, tx)
        }
    }
}

// ---------------------------------------------------------------------------
// View

/// Push the dialog when open.
pub fn overlays(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let ui = &s.add_repo_ui;
    if !ui.open {
        return;
    }
    let m = colors();

    // Hidden while opening: the tabs can't do anything then.
    let tabs = (!s.local.opening).then(|| {
        SegmentedControl::new(&AddTab::ALL.map(AddTab::label), Some(ui.tab.index()))
            .label("Add repository")
            .as_tabs()
            .fit()
            .on_pick(|s: &mut State, i: usize, tx: &mut Tx| {
                let tab = AddTab::ALL[i];
                s.add_repo_ui.tab = tab;
                focus_tab(s, tx);
            })
            .build(k)
            .key("add-repo/tabs")
    });

    let body = if s.local.opening {
        let (title, stage) = if ui.tab == AddTab::Remote {
            remote::opening(ui)
        } else {
            (primary(s).0, None)
        };
        col()
            .key("add-repo/opening")
            .w_full()
            .center()
            .gap(12.0)
            .child(Progress::new(None).build(k))
            .child(text(title).font(ty::LABEL_MEDIUM).color(m.fg))
            .children(stage.map(|t| text(t).font(ty::META).color(m.fg_muted)))
    } else {
        match ui.tab {
            AddTab::Clone => clone_tab(s, k),
            AddTab::Local => local_tab(s, k),
            AddTab::Create => create_tab(s, k, layer),
            AddTab::Remote => remote::remote_tab(s, k, layer),
        }
    };

    let (label, enabled) = primary(s);
    let preview = match ui.tab {
        AddTab::Clone => parse_url(&ui.url.text).map(|(_, n)| join(&s.settings.clone_dir, &n)),
        AddTab::Local => None,
        AddTab::Remote => remote::preview(ui),
        AddTab::Create => {
            let n = create_name(ui);
            (!n.is_empty()).then(|| join(&ui.location.text, &n))
        }
    };
    let footer = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .children(preview.map(|p| {
            row()
                .key("add-repo/preview")
                .gap(6.0)
                .center_y()
                .shrink()
                .min_w(0.0)
                .child(ui::icon(&icons::FOLDER, m.fg_muted))
                .child(text(p).font(ty::MONO).color(m.fg_muted).truncate())
        }))
        .child(rune::spacer())
        .child(if s.local.opening {
            rune::spacer()
        } else {
            Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(close).build(k).key("add-repo/cancel")
        })
        .child({
            // Use the accent only when it can be pressed; a plain disabled button otherwise.
            let b = Button::new(label).on_press(submit);
            if enabled {
                b.variant(ButtonVariant::Contrast).build(&theme::primary_kit(k))
            } else {
                b.variant(ButtonVariant::Neutral).disabled(true).build(k)
            }
            .key("add-repo/submit")
        });

    let description = if ui.from_welcome {
        "Clone one of your repositories, open a folder that is already a git repository, or start a new one."
    } else {
        "Clone, open or create a repository. Slice switches to it when it is ready."
    };
    Dialog::new("add-repo", "Add repository")
        .description(description)
        .width(580.0)
        .height(DIALOG_H)
        .open(true)
        .on_close(close)
        .child(
            col()
                .key("add-repo/body")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .px(16.0)
                .pt(4.0)
                .pb(16.0)
                .gap(16.0)
                .children(tabs)
                // The Local tab shows its error on the path field.
                .children(
                    s.local.error
                        .as_ref()
                        .filter(|_| ui.tab != AddTab::Local)
                        .map(|e| text(e.clone()).font(ty::META).color(m.danger).w_full().wrap()),
                )
                .child(body.grow(1.0).shrink().min_h(0.0)),
        )
        .footer(footer)
        .build(k, layer);
}

fn clone_tab(s: &State, k: &Kit) -> El {
    let m = colors();
    let ui = &s.add_repo_ui;
    let err = url_error(ui);
    let url = Field::new()
        .label("Repository URL")
        .control(
            TextInput::new(&ui.url)
                .label("Repository URL")
                .placeholder("https://github.com/owner/repo or owner/repo")
                .leading_icon(&icons::LINK)
                .width(None)
                .invalid(err.is_some())
                .on_edit(|s: &mut State| &mut s.add_repo_ui.url)
                .on_submit(submit)
                .build(k)
                .key("add-repo/url"),
        )
        .error_opt(err)
        .build(k);

    let connected = s.accounts.connected(crate::accounts::Provider::GitHub).is_some();
    col()
        .w_full()
        .gap(16.0)
        .child(url)
        .child(text("Slice uses your configured Git credentials.").font(ty::META).color(m.fg_muted))
        .children((connected && !ui.from_welcome).then(|| crate::views::welcome::github_repositories(s, k)))
}

fn local_tab(s: &State, k: &Kit) -> El {
    let m = colors();
    let ui = &s.add_repo_ui;
    let path = ui.local_path.text.trim().trim_end_matches('/').to_owned();
    let error: Option<String> = s.local.error.clone();
    let field = Field::new()
        .label("Local path")
        .control(
            TextInput::new(&ui.local_path)
                .label("Local path")
                .placeholder("~/Code/my-project")
                .leading_icon(&icons::FOLDER_OPEN)
                .text_style(ty::LABEL_MONO)
                .height(size::ROW_H)
                .width(None)
                .invalid(error.is_some())
                .on_edit(|s: &mut State| &mut s.add_repo_ui.local_path)
                .on_submit(submit)
                .build(k)
                .key("add-repo/path"),
        )
        .error_opt(error)
        .build(k);

    let mut recent = ui::pages_listbox("add-repo/recent", "Recent folders").w_full().gap(2.0);
    for i in 0..s.repos.len() {
        let Some(crate::local::Location::Local(root)) = s.local.paths.get(&i) else { continue };
        let p = root.to_string_lossy().into_owned();
        let selected = path == p;
        let row_el = row()
            .key(format!("add-repo/recent/{i}"))
            .label(p.clone())
            .w_full()
            .h(size::ROW_H)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .child(ui::icon(&icons::FOLDER_GIT_2, m.fg_muted))
            .child(text(p.clone()).font(ty::MONO).color(m.fg).grow(1.0).shrink().truncate())
            .on_press(move |s: &mut State| s.add_repo_ui.local_path = TextEdit::new(&p));
        recent = recent.child(ui::pages_list_option(row_el, k, selected));
    }
    col()
        .key("add-repo/local")
        .w_full()
        .gap(16.0)
        .child(field)
        .child(
            text("Open a trusted Git checkout on this computer. Git actions here affect your files.")
                .font(ty::META)
                .color(m.fg_muted)
                .wrap(),
        )
        .children((!s.local.paths.is_empty()).then(|| {
            col()
                .w_full()
                .min_h(0.0)
                .grow(1.0)
                .scroll(ScrollSpec::default())
                .gap(8.0)
                .child(ui::eyebrow("Recent folders"))
                .child(recent)
        }))
}

fn create_tab(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let ui = &s.add_repo_ui;
    let location = Field::new()
        .label("Location")
        .control(
            TextInput::new(&ui.location)
                .label("Location")
                .placeholder("~/Code")
                .leading_icon(&icons::FOLDER)
                .text_style(ty::LABEL_MONO)
                .height(size::ROW_H)
                .width(None)
                .on_edit(|s: &mut State| &mut s.add_repo_ui.location)
                .build(k)
                .key("add-repo/location"),
        )
        .build(k);
    create_form(s, k, layer, None, location).key("add-repo/create")
}

/// The Create form around `location`: name (with `name_error`), description, README and templates.
fn create_form(s: &State, k: &Kit, layer: &mut Vec<El>, name_error: Option<&str>, location: El) -> El {
    let ui = &s.add_repo_ui;
    let name = Field::new()
        .label("Name")
        .control(
            TextInput::new(&ui.name)
                .label("Name")
                .placeholder("my-project")
                .width(None)
                .invalid(name_error.is_some())
                .on_edit(|s: &mut State| &mut s.add_repo_ui.name)
                .on_submit(submit)
                .build(k)
                .key("add-repo/name"),
        )
        .error_opt(name_error.map(str::to_owned))
        .suffix(format!("Starts on {}, your default branch (Settings → Git).", s.settings.default_branch))
        .build(k);
    let description = Field::new()
        .label("Description")
        .control(
            TextInput::new(&ui.description)
                .label("Description")
                .placeholder("Optional")
                .width(None)
                .on_edit(|s: &mut State| &mut s.add_repo_ui.description)
                .build(k)
                .key("add-repo/description"),
        )
        .build(k);
    let readme = Checkbox::new(ui.readme)
        .label("Initialize with README")
        .description("Adds README.md. Creates the first commit when a Git identity is available.")
        .on_toggle(|s: &mut State| s.add_repo_ui.readme = !s.add_repo_ui.readme)
        .build(k)
        .key("add-repo/readme");
    let gitignore = Field::new()
        .label(".gitignore template")
        .control(
            Select::new("add-repo/gitignore", GITIGNORES)
                .current(Some(ui.gitignore.as_str()))
                .label(".gitignore template")
                .appearance(SelectAppearance::Field)
                .fill()
                .open(ui.gitignore_open)
                .on_toggle(|s: &mut State| {
                    s.add_repo_ui.gitignore_open = !s.add_repo_ui.gitignore_open;
                    s.add_repo_ui.license_open = false;
                })
                .on_close(|s: &mut State| s.add_repo_ui.gitignore_open = false)
                .on_choose(|s: &mut State, v: &str, _: &mut Tx| {
                    s.add_repo_ui.gitignore = v.to_owned();
                    s.add_repo_ui.gitignore_open = false;
                })
                .build(k, layer),
        )
        .build(k);
    let license = Field::new()
        .label("License (SPDX identifier)")
        .control(
            Select::new("add-repo/license", LICENSES)
                .current(Some(ui.license.as_str()))
                .label("License (SPDX identifier)")
                .appearance(SelectAppearance::Field)
                .fill()
                .open(ui.license_open)
                .on_toggle(|s: &mut State| {
                    s.add_repo_ui.license_open = !s.add_repo_ui.license_open;
                    s.add_repo_ui.gitignore_open = false;
                })
                .on_close(|s: &mut State| s.add_repo_ui.license_open = false)
                .on_choose(|s: &mut State, v: &str, _: &mut Tx| {
                    s.add_repo_ui.license = v.to_owned();
                    s.add_repo_ui.license_open = false;
                })
                .build(k, layer),
        )
        .build(k);
    col().w_full().gap(16.0).child(name).child(description).child(location).child(readme).child(
        row()
            .w_full()
            .gap(12.0)
            .child(col().grow(1.0).w(0.0).min_w(0.0).child(gitignore))
            .child(col().grow(1.0).w(0.0).min_w(0.0).child(license)),
    )
}

/// Body while a fake operation runs.
// ---------------------------------------------------------------------------
// Scenes

fn scene_open(s: &mut State, tab: AddTab) {
    let mut tx = Tx::default();
    open_tab(s, tab, false, &mut tx);
}

pub fn scene_clone(s: &mut State) {
    scene_open(s, AddTab::Clone);
    s.add_repo_ui.url = TextEdit::new("https://github.com/acme/mobile-app");
}

pub fn scene_local(s: &mut State) {
    scene_open(s, AddTab::Local);
}

pub fn scene_local_error(s: &mut State) {
    scene_open(s, AddTab::Local);
    s.add_repo_ui.local_path = TextEdit::new("~/Code/scratch");
    s.local.error = Some("This folder is not a Git repository.".into());
}

pub fn scene_create(s: &mut State) {
    scene_open(s, AddTab::Create);
    s.add_repo_ui.name = TextEdit::new("ledger-tools");
    s.add_repo_ui.description = TextEdit::new("Scripts for reconciling the ledger");
    s.add_repo_ui.gitignore = "Rust".into();
    s.add_repo_ui.license = "MIT".into();
}

pub fn scene_cloning(s: &mut State) {
    scene_clone(s);
    s.local.opening = true;
}

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime};

    use super::*;

    pub(super) fn app() -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    pub(super) fn run(rt: &mut Runtime<State>, secs: f64) {
        for _ in 0..(secs * 60.0).ceil() as usize {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn parses_clone_urls() {
        let p = |u: &str| parse_url(u);
        assert_eq!(p("https://github.com/acme/mobile-app"), Some(("acme".into(), "mobile-app".into())));
        assert_eq!(p("git@github.com:kk/dotfiles.git"), Some(("kk".into(), "dotfiles".into())));
        assert_eq!(p("kk/dotfiles/"), Some(("kk".into(), "dotfiles".into())));
        assert_eq!(p("dotfiles"), None);
    }

    #[test]
    fn bad_clone_urls_say_why() {
        let mut rt = app();
        scene_clone(&mut rt.state);
        rt.state.add_repo_ui.url = TextEdit::new("not a url");
        assert!(url_error(&rt.state.add_repo_ui).is_some());
        rt.state.add_repo_ui.url = TextEdit::new("kk/dotfiles");
        assert!(url_error(&rt.state.add_repo_ui).is_none());
    }

    #[test]
    fn open_local_rejects_folders_without_git() {
        let r = crate::local::fixture::Repo::new();
        let dir = r.root.with_extension("non-git");
        std::fs::create_dir(&dir).unwrap();
        let result = crate::local::read::snapshot(&dir);
        std::fs::remove_dir(&dir).unwrap();
        assert!(result.is_err());
        assert!(crate::local::read::snapshot(&r.root).is_ok());
    }
}
