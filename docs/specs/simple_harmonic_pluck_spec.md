# RealSim 001 - The Damped Plucked String

| Implementation status | Spec created | Implementation first committed |
| --- | --- | --- |
| Implemented | 2026-12-15 | 2026-12-18 |

This is the first spec for RealSim. RealSim will generate instruments through physical simulation. The backend
is built with Rust. We might take in other languages for GPU optimization later on, but for now, we use Rust.

This is a first spec, meant to ease us into the world of physical simulation. The overall business goal of this
first spec is to create a program that can generate a WAV file which captures the sound of a physical simulation
of a damped string that has been plucked a single time.

## Scope

For this first implementation, we will simulate a single string, plucked a single time, with two fixed endpoints
and configurable damping. We will implement three different transducers and enable the generation of a WAV file
from each transducer observing the same physical simulation.

The software architecture should accommodate the following future extensions, although they are outside the
scope of this implementation:

- Multiple excitations throughout a simulation.
- Multidimensional physical models.
- Frequency-dependent damping.
- Real-time audio playback.
- MIDI input.
- Parallel processing and GPU acceleration.

## Software Architecture

We use modules in Rust to separate the following concerns:

- Excitation - A module whose purpose is to introduce energy into the system. For a string, it could be a pluck
    or a bow. An excitation can occur throughout the simulation, for instance, plucking in a sequence.
    - Input: Excitation parameters and the spatial grid specification of the physical model.
    - Output: An addition to the physical model's displacement field, called the excitation profile.
    - Type: ndarray. The excitation owns its own excitation profile.

- Physical model - Represents and calculates the evolution of the physical state.
    - Input: Physical parameters, spatial and temporal grid specifications, and borrowed excitation profiles.
    - Output: The physical state at each timestep, made available through borrowed displacement fields.
    - Type: Since a physical model can be multidimensional, we are going to use ndarray. The physical model
      owns all representations of its physical state.

- Transduction - Converts the physical state into an audio signal, by simulating a magnetic pickup,
    acoustic microphone, etc.
    - Input: Borrowed displacement fields of the physical model and the temporal interval.
    - Output: A sample (scalar), representing the audio signal.
    - Type: f64.

- Output - Records or delivers the audio signal, i.e. a WAV file or real-time playback.
    - Input: A sequence of audio samples and output configuration.
    - Output: An encoded audio file or audio stream.
    - Type: Vec<f64> for the audio sample buffer.

- Simulation - Coordinates the evolution of the simulation, including when excitations occur, when the
    physical model advances, when transduction takes place, and where the resulting audio samples are delivered.
    - Input: Simulation configuration, physical model, excitation events, transducers and output configuration.
    - Output: The resulting audio recording.

The simulation is responsible for determining when an excitation occurs, while the excitation itself is
responsible for describing how energy is introduced into the system. This allows us to eventually replace a
predefined sequence of excitations with real-time input without changing the excitation module.

For this first implementation, main.rs can fulfil the responsibility of the simulation module.

### Physical State and Ownership

The physical model is stateful. It owns its physical state and exposes methods for applying excitation,
advancing the simulation by one timestep, and borrowing its displacement fields for observation.

A physical state can consist of multiple physical quantities. For a string, these are displacement and velocity.
Our numerical method implicitly represents both through two consecutive displacement fields.

We distinguish between the physical state and the displacement field. The latter describes the displacement
at every point throughout the spatial domain at a particular timestep.

The physical model must be able to give the initial state, which is inherent to the particular model.
For our first implementation, this is a string at rest, with zero displacement and zero velocity.

The following data types will be used throughout the implementation:

| Quantity | Rust type | Owner |
|---|---|---|
| Previous displacement field | Array1<f64> | Physical model |
| Current displacement field | Array1<f64> | Physical model |
| Next displacement field | Array1<f64> | Physical model |
| Excitation profile | Array1<f64> | Excitation |
| Borrowed displacement field | ArrayView1<'_, f64> | Borrowed from physical model |
| Borrowed excitation profile | ArrayView1<'_, f64> | Borrowed from excitation |
| Audio sample | f64 | Passed by value |
| Audio recording | Vec<f64> | Simulation or output |

The previous and current displacement fields constitute the numerical state of the physical model. The next
displacement field is a working buffer used to calculate the next physical state.

The three buffers are allocated once and rotated throughout the simulation. We should avoid allocating new
displacement fields or copying entire displacement fields at every timestep.

We use ndarray for the representation of spatial fields and native Rust vectors for the representation of
audio recordings.

