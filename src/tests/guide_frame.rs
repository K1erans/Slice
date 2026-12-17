//! The ready guided frame on a real guide (`Review.real`): declared and assessed doors in the
//! Briefing, unclassified chapters, missed and skipped files, the plan source, and Jev on
//! one-way written answers. The demo (`real == None`) is covered by the review tests.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::*;
use crate::guide::{DoorKind, JevVerdict, PlanSource, ReviewTarget};
use crate::state::SettingsTab;
use crate::views::review::briefing::sample;
use crate::views::review::frame::{self, LeftTab, Stop};

/// Any element shows exactly `label`.
fn shows(rt: &Runtime<State>, label: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref() == Some(label))
}

/// Some element's text contains `part`.
fn mentions(rt: &Runtime<State>, part: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(part)))
}

fn opened(target: ReviewTarget, declared: Option<DoorKind>) -> Runtime<State> {
    let mut rt = app();
    rt.update(|s, _| sample::ready(s, target, declared));
    run(&mut rt, 0.2);
    rt
}

fn pr(declared: Option<DoorKind>) -> Runtime<State> {
    opened(ReviewTarget::PullRequest(212), declared)
}

// ---------------------------------------------------------------------------
// Doors

#[test]
fn the_pull_request_scenes_name_their_branches() {
    use crate::views::review::{briefing, deep_read};
    let scenes = [
        (
            "review-guide-doors",
            briefing::scene_guide_doors as fn(&mut State),
        ),
        ("review-guide-jev-off", deep_read::scene_guide_jev_off),
        ("review-guide-jev-graded", deep_read::scene_guide_jev_graded),
    ];
    for (name, scene) in scenes {
        let mut rt = app();
        rt.update(|s, _| scene(s));
        run(&mut rt, 0.2);
        assert!(
            mentions(&rt, "#212 · revoke-sessions → main"),
            "{name}: the source line names the head and base"
        );
        assert!(!mentions(&rt, " · →"), "{name}: no empty branch");
        assert!(
            shows(&rt, "Revoke every session when a password changes"),
            "{name}: the title"
        );
    }
}

#[test]
fn a_two_way_declaration_against_a_one_way_chapter_is_called_out() {
    let rt = pr(Some(DoorKind::TwoWay));
    assert!(rt.find("review/brief/doors").is_some());
    assert!(rt.find("review/brief/doors/mismatch").is_some());
    assert!(shows(
        &rt,
        "Author says two-way · the guide found a one-way door in chapter 2"
    ));
}

#[test]
fn the_callout_names_the_first_one_way_chapter() {
    let mut rt = pr(Some(DoorKind::TwoWay));
    rt.update(|s, _| {
        let g = s.review.as_mut().unwrap().guide.as_mut().unwrap();
        let mut door = g.sections[1].door.clone().unwrap();
        door.kind = DoorKind::OneWay;
        g.sections[0].door = Some(door);
    });
    run(&mut rt, 0.1);
    assert!(shows(
        &rt,
        "Author says two-way · the guide found a one-way door in chapter 1"
    ));
}

#[test]
fn the_callout_opens_that_chapter() {
    let mut rt = pr(Some(DoorKind::TwoWay));
    rt.click("review/brief/doors/mismatch/open");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.review_ui.frame.stop, Stop::Card(1));
}

#[test]
fn no_callout_when_the_author_agrees_or_no_chapter_is_one_way() {
    let rt = pr(Some(DoorKind::OneWay));
    assert!(rt.find("review/brief/doors").is_some());
    assert!(rt.find("review/brief/doors/mismatch").is_none());

    let mut rt = pr(Some(DoorKind::TwoWay));
    rt.update(|s, _| {
        let g = s.review.as_mut().unwrap().guide.as_mut().unwrap();
        g.sections[1].door.as_mut().unwrap().kind = DoorKind::TwoWay;
    });
    run(&mut rt, 0.1);
    assert!(rt.find("review/brief/doors/mismatch").is_none());
}

#[test]
fn a_missing_declaration_is_not_declared_never_two_way() {
    let rt = pr(None);
    let declared = rt
        .find("review/brief/doors/declared")
        .expect("the declared door");
    let _ = declared;
    assert!(shows(&rt, "Not declared"));
    assert!(rt.find("review/brief/doors/mismatch").is_none());
}

#[test]
fn local_changes_and_branches_show_no_declared_door() {
    for target in [ReviewTarget::LocalChanges, ReviewTarget::Branch] {
        let rt = opened(target, Some(DoorKind::TwoWay));
        assert!(rt.find("review/brief/doors/declared").is_none());
        assert!(rt.find("review/brief/doors/mismatch").is_none());
        assert!(!shows(&rt, "Not declared"));
    }
}

