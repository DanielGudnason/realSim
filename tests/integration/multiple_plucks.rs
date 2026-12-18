//! Plucks during a simulation: a later pluck adds a delayed copy of its own response to the ongoing
//! vibration, through every transducer, without changing the string's velocity.

use realsim::excitation::PluckSpec;
use realsim::simulation::{PluckEvent, Recording, Simulation, SimulationConfig};
use realsim::transduction::Quantity;

/// The reference configuration (C = 1, D ≈ 2.9·10⁻⁵, pickups at 0.15 m) shortened to `duration_s`.
fn config(duration_s: f64, plucks: Vec<PluckEvent>) -> SimulationConfig {
    SimulationConfig {
        duration_s,
        plucks,
        ..SimulationConfig::reference()
    }
}

fn run(config: &SimulationConfig) -> Vec<Recording> {
    Simulation::new(config).unwrap().run()
}

/// The reference pluck, at `time_s`.
fn reference_pluck(time_s: f64) -> PluckEvent {
    PluckEvent {
        time_s,
        ..SimulationConfig::reference().plucks[0]
    }
}

/// A downward pluck at a different position, so it shares no symmetry with the reference pluck.
fn second_pluck(time_s: f64) -> PluckEvent {
    PluckEvent {
        time_s,
        pluck: PluckSpec {
            amplitude_m: -0.003,
            position_m: 0.42,
        },
    }
}

fn peak(samples: &[f64]) -> f64 {
    samples.iter().fold(0.0, |max, s| max.max(s.abs()))
}

/// Total simulated time, in seconds.
const DURATION_S: f64 = 0.25;
/// Time of the later pluck: 0.1 s, which is step 4,800 at 48 kHz.
const LATER_S: f64 = 0.1;
const LATER_STEP: usize = 4_800;

/// Relative tolerance for superposition, as a fraction of each quantity's peak.
///
/// In exact arithmetic the scheme is linear, so the combined run equals the sum of the separate runs exactly.
/// Rounding is the only difference. Each step rounds about eight operations per point, and at C ≤ 1 with
/// D ≥ 0 the scheme does not amplify errors, so the displacement error after n steps stays below about
/// n·8ε·max|u|, which is 1.4·10⁻¹² of the peak for the 12,000 steps here. Velocity and acceleration are
/// differences of displacement fields divided by Δt and Δt², so their errors relative to their own peaks
/// are larger by the ratio of the field to its differences: about 40× for velocity and 25× for acceleration
/// with these plucks. That bounds every quantity below about 6·10⁻¹¹. A physics error is many orders larger:
/// adding the pluck to u^n alone changes the velocity at the pluck step by a fraction of order 1 of its peak.
const SUPERPOSITION_REL_TOL: f64 = 1e-10;

/// Asserts that `combined` is `first` plus `second` delayed by `delay` samples, for each quantity.
///
/// Before `delay` the two runs perform identical arithmetic, so they must agree bit for bit.
#[track_caller]
fn assert_superposition(
    combined: &[Recording],
    first: &[Recording],
    second: &[Recording],
    delay: usize,
) {
    for ((combined, first), second) in combined.iter().zip(first).zip(second) {
        let quantity = combined.quantity;
        assert_eq!(first.quantity, quantity);
        assert_eq!(second.quantity, quantity);
        assert_eq!(combined.samples.len(), first.samples.len());
        assert_eq!(second.samples.len(), first.samples.len() - delay);

        for (n, (c, f)) in combined.samples[..delay]
            .iter()
            .zip(&first.samples)
            .enumerate()
        {
            assert_eq!(
                c.to_bits(),
                f.to_bits(),
                "{quantity} sample {n}, before the later pluck"
            );
        }

        let scale = peak(&first.samples) + peak(&second.samples);
        assert!(scale > 0.0, "{quantity} is silent");
        let worst = combined.samples[delay..]
            .iter()
            .zip(&first.samples[delay..])
            .zip(&second.samples)
            .map(|((c, f), s)| (c - (f + s)).abs())
            .fold(0.0, f64::max);
        assert!(
            worst <= SUPERPOSITION_REL_TOL * scale,
            "{quantity}: worst deviation from superposition is {:e} of the peak",
            worst / scale
        );
    }
}

/// A pluck 0.1 s in adds to the vibration of the first pluck exactly as the sum of the two plucks played
/// separately, the second one delayed.
#[test]
fn a_later_pluck_adds_to_the_ongoing_vibration() {
    let combined = run(&config(
        DURATION_S,
        vec![reference_pluck(0.0), second_pluck(LATER_S)],
    ));
    let first = run(&config(DURATION_S, vec![reference_pluck(0.0)]));
    let second = run(&config(DURATION_S - LATER_S, vec![second_pluck(0.0)]));
    assert_superposition(&combined, &first, &second, LATER_STEP);

    // The later pluck starts from zero velocity: its own velocity sample at its step is exactly zero, so the
    // velocity at the pluck step is the first pluck's alone, up to the superposition tolerance above.
    let velocity = second
        .iter()
        .find(|r| r.quantity == Quantity::Velocity)
        .unwrap();
    assert_eq!(velocity.samples[0], 0.0);
}

/// On a string at rest, a pluck 0.1 s in is the same pluck at 0 s, delayed by 4,800 samples.
#[test]
fn a_later_pluck_on_a_resting_string_is_a_delayed_pluck() {
    let delayed = run(&config(DURATION_S, vec![second_pluck(LATER_S)]));
    let silent = run(&config(DURATION_S, Vec::new()));
    let immediate = run(&config(DURATION_S - LATER_S, vec![second_pluck(0.0)]));
    assert_superposition(&delayed, &silent, &immediate, LATER_STEP);
}
