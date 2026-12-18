//! Transduction through the whole simulation: silence, endpoint pickups, independent observers, read-only
//! observation, temporal alignment, the initial conditions and the fundamental period.

use realsim::simulation::{Recording, Simulation, SimulationConfig};
use realsim::transduction::{Quantity, TransducerSpec};

use crate::common::{assert_close, reference_with};

/// The reference time step, 1/48,000 s.
const DT_S: f64 = 1.0 / 48_000.0;

fn pickup(quantity: Quantity, position_m: f64) -> TransducerSpec {
    TransducerSpec {
        quantity,
        sensitivity: 1.0,
        position_m,
    }
}

/// One pickup per quantity, all at `position_m`, in the order of [`Quantity::ALL`].
fn all_at(position_m: f64) -> Vec<TransducerSpec> {
    Quantity::ALL
        .map(|quantity| pickup(quantity, position_m))
        .to_vec()
}

fn run(config: &SimulationConfig) -> Vec<Recording> {
    Simulation::new(config).expect("valid configuration").run()
}

fn bits(samples: &[f64]) -> Vec<u64> {
    samples.iter().map(|s| s.to_bits()).collect()
}

fn max_abs(samples: &[f64]) -> f64 {
    samples.iter().fold(0.0, |m, s| m.max(s.abs()))
}

/// M1 and T2 at the simulation level: an unexcited string produces silence on every pickup.
#[test]
fn unexcited_simulation_is_silent() {
    let mut config = reference_with(0.05, all_at(0.15));
    config.plucks.clear();
    let recordings = run(&config);
    assert_eq!(recordings.len(), 3);
    for recording in &recordings {
        assert_eq!(recording.samples.len(), 2_400);
        // Exact: arithmetic on zeros gives exact zeros.
        assert!(
            recording.samples.iter().all(|&s| s == 0.0),
            "{} is not silent",
            recording.quantity
        );
    }
}

/// T3: a pickup at either fixed end produces exactly zero signal, for every quantity.
#[test]
fn endpoint_pickups_are_silent() {
    let pickups: Vec<TransducerSpec> = [0.0, 0.6].into_iter().flat_map(all_at).collect();
    let recordings = run(&reference_with(0.1, pickups));
    assert_eq!(recordings.len(), 6);
    for recording in &recordings {
        // Exact: the boundary values are exactly 0.0 at every step, including the ghost level at n = 0.
        assert!(
            recording.samples.iter().all(|&s| s == 0.0),
            "{} pickup at an end is not silent",
            recording.quantity
        );
    }
}

/// T4: transducers observe one simulation independently: the result does not depend on which other
/// transducers are present or on their order.
#[test]
fn transducers_observe_the_same_simulation_independently() {
    let pickups = vec![
        pickup(Quantity::Displacement, 0.15),
        pickup(Quantity::Velocity, 0.2),
        pickup(Quantity::Acceleration, 0.45),
    ];
    let together = run(&reference_with(0.1, pickups.clone()));
    assert_eq!(together.len(), 3);

    // Exact: the physics is deterministic, and each sample is computed by the same operations in the same
    // order whatever else observes the string.
    for (spec, recording) in pickups.iter().zip(&together) {
        let alone = run(&reference_with(0.1, vec![*spec]));
        assert_eq!(alone.len(), 1);
        assert_eq!(alone[0].quantity, recording.quantity);
        assert_eq!(
            bits(&alone[0].samples),
            bits(&recording.samples),
            "{} alone differs from {0} observed together",
            spec.quantity
        );
    }

    let reversed: Vec<TransducerSpec> = pickups.iter().rev().copied().collect();
    let reversed = run(&reference_with(0.1, reversed));
    for (forward, backward) in together.iter().zip(reversed.iter().rev()) {
        assert_eq!(forward.quantity, backward.quantity);
        assert_eq!(bits(&forward.samples), bits(&backward.samples));
    }
}

/// T5: observing the string does not change its state.
#[test]
fn observing_does_not_change_the_physics() {
    let unobserved_config = reference_with(0.1, Vec::new());
    let observed_config = reference_with(0.1, all_at(0.15));
    let mut unobserved = Simulation::new(&unobserved_config).unwrap();
    let mut observed = Simulation::new(&observed_config).unwrap();
    assert_eq!(unobserved.render(4_800), Vec::new());
    assert_eq!(observed.render(4_800).len(), 3);

    assert_eq!(unobserved.model().time_index(), 4_800);
    assert_eq!(observed.model().time_index(), 4_800);
    // Exact: with or without observers, the model performs the same operations.
    let state = |simulation: &Simulation| -> Vec<u64> {
        simulation
            .model()
            .displacement()
            .iter()
            .map(|u| u.to_bits())
            .collect()
    };
    assert_eq!(state(&unobserved), state(&observed));
    assert!(
        state(&observed).iter().any(|&u| u != 0),
        "the plucked string must have moved"
    );
}

