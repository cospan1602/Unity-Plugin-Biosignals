//! Real-time EMG for the Unity biosignals plugin.
//!
//! [`dsp`] turns raw samples into muscle effort; [`board`] streams them from a
//! BrainFlow board on a background thread. The C interface Unity calls is
//! built on top of these.

pub mod board;
pub mod dsp;

pub use board::{BrainFlow, Error, InputParams, Session, Snapshot, CYTON_BOARD, SYNTHETIC_BOARD};
pub use dsp::{EmgChannel, EmgConfig, Range};
