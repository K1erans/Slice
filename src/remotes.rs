//! The remotes Slice knows: hosts added in Settings → Remotes or the Add repository dialog,
//! and those of the remote repositories it remembers. Holds what each host's home folder has.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use rune::{TextEdit, Tx};
use slice_core::find::Listing;

use crate::local::Location;
use crate::remote::Host;
use crate::state::State;

/// The most remotes Slice saves.
pub const MOST: usize = 100;

#[derive(Default)]
pub struct Remotes {
    looks: HashMap<Host, Look>,
    /// The Add remote field, and whether it was submitted: an empty one then says so.
    pub new: TextEdit,
    pub tried: bool,
}

/// The last look at a host's repositories. An older answer stays while a new look runs.
#[derive(Default)]
pub struct Look {
    pub answer: Option<Result<Listing, String>>,
    running: Option<Receiver<Result<Listing, String>>>,
}

impl Look {
    pub fn running(&self) -> bool {
        self.running.is_some()
    }
}

/// Every remote: the saved ones in the order they were added, then those only a remembered
/// repository names.
pub fn all(s: &State) -> Vec<Host> {
    let mut hosts = s.settings.remotes.clone();
    let mut used: Vec<_> = s.local.paths.iter().collect();
    used.sort_by_key(|(i, _)| **i);
    for (_, location) in used {
        if let Location::Remote { host, .. } = location
            && !hosts.contains(host)
        {
            hosts.push(host.clone());
        }
    }
    hosts
}

/// How many remembered repositories are on `host`.
pub fn used_by(s: &State, host: &Host) -> usize {
    let on_host = |l: &&Location| matches!(l, Location::Remote { host: h, .. } if h == host);
    s.local.paths.values().filter(on_host).count()
}

/// The remote to start with: the open repository's, or the first.
pub fn first(s: &State) -> Option<Host> {
    match s.local.location() {
        Some(Location::Remote { host, .. }) => Some(host.clone()),
        _ => all(s).into_iter().next(),
    }
}

/// Why the typed remote can't be added (`None` while valid, or empty before a submit).
pub fn new_error(s: &State) -> Option<String> {
    let typed = s.remotes.new.text.trim();
    if typed.is_empty() && !s.remotes.tried {
        return None;
    }
    let host = match Host::parse(typed) {
        Ok(host) => host,
        Err(e) => return Some(e),
    };
    if s.settings.remotes.contains(&host) {
        Some("This remote is already added.".into())
    } else if s.settings.remotes.len() >= MOST {
        Some("Remove a remote before adding another.".into())
    } else {
        None
    }
}

/// Saves the typed remote and looks at its repositories. `None` when the field says why not.
pub fn add(s: &mut State, tx: &mut Tx) -> Option<Host> {
    s.remotes.tried = true;
    if new_error(s).is_some() {
        return None;
    }
    let host = Host::parse(s.remotes.new.text.trim()).ok()?;
    s.settings.remotes.push(host.clone());
    s.settings.save_prefs();
    clear_new(s);
    look(s, &host, tx);
    Some(host)
}

pub fn clear_new(s: &mut State) {
    s.remotes.new = TextEdit::default();
    s.remotes.tried = false;
}

/// Forgets `host`. Nothing changes on it.
pub fn remove(s: &mut State, host: &Host) {
    s.settings.remotes.retain(|h| h != host);
    s.settings.save_prefs();
    s.remotes.looks.remove(host);
}

pub fn seen<'a>(s: &'a State, host: &Host) -> Option<&'a Look> {
    s.remotes.looks.get(host)
}

/// Looks for the repositories on `host` off the UI thread, unless a look is running.
pub fn look(s: &mut State, host: &Host, tx: &mut Tx) {
    let look = s.remotes.looks.entry(host.clone()).or_default();
    if look.running() {
        return;
    }
    let on_host = Location::Remote { host: host.clone(), path: PathBuf::new() };
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let backend = on_host.backend();
        // Nobody listens once the remote is removed.
        let _ = sender.send(backend.connect().and_then(|()| backend.repositories()));
    });
    look.running = Some(receiver);
    tx.wake_at(tx.clock() + 0.03);
}

/// Collects finished looks.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    for look in s.remotes.looks.values_mut() {
        let Some(running) = &look.running else { continue };
        look.answer = Some(match running.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Disconnected) => Err("Slice couldn't finish looking. Try again.".into()),
            Err(TryRecvError::Empty) => {
                tx.wake_at(now + 0.03);
                continue;
            }
        });
        look.running = None;
        changed = true;
    }
    changed
}

/// Puts `answer` in place, or a look that never ends for `None`: for scenes and tests.
pub fn stage(s: &mut State, host: &Host, answer: Option<Result<Listing, String>>) {
    let running = answer.is_none().then(|| {
        let (sender, receiver) = mpsc::channel();
        // Without a sender the look would read as ended.
        std::mem::forget(sender);
        receiver
    });
    s.remotes.looks.insert(host.clone(), Look { answer, running });
}
