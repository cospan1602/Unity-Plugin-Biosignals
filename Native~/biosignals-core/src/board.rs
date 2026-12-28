//! Streaming from a BrainFlow board on a background thread.
//!
//! BrainFlow's BoardController library is loaded at runtime rather than linked,
//! so this crate builds and its DSP tests run without BrainFlow installed, and
//! the Unity package can ship whichever BrainFlow build matches each platform.

use crate::dsp::{EmgChannel, EmgConfig, Range};
use libloading::{Library, Symbol};
use std::ffi::{c_char, c_int, CString};
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const SYNTHETIC_BOARD: i32 = -1;
pub const CYTON_BOARD: i32 = 0;

const STATUS_OK: c_int = 0;
const PRESET_DEFAULT: c_int = 0;
/// BrainFlow's ring buffer size in samples (its own default).
const BUFFER_SIZE: c_int = 450_000;
const POLL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The BrainFlow library couldn't be loaded or is missing a function.
    Library(String),
    /// A BrainFlow call returned this exit code (see BrainFlowExitCodes).
    BrainFlow {
        call: &'static str,
        code: i32,
    },
    /// The board has no channels of the requested kind.
    NoChannels,
    InvalidArgument(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Library(msg) => write!(f, "couldn't load BrainFlow: {msg}"),
            Error::BrainFlow { call, code } => write!(
                f,
                "BrainFlow {call} failed with code {code} ({})",
                exit_code_name(*code)
            ),
            Error::NoChannels => write!(f, "this board has no EMG channels"),
            Error::InvalidArgument(what) => write!(f, "invalid argument: {what}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

fn exit_code_name(code: i32) -> &'static str {
    match code {
        1 => "port already open",
        2 => "unable to open port",
        3 => "set port error",
        4 => "board write error",
        5 => "incoming message error",
        6 => "initial message error",
        7 => "board not ready",
        8 => "stream already running",
        9 => "invalid buffer size",
        10 => "stream thread error",
        11 => "stream thread not running",
        12 => "empty buffer",
        13 => "invalid arguments",
        14 => "unsupported board",
        15 => "board not created",
        16 => "another board is created",
        17 => "general error",
        18 => "sync timeout",
        _ => "unknown",
    }
}

/// How to reach the board. Only the fields OpenBCI boards use are exposed;
/// BrainFlow needs every key present, so the rest are sent as defaults.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InputParams {
    pub serial_port: String,
    pub mac_address: String,
    pub ip_address: String,
    pub ip_port: i32,
    pub timeout: i32,
    pub other_info: String,
}

