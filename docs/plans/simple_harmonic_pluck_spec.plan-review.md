# Plan review: RealSim 001, the damped plucked string

- Plan: `docs/plans/simple_harmonic_pluck_spec.plan.md`
- Spec: `docs/specs/simple_harmonic_pluck_spec.md`
- Current code: greenfield. `Cargo.toml` has no dependencies and no `[lints]`, and `src/main.rs` is hello-world
  (from `scan.sh`).
- Skills applied: rust-architecture-review in design-document mode, and rust-testing.

## Verdict

**Accept**, with the amendments below.

## Summary

The plan is implementable as written. It covers all 31 acceptance criteria and the Definition of Done. Every
criterion maps to planned work and to named tests, except O1 and DoD, which have explicit manual checks with an
automated proxy. Every tolerance comes with a derivation.

The module graph matches the spec's architecture: excitation, model, transduction, output, simulation, plus a shared
`grid` leaf. It is acyclic, and the physics does not depend on I/O. Ownership matches the spec's table:
- the model owns the grid and three `Array1` buffers, which are rotated with `mem::swap`;
- the excitation owns its profile;
- transducers borrow `ArrayView1`s through a `TimeLevels` view.

The signatures are concrete enough to implement without guessing. The closure-based `advance` enforces the spec's
order (compute, then observe, then rotate) through the type system. It also enforces read-only transduction and
keeps views from escaping.

I re-derived or recomputed (in IEEE f64) every numerical claim the design depends on. All of them hold:
- **Update and first step.** The general update `(1+D)u^{n+1} = 2u^n − (1−D)u^{n−1} + C²δ²u^n` is correct. The
  first-step formula follows from the ghost level `u⁻¹ = u¹`, and the damping cancels.
- **Initial samples.** The ghost-level initial samples give exactly `v⁰ = 0`, and
  `a⁰ = c²δ²u⁰/Δx²` up to rounding (D5).
- **Energy.** The discrete energy `E^{n+½}` is correct, and so is the dissipation identity
  `E^{n+½} − E^{n−½} = −D·Σ_interior(u^{n+1} − u^{n−1})²`. I checked the identity by summation by parts, including
  step 0, where both sides are 0.
- **d'Alembert half period.** At C = 1 with zero initial velocity, `u^{Nx−1}_i = −u⁰_{Nx−1−i}`.
- **Indexing.** The rotation order is correct. The slice stencil `next[1..last]` zipped with `curr.windows(3)` is
  aligned, with window k centred on k+1.
- **Hand-computed values.**
  - u¹ = [0, .5, .875, .5, 0]
  - u² = [0, 17/36, 11/18, 17/36, 0]
  - synthetic pickups: 2, 3 and −80
  - E4 profile values
  - kink acceleration: −457,142.857 m/s²
- **Courant number.** The reference computes C = 1.0 exactly. L = 0.29 m, Nx = 59 computes 1 + 1 ULP. c = 1e-320
  underflows to C = 0, and L = 5e-324 with Nx = 3 gives Δx = 0.
- **Counts, indices and decay.**
  - Nt values: 240,000, 48, 1 and 0
  - pickup indices: 30, 30 and 31
  - T60: 5.0000038 s
- **Normalization.** The bound `abs(target·(v/peak)) ≤ target` is exact, and the peak maps to exactly `target`.
- **Linearity.** The power-of-two linearity argument for O6 is exact.

The cached crate sources confirm the crate APIs the plan names:
- ndarray 0.17.2: `zeros`, `from_shape_fn`, `as_slice`/`as_slice_mut`, `as_ptr`.
- hound 3.5.1: `WavWriter::{new, create, write_sample, finalize}` and `WavReader::{open, spec, len, samples}`.
- proptest 1.12.0: `rng_seed: RngSeed::Fixed`. `Config` has a public `_non_exhaustive` field, so `..default()` works.
- MSRVs: ndarray 1.64, proptest 1.88, tempfile 1.63. These support `rust-version = "1.88"`.

**Other criteria.**
- **Error handling** covers every constraint the spec names: A, p, L, Nx, c, γ, fs, C, x_p, finiteness, and
  non-finite output. The added decisions (T, Nt, K, peak target) are reasonable and recorded.
- **Future extensions** have clear seams that are not built yet:
  - `step(emit)` for real-time use;
  - a chunked `next` for parallelism;
  - a velocity-preserving rule for later excitations, defined but not built (I verified its superposition
    argument);
  - a model trait deferred until a second model exists.
- **Steps** are ordered so that each one can pass the quality gate.
- **Decisions D1 to D13** are all within the spec's latitude.

**Lint baseline.** The plan proposes the skill's lint baseline as step 1, on a crate with no existing code.
Accepting the plan accepts it, and the human can still drop that table alone.

The problems below are all local and cheap to fix. The most relevant are:
- a test tolerance that would fail as written (O4 example);
- the claim "no validated input can panic", which is false for absurdly large grids;
- finalization that writes some files before it has validated all recordings.

## Questions

None.

## Architecture map

