//! Tear model: concurrent file-state mutations in `slice-api` (`secrets.env`, `api-pause.json`, `state.json`).
//!
//! Spawns barrier-synchronized threads performing disjoint mutations on the same `state_dir` to catch lost
//! updates, torn JSON reads, and broken `0600` permissions.

use serde::{Deserialize, Serialize};
use slice_api::poll::{
    ServerState, confirm_drop, export_view, load_state, pause_api, read_api_pause, resume_api,
    save_state,
};
use slice_api::secrets;
use slice_core::api_bot::SuspiciousDrop;
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Barrier;
use std::thread;
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

const SECRET_KEYS: &[&str] = &[
    "STRIPE_DOCS_TOKEN",
    "OPENAI_SPEC_TOKEN",
    "PARTNER_A_TOKEN",
    "PARTNER_B_TOKEN",
];

const API_IDS: &[&str] = &["stripe", "openai", "partner-a", "partner-b"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Action {
    SetDistinctSecrets { a: usize, b: usize },
    SetAndReadSecret { a: usize },
    PauseDistinctApis { a: usize, b: usize },
    PauseAndResume { a: usize, b: usize },
    ConfirmAndPause { a: usize, b: usize },
}

struct ConcurrencyApp {
    _tmp: tempfile::TempDir,
    state_dir: PathBuf,
    secrets_path: PathBuf,
    expected_secrets: BTreeMap<String, String>,
    expected_paused: BTreeSet<String>,
    rev: u32,
}

impl ConcurrencyApp {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let state_dir = tmp.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        let secrets_path = state_dir.join("secrets.env");
        Self {
            _tmp: tmp,
            state_dir,
            secrets_path,
            expected_secrets: BTreeMap::new(),
            expected_paused: BTreeSet::new(),
            rev: 0,
        }
    }
}

struct Model;

impl Host for Model {
    type App = ConcurrencyApp;
    type Action = Action;
    type Reply = ();
    type Snap = usize;

    fn open(&self, _: &HostCtx) -> Result<ConcurrencyApp, Failure> {
        Ok(ConcurrencyApp::new())
    }

