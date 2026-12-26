//! Settings → Merge App, headless: the Apps this Slice set up with their status and Pause everything, and the Set up
//! form and its steps. The model's state is set directly; no click here reaches SSH, GitHub or a browser (links are
//! only recorded by the headless runtime).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rune::{Runtime, TextEdit};
use slice_core::merge_app::{
    AppName, Entry, Grant, Login, Owner, Pauser, RepoName, Service, Status, install_url,
};

use super::history_ui::{shows, texts};
use super::{run, type_text};
use crate::local::Location;
use crate::local::Result as LocalResult;
use crate::merge_app::calls::{self, Calls, Change};
use crate::merge_app::{Reading, SetUp, Setup, Step};
use crate::remote::Host;
use crate::remote::merge_app::{BuildId, InstallFailed, OnServer};
use crate::state::{SettingsTab, State};

fn app() -> Runtime<State> {
    let mut rt =
        rune::App::new(crate::spec()).headless_runtime((1440.0, 2000.0), rune::Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

fn open(rt: &mut Runtime<State>) {
    rt.update(|s, _| crate::views::settings::open(s, SettingsTab::ServerApps));
    run(rt, 0.2);
}

fn set_up(owner: &str, name: &str, host: &str) -> SetUp {
    SetUp {
        owner: owner.into(),
        app: AppName::parse(name).unwrap(),
        app_id: 7,
        host: Host::parse(host).unwrap(),
        replaced_by: None,
    }
}

fn status(app: &SetUp) -> Status {
    Status {
        app: app.app.clone(),
        app_id: app.app_id,
        version: "0.1.0".into(),
        build: None,
        service: Service::Running,
        interval_secs: 30,
        last_poll: Some(1_000 - 12),
        last_error: None,
        pause: Default::default(),
        linger: Some(true),
        now: 1_000,
    }
}

fn read(value: Status) -> Reading<Status> {
    Reading::Read {
        value,
        at: Instant::now(),
        again: false,
    }
}

/// The text of the element keyed `key`, or of the first text inside it.
fn text_at(rt: &Runtime<State>, key: &str) -> Option<String> {
    let all = rt.elements();
    let i = all
        .iter()
        .position(|e| !e.exiting && e.key.as_deref() == Some(key))?;
    if let Some(t) = &all[i].text {
        return Some(t.clone());
    }
    let path = &all[i].path;
    all.iter()
        .filter(|e| e.path.starts_with(path.as_str()) && e.path != *path)
        .find_map(|e| e.text.clone())
}

fn with_setup(rt: &mut Runtime<State>, step: Step) {
    rt.update(|s, _| {
        s.merge_apps.setup = Some(Setup {
            owner: "acme".into(),
            host: Host::parse("devbox").unwrap(),
            step,
        })
    });
    open(rt);
}

fn field(rt: &Runtime<State>) -> (String, String) {
    let ui = &rt.state.settings_ui.server_apps;
    (ui.owner.text.clone(), ui.host.text.clone())
}

// ---------------------------------------------------------------------------
// The form

#[test]
fn with_no_app_the_page_says_so_and_offers_the_form() {
    let mut rt = app();
    open(&mut rt);
    assert!(
        rt.find("settings/server-apps/empty").is_some(),
        "{:?}",
        texts(&rt)
    );
    assert!(rt.find("settings/server-apps/owner").is_some());
    assert!(rt.find("settings/server-apps/create").is_some());
    assert_eq!(
        field(&rt),
        (String::new(), String::new()),
        "no GitHub account and no remote repository: nothing to suggest"
    );
}

#[test]
fn fields_typed_by_hand_survive_leaving_and_opening_the_page() {
    let mut rt = app();
    rt.update(|s, _| {
        s.local.paths.insert(
            0,
            Location::Remote {
                host: Host::parse("devbox").unwrap(),
                path: "/srv/a".into(),
            },
        );
    });
    open(&mut rt);
    assert_eq!(
        field(&rt).1,
        "devbox",
        "an empty server takes the known one"
    );
    rt.update(|s, _| {
        s.settings_ui.server_apps.owner = TextEdit::new("someone-else");
        s.settings_ui.server_apps.host = TextEdit::new("other-box");
    });
    rt.update(|s, _| crate::views::settings::open(s, SettingsTab::Git));
    run(&mut rt, 0.2);
    open(&mut rt);
    assert_eq!(
        field(&rt),
        ("someone-else".to_owned(), "other-box".to_owned())
    );
}

#[test]
fn servers_of_remote_repositories_are_offered_once_each_and_fill_the_field() {
    let mut rt = app();
    rt.update(|s, _| {
        let remote = |host: &str, path: &str| Location::Remote {
            host: Host::parse(host).unwrap(),
            path: path.into(),
        };
        s.local.paths.insert(0, remote("devbox", "/srv/a"));
        s.local.paths.insert(1, remote("build-01", "/srv/b"));
        s.local.paths.insert(2, remote("devbox", "/srv/c"));
        s.local
            .paths
            .insert(3, Location::Local("/home/kk/x".into()));
    });
    open(&mut rt);
    let choices: Vec<String> = (0..6)
        .filter_map(|i| text_at(&rt, &format!("settings/server-apps/host-choice/{i}")))
        .collect();
    assert_eq!(
        choices,
        ["build-01", "devbox"],
        "sorted, each host once, no local path"
    );
    assert_eq!(
        field(&rt).1,
        "build-01",
        "an empty server takes the first one"
    );
    rt.click("settings/server-apps/host-choice/1");
    run(&mut rt, 0.1);
    assert_eq!(field(&rt).1, "devbox");
}

#[test]
fn many_servers_offer_at_most_six_choices() {
    let mut rt = app();
    rt.update(|s, _| {
        for i in 0..40 {
            s.local.paths.insert(
                i,
                Location::Remote {
                    host: Host::parse(&format!("host-{i:02}")).unwrap(),
                    path: "/srv".into(),
                },
            );
        }
    });
    open(&mut rt);
    assert!(rt.find("settings/server-apps/host-choice/5").is_some());
    assert!(rt.find("settings/server-apps/host-choice/6").is_none());
}

#[test]
fn a_bad_server_or_owner_says_why_and_create_does_nothing() {
    let mut rt = app();
    open(&mut rt);
    rt.click("settings/server-apps/host");
    run(&mut rt, 0.1);
    type_text(&mut rt, "dev box");
    assert!(
        shows(&rt, "A host can't contain spaces or control characters."),
        "{:?}",
        texts(&rt)
    );
    rt.update(|s, _| s.settings_ui.server_apps.host = TextEdit::new("h".repeat(300)));
    run(&mut rt, 0.1);
    assert!(shows(&rt, "A host can't be longer than 255 characters."));
    rt.update(|s, _| s.settings_ui.server_apps.host = TextEdit::new("-oProxyCommand=x"));
    run(&mut rt, 0.1);
    assert!(shows(&rt, "A host can't start with “-”."));

    rt.click("settings/server-apps/owner");
    run(&mut rt, 0.1);
    type_text(&mut rt, "-acme");
    let owner_error = "A GitHub account name has only letters, digits, - and _, at most 39.";
    assert!(shows(&rt, owner_error));
    rt.update(|s, _| s.settings_ui.server_apps.owner = TextEdit::new("a".repeat(40)));
    run(&mut rt, 0.1);
    assert!(shows(&rt, owner_error), "too long");
    rt.update(|s, _| s.settings_ui.server_apps.owner = TextEdit::new("acme/slice"));
    run(&mut rt, 0.1);
    assert!(shows(&rt, owner_error), "a repository isn't an owner");

    // Pressing Create with a bad field starts nothing (the model would panic until lane M lands; it stays untouched).
    rt.click("settings/server-apps/create");
    run(&mut rt, 0.1);
    assert!(rt.state.merge_apps.setup.is_none());
}

#[test]
fn empty_and_space_only_fields_show_no_error_and_create_does_nothing() {
    let mut rt = app();
    open(&mut rt);
    rt.update(|s, _| {
        s.settings_ui.server_apps.owner = TextEdit::new("   ");
        s.settings_ui.server_apps.host = TextEdit::new("");
    });
    run(&mut rt, 0.1);
    assert!(
        !shows(&rt, "Enter a host."),
        "no error before anything is typed"
    );
    rt.click("settings/server-apps/create");
    run(&mut rt, 0.1);
    assert!(rt.state.merge_apps.setup.is_none());
}

#[test]
fn padded_fields_are_accepted() {
    let mut rt = app();
    rt.update(|s, _| {
        s.settings_ui.server_apps.owner = TextEdit::new("  acme ");
        s.settings_ui.server_apps.host = TextEdit::new(" kk@devbox  ");
    });
    open(&mut rt);
    let all = texts(&rt);
    assert!(
        !all.iter()
            .any(|t| t.starts_with("A host") || t.starts_with("A GitHub account")),
        "{all:?}"
    );
}

#[test]
fn an_owner_that_already_has_an_app_says_setup_again_makes_a_new_app_and_keeps_the_old_one_listed()
{
    let mut rt = app();
    rt.update(|s, _| {
        let a = set_up("Acme", "slice-merge-acme", "devbox");
        s.merge_apps.status.insert(a.app.clone(), read(status(&a)));
        s.merge_apps.list = vec![a];
        s.settings_ui.server_apps.owner = TextEdit::new("acme");
    });
    open(&mut rt);
    assert!(shows(
        &rt,
        "Acme already has slice-merge-acme on devbox. Setting up again creates a new App; the old one stays listed until you stop and remove it."
    ));
}

// ---------------------------------------------------------------------------
// The list

#[test]
fn each_app_shows_its_status_sentence_loading_or_error() {
    let mut rt = app();
    let (a, b, c) = (
        set_up("kk", "slice-merge-kk", "devbox"),
        set_up("acme", "slice-merge-acme", "build-01"),
        set_up("labs", "slice-merge-labs", "devbox"),
    );
    let st = status(&a);
    let sentence = st.sentence("devbox");
    rt.update(|s, _| {
        s.merge_apps.status.insert(a.app.clone(), read(st));
        s.merge_apps.status.insert(b.app.clone(), Reading::Loading);
        s.merge_apps.list = vec![a, b];
    });
    open(&mut rt);
    // Added after the page opened: opening reads a failed status again, and that call is the model's.
    rt.update(|s, _| {
        s.merge_apps.status.insert(
            c.app.clone(),
            Reading::Failed("The merge App isn't installed on devbox.".into()),
        );
        s.merge_apps.list.push(c);
    });
    run(&mut rt, 0.1);
    let status_of = |name: &str| text_at(&rt, &format!("settings/server-apps/app/{name}/status"));
    assert_eq!(status_of("slice-merge-kk"), Some(sentence));
    assert_eq!(
        status_of("slice-merge-acme").as_deref(),
        Some("Reading its status on build-01…")
    );
    assert_eq!(
        status_of("slice-merge-labs").as_deref(),
        Some("The merge App isn't installed on devbox.")
    );
    assert!(rt.find("settings/server-apps/server/devbox").is_some());
    assert!(rt.find("settings/server-apps/server/build-01").is_some());
    assert!(shows(&rt, "kk"));
}

#[test]
fn a_paused_app_says_who_paused_and_offers_resume() {
    let mut rt = app();
    let a = set_up("acme", "slice-merge-acme", "devbox");
    let mut st = status(&a);
    st.pause.all = Some(Pauser {
        by: "kk".into(),
        at: st.now - 5 * 60,
        keep_updating_branches: false,
    });
    rt.update(|s, _| {
        s.merge_apps.status.insert(a.app.clone(), read(st));
        s.merge_apps.list = vec![a];
    });
    open(&mut rt);
    assert_eq!(
        text_at(&rt, "settings/server-apps/app/slice-merge-acme/paused").as_deref(),
        Some("Everything is paused by kk · 5 min ago")
    );
    assert_eq!(
        text_at(&rt, "settings/server-apps/app/slice-merge-acme/pause").as_deref(),
        Some("Resume everything")
    );
}

#[test]
fn a_pause_that_keeps_updating_branches_says_so_and_the_switch_shows_only_while_running() {
    let mut rt = app();
    let a = set_up("acme", "slice-merge-acme", "devbox");
    let mut st = status(&a);
    st.pause.all = Some(Pauser {
        by: "kk".into(),
        at: st.now - 5 * 60,
        keep_updating_branches: true,
    });
    rt.update(|s, _| {
        s.merge_apps.status.insert(a.app.clone(), read(st));
        s.merge_apps.list = vec![a];
    });
    open(&mut rt);
    assert_eq!(
        text_at(&rt, "settings/server-apps/app/slice-merge-acme/paused").as_deref(),
        Some("Everything is paused by kk · 5 min ago · still updating branches")
    );
    assert!(text_at(&rt, "settings/server-apps/app/slice-merge-acme/keep-updating").is_none());

    let mut rt = app();
    let a = set_up("acme", "slice-merge-acme", "devbox");
    let st = status(&a);
    rt.update(|s, _| {
        s.merge_apps.status.insert(a.app.clone(), read(st));
        s.merge_apps.list = vec![a];
    });
    open(&mut rt);
    let key = "settings/server-apps/app/slice-merge-acme/keep-updating";
    assert!(
        text_at(&rt, key).is_some(),
        "the switch shows beside Pause everything"
    );
    let acme = AppName::parse("slice-merge-acme").unwrap();
    assert!(!rt.state.merge_apps.keeps_updating_branches(&acme));
    rt.click(&format!("{key}/label"));
    run(&mut rt, 0.1);
    assert!(
        rt.state.merge_apps.keeps_updating_branches(&acme),
        "the label toggles it too"
    );
}

#[test]
fn a_pause_on_its_way_shows_on_its_app_and_its_error_shows_after() {
    let mut rt = app();
    let a = set_up("acme", "slice-merge-acme", "devbox");
    rt.update(|s, _| {
        s.merge_apps.status.insert(a.app.clone(), read(status(&a)));
        s.merge_apps.sending = Some(crate::merge_app::Sending {
            app: a.app.clone(),
            repo: None,
            pause: true,
        });
        s.merge_apps.list = vec![a];
    });
    open(&mut rt);
    let key = "settings/server-apps/app/slice-merge-acme/pause";
    assert_eq!(text_at(&rt, key).as_deref(), Some("Pausing…"));
    rt.click(key);
    run(&mut rt, 0.1);
    assert!(rt.state.merge_apps.sending.is_some(), "no second send");

    rt.update(|s, _| {
        s.merge_apps.sending = None;
        s.merge_apps.send_error = Some("Slice couldn't reach devbox.".into());
    });
    run(&mut rt, 0.1);
    assert_eq!(text_at(&rt, key).as_deref(), Some("Pause everything"));
    assert!(shows(&rt, "Slice couldn't reach devbox."));
}

#[test]
fn without_a_github_login_pause_is_off_and_says_why() {
    let mut rt = app();
    let a = set_up("acme", "slice-merge-acme", "devbox");
    rt.update(|s, _| {
        s.merge_apps.status.insert(a.app.clone(), read(status(&a)));
        s.merge_apps.list = vec![a];
    });
    open(&mut rt);
    assert!(rt.find("settings/server-apps/no-login").is_some());
    rt.click("settings/server-apps/app/slice-merge-acme/pause");
    run(&mut rt, 0.1);
    assert!(rt.state.merge_apps.sending.is_none());
}

#[test]
fn an_unreadable_list_says_so_in_one_line() {
    let mut rt = app();
    rt.update(|s, _| {
        s.merge_apps.store_error =
            Some("Slice couldn't read merge-apps.json (trailing comma).".into());
    });
    open(&mut rt);
    assert_eq!(
        text_at(&rt, "settings/server-apps/store-error").as_deref(),
        Some("Slice couldn't read merge-apps.json (trailing comma).")
    );
}

#[test]
fn install_on_repositories_opens_the_apps_install_page() {
    let mut rt = app();
    let a = set_up("acme", "slice-merge-acme", "devbox");
    let name = a.app.clone();
    rt.update(|s, _| {
        s.merge_apps.status.insert(a.app.clone(), read(status(&a)));
        s.merge_apps.list = vec![a];
    });
    open(&mut rt);
    rt.take_url_requests();
    rt.click("settings/server-apps/app/slice-merge-acme/install");
    run(&mut rt, 0.1);
    let urls = rt.take_url_requests();
    assert_eq!(urls, [install_url(&name)]);
}

#[test]
fn a_fresh_status_is_not_read_again_when_the_page_opens() {
    // `refresh` is the model's; a call would reach it. A fresh or loading read must not.
    let mut rt = app();
    let (a, b) = (
        set_up("kk", "slice-merge-kk", "devbox"),
        set_up("acme", "slice-merge-acme", "devbox"),
    );
    rt.update(|s, _| {
        s.merge_apps.status.insert(a.app.clone(), read(status(&a)));
        s.merge_apps.status.insert(b.app.clone(), Reading::Loading);
        s.merge_apps.list = vec![a, b];
    });
    open(&mut rt);
    assert!(rt.find("settings/server-apps/app/slice-merge-kk").is_some());
    let kk = AppName::parse("slice-merge-kk").unwrap();
    assert!(matches!(
        rt.state.merge_apps.status.get(&kk),
        Some(Reading::Read { again: false, .. })
    ));
}

// ---------------------------------------------------------------------------
// The steps

#[test]
fn creating_offers_github_again_and_hides_the_form() {
    let mut rt = app();
    let url = "http://127.0.0.1:49152/start?state=abc";
    with_setup(&mut rt, Step::Creating { url: url.into() });
    assert!(rt.find("settings/server-apps/step/creating").is_some());
    assert!(rt.find("settings/server-apps/owner").is_none());
    assert!(rt.find("settings/server-apps/cancel").is_some());
    rt.take_url_requests();
    rt.click("settings/server-apps/reopen");
    run(&mut rt, 0.1);
    let urls = rt.take_url_requests();
    assert_eq!(urls, [url]);
}

#[test]
fn deploying_names_the_host_and_offers_nothing_to_press() {
    let mut rt = app();
    with_setup(&mut rt, Step::Deploying);
    assert!(shows(&rt, "Installing the merge App on devbox"));
    assert!(rt.find("settings/server-apps/cancel").is_none());
    assert!(rt.find("settings/server-apps/create").is_none());
    assert!(
        rt.find("settings/server-apps/app/slice-merge-acme/again")
            .is_none()
    );
}

#[test]
fn done_shows_the_status_and_installs_on_repositories() {
    let mut rt = app();
    let a = set_up("acme", "slice-merge-acme", "devbox");
    let st = status(&a);
    let sentence = st.sentence("devbox");
    let name = a.app.clone();
    with_setup(
        &mut rt,
        Step::Done {
            set_up: a,
            status: Box::new(st),
        },
    );
    assert_eq!(
        text_at(&rt, "settings/server-apps/done/status"),
        Some(sentence)
    );
    rt.take_url_requests();
    rt.click("settings/server-apps/done/install");
    run(&mut rt, 0.1);
    let urls = rt.take_url_requests();
    assert_eq!(urls, [install_url(&name)]);
}

#[test]
fn failed_shows_the_sentence_and_try_again() {
    let mut rt = app();
    with_setup(&mut rt, Step::Failed("Slice couldn't reach devbox.".into()));
    assert_eq!(
        text_at(&rt, "settings/server-apps/failed/error").as_deref(),
        Some("Slice couldn't reach devbox.")
    );
    assert!(rt.find("settings/server-apps/retry").is_some());
    assert!(rt.find("settings/server-apps/close").is_some());
}

#[test]
fn a_server_that_cant_be_checked_offers_set_up_anyway_and_says_the_risk() {
    let mut rt = app();
    rt.update(|s, _| crate::views::settings::server_apps::scene_unchecked(s));
    run(&mut rt, 0.2);
    assert!(
        text_at(&rt, "settings/server-apps/failed/error").is_some_and(|t| t.contains("build-01"))
    );
    assert!(
        text_at(&rt, "settings/server-apps/unchecked/risk")
            .is_some_and(|t| t.contains("may have put an App on build-01") && t.contains("on devbox"))
    );
    for button in ["retry", "anyway", "close"] {
        assert!(rt.find(&format!("settings/server-apps/{button}")).is_some(), "{button}");
    }
    // Any other failure has nothing to skip.
    with_setup(&mut rt, Step::Failed("Slice couldn't reach devbox.".into()));
    assert!(rt.find("settings/server-apps/anyway").is_none());
}

#[test]
fn set_up_again_is_off_while_a_setup_runs() {
    let mut rt = app();
    let a = set_up("acme", "slice-merge-acme", "devbox");
    rt.update(|s, _| {
        s.merge_apps.status.insert(a.app.clone(), read(status(&a)));
        s.merge_apps.list = vec![a];
    });
    with_setup(
        &mut rt,
        Step::Creating {
            url: "http://127.0.0.1:1/".into(),
        },
    );
    // A click on the disabled button must not reach the model.
    rt.click("settings/server-apps/app/slice-merge-acme/again");
    run(&mut rt, 0.1);
    assert!(matches!(
        rt.state.merge_apps.setup.as_ref().map(|s| &s.step),
        Some(Step::Creating { .. })
    ));
}

#[test]
fn preparing_names_the_server_and_offers_cancel() {
    let mut rt = app();
    with_setup(&mut rt, Step::Preparing);
    assert!(shows(&rt, "Getting devbox ready"));
    assert!(rt.find("settings/server-apps/cancel").is_some());
    assert!(rt.find("settings/server-apps/create").is_none());
}

#[test]
fn a_failed_setup_whose_code_is_kept_says_try_again_installs_that_app() {
    let mut rt = app();
    rt.update(|s, _| crate::views::settings::server_apps::scene_failed_kept(s));
    run(&mut rt, 0.2);
    assert!(rt.find("settings/server-apps/failed/kept").is_some());
    assert!(rt.find("settings/server-apps/retry").is_some());
    // Without a kept code, no such line.
    with_setup(&mut rt, Step::Failed("Slice couldn't reach devbox.".into()));
    rt.update(|s, _| s.merge_apps = Default::default());
    with_setup(&mut rt, Step::Failed("Slice couldn't reach devbox.".into()));
    assert!(rt.find("settings/server-apps/failed/kept").is_none());
}

#[test]
fn an_unfinished_install_shows_its_error_and_finish_install_upgrades_the_app() {
    let fake = Upgrades::install();
    let mut rt = app();
    rt.update(|s, _| crate::views::settings::server_apps::scene_unfinished(s));
    run(&mut rt, 0.2);
    assert!(shows(&rt, "slice-merge-acme isn't running yet"));
    assert!(
        text_at(&rt, "settings/server-apps/unfinished/error")
            .is_some_and(|t| t.contains("Failed to connect to bus"))
    );
    rt.click("settings/server-apps/finish");
    run(&mut rt, 0.1);
    assert_eq!(
        rt.state.merge_apps.upgrading,
        Some(AppName::parse("slice-merge-acme").unwrap())
    );
    assert!(shows(&rt, "Finishing…"));
    finish(&mut rt, &fake);
    run(&mut rt, 0.1);
    assert!(
        rt.state.merge_apps.setup.is_none(),
        "finished: the form is back"
    );
    assert!(
        fake.calls()
            .contains(&"upgrade devbox slice-merge-acme".to_string())
    );
}

#[test]
fn an_install_that_lost_the_key_offers_forget_not_finish_and_forget_takes_it_off_the_list() {
    let fake = Upgrades::install();
    // Status reads answer at once (and fail, as the lost App's does).
    fake.go.store(true, Ordering::SeqCst);
    let mut rt = app();
    rt.update(|s, _| crate::views::settings::server_apps::scene_unfinished_lost(s));
    run(&mut rt, 0.2);
    assert!(shows(&rt, "slice-merge-acme-2 can't run"));
    assert!(
        rt.find("settings/server-apps/finish").is_none(),
        "no Finish install"
    );
    assert!(
        text_at(&rt, "settings/server-apps/unfinished/lost")
            .is_some_and(|t| t.contains("its key never reached devbox")
                && t.contains("Developer settings → GitHub Apps → slice-merge-acme-2 → Advanced"))
    );
    // Its row, whose status read failed, has a way out too.
    let lost = "settings/server-apps/app/slice-merge-acme-2";
    assert!(rt.find(&format!("{lost}/remove")).is_some());

    rt.click("settings/server-apps/forget");
    for _ in 0..200 {
        if rt.state.merge_apps.removing.is_none() {
            break;
        }
        run(&mut rt, 0.02);
    }
    run(&mut rt, 0.1);
    assert!(
        fake.calls()
            .contains(&"uninstall devbox slice-merge-acme-2".to_string())
    );
    assert!(rt.find(lost).is_none(), "forgotten");
    assert!(rt.state.merge_apps.setup.is_none(), "the setup is over");
    assert!(rt.find("settings/server-apps/removed").is_some());
    assert!(rt.find("settings/server-apps/app/slice-merge-acme").is_some());
}

#[test]
fn a_replaced_app_says_it_still_runs_and_stop_and_remove_asks_then_forgets_it() {
    let fake = Upgrades::install();
    let mut rt = app();
    rt.update(|s, _| crate::views::settings::server_apps::scene_replaced(s));
    run(&mut rt, 0.2);
    let row = "settings/server-apps/app/slice-merge-kk";
    assert!(
        rt.find(&format!("{row}/replaced")).is_some(),
        "the Replaced badge"
    );
    assert!(shows(
        &rt,
        "Replaced by slice-merge-kk-2, but it still runs on devbox and can merge. Stop it there, then delete it on GitHub."
    ));
    // The new App has its usual controls, the old one only Stop and remove.
    assert!(rt.find(&format!("{row}/pause")).is_none());
    assert!(
        rt.find("settings/server-apps/app/slice-merge-kk-2/pause")
            .is_some()
    );
    assert_eq!(
        rt.state
            .merge_apps
            .for_owner("kk")
            .map(|a| a.app.to_string()),
        Some("slice-merge-kk-2".into())
    );

    rt.click(&format!("{row}/remove"));
    run(&mut rt, 0.1);
    assert!(
        rt.find("settings/server-apps/confirm-remove/confirm")
            .is_some()
    );
    assert!(fake.calls().is_empty(), "nothing before the confirmation");
    rt.click("settings/server-apps/confirm-remove/cancel");
    run(&mut rt, 0.1);
    assert!(
        rt.find("settings/server-apps/confirm-remove/confirm")
            .is_none()
    );

    rt.click(&format!("{row}/remove"));
    run(&mut rt, 0.1);
    rt.click("settings/server-apps/confirm-remove/confirm");
    for _ in 0..200 {
        if rt.state.merge_apps.removing.is_none() {
            break;
        }
        run(&mut rt, 0.02);
    }
    run(&mut rt, 0.1);
    assert_eq!(fake.calls(), ["uninstall devbox slice-merge-kk"]);
    assert!(rt.find(row).is_none(), "forgotten");
    assert!(rt.find("settings/server-apps/removed").is_some());
    assert!(shows(
        &rt,
        "slice-merge-kk is stopped on devbox and its folder there is kept aside. Delete it on GitHub too: Developer settings → GitHub Apps → slice-merge-kk → Advanced."
    ));
    rt.click("settings/server-apps/removed/dismiss");
    run(&mut rt, 0.1);
    assert!(rt.find("settings/server-apps/removed").is_none());
}

/// Fake merge App calls for pressing Upgrade: an upgrade (and a status read) waits until `go` is set, then succeeds
/// (the read fails); setups fail. Each call is recorded.
#[derive(Default)]
pub(super) struct Upgrades {
    pub(super) go: AtomicBool,
    pub(super) calls: Mutex<Vec<String>>,
}

impl Upgrades {
    /// Installs a new one as this test thread's calls.
    pub(super) fn install() -> Arc<Upgrades> {
        let fake = Arc::new(Upgrades::default());
        calls::install(fake.clone());
        fake
    }

    fn wait(&self, call: String) {
        self.calls.lock().unwrap().push(call);
        while !self.go.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    pub(super) fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Calls for Upgrades {
    fn org(&self, login: &str) -> LocalResult<bool> {
        self.calls.lock().unwrap().push(format!("org {login}"));
        Err("no".into())
    }
    fn create(&self, _: &Owner, _: &dyn Fn(String), _: &AtomicBool) -> LocalResult<String> {
        Err("no".into())
    }
    fn stage(&self, _: &Host) -> LocalResult<BuildId> {
        Ok(BuildId::of(b"staged"))
    }
    fn install(&self, _: &Host, _: &BuildId, _: &Grant) -> Result<Status, InstallFailed> {
        Err(InstallFailed {
            error: "no".into(),
            code_spent: true,
            app: None,
            key_saved: false,
            unsure: false,
        })
    }
    fn apps(&self, _: &Host, _: &BuildId) -> LocalResult<Vec<OnServer>> {
        Ok(Vec::new())
    }
    fn uninstall(&self, host: &Host, app: &AppName) -> LocalResult<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("uninstall {} {app}", host.as_str()));
        Ok(())
    }
    fn upgrade(&self, host: &Host, app: &AppName) -> LocalResult<()> {
        self.wait(format!("upgrade {} {app}", host.as_str()));
        Ok(())
    }
    fn status(&self, host: &Host, app: &AppName) -> LocalResult<Status> {
        self.wait(format!("status {} {app}", host.as_str()));
        Err("no".into())
    }
    fn pause(
        &self,
        _: &Host,
        _: &AppName,
        _: Option<&RepoName>,
        _: &Login,
        _: Change,
    ) -> LocalResult<()> {
        Err("no".into())
    }
    fn log(&self, _: &Host, _: &AppName, _: &RepoName, _: usize) -> LocalResult<Vec<Entry>> {
        Err("no".into())
    }
    fn dir(&self) -> Option<std::path::PathBuf> {
        None
    }
}

/// Lets `fake`'s calls answer and waits until no upgrade runs.
pub(super) fn finish(rt: &mut Runtime<State>, fake: &Upgrades) {
    fake.go.store(true, Ordering::SeqCst);
    for _ in 0..200 {
        if rt.state.merge_apps.upgrading.is_none() {
            return;
        }
        run(rt, 0.02);
    }
    panic!("the upgrade never finished");
}

#[test]
fn upgrade_shows_only_when_the_app_runs_another_version_and_pressing_it_starts_the_upgrade() {
    use crate::views::settings::server_apps as page;
    let fake = Upgrades::install();
    let mut rt = app();
    let key = "settings/server-apps/server/devbox/upgrade";
    rt.update(|s, _| page::scene_current(s));
    run(&mut rt, 0.2);
    assert!(rt.find(key).is_none(), "same version: no Upgrade");
    rt.update(|s, _| page::scene_upgrade(s));
    run(&mut rt, 0.2);
    assert!(rt.find(key).is_some());
    rt.click(key);
    run(&mut rt, 0.1);
    let kk = AppName::parse("slice-merge-kk").unwrap();
    assert_eq!(rt.state.merge_apps.upgrading, Some(kk));
    assert_eq!(text_at(&rt, key).as_deref(), Some("Upgrading…"));
    // Neither Set up again nor Create on GitHub starts a second install while it runs.
    rt.click("settings/server-apps/app/slice-merge-kk/again");
    run(&mut rt, 0.1);
    rt.click("settings/server-apps/create");
    run(&mut rt, 0.1);
    assert!(rt.state.merge_apps.setup.is_none(), "no setup started");
    finish(&mut rt, &fake);
    assert_eq!(fake.calls()[0], "upgrade devbox slice-merge-kk");
    assert!(!fake.calls().iter().any(|c| c.starts_with("org")));
}

/// A same-build App whose service isn't running (an unfinished setup closed, or a stopped service) gets Finish
/// install on its row, which upgrades it in place; a running one doesn't.
#[test]
fn a_stopped_app_of_this_build_offers_finish_install_on_its_row() {
    use crate::views::settings::server_apps as page;
    let fake = Upgrades::install();
    let mut rt = app();
    let key = "settings/server-apps/app/slice-merge-kk/finish";
    let kk = AppName::parse("slice-merge-kk").unwrap();
    rt.update(|s, _| page::scene_current(s));
    run(&mut rt, 0.2);
    assert!(rt.find(key).is_none(), "running: nothing to finish");
    for service in [
        Service::Stopped,
        Service::NotInstalled,
        Service::Failed {
            detail: "exit-code".into(),
        },
    ] {
        let (kk, set) = (kk.clone(), service.clone());
        rt.update(move |s, _| {
            page::scene_current(s);
            if let Some(Reading::Read { value, .. }) = s.merge_apps.status.get_mut(&kk) {
                value.service = set.clone();
            }
        });
        run(&mut rt, 0.2);
        assert!(rt.find(key).is_some(), "{service:?}");
        assert!(
            rt.find("settings/server-apps/server/devbox/upgrade")
                .is_none()
        );
    }
    rt.click(key);
    run(&mut rt, 0.1);
    assert_eq!(rt.state.merge_apps.upgrading, Some(kk));
    assert_eq!(text_at(&rt, key).as_deref(), Some("Finishing…"));
    finish(&mut rt, &fake);
    assert_eq!(fake.calls()[0], "upgrade devbox slice-merge-kk");
}

#[test]
fn each_app_row_has_its_own_keep_updating_branches_switch() {
    let mut rt = app();
    rt.update(|s, _| crate::views::settings::server_apps::scene_list(s));
    run(&mut rt, 0.2);
    let kk = AppName::parse("slice-merge-kk").unwrap();
    let acme = AppName::parse("slice-merge-acme").unwrap();
    rt.click("settings/server-apps/app/slice-merge-kk/keep-updating/label");
    run(&mut rt, 0.1);
    assert!(rt.state.merge_apps.keeps_updating_branches(&kk));
    assert!(
        !rt.state.merge_apps.keeps_updating_branches(&acme),
        "the other App's switch stays off"
    );
}

#[test]
fn an_app_row_s_buttons_stay_inside_its_card_at_both_window_sizes() {
    for size in [(1440.0, 900.0), (960.0, 600.0)] {
        let mut rt =
            rune::App::new(crate::spec()).headless_runtime(size, rune::Env::new(true, 1.0));
        rt.frame(0.0);
        rt.update(|s, _| crate::views::settings::server_apps::scene_upgrade(s));
        run(&mut rt, 0.3);
        let all = rt.elements();
        let rect = |key: &str| {
            all.iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("{key} at {size:?}"))
                .rect
        };
        let server = rect("settings/server-apps/server/devbox");
        let upgrade_btn = rect("settings/server-apps/server/devbox/upgrade");
        assert!(
            upgrade_btn[0] >= server[0] - 0.5
                && upgrade_btn[0] + upgrade_btn[2] <= server[0] + server[2] + 0.5,
            "server upgrade at {size:?}: {upgrade_btn:?} outside {server:?}"
        );
        let card = rect("settings/server-apps/app/slice-merge-kk");
        assert!(
            card[0] + card[2] <= size.0 + 0.5,
            "the card fits the window at {size:?}"
        );
        for part in ["pause", "keep-updating", "install", "again"] {
            let r = rect(&format!("settings/server-apps/app/slice-merge-kk/{part}"));
            assert!(
                r[0] >= card[0] - 0.5 && r[0] + r[2] <= card[0] + card[2] + 0.5,
                "{part} at {size:?}: {r:?} outside {card:?}"
            );
        }
        let actions = all
            .iter()
            .find(|e| e.key.as_deref() == Some("settings/server-apps/app/slice-merge-kk/actions"))
            .map(|e| format!("{}/", e.path))
            .expect("the action row");
        let cut: Vec<_> = all
            .iter()
            .filter(|e| !e.exiting && e.text_cut && e.path.starts_with(&actions))
            .map(|e| e.text.clone())
            .collect();
        assert!(cut.is_empty(), "cut labels at {size:?}: {cut:?}");
    }
}

/// p1: every App row lines its buttons up the same way, a paused App's too: the setup links start under its own
/// controls at both window sizes.
#[test]
fn every_app_row_lines_its_buttons_up_on_the_left() {
    for size in [(1440.0, 900.0), (960.0, 600.0)] {
        let mut rt =
            rune::App::new(crate::spec()).headless_runtime(size, rune::Env::new(true, 1.0));
        rt.frame(0.0);
        rt.update(|s, _| crate::views::settings::server_apps::scene_list(s));
        run(&mut rt, 0.3);
        let all = rt.elements();
        let at = |key: &str| {
            all.iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .map(|e| e.rect[0])
        };
        let x = |key: &str| at(key).unwrap_or_else(|| panic!("{key} at {size:?}"));
        for app in [
            "slice-merge-kk",
            "slice-merge-acme",
            "slice-merge-acme-labs",
        ] {
            let key = format!("settings/server-apps/app/{app}");
            // The first control: Finish install on the stopped App, else Pause everything.
            let first = at(&format!("{key}/finish")).unwrap_or_else(|| x(&format!("{key}/pause")));
            assert!(
                (x(&format!("{key}/install")) - first).abs() < 0.5,
                "{app} at {size:?}"
            );
        }
    }
}

/// Fake merge App calls for a setup whose install stops after GitHub made the App: the server has its key, and its
/// service is stopped. Each call is recorded.
struct Unfinishes {
    dir: tempfile::TempDir,
    calls: Mutex<Vec<String>>,
}

impl Unfinishes {
    fn record(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }
}

impl Calls for Unfinishes {
    fn org(&self, _: &str) -> LocalResult<bool> {
        Ok(false)
    }
    fn create(&self, _: &Owner, _: &dyn Fn(String), _: &AtomicBool) -> LocalResult<String> {
        Ok("code".into())
    }
    fn stage(&self, _: &Host) -> LocalResult<BuildId> {
        Ok(BuildId::of(b"staged"))
    }
    fn install(&self, _: &Host, _: &BuildId, _: &Grant) -> Result<Status, InstallFailed> {
        Err(InstallFailed {
            error: "The service didn't restart.".into(),
            code_spent: true,
            app: Some((AppName::parse("slice-merge-acme").unwrap(), 7)),
            key_saved: true,
            unsure: false,
        })
    }
    fn apps(&self, _: &Host, _: &BuildId) -> LocalResult<Vec<OnServer>> {
        Ok(Vec::new())
    }
    fn uninstall(&self, _: &Host, _: &AppName) -> LocalResult<()> {
        Err("no".into())
    }
    fn upgrade(&self, _: &Host, _: &AppName) -> LocalResult<()> {
        Err("no".into())
    }
    fn status(&self, host: &Host, app: &AppName) -> LocalResult<Status> {
        self.record(format!("status {} {app}", host.as_str()));
        Ok(Status {
            service: Service::Stopped,
            ..status(&set_up("acme", app.as_str(), host.as_str()))
        })
    }
    fn pause(
        &self,
        _: &Host,
        _: &AppName,
        _: Option<&RepoName>,
        _: &Login,
        _: Change,
    ) -> LocalResult<()> {
        Err("no".into())
    }
    fn log(&self, _: &Host, _: &AppName, _: &RepoName, _: usize) -> LocalResult<Vec<Entry>> {
        Err("no".into())
    }
    fn dir(&self) -> Option<std::path::PathBuf> {
        Some(self.dir.path().to_path_buf())
    }
}

/// A setup that stops after GitHub made the App, while Settings is open: closing its step shows the App's row with
/// Finish install, without opening Settings again.
#[test]
fn an_unfinished_setup_closed_on_an_open_page_offers_finish_install_on_its_row() {
    let fake = Arc::new(Unfinishes {
        dir: tempfile::tempdir().unwrap(),
        calls: Mutex::new(Vec::new()),
    });
    calls::install(fake.clone());
    let mut rt = app();
    open(&mut rt);
    rt.update(|s, _| {
        s.merge_apps
            .start_setup("acme".into(), Host::parse("devbox").unwrap())
    });
    for _ in 0..200 {
        if matches!(
            rt.state.merge_apps.setup,
            Some(Setup {
                step: Step::Unfinished { .. },
                ..
            })
        ) {
            break;
        }
        run(&mut rt, 0.02);
    }
    assert!(rt.find("settings/server-apps/finish").is_some());
    rt.click("settings/server-apps/close");
    let key = "settings/server-apps/app/slice-merge-acme/finish";
    for _ in 0..200 {
        if rt.find(key).is_some() {
            break;
        }
        run(&mut rt, 0.02);
    }
    assert!(rt.find(key).is_some(), "{:?}", texts(&rt));
    assert_eq!(
        fake.calls.lock().unwrap().clone(),
        ["status devbox slice-merge-acme"]
    );
}

#[test]
fn server_apps_groups_merge_and_api_bot_under_one_host_with_single_upgrade_and_secrets() {
    use crate::views::settings::server_apps::{self as page, AppKind};
    let fake = Upgrades::install();
    let mut rt = app();
    rt.update(|s, _| {
        page::scene_multi_app(s);
        // Mark both Apps on devbox as outdated: only ONE server Upgrade button should show.
        let old_build = Some(slice_core::merge_app::Build {
            number: 412,
            sha: "abc1234".into(),
        });
        for st in s.merge_apps.status.values_mut().chain(s.api_apps.status.values_mut()) {
            if let Reading::Read { value, .. } = st {
                value.version = "0.0.9".into();
                value.build = old_build.clone();
            }
        }
    });
    run(&mut rt, 0.2);

    assert!(rt.find("settings/server-apps/server/devbox").is_some());
    assert!(rt.find("settings/server-apps/app/slice-merge-acme").is_some());
    assert!(rt.find("settings/server-apps/app/slice-api-acme").is_some());
    assert!(rt.find("settings/server-apps/secrets").is_some());
    assert!(rt.find("settings/server-apps/server/devbox/upgrade").is_some());
    assert!(rt.find("settings/server-apps/app/slice-merge-acme/upgrade").is_none());
    assert!(rt.find("settings/server-apps/app/slice-api-acme/upgrade").is_none());

    // Clicking the single server Upgrade button triggers one host-wide upgrade.
    rt.click("settings/server-apps/server/devbox/upgrade");
    run(&mut rt, 0.1);
    finish(&mut rt, &fake);
    assert_eq!(fake.calls()[0], "upgrade devbox slice-merge-acme");

    // Deep-linking for API Bot pre-selects AppKind::ApiBot and pre-fills devbox from the Merge App.
    rt.update(|s, _| {
        s.settings_ui.server_apps.host.clear();
        crate::views::settings::open_server_apps(s, AppKind::ApiBot);
    });
    run(&mut rt, 0.1);
    assert_eq!(rt.state.settings_ui.server_apps.setup_kind, AppKind::ApiBot);
    assert_eq!(rt.state.settings_ui.server_apps.host.text, "devbox");
}

#[test]
fn server_apps_upgrade_picks_outdated_running_target_clears_cross_family_error_and_finish_install_stays_scoped() {
    use crate::views::settings::server_apps::{self as page, AppKind};
    let mut rt = app();
    let host = Host::parse("devbox").unwrap();
    let merge = set_up("acme", "slice-merge-acme", "devbox");
    let api = set_up("acme", "slice-api-acme", "devbox");
    let mut stopped_merge = status(&merge);
    stopped_merge.service = Service::Stopped;
    let mut outdated_api = status(&api);
    outdated_api.version = "0.0.9".into();
    outdated_api.build = Some(slice_core::merge_app::Build {
        number: 412,
        sha: "abc1234".into(),
    });
    rt.update(|s, _| {
        s.merge_apps.list = vec![merge.clone()];
        s.api_apps.list = vec![api.clone()];
        s.merge_apps.status.insert(merge.app.clone(), read(stopped_merge));
        s.api_apps.status.insert(api.app.clone(), read(outdated_api));
        // Stale error on Merge App from an earlier failed attempt on devbox.
        s.merge_apps.upgrade_error = Some((merge.app.clone(), "Earlier error".into()));
    });
    open(&mut rt);

    // 1. Target picker prefers the outdated running API Bot App over the stopped Merge App.
    assert_eq!(
        page::pick_upgrade_target(&rt.state, &host),
        Some((AppKind::ApiBot, api.app.clone()))
    );

    // 2. Refreshing host on the peer family clears any stale host upgrade_error on Merge App.
    rt.update(|s, _| s.merge_apps.refresh_host(&host));
    assert!(rt.state.merge_apps.upgrade_error.is_none());

    // 3. When no App on devbox is outdated, clicking Finish install on a stopped current App does NOT
    // spawn a bogus server-header Upgrade button.
    rt.update(|s, _| {
        s.api_apps.status.insert(api.app.clone(), read(status(&api)));
        s.merge_apps.upgrading = Some(merge.app.clone());
    });
    run(&mut rt, 0.1);
    assert!(
        rt.find("settings/server-apps/server/devbox/upgrade").is_none(),
        "Finish install on a current-but-stopped App must not spawn a server-header Upgrade button"
    );
    assert_eq!(
        text_at(&rt, "settings/server-apps/app/slice-merge-acme/finish").as_deref(),
        Some("Finishing…")
    );
}

#[test]
fn running_healthy_api_bot_row_exposes_stop_and_remove_with_confirmation_while_healthy_merge_row_does_not() {
    use crate::views::settings::server_apps as page;
    let mut rt = app();
    rt.update(|s, _| page::scene_multi_app(s));
    run(&mut rt, 0.2);

    let merge_remove = "settings/server-apps/app/slice-merge-acme/remove";
    let api_remove = "settings/server-apps/app/slice-api-acme/remove";
    assert!(
        rt.find(merge_remove).is_none(),
        "healthy running Merge App keeps existing behavior (no remove button)"
    );
    assert_eq!(
        text_at(&rt, api_remove).as_deref(),
        Some("Stop and remove from server…"),
        "running healthy API Bot App must remain removable"
    );

    // Clicking Stop and remove opens the confirmation dialog for the API Bot App.
    rt.click(api_remove);
    run(&mut rt, 0.1);
    assert!(
        rt.find("settings/server-apps/confirm-remove/confirm")
            .is_some()
    );
    assert!(
        texts(&rt)
            .iter()
            .any(|t| t.contains("Then it no longer polls APIs or files issues.")),
        "{:?}",
        texts(&rt)
    );

    // Cancel closes the confirmation dialog without removing.
    rt.click("settings/server-apps/confirm-remove/cancel");
    run(&mut rt, 0.1);
    assert!(
        rt.find("settings/server-apps/confirm-remove/confirm")
            .is_none()
    );
    assert!(rt.state.settings_ui.server_apps.confirm_remove.is_none());

    // Confirm closes the confirmation dialog and dispatches removal.
    rt.click(api_remove);
    run(&mut rt, 0.1);
    rt.click("settings/server-apps/confirm-remove/confirm");
    run(&mut rt, 0.1);
    assert!(rt.state.settings_ui.server_apps.confirm_remove.is_none());
}

#[test]
fn running_setup_on_either_family_is_never_hidden_by_finished_or_failed_setup_on_the_other() {
    use crate::views::settings::server_apps as page;
    let mut rt = app();
    rt.update(|s, _| page::scene_multi_app(s));
    run(&mut rt, 0.2);

    let host = Host::parse("devbox").unwrap();

    // 1. Finished/failed Merge setup + running API Bot setup => API Bot setup card is shown.
    rt.update(|s, _| {
        s.merge_apps.setup = Some(Setup {
            owner: "acme".into(),
            host: host.clone(),
            step: Step::Failed("Earlier merge error.".into()),
        });
        s.api_apps.setup = Some(Setup {
            owner: "acme".into(),
            host: host.clone(),
            step: Step::Creating {
                url: "http://127.0.0.1:49152/api".into(),
            },
        });
    });
    run(&mut rt, 0.1);
    assert!(
        rt.find("settings/server-apps/step/creating").is_some(),
        "running API Bot setup must win over failed Merge setup"
    );
    assert!(shows(&rt, "Creating the API Bot App for acme on GitHub"));

    // 2. Clicking "Set up again" on the API Bot row clears a non-running Merge setup.
    rt.update(|s, _| {
        s.api_apps.setup = None;
        s.merge_apps.setup = Some(Setup {
            owner: "acme".into(),
            host: host.clone(),
            step: Step::Failed("Old merge failure.".into()),
        });
    });
    run(&mut rt, 0.1);
    assert!(rt.find("settings/server-apps/step/failed").is_some());
    rt.click("settings/server-apps/app/slice-api-acme/again");
    run(&mut rt, 0.1);
    assert!(
        rt.state.merge_apps.setup.is_none(),
        "starting API Bot setup must clear stale non-running Merge setup"
    );

    // 3. Vice versa: failed API Bot setup + running Merge setup => Merge setup card is shown.
    rt.update(|s, _| {
        s.api_apps.setup = Some(Setup {
            owner: "acme".into(),
            host: host.clone(),
            step: Step::Failed("Earlier API error.".into()),
        });
        s.merge_apps.setup = Some(Setup {
            owner: "acme".into(),
            host: host.clone(),
            step: Step::Preparing,
        });
    });
    run(&mut rt, 0.1);
    assert!(
        rt.find("settings/server-apps/step/preparing").is_some(),
        "running Merge setup must win over failed API Bot setup"
    );
    assert!(shows(&rt, "Getting devbox ready"));

    // 4. Clicking "Set up again" on the Merge row clears a non-running API Bot setup.
    rt.update(|s, _| {
        s.merge_apps.setup = None;
        s.api_apps.setup = Some(Setup {
            owner: "acme".into(),
            host: host.clone(),
            step: Step::Failed("Old API failure.".into()),
        });
    });
    run(&mut rt, 0.1);
    rt.click("settings/server-apps/app/slice-merge-acme/again");
    run(&mut rt, 0.1);
    assert!(
        rt.state.api_apps.setup.is_none(),
        "starting Merge setup must clear stale non-running API Bot setup"
    );
}

#[test]
fn pick_upgrade_target_prefers_current_running_app_over_outdated_stopped_peer() {
    use crate::views::settings::server_apps::{self as page, AppKind};
    let mut rt = app();
    let host = Host::parse("devbox").unwrap();
    let merge = set_up("acme", "slice-merge-acme", "devbox");
    let api = set_up("acme", "slice-api-acme", "devbox");

    // Case A: outdated+stopped Merge App alongside current+running API Bot App -> pick running API Bot.
    let mut outdated_stopped_merge = status(&merge);
    outdated_stopped_merge.version = "0.0.9".into();
    outdated_stopped_merge.build = Some(slice_core::merge_app::Build {
        number: 412,
        sha: "abc1234".into(),
    });
    outdated_stopped_merge.service = Service::Stopped;

    rt.update(|s, _| {
        s.merge_apps.list = vec![merge.clone()];
        s.api_apps.list = vec![api.clone()];
        s.merge_apps
            .status
            .insert(merge.app.clone(), read(outdated_stopped_merge));
        s.api_apps.status.insert(api.app.clone(), read(status(&api)));
    });
    assert_eq!(
        page::pick_upgrade_target(&rt.state, &host),
        Some((AppKind::ApiBot, api.app.clone())),
        "must pick current+running API Bot so stopped Merge App stays stopped"
    );

    // Case B: current+running Merge App alongside outdated+stopped API Bot App -> pick running Merge App.
    let mut outdated_stopped_api = status(&api);
    outdated_stopped_api.version = "0.0.9".into();
    outdated_stopped_api.build = Some(slice_core::merge_app::Build {
        number: 412,
        sha: "abc1234".into(),
    });
    outdated_stopped_api.service = Service::Stopped;

    rt.update(|s, _| {
        s.merge_apps
            .status
            .insert(merge.app.clone(), read(status(&merge)));
        s.api_apps
            .status
            .insert(api.app.clone(), read(outdated_stopped_api));
    });
    assert_eq!(
        page::pick_upgrade_target(&rt.state, &host),
        Some((AppKind::Merge, merge.app.clone())),
        "must pick current+running Merge App so stopped API Bot stays stopped"
    );
}
