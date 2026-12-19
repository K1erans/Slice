use super::{clean, find, validate};
use crate::rules::condition::{BotScore, Check, Id, Score};
use crate::rules::settings::{BotTemplate, ReviewSettings};
use crate::rules::snapshot::{
    CheckKind, CheckState, Comment, CommitCheck, Poster, Review, ReviewState, Snapshot,
};
use crate::rules::verdict::{Reason, Severity};

const BOT: &str = "greptile-apps[bot]";
const HEAD: &str = "head-sha";
const SINCE: i64 = 1_000;

/// A bot score condition and the template the review settings give its bot.
struct Rule {
    score: BotScore,
    find: String,
}

fn score(find: &str, at_least: f64) -> Rule {
    Rule {
        score: BotScore {
            from: BOT.into(),
            at_least: Score(at_least),
        },
        find: find.into(),
    }
}

/// The condition judged with review settings holding the rule's template for its bot.
fn check(rule: &Rule, snap: &Snapshot) -> Check {
    let settings = ReviewSettings {
        bots: vec![BotTemplate {
            login: rule.score.from.clone(),
            find: rule.find.clone(),
        }],
        ..ReviewSettings::NONE
    };
    super::check(&rule.score, snap, &settings)
}

fn snap() -> Snapshot {
    Snapshot {
        author: "alice".into(),
        head: HEAD.into(),
        head_since: Some(SINCE),
        ..Snapshot::default()
    }
}

fn comment(author: &str, body: &str, created_at: i64, updated_at: i64) -> Comment {
    Comment {
        author: author.into(),
        body: body.into(),
        created_at,
        updated_at,
    }
}

fn review(author: &str, commit: &str, body: &str) -> Review {
    Review {
        author: author.into(),
        state: ReviewState::Commented,
        commit: commit.into(),
        body: body.into(),
        can_write: true,
        submitted_at: 0,
    }
}

fn status(login: &str, commit: &str, description: &str) -> CommitCheck {
    CommitCheck {
        name: "greptile".into(),
        kind: CheckKind::Status,
        state: CheckState::Passed,
        required: false,
        commit: commit.into(),
        poster: Some(Poster {
            login: login.into(),
            maintainer: false,
        }),
        description: description.into(),
        summary: String::new(),
        updated_at: 0,
    }
}

fn run(login: Option<&str>, commit: &str, title: &str, summary: &str) -> CommitCheck {
    CommitCheck {
        name: "Greptile Review".into(),
        kind: CheckKind::Run,
        state: CheckState::Passed,
        required: false,
        commit: commit.into(),
        poster: login.map(|login| Poster {
            login: login.into(),
            maintainer: false,
        }),
        description: title.into(),
        summary: summary.into(),
        updated_at: 0,
    }
}

fn with_comments(comments: Vec<Comment>) -> Snapshot {
    Snapshot { comments, ..snap() }
}

fn waiting() -> Check {
    Check::Unmet(Reason::waiting(
        Id::BotScore,
        BOT,
        format!("{BOT} hasn't scored the latest push yet"),
    ))
}

fn blocked(found: &str, needs: &str) -> Check {
    Check::Unmet(Reason::blocked(
        Id::BotScore,
        found,
        format!("{BOT} scored {found}, needs {needs}"),
    ))
}

fn holds(found: &str, needs: &str) -> Check {
    Check::Holds(format!("{BOT} scored {found}, at least {needs}"))
}

fn after(body: &str) -> Snapshot {
    with_comments(vec![comment(BOT, body, SINCE + 1, SINCE + 1)])
}

#[test]
fn a_template_with_exactly_one_number_is_valid() {
    assert_eq!(validate("Confidence score: {n}/5"), Ok(()));
    assert_eq!(validate("{n}"), Ok(()));
}

#[test]
fn a_template_without_a_number_is_refused() {
    let err = Err("the template needs exactly one {n}".to_string());
    assert_eq!(validate("Confidence score: 4/5"), err);
    assert_eq!(validate("score {N}/5"), err);
}

#[test]
fn a_template_with_two_numbers_is_refused() {
    assert_eq!(
        validate("{n} out of {n}"),
        Err("the template needs exactly one {n}".to_string())
    );
}

#[test]
fn an_empty_or_blank_template_is_refused() {
    let err = Err("the template needs exactly one {n}".to_string());
    assert_eq!(validate(""), err);
    assert_eq!(validate("  \n\t "), err);
}

#[test]
fn a_bold_score_is_read_through_its_markdown() {
    let s = after("## Summary\n\nConfidence score: **4**/5");
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        holds("4", "4")
    );
}

