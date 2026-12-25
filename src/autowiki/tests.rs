use super::*;
use crate::local::Location;
use slice_core::wiki::{NEW_GROUP, Origin, Owner, Signed, Text, VERSION};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Changes that wait until they landed.
impl Wiki {
    pub(crate) fn create(&mut self, page: Page) -> Result<(), Refusal> {
        self.now(Ask::Create(Box::new(page)))
    }

    pub(crate) fn change(
        &mut self,
        id: PageId,
        base: u32,
        change: impl FnOnce(&mut Page) + Send + 'static,
    ) -> Result<(), Refusal> {
        let change = Box::new(|page: &mut Page| {
            change(page);
            true
        });
        self.now(Ask::Edit { id, base, change })
    }

    pub(crate) fn delete(&mut self, id: PageId, base: u32) -> Result<(), Refusal> {
        self.now(Ask::Delete { id, base })
    }

    fn now(&mut self, ask: Ask) -> Result<(), Refusal> {
        self.start(ask, Slot::default());
        match self.landed(true) {
            Some(Landed::Change(result)) => result,
            _ => panic!("a change lands as a change"),
        }
    }
}

fn text(title: &str, body: &str) -> Text {
    Text {
        title: title.into(),
        body: body.into(),
        summary: String::new(),
    }
}

fn by(name: &str) -> Signed {
    Signed {
        name: name.into(),
        initials: "XX".into(),
        at: 1_800_000_000,
    }
}

fn page(title: &str) -> Page {
    Page::new(
        new_id(),
        NEW_GROUP,
        0,
        text(title, "first\n"),
        by("kk"),
        Origin::Person,
    )
}

fn at(path: &str) -> Location {
    Location::Local(PathBuf::from(path))
}

fn store(config: &Path) -> Store {
    Store::new(config, &at("/repo"))
}

fn open(config: &Path) -> Wiki {
    Wiki::open(Some(store(config)))
}

/// The wiki's only folder.
fn folder(config: &Path) -> PathBuf {
    let mut dirs = fs::read_dir(config.join("wiki")).unwrap();
    let dir = dirs.next().unwrap().unwrap().path();
    assert!(dirs.next().is_none(), "one repository, one folder");
    dir
}

fn page_file(config: &Path, id: PageId) -> PathBuf {
    folder(config).join(format!("pages/{id}.json"))
}

fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    out.sort();
    out
}

fn titles(wiki: &Wiki) -> Vec<&str> {
    let mut out: Vec<&str> = wiki.pages.iter().map(Page::title).collect();
    out.sort();
    out
}

fn draft(body: &str, at: u64) -> Draft {
    Draft {
        title: "Draft".into(),
        body: body.into(),
        at,
        ..Draft::default()
    }
}

#[test]
fn pages_and_their_history_come_back() {
    let config = tempfile::tempdir().unwrap();
    let mut wiki = open(config.path());
    assert!(wiki.pages.is_empty());
    assert_eq!(
        names(config.path()),
        Vec::<String>::new(),
        "looking writes nothing"
    );

    let home = page("Home");
    let id = home.id;
    wiki.create(home).unwrap();
    wiki.change(id, 1, |p| p.edit(text("Start", "second\n"), by("sam")))
        .unwrap();
    wiki.change(id, 2, |p| {
        p.restore(1, by("kk"));
    })
    .unwrap();

    let again = open(config.path());
    assert_eq!(again.pages, wiki.pages);
    let page = again.page(id).unwrap();
    assert_eq!(
        (page.title(), page.body(), page.revisions.len()),
        ("Home", "first\n", 3)
    );
    assert_eq!(page.current().origin, Origin::Restored { revision: 1 });
    assert_eq!(page.owner(), Owner::You);
    let mode = fs::metadata(page_file(config.path(), id))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    wiki.delete(id, 3).unwrap();
    assert!(open(config.path()).pages.is_empty());
}

