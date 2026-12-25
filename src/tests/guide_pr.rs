//! A real guide on a connected pull request, end to end through the inbox's own shell:
//! Generate guide from the Guided tab → the summary card → the fake `claude`, read-only with
//! the PR tools → the frame → a comment in the PR's pending review → Post review through the
//! fixture `gh` → the done screen opens the real PR → Back to the PR. Mounted under
//! `tests::github_inbox` for its fixture rig.
use super::*;
use crate::guide::{
    DoorKind, GlobalComment, LineComment, ReviewAction, ReviewTarget, Severity, Side, Submitted,
};
use crate::jobs::Store;
use crate::tests::guide_engine::{Fake, alive, guide, phase_is, shows};
use crate::views::review::job::{self, Phase};
use rune::{Key, KeyEvent, Mods};

#[test]
fn a_connected_pr_gets_a_real_guide_and_posts_its_review() {
    variant(
        module_path!(),
        "a_connected_pr_gets_a_real_guide_and_posts_its_review",
        false,
        generate_and_post,
    );
}

const BODY: &str = "Swaps old for new.\n\n## Merge Danger\n**Door:** two-way\n";

/// Frames until `done`, with the inbox's settle between them.
fn wait(rt: &mut Runtime<State>, what: &str, done: impl Fn(&State) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !done(&rt.state) {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
        rt.frame(0.05);
    }
    settle(rt);
}

fn click(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "missing {key}");
    rt.click(key);
    settle(rt);
}

fn key(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    settle(rt);
}

