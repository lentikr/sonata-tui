use std::cell::UnsafeCell;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    Arc,
};

struct SpscInner {
    /// Fixed-capacity ring buffer storage of length `cap` (`usable_capacity = cap - 1`).
    /// Slot invariance: `head` is written only by the producer, `tail` only by the consumer.
    buf: Box<[UnsafeCell<f32>]>,
    /// Physical buffer length (`requested_capacity + 1`).
    cap: usize,
    /// Producer write cursor in `0..cap`.
    head: AtomicUsize,
    /// Consumer read cursor in `0..cap`.
    tail: AtomicUsize,
    /// Producer finished pushing samples.
    eof: AtomicBool,
    /// Pending clear requested by producer/control thread; executed by consumer or when idle.
    clear_pending: AtomicBool,
    /// Producer `head` snapshot at the moment `clear`/`reset_for_seek` was requested.
    pending_tail: AtomicUsize,
    /// Baseline `consumed_samples` to apply when handling `clear_pending`.
    pending_baseline: AtomicU64,
    /// Total interleaved samples actually popped/played since last reset.
    consumed_samples: AtomicU64,
}

// Safety: SpscInner enforces single-producer / single-consumer access to disjoint ranges of `buf`
// via Acquire/Release atomic ordering on `head` and `tail`.
unsafe impl Send for SpscInner {}
unsafe impl Sync for SpscInner {}

impl SpscInner {
    fn new(usable_capacity: usize) -> Self {
        let usable = usable_capacity.max(256);
        let cap = usable + 1;
        let mut v = Vec::with_capacity(cap);
        v.resize_with(cap, || UnsafeCell::new(0.0));
        Self {
            buf: v.into_boxed_slice(),
            cap,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            eof: AtomicBool::new(false),
            clear_pending: AtomicBool::new(false),
            pending_tail: AtomicUsize::new(0),
            pending_baseline: AtomicU64::new(0),
            consumed_samples: AtomicU64::new(0),
        }
    }

    #[inline]
    fn available_read(head: usize, tail: usize, cap: usize) -> usize {
        if head >= tail {
            head - tail
        } else {
            cap - tail + head
        }
    }

    #[inline]
    fn available_write(head: usize, tail: usize, cap: usize) -> usize {
        // Keep 1 sentinel slot unused so `head == tail` unambiguously means empty.
        cap - 1 - Self::available_read(head, tail, cap)
    }

    #[inline]
    fn apply_pending_clear(&self) {
        if self.clear_pending.swap(false, Ordering::AcqRel) {
            let target_tail = self.pending_tail.load(Ordering::Acquire);
            self.tail.store(target_tail, Ordering::Release);
            let baseline = self.pending_baseline.load(Ordering::Acquire);
            self.consumed_samples.store(baseline, Ordering::Release);
            self.eof.store(false, Ordering::Release);
        }
    }
}

/// Lock-free single-producer single-consumer (SPSC) bounded interleaved PCM ring buffer
/// (`f32` samples in `[-1.0, 1.0]`).
///
/// Decouples the `symphonia` decoder thread from the real-time `cpal` callback with zero
/// mutexes, zero `try_lock()` dropouts, and batched `copy_from_slice` reads/writes.
#[derive(Clone)]
pub struct PcmRingBuffer {
    inner: Arc<SpscInner>,
    usable_capacity: usize,
}

impl PcmRingBuffer {
    pub fn new(capacity: usize) -> Self {
        let usable = capacity.max(256);
        Self {
            inner: Arc::new(SpscInner::new(usable)),
            usable_capacity: usable,
        }
    }

    pub fn capacity(&self) -> usize {
        self.usable_capacity
    }

