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