fn generate_and_post(opened: Opened) {
    let mut rt = opened.rt;
    let mut detail = detail_reply();
    detail["data"]["repository"]["pullRequest"]["body"] = json!(BODY);
    gql("PullRequest", detail);
    connect(&mut rt);
    let fake = Fake::new(&guide(&["test.rs"]));
    rt.state.review_ui.engine = Some(fake.engine());

    // The Guided tab offers a guide; it opens in the connected inbox's shell.
    click(&mut rt, "prs/guided-review");
    click(&mut rt, "prs/generate-guide");
    wait(&mut rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    assert!(
        rt.find("review/guide/summary").is_some(),
        "the card is drawn"
    );
    assert!(shows(&rt, "What will be sent"));
    assert!(
        shows(&rt, "Pull request title and description"),
        "the PR text is sent"
    );
    assert!(shows(&rt, "Example"), "the PR's title heads the page");
    assert!(
        rt.elements().iter().any(|e| e
            .text
            .as_deref()
            .is_some_and(|t| t.starts_with("test/project#42 · feature → main"))),
        "the source line names the repository once"
    );
    let Phase::Idle(g) = &rt.state.review_ui.real.as_ref().unwrap().phase else {
        unreachable!()
    };
    assert!(
        g.outgoing.prompt.contains("Swaps old for new."),
        "the PR body is in the prompt"
    );
    assert_eq!(g.outgoing.files.len(), 1);
    assert_eq!(fake.runs(), 0, "nothing runs before Generate guide");

    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);
    // In Paired, a real guide opens on the full diff like the demo; its chapter steps are a
    // toggle away.
    assert!(rt.find("review/full-diff").is_some(), "the full diff first");
    click(&mut rt, "review/work-mode/segment1");
    assert!(rt.find("review/full-diff").is_none());
    assert!(
        shows(&rt, "The retry itself"),
        "the frame shows the real chapter"
    );
    let argv = fake.read("argv");
    assert!(
        argv.contains("Bash(gh pr view:*)") && argv.contains("Bash(gh pr diff:*)"),
        "ReadOnlyPr: {argv}"
    );
    assert_eq!(
        Path::new(fake.read("cwd").trim()).canonicalize().unwrap(),
        env::current_dir().unwrap().canonicalize().unwrap(),
        "the job runs in the inbox's checkout"
    );
    let store = Store::at(fake.engine().store);
    assert_eq!(store.declared_door(42, "abc"), Some(Some(DoorKind::TwoWay)));
    assert_eq!(
        store.assessed_doors(42, "abc"),
        Some(vec![Some(DoorKind::OneWay)])
    );

    // Review keys work in the inbox's shell: `]` steps to the chapter.
    let before = crate::views::review::frame::current(&rt.state);
    key(&mut rt, Key::Text("]".into()));
    assert_ne!(
        crate::views::review::frame::current(&rt.state),
        before,
        "] moved on"
    );

    // A guide line comment joins the PR's pending review.
    rt.update(|s, _| {
        let r = s.review.as_mut().unwrap();
        r.line_comments.push(LineComment {
            id: 1,
            file: "test.rs".into(),
            side: Side::Additions,
            start: 1,
            end: 1,
            text: "Name it fresh".into(),
            severity: Severity::Blocking,
            from_last_round: false,
        });
        r.global_comments.push(GlobalComment {
            id: 2,
            text: "Looks right overall.".into(),
            severity: Severity::ShouldFix,
        });
    });
    settle(&mut rt);
    let queued: Vec<String> = rt
        .state
        .prs_ui
        .queued(42)
        .into_iter()
        .map(|(body, _)| body)
        .collect();
    assert_eq!(queued, ["**Blocking:** Name it fresh"]);

    // Post review, clicked: one review through GitHub.
    click(&mut rt, "review/post");
    assert!(
        rt.find("review/submit/post").is_some(),
        "the submit dialog is drawn"
    );
    click(&mut rt, "review/submit/post");
    super::guide_post::posted(&mut rt);
    assert_eq!(rt.state.github.error, None);
    assert_eq!(
        fs::read_to_string("last-request").unwrap().trim(),
        "POST repos/test/project/pulls/42/reviews"
    );
    let sent: Value = serde_json::from_str(&fs::read_to_string("last-body").unwrap()).unwrap();
    assert_eq!(sent["event"], "COMMENT");
    assert_eq!(sent["comments"][0]["body"], "**Blocking:** Name it fresh");
    assert_eq!(
        rt.state.review.as_ref().unwrap().submitted,
        Some(Submitted::Posted {
            action: ReviewAction::Comment,
            inline: 1
        })
    );

    // The done screen opens the real PR, not a demo toast.
    let _ = rt.take_url_requests();
    click(&mut rt, "review/done/open");
    assert_eq!(
        rt.take_url_requests(),
        ["https://github.com/test/project/pull/42"]
    );
    assert!(
        !rt.state
            .toasts
            .iter()
            .any(|t| t.message.starts_with("Would open"))
    );

    // Back returns to the PR in the inbox, and Resume review reopens the guide.
    click(&mut rt, "prs/back");
    // (Posting a review shows the PR's conversation, as the inbox's own Post does.)
    assert!(
        rt.find("review/done").is_none() && rt.find("prs/detail").is_some(),
        "the PR in the inbox"
    );
    assert_eq!(rt.state.github.live.as_ref().unwrap().selected, Some(42));
    click(&mut rt, "prs/guided-review");
    assert!(
        job::ready_shown(&rt.state) && rt.find("prs/steps").is_none(),
        "the guide, not the file-by-file stepper"
    );
    assert!(job::session_for(&rt.state, &ReviewTarget::PullRequest(42)).is_some());
    assert_eq!(fake.runs(), 1, "the same session, no new run");
}

#[test]
fn a_connected_pr_whose_head_moves_is_read_again() {
    variant(
        module_path!(),
        "a_connected_pr_whose_head_moves_is_read_again",
        false,
        head_moves,
    );
}

fn head(s: &State) -> Option<String> {
    let x = s.review_ui.real.as_ref()?;
    let g = match &x.phase {
        Phase::Idle(g) | Phase::Ready(g) => g,
        _ => return None,
    };
    match &g.revision {
        crate::jobs::Revision::PullRequest { head, .. } => Some(head.clone()),
        _ => None,
    }
}

