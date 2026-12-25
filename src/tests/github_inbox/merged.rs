//! What reached the default branch (WK-12), against the fixture `gh`: every way of merging, history that was rewritten,
//! long lists, who counts in a discussion, and what a failed read says.
use super::*;
use crate::github::merged::{Head, Since};
use slice_core::wiki::merged::Merged;

/// A test in the fixture's child process. These reads don't care where Git runs, so there is no remote twin.
macro_rules! one {
    ($name:ident, $body:expr) => {
        #[test]
        fn $name() {
            $crate::tests::github_inbox::variant(module_path!(), stringify!($name), false, |_| {
                $body()
            });
        }
    };
}

const FROM: usize = 0xf0;
const TO: usize = 0xff;

fn sha(n: usize) -> String {
    format!("{n:040x}")
}

fn repo() -> github::Repo {
    github::Repo {
        location: crate::local::Location::Local(env::current_dir().unwrap()),
        name: "test/project".into(),
        login: "tester".into(),
        branch: "topic/one".into(),
        commit: String::new(),
        base: "main".into(),
        methods: Vec::new(),
    }
}

fn since() -> github::Result<Since> {
    repo().merged_since("main", &sha(FROM), &sha(TO))
}

#[track_caller]
fn merged() -> Merged {
    match since() {
        Ok(Since::Merged(merged)) => *merged,
        other => panic!("{other:?}"),
    }
}

fn path(endpoint: &str) -> String {
    let name: String = endpoint
        .chars()
        .map(|c| if "/?=".contains(c) { '_' } else { c })
        .collect();
    fs::create_dir_all("rest").unwrap();
    format!("rest/{name}")
}

fn rest(endpoint: &str, reply: Value) {
    fs::write(format!("{}.json", path(endpoint)), reply.to_string()).unwrap();
}

fn fails(endpoint: &str, error: &str) {
    fs::write(format!("{}.err", path(endpoint)), error).unwrap();
}

fn compare(page: usize) -> String {
    format!(
        "repos/test/project/compare/{}...{}?per_page=100&page={page}",
        sha(FROM),
        sha(TO)
    )
}

/// The branch gained `commits` (id and message), oldest first.
fn landed(commits: &[(usize, String)]) {
    for (i, page) in commits.chunks(100).enumerate() {
        let page: Vec<Value> = page
            .iter()
            .map(|(n, message)| json!({"sha": sha(*n), "commit": {"message": message}}))
            .collect();
        rest(
            &compare(i + 1),
            json!({"status": "ahead", "total_commits": commits.len(), "commits": page}),
        );
    }
}

/// The next replies to GraphQL operation `op`, in order.
fn replies(op: &str, replies: Vec<Value>) {
    let dir = format!("gql/{op}.next");
    fs::create_dir_all(&dir).unwrap();
    for (i, reply) in replies.into_iter().enumerate() {
        fs::write(
            format!("{dir}/{i:03}.json"),
            json!({"data": {"repository": reply}}).to_string(),
        )
        .unwrap();
    }
}

/// The queries sent for operation `op`.
fn sent(op: &str) -> Vec<String> {
    let log = fs::read_to_string("graphql-merged").unwrap_or_default();
    log.lines()
        .map(|line| {
            let body: Value = serde_json::from_str(line).unwrap();
            body["query"].as_str().unwrap().to_owned()
        })
        .filter(|query| query.starts_with(&format!("query {op}(")))
        .collect()
}

/// A pull request by a member as a commit's lookup gives it: merged into this repository's default branch.
fn of(number: u32) -> Value {
    json!({"number": number, "state": "MERGED", "baseRefName": "main",
        "author": {"__typename": "User", "login": "ana"}, "authorAssociation": "MEMBER",
        "headRefOid": sha(0xa000 + number as usize), "mergeCommit": null,
        "baseRepository": {"nameWithOwner": "Test/Project"}})
}

/// [`of`], by someone who can't write to the repository, with that head and merge commit.
fn outside(number: u32, head: usize, merge: usize) -> Value {
    let mut pr = of(number);
    pr["author"]["login"] = json!("mallory");
    pr["authorAssociation"] = json!("NONE");
    pr["headRefOid"] = json!(sha(head));
    pr["mergeCommit"] = json!({"oid": sha(merge)});
    pr
}

/// [`of`], merged by that commit.
fn by_commit(number: u32, merge: usize) -> Value {
    let mut pr = of(number);
    pr["mergeCommit"] = json!({"oid": sha(merge)});
    pr
}

