//! The physical model: a damped 1-D string with two fixed ends, advanced with an explicit FDTD scheme.
//!
//! The model solves `∂²u/∂t² = c²·∂²u/∂x² − γ·∂u/∂t` on the grid points `x_i`, with `u(0, t) = u(L, t) = 0`.
//! With the Courant number `C = c·Δt/Δx` and the dimensionless damping `D = γ·Δt/2`, every interior point
//! is updated with
//!
//! ```text
//! u_i^{n+1} = (2u_i^n − (1 − D)·u_i^{n−1} + C²·(u_{i+1}^n − 2u_i^n + u_{i−1}^n)) / (1 + D)
//! ```
//!
//! except for the first step, where the zero initial velocity gives
//! `u_i^1 = u_i^0 + (C²/2)·(u_{i+1}^0 − 2u_i^0 + u_{i−1}^0)`.
//!
//! # State and ownership
//!
//! The model owns the whole physical state: three displacement fields, `u^{n−1}`, `u^n` and a working buffer
//! for `u^{n+1}`. They are allocated once, in [`StringModel::new`], and rotated with [`std::mem::swap`] after
//! every step, so stepping never allocates or copies a field.
//!
//! Observers borrow the three fields through [`TimeLevels`] inside [`StringModel::advance`], after `u^{n+1}`
//! has been computed and before the buffers rotate. They only get shared borrows, so observing cannot change
//! the physics.
//!
//! # Excitation
//!
//! [`StringModel::apply_excitation`] adds a displacement profile at any step without changing the velocity.
//! Because the scheme is linear, the string then moves as the sum of every excitation applied so far, each
//! one evolving from its own step as if it had been applied alone.
//!
//! # Stability
//!
//! The scheme is stable for `C ≤ 1`. [`StringModel::new`] rejects any configuration above that, so the
//! stepping code can trust its coefficients.

use std::fmt;
use std::mem;

use ndarray::{Array1, ArrayView1};

use crate::grid::{SampleRate, SpatialGrid};

/// Courant numbers above 1 by at most 4 ULP are rounding artefacts of configurations that are mathematically
/// at `C = 1`, and are set to exactly 1. `1 + 4ε` is exactly representable.
const COURANT_LIMIT_WITH_ALLOWANCE: f64 = 1.0 + 4.0 * f64::EPSILON;

/// Why `as_slice` cannot fail on the model's buffers.
const CONTIGUOUS: &str =
    "the model's fields are owned Array1 values built by Array1::zeros, which are contiguous";

/// Plain data: the physical parameters of the string.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StringParams {
    /// The wave propagation speed `c`, in m/s. Must be finite and positive.
    pub wave_speed_m_s: f64,
    /// The damping coefficient `γ`, in 1/s. Must be finite and non-negative.
    pub damping_per_s: f64,
}

/// The update coefficients, computed once from `C` and `D`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Coefficients {
    /// `C²`.
    courant_sq: f64,
    /// `C²/2`, for the first step.
    half_courant_sq: f64,
    /// `1 − D`.
    one_minus_damping: f64,
    /// `1/(1 + D)`. Multiplying by it differs from dividing by `1 + D` only by rounding, and it is exactly 1
    /// when `D = 0`.
    inv_one_plus_damping: f64,
}

impl Coefficients {
    fn new(courant: f64, damping: f64) -> Self {
        let courant_sq = courant * courant;
        Self {
            courant_sq,
            half_courant_sq: courant_sq / 2.0,
            one_minus_damping: 1.0 - damping,
            inv_one_plus_damping: 1.0 / (1.0 + damping),
        }
    }
}

/// A damped 1-D string with fixed ends, stepped with the explicit FDTD scheme. It owns the whole physical
/// state.
#[derive(Debug, Clone)]
pub struct StringModel {
    grid: SpatialGrid,
    sample_rate: SampleRate,
    params: StringParams,
    /// `C` in `(0, 1]`, after the rounding allowance.
    courant: f64,
    /// `D = γΔt/2 ≥ 0`.
    damping: f64,
    coefficients: Coefficients,
    /// `u^{n−1}`. Has no meaning while `time_index == 0`.
    prev: Array1<f64>,
    /// `u^n`.
    curr: Array1<f64>,
    /// The working buffer for `u^{n+1}`. Holds stale data between steps.
    next: Array1<f64>,
    /// `n`, the time step that `curr` holds.
    time_index: usize,
}

