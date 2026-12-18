//! The discretisation that every physics module shares: the 1-D spatial grid and the sample rate.
//!
//! The physical model and the excitation must agree on the spatial domain, so both are built from the same
//! [`SpatialGrid`]. There is one simulation step per audio sample, so the [`SampleRate`] also fixes the time
//! step `Δt = 1/fs`.
//!
//! Both types validate their inputs once, at construction. Code that receives a `SpatialGrid` can rely on
//! `L > 0`, `Nx >= 3` and `Δx > 0`, all finite.

use std::fmt;
use std::num::NonZeroU32;

/// The largest number of grid points a [`SpatialGrid`] accepts.
///
/// A field of this many `f64` values spans `isize::MAX` bytes, the most a single allocation can hold.
/// Above it, allocating a displacement field would panic on a capacity overflow, so such grids are
/// rejected here instead.
const MAX_POINTS: usize = isize::MAX.unsigned_abs() / size_of::<f64>();

/// A uniform 1-D grid over `[0, L]` with `Nx` points, both ends included.
///
/// The spacing is `Δx = L / (Nx − 1)`, and point `i` lies at `x_i = i·Δx`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpatialGrid {
    /// `L`, finite and positive.
    length_m: f64,
    /// `Nx`, at least 3 and at most [`MAX_POINTS`].
    points: usize,
    /// `Δx = L / (Nx − 1)`, finite and positive.
    dx_m: f64,
}

impl SpatialGrid {
    /// Builds a grid of `points` points (`Nx`) over a domain of length `length_m` (`L`).
    ///
    /// Allocating fields on a valid grid can still fail when memory runs out. Allocation failure aborts the
    /// process; it does not panic.
    ///
    /// # Errors
    /// - [`GridError::InvalidLength`] unless `L` is finite and positive.
    /// - [`GridError::TooFewPoints`] if `Nx < 3`.
    /// - [`GridError::TooManyPoints`] if a field of `Nx` `f64` values would exceed `isize::MAX` bytes.
    /// - [`GridError::DegenerateSpacing`] if `Δx = L / (Nx − 1)` underflows to zero.
    pub fn new(length_m: f64, points: usize) -> Result<Self, GridError> {
        if !(length_m.is_finite() && length_m > 0.0) {
            return Err(GridError::InvalidLength(length_m));
        }
        if points < 3 {
            return Err(GridError::TooFewPoints(points));
        }
        if points > MAX_POINTS {
            return Err(GridError::TooManyPoints(points));
        }
        let dx_m = length_m / index_to_f64(points - 1);
        if !(dx_m.is_finite() && dx_m > 0.0) {
            return Err(GridError::DegenerateSpacing { length_m, points });
        }
        Ok(Self {
            length_m,
            points,
            dx_m,
        })
    }

    /// The length of the domain, `L`, in metres.
    pub fn length_m(&self) -> f64 {
        self.length_m
    }

    /// The number of grid points, `Nx`, including both ends.
    pub fn points(&self) -> usize {
        self.points
    }

    /// The spacing between neighbouring points, `Δx`, in metres.
    pub fn dx_m(&self) -> f64 {
        self.dx_m
    }

    /// The index of the last grid point, `Nx − 1`.
    pub fn last_index(&self) -> usize {
        self.points - 1
    }

    /// The position of grid point `index`, `x_i = i·Δx`, in metres.
    ///
    /// The last point returns exactly `L`. `(Nx − 1)·Δx` can differ from `L` by a rounding error, and an
    /// exact `L` makes profiles that vanish at `x = L` vanish exactly at the last point.
    ///
    /// `index` must be below [`points`](Self::points); this is checked in debug builds.
    pub fn position_m(&self, index: usize) -> f64 {
        debug_assert!(
            index < self.points,
            "grid index {index} out of range for {} points",
            self.points
        );
        if index == self.last_index() {
            self.length_m
        } else {
            index_to_f64(index) * self.dx_m
        }
    }

    /// The index of the grid point nearest to `x_m`: `round(x_m / Δx)`, with ties rounded away from zero.
    ///
    /// The result is clamped to `Nx − 1`, because `L / Δx` can round slightly above `Nx − 1`.
    /// Returns `None` unless `x_m` is finite and `0 ≤ x_m ≤ L`.
    pub fn nearest_index(&self, x_m: f64) -> Option<usize> {
        if !(x_m.is_finite() && x_m >= 0.0 && x_m <= self.length_m) {
            return None;
        }
        Some(round_to_index(x_m / self.dx_m).min(self.last_index()))
    }
}

/// The audio sample rate, `fs`. There is one simulation step per sample, so `Δt = 1/fs`.
///
/// WAV files store the rate as an integer number of hertz, so the rate is one too. An integer rate is finite
/// by construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleRate(NonZeroU32);

