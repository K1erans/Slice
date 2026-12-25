//! Connectors: the reviewer's own commands that review feedback can be sent to, such as
//! resuming a Claude Code or Codex session or starting a T3 Code thread. Each is a command line
//! with placeholders ([`expand`]), run in a terminal or in the background on the machine that
//! holds the repository ([`run`]). They are stored per user, for every repository, with a log
//! of what was sent to each ([`log`], [`store`]).
//!
//! Sending is a small state machine on [`Connectors::send`]: the Send dialog
//! (`views/review/dialogs/send.rs`) shows it, [`poll`] finishes it.

pub mod expand;
mod feedback;
mod log;
mod markdown;
pub mod run;
mod store;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use serde::{Deserialize, Serialize};
use slice_core::harness::Harness;

use crate::guide::Severity;
use crate::local::{Backend, Location};
use crate::state::State;

pub use expand::{Expanded, Placeholder, Values, check, harness_name};
pub use feedback::{chapter_feedback, place_of, review_feedback};
pub use log::{Entry, Log, Outcome, Output};
pub use markdown::markdown;
pub use run::{Opener, background, inner, terminal_argv};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Opens the reviewer's terminal on the command.
    Terminal,
    /// Runs the command out of sight and keeps its output in the send log.
    Background,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Terminal => "Terminal",
            Mode::Background => "Background",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connector {
    pub id: String,
    pub name: String,
    pub command: String,
    pub mode: Mode,
    /// Whose newest session `{session}` names.
    #[serde(default)]
    pub session: Option<Harness>,
}

/// The templates Settings → Connectors offers: name, command, mode, session.
pub const TEMPLATES: [(&str, &str, Mode, Option<Harness>); 3] = [
    (
        "Claude Code",
        "claude --resume {session} {prompt}",
        Mode::Terminal,
        Some(Harness::Claude),
    ),
    (
        "Codex",
        "codex resume {session} {prompt}",
        Mode::Terminal,
        Some(Harness::Codex),
    ),
    (
        "T3 Code",
        "wino thread start {repo} -",
        Mode::Background,
        None,
    ),
];

impl Connector {
    /// A new connector from template `i` of [`TEMPLATES`], or an empty custom one past them.
    pub fn from_template(i: usize) -> Connector {
        let (name, command, mode, session) =
            TEMPLATES
                .get(i)
                .copied()
                .unwrap_or(("New connector", "", Mode::Background, None));
        Connector {
            id: new_id(),
            name: name.into(),
            command: command.into(),
            mode,
            session,
        }
    }
}

/// An id no other connector has: the clock and a counter, hashed.
fn new_id() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    blake3::hash(format!("{nanos}/{n}/{}", std::process::id()).as_bytes()).to_hex()[..12].to_owned()
}

/// One piece of feedback: a finding, or a comment on lines, a chapter or the whole change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// The fingerprint of everything below ([`Item::keyed`]): the send log knows the item by it.
    pub key: String,
    pub file: Option<String>,
    /// New-side lines, first and last.
    pub lines: Option<(u32, u32)>,
    pub severity: Option<Severity>,
    /// Who raised it: "Security (Claude · opus)". `None` for the reviewer's own comments.
    pub source: Option<String>,
    pub chapter: Option<String>,
    pub text: String,
}

impl Item {
    /// The item with its key set from its content. The same feedback gets the same key every
    /// time; any change to what it says or where makes it new.
    pub fn keyed(mut self) -> Item {
        let fields = serde_json::json!([
            self.file,
            self.lines,
            self.severity.map(Severity::label),
            self.source,
            self.chapter,
            self.text.trim(),
        ]);
        self.key = blake3::hash(fields.to_string().as_bytes()).to_hex()[..24].to_owned();
        self
    }
}

/// An AI review or Custom review finding as an item.
pub fn finding_item(f: &crate::ai::Finding) -> Item {
    Item {
        key: String::new(),
        file: Some(f.file.clone()),
        lines: Some((f.start, f.end)),
        severity: Some(f.severity),
        source: Some(format!(
            "{} ({})",
            f.source.reviewer,
            crate::views::review::job::engine_label(f.source.harness, f.source.model.as_deref())
        )),
        chapter: None,
        text: format!("{}\n\n{}", f.title, f.body),
    }
    .keyed()
}

