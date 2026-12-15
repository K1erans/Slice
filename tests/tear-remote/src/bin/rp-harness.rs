//! Harness status on the host: whatever a fake `codex` or `claude status` does, the answer is
//! never "signed in" unless the tool plainly said so and succeeded, it comes back in bounded
//! time, nothing it started is left running and the server's memory stays bounded.
#[path = "rp-harness/common.rs"]
mod common;

fn main() {
    tear_host::serve_tests(vec![Box::new(common::Model {
        id: "rp-harness",
        description: "Harness status on the host against misbehaving fake CLIs",
        signin: false,
    })])
    .unwrap();
}
