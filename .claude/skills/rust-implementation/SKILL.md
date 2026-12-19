---
name: rust-implementation
description: Writes and modifies production-quality Rust with an emphasis on maintainability and concurrency safety. Covers type-driven design, ownership without clone-spam, typed errors, focused modules, safe use of threads, locks, atomics, channels, rayon, async and real-time audio threads, and minimal documented unsafe. Every change ends with a fmt/clippy/test/doc quality gate. Use whenever writing, implementing, refactoring, optimizing or fixing Rust code (.rs files, Cargo.toml) in this repository, including small changes, new modules, bug fixes and performance work, and especially when threads, parallelism, async, shared state or unsafe are involved.
argument-hint: "[what to implement or change]"
allowed-tools:
  - Bash(${CLAUDE_SKILL_DIR}/scripts/check.sh:*)
  - Bash(cargo check:*)
  - Bash(cargo clippy:*)
  - Bash(cargo fmt:*)
  - Bash(cargo test:*)
  - Bash(cargo nextest:*)
  - Bash(cargo doc:*)
  - Bash(cargo tree:*)
---

# Rust implementation

The goal is code that is correct, easy for the next person to change, and safe
when it becomes concurrent. The compiler and Clippy are fast, strict reviewers:
work in small steps and let them check you constantly.

This repository simulates physical instruments: numerical hot loops (time
stepping over arrays), audio output, and possibly real-time playback and
parallelism later. Specs live in `docs/specs/`. The sections on performance, floats
and real-time threads therefore matter more here than in a typical crate.

## Workflow

Copy this checklist into your notes and tick it off:

```
- [ ] 1. Read before writing: the relevant spec in docs/specs/, neighbouring code, Cargo.toml
- [ ] 2. Design types and signatures first; decide who owns each piece of state
- [ ] 3. Implement in small steps, running `cargo check` after each
- [ ] 4. Write or update tests alongside the code (rust-testing skill)
- [ ] 5. Run the quality gate; fix and re-run until it passes
- [ ] 6. Self-review the diff against "Before you finish"
```

**1. Read first.** Follow the conventions already in the code over personal
taste. Check the edition, existing dependencies and any `[lints]` table. Crate
APIs change between versions and are easy to misremember. Before using a crate
API, look up the version in `Cargo.lock` and check the docs for that version, or
let `cargo check` confirm it. If you can't confirm a signature, don't write
code that depends on it.

**2. Types first.** Write the data types, function signatures and error types
before any bodies. Most design mistakes show up here, where they are cheap to
fix. For concurrent code, decide at this step which thread owns which data.

**5. Quality gate.** Run `${CLAUDE_SKILL_DIR}/scripts/check.sh`. Add `--fix` to
apply rustfmt, or `-p <crate>` to narrow the scope. It runs rustfmt,
`clippy --all-targets -D warnings`, the tests (with nextest if it is installed,
plus doctests) and rustdoc with `-D warnings`. It reports every failure in one
pass. Fix the root cause of each warning. If a lint is wrong for one specific
spot, suppress it at the narrowest scope with
`#[expect(clippy::lint_name, reason = "why this case is fine")]`. `expect` is
better than `allow` because it warns once the suppression is no longer needed.
Never get to green by weakening lint config, deleting or `#[ignore]`-ing tests,
or loosening assertions. Those hide the problem from the user.

## Design defaults

These are defaults. Deviate when you have a reason, and write the reason in a
comment.

### Types carry the invariants
- Make invalid states unrepresentable. Use enums instead of boolean flags or
  combinations of `Option`s. Use newtypes for units and validated values
  (`SampleRate`, `Seconds`, `PluckPosition`).
- Validate once, at the boundary: give newtypes fallible constructors (`new ->
  Result` or `TryFrom`). Validate configuration, including numerical
  constraints such as stability conditions, when the object is built. Inner
  loops can then trust their inputs instead of re-checking them or panicking.
- Accept borrowed, general inputs (`&[T]`, `&str`, `impl IntoIterator`,
  `impl Read`/`impl Write`). Return owned, concrete types.
- Derive `Debug` on every type, and `Clone`, `PartialEq` or `Default` where they
  make sense. Mark small value types `Copy`. Mark public enums that will grow
  `#[non_exhaustive]`.
- Put `#[must_use]` on pure functions and builders whose result is the whole
  point of calling them.

Patterns with code are in [references/types-and-errors.md](references/types-and-errors.md).

### Ownership: restructure before you clone
- Every piece of mutable state has one clear owner. When the borrow checker
  objects, restructure first:
  - split a struct so disjoint fields can be borrowed separately
  - pass `&mut` explicitly instead of storing references
  - return values instead of mutating through shared handles
  - use indices into a collection instead of references
- `.clone()` is fine for cheap values or real copies. It is a smell when it
  silences the borrow checker inside loops or copies large buffers.
- `Rc<RefCell<_>>` or `Arc<Mutex<_>>` as the default data model is a design
  smell. It hides ownership and turns compile-time borrow errors into runtime
  panics or deadlocks.
- Rotate buffers with `std::mem::swap`, `mem::take` or `mem::replace` instead
  of copying them. For example, rotate the previous, current and next state
  arrays of a time-stepping loop.