```
main.rs (bin: wiring, OUT_DIR argument, error report)
  ├─> simulation ──> excitation ──┐
  │        ├──────> model <───────┼── transduction (uses model::TimeLevels only)
  │        └──────> transduction  │
  │                               v
  │                             grid (leaf: SpatialGrid, SampleRate)
  └─> output (std + hound; no crate-internal dependencies)
```

**Ownership.**
- `StringModel` owns the `SpatialGrid` (moved in) and the buffers `prev`, `curr` and `next`, which are allocated
  once.
- `Pluck` owns `profile`. It lends it as `ArrayView1` to `apply_excitation`, then is dropped in `Simulation::new`.
- `Simulation` owns the model and a `Vec<Transducer>`.
- `render` returns `Vec<Recording>` to the caller.
- `output` borrows `&[f64]`.

**Data flow.** config → `Simulation::new` (validate, rest state, pluck at step 0) → `advance` ×Nt (compute `next`,
set the boundaries, observe `TimeLevels`, rotate) → recordings → `main` → `output::write_wav_file` ×3.

**Threads.** There is one thread (main). Nothing is shared, and there is no interior mutability or `unsafe`. Core
types are `Send + Sync` through auto traits, and a compile-time test asserts it.

## Concurrency assessment

The plan is single-threaded, with `unsafe_code = "forbid"`. The compile-time `Send + Sync` assertions mean that a
later `Rc` or `RefCell` field fails the build.

**Real-time readiness.** `Simulation::step` is the right unit for an audio callback: it does not allocate, lock or
perform I/O, and it is bounded by Nx plus the number of transducers. The type is `Send`, so it can be moved to an
audio thread. Two things are left for the future playback spec, and neither is a defect today:
- dropping a `Simulation` on the audio thread would free its buffers there;
- run-time parameter changes are designed as SPSC commands.

**Parallel readiness.** The stencil writes each `next[i]` from read-only `prev` and `curr`, so chunking `next` is
option 1 in the skill's ladder (no sharing). The update has no reduction, so a parallel version is bit-identical,
and the determinism test guards that. The only reduction, the normalization peak, is a maximum, which does not
depend on order.

No loom or Miri coverage is needed until a synchronisation protocol or unsafe code exists.

## Strengths worth keeping

- The closure-based `advance` makes "observe after compute, before rotate" and read-only observation compile-time
  facts.
- The ghost-level view unifies the initial sample with the general transducer code. It is backed by a derivation
  and a test against the spec's own formulas.
- Tests check the scheme's exact discrete invariants: energy conservation and the per-step dissipation balance,
  d'Alembert at C = 1, and modal frequency. A convergence-order test catches stencil errors that "looks like a
  wave" checks miss.
- The normalization's order of operations is chosen to make the amplitude bound exact rather than approximate.
- `simulation` does not depend on `output`, which keeps the seam open for real-time playback.

## Points

### [minor] O4 unit-test tolerance cannot pass on f32 output
- **Where:** plan §7.2 row O4 (line 995): `src/output.rs::tests::normalization_scales_to_target`, "relative
  1e-15".
- **Problem:** `prepare` returns `Vec<f32>`, but the expected values [0.2375, −0.95, 0.475] are f64 and the
  tolerance is relative 1e-15. I computed the f32 rounding of each expected value: about 1.25e-8 relative. A test
  that compares the f32 output with those f64 values at 1e-15 fails, and so does the quality gate.
- **Recommendation:** compare each f32 output with `expected_f64 as f32` exactly (`to_bits`). The f64 result of
  `target·(v/peak)` is within one f64 rounding of the expected value, and f32 rounding is monotone, so the values
  agree to within 1 f32 ULP. Allow 1 f32 ULP if exact equality does not hold. State that derivation in the
  comment.

### [minor] "No validated input can cause a panic" is false for very large Nx
- **Where:** plan §4 (line 811), §2.5.1 `SpatialGrid::new` (line 196), §3.1 step 1.
- **Problem:** the spec bounds Nx only by `Nx ≥ 3` and the CFL condition `Nx ≤ 1 + L·fs/c`. Inputs that satisfy
  both, for example L = 1e15 m, fs = 48 kHz and c = 1 m/s, allow `Nx > isize::MAX / 8`. Then `Array1::zeros(Nx)`
  panics. ndarray 0.17.2 documents "Panics if the product of non-zero axis lengths overflows isize", and the
  backing `vec!` panics with "capacity overflow" above `isize::MAX` bytes. Such a grid could never be allocated
  anyway, but as written it is a deterministic panic on spec-valid input, and the plan claims there is none.
- **Recommendation:** add an upper bound in `SpatialGrid::new`. Reject
  `points > isize::MAX.unsigned_abs() / size_of::<f64>()` with a new `GridError::TooManyPoints(usize)`, plus a unit
  test. Allocation failure below that bound aborts rather than panics, and the docs can say so.

