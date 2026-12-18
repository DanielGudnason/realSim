//! Output: validating, normalizing and writing audio recordings as WAV files.
//!
//! Finalization runs in four steps:
//! 1. reject non-finite samples;
//! 2. normalize the peak, if enabled, independently for each recording;
//! 3. convert from the simulation's f64 precision to f32;
//! 4. encode a mono, 32-bit float WAV file with hound.
//!
//! [`prepare`] performs steps 1–3, and the writers perform step 4. A caller that writes several files can
//! prepare every recording first and write only once all of them are valid, with
//! [`write_prepared_wav_file`].
//!
//! # Length limit
//!
//! A WAV file stores its sizes as 32-bit integers, so one file holds at most [`MAX_WAV_SAMPLES`] samples,
//! about 6.2 hours at 48 kHz. hound does not check this limit, so [`prepare`] and every writer check it
//! before anything is encoded, and a recording that is too long is rejected with
//! [`OutputError::TooManySamples`] instead of producing a corrupt file. [`check_sample_count`] applies the
//! same check to a sample count, so a caller can reject an over-long recording before rendering it.
//!
//! This module knows nothing about the physics: it takes plain sample slices and a sample rate.

use std::fmt;
use std::io;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

/// The bytes before the sample data in every file this module writes.
///
/// hound 3.5 writes 32-bit samples with a `WAVEFORMATEXTENSIBLE` header: the 12-byte RIFF header, a `fmt `
/// chunk of 8 + 40 bytes and the 8-byte `data` chunk header.
const WAV_HEADER_BYTES: u32 = 68;

/// The bytes at the start of a RIFF file that its size field does not count: the `RIFF` tag and the size
/// field itself.
const RIFF_PREAMBLE_BYTES: u32 = 8;

/// The bytes per sample of a mono, 32-bit float file.
const BYTES_PER_SAMPLE: u32 = 4;

/// The most samples one WAV file written by this module can hold: 1,073,741,808.
///
/// The RIFF size field, a `u32`, counts every byte after the preamble: the rest of the header plus 4 bytes
/// per sample. So `(68 − 8) + 4·n ≤ u32::MAX`, which gives `n ≤ (u32::MAX − 60) / 4`. hound adds these sizes
/// in unchecked `u32` arithmetic, so a longer recording would overflow: a panic where overflow checks are
/// enabled, and a silently wrong header where they are not.
pub const MAX_WAV_SAMPLES: u32 =
    (u32::MAX - (WAV_HEADER_BYTES - RIFF_PREAMBLE_BYTES)) / BYTES_PER_SAMPLE;

/// Checks that `samples` samples fit in one WAV file, that is at most [`MAX_WAV_SAMPLES`].
///
/// [`prepare`] and every writer apply this check themselves. Calling it directly lets a caller reject a
/// recording before rendering it.
///
/// # Errors
/// [`OutputError::TooManySamples`] if `samples > MAX_WAV_SAMPLES`.
///
/// # Examples
/// ```
/// use realsim::output::{MAX_WAV_SAMPLES, check_sample_count};
///
/// let max = usize::try_from(MAX_WAV_SAMPLES)?;
/// assert!(check_sample_count(max).is_ok());
/// assert!(check_sample_count(max + 1).is_err());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn check_sample_count(samples: usize) -> Result<(), OutputError> {
    if u32::try_from(samples).is_ok_and(|count| count <= MAX_WAV_SAMPLES) {
        Ok(())
    } else {
        Err(OutputError::TooManySamples { samples })
    }
}

/// A peak normalization target in `(0, 1]`, relative to full scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeakTarget(f64);

impl PeakTarget {
    /// The spec's default target, 0.95 (about −0.45 dBFS).
    pub const DEFAULT: Self = Self(0.95);

    /// Builds a target of `level` relative to full scale.
    ///
    /// # Errors
    /// [`InvalidPeakTarget`] unless `level` is finite and `0 < level ≤ 1`.
    pub fn new(level: f64) -> Result<Self, InvalidPeakTarget> {
        if level > 0.0 && level <= 1.0 {
            Ok(Self(level))
        } else {
            Err(InvalidPeakTarget(level))
        }
    }

    /// The target level.
    pub fn get(self) -> f64 {
        self.0
    }
}

