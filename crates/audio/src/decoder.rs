use crate::device;
use crate::output::{Output, SilentClock, NO_SEEK};
use crate::player::{AudioError, Session};
use crate::ring::{convert_channels_into, LinearResampler};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use symphonia::core::{
    audio::{AudioBufferRef, SampleBuffer},
    codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL},
    errors::Error as SymError,
    formats::{FormatOptions, FormatReader, SeekMode, SeekTo},
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
    probe::Hint,
    units::{Time, TimeBase},
};

fn decode_error(err: SymError) -> AudioError {
    AudioError::Decode(err.to_string())
}

/// An open file and a successfully initialized codec, but no playing device.
/// Safe to drop when a newer user request wins the race.
pub struct PreparedTrack {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    id: u32,
    rate: u32,
    time_base: Option<TimeBase>,
}

impl PreparedTrack {
    pub(crate) fn open(source: Box<dyn MediaSource>) -> Result<Self, AudioError> {
        let stream = MediaSourceStream::new(source, Default::default());
        let format = symphonia::default::get_probe()
            .format(
                &Hint::new(),
                stream,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .map_err(decode_error)?
            .format;
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| AudioError::Decode("no audio track".into()))?;
        let decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(decode_error)?;
        Ok(Self {
            id: track.id,
            rate: track
                .codec_params
                .sample_rate
                .filter(|&r| r != 0)
                .unwrap_or(44_100),
            time_base: track.codec_params.time_base,
            decoder,
            format,
        })
    }

    fn seek(&mut self, ms: u64) -> Result<u64, AudioError> {
        let seeked = self
            .format
            .seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time: Time::from(Duration::from_millis(ms)),
                    track_id: Some(self.id),
                },
            )
            .map_err(decode_error)?;
        self.decoder.reset();
        Ok(self.time_base.map_or(ms, |base| {
            let time = base.calc_time(seeked.actual_ts);
            time.seconds
                .saturating_mul(1000)
                .saturating_add((time.frac * 1000.0).round() as u64)
        }))
    }

    pub(crate) fn run(mut self, session: &Session) -> Result<(), AudioError> {
        let controls = &session.controls;
        let _ = controls.worker.set(std::thread::current());
        if controls.cancelled.load(Ordering::Acquire) {
            return Ok(());
        }
        let device = device::open(controls.clone());
        let out = device
            .as_ref()
            .map(|d| d.output.clone())
            .unwrap_or_else(|| Output::new(self.rate, 2, controls.clone()));
        let mut clock = device.is_none().then(|| SilentClock::new(Instant::now()));
        session.headless.store(device.is_none(), Ordering::Release);
        let _ = session.output.set(out.clone());
        let mut pcm = Pcm::new(self.rate, &out);
        let mut offset = 0;
        let mut eof = false;
        let mut drain_until = None;
        let mut progress = (0, Instant::now());
        let mut decoded_any = false;
        let mut consecutive_errors = 0;

        // One loop handles both backpressure and EOF so a seek can interrupt
        // either state, including while paused. Keep unwritten PCM on seek failure.
        while !controls.cancelled.load(Ordering::Acquire) {
            let now = Instant::now();
            let target = controls.seek.load(Ordering::Acquire);
            if target != NO_SEEK {
                match self.seek(target) {
                    Ok(actual) => {
                        out.reset(actual);
                        pcm.reset();
                        offset = 0;
                        eof = false;
                        drain_until = None;
                        consecutive_errors = 0;
                    }
                    Err(err) => {
                        if let Ok(mut slot) = session.error.lock() {
                            *slot = Some(err);
                        }
                    }
                }
                let _ = controls.seek.compare_exchange(
                    target,
                    NO_SEEK,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                progress = (out.ring.consumed_samples(), Instant::now());
                if let Some(c) = clock.as_mut() {
                    *c = SilentClock::new(Instant::now());
                }
                continue;
            }
            if let Some(c) = clock.as_mut() {
                c.tick(now, &out);
            }
            if controls.paused.load(Ordering::Acquire) {
                progress.1 = now;
                std::thread::park_timeout(Duration::from_secs(1));
                if let Some(c) = clock.as_mut() {
                    *c = SilentClock::new(Instant::now());
                }
                continue;
            }
            let consumed = out.ring.consumed_samples();
            if consumed != progress.0 || out.ring.is_empty() {
                progress = (consumed, now);
            } else if now.duration_since(progress.1) > Duration::from_secs(5) {
                return Err(AudioError::Device("output stopped consuming audio".into()));
            }

            if offset < pcm.ready().len() {
                let n = out.ring.push_slice(&pcm.ready()[offset..]);
                offset += n;
                if n == 0 {
                    // Refill in batches. The maximum wait is a small fraction
                    // of the buffered audio, and controls can unpark immediately.
                    let ms = (out.ring.capacity() as u64 * 1000
                        / out.channels as u64
                        / out.rate as u64
                        / 10)
                        .clamp(1, 30);
                    std::thread::park_timeout(Duration::from_millis(ms));
                }
                continue;
            }
            if eof {
                if !decoded_any {
                    return Err(AudioError::Decode("no decodable samples".into()));
                }
                if !out.ring.producer_done() {
                    out.ring.set_eof(true);
                }
                if out.ring.is_eof() {
                    let deadline = drain_until.get_or_insert_with(|| {
                        now + Duration::from_micros(out.drain_us.load(Ordering::Acquire))
                    });
                    if now >= *deadline {
                        break;
                    }
                }
                std::thread::park_timeout(Duration::from_millis(8));
                continue;
            }

            let packet = match self.format.next_packet() {
                Ok(packet) => packet,
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    pcm.finish();
                    offset = 0;
                    eof = true;
                    continue;
                }
                Err(e) => return Err(decode_error(e)),
            };
            if packet.track_id() != self.id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    consecutive_errors = 0;
                    if decoded.frames() == 0 {
                        continue;
                    }
                    pcm.convert(decoded, &out)?;
                    offset = 0;
                    decoded_any = true;
                }
                Err(e @ SymError::DecodeError(_)) => {
                    session.skipped_packets.fetch_add(1, Ordering::Relaxed);
                    consecutive_errors += 1;
                    if consecutive_errors >= 16 {
                        return Err(decode_error(e));
                    }
                }
                Err(e) => return Err(decode_error(e)),
            }
        }
        Ok(())
    }
}

