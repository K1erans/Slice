use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A key the stand-in accepts.
pub(crate) const KEY: &str = "tsk_TestKey_5f1c9e0a7b";

/// What the fake answers to the nth request (0-based).
#[derive(Clone)]
pub(crate) enum Reply {
    /// Probability for q0, by the request's code.
    Answer(fn(&str) -> f64),
    Status(u16, &'static str),
    Raw(&'static str),
    /// A matching answer padded to this many bytes.
    Padded(usize),
    Hang,
}

pub(crate) struct Seen {
    path: String,
    auth: Option<String>,
    expect: Option<String>,
    pub(crate) body: serde_json::Value,
    /// The key showed up in some process's argv or environment while the request was open.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    key_in_proc: bool,
}

/// A stand-in Jev server on localhost; it stops when dropped.
pub(crate) struct Fake {
    pub(crate) base: String,
    pub(crate) seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
    addr: std::net::SocketAddr,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
    }
}

/// Starts a stand-in answering the nth request with `replies[n]`, the last one from then on.
pub(crate) fn fake(replies: Vec<Reply>) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let count = Arc::new(AtomicUsize::new(0));
    let (seen2, stop2) = (seen.clone(), stop.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if stop2.load(Ordering::SeqCst) {
                return;
            }
            let Ok(stream) = stream else { continue };
            let n = count.fetch_add(1, Ordering::SeqCst);
            let reply = replies.get(n).or(replies.last()).cloned().unwrap();
            let seen = seen2.clone();
            std::thread::spawn(move || serve(stream, reply, &seen));
        }
    });
    Fake {
        base: format!("http://{addr}"),
        seen,
        stop,
        addr,
    }
}

fn serve(mut stream: TcpStream, reply: Reply, seen: &Mutex<Vec<Seen>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
    let (mut auth, mut expect, mut len) = (None, None, 0);
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).unwrap();
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        let (name, value) = h.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "authorization" => auth = Some(value.trim().to_string()),
            "expect" => expect = Some(value.trim().to_string()),
            "content-length" => len = value.trim().parse().unwrap(),
            _ => {}
        }
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body).unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let code = body["state"]["code"].as_str().unwrap_or("").to_string();
    seen.lock().unwrap().push(Seen {
        path,
        auth,
        expect,
        body,
        key_in_proc: key_in_any_process(),
    });
    let (status, text) = match reply {
        Reply::Answer(p) => (200, serde_json::json!({"model": slice_core::rules::jev::MODEL, "answers": {"q0": {"type": "noul", "noul": p(&code)}}}).to_string()),
        Reply::Status(s, t) => (s, t.to_string()),
        Reply::Raw(t) => (200, t.to_string()),
        Reply::Padded(n) => {
            let answer = r#","answers":{"q0":{"type":"noul","noul":0.95}}}"#;
            let pad = n.saturating_sub(answer.len() + r#"{"pad":""#.len());
            (200, format!(r#"{{"pad":"{}"{answer}"#, "x".repeat(pad)))
        }
        Reply::Hang => {
            std::thread::sleep(Duration::from_secs(4));
            return;
        }
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
}

/// Every process this user can see, argv and environment.
fn key_in_any_process() -> bool {
    let Ok(dir) = fs::read_dir("/proc") else {
        return false;
    };
    dir.flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .chars()
                .all(|c| c.is_ascii_digit())
        })
        .any(|e| {
            ["cmdline", "environ"].iter().any(|f| {
                fs::read(e.path().join(f))
                    .is_ok_and(|b| b.windows(KEY.len()).any(|w| w == KEY.as_bytes()))
            })
        })
}

fn ask<'a>(answer: &'a str, code: &'a str, control: &'a str) -> Ask<'a> {
    Ask {
        question: "What happens when the send fails?",
        expected: "It retries.",
        answer,
        code,
        control,
    }
}