/// Where feedback is about: the repository, and the branch and pull request it is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub location: Location,
    pub branch: String,
    pub pr: Option<u32>,
}

impl Place {
    /// The place as the send log keeps it: the repository and its pull request, or its branch.
    pub fn scope(&self) -> String {
        let target = match self.pr {
            Some(n) => serde_json::json!(n),
            None => serde_json::json!(self.branch),
        };
        serde_json::json!([self.location, target]).to_string()
    }
}

/// What a send carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Feedback {
    /// The review's title: "Refunds move to the ledger".
    pub title: String,
    /// What it is on: "Pull request #1482", "Local changes on kk/ledger".
    pub target: String,
    pub items: Vec<Item>,
    pub place: Place,
}

/// The open Send dialog's state.
pub struct Send {
    pub feedback: Feedback,
    /// Exactly what is sent ([`markdown`]).
    pub markdown: String,
    /// The picked connector's id.
    pub connector: Option<String>,
    pub phase: Phase,
}

pub enum Phase {
    Ready,
    /// This many of the items already reached the picked connector: Send again sends anyway.
    Confirm {
        already: usize,
    },
    Sending {
        rx: Receiver<Outcome>,
        cancel: Arc<AtomicBool>,
    },
    Done {
        name: String,
        outcome: Outcome,
    },
}

/// Connectors, their log, and a send in progress. Lives in `State::connectors`.
#[derive(Default)]
pub struct Connectors {
    pub list: Vec<Connector>,
    pub log: Log,
    /// Slice's config folder; `None` keeps everything in memory (tests, no home folder).
    pub dir: Option<PathBuf>,
    /// How Terminal mode opens a terminal; `None` is the reviewer's own ([`Opener::system`]).
    pub opener: Option<Opener>,
    pub send: Option<Send>,
    connectors_blocked: bool,
    log_blocked: bool,
    /// Entries recorded while the log on disk was blocked or unwritable, merged and persisted once it recovers.
    pending_log: Vec<Entry>,
}

impl Connectors {
    /// The saved connectors and log, from Slice's config folder.
    pub fn load() -> Connectors {
        match crate::theme::store::config_dir() {
            Some(dir) => Connectors::at(dir),
            None => Connectors::default(),
        }
    }

    /// The connectors saved in `dir`.
    pub fn at(dir: PathBuf) -> Connectors {
        let (list, connectors_blocked) = store::load_connectors(&dir);
        let (log, log_blocked) = store::load_log(&dir);
        Connectors {
            list,
            log,
            dir: Some(dir),
            connectors_blocked,
            log_blocked,
            ..Default::default()
        }
    }

    pub fn get(&self, id: &str) -> Option<&Connector> {
        self.list.iter().find(|c| c.id == id)
    }

    /// Saves the list. A failure leaves the connectors working until Slice quits.
    pub fn save(&self) -> Result<(), String> {
        if self.connectors_blocked {
            return Err(
                "Slice couldn't read or move aside the existing connectors file, so it wasn't overwritten."
                    .into(),
            );
        }
        match &self.dir {
            Some(dir) => store::save_connectors(dir, &self.list),
            None => Ok(()),
        }
    }

    fn save_log(&self) -> bool {
        if self.log_blocked {
            return false;
        }
        match &self.dir {
            Some(dir) => store::save_log(dir, &self.log).is_ok(),
            None => true,
        }
    }

    /// The log as saved: an automation may have sent something since it was read.
    /// Keeps the in-memory log when the file on disk is blocked, and merges any pending entries
    /// recorded while blocked once the file recovers.
    fn reload_log(&mut self) {
        if let Some(dir) = &self.dir {
            let (mut log, blocked) = store::load_log(dir);
            self.log_blocked = blocked;
            if !blocked {
                if !self.pending_log.is_empty() {
                    for entry in &self.pending_log {
                        log.record(entry.clone());
                    }
                    if store::save_log(dir, &log).is_ok() {
                        self.pending_log.clear();
                    }
                }
                self.log = log;
            }
        }
    }