All physical calculations are performed using f64 precision.

### Spatial Grid

The physical model and excitation must agree on the spatial domain on which they operate. We therefore
introduce a shared spatial grid specification.

For our first implementation, this will be a one-dimensional grid, described by:

- L: The physical length of the spatial domain.
- Nx: The number of spatial points, including both endpoints.
- Δx: The distance between two consecutive spatial points.

The spatial interval is derived from the physical length and number of spatial points.

$$
\Delta x = \frac{L}{N_x-1}
$$

The physical position of a given grid point is:

$$
x_i = i\Delta x, \qquad i \in \{0,\ldots,N_x-1\}
$$

The physical model owns its grid specification, which can be borrowed by other modules when needed.

### Simulation Flow

Excitation is additive. This means that an excitation profile is added to the physical model's displacement
field at the given time, while preserving the existing velocity of the physical model, unless the excitation
explicitly introduces a change in velocity.

Since the velocity of the string is implicitly represented through consecutive displacement fields, applying
an excitation must take this numerical representation into account. Simply adding displacement to the current
displacement field would introduce an unintended velocity.

For this first implementation, a single excitation occurs at timestep zero. The physical model's initial state
is used together with the excitation to determine the initial displacement field. The initial velocity is zero.

We sample the physical model's sound by way of transduction. This is the act of transforming the physical
model's n-dimensional displacement field, and potentially its temporal derivatives, into a scalar audio signal.

A vector of audio samples will be used to create an output.

The simulation does not need to store the entire history of the physical model's displacement fields.
Transduction takes place throughout the simulation, and only the resulting audio samples need to be retained.

The following details our first implementation of this generalized architecture.

## Modeling the Excitation

We will start with a simple string pluck. The pluck will force the string into a triangular pattern.
Thus, the excitation profile can be described as:

$$
I(x) =
\begin{cases}
A \cdot \frac{x}{p} & 0 \leq x \leq p \\[6pt]
A \cdot \frac{L-x}{L-p} & p < x \leq L
\end{cases}
$$

A is the pluck amplitude, p is the pluck position and L is the length of the string that is being plucked.

A and p are configurable parameters of the excitation. L and Δx must come from the physical model's
spatial grid specification.

| Parameter | Description | Unit | Constraint |
|---|---|---|---|
| A | Pluck amplitude | m | Finite |
| p | Pluck position | m | 0 < p < L |
| L | String length | m | L > 0 |
| Nx | Number of spatial points | - | Nx >= 3 |

The excitation profile is computed by evaluating I(x) at each spatial point of the physical model.

$$
I_i = I(x_i)
$$

The resulting excitation profile is stored in an Array1<f64> owned by the excitation.

The pluck position does not need to coincide with a spatial grid point. Consequently, the maximum sampled
displacement may be smaller than the configured pluck amplitude.

The excitation introduces no initial velocity.

## Modeling the Damped String

We will use the finite-difference time-domain (FDTD) method to model the string. This means we are going
to model the string with Nx equally spaced points, with a distance of Δx along the one-dimensional string,
and Nt temporal samples, with an equal distance along the temporal dimension of Δt.

### The Wave Equation

Our wave equation is:

$$
\frac{\partial^2u}{\partial t^2}
=
c^2\frac{\partial^2u}{\partial x^2}
-
\gamma\frac{\partial u}{\partial t}
$$

Where:

- u(x,t) is the displacement of the string at a given position and time.
- c is the wave propagation speed.
- γ is the damping coefficient.
- x is the spatial position along the string.
- t is time.

The string has a length of L and the simulation has a duration of T. Therefore, x is defined for [0, L],
while t is defined for [0, T].

The wave propagation speed and damping coefficient are configurable parameters of the physical model.

The damping term represents a resistance proportional to the velocity of the string, acting in the opposite
direction of its movement.

This first implementation assumes uniform wave propagation speed and frequency-independent linear damping.

### Initial Conditions

The string's initial displacement can be given by:

$$
u(x,0) = I(x)
$$

The initial velocity is given by:

$$
\frac{\partial u}{\partial t}(x,0) = 0
$$

I(x) is determined by the excitation of the system, added to the physical model's initial resting state.

### Boundary Conditions

We maintain two fixed positions, 0 and L, given the following conditions:

$$
u(0,t) = 0
$$

$$
u(L,t) = 0
$$

These boundary conditions must be maintained throughout the simulation.

### Discretization

We use finite difference approximations to calculate the derivatives.

We use the following notation to describe the displacement at spatial position i and timestep n:

