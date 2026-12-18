//! Physics verification of the string model: symmetry, energy, damping, stability, frequency and convergence.
//!
//! Each test compares the scheme with an exact discrete invariant or an analytic result, so its tolerance
//! only has to cover rounding or a known, derived discretisation error.

use std::f64::consts::PI;

use ndarray::Array1;

use realsim::simulation::{Simulation, SimulationConfig};

use crate::common::{
    assert_close, discrete_energy, fundamental_mode_amplitude, pluck, previous_discrete_energy,
    slice, string_model, zero_crossing_frequency,
};

/// The reference amplitude A, in metres.
const AMPLITUDE_M: f64 = 0.005;
/// The reference damping γ, in 1/s (T60 ≈ 5 s).
const DAMPING_PER_S: f64 = 2.7631;

/// E5(b): at C = 1 the scheme reproduces d'Alembert's solution exactly. With zero initial velocity that is
/// `u_i^n = ½(ũ(i + n) + ũ(i − n))`, where `ũ` is the odd, 2(Nx − 1)-periodic extension of `u⁰`.
///
/// A nonzero initial velocity adds a term `½(V(i + n) − V(i − n))` that vanishes only at multiples of
/// Nx − 1 steps, so the test checks every step of one full period. Checking only the half period would prove
/// nothing about the velocity: there `u_i = −u⁰_{Nx−1−i}` holds for any initial velocity.
#[test]
fn undamped_pluck_follows_dalembert_with_zero_initial_velocity() {
    let mut model = string_model(0.6, 121, 48_000, 240.0, 0.0);
    let u0 = pluck(&mut model, AMPLITUDE_M, 0.18);
    let intervals: i64 = 120;
    let extended = |j: i64| {
        let r = j.rem_euclid(2 * intervals);
        if r <= intervals {
            u0[usize::try_from(r).unwrap()]
        } else {
            -u0[usize::try_from(2 * intervals - r).unwrap()]
        }
    };
    for n in 0..2 * intervals {
        let u = model.advance(|levels| levels.curr().to_vec());
        for (i, &u_i) in (0_i64..).zip(&u) {
            let expected = f64::midpoint(extended(i + n), extended(i - n));
            // At most 240 steps × a few ε·A of rounding each, about 2e-13·A; the scheme is stable, so rounding
            // grows at most linearly. 1e-12·A leaves a 5× margin, while a nonzero initial velocity or a wrong
            // first step errs by O(A·C²) within one step.
            assert_close(u_i, expected, 1e-12 * AMPLITUDE_M, 0.0);
        }
    }
}

/// M3: a pluck at the centre stays mirror-symmetric, at C = 1 and at C = 0.8.
#[test]
fn symmetric_pluck_keeps_field_symmetric() {
    // Nx = 121 gives C = 1; Nx = 97 gives Δx = 0.00625 m and C = 0.8. p = 0.3 m = L/2 in both.
    for points in [121, 97] {
        let mut model = string_model(0.6, points, 48_000, 240.0, DAMPING_PER_S);
        pluck(&mut model, AMPLITUDE_M, 0.3);
        for step in 0..2_000 {
            let next = model.advance(|levels| levels.next().to_vec());
            // The asymmetry starts at about ε·A, because x_i and L − x_{Nx−1−i} round differently. The scheme
            // is stable, so it grows at most linearly: 2,000 steps × 4ε·A ≈ 2e-12·A, inside 1e-11·A. A stencil
            // index error gives an O(A) asymmetry.
            for (i, &u_i) in next.iter().enumerate() {
                let mirrored = next[points - 1 - i];
                assert!(
                    (u_i - mirrored).abs() <= 1e-11 * AMPLITUDE_M,
                    "Nx = {points}, step {step}: u_{i} = {u_i} but its mirror is {mirrored}"
                );
            }
        }
    }
}

/// M4: without damping, the discrete energy is conserved.
#[test]
fn undamped_energy_is_conserved() {
    for points in [121, 97] {
        let mut model = string_model(0.6, points, 48_000, 240.0, 0.0);
        pluck(&mut model, AMPLITUDE_M, 0.18);
        let courant = model.courant();
        let e0 = model.advance(|levels| discrete_energy(levels, courant));
        for step in 1..10_000 {
            let e = model.advance(|levels| discrete_energy(levels, courant));
            // Each evaluation sums Nx terms (about Nx·ε ≈ 3e-14 relative), and the state drifts by about
            // n·ε ≈ 2e-12 after 10⁴ steps. 1e-10 leaves a 30× margin.
            assert!(
                (e - e0).abs() <= 1e-10 * e0,
                "Nx = {points}, step {step}: energy {e:e} drifted from {e0:e}"
            );
        }
    }
}

