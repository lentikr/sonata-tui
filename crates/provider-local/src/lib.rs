use async_trait::async_trait;
use lofty::config::ParseOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};
use sonata_core::{
    lrc::parse_lrc, Album, LyricLine, MusicProvider, PageRequest, PagedResult, Playlist,
    ProviderId, QrPollResult, QrSession, Result, SearchItem, SearchKind, SonataError, StreamInfo,
    Track,
};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

pub const VIEW_ALL_ID: &str = "local:all";
pub const VIEW_ALBUMS_PREFIX: &str = "local:album:";
pub const VIEW_ARTISTS_PREFIX: &str = "local:artist:";
pub const VIEW_FOLDERS_PREFIX: &str = "local:folder:";

const SUPPORTED_EXTS: &[&str] = &[
    "mp3", "flac", "wav", "aiff", "aif", "caf", "ogg", "oga", "m4a", "mp4", "aac", "alac", "mkv",
    "mka", "webm", "opus",
];

#[derive(Debug, Clone, Default)]
pub struct LocalIndex {
    pub tracks: Vec<Track>,
    pub tracks_by_path: HashMap<String, Track>,
    pub albums: BTreeMap<String, Vec<Track>>,
    pub artists: BTreeMap<String, Vec<Track>>,
    pub folders: BTreeMap<String, Vec<Track>>,
}

impl LocalIndex {
    pub fn total_tracks(&self) -> usize {
        self.tracks.len()
    }
}

pub struct LocalProvider {
    dirs: RwLock<Vec<PathBuf>>,
    index: RwLock<LocalIndex>,
}

impl LocalProvider {
    pub fn new(dirs: Vec<PathBuf>) -> Self {
        let provider = Self {
            dirs: RwLock::new(dirs),
            index: RwLock::new(LocalIndex::default()),
        };
        let _ = provider.rescan();
        provider
    }

    pub fn dirs(&self) -> Vec<PathBuf> {
        self.dirs.read().unwrap().clone()
    }

    pub fn set_dirs(&self, dirs: Vec<PathBuf>) -> LocalIndex {
        *self.dirs.write().unwrap() = dirs;
        self.rescan()
    }

    pub fn index_snapshot(&self) -> LocalIndex {
        self.index.read().unwrap().clone()
    }

    pub fn track_count(&self) -> usize {
        self.index.read().unwrap().tracks.len()
    }

    pub fn rescan(&self) -> LocalIndex {
        let dirs = self.dirs();
        let idx = scan_directories(&dirs);
        *self.index.write().unwrap() = idx.clone();
        idx
    }

    pub fn browse_views(&self) -> Vec<Playlist> {
        let idx = self.index.read().unwrap();
        let mut out = vec![Playlist {
            provider: ProviderId::Local,
            id: VIEW_ALL_ID.into(),
            name: "全部歌曲".into(),
            description: Some("已添加本地目录中的全部音频文件".into()),
            cover_url: None,
            track_count: Some(idx.tracks.len()),
            creator: Some("本地音乐".into()),
            is_chart: false,
            extra: HashMap::new(),
        }];

        for (album, tracks) in &idx.albums {
            out.push(Playlist {
                provider: ProviderId::Local,
                id: format!("{}{}", VIEW_ALBUMS_PREFIX, album),
                name: format!("专辑 · {}", album),
                description: None,
                cover_url: None,
                track_count: Some(tracks.len()),
                creator: Some("本地专辑".into()),
                is_chart: false,
                extra: HashMap::new(),
            });
        }
        for (artist, tracks) in &idx.artists {
            out.push(Playlist {
                provider: ProviderId::Local,
                id: format!("{}{}", VIEW_ARTISTS_PREFIX, artist),
                name: format!("歌手 · {}", artist),
                description: None,
                cover_url: None,
                track_count: Some(tracks.len()),
                creator: Some("本地歌手".into()),
                is_chart: false,
                extra: HashMap::new(),
            });
        }
        for (folder, tracks) in &idx.folders {
            let folder_label = Path::new(folder)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(folder.as_str());
            out.push(Playlist {
                provider: ProviderId::Local,
                id: format!("{}{}", VIEW_FOLDERS_PREFIX, folder),
                name: format!("目录 · {}", folder_label),
                description: Some(folder.clone()),
                cover_url: None,
                track_count: Some(tracks.len()),
                creator: Some("本地目录".into()),
                is_chart: false,
                extra: HashMap::new(),
            });
        }
        out
    }