#[test]
fn repositories_never_mix() {
    let config = tempfile::tempdir().unwrap();
    let host = crate::remote::Host::parse("box").unwrap();
    let places = [
        at("/work/one"),
        at("/work/two"),
        Location::Remote {
            host,
            path: "/work/one".into(),
        },
    ];
    for (i, place) in places.iter().enumerate() {
        let store = Store::new(config.path(), place);
        Wiki::open(Some(store.clone()))
            .create(page(&format!("Page {i}")))
            .unwrap();
        store
            .new_draft()
            .unwrap()
            .write(&draft(&format!("draft {i}"), 1))
            .unwrap();
    }
    for (i, place) in places.iter().enumerate() {
        let mut wiki = Wiki::open(Some(Store::new(config.path(), place)));
        assert_eq!(titles(&wiki), [format!("Page {i}")]);
        let drafts = wiki.loose_drafts();
        assert_eq!(
            drafts
                .iter()
                .map(|(_, d)| d.body.as_str())
                .collect::<Vec<_>>(),
            [format!("draft {i}")]
        );
    }
}

#[test]
fn the_second_window_to_save_a_page_is_refused_and_sees_the_newer_one() {
    let config = tempfile::tempdir().unwrap();
    let mut one = open(config.path());
    let home = page("Home");
    let id = home.id;
    one.create(home).unwrap();
    let mut two = open(config.path());

    one.change(id, 1, |p| p.edit(text("Home", "one\n"), by("kk")))
        .unwrap();
    let late = two.change(id, 1, |p| p.edit(text("Home", "two\n"), by("kk")));
    assert_eq!(late, Err(Refusal::Changed));
    assert_eq!(two.page(id).unwrap().body(), "one\n");
    assert_eq!(
        one.delete(id, 1),
        Err(Refusal::Changed),
        "nor deleted by someone who hasn't seen it"
    );

    one.delete(id, 2).unwrap();
    assert_eq!(
        two.change(id, 2, |p| p.edit(text("Home", "two\n"), by("kk"))),
        Err(Refusal::Deleted)
    );
    assert!(two.pages.is_empty());
    assert!(
        !page_file(config.path(), id).exists(),
        "a late save doesn't bring it back"
    );
}

#[test]
fn of_many_windows_saving_at_once_one_wins() {
    let config = tempfile::tempdir().unwrap();
    let home = page("Home");
    let id = home.id;
    open(config.path()).create(home).unwrap();
    let won: usize = std::thread::scope(|scope| {
        let saves: Vec<_> = (0..8)
            .map(|i| {
                let store = store(config.path());
                scope.spawn(move || {
                    store
                        .change(id, 1, |p| p.edit(text("Home", &format!("{i}\n")), by("kk")))
                        .is_ok()
                })
            })
            .collect();
        saves
            .into_iter()
            .map(|save| usize::from(save.join().unwrap()))
            .sum()
    });
    assert_eq!(won, 1);
    assert_eq!(open(config.path()).page(id).unwrap().revisions.len(), 2);
}

#[test]
fn a_title_belongs_to_one_page_whichever_window_made_it() {
    let config = tempfile::tempdir().unwrap();
    let mut one = open(config.path());
    let mut two = open(config.path());
    let (home, notes) = (page("Home"), page("Notes"));
    let (home_id, notes_id) = (home.id, notes.id);
    one.create(home).unwrap();
    assert_eq!(
        two.create(page("home")),
        Err(Refusal::TitleTaken("Home".into()))
    );
    assert_eq!(titles(&two), ["Home"], "it now shows the page that has it");
    two.create(notes).unwrap();
    let taken = two.change(notes_id, 1, |p| p.edit(text("HOME", ""), by("kk")));
    assert_eq!(taken, Err(Refusal::TitleTaken("Home".into())));

    // An old title may have gone to another page since.
    one.change(home_id, 1, |p| p.edit(text("Start", ""), by("kk")))
        .unwrap();
    two.change(notes_id, 1, |p| p.edit(text("Home", ""), by("kk")))
        .unwrap();
    let back = one.change(home_id, 2, |p| {
        p.restore(1, by("kk"));
    });
    assert_eq!(back, Err(Refusal::TitleTaken("Home".into())));

    let mut demo = Wiki::in_memory(vec![page("Home")]);
    assert_eq!(
        demo.create(page("Home")),
        Err(Refusal::TitleTaken("Home".into())),
        "in memory too"
    );
}

