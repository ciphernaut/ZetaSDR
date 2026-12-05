# Attach a radio

This page attaches a KiwiSDR or a SoapySDR radio to a node as a source.

## Before you start

- A build of `zeta`, as in [Install a node](install.md).
- For a KiwiSDR: its host name and port.
- For a SoapySDR radio: the device on the host's USB bus.

[Sources](../reference/sources.md) lists every source flag.

## A KiwiSDR

1. Name the KiwiSDR with `--source-kiwi` and list the sources.
2. Start a job on it to see that it answers.

```bash
./target/debug/zeta --source-kiwi kiwi0=kiwisdr.example:8073 source list   # remote true, current null
./target/debug/zeta --source-kiwi kiwi0=kiwisdr.example:8073 job start --kind measure \
  --source kiwi0 --center-hz 7100000 --bandwidth-hz 10000 --then-tail 2,5000
```

## A SoapySDR radio

The SoapySDR driver (`crates/zeta-source-soapy-driver`) links libSoapySDR. It stays outside the
workspace, behind a compiler cfg rather than a cargo feature. Neither the default build nor
`--all-features` needs the headers. Without the cfg, `--source-soapy` and `zeta soapy find` exit
1 and say how to rebuild.

1. Install the SoapySDR headers and your device's SoapySDR module.
2. Build `zeta` with the `soapy` cfg.
3. Find the device with `zeta soapy find`.
4. Name the device with `--source-soapy` and list the sources.

```bash
sudo apt install libsoapysdr-dev soapysdr-module-hackrf
RUSTFLAGS="--cfg soapy" cargo build -p zeta --release
./target/release/zeta soapy find --filter driver=hackrf
./target/release/zeta --source-soapy hackrf0=driver=hackrf source list
```

## Check the result

`source list` shows the new source. A KiwiSDR shows `remote true` and `current null` until a job
tunes it. The `measure` job's tail prints the KiwiSDR's measurements.

## Test without a radio

These checks are for a contributor who changes the source code.

- `DOCS_RS=1 RUSTFLAGS="--cfg soapy" cargo check -p zeta --all-targets` type-checks the SoapySDR path without the package.
- Give it a separate `CARGO_TARGET_DIR`, because the flags rebuild everything.
- `cargo test -p zeta-source-soapy --features test-mock` tests the SoapySDR port logic without hardware.
- `cargo test -p zeta-source-kiwi --features test-fake` does the same for the KiwiSDR.
- The live tests are `--ignored`. `cargo test -p zeta-source-kiwi --test live -- --ignored` needs a reachable KiwiSDR.
- The HackRF test lives in the driver crate. See [its README](../../crates/zeta-source-soapy-driver/README.md).

## Related

- [Sources](../reference/sources.md): every source flag and its options.
- [The radio worker](../concepts/radio-worker.md): how a SoapySDR radio runs and heals.
- [Troubleshoot a node](troubleshoot.md#radios-and-their-worker): the lines a radio's worker prints.
