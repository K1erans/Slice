//! Serves Slice's Git layer over stdin and stdout for a remote repository. Slice starts it
//! over ssh as `slice-server --stdio`; see `slice_core::protocol`.
use slice_core::harness::Tools;
use slice_core::protocol::serve_stdio;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args != ["--stdio"] {
        eprintln!("usage: slice-server --stdio");
        return ExitCode::from(2);
    }
    sweep();
    match serve_stdio(tools()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("slice-server: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Removes the clean copies an earlier server left, beside the first requests.
fn sweep() {
    // A test build only touches the cache folder its test names.
    if cfg!(not(feature = "fixture")) || std::env::var_os("SLICE_CACHE_DIR").is_some() {
        slice_core::wiki::copy::sweep_in_background();
    }
}

/// The harness CLIs on this machine.
#[cfg(not(feature = "fixture"))]
fn tools() -> Tools {
    Tools::system()
}

/// A test build runs only the fixture CLIs in `$SLICE_HARNESS_FIXTURE`, and none when it's
/// unset, so a test can never reach the real ones.
#[cfg(feature = "fixture")]
fn tools() -> Tools {
    let dir = std::env::var_os("SLICE_HARNESS_FIXTURE").unwrap_or_default();
    Tools::fixture(std::path::Path::new(&dir))
}
