//! Settings → Merge App, headless: the Apps this Slice set up with their status and Pause everything, and the Set up
//! form and its steps. The model's state is set directly; no click here reaches SSH, GitHub or a browser (links are
//! only recorded by the headless runtime).

use std::time::Instant;

use rune::{Runtime, TextEdit};
use slice_core::merge_app::{AppName, Pauser, Service, Status, install_url};

use super::history_ui::{shows, texts};
use super::{run, type_text};
use crate::local::Location;
use crate::merge_app::{Reading, SetUp, Setup, Step};
use crate::remote::Host;
use crate::state::{SettingsTab, State};

fn app() -> Runtime<State> {
    let mut rt =
        rune::App::new(crate::spec()).headless_runtime((1440.0, 2000.0), rune::Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

fn open(rt: &mut Runtime<State>) {
    rt.update(|s, _| crate::views::settings::open(s, SettingsTab::MergeApp));
    run(rt, 0.2);
}

fn set_up(owner: &str, name: &str, host: &str) -> SetUp {
    SetUp {
        owner: owner.into(),
        app: AppName::parse(name).unwrap(),
        app_id: 7,
        host: Host::parse(host).unwrap(),
    }
}

fn status(app: &SetUp) -> Status {
    Status {
        app: app.app.clone(),
        app_id: app.app_id,
        version: "0.1.0".into(),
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
    let ui = &rt.state.settings_ui.merge_app;
    (ui.owner.text.clone(), ui.host.text.clone())
}

// ---------------------------------------------------------------------------
// The form

#[test]
fn with_no_app_the_page_says_so_and_offers_the_form() {
    let mut rt = app();
    open(&mut rt);
    assert!(
        rt.find("settings/merge-app/empty").is_some(),
        "{:?}",
        texts(&rt)
    );
    assert!(rt.find("settings/merge-app/owner").is_some());
    assert!(rt.find("settings/merge-app/create").is_some());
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
        s.settings_ui.merge_app.owner = TextEdit::new("someone-else");
        s.settings_ui.merge_app.host = TextEdit::new("other-box");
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
        .filter_map(|i| text_at(&rt, &format!("settings/merge-app/host-choice/{i}")))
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
    rt.click("settings/merge-app/host-choice/1");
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
    assert!(rt.find("settings/merge-app/host-choice/5").is_some());
    assert!(rt.find("settings/merge-app/host-choice/6").is_none());
}

#[test]
fn a_bad_server_or_owner_says_why_and_create_does_nothing() {
    let mut rt = app();
    open(&mut rt);
    rt.click("settings/merge-app/host");
    run(&mut rt, 0.1);
    type_text(&mut rt, "dev box");
    assert!(
        shows(&rt, "A host can't contain spaces or control characters."),
        "{:?}",
        texts(&rt)
    );
    rt.update(|s, _| s.settings_ui.merge_app.host = TextEdit::new("h".repeat(300)));
    run(&mut rt, 0.1);
    assert!(shows(&rt, "A host can't be longer than 255 characters."));
    rt.update(|s, _| s.settings_ui.merge_app.host = TextEdit::new("-oProxyCommand=x"));
    run(&mut rt, 0.1);
    assert!(shows(&rt, "A host can't start with “-”."));

    rt.click("settings/merge-app/owner");
    run(&mut rt, 0.1);
    type_text(&mut rt, "-acme");
    let owner_error = "A GitHub account name has only letters, digits and -, at most 39.";
    assert!(shows(&rt, owner_error));
    rt.update(|s, _| s.settings_ui.merge_app.owner = TextEdit::new("a".repeat(40)));
    run(&mut rt, 0.1);
    assert!(shows(&rt, owner_error), "too long");
    rt.update(|s, _| s.settings_ui.merge_app.owner = TextEdit::new("acme/slice"));
    run(&mut rt, 0.1);
    assert!(shows(&rt, owner_error), "a repository isn't an owner");

    // Pressing Create with a bad field starts nothing (the model would panic until lane M lands; it stays untouched).
    rt.click("settings/merge-app/create");
    run(&mut rt, 0.1);
    assert!(rt.state.merge_apps.setup.is_none());
}

#[test]
fn empty_and_space_only_fields_show_no_error_and_create_does_nothing() {
    let mut rt = app();
    open(&mut rt);
    rt.update(|s, _| {
        s.settings_ui.merge_app.owner = TextEdit::new("   ");
        s.settings_ui.merge_app.host = TextEdit::new("");
    });
    run(&mut rt, 0.1);
    assert!(
        !shows(&rt, "Enter a host."),
        "no error before anything is typed"
    );
    rt.click("settings/merge-app/create");
    run(&mut rt, 0.1);
    assert!(rt.state.merge_apps.setup.is_none());
}

#[test]
fn padded_fields_are_accepted() {
    let mut rt = app();
    rt.update(|s, _| {
        s.settings_ui.merge_app.owner = TextEdit::new("  acme ");
        s.settings_ui.merge_app.host = TextEdit::new(" kk@devbox  ");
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
fn an_owner_that_already_has_an_app_says_setup_replaces_it() {
    let mut rt = app();
    rt.update(|s, _| {
        let a = set_up("Acme", "slice-merge-acme", "devbox");
        s.merge_apps.status.insert(a.app.clone(), read(status(&a)));
        s.merge_apps.list = vec![a];
        s.settings_ui.merge_app.owner = TextEdit::new("acme");
    });
    open(&mut rt);
    assert!(shows(
        &rt,
        "Acme already has slice-merge-acme on devbox. Setting up again replaces it here."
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
    let status_of = |name: &str| text_at(&rt, &format!("settings/merge-app/app/{name}/status"));
    assert_eq!(status_of("slice-merge-kk"), Some(sentence));
    assert_eq!(
        status_of("slice-merge-acme").as_deref(),
        Some("Reading its status on build-01…")
    );
    assert_eq!(
        status_of("slice-merge-labs").as_deref(),
        Some("The merge App isn't installed on devbox.")
    );
    assert!(shows(&rt, "kk · on devbox"));
}

#[test]
fn a_paused_app_says_who_paused_and_offers_resume() {
    let mut rt = app();
    let a = set_up("acme", "slice-merge-acme", "devbox");
    let mut st = status(&a);
    st.pause.all = Some(Pauser {
        by: "kk".into(),
        at: st.now - 5 * 60,
    });
    rt.update(|s, _| {
        s.merge_apps.status.insert(a.app.clone(), read(st));
        s.merge_apps.list = vec![a];
    });
    open(&mut rt);
    assert_eq!(
        text_at(&rt, "settings/merge-app/app/slice-merge-acme/paused").as_deref(),
        Some("Everything is paused by kk · 5 min ago")
    );
    assert_eq!(
        text_at(&rt, "settings/merge-app/app/slice-merge-acme/pause").as_deref(),
        Some("Resume everything")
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
    let key = "settings/merge-app/app/slice-merge-acme/pause";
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
    assert!(rt.find("settings/merge-app/no-login").is_some());
    rt.click("settings/merge-app/app/slice-merge-acme/pause");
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
        text_at(&rt, "settings/merge-app/store-error").as_deref(),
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
    rt.click("settings/merge-app/app/slice-merge-acme/install");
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
    assert!(rt.find("settings/merge-app/app/slice-merge-kk").is_some());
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
    assert!(rt.find("settings/merge-app/step/creating").is_some());
    assert!(rt.find("settings/merge-app/owner").is_none());
    assert!(rt.find("settings/merge-app/cancel").is_some());
    rt.take_url_requests();
    rt.click("settings/merge-app/reopen");
    run(&mut rt, 0.1);
    let urls = rt.take_url_requests();
    assert_eq!(urls, [url]);
}

#[test]
fn deploying_names_the_host_and_offers_nothing_to_press() {
    let mut rt = app();
    with_setup(&mut rt, Step::Deploying);
    assert!(shows(&rt, "Installing the App on devbox"));
    assert!(rt.find("settings/merge-app/cancel").is_none());
    assert!(rt.find("settings/merge-app/create").is_none());
    assert!(
        rt.find("settings/merge-app/app/slice-merge-acme/again")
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
        text_at(&rt, "settings/merge-app/done/status"),
        Some(sentence)
    );
    rt.take_url_requests();
    rt.click("settings/merge-app/done/install");
    run(&mut rt, 0.1);
    let urls = rt.take_url_requests();
    assert_eq!(urls, [install_url(&name)]);
}

#[test]
fn failed_shows_the_sentence_and_try_again() {
    let mut rt = app();
    with_setup(&mut rt, Step::Failed("Slice couldn't reach devbox.".into()));
    assert_eq!(
        text_at(&rt, "settings/merge-app/failed/error").as_deref(),
        Some("Slice couldn't reach devbox.")
    );
    assert!(rt.find("settings/merge-app/retry").is_some());
    assert!(rt.find("settings/merge-app/close").is_some());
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
    rt.click("settings/merge-app/app/slice-merge-acme/again");
    run(&mut rt, 0.1);
    assert!(matches!(
        rt.state.merge_apps.setup.as_ref().map(|s| &s.step),
        Some(Step::Creating { .. })
    ));
}
