use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::error::Result;
use crate::models::{LyricLine, ProviderId};

pub const DEFAULT_CACHE_CAP_BYTES: u64 = 500 * 1024 * 1024; // 500 MB

pub const CACHE_CAP_PRESETS: [u64; 5] = [
    200 * 1024 * 1024,
    500 * 1024 * 1024,
    1024 * 1024 * 1024,
    2 * 1024 * 1024 * 1024,
    5 * 1024 * 1024 * 1024,
];

pub fn format_cap_label(bytes: u64) -> String {
    let gb = 1024 * 1024 * 1024;
    if bytes >= gb && bytes % gb == 0 {
        format!("{} GB", bytes / gb)
    } else {
        format!("{} MB", bytes / (1024 * 1024))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheStats {
    pub path: PathBuf,
    pub audio_count: usize,
    pub lyrics_count: usize,
    pub total_bytes: u64,
    pub cap_bytes: u64,
}

impl CacheStats {
    pub fn total_mb(&self) -> f64 {
        self.total_bytes as f64 / (1024.0 * 1024.0)
    }

    pub fn cap_mb(&self) -> f64 {
        self.cap_bytes as f64 / (1024.0 * 1024.0)
    }
}

/// Lightweight local cache manager under `~/.cache/sonata-tui/` (`audio/` & `lyrics/`)
/// with mtime-based eviction when total size exceeds `cap_bytes`.
#[derive(Debug, Clone)]
pub struct CacheManager {
    root: PathBuf,
    cap_bytes: u64,
}

impl CacheManager {
    pub fn default_cache() -> Self {
        let base = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("."));
        Self::new(base.join("sonata-tui"), DEFAULT_CACHE_CAP_BYTES)
    }

    pub fn new(root: PathBuf, cap_bytes: u64) -> Self {
        Self { root, cap_bytes }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn cap_bytes(&self) -> u64 {
        self.cap_bytes
    }

    pub fn set_cap_bytes(&mut self, cap_bytes: u64) -> Result<()> {
        self.cap_bytes = cap_bytes.max(1);
        self.evict_if_needed()?;
        Ok(())
    }

    pub fn step_cap_preset(&mut self, delta: isize) -> Result<u64> {
        let cur_idx = CACHE_CAP_PRESETS
            .iter()
            .position(|&p| p == self.cap_bytes)
            .unwrap_or(1);
        let max_idx = (CACHE_CAP_PRESETS.len() - 1) as isize;
        let next_idx = (cur_idx as isize + delta).clamp(0, max_idx) as usize;
        let new_cap = CACHE_CAP_PRESETS[next_idx];
        self.set_cap_bytes(new_cap)?;
        Ok(new_cap)
    }

    fn audio_dir(&self) -> PathBuf {
        self.root.join("audio")
    }

    fn lyrics_dir(&self) -> PathBuf {
        self.root.join("lyrics")
    }

    fn fnv1a_64(bytes: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }

    fn sanitize_key(provider: ProviderId, track_id: &str) -> String {
        let is_plain_ascii = track_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if is_plain_ascii {
            return format!("{}_{}", provider.key(), track_id);
        }
        // Append deterministic 64-bit FNV-1a digest so non-ASCII/CJK local paths of identical
        // length (e.g. `斯德哥尔摩情人.flac` vs `让我留在你身边.flac`) never collide.
        let hash = Self::fnv1a_64(track_id.as_bytes());
        let prefix: String = track_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .take(64)
            .collect();
        format!("{}_{}_{:016x}", provider.key(), prefix, hash)
    }

    pub fn audio_path(&self, provider: ProviderId, track_id: &str) -> PathBuf {
        self.audio_dir()
            .join(format!("{}.bin", Self::sanitize_key(provider, track_id)))
    }

    pub fn lyrics_path(&self, provider: ProviderId, track_id: &str) -> PathBuf {
        self.lyrics_dir()
            .join(format!("{}.json", Self::sanitize_key(provider, track_id)))
    }

    pub fn existing_audio_path(&self, provider: ProviderId, track_id: &str) -> Option<PathBuf> {
        let p = self.audio_path(provider, track_id);
        p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0).then_some(p)
    }

    pub fn ensure_audio_dir(&self) -> Result<()> {
        fs::create_dir_all(self.audio_dir())?;
        Ok(())
    }

    pub fn evict(&self) -> Result<()> {
        self.evict_if_needed()
    }

    pub fn get_audio(&self, provider: ProviderId, track_id: &str) -> Option<Vec<u8>> {
        let p = self.audio_path(provider, track_id);
        fs::read(p).ok()
    }

    pub fn put_audio(&self, provider: ProviderId, track_id: &str, bytes: &[u8]) -> Result<PathBuf> {
        fs::create_dir_all(self.audio_dir())?;
        let p = self.audio_path(provider, track_id);
        fs::write(&p, bytes)?;
        self.evict_if_needed()?;
        Ok(p)
    }

    pub fn get_lyrics(&self, provider: ProviderId, track_id: &str) -> Option<Vec<LyricLine>> {
        let p = self.lyrics_path(provider, track_id);
        let raw = fs::read_to_string(p).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn put_lyrics(
        &self,
        provider: ProviderId,
        track_id: &str,
        lines: &[LyricLine],
    ) -> Result<()> {
        crate::storage::save_json(&self.lyrics_path(provider, track_id), &lines)?;
        Ok(())
    }

    pub fn stats(&self) -> CacheStats {
        let (audio_count, audio_bytes) = dir_stats(&self.audio_dir());
        let (lyrics_count, lyrics_bytes) = dir_stats(&self.lyrics_dir());
        CacheStats {
            path: self.root.clone(),
            audio_count,
            lyrics_count,
            total_bytes: audio_bytes + lyrics_bytes,
            cap_bytes: self.cap_bytes,
        }
    }

    pub fn clear(&self) -> Result<()> {
        for dir in [self.audio_dir(), self.lyrics_dir()] {
            if dir.exists() {
                fs::remove_dir_all(&dir)?;
            }
        }
        Ok(())
    }

    fn evict_if_needed(&self) -> Result<()> {
        let audio_dir = self.audio_dir();
        if !audio_dir.exists() {
            return Ok(());
        }
        let mut entries: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
        let mut total: u64 = 0;

        for entry in fs::read_dir(&audio_dir)? {
            let entry = entry?;
            if !entry.file_name().to_string_lossy().ends_with(".bin") {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_file() {
                let len = meta.len();
                let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                total += len;
                entries.push((entry.path(), len, mtime));
            }
        }

        if total <= self.cap_bytes {
            return Ok(());
        }

        // Oldest modified first (simple LRU-ish eviction).
        entries.sort_by_key(|(_, _, mtime)| *mtime);
        for (path, len, _) in entries {
            if total <= self.cap_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
            }
        }
        Ok(())
    }
}

fn dir_stats(dir: &Path) -> (usize, u64) {
    let Ok(rd) = fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut count = 0usize;
    let mut bytes = 0u64;
    for entry in rd.flatten() {
        if entry.file_name().to_string_lossy().ends_with(".part") {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                count += 1;
                bytes += meta.len();
            }
        }
    }
    (count, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cache(name: &str, cap: u64) -> CacheManager {
        let dir = std::env::temp_dir().join(format!("sonata_cache_{}_{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        CacheManager::new(dir, cap)
    }

    #[test]
    fn put_get_stats_and_clear_cache() {
        let cache = temp_cache("basic", 1024 * 1024);
        let audio = vec![1u8; 512];
        cache.put_audio(ProviderId::Netease, "123", &audio).unwrap();
        assert_eq!(cache.get_audio(ProviderId::Netease, "123"), Some(audio));

        let lines = vec![LyricLine {
            timestamp_ms: 1000,
            text: "Hello".into(),
        }];
        cache
            .put_lyrics(ProviderId::Netease, "123", &lines)
            .unwrap();
        assert_eq!(cache.get_lyrics(ProviderId::Netease, "123"), Some(lines));

        let s = cache.stats();
        assert_eq!(s.audio_count, 1);
        assert_eq!(s.lyrics_count, 1);
        assert!(s.total_bytes > 512);

        cache.clear().unwrap();
        let s2 = cache.stats();
        assert_eq!(s2.audio_count, 0);
        assert_eq!(s2.lyrics_count, 0);
        assert_eq!(s2.total_bytes, 0);
        let _ = fs::remove_dir_all(cache.root());
    }

    #[test]
    fn evicts_oldest_audio_when_exceeding_cap() {
        let cache = temp_cache("evict", 1200);
        cache
            .put_audio(ProviderId::KugouLite, "a", &vec![0u8; 600])
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        cache
            .put_audio(ProviderId::KugouLite, "b", &vec![1u8; 600])
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        cache
            .put_audio(ProviderId::KugouLite, "c", &vec![2u8; 600])
            .unwrap();

        let s = cache.stats();
        assert!(s.total_bytes <= 1200);
        assert!(cache.get_audio(ProviderId::KugouLite, "a").is_none());
        assert!(cache.get_audio(ProviderId::KugouLite, "c").is_some());
        let _ = fs::remove_dir_all(cache.root());
    }

    #[test]
    fn lowering_cap_triggers_eviction_immediately() {
        let tmp = std::env::temp_dir().join(format!(
            "sonata-cache-cap-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut cache = CacheManager::new(tmp.clone(), 1024);
        cache.put_audio(ProviderId::KugouLite, "old", &vec![1u8; 400]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        cache.put_audio(ProviderId::Netease, "new", &vec![2u8; 400]).unwrap();
        assert_eq!(cache.stats().audio_count, 2);

        cache.set_cap_bytes(500).unwrap();
        assert_eq!(cache.cap_bytes(), 500);
        assert_eq!(cache.stats().audio_count, 1);
        assert!(cache.get_audio(ProviderId::Netease, "new").is_some());
        assert!(cache.get_audio(ProviderId::KugouLite, "old").is_none());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn v194_cjk_local_paths_of_same_length_never_collide() {
        let p1 = "/music/Eason/斯德哥尔摩情人.flac";
        let p2 = "/music/Eason/让我留在你身边.flac";
        let k1 = CacheManager::sanitize_key(ProviderId::Local, p1);
        let k2 = CacheManager::sanitize_key(ProviderId::Local, p2);
        assert_ne!(k1, k2, "different CJK paths must produce distinct cache keys");
        // Plain ASCII online track IDs stay backward compatible.
        assert_eq!(CacheManager::sanitize_key(ProviderId::Netease, "12345"), "netease_12345");
    }
    #[test]
    fn eviction_does_not_unlink_an_active_download() {
        let cache = temp_cache("partial", 10);
        cache.ensure_audio_dir().unwrap();
        let part = cache.audio_dir().join("download.part");
        fs::write(&part, [0; 512]).unwrap();
        cache.put_audio(ProviderId::Netease, "ok", &[1; 8]).unwrap();
        assert!(part.is_file());
        assert_eq!(cache.stats().audio_count, 1);
        assert_eq!(cache.stats().total_bytes, 8);
        cache.put_audio(ProviderId::Netease, "bad", &[]).unwrap();
        assert!(cache.existing_audio_path(ProviderId::Netease, "bad").is_none());
        let _ = fs::remove_dir_all(cache.root());
    }

}
