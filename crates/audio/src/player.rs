use std::io::{BufReader, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn shared_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

use symphonia::core::audio::{AudioBufferRef, Signal};
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::units::Time;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use thiserror::Error;

use crate::analyzer::{Analyzer, AudioSnapshot};
use crate::ring::{clamp_seek_ms, convert_channels_into, samples_for_ms, LinearResampler, PcmRingBuffer};

/// Ring buffer holds ~2 seconds of stereo 48kHz audio for smooth glitch-free playback.
const RING_CAPACITY_SAMPLES: usize = 48_000 * 2 * 2;
const NO_SEEK: u64 = u64::MAX;

/// Read-buffered `std::fs::File` wrapper implementing `symphonia`'s `MediaSource`.
struct BufferedFile {
    reader: BufReader<std::fs::File>,
    len: Option<u64>,
}

impl BufferedFile {
    fn new(file: std::fs::File) -> Self {
        let len = file.metadata().ok().map(|m| m.len());
        Self {
            reader: BufReader::with_capacity(256 * 1024, file),
            len,
        }
    }
}

impl Read for BufferedFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.reader.read(buf)
    }
}

impl Seek for BufferedFile {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.reader.seek(pos)
    }
}

impl symphonia::core::io::MediaSource for BufferedFile {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.len
    }
}

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("network error: {0}")]
    Network(String),
    #[error("decode error: {0}")]
    Decode(String),
    #[error("audio device error: {0}")]
    Device(String),
}

/// High-level audio player wiring `symphonia` -> `PcmRingBuffer` -> `cpal`
/// with simultaneous real-time waveform + FFT spectrum analysis.
#[derive(Clone)]
pub struct AudioPlayer {
    snapshot: Arc<Mutex<AudioSnapshot>>,
    paused: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    volume_bits: Arc<AtomicU32>,
    ring: PcmRingBuffer,
    finished: Arc<AtomicBool>,
    seek_target_ms: Arc<AtomicU64>,
}

impl Default for AudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioPlayer {
    pub fn new() -> Self {
        Self {
            snapshot: Arc::new(Mutex::new(AudioSnapshot::default())),
            paused: Arc::new(AtomicBool::new(false)),
            generation: Arc::new(AtomicU64::new(0)),
            volume_bits: Arc::new(AtomicU32::new(0.8f32.to_bits())),
            ring: PcmRingBuffer::new(RING_CAPACITY_SAMPLES),
            finished: Arc::new(AtomicBool::new(false)),
            seek_target_ms: Arc::new(AtomicU64::new(NO_SEEK)),
        }
    }

