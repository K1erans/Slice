use super::*;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;

const SHA: &str = "9e41c6ce52368ddaca5f692e1a58fd1314216f16";
const DIGEST: &str = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn release() -> Value {
    json!({"tag_name": "build-10", "target_commitish": SHA, "draft": false, "prerelease": false,
        "assets": [
            {"id": 122, "name": "Slice.dmg", "state": "uploaded", "size": 9, "digest": DIGEST},
            {"id": 123, "name": "Slice.zip", "state": "uploaded", "size": 3, "digest": DIGEST},
        ]})
}

fn installed() -> Build {
    Build {
        number: 9,
        sha: "b".repeat(40),
    }
}

#[test]
fn only_a_newer_published_release_with_one_intact_archive_is_eligible() {
    let select = |v: Value| eligible(&installed(), v.to_string().as_bytes());
    let (build, file) = select(release()).unwrap().unwrap();
    assert_eq!((build.number, build.sha.as_str(), file.id), (10, SHA, 123));
    for number in [8, 9] {
        let mut old = release();
        old["tag_name"] = json!(format!("build-{number}"));
        old["target_commitish"] = json!(installed().sha);
        assert!(select(old).unwrap().is_none());
    }
    for (pointer, bad) in [
        ("/tag_name", json!("build-9")),
        ("/tag_name", json!("build-0")),
        ("/tag_name", json!("build-010")),
        ("/tag_name", json!("build-+10")),
        ("/tag_name", json!("build-")),
        ("/tag_name", json!("v10")),
        ("/target_commitish", json!("main")),
        ("/target_commitish", json!("x".repeat(40))),
        ("/target_commitish", json!("0".repeat(40))),
        ("/draft", json!(true)),
        ("/prerelease", json!(true)),
        ("/assets", json!([])),
        ("/assets/0/name", json!("Slice.zip")),
        ("/assets/1/name", json!("Slice.zip ")),
        ("/assets/1/id", json!(0)),
        ("/assets/1/state", json!("starter")),
        ("/assets/1/size", json!(0)),
        ("/assets/1/size", json!(u64::MAX)),
        ("/assets/1/digest", Value::Null),
        ("/assets/1/digest", json!("sha256:abc")),
    ] {
        let mut input = release();
        *input.pointer_mut(pointer).unwrap() = bad.clone();
        assert!(select(input).is_err(), "{pointer} {bad}");
    }
}

fn fake_curl(dir: &Path, body: &str) -> std::path::PathBuf {
    let curl = dir.join("fake curl");
    std::fs::write(&curl, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o700)).unwrap();
    curl
}

#[test]
fn checks_the_release_digest_before_publishing_any_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("release"), release().to_string()).unwrap();
    let curl = fake_curl(
        root,
        r#"
PATH=/usr/bin:/bin
test "$PWD" = /
test "$1" = --disable
test -z "${HOME-}${HTTPS_PROXY-}"
for url; do :; done
case "$*" in *"Accept: application/octet-stream"*) kind=bytes ;; *) kind=json ;; esac
case "$kind $url" in
    "json https://api.github.com/repositories/1494298391/releases/latest") cat "${0%/*}/release" ;;
    "bytes https://api.github.com/repositories/1494298391/releases/assets/123") cat "${0%/*}/payload" ;;
    *) exit 4 ;;
esac
"#,
    );
    let output = root.join("Slice.zip");
    let current = Build {
        number: 10,
        sha: SHA.into(),
    };
    assert_eq!(fetch(&curl, &current, &output).unwrap(), None);
    assert!(!output.exists());
    for payload in ["abd", "ab", "abcd"] {
        std::fs::write(root.join("payload"), payload).unwrap();
        assert!(fetch(&curl, &installed(), &output).is_err());
        assert!(!output.exists());
    }
    std::fs::write(root.join("payload"), "abc").unwrap();
    let got = fetch(&curl, &installed(), &output).unwrap().unwrap();
    assert_eq!(got, current);
    assert_eq!(std::fs::read(&output).unwrap(), b"abc");
    std::fs::write(&output, b"existing").unwrap();
    assert!(fetch(&curl, &installed(), &output).is_err());
    assert_eq!(std::fs::read(&output).unwrap(), b"existing");
}

#[test]
fn timeouts_and_failed_requests_do_not_leak_child_output() {
    let dir = tempfile::tempdir().unwrap();
    let curl = fake_curl(
        dir.path(),
        "echo private-message >&2; echo private-message; exit 1",
    );
    let error = fetch(&curl, &installed(), &dir.path().join("Slice.zip")).unwrap_err();
    assert!(!error.contains("private-message"));
    assert!(error.contains("Check your connection"));
    let curl = fake_curl(dir.path(), "exec /bin/sleep 20");
    let err = request(&curl, "irrelevant", "text/plain", Vec::new(), 5, Duration::from_millis(100)).unwrap_err();
    assert!(err.contains("timed out"));
}