/// The rejected level, returned by [`PeakTarget::new`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InvalidPeakTarget(pub f64);

impl fmt::Display for InvalidPeakTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "peak normalization target must be in (0, 1], got {}",
            self.0
        )
    }
}

impl std::error::Error for InvalidPeakTarget {}

/// Whether a recording is peak-normalized before it is written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Normalization {
    /// Keeps the absolute amplitudes, so differences in excitation amplitude and sensitivity stay audible.
    /// Float WAV can hold samples outside `[−1, 1]`, which audio software may clip on playback.
    Disabled,
    /// Scales the recording so its largest absolute sample equals the target. A silent recording is left
    /// unchanged.
    Peak(PeakTarget),
}

impl Default for Normalization {
    /// Peak normalization to [`PeakTarget::DEFAULT`].
    fn default() -> Self {
        Self::Peak(PeakTarget::DEFAULT)
    }
}

/// Plain data: the WAV output settings. The files are always mono, 32-bit float.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputConfig {
    /// The sample rate written into the file header, in hertz.
    pub sample_rate_hz: NonZeroU32,
    /// Whether to normalize each recording.
    pub normalization: Normalization,
}

/// Finalization steps 1–3: rejects non-finite samples, normalizes if enabled, and converts to f32.
///
/// Peak normalization computes `s = target·(v/peak)`. In this order, IEEE rounding guarantees
/// `|s| ≤ target` exactly, and the peak sample becomes exactly `target`. If the peak is zero, the samples are
/// left unchanged.
///
/// The result is ready to write: it also passes the length limit of [`check_sample_count`].
///
/// # Errors
/// - [`OutputError::TooManySamples`] if there are more than [`MAX_WAV_SAMPLES`] samples.
/// - [`OutputError::NonFiniteSample`] if any sample is NaN or infinite.
/// - [`OutputError::SampleOutOfRange`] if a sample's magnitude exceeds `f32::MAX`, which is only possible
///   when normalization is disabled.
///
/// # Examples
/// ```
/// use realsim::output::{Normalization, PeakTarget, prepare};
///
/// let target = PeakTarget::new(0.5)?;
/// let prepared = prepare(&[1.0, -4.0, 2.0], Normalization::Peak(target))?;
/// assert_eq!(prepared, [0.125, -0.5, 0.25]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn prepare(samples: &[f64], normalization: Normalization) -> Result<Vec<f32>, OutputError> {
    check_sample_count(samples.len())?;
    if let Some((index, &value)) = samples.iter().enumerate().find(|(_, v)| !v.is_finite()) {
        return Err(OutputError::NonFiniteSample { index, value });
    }
    let scale = match normalization {
        Normalization::Disabled => None,
        Normalization::Peak(target) => {
            // A maximum is exact and independent of the order of evaluation.
            let peak = samples.iter().fold(0.0_f64, |max, v| max.max(v.abs()));
            (peak > 0.0).then_some((target.get(), peak))
        }
    };
    samples
        .iter()
        .enumerate()
        .map(|(index, &value)| {
            let scaled = match scale {
                // |v| ≤ peak gives fl(|v|/peak) ≤ 1, so |s| ≤ target; multiplying by target/peak instead
                // could exceed the target by one ULP.
                Some((target, peak)) => target * (value / peak),
                None => value,
            };
            to_f32(index, scaled)
        })
        .collect()
}

/// `prepare`, then encodes a mono 32-bit float WAV into `writer` (finalization step 4).
///
/// The samples are prepared before anything is written, so invalid or over-long data leaves `writer`
/// untouched.
///
/// # Errors
/// The errors of [`prepare`], or [`OutputError::Encode`] if writing to `writer` fails.
pub fn write_wav<W: io::Write + io::Seek>(
    writer: W,
    samples: &[f64],
    config: &OutputConfig,
) -> Result<(), OutputError> {
    let prepared = prepare(samples, config.normalization)?;
    let wav = hound::WavWriter::new(writer, wav_spec(config.sample_rate_hz))
        .map_err(OutputError::Encode)?;
    encode(wav, &prepared).map_err(OutputError::Encode)
}