    fn act(&self, app: &mut ConcurrencyApp, action: Action, ctx: &HostCtx) -> Result<(), Failure> {
        app.rev += 1;
        let rev = app.rev;
        match action {
            Action::SetDistinctSecrets { a, b } => {
                let k1 = SECRET_KEYS[a];
                let k2 = SECRET_KEYS[b];
                let v1 = format!("tok_{a}_{rev}");
                let v2 = format!("tok_{b}_{rev}");
                let path = &app.secrets_path;
                for round in 0..8 {
                    let rv1 = format!("{v1}_r{round}");
                    let rv2 = format!("{v2}_r{round}");
                    let barrier = Barrier::new(2);
                    let (r1, r2) = thread::scope(|s| {
                        let b1 = &barrier;
                        let v1_ref = rv1.as_str();
                        let h1 = s.spawn(move || {
                            b1.wait();
                            secrets::set(path, k1, v1_ref)
                        });
                        let b2 = &barrier;
                        let v2_ref = rv2.as_str();
                        let h2 = s.spawn(move || {
                            b2.wait();
                            secrets::set(path, k2, v2_ref)
                        });
                        (h1.join().unwrap(), h2.join().unwrap())
                    });
                    r1.map_err(|e| Failure::assert("secret-set-t1-ok", e))?;
                    r2.map_err(|e| Failure::assert("secret-set-t2-ok", e))?;
                    let loaded = secrets::load(path)
                        .map_err(|e| Failure::assert("secrets-load-after-race", e))?;
                    if loaded.get(k1).map(String::as_str) != Some(rv1.as_str())
                        || loaded.get(k2).map(String::as_str) != Some(rv2.as_str())
                    {
                        return Err(Failure::assert(
                            "secrets-no-lost-update",
                            format!(
                                "round {round}: expected {k1}={rv1} and {k2}={rv2}, got {loaded:?}"
                            ),
                        ));
                    }
                }
                app.expected_secrets
                    .insert(k1.to_string(), format!("{v1}_r7"));
                app.expected_secrets
                    .insert(k2.to_string(), format!("{v2}_r7"));
                let loaded = secrets::load(path)
                    .map_err(|e| Failure::assert("secrets-load-final", e))?;
                for (k, v) in &app.expected_secrets {
                    if loaded.get(k) != Some(v) {
                        return Err(Failure::assert(
                            "secrets-preserve-prior-keys",
                            format!("expected {k}={v}, got {:?}", loaded.get(k)),
                        ));
                    }
                }
                let mode = std::fs::metadata(path)
                    .map_err(|e| Failure::assert("secrets-stat", e.to_string()))?
                    .permissions()
                    .mode()
                    & 0o777;
                if mode != 0o600 {
                    return Err(Failure::assert(
                        "secrets-mode-0600",
                        format!("expected mode 0600, got {mode:#o}"),
                    ));
                }
            }
            Action::SetAndReadSecret { a } => {
                let k = SECRET_KEYS[a];
                let v = format!("readtok_{a}_{rev}");
                let path = &app.secrets_path;
                let barrier = Barrier::new(2);
                let (w_res, r_res) = thread::scope(|s| {
                    let b1 = &barrier;
                    let h1 = s.spawn(|| {
                        b1.wait();
                        secrets::set(path, k, &v)
                    });
                    let b2 = &barrier;
                    let h2 = s.spawn(|| {
                        b2.wait();
                        secrets::load(path)
                    });
                    (h1.join().unwrap(), h2.join().unwrap())
                });
                w_res.map_err(|e| Failure::assert("secret-write-ok", e))?;
                r_res.map_err(|e| Failure::assert("secrets-read-never-torn", e))?;
                app.expected_secrets.insert(k.to_string(), v);
            }
            Action::PauseDistinctApis { a, b } => {
                let id1 = API_IDS[a];
                let id2 = API_IDS[b];
                let dir = &app.state_dir;
                for round in 0..6 {
                    let barrier = Barrier::new(2);
                    let (r1, r2) = thread::scope(|s| {
                        let b1 = &barrier;
                        let h1 = s.spawn(move || {
                            b1.wait();
                            pause_api(dir, id1, "alice", 1_700_000_000 + round)
                        });
                        let b2 = &barrier;
                        let h2 = s.spawn(move || {
                            b2.wait();
                            pause_api(dir, id2, "bob", 1_700_000_000 + round)
                        });
                        (h1.join().unwrap(), h2.join().unwrap())
                    });
                    r1.map_err(|e| Failure::assert("pause-t1-ok", e))?;
                    r2.map_err(|e| Failure::assert("pause-t2-ok", e))?;
                    if ctx.bug.as_deref() == Some("drop-pause") {
                        let _ = resume_api(dir, id2);
                    }
                    let ap = read_api_pause(dir)
                        .map_err(|e| Failure::assert("pause-read-ok", e))?;
                    if !ap.apis.contains_key(id1) || !ap.apis.contains_key(id2) {
                        return Err(Failure::assert(
                            "pause-no-lost-update",
                            format!(
                                "expected both {id1} and {id2} paused, got {:?}",
                                ap.apis.keys().collect::<Vec<_>>()
                            ),
                        ));
                    }
                }
                app.expected_paused.insert(id1.to_string());
                app.expected_paused.insert(id2.to_string());
            }
            Action::PauseAndResume { a, b } => {
                let id1 = API_IDS[a];
                let id2 = API_IDS[b];
                let dir = &app.state_dir;
                let barrier = Barrier::new(2);
                let (r1, r2) = thread::scope(|s| {
                    let b1 = &barrier;
                    let h1 = s.spawn(|| {
                        b1.wait();
                        pause_api(dir, id1, "alice", 1_700_000_100)
                    });
                    let b2 = &barrier;
                    let h2 = s.spawn(|| {
                        b2.wait();
                        resume_api(dir, id2)
                    });
                    (h1.join().unwrap(), h2.join().unwrap())
                });
                r1.map_err(|e| Failure::assert("pause-ok", e))?;
                r2.map_err(|e| Failure::assert("resume-ok", e))?;
                app.expected_paused.insert(id1.to_string());
                app.expected_paused.remove(id2);
                let ap = read_api_pause(dir)
                    .map_err(|e| Failure::assert("pause-read-after-disjoint", e))?;
                let actual: BTreeSet<String> = ap.apis.keys().cloned().collect();
                if actual != app.expected_paused {
                    return Err(Failure::assert(
                        "pause-resume-disjoint",
                        format!("expected {:?}, got {:?}", app.expected_paused, actual),
                    ));
                }
            }
            Action::ConfirmAndPause { a, b } => {
                let id1 = API_IDS[a];
                let id2 = API_IDS[b];
                let dir = &app.state_dir;
                let mut st: ServerState = load_state(dir);
                st.held_drops.insert(
                    id1.to_string(),
                    SuspiciousDrop {
                        api_id: id1.to_string(),
                        before_operations: 6,
                        after_operations: 1,
                        reason: "test".into(),
                    },
                );
                save_state(dir, &st).map_err(|e| Failure::assert("seed-state", e))?;

                let barrier = Barrier::new(3);
                let (r1, r2, _view) = thread::scope(|s| {
                    let b1 = &barrier;
                    let h1 = s.spawn(|| {
                        b1.wait();
                        confirm_drop(dir, id1)
                    });
                    let b2 = &barrier;
                    let h2 = s.spawn(|| {
                        b2.wait();
                        pause_api(dir, id2, "ops", 1_700_000_200)
                    });
                    let b3 = &barrier;
                    let h3 = s.spawn(|| {
                        b3.wait();
                        export_view(dir)
                    });
                    (h1.join().unwrap(), h2.join().unwrap(), h3.join().unwrap())
                });
                r1.map_err(|e| Failure::assert("confirm-ok", e))?;
                r2.map_err(|e| Failure::assert("pause-ok-2", e))?;
                app.expected_paused.insert(id2.to_string());
                let final_view = export_view(dir);
                if final_view.held_drops.contains_key(id1) {
                    return Err(Failure::assert(
                        "confirm-cleared-held-drop",
                        format!("{id1} still in held_drops after confirm_drop"),
                    ));
                }
                if !final_view.paused_apis.iter().any(|p| p == id2) {
                    return Err(Failure::assert(
                        "pause-reflected-in-export",
                        format!("{id2} missing from export_view.paused_apis"),
                    ));
                }
            }
        }
        Ok(())
    }

