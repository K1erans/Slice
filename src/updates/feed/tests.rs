use super::*;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;

const SHA: &str = "9e41c6ce52368ddaca5f692e1a58fd1314216f16";
const DIGEST: &str = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn runs() -> Value {
    let repo = json!({"id": 1494298391, "full_name":"K1erans/slice"});
    json!({"total_count": 10, "workflow_runs": [{
        "id": 700, "run_number": 10, "event": "push", "status":"completed",
        "conclusion":"success", "path": ".github/workflows/macos.yml",
        "head_branch":"main", "head_sha": SHA, "repository":repo, "head_repository":repo
    }]})
}

fn artifacts() -> Value {
    json!({"total_count": 1, "artifacts":[{
        "id":123, "name":"Slice-macOS-arm64","expired":false, "digest":DIGEST, "size_in_bytes":3,
        "workflow_run":{"id":700,"head_branch":"main","head_sha":SHA,
            "repository_id":1494298391,"head_repository_id":1494298391}
    }]})
}

fn installed() -> Build {
    Build {
        number: 9,
        sha: "b".repeat(40),
    }
}

#[test]
fn only_a_newer_main_push_from_the_packaging_workflow_is_eligible() {
    let select = |v: Value| eligible(&installed(), v.to_string().as_bytes());
    assert_eq!(select(runs()).unwrap().unwrap().id, 700);
    for number in [8, 9] {
        let mut old = runs();
        old["workflow_runs"][0]["run_number"] = json!(number);
        old["workflow_runs"][0]["head_sha"] = json!(installed().sha);
        assert!(select(old).unwrap().is_none());
    }
    for (pointer, bad) in [
        ("/event", json!("pull_request")),
        ("/head_branch", json!("main ")),
        ("/run_number", json!(0)),
        ("/run_number", json!(9)),
        ("/id", json!(0)),
        ("/head_sha", json!("")),
        ("/head_sha", json!("x".repeat(40))),
        ("/path", json!(".github/workflows/test.yml")),
        ("/repository/id", json!(909)),
        ("/head_repository/full_name", json!("someone/slice")),
        ("/head_repository/id", json!(77)),
        ("/status", json!("waiting")),
        ("/conclusion", json!("failure")),
        ("/conclusion", Value::Null),
    ] {
        let mut input = runs();
        *input["workflow_runs"][0].pointer_mut(pointer).unwrap() = bad;
        assert!(select(input).is_err(), "{pointer}");
    }
    let mut duplicate = runs();
    duplicate["workflow_runs"]
        .as_array_mut()
        .unwrap()
        .push(runs()["workflow_runs"][0].clone());
    assert!(select(duplicate).is_err());
}

#[test]
fn download_rejects_ambiguous_expired_or_unrelated_artifacts() {
    let run = eligible(&installed(), runs().to_string().as_bytes())
        .unwrap()
        .unwrap();
    let select = |v: Value| artifact(&run, v.to_string().as_bytes());
    assert_eq!(select(artifacts()).unwrap().id, 123);
    for (pointer, bad) in [
        ("/id", json!(0)),
        ("/name", json!("Slice-macOS-arm64 ")),
        ("/name", json!("Other-macOS-arm64")),
        ("/expired", json!(true)),
        ("/digest", Value::Null),
        ("/digest", json!("sha256:abc")),
        ("/size_in_bytes", json!(0)),
        ("/size_in_bytes", json!(u64::MAX)),
        ("/workflow_run/id", json!(777)),
        ("/workflow_run/head_sha", json!("b".repeat(40))),
        ("/workflow_run/head_branch", json!("test")),
        ("/workflow_run/repository_id", json!(700)),
        ("/workflow_run/head_repository_id", json!(700)),
    ] {
        let mut input = artifacts();
        *input["artifacts"][0].pointer_mut(pointer).unwrap() = bad;
        assert!(select(input).is_err(), "{pointer}");
    }
    let mut dup = artifacts();
    dup["total_count"] = json!(2);
    assert!(select(dup.clone()).is_err());
    dup["artifacts"]
        .as_array_mut()
        .unwrap()
        .push(artifacts()["artifacts"][0].clone());
    assert!(select(dup).is_err());
}

fn fake_gh(dir: &Path, body: &str) -> std::path::PathBuf {
    let gh = dir.join("fake gh");
    std::fs::write(&gh, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700)).unwrap();
    gh
}

#[test]
fn checks_authenticated_digest_before_publishing_any_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("runs"), runs().to_string()).unwrap();
    std::fs::write(root.join("artifacts"), artifacts().to_string()).unwrap();
    let gh = fake_gh(
        root,
        r#"
test "$PWD" = /
test "$1 $2 $3" = 'api --hostname github.com'
test -z "${GH_TOKEN-}${GH_HOST-}${GH_REPO-}${GIT_DIR-}"
case "$4" in
    repos/K1erans/slice/actions/workflows/macos.yml/runs\?*) cat "${0%/*}/runs" ;;
    repos/K1erans/slice/actions/runs/700/artifacts\?name=Slice-macOS-arm64\&per_page=2) cat "${0%/*}/artifacts" ;;
    repos/K1erans/slice/actions/artifacts/123/zip) cat "${0%/*}/payload" ;;
    *) exit 4 ;;
esac
"#,
    );
    let output = root.join("outer.zip");
    let current = Build {
        number: 10,
        sha: SHA.into(),
    };
    assert_eq!(fetch(&gh, &current, &output).unwrap(), None);
    assert!(!output.exists());
    for payload in ["abd", "ab", "abcd"] {
        std::fs::write(root.join("payload"), payload).unwrap();
        assert!(fetch(&gh, &installed(), &output).is_err());
        assert!(!output.exists());
    }
    std::fs::write(root.join("payload"), "abc").unwrap();
    let got = fetch(&gh, &installed(), &output).unwrap().unwrap();
    assert_eq!(got, current);
    assert_eq!(std::fs::read(&output).unwrap(), b"abc");
    std::fs::write(&output, b"existing").unwrap();
    assert!(fetch(&gh, &installed(), &output).is_err());
    assert_eq!(std::fs::read(&output).unwrap(), b"existing");
}

#[test]
fn timeouts_and_failed_auth_do_not_leak_child_output() {
    let dir = tempfile::tempdir().unwrap();
    let gh = fake_gh(
        dir.path(),
        "echo private-message >&2; echo private-message; exit 1",
    );
    let error = fetch(&gh, &installed(), &dir.path().join("outer.zip")).unwrap_err();
    assert!(!error.contains("private-message"));
    assert!(error.contains("gh auth login"));
    let gh = fake_gh(dir.path(), "exec /bin/sleep 20");
    let err = request(&gh, "irrelevant", Vec::new(), 5, Duration::from_millis(100)).unwrap_err();
    assert!(err.contains("timed out"));
}