fn head_moves(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    let fake = Fake::new(&guide(&["test.rs"]));
    rt.state.review_ui.engine = Some(fake.engine());
    click(&mut rt, "prs/guided-review");
    click(&mut rt, "prs/generate-guide");
    wait(&mut rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);
    assert_eq!(head(&rt.state).as_deref(), Some("abc"));
    assert!(rt.find("review/out-of-date").is_none());

    // The inbox sees a new head: the guide stays, and says it is out of date.
    rt.update(|s, _| s.github.live.as_mut().unwrap().sha = Some("def".into()));
    settle(&mut rt);
    assert!(job::ready_shown(&rt.state));
    assert!(rt.find("review/out-of-date").is_some());
    assert!(shows(&rt, "The pull request has new commits"));

    // Regenerate writes it for the new head; a head that moves mid-run cancels that run.
    fake.touch("slow");
    rt.update(job::regenerate);
    wait(&mut rt, "the second run", |s| {
        fake.runs() == 2 && phase_is(s, |p| matches!(p, Phase::Running(_)))
    });
    let pid = fake.read("pid").trim().to_owned();
    rt.update(|s, _| s.github.live.as_mut().unwrap().sha = Some("0123".into()));
    wait(&mut rt, "the card for the newest head", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    assert_eq!(head(&rt.state).as_deref(), Some("0123"));
    let until = Instant::now() + Duration::from_secs(5);
    while alive(&pid) {
        assert!(
            Instant::now() < until,
            "the run for the old head still runs"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_diff_layout_shortcut_works_on_a_connected_prs_guide() {
    variant(
        module_path!(),
        "the_diff_layout_shortcut_works_on_a_connected_prs_guide",
        false,
        layout_shortcut,
    );
}

fn layout_shortcut(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    let fake = Fake::new(&guide(&["test.rs"]));
    rt.state.review_ui.engine = Some(fake.engine());
    click(&mut rt, "prs/guided-review");
    click(&mut rt, "prs/generate-guide");
    wait(&mut rt, "the summary card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_)))
    });
    click(&mut rt, "review/guide/generate");
    wait(&mut rt, "the guide", job::ready_shown);
    let before = rt.state.diff_mode;
    rt.key(KeyEvent {
        key: Key::Command('d'),
        mods: Mods {
            cmd: true,
            ctrl: true,
            shift: true,
            ..Mods::default()
        },
    });
    settle(&mut rt);
    assert_ne!(rt.state.diff_mode, before, "⌘⇧D switches the diff layout");
    assert!(job::ready_shown(&rt.state), "still on the guide");

    // A key the guide page leaves alone still reaches the inbox: ⌘3 shows Waiting on you.
    rt.key(KeyEvent {
        key: Key::Command('3'),
        mods: Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.github.live.as_ref().unwrap().filter,
        crate::state::PrFilter::WaitingOnYou,
        "⌘3 filters the inbox"
    );
}

#[test]
fn push_shortcut_never_opens_an_undrawn_dialog() {
    variant(
        module_path!(),
        "push_shortcut_never_opens_an_undrawn_dialog",
        false,
        push_shortcut_everywhere,
    );
}

fn push_shortcut_everywhere(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    let fake = Fake::new(&guide(&["test.rs"]));
    rt.state.review_ui.engine = Some(fake.engine());
    let check_push = |rt: &mut Runtime<State>, page: &str| {
        assert!(rt.state.github.dialog.is_none(), "{page}: starts clear");
        ctrl(rt, 'p', false);
        settle(rt);
        assert!(
            rt.state.github.dialog.is_some() && rt.find("prs/confirm/confirm").is_some(),
            "{page}: Ctrl+P opens a visible Push dialog"
        );
        click(rt, "prs/confirm/cancel");
        assert!(rt.state.github.dialog.is_none(), "{page}: Cancel closes it");
    };
    check_push(&mut rt, "Pull requests");
    let home = rt.state.route.clone();
    rt.update(|s, _| s.navigate(crate::state::Route::Automations));
    settle(&mut rt);
    check_push(&mut rt, "Automations");
    rt.update(|s, _| s.navigate(crate::state::Route::Settings(crate::state::SettingsTab::Account)));
    settle(&mut rt);
    check_push(&mut rt, "Settings");
    rt.update(|s, _| s.navigate(home));
    settle(&mut rt);
    click(&mut rt, "prs/guided-review");
    click(&mut rt, "prs/generate-guide");
    wait(&mut rt, "the summary card", |s| phase_is(s, |p| matches!(p, Phase::Idle(_))));
    check_push(&mut rt, "PR guide");
}
