//! Update checks run in a second copy of the packaged Mac executable.
//! That process owns its private staging directory until the GUI exits.
mod feed;
mod install;

#[derive(Debug, Clone, Eq, PartialEq)]
struct Build {
    number: u64,
    sha: String,
}

mod lifecycle;
#[cfg(test)]
mod tests;

use rune::Tx;
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

// Updates stay in place, including for users who first installed Mila.
const INSTALLATIONS: [(&str, &str); 2] = [
    ("Slice.app", ".Slice-previous.app"),
    ("Mila.app", ".Mila-previous.app"),
];

thread_local! {
    // Local checkout changes replace State, but leave the event loop intact.
    static UPDATER: RefCell<Option<Controller>> = const { RefCell::new(None) };
}

enum Status {
    Idle,
    Checking(JoinHandle<Result<Option<lifecycle::Pending>, String>>),
    Current,
    Ready(lifecycle::Pending),
    Error(String),
}

struct Controller {
    current: Build,
    directory: Option<PathBuf>,
    auto: bool,
    next: f64,
    failures: u32,
    status: Status,
}

fn enabled(dir: &Path) -> bool {
    matches!(dir.join("paused").try_exists(), Ok(false))
}

impl Controller {
    fn new(current: Build, directory: Option<PathBuf>) -> Self {
        let auto = directory.as_deref().is_some_and(enabled);
        let error = directory
            .as_ref()
            .and_then(|dir| fs::read_to_string(dir.join("error")).ok());
        Self {
            current,
            directory,
            auto,
            next: if error.is_some() { 3600.0 } else { 0.0 },
            failures: 0,
            status: error.map_or(Status::Idle, Status::Error),
        }
    }

    fn due(&self, now: f64) -> bool {
        self.auto
            && self.next <= now
            && self.available()
            && self.directory.as_deref().is_some_and(enabled)
    }

    fn available(&self) -> bool {
        self.directory.is_some() && !matches!(self.status, Status::Checking(_) | Status::Ready(_))
    }

    fn start(&mut self, manual: bool) {
        if self.available() {
            if let Some(dir) = &self.directory {
                let _ = fs::remove_file(dir.join("error"));
            }
            self.status = Status::Checking(thread::spawn(move || lifecycle::check(manual)));
        }
    }

    fn toggle(&mut self) {
        let Some(dir) = &self.directory else { return };
        if let Status::Ready(pending) = &mut self.status
            && self.auto
        {
            pending.cancel();
        }
        let paused = dir.join("paused");
        let saved = if self.auto {
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(paused)
                .map(|_| ())
                .or_else(|e| {
                    if e.kind() == std::io::ErrorKind::AlreadyExists {
                        Ok(())
                    } else {
                        Err(e)
                    }
                })
        } else {
            fs::remove_file(paused).or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(e)
                }
            })
        };
        if saved.is_err() {
            self.status = Status::Error("Could not save the automatic updates setting.".into());
            return;
        }
        self.auto = !self.auto;
        if !self.auto {
            self.status = Status::Idle;
        }
    }

    fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        if self.due(now) {
            self.start(false);
            changed = true;
        } else if self.auto && self.available() && self.next <= now {
            // A second copy may have paused checks for this installation.
            self.auto = false;
            changed = true;
        }
        if matches!(&self.status, Status::Checking(handle) if handle.is_finished()) {
            let Status::Checking(handle) = std::mem::replace(&mut self.status, Status::Idle) else {
                unreachable!()
            };
            let result = handle
                .join()
                .unwrap_or_else(|_| Err("The update check stopped. Try again.".into()));
            self.status = match result {
                Ok(Some(mut pending)) => match pending.arm() {
                    Ok(()) => Status::Ready(pending),
                    Err(e) => Status::Error(e),
                },
                Ok(None) => Status::Current,
                Err(e) => Status::Error(e),
            };
            if matches!(self.status, Status::Error(_)) {
                self.failures = (self.failures + 1).min(5);
                self.next = now + 300.0 * (1 << self.failures) as f64;
            } else {
                self.failures = 0;
                self.next = now + 3600.0;
            }
            changed = true;
        }
        if let Status::Ready(pending) = &self.status {
            if pending.stopped() {
                self.status = Status::Error("The update stopped. Check again to retry.".into());
                self.next = now + 600.0;
                changed = true;
            } else {
                tx.wake_at(now + 10.0);
            }
        }
        if matches!(self.status, Status::Checking(_)) {
            tx.wake_at(now + 0.25);
        } else if self.auto && self.available() {
            tx.wake_at(self.next);
        }
        changed
    }
}

pub fn start() -> bool {
    let (Some(number), Some(sha)) = (
        option_env!("MILA_BUILD_NUMBER"),
        option_env!("MILA_BUILD_SHA"),
    ) else {
        return false;
    };
    let Ok(number) = number.parse() else {
        return false;
    };
    if cfg!(test)
        || !cfg!(target_os = "macos")
        || sha.len() != 40
        || !sha.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return false;
    }
    let build = Build {
        number,
        sha: sha.into(),
    };
    let paths = lifecycle::paths();
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == lifecycle::HELPER)
    {
        if let Some((installed, dir)) = paths {
            lifecycle::helper(&build, &installed, &dir);
        }
        return true;
    }
    let dir = paths.and_then(|(_, dir)| lifecycle::register(dir));
    UPDATER.with(|u| u.replace(Some(Controller::new(build, dir))));
    false
}

pub fn poll(now: f64, tx: &mut Tx) -> bool {
    UPDATER.with_borrow_mut(|u| u.as_mut().is_some_and(|u| u.poll(now, tx)))
}

pub struct Info {
    pub version: String,
    pub message: String,
    pub enabled: bool,
    pub installed: bool,
    pub available: bool,
}

pub fn info() -> Option<Info> {
    UPDATER.with_borrow(|u| {
        let u = u.as_ref()?;
        let message = match &u.status {
            _ if u.directory.is_none() => {
                "Move Slice.app to ~/Applications and reopen it to enable updates.".into()
            }
            Status::Checking(_) => "Checking private builds on GitHub…".into(),
            Status::Current => "Slice is up to date.".into(),
            Status::Idle if !u.auto => "Automatic updates are paused.".into(),
            Status::Idle => "Ready to check for updates.".into(),
            Status::Ready(pending) => format!(
                "Build {} is ready. Quit Slice to install it.",
                pending.number
            ),
            Status::Error(e) => e.clone(),
        };
        Some(Info {
            version: format!("Build {} · {}", u.current.number, &u.current.sha[..7]),
            message,
            enabled: u.auto,
            installed: u.directory.is_some(),
            available: u.available(),
        })
    })
}

pub fn toggle() {
    UPDATER.with_borrow_mut(|u| {
        if let Some(u) = u {
            u.toggle()
        }
    });
}

pub fn check() {
    UPDATER.with_borrow_mut(|u| {
        if let Some(u) = u {
            u.start(true)
        }
    });
}
