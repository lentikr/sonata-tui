use std::time::{Duration, Instant};
use ratatui::layout::Rect;
use std::collections::BTreeSet;

use crate::theme::Theme;
use sonata_core::{IconStyle, ThemeMode, 
    current_lyric_index, Album, CacheStats, LocalLibrary, LocalPlaylist, LyricLine, PageRequest,
    PlaybackState,
    PagedResult, Playlist, ProviderId, QrSession, Quality, SearchItem, SearchKind, Track,
};

pub const DEFAULT_PAGE_SIZE: usize = 30;
pub const TOP_PROVIDERS: [ProviderFilter; 3] = [ProviderFilter::KugouLite, ProviderFilter::Netease, ProviderFilter::Local];
pub const MIN_SIDEBAR_WIDTH: u16 = 18;
pub const MIN_MAIN_WIDTH: u16 = 26;
pub const MIN_LYRICS_WIDTH: u16 = 20;
pub const MIN_MIDDLE_HEIGHT: u16 = 8;
pub const MIN_SPECTRUM_HEIGHT: u16 = 4;
pub const MAX_SPECTRUM_HEIGHT: u16 = 20;
pub const DEFAULT_SIDEBAR_WIDTH: u16 = 24;
pub const DEFAULT_LYRICS_WIDTH: u16 = 36;
pub const DEFAULT_SPECTRUM_HEIGHT: u16 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderFilter {
    All,
    KugouLite,
    Netease,
    Local,
}

