# Implementation plan: RealSim 001, the damped plucked string

- Spec: `docs/specs/simple_harmonic_pluck_spec.md`
- Current code: `Cargo.toml` (package `realsim`, edition 2024, no dependencies, no `[lints]`) and a hello-world
  `src/main.rs`. Toolchain: rustc 1.100.1. cargo-nextest is not installed, so the quality gate runs `cargo test`.
- Standards: the project skills `rust-implementation`, `rust-testing` and `rust-architecture-review`.
- Quality gate: `.claude/skills/rust-implementation/scripts/check.sh`, which runs rustfmt, clippy with
  `--all-targets -D warnings`, the tests and rustdoc with `-D warnings`.

Notation: `u_i^n` is the displacement at grid point `i` and time step `n`. `δ²u_i = u_{i+1} − 2u_i + u_{i−1}`.
`C` is the Courant number and `D = γΔt/2`. `ε = f64::EPSILON ≈ 2.2e-16`.

---

## 1. Scope

### What will be built

1. A library crate (`src/lib.rs`) with six modules (`grid`, `excitation`, `model`, `transduction`, `simulation`,
   `output`) and a thin binary (`src/main.rs`).
2. A 1-D string with two fixed ends, uniform wave speed `c` and frequency-independent linear damping `γ`. It is
   stepped with the spec's FDTD scheme: the general update, the separate first step, and fixed boundaries. The
   CFL condition and every parameter range are validated when the model is constructed.
3. One triangular pluck (`A`, `p`), added to the resting string at time step 0 with zero initial velocity. The
   excitation owns its profile, an `Array1<f64>`.
4. Three transducer kinds (displacement, velocity and acceleration), each with a sensitivity `K` and a position
   `x_p` mapped to the nearest grid point. Any number of transducers can observe one simulation without changing it.
5. A simulation coordinator that runs one step per audio sample (`Δt = 1/fs`) and produces exactly
   `Nt = round(T·fs)` samples per transducer. It computes one extra displacement field after the last sample so the
   final central differences can be evaluated.
6. Output: reject non-finite samples, apply optional peak normalization independently per recording (default
   target 0.95), convert f64 to f32, and write mono 32-bit float WAV files with hound.
7. A binary that renders the spec's example configuration to `displacement.wav`, `velocity.wav` and
   `acceleration.wav` in an output directory.
8. Tests for every acceptance criterion (section 7), and the lint baseline from the rust-implementation skill.

### Out of scope, according to the spec

- Multiple excitations during a simulation, and excitation at any step other than 0
- Multidimensional physical models
- Frequency-dependent damping
- Real-time audio playback
- MIDI input
- Parallel processing and GPU acceleration
- Configuring the damping as T60. The spec requires only `γ` as an input.

Section 5 explains how the design stays open for these without building them.

### Out of scope, decided by this plan

- **Command-line flags or configuration files for parameters.** Configuration is the plain-data struct
  `SimulationConfig`. The binary uses `SimulationConfig::reference()`, which is the spec's example configuration.
  It accepts one optional argument, the output directory. **Decision D1:** the spec never mentions a CLI or a
  configuration format, and its architecture treats configuration as a struct input. A parser can be added later
  at the edge without touching the core.
- Other audio formats, bit depths, stereo output, and running more than one simulation step per audio sample.
- Benchmarks. Nothing in this plan optimizes beyond allocation-free, slice-based loops, so the skill's rule
  "measure before optimizing" has nothing to measure yet.

### Decision index

Each decision is recorded in full in the section listed.

| ID | Decision | Section |
|---|---|---|
| D1 | Configuration in code (`SimulationConfig`). The binary takes only an output directory. | 1 |
| D2 | The simulation logic lives in the library (`simulation` module). `main.rs` is wiring only. | 2.1 |
| D3 | The sample rate is an integer number of Hz (`NonZeroU32`), because WAV requires an integer rate. | 2.5.1 |
| D4 | The last grid position is exactly `L`, so the profile ends are exact zeros. | 2.5.1 |
| D5 | The initial sample is computed from the zero-velocity ghost level `u⁻¹ = u¹`, through the same transducer code path. | 2.6 |
| D6 | The CFL check allows 4 ULP of rounding: if `1 < C ≤ 1 + 4ε`, then `C` is set to exactly 1. | 2.6 |
| D7 | `apply_excitation` is accepted only at time step 0. Later calls return an error. | 2.5.3 |
| D8 | Sensitivity `K` must be finite. Any sign and zero are allowed. | 2.5.4 |
| D9 | `T` must be finite and positive, and `Nt` must be in `[1, u32::MAX]`. | 4 |
| D10 | The normalization target is configurable, with `0 < target ≤ 1` and default 0.95. | 2.5.6 |
| D11 | Errors are written by hand (std only). No `thiserror`. | 6 |
| D12 | The pickup index uses `f64::round` (ties away from zero) and is clamped to `Nx − 1`. | 2.6 |
| D13 | Zero transducers are allowed. The simulation then produces no recordings. | 2.5.5 |

---

## 2. Architecture

### 2.1 Modules, responsibilities and dependency direction

| Module | Single responsibility | Depends on |
|---|---|---|
| `grid` | The discretisation that every physics module shares: the 1-D spatial grid and the sample rate (`Δt = 1/fs`). | std |
| `excitation` | How energy enters the string: builds and owns the triangular pluck profile on a given grid. | `grid`, ndarray |
| `model` | Owns the string's physical state and advances it with the FDTD scheme. | `grid`, ndarray |
| `transduction` | Turns borrowed displacement fields into one audio sample per pickup. | `grid`, `model` (only `TimeLevels`), ndarray |
| `simulation` | Decides *when* things happen: builds the components from the configuration, applies the excitation at step 0, steps the model, and collects one recording per transducer. | `grid`, `excitation`, `model`, `transduction` |
| `output` | Validates, normalizes, converts and writes one recording as a WAV file. | std, hound (no crate-internal dependencies) |
| `main.rs` (bin) | Wiring: reference configuration → simulation → output files, plus error reporting. | `simulation`, `output`, `grid`, `transduction` |

```
            main.rs (binary: wiring, CLI argument, error report)
             |                         |
             v                         v
        simulation                   output  (std + hound; knows nothing of physics)
        /    |      \
       v     v       v
 excitation model <- transduction      (transduction uses model::TimeLevels only)
       \     |       /
        v    v      v
           grid                         (leaf: value types, std only)
```

- The graph is acyclic and points inward. The physics modules (`grid`, `excitation`, `model`, `transduction`)
  never depend on `output`, files or the CLI. `simulation` does not depend on `output` either. It returns recordings,
  and the binary decides where they go. This keeps the seam open for real-time playback (section 5).
- `excitation` and `model` do not depend on each other. The model accepts any borrowed profile
  (`ArrayView1<'_, f64>`), and the excitation only needs the grid. This matches the spec's split: the simulation
  decides *when* an excitation happens, and the excitation describes *how*.
- **Decision D2:** the spec allows `main.rs` to fulfil the simulation module's responsibility. The skills require
  the logic to live in `src/lib.rs` so integration tests can reach it. The spec's simulation role is therefore split:
  - `simulation` covers timing, stepping, transduction and recording. It is pure and testable.
  - `main.rs` decides where samples are delivered: the finalization through `output`.

  This is also why `Simulation` does not take the output configuration as an input, although the spec lists it as
  one. The binary passes it to `output`.
- `src/lib.rs` contains only the crate docs and `pub mod` declarations, plus `#[cfg(test)] mod test_support;`.
  There are no re-exports and no preludes, so each item has exactly one public path.

### 2.2 Ownership map

| Data | Rust type | Owner | Borrowed by |
|---|---|---|---|
| Spatial grid specification | `SpatialGrid` (Copy value) | `StringModel` (moved in at construction) | `Pluck::new` and `Transducer::new` as `&SpatialGrid` through `model.grid()` |
| Previous displacement field `u^{n−1}` | `Array1<f64>` | `StringModel.prev` | transducers, read-only, through `TimeLevels::prev()` during `advance` |
| Current displacement field `u^n` | `Array1<f64>` | `StringModel.curr` | `TimeLevels::curr()` during `advance`; `StringModel::displacement()` between steps |
| Next displacement field `u^{n+1}` (working buffer) | `Array1<f64>` | `StringModel.next` | `TimeLevels::next()` during `advance` |
| Excitation profile `I_i` | `Array1<f64>` | `Pluck.profile` | `StringModel::apply_excitation` as `ArrayView1<'_, f64>` |
| Transducer configuration | `Transducer` (Copy value) | `Simulation.transducers: Vec<Transducer>` | the observe closure, as `&Transducer` |
| Audio sample | `f64` | passed by value | — |
| Audio recording | `Vec<f64>` in `Recording` | `Simulation::render` creates it; the caller (`main`) owns the returned `Vec<Recording>` | `output::write_wav_file` as `&[f64]` |
| Output buffer | `Vec<f32>` | `output::prepare` returns it, and the writer consumes it locally | — |

The three displacement buffers are allocated once, in `StringModel::new`, with `Array1::zeros(Nx)`. They are
rotated with `std::mem::swap` and never reallocated or copied. `Pluck` is dropped at the end of `Simulation::new`,
after its profile has been added. No type uses `Rc`, `RefCell`, `Cell`, `Arc`, `Mutex` or global state.

### 2.3 Requirement → owner map

| Requirement (spec section) | Owner |
|---|---|
| Spatial grid `L`, `Nx`, `Δx = L/(Nx−1)`, `x_i = iΔx` (Spatial Grid) | `grid::SpatialGrid` |
| `Δt = 1/fs`, one step per audio sample (Numerical Stability) | `grid::SampleRate` |
| Triangular profile `I(x)`, `A` finite, `0 < p < L` (Modeling the Excitation) | `excitation::Pluck` |
| Resting initial state; additive excitation that keeps the velocity unchanged (Physical State, Simulation Flow) | `model::StringModel::{new, apply_excitation}` |
| General update, first step, fixed boundaries (Discretization) | `model::StringModel::advance` |
| CFL condition and parameter ranges validated at construction (Numerical Stability, Parameters) | `model::StringModel::new` and `grid` constructors |
| Buffers allocated once and rotated (Physical State) | `model::StringModel` |
| Transduction after computing `u^{n+1}` and before rotating (Transduction Timing) | `model::StringModel::advance` (closure ordering) |
| Three pickup formulas, `i_p = round(x_p/Δx)`, `0 ≤ x_p ≤ L` (Transduction) | `transduction::Transducer` |
| Initial sample from the initial conditions (Transduction Timing) | `model` (ghost level, D5) together with `transduction` |
| `Nt = round(T·fs)`, exactly `Nt` samples, one extra field (Simulation) | `simulation::Simulation` |
| Initialization and loop order (Simulation) | `simulation::Simulation::{new, step, render}` |
| Reject non-finite samples, peak normalization, f64→f32, WAV through hound (Output) | `output` |
| Three files from one simulation (Output, Definition of Done) | `main.rs` (one `Simulation::run`, three `write_wav_file` calls) |

