//! Settings → Remotes: the computers whose repositories Slice opens over SSH. Adds, checks
//! and removes them; the Add repository dialog picks from the same list.

use rune::{El, Tx, col, row};
use rune_kit::{Button, ButtonVariant, Field, IconButton, IconButtonVariant, Kit, TextInput};

use super::{group, page_title, setting_block, setting_row};
use crate::icons;
use crate::remote::Host;
use crate::remotes;
use crate::state::*;
use crate::theme::ty;
use crate::views::add_repo;

fn count(n: usize) -> String {
    if n == 1 { "1 repository".into() } else { format!("{n} repositories") }
}

/// What Slice last heard from `host`.
fn status(s: &State, host: &Host) -> String {
    let look = remotes::seen(s, host);
    if look.is_some_and(|l| l.running()) {
        return "Connecting…".into();
    }
    match look.and_then(|l| l.answer.as_ref()) {
        Some(Ok(l)) if l.partial => format!("Connected. At least {} found.", count(l.repos.len())),
        Some(Ok(l)) => format!("Connected. {} found.", count(l.repos.len())),
        Some(Err(e)) => e.clone(),
        None => match remotes::used_by(s, host) {
            0 => "Not checked since Slice started.".into(),
            n => format!("{} in Slice.", count(n)),
        },
    }
}

fn remote(s: &State, k: &Kit, i: usize, host: &Host) -> El {
    let used = remotes::used_by(s, host);
    let running = remotes::seen(s, host).is_some_and(|l| l.running());
    let (open, check, gone) = (host.clone(), host.clone(), host.clone());
    let controls = row()
        .gap(4.0)
        .center_y()
        .child(
            Button::new("Open repository…")
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut State, tx: &mut Tx| add_repo::open_on(s, open.clone(), tx))
                .build(k)
                .key(format!("settings/remotes/{i}/open")),
        )
        .child(
            IconButton::new(&icons::REFRESH_CW)
                .variant(IconButtonVariant::GhostMuted)
                .label(format!("Check {}", host.as_str()))
                .disabled(running)
                .on_press(move |s: &mut State, tx: &mut Tx| remotes::look(s, &check, tx))
                .build(k)
                .key(format!("settings/remotes/{i}/check")),
        )
        .child(
            IconButton::new(&icons::TRASH_2)
                .variant(IconButtonVariant::GhostMuted)
                .label(if used > 0 {
                    format!("In use by {}", count(used))
                } else {
                    format!("Remove {}", host.as_str())
                })
                .disabled(used > 0)
                .on_press(move |s: &mut State, _: &mut Tx| remotes::remove(s, &gone))
                .build(k)
                .key(format!("settings/remotes/{i}/remove")),
        );
    setting_row(&format!("settings/remotes/{i}"), host.as_str(), None, Some(&status(s, host)), controls)
}

fn add(s: &mut State, tx: &mut Tx) {
    remotes::add(s, tx);
}

pub(super) fn view(s: &State, k: &Kit) -> El {
    let hosts = remotes::all(s);
    let error = remotes::new_error(s);
    let field = Field::new()
        .control(
            TextInput::new(&s.remotes.new)
                .label("Host")
                .placeholder("devbox or user@devbox")
                .text_style(ty::MONO)
                .width(None)
                .invalid(error.is_some())
                .on_edit(|s: &mut State| &mut s.remotes.new)
                .on_submit(add)
                .build(k)
                .key("settings/remotes/host"),
        )
        .error_opt(error)
        .build(k);
    let form = row()
        .w_full()
        .gap(8.0)
        .child(col().grow(1.0).shrink().min_w(0.0).child(field))
        .child(
            Button::new("Add remote")
                .variant(ButtonVariant::Neutral)
                .on_press(add)
                .build(k)
                .key("settings/remotes/add"),
        );
    let new = group(
        "settings/remotes/new",
        "Add a remote",
        vec![setting_block(
            "settings/remotes/new-row",
            "Host",
            None,
            Some("A name from your SSH configuration, or user@host."),
            form,
        )],
    );
    let rows: Vec<_> = hosts.iter().enumerate().map(|(i, h)| remote(s, k, i, h)).collect();
    col()
        .w_full()
        .gap(28.0)
        .child(page_title("Remotes", "Open repositories on your other computers over SSH."))
        .children((!rows.is_empty()).then(|| group("settings/remotes/list", "Your remotes", rows)))
        .child(new)
}

pub fn scene(s: &mut State) {
    let host = |h: &str| Host::parse(h).expect("valid host");
    s.settings.remotes = vec![host("devbox"), host("studio"), host("kk@build.example.com")];
    s.route = Route::Settings(SettingsTab::Remotes);
    remotes::stage(s, &host("devbox"), Some(Ok(add_repo::remote::sample_listing())));
    let error = "Slice can't reach studio. Check that it's on and that ssh studio works in Terminal.";
    remotes::stage(s, &host("studio"), Some(Err(error.into())));
}

pub fn scene_empty(s: &mut State) {
    s.route = Route::Settings(SettingsTab::Remotes);
}

#[cfg(test)]
mod tests {
    use rune::{App, Env, TextEdit};

    use super::*;
    use crate::local::Location;

    #[test]
    fn remotes_are_added_and_removed_unless_a_repository_uses_them() {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
        rt.update(|s, _| super::super::open(s, SettingsTab::Remotes));
        rt.frame(0.1);
        for name in ["devbox", "studio"] {
            rt.update(|s, _| s.remotes.new = TextEdit::new(name));
            rt.frame(0.1);
            rt.click("settings/remotes/add");
            rt.frame(0.1);
        }
        let studio = Host::parse("studio").unwrap();
        let app = Location::Remote { host: studio.clone(), path: "/srv/app".into() };
        rt.update(|s, _| { s.local.paths.insert(0, app); });
        rt.frame(0.1);
        rt.click("settings/remotes/1/remove");
        rt.frame(0.1);
        assert_eq!(rt.state.settings.remotes.len(), 2, "a repository in Slice uses it");
        rt.click("settings/remotes/0/remove");
        rt.frame(0.1);
        assert_eq!(rt.state.settings.remotes, [studio.clone()]);
        rt.click("settings/remotes/0/open");
        rt.frame(0.1);
        let ui = &rt.state.add_repo_ui;
        assert!(ui.open && ui.tab == add_repo::AddTab::Remote && ui.host == Some(studio));
    }
}
