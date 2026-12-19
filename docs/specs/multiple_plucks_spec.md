# RealSim 002 - Multiple Plucks

| Implementation status | Spec created | Implementation first committed |
| --- | --- | --- |
| Implemented | 2026-12-15 | 2026-12-18 |

This spec follows RealSim 001, "The Damped Plucked String" (`docs/specs/simple_harmonic_pluck_spec.md`). Everything
in RealSim 001 still applies unless this document says otherwise.

RealSim 001 plucked the string a single time, at the start of the simulation. The goal of this spec is to
pluck the same string several times during one simulation, so that we can hear notes ring into each other and
hear how a new pluck interacts with a string that is already vibrating.

## Scope

In scope:

- Any number of plucks during one simulation, including none.
- Each pluck has its own time, amplitude and position.
- A pluck adds to the string's existing motion without changing the string's velocity.
- The same physical model, transducers and output as RealSim 001.

Out of scope:

- Excitations that introduce velocity, such as strikes or bowing.
- Excitations that act over a period of time, such as a finger or plectrum pushing the string before release.
- Configuring plucks from the command line or a configuration file. The configuration is still edited in code.
- The remaining future extensions listed in RealSim 001: multidimensional models, frequency-dependent damping,
  real-time playback, MIDI input, and parallel or GPU processing.

## Software Architecture

The module boundaries from RealSim 001 are unchanged. The new behaviour follows the split that RealSim 001 asked
for:

- The excitation remains time-agnostic. It describes *how* a pluck displaces the string: a triangular profile
  evaluated on the physical model's spatial grid.
- The simulation decides *when* each pluck happens. It owns the pluck schedule.
- The physical model accepts an excitation profile at any timestep and applies it without changing the
  velocity.

Every pluck's excitation profile is computed once, when the simulation is constructed. Applying a pluck during
the simulation therefore never allocates, which keeps the simulation loop suitable for real-time use later.

## The Pluck Schedule

A simulation has a list of plucks. Pluck k is described by:

| Parameter | Description | Unit | Constraint |
|---|---|---|---|
| t_k | Pluck time, measured from the start of the simulation | s | Finite, t_k >= 0 |
| A_k | Pluck amplitude | m | Finite |
| p_k | Pluck position | m | 0 < p_k < L |

Each pluck uses the triangular excitation profile from RealSim 001 with its own amplitude and position:

$$
I_{k,i} = I_k(x_i)
$$

A pluck is applied at the timestep nearest to its time:

$$
n_k = \operatorname{round}(t_k \cdot f_s)
$$

The pluck must happen before the end of the simulation:

$$
0 \leq n_k < N_t
$$

The following rules apply to the list of plucks:

- The plucks may be listed in any order. The simulation sorts them by timestep.
- Plucks at the same timestep add up. They are added in the order in which they are listed, so the result is
  deterministic.
- An empty list is valid and leaves the string at rest. Every recording is then silent.

A pluck's displacement is part of the audio sample at its own timestep n_k. Sample n of every recording
corresponds to the time n/fs.

## Applying an Excitation at a Later Timestep

RealSim 001 notes that excitation is additive and must preserve the existing velocity, and that simply adding
displacement to the current displacement field would introduce an unintended velocity. This section defines how
an excitation is applied at any timestep.

### Excitation at Timestep Zero

At timestep zero, the excitation is applied exactly as in RealSim 001. The profile is added to the initial
displacement field, and the first timestep is calculated with the zero-velocity formula:

$$
u_i^0 \leftarrow u_i^0 + I_i
$$

### Excitation at Timestep n > 0

At a later timestep n, the string already has a current displacement field u^n and a previous displacement field
u^(n-1). The excitation is applied to both:

$$
u_i^n \leftarrow u_i^n + I_i
\qquad i \in \{0,\ldots,N_x-1\}
$$

$$
u_i^{n-1} \leftarrow u_i^{n-1} + I_i + \frac{C^2}{2}(I_{i+1}-2I_i+I_{i-1})
\qquad i \in \{1,\ldots,N_x-2\}
$$

The endpoints of u^(n-1) are not changed. The excitation profile is zero at both endpoints, so the boundary
conditions continue to hold.

### Why This Preserves the Velocity

The update equation is linear. A pluck applied at timestep n should therefore behave exactly like the sum of two
motions: the string's existing motion, and a fresh pluck that starts from rest at timestep n.

A fresh pluck started at timestep zero has the initial displacement I and zero velocity. The zero velocity is
represented by a ghost displacement field one timestep before the start, chosen so that the central-difference
velocity vanishes:

