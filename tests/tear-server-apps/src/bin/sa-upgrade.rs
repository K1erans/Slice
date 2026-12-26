//! Tear model for PR 1 (`slice-app` multi-call binary, cross-family upgrade, legacy unit migration,
//! rollback, and `src/remote/script.rs` pre-upgrade SSH fallback).
//!
//! Runs the REAL compiled `slice-app` executable (`SLICE_APP_BIN`) and REAL `src/remote/script.rs`
//! shell scripts against a disposable `HOME`, fake `systemctl`/`loginctl`/`launchctl`, and loopback
//! `FakeGithub`. Random sequences interleave legacy standalone installs (`slice-merge`, `slice-api`),
//! unified `slice-app` installs, service stop/start, config corruption/repair, upgrades (with and
//! without binary byte changes, with same-family and cross-family watch failures), uninstalls, and
//! SSH fallback probes.

#![allow(dead_code)]

#[path = "../../../../src/remote/script.rs"]
mod script;

use script::{Api, Merge, Script, command};
use serde::{Deserialize, Serialize};
use slice_app_kit::testing::FakeGithub;
use slice_core::merge_app::{AppName, BIN as UNIFIED_BIN, LEGACY_API_BIN, LEGACY_MERGE_BIN, STAGING};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

const KEY: &str =
    "-----BEGIN RSA PRIVATE KEY-----\nTESTKEYMATERIALxyz123\n-----END RSA PRIVATE KEY-----\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Family {
    Merge,
    Api,
}

impl Family {
    fn subcmd(self) -> &'static str {
        match self {
            Family::Merge => "merge",
            Family::Api => "api",
        }
    }

    fn dir_name(self) -> &'static str {
        match self {
            Family::Merge => "slice-merge",
            Family::Api => "slice-api",
        }
    }

    fn legacy_bin(self) -> &'static str {
        match self {
            Family::Merge => LEGACY_MERGE_BIN,
            Family::Api => LEGACY_API_BIN,
        }
    }

    fn unit_prefix(self) -> &'static str {
        match self {
            Family::Merge => "slice-merge-",
            Family::Api => "slice-api-",
        }
    }

    fn launchd_prefix(self) -> &'static str {
        match self {
            Family::Merge => "dev.slice.merge.",
            Family::Api => "dev.slice.api.",
        }
    }
}

struct SlotSpec {
    family: Family,
    app: &'static str,
    id: u64,
}

const SLOTS: [SlotSpec; 4] = [
    SlotSpec { family: Family::Merge, app: "merge-a", id: 101 },
    SlotSpec { family: Family::Merge, app: "merge-b", id: 102 },
    SlotSpec { family: Family::Api, app: "api-a", id: 201 },
    SlotSpec { family: Family::Api, app: "api-b", id: 202 },
];

#[derive(Clone, Debug, PartialEq, Eq)]
enum SlotState {
    Absent,
    Legacy {
        unit_bytes: Vec<u8>,
        running: bool,
        broken_config: bool,
    },
    Unified {
        running: bool,
        broken_config: bool,
    },
}

