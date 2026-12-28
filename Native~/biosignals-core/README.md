# biosignals-core

The Rust side of the plugin: real-time EMG processing on top of BrainFlow.
Unity ignores this folder (it ends in `~`).

- `src/dsp.rs`: streaming filters (high-pass, mains notch, low-pass), RMS
  envelope, calibration and on/off with hysteresis. Works one sample at a time,
  so the output doesn't depend on chunk size or frame rate.
- `src/board.rs`: loads BrainFlow's BoardController library at runtime and
  streams a board on a background thread.

## Tests

```bash
cargo test
```

The BrainFlow tests stream from the synthetic board and need BrainFlow's
compiled library (from the `compiled_libs.tar` release asset):

```bash
BRAINFLOW_LIB=/path/to/libBoardController.so cargo test
```

Without `BRAINFLOW_LIB` they are skipped.