/// The fake answers at once, but a loaded machine can take seconds, and a late answer
/// would be asked again. Only the hang test needs a short limit, so it uses [`hasty`].
fn fast(key: &str, ask: &Ask, base: &str) -> Result<Grade, String> {
    grade_within(key, ask, base, Duration::from_secs(10))
}

fn hasty(key: &str, ask: &Ask, base: &str) -> Result<Grade, String> {
    grade_within(key, ask, base, Duration::from_secs(1))
}

#[test]
fn thresholds() {
    assert_eq!(verdict(0.94, Some(0.94)), Grade::Match);
    assert_eq!(verdict(0.89, Some(0.02)), Grade::Generic);
    assert_eq!(verdict(0.55, Some(0.5)), Grade::Partial);
    assert_eq!(verdict(0.14, Some(0.1)), Grade::Miss);
    assert_eq!(verdict(0.9, None), Grade::Match);
    assert_eq!(
        verdict(0.5, Some(0.06)),
        Grade::Generic,
        "a middling match with no specificity is generic"
    );
    // Edges: each threshold is the first value on the better side.
    assert_eq!(verdict(0.39999, None), Grade::Miss);
    assert_eq!(verdict(0.4, None), Grade::Partial);
    assert_eq!(verdict(0.69999, None), Grade::Partial);
    assert_eq!(verdict(0.7, None), Grade::Match);
    assert_eq!(verdict(0.9, Some(0.29999)), Grade::Generic);
    assert_eq!(verdict(0.9, Some(0.3)), Grade::Match);
    assert_eq!(
        verdict(0.3, Some(-0.5)),
        Grade::Miss,
        "a miss wins over generic"
    );
}

#[test]
fn the_answer_is_quoted_as_prose() {
    assert_eq!(
        statement("I think it \"renames\" the\n  file "),
        "behaves as this explanation says: \"I think it 'renames' the file\""
    );
    assert_eq!(
        statement(&"é".repeat(3000)).chars().count(),
        "behaves as this explanation says: \"\"".len() + 2000
    );
}

#[test]
fn sends_what_jrep_sends() {
    let jev = fake(vec![Reply::Answer(|_| 0.94)]);
    let grade = fast(
        KEY,
        &ask("It retries the send", "fn send() {}", ""),
        &jev.base,
    )
    .unwrap();
    assert_eq!(grade, Grade::Match);
    let seen = jev.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "no control: one request");
    let r = &seen[0];
    assert_eq!(r.path, "/v1/systemone");
    assert_eq!(r.auth.as_deref(), Some(format!("Bearer {KEY}").as_str()));
    assert_eq!(
        r.body,
        serde_json::json!({
            "model": "jev-1.16.0",
            "state": {"path": "", "code": "fn send() {}"},
            "questions": {"q0": {"type": "noul", "instructions": "The `code` behaves as this explanation says: \"It retries the send\""}},
        })
    );
}

// Reads every process's argv and environment from /proc, which macOS doesn't have. The request
// assertions above still run there.
#[cfg(target_os = "linux")]
#[test]
fn the_key_is_never_in_argv_or_environment() {
    let jev = fake(vec![Reply::Answer(|_| 0.9)]);
    fast(KEY, &ask("a", "b", ""), &jev.base).unwrap();
    let seen = jev.seen.lock().unwrap();
    assert!(
        seen[0].auth.as_deref().is_some_and(|a| a.contains(KEY)),
        "the key did arrive"
    );
    assert!(
        std::path::Path::new("/proc/self/cmdline").exists(),
        "this check needs /proc"
    );
    assert!(
        !seen[0].key_in_proc,
        "the key was visible in a process's argv or environment"
    );
}