impl SlotState {
    fn installed(&self) -> bool {
        !matches!(self, SlotState::Absent)
    }
    fn running(&self) -> bool {
        match self {
            SlotState::Legacy { running, .. } | SlotState::Unified { running, .. } => *running,
            SlotState::Absent => false,
        }
    }
    fn broken(&self) -> bool {
        match self {
            SlotState::Legacy { broken_config, .. } | SlotState::Unified { broken_config, .. } => {
                *broken_config
            }
            SlotState::Absent => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Act {
    SeedLegacy { slot: usize },
    InstallUnified { slot: usize },
    StopService { slot: usize },
    StartService { slot: usize },
    CorruptConfig { slot: usize },
    RepairConfig { slot: usize },
    Upgrade {
        target: usize,
        older_bin: bool,
        crash: Option<usize>,
    },
    Uninstall { slot: usize },
    CheckSshFallback { slot: usize },
}

const SYSTEMCTL: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "systemctl $*" >> "$d/calls"
case "$*" in
  *" show "*)
    if [ -e "$d/show-$3" ]; then cat "$d/show-$3"; else printf 'ActiveState=active\nResult=success\n'; fi
    ;;
  *" restart "*)
    if [ -e "$d/after-restart-$3" ]; then
      mv "$d/after-restart-$3" "$d/show-$3"
    else
      printf 'ActiveState=active\nResult=success\n' > "$d/show-$3"
    fi
    ;;
  *" try-restart "*)
    cur=$(if [ -e "$d/show-$3" ]; then cat "$d/show-$3"; else printf 'ActiveState=active\nResult=success\n'; fi)
    case "$cur" in
      *ActiveState=active*)
        if [ -e "$d/after-restart-$3" ]; then
          mv "$d/after-restart-$3" "$d/show-$3"
        fi
        ;;
    esac
    ;;
  *" disable "*)
    printf 'ActiveState=inactive\nResult=success\n' > "$d/show-$3"
    ;;
esac
exit 0
"#;

const LOGINCTL: &str = r#"#!/bin/sh
case "$1" in
  show-user) echo Linger=yes ;;
esac
exit 0
"#;

const LAUNCHCTL: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "launchctl $*" >> "$d/calls"
case "$1" in
  print)
    case "$2" in
      gui/*/dev.slice.*)
        label=${2##*/}
        if [ -e "$d/show-launch-$label" ]; then
          cat "$d/show-launch-$label"
        else
          printf '\tstate = running\n\tpid = 42\n'
        fi
        ;;
    esac
    ;;
  bootstrap)
    label=$(basename "$3" .plist)
    if [ -e "$d/after-restart-launch-$label" ]; then
      mv "$d/after-restart-launch-$label" "$d/show-launch-$label"
    else
      printf '\tstate = running\n\tpid = 42\n' > "$d/show-launch-$label"
    fi
    ;;
  bootout)
    label=${2##*/}
    printf '\tstate = not running\n\tlast exit code = 0\n' > "$d/show-launch-$label"
    ;;
esac
exit 0
"#;

fn slice_app_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLICE_APP_BIN") {
        return PathBuf::from(p);
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug/slice-app")
}

struct Rig {
    _dir: tempfile::TempDir,
    home: PathBuf,
    tools: PathBuf,
    github: FakeGithub,
    bin_bytes: Vec<u8>,
    slots: [SlotState; 4],
    unified_bytes: Option<Vec<u8>>,
    legacy_merge_bytes: Option<Vec<u8>>,
    legacy_api_bytes: Option<Vec<u8>>,
    seq: u64,
}

impl Rig {
    fn new() -> Result<Self, Failure> {
        let exe = slice_app_bin();
        let bin_bytes = std::fs::read(&exe).map_err(|e| {
            Failure::assert(
                "setup",
                format!(
                    "missing slice-app binary at {} ({e}); run cargo build -p slice-app",
                    exe.display()
                ),
            )
        })?;
        let dir = tempfile::tempdir().map_err(|e| Failure::assert("setup", e.to_string()))?;
        let home = dir.path().join("home");
        let tools = dir.path().join("tools");
        std::fs::create_dir_all(&home).map_err(|e| Failure::assert("setup", e.to_string()))?;
        std::fs::create_dir_all(&tools).map_err(|e| Failure::assert("setup", e.to_string()))?;
        for (name, body) in [
            ("systemctl", SYSTEMCTL),
            ("loginctl", LOGINCTL),
            ("launchctl", LAUNCHCTL),
        ] {
            write_script(&tools.join(name), body);
        }
        Ok(Self {
            _dir: dir,
            home,
            tools,
            github: FakeGithub::start(),
            bin_bytes,
            slots: [
                SlotState::Absent,
                SlotState::Absent,
                SlotState::Absent,
                SlotState::Absent,
            ],
            unified_bytes: None,
            legacy_merge_bytes: None,
            legacy_api_bytes: None,
            seq: 0,
        })
    }

