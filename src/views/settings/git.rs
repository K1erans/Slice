//! Settings → Git: identity (name and email, applied on Enter or when the field loses
//! focus, with inline email validation), default branch, clone folder and the
//! confirmations. Settings Slice can't act on yet are disabled with "Coming later".

use rune::{El, Tx, col};
use rune_kit::{Callout, Field, Kit, Select, SelectAppearance, TextInput};

use super::{group, page_title, setting_row, setting_row_later, switch, switch_later};
use crate::state::*;

const SELECT_BRANCH: &str = "settings/git/default-branch";
/// Width of the right-hand controls.
pub(super) const CONTROL_W: f32 = 240.0;

/// Why the typed email can't be used (`None`: it can, or it's empty).
fn email_error(s: &State) -> Option<&'static str> {
    let email = s.settings_ui.git_email.text.trim();
    (!email.is_empty() && !email.contains('@')).then_some("That email address is missing an @")
}

/// Apply the identity edits (Enter, or leaving a field). An invalid email stays in the
/// field with its inline error and isn't applied.
pub(super) fn apply_identity(s: &mut State, _tx: &mut Tx) {
    if s.is_local() {
        return;
    }
    s.settings.git_name = s.settings_ui.git_name.text.trim().to_owned();
    if email_error(s).is_none() {
        s.settings.git_email = s.settings_ui.git_email.text.trim().to_owned();
    }
}

/// Persist the clone folder once editing settles (Enter, blur, tab switch, navigation,
/// Done or quit), avoiding an fsync on every keystroke and keeping memory aligned with the
/// saved default.
pub(super) fn flush_clone_dir(s: &mut State) {
    if !s.settings_ui.clone_dir_dirty {
        return;
    }
    s.settings_ui.clone_dir_dirty = false;
    let trimmed = s.settings_ui.clone_dir.text.trim();
    let next = if trimmed.is_empty()
        || trimmed.len() > crate::prefs::CLONE_DIR_MAX
        || trimmed.contains(['\n', '\r', '\0'])
    {
        crate::prefs::DEFAULT_CLONE_DIR.to_owned()
    } else {
        trimmed.to_owned()
    };
    if s.settings_ui.clone_dir.text != next {
        s.settings_ui.clone_dir = rune::TextEdit::new(&next);
    }
    if s.settings.clone_dir != next {
        s.settings.clone_dir = next;
    }
    s.save_prefs();
}

fn apply_clone_dir(s: &mut State, _tx: &mut Tx) {
    flush_clone_dir(s);
}