    pub fn len(&self) -> usize {
        if self.inner.clear_pending.load(Ordering::Acquire) {
            return 0;
        }
        let head = self.inner.head.load(Ordering::Acquire);
        let tail = self.inner.tail.load(Ordering::Acquire);
        SpscInner::available_read(head, tail, self.inner.cap)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Requests a flush of queued samples and resets `consumed_samples` to 0.
    ///
    /// Safe to call from either the producer thread (when no consumer is popping concurrently)
    /// or control thread (takes effect on the consumer's next `pop_into`, or immediately when empty).
    pub fn clear(&self) {
        let head = self.inner.head.load(Ordering::Acquire);
        self.inner.pending_tail.store(head, Ordering::Release);
        self.inner.pending_baseline.store(0, Ordering::Release);
        self.inner.eof.store(false, Ordering::Release);
        self.inner.consumed_samples.store(0, Ordering::Release);
        self.inner.clear_pending.store(true, Ordering::Release);
    }

    /// Flushes queued samples while setting `consumed_samples` baseline for accurate seek position.
    pub fn reset_for_seek(&self, baseline_samples: u64) {
        let head = self.inner.head.load(Ordering::Acquire);
        self.inner.pending_tail.store(head, Ordering::Release);
        self.inner
            .pending_baseline
            .store(baseline_samples, Ordering::Release);
        self.inner.eof.store(false, Ordering::Release);
        self.inner
            .consumed_samples
            .store(baseline_samples, Ordering::Release);
        self.inner.clear_pending.store(true, Ordering::Release);
    }

    pub fn set_eof(&self, eof: bool) {
        self.inner.eof.store(eof, Ordering::Release);
    }

    pub fn is_eof(&self) -> bool {
        self.inner.eof.load(Ordering::Acquire) && self.is_empty()
    }

    /// Push up to as many samples as fit without blocking or locking.
    /// Uses at most 2 contiguous slice copies. Returns the count actually pushed.
    pub fn push_slice(&self, samples: &[f32]) -> usize {
        if samples.is_empty() {
            return 0;
        }
        let cap = self.inner.cap;
        let head = self.inner.head.load(Ordering::Relaxed);
        let tail = self.inner.tail.load(Ordering::Acquire);
        let free = SpscInner::available_write(head, tail, cap);
        let n = free.min(samples.len());
        if n == 0 {
            return 0;
        }

        let first = n.min(cap - head);
        let second = n - first;
        let base_ptr = self.inner.buf.as_ptr() as *mut f32;

        // Safety: `[head, head + first)` and `[0, second)` are strictly disjoint from the
        // consumer-readable region `[tail, head)` because `n <= available_write(head, tail, cap)`.
        unsafe {
            std::ptr::copy_nonoverlapping(samples.as_ptr(), base_ptr.add(head), first);
            if second > 0 {
                std::ptr::copy_nonoverlapping(samples.as_ptr().add(first), base_ptr, second);
            }
        }

        let next_head = if head + n >= cap {
            head + n - cap
        } else {
            head + n
        };
        self.inner.head.store(next_head, Ordering::Release);
        n
    }

    /// Pop up to `out.len()` samples into `out` without locking or blocking.
    /// Uses at most 2 contiguous slice copies. Any remaining slots are zero-filled (silence).
    /// Returns the number of real samples popped.
    pub fn pop_into(&self, out: &mut [f32]) -> usize {
        self.inner.apply_pending_clear();
        if out.is_empty() {
            return 0;
        }

        let cap = self.inner.cap;
        let tail = self.inner.tail.load(Ordering::Relaxed);
        let head = self.inner.head.load(Ordering::Acquire);
        let avail = SpscInner::available_read(head, tail, cap);
        let n = avail.min(out.len());

        if n > 0 {
            let first = n.min(cap - tail);
            let second = n - first;
            let base_ptr = self.inner.buf.as_ptr() as *const f32;

            // Safety: `[tail, tail + first)` and `[0, second)` are strictly within the published
            // producer region `[tail, head)` observed with Acquire ordering above.
            unsafe {
                std::ptr::copy_nonoverlapping(base_ptr.add(tail), out.as_mut_ptr(), first);
                if second > 0 {
                    std::ptr::copy_nonoverlapping(base_ptr, out.as_mut_ptr().add(first), second);
                }
            }

            let next_tail = if tail + n >= cap {
                tail + n - cap
            } else {
                tail + n
            };
            self.inner.tail.store(next_tail, Ordering::Release);
            self.inner
                .consumed_samples
                .fetch_add(n as u64, Ordering::Relaxed);
        }

        if n < out.len() {
            out[n..].fill(0.0);
        }
        n
    }

    /// Total interleaved samples actually popped/played since last `clear()`.
    pub fn consumed_samples(&self) -> u64 {
        self.inner.consumed_samples.load(Ordering::Relaxed)
    }

    /// Playback position in milliseconds derived from actually consumed/played samples.
    pub fn played_ms(&self, sample_rate: u32, channels: usize) -> u64 {
        let denom = (sample_rate.max(1) as u64) * (channels.max(1) as u64);
        (self.consumed_samples() * 1000) / denom
    }
}

/// Computes interleaved sample offset corresponding to `ms` at `(sample_rate, channels)`.
pub fn samples_for_ms(ms: u64, sample_rate: u32, channels: usize) -> u64 {
    let denom = 1000u64;
    let rate = sample_rate.max(1) as u64;
    let ch = channels.max(1) as u64;
    (ms.saturating_mul(rate).saturating_mul(ch)) / denom
}

/// Clamps a relative seek (`current_ms + delta_ms`) into `[0, duration_ms]`.
pub fn clamp_seek_ms(current_ms: u64, delta_ms: i64, duration_ms: u64) -> u64 {
    let next = (current_ms as i128).saturating_add(delta_ms as i128);
    let clamped = next.max(0) as u64;
    if duration_ms > 0 {
        clamped.min(duration_ms)
    } else {
        clamped
    }
}

/// Convert interleaved PCM frames from `src_channels` to `dst_channels`, writing into `out`.
pub fn convert_channels_into(
    input: &[f32],
    src_channels: usize,
    dst_channels: usize,
    out: &mut Vec<f32>,
) {
    out.clear();
    let src_ch = src_channels.max(1);
    let dst_ch = dst_channels.max(1);
    if src_ch == dst_ch {
        out.extend_from_slice(input);
        return;
    }

    let frames = input.len() / src_ch;
    out.reserve(frames * dst_ch);

    for f in 0..frames {
        let base = f * src_ch;
        match (src_ch, dst_ch) {
            (1, _) => {
                let s = input[base];
                for _ in 0..dst_ch {
                    out.push(s);
                }
            }
            (_, 1) => {
                let sum: f32 = input[base..base + src_ch].iter().sum();
                out.push(sum / src_ch as f32);
            }
            _ => {
                for c in 0..dst_ch {
                    if c < src_ch {
                        out.push(input[base + c]);
                    } else {
                        out.push(input[base + (c % src_ch)]);
                    }
                }
            }
        }
    }
}

/// Convert interleaved PCM frames from `src_channels` to `dst_channels`.
#[allow(dead_code)]
pub fn convert_channels(input: &[f32], src_channels: usize, dst_channels: usize) -> Vec<f32> {
    let mut out = Vec::new();
    convert_channels_into(input, src_channels, dst_channels, &mut out);
    out
}

/// Stateful cross-packet linear resampler for interleaved PCM buffers.
///
/// Preserves the fractional phase accumulator and previous packet's tail frame across
/// calls so chunked `44.1 kHz -> 48 kHz` (or any mismatched sample rate) produces a
/// continuous waveform with zero packet-boundary discontinuities.
#[derive(Debug, Clone)]
pub struct LinearResampler {
    channels: usize,
    step: f64,
    phase: f64,
    prev_frame: Vec<f32>,
    has_prev: bool,
    passthrough: bool,
}

impl LinearResampler {
    pub fn new(channels: usize, src_rate: u32, dst_rate: u32) -> Self {
        let ch = channels.max(1);
        let passthrough = src_rate == 0 || dst_rate == 0 || src_rate == dst_rate;
        let step = if passthrough {
            1.0
        } else {
            src_rate as f64 / dst_rate as f64
        };
        Self {
            channels: ch,
            step,
            phase: 0.0,
            prev_frame: vec![0.0; ch],
            has_prev: false,
            passthrough,
        }
    }