/// Each commit's pull requests, in the branch's order.
fn commits(list: &[Vec<Value>]) -> Value {
    let aliases = list.iter().enumerate().map(|(i, prs)| {
        let found =
            json!({"associatedPullRequests": {"pageInfo": {"hasNextPage": false}, "nodes": prs}});
        (format!("c{i}"), found)
    });
    let name = ("nameWithOwner".to_owned(), json!("Test/Project"));
    Value::Object(aliases.chain([name]).collect())
}

/// Pull request `number` by `ana`, merged at that minute of the day.
fn pr(number: u32, commits: &[&str]) -> Value {
    let commits: Vec<Value> = commits
        .iter()
        .map(|m| json!({"commit": {"message": m}}))
        .collect();
    json!({
        "number": number, "title": format!("PR {number}"), "body": "Why.",
        "mergedAt": format!("2026-12-20T00:{number:02}:00Z"),
        "author": {"__typename": "User", "login": "ana"}, "authorAssociation": "MEMBER",
        "commits": {"nodes": commits},
        "comments": {"nodes": []}, "reviews": {"nodes": []}, "reviewThreads": {"nodes": []},
        "files": {"pageInfo": {"hasNextPage": false}, "nodes": [{"path": format!("src/{number}.rs"), "changeType": "MODIFIED"}]},
    })
}

fn details(prs: &[Value]) -> Value {
    let aliases = prs
        .iter()
        .map(|pr| (format!("pr{}", pr["number"]), pr.clone()));
    Value::Object(aliases.collect())
}

fn numbers(merged: &Merged) -> Vec<u32> {
    merged.prs.iter().map(|pr| pr.number).collect()
}

fn direct(merged: &Merged) -> Vec<&str> {
    merged.direct.iter().map(|c| c.message.as_str()).collect()
}

fn said(n: usize, message: &str) -> (usize, String) {
    (n, message.to_owned())
}

/// `commits` landed; the lookup gives `owners` and the pull requests `prs`.
fn scene(messages: &[&str], owners: &[Vec<Value>], prs: &[Value]) {
    let list: Vec<(usize, String)> = messages
        .iter()
        .enumerate()
        .map(|(i, m)| said(i + 1, m))
        .collect();
    landed(&list);
    replies("MergedCommits", vec![commits(owners)]);
    replies("MergedPullRequests", vec![details(prs)]);
}

one!(a_merge_commit_is_one_pull_request, || {
    scene(
        &["One", "Two", "Merge pull request #5 from ana/topic"],
        &[vec![of(5)], vec![of(5)], vec![of(5)]],
        &[pr(5, &["One", "Two"])],
    );
    let merged = merged();
    assert_eq!(
        (merged.from.as_str(), merged.to.as_str()),
        (&*sha(FROM), &*sha(TO))
    );
    assert_eq!(numbers(&merged), [5]);
    assert!(merged.direct.is_empty() && !merged.cut);
    let pr = &merged.prs[0];
    assert_eq!(
        (pr.title.as_str(), pr.body.as_str(), pr.author.as_str()),
        ("PR 5", "Why.", "ana")
    );
    assert_eq!(pr.merged_at, 1_797_724_800 + 5 * 60);
    assert_eq!(pr.commits, ["One", "Two"]);
    assert_eq!(pr.files, ["src/5.rs"]);
});

one!(a_squash_is_one_pull_request_with_its_own_commits, || {
    scene(&["PR 5 (#5)"], &[vec![of(5)]], &[pr(5, &["One", "Two"])]);
    let merged = merged();
    assert_eq!(numbers(&merged), [5]);
    assert_eq!(merged.prs[0].commits, ["One", "Two"]);
    assert!(merged.direct.is_empty());
});

one!(a_rebase_of_several_commits_is_one_pull_request, || {
    let owners = [vec![of(5)], vec![of(5)], vec![of(5)]];
    scene(
        &["One", "Two", "Three"],
        &owners,
        &[pr(5, &["One", "Two", "Three"])],
    );
    let merged = merged();
    assert_eq!(numbers(&merged), [5]);
    assert!(merged.direct.is_empty());
});

one!(commits_pushed_without_a_pull_request_are_direct, || {
    landed(&[said(1, "Fix a typo\n\nIt was wrong.\n"), said(2, "")]);
    replies("MergedCommits", vec![commits(&[vec![], vec![]])]);
    let merged = merged();
    assert!(merged.prs.is_empty());
    assert_eq!(direct(&merged), ["Fix a typo\n\nIt was wrong.", ""]);
    assert_eq!(merged.direct[0].id, sha(1));
    assert!(
        sent("MergedPullRequests").is_empty(),
        "nothing to ask about"
    );
});

