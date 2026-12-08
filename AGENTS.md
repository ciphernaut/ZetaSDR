# AGENTS.md

This page guides an agent, or a person, working on the code in this repository. It gives the
commands, how the code is laid out and the repository's rules.

ZetaSDR is a Rust software-defined radio node. It is driven through one typed operation set from
a CLI, HTTP/websocket, MCP, an LLM agent and a web page. To **operate** a node (the operations,
the stage kinds and the field craft) read [OPERATING.md](OPERATING.md). It is generated, and the
node gives the same text to its own model and its MCP clients. [CONTRIBUTING.md](CONTRIBUTING.md)
says how to send feedback and gists.

## Commands

The toolchain is pinned in `rust-toolchain.toml` (1.97). Install `rustfmt` and `clippy` for it:
`rustup component add rustfmt clippy --toolchain 1.97`.

### Testing scope

Before landing, run `scripts/gates.sh`. It plans only the touched crates' tests (with the
features their targets need), fmt and clippy. It adds the quick checks: the operating guide, the
public check, the doc links and the doc lint. `--dry-run` shows the plan; `--ui a,b` runs the page
scenarios a change touches, and none without it. Per fix, run only its test and its neighbours.

The whole workspace and UI suites are for the end of a plan-sized feature, or when the
operator asks: `ZETA_FULL_GATES=1 scripts/gates.sh --full`. A project hook
(`scripts/hooks/scoped-tests.py`, wired in `.claude/settings.json`) denies those runs
without `ZETA_FULL_GATES=1`.

### What CI runs

The gates CI runs (`.github/workflows/ci.yml`), not a pre-landing checklist:

```bash
cargo fmt --check                    # in a worktree nested in the checkout: per crate, cargo fmt -p <crate> -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace -- --skip ui_scenarios_pass_in_headless_chromium
cargo test -p zeta --test ui -- --nocapture   # the web page end to end, about 5 min
cargo run -q -p zeta -- operating-guide --check
cargo run -q -p zeta -- operating-guide --skill --check
cargo run -q -p zeta -- operating-guide --page modes --check
cargo run -q -p zeta -- operating-guide --page errors --check
bash scripts/public-check.sh         # leak check; needs gitleaks and strings
bash scripts/check-doc-links.sh
```

### One test

`cargo test -p <crate> --test <file> -- --exact <name>`.

Some test targets declare `required-features` and are skipped without them in a `-p <crate>` run:
- `zeta-core`'s `watch`, `identify`, `transcripts_log`, `voices` and `input` need `--features test-fixtures`;
- `zeta-dsp`'s generator examples need `test-fixtures`, and most of its test files are `cfg`-gated on it, so they compile empty without it;
- `zeta-agent`'s fake LLM (its binary and example) needs `test-fake`.

