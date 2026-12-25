//! The rule editor's merge conditions headless (AM-17): each can be added from the menu, edited and removed; the menu
//! offers only what the draft's kind of rule can hold, and Save refuses the rest; the bot score row tries its template
//! on recent bot posts; a bare folder name in a glob list gets a hint with a fix. Runs on the scenes' connected inbox.
use super::*;
use crate::automations::{Authors, Condition};
use crate::views::pull_requests::automations::condition_scenes::{
    self as scenes, Draft, bot_error, bot_posts, conditions, sample_posts,
};
use slice_core::rules::{BotScore, Bound, JevStatement, Mode, Score};

/// A kind's menu key part, what is typed into which field, the condition it makes, and its summary.
type Case<'a> = (&'a str, Vec<(&'a str, &'a str)>, Condition, &'a str);

const ADD: &str = "automations/editor/add-condition";
const ROW: &str = "automations/editor/condition/0";

fn editor(draft: Draft, conditions: Vec<Condition>) -> Runtime<State> {
    let mut rt = app();
    rt.update(move |s, _| scenes::open(s, draft, conditions));
    run(&mut rt, 0.3);
    assert!(
        rt.find("automations/editor/name").is_some(),
        "the editor is open"
    );
    rt
}

fn click(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "{key} is on screen");
    rt.click(key);
    run(rt, 0.15);
}

/// Replaces the text of the field `key` with `text`.
fn retype(rt: &mut Runtime<State>, key: &str, text: &str) {
    click(rt, key);
    ctrl(rt, 'a', false);
    type_text(rt, text);
}

fn text_of(rt: &Runtime<State>, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .and_then(|e| e.text)
        .unwrap_or_default()
}

fn shows(rt: &Runtime<State>, label: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(label)))
}

const GROUPS: [&str; 4] = ["who", "changes", "doors", "review"];

fn escape(rt: &mut Runtime<State>) {
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    run(rt, 0.2);
}

/// The kinds the add menu offers, by key part, across its groups.
fn offered(rt: &mut Runtime<State>) -> Vec<String> {
    click(rt, &format!("{ADD}-trigger"));
    let prefix = format!("{ADD}/");
    let listed = |rt: &Runtime<State>| -> Vec<String> {
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting)
            .filter_map(|e| e.key?.strip_prefix(&prefix).map(str::to_owned))
            .filter(|slug| !slug.starts_with("group/"))
            .collect()
    };
    let mut slugs = listed(rt);
    for group in GROUPS {
        let key = format!("{ADD}/group/{group}");
        if rt.find(&key).is_none() {
            continue;
        }
        click(rt, &key);
        slugs.extend(listed(rt));
    }
    escape(rt);
    escape(rt);
    slugs.sort();
    slugs.dedup();
    slugs
}

/// Adds `slug` from whichever group of the add menu holds it.
fn add(rt: &mut Runtime<State>, slug: &str) {
    click(rt, &format!("{ADD}-trigger"));
    let item = format!("{ADD}/{slug}");
    if rt.find(&item).is_some() {
        click(rt, &item);
        return;
    }
    for group in GROUPS {
        let key = format!("{ADD}/group/{group}");
        if rt.find(&key).is_none() {
            continue;
        }
        click(rt, &key);
        if rt.find(&item).is_some() {
            click(rt, &item);
            return;
        }
    }
    panic!("{slug} isn't in the menu");
}

fn draft(rt: &Runtime<State>) -> Vec<Condition> {
    conditions(&rt.state)
}

fn save_error(rt: &mut Runtime<State>) -> String {
    click(rt, "automations/editor/confirm");
    text_of(rt, "automations/editor/error")
}

const MERGE_ONLY: [&str; 13] = [
    "label-absent",
    "only-touches",
    "never-touches",
    "files",
    "approved-by",
    "threads",
    "checks",
    "two-way",
    "door-matches",
    "bot-score",
    "jev",
    "reviewed",
    "unpublished",
];

