# Types and errors

Patterns for APIs that are hard to misuse. Blocks marked `rust` compile as
written, with `clippy::pedantic` enabled. Blocks marked `rust,ignore` are
anti-patterns or fragments.

## Contents

1. [Newtypes with validated constructors](#1-newtypes-with-validated-constructors)
2. [Configuration: named fields in, validated type out](#2-configuration-named-fields-in-validated-type-out)
3. [Enums instead of flags](#3-enums-instead-of-flags)
4. [Error types](#4-error-types)
5. [Panic or Result?](#5-panic-or-result)
6. [Numeric conversions](#6-numeric-conversions)
7. [Naming conventions](#7-naming-conventions)
8. [Which traits to implement](#8-which-traits-to-implement)

## 1. Newtypes with validated constructors

A newtype gives a value a name and a unit, and guarantees its invariant. Code
that receives a `RelativePosition` never has to re-check its range.

```rust
use std::fmt;

/// A position along the string as a fraction of its length, strictly inside (0, 1).
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct RelativePosition(f64);

/// The rejected value, returned by [`RelativePosition::new`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutOfRange(pub f64);

impl fmt::Display for OutOfRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "relative position must be inside (0, 1), got {}", self.0)
    }
}

impl std::error::Error for OutOfRange {}

impl RelativePosition {
    /// # Errors
    /// Returns [`OutOfRange`] unless `0 < x < 1`. NaN is rejected.
    pub fn new(x: f64) -> Result<Self, OutOfRange> {
        // Written so that NaN fails: every comparison with NaN is false.
        // `!(x <= 0.0 || x >= 1.0)` would accept NaN.
        if x > 0.0 && x < 1.0 { Ok(Self(x)) } else { Err(OutOfRange(x)) }
    }

    #[must_use]
    pub fn get(self) -> f64 {
        self.0
    }
}

impl TryFrom<f64> for RelativePosition {
    type Error = OutOfRange;
    fn try_from(x: f64) -> Result<Self, Self::Error> {
        Self::new(x)
    }
}
```

## 2. Configuration: named fields in, validated type out

Constructors with many positional `f64` parameters invite swapped arguments.
Instead, take a plain struct with named, unit-suffixed fields, and convert it
into a validated type with private fields. Do numerical validation, such as
stability conditions, here, so the solver can trust its inputs.

```rust
use std::fmt;

/// User-facing description: plain data, easy to build in code or deserialize.
#[derive(Debug, Clone, PartialEq)]
pub struct StringSpec {
    pub length_m: f64,
    pub wave_speed_m_s: f64,
    pub damping_per_s: f64,
    pub points: usize,
}

/// Validated parameters. The fields are private, so every value satisfies the invariants.
#[derive(Debug, Clone, PartialEq)]
pub struct StringParams {
    spec: StringSpec,
    dx_m: f64,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ParamError {
    NotPositive { name: &'static str, value: f64 },
    NegativeDamping(f64),
    TooFewPoints(usize),
    Unstable { courant: f64 },
}

impl fmt::Display for ParamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotPositive { name, value } => write!(f, "{name} must be finite and positive, got {value}"),
            Self::NegativeDamping(d) => write!(f, "damping must be finite and non-negative, got {d}"),
            Self::TooFewPoints(n) => write!(f, "need at least 3 grid points, got {n}"),
            Self::Unstable { courant } => write!(f, "time step is unstable: Courant number {courant} > 1"),
        }
    }
}

impl std::error::Error for ParamError {}

fn positive(name: &'static str, value: f64) -> Result<f64, ParamError> {
    if value.is_finite() && value > 0.0 { Ok(value) } else { Err(ParamError::NotPositive { name, value }) }
}

impl TryFrom<StringSpec> for StringParams {
    type Error = ParamError;

    fn try_from(spec: StringSpec) -> Result<Self, ParamError> {
        let length = positive("length_m", spec.length_m)?;
        positive("wave_speed_m_s", spec.wave_speed_m_s)?;
        if !(spec.damping_per_s.is_finite() && spec.damping_per_s >= 0.0) {
            return Err(ParamError::NegativeDamping(spec.damping_per_s));
        }
        if spec.points < 3 {
            return Err(ParamError::TooFewPoints(spec.points));
        }
        #[expect(clippy::cast_precision_loss, reason = "grid sizes are far below 2^52")]
        let intervals = (spec.points - 1) as f64;
        Ok(Self { dx_m: length / intervals, spec })
    }
}

impl StringParams {
    /// Checks the CFL condition `c * dt / dx <= 1` that the explicit scheme needs to be stable.
    ///
    /// # Errors
    /// Returns [`ParamError::Unstable`] if `dt_s` is too large for this grid,
    /// or [`ParamError::NotPositive`] if it is not a positive number.
    pub fn courant_number(&self, dt_s: f64) -> Result<f64, ParamError> {
        let courant = self.spec.wave_speed_m_s * positive("dt_s", dt_s)? / self.dx_m;
        if courant <= 1.0 { Ok(courant) } else { Err(ParamError::Unstable { courant }) }
    }
}
```

When there are many optional parameters with defaults, implement `Default` on
the spec struct so callers write
`StringSpec { points: 200, ..StringSpec::default() }`. Use a builder only when
construction has real steps or ordering constraints, and make its `build()`
return `Result` if any field needs validation.

## 3. Enums instead of flags

```rust,ignore
render(&samples, true, false); // what do true and false mean? Which combinations are valid?
```

```rust
/// What physical quantity the transducer reads from the string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pickup {
    Displacement,
    Velocity,
    Acceleration,
}

/// Each variant carries exactly the data it needs; invalid combinations can't be built.
#[derive(Debug, Clone, PartialEq)]
pub enum Excitation {
    Pluck { position: f64, amplitude: f64 },
    Strike { position: f64, velocity: f64, width: f64 },
}
```

Prefer an exhaustive `match` with no `_ =>` arm on your own enums. Adding a
variant then flags every place that needs a decision.

## 4. Error types

- **Scope errors to a domain.** One error enum per module or operation family.
  Avoid a single crate-wide enum that every function returns, because callers
  can't tell which variants are actually possible.
- **Carry data the caller can act on**: which parameter, which value, which
  path. Don't pre-format it into a string.
- **Display messages** are lowercase, have no trailing period, and don't repeat
  the message of the `source()` error. Reporters print the whole chain.
- **Expose underlying errors through `source()`.** Add `From` impls for `?`
  only when the conversion is unambiguous. Use `map_err` when the same
  underlying error type can mean different things.
- **At the binary edge**, `main` can return `Result<(), Box<dyn Error>>` (or
  `anyhow::Result` if the project uses it) and add context as it propagates.

Hand-written, std only:

```rust
use std::{error::Error, fmt, io, path::PathBuf};

#[derive(Debug)]
#[non_exhaustive]
pub enum OutputError {
    Create { path: PathBuf, source: io::Error },
    EmptySignal,
}

impl fmt::Display for OutputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Create { path, .. } => write!(f, "cannot create output file {}", path.display()),
            Self::EmptySignal => f.write_str("signal is empty; nothing to write"),
        }
    }
}

impl Error for OutputError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Create { source, .. } => Some(source),
            Self::EmptySignal => None,
        }
    }
}
```

The same type with `thiserror`, if the project depends on it:

```rust
use std::{io, path::PathBuf};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OutputError {
    #[error("cannot create output file {}", .path.display())]
    Create { path: PathBuf, #[source] source: io::Error },
    #[error("signal is empty; nothing to write")]
    EmptySignal,
}
```

## 5. Panic or Result?

| Situation | Use |
|---|---|
| Invalid input from a user, file or configuration | `Result` |
| I/O, OS or other external failure | `Result` |
| A broken internal invariant, meaning a bug in this crate | panic: `assert!`, or `expect("<invariant>")` |
| Invariant checks that are too expensive for release hot loops | `debug_assert!` |
| Indexing with indices derived from validated sizes | plain indexing is fine; state the invariant once |
| Tests | `unwrap` and `expect` freely |

A panic message, or the text of an `expect`, should state the invariant that
was violated: `expect("grid has at least 3 points, enforced by StringParams")`.
"failed" or "unwrap failed" tells the reader nothing.

## 6. Numeric conversions

- Lossless conversions use `From`: `f64::from(x_i32)`, `u64::from(x_u32)`,
  `usize::from(x_u16)`.
- Fallible integer conversions use `TryFrom`:
  `u32::try_from(len).map_err(|_| Error::TooLong(len))?`.
- `as` is acceptable only when the behavior is intended. Float-to-integer `as`
  saturates and maps NaN to 0. Integer `as` truncates. State the reason with
  `#[expect(clippy::cast_…, reason = "…")]`, and keep the cast in one small
  helper rather than scattering it.
- Decide overflow behavior for integers in hot or untrusted paths: `checked_*`
  (an error), `saturating_*` (clamp), `wrapping_*` (intended modular
  arithmetic, as in ring-buffer indices).

```rust
/// Converts a sample in [-1, 1] to 16-bit PCM. Out-of-range input is clamped
/// and NaN becomes silence, so bad simulation output can never wrap into loud noise.
#[expect(clippy::cast_possible_truncation, reason = "clamped to [-1, 1], so the product fits in i16")]
#[must_use]
pub fn to_pcm16(x: f64) -> i16 {
    let x = if x.is_nan() { 0.0 } else { x.clamp(-1.0, 1.0) };
    (x * f64::from(i16::MAX)).round() as i16
}
```

## 7. Naming conventions

Follow the Rust API Guidelines (C-CASE, C-CONV, C-GETTER, C-ITER):

| Pattern | Meaning | Example |
|---|---|---|
| `as_x(&self) -> &X` | free, borrowed view | `as_slice` |
| `to_x(&self) -> X` | conversion that may be expensive | `to_vec`, `to_pcm16` |
| `into_x(self) -> X` | consumes `self` | `into_inner` |
| `x(&self)`, `x_mut(&mut self)` | getters, no `get_` prefix | `len`, `state_mut` |
| `iter`, `iter_mut`, `into_iter` | iterators | |
| `new`, `with_capacity`, `from_x` | constructors; `new` may return `Result` | |
| `try_x` | fallible variant of `x` | `try_reserve` |

- Acronyms are written as words in type names: `Fdtd`, `WavWriter`, not
  `FDTD`, `WAVWriter`.
- When units aren't encoded in a type, put them in the name: `length_m`,
  `sample_rate_hz`, `dt_s`, `damping_per_s`.
- Implement std conversion traits (`From`, `TryFrom`, `FromStr`, `Display`)
  rather than ad-hoc methods with the same meaning.

## 8. Which traits to implement

- `Debug` on every type, public or not. It costs nothing and is essential when
  debugging. Redact secrets if there are any.
- `Clone` when copies make sense. `Copy` for small plain values such as
  newtypes over numbers and fieldless enums.
- `PartialEq` for values that are compared. Floats prevent `Eq`, `Ord` and
  `Hash`, so don't work around that with wrappers unless you have defined
  NaN semantics.
- `Default` only when there is an obviously correct default. A default that is
  physically meaningless is worse than none.
- `Display` for types that users or log messages show. Every error type needs
  one.
- `Send` and `Sync` are automatic. Keep them, and assert them in tests for
  types meant to cross threads (see concurrency.md, section 10).
