//! Claude Code's stream-json session: `claude -p` reading user messages and control requests
//! on stdin and writing one event per line on stdout. Proven against claude 2.1.337
//! (RUN/research/protocol.md).
use super::{
    JobErrorKind, JobOutput, JobRequest, Policy, SHELL_GUIDANCE, Usage, classify, error, progress,
    session::{Protocol, Step},
};
use crate::harness::Harness;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Reads and searches files, and Git that only reads. `Agent` runs subagents under the same lists.
const ALLOWED: &[&str] = &[
    "Agent",
    "Read",
    "Glob",
    "Grep",
    "Bash(git status:*)",
    "Bash(git diff:*)",
    "Bash(git log:*)",
    "Bash(git show:*)",
    "Bash(git blame:*)",
    "Bash(git merge-base:*)",
    "Bash(git rev-parse:*)",
    "Bash(git ls-files:*)",
    "Bash(git ls-tree:*)",
    "Bash(git branch)",
    "Bash(git branch --show-current)",
    "Bash(git remote)",
    "Bash(git remote -v)",
    "Bash(git remote get-url:*)",
];

const ALLOWED_PR: &[&str] = &["Bash(gh pr view:*)", "Bash(gh pr diff:*)"];

/// `gh pr view` and `gh pr diff` only for this repository's PRs, and never opening a browser: no `--web`/`-w` (or
/// `-cw`), no `-R`/`--repo`, no URL. `--comments` stays; its short form `-c` goes with `-cw`.
const DENIED_PR: &[&str] = &[
    "Bash(gh pr view -w*)",
    "Bash(gh pr view * -w*)",
    "Bash(gh pr view -c*)",
    "Bash(gh pr view * -c*)",
    "Bash(gh pr view *--web*)",
    "Bash(gh pr view -R*)",
    "Bash(gh pr view * -R*)",
    "Bash(gh pr view *--repo*)",
    "Bash(gh pr view *://*)",
    "Bash(gh pr diff -w*)",
    "Bash(gh pr diff * -w*)",
    "Bash(gh pr diff *--web*)",
    "Bash(gh pr diff -R*)",
    "Bash(gh pr diff * -R*)",
    "Bash(gh pr diff *--repo*)",
    "Bash(gh pr diff *://*)",
];

/// For a job in a clean copy: Git that lists or reaches stashes, reflogs and other branches, which the copy shares
/// with the checkout it was made from. A branch given by its bare name still gets through.
const DENIED_COPY: &[&str] = &[
    "Bash(git stash:*)",
    "Bash(git reflog:*)",
    "Bash(git branch:*)",
    "Bash(git *--all*)",
    "Bash(git *--branches*)",
    "Bash(git *--tags*)",
    "Bash(git *--remotes*)",
    "Bash(git *--glob*)",
    "Bash(git *--reflog*)",
    "Bash(git *--walk-reflogs*)",
    "Bash(git * -g*)",
    "Bash(git *--bisect*)",
    "Bash(git *--alternate-refs*)",
    // Lists objects no branch holds.
    "Bash(git *--disambiguate*)",
    "Bash(git *@{*)",
    // `:/text` is the newest commit on any branch whose message has the text.
    "Bash(git * :/*)",
    // Given a path outside the copy, `git diff` compares plain files, and `git blame -S` and `--ignore-revs-file` print
    // the lines of one. A shell spells a path in too many ways to deny them all. `git log -p`, `-L` and `git show` say
    // the same and never leave the repository. Claude Code allows read-only Git on its own, so a missing allow rule
    // isn't enough.
    "Bash(git diff:*)",
    "Bash(git blame:*)",
];

/// How a revision that names a ref outside the copy's own history starts: also denied after `..` and `^`.
const DENIED_COPY_REFS: &[&str] = &[
    "stash",
    "refs/",
    "heads/",
    "remotes/",
    "worktrees/",
    "main-worktree/",
];

