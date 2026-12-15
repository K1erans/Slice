//! Read commit stats while another caller advances a branch. Pin both queries
//! to the same Git object IDs so a moving tip cannot itself cause a mismatch.
use serde::{Deserialize, Serialize};
use slice_core::{fixture::Repo, read};
use std::fs;
use tear_host::{
    Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, expect_eq, parallel_round,
    serve_tests,
};

#[derive(Serialize, Deserialize)]
enum Step {
    Advance,
    Latest,
    Page,
}

struct History;

fn run(repo: &Repo, page: &[String], step: Step, ctx: &HostCtx) -> Result<(), Failure> {
    let ids = match step {
        Step::Advance => {
            repo.git(&["update-ref", "refs/heads/topic", "HEAD"]);
            return Ok(());
        }
        Step::Latest => &page[..1],
        Step::Page => page,
    };
    let mut stats = read::stats(&repo.root, ids).map_err(|e| Failure::assert("load-stats", e))?;
    if ctx.bug.as_deref() == Some("skip-tip") {
        stats.remove(&ids[0]);
    }
    for id in ids {
        let patch = read::patch(&repo.root, id).map_err(|e| Failure::assert("load-patch", e))?;
        let files = stats
            .get(id)
            .ok_or_else(|| Failure::assert("stats-present", "missing requested commit"))?;
        expect_eq!(
            "stats-paths",
            files.iter().map(|f| &f.path).collect::<Vec<_>>(),
            patch.iter().map(|f| &f.path).collect::<Vec<_>>()
        );
    }
    expect_eq!("stats-count", stats.len(), ids.len());
    Ok(())
}

impl Host for History {
    type App = Repo;
    type Action = Step;
    type Reply = ();
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<Repo, Failure> {
        let repo = Repo::new();
        fs::write(repo.root.join("a"), "text\n").unwrap();
        repo.git(&["add", "a"]);
        repo.git(&["commit", "-m", "base"]);
        repo.git(&["mv", "a", "b\tfile"]);
        repo.git(&["commit", "-m", "first rename"]);
        repo.git(&["branch", "topic"]);
        // Git allows the parser's commit separator byte inside a path.
        repo.git(&["mv", "b\tfile", "c\x01file"]);
        repo.git(&["commit", "-m", "second rename"]);
        Ok(repo)
    }

    fn act(&self, repo: &mut Repo, step: Step, ctx: &HostCtx) -> Result<(), Failure> {
        self.round(repo, vec![step], ctx).map(|_| ())
    }

    fn round(&self, repo: &mut Repo, steps: Vec<Step>, ctx: &HostCtx) -> Result<Vec<()>, Failure> {
        // Resolve the visible page before dispatch so thread ordering cannot
        // change which commits this round checks.
        let page: Vec<String> = repo
            .git(&["rev-list", "-3", "topic"])
            .lines()
            .map(String::from)
            .collect();
        parallel_round(repo, steps, |repo, step| run(repo, &page, step, ctx))
    }
}

impl Test for History {
    type State = ();
    type Action = Step;
    fn info(&self) -> TestInfo {
        TestInfo {
            id: "history".into(),
            description: Some("History and patches agree as a branch advances".into()),
            max_steps: Some(10),
            bug: Some("skip-tip".into()),
            hosts: vec!["repo".into()],
            services: None,
            concurrency: Some(2),
            allow_pending: None,
            processes: None,
        }
    }
    fn state(&self) {}
    fn hosts(&self) -> Hosts {
        Hosts::new().host("repo", History)
    }
    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Step>> {
        [Step::Advance, Step::Latest, Step::Page]
            .map(Choice::exact)
            .into()
    }
    fn act(&self, w: &mut World<'_, ()>, action: Step) -> Result<(), Failure> {
        w.send("repo", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(History)])
}
