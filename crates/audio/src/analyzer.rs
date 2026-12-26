use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::f32::consts::PI;
use std::sync::Arc;
use std::time::Instant;

pub const FFT_SIZE: usize = 1024;
pub const DEFAULT_BANDS: usize = 32;
pub const DEFAULT_WAVEFORM_POINTS: usize = 64;

/// Nominal 60 FPS frame interval used to normalize attack/decay ballistics.
const NOMINAL_DT_SECS: f32 = 1.0 / 60.0;
/// Fast attack blend per 60 FPS frame (higher = snappier rise).
const ATTACK_ALPHA_60HZ: f32 = 0.72;
/// Smooth exponential decay retention per 60 FPS frame (higher = slower, silkier fall).
const DECAY_RETENTION_60HZ: f32 = 0.88;
/// O(N) cava/monstercat-style neighbor falloff factor (`0.0..1.0`).
const MONSTERCAT_FALLOFF: f32 = 0.68;
/// Floor for adaptive auto-gain envelope so silence never amplifies noise floor.
const AUTO_GAIN_FLOOR: f32 = 0.18;

/// Snapshot of real-time audio visualization data at the playback cursor.
#[derive(Debug, Clone)]
pub struct AudioSnapshot {
    /// Downsampled mono PCM waveform in `[-1.0, 1.0]`.
    pub waveform: Vec<f32>,
    /// Log-spaced normalized FFT spectrum bars in `[0.0, 1.0]`.
    pub spectrum: Vec<f32>,
    /// Slowly decaying peak-hold values per band in `[0.0, 1.0]`.
    pub peak_spectrum: Vec<f32>,
    pub rms: f32,
    pub peak: f32,
    pub sample_rate: u32,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub is_playing: bool,
}

impl Default for AudioSnapshot {
    fn default() -> Self {
        Self {
            waveform: vec![0.0; DEFAULT_WAVEFORM_POINTS],
            spectrum: vec![0.0; DEFAULT_BANDS],
            peak_spectrum: vec![0.0; DEFAULT_BANDS],
            rms: 0.0,
            peak: 0.0,
            sample_rate: 44_100,
            position_ms: 0,
            duration_ms: 0,
            is_playing: false,
        }
    }
}

/// Real-time FFT & waveform analyzer powered by `rustfft`.
pub struct Analyzer {
    fft_size: usize,
    bands: usize,
    waveform_points: usize,
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
    fft_scratch: Vec<Complex<f32>>,
    bin_ranges: Vec<std::ops::Range<usize>>,
    /// Sliding ring-style history holding the most recent `fft_size` mono samples.
    sliding_pcm: Vec<f32>,
    prev_spectrum: Vec<f32>,
    peak_hold: Vec<f32>,
    fall_vel: Vec<f32>,
    rolling_peak: f32,
    scratch_raw: Vec<f32>,
    scratch_spatial: Vec<f32>,
    fft_buf: Vec<Complex<f32>>,
    magnitudes: Vec<f32>,
    last_analyze_at: Option<Instant>,
}

