//! Integration tests demonstrating buggify in realistic scenarios.
//!
//! These tests prove buggify works end-to-end: place a site in real code,
//! enable buggify, run the code many times, verify the system handles
//! both the normal and faulted paths correctly.

#![allow(clippy::unwrap_used)]

use ferro_buggify::{buggify, enable, set_seed};

// ---------------------------------------------------------------------------
// Example 1: A fallible network read that sometimes fails
// ---------------------------------------------------------------------------

fn read_price_feed() -> Result<f64, String> {
    if buggify!() {
        return Err("connection reset".into());
    }
    Ok(68000.0)
}

/// A consumer that retries on failure — should always eventually get a price.
fn get_price_with_retry(max_retries: usize) -> Option<f64> {
    for _ in 0..max_retries {
        if let Ok(price) = read_price_feed() {
            return Some(price);
        }
    }
    None
}

#[test]
fn retry_logic_survives_buggified_reads() {
    enable();

    // Run across many seeds. For each seed, the retry loop should eventually succeed
    // because buggify only fires ~6.25% of the time, and we allow 20 retries.
    let mut successes = 0;
    let mut failures = 0;

    for seed in 0..100 {
        set_seed(seed);
        match get_price_with_retry(20) {
            Some(price) => {
                assert!((price - 68000.0).abs() < 0.01);
                successes += 1;
            }
            None => failures += 1,
        }
    }

    assert!(
        successes >= 95,
        "retry logic should succeed almost always with 20 retries, got {successes}/100"
    );
    // It's OK if a few seeds have the site activated AND fire 20 times in a row,
    // but that's astronomically unlikely.
    assert!(
        failures <= 5,
        "too many failures: {failures}/100 — retry logic may be broken"
    );
}

// ---------------------------------------------------------------------------
// Example 2: A pipeline where buggify corrupts intermediate results
// ---------------------------------------------------------------------------

struct PriceRecord {
    value: f64,
    timestamp: u64,
}

fn parse_price(raw: &str) -> Result<PriceRecord, String> {
    // Buggify: sometimes return a garbage timestamp
    let timestamp = if buggify!(activation = 0.5, firing = 0.3) {
        0 // bad timestamp
    } else {
        1_774_000_000_000
    };

    let value: f64 = raw
        .parse()
        .map_err(|e: std::num::ParseFloatError| e.to_string())?;
    Ok(PriceRecord { value, timestamp })
}

fn validate_record(record: &PriceRecord) -> bool {
    record.value > 0.0 && record.timestamp > 0
}

#[test]
fn validation_catches_buggified_timestamps() {
    enable();

    let mut valid_count = 0;
    let mut invalid_count = 0;

    for seed in 0..200 {
        set_seed(seed);
        let record = parse_price("68000.0").unwrap();
        if validate_record(&record) {
            valid_count += 1;
        } else {
            // Buggify injected a bad timestamp — validation caught it.
            assert_eq!(record.timestamp, 0);
            invalid_count += 1;
        }
    }

    // With 50% activation * 30% firing = 15% net probability,
    // we expect roughly 30 invalid out of 200.
    assert!(
        invalid_count > 5,
        "buggify should inject some bad timestamps, got {invalid_count}/200 invalid"
    );
    assert!(
        valid_count > 100,
        "most records should still be valid, got {valid_count}/200 valid"
    );
}

// ---------------------------------------------------------------------------
// Example 3: Accumulator that must handle partial failures
// ---------------------------------------------------------------------------

struct Accumulator {
    sum: f64,
    count: u32,
    errors: u32,
}

impl Accumulator {
    fn new() -> Self {
        Self {
            sum: 0.0,
            count: 0,
            errors: 0,
        }
    }

    fn add(&mut self, value: f64) {
        if buggify!(activation = 0.3, firing = 0.5) {
            // Simulate a write failure — increment error counter but don't corrupt sum.
            self.errors += 1;
            return;
        }
        self.sum += value;
        self.count += 1;
    }

    fn average(&self) -> Option<f64> {
        if self.count == 0 {
            return None;
        }
        Some(self.sum / f64::from(self.count))
    }
}

#[test]
fn accumulator_invariant_holds_under_buggify() {
    enable();

    for seed in 0..100 {
        set_seed(seed);
        let mut acc = Accumulator::new();

        for i in 0..50 {
            acc.add(100.0 + f64::from(i));
        }

        // Invariant: count + errors == total attempted adds
        assert_eq!(
            acc.count + acc.errors,
            50,
            "seed {seed}: count ({}) + errors ({}) should equal 50",
            acc.count,
            acc.errors
        );

        // Invariant: if we got any successful adds, average should be reasonable
        if let Some(avg) = acc.average() {
            assert!(
                (50.0..=200.0).contains(&avg),
                "seed {seed}: average {avg} out of reasonable range"
            );
        }

        // Invariant: sum should never be negative (all inputs are positive)
        assert!(acc.sum >= 0.0, "seed {seed}: sum should never be negative");
    }
}

// ---------------------------------------------------------------------------
// Example 4: Swarm diversity — different seeds exercise different fault combos
// ---------------------------------------------------------------------------

#[test]
fn swarm_testing_explores_different_fault_combinations() {
    enable();

    // Three independent buggify sites. Track which combinations fire per seed.
    let mut combos_seen: std::collections::HashSet<(bool, bool, bool)> =
        std::collections::HashSet::new();

    for seed in 0..200 {
        set_seed(seed);

        let site_a = buggify!(activation = 0.4, firing = 1.0);
        let site_b = buggify!(activation = 0.4, firing = 1.0);
        let site_c = buggify!(activation = 0.4, firing = 1.0);

        combos_seen.insert((site_a, site_b, site_c));
    }

    // With 3 binary sites, there are 8 possible combinations.
    // With 40% activation and 200 seeds, we should see most of them.
    assert!(
        combos_seen.len() >= 5,
        "expected at least 5 unique fault combinations from 200 seeds, got {}",
        combos_seen.len()
    );
}
