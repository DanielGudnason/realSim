# Concurrency patterns

Patterns for writing concurrent Rust that is correct by construction. Blocks
marked `rust` compile as written. Blocks marked `rust,ignore` show what
**not** to do, or are fragments.

## Contents

1. [Decision guide](#1-decision-guide)
2. [Scoped threads over disjoint data](#2-scoped-threads-over-disjoint-data)
3. [Long-lived worker with bounded queue and clean shutdown](#3-long-lived-worker-with-bounded-queue-and-clean-shutdown)
4. [Lock scoping](#4-lock-scoping)
5. [Atomics](#5-atomics)
6. [Read-mostly shared configuration](#6-read-mostly-shared-configuration)
7. [Real-time audio threads](#7-real-time-audio-threads)
8. [Deterministic data parallelism with rayon](#8-deterministic-data-parallelism-with-rayon)
9. [Async pitfalls](#9-async-pitfalls)
10. [Send, Sync and unsafe impls](#10-send-sync-and-unsafe-impls)

## 1. Decision guide

| Situation | Use | Avoid |
|---|---|---|
| Split an array computation across cores, finishing within the call | `thread::scope` with `chunks_mut`, or rayon `par_chunks_mut` | `Arc<Mutex<Vec<_>>>`, locking per element |
| Background worker (file writing, encoding) | thread that owns the resource, fed by a bounded `mpsc::sync_channel` | a shared `Mutex<VecDeque>` polled in a loop |
| Many readers, rare whole-value updates | `Mutex<Arc<T>>` snapshot (or `ArcSwap`) | `RwLock` held for the length of a long read |
| Stop or pause flag | `AtomicBool` with Release store / Acquire load | `Mutex<bool>`, `static mut` |
| Statistics counter | `AtomicU64::fetch_add(_, Relaxed)` | `load` then `store` |
| Parameter changes into an audio callback | atomic holding f32 bits, or an SPSC ring buffer of commands | any lock in the callback |
| Two values that must stay consistent | one `Mutex` around a struct holding both | two atomics or two mutexes |
| Waiting for a condition | channel, `Barrier`, `OnceLock::wait`, `Condvar` in a loop | spinning, `sleep` polling |

## 2. Scoped threads over disjoint data

`std::thread::scope` lets threads borrow from the caller's stack. All threads
are joined when the scope ends, and a panic in any of them propagates to the
caller. No `Arc` and no `'static` bounds are needed.

```rust
use std::thread;

/// Applies `f` to every element in parallel on up to `threads` OS threads.
pub fn par_map_in_place(data: &mut [f64], threads: usize, f: impl Fn(f64) -> f64 + Sync) {
    let chunk = data.len().div_ceil(threads.max(1)).max(1);
    thread::scope(|s| {
        for part in data.chunks_mut(chunk) {
            let f = &f;
            s.spawn(move || part.iter_mut().for_each(|x| *x = f(*x)));
        }
    }); // every thread is joined here
}
```

Stencil updates read their neighbours. With double buffering, the parallel
update is race-free without locks. The previous and current states are shared
read-only (`&[f64]`), and each thread writes a disjoint chunk of the next state
(`&mut [f64]`). The example uses an undamped wave stencil:

```rust
use std::thread;

/// One explicit time step of a 1-D wave stencil with fixed ends,
/// parallelised over chunks of the output buffer.
pub fn step_parallel(prev: &[f64], curr: &[f64], next: &mut [f64], courant_sq: f64, threads: usize) {
    let n = curr.len();
    assert!(n >= 2 && prev.len() == n && next.len() == n, "buffers must share a length >= 2");
    let chunk = n.div_ceil(threads.max(1)).max(1);
    thread::scope(|s| {
        for (c, out) in next.chunks_mut(chunk).enumerate() {
            s.spawn(move || {
                let start = c * chunk;
                for (k, slot) in out.iter_mut().enumerate() {
                    let i = start + k;
                    *slot = if i == 0 || i == n - 1 {
                        0.0
                    } else {
                        2.0 * curr[i] - prev[i] + courant_sq * (curr[i + 1] - 2.0 * curr[i] + curr[i - 1])
                    };
                }
            });
        }
    });
}
```

Spawning OS threads costs tens of microseconds. If you take many small steps,
use a persistent pool (rayon) or parallelise across independent simulations
instead, and measure first. For small grids the sequential loop is usually
faster.

## 3. Long-lived worker with bounded queue and clean shutdown

One thread owns the resource and everyone else sends it messages. The bounded
queue applies backpressure. Dropping the sender is the shutdown signal, and the
handle is always joined.

```rust
use std::io::{self, Write};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};

/// Owns a background thread that writes blocks of samples to a sink.
#[derive(Debug)]
pub struct BlockWriter {
    tx: Option<SyncSender<Vec<f32>>>,
    handle: Option<JoinHandle<io::Result<u64>>>,
}

impl BlockWriter {
    /// Starts the writer thread.
    ///
    /// # Errors
    /// Returns an error if the OS refuses to create the thread.
    pub fn spawn(mut sink: impl Write + Send + 'static) -> io::Result<Self> {
        // Eight blocks absorb scheduling jitter. When the queue is full, `send`
        // blocks the producer (backpressure) instead of growing memory.
        let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(8);
        let handle = thread::Builder::new().name("block-writer".into()).spawn(move || {
            let mut written = 0u64;
            for block in rx {
                // The loop ends once every sender has been dropped.
                for sample in &block {
                    sink.write_all(&sample.to_le_bytes())?;
                }
                written += block.len() as u64;
            }
            sink.flush()?;
            Ok(written)
        })?;
        Ok(Self { tx: Some(tx), handle: Some(handle) })
    }

    /// Queues a block, blocking while the queue is full.
    ///
    /// # Errors
    /// Hands the block back if the worker has stopped, for example after an I/O error.
    pub fn send(&self, block: Vec<f32>) -> Result<(), Vec<f32>> {
        let tx = self.tx.as_ref().expect("sender is only taken during shutdown");
        tx.send(block).map_err(|e| e.0)
    }

    /// Closes the queue, waits for the worker to drain it, and returns the sample count.
    ///
    /// # Errors
    /// Returns the worker's I/O error, if any.
    pub fn finish(mut self) -> io::Result<u64> {
        match self.shutdown() {
            Some(Ok(result)) => result,
            // The worker panicked, which is a bug. Re-raise it on the caller's thread.
            Some(Err(panic)) => std::panic::resume_unwind(panic),
            None => Ok(0),
        }
    }

    fn shutdown(&mut self) -> Option<thread::Result<io::Result<u64>>> {
        drop(self.tx.take()); // disconnect: the worker drains the queue, then exits
        self.handle.take().map(JoinHandle::join)
    }
}

impl Drop for BlockWriter {
    fn drop(&mut self) {
        // Drop can't return errors, and re-panicking here could abort the
        // process. Callers who need the result use `finish`.
        let _ = self.shutdown();
    }
}
```

## 4. Lock scoping

**A guard in a scrutinee lives through the body.** This applies to the whole
`match`, the whole `if let` block and every `while let` iteration. Edition
2024 only releases it early for `if let`'s `else` branch.

```rust,ignore
// DEADLOCK: the guard from the scrutinee is still held inside the arms.
match state.lock().unwrap().pending.pop() {
    Some(job) => run(job),
    None => state.lock().unwrap().idle = true,
}

// SERIALISED: the queue stays locked while every job runs, so producers block.
// It deadlocks if run() pushes to the queue.
while let Some(job) = queue.lock().unwrap().pop() {
    run(job);
}

// FIXED: let-else drops the guard at the semicolon.
loop {
    let Some(job) = queue.lock().unwrap().pop() else { break };
    run(job);
}
```

```rust
use std::sync::Mutex;

#[derive(Debug, Default)]
pub struct Queue {
    pending: Vec<u32>,
    idle: bool,
}

pub fn next_job(state: &Mutex<Queue>) -> Option<u32> {
    let job = state.lock().unwrap().pending.pop(); // guard dropped at the end of this statement
    if job.is_none() {
        state.lock().unwrap().idle = true;
    }
    job
}
```

**Compute outside the lock, and deallocate outside it too.** `*guard = new`
drops the old value while the lock is held, so a large drop blocks every other
thread for its duration.

```rust
use std::sync::Mutex;

pub fn publish_spectrum(shared: &Mutex<Vec<f64>>, samples: &[f64]) {
    let spectrum: Vec<f64> = samples.iter().map(|x| x * x).collect(); // slow part, no lock held
    let old = std::mem::replace(&mut *shared.lock().unwrap(), spectrum); // lock held only for the swap
    drop(old); // the old buffer is freed after the lock is released
}
```

**Never call out while holding a lock.** A callback might take the same lock
(deadlock) or be slow (it stalls everyone else).

```rust,ignore
// BAD: notify() runs under the lock.
for l in listeners.lock().unwrap().iter() { l.notify(); }

// GOOD: take a cheap snapshot, release the lock, then call out.
let snapshot: Vec<Arc<dyn Listener>> = listeners.lock().unwrap().clone();
for l in &snapshot { l.notify(); }
```

**Use one lock per invariant.** If `data` and `len` must agree, two
synchronisation primitives let another thread observe one updated and not the
other.

```rust,ignore
// BAD
struct Buffers { data: Mutex<Vec<f32>>, len: AtomicUsize }
// GOOD
struct Buffers { inner: Mutex<Inner> }
struct Inner { data: Vec<f32>, len: usize }
```

If code really must take several locks, define one global order (for example,
"always `graph` before `cache`"), write it in the type's docs, and follow it on
every path.

**Poisoning.** If a thread panics while it holds a `std::sync::Mutex`, the
mutex becomes poisoned. `lock().unwrap()` then re-raises that panic in the next
thread to lock it. That is the right default, because the data may be halfway
through an update. Recover with `PoisonError::into_inner` (or
`Mutex::clear_poison`) only when you can re-establish the invariant.

**`let _ = m.lock();` takes the lock and releases it immediately.** rustc
denies this pattern for std locks by default. To hold a lock for a scope, bind
it: `let _guard = m.lock().unwrap();`.

**Holding a lock while calling into rayon can deadlock.** A pool thread that
steals work needing the same lock blocks forever. Release the lock before
calling `par_iter` or `join`.

## 5. Atomics

An ordering is a claim about which writes become visible to which threads.
Write each one down as such a claim.

**Flags and counters:**

```rust
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;

pub fn run_until_stopped(stop: Arc<AtomicBool>, processed: Arc<AtomicU64>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        // Acquire pairs with the Release store that sets `stop`. It costs little,
        // and keeps the pattern correct if data is later published before stopping.
        while !stop.load(Ordering::Acquire) {
            // ... one unit of work ...
            processed.fetch_add(1, Ordering::Relaxed); // statistics only; nothing depends on it
        }
    })
}
```

**Publishing data: Release on the store, Acquire on the load.** Everything
written before the Release store is visible after an Acquire load that reads
the stored value. In real code, prefer `OnceLock` for one-time publication and
a channel otherwise. The example only shows the ordering rule.

```rust
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Debug, Default)]
pub struct Published {
    value: AtomicU64,
    ready: AtomicBool,
}

impl Published {
    pub fn publish(&self, v: u64) {
        self.value.store(v, Ordering::Relaxed);
        self.ready.store(true, Ordering::Release); // makes the store above visible to Acquire readers
    }

    pub fn get(&self) -> Option<u64> {
        // With Relaxed here, a reader could see `ready == true` and still read a stale value.
        self.ready.load(Ordering::Acquire).then(|| self.value.load(Ordering::Relaxed))
    }
}
```

**A float parameter shared lock-free**, for example a gain written by a control
thread and read by the audio thread:

```rust
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Debug)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    // Relaxed is enough: the value is self-contained and publishes no other memory.
    pub fn load(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
    pub fn store(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }
}
```

If several parameters must change together, as filter coefficients do, a
reader can see separate atomics half-updated. Send them as one message through
a ring buffer instead (section 7).

**A read-modify-write is one operation.** `load` followed by `store` loses
updates when two threads interleave.

```rust
use std::sync::atomic::{AtomicUsize, Ordering};

/// Reserves `n` slots if capacity allows and returns the index of the first one.
pub fn try_reserve(next: &AtomicUsize, n: usize, capacity: usize) -> Option<usize> {
    next.try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
        cur.checked_add(n).filter(|&end| end <= capacity)
    })
    .ok()
}
```

`update` and `try_update` were stabilised in Rust 1.95. `fetch_update` is the
older name for `try_update` and is deprecated from 1.99. On older toolchains,
use `fetch_update` or a `compare_exchange_weak` loop.

## 6. Read-mostly shared configuration

Readers take a cheap `Arc` snapshot and work without holding any lock. Writers
replace the whole value, so a reader never sees a half-updated configuration.

```rust
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub gain: f32,
    pub pickup_position: f64,
}

#[derive(Debug)]
pub struct SharedConfig(Mutex<Arc<Config>>);

impl SharedConfig {
    pub fn new(config: Config) -> Self {
        Self(Mutex::new(Arc::new(config)))
    }
    pub fn snapshot(&self) -> Arc<Config> {
        Arc::clone(&self.0.lock().unwrap()) // lock held only for a refcount increment
    }
    pub fn replace(&self, config: Config) {
        let old = std::mem::replace(&mut *self.0.lock().unwrap(), Arc::new(config));
        drop(old);
    }
}
```

Don't use this on a real-time thread, because it takes a lock. If contention
shows up in profiles, the `arc-swap` crate gives lock-free reads with the same
shape.

## 7. Real-time audio threads

An audio callback has a hard deadline: the buffer period, typically 1–10 ms.
Missing it once is an audible glitch. Treat everything that can take an
unbounded time as forbidden in the callback:

- **No allocation or deallocation.** That includes `Vec::push` past capacity,
  `Box::new`, `String` formatting, and dropping the last `Arc` to a large value.
- **No locks.** That includes the locks hidden inside `println!`, most logging
  macros, and some allocators.
- **No blocking syscalls or I/O.**
- **No unbounded loops.** Process at most what is already queued.

Allocate everything during setup. Talk to the callback through a preallocated
single-producer single-consumer ring buffer of plain-data commands (`rtrb`
here), plus atomics for independent scalar parameters:

```rust
use rtrb::{Consumer, Producer, RingBuffer};

/// Control-thread to audio-thread messages. They are `Copy`, so sending never allocates.
#[derive(Debug, Clone, Copy)]
pub enum Command {
    SetGain(f32),
    Pluck { position: f32, amplitude: f32 },
}

pub fn command_queue(capacity: usize) -> (Producer<Command>, Consumer<Command>) {
    RingBuffer::new(capacity)
}

#[derive(Debug)]
pub struct AudioState {
    commands: Consumer<Command>,
    gain: f32,
    scratch: Vec<f32>,
}

impl AudioState {
    /// Allocates everything up front, on the control thread.
    pub fn new(commands: Consumer<Command>, max_block: usize) -> Self {
        Self { commands, gain: 1.0, scratch: vec![0.0; max_block] }
    }

    /// Called from the audio callback: no allocation, locks, I/O or unbounded loops.
    pub fn process(&mut self, out: &mut [f32]) {
        // Handle only what is queued now. A producer that keeps pushing can't
        // keep this loop running forever.
        for _ in 0..self.commands.slots() {
            match self.commands.pop() {
                Ok(Command::SetGain(g)) => self.gain = g,
                Ok(Command::Pluck { .. }) => { /* write into preallocated model state */ }
                Err(_) => break,
            }
        }
        let n = out.len().min(self.scratch.len());
        // ... render n samples into self.scratch ...
        for (o, s) in out[..n].iter_mut().zip(&self.scratch[..n]) {
            *o = s * self.gain;
        }
        out[n..].fill(0.0); // never leave garbage if the host asks for more than planned
    }
}
```

On the control side, `producer.push(cmd)` returns `Err` when the queue is full.
Handle that on the control thread by dropping, coalescing or retrying later.
Never make the audio thread wait. To free a large object that the audio thread
owns, send it back through a second ring buffer and drop it on a non-real-time
thread.

## 8. Deterministic data parallelism with rayon

Float addition is not associative. `par_iter().sum()` combines partial sums in
an order that depends on work stealing, so the last bits of the result vary
between runs and thread counts. That is fine for display, but not for
reproducible simulations or golden-file tests. Make the chunk boundaries and
the combining order fixed:

```rust
use rayon::prelude::*;

/// Sum of squares that does not depend on thread count or scheduling.
pub fn energy(u: &[f64]) -> f64 {
    // A fixed chunk size keeps chunk boundaries independent of the thread count.
    const CHUNK: usize = 4096;
    let partials: Vec<f64> = u
        .par_chunks(CHUNK)
        .map(|c| c.iter().map(|x| x * x).sum::<f64>())
        .collect(); // collect preserves chunk order
    partials.iter().sum() // combined sequentially, in index order
}
```

Other rayon rules:
- Don't block inside rayon tasks (I/O, `recv`, sleeping). Doing so ties up a
  pool thread.
- Don't hold a lock across `par_iter` or `rayon::join` (section 4).
- Use `par_chunks_mut` or `par_iter_mut` for disjoint writes. Parallel code
  needing a `Mutex` per element usually means the data should be split instead.

## 9. Async pitfalls

Async is for waiting on many I/O operations concurrently. CPU-bound simulation
belongs on threads or rayon. When async is in play:

- **Never block the executor.** `std::thread::sleep`, blocking file or network
  I/O, `Receiver::recv` from std, and long CPU loops all stall every task on
  that worker thread. Use the async equivalent, `spawn_blocking`, or rayon plus
  a oneshot channel. Long CPU work that must stay in async needs periodic
  `yield_now().await` points.
- **Never hold a guard across `.await`.** Clippy's `await_holding_lock` is on
  by default. Scope the guard so it is dropped before the await. Use
  `tokio::sync::Mutex` only when the lock really must be held across an await;
  otherwise `std::sync::Mutex` is faster and fine.
- **`select!` drops the futures in the branches that lose.** Those futures must
  be cancellation-safe. For example, `mpsc::Receiver::recv` is cancellation-safe,
  while `read_exact`, `write_all` and waiting on a lock are not and can lose
  partial progress. Create long-lived futures once, outside the loop, and
  select on `&mut fut`.
- **Spawned futures must be `Send`.** Holding an `Rc`, a `RefCell` borrow or a
  std `MutexGuard` across an await makes the future `!Send`. Clippy's
  `future_not_send` (nursery) flags public async functions with this problem.
- **Never call `block_on` from inside an async context.** It panics or
  deadlocks the runtime.

## 10. Send, Sync and unsafe impls

- `Rc`, `RefCell`, `Cell` and raw pointers make a type `!Send` or `!Sync`.
  When the compiler refuses to move such a type across threads, it has found a
  potential data race. Switch to the thread-safe equivalent (`Arc`, `Mutex`,
  atomics) or restructure so the value stays on one thread.
- `unsafe impl Send` or `unsafe impl Sync` is only for types whose thread
  safety the compiler can't see, such as an FFI handle that is documented as
  thread-safe. The `// SAFETY:` comment must cite that guarantee. Test the type
  under Miri, or under ThreadSanitizer for FFI.
- When a type is meant to cross threads, lock that in with a compile-time
  assertion, so a later field change that breaks it fails the build instead of
  failing at some distant call site:

```rust
#[derive(Debug, Default)]
pub struct Simulation {
    pub state: Vec<f64>,
}

// Fails to compile if a future change makes `Simulation` non-Send or non-Sync.
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Simulation>();
};
```