#[test]
fn the_demo_briefing_has_no_doors_block() {
    let mut rt = app();
    rt.update(|s, _| crate::views::review::frame::scene_briefing(s));
    run(&mut rt, 0.2);
    assert!(rt.find("review/plan").is_some());
    assert!(rt.find("review/brief/doors").is_none());
}

#[test]
fn a_chapter_without_a_door_is_unclassified() {
    let mut rt = pr(Some(DoorKind::TwoWay));
    assert!(
        rt.find("review/plan/2/unclassified").is_some(),
        "the plan row says so"
    );
    assert!(rt.find("review/plan/0/unclassified").is_none());
    assert!(rt.find("review/plan/1/unclassified").is_none());
    rt.update(|s, _| frame::go(s, Stop::Card(2), 0));
    run(&mut rt, 0.2);
    assert!(
        rt.find("review/card/2/unclassified").is_some(),
        "and so does the chapter"
    );
}

#[test]
fn the_demo_keeps_its_unclassified_chapters_as_they_were() {
    let mut rt = app();
    rt.update(|s, _| crate::views::review::frame::scene_briefing(s));
    run(&mut rt, 0.2);
    let n = rt
        .state
        .review
        .as_ref()
        .unwrap()
        .guide
        .as_ref()
        .unwrap()
        .sections
        .len();
    for ci in 0..n {
        assert!(rt.find(&format!("review/plan/{ci}/unclassified")).is_none());
    }
}

// ---------------------------------------------------------------------------
// Everything else: missed by the guide, and skipped

#[test]
fn missed_and_skipped_files_are_listed_apart() {
    let mut rt = pr(None);
    let g = rt.state.review.as_ref().unwrap().guide.as_ref().unwrap();
    assert_eq!(
        g.unplaced,
        vec![sample::ROUTES.to_owned()],
        "skipped files are never missed"
    );
    assert!(shows(&rt, "1 file missed by the guide"));
    assert!(rt.find("review/plan/skipped").is_some());
    assert!(shows(&rt, "Left out of what was sent"));
    assert!(mentions(&rt, "Cargo.lock"));

    let n = g.sections.len();
    rt.update(|s, _| frame::go(s, Stop::Card(n), 0));
    run(&mut rt, 0.2);
    let card = format!("review/chapter/{n}");
    assert!(rt.find(&format!("{card}/missed")).is_some());
    assert!(rt.find(&format!("{card}/skipped")).is_some());
    assert!(shows(&rt, "MISSED BY THE GUIDE"));
    assert!(shows(&rt, "LEFT OUT OF WHAT WAS SENT"));
    assert!(
        rt.find(&format!("{card}/skipped/{}", sample::LOCK))
            .is_some()
    );
    assert!(
        rt.find(&format!("{card}/skipped/{}", sample::BUNDLE))
            .is_some()
    );
    assert!(
        rt.find(&format!("{card}/skipped/{}", sample::ROUTES))
            .is_none()
    );
}

#[test]
fn skipped_files_show_even_when_the_guide_missed_nothing() {
    let mut rt = pr(None);
    rt.update(|s, _| {
        s.review
            .as_mut()
            .unwrap()
            .guide
            .as_mut()
            .unwrap()
            .unplaced
            .clear()
    });
    run(&mut rt, 0.1);
    assert!(rt.find("review/plan/skipped").is_some());
    assert!(!mentions(&rt, "missed by the guide"));
}

#[test]
fn nothing_skipped_shows_no_skipped_row() {
    let mut rt = pr(None);
    rt.update(|s, _| {
        s.review
            .as_mut()
            .unwrap()
            .real
            .as_mut()
            .unwrap()
            .skipped
            .clear()
    });
    run(&mut rt, 0.1);
    assert!(rt.find("review/plan/skipped").is_none());
    assert!(shows(&rt, "1 file missed by the guide"));
}

// ---------------------------------------------------------------------------
// The plan the guide was written against

#[test]
fn the_whiteboard_names_the_plan_session() {
    let mut rt = pr(None);
    rt.update(|s, _| {
        let g = s.review.as_mut().unwrap().guide.as_mut().unwrap();
        g.whiteboard = Some(crate::guide::Whiteboard {
            summary: "Sign out everywhere on a password change.".into(),
            deviations: Vec::new(),
            decisions: Vec::new(),
            weakest_point: String::new(),
            hardest_question: (String::new(), String::new()),
            failures: Vec::new(),
            not_verified: Vec::new(),
            quiz: Vec::new(),
        });
        g.plan = Some(PlanSource {
            source: "Claude Code session, 2 h ago".into(),
            messages: 4,
        });
        frame::show_tab(s, LeftTab::Whiteboard);
    });
    run(&mut rt, 0.2);
    assert!(shows(
        &rt,
        "Against your plan · Claude Code session, 2 h ago"
    ));
}

