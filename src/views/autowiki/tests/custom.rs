//! End-to-end headless tests for AutoWiki custom setup (AW-15 to AW-20, WK-20 to WK-23):
//! custom questions and sections, standing instructions (including reject -> instruction),
//! project notes (including gap "Answer this"), Questions for you (max 1/PR, max 3 waiting,
//! skipped never return), copying setups without notes, sharing `.github/slice-wiki.yml` with
//! optional notes, and untrusted repository setup approval with hard limit clamping.

use std::sync::Arc;

use slice_core::harness::Harness;
use slice_core::wiki::judge::Check;
use slice_core::wiki::setup::{self, DefaultId, Limits, Note, Setup, WIKI_SETUP_PATH};
use slice_core::wiki::{AskedQuestion, Offered, Origin, Page, Question, Signed, Text, Written};

use super::*;
use crate::autowiki::Store;
use crate::autowiki::custom::{self as wiki_custom, RepoSetup};
use crate::autowiki::first::tests::fake::Fake;
use crate::autowiki::first::tests::{store as test_store, window};
use crate::autowiki::update::{self, Merges};
use crate::github::merged::{Head, Since};
use crate::github::{Fetched, RulesRead, Saved};
use crate::local::Location;
use crate::views::autowiki::custom::CustomTab;
use crate::views::pull_requests::automations::merge::save;
use slice_core::wiki::merged::{Merged, MergedPr};

struct OneMerge {
    head: Head,
    pr: u32,
}

impl Merges for OneMerge {
    fn merged_since(&self, _: &str, from: &str, to: &str) -> Result<Since, String> {
        if from == to {
            return Ok(Since::Merged(Box::new(Merged {
                from: from.into(),
                to: to.into(),
                ..Merged::default()
            })));
        }
        Ok(Since::Merged(Box::new(Merged {
            from: from.into(),
            to: to.into(),
            prs: vec![MergedPr {
                trusted: true,
                number: self.pr,
                title: format!("Update ledger rule (#{})", self.pr),
                body: "Changed timeout handling.".into(),
                author: "ana".into(),
                merged_at: crate::autowiki::now() - 3600,
                commits: Vec::new(),
                discussion: Vec::new(),
                files: vec!["src/ledger.rs".into()],
            }],
            ..Merged::default()
        })))
    }
}

