//! Random pages and random answers: what the edit left alone is still there, and the changes give the checked text.

use super::*;
use crate::wiki::revise::compare::{Piece, changes, hunks, joined, made, with};
use crate::wiki::text::{sentences, units};

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % limit.max(1)
    }

    fn of<'t>(&mut self, all: &[&'t str]) -> &'t str {
        all[self.below(all.len())]
    }
}

const SAID: [&str; 14] = [
    "It waits.[^1]",
    "It waits.[^1]",
    "Größe zählt für 日本語。 Really.",
    "So it stops, because of 🦀.[^2]",
    "See [[Nowhere]] and [this](javascript:x).[^2]",
    "Use `a.b` here.[^77]",
    "Never do these:",
    "They do:[^1]",
    "**Tests.** They run.",
    "It's fast, since nobody waits.[^1][^2]",
    "e\u{301}t\u{200d}e. Then it goes on.",
    "A bare line",
    "Also, it ends.",
    "Batches hold 50 refunds.[^2]",
];
const JUNK: [&str; 10] = [
    "`",
    "[[",
    "```\n",
    "\n\n",
    "## Head\n",
    "| a | b |\n",
    "- ",
    "\u{202e}",
    "[^3]",
    "  ",
];

fn page(random: &mut Random) -> String {
    let mut out = String::new();
    for _ in 0..1 + random.below(7) {
        let words = |random: &mut Random| {
            let count = 1 + random.below(3);
            (0..count)
                .map(|_| random.of(&SAID))
                .collect::<Vec<_>>()
                .join(" ")
        };
        match random.below(6) {
            0 => out.push_str(&format!("## {}\n", random.of(&["Uses", "Größe", "Uses"]))),
            1 => {
                for n in 1..=1 + random.below(4) {
                    let sign = if random.below(2) == 0 {
                        "-".to_owned()
                    } else {
                        format!("{n}.")
                    };
                    let indent = random.of(&["", "", "  "]);
                    out.push_str(&format!("{indent}{sign} {}\n", words(random)));
                }
            }
            2 => {
                out.push_str("| Name | What |\n| --- | --- |\n");
                for _ in 0..1 + random.below(3) {
                    out.push_str(&format!("| x | {} |\n", random.of(&SAID)));
                }
            }
            3 => out.push_str("```sh\nnpm run x\nnpm run x\n\n# done\n```\n"),
            _ => out.push_str(&format!("{}\n", words(random))),
        }
        out.push_str(random.of(&["\n", "\n", "", "\n\n"]));
    }
    match random.below(3) {
        0 => out.replace('\n', "\r\n"),
        _ => out,
    }
}

/// A random part of `body`.
fn part(random: &mut Random, body: &str) -> Range<usize> {
    let all = units(body);
    let first = random.below(all.len());
    let last = (first + random.below(3)).min(all.len() - 1);
    let (start, end) = (all[first].1.start, all[last].1.end);
    match random.below(3) {
        0 => body.floor_char_boundary(start + random.below(end - start))..end,
        _ => start..end,
    }
}

fn text_for(random: &mut Random, old: &str) -> String {
    match random.below(6) {
        0 => String::new(),
        1 => format!("{old} {}", random.of(&SAID)),
        2 => format!("{}{old}", random.of(&JUNK)),
        3 => format!("{} It is new.[^3]\n- One more.[^9]\n", random.of(&SAID)),
        4 => old.replace("It", "Something"),
        _ => format!("Now {}", random.of(&SAID)),
    }
}