    fn unit_path(&self, slot: usize) -> PathBuf {
        let s = &SLOTS[slot];
        if cfg!(target_os = "macos") {
            self.home.join(format!(
                "Library/LaunchAgents/{}{}.plist",
                s.family.launchd_prefix(),
                s.app
            ))
        } else {
            self.home.join(format!(
                ".config/systemd/user/{}{}.service",
                s.family.unit_prefix(),
                s.app
            ))
        }
    }

    fn set_service_running(&self, slot: usize, running: bool) {
        let s = &SLOTS[slot];
        if cfg!(target_os = "macos") {
            let label = format!("{}{}", s.family.launchd_prefix(), s.app);
            let body = if running {
                "\tstate = running\n\tpid = 42\n"
            } else {
                "\tstate = not running\n\tlast exit code = 0\n"
            };
            std::fs::write(self.tools.join(format!("show-launch-{label}")), body).unwrap();
        } else {
            let unit = format!("{}{}.service", s.family.unit_prefix(), s.app);
            let body = if running {
                "ActiveState=active\nResult=success\n"
            } else {
                "ActiveState=inactive\nResult=success\n"
            };
            std::fs::write(self.tools.join(format!("show-{unit}")), body).unwrap();
        }
    }

    fn arm_crash(&self, slot: usize) {
        let s = &SLOTS[slot];
        if cfg!(target_os = "macos") {
            let label = format!("{}{}", s.family.launchd_prefix(), s.app);
            std::fs::write(
                self.tools.join(format!("after-restart-launch-{label}")),
                "\tstate = not running\n\tlast exit code = 1\n",
            )
            .unwrap();
        } else {
            let unit = format!("{}{}.service", s.family.unit_prefix(), s.app);
            std::fs::write(
                self.tools.join(format!("after-restart-{unit}")),
                "ActiveState=activating\nResult=exit-code\n",
            )
            .unwrap();
        }
    }

    fn clear_crash_markers(&self) {
        for slot in 0..SLOTS.len() {
            let s = &SLOTS[slot];
            let unit = format!("{}{}.service", s.family.unit_prefix(), s.app);
            let label = format!("{}{}", s.family.launchd_prefix(), s.app);
            let _ = std::fs::remove_file(self.tools.join(format!("after-restart-{unit}")));
            let _ = std::fs::remove_file(self.tools.join(format!("after-restart-launch-{label}")));
        }
    }