$$
u^{-1} = u^1
$$

Substituting this ghost field into the general update equation gives:

$$
(1+D)\,u_i^1 = 2I_i - (1-D)\,u_i^1 + C^2(I_{i+1}-2I_i+I_{i-1})
$$

$$
u_i^1 = I_i + \frac{C^2}{2}(I_{i+1}-2I_i+I_{i-1})
$$

The damping terms cancel. This is the first-timestep formula from RealSim 001, which shows that the ghost field
is consistent with it.

Applying a pluck at timestep n adds the fresh pluck's displacement field, I, to u^n, and its ghost field, u^1, to
u^(n-1). From then on, the update equation produces the existing motion plus the fresh pluck's motion, delayed by
n timesteps.

The transducers measure velocity with the central difference:

$$
v_i^n = \frac{u_i^{n+1} - u_i^{n-1}}{2\Delta t}
$$

The fresh pluck contributes u^1 to u^(n+1) and the same u^1 to u^(n-1), so its contribution to the velocity at
timestep n is exactly zero. The velocity at the moment of the pluck is unchanged.

The two simpler alternatives are both wrong:

- Adding I to u^n only adds roughly I/Δt to the velocity, which is the unintended velocity RealSim 001 warns
  about.
- Adding I to both u^n and u^(n-1) keeps only the backward-difference velocity unchanged. The central-difference
  velocity still changes, by an error proportional to Δt.

### Consequences for the Recordings

- The displacement recording jumps by the pluck's profile at the pickup position, at the pluck's sample. This is
  the same instantaneous displacement that the first pluck produces at the start of the simulation, and it can be
  heard as a click in the displacement recording.
- The velocity recording does not jump at the pluck's sample. The new pluck's velocity grows from zero as its
  waves travel along the string.
- Each recording is normalized once, over its whole duration. A quiet pluck therefore stays quiet relative to the
  loudest moment of the recording.

## Validation

All validation happens when the simulation is constructed, before any timestep is calculated. Each error names
the index of the offending pluck in the configured list.

| Condition | Error |
|---|---|
| t_k is negative, NaN or infinite | Invalid pluck time |
| round(t_k · fs) >= Nt | Pluck after the end of the simulation |
| A_k is NaN or infinite | Invalid pluck, with the RealSim 001 excitation error |
| p_k is not strictly between 0 and L | Invalid pluck, with the RealSim 001 excitation error |

## Simulation

The simulation steps from RealSim 001 change as follows.

### Initialization

1. Construct and validate the physical model.
2. Initialize the physical model in its resting state.
3. For each pluck, validate its time, compute its timestep n_k, and construct its excitation profile using the
   physical model's spatial grid specification.
4. Sort the plucks by timestep, keeping the listed order for plucks at the same timestep.
5. Construct the transducers.
6. Apply every pluck scheduled for timestep zero.

### Simulation Loop

For each timestep n from 0 to Nt − 1:

1. Apply every pluck scheduled for timestep n, using the rule for timestep zero or for n > 0.
2. Calculate the next displacement field. Use the first-timestep formula when n = 0, and the general update
   equation otherwise.
3. Maintain the boundary conditions.
4. Allow each transducer to borrow the previous, current and next displacement fields.
5. Calculate and store one audio sample per transducer for timestep n.
6. Rotate the physical model's displacement buffers.

Finalization is unchanged.

## Configuration

The configuration's single pluck is replaced by a list of plucks. In Rust:

```rust
pub struct PluckEvent {
    /// The time t of the pluck, in seconds from the start of the simulation.
    pub time_s: f64,
    /// The pluck's amplitude and position, as in RealSim 001.
    pub pluck: PluckSpec,
}

pub struct SimulationConfig {
    // ... the RealSim 001 fields, except `pluck` ...
    /// The plucks, in any order.
    pub plucks: Vec<PluckEvent>,
}
```

The reference configuration from RealSim 001 is unchanged. It has a single pluck at t = 0, so it produces the same
recordings as before.

To try other plucks, change the configuration in `src/main.rs` with struct-update syntax:

```rust
let reference = SimulationConfig::reference();
let config = SimulationConfig {
    plucks: vec![
        PluckEvent { time_s: 0.0, pluck: PluckSpec { amplitude_m: 0.005, position_m: 0.18 } },
        PluckEvent { time_s: 1.5, pluck: PluckSpec { amplitude_m: 0.003, position_m: 0.40 } },
        PluckEvent { time_s: 3.0, pluck: PluckSpec { amplitude_m: -0.004, position_m: 0.09 } },
    ],
    ..reference
};
```

