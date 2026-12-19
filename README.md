# RealSim

RealSim is a Rust library and command-line program that simulates a plucked string
and writes the sound to WAV files. The string is fixed at both ends. Each pluck
adds to the motion already in the string, and damping gradually quiets it.

Three virtual pickups measure the same point on the string during a single run.
Listen to the included recordings to hear how the choice of measurement changes
the sound.

| Recording | What the pickup measures |
| --- | --- |
| [displacement.wav](demos/displacement.wav) | How far the string is from its resting position |
| [velocity.wav](demos/velocity.wav) | How fast the string moves and in which direction |
| [acceleration.wav](demos/acceleration.wav) | How quickly the string’s velocity changes |

## Render the recordings

With Rust 1.88 or later and Cargo installed, run this command from the repository root.

```sh
cargo run --release -- target/renders
```

The program creates `target/renders` and prints the paths of the three files it
writes. The output directory is the only argument. If you omit it, the program
writes to the current directory. **It replaces existing files with the same names.**

Each file contains five seconds of mono audio at 48 kHz, or 240,000 samples in
32-bit floating-point format. RealSim scales each recording independently so
its largest absolute sample is 0.95. This preserves the relative levels of the
plucks within each file.

## Change the sound

The command-line program sets up the string and plucks in the `run` function in
[src/main.rs](src/main.rs). It plucks a 60 cm string three times and measures
its motion 15 cm from one end. All positions are measured from that same end.

| Time | Pluck position | Distance pulled |
| ---: | ---: | ---: |
| 0.0 s | 58 cm | 5 mm |
| 0.2 s | 10 cm | 3 mm |
| 0.4 s | 39 cm | 4 mm |

To let the string ring longer before the last pluck, change its `time_s` from
`0.4` to `1.5` and run the command again. The code uses metres for both
`position_m` and `amplitude_m`. A negative amplitude pulls the string in the
opposite direction.

The string’s length and wave speed determine its pitch. At 0.6 m and 240 m/s,
the fundamental frequency is 200 Hz. To lower it by an octave, add
`config.string.wave_speed_m_s = 120.0;` after the configuration block and
change `let config` to `let mut config`.

## Use the Rust library

The [reference configuration](src/simulation.rs) plucks the string once at
18 cm. The command-line program replaces that pluck with the three listed
above. This example uses the single pluck and keeps the samples in memory.

```rust
use realsim::simulation::{Simulation, SimulationConfig, SimulationError};

fn main() -> Result<(), SimulationError> {
    let config = SimulationConfig::reference();
    let recordings = Simulation::new(&config)?.run();

    for recording in recordings {
        println!("{} produced {} samples", recording.quantity, recording.samples.len());
    }
    Ok(())
}
```

## Architecture

![The command-line program configures one simulation. Scheduled plucks move the string, pickups read its motion, and the output module writes each recording to a separate WAV file.](docs/architecture.svg)

RealSim runs offline on one thread. [Simulation](src/simulation.rs) owns the
pluck schedule, the string model and the pickups. It uses a common
[grid](src/grid.rs) of evenly spaced points along the string. One simulation
step corresponds to one audio sample.

1. **Prepare the plucks.** [Excitation](src/excitation.rs) computes a triangular
   shape for each pluck, with its peak at the pluck position. The simulation
   rounds each pluck time to the nearest sample and applies any plucks due at
   sample zero during setup.
2. **Advance the string.** At each subsequent pluck, the [string model](src/model.rs)
   adds the new shape without changing the string’s velocity at that instant.
   At every step, it uses finite differences to calculate the next position of
   each point from its previous motion and the positions of its neighbours.
3. **Measure the motion.** The [pickups](src/transduction.rs) read the previous,
   current and next string positions to measure all three quantities at the
   same instant. The model then reuses those three buffers for the next step.
4. **Write the files.** `Simulation::run()` returns one recording per pickup.
   Each holds a vector of `f64` samples. The command-line program passes the recordings
   to [output](src/output.rs) for validation, normalization, conversion to
   `f32` and WAV encoding.

## Tests and specifications

Run `cargo test` to check the string’s pitch and decay, how plucks combine,
the timing of the pickups and the generated WAV files.

- [The damped plucked string](docs/specs/simple_harmonic_pluck_spec.md) explains the wave equation, the numerical method and the pickup measurements.
- [Multiple plucks](docs/specs/multiple_plucks_spec.md) explains how a new pluck preserves the string’s velocity while it is vibrating.

## TODO

- [ ] Load physical parameters and excitation sequences, such as a series of plucks, from a configuration file.
- [ ] Let each event in an excitation sequence specify a musical note.
- [ ] Read notes and excitation timing from a MIDI file.
- [ ] Add a voice manager to run multiple simulations at once so several notes can sound together (polyphony).
- [ ] Render audio in real time.
- [ ] Accept live MIDI input.
- [ ] Support MIDI Polyphonic Expression (MPE) so players can control pitch and other parameters independently for each note.