### [minor] Finalization writes files before every recording has been validated
- **Where:** plan §3.4 (lines 757–767) and §2.5.7. Spec, Simulation → Finalization (lines 636–641).
- **Problem:** the spec orders finalization as "validate the resulting audio samples" first and "write each audio
  recording" last. The plan runs validate, normalize, convert and write for each recording in turn. If a later
  recording fails validation, for example after `K = 1e308` overflows, `displacement.wav` has already been written,
  and the binary leaves an incomplete set of outputs.
- **Recommendation:** in `main.rs`, call `output::prepare` for every recording before writing any file. Write the
  prepared buffers with a small `output::write_prepared_wav_file(path: &Path, samples: &[f32], sample_rate_hz:
  NonZeroU32) -> Result<(), OutputError>`, which `write_wav_file` also uses internally. Keep `write_wav_file` as is.

### [minor] `Simulation::run` claims "from step 0", but `step` and `render` are public on `&mut self`
- **Where:** plan §2.5.5 (lines 509–516).
- **Problem:** a caller can call `step` or `render` and then `run`. `run` would then render `sample_count()` more
  samples from the current step, not from step 0, so the documented contract is false. Nothing in the plan does
  this, but the doc is public.
- **Recommendation:** define `run(self)` as `self.render(self.sample_count())`. Document it as "renders
  `sample_count()` samples from the current step; on a freshly constructed `Simulation` this is step 0 and yields
  exactly Nt samples per transducer".

### [nit] File names collide when two transducers share a quantity
- **Where:** plan §2.5.7 (lines 619–625), `Recording` (lines 486–489).
- **Problem:** files are named `<quantity>.wav`. A configuration with two pickups of the same quantity, for example
  two displacement pickups at different positions, would silently overwrite the first file. The reference
  configuration can't trigger this, so it is latent.
- **Recommendation:** in `main.rs`, return an error on duplicate quantities. Alternatively, append the transducer
  index to the file stem when a quantity repeats.

### [nit] The manual check tells the human to edit `SimulationConfig::reference()`, which tests depend on
- **Where:** plan §7.4 step 3 (lines 1031–1032).
- **Problem:** several tests rely on `reference()` values: T6 has the pluck and pickup at x₃₆ = 0.18 m, M6 expects
  T60 = 5.0000038 s, and the autocorrelation test expects a lag of 240. Changing `reference()` to experiment breaks
  them and is confusing.
- **Recommendation:** tell the human to experiment in `main.rs` with struct-update syntax instead, for example
  `SimulationConfig { pluck: PluckSpec { position_m: 0.3, ..reference.pluck }, ..SimulationConfig::reference() }`.
  Leave `reference()` as the spec's example.

### [nit] The property-test rounding count is understated
- **Where:** plan §7.1, stable configurations (lines 955–957).
- **Problem:** the plan counts "three roundings, at most about 1.5 ULP". There are five:
  - two in the test's `c = C*·Δx·fs`;
  - three in the model's `c·(1/fs)/Δx`.

  The bound is therefore about 2.5ε relative. The conclusion still holds, because 1 + 2.5ε is inside D6's 1 + 4ε,
  but the comment that is copied next to the code would be wrong.
- **Recommendation:** correct the comment to "five roundings, ≤ 2.5ε relative, inside D6's 4ε".

### [nit] Step ordering details
- **Where:** plan §8 steps 7–9 and §7.3 (`thread_safety.rs`, lines 1019–1020, 1087, 1089).
- **Problem:**
  - Step 7 adds the `Send + Sync` assertion for "every error type", but `OutputError` and the other `output` types
    only exist after step 8.
  - `tempfile` is added in step 8, but its first use is in step 9.
- **Recommendation:**
  - Assert the existing types in step 7, and extend the assertion with `OutputError`, `PeakTarget`,
    `Normalization` and `OutputConfig` in step 8.
  - Add `tempfile` in step 9.

## Amendments

1. O4 unit example (`normalization_scales_to_target`): compare the f32 outputs with `expected_f64 as f32`, exactly
   (`to_bits`) or within 1 f32 ULP, with the derivation in a comment. Do not use relative 1e-15 against f64 values.
2. `SpatialGrid::new`: reject `points > isize::MAX.unsigned_abs() / size_of::<f64>()` with a new
   `GridError::TooManyPoints(usize)`, so `Array1::zeros` cannot panic. Add a unit test.
3. `main.rs`: run `output::prepare` on every recording before writing any file. Add
   `output::write_prepared_wav_file(path, &[f32], NonZeroU32)`, and have `write_wav_file` use it internally.
4. `Simulation::run`: implement it as `render(sample_count())` and document it as rendering from the current step,
   which is step 0 on a fresh `Simulation`.
5. `main.rs`: return an error, or disambiguate the file stem, when two recordings share a `Quantity`.
6. Manual check §7.4: experiment through struct-update overrides in `main.rs`, not by editing
   `SimulationConfig::reference()`.
7. Property-test comment: "five roundings, ≤ 2.5ε relative, inside D6's 4ε".
8. Assert `Send + Sync` for the output types in step 8, not step 7. Add the `tempfile` dev-dependency in step 9,
   where it is first used.
