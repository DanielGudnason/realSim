# Concurrency testing

How to get real evidence that concurrent code is correct. Blocks marked `rust`
compile and pass as written. Loom tests run under `--cfg loom`, as described in
section 3. Blocks marked `rust,ignore` are fragments.

## Contents

1. [Compile-time Send/Sync checks](#1-compile-time-sendsync-checks)
2. [Real-thread tests that can't hang](#2-real-thread-tests-that-cant-hang)
3. [loom: exhaustive model checking](#3-loom-exhaustive-model-checking)
4. [shuttle: randomized schedules at larger scale](#4-shuttle-randomized-schedules-at-larger-scale)
5. [Miri](#5-miri)
6. [ThreadSanitizer](#6-threadsanitizer)
7. [Async tests](#7-async-tests)
8. [Hunting a flaky test](#8-hunting-a-flaky-test)

## 1. Compile-time Send/Sync checks

When a type is meant to cross threads, assert it. A later change, such as
adding an `Rc` field, then fails the build at the type instead of at a distant
call site:

```rust
#[derive(Debug, Default)]
pub struct Simulation {
    pub state: Vec<f64>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Simulation>();
};
```

To assert that a type is **not** `Send` (for example, a handle that must stay
on the audio thread), use a `compile_fail` doctest on the type. Keep it
minimal: `compile_fail` passes on *any* compile error, including a typo. For
cases where the exact error matters, `trybuild` checks the error message.

```rust,ignore
/// ```compile_fail
/// fn assert_send<T: Send>() {}
/// assert_send::<realsim::AudioThreadHandle>();
/// ```
pub struct AudioThreadHandle { /* … */ }
```

## 2. Real-thread tests that can't hang

A deadlock in a test should fail the test, not hang CI until a global timeout
kills it. Run the body on a thread and wait with a deadline:

```rust
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

/// Runs `f` on a new thread. Panics if it doesn't finish within `limit`, and
/// re-raises its panic if it panicked.
///
/// # Panics
/// On timeout, or when `f` panics.
#[track_caller]
pub fn run_with_timeout<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let _ = tx.send(f()); // the receiver is gone if we already timed out
    });
    match rx.recv_timeout(limit) {
        Ok(value) => value,
        Err(RecvTimeoutError::Timeout) => panic!("did not finish within {limit:?}: possible deadlock"),
        Err(RecvTimeoutError::Disconnected) => match handle.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(()) => unreachable!("worker exits only after sending or panicking"),
        },
    }
}
```

A timed-out thread stays blocked until the test process exits. nextest's
process-per-test model contains that, and its `slow-timeout` setting adds a
second safety net.

**Stress tests** are cheap and catch some bugs. Use a `Barrier` so every thread
starts at once and contention is as high as possible. Remember that a passing
run proves little, and add loom for the protocol itself:

```rust
#[cfg(test)]
mod stress {
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    #[test]
    fn concurrent_increments_are_not_lost() {
        const THREADS: u64 = 8;
        const PER_THREAD: u64 = 10_000;
        let counter = AtomicU64::new(0);
        let start = Barrier::new(usize::try_from(THREADS).unwrap());
        thread::scope(|s| {
            for _ in 0..THREADS {
                s.spawn(|| {
                    start.wait();
                    for _ in 0..PER_THREAD {
                        counter.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });
        assert_eq!(counter.load(Ordering::Relaxed), THREADS * PER_THREAD);
    }
}
```

Never synchronise a test with `sleep`. It is slow when the machine is idle
and wrong when it is loaded. Use channels, `Barrier`, `JoinHandle::join` or a
`Condvar`.

## 3. loom: exhaustive model checking

`loom` runs a test body many times, once for each possible interleaving and
each value the memory model allows an atomic load to return. A passing loom
test is strong evidence that the protocol is correct for that scenario. Keep
scenarios small, typically 2–3 threads and a handful of operations, because
the number of interleavings explodes.

**Setup.** loom only sees operations on its own types, so production code
imports its synchronisation primitives through a switch:

```toml
# Cargo.toml
[target.'cfg(loom)'.dev-dependencies]
loom = "0.7"

[lints.rust]
unexpected_cfgs = { level = "warn", check-cfg = ['cfg(loom)'] }
```

```rust,ignore
// src/sync.rs: everything concurrent imports from crate::sync, never std::sync directly.
#[cfg(loom)]
pub(crate) use loom::{sync::{Arc, Mutex, atomic::{AtomicBool, AtomicU64, Ordering}}, thread};
#[cfg(not(loom))]
pub(crate) use std::{sync::{Arc, Mutex, atomic::{AtomicBool, AtomicU64, Ordering}}, thread};
```

**Example.** The release/acquire publication pattern, model-checked. The
imports are inlined here so the block stands alone.

```rust
#[cfg(loom)]
use loom::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(not(loom))]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Debug)]
pub struct Published {
    value: AtomicU64,
    ready: AtomicBool,
}

impl Published {
    #[must_use]
    pub fn new() -> Self {
        Self { value: AtomicU64::new(0), ready: AtomicBool::new(false) }
    }

    pub fn publish(&self, v: u64) {
        self.value.store(v, Ordering::Relaxed);
        self.ready.store(true, Ordering::Release);
    }

    pub fn get(&self) -> Option<u64> {
        self.ready.load(Ordering::Acquire).then(|| self.value.load(Ordering::Relaxed))
    }
}

impl Default for Published {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(all(test, loom))]
mod loom_tests {
    use super::Published;
    use loom::sync::Arc;
    use loom::thread;

    #[test]
    fn reader_never_sees_an_unpublished_value() {
        loom::model(|| {
            let p = Arc::new(Published::new());
            let writer = {
                let p = Arc::clone(&p);
                thread::spawn(move || p.publish(42))
            };
            let seen = p.get();
            assert!(seen.is_none() || seen == Some(42), "reader saw {seen:?}");
            writer.join().unwrap();
        });
    }
}
```

If `get` used `Ordering::Relaxed` for `ready`, loom would find the
interleaving where the reader sees `ready == true` but `value == 0`, and print
it. Stress tests almost never reproduce this class of bug, even on weakly
ordered ARM hardware. When this exact bug was injected, 2,000 real-thread
stress runs on an ARM64 machine saw nothing, while loom failed on its first
run.

**Running:**

```sh
RUSTFLAGS="--cfg loom" cargo test --release --lib loom_tests
LOOM_MAX_PREEMPTIONS=3 RUSTFLAGS="--cfg loom" cargo test --release --lib loom_tests   # bound the search for bigger models
LOOM_LOG=trace LOOM_LOCATION=1 RUSTFLAGS="--cfg loom" cargo test --release --lib loom_tests -- --nocapture   # explain a failure
```

Use `--release`, because loom runs each test thousands of times.

**Limitations:**
- Only loom types are modelled. A `std::sync` primitive left in the code path
  is invisible to it.
- `SeqCst` is modelled conservatively.
- loom types can't be built in `const` or `static` initialisers.
- Avoid `thread::sleep` and real I/O inside a model.

## 4. shuttle: randomized schedules at larger scale

`shuttle` swaps in its own `sync` and `thread` types, like loom, but samples
schedules randomly or with PCT (probabilistic concurrency testing) instead of
enumerating them all. It isn't exhaustive, but it scales to tests that are
too big for loom, and a failure prints a schedule you can replay.

```rust
#[cfg(test)]
mod shuttle_tests {
    use shuttle::sync::{Arc, Mutex};
    use shuttle::thread;

    #[test]
    fn transfers_preserve_the_total() {
        shuttle::check_random(
            || {
                let accounts = Arc::new(Mutex::new([100_i64, 100]));
                let handles: Vec<_> = (0..3)
                    .map(|i| {
                        let accounts = Arc::clone(&accounts);
                        thread::spawn(move || {
                            let mut a = accounts.lock().unwrap(); // one lock per invariant
                            let (from, to) = if i % 2 == 0 { (0, 1) } else { (1, 0) };
                            a[from] -= 10;
                            a[to] += 10;
                        })
                    })
                    .collect();
                for h in handles {
                    h.join().unwrap();
                }
                assert_eq!(accounts.lock().unwrap().iter().sum::<i64>(), 200);
            },
            1_000, // schedules to try
        );
    }
}
```

`shuttle::check_pct(f, iterations, depth)` finds bugs that need a few
well-placed preemptions with fewer iterations. Shuttle's shim pattern is the
same as loom's, under `cfg(shuttle)`.

## 5. Miri

Miri interprets the program and checks every operation. It detects undefined
behavior in `unsafe` code (out-of-bounds access, use-after-free, invalid
values, aliasing violations, uninitialised reads), data races on non-atomic
memory, some weak-memory effects, and leaks. It needs a nightly toolchain, so
ask the user before installing one.

```sh
rustup +nightly component add miri                              # one-time setup
cargo +nightly miri test                                        # whole suite (slow)
cargo +nightly miri test some_module::                          # a subset
MIRIFLAGS="-Zmiri-many-seeds" cargo +nightly miri test concurrent  # many schedules (seeds 0..64)
```

- Miri is 10–100× slower or worse. Shrink the work with
  `let n = if cfg!(miri) { 16 } else { 10_000 };`.
- It can't run most FFI or networking. Mark those tests
  `#[cfg_attr(miri, ignore)]`.
- It only checks the paths that actually execute, so pair it with tests that
  reach the unsafe code's edge cases.

## 6. ThreadSanitizer

TSan instruments a native build and reports data races at runtime. It covers
code loom can't model: whole programs, FFI, and third-party synchronisation.
It is nightly-only:

```sh
RUSTFLAGS="-Zsanitizer=thread" cargo +nightly test -Zbuild-std --target "$(rustc -vV | sed -n 's/^host: //p')"
```

TSan doesn't understand standalone `atomic::fence`, which can cause false
positives. It only sees races that actually happen during the run, so combine
it with stress tests.

## 7. Async tests

With tokio, `#[tokio::test]` runs a single-threaded runtime per test. Paused
time makes timer-heavy logic instant and deterministic (it needs tokio's
`test-util` feature):

```rust
#[cfg(test)]
mod async_tests {
    use std::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn virtual_time_advances_instantly() {
        let start = tokio::time::Instant::now();
        tokio::time::sleep(Duration::from_secs(30)).await; // returns immediately in paused time
        assert!(start.elapsed() >= Duration::from_secs(30));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn finishes_under_real_parallelism() {
        let work = tokio::spawn(async { 2 + 2 });
        let result = tokio::time::timeout(Duration::from_secs(5), work)
            .await
            .expect("timed out: possible deadlock")
            .expect("task panicked");
        assert_eq!(result, 4);
    }
}
```

Wrap any await that could hang in `tokio::time::timeout`. Test cancellation
explicitly: drop a future halfway, for example by losing a `select!` race
against a short timeout, then assert that the state is still consistent.

## 8. Hunting a flaky test

A flaky test is a real bug, in the code or in the test. Reproduce it before
changing anything:

```sh
# Repeat until it fails. Add load (another build, or a high --test-threads) to perturb timing.
for i in $(seq 500); do cargo test -q --lib name_of_test -- --exact || { echo "failed on run $i"; break; }; done
```

Common causes, roughly by frequency:

1. **`sleep` used as synchronisation.** Replace it with a channel, `Barrier`
   or join.
2. **Shared global state between tests**: environment variables, current
   directory, statics, fixed file paths or ports. Isolate with `tempfile` and
   explicit configuration instead of globals.
3. **Order dependence**: one test relies on another running first.
4. **Timing assertions** ("finishes in under 10 ms") on a shared CI machine.
5. **A real race in the code.** Model the suspected protocol in loom or
   shuttle to confirm it, fix the code, and keep the model as a regression
   test.

Retries hide real races that will also happen in production. Don't use them as
the fix.