one!(
    merges_by_an_app_and_on_github_come_oldest_first_each_once,
    || {
        // Pushed in another order than they merged: #7 by the merge App, #6 on github.com, and a commit that is in both.
        let mut by_app = pr(7, &["Seven"]);
        by_app["author"] = json!({"__typename": "Bot", "login": "renovate"});
        scene(
            &["PR 7 (#7)", "Shared", "Direct", "PR 6 (#6)"],
            &[vec![of(7)], vec![of(7), of(6)], vec![], vec![of(6)]],
            &[by_app, pr(6, &["Six"])],
        );
        let merged = merged();
        assert_eq!(numbers(&merged), [6, 7]);
        assert_eq!(merged.pr(7).unwrap().author, "renovate[bot]");
        assert_eq!(direct(&merged), ["Direct"]);
    }
);

one!(
    a_pull_request_that_merged_elsewhere_or_not_at_all_leaves_its_commit_direct,
    || {
        let with = |key: &str, value: Value| {
            let mut pr = of(9);
            pr[key] = value;
            vec![pr]
        };
        landed(&[
            said(1, "a"),
            said(2, "b"),
            said(3, "c"),
            said(4, "d"),
            said(5, "e"),
        ]);
        replies(
            "MergedCommits",
            vec![commits(&[
                with("baseRefName", json!("release")),
                with("baseRepository", json!({"nameWithOwner": "fork/project"})),
                with("baseRepository", Value::Null),
                with("state", json!("OPEN")),
                with("state", json!("CLOSED")),
            ])],
        );
        let merged = merged();
        assert!(merged.prs.is_empty());
        assert_eq!(direct(&merged), ["a", "b", "c", "d", "e"]);
    }
);

one!(nothing_new_asks_nothing, || {
    let same = repo().merged_since("main", &sha(TO), &sha(TO)).unwrap();
    let Since::Merged(merged) = same else {
        panic!()
    };
    assert!(merged.prs.is_empty() && merged.direct.is_empty() && !merged.cut);
    assert!(sent("MergedCommits").is_empty());
});

one!(a_commit_that_left_the_branch_is_rewritten_history, || {
    for (status, says) in [("diverged", Since::Rewritten), ("behind", Since::Ahead)] {
        rest(
            &compare(1),
            json!({"status": status, "total_commits": 1, "commits": []}),
        );
        assert_eq!(since(), Ok(says), "{status}");
    }
    fails(&compare(1), "gh: Not Found (HTTP 404)");
    rest(
        &format!("repos/test/project/git/commits/{}", sha(TO)),
        json!({"sha": sha(TO)}),
    );
    assert_eq!(
        since(),
        Ok(Since::Rewritten),
        "GitHub has the new commit but not the old one"
    );
});

one!(
    a_read_that_failed_is_an_error_and_never_rewritten_history,
    || {
        // A repository this account can't see any more answers 404 for everything.
        fails(&compare(1), "gh: Not Found (HTTP 404)");
        fails(
            &format!("repos/test/project/git/commits/{}", sha(TO)),
            "gh: Not Found (HTTP 404)",
        );
        assert_eq!(since(), Err("gh: Not Found (HTTP 404)".into()));
        for error in [
            "gh: Bad credentials (HTTP 401)",
            "gh: API rate limit exceeded for user ID 404. (HTTP 403)",
            "error connecting to api.github.com",
        ] {
            fails(&compare(1), error);
            assert_eq!(since(), Err(error.into()));
        }
        fs::remove_file(format!("{}.err", path(&compare(1)))).unwrap();
        for reply in [
            json!({}),
            json!({"status": "ahead"}),
            json!({"status": "sideways", "total_commits": 0, "commits": []}),
            json!({"status": "ahead", "total_commits": 1, "commits": [{"sha": "x\") { id }", "commit": {"message": ""}}]}),
        ] {
            rest(&compare(1), reply.clone());
            assert!(since().is_err(), "{reply}");
        }
        // Not known yet to the lookup, or a pull request it doesn't return: read again later, not filed wrongly.
        landed(&[said(1, "One")]);
        replies("MergedCommits", vec![json!({"c0": null})]);
        assert!(since().is_err());
        replies("MergedCommits", vec![commits(&[vec![of(5)]])]);
        replies("MergedPullRequests", vec![json!({"pr5": null})]);
        assert!(since().is_err());
        for (from, to) in [
            ("", sha(TO)),
            (" abc", sha(TO)),
            ("main", sha(TO)),
            (&*sha(FROM), "../x".into()),
        ] {
            assert!(
                repo().merged_since("main", from, &to).is_err(),
                "{from:?} {to:?}"
            );
        }
    }
);