#[test]
fn a_damaged_page_is_set_aside_and_the_others_show() {
    let config = tempfile::tempdir().unwrap();
    let mut wiki = open(config.path());
    let (home, notes) = (page("Home"), page("Notes"));
    let id = home.id;
    wiki.create(home).unwrap();
    wiki.create(notes).unwrap();
    let file = page_file(config.path(), id);
    let whole = fs::read(&file).unwrap();

    let no_revisions = format!(r#"{{"version":{VERSION},"group":"A","order":0,"revisions":[]}}"#);
    let damaged: [&[u8]; 4] = [
        &whole[..whole.len() / 2],
        b"",
        b"{\"version\":1}",
        no_revisions.as_bytes(),
    ];
    for (n, bytes) in damaged.iter().enumerate() {
        fs::write(&file, bytes).unwrap();
        let wiki = open(config.path());
        assert_eq!(titles(&wiki), ["Notes"]);
        let kept = if n == 0 {
            format!("{id}.json.bad")
        } else {
            format!("{id}.json.bad{}", n + 1)
        };
        assert_eq!(wiki.trouble().set_aside, [kept.as_str()]);
        assert_eq!(
            &fs::read(file.with_file_name(&kept)).unwrap(),
            bytes,
            "kept as it was, beside earlier ones"
        );
        assert!(!file.exists());
    }
    let mut wiki = open(config.path());
    assert_eq!(
        wiki.trouble(),
        &Trouble::default(),
        "said once, not at every start"
    );
    wiki.create(page("Home")).unwrap();
}

#[test]
fn files_set_aside_are_still_said_after_a_reload() {
    let config = tempfile::tempdir().unwrap();
    let home = page("Home");
    let id = home.id;
    open(config.path()).create(home).unwrap();
    fs::write(page_file(config.path(), id), "{").unwrap();
    let mut wiki = open(config.path());
    wiki.reload();
    assert_eq!(wiki.trouble().set_aside.len(), 1);
}

#[test]
fn a_page_from_a_newer_slice_is_left_alone() {
    let config = tempfile::tempdir().unwrap();
    let mut wiki = open(config.path());
    let home = page("Home");
    let id = home.id;
    wiki.create(home).unwrap();
    let file = page_file(config.path(), id);
    let newer = format!(
        r#"{{"version":{},"shape":["nothing","we","know"]}}"#,
        VERSION + 1
    );
    fs::write(&file, &newer).unwrap();

    let again = open(config.path());
    assert!(again.pages.is_empty());
    assert_eq!(again.trouble().newer, [id]);
    assert_eq!(again.trouble().set_aside, Vec::<String>::new());
    // A window that read the page before the newer Slice saved it.
    assert_eq!(
        wiki.change(id, 1, |p| p.edit(text("Home", "old"), by("kk"))),
        Err(Refusal::Newer)
    );
    assert_eq!(wiki.trouble().newer, [id]);
    assert_eq!(fs::read_to_string(&file).unwrap(), newer);
}

#[test]
fn a_folder_that_cant_be_written_refuses_and_says_why() {
    let config = tempfile::tempdir().unwrap();
    let mut wiki = open(config.path());
    let home = page("Home");
    let id = home.id;
    wiki.create(home).unwrap();
    let pages = folder(config.path()).join("pages");
    fs::set_permissions(&pages, fs::Permissions::from_mode(0o500)).unwrap();
    let denied = Err(Refusal::Failed("Permission denied".into()));
    assert_eq!(
        wiki.change(id, 1, |p| p.edit(text("Home", "new"), by("kk"))),
        denied
    );
    assert_eq!(wiki.create(page("Other")), denied);
    assert_eq!(wiki.delete(id, 1), denied);
    assert_eq!(
        wiki.page(id).unwrap().body(),
        "first\n",
        "the window shows what is saved"
    );

    // A damaged file there can't be renamed: it stays, and the rest still shows.
    fs::set_permissions(&pages, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(pages.join(format!("{}.json", new_id())), "{").unwrap();
    fs::set_permissions(&pages, fs::Permissions::from_mode(0o500)).unwrap();
    let mut again = open(config.path());
    again.reload();
    assert_eq!(titles(&again), ["Home"]);
    assert_eq!(again.trouble().set_aside.len(), 1);

    fs::set_permissions(&pages, fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(open(config.path()).trouble().unread, ["Permission denied"]);
    fs::set_permissions(&pages, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn a_draft_is_one_windows_until_it_lets_go() {
    let config = tempfile::tempdir().unwrap();
    let one = store(config.path());
    let older = one.new_draft().unwrap();
    older.write(&draft("older", 1)).unwrap();
    let newer = one.new_draft().unwrap();
    newer.write(&draft("newer", 2)).unwrap();
    let mut two = open(config.path());
    assert!(
        two.loose_drafts().is_empty(),
        "both are open in the first window"
    );

    // The first window stops, however it stops: the system unlocks its files.
    drop((older, newer));
    let mut found = two.loose_drafts();
    assert_eq!(
        found
            .iter()
            .map(|(_, d)| d.body.as_str())
            .collect::<Vec<_>>(),
        ["newer", "older"]
    );
    assert!(
        open(config.path()).loose_drafts().is_empty(),
        "now they are the second's"
    );

    found.remove(0).0.remove();
    drop(found);
    let left = open(config.path()).loose_drafts();
    assert_eq!(
        left.iter()
            .map(|(_, d)| d.body.as_str())
            .collect::<Vec<_>>(),
        ["older"]
    );
    left.into_iter().for_each(|(file, _)| file.remove());
    assert_eq!(
        names(&folder(config.path()).join("drafts")),
        Vec::<String>::new()
    );
}

#[test]
fn damaged_and_newer_drafts_are_kept() {
    let config = tempfile::tempdir().unwrap();
    drop(store(config.path()).new_draft().unwrap());
    let dir = folder(config.path()).join("drafts");
    let (bad, newer) = (new_id(), new_id());
    fs::write(
        dir.join(format!("{bad}.json")),
        r#"{"version":1,"title":"Half"#,
    )
    .unwrap();
    fs::write(dir.join(format!("{newer}.json")), r#"{"version":9}"#).unwrap();
    let mut wiki = open(config.path());
    assert!(wiki.loose_drafts().is_empty());
    assert_eq!(wiki.trouble().newer_drafts, 1);
    assert_eq!(wiki.trouble().set_aside, [format!("{bad}.json.bad")]);
    assert!(dir.join(format!("{newer}.json")).exists());
}

#[test]
fn a_page_that_cant_be_read_for_now_stays_as_last_seen() {
    let config = tempfile::tempdir().unwrap();
    let mut wiki = open(config.path());
    let (home, notes) = (page("Home"), page("Notes"));
    let id = home.id;
    wiki.create(home).unwrap();
    wiki.create(notes).unwrap();
    let file = page_file(config.path(), id);
    let allow = |path: &Path, mode: u32| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap()
    };
    allow(&file, 0o000);
    wiki.reload();
    assert_eq!(titles(&wiki), ["Home", "Notes"]);
    assert!(wiki.trouble().hides(id) && file.exists());
    assert_eq!(wiki.trouble().unread, ["Permission denied"]);
    allow(&file, 0o600);
    allow(file.parent().unwrap(), 0o000);
    wiki.reload();
    assert_eq!(titles(&wiki), ["Home", "Notes"]);
    allow(file.parent().unwrap(), 0o700);
    wiki.reload();
    assert_eq!(wiki.trouble(), &Trouble::default());
}

#[test]
fn a_damaged_page_waits_for_another_windows_save_but_not_for_long() {
    let config = tempfile::tempdir().unwrap();
    let mut wiki = open(config.path());
    let home = page("Home");
    let id = home.id;
    wiki.create(home).unwrap();
    fs::write(page_file(config.path(), id), "{").unwrap();
    let lock = fs::File::options()
        .write(true)
        .open(folder(config.path()).join("lock"))
        .unwrap();
    lock.lock().unwrap();
    let start = std::time::Instant::now();
    wiki.reload();
    assert!(start.elapsed().as_millis() < 1000);
    assert!(wiki.trouble().hides(id) && wiki.trouble().set_aside.is_empty());
    assert_eq!(titles(&wiki), ["Home"], "as last seen");
    drop(lock);
    wiki.reload();
    assert_eq!(wiki.trouble().set_aside, [format!("{id}.json.bad")]);
    assert!(wiki.pages.is_empty());
}

#[test]
fn a_save_that_breaks_the_writer_is_told_and_the_next_one_works() {
    let config = tempfile::tempdir().unwrap();
    let mut wiki = open(config.path());
    let home = page("Home");
    let id = home.id;
    wiki.create(home).unwrap();
    let change = Box::new(|_: &mut Page| panic!("on purpose"));
    wiki.start(Ask::Edit { id, base: 1, change }, Slot::default());
    assert!(matches!(wiki.landed(true), Some(Landed::Stopped)));
    assert!(!wiki.busy());
    wiki.change(id, 1, |p| p.edit(text("Home", "second\n"), by("kk")))
        .unwrap();
    assert_eq!(wiki.page(id).unwrap().body(), "second\n");
}
