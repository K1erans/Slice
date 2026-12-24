//! Git in the user's repository with nothing of the user's running or changing: no hooks, no filters, no file system
//! monitor, no reflogs, no change to the configuration.

use super::super::files::full_id;
use crate::Result;
use crate::command::{failure, git, run};
use std::path::Path;

/// Settings that win over the repository's in every command here.
const QUIET: &[(&str, &str)] = &[
    ("core.hooksPath", "/dev/null"),
    ("core.fsmonitor", "false"),
    ("core.logAllRefUpdates", "false"),
    // A link becomes a small text file instead of a way out of the copy.
    ("core.symlinks", "false"),
    ("core.autocrlf", "false"),
    ("core.sparseCheckout", "false"),
    ("submodule.recurse", "false"),
    // `git worktree add` would write `extensions.relativeWorktrees` to the repository's config.
    ("worktree.useRelativePaths", "false"),
    // A bundle's branches would go to `refs/bundles`, and its token to the config.
    ("fetch.bundleURI", ""),
];

/// Where Git runs, and the options before the command's name.
pub struct Quiet<'a> {
    dir: &'a Path,
    options: Vec<String>,
}

impl<'a> Quiet<'a> {
    /// Git in the checkout at `dir`.
    pub fn checkout(dir: &'a Path) -> Result<Quiet<'a>> {
        Quiet::new(dir, Vec::new())
    }

    /// Git in the repository whose shared `.git` folder is `dir`, whichever of its checkouts are left.
    pub fn repository(dir: &'a Path) -> Result<Quiet<'a>> {
        let path = dir.to_str().ok_or("The repository's path isn't UTF-8.")?;
        Quiet::new(dir, vec![format!("--git-dir={path}")])
    }

    fn new(dir: &'a Path, options: Vec<String>) -> Result<Quiet<'a>> {
        let mut quiet = Quiet { dir, options };
        for (key, value) in QUIET {
            quiet.set(key, value)?;
        }
        // Filters, and hooks named in the config, which `core.hooksPath` doesn't turn off.
        let named = r"^(filter\..*\.(smudge|process|required)|hook\..*\.(command|event))$";
        let args = ["config", "--null", "--name-only", "--get-regexp", named];
        let found = quiet.run(&args)?;
        // Git exits 1 when there are none.
        if !found.status.success() && found.status.code() != Some(1) {
            return Err(failure(&found));
        }
        let keys = String::from_utf8(found.stdout).map_err(|_| "Non-UTF-8 Git configuration.")?;
        for key in keys.split_terminator('\0') {
            match key.rsplit_once('.') {
                Some((hook, "command" | "event")) => {
                    quiet.set(&format!("{hook}.enabled"), "false")?
                }
                Some((_, "required")) => quiet.set(key, "false")?,
                _ => quiet.set(key, "")?,
            }
        }
        Ok(quiet)
    }

    fn set(&mut self, key: &str, value: &str) -> Result<()> {
        // Git would end the key at the first `=` and leave the setting on.
        if key.contains('=') {
            return Err(format!(
                "Slice can't turn off the Git setting “{key}” because of the = in its name. Rename it, then try again."
            ));
        }
        self.options.extend(["-c".into(), format!("{key}={value}")]);
        Ok(())
    }

    fn all<'b>(&'b self, args: &[&'b str]) -> Vec<&'b str> {
        self.options
            .iter()
            .map(String::as_str)
            .chain(args.iter().copied())
            .collect()
    }

    pub fn run(&self, args: &[&str]) -> Result<std::process::Output> {
        run(self.dir, &self.all(args), None)
    }

    /// What Git printed, without the last newline.
    pub fn text(&self, args: &[&str]) -> Result<String> {
        git(self.dir, &self.all(args)).map(|text| text.trim_end_matches('\n').to_owned())
    }

    /// The full id of the commit `name` stands for, when the repository has it.
    pub fn commit(&self, name: &str) -> Option<String> {
        let name = format!("{name}^{{commit}}");
        let id = self
            .text(&["rev-parse", "--verify", "--quiet", &name])
            .ok()?;
        full_id(&id).then_some(id)
    }

    /// The remote to read: `origin`, or the only one there is.
    pub fn remote(&self) -> Result<Option<String>> {
        let args = [
            "config",
            "--null",
            "--name-only",
            "--get-regexp",
            r"^remote\..*\.url$",
        ];
        let found = self.run(&args)?;
        if !found.status.success() && found.status.code() != Some(1) {
            return Err(failure(&found));
        }
        let keys = String::from_utf8(found.stdout).map_err(|_| "Non-UTF-8 Git configuration.")?;
        let mut names: Vec<&str> = keys
            .split_terminator('\0')
            .filter_map(|key| key.strip_prefix("remote.")?.strip_suffix(".url"))
            .collect();
        names.sort();
        names.dedup();
        match names[..] {
            [] => Ok(None),
            [one] => Ok(Some(one.into())),
            _ if names.contains(&"origin") => Ok(Some("origin".into())),
            _ => Err("This repository has several remotes and none is named origin, so Slice can't tell which one to read. Rename the main one to origin, then try again.".into()),
        }
    }

    /// The default branch this repository remembers for `remote`.
    pub fn remembered(&self, remote: &str) -> Option<String> {
        let folder = format!("refs/remotes/{remote}/");
        let head = self
            .text(&["symbolic-ref", "--quiet", &format!("{folder}HEAD")])
            .ok()?;
        head.strip_prefix(&folder).map(str::to_owned)
    }

    /// The default branch `remote` names now, else its `main` or `master`.
    pub fn ask(&self, remote: &str) -> Result<String> {
        let (main, master) = ("refs/heads/main", "refs/heads/master");
        let asked = self.text(&["ls-remote", "--symref", "--", remote, "HEAD", main, master]);
        if let Ok(list) = &asked {
            // "ref: refs/heads/trunk\tHEAD", then "<id>\t<ref>" lines.
            let lines = || list.lines().filter_map(|line| line.split_once('\t'));
            let head = lines()
                .filter(|(_, name)| *name == "HEAD")
                .find_map(|(to, _)| to.strip_prefix("ref: refs/heads/"));
            let usual = || {
                ["main", "master"]
                    .into_iter()
                    .find(|b| lines().any(|(_, name)| name.strip_prefix("refs/heads/") == Some(b)))
            };
            if let Some(branch) = head.or_else(usual) {
                return Ok(branch.into());
            }
        }
        ["main", "master"]
            .into_iter()
            .find(|b| self.commit(&format!("refs/remotes/{remote}/{b}")).is_some())
            .map(str::to_owned)
            .ok_or_else(|| match asked {
                Err(e) => unreachable_remote(remote, &e),
                Ok(_) => format!(
                    "{remote} has no default branch. Push a commit to it, or run `git remote set-head {remote} <branch>` to name one, then try again."
                ),
            })
    }

    /// The default branch of a repository without a remote.
    pub fn local(&self) -> Result<String> {
        let exists = |name: &str| self.commit(&format!("refs/heads/{name}")).is_some();
        let set = self
            .text(&["config", "--get", "init.defaultBranch"])
            .unwrap_or_default();
        if let Some(name) = [set.as_str(), "main", "master"]
            .into_iter()
            .find(|name| !name.is_empty() && exists(name))
        {
            return Ok(name.into());
        }
        let args = [
            "for-each-ref",
            "--count=2",
            "--format=%(refname)",
            "refs/heads/",
        ];
        let list = self.text(&args)?;
        let names: Vec<_> = list
            .lines()
            .filter_map(|l| l.strip_prefix("refs/heads/"))
            .collect();
        match names[..] {
            [] => Err("This repository has no commits on a branch yet. Make a first commit, then try again.".into()),
            [only] => Ok(only.into()),
            _ => Err("Slice can't tell which branch is the default. Run `git config init.defaultBranch <branch>` in the repository to name it, then try again.".into()),
        }
    }

    /// Fetches the default branch of `remote` to `to`, and nothing else. Returns the branch and its newest commit.
    pub fn fetch(&mut self, remote: &str, to: &str) -> Result<(String, String)> {
        self.set(&format!("remote.{remote}.followRemoteHEAD"), "never")?;
        let remembered = self.remembered(remote);
        let mut branch = match &remembered {
            Some(branch) => branch.clone(),
            None => self.ask(remote)?,
        };
        let mut fetched = self.fetch_branch(remote, &branch, to);
        // Renamed or deleted on the remote since this repository last looked.
        if remembered.is_some()
            && fetched
                .as_ref()
                .is_err_and(|e| e.contains("couldn't find remote ref"))
        {
            branch = self.ask(remote)?;
            fetched = self.fetch_branch(remote, &branch, to);
        }
        fetched.map_err(|e| unreachable_remote(remote, &e))?;
        let commit = self
            .commit(to)
            .ok_or("Git fetched the default branch, but its commit is missing.")?;
        Ok((branch, commit))
    }

    fn fetch_branch(&self, remote: &str, branch: &str, to: &str) -> Result<String> {
        self.text(&[
            "fetch",
            "--quiet",
            "--refmap=",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-prune",
            "--no-prune-tags",
            "--no-recurse-submodules",
            "--no-auto-maintenance",
            "--no-write-commit-graph",
            // A partial clone's own filter would leave the new files behind, and nothing here may fetch them later.
            "--no-filter",
            "--",
            remote,
            &format!("+refs/heads/{branch}:{to}"),
        ])
    }

    /// Fills the new, empty worktree here with the files of its commit.
    pub fn fill(&self) -> Result<()> {
        let filled = self.text(&["reset", "--hard", "--quiet"]);
        filled.map(|_| ()).map_err(|e| {
            let partial = ["config", "--get-regexp", r"^remote\..*\.promisor$"];
            if self.text(&partial).is_ok() {
                return format!(
                    "This repository is a partial clone, and some files of its default branch aren't on this machine. Run `git fetch --refetch --no-filter` in it, then try again. Git said: {e}"
                );
            }
            e
        })
    }
}

fn unreachable_remote(remote: &str, error: &str) -> String {
    format!(
        "Slice couldn't fetch the default branch from {remote}. Check your connection and that `git fetch {remote}` works, then try again. Git said: {error}"
    )
}
