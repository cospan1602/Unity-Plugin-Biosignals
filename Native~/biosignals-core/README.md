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

## Using a local build in Unity

Releases bundle everything into `Runtime/Plugins` automatically
(`.github/workflows/release.yml`). To do the same by hand for your platform:

```bash
cargo build --release
mkdir -p /tmp/core/linux-x86_64        # or windows-x86_64 / macos
cp target/release/libbiosignals_core.so /tmp/core/linux-x86_64/
# compiled_libs.tar is on https://github.com/brainflow-dev/brainflow/releases
python3 ../package_plugins.py --core /tmp/core --brainflow-tar compiled_libs.tar --out ../../Runtime/Plugins
```