/// `prepare`, then writes a mono 32-bit float WAV file at `path`, replacing any existing file.
///
/// The samples are prepared before the file is created, so invalid data never creates a file.
///
/// # Errors
/// The errors of [`prepare`], or [`OutputError::File`], which carries the path, if creating, writing or
/// finalizing the file fails.
pub fn write_wav_file(
    path: &Path,
    samples: &[f64],
    config: &OutputConfig,
) -> Result<(), OutputError> {
    let prepared = prepare(samples, config.normalization)?;
    write_prepared_wav_file(path, &prepared, config.sample_rate_hz)
}

/// Writes samples that [`prepare`] already produced as a mono 32-bit float WAV file at `path`, replacing any
/// existing file.
///
/// The samples are checked again for their count and for NaN and infinity before the file is created, so this
/// writer upholds the module's rules that non-finite samples are never written and every file has a valid
/// header.
///
/// # Errors
/// - [`OutputError::TooManySamples`] if there are more than [`MAX_WAV_SAMPLES`] samples; no file is created.
/// - [`OutputError::NonFiniteSample`] if any sample is NaN or infinite; no file is created.
/// - [`OutputError::File`], which carries the path, if creating, writing or finalizing the file fails.
pub fn write_prepared_wav_file(
    path: &Path,
    samples: &[f32],
    sample_rate_hz: NonZeroU32,
) -> Result<(), OutputError> {
    check_sample_count(samples.len())?;
    if let Some((index, &value)) = samples.iter().enumerate().find(|(_, v)| !v.is_finite()) {
        return Err(OutputError::NonFiniteSample {
            index,
            value: f64::from(value),
        });
    }
    let file_error = |source| OutputError::File {
        path: path.to_path_buf(),
        source,
    };
    let wav = hound::WavWriter::create(path, wav_spec(sample_rate_hz)).map_err(file_error)?;
    encode(wav, samples).map_err(file_error)
}

/// The header of every file this module writes: mono, 32-bit float.
fn wav_spec(sample_rate_hz: NonZeroU32) -> hound::WavSpec {
    hound::WavSpec {
        channels: 1,
        sample_rate: sample_rate_hz.get(),
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    }
}

/// Writes every sample, then finalizes the header.
fn encode<W: io::Write + io::Seek>(
    mut wav: hound::WavWriter<W>,
    samples: &[f32],
) -> Result<(), hound::Error> {
    for &sample in samples {
        wav.write_sample(sample)?;
    }
    // Finalized explicitly: hound's Drop finalizes too, but ignores errors.
    wav.finalize()
}

/// Converts one sample to f32, rejecting magnitudes that would overflow to infinity.
fn to_f32(index: usize, value: f64) -> Result<f32, OutputError> {
    if value.abs() > f64::from(f32::MAX) {
        return Err(OutputError::SampleOutOfRange { index, value });
    }
    Ok(narrow(value))
}

/// Rounds an f64 to the nearest f32.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the caller has checked |value| ≤ f32::MAX, so `as` rounds to the nearest f32 and cannot \
              overflow; losing precision is the intended conversion to the output format"
)]
fn narrow(value: f64) -> f32 {
    value as f32
}

/// An error while preparing or writing audio.
#[derive(Debug)]
#[non_exhaustive]
pub enum OutputError {
    /// The recording has more samples than one WAV file can hold, [`MAX_WAV_SAMPLES`].
    TooManySamples {
        /// The number of samples in the recording.
        samples: usize,
    },
    /// A sample is NaN or infinite.
    NonFiniteSample {
        /// The index of the first non-finite sample.
        index: usize,
        /// The sample.
        value: f64,
    },
    /// A sample's magnitude exceeds `f32::MAX`, so it cannot be stored as a 32-bit float.
    SampleOutOfRange {
        /// The index of the first such sample.
        index: usize,
        /// The sample, after optional normalization.
        value: f64,
    },
    /// Encoding into a caller-supplied writer failed.
    Encode(hound::Error),
    /// Creating, writing or finalizing a file failed.
    File {
        /// The file being written.
        path: PathBuf,
        /// Why it failed.
        source: hound::Error,
    },
}

