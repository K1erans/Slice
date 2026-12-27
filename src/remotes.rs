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

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime};
    use slice_core::find::Found;

    use super::*;
    use crate::state::*;
    use crate::views::add_repo::{self, AddTab};

    fn host(name: &str) -> Host {
        Host::parse(name).unwrap()
    }

    /// What must hold on screen and in state after any step.
    fn holds(rt: &Runtime<State>, trail: &[String]) {
        let s = &rt.state;
        let shows = |key: &str| rt.find(key).is_some();
        let hosts = all(s);
        for (i, h) in hosts.iter().enumerate() {
            assert!(!hosts[..i].contains(h), "{h:?} twice: {trail:?}");
        }
        for l in s.local.paths.values() {
            if let Location::Remote { host, .. } = l {
                assert!(hosts.contains(host), "a used remote is gone: {trail:?}");
            }
        }
        let ui = &s.add_repo_ui;
        if !ui.open || ui.tab != AddTab::Remote || s.local.opening {
            return;
        }
        // One of the two always shows, so there is always a way on.
        let (form, list) = (shows("add-repo/host"), shows("add-repo/remote-modes"));
        assert!(form != list, "form {form}, list {list}: {trail:?}");
        if hosts.is_empty() {
            assert!(form, "no remote but no form: {trail:?}");
        }
        if let Some(h) = ui.host.as_ref().filter(|_| list) {
            assert!(hosts.contains(h), "{h:?} isn't a remote: {trail:?}");
            // Every path on screen is the chosen remote's own.
            for name in ["devbox", "studio", "me@lab"] {
                let own = format!("/srv/{name}/");
                let foreign = h.as_str() != name
                    && rt.elements().iter().any(|e| {
                        !e.exiting && e.label.as_deref().is_some_and(|l| l.starts_with(&own))
                    });
                assert!(!foreign, "{name}'s repositories under {h:?}: {trail:?}");
            }
        }
    }

    /// Random use of the dialog and Settings → Remotes, with looks that end in any order.
    fn walk(seed: u64) {
        let mut rng = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut pick = |n: usize| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng % n as u64) as usize
        };
        let names = ["devbox", "studio", "me@lab"];
        let mut rt = App::new(crate::spec()).headless_runtime((1200.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.05);
        let mut trail = vec![format!("seed {seed}")];
        for _ in 0..60 {
            let (kind, name) = (pick(14), names[pick(3)]);
            trail.push(format!("{kind} {name}"));
            let click = |rt: &mut Runtime<State>, key: &str| {
                if rt.find(key).is_some() {
                    rt.click(key);
                }
            };
            match kind {
                0 => rt.update(|s, tx| add_repo::open_tab(s, AddTab::Remote, false, tx)),
                1 => click(&mut rt, "add-repo/cancel"),
                2 | 3 => {
                    let typed = ["devbox", " studio ", "me@lab", "-oX", "a b", ""][pick(6)];
                    rt.update(|s, _| s.remotes.new = TextEdit::new(typed));
                    rt.frame(0.02);
                    click(&mut rt, if kind == 2 { "add-repo/submit" } else { "settings/remotes/add" });
                }
                4 => {
                    if rt.state.add_repo_ui.open {
                        click(&mut rt, "add-repo/remote-host-trigger");
                        rt.frame(0.02);
                        let id = if pick(3) == 0 { "add remote" } else { name };
                        click(&mut rt, &format!("add-repo/remote-host-option-{id}"));
                    }
                }
                5 | 6 | 7 => {
                    let answer = match pick(4) {
                        0 => Some(Err("No route.".to_owned())),
                        1 => Some(Ok(Listing::default())),
                        2 => None,
                        _ => Some(Ok(Listing {
                            repos: (0..pick(4))
                                .map(|i| Found {
                                    path: format!("/srv/{name}/r{i}").into(),
                                    branch: "main".into(),
                                })
                                .collect(),
                            partial: pick(2) == 0,
                        })),
                    };
                    // A look ends only for a remote Slice still has.
                    if all(&rt.state).contains(&host(name)) {
                        rt.update(|s, _| stage(s, &host(name), answer));
                    }
                }
                8 => click(&mut rt, &format!("add-repo/remote-found/{}", pick(3))),
                9 => {
                    let typed = ["r1", "/srv/other", "zzz", ""][pick(4)];
                    rt.update(|s, _| s.add_repo_ui.remote_path = TextEdit::new(typed));
                }
                10 => rt.update(|s, _| crate::views::settings::open(s, SettingsTab::Remotes)),
                11 => {
                    // Settings sits behind the dialog, which takes the pointer while open.
                    if !rt.state.add_repo_ui.open {
                        let key = ["remove", "open", "check"][pick(3)];
                        click(&mut rt, &format!("settings/remotes/{}/{key}", pick(3)));
                    }
                }
                12 => click(&mut rt, &format!("add-repo/remote-modes/segment{}", pick(3))),
                _ => {
                    // A repository opened on a remote some other way.
                    let at = 100 + names.iter().position(|n| *n == name).unwrap();
                    let path = format!("/srv/{name}/r0").into();
                    let used = Location::Remote { host: host(name), path };
                    rt.update(|s, _| {
                        s.local.paths.insert(at, used);
                    });
                }
            }
            rt.frame(0.05);
            rt.frame(0.05);
            holds(&rt, &trail);
        }
    }

    #[test]
    fn random_use_never_loses_a_remote_or_mixes_up_their_repositories() {
        for seed in 1..=std::env::var("SLICE_WALKS").map_or(20, |n| n.parse().unwrap()) {
            walk(seed);
        }
    }
}