impl StringModel {
    /// Validates the parameters and returns a string at rest: time step 0, with every field zero.
    ///
    /// The Courant number is `C = c·Δt/Δx`. If rounding puts it above 1 by at most 4 ULP, it is set to
    /// exactly 1.
    ///
    /// Allocates the three displacement fields; this is the only allocation the model makes.
    ///
    /// # Errors
    /// - [`ParamError::InvalidWaveSpeed`] unless `c` is finite and positive.
    /// - [`ParamError::InvalidDamping`] unless `γ` is finite and non-negative.
    /// - [`ParamError::Unstable`] if `C > 1`, which is the same as `Nx > 1 + L·fs/c`.
    /// - [`ParamError::CourantNotPositive`] if `C` underflows to zero.
    pub fn new(
        grid: SpatialGrid,
        sample_rate: SampleRate,
        params: StringParams,
    ) -> Result<Self, ParamError> {
        let StringParams {
            wave_speed_m_s,
            damping_per_s,
        } = params;
        if !(wave_speed_m_s.is_finite() && wave_speed_m_s > 0.0) {
            return Err(ParamError::InvalidWaveSpeed(wave_speed_m_s));
        }
        if !(damping_per_s.is_finite() && damping_per_s >= 0.0) {
            return Err(ParamError::InvalidDamping(damping_per_s));
        }
        let dt_s = sample_rate.dt_s();
        let courant = checked_courant(wave_speed_m_s * dt_s / grid.dx_m())?;
        let damping = damping_per_s * dt_s / 2.0;
        let points = grid.points();
        Ok(Self {
            grid,
            sample_rate,
            params,
            courant,
            damping,
            coefficients: Coefficients::new(courant, damping),
            prev: Array1::zeros(points),
            curr: Array1::zeros(points),
            next: Array1::zeros(points),
            time_index: 0,
        })
    }

    /// The spatial grid the model is defined on.
    pub fn grid(&self) -> &SpatialGrid {
        &self.grid
    }

    /// The sample rate, which fixes the time step `Δt = 1/fs`.
    pub fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    /// The physical parameters, as given to [`new`](Self::new).
    pub fn params(&self) -> StringParams {
        self.params
    }

    /// The Courant number `C = c·Δt/Δx` in `(0, 1]`, after the rounding allowance.
    pub fn courant(&self) -> f64 {
        self.courant
    }

    /// The dimensionless damping coefficient `D = γ·Δt/2`.
    pub fn damping_number(&self) -> f64 {
        self.damping
    }

    /// The time step `n` of the current displacement field.
    pub fn time_index(&self) -> usize {
        self.time_index
    }

