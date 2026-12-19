use super::*;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

const SECRET: &[u8] = b"It's a Secret to Everybody";

fn start() -> (Listener, Receiver<Wake>) {
    let (tx, rx) = mpsc::channel();
    let listener = listen("127.0.0.1:0", SECRET.to_vec(), tx).unwrap();
    (listener, rx)
}

fn sign(secret: &[u8], body: &[u8]) -> String {
    let tag = ring::hmac::sign(&ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret), body);
    let hex: String = tag.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256={hex}")
}

/// Sends raw bytes and returns the response's status code (0 when the server closed without answering).
fn send(l: &Listener, request: &[u8]) -> u16 {
    let mut s = TcpStream::connect(l.local_addr()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
    // The server may close before reading everything (413, 431, too many connections): a failed write is fine.
    let _ = s.write_all(request);
    let _ = s.shutdown(Shutdown::Write);
    let mut reply = Vec::new();
    let _ = s.read_to_end(&mut reply);
    let text = String::from_utf8_lossy(&reply);
    text.split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

fn delivery(event: &str, id: &str, signature: Option<&str>, body: &str) -> Vec<u8> {
    let mut head = format!(
        "POST /webhook HTTP/1.1\r\nHost: example\r\nX-GitHub-Event: {event}\r\nX-GitHub-Delivery: {id}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(sig) = signature {
        head.push_str(&format!("X-Hub-Signature-256: {sig}\r\n"));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body.as_bytes());
    bytes
}

fn signed(event: &str, id: &str, body: &str) -> Vec<u8> {
    delivery(event, id, Some(&sign(SECRET, body.as_bytes())), body)
}

const PR_BODY: &str = r#"{"action":"opened","repository":{"full_name":"octo/hello"}}"#;

fn no_wake(rx: &Receiver<Wake>) {
    assert_eq!(
        rx.recv_timeout(Duration::from_millis(200)),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
}

#[test]
fn a_signed_delivery_wakes_its_repository() {
    let (l, rx) = start();
    assert_eq!(send(&l, &signed("pull_request", "d-1", PR_BODY)), 202);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)),
        Ok(Wake::Repo("octo/hello".into()))
    );
    no_wake(&rx);
}

#[test]
fn unsigned_and_wrongly_signed_deliveries_are_rejected_and_wake_nothing() {
    let (l, rx) = start();
    assert_eq!(
        send(&l, &delivery("pull_request", "d-1", None, PR_BODY)),
        401
    );
    let wrong_key = sign(b"another secret", PR_BODY.as_bytes());
    assert_eq!(
        send(
            &l,
            &delivery("pull_request", "d-2", Some(&wrong_key), PR_BODY)
        ),
        401
    );
    let other_body = sign(SECRET, b"{}");
    assert_eq!(
        send(
            &l,
            &delivery("pull_request", "d-3", Some(&other_body), PR_BODY)
        ),
        401
    );
    for bad in ["", "sha256=", "sha256=zz", "sha1=abcd", "sha256=abc"] {
        assert_eq!(
            send(&l, &delivery("pull_request", "d-4", Some(bad), PR_BODY)),
            401,
            "{bad:?}"
        );
    }
    no_wake(&rx);
    // A rejected delivery doesn't use up its ID: the real one still gets through.
    assert_eq!(send(&l, &signed("pull_request", "d-1", PR_BODY)), 202);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)),
        Ok(Wake::Repo("octo/hello".into()))
    );
}

#[test]
fn a_signature_with_padding_and_capital_hex_still_verifies() {
    let (l, rx) = start();
    let sig = format!(
        "  {}  ",
        sign(SECRET, PR_BODY.as_bytes())
            .to_uppercase()
            .replace("SHA256=", "sha256=")
    );
    assert_eq!(
        send(&l, &delivery("pull_request", "d-1", Some(&sig), PR_BODY)),
        202
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)),
        Ok(Wake::Repo("octo/hello".into()))
    );
}

#[test]
fn a_duplicate_delivery_wakes_once() {
    let (l, rx) = start();
    assert_eq!(send(&l, &signed("pull_request", "d-1", PR_BODY)), 202);
    assert_eq!(send(&l, &signed("pull_request", "d-1", PR_BODY)), 202);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)),
        Ok(Wake::Repo("octo/hello".into()))
    );
    no_wake(&rx);
    assert_eq!(send(&l, &signed("pull_request", "d-2", PR_BODY)), 202);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)),
        Ok(Wake::Repo("octo/hello".into()))
    );
}

#[test]
fn only_the_last_thousand_deliveries_are_remembered() {
    let mut seen = Seen::default();
    assert!(seen.insert("first"));
    for i in 0..999 {
        assert!(seen.insert(&format!("d-{i}")));
    }
    assert!(!seen.insert("first"));
    assert!(seen.insert("one more"));
    assert!(
        seen.insert("first"),
        "the oldest ID is forgotten after 1,000 newer ones"
    );
}

#[test]
fn a_ping_is_accepted_and_wakes_nothing() {
    let (l, rx) = start();
    assert_eq!(
        send(
            &l,
            &signed("ping", "d-1", r#"{"zen":"Keep it logically awesome."}"#)
        ),
        202
    );
    no_wake(&rx);
}

#[test]
fn installation_events_wake_every_repository() {
    let (l, rx) = start();
    assert_eq!(
        send(
            &l,
            &signed("installation", "d-1", r#"{"action":"created"}"#)
        ),
        202
    );
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(Wake::All));
    let body = r#"{"action":"added","repository":{"full_name":"octo/ignored"}}"#;
    assert_eq!(
        send(&l, &signed("installation_repositories", "d-2", body)),
        202
    );
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(Wake::All));
}

