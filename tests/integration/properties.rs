//! Property-based tests: invariants that hold for every valid input, and error contracts for invalid ones.
//!
//! Valid domains are generated directly, never by filtering. Every property uses a fixed seed.

use proptest::prelude::*;
use realsim::excitation::{Pluck, PluckError, PluckSpec};
use realsim::grid::{SampleRate, SpatialGrid};
use realsim::model::{StringModel, StringParams};
use realsim::output::{Normalization, OutputError, PeakTarget, prepare};
use realsim::simulation::{Simulation, SimulationConfig, SimulationError};
use realsim::transduction::TransducerError;
use realsim::{grid::GridError, model::ParamError};

use crate::common::{discrete_energy, nearest_f32, proptest_config};

/// A grid with `L ∈ [0.1, 2]` m and `Nx ∈ [3, 200]`.
fn grid() -> impl Strategy<Value = SpatialGrid> {
    (0.1f64..=2.0, 3_usize..=200).prop_map(|(length, points)| {
        SpatialGrid::new(length, points).expect("valid by construction")
    })
}

/// A grid and a pluck on it, with `p ∈ [0.02L, 0.98L]` and `A ∈ [−0.01, 0.01]` m.
fn grid_and_pluck() -> impl Strategy<Value = (SpatialGrid, PluckSpec)> {
    (grid(), 0.02f64..=0.98, -0.01f64..=0.01).prop_map(|(grid, fraction, amplitude)| {
        let spec = PluckSpec {
            amplitude_m: amplitude,
            position_m: fraction * grid.length_m(),
        };
        (grid, spec)
    })
}

/// A stable, plucked string: `L ∈ [0.1, 2]` m, `Nx ∈ [3, 200]`, `fs ∈ [8, 96]` kHz, `γ ∈ [0, 20]` 1/s,
/// `p ∈ [0.02L, 0.98L]`, `A ∈ [−0.01, 0.01]` m, and a target Courant number `C* ∈ [0.05, 1]`, from which the
/// wave speed is set as `c = C*·Δx·fs`.
///
/// Returns the model and the amplitude `A`.
fn stable_plucked_model() -> impl Strategy<Value = (StringModel, f64)> {
    (
        grid_and_pluck(),
        8_000_u32..=96_000,
        0.05f64..=1.0,
        0.0f64..=20.0,
    )
        .prop_map(|((grid, pluck), rate, target_courant, damping_per_s)| {
            let params = StringParams {
                wave_speed_m_s: target_courant * grid.dx_m() * f64::from(rate),
                damping_per_s,
            };
            // Five roundings, ≤ 2.5ε relative, inside D6's 4ε: two here (C*·Δx·fs) and three in the model
            // (c·(1/fs)/Δx). So the computed C is at most 1 + 2.5ε, and the model accepts it.
            let rate = SampleRate::new(rate).expect("positive rate");
            let mut model = StringModel::new(grid, rate, params).expect("stable by construction");
            let profile = Pluck::new(pluck, model.grid()).expect("valid pluck");
            model
                .apply_excitation(profile.profile())
                .expect("profile matches the grid");
            (model, pluck.amplitude_m)
        })
}

/// Any finite sample, of either sign, from subnormal up to `f64::MAX`, including values beyond the f32 range.
fn finite_sample() -> impl Strategy<Value = f64> {
    use proptest::num::f64::{NEGATIVE, NORMAL, POSITIVE, SUBNORMAL, ZERO};
    POSITIVE | NEGATIVE | NORMAL | SUBNORMAL | ZERO
}

/// A nonzero sample of either sign with a magnitude between 1e-300 and 1e301.
fn wide_sample() -> impl Strategy<Value = f64> {
    (-300.0f64..=300.0, 1.0f64..10.0, any::<bool>()).prop_map(|(exponent, mantissa, negative)| {
        let magnitude = mantissa * 10f64.powf(exponent);
        if negative { -magnitude } else { magnitude }
    })
}