### 2.4 Shared conventions

- Every public item has `///` docs whose first sentence says what it is. Each module has a `//!` doc. Public
  functions that return `Result` have `# Errors` sections, and functions with reachable panics have `# Panics`
  sections.
- Field names carry their units when the type does not: `length_m`, `wave_speed_m_s`, `damping_per_s`,
  `sample_rate_hz`, `duration_s`, `amplitude_m`, `position_m`.
- Every validation is written so that NaN fails, for example `x.is_finite() && x > 0.0`.
- Error enums are `#[non_exhaustive]` and implement `Display` (lowercase, no trailing period) and
  `std::error::Error`, with `source()` where they wrap another error. Each module has its own error types. There is
  no crate-wide error enum.
- Every numeric `as` cast lives in a small helper with `#[expect(clippy::cast_…, reason = "…")]`.

### 2.5 Module APIs

These are the public signatures and private fields, without bodies. "Plain data" structs have public fields and
no invariants. Validated types have private fields.

#### 2.5.1 `grid`

```rust
use std::num::NonZeroU32;

/// Uniform 1-D grid over [0, L] with `points` (Nx) points, both ends included.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpatialGrid {
    length_m: f64, // L, finite and > 0
    points: usize, // Nx >= 3
    dx_m: f64,     // L / (Nx - 1), finite and > 0
}

impl SpatialGrid {
    /// # Errors
    /// `GridError::InvalidLength`, `GridError::TooFewPoints`, `GridError::DegenerateSpacing`.
    pub fn new(length_m: f64, points: usize) -> Result<Self, GridError>;
    pub fn length_m(&self) -> f64;
    pub fn points(&self) -> usize;
    pub fn dx_m(&self) -> f64;
    pub fn last_index(&self) -> usize;             // Nx - 1
    /// x_i = i·Δx for i < Nx − 1, and exactly L for i = Nx − 1 (decision D4). Debug-asserts i < Nx.
    pub fn position_m(&self, index: usize) -> f64;
    /// round(x/Δx), clamped to Nx − 1. None unless x is finite and 0 <= x <= L.
    pub fn nearest_index(&self, x_m: f64) -> Option<usize>;
}

/// Audio sample rate. There is one simulation step per sample, so Δt = 1/fs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleRate(NonZeroU32);

impl SampleRate {
    /// # Errors
    /// `GridError::ZeroSampleRate` when `hz == 0`.
    pub fn new(hz: u32) -> Result<Self, GridError>;
    pub fn hz(self) -> NonZeroU32;
    pub fn dt_s(self) -> f64; // 1.0 / f64::from(hz): the conversion is lossless
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum GridError {
    InvalidLength(f64),
    TooFewPoints(usize),
    DegenerateSpacing { length_m: f64, points: usize },
    ZeroSampleRate,
}
```

- **Decision D3:** the spec says `fs > 0` and "finite". WAV stores the sample rate as an integer, and an integer
  rate is finite by construction, so `SampleRate` wraps `NonZeroU32`.
- **Decision D4:** `position_m(Nx − 1)` returns `L` itself rather than `(Nx − 1)·Δx`, which can differ from `L` by
  a rounding error. Together with `x_0 = 0`, this makes `I(0)` and `I(L)` exact zeros. The acceptance test for zero
  endpoints and the model's boundary check (section 4) both rely on this.

#### 2.5.2 `excitation`

```rust
use ndarray::{Array1, ArrayView1};
use crate::grid::SpatialGrid;

/// Plain data: pluck amplitude A and pluck position p.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PluckSpec {
    pub amplitude_m: f64,
    pub position_m: f64,
}

/// A triangular pluck evaluated on one grid. It owns its excitation profile.
#[derive(Debug, Clone, PartialEq)]
pub struct Pluck {
    spec: PluckSpec,
    profile: Array1<f64>, // I_i = I(x_i), with length grid.points()
}

impl Pluck {
    /// Evaluates I(x_i) at every grid point.
    /// # Errors
    /// `PluckError::NonFiniteAmplitude`, `PluckError::PositionOutsideString`.
    pub fn new(spec: PluckSpec, grid: &SpatialGrid) -> Result<Self, PluckError>;
    pub fn spec(&self) -> PluckSpec;
    pub fn profile(&self) -> ArrayView1<'_, f64>;
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum PluckError {
    NonFiniteAmplitude(f64),
    PositionOutsideString { position_m: f64, length_m: f64 },
}
```

The profile is built with `Array1::from_shape_fn(grid.points(), …)`. `I(x)` is evaluated as `A * (x / p)` for
`x ≤ p` and as `A * ((L − x) / (L − p))` for `x > p`. With this order, `x == p` gives exactly `A`, and `x = 0` or
`x = L` give exactly 0.

There is no `Excitation` trait. Only one excitation kind exists, and the skill says to add a trait when a second
implementation arrives.

#### 2.5.3 `model`

```rust
use ndarray::{Array1, ArrayView1};
use crate::grid::{SampleRate, SpatialGrid};

/// Plain data: the physical parameters of the string.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StringParams {
    pub wave_speed_m_s: f64, // c
    pub damping_per_s: f64,  // γ
}

/// A damped 1-D string with fixed ends, stepped with the explicit FDTD scheme.
/// It owns the whole physical state.
#[derive(Debug, Clone)]
pub struct StringModel {
    grid: SpatialGrid,
    sample_rate: SampleRate,
    params: StringParams,
    courant: f64,      // C in (0, 1], after the rounding allowance (D6)
    damping: f64,      // D = γΔt/2 >= 0
    prev: Array1<f64>, // u^{n−1}; has no meaning while time_index == 0
    curr: Array1<f64>, // u^n
    next: Array1<f64>, // working buffer for u^{n+1}
    time_index: usize, // n, the time step that `curr` holds
}

impl StringModel {
    /// Validates the parameters and returns a string at rest (time step 0, all fields zero).
    /// # Errors
    /// `ParamError::{InvalidWaveSpeed, InvalidDamping, Unstable, CourantNotPositive}`.
    pub fn new(grid: SpatialGrid, sample_rate: SampleRate, params: StringParams) -> Result<Self, ParamError>;
    pub fn grid(&self) -> &SpatialGrid;
    pub fn sample_rate(&self) -> SampleRate;
    pub fn params(&self) -> StringParams;
    pub fn courant(&self) -> f64;
    pub fn damping_number(&self) -> f64; // D
    pub fn time_index(&self) -> usize;
    /// The current displacement field u^n.
    pub fn displacement(&self) -> ArrayView1<'_, f64>;
    /// Adds a displacement profile to the resting state without introducing velocity.
    /// Repeated calls at step 0 add up.
    /// # Errors
    /// `ProfileError::{LengthMismatch, NonFinite, NonZeroAtBoundary, AfterStart}`. The state is unchanged on error.
    pub fn apply_excitation(&mut self, profile: ArrayView1<'_, f64>) -> Result<(), ProfileError>;
    /// Computes u^{n+1} and enforces the boundaries, then lets `observe` borrow (u^{n−1}, u^n, u^{n+1}),
    /// then rotates the buffers and increments time_index. Returns what `observe` returned.
    /// It does not allocate.
    pub fn advance<R>(&mut self, observe: impl FnOnce(&TimeLevels<'_>) -> R) -> R;
}

/// A read-only view of three consecutive displacement fields and the time step.
/// All three views have the same length.
#[derive(Debug, Clone, Copy)]
pub struct TimeLevels<'a> {
    prev: ArrayView1<'a, f64>,
    curr: ArrayView1<'a, f64>,
    next: ArrayView1<'a, f64>,
    dt_s: f64,
}

impl<'a> TimeLevels<'a> {
    /// Debug-asserts that the lengths are equal. `pub(crate)`, so unit tests can build synthetic levels.
    pub(crate) fn new(prev: ArrayView1<'a, f64>, curr: ArrayView1<'a, f64>, next: ArrayView1<'a, f64>, dt_s: f64) -> Self;
    /// u^{n−1}. At n = 0 this is the zero-velocity ghost level u^{−1} = u^1 (decision D5).
    pub fn prev(&self) -> ArrayView1<'a, f64>;
    pub fn curr(&self) -> ArrayView1<'a, f64>;
    pub fn next(&self) -> ArrayView1<'a, f64>;
    pub fn dt_s(&self) -> f64;
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum ParamError {
    InvalidWaveSpeed(f64),
    InvalidDamping(f64),
    Unstable { courant: f64 },            // C > 1 + 4ε
    CourantNotPositive { courant: f64 },  // C <= 0 or NaN, e.g. c·Δt underflows to zero
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum ProfileError {
    LengthMismatch { expected: usize, actual: usize },
    NonFinite { index: usize, value: f64 },
    NonZeroAtBoundary { first: f64, last: f64 },
    AfterStart { time_index: usize },
}
```

- **Why a closure.** `advance` takes the observer as a closure, so the spec's order (compute, observe, rotate) is
  enforced by the type system:
  - observation cannot happen before `next` is computed or after the rotation;
  - the observer holds only shared borrows, so transduction cannot modify the state;
  - the higher-ranked lifetime on `TimeLevels<'_>` prevents views from escaping the call.

  The closure is generic, so dispatch is static and inlinable. It costs one call per time step, not one per grid
  point.
- `TimeLevels` is a public struct with a lifetime on purpose: it is a borrowed view. That is the case the skill
  allows.
- **Decision D7:** the spec defines velocity-preserving additive excitation in general, but uses it only at step 0.
  At step 0, `apply_excitation` adds the profile to `curr` (`u⁰`). The zero initial velocity follows from the first
  step formula. At any later step it returns `ProfileError::AfterStart`, and nothing in this spec reaches that path.
  The rule for later steps is designed but not built (section 5), so later excitations will not be applied with a
  silently wrong velocity.
- No trait for "a physical model". There is one model, and the skill says to introduce a trait when a second one
  exists (section 5).

#### 2.5.4 `transduction`