#[test]
fn an_event_without_a_repository_wakes_nothing() {
    let (l, rx) = start();
    for (i, body) in [
        "{}",
        r#"{"repository":{}}"#,
        r#"{"repository":{"full_name":7}}"#,
        "not json",
        "",
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            send(&l, &signed("push", &format!("d-{i}"), body)),
            202,
            "{body:?}"
        );
    }
    let no_event = format!(
        "POST / HTTP/1.1\r\nX-Hub-Signature-256: {}\r\nContent-Length: {}\r\n\r\n{PR_BODY}",
        sign(SECRET, PR_BODY.as_bytes()),
        PR_BODY.len()
    );
    assert_eq!(send(&l, no_event.as_bytes()), 202);
    no_wake(&rx);
}

#[test]
fn anything_but_a_post_is_refused() {
    let (l, rx) = start();
    assert_eq!(send(&l, b"GET / HTTP/1.1\r\nHost: x\r\n\r\n"), 405);
    assert_eq!(
        send(&l, b"PUT /webhook HTTP/1.1\r\nContent-Length: 0\r\n\r\n"),
        405
    );
    no_wake(&rx);
}

#[test]
fn malformed_requests_get_400() {
    let (l, rx) = start();
    let sig = sign(SECRET, PR_BODY.as_bytes());
    for request in [
        "garbage\r\n\r\n".to_string(),
        "POST /\r\n\r\n".to_string(),
        "POST / SPDY/3\r\n\r\n".to_string(),
        "POST / HTTP/1.1\r\nno colon here\r\n\r\n".to_string(),
        "POST / HTTP/1.1\r\nContent-Length: lots\r\n\r\n".to_string(),
        "POST / HTTP/1.1\r\nContent-Length: -1\r\n\r\n".to_string(),
        format!(
            "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\nX-Hub-Signature-256: {sig}\r\n\r\n"
        ),
    ] {
        assert_eq!(send(&l, request.as_bytes()), 400, "{request:?}");
    }
    no_wake(&rx);
}

#[test]
fn a_whitespace_padded_content_length_and_headers_are_read() {
    let (l, rx) = start();
    let request = format!(
        "POST / HTTP/1.1\r\nx-github-event:   pull_request  \r\ncontent-length:  {}  \r\nx-hub-signature-256: {}\r\n\r\n{PR_BODY}",
        PR_BODY.len(),
        sign(SECRET, PR_BODY.as_bytes())
    );
    assert_eq!(send(&l, request.as_bytes()), 202);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)),
        Ok(Wake::Repo("octo/hello".into()))
    );
}

#[test]
fn oversized_requests_are_refused() {
    let (l, rx) = start();
    let too_big = format!(
        "POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        MAX_BODY + 1
    );
    assert_eq!(send(&l, too_big.as_bytes()), 413);
    let huge_head = format!(
        "POST / HTTP/1.1\r\nX-Padding: {}\r\n\r\n",
        "a".repeat(MAX_HEAD)
    );
    assert_eq!(send(&l, huge_head.as_bytes()), 431);
    no_wake(&rx);
}

#[test]
fn a_body_at_the_limit_is_read() {
    let (l, rx) = start();
    let mut body = br#"{"repository":{"full_name":"octo/big"},"pad":""#.to_vec();
    body.resize(MAX_BODY - 2, b'x');
    body.extend_from_slice(b"\"}");
    let body = String::from_utf8(body).unwrap();
    assert_eq!(send(&l, &signed("push", "d-1", &body)), 202);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)),
        Ok(Wake::Repo("octo/big".into()))
    );
}

#[test]
fn a_connection_closed_early_gets_no_answer_and_wakes_nothing() {
    let (l, rx) = start();
    assert_eq!(send(&l, b""), 0);
    // Half the body, then the client hangs up.
    let full = signed("pull_request", "d-1", PR_BODY);
    assert_eq!(send(&l, &full[..full.len() - 5]), 0);
    no_wake(&rx);
}

#[test]
fn a_stalled_client_does_not_hold_up_the_next_delivery() {
    let (l, rx) = start();
    let mut stalled = TcpStream::connect(l.local_addr()).unwrap();
    let full = signed("pull_request", "d-1", PR_BODY);
    stalled.write_all(&full[..40]).unwrap();
    assert_eq!(send(&l, &signed("pull_request", "d-2", PR_BODY)), 202);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)),
        Ok(Wake::Repo("octo/hello".into()))
    );
    drop(stalled);
}

#[test]
fn connections_past_the_limit_are_closed() {
    let (l, _rx) = start();
    let stalled: Vec<TcpStream> = (0..MAX_CONNECTIONS)
        .map(|_| {
            let mut s = TcpStream::connect(l.local_addr()).unwrap();
            s.write_all(b"POST / HTTP/1.1\r\n").unwrap();
            s
        })
        .collect();
    assert_eq!(send(&l, &signed("pull_request", "d-1", PR_BODY)), 0);
    drop(stalled);
}

#[test]
fn listen_reports_a_bad_address() {
    let (tx, _rx) = mpsc::channel();
    assert!(listen("not an address", SECRET.to_vec(), tx).is_err());
}

#[test]
fn a_body_over_5_mib_is_refused_and_16_connections_are_served_at_once() {
    let (l, rx) = start();
    let over = format!(
        "POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        5 * 1024 * 1024 + 1
    );
    assert_eq!(send(&l, over.as_bytes()), 413);
    let stalled: Vec<TcpStream> = (0..16)
        .map(|_| {
            let mut s = TcpStream::connect(l.local_addr()).unwrap();
            s.write_all(b"POST / HTTP/1.1\r\n").unwrap();
            s
        })
        .collect();
    assert_eq!(send(&l, &signed("pull_request", "d-1", PR_BODY)), 0);
    drop(stalled);
    no_wake(&rx);
}
