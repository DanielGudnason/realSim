# Numerical and property-based testing

Blocks marked `rust` compile and pass as written. They use a small toy solver,
defined in section 2, so the examples are concrete. Adapt the patterns to the
real types in the crate.

## Contents

1. [Comparing floats](#1-comparing-floats)
2. [Toy solver used by the examples](#2-toy-solver-used-by-the-examples)
3. [Conservation and dissipation tests](#3-conservation-and-dissipation-tests)
4. [Convergence-order tests](#4-convergence-order-tests)
5. [Stability, boundaries, determinism](#5-stability-boundaries-determinism)
6. [Property-based tests with proptest](#6-property-based-tests-with-proptest)
7. [Snapshot and golden-file tests](#7-snapshot-and-golden-file-tests)

## 1. Comparing floats

```rust
/// Asserts `|actual - expected| <= abs_tol + rel_tol * |expected|`.
/// `abs_tol` handles values near zero; `rel_tol` scales with magnitude.
///
/// # Panics
/// When the values differ by more than the tolerance, or either is NaN.
#[track_caller]
pub fn assert_close(actual: f64, expected: f64, abs_tol: f64, rel_tol: f64) {
    let diff = (actual - expected).abs();
    let tol = abs_tol + rel_tol * expected.abs();
    assert!(diff <= tol, "expected {expected}, got {actual}: |diff| = {diff:e} > tol = {tol:e}");
}

/// Element-wise version that reports the first index that differs.
///
/// # Panics
/// On a length mismatch or the first element outside the tolerance.
#[track_caller]
pub fn assert_all_close(actual: &[f64], expected: &[f64], abs_tol: f64, rel_tol: f64) {
    assert_eq!(actual.len(), expected.len(), "length mismatch");
    for (i, (&a, &e)) in actual.iter().zip(expected).enumerate() {
        let tol = abs_tol + rel_tol * e.abs();
        assert!((a - e).abs() <= tol, "index {i}: expected {e}, got {a} (tol {tol:e})");
    }
}
```

`#[track_caller]` makes a failure report the test's line, not the helper's. If
the crate already uses `approx`, `assert_relative_eq!(a, b, epsilon = …,
max_relative = …)` does the same job.

**Choosing a tolerance.** Derive it from the computation and write the
derivation in a comment next to the assertion:

| Source of error | Typical tolerance |
|---|---|
| A few arithmetic operations | relative 1e-14 to 1e-12 (a few ULPs per operation) |
| Accumulation over N steps | grows like N·ε in the worst case (ε ≈ 2.2e-16), √N·ε typically |
| Discretisation versus an analytic solution | the method's error O(dxᵖ) times a constant; better, test the convergence order (section 4) |
| Exact invariants (fixed boundaries, determinism) | exact equality is correct |

A tolerance found by loosening it until the test passes is a test that
doesn't know what it checks.

## 2. Toy solver used by the examples

This is a damped 1-D wave equation stepped with an explicit leapfrog scheme
and fixed ends, as in a simple plucked-string model.
`courant_sq = (c·dt/dx)²` and `damping = γ·dt/2`.

```rust
pub fn step(prev: &[f64], curr: &[f64], next: &mut [f64], courant_sq: f64, damping: f64) {
    let n = curr.len();
    next[0] = 0.0;
    next[n - 1] = 0.0;
    for i in 1..n - 1 {
        let laplacian = curr[i + 1] - 2.0 * curr[i] + curr[i - 1];
        next[i] = (2.0 * curr[i] - (1.0 - damping) * prev[i] + courant_sq * laplacian) / (1.0 + damping);
    }
}

/// Advances the three time levels without copying: prev <- curr <- next.
pub fn rotate(prev: &mut Vec<f64>, curr: &mut Vec<f64>, next: &mut Vec<f64>) {
    std::mem::swap(prev, curr);
    std::mem::swap(curr, next);
}

/// Triangular pluck profile over `points` grid points, peak `amplitude` at relative `position`.
#[must_use]
pub fn pluck_profile(points: usize, position: f64, amplitude: f64) -> Vec<f64> {
    let last = points - 1;
    (0..points)
        .map(|i| {
            if i == 0 || i == last {
                return 0.0;
            }
            #[expect(clippy::cast_precision_loss, reason = "grid sizes are far below 2^52")]
            let x = i as f64 / last as f64;
            if x <= position { amplitude * x / position } else { amplitude * (1.0 - x) / (1.0 - position) }
        })
        .collect()
}

/// Discrete energy between two time levels, up to a constant factor. For this
/// scheme it is exactly conserved without damping and never increases with
/// damping, as long as `courant_sq <= 1`.
#[must_use]
pub fn energy(curr: &[f64], next: &[f64], courant_sq: f64) -> f64 {
    let kinetic: f64 = curr.iter().zip(next).map(|(a, b)| (b - a).powi(2)).sum();
    let potential: f64 = curr
        .windows(2)
        .zip(next.windows(2))
        .map(|(a, b)| (a[1] - a[0]) * (b[1] - b[0]))
        .sum();
    kinetic + courant_sq * potential
}
```

## 3. Conservation and dissipation tests

Compare against an *exact* invariant of the discrete scheme where one exists.
Then the tolerance only needs to cover rounding, and the test catches tiny
coefficient errors that "looks like a wave" checks would miss.

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn plucked(points: usize) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
        let u0 = pluck_profile(points, 0.3, 1e-3);
        (u0.clone(), u0, vec![0.0; points]) // zero initial velocity: prev == curr
    }

    #[test]
    fn energy_is_conserved_without_damping() {
        let courant_sq = 0.81;
        let (mut prev, mut curr, mut next) = plucked(101);
        let e0 = energy(&prev, &curr, courant_sq);
        for _ in 0..2_000 {
            step(&prev, &curr, &mut next, courant_sq, 0.0);
            rotate(&mut prev, &mut curr, &mut next);
            // An exact invariant of the scheme: only rounding error accumulates,
            // roughly steps * eps relative, so 1e-10 leaves a wide margin.
            assert_close(energy(&prev, &curr, courant_sq), e0, 0.0, 1e-10);
        }
    }

    #[test]
    fn energy_never_increases_with_damping() {
        let courant_sq = 0.81;
        let (mut prev, mut curr, mut next) = plucked(101);
        let e0 = energy(&prev, &curr, courant_sq);
        let mut e_prev = e0;
        for _ in 0..2_000 {
            step(&prev, &curr, &mut next, courant_sq, 1e-3);
            rotate(&mut prev, &mut curr, &mut next);
            let e = energy(&prev, &curr, courant_sq);
            assert!(e <= e_prev + 1e-12 * e0, "energy grew from {e_prev:e} to {e:e}");
            e_prev = e;
        }
        assert!(e_prev < 0.5 * e0, "damping should remove most of the energy, kept {e_prev:e} of {e0:e}");
    }
}
```

## 4. Convergence-order tests

Refine the grid and check that the error shrinks at the method's theoretical
rate. Leapfrog is second order, so halving `dx` at a fixed Courant number
should divide the error by about 4. A wrong stencil usually still converges,
but at the wrong order, or not to the right answer.

Avoid special cases that hide errors. In 1-D, a Courant number of exactly 1
makes this scheme exact, so test at 0.5.

```rust
use std::f64::consts::PI;

/// Max error at t = 0.5 against the analytic first mode u = sin(πx)·cos(πt),
/// on a unit string with unit wave speed.
fn max_error(intervals: u32) -> f64 {
    let courant = 0.5;
    let dx = 1.0 / f64::from(intervals);
    let dt = courant * dx;
    let exact = |x: f64, t: f64| (PI * x).sin() * (PI * t).cos();
    let xs: Vec<f64> = (0..=intervals).map(|i| f64::from(i) * dx).collect();
    let mut prev: Vec<f64> = xs.iter().map(|&x| exact(x, -dt)).collect();
    let mut curr: Vec<f64> = xs.iter().map(|&x| exact(x, 0.0)).collect();
    let mut next = vec![0.0; xs.len()];
    // dt = 0.5 / intervals, so `intervals` steps land exactly on t = 0.5.
    for _ in 0..intervals {
        step(&prev, &curr, &mut next, courant * courant, 0.0);
        rotate(&mut prev, &mut curr, &mut next);
    }
    xs.iter().zip(&curr).map(|(&x, &u)| (u - exact(x, 0.5)).abs()).fold(0.0, f64::max)
}

#[test]
fn converges_at_second_order() {
    let errors: Vec<f64> = [40, 80, 160].into_iter().map(max_error).collect();
    for pair in errors.windows(2) {
        let order = (pair[0] / pair[1]).log2();
        assert!((1.8..=2.2).contains(&order), "observed order {order:.3}; errors {errors:?}");
    }
}
```

## 5. Stability, boundaries, determinism

- **Stability.** Construction rejects parameters beyond the limit. Test both
  sides: just above the limit returns the error variant, and exactly at it
  runs many steps with a bounded maximum amplitude.
- **Boundaries.** Assert that fixed ends equal `0.0` exactly after every step.
  This is an exact invariant, so `==` is right here.
- **Determinism.** Run the same configuration twice, and with different thread
  counts if the code is parallel, then compare with bit equality:
  `assert_eq!(a.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), …)`.
- **NaN containment.** Feed the boundary of the valid range and assert that
  the output contains no NaN or infinity:
  `assert!(out.iter().all(|x| x.is_finite()))`.

## 6. Property-based tests with proptest

Add `proptest` as a dev-dependency, after checking `Cargo.toml` and telling
the user. Properties state what holds for *every* valid input. When one fails,
proptest shrinks the input to a minimal counterexample and records it in
`proptest-regressions/`. Commit that directory so the case is replayed forever.

```rust
use proptest::prelude::*;

/// Valid pluck positions: strictly inside the string, away from the singular ends.
fn position() -> impl Strategy<Value = f64> {
    0.01f64..0.99
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn pluck_profile_is_pinned_and_bounded(pos in position(), amp in -1.0f64..1.0, points in 3usize..400) {
        let u = pluck_profile(points, pos, amp);
        prop_assert_eq!(u.len(), points);
        prop_assert!(u[0] == 0.0 && u[points - 1] == 0.0, "ends must be exactly zero");
        prop_assert!(u.iter().all(|x| x.abs() <= amp.abs() * (1.0 + 1e-12)));
    }

    #[test]
    fn pluck_profile_is_linear_in_amplitude(pos in position(), amp in -1.0f64..1.0, k in -4.0f64..4.0) {
        let scaled = pluck_profile(64, pos, amp * k);
        let expected: Vec<f64> = pluck_profile(64, pos, amp).iter().map(|x| x * k).collect();
        for (a, e) in scaled.iter().zip(&expected) {
            prop_assert!((a - e).abs() <= 1e-12 * (1.0 + e.abs()), "{a} vs {e}");
        }
    }
}
```

**Kinds of property**, roughly in the order they pay off:

- **Invariants**: bounds, exact boundary values, length, sign, finiteness.
- **Oracles**: an optimised or parallel implementation equals a simple
  sequential one.
- **Metamorphic relations**: linearity, symmetry (mirroring the pluck position
  mirrors the profile), translation or scaling laws.
- **Round trips**: write then read back a WAV, serialise then deserialise.
- **Error contracts**: every input outside the valid domain returns `Err` and
  never panics.

**Strategy tips:**

- Generate the valid domain directly: ranges, `prop::collection::vec(strategy,
  1..256)`, `prop_oneof!`, `prop_compose!` for structs. Heavy `prop_assume!`
  filtering wastes cases and can make proptest give up.
- `any::<f64>()` generates only finite values. To exercise rejection paths,
  use `prop::num::f64::ANY`, which adds infinities and NaN, or mix in explicit
  values: `prop_oneof![Just(f64::NAN), Just(f64::INFINITY), 0.01f64..0.99]`.
- Keep each case fast. Raise `with_cases` for cheap properties, and lower it
  for ones that run a simulation.

## 7. Snapshot and golden-file tests

**insta** fits large structured outputs where writing every expected value by
hand is impractical, such as summaries, rendered tables, or the first N
samples of a run. Round floats first, so platform-level rounding differences
don't cause churn:

```rust
#[test]
fn first_samples_snapshot() {
    let u = pluck_profile(11, 0.3, 1.0);
    let rounded: Vec<String> = u.iter().map(|x| format!("{x:.6}")).collect();
    insta::assert_debug_snapshot!(rounded);
}
```

The first run writes a `.snap.new` file and fails. Review it with
`cargo insta review` (needs `cargo-insta`), or inspect the file and rename it
to `.snap`. Commit snapshots, and review snapshot changes in diffs as
carefully as code changes. Accepting a changed snapshot without understanding
the change defeats the test.

**Golden files** fit binary or large numeric outputs, such as a short rendered
WAV. Store a small reference file under `tests/data/`, compare with a
tolerance (not byte equality) for float-derived data, and regenerate only
deliberately, through an explicit opt-in such as an environment variable
checked by the test. Then a refactor can't silently "update" the reference.
