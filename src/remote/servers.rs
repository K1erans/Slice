//! Which Slice server binary fits a host, and where this build of Slice finds it.
use crate::local::Result;
use crate::remote::Host;
use std::borrow::Cow;
use std::path::PathBuf;

/// The host operating systems Slice carries a server for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Os {
    Linux,
    MacOs,
}

/// The host architectures Slice carries a server for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Arch {
    X86_64,
    Aarch64,
}

/// A host's OS and architecture: what picks the Slice server to upload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Platform {
    pub os: Os,
    pub arch: Arch,
}

impl Os {
    pub fn name(self) -> &'static str {
        match self {
            Os::Linux => "Linux",
            Os::MacOs => "macOS",
        }
    }
}

impl Arch {
    pub fn name(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64",
            Arch::Aarch64 => "aarch64",
        }
    }
}

impl Platform {
    pub const ALL: [Platform; 3] = [
        Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
        },
        Platform {
            os: Os::Linux,
            arch: Arch::Aarch64,
        },
        Platform {
            os: Os::MacOs,
            arch: Arch::Aarch64,
        },
    ];

    /// The folder that holds this platform's server: `linux-x86_64`, `macos-aarch64`.
    pub fn dir(self) -> String {
        format!(
            "{}-{}",
            self.os.name().to_ascii_lowercase(),
            self.arch.name()
        )
    }

    /// The platform Slice itself runs on, when it is one of the supported ones.
    pub fn native() -> Option<Platform> {
        Platform::ALL.into_iter().find(|p| {
            p.os.name().eq_ignore_ascii_case(std::env::consts::OS)
                && p.arch.name() == std::env::consts::ARCH
        })
    }

    /// The host's platform from its `uname -sm` output. The output is untrusted, so only
    /// a short, printable part of it reaches the message for an unsupported host.
    pub fn from_uname(host: &Host, uname: &str) -> Result<Platform> {
        const SUPPORTED: &str =
            "Repository hosts must run Linux on x86_64 or aarch64, or macOS on Apple silicon.";
        let mut words = uname.split_whitespace();
        let (os, machine) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let arch = match machine {
            "x86_64" | "amd64" => Some(Arch::X86_64),
            "aarch64" | "arm64" => Some(Arch::Aarch64),
            _ => None,
        };
        match (os, arch) {
            ("Linux", Some(arch)) => Ok(Platform {
                os: Os::Linux,
                arch,
            }),
            ("Darwin", Some(Arch::Aarch64)) => Ok(Platform {
                os: Os::MacOs,
                arch: Arch::Aarch64,
            }),
            ("Darwin", Some(Arch::X86_64)) => Err(format!(
                "{} is an Intel Mac, and Intel Macs aren't supported as repository hosts. {SUPPORTED}",
                host.as_str()
            )),
            _ => {
                let shown: String = format!("{os} {machine}")
                    .chars()
                    .filter(|c| c.is_ascii_graphic() || *c == ' ')
                    .take(60)
                    .collect();
                Err(format!(
                    "Slice can't run the Slice server on {}, which runs {}. {SUPPORTED}",
                    host.as_str(),
                    shown.trim()
                ))
            }
        }
    }
}

/// One place a Slice server binary may be.
#[derive(Clone, Debug)]
pub enum Source {
    /// Built into `slice` by the `embedded-server` feature (the Mac release build).
    Embedded(&'static [u8]),
    File(PathBuf),
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub platform: Platform,
    pub source: Source,
}

/// A program Slice copies to hosts, and where this build of Slice looks for it: built in
/// (`embedded`), then `<config dir>/<folder>/<platform>/<file>` (a manual install), then
/// `<exe dir>/<folder>/<platform>/<file>`, then a `<file>` next to `slice` for a host of
/// Slice's own platform (a development build).
pub struct Program {
    pub folder: &'static str,
    pub file: &'static str,
    pub embedded: fn(Platform) -> Option<&'static [u8]>,
}

/// The Slice server.
pub const SERVER: Program = Program {
    folder: "server",
    file: "slice-server",
    embedded,
};

impl Program {
    /// Where a manual install puts the program for `platform`.
    pub fn manual(&self, platform: Platform) -> Option<PathBuf> {
        crate::theme::store::config_dir().map(|dir| self.nested(&dir, platform))
    }

