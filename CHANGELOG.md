# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] - 2026-04-06

### Added

- Initial release.
- `buggify!()` macro with two-stage activation/firing model (default 25% × 25%).
- `buggify!(activation = .., firing = ..)` form for custom probabilities.
- `enable()` / `disable()` / `set_seed()` / `reset()` / `is_enabled()` API.
- `FERRO_BUGGIFY` and `FERRO_BUGGIFY_SEED` environment variables.
- Compile-time release-build gating: in crates without `cfg(test)` or
  `cfg(debug_assertions)` set, the macro expands to the literal `false` and
  the fault branch is dead code. A `const _` self-check enforces this.
- Integration tests demonstrating retry loops, validation paths, accumulator
  invariants, and swarm diversity.
