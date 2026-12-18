//! Binary entry point: renders the reference configuration to WAV files.
//!
//! Usage: `realsim [OUT_DIR]`. Runs the spec's example configuration once and writes one file per transducer,
//! named after its quantity (`displacement.wav`, `velocity.wav` and `acceleration.wav`), into `OUT_DIR`. The
//! directory defaults to the current directory and is created if it is missing.
//!
//! Whatever can be checked before the render is checked first: the file names, which must not repeat, and
//! the sample count, which must fit in a WAV file. After the render, every recording is validated and
//! prepared before the directory is created or any file is written, so an invalid recording never leaves a
//! partial set of files.
//!
//! To hear other settings, override fields of the reference configuration in `run` with struct-update
//! syntax. For example, to pluck the string a second time, 1.5 s in (with `PluckEvent` and `PluckSpec`
//! imported):
//!
//! ```text
//! let reference = SimulationConfig::reference();
//! let second = PluckEvent { time_s: 1.5, pluck: PluckSpec { amplitude_m: 0.003, position_m: 0.4 } };
//! let config = SimulationConfig { plucks: vec![reference.plucks[0], second], ..reference };
//! ```
//!
//! Leave `SimulationConfig::reference()` itself as the spec's example, because tests depend on its values.

use std::collections::HashSet;
use std::error::Error;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fmt, fs, io};

use realsim::excitation::PluckSpec;
use realsim::output::{self, Normalization, OutputError};
use realsim::simulation::{PluckEvent, Recording, Simulation, SimulationConfig};
use realsim::transduction::{Quantity, Transducer};

const USAGE: &str = "usage: realsim [OUT_DIR]";

/// The exit code for a command-line usage error.
const USAGE_ERROR: u8 = 2;

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let out_dir = match (args.next(), args.next()) {
        (None, _) => PathBuf::from("."),
        // A leading '-' is an option this binary does not have, such as --help, not a directory name.
        (Some(dir), None) if !dir.to_string_lossy().starts_with('-') => PathBuf::from(dir),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(USAGE_ERROR);
        }
    };
    match run(&out_dir) {
        Ok(paths) => {
            for path in &paths {
                println!("wrote {}", path.display());
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            report(error.as_ref());
            ExitCode::FAILURE
        }
    }
}

/// Simulates the reference configuration once and writes one WAV file per recording into `out_dir`.
/// Returns the paths written.
fn run(out_dir: &Path) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    // The configuration to render; see the module docs for how to change it.
    // let config = SimulationConfig::reference();
    let config = SimulationConfig {
        plucks: vec![
            PluckEvent {
                time_s: 0.0,
                pluck: PluckSpec {
                    amplitude_m: 0.005,
                    position_m: 0.58,
                },
            },
            PluckEvent {
                time_s: 0.2,
                pluck: PluckSpec {
                    amplitude_m: 0.003,
                    position_m: 0.10,
                },
            },
            PluckEvent {
                time_s: 0.4,
                pluck: PluckSpec {
                    amplitude_m: 0.004,
                    position_m: 0.39,
                },
            },
        ],
        ..SimulationConfig::reference()
    };
    let simulation = Simulation::new(&config)?;
    // Both checks depend only on the configuration, so a misconfigured run fails before the render.
    let paths = output_paths(
        out_dir,
        simulation.transducers().iter().map(Transducer::quantity),
    )?;
    output::check_sample_count(simulation.sample_count())?;

    let sample_rate_hz = simulation.sample_rate().hz();
    let recordings = simulation.run();
    // `run` returns one recording per transducer, in the order of `transducers()`, so each path is paired
    // with its own recording.
    let files: Vec<(&Path, &Recording)> = paths
        .iter()
        .map(PathBuf::as_path)
        .zip(&recordings)
        .collect();
    write_recordings(out_dir, &files, sample_rate_hz)?;
    Ok(paths)
}

/// `out_dir/<quantity>.wav` for each quantity, in order.
///
/// Two recordings of the same quantity would write the same file, so that is an error.
fn output_paths(
    out_dir: &Path,
    quantities: impl IntoIterator<Item = Quantity>,
) -> Result<Vec<PathBuf>, RunError> {
    let mut seen = HashSet::new();
    quantities
        .into_iter()
        .map(|quantity| {
            if seen.insert(quantity) {
                Ok(out_dir.join(format!("{quantity}.wav")))
            } else {
                Err(RunError::DuplicateQuantity(quantity))
            }
        })
        .collect()
}

/// Finalization: prepares every recording (steps 1–3), and only once all of them are valid creates `out_dir`
/// and writes each recording to its path (step 4).
///
/// An invalid recording therefore leaves no directory and no file behind.
fn write_recordings(
    out_dir: &Path,
    files: &[(&Path, &Recording)],
    sample_rate_hz: NonZeroU32,
) -> Result<(), RunError> {
    let normalization = Normalization::default();
    let prepared = files
        .iter()
        .map(|&(path, recording)| {
            let quantity = recording.quantity;
            output::prepare(&recording.samples, normalization)
                .map(|samples| (path, quantity, samples))
                .map_err(|source| RunError::Prepare { quantity, source })
        })
        .collect::<Result<Vec<_>, _>>()?;

    fs::create_dir_all(out_dir).map_err(|source| RunError::CreateDir {
        path: out_dir.to_path_buf(),
        source,
    })?;
    for (path, quantity, samples) in &prepared {
        output::write_prepared_wav_file(path, samples, sample_rate_hz).map_err(|source| {
            RunError::Write {
                quantity: *quantity,
                source,
            }
        })?;
    }
    Ok(())
}