/// M4, with damping: every step loses exactly the energy the damping term removes,
/// `E^{n+½} − E^{n−½} = −D·Σ_interior (u^{n+1} − u^{n−1})²`.
#[test]
fn energy_balance_matches_damping_term() {
    let mut model = string_model(0.6, 121, 48_000, 240.0, DAMPING_PER_S);
    pluck(&mut model, AMPLITUDE_M, 0.18);
    let courant = model.courant();
    // D = γΔt/2, computed here from the inputs rather than read back from the model.
    let damping = DAMPING_PER_S / (2.0 * 48_000.0);
    let e0 = model.advance(|levels| discrete_energy(levels, courant));
    for step in 1..5_000 {
        let (change, dissipated) = model.advance(|levels| {
            let change =
                discrete_energy(levels, courant) - previous_discrete_energy(levels, courant);
            let prev = slice(levels.prev());
            let next = slice(levels.next());
            let last = next.len() - 1;
            let squares: f64 = next[1..last]
                .iter()
                .zip(&prev[1..last])
                .map(|(a, b)| (a - b).powi(2))
                .sum();
            (change, -damping * squares)
        });
        // Each side carries the rounding of Nx-term sums, about Nx·ε·E ≈ 3e-14·E. The dissipation per step is
        // about 1e-4·E, so a wrong D (for example γΔt instead of γΔt/2) fails by orders of magnitude.
        assert_close(change, dissipated, 1e-12 * e0, 0.0);
        assert!(
            dissipated <= 0.0,
            "step {step}: the damping term must remove energy"
        );
    }
}

/// M5: with damping, the discrete energy never increases.
#[test]
fn damped_energy_never_increases() {
    for points in [121, 97] {
        let mut model = string_model(0.6, points, 48_000, 240.0, DAMPING_PER_S);
        pluck(&mut model, AMPLITUDE_M, 0.18);
        let courant = model.courant();
        let e0 = model.advance(|levels| discrete_energy(levels, courant));
        let mut previous = e0;
        for step in 1..10_000 {
            let e = model.advance(|levels| discrete_energy(levels, courant));
            // Allow the rounding of one energy evaluation, about Nx·ε·E ≈ 3e-14·E (see the balance test).
            assert!(
                e <= previous + 1e-12 * e0,
                "Nx = {points}, step {step}: energy grew from {previous:e} to {e:e}"
            );
            previous = e;
        }
        assert!(
            previous < e0,
            "Nx = {points}: damping must remove energy over 10,000 steps"
        );
    }
}

/// M5: the oscillation envelope at the pickup point decays from each period to the next.
#[test]
fn damped_envelope_decays_period_over_period() {
    // One period is 2L/c = 5 ms = 240 steps. The expected decrease per period is 1 − e^{−γ·T/2} ≈ 0.7%, far
    // above rounding, so the comparison is strict. 200 periods make 1 s.
    let mut model = string_model(0.6, 121, 48_000, 240.0, DAMPING_PER_S);
    pluck(&mut model, AMPLITUDE_M, 0.18);
    let pickup = 30; // x = 0.15 m
    let peaks: Vec<f64> = (0..200)
        .map(|_| {
            (0..240)
                .map(|_| model.advance(|levels| levels.curr()[pickup].abs()))
                .fold(0.0, f64::max)
        })
        .collect();
    for (period, pair) in peaks.windows(2).enumerate() {
        assert!(
            pair[1] < pair[0],
            "period {}: peak {} did not decay below {}",
            period + 1,
            pair[1],
            pair[0]
        );
    }
}

/// M6: the decay time measured from the energy agrees with T60 = 2·ln(1000)/γ.
#[test]
fn measured_decay_time_matches_configured_damping() {
    // Each mode's amplitude decays as e^{−γt/2}, so the energy decays as e^{−γt}. A least-squares fit of
    // ln E^{n+½} against t over 1 s gives the measured γ.
    let rate = 48_000;
    let mut model = string_model(0.6, 121, rate, 240.0, DAMPING_PER_S);
    pluck(&mut model, AMPLITUDE_M, 0.18);
    let courant = model.courant();
    let dt = 1.0 / f64::from(rate);
    let samples: Vec<(f64, f64)> = (0..rate)
        .map(|n| {
            let e = model.advance(|levels| discrete_energy(levels, courant));
            ((f64::from(n) + 0.5) * dt, e.ln())
        })
        .collect();
    let count = f64::from(rate);
    let t_mean = samples.iter().map(|(t, _)| t).sum::<f64>() / count;
    let y_mean = samples.iter().map(|(_, y)| y).sum::<f64>() / count;
    let covariance: f64 = samples
        .iter()
        .map(|(t, y)| (t - t_mean) * (y - y_mean))
        .sum();
    let variance: f64 = samples.iter().map(|(t, _)| (t - t_mean).powi(2)).sum();
    let measured_gamma = -covariance / variance;

    let measured_t60 = 2.0 * 1000_f64.ln() / measured_gamma;
    let expected_t60 = 2.0 * 1000_f64.ln() / DAMPING_PER_S; // 5.0000038 s
    // The discrete decay factor per step, √((1 − D)/(1 + D)), differs from e^{−D} by about D³/3 ≈ 8e-15. The
    // energy ripples by about γ/(2ω₁) ≈ 1e-3, which averages out over the 400 ripple cycles in 1 s. Relative
    // 5e-3 leaves more than a 10× margin, and an error of a factor 2 in D gives 100%.
    assert_close(measured_t60, expected_t60, 0.0, 5e-3);
}

