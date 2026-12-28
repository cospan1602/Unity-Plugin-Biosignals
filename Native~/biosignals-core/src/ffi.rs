//! C interface for Unity (and anything else that can call C).
//!
//! Conventions:
//! - Functions returning `int` return 0 on success and -1 on failure; the
//!   failure message is then available from `bsig_last_error` on the same thread.
//! - Handles are opaque pointers; free each one exactly once with its `_free`
//!   or `_stop` function. Passing NULL is safe and fails cleanly.
//! - Strings are UTF-8 and NUL-terminated.
//! - No panic crosses this boundary.

use crate::board::{BrainFlow, Error, InputParams, Session};
use crate::dsp::{EmgConfig, Range};
use std::cell::RefCell;
use std::ffi::{c_char, c_int, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::Arc;

pub struct BsigBrainFlow(Arc<BrainFlow>);
pub struct BsigSession(Session);

/// Connection settings. Any string may be NULL for "not set".
#[repr(C)]
pub struct BsigParams {
    pub serial_port: *const c_char,
    pub mac_address: *const c_char,
    pub ip_address: *const c_char,
    pub other_info: *const c_char,
    pub ip_port: c_int,
    pub timeout: c_int,
}

/// Processing settings. The sample rate always comes from the board.
#[repr(C)]
pub struct BsigEmgConfig {
    pub highpass_hz: f64,
    pub lowpass_hz: f64,
    pub mains_hz: f64,
    pub window_s: f64,
    pub on_threshold: f64,
    pub off_threshold: f64,
}

thread_local! {
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

fn set_error(msg: impl Into<String>) {
    LAST_ERROR.with_borrow_mut(|e| *e = msg.into());
}

/// Run `f`, turning errors and panics into the C convention.
fn guard<T>(fail: T, f: impl FnOnce() -> Result<T, Error>) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            set_error(e.to_string());
            fail
        }
        Err(_) => {
            set_error("internal error (panic)");
            fail
        }
    }
}

unsafe fn str_arg(p: *const c_char, what: &'static str) -> Result<String, Error> {
    if p.is_null() {
        return Ok(String::new());
    }
    CStr::from_ptr(p)
        .to_str()
        .map(str::to_owned)
        .map_err(|_| Error::InvalidArgument(what))
}

unsafe fn handle<'a, T>(p: *const T) -> Result<&'a T, Error> {
    p.as_ref().ok_or(Error::InvalidArgument("null handle"))
}

/// Version of this library, e.g. "0.1.0". Static; do not free.
#[no_mangle]
pub extern "C" fn bsig_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

/// Copies the last error on this thread into `buf` (NUL-terminated, truncated
/// to `len`). Returns the full message length in bytes, without the NUL.
///
/// # Safety
/// `buf` must be NULL or point to `len` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn bsig_last_error(buf: *mut c_char, len: c_int) -> c_int {
    LAST_ERROR.with_borrow(|e| {
        if !buf.is_null() && len > 0 {
            let n = e.len().min(len as usize - 1);
            ptr::copy_nonoverlapping(e.as_ptr(), buf.cast(), n);
            *buf.add(n) = 0;
        }
        e.len() as c_int
    })
}

/// Loads BrainFlow's BoardController library. Returns NULL on failure.
///
/// # Safety
/// `path` must be a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn bsig_brainflow_load(path: *const c_char) -> *mut BsigBrainFlow {
    guard(ptr::null_mut(), || {
        if path.is_null() {
            return Err(Error::InvalidArgument("null path"));
        }
        let path = str_arg(path, "path is not UTF-8")?;
        let bf = BrainFlow::load(path)?;
        Ok(Box::into_raw(Box::new(BsigBrainFlow(Arc::new(bf)))))
    })
}

/// Releases the library handle. Sessions started from it keep it loaded until
/// they stop.
///
/// # Safety
/// `bf` must be NULL or a handle from `bsig_brainflow_load`, not yet freed.
#[no_mangle]
pub unsafe extern "C" fn bsig_brainflow_free(bf: *mut BsigBrainFlow) {
    if !bf.is_null() {
        drop(Box::from_raw(bf));
    }
}