#[test]
fn each_text_condition_is_added_edited_and_removed() {
    let bot = |from: &str, at_least| {
        Condition::BotScore(BotScore {
            from: from.into(),
            at_least: Score(at_least),
        })
    };
    let cases: Vec<Case> = vec![
        (
            "label-absent",
            vec![("input", "  wip ")],
            Condition::LabelAbsent("wip".into()),
            "no label wip",
        ),
        (
            "only-touches",
            vec![("input", "docs/**, *.md,,")],
            Condition::OnlyTouches(vec!["docs/**".into(), "*.md".into()]),
            "only changes docs/** or *.md",
        ),
        (
            "never-touches",
            vec![("input", "src/payments/**")],
            Condition::NeverTouches(vec!["src/payments/**".into()]),
            "never changes src/payments/**",
        ),
        (
            "files",
            vec![("input", "3")],
            Condition::FilesAtMost(3),
            "at most 3 files",
        ),
        (
            "approved-by",
            vec![("input", "  sam ,  kim ")],
            Condition::ApprovedBy(vec!["sam".into(), "kim".into()]),
            "approved by sam or kim",
        ),
        (
            "checks",
            vec![("input", "test, lint")],
            Condition::ChecksPassed(vec!["test".into(), "lint".into()]),
            "test and lint passed",
        ),
        (
            "bot-score",
            vec![("from", "greptile-apps[bot]"), ("at-least", "3.5")],
            bot("greptile-apps[bot]", 3.5),
            "greptile-apps[bot] scores at least 3.5",
        ),
        (
            "jev",
            vec![
                ("input", "Makes no network calls"),
                ("statement/0/score", "0.6"),
            ],
            Condition::Jev(vec![JevStatement {
                statement: "Makes no network calls".into(),
                bound: Bound::AtLeast(Score(0.6)),
            }]),
            "Jev: “Makes no network calls” at least 0.6",
        ),
    ];
    let mut rt = editor(Draft::Personal, Vec::new());
    rt.update(|s, _| bot_posts(s, sample_posts()));
    for (slug, typed, want, summary) in cases {
        add(&mut rt, slug);
        assert_eq!(draft(&rt).len(), 1, "{slug} added");
        for (field, text) in typed {
            retype(&mut rt, &format!("{ROW}/{field}"), text);
        }
        assert_eq!(draft(&rt), vec![want], "{slug} edited");
        assert_eq!(scenes::summary(&rt.state), summary, "{slug} in a few words");
        click(&mut rt, &format!("{ROW}/remove"));
        assert!(draft(&rt).is_empty(), "{slug} removed");
        assert!(rt.find(ROW).is_none(), "{slug}'s row is gone");
    }
}

#[test]
fn a_matrix_check_name_keeps_its_comma() {
    let mut rt = editor(
        Draft::Shared(Mode::Ask),
        vec![Condition::ChecksPassed(vec!["lint".into()])],
    );
    // The two checks typed as the field shows them.
    retype(
        &mut rt,
        &format!("{ROW}/input"),
        "test (ubuntu-latest, stable), lint",
    );
    assert_eq!(
        draft(&rt),
        vec![Condition::ChecksPassed(vec![
            "test (ubuntu-latest, stable)".into(),
            "lint".into()
        ])]
    );
}

#[test]
fn each_condition_without_a_field_is_added_with_its_meaning_and_removed() {
    let cases = [
        ("threads", Condition::NoUnresolvedThreads, "review thread"),
        ("two-way", Condition::TwoWayDoorsOnly, "says two-way"),
        (
            "door-matches",
            Condition::DeclaredDoorMatches,
            "declares matches",
        ),
        (
            "reviewed",
            Condition::AllFilesReviewed,
            "every changed file viewed",
        ),
        (
            "unpublished",
            Condition::NoUnpublishedComments,
            "drafted review comments",
        ),
    ];
    let mut rt = editor(Draft::Personal, Vec::new());
    for (slug, want, words) in cases {
        add(&mut rt, slug);
        assert_eq!(draft(&rt), vec![want], "{slug}");
        assert!(shows(&rt, words), "{slug} says what it means");
        click(&mut rt, &format!("{ROW}/remove"));
        assert!(draft(&rt).is_empty(), "{slug} removed");
    }
}