/// An f64 exactly halfway between two adjacent f32 values near 0.95 (0x1.e66665p-1), which rounds down to
/// the even one, 0.9499999284744263. An f64 result even one ULP above it rounds up to the next f32, so this
/// target makes a one-ULP overshoot of the target visible in the f32 output.
const F32_MIDPOINT_TARGET: f64 = 0.949_999_958_276_748_7;

/// A peak target level in (0, 1], including the default, full scale and an f32 rounding midpoint.
fn target_level() -> impl Strategy<Value = f64> {
    prop_oneof![
        Just(1.0),
        Just(0.95),
        Just(F32_MIDPOINT_TARGET),
        1e-6f64..=1.0
    ]
}

/// A configuration parameter that takes a real number.
#[derive(Debug, Clone, Copy)]
enum Parameter {
    Length,
    WaveSpeed,
    Damping,
    Duration,
    PluckAmplitude,
    PluckPosition,
    PluckTime,
    Sensitivity,
    PickupPosition,
}

/// NaN or an infinity.
fn non_finite() -> impl Strategy<Value = f64> {
    prop_oneof![Just(f64::NAN), Just(f64::INFINITY), Just(f64::NEG_INFINITY)]
}

/// A parameter and a value it must reject: non-finite for every parameter, and negative for those that must
/// be positive or non-negative. A finite negative amplitude or sensitivity is valid, so those only get
/// non-finite values.
fn invalid_parameter() -> impl Strategy<Value = (Parameter, f64)> {
    let sign_restricted = prop_oneof![
        Just(Parameter::Length),
        Just(Parameter::WaveSpeed),
        Just(Parameter::Damping),
        Just(Parameter::Duration),
        Just(Parameter::PluckPosition),
        Just(Parameter::PluckTime),
        Just(Parameter::PickupPosition),
    ];
    let any_sign = prop_oneof![
        Just(Parameter::PluckAmplitude),
        Just(Parameter::Sensitivity)
    ];
    prop_oneof![
        (sign_restricted, prop_oneof![non_finite(), -1e6f64..=-1e-9]),
        (any_sign, non_finite()),
    ]
}

/// A position that is not strictly inside `(0, length)`: NaN, the infinities, the ends, or beyond them.
fn position_outside(length: f64) -> impl Strategy<Value = f64> {
    prop_oneof![
        Just(f64::NAN),
        Just(f64::INFINITY),
        Just(f64::NEG_INFINITY),
        Just(0.0),
        Just(-0.0),
        Just(length),
        -1e3f64..=0.0,
        // f ≥ 1 gives f·L ≥ L, because rounding is monotone.
        (1.0f64..=1e3).prop_map(move |factor| factor * length),
    ]
}

/// Any amplitude: mostly finite, sometimes NaN or infinite.
fn any_amplitude() -> impl Strategy<Value = f64> {
    prop_oneof![
        Just(f64::NAN),
        Just(f64::INFINITY),
        Just(f64::NEG_INFINITY),
        -1.0f64..=1.0,
    ]
}