- A lifetime parameter on a public struct is a cost every user pays. Prefer
  owned data unless the struct is deliberately a borrowed view or an iterator.

### Errors and panics
- Library code returns typed errors: an enum or struct per domain that
  implements `Display` and `std::error::Error`, so callers can match on cases.
  Use `thiserror` if it is already a dependency. Otherwise ask before adding it,
  or implement the traits by hand. `String` and `Box<dyn Error>` are fine at the
  binary edge (`main`), not in library APIs.
- Propagate with `?`. Add context where the caller would otherwise get an error
  it can't act on, such as which parameter or which file.
- Panics are for bugs, meaning broken invariants the type system couldn't
  express. They are not for bad input, I/O failures or control flow. In
  non-test code, prefer `expect("<why this cannot fail>")` to `unwrap()`, and
  document reachable panics in a `# Panics` doc section.
- Make numeric behavior explicit. Choose `checked_*`, `saturating_*` or
  `wrapping_*` deliberately. `as` silently truncates or saturates. Use
  `From`/`TryFrom` for integers, and when `as` is right, say why in a comment
  (for example, clamping an f64 sample to [-1, 1] before scaling it to i16).
  Keep NaN and infinity out at the boundaries.

### Modules and visibility
- Give each module one responsibility. Dependencies point inward: core
  simulation logic does not depend on file formats, the CLI or audio devices.
- Use `pub(crate)` by default and `pub` only for the intended API. Keep fields
  private wherever an invariant depends on them.
- Put the logic in `src/lib.rs` and keep `src/main.rs` a thin shell (argument
  parsing, wiring, error reporting). Integration tests can only reach a library
  target.
- Give each item one public path. Avoid glob re-exports and "prelude" modules,
  which make it hard for readers and tools to tell where an item lives.

### Traits and generics
- Start with concrete types. Introduce a trait when two or more real
  implementations exist, or when you need a test seam around I/O, time or
  randomness. "Future flexibility" alone doesn't justify a trait.
- Choose static dispatch (generics) for hot inner loops, where the compiler can
  inline it. Choose `dyn Trait` for heterogeneous collections or runtime
  selection at coarse boundaries: once per block or step, not once per sample
  or grid point.
- Keep traits small and cohesive. Prefer an associated type over a generic
  parameter when each implementation has one natural choice.

### Documentation and comments
- Every public item gets `///` docs. The first sentence says what the item is
  or does. Add `# Errors`, `# Panics`, `# Safety` and `# Examples` sections
  where they apply. Examples are doctests, so keep them compiling and correct.
- Give each module a `//!` doc that explains its role and invariants.
- Comments explain *why*: the physics, the invariant, the reason for an
  ordering or a cast. Name magic numbers as constants and include the units.
- Describe the code as it is now. Don't write change logs or design journals
  into comments ("updated to fix…", "new approach:").

### Performance without losing clarity
- Measure before optimizing, with a criterion benchmark or timing a realistic
  run. Don't add `unsafe` or `get_unchecked` for speed unless a measurement
  shows they matter.
- In hot loops, don't allocate (preallocate and reuse buffers). Iterate with
  slices, `zip`, `windows` and `chunks` so bounds checks can be elided. Hoist
  loop-invariant work out of the loop. Don't log or print.

## Concurrency safety

Concurrency bugs are the most expensive class of bug: they are intermittent,
hard to reproduce and often invisible in tests. Prefer designs that make them
impossible over designs that need care.

### Choose the least-sharing design that works

Go down this list only when the option above it doesn't fit, and say in a
comment why:

1. **No sharing.** Each thread owns its data. Split work with `chunks_mut` or
   `split_at_mut` over `std::thread::scope` or rayon.
2. **Message passing.** One thread or task owns a resource, and others send it
   requests over **bounded** channels.
3. **Immutable sharing.** Share read-only data as `Arc<T>`. For read-mostly
   configuration, replace the whole snapshot: `Mutex<Arc<T>>`, or `ArcSwap` if
   it is available.
4. **Locks.** `Mutex` or `RwLock` around a struct whose fields change together,
   with short critical sections.
5. **Atomics.** Single, independent values: counters, flags, scalar parameters.
6. **Lock-free structures or `unsafe impl Send/Sync`.** Use established crates
   only. Never hand-roll these without loom and Miri verification.

### Rules that prevent most bugs
- **Hold lock guards briefly.** Compute outside the lock, then lock, mutate and
  release. Use an inner block or `drop(guard)`. Never hold a guard across
  `.await`, blocking I/O, a channel send or receive, or a call into a
  user-supplied closure or trait object. Each of those can deadlock or stall
  every other thread.
- **Bind the value before branching on a lock.** A guard created in a
  `match`, `if let` or `while let` scrutinee lives through the body: the whole
  `match`, the whole `if let` block, every `while let` iteration. Edition 2024
  only releases it early for `if let`'s `else` branch. So
  `match m.lock().unwrap().take() { … m.lock() … }` deadlocks, and
  `while let Some(job) = queue.lock().unwrap().pop() { run(job) }` holds the
  queue lock while every job runs. Bind first, with
  `let job = queue.lock().unwrap().pop();` or
  `let Some(job) = queue.lock().unwrap().pop() else { break };`. Either one
  releases the guard at the semicolon.
