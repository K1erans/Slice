//! The merge App's GitHub call (AM-31), through `gh` like every other GitHub call: whether the account the App is
//! for is an organization. The manifest flow's code is exchanged on the server, never here, so the App's key never
//! reaches this computer and the code never sits in a `gh` command line.

use super::{Result, get};
use slice_core::merge_app::Login;

/// Whether `login` is an organization (`GET users/<login>`'s `type`), else a user.
pub fn is_org(login: &str) -> Result<bool> {
    let login = Login::parse(login.trim())?;
    let account = get(&format!("users/{}", login.as_str()))?;
    match account["type"].as_str() {
        Some(kind) => Ok(kind == "Organization"),
        None => Err(format!(
            "GitHub didn't say whether {} is a user or an organization.",
            login.as_str()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::{env, fs};

    /// Runs `test` again in a child process whose `gh` is a fixture, in a temp folder: like the inbox rig, a write
    /// answers `reply/<METHOD_endpoint, " /?=" as _>.json` (`.err` fails with its text) and a read
    /// `rest/<endpoint, "/?=" as _>.json`. Each request is appended to `requests`.
    fn in_fixture(test: &str) {
        let dir = tempfile::Builder::new()
            .prefix("slice-merge-app-gh")
            .tempdir()
            .unwrap();
        let gh = dir.path().join("gh");
        fs::write(
            &gh,
            r#"#!/bin/sh
set -eu
test "$1 $2 $3 $4" = "api --hostname github.com --method"
method="$5"
endpoint="$6"
echo "$method $endpoint" >> requests
if test "$method" = GET; then
    answer="rest/$(echo "$endpoint" | tr '/?=' '___')"
else
    test "$7 $8" = "--input -"
    cat > last-body
    answer="reply/$(echo "$method $endpoint" | tr ' /?=' '____')"
fi
if test -f "$answer.err"; then cat "$answer.err" >&2; exit 1; fi
if test -f "$answer.json"; then cat "$answer.json"; exit; fi
echo "No fixture for $method $endpoint" >&2
exit 1
"#,
        )
        .unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(dir.path().join("reply")).unwrap();
        fs::create_dir(dir.path().join("rest")).unwrap();
        let status = Command::new(env::current_exe().unwrap())
            .current_dir(dir.path())
            .args([
                "--exact",
                &format!("github::merge_app::tests::{test}"),
                "--nocapture",
            ])
            .env("SLICE_MERGE_APP_GH", "1")
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .status();
        dir.close().unwrap();
        assert!(status.unwrap().success());
    }

    fn child() -> bool {
        env::var_os("SLICE_MERGE_APP_GH").is_some()
    }

    fn requests() -> String {
        fs::read_to_string("requests").unwrap_or_default()
    }

    #[test]
    fn github_inbox_owner_kind_is_read_from_the_account() {
        if !child() {
            return in_fixture("github_inbox_owner_kind_is_read_from_the_account");
        }
        fs::write(
            "rest/users_acme.json",
            r#"{"login":"acme","type":"Organization"}"#,
        )
        .unwrap();
        fs::write("rest/users_sam.json", r#"{"login":"sam","type":"User"}"#).unwrap();
        fs::write("rest/users_ghost.json", r#"{"login":"ghost"}"#).unwrap();
        fs::write("rest/users_nobody.err", "gh: Not Found (HTTP 404)").unwrap();
        assert_eq!(is_org("acme"), Ok(true));
        assert_eq!(is_org("  sam \n"), Ok(false));
        assert!(is_org("ghost").unwrap_err().contains("ghost"));
        assert!(is_org("nobody").unwrap_err().contains("HTTP 404"));
        let before = requests();
        for login in ["", "a b", "../x", &"a".repeat(40)] {
            assert!(is_org(login).is_err(), "{login:?}");
        }
        assert_eq!(requests(), before);
        assert_eq!(
            before,
            "GET users/acme\nGET users/sam\nGET users/ghost\nGET users/nobody\n"
        );
    }
}