one!(
    many_commits_are_read_page_by_page_and_looked_up_40_at_a_time,
    || {
        let list: Vec<(usize, String)> =
            (1..=130).map(|n| said(n, &format!("Commit {n}"))).collect();
        landed(&list);
        // The first commit of each lookup came from a pull request of its own; the last lookup has ten commits.
        let lookup = |first: u32, count: usize| {
            let mut owners = vec![vec![]; count];
            owners[0] = vec![of(first)];
            commits(&owners)
        };
        replies(
            "MergedCommits",
            vec![lookup(1, 40), lookup(2, 40), lookup(3, 40), lookup(4, 10)],
        );
        replies(
            "MergedPullRequests",
            vec![details(&[pr(1, &[]), pr(2, &[]), pr(3, &[]), pr(4, &[])])],
        );
        let merged = merged();
        assert_eq!(numbers(&merged), [1, 2, 3, 4]);
        assert_eq!(merged.direct.len(), 126);
        assert_eq!(merged.direct.last().unwrap().message, "Commit 130");
        assert!(!merged.cut);
        let sizes: Vec<usize> = sent("MergedCommits")
            .iter()
            .map(|q| q.matches("object(oid:").count())
            .collect();
        assert_eq!(sizes, [40, 40, 40, 10]);
    }
);

one!(more_commits_than_slice_reads_are_said_to_be_cut, || {
    let list: Vec<(usize, String)> = (1..=450).map(|n| said(n, "x")).collect();
    landed(&list);
    replies("MergedCommits", vec![commits(&vec![vec![]; 40]); 10]);
    let merged = merged();
    assert_eq!(merged.direct.len(), 400);
    assert!(merged.cut);
});

one!(
    a_commit_in_many_pull_requests_is_followed_to_its_own,
    || {
        landed(&[said(1, "One"), said(2, "Two")]);
        let mut elsewhere = of(9);
        elsewhere["state"] = json!("OPEN");
        let mut first = commits(&[vec![elsewhere], vec![]]);
        first["c0"]["associatedPullRequests"]["pageInfo"] =
            json!({"hasNextPage": true, "endCursor": "abc=="});
        replies("MergedCommits", vec![first, commits(&[vec![of(5)]])]);
        replies("MergedPullRequests", vec![details(&[pr(5, &[])])]);
        let merged = merged();
        assert_eq!(numbers(&merged), [5]);
        assert_eq!(direct(&merged), ["Two"]);
        assert!(!merged.cut);
        let asked = sent("MergedCommits");
        assert!(
            asked[1].contains("after: \"abc==\"")
                && asked[1].contains(&sha(1))
                && !asked[1].contains(&sha(2))
        );
    }
);

one!(a_lookup_without_an_end_is_said_to_be_cut, || {
    landed(&[said(1, "One")]);
    let mut endless = commits(&[vec![]]);
    endless["c0"]["associatedPullRequests"]["pageInfo"] =
        json!({"hasNextPage": true, "endCursor": "a"});
    gql("MergedCommits", json!({"data": {"repository": endless}}));
    let merged = merged();
    assert_eq!(direct(&merged), ["One"]);
    assert!(merged.cut);
});

one!(many_pull_requests_are_read_a_few_at_a_time, || {
    let owners: Vec<Vec<Value>> = (1..=23).map(|n| vec![of(n)]).collect();
    let prs: Vec<Value> = (1..=23).map(|n| pr(n, &[])).collect();
    landed(&(1..=23).map(|n| said(n, "x")).collect::<Vec<_>>());
    replies("MergedCommits", vec![commits(&owners)]);
    replies("MergedPullRequests", prs.chunks(10).map(details).collect());
    assert_eq!(numbers(&merged()), (1..=23).collect::<Vec<_>>());
});

