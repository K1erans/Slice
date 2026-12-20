//! Every call the merge Apps make outside Slice: GitHub through `gh` (whether an account is an organization), the
//! browser, and the server over SSH. The app uses [`Real`]; under `cfg(test)` nothing is reachable unless the test thread installed its own [`Calls`].

use crate::local::Result;
use crate::remote::Host;
use crate::remote::merge_app::{BuildId, InstallFailed, OnServer};
use slice_core::merge_app::{
    AppName, Callback, Entry, Grant, Login, Owner, RepoName, Status, form_page,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// How long Set up merge App waits for GitHub's Create page to come back.
#[cfg_attr(test, allow(dead_code))] // Tests reach only their own calls.
const CREATE_WAIT: Duration = Duration::from_secs(60 * 60);

/// A pause or a resume, as sent to the App.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    /// Pause; with `keep_updating_branches` the App still brings branches up to date.
    Pause {
        keep_updating_branches: bool,
    },
    Resume,
}

pub(crate) trait Calls: Send + Sync {
    /// Whether the GitHub account `login` is an organization.
    fn org(&self, login: &str) -> Result<bool>;
    /// Shows GitHub's Create page for `owner` in the browser (telling `url` its address first) and returns the code
    /// GitHub comes back with. Gives up when `cancel` is set.
    fn create(&self, owner: &Owner, url: &dyn Fn(String), cancel: &AtomicBool) -> Result<String>;
    /// Checks `host` and uploads the `slice-merge` for it, before GitHub's page opens: the upload's build id.
    fn stage(&self, host: &Host) -> Result<BuildId>;
    /// Installs or upgrades the App on `host` from the build `stage` uploaded: the server exchanges the grant's code
    /// for the App's key itself.
    fn install(
        &self,
        host: &Host,
        id: &BuildId,
        grant: &Grant,
    ) -> std::result::Result<Status, InstallFailed>;
    /// The Apps installed on `host`, with their GitHub App IDs and code fingerprints, listed by the build `stage`
    /// uploaded as `id` while it's there.
    fn apps(&self, host: &Host, id: &BuildId) -> Result<Vec<OnServer>>;
    /// Stops `app`'s service on `host` and moves its folder aside.
    fn uninstall(&self, host: &Host, app: &AppName) -> Result<()>;
    /// Upgrades `app` on `host` in place to the `slice-merge` this Slice carries, keeping its key and settings.
    fn upgrade(&self, host: &Host, app: &AppName) -> Result<()>;
    fn status(&self, host: &Host, app: &AppName) -> Result<Status>;
    /// Pauses or resumes `repo` (`None`: everything), as `change` says.
    fn pause(
        &self,
        host: &Host,
        app: &AppName,
        repo: Option<&RepoName>,
        by: &Login,
        change: Change,
    ) -> Result<()>;
    fn log(&self, host: &Host, app: &AppName, repo: &RepoName, limit: usize) -> Result<Vec<Entry>>;
    /// Slice's config folder, where [`super::FILE`] lives.
    fn dir(&self) -> Option<PathBuf>;
}

#[cfg(test)]
thread_local! {
    static FAKE: std::cell::RefCell<Option<Arc<dyn Calls>>> = const { std::cell::RefCell::new(None) };
}

/// Makes `calls` this test thread's only way out of Slice.
#[cfg(test)]
pub(crate) fn install(calls: Arc<dyn Calls>) {
    FAKE.with(|f| *f.borrow_mut() = Some(calls));
}

/// The calls background work may make: [`Real`], or in tests the thread's fakes (`None` when it has none).
pub(super) fn get() -> Option<Arc<dyn Calls>> {
    #[cfg(test)]
    return FAKE.with(|f| f.borrow().clone());
    #[cfg(not(test))]
    Some(Arc::new(Real))
}

#[cfg_attr(test, allow(dead_code))] // Tests reach only their own calls.
pub(crate) struct Real;

impl Calls for Real {
    fn org(&self, login: &str) -> Result<bool> {
        crate::github::merge_app::is_org(login)
    }

    fn create(&self, owner: &Owner, url: &dyn Fn(String), cancel: &AtomicBool) -> Result<String> {
        let callback = Callback::bind(0)?;
        let page = form_page(owner, &callback.redirect_url(), callback.state());
        let start = callback.start_url();
        url(start.clone());
        // When the browser doesn't open, Settings shows the address to open by hand.
        open(&start);
        callback.wait(&page, Instant::now() + CREATE_WAIT, cancel)
    }

    fn stage(&self, host: &Host) -> Result<BuildId> {
        crate::remote::merge_app::stage(host, &crate::remote::merge_app::candidates())
    }

    fn install(
        &self,
        host: &Host,
        id: &BuildId,
        grant: &Grant,
    ) -> std::result::Result<Status, InstallFailed> {
        crate::remote::merge_app::install(host, id, grant)
    }

    fn apps(&self, host: &Host, id: &BuildId) -> Result<Vec<OnServer>> {
        crate::remote::merge_app::apps(host, id)
    }

    fn uninstall(&self, host: &Host, app: &AppName) -> Result<()> {
        crate::remote::merge_app::uninstall(host, app)
    }

    fn upgrade(&self, host: &Host, app: &AppName) -> Result<()> {
        crate::remote::merge_app::upgrade(host, app, &crate::remote::merge_app::candidates())
            .map(drop)
    }

    fn status(&self, host: &Host, app: &AppName) -> Result<Status> {
        crate::remote::merge_app::status(host, app)
    }

    fn pause(
        &self,
        host: &Host,
        app: &AppName,
        repo: Option<&RepoName>,
        by: &Login,
        change: Change,
    ) -> Result<()> {
        match change {
            Change::Pause {
                keep_updating_branches,
            } => crate::remote::merge_app::pause(host, app, repo, by, keep_updating_branches),
            Change::Resume => crate::remote::merge_app::resume(host, app, repo, by),
        }
    }

    fn log(&self, host: &Host, app: &AppName, repo: &RepoName, limit: usize) -> Result<Vec<Entry>> {
        crate::remote::merge_app::log(host, app, repo, limit)
    }

    fn dir(&self) -> Option<PathBuf> {
        crate::theme::store::config_dir()
    }
}

/// Opens `url` in the desktop's browser. The opener can run the browser itself, so it's never waited on here.
#[cfg_attr(test, allow(dead_code))]
fn open(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let child = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        std::thread::spawn(move || child.wait());
    }
}
