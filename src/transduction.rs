//! Transduction: turning the string's borrowed displacement fields into audio samples.
//!
//! A transducer models a pickup at one point of the string. It reads three consecutive displacement fields
//! through [`TimeLevels`] and reduces them to one scalar sample. It holds no state of its own beyond its
//! configuration, and it only gets shared borrows of the fields, so any number of transducers can observe the
//! same simulation without changing it.
//!
//! The pickup position `x_p` is mapped to the nearest grid point, `i_p = round(x_p/Δx)`.

use std::fmt;

use crate::grid::SpatialGrid;
use crate::model::TimeLevels;

/// The physical quantity a pickup reads from the string.
///
/// Deliberately not `#[non_exhaustive]`: when a quantity is added, exhaustive matches on it should stop
/// compiling until they handle it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Quantity {
    /// The displacement `u`, as an idealized displacement pickup measures it.
    Displacement,
    /// The velocity `∂u/∂t`, as an idealized magnetic pickup measures it.
    Velocity,
    /// The acceleration `∂²u/∂t²`.
    Acceleration,
}

impl Quantity {
    /// Every quantity, in declaration order.
    pub const ALL: [Self; 3] = [Self::Displacement, Self::Velocity, Self::Acceleration];

    /// The lowercase name: `"displacement"`, `"velocity"` or `"acceleration"`. Also used as the output file
    /// stem.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Displacement => "displacement",
            Self::Velocity => "velocity",
            Self::Acceleration => "acceleration",
        }
    }
}

impl fmt::Display for Quantity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Plain data for one pickup: which quantity it reads, its sensitivity `K` and its position `x_p`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransducerSpec {
    /// The quantity the pickup reads.
    pub quantity: Quantity,
    /// The sensitivity `K`. Any finite value; zero gives silence and a negative value inverts the polarity.
    pub sensitivity: f64,
    /// The position `x_p` along the string, in metres. Must satisfy `0 ≤ x_p ≤ L`.
    pub position_m: f64,
}

/// A validated pickup, bound to a grid point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transducer {
    quantity: Quantity,
    /// `K`, finite.
    sensitivity: f64,
    /// `i_p = round(x_p/Δx)`, below the number of grid points of the grid it was built for.
    index: usize,
}

impl Transducer {
    /// Validates `spec` and maps its position to the nearest point of `grid`.
    ///
    /// # Errors
    /// - [`TransducerError::NonFiniteSensitivity`] unless `K` is finite.
    /// - [`TransducerError::PositionOutsideString`] unless `x_p` is finite and `0 ≤ x_p ≤ L`.
    pub fn new(spec: TransducerSpec, grid: &SpatialGrid) -> Result<Self, TransducerError> {
        if !spec.sensitivity.is_finite() {
            return Err(TransducerError::NonFiniteSensitivity(spec.sensitivity));
        }
        let index =
            grid.nearest_index(spec.position_m)
                .ok_or(TransducerError::PositionOutsideString {
                    position_m: spec.position_m,
                    length_m: grid.length_m(),
                })?;
        Ok(Self {
            quantity: spec.quantity,
            sensitivity: spec.sensitivity,
            index,
        })
    }

    /// The quantity this pickup reads.
    pub fn quantity(&self) -> Quantity {
        self.quantity
    }

    /// The sensitivity `K`.
    pub fn sensitivity(&self) -> f64 {
        self.sensitivity
    }

    /// The grid index `i_p` the pickup reads from.
    pub fn index(&self) -> usize {
        self.index
    }

