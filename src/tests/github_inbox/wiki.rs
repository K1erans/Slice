//! AutoWiki while the pull request inbox is connected: it shows the open repository's wiki, and only for its own inbox.
use super::*;
use crate::autowiki::Wiki;

pair!(
    the_wiki_of_another_repository_stays_away,
    the_open_repositorys_wiki_shows_in_its_inbox,
    connected
);

#[test]
fn the_open_checkouts_wiki_shows_in_its_inbox() {
    let name = "the_open_checkouts_wiki_shows_in_its_inbox";
    variant(module_path!(), name, false, |opened| {
        let mut rt = opened.rt;
        let here = env::current_dir().unwrap();
        rt.update(|s, tx| crate::local::open(s, crate::local::Open::Existing(here), tx));
        crate::local::tests::settle(&mut rt);
        crate::local::tests::click(&mut rt, "sidebar/prs");
        connect(&mut rt);
        rt.click("sidebar/autowiki");
        settle(&mut rt);
        assert!(rt.find("autowiki").is_some() && rt.find("prs/live").is_some());
    });
}

/// The demo connects a folder that isn't the open repository; the remote repository is open and connects itself.
fn connected(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    if rt.state.local.remote().is_none() {
        return not_the_open_one(&mut rt);
    }
    rt.click("sidebar/autowiki");
    settle(&mut rt);
    assert_eq!(rt.state.route, Route::AutoWiki);
    assert!(rt.find("autowiki").is_some());
    assert!(rt.find("prs/live").is_some(), "the inbox's toolbar");
    assert!(rt.find("prs/collaboration").is_some());

    // The page's own keys, and typing in it.
    rt.click("autowiki/new");
    settle(&mut rt);
    rt.update(|s, _| {
        let editor = s.autowiki_ui.editor.as_mut().unwrap();
        editor.title.replace_text("Notes");
        editor.body.replace_text("Kept.");
    });
    settle(&mut rt);
    ctrl(&mut rt, 's', false);
    settle(&mut rt);
    let wiki = |rt: &Runtime<State>| -> Vec<String> {
        let wiki: &Wiki = &rt.state.autowiki;
        wiki.pages.iter().map(|p| p.title().to_owned()).collect()
    };
    assert_eq!(wiki(&rt), ["Notes"]);
    type_text(&mut rt, "h");
    assert!(
        crate::views::autowiki::shows_diff(&rt.state),
        "H shows the history"
    );
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    settle(&mut rt);
    assert!(!crate::views::autowiki::shows_diff(&rt.state));

    // Refresh keeps the page; a failed one says why.
    rt.click("prs/refresh");
    settle(&mut rt);
    assert_eq!(rt.state.route, Route::AutoWiki);
    assert!(rt.find("autowiki").is_some());

    // Every tab shows whole, in the narrowest window and where the row gets its eyebrow.
    for width in [1100.0, 960.0] {
        rt.set_viewport((width, 600.0), 1.0);
        settle(&mut rt);
        let all = rt.elements();
        let tab = all
            .iter()
            .find(|e| e.key.as_deref() == Some("sidebar/autowiki"))
            .unwrap();
        let end = tab.rect[0] + tab.rect[2];
        assert!(end <= width - 12.0, "{end} of {width}");
        let page = all.iter().find(|e| e.key.as_deref() == Some("autowiki"));
        let [x, y, w, h] = page.unwrap().rect;
        assert_eq!(
            (x, x + w, y + h),
            (0.0, width, 600.0),
            "it fills the window below the tabs"
        );
    }

    // Back to the inbox, by its tab and by its shortcut.
    rt.click("sidebar/prs");
    settle(&mut rt);
    assert!(rt.find("prs").is_some() && rt.find("autowiki").is_none());
    rt.click("sidebar/autowiki");
    settle(&mut rt);
    ctrl(&mut rt, '4', false);
    settle(&mut rt);
    assert!(rt.find("prs").is_some() && rt.find("autowiki").is_none());

    rt.click("sidebar/autowiki");
    settle(&mut rt);
    rt.click("prs/disconnect");
    settle(&mut rt);
    assert!(rt.find("autowiki").is_some() && rt.find("prs/live").is_none());
    assert_eq!(wiki(&rt), ["Notes"]);
}