/// Denied even where a broader allow rule or a user setting would match. Anything not allowed
/// is refused anyway in `dontAsk` mode; these close the gaps inside allowed prefixes.
const DENIED: &[&str] = &[
    "Edit",
    "Write",
    "NotebookEdit",
    "WebFetch",
    "WebSearch",
    "Bash(python:*)",
    "Bash(python3:*)",
    "Bash(node:*)",
    "Bash(npx:*)",
    "Bash(bun:*)",
    "Bash(bunx:*)",
    "Bash(sh:*)",
    "Bash(bash:*)",
    "Bash(zsh:*)",
    "Bash(curl:*)",
    "Bash(wget:*)",
    "Bash(git * --out*)",
    "Bash(git -c *)",
    "Bash(git --config-env*)",
    "Bash(git * --config-env*)",
    "Bash(git grep *)",
    "Bash(git ls-remote *)",
    // Git that reads files or repositories outside the checkout.
    "Bash(git * --no-index*)",
    "Bash(git -C *)",
    "Bash(git --git-dir*)",
    "Bash(git * --git-dir*)",
    "Bash(git --work-tree*)",
    "Bash(git * --work-tree*)",
    "Bash(gh api *)",
    // `--contents <file>` blames any file as the working copy (Git takes any unique prefix of `--contents`).
    "Bash(git blame --con*)",
    "Bash(git blame *--con*)",
    // Credentials a prompt in the checkout could ask the agent to read into its answer.
    "Read(~/.claude/.credentials.json)",
    "Read(~/.claude.json)",
    "Read(~/.codex/**)",
    "Read(~/.ssh/**)",
    "Read(~/.config/gh/**)",
    "Read(~/.aws/**)",
    "Read(~/.netrc)",
    "Read(~/.git-credentials)",
    "Read(~/.gnupg/**)",
    "Read(~/.config/gcloud/**)",
    "Read(~/.docker/config.json)",
    "Read(~/.kube/**)",
    // Slice's own settings: its Jev key file, guide preferences and jobs.
    "Read(~/.config/slice/**)",
];

/// No user, project or local settings: their allow rules, hooks and plugins could widen the
/// read-only policy. Sign-in does not need them (proven live).
const SETTINGS: &str = r#"{"disableAllHooks":true}"#;

/// The argv for `request`. `env` is the child's environment: a credential folder moved by
/// `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `GH_CONFIG_DIR`, `SLICE_CONFIG_DIR` or `XDG_CONFIG_HOME` is
/// denied where it is. Returns `Err` if a configured absolute path cannot be safely represented in
/// a permission rule, or if the clean-copy policy can't be kept, so the job never starts unprotected.
pub(super) fn args(
    request: &JobRequest,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Vec<String>, String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
    ]
    .map(String::from)
    .into();
    if let Some(schema) = &request.schema {
        args.extend(["--json-schema".into(), schema.to_string()]);
    }
    if let Some(model) = &request.model {
        args.extend(["--model".into(), model.clone()]);
    }
    if let Some(effort) = &request.effort {
        args.extend(["--effort".into(), effort.clone()]);
    }
    let mut allowed = ALLOWED.to_vec();
    let mut inside: Vec<String> = Vec::new();
    let mut denied: Vec<String> = DENIED.iter().map(|s| s.to_string()).collect();
    match &request.policy {
        Policy::ReadOnly => {}
        Policy::ReadOnlyPr => {
            allowed.extend(ALLOWED_PR);
            denied.extend(DENIED_PR.iter().map(|s| s.to_string()));
        }
        Policy::CleanCopy { checkout, skip } => {
            // `Read(path)` rules cover Glob and Grep too, which take no rules with a path of their own.
            allowed.retain(|rule| {
                !matches!(*rule, "Read" | "Glob" | "Grep") && !DENIED_COPY.contains(rule)
            });
            let copies = copy_paths(&request.cwd)?;
            inside = copies
                .iter()
                .map(|copy| format!("Read(/{copy}/**)"))
                .collect();
            denied.extend(skipped(&copies, skip));
            denied.extend(DENIED_COPY.iter().map(|s| s.to_string()));
            for name in DENIED_COPY_REFS {
                denied.extend([" ", "..", "^"].map(|before| format!("Bash(git *{before}{name}*)")));
            }
            denied.extend(outside_copy(checkout, &request.cwd)?);
        }
    }
    for (var, files) in [
        (
            "CLAUDE_CONFIG_DIR",
            &[".credentials.json", ".claude.json"][..],
        ),
        ("CODEX_HOME", &["**"]),
        ("GH_CONFIG_DIR", &["**"]),
        // Where Slice keeps its settings when the environment moves them (the app's `config_dir`).
        ("SLICE_CONFIG_DIR", &["**"]),
        ("XDG_CONFIG_HOME", &["slice/**"]),
    ] {
        // `//` starts an absolute path in a permission rule. If an absolute path contains
        // characters that break rule syntax or glob-match a different folder, refuse the job
        // instead of starting without a deny rule.
        let Some(dir) = env(var).filter(|d| d.starts_with('/')) else {
            continue;
        };
        if dir.contains([',', '(', ')', '\\', '*', '?', '[', ']', '\n']) {
            return Err(format!(
                "{var} contains characters that cannot be represented in a Claude permission rule."
            ));
        }
        let dir = dir.trim_end_matches('/');
        denied.extend(files.iter().map(|f| format!("Read(/{dir}/{f})")));
    }
    args.extend(
        [
            "--no-session-persistence",
            "--permission-mode",
            "dontAsk",
            "--tools",
            "Agent,Bash,Read,Glob,Grep",
            "--allowedTools",
            &allowed
                .into_iter()
                .chain(inside.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(","),
            "--disallowedTools",
            &denied.join(","),
            "--setting-sources",
            "",
            "--settings",
            SETTINGS,
            "--strict-mcp-config",
            "--append-system-prompt",
            SHELL_GUIDANCE,
        ]
        .map(String::from),
    );
    Ok(args)
}

