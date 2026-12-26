use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    Arc,
};

struct SpscInner {
    // Atomic bit patterns also allow a best-effort visualization reader. Even
    // accidental extra clones cannot create a data race on sample storage.
    buf: Box<[AtomicU32]>,
    // Absolute interleaved sample offsets. Only the decoder writes head and
    // only the output callback writes tail. Neither cursor rewinds on seek.
    head: AtomicU64,
    tail: AtomicU64,
    discard_before: AtomicU64,
    baseline: AtomicU64,
    eof: AtomicBool,
}

/// Bounded PCM queue. Use exactly one producer (push/reset/EOF) and one
/// consumer (pop). Extra handles can inspect progress without consuming audio.
#[derive(Clone)]
pub struct PcmRingBuffer(Arc<SpscInner>);

impl PcmRingBuffer {
    pub fn new(capacity: usize) -> Self {
        Self(Arc::new(SpscInner {
            buf: (0..capacity.max(256)).map(|_| AtomicU32::new(0)).collect(),
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
            discard_before: AtomicU64::new(0),
            baseline: AtomicU64::new(0),
            eof: AtomicBool::new(false),
        }))
    }

    pub fn capacity(&self) -> usize {
        self.0.buf.len()
    }

    fn read_cursor(&self) -> u64 {
        self.0
            .tail
            .load(Ordering::Acquire)
            .max(self.0.discard_before.load(Ordering::Acquire))
    }

    fn available(&self, start: u64) -> usize {
        let head = self.0.head.load(Ordering::Acquire);
        head.saturating_sub(start).min(self.capacity() as u64) as usize
    }

    pub fn len(&self) -> usize {
        self.available(self.read_cursor())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        self.reset_for_seek(0);
    }

    pub fn reset_for_seek(&self, baseline_samples: u64) {
        let head = self.0.head.load(Ordering::Acquire);
        self.0.eof.store(false, Ordering::Release);
        self.0.baseline.store(baseline_samples, Ordering::Relaxed);
        self.0.discard_before.store(head, Ordering::Release);
    }

    pub fn set_eof(&self, eof: bool) {
        self.0.eof.store(eof, Ordering::Release);
    }

    pub(crate) fn producer_done(&self) -> bool {
        self.0.eof.load(Ordering::Acquire)
    }

    pub fn is_eof(&self) -> bool {
        self.producer_done() && self.is_empty()
    }

    fn slots(&self, start: u64, n: usize) -> (&[AtomicU32], &[AtomicU32]) {
        let offset = (start % self.capacity() as u64) as usize;
        let (left, right) = self.0.buf.split_at(offset);
        let first = right.len().min(n);
        (&right[..first], &left[..n - first])
    }

    pub fn push_slice(&self, samples: &[f32]) -> usize {
        let head = self.0.head.load(Ordering::Relaxed);
        let used = head.saturating_sub(self.read_cursor());
        let n = samples
            .len()
            .min(self.capacity().saturating_sub(used as usize));
        if n != 0 {
            let (a, b) = self.slots(head, n);
            for (slots, data) in [(a, samples), (b, &samples[a.len()..])] {
                for (slot, sample) in slots.iter().zip(data) {
                    slot.store(sample.to_bits(), Ordering::Relaxed);
                }
            }
            self.0.head.store(head + n as u64, Ordering::Release);
        }
        n
    }

    /// Copy, scale and convert in a single pass. No callback-side scratch allocation.
    pub(crate) fn pop_map<T: Copy>(
        &self,
        out: &mut [T],
        silence: T,
        convert: impl Fn(f32) -> T,
    ) -> usize {
        let start = self.read_cursor();
        let n = self.available(start).min(out.len());
        let (a, b) = self.slots(start, n);
        let (first, second) = out.split_at_mut(a.len());
        for (slots, data) in [(a, first), (b, second)] {
            for (dst, slot) in data.iter_mut().zip(slots) {
                *dst = convert(f32::from_bits(slot.load(Ordering::Relaxed)));
            }
        }
        // A seek racing this read may already be reusing the old slots.
        if self.0.discard_before.load(Ordering::Acquire) > start {
            out.fill(silence);
            return 0;
        }
        if n != 0 {
            self.0.tail.store(start + n as u64, Ordering::Release);
        }
        out[n..].fill(silence);
        n
    }