$$
u_i^n \approx u(x_i,t_n)
$$

Where:

$$
x_i = i\Delta x
$$

$$
t_n = n\Delta t
$$

The second-order temporal derivative, representing acceleration, is approximated by:

$$
\frac{\partial^2u}{\partial t^2}
\approx
\frac{u_i^{n+1}-2u_i^n+u_i^{n-1}}{\Delta t^2}
$$

The second-order spatial derivative, representing the spatial curvature under the small-slope assumption,
is approximated by:

$$
\frac{\partial^2u}{\partial x^2}
\approx
\frac{u_{i+1}^n-2u_i^n+u_{i-1}^n}{\Delta x^2}
$$

The first-order temporal derivative, representing velocity, is approximated by:

$$
\frac{\partial u}{\partial t}
\approx
\frac{u_i^{n+1}-u_i^{n-1}}{2\Delta t}
$$

### Calculating the Next Timestep

Substituting the finite difference approximations into our wave equation and solving for the displacement
at the next timestep gives us:

$$
u_i^{n+1}
=
\frac{
2u_i^n-(1-D)u_i^{n-1}
+C^2(u_{i+1}^n-2u_i^n+u_{i-1}^n)
}{1+D}
$$

Where C is the Courant number, given by:

$$
C = c\frac{\Delta t}{\Delta x}
$$

And D is the dimensionless damping coefficient, given by:

$$
D = \frac{\gamma\Delta t}{2}
$$

We use the previous timestep, n - 1, the current timestep, n, and the neighbouring displacements at
i - 1 and i + 1, together with the displacement at the current position i, to determine the displacement
at i at the next timestep, n + 1.

The update equation is applied to all interior spatial points:

$$
i \in \{1,\ldots,N_x-2\}
$$

The endpoints are maintained according to the boundary conditions.

Since the calculation of each spatial point at the next timestep only depends on the current and previous
displacement fields, the spatial points can be calculated independently of one another.

This allows for parallel processing in future implementations.

### Calculating the First Timestep

Our general update equation requires two consecutive displacement fields. At the beginning of the simulation,
we only have the initial displacement field.

$$
u_i^0 = I(x_i)
$$

Since the initial velocity of the string is zero, we can calculate the first timestep separately:

$$
u_i^1 =
u_i^0+
\frac{C^2}{2}
(u_{i+1}^0-2u_i^0+u_{i-1}^0)
$$

The damping term vanishes at the initial timestep because the string has zero initial velocity.

We can subsequently use the general update equation for all remaining timesteps.

### Numerical Stability

The parameters of our simulation cannot all be configured independently. To maintain numerical stability
for our finite difference scheme, we must satisfy the Courant–Friedrichs–Lewy (CFL) condition:

$$
C = c\frac{\Delta t}{\Delta x} \leq 1
$$

For our first implementation, we assume one simulation timestep per audio sample.

$$
\Delta t = \frac{1}{f_s}
$$

Where fs is the audio sample rate.

Since:

$$
\Delta x = \frac{L}{N_x-1}
$$

We can determine the maximum number of spatial points for a given string length, wave propagation speed
and sample rate:

$$
N_x \leq 1+\frac{Lf_s}{c}
$$

The physical model must validate its configuration upon construction and return an error if the stability
condition is violated.

### Physical Model Parameters

| Parameter | Description | Unit | Constraint |
|---|---|---|---|
| L | String length | m | L > 0 |
| c | Wave propagation speed | m/s | c > 0 |
| γ | Damping coefficient | 1/s | γ >= 0 |
| Nx | Number of spatial points | - | Nx >= 3 |
| fs | Sample rate | Hz | fs > 0 |
| Δx | Spatial interval | m | Derived |
| Δt | Temporal interval | s | Derived |
| C | Courant number | - | 0 < C <= 1 |
| D | Dimensionless damping coefficient | - | Derived |

All numerical parameters must be finite.

### Fundamental Frequency

The theoretical fundamental frequency of our undamped string is given by:

$$
f_0 = \frac{c}{2L}
$$

This provides us with a way of validating the physical simulation against the expected behaviour of
the modeled string.

### Damping and Decay Time

For the continuous wave equation, the amplitude envelope of each underdamped vibration mode is given by:

$$
A(t) = A_0 e^{-\frac{\gamma}{2}t}
$$

We can therefore express damping in terms of the time it takes for the amplitude to decrease by 60 dB,
also known as T60.

$$
\gamma = \frac{2\ln(1000)}{T_{60}}
$$

This allows us to configure the physical model in terms of a desired decay time.