    /// The current displacement field `u^n`.
    pub fn displacement(&self) -> ArrayView1<'_, f64> {
        self.curr.view()
    }

    /// Adds a displacement profile `I` to the string without changing its velocity.
    ///
    /// The scheme is linear, so afterwards the string moves exactly as the sum of its existing motion and a
    /// fresh zero-velocity pluck `I` that starts at the current step `n`:
    /// - At step 0, `I` is added to `u^0`, and the first step then starts from zero velocity.
    /// - At step `n > 0`, `I` is added to `u^n`, and `I + (C²/2)·δ²I` is added to the interior of `u^{n−1}`.
    ///   That is the zero-velocity ghost level `u^{−1} = u^1` of a pluck started at step `n`. Adding `I` to
    ///   `u^n` alone would introduce a velocity. With the ghost level, the central-difference velocity
    ///   `(u^{n+1} − u^{n−1})/(2Δt)` at step `n` is unchanged.
    ///
    /// Repeated calls at the same step add up. Does not allocate.
    ///
    /// # Errors
    /// The state is unchanged on error.
    /// - [`ProfileError::LengthMismatch`] unless the profile has one value per grid point.
    /// - [`ProfileError::NonFinite`] if any value is NaN or infinite.
    /// - [`ProfileError::NonZeroAtBoundary`] unless both end values are exactly zero, which the fixed ends
    ///   require.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "ArrayView1 is a Copy handle (pointer, length, stride); by value is ndarray's idiom for a \
                  borrowed array and the type the spec names"
    )]
    #[expect(
        clippy::missing_panics_doc,
        reason = "the only expect is as_slice_mut on the model's owned Array1 buffer, which is contiguous, so \
                  it cannot fail"
    )]
    pub fn apply_excitation(&mut self, profile: ArrayView1<'_, f64>) -> Result<(), ProfileError> {
        let expected = self.grid.points();
        if profile.len() != expected {
            return Err(ProfileError::LengthMismatch {
                expected,
                actual: profile.len(),
            });
        }
        if let Some((index, &value)) = profile.iter().enumerate().find(|(_, v)| !v.is_finite()) {
            return Err(ProfileError::NonFinite { index, value });
        }
        let (first, last) = (profile[0], profile[expected - 1]);
        if first != 0.0 || last != 0.0 {
            return Err(ProfileError::NonZeroAtBoundary { first, last });
        }
        // At step 0 there is no u^{−1}: `advance` uses the first-step formula, which builds the ghost level
        // itself. Later, the ghost level is added explicitly, computed exactly as the first step computes it.
        // The ends of u^{n−1} are not touched, so they stay exactly zero.
        if self.time_index > 0 {
            let half_courant_sq = self.coefficients.half_courant_sq;
            let prev = self.prev.as_slice_mut().expect(CONTIGUOUS);
            let last = prev.len() - 1;
            // Window k is profile[k..k + 3], centred on point k + 1, which is prev[1..last][k].
            for (prev_i, window) in prev[1..last].iter_mut().zip(profile.windows(3)) {
                *prev_i += rest_step(window[0], window[1], window[2], half_courant_sq);
            }
        }
        for (u, &added) in self.curr.iter_mut().zip(profile.iter()) {
            *u += added;
        }
        Ok(())
    }

    /// Advances the string by one time step and lets `observe` read the three time levels at step `n`.
    ///
    /// In order, this:
    /// 1. computes `u^{n+1}` on the interior points, with the first-step formula when `n = 0`;
    /// 2. sets both ends of `u^{n+1}` to zero;
    /// 3. calls `observe` with `(u^{n−1}, u^n, u^{n+1})`. At `n = 0` there is no `u^{−1}`; the view holds the
    ///    zero-velocity ghost level `u^{−1} = u^1` instead;
    /// 4. rotates the buffers, so `u^{n+1}` becomes the current field, and increments the time step.
    ///
    /// Returns what `observe` returned. Does not allocate.
    #[expect(
        clippy::missing_panics_doc,
        reason = "the only expect is as_slice on the model's owned Array1 buffers, which are contiguous, so \
                  it cannot fail"
    )]
    pub fn advance<R>(&mut self, observe: impl FnOnce(&TimeLevels<'_>) -> R) -> R {
        {
            let curr = self.curr.as_slice().expect(CONTIGUOUS);
            let next = self.next.as_slice_mut().expect(CONTIGUOUS);
            if self.time_index == 0 {
                first_step(curr, next, self.coefficients.half_courant_sq);
            } else {
                let prev = self.prev.as_slice().expect(CONTIGUOUS);
                general_step(prev, curr, next, self.coefficients);
            }
            let last = next.len() - 1;
            next[0] = 0.0;
            next[last] = 0.0;
        }

        // The ghost level: the central difference (u^1 − u^{−1})/(2Δt) of the zero initial velocity vanishes
        // only if u^{−1} = u^1. Substituting it into the general update gives exactly the first-step formula,
        // so the observers' central differences reproduce the initial conditions.
        let prev = if self.time_index == 0 {
            self.next.view()
        } else {
            self.prev.view()
        };
        let levels = TimeLevels::new(
            prev,
            self.curr.view(),
            self.next.view(),
            self.sample_rate.dt_s(),
        );
        let observed = observe(&levels);

        // prev ← curr, curr ← next, next ← old prev (stale; fully overwritten by the next step).
        mem::swap(&mut self.prev, &mut self.curr);
        mem::swap(&mut self.curr, &mut self.next);
        self.time_index += 1;
        observed
    }
}

/// Applies the CFL condition with the rounding allowance.
fn checked_courant(courant: f64) -> Result<f64, ParamError> {
    if courant.is_nan() || courant <= 0.0 {
        Err(ParamError::CourantNotPositive { courant })
    } else if courant <= 1.0 {
        Ok(courant)
    } else if courant <= COURANT_LIMIT_WITH_ALLOWANCE {
        Ok(1.0)
    } else {
        Err(ParamError::Unstable { courant })
    }
}

/// The first step from rest velocity: `u_i^1 = u_i^0 + (C²/2)·δ²u_i^0` on the interior points.
fn first_step(curr: &[f64], next: &mut [f64], half_courant_sq: f64) {
    let last = curr.len() - 1;
    // Window k is curr[k..k + 3], centred on point k + 1, which is next[1..last][k].
    for (next_i, window) in next[1..last].iter_mut().zip(curr.windows(3)) {
        *next_i = rest_step(window[0], window[1], window[2], half_courant_sq);
    }
}

/// One point of the step from rest velocity: `u_i + (C²/2)·δ²u_i`.
///
/// Both the first step and a later excitation's ghost level use it, so both round identically.
#[inline]
fn rest_step(left: f64, centre: f64, right: f64, half_courant_sq: f64) -> f64 {
    centre + half_courant_sq * laplacian(&[left, centre, right])
}