/// The path of the clean copy at `copy` as a rule names it: as it was given, and as it is without symbolic links.
fn copy_paths(copy: &Path) -> Result<Vec<String>, &'static str> {
    let mut copies = vec![copy.to_owned()];
    copies.extend(fs::canonicalize(copy).ok().filter(|real| real != copy));
    let named = |copy: &PathBuf| {
        let path = copy.components().collect::<PathBuf>();
        // A `?` stands for any sign, so the rule would let the job into another folder.
        let path = path.to_str().filter(|p| in_rule(p) && !p.contains('?'));
        path.map(str::to_owned)
            .ok_or("The clean copy's folder name has a character that Slice can't use to keep the job in it.")
    };
    copies.iter().map(named).collect()
}

/// The rules that keep a job from the files that the globs `skip` match in the copy at any of `copies`. Globs mean the
/// same in a rule and in a setup file. One with a character that would end the rule has none.
fn skipped(copies: &[String], skip: &[String]) -> Vec<String> {
    let sayable = |glob: &&str| {
        !glob.is_empty()
            && !glob.contains([',', '(', ')', '\\', '['])
            && !glob.chars().any(char::is_control)
    };
    let globs = skip.iter().map(|glob| glob.trim()).filter(sayable);
    globs
        .flat_map(|glob| {
            copies
                .iter()
                .map(move |copy| format!("Read(/{copy}/{glob})"))
        })
        .collect()
}

/// The rules that keep a job in the clean copy at `copy` out of `checkout`. When the copy lies inside the checkout
/// (a home folder that is a repository), a deny rule for the checkout would hide the copy too, and no allow rule
/// beats it: everything beside the way down to the copy is denied instead, as it is now.
fn outside_copy(checkout: &Path, copy: &Path) -> Result<Vec<String>, &'static str> {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let (real_checkout, copy) = (real(checkout), real(copy));
    let hidden = match copy.strip_prefix(&real_checkout) {
        Err(_) => vec![PathBuf::new()],
        Ok(way) if way.as_os_str().is_empty() => {
            return Err("The clean copy is the repository folder itself.");
        }
        Ok(way) => beside(&real_checkout, way)
            .map_err(|_| "Slice could not read the repository folder around the clean copy.")?,
    };
    // A path through a symbolic link is denied as it was given and as it is.
    let mut checkouts = vec![checkout];
    if real_checkout != checkout {
        checkouts.push(&real_checkout);
    }
    let mut rules = Vec::new();
    for checkout in checkouts {
        for path in &hidden {
            // Joining an empty path would leave a slash at the end.
            let path = checkout.components().chain(path.components());
            let path = path.collect::<PathBuf>();
            let path = path
                .to_str()
                .filter(|p| in_rule(p))
                .ok_or("The repository folder's name has a character that Slice can't use to keep the job out of it.")?;
            rules.extend([format!("Read(/{path})"), format!("Read(/{path}/**)")]);
        }
    }
    Ok(rules)
}

/// Everything in `top` that isn't on `way`, the path from it down to a folder, as paths from `top`.
fn beside(top: &Path, way: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut here = PathBuf::new();
    for step in way {
        for entry in fs::read_dir(top.join(&here))? {
            let name = entry?.file_name();
            if name != step {
                found.push(here.join(name));
            }
        }
        here.push(step);
    }
    Ok(found)
}

/// Whether a permission rule can name this absolute path: a comma or parenthesis would end the rule, and the rest
/// would match something else.
fn in_rule(path: &str) -> bool {
    path.starts_with('/')
        && !path.contains([',', '(', ')', '\\', '*', '['])
        && !path.chars().any(char::is_control)
}

