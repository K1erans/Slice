//! `Repo::connect`'s requests against the fixture `gh`: the account, the repository and the PR list are read
//! together, and what each failure reports.
use super::detail::{calls, fail, rest, rest_path, wrap_gh};
use super::*;

const USER: &str = "user";
const REPO: &str = "repos/test/project";
const MOVED: &str = "The repository moved. Update origin first.";

fn connect_here() -> github::Result<(github::Repo, Vec<crate::state::PullRequest>)> {
    github::Repo::connect(crate::local::Location::Local(env::current_dir().unwrap()))
        .map(|(repo, prs, _)| (repo, prs))
}

/// Runs `name` in the fixture as a child test process.
fn fixture(name: &str, body: fn()) {
    if env::var_os("SLICE_INBOX_FIXTURE").is_some() {
        body();
        return;
    }
    in_fixture(&format!("connect::{name}"), None);
}

#[test]
fn connect_reads_the_account_the_repository_and_the_list_together() {
    fixture(
        "connect_reads_the_account_the_repository_and_the_list_together",
        || {
            // Each of the three waits until all three have started: one after another, the first gives up.
            wrap_gh(
                r#"touch "started-$(echo "$6" | tr '/' '_')"
tries=0
while test "$(ls started-* | wc -l)" -lt 3; do
    tries=$((tries + 1))
    if test $tries -gt 100; then echo "Read alone: $6" >&2; exit 1; fi
    sleep 0.05
done"#,
            );
            let (repo, prs) = connect_here().unwrap();
            assert_eq!(
                calls().len(),
                6,
                "three calls, each with a start and an end"
            );
            assert_eq!(
                (repo.name.as_str(), repo.login.as_str(), repo.base.as_str()),
                ("test/project", "tester", "main")
            );
            assert_eq!(
                repo.methods,
                [github::Method::Squash, github::Method::Rebase]
            );
            assert_eq!(prs.len(), 1);
        },
    );
}

#[test]
fn connect_reports_the_first_failure_in_reading_order() {
    fixture("connect_reports_the_first_failure_in_reading_order", || {
        // The list answers first and the account last, so the order of the errors is not the order they arrive in.
        wrap_gh(r#"case "$6" in user) sleep 0.4 ;; repos/*) sleep 0.2 ;; esac"#);
        let error = || connect_here().unwrap_err();
        fs::remove_file("gql/PullRequests.json").unwrap();
        fail(REPO, "No repository");
        fail(USER, "Not logged in");
        assert_eq!(error(), "Not logged in");
        rest(USER, &json!({}));
        fs::remove_file(rest_path(USER, "err")).unwrap();
        assert_eq!(error(), "GitHub did not return login.");
        rest(USER, &json!({"login": "tester"}));
        assert_eq!(error(), "No repository");
        fs::remove_file(rest_path(REPO, "err")).unwrap();
        rest(
            REPO,
            &json!({"full_name": "test/renamed", "default_branch": "main"}),
        );
        assert_eq!(error(), MOVED);
        rest(REPO, &json!({"full_name": "test/project"}));
        assert_eq!(error(), "GitHub did not return default_branch.");
        // GitHub's capitals may differ from the origin's.
        rest(
            REPO,
            &json!({"full_name": "Test/Project", "default_branch": "main"}),
        );
        assert_eq!(error(), "No fixture reply gql/PullRequests.json");
    });
}

#[test]
fn connect_reads_every_page_for_the_account_it_just_read() {
    fixture(
        "connect_reads_every_page_for_the_account_it_just_read",
        || {
            // Three pages of 40, 40 and 10 PRs. The last names its own cursor again, which ends the loop.
            for (after, numbers, next) in [
                ("", 1..=40, "c1"),
                ("c1", 41..=80, "c2"),
                ("c2", 81..=90, "c2"),
            ] {
                let nodes: Vec<_> = numbers
                    .map(|n| {
                        let mut pr = pr_42();
                        pr["number"] = json!(n);
                        pr
                    })
                    .collect();
                let page =
                    json!({"nodes": nodes, "pageInfo": {"hasNextPage": true, "endCursor": next}});
                fs::write(
                    format!("page-{after}.json"),
                    json!({"data": {"repository": {"pullRequests": page}}}).to_string(),
                )
                .unwrap();
            }
            // The account answers after the pages do.
            wrap_gh(
                r#"if test "$6" = user; then sleep 0.5; fi
if test "$6" = graphql; then
    after=$(sed -n 's/.*"after":"\([^"]*\)".*/\1/p')
    echo "page $after" >> pages
    cat "page-$after.json"
    exit
fi"#,
            );
            for (login, mine) in [("tester", false), ("sam", true)] {
                rest(USER, &json!({"login": login}));
                let (repo, prs) = connect_here().unwrap();
                assert_eq!(repo.login, login);
                assert!(prs.iter().map(|p| p.number).eq(1..=90), "in order");
                // sam wrote every PR and asked tester to review it.
                assert!(
                    prs.iter()
                        .all(|p| p.mine == mine && p.review_requested != mine),
                    "{login}"
                );
                assert_eq!(
                    fs::read_to_string("pages").unwrap(),
                    "page \npage c1\npage c2\n",
                    "{login}"
                );
                fs::remove_file("pages").unwrap();
            }
        },
    );
}

#[test]
fn refresh_with_another_account_keeps_the_inbox() {
    fixture("refresh_with_another_account_keeps_the_inbox", || {
        let mut rt = demo().rt;
        connect(&mut rt);
        rest(USER, &json!({"login": "sam"}));
        rt.click("prs/refresh");
        settle(&mut rt);
        assert_eq!(
            rt.state.github.error.as_deref(),
            Some("The repository or account changed. Disconnect and reconnect.")
        );
        let live = rt.state.github.live.as_ref().unwrap();
        assert_eq!(live.repo.login, "tester");
        assert!(!live.prs[0].mine && live.prs[0].review_requested);
        assert_eq!(live.selected, Some(42));
        assert!(live.sha.is_some(), "the open PR is still there");
    });
}