#[test]
fn the_preview_follows_a_new_condition_as_it_is_typed() {
    let mut rt = editor(Draft::Automation, Vec::new());
    let verdict = "automations/preview/1482/verdict";
    assert_eq!(text_of(&rt, verdict), "Matches");
    add(&mut rt, "label-absent");
    retype(&mut rt, &format!("{ROW}/input"), "backend");
    assert_ne!(text_of(&rt, verdict), "Matches", "#1482 carries backend");
    retype(&mut rt, &format!("{ROW}/input"), "frontend");
    assert_eq!(text_of(&rt, verdict), "Matches");
}

#[test]
fn the_menu_offers_only_what_the_rule_can_hold() {
    let personal = offered(&mut editor(Draft::Personal, Vec::new()));
    for slug in MERGE_ONLY {
        assert!(personal.iter().any(|s| s == slug), "personal offers {slug}");
    }
    for slug in ["draft", "declared", "one-way", "disagree"] {
        assert!(
            !personal.iter().any(|s| s == slug),
            "merge rules don't offer {slug}"
        );
    }

    let ask = offered(&mut editor(Draft::Shared(Mode::Ask), Vec::new()));
    assert!(ask.iter().any(|s| s == "jev"), "shared Ask me offers Jev");
    for slug in ["reviewed", "unpublished"] {
        assert!(
            !ask.iter().any(|s| s == slug),
            "shared rules don't offer {slug}"
        );
    }

    let automatic = offered(&mut editor(Draft::Shared(Mode::Automatic), Vec::new()));
    for slug in ["reviewed", "unpublished"] {
        assert!(
            !automatic.iter().any(|s| s == slug),
            "automatic rules don't offer {slug}"
        );
    }
    for slug in ["bot-score", "jev"] {
        assert!(
            automatic.iter().any(|s| s == slug),
            "automatic rules offer {slug}"
        );
    }

    let automation = offered(&mut editor(Draft::Automation, Vec::new()));
    for slug in ["label-absent", "only-touches", "never-touches", "files"] {
        assert!(
            automation.iter().any(|s| s == slug),
            "automations offer {slug}"
        );
    }
    for slug in [
        "approved-by",
        "threads",
        "checks",
        "two-way",
        "door-matches",
        "bot-score",
        "jev",
        "reviewed",
        "unpublished",
    ] {
        assert!(
            !automation.iter().any(|s| s == slug),
            "automations don't offer {slug}"
        );
    }
}

#[test]
fn a_merge_rules_author_is_a_list_of_logins() {
    let mut rt = editor(Draft::Shared(Mode::Ask), Vec::new());
    add(&mut rt, "author");
    assert!(rt.find(&format!("{ROW}/who")).is_none(), "no You or Anyone");
    retype(&mut rt, &format!("{ROW}/input"), "sam");
    assert_eq!(
        draft(&rt),
        vec![Condition::Author(Authors::List(vec!["sam".into()]))]
    );
}

#[test]
fn a_draft_holding_a_condition_its_rule_cant_hold_is_not_saved() {
    let cases = [
        (
            Draft::Shared(Mode::Ask),
            Condition::AllFilesReviewed,
            "Files reviewed only works in a personal Ask me rule.",
        ),
        (
            Draft::Shared(Mode::Automatic),
            Condition::NoUnpublishedComments,
            "Comments posted only works in a personal Ask me rule.",
        ),
        (
            Draft::Automation,
            Condition::NoUnresolvedThreads,
            "Threads resolved only works in a merge rule.",
        ),
        (
            Draft::Personal,
            Condition::AnyOneWay,
            "A chapter is one-way only works in an automation.",
        ),
    ];
    for (kind, condition, why) in cases {
        let mut rt = editor(kind, vec![condition.clone()]);
        let error = save_error(&mut rt);
        assert!(error.starts_with(why), "{kind:?} {condition:?}: {error}");
        assert!(
            rt.find("automations/editor/name").is_some(),
            "the editor stays open"
        );
    }
}