    pub fn view_groups(&self) -> (Vec<Playlist>, Vec<Playlist>, Vec<Playlist>, Vec<Playlist>) {
        let idx = self.index.read().unwrap();
        let all = vec![Playlist {
            provider: ProviderId::Local,
            id: VIEW_ALL_ID.into(),
            name: "全部歌曲".into(),
            description: Some("已添加本地目录中的全部音频文件".into()),
            cover_url: None,
            track_count: Some(idx.tracks.len()),
            creator: Some("本地音乐".into()),
            is_chart: false,
            extra: HashMap::new(),
        }];
        let albums = idx
            .albums
            .iter()
            .map(|(album, tracks)| Playlist {
                provider: ProviderId::Local,
                id: format!("{}{}", VIEW_ALBUMS_PREFIX, album),
                name: album.clone(),
                description: None,
                cover_url: None,
                track_count: Some(tracks.len()),
                creator: Some("本地专辑".into()),
                is_chart: false,
                extra: HashMap::new(),
            })
            .collect();
        let artists = idx
            .artists
            .iter()
            .map(|(artist, tracks)| Playlist {
                provider: ProviderId::Local,
                id: format!("{}{}", VIEW_ARTISTS_PREFIX, artist),
                name: artist.clone(),
                description: None,
                cover_url: None,
                track_count: Some(tracks.len()),
                creator: Some("本地歌手".into()),
                is_chart: false,
                extra: HashMap::new(),
            })
            .collect();
        let folders = idx
            .folders
            .iter()
            .map(|(folder, tracks)| {
                let folder_label = Path::new(folder)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(folder.as_str());
                Playlist {
                    provider: ProviderId::Local,
                    id: format!("{}{}", VIEW_FOLDERS_PREFIX, folder),
                    name: folder_label.to_string(),
                    description: Some(folder.clone()),
                    cover_url: None,
                    track_count: Some(tracks.len()),
                    creator: Some("本地目录".into()),
                    is_chart: false,
                    extra: HashMap::new(),
                }
            })
            .collect();
        (all, albums, artists, folders)
    }

    /// Reads embedded cover art from a local audio file, returning `(bytes, extension)`.
    /// Prefers `CoverFront` across primary/fallback tags, falling back to the first available picture.
    pub fn extract_cover_art(path: &Path) -> Option<(Vec<u8>, &'static str)> {
        let tagged = Probe::open(path)
            .ok()?
            .options(ParseOptions::new())
            .read()
            .ok()?;
        let mut fallback_pic: Option<&lofty::picture::Picture> = None;
        let ordered_tags = tagged
            .primary_tag()
            .into_iter()
            .chain(tagged.first_tag())
            .chain(tagged.tags());
        let mut chosen: Option<&lofty::picture::Picture> = None;
        for tag in ordered_tags {
            let pics = tag.pictures();
            if let Some(front) = pics
                .iter()
                .find(|p| p.pic_type() == lofty::picture::PictureType::CoverFront)
            {
                chosen = Some(front);
                break;
            }
            if fallback_pic.is_none() {
                fallback_pic = pics.first();
            }
        }
        let pic = chosen.or(fallback_pic)?;
        if pic.data().is_empty() {
            return None;
        }
        let ext = image_extension(pic.mime_type(), pic.data());
        Some((pic.data().to_vec(), ext))
    }