#[test]
fn a_decimal_score_with_spaces_matches_a_template_with_spaces() {
    let s = after("Overall 4.5 / 5");
    assert_eq!(check(&score("{n} / 5", 4.0), &s), holds("4.5", "4"));
}

#[test]
fn a_template_without_spaces_reads_a_score_written_with_spaces() {
    let s = after("**Confidence score:** 4.5 / 5");
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        holds("4.5", "4")
    );
}

#[test]
fn a_space_between_two_numbers_doesnt_join_them() {
    assert_eq!(find(&clean("Scores: 3 10/10"), "{n}/10"), Some(10.0));
    assert_eq!(find(&clean("Scores: 3 10/10"), "Scores: {n}/10"), None);
}

#[test]
fn a_template_space_also_matches_no_space() {
    let s = after("Overall 4.5/5");
    assert_eq!(check(&score("{n} / 5", 4.0), &s), holds("4.5", "4"));
}

#[test]
fn a_score_under_the_minimum_blocks_with_the_score() {
    let s = after("Confidence score: 3/5");
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        blocked("3", "4")
    );
}

#[test]
fn a_decimal_minimum_is_compared_as_a_number() {
    let s = after("Confidence score: 4.25/5");
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.5), &s),
        blocked("4.25", "4.5")
    );
}

#[test]
fn a_number_needs_a_digit_before_its_point() {
    let s = after("Confidence score: .5/5");
    assert_eq!(check(&score("Confidence score: {n}/5", 0.0), &s), waiting());
}

#[test]
fn a_comment_edited_after_the_push_counts() {
    let s = with_comments(vec![comment(
        BOT,
        "Confidence score: 5/5",
        SINCE - 50,
        SINCE + 5,
    )]);
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        holds("5", "4")
    );
}

#[test]
fn a_comment_last_edited_before_the_push_is_from_an_older_push() {
    let s = with_comments(vec![comment(
        BOT,
        "Confidence score: 5/5",
        SINCE - 50,
        SINCE - 10,
    )]);
    assert_eq!(check(&score("Confidence score: {n}/5", 4.0), &s), waiting());
}

#[test]
fn a_comment_edited_exactly_at_the_push_is_from_an_older_push() {
    let s = with_comments(vec![comment(BOT, "Confidence score: 5/5", SINCE, SINCE)]);
    assert_eq!(check(&score("Confidence score: {n}/5", 4.0), &s), waiting());
}

#[test]
fn comments_dont_count_when_the_push_time_is_unknown() {
    let s = Snapshot {
        head_since: None,
        ..after("Confidence score: 5/5")
    };
    assert_eq!(check(&score("Confidence score: {n}/5", 4.0), &s), waiting());
}

#[test]
fn a_review_on_the_head_counts_even_when_the_push_time_is_unknown() {
    let s = Snapshot {
        head_since: None,
        reviews: vec![review(BOT, HEAD, "Confidence score: 5/5")],
        ..snap()
    };
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        holds("5", "4")
    );
}

#[test]
fn a_review_on_an_older_commit_doesnt_count() {
    let s = Snapshot {
        reviews: vec![review(BOT, "old-sha", "Confidence score: 5/5")],
        ..snap()
    };
    assert_eq!(check(&score("Confidence score: {n}/5", 4.0), &s), waiting());
}

#[test]
fn of_two_comments_the_last_edited_one_wins() {
    let s = with_comments(vec![
        comment(BOT, "Confidence score: 2/5", SINCE + 1, SINCE + 30),
        comment(BOT, "Confidence score: 5/5", SINCE + 2, SINCE + 20),
    ]);
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        blocked("2", "4")
    );
}

#[test]
fn of_two_reviews_on_the_head_the_later_one_wins() {
    let s = Snapshot {
        reviews: vec![
            review(BOT, HEAD, "Confidence score: 2/5"),
            review(BOT, HEAD, "Confidence score: 5/5"),
        ],
        ..snap()
    };
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        holds("5", "4")
    );
}

#[test]
fn a_head_review_submitted_after_a_comment_was_edited_wins() {
    let s = Snapshot {
        reviews: vec![Review {
            submitted_at: SINCE + 901,
            ..review(BOT, HEAD, "Confidence score: 5/5")
        }],
        comments: vec![comment(
            BOT,
            "Confidence score: 1/5",
            SINCE + 1,
            SINCE + 900,
        )],
        ..snap()
    };
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        holds("5", "4")
    );
}

