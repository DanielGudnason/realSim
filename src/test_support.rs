//! Helpers shared by the unit tests.

/// Asserts `|actual − expected| ≤ abs_tol + rel_tol·|expected|`.
///
/// `abs_tol` handles values near zero, and `rel_tol` scales with the magnitude. Each caller states in a
/// comment where its tolerance comes from.
///
/// # Panics
/// When the values differ by more than the tolerance, or either is NaN.
#[track_caller]
pub(crate) fn assert_close(actual: f64, expected: f64, abs_tol: f64, rel_tol: f64) {
    let diff = (actual - expected).abs();
    let tol = abs_tol + rel_tol * expected.abs();
    assert!(
        diff <= tol,
        "expected {expected}, got {actual}: |diff| = {diff:e} > tol = {tol:e}"
    );
}