#[test]
fn specificity_is_target_minus_control() {
    // 0.9 on the target, 0.85 on the control: true of both, so generic.
    let jev = fake(vec![Reply::Answer(|code| {
        if code == "target" { 0.9 } else { 0.85 }
    })]);
    assert_eq!(
        fast(
            KEY,
            &ask("handles the error", "target", "control"),
            &jev.base
        )
        .unwrap(),
        Grade::Generic
    );
    let seen = jev.seen.lock().unwrap();
    let mut codes: Vec<&str> = seen
        .iter()
        .map(|s| s.body["state"]["code"].as_str().unwrap())
        .collect();
    codes.sort();
    assert_eq!(codes, ["control", "target"]);
    drop(seen);
    let jev = fake(vec![Reply::Answer(|code| {
        if code == "target" { 0.95 } else { 0.1 }
    })]);
    assert_eq!(
        fast(KEY, &ask("retries", "target", "control"), &jev.base).unwrap(),
        Grade::Match
    );
}

#[test]
fn whitespace_only_control_is_no_control() {
    let jev = fake(vec![Reply::Answer(|_| 0.5)]);
    assert_eq!(
        fast(KEY, &ask("a", "target", "  \n "), &jev.base).unwrap(),
        Grade::Partial
    );
    assert_eq!(jev.seen.lock().unwrap().len(), 1);
}

#[test]
fn code_is_capped_at_24000_chars() {
    let jev = fake(vec![Reply::Answer(|_| 0.9)]);
    let code = "ü".repeat(30_000);
    fast(KEY, &ask("a", &code, ""), &jev.base).unwrap();
    let sent = jev.seen.lock().unwrap()[0].body["state"]["code"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(sent.chars().count(), 24_000);
    assert!(
        jev.seen.lock().unwrap()[0].expect.is_none(),
        "no 100-continue wait on big bodies"
    );
}

#[test]
fn a_500_is_retried_once() {
    let jev = fake(vec![Reply::Status(500, "oops"), Reply::Answer(|_| 0.1)]);
    assert_eq!(
        fast(KEY, &ask("a", "b", ""), &jev.base).unwrap(),
        Grade::Miss
    );
    assert_eq!(jev.seen.lock().unwrap().len(), 2);
}

#[test]
fn two_failures_are_an_error() {
    let jev = fake(vec![Reply::Status(503, "busy")]);
    let e = fast(KEY, &ask("a", "b", ""), &jev.base).unwrap_err();
    assert!(e.contains("503"), "{e}");
    assert!(!e.contains(KEY));
    assert_eq!(jev.seen.lock().unwrap().len(), 2, "two attempts, no more");
}

#[test]
fn a_timeout_is_retried_then_an_error() {
    let jev = fake(vec![Reply::Hang]);
    let start = Instant::now();
    let e = hasty(KEY, &ask("a", "b", ""), &jev.base).unwrap_err();
    assert!(e.contains("did not answer"), "{e}");
    assert_eq!(jev.seen.lock().unwrap().len(), 2);
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );
    let jev = fake(vec![Reply::Hang, Reply::Answer(|_| 0.9)]);
    // Shorter than the hang, but long enough for a busy machine to answer the retry.
    let wait = Duration::from_secs(3);
    assert_eq!(
        grade_within(KEY, &ask("a", "b", ""), &jev.base, wait).unwrap(),
        Grade::Match
    );
}

#[test]
fn a_refused_key_is_not_retried() {
    let jev = fake(vec![Reply::Status(401, "{\"error\":\"bad key\"}")]);
    let e = fast("BAD", &ask("a", "b", ""), &jev.base).unwrap_err();
    assert!(e.contains("refused the key"), "{e}");
    assert_eq!(jev.seen.lock().unwrap().len(), 1);
}

#[test]
fn malformed_replies_are_errors() {
    for raw in [
        "not json",
        "{}",
        "{\"answers\":{\"q0\":{\"noul\":\"high\"}}}",
        "{\"answers\":{\"q0\":{\"noul\":1.5}}}",
        "",
    ] {
        let jev = fake(vec![Reply::Raw(raw)]);
        let e = fast(KEY, &ask("a", "b", ""), &jev.base).unwrap_err();
        assert!(e.contains("could not read"), "{raw}: {e}");
        assert_eq!(jev.seen.lock().unwrap().len(), 1, "{raw}: not retried");
    }
}

