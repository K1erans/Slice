//! The client's `Connection` against a scripted Slice server that misbehaves on demand.
//!
//! The product's own `connection.rs` (plus the `ssh.rs` and `script.rs` it uses) is included
//! unchanged. Its "ssh" is this binary run as a bridge (`--pipe SOCK`): the bridge copies its
//! stdin and stdout to a Unix socket that an in-process server owns, so the server can answer in
//! any order, twice, with a stray id or the wrong variant, send garbage, stall, or die, and the
//! bridge process stands in for the ssh child that the connection kills and waits for.
#![allow(dead_code, unused_imports)]

mod local {
    pub type Result<T> = std::result::Result<T, String>;
}
#[path = "rp-conn/remote.rs"]
mod remote;
use remote::connection::Connection;
use remote::{Host as SshHost, Transport};

include!("rp-conn/rig.rs");

type Outcome = Arc<Mutex<Option<Result<Response, String>>>>;

struct Caller {
    tag: String,
    slot: usize,
    outcome: Outcome,
    thread: Option<JoinHandle<()>>,
    short: bool,
}

struct Slot {
    conn: Option<Arc<Connection>>,
    session: usize,
    /// What the model did to end this connection, if anything.
    ended_by: Option<&'static str>,
    /// Closed only on the server's side, the bridge left running.
    lingering: bool,
}

struct Rig {
    dir: PathBuf,
    exe: PathBuf,
    server: Arc<Server>,
    slots: Vec<Slot>,
    callers: Vec<Caller>,
    next: usize,
    baseline: usize,
    stalled: bool,
    leak: bool,
    pids: Vec<u32>,
}

fn ssh_host() -> SshHost {
    SshHost("testhost".into())
}

impl Rig {
    fn live(&self) -> Option<usize> {
        self.slots.iter().rposition(|s| s.ended_by.is_none())
    }

    fn open_slot(&mut self, style: Style, extra: &[&str]) -> Result<usize, Failure> {
        lk(&self.server.hub).style = Some(style);
        let before = lk(&self.server.hub).sessions.len();
        let mut leading: Vec<std::ffi::OsString> =
            vec!["--pipe".into(), self.server.path.clone().into()];
        leading.extend(extra.iter().map(Into::into));
        let transport = Transport {
            program: self.exe.clone().into(),
            leading,
        };
        let conn = Connection::start(&transport, &ssh_host(), "true")
            .map_err(|e| Failure::assert("start", e))?;
        let got = self
            .server
            .wait(NOTICE, |h| (h.sessions.len() > before).then_some(()));
        if got.is_none() {
            return fail("bridge-connects", "the bridge never reached the server".into());
        }
        let session = before;
        let (pid, grand) = {
            let hub = lk(&self.server.hub);
            (hub.sessions[session].pid, hub.sessions[session].grand)
        };
        self.pids.extend([pid, grand]);
        self.slots.push(Slot {
            conn: Some(conn),
            session,
            ended_by: None,
            lingering: false,
        });
        Ok(self.slots.len() - 1)
    }

    fn call(&mut self, slot: usize, timeout: Duration) -> Result<usize, Failure> {
        let Some(conn) = self.slots[slot].conn.clone() else {
            return fail("model", "the slot's connection is gone".into());
        };
        let tag = format!("/req/{}", self.next);
        self.next += 1;
        let outcome: Outcome = Arc::default();
        let (c, o, t) = (conn, outcome.clone(), tag.clone());
        let thread = std::thread::Builder::new()
            .name(format!("caller{}", self.next))
            .spawn(move || {
                let request = Request::Snapshot { path: t.into() };
                let result = c.call(&request, timeout);
                *lk(&o) = Some(result);
                drop(c);
            })
            .unwrap();
        self.callers.push(Caller {
            tag,
            slot,
            outcome,
            thread: Some(thread),
            short: timeout < LONG,
        });
        Ok(self.callers.len() - 1)
    }

    /// Waits until the server has seen the request or the caller has its outcome.
    fn reaches(&self, caller: usize) -> Result<(), Failure> {
        let c = &self.callers[caller];
        let session = self.slots[c.slot].session;
        let tag = c.tag.clone();
        let out = c.outcome.clone();
        let seen = |h: &mut Hub| {
            (h.sessions[session].seen.iter().any(|s| s.tag == tag) || lk(&out).is_some())
                .then_some(())
        };
        // The outcome isn't signalled on the hub's condvar, so poll between waits.
        let end = Instant::now() + NOTICE;
        loop {
            if self.server.wait(Duration::from_millis(20), seen).is_some() {
                return Ok(());
            }
            if Instant::now() >= end {
                return fail(
                    "request-reaches-server",
                    format!("{tag} was neither seen by the server nor failed within {NOTICE:?}"),
                );
            }
        }
    }

