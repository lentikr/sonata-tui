//! Playback state shared by one decoder and one device callback. No mutex,
//! filesystem access, heap allocation, or FFT in the real-time path.
use crate::ring::{samples_for_ms, PcmRingBuffer};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    Arc,
};
#[cfg(any(feature = "audio-output", test))]
use std::time::Duration;
use std::time::Instant;

pub(crate) const NO_SEEK: u64 = u64::MAX;
const PRE_ROLL_MS: u64 = 120;

pub(crate) struct Controls {
    pub cancelled: AtomicBool,
    pub paused: AtomicBool,
    pub seek: AtomicU64,
    #[cfg_attr(not(any(feature = "audio-output", test)), allow(dead_code))]
    pub volume: Arc<AtomicU32>,
    pub worker: std::sync::OnceLock<std::thread::Thread>,
}

impl Controls {
    pub fn wake(&self) {
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
    }

    pub fn new(volume: Arc<AtomicU32>, initial_ms: u64) -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            seek: AtomicU64::new(if initial_ms == 0 { NO_SEEK } else { initial_ms }),
            volume,
            worker: std::sync::OnceLock::new(),
        }
    }
}

pub(crate) struct Output {
    pub ring: PcmRingBuffer,
    pub rate: u32,
    pub channels: usize,
    pub controls: Arc<Controls>,
    warming: AtomicBool,
    pub underruns: AtomicU64,
    pub missing_frames: AtomicU64,
    pub device_errors: AtomicU64,
    pub late_callbacks: AtomicU64,
    pub drain_us: AtomicU64,
}

impl Output {
    pub fn new(rate: u32, channels: usize, controls: Arc<Controls>) -> Arc<Self> {
        // Keep two seconds at 48 kHz stereo. Bound allocation on surround and
        // high-rate devices and always leave space for whole frames.
        let frames = (rate as usize * 2).min(768_000 / channels).max(256);
        Arc::new(Self {
            ring: PcmRingBuffer::new(frames * channels),
            rate,
            channels,
            controls,
            warming: AtomicBool::new(true),
            underruns: AtomicU64::new(0),
            missing_frames: AtomicU64::new(0),
            device_errors: AtomicU64::new(0),
            late_callbacks: AtomicU64::new(0),
            drain_us: AtomicU64::new(0),
        })
    }

    pub fn position_ms(&self) -> u64 {
        self.ring.played_ms(self.rate, self.channels)
    }

    pub fn reset(&self, ms: u64) {
        self.ring
            .reset_for_seek(samples_for_ms(ms, self.rate, self.channels));
        self.warming.store(true, Ordering::Release);
        self.drain_us.store(0, Ordering::Relaxed);
    }

    fn ready(&self, period: usize) -> bool {
        if self.controls.cancelled.load(Ordering::Acquire)
            || self.controls.paused.load(Ordering::Acquire)
            || self.controls.seek.load(Ordering::Acquire) != NO_SEEK
        {
            return false;
        }
        if self.warming.load(Ordering::Acquire) {
            let threshold = (samples_for_ms(PRE_ROLL_MS, self.rate, 1) as usize * self.channels)
                .max(period.saturating_mul(2))
                .min(self.ring.capacity());
            if !self.ring.producer_done() && self.ring.len() < threshold {
                return false;
            }
            self.warming.store(false, Ordering::Release);
        }
        true
    }

