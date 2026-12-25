//! Claude Code's stream-json session: `claude -p` reading user messages and control requests
//! on stdin and writing one event per line on stdout. Proven against claude 2.1.337
//! (RUN/research/protocol.md).
use super::{
    JobErrorKind, JobOutput, JobRequest, Policy, SHELL_GUIDANCE, classify, error, progress,
    session::{Protocol, Step},
};
use crate::harness::Harness;
use serde_json::{Value, json};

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
/// a permission rule, so the job never starts with an unprotected credential folder.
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
    if request.policy == Policy::ReadOnlyPr {
        allowed.extend(ALLOWED_PR);
    }
    let mut denied: Vec<String> = DENIED.iter().map(|s| s.to_string()).collect();
    if request.policy == Policy::ReadOnlyPr {
        denied.extend(DENIED_PR.iter().map(|s| s.to_string()));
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
            &allowed.join(","),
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