// ---------------------------------------------------------------------------
// Jev on a one-way chapter's written answer

const KEY: &str = "tsk_FrameTest_1a2b3c";

/// Answers every grade: a high match for code holding `revoke_all`, a low one for anything else.
/// `status` other than 200 is returned as is.
struct Fake {
    base: String,
    bodies: Arc<Mutex<Vec<serde_json::Value>>>,
    stop: Arc<AtomicBool>,
    addr: std::net::SocketAddr,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
    }
}

fn fake(status: u16) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let (bodies2, stop2) = (bodies.clone(), stop.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if stop2.load(Ordering::SeqCst) {
                return;
            }
            let Ok(stream) = stream else { continue };
            let bodies = bodies2.clone();
            std::thread::spawn(move || serve(stream, status, &bodies));
        }
    });
    Fake {
        base: format!("http://{addr}"),
        bodies,
        stop,
        addr,
    }
}

fn serve(mut stream: TcpStream, status: u16, bodies: &Mutex<Vec<serde_json::Value>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let mut len = 0;
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).unwrap();
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((name, value)) = h.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            len = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body).unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let code = body["state"]["code"].as_str().unwrap_or("").to_owned();
    bodies.lock().unwrap().push(body);
    let p = if code.contains("revoke_all") {
        0.95
    } else {
        0.1
    };
    let text =
        serde_json::json!({ "answers": { "q0": { "type": "noul", "noul": p } } }).to_string();
    let _ = write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
}

const ANSWER: &str = "The session is deleted under the request, so its next call is refused and the user signs in again.";

/// The one-way chapter's Explain it, with `answer` typed and saved.
fn answer(rt: &mut Runtime<State>, text: &str) {
    rt.update(|s, _| frame::go(s, Stop::Card(1), frame::EXPLAIN));
    run(rt, 0.2);
    rt.click("review/dr/1/written/0/input");
    type_text(rt, text);
    rt.click("review/dr/1/written/0/save");
    run(rt, 0.1);
}

fn attempts(rt: &Runtime<State>) -> Vec<crate::guide::Attempt> {
    rt.state
        .review
        .as_ref()
        .unwrap()
        .attempts
        .get(&1)
        .and_then(|v| v.first())
        .cloned()
        .unwrap_or_default()
}

/// Runs frames (real time passes too, for the grading thread) until `done` or 10 s.
fn until(rt: &mut Runtime<State>, done: impl Fn(&Runtime<State>) -> bool) {
    let start = Instant::now();
    while !done(rt) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
        run(rt, 0.05);
    }
}

#[test]
fn without_jev_the_answer_locks_and_shows_the_guides_with_a_way_to_connect() {
    let mut rt = pr(None);
    assert!(rt.state.settings.guide.jev_key.is_none());
    answer(&mut rt, ANSWER);
    let a = attempts(&rt);
    assert_eq!(a.len(), 1, "the attempt is kept");
    assert_eq!(a[0].verdict, None);
    assert!(
        rt.find("review/dr/1/written/0/guide").is_some(),
        "the guide's answer shows"
    );
    assert!(mentions(&rt, "It is deleted under the request"));
    assert!(
        rt.find("review/dr/1/written/0/attempt/0/jev").is_none(),
        "nothing is checking"
    );
    assert!(shows(&rt, "Connect Jev to grade answers"));
    rt.click("review/dr/1/written/0/attempt/0/connect-jev");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.route, Route::Settings(SettingsTab::GuidedReview));
}

#[test]
fn the_demo_keeps_its_simulated_jev() {
    let mut rt = app();
    rt.update(|s, _| crate::views::review::frame::scene_oneway_explain(s));
    run(&mut rt, 0.2);
    assert!(!shows(&rt, "Connect Jev to grade answers"));
}