For this first implementation, the physical model is only required to accept γ as a configurable parameter.

## Transduction

Transduction is about capturing a physical quantity to represent a sample of sound.

The physical state for this initial implementation is represented through one-dimensional displacement fields
at consecutive timesteps. Our transducers will represent three different types of pickups that reduce this
information to an audio sample, a scalar quantity.

All transducers must be able to observe the same physical simulation without modifying its state.

Each transducer has the following configurable parameters:

- K: The sensitivity of the transducer.
- xp: The physical position of the transducer along the string.

For this first implementation, the physical pickup position is mapped to the nearest spatial grid point.

$$
i_p = \operatorname{round}\left(\frac{x_p}{\Delta x}\right)
$$

The pickup position must be within the spatial domain of the physical model.

$$
0 \leq x_p \leq L
$$

### Displacement Pickup

The displacement pickup produces an audio signal proportional to the displacement of the string from
its resting position.

$$
V^n = K \cdot u_{i_p}^n
$$

V is the audio signal, K is the sensitivity parameter, and u is the displacement of the string from its
rest position.

### Velocity Pickup

The velocity pickup produces an audio signal proportional to the velocity of the string.

This is an idealized representation of a magnetic pickup.

$$
V^n =
K \cdot \frac{u_{i_p}^{n+1}-u_{i_p}^{n-1}}{2\Delta t}
$$

K is the sensitivity parameter, and u represents the displacement values at the next and previous timesteps,
used to determine the velocity at the current timestep.

### Acceleration Pickup

The acceleration pickup produces an audio signal proportional to the acceleration of the string.

$$
V^n =
K \cdot \frac{u_{i_p}^{n+1}-2u_{i_p}^n+u_{i_p}^{n-1}}{\Delta t^2}
$$

K is the sensitivity parameter, and u represents the displacement values at the next, current and previous
timesteps, used to determine the acceleration at the current timestep.

### Transduction Timing

Transduction takes place immediately after calculating the next displacement field and before rotating
the physical model's displacement buffers.

At this point, we have access to:

- The previous displacement field, u^(n-1).
- The current displacement field, u^n.
- The next displacement field, u^(n+1).

This allows us to use central finite difference approximations for both velocity and acceleration.
All three transducers consequently observe their respective physical quantities at the same instant in time,
without requiring any additional spatial buffers.

The transducers borrow the displacement fields from the physical model.

The initial audio sample is determined separately using the known initial conditions.

The initial displacement is given by:

$$
u_i^0 = I(x_i)
$$

The initial velocity is given by:

$$
v_i^0 = 0
$$

The initial acceleration is given by:

$$
a_i^0 =
c^2\frac{u_{i+1}^0-2u_i^0+u_{i-1}^0}{\Delta x^2}
$$

The initial acceleration at both fixed endpoints is zero.

The simulation must calculate one additional displacement field beyond the final sampled timestep to
allow central differences to be evaluated for the final audio sample.

## Output

We use Hound to write a vector of transduced audio samples into a WAV file.

The audio samples are calculated using f64 precision and converted to f32 when written to the WAV file.

The initial implementation uses the following output configuration:

| Parameter | Value |
|---|---|
| Library | Hound |
| File format | WAV |
| Channels | Mono |
| Default sample rate | 48,000 Hz |
| Sample format | Floating point |
| Bits per sample | 32 |
| Internal numerical precision | f64 |
| Output numerical precision | f32 |
| Default peak normalization | 0.95 |

Each transducer produces its own audio recording. Multiple transducers can observe the same physical
simulation and produce separate WAV files without repeating the physical simulation.

### Audio Normalization

Since the different transducers measure different physical quantities, their resulting audio signals
can have considerably different magnitudes.

We therefore support optional peak normalization of the resulting audio signal before writing it to a
WAV file.

$$
s_n = 0.95\frac{V_n}{\max_j |V_j|}
$$

Where V is the original audio signal and s is the normalized audio signal.

If the maximum absolute value of the audio signal is zero, the signal is left unchanged.

Normalization is applied independently to each audio recording.

Normalization can be disabled to preserve differences in amplitude resulting from changes in excitation
amplitude and transducer sensitivity.

The output module must reject non-finite audio samples.

## Simulation

The simulation is responsible for coordinating the individual modules.

The duration of the simulation is given by T, and the number of audio samples is given by:

$$
N_t = \operatorname{round}(T \cdot f_s)
$$

The recording consists of samples at the following timesteps:

$$
n \in \{0,\ldots,N_t-1\}
$$

