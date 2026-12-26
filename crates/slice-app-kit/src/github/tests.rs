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
fn with_user_agent_sends_the_requested_header() {
    let fake = FakeGithub::start();
    fake.route("GET", "/app", 200, json!({"slug": "x"}));
    let gh = Github::with_user_agent(&fake.url, "slice-merge");
    gh.get(Auth::None, "/app").unwrap();
    let reqs = fake.requests_to("GET", "/app");
    assert_eq!(reqs[0].header("user-agent"), Some("slice-merge"));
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

/// A route that answers `status` with GitHub's rate-limit `headers`.
fn limited(fake: &FakeGithub, method: &str, path: &str, status: u16, headers: &[(&str, &str)]) {
    fake.route_headers(
        method,
        path,
        status,
        json!({"message": "API rate limit exceeded"}),
        headers,
    );
}

#[test]
fn a_primary_rate_limit_stops_that_credentials_requests_until_the_reset() {
    let fake = FakeGithub::start();
    let reset = crate::now() + 600;
    let reset_text = reset.to_string();
    limited(
        &fake,
        "GET",
        "/repos/o/r",
        403,
        &[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", &reset_text),
        ],
    );
    fake.route(
        "GET",
        "/repos/o/other",
        200,
        json!({"default_branch": "main"}),
    );
    let gh = Github::new(&fake.url);
    let token = Token::new("t0ken", 0);
    let e = gh.get(Auth::Token(&token), "/repos/o/r").unwrap_err();
    assert_eq!(e, Error::RateLimited { until: reset });
    assert_eq!(gh.limited(Auth::Token(&token)), Some(reset));
    // Nothing more reaches GitHub with that token, reads or writes.
    let again = gh.get(Auth::Token(&token), "/repos/o/other").unwrap_err();
    assert_eq!(again, Error::RateLimited { until: reset });
    let write = gh.send(
        Auth::Token(&token),
        "POST",
        "/repos/o/r/check-runs",
        &json!({}),
    );
    assert_eq!(write.unwrap_err(), Error::RateLimited { until: reset });
    assert_eq!(fake.requests().len(), 1);
    // Another installation's token and the App itself have their own limits.
    let other = Token::new("other", 0);
    assert!(gh.get(Auth::Token(&other), "/repos/o/other").is_ok());
    assert!(gh.get(Auth::Jwt("jwt"), "/repos/o/other").is_ok());
    assert_eq!(gh.limited(Auth::Token(&other)), None);
    assert!(!e.to_string().contains("t0ken"));
}

#[test]
fn a_secondary_rate_limit_waits_for_retry_after_on_writes_too() {
    let fake = FakeGithub::start();
    limited(
        &fake,
        "POST",
        "/repos/o/r/check-runs",
        429,
        &[("retry-after", " 30 ")],
    );
    let gh = Github::new(&fake.url);
    let before = crate::now();
    let e = gh
        .send(
            Auth::Jwt("jwt"),
            "POST",
            "/repos/o/r/check-runs",
            &json!({}),
        )
        .unwrap_err();
    let Error::RateLimited { until } = e else {
        panic!("expected a rate limit, got {e:?}");
    };
    assert!(
        (before + 30..=crate::now() + 30).contains(&until),
        "{until}"
    );
    assert!(
        gh.graphql(Auth::Jwt("jwt"), "{ viewer { login } }", json!({}))
            .is_err()
    );
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn a_wait_is_capped_at_an_hour() {
    let fake = FakeGithub::start();
    limited(
        &fake,
        "GET",
        "/a",
        403,
        &[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", "99999999999"),
        ],
    );
    limited(
        &fake,
        "GET",
        "/b",
        429,
        &[("retry-after", "99999999999999999999999")],
    );
    let gh = Github::new(&fake.url);
    for (path, who) in [("/a", "one"), ("/b", "two")] {
        let token = Token::new(who, 0);
        let Err(Error::RateLimited { until }) = gh.get(Auth::Token(&token), path) else {
            panic!("expected a rate limit at {path}");
        };
        assert!(until <= crate::now() + 3600, "{path}: {until}");
        assert!(until >= crate::now() + 3599, "{path}: {until}");
    }
}

#[test]
fn requests_go_out_again_once_the_wait_is_over() {
    let fake = FakeGithub::start();
    limited(&fake, "GET", "/repos/o/r", 429, &[("retry-after", "1")]);
    let gh = Github::new(&fake.url);
    let token = Token::new("t0ken", 0);
    assert!(matches!(
        gh.get(Auth::Token(&token), "/repos/o/r"),
        Err(Error::RateLimited { .. })
    ));
    std::thread::sleep(std::time::Duration::from_millis(2100));
    assert_eq!(gh.limited(Auth::Token(&token)), None);
    fake.route("GET", "/repos/o/r", 200, json!({"default_branch": "main"}));
    assert!(gh.get(Auth::Token(&token), "/repos/o/r").is_ok());
    assert_eq!(fake.requests().len(), 2);
}

#[test]
fn a_forbidden_reply_without_rate_limit_signs_is_a_plain_error() {
    let fake = FakeGithub::start();
    limited(
        &fake,
        "GET",
        "/a",
        403,
        &[("x-ratelimit-remaining", "4999")],
    );
    fake.route_headers(
        "GET",
        "/b",
        500,
        json!({"message": "Server Error"}),
        &[("x-ratelimit-remaining", "0"), ("retry-after", "30")],
    );
    let gh = Github::new(&fake.url);
    let token = Token::new("t0ken", 0);
    assert!(matches!(
        gh.get(Auth::Token(&token), "/a"),
        Err(Error::Status { status: 403, .. })
    ));
    assert!(matches!(
        gh.get(Auth::Token(&token), "/b"),
        Err(Error::Status { status: 500, .. })
    ));
    assert_eq!(gh.limited(Auth::Token(&token)), None);
}

#[test]
fn rate_limit_reads_githubs_headers() {
    let now = 1_000;
    let wait = |status, remaining, reset, retry, message| {
        rate_limit_until(status, remaining, reset, retry, message, now)
    };
    // Primary: remaining 0 and the reset epoch, whitespace allowed.
    assert_eq!(wait(403, Some("0"), Some("1600"), None, ""), Some(1600));
    assert_eq!(wait(429, Some(" 0 "), Some(" 1600 "), None, ""), Some(1600));
    // Secondary: retry-after wins over the reset.
    assert_eq!(
        wait(403, Some("0"), Some("1600"), Some("5"), ""),
        Some(1005)
    );
    assert_eq!(wait(429, None, None, Some("120"), ""), Some(1120));
    // A secondary limit GitHub names only in its message, or a 429 with no headers: a minute.
    assert_eq!(
        wait(
            403,
            None,
            None,
            None,
            "You have exceeded a secondary rate limit."
        ),
        Some(1060)
    );
    assert_eq!(wait(429, None, None, None, ""), Some(1060));
    // Remaining 0 with a reset that is missing or malformed: a minute.
    assert_eq!(wait(403, Some("0"), None, None, ""), Some(1060));
    assert_eq!(wait(403, Some("0"), Some("soon"), None, ""), Some(1060));
    // A reset already past (a skewed clock) still waits a moment; a far one is capped at an hour.
    assert_eq!(wait(403, Some("0"), Some("10"), None, ""), Some(1001));
    assert_eq!(wait(403, Some("0"), Some("99999999"), None, ""), Some(4600));
    assert_eq!(
        wait(429, None, None, Some("99999999999999999999999"), ""),
        Some(4600)
    );
    // Malformed or negative retry-after falls back to the other signs.
    assert_eq!(wait(429, None, None, Some("-5"), ""), Some(1060));
    assert_eq!(
        wait(403, Some("0"), Some("1600"), Some("later"), ""),
        Some(1600)
    );
    // Not a rate limit.
    assert_eq!(wait(403, Some("10"), Some("1600"), None, "Forbidden"), None);
    assert_eq!(
        wait(
            403,
            None,
            None,
            None,
            "Resource not accessible by integration"
        ),
        None
    );
    assert_eq!(wait(403, Some(""), None, None, ""), None);
    assert_eq!(wait(500, Some("0"), Some("1600"), Some("5"), ""), None);
    assert_eq!(wait(200, Some("0"), Some("1600"), None, ""), None);
}

#[test]
fn a_rate_limit_says_until_when_in_utc() {
    let at = |until| Error::RateLimited { until }.to_string();
    assert_eq!(
        at(0),
        "GitHub's rate limit: waiting until 1970-01-01 00:00:00 UTC"
    );
    assert_eq!(
        at(unix_time("2026-12-19T03:04:05Z").unwrap()),
        "GitHub's rate limit: waiting until 2026-12-19 03:04:05 UTC"
    );
    assert_eq!(
        at(unix_time("2024-02-29T23:59:59Z").unwrap()),
        "GitHub's rate limit: waiting until 2024-02-29 23:59:59 UTC"
    );
}
