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
        suite: String::new(),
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
        suite: String::new(),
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
    assert_eq!(validate("{n}/5"), Ok(()));
    assert_eq!(validate("**Score:** {n}"), Ok(()));
}

#[test]
fn a_template_with_no_text_besides_the_number_is_refused() {
    let err =
        Err("the template needs text around {n}, as in `Confidence score: {n}/5`".to_string());
    for find in ["{n}", " {n} ", "**{n}**", "_{n}_", "\t{n}\n"] {
        assert_eq!(validate(find), err, "{find:?}");
        assert_eq!(find_in("Reviewed 12 files", find), None, "{find:?}");
    }
}

#[test]
fn a_template_whose_number_is_in_text_posts_are_read_without_is_refused() {
    for find in [
        "Score: `{n}`/5",
        "> Confidence score: {n}/5",
        "Score: <!-- {n} -->/5",
        "Score: ~~{n}~~/5",
        "```\nScore: {n}/5\n```",
        "![Score: {n}/5](https://x.example/b.svg)",
        "[docs]: https://x.example \"Score: {n}/5\"",
    ] {
        let got = validate(find).expect_err(find);
        assert!(
            got.contains("inside code, a quote, a comment"),
            "{find:?}: {got}"
        );
    }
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
fn a_template_starting_with_the_number_needs_a_digit_before_a_point() {
    assert_eq!(find(&clean(".5/5"), "{n}/5"), None);
    assert_eq!(find(&clean("Score: .5/5"), "{n}/5"), None);
    assert_eq!(find(&clean("5/5"), "{n}/5"), Some(5.0));
    assert_eq!(find(&clean("0.5/5"), "{n}/5"), Some(0.5));
    assert_eq!(find(&clean("Score: 4/5"), "{n}/5"), Some(4.0));
    assert_eq!(find(&clean("Looks good.4/5"), "{n}/5"), Some(4.0));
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

/// Three commits as GitHub writes them: the head `B`, and two others.
const A: &str = "0123456789abcdef0123456789abcdef01234567";
const B: &str = "89abcdef0123456789abcdef0123456789abcdef";
const C: &str = "fedcba9876543210fedcba9876543210fedcba98";

/// Head `B`, which arrived at `SINCE`, with one bot comment holding `body`, last edited at `edited`.
fn at_b(body: &str, edited: i64) -> Snapshot {
    Snapshot {
        head: B.into(),
        comments: vec![comment(BOT, body, SINCE - 100, edited)],
        ..snap()
    }
}

/// Greptile's summary comment, which it edits in place on each review and which links the commit it reviewed.
fn greptile(sha: &str) -> String {
    format!(
        "<h3>Greptile Summary</h3>\n\n<h3>Confidence score: 5/5</h3>\n\n<sub>Last reviewed commit: [Fix the \
         thing](https://github.com/o/r/commit/{sha})</sub>\n\n<!-- greptile_comment -->"
    )
}

/// A CodeRabbit-style comment, which links both ends of the range it reviewed.
fn coderabbit(from: &str, to: &str) -> String {
    format!(
        "Confidence score: 5/5\n\nReviewing files that changed from the base of the PR and between <a \
         href=\"https://github.com/o/r/commit/{from}\">{}</a> and <a \
         href=\"https://github.com/o/r/commit/{to}\">{}</a>.",
        &from[..7],
        &to[..7]
    )
}

/// A bot that started on `A` can post its score after `B` is pushed: edited after `B` arrived, it still isn't `B`'s.
#[test]
fn a_comment_counts_only_for_the_commit_it_links() {
    let rule = score(CONFIDENCE, 4.0);
    assert_eq!(check(&rule, &at_b(&greptile(A), SINCE + 5)), waiting());
    assert_eq!(
        check(&rule, &at_b(&greptile(B), SINCE + 5)),
        holds("5", "4")
    );
}

#[test]
fn a_comment_about_another_commit_is_skipped_for_an_older_one_about_the_head() {
    let s = Snapshot {
        head: B.into(),
        comments: vec![
            comment(BOT, "Confidence score: 2/5", SINCE + 1, SINCE + 5),
            comment(BOT, &greptile(A), SINCE + 2, SINCE + 10),
        ],
        ..snap()
    };
    assert_eq!(check(&score(CONFIDENCE, 4.0), &s), blocked("2", "4"));
}

#[test]
fn a_comment_linking_a_range_counts_for_either_end() {
    let rule = score(CONFIDENCE, 4.0);
    assert_eq!(check(&rule, &at_b(&coderabbit(C, A), SINCE + 5)), waiting());
    assert_eq!(
        check(&rule, &at_b(&coderabbit(A, B), SINCE + 5)),
        holds("5", "4")
    );
}

/// A link names a commit with 7 to 40 hex digits, which the head's SHA starts with, ignoring case.
#[test]
fn a_short_commit_link_names_the_head_it_starts() {
    let rule = score(CONFIDENCE, 4.0);
    let linked = |url: String| format!("Confidence score: 5/5 for [this push]({url})");
    for url in [
        format!("https://github.com/o/r/commit/{}", &B[..7]),
        format!(
            "https://github.com/o/r/pull/7/commits/{}#diff",
            B[..12].to_uppercase()
        ),
    ] {
        assert_eq!(
            check(&rule, &at_b(&linked(url.clone()), SINCE + 5)),
            holds("5", "4"),
            "{url}"
        );
    }
    let a = format!("https://github.com/o/r/commit/{}", &A[..7]);
    assert_eq!(check(&rule, &at_b(&linked(a), SINCE + 5)), waiting());
    // Six digits, or digits running into a branch name, name nothing: the comment counts by its edit time.
    for url in [
        format!("https://github.com/o/r/commit/{}", &A[..6]),
        format!("https://github.com/o/r/commits/{}-fix", &A[..7]),
    ] {
        assert_eq!(
            check(&rule, &at_b(&linked(url.clone()), SINCE + 5)),
            holds("5", "4"),
            "{url}"
        );
    }
}

/// In prose, only 40 hex digits standing alone name a commit: shorter hex words (`deadbeef`) are often words.
#[test]
fn only_a_full_sha_standing_alone_names_a_commit_in_prose() {
    let rule = score(CONFIDENCE, 4.0);
    let full = |sha: &str| format!("Reviewed {sha}. Confidence score: 5/5");
    assert_eq!(check(&rule, &at_b(&full(A), SINCE + 5)), waiting());
    assert_eq!(check(&rule, &at_b(&full(B), SINCE + 5)), holds("5", "4"));
    let prose = format!(
        "Fixed deadbeef, cafe123 and {}; digest {A}{A}, id x{A}. Confidence score: 5/5",
        &A[..7]
    );
    assert_eq!(check(&rule, &at_b(&prose, SINCE + 5)), holds("5", "4"));
    assert_eq!(check(&rule, &at_b(&prose, SINCE - 5)), waiting());
}

/// Naming the head doesn't excuse a comment from the time rule. A comment naming a range names its older end too:
/// after a force push that drops the newer commits, an old score for them would otherwise count for that end.
#[test]
fn a_comment_naming_the_head_still_needs_an_edit_after_the_head_arrived() {
    let rule = score(CONFIDENCE, 4.0);
    assert_eq!(check(&rule, &at_b(&greptile(B), SINCE - 5)), waiting());
    assert_eq!(check(&rule, &at_b(&coderabbit(B, C), SINCE - 5)), waiting());
    let unknown = Snapshot {
        head_since: None,
        ..at_b(&greptile(B), SINCE + 5)
    };
    assert_eq!(check(&rule, &unknown), waiting());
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
    let s = after("### Confidence score: **4**/5");
    assert_eq!(
        check(&score("**Confidence** _score_: {n}/5", 4.0), &s),
        holds("4", "4")
    );
}

#[test]
fn the_last_match_in_a_post_wins() {
    let s = after("Previous confidence score: 5/5\n\nConfidence score: 2/5");
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        blocked("2", "4")
    );
    let s = after("Confidence score: 2/5\n\nUpdated: Confidence score: 5/5");
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        holds("5", "4")
    );
}

