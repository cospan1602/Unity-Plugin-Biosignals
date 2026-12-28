//! Real-time EMG for the Unity biosignals plugin.
//!
//! [`dsp`] turns raw samples into muscle effort; [`board`] streams them from a
//! BrainFlow board on a background thread; [`ffi`] is the C interface Unity
//! calls.

pub mod board;
pub mod dsp;
pub mod ffi;

pub use board::{BrainFlow, Error, InputParams, Session, Snapshot, CYTON_BOARD, SYNTHETIC_BOARD};
pub use dsp::{EmgChannel, EmgConfig, Range};