    /// Adds `c` and saves.
    pub fn add(&mut self, c: Connector) -> Result<(), String> {
        self.list.push(c);
        self.save()
    }

    /// Changes connector `id` with `f`, and saves.
    pub fn edit(&mut self, id: &str, f: impl FnOnce(&mut Connector)) -> Result<(), String> {
        let Some(c) = self.list.iter_mut().find(|c| c.id == id) else {
            return Ok(());
        };
        f(c);
        self.save()
    }

    /// Removes connector `id`, and saves. What was sent to it stays in the log, so the same
    /// command added again still asks before sending something twice.
    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        self.list.retain(|c| c.id != id);
        self.save()
    }
}

// ---------------------------------------------------------------------------
// Sending

/// Opens the Send dialog on `feedback`, with the connector last sent to picked (else the first
/// one that can send).
pub fn open_send(s: &mut State, feedback: Feedback) {
    let c = &s.connectors;
    let last = c
        .log
        .entries
        .iter()
        .rev()
        .map(|e| e.connector.as_str())
        .find(|id| c.get(id).is_some_and(|c| check(c).is_ok()));
    let first = c
        .list
        .iter()
        .find(|c| check(c).is_ok())
        .map(|c| c.id.as_str());
    let connector = last.or(first).map(str::to_owned);
    let markdown = markdown(&feedback);
    s.connectors.send = Some(Send {
        feedback,
        markdown,
        connector,
        phase: Phase::Ready,
    });
}

/// Picks connector `id` in the open dialog.
pub fn pick(s: &mut State, id: &str) {
    if let Some(send) = s
        .connectors
        .send
        .as_mut()
        .filter(|x| !matches!(x.phase, Phase::Sending { .. }))
    {
        send.connector = Some(id.to_owned());
        send.phase = Phase::Ready;
    }
}

/// Send: asks first when some of the items already reached the picked connector.
pub fn send(s: &mut State) {
    s.connectors.reload_log();
    let c = &s.connectors;
    let Some(x) = c.send.as_ref().filter(|x| matches!(x.phase, Phase::Ready)) else {
        return;
    };
    let Some(connector) = x.connector.as_deref().and_then(|id| c.get(id)) else {
        return;
    };
    if c.log_blocked {
        let name = connector.name.clone();
        if let Some(x) = s.connectors.send.as_mut() {
            x.phase = Phase::Done {
                name,
                outcome: Outcome::Failed {
                    reason: LOG_BLOCKED_ERR.into(),
                    output: None,
                },
            };
        }
        return;
    }
    let already = c.log.already_sent(
        &connector.id,
        &connector.command,
        &x.feedback.place.scope(),
        &x.feedback.items,
    );
    if already > 0 {
        if let Some(x) = s.connectors.send.as_mut() {
            x.phase = Phase::Confirm { already };
        }
        return;
    }
    start(s);
}

const LOG_BLOCKED_ERR: &str =
    "Slice couldn't read or move aside the send log, so nothing was sent.";

/// "Send again", after the dialog said some items were sent there before.
pub fn send_again(s: &mut State) {
    s.connectors.reload_log();
    if s.connectors.log_blocked {
        let name = s
            .connectors
            .send
            .as_ref()
            .and_then(|x| x.connector.as_deref())
            .and_then(|id| s.connectors.get(id))
            .map_or_else(|| "the connector".to_owned(), |c| c.name.clone());
        if let Some(x) = s.connectors.send.as_mut() {
            x.phase = Phase::Done {
                name,
                outcome: Outcome::Failed {
                    reason: LOG_BLOCKED_ERR.into(),
                    output: None,
                },
            };
        }
        return;
    }
    if s.connectors
        .send
        .as_ref()
        .is_some_and(|x| matches!(x.phase, Phase::Confirm { .. }))
    {
        start(s);
    }
}