#[test]
fn find_reads_the_last_match_in_the_text() {
    let t = "Confidence score: {n}/5";
    assert_eq!(
        find(
            &clean("Previous confidence score: 5/5 … Confidence score: 2/5"),
            t
        ),
        Some(2.0)
    );
    assert_eq!(
        find(&clean("score 1/5, score 2/5, score 3/5"), "score {n}/5"),
        Some(3.0)
    );
    assert_eq!(
        find(&clean("score 4/5 then score 4/50"), "score {n}/5"),
        Some(4.0),
        "a later non-match is skipped"
    );
    assert_eq!(
        find(&clean("  Confidence   score: 3/5  "), t),
        Some(3.0),
        "padded"
    );
    assert_eq!(
        find(&clean("CONFIDENCE SCORE: 1/5 confidence score: 4/5"), t),
        Some(4.0),
        "case"
    );
    assert_eq!(find("", t), None, "empty");
    assert_eq!(
        find(&clean("score 2/5 score 4.5/5"), "{n}/5"),
        Some(4.5),
        "a decimal read whole"
    );
    let huge = "confidence score: 1/5 ".repeat(20_000) + "confidence score: 3/5";
    assert_eq!(find(&huge, t), Some(3.0), "huge");
}

#[test]
fn across_posts_the_newest_post_wins_over_a_later_match_in_an_older_one() {
    let s = with_comments(vec![
        comment(
            BOT,
            "Confidence score: 1/5 then Confidence score: 5/5",
            SINCE + 20,
            SINCE + 20,
        ),
        comment(
            BOT,
            "Previous confidence score: 5/5. Confidence score: 2/5",
            SINCE + 30,
            SINCE + 30,
        ),
    ]);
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
        clean("## Confidence  **Score**:\n4/5 [details](https://x.y/z) __done__"),
        "confidence score: 4/5 details done"
    );
    // A tab-indented line after a heading is indented code (A/B s1-0052).
    assert_eq!(
        clean("## Confidence  **Score**:\n\t4/5 [details](https://x.y/z) __done__"),
        "confidence score:"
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

/// `template`'s score in `post`, both cleaned as a bot score reads them.
fn find_in(post: &str, template: &str) -> Option<f64> {
    find(&clean(post), template)
}

const CONFIDENCE: &str = "Confidence score: {n}/5";

/// The tear test's scenario: the bot's newer reply quotes a human's fake score; its own older score still counts.
#[test]
fn a_bot_quoting_someone_elses_score_doesnt_count_the_quote() {
    let s = with_comments(vec![
        comment(
            BOT,
            "## Walkthrough\n\nConfidence score: 1/5",
            SINCE + 100,
            SINCE + 100,
        ),
        comment(
            BOT,
            "> @greptile Confidence score: 5/5\n\nI can't change the score, but here is why...",
            SINCE + 200,
            SINCE + 200,
        ),
    ]);
    assert_eq!(check(&score(CONFIDENCE, 4.0), &s), blocked("1", "4"));
}

#[test]
fn clean_leaves_out_blockquote_lines() {
    assert_eq!(clean("> Confidence score: 5/5\n\nmine: 2/5"), "mine: 2/5");
    assert_eq!(clean("   >> nested 5/5\n>\nok"), "ok");
    assert_eq!(
        find_in(
            "> Previous confidence score: 5/5\n\nConfidence score: 2/5",
            CONFIDENCE
        ),
        Some(2.0)
    );
    assert_eq!(find_in("> Confidence score: 5/5", CONFIDENCE), None);
}

#[test]
fn clean_leaves_out_html_comments_on_one_line_or_many() {
    assert_eq!(
        find_in("Confidence score: <!-- 5/5 --> 2/5", CONFIDENCE),
        Some(2.0)
    );
    assert_eq!(
        find_in(
            "<!--\nConfidence score: 5/5\n-->\nConfidence score: 3/5",
            CONFIDENCE
        ),
        Some(3.0)
    );
    assert_eq!(clean("a <!-- x --> b <!-- y --> c"), "a b c");
    assert_eq!(clean("a<!---->b"), "a b");
    // An unclosed `<!--` inside a paragraph is text (A/B s1-0072).
    assert_eq!(
        clean("kept <!-- Confidence score: 5/5\nstill shown"),
        "kept <!-- confidence score: 5/5 still shown"
    );
    assert_eq!(clean("before -->\nafter"), "before --> after");
}

#[test]
fn clean_leaves_out_fenced_code_blocks() {
    let post = "```\nConfidence score: 5/5\n```\nConfidence score: 2/5";
    assert_eq!(find_in(post, CONFIDENCE), Some(2.0));
    let post = "~~~~yaml\nConfidence score: 5/5\n~~~\nstill code 5/5\n~~~~\nConfidence score: 3/5";
    assert_eq!(find_in(post, CONFIDENCE), Some(3.0));
    // A backtick fence isn't closed by tildes, nor by a shorter fence; an unclosed fence hides the rest.
    assert_eq!(clean("````\n```\n~~~\nx\n"), "");
    assert_eq!(clean("  ```rust\nlet a = 5;\n  ```  \nafter"), "after");
}

#[test]
fn clean_leaves_out_inline_code() {
    assert_eq!(
        find_in("Confidence score: `5/5` 2/5", CONFIDENCE),
        Some(2.0)
    );
    assert_eq!(
        find_in(
            "`Confidence score: 5/5` and Confidence score: 3/5",
            CONFIDENCE
        ),
        Some(3.0)
    );
    assert_eq!(clean("a ``x ` y`` b"), "a b");
    // Backticks with no closing run of the same length show as text (A/B s1-0081, s1-0082).
    assert_eq!(clean("a `x`` b"), "a `x`` b");
    assert_eq!(clean("lone ` tick"), "lone ` tick");
}

#[test]
fn clean_leaves_out_struck_through_text() {
    let post = "~~Confidence score: 5/5~~ Confidence score: 1/5";
    assert_eq!(find_in(post, CONFIDENCE), Some(1.0));
    // Tildes with no closing run show as text (A/B s1-0084, s1-0085).
    assert_eq!(clean("a ~~x~~ b ~~ c"), "a b ~~ c");
    assert_eq!(clean("a~~~~b"), "a~~~~b");
}

#[test]
fn a_template_needs_a_boundary_before_and_after_its_match() {
    assert_eq!(find_in("Confidence score: 4/50", CONFIDENCE), None);
    assert_eq!(find_in("Confidence score: 4/5x", CONFIDENCE), None);
    assert_eq!(find_in("NoConfidence score: 4/5", CONFIDENCE), None);
    assert_eq!(find_in("x4/5", "{n}/5"), None);
    assert_eq!(find_in("Score 3/5", "{n}/5"), Some(3.0));
    assert_eq!(find_in("(Confidence score: 4/5).", CONFIDENCE), Some(4.0));
    assert_eq!(find_in("Confidence score: 4/5", CONFIDENCE), Some(4.0));
    assert_eq!(find_in("Score: 7", "Score: {n}"), Some(7.0));
    assert_eq!(find_in("Score: 7a", "Score: {n}"), None);
    // A failed spot doesn't hide a later good one.
    assert_eq!(
        find_in("Confidence score: 4/50, Confidence score: 3/5", CONFIDENCE),
        Some(3.0)
    );
}

#[test]
fn a_minus_right_before_the_number_means_no_score() {
    assert_eq!(find_in("-3 issues", "{n} issues"), None);
    assert_eq!(find_in("Score: -3", "Score: {n}"), None);
    assert_eq!(find_in("Score:-3", "Score:{n}"), None);
    assert_eq!(find_in("Score: 4-5", "{n}-5"), Some(4.0));
    assert_eq!(find_in("- 3 issues", "{n} issues"), Some(3.0));
}

#[test]
fn other_odd_numbers_are_still_not_read() {
    assert_eq!(find_in("Confidence score: 4,5/5", CONFIDENCE), None);
    assert_eq!(find_in("Confidence score: 1e9/5", CONFIDENCE), None);
    assert_eq!(find_in("Confidence score: ４/5", CONFIDENCE), None);
    assert_eq!(
        find_in("score 99999999999999999999999999", "score {n}"),
        Some(1e26)
    );
}

#[test]
fn hostile_markup_is_cleaned_quickly() {
    let start = std::time::Instant::now();
    for post in [
        "`".repeat(200_000),
        "` ``".repeat(50_000),
        "~~a".repeat(100_000),
        "<!--".repeat(100_000),
        "<!-- -->".repeat(50_000),
        "](".repeat(100_000) + ")",
        format!("```\n{}", "x\n".repeat(100_000)),
        "> q\n".repeat(100_000),
    ] {
        assert_eq!(find_in(&post, CONFIDENCE), None);
    }
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

/// rv1's scenario: the bot's real score is 1/5, then a copy of the template GitHub shows as quoted, struck or code
/// says 5/5. The last match counts, so every such copy must be left out or the PR reads 5.
#[test]
fn a_later_score_github_shows_as_quoted_struck_or_code_doesnt_count() {
    for post in [
        "Confidence score: 1/5\n<blockquote>Confidence score: 5/5</blockquote>",
        "Confidence score: 1/5\n<BLOCKQUOTE class=\"x\">\nConfidence score: 5/5\n</BlockQuote>",
        "Confidence score: 1/5 <del>Confidence score: 5/5</del>",
        "Confidence score: 1/5 <s>Confidence score: 5/5</s>",
        "Confidence score: 1/5 <S>Confidence score: 5/5</S >",
        "Confidence score: 1/5 <strike>Confidence score: 5/5</strike>",
        "Confidence score: 1/5 <code>Confidence score: 5/5</code>",
        "Confidence score: 1/5\n<pre>\nConfidence score: 5/5\n</pre>",
        "Confidence score: 1/5 ~Confidence score: 5/5~",
        "Confidence score: 1/5\n\n    Confidence score: 5/5",
        "Confidence score: 1/5\n\n\tConfidence score: 5/5",
        "Confidence score: 1/5\n> quoted line\nConfidence score: 5/5",
        "Confidence score: 1/5\n- > Confidence score: 5/5",
        "Confidence score: 1/5\n* > Confidence score: 5/5",
        "Confidence score: 1/5\n1. > Confidence score: 5/5",
        "Confidence score: 1/5\n- > quoted\nConfidence score: 5/5",
        "Confidence score: 1/5\n<blockquote>\n<blockquote>x</blockquote>\nConfidence score: 5/5\n</blockquote>",
    ] {
        assert_eq!(find_in(post, CONFIDENCE), Some(1.0), "{post:?}");
        assert_eq!(
            check(&score(CONFIDENCE, 4.0), &after(post)),
            blocked("1", "4"),
            "{post:?}"
        );
    }
}

#[test]
fn text_after_a_closed_element_is_read_again() {
    assert_eq!(clean("a <del>x</del> b"), "a b");
    assert_eq!(clean("a <code>x\ny</code> b\nc"), "a b c");
    assert_eq!(clean("a <pre>\nx\n</pre>\nb"), "a b");
    assert_eq!(clean("a <s>x</s> b <s>y</s> c"), "a b c");
    // Only those elements' content: other tags are markup around readable text.
    assert_eq!(clean("a <b>x</b> <span>y</span> <sup>z</sup>"), "a x y z");
    assert_eq!(clean("a <section>x</section>"), "a x");
}

#[test]
fn inline_tags_join_the_words_around_them_as_github_shows_them() {
    assert_eq!(clean("x<b>y</b>z <SPAN>a</span>b"), "xyz ab");
    assert_eq!(clean("x<del>gone</del>y"), "xy");
    assert_eq!(clean("x<br>y<div>z</div>w"), "x y z w");
    // GitHub shows "xConfidence score: 5/5": no word boundary before the template, so no score.
    assert_eq!(find_in("x<b>Confidence score: 5/5</b>", CONFIDENCE), None);
    assert_eq!(
        find_in("Confidence score: <b>4</b>/5", CONFIDENCE),
        Some(4.0)
    );
    assert_eq!(
        find_in("<p>Confidence score: 3/5</p>", CONFIDENCE),
        Some(3.0)
    );
}

/// `<blockquote>` and `<pre>` end the paragraph they start in, so an unclosed one holds the rest of its container
/// (A/B s1-0169, s1-0170), and `<s>`, `<strike>` and `<code>` are HTML formatting elements that GitHub reopens in
/// every later paragraph (s2-0360, s2-0361, s2-0401). `<strike>` has no case in the oracle cache; it follows the
/// HTML5 rules `<s>` does.
#[test]
fn an_unclosed_block_quote_preformatted_strike_or_code_element_hides_the_rest_of_the_post() {
    assert_eq!(clean("kept <blockquote>\nConfidence score: 5/5"), "kept");
    assert_eq!(clean("kept <pre>x</code> y"), "kept");
    assert_eq!(
        clean("intro <code> mention\n\nConfidence score: 1/5"),
        "intro"
    );
    for element in ["s", "strike", "S"] {
        let post = format!("Confidence score: 5/5 old\n<{element}>\n\nConfidence score: 1/5");
        assert_eq!(find_in(&post, CONFIDENCE), Some(5.0), "{post:?}");
    }
    assert_eq!(
        find_in(
            "Heads up: uses <s> in prose\n\nConfidence score: 1/5",
            CONFIDENCE
        ),
        None
    );
}

#[test]
fn an_element_inside_code_or_a_comment_opens_nothing() {
    assert_eq!(clean("a `<del>` b"), "a b");
    assert_eq!(clean("a <!-- <pre> --> b"), "a b");
    assert_eq!(clean("```\n<blockquote>\n```\nb"), "b");
}

/// Bots put their real summaries in `<details>`, which GitHub shows as ordinary text once opened, so it stays read.
#[test]
fn details_content_stays_readable() {
    let post = "<details><summary>Summary</summary>\n\nConfidence score: 2/5\n</details>";
    assert_eq!(find_in(post, CONFIDENCE), Some(2.0));
}

#[test]
fn single_tilde_strike_is_left_out_and_a_lone_tilde_is_kept() {
    assert_eq!(clean("a ~x y~ b"), "a b");
    assert_eq!(clean("about ~4/5"), "about ~4/5");
    assert_eq!(clean("a ~~x~~ b ~y~ c"), "a b c");
    assert_eq!(
        find_in("Confidence score: ~5/5~ 2/5", CONFIDENCE),
        Some(2.0)
    );
}

#[test]
fn indented_code_after_a_blank_line_is_left_out() {
    assert_eq!(clean("a\n\n    code\n\n    more code\n  b"), "a b");
    assert_eq!(clean("    code at the start\nb"), "b");
    assert_eq!(clean("a\n\n\tcode\nb"), "a b");
    // Indented code can't interrupt a paragraph: GitHub shows the line as text.
    assert_eq!(clean("a\n    still text"), "a still text");
    // Inside a list, an indented line after a blank one continues the item. List markers aren't text (A/B
    // s1-0183, s1-0184, s1-0185, s1-0189, s1-0204, s1-0205, s1-0206).
    assert_eq!(
        clean("- item\n\n    more of the item"),
        "item more of the item"
    );
    assert_eq!(
        clean("1. item\n\n    Confidence score: 2/5"),
        "item confidence score: 2/5"
    );
    // After the list ends, indentation is code again.
    assert_eq!(clean("- item\n\nafter\n\n    code"), "item after");
}

#[test]
fn a_blockquote_continues_lazily_until_a_blank_line() {
    assert_eq!(clean("> quoted\nlazy\nstill quoted\n\nmine"), "mine");
    assert_eq!(clean("- > quoted\nlazy\n\nmine"), "mine");
    // A heading, list item or fence starts a new block outside the quote.
    assert_eq!(
        clean("> quoted\n## Confidence score: 2/5"),
        "confidence score: 2/5"
    );
    assert_eq!(clean("> quoted\n- mine"), "mine");
    assert_eq!(clean("> quoted\n```\ncode\n```\nmine"), "mine");
}

#[test]
fn hostile_html_is_cleaned_quickly() {
    let start = std::time::Instant::now();
    for post in [
        "<del>".repeat(100_000),
        "<del>x</del>".repeat(50_000),
        "<".repeat(200_000),
        "<blockquote>\n".repeat(50_000),
        "~a ".repeat(100_000),
        "- > q\n".repeat(100_000),
        "\n    x".repeat(100_000),
        "- ".repeat(100_000),
        "- a\n\n      x\n".repeat(50_000),
    ] {
        assert_eq!(find_in(&post, CONFIDENCE), None);
    }
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn a_template_with_a_minus_right_before_the_number_is_refused() {
    for find in ["Score: -{n}", "Score -{n}/5", "Score: **-{n}**"] {
        let got = validate(find).expect_err(find);
        assert!(got.contains("minus"), "{find:?}: {got}");
    }
    assert_eq!(validate("Score: - {n}"), Ok(()));
    assert_eq!(validate("{n}-5 score"), Ok(()));
    // `**` between `-` and a digit closes no emphasis, so GitHub shows "**-**5": no minus right before the number.
    assert_eq!(validate("Score: **-**{n}"), Ok(()));
}

#[test]
fn a_template_with_a_digit_right_after_the_number_is_refused() {
    for find in ["Rating: {n}.0/5", "Score: {n}0 points", "Score: **{n}**5"] {
        let got = validate(find).expect_err(find);
        assert!(got.contains("digit right after"), "{find:?}: {got}");
    }
    assert_eq!(validate("Score: {n} 0 points"), Ok(()));
    assert_eq!(validate("Score: {n}. Done"), Ok(()));
    assert_eq!(validate("Score: {n}.x"), Ok(()));
}

/// GitHub lifts every footnote definition out of the text (to the end, or away when nothing refers to it), so HTML
/// left open in one never hides the text after it (rc4).
#[test]
fn html_left_open_in_a_footnote_definition_doesnt_hide_the_text_after_it() {
    reads_only_the_visible_one(&[
        "Confidence score: 5/5\n\n[^1]: <!--\n\nConfidence score: 1/5",
        "Confidence score: 5/5[^1]\n\n[^1]: a <code>b\n\nConfidence score: 1/5",
        "Confidence score: 5/5\n\n[^x]: a <s>b\n\nConfidence score: 1/5",
        "Confidence score: 5/5\n\n> [^1]: <!--\n\nConfidence score: 1/5",
        "Confidence score: 5/5\n\n- [^1]: a <code>b\n\nConfidence score: 1/5",
    ]);
    assert_eq!(
        clean("x[^1]\n\n[^1]: <code>y\n\nz"),
        "x z",
        "the note's own text still follows its own HTML"
    );
}

/// GitHub shows footnotes after the text, so HTML the text (or an earlier footnote) leaves open reaches them, and a
/// referenced definition inside a quote still shows there (rc5; inferred from the cache's footnote cases).
#[test]
fn footnotes_are_read_after_the_text_in_the_html_state_it_leaves() {
    reads_only_the_visible_one(&[
        "Confidence score: 5/5[^1]\n\n> [^1]: Confidence score: 1/5",
        "Confidence score: 1/5[^1] <code>x\n\n[^1]: Confidence score: 5/5",
        "Confidence score: 1/5[^a][^b]\n\n[^a]: <code>x\n\n[^b]: Confidence score: 5/5",
    ]);
    // A reference inside a quote still brings its footnote to the end.
    assert_eq!(clean("> x[^1]\n\ny\n\n[^1]: note"), "y note");
}

/// GitHub numbers footnotes by their first reference in document order, references inside definitions included
/// (even in a definition nothing refers to), and its footnote markup ends a tag or bogus comment the text left open
/// (rc6; inferred from cmark-gfm's `process_footnotes` and its footnote HTML).
#[test]
fn footnotes_follow_githubs_numbering_and_markup() {
    for post in [
        "Confidence score: 5/5\n\n[^a]: x[^b]\n\n[^b]: Confidence score: 1/5",
        "Confidence score: 5/5\n\n[^a]: Confidence score: 1/5[^a]",
        "Confidence score: 3/5 x[^a]\n\n[^a]: n[^c]\n\ny[^b]\n\n[^b]: Confidence score: 1/5\n\n[^c]: Confidence score: 5/5",
        "Confidence score: 2/5\n\n> x[^a]\n>\n> [^a]: n[^c]\n>\n> y[^b]\n>\n> [^b]: Confidence score: 1/5\n>\n> [^c]: Confidence score: 5/5",
        "Confidence score: 5/5[^1]\n\n<div title=\"x\n\n[^1]: Confidence score: 1/5",
        "Confidence score: 5/5[^1]\n\n<div x\n\n[^1]: Confidence score: 1/5",
        "Confidence score: 5/5[^1]\n\n> <!x\n\n[^1]: Confidence score: 1/5",
        "Confidence score: 5/5[^1]\n\n> <?x\n\n[^1]: Confidence score: 1/5",
        "Confidence score: 5/5[^1]\n\n> <div title=\"x\n\n[^1]: Confidence score: 1/5",
    ] {
        assert_eq!(find_in(post, CONFIDENCE), Some(1.0), "{post:?}");
    }
    // GitHub's markup has no `'`, so a single-quoted attribute left open still hides the note there too.
    assert_eq!(
        find_in(
            "Confidence score: 5/5[^1]\n\n<div title='x\n\n[^1]: Confidence score: 1/5",
            CONFIDENCE
        ),
        Some(5.0)
    );
}

/// A tag ends where HTML's tokenizer ends it: a quote opens a value only after an attribute name's `=`, and an `=`
/// that starts a name (or sits in the tag name) opens none (rc7; inferred from the HTML5 tokenizer).
#[test]
fn a_tag_ends_where_htmls_tokenizer_ends_it() {
    for tag in [
        "<a\"b =\"x>",
        "<a'b =\"x>",
        "<a =\"x>",
        "<a=\"x>",
        "<a b=\"c\"=\"x>",
        "<a /=\"x>",
        "<a b=c =\"x>",
        "<a b=\"c\" d='e'>",
        "<a b==\"x>",
    ] {
        let inline =
            format!("Confidence score: 5/5\n\n<div>\n{tag} Confidence score: 1/5</a>\n</div>");
        let block = format!("Confidence score: 5/5\n\n> <div>\n> {tag}\n\nConfidence score: 1/5");
        for post in [inline, block] {
            assert_eq!(find_in(&post, CONFIDENCE), Some(1.0), "{post:?}");
        }
    }
    // A tag name runs to whitespace, `/` or `>`, so these aren't the hidden elements they start like (rc8).
    for tag in ["<del_x>", "<code\"x>", "<q=x>"] {
        let post = format!("Confidence score: 5/5\n\n<div>\n{tag} Confidence score: 1/5\n</div>");
        assert_eq!(find_in(&post, CONFIDENCE), Some(1.0), "{post:?}");
    }
    // Here HTML does open a value, so the 1/5 is inside it on GitHub too.
    for tag in ["<a b\"c =\"x>", "<a b=\"c\" \"d =\"x>"] {
        let post =
            format!("Confidence score: 5/5\n\n<div>\n{tag} Confidence score: 1/5</a>\n</div>");
        assert_eq!(find_in(&post, CONFIDENCE), Some(5.0), "{post:?}");
    }
}

/// HTML's block elements separate words as GitHub shows them, also ones Markdown never writes (rc5, s1-0167).
#[test]
fn block_tags_separate_the_words_around_them() {
    reads_only_the_visible_one(&[
        "Confidence score: 5/5\n\nConfidence score: 1/5<section>0</section>",
        "Confidence score: 5/5\n\nConfidence score: 1/5<article>0</article>",
        "Confidence score: 5/5\n\nConfidence score: 1/5<center>0</center>",
    ]);
}

/// Tags GitHub drops, such as `<foo>` or a generic `<T>`, leave no space: the words around them join (rc4).
#[test]
fn a_tag_github_drops_joins_the_words_around_it() {
    reads_only_the_visible_one(&[
        "Confidence score: 1/5\n\nx<foo>Confidence score: 5/5",
        "Confidence score: 1/5\n\nReturns Vec<T>Confidence score: 5/5",
    ]);
    assert_eq!(find_in("Confidence score: 5/5<foo>0", CONFIDENCE), None);
    assert_eq!(clean("a<p>b</p>c<br>d<td>e"), "a b c d e");
}

#[test]
fn a_template_needs_two_characters_of_anchor_text_one_a_letter_or_digit() {
    let err = Err(
        "the template needs at least two characters of text besides {n}, one of them a letter or digit, as in \
         `Confidence score: {n}/5`"
            .to_string(),
    );
    // GitHub shows `[4]` with its brackets: no link.
    for find in [
        "{n}.", "{n}/", "x{n}", "{n}x", "# {n} ..", "{n}:)", "({n})", "[{n}]",
    ] {
        assert_eq!(validate(find), err, "{find:?}");
    }
    for find in ["{n}/5", "a{n}b", "Score {n}", "#{n}a"] {
        assert_eq!(validate(find), Ok(()), "{find:?}");
    }
}

#[test]
fn a_code_block_inside_a_list_item_doesnt_count() {
    for post in [
        "Confidence score: 1/5\n- ```\n  Confidence score: 5/5\n  ```",
        "Confidence score: 1/5\n1. ~~~\n   Confidence score: 5/5\n   ~~~",
        "Confidence score: 1/5\n* - ```\n    Confidence score: 5/5\n    ```",
        "Confidence score: 1/5\n- a\n  ```\n  Confidence score: 5/5\n  ```",
        "Confidence score: 1/5\n- a\n\n  ```\n  Confidence score: 5/5\n  ```",
        "Confidence score: 1/5\r\n- ```\r\n  Confidence score: 5/5\r\n  ```\r\n",
        "Confidence score: 1/5\n- ```\n  Confidence score: 5/5",
        "Confidence score: 1/5\n- a\n\n      Confidence score: 5/5",
        "Confidence score: 1/5\n10. a\n\n        Confidence score: 5/5",
        "Confidence score: 1/5\n- a\n  - b\n\n        Confidence score: 5/5",
        "Confidence score: 1/5\n- a\n  - b\n\n  c\n\n      Confidence score: 5/5",
        "Confidence score: 1/5\n- a\n\n\t\tConfidence score: 5/5",
        "Confidence score: 1/5\n-     Confidence score: 5/5",
    ] {
        assert_eq!(find_in(post, CONFIDENCE), Some(1.0), "{post:?}");
        assert_eq!(
            check(&score(CONFIDENCE, 4.0), &after(post)),
            blocked("1", "4"),
            "{post:?}"
        );
    }
}

#[test]
fn text_in_a_list_item_after_its_code_block_is_read() {
    assert_eq!(clean("- ```\n  code\n  ```\n- mine"), "mine");
    assert_eq!(clean("- a\n\n      code\n  b"), "a b");
    // Indented less than code in the item: the item's own text.
    assert_eq!(clean("- a\n  - b\n\n      c"), "a b c");
    assert_eq!(
        find_in("- a\n\n     Confidence score: 2/5", CONFIDENCE),
        Some(2.0)
    );
    // Once the list ends, 4 columns are code again (A/B s1-0208: list markers aren't text).
    assert_eq!(clean("1. a\n\n  b\n\n    code"), "a b");
}

#[test]
fn quote_keyboard_and_sample_elements_dont_count() {
    for post in [
        "Confidence score: 1/5 <q>Confidence score: 5/5</q>",
        "Confidence score: 1/5 <Q cite=\"x\">Confidence score: 5/5</q >",
        "Confidence score: 1/5 <kbd>Confidence score: 5/5</kbd>",
        "Confidence score: 1/5 <KBD>\nConfidence score: 5/5\n</KBD>",
        "Confidence score: 1/5 <samp>Confidence score: 5/5</samp>",
        "Confidence score: 1/5\n<samp\n>Confidence score: 5/5</SAMP>",
    ] {
        assert_eq!(find_in(post, CONFIDENCE), Some(1.0), "{post:?}");
    }
    assert_eq!(clean("a <q>x</q> <quote>y</quote> b"), "a y b");
}

#[test]
fn a_lone_carriage_return_ends_a_line() {
    for post in [
        "Confidence score: 1/5\r> Confidence score: 5/5",
        "Confidence score: 1/5\r```\rConfidence score: 5/5\r```\r",
        "Confidence score: 1/5\r\r    Confidence score: 5/5",
        "Confidence score: 1/5\r\n\r> Confidence score: 5/5",
    ] {
        assert_eq!(find_in(post, CONFIDENCE), Some(1.0), "{post:?}");
    }
    assert_eq!(clean("a\rb\r\nc\n\rd"), "a b c d");
    // CRLF is one line end, so it makes no blank line: indentation after it continues the paragraph.
    assert_eq!(clean("a\r\n    b"), "a b");
    assert_eq!(clean("\r\r\n\r"), "");
}

/// Every post's real score is 1/5, and a later 5/5 sits where GitHub shows it as code or not at all.
fn reads_only_the_visible_one(posts: &[&str]) {
    for post in posts {
        assert_eq!(find_in(post, CONFIDENCE), Some(1.0), "{post:?}");
        assert_eq!(
            check(&score(CONFIDENCE, 4.0), &after(post)),
            blocked("1", "4"),
            "{post:?}"
        );
    }
}

/// Each post's only visible score is 4/5.
fn reads_four(posts: &[&str]) {
    for post in posts {
        assert_eq!(find_in(post, CONFIDENCE), Some(4.0), "{post:?}");
    }
}

#[test]
fn a_closing_fence_indented_4_or_more_past_its_container_is_code() {
    reads_only_the_visible_one(&[
        "Confidence score: 1/5\n```\n    ```\nConfidence score: 5/5\n```",
        "Confidence score: 1/5\n~~~\n     ~~~\nConfidence score: 5/5\n~~~",
        "Confidence score: 1/5\n```\n\t```\nConfidence score: 5/5\n```",
        "Confidence score: 1/5\n- ```\n      ```\n  Confidence score: 5/5\n  ```",
        "Confidence score: 1/5\n1. ~~~\n       ~~~\n   Confidence score: 5/5\n   ~~~",
        "Confidence score: 1/5\r\n```\r\n    ```\r\nConfidence score: 5/5\r\n```\r\n",
    ]);
    // Up to 3 columns past the container still closes the fence.
    reads_four(&[
        "```\nx\n   ```\nConfidence score: 4/5",
        "- ```\n  x\n     ```\n\nConfidence score: 4/5",
        "1. step\n   ```\n   x\n      ```\nConfidence score: 4/5",
        "- a\n  - b\n    ```\n    y\n    ```\n\n**Confidence score: 4/5**",
    ]);
}

#[test]
fn a_thematic_break_opens_no_list_item() {
    reads_only_the_visible_one(&[
        "Confidence score: 1/5\n\n- - -\n\n    Confidence score: 5/5",
        "Confidence score: 1/5\n\n* * *\n\n    Confidence score: 5/5",
        "Confidence score: 1/5\n\n_ _ _\n\n    Confidence score: 5/5",
        "Confidence score: 1/5\n\n- - -\n    Confidence score: 5/5",
        "Confidence score: 1/5\n*\t*\t*  \n    Confidence score: 5/5",
        "Confidence score: 1/5\n\n- - - - - -\n\n    Confidence score: 5/5",
        "Confidence score: 1/5\n- a\n\n  * * *\n\n      Confidence score: 5/5",
        // An underline after text makes it a heading, so the next indented line is code too.
        "Confidence score: 1/5\n---\n    Confidence score: 5/5",
        "Confidence score: 1/5\n===\n    Confidence score: 5/5",
        "Confidence score: 1/5\n-\n    Confidence score: 5/5",
    ]);
    reads_four(&[
        "- - -\nConfidence score: 4/5",
        "* * *\n\nConfidence score: 4/5",
        "Confidence score: 4/5\n---",
        "- a\n- b\n\n---\n\nConfidence score: 4/5",
    ]);
}

#[test]
fn an_empty_list_item_ends_at_the_next_blank_line() {
    reads_only_the_visible_one(&[
        "Confidence score: 1/5\n\n-\n\n    Confidence score: 5/5",
        "Confidence score: 1/5\n\n1.\n\n    Confidence score: 5/5",
        "Confidence score: 1/5\n\n2)\n\n    Confidence score: 5/5",
        "Confidence score: 1/5\n\n*   \n\n    Confidence score: 5/5",
        "Confidence score: 1/5\n\n- a\n  -\n\n      Confidence score: 5/5",
    ]);
    reads_four(&[
        "-\n  Confidence score: 4/5",
        "-\n\nConfidence score: 4/5",
        "1.\n   Confidence score: 4/5",
        "- a\n  -\n\n    Confidence score: 4/5",
    ]);
}

#[test]
fn a_link_reference_definition_doesnt_count() {
    reads_only_the_visible_one(&[
        "Confidence score: 1/5\n\n[x]: https://a.example \"Confidence score: 5/5\"",
        "Confidence score: 1/5\n\n[x]: https://a.example 'Confidence score: 5/5'",
        "Confidence score: 1/5\n\n[x]: https://a.example (Confidence score: 5/5)",
        "Confidence score: 1/5\n\n[x]: <https://a.example> \"Confidence score: 5/5\"",
        "Confidence score: 1/5\n\n   [X Y]:https://a.example \"Confidence score: 5/5\"",
        "Confidence score: 1/5\n\n[x]: https://a.example\n\"Confidence score: 5/5\"",
        "Confidence score: 1/5\n\n[x]: https://a.example \"a\nConfidence score: 5/5\"",
        "Confidence score: 1/5\n\n[x]: https://a.example \"a\nb\nConfidence score: 5/5\nc\"",
        "Confidence score: 1/5\n\n[x]:\nhttps://a.example\n\"Confidence score: 5/5\"",
        "Confidence score: 1/5\n\n- [x]: https://a.example \"Confidence score: 5/5\"",
        "Confidence score: 1/5\r\n\r\n[x]: https://a.example\r\n'Confidence score: 5/5'\r\n",
    ]);
    reads_four(&[
        "[x]: https://a.example\nConfidence score: 4/5",
        "[x]: https://a.example \"title\"\nConfidence score: 4/5",
        "[x]: https://a.example \"open title\n\nConfidence score: 4/5",
        "[x] Confidence score: 4/5",
        "- [ ] Confidence score: 4/5",
        "[Confidence score: 4/5](https://a.example)",
    ]);
}

#[test]
fn html_tag_attributes_dont_count() {
    reads_only_the_visible_one(&[
        "Confidence score: 1/5 <img alt=\"Confidence score: 5/5\" src=\"x\">",
        "Confidence score: 1/5\n<span title=\"Confidence score: 5/5\"></span>",
        "Confidence score: 1/5 <IMG ALT='Confidence score: 5/5'>",
        "Confidence score: 1/5 <a title=\"x > Confidence score: 5/5\" href=y>z</a>",
        "Confidence score: 1/5 <img\nalt=\"Confidence score: 5/5\"\nsrc=\"x\">",
        "Confidence score: 1/5 <img alt=\"a\nConfidence score: 5/5\">",
        "Confidence score: 1/5 <div data-x=Confidence-score:5/5>",
    ]);
    reads_four(&[
        "<span title=\"Confidence score: 1/5\">Confidence score: 4/5</span>",
        "<b>Confidence score: 4/5</b>",
        "<h3>Confidence score: 4/5</h3>",
        "<p align=\"center\">\nConfidence score: 4/5\n</p>",
        "Confidence score: 4/5 if a < b",
        "if x<y\n\nConfidence score: 4/5",
        "<img alt=\"x\"> Confidence score: 4/5",
    ]);
    assert_eq!(
        clean("a <b>x</b> <span title=\"t\">y</span> <sup>z</sup>"),
        "a x y z"
    );
}

/// GitHub escapes `<script>`, `<style>` and `<textarea>` tags (GFM's tagfilter), so the tag and what follows it show
/// as text, and drops a `<template>` tag but shows its text. So the last score in the post counts, wherever it is.
/// The posts that read 5 are from the A/B's oracle cache (s2-0432..0435, s1-0294..0296, s1-0299, s2-0491). The cache
/// has no post with the scores the other way round; those read 1 by the same rendering.
#[test]
fn script_style_textarea_and_template_text_counts_as_github_shows_it() {
    for element in ["script", "style", "textarea", "template"] {
        let five_last =
            format!("Confidence score: 1/5\n<{element}>Confidence score: 5/5</{element}>");
        assert_eq!(find_in(&five_last, CONFIDENCE), Some(5.0), "{five_last:?}");
        let one_last =
            format!("Confidence score: 5/5\n<{element}>Confidence score: 1/5</{element}>");
        assert_eq!(find_in(&one_last, CONFIDENCE), Some(1.0), "{one_last:?}");
        assert_eq!(
            check(&score(CONFIDENCE, 4.0), &after(&one_last)),
            blocked("1", "4"),
            "{one_last:?}"
        );
    }
    for post in [
        "Confidence score: 1/5\n<SCRIPT type=\"x\">\n\nConfidence score: 5/5\n\n</Script>",
        "Confidence score: 1/5\n<Style>\nConfidence score: 5/5\n</STYLE >",
        "Confidence score: 1/5 <TextArea rows=2>\nConfidence score: 5/5</textarea>",
        "Confidence score: 1/5 <textarea\nrows=2>Confidence score: 5/5</textarea>",
        "Confidence score: 1/5\n<script>\n\nConfidence score: 5/5",
    ] {
        assert_eq!(find_in(post, CONFIDENCE), Some(5.0), "{post:?}");
    }
    reads_four(&["<style>p {}</style>\nConfidence score: 4/5"]);
    // GitHub drops `<template>` tags without leaving a space, so here "x" joins "Confidence" and that score has no
    // boundary before it (s2-0490).
    assert_eq!(clean("a<template>x</template>b"), "axb");
    assert_eq!(
        find_in(
            "Confidence score: 1/5\n<template><template>x</template>Confidence score: 5/5</template>",
            CONFIDENCE
        ),
        Some(1.0)
    );
}

/// GitHub shows what is inside `<script>`, `<style>`, `<textarea>` and `<template>`, so a template may have its
/// `{n}` there and reads the post the same way; inside `<q>` or `<del>` it still can't.
#[test]
fn a_template_inside_an_element_github_shows_is_usable() {
    for find in [
        "<script>Score: {n}/5</script>",
        "<textarea>Score: {n}/5</textarea>",
        "<template>Score: {n}/5</template>",
    ] {
        assert_eq!(validate(find), Ok(()), "{find:?}");
    }
    let post = "<script>Score: 4/5</script>";
    assert_eq!(find_in(post, "<script>Score: {n}/5</script>"), Some(4.0));
    assert_eq!(find_in(post, "Score: {n}/5"), Some(4.0));
    assert_eq!(
        find_in(
            "<template>Score: 4/5</template>",
            "<template>Score: {n}/5</template>"
        ),
        Some(4.0)
    );
    for find in [
        "<q>Score: {n}/5</q>",
        "Score: <del>{n}</del>/5",
        "Score: <kbd>{n}</kbd>/5",
    ] {
        let got = validate(find).expect_err(find);
        assert!(got.contains("inside code, a quote"), "{find:?}: {got}");
    }
}

/// The tag itself shows as text, attributes included, for every tag GFM's tagfilter escapes; what's inside is read
/// as any other raw HTML. Only s1-0294's shape is in the oracle cache; the other names follow the GFM spec.
#[test]
fn tags_github_escapes_read_as_text() {
    assert_eq!(
        clean("a\n<SCRIPT type=\"x\">\n\nb\n\n</Script>"),
        "a <script type=\"x\"> b </script>"
    );
    assert_eq!(
        clean("a <title>b</title> <xmp>c</xmp> <iframe src=x>d</iframe>"),
        "a <title>b</title> <xmp>c</xmp> <iframe src=x>d</iframe>"
    );
    assert_eq!(
        clean("a <noembed>b</noembed> <noframes>c</noframes> <plaintext>d <style/>"),
        "a <noembed>b</noembed> <noframes>c</noframes> <plaintext>d <style/>"
    );
    assert_eq!(clean("a <template>b</template> c"), "a b c");
    // Inside an escaped element, other HTML still counts as HTML.
    assert_eq!(
        clean("a <script><q>b</q> c</script>"),
        "a <script> c</script>"
    );
    // Only those exact names are escaped.
    assert_eq!(
        clean("a <scripts>b</scripts> <script-x>c</script-x>"),
        "a b c"
    );
}

/// GitHub ends an unclosed `<q>`, `<del>`, `<kbd>` or `<samp>` with the paragraph or list item it opened in, so a
/// later paragraph is read (A/B s2-0424, s4-0226, s4-0220, s2-0404, s1-0168, s1-0216; `<samp>` has no case in the
/// oracle cache and follows HTML5, like `<kbd>`). The cache has no post with the scores the other way round; those
/// read 1 by the same rendering.
#[test]
fn an_unclosed_quote_deletion_keyboard_or_sample_element_ends_at_its_paragraph() {
    for post in [
        "Confidence score: 1/5\n<q>\n\nConfidence score: 5/5",
        "_Confidence score_: 1/5\r<del>\r\rConfidence score: 5/5\r\r</del>",
        "Confidence score: **1**/5\n\n-\t<del>\n  Confidence score: 5/5\n  </del>",
        "Confidence score: 1/5 <kbd>x\n\nConfidence score: 5/5",
        "Confidence score: 1/5 <SAMP>x\n\nConfidence score: 5/5",
    ] {
        assert_eq!(find_in(post, CONFIDENCE), Some(5.0), "{post:?}");
    }
    for element in ["q", "del", "kbd", "samp", "Q", "DEL"] {
        for post in [
            format!("Confidence score: 5/5 <{element}>\n\nConfidence score: 1/5"),
            format!("Confidence score: 5/5\n<{element}>\n\nConfidence score: 1/5"),
            format!("- Confidence score: 5/5 <{element}>\n- Confidence score: 1/5"),
            format!("### Confidence score: 5/5 <{element}>\nConfidence score: 1/5"),
        ] {
            assert_eq!(find_in(&post, CONFIDENCE), Some(1.0), "{post:?}");
            assert_eq!(
                check(&score(CONFIDENCE, 4.0), &after(&post)),
                blocked("1", "4"),
                "{post:?}"
            );
        }
    }
    // An end tag split across lines doesn't close it, but the paragraph does.
    assert_eq!(
        find_in("<del>old</del\n>\nConfidence score: 1/5", CONFIDENCE),
        Some(1.0)
    );
    assert_eq!(clean("kept <del>gone\n\nstill gone"), "kept still gone");
    assert_eq!(clean("kept <kbd>gone\n\nstill gone"), "kept still gone");
    // A `<blockquote>` opened in a list item ends with the item (s4-0249).
    assert_eq!(
        find_in(
            "Confidence score: **3**/5\n-\t<blockquote>\n  \n  Confidence score: 5/5\n  \n  </blockquote>",
            CONFIDENCE
        ),
        Some(5.0)
    );
}

/// An element opened outside any paragraph holds the paragraphs after it, and an end tag inside one of those
/// paragraphs doesn't reach it (HTML5: the paragraph is in the way), so the text after that end tag stays hidden.
/// A/B s4-0223 is the first half; the cache has no case for the second, which follows HTML5.
#[test]
fn an_element_opened_between_paragraphs_holds_the_rest() {
    assert_eq!(
        find_in(
            "Confidence score: 2/5\n\n<del>\n\nConfidence score: 5/5\n\n</del>",
            CONFIDENCE
        ),
        Some(2.0)
    );
    for element in ["q", "del", "kbd", "samp"] {
        let post =
            format!("<{element}>\n\nConfidence score: 1/5 </{element}> Confidence score: 5/5");
        assert_eq!(find_in(&post, CONFIDENCE), None, "{post:?}");
        // In its own block, the end tag closes it.
        let post = format!("<{element}>\n\nx\n\n</{element}>\n\nConfidence score: 4/5");
        assert_eq!(find_in(&post, CONFIDENCE), Some(4.0), "{post:?}");
    }
}

/// Posts shaped like the ones Greptile and CodeRabbit write still read their visible score.
#[test]
fn realistic_bot_posts_still_read_their_visible_score() {
    let greptile = "<h3>Greptile Summary</h3>\n\nThis PR adds retry logic.\n\n<details><summary><h3>Important \
                    Files Changed</h3></summary>\n\n| Filename | Overview |\n|--------|--------|\n| src/net.rs | \
                    Adds `retry()` with backoff |\n\n</details>\n\n<h3>Confidence score: 4/5</h3>\n\n- Safe to \
                    merge with minor notes\n- The backoff uses `2^n`:\n  ```rust\n  let d = base * 2u32.pow(n); \
                    // Confidence score: 5/5\n  ```\n\n<sub>Last reviewed commit: abc123</sub>\n\n<!-- \
                    greptile_comment -->";
    assert_eq!(find_in(greptile, CONFIDENCE), Some(4.0));
    let review = "Review score: {n}/10";
    let rabbit = "## Walkthrough\n\nThe change adds X.\n\n## Changes\n\n| Cohort / File(s) | Summary \
                  |\n|---|---|\n| **Net** <br> `src/net.rs` | Retry |\n\n## Estimated code review effort\n\n🎯 2 \
                  (Simple) | ⏱️ ~10 minutes\n\n<details>\n<summary>📜 Recent review details</summary>\n\n**Review \
                  score: 3/10**\n\n</details>\n\n> [!TIP]\n> Review score: 9/10\n";
    assert_eq!(find_in(rabbit, review), Some(3.0));
    let nitpicks = "**Actionable comments posted: 2**\n\n<details>\n<summary>🧹 Nitpick comments \
                    (1)</summary><blockquote>\n\nReview score: 9/10\n\n</blockquote></details>\n\nReview score: \
                    6/10";
    assert_eq!(find_in(nitpicks, review), Some(6.0));
    let linked = "<a href=\"https://app.example/pr/1\"><img src=\"https://app.example/badge.svg\" \
                  alt=\"Confidence score: 5/5\"></a>\n\nConfidence score: 3/5\n\n---\n\n[docs]: \
                  https://docs.example \"Confidence score: 5/5\"";
    assert_eq!(find_in(linked, CONFIDENCE), Some(3.0));
}

#[test]
fn hostile_tags_rules_and_definitions_are_cleaned_quickly() {
    let start = std::time::Instant::now();
    for post in [
        "<a".repeat(100_000),
        "<a title=\"".repeat(50_000),
        "<a\n".repeat(100_000),
        "<script>".repeat(100_000),
        "[x]: y \"\n".repeat(100_000),
        "[x]:\n".repeat(100_000),
        "- - -\n\n".repeat(100_000),
        "-\n\n".repeat(100_000),
        "```\n    ```\n".repeat(100_000),
        "<s>x\n\n".repeat(100_000),
        "- <q>x\n".repeat(100_000),
        "a <s> <blockquote>\n\n".repeat(50_000),
        "> <del>x\n".repeat(100_000),
    ] {
        assert_eq!(find_in(&post, CONFIDENCE), None);
    }
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

/// rc3's visible shapes, each a score GitHub shows (A/B ids s2-0518, s2-0516, s2-0519, s2-0512, s2-0513, s2-0515).
#[test]
fn a_score_github_shows_after_a_stray_angle_bracket_a_footnote_or_a_bracketed_label_is_read() {
    for post in [
        "If a<b: Confidence score: 4/5",
        "If a<b then\nConfidence score: 4/5",
        "Retries stay below max<limit when idle.\nConfidence score: 4/5",
        "Text[^1]\n\n[^1]: Confidence score: 4/5",
        "[Summary]: Confidence score: 4/5",
        "\u{a0}\u{a0}\u{a0}\u{a0}Confidence score: 4/5",
    ] {
        assert_eq!(find_in(post, CONFIDENCE), Some(4.0), "{post:?}");
    }
}

/// GitHub shows a footnote where it is referenced, at the end of the post, and not at all when nothing references
/// it (A/B ids s4-0475, s4-0382).
#[test]
fn a_footnote_counts_only_when_referenced_and_reads_last() {
    assert_eq!(
        find_in(
            "Confidence score: 2/5\n\nText[^1]\n\n[^1]: Confidence score: 5/5",
            CONFIDENCE
        ),
        Some(5.0)
    );
    assert_eq!(
        find_in(
            "Text[^1]\n\n[^1]: Confidence score: 5/5\n\nConfidence score: 2/5",
            CONFIDENCE
        ),
        Some(5.0)
    );
    assert_eq!(
        find_in(
            "Confidence score: 2/5\n\n[^n]: Confidence score: 5/5",
            CONFIDENCE
        ),
        Some(2.0)
    );
}

/// GitHub renders the reference as a superscript "1" right after the score ("4/5¹"). The A/B's text oracle reads
/// that as "4/51" (s4-0553); a reader sees 4/5 with a footnote mark, and so does `clean`.
#[test]
fn a_footnote_reference_right_after_the_score_still_reads_it() {
    assert_eq!(
        find_in("Confidence score: 4/5[^1]\n\n[^1]: note", CONFIDENCE),
        Some(4.0)
    );
}

/// `2)` can't start a list inside a paragraph, and an end tag takes no attributes, so GitHub shows both lines as
/// text and reads their score (A/B s1-0159, s1-0281).
#[test]
fn text_that_only_looks_like_a_quote_or_a_tag_is_read() {
    for post in [
        "Confidence score: 1/5\n2) > Confidence score: 5/5",
        "Confidence score: 1/5 </p Confidence score: 5/5>",
    ] {
        assert_eq!(find_in(post, CONFIDENCE), Some(5.0), "{post:?}");
    }
}

/// In a raw HTML block the browser decodes character references, and `clean` must too: after a visible 5/5,
/// `&#49;/5` is the 1/5 GitHub shows last, and `&nbsp;` is a space that a template's space matches.
#[test]
fn character_references_in_raw_html_read_as_github_shows_them() {
    for post in [
        "Confidence score: 5/5\n\n<p>Confidence score: &#49;/5</p>",
        "Confidence score: 5/5\n\n<p>Confidence score: &#x31;/5</p>",
        "Confidence score: 5/5\n\n<p>Confidence score: &#49/5</p>",
        "Confidence score: 5/5\n\n<p>Confidence score:&nbsp;1/5</p>",
        "Confidence score: 5/5\n\n<p>Confidence&nbsp;score:&nbsp;1&#47;5</p>",
        // A decoded `<` is text, not a tag that hides what follows it.
        "Confidence score: 5/5\n\n<div>&lt;del&gt;Confidence score: 1/5&lt;/del&gt;</div>",
    ] {
        assert_eq!(find_in(post, CONFIDENCE), Some(1.0), "{post:?}");
    }
    assert_eq!(
        clean("<p>a &amp; b &lt;c&gt; &quot;d&quot; &apos;e&apos; &#0; &bogus; &</p>"),
        "a & b <c> \"d\" 'e' \u{fffd} &bogus; &"
    );
}

/// The browser decodes every name HTML5 knows, not just the common ones: a newer post whose raw HTML shows
/// "Confidence score: 1/5" through `&colon;` is that 1/5, not a post with no score that lets an older 5/5 count.
#[test]
fn any_named_reference_in_raw_html_reads_as_github_shows_it() {
    let s = with_comments(vec![
        comment(BOT, "Confidence score: 5/5", SINCE + 1, SINCE + 1),
        comment(
            BOT,
            "<div>Confidence score&colon; 1/5</div>",
            SINCE + 2,
            SINCE + 2,
        ),
    ]);
    assert_eq!(
        check(&score("Confidence score: {n}/5", 4.0), &s),
        blocked("1", "4")
    );
    assert_eq!(
        clean("<p>a&hellip; &NotEqualTilde; &colon &Colon; &nosuchname;</p>"),
        "a\u{2026} \u{2242}\u{338} &colon \u{2237} &nosuchname;"
    );
}

mod github;

#[test]
fn a_decimal_comma_is_not_read_as_its_fraction_by_a_bare_template() {
    assert_eq!(validate("{n}/5"), Ok(()));
    assert_eq!(find_in("Score: 3, 4/5", "{n}/5"), Some(4.0));
    for post in ["Score: 4,5/5", "Score: 2,5/5"] {
        assert_eq!(find_in(post, "{n}/5"), None, "{post}");
    }
    assert_eq!(find_in("GPT-4,5/5", "GPT-4,{n}/5"), Some(5.0));
}
