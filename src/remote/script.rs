//! The fixed commands Slice runs on a repository host. ssh joins its arguments into one line
//! for the host's login shell, which may be bash, zsh or fish, so every command is
//! `sh -c '<script>'` where the script holds no `'` or `\` and no user data. The only value
//! put into a script is a checked [`BuildId`]; paths, file names and messages travel only
//! inside protocol frames.

/// Exit status of the run script when the server isn't installed yet.
pub const MISSING: i32 = 3;
/// Exit status when the install folder belongs to someone else or others can write to it.
pub const UNSAFE: i32 = 4;
/// Exit status when the upload couldn't be written.
pub const NOT_WRITTEN: i32 = 5;

/// A Slice server build id: the 64 lowercase hex digits of `protocol::build_id`. It can
/// only be made by hashing a server, so it never holds anything but hex.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildId(String);

impl BuildId {
    pub fn of(server: &[u8]) -> BuildId {
        BuildId(slice_core::protocol::build_id(server))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Script<'a> {
    /// Prints [`PROBED`] on a line of its own, then the host's OS and architecture.
    Probe,
    /// Writes stdin to the build's install folder.
    Install(&'a BuildId),
    /// Starts the installed build on stdin and stdout.
    Run(&'a BuildId),
    /// On macOS, starts the Slice app at [`APP`] as the Slice server on stdin and stdout.
    RunApp,
}

/// The line the probe prints before `uname -sm`: a login shell may print a banner first, so
/// the probe starts a new line before it, in case the banner ends without one.
pub const PROBED: &str = "SLICE-PROBE-1";

/// What the probe printed after its [`PROBED`] line, or `None` without that line.
pub fn probed(stdout: &str) -> Option<&str> {
    let mut rest = stdout;
    loop {
        let (line, after) = rest.split_once('\n')?;
        if line.trim_end_matches('\r') == PROBED {
            return Some(after);
        }
        rest = after;
    }
}

/// The Slice app on a Mac, under the user's home: `Slice.app` in `~/Applications`.
pub const APP: &str = "$HOME/Applications/Slice.app/Contents/MacOS/slice";

/// The install folder. The install and run scripts check every folder from `slice` down,
/// then enter the build folder, check it again and use only paths relative to it, so a
/// folder above `slice` that someone else can rename can't swap what runs after the checks.
const PLACES: &str =
    r#"s="$HOME/.local/share/slice"; b="$s/server"; d="$b/@ID@"; f="$d/slice-server"; "#;

/// `safe` refuses (exit 4) a symlink, or a path that isn't the user's own or that the group
/// or others can write. The symlink test is its own: macOS shows a link's mode as
/// `lrwxr-xr-x`, so the mode check alone wouldn't catch one there.
const SAFE: &str = r#"safe() { [ -O "$1" ] && [ ! -L "$1" ] || exit 4; case "$(ls -ld "$1")" in ?????w*|????????w*) exit 4;; esac; }; "#;

const INSTALL: &str = r#"umask 077; mkdir -p "$d" || exit 5; safe "$s"; safe "$b"; cd "$d" || exit 5; safe .; t=".upload.$$"; cat > "$t" && chmod 700 "$t" && mv -f "$t" slice-server || { rm -f "$t"; exit 5; }"#;

const RUN: &str = r#"[ -e "$f" ] || exit 3; safe "$s"; safe "$b"; cd "$d" || exit 4; safe .; safe ./slice-server; exec ./slice-server --stdio"#;

/// The Slice app as a Slice server. Every folder from `~/Applications` down and the app itself
/// get the install folder's checks, each checked by name (which refuses a symlink), entered,
/// and checked again, so the app run is the one checked. Anything missing is exit 3.
const RUN_APP: &str = r#"[ -e "@APP@" ] || exit 3; safe "$HOME/Applications"; cd "$HOME/Applications" || exit 3; safe .; for p in Slice.app Contents MacOS; do safe "$p"; cd "$p" || exit 3; safe .; done; safe ./slice; exec ./slice --slice-server-stdio"#;

/// The remote command for `script`, as the last ssh argument.
pub fn command(script: Script) -> String {
    let text = match script {
        Script::Probe => format!("echo; echo {PROBED}; uname -sm"),
        Script::Install(id) => PLACES.replace("@ID@", id.as_str()) + SAFE + INSTALL,
        Script::Run(id) => PLACES.replace("@ID@", id.as_str()) + SAFE + RUN,
        Script::RunApp => SAFE.to_owned() + &RUN_APP.replace("@APP@", APP),
    };
    assert!(
        !text.contains(['\'', '\\']),
        "a remote script must not hold quotes or backslashes"
    );
    format!("sh -c '{text}'")
}