    /// One audio sample at time step `n`, from the borrowed levels `(u^{n−1}, u^n, u^{n+1})`:
    ///
    /// - displacement: `K·u^n[i_p]`
    /// - velocity: `K·(u^{n+1}[i_p] − u^{n−1}[i_p]) / (2Δt)`
    /// - acceleration: `K·(u^{n+1}[i_p] − 2u^n[i_p] + u^{n−1}[i_p]) / Δt²`
    ///
    /// The central differences make all three quantities refer to the same instant, step `n`.
    ///
    /// # Panics
    /// If the levels have no more than [`index`](Self::index) points, which means the transducer was built
    /// for a different grid. [`Simulation`](crate::simulation::Simulation) builds both from the same grid, so
    /// this cannot happen there.
    pub fn sample(&self, levels: &TimeLevels<'_>) -> f64 {
        let i = self.index;
        assert!(
            i < levels.curr().len(),
            "transducer index {i} is outside levels of {} points; it was built for a different grid",
            levels.curr().len()
        );
        let k = self.sensitivity;
        let dt = levels.dt_s();
        match self.quantity {
            Quantity::Displacement => k * levels.curr()[i],
            Quantity::Velocity => k * (levels.next()[i] - levels.prev()[i]) / (2.0 * dt),
            Quantity::Acceleration => {
                k * (levels.next()[i] - 2.0 * levels.curr()[i] + levels.prev()[i]) / (dt * dt)
            }
        }
    }
}

/// An invalid pickup parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum TransducerError {
    /// The sensitivity `K` is NaN or infinite.
    NonFiniteSensitivity(f64),
    /// The position `x_p` is not finite or lies outside `[0, L]`.
    PositionOutsideString {
        /// The rejected position `x_p`, in metres.
        position_m: f64,
        /// The string length `L`, in metres.
        length_m: f64,
    },
}

impl fmt::Display for TransducerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFiniteSensitivity(k) => {
                write!(f, "transducer sensitivity must be finite, got {k}")
            }
            Self::PositionOutsideString {
                position_m,
                length_m,
            } => write!(
                f,
                "transducer position must lie on the string [0, {length_m}] m, got {position_m} m"
            ),
        }
    }
}

impl std::error::Error for TransducerError {}

#[cfg(test)]
mod tests {
    use ndarray::{Array1, array};

    use super::*;

    /// L = 1 m, Nx = 5, so Δx = 0.25 m and x = 0.5 m is grid point 2.
    fn small_grid() -> SpatialGrid {
        SpatialGrid::new(1.0, 5).unwrap()
    }

    fn reference_grid() -> SpatialGrid {
        SpatialGrid::new(0.6, 121).unwrap()
    }

    fn transducer(quantity: Quantity, sensitivity: f64, position_m: f64) -> Transducer {
        Transducer::new(
            TransducerSpec {
                quantity,
                sensitivity,
                position_m,
            },
            &small_grid(),
        )
        .unwrap()
    }

    /// Samples all three quantities at x = 0.5 (index 2) with sensitivity `k`.
    fn sample_all(
        k: f64,
        prev: &Array1<f64>,
        curr: &Array1<f64>,
        next: &Array1<f64>,
        dt_s: f64,
    ) -> [f64; 3] {
        let levels = TimeLevels::new(prev.view(), curr.view(), next.view(), dt_s);
        Quantity::ALL.map(|quantity| transducer(quantity, k, 0.5).sample(&levels))
    }

    #[test]
    fn displacement_pickup_reads_static_displaced_string() {
        // K·u = 2·0.5 = 1, exact.
        let still = array![0.0, 0.25, 0.5, 0.25, 0.0];
        let [displacement, _, _] = sample_all(2.0, &still, &still, &still, 0.125);
        assert_eq!(displacement.to_bits(), 1.0_f64.to_bits());
    }

    #[test]
    fn velocity_pickup_reads_zero_on_static_string() {
        // Exact: identical operands subtract to exactly 0, and (u − 2u) + u = 0 exactly.
        let still = array![0.0, 0.25, 0.5, 0.25, 0.0];
        let [_, velocity, acceleration] = sample_all(2.0, &still, &still, &still, 0.125);
        assert!(velocity == 0.0, "velocity is {velocity}");
        assert!(acceleration == 0.0, "acceleration is {acceleration}");
    }

    #[test]
    fn pickups_compute_spec_formulas_on_synthetic_levels() {
        // At i = 2 with K = 2 and Δt = 0.125, by hand:
        //   displacement 2·1 = 2;  velocity 2·(0.875 − 0.5)/0.25 = 3;
        //   acceleration 2·(0.875 − 2 + 0.5)/0.015625 = −80.
        // Every value is dyadic, so the results are exact.
        let prev = array![0.0, 0.25, 0.5, 0.25, 0.0];
        let curr = array![0.0, 0.5, 1.0, 0.5, 0.0];
        let next = array![0.0, 0.5, 0.875, 0.5, 0.0];
        let samples = sample_all(2.0, &prev, &curr, &next, 0.125);
        assert_eq!(
            samples.map(f64::to_bits),
            [2.0_f64, 3.0, -80.0].map(f64::to_bits)
        );
    }