/// M7: at the Courant limit the solution stays bounded by the pluck amplitude.
#[test]
fn stays_bounded_at_courant_limit() {
    let mut model = string_model(0.6, 121, 48_000, 240.0, 0.0);
    pluck(&mut model, AMPLITUDE_M, 0.18);
    assert_eq!(model.courant().to_bits(), 1.0_f64.to_bits());
    // With C = 1 the solution is the average of two values of the odd periodic extension of I, so
    // |u| ≤ A exactly in exact arithmetic. Rounding drifts by at most 20,000 × 4ε ≈ 2e-11 relative, inside
    // the 1e-9 allowance; an instability grows exponentially and fails immediately.
    let bound = AMPLITUDE_M * (1.0 + 1e-9);
    for step in 0..20_000 {
        let max = model.advance(|levels| levels.next().iter().fold(0.0_f64, |m, u| m.max(u.abs())));
        assert!(max <= bound, "step {step}: max |u| = {max} exceeds {bound}");
    }
}

/// M9: the fundamental frequency, measured from the first discrete mode, is c/(2L) = 200 Hz.
#[test]
fn fundamental_frequency_matches_theory() {
    // C = 1 (Nx = 121) and C = 0.8 (Nx = 97), each for 1 s.
    let rate = 48_000;
    for points in [121, 97] {
        let mut model = string_model(0.6, points, rate, 240.0, DAMPING_PER_S);
        pluck(&mut model, AMPLITUDE_M, 0.18);
        let modal: Vec<f64> = (0..rate)
            .map(|_| model.advance(|levels| fundamental_mode_amplitude(slice(levels.curr()))))
            .collect();
        let measured = zero_crossing_frequency(&modal, 1.0 / f64::from(rate));
        // Discrete dispersion at C = 0.8 shifts the frequency by (1 − C²)(πΔx/L)²/24 ≈ 1.6e-5 relative (none
        // at C = 1), damping by (γ/2ω)²/2 ≈ 6e-7, and the interpolated crossings add less than 1e-6. Relative
        // 1e-4 covers these, while confusing Nx with Nx − 1 shifts the frequency by about 0.8%.
        assert_close(measured, 240.0 / (2.0 * 0.6), 0.0, 1e-4);
    }
}

/// M9: refining the grid at a fixed Courant number shrinks the error at second order.
#[test]
fn converges_at_second_order() {
    let errors: Vec<f64> = [40_u32, 80, 160]
        .into_iter()
        .map(sine_mode_error_at_half_time)
        .collect();
    for pair in errors.windows(2) {
        let order = (pair[0] / pair[1]).log2();
        assert!(
            (1.8..=2.2).contains(&order),
            "observed order {order:.3}; errors {errors:?}"
        );
    }
}

/// The maximum error at t = 0.5 of a sine mode on L = 1, c = 1, at C = 0.5, against the analytic
/// u(x, t) = sin(πx)·cos(πt). C = 1 would make the scheme exact, so it would hide errors.
fn sine_mode_error_at_half_time(intervals: u32) -> f64 {
    let points = usize::try_from(intervals + 1).expect("small grid");
    // fs = 2(Nx − 1) gives Δt = Δx/2, so C = 0.5, and Nx − 1 steps land exactly on t = 0.5.
    let mut model = string_model(1.0, points, 2 * intervals, 1.0, 0.0);
    let dx = 1.0 / f64::from(intervals);
    let mut profile = Array1::from_shape_fn(points, |i| {
        let i = f64::from(u32::try_from(i).expect("small grid"));
        (PI * i * dx).sin()
    });
    // sin(π) is about 1.2e-16 in floating point, not 0, and the fixed ends must be exactly 0.
    profile[0] = 0.0;
    profile[points - 1] = 0.0;
    model
        .apply_excitation(profile.view())
        .expect("valid profile");
    for _ in 0..intervals {
        model.advance(|_| ());
    }
    (0_u32..)
        .zip(model.displacement())
        .map(|(i, &u)| (u - (PI * f64::from(i) * dx).sin() * (PI * 0.5).cos()).abs())
        .fold(0.0, f64::max)
}

/// Two runs of the same configuration produce bit-identical recordings. This guards a future parallel update,
/// which must not change the results.
#[test]
fn simulation_is_deterministic() {
    let config = SimulationConfig {
        duration_s: 0.1,
        ..SimulationConfig::reference()
    };
    let bits = |config: &SimulationConfig| -> Vec<Vec<u64>> {
        Simulation::new(config)
            .unwrap()
            .run()
            .iter()
            .map(|recording| recording.samples.iter().map(|s| s.to_bits()).collect())
            .collect()
    };
    let first = bits(&config);
    assert_eq!(first.len(), 3);
    assert!(first.iter().all(|samples| samples.len() == 4_800));
    assert_eq!(first, bits(&config));
}
