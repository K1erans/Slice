use std::{
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static ID: AtomicU64 = AtomicU64::new(0);

/// Makes every Git command this process runs ignore the user's and the system's Git config
/// and allow only `file://` remotes. [`Repo::new`] calls it; a test that runs Git without a
/// `Repo` calls it first.
pub fn isolate_git() {
    super::command::TEST_CONFIG.store(true, Ordering::Relaxed);
}

pub struct Repo {
    pub root: PathBuf,
}
#[allow(clippy::new_without_default, reason = "each call makes a new repository")]
impl Repo {
    pub fn new() -> Self {
        isolate_git();
        let root = std::env::temp_dir().join(format!(
            "slice-git-test-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        let repo = Self { root };
        repo.git(&["init", "-b", "main"]);
        repo.git(&["config", "user.name", "Slice Test"]);
        repo.git(&["config", "user.email", "slice@example.test"]);
        repo
    }
    pub fn git(&self, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        super::command::isolate(&mut cmd);
        let result = cmd.current_dir(&self.root).args(args).output().unwrap();
        assert!(
            result.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }
}
impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