fn start(s: &mut State) {
    let opener = s.connectors.opener.clone().unwrap_or_else(Opener::system);
    let Some(x) = s.connectors.send.as_mut() else {
        return;
    };
    let Some(connector) = x
        .connector
        .as_deref()
        .and_then(|id| s.connectors.list.iter().find(|c| c.id == id))
        .cloned()
    else {
        return;
    };
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let (place, prompt, stop) = (x.feedback.place.clone(), x.markdown.clone(), cancel.clone());
    std::thread::spawn(move || {
        let backend = place.location.backend();
        let _ = tx.send(deliver(
            &connector, &place, &prompt, &opener, &backend, &stop,
        ));
    });
    x.phase = Phase::Sending { rx, cancel };
}

/// Sends `prompt` to `c`: fills its command in and runs it as its mode says. Blocking; the
/// dialog runs it on a thread.
pub fn deliver(
    c: &Connector,
    place: &Place,
    prompt: &str,
    opener: &Opener,
    backend: &Backend,
    cancel: &AtomicBool,
) -> Outcome {
    let failed = |reason: String| Outcome::Failed {
        reason,
        output: None,
    };
    let template = match check(c) {
        Ok(t) => t,
        Err(e) => return failed(e),
    };
    let root = place.location.path();
    let session = match c.session.filter(|_| template.uses(Placeholder::Session)) {
        Some(h) => match backend.session(root, &place.branch, h) {
            Ok(Some(id)) => Some(id),
            Ok(None) => {
                return failed(format!(
                    "No {} session was found in this repository.",
                    harness_name(h)
                ));
            }
            Err(e) => return failed(e),
        },
        None => None,
    };
    let values = Values {
        prompt: prompt.to_owned(),
        repo: root.to_string_lossy().into_owned(),
        branch: place.branch.clone(),
        pr: place.pr,
        session,
    };
    let Expanded { argv, stdin } = match template.fill(&values) {
        Ok(e) => e,
        Err(e) => return failed(e),
    };
    match c.mode {
        Mode::Terminal => {
            match run::launch(&terminal_argv(opener, inner(&place.location, &argv))) {
                Ok(()) => Outcome::Opened,
                Err(e) => failed(e),
            }
        }
        Mode::Background => {
            match backend.run_command(&background(&place.location, argv.clone(), stdin), cancel) {
                Ok(out) if out.code == Some(0) => Outcome::Sent {
                    output: Output::of(&out),
                },
                Ok(out) => {
                    let reason = match out.code {
                        Some(code) => format!("{} exited with code {code}.", argv[0]),
                        None => format!("{} was stopped by a signal.", argv[0]),
                    };
                    Outcome::Failed {
                        reason,
                        output: Some(Output::of(&out)),
                    }
                }
                Err(e) => failed(e),
            }
        }
    }
}

/// The send log saved in `dir`, for a send made off the UI thread.
/// Returns `Err` when an unreadable log could not be moved aside, so callers stop before delivering.
pub fn load_log(dir: &Path) -> Result<Log, String> {
    let (log, blocked) = store::load_log(dir);
    if blocked {
        Err(LOG_BLOCKED_ERR.into())
    } else {
        Ok(log)
    }
}

/// Records a send made off the UI thread (an automation's) in the log saved in `dir`.
pub fn record_sent(dir: &Path, c: &Connector, feedback: &Feedback, outcome: Outcome) {
    let (mut log, blocked) = store::load_log(dir);
    if blocked {
        return;
    }
    log.record(Entry {
        connector: c.id.clone(),
        command: c.command.clone(),
        scope: feedback.place.scope(),
        keys: feedback.items.iter().map(|i| i.key.clone()).collect(),
        at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        outcome,
    });
    let _ = store::save_log(dir, &log);
}

/// Cancel: stops a background send in flight, else closes the dialog.
pub fn cancel(s: &mut State) {
    match s.connectors.send.as_ref().map(|x| &x.phase) {
        Some(Phase::Sending { cancel, .. }) => cancel.store(true, Ordering::Release),
        _ => s.connectors.send = None,
    }
}