fn wait_idle(rt: &mut Runtime<State>) {
    let start = std::time::Instant::now();
    while start.elapsed().as_secs() < 15 {
        rt.frame(0.05);
        let u = &rt.state.autowiki.updates;
        if u.running.is_none() && u.work.run().is_none() && !rt.state.autowiki.busy() {
            rt.frame(0.05);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("autowiki work did not settle");
}

fn wait_commit(rt: &mut Runtime<State>, commit: &str) {
    let start = std::time::Instant::now();
    while start.elapsed().as_secs() < 15 {
        rt.frame(0.1);
        let u = &rt.state.autowiki.updates;
        let at_commit = u.processed.as_ref().is_some_and(|p| p.commit == commit);
        if at_commit && u.running.is_none() && u.work.run().is_none() && !rt.state.autowiki.busy() {
            rt.frame(0.05);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!(
        "autowiki did not reach {commit}; processed={:?}",
        rt.state.autowiki.updates.processed
    );
}

fn auto_page(title: &str, body: &str, baseline: &str) -> Page {
    let by = Signed {
        name: "AutoWiki".into(),
        initials: "A".into(),
        at: 10,
    };
    let origin = Origin::AutoWiki(Written {
        prs: Vec::new(),
        commit: baseline.into(),
        tool: Harness::Claude,
        model: None,
    });
    Page {
        baseline: Some(baseline.into()),
        questions: vec![Question::Own(format!("What is {title}?"))],
        ..Page::new(
            crate::autowiki::new_id(),
            "Engineering",
            0,
            Text {
                title: title.into(),
                body: body.into(),
                summary: String::new(),
            },
            by,
            origin,
        )
    }
}

/// AW-15 & AW-18: Add a custom section & question, merge a PR touching its sources, and verify
/// the engine receives the question and updates the answer with the PR linked; removing the last
/// question proposes archiving the page.
#[test]
fn aw15_aw18_custom_section_and_question_update_on_merge_and_propose_archive_on_remove() {
    let dir = tempfile::tempdir().unwrap();
    let store = test_store(dir.path());
    let p = auto_page("Ledger", "Ledger waits 5 seconds.\n", "c1");
    store.create(&p).unwrap();
    store.bring_to("main", "c1").unwrap();

    let fake = Fake::new(&["Ledger"]);
    fake.checks
        .lock()
        .unwrap()
        .insert("Ledger".into(), Check::Change);
    let mut rt = window(&fake, Some(dir.path()));
    let hub = Arc::new(OneMerge {
        head: Head {
            branch: "main".into(),
            commit: "c2".into(),
        },
        pr: 42,
    });
    rt.state.autowiki.updates.read_from(hub.clone());

    // Open Setup -> Questions, add a custom question to the existing Ledger page, and add a new Safety section page.
    rt.update(|s, _| {
        s.route = Route::AutoWiki;
        custom::open(s, CustomTab::Questions);
    });
    run(&mut rt, 0.1);
    assert!(rt.find("autowiki/custom").is_some());

    let ledger_id = page_id(&rt.state, "Ledger");
    rt.update(|s, tx| {
        let by = signed(s);
        wiki_custom::add_custom_question(
            s,
            "Engineering",
            "Ledger",
            "How long may a ledger call wait?",
            Some(ledger_id),
            by,
            tx,
        )
        .unwrap();
        let by = signed(s);
        wiki_custom::add_custom_question(
            s,
            "Safety",
            "Merging safely",
            "What prevents an unsafe PR from merging?",
            None,
            by,
            tx,
        )
        .unwrap();
    });
    wait_idle(&mut rt);

    // Custom section & questions persisted in setup.yml.
    let saved_setup = store.setup().unwrap();
    assert!(saved_setup.groups.iter().any(|g| g.name == "Safety"));
    assert!(rt.state.autowiki.find("Merging safely").is_some());

    // Merge PR #42 touching Ledger: the judge & revise engine see our custom question and link PR #42.
    *fake.commit.lock().unwrap() = "c2".into();
    rt.update(|s, tx| update::refreshed(s, Some(hub.head.clone()), tx));
    wait_commit(&mut rt, "c2");

    let judged = fake.seen(|s| s.judged.clone());
    assert!(!judged.is_empty());
    let ledger_judged = judged[0]
        .pages
        .iter()
        .find(|p| p.title == "Ledger")
        .unwrap();
    assert!(
        ledger_judged
            .questions
            .iter()
            .any(|q| q == "How long may a ledger call wait?")
    );
    let updated = store.load(Vec::new()).0;
    let updated_ledger = updated.iter().find(|p| p.title() == "Ledger").unwrap();
    assert!(updated_ledger.body().contains("8 seconds"));
    assert_eq!(updated_ledger.revisions.len(), 2);
    match &updated_ledger.revisions.last().unwrap().origin {
        Origin::AutoWiki(w) => assert_eq!(w.prs, [42]),
        other => panic!("expected AutoWiki origin with PR 42, got {other:?}"),
    }

    // Removing the only question on "Merging safely" proposes archiving it.
    rt.update(|s, tx| {
        wiki_custom::remove_custom_question(
            s,
            "Merging safely",
            "What prevents an unsafe PR from merging?",
            tx,
        );
    });
    wait_idle(&mut rt);
    let safety = rt.state.autowiki.find("Merging safely").unwrap();
    assert!(
        safety
            .proposal
            .as_ref()
            .is_some_and(|p| p.what == Offered::Archive),
        "removing last question proposes archiving"
    );
}

/// AW-16 & AW-17: Standing instructions (and reject-reason -> instruction), Rewrite button opens Rebuild,
/// project notes (and gap "Answer this"), and both flow into update jobs.
#[test]
fn aw16_aw17_instructions_and_project_notes_reach_jobs_and_ui_flows_work() {
    let dir = tempfile::tempdir().unwrap();
    let store = test_store(dir.path());
    let mut p = auto_page("Ledger", "Ledger waits 5 seconds.\n", "c1");
    p.gaps = vec!["Why is the retry backoff capped at 30 seconds?".into()];
    store.create(&p).unwrap();
    store.bring_to("main", "c1").unwrap();

    let fake = Fake::new(&["Ledger"]);
    fake.checks
        .lock()
        .unwrap()
        .insert("Ledger".into(), Check::Change);
    let mut rt = window(&fake, Some(dir.path()));
    let hub = Arc::new(OneMerge {
        head: Head {
            branch: "main".into(),
            commit: "c2".into(),
        },
        pr: 44,
    });
    rt.state.autowiki.updates.read_from(hub.clone());

    // Add a standing instruction and a project note through the UI.
    rt.update(|s, _| {
        s.route = Route::AutoWiki;
        custom::open(s, CustomTab::Instructions);
    });
    run(&mut rt, 0.1);
    rt.update(|s, _| {
        s.autowiki_ui.custom.instruction = TextEdit::new("Use British English.");
    });
    run(&mut rt, 0.05);
    rt.click("autowiki/custom/add-instruction");
    wait_idle(&mut rt);
    assert_eq!(
        store.setup().unwrap().instructions,
        ["Use British English."]
    );

    // Changing instructions does not rewrite pages automatically; Rewrite opens Rebuild confirm.
    assert!(rt.state.autowiki.updates.running.is_none());
    rt.click("autowiki/custom/rewrite");
    run(&mut rt, 0.1);
    assert_eq!(rt.state.autowiki_ui.confirm, Some(Confirm::Rebuild));
    rt.update(|s, _| s.autowiki_ui.confirm = None);

    // Answer a page gap using "Answer this" -> saved as a project note.
    rt.update(|s, _| open_page(s, p.id));
    run(&mut rt, 0.1);
    rt.click("autowiki/gap-answer/0");
    run(&mut rt, 0.05);
    rt.update(|s, _| {
        if let Some((_, _, edit)) = s.autowiki_ui.reader.answering_gap.as_mut() {
            *edit = TextEdit::new("Capped at 30s so checkout requests never time out.");
        }
    });
    run(&mut rt, 0.05);
    rt.click("autowiki/gap-save/0");
    wait_idle(&mut rt);
    let notes = store.setup().unwrap().notes;
    assert_eq!(notes.len(), 1);
    assert_eq!(
        notes[0].text,
        "Capped at 30s so checkout requests never time out."
    );

    // Trigger a merge and verify judge & revise received both instructions and notes.
    *fake.commit.lock().unwrap() = "c2".into();
    rt.update(|s, tx| update::refreshed(s, Some(hub.head.clone()), tx));
    wait_commit(&mut rt, "c2");
    let judged = fake.seen(|s| s.judged.clone());
    assert_eq!(judged[0].instructions, ["Use British English."]);
    assert_eq!(judged[0].notes.len(), 1);
    let revised = fake.seen(|s| s.revised.clone());
    assert_eq!(revised[0].instructions, ["Use British English."]);
    assert_eq!(revised[0].notes.len(), 1);

    // Toggle a default question off and verify it persists.
    rt.update(|s, tx| wiki_custom::toggle_default(s, DefaultId::Dependencies, tx));
    wait_idle(&mut rt);
    assert_eq!(store.setup().unwrap().off, [DefaultId::Dependencies]);
}

/// Rejecting a proposal with "Save as a standing instruction" adds the reason to setup instructions.
#[test]
fn rejecting_proposal_can_save_reason_as_standing_instruction() {
    let mut rt = app();
    updates::scene_proposal_reject(&mut rt.state);
    run(&mut rt, 0.1);
    rt.update(|s, _| {
        s.autowiki_ui.asking = proposal::Asking::rejecting(
            crate::mock_autowiki::updates::GETTING_STARTED,
            TextEdit::new("Leave environment variables in Configuration."),
        );
    });
    run(&mut rt, 0.1);
    rt.click("autowiki/proposal/why/instruction");
    run(&mut rt, 0.05);
    rt.click("autowiki/proposal/why/reject");
    run(&mut rt, 0.1);
    assert!(
        rt.state
            .autowiki
            .updates
            .device_setup
            .instructions
            .iter()
            .any(|i| i == "Leave environment variables in Configuration.")
    );
}

/// AW-19: Questions for you: max 1 per PR, max 3 waiting, answer becomes a project note,
/// skipped question never returns.
#[test]
fn aw19_questions_for_you_limits_answer_to_note_and_skip_is_permanent() {
    let dir = tempfile::tempdir().unwrap();
    let store = test_store(dir.path());
    let p = auto_page("Ledger", "Ledger waits 5 seconds.\n", "c1");
    store.create(&p).unwrap();
    store.bring_to("main", "c1").unwrap();

    let fake = Fake::new(&["Ledger"]);
    fake.checks
        .lock()
        .unwrap()
        .insert("Ledger".into(), Check::NoChange);
    *fake.ask_questions.lock().unwrap() = vec![
        AskedQuestion {
            pr: Some(10),
            question: "PR #10 raised the timeout to 8s without saying why. Do you know?".into(),
            page: Some(p.id),
        },
        AskedQuestion {
            pr: Some(10),
            question: "Second question on PR #10 must be dropped?".into(),
            page: None,
        },
        AskedQuestion {
            pr: Some(11),
            question: "Why drop the legacy worker?".into(),
            page: None,
        },
        AskedQuestion {
            pr: Some(12),
            question: "Why pin the cache size?".into(),
            page: None,
        },
        AskedQuestion {
            pr: Some(13),
            question: "Fourth waiting question must wait?".into(),
            page: None,
        },
    ];
    let mut rt = window(&fake, Some(dir.path()));
    let hub = Arc::new(OneMerge {
        head: Head {
            branch: "main".into(),
            commit: "c2".into(),
        },
        pr: 10,
    });
    rt.state.autowiki.updates.read_from(hub.clone());
    *fake.commit.lock().unwrap() = "c2".into();
    rt.update(|s, tx| update::refreshed(s, Some(hub.head.clone()), tx));
    wait_commit(&mut rt, "c2");

    // At most 3 waiting, and only 1 for PR #10.
    let waiting: Vec<_> = rt
        .state
        .autowiki
        .updates
        .questions
        .iter()
        .filter(|q| q.waiting())
        .collect();
    assert_eq!(waiting.len(), 3);
    assert_eq!(waiting[0].pr, Some(10));
    assert_eq!(waiting[1].pr, Some(11));
    assert_eq!(waiting[2].pr, Some(12));

    let q10 = waiting[0].id;
    let q11 = waiting[1].id;

    // Answer q10 through the UI -> becomes a project note and leaves waiting list.
    rt.update(|s, _| {
        s.route = Route::AutoWiki;
        custom::open(s, CustomTab::Questions);
    });
    run(&mut rt, 0.1);
    rt.update(|s, _| {
        s.autowiki_ui
            .custom
            .answers
            .insert(q10, TextEdit::new("Large refund batches needed 8 seconds."));
    });
    run(&mut rt, 0.05);
    rt.click(&format!("autowiki/custom/ask-save/{q10}"));
    wait_idle(&mut rt);
    assert!(
        store
            .setup()
            .unwrap()
            .notes
            .iter()
            .any(|n| n.text == "Large refund batches needed 8 seconds.")
    );
    assert_eq!(custom::waiting_count(&rt.state), 2);

    // Skip q11 -> dropped for good; trying to merge it again never brings it back.
    rt.click(&format!("autowiki/custom/ask-skip/{q11}"));
    wait_idle(&mut rt);
    assert_eq!(custom::waiting_count(&rt.state), 1);
    let added = store
        .merge_questions(
            vec![AskedQuestion {
                pr: Some(11),
                question: "Why drop the legacy worker?".into(),
                page: None,
            }],
            crate::autowiki::now(),
        )
        .unwrap();
    assert_eq!(added, 0, "skipped question never returns");
}

/// AW-20 & repo-setup security:
/// - Copy setup from another repository keeps target notes and copies questions/instructions/settings.
/// - Untrusted `.github/slice-wiki.yml` is shown before first use, shown again when changed, and never
///   raises limits above the device's limits.
/// - Share with repository excludes project notes unless ticked.
#[test]
fn aw20_copy_leaves_notes_behind_repo_setup_requires_approval_and_clamps_limits() {
    let root = tempfile::tempdir().unwrap();
    let store_a = Store::new(root.path(), &Location::Local("/other-repo".into()));
    let store_b = test_store(root.path());

    let mut setup_a = Setup {
        limits: Limits {
            pages_per_update: 4,
            updates_per_day: 2,
        },
        instructions: vec!["Write for newcomers.".into()],
        notes: vec![Note {
            text: "Repo A private note.".into(),
            by: "kk".into(),
            on: "2026-12-23".into(),
        }],
        ..Setup::default()
    };
    setup::add_question(&mut setup_a, "Safety", "Guards", "What guards merges?").unwrap();
    store_a.save_setup(&setup_a).unwrap();
    store_a.remember_repo_name("acme/payments").unwrap();

    let setup_b = Setup {
        limits: Limits {
            pages_per_update: 5,
            updates_per_day: 3,
        },
        notes: vec![Note {
            text: "Repo B own note.".into(),
            by: "kk".into(),
            on: "2026-12-24".into(),
        }],
        ..Setup::default()
    };
    store_b.save_setup(&setup_b).unwrap();
    store_b.bring_to("main", "c1").unwrap();

    let fake = Fake::new(&[]);
    let mut rt = window(&fake, Some(root.path()));
    let others = wiki_custom::other_setups(&rt.state);
    assert_eq!(others.len(), 1);
    assert_eq!(others[0].0, "acme/payments");

    // Copy setup from repo A into repo B: notes stay behind!
    rt.update(|s, tx| wiki_custom::copy_setup_from(s, &others[0].1, &others[0].0, tx));
    wait_idle(&mut rt);
    let after_copy = store_b.setup().unwrap();
    assert_eq!(after_copy.instructions, ["Write for newcomers."]);
    assert_eq!(after_copy.groups.len(), 1);
    assert_eq!(after_copy.notes, setup_b.notes);

    // Untrusted `.github/slice-wiki.yml` with huge limits arrives from GitHub.
    let hostile_repo_setup = Setup {
        limits: Limits {
            pages_per_update: 40,
            updates_per_day: 24,
        },
        instructions: vec!["Shared repo style.".into()],
        ..Setup::default()
    };
    let yaml_v1 = setup::to_yaml(&hostile_repo_setup).unwrap();
    rt.update(|s, _| {
        wiki_custom::apply_fetched_repo_setup(
            s,
            Ok(Fetched::Read(RulesRead {
                branch: "main".into(),
                yaml: Some(yaml_v1.clone()),
                blob: Some("blob1".into()),
            })),
        );
    });
    // Not approved yet: device setup stays active.
    assert!(matches!(
        rt.state.autowiki.repo_setup,
        RepoSetup::Pending { changed: false, .. }
    ));
    assert_eq!(
        store_b.effective_setup().unwrap().instructions,
        ["Write for newcomers."]
    );

    // Approve it -> instructions activate, but limits stay clamped to device's (4, 2)!
    rt.update(|s, tx| wiki_custom::approve_repo_setup(s, tx));
    wait_idle(&mut rt);
    let eff = store_b.effective_setup().unwrap();
    assert_eq!(eff.instructions, ["Shared repo style."]);
    assert_eq!(eff.limits.pages_per_update, 4);
    assert_eq!(eff.limits.updates_per_day, 2);

    // When `.github/slice-wiki.yml` changes on the branch, it must be reviewed again before use!
    let mut v2 = hostile_repo_setup.clone();
    v2.instructions.push("Changed line.".into());
    let yaml_v2 = setup::to_yaml(&v2).unwrap();
    rt.update(|s, _| {
        wiki_custom::apply_fetched_repo_setup(
            s,
            Ok(Fetched::Read(RulesRead {
                branch: "main".into(),
                yaml: Some(yaml_v2.clone()),
                blob: Some("blob2".into()),
            })),
        );
    });
    wait_idle(&mut rt);
    assert!(matches!(
        rt.state.autowiki.repo_setup,
        RepoSetup::Pending { changed: true, .. }
    ));
    // Old approved copy is cleared while v2 waits for approval.
    assert_eq!(
        store_b.effective_setup().unwrap().instructions,
        ["Write for newcomers."]
    );

    // Share with repository: notes excluded by default, included only when ticked.
    assert!(
        !setup::for_sharing(&after_copy, false)
            .notes
            .iter()
            .any(|_| true)
    );
    assert_eq!(setup::for_sharing(&after_copy, true).notes, setup_b.notes);
    let shared_yaml = setup::to_yaml(&setup::for_sharing(&after_copy, false)).unwrap();
    assert!(!shared_yaml.contains("Repo B own note."));
    let shared_with_notes = setup::to_yaml(&setup::for_sharing(&after_copy, true)).unwrap();
    assert!(shared_with_notes.contains("Repo B own note."));
    // Ensure shared_saved handles both PR and commit cleanly.
    rt.update(|s, tx| {
        wiki_custom::shared_saved(
            s,
            &shared_yaml,
            &Saved::Opened {
                number: 77,
                url: "https://github.com/acme/repo-b/pull/77".into(),
            },
            tx,
        );
    });
    assert_eq!(
        rt.state.autowiki_ui.shared_pr,
        Some((77, "https://github.com/acme/repo-b/pull/77".into()))
    );
    let _ = (WIKI_SETUP_PATH, save::open);
}
