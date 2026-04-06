# ferro-buggify

[![Crates.io](https://img.shields.io/crates/v/ferro-buggify.svg)](https://crates.io/crates/ferro-buggify)
[![Docs.rs](https://docs.rs/ferro-buggify/badge.svg)](https://docs.rs/ferro-buggify)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

FoundationDB-inspired probabilistic fault injection for Rust tests. Sprinkle
`buggify!()` calls through your code to discover bugs that only show up when
the network drops a packet, the disk returns garbage, or a write silently
times out.

```rust
use ferro_buggify::buggify;

fn read_price_feed() -> Result<f64, NetworkError> {
    if buggify!() {
        return Err(NetworkError::ConnectionReset);
    }
    // ... real read ...
}
```

When buggify is disabled (the default in release builds), the macro is `false`
and the call site is dead code that the optimizer removes. When enabled, the
site fires a small fraction of the time, exercising the failure path.

## Why a two-stage probability?

Most fault injection libraries roll a single die per call. That works for
"does my retry loop handle one failure", but it falls down on the harder
question: *how does the system behave when a particular **combination** of
faults co-occurs?*

`buggify!` uses two stages:

1. **Activation** (default 25%): the first time a site is reached in a run,
   a coin flip decides whether it's "live" for the entire run. The decision
   is cached per `(file, line)`.
2. **Firing** (default 25%): each time a *live* site is reached, another
   coin flip decides whether it actually fires.

Net probability per evaluation: ~6.25%. But the important property is what
happens **across runs**: each seed activates a different *subset* of sites.
Run 1 might exercise the "slow disk + healthy network" combo, run 2 might
exercise "fast disk + dropped packets", run 3 might activate three sites at
once. This is the same swarm testing model FoundationDB used to find bugs
nobody else could reproduce.

The technique is described in detail in the
[FoundationDB testing talk](https://apple.github.io/foundationdb/testing.html)
and the now-famous Strange Loop talk
["Testing Distributed Systems w/ Deterministic Simulation"](https://www.youtube.com/watch?v=4fFDFbi3toc).

## Quick start

```toml
[dev-dependencies]
ferro-buggify = "0.1"
```

```rust
use ferro_buggify::buggify;

fn parse_record(raw: &str) -> Result<Record, ParseError> {
    let timestamp = if buggify!() {
        0  // simulate a clock glitch
    } else {
        current_time()
    };
    // ...
}
```

Then run your tests with buggify enabled:

```bash
FERRO_BUGGIFY=1 cargo test
```

Or programmatically in a test harness:

```rust
#[test]
fn retry_logic_survives_buggified_reads() {
    ferro_buggify::enable();
    for seed in 0..100 {
        ferro_buggify::set_seed(seed);
        // ... run scenario ...
    }
}
```

## Reproducing failures

When a buggified test fails in CI, you want to reproduce it locally. Set
`FERRO_BUGGIFY_SEED` to lock both stages of the random decisions:

```bash
FERRO_BUGGIFY=1 FERRO_BUGGIFY_SEED=42 cargo test failing_test
```

Given a fixed seed and a fixed sequence of `buggify!()` calls at each site,
both the activation decisions and the per-evaluation firing decisions are
reproducible bit-for-bit. Re-run the failing test under the same seed and
you get the same fault pattern, every time. The firing-stage randomness
comes from a per-site call counter mixed into the seed hash, not from a
wall-clock source — so the only thing that can break reproducibility is
non-determinism in your own code (parallel test execution, real I/O timing,
`HashMap` iteration order on certain types, etc.).

## Custom probabilities

Some sites should fire more aggressively than others. Pass them inline:

```rust
if buggify!(activation = 0.5, firing = 0.3) {
    // 15% net probability
}
```

A useful pattern: high activation + low firing for sites that should "almost
always be live but rarely actually fire" (e.g., a slow path that you want to
exercise occasionally), versus low activation + high firing for sites that
should be a hard failure when they happen (e.g., a corrupted write).

## When buggify is active

Buggify fires only when **both** are true:

1. The crate calling `buggify!()` is compiled with `cfg(test)` or
   `cfg(debug_assertions)` set. In a `cargo build --release` artifact the
   macro expands to the literal `false` and the fault branch is dead code —
   the optimizer strips it entirely. There is no way for a production binary
   to inject a fault unless you explicitly turn debug assertions back on with
   `RUSTFLAGS="-C debug-assertions=on"`.
2. Buggify is enabled at runtime, via the `FERRO_BUGGIFY` env var or a call
   to `ferro_buggify::enable()`.

This matches FoundationDB's discipline: `BUGGIFY` only ever fires under
simulation, never in `fdbserver`. The compile-time gate is the load-bearing
safety property — the runtime flag just decides whether to actually exercise
faults during testing.

## API

| Function | Purpose |
|---|---|
| `buggify!()` | The macro. Returns `bool`. |
| `buggify!(activation = .., firing = ..)` | Custom probabilities. |
| `enable()` / `disable()` | Toggle at runtime. |
| `set_seed(u64)` | Lock the activation pattern. Clears cache. |
| `reset()` | Clear the per-site activation cache. |
| `is_enabled()` | Query current state. |

## License

MIT. See [LICENSE](LICENSE).

## Acknowledgements

The core idea is FoundationDB's. Will Wilson, Dave Rosenthal, and the rest of
the FDB team deserve all the credit for proving that "rare bug + huge search
space" is best attacked with structured randomness rather than enumeration.
This crate is a minimal Rust port for projects that want a taste of the
technique without adopting a full deterministic simulation framework.
