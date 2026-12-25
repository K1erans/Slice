//! Codex's app-server session: JSON-RPC, one message per line, over the child's stdio. Proven
//! against codex-cli 0.177.3 (RUN/research/protocol.md).
use super::{
    JobErrorKind, JobOutput, JobRequest, Usage, classify, clean, error, progress,
    session::{Protocol, Step},
};
use crate::harness::Harness;
use serde_json::{Value, json};

/// The app-server without the features that reach past the read-only sandbox: ChatGPT apps
/// (the `codex_apps` MCP server), plugins with their MCP servers and hooks, the user's hooks,
/// and browser, computer and image tools.
pub(super) const ARGS: &[&str] = &[
    "app-server",
    "--disable",
    "apps",
    "--disable",
    "plugins",
    "--disable",
    "hooks",
    "--disable",
    "browser_use",
    "--disable",
    "computer_use",
    "--disable",
    "image_generation",
];

const INITIALIZE: u64 = 1;
const THREAD: u64 = 2;
/// The effective config, read to turn off each MCP server it names.
const CONFIG: u64 = 3;

pub(super) struct Codex {
    cwd: String,
    model: Option<String>,
    effort: Option<String>,
    schema: Option<Value>,
    next_id: u64,
    thread: Option<String>,
    turn: Option<String>,
    /// The first prompt, sent once the thread exists.
    pending: Option<String>,
    busy: bool,
    /// The turn's answer so far: the newest final answer, else the newest message.
    answer: Option<(bool, String)>,
    /// Whether the turn has shown a step, so reasoning summaries stay quiet.
    acted: bool,
    /// A non-retried error the server reported during the turn.
    error: Option<Value>,
    interrupt_id: Option<u64>,
    /// What the thread has used by its newest report. `None`: this turn reported nothing yet, or
    /// something odd.
    total: Option<Usage>,
    /// `total` when the turn began.
    before: Option<Usage>,
}

impl Codex {
    pub fn new(request: &JobRequest) -> Codex {
        Codex {
            cwd: request.cwd.to_string_lossy().into_owned(),
            model: request.model.clone(),
            effort: request.effort.clone(),
            schema: request.schema.clone(),
            next_id: 4,
            thread: None,
            turn: None,
            pending: None,
            busy: false,
            answer: None,
            acted: false,
            error: None,
            interrupt_id: None,
            total: Some(Usage::default()),
            before: None,
        }
    }

    fn turn_start(&mut self, prompt: &str) -> String {
        let id = self.next_id;
        self.next_id += 1;
        self.busy = true;
        self.turn = None;
        self.answer = None;
        self.acted = false;
        self.error = None;
        self.before = self.total.take();
        let mut params = json!({
            "threadId": self.thread,
            "input": [{"type": "text", "text": prompt}],
            "approvalPolicy": "never",
            "sandboxPolicy": {"type": "readOnly", "networkAccess": false},
        });
        if let Some(schema) = &self.schema {
            params["outputSchema"] = schema.clone();
        }
        if let Some(effort) = &self.effort {
            params["effort"] = json!(effort);
        }
        json!({"id": id, "method": "turn/start", "params": params}).to_string()
    }

    fn fail(&mut self, e: &Value) -> Step {
        self.busy = false;
        let message = e["message"].as_str().unwrap_or_default();
        let kind = kind(&e["codexErrorInfo"])
            .or_else(|| classify(message))
            .unwrap_or(JobErrorKind::Failed);
        Step::Error(error(Harness::Codex, kind, Some(message)))
    }

