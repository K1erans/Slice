//! CLI integration tests for the real `slice-api` binary.

use slice_app_kit::testing::{private_file, test_key};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_slice-app")
}

fn write_config(dir: &Path) -> std::path::PathBuf {
    let key = private_file(dir, "app.pem", test_key());
    let cfg = dir.join("config.json");
    let state = dir.join("state");
    let secrets = dir.join("secrets.env");
    std::fs::write(
        &cfg,
        serde_json::json!({
            "app_id": 42,
            "key_path": key,
            "state_dir": state,
            "interval_secs": 3600,
            "secrets_path": secrets,
        })
        .to_string(),
    )
    .unwrap();
    cfg
}

#[test]
fn secret_set_list_pause_api_confirm_drop_export_and_status_json() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = write_config(tmp.path());

    // 1. secret set via stdin -> writes mode 0600 and never echoes value
    let mut child = Command::new(bin())
        .args(["api", "--config", cfg.to_str().unwrap(), "secret", "set", "ACME_TOKEN"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"super-secret-value\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Saved secret ACME_TOKEN"));
    assert!(!stdout.contains("super-secret-value"));
    let mode = std::fs::metadata(tmp.path().join("secrets.env"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);

    // 2. secret list returns names only
    let list = Command::new(bin())
        .args(["api", "--config", cfg.to_str().unwrap(), "secret", "list"])
        .output()
        .unwrap();
    assert!(list.status.success());
    let names: Vec<String> = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(names, vec!["ACME_TOKEN"]);

    // 3. pause --api stripe -> resume --api stripe -> log records both
    let p = Command::new(bin())
        .args(["api", "--config", cfg.to_str().unwrap(), "pause", "--api", "stripe", "--by", "alice"])
        .output()
        .unwrap();
    assert!(p.status.success());
    let r = Command::new(bin())
        .args(["api", "--config", cfg.to_str().unwrap(), "resume", "--api", "stripe", "--by", "alice"])
        .output()
        .unwrap();
    assert!(r.status.success());
    let log = Command::new(bin())
        .args(["api", "--config", cfg.to_str().unwrap(), "log"])
        .output()
        .unwrap();
    assert!(log.status.success());
    let log_text = String::from_utf8_lossy(&log.stdout);
    assert!(log_text.contains("\"pause_api\""));
    assert!(log_text.contains("\"resume_api\""));

    // 4. confirm-drop when idle is a no-op (must NOT arm allow_drop_once), then confirm-drop on a real held drop
    let cd_idle = Command::new(bin())
        .args(["api", "--config", cfg.to_str().unwrap(), "confirm-drop", "idle-api"])
        .output()
        .unwrap();
    assert!(cd_idle.status.success());

    let state_dir = tmp.path().join("state");
    let drop_id = slice_api::poll::drop_key_id("openapi:https://example.com/stripe.json:");
    let mut seeded = slice_api::poll::load_state(&state_dir);
    seeded.held_drops.insert(
        drop_id.clone(),
        slice_core::api_bot::SuspiciousDrop {
            api_id: "stripe".into(),
            before_operations: 10,
            after_operations: 2,
            reason: "dropped".into(),
        },
    );
    slice_api::poll::save_state(&state_dir, &seeded).unwrap();

    let cd = Command::new(bin())
        .args(["api", "--config", cfg.to_str().unwrap(), "confirm-drop", &drop_id])
        .output()
        .unwrap();
    assert!(cd.status.success());
    let exp = Command::new(bin())
        .args(["api", "--config", cfg.to_str().unwrap(), "export"])
        .output()
        .unwrap();
    assert!(exp.status.success());
    let exp_text = String::from_utf8_lossy(&exp.stdout);
    assert!(!exp_text.contains("openapi_snapshots"), "export must stay lightweight");
    let state: slice_api::poll::ExportView = serde_json::from_slice(&exp.stdout).unwrap();
    assert!(!state.allow_drop_once.contains("idle-api"));
    assert!(state.allow_drop_once.contains(&drop_id));
    assert!(state.held_drops.is_empty());

    // 5. status --json parses into slice_core::merge_app::Status
    let st = Command::new(bin())
        .args(["api", "--config", cfg.to_str().unwrap(), "status", "--json"])
        .output()
        .unwrap();
    assert!(st.status.success());
    let parsed: slice_core::merge_app::Status = serde_json::from_slice(&st.stdout).unwrap();
    assert_eq!(parsed.app_id, 42);
}
