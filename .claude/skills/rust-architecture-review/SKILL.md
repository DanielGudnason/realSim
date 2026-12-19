---
name: rust-architecture-review
description: Reviews the architecture of Rust code or of a Rust design document. Examines module boundaries and dependency direction, ownership and data flow, type and trait design, error strategy, the concurrency model (which threads own what, shared state, Send/Sync, locking, async, real-time constraints), unsafe usage, dependencies and testability. Produces a severity-ranked report with evidence and concrete recommendations. Use when asked to review, audit, critique or assess the structure or design of a Rust crate, workspace, module, pull request or spec; when planning how to structure a new Rust feature; before a large refactor; or before introducing threads, async, parallelism or shared state into an existing design. Also use when the user only asks "is this design sound?" or "can you look over this?".
argument-hint: "[path, PR/branch, or design doc]"
allowed-tools:
  - Bash(${CLAUDE_SKILL_DIR}/scripts/scan.sh:*)
  - Bash(cargo tree:*)
  - Bash(cargo metadata:*)
  - Bash(cargo check:*)
  - Bash(cargo clippy:*)
  - Bash(git diff:*)
  - Bash(git log:*)
---

# Rust architecture review

Judge whether the structure will stay correct and easy to change as the code
grows, and especially whether it will stay correct once it becomes concurrent.
This is not a line-by-line style review: leave formatting and naming nits to
rustfmt and Clippy unless they hide a design problem. The standard for good
code is the one in the rust-implementation skill. This skill is about finding
where code or a design departs from it in ways that matter.

Context for this repository: RealSim simulates instruments physically. The
specs in `docs/specs/` describe a pipeline (excitation → physical model →
transduction → output), and they anticipate real-time playback and GPU work.
Judge designs against where the project is going, not only against what the
code does today.

## Workflow

```
- [ ] 1. Establish scope, intent and requirements
- [ ] 2. Gather facts: run the scan, then read the code
- [ ] 3. Map the architecture: modules, data flow, ownership, threads
- [ ] 4. Evaluate each dimension
- [ ] 5. Verify every finding, rank by severity, write the report
```

**1. Scope.** Settle what is under review: the whole crate, a module, a diff
(`git diff main...HEAD`), or a design document. Read the relevant spec,
because architecture is judged against requirements. For a diff, focus on what
the change introduces, but report pre-existing problems it makes worse. If the
scope is unclear and can't be inferred, ask.

**2. Facts.** Run `${CLAUDE_SKILL_DIR}/scripts/scan.sh [crate-root]`. It is
read-only: it never builds, writes or touches the network. It prints manifests
and lint config, file sizes, module declarations, public-item counts, direct
dependencies, unsafe sites, concurrency primitives, lock-acquisition sites,
panic surface, lint suppressions and test inventory. Treat the counts as
pointers to code worth reading, not as findings. Then read the entry points
(`lib.rs`, `main.rs`), the module roots, the public API, and the code around
every unsafe, lock, atomic and thread site the scan lists. Warnings from
`cargo clippy --all-targets` are quick, cheap evidence. For a design document
with no code yet, skip the scan and apply the same dimensions to the document
(see "Reviewing a design document").

**3. Map.** Before judging anything, write down:
- the module dependency graph
- the core data types and who owns each one
- the main data flow
- every thread or task: what it owns and how it communicates

The map goes in the report. If you can't draw the ownership or threading
picture clearly, that is a finding in itself: unclear ownership is where
concurrency bugs come from.

**4. Evaluate.** Go through the dimensions below. For a full review, work
through [references/checklist.md](references/checklist.md). Always examine
the concurrency model in depth with
[references/concurrency-review.md](references/concurrency-review.md), even
when the code is single-threaded today.

**5. Verify and rank.** Every finding cites evidence: `file:line`, a spec
section, or command output. Re-read the code behind each finding before
reporting it, because a confident false positive costs more trust than a
missed nit. Say which claims you observed and which you infer. Rank the
findings using the severity scale below.

## Dimensions

Each dimension lists what good looks like, then the red flags.

1. **Boundaries and dependency direction.** Each module has one reason to
   change. Core logic doesn't depend on I/O, formats or UI.
   Red flags: dependency cycles, a `utils` grab-bag, a `main.rs` that holds the
   logic, physics code that knows about WAV files.
2. **Ownership and data flow.** Each piece of mutable state has one owner, and
   data flows along the pipeline.
   Red flags: an `Rc<RefCell<_>>` or `Arc<Mutex<_>>` web, `.clone()` used to
   escape the borrow checker, back-references, components reaching into each
   other's internals.
3. **Types and invariants.** Invalid states can't be represented, and
   validation happens once at the boundary.
   Red flags: boolean and `Option` soup, raw `f64` for quantities with units,
   validation repeated (or missing) deep in hot loops, public fields guarding
   invariants.
4. **Abstractions.** A trait exists where variation is real: several
   implementations, or a test seam. Generics are in hot paths, `dyn` at coarse
   boundaries.
   Red flags: a trait with one implementation "for flexibility", `dyn` calls
   per sample, god traits, leaky abstractions that force callers to know the
   implementation.
5. **Errors and panics.** Typed errors in libraries, context at the edges,
   panics only for bugs.
   Red flags: `unwrap` on input or I/O paths, `String` or `Box<dyn Error>` in
   library APIs, one crate-wide error enum, swallowed errors (`let _ =`,
   `.ok()`).
6. **Concurrency model.** Covered in depth below. It is always part of the
   report.