/// Closes the dialog, unless a send is in flight.
pub fn close(s: &mut State) {
    if !s
        .connectors
        .send
        .as_ref()
        .is_some_and(|x| matches!(x.phase, Phase::Sending { .. }))
    {
        s.connectors.send = None;
    }
}

/// Finishes a send once its thread answered: records it in the log. True when anything changed.
pub fn poll(s: &mut State) -> bool {
    let c = &mut s.connectors;
    let Some(x) = c.send.as_mut() else {
        return false;
    };
    let Phase::Sending { rx, .. } = &x.phase else {
        return false;
    };
    let outcome = match rx.try_recv() {
        Ok(o) => o,
        Err(TryRecvError::Empty) => return false,
        Err(TryRecvError::Disconnected) => Outcome::Failed {
            reason: "The send stopped unexpectedly.".into(),
            output: None,
        },
    };
    c.reload_log();
    let Some(x) = c.send.as_mut() else {
        return false;
    };
    let id = x.connector.clone().unwrap_or_default();
    let known = c.list.iter().find(|k| k.id == id);
    let name = known.map_or_else(|| "the connector".to_owned(), |k| k.name.clone());
    let command = known.map(|k| k.command.clone()).unwrap_or_default();
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let entry = Entry {
        connector: id,
        command,
        scope: x.feedback.place.scope(),
        keys: x.feedback.items.iter().map(|i| i.key.clone()).collect(),
        at,
        outcome: outcome.clone(),
    };
    c.log.record(entry.clone());
    x.phase = Phase::Done { name, outcome };
    if c.save_log() {
        c.pending_log.clear();
    } else {
        c.pending_log.push(entry);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_send_record_survives_log_blocking_and_recovery() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let mut s = State::new();
        s.connectors = Connectors::at(dir.clone());
        let conn = Connector {
            id: "c1".into(),
            name: "Echo".into(),
            command: "echo {prompt}".into(),
            mode: Mode::Background,
            session: None,
        };
        s.connectors.add(conn).unwrap();
        let feedback = Feedback {
            title: "Test".into(),
            target: "Local".into(),
            items: vec![
                Item {
                    key: String::new(),
                    file: Some("a.rs".into()),
                    lines: Some((1, 2)),
                    severity: None,
                    source: None,
                    chapter: None,
                    text: "Fix this".into(),
                }
                .keyed(),
            ],
            place: Place {
                location: Location::Local(dir.clone()),
                branch: "main".into(),
                pr: None,
            },
        };
        open_send(&mut s, feedback.clone());
        let (tx, rx) = mpsc::channel();
        tx.send(Outcome::Sent {
            output: Output {
                stdout: String::new(),
                stderr: String::new(),
                code: Some(0),
            },
        })
        .unwrap();
        s.connectors.send.as_mut().unwrap().phase = Phase::Sending {
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
        };

        // Block the send log while the send is in flight: malformed log + directory blocking `.bad`.
        let log_file = store::log_path(&dir);
        std::fs::create_dir_all(log_file.parent().unwrap()).unwrap();
        std::fs::write(&log_file, "{bad").unwrap();
        std::fs::create_dir(log_file.with_extension("json.bad")).unwrap();

        assert!(poll(&mut s));
        assert!(s.connectors.log_blocked);
        assert_eq!(s.connectors.pending_log.len(), 1);
        assert_eq!(std::fs::read_to_string(&log_file).unwrap(), "{bad");

        // Recover the log on disk; the next send must merge the pending record and ask to confirm.
        std::fs::remove_dir(log_file.with_extension("json.bad")).unwrap();
        std::fs::remove_file(&log_file).unwrap();
        open_send(&mut s, feedback);
        send(&mut s);
        assert!(matches!(
            s.connectors.send.as_ref().map(|x| &x.phase),
            Some(Phase::Confirm { already: 1 })
        ));
        assert!(s.connectors.pending_log.is_empty());
        assert_eq!(load_log(&dir).unwrap().entries.len(), 1);
    }
}