```rust
use std::fmt;
use crate::grid::SpatialGrid;
use crate::model::TimeLevels;

/// The physical quantity a pickup reads from the string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Quantity {
    Displacement,
    Velocity,
    Acceleration,
}

impl Quantity {
    pub const ALL: [Self; 3] = [Self::Displacement, Self::Velocity, Self::Acceleration];
    /// "displacement", "velocity" or "acceleration". Also used as the output file stem.
    pub fn as_str(self) -> &'static str;
}
impl fmt::Display for Quantity { /* writes as_str() */ }

/// Plain data for one pickup: quantity, sensitivity K and position x_p.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransducerSpec {
    pub quantity: Quantity,
    pub sensitivity: f64,
    pub position_m: f64,
}

/// A validated pickup bound to a grid index.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transducer {
    quantity: Quantity,
    sensitivity: f64, // K, finite (D8)
    index: usize,     // i_p = round(x_p / Δx) < Nx
}

impl Transducer {
    /// # Errors
    /// `TransducerError::NonFiniteSensitivity`, `TransducerError::PositionOutsideString`.
    pub fn new(spec: TransducerSpec, grid: &SpatialGrid) -> Result<Self, TransducerError>;
    pub fn quantity(&self) -> Quantity;
    pub fn sensitivity(&self) -> f64;
    pub fn index(&self) -> usize;
    /// One audio sample at time step n, from borrowed levels:
    ///   Displacement: K·u^n[i_p]
    ///   Velocity:     K·(u^{n+1}[i_p] − u^{n−1}[i_p]) / (2Δt)
    ///   Acceleration: K·(u^{n+1}[i_p] − 2u^n[i_p] + u^{n−1}[i_p]) / Δt²
    /// # Panics
    /// If `levels` has no more than `index()` points, which means the transducer was built for a
    /// different grid. `Simulation` builds both from the same grid, so this cannot happen there.
    pub fn sample(&self, levels: &TimeLevels<'_>) -> f64;
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum TransducerError {
    NonFiniteSensitivity(f64),
    PositionOutsideString { position_m: f64, length_m: f64 },
}
```

- The transducer kinds are an enum, not a trait. There are three known variants, the `match` per sample is static,
  and the variants carry the same data.
- `Quantity` is deliberately not `#[non_exhaustive]`. When a quantity is added, the exhaustive matches in `main`
  and the tests should stop compiling until they handle it.
- **Decision D8:** the spec gives no range for `K`. It must be finite. Zero is allowed (silence), and a negative
  value inverts the polarity.

#### 2.5.5 `simulation`

```rust
use crate::excitation::{PluckError, PluckSpec};
use crate::grid::{GridError, SampleRate};
use crate::model::{ParamError, ProfileError, StringModel, StringParams};
use crate::transduction::{Quantity, Transducer, TransducerError, TransducerSpec};

/// Plain data: everything needed to run one simulation.
#[derive(Debug, Clone, PartialEq)]
pub struct SimulationConfig {
    pub duration_s: f64,   // T
    pub sample_rate_hz: u32,
    pub length_m: f64,     // L
    pub points: usize,     // Nx
    pub string: StringParams,
    pub pluck: PluckSpec,
    pub transducers: Vec<TransducerSpec>,
}

impl SimulationConfig {
    /// The spec's example configuration: T = 5 s, fs = 48 kHz, L = 0.6 m, Nx = 121, c = 240 m/s,
    /// γ = 2.7631 1/s, A = 0.005 m, p = 0.18 m, and three pickups at 0.15 m with K = 1.0.
    pub fn reference() -> Self;
}

/// The audio produced by one transducer.
#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    pub quantity: Quantity,
    pub samples: Vec<f64>,
}

/// One physical simulation observed by any number of transducers.
#[derive(Debug, Clone)]
pub struct Simulation {
    model: StringModel,
    transducers: Vec<Transducer>,
    sample_count: usize, // Nt
}

impl Simulation {
    /// Validates the configuration, builds the model at rest, builds the pluck and the transducers on the
    /// model's grid, and applies the pluck at step 0.
    /// # Errors
    /// Every validation error, wrapped in `SimulationError`.
    pub fn new(config: &SimulationConfig) -> Result<Self, SimulationError>;
    pub fn sample_rate(&self) -> SampleRate;
    pub fn sample_count(&self) -> usize;
    pub fn model(&self) -> &StringModel;
    pub fn transducers(&self) -> &[Transducer];
    /// Advances one time step and calls `emit(transducer_index, sample)` once per transducer.
    /// Does not allocate.
    pub fn step(&mut self, emit: impl FnMut(usize, f64));
    /// Renders the next `samples` samples. One Vec per transducer is preallocated to exactly `samples`,
    /// in the order of `transducers()`.
    pub fn render(&mut self, samples: usize) -> Vec<Recording>;
    /// Renders exactly `sample_count()` samples from step 0.
    pub fn run(self) -> Vec<Recording>;
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SimulationError {
    Grid(GridError),
    Model(ParamError),
    Excitation(PluckError),
    Profile(ProfileError),
    Transducer { index: usize, source: TransducerError },
    InvalidDuration(f64),
    SampleCountOutOfRange { duration_s: f64, sample_rate_hz: u32 },
}
```

- `From` is implemented for `GridError`, `ParamError`, `PluckError` and `ProfileError`, because each conversion is
  unambiguous. Transducer errors are mapped with `map_err`, so the error records which transducer failed.
  `source()` returns the wrapped error.
- `Simulation: Send + Sync`, asserted at compile time in a test.
- **Decision D13:** an empty transducer list is valid. It renders no recordings. This keeps `step` and `render`
  total and needs no special case.

#### 2.5.6 `output`

```rust
use std::{io, num::NonZeroU32, path::{Path, PathBuf}};

/// A peak normalization target in (0, 1].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeakTarget(f64);

impl PeakTarget {
    pub const DEFAULT: Self = Self(0.95);
    /// # Errors
    /// `InvalidPeakTarget` unless the level is finite and 0 < level <= 1.
    pub fn new(level: f64) -> Result<Self, InvalidPeakTarget>;
    pub fn get(self) -> f64;
}

/// The rejected level, returned by `PeakTarget::new`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InvalidPeakTarget(pub f64);

/// Whether a recording is peak-normalized before it is written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Normalization {
    /// Keeps absolute amplitudes. Float WAV can hold samples outside [-1, 1], which DAWs may clip on playback.
    Disabled,
    Peak(PeakTarget),
}
impl Default for Normalization { /* Peak(PeakTarget::DEFAULT) */ }

/// Plain data: the WAV output settings (always mono, 32-bit float).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputConfig {
    pub sample_rate_hz: NonZeroU32,
    pub normalization: Normalization,
}

/// Finalization steps 1–3: reject non-finite samples, normalize if enabled, convert to f32.
/// # Errors
/// `OutputError::NonFiniteSample`, `OutputError::SampleOutOfRange`.
pub fn prepare(samples: &[f64], normalization: Normalization) -> Result<Vec<f32>, OutputError>;

/// `prepare`, then encode a mono 32-bit float WAV into `writer` (finalization step 4).
/// # Errors
/// The errors of `prepare`, or `OutputError::Encode`.
pub fn write_wav<W: io::Write + io::Seek>(writer: W, samples: &[f64], config: &OutputConfig) -> Result<(), OutputError>;

/// `prepare` first, so no file is created for invalid data, then write to `path`, replacing any existing file.
/// # Errors
/// The errors of `prepare`, or `OutputError::File`, which carries the path.
pub fn write_wav_file(path: &Path, samples: &[f64], config: &OutputConfig) -> Result<(), OutputError>;

#[derive(Debug)]
#[non_exhaustive]
pub enum OutputError {
    NonFiniteSample { index: usize, value: f64 },
    SampleOutOfRange { index: usize, value: f64 }, // abs(value) > f32::MAX; reachable only without normalization
    Encode(hound::Error),
    File { path: PathBuf, source: hound::Error },
}
```

- The writer uses `hound::WavSpec { channels: 1, sample_rate, bits_per_sample: 32, sample_format: Float }`. It
  calls `WavWriter::new` (any `Write + Seek`) or `WavWriter::create` (a path), then `write_sample(f32)`, then
  `finalize()`, and propagates each error. `finalize` is always called explicitly, because hound's `Drop` ignores
  errors. These signatures were checked against the hound 3.5.1 source.
- `output` takes `&[f64]` and a `NonZeroU32`, and knows nothing about the physics. The binary passes
  `simulation.sample_rate().hz()`.
- **Decision D10:** "Default peak normalization 0.95" implies the target can be configured. It must be in
  `(0, 1]`, so normalized audio never exceeds full scale.

#### 2.5.7 `main.rs`

```rust
//! Binary entry point: renders the reference configuration to three WAV files.
fn main() -> std::process::ExitCode;                                        // parses 0 or 1 arguments; usage error exits with 2
fn run(out_dir: &std::path::Path) -> Result<Vec<std::path::PathBuf>, Box<dyn std::error::Error>>;
fn report(error: &dyn std::error::Error);                                   // prints the error and its source() chain to stderr
```

The usage is `realsim [OUT_DIR]`, where `OUT_DIR` defaults to the current directory and is created with
`fs::create_dir_all`. The binary:

1. builds `SimulationConfig::reference()`;
2. runs `Simulation::new(...)?.run()` once;
3. writes each recording to `OUT_DIR/<quantity>.wav` with `Normalization::default()`;
4. prints the paths it wrote.

`Box<dyn Error>` is acceptable here, at the binary edge.

### 2.6 Numerical core

**Coefficients.** `StringModel::new` precomputes `C²`, `C²/2`, `1 − D` and `1/(1 + D)`. Multiplying by the
reciprocal is a rounding-level change from dividing. For `D = 0` the reciprocal is exactly 1, so nothing changes.

**General step** (`time_index ≥ 1`), for interior points `i ∈ {1, …, Nx−2}`:

`u_i^{n+1} = (2u_i^n − (1−D)·u_i^{n−1} + C²·(u_{i+1}^n − 2u_i^n + u_{i−1}^n)) · 1/(1+D)`

Then `next[0] = next[Nx−1] = 0.0` is assigned on every step (spec loop step 2).

**First step** (`time_index == 0`), for interior points:

`u_i^1 = u_i^0 + (C²/2)·(u_{i+1}^0 − 2u_i^0 + u_{i−1}^0)`

with the same boundary assignment. Damping does not appear, as in the spec.