    fn stage(&mut self) -> (String, PathBuf) {
        self.seq += 1;
        let id = format!("{:064x}", self.seq);
        let path = self.home.join(STAGING).join(&id).join("slice-app");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &self.bin_bytes).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        (id, path)
    }

    fn run_exe(&self, exe: &Path, subcmd: &str, args: &[&str], stdin: &str) -> Output {
        let mut cmd = Command::new(exe);
        cmd.arg(subcmd)
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.home)
            .env("USER", "tester")
            .env("SLICE_APP_TOOLS", &self.tools)
            .env("SLICE_APP_WATCH_SECS", "0")
            .env("SLICE_MERGE_API_URL", &self.github.url)
            .env("SLICE_API_API_URL", &self.github.url)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut tries = 0;
        let mut child = loop {
            match cmd.spawn() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 50 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                res => break res.unwrap(),
            }
        };
        let mut input = child.stdin.take().unwrap();
        let _ = input.write_all(stdin.as_bytes());
        drop(input);
        child.wait_with_output().unwrap()
    }

    fn write_good_config(&self, slot: usize) -> PathBuf {
        let s = &SLOTS[slot];
        let app_dir = self
            .home
            .join(format!(".config/{}/apps/{}", s.family.dir_name(), s.app));
        let state_dir = self
            .home
            .join(format!(".local/state/{}/apps/{}", s.family.dir_name(), s.app));
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::set_permissions(&app_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let key_path = app_dir.join("app.pem");
        std::fs::write(&key_path, KEY).unwrap();
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let cfg = app_dir.join("config.json");
        std::fs::write(
            &cfg,
            serde_json::json!({
                "app_id": s.id,
                "key_path": key_path,
                "state_dir": state_dir,
            })
            .to_string(),
        )
        .unwrap();
        cfg
    }

    fn verify_invariants(&self) -> Result<(), Failure> {
        // 1. Unified binary matches oracle exactly.
        let unified_path = self.home.join(UNIFIED_BIN);
        match &self.unified_bytes {
            Some(expected) => {
                let actual = std::fs::read(&unified_path).map_err(|e| {
                    Failure::assert(
                        "binary-matches-oracle",
                        format!("expected slice-app to exist: {e}"),
                    )
                })?;
                if &actual != expected {
                    return Err(Failure::assert(
                        "binary-matches-oracle",
                        format!(
                            "slice-app bytes diverged (actual {} bytes vs expected {} bytes)",
                            actual.len(),
                            expected.len()
                        ),
                    ));
                }
            }
            None => {
                if unified_path.exists() {
                    return Err(Failure::assert(
                        "binary-matches-oracle",
                        "slice-app still exists after failed first-time migration rollback",
                    ));
                }
            }
        }

        // 2. Dormant legacy standalone binaries are never corrupted or deleted.
        for (path_rel, expected) in [
            (LEGACY_MERGE_BIN, &self.legacy_merge_bytes),
            (LEGACY_API_BIN, &self.legacy_api_bytes),
        ] {
            if let Some(exp) = expected {
                let actual = std::fs::read(self.home.join(path_rel)).map_err(|e| {
                    Failure::assert(
                        "legacy-binaries-untouched",
                        format!("{path_rel} disappeared: {e}"),
                    )
                })?;
                if &actual != exp {
                    return Err(Failure::assert(
                        "legacy-binaries-untouched",
                        format!("{path_rel} was modified"),
                    ));
                }
            }
        }

        // 3. Every slot's unit file and running state match oracle.
        for (i, state) in self.slots.iter().enumerate() {
            let s = &SLOTS[i];
            let unit_path = self.unit_path(i);
            match state {
                SlotState::Absent => {
                    if unit_path.exists() {
                        return Err(Failure::assert(
                            "unit-integrity",
                            format!("uninstalled {} still has unit file", s.app),
                        ));
                    }
                }
                SlotState::Legacy {
                    unit_bytes,
                    running,
                    ..
                } => {
                    let actual = std::fs::read(&unit_path).map_err(|e| {
                        Failure::assert("unit-integrity", format!("missing legacy unit {}: {e}", s.app))
                    })?;
                    if &actual != unit_bytes {
                        return Err(Failure::assert(
                            "unit-integrity",
                            format!("legacy unit for {} drifted from expected bytes", s.app),
                        ));
                    }
                    self.assert_running_matches(i, *running)?;
                }
                SlotState::Unified { running, .. } => {
                    let actual = std::fs::read_to_string(&unit_path).map_err(|e| {
                        Failure::assert("unit-integrity", format!("missing unified unit {}: {e}", s.app))
                    })?;
                    if !actual.contains(UNIFIED_BIN) || actual.contains(s.family.legacy_bin()) {
                        return Err(Failure::assert(
                            "unit-integrity",
                            format!("unified unit for {} does not point cleanly to slice-app: {actual}", s.app),
                        ));
                    }
                    self.assert_running_matches(i, *running)?;
                }
            }
        }

        // 4. No leaked `.tmp` files in `~/.local/share/slice/app`.
        if let Ok(entries) = std::fs::read_dir(self.home.join(STAGING)) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str()
                    && name.ends_with(".tmp")
                {
                    return Err(Failure::assert(
                        "no-staging-or-tmp-leaked",
                        format!("leftover temp file {name}"),
                    ));
                }
            }
        }

        Ok(())
    }

    fn assert_running_matches(&self, slot: usize, expected_running: bool) -> Result<(), Failure> {
        let s = &SLOTS[slot];
        let running = if cfg!(target_os = "macos") {
            let label = format!("{}{}", s.family.launchd_prefix(), s.app);
            std::fs::read_to_string(self.tools.join(format!("show-launch-{label}")))
                .map(|t| t.contains("state = running"))
                .unwrap_or(true)
        } else {
            let unit = format!("{}{}.service", s.family.unit_prefix(), s.app);
            std::fs::read_to_string(self.tools.join(format!("show-{unit}")))
                .map(|t| t.contains("ActiveState=active"))
                .unwrap_or(true)
        };
        if running != expected_running {
            return Err(Failure::assert(
                "stopped-stays-stopped",
                format!(
                    "slot {} running={running}, expected {expected_running}",
                    s.app
                ),
            ));
        }
        Ok(())
    }
}

