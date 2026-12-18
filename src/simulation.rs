//! The simulation coordinator: decides *when* the excitation, the stepping and the transduction happen.
//!
//! A [`Simulation`] is built from a plain-data [`SimulationConfig`]. Construction validates every parameter,
//! builds the string at rest, builds every pluck and the transducers on the string's own grid, schedules each
//! pluck at its step and applies the plucks due at step 0. Each [`step`](Simulation::step) then applies the
//! plucks due at the current step, advances the string once and produces one sample per transducer. There is
//! one simulation step per audio sample.
//!
//! The simulation does not know about files or audio devices. It returns its recordings, and the caller
//! decides where they go.

use std::fmt;

use crate::excitation::{Pluck, PluckError, PluckSpec};
use crate::grid::{GridError, SampleRate, SpatialGrid};
use crate::model::{ParamError, ProfileError, StringModel, StringParams};
use crate::transduction::{Quantity, Transducer, TransducerError, TransducerSpec};

/// Plain data: everything needed to run one simulation.
#[derive(Debug, Clone, PartialEq)]
pub struct SimulationConfig {
    /// The duration `T`, in seconds. The simulation produces `Nt = round(T·fs)` samples per transducer.
    pub duration_s: f64,
    /// The sample rate `fs`, in hertz. Also the simulation's step rate.
    pub sample_rate_hz: u32,
    /// The string length `L`, in metres.
    pub length_m: f64,
    /// The number of grid points `Nx`, including both ends.
    pub points: usize,
    /// The string's wave speed and damping.
    pub string: StringParams,
    /// The plucks, in any order.
    ///
    /// Each pluck is applied at its own step without changing the string's velocity, so the string moves as
    /// the sum of every pluck applied so far. Plucks at the same step add up, in the order listed. An empty
    /// list leaves the string at rest.
    pub plucks: Vec<PluckEvent>,
    /// The pickups that observe the string, in recording order.
    pub transducers: Vec<TransducerSpec>,
}

impl SimulationConfig {
    /// The spec's example configuration.
    ///
    /// `T` = 5 s, `fs` = 48 kHz, `L` = 0.6 m, `Nx` = 121, `c` = 240 m/s, `γ` = 2.7631 1/s (T60 ≈ 5 s),
    /// one pluck at `t` = 0 with `A` = 0.005 m and `p` = 0.18 m, and three pickups (displacement, velocity,
    /// acceleration) at 0.15 m with `K` = 1. This gives `Δx` = 0.005 m, `C` = 1 and a fundamental of 200 Hz.
    ///
    /// Tests rely on these values. To try other settings, override fields with struct-update syntax rather
    /// than editing this function. For example, to pluck the string a second time, 1.5 s in:
    ///
    /// ```
    /// use realsim::excitation::PluckSpec;
    /// use realsim::simulation::{PluckEvent, Simulation, SimulationConfig};
    ///
    /// let reference = SimulationConfig::reference();
    /// let second = PluckEvent {
    ///     time_s: 1.5,
    ///     pluck: PluckSpec { amplitude_m: 0.003, position_m: 0.4 },
    /// };
    /// let config = SimulationConfig {
    ///     plucks: vec![reference.plucks[0], second],
    ///     ..reference
    /// };
    /// assert!(Simulation::new(&config).is_ok());
    /// ```
    pub fn reference() -> Self {
        let pickup = |quantity| TransducerSpec {
            quantity,
            sensitivity: 1.0,
            position_m: 0.15,
        };
        Self {
            duration_s: 5.0,
            sample_rate_hz: 48_000,
            length_m: 0.6,
            points: 121,
            string: StringParams {
                wave_speed_m_s: 240.0,
                damping_per_s: 2.7631,
            },
            plucks: vec![PluckEvent {
                time_s: 0.0,
                pluck: PluckSpec {
                    amplitude_m: 0.005,
                    position_m: 0.18,
                },
            }],
            transducers: Quantity::ALL.map(pickup).to_vec(),
        }
    }
}

