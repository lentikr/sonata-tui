use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    Standard,
    #[default]
    High,
    Lossless,
    HiRes,
}

impl Quality {
    pub const ALL: [Quality; 4] = [
        Quality::Standard,
        Quality::High,
        Quality::Lossless,
        Quality::HiRes,
    ];

    pub fn next(self) -> Self {
        match self {
            Quality::Standard => Quality::High,
            Quality::High => Quality::Lossless,
            Quality::Lossless => Quality::HiRes,
            Quality::HiRes => Quality::Standard,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Quality::Standard => "标准 128k",
            Quality::High => "高品质 320k",
            Quality::Lossless => "无损 FLAC",
            Quality::HiRes => "Hi-Res",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Quality::Standard => "STD",
            Quality::High => "HQ",
            Quality::Lossless => "FLAC",
            Quality::HiRes => "HiRes",
        }
    }

    /// Kugou Concept Edition `/v5/url` `quality` parameter.
    pub fn kugou_param(self) -> &'static str {
        match self {
            Quality::Standard => "128",
            Quality::High => "320",
            Quality::Lossless => "flac",
            Quality::HiRes => "high",
        }
    }

    /// NetEase `/api/song/enhance/player/url` `br` bitrate parameter.
    pub fn netease_bitrate(self) -> u32 {
        match self {
            Quality::Standard => 128_000,
            Quality::High => 320_000,
            Quality::Lossless => 999_000,
            Quality::HiRes => 1_999_000,
        }
    }
}

impl fmt::Display for Quality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderId {
    KugouLite,
    Netease,
    Local,
}

impl ProviderId {
    pub fn display_name(self) -> &'static str {
        match self {
            ProviderId::KugouLite => "酷狗概念版",
            ProviderId::Netease => "网易云音乐",
            ProviderId::Local => "本地音乐",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            ProviderId::KugouLite => "酷狗",
            ProviderId::Netease => "网易云",
            ProviderId::Local => "本地",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ProviderId::KugouLite => "kugou_lite",
            ProviderId::Netease => "netease",
            ProviderId::Local => "local",
        }
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchKind {
    Song,
    Artist,
    Album,
    Playlist,
}

impl SearchKind {
    pub const ALL: [SearchKind; 4] = [
        SearchKind::Song,
        SearchKind::Artist,
        SearchKind::Album,
        SearchKind::Playlist,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SearchKind::Song => "单曲",
            SearchKind::Artist => "歌手",
            SearchKind::Album => "专辑",
            SearchKind::Playlist => "歌单",
        }
    }

