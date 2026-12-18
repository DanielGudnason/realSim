//! Output end to end: a full reference run written to WAV files, amplitude control with and without
//! normalization, and the output module's file contracts.

use std::error::Error as _;
use std::num::NonZeroU32;

use realsim::excitation::PluckSpec;
use realsim::output::{self, Normalization, OutputConfig, OutputError, prepare};
use realsim::simulation::{PluckEvent, Recording, Simulation, SimulationConfig};
use realsim::transduction::{Quantity, TransducerSpec};

use crate::common::{nearest_f32, read_wav, reference_wav_spec};

fn sample_rate() -> NonZeroU32 {
    NonZeroU32::new(48_000).unwrap()
}

fn config(normalization: Normalization) -> OutputConfig {
    OutputConfig {
        sample_rate_hz: sample_rate(),
        normalization,
    }
}

fn run(config: &SimulationConfig) -> Vec<Recording> {
    Simulation::new(config).expect("valid configuration").run()
}

fn bits(samples: &[f32]) -> Vec<u32> {
    samples.iter().map(|s| s.to_bits()).collect()
}

/// O1 (automated proxy), O2, O3 and O7: one five-second reference simulation produces three recordings of
/// 240,000 samples, written as three readable, valid, normalized and different WAV files.
#[test]
fn reference_run_writes_three_valid_wav_files() {
    let recordings = run(&SimulationConfig::reference());
    assert_eq!(
        recordings.iter().map(|r| r.quantity).collect::<Vec<_>>(),
        Quantity::ALL
    );

    let dir = tempfile::tempdir().unwrap();
    // Exact: |s| ≤ target and max |s| == target in f64 (see the normalization property), and f32 rounding is
    // monotone, so the f32 samples are bounded by, and peak at, the f32 nearest 0.95.
    let peak = nearest_f32(0.95);
    let mut contents = Vec::new();
    for recording in &recordings {
        assert_eq!(recording.samples.len(), 240_000, "{}", recording.quantity);
        assert!(
            recording.samples.iter().all(|s| s.is_finite()),
            "{}",
            recording.quantity
        );

        let path = dir.path().join(format!("{}.wav", recording.quantity));
        output::write_wav_file(&path, &recording.samples, &config(Normalization::default()))
            .unwrap();
        let (spec, samples) = read_wav(&path);
        assert_eq!(spec, reference_wav_spec(), "{}", recording.quantity);
        assert_eq!(samples.len(), 240_000, "{}", recording.quantity);
        assert!(samples.iter().all(|s| s.is_finite()));
        assert!(
            samples.iter().all(|s| s.abs() <= peak),
            "{} exceeds the target",
            recording.quantity
        );
        let max = samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        assert_eq!(max.to_bits(), peak.to_bits(), "{}", recording.quantity);
        contents.push(bits(&samples));
    }
    for i in 0..contents.len() {
        for j in i + 1..contents.len() {
            assert_ne!(contents[i], contents[j], "files {i} and {j} are identical");
        }
    }
}

/// O6: with normalization disabled, doubling the amplitude or quadrupling the sensitivity scales the output
/// exactly; with the default normalization the output is unchanged.
#[test]
fn disabled_normalization_keeps_amplitude_differences() {
    let base = SimulationConfig {
        duration_s: 0.05,
        ..SimulationConfig::reference()
    };
    let doubled_amplitude = SimulationConfig {
        plucks: base
            .plucks
            .iter()
            .map(|event| PluckEvent {
                pluck: PluckSpec {
                    amplitude_m: 2.0 * event.pluck.amplitude_m,
                    ..event.pluck
                },
                ..*event
            })
            .collect(),
        ..base.clone()
    };
    let quadrupled_sensitivity = SimulationConfig {
        transducers: base
            .transducers
            .iter()
            .map(|spec| TransducerSpec {
                sensitivity: 4.0 * spec.sensitivity,
                ..*spec
            })
            .collect(),
        ..base.clone()
    };
    let prepared = |config: &SimulationConfig, normalization: Normalization| -> Vec<Vec<u32>> {
        run(config)
            .iter()
            .map(|r| bits(&prepare(&r.samples, normalization).unwrap()))
            .collect()
    };

    let base_raw: Vec<Vec<f32>> = run(&base)
        .iter()
        .map(|r| prepare(&r.samples, Normalization::Disabled).unwrap())
        .collect();
    assert!(
        base_raw.iter().all(|r| r.iter().any(|&s| s != 0.0)),
        "the recordings must not be silent"
    );
    let base_normalized = prepared(&base, Normalization::default());

    for (config, factor) in [
        (&doubled_amplitude, 2.0_f32),
        (&quadrupled_sensitivity, 4.0),
    ] {
        // Exact: the model and the pickups are linear, and scaling by a power of two commutes with IEEE
        // rounding when nothing overflows or underflows. A mismatch means a nonlinearity, which must be
        // investigated, never hidden behind a tolerance.
        let scaled: Vec<Vec<u32>> = base_raw
            .iter()
            .map(|r| r.iter().map(|s| (s * factor).to_bits()).collect())
            .collect();
        assert_eq!(
            prepared(config, Normalization::Disabled),
            scaled,
            "×{factor} disabled"
        );
        // Exact: (k·v)/(k·peak) = v/peak for a power of two k.
        assert_eq!(
            prepared(config, Normalization::default()),
            base_normalized,
            "×{factor} normalized"
        );
    }
}

/// Invalid samples never create a file.
#[test]
fn write_wav_file_creates_no_file_for_invalid_samples() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.wav");
    let err = output::write_wav_file(
        &path,
        &[0.0, f64::INFINITY],
        &config(Normalization::Disabled),
    )
    .unwrap_err();
    assert!(
        matches!(err, OutputError::NonFiniteSample { index: 1, .. }),
        "got {err:?}"
    );
    assert!(!path.exists());
}

/// The prepared-sample writer also rejects NaN and infinity before creating a file.
#[test]
fn write_prepared_wav_file_rejects_non_finite_samples_without_creating_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.wav");
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let err = output::write_prepared_wav_file(&path, &[0.5, bad], sample_rate()).unwrap_err();
        assert!(
            matches!(err, OutputError::NonFiniteSample { index: 1, .. }),
            "{bad}: got {err:?}"
        );
        assert!(!path.exists());
    }
}

/// The prepared-sample writer stores the samples bit for bit, and replaces an existing file.
#[test]
fn write_prepared_wav_file_writes_samples_unchanged_and_replaces_existing_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prepared.wav");
    output::write_prepared_wav_file(&path, &[0.25, -0.5, 1.5, 0.0], sample_rate()).unwrap();
    output::write_prepared_wav_file(&path, &[0.125, -0.75], sample_rate()).unwrap();
    let (spec, samples) = read_wav(&path);
    assert_eq!(spec, reference_wav_spec());
    assert_eq!(bits(&samples), bits(&[0.125, -0.75]));
}

/// A file that cannot be created reports its path, and the underlying error as its source.
#[test]
fn file_errors_carry_the_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing").join("out.wav");
    let err = output::write_wav_file(&path, &[0.1], &config(Normalization::default())).unwrap_err();
    match &err {
        OutputError::File { path: reported, .. } => assert_eq!(reported, &path),
        other => panic!("expected a file error, got {other:?}"),
    }
    assert!(err.source().is_some());
    assert!(err.to_string().contains("out.wav"), "{err}");
}