/// The general update on the interior points.
fn general_step(prev: &[f64], curr: &[f64], next: &mut [f64], coefficients: Coefficients) {
    let Coefficients {
        courant_sq,
        one_minus_damping,
        inv_one_plus_damping,
        ..
    } = coefficients;
    let last = curr.len() - 1;
    for ((next_i, &prev_i), window) in next[1..last]
        .iter_mut()
        .zip(&prev[1..last])
        .zip(curr.windows(3))
    {
        *next_i = (2.0 * window[1] - one_minus_damping * prev_i + courant_sq * laplacian(window))
            * inv_one_plus_damping;
    }
}

/// `δ²u_i = u_{i+1} − 2u_i + u_{i−1}` for a window `[u_{i−1}, u_i, u_{i+1}]`.
///
/// The outer neighbours are added first. Addition commutes, so mirrored windows give bit-identical results
/// and the stencil adds no rounding asymmetry of its own.
#[inline]
fn laplacian(window: &[f64]) -> f64 {
    (window[0] + window[2]) - 2.0 * window[1]
}

/// A read-only view of three consecutive displacement fields, `u^{n−1}`, `u^n` and `u^{n+1}`, and the time
/// step `Δt`.
///
/// All three views have the same length. A `TimeLevels` only exists inside [`StringModel::advance`], so the
/// views cannot outlive the step.
#[derive(Debug, Clone, Copy)]
pub struct TimeLevels<'a> {
    prev: ArrayView1<'a, f64>,
    curr: ArrayView1<'a, f64>,
    next: ArrayView1<'a, f64>,
    dt_s: f64,
}

impl<'a> TimeLevels<'a> {
    /// Bundles three views of equal length; the lengths are checked in debug builds.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "ArrayView1 is a Copy handle (pointer, length, stride), stored as is"
    )]
    pub(crate) fn new(
        prev: ArrayView1<'a, f64>,
        curr: ArrayView1<'a, f64>,
        next: ArrayView1<'a, f64>,
        dt_s: f64,
    ) -> Self {
        debug_assert!(
            prev.len() == curr.len() && curr.len() == next.len(),
            "time levels must have equal lengths: {}, {}, {}",
            prev.len(),
            curr.len(),
            next.len()
        );
        Self {
            prev,
            curr,
            next,
            dt_s,
        }
    }

    /// `u^{n−1}`. At `n = 0` this is the zero-velocity ghost level `u^{−1} = u^1`.
    pub fn prev(&self) -> ArrayView1<'a, f64> {
        self.prev
    }

    /// `u^n`, the field at the observed time step.
    pub fn curr(&self) -> ArrayView1<'a, f64> {
        self.curr
    }

    /// `u^{n+1}`, the field one step after the observed one.
    pub fn next(&self) -> ArrayView1<'a, f64> {
        self.next
    }

    /// The time step `Δt`, in seconds.
    pub fn dt_s(&self) -> f64 {
        self.dt_s
    }
}

/// An invalid physical parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum ParamError {
    /// The wave speed `c` is not finite and positive.
    InvalidWaveSpeed(f64),
    /// The damping coefficient `γ` is not finite and non-negative.
    InvalidDamping(f64),
    /// The Courant number exceeds 1 (beyond the rounding allowance), so the scheme would be unstable.
    Unstable {
        /// The computed Courant number `c·Δt/Δx`.
        courant: f64,
    },
    /// The Courant number is not positive, for example because `c·Δt` underflows to zero.
    CourantNotPositive {
        /// The computed Courant number `c·Δt/Δx`.
        courant: f64,
    },
}

impl fmt::Display for ParamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidWaveSpeed(c) => {
                write!(f, "wave speed must be finite and positive, got {c} m/s")
            }
            Self::InvalidDamping(gamma) => write!(
                f,
                "damping coefficient must be finite and non-negative, got {gamma} 1/s"
            ),
            Self::Unstable { courant } => write!(
                f,
                "unstable configuration: the Courant number c·Δt/Δx is {courant}, above 1; \
                 use at most 1 + L·fs/c grid points"
            ),
            Self::CourantNotPositive { courant } => write!(
                f,
                "the Courant number c·Δt/Δx must be positive, got {courant}"
            ),
        }
    }
}

impl std::error::Error for ParamError {}

/// An excitation profile that the model cannot apply.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum ProfileError {
    /// The profile does not have one value per grid point.
    LengthMismatch {
        /// The number of grid points.
        expected: usize,
        /// The length of the profile.
        actual: usize,
    },
    /// A profile value is NaN or infinite.
    NonFinite {
        /// The index of the first non-finite value.
        index: usize,
        /// The value.
        value: f64,
    },
    /// The profile is not exactly zero at both fixed ends.
    NonZeroAtBoundary {
        /// The value at the first end.
        first: f64,
        /// The value at the last end.
        last: f64,
    },
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LengthMismatch { expected, actual } => write!(
                f,
                "excitation profile has {actual} points, but the grid has {expected}"
            ),
            Self::NonFinite { index, value } => {
                write!(f, "excitation profile value {index} is not finite: {value}")
            }
            Self::NonZeroAtBoundary { first, last } => write!(
                f,
                "excitation profile must be zero at both fixed ends, got {first} and {last}"
            ),
        }
    }
}