fn write_script(path: &Path, body: &str) {
    let mut sh = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 700 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    sh.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
}

struct Model;

impl Host for Model {
    type App = Rig;
    type Action = Act;
    type Reply = ();
    type Snap = usize;

    fn open(&self, _: &HostCtx) -> Result<Rig, Failure> {
        Rig::new()
    }

    fn act(&self, rig: &mut Rig, act: Act, _: &HostCtx) -> Result<(), Failure> {
        match act {
            Act::SeedLegacy { slot } => {
                if rig.slots[slot].installed() {
                    return rig.verify_invariants();
                }
                let s = &SLOTS[slot];
                let legacy_path = rig.home.join(s.family.legacy_bin());
                let marker = format!(
                    "#!/bin/sh\necho LEGACY_{}\n",
                    s.family.subcmd().to_ascii_uppercase()
                )
                .into_bytes();
                std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
                write_script(&legacy_path, std::str::from_utf8(&marker).unwrap());
                match s.family {
                    Family::Merge => rig.legacy_merge_bytes = Some(marker),
                    Family::Api => rig.legacy_api_bytes = Some(marker),
                }
                let cfg = rig.write_good_config(slot);
                let unit_path = rig.unit_path(slot);
                std::fs::create_dir_all(unit_path.parent().unwrap()).unwrap();
                let unit_text = if cfg!(target_os = "macos") {
                    format!(
                        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
                         <key>Label</key><string>{}{}</string>\
                         <key>ProgramArguments</key><array>\
                         <string>{}</string><string>--config</string><string>{}</string><string>run</string>\
                         </array></dict></plist>\n",
                        s.family.launchd_prefix(),
                        s.app,
                        legacy_path.display(),
                        cfg.display()
                    )
                } else {
                    format!(
                        "[Unit]\nDescription=Legacy {}\n\n[Service]\n\
                         ExecStart=\"{}\" --config \"{}\" run\nRestart=always\nRestartSec=10\n\n\
                         [Install]\nWantedBy=default.target\n",
                        s.app,
                        legacy_path.display(),
                        cfg.display()
                    )
                };
                std::fs::write(&unit_path, &unit_text).unwrap();
                rig.set_service_running(slot, true);
                rig.slots[slot] = SlotState::Legacy {
                    unit_bytes: unit_text.into_bytes(),
                    running: true,
                    broken_config: false,
                };
            }
            Act::InstallUnified { slot } => {
                let s = &SLOTS[slot];
                rig.seq += 1;
                let code = format!("code-{}-{}-{}", s.family.subcmd(), s.app, rig.seq);
                rig.github.route(
                    "POST",
                    &format!("/app-manifests/{code}/conversions"),
                    201,
                    serde_json::json!({
                        "id": s.id,
                        "slug": s.app,
                        "owner": {"login": "octo"},
                        "html_url": format!("https://github.com/apps/{}", s.app),
                        "pem": KEY,
                        "webhook_secret": "whsec-test",
                    }),
                );
                let (id, staged) = rig.stage();
                let grant = serde_json::json!({"code": code, "owner": "octo"}).to_string();
                let out = rig.run_exe(&staged, s.family.subcmd(), &["install"], &grant);
                if rig.home.join(STAGING).join(&id).exists() {
                    return Err(Failure::assert(
                        "no-staging-or-tmp-leaked",
                        "install left its own staging directory behind",
                    ));
                }
                if rig.slots[slot].broken() {
                    if out.status.success() {
                        return Err(Failure::assert(
                            "install-refuses-broken-config",
                            "install unexpectedly succeeded over broken config.json",
                        ));
                    }
                    // Refusal must happen before first write, leaving binary and slot state unchanged.
                    return rig.verify_invariants();
                }
                if !out.status.success() {
                    return Err(Failure::assert(
                        "install-succeeds",
                        format!("install failed: {}", String::from_utf8_lossy(&out.stderr)),
                    ));
                }
                rig.unified_bytes = Some(rig.bin_bytes.clone());
                rig.slots[slot] = SlotState::Unified {
                    running: true,
                    broken_config: false,
                };
            }
            Act::StopService { slot } => {
                if !rig.slots[slot].installed() {
                    return rig.verify_invariants();
                }
                rig.set_service_running(slot, false);
                match &mut rig.slots[slot] {
                    SlotState::Legacy { running, .. } | SlotState::Unified { running, .. } => {
                        *running = false;
                    }
                    SlotState::Absent => {}
                }
            }
            Act::StartService { slot } => {
                if !rig.slots[slot].installed() {
                    return rig.verify_invariants();
                }
                rig.set_service_running(slot, true);
                match &mut rig.slots[slot] {
                    SlotState::Legacy { running, .. } | SlotState::Unified { running, .. } => {
                        *running = true;
                    }
                    SlotState::Absent => {}
                }
            }
            Act::CorruptConfig { slot } => {
                if !rig.slots[slot].installed() {
                    return rig.verify_invariants();
                }
                let s = &SLOTS[slot];
                let cfg = rig.home.join(format!(
                    ".config/{}/apps/{}/config.json",
                    s.family.dir_name(),
                    s.app
                ));
                std::fs::write(&cfg, "{broken").unwrap();
                match &mut rig.slots[slot] {
                    SlotState::Legacy { broken_config, .. }
                    | SlotState::Unified { broken_config, .. } => *broken_config = true,
                    SlotState::Absent => {}
                }
            }
            Act::RepairConfig { slot } => {
                if !rig.slots[slot].installed() {
                    return rig.verify_invariants();
                }
                rig.write_good_config(slot);
                match &mut rig.slots[slot] {
                    SlotState::Legacy { broken_config, .. }
                    | SlotState::Unified { broken_config, .. } => *broken_config = false,
                    SlotState::Absent => {}
                }
            }
            Act::Upgrade {
                target,
                older_bin,
                crash,
            } => {
                if !rig.slots[target].installed() {
                    return rig.verify_invariants();
                }
                let s = &SLOTS[target];
                if older_bin && rig.unified_bytes.is_some() {
                    let old = format!("old-build-{}", rig.seq).into_bytes();
                    let p = rig.home.join(UNIFIED_BIN);
                    std::fs::write(&p, &old).unwrap();
                    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
                    rig.unified_bytes = Some(old);
                }
                let prev_unified = rig.unified_bytes.clone();
                let will_change_bin = prev_unified.as_deref() != Some(rig.bin_bytes.as_slice());
                let any_legacy = rig
                    .slots
                    .iter()
                    .any(|st| matches!(st, SlotState::Legacy { .. }));
                let will_watch = will_change_bin || any_legacy;

                // Determine whether `crash` will actually fire: it fires iff `will_watch` AND
                // `crash_slot` is restarted (either it's `target`, or it was running and will be restarted).
                let mut will_rollback = false;
                rig.clear_crash_markers();
                if let Some(c) = crash
                    && rig.slots[c].installed()
                {
                    let c_restarted = c == target
                        || (rig.slots[c].running()
                            && (will_change_bin
                                || matches!(rig.slots[c], SlotState::Legacy { .. })));
                    if will_watch && c_restarted {
                        rig.arm_crash(c);
                        will_rollback = true;
                    }
                }

                let (id, staged) = rig.stage();
                let out = rig.run_exe(
                    &staged,
                    s.family.subcmd(),
                    &["--app", s.app, "upgrade"],
                    "",
                );
                rig.clear_crash_markers();
                if rig.home.join(STAGING).join(&id).exists() {
                    return Err(Failure::assert(
                        "no-staging-or-tmp-leaked",
                        "upgrade left its own staging directory behind",
                    ));
                }

                if will_rollback {
                    if out.status.success() {
                        return Err(Failure::assert(
                            "rollback-on-crash",
                            "upgrade succeeded even though a watched App crashed",
                        ));
                    }
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    if !stderr.contains("previous build is back") {
                        return Err(Failure::assert(
                            "rollback-message",
                            format!("expected rollback message, got: {stderr}"),
                        ));
                    }
                    // Binary & every rewritten legacy unit must be restored to pre-upgrade state;
                    // watched services (target + previously running) were restarted on rollback.
                    rig.unified_bytes = prev_unified;
                    match &mut rig.slots[target] {
                        SlotState::Legacy { running, .. } | SlotState::Unified { running, .. } => {
                            *running = true;
                        }
                        SlotState::Absent => {}
                    }
                } else {
                    let target_broken = rig.slots[target].broken();
                    if target_broken {
                        if out.status.success() {
                            return Err(Failure::assert(
                                "broken-config-reports-error",
                                "upgrade succeeded on broken config.json",
                            ));
                        }
                    } else if !out.status.success() {
                        return Err(Failure::assert(
                            "upgrade-succeeds",
                            format!("upgrade failed unexpectedly: {}", String::from_utf8_lossy(&out.stderr)),
                        ));
                    }
                    // Even with broken config on `target`, the new binary installs and migrations land.
                    rig.unified_bytes = Some(rig.bin_bytes.clone());
                    for (i, st) in rig.slots.iter_mut().enumerate() {
                        let next_running = if i == target { true } else { st.running() };
                        let broken = st.broken();
                        if st.installed() {
                            *st = SlotState::Unified {
                                running: next_running,
                                broken_config: broken,
                            };
                        }
                    }
                }
            }
            Act::Uninstall { slot } => {
                if !rig.slots[slot].installed() {
                    return rig.verify_invariants();
                }
                let s = &SLOTS[slot];
                let out = rig.run_exe(
                    &slice_app_bin(),
                    s.family.subcmd(),
                    &["--app", s.app, "uninstall"],
                    "",
                );
                if !out.status.success() {
                    return Err(Failure::assert(
                        "uninstall-succeeds",
                        format!("uninstall failed: {}", String::from_utf8_lossy(&out.stderr)),
                    ));
                }
                rig.slots[slot] = SlotState::Absent;
            }
            Act::CheckSshFallback { slot } => {
                let s = &SLOTS[slot];
                let app = AppName::parse(s.app).unwrap();
                let cmd = match s.family {
                    Family::Merge => command(Script::Merge(&app, Merge::Status)),
                    Family::Api => command(Script::Api(&app, Api::Status)),
                };
                // Execute the exact `sh -c '...'` string Slice sends over SSH.
                let body = cmd
                    .strip_prefix("sh -c '")
                    .and_then(|t| t.strip_suffix('\''))
                    .ok_or_else(|| Failure::assert("ssh-script-shape", format!("bad cmd: {cmd}")))?;
                let out = Command::new("/bin/sh")
                    .args(["-c", body])
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("HOME", &rig.home)
                    .env("SLICE_APP_TOOLS", &rig.tools)
                    .output()
                    .unwrap();
                let has_unified = rig.unified_bytes.is_some();
                let has_legacy = match s.family {
                    Family::Merge => rig.legacy_merge_bytes.is_some(),
                    Family::Api => rig.legacy_api_bytes.is_some(),
                };
                if !has_unified && !has_legacy {
                    if out.status.code() != Some(3) {
                        return Err(Failure::assert(
                            "ssh-fallback-missing",
                            format!("expected exit 3 when no binary exists, got {:?}", out.status.code()),
                        ));
                    }
                } else if !has_unified && has_legacy {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let expected = format!("LEGACY_{}", s.family.subcmd().to_ascii_uppercase());
                    if !out.status.success() || !stdout.contains(&expected) {
                        return Err(Failure::assert(
                            "ssh-fallback-legacy",
                            format!("expected legacy fallback {expected}, got {:?} stdout={stdout:?}", out.status.code()),
                        ));
                    }
                } else if has_unified
                    && rig.unified_bytes.as_deref() == Some(rig.bin_bytes.as_slice())
                    && rig.slots[slot].installed()
                    && !rig.slots[slot].broken()
                {
                    if !out.status.success() {
                        return Err(Failure::assert(
                            "ssh-unified-status",
                            format!("unified status failed: {}", String::from_utf8_lossy(&out.stderr)),
                        ));
                    }
                }
            }
        }
        rig.verify_invariants()
    }

