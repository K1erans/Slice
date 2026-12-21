//! Recent posts by bot accounts, for the bot score editor's live test (AM-17).

use serde_json::{Value, json};

use super::super::{Repo, Result, read, unix};
use super::BotPost;

/// The most recently updated pull requests in any state, with every comment, review, head check run and head status
/// that could come from a bot. Pages stay at ten pull requests or fewer: GitHub times out on heavy pages.
const BOT_POSTS: &str = "
query BotPosts($owner: String!, $name: String!, $first: Int!, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(first: $first, after: $after, orderBy: {field: UPDATED_AT, direction: DESC}) {
      pageInfo { hasNextPage endCursor }
      nodes {
        number
        comments(last: 50) { nodes { author { __typename login } body updatedAt } }
        reviews(last: 50) { nodes { author { __typename login } body submittedAt updatedAt } }
        commits(last: 1) { nodes { commit {
          checkSuites(first: 20) { nodes { app { slug } checkRuns(first: 20) { nodes {
            title summary completedAt startedAt
          } } } }
          status { contexts { creator { __typename login } description createdAt } }
        } } }
      }
    }
  }
}";

const PAGE: usize = 10;

impl Repo {
    /// Posts by bot accounts on the `recent` most recently updated pull requests, in any state, newest first.
    pub fn bot_posts(&self, recent: usize) -> Result<Vec<BotPost>> {
        let mut posts = Vec::new();
        let (mut seen, mut after) = (0, None::<String>);
        while seen < recent {
            let mut vars = self.variables(None);
            vars["first"] = json!(PAGE.min(recent - seen));
            vars["after"] = json!(after);
            let data = read(BOT_POSTS, vars)?;
            let page = &data["repository"]["pullRequests"];
            let nodes = page["nodes"]
                .as_array()
                .ok_or("GitHub did not return the pull requests.")?;
            seen += nodes.len();
            posts.extend(nodes.iter().flat_map(pull_request));
            after = super::super::graphql::next_page(&data);
            if nodes.is_empty() || after.is_none() {
                break;
            }
        }
        posts.sort_by(|a, b| b.at.cmp(&a.at).then(b.pr.cmp(&a.pr)));
        Ok(posts)
    }
}

/// One pull request node's bot posts, in no order. Humans, unknown authors and empty texts are left out.
fn pull_request(pr: &Value) -> Vec<BotPost> {
    let Some(number) = pr["number"].as_u64().and_then(|n| u32::try_from(n).ok()) else {
        return Vec::new();
    };
    let nodes = |v: &Value| v["nodes"].as_array().cloned().unwrap_or_default();
    let mut posts = Vec::new();
    let mut push = |author: Option<String>, text: String, at: &Value| {
        if let Some(author) = author
            && !text.trim().is_empty()
        {
            let at = at.as_str().and_then(unix).unwrap_or(0);
            posts.push(BotPost {
                pr: number,
                author,
                text,
                at,
            });
        }
    };
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or("").to_owned();
    for c in nodes(&pr["comments"]) {
        push(bot(&c["author"]), text(&c, "body"), &c["updatedAt"]);
    }
    for r in nodes(&pr["reviews"]) {
        let at = if r["updatedAt"].is_string() {
            &r["updatedAt"]
        } else {
            &r["submittedAt"]
        };
        push(bot(&r["author"]), text(&r, "body"), at);
    }
    for commit in nodes(&pr["commits"]) {
        let commit = &commit["commit"];
        for suite in nodes(&commit["checkSuites"]) {
            let app = suite["app"]["slug"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| format!("{s}[bot]"));
            for run in nodes(&suite["checkRuns"]) {
                let parts = [text(&run, "title"), text(&run, "summary")];
                let joined = parts
                    .iter()
                    .map(|p| p.trim())
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let at = if run["completedAt"].is_string() {
                    &run["completedAt"]
                } else {
                    &run["startedAt"]
                };
                push(app.clone(), joined, at);
            }
        }
        for status in commit["status"]["contexts"]
            .as_array()
            .cloned()
            .unwrap_or_default()
        {
            push(
                bot(&status["creator"]),
                text(&status, "description"),
                &status["createdAt"],
            );
        }
    }
    posts
}

/// A bot author's login as rules spell it (`greptile-apps[bot]`), or `None` for a person or a missing author.
fn bot(author: &Value) -> Option<String> {
    super::snapshots::actor(author).filter(|login| login.ends_with("[bot]"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bots_are_spelled_as_rules_spell_them() {
        assert_eq!(
            bot(&json!({"__typename": "Bot", "login": "greptile-apps"})).as_deref(),
            Some("greptile-apps[bot]")
        );
        assert_eq!(
            bot(&json!({"__typename": "Bot", "login": "x[bot]"})).as_deref(),
            Some("x[bot]")
        );
        assert_eq!(
            bot(&json!({"__typename": "User", "login": "dependabot[bot]"})).as_deref(),
            Some("dependabot[bot]")
        );
        assert_eq!(bot(&json!({"__typename": "User", "login": "sam"})), None);
        assert_eq!(bot(&json!({"__typename": "Bot", "login": ""})), None);
        assert_eq!(bot(&Value::Null), None);
    }

    #[test]
    fn a_pull_request_node_keeps_only_bot_texts() {
        let pr = json!({
            "number": 3,
            "comments": {"nodes": [
                {"author": null, "body": "ghost", "updatedAt": "2026-12-10T00:00:00Z"},
                {"author": {"__typename": "Bot", "login": "b"}, "body": "  ", "updatedAt": "2026-12-10T00:00:00Z"},
                {"author": {"__typename": "Bot", "login": "b"}, "body": " Score 3 ", "updatedAt": "not a time"},
            ]},
            "reviews": {"nodes": [
                {"author": {"__typename": "Bot", "login": "r"}, "body": "ok", "submittedAt": "2026-12-10T00:00:01Z"},
            ]},
            "commits": {"nodes": [{"commit": {
                "checkSuites": {"nodes": [
                    {"app": null, "checkRuns": {"nodes": [{"title": "no app", "summary": ""}]}},
                    {"app": {"slug": "ci"}, "checkRuns": {"nodes": [
                        {"title": "", "summary": "only summary", "startedAt": "2026-12-10T00:00:02Z"},
                        {"title": null, "summary": null},
                    ]}},
                ]},
                "status": null,
            }}]},
        });
        let posts = pull_request(&pr);
        let texts: Vec<_> = posts
            .iter()
            .map(|p| (p.author.as_str(), p.text.as_str(), p.at))
            .collect();
        assert_eq!(
            texts,
            [
                ("b[bot]", " Score 3 ", 0),
                ("r[bot]", "ok", 1_796_860_801),
                ("ci[bot]", "only summary", 1_796_860_802),
            ]
        );
        assert!(posts.iter().all(|p| p.pr == 3));
    }

    #[test]
    fn a_node_without_a_number_or_lists_has_no_posts() {
        assert_eq!(
            pull_request(
                &json!({"comments": {"nodes": [{"author": {"login": "a[bot]"}, "body": "x"}]}})
            ),
            []
        );
        assert_eq!(pull_request(&json!({"number": 1})), []);
        assert_eq!(
            pull_request(
                &json!({"number": 1, "comments": "malformed", "commits": {"nodes": [{}]}})
            ),
            []
        );
    }
}