7. **Unsafe and soundness.** No unsafe code, or a minimal amount encapsulated
   behind a sound safe API with `// SAFETY:` proofs and Miri coverage.
   Red flags: unsafe used for convenience or unmeasured speed,
   `unsafe impl Send/Sync` without proof, a safe function that can cause UB.
8. **Performance architecture.** Hot loops are allocation-free over contiguous
   data, buffers rotate instead of being copied, and the expensive work is
   measured.
   Red flags: per-step allocation, data layout that fights the access pattern,
   premature `unsafe`, abstractions with per-element dynamic dispatch.
9. **Testability.** A pure core with I/O at the edges, deterministic inputs
   (seeds, injected time), and a library target.
   Red flags: logic reachable only through `main`, hidden globals, randomness
   or clocks that tests can't control, no seam around devices or files.
10. **Dependencies, features, build.** Minimal, maintained dependencies;
    additive features; a lint configuration.
    Red flags: heavy dependencies for trivial needs, duplicate crates for the
    same job, no `[lints]`, `#[allow]` without a reason.
11. **API surface and evolution** (libraries). Small `pub` surface, documented
    items, `#[non_exhaustive]` where enums will grow, one path per item.
    Red flags: everything `pub`, glob re-exports, undocumented panics.

## Concurrency model review

Concurrency bugs are the costliest to find late, so this section always
appears in the report. For single-threaded code, describe the current model
and say what would break first when parallelism or a real-time audio thread
arrives. Answer these questions:

- **Inventory.** Which threads or tasks exist, or will exist? What does each
  own? How do they communicate?
- **Shared mutable state.** Is it minimal? Is each piece protected by exactly
  one mechanism? Do values that must change together share one lock?
- **Locks.** Are critical sections short? Is there a documented order when
  several locks are taken? Is any guard held across `.await`, blocking I/O,
  channel operations or callbacks? Watch for `match` on a lock guard.
- **Atomics.** Is every ordering justified? Is any multi-value invariant split
  across separate atomics? Is any read-modify-write written as `load` then
  `store`?
- **Real-time paths.** Is the audio callback free of allocation, locks, I/O
  and unbounded loops?
- **Flow control and lifecycle.** Are queues bounded? Can every thread be shut
  down and joined? Do panics propagate or get swallowed?
- **Determinism.** Are results independent of thread count and scheduling
  where they need to be, given that parallel float reductions vary between
  runs?
- **Send/Sync.** Any `unsafe impl`? Any `!Send` type wrapped to force it
  across threads?
- **Async.** Blocking calls in async code, cancellation safety, runtime
  nesting.
- **Verification.** Are the synchronisation protocols model-checked (loom or
  shuttle)? Is the unsafe code run under Miri? Do real-thread tests have
  timeouts?

[references/concurrency-review.md](references/concurrency-review.md) lists
the red-flag patterns. For each it gives why it is dangerous, how to find it,
and what to recommend instead.

## Severity

| Level | Meaning |
|---|---|
| **Critical** | Unsoundness or UB, a data race, a deadlock, a real-time violation on the audio path, silent data corruption, or a design that blocks a stated requirement |
| **Major** | Will cause bugs or expensive rework as the code grows: tangled dependencies, unclear ownership, panics on user input, an untestable core, a guard held across `.await` |
| **Minor** | A local weakness that is cheap to fix now |
| **Nit** | Optional polish. Include few, or none |

## Report format

Use this structure:

```markdown
# Architecture review: <scope>

## Verdict
<2–4 sentences: overall soundness, the top one to three issues, and whether it is ready for the next step>

## Architecture map
<modules and dependency direction; core types and their owners; data flow;
threads and tasks with what they own and how they communicate. Use a short
list or an ASCII diagram.>

## Findings
### [Critical|Major|Minor|Nit] <short title>
- **Where:** `src/model/string.rs:42` (or a spec section)
- **Problem:** what is wrong, concretely
- **Why it matters:** the consequence: which bug, deadlock or rework, and when it will bite
- **Recommendation:** the specific change, with a short type or signature sketch when it helps

<repeat, ordered by severity>

## Concurrency assessment
<current model, risks, readiness for parallelism or real-time, verification gaps>

## Strengths
<decisions worth keeping, so later refactors don't undo them>

## Open questions
<assumptions you made, and decisions only the author can make>
```

Prefer a few well-evidenced findings to an exhaustive list. Every
recommendation must be actionable. When you propose an alternative design,
sketch the types and signatures rather than describing them in prose. Don't
change code during a review unless asked. Offer to implement the
recommendations afterwards, following the rust-implementation skill.

## Reviewing a design document

When there is no code yet, the review prevents the expensive mistakes:

- Map every requirement to exactly one module or type that owns it. Gaps and
  overlaps are findings.
- Check that the interfaces between components are fully specified: inputs,
  outputs, ownership (borrowed or owned), units, and lifetimes of shared
  state.
- Look for inconsistencies: a symbol defined twice with different meanings,
  units that don't match, parameters named differently in different sections,
  formulas that contradict the prose.
- Check the math that the code will depend on: index errors in stencils,
  missing stability conditions, initial and boundary conditions.
- Ask what the design implies for concurrency later: who owns the state when
  playback runs on its own thread?
- End with a proposed module and trait sketch, a few signatures per
  component, that resolves the findings.

## Reference files

- [references/checklist.md](references/checklist.md): detailed review
  questions per dimension. Use it for full reviews.
- [references/concurrency-review.md](references/concurrency-review.md):
  concurrency red flags, each with why it is dangerous, how to detect it and
  what to recommend.