pub(super) fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let st = &s.settings;
    let ui = &s.settings_ui;
    let missing = st.git_name.is_empty() || st.git_email.is_empty();

    let name = TextInput::new(&ui.git_name)
        .label("Name")
        .placeholder("Your Name")
        .width(Some(CONTROL_W))
        .on_edit(|s: &mut State| &mut s.settings_ui.git_name)
        .on_submit(apply_identity)
        .on_blur(apply_identity)
        .build(k)
        .key("settings/git/name");
    let err = email_error(s);
    let email = col().w(CONTROL_W).child(
        Field::new()
            .control(
                TextInput::new(&ui.git_email)
                    .label("Email")
                    .placeholder("you@example.com")
                    .width(None)
                    .invalid(err.is_some())
                    .on_edit(|s: &mut State| &mut s.settings_ui.git_email)
                    .on_submit(apply_identity)
                    .on_blur(apply_identity)
                    .build(k)
                    .key("settings/git/email"),
            )
            .error_opt(err)
            .build(k),
    );

    let identity = group(
        "settings/git/identity",
        if s.is_local() { "Identity for this repository" } else { "Identity" },
        vec![
            setting_row("settings/git/name-row", "Name", Some("user.name"), Some("Shown as the author of your commits."), name),
            setting_row(
                "settings/git/email-row",
                "Email",
                Some("user.email"),
                Some("Use the address on your GitHub account so commits link to you."),
                email,
            ),
        ],
    );

    let branch = Select::new(SELECT_BRANCH, crate::prefs::DEFAULT_BRANCHES)
        .current(Some(st.default_branch.as_str()))
        .label("Default branch")
        .appearance(SelectAppearance::Field)
        .width(CONTROL_W)
        .open(ui.open_select == Some(SELECT_BRANCH))
        .on_toggle(|s: &mut State| {
            let ui = &mut s.settings_ui;
            ui.open_select = if ui.open_select == Some(SELECT_BRANCH) { None } else { Some(SELECT_BRANCH) };
        })
        .on_close(|s: &mut State| s.settings_ui.open_select = None)
        .on_choose(|s: &mut State, v: &str, _: &mut Tx| {
            s.settings.default_branch = v.to_owned();
            s.save_prefs();
            s.settings_ui.open_select = None;
        })
        .build(k, layer);
    let clone_dir = TextInput::new(&ui.clone_dir)
        .label("Clone folder")
        .placeholder("~/Code")
        .leading_icon(&crate::icons::FOLDER)
        .text_style(crate::theme::ty::MONO)
        .width(Some(CONTROL_W))
        .on_edit(|s: &mut State| &mut s.settings_ui.clone_dir)
        .on_change(|s: &mut State, _: &mut Tx| {
            s.settings.clone_dir = s.settings_ui.clone_dir.text.trim().to_owned();
            s.settings_ui.clone_dir_dirty = true;
        })
        .on_submit(apply_clone_dir)
        .on_blur(apply_clone_dir)
        .build(k)
        .key("settings/git/clone-dir");

    let has_remote = s.local.target.as_ref().is_some_and(|t| t.remote.is_some());
    let running = s.local.auto_fetch.running_for(s.local.location());
    let auto_fetch_help = s
        .local
        .auto_fetch
        .settings_helper(st.auto_fetch, has_remote, running);

    let repos = group(
        "settings/git/repositories",
        "Repositories",
        vec![
            setting_row(
                "settings/git/default-branch-row",
                "Default branch",
                Some("init.defaultBranch"),
                Some("The first branch of repositories you create."),
                branch,
            ),
            setting_row(
                "settings/git/clone-dir-row",
                "Clone folder",
                None,
                Some("Where Add repository → Clone puts new clones."),
                clone_dir,
            ),
            setting_row(
                "settings/git/auto-fetch-row",
                "Fetch automatically",
                None,
                Some(&auto_fetch_help),
                switch(k, "settings/git/auto-fetch", "Fetch automatically", st.auto_fetch, |s| {
                    s.settings.auto_fetch = !s.settings.auto_fetch;
                    s.save_prefs();
                    crate::local::auto_fetch::toggled(s);
                }),
            ),
        ],
    );
    let confirm = group(
        "settings/git/confirmations",
        "Ask before",
        vec![
            setting_row(
                "settings/git/confirm-discard-row",
                "Discarding changes",
                None,
                Some("Discarded changes cannot be brought back."),
                if s.is_local() {
                    switch_later(k, "settings/git/confirm-discard", "Always confirm local discards", true)
                } else {
                    switch(k, "settings/git/confirm-discard", "Confirm before discarding changes", st.confirm_discard, |s| {
                        s.settings.confirm_discard = !s.settings.confirm_discard;
                        s.save_prefs();
                    })
                },
            ),
            setting_row_later(
                k,
                "settings/git/confirm-force-push-row",
                "Force pushing",
                None,
                Some("A force push rewrites the branch on origin for everyone."),
                switch_later(k, "settings/git/confirm-force-push", "Confirm before force pushing", st.confirm_force_push),
            ),
        ],
    );

    let warning = missing.then(|| {
        Callout::warning()
            .title("Commits need a name and an email")
            .description("Git records them as the author of every commit. Slice won't commit until both are set.")
            .build(k)
            .key("settings/git/warning")
    });

    col()
        .w_full()
        .gap(28.0)
        .child(page_title("Git", "Your identity and how Slice works with repositories."))
        .children(warning)
        .child(identity)
        .children(s.is_local().then(|| {
            rune_kit::Button::new("Save repository identity")
                .disabled(
                    s.local.busy()
                        || ui.git_name.text.trim().is_empty()
                        || ui.git_email.text.trim().is_empty()
                        || email_error(s).is_some(),
                )
                .on_press(|s: &mut State, tx: &mut Tx| {
                    let name = s.settings_ui.git_name.text.trim().to_owned();
                    let email = s.settings_ui.git_email.text.trim().to_owned();
                    crate::local::dispatch(s, crate::local::Action::Identity(name, email), tx)
                })
                .build(k)
                .key("settings/git/save-identity")
        }))
        .child(group(
            "settings/git/changes",
            "Changes",
            vec![setting_row(
                "settings/git/staging-row",
                "Staging view",
                None,
                Some("Both views use the same Git index."),
                rune_kit::SegmentedControl::new(&["Checkboxes", "Staged / Unstaged"], Some(usize::from(s.local.separate)))
                    .fit()
                    .label("Staging view")
                    .on_pick(|s: &mut State, i: usize, _: &mut Tx| s.local.set_separate(i == 1))
                    .build(k)
                    .key("settings/git/staging"),
            )],
        ))
        .child(repos)
        .child(confirm)
}