/// Sample rate and EMG channel count of a board type, without connecting.
///
/// # Safety
/// `bf` must be a live handle; the out pointers must be valid or NULL.
#[no_mangle]
pub unsafe extern "C" fn bsig_board_info(
    bf: *const BsigBrainFlow,
    board_id: c_int,
    sample_rate: *mut c_int,
    emg_channels: *mut c_int,
) -> c_int {
    guard(-1, || {
        let bf = &handle(bf)?.0;
        let rate = bf.sampling_rate(board_id)?;
        let channels = bf.emg_channels(board_id)?.len() as c_int;
        if !sample_rate.is_null() {
            *sample_rate = rate;
        }
        if !emg_channels.is_null() {
            *emg_channels = channels;
        }
        Ok(0)
    })
}

/// Connects to the board and starts streaming. `params` and `config` may be
/// NULL for defaults. Returns NULL on failure.
///
/// # Safety
/// `bf` must be a live handle; `params` and `config` must be NULL or valid.
#[no_mangle]
pub unsafe extern "C" fn bsig_session_start(
    bf: *const BsigBrainFlow,
    board_id: c_int,
    params: *const BsigParams,
    config: *const BsigEmgConfig,
) -> *mut BsigSession {
    guard(ptr::null_mut(), || {
        let bf = handle(bf)?.0.clone();
        let input = match params.as_ref() {
            None => InputParams::default(),
            Some(p) => InputParams {
                serial_port: str_arg(p.serial_port, "serial_port is not UTF-8")?,
                mac_address: str_arg(p.mac_address, "mac_address is not UTF-8")?,
                ip_address: str_arg(p.ip_address, "ip_address is not UTF-8")?,
                other_info: str_arg(p.other_info, "other_info is not UTF-8")?,
                ip_port: p.ip_port,
                timeout: p.timeout,
            },
        };
        let emg = config.as_ref().map(|c| EmgConfig {
            sample_rate: 0.0, // replaced by the board's
            highpass_hz: c.highpass_hz,
            lowpass_hz: c.lowpass_hz,
            mains_hz: c.mains_hz,
            window_s: c.window_s,
            on_threshold: c.on_threshold,
            off_threshold: c.off_threshold.min(c.on_threshold),
        });
        if let Some(c) = &emg {
            if !(c.highpass_hz > 0.0 && c.window_s > 0.0 && c.lowpass_hz > 0.0 && c.mains_hz >= 0.0) {
                return Err(Error::InvalidArgument("filter settings must be positive"));
            }
        }
        let session = Session::start(bf, board_id, &input, emg)?;
        Ok(Box::into_raw(Box::new(BsigSession(session))))
    })
}

/// Stops streaming, releases the board and frees the session.
///
/// # Safety
/// `s` must be NULL or a session from `bsig_session_start`, not yet stopped.
#[no_mangle]
pub unsafe extern "C" fn bsig_session_stop(s: *mut BsigSession) {
    if !s.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| Box::from_raw(s).0.stop()));
    }
}

/// Number of EMG channels, or -1.
///
/// # Safety
/// `s` must be a live session.
#[no_mangle]
pub unsafe extern "C" fn bsig_session_channels(s: *const BsigSession) -> c_int {
    guard(-1, || Ok(handle(s)?.0.channels() as c_int))
}

/// Board sample rate in Hz, or -1.
///
/// # Safety
/// `s` must be a live session.
#[no_mangle]
pub unsafe extern "C" fn bsig_session_sample_rate(s: *const BsigSession) -> f64 {
    guard(-1.0, || Ok(handle(s)?.0.sample_rate()))
}

/// Copies the latest values for up to `len` channels. Any output pointer may
/// be NULL. `active` gets 1/0 per channel. Returns -1 if the stream has
/// stopped on an error (see `bsig_last_error`).
///
/// # Safety
/// `s` must be a live session; each non-NULL array must hold `len` values.
#[no_mangle]
pub unsafe extern "C" fn bsig_session_read(
    s: *const BsigSession,
    envelope: *mut f32,
    normalized: *mut f32,
    active: *mut u8,
    len: c_int,
    samples: *mut i64,
    calibrating: *mut u8,
) -> c_int {
    guard(-1, || {
        let snap = handle(s)?.0.snapshot();
        let n = (len.max(0) as usize).min(snap.envelope.len());
        for i in 0..n {
            if !envelope.is_null() {
                *envelope.add(i) = snap.envelope[i] as f32;
            }
            if !normalized.is_null() {
                *normalized.add(i) = snap.normalized[i] as f32;
            }
            if !active.is_null() {
                *active.add(i) = snap.active[i] as u8;
            }
        }
        if !samples.is_null() {
            *samples = snap.samples as i64;
        }
        if !calibrating.is_null() {
            *calibrating = snap.calibrating as u8;
        }
        match snap.error {
            Some(e) => Err(e),
            None => Ok(0),
        }
    })
}