#[test]
fn what_an_edit_leaves_alone_is_still_there() {
    let mut world = world(LEDGER);
    let mut random = Random(0x5eed_cafe);
    let (mut saved, mut failed) = (0, 0);
    for round in 0..400 {
        let body = page(&mut random);
        let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
        for _ in 0..1 + random.below(3) {
            let at = part(&mut random, &body);
            let old = &body[at.clone()];
            let free = replacements
                .iter()
                .all(|(r, _)| r.end <= at.start || at.end <= r.start);
            if free && !old.is_empty() && body.matches(old).count() == 1 {
                let new = text_for(&mut random, old);
                replacements.push((at, new));
            }
        }
        world.request.page.body = body.clone();
        world.request.saved = body.clone();
        world.request.next_source = 78;
        let list: Vec<Value> = replacements
            .iter()
            .map(|(at, new)| replace(&body[at.clone()], new))
            .collect();
        let answer = edit(
            &list,
            &[pr(3), source(80, "code", "src/ledger.ts", (1, 2), "")],
        );
        let verdicts: Vec<usize> = (0..40).map(|_| random.below(4)).collect();
        let worked = revise(
            &mut |job| {
                let entries = verdicts
                    .iter()
                    .zip(1..)
                    .filter(|(v, _)| **v < 3)
                    .map(|(v, n)| {
                        let verdict = ["behaviour", "stated", "not_stated"][*v];
                        json!({"n": n, "verdict": verdict, "path": "pr", "instead": "",
                           "quote": if n % 2 == 0 { WHY } else { "nobody ever said this" }})
                    });
                let check = json!({"checked": entries.collect::<Vec<_>>()});
                let edit = job.prompt.starts_with("# Update");
                Ok(JobOutput {
                    structured: Some(if edit { answer.clone() } else { check }),
                    text: String::new(),
                    usage: None,
                })
            },
            &world.request,
        );
        let revised = match worked.result {
            Ok(revised) => revised,
            Err(error) => {
                assert_eq!(
                    error.kind,
                    JobErrorKind::InvalidOutput,
                    "{round}: {body:?} {list:?}"
                );
                failed += 1;
                continue;
            }
        };
        saved += 1;
        let now = apply(&body, &revised.edits.changes).expect("each change matches once");
        let count = |all: &str, one: &str| {
            sentences(all)
                .into_iter()
                .filter(|s| &all[s.clone()] == one)
                .count()
        };
        for sentence in sentences(&body) {
            let touched = |r: &Range<usize>| r.start <= sentence.end && sentence.start < r.end;
            if replacements.iter().any(|(r, _)| touched(r)) {
                continue;
            }
            let words = &body[sentence.clone()];
            let left = sentences(&body)
                .into_iter()
                .filter(|s| &body[s.clone()] == words)
                .filter(|s| {
                    !replacements
                        .iter()
                        .any(|(r, _)| r.start <= s.end && s.start < r.end)
                })
                .count();
            assert!(
                count(&now, words) >= left,
                "{round}: {words:?}\n{body:?}\n{list:?}\n{now:?}"
            );
        }
        for change in &revised.edits.changes {
            let known = |id: &String| {
                revised.edits.sources.contains_key(id)
                    || world.request.page.sources.contains_key(id)
            };
            assert!(change.sources.iter().all(known), "{:?}", change.sources);
        }
    }
    assert!(saved > 200 && failed > 0, "{saved} saved, {failed} failed");
}

#[test]
fn two_steps_become_one_set_of_changes() {
    let mut random = Random(77);
    for round in 0..3000 {
        let first = page(&mut random);
        let step = |random: &mut Random, from: &str| {
            let mut to = from.to_owned();
            for _ in 0..random.below(4) {
                if !to.is_empty() {
                    let at = part(random, &to);
                    let new = text_for(random, &to[at.clone()]);
                    to.replace_range(at, &new);
                }
            }
            to
        };
        let second = step(&mut random, &first);
        let third = step(&mut random, &second);
        let (a, b) = (hunks(&first, &second), hunks(&second, &third));
        assert_eq!(with(&first, &second, &a), second);
        assert_eq!(with(&second, &third, &b), third);
        let pieces = joined(&a, &b).into_iter().map(|joined| Piece {
            hunk: joined.hunk,
            pr: None,
            sources: Vec::new(),
        });
        let changes = changes(&first, &third, pieces.collect());
        assert_eq!(
            apply(&first, &changes).as_ref(),
            Some(&third),
            "{round}: {first:?} {second:?}"
        );
        let places: Vec<Hunk> = made(&first, &changes)
            .unwrap()
            .into_iter()
            .map(|(h, _)| h)
            .collect();
        assert_eq!(with(&first, &third, &places), third, "{round}");
    }
}
