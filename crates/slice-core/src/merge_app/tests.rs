use super::*;

#[test]
fn names_refuse_shell_words() {
    assert!(AppName::parse("slice-merge-kk").is_ok());
    for bad in ["", "-x", "A", "a b", "a;b", "a/b", &"a".repeat(65)] {
        assert!(AppName::parse(bad).is_err(), "{bad:?}");
    }
    assert!(RepoName::parse("Org/Repo.rs").is_ok());
    for bad in ["", "a", "a/", "/b", "a/..", "a/b c", "a/$(x)", "a/b/c"] {
        assert!(RepoName::parse(bad).is_err(), "{bad:?}");
    }
    assert!(Login::parse("k1erans").is_ok());
    // An Enterprise Managed User: the name, `_`, and the enterprise's short code.
    assert!(Login::parse("mona-cat_octo").is_ok());
    for bad in ["", "-a", "_a", "a b", &"a".repeat(40)] {
        assert!(Login::parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_secret_never_debugs_its_value() {
    let bundle = Bundle {
        app: AppName::parse("a").unwrap(),
        app_id: 1,
        owner: "o".into(),
        key: Secret::new("-----BEGIN KEY-----".into()),
        webhook_secret: None,
    };
    assert!(!format!("{bundle:?}").contains("BEGIN"));
    let json = serde_json::to_string(&bundle).unwrap();
    assert!(json.contains("BEGIN"));
    assert_eq!(serde_json::from_str::<Bundle>(&json).unwrap(), bundle);
}

const KEY: &str = "-----BEGIN RSA PRIVATE KEY-----\nMIIEsecret\n-----END RSA PRIVATE KEY-----\n";

fn conversion(overrides: &[(&str, serde_json::Value)]) -> String {
    let mut v = serde_json::json!({
        "id": 4242,
        "slug": "slice-merge-kk",
        "name": "Slice merge (kk)",
        "client_id": "Iv1.abc",
        "client_secret": "cs",
        "owner": {"login": "kk", "type": "User"},
        "html_url": "https://github.com/apps/slice-merge-kk",
        "pem": KEY,
        "webhook_secret": "whs",
    });
    for (k, val) in overrides {
        if val.is_null() {
            v.as_object_mut().unwrap().remove(*k);
        } else {
            v[*k] = val.clone();
        }
    }
    v.to_string()
}

#[test]
fn a_conversion_answer_parses_into_the_created_app() {
    let created = Created::parse(&conversion(&[])).unwrap();
    assert_eq!(created.id, 4242);
    assert_eq!(created.name.as_str(), "slice-merge-kk");
    assert_eq!(created.owner, "kk");
    assert_eq!(created.html_url, "https://github.com/apps/slice-merge-kk");
    assert_eq!(created.key.expose(), KEY);
    assert_eq!(created.webhook_secret.as_ref().unwrap().expose(), "whs");
    assert!(!format!("{created:?}").contains("BEGIN"));
    let bundle = created.bundle();
    assert_eq!(
        (bundle.app_id, bundle.app.as_str()),
        (4242, "slice-merge-kk")
    );

    let none = conversion(&[("webhook_secret", serde_json::Value::Null)]);
    assert_eq!(Created::parse(&none).unwrap().webhook_secret, None);
    let null = conversion(&[]).replace("\"whs\"", "null");
    assert_eq!(Created::parse(&null).unwrap().webhook_secret, None);
}

#[test]
fn a_bad_conversion_answer_is_refused_without_the_key() {
    use serde_json::{Value, json};
    let cases: Vec<String> = vec![
        String::new(),
        "   ".into(),
        "not json".into(),
        "[]".into(),
        format!("{{\"pem\": {:?}, ", KEY),
        conversion(&[("pem", Value::Null)]),
        conversion(&[("pem", json!(""))]),
        conversion(&[("pem", json!(5))]),
        conversion(&[("id", Value::Null)]),
        conversion(&[("id", json!(KEY))]),
        conversion(&[("id", json!(-1))]),
        conversion(&[("slug", json!("Not A Slug"))]),
        conversion(&[("slug", json!(KEY))]),
        conversion(&[("owner", json!({}))]),
        conversion(&[("owner", json!(KEY))]),
        conversion(&[("html_url", Value::Null)]),
        conversion(&[("webhook_secret", json!(7))]),
    ];
    for json in cases {
        let err = Created::parse(&json).expect_err(&json);
        assert!(!err.contains("BEGIN") && !err.contains("MIIE"), "{err}");
        assert!(!err.is_empty() && !err.contains('\n'), "{err:?}");
    }
}

fn status() -> Status {
    Status {
        app: AppName::parse("slice-merge-kk").unwrap(),
        app_id: 1,
        version: "0.1.0".into(),
        build: None,
        service: Service::Running,
        interval_secs: 60,
        last_poll: Some(1_000),
        last_error: None,
        pause: Pause::default(),
        linger: Some(true),
        now: 1_012,
    }
}

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

#[test]
fn a_status_with_and_without_a_build_parses() {
    let json = serde_json::to_string(&status()).unwrap();
    assert!(!json.contains("build"), "no build, no field: {json}");
    assert_eq!(Status::parse(&json).unwrap().build, None);
    let built = Status {
        build: Some(Build {
            number: 412,
            sha: SHA.into(),
        }),
        ..status()
    };
    let json = serde_json::to_string(&built).unwrap();
    assert!(json.contains(r#""build":{"number":412,"#), "{json}");
    assert_eq!(Status::parse(&json).unwrap(), built);
}

#[test]
fn a_build_needs_a_number_and_a_full_sha() {
    let upper = SHA.to_uppercase();
    assert_eq!(
        Build::from_env(Some(" 412 "), Some(&upper)),
        Some(Build {
            number: 412,
            sha: SHA.into()
        })
    );
    for (number, sha) in [
        (None, Some(SHA)),
        (Some("412"), None),
        (Some("x"), Some(SHA)),
        (Some("412"), Some(&SHA[1..])),
        (
            Some("412"),
            Some("g123456789abcdef0123456789abcdef01234567"),
        ),
    ] {
        assert_eq!(Build::from_env(number, sha), None, "{number:?} {sha:?}");
    }
}

#[test]
fn status_parses_the_last_non_empty_line() {
    let json = serde_json::to_string(&status()).unwrap();
    assert_eq!(Status::parse(&json).unwrap(), status());
    let banner = format!("Welcome to devbox\n{{not status}}\n  {json}  \n\n \n");
    assert_eq!(Status::parse(&banner).unwrap(), status());
    let crlf = format!("motd\r\n{json}\r\n");
    assert_eq!(Status::parse(&crlf).unwrap(), status());
    for bad in ["", "\n \n", "Welcome", &format!("{json}\ngarbage"), "{}"] {
        let err = Status::parse(bad).expect_err(bad);
        assert!(!err.contains('\n'), "{err:?}");
    }
    let huge = format!("{}\n{json}", "x".repeat(1 << 20));
    assert_eq!(Status::parse(&huge).unwrap(), status());
}

#[test]
fn status_sentence_says_how_the_app_is_doing() {
    let s = status();
    assert_eq!(
        s.sentence("devbox"),
        "Merge App: running on devbox, last poll 12 s ago."
    );
    let mins = Status {
        last_poll: Some(1_012 - 150),
        ..status()
    };
    assert_eq!(
        mins.sentence("devbox"),
        "Merge App: running on devbox, last poll 2 min ago."
    );
    let failed_poll = Status {
        last_error: Some("rate limited".into()),
        ..status()
    };
    assert_eq!(
        failed_poll.sentence("devbox"),
        "Merge App: running on devbox, last poll 12 s ago failed: rate limited."
    );
    let first = Status {
        last_poll: None,
        ..status()
    };
    assert_eq!(
        first.sentence("devbox"),
        "Merge App: running on devbox, no poll yet."
    );
    let stale = Status {
        last_poll: Some(1_012 - 360),
        last_error: Some("API rate limit exceeded\nretry".into()),
        ..status()
    };
    assert_eq!(
        stale.sentence("devbox"),
        "Merge App on devbox hasn't polled for 6 min: API rate limit exceeded retry."
    );
    let stale_quiet = Status {
        last_poll: Some(1_012 - 181),
        ..status()
    };
    assert_eq!(
        stale_quiet.sentence("devbox"),
        "Merge App on devbox hasn't polled for 3 min."
    );
    let at_limit = Status {
        last_poll: Some(1_012 - 180),
        ..status()
    };
    assert!(at_limit.sentence("devbox").contains("running"));
    let future = Status {
        last_poll: Some(2_000),
        ..status()
    };
    assert!(future.sentence("devbox").contains("last poll 0 s ago"));
    let days = Status {
        last_poll: Some(1_012 - 3 * 86_400),
        ..status()
    };
    assert!(days.sentence("devbox").contains("hasn't polled for 3 d"));
    let zero = Status {
        interval_secs: 0,
        last_poll: Some(1_011),
        ..status()
    };
    assert!(zero.sentence("devbox").contains("running"));

    let with = |service| {
        Status {
            service,
            ..status()
        }
        .sentence("devbox")
    };
    assert_eq!(with(Service::Stopped), "Merge App on devbox is stopped.");
    assert_eq!(
        with(Service::Failed {
            detail: "exit-code.".into()
        }),
        "Merge App on devbox failed: exit-code."
    );
    assert_eq!(
        with(Service::NotInstalled),
        "Merge App isn't installed on devbox."
    );
    assert_eq!(
        with(Service::Unknown {
            detail: "no systemctl".into()
        }),
        "Merge App on devbox: its service can't be checked (no systemctl)."
    );
    let long = with(Service::Failed {
        detail: "x".repeat(5_000),
    });
    assert!(long.len() < 400, "{}", long.len());
}

#[test]
fn status_sentence_adds_the_pause_and_linger_notes() {
    let paused = Status {
        pause: Pause {
            all: Some(Pauser {
                by: "kk".into(),
                at: 1,
                keep_updating_branches: false,
            }),
            repos: BTreeMap::new(),
        },
        ..status()
    };
    // The queue banner and Settings show who paused; the sentence doesn't repeat it.
    assert_eq!(
        paused.sentence("devbox"),
        "Merge App: running on devbox, last poll 12 s ago."
    );
    assert!(paused.healthy());
    let mut repos = BTreeMap::new();
    repos.insert(
        "o/r".to_string(),
        Pauser {
            by: "kk".into(),
            at: 1,
            keep_updating_branches: false,
        },
    );
    let one = Status {
        pause: Pause { all: None, repos },
        ..status()
    };
    assert!(!one.sentence("devbox").contains("paused"));
    let lingerless = Status {
        linger: Some(false),
        ..status()
    };
    assert_eq!(
        lingerless.sentence("devbox"),
        "Merge App: running on devbox, last poll 12 s ago. It stops when you log out of devbox. \
         Run sudo loginctl enable-linger $USER there."
    );
    let mac = Status {
        linger: None,
        ..status()
    };
    assert!(!mac.sentence("devbox").contains("linger"));
}

#[test]
fn healthy_is_exactly_when_the_sentence_is_the_plain_running_one() {
    let services = [
        Service::Running,
        Service::Stopped,
        Service::Failed { detail: "x".into() },
        Service::NotInstalled,
        Service::Unknown { detail: "x".into() },
    ];
    let polls = [
        None,
        Some(1_012),
        Some(1_012 - 180),
        Some(1_012 - 181),
        Some(5_000),
    ];
    let mut seen = [0, 0];
    for service in &services {
        for last_poll in polls {
            for last_error in [None, Some("boom".to_string())] {
                for linger in [None, Some(true), Some(false)] {
                    for all in [
                        None,
                        Some(Pauser {
                            by: "kk".into(),
                            at: 1,
                            keep_updating_branches: false,
                        }),
                    ] {
                        let s = Status {
                            service: service.clone(),
                            last_poll,
                            last_error: last_error.clone(),
                            linger,
                            pause: Pause {
                                all,
                                repos: BTreeMap::new(),
                            },
                            ..status()
                        };
                        let sentence = s.sentence("devbox");
                        let plain = sentence == "Merge App: running on devbox, no poll yet."
                            || (sentence.starts_with("Merge App: running on devbox, last poll ")
                                && sentence.ends_with(" ago.")
                                && !sentence.contains("failed"));
                        assert_eq!(s.healthy(), plain, "{s:?}: {sentence}");
                        assert!(!sentence.contains("paused"), "{sentence}");
                        seen[usize::from(plain)] += 1;
                    }
                }
            }
        }
    }
    assert!(seen[0] > 0 && seen[1] > 0, "{seen:?}");
    let never_polled = Status {
        last_poll: None,
        last_error: Some("bad key".into()),
        ..status()
    };
    assert_eq!(
        never_polled.sentence("devbox"),
        "Merge App on devbox hasn't polled yet: bad key."
    );
}

fn owner(login: &str, org: bool) -> Owner {
    Owner {
        login: login.into(),
        org,
    }
}

#[test]
fn the_manifest_asks_for_a_private_app_with_merge_permissions() {
    let m = manifest(&owner("kk", false), "http://127.0.0.1:5000/done");
    assert_eq!(
        m,
        serde_json::json!({
            "name": "Slice merge (kk)",
            "url": "https://github.com/kk",
            "hook_attributes": {"url": "https://github.com/kk", "active": false},
            "redirect_url": "http://127.0.0.1:5000/done",
            "public": false,
            "default_permissions": {
                "contents": "write",
                "pull_requests": "write",
                "checks": "write",
                "statuses": "read",
                "metadata": "read",
            },
            "default_events": [],
        })
    );
    let long = "a".repeat(39);
    let name = manifest(&owner(&long, true), "x")["name"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(name.chars().count() <= 34, "{name}");
    assert!(
        name.starts_with("Slice merge (aaa") && name.ends_with(')'),
        "{name}"
    );
    let exact = "b".repeat(20);
    let name = manifest(&owner(&exact, false), "x")["name"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(name, format!("Slice merge ({exact})"));
    assert_eq!(name.len(), 34);
}

#[test]
fn the_form_posts_to_the_owner_s_new_app_page() {
    assert_eq!(
        new_app_url(&owner("kk", false), "abc123"),
        "https://github.com/settings/apps/new?state=abc123"
    );
    assert_eq!(
        new_app_url(&owner("my-org", true), "abc"),
        "https://github.com/organizations/my-org/settings/apps/new?state=abc"
    );
    assert_eq!(
        new_app_url(&owner("a/b?c", true), "x y&z"),
        "https://github.com/organizations/a%2Fb%3Fc/settings/apps/new?state=x%20y%26z"
    );
}

#[test]
fn the_form_page_escapes_everything() {
    let evil = owner("x\"><script>alert(1)</script>'&", true);
    let page = form_page(&evil, "http://127.0.0.1:1/done?a=1&b=\"2\"", "st&\"<>");
    assert!(!page.contains("<script>alert"), "{page}");
    assert!(page.contains("method=\"post\""));
    assert!(page.contains("name=\"manifest\""));
    let value_at = page.find("name=\"manifest\" value=\"").unwrap() + 23;
    let raw = &page[value_at..value_at + page[value_at..].find('"').unwrap()];
    let decoded = raw
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    let back: serde_json::Value = serde_json::from_str(&decoded).unwrap();
    assert_eq!(back, manifest(&evil, "http://127.0.0.1:1/done?a=1&b=\"2\""));
    let good = form_page(&owner("kk", false), "http://127.0.0.1:1/done", "abc");
    assert!(good.contains("action=\"https://github.com/settings/apps/new?state=abc\""));
    assert!(good.contains("<button"));
}

#[test]
fn conversion_path_takes_only_a_plain_code() {
    assert_eq!(
        conversion_path("aB3-_x").unwrap(),
        "app-manifests/aB3-_x/conversions"
    );
    for bad in [
        "",
        " abc",
        "abc ",
        "a/b",
        "a?b",
        "..",
        "a%2F",
        "é",
        &"a".repeat(300),
    ] {
        assert!(conversion_path(bad).is_err(), "{bad:?}");
    }
}

// --- Callback: a real listener on 127.0.0.1, driven with raw HTTP ---

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const PAGE: &str = "<p>form page</p>";

fn send(port: u16, raw: &[u8]) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let _ = s.write_all(raw);
    let _ = s.shutdown(std::net::Shutdown::Write);
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

fn get(port: u16, target: &str) -> String {
    send(
        port,
        format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes(),
    )
}

type Waiting = std::thread::JoinHandle<Result<String, String>>;

fn waiting(secs: u64) -> (u16, String, Arc<AtomicBool>, Waiting) {
    let cb = Callback::bind(0).unwrap();
    let (port, state) = (cb.port(), cb.state().to_string());
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let deadline = Instant::now() + Duration::from_secs(secs);
    let handle = std::thread::spawn(move || cb.wait(PAGE, deadline, &flag));
    (port, state, cancel, handle)
}

#[test]
fn bind_gives_a_loopback_url_and_a_random_state() {
    let a = Callback::bind(0).unwrap();
    let b = Callback::bind(0).unwrap();
    assert_ne!(a.port(), 0);
    assert_eq!(a.start_url(), format!("http://127.0.0.1:{}/", a.port()));
    assert_eq!(
        a.redirect_url(),
        format!("http://127.0.0.1:{}/done", a.port())
    );
    assert!(a.state().len() >= 32 && a.state().bytes().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a.state(), b.state());
    assert!(Callback::bind(a.port()).is_err());
}

#[test]
fn wait_serves_the_form_and_returns_the_code() {
    let (port, state, _cancel, handle) = waiting(30);
    let form = get(port, "/");
    assert!(form.starts_with("HTTP/1.1 200"), "{form}");
    assert!(form.contains(PAGE));
    assert!(get(port, "/?x=1").contains(PAGE));
    assert!(get(port, "/favicon.ico").starts_with("HTTP/1.1 404"));
    let post = send(
        port,
        b"POST /done?code=a HTTP/1.1\r\nContent-Length: 0\r\n\r\n",
    );
    assert!(!post.starts_with("HTTP/1.1 200"), "{post}");
    assert!(get(port, "/done?code=abc&state=wrong").starts_with("HTTP/1.1 400"));
    assert!(get(port, &format!("/done?code=abc&state=%20{state}")).starts_with("HTTP/1.1 400"));
    assert!(get(port, &format!("/done?state={state}")).starts_with("HTTP/1.1 400"));
    assert!(send(port, b"garbage\r\n\r\n").starts_with("HTTP/1.1 400"));
    assert!(send(port, b"").is_empty() || !handle.is_finished());
    let big = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(20_000));
    let refused = send(port, big.as_bytes());
    assert!(
        refused.is_empty() || refused.starts_with("HTTP/1.1 431"),
        "{refused}"
    );
    assert!(!handle.is_finished());

    let done = get(port, &format!("/done?state={state}&code=c0de%2D1_x"));
    assert!(done.starts_with("HTTP/1.1 200"), "{done}");
    assert!(done.contains("Slice"));
    assert!(done.contains("Referrer-Policy: no-referrer"));
    assert_eq!(handle.join().unwrap().unwrap(), "c0de-1_x");
}

#[test]
fn github_s_error_ends_the_wait_with_its_words() {
    let (port, state, _cancel, handle) = waiting(30);
    let page = get(
        port,
        &format!("/done?error=access_denied&error_description=You+said+%3Cno%3E&state={state}"),
    );
    assert!(!page.contains("<no>"), "{page}");
    let err = handle.join().unwrap().unwrap_err();
    assert!(err.contains("You said <no>"), "{err}");
}

#[test]
fn github_s_error_without_the_state_is_waited_past() {
    let (port, state, _cancel, handle) = waiting(30);
    for target in [
        "/done?error=access_denied&error_description=evil".to_string(),
        "/done?error=access_denied&state=0123456789abcdef0123456789abcdef".to_string(),
    ] {
        assert!(get(port, &target).starts_with("HTTP/1.1 400"), "{target}");
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !handle.is_finished(),
        "an error without the state ended the wait"
    );
    get(port, &format!("/done?state={state}&code=ok"));
    assert_eq!(handle.join().unwrap().unwrap(), "ok");
}

#[test]
fn a_request_for_another_host_gets_400() {
    let (port, state, _cancel, handle) = waiting(30);
    let ask = |host: &str, target: &str| {
        send(
            port,
            format!("GET {target} HTTP/1.1\r\n{host}\r\n\r\n").as_bytes(),
        )
    };
    let done = format!("/done?state={state}&code=evil");
    for host in [
        String::new(),
        "Host: evil.example".into(),
        format!("Host: evil.example:{port}"),
        "Host: localhost".into(),
        "Host: 127.0.0.1".into(),
    ] {
        let page = ask(&host, "/");
        assert!(page.starts_with("HTTP/1.1 400"), "{host}: {page}");
        assert!(!page.contains(PAGE) && !page.contains(&state), "{page}");
        assert!(ask(&host, &done).starts_with("HTTP/1.1 400"), "{host}");
    }
    assert!(!handle.is_finished());
    assert!(ask(&format!("host:  127.0.0.1:{port} "), "/").contains(PAGE));
    get(port, &format!("/done?state={state}&code=ok"));
    assert_eq!(handle.join().unwrap().unwrap(), "ok");
}

#[test]
fn idle_connections_dont_hold_up_the_redirect() {
    let (port, state, _cancel, handle) = waiting(60);
    let idle: Vec<TcpStream> = (0..30)
        .map(|_| {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(b"GET / HTT").unwrap();
            s
        })
        .collect();
    std::thread::sleep(Duration::from_millis(100));
    let at = Instant::now();
    let done = get(port, &format!("/done?state={state}&code=ok"));
    assert!(done.starts_with("HTTP/1.1 200"), "{done}");
    assert_eq!(handle.join().unwrap().unwrap(), "ok");
    assert!(at.elapsed() < Duration::from_secs(3), "{:?}", at.elapsed());
    drop(idle);
}

#[test]
fn a_bad_code_with_the_right_state_is_refused() {
    let (port, state, _cancel, handle) = waiting(30);
    get(port, &format!("/done?code=a%2Fb&state={state}"));
    assert!(handle.join().unwrap().is_err());
}

#[test]
fn wait_gives_up_on_cancel_and_deadline() {
    let (port, _state, cancel, handle) = waiting(30);
    let _idle = TcpStream::connect(("127.0.0.1", port)).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let at = Instant::now();
    cancel.store(true, Ordering::SeqCst);
    assert!(handle.join().unwrap().is_err());
    assert!(at.elapsed() < Duration::from_secs(1), "{:?}", at.elapsed());

    let cb = Callback::bind(0).unwrap();
    let at = Instant::now();
    let never = AtomicBool::new(false);
    let err = cb
        .wait(PAGE, Instant::now() + Duration::from_millis(300), &never)
        .unwrap_err();
    assert!(at.elapsed() < Duration::from_secs(2), "{err}");
}

#[test]
fn an_older_pause_file_loads_with_branch_updates_off_and_off_is_left_out() {
    let old: Pause = serde_json::from_str(
        r#"{"all": {"by": "kk", "at": 5}, "repos": {"o/r": {"by": "ann", "at": 6}}}"#,
    )
    .unwrap();
    assert!(!old.all.as_ref().unwrap().keep_updating_branches);
    assert!(!old.for_repo("o/r").unwrap().keep_updating_branches);
    let text = serde_json::to_string(&old).unwrap();
    assert!(!text.contains("keep_updating_branches"), "{text}");

    let on = Pauser {
        by: "kk".into(),
        at: 5,
        keep_updating_branches: true,
    };
    let text = serde_json::to_string(&on).unwrap();
    assert_eq!(text, r#"{"by":"kk","at":5,"keep_updating_branches":true}"#);
    assert_eq!(serde_json::from_str::<Pauser>(&text).unwrap(), on);
}

#[test]
fn a_repository_pause_without_branch_updates_wins_over_a_pause_of_everything_with_them() {
    let pauser = |by: &str, keep| Pauser {
        by: by.into(),
        at: 1,
        keep_updating_branches: keep,
    };
    let mut p = Pause {
        all: Some(pauser("b", true)),
        repos: [("o/r".to_string(), pauser("a", false))].into(),
    };
    assert_eq!(p.for_repo("O/R"), Some(&pauser("a", false)));
    assert_eq!(p.for_repo("o/other"), Some(&pauser("b", true)));
    // Both keep updating, or only the repository does: everything's pause decides.
    p.repos.insert("o/r".into(), pauser("a", true));
    assert_eq!(p.for_repo("o/r"), Some(&pauser("b", true)));
    p.all = Some(pauser("b", false));
    assert_eq!(p.for_repo("o/r"), Some(&pauser("b", false)));
}