    fn unanswered(&self, slot: usize) -> Vec<(u64, String)> {
        let hub = lk(&self.server.hub);
        let sess = &hub.sessions[self.slots[slot].session];
        sess.seen
            .iter()
            .filter(|s| s.answers.is_empty())
            .map(|s| (s.id, s.tag.clone()))
            .collect()
    }

    fn answered(&self, slot: usize) -> Vec<(u64, String)> {
        let hub = lk(&self.server.hub);
        let sess = &hub.sessions[self.slots[slot].session];
        sess.seen
            .iter()
            .filter(|s| !s.answers.is_empty())
            .map(|s| (s.id, s.tag.clone()))
            .collect()
    }

    fn first_answer(&self, slot: usize, tag: &str) -> Option<Value> {
        let hub = lk(&self.server.hub);
        hub.sessions[self.slots[slot].session]
            .seen
            .iter()
            .find(|s| s.tag == tag)
            .and_then(|s| s.answers.first().cloned())
    }

    fn caller_of(&self, slot: usize, tag: &str) -> Option<usize> {
        self.callers
            .iter()
            .position(|c| c.slot == slot && c.tag == tag)
    }

    /// Everything the product promises after each action.
    fn verify(&mut self) -> Result<(), Failure> {
        for slot in 0..self.slots.len() {
            let conn = self.slots[slot].conn.clone();
            let ended = self.slots[slot].ended_by;
            let session = self.slots[slot].session;
            if let (Some(conn), Some(how)) = (&conn, ended) {
                // Every in-flight caller gets an error, and the connection says it is over.
                if !until(NOTICE, || !conn.alive()) {
                    return fail(
                        "ended-connection-not-alive",
                        format!("{how}: alive() is still true {NOTICE:?} after the end"),
                    );
                }
                let mine: Vec<usize> = (0..self.callers.len())
                    .filter(|&i| self.callers[i].slot == slot)
                    .collect();
                for i in mine {
                    let out = self.callers[i].outcome.clone();
                    if !until(NOTICE, || lk(&out).is_some()) {
                        return fail(
                            "caller-hangs-after-end",
                            format!("{how}: {} still blocked {NOTICE:?} after the connection ended", self.callers[i].tag),
                        );
                    }
                }
                // Sending after the end: an error, at once.
                let c = conn.clone();
                match bounded(NOTICE, move || {
                    (
                        c.send(&Request::Snapshot { path: "/late".into() }).map(|_| ()),
                        c.call(&Request::Snapshot { path: "/late".into() }, LONG).map(|_| ()),
                    )
                }) {
                    None => {
                        return fail(
                            "send-after-end-blocks",
                            format!("{how}: send/call on an ended connection blocked"),
                        );
                    }
                    Some((a, b)) => {
                        if a.is_ok() || b.is_ok() {
                            return fail(
                                "send-after-end-succeeds",
                                format!("{how}: send ok={} call ok={}", a.is_ok(), b.is_ok()),
                            );
                        }
                    }
                }
                // No child outlives its connection's end (a bridge may only linger on purpose).
                if !self.slots[slot].lingering {
                    let pid = lk(&self.server.hub).sessions[session].pid;
                    if !until(NOTICE, || !running(pid)) {
                        return fail(
                            "child-outlives-connection",
                            format!("{how}: the ssh child still runs after the connection ended"),
                        );
                    }
                }
            } else if let Some(conn) = &conn {
                if !conn.alive() {
                    return fail(
                        "connection-ended-without-cause",
                        format!("slot {slot} reports dead though nothing ended it"),
                    );
                }
            }
        }
        // Each outcome is exactly what the server said to that caller's id.
        for i in 0..self.callers.len() {
            let (slot, tag, short) = {
                let c = &self.callers[i];
                (c.slot, c.tag.clone(), c.short)
            };
            let answer = self.first_answer(slot, &tag);
            let ended = self.slots[slot].ended_by;
            if answer.is_some() {
                let out = self.callers[i].outcome.clone();
                // An answer sent to a live connection must reach its caller.
                if ended.is_none() && !until(NOTICE, || lk(&out).is_some()) {
                    return fail(
                        "answer-lost",
                        format!("{tag} was answered on a live connection and is still waiting"),
                    );
                }
            }
            let outcome = lk(&self.callers[i].outcome).clone();
            match outcome {
                None => {}
                Some(Ok(reply)) => {
                    let got = serde_json::to_value(&reply).unwrap();
                    match &answer {
                        Some(want) if *want == got => {}
                        Some(want) => {
                            return fail(
                                "wrong-reply",
                                format!("{tag} got {got} but the server's first reply to it was {want}"),
                            );
                        }
                        None => {
                            return fail(
                                "reply-from-nowhere",
                                format!("{tag} got {got}, which the server never sent to it"),
                            );
                        }
                    }
                }
                Some(Err(e)) => {
                    if e.is_empty() {
                        return fail("empty-error", format!("{tag} failed with no text"));
                    }
                    if ended.is_none() && !short {
                        return fail(
                            "spurious-error",
                            format!("{tag} failed ({e}) though nothing ended its connection"),
                        );
                    }
                }
            }
        }
        Ok(())
    }

