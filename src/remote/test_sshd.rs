//! Test rigs for remote repositories: a real `slice-server` build, a fake `ssh` that runs the
//! remote command under a temporary home, and a user-mode sshd on 127.0.0.1 for the opt-in
//! end-to-end test (`SLICE_SSH_E2E=1`), plus the helpers the remote tests share.
use super::servers::Source;
use super::{Candidate, Platform, Transport};
use slice_core::fixture::Repo;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// `slice-server`, built once per test run into its own target folder (the outer `cargo
/// test` holds the lock on the main one).
pub fn server_binary() -> &'static Path {
    static BINARY: OnceLock<PathBuf> = OnceLock::new();
    BINARY.get_or_init(|| {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/remote-tests");
        let built = Command::new(option_env!("CARGO").unwrap_or("cargo"))
            .args([
                "build",
                "--locked",
                "--quiet",
                "-p",
                "slice-server",
                "--features",
                "fixture",
                "--target-dir",
            ])
            .arg(&target)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .expect("cargo runs");
        assert!(
            built.status.success(),
            "building slice-server failed: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        target.join("debug/slice-server")
    })
}

/// A file name that is a shell command, and a branch name with `;`: both must stay data.
pub const HOSTILE: &str = "$(touch PWNED); x";
pub const BRANCH: &str = "topic;touch${IFS}PWNED";

/// A repository with one commit on main. Signing is off: a user's global config may sign,
/// and over the real sshd the server's Git reads it.
pub fn repo() -> Repo {
    let repo = Repo::new();
    repo.git(&["config", "commit.gpgsign", "false"]);
    fs::write(repo.root.join("README"), "hello\n").unwrap();
    repo.git(&["add", "README"]);
    repo.git(&["commit", "-m", "initial"]);
    repo
}

/// Checks that no hostile name ran: no `PWNED` in `places` or the current folder.
pub fn no_pwned(places: &[&Path]) {
    for place in places.iter().chain([&Path::new(".")]) {
        assert!(
            !place.join("PWNED").exists(),
            "PWNED in {}",
            place.display()
        );
    }
}

/// The platform these tests run on.
pub fn native() -> Platform {
    Platform::native().expect("tests run on Linux x86_64 or aarch64")
}

/// A candidate list holding just `server` for this machine's platform.
pub fn servers(server: &Path) -> Vec<Candidate> {
    vec![Candidate {
        platform: native(),
        source: Source::File(server.to_owned()),
    }]
}

fn executable(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A stand-in for `ssh`: it drops the options up to `-- <host>`, logs the remote command,
/// and runs it with `/bin/sh -c` under a temporary home, the way a login shell would.
pub struct FakeSsh {
    dir: TempDir,
}

impl FakeSsh {
    pub fn new() -> FakeSsh {
        FakeSsh::login("")
    }

    /// Like `new`, with `login` run by the host's shell before each remote command, the way a
    /// login shell prints a banner. It goes inside a double-quoted string of the fake `ssh`.
    pub fn login(login: &str) -> FakeSsh {
        FakeSsh::with(login, false)
    }

    /// Like `login`, but the remote command runs as a child of the fake `ssh`, the way sshd
    /// runs it: killing `ssh` leaves it running until its stdin closes.
    pub fn detached(login: &str) -> FakeSsh {
        FakeSsh::with(login, true)
    }

    fn with(login: &str, detached: bool) -> FakeSsh {
        let dir = tempfile::Builder::new()
            .prefix("slice-fake-ssh")
            .tempdir()
            .unwrap();
        fs::create_dir(dir.path().join("home")).unwrap();
        let (before, after) = if detached {
            ("exec 3<&0; ", " <&3 3<&- & wait $!")
        } else {
            ("exec ", "")
        };
        let script = format!(
            "#!/bin/sh\n\
             while [ \"$#\" -gt 0 ]; do a=\"$1\"; shift; [ \"$a\" = -- ] && break; done\n\
             shift\n\
             printf '%s\\n' \"$1\" >> '{log}'\n\
             {before}env -u XDG_CONFIG_HOME HOME='{home}' /bin/sh -c \"{login}$1\"{after}\n",
            log = dir.path().join("log").display(),
            home = dir.path().join("home").display(),
        );
        executable(&dir.path().join("ssh"), &script);
        FakeSsh { dir }
    }

    pub fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    /// Runs the script through `/bin/sh` rather than executing it: a file this process
    /// wrote can't be executed while another test thread's fork still holds it open.
    pub fn transport(&self, servers: Vec<Candidate>) -> Transport {
        Transport {
            program: "/bin/sh".into(),
            leading: vec![self.dir.path().join("ssh").into()],
            servers,
        }
    }

    /// Every remote command run so far, in order.
    pub fn commands(&self) -> Vec<String> {
        let log = fs::read_to_string(self.dir.path().join("log")).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }
}

impl Drop for FakeSsh {
    fn drop(&mut self) {
        kill_servers(&self.home());
    }
}

/// Kills every process whose executable lies under `dir`: the Slice servers installed there.
pub fn kill_servers(dir: &Path) {
    // Executables come as real paths, and a temporary folder can sit behind a link (macOS's
    // /var is /private/var).
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_owned());
    for (pid, exe) in executables() {
        if exe.starts_with(&dir) {
            let _ = Command::new("kill")
                .arg("-KILL")
                .arg(pid.to_string())
                .status();
        }
    }
}