## Example Configuration

The simulation, physical model, transduction and output are the RealSim 001 example configuration: 5 s at
48,000 Hz on a 0.6 m string with 121 points, c = 240 m/s, a T60 of about 5 s, and three pickups at 0.15 m.

### Excitation

| Pluck | Time | Timestep | Amplitude | Position |
|---:|---:|---:|---:|---:|
| 0 | 0 s | 0 | 0.005 m | 0.18 m |
| 1 | 1.5 s | 72,000 | 0.003 m | 0.40 m |
| 2 | 3.0 s | 144,000 | −0.004 m | 0.09 m |

Pluck 2 has a negative amplitude, so it pulls the string downwards while it is still vibrating from the first two
plucks.

### Output

The same three files as RealSim 001: displacement.wav, velocity.wav and acceleration.wav, each normalized
independently.

## Acceptance Criteria

Each verified criterion names the test that checks it.

### Pluck Schedule

- [x] A simulation accepts any number of plucks, including none. An empty list produces silence.
  (`simulation::tests::no_plucks_leave_the_string_at_rest`)
- [x] Each pluck is applied at timestep round(t · fs), and its displacement is part of the sample at that timestep.
  (`simulation::tests::a_pluck_appears_at_its_rounded_step`)
- [x] The order in which plucks are listed does not change the result.
  (`simulation::tests::the_order_of_plucks_in_the_config_does_not_matter`)
- [x] Plucks at the same timestep add up.
  (`simulation::tests::plucks_at_the_same_step_add_up`)
- [x] Negative, NaN and infinite pluck times are rejected.
  (`simulation::tests::rejects_invalid_pluck_times`, and the invalid-parameter property test)
- [x] Pluck times that round to a timestep at or after Nt are rejected.
  (`simulation::tests::rejects_plucks_at_or_after_the_end`)
- [x] An invalid pluck amplitude or position is rejected, and the error names the pluck.
  (`simulation::tests::wraps_each_validation_error`, and the invalid-parameter property test)
- [x] The plucks due at timestep zero are applied when the simulation is constructed.
  (`simulation::tests::new_applies_the_plucks_due_at_step_zero`)

### Physical Model

- [x] An excitation at a later timestep does not change the central-difference velocity at that timestep.
  (`model::tests::excitation_while_moving_adds_a_delayed_pluck_without_changing_velocity`)
- [x] A later pluck on a resting string reproduces the response of the same pluck at timestep zero, delayed.
  (`model::tests::excitation_after_start_on_a_resting_string_delays_the_first_step_trajectory`, exact;
  `multiple_plucks::a_later_pluck_on_a_resting_string_is_a_delayed_pluck`)
- [x] A later pluck on a vibrating string produces the sum of the two plucks played separately, the second one
  delayed, within a tolerance derived from rounding.
  (`multiple_plucks::a_later_pluck_adds_to_the_ongoing_vibration`, for all three transducers)
- [x] Both endpoints remain at zero displacement after a later pluck.
  (`model::tests::excitation_while_moving_adds_a_delayed_pluck_without_changing_velocity`)
- [x] A rejected excitation profile leaves both displacement fields unchanged, also after the first timestep.
  (`model::tests::apply_excitation_validates_profile`)

### Compatibility

- [x] The reference configuration produces the same recordings as RealSim 001, and every RealSim 001 test still
  passes. (Checked by comparing the rendered WAV files byte for byte.)

### Output

- [ ] The example configuration renders three WAV files that are playable in Reaper, and each pluck can be heard
  as a new attack. (Manual check.)

## Definition of Done

This specification is considered implemented when we can configure a physical string, pluck it several times
at chosen moments with chosen amplitudes and positions, simulate its evolution over time, and generate three
playable WAV files in which each pluck adds to the sound of the string that is already vibrating.

## Known Limitations and Future Work

- A pluck displaces the string instantly, so the displacement recording jumps at every pluck. A pluck that acts
  over a short period of time, or a velocity excitation such as a strike, would avoid the jump. Both are future
  excitation types.
- An event source for real-time playback or MIDI input would plug into the same place as the pluck schedule.
  For real-time use, the excitation profiles must be computed outside the audio thread and handed to it ready to
  apply.
- The physical model counts timesteps with a machine-sized integer. On 32-bit targets, stepping for more than
  about 25 hours at 48 kHz would wrap it. This matters only once the simulation runs without a fixed duration,
  as in real-time playback.
