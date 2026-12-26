//! AM-21: a GitHub App's identity. Its private key signs a short-lived JWT; the JWT buys one installation access
//! token per installation, kept until shortly before it expires. `check` prints what the App can see.
//!
//! The key is read once and held only as `ring`'s parsed key pair. Neither the key, the JWT nor a token ever reaches
//! a log line, an error or `Debug` output.

use crate::github::{Auth, Error, Github, Token, status_error, unix_time};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[cfg(test)]
mod tests;

/// A cached token is replaced this many seconds before GitHub stops accepting it.
const TOKEN_MARGIN: i64 = 5 * 60;

/// What to tell a person whose key file isn't usable.
const GET_A_KEY: &str =
    "Use the private key from the App's settings on GitHub (Generate a private key).";

/// The App's private key.
pub struct AppKey {
    pair: RsaKeyPair,
}

impl std::fmt::Debug for AppKey {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("AppKey(…)")
    }
}

impl AppKey {
    /// Reads the PEM key at `path` after checking that only its owner can read it ([`crate::fs::read_private`]).
    pub fn load(path: &Path) -> Result<AppKey, String> {
        let pem = crate::fs::read_private(path)?;
        AppKey::from_pem(&pem).map_err(|e| format!("{} ({})", e, path.display()))
    }

    /// Parses a PEM key: PKCS#1 (`BEGIN RSA PRIVATE KEY`, what GitHub gives) or PKCS#8 (`BEGIN PRIVATE KEY`).
    pub fn from_pem(pem: &str) -> Result<AppKey, String> {
        let (parse, der) = pem_block(pem)?;
        let parsed = parse(&der);
        // ring's reasons are fixed words such as "InvalidEncoding": safe to show, but only the useful ones are.
        parsed
            .map(|pair| AppKey { pair })
            .map_err(|e| match e.to_string().as_str() {
                "WrongAlgorithm" => format!("The App's key isn't an RSA key. {GET_A_KEY}"),
                "TooSmall" => format!("The App's key is shorter than 2048 bits. {GET_A_KEY}"),
                _ => format!("The App's key isn't a valid RSA private key. {GET_A_KEY}"),
            })
    }
}

/// The first PEM block's decoded bytes and the parser for its label (`RSA PRIVATE KEY` or `PRIVATE KEY`). Text
/// around the block, padding and CRLF line ends are ignored. Messages never quote the file.
fn pem_block(pem: &str) -> Result<(ParseKey, Vec<u8>), String> {
    let mut lines = pem.lines().map(str::trim);
    let label = lines
        .by_ref()
        .find_map(|l| l.strip_prefix("-----BEGIN ")?.strip_suffix("-----"))
        .ok_or_else(|| {
            format!("The App's key isn't a PEM private key (no -----BEGIN line). {GET_A_KEY}")
        })?;
    let parse: ParseKey = match label {
        "RSA PRIVATE KEY" => RsaKeyPair::from_der,
        "PRIVATE KEY" => RsaKeyPair::from_pkcs8,
        "ENCRYPTED PRIVATE KEY" => return Err(encrypted()),
        "PUBLIC KEY" | "RSA PUBLIC KEY" | "CERTIFICATE" => {
            return Err(format!(
                "The App's key file is a public key or certificate; the App needs its private key. {GET_A_KEY}"
            ));
        }
        // EC, OPENSSH, DSA ... The label is a fixed PEM word, not key material.
        other
            if other.len() <= 40 && other.bytes().all(|b| b.is_ascii_uppercase() || b == b' ') =>
        {
            return Err(format!(
                "The App's key isn't an RSA key (it's {other}). {GET_A_KEY}"
            ));
        }
        _ => return Err(format!("The App's key isn't valid PEM. {GET_A_KEY}")),
    };
    let end = format!("-----END {label}-----");
    let mut base64 = String::new();
    let mut ended = false;
    for line in lines {
        if line == end {
            ended = true;
            break;
        }
        if line.contains(':') {
            // RFC 1421 headers: only an encrypted key carries them.
            return Err(encrypted());
        }
        base64.push_str(line);
    }
    if !ended {
        return Err(format!(
            "The App's key isn't valid PEM (no {end} line). {GET_A_KEY}"
        ));
    }
    // The decode error names the offending byte; leave it out.
    let der = STANDARD.decode(base64).map_err(|_| {
        format!("The App's key isn't valid PEM (its base64 is damaged). {GET_A_KEY}")
    })?;
    Ok((parse, der))
}

