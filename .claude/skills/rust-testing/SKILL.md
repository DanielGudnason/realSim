---
name: rust-testing
description: Designs and writes maintainable, behavior-focused Rust tests. Covers unit, integration and doc tests; tolerance-based assertions for floating-point, numerical and simulation code; property-based tests with proptest; snapshot tests; and concurrency verification with loom, shuttle, Miri, ThreadSanitizer and compile-time Send/Sync checks. Use when adding, fixing or reviewing tests, writing a regression test for a bug, deciding how to test a Rust module, testing numerical, physics or audio code, testing threaded or async code, chasing flaky tests, or measuring coverage, and after implementing any Rust feature that lacks tests.
argument-hint: "[module, file or behavior to test]"
allowed-tools:
  - Bash(cargo test:*)
  - Bash(cargo nextest:*)
  - Bash(cargo check:*)
  - Bash(cargo clippy:*)
  - Bash(cargo insta:*)
---

# Rust testing

A good test suite catches real regressions, explains each failure in one
glance, and survives refactoring. Tests are code that gets maintained, so they
get the same quality bar as production code.

In this repository much of the code is numerical simulation and audio. Many
expected values are floats, and many important properties are physical laws
rather than single input/output pairs. The numerical and property-based
sections matter here.

## Workflow

```
- [ ] 1. State the contract: what the unit promises, including errors and invariants
- [ ] 2. List the behaviors to test: normal cases, edges, error paths, invariants
- [ ] 3. Pick a technique per behavior (table below)
- [ ] 4. Write the tests and watch each one fail for the right reason
- [ ] 5. Run the suite, then clippy --all-targets
- [ ] 6. Check the result against "Test quality checklist"
```

**1–2. Contract first.** Read the spec in `docs/specs/` and the item's docs. Ask
what a caller relies on: outputs, errors, invariants, side effects. Test that,
not the current implementation. List edge cases explicitly: empty, one
element, zero, negative, maximum, NaN and infinity, boundaries such as the
string's ends or position 0 and 1, and invalid configuration.

**4. A test that can't fail proves nothing.** When fixing a bug, write the
regression test first and see it fail. When testing existing code, break the
code or the expected value briefly and confirm the test catches it. Never
compute the expected value by calling the code under test or re-running its
formula; that is a tautology. Expected values come from an independent
source: a hand calculation, an analytic solution, the spec, or a simpler
reference implementation.

## Choosing a technique

| What you are testing | Technique |
|---|---|
| A function with specific known cases | example-based unit test |
| Invariants over a large input space (round trips, bounds, conservation, symmetry) | property test with `proptest` |
| A numerical method | analytic solution, convergence order, conservation laws, with justified tolerances |
| A large structured output (reports, rendered buffers, complex state) | snapshot test with `insta`, using rounded or summarised values |
| The public API as a user sees it | integration test in `tests/` |
| Examples in documentation | doctests |
| A lock, atomic or channel protocol | `loom` (exhaustive) or `shuttle` (randomised) model |
| Unsafe code, or data races in it | Miri |
| Whether a type is `Send`/`Sync`, or that misuse doesn't compile | compile-time assertion or `compile_fail` doctest |
| Performance | criterion benchmark (a benchmark, not a test) |

Before adding a dev-dependency (`proptest`, `insta`, `loom`, `approx`), check
`Cargo.toml`. If it is missing, tell the user what you are adding and why.

## Organization

- **Unit tests** go in `#[cfg(test)] mod tests { use super::*; … }` at the
  bottom of the file. They can reach private items, but prefer the module's
  public interface so refactors don't break them.
- **Integration tests** go in `tests/*.rs`. Each file is compiled as its own
  crate and can use only the public API. Share helpers through
  `tests/common/mod.rs`. Integration tests need a library target, so a
  binary-only crate should move its logic into `src/lib.rs` (the
  rust-implementation skill covers this).
- **Doctests** are examples on public items. They are compiled and run, so
  they never go stale. Use `no_run` for examples with side effects, and
  `compile_fail` to show that misuse is rejected.
- **Shared fixtures** go in a `#[cfg(test)]` helper module, or behind a
  `test-util` cargo feature if other crates need them.

## Writing good tests

- **Name the behavior and the condition**:
  `rejects_pluck_position_outside_string`,
  `energy_never_increases_with_damping`, `fixed_ends_stay_at_zero`. Group
  tests in modules named after the unit under test.
- **Arrange, act, assert, one behavior per test.** Several asserts are fine if
  they check one behavior.
- **Assert outcomes, not mechanics.** Check returned values, returned errors
  and observable state. Asserting on private fields, internal call counts or
  `Debug` strings couples the test to the implementation.
- **Match error variants, not messages**:
  `assert!(matches!(err, ParamError::TooFewPoints(2)))`. On Rust 1.96 and
  later, `assert_matches!` gives better failure output; import it with
  `use std::assert_matches;`.
- Use **`#[should_panic(expected = "…")]`** only for panics that are
  documented. For everything else, test the `Result`.
- **Return `Result<(), Box<dyn std::error::Error>>`** from tests that need `?`
  during setup.
- **Never compare computed floats with `==`.** Use a tolerance with an
  absolute and a relative part, chosen from the math (discretisation error,
  accumulated rounding), and write down why in a comment. Exact equality is
  correct only for values that must be bit-identical, such as a fixed boundary
  that is assigned `0.0`, or determinism checks. A helper and the patterns are
  in [references/numerical-and-property.md](references/numerical-and-property.md).