    fn observe(&self, app: &ConcurrencyApp, _: &HostCtx) -> Option<usize> {
        Some(app.expected_secrets.len() + app.expected_paused.len())
    }
}

impl Test for Model {
    type State = ();
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "ab-concurrency".into(),
            description: Some("Concurrent secrets, pause, confirm-drop & export lock safety".into()),
            max_steps: Some(12),
            hosts: vec!["server".into()],
            bug: Some("drop-pause".into()),
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("server", Model)
    }

    fn state(&self) {}

    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Action>> {
        let mut out = Vec::new();
        for a in 0..SECRET_KEYS.len() {
            let b = (a + 1) % SECRET_KEYS.len();
            out.push(Choice::exact(Action::SetDistinctSecrets { a, b }).weight(2));
            out.push(Choice::exact(Action::SetAndReadSecret { a }));
        }
        for a in 0..API_IDS.len() {
            let b = (a + 1) % API_IDS.len();
            out.push(Choice::exact(Action::PauseDistinctApis { a, b }));
            out.push(Choice::exact(Action::PauseAndResume { a, b }));
            out.push(Choice::exact(Action::ConfirmAndPause { a, b }));
        }
        out
    }

    fn act(&self, w: &mut World<'_, ()>, action: Action) -> Result<(), Failure> {
        w.send("server", action);
        Ok(())
    }
}

fn main() {
    serve_tests(vec![Box::new(Model)]).unwrap();
}
