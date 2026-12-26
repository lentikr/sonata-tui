use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    Arc, Mutex, OnceLock,
};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::analyzer::{Analyzer, AudioSnapshot, FFT_SIZE};
pub use crate::decoder::PreparedTrack;
use crate::output::{Controls, Output, NO_SEEK};
use crate::ring::clamp_seek_ms;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("network error: {0}")]
    Network(String),
    #[error("decode error: {0}")]
    Decode(String),
    #[error("audio device error: {0}")]
    Device(String),
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
}

/// A decoder can only publish to its own session, including when it exits
/// after its replacement has started. The callback never takes these locks.
pub(crate) struct Session {
    pub controls: Arc<Controls>,
    pub output: OnceLock<Arc<Output>>,
    pub skipped_packets: AtomicU64,
    pub headless: AtomicBool,
    pub error: Mutex<Option<AudioError>>,
    ended: AtomicBool,
    finished: AtomicBool,
}

impl Session {
    fn position_ms(&self) -> u64 {
        let pending = self.controls.seek.load(Ordering::Acquire);
        if pending != NO_SEEK {
            return pending;
        }
        self.output.get().map_or(0, |o| o.position_ms())
    }

    fn paused(&self) -> bool {
        self.controls.paused.load(Ordering::Relaxed)
    }
}

#[derive(Default)]
struct State {
    session: Option<Arc<Session>>,
    snapshot: AudioSnapshot,
    analyzer: Option<Analyzer>,
    last_fft: Option<Instant>,
    request: u64,
}