    pub fn next(self) -> Self {
        match self {
            SearchKind::Song => SearchKind::Artist,
            SearchKind::Artist => SearchKind::Album,
            SearchKind::Album => SearchKind::Playlist,
            SearchKind::Playlist => SearchKind::Song,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            SearchKind::Song => SearchKind::Playlist,
            SearchKind::Artist => SearchKind::Song,
            SearchKind::Album => SearchKind::Artist,
            SearchKind::Playlist => SearchKind::Album,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRequest {
    pub offset: usize,
    pub limit: usize,
}

impl PageRequest {
    pub fn new(offset: usize, limit: usize) -> Self {
        Self {
            offset,
            limit: limit.max(1),
        }
    }

    pub fn first_page(limit: usize) -> Self {
        Self::new(0, limit)
    }

    /// 1-based page number used by Kugou APIs.
    pub fn page_one_based(self) -> usize {
        self.offset / self.limit.max(1) + 1
    }

    pub fn next_page(self) -> Self {
        Self::new(self.offset.saturating_add(self.limit), self.limit)
    }

    pub fn prev_page(self) -> Self {
        Self::new(self.offset.saturating_sub(self.limit), self.limit)
    }
}

impl Default for PageRequest {
    fn default() -> Self {
        Self::new(0, 30)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PagedResult<T> {
    pub items: Vec<T>,
    pub offset: usize,
    pub limit: usize,
    pub total: Option<usize>,
    pub has_more: bool,
}

impl<T> PagedResult<T> {
    pub fn empty(req: PageRequest) -> Self {
        Self {
            items: Vec::new(),
            offset: req.offset,
            limit: req.limit.max(1),
            total: Some(0),
            has_more: false,
        }
    }

    pub fn current_page(&self) -> usize {
        let limit = self.limit.max(1);
        self.offset / limit + 1
    }

    pub fn total_pages(&self) -> Option<usize> {
        let limit = self.limit.max(1);
        self.total.map(|t| t.max(1).div_ceil(limit))
    }

    pub fn page_summary(&self) -> String {
        let cur = self.current_page();
        match (self.total_pages(), self.total) {
            (Some(tp), Some(total)) => format!("page {} / {} · total {}", cur, tp, total),
            (None, Some(total)) => format!("page {} · total {}", cur, total),
            _ if self.has_more => format!("page {} · more...", cur),
            _ => format!("page {}", cur),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub provider: ProviderId,
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub album_id: Option<String>,
    pub duration_ms: u64,
    pub cover_url: Option<String>,
    #[serde(default)]
    pub extra: HashMap<String, String>,
}

impl Track {
    pub fn artist_display(&self) -> String {
        if self.artists.is_empty() {
            "未知歌手".to_string()
        } else {
            self.artists.join(" / ")
        }
    }

    pub fn duration_display(&self) -> String {
        format_duration_ms(self.duration_ms)
    }
}

pub fn format_duration_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{:02}:{:02}", mins, secs)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Artist {
    pub provider: ProviderId,
    pub id: String,
    pub name: String,
    pub avatar_url: Option<String>,
    pub album_count: Option<usize>,
    pub track_count: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Album {
    pub provider: ProviderId,
    pub id: String,
    pub name: String,
    pub artist: String,
    pub cover_url: Option<String>,
    pub publish_date: Option<String>,
    pub track_count: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Playlist {
    pub provider: ProviderId,
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub cover_url: Option<String>,
    pub track_count: Option<usize>,
    pub creator: Option<String>,
    pub is_chart: bool,
    #[serde(default)]
    pub extra: HashMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SearchItem {
    Track(Track),
    Artist(Artist),
    Album(Album),
    Playlist(Playlist),
}

impl SearchItem {
    pub fn provider(&self) -> ProviderId {
        match self {
            SearchItem::Track(t) => t.provider,
            SearchItem::Artist(a) => a.provider,
            SearchItem::Album(a) => a.provider,
            SearchItem::Playlist(p) => p.provider,
        }
    }

    pub fn display_title(&self) -> &str {
        match self {
            SearchItem::Track(t) => &t.title,
            SearchItem::Artist(a) => &a.name,
            SearchItem::Album(a) => &a.name,
            SearchItem::Playlist(p) => &p.name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamInfo {
    pub url: String,
    pub format: Option<String>,
    pub bitrate_kbps: Option<u32>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub fallback_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricLine {
    pub timestamp_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QrSession {
    pub provider: ProviderId,
    pub key: String,
    pub url: String,
    pub matrix: Vec<Vec<bool>>,
    pub half_blocks: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum QrStatus {
    Waiting,
    Scanned,
    Authorized {
        cookie: String,
        user_id: Option<String>,
        user_name: Option<String>,
        token: Option<String>,
    },
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QrPollResult {
    pub status: QrStatus,
    pub raw_code: i64,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_cycles_and_maps_provider_params() {
        assert_eq!(Quality::Standard.kugou_param(), "128");
        assert_eq!(Quality::High.kugou_param(), "320");
        assert_eq!(Quality::Lossless.kugou_param(), "flac");
        assert_eq!(Quality::HiRes.kugou_param(), "high");

        assert_eq!(Quality::Standard.netease_bitrate(), 128_000);
        assert_eq!(Quality::High.netease_bitrate(), 320_000);
        assert_eq!(Quality::Lossless.netease_bitrate(), 999_000);
        assert_eq!(Quality::HiRes.netease_bitrate(), 1_999_000);

        let mut q = Quality::Standard;
        q = q.next();
        assert_eq!(q, Quality::High);
        q = q.next();
        assert_eq!(q, Quality::Lossless);
        q = q.next();
        assert_eq!(q, Quality::HiRes);
        q = q.next();
        assert_eq!(q, Quality::Standard);
    }
}
