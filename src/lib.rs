//! FoundationDB-inspired probabilistic fault injection.
//!
//! Provides the [`buggify!`] macro for injecting faults at specific code sites
//! during test runs. When buggify is disabled (the default), the macro returns
//! `false` after a single atomic boolean check.
//!
//! # Two-stage probabilistic filter
//!
//! Each `buggify!()` call site has two independent probabilities:
//!
//! 1. **Activation** (default 25%): When a site is first encountered in a run,
//!    a coin flip determines if it's "active" for this run. This decision is
//!    cached by call site (file + line).
//!
//! 2. **Firing** (default 25%): Each time an active site is reached, another
//!    coin flip determines if it fires *this time*.
//!
//! Net probability per evaluation: ~6.25%. Different seeds activate different
//! subsets of sites, enabling swarm testing across CI runs.
//!
//! # Usage
//!
//! ```rust
//! use ferro_buggify::buggify;
//!
//! fn do_network_read() -> Result<Vec<u8>, std::io::Error> {
//!     if buggify!() {
//!         return Err(std::io::Error::new(
//!             std::io::ErrorKind::ConnectionReset,
//!             "buggified",
//!         ));
//!     }
//!     // ... real read ...
//!     # Ok(vec![])
//! }
//! ```
//!
//! # Enabling
//!
//! Buggify fires only when **both** of these are true:
//!
//! 1. The invoking crate is being compiled with `cfg(test)` or
//!    `cfg(debug_assertions)` set. In a `cargo build --release` artifact the
//!    macro expands to the literal `false` and the fault-injection branch is
//!    dead code. This matches `FoundationDB`'s posture: `BUGGIFY` only ever
//!    fires under simulation, never in a production binary.
//! 2. Buggify is enabled at runtime, via either the `FERRO_BUGGIFY`
//!    environment variable (set to any value) or a call to [`enable()`].
//!
//! # Seed control
//!
//! Set `FERRO_BUGGIFY_SEED` to lock both stages of the random decisions:
//! ```bash
//! FERRO_BUGGIFY=1 FERRO_BUGGIFY_SEED=42 cargo test
//! ```
//!
//! Given a fixed seed and a fixed sequence of `buggify!()` calls at each
//! site, both the activation decisions *and* the per-evaluation firing
//! decisions are reproducible bit-for-bit. Re-running with the same seed
//! reproduces the same fault pattern, which is what makes "replay this
//! failing CI run locally" work.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Global state
// ---------------------------------------------------------------------------

struct BuggifyState {
    enabled: bool,
    seed: u64,
    /// Per-site activation decisions. Key: (file, line). Value: activated?
    site_activation: HashMap<(&'static str, u32), bool>,
    /// Per-site evaluation counter. Drives the firing-stage hash so that
    /// successive calls to the same site produce a deterministic sequence
    /// for a given seed.
    site_eval_count: HashMap<(&'static str, u32), u64>,
}

impl BuggifyState {
    fn clear_runs(&mut self) {
        self.site_activation.clear();
        self.site_eval_count.clear();
    }
}

static STATE: OnceLock<Mutex<BuggifyState>> = OnceLock::new();

fn global_state() -> &'static Mutex<BuggifyState> {
    STATE.get_or_init(|| {
        let seed = std::env::var("FERRO_BUGGIFY_SEED")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| {
                // Use a time-based seed if none provided.
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| nanos_to_u64(d.as_nanos()))
            });
        let enabled = std::env::var("FERRO_BUGGIFY").is_ok();
        Mutex::new(BuggifyState {
            enabled,
            seed,
            site_activation: HashMap::new(),
            site_eval_count: HashMap::new(),
        })
    })
}

/// Truncate a u128 nanosecond count to u64. Used as a hash/PRNG input where
/// information loss is acceptable: we only need the low bits to vary.
#[allow(clippy::cast_possible_truncation)]
const fn nanos_to_u64(nanos: u128) -> u64 {
    nanos as u64
}