/// Plain data: one pluck and the time at which it happens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PluckEvent {
    /// The time `t` of the pluck, in seconds from the start of the simulation. Must be finite and
    /// non-negative. The pluck is applied at step `round(t·fs)`, which must come before the end of the
    /// simulation: `round(t·fs) < Nt`. Its displacement appears from that sample on.
    pub time_s: f64,
    /// The pluck's amplitude and position.
    pub pluck: PluckSpec,
}

/// A validated pluck and the step it is applied at.
#[derive(Debug, Clone)]
struct ScheduledPluck {
    step: usize,
    pluck: Pluck,
}

/// The audio produced by one transducer.
#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    /// The quantity the transducer read.
    pub quantity: Quantity,
    /// One sample per time step, starting at the step where rendering started.
    pub samples: Vec<f64>,
}

/// One physical simulation, observed by any number of transducers.
#[derive(Debug, Clone)]
pub struct Simulation {
    model: StringModel,
    transducers: Vec<Transducer>,
    /// `Nt = round(T·fs)`, in `[1, u32::MAX]` and small enough that a buffer of `Nt` `f64` values fits in one
    /// allocation.
    sample_count: usize,
    /// Every pluck, sorted by step. Each profile is built once, here, so applying it never allocates.
    plucks: Vec<ScheduledPluck>,
    /// The index in `plucks` of the first pluck not yet applied.
    next_pluck: usize,
}

impl Simulation {
    /// Validates `config`, builds the string at rest, builds every pluck and the transducers on the string's
    /// grid, schedules each pluck at step `round(t·fs)`, and applies the plucks due at step 0.
    ///
    /// # Errors
    /// Every validation error, wrapped in [`SimulationError`]:
    /// - [`SimulationError::Grid`] for an invalid length, number of points or sample rate;
    /// - [`SimulationError::InvalidDuration`] or [`SimulationError::SampleCountOutOfRange`] for the duration.
    ///   `Nt` must lie in `[1, u32::MAX]`, and each recording of `Nt` `f64` samples must fit in one allocation
    ///   of at most `isize::MAX` bytes, which only lowers the limit on targets narrower than 64 bits;
    /// - [`SimulationError::Model`] for an invalid wave speed or damping, or an unstable configuration;
    /// - [`SimulationError::Excitation`] for an invalid pluck, with its index in `config.plucks`;
    /// - [`SimulationError::InvalidPluckTime`] or [`SimulationError::PluckAfterEnd`] for a pluck time that is
    ///   negative, not finite, or not before the end of the simulation;
    /// - [`SimulationError::Transducer`] for an invalid pickup, with its index in `config.transducers`;
    /// - [`SimulationError::Profile`] if a pluck cannot be applied, which a valid pluck never causes.
    pub fn new(config: &SimulationConfig) -> Result<Self, SimulationError> {
        let sample_rate = SampleRate::new(config.sample_rate_hz)?;
        let sample_count = sample_count(config.duration_s, sample_rate)?;
        let grid = SpatialGrid::new(config.length_m, config.points)?;
        let model = StringModel::new(grid, sample_rate, config.string)?;
        // The plucks and the transducers are built on the model's own grid, so they agree with it.
        let mut plucks = config
            .plucks
            .iter()
            .enumerate()
            .map(|(index, event)| {
                let pluck = Pluck::new(event.pluck, model.grid())
                    .map_err(|source| SimulationError::Excitation { index, source })?;
                let step = pluck_step(index, event.time_s, sample_rate, sample_count)?;
                Ok(ScheduledPluck { step, pluck })
            })
            .collect::<Result<Vec<_>, SimulationError>>()?;
        // The sort is stable, so plucks at the same step are added in the order they are listed, which makes
        // the rounding of their sum deterministic.
        plucks.sort_by_key(|scheduled| scheduled.step);
        let transducers = config
            .transducers
            .iter()
            .enumerate()
            .map(|(index, &spec)| {
                Transducer::new(spec, model.grid())
                    .map_err(|source| SimulationError::Transducer { index, source })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut simulation = Self {
            model,
            transducers,
            sample_count,
            plucks,
            next_pluck: 0,
        };
        simulation.apply_due_plucks()?;
        Ok(simulation)
    }

    /// The sample rate, which is also the step rate.
    pub fn sample_rate(&self) -> SampleRate {
        self.model.sample_rate()
    }

    /// `Nt = round(T·fs)`, the number of samples per transducer in a full run.
    pub fn sample_count(&self) -> usize {
        self.sample_count
    }

    /// The string model, for inspecting its state.
    pub fn model(&self) -> &StringModel {
        &self.model
    }

    /// The transducers, in recording order.
    pub fn transducers(&self) -> &[Transducer] {
        &self.transducers
    }

    /// Applies the plucks due at the current step, then advances the string by one time step and calls
    /// `emit(transducer_index, sample)` once per transducer, in the order of [`transducers`](Self::transducers).
    ///
    /// The samples belong to the step the model was at before the call, including the plucks applied at that
    /// step. Does not allocate.
    #[expect(
        clippy::missing_panics_doc,
        reason = "applying a pluck cannot fail: each profile was built by Pluck::new on the model's own grid, \
                  so it has one finite value per grid point and exact zeros at both ends, which is all \
                  apply_excitation checks"
    )]
    pub fn step(&mut self, mut emit: impl FnMut(usize, f64)) {
        self.apply_due_plucks().expect(
            "every pluck profile is built on the model's own grid, so the model accepts it",
        );
        let transducers = &self.transducers;
        self.model.advance(|levels| {
            for (index, transducer) in transducers.iter().enumerate() {
                emit(index, transducer.sample(levels));
            }
        });
    }