    pub fn pop_into(&self, out: &mut [f32]) -> usize {
        self.pop_map(out, 0.0, |s| s)
    }

    /// Used only by the wall-clock consumer when there is no output device.
    pub(crate) fn advance(&self, count: usize) {
        let start = self.read_cursor();
        let n = self.available(start).min(count);
        self.0.tail.store(start + n as u64, Ordering::Release);
    }

    /// Observe the next frames at the playback cursor, never the decode-ahead
    /// cursor. The UI can skip a frame if the audio thread raced the copy.
    pub(crate) fn peek_mono(&self, channels: usize, gain: f32, dst: &mut [f32]) -> usize {
        let start = self.read_cursor();
        let frames = dst.len().min(self.available(start) / channels);
        let (first, second) = self.slots(start, frames * channels);
        let mut samples = first
            .iter()
            .chain(second)
            .map(|s| f32::from_bits(s.load(Ordering::Relaxed)));
        for frame in &mut dst[..frames] {
            *frame = samples.by_ref().take(channels).sum::<f32>() * (gain / channels as f32);
        }
        if self.read_cursor() == start {
            frames
        } else {
            0
        }
    }

    pub fn consumed_samples(&self) -> u64 {
        let skip = self.0.discard_before.load(Ordering::Acquire);
        let tail = self.0.tail.load(Ordering::Acquire);
        self.0
            .baseline
            .load(Ordering::Relaxed)
            .saturating_add(tail.saturating_sub(skip))
    }

    pub fn played_ms(&self, sample_rate: u32, channels: usize) -> u64 {
        self.consumed_samples().saturating_mul(1000)
            / sample_rate.max(1) as u64
            / channels.max(1) as u64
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
    let clamped = current_ms.saturating_add_signed(delta_ms);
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
    // Integer phase in units of 1/dst_rate frames, relative to this packet.
    step: i64,
    dst_rate: i64,
    phase: i64,
    prev_frame: Vec<f32>,
    has_prev: bool,
    passthrough: bool,
}

impl LinearResampler {
    pub fn new(channels: usize, src_rate: u32, dst_rate: u32) -> Self {
        let ch = channels.max(1);
        let passthrough = src_rate == 0 || dst_rate == 0 || src_rate == dst_rate;
        Self {
            channels: ch,
            step: src_rate.max(1) as i64,
            dst_rate: dst_rate.max(1) as i64,
            phase: 0,
            prev_frame: vec![0.0; ch],
            has_prev: false,
            passthrough,
        }
    }

    pub fn is_passthrough(&self) -> bool {
        self.passthrough
    }

