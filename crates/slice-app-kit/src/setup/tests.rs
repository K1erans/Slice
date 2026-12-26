use super::*;

const SPEC: AppSpec = AppSpec {
    program: "slice-merge",
    subcommand: "merge",
    label: "merge App",
    bin: slice_core::merge_app::BIN,
    legacy_bin: slice_core::merge_app::LEGACY_MERGE_BIN,
    staging: slice_core::merge_app::STAGING,
    prev_bin: slice_core::merge_app::PREV_BIN,
    dir_name: "slice-merge",
    config_env: "SLICE_MERGE_CONFIG",
    api_url_env: "SLICE_MERGE_API_URL",
    tools_env: "SLICE_MERGE_TOOLS",
    watch_env: "SLICE_MERGE_WATCH_SECS",
    unit_prefix: "slice-merge-",
    unit_description: "Slice merge App",
    launchd_prefix: "dev.slice.merge.",
    default_app: "slice-merge",
    setup_again: "Start Set up merge App again.",
};

#[test]
fn the_api_url_override_is_https_or_this_machine() {
    assert_eq!(api_url(&SPEC, None).unwrap(), API_URL);
    assert_eq!(api_url(&SPEC, Some(String::new())).unwrap(), API_URL);
    for ok in [
        "https://ghe.example/api/v3",
        "http://127.0.0.1:8080",
        "http://localhost:1",
    ] {
        assert_eq!(api_url(&SPEC, Some(ok.into())).unwrap(), ok);
    }
    for bad in [
        "http://example.com",
        "http://127.0.0.1@example.com",
        "ftp://x",
    ] {
        assert!(
            api_url(&SPEC, Some(bad.into()))
                .unwrap_err()
                .contains(SPEC.api_url_env)
        );
    }
}

#[test]
fn the_owner_is_asked_for_and_checked() {
    let owner = ask_owner(&mut "acme\ny\n".as_bytes()).unwrap();
    assert_eq!(
        owner,
        Owner {
            login: "acme".into(),
            org: true
        }
    );
    let owner = ask_owner(&mut "octo\n\n".as_bytes()).unwrap();
    assert_eq!(
        owner,
        Owner {
            login: "octo".into(),
            org: false
        }
    );
    assert!(
        ask_owner(&mut "".as_bytes())
            .unwrap_err()
            .contains("--owner")
    );
    assert!(ask_owner(&mut "not a login\nn\n".as_bytes()).is_err());
}