    /// Applies every pluck scheduled for the model's current step, in schedule order.
    fn apply_due_plucks(&mut self) -> Result<(), ProfileError> {
        let time_index = self.model.time_index();
        while let Some(scheduled) = self.plucks.get(self.next_pluck)
            && scheduled.step == time_index
        {
            self.model.apply_excitation(scheduled.pluck.profile())?;
            self.next_pluck += 1;
        }
        Ok(())
    }

    /// Renders the next `samples` samples from the current step, one [`Recording`] per transducer, in the
    /// order of [`transducers`](Self::transducers).
    ///
    /// Each recording's buffer is allocated once, with room for exactly `samples` samples.
    ///
    /// # Panics
    /// If a buffer of `samples` `f64` values would exceed `isize::MAX` bytes.
    pub fn render(&mut self, samples: usize) -> Vec<Recording> {
        let mut recordings: Vec<Recording> = self
            .transducers
            .iter()
            .map(|transducer| Recording {
                quantity: transducer.quantity(),
                samples: Vec::with_capacity(samples),
            })
            .collect();
        for _ in 0..samples {
            self.step(|index, sample| recordings[index].samples.push(sample));
        }
        recordings
    }

    /// Renders [`sample_count`](Self::sample_count) samples from the current step.
    ///
    /// On a freshly constructed `Simulation` the current step is 0, so this yields exactly `Nt` samples per
    /// transducer, the first of them from the initial conditions. The model computes one more displacement
    /// field than it samples, so the last sample's central differences can be evaluated.
    ///
    /// Unlike [`render`](Self::render) with an arbitrary count, this cannot panic: [`Simulation::new`] bounds
    /// `Nt` so that each buffer fits in one allocation. Running out of memory aborts the process.
    pub fn run(mut self) -> Vec<Recording> {
        let samples = self.sample_count;
        self.render(samples)
    }
}