/// Parses one key encoding's DER.
type ParseKey = fn(&[u8]) -> Result<RsaKeyPair, ring::error::KeyRejected>;

fn encrypted() -> String {
    format!(
        "The App's key is encrypted with a passphrase; the App needs it unencrypted. {GET_A_KEY}"
    )
}

/// An RS256 JWT for `app_id`: issued 60 s before `now` (clock drift), expiring 9 minutes after it. Err when signing
/// fails (a broken system random number generator), with a message that holds no key material.
pub fn jwt(app_id: u64, key: &AppKey, now: i64) -> Result<String, String> {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
    let claims =
        serde_json::json!({ "iat": now - 60, "exp": now + 540, "iss": app_id.to_string() });
    let claims = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signed = format!("{header}.{claims}");
    let mut signature = vec![0; key.pair.public().modulus_len()];
    key.pair
        .sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signed.as_bytes(),
            &mut signature,
        )
        // Fails only for a wrongly sized buffer (sized above) or a broken system RNG; ring's error is a unit.
        .map_err(|_| {
            "Couldn't sign the App's JWT with its key: the system's random number generator failed"
                .to_string()
        })?;
    Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

/// The App as GitHub knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppInfo {
    /// The App's slug (for example `slice-merge-kk`).
    pub slug: String,
    /// The login its check runs and merges show: `<slug>[bot]`.
    pub bot_login: String,
}

/// One installation of the App.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installation {
    /// GitHub's installation ID.
    pub id: u64,
    /// The user or organization it's installed on.
    pub account: String,
}

/// One repository an installation can access.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// `owner/name`.
    pub full_name: String,
    /// GitHub makes an archived repository read-only. False when the listing doesn't say.
    pub archived: bool,
}

/// The App's credentials and a cache of installation tokens.
pub struct Apps {
    app_id: u64,
    key: AppKey,
    github: Arc<Github>,
    tokens: Mutex<HashMap<u64, Token>>,
}

impl Apps {
    /// The App `app_id` with its `key`, talking to `github`.
    pub fn new(app_id: u64, key: AppKey, github: Arc<Github>) -> Apps {
        Apps {
            app_id,
            key,
            github,
            tokens: Mutex::new(HashMap::new()),
        }
    }

    /// `GET /app`.
    pub fn info(&self, now: i64) -> Result<AppInfo, Error> {
        let jwt = self.jwt(now)?;
        let reply = self.github.get(Auth::Jwt(&jwt), "/app")?;
        let slug = text(&reply.body["slug"], "the App's slug")?;
        Ok(AppInfo {
            bot_login: format!("{slug}[bot]"),
            slug,
        })
    }

    /// `GET /app/installations`, every page.
    pub fn installations(&self, now: i64) -> Result<Vec<Installation>, Error> {
        let jwt = self.jwt(now)?;
        let (items, _) = self
            .github
            .get_all(Auth::Jwt(&jwt), "/app/installations?per_page=100")?;
        items
            .iter()
            .map(|i| {
                Ok(Installation {
                    id: i["id"].as_u64().ok_or_else(|| {
                        Error::Decode("an installation without a numeric id".into())
                    })?,
                    account: text(&i["account"]["login"], "an installation's account")?,
                })
            })
            .collect()
    }