/// Starts recording for calibration on every channel.
///
/// # Safety
/// `s` must be a live session.
#[no_mangle]
pub unsafe extern "C" fn bsig_session_start_calibration(s: *const BsigSession) -> c_int {
    guard(-1, || {
        handle(s)?.0.start_calibration();
        Ok(0)
    })
}

/// Ends calibration. Channels with too little difference between rest and
/// flex keep their previous range; check with `bsig_session_get_range`.
///
/// # Safety
/// `s` must be a live session.
#[no_mangle]
pub unsafe extern "C" fn bsig_session_finish_calibration(s: *const BsigSession) -> c_int {
    guard(-1, || {
        handle(s)?.0.finish_calibration();
        Ok(0)
    })
}

/// Gets a channel's calibrated range. Returns 1 if it has one, 0 if not yet,
/// -1 on error.
///
/// # Safety
/// `s` must be a live session; `rest` and `max` must be valid or NULL.
#[no_mangle]
pub unsafe extern "C" fn bsig_session_get_range(
    s: *const BsigSession,
    channel: c_int,
    rest: *mut f64,
    max: *mut f64,
) -> c_int {
    guard(-1, || {
        let ranges = handle(s)?.0.ranges();
        let slot = usize::try_from(channel)
            .ok()
            .and_then(|c| ranges.get(c))
            .ok_or(Error::InvalidArgument("channel out of range"))?;
        Ok(match slot {
            Some(r) => {
                if !rest.is_null() {
                    *rest = r.rest;
                }
                if !max.is_null() {
                    *max = r.max;
                }
                1
            }
            None => 0,
        })
    })
}

/// Sets a channel's rest and maximum envelope by hand.
///
/// # Safety
/// `s` must be a live session.
#[no_mangle]
pub unsafe extern "C" fn bsig_session_set_range(s: *const BsigSession, channel: c_int, rest: f64, max: f64) -> c_int {
    guard(-1, || {
        // also rejects NaN
        if max.partial_cmp(&rest) != Some(std::cmp::Ordering::Greater) {
            return Err(Error::InvalidArgument("max must be greater than rest"));
        }
        let channel = usize::try_from(channel).map_err(|_| Error::InvalidArgument("channel out of range"))?;
        handle(s)?.0.set_range(channel, Range { rest, max })?;
        Ok(0)
    })
}

/// Sets the normalised on/off levels (0..1) on every channel.
///
/// # Safety
/// `s` must be a live session.
#[no_mangle]
pub unsafe extern "C" fn bsig_session_set_thresholds(s: *const BsigSession, on: f64, off: f64) -> c_int {
    guard(-1, || {
        handle(s)?.0.set_thresholds(on, off);
        Ok(0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    fn last_error() -> String {
        let mut buf = [0 as c_char; 256];
        let n = unsafe { bsig_last_error(buf.as_mut_ptr(), buf.len() as c_int) };
        let s = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap().to_owned();
        assert_eq!(n as usize, s.len());
        s
    }

    #[test]
    fn version_is_crate_version() {
        let v = unsafe { CStr::from_ptr(bsig_version()) };
        assert_eq!(v.to_str().unwrap(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn load_failure_sets_error() {
        let path = CString::new("/nope/libBoardController.so").unwrap();
        let bf = unsafe { bsig_brainflow_load(path.as_ptr()) };
        assert!(bf.is_null());
        assert!(last_error().contains("couldn't load BrainFlow"));
    }

    #[test]
    fn null_handles_fail_cleanly() {
        unsafe {
            assert!(bsig_brainflow_load(ptr::null()).is_null());
            assert_eq!(last_error(), "invalid argument: null path");
            assert_eq!(bsig_session_channels(ptr::null()), -1);
            assert_eq!(
                bsig_session_read(
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                -1
            );
            assert_eq!(bsig_board_info(ptr::null(), 0, ptr::null_mut(), ptr::null_mut()), -1);
            assert!(bsig_session_start(ptr::null(), -1, ptr::null(), ptr::null()).is_null());
            bsig_session_stop(ptr::null_mut());
            bsig_brainflow_free(ptr::null_mut());
        }
    }

    #[test]
    fn error_truncates_to_buffer() {
        set_error("abcdefghij");
        let mut buf = [1 as c_char; 4];
        let n = unsafe { bsig_last_error(buf.as_mut_ptr(), 4) };
        assert_eq!(n, 10);
        assert_eq!(unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap(), "abc");
    }
}