    /// Server requests: every approval is declined, anything else refused.
    fn answer_request(&self, id: &Value, method: &str) -> Step {
        let result = match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                json!({"decision": "decline"})
            }
            "execCommandApproval" | "applyPatchApproval" => json!({"decision": "denied"}),
            "mcpServer/elicitation/request" => json!({"action": "decline"}),
            _ => {
                return Step::Write(
                    json!({"id": id, "error": {"code": -32601,
                        "message": "Slice does not support this request."}})
                    .to_string(),
                );
            }
        };
        Step::Write(json!({"id": id, "result": result}).to_string())
    }

    fn ours(&self, params: &Value) -> bool {
        self.thread.as_deref().is_some() && params["threadId"].as_str() == self.thread.as_deref()
    }

    fn item(&mut self, item: &Value, started: bool) -> Vec<Step> {
        match (item["type"].as_str(), started) {
            (Some("commandExecution"), true) => {
                self.acted = true;
                let actions = item["commandActions"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                if actions.is_empty() {
                    let command = item["command"].as_str();
                    return vec![Step::Progress(progress("Bash", command, &self.cwd))];
                }
                actions
                    .iter()
                    .map(|a| {
                        let (tool, detail) = match a["type"].as_str() {
                            Some("read") => ("Read", a["path"].as_str()),
                            Some("listFiles") => ("List", a["path"].as_str()),
                            Some("search") => ("Search", a["query"].as_str()),
                            _ => ("Bash", None),
                        };
                        let detail = detail.or(a["command"].as_str());
                        Step::Progress(progress(tool, detail, &self.cwd))
                    })
                    .collect()
            }
            (Some("fileChange"), true) => {
                self.acted = true;
                item["changes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| Step::Progress(progress("Edit", c["path"].as_str(), &self.cwd)))
                    .collect()
            }
            (Some("agentMessage"), false) => {
                let text = item["text"].as_str().unwrap_or_default().to_owned();
                let last = item["phase"] == "final_answer";
                if last || !self.answer.as_ref().is_some_and(|(final_, _)| *final_) {
                    self.answer = Some((last, text));
                }
                Vec::new()
            }
            (Some("reasoning"), false) if !self.acted => {
                let summary = item["summary"]
                    .as_array()
                    .and_then(|s| s.last())
                    .and_then(Value::as_str)
                    .map(|s| clean(s, 120))
                    .filter(|s| !s.is_empty());
                summary.map(Step::Progress).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    /// The running turn's part of the thread's total.
    fn share(&self) -> Option<Usage> {
        let (total, before) = (self.total?, self.before?);
        Some(Usage {
            input: total.input.checked_sub(before.input)?,
            cached: total.cached.checked_sub(before.cached)?,
            output: total.output.checked_sub(before.output)?,
        })
    }

    fn completed(&mut self, turn: &Value) -> Step {
        self.busy = false;
        match turn["status"].as_str() {
            Some("completed") => {
                let text = self.answer.take().map(|(_, t)| t).unwrap_or_default();
                if text.trim().is_empty() {
                    return Step::Error(error(Harness::Codex, JobErrorKind::InvalidOutput, None));
                }
                let structured = self
                    .schema
                    .as_ref()
                    .and_then(|_| serde_json::from_str::<Value>(text.trim()).ok())
                    .filter(|v| v.is_object() || v.is_array());
                Step::Result(JobOutput {
                    structured,
                    text,
                    usage: self.share(),
                })
            }
            Some("failed") => {
                let e = Some(&turn["error"])
                    .filter(|e| e.is_object())
                    .or(self.error.as_ref())
                    .cloned()
                    .unwrap_or(Value::Null);
                self.fail(&e)
            }
            _ => Step::Error(error(
                Harness::Codex,
                JobErrorKind::Failed,
                Some("The turn was interrupted."),
            )),
        }
    }
}

/// A `tokenUsage.total`. Its input count includes the cached tokens.
fn usage(total: &Value) -> Option<Usage> {
    let count = |name: &str| total[name].as_u64();
    let cached = count("cachedInputTokens")?;
    Some(Usage {
        input: count("inputTokens")?.checked_sub(cached)?,
        cached,
        output: count("outputTokens")?,
    })
}

/// The kind a Codex error code names, if any.
fn kind(info: &Value) -> Option<JobErrorKind> {
    let status = |v: &Value| {
        v.as_object()
            .and_then(|o| o.values().next())
            .and_then(|inner| inner["httpStatusCode"].as_u64())
    };
    match info.as_str() {
        Some("unauthorized") => Some(JobErrorKind::SignedOut),
        Some(
            "usageLimitExceeded"
            | "rateLimitExceeded"
            | "serverOverloaded"
            | "sessionBudgetExceeded"
            | "apiKeySpendLimitExceeded"
            | "projectSpendLimitExceeded"
            | "organizationSpendLimitExceeded"
            | "flexUnavailable"
            | "policyCapacityUnavailable",
        ) => Some(JobErrorKind::Limited),
        Some(_) => None,
        None => match status(info) {
            Some(401 | 403) => Some(JobErrorKind::SignedOut),
            Some(429 | 503 | 529) => Some(JobErrorKind::Limited),
            _ => None,
        },
    }
}

impl Protocol for Codex {
    fn harness(&self) -> Harness {
        Harness::Codex
    }

    fn start(&mut self, prompt: &str) -> Vec<String> {
        self.pending = Some(prompt.to_owned());
        self.busy = true;
        vec![
            json!({"id": INITIALIZE, "method": "initialize", "params": {"clientInfo": {
                "name": "slice", "title": "Slice", "version": env!("CARGO_PKG_VERSION")}}})
            .to_string(),
        ]
    }

    fn line(&mut self, line: &str) -> Vec<Step> {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return Vec::new();
        };
        let id = &message["id"];
        let method = message["method"].as_str();
        let params = &message["params"];
        if !id.is_null() {
            if let Some(method) = method {
                return vec![self.answer_request(id, method)];
            }
            if message.get("error").is_some_and(|e| !e.is_null()) {
                if id.as_u64().is_some_and(|n| Some(n) == self.interrupt_id) {
                    return Vec::new();
                }
                return vec![self.fail(&message["error"])];
            }
            let result = &message["result"];
            return match id.as_u64() {
                Some(INITIALIZE) => vec![
                    Step::Write(json!({"method": "initialized"}).to_string()),
                    Step::Write(
                        json!({"id": CONFIG, "method": "config/read",
                            "params": {"cwd": self.cwd}})
                        .to_string(),
                    ),
                ],
                // Without the config, the servers it would start are unknown.
                Some(CONFIG) if !result["config"].is_object() => {
                    self.busy = false;
                    vec![Step::Error(error(
                        Harness::Codex,
                        JobErrorKind::InvalidOutput,
                        None,
                    ))]
                }
                Some(CONFIG) => {
                    // MCP tools run outside the sandbox, so every server the config names is
                    // off for this thread (an empty `mcp_servers` table would merge, not
                    // replace). Web search is off too.
                    let servers: serde_json::Map<String, Value> = result["config"]["mcp_servers"]
                        .as_object()
                        .into_iter()
                        .flat_map(|servers| servers.keys())
                        .map(|name| (name.clone(), json!({"enabled": false})))
                        .collect();
                    let mut params = json!({"cwd": self.cwd, "sandbox": "read-only",
                        "approvalPolicy": "never", "ephemeral": true,
                        "config": {"web_search": "disabled", "mcp_servers": servers}});
                    if let Some(model) = &self.model {
                        params["model"] = json!(model);
                    }
                    vec![Step::Write(
                        json!({"id": THREAD, "method": "thread/start", "params": params})
                            .to_string(),
                    )]
                }
                Some(THREAD) => {
                    self.thread = result["thread"]["id"].as_str().map(str::to_owned);
                    match (&self.thread, self.pending.take()) {
                        (Some(_), Some(prompt)) => vec![Step::Write(self.turn_start(&prompt))],
                        (None, _) => {
                            self.busy = false;
                            vec![Step::Error(error(
                                Harness::Codex,
                                JobErrorKind::InvalidOutput,
                                None,
                            ))]
                        }
                        _ => Vec::new(),
                    }
                }
                _ => {
                    if self.turn.is_none() {
                        self.turn = result["turn"]["id"].as_str().map(str::to_owned);
                    }
                    Vec::new()
                }
            };
        }
        if !self.ours(params) {
            return Vec::new();
        }
        match method {
            Some("turn/started") => {
                self.turn = params["turn"]["id"].as_str().map(str::to_owned);
                Vec::new()
            }
            Some("item/started") => self.item(&params["item"], true),
            Some("item/completed") => self.item(&params["item"], false),
            Some("error") if params["willRetry"] != true => {
                self.error = Some(params["error"].clone());
                Vec::new()
            }
            Some("thread/tokenUsage/updated") => {
                self.total = usage(&params["tokenUsage"]["total"]);
                Vec::new()
            }
            Some("turn/completed") if self.busy => vec![self.completed(&params["turn"])],
            _ => Vec::new(),
        }
    }

    fn send(&mut self, prompt: &str) -> Option<Vec<String>> {
        (!self.busy && self.thread.is_some()).then(|| vec![self.turn_start(prompt)])
    }

    fn interrupt(&mut self) -> Option<String> {
        let (thread, turn) = (self.thread.clone()?, self.turn.clone()?);
        if !self.busy {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.interrupt_id = Some(id);
        Some(
            json!({"id": id, "method": "turn/interrupt",
                "params": {"threadId": thread, "turnId": turn}})
            .to_string(),
        )
    }

    fn busy(&self) -> bool {
        self.busy
    }
}