/// The tokens on a `result` event. What the tool wrote to its cache was read for the first time.
fn usage(usage: &Value) -> Option<Usage> {
    let count = |name: &str| usage[name].as_u64();
    Some(Usage {
        input: count("input_tokens")?.checked_add(count("cache_creation_input_tokens")?)?,
        cached: count("cache_read_input_tokens")?,
        output: count("output_tokens")?,
    })
}

pub(super) struct Claude {
    cwd: String,
    busy: bool,
}

impl Claude {
    pub fn new(request: &JobRequest) -> Claude {
        Claude {
            cwd: request.cwd.to_string_lossy().into_owned(),
            busy: false,
        }
    }

    fn user(&mut self, prompt: &str) -> String {
        self.busy = true;
        json!({
            "type": "user",
            "message": {"role": "user", "content": prompt},
            "parent_tool_use_id": null,
            "session_id": "",
        })
        .to_string()
    }

    fn result(&mut self, event: &Value) -> Step {
        self.busy = false;
        let text = event["result"].as_str().unwrap_or_default();
        if event["is_error"].as_bool() != Some(false) {
            if event["subtype"] == "error_max_structured_output_retries" {
                return Step::Error(error(Harness::Claude, JobErrorKind::InvalidOutput, None));
            }
            // The API's status names the kind; the text only when there is none.
            let kind = match event["api_error_status"].as_u64() {
                Some(401 | 403) => Some(JobErrorKind::SignedOut),
                Some(429 | 503 | 529) => Some(JobErrorKind::Limited),
                _ => None,
            };
            let kind = kind
                .or_else(|| {
                    let errors: Vec<&str> = event["errors"]
                        .as_array()
                        .map(|e| e.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    classify(&format!("{text} {}", errors.join(" ")))
                })
                .unwrap_or(JobErrorKind::Failed);
            return Step::Error(error(Harness::Claude, kind, Some(text)));
        }
        let structured = Some(&event["structured_output"])
            .filter(|v| !v.is_null())
            .cloned();
        if structured.is_none() && text.trim().is_empty() {
            return Step::Error(error(Harness::Claude, JobErrorKind::InvalidOutput, None));
        }
        Step::Result(JobOutput {
            structured,
            text: text.to_owned(),
            usage: usage(&event["usage"]),
        })
    }
}

impl Protocol for Claude {
    fn harness(&self) -> Harness {
        Harness::Claude
    }

    fn start(&mut self, prompt: &str) -> Vec<String> {
        vec![self.user(prompt)]
    }

    fn line(&mut self, line: &str) -> Vec<Step> {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            return Vec::new();
        };
        match event["type"].as_str() {
            Some("assistant") => event["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|block| block["type"] == "tool_use")
                .filter_map(|block| {
                    let name = block["name"].as_str()?;
                    // The schema answer arrives as a tool call; it is not a step of the work.
                    if name == "StructuredOutput" {
                        return None;
                    }
                    let input = &block["input"];
                    let detail = ["command", "file_path", "pattern", "description"]
                        .iter()
                        .find_map(|k| input[k].as_str());
                    Some(Step::Progress(progress(name, detail, &self.cwd)))
                })
                .collect(),
            // One answer per turn: a repeated result line adds nothing.
            Some("result") if self.busy => vec![self.result(&event)],
            // Only a host that asked for permission prompts gets them; refuse any that come.
            Some("control_request") => {
                let id = &event["request_id"];
                let response = if event["request"]["subtype"] == "can_use_tool" {
                    json!({"subtype": "success", "request_id": id, "response": {
                        "behavior": "deny", "message": "Slice allows read-only tools only."}})
                } else {
                    json!({"subtype": "error", "request_id": id, "error": "Not supported."})
                };
                vec![Step::Write(
                    json!({"type": "control_response", "response": response}).to_string(),
                )]
            }
            _ => Vec::new(),
        }
    }

    fn send(&mut self, prompt: &str) -> Option<Vec<String>> {
        (!self.busy).then(|| vec![self.user(prompt)])
    }

    fn interrupt(&mut self) -> Option<String> {
        self.busy.then(|| {
            json!({"type": "control_request", "request_id": "slice-interrupt",
                "request": {"subtype": "interrupt"}})
            .to_string()
        })
    }

    fn busy(&self) -> bool {
        self.busy
    }
}