    fn end(&mut self, slot: usize, how: &'static str) {
        self.slots[slot].ended_by = Some(how);
    }

    fn finish_checks(&mut self, kill: bool) -> Result<(), Failure> {
        // Every caller must be able to finish.
        if kill {
            for slot in 0..self.slots.len() {
                let session = self.slots[slot].session;
                let (pid, grand) = {
                    let hub = lk(&self.server.hub);
                    (hub.sessions[session].pid, hub.sessions[session].grand)
                };
                kill9(pid);
                kill9(grand);
                self.end_if_live(slot, "finish-kill");
            }
        } else {
            // Answer everything still open, then let the product close up on its own.
            for slot in 0..self.slots.len() {
                if self.slots[slot].ended_by.is_some() {
                    continue;
                }
                let session = self.slots[slot].session;
                for (id, tag) in self.unanswered(slot) {
                    self.server.reply(
                        session,
                        id,
                        &Response::Snapshot(Err(format!("ans:{tag}"))),
                    );
                }
            }
        }
        for i in 0..self.callers.len() {
            let out = self.callers[i].outcome.clone();
            if !until(NOTICE, || lk(&out).is_some()) {
                return fail(
                    "caller-blocks-forever",
                    format!("{} never returned after the server was gone or answered", self.callers[i].tag),
                );
            }
        }
        self.verify()?;
        for c in &mut self.callers {
            if let Some(t) = c.thread.take() {
                let _ = t.join();
            }
        }
        // Drop the connections: the product must stop its child and its threads.
        let pids = self.pids.clone();
        for slot in &mut self.slots {
            // Test-only fault: the last reference to a connection is never released.
            if self.leak {
                std::mem::forget(slot.conn.take());
            }
            slot.conn = None;
        }
        for pid in pids {
            if !until(NOTICE, || !exists(pid)) {
                return fail(
                    "child-leaked-after-drop",
                    format!("a process (ssh stand-in or its helper) still exists after every Connection was dropped; state {:?}", proc_state(pid)),
                );
            }
        }
        if !until(NOTICE, || unnamed_threads() <= self.baseline) {
            return fail(
                "thread-leaked-after-drop",
                format!(
                    "{} product threads remain after every Connection was dropped (baseline {})",
                    unnamed_threads(),
                    self.baseline
                ),
            );
        }
        Ok(())
    }

    fn end_if_live(&mut self, slot: usize, how: &'static str) {
        if self.slots[slot].ended_by.is_none() {
            self.slots[slot].ended_by = Some(how);
        }
    }
}

// ---------------------------------------------------------------- actions

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Action {
    /// A request on the current connection.
    Call,
    /// Several at once.
    Burst { n: usize },
    /// A request that is never answered, with a short timeout.
    ShortCall,
    /// The server answers one open request correctly.
    Answer { pick: usize },
    /// ... twice in a row.
    AnswerTwice { pick: usize },
    /// ... again, after the caller already has its reply.
    AnswerAgain { pick: usize },
    /// A reply for an id nobody asked for.
    Stray,
    /// The reply is another variant (an Apply for a Snapshot).
    WrongVariant { pick: usize },
    /// An interim Prompt for a request that isn't a sign-in.
    Prompt { pick: usize },
    /// A frame that isn't JSON.
    Garbage,
    /// A well-formed envelope with a body that is no reply.
    NotAReply,
    /// A length prefix over the limit.
    Oversize,
    /// Half a frame, then the stream ends.
    Truncate,
    /// ssh is killed with requests in flight.
    KillBridge,
    /// The server closes its connection.
    ServerClose,
    /// The server closes only its output; the process lives on.
    CloseStdoutOnly,
    /// Starts a fresh connection.
    Reconnect { style: Style },
    /// Starts a connection whose ssh leaves a helper holding its stderr, then never says hello.
    HelloStall,
    Finish { kill: bool },
}