    /// Resolves a local track's cover art to a valid percent-encoded `file://` URI suitable for
    /// MPRIS `mpris:artUrl`. Embedded art is extracted once into `covers_dir/cover_<hash>.<ext>`;
    /// if absent, falls back to sidecar images (`<stem>.*`, `cover.*`, `folder.*`).
    pub fn materialize_cover_art_url(audio_path: &Path, covers_dir: &Path) -> Option<String> {
        let key = fnv1a_64_hex(&audio_path.to_string_lossy());
        for ext in ["jpg", "png", "webp", "gif", "bmp", "tiff"] {
            let cached = covers_dir.join(format!("cover_{}.{}", key, ext));
            if cached.is_file() {
                return Some(path_to_file_url(&cached));
            }
        }
        if let Some((bytes, ext)) = Self::extract_cover_art(audio_path) {
            if std::fs::create_dir_all(covers_dir).is_ok() {
                let dest = covers_dir.join(format!("cover_{}.{}", key, ext));
                if std::fs::write(&dest, &bytes).is_ok() {
                    return Some(path_to_file_url(&dest));
                }
            }
        }
        find_sidecar_cover(audio_path).map(|p| path_to_file_url(&p))
    }

    /// Loads lyrics for a local audio file with strict priority:
    /// 1. Sidecar UTF-8 `.lrc` file (same directory & stem)
    /// 2. Embedded lyrics tags via `lofty` (`USLT`, `LYRICS`, etc.)
    pub fn read_lyrics_for_path(path: &Path) -> Vec<LyricLine> {
        let lrc_path = path.with_extension("lrc");
        if lrc_path.is_file() {
            if let Ok(content) = std::fs::read_to_string(&lrc_path) {
                let parsed = parse_lrc(&content);
                if !parsed.is_empty() {
                    return parsed;
                }
                return plain_text_lyrics(&content);
            }
        }
        if let Ok(probe) = Probe::open(path) {
            if let Ok(tagged) = probe.options(ParseOptions::new()).read() {
                for tag in tagged.tags() {
                    if let Some(raw) = tag.get_string(&ItemKey::Lyrics) {
                        let parsed = parse_lrc(raw);
                        if !parsed.is_empty() {
                            return parsed;
                        }
                        let plain = plain_text_lyrics(raw);
                        if !plain.is_empty() {
                            return plain;
                        }
                    }
                }
            }
        }
        Vec::new()
    }
}

fn plain_text_lyrics(raw: &str) -> Vec<LyricLine> {
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .enumerate()
        .map(|(i, text)| LyricLine {
            timestamp_ms: (i as u64) * 3_000,
            text: text.to_string(),
        })
        .collect()
}

fn image_extension(mime: Option<&lofty::picture::MimeType>, data: &[u8]) -> &'static str {
    match mime {
        Some(lofty::picture::MimeType::Png) => return "png",
        Some(lofty::picture::MimeType::Jpeg) => return "jpg",
        Some(lofty::picture::MimeType::Gif) => return "gif",
        Some(lofty::picture::MimeType::Bmp) => return "bmp",
        Some(lofty::picture::MimeType::Tiff) => return "tiff",
        _ => {}
    }
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if data.starts_with(b"\xff\xd8\xff") {
        "jpg"
    } else if data.starts_with(b"GIF8") {
        "gif"
    } else if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        "webp"
    } else if data.starts_with(b"BM") {
        "bmp"
    } else if data.starts_with(b"II*\x00") || data.starts_with(b"MM\x00*") {
        "tiff"
    } else {
        "jpg"
    }
}

fn fnv1a_64_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in input.bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", hash)
}

/// Converts a local filesystem path into a valid RFC 3986 `file://` URI, percent-encoding spaces
/// and non-ASCII UTF-8 bytes so Linux MPRIS clients (DMS / dux shell / playerctl) load it cleanly.
pub fn path_to_file_url(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let raw = abs.to_string_lossy().replace('\\', "/");
    let mut out = String::with_capacity(raw.len() + 16);
    if raw.starts_with('/') {
        out.push_str("file://");
    } else {
        out.push_str("file:///");
    }
    for &b in raw.as_bytes() {
        let safe = b.is_ascii_alphanumeric()
            || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':');
        if safe {
            out.push(b as char);
        } else {
            out.push('%');
            let hex = b"0123456789ABCDEF";
            out.push(hex[(b >> 4) as usize] as char);
            out.push(hex[(b & 0x0f) as usize] as char);
        }
    }
    out
}