proptest! {
    #![proptest_config(proptest_config(256))]

    /// E1, E2: one value per grid point, exact zeros at both ends, and no value beyond the amplitude.
    #[test]
    fn pluck_profile_is_pinned_and_bounded((grid, spec) in grid_and_pluck()) {
        let pluck = Pluck::new(spec, &grid).unwrap();
        let profile = pluck.profile();
        prop_assert_eq!(profile.len(), grid.points());
        // Exact: x_0 = 0 and x_(Nx−1) = L exactly, so both ends evaluate to ±0.
        prop_assert!(profile[0] == 0.0, "first point is {}", profile[0]);
        prop_assert!(profile[grid.last_index()] == 0.0, "last point is {}", profile[grid.last_index()]);
        // Exact bound: IEEE rounding is monotone. For x ≤ p, fl(x/p) ≤ 1. For x > p, fl(L − x) ≤ fl(L − p),
        // so the ratio rounds to at most 1. Either way |I_i| ≤ |A| with no tolerance.
        for (i, &value) in profile.iter().enumerate() {
            prop_assert!(
                value.abs() <= spec.amplitude_m.abs(),
                "I_{} = {} exceeds |A| = {}", i, value, spec.amplitude_m.abs()
            );
        }
    }

    /// E3: when p lies on grid point k, I_k is the amplitude.
    #[test]
    fn pluck_on_grid_point_reaches_amplitude(
        (length, points, k) in (0.1f64..=2.0, 3_u32..=400)
            .prop_flat_map(|(length, points)| (Just(length), Just(points), 1..=points - 2)),
        amplitude in -0.01f64..=0.01,
    ) {
        let grid = SpatialGrid::new(length, usize::try_from(points).unwrap()).unwrap();
        // p = L·k/(Nx − 1) is computed differently from the library's x_k = k·(L/(Nx − 1)), so the two differ
        // by a few ULP of p. I has slope A/p or A/(L − p), and L/min(p, L − p) ≤ Nx − 1 ≤ 399, so the error is
        // at most a few ε·399 ≈ 4·2.2e-16·399 ≈ 3.5e-13 relative, inside 1e-12. A one-point shift is off by at
        // least 1/(Nx − 1) ≈ 0.25%.
        let position = length * f64::from(k) / f64::from(points - 1);
        let spec = PluckSpec { amplitude_m: amplitude, position_m: position };
        let pluck = Pluck::new(spec, &grid).unwrap();
        let peak = pluck.profile()[usize::try_from(k).unwrap()];
        let tol = 1e-12 * amplitude.abs();
        prop_assert!((peak - amplitude).abs() <= tol, "I_k = {} but A = {} (tol {:e})", peak, amplitude, tol);
    }

    /// E6: invalid amplitudes and positions return errors, never panic.
    #[test]
    fn invalid_pluck_inputs_return_errors_without_panicking(
        (grid, position) in grid().prop_flat_map(|grid| (Just(grid), position_outside(grid.length_m()))),
        amplitude in any_amplitude(),
    ) {
        let spec = PluckSpec { amplitude_m: amplitude, position_m: position };
        let err = Pluck::new(spec, &grid).unwrap_err();
        // The amplitude is checked first.
        if amplitude.is_finite() {
            prop_assert!(matches!(err, PluckError::PositionOutsideString { .. }), "got {:?}", err);
        } else {
            prop_assert!(matches!(err, PluckError::NonFiniteAmplitude(_)), "got {:?}", err);
        }
    }
}

proptest! {
    #![proptest_config(proptest_config(64))]

    /// M2: both ends stay exactly zero for any stable configuration.
    #[test]
    fn endpoints_stay_zero_for_any_stable_configuration((mut model, _) in stable_plucked_model()) {
        for step in 0..300 {
            let ends = model.advance(|levels| {
                let next = levels.next();
                (next[0], next[next.len() - 1])
            });
            // Exact: the ends are assigned 0.0 on every step.
            prop_assert!(ends.0 == 0.0 && ends.1 == 0.0, "step {}: ends are {:?}", step, ends);
        }
    }

    /// M5: the discrete energy never increases, with or without damping, for any stable configuration.
    #[test]
    fn discrete_energy_never_increases((mut model, amplitude) in stable_plucked_model()) {
        let courant = model.courant();
        let e0 = model.advance(|levels| discrete_energy(levels, courant));
        let mut previous = e0;
        for step in 1..300 {
            let e = model.advance(|levels| discrete_energy(levels, courant));
            // Allow the rounding of one energy evaluation: Nx ≤ 200 terms give about 200·ε ≈ 4e-14·E.
            prop_assert!(
                e <= previous + 1e-12 * e0,
                "step {}: energy grew from {:e} to {:e} (A = {})", step, previous, e, amplitude
            );
            previous = e;
        }
    }
}