    pub fn snapshot(&self) -> AudioSnapshot {
        self.snapshot
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn take_finished(&self) -> bool {
        self.finished.swap(false, Ordering::AcqRel)
    }

    pub fn toggle_pause(&self) {
        let cur = self.paused.load(Ordering::Relaxed);
        self.paused.store(!cur, Ordering::Relaxed);
        if let Ok(mut snap) = self.snapshot.lock() {
            snap.is_playing = cur;
        }
    }

    pub fn set_volume(&self, vol: f32) {
        let clamped = vol.clamp(0.0, 1.0);
        self.volume_bits.store(clamped.to_bits(), Ordering::Relaxed);
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
    }

    pub fn seek_to(&self, target_ms: u64) {
        self.seek_target_ms.store(target_ms, Ordering::Release);
        if let Ok(mut snap) = self.snapshot.lock() {
            let max_ms = snap.duration_ms;
            snap.position_ms = if max_ms > 0 { target_ms.min(max_ms) } else { target_ms };
        }
    }

    pub fn seek_by(&self, delta_ms: i64) -> Option<u64> {
        let (cur, dur, playing) = self
            .snapshot
            .lock()
            .ok()
            .map(|s| (s.position_ms, s.duration_ms, s.is_playing))?;
        if !playing && dur == 0 {
            return None;
        }
        let target = clamp_seek_ms(cur, delta_ms, dur);
        self.seek_to(target);
        Some(target)
    }

    pub fn stop(&self) {
        // Bump generation to immediately cancel any running decoder task without blocking UI.
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.ring.clear();
        self.finished.store(false, Ordering::Release);
        self.seek_target_ms.store(NO_SEEK, Ordering::Release);
        if let Ok(mut snap) = self.snapshot.lock() {
            snap.is_playing = false;
            snap.waveform.fill(0.0);
            snap.spectrum.fill(0.0);
        }
    }

    /// Downloads audio stream from `url` and starts decoding into the ring buffer + `cpal` output.
    /// Gracefully falls back to visualizer-only playback if no output device is available.
    pub async fn play_bytes(&self, bytes: Vec<u8>, duration_ms: u64) -> Result<(), AudioError> {
        let gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.ring.clear();
        self.paused.store(false, Ordering::Relaxed);
        self.finished.store(false, Ordering::Release);
        self.seek_target_ms.store(NO_SEEK, Ordering::Release);

        if let Ok(mut snap) = self.snapshot.lock() {
            snap.duration_ms = duration_ms;
            snap.position_ms = 0;
            snap.is_playing = true;
        }

        let snapshot = self.snapshot.clone();
        let paused = self.paused.clone();
        let generation = self.generation.clone();
        let volume_bits = self.volume_bits.clone();
        let ring = self.ring.clone();
        let finished = self.finished.clone();
        let seek_target_ms = self.seek_target_ms.clone();

        tokio::task::spawn_blocking(move || {
            let _ = decode_loop_source(
                Box::new(Cursor::new(bytes)),
                gen,
                snapshot,
                paused,
                generation,
                volume_bits,
                ring,
                finished,
                seek_target_ms,
            );
        });

        Ok(())
    }

    /// Streams audio directly from a file on disk without holding the entire track in RAM.
    pub async fn play_file(&self, path: PathBuf, duration_ms: u64) -> Result<(), AudioError> {
        let gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.ring.clear();
        self.paused.store(false, Ordering::Relaxed);
        self.finished.store(false, Ordering::Release);
        self.seek_target_ms.store(NO_SEEK, Ordering::Release);

        if let Ok(mut snap) = self.snapshot.lock() {
            snap.duration_ms = duration_ms;
            snap.position_ms = 0;
            snap.is_playing = true;
        }

        let snapshot = self.snapshot.clone();
        let paused = self.paused.clone();
        let generation = self.generation.clone();
        let volume_bits = self.volume_bits.clone();
        let ring = self.ring.clone();
        let finished = self.finished.clone();
        let seek_target_ms = self.seek_target_ms.clone();

        tokio::task::spawn_blocking(move || {
            if let Ok(file) = std::fs::File::open(&path) {
                let _ = decode_loop_source(
                    Box::new(BufferedFile::new(file)),
                    gen,
                    snapshot,
                    paused,
                    generation,
                    volume_bits,
                    ring,
                    finished,
                    seek_target_ms,
                );
            }
        });

        Ok(())
    }

    /// Streams HTTP audio chunks directly to `dest` (via atomic `.part` rename) using a reused client.
    pub async fn download_to_file(url: &str, dest: &Path) -> Result<(), AudioError> {
        if let Some(parent) = dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut resp = shared_http_client()
            .get(url)
            .send()
            .await
            .map_err(|e| AudioError::Network(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(AudioError::Network(format!("HTTP {}", resp.status())));
        }
        let tmp_path = dest.with_extension("part");
        let file = std::fs::File::create(&tmp_path)
            .map_err(|e| AudioError::Network(e.to_string()))?;
        let mut writer = std::io::BufWriter::with_capacity(64 * 1024, file);
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| AudioError::Network(e.to_string()))?
        {
            if let Err(e) = writer.write_all(&chunk) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(AudioError::Network(e.to_string()));
            }
        }
        if let Err(e) = writer.flush() {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(AudioError::Network(e.to_string()));
        }
        drop(writer);
        std::fs::rename(&tmp_path, dest).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            AudioError::Network(e.to_string())
        })?;
        Ok(())
    }

    #[allow(dead_code)]
    pub async fn download_bytes(url: &str) -> Result<Vec<u8>, AudioError> {
        Ok(shared_http_client()
            .get(url)
            .send()
            .await
            .map_err(|e| AudioError::Network(e.to_string()))?
            .bytes()
            .await
            .map_err(|e| AudioError::Network(e.to_string()))?
            .to_vec())
    }

    #[allow(dead_code)]
    pub async fn play_url(&self, url: String, duration_ms: u64) -> Result<(), AudioError> {
        let gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.ring.clear();
        self.paused.store(false, Ordering::Relaxed);
        self.finished.store(false, Ordering::Release);
        self.seek_target_ms.store(NO_SEEK, Ordering::Release);

        let bytes = shared_http_client()
            .get(&url)
            .send()
            .await
            .map_err(|e| AudioError::Network(e.to_string()))?
            .bytes()
            .await
            .map_err(|e| AudioError::Network(e.to_string()))?
            .to_vec();

        if self.generation.load(Ordering::Acquire) != gen {
            return Ok(());
        }

        self.play_bytes(bytes, duration_ms).await
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_loop_source(
    source: Box<dyn symphonia::core::io::MediaSource>,
    my_gen: u64,
    snapshot: Arc<Mutex<AudioSnapshot>>,
    paused: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    volume_bits: Arc<AtomicU32>,
    ring: PcmRingBuffer,
    finished: Arc<AtomicBool>,
    seek_target_ms: Arc<AtomicU64>,
) -> Result<(), AudioError> {
    let mss = MediaSourceStream::new(source, Default::default());
    let hint = Hint::new();
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| AudioError::Decode(e.to_string()))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| AudioError::Decode("no supported audio track found".into()))?;
    let track_id = track.id;
    let src_sample_rate = track.codec_params.sample_rate.unwrap_or(44_100);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| AudioError::Decode(e.to_string()))?;

    // Dedicated SPSC ring for this decoder generation guarantees strictly 1 producer & 1 consumer.
    let _ = ring;
    let stream_ring = PcmRingBuffer::new(RING_CAPACITY_SAMPLES);

    #[cfg(feature = "audio-output")]
    let output_ctx = try_open_cpal_output(stream_ring.clone(), paused.clone(), volume_bits.clone());
    #[cfg(feature = "audio-output")]
    let (dst_sample_rate, dst_channels, _cpal_stream) = match output_ctx {
        Some(ctx) => (ctx.sample_rate, ctx.channels, Some(ctx.stream)),
        None => (src_sample_rate, 2usize, None),
    };
    #[cfg(not(feature = "audio-output"))]
    let (dst_sample_rate, dst_channels) = (src_sample_rate, 2usize);

    let mut analyzer = Analyzer::default_analyzer();
    let mut local_snap = AudioSnapshot::default();
    let mut mono_buf: Vec<f32> = Vec::with_capacity(2048);
    let mut interleaved_buf: Vec<f32> = Vec::with_capacity(4096);
    let mut ch_buf: Vec<f32> = Vec::with_capacity(4096);
    let mut resampled_buf: Vec<f32> = Vec::with_capacity(8192);
    let mut resampler = LinearResampler::new(dst_channels, src_sample_rate, dst_sample_rate);
    let mut decoded_frames: u64 = 0;

    loop {
        if generation.load(Ordering::Acquire) != my_gen {
            return Ok(());
        }

        let pending_seek = seek_target_ms.swap(NO_SEEK, Ordering::AcqRel);
        if pending_seek != NO_SEEK {
            let target_time = Time::from(Duration::from_millis(pending_seek));
            let actual_ms = match format.seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time: target_time,
                    track_id: Some(track_id),
                },
            ) {
                Ok(_seeked) => pending_seek,
                Err(_) => pending_seek,
            };
            decoder.reset();
            let baseline = samples_for_ms(actual_ms, dst_sample_rate, dst_channels);
            stream_ring.reset_for_seek(baseline);
            resampler.reset();
            decoded_frames = (actual_ms.saturating_mul(src_sample_rate as u64)) / 1000;
            if let Ok(mut snap) = snapshot.lock() {
                snap.position_ms = actual_ms;
            }
        }

        if paused.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(25));
            continue;
        }

        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(_) => continue,
        };

        let vol = f32::from_bits(volume_bits.load(Ordering::Relaxed));
        mono_buf.clear();
        interleaved_buf.clear();
        let (frames, src_ch) = extract_interleaved_and_mono(&decoded, vol, &mut interleaved_buf, &mut mono_buf);
        decoded_frames += frames as u64;

        // Feed exact same decoded mono PCM samples into real-time waveform + FFT analyzer.
        // Derive `position_ms` from actually consumed/played cpal samples (NOT decoded ahead frames)
        // so lyrics and progress bar stay tightly synced with speaker output.
        #[cfg(feature = "audio-output")]
        let played_ms = if _cpal_stream.is_some() {
            stream_ring.played_ms(dst_sample_rate, dst_channels)
        } else {
            (decoded_frames * 1000) / src_sample_rate.max(1) as u64
        };
        #[cfg(not(feature = "audio-output"))]
        let played_ms = (decoded_frames * 1000) / src_sample_rate.max(1) as u64;

        // Compute FFT outside the mutex so the UI/control thread never contends on FFT work.
        analyzer.analyze(&mono_buf, src_sample_rate, &mut local_snap);
        if let Ok(mut snap) = snapshot.lock() {
            snap.waveform.clear();
            snap.waveform.extend_from_slice(&local_snap.waveform);
            snap.spectrum.clear();
            snap.spectrum.extend_from_slice(&local_snap.spectrum);
            snap.peak_spectrum.clear();
            snap.peak_spectrum.extend_from_slice(&local_snap.peak_spectrum);
            snap.rms = local_snap.rms;
            snap.peak = local_snap.peak;
            snap.sample_rate = local_snap.sample_rate;
            snap.position_ms = played_ms;
            snap.is_playing = true;
        }

        // Channel convert & stateful cross-packet resample with zero unnecessary allocations.
        let ch_src: &[f32] = if src_ch == dst_channels {
            &interleaved_buf
        } else {
            convert_channels_into(&interleaved_buf, src_ch, dst_channels, &mut ch_buf);
            &ch_buf
        };
        let to_push: &[f32] = if resampler.is_passthrough() {
            ch_src
        } else {
            resampler.process_into(ch_src, &mut resampled_buf);
            &resampled_buf
        };

        // Push into bounded lock-free SPSC ring buffer with non-busy backpressure.
        let mut written = 0usize;
        while written < to_push.len() {
            if generation.load(Ordering::Acquire) != my_gen {
                return Ok(());
            }
            if paused.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }
            let n = stream_ring.push_slice(&to_push[written..]);
            written += n;
            if n == 0 {
                // In headless mode without a cpal consumer, pace by packet duration and discard oldest overflow.
                #[cfg(feature = "audio-output")]
                let has_device = _cpal_stream.is_some();
                #[cfg(not(feature = "audio-output"))]
                let has_device = false;

                if has_device {
                    std::thread::sleep(Duration::from_millis(8));
                } else {
                    stream_ring.clear();
                    std::thread::sleep(Duration::from_millis(12));
                }
            }
        }
    }

    stream_ring.set_eof(true);
    // Wait briefly for trailing ring buffer audio to drain.
    while !stream_ring.is_eof() {
        if generation.load(Ordering::Acquire) != my_gen {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    if generation.load(Ordering::Acquire) == my_gen {
        if let Ok(mut snap) = snapshot.lock() {
            snap.is_playing = false;
        }
        finished.store(true, Ordering::Release);
    }

    Ok(())
}

fn extract_interleaved_and_mono(
    decoded: &AudioBufferRef<'_>,
    vol: f32,
    interleaved: &mut Vec<f32>,
    mono: &mut Vec<f32>,
) -> (usize, usize) {
    match decoded {
        AudioBufferRef::F32(buf) => {
            let frames = buf.frames();
            let ch = buf.spec().channels.count().max(1);
            for i in 0..frames {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let s = buf.chan(c)[i];
                    interleaved.push(s);
                    sum += s;
                }
                mono.push((sum / ch as f32) * vol);
            }
            (frames, ch)
        }
        AudioBufferRef::S16(buf) => {
            let frames = buf.frames();
            let ch = buf.spec().channels.count().max(1);
            for i in 0..frames {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let s = buf.chan(c)[i] as f32 / i16::MAX as f32;
                    interleaved.push(s);
                    sum += s;
                }
                mono.push((sum / ch as f32) * vol);
            }
            (frames, ch)
        }
        AudioBufferRef::U8(buf) => {
            let frames = buf.frames();
            let ch = buf.spec().channels.count().max(1);
            for i in 0..frames {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let s = (buf.chan(c)[i] as f32 - 128.0) / 128.0;
                    interleaved.push(s);
                    sum += s;
                }
                mono.push((sum / ch as f32) * vol);
            }
            (frames, ch)
        }
        _ => (0, 2),
    }
}

