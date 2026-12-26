//! What will be sent: the one summary of a guide job or an AI tool that the card shows and the job sends.
//!
//! The summary card and the job both read [`Outgoing`], so what the reviewer is shown is exactly what leaves the
//! machine. Pure: the repository context is read beforehand, on the machine that holds the repository.
use slice_core::context::{Plan, RepoContext};
use slice_core::harness::Harness;

use super::noise::noise;
use super::prompt::{self, Prompt};
use super::TestsMode;
use crate::state::FileDiff;

/// One included file, with its line counts.
pub use slice_core::rules::Changed;

/// What the guide is for.
#[derive(Clone, Copy, Debug)]
pub enum Subject<'a> {
    /// The working tree: the agent runs `git diff` itself.
    LocalChanges { branch: &'a str },
    /// The branch against its fork point: the agent runs `git diff` itself.
    Branch { branch: &'a str, base: &'a str },
    /// A PR revision: its words and patch go in the prompt.
    PullRequest {
        number: u32,
        title: &'a str,
        body: &'a str,
        head: &'a str,
        base: &'a str,
        patch: &'a [FileDiff],
    },
}

/// What the prompt is for. Both read the same files, context and instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    /// The guide: its methodology, then the change.
    Guide,
    /// An AI tool: the change with its patch inlined, so findings are checked against exactly what was sent. The
    /// tool puts its own brief in front. `rules`: the instructions are the reviewer's numbered rules (Custom review).
    Tool { rules: bool },
}

pub struct Inputs<'a> {
    pub subject: Subject<'a>,
    /// The whole change.
    pub files: &'a [FileDiff],
    /// Glossary, generated markers, plan.
    pub context: &'a RepoContext,
    /// Standing instructions, capped at 12,000 chars.
    pub instructions: &'a str,
    pub tests: TestsMode,
    pub harness: Harness,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    /// "This computer" or the host's name.
    pub place: &'a str,
}

/// What the summary card shows, which is what is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub harness: Harness,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub place: String,
    /// Included, with +/−.
    pub files: Vec<Changed>,
    /// Noise and generated, left out.
    pub skipped: Vec<String>,
    pub pr_text: bool,
    pub glossary: bool,
    pub instructions: bool,
    pub tests: TestsMode,
    pub plan: Option<Plan>,
    /// The full prompt.
    pub prompt: String,
    /// Every changed path (validation input).
    pub changed: Vec<String>,
}

impl Outgoing {
    pub fn bytes(&self) -> usize {
        self.prompt.len()
    }
}

/// What a guide job sends.
pub fn prepare(inputs: Inputs) -> Outgoing {
    prepare_for(Task::Guide, inputs)
}

/// What a guide job or an AI tool sends: the same files, skipped noise, context and instructions either way.
pub fn prepare_for(task: Task, inputs: Inputs) -> Outgoing {
    let mut files: Vec<Changed> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut changed: Vec<String> = Vec::new();
    for file in inputs.files {
        if changed.contains(&file.path) {
            // Local changes list a file once staged and once unstaged: one entry, both counts.
            if let Some(seen) = files.iter_mut().find(|f| f.path == file.path) {
                seen.added += file.additions();
                seen.removed += file.deletions();
            }
            continue;
        }
        changed.push(file.path.clone());
        if noise(&file.path) || inputs.context.generated.contains(&file.path) {
            skipped.push(file.path.clone());
        } else {
            files.push(Changed {
                path: file.path.clone(),
                added: file.additions(),
                removed: file.deletions(),
            });
        }
    }
    let instructions = prompt::instructions(inputs.instructions);
    let glossary = inputs
        .context
        .glossary
        .as_deref()
        .filter(|g| !g.trim().is_empty());
    let request = Prompt {
        subject: &inputs.subject,
        files: &files,
        skipped: &skipped,
        glossary,
        instructions: instructions.as_deref(),
        tests: inputs.tests,
        plan: inputs.context.plan.as_ref(),
    };
    let prompt = match task {
        Task::Guide => request.compose(),
        Task::Tool { rules } => request.change(inputs.files, rules),
    };
    Outgoing {
        harness: inputs.harness,
        model: inputs.model.map(String::from),
        effort: inputs.effort.map(String::from),
        place: inputs.place.into(),
        pr_text: matches!(inputs.subject, Subject::PullRequest { .. }),
        glossary: glossary.is_some(),
        instructions: instructions.is_some(),
        tests: inputs.tests,
        plan: inputs.context.plan.clone(),
        files,
        skipped,
        prompt,
        changed,
    }
}
