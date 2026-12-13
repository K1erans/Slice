use super::*;
use rune::{App, Env, Runtime};

fn welcome(scene: fn(&mut State)) -> Runtime<State> {
    let mut rt = App::new(crate::spec()).headless_runtime((960.0, 600.0), Env::new(true, 1.0));
    rt.update(|s, _| scene(s));
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<State>) {
    for _ in 0..12 {
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn welcome_offers_three_connections_and_a_local_path() {
    let mut rt = welcome(scene_base);
    assert_eq!(crate::spec().title, "Slice");
    for label in [
        "Welcome to Slice",
        "Sign in with GitHub",
        "Sign in with ChatGPT",
        "Sign in with Claude Code",
        "Continue without signing in",
    ] {
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some(label)),
            "{label}"
        );
    }
    rt.click("welcome/local-only");
    settle(&mut rt);
    for key in [
        "welcome/add-local",
        "welcome/clone",
        "welcome/create",
        "welcome/demo",
    ] {
        assert!(rt.find(key).is_some(), "{key}");
    }
    assert!(
        rt.find("welcome/repo/0").is_none(),
        "No examples among real repositories"
    );
    rt.click("welcome/demo");
    settle(&mut rt);
    assert_eq!(rt.state.route, Route::Changes);
    assert!(!rt.state.is_local());
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref() == Some("Slice"))
    );
}

#[test]
fn time_never_approves_sign_in() {
    let mut rt = welcome(scene_device_code);
    for _ in 0..36 {
        rt.frame(0.1);
    }
    assert!(rt.find("welcome/copy-code").is_some());
    assert!(rt.find("welcome/open-device").is_some());
    assert!(rt.find("welcome/choose-repo").is_none());
    rt.click("welcome/cancel");
    settle(&mut rt);
    assert!(rt.find("welcome/sign-in").is_some());
    assert!(rt.find("welcome/copy-code").is_none());
}

#[test]
fn failed_sign_in_is_recoverable_without_a_login() {
    let mut rt = welcome(scene_failed);
    assert!(rt.find("welcome/retry").is_some());
    rt.click("welcome/cancel");
    settle(&mut rt);
    rt.click("welcome/local-only");
    settle(&mut rt);
    assert!(rt.find("welcome/choose-repo").is_some());
}

#[test]
fn long_checkout_list_keeps_the_first_path_and_demo_reachable() {
    let mut rt = welcome(scene_choose_repo);
    let first = rt.state.repos.len();
    rt.update(|s, _| {
        for index in 0..30 {
            let name = format!("checkout-{index}");
            s.local
                .paths
                .insert(s.repos.len(), format!("/example/{name}").into());
            s.repos.push(crate::state::Repo {
                owner: "Local".into(),
                name,
                host: "local".into(),
            });
        }
    });
    settle(&mut rt);
    let (_, start) = rt.find(&format!("welcome/repo/{first}")).unwrap();
    let (_, end) = rt.find(&format!("welcome/repo/{}", first + 1)).unwrap();
    assert!(
        start > 0.0 && end > start + 40.0,
        "rows cannot collapse in a long list"
    );
    rt.click("welcome/demo");
    settle(&mut rt);
    assert_eq!(rt.state.route, Route::Changes);
}