**Ghost level at n = 0 (decision D5).** During the first `advance`, the observer receives
`TimeLevels { prev: view of next, curr: u⁰, next: u¹ }`. Borrowing the `next` buffer twice is allowed, because both
borrows are shared, and nothing is copied.

Why this is correct:
- The initial condition `∂u/∂t(x,0) = 0`, discretized centrally, gives `(u¹ − u⁻¹)/(2Δt) = 0`, so `u⁻¹ = u¹`.
- Substituting `u⁻¹ = u¹` into the general update gives `2u¹ = 2u⁰ + C²δ²u⁰`. The damping terms cancel. This is
  exactly the spec's first-step formula, so the ghost level is the relation that formula is derived from.

So the transducers' central differences at n = 0 reproduce the spec's initial conditions:
- displacement is `K·u⁰[i_p]`;
- velocity is `K·(u¹ − u¹)/(2Δt)`, which is exactly 0;
- acceleration is `K·(2u¹ − 2u⁰)/Δt² = K·C²δ²u⁰/Δt² = K·c²δ²u⁰/Δx²`, equal up to rounding, and exactly 0 at the
  fixed ends.

This is how this plan realizes "the initial audio sample is determined separately using the known initial
conditions", with a single transduction code path. The test `initial_samples_match_spec_initial_conditions`
compares the result with the spec's formulas evaluated independently.

**Rotation.** After `observe` returns, two swaps run: `swap(prev, curr)`, then `swap(curr, next)`. The result is
prev = old curr, curr = old next, and next = old prev. The stale data in `next` is fully overwritten on the next
step. Then `time_index += 1`.

**Loop shape.** The loop works on slices: `as_slice()`/`as_slice_mut()` on the owned arrays, with
`expect("Array1::zeros is contiguous")`. It zips `next[1..last]`, `prev[1..last]` and `curr.windows(3)`. The
coefficients are copied into locals before the loop. There is no allocation and no logging, and bounds checks can
be elided.

**Courant number and the rounding allowance (decision D6).**
- `C = c · Δt / Δx`, with `Δt = 1.0 / f64::from(fs)` and `Δx = L / (Nx − 1)`.
- If `C` is NaN or `C ≤ 0`, the result is `CourantNotPositive`.
- If `C > 1 + 4ε`, the result is `Unstable`.
- If `1 < C ≤ 1 + 4ε`, `C` is set to exactly `1.0` and the coefficients use the snapped value.

Rationale:
- A sweep over decimal configurations that are mathematically at `C = 1` found that about 17% of them compute
  `1 + 1 ULP`. For example, `L = 0.29 m, c = 240 m/s, fs = 48 kHz, Nx = 59` gives `C = 1.0000000000000002`.
- Rejecting those would make the spec's preferred operating point at `C = 1` fragile.
- Four ULP is a relative change of 9e-16 in `c`, which is physically meaningless.
- The spec's reference configuration computes exactly `1.0`.
- The equivalent bound on points, `Nx ≤ 1 + L·fs/c`, appears in the error message.

**Pickup index (decision D12).** `i_p = round(x_p / Δx)`, using `f64::round` (ties away from zero). The result is
clamped to `Nx − 1`, because `L/Δx` can round slightly above `Nx − 1`. It is converted to `usize` in one helper with
`#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "rounded, non-negative and at most Nx − 1")]`.

**Sample count.** `Nt = (T · f64::from(fs)).round()`. It is checked to lie in `[1, u32::MAX]` before the cast,
which happens in one helper with `#[expect(..., reason)]`.

**Normalization.**
- `peak = max abs(v)`. A maximum is exact and does not depend on order. If `peak == 0`, the samples are returned
  unchanged, so silence stays silent.
- Otherwise, `s = target · (v / peak)`. With this order of operations, IEEE rounding is monotone:
  - `abs(v) ≤ peak` implies `fl(abs(v)/peak) ≤ 1`, which implies `abs(s) ≤ target` exactly;
  - the peak sample itself maps to exactly `target`.

  Computing `v · (target/peak)` instead could exceed `target` by one ULP.
- f64 is converted to f32 with `as`, which rounds to nearest. The range check `abs(s) ≤ f32::MAX` runs first. That
  check can only fail when normalization is disabled.

---

## 3. Data flow

### 3.1 Initialization (`Simulation::new`, then the start of `render`)

| Spec step | Call | Ownership and borrows |
|---|---|---|
| (validation) | `sample_count(duration_s, rate)` checks `T` and `Nt` | values only |
| 1. Construct and validate the physical model | `SpatialGrid::new(L, Nx)?`, `SampleRate::new(fs)?`, `StringModel::new(grid, rate, config.string)?` | the grid is **moved** into the model; three `Array1::zeros(Nx)` are allocated, and this is the only allocation of fields |
| 2. Initialize at rest | part of `StringModel::new` (`time_index = 0`, all fields 0.0) | the model owns its state |
| 3. Construct the excitation profile on the model's grid | `Pluck::new(config.pluck, model.grid())?` | `&SpatialGrid` is borrowed from the model; `Pluck` owns `Array1` `I_i` |
| 4. Construct the transducers | `Transducer::new(spec, model.grid())` for each spec, collected into `Vec<Transducer>` | `&SpatialGrid` is borrowed; `Simulation` owns the `Vec` |
| 6. Apply the excitation | `model.apply_excitation(pluck.profile())?` | `ArrayView1` is borrowed from `Pluck`; the model adds it into `curr` (`u⁰ = 0 + I`) |
| — | `Pluck` is dropped when `new` returns | the profile is freed outside the stepping loop |
| 5. Allocate the recording buffers | the start of `render(Nt)`: one `Vec::with_capacity(Nt)` per transducer | `render` owns them until it returns them |
| 7. Calculate the first field after the initial one | the first `model.advance(...)`: `next ← u¹` (first-step formula), boundaries 0.0 | `&mut` model |
| 8. Transduce the initial state | inside the same `advance` call: `observe(&TimeLevels { prev: u¹ (ghost), curr: u⁰, next: u¹ })`, then `transducer.sample` pushes sample 0 for each transducer | shared borrows only; the observer cannot mutate |
| — | rotate: prev = u⁰, curr = u¹; `time_index = 1` | swaps only |

Step 5 runs after step 6 here, because recordings are allocated when rendering starts. Allocation has no observable
effect, so the order does not matter. Building the model before the pluck and the transducers follows the spec,
because both need the model's grid.

### 3.2 One simulation step (n ≥ 1, through `Simulation::step` → `StringModel::advance`)

```
state before:  prev = u^{n−1}, curr = u^n, next = stale, time_index = n
1. next[i] ← general update(prev[i], curr[i−1..=i+1])   for i in 1..=Nx−2   (spec loop step 1)
2. next[0] = next[Nx−1] = 0.0                                                (spec loop step 2)
3. observe(&TimeLevels{prev: u^{n−1}, curr: u^n, next: u^{n+1}, dt})         (spec loop step 3)
     for (k, t) in transducers: emit(k, t.sample(levels))  →  recordings[k].push(sample n)   (spec loop step 4)
4. swap(prev, curr); swap(curr, next); time_index = n + 1                    (spec loop step 5)
state after:   prev = u^n, curr = u^{n+1}, next = stale (old u^{n−1} buffer)
```

The step borrows `&mut self.model` for `advance`. The closure borrows `&self.transducers` and the caller's
`emit`/recordings, which are disjoint fields. Nothing is allocated, locked or written to a file.

### 3.3 Timeline: exactly `Nt` samples plus one extra field

| Call | Levels observed (prev, curr, next) | Sample emitted | `time_index` after |
|---|---|---|---|
| `advance` #1 | (u¹ ghost, u⁰, u¹) | 0 | 1 |
| `advance` #2 | (u⁰, u¹, u²) | 1 | 2 |
| … | … | … | … |
| `advance` #Nt | (u^{Nt−2}, u^{Nt−1}, u^{Nt}) | Nt − 1 | Nt |

`run` calls `advance` exactly `Nt` times. The last call computes `u^{Nt}`, one field beyond the last sampled step,
as the spec requires.

### 3.4 Finalization (binary, through `output`)

For each `Recording`, in transducer order, `write_wav_file(out_dir/<quantity>.wav, &recording.samples, &config)`
runs these steps:

1. Validate: every sample is finite (`NonFiniteSample`).
2. Normalize: find the peak and apply `target·(v/peak)` if enabled.
3. Convert to f32, with the range check.
4. Create the file, write the samples, and finalize it.

Normalization is computed independently for each recording. The physical simulation ran once.

---

## 4. Error handling

Every check is written so that NaN fails. Errors carry the offending value and, where useful, the index or the
transducer number.

| Module and type | Variant | Constraint validated (spec source) |
|---|---|---|
| `grid::GridError` | `InvalidLength(L)` | `L` finite and `L > 0` (Spatial Grid; both parameter tables) |
| | `TooFewPoints(Nx)` | `Nx ≥ 3` (both parameter tables) |
| | `DegenerateSpacing { L, Nx }` | the derived `Δx = L/(Nx−1)` is finite and `> 0`; this guards against underflow for subnormal `L` |
| | `ZeroSampleRate` | `fs > 0`; finite by construction (D3) |
| `excitation::PluckError` | `NonFiniteAmplitude(A)` | `A` finite (Excitation table) |
| | `PositionOutsideString { p, L }` | `p` finite and `0 < p < L` (Excitation table). `L > 0` and `Nx ≥ 3` are already guaranteed by the `SpatialGrid` type |
| `model::ParamError` | `InvalidWaveSpeed(c)` | `c` finite and `c > 0` |
| | `InvalidDamping(γ)` | `γ` finite and `γ ≥ 0` |
| | `Unstable { courant }` | CFL: `C = cΔt/Δx ≤ 1`, equivalently `Nx ≤ 1 + L·fs/c`, with the 4-ULP allowance (D6) |
| | `CourantNotPositive { courant }` | `C > 0` and finite (table: `0 < C ≤ 1`) |
| | (derived, no variant) | `Δx`, `Δt`, `D = γΔt/2 ≥ 0`: finite because their inputs were validated |
| `model::ProfileError` | `LengthMismatch { expected, actual }` | the profile has `Nx` points (the model and the excitation agree on the grid) |
| | `NonFinite { index, value }` | every profile value is finite, so NaN never enters the state |
| | `NonZeroAtBoundary { first, last }` | the profile is exactly 0 at both ends, so the fixed boundary conditions hold throughout |
| | `AfterStart { time_index }` | an excitation is applied only at step 0 (D7) |
| `transduction::TransducerError` | `NonFiniteSensitivity(K)` | `K` finite (D8) |
| | `PositionOutsideString { x_p, L }` | `x_p` finite and `0 ≤ x_p ≤ L` (Transduction) |
| `simulation::SimulationError` | `Grid`, `Model`, `Excitation`, `Profile` | wrap the errors above (`source()` returns them) |
| | `Transducer { index, source }` | which transducer failed, and why |
| | `InvalidDuration(T)` | `T` finite and `T > 0` (D9) |
| | `SampleCountOutOfRange { T, fs }` | `1 ≤ Nt = round(T·fs) ≤ u32::MAX`, so the cast is lossless and the request is sane (D9) |
| `output::OutputError` | `NonFiniteSample { index, value }` | "the output module must reject non-finite audio samples" (Output) |
| | `SampleOutOfRange { index, value }` | `abs(v) ≤ f32::MAX` after optional normalization, so the f32 conversion cannot produce ±inf. This covers acceptance criterion "no NaN or infinite values" for the f32 output |
| | `Encode(hound::Error)` | encoding into an in-memory or caller-supplied writer failed |
| | `File { path, source }` | creating, writing or finalizing the file failed; the path is included so the user can act on it |
| `output::InvalidPeakTarget` | (struct) | target finite and `0 < target ≤ 1` (D10) |

