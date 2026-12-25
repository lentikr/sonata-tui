use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::models::{ProviderId, Quality};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconStyle {
    #[default]
    NerdFont,
    Unicode,
}

impl IconStyle {
    pub fn label(self) -> &'static str {
        match self {
            IconStyle::NerdFont => "Nerd Font",
            IconStyle::Unicode => "Unicode 兼容",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            IconStyle::NerdFont => IconStyle::Unicode,
            IconStyle::Unicode => IconStyle::NerdFont,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    Auto,
    Noctalia,
    Mint,
    Ansi,
}

impl ThemeMode {
    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::Auto => "自动同步 (dux shell)",
            ThemeMode::Noctalia => "Noctalia v5",
            ThemeMode::Mint => "薄荷绿 (内置)",
            ThemeMode::Ansi => "跟随终端 ANSI",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            ThemeMode::Auto => ThemeMode::Noctalia,
            ThemeMode::Noctalia => ThemeMode::Mint,
            ThemeMode::Mint => ThemeMode::Ansi,
            ThemeMode::Ansi => ThemeMode::Auto,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSession {
    pub cookie: String,
    pub user_id: Option<String>,
    pub user_name: Option<String>,
    pub token: Option<String>,
    #[serde(default)]
    pub extra: HashMap<String, String>,
}

impl ProviderSession {
    pub fn is_logged_in(&self) -> bool {
        !self.cookie.trim().is_empty() || self.token.as_deref().is_some_and(|t| !t.is_empty())
    }
}

fn default_cache_cap_bytes() -> u64 {
    crate::cache::DEFAULT_CACHE_CAP_BYTES
}

fn default_true() -> bool {
    true
}

fn default_spectrum_height() -> u16 {
    8
}

fn default_sidebar_width() -> u16 {
    24
}

fn default_lyrics_width() -> u16 {
    36
}

fn default_volume() -> f32 {
    0.8
}

fn default_repeat_mode() -> String {
    "loop_all".to_string()
}

fn default_visualizer_mode() -> String {
    "bars".to_string()
}

fn default_active_provider() -> String {
    "kugou_lite".to_string()
}

fn default_sidebar_tab() -> String {
    "discover".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStore {
    #[serde(default)]
    sessions: HashMap<ProviderId, ProviderSession>,
    #[serde(default)]
    pub preferred_quality: Quality,
    #[serde(default = "default_cache_cap_bytes")]
    pub cache_cap_bytes: u64,
    #[serde(default = "default_true")]
    pub mpris_cover_art: bool,
    #[serde(default = "default_true")]
    pub cross_source_fallback: bool,
    #[serde(default = "default_true")]
    pub kugou_auto_claim_daily_vip: bool,
    #[serde(default)]
    pub kugou_vip_last_claimed_date: String,
    #[serde(default = "default_spectrum_height")]
    pub spectrum_height: u16,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: u16,
    #[serde(default = "default_lyrics_width")]
    pub lyrics_width: u16,
    #[serde(default = "default_true")]
    pub show_nums_sidebar: bool,
    #[serde(default = "default_true")]
    pub show_nums_main: bool,
    #[serde(default = "default_true")]
    pub show_nums_search: bool,
    #[serde(default = "default_true")]
    pub show_nums_queue: bool,
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default)]
    pub theme_mode: ThemeMode,
    #[serde(default)]
    pub icon_style: IconStyle,
    #[serde(default = "default_repeat_mode")]
    pub repeat_mode: String,
    #[serde(default = "default_visualizer_mode")]
    pub visualizer_mode: String,
    #[serde(default = "default_active_provider")]
    pub active_provider: String,
    #[serde(default = "default_true")]
    pub show_lyrics: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default = "default_volume")]
    pub last_nonzero_volume: f32,
    #[serde(default = "default_sidebar_tab")]
    pub sidebar_tab: String,
    #[serde(default)]
    pub local_music_dirs: Vec<String>,
}

impl Default for SessionStore {
    fn default() -> Self {
        Self {
            sessions: HashMap::new(),
            preferred_quality: Quality::default(),
            cache_cap_bytes: default_cache_cap_bytes(),
            mpris_cover_art: true,
            cross_source_fallback: true,
            kugou_auto_claim_daily_vip: true,
            kugou_vip_last_claimed_date: String::new(),
            spectrum_height: default_spectrum_height(),
            sidebar_width: default_sidebar_width(),
            lyrics_width: default_lyrics_width(),
            show_nums_sidebar: true,
            show_nums_main: true,
            show_nums_search: true,
            show_nums_queue: true,
            volume: default_volume(),
            theme_mode: ThemeMode::default(),
            icon_style: IconStyle::default(),
            repeat_mode: default_repeat_mode(),
            visualizer_mode: default_visualizer_mode(),
            active_provider: default_active_provider(),
            show_lyrics: true,
            muted: false,
            last_nonzero_volume: default_volume(),
            sidebar_tab: default_sidebar_tab(),
            local_music_dirs: Vec::new(),
        }
    }
}