impl ProviderFilter {
    pub fn as_persisted(self) -> &'static str {
        match self {
            ProviderFilter::All => "all",
            ProviderFilter::KugouLite => "kugou_lite",
            ProviderFilter::Netease => "netease",
            ProviderFilter::Local => "local",
        }
    }

    pub fn from_persisted(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "netease" | "wyy" => ProviderFilter::Netease,
            "local" => ProviderFilter::Local,
            "all" => ProviderFilter::All,
            _ => ProviderFilter::KugouLite,
        }
    }

    #[allow(dead_code)]
    pub fn next(self) -> Self {
        match self {
            ProviderFilter::All => ProviderFilter::KugouLite,
            ProviderFilter::KugouLite => ProviderFilter::Netease,
            ProviderFilter::Netease => ProviderFilter::Local,
            ProviderFilter::Local => ProviderFilter::KugouLite,
        }
    }

    pub fn next_top(self) -> Self {
        match self {
            ProviderFilter::KugouLite => ProviderFilter::Netease,
            ProviderFilter::Netease => ProviderFilter::Local,
            ProviderFilter::Local | ProviderFilter::All => ProviderFilter::KugouLite,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ProviderFilter::All => "全部",
            ProviderFilter::KugouLite => "酷狗概念版",
            ProviderFilter::Netease => "网易云音乐",
            ProviderFilter::Local => "本地音乐",
        }
    }

    pub fn active_provider(self) -> ProviderId {
        match self {
            ProviderFilter::KugouLite => ProviderId::KugouLite,
            ProviderFilter::Netease => ProviderId::Netease,
            ProviderFilter::Local => ProviderId::Local,
            ProviderFilter::All => ProviderId::KugouLite,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusedPane {
    Sidebar,
    Main,
    Lyrics,
    Spectrum,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchFocus {
    Input,
    Results,
}

/// Hovered UI target for subtle GUI-like tactile hover feedback (`MouseEventKind::Moved`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoverTarget {
    SourcePill,
    NavTab(usize),
    AccountBadge,
    PrevBtn,
    PlayPauseBtn,
    NextBtn,
    ProgressBar,
    Quality,
    VolumeIcon,
    VolumeBar,
    PlaybackMode,
    QueueBtn,
    FullscreenBtn,
    SidebarRow(usize),
    SidebarStickyHeader(usize),
    MainRow(usize),
    LyricRow(usize),
    ModalRow(usize),
    CacheAction(usize),
}

/// Exact rendered rectangles for mouse hit-testing (refreshed on every draw frame).
#[derive(Debug, Clone, Copy)]
pub struct LayoutAreas {
    pub source_box: Rect,
    pub top_nav_tabs: [Rect; 4],
    pub account_badge_area: Rect,
    pub sidebar: Rect,
    pub main: Rect,
    pub lyrics: Rect,
    pub spectrum: Rect,
    pub search_source_box: Rect,
    pub search_input: Rect,
    pub search_results: Rect,
    pub queue_list: Rect,
    pub source_modal: Rect,
    pub source_modal_rows: [Rect; 3],
    pub quality_modal: Rect,
    pub quality_modal_rows: [Rect; 4],
    pub cache_modal: Rect,
    pub cache_modal_actions: [Rect; 7],
    pub help_modal: Rect,
    pub qr_modal: Rect,
    pub queue_modal: Rect,
    pub search_modal: Rect,
    pub playlist_picker: Rect,
    pub folder_picker_modal: Rect,
    pub sidebar_offset: usize,
    pub sidebar_sticky_header_idx: Option<usize>,
    pub sidebar_auto_hidden: bool,
    pub sidebar_drawer: Rect,
    pub main_offset: usize,
    pub search_offset: usize,
    pub queue_offset: usize,
    pub picker_offset: usize,
    pub sidebar_tabs: [Rect; 3],
    pub prev_btn_area: Rect,
    pub play_pause_btn_area: Rect,
    pub next_btn_area: Rect,
    pub progress_bar: Rect,
    pub volume_box: Rect,
    pub volume_icon_area: Rect,
    pub volume_bar_area: Rect,
    pub quality_area: Rect,
    pub playback_mode_area: Rect,
    pub queue_btn_area: Rect,
    pub fullscreen_btn_area: Rect,
    pub lyric_row_targets: [Option<u64>; 64],
}

impl Default for LayoutAreas {
    fn default() -> Self {
        Self {
            source_box: Rect::default(),
            top_nav_tabs: [Rect::default(); 4],
            account_badge_area: Rect::default(),
            sidebar: Rect::default(),
            main: Rect::default(),
            lyrics: Rect::default(),
            spectrum: Rect::default(),
            search_source_box: Rect::default(),
            search_input: Rect::default(),
            search_results: Rect::default(),
            queue_list: Rect::default(),
            source_modal: Rect::default(),
            source_modal_rows: [Rect::default(); 3],
            quality_modal: Rect::default(),
            quality_modal_rows: [Rect::default(); 4],
            cache_modal: Rect::default(),
            cache_modal_actions: [Rect::default(); 7],
            help_modal: Rect::default(),
            qr_modal: Rect::default(),
            queue_modal: Rect::default(),
            search_modal: Rect::default(),
            playlist_picker: Rect::default(),
            folder_picker_modal: Rect::default(),
            sidebar_offset: 0,
            sidebar_sticky_header_idx: None,
            sidebar_auto_hidden: false,
            sidebar_drawer: Rect::default(),
            main_offset: 0,
            search_offset: 0,
            queue_offset: 0,
            picker_offset: 0,
            sidebar_tabs: [Rect::default(); 3],
            prev_btn_area: Rect::default(),
            play_pause_btn_area: Rect::default(),
            next_btn_area: Rect::default(),
            progress_bar: Rect::default(),
            volume_box: Rect::default(),
            volume_icon_area: Rect::default(),
            volume_bar_area: Rect::default(),
            quality_area: Rect::default(),
            playback_mode_area: Rect::default(),
            queue_btn_area: Rect::default(),
            fullscreen_btn_area: Rect::default(),
            lyric_row_targets: [None; 64],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VisualizerMode {
    #[default]
    Bars,
    Oscilloscope,
    Circle,
    Particles,
    Mirror,
    Led,
    Off,
}

impl VisualizerMode {
    pub fn as_persisted(self) -> &'static str {
        match self {
            VisualizerMode::Bars => "bars",
            VisualizerMode::Oscilloscope => "oscilloscope",
            VisualizerMode::Circle => "circle",
            VisualizerMode::Particles => "particles",
            VisualizerMode::Mirror => "mirror",
            VisualizerMode::Led => "led",
            VisualizerMode::Off => "off",
        }
    }

    /// Parse persisted visualizer names gracefully, mapping removed modes
    /// (`aurora`, `flame`, `braille`) cleanly back to `Bars`.
    pub fn from_persisted(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "oscilloscope" | "wave" | "waveform" => VisualizerMode::Oscilloscope,
            "circle" | "radial" => VisualizerMode::Circle,
            "particles" | "hills" => VisualizerMode::Particles,
            "mirror" => VisualizerMode::Mirror,
            "led" => VisualizerMode::Led,
            "off" | "none" => VisualizerMode::Off,
            _ => VisualizerMode::Bars,
        }
    }

    pub fn next(self) -> Self {
        match self {
            VisualizerMode::Bars => VisualizerMode::Oscilloscope,
            VisualizerMode::Oscilloscope => VisualizerMode::Circle,
            VisualizerMode::Circle => VisualizerMode::Particles,
            VisualizerMode::Particles => VisualizerMode::Mirror,
            VisualizerMode::Mirror => VisualizerMode::Led,
            VisualizerMode::Led => VisualizerMode::Off,
            VisualizerMode::Off => VisualizerMode::Bars,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            VisualizerMode::Bars => "渐变频谱",
            VisualizerMode::Oscilloscope => "示波器",
            VisualizerMode::Circle => "环形频谱",
            VisualizerMode::Particles => "粒子山丘",
            VisualizerMode::Mirror => "镜像频谱",
            VisualizerMode::Led => "LED柱状",
            VisualizerMode::Off => "关闭",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayDirection {
    Manual,
    Next,
    Prev,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackMode {
    LoopAll,
    RepeatOne,
    Shuffle,
}

impl PlaybackMode {
    pub fn as_persisted(self) -> &'static str {
        match self {
            PlaybackMode::LoopAll => "loop_all",
            PlaybackMode::RepeatOne => "repeat_one",
            PlaybackMode::Shuffle => "shuffle",
        }
    }

    pub fn from_persisted(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "repeat_one" | "one" | "single" => PlaybackMode::RepeatOne,
            "shuffle" | "random" => PlaybackMode::Shuffle,
            _ => PlaybackMode::LoopAll,
        }
    }

    pub fn next(self) -> Self {
        match self {
            PlaybackMode::LoopAll => PlaybackMode::RepeatOne,
            PlaybackMode::RepeatOne => PlaybackMode::Shuffle,
            PlaybackMode::Shuffle => PlaybackMode::LoopAll,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PlaybackMode::LoopAll => "↻ 顺序循环",
            PlaybackMode::RepeatOne => "① 单曲循环",
            PlaybackMode::Shuffle => "⇄ 随机播放",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarMode {
    Discover,
    Local,
    Library,
}

impl SidebarMode {
    pub fn next(self) -> Self {
        match self {
            SidebarMode::Discover => SidebarMode::Local,
            SidebarMode::Local | SidebarMode::Library => SidebarMode::Discover,
        }
    }

    #[allow(dead_code)]
    pub fn prev(self) -> Self {
        self.next()
    }

    pub fn label(self) -> &'static str {
        match self {
            SidebarMode::Discover => "发现",
            SidebarMode::Local => "歌单",
            SidebarMode::Library => "发现",
        }
    }
}

#[derive(Debug, Clone)]
pub struct QrModalState {
    pub provider: ProviderId,
    pub session: Option<QrSession>,
    pub status_text: String,
    pub completed: bool,
    pub failed: bool,
}

impl QrModalState {
    pub fn new(provider: ProviderId) -> Self {
        Self {
            provider,
            session: None,
            status_text: "正在生成登录二维码...".into(),
            completed: false,
            failed: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiscoverGroup {
    Charts,
    Recommended,
    MyPlaylists,
    LocalAlbums,
    LocalArtists,
    LocalFolders,
}

#[derive(Debug, Clone)]
pub enum SidebarEntry<'a> {
    GroupHeader {
        group: DiscoverGroup,
        title: &'static str,
        expanded: bool,
        count: Option<usize>,
    },
    LeafAction {
        id: &'static str,
        title: &'static str,
    },
    ChildPlaylist {
        parent: DiscoverGroup,
        playlist: &'a Playlist,
    },
    GroupHint {
        parent: DiscoverGroup,
        text: &'static str,
    },
    Bookmarked(&'a Playlist),
    Local(&'a LocalPlaylist),
}

impl SidebarEntry<'_> {
    /// Expandable parent group headers and hint rows are never multi-selectable.
    pub fn is_multi_selectable(&self) -> bool {
        !matches!(
            self,
            SidebarEntry::GroupHeader { .. } | SidebarEntry::GroupHint { .. }
        )
    }
}

#[derive(Debug, Clone)]
pub enum CollectionRef {
    Playlist(Playlist),
    Album(Album),
    LeafAction {
        provider: ProviderId,
        id: &'static str,
        title: &'static str,
    },
}

impl CollectionRef {
    pub fn display_name(&self) -> String {
        match self {
            CollectionRef::Playlist(p) => p.name.clone(),
            CollectionRef::Album(a) => a.name.clone(),
            CollectionRef::LeafAction { title, .. } => (*title).to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum PlaylistInputMode {
    Create,
    CreateAndAdd(Vec<Track>),
    CreateAndAddCollections(Vec<CollectionRef>),
    Rename { id: String },
}

#[derive(Debug, Clone)]
pub enum PlaylistModalState {
    PickForTracks { tracks: Vec<Track>, cursor: usize },
    PickForCollections { collections: Vec<CollectionRef>, cursor: usize },
    InputName { mode: PlaylistInputMode, input: String },
}

/// Pure-Rust multi-select TUI folder picker modal state (Settings ';' -> 'a').
#[derive(Debug, Clone)]
pub struct FolderPickerState {
    pub current_dir: std::path::PathBuf,
    pub entries: Vec<std::path::PathBuf>,
    pub cursor: usize,
    pub scroll_offset: usize,
    pub selected: BTreeSet<std::path::PathBuf>,
    pub path_input_active: bool,
    pub path_input: String,
}

impl FolderPickerState {
    pub fn open(start_dir: std::path::PathBuf) -> Self {
        let dir = if start_dir.is_dir() {
            start_dir
        } else {
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/"))
        };
        let mut st = Self {
            current_dir: dir,
            entries: Vec::new(),
            cursor: 0,
            scroll_offset: 0,
            selected: BTreeSet::new(),
            path_input_active: false,
            path_input: String::new(),
        };
        st.reload();
        st
    }

    pub fn reload(&mut self) {
        let mut dirs: Vec<std::path::PathBuf> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.current_dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        if name.starts_with('.') {
                            continue;
                        }
                    }
                    dirs.push(p);
                }
            }
        }
        dirs.sort_by_key(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
        });
        self.entries = dirs;
        if self.entries.is_empty() {
            self.cursor = 0;
        } else {
            self.cursor = self.cursor.min(self.entries.len() - 1);
        }
        self.scroll_offset = 0;
    }

    pub fn enter_dir(&mut self) {
        if let Some(target) = self.entries.get(self.cursor).cloned() {
            if target.is_dir() {
                self.current_dir = target;
                self.cursor = 0;
                self.reload();
            }
        }
    }

    pub fn go_parent(&mut self) {
        if let Some(parent) = self.current_dir.parent().map(|p| p.to_path_buf()) {
            let prev = self.current_dir.clone();
            self.current_dir = parent;
            self.cursor = 0;
            self.reload();
            if let Some(idx) = self.entries.iter().position(|p| p == &prev) {
                self.cursor = idx;
            }
        }
    }

    /// Yazi-style Space: toggles multi-select on highlighted folder and moves cursor down 1 row.
    pub fn toggle_select_and_advance(&mut self) {
        if let Some(target) = self.entries.get(self.cursor).cloned() {
            if !self.selected.insert(target.clone()) {
                self.selected.remove(&target);
            }
            if self.cursor + 1 < self.entries.len() {
                self.cursor += 1;
            }
        }
    }

    /// Returns all checked folders, or the currently highlighted folder (else current_dir).
    pub fn selected_or_current(&self) -> Vec<std::path::PathBuf> {
        if !self.selected.is_empty() {
            self.selected.iter().cloned().collect()
        } else if let Some(target) = self.entries.get(self.cursor).cloned() {
            vec![target]
        } else {
            vec![self.current_dir.clone()]
        }
    }
}

pub struct AppState {
    pub provider_filter: ProviderFilter,
    pub visualizer_mode: VisualizerMode,
    pub quality: Quality,
    pub playback_mode: PlaybackMode,
    pub mpris_cover_art: bool,
    pub cross_source_fallback: bool,
    pub kugou_auto_claim_daily_vip: bool,
    pub kugou_vip_status: Option<String>,
    pub spectrum_height: u16,
    pub sidebar_width: u16,
    pub lyrics_width: u16,
    pub marquee_raw_tick: u64,
    pub last_marquee_at: Option<Instant>,
    pub(crate) last_marquee_key: (FocusedPane, usize, usize),
    pub sidebar_mode: SidebarMode,
    pub focused_pane: FocusedPane,
    pub show_lyrics: bool,
    pub fullscreen_now_playing: bool,
    pub sidebar_drawer_open: bool,
    pub fullscreen_viz_ratio: u16,
    pub lyric_scroll_pos: f32,
    pub lyric_scroll_track_key: Option<(ProviderId, String)>,
    pub lyric_scroll_last_at: Option<Instant>,
    pub show_search: bool,
    pub show_help: bool,
    pub help_scroll: usize,
    pub show_source_modal: bool,
    pub source_cursor: usize,
    pub show_quality_modal: bool,
    pub quality_cursor: usize,
    pub show_queue_modal: bool,
    pub queue_cursor: usize,
    pub queue_filter_active: bool,
    pub queue_filter_query: String,
    pub show_cache_modal: bool,
    pub cache_stats: Option<CacheStats>,
    pub qr_modal: Option<QrModalState>,

    pub charts: Vec<Playlist>,
    pub recommended_playlists: Vec<Playlist>,
    pub library_playlists: Vec<Playlist>,
    pub expanded_groups: BTreeSet<DiscoverGroup>,
    pub recommended_loaded: bool,
    pub library_loaded: bool,
    pub local_library: LocalLibrary,
    pub active_local_playlist_id: Option<String>,
    pub active_external_playlist: Option<Playlist>,
    pub playlist_modal: Option<PlaylistModalState>,
    pub selected_sidebar: usize,

    pub main_title: String,
    pub main_tracks: Vec<Track>,
    pub selected_track: usize,

    /// Drill-down list when the user presses Enter on an Artist.
    pub drill_albums: Vec<Album>,
    pub selected_album: usize,
    pub showing_albums: bool,

    pub queue: Vec<Track>,
    pub queue_index: Option<usize>,
    /// Bounded history of previously played queue indices (used by Shuffle `prev_queue_track`).
    pub play_history: Vec<usize>,

    pub search_input: String,
    pub search_query_dirty: bool,
    pub search_focus: SearchFocus,
    pub search_kind: SearchKind,
    pub search_page: PageRequest,
    pub search_results: Vec<SearchItem>,
    pub search_total: Option<usize>,
    pub search_has_more: bool,
    pub selected_search: usize,
    pub search_loading: bool,

    pub sidebar_visible_rows: usize,
    pub main_visible_rows: usize,
    pub queue_visible_rows: usize,
    pub search_visible_rows: usize,
    pub playlist_picker_visible_rows: usize,

    pub marked_sidebar: BTreeSet<usize>,
    pub marked_tracks: BTreeSet<usize>,
    pub marked_search: BTreeSet<usize>,
    pub marked_queue: BTreeSet<usize>,
    pub main_multi_mode: bool,
    pub sidebar_multi_mode: bool,
    pub search_multi_mode: bool,
    pub queue_multi_mode: bool,
    pub local_music_dirs: Vec<String>,
    pub selected_local_dir: usize,
    pub local_dir_input_active: bool,
    pub local_dir_input: String,
    pub folder_picker: Option<FolderPickerState>,
    pub local_albums: Vec<Playlist>,
    pub local_artists: Vec<Playlist>,
    pub local_folders: Vec<Playlist>,

    pub now_playing: Option<Track>,
    pub restored_paused: bool,
    pub restored_position_ms: u64,
    pub pending_resume_seek_ms: Option<u64>,
    pub lyrics: Vec<LyricLine>,
    pub playback_generation: u64,
    pub playback_task: Option<tokio::task::AbortHandle>,
    pub playback_pending: bool,
    pub show_nums_sidebar: bool,
    pub show_nums_main: bool,
    pub show_nums_search: bool,
    pub show_nums_queue: bool,
    pub last_nonzero_volume: f32,
    pub dragging_progress: Option<u64>,
    pub dragging_volume: Option<f32>,
    pub theme_mode: ThemeMode,
    pub icon_style: IconStyle,
    pub theme: Theme,
    pub theme_source_label: String,
    pub hovered_target: Option<HoverTarget>,
    pub active_account_name: Option<String>,
    pub jump_active: bool,
    pub jump_input: String,
    pub pending_g: bool,
    pub pending_search_select_last: bool,
    pub pending_search_jump_in_page: Option<usize>,
    pub list_filter_active: bool,
    pub list_filter_target: FocusedPane,
    pub list_filter_query: String,
    pub status_message: String,
    pub status_expires_at: Option<std::time::Instant>,
    pub(crate) last_status_snapshot: String,
    pub areas: LayoutAreas,
    pub sidebar_scroll_offset: usize,
    pub main_scroll_offset: usize,
    pub search_scroll_offset: usize,
    pub queue_scroll_offset: usize,
    pub picker_scroll_offset: usize,
    pub should_quit: bool,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            provider_filter: ProviderFilter::KugouLite,
            visualizer_mode: VisualizerMode::Bars,
            quality: Quality::High,
            playback_mode: PlaybackMode::LoopAll,
            mpris_cover_art: true,
            cross_source_fallback: true,
            kugou_auto_claim_daily_vip: true,
            kugou_vip_status: None,
            spectrum_height: DEFAULT_SPECTRUM_HEIGHT,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            lyrics_width: DEFAULT_LYRICS_WIDTH,
            marquee_raw_tick: 0,
            last_marquee_at: None,
            last_marquee_key: (FocusedPane::Main, 0, 0),
            sidebar_mode: SidebarMode::Discover,
            focused_pane: FocusedPane::Main,
            show_lyrics: true,
            fullscreen_now_playing: false,
            sidebar_drawer_open: false,
            fullscreen_viz_ratio: 62,
            lyric_scroll_pos: 0.0,
            lyric_scroll_track_key: None,
            lyric_scroll_last_at: None,
            show_search: false,
            show_help: false,
            help_scroll: 0,
            show_source_modal: false,
            source_cursor: 0,
            show_quality_modal: false,
            quality_cursor: 1,
            show_queue_modal: false,
            queue_cursor: 0,
            queue_filter_active: false,
            queue_filter_query: String::new(),
            show_cache_modal: false,
            cache_stats: None,
            qr_modal: None,
            charts: Vec::new(),
            recommended_playlists: Vec::new(),
            library_playlists: Vec::new(),
            expanded_groups: BTreeSet::new(),
            recommended_loaded: false,
            library_loaded: false,
            local_library: LocalLibrary::default(),
            active_local_playlist_id: None,
            active_external_playlist: None,
            playlist_modal: None,
            selected_sidebar: 0,
            main_title: "曲目列表".into(),
            main_tracks: Vec::new(),
            selected_track: 0,
            drill_albums: Vec::new(),
            selected_album: 0,
            showing_albums: false,
            queue: Vec::new(),
            queue_index: None,
            play_history: Vec::new(),
            search_input: String::new(),
            search_query_dirty: false,
            search_focus: SearchFocus::Input,
            search_kind: SearchKind::Song,
            search_page: PageRequest::first_page(DEFAULT_PAGE_SIZE),
            search_results: Vec::new(),
            search_total: None,
            search_has_more: false,
            selected_search: 0,
            search_loading: false,
            sidebar_visible_rows: 12,
            main_visible_rows: 14,
            queue_visible_rows: 12,
            search_visible_rows: 12,
            playlist_picker_visible_rows: 10,
            marked_sidebar: BTreeSet::new(),
            marked_tracks: BTreeSet::new(),
            marked_search: BTreeSet::new(),
            marked_queue: BTreeSet::new(),
            main_multi_mode: false,
            sidebar_multi_mode: false,
            search_multi_mode: false,
            queue_multi_mode: false,
            local_music_dirs: Vec::new(),
            selected_local_dir: 0,
            local_dir_input_active: false,
            local_dir_input: String::new(),
            folder_picker: None,
            local_albums: Vec::new(),
            local_artists: Vec::new(),
            local_folders: Vec::new(),
            now_playing: None,
            restored_paused: false,
            restored_position_ms: 0,
            pending_resume_seek_ms: None,
            lyrics: Vec::new(),
            playback_generation: 0,
            playback_task: None,
            playback_pending: false,
            show_nums_sidebar: true,
            show_nums_main: true,
            show_nums_search: true,
            show_nums_queue: true,
            last_nonzero_volume: 0.8,
            dragging_progress: None,
            dragging_volume: None,
            theme_mode: ThemeMode::Auto,
            icon_style: IconStyle::NerdFont,
            theme: Theme::default_mint(),
            theme_source_label: "薄荷绿 (默认回退)".into(),
            hovered_target: None,
            active_account_name: None,
            jump_active: false,
            jump_input: String::new(),
            pending_g: false,
            pending_search_select_last: false,
            pending_search_jump_in_page: None,
            list_filter_active: false,
            list_filter_target: FocusedPane::Main,
            list_filter_query: String::new(),
            status_message: String::new(),
            status_expires_at: None,
            last_status_snapshot: String::new(),
            areas: LayoutAreas::default(),
            sidebar_scroll_offset: 0,
            main_scroll_offset: 0,
            search_scroll_offset: 0,
            queue_scroll_offset: 0,
            picker_scroll_offset: 0,
            should_quit: false,
        }
    }
}

/// Pure derived responsive layout tier (never mutates user-persisted panel preferences).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponsiveTier {
    /// Width >= 118 && Height >= 24: docked Sidebar + Main + Lyrics (if enabled).
    Wide,
    /// Width >= 80 && Height >= 18: Sidebar auto-hidden -> Main + Lyrics (if enabled).
    Medium,
    /// Width >= 40 && Height >= 12: Sidebar & Lyrics auto-hidden -> Main only.
    Narrow,
    /// Width < 40 || Height < 12: centered "window too small" notice.
    Tiny,
}

impl AppState {
    #[allow(dead_code)]
    pub fn cycle_provider(&mut self) {
        self.provider_filter = self.provider_filter.next_top();
        self.charts.clear();
        self.recommended_playlists.clear();
        self.library_playlists.clear();
        self.recommended_loaded = false;
        self.library_loaded = false;
        self.expanded_groups.clear();
        self.selected_sidebar = 0;
        self.marked_sidebar.clear();
        self.status_message = format!(
            "已切换音源：{}（正在加载榜单…）",
            self.provider_filter.label()
        );
    }

    pub fn should_accept_provider_event(&self, filter: ProviderFilter) -> bool {
        self.provider_filter == filter
    }

    pub fn cycle_visualizer(&mut self) {
        self.visualizer_mode = self.visualizer_mode.next();
        self.status_message = format!("可视化模式：{}", self.visualizer_mode.label());
    }

    #[allow(dead_code)]
    pub fn cycle_quality(&mut self) -> Quality {
        self.quality = self.quality.next();
        self.status_message = format!("已切换音质：{}", self.quality.label());
        self.quality
    }

    pub fn cycle_playback_mode(&mut self) {
        self.playback_mode = self.playback_mode.next();
        self.status_message = format!("播放模式：{}", self.playback_mode.label());
    }

    pub fn toggle_mpris_cover_art(&mut self) {
        self.mpris_cover_art = !self.mpris_cover_art;
        self.status_message = if self.mpris_cover_art {
            "MPRIS 封面已开启".into()
        } else {
            "MPRIS 封面已关闭（节省流量）".into()
        };
    }

    pub fn toggle_cross_source_fallback(&mut self) {
        self.cross_source_fallback = !self.cross_source_fallback;
        self.status_message = if self.cross_source_fallback {
            "自动换源已开启（播放失败时尝试其他音源）".into()
        } else {
            "自动换源已关闭（仅使用当前音源）".into()
        };
    }

    pub fn toggle_kugou_auto_claim_daily_vip(&mut self) {
        self.kugou_auto_claim_daily_vip = !self.kugou_auto_claim_daily_vip;
        self.status_message = if self.kugou_auto_claim_daily_vip {
            "酷狗每日 VIP 自动领取已开启".into()
        } else {
            "酷狗每日 VIP 自动领取已关闭".into()
        };
    }

    /// Dynamically clamps vertical heights against `main_area_h` (terminal height minus header & bottom bar).
    pub fn compute_vertical_heights(
        main_area_h: u16,
        vis_enabled: bool,
        desired_spectrum_h: u16,
    ) -> (u16, u16) {
        if !vis_enabled {
            return (main_area_h.max(1), 0);
        }
        let max_spec = main_area_h
            .saturating_sub(MIN_MIDDLE_HEIGHT)
            .clamp(MIN_SPECTRUM_HEIGHT, MAX_SPECTRUM_HEIGHT);
        let spec_h = desired_spectrum_h.clamp(MIN_SPECTRUM_HEIGHT, max_spec);
        let mid_h = main_area_h.saturating_sub(spec_h).max(MIN_MIDDLE_HEIGHT.min(main_area_h));
        (mid_h, spec_h)
    }

    /// Dynamically clamps horizontal pane widths against live terminal width so no pane
    /// is ever squeezed below readable minimums.
    pub fn compute_layout_widths(
        total_w: u16,
        show_sidebar: bool,
        show_lyrics: bool,
        desired_sidebar: u16,
        desired_lyrics: u16,
    ) -> (u16, u16, u16) {
        match (show_sidebar, show_lyrics) {
            (true, true) => {
                let min_total = MIN_SIDEBAR_WIDTH + MIN_MAIN_WIDTH + MIN_LYRICS_WIDTH;
                if total_w <= min_total {
                    return (MIN_SIDEBAR_WIDTH, MIN_MAIN_WIDTH, MIN_LYRICS_WIDTH);
                }
                let max_side = total_w
                    .saturating_sub(MIN_MAIN_WIDTH + MIN_LYRICS_WIDTH)
                    .max(MIN_SIDEBAR_WIDTH);
                let sb = desired_sidebar.clamp(MIN_SIDEBAR_WIDTH, max_side);
                let max_lyr = total_w
                    .saturating_sub(MIN_MAIN_WIDTH + sb)
                    .max(MIN_LYRICS_WIDTH);
                let lyr = desired_lyrics.clamp(MIN_LYRICS_WIDTH, max_lyr);
                let main = total_w.saturating_sub(sb + lyr).max(MIN_MAIN_WIDTH);
                (sb, main, lyr)
            }
            (true, false) => {
                let max_side = total_w.saturating_sub(MIN_MAIN_WIDTH).max(MIN_SIDEBAR_WIDTH);
                let sb = desired_sidebar.clamp(MIN_SIDEBAR_WIDTH, max_side);
                let main = total_w.saturating_sub(sb).max(MIN_MAIN_WIDTH);
                (sb, main, 0)
            }
            (false, true) => {
                let max_lyr = total_w.saturating_sub(MIN_MAIN_WIDTH).max(MIN_LYRICS_WIDTH);
                let lyr = desired_lyrics.clamp(MIN_LYRICS_WIDTH, max_lyr);
                let main = total_w.saturating_sub(lyr).max(MIN_MAIN_WIDTH);
                (0, main, lyr)
            }
            (false, false) => (0, total_w, 0),
        }
    }

    pub fn adjust_spectrum_height(&mut self, delta: i16) {
        let next = (self.spectrum_height as i16 + delta)
            .clamp(MIN_SPECTRUM_HEIGHT as i16, MAX_SPECTRUM_HEIGHT as i16) as u16;
        self.spectrum_height = next;
        self.set_status(format!("频谱高度: {}行", next));
    }

    #[cfg(test)]
    pub fn adjust_lyrics_width(&mut self, delta: i16) {
        let next = (self.lyrics_width as i16 + delta)
            .clamp(MIN_LYRICS_WIDTH as i16, 60) as u16;
        self.lyrics_width = next;
        self.set_status(format!("歌词宽度: {}列", next));
    }

    /// Unified width resize (`{` narrower / `}` wider) across all 4 panes.
    pub fn resize_width(&mut self, delta: i16, term_w: u16) {
        let show_sidebar = term_w >= 118;
        let show_lyrics = self.show_lyrics;
        match self.focused_pane {
            FocusedPane::Sidebar => {
                let max_side = term_w
                    .saturating_sub(MIN_MAIN_WIDTH + if show_lyrics { self.lyrics_width } else { 0 })
                    .clamp(MIN_SIDEBAR_WIDTH, 48);
                let next = (self.sidebar_width as i16 + delta)
                    .clamp(MIN_SIDEBAR_WIDTH as i16, max_side as i16) as u16;
                self.sidebar_width = next;
                self.set_status(format!("侧边栏宽度: {}列", next));
            }
            FocusedPane::Lyrics => {
                let max_lyr = term_w
                    .saturating_sub(MIN_MAIN_WIDTH + if show_sidebar { self.sidebar_width } else { 0 })
                    .clamp(MIN_LYRICS_WIDTH, 60);
                let next = (self.lyrics_width as i16 + delta)
                    .clamp(MIN_LYRICS_WIDTH as i16, max_lyr as i16) as u16;
                self.lyrics_width = next;
                self.set_status(format!("歌词宽度: {}列", next));
            }
            FocusedPane::Main => {
                // Growing main shrinks neighboring lyrics (or sidebar if lyrics hidden).
                if show_lyrics {
                    let max_lyr = term_w
                        .saturating_sub(MIN_MAIN_WIDTH + if show_sidebar { self.sidebar_width } else { 0 })
                        .clamp(MIN_LYRICS_WIDTH, 60);
                    let next = (self.lyrics_width as i16 - delta)
                        .clamp(MIN_LYRICS_WIDTH as i16, max_lyr as i16) as u16;
                    self.lyrics_width = next;
                    self.set_status(format!("主列表调宽（歌词: {}列）", next));
                } else if show_sidebar {
                    let max_side = term_w
                        .saturating_sub(MIN_MAIN_WIDTH)
                        .clamp(MIN_SIDEBAR_WIDTH, 48);
                    let next = (self.sidebar_width as i16 - delta)
                        .clamp(MIN_SIDEBAR_WIDTH as i16, max_side as i16) as u16;
                    self.sidebar_width = next;
                    self.set_status(format!("主列表调宽（侧栏: {}列）", next));
                } else {
                    self.set_status("主列表已占满全宽");
                }
            }
            FocusedPane::Spectrum => {
                self.set_status("频谱栏为全宽，不支持调宽");
            }
        }
    }

    /// Unified height resize (`J` taller / `K` shorter) across all 4 panes.
    /// Middle-row panes (Sidebar / Main / Lyrics) resize together against the Spectrum row.
    pub fn resize_height(&mut self, delta: i16, term_h: u16) {
        if self.visualizer_mode == VisualizerMode::Off {
            self.set_status("频谱已关闭，当前行已占满高度");
            return;
        }
        let main_area_h = term_h.saturating_sub(4);
        let max_spec = main_area_h
            .saturating_sub(MIN_MIDDLE_HEIGHT)
            .clamp(MIN_SPECTRUM_HEIGHT, MAX_SPECTRUM_HEIGHT);
        match self.focused_pane {
            FocusedPane::Spectrum => {
                let next = (self.spectrum_height as i16 + delta)
                    .clamp(MIN_SPECTRUM_HEIGHT as i16, max_spec as i16) as u16;
                self.spectrum_height = next;
                self.set_status(format!("频谱高度: {}行", next));
            }
            FocusedPane::Sidebar | FocusedPane::Main | FocusedPane::Lyrics => {
                // Growing the shared middle row shrinks the bottom spectrum row.
                let next_spec = (self.spectrum_height as i16 - delta)
                    .clamp(MIN_SPECTRUM_HEIGHT as i16, max_spec as i16) as u16;
                self.spectrum_height = next_spec;
                let mid_h = main_area_h.saturating_sub(next_spec);
                self.set_status(format!("上排高度: {}行 (频谱: {}行)", mid_h, next_spec));
            }
        }
    }

    fn current_marquee_key(&self) -> (FocusedPane, usize, usize) {
        let sel = match self.focused_pane {
            FocusedPane::Sidebar => self.selected_sidebar,
            FocusedPane::Main => self.selected_track,
            _ => 0,
        };
        let sub = match self.focused_pane {
            FocusedPane::Sidebar => match self.sidebar_mode {
                SidebarMode::Discover => 0,
                SidebarMode::Local => 1,
                SidebarMode::Library => 2,
            },
            _ => 0,
        };
        (self.focused_pane, sel, sub)
    }

    /// Real-time marquee step interval so extra events (mouse moves, keys) never accelerate scrolling.
    pub const MARQUEE_STEP_INTERVAL: Duration = Duration::from_millis(220);

    /// Called on each event-loop iteration; strictly gated by wall-clock elapsed time.
    pub fn tick_marquee(&mut self) {
        self.tick_marquee_at(Instant::now());
    }

    pub fn tick_lyric_scroll(&mut self, position_ms: u64) {
        self.tick_lyric_scroll_at(position_ms, Instant::now());
    }

    pub fn tick_lyric_scroll_at(&mut self, position_ms: u64, now: Instant) {
        let track_key = self.now_playing.as_ref().map(|t| (t.provider, t.id.as_str()));
        let last_key = self.lyric_scroll_track_key.as_ref().map(|(p, id)| (*p, id.as_str()));
        let target = self.active_lyric_idx(position_ms).unwrap_or(0) as f32;
        if self.lyrics.is_empty() || track_key != last_key {
            if track_key != last_key {
                self.lyric_scroll_track_key = track_key.map(|(p, id)| (p, id.to_owned()));
            }
            self.lyric_scroll_pos = target;
            self.lyric_scroll_last_at = Some(now);
            return;
        }
        let dt = self
            .lyric_scroll_last_at
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32().clamp(0.0, 0.1))
            .unwrap_or(0.016);
        self.lyric_scroll_last_at = Some(now);

        let diff = target - self.lyric_scroll_pos;
        if diff.abs() > 2.5 || diff.abs() < 0.004 {
            // Snap cleanly on large seek/skip or once settled.
            self.lyric_scroll_pos = target;
        } else {
            // Smooth ~285ms exponential ease-out across 60 FPS loop.
            let alpha = 1.0 - (-dt * 10.5).exp();
            self.lyric_scroll_pos += diff * alpha;
            if (target - self.lyric_scroll_pos).abs() < 0.004 {
                self.lyric_scroll_pos = target;
            }
        }
    }

    /// Deterministic wall-clock helper (also used by unit tests).
    pub fn tick_marquee_at(&mut self, now: Instant) {
        let key = self.current_marquee_key();
        if key != self.last_marquee_key {
            self.last_marquee_key = key;
            self.marquee_raw_tick = 0;
            self.last_marquee_at = Some(now);
            return;
        }
        match self.last_marquee_at {
            None => {
                self.last_marquee_at = Some(now);
            }
            Some(prev) if now.duration_since(prev) >= Self::MARQUEE_STEP_INTERVAL => {
                self.marquee_raw_tick = self.marquee_raw_tick.wrapping_add(1);
                self.last_marquee_at = Some(now);
            }
            Some(_) => {}
        }
    }

    /// Scroll offset in display columns (1 col per 220ms after a ~1.1s pause at offset 0).
    pub fn marquee_offset_cols(&self) -> usize {
        if self.current_marquee_key() != self.last_marquee_key {
            return 0;
        }
        (self.marquee_raw_tick as usize).saturating_sub(5)
    }

    pub fn volume_badge(volume: f32) -> String {
        let v = volume.clamp(0.0, 1.0);
        let pct = (v * 100.0).round() as u32;
        let icon = if pct == 0 { "×" } else { "♪" };
        let width = 6usize;
        let filled = ((v * width as f32).round() as usize).min(width);
        let bar: String = (0..width)
            .map(|i| if i < filled { '━' } else { '─' })
            .collect();
        format!("{} {} {:>3}%", icon, bar, pct)
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        let text = msg.into();
        self.status_message = text.clone();
        self.last_status_snapshot = text;
        self.status_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(4));
    }

    pub fn expire_status_if_due(&mut self) {
        if self.status_message.is_empty() {
            self.last_status_snapshot.clear();
            self.status_expires_at = None;
            return;
        }
        let now = std::time::Instant::now();
        // Auto-arm expiry even for direct `app.status_message = ...` assignments.
        if self.status_message != self.last_status_snapshot || self.status_expires_at.is_none() {
            self.last_status_snapshot = self.status_message.clone();
            self.status_expires_at = Some(now + std::time::Duration::from_secs(4));
            return;
        }
        if let Some(exp) = self.status_expires_at {
            if now >= exp {
                self.status_message.clear();
                self.last_status_snapshot.clear();
                self.status_expires_at = None;
            }
        }
    }

    pub fn context_hint(&self) -> &'static str {
        if self.fullscreen_now_playing {
            return "[Space] 暂停 · [←/→] 快退/快进 · [y] 歌词 · [v] 切换频谱 · [f] 返回主界面";
        }
        match (self.focused_pane, self.sidebar_mode) {
            (FocusedPane::Sidebar, SidebarMode::Local) => {
                "Enter 打开 · / 筛选 · Ctrl+f 搜索 · t 切页签 · n 新建 · R 重命名 · d 删除 · ? 帮助"
            }
            (FocusedPane::Sidebar, _) => {
                "Enter 展开/打开 · Backspace 收起 · / 筛选 · t 发现/歌单 · m 多选 · * 收藏 · a 加入歌单"
            }
            (FocusedPane::Main, _) => {
                "Enter 播放 · / 筛选 · # 行号 · :N 跳转 · l 队列 · f 全屏 · q 退出 · ? 帮助"
            }
            _ => "Tab 切换侧边栏/主列表 · Ctrl+f 搜索 · l 队列 · ; 设置 · q 退出 · ? 帮助",
        }
    }

    pub fn hover_hint(&self) -> Option<&'static str> {
        let target = self.hovered_target?;
        Some(match target {
            HoverTarget::SourcePill => match self.provider_filter {
                ProviderFilter::Netease => "当前音源：网易云音乐（点击切换）",
                ProviderFilter::KugouLite | ProviderFilter::All => "当前音源：酷狗概念版（点击切换）",
                ProviderFilter::Local => "当前音源：本地音乐（点击切换）",
            },
            HoverTarget::NavTab(0) => "点击进入「发现」页签",
            HoverTarget::NavTab(1) => "点击进入「歌单」",
            HoverTarget::NavTab(2) => "点击打开搜索 (Ctrl+f)",
            HoverTarget::NavTab(3) => "点击打开设置与缓存 (;)",
            HoverTarget::NavTab(_) => "点击切换导航页签",
            HoverTarget::AccountBadge => {
                if self.is_active_provider_logged_in() {
                    "点击查看账号 / 重新扫码登录 [L]"
                } else {
                    "点击扫码登录当前平台账号 [L]"
                }
            },
            HoverTarget::PrevBtn => "点击上一首 (<)",
            HoverTarget::PlayPauseBtn => "点击播放 / 暂停 (Space)",
            HoverTarget::NextBtn => "点击下一首 (>)",
            HoverTarget::ProgressBar => "点击或拖动进度条跳转 (←/→ ±5s)",
            HoverTarget::Quality => "点击切换音质 (Q)",
            HoverTarget::VolumeIcon => "点击静音 / 恢复音量",
            HoverTarget::VolumeBar => "点击、拖动或滚轮调节音量 (+/-)",
            HoverTarget::PlaybackMode => "点击切换播放模式：顺序 / 单曲 / 随机 (r)",
            HoverTarget::QueueBtn => "点击打开 / 关闭当前播放队列 (l)",
            HoverTarget::FullscreenBtn => "点击切换全屏正在播放 / 返回主界面 (f)",
            HoverTarget::SidebarRow(_) => "点击选中或打开歌单 (Enter)",
            HoverTarget::SidebarStickyHeader(_) => "点击收起并返回上级分组",
            HoverTarget::MainRow(_) => "点击播放该曲目 (Enter)",
            HoverTarget::LyricRow(_) => "点击跳转到该句歌词位置",
            HoverTarget::ModalRow(_) => "点击选择此项 (Enter)",
            HoverTarget::CacheAction(0) => "点击切换主题风格 (t)",
            HoverTarget::CacheAction(1) => "点击切换图标风格 (i)",
            HoverTarget::CacheAction(2) => "点击开关 MPRIS 封面显示 (g)",
            HoverTarget::CacheAction(3) => "点击开关自动换源 (f)",
            HoverTarget::CacheAction(4) => "点击清空本地音频与歌词缓存",
            HoverTarget::CacheAction(_) => "点击执行设置项",
        })
    }

    pub fn bottom_bar_text(&self) -> &str {
        if matches!(
            self.hovered_target,
            Some(HoverTarget::SourcePill) | Some(HoverTarget::AccountBadge)
        ) {
            if let Some(hint) = self.hover_hint() {
                return hint;
            }
        }
        if !self.status_message.is_empty() {
            &self.status_message
        } else if let Some(hint) = self.hover_hint() {
            hint
        } else {
            self.context_hint()
        }
    }

    pub fn responsive_tier(total_w: u16, total_h: u16) -> ResponsiveTier {
        if total_w < 40 || total_h < 12 {
            ResponsiveTier::Tiny
        } else if total_w >= 118 && total_h >= 24 {
            ResponsiveTier::Wide
        } else if total_w >= 80 && total_h >= 18 {
            ResponsiveTier::Medium
        } else {
            ResponsiveTier::Narrow
        }
    }

    pub fn open_sidebar_drawer(&mut self) {
        self.sidebar_drawer_open = true;
        self.focused_pane = FocusedPane::Sidebar;
    }

    pub fn close_sidebar_drawer(&mut self) {
        self.sidebar_drawer_open = false;
        if self.focused_pane == FocusedPane::Sidebar {
            self.focused_pane = FocusedPane::Main;
        }
    }

    pub fn toggle_lyrics(&mut self) {
        self.show_lyrics = !self.show_lyrics;
    }

    pub fn open_search(&mut self) {
        self.show_search = true;
        if !self.search_results.is_empty() && !self.search_query_dirty {
            self.search_focus = SearchFocus::Results;
        } else {
            self.search_focus = SearchFocus::Input;
        }
    }

    pub fn search_mode_label(&self) -> &'static str {
        if self.search_focus == SearchFocus::Input || self.search_query_dirty {
            "[输入中]"
        } else {
            "[浏览中]"
        }
    }

    /// Keeps `current_offset` strictly unchanged whenever `selected` is already visible
    /// inside `[current_offset, current_offset + visible_rows)`. Only scrolls minimally
    /// when `selected` moves above or below the viewport.
    pub fn keep_scroll_offset(
        current_offset: usize,
        selected: usize,
        total: usize,
        visible_rows: usize,
    ) -> usize {
        if total == 0 || visible_rows == 0 {
            return 0;
        }
        let max_offset = total.saturating_sub(visible_rows);
        let mut off = current_offset.min(max_offset);
        if selected < off {
            off = selected;
        } else if selected >= off + visible_rows {
            off = selected + 1 - visible_rows;
        }
        off.min(max_offset)
    }

    /// Maps a mouse click row inside a bordered list `Rect` using the exact rendered scroll offset.
    pub fn list_click_index_with_offset(
        rect: Rect,
        row: u16,
        rendered_offset: usize,
        total: usize,
    ) -> Option<usize> {
        if total == 0 || rect.height <= 2 {
            return None;
        }
        let inner_y = rect.y + 1;
        let inner_h = rect.height - 2;
        if row < inner_y || row >= inner_y + inner_h {
            return None;
        }
        let idx = rendered_offset + (row - inner_y) as usize;
        (idx < total).then_some(idx)
    }

    /// Computes seek target timestamp (ms) from a left-click inside the progress bar gauge rect.
    /// Computes target volume (0.0..=1.0) from a left-click inside the 6-cell volume bar rect.
    #[cfg(test)]
    pub fn volume_click_target(bar: Rect, col: u16, row: u16) -> Option<f32> {
        if !Self::hit_rect(bar, col, row) {
            return None;
        }
        let denom = bar.width.saturating_sub(1).max(1) as f32;
        Some(((col - bar.x) as f32 / denom).clamp(0.0, 1.0))
    }

    /// Toggles mute/unmute while remembering the previous non-zero volume.
    pub fn progress_ratio_clamped(bar: Rect, col: u16, duration_ms: u64) -> Option<u64> {
        if bar.width == 0 || duration_ms == 0 {
            return None;
        }
        let max_x = bar.x.saturating_add(bar.width.saturating_sub(1));
        let clamped_col = col.clamp(bar.x, max_x);
        let denom = bar.width.saturating_sub(1).max(1) as f64;
        let ratio = ((clamped_col.saturating_sub(bar.x)) as f64 / denom).clamp(0.0, 1.0);
        Some((ratio * duration_ms as f64).round() as u64)
    }

    pub fn volume_ratio_clamped(bar: Rect, col: u16) -> Option<f32> {
        if bar.width == 0 {
            return None;
        }
        let max_x = bar.x.saturating_add(bar.width.saturating_sub(1));
        let clamped_col = col.clamp(bar.x, max_x);
        let denom = bar.width.saturating_sub(1).max(1) as f64;
        Some(((clamped_col.saturating_sub(bar.x)) as f64 / denom).clamp(0.0, 1.0) as f32)
    }

    pub fn start_progress_drag(&mut self, bar: Rect, col: u16, row: u16, duration_ms: u64) -> bool {
        if !Self::hit_rect(bar, col, row) {
            return false;
        }
        if let Some(ms) = Self::progress_ratio_clamped(bar, col, duration_ms) {
            self.dragging_progress = Some(ms);
            return true;
        }
        false
    }

    pub fn update_progress_drag(&mut self, bar: Rect, col: u16, duration_ms: u64) -> bool {
        if self.dragging_progress.is_none() {
            return false;
        }
        if let Some(ms) = Self::progress_ratio_clamped(bar, col, duration_ms) {
            self.dragging_progress = Some(ms);
            return true;
        }
        false
    }

    pub fn commit_progress_drag(&mut self, bar: Rect, col: u16, duration_ms: u64) -> Option<u64> {
        self.dragging_progress.take()?;
        Self::progress_ratio_clamped(bar, col, duration_ms)
    }

    pub fn start_volume_drag(&mut self, bar: Rect, col: u16, row: u16) -> bool {
        if !Self::hit_rect(bar, col, row) {
            return false;
        }
        if let Some(v) = Self::volume_ratio_clamped(bar, col) {
            self.dragging_volume = Some(v);
            return true;
        }
        false
    }

    pub fn update_volume_drag(&mut self, bar: Rect, col: u16) -> bool {
        if self.dragging_volume.is_none() {
            return false;
        }
        if let Some(v) = Self::volume_ratio_clamped(bar, col) {
            self.dragging_volume = Some(v);
            return true;
        }
        false
    }

    pub fn commit_volume_drag(&mut self, bar: Rect, col: u16) -> Option<f32> {
        self.dragging_volume.take()?;
        Self::volume_ratio_clamped(bar, col)
    }

    /// Resolves mouse hover target from live `LayoutAreas`; clears to `None` when outside all targets.
    pub fn resolve_hover(areas: &LayoutAreas, col: u16, row: u16) -> Option<HoverTarget> {
        if Self::hit_rect(areas.source_box, col, row) {
            return Some(HoverTarget::SourcePill);
        }
        for (i, rect) in areas.top_nav_tabs.iter().enumerate() {
            if Self::hit_rect(*rect, col, row) {
                return Some(HoverTarget::NavTab(i));
            }
        }
        if Self::hit_rect(areas.account_badge_area, col, row) {
            return Some(HoverTarget::AccountBadge);
        }
        if Self::hit_rect(areas.prev_btn_area, col, row) {
            return Some(HoverTarget::PrevBtn);
        }
        if Self::hit_rect(areas.play_pause_btn_area, col, row) {
            return Some(HoverTarget::PlayPauseBtn);
        }
        if Self::hit_rect(areas.next_btn_area, col, row) {
            return Some(HoverTarget::NextBtn);
        }
        if Self::hit_rect(areas.progress_bar, col, row) {
            return Some(HoverTarget::ProgressBar);
        }
        if Self::hit_rect(areas.quality_area, col, row) {
            return Some(HoverTarget::Quality);
        }
        if Self::hit_rect(areas.volume_icon_area, col, row) {
            return Some(HoverTarget::VolumeIcon);
        }
        if Self::hit_rect(areas.volume_bar_area, col, row) {
            return Some(HoverTarget::VolumeBar);
        }
        if Self::hit_rect(areas.playback_mode_area, col, row) {
            return Some(HoverTarget::PlaybackMode);
        }
        if Self::hit_rect(areas.queue_btn_area, col, row) {
            return Some(HoverTarget::QueueBtn);
        }
        if Self::hit_rect(areas.fullscreen_btn_area, col, row) {
            return Some(HoverTarget::FullscreenBtn);
        }
        if Self::hit_rect(areas.sidebar, col, row) {
            let inner = Rect::new(
                areas.sidebar.x.saturating_add(1),
                areas.sidebar.y.saturating_add(1),
                areas.sidebar.width.saturating_sub(2),
                areas.sidebar.height.saturating_sub(2),
            );
            if Self::hit_rect(inner, col, row) {
                if let Some(hdr_idx) = areas.sidebar_sticky_header_idx {
                    if row == inner.y {
                        return Some(HoverTarget::SidebarStickyHeader(hdr_idx));
                    }
                    return Some(HoverTarget::SidebarRow(
                        areas.sidebar_offset + row.saturating_sub(inner.y.saturating_add(1)) as usize,
                    ));
                }
                return Some(HoverTarget::SidebarRow(
                    areas.sidebar_offset + row.saturating_sub(inner.y) as usize,
                ));
            }
        }
        if Self::hit_rect(areas.main, col, row) {
            // Skip border (y) and column header row (y + 1)
            let inner_y = areas.main.y.saturating_add(2);
            let inner_h = areas.main.height.saturating_sub(3);
            let inner = Rect::new(
                areas.main.x.saturating_add(1),
                inner_y,
                areas.main.width.saturating_sub(2),
                inner_h,
            );
            if Self::hit_rect(inner, col, row) {
                return Some(HoverTarget::MainRow(
                    areas.main_offset + row.saturating_sub(inner_y) as usize,
                ));
            }
        }
        if Self::hit_rect(areas.lyrics, col, row) {
            let inner = Rect::new(
                areas.lyrics.x.saturating_add(1),
                areas.lyrics.y.saturating_add(1),
                areas.lyrics.width.saturating_sub(2),
                areas.lyrics.height.saturating_sub(2),
            );
            if Self::hit_rect(inner, col, row) {
                let rel = row.saturating_sub(inner.y) as usize;
                if areas.lyric_row_targets.get(rel).copied().flatten().is_some() {
                    return Some(HoverTarget::LyricRow(rel));
                }
            }
        }
        None
    }

    /// Returns true whenever any modal or overlay is active (blocks all background mouse events).
    pub fn has_modal_open(&self) -> bool {
        self.show_source_modal
            || self.show_quality_modal
            || self.show_cache_modal
            || self.show_search
            || self.show_queue_modal
            || self.show_help
            || self.qr_modal.is_some()
            || self.playlist_modal.is_some()
    }

    pub fn update_hover(&mut self, areas: &LayoutAreas, col: u16, row: u16) -> Option<HoverTarget> {
        if self.has_modal_open() {
            self.hovered_target = if self.show_source_modal {
                areas
                    .source_modal_rows
                    .iter()
                    .position(|r| Self::hit_rect(*r, col, row))
                    .map(HoverTarget::ModalRow)
            } else if self.show_quality_modal {
                areas
                    .quality_modal_rows
                    .iter()
                    .position(|r| Self::hit_rect(*r, col, row))
                    .map(HoverTarget::ModalRow)
            } else if self.show_cache_modal {
                areas
                    .cache_modal_actions
                    .iter()
                    .position(|r| Self::hit_rect(*r, col, row))
                    .map(HoverTarget::CacheAction)
            } else if self.show_queue_modal {
                let inner = Rect::new(
                    areas.queue_list.x.saturating_add(1),
                    areas.queue_list.y.saturating_add(1),
                    areas.queue_list.width.saturating_sub(2),
                    areas.queue_list.height.saturating_sub(2),
                );
                if Self::hit_rect(inner, col, row) {
                    let vis_len = self.visible_queue_indices().len();
                    let idx = areas.queue_offset + row.saturating_sub(inner.y) as usize;
                    if idx < vis_len {
                        Some(HoverTarget::ModalRow(idx))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else if self.show_search {
                let inner = Rect::new(
                    areas.search_results.x.saturating_add(1),
                    areas.search_results.y.saturating_add(1),
                    areas.search_results.width.saturating_sub(2),
                    areas.search_results.height.saturating_sub(2),
                );
                if Self::hit_rect(inner, col, row) {
                    let idx = areas.search_offset + row.saturating_sub(inner.y) as usize;
                    if idx < self.search_results.len() {
                        Some(HoverTarget::ModalRow(idx))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };
            return self.hovered_target;
        }
        self.hovered_target = Self::resolve_hover(areas, col, row);
        self.hovered_target
    }

    #[cfg(test)]
    pub fn main_tracks_is_mixed(&self) -> bool {
        let mut first: Option<ProviderId> = None;
        for t in &self.main_tracks {
            match first {
                None => first = Some(t.provider),
                Some(p) if p != t.provider => return true,
                _ => {}
            }
        }
        false
    }

    pub fn compact_page_label(selected: usize, total: usize, page_size: usize) -> String {
        if total == 0 {
            return "0/0".to_string();
        }
        let ps = page_size.max(1);
        let pages = (total + ps - 1) / ps;
        let cur = (selected.min(total - 1) / ps) + 1;
        format!("{}/{}", cur, pages)
    }

    pub fn toggle_mute_volume(&mut self, current_volume: f32) -> f32 {
        if current_volume > 0.005 {
            self.last_nonzero_volume = current_volume.clamp(0.05, 1.0);
            self.set_status("已静音");
            0.0
        } else {
            let restored = self.last_nonzero_volume.clamp(0.05, 1.0);
            self.set_status(format!("音量: {}%", (restored * 100.0).round() as u32));
            restored
        }
    }

    #[cfg(test)]
    pub fn progress_click_target_ms(
        bar: Rect,
        col: u16,
        row: u16,
        duration_ms: u64,
    ) -> Option<u64> {
        if duration_ms == 0 || !Self::hit_rect(bar, col, row) {
            return None;
        }
        let denom = bar.width.saturating_sub(1).max(1) as f64;
        let ratio = ((col - bar.x) as f64 / denom).clamp(0.0, 1.0);
        Some((ratio * duration_ms as f64).round() as u64)
    }

    /// Maps a click inside the bordered lyrics panel to its exact rendered lyric `timestamp_ms`.
    pub fn lyric_click_timestamp_ms(
        lyrics_rect: Rect,
        targets: &[Option<u64>; 64],
        col: u16,
        row: u16,
    ) -> Option<u64> {
        if !Self::hit_rect(lyrics_rect, col, row) || lyrics_rect.height <= 2 {
            return None;
        }
        let inner_y = lyrics_rect.y + 1;
        let inner_h = lyrics_rect.height - 2;
        if row < inner_y || row >= inner_y + inner_h {
            return None;
        }
        let rel = (row - inner_y) as usize;
        targets.get(rel).copied().flatten()
    }

    pub fn hit_rect(rect: Rect, col: u16, row: u16) -> bool {
        rect.width > 0
            && rect.height > 0
            && col >= rect.x
            && col < rect.x + rect.width
            && row >= rect.y
            && row < rect.y + rect.height
    }

    /// Maps a mouse row inside a bordered list `Rect` to an item index, accounting for
    /// ratatui's viewport scroll offset for `selected`.
    #[cfg(test)]
    pub fn list_click_index(rect: Rect, row: u16, selected: usize, total: usize) -> Option<usize> {
        if total == 0 || rect.height <= 2 {
            return None;
        }
        let inner_y = rect.y + 1;
        let inner_h = (rect.height - 2) as usize;
        if row < inner_y || row >= inner_y + (inner_h as u16) {
            return None;
        }
        let scroll_top = if selected >= inner_h {
            selected + 1 - inner_h
        } else {
            0
        };
        let idx = scroll_top + (row - inner_y) as usize;
        (idx < total).then_some(idx)
    }

    pub fn edit_search_push(&mut self, c: char) {
        self.search_input.push(c);
        self.search_query_dirty = true;
        self.search_focus = SearchFocus::Input;
    }

    pub fn edit_search_pop(&mut self) {
        self.search_input.pop();
        self.search_query_dirty = true;
        self.search_focus = SearchFocus::Input;
    }

    pub fn search_enter_should_query(&self) -> bool {
        self.search_query_dirty
            || self.search_focus == SearchFocus::Input
            || self.search_results.is_empty()
            || self.search_loading
    }

    pub fn page_label(selected: usize, total: usize, visible_rows: usize) -> String {
        if total == 0 {
            return "0项".to_string();
        }
        let per_page = visible_rows.max(1);
        let cur_page = selected / per_page + 1;
        let total_pages = total.div_ceil(per_page);
        format!("{}/{}页 · 共{}项", cur_page, total_pages, total)
    }

    pub fn page_down_index(selected: usize, total: usize, visible_rows: usize) -> usize {
        if total == 0 {
            return 0;
        }
        selected.saturating_add(visible_rows.max(1)).min(total - 1)
    }

    pub fn page_up_index(selected: usize, visible_rows: usize) -> usize {
        selected.saturating_sub(visible_rows.max(1))
    }

    /// True viewport page-down: moves `scroll_offset` forward by one visible page
    /// and places `selected` at the first row of the new viewport (clamped to `max_offset`).
    pub fn page_down_viewport(
        scroll_offset: usize,
        total: usize,
        visible_rows: usize,
    ) -> (usize, usize) {
        if total == 0 {
            return (0, 0);
        }
        let page = visible_rows.max(1);
        let max_offset = total.saturating_sub(page);
        let next_start = scroll_offset.saturating_add(page).min(max_offset);
        (next_start, next_start)
    }

    /// True viewport page-up: moves `scroll_offset` backward by one visible page
    /// and places `selected` at the top row of the new viewport.
    pub fn page_up_viewport(
        scroll_offset: usize,
        visible_rows: usize,
    ) -> (usize, usize) {
        let page = visible_rows.max(1);
        let prev_start = scroll_offset.saturating_sub(page);
        (prev_start, prev_start)
    }

    pub fn wrap_next(selected: usize, len: usize) -> usize {
        if len == 0 {
            0
        } else {
            (selected + 1) % len
        }
    }

    pub fn wrap_prev(selected: usize, len: usize) -> usize {
        if len == 0 {
            0
        } else if selected == 0 {
            len - 1
        } else {
            selected - 1
        }
    }

    pub fn jump_next(selected: usize, len: usize, step: usize) -> usize {
        if len == 0 {
            0
        } else {
            (selected + (step % len)) % len
        }
    }

    pub fn jump_prev(selected: usize, len: usize, step: usize) -> usize {
        if len == 0 {
            0
        } else {
            (selected + len - (step % len)) % len
        }
    }

    pub fn format_row_number(num_1based: usize, max_num: usize) -> String {
        let w = max_num.max(1).to_string().len();
        format!("{:>width$} ", num_1based, width = w)
    }

    /// Context-aware `#` toggle: flips line numbers ONLY for the currently focused list.
    pub fn toggle_focused_line_numbers(&mut self) -> bool {
        if self.show_queue_modal {
            self.show_nums_queue = !self.show_nums_queue;
            let state = if self.show_nums_queue { "开启" } else { "关闭" };
            self.set_status(format!("播放队列行号: {}", state));
            true
        } else if self.show_search {
            self.show_nums_search = !self.show_nums_search;
            let state = if self.show_nums_search { "开启" } else { "关闭" };
            self.set_status(format!("搜索结果行号: {}", state));
            true
        } else if self.focused_pane == FocusedPane::Sidebar {
            self.show_nums_sidebar = !self.show_nums_sidebar;
            let state = if self.show_nums_sidebar { "开启" } else { "关闭" };
            self.set_status(format!("侧边栏行号: {}", state));
            true
        } else if self.focused_pane == FocusedPane::Main {
            self.show_nums_main = !self.show_nums_main;
            let state = if self.show_nums_main { "开启" } else { "关闭" };
            self.set_status(format!("主列表行号: {}", state));
            true
        } else {
            false
        }
    }

    pub fn effective_search_page_size(&self) -> usize {
        self.search_visible_rows.clamp(10, 50)
    }

    pub fn open_jump_prompt(&mut self) {
        self.jump_active = true;
        self.jump_input.clear();
        self.pending_g = false;
    }

    pub fn cancel_jump_prompt(&mut self) {
        self.jump_active = false;
        self.jump_input.clear();
    }

    pub fn jump_bar_text(&self) -> String {
        format!(": {}_  (Enter 跳转 · Esc 取消)", self.jump_input)
    }

    pub fn parse_jump_index(input: &str, len: usize) -> Option<usize> {
        let n = input.trim().parse::<usize>().ok()?;
        if n == 0 || len == 0 {
            return None;
        }
        Some((n - 1).min(len - 1))
    }

    /// Executes `:N` jump on the active list (`Queue`, `Search`, `Sidebar`, or `Main`).
    /// Returns `Some(PageRequest)` when Search needs to load a remote page for global `#N`.
    pub fn apply_jump_prompt(&mut self) -> Option<PageRequest> {
        let raw = self.jump_input.trim().to_string();
        self.jump_active = false;
        self.jump_input.clear();
        let Ok(n) = raw.parse::<usize>() else {
            return None;
        };
        if n == 0 {
            return None;
        }
        if self.show_queue_modal {
            if let Some(idx) = Self::parse_jump_index(&raw, self.queue.len()) {
                self.queue_cursor = idx;
                self.set_status(format!("已跳转至队列第 {} 项", idx + 1));
            }
            return None;
        }
        if self.show_search {
            let limit = self.search_page.limit.max(1);
            let target_zero = n - 1;
            let total = self.search_total.unwrap_or(self.search_page.offset + self.search_results.len());
            if total == 0 {
                return None;
            }
            let clamped = target_zero.min(total - 1);
            let page_offset = (clamped / limit) * limit;
            let in_page = clamped % limit;
            if page_offset == self.search_page.offset {
                if !self.search_results.is_empty() {
                    self.selected_search = in_page.min(self.search_results.len() - 1);
                    self.search_focus = SearchFocus::Results;
                    self.set_status(format!("已跳转至搜索第 {} 项", self.search_page.offset + self.selected_search + 1));
                }
                return None;
            }
            self.pending_search_select_last = false;
            self.pending_search_jump_in_page = Some(in_page);
            let req = PageRequest::new(page_offset, limit);
            self.search_page = req;
            self.search_loading = true;
            self.set_status(format!("正在跳转至搜索第 {} 项…", clamped + 1));
            return Some(req);
        }
        if self.focused_pane == FocusedPane::Sidebar {
            let len = self.visible_sidebar_indices().len();
            if let Some(idx) = Self::parse_jump_index(&raw, len) {
                self.selected_sidebar = idx;
                self.set_status(format!("已跳转至侧边栏第 {} 项", idx + 1));
            }
        } else if self.showing_albums {
            let len = self.visible_main_album_indices().len();
            if let Some(idx) = Self::parse_jump_index(&raw, len) {
                self.selected_album = idx;
                self.set_status(format!("已跳转至专辑第 {} 项", idx + 1));
            }
        } else {
            let len = self.visible_main_track_indices().len();
            if let Some(idx) = Self::parse_jump_index(&raw, len) {
                self.selected_track = idx;
                self.set_status(format!("已跳转至第 {} 首", idx + 1));
            }
        }
        None
    }

    pub fn jump_to_first(&mut self) {
        self.pending_g = false;
        if self.show_queue_modal {
            self.queue_cursor = 0;
        } else if self.show_search {
            self.selected_search = 0;
            self.search_scroll_offset = 0;
        } else if self.focused_pane == FocusedPane::Sidebar {
            self.selected_sidebar = 0;
            self.sidebar_scroll_offset = 0;
        } else if self.showing_albums {
            self.selected_album = 0;
        } else {
            self.selected_track = 0;
            self.main_scroll_offset = 0;
        }
    }

    pub fn jump_to_last(&mut self) {
        self.pending_g = false;
        if self.show_queue_modal {
            self.queue_cursor = self.queue.len().saturating_sub(1);
        } else if self.show_search {
            self.selected_search = self.search_results.len().saturating_sub(1);
        } else if self.focused_pane == FocusedPane::Sidebar {
            self.selected_sidebar = self.visible_sidebar_indices().len().saturating_sub(1);
        } else if self.showing_albums {
            self.selected_album = self.visible_main_album_indices().len().saturating_sub(1);
        } else {
            self.selected_track = self.visible_main_track_indices().len().saturating_sub(1);
        }
    }

    /// Continuous cross-page step down for Search results.
    pub fn search_step_down(&mut self) -> Option<PageRequest> {
        if self.search_results.is_empty() {
            return None;
        }
        if self.selected_search + 1 < self.search_results.len() {
            self.selected_search += 1;
            return None;
        }
        if self.search_has_more {
            self.pending_search_select_last = false;
            self.pending_search_jump_in_page = None;
            let next = self.search_page.next_page();
            self.search_page = next;
            self.search_loading = true;
            return Some(next);
        }
        if self.search_page.offset > 0 {
            self.pending_search_select_last = false;
            self.pending_search_jump_in_page = None;
            let first = PageRequest::first_page(self.search_page.limit.max(1));
            self.search_page = first;
            self.search_loading = true;
            return Some(first);
        }
        self.selected_search = 0;
        None
    }

    /// Continuous cross-page step up for Search results.
    pub fn search_step_up(&mut self) -> Option<PageRequest> {
        if self.search_results.is_empty() {
            return None;
        }
        if self.selected_search > 0 {
            self.selected_search -= 1;
            return None;
        }
        if self.search_page.offset > 0 {
            self.pending_search_select_last = true;
            self.pending_search_jump_in_page = None;
            let prev = self.search_page.prev_page();
            self.search_page = prev;
            self.search_loading = true;
            return Some(prev);
        }
        self.selected_search = self.search_results.len().saturating_sub(1);
        None
    }

    pub fn open_list_filter(&mut self) {
        let target = if self.focused_pane == FocusedPane::Sidebar {
            FocusedPane::Sidebar
        } else {
            self.focused_pane = FocusedPane::Main;
            FocusedPane::Main
        };
        if self.list_filter_target != target {
            self.list_filter_query.clear();
            self.list_filter_target = target;
        }
        self.list_filter_active = true;
    }

    pub fn commit_list_filter(&mut self) {
        self.list_filter_active = false;
    }

    pub fn clear_list_filter(&mut self) {
        let target = self.list_filter_target;
        self.list_filter_active = false;
        self.list_filter_query.clear();
        if target == FocusedPane::Sidebar {
            self.selected_sidebar = 0;
            self.sidebar_scroll_offset = 0;
            self.marked_sidebar.clear();
        } else {
            self.selected_track = 0;
            self.main_scroll_offset = 0;
            self.selected_album = 0;
            self.marked_tracks.clear();
        }
    }

    pub fn clear_list_filter_if_target(&mut self, target: FocusedPane) {
        if self.list_filter_target == target && (!self.list_filter_query.is_empty() || self.list_filter_active) {
            self.clear_list_filter();
        }
    }

    pub fn filter_push_char(&mut self, c: char) {
        self.list_filter_query.push(c);
        if self.list_filter_target == FocusedPane::Sidebar {
            self.selected_sidebar = 0;
            self.sidebar_scroll_offset = 0;
            self.marked_sidebar.clear();
        } else {
            self.selected_track = 0;
            self.main_scroll_offset = 0;
            self.selected_album = 0;
            self.marked_tracks.clear();
        }
    }

    pub fn filter_pop_char(&mut self) {
        self.list_filter_query.pop();
        if self.list_filter_target == FocusedPane::Sidebar {
            self.selected_sidebar = 0;
            self.sidebar_scroll_offset = 0;
            self.marked_sidebar.clear();
        } else {
            self.selected_track = 0;
            self.main_scroll_offset = 0;
            self.selected_album = 0;
            self.marked_tracks.clear();
        }
    }

    pub fn is_filter_applied_to(&self, target: FocusedPane) -> bool {
        !self.list_filter_query.trim().is_empty() && self.list_filter_target == target
    }

    pub fn visible_main_track_indices(&self) -> Vec<usize> {
        if !self.is_filter_applied_to(FocusedPane::Main) {
            return (0..self.main_tracks.len()).collect();
        }
        sonata_core::with_query_matcher(&self.list_filter_query, |m| {
            self.main_tracks
                .iter()
                .enumerate()
                .filter_map(|(i, t)| {
                    let hit = m.is_match(&t.title)
                        || m.is_match(&t.artist_display())
                        || m.is_match(&t.album);
                    hit.then_some(i)
                })
                .collect()
        })
    }

    pub fn visible_main_album_indices(&self) -> Vec<usize> {
        if !self.is_filter_applied_to(FocusedPane::Main) {
            return (0..self.drill_albums.len()).collect();
        }
        sonata_core::with_query_matcher(&self.list_filter_query, |m| {
            self.drill_albums
                .iter()
                .enumerate()
                .filter_map(|(i, a)| {
                    let hit = m.is_match(&a.name) || m.is_match(&a.artist);
                    hit.then_some(i)
                })
                .collect()
        })
    }

    pub fn visible_sidebar_indices(&self) -> Vec<usize> {
        self.sidebar_indices_for(&self.sidebar_entries())
    }

    pub fn sidebar_indices_for(&self, entries: &[SidebarEntry<'_>]) -> Vec<usize> {
        if !self.is_filter_applied_to(FocusedPane::Sidebar) {
            return (0..entries.len()).collect();
        }
        sonata_core::with_query_matcher(&self.list_filter_query, |m| {
            entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| {
                    let name = match e {
                        SidebarEntry::GroupHeader { title, .. } => *title,
                        SidebarEntry::LeafAction { title, .. } => *title,
                        SidebarEntry::ChildPlaylist { playlist, .. } => playlist.name.as_str(),
                        SidebarEntry::GroupHint { text, .. } => *text,
                        SidebarEntry::Bookmarked(p) => p.name.as_str(),
                        SidebarEntry::Local(p) => p.name.as_str(),
                    };
                    m.is_match(name).then_some(i)
                })
                .collect()
        })
    }

    pub fn real_main_track_index(&self, vis_idx: usize) -> Option<usize> {
        self.visible_main_track_indices().get(vis_idx).copied()
    }

    pub fn real_main_album_index(&self, vis_idx: usize) -> Option<usize> {
        self.visible_main_album_indices().get(vis_idx).copied()
    }

    pub fn real_sidebar_index(&self, vis_idx: usize) -> Option<usize> {
        self.visible_sidebar_indices().get(vis_idx).copied()
    }

    pub fn list_filter_count(&self) -> usize {
        if self.list_filter_target == FocusedPane::Sidebar {
            self.visible_sidebar_indices().len()
        } else if self.showing_albums {
            self.visible_main_album_indices().len()
        } else {
            self.visible_main_track_indices().len()
        }
    }

    pub fn list_filter_bar_text(&self) -> String {
        let count = self.list_filter_count();
        if self.list_filter_active {
            format!(
                "/ {}_ · 共 {} 项 · Enter 浏览/确认 · Esc 清除",
                self.list_filter_query, count
            )
        } else {
            format!(
                "筛选: {} · 共 {} 项 · / 编辑 · Esc 清除",
                self.list_filter_query, count
            )
        }
    }

    pub fn close_search(&mut self) {
        self.show_search = false;
    }

    pub fn focus_sidebar(&mut self) {
        self.focused_pane = FocusedPane::Sidebar;
    }

    pub fn set_sidebar_mode(&mut self, mode: SidebarMode) -> SidebarMode {
        self.sidebar_mode = mode;
        self.clear_list_filter_if_target(FocusedPane::Sidebar);
        self.selected_sidebar = 0;
        self.sidebar_scroll_offset = 0;
        self.marked_sidebar.clear();
        self.set_status(format!("已切换侧边栏页签：{}", self.sidebar_mode.label()));
        self.sidebar_mode
    }

    pub fn sidebar_tab_at(tabs: &[Rect; 3], col: u16, row: u16) -> Option<SidebarMode> {
        let modes = [SidebarMode::Discover, SidebarMode::Local, SidebarMode::Library];
        for (i, &r) in tabs.iter().enumerate() {
            if Self::hit_rect(r, col, row) {
                return Some(modes[i]);
            }
        }
        None
    }

    pub fn cycle_sidebar_mode(&mut self) -> SidebarMode {
        self.sidebar_mode = self.sidebar_mode.next();
        self.clear_list_filter_if_target(FocusedPane::Sidebar);
        self.selected_sidebar = 0;
        self.sidebar_scroll_offset = 0;
        self.marked_sidebar.clear();
        self.set_status(format!("已切换侧边栏页签：{}", self.sidebar_mode.label()));
        self.sidebar_mode
    }

    /// Global playback seek delta (in ms), consistent across all 4 focused panes.
    pub fn seek_delta_ms(shift: bool, forward: bool) -> i64 {
        let mag = if shift { 20_000 } else { 5_000 };
        if forward { mag } else { -mag }
    }

    pub fn focus_main(&mut self) {
        self.focused_pane = FocusedPane::Main;
    }

    #[cfg(test)]
    pub fn focus_lyrics(&mut self) {
        if !self.show_lyrics {
            self.show_lyrics = true;
        }
        self.focused_pane = FocusedPane::Lyrics;
    }

    #[cfg(test)]
    pub fn focus_spectrum(&mut self) {
        if self.visualizer_mode == VisualizerMode::Off {
            self.visualizer_mode = VisualizerMode::Bars;
        }
        self.focused_pane = FocusedPane::Spectrum;
    }

    pub fn focus_next_pane(&mut self) {
        self.focused_pane = match self.focused_pane {
            FocusedPane::Sidebar => FocusedPane::Main,
            _ => FocusedPane::Sidebar,
        };
    }

    #[cfg(test)]
    pub fn toggle_focus(&mut self) {
        self.focus_next_pane();
    }

    pub fn toggle_fullscreen(&mut self) {
        self.fullscreen_now_playing = !self.fullscreen_now_playing;
        self.hovered_target = None;
    }

    pub fn exit_fullscreen(&mut self) {
        if self.fullscreen_now_playing {
            self.fullscreen_now_playing = false;
            self.hovered_target = None;
        }
    }

    pub fn resize_fullscreen_split(&mut self, delta: i16) {
        let next = (self.fullscreen_viz_ratio as i16 + delta).clamp(30, 78);
        self.fullscreen_viz_ratio = next as u16;
    }

    pub fn open_queue_modal(&mut self) {
        if let Some(np) = &self.now_playing {
            if let Some(pos) = self
                .queue
                .iter()
                .position(|t| t.provider == np.provider && t.id == np.id)
            {
                self.queue_index = Some(pos);
            }
        }
        self.queue_cursor = if self.queue.is_empty() {
            0
        } else {
            self.queue_index.unwrap_or(0).min(self.queue.len() - 1)
        };
        self.show_queue_modal = true;
    }

    pub fn close_queue_modal(&mut self) {
        self.show_queue_modal = false;
        self.queue_filter_active = false;
        self.queue_filter_query.clear();
    }

    pub fn open_queue_filter(&mut self) {
        self.queue_filter_active = true;
        self.queue_cursor = 0;
    }

    pub fn clear_queue_filter(&mut self) {
        self.queue_filter_active = false;
        self.queue_filter_query.clear();
        self.queue_cursor = self.queue_index.unwrap_or(0);
    }

    pub fn commit_queue_filter(&mut self) {
        self.queue_filter_active = false;
    }

    pub fn queue_filter_push_char(&mut self, c: char) {
        self.queue_filter_query.push(c);
        self.queue_cursor = 0;
    }

    pub fn queue_filter_pop_char(&mut self) {
        self.queue_filter_query.pop();
        self.queue_cursor = 0;
    }

    pub fn visible_queue_indices(&self) -> Vec<usize> {
        if self.queue_filter_query.trim().is_empty() {
            return (0..self.queue.len()).collect();
        }
        sonata_core::with_query_matcher(&self.queue_filter_query, |m| {
            self.queue
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    m.is_match(&t.title)
                        || m.is_match(&t.artist_display())
                        || m.is_match(&t.album)
                })
                .map(|(i, _)| i)
                .collect()
        })
    }

    pub fn selected_queue_real_index(&self) -> Option<usize> {
        let vis = self.visible_queue_indices();
        vis.get(self.queue_cursor).copied()
    }

    pub fn queue_filter_bar_text(&self) -> String {
        let count = self.visible_queue_indices().len();
        if self.queue_filter_active {
            format!(
                "/ {}_ · 共 {} 项 · Enter 浏览/确认 · Esc 清除",
                self.queue_filter_query, count
            )
        } else {
            format!(
                "筛选: {} · 共 {} 项 · / 编辑 · Esc 清除",
                self.queue_filter_query, count
            )
        }
    }

    pub fn remove_filtered_queue_at_cursor(&mut self) {
        let Some(real_idx) = self.selected_queue_real_index() else {
            return;
        };
        if real_idx >= self.queue.len() {
            return;
        }
        self.queue.remove(real_idx);
        self.adjust_play_history_after_remove(real_idx);
        if let Some(cur) = self.queue_index {
            if cur == real_idx {
                self.queue_index = if self.queue.is_empty() {
                    None
                } else {
                    Some(cur.min(self.queue.len() - 1))
                };
            } else if cur > real_idx {
                self.queue_index = Some(cur - 1);
            }
        }
        self.marked_queue.clear();
        let new_vis_len = self.visible_queue_indices().len();
        if new_vis_len == 0 {
            self.queue_cursor = 0;
        } else {
            self.queue_cursor = self.queue_cursor.min(new_vis_len - 1);
        }
        self.status_message = "已从播放队列移除曲目".into();
    }

    #[cfg(test)]
    pub fn remove_queue_at_cursor(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let idx = self.queue_cursor.min(self.queue.len() - 1);
        self.queue.remove(idx);
        self.adjust_play_history_after_remove(idx);
        if let Some(cur) = self.queue_index {
            if self.queue.is_empty() {
                self.queue_index = None;
            } else if idx < cur {
                self.queue_index = Some(cur - 1);
            } else if idx == cur {
                self.queue_index = Some(cur.min(self.queue.len() - 1));
            }
        }
        if self.queue_cursor >= self.queue.len() && !self.queue.is_empty() {
            self.queue_cursor = self.queue.len() - 1;
        }
        self.status_message = "已从播放队列移除曲目".into();
    }

    pub fn open_cache_modal(&mut self, stats: CacheStats) {
        self.cache_stats = Some(stats);
        self.show_cache_modal = true;
    }

    pub fn close_cache_modal(&mut self) {
        self.show_cache_modal = false;
    }

    pub fn toggle_help(&mut self) {
        self.show_help = !self.show_help;
        if self.show_help {
            self.help_scroll = 0;
        }
    }

    pub fn open_source_modal(&mut self) {
        self.source_cursor = TOP_PROVIDERS
            .iter()
            .position(|&p| p == self.provider_filter)
            .unwrap_or(0);
        self.show_source_modal = true;
    }

    pub fn close_source_modal(&mut self) {
        self.show_source_modal = false;
    }

    pub fn apply_selected_source(&mut self) -> ProviderFilter {
        let next = TOP_PROVIDERS[self.source_cursor.min(TOP_PROVIDERS.len() - 1)];
        self.show_source_modal = false;
        if next != self.provider_filter {
            self.provider_filter = next;
            self.clear_list_filter_if_target(FocusedPane::Sidebar);
            self.charts.clear();
            self.recommended_playlists.clear();
            self.library_playlists.clear();
            self.recommended_loaded = false;
            self.library_loaded = false;
            self.expanded_groups.clear();
            self.selected_sidebar = 0;
            self.sidebar_scroll_offset = 0;
            self.marked_sidebar.clear();
            if self.show_search {
                self.search_page = PageRequest::first_page(self.effective_search_page_size());
                self.selected_search = 0;
                self.marked_search.clear();
            }
            self.set_status(format!("已切换音源：{}（正在加载榜单…）", next.label()));
        } else {
            self.set_status(format!("当前音源：{}", next.label()));
        }
        next
    }

    pub fn open_quality_modal(&mut self) {
        self.quality_cursor = Quality::ALL
            .iter()
            .position(|&q| q == self.quality)
            .unwrap_or(1);
        self.show_quality_modal = true;
    }

    pub fn close_quality_modal(&mut self) {
        self.show_quality_modal = false;
    }

    pub fn apply_selected_quality(&mut self) -> Quality {
        let q = Quality::ALL[self.quality_cursor.min(Quality::ALL.len() - 1)];
        self.quality = q;
        self.show_quality_modal = false;
        self.status_message = format!("已切换音质：{}", q.label());
        q
    }

    pub fn open_qr_modal(&mut self, provider: ProviderId) {
        self.qr_modal = Some(QrModalState::new(provider));
    }

    pub fn close_qr_modal(&mut self) {
        self.qr_modal = None;
    }

    /// Cancel outstanding work and invalidate results already in the event channel.
    pub fn cancel_playback_request(&mut self) {
        if let Some(task) = self.playback_task.take() {
            task.abort();
        }
        self.playback_pending = false;
        self.playback_generation = self.playback_generation.wrapping_add(1);
    }

    pub fn next_playback_generation(&mut self) -> u64 {
        self.cancel_playback_request();
        self.playback_generation
    }

    pub fn should_accept_started_track(&self, generation: u64) -> bool {
        self.playback_generation == generation
    }

    pub fn should_accept_lyrics(
        &self,
        generation: u64,
        provider: ProviderId,
        track_id: &str,
    ) -> bool {
        self.playback_generation == generation
            && self
                .now_playing
                .as_ref()
                .is_some_and(|t| t.provider == provider && t.id == track_id)
    }

    pub fn apply_lyrics_if_current(
        &mut self,
        generation: u64,
        provider: ProviderId,
        track_id: &str,
        lines: Vec<LyricLine>,
    ) -> bool {
        if !self.should_accept_lyrics(generation, provider, track_id) {
            return false;
        }
        self.lyrics = lines;
        true
    }

    pub fn commit_started_track(
        &mut self,
        track: Track,
        pending_queue: Option<(Vec<Track>, usize)>,
        lyrics: Option<Vec<LyricLine>>,
        status: String,
    ) {
        if let Some((q, idx)) = pending_queue {
            self.set_queue_and_select(q, idx);
        } else {
            self.enqueue_and_select(track.clone());
        }
        self.playback_pending = false;
        self.now_playing = Some(track);
        self.restored_paused = false;
        self.restored_position_ms = 0;
        self.pending_resume_seek_ms = None;
        if let Some(lines) = lyrics {
            self.lyrics = lines;
            self.lyric_scroll_pos = 0.0;
        }
        self.set_status(status);
    }

    pub fn apply_playback_state(&mut self, state: PlaybackState) {
        let state = state.sanitized();
        if !state.main_title.is_empty() && !state.main_tracks.is_empty() {
            self.main_title = state.main_title;
            self.main_tracks = state.main_tracks;
            self.selected_track = 0;
        }
        match state.sidebar_tab.as_str() {
            "local" => self.sidebar_mode = SidebarMode::Local,
            "library" => self.sidebar_mode = SidebarMode::Discover,
            "discover" => self.sidebar_mode = SidebarMode::Discover,
            _ => {}
        }
        self.active_local_playlist_id = state.active_local_playlist_id;
        self.queue = state.queue;
        self.queue_index = state.queue_index;
        if let Some(track) = state.now_playing {
            self.restored_position_ms = state.position_ms;
            self.pending_resume_seek_ms = Some(state.position_ms);
            self.restored_paused = true;
            let title = track.title.clone();
            self.now_playing = Some(track);
            self.set_status(format!(
                "已恢复：{}（{} · 按 Space 继续播放）",
                title,
                sonata_core::format_duration_ms(state.position_ms)
            ));
        }
    }

    pub fn snapshot_playback_state(&self, current_pos_ms: u64) -> PlaybackState {
        let pos = if self.restored_paused {
            self.restored_position_ms
        } else {
            current_pos_ms
        };
        let sidebar_tab = match self.sidebar_mode {
            SidebarMode::Discover => "discover",
            SidebarMode::Local => "local",
            SidebarMode::Library => "library",
        }
        .to_string();
        PlaybackState {
            queue: self.queue.clone(),
            queue_index: self.queue_index,
            now_playing: self.now_playing.clone(),
            position_ms: pos,
            main_title: self.main_title.clone(),
            main_tracks: self.main_tracks.clone(),
            sidebar_tab,
            active_local_playlist_id: self.active_local_playlist_id.clone(),
        }
        .sanitized()
    }

    /// Apply persisted settings from `SessionStore` and return the effective player volume.
    pub fn apply_session(&mut self, sessions: &sonata_core::SessionStore) -> f32 {
        self.quality = sessions.preferred_quality;
        self.mpris_cover_art = sessions.mpris_cover_art;
        self.cross_source_fallback = sessions.cross_source_fallback;
        self.kugou_auto_claim_daily_vip = sessions.kugou_auto_claim_daily_vip;
        self.spectrum_height = sessions.spectrum_height.clamp(4, 20);
        self.sidebar_width = sessions.sidebar_width.clamp(18, 48);
        self.lyrics_width = sessions.lyrics_width.clamp(20, 60);
        self.show_nums_sidebar = sessions.show_nums_sidebar;
        self.show_nums_main = sessions.show_nums_main;
        self.show_nums_search = sessions.show_nums_search;
        self.show_nums_queue = sessions.show_nums_queue;
        self.theme_mode = sessions.theme_mode;
        self.icon_style = sessions.icon_style;
        self.playback_mode = PlaybackMode::from_persisted(&sessions.repeat_mode);
        self.visualizer_mode = VisualizerMode::from_persisted(&sessions.visualizer_mode);
        self.provider_filter = ProviderFilter::from_persisted(&sessions.active_provider);
        self.show_lyrics = sessions.show_lyrics;
        self.local_music_dirs = sessions.local_music_dirs.clone();
        self.sidebar_mode = match sessions.sidebar_tab.as_str() {
            "local" => SidebarMode::Local,
            "library" => SidebarMode::Library,
            _ => SidebarMode::Discover,
        };
        let last_nz = if sessions.last_nonzero_volume > 0.001 {
            sessions.last_nonzero_volume.clamp(0.0, 1.0)
        } else {
            0.8
        };
        self.last_nonzero_volume = last_nz;
        if sessions.muted {
            0.0
        } else {
            sessions.volume.clamp(0.0, 1.0)
        }
    }

    /// Copy all user-configurable & runtime UI/playback settings into `SessionStore`.
    pub fn sync_to_session(&self, sessions: &mut sonata_core::SessionStore, current_volume: f32) {
        let vol = current_volume.clamp(0.0, 1.0);
        sessions.preferred_quality = self.quality;
        sessions.mpris_cover_art = self.mpris_cover_art;
        sessions.cross_source_fallback = self.cross_source_fallback;
        sessions.kugou_auto_claim_daily_vip = self.kugou_auto_claim_daily_vip;
        sessions.spectrum_height = self.spectrum_height.clamp(4, 20);
        sessions.sidebar_width = self.sidebar_width.clamp(18, 48);
        sessions.lyrics_width = self.lyrics_width.clamp(20, 60);
        sessions.show_nums_sidebar = self.show_nums_sidebar;
        sessions.show_nums_main = self.show_nums_main;
        sessions.show_nums_search = self.show_nums_search;
        sessions.show_nums_queue = self.show_nums_queue;
        sessions.theme_mode = self.theme_mode;
        sessions.icon_style = self.icon_style;
        sessions.repeat_mode = self.playback_mode.as_persisted().to_string();
        sessions.visualizer_mode = self.visualizer_mode.as_persisted().to_string();
        sessions.active_provider = self.provider_filter.as_persisted().to_string();
        sessions.show_lyrics = self.show_lyrics;
        sessions.muted = vol <= 0.001;
        sessions.volume = vol;
        sessions.last_nonzero_volume = if vol > 0.001 {
            vol
        } else {
            self.last_nonzero_volume.clamp(0.01, 1.0)
        };
        sessions.local_music_dirs = self.local_music_dirs.clone();
        sessions.sidebar_tab = match self.sidebar_mode {
            SidebarMode::Discover => "discover",
            SidebarMode::Local => "local",
            SidebarMode::Library => "library",
        }
        .to_string();
    }

    pub fn take_pending_resume_seek(&mut self) -> Option<u64> {
        self.restored_paused = false;
        self.pending_resume_seek_ms.take()
    }

    pub fn set_tracks(&mut self, title: impl Into<String>, tracks: Vec<Track>) {
        if let Some(ref pl) = self.active_external_playlist {
            let count = tracks.len();
            if count > 0 {
                for c in &mut self.charts {
                    if c.provider == pl.provider && c.id == pl.id {
                        c.track_count = Some(count);
                    }
                }
                for lp in &mut self.library_playlists {
                    if lp.provider == pl.provider && lp.id == pl.id {
                        lp.track_count = Some(count);
                    }
                }
                for rp in &mut self.recommended_playlists {
                    if rp.provider == pl.provider && rp.id == pl.id {
                        rp.track_count = Some(count);
                    }
                }
                for bp in &mut self.local_library.bookmarked_playlists {
                    if bp.provider == pl.provider && bp.id == pl.id {
                        bp.track_count = Some(count);
                    }
                }
            }
        }
        self.clear_list_filter_if_target(FocusedPane::Main);
        self.main_title = title.into();
        self.main_tracks = tracks;
        self.selected_track = 0;
        self.main_scroll_offset = 0;
        self.marked_tracks.clear();
        self.showing_albums = false;
        self.focused_pane = FocusedPane::Main;
    }

    pub fn set_artist_albums(&mut self, artist_name: &str, albums: Vec<Album>) {
        self.main_title = format!("歌手专辑 · {}", artist_name);
        self.drill_albums = albums;
        self.selected_album = 0;
        self.showing_albums = true;
    }

    pub const MAX_PLAY_HISTORY: usize = 300;
    pub const MAX_AUTO_SKIPS: usize = 10;

    /// Returns the next/prev track to try when skipping past an unplayable `status == 3` track,
    /// enforcing a safe loop guard (`queue.len() - 1` capped at `MAX_AUTO_SKIPS`).
    pub fn next_skip_target(
        &mut self,
        direction: PlayDirection,
        skip_count: usize,
    ) -> Option<(Track, usize)> {
        let max_skips = self.queue.len().saturating_sub(1).min(Self::MAX_AUTO_SKIPS);
        if direction == PlayDirection::Manual || skip_count >= max_skips {
            return None;
        }
        // Scan candidates once even in repeat-one or shuffle mode. Retrying
        // an unavailable entry must not add it to actual playback history.
        let cur = self.queue_index.unwrap_or(0).min(self.queue.len() - 1);
        let index = match direction {
            PlayDirection::Next => (cur + 1) % self.queue.len(),
            PlayDirection::Prev => cur.checked_sub(1).unwrap_or(self.queue.len() - 1),
            PlayDirection::Manual => return None,
        };
        self.queue_index = Some(index);
        let next = self.queue[index].clone();
        Some((next, skip_count + 1))
    }

    fn push_play_history(&mut self, idx: usize) {
        if idx >= self.queue.len() || self.play_history.last().copied() == Some(idx) {
            return;
        }
        self.play_history.push(idx);
        if self.play_history.len() > Self::MAX_PLAY_HISTORY {
            let overflow = self.play_history.len() - Self::MAX_PLAY_HISTORY;
            self.play_history.drain(..overflow);
        }
    }

    fn adjust_play_history_after_remove(&mut self, removed_idx: usize) {
        self.play_history.retain_mut(|i| {
            if *i == removed_idx {
                false
            } else {
                if *i > removed_idx {
                    *i -= 1;
                }
                true
            }
        });
    }

    pub fn set_queue_and_select(&mut self, tracks: Vec<Track>, idx: usize) {
        if tracks.is_empty() {
            return;
        }
        let same_queue = self.queue.len() == tracks.len()
            && self
                .queue
                .iter()
                .zip(tracks.iter())
                .all(|(a, b)| a.provider == b.provider && a.id == b.id);
        let clamped = idx.min(tracks.len() - 1);
        if !same_queue {
            self.play_history.clear();
        } else if let Some(prev) = self.queue_index {
            if prev != clamped {
                self.push_play_history(prev);
            }
        }
        self.queue = tracks;
        self.queue_index = Some(clamped);
    }

    pub fn enqueue_and_select(&mut self, track: Track) {
        let prev = self.queue_index;
        if let Some(pos) = self
            .queue
            .iter()
            .position(|t| t.provider == track.provider && t.id == track.id)
        {
            if let Some(p) = prev {
                if p != pos {
                    self.push_play_history(p);
                }
            }
            self.queue_index = Some(pos);
        } else {
            self.queue.push(track);
            let new_pos = self.queue.len() - 1;
            if let Some(p) = prev {
                if p != new_pos {
                    self.push_play_history(p);
                }
            }
            self.queue_index = Some(new_pos);
        }
    }

    pub fn next_queue_track(&mut self) -> Option<Track> {
        if self.queue.is_empty() {
            return None;
        }
        let cur = self.queue_index.unwrap_or(0);
        let next_idx = match self.playback_mode {
            PlaybackMode::RepeatOne => cur,
            PlaybackMode::LoopAll => (cur + 1) % self.queue.len(),
            PlaybackMode::Shuffle => {
                if self.queue.len() > 1 {
                    self.push_play_history(cur);
                    use rand::Rng;
                    // Uniformly choose one of the other entries without a retry loop.
                    let pick = rand::thread_rng().gen_range(0..self.queue.len() - 1);
                    pick + usize::from(pick >= cur)
                } else {
                    0
                }
            }
        };
        self.queue_index = Some(next_idx);
        self.queue.get(next_idx).cloned()
    }

    pub fn prev_queue_track(&mut self) -> Option<Track> {
        if self.queue.is_empty() {
            return None;
        }
        let cur = self.queue_index.unwrap_or(0);
        let prev_idx = match self.playback_mode {
            PlaybackMode::Shuffle => {
                let mut found = None;
                while let Some(idx) = self.play_history.pop() {
                    if idx < self.queue.len() && idx != cur {
                        found = Some(idx);
                        break;
                    }
                }
                found.unwrap_or(cur)
            }
            _ => {
                if cur == 0 {
                    self.queue.len() - 1
                } else {
                    cur - 1
                }
            }
        };
        self.queue_index = Some(prev_idx);
        self.queue.get(prev_idx).cloned()
    }

    pub fn switch_search_kind(&mut self, kind: SearchKind) {
        if self.search_kind != kind {
            self.search_kind = kind;
            self.search_page = PageRequest::first_page(self.effective_search_page_size());
            self.selected_search = 0;
            self.marked_search.clear();
        }
    }

    pub fn apply_search_page(&mut self, res: PagedResult<SearchItem>) {
        self.search_page = PageRequest::new(res.offset, res.limit);
        self.search_total = res.total;
        self.search_has_more = res.has_more;
        self.search_results = res.items;
        if let Some(in_page) = self.pending_search_jump_in_page.take() {
            self.selected_search = in_page.min(self.search_results.len().saturating_sub(1));
        } else if self.pending_search_select_last {
            self.pending_search_select_last = false;
            self.selected_search = self.search_results.len().saturating_sub(1);
        } else {
            self.selected_search = 0;
        }
        self.search_scroll_offset = 0;
        self.marked_search.clear();
        self.search_loading = false;
        self.search_query_dirty = false;
        self.search_focus = if self.search_results.is_empty() {
            SearchFocus::Input
        } else {
            SearchFocus::Results
        };
        self.status_message = format!("搜索完成 · {}", self.search_page_summary());
    }

    pub fn next_search_page(&mut self) -> Option<PageRequest> {
        if !self.search_has_more {
            self.status_message = "已经是最后一页了".into();
            return None;
        }
        let next = self.search_page.next_page();
        self.search_page = next;
        self.search_loading = true;
        Some(next)
    }

    pub fn prev_search_page(&mut self) -> Option<PageRequest> {
        if self.search_page.offset == 0 {
            self.status_message = "已经是第一页了".into();
            return None;
        }
        let prev = self.search_page.prev_page();
        self.search_page = prev;
        self.search_loading = true;
        Some(prev)
    }

    pub fn search_page_summary(&self) -> String {
        let limit = self.search_page.limit.max(1);
        let cur = self.search_page.offset / limit + 1;
        match self.search_total {
            Some(total) => {
                let tp = total.max(1).div_ceil(limit);
                format!("page {} / {} · total {}", cur, tp, total)
            }
            None if self.search_has_more => format!("page {} · more...", cur),
            None => format!("page {}", cur),
        }
    }

    pub fn toggle_search_focus(&mut self) {
        self.search_focus = match self.search_focus {
            SearchFocus::Input => SearchFocus::Results,
            SearchFocus::Results => SearchFocus::Input,
        };
    }

    #[allow(dead_code)]
    pub fn cycle_search_provider(&mut self) {
        self.provider_filter = self.provider_filter.next_top();
        self.search_page = PageRequest::first_page(DEFAULT_PAGE_SIZE);
        self.selected_search = 0;
        self.charts.clear();
        self.recommended_playlists.clear();
        self.library_playlists.clear();
        self.recommended_loaded = false;
        self.library_loaded = false;
        self.expanded_groups.clear();
        self.selected_sidebar = 0;
        self.sidebar_scroll_offset = 0;
        self.status_message = format!(
            "搜索音源切换为：{}",
            self.provider_filter.label()
        );
    }

    pub fn is_active_provider_logged_in(&self) -> bool {
        self.active_account_name
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    }

    /// Toggles expand/collapse for a Discover group header. Returns `true` if now expanded.
    pub fn toggle_discover_group(&mut self, group: DiscoverGroup) -> bool {
        if !self.expanded_groups.remove(&group) {
            self.expanded_groups.insert(group);
            true
        } else {
            false
        }
    }

    /// If the sidebar cursor sits on a child item (playlist or hint) inside an expanded group,
    /// collapses its parent group and jumps cursor back onto the parent header row.
    pub fn collapse_parent_of_selected_sidebar(&mut self) -> bool {
        if self.sidebar_mode != SidebarMode::Discover {
            return false;
        }
        let Some(ri) = self.real_sidebar_index(self.selected_sidebar) else {
            return false;
        };
        let entries = self.sidebar_entries();
        let parent = match entries.get(ri) {
            Some(SidebarEntry::ChildPlaylist { parent, .. })
            | Some(SidebarEntry::GroupHint { parent, .. }) => *parent,
            _ => return false,
        };
        self.expanded_groups.remove(&parent);
        let new_entries = self.sidebar_entries();
        if let Some(hdr_idx) = new_entries.iter().position(|e| {
            matches!(e, SidebarEntry::GroupHeader { group, .. } if *group == parent)
        }) {
            self.selected_sidebar = hdr_idx;
            self.sidebar_scroll_offset = self.sidebar_scroll_offset.min(hdr_idx);
        }
        true
    }

    /// Returns `(header_vis_idx, parent_group)` when `scroll_offset` has scrolled past an
    /// expanded Discover group's header row and the top visible row is a child of that group.
    pub fn sidebar_sticky_header(
        &self,
        entries: &[SidebarEntry<'_>],
        vis_indices: &[usize],
        scroll_offset: usize,
    ) -> Option<(usize, DiscoverGroup)> {
        if self.sidebar_mode != SidebarMode::Discover {
            return None;
        }
        let &top_real = vis_indices.get(scroll_offset)?;
        let parent = match entries.get(top_real) {
            Some(SidebarEntry::ChildPlaylist { parent, .. })
            | Some(SidebarEntry::GroupHint { parent, .. }) => *parent,
            _ => return None,
        };
        let hdr_vis_idx = vis_indices.iter().position(|&ri| {
            matches!(entries.get(ri), Some(SidebarEntry::GroupHeader { group, .. }) if *group == parent)
        })?;
        if hdr_vis_idx < scroll_offset {
            Some((hdr_vis_idx, parent))
        } else {
            None
        }
    }

    /// Effective sidebar page step, accounting for the 1-row pinned sticky parent header when active.
    pub fn sidebar_effective_page_rows(&self) -> usize {
        let reserve = if self.areas.sidebar_sticky_header_idx.is_some() { 1 } else { 0 };
        self.sidebar_visible_rows.saturating_sub(reserve).max(1)
    }

    fn push_discover_group<'a>(
        &self,
        out: &mut Vec<SidebarEntry<'a>>,
        group: DiscoverGroup,
        title: &'static str,
        items: &'a [Playlist],
        needs_login_empty: bool,
    ) {
        let expanded = self.expanded_groups.contains(&group);
        let count = (!items.is_empty()).then_some(items.len());
        out.push(SidebarEntry::GroupHeader {
            group,
            title,
            expanded,
            count,
        });
        if expanded {
            if items.is_empty() {
                if needs_login_empty && !self.is_active_provider_logged_in() {
                    out.push(SidebarEntry::GroupHint {
                        parent: group,
                        text: "请先按 L 登录查看",
                    });
                } else {
                    out.push(SidebarEntry::GroupHint {
                        parent: group,
                        text: "加载中或暂无数据...",
                    });
                }
            } else {
                for pl in items {
                    out.push(SidebarEntry::ChildPlaylist {
                        parent: group,
                        playlist: pl,
                    });
                }
            }
        }
    }

    pub fn sidebar_entries(&self) -> Vec<SidebarEntry<'_>> {
        let mut out = Vec::new();
        match self.sidebar_mode {
            SidebarMode::Discover | SidebarMode::Library => {
                if self.provider_filter == ProviderFilter::Local {
                    out.push(SidebarEntry::LeafAction {
                        id: "local_all",
                        title: "全部歌曲",
                    });
                    self.push_discover_group(&mut out, DiscoverGroup::LocalAlbums, "专辑", &self.local_albums, false);
                    self.push_discover_group(&mut out, DiscoverGroup::LocalArtists, "歌手", &self.local_artists, false);
                    self.push_discover_group(&mut out, DiscoverGroup::LocalFolders, "文件夹", &self.local_folders, false);
                } else {
                    // Online providers:
                    // - NetEase (5 items): 排行榜, 推荐歌单, 每日推荐, 私人漫游, 我的歌单
                    // - Kugou Lite (3 items): 排行榜, 推荐歌单, 我的歌单
                    self.push_discover_group(&mut out, DiscoverGroup::Charts, "排行榜", &self.charts, false);
                    self.push_discover_group(&mut out, DiscoverGroup::Recommended, "推荐歌单", &self.recommended_playlists, false);
                    if self.provider_filter == ProviderFilter::Netease {
                        out.push(SidebarEntry::LeafAction {
                            id: "daily_recommend",
                            title: "每日推荐",
                        });
                        out.push(SidebarEntry::LeafAction {
                            id: "personal_fm",
                            title: "私人漫游",
                        });
                    }
                    self.push_discover_group(&mut out, DiscoverGroup::MyPlaylists, "我的歌单", &self.library_playlists, true);
                }
            }
            SidebarMode::Local => {
                for pl in &self.local_library.bookmarked_playlists {
                    out.push(SidebarEntry::Bookmarked(pl));
                }
                for pl in &self.local_library.custom_playlists {
                    out.push(SidebarEntry::Local(pl));
                }
            }
        }
        out
    }

    pub fn active_sidebar_items(&self) -> &[Playlist] {
        match self.sidebar_mode {
            SidebarMode::Discover => &self.charts,
            SidebarMode::Library => &self.library_playlists,
            SidebarMode::Local => &[],
        }
    }

    pub fn open_add_tracks_modal(&mut self, tracks: Vec<Track>) {
        if !tracks.is_empty() {
            self.playlist_modal = Some(PlaylistModalState::PickForTracks { tracks, cursor: 0 });
        }
    }

    pub fn open_add_collections_modal(&mut self, collections: Vec<CollectionRef>) {
        if !collections.is_empty() {
            self.playlist_modal = Some(PlaylistModalState::PickForCollections { collections, cursor: 0 });
        }
    }

    pub fn multi_mode_badge(multi_mode: bool, count: usize) -> String {
        if multi_mode {
            format!(" · 多选 · 已选 {} 项", count)
        } else if count > 0 {
            format!(" · 已选 {} 项", count)
        } else {
            String::new()
        }
    }

    pub fn toggle_mark_in(set: &mut BTreeSet<usize>, idx: usize, len: usize) {
        if idx >= len {
            return;
        }
        if !set.remove(&idx) {
            set.insert(idx);
        }
    }

    pub fn toggle_mark_all_in(set: &mut BTreeSet<usize>, len: usize) {
        if len == 0 {
            set.clear();
        } else if set.len() == len {
            set.clear();
        } else {
            set.clear();
            for i in 0..len {
                set.insert(i);
            }
        }
    }

    #[cfg(test)]
    pub fn selection_badge(count: usize) -> String {
        if count > 0 {
            format!(" · 已选{}项", count)
        } else {
            String::new()
        }
    }

    /// Collects marked indices in ascending order, or falls back to `[selected]` when none marked.
    pub fn selected_or_marked_indices(set: &BTreeSet<usize>, selected: usize, len: usize) -> Vec<usize> {
        if len == 0 {
            return Vec::new();
        }
        if set.is_empty() {
            vec![selected.min(len - 1)]
        } else {
            set.iter().copied().filter(|&i| i < len).collect()
        }
    }

    #[allow(dead_code)]
    pub fn clear_marks(&mut self) {
        self.marked_sidebar.clear();
        self.marked_tracks.clear();
        self.marked_search.clear();
        self.marked_queue.clear();
    }

    pub fn open_create_playlist_modal(&mut self) {
        self.playlist_modal = Some(PlaylistModalState::InputName {
            mode: PlaylistInputMode::Create,
            input: String::new(),
        });
    }

    pub fn open_rename_playlist_modal(&mut self, id: String, current_name: String) {
        self.playlist_modal = Some(PlaylistModalState::InputName {
            mode: PlaylistInputMode::Rename { id },
            input: current_name,
        });
    }

    pub fn refresh_active_local_playlist_view(&mut self) {
        if let Some(id) = self.active_local_playlist_id.clone() {
            if let Some(pl) = self.local_library.custom_playlist(&id).cloned() {
                self.main_title = format!("歌单 · {}", pl.name);
                self.main_tracks = pl.tracks;
                if !self.main_tracks.is_empty() {
                    self.selected_track = self.selected_track.min(self.main_tracks.len() - 1);
                } else {
                    self.selected_track = 0;
                }
            } else {
                self.active_local_playlist_id = None;
                self.main_title = "曲目列表".into();
                self.main_tracks.clear();
                self.selected_track = 0;
            }
        }
    }

    pub fn active_lyric_idx(&self, pos_ms: u64) -> Option<usize> {
        current_lyric_index(&self.lyrics, pos_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(id: &str) -> Track {
        Track {
            provider: ProviderId::Netease,
            id: id.into(),
            title: format!("Song {}", id),
            artists: vec!["Artist".into()],
            album: "Album".into(),
            album_id: None,
            duration_ms: 180_000,
            cover_url: None,
            extra: Default::default(),
        }
    }

    #[test]
    fn cycles_provider_quality_repeat_and_visualizer_modes() {
        let mut app = AppState::default();
        assert_eq!(app.provider_filter, ProviderFilter::KugouLite);
        app.cycle_provider();
        assert_eq!(app.provider_filter, ProviderFilter::Netease);
        app.cycle_provider();
        assert_eq!(app.provider_filter, ProviderFilter::Local);
        app.cycle_provider();
        assert_eq!(app.provider_filter, ProviderFilter::KugouLite);

        assert_eq!(app.quality, Quality::High);
        assert_eq!(app.cycle_quality(), Quality::Lossless);
        assert_eq!(app.cycle_quality(), Quality::HiRes);
        assert_eq!(app.cycle_quality(), Quality::Standard);

        assert_eq!(app.playback_mode, PlaybackMode::LoopAll);
        app.cycle_playback_mode();
        assert_eq!(app.playback_mode, PlaybackMode::RepeatOne);
        app.cycle_playback_mode();
        assert_eq!(app.playback_mode, PlaybackMode::Shuffle);
        app.cycle_playback_mode();
        assert_eq!(app.playback_mode, PlaybackMode::LoopAll);


        assert_eq!(app.visualizer_mode, VisualizerMode::Bars);
        app.cycle_visualizer();
        assert_eq!(app.visualizer_mode, VisualizerMode::Oscilloscope);
        app.cycle_visualizer();
        assert_eq!(app.visualizer_mode, VisualizerMode::Circle);
        app.cycle_visualizer();
        assert_eq!(app.visualizer_mode, VisualizerMode::Particles);
        app.cycle_visualizer();
        assert_eq!(app.visualizer_mode, VisualizerMode::Mirror);
        app.cycle_visualizer();
        assert_eq!(app.visualizer_mode, VisualizerMode::Led);
        app.cycle_visualizer();
        assert_eq!(app.visualizer_mode, VisualizerMode::Off);
        app.cycle_visualizer();
        assert_eq!(app.visualizer_mode, VisualizerMode::Bars);
        assert_eq!(VisualizerMode::from_persisted("aurora"), VisualizerMode::Bars);
        assert_eq!(VisualizerMode::from_persisted("flame"), VisualizerMode::Bars);
        assert_eq!(VisualizerMode::from_persisted("braille"), VisualizerMode::Bars);
    }

    #[test]
    fn queue_next_and_prev_respect_repeat_mode() {
        let mut app = AppState::default();
        app.set_queue_and_select(vec![sample_track("1"), sample_track("2")], 0);
        assert_eq!(app.next_queue_track().unwrap().id, "2");
        assert_eq!(app.next_queue_track().unwrap().id, "1");
        assert_eq!(app.prev_queue_track().unwrap().id, "2");

        app.playback_mode = PlaybackMode::RepeatOne;
        assert_eq!(app.next_queue_track().unwrap().id, "2");

        app.playback_mode = PlaybackMode::Shuffle;
        assert!(app.next_queue_track().is_some());
    }

    #[test]
    fn search_pagination_tracks_next_prev_and_summary() {
        let mut app = AppState::default();
        app.apply_search_page(PagedResult {
            items: Vec::new(),
            offset: 0,
            limit: 30,
            total: Some(95),
            has_more: true,
        });
        assert_eq!(app.search_page_summary(), "page 1 / 4 · total 95");
        assert!(app.prev_search_page().is_none());

        let next = app.next_search_page().unwrap();
        assert_eq!(next.offset, 30);
        assert_eq!(next.page_one_based(), 2);

        app.apply_search_page(PagedResult {
            items: Vec::new(),
            offset: 30,
            limit: 30,
            total: Some(95),
            has_more: true,
        });
        assert_eq!(app.search_page_summary(), "page 2 / 4 · total 95");

        let prev = app.prev_search_page().unwrap();
        assert_eq!(prev.offset, 0);
    }

    #[test]
    fn switching_search_kind_resets_pagination() {
        let mut app = AppState::default();
        app.search_page = PageRequest::new(60, 30);
        app.switch_search_kind(SearchKind::Album);
        assert_eq!(app.search_kind, SearchKind::Album);
        assert_eq!(app.search_page.offset, 0);
    }

    #[test]
    fn qr_modal_lifecycle() {
        let mut app = AppState::default();
        assert!(app.qr_modal.is_none());
        app.open_qr_modal(ProviderId::Netease);
        assert_eq!(app.qr_modal.as_ref().unwrap().provider, ProviderId::Netease);
        app.close_qr_modal();
        assert!(app.qr_modal.is_none());
    }

    #[test]
    fn pane_focus_and_queue_overlay_transitions() {
        let mut app = AppState::default();
        assert_eq!(app.focused_pane, FocusedPane::Main);
        app.focus_sidebar();
        assert_eq!(app.focused_pane, FocusedPane::Sidebar);
        app.toggle_focus();
        assert_eq!(app.focused_pane, FocusedPane::Main);
        app.focus_sidebar();
        app.set_tracks("Chart", vec![sample_track("1"), sample_track("2")]);
        assert_eq!(app.focused_pane, FocusedPane::Main);

        app.set_queue_and_select(vec![sample_track("a"), sample_track("b"), sample_track("c")], 1);
        app.open_queue_modal();
        assert!(app.show_queue_modal);
        assert_eq!(app.queue_cursor, 1);

        // Removing the item before queue_index adjusts queue_index down cleanly.
        app.queue_cursor = 0;
        app.remove_queue_at_cursor();
        assert_eq!(app.queue.len(), 2);
        assert_eq!(app.queue_index, Some(0));
        assert_eq!(app.queue[0].id, "b");

        app.close_queue_modal();
        assert!(!app.show_queue_modal);
    }

    #[test]
    fn switching_provider_clears_stale_sidebar_and_filters_stale_events() {
        let mut app = AppState::default();
        app.charts.push(Playlist {
            provider: ProviderId::KugouLite,
            id: "rank:8888".into(),
            name: "酷狗TOP500".into(),
            description: None,
            cover_url: None,
            track_count: None,
            creator: None,
            is_chart: true,
            extra: Default::default(),
        });
        app.library_playlists.push(Playlist {
            provider: ProviderId::KugouLite,
            id: "list:1".into(),
            name: "我的酷狗歌单".into(),
            description: None,
            cover_url: None,
            track_count: None,
            creator: None,
            is_chart: false,
            extra: Default::default(),
        });
        app.selected_sidebar = 2;

        // Tab -> Netease
        app.cycle_provider();
        assert_eq!(app.provider_filter, ProviderFilter::Netease);
        assert!(app.charts.is_empty());
        assert!(app.library_playlists.is_empty());
        assert_eq!(app.selected_sidebar, 0);
        assert!(app.should_accept_provider_event(ProviderFilter::Netease));
        assert!(!app.should_accept_provider_event(ProviderFilter::KugouLite));

        // Tab -> Local -> KugouLite
        app.cycle_provider();
        assert_eq!(app.provider_filter, ProviderFilter::Local);
        assert!(app.should_accept_provider_event(ProviderFilter::Local));
        assert!(!app.should_accept_provider_event(ProviderFilter::Netease));

        app.cycle_provider();
        assert_eq!(app.provider_filter, ProviderFilter::KugouLite);
        assert!(app.should_accept_provider_event(ProviderFilter::KugouLite));
        assert!(!app.should_accept_provider_event(ProviderFilter::Netease));
    }

    #[test]
    fn queue_modal_syncs_cursor_to_now_playing_and_clamps_bounds() {
        let mut app = AppState::default();
        let tracks = (0..12).map(|i| sample_track(&i.to_string())).collect::<Vec<_>>();
        app.set_queue_and_select(tracks.clone(), 0);
        // Simulate playback jumping to track 7
        app.now_playing = Some(tracks[7].clone());
        app.open_queue_modal();
        assert_eq!(app.queue_index, Some(7));
        assert_eq!(app.queue_cursor, 7);

        // Out-of-bounds queue_index gets strictly clamped on open
        app.queue_index = Some(99);
        app.now_playing = None;
        app.open_queue_modal();
        assert_eq!(app.queue_cursor, 11);
    }

    #[test]
    fn failed_resolve_leaves_now_playing_queue_index_and_lyrics_intact() {
        let mut app = AppState::default();
        let playing = sample_track("ok");
        let existing_lyrics = vec![LyricLine {
            timestamp_ms: 1000,
            text: "正在播放的歌词".into(),
        }];
        app.set_queue_and_select(vec![playing.clone(), sample_track("bad")], 0);
        app.now_playing = Some(playing.clone());
        app.lyrics = existing_lyrics.clone();

        // Simulate failed resolve: only status_message changes
        app.status_message = "错误: API error (20028)".into();
        assert_eq!(app.now_playing.as_ref().unwrap().id, "ok");
        assert_eq!(app.queue_index, Some(0));
        assert_eq!(app.lyrics, existing_lyrics);

        // Simulate successful resolve committing new track & lyrics
        let next = sample_track("bad");
        let new_lyrics = vec![LyricLine {
            timestamp_ms: 2000,
            text: "新歌曲歌词".into(),
        }];
        app.commit_started_track(
            next.clone(),
            None,
            Some(new_lyrics.clone()),
            "正在播放 [HQ] Song bad".into(),
        );
        assert_eq!(app.now_playing.as_ref().unwrap().id, "bad");
        assert_eq!(app.queue_index, Some(1));
        assert_eq!(app.lyrics, new_lyrics);
    }

    #[test]
    fn dynamic_viewport_pagination_math_and_page_jumps() {
        assert_eq!(AppState::page_label(0, 0, 10), "0项");
        assert_eq!(AppState::page_label(0, 25, 10), "1/3页 · 共25项");
        assert_eq!(AppState::page_label(10, 25, 10), "2/3页 · 共25项");
        assert_eq!(AppState::page_label(24, 25, 10), "3/3页 · 共25项");
        assert_eq!(AppState::page_down_index(0, 25, 10), 10);
        assert_eq!(AppState::page_down_index(20, 25, 10), 24);
        assert_eq!(AppState::page_up_index(12, 10), 2);
        assert_eq!(AppState::page_up_index(4, 10), 0);
    }

    #[test]
    fn editing_search_query_triggers_fresh_search_instead_of_playing_old_result() {
        let mut app = AppState::default();
        app.open_search();
        assert!(app.search_enter_should_query());

        // Populate old results -> focus shifts to Results, query_dirty clears
        app.apply_search_page(PagedResult {
            items: vec![SearchItem::Track(sample_track("old"))],
            offset: 0,
            limit: 30,
            total: Some(1),
            has_more: false,
        });
        assert_eq!(app.search_focus, SearchFocus::Results);
        assert!(!app.search_query_dirty);
        assert!(!app.search_enter_should_query());

        // User edits query while old results are still displayed -> Enter MUST re-query!
        app.edit_search_push('新');
        assert!(app.search_query_dirty);
        assert_eq!(app.search_focus, SearchFocus::Input);
        assert!(app.search_enter_should_query());
    }

    #[test]
    fn search_modal_inline_provider_switch_cycles_and_resets_page() {
        let mut app = AppState::default();
        app.open_search();
        app.search_page = PageRequest::new(60, DEFAULT_PAGE_SIZE);
        app.selected_search = 5;
        assert_eq!(app.provider_filter, ProviderFilter::KugouLite);

        app.cycle_search_provider();
        assert_eq!(app.provider_filter, ProviderFilter::Netease);
        assert_eq!(app.search_page.offset, 0);
        assert_eq!(app.selected_search, 0);

        app.cycle_search_provider();
        assert_eq!(app.provider_filter, ProviderFilter::Local);
        app.cycle_search_provider();
        assert_eq!(app.provider_filter, ProviderFilter::KugouLite);
    }

    #[test]
    fn sidebar_entries_include_bookmarked_and_local_playlists() {
        let mut app = AppState::default();
        app.charts.push(Playlist {
            provider: ProviderId::KugouLite,
            id: "rank:8888".into(),
            name: "酷狗TOP500".into(),
            description: None,
            cover_url: None,
            track_count: Some(500),
            creator: None,
            is_chart: true,
            extra: Default::default(),
        });
        app.local_library.toggle_bookmark(Playlist {
            provider: ProviderId::Netease,
            id: "123".into(),
            name: "收藏网易云".into(),
            description: None,
            cover_url: None,
            track_count: Some(20),
            creator: None,
            is_chart: false,
            extra: Default::default(),
        });
        app.local_library.create_playlist("我的混合");

        // Discover tab contains structured groups (NetEase 5 / Kugou 3), no local/bookmarked mixed in.
        app.sidebar_mode = SidebarMode::Discover;
        app.provider_filter = ProviderFilter::KugouLite;
        let discover = app.sidebar_entries();
        assert_eq!(discover.len(), 3);
        assert!(matches!(discover[0], SidebarEntry::GroupHeader { group: DiscoverGroup::Charts, .. }));

        // Local tab contains bookmarked external + custom local playlists.
        app.sidebar_mode = SidebarMode::Local;
        let local = app.sidebar_entries();
        assert_eq!(local.len(), 2);
        assert!(matches!(local[0], SidebarEntry::Bookmarked(_)));
        assert!(matches!(local[1], SidebarEntry::Local(_)));

        // Legacy Library mode now falls back to unified Discover menu (account tab removed in v1.6.0).
        app.sidebar_mode = SidebarMode::Library;
        assert_eq!(app.sidebar_entries().len(), 3);
    }

    #[test]
    fn list_navigation_wraps_around_with_pagination_updates() {
        let len = 25usize;
        let rows = 10usize;
        // Last -> First wraps back to page 1.
        let wrapped_down = AppState::wrap_next(len - 1, len);
        assert_eq!(wrapped_down, 0);
        assert_eq!(AppState::page_label(wrapped_down, len, rows), "1/3页 · 共25项");

        // First -> Last wraps to the final page.
        let wrapped_up = AppState::wrap_prev(0, len);
        assert_eq!(wrapped_up, len - 1);
        assert_eq!(AppState::page_label(wrapped_up, len, rows), "3/3页 · 共25项");

        // Empty list stays at 0.
        assert_eq!(AppState::wrap_next(0, 0), 0);
        assert_eq!(AppState::wrap_prev(0, 0), 0);
    }

    #[test]
    fn multi_select_batch_add_remove_and_clear() {
        let mut app = AppState::default();
        let t1 = Track {
            provider: ProviderId::KugouLite,
            id: "k1".into(),
            title: "最佳损友".into(),
            artists: vec!["陈奕迅".into()],
            album: "".into(),
            album_id: None,
            duration_ms: 235_000,
            cover_url: None,
            extra: Default::default(),
        };
        let t2 = Track {
            provider: ProviderId::Netease,
            id: "n1".into(),
            title: "晴天".into(),
            artists: vec!["周杰伦".into()],
            album: "".into(),
            album_id: None,
            duration_ms: 269_000,
            cover_url: None,
            extra: Default::default(),
        };
        let t3 = Track {
            provider: ProviderId::KugouLite,
            id: "k2".into(),
            title: "苦瓜".into(),
            artists: vec!["陈奕迅".into()],
            album: "".into(),
            album_id: None,
            duration_ms: 260_000,
            cover_url: None,
            extra: Default::default(),
        };
        app.main_tracks = vec![t1.clone(), t2.clone(), t3.clone()];

        // Mark 0 and 2
        AppState::toggle_mark_in(&mut app.marked_tracks, 0, app.main_tracks.len());
        AppState::toggle_mark_in(&mut app.marked_tracks, 2, app.main_tracks.len());
        assert_eq!(app.marked_tracks.len(), 2);
        assert_eq!(AppState::selection_badge(app.marked_tracks.len()), " · 已选2项");

        let indices = AppState::selected_or_marked_indices(&app.marked_tracks, 1, app.main_tracks.len());
        assert_eq!(indices, vec![0, 2]);

        // Batch add into new local playlist
        let pl_id = app.local_library.create_playlist("批处理混编").id.clone();
        for idx in indices {
            assert!(app.local_library.add_track(&pl_id, app.main_tracks[idx].clone()));
        }
        app.marked_tracks.clear();
        assert_eq!(app.local_library.custom_playlist(&pl_id).unwrap().tracks.len(), 2);
        assert!(app.marked_tracks.is_empty());

        // Toggle all on, then off
        AppState::toggle_mark_all_in(&mut app.marked_tracks, 3);
        assert_eq!(app.marked_tracks.len(), 3);
        AppState::toggle_mark_all_in(&mut app.marked_tracks, 3);
        assert!(app.marked_tracks.is_empty());

        // Batch remove in reverse order preserves indices
        let mut to_remove = vec![0usize, 1usize];
        to_remove.sort_unstable_by(|a, b| b.cmp(a));
        for idx in to_remove {
            assert!(app.local_library.remove_track(&pl_id, idx).is_some());
        }
        assert!(app.local_library.custom_playlist(&pl_id).unwrap().tracks.is_empty());
    }

    #[test]
    fn switching_provider_or_search_kind_clears_marks() {
        let mut app = AppState::default();
        app.marked_sidebar.insert(0);
        app.marked_search.insert(1);

        app.cycle_provider();
        assert!(app.marked_sidebar.is_empty());

        app.switch_search_kind(SearchKind::Playlist);
        assert!(app.marked_search.is_empty());
    }

    #[test]
    fn unified_pagination_helpers_work_consistently() {
        let total = 35usize;
        let per_page = 10usize;
        assert_eq!(AppState::page_label(0, total, per_page), "1/4页 · 共35项");
        let p2 = AppState::page_down_index(0, total, per_page);
        assert_eq!(p2, 10);
        assert_eq!(AppState::page_label(p2, total, per_page), "2/4页 · 共35项");
        let back = AppState::page_up_index(p2, per_page);
        assert_eq!(back, 0);
        let end = AppState::page_down_index(30, total, per_page);
        assert_eq!(end, 34);
    }

    #[test]
    fn layout_resize_clamps_bounds_and_volume_badge_levels() {
        let mut app = AppState::default();
        app.adjust_spectrum_height(-50);
        assert_eq!(app.spectrum_height, 4);
        app.adjust_spectrum_height(50);
        assert_eq!(app.spectrum_height, 20);

        app.adjust_lyrics_width(-50);
        assert_eq!(app.lyrics_width, 20);
        app.adjust_lyrics_width(50);
        assert_eq!(app.lyrics_width, 60);

        assert!(app.mpris_cover_art);
        app.toggle_mpris_cover_art();
        assert!(!app.mpris_cover_art);

        assert_eq!(AppState::volume_badge(0.0), "× ──────   0%");
        assert_eq!(AppState::volume_badge(0.5), "♪ ━━━───  50%");
        assert_eq!(AppState::volume_badge(1.0), "♪ ━━━━━━ 100%");
    }

    #[test]
    fn v035_playback_labels_top_source_cycle_and_context_hints() {
        assert_eq!(PlaybackMode::LoopAll.label(), "↻ 顺序循环");
        assert_eq!(PlaybackMode::RepeatOne.label(), "① 单曲循环");
        assert_eq!(PlaybackMode::Shuffle.label(), "⇄ 随机播放");

        // Top-left source cycles KugouLite -> Netease -> Local -> KugouLite (All falls back to KugouLite).
        assert_eq!(ProviderFilter::All.next_top(), ProviderFilter::KugouLite);
        assert_eq!(ProviderFilter::KugouLite.next_top(), ProviderFilter::Netease);
        assert_eq!(ProviderFilter::Netease.next_top(), ProviderFilter::Local);
        assert_eq!(ProviderFilter::Local.next_top(), ProviderFilter::KugouLite);
        assert_eq!(ProviderFilter::KugouLite.label(), "酷狗概念版");

        let mut app = AppState::default();
        app.focused_pane = FocusedPane::Sidebar;
        app.sidebar_mode = SidebarMode::Local;
        assert!(app.context_hint().contains("n 新建"));
        app.sidebar_mode = SidebarMode::Discover;
        assert!(app.context_hint().contains("* 收藏"));
        app.focused_pane = FocusedPane::Main;
        assert!(app.context_hint().contains("l 队列 · f 全屏"));

        app.set_status("快进 +20s");
        assert_eq!(app.bottom_bar_text(), "快进 +20s");
    }

    #[test]
    fn direct_status_assignment_auto_expires_to_context_hint() {
        let mut app = AppState::default();
        app.focused_pane = FocusedPane::Main;
        app.status_message = "正在播放 [STD] 苦瓜".into();
        // First tick arms expiry.
        app.expire_status_if_due();
        assert_eq!(app.bottom_bar_text(), "正在播放 [STD] 苦瓜");
        // Simulate expiry elapsed.
        app.status_expires_at = Some(std::time::Instant::now() - std::time::Duration::from_millis(1));
        app.expire_status_if_due();
        assert_eq!(app.bottom_bar_text(), app.context_hint());
        assert!(app.bottom_bar_text().contains("Enter 播放"));

        app.focused_pane = FocusedPane::Sidebar;
        app.sidebar_mode = SidebarMode::Local;
        assert!(app.bottom_bar_text().contains("n 新建"));
    }

    #[test]
    fn v037_four_pane_focus_and_unified_resize() {
        let mut app = AppState::default();
        app.show_lyrics = true;
        app.visualizer_mode = VisualizerMode::Bars;

        // v1.5.2: Tab toggles strictly between Sidebar and Main (2 focusable panes).
        app.focus_sidebar();
        assert_eq!(app.focused_pane, FocusedPane::Sidebar);
        app.toggle_focus();
        assert_eq!(app.focused_pane, FocusedPane::Main);
        app.toggle_focus();
        assert_eq!(app.focused_pane, FocusedPane::Sidebar);

        // Spectrum width resize is strictly a NO-OP.
        let before_sb = app.sidebar_width;
        let before_lyr = app.lyrics_width;
        app.focus_spectrum();
        app.resize_width(4, 140);
        assert_eq!(app.sidebar_width, before_sb);
        assert_eq!(app.lyrics_width, before_lyr);
        assert!(app.status_message.contains("不支持调宽"));

        // Middle-row height resize (Sidebar/Main/Lyrics) moves shared row opposite to spectrum.
        app.spectrum_height = 10;
        app.focus_main();
        app.resize_height(2, 40);
        assert_eq!(app.spectrum_height, 8);
        app.focus_lyrics();
        app.resize_height(-2, 40);
        assert_eq!(app.spectrum_height, 10);

        // On Spectrum, J grows spectrum directly.
        app.focus_spectrum();
        app.resize_height(3, 40);
        assert_eq!(app.spectrum_height, 13);

        // Clamping honors minimums even with extreme deltas or small terminal.
        app.focus_sidebar();
        app.resize_width(-100, 120);
        assert_eq!(app.sidebar_width, MIN_SIDEBAR_WIDTH);
        app.focus_lyrics();
        app.resize_width(-100, 120);
        assert_eq!(app.lyrics_width, MIN_LYRICS_WIDTH);
        app.focus_main();
        app.resize_width(100, 120);
        assert_eq!(app.lyrics_width, MIN_LYRICS_WIDTH);

        let (sb, main, lyr) = AppState::compute_layout_widths(120, true, true, 50, 60);
        assert!(sb >= MIN_SIDEBAR_WIDTH);
        assert!(main >= MIN_MAIN_WIDTH);
        assert!(lyr >= MIN_LYRICS_WIDTH);
        assert_eq!(sb + main + lyr, 120);

        let (mid_h, spec_h) = AppState::compute_vertical_heights(14, true, 12);
        assert!(mid_h >= MIN_MIDDLE_HEIGHT);
        assert!(spec_h >= MIN_SPECTRUM_HEIGHT);
        assert_eq!(mid_h + spec_h, 14);

        // Marquee resets when selection changes.
        app.focus_main();
        app.selected_track = 0;
        let base = Instant::now();
        for i in 0..15u64 {
            app.tick_marquee_at(base + Duration::from_millis(i * 220));
        }
        assert!(app.marquee_offset_cols() > 0);
        app.selected_track = 1;
        app.tick_marquee_at(base + Duration::from_millis(16 * 220));
        assert_eq!(app.marquee_offset_cols(), 0);
    }

    #[test]
    fn v039_seek_is_global_and_t_cycles_sidebar_tabs() {
        let mut app = AppState::default();
        app.focus_sidebar();
        assert_eq!(app.focused_pane, FocusedPane::Sidebar);
        assert_eq!(AppState::seek_delta_ms(false, false), -5_000);
        assert_eq!(AppState::seek_delta_ms(false, true), 5_000);
        assert_eq!(AppState::seek_delta_ms(true, false), -20_000);
        assert_eq!(AppState::seek_delta_ms(true, true), 20_000);

        assert_eq!(app.sidebar_mode, SidebarMode::Discover);
        assert_eq!(app.cycle_sidebar_mode(), SidebarMode::Local);
        assert_eq!(app.cycle_sidebar_mode(), SidebarMode::Discover);
        assert!(app.context_hint().contains("t 发现/歌单"));
    }

    #[test]
    fn v0310_source_picker_modal_lifecycle() {
        let mut app = AppState::default();
        assert_eq!(app.provider_filter, ProviderFilter::KugouLite);
        app.open_source_modal();
        assert!(app.show_source_modal);
        assert_eq!(app.source_cursor, 0);

        // Wrap-around down -> Netease -> Local -> wrap back to KugouLite
        app.source_cursor = AppState::wrap_next(app.source_cursor, TOP_PROVIDERS.len());
        assert_eq!(app.source_cursor, 1);
        app.source_cursor = AppState::wrap_next(app.source_cursor, TOP_PROVIDERS.len());
        assert_eq!(app.source_cursor, 2);
        app.source_cursor = AppState::wrap_next(app.source_cursor, TOP_PROVIDERS.len());
        assert_eq!(app.source_cursor, 0);
        app.source_cursor = AppState::wrap_prev(app.source_cursor, TOP_PROVIDERS.len());
        assert_eq!(app.source_cursor, 2);
        app.source_cursor = AppState::wrap_prev(app.source_cursor, TOP_PROVIDERS.len());
        assert_eq!(app.source_cursor, 1);

        // Confirm switches provider cleanly and closes modal.
        let chosen = app.apply_selected_source();
        assert_eq!(chosen, ProviderFilter::Netease);
        assert_eq!(app.provider_filter, ProviderFilter::Netease);
        assert!(!app.show_source_modal);
        assert!(app.status_message.contains("网易云音乐"));

        // Re-open reflects newly active provider; Esc closes without changing.
        app.open_source_modal();
        assert_eq!(app.source_cursor, 1);
        app.source_cursor = 0;
        app.close_source_modal();
        assert!(!app.show_source_modal);
        assert_eq!(app.provider_filter, ProviderFilter::Netease);

        // v1.5.2: Tab strictly toggles Sidebar <-> Main.
        app.show_lyrics = true;
        app.visualizer_mode = VisualizerMode::Bars;
        app.focus_sidebar();
        app.focus_next_pane();
        assert_eq!(app.focused_pane, FocusedPane::Main);
        app.focus_next_pane();
        assert_eq!(app.focused_pane, FocusedPane::Sidebar);
    }

    #[test]
    fn v0311_restored_state_starts_paused_with_pending_seek() {
        let mut app = AppState::default();
        let mk = |p: ProviderId, id: &str, title: &str| Track {
            provider: p,
            id: id.into(),
            title: title.into(),
            artists: vec!["陈奕迅".into()],
            album: String::new(),
            album_id: None,
            duration_ms: 240_000,
            cover_url: None,
            extra: Default::default(),
        };
        let t1 = mk(ProviderId::Netease, "1", "苦瓜");
        let t2 = mk(ProviderId::KugouLite, "2", "富士山下");
        let state = PlaybackState {
            queue: vec![t1.clone(), t2.clone()],
            queue_index: Some(1),
            now_playing: Some(t2.clone()),
            position_ms: 95_000,
            main_title: "陈奕迅精选".into(),
            main_tracks: vec![t1, t2.clone()],
            sidebar_tab: "local".into(),
            active_local_playlist_id: Some("pl_eason".into()),
        };

        app.apply_playback_state(state);
        assert!(app.restored_paused);
        assert_eq!(app.restored_position_ms, 95_000);
        assert_eq!(app.pending_resume_seek_ms, Some(95_000));
        assert_eq!(app.queue_index, Some(1));
        assert_eq!(app.sidebar_mode, SidebarMode::Local);
        assert_eq!(app.main_title, "陈奕迅精选");

        // Snapshot while paused preserves restored position instead of 0.
        let snap = app.snapshot_playback_state(0);
        assert_eq!(snap.position_ms, 95_000);
        assert_eq!(snap.now_playing.as_ref().map(|t| t.id.as_str()), Some("2"));

        // Taking pending seek on Space resume clears restored_paused and yields exact offset.
        assert_eq!(app.take_pending_resume_seek(), Some(95_000));
        assert!(!app.restored_paused);
        assert_eq!(app.take_pending_resume_seek(), None);
    }

    #[test]
    fn v0311_search_source_picker_switches_and_resets_pagination() {
        let mut app = AppState::default();
        app.open_search();
        app.search_input = "陈奕迅".into();
        app.search_page = PageRequest { offset: 60, limit: DEFAULT_PAGE_SIZE };
        app.search_focus = SearchFocus::Results;
        assert_eq!(app.provider_filter, ProviderFilter::KugouLite);

        // Tab toggles cleanly between Results <-> Input.
        app.toggle_search_focus();
        assert_eq!(app.search_focus, SearchFocus::Input);
        app.toggle_search_focus();
        assert_eq!(app.search_focus, SearchFocus::Results);

        // Pressing s opens shared Source Picker layered over Search.
        app.open_source_modal();
        assert!(app.show_search);
        assert!(app.show_source_modal);
        app.source_cursor = 1; // Netease
        let next = app.apply_selected_source();
        assert_eq!(next, ProviderFilter::Netease);
        assert!(!app.show_source_modal);
        assert!(app.show_search);
        assert_eq!(app.search_page.offset, 0);
    }

    #[test]
    fn v0312_search_mode_transitions_and_mouse_hit_testing() {
        let mut app = AppState::default();
        // Empty search opens in Input mode.
        app.open_search();
        assert_eq!(app.search_focus, SearchFocus::Input);
        assert_eq!(app.search_mode_label(), "[输入中]");

        // Submitting & receiving results transitions automatically to Results/Browse mode.
        app.search_input = "苦瓜".into();
        app.search_query_dirty = true;
        let sample = Track {
            provider: ProviderId::KugouLite,
            id: "1".into(),
            title: "苦瓜".into(),
            artists: vec!["陈奕迅".into()],
            album: String::new(),
            album_id: None,
            duration_ms: 240_000,
            cover_url: None,
            extra: Default::default(),
        };
        app.apply_search_page(PagedResult {
            items: vec![SearchItem::Track(sample)],
            offset: 0,
            limit: DEFAULT_PAGE_SIZE,
            total: Some(1),
            has_more: false,
        });
        assert_eq!(app.search_focus, SearchFocus::Results);
        assert_eq!(app.search_mode_label(), "[浏览中]");

        // Reopening search with existing results lands in Results mode immediately.
        app.close_search();
        app.open_search();
        assert_eq!(app.search_focus, SearchFocus::Results);

        // Mouse hit testing & scrolled list row mapping.
        let list_rect = Rect::new(10, 5, 30, 7); // inner rows: 5 items at y=6..=10
        assert!(AppState::hit_rect(list_rect, 15, 7));
        assert!(!AppState::hit_rect(list_rect, 5, 7));
        assert_eq!(AppState::list_click_index(list_rect, 5, 0, 12), None); // border row
        assert_eq!(AppState::list_click_index(list_rect, 6, 0, 12), Some(0));
        assert_eq!(AppState::list_click_index(list_rect, 10, 0, 12), Some(4));
        // When selected=7 with inner_h=5, scroll_top=3 so first row maps to index 3.
        assert_eq!(AppState::list_click_index(list_rect, 6, 7, 12), Some(3));
        assert_eq!(AppState::list_click_index(list_rect, 10, 7, 12), Some(7));
    }

    #[test]
    fn v0313_mouse_click_preserves_scroll_offset_without_jump() {
        // Simulate page 2/3 from user report: 99 items, visible_rows=40, offset=40, selected=79.
        let total = 99usize;
        let visible_rows = 40usize;
        let initial_offset = AppState::keep_scroll_offset(0, 79, total, visible_rows);
        assert_eq!(initial_offset, 40);

        let main_rect = Rect::new(24, 3, 60, (visible_rows + 2) as u16); // inner y=4..=43
        // Clicking visual row 20 ("冬雪落落落") yields index 40 + 20 = 60.
        let clicked = AppState::list_click_index_with_offset(main_rect, 4 + 20, initial_offset, total);
        assert_eq!(clicked, Some(60));

        // Selecting index 60 MUST keep scroll offset strictly at 40 (ZERO jump!).
        let after_click_offset = AppState::keep_scroll_offset(initial_offset, 60, total, visible_rows);
        assert_eq!(after_click_offset, 40);

        // Moving above viewport scrolls up minimally; moving below scrolls down minimally.
        assert_eq!(AppState::keep_scroll_offset(40, 39, total, visible_rows), 39);
        assert_eq!(AppState::keep_scroll_offset(40, 80, total, visible_rows), 41);

        // Clicking each of the 3 sidebar tab rects switches directly to the corresponding mode.
        let tabs = [
            Rect::new(6, 3, 6, 1),   // [发现]
            Rect::new(13, 3, 4, 1),  // 本地
            Rect::new(18, 3, 4, 1),  // 账号
        ];
        let mut app = AppState::default();
        assert_eq!(AppState::sidebar_tab_at(&tabs, 8, 3), Some(SidebarMode::Discover));
        assert_eq!(AppState::sidebar_tab_at(&tabs, 14, 3), Some(SidebarMode::Local));
        assert_eq!(AppState::sidebar_tab_at(&tabs, 20, 3), Some(SidebarMode::Library));
        assert_eq!(AppState::sidebar_tab_at(&tabs, 14, 4), None);

        app.set_sidebar_mode(SidebarMode::Local);
        assert_eq!(app.sidebar_mode, SidebarMode::Local);
        app.set_sidebar_mode(SidebarMode::Library);
        assert_eq!(app.sidebar_mode, SidebarMode::Library);
        app.set_sidebar_mode(SidebarMode::Discover);
        assert_eq!(app.sidebar_mode, SidebarMode::Discover);
    }

    #[test]
    fn v0314_progress_bar_and_lyric_row_click_to_seek() {
        let bar = Rect::new(20, 1, 51, 1); // width 51 -> denom 50
        assert_eq!(AppState::progress_click_target_ms(bar, 20, 1, 200_000), Some(0));
        assert_eq!(AppState::progress_click_target_ms(bar, 45, 1, 200_000), Some(100_000));
        assert_eq!(AppState::progress_click_target_ms(bar, 70, 1, 200_000), Some(200_000));
        // Ignored when duration is 0 or click is outside bar.
        assert_eq!(AppState::progress_click_target_ms(bar, 45, 1, 0), None);
        assert_eq!(AppState::progress_click_target_ms(bar, 45, 0, 200_000), None);
        assert_eq!(AppState::progress_click_target_ms(bar, 19, 1, 200_000), None);

        let lyrics_rect = Rect::new(80, 3, 36, 12); // inner y=4..=13
        let mut targets = [None; 64];
        targets[0] = Some(12_000);
        targets[1] = Some(18_500);
        targets[2] = None; // blank / non-timed line
        assert_eq!(AppState::lyric_click_timestamp_ms(lyrics_rect, &targets, 90, 4), Some(12_000));
        assert_eq!(AppState::lyric_click_timestamp_ms(lyrics_rect, &targets, 90, 5), Some(18_500));
        assert_eq!(AppState::lyric_click_timestamp_ms(lyrics_rect, &targets, 90, 6), None);
        assert_eq!(AppState::lyric_click_timestamp_ms(lyrics_rect, &targets, 90, 3), None); // border
        assert_eq!(AppState::lyric_click_timestamp_ms(lyrics_rect, &targets, 70, 4), None); // outside
    }

    #[test]
    fn v0315_cross_page_list_filter_and_backing_index_mapping() {
        let mut app = AppState::default();
        app.main_tracks = (0..118)
            .map(|i| {
                let mut t = sample_track(&i.to_string());
                t.title = if i == 95 {
                    "Fujiyama Sunset".into()
                } else if i == 42 {
                    "fuji rain".into()
                } else {
                    format!("Track {}", i)
                };
                t.album = if i == 110 { "Mount Fuji OST".into() } else { "Album".into() };
                t
            })
            .collect();
        app.selected_track = 50;
        app.main_scroll_offset = 30;
        app.focused_pane = FocusedPane::Main;

        // Open `/` filter and match across pages 1, 2, 3 (case-insensitive title & album).
        app.open_list_filter();
        assert!(app.list_filter_active);
        assert_eq!(app.list_filter_target, FocusedPane::Main);
        for c in "FUJI".chars() {
            app.filter_push_char(c);
        }
        assert_eq!(app.selected_track, 0);
        assert_eq!(app.main_scroll_offset, 0);
        let vis = app.visible_main_track_indices();
        assert_eq!(vis, vec![42, 95, 110]);
        assert_eq!(app.real_main_track_index(0), Some(42));
        assert_eq!(app.real_main_track_index(1), Some(95));
        assert_eq!(app.real_main_track_index(2), Some(110));
        assert_eq!(app.real_main_track_index(3), None);
        assert!(app.list_filter_bar_text().contains("共 3 项"));

        // Enter commits filter for browsing while preserving query and backing index mapping.
        app.commit_list_filter();
        assert!(!app.list_filter_active);
        assert_eq!(app.visible_main_track_indices(), vec![42, 95, 110]);
        assert!(app.list_filter_bar_text().contains("筛选: FUJI"));

        // Esc clears filter and restores full 118-track list.
        app.clear_list_filter();
        assert!(app.list_filter_query.is_empty());
        assert_eq!(app.visible_main_track_indices().len(), 118);
    }

    #[test]
    fn v0315_shift_up_down_jump_10_wraps_cleanly() {
        assert_eq!(AppState::jump_next(0, 25, 10), 10);
        assert_eq!(AppState::jump_next(20, 25, 10), 5);
        assert_eq!(AppState::jump_prev(5, 25, 10), 20);
        assert_eq!(AppState::jump_prev(12, 25, 10), 2);
        assert_eq!(AppState::jump_next(0, 0, 10), 0);
        assert_eq!(AppState::jump_prev(0, 0, 10), 0);
        assert_eq!(AppState::jump_next(2, 5, 10), 2);
        assert_eq!(AppState::jump_prev(2, 5, 10), 2);
    }

    #[test]
    fn v0315_bracket_page_turn_moves_page_and_scroll_offset() {
        let mut app = AppState::default();
        app.main_tracks = (0..118).map(|i| sample_track(&i.to_string())).collect();
        app.main_visible_rows = 40;
        app.selected_track = 0;
        app.main_scroll_offset = 0;
        assert_eq!(
            AppState::page_label(app.selected_track, app.visible_main_track_indices().len(), app.main_visible_rows),
            "1/3页 · 共118项"
        );

        // Press `]` -> page 2
        app.selected_track = AppState::page_down_index(
            app.selected_track,
            app.visible_main_track_indices().len(),
            app.main_visible_rows,
        );
        app.main_scroll_offset = AppState::keep_scroll_offset(
            app.main_scroll_offset,
            app.selected_track,
            app.visible_main_track_indices().len(),
            app.main_visible_rows,
        );
        assert_eq!(app.selected_track, 40);
        assert_eq!(app.main_scroll_offset, 1);
        assert_eq!(
            AppState::page_label(app.selected_track, app.visible_main_track_indices().len(), app.main_visible_rows),
            "2/3页 · 共118项"
        );

        // Press `[` -> back to page 1
        app.selected_track = AppState::page_up_index(app.selected_track, app.main_visible_rows);
        app.main_scroll_offset = AppState::keep_scroll_offset(
            app.main_scroll_offset,
            app.selected_track,
            app.visible_main_track_indices().len(),
            app.main_visible_rows,
        );
        assert_eq!(app.selected_track, 0);
        assert_eq!(app.main_scroll_offset, 0);
        assert_eq!(
            AppState::page_label(app.selected_track, app.visible_main_track_indices().len(), app.main_visible_rows),
            "1/3页 · 共118项"
        );
    }

    #[test]
    fn v100_vim_jump_and_row_number_formatting() {
        assert_eq!(AppState::format_row_number(1, 9), "1 ");
        assert_eq!(AppState::format_row_number(1, 118), "  1 ");
        assert_eq!(AppState::format_row_number(42, 118), " 42 ");
        assert_eq!(AppState::format_row_number(118, 118), "118 ");

        let mut app = AppState::default();
        app.main_tracks = (0..118).map(|i| sample_track(&i.to_string())).collect();
        app.focused_pane = FocusedPane::Main;
        app.open_jump_prompt();
        app.jump_input = "42".into();
        assert!(app.apply_jump_prompt().is_none());
        assert_eq!(app.selected_track, 41);

        app.jump_to_last();
        assert_eq!(app.selected_track, 117);
        app.jump_to_first();
        assert_eq!(app.selected_track, 0);

        // Queue modal jump
        app.queue = (0..25).map(|i| sample_track(&i.to_string())).collect();
        app.show_queue_modal = true;
        app.open_jump_prompt();
        app.jump_input = "99".into(); // clamps to last
        app.apply_jump_prompt();
        assert_eq!(app.queue_cursor, 24);
        app.show_queue_modal = false;

        // Sidebar jump
        app.charts = (0..10)
            .map(|i| Playlist {
                provider: ProviderId::KugouLite,
                id: format!("c{}", i),
                name: format!("Chart {}", i),
                cover_url: None,
                description: None,
                track_count: Some(10),
                creator: None,
                is_chart: true,
                extra: Default::default(),
            })
            .collect();
        app.expanded_groups.insert(DiscoverGroup::Charts);
        app.focused_pane = FocusedPane::Sidebar;
        app.open_jump_prompt();
        app.jump_input = "5".into();
        app.apply_jump_prompt();
        assert_eq!(app.selected_sidebar, 4);

        // Search cross-page global `:N` jump
        app.show_search = true;
        app.search_page = PageRequest::new(0, 40);
        app.search_total = Some(120);
        app.search_results = (0..40).map(|i| SearchItem::Track(sample_track(&i.to_string()))).collect();
        app.open_jump_prompt();
        app.jump_input = "85".into();
        let req = app.apply_jump_prompt().expect("should fetch page 3");
        assert_eq!(req.offset, 80);
        assert_eq!(req.limit, 40);
        assert_eq!(app.pending_search_jump_in_page, Some(4));
    }

    #[test]
    fn v100_search_dynamic_page_size_and_continuous_cross_page_scroll() {
        let mut app = AppState::default();
        app.search_visible_rows = 42;
        assert_eq!(app.effective_search_page_size(), 42);
        app.search_visible_rows = 5;
        assert_eq!(app.effective_search_page_size(), 10);
        app.search_visible_rows = 80;
        assert_eq!(app.effective_search_page_size(), 50);

        // Page 1 last item -> Down triggers Page 2 first item
        app.search_visible_rows = 40;
        app.search_page = PageRequest::new(0, 40);
        app.search_total = Some(100);
        app.search_has_more = true;
        app.search_results = (0..40).map(|i| SearchItem::Track(sample_track(&i.to_string()))).collect();
        app.selected_search = 39;
        let next = app.search_step_down().expect("should load page 2");
        assert_eq!(next.offset, 40);
        assert!(!app.pending_search_select_last);

        // Apply page 2 -> lands on index 0
        app.apply_search_page(PagedResult {
            items: (40..80).map(|i| SearchItem::Track(sample_track(&i.to_string()))).collect(),
            offset: 40,
            limit: 40,
            total: Some(100),
            has_more: true,
        });
        assert_eq!(app.selected_search, 0);

        // Page 2 first item -> Up triggers Page 1 last item
        let prev = app.search_step_up().expect("should load page 1");
        assert_eq!(prev.offset, 0);
        assert!(app.pending_search_select_last);

        app.apply_search_page(PagedResult {
            items: (0..40).map(|i| SearchItem::Track(sample_track(&i.to_string()))).collect(),
            offset: 0,
            limit: 40,
            total: Some(100),
            has_more: true,
        });
        assert_eq!(app.selected_search, 39);
    }

    #[test]
    fn v101_hash_toggles_only_focused_list_line_numbers() {
        let mut app = AppState::default();
        assert!(app.show_nums_sidebar && app.show_nums_main && app.show_nums_search && app.show_nums_queue);

        app.focused_pane = FocusedPane::Sidebar;
        assert!(app.toggle_focused_line_numbers());
        assert!(!app.show_nums_sidebar);
        assert!(app.show_nums_main && app.show_nums_search && app.show_nums_queue);
        assert_eq!(app.status_message, "侧边栏行号: 关闭");

        app.focused_pane = FocusedPane::Main;
        assert!(app.toggle_focused_line_numbers());
        assert!(!app.show_nums_sidebar && !app.show_nums_main);
        assert!(app.show_nums_search && app.show_nums_queue);
        assert_eq!(app.status_message, "主列表行号: 关闭");

        app.show_search = true;
        assert!(app.toggle_focused_line_numbers());
        assert!(!app.show_nums_search);
        assert!(app.show_nums_queue);
        assert_eq!(app.status_message, "搜索结果行号: 关闭");
        app.show_search = false;

        app.show_queue_modal = true;
        assert!(app.toggle_focused_line_numbers());
        assert!(!app.show_nums_queue);
        assert_eq!(app.status_message, "播放队列行号: 关闭");
        app.show_queue_modal = false;

        // Toggling again restores Main only.
        app.focused_pane = FocusedPane::Main;
        assert!(app.toggle_focused_line_numbers());
        assert!(app.show_nums_main);
        assert!(!app.show_nums_sidebar && !app.show_nums_search && !app.show_nums_queue);
    }

    #[test]
    fn v102_volume_bar_click_mute_toggle_and_wheel_clamp() {
        let bar = Rect::new(80, 1, 6, 1); // width 6 -> cols 80..=85
        assert_eq!(AppState::volume_click_target(bar, 80, 1), Some(0.0));
        let mid = AppState::volume_click_target(bar, 83, 1).unwrap();
        assert!((mid - 0.6).abs() < 0.01);
        assert_eq!(AppState::volume_click_target(bar, 85, 1), Some(1.0));
        assert_eq!(AppState::volume_click_target(bar, 79, 1), None);
        assert_eq!(AppState::volume_click_target(bar, 82, 0), None);

        let mut app = AppState::default();
        // Mute from 0.65 -> saves 0.65 and returns 0.0
        let muted = app.toggle_mute_volume(0.65);
        assert_eq!(muted, 0.0);
        assert_eq!(app.status_message, "已静音");
        // Unmute from 0.0 -> restores 0.65
        let restored = app.toggle_mute_volume(0.0);
        assert!((restored - 0.65).abs() < 0.001);
        assert_eq!(app.status_message, "音量: 65%");
        // Wheel adjust clamp
        assert_eq!((0.98f32 + 0.05).clamp(0.0, 1.0), 1.0);
        assert_eq!((0.02f32 - 0.05).clamp(0.0, 1.0), 0.0);

        // Top-right status box hit-testing for quality_area and playback_mode_area
        let q_area = Rect::new(66, 1, 3, 1);
        let m_area = Rect::new(89, 1, 10, 1);
        assert!(AppState::hit_rect(q_area, 67, 1));
        assert!(!AppState::hit_rect(q_area, 70, 1));
        assert!(!app.show_quality_modal);
        app.open_quality_modal();
        assert!(app.show_quality_modal);
        app.close_quality_modal();

        assert!(AppState::hit_rect(m_area, 92, 1));
        assert!(!AppState::hit_rect(m_area, 99, 1));
        let before_mode = app.playback_mode;
        app.cycle_playback_mode();
        assert_ne!(app.playback_mode, before_mode);
    }

    #[test]
    fn v103_transport_buttons_hit_testing_and_no_seek_overlap() {
        let mut areas = LayoutAreas::default();
        // Simulated top-center inner box at x=20, y=1, width=50
        areas.prev_btn_area = Rect::new(20, 1, 2, 1);
        areas.play_pause_btn_area = Rect::new(23, 1, 1, 1);
        areas.next_btn_area = Rect::new(25, 1, 2, 1);
        areas.progress_bar = Rect::new(29, 1, 41, 1);

        // Verify symmetric equal display width for paused/playing transport glyphs
        use unicode_width::UnicodeWidthStr;
        let paused_bar = "|< ▶ >|";
        let playing_bar = "|< ‖ >|";
        assert_eq!(paused_bar.width(), playing_bar.width());
        assert_eq!(paused_bar.width(), 7);
        assert_eq!("▶".width(), "‖".width());
        assert_eq!("▶".width(), 1);

        // Button hits
        assert!(AppState::hit_rect(areas.prev_btn_area, 20, 1));
        assert!(AppState::hit_rect(areas.play_pause_btn_area, 23, 1));
        assert!(AppState::hit_rect(areas.next_btn_area, 25, 1));

        // Clicking any button never hits progress_bar seek area
        assert_eq!(AppState::progress_click_target_ms(areas.progress_bar, 20, 1, 180_000), None);
        assert_eq!(AppState::progress_click_target_ms(areas.progress_bar, 23, 1, 180_000), None);
        assert_eq!(AppState::progress_click_target_ms(areas.progress_bar, 25, 1, 180_000), None);
        assert_eq!(AppState::progress_click_target_ms(areas.progress_bar, 28, 1, 180_000), None);
        // Clicking the gauge area still seeks accurately
        assert_eq!(AppState::progress_click_target_ms(areas.progress_bar, 29, 1, 180_000), Some(0));
        assert_eq!(AppState::progress_click_target_ms(areas.progress_bar, 69, 1, 180_000), Some(180_000));

        // Queue prev/next navigation logic triggered by prev/next button clicks
        let mut app = AppState::default();
        app.queue = vec![
            sample_track("t1"),
            sample_track("t2"),
        ];
        app.queue_index = Some(0);
        let next = app.next_queue_track().unwrap();
        assert_eq!(next.id, "t2");
        let prev = app.prev_queue_track().unwrap();
        assert_eq!(prev.id, "t1");
    }

    #[test]
    fn v105_drag_to_seek_commits_on_release_and_volume_drag() {
        let mut app = AppState::default();
        let bar = Rect::new(20, 1, 101, 1); // cols 20..=120 -> 1% per column
        let dur = 200_000u64;

        // Track actual committed seek calls separately from preview state
        let mut committed_seek: Option<u64> = None;

        // Down at 20% (col 40) -> enters drag preview, NO seek committed yet
        assert!(app.start_progress_drag(bar, 40, 1, dur));
        assert_eq!(app.dragging_progress, Some(40_000));
        assert_eq!(committed_seek, None);

        // Drag to 75% (col 95) -> updates preview, STILL no seek committed
        assert!(app.update_progress_drag(bar, 95, dur));
        assert_eq!(app.dragging_progress, Some(150_000));
        assert_eq!(committed_seek, None);

        // Up at 75% (col 95) -> clears preview and commits seek to 75%
        committed_seek = app.commit_progress_drag(bar, 95, dur);
        assert_eq!(app.dragging_progress, None);
        assert_eq!(committed_seek, Some(150_000));

        // Volume bar drag clamping past edges
        let vbar = Rect::new(80, 1, 6, 1);
        assert!(app.start_volume_drag(vbar, 81, 1));
        assert!(app.dragging_volume.is_some());
        assert!(app.update_volume_drag(vbar, 200)); // clamped to 1.0
        assert_eq!(app.dragging_volume, Some(1.0));
        let final_vol = app.commit_volume_drag(vbar, 0).unwrap(); // clamped to 0.0
        assert_eq!(final_vol, 0.0);
        assert_eq!(app.dragging_volume, None);
    }

    #[test]
    fn v110_hover_hit_testing_and_clear_on_leave() {
        let mut app = AppState::default();
        let mut areas = LayoutAreas::default();
        areas.source_box = Rect::new(8, 0, 12, 1);
        areas.top_nav_tabs[0] = Rect::new(28, 0, 6, 1);
        areas.top_nav_tabs[2] = Rect::new(49, 0, 6, 1);
        areas.account_badge_area = Rect::new(98, 0, 14, 1);
        areas.play_pause_btn_area = Rect::new(59, 32, 1, 1);
        areas.main = Rect::new(24, 1, 56, 20);
        areas.main_offset = 10;

        assert_eq!(app.update_hover(&areas, 10, 0), Some(HoverTarget::SourcePill));
        assert_eq!(app.update_hover(&areas, 30, 0), Some(HoverTarget::NavTab(0)));
        assert_eq!(app.update_hover(&areas, 51, 0), Some(HoverTarget::NavTab(2)));
        assert_eq!(app.update_hover(&areas, 100, 0), Some(HoverTarget::AccountBadge));
        assert_eq!(app.update_hover(&areas, 59, 32), Some(HoverTarget::PlayPauseBtn));
        // Main row skips border + column header (y=1 border, y=2 header, y=3 first row)
        assert_eq!(app.update_hover(&areas, 30, 2), None);
        assert_eq!(app.update_hover(&areas, 30, 3), Some(HoverTarget::MainRow(10)));
        // Leaving all hit areas clears hover cleanly
        assert_eq!(app.update_hover(&areas, 200, 200), None);
        assert_eq!(app.hovered_target, None);
    }

    #[test]
    fn v112_marquee_rate_limited_by_wall_clock() {
        let mut app = AppState::default();
        app.focused_pane = FocusedPane::Main;
        app.selected_track = 0;
        let t0 = Instant::now();
        app.tick_marquee_at(t0);
        let initial_tick = app.marquee_raw_tick;

        // Simulate 100 rapid mouse-move wakeups within < 200ms -> zero acceleration!
        for i in 1..=100u64 {
            app.tick_marquee_at(t0 + Duration::from_millis(i));
        }
        assert_eq!(app.marquee_raw_tick, initial_tick);

        // Once >= 220ms elapses, exactly 1 step advances.
        app.tick_marquee_at(t0 + Duration::from_millis(220));
        assert_eq!(app.marquee_raw_tick, initial_tick + 1);
    }

    #[test]
    fn v141_sync_and_apply_session_roundtrips_all_state() {
        let mut app = AppState::default();
        app.quality = Quality::Lossless;
        app.playback_mode = PlaybackMode::Shuffle;
        app.visualizer_mode = VisualizerMode::Circle;
        app.provider_filter = ProviderFilter::Netease;
        app.show_lyrics = false;
        app.sidebar_mode = SidebarMode::Local;
        app.cross_source_fallback = false;
        app.kugou_auto_claim_daily_vip = false;
        app.mpris_cover_art = false;
        app.theme_mode = sonata_core::ThemeMode::Ansi;
        app.icon_style = sonata_core::IconStyle::Unicode;
        app.spectrum_height = 14;
        app.sidebar_width = 28;
        app.lyrics_width = 44;
        app.show_nums_sidebar = false;
        app.show_nums_main = false;
        app.show_nums_search = true;
        app.show_nums_queue = false;
        app.last_nonzero_volume = 0.72;

        let mut store = sonata_core::SessionStore::default();
        app.sync_to_session(&mut store, 0.0); // muted
        let raw = serde_json::to_string(&store).unwrap();
        let decoded: sonata_core::SessionStore = serde_json::from_str(&raw).unwrap();

        let mut restored = AppState::default();
        let eff_vol = restored.apply_session(&decoded);
        assert_eq!(eff_vol, 0.0);
        assert!((restored.last_nonzero_volume - 0.72).abs() < 1e-6);
        assert_eq!(restored.quality, Quality::Lossless);
        assert_eq!(restored.playback_mode, PlaybackMode::Shuffle);
        assert_eq!(restored.visualizer_mode, VisualizerMode::Circle);
        assert_eq!(restored.provider_filter, ProviderFilter::Netease);
        assert!(!restored.show_lyrics);
        assert_eq!(restored.sidebar_mode, SidebarMode::Local);
        assert!(!restored.cross_source_fallback);
        assert!(!restored.kugou_auto_claim_daily_vip);
        assert!(!restored.mpris_cover_art);
        assert_eq!(restored.theme_mode, sonata_core::ThemeMode::Ansi);
        assert_eq!(restored.icon_style, sonata_core::IconStyle::Unicode);
        assert_eq!(restored.spectrum_height, 14);
        assert_eq!(restored.sidebar_width, 28);
        assert_eq!(restored.lyrics_width, 44);
        assert!(!restored.show_nums_sidebar);
        assert!(!restored.show_nums_main);
        assert!(restored.show_nums_search);
        assert!(!restored.show_nums_queue);
    }

    #[test]
    fn v151_lyric_scroll_eases_monotonically_and_snaps_on_track_or_seek() {
        let mut app = AppState::default();
        app.now_playing = Some(Track { id: "1".into(), provider: ProviderId::Netease, title: "SongA".into(), artists: vec!["A".into()], album: "Al".into(), album_id: None, duration_ms: 180_000, cover_url: None, extra: Default::default() });
        app.lyrics = (0..10)
            .map(|i| LyricLine {
                timestamp_ms: i * 5000,
                text: format!("Line {}", i),
            })
            .collect();
        let t0 = Instant::now();
        app.tick_lyric_scroll_at(0, t0);
        assert_eq!(app.lyric_scroll_pos, 0.0);

        // Advance active line from 0 -> 1: should ease monotonically upward without overshooting.
        let mut prev = app.lyric_scroll_pos;
        for step in 1..=20 {
            app.tick_lyric_scroll_at(5500, t0 + Duration::from_millis(step * 16));
            assert!(app.lyric_scroll_pos >= prev);
            assert!(app.lyric_scroll_pos <= 1.0);
            prev = app.lyric_scroll_pos;
        }
        assert!(app.lyric_scroll_pos > 0.85, "expected near-settled ease: {}", app.lyric_scroll_pos);

        // Large seek (1 -> 8) snaps immediately.
        app.tick_lyric_scroll_at(41_000, t0 + Duration::from_millis(400));
        assert_eq!(app.lyric_scroll_pos, 8.0);

        // Track change snaps immediately.
        app.now_playing = Some(Track { id: "2".into(), provider: ProviderId::Netease, title: "SongB".into(), artists: vec!["B".into()], album: "Al".into(), album_id: None, duration_ms: 180_000, cover_url: None, extra: Default::default() });
        app.tick_lyric_scroll_at(0, t0 + Duration::from_millis(416));
        assert_eq!(app.lyric_scroll_pos, 0.0);
    }

    #[test]
    fn v144_queue_filter_maps_real_indices_and_removes_exact_item() {
        let mk = |id: &str, title: &str, artist: &str, album: &str| Track {
            provider: ProviderId::Netease,
            id: id.into(),
            title: title.into(),
            artists: vec![artist.into()],
            album: album.into(),
            album_id: None,
            duration_ms: 180_000,
            cover_url: None,
            extra: Default::default(),
        };
        let mut app = AppState::default();
        app.queue = vec![
            mk("1", "我什么都没有", "陈奕迅", "我的快乐时代"),
            mk("2", "晴天", "周杰伦", "叶惠美"),
            mk("3", "我的快乐时代", "陈奕迅", "我的快乐时代"),
        ];
        app.queue_index = Some(0);
        app.open_queue_modal();
        app.open_queue_filter();
        for ch in "快乐".chars() {
            app.queue_filter_push_char(ch);
        }
        let vis = app.visible_queue_indices();
        assert_eq!(vis, vec![0, 2]);
        app.queue_cursor = 1;
        assert_eq!(app.selected_queue_real_index(), Some(2));
        // Removing cursor 1 in filtered view must remove real index 2 ("我的快乐时代").
        app.remove_filtered_queue_at_cursor();
        assert_eq!(app.queue.len(), 2);
        assert_eq!(app.queue[0].id, "1");
        assert_eq!(app.queue[1].id, "2");
        // Filter by artist/album case-insensitively.
        app.clear_queue_filter();
        assert!(app.queue_filter_query.is_empty());
        assert_eq!(app.visible_queue_indices(), vec![0, 1]);
        app.queue_filter_push_char('叶');
        assert_eq!(app.visible_queue_indices(), vec![1]);
    }

    #[test]
    fn v142_hover_updates_target_and_bottom_bar_hint_without_clobber() {
        let mut app = AppState::default();
        let mut areas = LayoutAreas::default();
        areas.source_box = Rect::new(2, 0, 14, 1);
        areas.playback_mode_area = Rect::new(90, 32, 10, 1);
        areas.main = Rect::new(24, 2, 50, 20);
        areas.cache_modal = Rect::new(30, 8, 50, 14);
        areas.cache_modal_actions[3] = Rect::new(32, 14, 46, 1);

        // Hover over source pill shows hover hint in bottom bar.
        assert_eq!(app.update_hover(&areas, 6, 0), Some(HoverTarget::SourcePill));
        assert!(app.bottom_bar_text().contains("点击切换"));

        // Idle expiry check & apply_session must not clobber hovered target/hint.
        app.expire_status_if_due();
        let _ = app.apply_session(&sonata_core::SessionStore::default());
        assert_eq!(app.hovered_target, Some(HoverTarget::SourcePill));
        assert!(app.bottom_bar_text().contains("点击切换"));

        // Modal open blocks background hover and highlights modal action hint.
        app.show_cache_modal = true;
        assert_eq!(app.update_hover(&areas, 6, 0), None);
        assert_eq!(app.update_hover(&areas, 40, 14), Some(HoverTarget::CacheAction(3)));
        assert!(app.bottom_bar_text().contains("自动换源"));
    }

    #[test]
    fn v114_modal_blocks_background_hover_and_tracks_modal_rows() {
        let mut app = AppState::default();
        let mut areas = LayoutAreas::default();
        areas.main = Rect::new(24, 2, 60, 25);
        areas.main_offset = 0;
        areas.quality_modal = Rect::new(30, 8, 50, 10);
        areas.quality_modal_rows = [
            Rect::new(32, 10, 46, 1),
            Rect::new(32, 11, 46, 1),
            Rect::new(32, 12, 46, 1),
            Rect::new(32, 13, 46, 1),
        ];

        // Without modal, hovering row 21 behind modal position hits MainRow
        assert!(matches!(app.update_hover(&areas, 35, 18), Some(HoverTarget::MainRow(_))));

        // With QualityPicker open, background Main rows MUST NOT hover!
        app.show_quality_modal = true;
        assert!(app.has_modal_open());
        assert_eq!(app.update_hover(&areas, 35, 18), None);
        assert_eq!(app.update_hover(&areas, 35, 11), Some(HoverTarget::ModalRow(1)));

        // With SourcePicker open, background Main rows MUST NOT hover!
        app.show_quality_modal = false;
        app.show_source_modal = true;
        areas.source_modal = Rect::new(40, 10, 38, 8);
        areas.source_modal_rows = [
            Rect::new(42, 12, 34, 1),
            Rect::new(42, 13, 34, 1),
            Rect::new(42, 14, 34, 1),
        ];
        assert_eq!(app.update_hover(&areas, 25, 18), None);
        assert_eq!(app.update_hover(&areas, 44, 13), Some(HoverTarget::ModalRow(1)));
    }

    #[test]
    fn v161_provider_switch_clears_all_sidebar_caches() {
        let mut app = AppState::default();
        app.provider_filter = ProviderFilter::Netease;
        app.charts = vec![Playlist {
            provider: ProviderId::Netease,
            id: "ne_c1".into(),
            name: "网易飙升榜".into(),
            cover_url: None,
            description: None,
            track_count: Some(100),
            creator: None,
            is_chart: true,
            extra: Default::default(),
        }];
        app.recommended_playlists = vec![Playlist {
            provider: ProviderId::Netease,
            id: "ne_r1".into(),
            name: "网易推荐歌单".into(),
            cover_url: None,
            description: None,
            track_count: Some(30),
            creator: None,
            is_chart: false,
            extra: Default::default(),
        }];
        app.library_playlists = vec![Playlist {
            provider: ProviderId::Netease,
            id: "ne_l1".into(),
            name: "网易我的歌单".into(),
            cover_url: None,
            description: None,
            track_count: Some(10),
            creator: None,
            is_chart: false,
            extra: Default::default(),
        }];
        app.recommended_loaded = true;
        app.library_loaded = true;
        app.expanded_groups.insert(DiscoverGroup::Recommended);
        app.expanded_groups.insert(DiscoverGroup::Charts);
        app.selected_sidebar = 3;
        app.sidebar_scroll_offset = 2;

        // Switch via Source Picker (`s`) to Kugou Lite (index 0 in TOP_PROVIDERS).
        let kg_idx = TOP_PROVIDERS.iter().position(|&p| p == ProviderFilter::KugouLite).unwrap();
        app.source_cursor = kg_idx;
        let next = app.apply_selected_source();
        assert_eq!(next, ProviderFilter::KugouLite);
        assert!(app.charts.is_empty());
        assert!(app.recommended_playlists.is_empty());
        assert!(app.library_playlists.is_empty());
        assert!(!app.recommended_loaded);
        assert!(!app.library_loaded);
        assert!(app.expanded_groups.is_empty());
        assert_eq!(app.selected_sidebar, 0);
        assert_eq!(app.sidebar_scroll_offset, 0);
        // Stale NetEase async event must be rejected.
        assert!(!app.should_accept_provider_event(ProviderFilter::Netease));
        assert!(app.should_accept_provider_event(ProviderFilter::KugouLite));
    }

    #[test]
    fn v192_queue_filter_matches_pinyin_and_preserves_real_index() {
        let mut app = AppState::default();
        let mut t1 = sample_track("1");
        t1.title = "稻香".into();
        let mut t2 = sample_track("2");
        t2.title = "晴天".into();
        t2.artists = vec!["周杰伦".into()];
        let mut t3 = sample_track("3");
        t3.title = "七里香".into();
        app.queue = vec![t1, t2, t3];
        app.queue_filter_query = "qt".into();
        let vis = app.visible_queue_indices();
        assert_eq!(vis, vec![1]);
        app.queue_cursor = 0;
        assert_eq!(app.selected_queue_real_index(), Some(1));

        app.queue_filter_query = "qilixiang".into();
        assert_eq!(app.visible_queue_indices(), vec![2]);
        assert_eq!(app.selected_queue_real_index(), Some(2));
    }

    #[test]
    fn v194_stale_lyrics_events_are_strictly_discarded() {
        let mut app = AppState::default();
        let g1 = app.next_playback_generation();
        let mut t1 = sample_track("song_a");
        t1.provider = ProviderId::Local;
        t1.title = "一丝不挂".into();
        app.commit_started_track(t1.clone(), None, Some(Vec::new()), "playing A".into());

        // Rapid switch to song B before song A's async lyrics return.
        let g2 = app.next_playback_generation();
        let mut t2 = sample_track("song_b");
        t2.provider = ProviderId::Local;
        t2.title = "斯德哥尔摩情人".into();
        app.commit_started_track(t2.clone(), None, Some(Vec::new()), "playing B".into());

        let wrong_lines = vec![LyricLine { timestamp_ms: 0, text: "一丝不挂".into() }];
        let right_lines = vec![LyricLine { timestamp_ms: 0, text: "斯德哥尔摩情人".into() }];

        // Stale generation & wrong track must be rejected.
        assert!(!app.apply_lyrics_if_current(g1, ProviderId::Local, "song_a", wrong_lines.clone()));
        assert!(!app.apply_lyrics_if_current(g2, ProviderId::Local, "song_a", wrong_lines.clone()));
        assert!(!app.apply_lyrics_if_current(g2, ProviderId::Netease, "song_b", wrong_lines));
        assert!(app.lyrics.is_empty());

        // Exact (generation, provider, track_id) must be accepted.
        assert!(app.apply_lyrics_if_current(g2, ProviderId::Local, "song_b", right_lines));
        assert_eq!(app.lyrics.len(), 1);
        assert_eq!(app.lyrics[0].text, "斯德哥尔摩情人");
        assert!(!app.should_accept_started_track(g1));
        assert!(app.should_accept_started_track(g2));
    }
    #[test]
    fn v198_shuffle_prev_uses_play_history_stack() {
        let mut app = AppState::default();
        let tracks: Vec<Track> = (0..10).map(|i| sample_track(&format!("t{}", i))).collect();
        app.set_queue_and_select(tracks.clone(), 0);
        app.playback_mode = PlaybackMode::Shuffle;

        // Empty history stays on current track (no surprise random jump).
        assert_eq!(app.prev_queue_track().unwrap().id, "t0");

        let mut visited = vec!["t0".to_string()];
        for _ in 0..4 {
            let next = app.next_queue_track().unwrap();
            visited.push(next.id);
        }
        // Walking backward must return exact previously played tracks in reverse order.
        for expected in visited.iter().rev().skip(1) {
            assert_eq!(app.prev_queue_track().unwrap().id, *expected);
        }
        // History is now exhausted, stays on current track t0.
        assert_eq!(app.prev_queue_track().unwrap().id, "t0");

        // Cap check at MAX_PLAY_HISTORY.
        for i in 0..(AppState::MAX_PLAY_HISTORY + 50) {
            app.push_play_history(i % tracks.len());
        }
        assert!(app.play_history.len() <= AppState::MAX_PLAY_HISTORY);

        // Replacing queue clears history.
        let other: Vec<Track> = (0..3).map(|i| sample_track(&format!("other_{}", i))).collect();
        app.set_queue_and_select(other, 0);
        assert!(app.play_history.is_empty());

        // Removing a queue item shifts/prunes indices cleanly.
        let q: Vec<Track> = (0..5).map(|i| sample_track(&format!("q{}", i))).collect();
        app.set_queue_and_select(q, 2);
        app.play_history = vec![0, 1, 3, 4];
        app.queue_cursor = 1;
        app.remove_queue_at_cursor();
        assert_eq!(app.play_history, vec![0, 2, 3]);
    }

    #[test]
    fn v198_failed_track_switch_preserves_lyrics_and_rejects_stale_async() {
        let mut app = AppState::default();
        let t366 = sample_track("366");
        let t367 = sample_track("367");
        let l366 = vec![LyricLine {
            timestamp_ms: 0,
            text: "达尔文 Live 歌词".into(),
        }];
        let g1 = app.next_playback_generation();
        assert!(app.should_accept_started_track(g1));
        app.commit_started_track(t366.clone(), None, Some(l366.clone()), "playing 366".into());
        assert_eq!(app.lyrics.len(), 1);
        assert_eq!(app.lyrics[0].text, "达尔文 Live 歌词");

        // Simulate attempting to play track 367 (bumps generation), which then fails to resolve.
        // Lyrics are NOT eagerly cleared before TrackReady is accepted!
        let g2 = app.next_playback_generation();
        assert_eq!(app.now_playing.as_ref().unwrap().id, "366");
        assert_eq!(app.lyrics[0].text, "达尔文 Live 歌词");

        // Stale async lyrics arriving for failed track 367 must be rejected.
        let applied = app.apply_lyrics_if_current(
            g2,
            t367.provider,
            &t367.id,
            vec![LyricLine {
                timestamp_ms: 0,
                text: "wrong lyrics".into(),
            }],
        );
        assert!(!applied);
        assert_eq!(app.lyrics[0].text, "达尔文 Live 歌词");
    }

    #[test]
    fn v198_auto_skip_advances_safely_and_preserves_lyrics() {
        let mut app = AppState::default();
        let tracks: Vec<Track> = (0..4).map(|i| sample_track(&format!("s{}", i))).collect();
        app.set_queue_and_select(tracks, 0);
        let l0 = vec![LyricLine {
            timestamp_ms: 0,
            text: "正在播放的歌词".into(),
        }];
        let _g = app.next_playback_generation();
        app.commit_started_track(sample_track("s0"), None, Some(l0), "ok".into());

        // Consecutive skips advance cleanly up to queue.len() - 1 (3 skips for 4 tracks).
        let (t1, c1) = app.next_skip_target(PlayDirection::Next, 0).unwrap();
        assert_eq!(t1.id, "s1");
        assert_eq!(c1, 1);
        assert_eq!(app.lyrics[0].text, "正在播放的歌词");

        let (t2, c2) = app.next_skip_target(PlayDirection::Next, c1).unwrap();
        assert_eq!(t2.id, "s2");
        assert_eq!(c2, 2);

        let (t3, c3) = app.next_skip_target(PlayDirection::Next, c2).unwrap();
        assert_eq!(t3.id, "s3");
        assert_eq!(c3, 3);

        // Halts safely on all-unplayable queue instead of infinite-looping.
        assert!(app.next_skip_target(PlayDirection::Next, c3).is_none());
        // Manual clicks never auto-skip.
        assert!(app.next_skip_target(PlayDirection::Manual, 0).is_none());
        // Original playing track lyrics remain intact throughout failed skips.
        assert_eq!(app.lyrics[0].text, "正在播放的歌词");

        // Also verify Shuffle auto-skip does NOT pollute play_history with the skipped track.
        let mut s_app = AppState::default();
        let big_q: Vec<Track> = (0..6).map(|i| sample_track(&format!("q{}", i))).collect();
        s_app.set_queue_and_select(big_q, 0);
        s_app.playback_mode = PlaybackMode::Shuffle;
        let _ = s_app.next_queue_track().unwrap(); // history: [0]
        assert_eq!(s_app.play_history, vec![0]);
        let (_skipped_next, _) = s_app.next_skip_target(PlayDirection::Next, 0).unwrap();
        // The skipped song did not enter the history stack.
        assert_eq!(s_app.play_history, vec![0]);
    }

    #[test]
    fn stop_invalidates_queued_playback_and_lyric_results() {
        let mut app = AppState::default();
        let request = app.next_playback_generation();
        app.playback_pending = true;
        app.cancel_playback_request();
        assert!(!app.playback_pending);
        assert!(!app.should_accept_started_track(request));
        assert!(!app.should_accept_lyrics(request, ProviderId::Local, "old"));
    }

    #[test]
    fn two_track_shuffle_alternates_and_history_is_reversible() {
        let mut app = AppState::default();
        app.set_queue_and_select(vec![sample_track("a"), sample_track("b")], 0);
        app.playback_mode = PlaybackMode::Shuffle;
        assert_eq!(app.next_queue_track().unwrap().id, "b");
        assert_eq!(app.next_queue_track().unwrap().id, "a");
        assert_eq!(app.prev_queue_track().unwrap().id, "b");
    }

    #[test]
    fn unavailable_track_scan_visits_each_alternative_once() {
        for mode in [PlaybackMode::RepeatOne, PlaybackMode::Shuffle] {
            let mut app = AppState::default();
            app.set_queue_and_select((0..6).map(|n| sample_track(&n.to_string())).collect(), 4);
            app.playback_mode = mode;
            for (attempt, expected) in ["5", "0", "1", "2", "3"].into_iter().enumerate() {
                assert_eq!(app.next_skip_target(PlayDirection::Next, attempt).unwrap().0.id, expected);
            }
            assert!(app.next_skip_target(PlayDirection::Next, 5).is_none());
            assert!(app.play_history.is_empty());
        }
    }

}
