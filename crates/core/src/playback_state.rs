use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::models::Track;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlaybackState {
    #[serde(default)]
    pub queue: Vec<Track>,
    #[serde(default)]
    pub queue_index: Option<usize>,
    #[serde(default)]
    pub now_playing: Option<Track>,
    #[serde(default)]
    pub position_ms: u64,
    #[serde(default)]
    pub main_title: String,
    #[serde(default)]
    pub main_tracks: Vec<Track>,
    #[serde(default)]
    pub sidebar_tab: String,
    #[serde(default)]
    pub active_local_playlist_id: Option<String>,
}

impl PlaybackState {
    pub fn default_path() -> PathBuf {
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        base.join("sonata-tui").join("playback_state.json")
    }

    pub fn load_default() -> Self {
        Self::load_from(&Self::default_path())
    }

    pub fn save_default(&self) -> Result<()> {
        self.save_to(&Self::default_path())
    }

    /// Loads state gracefully; missing, empty, or corrupt files return `Self::default()`.
    pub fn load_from(path: &Path) -> Self {
        if !path.exists() {
            return Self::default();
        }
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        if raw.trim().is_empty() {
            return Self::default();
        }
        serde_json::from_str::<Self>(&raw)
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let data = serde_json::to_string_pretty(self)?;
        let tmp_name = format!(
            ".{}.tmp.{}",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("playback_state.json"),
            std::process::id()
        );
        let tmp_path = path.with_file_name(tmp_name);
        std::fs::write(&tmp_path, data)?;
        if let Err(e) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e.into());
        }
        Ok(())
    }

    /// Validates indices and clamps `position_ms` to `0..=duration_ms` when known.
    pub fn sanitized(mut self) -> Self {
        if self.queue.is_empty() {
            self.queue_index = None;
        } else if let Some(idx) = self.queue_index {
            if idx >= self.queue.len() {
                self.queue_index = None;
            }
        }
        if self.now_playing.is_none() {
            if let Some(idx) = self.queue_index {
                self.now_playing = self.queue.get(idx).cloned();
            }
        }
        if let Some(track) = &self.now_playing {
            if track.duration_ms > 0 {
                self.position_ms = self.position_ms.min(track.duration_ms);
            }
        } else {
            self.position_ms = 0;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ProviderId;

    fn sample_track(id: &str, dur: u64) -> Track {
        Track {
            provider: ProviderId::Netease,
            id: id.into(),
            title: format!("Song {}", id),
            artists: vec!["Artist".into()],
            album: "Album".into(),
            album_id: None,
            duration_ms: dur,
            cover_url: None,
            extra: Default::default(),
        }
    }

    #[test]
    fn roundtrip_playback_state_save_and_load() {
        let dir = std::env::temp_dir().join(format!("sonata_pb_test_{}", std::process::id()));
        let path = dir.join("playback_state.json");
        let _ = std::fs::remove_dir_all(&dir);

        let t1 = sample_track("1", 240_000);
        let t2 = sample_track("2", 180_000);
        let state = PlaybackState {
            queue: vec![t1.clone(), t2.clone()],
            queue_index: Some(1),
            now_playing: Some(t2.clone()),
            position_ms: 83_450,
            main_title: "我的歌单".into(),
            main_tracks: vec![t1, t2],
            sidebar_tab: "local".into(),
            active_local_playlist_id: Some("pl_123".into()),
        };
        state.save_to(&path).unwrap();

        let loaded = PlaybackState::load_from(&path);
        assert_eq!(loaded, state);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn graceful_fallback_and_clamping_on_corrupt_or_out_of_range_state() {
        let dir = std::env::temp_dir().join(format!("sonata_pb_bad_{}", std::process::id()));
        let path = dir.join("playback_state.json");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Missing file -> default
        assert_eq!(PlaybackState::load_from(&path), PlaybackState::default());

        // Corrupt JSON -> default
        std::fs::write(&path, "{not valid json").unwrap();
        assert_eq!(PlaybackState::load_from(&path), PlaybackState::default());

        // Out-of-range queue_index & position_ms > duration_ms -> sanitized cleanly
        let t1 = sample_track("1", 100_000);
        let bad = PlaybackState {
            queue: vec![t1.clone()],
            queue_index: Some(99),
            now_playing: Some(t1),
            position_ms: 999_999,
            ..Default::default()
        };
        bad.save_to(&path).unwrap();
        let loaded = PlaybackState::load_from(&path);
        assert_eq!(loaded.queue_index, None);
        assert_eq!(loaded.position_ms, 100_000);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