/// Prints an error and its chain of sources to stderr.
fn report(error: &dyn Error) {
    eprintln!("error: {error}");
    let mut source = error.source();
    while let Some(cause) = source {
        eprintln!("  caused by: {cause}");
        source = cause.source();
    }
}

/// Errors of the binary's own wiring, with the context the library errors lack.
#[derive(Debug)]
enum RunError {
    /// Two recordings share a quantity, so they would write the same file.
    DuplicateQuantity(Quantity),
    /// A recording failed validation or conversion.
    Prepare {
        quantity: Quantity,
        source: OutputError,
    },
    /// The output directory could not be created.
    CreateDir { path: PathBuf, source: io::Error },
    /// A prepared recording could not be written to its file.
    Write {
        quantity: Quantity,
        source: OutputError,
    },
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateQuantity(quantity) => {
                write!(f, "two recordings would both be written to {quantity}.wav")
            }
            Self::Prepare { quantity, .. } => {
                write!(f, "the {quantity} recording failed validation")
            }
            Self::CreateDir { path, .. } => {
                write!(f, "cannot create output directory {}", path.display())
            }
            Self::Write { quantity, .. } => {
                write!(f, "cannot write the {quantity} recording")
            }
        }
    }
}

impl Error for RunError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::DuplicateQuantity(_) => None,
            Self::Prepare { source, .. } | Self::Write { source, .. } => Some(source),
            Self::CreateDir { source, .. } => Some(source),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: NonZeroU32 = NonZeroU32::new(48_000).unwrap();

    fn recording(quantity: Quantity, samples: &[f64]) -> Recording {
        Recording {
            quantity,
            samples: samples.to_vec(),
        }
    }

    /// The names of the entries in `dir`, sorted.
    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn names_each_file_after_its_quantity() {
        let paths = output_paths(Path::new("out"), Quantity::ALL).unwrap();
        assert_eq!(
            paths,
            [
                Path::new("out/displacement.wav"),
                Path::new("out/velocity.wav"),
                Path::new("out/acceleration.wav"),
            ]
        );
    }

    #[test]
    fn rejects_two_recordings_of_the_same_quantity() {
        let quantities = [
            Quantity::Displacement,
            Quantity::Velocity,
            Quantity::Displacement,
        ];
        let err = output_paths(Path::new("out"), quantities).unwrap_err();
        assert!(
            matches!(err, RunError::DuplicateQuantity(Quantity::Displacement)),
            "got {err:?}"
        );
    }

    #[test]
    fn writes_every_recording_once_all_are_valid() {
        let dir = tempfile::tempdir().unwrap();
        let out_dir = dir.path().join("renders");
        let displacement = recording(Quantity::Displacement, &[0.5, -1.0, 0.25]);
        let velocity = recording(Quantity::Velocity, &[0.0, 2.0]);
        let paths = output_paths(&out_dir, [Quantity::Displacement, Quantity::Velocity]).unwrap();
        let files = [
            (paths[0].as_path(), &displacement),
            (paths[1].as_path(), &velocity),
        ];

        write_recordings(&out_dir, &files, RATE).unwrap();

        assert_eq!(entries(&out_dir), ["displacement.wav", "velocity.wav"]);
        for (path, recording) in files {
            let reader = hound::WavReader::open(path).unwrap();
            assert_eq!(reader.spec().sample_rate, 48_000);
            assert_eq!(
                usize::try_from(reader.len()).unwrap(),
                recording.samples.len(),
                "{}",
                recording.quantity
            );
        }
    }

    #[test]
    fn invalid_recording_leaves_no_files_behind() {
        // The second recording is invalid. Validating and writing each recording in turn would already have
        // created the directory and written displacement.wav when the error is found.
        let dir = tempfile::tempdir().unwrap();
        let out_dir = dir.path().join("renders");
        let displacement = recording(Quantity::Displacement, &[0.5, -1.0, 0.25]);
        let velocity = recording(Quantity::Velocity, &[0.1, f64::NAN]);
        let paths = output_paths(&out_dir, [Quantity::Displacement, Quantity::Velocity]).unwrap();
        let files = [
            (paths[0].as_path(), &displacement),
            (paths[1].as_path(), &velocity),
        ];

        let err = write_recordings(&out_dir, &files, RATE).unwrap_err();

        assert!(
            matches!(
                err,
                RunError::Prepare {
                    quantity: Quantity::Velocity,
                    source: OutputError::NonFiniteSample { index: 1, .. }
                }
            ),
            "got {err:?}"
        );
        assert!(
            entries(dir.path()).is_empty(),
            "nothing may be created, found {:?}",
            entries(dir.path())
        );
    }

    #[test]
    fn reports_an_output_directory_that_cannot_be_created() {
        // A directory cannot be created inside a regular file.
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("not-a-directory");
        fs::write(&blocker, b"").unwrap();
        let out_dir = blocker.join("renders");
        let displacement = recording(Quantity::Displacement, &[0.5]);
        let path = out_dir.join("displacement.wav");

        let err = write_recordings(&out_dir, &[(path.as_path(), &displacement)], RATE).unwrap_err();

        assert!(
            matches!(&err, RunError::CreateDir { path, .. } if *path == out_dir),
            "got {err:?}"
        );
        assert_eq!(entries(dir.path()), ["not-a-directory"]);
    }
}