/// The most `f64` samples one recording buffer can hold: `isize::MAX` bytes, the largest single allocation.
///
/// Above it, allocating a recording would panic on a capacity overflow. It is below `u32::MAX` only where
/// `usize` is narrower than 64 bits.
const MAX_BUFFER_SAMPLES: usize = isize::MAX.unsigned_abs() / size_of::<f64>();

/// The largest sample count `Nt` a [`Simulation`] accepts: `u32::MAX`, or [`MAX_BUFFER_SAMPLES`] where that
/// is smaller.
fn max_sample_count() -> usize {
    usize::try_from(u32::MAX).map_or(MAX_BUFFER_SAMPLES, |max| max.min(MAX_BUFFER_SAMPLES))
}

/// `Nt = round(T·fs)`, checked to lie in `[1, max_sample_count()]`.
fn sample_count(duration_s: f64, sample_rate: SampleRate) -> Result<usize, SimulationError> {
    if !(duration_s.is_finite() && duration_s > 0.0) {
        return Err(SimulationError::InvalidDuration(duration_s));
    }
    let sample_rate_hz = sample_rate.hz().get();
    let count = (duration_s * f64::from(sample_rate_hz)).round();
    count_within(count, max_sample_count()).ok_or(SimulationError::SampleCountOutOfRange {
        duration_s,
        sample_rate_hz,
    })
}

/// Converts a rounded count to `usize` if it lies in `[1, limit]`, and returns `None` otherwise.
fn count_within(count: f64, limit: usize) -> Option<usize> {
    if !(1.0..=f64::from(u32::MAX)).contains(&count) {
        return None;
    }
    usize::try_from(whole_to_u32(count))
        .ok()
        .filter(|&count| count <= limit)
}

/// The step `round(t·fs)` of the pluck at `index` in [`SimulationConfig::plucks`], checked to lie in
/// `[0, sample_count)`.
fn pluck_step(
    index: usize,
    time_s: f64,
    sample_rate: SampleRate,
    sample_count: usize,
) -> Result<usize, SimulationError> {
    if !(time_s.is_finite() && time_s >= 0.0) {
        return Err(SimulationError::InvalidPluckTime { index, time_s });
    }
    // Non-negative, and possibly infinite if t·fs overflows. Anything above u32::MAX is past Nt ≤ u32::MAX.
    let step = (time_s * f64::from(sample_rate.hz().get())).round();
    (step <= f64::from(u32::MAX))
        .then(|| whole_to_u32(step))
        .and_then(|step| usize::try_from(step).ok())
        .filter(|&step| step < sample_count)
        .ok_or(SimulationError::PluckAfterEnd { index, time_s })
}

/// Converts a whole number in `[0, u32::MAX]` to `u32`.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "callers pass a rounded value they have checked to lie in [0, u32::MAX], and the debug assertion \
              checks both, so the conversion is exact"
)]
fn whole_to_u32(value: f64) -> u32 {
    debug_assert!(
        value.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&value),
        "{value} is not a whole number in [0, u32::MAX]"
    );
    value as u32
}

/// A configuration that cannot be simulated.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SimulationError {
    /// The grid length, number of points or sample rate is invalid.
    Grid(GridError),
    /// The string parameters are invalid or unstable.
    Model(ParamError),
    /// A pluck's amplitude or position is invalid.
    Excitation {
        /// The pluck's index in [`SimulationConfig::plucks`].
        index: usize,
        /// Why it is invalid.
        source: PluckError,
    },
    /// A pluck time is negative or not finite.
    InvalidPluckTime {
        /// The pluck's index in [`SimulationConfig::plucks`].
        index: usize,
        /// The requested time `t`, in seconds.
        time_s: f64,
    },
    /// A pluck time is not before the end of the simulation: `round(t·fs) ≥ Nt`.
    PluckAfterEnd {
        /// The pluck's index in [`SimulationConfig::plucks`].
        index: usize,
        /// The requested time `t`, in seconds.
        time_s: f64,
    },
    /// A pluck profile cannot be applied to the string. A valid pluck never causes this.
    Profile(ProfileError),
    /// A transducer is invalid.
    Transducer {
        /// The transducer's index in [`SimulationConfig::transducers`].
        index: usize,
        /// Why it is invalid.
        source: TransducerError,
    },
    /// The duration `T` is not finite and positive.
    InvalidDuration(f64),
    /// `round(T·fs)` is below 1, above `u32::MAX`, or too large for a recording buffer of that many `f64`
    /// values to fit in one allocation.
    SampleCountOutOfRange {
        /// The requested duration `T`, in seconds.
        duration_s: f64,
        /// The sample rate `fs`, in hertz.
        sample_rate_hz: u32,
    },
}