#[test]
fn with_jev_connected_the_answer_is_graded_against_its_code() {
    let server = fake(200);
    let mut rt = pr(None);
    rt.update(|s, _| {
        s.settings.guide.jev_key = Some(crate::jev::KeyStore::Keychain);
        s.review_ui.deep.jev_test = Some((KEY.into(), server.base.clone()));
    });
    answer(&mut rt, ANSWER);
    assert!(
        rt.find("review/dr/1/written/0/attempt/0/jev").is_some(),
        "checking"
    );
    until(&mut rt, |rt| attempts(rt)[0].verdict.is_some());
    assert_eq!(attempts(&rt)[0].verdict, Some(JevVerdict::Matches));
    run(&mut rt, 0.1);
    assert!(shows(&rt, "Matches the code"));
    assert!(!shows(&rt, "Connect Jev to grade answers"));

    let bodies = server.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2, "the code and a control");
    let codes: Vec<String> = bodies
        .iter()
        .map(|b| b["state"]["code"].as_str().unwrap().to_owned())
        .collect();
    let target = codes
        .iter()
        .find(|c| c.contains("revoke_all"))
        .expect("the prompt's code was sent");
    assert!(
        target.contains("session.delete();"),
        "the hunk the ref touches, new side"
    );
    assert!(!target.contains("ttl"), "no other file in the code");
    assert!(
        codes.iter().any(|c| c.contains("config::ttl_secs()")),
        "a hunk from another changed file is the control"
    );
    let question = bodies[0]["questions"]["q0"]["instructions"]
        .as_str()
        .unwrap();
    assert!(
        question.contains("signs in again"),
        "the reviewer's own answer is what is graded"
    );
}

#[test]
fn a_jev_failure_shows_a_short_error_and_keeps_the_attempt() {
    let server = fake(401);
    let mut rt = pr(None);
    rt.update(|s, _| {
        s.settings.guide.jev_key = Some(crate::jev::KeyStore::File);
        s.review_ui.deep.jev_test = Some((KEY.into(), server.base.clone()));
    });
    answer(&mut rt, ANSWER);
    until(&mut rt, |rt| {
        rt.find("review/dr/1/written/0/attempt/0/jev/error")
            .is_some()
    });
    let a = attempts(&rt);
    assert_eq!(a.len(), 1, "the attempt is kept");
    assert_eq!(a[0].verdict, None);
    assert!(mentions(&rt, "Jev refused the key"));
    assert!(
        rt.find("review/dr/1/written/0/guide").is_some(),
        "the guide's answer still shows"
    );
    assert!(
        rt.find("review/dr/1/written/0/retry").is_none(),
        "an error is not a wrong answer"
    );
}

#[test]
fn a_huge_file_sends_at_most_24000_chars_of_code() {
    let server = fake(200);
    let mut rt = pr(None);
    rt.update(|s, _| {
        s.settings.guide.jev_key = Some(crate::jev::KeyStore::Keychain);
        s.review_ui.deep.jev_test = Some((KEY.into(), server.base.clone()));
        let r = s.review.as_mut().unwrap();
        let body: String = (0..4000)
            .map(|i| format!("+    session_{i}.delete(); // revoke_all\n"))
            .collect();
        let f = r
            .files
            .iter_mut()
            .find(|f| f.path == sample::SESSION)
            .unwrap();
        f.unified = format!("@@ -0,0 +1,4000 @@\n{body}");
    });
    answer(&mut rt, ANSWER);
    until(&mut rt, |rt| attempts(rt)[0].verdict.is_some());
    let bodies = server.bodies.lock().unwrap().clone();
    assert!(!bodies.is_empty());
    for b in bodies {
        assert!(b["state"]["code"].as_str().unwrap().chars().count() <= 24_000);
    }
}

#[test]
fn a_blank_answer_is_not_sent() {
    let server = fake(200);
    let mut rt = pr(None);
    rt.update(|s, _| {
        s.settings.guide.jev_key = Some(crate::jev::KeyStore::Keychain);
        s.review_ui.deep.jev_test = Some((KEY.into(), server.base.clone()));
    });
    answer(&mut rt, "   \n  ");
    run(&mut rt, 0.3);
    assert!(attempts(&rt).is_empty());
    assert!(server.bodies.lock().unwrap().is_empty());
}

#[test]
fn an_answer_written_before_connecting_jev_can_be_graded_after() {
    let server = fake(200);
    let mut rt = pr(None);
    answer(&mut rt, ANSWER);
    assert!(shows(&rt, "Connect Jev to grade answers"));

    rt.update(|s, _| {
        s.settings.guide.jev_key = Some(crate::jev::KeyStore::Keychain);
        s.review_ui.deep.jev_test = Some((KEY.into(), server.base.clone()));
    });
    run(&mut rt, 0.1);
    assert!(!shows(&rt, "Connect Jev to grade answers"));
    let grade = "review/dr/1/written/0/attempt/0/jev/grade";
    assert!(rt.find(grade).is_some(), "the answer offers a grade");
    rt.click(grade);
    until(&mut rt, |rt| attempts(rt)[0].verdict.is_some());
    assert_eq!(attempts(&rt)[0].verdict, Some(JevVerdict::Matches));
    run(&mut rt, 0.1);
    assert!(rt.find(grade).is_none(), "graded once");
    assert_eq!(
        server.bodies.lock().unwrap().len(),
        2,
        "the code and a control"
    );
}
