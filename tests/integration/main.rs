//! Integration tests for the realsim library, through its public API only.
//!
//! All integration tests live in this one test crate, so there is one binary to link and shared helpers in
//! `common` are never dead code in a crate that uses only some of them.

mod cli;
mod common;
mod model_physics;
mod multiple_plucks;
mod output_files;
mod properties;
mod thread_safety;
mod transduction;