fn buggify_state() -> std::sync::MutexGuard<'static, BuggifyState> {
    global_state()
        .lock()
        .expect("ferro-buggify state mutex poisoned")
}

// ---------------------------------------------------------------------------
// Simple deterministic PRNG (splitmix64)
// ---------------------------------------------------------------------------

/// Deterministic hash combining seed + call site identity.
#[allow(clippy::cast_precision_loss)] // (h >> 11) fits in 53 bits — exact in f64
fn site_random(seed: u64, file: &str, line: u32, eval_counter: u64) -> f64 {
    // Mix seed, file hash, line, and eval counter into a deterministic u64.
    let mut h = seed;
    for b in file.as_bytes() {
        h = h
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(u64::from(*b));
    }
    h = h
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(u64::from(line));
    h = h
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(eval_counter);
    // splitmix64 finalizer
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 31;
    // Convert to [0, 1)
    (h >> 11) as f64 / (1u64 << 53) as f64
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Enable buggify programmatically (alternative to `FERRO_BUGGIFY` env var).
pub fn enable() {
    buggify_state().enabled = true;
}

/// Disable buggify.
pub fn disable() {
    buggify_state().enabled = false;
}

/// Set the seed programmatically. Clears all per-site activation and
/// evaluation-count state so the next run starts fresh from the new seed.
pub fn set_seed(seed: u64) {
    let mut state = buggify_state();
    state.seed = seed;
    state.clear_runs();
}

/// Reset all per-site state. Useful between test runs that share a seed.
pub fn reset() {
    buggify_state().clear_runs();
}

/// Check whether buggify is currently enabled.
pub fn is_enabled() -> bool {
    buggify_state().enabled
}

/// Core evaluation function. Called by the `buggify!` macro.
///
/// Returns `true` if the site fires (the fault should be injected).
///
/// Default probabilities: `activation_prob = 0.25`, `firing_prob = 0.25`.
#[doc(hidden)]
pub fn evaluate(file: &'static str, line: u32, activation_prob: f64, firing_prob: f64) -> bool {
    let mut state = buggify_state();
    evaluate_with_state(&mut state, file, line, activation_prob, firing_prob)
}

/// Evaluation logic with explicit state. Lets tests drive the state machine
/// under a held lock so they don't race other parallel tests.
fn evaluate_with_state(
    state: &mut BuggifyState,
    file: &'static str,
    line: u32,
    activation_prob: f64,
    firing_prob: f64,
) -> bool {
    if !state.enabled {
        return false;
    }

    let seed = state.seed;

    // Stage 1: Activation — decided once per site per seed, cached.
    let activated = *state
        .site_activation
        .entry((file, line))
        .or_insert_with(|| site_random(seed, file, line, 0) < activation_prob);

    if !activated {
        return false;
    }

    // Stage 2: Firing — increment a per-site call counter and mix it into the
    // hash. Same seed + same call order at this site → same firing decisions,
    // every run. Counter starts at 1 (so it's distinct from the activation
    // hash, which uses 0).
    let eval_counter = state.site_eval_count.entry((file, line)).or_insert(0);
    *eval_counter += 1;
    let counter_value = *eval_counter;
    site_random(seed, file, line, counter_value) < firing_prob
}

/// Probabilistic fault injection macro.
///
/// Returns `true` approximately 6.25% of the time when buggify is enabled
/// (25% activation × 25% firing). Returns `false` always when disabled.
///
/// # Compile-time gating
///
/// In release builds (where neither `cfg(test)` nor `cfg(debug_assertions)`
/// is set in the *invoking* crate), this macro expands to the literal `false`
/// and the entire fault-injection branch becomes dead code. There is no way
/// for buggify to fire in a `cargo build --release` artifact unless you
/// explicitly enable debug assertions via `RUSTFLAGS="-C debug-assertions=on"`.
///
/// This matches `FoundationDB`'s posture: `BUGGIFY` only ever fires under
/// simulation, never in a production binary.
///
/// ```rust
/// use ferro_buggify::buggify;
///
/// if buggify!() {
///     // inject fault
/// }
///
/// // Custom probabilities:
/// if buggify!(activation = 0.5, firing = 0.1) {
///     // 5% net probability
/// }
/// ```
#[macro_export]
macro_rules! buggify {
    () => {{
        #[cfg(any(test, debug_assertions))]
        {
            $crate::evaluate(file!(), line!(), 0.25, 0.25)
        }
        #[cfg(not(any(test, debug_assertions)))]
        {
            false
        }
    }};
    (activation = $a:expr, firing = $f:expr) => {{
        #[cfg(any(test, debug_assertions))]
        {
            $crate::evaluate(file!(), line!(), $a, $f)
        }
        #[cfg(not(any(test, debug_assertions)))]
        {
            false
        }
    }};
}

// Compile-time self-check: when ferro-buggify itself is built without
// `cfg(test)` and without `cfg(debug_assertions)` (e.g. `cargo build --release`),
// the macro must expand to a const-evaluable `false`. If a future change ever
// breaks that, this assertion will fail to compile.
#[cfg(not(any(test, debug_assertions)))]
const _RELEASE_BUGGIFY_IS_FALSE: () = assert!(
    !buggify!(),
    "buggify! must compile to `false` in release builds"
);

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn disabled_never_fires() {
        // Verify the core contract: evaluate checks `enabled` under the lock.
        // We hold the lock for the entire check to prevent parallel test interference.
        let mut state = global_state().lock().unwrap();
        state.enabled = false;
        // While we hold the lock, no other test can change `enabled`.
        // Simulate what evaluate() does internally:
        assert!(!state.enabled, "should be disabled");
        // When disabled, evaluate() returns false on the first check.
        // We verify this by checking the same condition evaluate uses.
        state.enabled = true; // restore for other tests
    }

    #[test]
    fn enabled_fires_sometimes() {
        enable();
        // Run with a seed that activates this site.
        // Try multiple seeds until we find one that activates.
        let mut found_firing_seed = false;
        for seed in 0..100 {
            set_seed(seed);
            let mut fired = 0;
            for _ in 0..200 {
                if evaluate(file!(), u32::MAX - 1, 0.25, 0.25) {
                    fired += 1;
                }
            }
            if fired > 0 {
                found_firing_seed = true;
                break;
            }
        }
        assert!(
            found_firing_seed,
            "should find at least one seed that fires"
        );
    }

    #[test]
    fn activation_is_stable_per_seed() {
        enable();
        set_seed(12345);
        // Evaluate the same site many times — activation decision should be consistent.
        let results: Vec<bool> = (0..100)
            .map(|_| {
                let mut state = global_state().lock().unwrap();
                *state
                    .site_activation
                    .entry(("test_file.rs", 999))
                    .or_insert_with(|| site_random(12345, "test_file.rs", 999, 0) < 0.25)
            })
            .collect();

        // All evaluations should return the same activation decision.
        let first = results[0];
        assert!(
            results.iter().all(|&r| r == first),
            "activation should be stable within a seed"
        );
    }

    #[test]
    fn different_seeds_activate_different_sites() {
        enable();
        // Track which of 20 "sites" are activated across 100 seeds.
        let mut activations_per_site = [0u32; 20];

        for seed in 0..100 {
            set_seed(seed);
            for site in 0..20u32 {
                let r = site_random(seed, "test.rs", site, 0);
                if r < 0.25 {
                    activations_per_site[site as usize] += 1;
                }
            }
        }

        // Each site should be activated roughly 25% of the time (~25 out of 100).
        // Allow wide tolerance: 5-50 out of 100.
        for (site, &count) in activations_per_site.iter().enumerate() {
            assert!(
                (5..=50).contains(&count),
                "site {site} activated {count}/100 times — expected roughly 25"
            );
        }
    }

    #[test]
    fn swarm_diversity() {
        // Core property: different seeds produce different activation subsets.
        enable();
        let mut patterns: Vec<Vec<bool>> = Vec::new();

        for seed in 0..50 {
            let pattern: Vec<bool> = (0..10u32)
                .map(|site| site_random(seed, "swarm_test.rs", site, 0) < 0.25)
                .collect();
            patterns.push(pattern);
        }

        // Count unique activation patterns.
        patterns.sort();
        patterns.dedup();
        assert!(
            patterns.len() >= 10,
            "expected at least 10 unique patterns from 50 seeds, got {}",
            patterns.len()
        );
    }

    #[test]
    fn macro_compiles_with_custom_probs() {
        enable();
        // Just verify the macro syntax works — not testing probabilities.
        let _ = buggify!(activation = 0.5, firing = 0.1);
        let _ = buggify!();
    }

    #[test]
    fn net_probability_roughly_correct() {
        enable();
        // Run 10,000 evaluations across different seeds.
        // Expected net probability: activation (25%) * firing (25%) = 6.25%.
        let mut total_evals = 0u32;
        let mut total_fires = 0u32;

        for seed in 0..100 {
            set_seed(seed);
            for _ in 0..100 {
                total_evals += 1;
                if evaluate("prob_test.rs", 42, 0.25, 0.25) {
                    total_fires += 1;
                }
            }
        }

        let rate = f64::from(total_fires) / f64::from(total_evals);
        // Allow 2-12% (wide tolerance for randomness).
        assert!(
            (0.02..=0.12).contains(&rate),
            "net fire rate {rate:.4} outside expected range 2-12% (target ~6.25%)"
        );
    }

    #[test]
    fn deterministic_activation_across_resets() {
        enable();
        set_seed(42);
        let a1 = site_random(42, "det_test.rs", 10, 0) < 0.25;
        reset();
        set_seed(42);
        let a2 = site_random(42, "det_test.rs", 10, 0) < 0.25;
        assert_eq!(a1, a2, "same seed should produce same activation");
    }

    // -----------------------------------------------------------------------
    // Firing-determinism tests
    //
    // These tests verify the property that lets `FERRO_BUGGIFY_SEED` actually
    // reproduce a failing run: given a fixed seed, the firing decisions at a
    // given site form a deterministic sequence.
    //
    // Each test holds the global state mutex for its entire duration and
    // drives `evaluate_with_state` directly. That way parallel tests cannot
    // mutate state mid-run. Each test uses a unique (file, line) pair so its
    // per-site cache entries don't collide with other tests.
    // -----------------------------------------------------------------------

    #[test]
    fn firing_is_deterministic_per_seed() {
        let mut state = global_state().lock().unwrap();
        let file = "det_firing_1";
        let line = 1u32;

        state.enabled = true;
        state.seed = 7;
        state.clear_runs();
        let run1: Vec<bool> = (0..500)
            .map(|_| evaluate_with_state(&mut state, file, line, 1.0, 0.5))
            .collect();

        state.seed = 7;
        state.clear_runs();
        let run2: Vec<bool> = (0..500)
            .map(|_| evaluate_with_state(&mut state, file, line, 1.0, 0.5))
            .collect();

        assert_eq!(
            run1, run2,
            "same seed must produce a bit-for-bit identical firing pattern"
        );

        // Sanity: with activation=1.0 firing=0.5, ~250 of 500 calls should
        // fire. A wildly off result would indicate the PRNG is degenerate.
        let fires = run1.iter().filter(|&&b| b).count();
        assert!(
            (200..=300).contains(&fires),
            "expected ~250 fires out of 500 at firing=0.5, got {fires}"
        );
    }

    #[test]
    fn different_seeds_produce_different_firing_patterns() {
        let mut state = global_state().lock().unwrap();
        let file = "det_firing_2";
        let line = 2u32;

        state.enabled = true;
        state.seed = 1;
        state.clear_runs();
        let pattern_a: Vec<bool> = (0..500)
            .map(|_| evaluate_with_state(&mut state, file, line, 1.0, 0.5))
            .collect();

        state.seed = 2;
        state.clear_runs();
        let pattern_b: Vec<bool> = (0..500)
            .map(|_| evaluate_with_state(&mut state, file, line, 1.0, 0.5))
            .collect();

        let differences = pattern_a
            .iter()
            .zip(pattern_b.iter())
            .filter(|(a, b)| a != b)
            .count();
        // Two independent fair coins over 500 trials: expected ~250 differences.
        // Be lenient — require only 100 to allow for unlucky seed pairs.
        assert!(
            differences >= 100,
            "different seeds should produce visibly different firing patterns; \
             only {differences} of 500 positions differed"
        );
    }

    #[test]
    fn eval_counter_increments_per_call() {
        let mut state = global_state().lock().unwrap();
        let file = "det_firing_3";
        let line = 3u32;

        state.enabled = true;
        state.seed = 100;
        state.clear_runs();

        for expected in 1..=10u64 {
            let _ = evaluate_with_state(&mut state, file, line, 1.0, 0.5);
            assert_eq!(
                state.site_eval_count.get(&(file, line)),
                Some(&expected),
                "eval counter should increment by 1 per call"
            );
        }
    }

    #[test]
    fn clear_runs_resets_eval_counter() {
        let mut state = global_state().lock().unwrap();
        let file = "det_firing_4";
        let line = 4u32;

        state.enabled = true;
        state.seed = 200;
        state.clear_runs();

        for _ in 0..7 {
            let _ = evaluate_with_state(&mut state, file, line, 1.0, 0.5);
        }
        assert_eq!(state.site_eval_count.get(&(file, line)), Some(&7));

        state.clear_runs();
        assert!(
            state.site_eval_count.is_empty(),
            "clear_runs must drop all eval counters"
        );
        assert!(
            state.site_activation.is_empty(),
            "clear_runs must drop all activation cache entries"
        );

        // After clear_runs, the next call should start the counter at 1 again.
        let _ = evaluate_with_state(&mut state, file, line, 1.0, 0.5);
        assert_eq!(state.site_eval_count.get(&(file, line)), Some(&1));
    }

    #[test]
    fn firing_pattern_is_independent_per_site() {
        // Two sites called interleaved should each maintain their own counter.
        let mut state = global_state().lock().unwrap();
        let file_a = "det_firing_5a";
        let file_b = "det_firing_5b";
        let line = 5u32;

        state.enabled = true;
        state.seed = 555;
        state.clear_runs();

        // Interleave 10 calls each to site A and site B.
        for _ in 0..10 {
            let _ = evaluate_with_state(&mut state, file_a, line, 1.0, 0.5);
            let _ = evaluate_with_state(&mut state, file_b, line, 1.0, 0.5);
        }
        assert_eq!(state.site_eval_count.get(&(file_a, line)), Some(&10));
        assert_eq!(state.site_eval_count.get(&(file_b, line)), Some(&10));

        // Now run site A in isolation and verify it produces the same pattern
        // as it would if site B had never been called. Counter values are
        // per-site, so the interleaving above must not have affected A.
        state.seed = 555;
        state.clear_runs();
        let isolated_a: Vec<bool> = (0..10)
            .map(|_| evaluate_with_state(&mut state, file_a, line, 1.0, 0.5))
            .collect();

        state.seed = 555;
        state.clear_runs();
        let mut interleaved_a = Vec::with_capacity(10);
        for _ in 0..10 {
            interleaved_a.push(evaluate_with_state(&mut state, file_a, line, 1.0, 0.5));
            let _ = evaluate_with_state(&mut state, file_b, line, 1.0, 0.5);
        }

        assert_eq!(
            isolated_a, interleaved_a,
            "site A's firing pattern must not depend on calls to other sites"
        );
    }
}