    /// The manual install path for messages, or the default one when there is no config dir.
    pub fn manual_text(&self, platform: Platform) -> String {
        self.manual(platform).map_or_else(
            || {
                format!(
                    "~/.config/slice/{}/{}/{}",
                    self.folder,
                    platform.dir(),
                    self.file
                )
            },
            |path| path.display().to_string(),
        )
    }

    fn nested(&self, dir: &std::path::Path, platform: Platform) -> PathBuf {
        dir.join(self.folder).join(platform.dir()).join(self.file)
    }

    /// Every place to look for the program, in order.
    pub fn candidates(&self) -> Vec<Candidate> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(PathBuf::from));
        let mut list = Vec::new();
        for platform in Platform::ALL {
            if let Some(bytes) = (self.embedded)(platform) {
                list.push(Candidate {
                    platform,
                    source: Source::Embedded(bytes),
                });
            }
            let files = [
                self.manual(platform),
                exe_dir.as_ref().map(|dir| self.nested(dir, platform)),
                exe_dir
                    .as_ref()
                    .filter(|_| Platform::native() == Some(platform))
                    .map(|dir| dir.join(self.file)),
            ];
            list.extend(files.into_iter().flatten().map(|path| Candidate {
                platform,
                source: Source::File(path),
            }));
        }
        list
    }
}

/// Where this build of Slice looks for a Slice server: [`SERVER`]'s candidates.
pub fn candidates() -> Vec<Candidate> {
    SERVER.candidates()
}

#[cfg(feature = "embedded-server")]
fn embedded(platform: Platform) -> Option<&'static [u8]> {
    match (platform.os, platform.arch) {
        (Os::Linux, Arch::X86_64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/server/linux-x86_64/slice-server"
        ))),
        (Os::Linux, Arch::Aarch64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/server/linux-aarch64/slice-server"
        ))),
        (Os::MacOs, Arch::Aarch64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/server/macos-aarch64/slice-server"
        ))),
        (Os::MacOs, Arch::X86_64) => None,
    }
}

#[cfg(not(feature = "embedded-server"))]
fn embedded(_: Platform) -> Option<&'static [u8]> {
    None
}

/// The first candidate for `platform` that yields bytes.
pub fn find(platform: Platform, candidates: &[Candidate]) -> Option<Cow<'static, [u8]>> {
    candidates
        .iter()
        .filter(|c| c.platform == platform)
        .find_map(|c| match &c.source {
            Source::Embedded(bytes) => Some(Cow::Borrowed(*bytes)),
            Source::File(path) => std::fs::read(path).ok().map(Cow::Owned),
        })
}

/// A way to start a Slice server on a host, in order of preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The build this Slice carries, already installed on the host (exact build id).
    Installed,
    /// On macOS, the Slice app in `~/Applications` as the Slice server (same protocol version).
    SliceApp,
    /// Upload the build this Slice carries, then start it as `Installed`.
    Upload,
}

/// What connecting to a host has tried so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tried {
    /// The installed build was started since the last upload and wasn't this build.
    pub installed: bool,
    /// The Slice app was started and couldn't serve: missing, refused or another version.
    pub app: bool,
    /// This build was uploaded once.
    pub uploaded: bool,
}

/// The next way to start a Slice server on `host`, given its `platform`, what was `tried`,
/// and whether this Slice carries a server for that platform (`bundled`). Without one there
/// is no build id to look for, so only the Slice app on a Mac is left.
pub fn choose(host: &Host, platform: Platform, tried: Tried, bundled: bool) -> Result<Choice> {
    let mac = platform.os == Os::MacOs;
    if bundled && !tried.installed {
        Ok(Choice::Installed)
    } else if mac && !tried.app {
        Ok(Choice::SliceApp)
    } else if bundled && !tried.uploaded {
        Ok(Choice::Upload)
    } else if bundled {
        Err(format!(
            "The Slice server on {} doesn't match this version of Slice, even after reinstalling it.",
            host.as_str()
        ))
    } else if mac {
        Err(format!(
            "{} runs macOS. Install Slice there, or put a macOS Slice server in {}.",
            host.as_str(),
            manual_text(platform)
        ))
    } else {
        Err(format!(
            "This build of Slice has no Slice server for {} on {}, which {} runs. Put a {} build of the Slice server in {}, then try again.",
            platform.os.name(),
            platform.arch.name(),
            host.as_str(),
            platform.os.name(),
            manual_text(platform)
        ))
    }
}

/// The manual install path of a Slice server for messages.
pub fn manual_text(platform: Platform) -> String {
    SERVER.manual_text(platform)
}
