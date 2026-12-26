//! `slice-app`: unified multi-call binary for Slice's self-hosted GitHub Apps.
//!
//! ```text
//! slice-app merge [--config <path> | --app <name>] <command...>
//! slice-app api   [--config <path> | --app <name>] <command...>
//! ```
//!
//! Each App family keeps its own least-privilege GitHub App, config/state folders, secrets, and
//! `systemd --user` / `launchd` service unit, while sharing one binary and one atomic server upgrade.

use slice_app_kit::AppSpec;
use std::process::ExitCode;

/// Every self-hosted App family hosted by this binary.
const ALL_SPECS: &[&AppSpec] = &[&slice_merge::SPEC, &slice_api::SPEC];

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let Some(subcommand) = args.first().cloned() else {
        eprintln!("slice-app: usage: slice-app <merge | api> ...");
        return ExitCode::FAILURE;
    };
    args.remove(0);
    match subcommand.as_str() {
        "merge" => slice_merge::cli::run_cli(args, ALL_SPECS),
        "api" => slice_api::cli::run_cli(args, ALL_SPECS),
        other => {
            eprintln!("slice-app: unknown App {other:?}; usage: slice-app <merge | api> ...");
            ExitCode::FAILURE
        }
    }
}