    #[test]
    fn sensitivity_scales_and_inverts_the_signal() {
        // Zero gives silence; a negative K inverts the polarity. Exact for these dyadic values.
        let prev = array![0.0, 0.25, 0.5, 0.25, 0.0];
        let curr = array![0.0, 0.5, 1.0, 0.5, 0.0];
        let next = array![0.0, 0.5, 0.875, 0.5, 0.0];
        assert_eq!(
            sample_all(-2.0, &prev, &curr, &next, 0.125).map(f64::to_bits),
            [-2.0_f64, -3.0, 80.0].map(f64::to_bits)
        );
        assert!(
            sample_all(0.0, &prev, &curr, &next, 0.125)
                .iter()
                .all(|&s| s == 0.0)
        );
    }

    #[test]
    fn rejects_pickup_outside_string() {
        let grid = reference_grid();
        for position in [-0.001, 0.601, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let spec = TransducerSpec {
                quantity: Quantity::Velocity,
                sensitivity: 1.0,
                position_m: position,
            };
            let err = Transducer::new(spec, &grid).unwrap_err();
            assert!(
                matches!(
                    err,
                    TransducerError::PositionOutsideString { position_m, length_m }
                        if position_m.to_bits() == position.to_bits() && length_m.to_bits() == 0.6_f64.to_bits()
                ),
                "x_p = {position}: got {err:?}"
            );
        }
    }

    #[test]
    fn accepts_pickups_at_both_ends() {
        let grid = reference_grid();
        for (position, index) in [(0.0, 0), (0.6, 120)] {
            let spec = TransducerSpec {
                quantity: Quantity::Displacement,
                sensitivity: 1.0,
                position_m: position,
            };
            assert_eq!(Transducer::new(spec, &grid).unwrap().index(), index);
        }
    }

    #[test]
    fn maps_pickup_to_nearest_grid_point() {
        // Δx = 0.005 m: 0.15 m is 30 spacings, 0.151 m is 30.2 and 0.154 m is 30.8.
        let grid = reference_grid();
        for (position, index) in [(0.15, 30), (0.151, 30), (0.154, 31)] {
            let spec = TransducerSpec {
                quantity: Quantity::Acceleration,
                sensitivity: 1.0,
                position_m: position,
            };
            let transducer = Transducer::new(spec, &grid).unwrap();
            assert_eq!(transducer.index(), index, "x_p = {position}");
            assert_eq!(transducer.quantity(), Quantity::Acceleration);
            assert_eq!(transducer.sensitivity().to_bits(), 1.0_f64.to_bits());
        }
    }

    #[test]
    fn rejects_non_finite_sensitivity() {
        for k in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let spec = TransducerSpec {
                quantity: Quantity::Displacement,
                sensitivity: k,
                position_m: 0.15,
            };
            let err = Transducer::new(spec, &reference_grid()).unwrap_err();
            assert!(
                matches!(err, TransducerError::NonFiniteSensitivity(s) if s.to_bits() == k.to_bits()),
                "K = {k}: got {err:?}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "built for a different grid")]
    fn sampling_levels_from_a_smaller_grid_panics() {
        // Built for the 121-point reference grid at index 30, then given 5-point levels.
        let spec = TransducerSpec {
            quantity: Quantity::Displacement,
            sensitivity: 1.0,
            position_m: 0.15,
        };
        let transducer = Transducer::new(spec, &reference_grid()).unwrap();
        let small = Array1::<f64>::zeros(5);
        let levels = TimeLevels::new(small.view(), small.view(), small.view(), 0.125);
        let _ = transducer.sample(&levels);
    }

    #[test]
    fn quantity_names_are_lowercase_file_stems() {
        let names = Quantity::ALL.map(|q| q.to_string());
        assert_eq!(names, ["displacement", "velocity", "acceleration"]);
        assert_eq!(Quantity::Velocity.as_str(), "velocity");
    }
}