impl Action {
    fn name(&self) -> &'static str {
        match self {
            Action::Call => "Call",
            Action::Burst { .. } => "Burst",
            Action::ShortCall => "ShortCall",
            Action::Answer { .. } => "Answer",
            Action::AnswerTwice { .. } => "AnswerTwice",
            Action::AnswerAgain { .. } => "AnswerAgain",
            Action::Stray => "Stray",
            Action::WrongVariant { .. } => "WrongVariant",
            Action::Prompt { .. } => "Prompt",
            Action::Garbage => "Garbage",
            Action::NotAReply => "NotAReply",
            Action::Oversize => "Oversize",
            Action::Truncate => "Truncate",
            Action::KillBridge => "KillBridge",
            Action::ServerClose => "ServerClose",
            Action::CloseStdoutOnly => "CloseStdoutOnly",
            Action::Reconnect { .. } => "Reconnect",
            Action::HelloStall => "HelloStall",
            Action::Finish { .. } => "Finish",
        }
    }
}

struct Conn;

impl Host for Conn {
    type App = Rig;
    type Action = Action;
    type Reply = ();
    type Snap = Value;

    fn open(&self, ctx: &HostCtx) -> Result<Rig, Failure> {
        let dir = PathBuf::from(&ctx.data_dir);
        let dir = tempfile::Builder::new()
            .prefix("rp-conn-")
            .tempdir_in(if dir.is_dir() { dir } else { std::env::temp_dir() })
            .map_err(|e| Failure::assert("open", e.to_string()))?
            .keep();
        // Unix socket paths are short: keep the directory name short too.
        let server = Server::start(&dir);
        let mut rig = Rig {
            dir,
            exe: std::env::current_exe().unwrap(),
            server,
            slots: Vec::new(),
            callers: Vec::new(),
            next: 0,
            baseline: 0,
            stalled: false,
            leak: ctx.bug.is_some(),
            pids: Vec::new(),
        };
        rig.baseline = unnamed_threads();
        rig.open_slot(Style::Clean, &[])?;
        // The first connection's threads are the product's: they belong to the baseline only
        // after the connection is gone, so count the baseline before it. Recount here.
        rig.baseline = rig.baseline.min(unnamed_threads());
        Ok(rig)
    }