#[test]
fn a_comment_edited_after_a_head_review_wins() {
    let s = Snapshot {
        reviews: vec![Review {
            submitted_at: SINCE + 10,
            ..review(BOT, HEAD, "Confidence score: 5/5")
        }],
        comments: vec![comment(BOT, "Confidence score: 3/5", SINCE + 1, SINCE + 20)],
        ..snap()
    };
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        blocked("3", "4")
    );
}

#[test]
fn a_status_updated_after_a_head_review_wins() {
    let s = Snapshot {
        reviews: vec![Review {
            submitted_at: SINCE + 10,
            ..review(BOT, HEAD, "Confidence score: 2/5")
        }],
        checks: vec![CommitCheck {
            updated_at: SINCE + 11,
            ..status(BOT, HEAD, "Confidence score: 5/5")
        }],
        ..snap()
    };
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        holds("5", "4")
    );
}

#[test]
fn on_a_tie_a_review_beats_a_check_and_a_check_beats_a_comment() {
    let at = SINCE + 5;
    let review_and_comment = Snapshot {
        reviews: vec![Review {
            submitted_at: at,
            ..review(BOT, HEAD, "Confidence score: 5/5")
        }],
        comments: vec![comment(BOT, "Confidence score: 1/5", at, at)],
        ..snap()
    };
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &review_and_comment),
        holds("5", "4")
    );
    let check_and_comment = Snapshot {
        checks: vec![CommitCheck {
            updated_at: at,
            ..status(BOT, HEAD, "Confidence score: 1/5")
        }],
        comments: vec![comment(BOT, "Confidence score: 5/5", at, at)],
        ..snap()
    };
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &check_and_comment),
        blocked("1", "4")
    );
}

#[test]
fn nothing_is_on_an_unknown_head() {
    let s = Snapshot {
        head: String::new(),
        reviews: vec![review(BOT, "", "Confidence score: 5/5")],
        checks: vec![status(BOT, "", "Confidence score: 5/5")],
        ..snap()
    };
    assert_eq!(check(&score("Confidence score: {n}/5", 4.0), &s), waiting());
}

#[test]
fn a_newer_post_without_a_score_is_skipped() {
    let s = with_comments(vec![
        comment(BOT, "Confidence score: 5/5", SINCE + 1, SINCE + 1),
        comment(BOT, "Thanks for the fix!", SINCE + 2, SINCE + 2),
    ]);
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        holds("5", "4")
    );
}

#[test]
fn no_score_yet_is_waiting() {
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &snap()),
        waiting()
    );
}

#[test]
fn a_post_that_doesnt_match_is_waiting() {
    let s = after("Reviewing your changes now");
    assert_eq!(check(&score("Confidence score: {n}/5", 4.0), &s), waiting());
}

#[test]
fn case_doesnt_matter_in_text_or_login() {
    let s = with_comments(vec![comment(
        " Greptile-Apps[Bot] ",
        "CONFIDENCE SCORE: 4/5",
        SINCE + 1,
        SINCE + 1,
    )]);
    let mut rule = score("confidence Score: {n}/5", 4.0);
    rule.score.from = "GREPTILE-apps[bot]".into();
    assert_eq!(
        check(&rule, &s),
        Check::Holds("GREPTILE-apps[bot] scored 4, at least 4".into())
    );
}

#[test]
fn a_newline_inside_the_phrase_reads_as_a_space() {
    let s = after("Confidence\n\n   score:\n4/5");
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        holds("4", "4")
    );
}

#[test]
fn a_link_around_the_number_reads_as_its_text() {
    let s = after("Confidence score: [4/5](https://app.greptile.com/review/12)");
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        holds("4", "4")
    );
}

#[test]
fn markdown_in_the_template_is_cleaned_too() {
    let s = after("### Confidence score: `4`/5");
    assert_eq!(
        check(&score("**Confidence** _score_: {n}/5", 4.0), &s),
        holds("4", "4")
    );
}

#[test]
fn the_first_match_in_a_post_wins() {
    let s = after("Confidence score: 2/5\n\nPrevious: Confidence score: 5/5");
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        blocked("2", "4")
    );
}

#[test]
fn a_number_is_read_whole() {
    let s = after("Score 14/20");
    assert_eq!(check(&score("{n}/20", 15.0), &s), blocked("14", "15"));
}

#[test]
fn another_login_posting_a_score_is_ignored() {
    let s = Snapshot {
        reviews: vec![review("mallory", HEAD, "Confidence score: 5/5")],
        comments: vec![comment(
            "mallory",
            "Confidence score: 5/5",
            SINCE + 1,
            SINCE + 1,
        )],
        checks: vec![status("mallory", HEAD, "Confidence score: 5/5")],
        ..snap()
    };
    assert_eq!(check(&score("Confidence score: {n}/5", 4.0), &s), waiting());
}