/// T6: velocity and acceleration refer to the same instant as displacement: they are the central
/// differences of the displacement recording around the same sample.
#[test]
fn velocity_and_acceleration_are_aligned_with_displacement() {
    let recordings = run(&reference_with(0.1, all_at(0.15)));
    let [d, v, a] = [0, 1, 2].map(|k| recordings[k].samples.as_slice());
    assert_eq!(
        recordings.iter().map(|r| r.quantity).collect::<Vec<_>>(),
        Quantity::ALL
    );
    assert!(d.len() == 4_800 && v.len() == 4_800 && a.len() == 4_800);

    // With K = 1, the recordings and these differences differ only in the order of a few operations, a few
    // ULP. A one-step misalignment errs by about ωΔt ≈ 2.6% of the amplitude, so 1e-12 of the peak separates
    // the two by ten orders of magnitude.
    let v_tol = 1e-12 * max_abs(v);
    let a_tol = 1e-12 * max_abs(a);
    for n in 1..d.len() - 1 {
        let central_velocity = (d[n + 1] - d[n - 1]) / (2.0 * DT_S);
        let central_acceleration = (d[n + 1] - 2.0 * d[n] + d[n - 1]) / (DT_S * DT_S);
        assert_close(v[n], central_velocity, v_tol, 0.0);
        assert_close(a[n], central_acceleration, a_tol, 0.0);
    }
}

/// T6 at the end of a run: the last sample, n = Nt − 1, is computed like every other. Its central differences
/// use the extra displacement field beyond the last sampled step, so a run of `Nt` samples equals the first
/// `Nt` samples of a render one sample longer, on every pickup. A last sample computed differently, for
/// example with a one-sided difference, breaks this.
#[test]
fn last_sample_matches_a_longer_render() {
    let config = reference_with(0.01, all_at(0.15));
    let short = run(&config);
    let mut longer = Simulation::new(&config).unwrap();
    let nt = longer.sample_count();
    let long = longer.render(nt + 1);

    assert_eq!(nt, 480);
    assert_eq!(short.len(), 3);
    assert_eq!(long.len(), 3);
    for (short, long) in short.iter().zip(&long) {
        assert_eq!(short.quantity, long.quantity);
        assert_eq!(short.samples.len(), nt);
        assert_eq!(long.samples.len(), nt + 1);
        // Exact: both runs perform the same operations up to sample Nt − 1.
        assert_eq!(
            bits(&short.samples),
            bits(&long.samples[..nt]),
            "{} run differs from the longer render",
            short.quantity
        );
        assert!(
            short.samples[nt - 1] != 0.0,
            "{}: the last sample must carry signal for the comparison to mean anything",
            short.quantity
        );
    }
}

/// T6 and E5(c): the first samples reproduce the spec's initial conditions: `u⁰ = I(x)`, `v⁰ = 0` and
/// `a⁰ = c²·δ²u⁰/Δx²`.
#[test]
fn initial_samples_match_spec_initial_conditions() {
    // The pluck and the pickups are both at p = 0.18 m = x₃₆, the kink of the triangle.
    let (amplitude, position, length, speed, dx) = (0.005, 0.18, 0.6, 240.0, 0.005);
    let recordings = run(&reference_with(0.01, all_at(position)));
    let [d0, v0, a0] = [0, 1, 2].map(|k| recordings[k].samples[0]);

    // At a grid point that coincides with p, I = A, within the few-ULP derivation of the excitation tests.
    assert_close(d0, amplitude, 0.0, 1e-12);
    // Exact: the ghost level makes u⁻¹ = u¹, so the central difference has identical operands.
    assert!(v0 == 0.0, "initial velocity sample is {v0}");
    // By hand, at the kink: u₃₅ = A(1 − Δx/p) and u₃₇ = A(1 − Δx/(L − p)), so
    // δ²u⁰ = −A·Δx·(1/p + 1/(L − p)) and a⁰ = −c²·A·(1/p + 1/(L − p))/Δx ≈ −457,142.857 m/s².
    let expected = -speed * speed * amplitude * (1.0 / position + 1.0 / (length - position)) / dx;
    // The ghost form 2(u¹ − u⁰)/Δt² and the spec form differ only by the rounding of u¹ − u⁰, about
    // 4ε·A/Δt², and A/Δt² = A·c²/Δx² at C = 1. 1e-12·A·c²/Δx² ≈ 1.2e-5 m/s² covers that with a wide margin.
    assert_close(
        a0,
        expected,
        1e-12 * amplitude * speed * speed / (dx * dx),
        0.0,
    );
}

/// M9 end to end: the reference displacement repeats every 2L/c = 5 ms = 240 samples.
#[test]
fn reference_displacement_repeats_at_the_fundamental_period() {
    let recordings = run(&reference_with(
        0.1,
        vec![pickup(Quantity::Displacement, 0.15)],
    ));
    let d = &recordings[0].samples;
    // The mean lagged product, so lags with fewer overlapping samples are not penalised.
    let autocorrelation = |lag: usize| -> f64 {
        let overlap = d.len() - lag;
        let sum: f64 = d[..overlap].iter().zip(&d[lag..]).map(|(a, b)| a * b).sum();
        sum / f64::from(u32::try_from(overlap).unwrap())
    };
    let best = (160..=400)
        .max_by(|&a, &b| autocorrelation(a).total_cmp(&autocorrelation(b)))
        .unwrap();
    // Integer lags resolve the period to ±1 sample, about 0.4%.
    assert!(
        (239..=241).contains(&best),
        "autocorrelation peaks at lag {best}, expected 240"
    );
}
