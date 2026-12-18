# Architecture review checklist

Probing questions for each dimension in SKILL.md. You don't need to answer
every question in the report. Use them to make sure nothing important was
skipped, and report only what matters.

## Contents

1. [Boundaries and dependency direction](#1-boundaries-and-dependency-direction)
2. [Ownership and data flow](#2-ownership-and-data-flow)
3. [Types and invariants](#3-types-and-invariants)
4. [Abstractions](#4-abstractions)
5. [Errors and panics](#5-errors-and-panics)
6. [Concurrency model](#6-concurrency-model)
7. [Unsafe and soundness](#7-unsafe-and-soundness)
8. [Performance architecture](#8-performance-architecture)
9. [Testability](#9-testability)
10. [Dependencies, features, build](#10-dependencies-features-build)
11. [API surface and evolution](#11-api-surface-and-evolution)

## 1. Boundaries and dependency direction

- Can you state each module's responsibility in one sentence without "and"?
- Draw the `use crate::…` graph from the module declarations in the scan
  output plus a grep for `use crate::`. Does it point inward, from I/O and CLI
  to the core? Are there cycles? Rust allows cycles between modules in one
  crate, so the compiler won't flag them.
- Does `main.rs` only parse arguments, wire components and report errors, or
  does it contain logic that tests can't reach?
- Is code grouped by domain concept (excitation, model, transduction, output)
  rather than by kind (`types.rs`, `traits.rs`, `utils.rs`)?
- Are the large files in the scan's size list cohesive, or are they several
  modules waiting to be split? Size alone is not a finding.
- In a workspace, does each crate earn its existence: a separate compile unit,
  a separate audience, a separate dependency set? Or is it ceremony?

## 2. Ownership and data flow

- For each core data structure: who creates it, who mutates it, who reads it,
  and who drops it?
- Does data move along the pipeline (owned values, or `&`/`&mut` borrows at
  call sites)? Or is it shared through handles that everyone can mutate?
- Where does `.clone()` appear in hot or central paths, and why? Is it
  copying large buffers to dodge a borrow?
- Are there `Rc<RefCell<_>>`, `Arc<Mutex<_>>`, back-pointers or `Weak` links
  that a different decomposition would remove?
- Are buffers in time-stepping loops rotated (`mem::swap`) or reallocated and
  copied each step?
- Do public structs carry lifetime parameters that every user must thread
  through?

## 3. Types and invariants

- Which invariants does the domain have (ranges, units, grid sizes,
  stability conditions, non-empty collections)? Where is each one enforced:
  in a type, a constructor, or nowhere?
- Are physical quantities raw `f64` everywhere? Which mix-ups (seconds versus
  samples, metres versus relative position) are plausible, and would a
  newtype prevent them?
- Are there boolean parameters or combinations of `Option` that encode a
  state machine an enum would make explicit?
- Are invariant-carrying fields private, with validated construction?
- Is validation done once at the boundary, or repeated (or missing) in inner
  loops?

## 4. Abstractions

- For each trait: how many implementations exist today, and how many are
  planned in a spec? Is it a deliberate test seam?
- Is dispatch static in per-sample or per-grid-point code? Is `dyn` used only
  at coarse boundaries?
- Do trait methods expose implementation details, such as internal buffer
  layout, that lock in one implementation?
- Are generics adding type parameters that leak through the whole API
  without a payoff?
- Would a plain function or a concrete struct be simpler than the
  abstraction?

## 5. Errors and panics

- Do library functions return typed errors that callers can match on?
- Is there one giant crate-wide error enum, or one error type per domain?
- Panic surface (from the scan): which `unwrap`, `expect`, `panic!` and
  indexing sites are reachable from user input, files or configuration? Those
  should be `Result`.
- Are errors swallowed anywhere (`let _ = fallible()`, `.ok()`,
  `unwrap_or_default()` on errors that matter)?
- Do errors carry enough context (which file, which parameter) for the user
  to act on?
- Are panics documented with `# Panics` sections on public items?

## 6. Concurrency model

Use [concurrency-review.md](concurrency-review.md) in full. At minimum,
answer:

- Which threads and tasks exist, or are planned in the specs? What does each
  own?
- What is shared, how is it synchronised, and is there exactly one mechanism
  per invariant?
- Which paths must be real-time-safe, and are they?
- How does every thread or task shut down, and where do its panics go?
- Which concurrency claims are verified by loom, shuttle or Miri, and which
  are only hoped for?

## 7. Unsafe and soundness

- Is `unsafe_code` forbidden or denied in the lint config? If unsafe exists,
  why: FFI, measured performance, or a new abstraction?
- Is every unsafe block minimal, with a `// SAFETY:` comment that proves each
  precondition? Compare the scan's count of unsafe sites with its count of
  SAFETY comments.
- Is the unsafe code encapsulated in a module whose safe API can't be misused
  to cause UB, from any caller, with any arguments, in any order? If not, the
  API is unsound, which is Critical.
- Any `unsafe impl Send/Sync`? What external guarantee justifies it?
- Is the unsafe code exercised under Miri?

## 8. Performance architecture

- Where are the hot loops? Are they allocation-free, over contiguous data,
  with invariant work hoisted out?
- Does the data layout match the access pattern (contiguous arrays for
  stencils, structure-of-arrays for per-field sweeps)?
- Are there per-element `dyn` calls, per-step `Vec` allocations or per-sample
  logging?
- Is any performance work (`unsafe`, `get_unchecked`, manual SIMD) backed by
  a benchmark?
- Is the design compatible with the specs' future plans (parallelism, GPU)?
  For example, is the state in flat buffers that could be uploaded, or
  scattered across objects?

## 9. Testability

- Is there a library target, so `tests/` can reach the logic?
- Can the core run without files, devices, clocks or global state? Are those
  injected (`impl Write`, a trait seam, explicit parameters)?
- Are randomness and time controllable (seeds, injected clocks)?
- What does the test inventory in the scan show? Unit tests only, or also
  integration, property and concurrency tests? Do numerical modules have
  invariant or convergence tests, or only spot values?
- Can each component be tested alone (excitation without the model, the
  transducer with a synthetic state)?

## 10. Dependencies, features, build

- Is each direct dependency needed, maintained and appropriately heavy?
  Would std do?
- Are default features trimmed? Are features additive, so any combination
  compiles?
- Are there several crates doing the same job?
- Is there a `[lints]` table, a `clippy.toml`, a pinned toolchain or
  `rust-version`?
- Are lint suppressions scoped, with reasons, and using `#[expect]` rather
  than `#[allow]`?
- Does CI, or a documented local gate, run fmt, clippy with `-D warnings`,
  tests and docs?

## 11. API surface and evolution

These apply mostly to library crates and modules meant for reuse.

- Is the `pub` surface (see the scan's count) intentional? Could more items
  be `pub(crate)`?
- Is each public item reachable by exactly one path? Watch for glob
  re-exports and preludes.
- Are public enums that will grow marked `#[non_exhaustive]`?
- Are public items documented, including `# Errors`, `# Panics`, `# Safety`
  and examples?
- Do public types implement the expected traits (`Debug`, and `Clone`,
  `PartialEq`, `Default`, `Display` where meaningful)? Are types that should
  cross threads `Send + Sync`?