impl fmt::Display for OutputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManySamples { samples } => write!(
                f,
                "the recording has {samples} samples, but a WAV file holds at most {MAX_WAV_SAMPLES}"
            ),
            Self::NonFiniteSample { index, value } => {
                write!(f, "audio sample {index} is not finite: {value}")
            }
            Self::SampleOutOfRange { index, value } => write!(
                f,
                "audio sample {index} is {value}, beyond the range of a 32-bit float"
            ),
            Self::Encode(_) => f.write_str("cannot encode the WAV stream"),
            Self::File { path, .. } => write!(f, "cannot write WAV file {}", path.display()),
        }
    }
}

impl std::error::Error for OutputError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Encode(source) | Self::File { source, .. } => Some(source),
            Self::TooManySamples { .. }
            | Self::NonFiniteSample { .. }
            | Self::SampleOutOfRange { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn bits(samples: &[f32]) -> Vec<u32> {
        samples.iter().map(|s| s.to_bits()).collect()
    }

    /// The f32 nearest to an f64, for building expected values.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "test constants well inside the f32 range"
    )]
    fn f32_of(value: f64) -> f32 {
        value as f32
    }

    #[test]
    fn prepare_rejects_non_finite_samples() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for normalization in [Normalization::Disabled, Normalization::default()] {
                let err = prepare(&[0.1, -0.2, bad, 0.3], normalization).unwrap_err();
                assert!(
                    matches!(err, OutputError::NonFiniteSample { index: 2, value } if value.to_bits() == bad.to_bits()),
                    "{bad} with {normalization:?}: got {err:?}"
                );
            }
        }
    }

    #[test]
    fn prepare_rejects_values_beyond_f32_range_without_normalization() {
        let err = prepare(&[0.5, 1e39], Normalization::Disabled).unwrap_err();
        assert!(
            matches!(err, OutputError::SampleOutOfRange { index: 1, value } if value.to_bits() == 1e39_f64.to_bits()),
            "got {err:?}"
        );
        // f32::MAX itself fits.
        let max = f64::from(f32::MAX);
        assert_eq!(
            prepare(&[-max, max], Normalization::Disabled).unwrap(),
            [f32::MIN, f32::MAX]
        );
        // Normalized, the same values are fine.
        let normalized = prepare(&[0.5, 1e39], Normalization::default()).unwrap();
        assert!(normalized.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn normalization_scales_to_target() {
        // [0.5, −2, 1] with target 0.95 should give [0.2375, −0.95, 0.475]. The peak is 2, a power of two,
        // so v/peak is exact, and multiplying the f64 0.95 by a power of two is exact too. Each f64 result is
        // therefore exactly the f64 nearest the expected value (in general it is within one f64 rounding of
        // it, which monotone f32 rounding keeps within 1 f32 ULP). Equal f64 values convert to equal f32
        // values, so the f32 outputs equal `expected_f64 as f32` bit for bit.
        let prepared = prepare(&[0.5, -2.0, 1.0], Normalization::default()).unwrap();
        let expected = [0.2375, -0.95, 0.475].map(f32_of);
        assert_eq!(bits(&prepared), bits(&expected));
    }

    #[test]
    fn normalizing_silence_leaves_silence() {
        // Exact: a zero peak leaves the samples unchanged.
        for normalization in [Normalization::default(), Normalization::Disabled] {
            let prepared = prepare(&[0.0, -0.0, 0.0], normalization).unwrap();
            assert_eq!(prepared.len(), 3);
            assert!(prepared.iter().all(|&s| s == 0.0), "{prepared:?}");
            assert_eq!(prepare(&[], normalization).unwrap(), Vec::<f32>::new());
        }
    }

    #[test]
    fn disabled_normalization_passes_samples_through() {
        // Exact: these values are representable in f32, including those outside ±1.
        let prepared = prepare(&[0.375, -0.5, 2.0], Normalization::Disabled).unwrap();
        assert_eq!(bits(&prepared), bits(&[0.375, -0.5, 2.0]));
    }

    #[test]
    fn wav_round_trip_in_memory() {
        let config = OutputConfig {
            sample_rate_hz: NonZeroU32::new(48_000).unwrap(),
            normalization: Normalization::default(),
        };
        let samples = [0.1, -0.4, 0.25, 0.0, -0.05];
        let mut buffer = Cursor::new(Vec::new());
        write_wav(&mut buffer, &samples, &config).unwrap();

        buffer.set_position(0);
        let mut reader = hound::WavReader::new(buffer).unwrap();
        assert_eq!(
            reader.spec(),
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            }
        );
        assert_eq!(reader.len(), 5);
        let read: Vec<f32> = reader.samples::<f32>().map(Result::unwrap).collect();
        // Exact: 32-bit float WAV stores the f32 values bit for bit.
        assert_eq!(
            bits(&read),
            bits(&prepare(&samples, config.normalization).unwrap())
        );
    }

    #[test]
    fn write_wav_rejects_invalid_samples_before_encoding() {
        let config = OutputConfig {
            sample_rate_hz: NonZeroU32::new(48_000).unwrap(),
            normalization: Normalization::Disabled,
        };
        let mut buffer = Cursor::new(Vec::new());
        let err = write_wav(&mut buffer, &[0.0, f64::NAN], &config).unwrap_err();
        assert!(matches!(err, OutputError::NonFiniteSample { index: 1, .. }));
        assert!(buffer.get_ref().is_empty(), "nothing is written");
    }

    #[test]
    fn wav_sample_limit_matches_hand_calculation() {
        // By hand: (4,294,967,295 − 60) / 4 = 1,073,741,808.75, rounded down.
        assert_eq!(MAX_WAV_SAMPLES, 1_073_741_808);
        // The RIFF size field, 60 + 4·n, still fits in a u32 at the limit and no longer fits one sample later.
        let riff_size = |samples: u32| 60 + 4 * u64::from(samples);
        assert!(u32::try_from(riff_size(MAX_WAV_SAMPLES)).is_ok());
        assert!(u32::try_from(riff_size(MAX_WAV_SAMPLES + 1)).is_err());
    }

    #[test]
    fn hound_header_matches_the_limit_derivation() {
        // The limit assumes a 68-byte header and a RIFF size of (file length − 8). Reading both from files
        // that hound actually writes catches a hound release that changes its header.
        let config = OutputConfig {
            sample_rate_hz: NonZeroU32::new(48_000).unwrap(),
            normalization: Normalization::Disabled,
        };
        for samples in [0_u32, 3] {
            let mut buffer = Cursor::new(Vec::new());
            let input = vec![0.25; usize::try_from(samples).unwrap()];
            write_wav(&mut buffer, &input, &config).unwrap();
            let bytes = buffer.into_inner();
            let length = u32::try_from(bytes.len()).unwrap();
            assert_eq!(length, WAV_HEADER_BYTES + BYTES_PER_SAMPLE * samples);
            let riff_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
            assert_eq!(riff_size, length - RIFF_PREAMBLE_BYTES, "{samples} samples");
        }
    }

    #[test]
    fn sample_count_is_limited_to_what_one_wav_file_holds() {
        let max = usize::try_from(MAX_WAV_SAMPLES).unwrap();
        for accepted in [0, 1, max] {
            assert!(check_sample_count(accepted).is_ok(), "{accepted} samples");
        }
        for rejected in [max + 1, usize::MAX] {
            let err = check_sample_count(rejected).unwrap_err();
            assert!(
                matches!(err, OutputError::TooManySamples { samples } if samples == rejected),
                "{rejected} samples: got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_invalid_peak_target() {
        for level in [
            0.0,
            -0.1,
            1.000_000_1,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            let err = PeakTarget::new(level).unwrap_err();
            assert_eq!(err.0.to_bits(), level.to_bits(), "level {level}");
        }
        assert_eq!(
            PeakTarget::new(1.0).unwrap().get().to_bits(),
            1.0_f64.to_bits()
        );
        assert_eq!(PeakTarget::new(0.95).unwrap(), PeakTarget::DEFAULT);
    }

    #[test]
    fn default_normalization_is_peak_at_095() {
        assert_eq!(
            Normalization::default(),
            Normalization::Peak(PeakTarget::new(0.95).unwrap())
        );
    }

    #[test]
    fn errors_expose_hound_errors_as_source() {
        use std::error::Error as _;
        let err = OutputError::Encode(hound::Error::Unsupported);
        assert!(err.source().is_some());
        assert!(
            OutputError::NonFiniteSample {
                index: 0,
                value: f64::NAN
            }
            .source()
            .is_none()
        );
    }
}
