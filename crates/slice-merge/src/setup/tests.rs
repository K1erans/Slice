use super::*;

#[test]
fn the_api_url_override_is_https_or_this_machine() {
    assert_eq!(api_url(None).unwrap(), API_URL);
    assert_eq!(api_url(Some(String::new())).unwrap(), API_URL);
    for ok in [
        "https://ghe.example/api/v3",
        "http://127.0.0.1:8080",
        "http://localhost:1",
    ] {
        assert_eq!(api_url(Some(ok.into())).unwrap(), ok);
    }
    for bad in [
        "http://example.com",
        "http://127.0.0.1@example.com",
        "ftp://x",
    ] {
        assert!(api_url(Some(bad.into())).unwrap_err().contains(API_URL_VAR));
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
