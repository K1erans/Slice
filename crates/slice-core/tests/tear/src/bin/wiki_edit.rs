//! AutoWiki Markdown sentence parser and editor (`slice_core::wiki::text`):
//! partition invariants for `parts()` and `units()`, no-op edit identity, `stays` protection,
//! dropped/explicit removal disjointness, and post-edit structural validity across headings,
//! lead-ins, nested lists, tables, code blocks, and source markers.
use serde::{Deserialize, Serialize};
use slice_core::wiki::text::{self, Becomes, Change, Kind};
use std::collections::BTreeMap;
use tear_host::{
    Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, expect_eq, serve_tests,
};

fn ensure(name: &str, cond: bool, msg: impl Into<String>) -> Result<(), Failure> {
    if cond {
        Ok(())
    } else {
        Err(Failure::assert(name, msg))
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Block {
    Heading,
    SubHeading,
    Paragraph,
    LeadIn,
    LeadInMarked,
    ListItem,
    NestedItem,
    Table,
    Code,
    Quote,
    Rule,
}

impl Block {
    const ALL: [Self; 11] = [
        Self::Heading,
        Self::SubHeading,
        Self::Paragraph,
        Self::LeadIn,
        Self::LeadInMarked,
        Self::ListItem,
        Self::NestedItem,
        Self::Table,
        Self::Code,
        Self::Quote,
        Self::Rule,
    ];

    fn markdown(self, n: usize) -> String {
        match self {
            Self::Heading => format!("## Section {n}\n\n"),
            Self::SubHeading => format!("### Sub {n}\n\n"),
            Self::Paragraph => format!("First sentence {n} [^s{n}]. Therefore second sentence {n}.\n\n"),
            Self::LeadIn => format!("These rules apply {n}:\n\n"),
            Self::LeadInMarked => format!("These rules apply {n} [^s{n}]:\n\n"),
            Self::ListItem => format!("- Item {n} does work [^s{n}]. Also check it.\n"),
            Self::NestedItem => format!("  - Child {n} runs [^c{n}].\n"),
            Self::Table => format!("| Col | Val |\n| --- | --- |\n| k{n} | v{n} [^s{n}] |\n\n"),
            Self::Code => format!("```rust\nlet x_{n} = {n};\n```\n\n"),
            Self::Quote => format!("> Quoted line {n} [^q{n}].\n\n"),
            Self::Rule => "---\n\n".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Step {
    Append { block: Block },
    EditGone { idx: usize, stay_offset: i8 },
    EditRewrite { idx: usize, cite: bool },
    EditNoOp,
    DropAll,
}

struct Doc {
    body: String,
    counter: usize,
}

impl Doc {
    fn check_partitions(body: &str) -> Result<(), Failure> {
        let parts = text::parts(body);
        let mut cursor = 0;
        for p in &parts {
            ensure(
                "parts-contiguous",
                p.span.start == cursor && p.span.start <= p.span.end && p.span.end <= body.len(),
                format!("part span {:?} broke contiguity at {cursor} in {body:?}", p.span),
            )?;
            ensure(
                "parts-utf8-bounds",
                body.is_char_boundary(p.span.start) && body.is_char_boundary(p.span.end),
                format!("part span {:?} not on UTF-8 boundary", p.span),
            )?;
            let mut prev_end = p.span.start;
            for s in &p.sentences {
                ensure(
                    "sentence-in-part",
                    s.start >= prev_end && s.start < s.end && s.end <= p.span.end,
                    format!("sentence {:?} invalid in part {:?} of {body:?}", s, p.span),
                )?;
                prev_end = s.end;
            }
            cursor = p.span.end;
        }
        expect_eq!("parts-cover-body", cursor, body.len());

        let units = text::units(body);
        let mut ucur = 0;
        for (kind, span) in &units {
            ensure(
                "units-non-empty",
                span.start < span.end,
                format!("empty unit {kind:?} at {:?} in {body:?}", span),
            )?;
            ensure(
                "units-contiguous",
                span.start == ucur && span.end <= body.len(),
                format!("unit {kind:?} {:?} broke contiguity at {ucur} in {body:?}", span),
            )?;
            ucur = span.end;
        }
        expect_eq!("units-cover-body", ucur, body.len());
        Ok(())
    }
}

struct WikiEdit;

impl Host for WikiEdit {
    type App = Doc;
    type Action = Step;
    type Reply = ();
    type Snap = usize;

    fn open(&self, _: &HostCtx) -> Result<Doc, Failure> {
        Ok(Doc {
            body: String::new(),
            counter: 0,
        })
    }

    fn act(&self, app: &mut Doc, step: Step, ctx: &HostCtx) -> Result<(), Failure> {
        match step {
            Step::Append { block } => {
                app.counter += 1;
                app.body.push_str(&block.markdown(app.counter));
                Doc::check_partitions(&app.body)?;
            }
            Step::EditNoOp => {
                let empty = BTreeMap::new();
                let edited = text::edit(&app.body, &empty);
                let mut result = edited.body.clone();
                if ctx.bug.as_deref() == Some("corrupt-noop") && !result.is_empty() {
                    result.push('!');
                }
                expect_eq!("noop-edit-identity", result, app.body);
                ensure(
                    "noop-drops-nothing",
                    edited.dropped.is_empty() && edited.blocks.is_empty(),
                    format!("no-op edit dropped {:?} / {:?}", edited.dropped, edited.blocks),
                )?;
            }
            Step::EditGone { idx, stay_offset } => {
                let sents = text::sentences(&app.body);
                if sents.is_empty() {
                    return Ok(());
                }
                let target = idx % sents.len();
                let mut changes = BTreeMap::new();
                changes.insert(
                    target,
                    Change {
                        becomes: Becomes::Gone,
                        cite: Vec::new(),
                    },
                );
                let mut stays = vec![false; sents.len()];
                let protected = if stay_offset != 0 && sents.len() > 1 {
                    let p = if stay_offset < 0 {
                        (target + sents.len() - 1) % sents.len()
                    } else {
                        (target + 1) % sents.len()
                    };
                    if p != target {
                        stays[p] = true;
                        Some((p, app.body[sents[p].clone()].to_owned()))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let edited = text::edit_beside(&app.body, &changes, &stays);
                ensure(
                    "gone-sentence-removed",
                    edited.sentences.get(target) == Some(&None),
                    format!("target sentence {target} was not removed in {:?}", edited.sentences),
                )?;
                ensure(
                    "dropped-excludes-requested",
                    !edited.dropped.iter().any(|(d, _)| *d == target),
                    format!("explicitly removed {target} also listed in dropped {:?}", edited.dropped),
                )?;
                for &(dropped, cause) in &edited.dropped {
                    ensure(
                        "dropped-is-none",
                        edited.sentences.get(dropped) == Some(&None),
                        format!("dropped {dropped} still has text {:?}", edited.sentences.get(dropped)),
                    )?;
                    ensure(
                        "dropped-cause-valid",
                        cause == target,
                        format!("dropped {dropped} blamed {cause}, expected {target}"),
                    )?;
                }
                if let Some((p, orig)) = protected
                    && let Some(Some(now)) = edited.sentences.get(p)
                {
                    expect_eq!("stays-preserves-text", now.as_str(), orig.as_str());
                }
                Doc::check_partitions(&edited.body)?;
                // Applying a no-op edit to the resulting body must also be an identity.
                let again = text::edit(&edited.body, &BTreeMap::new());
                expect_eq!("post-edit-noop-identity", again.body, edited.body);
                app.body = edited.body;
            }
            Step::EditRewrite { idx, cite } => {
                let sents = text::sentences(&app.body);
                if sents.is_empty() {
                    return Ok(());
                }
                let target = idx % sents.len();
                let is_row = text::parts(&app.body)
                    .iter()
                    .find(|p| p.sentences.contains(&sents[target]))
                    .is_some_and(|p| p.kind == Kind::Row);
                let replacement = if is_row {
                    format!("| Rewritten {target} | ok |")
                } else {
                    format!("Rewritten {target}.")
                };
                let mut changes = BTreeMap::new();
                changes.insert(
                    target,
                    Change {
                        becomes: Becomes::Text(replacement),
                        cite: if cite { vec!["new1".into()] } else { vec![] },
                    },
                );
                let edited = text::edit(&app.body, &changes);
                Doc::check_partitions(&edited.body)?;
                if cite {
                    ensure(
                        "cite-marker-added",
                        edited.sentences[target]
                            .as_deref()
                            .is_some_and(|s| s.contains("[^new1]")),
                        format!("cite [^new1] missing in {:?}", edited.sentences[target]),
                    )?;
                }
                app.body = edited.body;
            }
            Step::DropAll => {
                let sents = text::sentences(&app.body);
                if sents.is_empty() {
                    return Ok(());
                }
                let mut changes = BTreeMap::new();
                for i in 0..sents.len() {
                    changes.insert(
                        i,
                        Change {
                            becomes: Becomes::Gone,
                            cite: Vec::new(),
                        },
                    );
                }
                let before_parts = text::parts(&app.body);
                let had_only_non_empty_headings = before_parts.iter().enumerate().all(|(i, p)| {
                    if let Kind::Heading(level) = p.kind {
                        before_parts[i + 1..]
                            .iter()
                            .take_while(|q| !matches!(q.kind, Kind::Heading(l) if l <= level))
                            .any(|q| q.kind != Kind::Blank)
                    } else {
                        true
                    }
                });
                let edited = text::edit(&app.body, &changes);
                Doc::check_partitions(&edited.body)?;
                let remaining = text::parts(&edited.body);
                ensure(
                    "drop-all-leaves-no-sentences",
                    text::sentences(&edited.body).is_empty(),
                    format!("sentences left after DropAll: {:?}", edited.body),
                )?;
                ensure(
                    "drop-all-leaves-no-empty-tables",
                    !remaining.iter().any(|p| p.kind == Kind::TableHead),
                    format!("empty table left after DropAll: {:?}", edited.body),
                )?;
                if had_only_non_empty_headings {
                    ensure(
                        "drop-all-leaves-no-empty-headings",
                        !remaining.iter().any(|p| matches!(p.kind, Kind::Heading(_)))
                            || remaining.iter().any(|p| p.kind == Kind::Code || p.kind == Kind::Rule),
                        format!(
                            "empty heading left after DropAll (no code/rule): {:?}",
                            edited.body
                        ),
                    )?;
                }
                app.body = edited.body;
            }
        }
        Ok(())
    }

    fn observe(&self, app: &Doc, _: &HostCtx) -> Option<usize> {
        Some(text::sentences(&app.body).len())
    }
}

impl Test for WikiEdit {
    type State = ();
    type Action = Step;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "wiki-edit".into(),
            description: Some("AutoWiki Markdown sentence parsing, lead-in cascades and editing".into()),
            max_steps: Some(15),
            bug: Some("corrupt-noop".into()),
            services: None,
            hosts: vec!["doc".into()],
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("doc", WikiEdit)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Step>> {
        let doc = w.app::<Doc>("doc");
        let n = text::sentences(&doc.body).len();
        let mut choices: Vec<Choice<Step>> = Block::ALL
            .into_iter()
            .map(|block| Choice::exact(Step::Append { block }))
            .collect();
        choices.push(Choice::exact(Step::EditNoOp));
        if n > 0 {
            for idx in 0..n.min(4) {
                choices.push(Choice::exact(Step::EditGone { idx, stay_offset: 0 }).weight(2));
                choices.push(Choice::exact(Step::EditGone { idx, stay_offset: 1 }));
                choices.push(Choice::exact(Step::EditGone { idx, stay_offset: -1 }).weight(2));
                choices.push(Choice::exact(Step::EditRewrite { idx, cite: idx % 2 == 0 }));
            }
            choices.push(Choice::exact(Step::DropAll));
        }
        choices
    }

    fn act(&self, w: &mut World<'_, ()>, action: Step) -> Result<(), Failure> {
        w.send("doc", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(WikiEdit)])
}