A workspace-wide run (CI's) turns these features on through other members' dev-dependencies, so it runs them.

For example: `cargo test -p zeta-core --features test-fixtures --test watch -- --exact a_lost_signal_stops_its_decoder`.

### The UI end to end

The test runs the first `python3` on `PATH` with Playwright: `uv venv && . .venv/bin/activate && uv pip install playwright && python -m playwright install chromium`.

When it can't run, it **passes** and prints `ui e2e skipped: <reason>`, so check for that line.

It runs the scenarios in five shards at once, each with its own nodes (ui.py's `SHARD_STARTS`;
`ZETA_UI_SHARDS=<n>` overrides, `ZETA_UI_ONLY=a,b` runs those in one shard).
`ZETA_UI_PROFILE=<file>` writes the slowest lines of each scenario there.
A shard is killed after 450 s times five over the shard count (750 s in three shards, 2250 s in one), or `ZETA_UI_DEADLINE_S` seconds.

On a push, CI's `ui` job runs only a smoke set (`SMOKE` in `ci.yml`). On the hosted runner the
whole suite is CPU-bound, and it failed on load. The whole suite is a local gate before
landing; on GitHub it runs only from "Run workflow". A renamed smoke scenario fails the job
(`no scenario`), so update `SMOKE` along with the rename.

### Flaky in CI only

The hosted runners have 2 CPUs. Reproduce a CI-only failure with `taskset -c 0,1` and the test in a loop.

The failures so far have all been tests reading asynchronous state once, right after an operation:
- a lease a cancelled launch still holds;
- a context note a stage writes when it starts.

Poll for the end state (several suites have an `until` helper) instead of reading once.

### Build notes

- **Profile:** the dev profile optimises `zeta-dsp`, `zeta-ext`, `zeta-vrt`, `rustfft`, `num-complex`, `nnnoiseless`, `png`, `fdeflate` and `crc32fast` (see `Cargo.toml`). The tests run sources in real time, and an unoptimised demodulate-and-transcribe chain falls behind on a loaded host. A profile change rebuilds every dependant.
- **Disk:** `target/debug` grows to tens of GB. When the disk fills, delete it or old `target/debug/deps` files. `target/release` is small and worth keeping.
- **Shared target dir:** with one `CARGO_TARGET_DIR` shared between worktrees, cargo can serve a stale artifact of a path crate. Use a private `CARGO_TARGET_DIR` for gate runs, or `touch crates/*/src/lib.rs`.
- **Real SoapySDR hardware:** build with `RUSTFLAGS="--cfg soapy"` and `libsoapysdr-dev` installed. `crates/zeta-source-soapy-driver` links libSoapySDR and stays outside the workspace.

## Architecture

**One operation set.** `zeta-core/src/ops.rs` defines `Op`, and every operation is applied by
`Node::apply` (`zeta-core/src/node/mod.rs`). The transports only translate to and from `Op`:
- the CLI and `serve --listen`, in `crates/zeta`;
- `zeta-ws`, for HTTP and websocket;
- `zeta-mcp`, for MCP;
- `zeta-agent`, the LLM loop that calls the ops as tools;
- the page's static files, in `zeta-ui`.

`zeta-client` is the typed client the CLI's `--node`, the agent and `zeta-mcp` share.

![How a model drives the node: the node's own agent loop runs behind an allowance gate, and an external coding agent reaches the same operations through zeta-mcp, the CLI or HTTP with no gate](docs/diagrams/mudmap-agents.svg)

A new operation or field goes into `ops.rs`. Its prose for agents goes into
`crates/zeta/src/operating_guide.rs` (per-operation notes) or `docs/agents/field-craft.md`.

**`OPERATING.md` and `skills/zetasdr/SKILL.md` are generated.** Never edit them by hand.
Regenerate them with `cargo run -q -p zeta -- operating-guide > OPERATING.md` and
`cargo run -q -p zeta -- operating-guide --skill > skills/zetasdr/SKILL.md`. CI fails when they drift.
`docs/reference/modes.md` and `docs/reference/errors.md` are generated the same way, from the mode
rows, the handler files and the doc comments on `OpError`:
`cargo run -q -p zeta -- operating-guide --page modes > docs/reference/modes.md`, and `--page errors`.

**Jobs, graphs and stages.**
- A job is a `kind` on a band of a source. `JobKind::expand` (`ops.rs`) turns a built-in kind into a `Graph` of stage nodes.
- A decoder mode is data, not code. It is a row in `modes/*.json`, embedded and expanded by `zeta-core/src/modes/`, plus the operator's own rows from `--modes-dir`.
- A row runs either an in-process graph or an external program through `zeta-ext` (dump1090, the rs1729 sonde decoders). `zeta modes check` tests rows against synthesised captures.
- Stages implement `Stage` (`zeta-core/src/stage.rs`); most live in `zeta-dsp`. They exchange `Frame`s over the `StreamBus` (`zeta-core/src/stream.rs`).
- External stages are plugin processes speaking the stdio protocol in `zeta-plugin` (`sdk/python` is its Python SDK).
- A handler file (`handlers/*.json`) adds an external program to a mode beside the row's own decoder. A named set (`sets/*.json`) starts several jobs across radios in one operation.
- `zeta-speech` holds the speech backends and the `transcribe` stage. `zeta-vrt` is the VITA 49.2 codec.
- `zeta-core/src/node/launch.rs` launches graphs. `node/watch.rs` and `node/identify.rs` are controller jobs that start and stop child jobs.

**Sources and the radio.**
- Sources implement `Port` (`zeta-core/src/port.rs`). There is one crate per kind: `zeta-source-file`, `-kiwi`, `-node` (another node's source), `-vrt`, `-soapy`.
- SoapySDR devices run in a respawned `zeta soapy-worker` child (`zeta-source-worker`), so a driver crash faults the source rather than the node. `node/recover.rs` relaunches the jobs that failed when the device comes back.
- `lease.rs` decides who may retune a source, under a per-source gate. Rigid jobs and pins hold leases. Elastic jobs (the page's spectrum) follow the capture window. A request that doesn't fit is a `conflict` naming the holders, and `replace` stops them under the same gate.
- Channelised jobs share one polyphase channel bank per capture (`bank.rs`, `zeta-dsp/src/pfb.rs`), or filter directly when the bank can't serve them.

**State.**
- A node persists jobs, pins, gain, the station and captures in its state directory (`node/persist.rs`, `bursts.rs`) and resumes them on restart.
- `zeta serve` owns that directory through `serve.lock`; one-shot commands are then read-only.
- Every applied operation is appended to `ops.log`.

## Repository rules

- **This repository is public**, and the history is published through a sanitising export.
  - In tracked files and commit messages, use roles. Never write private host names, LAN addresses or real positions: write "the field host" in prose, `field-host` in URLs and paths.
  - The demo station is Brisbane Airport (-27.3842, 153.1175, 4 m).
  - `scripts/public-check.sh` must be clean before anything lands on `main`.
- **Contributions arrive as issues and gists** (`CONTRIBUTING.md`). Pull requests are not merged until after 1.0.0, and CI runs on pushes only.
- **Design history:** each feature has a spec and a plan in `docs/superpowers/{specs,plans}`, referred to by plan number. `TODO.md` holds open work and ideas; `UAT.md` holds acceptance checks against live radios.
- **Documentation:** user pages follow [docs/style.md](docs/style.md): page types, templates, sentence limits and the word list. They use the terms of the [glossary](docs/reference/glossary.md).
- **Private paths:** some paths, such as the field host's deploy helpers, never reach the public export. A commit that touches only them drops out of it.
