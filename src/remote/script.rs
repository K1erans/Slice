//! The fixed commands Slice runs on a repository host. ssh joins its arguments into one line
//! for the host's login shell, which may be bash, zsh or fish, so every command is
//! `sh -c '<script>'` where the script holds no `'` or `\` and no user data. The only values
//! put into a script are a checked [`BuildId`] and, for the merge App, checked [`AppName`],
//! [`RepoName`] and [`Login`] words and a number; paths, file names and messages travel only
//! inside protocol frames, and the upload's length and checksum travel on stdin ahead of it.

use slice_core::merge_app::{AppName, Login, RepoName};

/// Exit status of the run script when the server isn't installed yet.
pub const MISSING: i32 = 3;
/// Exit status when the install folder belongs to someone else or others can write to it.
pub const UNSAFE: i32 = 4;
/// Exit status when the upload couldn't be written, as on a full disk.
pub const NOT_WRITTEN: i32 = 5;
/// Exit status when the upload didn't arrive whole: its length or checksum is wrong.
pub const CUT_OFF: i32 = 6;
/// Exit status when a folder of the install can't be created, entered or written.
pub const READ_ONLY: i32 = 7;
/// Exit status when something else is where a folder of the install should be, such as a file.
pub const IN_THE_WAY: i32 = 8;
/// Exit status when `$HOME` is empty or not an absolute path, so there is no install folder.
pub const NO_HOME: i32 = 9;

/// Whether `code` is one of the install and run scripts' own exit statuses.
pub fn refused(code: i32) -> bool {
    (MISSING..=NO_HOME).contains(&code)
}

/// A Slice server build id: the 64 lowercase hex digits of `protocol::build_id`. It can
/// only be made by hashing a server, so it never holds anything but hex.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildId(String);

impl BuildId {
    pub fn of(server: &[u8]) -> BuildId {
        BuildId(slice_core::protocol::build_id(server))
    }