- **Keep tests deterministic.**
  - Fix random seeds.
  - Don't depend on wall-clock time or `sleep`.
  - Use `tempfile` directories, never fixed paths.
  - Never touch the global environment or current directory. Tests run in
    parallel threads, which is why `env::set_var` is `unsafe` in edition 2024.
- **Build fixtures with helpers and defaults**, so each test states only what
  matters to it: `StringSpec { points: 3, ..test_spec() }`.
- **Keep tests fast.** Unit tests take milliseconds. Simulation tests use small
  grids and few steps. Mark slow tests `#[ignore = "reason"]` and run them with
  `cargo test -- --ignored`.
- **Every bug fix gets a regression test** named after the behavior that was
  broken.

## Property-based testing

Use `proptest` when a property should hold for every input in a domain:

- round trips: encode then decode
- invariants: output is bounded, ends stay fixed, length is preserved
- oracles: an optimised implementation matches a naive one
- metamorphic relations: scaling the excitation by k scales the output by k,
  for linear models
- idempotence

Generate valid inputs with strategies instead of filtering with
`prop_assume!`, which wastes cases. Commit the `proptest-regressions/` files,
because they replay past failures. See
[references/numerical-and-property.md](references/numerical-and-property.md).

## Numerical and simulation code

Example-based tests catch little here. A wrong stencil coefficient still
produces plausible-looking numbers. Test what the physics and the numerical
method guarantee:

- **Analytic solutions.** Compare against a closed form, such as a single
  standing-wave mode with a known frequency.
- **Conservation and dissipation.** Without damping, discrete energy is
  conserved within a tolerance. With damping, it never increases.
- **Symmetry and linearity.** Symmetric initial conditions stay symmetric.
  Doubling the excitation doubles the output.
- **Boundary conditions.** Fixed ends remain exactly zero at every step.
- **Convergence order.** Refining the grid shrinks the error at the
  theoretical rate. This catches subtle discretisation bugs that every other
  test misses.
- **Stability.** Parameters beyond the stability limit (for example, a Courant
  number above 1) are rejected at construction. Parameters at the limit stay
  bounded over many steps.
- **Audio output.** Conversion clamps instead of wrapping, NaN never reaches
  the output, and the sample count matches duration × sample rate.

## Concurrency testing

A passing stress test only shows that the interleavings that happened to run
were fine. Concurrency bugs live in rare interleavings, so add layers that
search for them:

1. **Test the logic single-threaded.** Design the code so the concurrency
   layer is thin (see rust-implementation), and test everything else as
   ordinary sequential code.
2. **Check types at compile time.** Assert that types meant to cross threads
   are `Send`/`Sync`, so a later change that breaks this fails the build.
3. **Model-check synchronisation protocols.** `loom` explores every
   interleaving of a small scenario (2–3 threads, a few operations). `shuttle`
   samples schedules randomly and scales to bigger tests.
4. **Run unsafe code under Miri**: `cargo +nightly miri test`, with
   `MIRIFLAGS="-Zmiri-many-seeds"` for concurrent code. Miri detects undefined
   behavior and data races.
5. **Use ThreadSanitizer** (nightly) for whole binaries, FFI, or code that
   loom can't model.
6. **Bound real-thread integration tests.** Use `recv_timeout`,
   `join`-with-deadline helpers or nextest's `slow-timeout`, so a deadlock fails
   the test instead of hanging CI. Synchronise with `Barrier` or channels,
   never `sleep`.

A flaky test is a bug, either in the code or in the test. Find the race. Don't
add sleeps or retries. Setups and full examples are in
[references/concurrency-testing.md](references/concurrency-testing.md).

## Running tests

- `cargo test` runs unit, integration and doc tests. Use
  `cargo test <filter> -- --nocapture` to see output from one test.
- If cargo-nextest is installed, `cargo nextest run` gives process-per-test
  isolation, timeouts and flake detection. Doctests still need
  `cargo test --doc`.
- Coverage with `cargo llvm-cov`, if installed, shows untested branches. Use
  it to find gaps, not as a number to hit.
- Mutation testing with `cargo mutants`, if installed, finds code that tests
  execute but never check.
- Ask the user before installing any tool or nightly toolchain.

## Test quality checklist

```
- [ ] Each test name states a behavior and condition; a failure message points at the cause
- [ ] Expected values come from an independent source, not the implementation
- [ ] Edge cases and error paths are covered, not just the happy path
- [ ] Floats are compared with a justified tolerance; no == on computed floats
- [ ] Deterministic: no sleeps, wall-clock time, unseeded randomness, shared global state or fixed paths
- [ ] Each new test was seen to fail when the behavior is broken
- [ ] Concurrent code: logic tested sequentially; protocol model-checked; real-thread tests have timeouts
- [ ] Tests are readable without the implementation open; helpers remove repetition
- [ ] cargo test and cargo clippy --all-targets pass
```

## Reference files

- [references/numerical-and-property.md](references/numerical-and-property.md):
  float tolerance helper, proptest setup and strategies, conservation,
  convergence and stability test patterns, and insta snapshots.
- [references/concurrency-testing.md](references/concurrency-testing.md):
  compile-time Send/Sync checks, loom and shuttle setups with examples, Miri
  and ThreadSanitizer commands, timeout patterns, and async test control.