**Panics.** Panics are reserved for bugs:
- `Transducer::sample` panics, as documented, on levels from a different grid. `Simulation` makes this
  unreachable.
- `as_slice().expect(...)` holds because the arrays are owned, contiguous `Array1` values.
- `debug_assert!`s check the index range and the `TimeLevels` lengths.

No `unwrap()` appears outside tests. No validated input can cause a panic.

**Overflow with finite inputs.** Extreme but finite values, such as `K = 1e308`, can overflow to ±inf in the
recordings. `run` does not fail in that case. `output` rejects the result with `NonFiniteSample`, as the spec
requires. The test `prepare_rejects_non_finite_samples` and the documentation cover this.

**Reporting.** Library errors are typed. Only `main.rs` uses `Box<dyn Error>`. It prints `error: {e}` followed by
each `caused by: {source}` and exits with `ExitCode::FAILURE`.

---

## 5. Future extensions: what keeps the design open (without building them)

### Concurrency model today

There is one thread, the main thread. It owns the `Simulation`, which owns the `StringModel` and the transducers,
and then the returned recordings. There is no shared state, interior mutability, global state, lock, atomic or
`unsafe` code, and `unsafe_code = "forbid"` is set. Every core type is `Send + Sync` through auto traits:
`Array1<f64>` and plain values. A test asserts this at compile time, so a later `Rc` or `RefCell` field fails the
build.

### Real-time playback

- `Simulation::step(emit)` is the unit of work an audio callback needs. It does no allocation, no locking, no I/O
  and has no unbounded loops: one stencil pass over `Nx` points plus one `match` per transducer. The buffers are
  preallocated in `new`.
- A future real-time renderer would own a `Simulation`, which it can do because the type is `Send` and can be moved
  to the audio thread before playback starts. It would call `step` once per frame and write into the host buffer.
  It would not need `render` or `run`.
- Output is already a separate sink. `simulation` does not depend on `output`, so a playback sink replaces file
  writing at the edge (in `main` or a new `playback` module) without touching the core.
- Every parameter is fixed at construction, and the coefficients are precomputed. Run-time parameter changes would
  arrive as plain-data commands over a preallocated SPSC ring buffer, which is the rust-implementation skill's
  pattern. Nothing in the current types would need a lock.

### Parallel processing

- The update writes each interior `next[i]` from read-only `prev` and `curr`, as the spec notes. The loop is already
  written over slices: `next[1..last]` zipped with `prev[1..last]` and `curr.windows(3)`. Moving to
  `par_chunks_mut` or `split_at_mut` over `std::thread::scope` is a change inside `StringModel::advance` alone.
  `prev` and `curr` are shared immutably, and each chunk owns its own part of `next`. This is option 1 in the
  skill's concurrency ladder: no sharing.
- The stencil has no reduction, so a parallel update is bit-identical to the sequential one, and the determinism
  test (section 7) would guard it. The only reduction in the pipeline, the peak in normalization, is a maximum,
  which is exact and independent of order.
- Independent simulations, such as a parameter sweep, can already run in parallel. A `Simulation` is `Send` and
  shares nothing, so a caller can use one `thread::scope` task per configuration.
- The state lives in contiguous `f64` buffers that can be split or uploaded to a GPU.

### Multiple excitations

- Only `simulation` decides when an excitation happens. `excitation` is time-agnostic: it produces a profile on a
  grid. `model` accepts any `ArrayView1` profile. This is the split the spec asks for.
- The planned rule for an excitation at step `n > 0` is defined now but not built. By superposition, the
  excitation should behave like a fresh zero-velocity pluck started at step `n`, so the model would apply:
  - `curr += I`
  - `prev += I + (C²/2)·δ²I`, on interior points

  This is the ghost relation `u⁻¹ = u¹` of a zero-velocity start, shifted to step `n`. Because the scheme is
  linear, the result is exactly the original trajectory plus a fresh pluck's trajectory. The central-difference
  velocity that the transducers see at step `n` is therefore unchanged, which is the "take the numerical
  representation into account" requirement. Adding `I` to `curr` alone would introduce a velocity, as the spec
  warns. Adding it to both `prev` and `curr` would keep only the backward-difference velocity, which is first-order
  accurate.
- Building the extension means four things:
  1. implement that rule in place of `ProfileError::AfterStart` (D7);
  2. let `SimulationConfig` carry a schedule `Vec<(usize, PluckSpec)>`, sorted by step;
  3. apply the due events before each `step`;
  4. test it with a superposition test: a pluck at step `k` equals a time-shifted single run added to the original.
- For real-time input, profiles are computed off the audio thread and sent pre-built through an SPSC queue. They
  are dropped off the audio thread, so the callback never allocates or frees.

### Other listed extensions

- **Multidimensional models.** This is the second physics model, and that is when a model trait becomes justified.
  `TimeLevels`, `SpatialGrid` and the transducer index type generalize to `ArrayView<D>` and `D`-dimensional
  indices. The change is confined to `grid`, `model` and `transduction`.
- **Frequency-dependent damping.** This changes the model's stencil and coefficients only, plus possibly the
  boundary handling for a wider stencil. No other module depends on the stencil.
- **MIDI input.** This is an event source at the `simulation` level that maps notes to excitations, which is the
  same seam as multiple excitations.

---

## 6. Dependencies

| Crate | Version requirement (cached locally) | Kind | Reason |
|---|---|---|---|
| `ndarray` | `"0.17"` (0.17.2) | normal | Named by the spec for spatial fields (`Array1`, `ArrayView1`). Default features (`std`) only. API checked against the 0.17.2 source: `Array1::zeros`, `from_shape_fn`, `as_slice`/`as_slice_mut`, `windows`, `as_ptr`; views are `Copy`. |
| `hound` | `"3.5"` (3.5.1) | normal | Named by the spec for WAV output. API checked against the 3.5.1 source: `WavSpec`, `SampleFormat::Float`, `WavWriter::{new, create, write_sample, finalize}`, `WavReader::{new, open, spec, len, samples}`. |
| `proptest` | `"1.12"` (1.12.0), `default-features = false, features = ["std"]` | dev | Property tests for invariants over parameter domains, required by the rust-testing skill. The disabled defaults (`fork`, `timeout`, `bit-set`) are not needed. Tests use `ProptestConfig { cases, rng_seed: RngSeed::Fixed(…), ..ProptestConfig::default() }` for determinism. |
| `tempfile` | `"3"` (3.27.0) | dev | Temporary directories for WAV-file and binary tests. The skill forbids fixed paths. |

Not added, and not to be added during implementation:
- `thiserror`: decision D11. Errors are written by hand, following the skill's std-only pattern, which avoids a
  proc-macro dependency.
- `approx`: a 10-line `assert_close` helper covers it.
- Also excluded: `rayon`, `rtrb`, `cpal`, `loom` (future work); `clap` (D1); `insta` (no snapshot tests); and
  `criterion` and any FFT crate (the frequency is measured by modal projection, section 7).

Every transitive dependency is in the local registry cache. If the network is unavailable, use `cargo … --offline`.

**Other `Cargo.toml` changes**, made in step 1 before any code exists, so they cannot surface warnings on existing
code:
- `rust-version = "1.88"`, which is the MSRV of proptest 1.12. Edition 2024 needs 1.85. Because of this setting,
  tests use `assert!(matches!(…))`, not `assert_matches!` (1.96).
- The `[lints.rust]` and `[lints.clippy]` baseline from `.claude/skills/rust-implementation/references/lints.md`,
  verbatim, plus `missing_docs = "warn"`. That lint enforces the skill's rule that every public item is documented.
  The baseline is proposed in this plan, as the skill requires. If the human declines it, drop it from step 1;
  nothing else depends on it.
- `clippy.toml` from the same reference, allowing unwrap, expect, dbg and print in tests.

---

## 7. Test plan

### 7.1 Organization

- **Unit tests** go in `#[cfg(test)] mod tests` at the bottom of each module. They can use the `pub(crate)` item
  `TimeLevels::new` to build synthetic levels.
- `src/test_support.rs` (`#[cfg(test)]`, `pub(crate)`) holds the unit-test helper `assert_close(actual, expected,
  abs_tol, rel_tol)`, marked `#[track_caller]`.
- **Integration tests** form a single test crate, `tests/integration/main.rs`, with modules `common`, `properties`,
  `model_physics`, `transduction`, `output_files`, `cli` and `thread_safety`. Using one crate means:
  - one binary to link;
  - shared helpers are never dead code in a crate that uses only some of them;
  - helpers are `pub(crate)`, which satisfies `unreachable_pub`.

  Each file starts with a `//!` doc, for `missing_docs`.
- Helpers in `tests/integration/common.rs`. They are oracles derived from the math, independent of the
  implementation's update code, and each is added in the step where it is first used:
  - `assert_close`
  - `string_model(length_m, points, sample_rate_hz, wave_speed_m_s, damping_per_s) -> StringModel`
  - `reference_with(duration_s, transducers) -> SimulationConfig`
  - `discrete_energy(levels: &TimeLevels<'_>, courant: f64) -> f64`, which computes
    `E^{n+½} = Σ_i (u_i^{n+1} − u_i^n)² + C²·Σ_{i=0}^{Nx−2} (u_{i+1}^{n+1} − u_i^{n+1})(u_{i+1}^n − u_i^n)`
  - `fundamental_mode_amplitude(u: ArrayView1<'_, f64>) -> f64`, which computes `Σ_i u_i·sin(π·i/(Nx−1))`
  - `zero_crossing_frequency(signal: &[f64], dt_s: f64) -> f64`, using linearly interpolated crossings:
    `f = (crossings − 1) / (2·(t_last − t_first))`
  - `read_wav(path) -> (hound::WavSpec, Vec<f32>)`