impl SampleRate {
    /// Builds a sample rate of `hz` hertz.
    ///
    /// # Errors
    /// [`GridError::ZeroSampleRate`] when `hz == 0`.
    pub fn new(hz: u32) -> Result<Self, GridError> {
        NonZeroU32::new(hz)
            .map(Self)
            .ok_or(GridError::ZeroSampleRate)
    }

    /// The rate in hertz.
    pub fn hz(self) -> NonZeroU32 {
        self.0
    }

    /// The time step `Δt = 1/fs`, in seconds.
    pub fn dt_s(self) -> f64 {
        // `f64::from(u32)` is lossless, so the only rounding is the division.
        1.0 / f64::from(self.0.get())
    }
}

/// An invalid grid or sample-rate parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum GridError {
    /// The length `L` is not finite and positive.
    InvalidLength(f64),
    /// The grid has fewer than 3 points.
    TooFewPoints(usize),
    /// A field with this many `f64` points would exceed `isize::MAX` bytes.
    TooManyPoints(usize),
    /// The spacing `Δx = L / (Nx − 1)` underflows to zero.
    DegenerateSpacing {
        /// The requested length `L`, in metres.
        length_m: f64,
        /// The requested number of points `Nx`.
        points: usize,
    },
    /// The sample rate is zero.
    ZeroSampleRate,
}

impl fmt::Display for GridError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength(length) => {
                write!(
                    f,
                    "string length must be finite and positive, got {length} m"
                )
            }
            Self::TooFewPoints(points) => {
                write!(f, "the grid needs at least 3 points, got {points}")
            }
            Self::TooManyPoints(points) => write!(
                f,
                "the grid has too many points to allocate: {points} > {MAX_POINTS}"
            ),
            Self::DegenerateSpacing { length_m, points } => write!(
                f,
                "grid spacing underflows to zero: length {length_m} m over {points} points"
            ),
            Self::ZeroSampleRate => f.write_str("sample rate must be positive, got 0 Hz"),
        }
    }
}

impl std::error::Error for GridError {}

/// Converts a grid index or count to `f64`.
#[expect(
    clippy::cast_precision_loss,
    reason = "exact for indices below 2^53; above that the relative error is at most ε, far below the \
              discretisation error of any grid"
)]
fn index_to_f64(index: usize) -> f64 {
    index as f64
}

