# Concurrency review

A catalogue of concurrency red flags. For each: why it is dangerous, how to
find it, and what to recommend. The search patterns are starting points for
`rg`. Confirm every hit by reading the code.

## Contents

1. [Building the concurrency map](#1-building-the-concurrency-map)
2. [Locks](#2-locks)
3. [Atomics](#3-atomics)
4. [Threads, channels and lifecycle](#4-threads-channels-and-lifecycle)
5. [Real-time audio paths](#5-real-time-audio-paths)
6. [Data parallelism and determinism](#6-data-parallelism-and-determinism)
7. [Async](#7-async)
8. [Global state, Send/Sync and unsafe](#8-global-state-sendsync-and-unsafe)
9. [Verification gaps](#9-verification-gaps)
10. [Single-threaded today: readiness questions](#10-single-threaded-today-readiness-questions)

## 1. Building the concurrency map

Before hunting for bugs, write down:

| Thread or task | Owns | Reads shared | Writes shared | Talks to others via | Real-time? | Shutdown |
|---|---|---|---|---|---|---|
| e.g. audio callback | renderer state | gain (atomic) | none | SPSC command queue | yes | stream drop |

Each piece of shared mutable state should appear with exactly one
synchronisation mechanism. Anything you can't place in the table (a shared
value with no clear owner, a thread with no shutdown path) is a finding.

## 2. Locks

**Guard held through a `match`, `if let` or `while let` body.**
- *Why:* a guard created in the scrutinee lives until the end of the whole
  construct. Edition 2024 only drops it early for `if let`'s `else` branch.
  Taking the lock again inside deadlocks, and a `while let` worker loop holds
  the queue lock while each job runs.
- *Find:* `rg -n '(match|if let|while let) .*\.(lock|read|write)\(\)'`, or
  Clippy's `significant_drop_in_scrutinee`.
- *Recommend:* bind the value first (`let job = q.lock().unwrap().pop();`),
  or use `let … else`.

**Guard held across `.await`, blocking I/O, channel operations or callbacks.**
- *Why:* every other user of the lock stalls for the duration. Callbacks can
  re-enter and deadlock. With async, the future also becomes `!Send`.
- *Find:* Clippy's `await_holding_lock` (on by default). Read every
  lock-acquisition site from the scan for calls made while the guard is live.
- *Recommend:* compute outside the lock, hold it only to read or write, take
  snapshots before calling out, and pass messages to an owning task instead.

**Several locks without a documented order, or taken in different orders on
different paths.**
- *Why:* the classic ABBA deadlock, which appears only under particular
  interleavings.
- *Find:* functions that take two or more `.lock()`s, and nested method calls
  that each lock.
- *Recommend:* merge into one lock if the data belongs to one invariant.
  Otherwise document a global order on the types and follow it.

**Re-entrant locking.** A method that holds a lock calls another method that
takes the same lock.
- *Why:* `std::sync::Mutex` is not re-entrant, so this deadlocks.
- *Recommend:* split into a public method that locks and a private
  `*_locked(&mut Inner)` helper that does the work.

**One invariant split across several locks or atomics.**
- *Why:* readers can see a half-updated state, such as `len` updated but
  `data` not.
- *Recommend:* one `Mutex<Inner>` for values that change together.

**Lock granularity.**
- *Why:* one global lock serialises everything and kills scaling. Per-element
  locks are slow and invite ordering bugs.
- *Recommend:* partition the data so threads don't share it (chunks, owned
  shards). Lock at the level of an invariant.

**`RwLock` misuse.**
- *Why:* writers can starve under constant reads (the policy depends on the
  platform). Trying to upgrade a read guard to a write guard in the same
  thread deadlocks. Long-held read guards block every writer.
- *Recommend:* use a `Mutex` unless reads dominate and are long. For
  read-mostly configuration, use `Mutex<Arc<T>>` snapshots or `ArcSwap`.

**`Condvar` waited on without a loop.**
- *Why:* spurious wakeups, and notifications sent before the wait begins.
- *Find:* `if … { cv.wait(` instead of `while` or `wait_while`.
- *Recommend:* `cv.wait_while(guard, |s| !s.ready)`.

**Poison ignored blindly.**
- *Why:* `lock().unwrap_or_else(|e| e.into_inner())` continues with data
  that another thread may have left half-updated by panicking.
- *Recommend:* `lock().unwrap()`, which propagates the panic as the default.
  Recover only where the code re-establishes the invariant.

**`let _ = m.lock();`**
- *Why:* the guard is dropped immediately, so nothing is locked. rustc denies
  this for std locks, but variants slip through with other lock types.
- *Recommend:* bind a named guard: `let _guard = …`.

## 3. Atomics

**`Relaxed` on a flag or index that publishes other data.**
- *Why:* a reader can see the flag set and still read stale data. This is
  invisible on x86 and in stress tests, but real on ARM (Apple Silicon) and
  under compiler reordering.
- *Find:* `rg -n 'Relaxed'`. For each site, ask whether any other memory
  depends on this value.
- *Recommend:* a `Release` store paired with an `Acquire` load, or a
  higher-level primitive (channel, `OnceLock`).

**Read-modify-write written as `load` then `store`.**
- *Why:* lost updates when two threads interleave.
- *Find:* a `.load(` followed by a `.store(` on the same atomic.
- *Recommend:* `fetch_add`, `fetch_or`, `compare_exchange` or
  `update`/`try_update`.

**Hand-rolled spin loops.**
- *Why:* they burn a core, starve the thread being waited for on
  oversubscribed systems, and often have subtle ordering bugs.
- *Find:* `while !x.load(` with no blocking.
- *Recommend:* a channel, `Barrier`, `Condvar`, `thread::park`/`unpark` or
  `OnceLock::wait`. Spinning is only acceptable for nanosecond waits, with
  `std::hint::spin_loop()` and a fallback to blocking.

**Unjustified orderings.**
- *Why:* nobody can check the correctness of an atomic whose intended
  happens-before relation isn't written down.
- *Recommend:* a comment at each non-`SeqCst` site naming the operation it
  pairs with, or `SeqCst` until a profile justifies weakening it.

## 4. Threads, channels and lifecycle

**Detached threads** (`JoinHandle` dropped, `let _ = thread::spawn(…)`).
- *Why:* there is no shutdown, no backpressure, panics vanish, and the thread
  may outlive state it needs, such as an open file or a device.
- *Recommend:* an owner struct that keeps the handle, signals shutdown (drops
  the sender or sets a flag) and joins in `finish()` or `Drop`. Use
  `thread::scope` for work bounded by a function call.

**Unbounded channels or queues between a fast producer and a slower
consumer.**
- *Why:* memory grows without limit, and latency grows with it.
- *Find:* `mpsc::channel()` (std's unbounded channel), `unbounded()`, a
  `VecDeque` behind a `Mutex` with no cap.
- *Recommend:* `sync_channel(n)` or `bounded(n)`, with a deliberate policy
  when full: block, drop or coalesce.

**`thread::sleep` used as synchronisation.**
- *Why:* it is wrong under load and slow when idle.
- *Recommend:* channels, barriers, condition variables or joins.

**Panics swallowed or never observed.**
- *Why:* a worker dies silently and the system hangs or loses data.
- *Recommend:* join and propagate (`resume_unwind`), or report the panic
  through the result channel.

**Thread-per-item spawning in a hot path.**
- *Why:* each spawn costs tens of microseconds.
- *Recommend:* a persistent pool (rayon) or long-lived workers.

## 5. Real-time audio paths

Inside an audio callback, any operation with unbounded duration is a bug,
even if it is usually fast.

| Red flag in callback code | Why | Recommend |
|---|---|---|
| `Vec::push`/`extend` beyond reserved capacity, `Box::new`, `String`/`format!`, `collect()` | allocator calls can take locks or page-fault | preallocate in setup; fixed-capacity buffers |
| dropping the last `Arc` or `Box` of something large | deallocation inside the callback | hand it to another thread to drop |
| `Mutex::lock`, `RwLock`, `println!`, `log::…`/`tracing::…` with a blocking sink | priority inversion; unbounded wait | atomics and SPSC ring buffers; log from another thread |
| file or network I/O, `recv()`, `thread::sleep` | blocking syscalls | move to a non-RT thread |
| loops bounded by input from other threads | unbounded work | process at most what is queued at entry |

Also check that the hand-off structures are actually lock-free SPSC, such as
`rtrb`, and that a full queue is handled on the non-real-time side.

## 6. Data parallelism and determinism

**Parallel float reductions where reproducibility matters.**
- *Why:* float addition isn't associative, so `par_iter().sum()` varies with
  thread count and scheduling. Golden-file tests flake, and simulation output
  changes between machines.
- *Recommend:* fixed-size chunks combined in index order, or sequential
  reduction.

**Locks or blocking calls inside rayon tasks, or a lock held while calling
`par_iter` or `join`.**
- *Why:* this ties up pool threads, and work-stealing can deadlock on the
  held lock.
- *Recommend:* split data so tasks don't share it, and release locks before
  entering rayon.

**Per-element `Mutex` inside parallel loops.**
- *Why:* contention, and a sign the data wasn't partitioned.
- *Recommend:* `par_chunks_mut` or `par_iter_mut` over disjoint slices.

## 7. Async

| Red flag | Why | Recommend |
|---|---|---|
| `std::thread::sleep`, std file or network I/O, std `recv()`, long CPU loops in `async fn` | blocks an executor thread and stalls unrelated tasks | async equivalents, `spawn_blocking`, rayon plus oneshot, `yield_now` in long loops |
| std `MutexGuard` or `RefCell` borrow across `.await` | `!Send` future; stalls others | scope guards before awaits; `tokio::sync::Mutex` only if holding across await is required |
| non-cancellation-safe futures in `select!` loops (`read_exact`, `write_all`, lock waits) | progress lost when the branch is dropped | create futures once outside the loop; use cancellation-safe APIs |
| `block_on` inside async context | panic or deadlock | `.await`, or move to a dedicated thread |
| async used for CPU-bound simulation | overhead without benefit | threads or rayon |

## 8. Global state, Send/Sync and unsafe

- **`static mut`, or `static` holding `Mutex<T>` or `RefCell` state.**
  Hidden coupling, tests that interfere, and initialisation-order surprises.
  Recommend explicit context passed down, or `OnceLock`/`LazyLock` for truly
  global, immutable-after-init data.
- **`unsafe impl Send` or `unsafe impl Sync`.** Ask what external guarantee
  makes the type thread-safe and whether the `// SAFETY:` comment proves it.
  Without proof this is Critical.
- **`!Send` types wrapped to force them across threads** (a newtype with
  `unsafe impl Send` around an `Rc`, for example). The compiler was reporting
  a real race. Recommend restructuring.
- **`Rc`/`RefCell` in types that a spec says will cross threads later.** Not a
  bug today, but a readiness finding (usually Minor or Major).
- **Missing compile-time `Send`/`Sync` assertions** on types meant to cross
  threads. Cheap insurance.

## 9. Verification gaps

For each synchronisation protocol (custom queues, flags with data, shutdown
handshakes), ask:

- Is it model-checked with loom (small and exhaustive) or shuttle (larger and
  randomised)?
- Is any unsafe code run under Miri, with `-Zmiri-many-seeds` if it is
  concurrent?
- Do real-thread tests use timeouts and barriers instead of sleeps?
- Is the logic separable and tested sequentially, apart from the threading
  layer?

An unverified hand-rolled protocol is at least a Major finding. Recommend the
specific test, following the rust-testing skill.

## 10. Single-threaded today: readiness questions

When the code has no concurrency yet but the specs anticipate it (real-time
playback, parallel simulation, GPU), assess readiness:

- Could the simulation state move to another thread, or does it contain `Rc`,
  `RefCell` or borrowed references that pin it?
- Is the real-time-relevant path (render a block of samples) already
  allocation-free with preallocated buffers, or will it need a redesign?
- Is the state in flat, contiguous buffers that could be split across threads
  or uploaded to a GPU?
- Are parameters that a UI would change at runtime separated from the
  immutable configuration?
- Is there global state that would become shared state?

Report the two or three changes that would cost the most to retrofit later.