    // A long delivery interval is a scheduling hint, not proof of a driver xrun.
    #[cfg(any(feature = "audio-output", test))]
    pub fn observe_interval(&self, elapsed: Duration, previous_period: Duration) {
        if !self.warming.load(Ordering::Relaxed)
            && !self.controls.paused.load(Ordering::Relaxed)
            && !self.ring.producer_done()
            && elapsed > previous_period + previous_period.max(Duration::from_millis(5))
        {
            self.late_callbacks.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[cfg(any(feature = "audio-output", test))]
    pub fn render<T: Copy>(
        &self,
        dst: &mut [T],
        convert: impl Fn(f32) -> T,
        latency: Duration,
    ) -> Duration {
        let silence = convert(0.0);
        if !self.ready(dst.len()) {
            dst.fill(silence);
            return Duration::ZERO;
        }
        let gain = f32::from_bits(self.controls.volume.load(Ordering::Relaxed));
        let period =
            Duration::from_secs_f64(dst.len() as f64 / (self.rate as f64 * self.channels as f64));
        if !self.ring.is_empty() {
            // The callback submits samples to the driver before they become
            // audible. Do not drop the stream on the very last pop.
            self.drain_us.store(
                (latency.min(Duration::from_secs(2)) + period).as_micros() as u64,
                Ordering::Release,
            );
        }
        let n = self
            .ring
            .pop_map(dst, silence, |x| convert((x * gain).clamp(-1.0, 1.0)));
        if self.controls.seek.load(Ordering::Acquire) != NO_SEEK
            || self.controls.cancelled.load(Ordering::Acquire)
        {
            dst.fill(silence);
        } else if n < dst.len() && !self.ring.producer_done() {
            self.underruns.fetch_add(1, Ordering::Relaxed);
            self.missing_frames
                .fetch_add(((dst.len() - n) / self.channels) as u64, Ordering::Relaxed);
            self.warming.store(true, Ordering::Release);
        }
        period
    }
}

/// Virtual consumer for visualizer-only playback. Never tries to push into
/// an undrained ring. Pause time and pre-roll time are not playback time.
pub(crate) struct SilentClock {
    last: Instant,
    remainder: u64,
}

impl SilentClock {
    pub fn new(now: Instant) -> Self {
        Self {
            last: now,
            remainder: 0,
        }
    }

    pub fn tick(&mut self, now: Instant, output: &Output) {
        let elapsed = now.saturating_duration_since(self.last);
        self.last = now;
        if !output.ready(0) {
            self.remainder = 0;
            return;
        }
        let scaled = elapsed.as_nanos() * output.rate as u128 + self.remainder as u128;
        let frames =
            (scaled / 1_000_000_000).min((output.ring.capacity() / output.channels) as u128);
        self.remainder = (scaled % 1_000_000_000) as u64;
        output.ring.advance(frames as usize * output.channels);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output() -> Arc<Output> {
        let gain = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        Output::new(1000, 2, Arc::new(Controls::new(gain, 0)))
    }

    #[test]
    fn startup_and_pause_do_not_count_as_starvation() {
        let o = output();
        let mut dst = [1.0; 20];
        o.ring.push_slice(&[0.5; 200]);
        o.render(&mut dst, |x| x, Duration::ZERO);
        assert_eq!(dst, [0.0; 20]);
        assert_eq!(o.position_ms(), 0);
        o.ring.push_slice(&[0.5; 40]);
        o.controls.paused.store(true, Ordering::Release);
        o.render(&mut dst, |x| x, Duration::ZERO);
        assert_eq!(o.ring.len(), 240);
        o.controls.paused.store(false, Ordering::Release);
        o.render(&mut dst, |x| x, Duration::ZERO);
        assert_eq!(dst, [0.5; 20]);
        assert_eq!(o.position_ms(), 10);
        assert_eq!(o.underruns.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn underrun_rearms_pre_roll_and_short_eof_bypasses_it() {
        let o = output();
        o.ring.push_slice(&[0.4; 250]);
        let mut dst = [0.0; 100];
        for _ in 0..3 {
            o.render(&mut dst, |x| x, Duration::ZERO);
        }
        assert_eq!(&dst[50..], &[0.0; 50]);
        assert_eq!(o.underruns.load(Ordering::Relaxed), 1);
        assert_eq!(o.missing_frames.load(Ordering::Relaxed), 25);
        o.ring.push_slice(&[0.8; 2]);
        o.render(&mut dst, |x| x, Duration::ZERO);
        assert_eq!(o.position_ms(), 125);
        o.ring.set_eof(true);
        o.render(&mut dst, |x| x, Duration::ZERO);
        assert_eq!(dst[0], 0.8);
        assert_eq!(o.position_ms(), 126);
        assert_eq!(o.underruns.load(Ordering::Relaxed), 1);
        assert!(o.ring.is_eof());
    }

    #[test]
    fn full_queue_seek_then_eof_needs_no_consumer_acknowledgement() {
        let o = output();
        o.ring.push_slice(&[0.3; 4000]);
        o.reset(5_000);
        assert_eq!(o.ring.push_slice(&[0.7; 8]), 8);
        o.ring.set_eof(true);
        assert!(!o.ring.is_eof());
        let mut dst = [0.0; 12];
        o.render(&mut dst, |x| x, Duration::ZERO);
        assert_eq!(&dst[..8], &[0.7; 8]);
        assert_eq!(o.position_ms(), 5004);
        assert!(o.ring.is_eof());
    }

    #[test]
    fn no_device_clock_drains_full_queue_and_freezes_during_pause() {
        let o = output();
        let now = Instant::now();
        let mut clock = SilentClock::new(now);
        o.ring.push_slice(&[0.4; 4000]);
        clock.tick(now + Duration::from_millis(250), &o);
        assert_eq!(o.ring.push_slice(&[0.2; 500]), 500);
        o.controls.paused.store(true, Ordering::Release);
        clock.tick(now + Duration::from_secs(3), &o);
        assert_eq!(o.position_ms(), 250);
        o.controls.paused.store(false, Ordering::Release);
        o.ring.set_eof(true);
        clock.tick(now + Duration::from_secs(5), &o);
        assert!(o.ring.is_eof());
        assert_eq!(o.position_ms(), 2250);
    }

    #[test]
    fn jitter_smaller_than_buffer_is_inaudible_and_preserves_stereo_order() {
        let o = output();
        let signal: Vec<_> = (0..12_000).map(|i| (i % 97) as f32 / 100.0).collect();
        let mut sent = o.ring.push_slice(&signal);
        let mut dst = [0.0; 32];
        for (i, expected) in signal.chunks_exact(32).enumerate() {
            if i % 100 == 99 {
                sent += o.ring.push_slice(&signal[sent..]);
            }
            if sent == signal.len() {
                o.ring.set_eof(true);
            }
            o.render(&mut dst, |x| x, Duration::ZERO);
            assert_eq!(dst, expected);
        }
        assert_eq!(o.underruns.load(Ordering::Relaxed), 0);
        assert!(o.ring.is_eof());
    }
    #[test]
    fn late_callback_is_distinct_from_starvation() {
        let o = output();
        o.ring.push_slice(&[0.5; 512]);
        let period = o.render(&mut [0.0; 20], |x| x, Duration::ZERO);
        o.observe_interval(Duration::from_millis(11), period);
        o.observe_interval(Duration::from_millis(28), period);
        assert_eq!(o.late_callbacks.load(Ordering::Relaxed), 1);
        assert_eq!(o.underruns.load(Ordering::Relaxed), 0);
    }
}
