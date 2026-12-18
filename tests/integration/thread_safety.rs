//! Compile-time checks that the library's types can cross threads.
//!
//! A later change that adds an `Rc`, a `RefCell` or another thread-unsafe field fails to compile here, at the
//! type, rather than at a distant call site that tries to move a simulation to another thread.

use realsim::excitation::{Pluck, PluckError, PluckSpec};
use realsim::grid::{GridError, SampleRate, SpatialGrid};
use realsim::model::{ParamError, ProfileError, StringModel, StringParams, TimeLevels};
use realsim::output::{InvalidPeakTarget, Normalization, OutputConfig, OutputError, PeakTarget};
use realsim::simulation::{Recording, Simulation, SimulationConfig, SimulationError};
use realsim::transduction::{Quantity, Transducer, TransducerError, TransducerSpec};

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}

    assert_send_sync::<SpatialGrid>();
    assert_send_sync::<SampleRate>();
    assert_send_sync::<PluckSpec>();
    assert_send_sync::<Pluck>();
    assert_send_sync::<StringParams>();
    assert_send_sync::<StringModel>();
    assert_send_sync::<TimeLevels<'static>>();
    assert_send_sync::<Quantity>();
    assert_send_sync::<TransducerSpec>();
    assert_send_sync::<Transducer>();
    assert_send_sync::<SimulationConfig>();
    assert_send_sync::<Simulation>();
    assert_send_sync::<Recording>();
    assert_send_sync::<PeakTarget>();
    assert_send_sync::<Normalization>();
    assert_send_sync::<OutputConfig>();

    assert_send_sync::<GridError>();
    assert_send_sync::<PluckError>();
    assert_send_sync::<ParamError>();
    assert_send_sync::<ProfileError>();
    assert_send_sync::<TransducerError>();
    assert_send_sync::<SimulationError>();
    assert_send_sync::<InvalidPeakTarget>();
    assert_send_sync::<OutputError>();
};