proptest! {
    #![proptest_config(proptest_config(512))]

    /// O3: prepared output is always finite. The only error for finite input is a sample beyond the f32
    /// range, and only without normalization.
    #[test]
    fn prepared_output_is_finite(
        samples in prop::collection::vec(finite_sample(), 0..64),
        normalize in any::<bool>(),
    ) {
        let normalization = if normalize { Normalization::default() } else { Normalization::Disabled };
        match prepare(&samples, normalization) {
            Ok(prepared) => {
                prop_assert_eq!(prepared.len(), samples.len());
                prop_assert!(prepared.iter().all(|s| s.is_finite()), "{:?}", prepared);
            }
            Err(OutputError::SampleOutOfRange { index, value }) => {
                prop_assert!(!normalize, "normalized samples are always in range");
                prop_assert!(value.abs() > f64::from(f32::MAX));
                prop_assert_eq!(value.to_bits(), samples[index].to_bits());
                prop_assert!(samples[..index].iter().all(|v| v.abs() <= f64::from(f32::MAX)));
            }
            Err(other) => prop_assert!(false, "unexpected error {:?}", other),
        }
    }

    /// O4: the normalized peak is exactly the target, and no sample exceeds it.
    #[test]
    fn normalized_peak_equals_target_and_bounds_all_samples(
        samples in prop::collection::vec(wide_sample(), 1..64),
        level in target_level(),
    ) {
        let target = PeakTarget::new(level).unwrap();
        let prepared = prepare(&samples, Normalization::Peak(target)).unwrap();
        prop_assert_eq!(prepared.len(), samples.len());
        // Exact: with s = target·(v/peak), monotone IEEE rounding gives |s| ≤ target in f64 and maps the peak
        // to exactly target. f32 rounding is monotone too, so |s_f32| ≤ fl32(target), with equality at the peak.
        let target_f32 = nearest_f32(level);
        for (i, s) in prepared.iter().enumerate() {
            prop_assert!(s.abs() <= target_f32, "sample {} is {}, beyond {}", i, s, target_f32);
        }
        let peak = prepared.iter().fold(0.0_f32, |max, s| max.max(s.abs()));
        prop_assert_eq!(peak.to_bits(), target_f32.to_bits());
    }
}

proptest! {
    #![proptest_config(proptest_config(256))]

    /// M8: every invalid physical parameter, NaN, ±∞ or a negative value where the sign is restricted, is
    /// rejected with its own error, and nothing panics.
    #[test]
    fn invalid_parameters_are_rejected_without_panicking((parameter, value) in invalid_parameter()) {
        let mut config = SimulationConfig { duration_s: 0.01, ..SimulationConfig::reference() };
        match parameter {
            Parameter::Length => config.length_m = value,
            Parameter::WaveSpeed => config.string.wave_speed_m_s = value,
            Parameter::Damping => config.string.damping_per_s = value,
            Parameter::Duration => config.duration_s = value,
            Parameter::PluckAmplitude => config.plucks[0].pluck.amplitude_m = value,
            Parameter::PluckPosition => config.plucks[0].pluck.position_m = value,
            Parameter::PluckTime => config.plucks[0].time_s = value,
            Parameter::Sensitivity => config.transducers[1].sensitivity = value,
            Parameter::PickupPosition => config.transducers[1].position_m = value,
        }
        let err = Simulation::new(&config).unwrap_err();
        let expected = match parameter {
            Parameter::Length => matches!(err, SimulationError::Grid(GridError::InvalidLength(_))),
            Parameter::WaveSpeed => matches!(err, SimulationError::Model(ParamError::InvalidWaveSpeed(_))),
            Parameter::Damping => matches!(err, SimulationError::Model(ParamError::InvalidDamping(_))),
            Parameter::Duration => matches!(err, SimulationError::InvalidDuration(_)),
            Parameter::PluckAmplitude => matches!(
                err,
                SimulationError::Excitation { index: 0, source: PluckError::NonFiniteAmplitude(_) }
            ),
            Parameter::PluckPosition => matches!(
                err,
                SimulationError::Excitation { index: 0, source: PluckError::PositionOutsideString { .. } }
            ),
            Parameter::PluckTime => matches!(err, SimulationError::InvalidPluckTime { index: 0, .. }),
            Parameter::Sensitivity => matches!(
                err,
                SimulationError::Transducer { index: 1, source: TransducerError::NonFiniteSensitivity(_) }
            ),
            Parameter::PickupPosition => matches!(
                err,
                SimulationError::Transducer { index: 1, source: TransducerError::PositionOutsideString { .. } }
            ),
        };
        prop_assert!(expected, "{:?} = {}: got {:?}", parameter, value, err);
    }
}