impl InputParams {
    fn to_json(&self) -> String {
        fn s(v: &str) -> String {
            let mut out = String::with_capacity(v.len() + 2);
            out.push('"');
            for c in v.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
        format!(
            concat!(
                "{{\"serial_port\":{},\"mac_address\":{},\"ip_address\":{},\"ip_address_aux\":\"\",",
                "\"ip_address_anc\":\"\",\"ip_port\":{},\"ip_port_aux\":0,\"ip_port_anc\":0,",
                "\"ip_protocol\":0,\"other_info\":{},\"timeout\":{},\"serial_number\":\"\",",
                "\"file\":\"\",\"file_aux\":\"\",\"file_anc\":\"\",\"master_board\":-100}}"
            ),
            s(&self.serial_port),
            s(&self.mac_address),
            s(&self.ip_address),
            self.ip_port,
            s(&self.other_info),
            self.timeout,
        )
    }
}

type SessionFn = unsafe extern "C" fn(c_int, *const c_char) -> c_int;
type StartStreamFn = unsafe extern "C" fn(c_int, *const c_char, c_int, *const c_char) -> c_int;
type DataCountFn = unsafe extern "C" fn(c_int, *mut c_int, c_int, *const c_char) -> c_int;
type GetDataFn = unsafe extern "C" fn(c_int, c_int, *mut f64, c_int, *const c_char) -> c_int;
type InfoIntFn = unsafe extern "C" fn(c_int, c_int, *mut c_int) -> c_int;
type ChannelsFn = unsafe extern "C" fn(c_int, c_int, *mut c_int, *mut c_int) -> c_int;

#[cfg(windows)]
unsafe fn open(path: &Path) -> std::result::Result<Library, libloading::Error> {
    use libloading::os::windows::{Library as WinLibrary, LOAD_WITH_ALTERED_SEARCH_PATH};
    // look for BoardController's own dependencies next to it, not next to the game's exe
    WinLibrary::load_with_flags(path, LOAD_WITH_ALTERED_SEARCH_PATH).map(Library::from)
}

#[cfg(not(windows))]
unsafe fn open(path: &Path) -> std::result::Result<Library, libloading::Error> {
    Library::new(path)
}

/// The loaded BoardController library.
pub struct BrainFlow {
    lib: Library,
}

impl BrainFlow {
    /// Load BoardController from a path (e.g. `libBoardController.so`,
    /// `BoardController.dll`, `libBoardController.dylib`).
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        // Safety: loading BrainFlow runs its library constructors, which only
        // set up its logger.
        let lib = unsafe { open(path.as_ref()) }.map_err(|e| Error::Library(e.to_string()))?;
        let bf = BrainFlow { lib };
        // fail now rather than mid-stream if this isn't really BoardController
        for name in [
            "prepare_session",
            "start_stream",
            "stop_stream",
            "release_session",
            "get_board_data_count",
            "get_board_data",
            "get_sampling_rate",
            "get_num_rows",
            "get_emg_channels",
        ] {
            unsafe { bf.lib.get::<*const ()>(name.as_bytes()) }.map_err(|e| Error::Library(format!("{name}: {e}")))?;
        }
        Ok(bf)
    }

    fn sym<T>(&self, name: &'static str) -> Symbol<'_, T> {
        // checked in load()
        unsafe { self.lib.get(name.as_bytes()).expect("symbol checked at load") }
    }

    fn check(call: &'static str, code: c_int) -> Result<()> {
        if code == STATUS_OK {
            Ok(())
        } else {
            Err(Error::BrainFlow { call, code })
        }
    }

    pub fn sampling_rate(&self, board_id: i32) -> Result<i32> {
        let mut v = 0;
        Self::check("get_sampling_rate", unsafe {
            self.sym::<InfoIntFn>("get_sampling_rate")(board_id, PRESET_DEFAULT, &mut v)
        })?;
        Ok(v)
    }

    pub fn num_rows(&self, board_id: i32) -> Result<usize> {
        let mut v = 0;
        Self::check("get_num_rows", unsafe {
            self.sym::<InfoIntFn>("get_num_rows")(board_id, PRESET_DEFAULT, &mut v)
        })?;
        Ok(v as usize)
    }

    pub fn emg_channels(&self, board_id: i32) -> Result<Vec<usize>> {
        let mut buf = [0 as c_int; 512];
        let mut len = 0;
        let code =
            unsafe { self.sym::<ChannelsFn>("get_emg_channels")(board_id, PRESET_DEFAULT, buf.as_mut_ptr(), &mut len) };
        Self::check("get_emg_channels", code)?;
        Ok(buf[..len as usize].iter().map(|&c| c as usize).collect())
    }
}

/// Latest processed values, shared between the stream thread and readers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    pub envelope: Vec<f64>,
    pub normalized: Vec<f64>,
    pub active: Vec<bool>,
    pub calibrating: bool,
    /// Samples processed per channel since the stream started.
    pub samples: u64,
    /// Set if the stream thread stopped on an error.
    pub error: Option<Error>,
}

enum Command {
    StartCalibration,
    FinishCalibration,
    SetRange(usize, Range),
    SetThresholds(f64, f64),
}

struct Shared {
    snapshot: Mutex<Snapshot>,
    commands: Mutex<Vec<Command>>,
    ranges: Mutex<Vec<Option<Range>>>,
    stop: AtomicBool,
}