- **Exact comparisons** use `== 0.0` for zeros (allowed by `clippy::float_cmp`) or `to_bits()` equality. All other
  float checks use `assert_close`, with the tolerance derivation written in a comment.
- **Property tests** use fixed RNG seeds, and `proptest-regressions/` is committed. Valid domains are generated
  directly, never by filtering with `prop_assume!`.
  - Stable configurations draw `Nx ∈ [3, 200]`, `L ∈ [0.1, 2]` m, `fs ∈ [8000, 96000]` Hz and a target Courant
    number `C* ∈ [0.05, 1]`, then set `c = C*·Δx·fs`. That takes three roundings, at most about 1.5 ULP, which is
    inside D6's allowance.
  - Other ranges: `γ ∈ [0, 20]`, `p ∈ [0.02L, 0.98L]`, `A ∈ [−0.01, 0.01]`.
- **Speed.** Most simulation tests use 0.05–1 s. Exactly two tests run the full 5 s reference: the reference-run
  test and the binary test. No acceptance test is `#[ignore]`d.

### 7.2 Acceptance criteria → tests

Paths are relative: `src/x.rs::tests::name` for unit tests and `tests/integration/x.rs::name` for integration
tests.

| # | Acceptance criterion | Test(s) | Level | Technique | Tolerance and justification |
|---|---|---|---|---|---|
| E1 | The excitation profile has the same number of spatial points as the physical model | `src/excitation.rs::tests::profile_has_one_value_per_grid_point`; `properties.rs::pluck_profile_is_pinned_and_bounded` | unit; property | example on the reference grid (121); random grids | exact integer equality |
| E2 | The triangular excitation profile has zero displacement at both endpoints | `src/excitation.rs::tests::profile_is_zero_at_both_endpoints`; `properties.rs::pluck_profile_is_pinned_and_bounded` | unit; property | example; random (L, Nx, p, A) | exact `== 0.0`: `x_0 = 0` and `x_{Nx−1} = L` exactly (D4), so `A·(0/p)` and `A·(0/(L−p))` are exact zeros |
| E3 | The configured amplitude is reached when the pluck position coincides with a spatial grid point | `src/excitation.rs::tests::amplitude_is_reached_when_pluck_is_on_a_grid_point` (reference grid, p = 0.18 m = x₃₆); `properties.rs::pluck_on_grid_point_reaches_amplitude` (p = k·Δx, k ∈ [1, Nx−2], Nx ≤ 400) | unit; property | known case; random grids | relative 1e-12. `x_k` and `p` differ by a few ULP, and `I` has slope `A/p` or `A/(L−p)`, so the error is at most a few `ε·L/min(p, L−p) ≤ 4ε·400 ≈ 4e-13` relative. An off-by-one grid shift would err by at least 0.25% |
| E4 | Pluck positions between spatial grid points are supported | `src/excitation.rs::tests::pluck_between_grid_points_matches_hand_computed_profile` | unit | hand calculation: L = 1, Nx = 5, p = 0.3, A = 1 gives [0, 0.25/0.3, 0.5/0.7, 0.25/0.7, 0]; also asserts max < A | relative 1e-14: each value takes at most 2 roundings |
| E5 | The excitation introduces zero initial velocity | `src/model.rs::tests::first_step_after_excitation_has_zero_initial_velocity`; `model_physics.rs::undamped_pluck_inverts_and_mirrors_after_half_period`; `transduction.rs::initial_samples_match_spec_initial_conditions` (v[0]) | unit; integration | (a) hand values: L = 1, Nx = 5, fs = 8, c = 1 (C = 0.5), u⁰ = [0, .5, 1, .5, 0] gives u¹ = [0, .5, .875, .5, 0], identical for γ = 0 and γ = 2; (b) d'Alembert: with C = 1 and zero initial velocity, `u^{Nx−1}_i = −u⁰_{Nx−1−i}`, which a nonzero initial velocity would break; (c) the velocity sample at n = 0 | (a) exact: dyadic values make every operation exact. (b) absolute 1e-12·A: 120 steps × a few ε·A of rounding, about 1e-13·A, with linear growth in a stable scheme. (c) exact `== 0.0`: identical operands |
| E6 | Invalid pluck positions are rejected | `src/excitation.rs::tests::rejects_pluck_position_outside_open_interval` (p ∈ {0, L, −0.1, L+0.1, NaN, ±∞}); `rejects_non_finite_amplitude`; `properties.rs::invalid_pluck_inputs_return_errors_without_panicking` | unit; property | table of cases plus a random invalid domain; the errors are matched by variant | — |
| M1 | An unexcited string remains at rest | `src/model.rs::tests::unexcited_string_stays_at_rest` (1,000 advances, every level checked); `transduction.rs::unexcited_simulation_is_silent` | unit; integration | example | exact `== 0.0`: arithmetic on zeros gives exact zeros |
| M2 | Both endpoints remain at zero displacement throughout the simulation | `src/model.rs::tests::endpoints_stay_exactly_zero` (reference plus pluck, 5,000 steps, `next` and `curr` checked on every step); `properties.rs::endpoints_stay_zero_for_any_stable_configuration` (64 configurations × 300 steps) | unit; property | invariant on every step | exact `== 0.0`: the boundary is assigned 0.0 on every step, and the profile ends are 0.0 |
| M3 | A symmetrical pluck produces symmetrical displacement fields | `model_physics.rs::symmetric_pluck_keeps_field_symmetric` (Nx = 121, p = 0.3 m (C = 1) and Nx = 97, p = 0.3 m (C = 0.8), γ = 2.7631, 2,000 steps) | integration | mirror invariant `u_i = u_{Nx−1−i}` | absolute 1e-11·A. `x_i` versus `L − x_{Nx−1−i}` starts the asymmetry at about ε·A, and the stencil's summation order adds a few ε·A per step. The scheme is stable, so growth is at most linear: 2,000 × 4ε ≈ 2e-12. A stencil index error gives an O(A) asymmetry |
| M4 | With zero damping, the string conserves its discrete energy within numerical tolerance | `model_physics.rs::undamped_energy_is_conserved` (C = 1 reference grid and C = 0.8, 10,000 steps); `model_physics.rs::energy_balance_matches_damping_term` (γ = 2.7631: `E^{n+½} − E^{n−½} = −D·Σ_{i=1}^{Nx−2}(u_i^{n+1} − u_i^{n−1})²` on every step) | integration | exact discrete invariant (summation by parts) | conservation: relative 1e-10. Each evaluation sums Nx terms (about 3e-14), and the state drifts by about n·ε ≈ 2e-12 at 10⁴ steps, which leaves 30× margin. Balance: absolute 1e-12·E⁰. Each side's rounding is about Nx·ε·E ≈ 3e-14·E, while the dissipation per step is about 1e-4·E, so a wrong `D` (for example `γΔt` instead of `γΔt/2`) fails by orders of magnitude |
| M5 | With positive damping, the oscillation envelope decays over time | `model_physics.rs::damped_energy_never_increases` (per step, reference and C = 0.8); `model_physics.rs::damped_envelope_decays_period_over_period` (the maximum of abs(u) at the pickup point over each 240-step period is strictly decreasing over 1 s); `properties.rs::discrete_energy_never_increases` | integration; property | dissipation identity; envelope | per step `E ≤ E_prev + 1e-12·E⁰`, the rounding allowance above. The envelope check is strict, because the expected decrease per period is `1 − e^{−γ/(2·200)} ≈ 0.7%`, far above rounding |
| M6 | The measured decay time agrees with the expected decay time within numerical tolerance | `model_physics.rs::measured_decay_time_matches_configured_damping` (reference, 1 s: least-squares slope of `ln E^{n+½}` against t gives `γ_m`, and `T60_m = 2·ln(1000)/γ_m` is compared with `2·ln(1000)/γ` = 5.0000038 s) | integration | analytic decay rate `A(t) = A₀e^{−γt/2}`, so energy goes as `e^{−γt}` | relative 5e-3 on T60. The discrete factor per step, `√((1−D)/(1+D))`, differs from `e^{−D}` by `D³/3 ≈ 8e-15`. The energy ripple is about `γ/(2ω₁) ≈ 1e-3`, and averages out over 400 ripple cycles. So 5e-3 has more than 10× margin, and an error of a factor 2 in `D` gives 100% |
| M7 | An unstable Courant number is rejected | `src/model.rs::tests::rejects_unstable_courant_number` (reference with Nx = 122 (C = 121/120), c = 240.01, fs = 47,999); `accepts_courant_number_at_the_limit` (reference: `courant() == 1.0`); `courant_within_rounding_of_one_is_accepted_as_one` (L = 0.29, c = 240, fs = 48,000, Nx = 59 computes 1 + 1 ULP, and `courant() == 1.0` exactly afterwards); `rejects_courant_number_that_underflows` (c = 1e-320 gives `CourantNotPositive`); `model_physics.rs::stays_bounded_at_courant_limit` (C = 1, γ = 0, 20,000 steps, `max abs(u) ≤ A·(1 + 1e-9)`) | unit; integration | boundary cases on both sides of the limit; d'Alembert bound | equality to 1.0 is exact (D6 sets the value). Bound: with C = 1 the solution is an average of two values of the odd extension of `I`, so `abs(u) ≤ A`. Rounding drift is at most 20,000 × 4ε ≈ 2e-11, inside the 1e-9 allowance |
| M8 | Invalid physical parameters are rejected | `src/grid.rs::tests::rejects_invalid_length` (0, −1, NaN, ±∞); `rejects_too_few_points` (0, 1, 2); `rejects_degenerate_spacing` (L = 5e-324, Nx = 3); `rejects_zero_sample_rate`; `src/model.rs::tests::rejects_invalid_wave_speed` (0, −1, NaN, ±∞); `rejects_invalid_damping` (−0.1, NaN, ±∞); `src/simulation.rs::tests::wraps_each_validation_error`; `properties.rs::non_finite_parameters_are_rejected_without_panicking` | unit; property | tables of cases matched by error variant; random NaN, ±∞ and negative values | — |
| M9 | The measured fundamental frequency agrees with the theoretical prediction within numerical tolerance | `model_physics.rs::fundamental_frequency_matches_theory` (C = 1: reference grid, and C = 0.8: Nx = 97; 1 s each; zero crossings of the projection onto `sin(πx/L)`, compared with `c/(2L)` = 200 Hz); `model_physics.rs::converges_at_second_order` (sine mode at C = 0.5 on L = 1, c = 1, Nx − 1 ∈ {40, 80, 160}, fs = 2(Nx−1); the profile `sin(πx_i)` is applied with `apply_excitation`, with both ends set to exactly 0.0 because `sin(π)` is not exactly 0 in floating point; maximum error after Nx − 1 steps, at t = 0.5, against `sin(πx)·cos(πt)`); `transduction.rs::reference_displacement_repeats_at_the_fundamental_period` (0.1 s of reference audio: the autocorrelation peak in lags 160–400 is 240 ± 1) | integration | modal measurement (the scheme's eigenvectors are discrete sines, so this projection evolves as a single damped oscillator); convergence order; end-to-end period | frequency: relative 1e-4. Discrete dispersion at C = 0.8 is `(1 − C²)(πΔx/L)²/24 ≈ 1.6e-5`, the damping shift `(γ/2ω)²/2 ≈ 6e-7`, and interpolation error below 1e-6. An `Nx` versus `Nx − 1` error is about 0.8%. Order must lie in [1.8, 2.2], since the scheme is second order (the skill's convergence test). Autocorrelation: ±1 lag of integer resolution, about 0.4% |
| M10 | Displacement buffers are reused throughout the simulation | `src/model.rs::tests::displacement_buffers_are_reused` (over 1,000 advances, collect `as_ptr().addr()` of prev, curr and next from `TimeLevels`) | unit | the set of addresses is exactly 3; for every step k, the `next` address of step k is the `curr` address of step k+1 (rotation, not copying) | exact (pointer identity) |
| T1 | A stationary, displaced string produces a nonzero displacement signal at a displaced pickup position | `src/transduction.rs::tests::displacement_pickup_reads_static_displaced_string` (prev = curr = next = [0, .25, .5, .25, 0], i_p = 2, K = 2) | unit | synthetic `TimeLevels` with dyadic values | exact (`to_bits`): the expected value 1.0 is K·0.5, and K·0.5 is exact |
| T2 | A stationary string produces zero velocity signal | `src/transduction.rs::tests::velocity_pickup_reads_zero_on_static_string` (also acceleration on the same levels); `transduction.rs::unexcited_simulation_is_silent` | unit; integration | synthetic static levels; unexcited simulation | exact `== 0.0`: identical operands subtract to exactly 0, and `(u − 2u) + u = 0` exactly |
| T3 | A pickup at either fixed endpoint produces zero signal | `transduction.rs::endpoint_pickups_are_silent` (plucked reference, 0.1 s, six pickups: x ∈ {0, L} × three quantities) | integration | invariant over every sample | exact `== 0.0`: the boundary values are exactly 0.0 at every step |
| T4 | All three transducers can observe the same physical simulation independently | `transduction.rs::transducers_observe_the_same_simulation_independently` (one simulation with three pickups, compared with three single-pickup simulations and with the reversed pickup order) | integration | oracle: separate runs | exact (`to_bits`): deterministic, and the same operations in the same order |
| T5 | Transduction does not modify the physical state | `transduction.rs::observing_does_not_change_the_physics` (zero versus three transducers, `render(4800)`: `model().displacement()` and `time_index()` are bit-identical); also a structural guarantee: `TimeLevels` exposes only `ArrayView1` under a shared borrow | integration | metamorphic: with versus without observers | exact (`to_bits`) |
| T6 | All three transducers produce temporally aligned audio samples | `transduction.rs::velocity_and_acceleration_are_aligned_with_displacement` (K = 1, 0.1 s reference: for n ∈ [1, Nt−2], `v[n]` against `(d[n+1] − d[n−1])/(2Δt)` and `a[n]` against `(d[n+1] − 2d[n] + d[n−1])/Δt²`; all lengths equal); `transduction.rs::initial_samples_match_spec_initial_conditions` (K = 1, pluck and pickup both at x₃₆ = 0.18 m. At n = 0: `d[0]` equals `A` within relative 1e-12, by the same derivation as E3; `v[0] == 0.0`; and `a[0]` is compared with the spec's `c²·δ²u⁰/Δx²` evaluated by hand at the kink, which is `−c²·A·(1/p + 1/(L−p))/Δx ≈ −457,142.86 m/s²`) | integration | cross-check against the displacement recording; spec initial-condition formulas evaluated by hand | alignment: absolute 1e-12 × max abs(v) or max abs(a). The values differ only in operation order (a few ULP), while a one-step misalignment errs by about `ωΔt ≈ 2.6%`. Initial acceleration: absolute 1e-12·A·c²/Δx². The ghost form `2(u¹−u⁰)/Δt²` and the spec form differ only by rounding of `u¹ − u⁰`, about 4ε·A/Δt², and `A/Δt² = A·c²/Δx²` at C = 1 |
| T7 | Invalid pickup positions are rejected | `src/transduction.rs::tests::rejects_pickup_outside_string` (x ∈ {−0.001, L + 0.001, NaN, ±∞}); `accepts_pickups_at_both_ends` (x = 0 maps to 0, x = L maps to Nx−1); `maps_pickup_to_nearest_grid_point` (0.15 → 30, 0.151 → 30, 0.154 → 31); `rejects_non_finite_sensitivity` | unit | table of cases, matched by error variant | exact integer indices |
| O1 | The generated WAV files are playable in Reaper | **Manual** (section 7.4); automated proxy: `output_files.rs::reference_run_writes_three_valid_wav_files` reads each file back with hound | manual; integration | human check in a DAW; readback of the header and the samples | proxy: spec == {channels 1, 48,000 Hz, 32 bits, Float} exactly; `len() == 240,000` |
| O2 | A five-second simulation at 48 kHz produces exactly 240,000 samples per recording | `src/simulation.rs::tests::reference_configuration_has_240000_samples` (`sample_count()`); `sample_count_rounds_duration_times_rate` (0.001 s gives 48; 1.2e-5 s gives 1; 1e-5 s gives `SampleCountOutOfRange`; T ∈ {0, −1, NaN, ∞} gives `InvalidDuration`); `output_files.rs::reference_run_writes_three_valid_wav_files` (each `samples.len()` and each WAV `len()` equals 240,000) | unit; integration | example; full reference run | exact integer equality |
| O3 | The output contains no NaN or infinite values | `src/output.rs::tests::prepare_rejects_non_finite_samples` (NaN, +∞, −∞ at index 2 give `NonFiniteSample { index: 2, .. }`); `prepare_rejects_values_beyond_f32_range_without_normalization` (1e39 gives `SampleOutOfRange`); `properties.rs::prepared_output_is_finite`; `output_files.rs::reference_run_writes_three_valid_wav_files` (every recording and every read-back sample is finite) | unit; property; integration | rejection cases; invariant | `is_finite()` checks |
| O4 | Normalized output remains within the intended amplitude range | `properties.rs::normalized_peak_equals_target_and_bounds_all_samples` (vectors with magnitudes from 1e-300 to 1e300, targets in (0, 1]); `src/output.rs::tests::normalization_scales_to_target` ([0.5, −2, 1] with 0.95 gives [0.2375, −0.95, 0.475]); reference readback: every `abs(x) ≤ 0.95f32` and the maximum `== 0.95_f64 as f32` | property; unit; integration | invariant with an exact bound | exact: `abs(s) ≤ target` and `max abs(s) == target` follow from monotone IEEE rounding with `s = target·(v/peak)` (section 2.6), and f32 rounding is monotone too. The example uses relative 1e-15 (one division and one multiplication) |
| O5 | Normalizing a silent recording produces a silent recording | `src/output.rs::tests::normalizing_silence_leaves_silence` (all zeros including −0.0, and the empty vector) | unit | example | exact `== 0.0`, and the length is preserved |
| O6 | Normalization can be disabled | `src/output.rs::tests::disabled_normalization_passes_samples_through` ([0.375, −0.5, 2.0] gives exactly those f32 values, outside ±1 unchanged); `output_files.rs::disabled_normalization_keeps_amplitude_differences` (0.05 s runs: A versus 2A, and K versus 4K. With `Disabled` the prepared samples scale exactly by 2 and by 4; with the default they are identical) | unit; integration | example; metamorphic (linearity) | exact (`to_bits`): scaling by a power of two commutes with IEEE rounding when there is no overflow or underflow, and `(2v)/(2·peak) = v/peak` exactly. A mismatch means a nonlinearity and must be investigated, never hidden with a tolerance |
| O7 | Three separate WAV files can be generated from a single physical simulation | `output_files.rs::reference_run_writes_three_valid_wav_files` (one `Simulation::run`, three `write_wav_file` calls into a tempdir: three readable files with pairwise-different contents); `cli.rs::binary_writes_three_wav_files` (runs `env!("CARGO_BIN_EXE_realsim")` with a tempdir: success status; `displacement.wav`, `velocity.wav` and `acceleration.wav` each have 240,000 samples) | integration | end to end, through the library and through the binary | exact counts |
| DoD | Three playable WAV files whose sound shows how the string, the excitation and the transducer choice influence it | `cli.rs::binary_writes_three_wav_files` plus **Manual** listening (section 7.4) | integration; manual | — | — |

### 7.3 Additional tests (method and contract coverage beyond the criteria)

- `src/model.rs::tests::general_step_matches_hand_computed_update`: L = 1, Nx = 5, fs = 8, c = 1, γ = 2, so
  C = 0.5 and D = 0.125. Starting from the u⁰ and u¹ above, `u² = [0, 17/36, 11/18, 17/36, 0]`. Relative tolerance
  1e-14, because each value takes at most 3 roundings. This pins each coefficient of the update: `2`, `1 − D`,
  `C²` and `1/(1+D)`.
- `src/model.rs::tests::apply_excitation_validates_profile`: covers `LengthMismatch`, `NonFinite` and
  `NonZeroAtBoundary`, checks that the state is unchanged after each error, and checks `AfterStart` after one
  `advance`. `apply_excitation_twice_at_step_zero_adds_profiles` checks that applying I twice gives 2I.
- `src/transduction.rs::tests::pickups_compute_spec_formulas_on_synthetic_levels`: prev = [0, .25, .5, .25, 0],
  curr = [0, .5, 1, .5, 0], next = [0, .5, .875, .5, 0], Δt = 0.125, i_p = 2, K = 2. The expected values are
  displacement 2.0, velocity 3.0 and acceleration −80.0, all exact because the values are dyadic.
- `src/output.rs::tests::wav_round_trip_in_memory`: `write_wav` into `Cursor<Vec<u8>>`, then read back with
  `hound::WavReader`. The spec fields and the f32 samples must be bit-identical to `prepare`'s output.
- `src/output.rs::tests::rejects_invalid_peak_target`: 0, −0.1, 1.0000001, NaN and ±∞ are rejected; 1.0 and 0.95
  are accepted.
- `model_physics.rs::simulation_is_deterministic`: two runs of 0.1 s of the reference produce bit-identical
  recordings. This guards a future parallel update.
- `thread_safety.rs`: a compile-time `const _` assertion that `Simulation`, `StringModel`, `Pluck`, `Transducer`,
  `Recording` and every error type are `Send + Sync`.

### 7.4 Manual checks (performed by the human)

1. Run `cargo run --release -- target/realsim-out`.
2. **O1.** Import `displacement.wav`, `velocity.wav` and `acceleration.wav` into Reaper. Each must import without
   an error or a conversion prompt, show mono, 48 kHz and 32-bit float in the media item properties, and be
   5.000 s long. Each must play from start to end without clicks, dropouts or clip indicators, with a peak of about
   −0.45 dBFS (0.95).
3. **Definition of Done.** Listen to the three files. Each should sound like a plucked string with a pitch of about
   200 Hz (close to G3) that decays over about 5 s. Velocity should sound brighter than displacement, and
   acceleration brightest. Optionally change `SimulationConfig::reference()` (for example `p` or `γ`), rerun, and
   confirm the audible change.

---

## 8. Implementation steps

Each step ends with `.claude/skills/rust-implementation/scripts/check.sh --fix` passing, followed by a run without
`--fix`. Run `cargo check` after every small edit.

`pub(crate)` items are introduced in the step where their first non-test caller lands, so `dead_code` never fires.
Test helpers are added in the step where a test first uses them.

1. **Scaffolding and lint baseline.**
   - `Cargo.toml`: add `rust-version = "1.88"` and the `[lints]` baseline plus `missing_docs` (section 6). No
     dependencies yet.
   - Add `clippy.toml`.
   - Create `src/lib.rs` with the crate `//!` doc describing the excitation → model → transduction → output
     pipeline, and no modules yet.
   - Add a `//!` doc to `src/main.rs` and keep its current body.
2. **`grid`.**
   - `SpatialGrid`, `SampleRate`, `GridError` (with `Display` and `Error`), and the cast helper for indices.
   - `src/test_support.rs` with `assert_close`.
   - Unit tests: validation (M8, grid part), `Δx`, exact endpoint positions (D4), `nearest_index` at both ends,
     outside the string, NaN and rounding cases.
3. **`excitation`.**
   - Add `ndarray = "0.17"`, and `proptest` as a dev-dependency.
   - `PluckSpec`, `Pluck`, `PluckError`.
   - Unit tests E1–E4 and E6.
   - Create `tests/integration/main.rs`, `common.rs` and `properties.rs` with the pluck properties.
4. **`model`.** One cohesive step, because the buffers and `advance` only make sense together. Sub-steps, each
   followed by `cargo check`:
   1. `StringParams`, `ParamError`, `ProfileError`;
   2. `StringModel::new` with validation and the Courant allowance (D6);
   3. the accessors and `displacement()`;
   4. `TimeLevels`;
   5. `apply_excitation`;
   6. `advance`: first step, general step, boundaries, ghost observation, rotation.

   Unit tests: M1, M2 (example), M7 (unit part), M8 (model part), M10, E5(a), the general-step hand calculation, and
   the profile validation tests.
5. **Model physics verification.**
   - Add `tests/integration/model_physics.rs`, and add `discrete_energy`, `fundamental_mode_amplitude`,
     `zero_crossing_frequency` and `string_model` to `common.rs`.
   - Tests: M3, M4 (conservation and balance), M5, M6, M9 (modal and convergence), E5(b), the bound at the
     Courant limit, and determinism. Properties: endpoints stay zero, and energy never increases.
   - If a test fails, fix the model at the root cause. Never loosen a derived tolerance without re-deriving it.
6. **`transduction`.**
   - `Quantity`, `TransducerSpec`, `Transducer`, `TransducerError`, and the pickup-index cast helper (D12).
   - Unit tests: T1, T2, T7, and the synthetic formula test.
7. **`simulation`.**
   - `SimulationConfig` with `reference()`, `Recording`, `Simulation` (`new`, `step`, `render`, `run`),
     `SimulationError` with its `From` impls and `source()`, and the sample-count helper.
   - Unit tests: O2 (`sample_count`), duration validation, error wrapping including the transducer index.
   - `tests/integration/transduction.rs`: T2 (simulation level), T3, T4, T5, T6, the initial-sample test, and the
     autocorrelation period test.
   - `tests/integration/thread_safety.rs`.
8. **`output`.**
   - Add `hound = "3.5"`, and `tempfile` as a dev-dependency.
   - `PeakTarget`, `InvalidPeakTarget`, `Normalization`, `OutputConfig`, `prepare`, `write_wav`,
     `write_wav_file`, `OutputError`, and the f32 cast helper.
   - Unit tests: O3–O6, the in-memory WAV round trip, and peak-target validation.
   - Properties: O3 and O4.
9. **Binary and end to end.**
   - Replace `src/main.rs` with the wiring in section 2.5.7.
   - Add `tests/integration/output_files.rs` (O1 proxy, O2, O3, O6 end to end, O7) and
     `tests/integration/cli.rs` (O7, DoD).
   - Time `cargo test`. If the total exceeds about 10 s in debug, add `[profile.test] opt-level = 1` to
     `Cargo.toml` with a comment saying why. Never `#[ignore]` an acceptance test.
10. **Final review.**
    - Go through the rust-implementation skill's "Before you finish" checklist and the rust-testing skill's "Test
      quality checklist".
    - Run `scan.sh` and confirm: no unsafe code, no locks, `expect` messages that state invariants, and `as` casts
      only inside the documented helpers.
    - Run `cargo run --release -- target/realsim-out` and record the command for the human's manual checks
      (section 7.4).
    - Run the quality gate one last time.

---

## 9. Risks

| # | Risk | Mitigation |
|---|---|---|
| R1 | Rounding of the Courant number rejects configurations that are mathematically at C = 1, or lets 1 + ε through unnoticed | D6 allows at most 4 ULP and snaps to exactly 1. Tests cover both sides of the limit and a known 1 + 1 ULP configuration. The bound test at the limit confirms stability |
| R2 | Tolerances that are mis-derived give tests that are flaky or check nothing | Every tolerance in section 7.2 has a written derivation, copied as a comment next to the assertion. Exact invariants use exact comparisons. Property tests use fixed seeds. A failing test is investigated at the root cause, never fixed by loosening |
| R3 | Full-length tests are slow in debug builds (two runs of 2.9·10⁷ point updates each) | The stencil is slice-based so bounds checks are elided. Only two tests run the full 5 s. Step 9 measures the runtime and applies `[profile.test] opt-level = 1` if needed, never `#[ignore]` |
| R4 | Crate APIs are misremembered (ndarray 0.17 moved methods to `ArrayRef` behind `Deref`; hound details) | The signatures used in this plan were checked against the cached 0.17.2 and 3.5.1 sources. Run `cargo check` after each edit. The versions are pinned to what is cached, with `--offline` as the fallback |
| R5 | The human or a reviewer reads "initial sample determined separately" as requiring separate formulas (D5) | Section 2.6 derives the exact equivalence, and `initial_samples_match_spec_initial_conditions` checks against the spec's own formulas. If a literal separate computation is still wanted, the change is confined to the first `advance` call and one transducer method. No other module changes |
| R6 | DAWs clip WAV samples beyond ±1 when normalization is disabled | Documented on `Normalization::Disabled`. Normalization is enabled by default, and its target is limited to `(0, 1]` |
| R7 | Lint friction: pedantic casts, `float_cmp`, `missing_docs` or `unreachable_pub` in test crates, `dead_code` in shared helpers | Cast helpers with `#[expect(…, reason)]`; `to_bits` or zero comparisons for exact checks; one integration test crate with `pub(crate)` helpers and `//!` docs. If `clippy::module_name_repetitions` fires (for example on `SimulationError`), suppress it once in the `[lints.clippy]` table with a reason |
| R8 | Finite but extreme inputs overflow to ±inf in a recording | `output` rejects non-finite samples and values beyond the f32 range, as the spec requires. A test covers it |
| R9 | A transducer is used with levels from a different grid | The panic is documented. `Simulation` builds the transducers from the model's own grid, and the integration tests exercise only that path |
| R10 | Normalized peaks exceed the target through rounding | The operation order `target·(v/peak)` guarantees the bound. The property test checks exact bounds over magnitudes from 1e-300 to 1e300 |
| R11 | proptest does not compile with `default-features = false, features = ["std"]` | Fall back to default features. It is the same crate, all transitive crates are cached, and it adds no new dependency. Record it as a deviation |
| R12 | Very large `Nt` exhausts memory or exceeds the WAV size limit | `Nt ≤ u32::MAX` is checked in `simulation`. hound's size errors surface as `OutputError::File` with the path. The reference needs 240,000 samples |
| R13 | The plan's numerical claims (C = 1 exactness, ghost equivalence, exact normalization bound, power-of-two scaling) are wrong in some edge case | Each claim has a dedicated test (E5(b), T6, O4, O6). If one fails, revisit the claim and the code rather than the tolerance |

---

## 10. Open questions

None that would change the design. Every ambiguity found in the spec was resolved and recorded as a decision. The
human can override any of them without restructuring the design:

- D1: configuration lives in code; there is no CLI or config file.
- D2 and D5: simulation logic is in the library; the initial sample comes from the ghost level.
- D3: the sample rate is an integer.
- D6: the CFL check allows 4 ULP of rounding.
- D7: excitation is accepted at step 0 only.
- D8, D9, D10, D13: the ranges for `K`, `T`, `Nt` and the normalization target, and empty transducer lists.
- D11: errors are hand-written; there is no `thiserror`.
- D12: the rounding rule for the pickup index.

The lint baseline (section 6) is proposed here as the rust-implementation skill requires. Accepting the plan accepts
it, and declining it removes only step 1's lint table.