/// Every process's id and executable, from /proc.
#[cfg(target_os = "linux")]
fn executables() -> Vec<(u32, PathBuf)> {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            Some((pid, fs::read_link(entry.path().join("exe")).ok()?))
        })
        .collect()
}

/// Every process's id and the files it runs from (its executable and libraries), from `lsof`:
/// macOS has no /proc, and its `ps` shows argv[0], which for a server is `./slice-server`.
#[cfg(not(target_os = "linux"))]
fn executables() -> Vec<(u32, PathBuf)> {
    let Ok(out) = Command::new("lsof")
        .args(["-w", "-n", "-P", "-d", "txt", "-F", "pn"])
        .output()
    else {
        return Vec::new();
    };
    // Field lines: `p<pid>` starts a process, `n<path>` names one of its files.
    let mut pid = None;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            if let Some(id) = line.strip_prefix('p') {
                pid = id.parse().ok();
                return None;
            }
            Some((pid?, PathBuf::from(line.strip_prefix('n')?)))
        })
        .collect()
}

/// A user-mode sshd on 127.0.0.1 with throwaway keys, logging in as this user with the real
/// home. Connect through [`Sshd::transport`] to the host alias [`Sshd::HOST`].
pub struct Sshd {
    dir: TempDir,
    process: Child,
}

impl Sshd {
    pub const HOST: &str = "slice-e2e";

    pub fn start() -> Sshd {
        Sshd::start_with("")
    }

    /// Like `start`, with `extra` lines appended to the sshd config.
    pub fn start_with(extra: &str) -> Sshd {
        let dir = tempfile::Builder::new()
            .prefix("slice-sshd")
            .tempdir()
            .unwrap();
        let at = |name: &str| dir.path().join(name);
        for key in ["host_key", "client_key"] {
            let status = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(at(key))
                .status()
                .unwrap();
            assert!(status.success());
        }
        fs::copy(at("client_key.pub"), at("authorized_keys")).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        fs::write(
            at("sshd_config"),
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\n\
                 PasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\n\
                 PidFile {}\nStrictModes no\n{extra}",
                at("host_key").display(),
                at("authorized_keys").display(),
                at("sshd.pid").display(),
            ),
        )
        .unwrap();
        let host_key = fs::read_to_string(at("host_key.pub")).unwrap();
        fs::write(at("known_hosts"), format!("[127.0.0.1]:{port} {host_key}")).unwrap();
        fs::write(
            at("ssh_config"),
            format!(
                "Host {}\n  HostName 127.0.0.1\n  Port {port}\n  IdentityFile {}\n  IdentitiesOnly yes\n  UserKnownHostsFile {}\n",
                Sshd::HOST,
                at("client_key").display(),
                at("known_hosts").display(),
            ),
        )
        .unwrap();
        let process = Command::new("/usr/bin/sshd")
            .arg("-D")
            .arg("-f")
            .arg(at("sshd_config"))
            .arg("-E")
            .arg(at("sshd.log"))
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "sshd didn't start"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        Sshd { dir, process }
    }

    /// The real `ssh` with this sshd's config ahead of the hardening options.
    pub fn transport(&self, servers: Vec<Candidate>) -> Transport {
        Transport {
            program: "ssh".into(),
            leading: vec!["-F".into(), self.dir.path().join("ssh_config").into()],
            servers,
        }
    }
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