pub fn find_sidecar_cover(audio_path: &Path) -> Option<PathBuf> {
    let dir = audio_path.parent()?;
    let stem = audio_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_lowercase);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(ext) = p.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let ext_l = ext.to_lowercase();
        if !matches!(ext_l.as_str(), "jpg" | "jpeg" | "png" | "webp") {
            continue;
        }
        candidates.push(p);
    }
    candidates.sort();
    // Priority: <stem>.* > cover.* > folder.*
    if let Some(ref st) = stem {
        if let Some(p) = candidates.iter().find(|p| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.to_lowercase() == *st)
        }) {
            return Some(p.clone());
        }
    }
    for base in ["cover", "folder"] {
        if let Some(p) = candidates.iter().find(|p| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.to_lowercase() == base)
        }) {
            return Some(p.clone());
        }
    }
    None
}

pub fn is_supported_audio_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| SUPPORTED_EXTS.iter().any(|s| s.eq_ignore_ascii_case(e)))
}

fn collect_audio_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_audio_files(&path, out);
        } else if is_supported_audio_file(&path) {
            out.push(path);
        }
    }
}

fn split_artists(raw: &str) -> Vec<String> {
    let parts: Vec<String> = raw
        .split(['/', ';', ',', '、'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if parts.is_empty() {
        vec!["未知歌手".to_string()]
    } else {
        parts
    }
}

pub fn scan_audio_file(path: &Path) -> Track {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("未知曲目")
        .to_string();
    let canonical = path.to_string_lossy().to_string();

    let mut title = stem;
    let mut artists = vec!["未知歌手".to_string()];
    let mut album = "未知专辑".to_string();
    let mut duration_ms = 0u64;
    let mut extra = HashMap::new();
    extra.insert("local_path".to_string(), canonical.clone());

    if let Ok(probe) = Probe::open(path) {
        if let Ok(tagged) = probe.options(ParseOptions::new()).read() {
            duration_ms = tagged.properties().duration().as_millis() as u64;
            if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
                if let Some(t) = tag.title() {
                    let trimmed = t.trim();
                    if !trimmed.is_empty() {
                        title = trimmed.to_string();
                    }
                }
                if let Some(a) = tag.artist() {
                    let trimmed = a.trim();
                    if !trimmed.is_empty() {
                        artists = split_artists(trimmed);
                    }
                }
                if let Some(al) = tag.album() {
                    let trimmed = al.trim();
                    if !trimmed.is_empty() {
                        album = trimmed.to_string();
                    }
                }
                if !tag.pictures().is_empty() {
                    extra.insert("has_embedded_cover".to_string(), "true".to_string());
                }
            }
        }
    }

    Track {
        provider: ProviderId::Local,
        id: canonical,
        title,
        artists,
        album: album.clone(),
        album_id: Some(format!("{}{}", VIEW_ALBUMS_PREFIX, album)),
        duration_ms,
        cover_url: None,
        extra,
    }
}

pub fn scan_directories(dirs: &[PathBuf]) -> LocalIndex {
    let mut files = Vec::new();
    for dir in dirs {
        if dir.is_dir() {
            collect_audio_files(dir, &mut files);
        }
    }
    files.sort();
    files.dedup();

    let mut idx = LocalIndex::default();
    for path in files {
        let track = scan_audio_file(&path);
        idx.tracks_by_path.insert(track.id.clone(), track.clone());
        idx.albums
            .entry(track.album.clone())
            .or_default()
            .push(track.clone());
        for artist in &track.artists {
            idx.artists
                .entry(artist.clone())
                .or_default()
                .push(track.clone());
        }
        let folder = path
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        idx.folders.entry(folder).or_default().push(track.clone());
        idx.tracks.push(track);
    }
    idx
}

#[async_trait]
impl MusicProvider for LocalProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Local
    }

    async fn search(
        &self,
        kind: SearchKind,
        query: &str,
        page: PageRequest,
    ) -> Result<PagedResult<SearchItem>> {
        let idx = self.index.read().unwrap();
        let items: Vec<SearchItem> = sonata_core::with_query_matcher(query, |m| match kind {
            SearchKind::Song => idx
                .tracks
                .iter()
                .filter(|t| {
                    m.is_empty()
                        || m.is_match(&t.title)
                        || m.is_match(&t.artist_display())
                        || m.is_match(&t.album)
                })
                .cloned()
                .map(SearchItem::Track)
                .collect(),
            SearchKind::Album => idx
                .albums
                .iter()
                .filter(|(name, _)| m.is_empty() || m.is_match(name))
                .map(|(name, tracks)| {
                    SearchItem::Album(Album {
                        provider: ProviderId::Local,
                        id: format!("{}{}", VIEW_ALBUMS_PREFIX, name),
                        name: name.clone(),
                        artist: tracks
                            .first()
                            .map(|t| t.artist_display())
                            .unwrap_or_default(),
                        track_count: Some(tracks.len()),
                        cover_url: None,
                        publish_date: None,
                    })
                })
                .collect(),
            SearchKind::Artist => idx
                .artists
                .iter()
                .filter(|(name, _)| m.is_empty() || m.is_match(name))
                .map(|(name, tracks)| {
                    SearchItem::Artist(sonata_core::Artist {
                        provider: ProviderId::Local,
                        id: format!("{}{}", VIEW_ARTISTS_PREFIX, name),
                        name: name.clone(),
                        album_count: None,
                        track_count: Some(tracks.len()),
                        avatar_url: None,
                    })
                })
                .collect(),
            SearchKind::Playlist => idx
                .folders
                .iter()
                .filter(|(folder, _)| m.is_empty() || m.is_match(folder))
                .map(|(folder, tracks)| {
                    let folder_label = Path::new(folder)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(folder.as_str());
                    SearchItem::Playlist(Playlist {
                        provider: ProviderId::Local,
                        id: format!("{}{}", VIEW_FOLDERS_PREFIX, folder),
                        name: format!("目录 · {}", folder_label),
                        description: Some(folder.clone()),
                        cover_url: None,
                        track_count: Some(tracks.len()),
                        creator: Some("本地目录".into()),
                        is_chart: false,
                        extra: HashMap::new(),
                    })
                })
                .collect(),
        });

        let total = items.len();
        let start = page.offset.min(total);
        let end = (start + page.limit).min(total);
        Ok(PagedResult {
            items: items[start..end].to_vec(),
            offset: page.offset,
            limit: page.limit,
            total: Some(total),
            has_more: end < total,
        })
    }

    async fn charts(&self) -> Result<Vec<Playlist>> {
        Ok(self.browse_views())
    }

    async fn recommended_playlists(&self) -> Result<Vec<Playlist>> {
        Ok(Vec::new())
    }

    async fn user_playlists(&self) -> Result<Vec<Playlist>> {
        Ok(Vec::new())
    }

    async fn playlist_tracks(&self, id: &str, page: PageRequest) -> Result<PagedResult<Track>> {
        let idx = self.index.read().unwrap();
        let tracks: Vec<Track> = if id == VIEW_ALL_ID {
            idx.tracks.clone()
        } else if let Some(album) = id.strip_prefix(VIEW_ALBUMS_PREFIX) {
            idx.albums.get(album).cloned().unwrap_or_default()
        } else if let Some(artist) = id.strip_prefix(VIEW_ARTISTS_PREFIX) {
            idx.artists.get(artist).cloned().unwrap_or_default()
        } else if let Some(folder) = id.strip_prefix(VIEW_FOLDERS_PREFIX) {
            idx.folders.get(folder).cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        let total = tracks.len();
        let start = page.offset.min(total);
        let end = (start + page.limit).min(total);
        Ok(PagedResult {
            items: tracks[start..end].to_vec(),
            offset: page.offset,
            limit: page.limit,
            total: Some(total),
            has_more: end < total,
        })
    }

    async fn artist_albums(&self, id: &str, _page: PageRequest) -> Result<PagedResult<Album>> {
        let artist = id.strip_prefix(VIEW_ARTISTS_PREFIX).unwrap_or(id);
        let idx = self.index.read().unwrap();
        let mut by_album: BTreeMap<String, Vec<Track>> = BTreeMap::new();
        if let Some(tracks) = idx.artists.get(artist) {
            for t in tracks {
                by_album.entry(t.album.clone()).or_default().push(t.clone());
            }
        }
        let items: Vec<Album> = by_album
            .into_iter()
            .map(|(name, tracks)| Album {
                provider: ProviderId::Local,
                id: format!("{}{}", VIEW_ALBUMS_PREFIX, name),
                name,
                artist: artist.to_string(),
                track_count: Some(tracks.len()),
                cover_url: None,
                publish_date: None,
            })
            .collect();
        let total = items.len();
        Ok(PagedResult {
            items,
            offset: _page.offset,
            limit: _page.limit,
            total: Some(total),
            has_more: false,
        })
    }

    async fn album_tracks(&self, id: &str) -> Result<Vec<Track>> {
        let album = id.strip_prefix(VIEW_ALBUMS_PREFIX).unwrap_or(id);
        let idx = self.index.read().unwrap();
        Ok(idx.albums.get(album).cloned().unwrap_or_default())
    }

    async fn resolve_stream(&self, track: &Track) -> Result<StreamInfo> {
        let raw_path = track
            .extra
            .get("local_path")
            .cloned()
            .unwrap_or_else(|| track.id.clone());
        let p = Path::new(&raw_path);
        if !p.is_file() {
            return Err(SonataError::NotFound(format!("本地文件不存在：{}", raw_path)));
        }
        let format = p
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_lowercase)
            .unwrap_or_else(|| "audio".into());
        Ok(StreamInfo {
            url: format!("file://{}", raw_path),
            format: Some(format),
            bitrate_kbps: None,
            duration_ms: Some(track.duration_ms),
            headers: HashMap::new(),
            fallback_note: None,
        })
    }

    async fn lyrics(&self, track: &Track) -> Result<Vec<LyricLine>> {
        let raw_path = track
            .extra
            .get("local_path")
            .cloned()
            .unwrap_or_else(|| track.id.clone());
        Ok(Self::read_lyrics_for_path(Path::new(&raw_path)))
    }

    async fn qr_start(&self) -> Result<QrSession> {
        Err(SonataError::Unsupported("本地音乐无需登录".into()))
    }

    async fn qr_poll(&self, _key: &str) -> Result<QrPollResult> {
        Err(SonataError::Unsupported("本地音乐无需登录".into()))
    }

    async fn favorite(&self, _track: &Track, _liked: bool) -> Result<()> {
        Ok(())
    }

    async fn create_playlist(&self, _name: &str) -> Result<Playlist> {
        Err(SonataError::Unsupported("请在「歌单」页签中管理自建歌单".into()))
    }

    async fn delete_playlist(&self, _playlist_id: &str) -> Result<()> {
        Err(SonataError::Unsupported("请在「歌单」页签中管理自建歌单".into()))
    }

    async fn add_to_playlist(&self, _playlist_id: &str, _track: &Track) -> Result<()> {
        Err(SonataError::Unsupported("请在「歌单」页签中添加曲目".into()))
    }

    async fn remove_from_playlist(&self, _playlist_id: &str, _track: &Track) -> Result<()> {
        Err(SonataError::Unsupported("请在「歌单」页签中移除曲目".into()))
    }

    async fn rename_playlist(&self, _playlist_id: &str, _new_name: &str) -> Result<()> {
        Err(SonataError::Unsupported("请在「歌单」页签中重命名歌单".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::tag::TagType;
    use lofty::tag::{Tag, TagExt, TagItem, ItemValue};

    fn make_temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sonata_local_test_{}_{}_{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_minimal_wav(path: &Path) {
        // Minimal valid 44-byte PCM WAV (1 channel, 8kHz, 16-bit, 0 frames -> 44 bytes)
        let mut bytes = Vec::with_capacity(44);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&38u32.to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&8000u32.to_le_bytes());
        bytes.extend_from_slice(&16000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&0i16.to_le_bytes());
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn scans_local_dir_and_falls_back_to_filename() {
        let dir = make_temp_dir("scan");
        let wav = dir.join("Demo Song.wav");
        write_minimal_wav(&wav);
        let ignored = dir.join("notes.txt");
        std::fs::write(&ignored, "not audio").unwrap();

        let provider = LocalProvider::new(vec![dir.clone()]);
        assert_eq!(provider.track_count(), 1);
        let idx = provider.index_snapshot();
        assert_eq!(idx.tracks[0].provider, ProviderId::Local);
        assert_eq!(idx.tracks[0].title, "Demo Song");
        assert_eq!(idx.tracks[0].artists, vec!["未知歌手"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sidecar_lrc_takes_priority_over_embedded_lyrics() {
        let dir = make_temp_dir("lrc_priority");
        let wav = dir.join("Track.wav");
        write_minimal_wav(&wav);

        // Attach embedded lyrics via lofty RIFF/ID3v2 tag.
        let mut tag = Tag::new(TagType::Id3v2);
        tag.set_title("Tagged Title".into());
        tag.set_artist("Artist A".into());
        tag.set_album("Album X".into());
        tag.insert(TagItem::new(
            ItemKey::Lyrics,
            ItemValue::Text("[00:01.00]Embedded line".into()),
        ));
        tag.save_to_path(&wav, lofty::config::WriteOptions::default())
            .unwrap();

        // Without sidecar .lrc -> reads embedded lyrics.
        let emb = LocalProvider::read_lyrics_for_path(&wav);
        assert_eq!(emb.len(), 1);
        assert_eq!(emb[0].text, "Embedded line");

        // With sidecar .lrc -> sidecar wins!
        let lrc = dir.join("Track.lrc");
        std::fs::write(&lrc, "[00:02.00]Sidecar line\n").unwrap();
        let sc = LocalProvider::read_lyrics_for_path(&wav);
        assert_eq!(sc.len(), 1);
        assert_eq!(sc[0].text, "Sidecar line");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v194_local_tracks_bind_distinct_ids_and_sidecar_lrc() {
        let dir = std::env::temp_dir().join(format!("sonata_local_v194_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("斯德哥尔摩情人.mp3");
        let b = dir.join("让我留在你身边.mp3");
        std::fs::write(&a, b"").unwrap();
        std::fs::write(&b, b"").unwrap();
        std::fs::write(dir.join("斯德哥尔摩情人.lrc"), "[00:00.00]斯德哥尔摩情人").unwrap();
        std::fs::write(dir.join("让我留在你身边.lrc"), "[00:00.00]让我留在你身边").unwrap();

        let la = LocalProvider::read_lyrics_for_path(&a);
        let lb = LocalProvider::read_lyrics_for_path(&b);
        assert_eq!(la.len(), 1);
        assert_eq!(lb.len(), 1);
        assert_eq!(la[0].text, "斯德哥尔摩情人");
        assert_eq!(lb[0].text, "让我留在你身边");
        assert_ne!(a.to_string_lossy(), b.to_string_lossy());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn v199_extracts_embedded_cover_front_and_other_fallback() {
        use lofty::picture::{MimeType, Picture, PictureType};

        let dir = make_temp_dir("cover_extract");
        let wav_other = dir.join("OtherOnly.wav");
        write_minimal_wav(&wav_other);

        let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-data".to_vec();
        let mut tag_other = Tag::new(TagType::Id3v2);
        tag_other.push_picture(
            Picture::new_unchecked(PictureType::Other, Some(MimeType::Unknown("".into())), None, png_bytes.clone()),
        );
        tag_other
            .save_to_path(&wav_other, lofty::config::WriteOptions::default())
            .unwrap();

        let (bytes, ext) = LocalProvider::extract_cover_art(&wav_other).expect("fallback Other");
        assert_eq!(bytes, png_bytes);
        assert_eq!(ext, "png");

        // CoverFront must take precedence over Other.
        let wav_both = dir.join("Both.wav");
        write_minimal_wav(&wav_both);
        let jpg_bytes = b"\xff\xd8\xff\xe0fake-jpeg".to_vec();
        let mut tag_both = Tag::new(TagType::Id3v2);
        tag_both.push_picture(
            Picture::new_unchecked(PictureType::Other, Some(MimeType::Png), None, png_bytes),
        );
        tag_both.push_picture(
            Picture::new_unchecked(PictureType::CoverFront, Some(MimeType::Jpeg), None, jpg_bytes.clone()),
        );
        tag_both
            .save_to_path(&wav_both, lofty::config::WriteOptions::default())
            .unwrap();

        let (bytes2, ext2) = LocalProvider::extract_cover_art(&wav_both).expect("CoverFront wins");
        assert_eq!(bytes2, jpg_bytes);
        assert_eq!(ext2, "jpg");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v199_file_url_percent_encodes_unicode_and_spaces() {
        let p = Path::new("/home/user/Music/陈奕迅 月球上的人.jpg");
        let url = path_to_file_url(p);
        assert!(url.starts_with("file:///home/user/Music/"), "got: {}", url);
        assert!(!url.contains(' '), "spaces must be percent-encoded: {}", url);
        assert!(url.contains("%20"), "expected %20 in: {}", url);
        assert!(url.is_ascii(), "non-ASCII must be percent-encoded: {}", url);
        assert!(url.ends_with(".jpg"));
    }

    #[test]
    fn v199_materialize_cover_art_writes_cache_and_falls_back_to_sidecar() {
        use lofty::picture::{MimeType, Picture, PictureType};

        let dir = make_temp_dir("materialize");
        let covers_dir = dir.join("covers");

        // Embedded cover -> extracted into covers_dir as cover_<hash>.jpg with valid file:// URI.
        let wav_emb = dir.join("陈奕迅-月球上的人.wav");
        write_minimal_wav(&wav_emb);
        let jpg_bytes = b"\xff\xd8\xff\xe0cover-data".to_vec();
        let mut tag = Tag::new(TagType::Id3v2);
        tag.push_picture(
            Picture::new_unchecked(PictureType::CoverFront, Some(MimeType::Jpeg), None, jpg_bytes.clone()),
        );
        tag.save_to_path(&wav_emb, lofty::config::WriteOptions::default())
            .unwrap();

        let url = LocalProvider::materialize_cover_art_url(&wav_emb, &covers_dir)
            .expect("should materialize embedded cover");
        assert!(url.starts_with("file:///"));
        assert!(url.ends_with(".jpg"));
        let files: Vec<_> = std::fs::read_dir(&covers_dir).unwrap().flatten().collect();
        assert_eq!(files.len(), 1);
        assert_eq!(std::fs::read(files[0].path()).unwrap(), jpg_bytes);

        // No embedded cover -> falls back to sidecar cover.png.
        let wav_no_emb = dir.join("NoCover.wav");
        write_minimal_wav(&wav_no_emb);
        let sidecar = dir.join("cover.png");
        std::fs::write(&sidecar, b"png").unwrap();
        let url_sc = LocalProvider::materialize_cover_art_url(&wav_no_emb, &covers_dir)
            .expect("should find sidecar cover");
        assert!(url_sc.starts_with("file:///"));
        assert!(url_sc.ends_with("/cover.png"));

        let _ = std::fs::remove_dir_all(&dir);
    }

}
