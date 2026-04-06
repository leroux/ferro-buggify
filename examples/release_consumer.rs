//! End-to-end verification that `buggify!()` compiles out of release builds.
//!
//! Examples in `examples/` are compiled as separate binary targets, so the
//! `cfg(test)` and `cfg(debug_assertions)` predicates inside the macro
//! expansion evaluate against *this* example's compilation profile — not
//! against ferro-buggify's. That's the same situation a downstream consumer
//! crate is in.
//!
//! Run modes:
//!
//! ```bash
//! # Dev profile: debug_assertions on, macro is live, fires when enabled.
//! cargo run --example release_consumer
//!
//! # Release profile: debug_assertions off, macro expands to literal `false`,
//! # never fires regardless of enable() or FERRO_BUGGIFY.
//! cargo run --release --example release_consumer
//! ```
//!
//! Both binaries assert their expected behavior at runtime. The release
//! binary additionally has a `const _` compile-time assertion proving the
//! macro is const-evaluable to `false`.

use ferro_buggify::{buggify, enable, set_seed};

// Compile-time proof: in a release build of this example (cfg(test) = false,
// cfg(debug_assertions) = false), the macro must expand to a const-evaluable
// `false`. If a future change makes the macro emit anything else here, this
// example will fail to compile under `cargo build --release --example`.
#[cfg(not(any(test, debug_assertions)))]
const _RELEASE_GATE_PROOF: () = assert!(
    !buggify!(),
    "buggify! must compile to a literal false in a downstream release build"
);

fn main() {
    // Turn buggify maximally on at runtime. In a debug build this should
    // produce a healthy fire rate; in a release build it must still never
    // fire because the macro short-circuits at compile time.
    enable();
    set_seed(42);

    let mut fires = 0u32;
    let total = 100_000u32;
    for _ in 0..total {
        if buggify!(activation = 1.0, firing = 0.5) {
            fires += 1;
        }
    }

    #[cfg(debug_assertions)]
    {
        println!(
            "debug build: buggify fired {fires}/{total} times ({:.2}%)",
            f64::from(fires) / f64::from(total) * 100.0
        );
        assert!(
            fires > 30_000,
            "debug build with activation=1.0 firing=0.5 should fire ~50% of the time, got {fires}"
        );
    }

    #[cfg(not(debug_assertions))]
    {
        println!("release build: buggify fired {fires}/{total} times");
        assert_eq!(
            fires, 0,
            "release build must never fire — the macro should compile to literal false"
        );
        println!("ok: release-build gating verified end-to-end from a downstream consumer");
    }
}