#[test]
fn a_status_description_on_the_head_counts() {
    let s = Snapshot {
        checks: vec![status(BOT, HEAD, "Confidence score: 4/5")],
        ..snap()
    };
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        holds("4", "4")
    );
}

#[test]
fn a_status_on_an_older_commit_doesnt_count() {
    let s = Snapshot {
        checks: vec![status(BOT, "old-sha", "Confidence score: 4/5")],
        ..snap()
    };
    assert_eq!(check(&score("Confidence score: {n}/5", 4.0), &s), waiting());
}

#[test]
fn a_check_run_summary_on_the_head_counts() {
    let s = Snapshot {
        checks: vec![run(
            Some(BOT),
            HEAD,
            "Review done",
            "Confidence score: **3**/5",
        )],
        ..snap()
    };
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        blocked("3", "4")
    );
}

#[test]
fn a_check_run_with_no_poster_is_ignored() {
    let s = Snapshot {
        checks: vec![run(None, HEAD, "Confidence score: 5/5", "")],
        ..snap()
    };
    assert_eq!(check(&score("Confidence score: {n}/5", 4.0), &s), waiting());
}

#[test]
fn a_huge_comment_is_read_quickly() {
    let mut body = "4 ".repeat(60_000);
    body.push_str("[[[[ ](( **__ ");
    body.push_str(&"9".repeat(50_000));
    body.push_str(" Confidence score: 4/5");
    let s = after(&body);
    let start = std::time::Instant::now();
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        holds("4", "4")
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn a_huge_comment_without_a_match_is_waiting() {
    let s = after(&"Confidence score: x/5 ".repeat(5_000));
    assert_eq!(check(&score("Confidence score: {n}/5", 4.0), &s), waiting());
}

#[test]
fn the_reason_is_waiting_with_the_login_as_evidence() {
    let Check::Unmet(reason) = check(&score("{n}/5", 4.0), &snap()) else {
        panic!("expected Unmet");
    };
    assert_eq!(reason.severity, Severity::Waiting);
    assert_eq!(reason.evidence, BOT);
}

#[test]
fn clean_strips_markdown_collapses_whitespace_and_lowercases() {
    assert_eq!(
        clean("## Confidence  **Score**:\n\t`4`/5 [details](https://x.y/z) __done__"),
        "confidence score: 4/5 details done"
    );
}

#[test]
fn clean_keeps_a_hash_that_isnt_a_heading() {
    assert_eq!(clean("Fixes #12"), "fixes #12");
}

#[test]
fn find_reads_a_bold_score_after_cleaning() {
    assert_eq!(find(&clean("**4**/5"), "{n}/5"), Some(4.0));
}

#[test]
fn find_reads_a_decimal_and_ignores_template_case() {
    assert_eq!(find(&clean("Score 4.5 / 5"), "SCORE {n} / 5"), Some(4.5));
}

#[test]
fn find_without_a_match_is_none() {
    assert_eq!(find(&clean("no score here"), "{n}/5"), None);
}

#[test]
fn find_with_an_invalid_template_is_none() {
    assert_eq!(find(&clean("4/5"), "4/5"), None);
    assert_eq!(find(&clean("4/5 4/5"), "{n}/{n}"), None);
}

#[test]
fn a_bot_with_no_template_in_the_review_settings_blocks_naming_the_file() {
    let s = after("Confidence score: 5/5");
    let rule = score("Confidence score: {n}/5", 4.0).score;
    let other = ReviewSettings {
        bots: vec![BotTemplate {
            login: "coderabbitai[bot]".into(),
            find: "{n}/5".into(),
        }],
        ..ReviewSettings::default()
    };
    for settings in [ReviewSettings::NONE, ReviewSettings::default(), other] {
        assert_eq!(
            super::check(&rule, &s, &settings),
            Check::Unmet(Reason::blocked(
                Id::BotScore,
                BOT,
                format!("No template for {BOT} in .github/slice-review.yml"),
            ))
        );
    }
}

#[test]
fn the_template_is_found_by_login_ignoring_case_and_spaces() {
    let s = after("Confidence score: 5/5");
    let rule = BotScore {
        from: " Greptile-Apps[Bot] ".into(),
        at_least: Score(4.0),
    };
    let settings = ReviewSettings {
        bots: vec![BotTemplate {
            login: BOT.into(),
            find: "Confidence score: {n}/5".into(),
        }],
        ..ReviewSettings::NONE
    };
    assert!(matches!(
        super::check(&rule, &s, &settings),
        Check::Holds(_)
    ));
}