#[cfg(feature = "audio-output")]
struct CpalOutputContext {
    stream: cpal::Stream,
    sample_rate: u32,
    channels: usize,
}

#[cfg(feature = "audio-output")]
fn try_open_cpal_output(
    ring: PcmRingBuffer,
    paused: Arc<AtomicBool>,
    volume_bits: Arc<AtomicU32>,
) -> Option<CpalOutputContext> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::SampleFormat;

    let host = cpal::default_host();
    let device = host.default_output_device()?;
    let config = device.default_output_config().ok()?;
    let sample_rate = config.sample_rate().0;
    let channels = config.channels() as usize;
    let sample_format = config.sample_format();
    let err_fn = |_| {};

    let stream = match sample_format {
        SampleFormat::F32 => {
            let mut scratch = Vec::with_capacity(8192);
            device
                .build_output_stream(
                    &config.into(),
                    move |data: &mut [f32], _| {
                        if paused.load(Ordering::Relaxed) {
                            data.fill(0.0);
                            return;
                        }
                        let vol = f32::from_bits(volume_bits.load(Ordering::Relaxed));
                        scratch.resize(data.len(), 0.0);
                        ring.pop_into(&mut scratch);
                        for (dst, &src) in data.iter_mut().zip(scratch.iter()) {
                            *dst = (src * vol).clamp(-1.0, 1.0);
                        }
                    },
                    err_fn,
                    None,
                )
                .ok()?
        }
        SampleFormat::I16 => {
            let mut scratch = Vec::with_capacity(8192);
            device
                .build_output_stream(
                    &config.into(),
                    move |data: &mut [i16], _| {
                        if paused.load(Ordering::Relaxed) {
                            data.fill(0);
                            return;
                        }
                        let vol = f32::from_bits(volume_bits.load(Ordering::Relaxed));
                        scratch.resize(data.len(), 0.0);
                        ring.pop_into(&mut scratch);
                        for (dst, &src) in data.iter_mut().zip(scratch.iter()) {
                            let s = (src * vol).clamp(-1.0, 1.0);
                            *dst = (s * i16::MAX as f32) as i16;
                        }
                    },
                    err_fn,
                    None,
                )
                .ok()?
        }
        SampleFormat::U16 => {
            let mut scratch = Vec::with_capacity(8192);
            device
                .build_output_stream(
                    &config.into(),
                    move |data: &mut [u16], _| {
                        if paused.load(Ordering::Relaxed) {
                            data.fill(u16::MAX / 2);
                            return;
                        }
                        let vol = f32::from_bits(volume_bits.load(Ordering::Relaxed));
                        scratch.resize(data.len(), 0.0);
                        ring.pop_into(&mut scratch);
                        for (dst, &src) in data.iter_mut().zip(scratch.iter()) {
                            let s = (src * vol).clamp(-1.0, 1.0);
                            *dst = ((s * 0.5 + 0.5) * u16::MAX as f32) as u16;
                        }
                    },
                    err_fn,
                    None,
                )
                .ok()?
        }
        _ => return None,
    };

    let _ = stream.play();
    Some(CpalOutputContext {
        stream,
        sample_rate,
        channels,
    })
}