    /// An access token for `installation`: the cached one until 5 minutes before it expires, then a new one from
    /// `POST /app/installations/{id}/access_tokens`.
    pub fn token(&self, installation: u64, now: i64) -> Result<Token, Error> {
        let mut tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(token) = tokens
            .get(&installation)
            .filter(|t| now < t.expires_at - TOKEN_MARGIN)
        {
            return Ok(token.clone());
        }
        let jwt = self.jwt(now)?;
        let path = format!("/app/installations/{installation}/access_tokens");
        let reply = self.github.send(
            Auth::Jwt(&jwt),
            "POST",
            &path,
            &Value::Object(Default::default()),
        )?;
        if !(200..300).contains(&reply.status) {
            return Err(status_error(reply.status, &reply.body));
        }
        // Never echo the body: it holds the token.
        let secret = reply.body["token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| Error::Decode("an access token reply without a token".into()))?;
        let expires_at = reply.body["expires_at"]
            .as_str()
            .and_then(unix_time)
            .ok_or_else(|| {
                Error::Decode("an access token reply without a valid expires_at".into())
            })?;
        let token = Token::new(secret, expires_at);
        tokens.insert(installation, token.clone());
        Ok(token)
    }

    /// `GET /installation/repositories` as `installation`, every page, archived repositories included.
    pub fn repos(&self, installation: u64, now: i64) -> Result<Vec<Repo>, Error> {
        let token = self.token(installation, now)?;
        let (items, _) = self.github.get_all(
            Auth::Token(&token),
            "/installation/repositories?per_page=100",
        )?;
        items
            .iter()
            .map(|r| {
                Ok(Repo {
                    full_name: text(&r["full_name"], "a repository's full_name")?,
                    archived: r["archived"].as_bool().unwrap_or(false),
                })
            })
            .collect()
    }

    fn jwt(&self, now: i64) -> Result<String, Error> {
        jwt(self.app_id, &self.key, now).map_err(Error::Decode)
    }
}

/// A non-empty string field, or a decode error naming `what`.
fn text(value: &Value, what: &str) -> Result<String, Error> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| Error::Decode(format!("{what} is missing")))
}

/// `check`: the App's slug, then each installation with its repositories. Err with a message a person can act on
/// (bad key file, GitHub refused the JWT, can't reach GitHub).
pub fn check(
    app_id: u64,
    key_path: &Path,
    api_url: &str,
    user_agent: &str,
    now: i64,
) -> Result<String, String> {
    let key = AppKey::load(key_path)?;
    let apps = Apps::new(
        app_id,
        key,
        Arc::new(Github::with_user_agent(api_url, user_agent)),
    );
    let explain = |e: Error| explain(app_id, api_url, e);
    let info = apps.info(now).map_err(explain)?;
    let installations = apps.installations(now).map_err(explain)?;
    let mut out = format!("App: {}\n", info.slug);
    if installations.is_empty() {
        out.push_str(&format!(
            "No installations yet. Install the App at https://github.com/apps/{}/installations/new\n",
            info.slug
        ));
    }
    for i in installations {
        let repos = apps
            .repos(i.id, now)
            .map_err(|e| format!("For installation {} on {}: {}", i.id, i.account, explain(e)))?;
        out.push_str(&format!("Installation {} on {}:\n", i.id, i.account));
        if repos.is_empty() {
            out.push_str("  (no repositories)\n");
        }
        for repo in repos {
            out.push_str(&format!("  {}\n", repo.full_name));
        }
    }
    Ok(out)
}

/// What a person should do about `e`. [`Error`]'s text never holds a secret.
fn explain(app_id: u64, api_url: &str, e: Error) -> String {
    match e {
        Error::Status { status: 401, .. } => format!(
            "GitHub refused the App's sign-in ({e}). Check that app_id {app_id} is the App this key belongs to, that the \
             key hasn't been deleted from the App's settings, and that this machine's clock is right.",
        ),
        Error::Network(_) => format!(
            "{e}. Check this machine's network and the config's api_url ({api_url}).",
        ),
        other => other.to_string(),
    }
}