impl Analyzer {
    pub fn new(fft_size: usize, bands: usize, waveform_points: usize) -> Self {
        let fft_size = fft_size.max(64);
        let bands = bands.max(4);
        let waveform_points = waveform_points.max(8);
        let window = (0..fft_size)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / (fft_size - 1) as f32).cos()))
            .collect();
        let fft = FftPlanner::<f32>::new().plan_fft_forward(fft_size);
        let fft_scratch = vec![Complex::default(); fft.get_inplace_scratch_len()];
        let nyquist = fft_size / 2;
        let ratio = ((nyquist - 1) as f32).powf(1.0 / bands as f32);
        let bin_ranges = (0..bands)
            .map(|b| {
                let lo = (ratio.powi(b as i32).floor() as usize).min(nyquist - 1);
                let hi = (ratio.powi(b as i32 + 1).ceil() as usize).clamp(lo + 1, nyquist);
                lo..hi
            })
            .collect();
        Self {
            fft_size,
            bands,
            waveform_points,
            window,
            fft,
            fft_scratch,
            bin_ranges,
            sliding_pcm: vec![0.0; fft_size],
            prev_spectrum: vec![0.0; bands],
            peak_hold: vec![0.0; bands],
            fall_vel: vec![0.0; bands],
            rolling_peak: 0.72,
            scratch_raw: vec![0.0; bands],
            scratch_spatial: vec![0.0; bands],
            fft_buf: vec![Complex::new(0.0, 0.0); fft_size],
            magnitudes: vec![0.0; fft_size / 2],
            last_analyze_at: None,
        }
    }

    pub fn default_analyzer() -> Self {
        Self::new(FFT_SIZE, DEFAULT_BANDS, DEFAULT_WAVEFORM_POINTS)
    }

    /// Analyze mono PCM samples (`[-1.0, 1.0]`) using elapsed wall-clock `dt` and update `snapshot`.
    pub fn analyze(&mut self, samples: &[f32], sample_rate: u32, snapshot: &mut AudioSnapshot) {
        let now = Instant::now();
        let dt_secs = self
            .last_analyze_at
            .map(|prev| now.duration_since(prev).as_secs_f32())
            .unwrap_or(NOMINAL_DT_SECS);
        self.last_analyze_at = Some(now);
        self.analyze_with_dt(samples, sample_rate, dt_secs, snapshot);
    }

    /// Analyze mono PCM samples (`[-1.0, 1.0]`) with an explicit `dt_secs` delta time
    /// for frame-rate independent attack/decay ballistics (also convenient for deterministic tests).
    pub fn analyze_with_dt(
        &mut self,
        samples: &[f32],
        sample_rate: u32,
        dt_secs: f32,
        snapshot: &mut AudioSnapshot,
    ) {
        if samples.is_empty() {
            return;
        }

        // Update sliding overlapping PCM buffer with newest samples.
        if samples.len() >= self.fft_size {
            let start = samples.len() - self.fft_size;
            self.sliding_pcm.copy_from_slice(&samples[start..]);
        } else {
            let keep = self.fft_size - samples.len();
            self.sliding_pcm.copy_within(samples.len().., 0);
            self.sliding_pcm[keep..].copy_from_slice(samples);
        }

        // Waveform downsampling + RMS / Peak
        let mut rms_acc = 0.0f32;
        let mut peak = 0.0f32;
        for &s in samples {
            rms_acc += s * s;
            let a = s.abs();
            if a > peak {
                peak = a;
            }
        }
        snapshot.rms = (rms_acc / samples.len() as f32).sqrt();
        snapshot.peak = peak;
        snapshot.sample_rate = sample_rate;

        snapshot.waveform.clear();
        snapshot.waveform.reserve(self.waveform_points);
        let step = (self.sliding_pcm.len() as f32 / self.waveform_points as f32).max(1.0);
        for i in 0..self.waveform_points {
            let idx = ((i as f32 * step) as usize).min(self.sliding_pcm.len() - 1);
            snapshot
                .waveform
                .push(self.sliding_pcm[idx].clamp(-1.0, 1.0));
        }

        // Hann-windowed overlapping FFT (reuses pre-allocated buffers for zero per-frame allocs).
        for (dst, (&s, &w)) in self
            .fft_buf
            .iter_mut()
            .zip(self.sliding_pcm.iter().zip(self.window.iter()))
        {
            dst.re = s * w;
            dst.im = 0.0;
        }

        self.fft
            .process_with_scratch(&mut self.fft_buf, &mut self.fft_scratch);

        let nyquist_bins = self.fft_size / 2;
        let inv_norm = 1.0 / (self.fft_size as f32 * 0.5);
        for (dst, c) in self
            .magnitudes
            .iter_mut()
            .zip(self.fft_buf[..nyquist_bins].iter())
        {
            *dst = (c.re * c.re + c.im * c.im).sqrt() * inv_norm;
        }
        let magnitudes = &self.magnitudes;

        // Map bins logarithmically across `self.bands` bars with gentle high-frequency lift.
        let mut frame_max = 0.0f32;
        for (b, bins) in self.bin_ranges.iter().enumerate() {
            let mut m = 0.0f32;
            for &val in &magnitudes[bins.clone()] {
                if val > m {
                    m = val;
                }
            }
            // Convert magnitude to [0, 1] display level (-60dB..0dB) with subtle treble tilt.
            let db = 20.0 * (m.max(1e-6)).log10();
            let pos = b as f32 / (self.bands.saturating_sub(1).max(1)) as f32;
            let tilt_db = pos * 5.0;
            let norm = ((db + tilt_db + 60.0) / 60.0).clamp(0.0, 1.0);
            self.scratch_raw[b] = norm;
            if norm > frame_max {
                frame_max = norm;
            }
        }

        // 1. Adaptive auto-gain envelope (fast rise on loud peaks, gentle decay toward floor).
        let dt_clamped = dt_secs.clamp(0.004, 0.25);
        let frames = dt_clamped / NOMINAL_DT_SECS;
        if frame_max > self.rolling_peak {
            let rise = 1.0 - (1.0 - 0.35f32).powf(frames);
            self.rolling_peak += (frame_max - self.rolling_peak) * rise;
        } else {
            let fall = 0.985f32.powf(frames);
            self.rolling_peak = (self.rolling_peak * fall).max(AUTO_GAIN_FLOOR);
        }
        let inv_gain = (0.92 / self.rolling_peak.max(AUTO_GAIN_FLOOR)).clamp(0.85, 2.15);
        for b in 0..self.bands {
            self.scratch_raw[b] = (self.scratch_raw[b] * inv_gain).clamp(0.0, 1.0);
        }

        // 2. Gentle 3-tap smoothing + O(N) cava/monstercat neighbor falloff pass (zero alloc).
        for b in 0..self.bands {
            let left = if b > 0 {
                self.scratch_raw[b - 1]
            } else {
                self.scratch_raw[b]
            };
            let center = self.scratch_raw[b];
            let right = if b + 1 < self.bands {
                self.scratch_raw[b + 1]
            } else {
                self.scratch_raw[b]
            };
            self.scratch_spatial[b] = (left * 0.16 + center * 0.68 + right * 0.16).clamp(0.0, 1.0);
        }
        for b in 1..self.bands {
            let spread = self.scratch_spatial[b - 1] * MONSTERCAT_FALLOFF;
            if spread > self.scratch_spatial[b] {
                self.scratch_spatial[b] = spread;
            }
        }
        for b in (0..self.bands.saturating_sub(1)).rev() {
            let spread = self.scratch_spatial[b + 1] * MONSTERCAT_FALLOFF;
            if spread > self.scratch_spatial[b] {
                self.scratch_spatial[b] = spread;
            }
        }

        // 3. Time-normalized fast attack + natural gravity-style falloff.
        let attack_alpha = 1.0 - (1.0 - ATTACK_ALPHA_60HZ).powf(frames);
        let decay_keep = DECAY_RETENTION_60HZ.powf(frames);
        let gravity_accel = 0.0045 * frames;

        for b in 0..self.bands {
            let prev = self.prev_spectrum[b];
            let target = self.scratch_spatial[b];
            let smoothed = if target >= prev {
                self.fall_vel[b] = 0.0;
                prev + (target - prev) * attack_alpha
            } else {
                let vel = (self.fall_vel[b] + gravity_accel).min(0.085);
                self.fall_vel[b] = vel;
                (prev * decay_keep - vel * 0.35).max(target)
            }
            .clamp(0.0, 1.0);
            self.prev_spectrum[b] = smoothed;
        }

        let peak_drop = 0.008 * frames;
        for b in 0..self.bands {
            let val = self.prev_spectrum[b];
            if val >= self.peak_hold[b] {
                self.peak_hold[b] = val;
            } else {
                self.peak_hold[b] = (self.peak_hold[b] - peak_drop).max(val);
            }
        }
        snapshot.spectrum.clear();
        snapshot.spectrum.extend_from_slice(&self.prev_spectrum);
        snapshot.peak_spectrum.clear();
        snapshot.peak_spectrum.extend_from_slice(&self.peak_hold);
    }

    /// Utility returning the raw dominant frequency (Hz) in a PCM buffer (handy for tests).
    pub fn dominant_frequency(&mut self, samples: &[f32], sample_rate: u32) -> f32 {
        let mut buffer: Vec<Complex<f32>> = vec![Complex::new(0.0, 0.0); self.fft_size];
        let copy_len = samples.len().min(self.fft_size);
        for i in 0..copy_len {
            buffer[i].re = samples[i] * self.window[i];
        }
        self.fft
            .process_with_scratch(&mut buffer, &mut self.fft_scratch);

        let nyquist = self.fft_size / 2;
        let (peak_bin, _) = buffer[1..nyquist]
            .iter()
            .enumerate()
            .map(|(i, c)| (i + 1, c.norm()))
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .unwrap_or((0, 0.0));

        peak_bin as f32 * sample_rate as f32 / self.fft_size as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_detects_440hz_sine_wave_and_populates_snapshot() {
        let sample_rate = 44_100u32;
        let freq = 440.0f32;
        let samples: Vec<f32> = (0..FFT_SIZE)
            .map(|i| 0.8 * (2.0 * PI * freq * i as f32 / sample_rate as f32).sin())
            .collect();

        let mut analyzer = Analyzer::default_analyzer();
        let detected = analyzer.dominant_frequency(&samples, sample_rate);
        // Bin resolution at 44100/1024 is ~43.07 Hz.
        assert!(
            (detected - freq).abs() < 45.0,
            "expected ~440 Hz, got {} Hz",
            detected
        );

        let mut snap = AudioSnapshot::default();
        analyzer.analyze(&samples, sample_rate, &mut snap);
        assert_eq!(snap.waveform.len(), DEFAULT_WAVEFORM_POINTS);
        assert_eq!(snap.spectrum.len(), DEFAULT_BANDS);
        assert!(snap.rms > 0.5 && snap.rms < 0.65);
        assert!(snap.peak > 0.78 && snap.peak <= 0.81);
        assert!(snap.spectrum.iter().any(|&v| v > 0.5));
    }

    #[test]
    fn asymmetric_attack_and_exponential_decay_with_dt() {
        let sample_rate = 44_100u32;
        let freq = 440.0f32;
        let loud: Vec<f32> = (0..FFT_SIZE)
            .map(|i| 0.85 * (2.0 * PI * freq * i as f32 / sample_rate as f32).sin())
            .collect();
        let silence = vec![0.0f32; FFT_SIZE];

        let mut analyzer = Analyzer::default_analyzer();
        let mut snap = AudioSnapshot::default();

        // Single 16ms frame of loud impulse rises strongly (fast attack).
        analyzer.analyze_with_dt(&loud, sample_rate, 1.0 / 60.0, &mut snap);
        let peak_after_hit = snap.spectrum.iter().copied().fold(0.0f32, f32::max);
        assert!(
            peak_after_hit > 0.45,
            "fast attack should rise sharply, got {}",
            peak_after_hit
        );

        // Consecutive silent frames decay smoothly, never snapping to 0 in one frame.
        analyzer.analyze_with_dt(&silence, sample_rate, 1.0 / 60.0, &mut snap);
        let after_1 = snap.spectrum.iter().copied().fold(0.0f32, f32::max);
        assert!(
            after_1 > peak_after_hit * 0.70 && after_1 < peak_after_hit,
            "first decay frame should fall smoothly: peak={}, after_1={}",
            peak_after_hit,
            after_1
        );

        analyzer.analyze_with_dt(&silence, sample_rate, 1.0 / 60.0, &mut snap);
        let after_2 = snap.spectrum.iter().copied().fold(0.0f32, f32::max);
        assert!(
            after_2 > 0.0 && after_2 < after_1,
            "second decay frame should continue falling: after_1={}, after_2={}",
            after_1,
            after_2
        );
    }

    #[test]
    fn adaptive_auto_gain_and_monstercat_falloff_sculpt_spectrum() {
        let sample_rate = 44_100u32;
        let freq = 440.0f32;
        let quiet: Vec<f32> = (0..FFT_SIZE)
            .map(|i| 0.08 * (2.0 * PI * freq * i as f32 / sample_rate as f32).sin())
            .collect();

        let mut analyzer = Analyzer::default_analyzer();
        let mut snap = AudioSnapshot::default();
        for _ in 0..20 {
            analyzer.analyze_with_dt(&quiet, sample_rate, 1.0 / 60.0, &mut snap);
        }
        let max_idx = snap
            .spectrum
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .map(|(i, _)| i)
            .unwrap();
        let peak_val = snap.spectrum[max_idx];
        assert!(
            peak_val > 0.35,
            "auto-gain should lift quiet track: {}",
            peak_val
        );
        // Monstercat falloff keeps immediate neighbors sculpted instead of dropping sharply to zero.
        if max_idx > 0 {
            assert!(snap.spectrum[max_idx - 1] >= peak_val * 0.55);
        }
        if max_idx + 1 < snap.spectrum.len() {
            assert!(snap.spectrum[max_idx + 1] >= peak_val * 0.55);
        }
    }
}