The simulation must produce exactly Nt audio samples per transducer.

### Initialization

1. Construct and validate the physical model.
2. Initialize the physical model in its resting state.
3. Construct the excitation profile using the physical model's spatial grid specification.
4. Construct the transducers.
5. Allocate the audio recording buffers.
6. Apply the excitation to determine the initial displacement field.
7. Calculate the first displacement field following the initial displacement field.
8. Perform transduction of the initial physical state and store the resulting audio samples.

### Simulation Loop

For each remaining timestep:

1. Calculate the next displacement field using the finite difference update equation.
2. Maintain the boundary conditions.
3. Allow each transducer to borrow the previous, current and next displacement fields.
4. Calculate and store one audio sample per transducer for the current timestep.
5. Rotate the physical model's displacement buffers.

### Finalization

1. Validate the resulting audio samples.
2. Normalize each audio recording if normalization is enabled.
3. Convert the audio samples to the output precision.
4. Write each audio recording to its own WAV file.

## Example Configuration

The following configuration can be used as a reference throughout the implementation.

### Simulation

| Parameter | Value |
|---|---:|
| Duration | 5 s |
| Sample rate | 48,000 Hz |
| Number of audio samples | 240,000 |

### Physical Model

| Parameter | Value |
|---|---:|
| String length | 0.6 m |
| Wave propagation speed | 240 m/s |
| Number of spatial points | 121 |
| Spatial interval | 0.005 m |
| Temporal interval | 1/48000 s |
| Courant number | 1.0 |
| Damping coefficient | 2.7631 s⁻¹ |
| Approximate T60 | 5 s |
| Theoretical undamped fundamental frequency | 200 Hz |

### Excitation

| Parameter | Value |
|---|---:|
| Pluck amplitude | 0.005 m |
| Pluck position | 0.18 m |
| Excitation timestep | 0 |

### Transduction

| Parameter | Value |
|---|---:|
| Pickup position | 0.15 m |
| Displacement sensitivity | 1.0 |
| Velocity sensitivity | 1.0 |
| Acceleration sensitivity | 1.0 |

### Output

The simulation should produce the following files from a single physical simulation:

- displacement.wav
- velocity.wav
- acceleration.wav

All three recordings should be normalized independently.

## Acceptance Criteria

### Excitation

- [ ] The excitation profile has the same number of spatial points as the physical model.
- [ ] The triangular excitation profile has zero displacement at both endpoints.
- [ ] The configured amplitude is reached when the pluck position coincides with a spatial grid point.
- [ ] Pluck positions between spatial grid points are supported.
- [ ] The excitation introduces zero initial velocity.
- [ ] Invalid pluck positions are rejected.

### Physical Model

- [ ] An unexcited string remains at rest.
- [ ] Both endpoints remain at zero displacement throughout the simulation.
- [ ] A symmetrical pluck produces symmetrical displacement fields.
- [ ] With zero damping, the string conserves its discrete energy within numerical tolerance.
- [ ] With positive damping, the oscillation envelope decays over time.
- [ ] The measured decay time agrees with the expected decay time within numerical tolerance.
- [ ] An unstable Courant number is rejected.
- [ ] Invalid physical parameters are rejected.
- [ ] The measured fundamental frequency agrees with the theoretical prediction within numerical tolerance.
- [ ] Displacement buffers are reused throughout the simulation.

### Transduction

- [ ] A stationary, displaced string produces a nonzero displacement signal at a displaced pickup position.
- [ ] A stationary string produces zero velocity signal.
- [ ] A pickup at either fixed endpoint produces zero signal.
- [ ] All three transducers can observe the same physical simulation independently.
- [ ] Transduction does not modify the physical state.
- [ ] All three transducers produce temporally aligned audio samples.
- [ ] Invalid pickup positions are rejected.

### Output

- [ ] The generated WAV files are playable in Reaper.
- [ ] A five-second simulation at 48 kHz produces exactly 240,000 samples per recording.
- [ ] The output contains no NaN or infinite values.
- [ ] Normalized output remains within the intended amplitude range.
- [ ] Normalizing a silent recording produces a silent recording.
- [ ] Normalization can be disabled.
- [ ] Three separate WAV files can be generated from a single physical simulation.

## Definition of Done

This specification is considered implemented when we can configure a physical string, pluck it once,
simulate its evolution over time, and generate three playable WAV files representing the displacement,
velocity and acceleration of the same string at a given pickup position.

The resulting recordings should allow us to hear how the physical properties of the string, the excitation
and the choice of transducer influence the resulting sound.