/// An open, streaming board. Stops and releases the board when dropped.
pub struct Session {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    channels: usize,
    sample_rate: f64,
}

impl Session {
    /// Prepare the board, start streaming and process its EMG channels.
    /// `emg` overrides the processing settings; its sample rate is replaced by
    /// the board's.
    pub fn start(bf: Arc<BrainFlow>, board_id: i32, params: &InputParams, emg: Option<EmgConfig>) -> Result<Session> {
        let json = CString::new(params.to_json()).map_err(|_| Error::InvalidArgument("params contain a NUL byte"))?;
        let rate = bf.sampling_rate(board_id)?;
        let rows = bf.num_rows(board_id)?;
        let emg_rows = bf.emg_channels(board_id)?;
        if emg_rows.is_empty() {
            return Err(Error::NoChannels);
        }
        let sample_rate = rate as f64;
        let config = EmgConfig {
            sample_rate,
            ..emg.unwrap_or_else(|| EmgConfig::new(sample_rate))
        };

        unsafe {
            BrainFlow::check(
                "prepare_session",
                bf.sym::<SessionFn>("prepare_session")(board_id, json.as_ptr()),
            )?;
            let empty = CString::default();
            let code = bf.sym::<StartStreamFn>("start_stream")(BUFFER_SIZE, empty.as_ptr(), board_id, json.as_ptr());
            if code != STATUS_OK {
                bf.sym::<SessionFn>("release_session")(board_id, json.as_ptr());
                return Err(Error::BrainFlow {
                    call: "start_stream",
                    code,
                });
            }
        }

        let n = emg_rows.len();
        let shared = Arc::new(Shared {
            snapshot: Mutex::new(Snapshot {
                envelope: vec![0.0; n],
                normalized: vec![0.0; n],
                active: vec![false; n],
                ..Snapshot::default()
            }),
            commands: Mutex::new(Vec::new()),
            ranges: Mutex::new(vec![None; n]),
            stop: AtomicBool::new(false),
        });
        let worker = Worker {
            bf,
            board_id,
            json,
            rows,
            emg_rows,
            channels: vec![EmgChannel::new(config); n],
            shared: shared.clone(),
        };
        let thread = thread::Builder::new()
            .name("biosignals-stream".into())
            .spawn(move || worker.run())
            .map_err(|_| Error::InvalidArgument("couldn't start stream thread"))?;
        Ok(Session {
            shared,
            thread: Some(thread),
            channels: n,
            sample_rate,
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.snapshot.lock().unwrap().clone()
    }

    pub fn start_calibration(&self) {
        self.shared.commands.lock().unwrap().push(Command::StartCalibration);
    }

    pub fn finish_calibration(&self) {
        self.shared.commands.lock().unwrap().push(Command::FinishCalibration);
    }

    /// Calibrated ranges per channel, None where calibration hasn't succeeded.
    pub fn ranges(&self) -> Vec<Option<Range>> {
        self.shared.ranges.lock().unwrap().clone()
    }

    pub fn set_range(&self, channel: usize, range: Range) -> Result<()> {
        if channel >= self.channels {
            return Err(Error::InvalidArgument("channel out of range"));
        }
        self.shared
            .commands
            .lock()
            .unwrap()
            .push(Command::SetRange(channel, range));
        Ok(())
    }

    /// Change the normalised on/off levels on every channel.
    pub fn set_thresholds(&self, on: f64, off: f64) {
        self.shared
            .commands
            .lock()
            .unwrap()
            .push(Command::SetThresholds(on, off));
    }

    /// Stop streaming and release the board.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Worker {
    bf: Arc<BrainFlow>,
    board_id: i32,
    json: CString,
    rows: usize,
    emg_rows: Vec<usize>,
    channels: Vec<EmgChannel>,
    shared: Arc<Shared>,
}

impl Worker {
    fn run(mut self) {
        let mut buf = Vec::new();
        while !self.shared.stop.load(Ordering::Relaxed) {
            if let Err(e) = self.poll(&mut buf) {
                self.shared.snapshot.lock().unwrap().error = Some(e);
                break;
            }
            thread::sleep(POLL);
        }
        unsafe {
            self.bf.sym::<SessionFn>("stop_stream")(self.board_id, self.json.as_ptr());
            self.bf.sym::<SessionFn>("release_session")(self.board_id, self.json.as_ptr());
        }
    }

    fn poll(&mut self, buf: &mut Vec<f64>) -> Result<()> {
        self.apply_commands();
        let mut count = 0;
        let code = unsafe {
            self.bf.sym::<DataCountFn>("get_board_data_count")(
                PRESET_DEFAULT,
                &mut count,
                self.board_id,
                self.json.as_ptr(),
            )
        };
        BrainFlow::check("get_board_data_count", code)?;
        if count <= 0 {
            return Ok(());
        }
        let count = count as usize;
        buf.resize(self.rows * count, 0.0);
        let code = unsafe {
            self.bf.sym::<GetDataFn>("get_board_data")(
                count as c_int,
                PRESET_DEFAULT,
                buf.as_mut_ptr(),
                self.board_id,
                self.json.as_ptr(),
            )
        };
        BrainFlow::check("get_board_data", code)?;

        // row-major: row r holds samples r*count .. (r+1)*count
        for (ch, &row) in self.channels.iter_mut().zip(&self.emg_rows) {
            ch.push_all(&buf[row * count..(row + 1) * count]);
        }

        let mut snap = self.shared.snapshot.lock().unwrap();
        for (i, ch) in self.channels.iter().enumerate() {
            snap.envelope[i] = ch.envelope();
            snap.normalized[i] = ch.normalized();
            snap.active[i] = ch.is_active();
        }
        snap.calibrating = self.channels.iter().any(EmgChannel::is_calibrating);
        snap.samples += count as u64;
        Ok(())
    }

    fn apply_commands(&mut self) {
        let commands = std::mem::take(&mut *self.shared.commands.lock().unwrap());
        for cmd in commands {
            match cmd {
                Command::StartCalibration => self.channels.iter_mut().for_each(EmgChannel::start_calibration),
                Command::FinishCalibration => {
                    let mut ranges = self.shared.ranges.lock().unwrap();
                    for (i, ch) in self.channels.iter_mut().enumerate() {
                        if let Some(r) = ch.finish_calibration() {
                            ranges[i] = Some(r);
                        }
                    }
                }
                Command::SetRange(i, r) => {
                    self.channels[i].set_range(r);
                    self.shared.ranges.lock().unwrap()[i] = Some(r);
                }
                Command::SetThresholds(on, off) => {
                    for ch in &mut self.channels {
                        ch.set_thresholds(on, off);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_has_every_key_brainflow_reads() {
        let json = InputParams {
            serial_port: "COM3".into(),
            ..Default::default()
        }
        .to_json();
        for key in [
            "serial_port",
            "ip_protocol",
            "ip_port",
            "ip_port_aux",
            "ip_port_anc",
            "other_info",
            "mac_address",
            "ip_address",
            "ip_address_aux",
            "ip_address_anc",
            "timeout",
            "serial_number",
            "file",
            "file_aux",
            "file_anc",
            "master_board",
        ] {
            assert!(json.contains(&format!("\"{key}\":")), "missing {key}: {json}");
        }
        assert!(json.contains("\"serial_port\":\"COM3\""));
    }

    #[test]
    fn json_escapes_strings() {
        let json = InputParams {
            serial_port: "a\"b\\c\n".into(),
            ..Default::default()
        }
        .to_json();
        assert!(json.contains(r#""serial_port":"a\"b\\c\u000a""#), "{json}");
    }

    #[test]
    fn missing_library_is_an_error() {
        let err = BrainFlow::load("/definitely/not/here/libBoardController.so")
            .err()
            .unwrap();
        assert!(matches!(err, Error::Library(_)));
    }
}
