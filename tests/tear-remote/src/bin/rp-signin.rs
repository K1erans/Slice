//! Sign-in on the host: prompts are relayed faithfully and safely, every sign-in ends with one
//! final reply, Cancel and EOF kill the whole process tree, and status keeps working beside it.
#[path = "rp-harness/common.rs"]
mod common;

fn main() {
    tear_host::serve_tests(vec![Box::new(common::Model {
        id: "rp-signin",
        description: "Harness sign-in on the host against misbehaving fake CLIs",
        signin: true,
    })])
    .unwrap();
}