- **Use one lock per invariant.** If two values must change together, put them
  under the same lock. Never split them across two atomics or two mutexes. When
  code must take more than one lock, document a global acquisition order and
  follow it everywhere.
- **Write atomic orderings as claims about happens-before.** Use a `Release`
  store paired with an `Acquire` load to publish data. Use `Relaxed` only for
  standalone counters or statistics that no other memory depends on. Use
  `SeqCst` when unsure: correctness comes first, and the cost is rarely
  measurable outside hot loops. A read-modify-write must be one atomic
  operation (`fetch_add`, `compare_exchange`, `update`/`try_update`), never a
  `load` followed by a `store`.
- **Give every thread an owner and a way to stop.** Whoever spawns a thread
  keeps its `JoinHandle` and provides shutdown: drop the sender, or set a stop
  flag and join. Prefer `std::thread::scope` when the work ends within one
  function. It borrows without `Arc`, joins automatically and propagates
  panics. Name long-lived threads.
- **Bound channels by default.** Bounded channels give backpressure and bounded
  memory. Shut a worker down by dropping all senders; the receive loop ends
  when the channel disconnects.
- **Keep parallel results deterministic where it matters.** Float addition is
  not associative, so a parallel reduction gives different results with
  different thread counts. Where results must be reproducible (simulation
  output, golden-file tests), reduce over fixed-size chunks in a fixed order.
- **Keep real-time threads real-time.** An audio callback must finish within
  the buffer period every time. In that thread:
  - no allocation or deallocation
  - no locks (watch for hidden ones in `println!`, logging and the allocator)
  - no blocking I/O or syscalls
  - no unbounded loops

  Communicate through preallocated lock-free SPSC ring buffers and atomics,
  and hand large objects to another thread to be dropped.
- **Async is for I/O-bound concurrency only.** Never block in async code. Send
  CPU-heavy work to `spawn_blocking` or rayon. A `std::sync::Mutex` is fine in
  async code as long as it is never held across `.await`. Every `select!`
  branch must be cancellation-safe. Spawned futures must be `Send`.
- **No global mutable state.** References to `static mut` are denied in
  edition 2024. Use atomics, `OnceLock` or `LazyLock`, and prefer passing
  context explicitly. Globals make tests interfere with each other.
- **Let the compiler derive `Send` and `Sync`.** A `!Send` or `!Sync` error
  points at a real potential race. Restructure; don't wrap the type to silence
  the error. Any `unsafe impl Send` or `unsafe impl Sync` needs a `// SAFETY:`
  proof and loom or Miri tests.
- **Make concurrent code testable.** Keep logic in plain single-threaded
  types, and keep the threading layer thin so it can be model-checked with
  loom or shuttle (see the rust-testing skill).

Read [references/concurrency.md](references/concurrency.md) before writing or
changing code that spawns threads, shares state, uses atomics, channels, rayon
or async, or runs on an audio thread. It has worked, compiling patterns for
each of these.

## Unsafe

- Default to no unsafe code (`unsafe_code = "forbid"`). The legitimate reasons
  are FFI, a benchmarked hot path, or a new safe abstraction that can't be
  expressed otherwise.
- Keep each `unsafe` block minimal, inside a module whose safe API upholds the
  invariants: the soundness boundary is the module boundary. Every block gets a
  `// SAFETY:` comment explaining why each precondition holds. Every
  `unsafe fn` gets a `# Safety` section.
- Verify unsafe code with Miri (`cargo +nightly miri test`).

## Dependencies

Prefer std and what is already in `Cargo.toml`. Adding a crate affects
maintenance, compile time and supply-chain risk, so mention new dependencies to
the user rather than adding them silently. Disable default features you don't
need.

If the crate has no `[lints]` table, propose the baseline in
[references/lints.md](references/lints.md) to the user. Don't add it as a side
effect of an unrelated change, because it can surface many new warnings.

## Before you finish

```
- [ ] Quality gate passes: fmt, clippy -D warnings, tests, rustdoc
- [ ] No todo!, dbg!, stray println!, commented-out code or unused dependencies left behind
- [ ] Every unwrap/expect, `as` cast and unsafe block in non-test code is justified
- [ ] New public items are documented, including # Errors and # Panics
- [ ] No lock guard is held across .await, blocking calls or callbacks; atomic orderings are justified
- [ ] New behavior has tests, including error paths and edge cases
- [ ] The diff contains only changes the task needs
```

## Reference files

- [references/concurrency.md](references/concurrency.md): compiling patterns
  for scoped threads, worker shutdown, lock scoping, atomics, real-time audio
  hand-off, deterministic rayon reductions and async pitfalls.
- [references/types-and-errors.md](references/types-and-errors.md): newtypes,
  validated configuration, error type design, numeric conversions and naming
  conventions.
- [references/lints.md](references/lints.md): the recommended `[lints]` and
  `clippy.toml` baseline, with the reason for each choice.
