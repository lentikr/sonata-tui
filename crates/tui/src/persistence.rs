use sonata_audio::{AudioDiagnostics, AudioPlayer};
use sonata_core::PlaybackState;
use std::{fs::File, io::Write};
use tokio::{sync::mpsc, task::JoinHandle};

/// Serialize large playlists off the UI thread. Exactly one writer, at most
/// one pending snapshot, and the last position is flushed before normal exit.
pub struct StateWriter {
    tx: mpsc::Sender<PlaybackState>,
    task: JoinHandle<anyhow::Result<()>>,
}

impl StateWriter {
    pub fn new() -> Self {
        let (tx, mut rx) = mpsc::channel::<PlaybackState>(1);
        let task = tokio::spawn(async move {
            let mut last = Ok(());
            while let Some(state) = rx.recv().await {
                last = tokio::task::spawn_blocking(move || state.save_default()).await?;
            }
            last?;
            Ok(())
        });
        Self { tx, task }
    }

    pub fn submit(&self, state: PlaybackState) {
        let _ = self.tx.try_send(state);
    }

    pub async fn finish(self, state: PlaybackState) -> anyhow::Result<()> {
        self.tx
            .send(state)
            .await
            .map_err(|_| anyhow::anyhow!("播放状态写入任务已退出"))?;
        drop(self.tx);
        self.task.await?
    }
}

/// Opt-in, changes only. Never log file names, account data or stream URLs.
pub struct Diagnostics {
    file: Option<File>,
    last: Option<AudioDiagnostics>,
}

impl Diagnostics {
    pub fn from_env() -> Self {
        let file = std::env::var_os("SONATA_AUDIO_LOG")
            .and_then(|path| File::options().create(true).append(true).open(path).ok());
        Self { file, last: None }
    }

    pub fn poll(&mut self, player: &AudioPlayer) {
        let Some(file) = &mut self.file else { return };
        if let Some(stats) = player.diagnostics() {
            if self.last != Some(stats) {
                let _ = writeln!(file, "position_ms={} {stats:?}", player.position_ms());
                self.last = Some(stats);
            }
        }
    }
}