#[test]
fn a_reply_up_to_a_mebibyte_is_read() {
    let jev = fake(vec![Reply::Padded(MAX_REPLY - 64)]);
    assert_eq!(fast(KEY, &ask("a", "b", ""), &jev.base), Ok(Grade::Match));
}

#[test]
fn a_reply_over_a_mebibyte_is_refused_unread() {
    let jev = fake(vec![
        Reply::Padded(MAX_REPLY + 1),
        Reply::Padded(8 * MAX_REPLY),
    ]);
    for _ in 0..2 {
        let e = fast(KEY, &ask("a", "b", ""), &jev.base).unwrap_err();
        assert!(e.contains("too large"), "{e}");
    }
    assert_eq!(jev.seen.lock().unwrap().len(), 2, "not retried");
}

#[test]
fn nothing_listening_is_an_error() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let e = fast(KEY, &ask("a", "b", ""), &format!("http://127.0.0.1:{port}")).unwrap_err();
    assert!(e.contains("Could not reach Jev"), "{e}");
}

#[test]
fn a_redirect_is_not_followed() {
    let jev = fake(vec![Reply::Status(302, "")]);
    let e = fast(KEY, &ask("a", "b", ""), &jev.base).unwrap_err();
    assert!(e.contains("302"), "{e}");
    assert_eq!(jev.seen.lock().unwrap().len(), 1);
}

#[test]
fn empty_inputs_are_refused_before_sending() {
    let jev = fake(vec![Reply::Answer(|_| 0.9)]);
    assert!(
        fast(KEY, &ask("  \n", "b", ""), &jev.base).is_err(),
        "blank answer"
    );
    assert!(fast(KEY, &ask("a", "", ""), &jev.base).is_err(), "no code");
    assert!(fast("", &ask("a", "b", ""), &jev.base).is_err(), "no key");
    assert!(
        fast("ab\ncd", &ask("a", "b", ""), &jev.base).is_err(),
        "key with a newline"
    );
    assert!(jev.seen.lock().unwrap().is_empty());
}

#[test]
fn key_file_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let d = Some(dir.path());
    assert_eq!(load_in(d), None);
    assert_eq!(
        save_in(d, "  tsk_abc-123  \n").unwrap(),
        KeyStore::File,
        "no keychain under test"
    );
    assert_eq!(
        load_in(d).as_deref(),
        Some("tsk_abc-123"),
        "padding trimmed"
    );
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(dir.path().join("jev-key"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    save_in(d, "tsk_new").unwrap();
    assert_eq!(load_in(d).as_deref(), Some("tsk_new"), "replaced");
    forget_in(d);
    assert_eq!(load_in(d), None);
    forget_in(d); // twice is fine
    assert_eq!(
        fs::read_dir(dir.path()).unwrap().count(),
        0,
        "nothing left behind"
    );
}

#[test]
fn bad_keys_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    for key in ["", "   ", "a b", "a\"b", "a\\b", "ab\ncd", "a\u{202e}b"] {
        assert!(save_in(Some(dir.path()), key).is_err(), "{key:?}");
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    assert!(
        save_in(None, "tsk").is_err(),
        "no config folder and no keychain"
    );
}

#[test]
fn an_empty_key_file_is_no_key() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("jev-key"), " \n").unwrap();
    assert_eq!(load_in(Some(dir.path())), None);
}

#[test]
fn public_key_calls_touch_nothing_under_test() {
    // No config folder under test and no keychain: nothing to find, nowhere to save.
    assert_eq!(load_key(), None);
    assert!(save_key("tsk_x").is_err());
    forget_key();
}
