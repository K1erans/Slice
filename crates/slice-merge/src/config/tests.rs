use super::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn only_the_app_id_and_key_path_are_required() {
    let c = parse(r#"{"app_id": 7, "key_path": "/k.pem"}"#).unwrap();
    assert_eq!(c.app_id, 7);
    assert_eq!(c.interval_secs, 30);
    assert_eq!(c.api_url, API_URL);
    assert_eq!(c.jev_url, JEV_URL);
    assert_eq!(c.jev_key_path, None);
    assert_eq!(c.webhook, None);
    assert!(c.state_dir.ends_with("slice-merge"));
}

#[test]
fn every_field_reads() {
    let c = parse(
        r#"{"app_id": 7, "key_path": "/k.pem", "state_dir": "/s", "interval_secs": 5, "api_url": "https://x",
            "jev_key_path": "/j", "jev_url": "http://localhost:9", "webhook": {"listen": "127.0.0.1:1", "secret_path": "/w"}}"#,
    )
    .unwrap();
    assert_eq!(c.state_dir, PathBuf::from("/s"));
    assert_eq!(c.interval_secs, 5);
    assert_eq!(c.webhook.unwrap().secret_path, PathBuf::from("/w"));
}

#[test]
fn unknown_keys_missing_fields_and_a_zero_interval_are_errors() {
    let e = parse(r#"{"app_id": 7, "key_path": "/k", "secret": "x"}"#).unwrap_err();
    assert!(e.contains("secret"), "{e}");
    assert!(
        parse(r#"{"key_path": "/k"}"#)
            .unwrap_err()
            .contains("app_id")
    );
    assert!(parse(r#"{"app_id": 7, "key_path": "/k", "interval_secs": 0}"#).is_err());
    let e = parse(r#"{"app_id": 7, "key_path": "/k", "webhook": {"listen": "x", "secret": "s"}}"#)
        .unwrap_err();
    assert!(e.contains("secret"), "{e}");
}

#[test]
fn a_file_others_can_read_is_not_private_and_the_error_names_the_fix_not_the_contents() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("key");
    std::fs::write(&path, "SECRET-CONTENTS").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    let e = private(&path).unwrap_err();
    assert!(e.contains("chmod 600") && !e.contains("SECRET"), "{e}");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(private(&path), Ok(()));
    assert!(private(&dir.path().join("missing")).is_err());
    assert!(private(dir.path()).is_err());
}

#[test]
fn load_names_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    assert!(load(&path).unwrap_err().contains("config.json"));
    std::fs::write(&path, "{").unwrap();
    assert!(load(&path).unwrap_err().contains("config.json"));
}

#[test]
fn a_byte_order_mark_is_skipped() {
    let c = parse("\u{feff}{\"app_id\": 7, \"key_path\": \"/k.pem\"}").unwrap();
    assert_eq!(c.app_id, 7);
}

#[test]
fn urls_must_be_https_unless_they_name_this_machine() {
    let with = |field: &str, url: &str| {
        parse(&format!(
            r#"{{"app_id": 7, "key_path": "/k", "{field}": "{url}"}}"#
        ))
    };
    for field in ["api_url", "jev_url"] {
        for good in [
            "https://api.example.com",
            "HTTPS://api.example.com/v3",
            "http://127.0.0.1:8080",
            "http://localhost",
            "http://localhost:1/api",
            "http://[::1]:9/",
        ] {
            assert!(with(field, good).is_ok(), "{field} {good}");
        }
        for bad in [
            "http://api.example.com",
            "http://localhost.evil.com",
            "http://127.0.0.1.evil.com",
            "http://localhost@evil.com",
            "http://[::1].evil.com",
            "ftp://localhost",
            "api.example.com",
            "",
        ] {
            let e = with(field, bad).unwrap_err();
            assert!(
                e.contains(field) && e.contains("https://"),
                "{field} {bad}: {e}"
            );
        }
    }
}

#[test]
fn apps_are_the_named_folders_with_a_config_sorted() {
    let dir = tempfile::tempdir().unwrap();
    assert!(apps_in(&dir.path().join("missing")).is_empty());
    for (name, config) in [
        ("zeta", true),
        ("alpha", true),
        ("empty", false),
        ("Bad Name", true),
        ("-x", true),
    ] {
        let app = dir.path().join(name);
        std::fs::create_dir(&app).unwrap();
        if config {
            std::fs::write(app.join("config.json"), "{}").unwrap();
        }
    }
    std::fs::write(dir.path().join("file"), "").unwrap();
    let names: Vec<_> = apps_in(dir.path()).iter().map(|a| a.to_string()).collect();
    assert_eq!(names, ["alpha", "zeta"]);
}