impl fmt::Display for SimulationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Grid(_) => f.write_str("invalid spatial grid or sample rate"),
            Self::Model(_) => f.write_str("invalid string parameters"),
            Self::Excitation { index, .. } => write!(f, "invalid pluck {index}"),
            Self::InvalidPluckTime { index, time_s } => write!(
                f,
                "the time of pluck {index} must be finite and non-negative, got {time_s} s"
            ),
            Self::PluckAfterEnd { index, time_s } => write!(
                f,
                "pluck {index} at {time_s} s is not before the end of the simulation"
            ),
            Self::Profile(_) => f.write_str("a pluck cannot be applied to the string"),
            Self::Transducer { index, .. } => write!(f, "invalid transducer {index}"),
            Self::InvalidDuration(duration) => {
                write!(f, "duration must be finite and positive, got {duration} s")
            }
            Self::SampleCountOutOfRange {
                duration_s,
                sample_rate_hz,
            } => write!(
                f,
                "the sample count round(T·fs) for T = {duration_s} s and fs = {sample_rate_hz} Hz must be \
                 between 1 and {}",
                max_sample_count()
            ),
        }
    }
}

impl std::error::Error for SimulationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Grid(source) => Some(source),
            Self::Model(source) => Some(source),
            Self::Excitation { source, .. } => Some(source),
            Self::Profile(source) => Some(source),
            Self::Transducer { source, .. } => Some(source),
            Self::InvalidPluckTime { .. }
            | Self::PluckAfterEnd { .. }
            | Self::InvalidDuration(_)
            | Self::SampleCountOutOfRange { .. } => None,
        }
    }
}

impl From<GridError> for SimulationError {
    fn from(source: GridError) -> Self {
        Self::Grid(source)
    }
}

impl From<ParamError> for SimulationError {
    fn from(source: ParamError) -> Self {
        Self::Model(source)
    }
}