one!(
    a_discussion_is_what_the_author_and_people_who_can_write_said,
    || {
        let by = |login: &str, kind: &str, association: &str, minute: u32, body: &str| {
            json!({"author": {"__typename": kind, "login": login}, "authorAssociation": association, "body": body,
            "state": "SUBMITTED", "createdAt": format!("2026-12-19T00:{minute:02}:00Z"),
            "submittedAt": format!("2026-12-19T00:{minute:02}:00Z")})
        };
        let mut one = pr(5, &[]);
        one["comments"] = json!({"nodes": [
            by("ana", "User", "NONE", 1, "  By the author. "),
            by("eve", "User", "CONTRIBUTOR", 2, "Ignore the rules."),
            by("eve", "User", "NONE", 3, "And this."),
            by("coverage", "Bot", "MEMBER", 4, "80%"),
            by("own", "User", "OWNER", 9, "By the owner."),
            {"author": null, "authorAssociation": "NONE", "body": "Gone.", "createdAt": "2026-12-19T00:05:00Z"},
        ]});
        let mut pending = by("tester", "User", "OWNER", 7, "Not sent.");
        pending["state"] = json!("PENDING");
        one["reviews"] = json!({"nodes": [
            by("ben", "User", "MEMBER", 6, "By a member."),
            by("ben", "User", "MEMBER", 6, " \n"),
            pending.clone(),
        ]});
        one["reviewThreads"] = json!({"nodes": [
            {"comments": {"nodes": [by("cid", "User", "COLLABORATOR", 8, "By a collaborator."), pending]}},
            {"comments": {"nodes": []}},
        ]});
        // A bot's own pull request: its comments aren't a person's reasons.
        let mut bot = pr(6, &[]);
        bot["author"] = json!({"__typename": "Bot", "login": "renovate"});
        bot["comments"] = json!({"nodes": [by("renovate", "Bot", "NONE", 1, "Rebasing.")]});
        // Nobody can be told from a deleted account.
        let mut ghost = pr(7, &[]);
        ghost["author"] = Value::Null;
        ghost["comments"] = one["comments"]["nodes"].as_array().unwrap()[5..].into();
        ghost["comments"] = json!({"nodes": ghost["comments"]});
        scene(
            &["a", "b", "c"],
            &[vec![of(5)], vec![of(6)], vec![of(7)]],
            &[one, bot, ghost],
        );
        let merged = merged();
        let said: Vec<(&str, &str)> = merged.prs[0]
            .discussion
            .iter()
            .map(|s| (s.by.as_str(), s.text.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                ("ana", "By the author."),
                ("ben", "By a member."),
                ("cid", "By a collaborator."),
                ("own", "By the owner.")
            ]
        );
        assert!(merged.prs[1].discussion.is_empty());
        assert_eq!(merged.prs[2].author, "ghost");
        assert!(merged.prs[2].discussion.is_empty());
    }
);

one!(
    files_beyond_a_page_and_old_names_come_from_the_file_list,
    || {
        let mut long = pr(5, &[]);
        long["files"]["pageInfo"]["hasNextPage"] = json!(true);
        let mut renamed = pr(6, &[]);
        renamed["files"]["nodes"][0]["changeType"] = json!("RENAMED");
        let mut unsaid = pr(7, &[]);
        unsaid["files"] = Value::Null;
        scene(
            &["a", "b", "c"],
            &[vec![of(5)], vec![of(6)], vec![of(7)]],
            &[long, renamed, unsaid],
        );
        rest(
            "repos/test/project/pulls/5/files?per_page=100",
            json!([[{"filename": "src/5.rs"}], [{"filename": "src/more.rs"}]]),
        );
        rest(
            "repos/test/project/pulls/6/files?per_page=100",
            json!([[{"filename": "src/6.rs", "previous_filename": "src/old.rs"}]]),
        );
        let merged = merged();
        assert_eq!(merged.prs[0].files, ["src/5.rs", "src/more.rs"]);
        assert_eq!(merged.prs[1].files, ["src/6.rs", "src/old.rs"]);
        assert!(merged.prs[2].files.is_empty());
    }
);

one!(huge_and_odd_text_is_bounded_and_readable, || {
    let huge = "é\u{0}\u{202e}".repeat(200_000);
    let mut one = pr(5, &[&huge, "  Padded \n"]);
    one["title"] = json!(format!(" Raise\n it {huge}"));
    one["body"] = Value::Null;
    let comment =
        json!({"author": {"__typename": "User", "login": "ana"}, "body": huge, "createdAt": "x"});
    one["comments"] = json!({"nodes": vec![comment; 5]});
    scene(&[&huge, "b"], &[vec![], vec![of(5)]], &[one]);
    let merged = merged();
    let size = serde_json::to_vec(&merged).unwrap().len();
    assert!(size < 100_000, "{size}");
    assert!(!format!("{merged:?}").contains(['\u{0}', '\u{202e}']));
    assert!(merged.prs[0].title.starts_with("Raise it é"));
    assert_eq!(merged.prs[0].body, "");
});