fn not_the_open_one(rt: &mut Runtime<State>) {
    assert!(rt.find("sidebar/automations").is_some());
    assert!(rt.find("sidebar/autowiki").is_none());
    // However the route got there, the inbox never shows another repository's pages, nor takes their keys.
    rt.update(|s, _| s.navigate(Route::AutoWiki));
    settle(rt);
    assert!(rt.find("autowiki").is_none());
    assert!(rt.find("prs").is_some());
    type_text(rt, "e");
    assert!(rt.state.autowiki_ui.editor.is_none());
}

#[test]
fn off_the_inbox_a_wiki_asks_for_the_default_branch_alone() {
    let name = "off_the_inbox_a_wiki_asks_for_the_default_branch_alone";
    variant(module_path!(), name, false, |opened| {
        let mut rt = opened.rt;
        let here = env::current_dir().unwrap();
        rt.update(|s, tx| crate::local::open(s, crate::local::Open::Existing(here), tx));
        crate::local::tests::settle(&mut rt);
        crate::local::tests::click(&mut rt, "sidebar/prs");
        connect(&mut rt);
        rt.click("sidebar/autowiki");
        settle(&mut rt);
        rt.click("autowiki/new");
        settle(&mut rt);
        rt.update(|s, _| {
            let editor = s.autowiki_ui.editor.as_mut().unwrap();
            editor.title.replace_text("Notes");
            editor.body.replace_text("Kept.");
        });
        ctrl(&mut rt, 's', false);
        settle(&mut rt);

        // Replies that are each used once count the requests.
        let head = |n: usize| json!({"defaultBranchRef": {"name": "main", "target": {"oid": format!("{n:040x}")}}});
        let mut list = list_reply()["data"]["repository"].clone();
        list["defaultBranchRef"] = head(9)["defaultBranchRef"].clone();
        for (op, replies) in [
            ("DefaultBranch", [head(1), head(1), head(1)]),
            ("PullRequests", [list.clone(), list.clone(), list]),
        ] {
            fs::create_dir_all(format!("gql/{op}.next")).unwrap();
            for (n, reply) in replies.into_iter().enumerate() {
                let reply = json!({"data": {"repository": reply}}).to_string();
                fs::write(format!("gql/{op}.next/{n}.json"), reply).unwrap();
            }
        }
        let left = |op: &str| fs::read_dir(format!("gql/{op}.next")).unwrap().count();
        let refresh = |rt: &mut Runtime<State>, seconds: f64| {
            rt.frame(seconds);
            while rt.state.github.refreshing() {
                std::thread::sleep(Duration::from_millis(5));
                rt.frame(0.08);
            }
            rt.frame(0.1);
        };
        let interval = crate::views::pull_requests::REFRESH_SECS + 1.0;

        // Nothing to keep current yet.
        rt.update(|s, _| s.navigate(Route::Changes));
        refresh(&mut rt, interval);
        assert_eq!((left("DefaultBranch"), left("PullRequests")), (3, 3));

        // The wiki is at a commit that the branch hasn't left, so nothing else is asked.
        rt.update(|s, _| {
            s.autowiki.updates.processed = Some(crate::autowiki::Processed {
                branch: "main".into(),
                commit: format!("{:040x}", 1),
                paused: false,
                ..crate::autowiki::Processed::default()
            });
        });
        refresh(&mut rt, interval);
        assert_eq!((left("DefaultBranch"), left("PullRequests")), (2, 3));
        let waiting = rt.state.autowiki.updates.waiting.as_ref();
        assert_eq!(
            waiting.map(|m| &m.to),
            Some(&format!("{:040x}", 1)),
            "the wiki heard of it"
        );
        refresh(&mut rt, 20.0);
        assert_eq!(left("DefaultBranch"), 2, "not before the interval is over");
        refresh(&mut rt, interval);
        assert_eq!((left("DefaultBranch"), left("PullRequests")), (1, 3));

        // The list is old by now, so the page doesn't wait for the interval to read it.
        rt.update(|s, _| s.navigate(Route::PullRequests(crate::state::PrFilter::All)));
        refresh(&mut rt, 0.2);
        assert_eq!((left("DefaultBranch"), left("PullRequests")), (1, 2));
        assert_eq!(rt.state.github.stale, None);
    });
}