impl std::error::Error for ProfileError {}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use ndarray::array;

    use super::*;
    use crate::excitation::{Pluck, PluckSpec};
    use crate::test_support::assert_close;

    fn model(
        length_m: f64,
        points: usize,
        sample_rate_hz: u32,
        wave_speed_m_s: f64,
        damping_per_s: f64,
    ) -> Result<StringModel, ParamError> {
        StringModel::new(
            SpatialGrid::new(length_m, points).unwrap(),
            SampleRate::new(sample_rate_hz).unwrap(),
            StringParams {
                wave_speed_m_s,
                damping_per_s,
            },
        )
    }

    /// The spec's reference string: L = 0.6 m, Nx = 121, fs = 48 kHz, c = 240 m/s, γ = 2.7631 1/s.
    fn reference_model() -> StringModel {
        model(0.6, 121, 48_000, 240.0, 2.7631).unwrap()
    }

    /// The reference string plucked at p = 0.18 m with A = 0.005 m.
    fn plucked_reference_model() -> StringModel {
        let mut model = reference_model();
        let pluck = Pluck::new(
            PluckSpec {
                amplitude_m: 0.005,
                position_m: 0.18,
            },
            model.grid(),
        )
        .unwrap();
        model.apply_excitation(pluck.profile()).unwrap();
        model
    }

    /// A small string with dyadic coefficients: L = 1, Nx = 5 (Δx = 0.25), fs = 8 (Δt = 0.125), c = 1, so
    /// C = 0.5 and C² = 0.25. With γ = 2, D = 0.125.
    fn dyadic_model(damping_per_s: f64) -> StringModel {
        model(1.0, 5, 8, 1.0, damping_per_s).unwrap()
    }

    fn bits<'a>(values: impl IntoIterator<Item = &'a f64>) -> Vec<u64> {
        values.into_iter().map(|v| v.to_bits()).collect()
    }

    #[test]
    fn new_model_is_at_rest_at_step_zero() {
        let model = reference_model();
        assert_eq!(model.time_index(), 0);
        assert_eq!(model.displacement().len(), 121);
        assert!(model.displacement().iter().all(|&u| u == 0.0));
        assert_eq!(
            model.params(),
            StringParams {
                wave_speed_m_s: 240.0,
                damping_per_s: 2.7631
            }
        );
        assert_eq!(model.sample_rate().hz().get(), 48_000);
        assert_eq!(model.grid().points(), 121);
        // D = γΔt/2 = 2.7631/96000: two roundings.
        assert_close(model.damping_number(), 2.7631 / 96_000.0, 0.0, 1e-15);
    }

    #[test]
    fn unexcited_string_stays_at_rest() {
        // Exact: every operation on zeros gives exactly zero.
        let mut model = reference_model();
        for step in 0..1_000 {
            model.advance(|levels| {
                for field in [levels.prev(), levels.curr(), levels.next()] {
                    assert!(
                        field.iter().all(|&u| u == 0.0),
                        "nonzero displacement at step {step}"
                    );
                }
            });
        }
        assert_eq!(model.time_index(), 1_000);
    }

    #[test]
    fn endpoints_stay_exactly_zero() {
        // Exact: the ends are assigned 0.0 on every step, and the pluck profile is exactly 0 at both ends.
        let mut model = plucked_reference_model();
        for step in 0..5_000 {
            model.advance(|levels| {
                for (name, field) in [("curr", levels.curr()), ("next", levels.next())] {
                    let last = field.len() - 1;
                    assert!(
                        field[0] == 0.0 && field[last] == 0.0,
                        "{name} ends are {} and {} at step {step}",
                        field[0],
                        field[last]
                    );
                }
            });
        }
    }

    #[test]
    fn accepts_courant_number_at_the_limit() {
        // The reference configuration: c·Δt/Δx = 240·(1/48000)/0.005 evaluates to exactly 1 in f64.
        assert_eq!(reference_model().courant().to_bits(), 1.0_f64.to_bits());
    }

    #[test]
    fn courant_within_rounding_of_one_is_accepted_as_one() {
        // L = 0.29 m, Nx = 59, c = 240 m/s, fs = 48 kHz is mathematically at C = 1 (Δx = 0.005 m), but the
        // computed value is 1 + 1 ULP. The allowance sets it to exactly 1.
        let raw: f64 = 240.0 * (1.0 / 48_000.0) / (0.29 / 58.0);
        assert_eq!(
            raw.to_bits(),
            (1.0 + f64::EPSILON).to_bits(),
            "premise: this configuration computes 1 + 1 ULP"
        );
        let model = model(0.29, 59, 48_000, 240.0, 0.0).unwrap();
        assert_eq!(model.courant().to_bits(), 1.0_f64.to_bits());
    }

    #[test]
    fn rejects_unstable_courant_number() {
        // Nx = 122 gives C = 121/120; c = 240.01 gives C ≈ 1.00004; fs = 47,999 gives C ≈ 1.00002. Each is far
        // beyond the 4-ULP allowance.
        for (points, rate, speed) in [
            (122, 48_000, 240.0),
            (121, 48_000, 240.01),
            (121, 47_999, 240.0),
        ] {
            let err = model(0.6, points, rate, speed, 2.7631).unwrap_err();
            assert!(
                matches!(err, ParamError::Unstable { courant } if courant > 1.0),
                "Nx = {points}, fs = {rate}, c = {speed}: got {err:?}"
            );
        }
        // 121/120 to within a few roundings.
        let Err(ParamError::Unstable { courant }) = model(0.6, 122, 48_000, 240.0, 0.0) else {
            panic!("expected Unstable");
        };
        assert_close(courant, 121.0 / 120.0, 0.0, 1e-15);
    }

    #[test]
    fn rejects_courant_number_just_beyond_the_allowance() {
        // c scaled by 1 + 16ε puts C at 1 + 16 ULP (computed: 1.0000000000000036), above the 4-ULP allowance.
        let speed = 240.0 * (1.0 + 16.0 * f64::EPSILON);
        let err = model(0.6, 121, 48_000, speed, 0.0).unwrap_err();
        assert!(matches!(err, ParamError::Unstable { .. }), "got {err:?}");
    }

    #[test]
    fn rejects_courant_number_that_underflows() {
        // c = 1e-320 is positive and finite, but c·Δt underflows to zero.
        let err = model(0.6, 121, 48_000, 1e-320, 0.0).unwrap_err();
        assert!(
            matches!(err, ParamError::CourantNotPositive { courant } if courant == 0.0),
            "got {err:?}"
        );
    }

    #[test]
    fn rejects_invalid_wave_speed() {
        for speed in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let err = model(0.6, 121, 48_000, speed, 0.0).unwrap_err();
            assert!(
                matches!(err, ParamError::InvalidWaveSpeed(c) if c.to_bits() == speed.to_bits()),
                "c = {speed}: got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_invalid_damping() {
        for gamma in [-0.1, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let err = model(0.6, 121, 48_000, 240.0, gamma).unwrap_err();
            assert!(
                matches!(err, ParamError::InvalidDamping(g) if g.to_bits() == gamma.to_bits()),
                "γ = {gamma}: got {err:?}"
            );
        }
        assert!(
            model(0.6, 121, 48_000, 240.0, 0.0).is_ok(),
            "γ = 0 is valid"
        );
    }

    #[test]
    fn displacement_buffers_are_reused() {
        let mut model = plucked_reference_model();
        let mut addresses: Vec<[usize; 3]> = Vec::with_capacity(1_000);
        for _ in 0..1_000 {
            let step = model.advance(|levels| {
                [
                    levels.prev().as_ptr().addr(),
                    levels.curr().as_ptr().addr(),
                    levels.next().as_ptr().addr(),
                ]
            });
            addresses.push(step);
        }
        let distinct: HashSet<usize> = addresses.iter().flatten().copied().collect();
        assert_eq!(
            distinct.len(),
            3,
            "exactly three buffers are used over 1,000 steps"
        );
        for (k, pair) in addresses.windows(2).enumerate() {
            assert_eq!(
                pair[0][2], pair[1][1],
                "step {k}: u^(n+1) must become the next step's u^n by rotation, not by copying"
            );
        }
    }

    #[test]
    fn first_step_after_excitation_has_zero_initial_velocity() {
        // u⁰ = [0, .5, 1, .5, 0] with C²/2 = 0.125 gives u¹ = u⁰ + 0.125·δ²u⁰ = [0, .5, .875, .5, 0]. The
        // values are dyadic, so every operation is exact. Damping must not enter the first step.
        for gamma in [0.0, 2.0] {
            let mut model = dyadic_model(gamma);
            model
                .apply_excitation(array![0.0, 0.5, 1.0, 0.5, 0.0].view())
                .unwrap();
            let (ghost, u0, u1) = model.advance(|levels| {
                (
                    bits(levels.prev()),
                    bits(levels.curr()),
                    bits(levels.next()),
                )
            });
            let expected_u1 = bits(array![0.0, 0.5, 0.875, 0.5, 0.0].view());
            assert_eq!(
                u0,
                bits(array![0.0, 0.5, 1.0, 0.5, 0.0].view()),
                "γ = {gamma}"
            );
            assert_eq!(u1, expected_u1, "γ = {gamma}");
            assert_eq!(
                ghost, expected_u1,
                "the ghost level u⁻¹ equals u¹, γ = {gamma}"
            );
            assert_eq!(bits(model.displacement()), expected_u1);
            assert_eq!(model.time_index(), 1);
        }
    }

    #[test]
    fn general_step_matches_hand_computed_update() {
        // C² = 0.25, D = 0.125, so 1 − D = 0.875 and 1/(1 + D) = 8/9. From u⁰ = [0, .5, 1, .5, 0] and
        // u¹ = [0, .5, .875, .5, 0]:
        //   u²_1 = (2·0.5 − 0.875·0.5 + 0.25·(0.875 − 1 + 0))·8/9 = (17/32)·(8/9) = 17/36
        //   u²_2 = (2·0.875 − 0.875·1 + 0.25·(0.5 − 1.75 + 0.5))·8/9 = (11/16)·(8/9) = 11/18
        // Each value takes at most three roundings (the bracket is exact, then 8/9 and the product), so
        // relative 1e-14 is ample. A wrong coefficient (2, 1 − D, C² or 1/(1 + D)) changes the result by
        // more than 1%.
        let mut model = dyadic_model(2.0);
        model
            .apply_excitation(array![0.0, 0.5, 1.0, 0.5, 0.0].view())
            .unwrap();
        model.advance(|_| ());
        let u2 = model.advance(|levels| levels.next().to_vec());
        let expected = [0.0, 17.0 / 36.0, 11.0 / 18.0, 17.0 / 36.0, 0.0];
        for (i, (&actual, &expected)) in u2.iter().zip(&expected).enumerate() {
            assert!(
                (actual - expected).abs() <= 1e-14 * expected.abs(),
                "u²_{i}: expected {expected}, got {actual}"
            );
        }
        assert_eq!(model.time_index(), 2);
    }

    #[test]
    fn apply_excitation_validates_profile() {
        let mut model = dyadic_model(0.0);
        let at_rest = bits(model.displacement());

        let short = array![0.0, 1.0, 0.0];
        assert_eq!(
            model.apply_excitation(short.view()),
            Err(ProfileError::LengthMismatch {
                expected: 5,
                actual: 3
            })
        );
        assert_eq!(bits(model.displacement()), at_rest);

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let profile = array![0.0, 0.5, bad, 0.5, 0.0];
            let err = model.apply_excitation(profile.view()).unwrap_err();
            assert!(
                matches!(err, ProfileError::NonFinite { index: 2, value } if value.to_bits() == bad.to_bits()),
                "value {bad}: got {err:?}"
            );
            assert_eq!(bits(model.displacement()), at_rest);
        }

        let pinned_wrongly = array![0.1, 0.5, 1.0, 0.5, 0.0];
        assert_eq!(
            model.apply_excitation(pinned_wrongly.view()),
            Err(ProfileError::NonZeroAtBoundary {
                first: 0.1,
                last: 0.0
            })
        );
        let pinned_wrongly = array![0.0, 0.5, 1.0, 0.5, -0.2];
        assert_eq!(
            model.apply_excitation(pinned_wrongly.view()),
            Err(ProfileError::NonZeroAtBoundary {
                first: 0.0,
                last: -0.2
            })
        );
        assert_eq!(bits(model.displacement()), at_rest);

        // After the start, a rejected profile must leave u^{n−1} unchanged as well as u^n. The next step reads
        // both, so it must match a copy that never saw the call.
        model
            .apply_excitation(array![0.0, 0.5, 1.0, 0.5, 0.0].view())
            .unwrap();
        model.advance(|_| ());
        let mut untouched = model.clone();
        assert!(matches!(
            model.apply_excitation(array![0.0, f64::NAN, 0.0, 0.0, 0.0].view()),
            Err(ProfileError::NonFinite { index: 1, .. })
        ));
        let levels = |levels: &TimeLevels<'_>| {
            [
                bits(levels.prev()),
                bits(levels.curr()),
                bits(levels.next()),
            ]
        };
        assert_eq!(model.advance(levels), untouched.advance(levels));
    }

    /// Records `curr` and the central difference `next − prev` at every one of `steps` steps.
    fn trajectory(model: &mut StringModel, steps: usize) -> Vec<(Vec<f64>, Vec<f64>)> {
        (0..steps)
            .map(|_| {
                model.advance(|levels| {
                    let difference = (&levels.next() - &levels.prev()).to_vec();
                    (levels.curr().to_vec(), difference)
                })
            })
            .collect()
    }

    #[test]
    fn excitation_after_start_on_a_resting_string_delays_the_first_step_trajectory() {
        // Without damping the delayed run is bit-identical. Its ghost level is computed by the same function
        // as the first step, and the first general step reproduces u¹ exactly for these dyadic values:
        // 2I − (I + δ²I/8) + δ²I/4 = I + δ²I/8 with C² = 1/4, and every term is a short dyadic fraction.
        // Every later step then gets identical inputs.
        let profile = array![0.0, 0.5, 1.0, 0.5, 0.0];
        let mut fresh = dyadic_model(0.0);
        fresh.apply_excitation(profile.view()).unwrap();
        let mut delayed = dyadic_model(0.0);
        for _ in 0..3 {
            delayed.advance(|_| ());
        }
        delayed.apply_excitation(profile.view()).unwrap();
        let expected = trajectory(&mut fresh, 40);
        let actual = trajectory(&mut delayed, 40);
        for (step, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
            assert_eq!(bits(&actual.0), bits(&expected.0), "u at step {step}");
            assert_eq!(
                bits(&actual.1),
                bits(&expected.1),
                "velocity at step {step}"
            );
        }
    }

    #[test]
    fn excitation_while_moving_adds_a_delayed_pluck_without_changing_velocity() {
        // A pluck P at step 0 and a pluck Q at step 3, with damping (D = 1/8), must equal P alone plus Q alone
        // delayed by 3 steps. In exact arithmetic the scheme is linear, so the two agree exactly; the
        // tolerance only covers rounding. Values are O(1), each step rounds about six operations per point,
        // and the scheme with C = 1/2 and D > 0 does not amplify errors, so 43 steps stay below
        // 43·6·2ε·max|u| ≈ 6e-14·max|u|. The bound 1e-13 is far below the size of any physics error: adding Q
        // to u^n alone gives a velocity change of order 1 at step 3.
        let p = array![0.0, 0.25, 0.5, 1.0, 0.0];
        let q = array![0.0, -0.75, 0.5, 0.25, 0.0];
        let mut combined = dyadic_model(2.0);
        combined.apply_excitation(p.view()).unwrap();
        let mut before = trajectory(&mut combined, 3);
        combined.apply_excitation(q.view()).unwrap();
        before.extend(trajectory(&mut combined, 40));

        let mut p_alone = dyadic_model(2.0);
        p_alone.apply_excitation(p.view()).unwrap();
        let p_alone = trajectory(&mut p_alone, 43);
        let mut q_alone = dyadic_model(2.0);
        q_alone.apply_excitation(q.view()).unwrap();
        let q_alone = trajectory(&mut q_alone, 40);

        for (step, (actual, p_step)) in before.iter().zip(&p_alone).enumerate() {
            // Exact: the excitation never touches the ends of u^{n−1}, and the profile is zero there.
            assert!(
                actual.0[0] == 0.0 && actual.0[4] == 0.0,
                "ends at step {step}"
            );
            let q_step = step.checked_sub(3).map(|k| &q_alone[k]);
            for i in 0..5 {
                let q_u = q_step.map_or(0.0, |q| q.0[i]);
                let q_velocity = q_step.map_or(0.0, |q| q.1[i]);
                assert_close(actual.0[i], p_step.0[i] + q_u, 1e-13, 0.0);
                assert_close(actual.1[i], p_step.1[i] + q_velocity, 1e-13, 0.0);
            }
        }
        // At the step of the second pluck, Q's own velocity is exactly zero, so the velocity is P's alone.
        assert!(q_alone[0].1.iter().all(|&d| d == 0.0));
    }

    #[test]
    fn apply_excitation_twice_at_step_zero_adds_profiles() {
        // Exact: 0 + I + I = 2I for these dyadic values.
        let mut model = dyadic_model(0.0);
        let profile = array![0.0, 0.25, 0.5, 0.75, 0.0];
        model.apply_excitation(profile.view()).unwrap();
        model.apply_excitation(profile.view()).unwrap();
        assert_eq!(
            bits(model.displacement()),
            bits(array![0.0, 0.5, 1.0, 1.5, 0.0].view())
        );
    }

    #[test]
    fn negative_zero_at_the_ends_is_accepted() {
        // A pluck with negative amplitude evaluates to −0.0 at the ends, which is a valid fixed end.
        let mut model = dyadic_model(0.0);
        assert_eq!(
            model.apply_excitation(array![-0.0, -0.5, -1.0, -0.5, -0.0].view()),
            Ok(())
        );
    }
}
