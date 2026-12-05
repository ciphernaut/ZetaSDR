# Attach a radio

This page shows how to attach a KiwiSDR or a SoapySDR radio to a node. [Sources](../reference/sources.md) lists every flag.

## A KiwiSDR

```bash
./target/debug/zeta --source-kiwi kiwi0=kiwisdr.example:8073 source list   # remote true, current null
./target/debug/zeta --source-kiwi kiwi0=kiwisdr.example:8073 job start --kind measure \
  --source kiwi0 --center-hz 7100000 --bandwidth-hz 10000 --then-tail 2,5000
```

## A SoapySDR radio

SoapySDR links libSoapySDR, so its driver (`crates/zeta-source-soapy-driver`, outside the
workspace) is behind a compiler cfg rather than a cargo feature: neither the default build nor
`--all-features` needs the headers. Without the cfg, `--source-soapy` and `zeta soapy find` exit
1 saying how to rebuild. With it:

```bash
sudo apt install libsoapysdr-dev soapysdr-module-hackrf
RUSTFLAGS="--cfg soapy" cargo build -p zeta --release
./target/release/zeta soapy find --filter driver=hackrf
./target/release/zeta --source-soapy hackrf0=driver=hackrf source list
```

Without the package, `DOCS_RS=1 RUSTFLAGS="--cfg soapy" cargo check -p zeta --all-targets`
type-checks that path (use a separate `CARGO_TARGET_DIR`; the flags rebuild everything). The
port logic is tested without hardware (`cargo test -p zeta-source-soapy --features test-mock`,
`cargo test -p zeta-source-kiwi --features test-fake`); the live tests are `--ignored`
(`cargo test -p zeta-source-kiwi --test live -- --ignored` needs a reachable Kiwi; the HackRF
test lives in the driver crate, see [its README](../../crates/zeta-source-soapy-driver/README.md)).
