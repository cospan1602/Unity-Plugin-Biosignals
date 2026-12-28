//! Streams from BrainFlow's synthetic board, which needs no hardware.
//! Set BRAINFLOW_LIB to the path of libBoardController (.so/.dylib/.dll);
//! the test is skipped without it.

use biosignals_core::{BrainFlow, InputParams, Session, SYNTHETIC_BOARD};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

// BrainFlow allows one session per board, so these tests take turns.
static BOARD: Mutex<()> = Mutex::new(());

fn brainflow() -> Option<(Arc<BrainFlow>, MutexGuard<'static, ()>)> {
    let guard = BOARD.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(path) = std::env::var("BRAINFLOW_LIB") else {
        eprintln!("BRAINFLOW_LIB not set, skipping");
        return None;
    };
    Some((Arc::new(BrainFlow::load(path).expect("couldn't load BrainFlow")), guard))
}

#[test]
fn streams_and_processes_synthetic_emg() {
    let Some((bf, _board)) = brainflow() else { return };
    let rate = bf.sampling_rate(SYNTHETIC_BOARD).unwrap();
    let session = Session::start(bf, SYNTHETIC_BOARD, &InputParams::default(), None).unwrap();
    assert!(session.channels() > 0);
    assert_eq!(session.sample_rate(), rate as f64);

    let started = Instant::now();
    std::thread::sleep(Duration::from_secs(2));
    let snap = session.snapshot();
    let elapsed = started.elapsed().as_secs_f64();

    assert_eq!(snap.error, None);
    // every sample the board produced was processed, give or take one poll
    let expected = elapsed * rate as f64;
    assert!(
        (snap.samples as f64) > expected * 0.8 && (snap.samples as f64) < expected * 1.2,
        "{} samples in {elapsed:.2}s at {rate} Hz",
        snap.samples
    );
    assert_eq!(snap.envelope.len(), session.channels());
    for (i, &e) in snap.envelope.iter().enumerate() {
        assert!(e.is_finite() && e > 0.0, "channel {i} envelope {e}");
    }
    for &n in &snap.normalized {
        assert!((0.0..=1.0).contains(&n));
    }
    session.stop();
}

#[test]
fn calibrates_on_synthetic_data() {
    let Some((bf, _board)) = brainflow() else { return };
    let session = Session::start(bf, SYNTHETIC_BOARD, &InputParams::default(), None).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    session.start_calibration();
    std::thread::sleep(Duration::from_secs(2));
    assert!(session.snapshot().calibrating);
    session.finish_calibration();
    std::thread::sleep(Duration::from_millis(100));
    let snap = session.snapshot();
    assert!(!snap.calibrating);
    let ranges = session.ranges();
    assert!(ranges.iter().all(Option::is_some), "{ranges:?}");
    for r in ranges.into_iter().flatten() {
        assert!(r.max > r.rest);
    }
}

#[test]
fn session_can_be_reopened() {
    let Some((bf, _board)) = brainflow() else { return };
    for _ in 0..2 {
        let s = Session::start(bf.clone(), SYNTHETIC_BOARD, &InputParams::default(), None).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(s.snapshot().samples > 0);
        drop(s);
    }
}

#[test]
fn second_session_on_the_same_board_is_refused() {
    let Some((bf, _board)) = brainflow() else { return };
    let first = Session::start(bf.clone(), SYNTHETIC_BOARD, &InputParams::default(), None).unwrap();
    let err = Session::start(bf, SYNTHETIC_BOARD, &InputParams::default(), None)
        .err()
        .unwrap();
    assert_eq!(
        err,
        biosignals_core::Error::BrainFlow {
            call: "prepare_session",
            code: 16
        }
    );
    // the first session keeps working
    std::thread::sleep(Duration::from_millis(200));
    assert!(first.snapshot().samples > 0);
}

#[test]
fn c_interface_streams_synthetic_board() {
    use biosignals_core::ffi::*;
    use std::ffi::CString;
    use std::ptr;
    let Some((_bf, _board)) = brainflow() else { return };
    let path = CString::new(std::env::var("BRAINFLOW_LIB").unwrap()).unwrap();
    unsafe {
        let bf = bsig_brainflow_load(path.as_ptr());
        assert!(!bf.is_null());
        let (mut rate, mut channels) = (0, 0);
        assert_eq!(bsig_board_info(bf, SYNTHETIC_BOARD, &mut rate, &mut channels), 0);
        assert!(rate > 0 && channels > 1);

        let config = BsigEmgConfig {
            highpass_hz: 20.0,
            lowpass_hz: 120.0,
            mains_hz: 50.0,
            window_s: 0.2,
            on_threshold: 0.4,
            off_threshold: 0.3,
        };
        let s = bsig_session_start(bf, SYNTHETIC_BOARD, ptr::null(), &config);
        assert!(!s.is_null());
        // the session keeps BrainFlow loaded after the handle is freed
        bsig_brainflow_free(bf);
        assert_eq!(bsig_session_channels(s), channels);
        assert_eq!(bsig_session_sample_rate(s), rate as f64);

        std::thread::sleep(Duration::from_millis(500));
        let n = channels as usize;
        let (mut env, mut norm, mut active) = (vec![-1f32; n], vec![-1f32; n], vec![9u8; n]);
        let (mut samples, mut calibrating) = (0i64, 9u8);
        let code = bsig_session_read(
            s,
            env.as_mut_ptr(),
            norm.as_mut_ptr(),
            active.as_mut_ptr(),
            channels,
            &mut samples,
            &mut calibrating,
        );
        assert_eq!(code, 0);
        assert!(samples > 0);
        assert_eq!(calibrating, 0);
        assert!(env.iter().all(|&e| e > 0.0));
        assert!(norm.iter().all(|&v| (0.0..=1.0).contains(&v)));
        assert!(active.iter().all(|&a| a <= 1));

        assert_eq!(bsig_session_set_range(s, 0, 1.0, 2.0), 0);
        assert_eq!(bsig_session_set_range(s, 0, 2.0, 1.0), -1);
        assert_eq!(bsig_session_set_range(s, channels, 1.0, 2.0), -1);
        assert_eq!(bsig_session_set_thresholds(s, 0.5, 0.4), 0);
        std::thread::sleep(Duration::from_millis(50));
        let (mut rest, mut max) = (0.0, 0.0);
        assert_eq!(bsig_session_get_range(s, 0, &mut rest, &mut max), 1);
        assert_eq!((rest, max), (1.0, 2.0));
        // the synthetic board has 8+ EMG channels; channel 1 hasn't been given a range
        assert_eq!(bsig_session_get_range(s, 1, ptr::null_mut(), ptr::null_mut()), 0);
        assert_eq!(bsig_session_get_range(s, -1, ptr::null_mut(), ptr::null_mut()), -1);
        bsig_session_stop(s);
    }
}