    /// A unique 64-hex staging folder id for one merge App upload, so concurrent clients uploading even the same
    /// build never share or delete each other's staging folder.
    pub fn staging(binary: &[u8]) -> BuildId {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        static SEQ: AtomicU64 = AtomicU64::new(0);
        let mut h = blake3::Hasher::new();
        h.update(binary);
        h.update(&std::process::id().to_le_bytes());
        h.update(&SEQ.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        if let Ok(d) = SystemTime::now().duration_since(UNIX_EPOCH) {
            h.update(&d.as_nanos().to_le_bytes());
        }
        let mut r = RandomState::new().build_hasher();
        r.write_u8(0);
        h.update(&r.finish().to_le_bytes());
        BuildId(h.finalize().to_hex().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What the install script reads on stdin: a line with the POSIX `cksum` of `server` (its CRC
/// and its length), then `server` itself. The script installs the bytes only when `cksum`
/// on the host prints the same line, so an upload cut off on the way is never installed.
/// `cksum` is on every host, unlike a BLAKE3 or even a SHA-256 tool.
pub fn upload(server: &[u8]) -> Vec<u8> {
    let (crc, len) = cksum(server);
    let mut stdin = format!("{crc} {len}\n").into_bytes();
    stdin.extend_from_slice(server);
    stdin
}

/// The POSIX `cksum` CRC of `bytes` and their length, as `cksum < file` prints them.
pub fn cksum(bytes: &[u8]) -> (u32, usize) {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = (i as u32) << 24;
            let mut bit = 0;
            while bit < 8 {
                c = if c & 0x8000_0000 != 0 {
                    (c << 1) ^ 0x04C1_1DB7
                } else {
                    c << 1
                };
                bit += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    let step = |crc: u32, byte: u8| (crc << 8) ^ TABLE[((crc >> 24) as u8 ^ byte) as usize];
    let mut crc = bytes.iter().fold(0, |crc, &b| step(crc, b));
    // The length follows the bytes, least significant byte first, without its zero bytes.
    let mut len = bytes.len();
    while len > 0 {
        crc = step(crc, len as u8);
        len >>= 8;
    }
    (!crc, bytes.len())
}

#[derive(Clone, Copy, Debug)]
pub enum Script<'a> {
    /// Prints [`PROBED`] on a line of its own, then the host's OS and architecture.
    Probe,
    /// Writes stdin, as [`upload`] makes it, to the build's install folder.
    Install(&'a BuildId),
    /// Starts the installed build on stdin and stdout.
    Run(&'a BuildId),
    /// On macOS, starts the Slice app at [`APP`] as the Slice server on stdin and stdout.
    RunApp,
    /// Writes stdin, as [`upload`] makes it, to the merge App's staging folder for the build.
    MergeUpload(&'a BuildId),
    /// Runs the staged build's `slice-merge install`, which reads a Bundle on stdin.
    MergeInstall(&'a BuildId),
    /// Runs the staged build's `slice-merge --app <name> upgrade`: installs that build in place for every App on
    /// the host, keeping their keys, configs and state.
    MergeUpgrade(&'a BuildId, &'a AppName),
    /// Runs the installed `slice-merge` for one App.
    Merge(&'a AppName, Merge<'a>),
    /// Runs `slice-app merge apps` (or legacy `slice-merge apps`), listing the merge Apps on the host.
    MergeApps(&'a BuildId),
    /// Writes stdin, as [`upload`] makes it, to the shared server App staging folder for the build.
    ApiUpload(&'a BuildId),
    /// Runs the staged build's `slice-app api install`, which reads a Grant on stdin.
    ApiInstall(&'a BuildId),
    /// Runs the staged build's `slice-app api --app <name> upgrade`.
    ApiUpgrade(&'a BuildId, &'a AppName),
    /// Runs the installed `slice-app api` (or legacy `slice-api`) for one App.
    Api(&'a AppName, Api<'a>),
    /// Runs `slice-app api apps` (or legacy `slice-api apps`), listing the API Bot Apps on the host.
    ApiApps(&'a BuildId),
}

/// What [`Script::Api`] asks the installed `slice-api`. Every value is a checked name.
#[derive(Clone, Copy, Debug)]
pub enum Api<'a> {
    Status,
    Uninstall,
    Pause(Option<&'a RepoName>, &'a Login),
    Resume(Option<&'a RepoName>, &'a Login),
    PauseApi(&'a str, &'a Login),
    ResumeApi(&'a str, &'a Login),
    ConfirmDrop(&'a str),
    Log(Option<&'a RepoName>, usize),
    Export,
    SecretSet(&'a str, Option<&'a str>),
    SecretList,
    PollOnce,
}

/// What [`Script::Merge`] asks the installed `slice-merge`. Every value is a checked name.
#[derive(Clone, Copy, Debug)]
pub enum Merge<'a> {
    /// `status --json`.
    Status,
    /// `pause <repo> --by <login>`, or `pause --all` without a repository; `--keep-updating-branches` when the
    /// flag is set.
    Pause(Option<&'a RepoName>, &'a Login, bool),
    /// `resume`, as `Pause`.
    Resume(Option<&'a RepoName>, &'a Login),
    /// `log <repo>`, keeping its last `limit` lines.
    Log(&'a RepoName, usize),
    /// `uninstall`: stops the App's service and moves its folder aside.
    Uninstall,
}

/// The line the probe prints before `uname -sm`: a login shell may print a banner first, so
/// the probe starts a new line before it, in case the banner ends without one.
pub const PROBED: &str = "SLICE-PROBE-1";

/// What the probe printed after its last [`PROBED`] line, or `None` without that line. The
/// last one counts, so a banner that holds the line can't stand in for the probe's own.
pub fn probed(stdout: &str) -> Option<&str> {
    let mut found = None;
    let mut rest = stdout;
    while let Some((line, after)) = rest.split_once('\n') {
        if line.trim_end_matches('\r') == PROBED {
            found = Some(after);
        }
        rest = after;
    }
    found
}

/// The Slice app on a Mac, under the user's home: `Slice.app` in `~/Applications`.
pub const APP: &str = "$HOME/Applications/Slice.app/Contents/MacOS/slice";

/// Refuses a `$HOME` that isn't an absolute path: an empty one would put the install folder
/// at `/.local`. `@NO@` is the exit status.
const HOME: &str = r#"case "$HOME" in /*) ;; *) exit @NO@;; esac; "#;

/// `safe` refuses (exit 4) a symlink, or a path that isn't the user's own or that the group
/// or others can write. The symlink test is its own: macOS shows a link's mode as
/// `lrwxr-xr-x`, so the mode check alone wouldn't catch one there.
const SAFE: &str = r#"safe() { [ -O "$1" ] && [ ! -L "$1" ] || exit 4; case "$(ls -ld "$1")" in ?????w*|????????w*) exit 4;; esac; }; "#;

/// The install folder is `~/.local/share/slice/@DIR@/<build id>` and the file in it `@FILE@`:
/// `server` and `slice-server` for the Slice server, `merge` and `slice-merge` for the merge
/// App's staged upload. The install and run scripts go down from `~/.local/share` one folder
/// at a time: each of `slice`, `@DIR@` and the build folder is
/// checked by name (which refuses a symlink) before anything is created in it or it is
/// entered, then checked again once entered. Below `slice` only names relative to the
/// folder just checked are used, so a folder above it that someone else can rename can't
/// swap what is written or run after the checks.
///
/// The install creates what is missing under `umask 077`, reads the upload's `cksum` line,
/// writes the rest of stdin to a temporary file that a signal or a cut-off upload removes,
/// and moves it into place only when `cksum` agrees. (`true`, not `:`, creates the file: a
/// failed redirection on a special builtin like `:` ends a POSIX shell.)
const INSTALL: &str = r#"umask 077; [ -d "$HOME/.local/share" ] || mkdir -p "$HOME/.local/share" || exit 7; cd "$HOME/.local/share" || exit 7; for p in slice @DIR@ @ID@; do if [ -e "$p" ] || [ -L "$p" ]; then safe "$p"; [ -d "$p" ] || exit 8; else mkdir "$p" || exit 7; fi; cd "$p" || exit 7; safe .; done; [ ! -d @FILE@ ] || exit 8; t=".upload.$$"; trap "rm -f $t" EXIT; trap "exit 6" HUP INT TERM; read -r c n || exit 6; true > "$t" || exit 7; cat > "$t" || exit 5; set -- $(cksum < "$t"); [ "$1 $2" = "$c $n" ] || exit 6; chmod 700 "$t" && mv -f "$t" @FILE@ || exit 5"#;

/// After an upload, from the build folder: deletes the uploads of setups that never got to install, which would
/// otherwise pile up, once nothing in them changed for two hours (`slice-merge` clears them at the same age after an
/// install). Best effort: it never fails the upload, and a `find` that can't tell ages deletes nothing.
const MERGE_SWEEP: &str = r#"; cd .. || exit 0; for d in *; do [ ${#d} = 64 ] && [ "$d" != @ID@ ] && [ -d "$d" ] && [ ! -L "$d" ] || continue; case "$d" in *[!0123456789abcdef]*) continue;; esac; n=$(find "$d" -mmin -120 2>/dev/null) && [ -z "$n" ] && rm -rf "$d" 2>/dev/null; done; true"#;

/// The server runs in a subshell that `exec`s it, not in place of this shell: a server that
/// crashes then ends this shell with the status for its signal rather than with ssh's 255,
/// so the client can tell a crash from ssh failing.
const RUN: &str = r#"[ -e "$HOME/.local/share/slice/server/@ID@/slice-server" ] || exit 3; cd "$HOME/.local/share" || exit 7; for p in slice server @ID@; do safe "$p"; cd "$p" || exit 7; safe .; done; safe ./slice-server; (exec ./slice-server --stdio) || exit $?"#;

/// The Slice app as a Slice server. Every folder from `~/Applications` down and the app itself
/// get the install folder's checks, each checked by name (which refuses a symlink), entered,
/// and checked again, so the app run is the one checked. Anything missing is exit 3.
///
/// An older Slice app without server mode may open a window and never read stdin, and the
/// client gives up on it, but sshd doesn't stop what a closed connection leaves running. So
/// the app reads stdin through `cat`: when stdin ends, `cat` ends, signals this shell, and
/// the shell stops the app a second later. A real server has quit on its own by then. The
/// shell looks every second whether the app still runs (`wait` would wait for `cat` too),
/// and ends soon after it, so an app that quits is seen to quit.
const RUN_APP: &str = r#"[ -e "@APP@" ] || exit 3; safe "$HOME/Applications"; cd "$HOME/Applications" || exit 3; safe .; for p in Slice.app Contents MacOS; do safe "$p"; cd "$p" || exit 3; safe .; done; safe ./slice; stop() { sleep 1; kill $a 2>/dev/null; }; trap stop USR1; exec 3<&0; { cat <&3 3<&-; kill -USR1 $$; } 2>/dev/null | ./slice --slice-server-stdio 3<&- & a=$!; exec 3<&-; while kill -0 $a 2>/dev/null; do sleep 1; done"#;

/// Goes to the staged `slice-app` of build `@ID@` after the run script's checks on every folder
/// from `~/.local/share/slice` down, for `install`, `upgrade` or `apps` to run.
const APP_STAGED: &str = r#"[ -e "$HOME/.local/share/slice/app/@ID@/slice-app" ] || exit 3; cd "$HOME/.local/share" || exit 7; for p in slice app @ID@; do safe "$p"; cd "$p" || exit 7; safe .; done; safe ./slice-app; "#;

/// Goes to the installed `slice-app` ([`slice_core::merge_app::BIN`]) with the same checks.
const APP_INSTALLED: &str = r#"cd "$HOME/.local/share" || exit 7; for p in slice app; do safe "$p"; cd "$p" || exit 7; safe .; done; safe ./slice-app; "#;

/// Legacy fallback for servers that haven't migrated from standalone `slice-merge` yet.
const LEGACY_MERGE: &str = r#"cd "$HOME/.local/share" || exit 7; for p in slice merge; do safe "$p"; cd "$p" || exit 7; safe .; done; safe ./slice-merge; "#;

/// Legacy fallback for servers that haven't migrated from standalone `slice-api` yet.
const LEGACY_API: &str = r#"cd "$HOME/.local/share" || exit 7; for p in slice api; do safe "$p"; cd "$p" || exit 7; safe .; done; safe ./slice-api; "#;

fn api_command(exe: &str, app: &AppName, what: Api) -> String {
    let app = app.as_str();
    match what {
        Api::Status => format!("{exe} --app {app} status --json"),
        Api::Uninstall => format!("{exe} --app {app} uninstall"),
        Api::Pause(repo, by) => {
            let target = repo.map_or("--all", |r| r.as_str());
            format!("{exe} --app {app} pause {target} --by {}", by.as_str())
        }
        Api::Resume(repo, by) => {
            let target = repo.map_or("--all", |r| r.as_str());
            format!("{exe} --app {app} resume {target} --by {}", by.as_str())
        }
        Api::PauseApi(api_id, by) => {
            assert!(slice_core::api_bot::manifest::valid_api_id(api_id));
            format!("{exe} --app {app} pause --api {api_id} --by {}", by.as_str())
        }
        Api::ResumeApi(api_id, by) => {
            assert!(slice_core::api_bot::manifest::valid_api_id(api_id));
            format!("{exe} --app {app} resume --api {api_id} --by {}", by.as_str())
        }
        Api::ConfirmDrop(api_id) => {
            assert!(slice_core::api_bot::manifest::valid_api_id(api_id));
            format!("{exe} --app {app} confirm-drop {api_id}")
        }
        Api::Log(Some(repo), limit) => format!(
            "o=$({exe} --app {app} log {}) || exit $?; printf %s \"$o\" | tail -n {limit}",
            repo.as_str()
        ),
        Api::Log(None, limit) => format!(
            "o=$({exe} --app {app} log) || exit $?; printf %s \"$o\" | tail -n {limit}"
        ),
        Api::Export => format!("{exe} --app {app} export"),
        Api::SecretSet(name, host) => {
            assert!(slice_core::api_bot::valid_auth_env(name));
            match host {
                Some(h) => {
                    assert!(
                        !h.is_empty()
                            && h.chars()
                                .all(|c| c.is_ascii_alphanumeric() || ".-_:".contains(c))
                    );
                    format!("{exe} --app {app} secret set {name} --host {h}")
                }
                None => format!("{exe} --app {app} secret set {name}"),
            }
        }
        Api::SecretList => format!("{exe} --app {app} secret list"),
        Api::PollOnce => format!("{exe} --app {app} poll-once"),
    }
}

/// The command after binary checks: `exe` (`./slice-app merge` or legacy `./slice-merge`) with `app`'s name
/// and `merge`'s words, each a checked name that holds no shell syntax. A log keeps its last `limit` lines
/// and exits with the binary's status, not `tail`'s (`printf %s`: `echo` may read the backslashes in JSON).
fn merge_command(exe: &str, app: &AppName, merge: Merge) -> String {
    let change = |verb: &str, repo: Option<&RepoName>, by: &Login| {
        let target = repo.map_or("--all", |r| r.as_str());
        format!("{verb} {target} --by {}", by.as_str())
    };
    let app = app.as_str();
    match merge {
        Merge::Status => format!("{exe} --app {app} status --json"),
        Merge::Uninstall => format!("{exe} --app {app} uninstall"),
        Merge::Pause(repo, by, keep_updating_branches) => {
            let keep = if keep_updating_branches {
                " --keep-updating-branches"
            } else {
                ""
            };
            format!("{exe} --app {app} {}{keep}", change("pause", repo, by))
        }
        Merge::Resume(repo, by) => {
            format!("{exe} --app {app} {}", change("resume", repo, by))
        }
        Merge::Log(repo, limit) => format!(
            "o=$({exe} --app {app} log {}) || exit $?; printf %s \"$o\" | tail -n {limit}",
            repo.as_str()
        ),
    }
}

/// Runs `unified_cmd` under `slice-app` when installed, else falls back to `legacy_cmd` under the standalone
/// binary path (`legacy_path` / `legacy_enter`) so pre-migration servers keep working until upgraded.
fn prefer_unified(
    unified_cmd: &str,
    legacy_path: &str,
    legacy_enter: &str,
    legacy_cmd: &str,
) -> String {
    format!(
        "if [ -e \"$HOME/.local/share/slice/app/slice-app\" ]; then {APP_INSTALLED}{unified_cmd}; \
         elif [ -e \"$HOME/{legacy_path}\" ]; then {legacy_enter}{legacy_cmd}; \
         else exit 3; fi"
    )
}

/// The remote command for `script`, as the last ssh argument.
pub fn command(script: Script) -> String {
    let home = |no: i32| HOME.replace("@NO@", &no.to_string());
    let install = |id: &BuildId, dir: &str, file: &str| {
        let text = INSTALL.replace("@ID@", id.as_str());
        home(NO_HOME) + SAFE + &text.replace("@DIR@", dir).replace("@FILE@", file)
    };
    let text = match script {
        Script::Probe => format!("echo; echo {PROBED}; uname -sm"),
        Script::Install(id) => install(id, "server", "slice-server"),
        Script::Run(id) => home(NO_HOME) + SAFE + &RUN.replace("@ID@", id.as_str()),
        // Without a home there is no app in it.
        Script::RunApp => home(MISSING) + SAFE + &RUN_APP.replace("@APP@", APP),
        Script::MergeUpload(id) | Script::ApiUpload(id) => {
            install(id, "app", "slice-app") + &MERGE_SWEEP.replace("@ID@", id.as_str())
        }
        Script::MergeInstall(id) => {
            home(NO_HOME)
                + SAFE
                + &APP_STAGED.replace("@ID@", id.as_str())
                + "./slice-app merge install"
        }
        Script::MergeUpgrade(id, app) => {
            home(NO_HOME)
                + SAFE
                + &APP_STAGED.replace("@ID@", id.as_str())
                + &format!("./slice-app merge --app {} upgrade", app.as_str())
        }
        Script::Merge(app, merge) => {
            home(NO_HOME)
                + SAFE
                + &prefer_unified(
                    &merge_command("./slice-app merge", app, merge),
                    slice_core::merge_app::LEGACY_MERGE_BIN,
                    LEGACY_MERGE,
                    &merge_command("./slice-merge", app, merge),
                )
        }
        Script::MergeApps(id) => {
            let staged = APP_STAGED.replace("@ID@", id.as_str());
            let fallback = prefer_unified(
                "./slice-app merge apps",
                slice_core::merge_app::LEGACY_MERGE_BIN,
                LEGACY_MERGE,
                "./slice-merge apps",
            );
            format!(
                "{}{SAFE}if [ -e \"$HOME/.local/share/slice/app/{}/slice-app\" ]; then {staged}./slice-app merge apps; else {fallback}; fi",
                home(NO_HOME),
                id.as_str()
            )
        }
        Script::ApiInstall(id) => {
            home(NO_HOME)
                + SAFE
                + &APP_STAGED.replace("@ID@", id.as_str())
                + "./slice-app api install"
        }
        Script::ApiUpgrade(id, app) => {
            home(NO_HOME)
                + SAFE
                + &APP_STAGED.replace("@ID@", id.as_str())
                + &format!("./slice-app api --app {} upgrade", app.as_str())
        }
        Script::Api(app, what) => {
            home(NO_HOME)
                + SAFE
                + &prefer_unified(
                    &api_command("./slice-app api", app, what),
                    slice_core::merge_app::LEGACY_API_BIN,
                    LEGACY_API,
                    &api_command("./slice-api", app, what),
                )
        }
        Script::ApiApps(id) => {
            let staged = APP_STAGED.replace("@ID@", id.as_str());
            let fallback = prefer_unified(
                "./slice-app api apps",
                slice_core::merge_app::LEGACY_API_BIN,
                LEGACY_API,
                "./slice-api apps",
            );
            format!(
                "{}{SAFE}if [ -e \"$HOME/.local/share/slice/app/{}/slice-app\" ]; then {staged}./slice-app api apps; else {fallback}; fi",
                home(NO_HOME),
                id.as_str()
            )
        }
    };
    assert!(
        !text.contains(['\'', '\\']),
        "a remote script must not hold quotes or backslashes"
    );
    format!("sh -c '{text}'")
}
