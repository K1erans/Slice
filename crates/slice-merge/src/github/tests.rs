use super::*;
use crate::testing::{FakeGithub, Response};
use serde_json::json;

#[test]
fn a_second_get_is_conditional_and_serves_the_kept_body() {
    let fake = FakeGithub::start();
    fake.route("GET", "/repos/o/r", 200, json!({"default_branch": "main"}));
    let gh = Github::new(&fake.url);
    let token = Token::new("t0ken", 0);
    let first = gh.get(Auth::Token(&token), "/repos/o/r").unwrap();
    assert!(first.fresh);
    let second = gh.get(Auth::Token(&token), "/repos/o/r").unwrap();
    assert!(!second.fresh);
    assert_eq!(second.body, first.body);
    assert_eq!(
        gh.requests(),
        Stats {
            sent: 2,
            not_modified: 1
        }
    );
    let reqs = fake.requests_to("GET", "/repos/o/r");
    assert_eq!(reqs[0].header("authorization"), Some("token t0ken"));
    assert!(reqs[0].header("if-none-match").is_none());
    assert!(reqs[1].header("if-none-match").is_some());
    fake.route("GET", "/repos/o/r", 200, json!({"default_branch": "trunk"}));
    let third = gh.get(Auth::Token(&token), "/repos/o/r").unwrap();
    assert!(third.fresh);
    assert_eq!(third.body["default_branch"], "trunk");
}

#[test]
fn errors_carry_githubs_message_and_never_the_token() {
    let fake = FakeGithub::start();
    fake.route(
        "GET",
        "/repos/o/r",
        403,
        json!({"message": "Resource not accessible by integration"}),
    );
    let gh = Github::new(&fake.url);
    let token = Token::new("s3cret-token", 0);
    let e = gh.get(Auth::Token(&token), "/repos/o/r").unwrap_err();
    assert_eq!(
        e,
        Error::Status {
            status: 403,
            message: "Resource not accessible by integration".into()
        }
    );
    assert!(!e.to_string().contains("s3cret"));
    assert!(!format!("{token:?}").contains("s3cret"));
    let e = gh.get(Auth::Token(&token), "/missing").unwrap_err();
    assert!(matches!(e, Error::Status { status: 404, .. }));
}

#[test]
fn get_all_follows_next_links_and_unwraps_listed_objects() {
    let fake = FakeGithub::start();
    let next = format!(
        "<{}/installation/repositories?page=2>; rel=\"next\"",
        fake.url
    );
    fake.route_headers(
        "GET",
        "/installation/repositories",
        200,
        json!({"total_count": 2, "repositories": [{"id": 1}]}),
        &[("Link", &next)],
    );
    fake.route(
        "GET",
        "/installation/repositories?page=2",
        200,
        json!({"total_count": 2, "repositories": [{"id": 2}]}),
    );
    let gh = Github::new(&fake.url);
    let (items, fresh) = gh
        .get_all(Auth::None, "/installation/repositories")
        .unwrap();
    assert_eq!(items, vec![json!({"id": 1}), json!({"id": 2})]);
    assert!(fresh);
    // Unchanged: both pages 304, and the kept Link still leads to page 2.
    let (again, fresh) = gh
        .get_all(Auth::None, "/installation/repositories")
        .unwrap();
    assert_eq!(again, items);
    assert!(!fresh);
    assert_eq!(gh.requests().not_modified, 2);
}

#[test]
fn credentials_never_go_outside_the_base() {
    let fake = FakeGithub::start();
    let gh = Github::new(&fake.url);
    assert!(gh.get(Auth::None, "http://elsewhere.example/x").is_err());
    assert!(fake.requests().is_empty());
}

#[test]
fn send_returns_every_status_and_graphql_surfaces_errors() {
    let fake = FakeGithub::start();
    fake.route(
        "PUT",
        "/repos/o/r/pulls/1/merge",
        409,
        json!({"message": "Head branch was modified"}),
    );
    fake.route_with("POST", "/graphql", |req| {
        if req.json()["variables"]["bad"] == true {
            Response::json(
                200,
                json!({"errors": [{"message": "Field 'x' doesn't exist"}]}),
            )
        } else {
            Response::json(200, json!({"data": {"ok": 1}}))
        }
    });
    let gh = Github::new(&fake.url);
    let reply = gh
        .send(
            Auth::None,
            "PUT",
            "/repos/o/r/pulls/1/merge",
            &json!({"sha": "abc"}),
        )
        .unwrap();
    assert_eq!(reply.status, 409);
    assert_eq!(
        fake.requests_to("PUT", "/repos/o/r/pulls/1/merge")[0].json()["sha"],
        "abc"
    );
    assert_eq!(
        gh.graphql(Auth::None, "q", json!({})).unwrap(),
        json!({"ok": 1})
    );
    let e = gh
        .graphql(Auth::None, "q", json!({"bad": true}))
        .unwrap_err();
    assert_eq!(e, Error::Graphql("Field 'x' doesn't exist".into()));
}