#[test]
fn save_refuses_blank_and_malformed_rows_in_the_files_words() {
    let cases: Vec<(Condition, &str, &str)> = vec![
        (
            Condition::OnlyTouches(Vec::new()),
            " , ",
            "Fill in Only touches or remove it.",
        ),
        (
            Condition::FilesAtMost(10),
            "0",
            "File count takes a whole number of files, 1 or more.",
        ),
        (
            Condition::FilesAtMost(10),
            "ten",
            "File count takes a whole number of files, 1 or more.",
        ),
        (
            Condition::ApprovedBy(Vec::new()),
            "",
            "Fill in Approved by or remove it.",
        ),
        (
            Condition::NeverTouches(Vec::new()),
            "src/",
            "Never touches: glob `src/` ends with a slash",
        ),
        (
            Condition::OnlyTouches(Vec::new()),
            "../secrets/**",
            "Only touches: glob `../secrets/**` has a `..` segment",
        ),
    ];
    for (condition, typed, why) in cases {
        let mut rt = editor(Draft::Shared(Mode::Ask), vec![condition.clone()]);
        retype(&mut rt, &format!("{ROW}/input"), typed);
        if typed.is_empty() {
            ctrl(&mut rt, 'a', false);
            rt.key(KeyEvent {
                key: Key::Backspace,
                mods: Mods::default(),
            });
            run(&mut rt, 0.1);
        }
        let error = save_error(&mut rt);
        assert!(error.starts_with(why), "{condition:?} {typed:?}: {error}");
    }
}

#[test]
fn save_refuses_a_bot_score_without_a_bot_or_a_minimum() {
    let bot = Condition::BotScore(BotScore {
        from: "greptile-apps[bot]".into(),
        at_least: Score(4.0),
    });
    let mut rt = editor(Draft::Shared(Mode::Ask), vec![bot.clone()]);
    rt.update(|s, _| bot_posts(s, sample_posts()));
    run(&mut rt, 0.1);
    retype(&mut rt, &format!("{ROW}/at-least"), "high");
    assert_eq!(
        save_error(&mut rt),
        "Bot score's minimum takes a number, 0 or more."
    );
    retype(&mut rt, &format!("{ROW}/at-least"), "-1");
    assert_eq!(
        save_error(&mut rt),
        "Bot score's minimum takes a number, 0 or more."
    );
    retype(&mut rt, &format!("{ROW}/at-least"), "4");
    retype(&mut rt, &format!("{ROW}/from"), "   ");
    assert_eq!(save_error(&mut rt), "Choose the bot for Bot score.");

    let jev = Condition::Jev(vec![JevStatement {
        statement: "Makes no network calls".into(),
        bound: Bound::AtLeast(Score(0.8)),
    }]);
    let mut rt = editor(Draft::Shared(Mode::Ask), vec![jev]);
    for typed in ["1.5", "-0.1", "high", "NaN", " "] {
        retype(&mut rt, &format!("{ROW}/statement/0/score"), typed);
        assert_eq!(
            save_error(&mut rt),
            "Jev: “Makes no network calls” takes a number from 0 to 1.",
            "{typed:?}"
        );
    }
    retype(&mut rt, &format!("{ROW}/statement/0/score"), " 1 ");
    assert_ne!(
        save_error(&mut rt),
        "Jev: “Makes no network calls” takes a number from 0 to 1.",
        "1 is in range, spaces aside"
    );
}