impl SessionStore {
    pub fn config_dir() -> PathBuf {
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        base.join("sonata-tui")
    }

    pub fn default_path() -> PathBuf {
        Self::config_dir().join("sessions.json")
    }

    pub fn load_default() -> Result<Self> {
        Self::load_from(&Self::default_path())
    }

    pub fn save_default(&self) -> Result<()> {
        self.save_to(&Self::default_path())
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)?;
        if raw.trim().is_empty() {
            return Ok(Self::default());
        }
        let store = serde_json::from_str(&raw)?;
        Ok(store)
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let data = serde_json::to_string_pretty(self)?;
        let tmp_name = format!(
            ".{}.tmp.{}",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("sessions.json"),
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

    pub fn should_auto_claim_kugou_vip(&self, beijing_today: &str) -> bool {
        self.kugou_auto_claim_daily_vip
            && self
                .get(ProviderId::KugouLite)
                .is_some_and(ProviderSession::is_logged_in)
            && self.kugou_vip_last_claimed_date != beijing_today
    }

    pub fn get(&self, provider: ProviderId) -> Option<&ProviderSession> {
        self.sessions.get(&provider)
    }

    pub fn set(&mut self, provider: ProviderId, session: ProviderSession) {
        self.sessions.insert(provider, session);
    }

    pub fn remove(&mut self, provider: ProviderId) -> Option<ProviderSession> {
        self.sessions.remove(&provider)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v141_legacy_json_defaults_and_full_roundtrip() {
        let legacy: SessionStore = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.repeat_mode, "loop_all");
        assert_eq!(legacy.visualizer_mode, "bars");
        assert_eq!(legacy.active_provider, "kugou_lite");
        assert!(legacy.show_lyrics);
        assert!(!legacy.muted);
        assert!((legacy.last_nonzero_volume - 0.8).abs() < 1e-6);
        assert_eq!(legacy.sidebar_tab, "discover");
        assert!(legacy.cross_source_fallback);

        let tmp = std::env::temp_dir().join(format!("sonata_v141_sess_{}.json", std::process::id()));
        let store = SessionStore {
            preferred_quality: Quality::HiRes,
            volume: 0.0,
            muted: true,
            last_nonzero_volume: 0.65,
            repeat_mode: "shuffle".into(),
            visualizer_mode: "oscilloscope".into(),
            active_provider: "netease".into(),
            show_lyrics: false,
            sidebar_tab: "local".into(),
            cross_source_fallback: false,
            mpris_cover_art: false,
            theme_mode: ThemeMode::Mint,
            icon_style: IconStyle::Unicode,
            spectrum_height: 12,
            sidebar_width: 30,
            lyrics_width: 42,
            show_nums_sidebar: false,
            show_nums_main: false,
            show_nums_search: true,
            show_nums_queue: false,
            ..Default::default()
        };
        store.save_to(&tmp).unwrap();
        let loaded = SessionStore::load_from(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(loaded.preferred_quality, Quality::HiRes);
        assert_eq!(loaded.volume, 0.0);
        assert!(loaded.muted);
        assert!((loaded.last_nonzero_volume - 0.65).abs() < 1e-6);
        assert_eq!(loaded.repeat_mode, "shuffle");
        assert_eq!(loaded.visualizer_mode, "oscilloscope");
        assert_eq!(loaded.active_provider, "netease");
        assert!(!loaded.show_lyrics);
        assert_eq!(loaded.sidebar_tab, "local");
        assert!(!loaded.cross_source_fallback);
        assert!(!loaded.mpris_cover_art);
        assert_eq!(loaded.theme_mode, ThemeMode::Mint);
        assert_eq!(loaded.icon_style, IconStyle::Unicode);
        assert_eq!(loaded.spectrum_height, 12);
        assert_eq!(loaded.sidebar_width, 30);
        assert_eq!(loaded.lyrics_width, 42);
        assert!(!loaded.show_nums_sidebar);
        assert!(!loaded.show_nums_main);
        assert!(loaded.show_nums_search);
        assert!(!loaded.show_nums_queue);
    }

    #[test]
    fn roundtrip_session_store_with_quality() {
        let dir = std::env::temp_dir().join(format!("sonata_session_test_{}", std::process::id()));
        let path = dir.join("sessions.json");

        let mut store = SessionStore {
            preferred_quality: Quality::Lossless,
            ..Default::default()
        };
        store.set(
            ProviderId::Netease,
            ProviderSession {
                cookie: "MUSIC_U=abc123".into(),
                user_id: Some("42".into()),
                user_name: Some("Tester".into()),
                token: None,
                extra: HashMap::new(),
            },
        );
        store.save_to(&path).unwrap();

        let loaded = SessionStore::load_from(&path).unwrap();
        let s = loaded.get(ProviderId::Netease).unwrap();
        assert_eq!(s.cookie, "MUSIC_U=abc123");
        assert_eq!(s.user_id.as_deref(), Some("42"));
        assert!(s.is_logged_in());
        assert_eq!(loaded.preferred_quality, Quality::Lossless);
        assert!(loaded.get(ProviderId::KugouLite).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn roundtrip_session_store_persists_cache_cap() {
        let tmp = std::env::temp_dir().join(format!(
            "sonata-session-cap-test-{}.json",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut store = SessionStore::default();
        assert_eq!(store.cache_cap_bytes, crate::cache::DEFAULT_CACHE_CAP_BYTES);
        store.cache_cap_bytes = 2 * 1024 * 1024 * 1024;
        store.save_to(&tmp).unwrap();

        let loaded = SessionStore::load_from(&tmp).unwrap();
        assert_eq!(loaded.cache_cap_bytes, 2 * 1024 * 1024 * 1024);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn roundtrip_session_store_persists_mpris_cover_and_layout() {
        let tmp = std::env::temp_dir().join(format!(
            "sonata-session-layout-test-{}.json",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut store = SessionStore::default();
        assert!(store.mpris_cover_art);
        assert_eq!(store.spectrum_height, 8);
        assert_eq!(store.sidebar_width, 24);
        assert_eq!(store.lyrics_width, 36);

        store.mpris_cover_art = false;
        store.spectrum_height = 12;
        store.sidebar_width = 28;
        store.lyrics_width = 44;
        store.save_to(&tmp).unwrap();

        let loaded = SessionStore::load_from(&tmp).unwrap();
        assert!(!loaded.mpris_cover_art);
        assert_eq!(loaded.spectrum_height, 12);
        assert_eq!(loaded.sidebar_width, 28);
        assert_eq!(loaded.lyrics_width, 44);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn roundtrip_session_store_persists_independent_line_number_flags() {
        let tmp = std::env::temp_dir().join(format!(
            "sonata-session-nums-test-{}.json",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut store = SessionStore::default();
        assert!(store.show_nums_sidebar);
        assert!(store.show_nums_main);
        assert!(store.show_nums_search);
        assert!(store.show_nums_queue);

        store.show_nums_sidebar = false;
        store.show_nums_search = false;
        store.save_to(&tmp).unwrap();

        let loaded = SessionStore::load_from(&tmp).unwrap();
        assert!(!loaded.show_nums_sidebar);
        assert!(loaded.show_nums_main);
        assert!(!loaded.show_nums_search);
        assert!(loaded.show_nums_queue);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn cross_source_fallback_defaults_true_for_legacy_json() {
        let legacy = r#"{ "preferred_quality": "high" }"#;
        let store: SessionStore = serde_json::from_str(legacy).expect("deserialize legacy");
        assert!(store.cross_source_fallback);
        assert!(SessionStore::default().cross_source_fallback);
    }

    #[test]
    fn v190_theme_mode_cycles_noctalia_and_persists() {
        let m = ThemeMode::Auto;
        assert_eq!(m.cycle(), ThemeMode::Noctalia);
        assert_eq!(ThemeMode::Noctalia.cycle(), ThemeMode::Mint);
        assert_eq!(ThemeMode::Mint.cycle(), ThemeMode::Ansi);
        assert_eq!(ThemeMode::Ansi.cycle(), ThemeMode::Auto);
        let json = serde_json::to_string(&ThemeMode::Noctalia).unwrap();
        assert_eq!(json, "\"noctalia\"");
        let parsed: ThemeMode = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, ThemeMode::Noctalia);
    }

    #[test]
    fn kugou_vip_auto_claim_defaults_and_idempotency() {
        let legacy = r#"{ "preferred_quality": "high" }"#;
        let mut store: SessionStore = serde_json::from_str(legacy).expect("deserialize legacy");
        assert!(store.kugou_auto_claim_daily_vip);
        assert!(store.kugou_vip_last_claimed_date.is_empty());
        // Not logged in -> never auto-claim
        assert!(!store.should_auto_claim_kugou_vip("2026-12-25"));
        store.set(
            ProviderId::KugouLite,
            ProviderSession {
                cookie: "token=abc".into(),
                user_id: Some("12345".into()),
                user_name: None,
                token: Some("abc".into()),
                extra: HashMap::new(),
            },
        );
        assert!(store.should_auto_claim_kugou_vip("2026-12-25"));
        // Same Beijing day -> idempotent skip
        store.kugou_vip_last_claimed_date = "2026-12-25".into();
        assert!(!store.should_auto_claim_kugou_vip("2026-12-25"));
        // Next Beijing day -> eligible again
        assert!(store.should_auto_claim_kugou_vip("2026-12-26"));
        // Disabled toggle -> never auto-claim
        store.kugou_auto_claim_daily_vip = false;
        assert!(!store.should_auto_claim_kugou_vip("2026-12-26"));
    }
}
