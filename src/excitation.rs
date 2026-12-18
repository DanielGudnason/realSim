//! How energy enters the string: a triangular pluck, evaluated on the model's spatial grid.
//!
//! An excitation describes *how* energy is introduced. *When* it is introduced is decided by the simulation.
//! The excitation owns its profile and lends it to the model as a borrowed view.
//!
//! The pluck forces the string into a triangle with peak `A` at position `p`:
//!
//! ```text
//! I(x) = A · x / p              for 0 ≤ x ≤ p
//! I(x) = A · (L − x) / (L − p)  for p < x ≤ L
//! ```
//!
//! The pluck position does not have to lie on a grid point, so the largest sampled value can be smaller than
//! `A`. The pluck introduces no velocity.

use std::fmt;

use ndarray::{Array1, ArrayView1};

use crate::grid::SpatialGrid;

/// Plain data describing a pluck: its amplitude `A` and position `p`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PluckSpec {
    /// The pluck amplitude `A`, in metres. Any finite value; a negative value plucks downwards.
    pub amplitude_m: f64,
    /// The pluck position `p`, in metres from the first end. Must lie strictly inside the string.
    pub position_m: f64,
}

/// A triangular pluck evaluated on one grid. It owns its excitation profile `I_i = I(x_i)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Pluck {
    spec: PluckSpec,
    /// `I(x_i)` for every grid point, so its length is `grid.points()`.
    profile: Array1<f64>,
}

impl Pluck {
    /// Validates `spec` and evaluates `I(x_i)` at every point of `grid`.
    ///
    /// The profile is exactly 0 at both ends, and exactly `A` at a grid point that coincides with `p`.
    ///
    /// # Errors
    /// - [`PluckError::NonFiniteAmplitude`] unless `A` is finite.
    /// - [`PluckError::PositionOutsideString`] unless `p` is finite and `0 < p < L`.
    pub fn new(spec: PluckSpec, grid: &SpatialGrid) -> Result<Self, PluckError> {
        let PluckSpec {
            amplitude_m: amplitude,
            position_m: position,
        } = spec;
        let length = grid.length_m();
        if !amplitude.is_finite() {
            return Err(PluckError::NonFiniteAmplitude(amplitude));
        }
        // Written so that NaN fails; the infinities fail one of the two comparisons.
        if !(position > 0.0 && position < length) {
            return Err(PluckError::PositionOutsideString {
                position_m: position,
                length_m: length,
            });
        }
        // The order of operations matters. `x / p` is exactly 1 when x == p, so the peak is exactly `A`.
        // `x_0 = 0` and `x_(Nx−1) = L` exactly, so both ends are exactly zero.
        let profile = Array1::from_shape_fn(grid.points(), |i| {
            let x = grid.position_m(i);
            if x <= position {
                amplitude * (x / position)
            } else {
                amplitude * ((length - x) / (length - position))
            }
        });
        Ok(Self { spec, profile })
    }

    /// The validated amplitude and position.
    pub fn spec(&self) -> PluckSpec {
        self.spec
    }

    /// The excitation profile `I_i`, one value per grid point.
    pub fn profile(&self) -> ArrayView1<'_, f64> {
        self.profile.view()
    }
}

/// An invalid pluck parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum PluckError {
    /// The amplitude `A` is NaN or infinite.
    NonFiniteAmplitude(f64),
    /// The position `p` is not strictly inside the string.
    PositionOutsideString {
        /// The rejected position `p`, in metres.
        position_m: f64,
        /// The string length `L`, in metres.
        length_m: f64,
    },
}

impl fmt::Display for PluckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFiniteAmplitude(amplitude) => {
                write!(f, "pluck amplitude must be finite, got {amplitude} m")
            }
            Self::PositionOutsideString {
                position_m,
                length_m,
            } => write!(
                f,
                "pluck position must lie strictly inside the string (0, {length_m}) m, got {position_m} m"
            ),
        }
    }
}

