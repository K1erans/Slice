# Tear models for remote repositories

Model-based tests that try to break remote repositories: the protocol, the Slice server, the install and run scripts, the client connection and real SSH. They're a separate Cargo workspace and stay out of the app and server builds.

Run these from the repository root:

```sh
npm install --prefix target/tear-audit --no-audit --no-fund @anomaly/tear@0.3.1
scripts/test-tear-remote.sh
```

The runner builds the fixture `slice-server` and every model, starts the `rp-ssh` rig, and runs each model with seed 1 and 30 trials. It continues after a finding and returns the highest exit code. For one model with custom options, use e.g. `scripts/test-tear-remote.sh rp-wire --seed 2 --runs 10`. It allows each call 150 s instead of Tear's default 10 s, because Slice waits longer than that on purpose: ssh's 10 s connect timeout, up to 60 s for a server's hello, and `rp-parity`'s Pile step in a debug build. Set `TEAR_CALL_TIMEOUT_MS` to change it.

`rp-ssh` installs this tree's fixture server in the rig's config folder, and `rp-choice` stops with a setup failure if a `slice-server` sits next to the model binaries, since the client would find it there.

| Model | What it covers |
| --- | --- |
| `rp-wire` | Framing, request ids, Cancel and EOF against the real `slice-server --stdio` |
| `rp-parity` | The same actions on a local and a served repository must give the same answers |
| `rp-prepare`, `rp-push` | Clone, Create, pull request checkout and push on the host |
| `rp-find` | The repositories listed for random home folders: odd names, broken `.git`, links, locked folders, changes during a look |
| `rp-harness`, `rp-signin` | Harness status and sign-in with fake CLIs |
| `rp-install` | The install and run scripts under a temp `HOME` |
| `rp-conn`, `rp-reply` | The client's connection and reply checks against scripted servers |
| `rp-choice` | Which Slice server the client starts, and its fallbacks |
| `rp-setup` | Set up merge App with lost answers, restarts and dead servers: never stuck, never an App Slice doesn't list |
| `rp-ssh`, `rp-ssh-hosts` | Real `ssh` against a user-mode sshd |

`rp-ssh` needs its sshd first. `tests/tear-remote/rp-ssh-rig.sh` prints an env file to `source`, and its header says how to stop the rig.

Each model reads environment switches such as `RP_SKIP`, `RP_ON`, `RP_FOCUS` and `RP_IGNORE`. The top of each model file lists them. A replay token is valid only with the same switches and the same build of the model.

The symlinks under `src/bin/rp-reply/`, `src/bin/rp-setup/` and `src/bin/rp-ssh/` point at the real files in `src`, so don't run `rustfmt` on those models.