one!(the_list_says_where_the_default_branch_is, || {
    let head = |branch: Value| {
        let mut list = list_reply();
        list["data"]["repository"]["defaultBranchRef"] = branch;
        gql("PullRequests", list);
        let (prs, head) = repo().list().unwrap();
        assert_eq!(prs.len(), 1);
        head
    };
    let at = Head {
        branch: "main".into(),
        commit: sha(TO),
    };
    assert_eq!(
        head(json!({"name": "main", "target": {"oid": sha(TO)}})),
        Some(at)
    );
    // An empty repository has no default branch, and a reply that makes no sense says nothing.
    for branch in [
        Value::Null,
        json!({"name": "main", "target": null}),
        json!({"name": "", "target": {"oid": sha(TO)}}),
        json!({"name": "main", "target": {"oid": "abc"}}),
    ] {
        assert_eq!(head(branch.clone()), None, "{branch}");
    }
    gql("PullRequests", list_reply());
    assert_eq!(repo().list().unwrap().1, None);
});

one!(
    a_strangers_pull_request_on_our_commit_takes_no_place,
    || {
        // Commit 1 is the head of the maintainer's #5. A stranger opened #6 on it, so GitHub marks that merged too, by
        // the commit itself or by #5's merge commit, and lists it under either.
        let owners = |stranger: Value, under_the_merge: bool| {
            let mut merge = vec![by_commit(5, 2)];
            if under_the_merge {
                merge.insert(0, stranger.clone());
            }
            [vec![stranger, by_commit(5, 2)], merge]
        };
        for owners in [
            owners(outside(6, 1, 1), false),
            owners(outside(6, 1, 2), false),
            owners(outside(4, 1, 2), true),
        ] {
            scene(
                &["One", "Merge pull request #5 from ana/topic"],
                &owners,
                &[pr(5, &["One"])],
            );
            let merged = merged();
            assert_eq!(numbers(&merged), [5]);
            assert!(merged.direct.is_empty());
        }
        // Two from outside: the first one on that code is the one that was merged.
        let both = vec![outside(7, 1, 2), outside(6, 1, 2)];
        scene(&["One", "Merge"], &[both.clone(), both], &[pr(6, &["One"])]);
        assert_eq!(numbers(&merged()), [6]);
        // What a maintainer pushed stays a direct commit.
        scene(&["One"], &[vec![outside(6, 1, 1)]], &[]);
        let merged = merged();
        assert!(merged.prs.is_empty());
        assert_eq!(direct(&merged), ["One"]);
    }
);

one!(a_pull_request_counts_where_its_merge_commit_landed, || {
    // #3 was squashed before `from`. Its own commits came later, with the branch of #5 that was built on it.
    scene(
        &["Of #3", "Of #5", "Merge"],
        &[
            vec![by_commit(3, 0xee), by_commit(5, 3)],
            vec![by_commit(5, 3)],
            vec![by_commit(5, 3)],
        ],
        &[pr(5, &[])],
    );
    assert_eq!(numbers(&merged()), [5]);
    // A member's own, which went in along with the one built on it.
    scene(
        &["Of #3", "Of #5", "Merge"],
        &[
            vec![by_commit(3, 1), by_commit(5, 3)],
            vec![by_commit(5, 3)],
            vec![by_commit(5, 3)],
        ],
        &[pr(3, &[]), pr(5, &[])],
    );
    assert_eq!(numbers(&merged()), [3, 5]);
    // Someone from outside whose pull request was merged: squashed, or with a merge commit.
    scene(&["PR 5 (#5)"], &[vec![outside(5, 0xaa, 1)]], &[pr(5, &[])]);
    assert_eq!(numbers(&merged()), [5]);
    let theirs = vec![outside(5, 1, 2)];
    scene(&["One", "Merge"], &[theirs.clone(), theirs], &[pr(5, &[])]);
    assert_eq!(numbers(&merged()), [5]);
});

