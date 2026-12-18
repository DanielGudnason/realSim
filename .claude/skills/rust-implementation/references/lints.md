# Lint baseline

A recommended starting configuration. Propose it to the user rather than
adding it silently: on an existing crate it can surface many warnings, and
adopting it is a project decision.

## Cargo.toml

For a single crate, add this to `Cargo.toml`. For a workspace, put it under
`[workspace.lints.rust]` and `[workspace.lints.clippy]`, and add
`[lints] workspace = true` to each member.

```toml
[lints.rust]
unsafe_code = "forbid"                   # change to "deny" plus a scoped #[expect] if a module truly needs unsafe
missing_debug_implementations = "warn"
unreachable_pub = "warn"                 # nudges toward pub(crate) for items outside the public API
unused_lifetimes = "warn"
redundant_lifetimes = "warn"
trivial_numeric_casts = "warn"
rust_2018_idioms = { level = "warn", priority = -1 }

[lints.clippy]
# Groups at priority -1, so the individual entries below override them.
pedantic = { level = "warn", priority = -1 }

# Pedantic lints that fight numerical code. Physics uses u, c, x, t, n, dx, dt.
many_single_char_names = "allow"
similar_names = "allow"
must_use_candidate = "allow"             # too noisy; add #[must_use] by judgement instead

# Concurrency (nursery lints, enabled one by one).
significant_drop_in_scrutinee = "warn"   # guard held through a match / if let / while let body
significant_drop_tightening = "warn"     # guards held longer than needed

# Unsafe hygiene (restriction lints).
undocumented_unsafe_blocks = "warn"
unnecessary_safety_comment = "warn"
multiple_unsafe_ops_per_block = "warn"

# Suppression hygiene: push toward #[expect(..., reason = "...")].
allow_attributes = "warn"
allow_attributes_without_reason = "warn"

# Make costs and debugging leftovers visible.
clone_on_ref_ptr = "warn"                # write Arc::clone(&x), so refcount bumps read differently from deep copies
mutex_atomic = "warn"                    # Mutex<bool> and similar should be atomics
unwrap_used = "warn"                     # prefer expect("invariant") or ?, outside tests
dbg_macro = "warn"
todo = "warn"
```

If the crate uses async, add `future_not_send = "warn"` (nursery). Library
crates can also add `print_stdout = "warn"` and `print_stderr = "warn"`, since
libraries should report through return values or a logging facade.

## clippy.toml

```toml
# Tests may unwrap, expect, dbg and print freely. This covers unit and integration tests.
allow-unwrap-in-tests = true
allow-expect-in-tests = true
allow-dbg-in-tests = true
allow-print-in-tests = true
```

## Already on by default

These lints need no configuration, but know them, because they catch
concurrency bugs:

- Clippy: `await_holding_lock`, `await_holding_refcell_ref`,
  `arc_with_non_send_sync`, `missing_const_for_thread_local`.
- rustc: `let_underscore_lock` (`let _ = m.lock()` releases immediately), and
  `static_mut_refs`, which denies references to `static mut` in edition 2024.

The pedantic group also brings `float_cmp` (exact float equality),
`cast_possible_truncation`, `cast_sign_loss` and `cast_precision_loss`. These
are valuable in numerical and audio code, where silent casts cause real bugs.

## Suppressing a lint

```rust,ignore
#[expect(clippy::cast_precision_loss, reason = "grid sizes are far below 2^52")]
let intervals = (points - 1) as f64;
```

- Put it at the narrowest scope: a statement, expression or function, never
  the whole crate.
- Use `expect`, not `allow`. It warns when the code no longer triggers the
  lint, so stale suppressions don't pile up. It works even for lints whose
  group isn't enabled.
- The `reason` should say why this case is fine, not just repeat the lint name.

## Adopting on an existing crate

1. Add the config and run `cargo clippy --all-targets`.
2. Try `cargo clippy --fix --allow-dirty` for the mechanical lints, then review
   the diff.
3. Fix the rest by hand. If the count is large, temporarily set the noisiest
   lint to `"allow"` with a comment, and remove it in a follow-up.
4. Gate on `-D warnings`, which the quality-gate script does.
