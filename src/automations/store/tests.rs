use super::*;
use crate::automations::events::SeenPr;
use crate::automations::{Action, Condition, Job};
use std::collections::BTreeSet;
use std::fs;

fn ledger() -> Ledger {
    let mut seen = Seen::default();
    seen.prs.insert(
        42,
        SeenPr {
            head: "abc".into(),
            draft: false,
            requested: true,
        },
    );
    Ledger {
        seen: Some(seen),
        fired: BTreeSet::from([fired_key("r1", 42, "abc")]),
        pending: vec![Pending {
            rule: "r2".into(),
            pr: 42,
            head: "abc".into(),
            event: Event::Pushed,
            since: 1_700_000_000,
        }],
        log: vec![entry(1)],
    }
}

fn entry(id: u64) -> LogEntry {
    LogEntry {
        id,
        rule: "r1".into(),
        rule_name: "Guide every push".into(),
        pr: 42,
        head: "abc".into(),
        event: Event::Pushed,
        matched: vec!["Label backend".into()],
        action: "Guided review".into(),
        outcome: Outcome::Done("One-way door".into()),
        at: 1_700_000_000 + id,
    }
}

#[test]
fn the_repo_folder_is_one_hash_per_repository_whatever_its_case() {
    let dir = Path::new("/config/automations");
    let a = repo_dir(dir, "Acme/Payments");
    assert_eq!(a, repo_dir(dir, "acme/payments"));
    assert_ne!(a, repo_dir(dir, "acme/ledger"));
    assert_eq!(a.parent(), Some(dir));
    let expected = blake3::hash(b"github.com/acme/payments")
        .to_hex()
        .to_string();
    assert_eq!(a.file_name().unwrap().to_str(), Some(expected.as_str()));
}

#[test]
fn missing_files_read_as_the_defaults() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("repo");
    let rules = load_rules(&dir);
    assert_eq!(rules, Rules::default());
    assert!(rules.rules.is_empty());
    assert_eq!(rules.sensitive, crate::automations::risk::defaults());
    assert_eq!(load_ledger(&dir), Ledger::default());
    assert!(!dir.exists(), "reading writes nothing");
}

#[test]
fn rules_and_ledger_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("repo");
    let mut rule = new_rule("Guide every push");
    rule.enabled = true;
    rule.conditions = vec![Condition::Label("backend".into())];
    let rules = Rules {
        rules: vec![rule],
        sensitive: vec!["**/billing/**".into()],
        merge: Vec::new(),
        shares: Vec::new(),
    };
    save_rules(&dir, &rules).unwrap();
    assert_eq!(load_rules(&dir), rules);
    save_ledger(&dir, &ledger()).unwrap();
    assert_eq!(load_ledger(&dir), ledger());
    assert!(dir.join("rules.json").is_file());
    assert!(dir.join("ledger.json").is_file());
}

#[cfg(unix)]
#[test]
fn files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    save_ledger(tmp.path(), &ledger()).unwrap();
    save_rules(tmp.path(), &Rules::default()).unwrap();
    for name in ["ledger.json", "rules.json"] {
        let mode = fs::metadata(tmp.path().join(name))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }
}

#[test]
fn a_corrupt_file_reads_as_the_default_and_is_kept_aside() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("rules.json"), "{ not json").unwrap();
    fs::write(dir.join("ledger.json"), "garbage").unwrap();
    assert_eq!(load_rules(dir), Rules::default());
    assert_eq!(load_ledger(dir), Ledger::default());
    assert!(!dir.join("rules.json").exists());
    assert!(!dir.join("ledger.json").exists());
    assert_eq!(
        fs::read_to_string(dir.join("rules.json.bad")).unwrap(),
        "{ not json"
    );
    assert_eq!(
        fs::read_to_string(dir.join("ledger.json.bad")).unwrap(),
        "garbage"
    );
}

#[test]
fn a_file_that_cannot_be_read_is_left_where_it_is() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // A folder where the file should be: reading fails with an I/O error, not a parse error.
    fs::create_dir(dir.join("rules.json")).unwrap();
    fs::create_dir(dir.join("ledger.json")).unwrap();
    assert!(try_load_rules(dir).is_err());
    assert!(try_load_ledger(dir).is_err());
    assert_eq!(load_rules(dir), Rules::default());
    assert!(dir.join("rules.json").is_dir());
    assert!(dir.join("ledger.json").is_dir());
    assert!(!dir.join("rules.json.bad").exists());
    assert!(!dir.join("ledger.json.bad").exists());
}

#[test]
fn saving_keeps_only_the_newest_log_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let mut l = ledger();
    l.log = (1..=LOG_KEEP as u64 + 5).map(entry).collect();
    save_ledger(tmp.path(), &l).unwrap();
    let log = load_ledger(tmp.path()).log;
    assert_eq!(log.len(), LOG_KEEP);
    assert_eq!(log.first().unwrap().id, 6);
    assert_eq!(log.last().unwrap().id, LOG_KEEP as u64 + 5);
}

#[test]
fn a_new_rule_is_off_on_push_with_a_guided_review() {
    let rule = new_rule("Guide backend");
    assert_eq!(rule.name, "Guide backend");
    assert!(!rule.enabled);
    assert_eq!(rule.when, Event::Pushed);
    assert!(rule.conditions.is_empty());
    assert_eq!(
        rule.actions,
        vec![Action::Run {
            job: Job::Guide,
            engine: None
        }]
    );
}

#[test]
fn new_rule_ids_are_unique_even_in_a_burst() {
    let ids: BTreeSet<String> = (0..1000).map(|_| new_rule("x").id).collect();
    assert_eq!(ids.len(), 1000);
    assert!(
        ids.iter().all(|id| !id.contains('|')),
        "ids sit inside fired keys"
    );
}