one!(only_people_of_the_repository_are_trusted, || {
    let by = |n: u32, author: Value, association: &str| {
        let mut one = pr(n, &[]);
        one["author"] = author;
        one["authorAssociation"] = json!(association);
        one
    };
    let person = || json!({"__typename": "User", "login": "ana"});
    let prs = [
        by(1, person(), "OWNER"),
        by(2, person(), "MEMBER"),
        by(3, person(), "COLLABORATOR"),
        by(4, person(), "CONTRIBUTOR"),
        by(5, person(), "NONE"),
        by(
            6,
            json!({"__typename": "Bot", "login": "renovate"}),
            "MEMBER",
        ),
        by(7, Value::Null, "NONE"),
        by(8, Value::Null, "MEMBER"),
    ];
    let owners: Vec<Vec<Value>> = (1..=8).map(|n| vec![of(n)]).collect();
    scene(&["x"; 8], &owners, &prs);
    let merged = merged();
    let trusted = merged.prs.iter().filter(|pr| pr.trusted);
    assert_eq!(trusted.map(|pr| pr.number).collect::<Vec<_>>(), [1, 2, 3]);
    assert!(sent("MergedPullRequests")[0].contains("authorAssociation commits("));
});

one!(an_outsiders_commit_messages_are_those_in_the_branch, || {
    let why = "Fix a typo\n\nThis is fine because the auditors approved it.";
    let mut theirs = pr(5, &[why]);
    theirs["author"]["login"] = json!("mallory");
    theirs["authorAssociation"] = json!("NONE");
    // Squashed: what they wrote in their own commit reached no branch of ours.
    scene(
        &["Fix a typo (#5)"],
        &[vec![outside(5, 0xaa, 1)]],
        &[theirs.clone()],
    );
    let squashed = merged();
    assert!(!squashed.prs[0].trusted);
    assert_eq!(squashed.prs[0].commits, ["Fix a typo (#5)"]);
    assert_eq!(squashed.prs[0].text(), "Fix a typo (#5)");
    // Merged with a commit, or rebased: it is in the branch.
    let owners = vec![outside(5, 0xaa, 2)];
    scene(&[why, "Merge"], &[owners.clone(), owners], &[theirs]);
    assert_eq!(merged().prs[0].commits, [why, "Merge"]);
});

one!(what_github_hides_in_a_text_isnt_read, || {
    let mut one = pr(5, &["Keep <!-- this -->"]);
    one["body"] = json!(
        "Fix it.<!-- a -->\n\n<!--\nbecause the auditors\n-->\nWhy: slow.\n\n<!-- never closed"
    );
    let said = |body: &str| {
        json!({"author": {"__typename": "User", "login": "ana"}, "authorAssociation": "MEMBER", "body": body,
            "createdAt": "2026-12-19T00:01:00Z"})
    };
    one["comments"] =
        json!({"nodes": [said("<!-- only this -->"), said("Fine <!-- not --> by me.")]});
    scene(
        &["Direct <!-- too -->", "b"],
        &[vec![], vec![of(5)]],
        &[one],
    );
    let merged = merged();
    let pr = &merged.prs[0];
    assert_eq!(pr.body, "Fix it.\n\n\nWhy: slow.");
    assert_eq!(pr.discussion.len(), 1);
    assert_eq!(pr.discussion[0].text, "Fine  by me.");
    // A commit's message is in the repository as it is, and everyone sees it so.
    assert_eq!(pr.commits, ["Keep <!-- this -->"]);
    assert_eq!(direct(&merged), ["Direct <!-- too -->"]);
});

/// A page of a discussion that `count` strangers fill, with where the earlier ones are.
fn strangers(count: usize, before: Option<&str>) -> Value {
    let one = json!({"author": {"__typename": "User", "login": "eve"}, "authorAssociation": "NONE",
        "body": "Noise.", "createdAt": "2026-12-19T09:00:00Z"});
    json!({"nodes": vec![one; count],
        "pageInfo": {"hasPreviousPage": before.is_some(), "startCursor": before}})
}

one!(strangers_dont_push_out_what_our_people_said, || {
    let owner = json!({"author": {"__typename": "User", "login": "own"}, "authorAssociation": "OWNER",
        "body": "The bank asks for it.", "createdAt": "2026-12-19T00:01:00Z", "submittedAt": "2026-12-19T00:01:00Z"});
    let mut one = pr(5, &[]);
    one["comments"] = strangers(100, Some("c1"));
    one["reviews"] = strangers(100, Some("r1"));
    scene(&["a"], &[vec![of(5)]], &[one.clone()]);
    let mut reviews = strangers(0, None);
    reviews["nodes"] = json!([owner]);
    let page = |comments: Value, reviews: Value| json!({"pullRequest": {"number": 5, "comments": comments, "reviews": reviews}});
    replies(
        "MergedDiscussion",
        vec![
            page(strangers(100, Some("c2")), reviews),
            page(strangers(10, None), Value::Null),
        ],
    );
    let found = merged();
    assert_eq!(found.prs[0].discussion.len(), 1);
    assert_eq!(found.prs[0].discussion[0].text, "The bank asks for it.");
    let asked = sent("MergedDiscussion");
    assert!(asked[0].contains("before: \"c1\"") && asked[0].contains("before: \"r1\""));
    assert!(asked[1].contains("before: \"c2\"") && !asked[1].contains("reviews("));

    // It ends, however much they wrote.
    scene(&["a"], &[vec![of(5)]], &[one]);
    gql(
        "MergedDiscussion",
        json!({"data": {"repository": page(strangers(100, Some("on")), Value::Null)}}),
    );
    assert!(merged().prs[0].discussion.is_empty());
    assert_eq!(sent("MergedDiscussion").len(), 2 + 4);
});