#[test]
fn github_times_read_as_unix_seconds() {
    assert_eq!(unix_time("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(unix_time("2016-07-11T22:14:10Z"), Some(1_468_275_250));
    assert_eq!(unix_time("2016-07-11T22:14:10.123Z"), Some(1_468_275_250));
    assert_eq!(unix_time("2016-07-12T00:14:10+02:00"), Some(1_468_275_250));
    assert_eq!(unix_time("2024-02-29T12:00:00Z"), Some(1_709_208_000));
    for bad in [
        "",
        "2016-07-11",
        "2016-07-11T22:14:10",
        "2016-13-11T22:14:10Z",
        "x016-07-11T22:14:10Z",
        "2016-07-11T22:14:10.Z",
    ] {
        assert_eq!(unix_time(bad), None, "{bad}");
    }
}

#[test]
fn the_cache_drops_the_least_recently_used_url_past_twenty_thousand() {
    let fake = FakeGithub::start();
    fake.route("GET", "/x", 200, json!({"ok": true}));
    let gh = Github::new(&fake.url);
    let url = |i: usize| format!("/x?i={i}");
    for i in 0..20_000 {
        gh.get(Auth::None, &url(i)).unwrap();
    }
    // Using URL 0 again makes URL 1 the least recently used.
    assert!(!gh.get(Auth::None, &url(0)).unwrap().fresh);
    gh.get(Auth::None, &url(20_000)).unwrap();
    fake.clear_requests();
    assert!(gh.get(Auth::None, &url(1)).unwrap().fresh);
    assert!(!gh.get(Auth::None, &url(0)).unwrap().fresh);
    assert!(!gh.get(Auth::None, &url(20_000)).unwrap().fresh);
    let sent = fake.requests();
    assert!(
        sent[0].header("if-none-match").is_none(),
        "URL 1 was dropped"
    );
    assert!(sent[1].header("if-none-match").is_some());
}

#[test]
fn a_200_without_an_etag_forgets_the_kept_body() {
    let fake = FakeGithub::start();
    fake.route("GET", "/x", 200, json!({"v": 1}));
    let gh = Github::new(&fake.url);
    gh.get(Auth::None, "/x").unwrap();
    fake.route_with("GET", "/x", |_| Response::json(200, json!({"v": 2})));
    assert_eq!(gh.get(Auth::None, "/x").unwrap().body, json!({"v": 2}));
    fake.clear_requests();
    gh.get(Auth::None, "/x").unwrap();
    assert!(fake.requests()[0].header("if-none-match").is_none());
}

#[test]
fn the_cache_drops_the_least_recently_used_bodies_past_64_mib() {
    let fake = FakeGithub::start();
    // Bodies just under 4 MiB: 16 fit in 64 MiB, so keeping a 17th drops the least recently used.
    fake.route(
        "GET",
        "/big",
        200,
        json!({"text": "x".repeat((4 << 20) - 64)}),
    );
    let gh = Github::new(&fake.url);
    let url = |i: usize| format!("/big?i={i}");
    for i in 0..16 {
        gh.get(Auth::None, &url(i)).unwrap();
    }
    // Using URL 0 again makes URL 1 the least recently used.
    assert!(!gh.get(Auth::None, &url(0)).unwrap().fresh);
    gh.get(Auth::None, &url(16)).unwrap();
    for i in [0, 2, 15, 16] {
        assert!(
            !gh.get(Auth::None, &url(i)).unwrap().fresh,
            "URL {i} is kept"
        );
    }
    fake.clear_requests();
    assert!(
        gh.get(Auth::None, &url(1)).unwrap().fresh,
        "URL 1 was dropped"
    );
    assert!(fake.requests()[0].header("if-none-match").is_none());
}
