# Tear models for remote repositories

Model-based tests that try to break remote repositories: the protocol, the Slice server, the install and run scripts, the client connection and real SSH. They're a separate Cargo workspace and stay out of the app and server builds.

Run these from the repository root:

```sh
npm install --prefix target/tear-audit --no-audit --no-fund @anomaly/tear@0.3.1
export PATH="$PWD/target/tear-audit/node_modules/.bin:$PATH"
cargo build -p slice-server --features fixture
cargo build --manifest-path tests/tear-remote/Cargo.toml --target-dir target/tear-remote --bin rp-wire
tear test --host target/tear-remote/debug/rp-wire --test rp-wire --seed 1 --runs 30
```

| Model | What it covers |
| --- | --- |
| `rp-wire` | Framing, request ids, Cancel and EOF against the real `slice-server --stdio` |
| `rp-parity` | The same actions on a local and a served repository must give the same answers |
| `rp-prepare`, `rp-push` | Clone, Create, pull request checkout and push on the host |
| `rp-harness`, `rp-signin` | Harness status and sign-in with fake CLIs |
| `rp-install` | The install and run scripts under a temp `HOME` |
| `rp-conn`, `rp-reply` | The client's connection and reply checks against scripted servers |
| `rp-choice` | Which Slice server the client starts, and its fallbacks |
| `rp-ssh`, `rp-ssh-hosts` | Real `ssh` against a user-mode sshd |

`rp-ssh` needs its sshd first. `tests/tear-remote/rp-ssh-rig.sh` prints an env file to `source`, and its header says how to stop the rig.

Each model reads environment switches such as `RP_SKIP`, `RP_ON`, `RP_FOCUS` and `RP_IGNORE`. The top of each model file lists them. A replay token is valid only with the same switches and the same build of the model.

The symlinks under `src/bin/rp-reply/` and `src/bin/rp-ssh/` point at the real files in `src/remote`, so don't run `rustfmt` on those models.