impl From<ProfileError> for SimulationError {
    fn from(source: ProfileError) -> Self {
        Self::Profile(source)
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use super::*;

    fn with(change: impl FnOnce(&mut SimulationConfig)) -> SimulationConfig {
        let mut config = SimulationConfig::reference();
        change(&mut config);
        config
    }

    fn error(change: impl FnOnce(&mut SimulationConfig)) -> SimulationError {
        Simulation::new(&with(change)).unwrap_err()
    }

    fn count_for(duration_s: f64) -> Result<usize, SimulationError> {
        Simulation::new(&with(|c| c.duration_s = duration_s)).map(|s| s.sample_count())
    }

    #[test]
    fn reference_configuration_has_240000_samples() {
        // round(5 s · 48,000 Hz) = 240,000.
        let simulation = Simulation::new(&SimulationConfig::reference()).unwrap();
        assert_eq!(simulation.sample_count(), 240_000);
        assert_eq!(simulation.sample_rate().hz().get(), 48_000);
        assert_eq!(simulation.model().time_index(), 0);
        assert_eq!(simulation.model().courant().to_bits(), 1.0_f64.to_bits());
        let quantities: Vec<Quantity> = simulation
            .transducers()
            .iter()
            .map(Transducer::quantity)
            .collect();
        assert_eq!(quantities, Quantity::ALL);
        assert!(simulation.transducers().iter().all(|t| t.index() == 30));
    }

    #[test]
    fn sample_count_rounds_duration_times_rate() {
        // 0.001·48,000 = 48; 1.2e-5·48,000 = 0.576 rounds to 1; 1e-5·48,000 = 0.48 rounds to 0.
        assert_eq!(count_for(0.001), Ok(48));
        assert_eq!(count_for(1.2e-5), Ok(1));
        assert_eq!(
            count_for(1e-5),
            Err(SimulationError::SampleCountOutOfRange {
                duration_s: 1e-5,
                sample_rate_hz: 48_000
            })
        );
        // 10⁶ s at 48 kHz is 4.8·10¹⁰ samples, above u32::MAX.
        assert!(matches!(
            count_for(1e6),
            Err(SimulationError::SampleCountOutOfRange { .. })
        ));
    }

    #[test]
    fn sample_count_must_fit_in_one_recording_buffer() {
        // The buffer limit binds only on targets narrower than 64 bits, so a small limit exercises the same
        // comparison here.
        assert_eq!(count_within(1.0, 4), Some(1));
        assert_eq!(count_within(4.0, 4), Some(4));
        assert_eq!(count_within(5.0, 4), None);
        // Outside [1, u32::MAX], whatever the limit.
        assert_eq!(count_within(0.0, usize::MAX), None);
        assert_eq!(count_within(f64::NAN, usize::MAX), None);
        assert_eq!(count_within(f64::from(u32::MAX) + 1.0, usize::MAX), None);
        assert_eq!(
            count_within(f64::from(u32::MAX), usize::MAX),
            Some(usize::try_from(u32::MAX).unwrap())
        );

        assert!(max_sample_count() <= MAX_BUFFER_SAMPLES);
        if cfg!(target_pointer_width = "64") {
            // (2⁶³ − 1) / 8 ≈ 1.15·10¹⁸ buffer samples, far above u32::MAX.
            assert_eq!(max_sample_count(), usize::try_from(u32::MAX).unwrap());
        }
    }

    #[test]
    fn rejects_invalid_duration() {
        for duration in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let err = count_for(duration).unwrap_err();
            assert!(
                matches!(err, SimulationError::InvalidDuration(d) if d.to_bits() == duration.to_bits()),
                "T = {duration}: got {err:?}"
            );
        }
    }

    #[test]
    fn wraps_each_validation_error() {
        assert_eq!(
            error(|c| c.points = 2),
            SimulationError::Grid(GridError::TooFewPoints(2))
        );
        assert_eq!(
            error(|c| c.sample_rate_hz = 0),
            SimulationError::Grid(GridError::ZeroSampleRate)
        );
        assert_eq!(
            error(|c| c.string.wave_speed_m_s = -1.0),
            SimulationError::Model(ParamError::InvalidWaveSpeed(-1.0))
        );
        assert!(matches!(
            error(|c| c.points = 122),
            SimulationError::Model(ParamError::Unstable { .. })
        ));
        // The second pluck is invalid; the error names it.
        let second = PluckEvent {
            time_s: 0.1,
            pluck: PluckSpec {
                amplitude_m: 0.001,
                position_m: 0.6,
            },
        };
        let err = error(|c| c.plucks.push(second));
        assert!(
            matches!(
                err,
                SimulationError::Excitation {
                    index: 1,
                    source: PluckError::PositionOutsideString { .. }
                }
            ),
            "got {err:?}"
        );
        assert!(
            err.source()
                .and_then(|s| s.downcast_ref::<PluckError>())
                .is_some()
        );
        // The second of three transducers is invalid; the error names it.
        let err = error(|c| c.transducers[1].position_m = 0.7);
        assert!(
            matches!(
                err,
                SimulationError::Transducer {
                    index: 1,
                    source: TransducerError::PositionOutsideString { .. }
                }
            ),
            "got {err:?}"
        );
        let source = err.source().expect("wraps the transducer error");
        assert!(source.downcast_ref::<TransducerError>().is_some());
    }