/// Rounds a finite, non-negative number of grid spacings to the nearest index, with ties away from zero.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the only caller passes x/Δx with 0 ≤ x ≤ L, so the rounded value is non-negative and at most \
              about Nx − 1, which fits in usize; the caller clamps the result to Nx − 1"
)]
fn round_to_index(spacings: f64) -> usize {
    debug_assert!(
        spacings.is_finite() && spacings >= 0.0,
        "spacings must be finite and non-negative, got {spacings}"
    );
    spacings.round() as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::assert_close;

    #[test]
    fn computes_spacing_from_length_and_points() {
        let grid = SpatialGrid::new(0.6, 121).unwrap();
        assert_eq!(grid.points(), 121);
        assert_eq!(grid.last_index(), 120);
        assert_eq!(grid.length_m().to_bits(), 0.6_f64.to_bits());
        // One division: Δx = 0.6 / 120 is within half an ULP of 0.005.
        assert_close(grid.dx_m(), 0.005, 0.0, 1e-15);
    }

    #[test]
    fn endpoint_positions_are_exact() {
        // For these grids (Nx − 1)·Δx does not round back to L in f64 (for example 11·(0.1/11) is
        // 0.10000000000000002), which is why the last position is defined as exactly L. (0.6, 121) is the
        // reference grid.
        for (length, points) in [(0.6, 121), (0.1, 12), (0.9, 4), (0.7, 36), (1.3, 78)] {
            let grid = SpatialGrid::new(length, points).unwrap();
            assert!(grid.position_m(0) == 0.0, "x_0 must be exactly 0");
            assert_eq!(
                grid.position_m(grid.last_index()).to_bits(),
                length.to_bits(),
                "x_(Nx-1) must be exactly L for L = {length}, Nx = {points}"
            );
        }
    }

    #[test]
    fn interior_positions_are_index_times_spacing() {
        let grid = SpatialGrid::new(1.0, 5).unwrap();
        // Δx = 0.25 is exact, so every interior position is exact too.
        let positions: Vec<u64> = (0..5).map(|i| grid.position_m(i).to_bits()).collect();
        let expected: Vec<u64> = [0.0_f64, 0.25, 0.5, 0.75, 1.0]
            .iter()
            .map(|x| x.to_bits())
            .collect();
        assert_eq!(positions, expected);
    }

    #[test]
    fn rejects_invalid_length() {
        for length in [0.0, -0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let err = SpatialGrid::new(length, 10).unwrap_err();
            assert!(
                matches!(err, GridError::InvalidLength(l) if l.to_bits() == length.to_bits()),
                "length {length}: got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_too_few_points() {
        for points in [0, 1, 2] {
            assert_eq!(
                SpatialGrid::new(1.0, points),
                Err(GridError::TooFewPoints(points))
            );
        }
        assert!(SpatialGrid::new(1.0, 3).is_ok());
    }

    #[test]
    fn rejects_too_many_points() {
        // A field of `limit` f64 values spans isize::MAX bytes, rounded down to whole values.
        let limit = isize::MAX.unsigned_abs() / 8;
        assert!(
            SpatialGrid::new(1.0, limit).is_ok(),
            "the limit itself is accepted"
        );
        for points in [limit + 1, usize::MAX] {
            assert_eq!(
                SpatialGrid::new(1.0, points),
                Err(GridError::TooManyPoints(points))
            );
        }
    }

    #[test]
    fn rejects_degenerate_spacing() {
        // The smallest subnormal length over 2 intervals: 5e-324 / 2 rounds to zero.
        let length = 5e-324;
        assert_eq!(
            SpatialGrid::new(length, 3),
            Err(GridError::DegenerateSpacing {
                length_m: length,
                points: 3
            })
        );
    }

    #[test]
    fn rejects_zero_sample_rate() {
        assert_eq!(SampleRate::new(0), Err(GridError::ZeroSampleRate));
    }

    #[test]
    fn sample_rate_gives_time_step() {
        let rate = SampleRate::new(8).unwrap();
        assert_eq!(rate.hz().get(), 8);
        // 1/8 is exact in binary.
        assert_eq!(rate.dt_s().to_bits(), 0.125_f64.to_bits());
        // One division: within half an ULP of 1/48000.
        assert_close(
            SampleRate::new(48_000).unwrap().dt_s(),
            1.0 / 48_000.0,
            0.0,
            1e-16,
        );
    }

    #[test]
    fn nearest_index_maps_both_ends() {
        let grid = SpatialGrid::new(0.6, 121).unwrap();
        assert_eq!(grid.nearest_index(0.0), Some(0));
        assert_eq!(grid.nearest_index(0.6), Some(120));
    }

    #[test]
    fn nearest_index_rounds_to_nearest_point() {
        let grid = SpatialGrid::new(0.6, 121).unwrap();
        // Δx = 0.005: 0.151 is 30.2 spacings and 0.154 is 30.8. 0.1525 / Δx evaluates to exactly 30.5 in
        // f64, a tie, which rounds away from zero to 31.
        assert_eq!(grid.nearest_index(0.15), Some(30));
        assert_eq!(grid.nearest_index(0.151), Some(30));
        assert_eq!(grid.nearest_index(0.154), Some(31));
        assert_eq!(grid.nearest_index(0.1525), Some(31));
        // An exact tie, with exact operands: Δx = 0.25 and x = 0.125 is 0.5 spacings.
        let exact = SpatialGrid::new(1.0, 5).unwrap();
        assert_eq!(exact.nearest_index(0.125), Some(1));
        assert_eq!(exact.nearest_index(0.124), Some(0));
    }

    #[test]
    fn nearest_index_maps_length_to_last_point_despite_rounding() {
        // L = 0.29 m, Nx = 59: L / Δx evaluates to 58.00000000000001 in f64, and must still map to 58.
        let grid = SpatialGrid::new(0.29, 59).unwrap();
        assert_eq!(grid.nearest_index(0.29), Some(58));
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn nearest_index_clamps_to_last_point_on_huge_grids() {
        // Nx − 1 = 2^60 − 2 rounds to 2^60 as an f64 (the spacing of f64 values just below 2^60 is 128), so
        // Δx = 2^-60 and L / Δx = 2^60 exactly, two above the last index. Only the clamp keeps it in range.
        // Nothing is allocated, so the grid can be this large.
        let points = isize::MAX.unsigned_abs() / 8;
        let grid = SpatialGrid::new(1.0, points).unwrap();
        assert_eq!(grid.last_index(), (1_usize << 60) - 2);
        assert_eq!(grid.nearest_index(1.0), Some(grid.last_index()));
    }

    #[test]
    fn nearest_index_rejects_positions_outside_the_domain() {
        let grid = SpatialGrid::new(0.6, 121).unwrap();
        for x in [
            -1e-12,
            -0.001,
            0.600_000_000_001,
            0.601,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            assert_eq!(grid.nearest_index(x), None, "x = {x}");
        }
    }
}