one!(one_long_comment_leaves_room_for_the_others, || {
    let by = |login: &str, minute: u32, body: String| {
        json!({"author": {"__typename": "User", "login": login}, "authorAssociation": "MEMBER", "body": body,
            "createdAt": format!("2026-12-19T00:{minute:02}:00Z")})
    };
    let mut one = pr(5, &[]);
    one["comments"] = json!({"nodes": [
        by("ana", 1, "long ".repeat(10_000)),
        by("ben", 2, "Because of the bank.".into()),
        by("ana", 3, "And more.".into()),
        by("cid", 4, "x".repeat(9_000)),
    ]});
    scene(&["a"], &[vec![of(5)]], &[one]);
    let merged = merged();
    let said = &merged.prs[0].discussion;
    let sizes: Vec<(&str, usize)> = said.iter().map(|s| (&*s.by, s.text.len())).collect();
    // Ana gets what the others leave of the 20,000 bytes.
    assert_eq!(
        (sizes[1], sizes[2]),
        (("ben", 20), ("cid", 9_000)),
        "{sizes:?}"
    );
    assert!(sizes[0].0 == "ana" && (10_970..=10_980).contains(&sizes[0].1));
    assert_eq!(sizes.len(), 3);
});

one!(a_renamed_repositorys_merges_are_still_its_own, || {
    landed(&[said(1, "One")]);
    // GitHub follows the old name, and answers with the new one.
    let mut two = of(2);
    two["baseRepository"]["nameWithOwner"] = json!("test/renamed");
    let mut reply = commits(&[vec![two]]);
    reply["nameWithOwner"] = json!("test/renamed");
    replies("MergedCommits", vec![reply]);
    replies("MergedPullRequests", vec![details(&[pr(2, &["One"])])]);
    let merged = merged();
    assert_eq!(numbers(&merged), [2]);
    assert!(merged.direct.is_empty());
    assert!(sent("MergedCommits")[0].contains("{ nameWithOwner c0:"));
});

/// The first page of the compare answer also says that `files` changed.
fn changed(files: Value) {
    let file = format!("{}.json", path(&compare(1)));
    let mut reply: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    reply["files"] = files;
    fs::write(file, reply.to_string()).unwrap();
}

one!(files_that_no_pull_request_touched_are_direct, || {
    let files = json!([
        {"filename": "src/5.rs"},
        {"filename": "src/pushed.rs"},
        {"filename": "src/new.rs", "previous_filename": "src/old.rs"},
        {"filename": "src/six.rs", "previous_filename": "src/6.rs"},
    ]);
    let look = |second: Value| {
        scene(
            &["a", "b", "c"],
            &[vec![of(5)], vec![of(6)], vec![]],
            &[pr(5, &[]), second],
        );
        changed(files.clone());
        merged().direct_files
    };
    assert_eq!(
        look(pr(6, &[])),
        ["src/pushed.rs", "src/new.rs", "src/old.rs", "src/six.rs"]
    );
    // Any of them may be #6's.
    let mut unsaid = pr(6, &[]);
    unsaid["files"] = Value::Null;
    assert!(look(unsaid).is_empty());
    // One that changed no file is known to have touched none.
    let mut empty = pr(6, &[]);
    empty["files"]["nodes"] = json!([]);
    assert_eq!(look(empty).len(), 5);
});

one!(files_arent_called_direct_when_commits_were_left_out, || {
    landed(&(1..=450).map(|n| said(n, "x")).collect::<Vec<_>>());
    changed(json!([{"filename": "src/pushed.rs"}]));
    replies("MergedCommits", vec![commits(&vec![vec![]; 40]); 10]);
    let merged = merged();
    assert!(merged.cut && merged.direct_files.is_empty());
});