#[test]
fn the_bot_score_row_says_when_recent_posts_cant_be_read() {
    let mut rt = editor(Draft::Shared(Mode::Ask), Vec::new());
    rt.update(|s, _| bot_error(s, "gh: Not Found (HTTP 404)"));
    add(&mut rt, "bot-score");
    assert_eq!(
        text_of(&rt, &format!("{ROW}/bots-status")),
        "Couldn't read recent bot posts: gh: Not Found (HTTP 404)"
    );
    assert!(
        rt.find(&format!("{ROW}/bots-trigger")).is_none(),
        "no bots to pick"
    );
    retype(&mut rt, &format!("{ROW}/from"), "greptile-apps[bot]");
    let Condition::BotScore(score) = &draft(&rt)[0] else {
        panic!()
    };
    assert_eq!(score.from, "greptile-apps[bot]", "typed by hand");

    let mut rt = editor(Draft::Shared(Mode::Ask), Vec::new());
    rt.update(|s, _| bot_posts(s, Vec::new()));
    add(&mut rt, "bot-score");
    assert!(shows(&rt, "No bot posted on the last 20 pull requests."));
}

#[test]
fn a_bare_folder_name_in_a_glob_list_gets_a_hint_and_a_fix() {
    for (draft_kind, slug) in [
        (Draft::Shared(Mode::Ask), "only-touches"),
        (Draft::Shared(Mode::Ask), "never-touches"),
        (Draft::Automation, "paths"),
    ] {
        let mut rt = editor(draft_kind, Vec::new());
        add(&mut rt, slug);
        let hint = format!("{ROW}/glob-hint");
        retype(&mut rt, &format!("{ROW}/input"), "docs/**, README.md");
        assert!(
            rt.find(&hint).is_none(),
            "{slug}: globs and file names get no hint"
        );
        retype(&mut rt, &format!("{ROW}/input"), "docs/**, migrations");
        assert!(rt.find(&hint).is_some(), "{slug}");
        assert!(shows(
            &rt,
            "Matches only a file named migrations. Use migrations/** for the whole folder."
        ));
        click(&mut rt, &format!("{ROW}/glob-fix"));
        assert!(rt.find(&hint).is_none(), "{slug}: fixed");
        let globs = match &draft(&rt)[0] {
            Condition::OnlyTouches(g) | Condition::NeverTouches(g) | Condition::ChangedPaths(g) => {
                g.clone()
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(
            globs,
            vec!["docs/**".to_owned(), "migrations/**".to_owned()]
        );
    }
}

/// A Jev statement that should be true (`at_least`) or false (`at_most`), with its number.
fn st(words: &str, bound: Bound) -> JevStatement {
    JevStatement {
        statement: words.into(),
        bound,
    }
}

fn at_least(v: f64) -> Bound {
    Bound::AtLeast(Score(v))
}

fn at_most(v: f64) -> Bound {
    Bound::AtMost(Score(v))
}

/// Picks "Should be true" (`true`) or "Should be false" for statement `j` of row 0.
fn should_be(rt: &mut Runtime<State>, j: usize, truth: bool) {
    click(
        rt,
        &format!("{ROW}/statement/{j}/direction/segment{}", usize::from(!truth)),
    );
}

#[test]
fn a_jev_statement_should_be_true_or_false_with_its_number_beside_it() {
    let words = "Makes network calls";
    for kind in [Draft::Personal, Draft::Shared(Mode::Ask)] {
        let mut rt = editor(kind, Vec::new());
        add(&mut rt, "jev");
        assert!(
            rt.find(&format!("{ROW}/statement/0")).is_none(),
            "{kind:?}: no statement, no row for one"
        );
        retype(&mut rt, &format!("{ROW}/input"), &format!("  {words}  \n\n"));
        assert_eq!(
            draft(&rt),
            vec![Condition::Jev(vec![st(words, at_least(0.7))])],
            "{kind:?}: a new statement should be true, at least 0.7"
        );
        let score = format!("{ROW}/statement/0/score");
        let shown = |rt: &Runtime<State>| texts_in(rt, &format!("{ROW}/statement/0"));
        assert!(shown(&rt).iter().any(|t| t == words), "{kind:?}: {:?}", shown(&rt));
        assert!(shown(&rt).iter().any(|t| t == "Should be true"));
        assert!(shown(&rt).iter().any(|t| t == "Should be false"));
        assert!(texts_in(&rt, &score).iter().any(|t| t == "0.7"));
        assert!(texts_in(&rt, &score).iter().any(|t| t == "At least"));

        should_be(&mut rt, 0, false);
        assert_eq!(
            draft(&rt),
            vec![Condition::Jev(vec![st(words, at_most(0.3))])],
            "{kind:?}: the untouched default swaps to 0.3"
        );
        assert_eq!(scenes::summary(&rt.state), format!("Jev: “{words}” at most 0.3"));
        assert!(texts_in(&rt, &score).iter().any(|t| t == "0.3"));
        assert!(texts_in(&rt, &score).iter().any(|t| t == "At most"));
        should_be(&mut rt, 0, false);
        assert_eq!(
            draft(&rt),
            vec![Condition::Jev(vec![st(words, at_most(0.3))])],
            "{kind:?}: picking the same again changes nothing"
        );
        should_be(&mut rt, 0, true);
        assert_eq!(draft(&rt), vec![Condition::Jev(vec![st(words, at_least(0.7))])]);
        assert_eq!(scenes::summary(&rt.state), format!("Jev: “{words}” at least 0.7"));

        // A number the user typed stays when the direction changes.
        should_be(&mut rt, 0, false);
        retype(&mut rt, &score, "0.15");
        assert_eq!(draft(&rt), vec![Condition::Jev(vec![st(words, at_most(0.15))])]);
        should_be(&mut rt, 0, true);
        assert_eq!(
            draft(&rt),
            vec![Condition::Jev(vec![st(words, at_least(0.15))])],
            "{kind:?}: a typed number is kept"
        );
        assert!(texts_in(&rt, &score).iter().any(|t| t == "0.15"));
        should_be(&mut rt, 0, false);
        assert_eq!(draft(&rt), vec![Condition::Jev(vec![st(words, at_most(0.15))])]);
    }
}

#[test]
fn each_jev_statement_keeps_its_own_direction_and_number() {
    let (a, b) = ("Makes network calls", "Keeps the public API unchanged");
    let mut rt = editor(
        Draft::Shared(Mode::Ask),
        vec![Condition::Jev(vec![st(a, at_most(0.2)), st(b, at_least(0.9))])],
    );
    let score = |rt: &Runtime<State>, j: usize| texts_in(rt, &format!("{ROW}/statement/{j}/score"));
    assert!(score(&rt, 0).iter().any(|t| t == "0.2"), "{:?}", score(&rt, 0));
    assert!(score(&rt, 0).iter().any(|t| t == "At most"));
    assert!(score(&rt, 1).iter().any(|t| t == "0.9"));
    assert!(score(&rt, 1).iter().any(|t| t == "At least"));
    assert_eq!(scenes::summary(&rt.state), "Jev on 2 statements");

    let input = format!("{ROW}/input");
    retype(&mut rt, &input, &format!("Makes network calls at all\n{b}"));
    assert_eq!(
        draft(&rt),
        vec![Condition::Jev(vec![
            st("Makes network calls at all", at_most(0.2)),
            st(b, at_least(0.9))
        ])],
        "a statement edited in place keeps its direction and number"
    );
    retype(&mut rt, &input, &format!("{b}\n{a}\n  Has tests  \n{b}"));
    assert_eq!(
        draft(&rt),
        vec![Condition::Jev(vec![
            st(b, at_least(0.9)),
            st(a, at_least(0.7)),
            st("Has tests", at_least(0.7)),
            st(b, at_least(0.9)),
        ])],
        "a moved line keeps its own; new lines should be true, at least 0.7"
    );

    retype(&mut rt, &input, &format!("{a}\n{b}"));
    should_be(&mut rt, 0, false);
    retype(&mut rt, &format!("{ROW}/statement/1/score"), "0.85");
    assert_eq!(
        draft(&rt),
        vec![Condition::Jev(vec![st(a, at_most(0.3)), st(b, at_least(0.85))])],
        "each row sets only its own statement"
    );
    retype(&mut rt, &format!("{ROW}/statement/0/score"), "0.4");
    should_be(&mut rt, 1, false);
    assert_eq!(
        draft(&rt),
        vec![Condition::Jev(vec![st(a, at_most(0.4)), st(b, at_most(0.85))])]
    );
}

/// Every text inside the element keyed `key`.
fn texts_in(rt: &Runtime<State>, key: &str) -> Vec<String> {
    let all = rt.elements();
    let Some(el) = all
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
    else {
        return Vec::new();
    };
    let inside = format!("{}/", el.path);
    all.iter()
        .filter(|e| !e.exiting && (e.path == el.path || e.path.starts_with(&inside)))
        .filter_map(|e| e.text.clone())
        .collect()
}

/// Each condition row of the open editor shows its values: none is blank.
fn every_row_shows_its_values(rt: &Runtime<State>, what: &str) {
    let want: [&[&str]; 13] = [
        &["wip"],
        &["docs/**, migrations"],
        &["src/payments/**"],
        &["10"],
        &["sam, kim"],
        &["resolved"],
        &["test, lint"],
        &["two-way"],
        &["declares"],
        &["greptile-apps[bot]", "4"],
        &["Makes no network calls", "0.8"],
        &["viewed"],
        &["published"],
    ];
    for (i, words) in want.iter().enumerate() {
        let shown = texts_in(rt, &format!("automations/editor/condition/{i}"));
        for w in *words {
            assert!(
                shown.iter().any(|t| t.contains(w)),
                "{what}: row {i} shows {w:?}, has {shown:?}"
            );
        }
    }
}

#[test]
fn a_hand_edited_rule_opens_with_every_rows_values() {
    use crate::automations::{engine, store};
    use crate::views::pull_requests::automations as page;

    let mut rt = app();
    rt.set_viewport((1440., 900.), 1.);
    rt.update(|s, _| {
        page::scene_merge_list(s);
        let mut stored = engine::rules(s).clone();
        stored.merge.push(slice_core::rules::MergeRule {
            name: "Everything".into(),
            mode: Mode::Ask,
            merge_method: slice_core::rules::Method::Squash,
            approvals: 1,
            conditions: scenes::every_condition(),
        });
        let _ = engine::save_rules(s, stored);
    });
    run(&mut rt, 0.3);
    click(&mut rt, "automations/merge/personal/1/edit");
    every_row_shows_its_values(&rt, "merge rule");

    let mut rt = app();
    rt.set_viewport((1440., 900.), 1.);
    let mut rule = store::new_rule("Everything");
    rule.id = "everything".into();
    rule.conditions = scenes::every_condition();
    rt.update(move |s, _| {
        page::scene_list(s);
        let mut stored = engine::rules(s).clone();
        stored.rules.push(rule);
        let _ = engine::save_rules(s, stored);
    });
    run(&mut rt, 0.3);
    click(&mut rt, "automations/rule/everything/edit");
    every_row_shows_its_values(&rt, "automation");
}

#[test]
fn personal_rules_and_automations_refuse_a_glob_that_never_matches() {
    let glob = || vec!["migrations/".to_owned()];
    let mut rt = editor(Draft::Personal, vec![Condition::OnlyTouches(glob())]);
    let e = save_error(&mut rt);
    assert!(e.contains("ends with a slash"), "{e}");
    for kind in [Draft::Personal, Draft::Automation] {
        for c in [
            Condition::ChangedPaths(glob()),
            Condition::BaseBranch("release/".into()),
            Condition::BranchPattern("{a,b}/*".into()),
        ] {
            let mut rt = editor(kind, vec![c.clone()]);
            let error = save_error(&mut rt);
            assert!(error.contains("glob `"), "{kind:?} {c:?}: {error:?}");
        }
    }
}