    fn observe(&self, rig: &Rig, _: &HostCtx) -> Option<usize> {
        Some(rig.slots.iter().filter(|s| s.installed()).count())
    }
}

impl Test for Model {
    type State = ();
    type Action = Act;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "sa-upgrade".into(),
            description: Some(
                "Cross-family slice-app upgrades, legacy standalone unit migration, rollback, and SSH fallback".into(),
            ),
            max_steps: Some(16),
            hosts: vec!["server".into()],
            bug: None,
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

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Act>> {
        let mut acts = Vec::new();
        for slot in 0..SLOTS.len() {
            acts.push(Choice::exact(Act::SeedLegacy { slot }).weight(3));
            acts.push(Choice::exact(Act::InstallUnified { slot }).weight(3));
            acts.push(Choice::exact(Act::StopService { slot }).weight(2));
            acts.push(Choice::exact(Act::StartService { slot }).weight(2));
            acts.push(Choice::exact(Act::CorruptConfig { slot }).weight(1));
            acts.push(Choice::exact(Act::RepairConfig { slot }).weight(2));
            acts.push(Choice::exact(Act::Uninstall { slot }).weight(1));
            acts.push(Choice::exact(Act::CheckSshFallback { slot }).weight(3));
            acts.push(
                Choice::exact(Act::Upgrade {
                    target: slot,
                    older_bin: w.step % 2 == 0,
                    crash: None,
                })
                .weight(4),
            );
            for crash_slot in 0..SLOTS.len() {
                acts.push(
                    Choice::exact(Act::Upgrade {
                        target: slot,
                        older_bin: true,
                        crash: Some(crash_slot),
                    })
                    .weight(2),
                );
                acts.push(
                    Choice::exact(Act::Upgrade {
                        target: slot,
                        older_bin: false,
                        crash: Some(crash_slot),
                    })
                    .weight(2),
                );
            }
        }
        acts
    }

    fn act(&self, w: &mut World<'_, ()>, action: Act) -> Result<(), Failure> {
        w.send("server", action);
        Ok(())
    }
}

fn main() {
    serve_tests(vec![Box::new(Model)]).unwrap();
}