    pub fn is_passthrough(&self) -> bool {
        self.passthrough
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.prev_frame.fill(0.0);
        self.has_prev = false;
    }

    /// Resample `input` (interleaved `self.channels`) and write output frames into `out`.
    pub fn process_into(&mut self, input: &[f32], out: &mut Vec<f32>) {
        out.clear();
        if self.passthrough {
            out.extend_from_slice(input);
            return;
        }
        let ch = self.channels;
        let src_frames = input.len() / ch;
        if src_frames == 0 {
            return;
        }

        let est_frames = ((src_frames as f64 / self.step).ceil() as usize) + 2;
        out.reserve(est_frames * ch);

        let last_idx = (src_frames - 1) as f64;

        // If phase is in [-1.0, 0.0) and we have the previous packet's tail frame,
        // interpolate seamlessly across the packet boundary.
        while self.phase < 0.0 {
            if !self.has_prev {
                self.phase = 0.0;
                break;
            }
            let frac = (self.phase + 1.0) as f32;
            for c in 0..ch {
                let s0 = self.prev_frame[c];
                let s1 = input[c];
                out.push(s0 + (s1 - s0) * frac);
            }
            self.phase += self.step;
        }

        while self.phase < last_idx {
            let idx0 = self.phase.floor() as usize;
            let idx1 = idx0 + 1;
            let frac = (self.phase - idx0 as f64) as f32;
            let base0 = idx0 * ch;
            let base1 = idx1 * ch;
            for c in 0..ch {
                let s0 = input[base0 + c];
                let s1 = input[base1 + c];
                out.push(s0 + (s1 - s0) * frac);
            }
            self.phase += self.step;
        }

        // Save tail frame for seamless continuation into the next packet.
        let tail_base = (src_frames - 1) * ch;
        self.prev_frame
            .copy_from_slice(&input[tail_base..tail_base + ch]);
        self.has_prev = true;
        self.phase -= src_frames as f64;
    }
}

/// Stateless one-shot linear sample-rate resampler helper (used by tests/utilities).
#[allow(dead_code)]
pub fn resample_linear(input: &[f32], channels: usize, src_rate: u32, dst_rate: u32) -> Vec<f32> {
    let ch = channels.max(1);
    if src_rate == 0 || dst_rate == 0 || src_rate == dst_rate || input.is_empty() {
        return input.to_vec();
    }
    let mut r = LinearResampler::new(ch, src_rate, dst_rate);
    let mut out = Vec::new();
    r.process_into(input, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_respects_capacity_and_eof() {
        let rb = PcmRingBuffer::new(256);
        assert!(rb.is_empty());
        assert!(!rb.is_eof());

        let data: Vec<f32> = (0..300).map(|i| i as f32 / 300.0).collect();
        let pushed = rb.push_slice(&data);
        assert_eq!(pushed, 256);
        assert_eq!(rb.len(), 256);

        rb.set_eof(true);
        assert!(!rb.is_eof(), "not EOF while samples remain");

        let mut out = vec![-1.0f32; 300];
        let popped = rb.pop_into(&mut out);
        assert_eq!(popped, 256);
        assert!((out[0] - 0.0).abs() < 1e-6);
        assert!((out[255] - 255.0 / 300.0).abs() < 1e-6);
        assert_eq!(out[256], 0.0, "trailing slots must be zero-filled");
        assert!(rb.is_eof(), "EOF true once drained");
    }

    #[test]
    fn spsc_wraparound_and_concurrent_stress_preserves_every_sample() {
        let rb = PcmRingBuffer::new(512);
        let total = 200_000usize;
        let producer = rb.clone();
        let handle = std::thread::spawn(move || {
            let mut sent = 0usize;
            let mut chunk = [0.0f32; 137];
            while sent < total {
                let n = chunk.len().min(total - sent);
                for (i, slot) in chunk[..n].iter_mut().enumerate() {
                    *slot = (sent + i) as f32;
                }
                let wrote = producer.push_slice(&chunk[..n]);
                sent += wrote;
                if wrote == 0 {
                    std::thread::yield_now();
                }
            }
            producer.set_eof(true);
        });

        let mut received = 0usize;
        let mut out = [0.0f32; 193];
        while received < total {
            let got = rb.pop_into(&mut out);
            for (i, &v) in out[..got].iter().enumerate() {
                assert_eq!(
                    v,
                    (received + i) as f32,
                    "sample mismatch at index {}",
                    received + i
                );
            }
            received += got;
            if got == 0 {
                std::thread::yield_now();
            }
        }
        handle.join().unwrap();
        assert_eq!(received, total);
        assert!(rb.is_eof());
        assert_eq!(rb.consumed_samples(), total as u64);
    }

    #[test]
    fn played_ms_only_advances_when_samples_are_drained() {
        let sr = 48_000u32;
        let ch = 2usize;
        let one_sec = sr as usize * ch;
        let rb = PcmRingBuffer::new(one_sec * 2);

        let two_secs = vec![0.25f32; one_sec * 2];
        assert_eq!(rb.push_slice(&two_secs), one_sec * 2);
        assert_eq!(rb.played_ms(sr, ch), 0, "buffered audio must not advance played_ms");

        let mut out = vec![0.0f32; one_sec];
        assert_eq!(rb.pop_into(&mut out), one_sec);
        assert_eq!(rb.played_ms(sr, ch), 1000);

        rb.clear();
        assert_eq!(rb.len(), 0);
        assert_eq!(rb.played_ms(sr, ch), 0);
        // Consumer applies pending clear cleanly on next pop.
        assert_eq!(rb.pop_into(&mut out[..16]), 0);
        assert_eq!(rb.played_ms(sr, ch), 0);
    }

    #[test]
    fn converts_mono_to_stereo_and_stereo_to_mono() {
        let mono = vec![0.25f32, -0.5, 0.75];
        let stereo = convert_channels(&mono, 1, 2);
        assert_eq!(stereo, vec![0.25, 0.25, -0.5, -0.5, 0.75, 0.75]);

        let back = convert_channels(&stereo, 2, 1);
        assert_eq!(back, mono);
    }

    #[test]
    fn stateful_cross_packet_resampler_matches_single_shot() {
        let src_rate = 44_100u32;
        let dst_rate = 48_000u32;
        let ch = 2usize;
        let total_frames = 4_410usize;
        let mut full = Vec::with_capacity(total_frames * ch);
        for i in 0..total_frames {
            let l = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / src_rate as f32).sin();
            let r = (2.0 * std::f32::consts::PI * 880.0 * i as f32 / src_rate as f32).cos();
            full.push(l);
            full.push(r);
        }

        // Single-shot reference.
        let mut single = LinearResampler::new(ch, src_rate, dst_rate);
        let mut expected = Vec::new();
        single.process_into(&full, &mut expected);

        // Chunked across irregular packet boundaries (1152-frame MP3-like + odd slices).
        let mut chunked = LinearResampler::new(ch, src_rate, dst_rate);
        let mut actual = Vec::with_capacity(expected.len());
        let mut tmp = Vec::new();
        let mut pos = 0usize;
        let chunk_frames = [1152usize, 576, 1024, 333, 1325];
        let mut ci = 0usize;
        while pos < total_frames {
            let take = chunk_frames[ci % chunk_frames.len()].min(total_frames - pos);
            ci += 1;
            chunked.process_into(&full[pos * ch..(pos + take) * ch], &mut tmp);
            actual.extend_from_slice(&tmp);
            pos += take;
        }

        assert_eq!(actual.len(), expected.len(), "output length must match single-shot");
        for (i, (&a, &e)) in actual.iter().zip(expected.iter()).enumerate() {
            assert!(
                (a - e).abs() < 1e-4,
                "discontinuity at sample {}: actual={} expected={}",
                i,
                a,
                e
            );
        }
    }

    #[test]
    fn seek_offset_and_clamp_helpers_work_accurately() {
        assert_eq!(clamp_seek_ms(10_000, 5_000, 180_000), 15_000);
        assert_eq!(clamp_seek_ms(3_000, -5_000, 180_000), 0);
        assert_eq!(clamp_seek_ms(178_000, 5_000, 180_000), 180_000);
        assert_eq!(samples_for_ms(5_000, 48_000, 2), 480_000);

        let rb = PcmRingBuffer::new(1024);
        rb.push_slice(&[0.5; 256]);
        rb.reset_for_seek(samples_for_ms(12_000, 48_000, 2));
        assert!(rb.is_empty());
        assert_eq!(rb.played_ms(48_000, 2), 12_000);
    }
}