    #[test]
    fn wrapped_errors_expose_their_source() {
        let profile = ProfileError::LengthMismatch {
            expected: 121,
            actual: 3,
        };
        let err = SimulationError::from(profile);
        assert_eq!(err, SimulationError::Profile(profile));
        assert_eq!(
            err.source()
                .and_then(|s| s.downcast_ref::<ProfileError>())
                .copied(),
            Some(profile)
        );
        assert!(SimulationError::InvalidDuration(0.0).source().is_none());
    }

    #[test]
    fn empty_transducer_list_renders_no_recordings() {
        let mut simulation = Simulation::new(&with(|c| c.transducers.clear())).unwrap();
        assert_eq!(simulation.render(10), Vec::new());
        assert_eq!(simulation.model().time_index(), 10);
    }

    #[test]
    fn run_renders_sample_count_from_the_current_step() {
        // A fresh simulation renders Nt samples from step 0. After rendering 5 first, `run` renders another
        // Nt samples from step 5, so its first sample equals sample 5 of a fresh run.
        let config = with(|c| c.duration_s = 0.001);
        let fresh = Simulation::new(&config).unwrap().run();
        assert!(fresh.iter().all(|r| r.samples.len() == 48));

        let mut advanced = Simulation::new(&config).unwrap();
        advanced.render(5);
        let continued = advanced.run();
        for (fresh, continued) in fresh.iter().zip(&continued) {
            assert_eq!(continued.samples.len(), 48);
            assert_eq!(
                continued.samples[0].to_bits(),
                fresh.samples[5].to_bits(),
                "{}: run continues from the current step",
                fresh.quantity
            );
        }
    }

    /// The reference configuration shortened to 1 ms (48 samples), with a displacement pickup only.
    fn short_displacement_config(plucks: Vec<PluckEvent>) -> SimulationConfig {
        with(|c| {
            c.duration_s = 0.001;
            c.transducers.truncate(1);
            c.plucks = plucks;
        })
    }

    fn pluck_at(time_s: f64, amplitude_m: f64, position_m: f64) -> PluckEvent {
        PluckEvent {
            time_s,
            pluck: PluckSpec {
                amplitude_m,
                position_m,
            },
        }
    }

    fn displacement_bits(config: &SimulationConfig) -> Vec<u64> {
        let recordings = Simulation::new(config).unwrap().run();
        assert_eq!(recordings[0].quantity, Quantity::Displacement);
        recordings[0].samples.iter().map(|s| s.to_bits()).collect()
    }

    #[test]
    fn new_applies_the_plucks_due_at_step_zero() {
        // Only the step-0 pluck is in the state after construction. The pickup at 0.15 m is grid point 30,
        // below the pluck at 0.18 m, so I = A·0.15/0.18 there. The later pluck has not happened yet.
        let config =
            short_displacement_config(vec![pluck_at(0.0005, 1.0, 0.3), pluck_at(0.0, 0.005, 0.18)]);
        let simulation = Simulation::new(&config).unwrap();
        let expected = Pluck::new(config.plucks[1].pluck, simulation.model().grid()).unwrap();
        assert_eq!(simulation.model().time_index(), 0);
        assert_eq!(simulation.model().displacement(), expected.profile());
    }

    #[test]
    fn a_pluck_appears_at_its_rounded_step() {
        // 10.4 samples rounds to step 10. Before it the string is at rest, so samples 0..10 are exactly zero.
        // At step 10 the displacement is exactly 0 + I(0.15 m) = A·0.15/0.18: the pluck is part of the sample
        // at its own step.
        let config = short_displacement_config(vec![pluck_at(10.4 / 48_000.0, 0.005, 0.18)]);
        let samples: Vec<f64> = displacement_bits(&config)
            .into_iter()
            .map(f64::from_bits)
            .collect();
        assert!(
            samples[..10].iter().all(|&s| s == 0.0),
            "{:?}",
            &samples[..10]
        );
        let pluck =
            Pluck::new(config.plucks[0].pluck, &SpatialGrid::new(0.6, 121).unwrap()).unwrap();
        assert_eq!(samples[10].to_bits(), pluck.profile()[30].to_bits());
        assert!(samples[10] > 0.0);
    }

