//! Streaming EMG processing, one sample at a time.
//!
//! Raw EMG from an OpenBCI board is a few microvolts of muscle activity riding
//! on a DC offset that can be thousands of times larger, plus mains hum. To get
//! a usable "how hard is this muscle working" value:
//!
//! 1. high-pass at ~20 Hz: removes the offset, drift and movement artifacts
//! 2. notch out mains (50 or 60 Hz) and its harmonics
//! 3. low-pass below Nyquist: keeps the EMG band (20 Hz up to ~120 Hz on a
//!    250 Hz board)
//! 4. RMS over a fixed time window: the envelope, i.e. muscle effort
//! 5. normalise between a calibrated rest and maximum level
//! 6. on/off with hysteresis, so a value sitting at the threshold doesn't flicker
//!
//! Every filter keeps its state between calls, so feeding a stream in chunks of
//! any size gives exactly the same output as feeding it all at once. All time
//! constants are in seconds of signal, not frames, so the output doesn't depend
//! on the game's frame rate.

use std::f64::consts::PI;

/// Second-order IIR section (transposed direct form II), coefficients from
/// Robert Bristow-Johnson's Audio EQ Cookbook.
#[derive(Clone, Debug)]
pub struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn from_raw(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Biquad {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn highpass(fs: f64, f0: f64, q: f64) -> Self {
        let w = 2.0 * PI * f0 / fs;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        Self::from_raw(
            (1.0 + cos) / 2.0,
            -(1.0 + cos),
            (1.0 + cos) / 2.0,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        )
    }

    pub fn lowpass(fs: f64, f0: f64, q: f64) -> Self {
        let w = 2.0 * PI * f0 / fs;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        Self::from_raw(
            (1.0 - cos) / 2.0,
            1.0 - cos,
            (1.0 - cos) / 2.0,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        )
    }

    pub fn notch(fs: f64, f0: f64, q: f64) -> Self {
        let w = 2.0 * PI * f0 / fs;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        Self::from_raw(1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// Q values of the two sections of a 4th-order Butterworth filter.
const BUTTER4_Q: [f64; 2] = [0.541_196_100_146_197, 1.306_562_964_876_376_5];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmgConfig {
    pub sample_rate: f64,
    /// High-pass corner in Hz.
    pub highpass_hz: f64,
    /// Low-pass corner in Hz. Clamped to 45% of the sample rate.
    pub lowpass_hz: f64,
    /// Mains frequency (50 or 60), or 0 for no notch.
    pub mains_hz: f64,
    /// RMS window in seconds.
    pub window_s: f64,
    /// Normalised level that switches the channel on.
    pub on_threshold: f64,
    /// Normalised level that switches it off again (below `on_threshold`).
    pub off_threshold: f64,
}

impl EmgConfig {
    pub fn new(sample_rate: f64) -> Self {
        EmgConfig {
            sample_rate,
            highpass_hz: 20.0,
            lowpass_hz: 450.0,
            mains_hz: 60.0,
            window_s: 0.1,
            on_threshold: 0.3,
            off_threshold: 0.2,
        }
    }
}

/// Moving RMS over a fixed number of samples.
#[derive(Clone, Debug)]
struct MovingRms {
    buf: Vec<f64>,
    pos: usize,
    filled: usize,
    sum: f64,
}

impl MovingRms {
    fn new(len: usize) -> Self {
        MovingRms {
            buf: vec![0.0; len.max(1)],
            pos: 0,
            filled: 0,
            sum: 0.0,
        }
    }

    fn push(&mut self, x: f64) -> f64 {
        let sq = x * x;
        self.sum += sq - self.buf[self.pos];
        self.buf[self.pos] = sq;
        self.pos += 1;
        if self.pos == self.buf.len() {
            self.pos = 0;
            // re-sum once per window so floating-point error can't build up
            self.sum = self.buf.iter().sum();
        }
        self.filled = (self.filled + 1).min(self.buf.len());
        (self.sum.max(0.0) / self.filled as f64).sqrt()
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.pos = 0;
        self.filled = 0;
        self.sum = 0.0;
    }
}

/// Rest and maximum envelope levels, from calibration or set by hand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub rest: f64,
    pub max: f64,
}

/// One EMG channel: filters, envelope, normalisation and on/off state.
#[derive(Clone, Debug)]
pub struct EmgChannel {
    config: EmgConfig,
    filters: Vec<Biquad>,
    /// First sample seen. Subtracting it means the filters start as if the
    /// board's DC offset had always been there, instead of ringing from a
    /// jump of thousands of microvolts at the first sample.
    offset: Option<f64>,
    rms: MovingRms,
    range: Range,
    calibration: Option<Vec<f64>>,
    envelope: f64,
    active: bool,
}

impl EmgChannel {
    pub fn new(config: EmgConfig) -> Self {
        let fs = config.sample_rate;
        assert!(fs > 0.0, "sample rate must be positive");
        let nyquist = fs / 2.0;
        let mut filters = Vec::new();
        for q in BUTTER4_Q {
            filters.push(Biquad::highpass(fs, config.highpass_hz, q));
        }
        if config.mains_hz > 0.0 {
            let mut f = config.mains_hz;
            while f < nyquist * 0.95 {
                filters.push(Biquad::notch(fs, f, 30.0));
                f += config.mains_hz;
            }
        }
        let lowpass = config.lowpass_hz.min(fs * 0.45);
        if lowpass > config.highpass_hz {
            for q in BUTTER4_Q {
                filters.push(Biquad::lowpass(fs, lowpass, q));
            }
        }
        let window = (config.window_s * fs).round() as usize;
        EmgChannel {
            config,
            filters,
            offset: None,
            rms: MovingRms::new(window),
            // A rough default in microvolts until calibrated.
            range: Range { rest: 5.0, max: 100.0 },
            calibration: None,
            envelope: 0.0,
            active: false,
        }
    }

    pub fn config(&self) -> &EmgConfig {
        &self.config
    }

    /// Band-passed sample, before the envelope. Mostly useful for tests and plots.
    pub fn filter(&mut self, x: f64) -> f64 {
        let offset = *self.offset.get_or_insert(x);
        self.filters.iter_mut().fold(x - offset, |v, f| f.process(v))
    }

    /// Feed one raw sample; returns the envelope.
    pub fn push(&mut self, x: f64) -> f64 {
        let filtered = self.filter(x);
        self.envelope = self.rms.push(filtered);
        if let Some(cal) = &mut self.calibration {
            cal.push(self.envelope);
        }
        self.update_active();
        self.envelope
    }

    fn update_active(&mut self) {
        let level = self.normalized();
        if self.active {
            if level < self.config.off_threshold {
                self.active = false;
            }
        } else if level >= self.config.on_threshold {
            self.active = true;
        }
    }

    pub fn push_all(&mut self, xs: &[f64]) {
        for &x in xs {
            self.push(x);
        }
    }

    /// Muscle effort as an RMS amplitude, in the input's units (microvolts for OpenBCI).
    pub fn envelope(&self) -> f64 {
        self.envelope
    }

    /// Effort between rest (0) and the calibrated maximum (1).
    pub fn normalized(&self) -> f64 {
        let span = self.range.max - self.range.rest;
        if span <= 0.0 {
            return 0.0;
        }
        ((self.envelope - self.range.rest) / span).clamp(0.0, 1.0)
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn range(&self) -> Range {
        self.range
    }

    pub fn set_range(&mut self, range: Range) {
        self.range = range;
    }

    /// Change the on/off levels. `off` is capped at `on`.
    pub fn set_thresholds(&mut self, on: f64, off: f64) {
        self.config.on_threshold = on.clamp(0.0, 1.0);
        self.config.off_threshold = off.clamp(0.0, self.config.on_threshold);
        self.update_active();
    }

    /// Start recording envelope values. Relax, then flex hard, then call
    /// `finish_calibration`.
    pub fn start_calibration(&mut self) {
        self.calibration = Some(Vec::new());
    }

    pub fn is_calibrating(&self) -> bool {
        self.calibration.is_some()
    }

    /// Sets rest to the 10th percentile and max to the 95th percentile of the
    /// envelope seen since `start_calibration`. Percentiles rather than min/max,
    /// so a single spike or dropout doesn't decide the range. Returns the new
    /// range, or None if there was too little data or no difference between
    /// rest and flex.
    pub fn finish_calibration(&mut self) -> Option<Range> {
        let mut values = self.calibration.take()?;
        if values.len() < 2 {
            return None;
        }
        values.sort_by(f64::total_cmp);
        let at = |p: f64| values[((values.len() - 1) as f64 * p).round() as usize];
        let range = Range {
            rest: at(0.10),
            max: at(0.95),
        };
        if range.max <= range.rest {
            return None;
        }
        self.range = range;
        Some(range)
    }

    pub fn reset(&mut self) {
        self.filters.iter_mut().for_each(Biquad::reset);
        self.offset = None;
        self.rms.reset();
        self.envelope = 0.0;
        self.active = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 250.0;

    fn sine(hz: f64, amp: f64, secs: f64) -> Vec<f64> {
        (0..(secs * FS) as usize)
            .map(|i| amp * (2.0 * PI * hz * i as f64 / FS).sin())
            .collect()
    }

    fn rms(xs: &[f64]) -> f64 {
        (xs.iter().map(|x| x * x).sum::<f64>() / xs.len() as f64).sqrt()
    }

    /// Steady-state gain of the whole filter chain at one frequency.
    fn gain(config: EmgConfig, hz: f64) -> f64 {
        let mut ch = EmgChannel::new(config);
        let input = sine(hz, 1.0, 4.0);
        let out: Vec<f64> = input.iter().map(|&x| ch.filter(x)).collect();
        let tail = out.len() / 2;
        rms(&out[tail..]) / rms(&input[tail..])
    }

    #[test]
    fn passes_emg_band() {
        let c = EmgConfig::new(FS);
        for hz in [40.0, 70.0, 90.0] {
            let g = gain(c, hz);
            assert!(g > 0.8 && g < 1.1, "{hz} Hz gain {g}");
        }
    }

    #[test]
    fn rejects_offset_drift_and_mains() {
        let c = EmgConfig::new(FS);
        assert!(gain(c, 1.0) < 0.001, "drift");
        assert!(gain(c, 60.0) < 0.05, "60 Hz");
        let eu = EmgConfig { mains_hz: 50.0, ..c };
        assert!(gain(eu, 50.0) < 0.05, "50 Hz");
        // and the 60 Hz notch shouldn't take out 50 Hz signal
        assert!(gain(c, 50.0) > 0.7);
    }

    #[test]
    fn dc_offset_reads_as_rest() {
        let mut ch = EmgChannel::new(EmgConfig::new(FS));
        ch.push_all(&vec![-40_000.0; (3.0 * FS) as usize]);
        assert!(ch.envelope() < 1.0, "envelope {}", ch.envelope());
        assert_eq!(ch.normalized(), 0.0);
        assert!(!ch.is_active());
    }

    #[test]
    fn chunk_size_does_not_change_output() {
        let x: Vec<f64> = (0..2000).map(|i| ((i * 7919) % 211) as f64 - 100.0 + 3000.0).collect();
        let mut whole = EmgChannel::new(EmgConfig::new(FS));
        let a: Vec<f64> = x.iter().map(|&v| whole.push(v)).collect();
        let mut chunked = EmgChannel::new(EmgConfig::new(FS));
        let mut b = Vec::new();
        for chunk in x.chunks(3) {
            for &v in chunk {
                b.push(chunked.push(v));
            }
        }
        assert_eq!(a, b);
    }

    /// Pseudo-random noise in -1..1, standing in for muscle activity.
    fn noise(n: usize, seed: &mut u64) -> Vec<f64> {
        (0..n)
            .map(|_| {
                *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                ((*seed >> 33) as f64 / (1u64 << 31) as f64) * 2.0 - 1.0
            })
            .collect()
    }

    #[test]
    fn envelope_follows_a_flex() {
        let mut seed = 1;
        let mut ch = EmgChannel::new(EmgConfig::new(FS));
        ch.set_range(Range { rest: 2.0, max: 60.0 });
        let n = FS as usize;
        let offset = 5000.0;
        let hum = sine(60.0, 30.0, 3.0);
        let mut signal = Vec::new();
        for (i, v) in noise(3 * n, &mut seed).into_iter().enumerate() {
            let effort = if (n..2 * n).contains(&i) { 120.0 } else { 1.0 };
            signal.push(offset + hum[i] + effort * v);
        }
        let mut env = Vec::new();
        let mut active = Vec::new();
        for &x in &signal {
            env.push(ch.push(x));
            active.push(ch.is_active());
        }
        let rest = rms(&env[n / 2..n]);
        let flex = rms(&env[n + n / 4..2 * n]);
        assert!(rest < 5.0, "rest envelope {rest}");
        assert!(flex > 40.0, "flex envelope {flex}");
        // on within 100 ms of the flex starting, off within 200 ms of it ending
        let on = active[n..].iter().position(|&a| a).unwrap();
        let off = active[2 * n..].iter().position(|&a| !a).unwrap();
        assert!(on < (0.1 * FS) as usize, "switched on after {on} samples");
        assert!(off < (0.2 * FS) as usize, "switched off after {off} samples");
        assert!(!active[n / 2..n].iter().any(|&a| a), "active while resting");
    }

    #[test]
    fn hysteresis_stops_flicker() {
        let mut ch = EmgChannel::new(EmgConfig::new(FS));
        ch.set_range(Range { rest: 0.0, max: 1.0 });
        let mut flips = 0;
        let mut was = false;
        let mut seed = 7;
        // hover around the on threshold (0.3) with jitter smaller than the 0.1 gap
        for v in noise(5 * FS as usize, &mut seed) {
            let level = 0.3 + 0.04 * v;
            ch.envelope = level;
            ch.update_active();
            if ch.active != was {
                flips += 1;
                was = ch.active;
            }
        }
        assert_eq!(flips, 1, "should switch on once and stay on");
    }

    #[test]
    fn thresholds_can_change_while_running() {
        let mut ch = EmgChannel::new(EmgConfig::new(FS));
        ch.set_range(Range { rest: 0.0, max: 1.0 });
        ch.envelope = 0.5;
        ch.update_active();
        assert!(ch.is_active());
        ch.set_thresholds(0.8, 0.9);
        assert_eq!(ch.config().off_threshold, 0.8, "off is capped at on");
        assert!(!ch.is_active(), "0.5 is now below off");
    }

    #[test]
    fn calibration_uses_percentiles() {
        let mut seed = 3;
        let mut ch = EmgChannel::new(EmgConfig::new(FS));
        ch.start_calibration();
        let n = 2 * FS as usize;
        for v in noise(n, &mut seed) {
            ch.push(1000.0 + 2.0 * v);
        }
        for v in noise(n, &mut seed) {
            ch.push(1000.0 + 80.0 * v);
        }
        // one big spike shouldn't set the max
        ch.push(1_000_000.0);
        let range = ch.finish_calibration().expect("calibration failed");
        assert!(range.rest < 5.0, "{range:?}");
        assert!(range.max > 25.0 && range.max < 80.0, "{range:?}");
        assert!(!ch.is_calibrating());
    }

    #[test]
    fn calibration_without_effort_fails() {
        let mut ch = EmgChannel::new(EmgConfig::new(FS));
        ch.start_calibration();
        ch.push_all(&vec![0.0; 500]);
        assert_eq!(ch.finish_calibration(), None);
        assert_eq!(ch.range(), Range { rest: 5.0, max: 100.0 });
    }

    #[test]
    fn works_at_other_sample_rates() {
        for fs in [200.0, 500.0, 1000.0] {
            let c = EmgConfig::new(fs);
            let mut ch = EmgChannel::new(c);
            let input: Vec<f64> = (0..(4.0 * fs) as usize)
                .map(|i| (2.0 * PI * 80.0 * i as f64 / fs).sin())
                .collect();
            let out: Vec<f64> = input.iter().map(|&x| ch.filter(x)).collect();
            let g = rms(&out[out.len() / 2..]) / rms(&input[input.len() / 2..]);
            assert!(g > 0.8 && g < 1.1, "{fs} Hz: gain {g}");
        }
    }
}
