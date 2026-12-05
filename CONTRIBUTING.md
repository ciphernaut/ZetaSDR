# Contributing to ZetaSDR

At this stage ZetaSDR takes feedback and gists, not pull requests. Pull requests will open after 1.0.0.

The project is young and still changing shape, so the most useful thing you can send is an account
of what you tried and what happened, or an idea with the reason behind it. Code is welcome too, as
a gist the maintainer can read and adopt; pull requests are not merged for now. Thank you for
taking the time either way.

## Sending feedback

Open an issue with the **Feedback** form: what you tried, what happened, and what you expected.
A useful report has:

- the version or commit (`zeta --version`, or `git rev-parse --short HEAD`);
- the source kind (a recording, a SoapySDR device and which one, a KiwiSDR, another node);
- the exact command or operation, and the JSON it printed (errors carry the offending `field` and
  the acceptable range, which usually says most of what is wrong);
- what you expected instead, and anything from the node's stderr that looks related.

Leave out anything private: secrets, your exact position, host names you would rather not publish.

## Sending a gist

Open an issue with the **Gist** form for an idea: what it is and why it would help. A gist may
link a [GitHub gist](https://gist.github.com) holding a patch, a mode row, a theme, a plugin or a
recipe. The maintainer may adopt it, in whole or in part, in a commit of their own that credits you
with a `Suggested-by:` line. A gist that is not adopted is still read, and often shapes what is.

A gist that changes a documentation page follows the [style guide](docs/style.md) and uses the
terms of the [glossary](docs/reference/glossary.md).

## Licence of what you send

ZetaSDR is licensed under the Apache License 2.0. Anything you send (an issue, a gist, a patch) is
offered under the same licence, as section 5 of the licence describes: inbound equals outbound.
Send only what you have the right to offer on those terms.

## Building and checking locally

For your own changes, or a patch you want to offer as a gist, these are the checks the project
runs. The toolchain is pinned in `rust-toolchain.toml` (1.97); add `rustfmt` and `clippy` to it
with `rustup component add rustfmt clippy --toolchain 1.97`.

```bash
cargo fmt --check                    # in a nested worktree, per member: cargo fmt -p <crate> -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace -- --skip ui_scenarios_pass_in_headless_chromium
cargo test -p zeta --test ui -- --nocapture   # the web page end to end, about 5 minutes
cargo run -q -p zeta -- operating-guide --check
cargo run -q -p zeta -- operating-guide --skill --check
bash scripts/public-check.sh         # needs gitleaks on PATH and strings (binutils)
bash scripts/check-doc-links.sh
```

The test line is the gate as CI runs it. It does not pass `--all-features`: the full run is too
slow for the hosted runners. A test target that declares `required-features` (`test-fixtures` in
`zeta-core` and `zeta-dsp`, `test-fake` in `zeta-agent`) is run by naming the feature, for example
`cargo test -p zeta-core --features test-fixtures --test watch`. CI also runs `zeta modes check`
on the `flex_decode`, `m17_decode`, `p25_decode` and `dmr_decode` rows, the first two against
multimon-ng and codec2 installed on the runner.

The UI test drives the page with Playwright and headless Chromium. It runs whichever `python3`
is first on your `PATH`, so install Playwright into a virtual environment with
[uv](https://docs.astral.sh/uv/) and keep it active for the test:

```bash
uv venv && . .venv/bin/activate
uv pip install playwright
python -m playwright install chromium   # the browser goes to ~/.cache/ms-playwright
cargo test -p zeta --test ui
```

The test is skipped, printing `ui e2e skipped: <reason>` and passing, when that `python3` cannot
`import playwright.sync_api` or there is no `chromium*` directory under `~/.cache/ms-playwright`,
so check for that line.

`OPERATING.md` and `skills/zetasdr/SKILL.md` are generated: edit the operation docs in the code or
[docs/agents/field-craft.md](docs/agents/field-craft.md), then regenerate them with
`cargo run -q -p zeta -- operating-guide > OPERATING.md` and
`cargo run -q -p zeta -- operating-guide --skill > skills/zetasdr/SKILL.md`. The [guide](docs/guide.md#building-and-testing)
has notes on build profiles and disk use.

## Conduct and security

Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md). Report a vulnerability
privately as [SECURITY.md](SECURITY.md) describes, not in a public issue.
