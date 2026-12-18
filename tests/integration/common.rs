//! Shared helpers and oracles for the integration tests.
//!
//! The oracles are derived from the mathematics, independently of the library's update code.

use std::f64::consts::PI;
use std::path::Path;

use proptest::test_runner::{Config, RngSeed};
use realsim::excitation::{Pluck, PluckSpec};
use realsim::grid::{SampleRate, SpatialGrid};
use realsim::model::{StringModel, StringParams, TimeLevels};
use realsim::simulation::SimulationConfig;
use realsim::transduction::TransducerSpec;

/// A proptest configuration with `cases` cases and a fixed seed, so every run explores the same inputs.
pub(crate) fn proptest_config(cases: u32) -> Config {
    Config {
        cases,
        rng_seed: RngSeed::Fixed(0x5EED_0001),
        ..Config::default()
    }
}

/// Asserts `|actual − expected| ≤ abs_tol + rel_tol·|expected|`.
///
/// Each caller states in a comment where its tolerance comes from.
#[track_caller]
pub(crate) fn assert_close(actual: f64, expected: f64, abs_tol: f64, rel_tol: f64) {
    let diff = (actual - expected).abs();
    let tol = abs_tol + rel_tol * expected.abs();
    assert!(
        diff <= tol,
        "expected {expected}, got {actual}: |diff| = {diff:e} > tol = {tol:e}"
    );
}

/// A string model at rest, built from plain numbers.
pub(crate) fn string_model(
    length_m: f64,
    points: usize,
    sample_rate_hz: u32,
    wave_speed_m_s: f64,
    damping_per_s: f64,
) -> StringModel {
    StringModel::new(
        SpatialGrid::new(length_m, points).expect("valid grid"),
        SampleRate::new(sample_rate_hz).expect("valid sample rate"),
        StringParams {
            wave_speed_m_s,
            damping_per_s,
        },
    )
    .expect("valid, stable parameters")
}

/// The reference configuration with a different duration and set of transducers.
pub(crate) fn reference_with(
    duration_s: f64,
    transducers: Vec<TransducerSpec>,
) -> SimulationConfig {
    SimulationConfig {
        duration_s,
        transducers,
        ..SimulationConfig::reference()
    }
}

/// Plucks `model` at step 0 and returns the applied profile `u⁰`.
pub(crate) fn pluck(model: &mut StringModel, amplitude_m: f64, position_m: f64) -> Vec<f64> {
    let pluck = Pluck::new(
        PluckSpec {
            amplitude_m,
            position_m,
        },
        model.grid(),
    )
    .expect("valid pluck");
    model
        .apply_excitation(pluck.profile())
        .expect("profile matches the model's grid");
    pluck.profile().to_vec()
}

/// The scheme's conserved discrete energy between two consecutive fields `u^n` and `u^{n+1}`, up to a
/// constant factor:
///
/// `E^{n+½} = Σ_i (u_i^{n+1} − u_i^n)² + C²·Σ_{i=0}^{Nx−2} (u_{i+1}^{n+1} − u_i^{n+1})·(u_{i+1}^n − u_i^n)`.
///
/// Summation by parts on the update equation gives `E^{n+½} − E^{n−½} = −D·Σ_interior (u^{n+1} − u^{n−1})²`,
/// so it is exactly conserved without damping and never increases with damping.
pub(crate) fn energy_between(earlier: &[f64], later: &[f64], courant: f64) -> f64 {
    let kinetic: f64 = earlier
        .iter()
        .zip(later)
        .map(|(a, b)| (b - a).powi(2))
        .sum();
    let potential: f64 = earlier
        .windows(2)
        .zip(later.windows(2))
        .map(|(a, b)| (a[1] - a[0]) * (b[1] - b[0]))
        .sum();
    kinetic + courant * courant * potential
}

/// `E^{n+½}`, between the observed field `u^n` and the next one `u^{n+1}`.
pub(crate) fn discrete_energy(levels: &TimeLevels<'_>, courant: f64) -> f64 {
    energy_between(slice(levels.curr()), slice(levels.next()), courant)
}

/// `E^{n−½}`, between `u^{n−1}` and the observed field `u^n`.
pub(crate) fn previous_discrete_energy(levels: &TimeLevels<'_>, courant: f64) -> f64 {
    energy_between(slice(levels.prev()), slice(levels.curr()), courant)
}

/// The projection of a field onto the first discrete mode, `Σ_i u_i·sin(π·i/(Nx − 1))`.
///
/// The discrete sines are eigenvectors of the scheme's Laplacian with fixed ends, so this projection evolves
/// exactly as a single damped oscillator.
pub(crate) fn fundamental_mode_amplitude(u: &[f64]) -> f64 {
    let intervals = f64::from(u32::try_from(u.len() - 1).expect("small test grid"));
    (0_u32..)
        .zip(u)
        .map(|(i, &u_i)| u_i * (PI * f64::from(i) / intervals).sin())
        .sum()
}

/// The frequency of an oscillating signal from its zero crossings, located by linear interpolation:
/// `f = (crossings − 1) / (2·(t_last − t_first))`, since consecutive crossings are half a period apart.
///
/// # Panics
/// If the signal crosses zero fewer than twice.
pub(crate) fn zero_crossing_frequency(signal: &[f64], dt_s: f64) -> f64 {
    let crossings: Vec<f64> = (0_u32..)
        .zip(signal.windows(2))
        .filter(|(_, pair)| (pair[0] < 0.0) != (pair[1] < 0.0))
        .map(|(k, pair)| (f64::from(k) + pair[0] / (pair[0] - pair[1])) * dt_s)
        .collect();
    assert!(
        crossings.len() >= 2,
        "need at least two zero crossings, found {}",
        crossings.len()
    );
    let first = crossings[0];
    let last = crossings[crossings.len() - 1];
    let half_periods = f64::from(u32::try_from(crossings.len() - 1).expect("few crossings"));
    half_periods / (2.0 * (last - first))
}

/// Reads a WAV file back: its header and its samples as f32.
pub(crate) fn read_wav(path: &Path) -> (hound::WavSpec, Vec<f32>) {
    let mut reader = hound::WavReader::open(path).expect("readable WAV file");
    let spec = reader.spec();
    let samples = reader
        .samples::<f32>()
        .collect::<Result<Vec<_>, _>>()
        .expect("readable f32 samples");
    assert_eq!(
        usize::try_from(reader.len()).unwrap(),
        samples.len(),
        "the header's sample count matches the data"
    );
    (spec, samples)
}

/// The header of every file the library writes: mono, 48 kHz, 32-bit float.
pub(crate) fn reference_wav_spec() -> hound::WavSpec {
    hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    }
}

/// The f32 nearest to an f64, for expected values. Callers pass values well inside the f32 range.
#[expect(
    clippy::cast_possible_truncation,
    reason = "rounding to the nearest f32 is the point; callers pass values well inside the f32 range"
)]
pub(crate) fn nearest_f32(value: f64) -> f32 {
    value as f32
}

/// The view as a slice. The model's fields are contiguous.
#[expect(
    clippy::needless_pass_by_value,
    reason = "ArrayView1 is a Copy handle (pointer, length, stride); by value is ndarray's idiom"
)]
pub(crate) fn slice(view: ndarray::ArrayView1<'_, f64>) -> &[f64] {
    view.to_slice().expect("the model's fields are contiguous")
}