    fn act(&self, rig: &mut Rig, action: Action, ctx: &HostCtx) -> Result<(), Failure> {
        let bug = ctx.bug.as_deref();
        let _ = bug;
        let name = action.name();
        let live = rig.live();
        match action {
            Action::Call => {
                if let Some(slot) = live {
                    let c = rig.call(slot, LONG)?;
                    rig.reaches(c)?;
                }
            }
            Action::Burst { n } => {
                if let Some(slot) = live {
                    let first = rig.callers.len();
                    for _ in 0..n.clamp(1, 8) {
                        rig.call(slot, LONG)?;
                    }
                    for c in first..rig.callers.len() {
                        rig.reaches(c)?;
                    }
                }
            }
            Action::ShortCall => {
                if let Some(slot) = live {
                    let c = rig.call(slot, SHORT)?;
                    rig.reaches(c)?;
                    let out = rig.callers[c].outcome.clone();
                    if !until(Duration::from_secs(5), || lk(&out).is_some()) {
                        return fail("timeout-fires", "a 700 ms call never returned".into());
                    }
                    let result = lk(&out).clone().unwrap();
                    match result {
                        Err(e) if e.contains("didn't answer in time") => {}
                        // Another request was answered by the time this one expired.
                        other => {
                            return fail(
                                "timeout-error",
                                format!("an unanswered call returned {other:?}"),
                            );
                        }
                    }
                    rig.end(slot, "timeout");
                }
            }
            Action::Answer { pick }
            | Action::AnswerTwice { pick }
            | Action::WrongVariant { pick }
            | Action::Prompt { pick } => {
                if let Some(slot) = live {
                    let open = rig.unanswered(slot);
                    if !open.is_empty() {
                        let (id, tag) = open[pick % open.len()].clone();
                        let session = rig.slots[slot].session;
                        let good = Response::Snapshot(Err(format!("ans:{tag}")));
                        match action {
                            Action::Answer { .. } => rig.server.reply(session, id, &good),
                            Action::AnswerTwice { .. } => {
                                rig.server.reply(session, id, &good);
                                rig.server.reply(
                                    session,
                                    id,
                                    &Response::Snapshot(Err(format!("dup:{tag}"))),
                                );
                            }
                            Action::WrongVariant { .. } => rig.server.reply(
                                session,
                                id,
                                &Response::Apply(Err(format!("wrong:{tag}"))),
                            ),
                            _ => rig.server.reply(
                                session,
                                id,
                                &Response::Prompt(Prompt::Code("ABCD-1234".into())),
                            ),
                        }
                        if let Some(c) = rig.caller_of(slot, &tag) {
                            let out = rig.callers[c].outcome.clone();
                            if !until(NOTICE, || lk(&out).is_some()) {
                                return fail(
                                    name,
                                    format!("{tag} got no outcome within {NOTICE:?} of its reply"),
                                );
                            }
                        }
                    }
                }
            }
            Action::AnswerAgain { pick } => {
                if let Some(slot) = live {
                    let done = rig.answered(slot);
                    if !done.is_empty() {
                        let (id, tag) = done[pick % done.len()].clone();
                        let session = rig.slots[slot].session;
                        rig.server.reply(
                            session,
                            id,
                            &Response::Snapshot(Err(format!("again:{tag}"))),
                        );
                    }
                }
            }
            Action::Stray => {
                if let Some(slot) = live {
                    let session = rig.slots[slot].session;
                    rig.server.reply(
                        session,
                        1_000_000 + rig.next as u64,
                        &Response::Snapshot(Err("stray".into())),
                    );
                    rig.server.reply(session, 0, &Response::Cancelled);
                }
            }
            Action::Garbage | Action::NotAReply | Action::Oversize | Action::Truncate => {
                if let Some(slot) = live {
                    let session = rig.slots[slot].session;
                    match action {
                        Action::Garbage => {
                            let mut v = Vec::new();
                            protocol::write_frame(&mut v, b"{ this is not json").unwrap();
                            rig.server.write(session, &v);
                        }
                        Action::NotAReply => {
                            let mut v = Vec::new();
                            protocol::write_frame(&mut v, br#"{"id":1,"body":"Nonsense"}"#)
                                .unwrap();
                            rig.server.write(session, &v);
                        }
                        Action::Oversize => rig.server.write(session, &[0xff, 0xff, 0xff, 0xff]),
                        _ => {
                            rig.server.write(session, &[0, 0, 0, 100, b'{', b'"', b'i']);
                            rig.server.shutdown(session, std::net::Shutdown::Both);
                        }
                    }
                    rig.end(slot, name);
                }
            }
            Action::KillBridge => {
                if let Some(slot) = live {
                    let pid = lk(&rig.server.hub).sessions[rig.slots[slot].session].pid;
                    kill9(pid);
                    rig.end(slot, name);
                }
            }
            Action::ServerClose => {
                if let Some(slot) = live {
                    rig.server.shutdown(rig.slots[slot].session, std::net::Shutdown::Both);
                    rig.end(slot, name);
                }
            }
            Action::CloseStdoutOnly => {
                // A server that closes its output but keeps running: ssh stays up.
                let slot = rig.open_slot(Style::Clean, &["--linger"])?;
                let c = rig.call(slot, LONG)?;
                rig.reaches(c)?;
                rig.server.shutdown(rig.slots[slot].session, std::net::Shutdown::Write);
                rig.end(slot, name);
            }
            Action::Reconnect { style } => {
                rig.open_slot(style, &[])?;
            }
            Action::HelloStall => {
                if rig.stalled {
                    return Ok(());
                }
                rig.stalled = true;
                let slot = rig.open_slot(Style::Clean, &["--grandchild", "7"])?;
                let conn = rig.slots[slot].conn.clone().unwrap();
                let c = conn.clone();
                let result = bounded(Duration::from_secs(20), move || {
                    let r = c.call(&Request::Hello { version: protocol::VERSION }, SHORT);
                    let t = Instant::now();
                    let f = c.finish();
                    (r.is_err(), t.elapsed(), f.0)
                });
                rig.end(slot, "hello-timeout");
                match result {
                    None => {
                        return fail(
                            "finish-returns",
                            "call(Hello) + finish() never returned within 20 s".into(),
                        );
                    }
                    Some((failed, took, _)) => {
                        if !failed {
                            return fail("hello-times-out", "a silent server answered".into());
                        }
                        if took > Duration::from_secs(4) {
                            return fail(
                                "finish-bounded",
                                format!(
                                    "finish() took over 4 s ({}): it joins the stderr thread, and a helper process holding stderr open kept it waiting (its own limit for the child is 2 s)",
                                    "the helper lives 7 s"
                                ),
                            );
                        }
                    }
                }
            }
            Action::Finish { kill } => {
                rig.finish_checks(kill)?;
                return Ok(());
            }
        }
        rig.verify()
    }

    fn observe(&self, rig: &Rig, _: &HostCtx) -> Option<Value> {
        Some(json!({
            "slots": rig.slots.iter().map(|s| json!({
                "ended": s.ended_by,
            })).collect::<Vec<_>>(),
            "callers": rig.callers.iter().map(|c| json!({
                "tag": c.tag,
                "done": lk(&c.outcome).is_some(),
            })).collect::<Vec<_>>(),
        }))
    }

    fn close(&self, mut rig: Rig, _: &HostCtx) {
        // Best effort: let every caller and child go.
        for pid in rig.pids.clone() {
            kill9(pid);
        }
        for c in &mut rig.callers {
            if let Some(t) = c.thread.take() {
                let out = c.outcome.clone();
                if until(Duration::from_secs(8), || lk(&out).is_some()) {
                    let _ = t.join();
                }
            }
        }
        for slot in &mut rig.slots {
            slot.conn = None;
        }
        rig.server.stop();
        let _ = std::fs::remove_dir_all(&rig.dir);
    }
}

impl Test for Conn {
    type State = ();
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "rp-conn".into(),
            description: Some("Connection against a misbehaving scripted server".into()),
            max_steps: Some(MAX_STEPS as u32),
            hosts: vec!["rig".into()],
            bug: Some("leak-conn".into()),
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("rig", Conn)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Action>> {
        let rig = w.app::<Rig>("rig");
        if w.step + 1 >= MAX_STEPS {
            return vec![
                Choice::exact(Action::Finish { kill: true }),
                Choice::exact(Action::Finish { kill: false }),
            ];
        }
        let live = rig.live();
        let mut c: Vec<Choice<Action>> = Vec::new();
        let any = |a: Action, wt: u32| Choice::exact(a).weight(wt);
        let open = live.map(|s| rig.unanswered(s).len()).unwrap_or(0);
        let done = live.map(|s| rig.answered(s).len()).unwrap_or(0);
        let pick = |n: usize| (0..n.max(1)).map(|i| i);
        if live.is_some() {
            c.push(any(Action::Call, 6));
            c.push(any(Action::Burst { n: 4 }, 3));
            c.push(any(Action::Burst { n: 8 }, 1));
            c.push(any(Action::ShortCall, 1));
            c.push(any(Action::Stray, 1));
            c.push(any(Action::Garbage, 1));
            c.push(any(Action::NotAReply, 1));
            c.push(any(Action::Oversize, 1));
            c.push(any(Action::Truncate, 1));
            c.push(any(Action::KillBridge, 2));
            c.push(any(Action::ServerClose, 1));
            c.push(any(Action::CloseStdoutOnly, 1));
        }
        if open > 0 {
            for i in pick(open.min(4)) {
                c.push(any(Action::Answer { pick: i }, 4));
                c.push(any(Action::AnswerTwice { pick: i }, 1));
                c.push(any(Action::WrongVariant { pick: i }, 1));
                c.push(any(Action::Prompt { pick: i }, 1));
            }
        }
        if done > 0 {
            c.push(any(Action::AnswerAgain { pick: 0 }, 1));
        }
        c.push(any(Action::Reconnect { style: Style::Clean }, 2));
        c.push(any(Action::Reconnect { style: Style::Banner }, 1));
        if !rig.stalled {
            c.push(any(Action::HelloStall, 1));
        }
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: Action) -> Result<(), Failure> {
        w.send("rig", action);
        Ok(())
    }
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--pipe") {
        bridge(&args);
    }
    serve_tests(vec![Box::new(Conn)])
}