impl std::error::Error for PluckError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::assert_close;

    fn reference_grid() -> SpatialGrid {
        SpatialGrid::new(0.6, 121).unwrap()
    }

    fn reference_spec() -> PluckSpec {
        PluckSpec {
            amplitude_m: 0.005,
            position_m: 0.18,
        }
    }

    #[test]
    fn profile_has_one_value_per_grid_point() {
        let pluck = Pluck::new(reference_spec(), &reference_grid()).unwrap();
        assert_eq!(pluck.profile().len(), 121);
        assert_eq!(pluck.spec(), reference_spec());
    }

    #[test]
    fn profile_is_zero_at_both_endpoints() {
        // Exact: x_0 = 0 and x_(Nx−1) = L exactly, so A·(0/p) and A·(0/(L−p)) are exact zeros.
        for amplitude in [0.005, -0.005] {
            let spec = PluckSpec {
                amplitude_m: amplitude,
                ..reference_spec()
            };
            let pluck = Pluck::new(spec, &reference_grid()).unwrap();
            let profile = pluck.profile();
            assert!(profile[0] == 0.0, "first point is {}", profile[0]);
            assert!(profile[120] == 0.0, "last point is {}", profile[120]);
        }
    }

    #[test]
    fn amplitude_is_reached_when_pluck_is_on_a_grid_point() {
        // p = 0.18 m = 36·Δx on the reference grid. x_36 = 36·(0.6/120) and the literal 0.18 can differ by a
        // few ULP, and I has slope A/p left of the peak and A/(L−p) right of it. The error is at most a few
        // ε·L/min(p, L−p) ≈ 4·2.2e-16·3.3 ≈ 3e-15 relative, so 1e-12 is generous. A one-point shift would
        // be off by Δx/p ≈ 2.8%.
        let pluck = Pluck::new(reference_spec(), &reference_grid()).unwrap();
        let profile = pluck.profile();
        assert_close(profile[36], 0.005, 0.0, 1e-12);
        let max = profile.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        assert_close(max, 0.005, 0.0, 1e-12);
    }

    #[test]
    fn pluck_between_grid_points_matches_hand_computed_profile() {
        // L = 1, Nx = 5 (Δx = 0.25), p = 0.3, A = 1. By hand:
        //   x = 0.25 ≤ p: 0.25/0.3;  x = 0.5: (1 − 0.5)/(1 − 0.3) = 0.5/0.7;  x = 0.75: 0.25/0.7.
        // Each value takes at most two roundings, so relative 1e-14 is ample.
        let grid = SpatialGrid::new(1.0, 5).unwrap();
        let spec = PluckSpec {
            amplitude_m: 1.0,
            position_m: 0.3,
        };
        let pluck = Pluck::new(spec, &grid).unwrap();
        let expected = [0.0, 0.25 / 0.3, 0.5 / 0.7, 0.25 / 0.7, 0.0];
        assert_eq!(pluck.profile().len(), expected.len());
        for (&actual, &expected) in pluck.profile().iter().zip(&expected) {
            assert_close(actual, expected, 0.0, 1e-14);
        }
        let max = pluck
            .profile()
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(
            max < 1.0,
            "the peak lies between grid points, so no sample reaches A; max = {max}"
        );
    }

    #[test]
    fn rejects_pluck_position_outside_open_interval() {
        let grid = reference_grid();
        for position in [
            0.0,
            0.6,
            -0.1,
            0.7,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            let spec = PluckSpec {
                position_m: position,
                ..reference_spec()
            };
            let err = Pluck::new(spec, &grid).unwrap_err();
            assert!(
                matches!(
                    err,
                    PluckError::PositionOutsideString { position_m, length_m }
                        if position_m.to_bits() == position.to_bits() && length_m.to_bits() == 0.6_f64.to_bits()
                ),
                "position {position}: got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_non_finite_amplitude() {
        let grid = reference_grid();
        for amplitude in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let spec = PluckSpec {
                amplitude_m: amplitude,
                ..reference_spec()
            };
            let err = Pluck::new(spec, &grid).unwrap_err();
            assert!(
                matches!(err, PluckError::NonFiniteAmplitude(a) if a.to_bits() == amplitude.to_bits()),
                "amplitude {amplitude}: got {err:?}"
            );
        }
    }

    #[test]
    fn accepts_zero_amplitude() {
        // The spec only requires A to be finite, so a silent pluck is valid.
        let spec = PluckSpec {
            amplitude_m: 0.0,
            ..reference_spec()
        };
        let pluck = Pluck::new(spec, &reference_grid()).unwrap();
        assert!(pluck.profile().iter().all(|&v| v == 0.0));
    }
}