impl State {
    fn cancel(&mut self) {
        if let Some(session) = self.session.take() {
            session.controls.cancelled.store(true, Ordering::Release);
            session.controls.wake();
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Clone)]
pub struct AudioPlayer {
    state: Arc<Mutex<State>>,
    volume_bits: Arc<AtomicU32>,
}

impl Default for AudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioPlayer {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State::default())),
            volume_bits: Arc::new(AtomicU32::new(0.8f32.to_bits())),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn snapshot(&self) -> AudioSnapshot {
        self.snapshot_with_visualizer(true)
    }

    pub fn snapshot_with_visualizer(&self, enabled: bool) -> AudioSnapshot {
        let mut guard = self.state();
        let State {
            session,
            snapshot,
            analyzer,
            last_fft,
            ..
        } = &mut *guard;
        if let Some(session) = session {
            snapshot.is_playing = !session.paused() && !session.ended.load(Ordering::Acquire);
            snapshot.position_ms = session.position_ms();
            if let Some(out) = session.output.get() {
                snapshot.sample_rate = out.rate;
                if enabled
                    && snapshot.is_playing
                    && last_fft.is_none_or(|t| t.elapsed() >= Duration::from_millis(12))
                {
                    let mut mono = [0.0; FFT_SIZE];
                    let n = out.ring.peek_mono(out.channels, self.volume(), &mut mono);
                    if n > 0 {
                        analyzer
                            .get_or_insert_with(Analyzer::default_analyzer)
                            .analyze(&mono[..n], out.rate, snapshot);
                        *last_fft = Some(Instant::now());
                    }
                }
            }
        }
        snapshot.clone()
    }

    pub fn position_ms(&self) -> u64 {
        self.state().session.as_ref().map_or(0, |s| s.position_ms())
    }

    pub fn is_paused(&self) -> bool {
        self.state().session.as_ref().is_some_and(|s| s.paused())
    }

    pub fn take_finished(&self) -> bool {
        self.state()
            .session
            .as_ref()
            .is_some_and(|s| s.finished.swap(false, Ordering::AcqRel))
    }

    pub fn take_error(&self) -> Option<AudioError> {
        let state = self.state();
        let session = state.session.as_ref()?;
        let error = session.error.lock().ok()?.take();
        error
    }

    /// Sampled by the UI, never formatted or written from the callback.
    pub fn diagnostics(&self) -> Option<AudioDiagnostics> {
        let state = self.state();
        let session = state.session.as_ref()?;
        let out = session.output.get()?;
        Some(AudioDiagnostics {
            session: state.request,
            rate: out.rate,
            channels: out.channels,
            headless: session.headless.load(Ordering::Relaxed),
            underruns: out.underruns.load(Ordering::Relaxed),
            missing_frames: out.missing_frames.load(Ordering::Relaxed),
            device_errors: out.device_errors.load(Ordering::Relaxed),
            late_callbacks: out.late_callbacks.load(Ordering::Relaxed),
            skipped_packets: session.skipped_packets.load(Ordering::Relaxed),
        })
    }

    pub fn toggle_pause(&self) {
        if let Some(s) = &self.state().session {
            s.controls.paused.fetch_xor(true, Ordering::AcqRel);
            s.controls.wake();
        }
    }

    pub fn set_volume(&self, vol: f32) {
        if vol.is_finite() {
            self.volume_bits
                .store(vol.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
    }

    pub fn seek_to(&self, target_ms: u64) {
        let state = self.state();
        if let Some(s) = &state.session {
            let target = clamp_seek_ms(target_ms.min(NO_SEEK - 1), 0, state.snapshot.duration_ms);
            s.controls.seek.store(target, Ordering::Release);
            s.controls.wake();
        }
    }

    pub fn seek_by(&self, delta_ms: i64) -> Option<u64> {
        let state = self.state();
        let s = state.session.as_ref()?;
        let target =
            clamp_seek_ms(s.position_ms(), delta_ms, state.snapshot.duration_ms).min(NO_SEEK - 1);
        s.controls.seek.store(target, Ordering::Release);
        s.controls.wake();
        Some(target)
    }

    pub fn stop(&self) {
        let mut state = self.state();
        state.request = state.request.wrapping_add(1);
        state.cancel();
        state.snapshot = AudioSnapshot::default();
        state.analyzer = None;
    }

    /// File opening, probing and codec initialization run off the UI thread.
    pub async fn prepare_file(path: PathBuf) -> Result<PreparedTrack, AudioError> {
        tokio::task::spawn_blocking(move || {
            PreparedTrack::open(Box::new(std::fs::File::open(path)?))
        })
        .await
        .map_err(|e| AudioError::Decode(e.to_string()))?
    }

    /// Commit only after the caller has accepted the corresponding request.
    pub fn play_prepared(&self, track: PreparedTrack, duration_ms: u64, start_ms: u64) {
        let mut state = self.state();
        state.request = state.request.wrapping_add(1);
        self.start(&mut state, track, duration_ms, start_ms);
    }

    fn start(&self, state: &mut State, track: PreparedTrack, duration_ms: u64, start_ms: u64) {
        state.cancel();
        let start = clamp_seek_ms(start_ms.min(NO_SEEK - 1), 0, duration_ms);
        let session = Arc::new(Session {
            controls: Arc::new(Controls::new(self.volume_bits.clone(), start)),
            output: OnceLock::new(),
            skipped_packets: AtomicU64::new(0),
            headless: AtomicBool::new(false),
            error: Mutex::new(None),
            ended: AtomicBool::new(false),
            finished: AtomicBool::new(false),
        });
        state.snapshot = AudioSnapshot {
            duration_ms,
            ..Default::default()
        };
        state.analyzer = None;
        state.last_fft = None;
        state.session = Some(session.clone());
        tokio::task::spawn_blocking(move || {
            let result = track.run(&session);
            session.ended.store(true, Ordering::Release);
            match result {
                Ok(()) => session.finished.store(true, Ordering::Release),
                Err(err) => {
                    if let Ok(mut slot) = session.error.lock() {
                        *slot = Some(err);
                    }
                }
            }
        });
    }

    async fn play_when_ready(
        &self,
        prepare: impl std::future::Future<Output = Result<PreparedTrack, AudioError>>,
        duration_ms: u64,
    ) -> Result<(), AudioError> {
        let request = {
            let mut state = self.state();
            state.request = state.request.wrapping_add(1);
            state.request
        };
        let track = prepare.await?;
        let mut state = self.state();
        if state.request == request {
            self.start(&mut state, track, duration_ms, 0);
        }
        Ok(())
    }

    pub async fn play_bytes(&self, bytes: Vec<u8>, duration_ms: u64) -> Result<(), AudioError> {
        let prepare = async move {
            tokio::task::spawn_blocking(move || PreparedTrack::open(Box::new(Cursor::new(bytes))))
                .await
                .map_err(|e| AudioError::Decode(e.to_string()))?
        };
        self.play_when_ready(prepare, duration_ms).await
    }

    pub async fn play_file(&self, path: PathBuf, duration_ms: u64) -> Result<(), AudioError> {
        self.play_when_ready(Self::prepare_file(path), duration_ms)
            .await
    }

    pub async fn play_url(&self, url: String, duration_ms: u64) -> Result<(), AudioError> {
        self.play_when_ready(Self::prepare_download(&url, None), duration_ms)
            .await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioDiagnostics {
    pub session: u64,
    pub rate: u32,
    pub channels: usize,
    pub headless: bool,
    pub underruns: u64,
    pub missing_frames: u64,
    pub device_errors: u64,
    pub late_callbacks: u64,
    pub skipped_packets: u64,
}
