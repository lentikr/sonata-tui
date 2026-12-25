use crate::models::{Playlist, ProviderId, Track};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LocalPlaylist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocalLibrary {
    #[serde(default)]
    pub bookmarked_playlists: Vec<Playlist>,
    #[serde(default)]
    pub custom_playlists: Vec<LocalPlaylist>,
    #[serde(default)]
    next_id: u64,
}

impl LocalLibrary {
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("sonata-tui").join("local_library.json")
    }

    pub fn load(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn is_bookmarked(&self, provider: ProviderId, id: &str) -> bool {
        self.bookmarked_playlists
            .iter()
            .any(|p| p.provider == provider && p.id == id)
    }

    /// Toggles bookmark state for an external playlist. Returns `true` if added, `false` if removed.
    pub fn toggle_bookmark(&mut self, playlist: Playlist) -> bool {
        if let Some(idx) = self
            .bookmarked_playlists
            .iter()
            .position(|p| p.provider == playlist.provider && p.id == playlist.id)
        {
            self.bookmarked_playlists.remove(idx);
            false
        } else {
            self.bookmarked_playlists.push(playlist);
            true
        }
    }

    pub fn remove_bookmark(&mut self, provider: ProviderId, id: &str) -> bool {
        if let Some(idx) = self
            .bookmarked_playlists
            .iter()
            .position(|p| p.provider == provider && p.id == id)
        {
            self.bookmarked_playlists.remove(idx);
            true
        } else {
            false
        }
    }

    pub fn create_playlist(&mut self, name: impl Into<String>) -> &LocalPlaylist {
        let trimmed = name.into().trim().to_string();
        let final_name = if trimmed.is_empty() {
            format!("新建歌单 {}", self.custom_playlists.len() + 1)
        } else {
            trimmed
        };
        self.next_id = self.next_id.saturating_add(1);
        let id = format!("local-{}", self.next_id);
        self.custom_playlists.push(LocalPlaylist {
            id,
            name: final_name,
            tracks: Vec::new(),
        });
        self.custom_playlists.last().unwrap()
    }

    pub fn rename_playlist(&mut self, id: &str, new_name: impl Into<String>) -> bool {
        let trimmed = new_name.into().trim().to_string();
        if trimmed.is_empty() {
            return false;
        }
        if let Some(pl) = self.custom_playlists.iter_mut().find(|p| p.id == id) {
            pl.name = trimmed;
            true
        } else {
            false
        }
    }

    pub fn delete_playlist(&mut self, id: &str) -> bool {
        if let Some(idx) = self.custom_playlists.iter().position(|p| p.id == id) {
            self.custom_playlists.remove(idx);
            true
        } else {
            false
        }
    }

    /// Adds a track to a local custom playlist. Returns `false` if playlist missing or duplicate.
    pub fn add_track(&mut self, playlist_id: &str, track: Track) -> bool {
        let Some(pl) = self
            .custom_playlists
            .iter_mut()
            .find(|p| p.id == playlist_id)
        else {
            return false;
        };
        if pl
            .tracks
            .iter()
            .any(|t| t.provider == track.provider && t.id == track.id)
        {
            return false;
        }
        pl.tracks.push(track);
        true
    }

    pub fn remove_track(&mut self, playlist_id: &str, index: usize) -> Option<Track> {
        let pl = self
            .custom_playlists
            .iter_mut()
            .find(|p| p.id == playlist_id)?;
        if index < pl.tracks.len() {
            Some(pl.tracks.remove(index))
        } else {
            None
        }
    }

    pub fn custom_playlist(&self, id: &str) -> Option<&LocalPlaylist> {
        self.custom_playlists.iter().find(|p| p.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(provider: ProviderId, id: &str, title: &str) -> Track {
        Track {
            provider,
            id: id.into(),
            title: title.into(),
            artists: vec!["测试歌手".into()],
            album: "测试专辑".into(),
            album_id: None,
            duration_ms: 180_000,
            cover_url: None,
            extra: Default::default(),
        }
    }

    fn sample_playlist(provider: ProviderId, id: &str, name: &str) -> Playlist {
        Playlist {
            provider,
            id: id.into(),
            name: name.into(),
            description: None,
            cover_url: None,
            track_count: Some(42),
            creator: Some("Tester".into()),
            is_chart: false,
            extra: Default::default(),
        }
    }

    #[test]
    fn local_library_bookmarks_and_mixed_playlists_persist() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "sonata-local-lib-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = tmp_dir.join("local_library.json");

        let mut lib = LocalLibrary::default();
        let ext_pl = sample_playlist(
            ProviderId::KugouLite,
            "collection_1_663242999_785206_0",
            "粤语精选",
        );
        assert!(lib.toggle_bookmark(ext_pl.clone()));
        assert!(lib.is_bookmarked(ProviderId::KugouLite, "collection_1_663242999_785206_0"));

        let pl_id = lib.create_playlist("通勤混合").id.clone();
        assert!(lib.rename_playlist(&pl_id, "深夜混合"));
        assert!(lib.add_track(&pl_id, sample_track(ProviderId::KugouLite, "k1", "最佳损友")));
        // Duplicate track should be rejected
        assert!(!lib.add_track(&pl_id, sample_track(ProviderId::KugouLite, "k1", "最佳损友")));
        // Mixed-platform NetEase track succeeds
        assert!(lib.add_track(&pl_id, sample_track(ProviderId::Netease, "n1", "晴天")));

        lib.save(&path).expect("save succeeds");
        let loaded = LocalLibrary::load(&path);
        assert_eq!(loaded.bookmarked_playlists.len(), 1);
        assert_eq!(loaded.custom_playlists.len(), 1);
        assert_eq!(loaded.custom_playlists[0].name, "深夜混合");
        assert_eq!(loaded.custom_playlists[0].tracks.len(), 2);

        let mut loaded = loaded;
        let removed = loaded.remove_track(&pl_id, 0).expect("track removed");
        assert_eq!(removed.id, "k1");
        assert_eq!(loaded.custom_playlists[0].tracks.len(), 1);

        assert!(!loaded.toggle_bookmark(ext_pl));
        assert!(loaded.bookmarked_playlists.is_empty());

        assert!(loaded.delete_playlist(&pl_id));
        assert!(loaded.custom_playlists.is_empty());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