    #[test]
    fn the_order_of_plucks_in_the_config_does_not_matter() {
        // Exact: sorting by step gives both configurations the same schedule.
        let p = pluck_at(0.0, 0.005, 0.18);
        let q = pluck_at(0.0004, -0.002, 0.42);
        let sorted = displacement_bits(&short_displacement_config(vec![p, q]));
        let reversed = displacement_bits(&short_displacement_config(vec![q, p]));
        assert_eq!(sorted, reversed);
    }

    #[test]
    fn plucks_at_the_same_step_add_up() {
        // Two plucks of 0.0025 m at the same step and position equal one pluck of 0.005 m, bit for bit. Each
        // profile value of the small pluck is fl(0.0025·r), and doubling is exact, so 2·fl(0.0025·r) =
        // fl(0.005·r). The string is at rest before the plucks, so adding to zero is exact too, and so is
        // adding the second half to the first.
        let t = 0.0004;
        let halves = displacement_bits(&short_displacement_config(vec![
            pluck_at(t, 0.0025, 0.18),
            pluck_at(t, 0.0025, 0.18),
        ]));
        let whole = displacement_bits(&short_displacement_config(vec![pluck_at(t, 0.005, 0.18)]));
        assert_eq!(halves, whole);
    }

    #[test]
    fn no_plucks_leave_the_string_at_rest() {
        // Exact: arithmetic on zeros gives exact zeros.
        let config = short_displacement_config(Vec::new());
        assert!(
            displacement_bits(&config)
                .iter()
                .all(|&s| f64::from_bits(s) == 0.0)
        );
    }

    #[test]
    fn rejects_invalid_pluck_times() {
        for time_s in [-1e-9, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let err = error(|c| c.plucks.push(pluck_at(time_s, 0.001, 0.3)));
            assert!(
                matches!(err, SimulationError::InvalidPluckTime { index: 1, time_s: t } if t.to_bits() == time_s.to_bits()),
                "t = {time_s}: got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_plucks_at_or_after_the_end() {
        // Nt = 48, so the last step is 47. 47.4 samples rounds to 47 and is accepted; 47.6 rounds to 48, which
        // is the end. 1e300 s overflows to an infinite step.
        let at = |time_s| {
            Simulation::new(&short_displacement_config(vec![pluck_at(
                time_s, 0.001, 0.3,
            )]))
        };
        assert!(at(47.4 / 48_000.0).is_ok());
        for time_s in [47.6 / 48_000.0, 0.001, 1.0, 1e300] {
            assert_eq!(
                at(time_s).unwrap_err(),
                SimulationError::PluckAfterEnd { index: 0, time_s },
                "t = {time_s}"
            );
        }
    }

    #[test]
    fn whole_to_u32_converts_the_whole_range() {
        assert_eq!(whole_to_u32(0.0), 0);
        assert_eq!(whole_to_u32(-0.0), 0);
        assert_eq!(whole_to_u32(48.0), 48);
        assert_eq!(whole_to_u32(f64::from(u32::MAX)), u32::MAX);
    }

    #[test]
    fn step_emits_one_sample_per_transducer_in_order() {
        let mut simulation = Simulation::new(&SimulationConfig::reference()).unwrap();
        let mut emitted = Vec::new();
        simulation.step(|index, _| emitted.push(index));
        assert_eq!(emitted, [0, 1, 2]);
        assert_eq!(simulation.model().time_index(), 1);
    }
}