    pub fn reset(&mut self) {
        self.phase = 0;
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

        let est_frames =
            ((src_frames as f64 * self.dst_rate as f64 / self.step as f64).ceil() as usize) + 2;
        out.reserve(est_frames * ch);

        let last_idx = (src_frames - 1) as i64 * self.dst_rate;

        // If phase is in [-1.0, 0.0) and we have the previous packet's tail frame,
        // interpolate seamlessly across the packet boundary.
        while self.phase < 0 {
            if !self.has_prev {
                self.phase = 0;
                break;
            }
            let frac = (self.phase + self.dst_rate) as f32 / self.dst_rate as f32;
            for c in 0..ch {
                let s0 = self.prev_frame[c];
                let s1 = input[c];
                out.push(s0 + (s1 - s0) * frac);
            }
            self.phase += self.step;
        }

        while self.phase < last_idx {
            let idx0 = (self.phase / self.dst_rate) as usize;
            let idx1 = idx0 + 1;
            let frac = (self.phase % self.dst_rate) as f32 / self.dst_rate as f32;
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
        self.phase -= src_frames as i64 * self.dst_rate;
    }

    /// Emit the final interpolation interval only at true EOF, holding the
    /// last frame in place. Never flush between packets or across a seek.
    pub fn finish_into(&mut self, out: &mut Vec<f32>) {
        out.clear();
        while self.has_prev && self.phase < 0 {
            out.extend_from_slice(&self.prev_frame);
            self.phase += self.step;
        }
        self.reset();
    }
}

/// Stateless one-shot linear sample-rate resampler helper (used by tests/utilities).
pub fn resample_linear(input: &[f32], channels: usize, src_rate: u32, dst_rate: u32) -> Vec<f32> {
    let ch = channels.max(1);
    if src_rate == 0 || dst_rate == 0 || src_rate == dst_rate || input.is_empty() {
        return input.to_vec();
    }
    let mut r = LinearResampler::new(ch, src_rate, dst_rate);
    let mut out = Vec::new();
    r.process_into(input, &mut out);
    let mut tail = Vec::new();
    r.finish_into(&mut tail);
    out.extend(tail);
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
        assert_eq!(
            rb.played_ms(sr, ch),
            0,
            "buffered audio must not advance played_ms"
        );

        let mut out = vec![0.0f32; one_sec];
        assert_eq!(rb.pop_into(&mut out), one_sec);
        assert_eq!(rb.played_ms(sr, ch), 1000);

        rb.clear();
        assert_eq!(rb.len(), 0);
        assert_eq!(rb.played_ms(sr, ch), 0);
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

        assert_eq!(
            actual.len(),
            expected.len(),
            "output length must match single-shot"
        );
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
    #[test]
    fn peek_follows_consumer_without_moving_the_clock() {
        let rb = PcmRingBuffer::new(256);
        rb.push_slice(&[1.0; 254]);
        rb.advance(254);
        rb.push_slice(&[1.0, -1.0, 0.5, 0.5, 0.25, 0.75]);
        let mut peek = [0.0; 8];
        assert_eq!(rb.peek_mono(2, 0.5, &mut peek), 3);
        assert_eq!(&peek[..3], &[0.0, 0.25, 0.25]);
        assert_eq!(rb.consumed_samples(), 254);
        assert_eq!(rb.len(), 6);
    }

    #[test]
    fn resampling_is_packet_independent_and_flushes_exactly_once() {
        let frames = 48_001usize;
        let signal: Vec<_> = (0..frames * 2).map(|n| (n % 509) as f32 / 512.0).collect();
        for (from, to) in [
            (44100, 48000),
            (48000, 44100),
            (192000, 44100),
            (8000, 96000),
            (48000, 48000),
        ] {
            let expected = resample_linear(&signal, 2, from, to);
            assert_eq!(
                expected.len(),
                2 * (frames * to as usize).div_ceil(from as usize)
            );
            for block in [1, 7, 576, 1152, 4096] {
                let mut r = LinearResampler::new(2, from, to);
                let mut tmp = vec![];
                let mut actual = Vec::with_capacity(expected.len());
                for chunk in signal.chunks(block * 2) {
                    r.process_into(chunk, &mut tmp);
                    actual.extend_from_slice(&tmp);
                }
                r.finish_into(&mut tmp);
                actual.extend_from_slice(&tmp);
                assert!(actual == expected, "rates {from} -> {to}, block {block}");
                r.finish_into(&mut tmp);
                assert!(tmp.is_empty());
            }
        }
    }

    #[test]
    fn reset_drops_previous_interpolation_history() {
        let mut r = LinearResampler::new(1, 44100, 48000);
        assert!(!r.is_passthrough());
        let mut tmp = vec![];
        r.process_into(&[1.0; 1152], &mut tmp);
        r.reset();
        r.process_into(&[-1.0; 64], &mut tmp);
        assert!(tmp.iter().all(|&s| s == -1.0));
        assert_eq!(clamp_seek_ms(u64::MAX - 2, 8, 0), u64::MAX);
    }
}