/// Reuse conversion buffers. For matching rates and channel counts the
/// interleaved samples go straight from Symphonia to the ring.
struct Pcm {
    samples: Option<SampleBuffer<f32>>,
    channels: Vec<f32>,
    resampled: Vec<f32>,
    resampler: LinearResampler,
    rate: u32,
    ready: Ready,
}

enum Ready {
    Empty,
    Native,
    Converted,
    Resampled,
}

impl Pcm {
    fn new(rate: u32, out: &Output) -> Self {
        Self {
            samples: None,
            channels: Vec::new(),
            resampled: Vec::new(),
            resampler: LinearResampler::new(out.channels, rate, out.rate),
            rate,
            ready: Ready::Empty,
        }
    }

    fn ready(&self) -> &[f32] {
        match self.ready {
            Ready::Empty => &[],
            Ready::Native => self.samples.as_ref().map_or(&[], |s| s.samples()),
            Ready::Converted => &self.channels,
            Ready::Resampled => &self.resampled,
        }
    }

    fn reset(&mut self) {
        self.resampler.reset();
        self.ready = Ready::Empty;
    }

    fn finish(&mut self) {
        self.resampler.finish_into(&mut self.resampled);
        self.ready = Ready::Resampled;
    }

    fn convert(&mut self, decoded: AudioBufferRef<'_>, out: &Output) -> Result<(), AudioError> {
        let spec = *decoded.spec();
        let ch = spec.channels.count();
        if ch == 0 || spec.rate == 0 {
            return Err(AudioError::Decode("invalid audio format".into()));
        }
        if self.rate != spec.rate {
            self.rate = spec.rate;
            self.resampler = LinearResampler::new(out.channels, self.rate, out.rate);
        }
        let frames = decoded.frames();
        if self
            .samples
            .as_ref()
            .is_none_or(|s| s.capacity() < frames * ch)
        {
            self.samples = Some(SampleBuffer::new(decoded.capacity() as u64, spec));
        }
        let samples = self.samples.as_mut().expect("sample buffer initialized");
        samples.copy_interleaved_ref(decoded);
        let src = if ch == out.channels {
            self.ready = Ready::Native;
            samples.samples()
        } else {
            convert_channels_into(samples.samples(), ch, out.channels, &mut self.channels);
            self.ready = Ready::Converted;
            &self.channels[..]
        };
        if !self.resampler.is_passthrough() {
            self.resampler.process_into(src, &mut self.resampled);
            self.ready = Ready::Resampled;
        }
        Ok(())
    }
}
