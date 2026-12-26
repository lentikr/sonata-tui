mod app;
mod mpris;
mod persistence;
mod theme;
mod ui;
mod viewport;

use anyhow::Result;
use crossterm::{
    event::{DisableMouseCapture, EnableMouseCapture, Event, EventStream, KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use futures::StreamExt;
use ratatui::{backend::CrosstermBackend, Terminal};
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

use sonata_audio::AudioPlayer;
use sonata_core::{
    Album, CacheManager, LocalLibrary, LyricLine, MusicProvider, PageRequest, PagedResult, PlaybackState, Playlist, ProviderId,
    ProviderSession, QrPollResult, QrSession, QrStatus, SearchItem, SearchKind, SessionStore,
    Track,
};
use sonata_provider_kugou_lite::KugouLiteProvider;
use sonata_provider_local::LocalProvider;
use sonata_provider_netease::NeteaseProvider;
use std::sync::OnceLock;

use crate::app::{
    PlayDirection,
    AppState, FocusedPane, PlaylistInputMode, PlaylistModalState, ProviderFilter, SearchFocus,
    CollectionRef, SidebarEntry, SidebarMode,
};
use crate::mpris::{MprisCommand, MprisHandle, MprisState};

const VERSION: &str = env!("CARGO_PKG_VERSION");

static LOCAL_PROVIDER: OnceLock<Arc<LocalProvider>> = OnceLock::new();

fn local_provider() -> Arc<LocalProvider> {
    LOCAL_PROVIDER
        .get_or_init(|| Arc::new(LocalProvider::new(Vec::new())))
        .clone()
}

fn refresh_local_views(app: &mut AppState, local: &LocalProvider) -> usize {
    let (_all, albums, artists, folders) = local.view_groups();
    let count = local.track_count();
    app.local_albums = albums;
    app.local_artists = artists;
    app.local_folders = folders;
    count
}

fn expand_tilde(raw: &str) -> std::path::PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return std::path::PathBuf::from(home).join(rest);
        }
    } else if trimmed == "~" {
        if let Some(home) = std::env::var_os("HOME") {
            return std::path::PathBuf::from(home);
        }
    }
    std::path::PathBuf::from(trimmed)
}

fn spawn_fetch_and_add_collections(
    collections: Vec<CollectionRef>,
    target_playlist_id: String,
    target_playlist_name: String,
    kugou: Arc<KugouLiteProvider>,
    netease: Arc<NeteaseProvider>,
    tx: mpsc::UnboundedSender<BgEvent>,
) {
    let local = local_provider();
    tokio::spawn(async move {
        let mut collected: Vec<Track> = Vec::new();
        for c in collections {
            match c {
                CollectionRef::Playlist(pl) => {
                    let prov: Arc<dyn MusicProvider> = match pl.provider {
                        ProviderId::KugouLite => kugou.clone(),
                        ProviderId::Netease => netease.clone(),
                        ProviderId::Local => local.clone(),
                    };
                    if let Ok(res) = prov.playlist_tracks(&pl.id, PageRequest::first_page(500)).await {
                        collected.extend(res.items);
                    }
                }
                CollectionRef::Album(al) => {
                    let prov: Arc<dyn MusicProvider> = match al.provider {
                        ProviderId::KugouLite => kugou.clone(),
                        ProviderId::Netease => netease.clone(),
                        ProviderId::Local => local.clone(),
                    };
                    if let Ok(tracks) = prov.album_tracks(&al.id).await {
                        collected.extend(tracks);
                    }
                }
                CollectionRef::LeafAction { provider, id, .. } => {
                    let prov: Arc<dyn MusicProvider> = match provider {
                        ProviderId::KugouLite => kugou.clone(),
                        ProviderId::Netease => netease.clone(),
                        ProviderId::Local => local.clone(),
                    };
                    let res = match id {
                        "daily_recommend" => prov.daily_recommend_songs().await,
                        "personal_fm" => prov.personal_fm().await,
                        "local_all" => local.playlist_tracks(sonata_provider_local::VIEW_ALL_ID, PageRequest::first_page(5000)).await.map(|r| r.items),
                        _ => Ok(Vec::new()),
                    };
                    if let Ok(tracks) = res {
                        collected.extend(tracks);
                    }
                }
            }
        }
        let _ = tx.send(BgEvent::CollectionsFetched {
            target_playlist_id,
            target_playlist_name,
            tracks: collected,
        });
    });
}

enum BgEvent {
    ChartsLoaded { filter: ProviderFilter, list: Vec<Playlist> },
    LibraryLoaded { filter: ProviderFilter, list: Vec<Playlist> },
    RecommendedLoaded { filter: ProviderFilter, list: Vec<Playlist> },
    TracksLoaded { title: String, tracks: Vec<Track> },
    AlbumsLoaded { artist_name: String, albums: Vec<Album> },
    SearchLoaded(PagedResult<SearchItem>),
    TrackFailed { generation: u64, message: String },
    TrackReady {
        audio: sonata_audio::PreparedTrack,
        start_ms: u64,
        generation: u64,
        track: Track,
        pending_queue: Option<(Vec<Track>, usize)>,
        lyrics: Option<Vec<LyricLine>>,
        status: String,
    },
    LyricsLoaded {
        generation: u64,
        provider: ProviderId,
        track_id: String,
        lines: Vec<LyricLine>,
    },
    QrStarted(QrSession),
    QrPolled(QrPollResult),
    NeteaseSessionRefreshed(ProviderSession),
    CollectionsFetched { target_playlist_id: String, target_playlist_name: String, tracks: Vec<Track> },
    KugouDailyVipResult(sonata_provider_kugou_lite::DailyVipOutcome),
    TrackUnavailableSkip {
        generation: u64,
        title: String,
        reason_label: &'static str,
        direction: PlayDirection,
        skip_count: usize,
    },
    Error(String),
}

const KUGOU_VIP_ROLLOVER_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);
const KUGOU_VIP_TRANSIENT_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(30 * 60);

#[derive(Debug, Default)]
struct KugouVipClaimGuard {
    in_flight: bool,
    risk_blocked_day: Option<String>,
    transient_retry_after: Option<(String, std::time::Instant)>,
    last_checked_at: Option<std::time::Instant>,
}

impl KugouVipClaimGuard {
    fn can_auto_claim(
        &self,
        sessions: &SessionStore,
        beijing_today: &str,
        now: std::time::Instant,
    ) -> bool {
        if self.in_flight || !sessions.should_auto_claim_kugou_vip(beijing_today) {
            return false;
        }
        if self.risk_blocked_day.as_deref() == Some(beijing_today) {
            return false;
        }
        if let Some((ref day, retry_after)) = self.transient_retry_after {
            if day == beijing_today && now < retry_after {
                return false;
            }
        }
        true
    }

    fn should_poll_rollover(
        &mut self,
        sessions: &SessionStore,
        beijing_today: &str,
        now: std::time::Instant,
    ) -> bool {
        if let Some(last) = self.last_checked_at {
            if now.duration_since(last) < KUGOU_VIP_ROLLOVER_CHECK_INTERVAL {
                return false;
            }
        }
        self.last_checked_at = Some(now);
        self.can_auto_claim(sessions, beijing_today, now)
    }

    fn mark_started(&mut self, now: std::time::Instant) {
        self.in_flight = true;
        self.last_checked_at = Some(now);
    }

    fn clear_cooldowns(&mut self) {
        self.risk_blocked_day = None;
        self.transient_retry_after = None;
    }

    fn record_outcome(
        &mut self,
        outcome: &sonata_provider_kugou_lite::DailyVipOutcome,
        beijing_today: &str,
        now: std::time::Instant,
    ) {
        self.in_flight = false;
        match outcome {
            sonata_provider_kugou_lite::DailyVipOutcome::Claimed { .. }
            | sonata_provider_kugou_lite::DailyVipOutcome::AlreadyClaimed { .. } => {
                self.risk_blocked_day = None;
                self.transient_retry_after = None;
            }
            sonata_provider_kugou_lite::DailyVipOutcome::RiskControl { .. } => {
                self.risk_blocked_day = Some(beijing_today.to_string());
                self.transient_retry_after = None;
            }
            sonata_provider_kugou_lite::DailyVipOutcome::Failed { .. } => {
                self.transient_retry_after =
                    Some((beijing_today.to_string(), now + KUGOU_VIP_TRANSIENT_COOLDOWN));
            }
        }
    }
}

fn spawn_kugou_daily_vip_check(
    kugou: Arc<KugouLiteProvider>,
    tx: mpsc::UnboundedSender<BgEvent>,
) {
    tokio::spawn(async move {
        let outcome = kugou.check_and_claim_daily_vip().await;
        let _ = tx.send(BgEvent::KugouDailyVipResult(outcome));
    });
}

fn handle_cli_args() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("sonata-tui {}", VERSION);
        return true;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("sonata-tui {} — Pure-Rust TUI Music Player (Kugou Concept & NetEase)", VERSION);
        println!();
        println!("USAGE:");
        println!("    sonata-tui [OPTIONS]");
        println!();
        println!("OPTIONS:");
        println!("    -h, --help       Print help information and exit");
        println!("    -V, --version    Print version information and exit");
        println!("    --probe-netease <id> [standard|high|lossless|hires]  Run sanitized NetEase xeapi probe");
        println!();
        println!("KEYBINDINGS:");
        println!("    1 / 2 / BackTab  Focus Sidebar / Main list / toggle focus");
        println!("    3 / p            Open playing queue overlay (Enter jump, d remove)");
        println!("    Tab              Switch provider (All / Kugou Concept / NetEase)");
        println!("    Ctrl+F           Open global platform search (Song / Artist / Album / Playlist)");
        println!("    /                Inline cross-page filter in focused list (Sidebar / Main)");
        println!("    Shift+Up/Down    Jump 10 items in scrollable lists");
        println!("    #                Toggle 1-based line numbers for focused list");
        println!("    Left / Right     Seek -5s / +5s (instant on cached tracks)");
        println!("    c                Open local cache manager modal (x/d clear)");
        println!("    L / l            Open embedded QR login modal");
        println!("    q                Open audio quality selector (STD / HQ / FLAC / Hi-Res)");
        println!("    v                Cycle visualizer (Bars / Braille / Aurora / LED / Flame / Off)");
        println!("    PgUp / PgDn      Jump full viewport page in lists");
        println!("    y                Toggle synced LRC lyrics panel");
        println!("    Space            Play / pause");
        println!("    [ / ]            Previous / next page in lists (same as PgUp / PgDn)");
        println!("    < / >            Previous / next track in queue");
        println!("    s / r            Toggle shuffle / cycle repeat mode");
        println!("    + / -            Volume up / down");
        println!("    Q or Ctrl+C      Quit");
        return true;
    }
    false
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    if handle_cli_args() {
        return Ok(());
    }

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(pos) = raw_args.iter().position(|a| a == "--probe-netease") {
        let Some(song_id) = raw_args.get(pos + 1) else {
            eprintln!("Usage: sonata-tui --probe-netease <song_id> [standard|high|lossless|hires]");
            std::process::exit(2);
        };
        let quality = match raw_args.get(pos + 2).map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("standard") | Some("std") => sonata_core::Quality::Standard,
            Some("lossless") | Some("flac") => sonata_core::Quality::Lossless,
            Some("hires") | Some("hi-res") => sonata_core::Quality::HiRes,
            _ => sonata_core::Quality::High,
        };
        let sessions = SessionStore::load_default().unwrap_or_default();
        let netease = NeteaseProvider::new(sessions.get(ProviderId::Netease).cloned())?;
        match netease.probe_song_url_v1(song_id, quality).await {
            Ok(val) => {
                println!("{}", serde_json::to_string_pretty(&val)?);
                return Ok(());
            }
            Err(e) => {
                eprintln!("{}", serde_json::json!({ "song_id": song_id, "error": e.to_string() }));
                std::process::exit(1);
            }
        }
    }

    let sessions = SessionStore::load_default().unwrap_or_default();
    let kugou = Arc::new(KugouLiteProvider::new(
        sessions.get(ProviderId::KugouLite).cloned(),
    )?);
    let netease = Arc::new(NeteaseProvider::new(
        sessions.get(ProviderId::Netease).cloned(),
    )?);
    let player = AudioPlayer::new();
    player.set_volume(sessions.volume.clamp(0.0, 1.0));
    let mut cache = CacheManager::default_cache();
    let _ = cache.set_cap_bytes(sessions.cache_cap_bytes);

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture);
        default_hook(info);
    }));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let res = run_app(&mut terminal, kugou, netease, player, sessions, cache).await;

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen, DisableMouseCapture)?;
    terminal.show_cursor()?;

    res
}

async fn run_app(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    kugou: Arc<KugouLiteProvider>,
    netease: Arc<NeteaseProvider>,
    player: AudioPlayer,
    mut sessions: SessionStore,
    mut cache: CacheManager,
) -> Result<()> {
    let local_lib_path = LocalLibrary::default_path();
    let local_library = LocalLibrary::load(&local_lib_path);
    let mut app = AppState {
        local_library,
        ..Default::default()
    };
    let restored_vol = app.apply_session(&sessions);
    let local_dirs: Vec<std::path::PathBuf> = app.local_music_dirs.iter().map(|d| expand_tilde(d)).collect();
    let local = Arc::new(LocalProvider::new(local_dirs));
    let _ = LOCAL_PROVIDER.set(local.clone());
    refresh_local_views(&mut app, &local);
    player.set_volume(restored_vol);
    let (init_theme, init_theme_label, mut theme_watch) = theme::Theme::resolve(sessions.theme_mode);
    let mut last_watched_theme_mode = sessions.theme_mode;
    app.theme = init_theme;
    app.theme_source_label = init_theme_label;
    let mut last_theme_check = std::time::Instant::now();
    sync_active_account_name(&mut app, &sessions);
    let (tx, mut rx) = mpsc::unbounded_channel::<BgEvent>();
    let (mpris_tx, mut mpris_rx) = mpsc::unbounded_channel::<MprisCommand>();
    let mpris = MprisHandle::spawn(mpris_tx);
    let mut events = EventStream::new();
    let mut tick_ms: u64 = 100;
    let mut tick = tokio::time::interval(Duration::from_millis(tick_ms));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut qr_poll_tick = tokio::time::interval(Duration::from_secs(2));
    let mut state_save_tick = tokio::time::interval(Duration::from_secs(15));
    state_save_tick.reset();
    state_save_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let state_writer = persistence::StateWriter::new();
    let mut diagnostics = persistence::Diagnostics::from_env();

    // Restore last queue, active track, progress (paused by default), and playlist context.
    let saved_pb = PlaybackState::load_default();
    app.apply_playback_state(saved_pb);
    if let Some(track) = &app.now_playing {
        if let Some(cached_lyrics) = cache.get_lyrics(track.provider, &track.id) {
            app.lyrics = cached_lyrics;
        }
    }

    let mut kugou_vip_guard = KugouVipClaimGuard::default();
    spawn_load_charts(app.provider_filter, kugou.clone(), netease.clone(), tx.clone());
    {
        let today = sonata_provider_kugou_lite::beijing_today();
        let now = std::time::Instant::now();
        if kugou_vip_guard.can_auto_claim(&sessions, &today, now) {
            kugou_vip_guard.mark_started(now);
            spawn_kugou_daily_vip_check(kugou.clone(), tx.clone());
        } else if !sessions.kugou_vip_last_claimed_date.is_empty()
            && sessions.kugou_vip_last_claimed_date == today
        {
            app.kugou_vip_status = Some("今日已领".into());
        }
    }

    loop {
        app.expire_status_if_due();
        app.tick_marquee();
        let snap = player.snapshot_with_visualizer(app.visualizer_mode != app::VisualizerMode::Off);
        app.tick_lyric_scroll(snap.position_ms);
        if let Ok(sz) = terminal.size() {
            ui::sync_viewport_rows(&mut app, sz.width, sz.height);
        }
        let paused = player.is_paused();
        let volume = player.volume();
        if mpris.should_update(
            snap.is_playing, paused, volume, snap.position_ms,
            app.now_playing.as_ref(), app.mpris_cover_art,
        ) {
            let mpris_state = if let Some(t) = &app.now_playing {
                MprisState {
                    has_track: true,
                    track_id: format!("{}_{}", t.provider.key(), t.id),
                    title: t.title.clone(),
                    artists: t.artists.clone(),
                    album: t.album.clone(),
                    art_url: if app.mpris_cover_art { t.cover_url.clone() } else { None },
                    duration_ms: snap.duration_ms.max(t.duration_ms),
                    position_ms: snap.position_ms,
                    is_playing: snap.is_playing,
                    is_paused: paused,
                    volume: volume as f64,
                }
            } else {
                MprisState {
                    volume: volume as f64,
                    ..Default::default()
                }
            };
            mpris.update(mpris_state);
        }
        let mut frame_areas = app.areas;
        terminal.draw(|f| {
            frame_areas = ui::draw(f, &app, &snap, volume);
        })?;
        if !frame_areas.sidebar_auto_hidden && app.sidebar_drawer_open {
            app.close_sidebar_drawer();
        } else if frame_areas.sidebar_auto_hidden
            && !app.sidebar_drawer_open
            && app.focused_pane == FocusedPane::Sidebar
        {
            app.focus_main();
        }
        app.areas = frame_areas;
        app.sidebar_scroll_offset = frame_areas.sidebar_offset;
        app.main_scroll_offset = frame_areas.main_offset;
        app.search_scroll_offset = frame_areas.search_offset;
        app.queue_scroll_offset = frame_areas.queue_offset;
        app.picker_scroll_offset = frame_areas.picker_offset;

        let target_tick_ms = if snap.is_playing
            && !paused
            && app.visualizer_mode != app::VisualizerMode::Off
        {
            16
        } else {
            100
        };
        if target_tick_ms != tick_ms {
            tick_ms = target_tick_ms;
            tick = tokio::time::interval(Duration::from_millis(tick_ms));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        }

        tokio::select! {
            _ = tick.tick() => {
                sync_active_account_name(&mut app, &sessions);
                let today = sonata_provider_kugou_lite::beijing_today();
                let now = std::time::Instant::now();
                if kugou_vip_guard.should_poll_rollover(&sessions, &today, now) {
                    kugou_vip_guard.mark_started(now);
                    spawn_kugou_daily_vip_check(kugou.clone(), tx.clone());
                }
                if matches!(
                    app.theme_mode,
                    sonata_core::ThemeMode::Auto | sonata_core::ThemeMode::Noctalia
                ) && last_theme_check.elapsed() >= std::time::Duration::from_secs(3)
                {
                    last_theme_check = std::time::Instant::now();
                    let mode_changed = last_watched_theme_mode != app.theme_mode;
                    let changed = mode_changed
                        || match &theme_watch {
                            Some((p, prev_mtime)) => std::fs::metadata(p)
                                .and_then(|m| m.modified())
                                .map(|mt| mt != *prev_mtime)
                                .unwrap_or(true),
                            None => true,
                        };
                    if changed {
                        let (t, lbl, watch) = theme::Theme::resolve(app.theme_mode);
                        app.theme = t;
                        app.theme_source_label = lbl;
                        theme_watch = watch;
                        last_watched_theme_mode = app.theme_mode;
                    }
                }
                diagnostics.poll(&player);
                if let Some(error) = player.take_error() {
                    app.set_status(format!("播放异常：{error}"));
                }
                // A late EOF from the previous track must not cancel a user selection.
                if !app.playback_pending && player.take_finished() {
                    if let Some(next_track) = app.next_queue_track() {
                        play_track_with_direction(&mut app, next_track, None, None, PlayDirection::Next, 0, &kugou, &netease, &cache, &tx);
                    }
                }
            }
            _ = state_save_tick.tick() => {
                if app.now_playing.is_some() || !app.queue.is_empty() {
                    state_writer.submit(app.snapshot_playback_state(player.position_ms()));
                }
            }
            _ = qr_poll_tick.tick() => {
                if let Some(modal) = &app.qr_modal {
                    if !modal.completed && !modal.failed {
                        if let Some(sess) = &modal.session {
                            let provider = active_provider_arc(&kugou, &netease, modal.provider);
                            let key = sess.key.clone();
                            let tx = tx.clone();
                            tokio::spawn(async move {
                                match provider.qr_poll(&key).await {
                                    Ok(r) => { let _ = tx.send(BgEvent::QrPolled(r)); }
                                    Err(e) => { let _ = tx.send(BgEvent::Error(e.to_string())); }
                                }
                            });
                        }
                    }
                }
            }
            Some(cmd) = mpris_rx.recv() => {
                match cmd {
                    MprisCommand::Play => {
                        if player.is_paused() {
                            player.toggle_pause();
                        }
                    }
                    MprisCommand::Pause => {
                        if !player.is_paused() {
                            player.toggle_pause();
                        }
                    }
                    MprisCommand::PlayPause => player.toggle_pause(),
                    MprisCommand::Stop => {
                        app.cancel_playback_request();
                        player.stop();
                    }
                    MprisCommand::Next => {
                        if let Some(next_track) = app.next_queue_track() {
                            play_track_with_direction(&mut app, next_track, None, None, PlayDirection::Next, 0, &kugou, &netease, &cache, &tx);
                        }
                    }
                    MprisCommand::Previous => {
                        if let Some(prev_track) = app.prev_queue_track() {
                            play_track_with_direction(&mut app, prev_track, None, None, PlayDirection::Prev, 0, &kugou, &netease, &cache, &tx);
                        }
                    }
                    MprisCommand::Seek(offset_us) => {
                        let _ = player.seek_by(offset_us / 1000);
                    }
                    MprisCommand::SetPosition(pos_us) => {
                        player.seek_to(pos_us / 1000);
                    }
                    MprisCommand::SetVolume(vol) => {
                        player.set_volume(vol as f32);
                    }
                    MprisCommand::Quit => app.should_quit = true,
                }
            }
            Some(bg) = rx.recv() => {
                match bg {
                    BgEvent::ChartsLoaded { filter, list } => {
                        if app.should_accept_provider_event(filter) {
                            app.charts = list;
                            app.selected_sidebar = 0;
                            app.status_message = format!(
                                "[{}] 已加载 {} 个排行榜",
                                filter.label(),
                                app.charts.len()
                            );
                        }
                    }
                    BgEvent::RecommendedLoaded { filter, list } => {
                        if app.should_accept_provider_event(filter) {
                            let n = list.len();
                            app.recommended_playlists = list;
                            app.recommended_loaded = true;
                            app.status_message = format!("[{}] 已加载 {} 个推荐歌单", filter.label(), n);
                        }
                    }
                    BgEvent::LibraryLoaded { filter, list } => {
                        if app.should_accept_provider_event(filter) {
                            app.library_playlists = list;
                            app.library_loaded = true;
                            app.status_message = format!(
                                "[{}] 已加载 {} 个个人歌单",
                                filter.label(),
                                app.library_playlists.len()
                            );
                        }
                    }
                    BgEvent::TracksLoaded { title, tracks } => {
                        app.set_tracks(title, tracks);
                    }
                    BgEvent::AlbumsLoaded { artist_name, albums } => {
                        app.set_artist_albums(&artist_name, albums);
                    }
                    BgEvent::SearchLoaded(res) => {
                        app.apply_search_page(res);
                    }
                    BgEvent::TrackFailed { generation, message } => {
                        if app.should_accept_started_track(generation) {
                            app.playback_pending = false;
                            app.set_status(format!("播放失败：{message}"));
                        }
                    }
                    BgEvent::TrackReady { generation, audio, start_ms, track, pending_queue, lyrics, status } => {
                        if app.should_accept_started_track(generation) {
                            diagnostics.poll(&player);
                            player.play_prepared(audio, track.duration_ms, start_ms);
                            app.commit_started_track(track, pending_queue, lyrics, status);
                            state_writer.submit(app.snapshot_playback_state(player.position_ms()));
                        }
                    }
                    BgEvent::LyricsLoaded { generation, provider, track_id, lines } => {
                        app.apply_lyrics_if_current(generation, provider, &track_id, lines);
                    }
                    BgEvent::QrStarted(sess) => {
                        if let Some(modal) = &mut app.qr_modal {
                            modal.session = Some(sess);
                            modal.status_text = "请使用手机 App 扫码登录".into();
                        }
                    }
                    BgEvent::QrPolled(poll) => {
                        if let Some(modal) = &mut app.qr_modal {
                            modal.status_text = poll.message.clone();
                            match poll.status {
                                QrStatus::Expired => modal.failed = true,
                                QrStatus::Authorized { cookie, user_id, user_name, token } => {
                                    modal.completed = true;
                                    let ps = ProviderSession {
                                        cookie,
                                        user_id,
                                        user_name,
                                        token,
                                        extra: Default::default(),
                                    };
                                    let is_kugou = modal.provider == ProviderId::KugouLite;
                                    if is_kugou {
                                        kugou.set_session(Some(ps.clone()));
                                    }
                                    sessions.set(modal.provider, ps);
                                    let _ = sessions.save_default();
                                    app.status_message = format!("{} 登录成功，会话已保存", modal.provider.display_name());
                                    if is_kugou {
                                        kugou_vip_guard.clear_cooldowns();
                                        let today = sonata_provider_kugou_lite::beijing_today();
                                        let now = std::time::Instant::now();
                                        if kugou_vip_guard.can_auto_claim(&sessions, &today, now) {
                                            kugou_vip_guard.mark_started(now);
                                            spawn_kugou_daily_vip_check(kugou.clone(), tx.clone());
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    BgEvent::NeteaseSessionRefreshed(ps) => {
                        sessions.set(ProviderId::Netease, ps);
                        let _ = sessions.save_default();
                    }
                    BgEvent::CollectionsFetched { target_playlist_id, target_playlist_name, tracks } => {
                        let mut added = 0usize;
                        for t in tracks {
                            if app.local_library.add_track(&target_playlist_id, t) {
                                added += 1;
                            }
                        }
                        let _ = app.local_library.save(&local_lib_path);
                        app.set_status(format!("已去重添加 {} 首曲目到「{}」", added, target_playlist_name));
                    }
                    BgEvent::KugouDailyVipResult(outcome) => {
                        kugou_vip_guard.record_outcome(
                            &outcome,
                            &sonata_provider_kugou_lite::beijing_today(),
                            std::time::Instant::now(),
                        );
                        match outcome {
                        sonata_provider_kugou_lite::DailyVipOutcome::Claimed { day, upgraded } => {
                            sessions.kugou_vip_last_claimed_date = day;
                            let _ = sessions.save_default();
                            if upgraded {
                                app.kugou_vip_status = Some("今日已领·已升级".into());
                                app.set_status("酷狗每日 VIP 已领取并升级为概念版 VIP");
                            } else {
                                app.kugou_vip_status = Some("今日已领".into());
                                app.set_status("酷狗每日听歌 VIP 已自动领取");
                            }
                        }
                        sonata_provider_kugou_lite::DailyVipOutcome::AlreadyClaimed { day } => {
                            sessions.kugou_vip_last_claimed_date = day;
                            let _ = sessions.save_default();
                            app.kugou_vip_status = Some("今日已领".into());
                        }
                        sonata_provider_kugou_lite::DailyVipOutcome::RiskControl { message } => {
                            app.kugou_vip_status = Some("风控跳过".into());
                            app.set_status(format!("酷狗每日 VIP 风控提示: {}", message));
                        }
                        sonata_provider_kugou_lite::DailyVipOutcome::Failed { message } => {
                            app.kugou_vip_status = Some("领取失败".into());
                            app.set_status(format!("酷狗每日 VIP 领取失败: {}", message));
                        }
                        }
                    }
                    BgEvent::TrackUnavailableSkip { generation, title, reason_label, direction, skip_count } => {
                        if app.should_accept_started_track(generation) {
                            app.playback_pending = false;
                            if let Some((target, next_skip_count)) = app.next_skip_target(direction, skip_count) {
                                play_track_with_direction(
                                    &mut app,
                                    target,
                                    None,
                                    None,
                                    direction,
                                    next_skip_count,
                                    &kugou,
                                    &netease,
                                    &cache,
                                    &tx,
                                );
                                app.status_message = format!("已跳过{}曲目：{}", reason_label, title);
                            } else {
                                app.status_message = format!(
                                    "已连续跳过 {} 首{}曲目，已停止：{}",
                                    skip_count.max(1),
                                    reason_label,
                                    title
                                );
                            }
                        }
                    }
                    BgEvent::Error(err) => app.status_message = format!("错误: {}", err),
                }
            }
            Some(Ok(ev)) = events.next() => {
                let key = match ev {
                    Event::Mouse(mouse) => {
                        let was_kugou_vip = app.kugou_auto_claim_daily_vip;
                        handle_mouse_event(&mut app, mouse, &mut sessions, &kugou, &netease, &player, &mut cache, &local_lib_path, &tx);
                        if !was_kugou_vip && app.kugou_auto_claim_daily_vip {
                            kugou_vip_guard.clear_cooldowns();
                            let today = sonata_provider_kugou_lite::beijing_today();
                            let now = std::time::Instant::now();
                            if kugou_vip_guard.can_auto_claim(&sessions, &today, now) {
                                kugou_vip_guard.mark_started(now);
                                spawn_kugou_daily_vip_check(kugou.clone(), tx.clone());
                            }
                        }
                        continue;
                    }
                    Event::Key(k) => k,
                    _ => continue,
                };
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                    app.should_quit = true;
                } else if app.jump_active {
                    match key.code {
                        KeyCode::Esc => app.cancel_jump_prompt(),
                        KeyCode::Backspace => { app.jump_input.pop(); }
                        KeyCode::Char(c) if c.is_ascii_digit() => app.jump_input.push(c),
                        KeyCode::Enter => {
                            if let Some(page) = app.apply_jump_prompt() {
                                spawn_search(&mut app, &kugou, &netease, page, &tx);
                            }
                        }
                        _ => {}
                    }
                } else if app.qr_modal.is_some() {
                    if key.code == KeyCode::Esc {
                        app.close_qr_modal();
                    }
                } else if app.show_cache_modal {
                    let was_kugou_vip = app.kugou_auto_claim_daily_vip;
                    handle_cache_modal_key(&mut app, key.code, key.modifiers, &mut sessions, &mut cache, &mut theme_watch);
                    if !was_kugou_vip && app.kugou_auto_claim_daily_vip {
                        kugou_vip_guard.clear_cooldowns();
                        let today = sonata_provider_kugou_lite::beijing_today();
                        let now = std::time::Instant::now();
                        if kugou_vip_guard.can_auto_claim(&sessions, &today, now) {
                            kugou_vip_guard.mark_started(now);
                            spawn_kugou_daily_vip_check(kugou.clone(), tx.clone());
                        }
                    }
                } else if app.playlist_modal.is_some() {
                    handle_playlist_modal_key(&mut app, key.code, key.modifiers, &local_lib_path, &kugou, &netease, &tx);
                } else if app.show_queue_modal {
                    if app.queue_filter_active {
                        match key.code {
                            KeyCode::Esc => {
                                app.clear_queue_filter();
                                app.status_message = "已清除队列筛选".into();
                            }
                            KeyCode::Enter => {
                                app.commit_queue_filter();
                            }
                            KeyCode::Backspace => {
                                app.queue_filter_pop_char();
                            }
                            KeyCode::Char(c)
                                if !key.modifiers.contains(KeyModifiers::CONTROL)
                                    && !key.modifiers.contains(KeyModifiers::ALT) =>
                            {
                                app.queue_filter_push_char(c);
                            }
                            _ => {}
                        }
                    } else {
                        let vis = app.visible_queue_indices();
                        let vis_len = vis.len();
                        match key.code {
                            KeyCode::Char('/') => {
                                app.open_queue_filter();
                            }
                            KeyCode::Esc => {
                                if !app.queue_filter_query.is_empty() {
                                    app.clear_queue_filter();
                                    app.status_message = "已清除队列筛选".into();
                                } else if app.queue_multi_mode || !app.marked_queue.is_empty() {
                                    app.queue_multi_mode = false;
                                    app.marked_queue.clear();
                                    app.set_status("已退出多选模式");
                                } else {
                                    app.close_queue_modal();
                                }
                            }
                            KeyCode::Char('#') => {
                                if app.toggle_focused_line_numbers() {
                                    sessions.show_nums_queue = app.show_nums_queue;
                                    let _ = sessions.save_default();
                                }
                            }
                            KeyCode::Char(':') => app.open_jump_prompt(),
                            KeyCode::Char('G') => app.jump_to_last(),
                            KeyCode::Char('g') => {
                                if app.pending_g {
                                    app.jump_to_first();
                                } else {
                                    app.pending_g = true;
                                }
                            }
                            KeyCode::Up if key.modifiers.contains(KeyModifiers::SHIFT) => {
                                app.queue_cursor = AppState::jump_prev(app.queue_cursor, vis_len, 10);
                            }
                            KeyCode::Down if key.modifiers.contains(KeyModifiers::SHIFT) => {
                                app.queue_cursor = AppState::jump_next(app.queue_cursor, vis_len, 10);
                            }
                            KeyCode::Up => {
                                app.queue_cursor = AppState::wrap_prev(app.queue_cursor, vis_len);
                            }
                            KeyCode::Down => {
                                app.queue_cursor = AppState::wrap_next(app.queue_cursor, vis_len);
                            }
                            KeyCode::Char('[') => {
                                let (sel, off) = AppState::page_up_viewport(app.queue_scroll_offset, app.queue_visible_rows);
                                app.queue_cursor = sel;
                                app.queue_scroll_offset = off;
                            }
                            KeyCode::Char(']') => {
                                let (sel, off) = AppState::page_down_viewport(app.queue_scroll_offset, vis_len, app.queue_visible_rows);
                                app.queue_cursor = sel;
                                app.queue_scroll_offset = off;
                            }
                            KeyCode::Char('m') => {
                                if app.queue_multi_mode {
                                    app.queue_multi_mode = false;
                                    app.marked_queue.clear();
                                    app.set_status("已退出多选模式");
                                } else {
                                    app.queue_multi_mode = true;
                                    app.marked_queue.clear();
                                    app.set_status("多选模式：Space 选择并下移 · m/Esc 退出");
                                }
                            }
                            KeyCode::Char(' ') if app.queue_multi_mode => {
                                if let Some(real_idx) = app.selected_queue_real_index() {
                                    AppState::toggle_mark_in(&mut app.marked_queue, real_idx, app.queue.len());
                                }
                                if vis_len > 0 && app.queue_cursor + 1 < vis_len {
                                    app.queue_cursor += 1;
                                }
                            }
                            KeyCode::Char('M') => {
                                if vis.iter().all(|i| app.marked_queue.contains(i)) {
                                    for i in &vis {
                                        app.marked_queue.remove(i);
                                    }
                                } else {
                                    for i in &vis {
                                        app.marked_queue.insert(*i);
                                    }
                                }
                            }
                            KeyCode::Char('a') => {
                                let idxs: Vec<usize> = if !app.marked_queue.is_empty() {
                                    let mut v: Vec<usize> = app.marked_queue.iter().copied().collect();
                                    v.sort_unstable();
                                    v
                                } else if let Some(real_idx) = app.selected_queue_real_index() {
                                    vec![real_idx]
                                } else {
                                    Vec::new()
                                };
                                let tracks: Vec<Track> = idxs.into_iter().filter_map(|i| app.queue.get(i).cloned()).collect();
                                app.queue_multi_mode = false;
                                app.marked_queue.clear();
                                app.open_add_tracks_modal(tracks);
                            }
                            KeyCode::Char('d') => {
                                app.remove_filtered_queue_at_cursor();
                            }
                            KeyCode::Enter => {
                                if let Some(real_idx) = app.selected_queue_real_index() {
                                    if let Some(track) = app.queue.get(real_idx).cloned() {
                                        let pq = Some((app.queue.clone(), real_idx));
                                        app.close_queue_modal();
                                        play_track(&mut app, track, pq, &kugou, &netease, &cache, &tx);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                } else if app.show_help {
                    match key.code {
                        KeyCode::Esc | KeyCode::Char('?') => app.toggle_help(),
                        KeyCode::Up => {
                            app.help_scroll = app.help_scroll.saturating_sub(1);
                        }
                        KeyCode::Down => {
                            app.help_scroll = app.help_scroll.saturating_add(1);
                        }
                        KeyCode::Char('[') => {
                            app.help_scroll = app.help_scroll.saturating_sub(8);
                        }
                        KeyCode::Char(']') => {
                            app.help_scroll = app.help_scroll.saturating_add(8);
                        }
                        _ => {}
                    }
                } else if app.show_source_modal {
                    match key.code {
                        KeyCode::Esc => app.close_source_modal(),
                        KeyCode::Up => {
                            app.source_cursor = AppState::wrap_prev(app.source_cursor, app::TOP_PROVIDERS.len());
                        }
                        KeyCode::Down => {
                            app.source_cursor = AppState::wrap_next(app.source_cursor, app::TOP_PROVIDERS.len());
                        }
                        KeyCode::Enter => {
                            let prev = app.provider_filter;
                            let next = app.apply_selected_source();
                            app.sync_to_session(&mut sessions, player.volume());
                            let _ = sessions.save_default();
                            if next != prev {
                                spawn_load_charts(app.provider_filter, kugou.clone(), netease.clone(), tx.clone());
                                spawn_load_library(app.provider_filter, kugou.clone(), netease.clone(), tx.clone());
                                if app.show_search && !app.search_input.trim().is_empty() {
                                    let page = app.search_page;
                                    spawn_search(&mut app, &kugou, &netease, page, &tx);
                                }
                            }
                        }
                        _ => {}
                    }
                } else if app.show_quality_modal {
                    match key.code {
                        KeyCode::Esc => app.close_quality_modal(),
                        KeyCode::Up => {
                            app.quality_cursor = app.quality_cursor.saturating_sub(1);
                        }
                        KeyCode::Down => {
                            if app.quality_cursor + 1 < sonata_core::Quality::ALL.len() {
                                app.quality_cursor += 1;
                            }
                        }
                        KeyCode::Enter => {
                            sessions.preferred_quality = app.apply_selected_quality();
                            let _ = sessions.save_default();
                        }
                        _ => {}
                    }
                } else if app.show_search {
                    if key.code == KeyCode::Char('#')
                        && app.search_focus == SearchFocus::Results
                        && !app.search_query_dirty
                    {
                        if app.toggle_focused_line_numbers() {
                            sessions.show_nums_search = app.show_nums_search;
                            let _ = sessions.save_default();
                        }
                    } else {
                        handle_search_key(&mut app, key.code, key.modifiers, &kugou, &netease, &cache, &local_lib_path, &tx);
                    }
                } else if app.fullscreen_now_playing {
                    handle_fullscreen_key(&mut app, key.code, key.modifiers, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
                } else if app.list_filter_active {
                    handle_list_filter_key(&mut app, key.code, key.modifiers);
                } else if key.code == KeyCode::Char('#') {
                    if app.toggle_focused_line_numbers() {
                        sessions.show_nums_sidebar = app.show_nums_sidebar;
                        sessions.show_nums_main = app.show_nums_main;
                        let _ = sessions.save_default();
                    }
                } else {
                    handle_main_key(&mut app, key.code, key.modifiers, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
                }
            }
        }

        if app.should_quit {
            app.sync_to_session(&mut sessions, player.volume());
            let _ = sessions.save_default();
            app.cancel_playback_request();
            diagnostics.poll(&player);
            let final_state = app.snapshot_playback_state(player.position_ms());
            player.stop();
            state_writer.finish(final_state).await?;
            break;
        }
    }

    Ok(())
}

fn active_provider_arc(
    kugou: &Arc<KugouLiteProvider>,
    netease: &Arc<NeteaseProvider>,
    id: ProviderId,
) -> Arc<dyn MusicProvider> {
    match id {
        ProviderId::KugouLite => kugou.clone(),
        ProviderId::Netease => netease.clone(),
        ProviderId::Local => local_provider(),
    }
}

fn spawn_load_charts(
    filter: ProviderFilter,
    kugou: Arc<KugouLiteProvider>,
    netease: Arc<NeteaseProvider>,
    tx: mpsc::UnboundedSender<BgEvent>,
) {
    tokio::spawn(async move {
        let mut all = Vec::new();
        if matches!(filter, ProviderFilter::All | ProviderFilter::KugouLite) {
            if let Ok(mut k) = kugou.charts().await {
                all.append(&mut k);
            }
        }
        if matches!(filter, ProviderFilter::All | ProviderFilter::Netease) {
            if let Ok(mut n) = netease.charts().await {
                all.append(&mut n);
            }
        }
        let _ = tx.send(BgEvent::ChartsLoaded { filter, list: all });
    });
}

fn spawn_load_library(
    filter: ProviderFilter,
    kugou: Arc<KugouLiteProvider>,
    netease: Arc<NeteaseProvider>,
    tx: mpsc::UnboundedSender<BgEvent>,
) {
    let pid = filter.active_provider();
    let provider = active_provider_arc(&kugou, &netease, pid);
    let netease_clone = netease.clone();
    tokio::spawn(async move {
        match provider.user_playlists().await {
            Ok(list) => {
                if pid == ProviderId::Netease {
                    if let Some(sess) = netease_clone.get_session() {
                        let _ = tx.send(BgEvent::NeteaseSessionRefreshed(sess));
                    }
                }
                let _ = tx.send(BgEvent::LibraryLoaded { filter, list });
            }
            Err(e) => {
                let _ = tx.send(BgEvent::Error(e.to_string()));
            }
        }
    });
}

fn spawn_load_recommended(
    filter: ProviderFilter,
    kugou: Arc<KugouLiteProvider>,
    netease: Arc<NeteaseProvider>,
    tx: mpsc::UnboundedSender<BgEvent>,
) {
    let pid = filter.active_provider();
    let provider = active_provider_arc(&kugou, &netease, pid);
    tokio::spawn(async move {
        match provider.recommended_playlists().await {
            Ok(list) => {
                let _ = tx.send(BgEvent::RecommendedLoaded { filter, list });
            }
            Err(e) => {
                let _ = tx.send(BgEvent::Error(e.to_string()));
            }
        }
    });
}

fn spawn_search(
    app: &mut AppState,
    kugou: &Arc<KugouLiteProvider>,
    netease: &Arc<NeteaseProvider>,
    page: PageRequest,
    tx: &mpsc::UnboundedSender<BgEvent>,
) {
    let query = app.search_input.trim().to_string();
    if query.is_empty() {
        return;
    }
    let kind = app.search_kind;
    let provider_id = app.provider_filter.active_provider();
    let provider = active_provider_arc(kugou, netease, provider_id);
    let tx = tx.clone();
    app.search_loading = true;
    tokio::spawn(async move {
        match provider.search(kind, &query, page).await {
            Ok(res) => { let _ = tx.send(BgEvent::SearchLoaded(res)); }
            Err(e) => { let _ = tx.send(BgEvent::Error(e.to_string())); }
        }
    });
}

fn handle_cache_modal_key(
    app: &mut AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
    sessions: &mut SessionStore,
    cache: &mut CacheManager,
    theme_watch: &mut Option<(std::path::PathBuf, std::time::SystemTime)>,
) {
    // v1.8.1 Built-in pure-Rust multi-select TUI folder picker modal.
    if let Some(fp) = app.folder_picker.as_mut() {
        if fp.path_input_active {
            match code {
                KeyCode::Esc => {
                    fp.path_input_active = false;
                    fp.path_input.clear();
                }
                KeyCode::Enter => {
                    let raw = fp.path_input.trim().to_string();
                    fp.path_input_active = false;
                    fp.path_input.clear();
                    if !raw.is_empty() {
                        let expanded = expand_tilde(&raw);
                        if expanded.is_dir() {
                            fp.current_dir = expanded;
                            fp.cursor = 0;
                            fp.reload();
                        } else {
                            app.set_status(format!("目录不存在: {}", expanded.to_string_lossy()));
                        }
                    }
                }
                KeyCode::Backspace => {
                    fp.path_input.pop();
                }
                KeyCode::Char(c) => {
                    fp.path_input.push(c);
                }
                _ => {}
            }
            return;
        }
        match code {
            KeyCode::Esc => {
                app.folder_picker = None;
            }
            KeyCode::Char('/') => {
                fp.path_input_active = true;
                fp.path_input = fp.current_dir.to_string_lossy().to_string();
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if !fp.entries.is_empty() {
                    fp.cursor = AppState::wrap_prev(fp.cursor, fp.entries.len());
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if !fp.entries.is_empty() {
                    fp.cursor = AppState::wrap_next(fp.cursor, fp.entries.len());
                }
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                fp.enter_dir();
            }
            KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') => {
                fp.go_parent();
            }
            KeyCode::Char(' ') => {
                fp.toggle_select_and_advance();
            }
            KeyCode::Char('s') if modifiers.contains(KeyModifiers::CONTROL) => {
                let chosen = fp.selected_or_current();
                app.folder_picker = None;
                let mut added = 0usize;
                for dir in chosen {
                    let canon = dir.to_string_lossy().to_string();
                    if !app.local_music_dirs.iter().any(|d| d == &canon) {
                        app.local_music_dirs.push(canon);
                        added += 1;
                    }
                }
                if added > 0 {
                    app.selected_local_dir = app.local_music_dirs.len().saturating_sub(1);
                    sessions.local_music_dirs = app.local_music_dirs.clone();
                    let _ = sessions.save_default();
                }
                let local = local_provider();
                local.set_dirs(app.local_music_dirs.iter().map(|d| expand_tilde(d)).collect());
                let count = refresh_local_views(app, &local);
                app.set_status(format!("已添加 {} 个目录，扫描到 {} 首本地歌曲", added, count));
            }
            _ => {}
        }
        return;
    }

    // v1.5.3 Settings modal keys: t, i, g, f, Left/Right cache cap, x clear cache, Esc close.
    match code {
        KeyCode::Esc => {
            if app.local_dir_input_active {
                app.local_dir_input_active = false;
                app.local_dir_input.clear();
            } else {
                app.close_cache_modal();
            }
        }
        KeyCode::Enter if app.local_dir_input_active => {
            let raw = app.local_dir_input.trim().to_string();
            app.local_dir_input_active = false;
            app.local_dir_input.clear();
            if !raw.is_empty() {
                let expanded = expand_tilde(&raw);
                let canon = expanded.to_string_lossy().to_string();
                if !app.local_music_dirs.iter().any(|d| d == &canon) {
                    app.local_music_dirs.push(canon.clone());
                    app.selected_local_dir = app.local_music_dirs.len().saturating_sub(1);
                    sessions.local_music_dirs = app.local_music_dirs.clone();
                    let _ = sessions.save_default();
                }
                let local = local_provider();
                local.set_dirs(app.local_music_dirs.iter().map(|d| expand_tilde(d)).collect());
                let count = refresh_local_views(app, &local);
                app.set_status(format!("已添加目录并扫描到 {} 首本地歌曲", count));
            }
        }
        KeyCode::Backspace if app.local_dir_input_active => {
            app.local_dir_input.pop();
        }
        KeyCode::Char(c) if app.local_dir_input_active => {
            app.local_dir_input.push(c);
        }
        KeyCode::Char('a') => {
            let start = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("/"));
            app.folder_picker = Some(app::FolderPickerState::open(start));
        }
        KeyCode::Up => {
            if !app.local_music_dirs.is_empty() {
                app.selected_local_dir = AppState::wrap_prev(app.selected_local_dir, app.local_music_dirs.len());
            }
        }
        KeyCode::Down => {
            if !app.local_music_dirs.is_empty() {
                app.selected_local_dir = AppState::wrap_next(app.selected_local_dir, app.local_music_dirs.len());
            }
        }
        KeyCode::Char('d') => {
            if !app.local_music_dirs.is_empty() {
                let idx = app.selected_local_dir.min(app.local_music_dirs.len() - 1);
                let removed = app.local_music_dirs.remove(idx);
                if app.selected_local_dir >= app.local_music_dirs.len() {
                    app.selected_local_dir = app.local_music_dirs.len().saturating_sub(1);
                }
                sessions.local_music_dirs = app.local_music_dirs.clone();
                let _ = sessions.save_default();
                let local = local_provider();
                local.set_dirs(app.local_music_dirs.iter().map(|d| expand_tilde(d)).collect());
                let count = refresh_local_views(app, &local);
                app.set_status(format!("已移除目录 {}（剩余 {} 首）", removed, count));
            }
        }
        KeyCode::Char('r') => {
            let local = local_provider();
            local.set_dirs(app.local_music_dirs.iter().map(|d| expand_tilde(d)).collect());
            let count = refresh_local_views(app, &local);
            app.set_status(format!("重新扫描完成：共 {} 首本地歌曲", count));
        }
        KeyCode::Char('i') => {
            app.icon_style = app.icon_style.toggle();
            sessions.icon_style = app.icon_style;
            let _ = sessions.save_default();
            app.set_status(format!("图标风格：{}", app.icon_style.label()));
        }
        KeyCode::Char('t') => {
            let next_mode = app.theme_mode.cycle();
            let (t, lbl, watch) = theme::Theme::resolve(next_mode);
            app.theme_mode = next_mode;
            app.theme = t;
            app.theme_source_label = lbl.clone();
            *theme_watch = watch;
            sessions.theme_mode = next_mode;
            let _ = sessions.save_default();
            app.set_status(format!("主题: {} ({})", next_mode.label(), lbl));
        }
        KeyCode::Char('g') => {
            app.toggle_mpris_cover_art();
            sessions.mpris_cover_art = app.mpris_cover_art;
            let _ = sessions.save_default();
        }
        KeyCode::Char('f') => {
            app.toggle_cross_source_fallback();
            sessions.cross_source_fallback = app.cross_source_fallback;
            let _ = sessions.save_default();
        }
        KeyCode::Char('v') => {
            app.toggle_kugou_auto_claim_daily_vip();
            sessions.kugou_auto_claim_daily_vip = app.kugou_auto_claim_daily_vip;
            let _ = sessions.save_default();
        }
        KeyCode::Left => {
            if let Ok(new_cap) = cache.step_cap_preset(-1) {
                sessions.cache_cap_bytes = new_cap;
                let _ = sessions.save_default();
                app.cache_stats = Some(cache.stats());
                app.set_status(format!("缓存上限已设为 {}", sonata_core::format_cap_label(new_cap)));
            }
        }
        KeyCode::Right => {
            if let Ok(new_cap) = cache.step_cap_preset(1) {
                sessions.cache_cap_bytes = new_cap;
                let _ = sessions.save_default();
                app.cache_stats = Some(cache.stats());
                app.set_status(format!("缓存上限已设为 {}", sonata_core::format_cap_label(new_cap)));
            }
        }
        KeyCode::Char('x') => match cache.clear() {
            Ok(()) => {
                app.cache_stats = Some(cache.stats());
                app.set_status("本地音频与歌词缓存已清空");
            }
            Err(e) => {
                app.set_status(format!("清空缓存失败: {}", e));
            }
        },
        _ => {}
    }
}

fn handle_playlist_modal_key(
    app: &mut AppState,
    code: KeyCode,
    mods: KeyModifiers,
    local_lib_path: &std::path::Path,
    kugou: &Arc<KugouLiteProvider>,
    netease: &Arc<NeteaseProvider>,
    tx: &mpsc::UnboundedSender<BgEvent>,
) {
    let Some(modal) = app.playlist_modal.take() else {
        return;
    };
    match modal {
        PlaylistModalState::PickForTracks { tracks, mut cursor } => {
            let total = app.local_library.custom_playlists.len() + 1;
            match code {
                KeyCode::Esc => {}
                KeyCode::Up if mods.contains(KeyModifiers::SHIFT) => {
                    cursor = AppState::jump_prev(cursor, total, 10);
                    app.playlist_modal = Some(PlaylistModalState::PickForTracks { tracks, cursor });
                }
                KeyCode::Down if mods.contains(KeyModifiers::SHIFT) => {
                    cursor = AppState::jump_next(cursor, total, 10);
                    app.playlist_modal = Some(PlaylistModalState::PickForTracks { tracks, cursor });
                }
                KeyCode::Up => {
                    cursor = AppState::wrap_prev(cursor, total);
                    app.playlist_modal = Some(PlaylistModalState::PickForTracks { tracks, cursor });
                }
                KeyCode::Down => {
                    cursor = AppState::wrap_next(cursor, total);
                    app.playlist_modal = Some(PlaylistModalState::PickForTracks { tracks, cursor });
                }
                KeyCode::Char('[') => {
                    cursor = AppState::page_up_index(cursor, app.playlist_picker_visible_rows);
                    app.playlist_modal = Some(PlaylistModalState::PickForTracks { tracks, cursor });
                }
                KeyCode::Char(']') => {
                    cursor = AppState::page_down_index(cursor, total, app.playlist_picker_visible_rows);
                    app.playlist_modal = Some(PlaylistModalState::PickForTracks { tracks, cursor });
                }
                KeyCode::Enter => {
                    if cursor < app.local_library.custom_playlists.len() {
                        let pl_id = app.local_library.custom_playlists[cursor].id.clone();
                        let pl_name = app.local_library.custom_playlists[cursor].name.clone();
                        let mut added_count = 0usize;
                        for tr in &tracks {
                            if app.local_library.add_track(&pl_id, tr.clone()) {
                                added_count += 1;
                            }
                        }
                        let _ = app.local_library.save(local_lib_path);
                        app.refresh_active_local_playlist_view();
                        app.status_message = if added_count == 0 {
                            format!("所选歌曲均已在歌单「{}」中", pl_name)
                        } else {
                            format!("已添加 {} 首到「{}」", added_count, pl_name)
                        };
                    } else {
                        app.playlist_modal = Some(PlaylistModalState::InputName {
                            mode: PlaylistInputMode::CreateAndAdd(tracks),
                            input: String::new(),
                        });
                    }
                }
                _ => {
                    app.playlist_modal = Some(PlaylistModalState::PickForTracks { tracks, cursor });
                }
            }
        }
        PlaylistModalState::PickForCollections { collections, mut cursor } => {
            let total = app.local_library.custom_playlists.len() + 1;
            match code {
                KeyCode::Esc => {}
                KeyCode::Up => {
                    cursor = AppState::wrap_prev(cursor, total);
                    app.playlist_modal = Some(PlaylistModalState::PickForCollections { collections, cursor });
                }
                KeyCode::Down => {
                    cursor = AppState::wrap_next(cursor, total);
                    app.playlist_modal = Some(PlaylistModalState::PickForCollections { collections, cursor });
                }
                KeyCode::Enter => {
                    if cursor < app.local_library.custom_playlists.len() {
                        let pl_id = app.local_library.custom_playlists[cursor].id.clone();
                        let pl_name = app.local_library.custom_playlists[cursor].name.clone();
                        let count = collections.len();
                        app.set_status(format!("正在获取 {} 个歌单/专辑曲目并加入「{}」...", count, pl_name));
                        spawn_fetch_and_add_collections(collections, pl_id, pl_name, kugou.clone(), netease.clone(), tx.clone());
                    } else {
                        app.playlist_modal = Some(PlaylistModalState::InputName {
                            mode: PlaylistInputMode::CreateAndAddCollections(collections),
                            input: String::new(),
                        });
                    }
                }
                _ => {
                    app.playlist_modal = Some(PlaylistModalState::PickForCollections { collections, cursor });
                }
            }
        }
        PlaylistModalState::InputName { mode, mut input } => match code {
            KeyCode::Esc => {}
            KeyCode::Backspace => {
                input.pop();
                app.playlist_modal = Some(PlaylistModalState::InputName { mode, input });
            }
            KeyCode::Char(c) => {
                input.push(c);
                app.playlist_modal = Some(PlaylistModalState::InputName { mode, input });
            }
            KeyCode::Enter => match mode {
                PlaylistInputMode::Create => {
                    let pl = app.local_library.create_playlist(input);
                    let name = pl.name.clone();
                    let _ = app.local_library.save(local_lib_path);
                    app.status_message = format!("已创建本地歌单：{}", name);
                }
                PlaylistInputMode::CreateAndAddCollections(collections) => {
                    let pl = app.local_library.create_playlist(input);
                    let pl_id = pl.id.clone();
                    let pl_name = pl.name.clone();
                    let _ = app.local_library.save(local_lib_path);
                    let count = collections.len();
                    app.set_status(format!("已创建「{}」，正在获取 {} 个歌单/专辑曲目...", pl_name, count));
                    spawn_fetch_and_add_collections(collections, pl_id, pl_name, kugou.clone(), netease.clone(), tx.clone());
                }
                PlaylistInputMode::CreateAndAdd(tracks) => {
                    let pl_id = app.local_library.create_playlist(input).id.clone();
                    let mut added_count = 0usize;
                    for tr in &tracks {
                        if app.local_library.add_track(&pl_id, tr.clone()) {
                            added_count += 1;
                        }
                    }
                    let name = app
                        .local_library
                        .custom_playlist(&pl_id)
                        .map(|p| p.name.clone())
                        .unwrap_or_default();
                    let _ = app.local_library.save(local_lib_path);
                    app.refresh_active_local_playlist_view();
                    app.status_message = format!("已创建「{}」并加入 {} 首歌曲", name, added_count);
                }
                PlaylistInputMode::Rename { id } => {
                    let trimmed = input.trim().to_string();
                    if app.local_library.rename_playlist(&id, &trimmed) {
                        let _ = app.local_library.save(local_lib_path);
                        app.refresh_active_local_playlist_view();
                        app.status_message = format!("已重命名为：{}", trimmed);
                    }
                }
            },
            _ => {
                app.playlist_modal = Some(PlaylistModalState::InputName { mode, input });
            }
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_search_key(
    app: &mut AppState,
    code: KeyCode,
    mods: KeyModifiers,
    kugou: &Arc<KugouLiteProvider>,
    netease: &Arc<NeteaseProvider>,
    cache: &CacheManager,
    local_lib_path: &std::path::Path,
    tx: &mpsc::UnboundedSender<BgEvent>,
) {
    match code {
        KeyCode::Esc => {
            if app.search_multi_mode || !app.marked_search.is_empty() {
                app.search_multi_mode = false;
                app.marked_search.clear();
                app.set_status("已退出多选模式");
            } else {
                app.close_search();
            }
        }
        KeyCode::Left => {
            app.switch_search_kind(app.search_kind.prev());
            spawn_search(app, kugou, netease, app.search_page, tx);
        }
        KeyCode::Right => {
            app.switch_search_kind(app.search_kind.next());
            spawn_search(app, kugou, netease, app.search_page, tx);
        }
        KeyCode::Char('1') => app.switch_search_kind(SearchKind::Song),
        KeyCode::Char('2') => app.switch_search_kind(SearchKind::Artist),
        KeyCode::Char('3') => app.switch_search_kind(SearchKind::Album),
        KeyCode::Char('4') => app.switch_search_kind(SearchKind::Playlist),
        KeyCode::Char(']') => {
            if let Some(page) = app.next_search_page() {
                spawn_search(app, kugou, netease, page, tx);
            }
        }
        KeyCode::Char('[') => {
            if let Some(page) = app.prev_search_page() {
                spawn_search(app, kugou, netease, page, tx);
            }
        }
        KeyCode::Tab => app.toggle_search_focus(),
        KeyCode::Char('s') if mods.contains(KeyModifiers::CONTROL) => {
            app.open_source_modal();
        }
        KeyCode::Char(':')
            if app.search_focus == SearchFocus::Results && !app.search_query_dirty =>
        {
            app.open_jump_prompt();
        }
        KeyCode::Char('G')
            if app.search_focus == SearchFocus::Results && !app.search_query_dirty =>
        {
            app.jump_to_last();
        }
        KeyCode::Char('g')
            if app.search_focus == SearchFocus::Results && !app.search_query_dirty =>
        {
            if app.pending_g {
                app.jump_to_first();
            } else {
                app.pending_g = true;
            }
        }
        KeyCode::Char('/') if app.search_focus == SearchFocus::Results => {
            app.search_focus = SearchFocus::Input;
        }
        KeyCode::Char('m')
            if app.search_focus == SearchFocus::Results && !app.search_query_dirty =>
        {
            if app.search_multi_mode {
                app.search_multi_mode = false;
                app.marked_search.clear();
                app.set_status("已退出多选模式");
            } else {
                app.search_multi_mode = true;
                app.marked_search.clear();
                app.set_status("多选模式：Space 选择并下移 · m/Esc 退出");
            }
        }
        KeyCode::Char(' ')
            if app.search_focus == SearchFocus::Results && app.search_multi_mode =>
        {
            AppState::toggle_mark_in(&mut app.marked_search, app.selected_search, app.search_results.len());
            if !app.search_results.is_empty() && app.selected_search + 1 < app.search_results.len() {
                app.selected_search += 1;
            }
        }
        KeyCode::Char('M')
            if app.search_focus == SearchFocus::Results && !app.search_query_dirty =>
        {
            AppState::toggle_mark_all_in(&mut app.marked_search, app.search_results.len());
        }
        KeyCode::Char('*')
            if app.search_focus == SearchFocus::Results && !app.search_query_dirty =>
        {
            let idxs = AppState::selected_or_marked_indices(&app.marked_search, app.selected_search, app.search_results.len());
            let mut count = 0usize;
            for i in idxs {
                match app.search_results.get(i).cloned() {
                    Some(SearchItem::Playlist(pl)) => {
                        if !app.local_library.is_bookmarked(pl.provider, &pl.id) {
                            app.local_library.toggle_bookmark(pl);
                            count += 1;
                        } else if app.marked_search.is_empty() {
                            app.local_library.toggle_bookmark(pl.clone());
                            let _ = app.local_library.save(local_lib_path);
                            app.set_status(format!("已取消收藏：{}", pl.name));
                            return;
                        }
                    }
                    Some(SearchItem::Album(al)) => {
                        let pl = Playlist {
                            provider: al.provider,
                            id: al.id.clone(),
                            name: format!("专辑 · {}", al.name),
                            description: Some(al.artist.clone()),
                            cover_url: al.cover_url.clone(),
                            track_count: al.track_count,
                            creator: Some(al.artist),
                            is_chart: false,
                            extra: std::collections::HashMap::new(),
                        };
                        if !app.local_library.is_bookmarked(pl.provider, &pl.id) {
                            app.local_library.toggle_bookmark(pl);
                            count += 1;
                        }
                    }
                    Some(SearchItem::Track(t)) => {
                        let prov = active_provider_arc(kugou, netease, t.provider);
                        let t_c = t.clone();
                        tokio::spawn(async move {
                            let _ = prov.favorite(&t_c, true).await;
                        });
                        count += 1;
                    }
                    _ => {}
                }
            }
            if count > 0 {
                let _ = app.local_library.save(local_lib_path);
                app.set_status(format!("已收藏 {} 项", count));
            }
            app.search_multi_mode = false;
            app.marked_search.clear();
        }
        KeyCode::Char('a')
            if app.search_focus == SearchFocus::Results && !app.search_query_dirty =>
        {
            let idxs = AppState::selected_or_marked_indices(&app.marked_search, app.selected_search, app.search_results.len());
            let mut tracks: Vec<Track> = Vec::new();
            let mut collections: Vec<CollectionRef> = Vec::new();
            for i in idxs {
                match app.search_results.get(i).cloned() {
                    Some(SearchItem::Track(t)) => tracks.push(t),
                    Some(SearchItem::Playlist(pl)) => collections.push(CollectionRef::Playlist(pl)),
                    Some(SearchItem::Album(al)) => collections.push(CollectionRef::Album(al)),
                    _ => {}
                }
            }
            app.search_multi_mode = false;
            app.marked_search.clear();
            if !tracks.is_empty() {
                app.open_add_tracks_modal(tracks);
            } else if !collections.is_empty() {
                app.open_add_collections_modal(collections);
            }
        }
        KeyCode::Up => {
            if app.search_focus == SearchFocus::Results && !app.search_results.is_empty() {
                if mods.contains(KeyModifiers::SHIFT) {
                    app.selected_search = AppState::jump_prev(app.selected_search, app.search_results.len(), 10);
                } else if let Some(prev) = app.search_step_up() {
                    spawn_search(app, kugou, netease, prev, tx);
                }
            } else {
                app.search_focus = SearchFocus::Input;
            }
        }
        KeyCode::Down => {
            if app.search_focus == SearchFocus::Input && !app.search_results.is_empty() {
                app.search_focus = SearchFocus::Results;
            } else if !app.search_results.is_empty() {
                if mods.contains(KeyModifiers::SHIFT) {
                    app.selected_search = AppState::jump_next(app.selected_search, app.search_results.len(), 10);
                } else if let Some(next) = app.search_step_down() {
                    spawn_search(app, kugou, netease, next, tx);
                }
            }
        }
        KeyCode::Backspace => {
            app.edit_search_pop();
        }
        KeyCode::Enter => {
            if !app.search_enter_should_query() {
                if let Some(selected) = app.search_results.get(app.selected_search).cloned() {
                    match selected {
                        SearchItem::Track(track) => {
                            play_track(app, track, None, kugou, netease, cache, tx);
                            return;
                        }
                        SearchItem::Artist(artist) => {
                            let provider = active_provider_arc(kugou, netease, artist.provider);
                            let tx = tx.clone();
                            app.close_search();
                            tokio::spawn(async move {
                                match provider
                                    .artist_albums(&artist.id, PageRequest::first_page(30))
                                    .await
                                {
                                    Ok(res) => {
                                        let _ = tx.send(BgEvent::AlbumsLoaded {
                                            artist_name: artist.name,
                                            albums: res.items,
                                        });
                                    }
                                    Err(e) => {
                                        let _ = tx.send(BgEvent::Error(e.to_string()));
                                    }
                                }
                            });
                            return;
                        }
                        SearchItem::Album(album) => {
                            let provider = active_provider_arc(kugou, netease, album.provider);
                            let tx = tx.clone();
                            app.close_search();
                            tokio::spawn(async move {
                                match provider.album_tracks(&album.id).await {
                                    Ok(tracks) => {
                                        let _ = tx.send(BgEvent::TracksLoaded {
                                            title: format!("专辑 · {}", album.name),
                                            tracks,
                                        });
                                    }
                                    Err(e) => {
                                        let _ = tx.send(BgEvent::Error(e.to_string()));
                                    }
                                }
                            });
                            return;
                        }
                        SearchItem::Playlist(pl) => {
                            app.active_local_playlist_id = None;
                            app.active_external_playlist = Some(pl.clone());
                            let provider = active_provider_arc(kugou, netease, pl.provider);
                            let tx = tx.clone();
                            app.close_search();
                            tokio::spawn(async move {
                                match provider
                                    .playlist_tracks(&pl.id, PageRequest::first_page(500))
                                    .await
                                {
                                    Ok(res) => {
                                        let _ = tx.send(BgEvent::TracksLoaded {
                                            title: format!("歌单 · {}", pl.name),
                                            tracks: res.items,
                                        });
                                    }
                                    Err(e) => {
                                        let _ = tx.send(BgEvent::Error(e.to_string()));
                                    }
                                }
                            });
                            return;
                        }
                    }
                }
            }
            app.search_query_dirty = false;
            app.pending_search_select_last = false;
            app.pending_search_jump_in_page = None;
            app.search_page = PageRequest::first_page(app.effective_search_page_size());
            spawn_search(app, kugou, netease, app.search_page, tx);
        }
        KeyCode::Char(c)
            if app.search_focus == SearchFocus::Input && !mods.contains(KeyModifiers::CONTROL) =>
        {
            app.edit_search_push(c);
        }
        _ => {}
    }
}

fn handle_list_filter_key(app: &mut AppState, code: KeyCode, mods: KeyModifiers) {
    match code {
        KeyCode::Esc => app.clear_list_filter(),
        KeyCode::Enter => app.commit_list_filter(),
        KeyCode::Char('f') if mods.contains(KeyModifiers::CONTROL) => {
            app.commit_list_filter();
            app.open_search();
        }
        KeyCode::Backspace => app.filter_pop_char(),
        KeyCode::Up => {
            let len = app.list_filter_count();
            let shift = mods.contains(KeyModifiers::SHIFT);
            if app.list_filter_target == FocusedPane::Sidebar {
                app.selected_sidebar = if shift {
                    AppState::jump_prev(app.selected_sidebar, len, 10)
                } else {
                    AppState::wrap_prev(app.selected_sidebar, len)
                };
            } else if app.showing_albums {
                app.selected_album = if shift {
                    AppState::jump_prev(app.selected_album, len, 10)
                } else {
                    AppState::wrap_prev(app.selected_album, len)
                };
            } else {
                app.selected_track = if shift {
                    AppState::jump_prev(app.selected_track, len, 10)
                } else {
                    AppState::wrap_prev(app.selected_track, len)
                };
            }
        }
        KeyCode::Down => {
            let len = app.list_filter_count();
            let shift = mods.contains(KeyModifiers::SHIFT);
            if app.list_filter_target == FocusedPane::Sidebar {
                app.selected_sidebar = if shift {
                    AppState::jump_next(app.selected_sidebar, len, 10)
                } else {
                    AppState::wrap_next(app.selected_sidebar, len)
                };
            } else if app.showing_albums {
                app.selected_album = if shift {
                    AppState::jump_next(app.selected_album, len, 10)
                } else {
                    AppState::wrap_next(app.selected_album, len)
                };
            } else {
                app.selected_track = if shift {
                    AppState::jump_next(app.selected_track, len, 10)
                } else {
                    AppState::wrap_next(app.selected_track, len)
                };
            }
        }
        KeyCode::Char(c) if !mods.contains(KeyModifiers::CONTROL) => {
            app.filter_push_char(c);
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn handle_fullscreen_key(
    app: &mut AppState,
    code: KeyCode,
    mods: KeyModifiers,
    sessions: &mut SessionStore,
    kugou: &Arc<KugouLiteProvider>,
    netease: &Arc<NeteaseProvider>,
    player: &AudioPlayer,
    cache: &CacheManager,
    local_lib_path: &std::path::Path,
    tx: &mpsc::UnboundedSender<BgEvent>,
) {
    // STRICT case-sensitive isolation in v1.5.2 fullscreen mode:
    // Allow: f/Esc exit, q quit, l queue, Ctrl+f search, s source, Q quality, ; settings,
    //        ? help, L login, Space, Left/Right (+Shift), </>/,/., +/-/=, r, y, v, Ctrl+Up/Down.
    // Block: F, t, b, Tab, Enter, Up/Down (plain), /, m/M, a, d, n, R, *, #, gg/G, :, Ctrl+Left/Right.
    match code {
        KeyCode::Char('f') if mods.contains(KeyModifiers::CONTROL) => app.open_search(),
        KeyCode::Char('f') | KeyCode::Esc => app.exit_fullscreen(),
        KeyCode::Char('q') => app.should_quit = true,
        KeyCode::Up if mods.contains(KeyModifiers::CONTROL) => app.resize_fullscreen_split(4),
        KeyCode::Down if mods.contains(KeyModifiers::CONTROL) => app.resize_fullscreen_split(-4),
        KeyCode::Char('l')
        | KeyCode::Char('L')
        | KeyCode::Char('s')
        | KeyCode::Char('Q')
        | KeyCode::Char(';')
        | KeyCode::Char('?')
        | KeyCode::Char(' ')
        | KeyCode::Left
        | KeyCode::Right
        | KeyCode::Char('<')
        | KeyCode::Char(',')
        | KeyCode::Char('>')
        | KeyCode::Char('.')
        | KeyCode::Char('+')
        | KeyCode::Char('=')
        | KeyCode::Char('-')
        | KeyCode::Char('r')
        | KeyCode::Char('y')
        | KeyCode::Char('v') => {
            handle_main_key(app, code, mods, sessions, kugou, netease, player, cache, local_lib_path, tx);
        }
        _ => {}
    }
}

fn handle_main_key(
    app: &mut AppState,
    code: KeyCode,
    mods: KeyModifiers,
    sessions: &mut SessionStore,
    kugou: &Arc<KugouLiteProvider>,
    netease: &Arc<NeteaseProvider>,
    player: &AudioPlayer,
    cache: &CacheManager,
    local_lib_path: &std::path::Path,
    tx: &mpsc::UnboundedSender<BgEvent>,
) {
    match code {
        KeyCode::Char('q') => app.should_quit = true,
        KeyCode::Char('Q') => app.open_quality_modal(),
        KeyCode::Char('l') => app.open_queue_modal(),
        KeyCode::Char(';') => app.open_cache_modal(cache.stats()),
        KeyCode::Tab => {
            if app.sidebar_drawer_open {
                app.close_sidebar_drawer();
            } else if app.areas.sidebar_auto_hidden {
                app.open_sidebar_drawer();
            } else {
                app.focus_next_pane();
            }
        }
        KeyCode::Left if mods.contains(KeyModifiers::CONTROL) => {
            let (term_w, _) = crossterm::terminal::size().unwrap_or((120, 36));
            app.resize_width(-2, term_w);
            app.sync_to_session(sessions, player.volume());
            let _ = sessions.save_default();
        }
        KeyCode::Right if mods.contains(KeyModifiers::CONTROL) => {
            let (term_w, _) = crossterm::terminal::size().unwrap_or((120, 36));
            app.resize_width(2, term_w);
            app.sync_to_session(sessions, player.volume());
            let _ = sessions.save_default();
        }
        KeyCode::Up if mods.contains(KeyModifiers::CONTROL) => {
            let (_, term_h) = crossterm::terminal::size().unwrap_or((120, 36));
            app.resize_height(-1, term_h);
            app.sync_to_session(sessions, player.volume());
            let _ = sessions.save_default();
        }
        KeyCode::Down if mods.contains(KeyModifiers::CONTROL) => {
            let (_, term_h) = crossterm::terminal::size().unwrap_or((120, 36));
            app.resize_height(1, term_h);
            app.sync_to_session(sessions, player.volume());
            let _ = sessions.save_default();
        }
        KeyCode::Left => {
            let delta = AppState::seek_delta_ms(mods.contains(KeyModifiers::SHIFT), false);
            if let Some(pos) = player.seek_by(delta) {
                let secs = delta / 1000;
                app.set_status(format!("快退 {}s → {}", secs, sonata_core::format_duration_ms(pos)));
            }
        }
        KeyCode::Right => {
            let delta = AppState::seek_delta_ms(mods.contains(KeyModifiers::SHIFT), true);
            if let Some(pos) = player.seek_by(delta) {
                let secs = delta / 1000;
                app.set_status(format!("快进 +{}s → {}", secs, sonata_core::format_duration_ms(pos)));
            }
        }
        KeyCode::Char('t') => {
            if !app.areas.sidebar_auto_hidden || app.sidebar_drawer_open {
                app.cycle_sidebar_mode();
            }
        }
        KeyCode::Char('s') => app.open_source_modal(),
        KeyCode::Char('?') => app.toggle_help(),
        KeyCode::Char('v') => {
            app.cycle_visualizer();
            app.sync_to_session(sessions, player.volume());
            let _ = sessions.save_default();
        }
        KeyCode::Char('y') => {
            app.toggle_lyrics();
            app.sync_to_session(sessions, player.volume());
            let _ = sessions.save_default();
        }
        KeyCode::Char('r') => {
            app.cycle_playback_mode();
            app.sync_to_session(sessions, player.volume());
            let _ = sessions.save_default();
        }
        KeyCode::Char(':') => app.open_jump_prompt(),
        KeyCode::Char('G') => app.jump_to_last(),
        KeyCode::Char('g') => {
            if app.pending_g {
                app.jump_to_first();
            } else {
                app.pending_g = true;
            }
        }
        KeyCode::Char('/') => app.open_list_filter(),
        KeyCode::Char('f') if mods.contains(KeyModifiers::CONTROL) => app.open_search(),
        KeyCode::Char(' ') => {
            if app.focused_pane == FocusedPane::Sidebar && app.sidebar_multi_mode {
                let entries = app.sidebar_entries();
                let vis = app.sidebar_indices_for(&entries);
                if let Some(&real_i) = vis.get(app.selected_sidebar) {
                    if entries.get(real_i).is_some_and(SidebarEntry::is_multi_selectable) {
                        AppState::toggle_mark_in(&mut app.marked_sidebar, app.selected_sidebar, vis.len());
                    }
                }
                if !vis.is_empty() && app.selected_sidebar + 1 < vis.len() {
                    app.selected_sidebar += 1;
                }
            } else if app.focused_pane == FocusedPane::Main && app.main_multi_mode {
                let len = if app.showing_albums {
                    app.visible_main_album_indices().len()
                } else {
                    app.visible_main_track_indices().len()
                };
                AppState::toggle_mark_in(&mut app.marked_tracks, app.selected_track, len);
                if len > 0 && app.selected_track + 1 < len {
                    app.selected_track += 1;
                }
            } else if app.restored_paused {
                if let Some(track) = app.now_playing.clone() {
                    let seek_ms = app.take_pending_resume_seek();
                    play_track_at(app, track, None, seek_ms, kugou, netease, cache, tx);
                }
            } else {
                player.toggle_pause();
            }
        }
        KeyCode::Char('<') | KeyCode::Char(',') => {
            if let Some(prev) = app.prev_queue_track() {
                play_track_with_direction(app, prev, None, None, PlayDirection::Prev, 0, kugou, netease, cache, tx);
            }
        }
        KeyCode::Char('>') | KeyCode::Char('.') => {
            if let Some(next) = app.next_queue_track() {
                play_track_with_direction(app, next, None, None, PlayDirection::Next, 0, kugou, netease, cache, tx);
            }
        }
        KeyCode::Char('m') => {
            if app.focused_pane == FocusedPane::Sidebar {
                if app.sidebar_multi_mode {
                    app.sidebar_multi_mode = false;
                    app.marked_sidebar.clear();
                    app.set_status("已退出多选模式");
                } else {
                    app.sidebar_multi_mode = true;
                    app.marked_sidebar.clear();
                    app.set_status("多选模式：Space 选择并下移 · m/Esc 退出");
                }
            } else if app.main_multi_mode {
                app.main_multi_mode = false;
                app.marked_tracks.clear();
                app.set_status("已退出多选模式");
            } else {
                app.main_multi_mode = true;
                app.marked_tracks.clear();
                app.set_status("多选模式：Space 选择并下移 · m/Esc 退出");
            }
        }
        KeyCode::Char('M') => {
            if app.focused_pane == FocusedPane::Sidebar {
                let entries = app.sidebar_entries();
                let vis = app.sidebar_indices_for(&entries);
                let selectable: Vec<usize> = vis
                    .iter()
                    .enumerate()
                    .filter(|(_, &real_i)| entries.get(real_i).is_some_and(SidebarEntry::is_multi_selectable))
                    .map(|(vi, _)| vi)
                    .collect();
                if !selectable.is_empty() && selectable.iter().all(|vi| app.marked_sidebar.contains(vi)) {
                    app.marked_sidebar.clear();
                } else {
                    app.sidebar_multi_mode = true;
                    app.marked_sidebar = selectable.into_iter().collect();
                }
            } else {
                let len = app.visible_main_track_indices().len();
                if len > 0 && app.marked_tracks.len() == len {
                    app.marked_tracks.clear();
                } else {
                    app.main_multi_mode = true;
                    AppState::toggle_mark_all_in(&mut app.marked_tracks, len);
                }
            }
        }
        KeyCode::Char('+') | KeyCode::Char('=') => {
            let next = (player.volume() + 0.05).clamp(0.0, 1.0);
            player.set_volume(next);
            if next > 0.001 {
                app.last_nonzero_volume = next;
            }
            app.sync_to_session(sessions, next);
            let _ = sessions.save_default();
        }
        KeyCode::Char('-') => {
            let next = (player.volume() - 0.05).clamp(0.0, 1.0);
            player.set_volume(next);
            if next > 0.001 {
                app.last_nonzero_volume = next;
            }
            app.sync_to_session(sessions, next);
            let _ = sessions.save_default();
        }
        KeyCode::Char('a') => {
            if app.focused_pane == FocusedPane::Sidebar {
                let entries = app.sidebar_entries();
                let vis = app.sidebar_indices_for(&entries);
                let idxs = AppState::selected_or_marked_indices(&app.marked_sidebar, app.selected_sidebar, vis.len());
                let mut collections = Vec::new();
                for vi in idxs {
                    let Some(&ri) = vis.get(vi) else { continue };
                    match entries.get(ri).cloned() {
                        Some(SidebarEntry::ChildPlaylist { playlist: pl, .. })
                        | Some(SidebarEntry::Bookmarked(pl)) => {
                            collections.push(CollectionRef::Playlist(pl.clone()));
                        }
                        Some(SidebarEntry::LeafAction { id, title }) => {
                            collections.push(CollectionRef::LeafAction {
                                provider: app.provider_filter.active_provider(),
                                id,
                                title,
                            });
                        }
                        _ => {}
                    }
                }
                app.sidebar_multi_mode = false;
                app.marked_sidebar.clear();
                app.open_add_collections_modal(collections);
            } else if app.showing_albums {
                let vis = app.visible_main_album_indices();
                let idxs = AppState::selected_or_marked_indices(&app.marked_tracks, app.selected_album, vis.len());
                let collections: Vec<CollectionRef> = idxs
                    .into_iter()
                    .filter_map(|vi| vis.get(vi).copied().and_then(|ri| app.drill_albums.get(ri).cloned()))
                    .map(CollectionRef::Album)
                    .collect();
                app.main_multi_mode = false;
                app.marked_tracks.clear();
                app.open_add_collections_modal(collections);
            } else {
                let vis = app.visible_main_track_indices();
                let idxs = AppState::selected_or_marked_indices(&app.marked_tracks, app.selected_track, vis.len());
                let tracks: Vec<Track> = idxs
                    .into_iter()
                    .filter_map(|vi| vis.get(vi).copied().and_then(|ri| app.main_tracks.get(ri).cloned()))
                    .collect();
                app.main_multi_mode = false;
                app.marked_tracks.clear();
                app.open_add_tracks_modal(tracks);
            }
        }
        KeyCode::Char('f') => {
            app.toggle_fullscreen();
        }
        KeyCode::Char('*') => {
            if app.focused_pane == FocusedPane::Sidebar {
                let entries = app.sidebar_entries();
                let vis = app.sidebar_indices_for(&entries);
                let idxs = AppState::selected_or_marked_indices(&app.marked_sidebar, app.selected_sidebar, vis.len());
                let mut added_count = 0usize;
                let mut removed_name = None;
                let playlists: Vec<_> = idxs.into_iter().filter_map(|vi| {
                    match entries.get(*vis.get(vi)?)? {
                        SidebarEntry::ChildPlaylist { playlist, .. } | SidebarEntry::Bookmarked(playlist) => Some((*playlist).clone()),
                        _ => None,
                    }
                }).collect();
                for pl in playlists {
                    if !app.local_library.is_bookmarked(pl.provider, &pl.id) {
                        app.local_library.toggle_bookmark(pl);
                        added_count += 1;
                    } else if app.marked_sidebar.is_empty() {
                        app.local_library.remove_bookmark(pl.provider, &pl.id);
                        removed_name = Some(pl.name);
                    }
                }
                let _ = app.local_library.save(local_lib_path);
                app.marked_sidebar.clear();
                let entries_len = app.sidebar_entries().len();
                app.selected_sidebar = app.selected_sidebar.min(entries_len.saturating_sub(1));
                if let Some(name) = removed_name {
                    app.status_message = format!("已取消收藏：{}", name);
                } else if added_count > 0 {
                    app.status_message = format!("已收藏 {} 个歌单", added_count);
                }
            } else if let Some(pl) = app.active_external_playlist.clone() {
                let added = app.local_library.toggle_bookmark(pl.clone());
                let _ = app.local_library.save(local_lib_path);
                app.status_message = if added {
                    format!("已收藏歌单：{}", pl.name)
                } else {
                    format!("已取消收藏：{}", pl.name)
                };
            }
        }
        KeyCode::Char('n') if app.focused_pane == FocusedPane::Sidebar => {
            app.open_create_playlist_modal();
        }
        KeyCode::Char('R') if app.focused_pane == FocusedPane::Sidebar => {
            if let Some(ri) = app.real_sidebar_index(app.selected_sidebar) {
                if let Some(SidebarEntry::Local(pl)) = app.sidebar_entries().get(ri).cloned() {
                    app.open_rename_playlist_modal(pl.id.clone(), pl.name.clone());
                }
            }
        }
        KeyCode::Char('d') if app.focused_pane == FocusedPane::Sidebar => {
            let entries = app.sidebar_entries();
            let vis = app.sidebar_indices_for(&entries);
            let idxs = AppState::selected_or_marked_indices(&app.marked_sidebar, app.selected_sidebar, vis.len());
            let targets: Vec<_> = idxs.into_iter().filter_map(|vi| {
                match entries.get(*vis.get(vi)?)? {
                    SidebarEntry::Local(pl) => Some((None, pl.id.clone())),
                    SidebarEntry::Bookmarked(pl) => Some((Some(pl.provider), pl.id.clone())),
                    _ => None,
                }
            }).collect();
            let mut removed = 0usize;
            for (source, id) in targets {
                let deleted = match source {
                    Some(provider) => app.local_library.remove_bookmark(provider, &id),
                    None => app.local_library.delete_playlist(&id),
                };
                removed += usize::from(deleted);
            }
            if removed > 0 {
                let _ = app.local_library.save(local_lib_path);
                app.refresh_active_local_playlist_view();
                app.status_message = format!("已移除 {} 个歌单", removed);
            }
            app.marked_sidebar.clear();
            let len = app.sidebar_entries().len();
            app.selected_sidebar = app.selected_sidebar.min(len.saturating_sub(1));
        }
        KeyCode::Char('d') => {
            if app.focused_pane == FocusedPane::Main {
                if let Some(pl_id) = app.active_local_playlist_id.clone() {
                    let vis = app.visible_main_track_indices();
                    let vis_idxs = AppState::selected_or_marked_indices(&app.marked_tracks, app.selected_track, vis.len());
                    let mut idxs: Vec<usize> = vis_idxs.into_iter().filter_map(|vi| vis.get(vi).copied()).collect();
                    idxs.sort_unstable_by(|a, b| b.cmp(a));
                    let mut removed = 0usize;
                    for i in idxs {
                        if app.local_library.remove_track(&pl_id, i).is_some() {
                            removed += 1;
                        }
                    }
                    if removed > 0 {
                        let _ = app.local_library.save(local_lib_path);
                        app.refresh_active_local_playlist_view();
                        app.status_message = format!("已移除 {} 首", removed);
                    }
                    app.marked_tracks.clear();
                    return;
                }
            }
            // STRICT whitelist: 'd' in Main only removes from a local playlist.
        }
        KeyCode::Char('L') => {
            let pid = match app.provider_filter {
                ProviderFilter::Netease => ProviderId::Netease,
                _ => ProviderId::KugouLite,
            };
            app.open_qr_modal(pid);
            let provider = active_provider_arc(kugou, netease, pid);
            let tx = tx.clone();
            tokio::spawn(async move {
                match provider.qr_start().await {
                    Ok(s) => { let _ = tx.send(BgEvent::QrStarted(s)); }
                    Err(e) => { let _ = tx.send(BgEvent::Error(e.to_string())); }
                }
            });
        }
        KeyCode::Esc if !app.list_filter_query.is_empty() => {
            app.clear_list_filter();
        }
        KeyCode::Esc if app.focused_pane == FocusedPane::Sidebar && (app.sidebar_multi_mode || !app.marked_sidebar.is_empty()) => {
            app.sidebar_multi_mode = false;
            app.marked_sidebar.clear();
            app.set_status("已退出多选模式");
        }
        KeyCode::Esc if app.focused_pane == FocusedPane::Main && (app.main_multi_mode || !app.marked_tracks.is_empty()) => {
            app.main_multi_mode = false;
            app.marked_tracks.clear();
            app.set_status("已退出多选模式");
        }
        KeyCode::Esc if app.sidebar_drawer_open => {
            app.close_sidebar_drawer();
        }
        KeyCode::Esc if app.showing_albums => {
            app.showing_albums = false;
            app.main_title = "曲目列表".into();
        }
        KeyCode::Up => {
            let shift = code == KeyCode::Up && mods.contains(KeyModifiers::SHIFT);
            if app.focused_pane == FocusedPane::Sidebar {
                let len = app.visible_sidebar_indices().len();
                app.selected_sidebar = if shift {
                    AppState::jump_prev(app.selected_sidebar, len, 10)
                } else {
                    AppState::wrap_prev(app.selected_sidebar, len)
                };
            } else if app.showing_albums {
                let len = app.visible_main_album_indices().len();
                app.selected_album = if shift {
                    AppState::jump_prev(app.selected_album, len, 10)
                } else {
                    AppState::wrap_prev(app.selected_album, len)
                };
            } else {
                let len = app.visible_main_track_indices().len();
                app.selected_track = if shift {
                    AppState::jump_prev(app.selected_track, len, 10)
                } else {
                    AppState::wrap_prev(app.selected_track, len)
                };
            }
        }
        KeyCode::Down => {
            let shift = code == KeyCode::Down && mods.contains(KeyModifiers::SHIFT);
            if app.focused_pane == FocusedPane::Sidebar {
                let len = app.visible_sidebar_indices().len();
                app.selected_sidebar = if shift {
                    AppState::jump_next(app.selected_sidebar, len, 10)
                } else {
                    AppState::wrap_next(app.selected_sidebar, len)
                };
            } else if app.showing_albums {
                let len = app.visible_main_album_indices().len();
                app.selected_album = if shift {
                    AppState::jump_next(app.selected_album, len, 10)
                } else {
                    AppState::wrap_next(app.selected_album, len)
                };
            } else {
                let len = app.visible_main_track_indices().len();
                app.selected_track = if shift {
                    AppState::jump_next(app.selected_track, len, 10)
                } else {
                    AppState::wrap_next(app.selected_track, len)
                };
            }
        }
        KeyCode::Char('[') => {
            if app.focused_pane == FocusedPane::Sidebar {
                let (sel, off) = AppState::page_up_viewport(app.sidebar_scroll_offset, app.sidebar_effective_page_rows());
                app.selected_sidebar = sel;
                app.sidebar_scroll_offset = off;
            } else if app.showing_albums {
                let (sel, off) = AppState::page_up_viewport(app.main_scroll_offset, app.main_visible_rows);
                app.selected_album = sel;
                app.main_scroll_offset = off;
            } else {
                let (sel, off) = AppState::page_up_viewport(app.main_scroll_offset, app.main_visible_rows);
                app.selected_track = sel;
                app.main_scroll_offset = off;
            }
        }
        KeyCode::Char(']') => {
            if app.focused_pane == FocusedPane::Sidebar {
                let total = app.visible_sidebar_indices().len();
                let (sel, off) = AppState::page_down_viewport(app.sidebar_scroll_offset, total, app.sidebar_effective_page_rows());
                app.selected_sidebar = sel;
                app.sidebar_scroll_offset = off;
            } else if app.showing_albums {
                let total = app.visible_main_album_indices().len();
                let (sel, off) = AppState::page_down_viewport(app.main_scroll_offset, total, app.main_visible_rows);
                app.selected_album = sel;
                app.main_scroll_offset = off;
            } else {
                let total = app.visible_main_track_indices().len();
                let (sel, off) = AppState::page_down_viewport(app.main_scroll_offset, total, app.main_visible_rows);
                app.selected_track = sel;
                app.main_scroll_offset = off;
            }
        }
        KeyCode::Backspace if app.focused_pane == FocusedPane::Sidebar => {
            app.collapse_parent_of_selected_sidebar();
        }
        KeyCode::Enter => {
            if app.focused_pane == FocusedPane::Sidebar {
                let real_sb = app.real_sidebar_index(app.selected_sidebar);
                match real_sb.and_then(|i| app.sidebar_entries().get(i).cloned()) {
                    Some(SidebarEntry::GroupHeader { group, .. }) => {
                        let expanded = app.toggle_discover_group(group);
                        if expanded {
                            match group {
                                app::DiscoverGroup::Charts => {
                                    if app.charts.is_empty() {
                                        spawn_load_charts(app.provider_filter, kugou.clone(), netease.clone(), tx.clone());
                                    }
                                }
                                app::DiscoverGroup::Recommended => {
                                    if !app.recommended_loaded {
                                        spawn_load_recommended(app.provider_filter, kugou.clone(), netease.clone(), tx.clone());
                                    }
                                }
                                app::DiscoverGroup::MyPlaylists => {
                                    if app.is_active_provider_logged_in() && !app.library_loaded {
                                        spawn_load_library(app.provider_filter, kugou.clone(), netease.clone(), tx.clone());
                                    }
                                }
                                app::DiscoverGroup::LocalAlbums
                                | app::DiscoverGroup::LocalArtists
                                | app::DiscoverGroup::LocalFolders => {
                                    let local = local_provider();
                                    refresh_local_views(app, &local);
                                }
                            }
                        }
                    }
                    Some(SidebarEntry::LeafAction { id, title }) => {
                        if id == "local_all" {
                            let local = local_provider();
                            let tracks = local.index_snapshot().tracks;
                            app.active_local_playlist_id = None;
                            app.active_external_playlist = None;
                            app.showing_albums = false;
                            app.main_title = "本地音乐 · 全部歌曲".into();
                            app.main_tracks = tracks;
                            app.selected_track = 0;
                            app.main_scroll_offset = 0;
                            app.marked_tracks.clear();
                            if app.sidebar_drawer_open {
                                app.close_sidebar_drawer();
                            } else {
                                app.focus_main();
                            }
                        } else if !app.is_active_provider_logged_in() {
                            app.set_status("请先按 L 登录查看");
                        } else {
                            let pid = app.provider_filter.active_provider();
                            let provider = active_provider_arc(kugou, netease, pid);
                            let tx = tx.clone();
                            app.active_local_playlist_id = None;
                            app.active_external_playlist = None;
                            if app.sidebar_drawer_open {
                                app.close_sidebar_drawer();
                            }
                            let title_owned = title.to_string();
                            tokio::spawn(async move {
                                let res = match id {
                                    "daily_recommend" => provider.daily_recommend_songs().await,
                                    "personal_fm" => provider.personal_fm().await,
                                    _ => Ok(Vec::new()),
                                };
                                match res {
                                    Ok(tracks) => {
                                        let _ = tx.send(BgEvent::TracksLoaded {
                                            title: title_owned,
                                            tracks,
                                        });
                                    }
                                    Err(e) => {
                                        let _ = tx.send(BgEvent::Error(e.to_string()));
                                    }
                                }
                            });
                        }
                    }
                    Some(SidebarEntry::GroupHint { .. }) => {}
                    Some(SidebarEntry::ChildPlaylist { playlist: pl, .. })
                    | Some(SidebarEntry::Bookmarked(pl)) => {
                        let pl = pl.clone();
                        app.active_local_playlist_id = None;
                        app.active_external_playlist = Some(pl.clone());
                        if app.sidebar_drawer_open {
                            app.close_sidebar_drawer();
                        }
                        let provider = active_provider_arc(kugou, netease, pl.provider);
                        let tx = tx.clone();
                        tokio::spawn(async move {
                            match provider.playlist_tracks(&pl.id, PageRequest::first_page(500)).await {
                                Ok(res) => {
                                    let _ = tx.send(BgEvent::TracksLoaded {
                                        title: pl.name,
                                        tracks: res.items,
                                    });
                                }
                                Err(e) => { let _ = tx.send(BgEvent::Error(e.to_string())); }
                            }
                        });
                    }
                    Some(SidebarEntry::Local(pl)) => {
                        let pl = pl.clone();
                        app.clear_list_filter_if_target(FocusedPane::Main);
                        app.active_external_playlist = None;
                        app.active_local_playlist_id = Some(pl.id.clone());
                        app.showing_albums = false;
                        app.main_title = format!("歌单 · {}", pl.name);
                        app.main_tracks = pl.tracks;
                        app.selected_track = 0;
                        app.main_scroll_offset = 0;
                        app.marked_tracks.clear();
                        if app.sidebar_drawer_open {
                            app.close_sidebar_drawer();
                        } else {
                            app.focus_main();
                        }
                    }
                    None => {}
                }
            } else if app.showing_albums {
                if let Some(album) = app.real_main_album_index(app.selected_album).and_then(|i| app.drill_albums.get(i).cloned()) {
                    let provider = active_provider_arc(kugou, netease, album.provider);
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        match provider.album_tracks(&album.id).await {
                            Ok(tracks) => {
                                let _ = tx.send(BgEvent::TracksLoaded {
                                    title: format!("专辑 · {}", album.name),
                                    tracks,
                                });
                            }
                            Err(e) => { let _ = tx.send(BgEvent::Error(e.to_string())); }
                        }
                    });
                }
            } else if let Some(real_idx) = app.real_main_track_index(app.selected_track) {
                if let Some(track) = app.main_tracks.get(real_idx).cloned() {
                    let pq = Some((app.main_tracks.clone(), real_idx));
                    play_track(app, track, pq, kugou, netease, cache, tx);
                }
            } else if app.main_tracks.is_empty() {
                if let Some(pl) = app.active_sidebar_items().get(app.selected_sidebar).cloned() {
                let provider = active_provider_arc(kugou, netease, pl.provider);
                let tx = tx.clone();
                tokio::spawn(async move {
                    match provider.playlist_tracks(&pl.id, PageRequest::first_page(500)).await {
                        Ok(res) => {
                            let _ = tx.send(BgEvent::TracksLoaded {
                                title: pl.name,
                                tracks: res.items,
                            });
                        }
                        Err(e) => { let _ = tx.send(BgEvent::Error(e.to_string())); }
                    }
                });
                }
            }
        }
        _ => {}
    }
}

fn play_track(
    app: &mut AppState,
    track: Track,
    pending_queue: Option<(Vec<Track>, usize)>,
    kugou: &Arc<KugouLiteProvider>,
    netease: &Arc<NeteaseProvider>,
    cache: &CacheManager,
    tx: &mpsc::UnboundedSender<BgEvent>,
) {
    play_track_at(app, track, pending_queue, None, kugou, netease, cache, tx);
}

#[allow(clippy::too_many_arguments)]
fn play_track_at(
    app: &mut AppState,
    track: Track,
    pending_queue: Option<(Vec<Track>, usize)>,
    resume_seek_ms: Option<u64>,
    kugou: &Arc<KugouLiteProvider>,
    netease: &Arc<NeteaseProvider>,
    cache: &CacheManager,
    tx: &mpsc::UnboundedSender<BgEvent>,
) {
    play_track_with_direction(
        app,
        track,
        pending_queue,
        resume_seek_ms,
        PlayDirection::Manual,
        0,
        kugou,
        netease,
        cache,
        tx,
    );
}

#[allow(clippy::too_many_arguments)]
fn play_track_with_direction(
    app: &mut AppState,
    track: Track,
    pending_queue: Option<(Vec<Track>, usize)>,
    resume_seek_ms: Option<u64>,
    direction: PlayDirection,
    skip_count: usize,
    kugou: &Arc<KugouLiteProvider>,
    netease: &Arc<NeteaseProvider>,
    cache: &CacheManager,
    tx: &mpsc::UnboundedSender<BgEvent>,
) {
    let provider = active_provider_arc(kugou, netease, track.provider);
    let kugou_clone = kugou.clone();
    let netease_clone = netease.clone();
    let cross_enabled = app.cross_source_fallback;
    let quality = app.quality;
    let playback_gen = app.next_playback_generation();
    // Keep the currently playing track's lyrics intact until TrackReady is accepted,
    // so a failed stream resolve (e.g. copyright/VIP error 3) never wipes live lyrics.
    app.status_message = format!("正在解析 [{}] {} ...", quality.short_label(), track.title);

    let c_audio = cache.clone();
    let tx_play = tx.clone();
    let mut track = track;
    app.playback_pending = true;
    let request = tokio::spawn(async move {
        let fail = |message| {
            let _ = tx_play.send(BgEvent::TrackFailed { generation: playback_gen, message });
        };
        let mut lyrics_track: Track = track.clone();
        let mut lyrics_provider = provider.clone();
        let cached = if track.provider == ProviderId::Local {
            None
        } else if let Some(path) = c_audio.existing_audio_path(track.provider, &track.id) {
            // An empty or invalid old cache entry should not poison every retry.
            AudioPlayer::prepare_file(path).await.ok()
        } else {
            None
        };
        let (audio, status_label) = if track.provider == ProviderId::Local {
            let raw_path = track.extra.get("local_path").unwrap_or(&track.id);
            let pb = std::path::PathBuf::from(raw_path);
            let audio = match AudioPlayer::prepare_file(pb.clone()).await {
                Ok(audio) => audio,
                Err(e) => { fail(format!("无法播放本地文件 {raw_path}：{e}")); return; }
            };
            if track.cover_url.is_none() {
                let covers_dir = c_audio.root().join("covers");
                track.cover_url = tokio::task::spawn_blocking(move || {
                    LocalProvider::materialize_cover_art_url(&pb, &covers_dir)
                }).await.ok().flatten();
            }
            (audio, format!("正在播放 [本地音乐] {}", track.title))
        } else if let Some(audio) = cached {
            (audio, format!("正在播放 [缓存] {}", track.title))
        } else {
            let mut resolved: Option<(sonata_core::StreamInfo, Option<String>, Option<Track>)> = None;
            let mut primary_err: Option<String> = None;
            let mut primary_skip_reason: Option<&'static str> = None;
            let mut deferred_trial: Option<sonata_core::StreamInfo> = None;

            // Step 1 & 2: primary ID + same-source studio-only resolution.
            match track.provider {
                ProviderId::Netease => match netease_clone.resolve_studio_only(&track, quality).await {
                    Ok(info) => resolved = Some((info, None, None)),
                    Err(reason) => primary_err = Some(reason),
                },
                ProviderId::KugouLite => match kugou_clone.resolve_stream_with_quality(&track, quality).await {
                    Ok(info) => {
                        if cross_enabled && is_trial_note(info.fallback_note.as_deref()) {
                            primary_err = Some("仅返回试听片段".into());
                            deferred_trial = Some(info);
                        } else {
                            resolved = Some((info, None, None));
                        }
                    }
                    Err(e) => {
                        primary_skip_reason = match e {
                            sonata_core::SonataError::Api { code: 3, .. } => Some("无版权"),
                            sonata_core::SonataError::Api { code: 2, .. } => Some("版权/VIP受限"),
                            _ => None,
                        };
                        primary_err = Some(e.to_string());
                    }
                },
                ProviderId::Local => {
                    primary_err = Some("本地文件不可读".into());
                }
            }

            // Step 3: MusicFree-style cross-source fallback (studio matches only, skip trial clips).
            if resolved.is_none() && cross_enabled {
                let target_pid = match track.provider {
                    ProviderId::Netease => ProviderId::KugouLite,
                    ProviderId::KugouLite => ProviderId::Netease,
                    ProviderId::Local => ProviderId::Netease,
                };
                let target_provider = active_provider_arc(&kugou_clone, &netease_clone, target_pid);
                let first_artist = track
                    .artists
                    .first()
                    .map(String::as_str)
                    .unwrap_or("")
                    .trim();
                let query = if first_artist.is_empty() {
                    track.title.clone()
                } else {
                    format!("{} {}", track.title, first_artist)
                };
                if let Ok(page) = target_provider
                    .search(sonata_core::SearchKind::Song, &query, sonata_core::PageRequest::first_page(20))
                    .await
                {
                    let candidates: Vec<Track> = page
                        .items
                        .into_iter()
                        .filter_map(|item| match item {
                            sonata_core::SearchItem::Track(t) => Some(t),
                            _ => None,
                        })
                        .collect();
                    let ranked = rank_cross_source_matches(&track, &candidates);
                    for cand in ranked.into_iter().take(5) {
                        let maybe_info = match target_pid {
                            ProviderId::Netease => netease_clone.resolve_studio_only(&cand, quality).await.ok(),
                            ProviderId::KugouLite => kugou_clone
                                .resolve_stream_with_quality(&cand, quality)
                                .await
                                .ok()
                                .filter(|i| !is_trial_note(i.fallback_note.as_deref())),
                            ProviderId::Local => None,
                        };
                        if let Some(info) = maybe_info {
                            let reason = primary_err.as_deref().unwrap_or("无音源");
                            let label = format!(
                                "{}原版不可播({})，已换源{}：{}",
                                provider_short_cn(track.provider),
                                reason,
                                provider_short_cn(target_pid),
                                cand.title
                            );
                            resolved = Some((info, Some(label), Some(cand)));
                            break;
                        }
                    }
                }
            }

            // Step 4: last resort — same-source relaxed/Live fallback or deferred trial clip.
            if resolved.is_none() {
                match track.provider {
                    ProviderId::Netease => {
                        let reason = primary_err.as_deref().unwrap_or("无可用音源");
                        if let Some(info) = netease_clone.resolve_relaxed_fallback(&track, quality, reason).await {
                            resolved = Some((info, None, None));
                        }
                    }
                    ProviderId::KugouLite => {
                        if let Some(info) = deferred_trial.take() {
                            resolved = Some((info, None, None));
                        }
                    }
                    ProviderId::Local => {}
                }
            }

            let Some((info, cross_status, alt_track)) = resolved else {
                if let Some(reason_label) = primary_skip_reason {
                    if direction != PlayDirection::Manual {
                        let _ = tx_play.send(BgEvent::TrackUnavailableSkip {
                            generation: playback_gen,
                            title: track.title.clone(),
                            reason_label,
                            direction,
                            skip_count,
                        });
                        return;
                    }
                }
                let err_msg = primary_err.unwrap_or_else(|| format!("无法获取音频流: {}", track.title));
                fail(err_msg);
                return;
            };

            if track.duration_ms == 0 {
                if let Some(d) = info.duration_ms.filter(|&d| d > 0) {
                    track.duration_ms = d;
                } else if let Some(ref alt) = alt_track {
                    if alt.duration_ms > 0 {
                        track.duration_ms = alt.duration_ms;
                    }
                }
            }
            if let Some(ref alt) = alt_track {
                lyrics_track = alt.clone();
                lyrics_provider = active_provider_arc(&kugou_clone, &netease_clone, alt.provider);
            }

            let dest = alt_track.is_none().then(|| c_audio.audio_path(track.provider, &track.id));
            let audio = match AudioPlayer::prepare_download(&info.url, dest.as_deref()).await {
                Ok(audio) => audio,
                Err(e) => { fail(e.to_string()); return; }
            };
            if dest.is_some() {
                let cache = c_audio.clone();
                tokio::task::spawn_blocking(move || { let _ = cache.evict(); });
            }
            let label = if let Some(cs) = cross_status {
                cs
            } else {
                match info.fallback_note.as_deref() {
                    Some(note) if !note.is_empty() => {
                        format!("正在播放 [{}] {} · {}", quality.short_label(), track.title, note)
                    }
                    _ => format!("正在播放 [{}] {}", quality.short_label(), track.title),
                }
            };
            (audio, label)
        };

        // The UI owns the generation check and the audio commit as one operation.
        // Local tracks always read directly from disk (sidecar .lrc / embedded tag) to avoid stale cache.
        let cached_lyrics = if track.provider == ProviderId::Local {
            None
        } else {
            c_audio.get_lyrics(track.provider, &track.id)
        };
        let needs_lyrics = cached_lyrics.is_none();
        if tx_play.send(BgEvent::TrackReady {
            audio,
            start_ms: resume_seek_ms.unwrap_or(0),
            generation: playback_gen,
            track: track.clone(),
            pending_queue,
            lyrics: Some(cached_lyrics.unwrap_or_default()),
            status: status_label,
        }).is_err() { return; }

        if needs_lyrics {
            let primary_lines = provider.lyrics(&track).await.ok().unwrap_or_default();
            if !primary_lines.is_empty() {
                if track.provider != ProviderId::Local {
                    let _ = c_audio.put_lyrics(track.provider, &track.id, &primary_lines);
                }
                let _ = tx_play.send(BgEvent::LyricsLoaded {
                    generation: playback_gen,
                    provider: track.provider,
                    track_id: track.id.clone(),
                    lines: primary_lines,
                });
            } else if lyrics_track.provider != track.provider || lyrics_track.id != track.id {
                if let Ok(alt_lines) = lyrics_provider.lyrics(&lyrics_track).await {
                    if !alt_lines.is_empty() {
                        if track.provider != ProviderId::Local {
                            let _ = c_audio.put_lyrics(track.provider, &track.id, &alt_lines);
                        }
                        let _ = tx_play.send(BgEvent::LyricsLoaded {
                            generation: playback_gen,
                            provider: track.provider,
                            track_id: track.id.clone(),
                            lines: alt_lines,
                        });
                    }
                }
            }
        }
    });
    app.playback_task = Some(request.abort_handle());
}

#[allow(clippy::too_many_arguments)]
fn handle_mouse_event(
    app: &mut AppState,
    mouse: MouseEvent,
    sessions: &mut SessionStore,
    kugou: &Arc<KugouLiteProvider>,
    netease: &Arc<NeteaseProvider>,
    player: &AudioPlayer,
    cache: &mut CacheManager,
    local_lib_path: &std::path::Path,
    tx: &mpsc::UnboundedSender<BgEvent>,
) {
    let col = mouse.column;
    let row = mouse.row;
    let areas = app.areas;

    let mods = mouse.modifiers;
    match mouse.kind {
        MouseEventKind::ScrollLeft => {
            if app.has_modal_open() || app.fullscreen_now_playing {
                return;
            }
            let (term_w, _) = crossterm::terminal::size().unwrap_or((120, 36));
            app.resize_width(-2, term_w);
        }
        MouseEventKind::ScrollRight => {
            if app.has_modal_open() || app.fullscreen_now_playing {
                return;
            }
            let (term_w, _) = crossterm::terminal::size().unwrap_or((120, 36));
            app.resize_width(2, term_w);
        }
        MouseEventKind::ScrollUp => {
            if app.has_modal_open() {
                if app.show_help {
                    app.help_scroll = app.help_scroll.saturating_sub(2);
                } else if app.show_source_modal {
                    app.source_cursor = AppState::wrap_prev(app.source_cursor, app::TOP_PROVIDERS.len());
                } else if app.show_quality_modal {
                    app.quality_cursor = app.quality_cursor.saturating_sub(1);
                } else if app.show_queue_modal {
                    let vis_len = app.visible_queue_indices().len();
                    app.queue_cursor = AppState::wrap_prev(app.queue_cursor, vis_len);
                } else if app.show_search && !app.search_results.is_empty() {
                    app.search_focus = SearchFocus::Results;
                    app.selected_search = AppState::wrap_prev(app.selected_search, app.search_results.len());
                }
                return;
            }
            if mods.contains(KeyModifiers::CONTROL) {
                if app.fullscreen_now_playing {
                    // ScrollUp moves the fullscreen divider UP (shorter lyrics, taller visualizer).
                    app.resize_fullscreen_split(4);
                } else {
                    // ScrollUp moves the upper/Spectrum divider UP (taller Spectrum).
                    app.adjust_spectrum_height(1);
                }
            } else if mods.contains(KeyModifiers::SHIFT) {
                if !app.fullscreen_now_playing {
                    let (term_w, _) = crossterm::terminal::size().unwrap_or((120, 36));
                    app.resize_width(2, term_w);
                }
            } else if AppState::hit_rect(areas.volume_box, col, row) {
                let next_vol = (player.volume() + 0.05).clamp(0.0, 1.0);
                player.set_volume(next_vol);
                if next_vol > 0.005 {
                    app.last_nonzero_volume = next_vol;
                }
                sessions.volume = next_vol;
                let _ = sessions.save_default();
                app.set_status(format!("音量: {}%", (next_vol * 100.0).round() as u32));
            } else if app.fullscreen_now_playing {
                // In fullscreen, plain scroll over non-volume areas never changes main-view state or focus.
            } else if AppState::hit_rect(areas.spectrum, col, row) {
                app.adjust_spectrum_height(1);
            } else if AppState::hit_rect(areas.sidebar, col, row) {
                app.focus_sidebar();
                let len = app.visible_sidebar_indices().len();
                app.selected_sidebar = AppState::wrap_prev(app.selected_sidebar, len);
            } else if AppState::hit_rect(areas.main, col, row) {
                app.focus_main();
                let len = app.visible_main_track_indices().len();
                app.selected_track = AppState::wrap_prev(app.selected_track, len);
            }
        }
        MouseEventKind::ScrollDown => {
            if app.has_modal_open() {
                if app.show_help {
                    app.help_scroll = app.help_scroll.saturating_add(2);
                } else if app.show_source_modal {
                    app.source_cursor = AppState::wrap_next(app.source_cursor, app::TOP_PROVIDERS.len());
                } else if app.show_quality_modal {
                    if app.quality_cursor + 1 < sonata_core::Quality::ALL.len() {
                        app.quality_cursor += 1;
                    }
                } else if app.show_queue_modal {
                    let vis_len = app.visible_queue_indices().len();
                    app.queue_cursor = AppState::wrap_next(app.queue_cursor, vis_len);
                } else if app.show_search && !app.search_results.is_empty() {
                    app.search_focus = SearchFocus::Results;
                    app.selected_search = AppState::wrap_next(app.selected_search, app.search_results.len());
                }
                return;
            }
            if mods.contains(KeyModifiers::CONTROL) {
                if app.fullscreen_now_playing {
                    // ScrollDown moves the fullscreen divider DOWN (taller lyrics, shorter visualizer).
                    app.resize_fullscreen_split(-4);
                } else {
                    // ScrollDown moves the upper/Spectrum divider DOWN (shorter Spectrum).
                    app.adjust_spectrum_height(-1);
                }
            } else if mods.contains(KeyModifiers::SHIFT) {
                if !app.fullscreen_now_playing {
                    let (term_w, _) = crossterm::terminal::size().unwrap_or((120, 36));
                    app.resize_width(-2, term_w);
                }
            } else if AppState::hit_rect(areas.volume_box, col, row) {
                let next_vol = (player.volume() - 0.05).clamp(0.0, 1.0);
                player.set_volume(next_vol);
                if next_vol > 0.005 {
                    app.last_nonzero_volume = next_vol;
                }
                sessions.volume = next_vol;
                let _ = sessions.save_default();
                app.set_status(format!("音量: {}%", (next_vol * 100.0).round() as u32));
            } else if app.fullscreen_now_playing {
                // In fullscreen, plain scroll over non-volume areas never changes main-view state or focus.
            } else if AppState::hit_rect(areas.spectrum, col, row) {
                app.adjust_spectrum_height(-1);
            } else if AppState::hit_rect(areas.sidebar, col, row) {
                app.focus_sidebar();
                let len = app.visible_sidebar_indices().len();
                app.selected_sidebar = AppState::wrap_next(app.selected_sidebar, len);
            } else if AppState::hit_rect(areas.main, col, row) {
                app.focus_main();
                let len = app.visible_main_track_indices().len();
                app.selected_track = AppState::wrap_next(app.selected_track, len);
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if app.show_source_modal {
                if let Some(idx) = areas
                    .source_modal_rows
                    .iter()
                    .position(|r| AppState::hit_rect(*r, col, row))
                {
                    app.source_cursor = idx;
                    let prev = app.provider_filter;
                    let next = app.apply_selected_source();
                    app.sync_to_session(sessions, player.volume());
                    let _ = sessions.save_default();
                    sync_active_account_name(app, sessions);
                    if next != prev {
                        spawn_load_charts(app.provider_filter, kugou.clone(), netease.clone(), tx.clone());
                        spawn_load_library(app.provider_filter, kugou.clone(), netease.clone(), tx.clone());
                        if app.show_search && !app.search_input.trim().is_empty() {
                            let page = app.search_page;
                            spawn_search(app, kugou, netease, page, tx);
                        }
                    }
                } else if !AppState::hit_rect(areas.source_modal, col, row) {
                    app.close_source_modal();
                }
                return;
            }
            if app.show_quality_modal {
                if let Some(idx) = areas
                    .quality_modal_rows
                    .iter()
                    .position(|r| AppState::hit_rect(*r, col, row))
                {
                    app.quality_cursor = idx;
                    sessions.preferred_quality = app.apply_selected_quality();
                    let _ = sessions.save_default();
                } else if !AppState::hit_rect(areas.quality_modal, col, row) {
                    app.close_quality_modal();
                }
                return;
            }
            if app.show_cache_modal {
                if let Some(action_idx) = areas
                    .cache_modal_actions
                    .iter()
                    .position(|r| AppState::hit_rect(*r, col, row))
                {
                    match action_idx {
                        0 => {
                            let next_mode = app.theme_mode.cycle();
                            let (t, lbl, _) = theme::Theme::resolve(next_mode);
                            app.theme_mode = next_mode;
                            app.theme = t;
                            app.theme_source_label = lbl.clone();
                            sessions.theme_mode = next_mode;
                            let _ = sessions.save_default();
                            app.set_status(format!("主题: {} ({})", next_mode.label(), lbl));
                        }
                        1 => {
                            app.icon_style = app.icon_style.toggle();
                            sessions.icon_style = app.icon_style;
                            let _ = sessions.save_default();
                            app.set_status(format!("图标风格：{}", app.icon_style.label()));
                        }
                        2 => {
                            app.toggle_mpris_cover_art();
                            sessions.mpris_cover_art = app.mpris_cover_art;
                            let _ = sessions.save_default();
                        }
                        3 => {
                            app.toggle_cross_source_fallback();
                            sessions.cross_source_fallback = app.cross_source_fallback;
                            let _ = sessions.save_default();
                        }
                        4 => match cache.clear() {
                            Ok(()) => {
                                app.cache_stats = Some(cache.stats());
                                app.status_message = "本地音频与歌词缓存已清空".into();
                            }
                            Err(e) => {
                                app.status_message = format!("清空缓存失败: {}", e);
                            }
                        },
                        5 => {
                            let presets = sonata_core::CACHE_CAP_PRESETS;
                            let cur = presets.iter().position(|&p| p == cache.cap_bytes()).unwrap_or(0);
                            let next_cap = presets[(cur + 1) % presets.len()];
                            if cache.set_cap_bytes(next_cap).is_ok() {
                                sessions.cache_cap_bytes = next_cap;
                                let _ = sessions.save_default();
                                app.cache_stats = Some(cache.stats());
                                app.set_status(format!("缓存上限已设为 {}", sonata_core::format_cap_label(next_cap)));
                            }
                        }
                        6 => {
                            app.toggle_kugou_auto_claim_daily_vip();
                            sessions.kugou_auto_claim_daily_vip = app.kugou_auto_claim_daily_vip;
                            let _ = sessions.save_default();
                        }
                        _ => {}
                    }
                } else if !AppState::hit_rect(areas.cache_modal, col, row) {
                    app.close_cache_modal();
                }
                return;
            }
            if app.show_help {
                if !AppState::hit_rect(areas.help_modal, col, row) {
                    app.show_help = false;
                }
                return;
            }
            if app.qr_modal.is_some() {
                if !AppState::hit_rect(areas.qr_modal, col, row) {
                    app.close_qr_modal();
                }
                return;
            }
            if app.playlist_modal.is_some() {
                if let Some(PlaylistModalState::PickForTracks { cursor, .. }) = app.playlist_modal.as_mut() {
                    let total = app.local_library.custom_playlists.len() + 1;
                    if let Some(idx) = AppState::list_click_index_with_offset(areas.playlist_picker, row, areas.picker_offset, total) {
                        *cursor = idx;
                    } else if !AppState::hit_rect(areas.playlist_picker, col, row) {
                        app.playlist_modal = None;
                    }
                }
                return;
            }
            if app.show_queue_modal {
                let vis = app.visible_queue_indices();
                if let Some(vis_idx) = AppState::list_click_index_with_offset(areas.queue_list, row, areas.queue_offset, vis.len()) {
                    let was_same = vis_idx == app.queue_cursor;
                    app.queue_cursor = vis_idx;
                    if was_same {
                        if let Some(&real_idx) = vis.get(vis_idx) {
                            if let Some(track) = app.queue.get(real_idx).cloned() {
                                let pq = Some((app.queue.clone(), real_idx));
                                app.close_queue_modal();
                                play_track(app, track, pq, kugou, netease, cache, tx);
                            }
                        }
                    }
                } else if !AppState::hit_rect(areas.queue_modal, col, row)
                    && !AppState::hit_rect(areas.queue_list, col, row)
                {
                    app.close_queue_modal();
                }
                return;
            }
            if app.show_search {
                if AppState::hit_rect(areas.search_source_box, col, row) {
                    app.open_source_modal();
                } else if AppState::hit_rect(areas.search_input, col, row) {
                    app.search_focus = SearchFocus::Input;
                } else if let Some(idx) = AppState::list_click_index_with_offset(areas.search_results, row, areas.search_offset, app.search_results.len()) {
                    let was_same = app.search_focus == SearchFocus::Results && idx == app.selected_search;
                    app.search_focus = SearchFocus::Results;
                    app.selected_search = idx;
                    if was_same {
                        handle_search_key(app, KeyCode::Enter, KeyModifiers::NONE, kugou, netease, cache, local_lib_path, tx);
                    }
                } else if !AppState::hit_rect(areas.search_modal, col, row) {
                    app.show_search = false;
                }
                return;
            }

            if let Some(tab_idx) = areas
                .top_nav_tabs
                .iter()
                .position(|r| AppState::hit_rect(*r, col, row))
            {
                match tab_idx {
                    0 => {
                        app.show_search = false;
                        app.show_cache_modal = false;
                        app.sidebar_mode = SidebarMode::Discover;
                        if areas.sidebar_auto_hidden {
                            app.open_sidebar_drawer();
                        } else {
                            app.focus_sidebar();
                        }
                    }
                    1 => {
                        app.show_search = false;
                        app.show_cache_modal = false;
                        app.sidebar_mode = SidebarMode::Local;
                        if areas.sidebar_auto_hidden {
                            app.open_sidebar_drawer();
                        } else {
                            app.focus_sidebar();
                        }
                    }
                    2 => {
                        app.show_cache_modal = false;
                        app.open_search();
                    }
                    3 => {
                        app.show_search = false;
                        app.cache_stats = Some(cache.stats());
                        app.show_cache_modal = true;
                    }
                    _ => {}
                }
                return;
            }
            if app.sidebar_drawer_open && !AppState::hit_rect(areas.sidebar_drawer, col, row) {
                app.close_sidebar_drawer();
                if !AppState::hit_rect(areas.account_badge_area, col, row)
                    && !AppState::hit_rect(areas.source_box, col, row)
                {
                    return;
                }
            }
            if AppState::hit_rect(areas.account_badge_area, col, row) {
                if app.provider_filter == ProviderFilter::Local {
                    app.show_search = false;
                    app.show_cache_modal = false;
                    app.sidebar_mode = SidebarMode::Discover;
                    app.focus_sidebar();
                    return;
                }
                let logged_in = app
                    .active_account_name
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());
                if logged_in {
                    app.show_search = false;
                    app.show_cache_modal = false;
                    app.sidebar_mode = SidebarMode::Discover;
                    app.focus_sidebar();
                    spawn_load_library(app.provider_filter, kugou.clone(), netease.clone(), tx.clone());
                } else {
                    let target = match app.provider_filter {
                        ProviderFilter::Netease => ProviderId::Netease,
                        ProviderFilter::KugouLite | ProviderFilter::Local | ProviderFilter::All => ProviderId::KugouLite,
                    };
                    app.open_qr_modal(target);
                    let prov = active_provider_arc(kugou, netease, target);
                    let tx_c = tx.clone();
                    tokio::spawn(async move {
                        match prov.qr_start().await {
                            Ok(s) => {
                                let _ = tx_c.send(BgEvent::QrStarted(s));
                            }
                            Err(e) => {
                                let _ = tx_c.send(BgEvent::Error(format!("二维码创建失败：{}", e)));
                            }
                        }
                    });
                }
                return;
            }
            if AppState::hit_rect(areas.prev_btn_area, col, row) {
                if let Some(prev) = app.prev_queue_track() {
                    play_track_with_direction(app, prev, None, None, PlayDirection::Prev, 0, kugou, netease, cache, tx);
                }
            } else if AppState::hit_rect(areas.play_pause_btn_area, col, row) {
                if app.restored_paused {
                    if let Some(track) = app.now_playing.clone() {
                        let seek_ms = app.take_pending_resume_seek();
                        play_track_at(app, track, None, seek_ms, kugou, netease, cache, tx);
                    }
                } else {
                    player.toggle_pause();
                }
            } else if AppState::hit_rect(areas.next_btn_area, col, row) {
                if let Some(next) = app.next_queue_track() {
                    play_track_with_direction(app, next, None, None, PlayDirection::Next, 0, kugou, netease, cache, tx);
                }
            } else if AppState::hit_rect(areas.progress_bar, col, row) {
                if let Some(track) = app.now_playing.as_ref() {
                    let dur = player.snapshot().duration_ms.max(track.duration_ms);
                    app.start_progress_drag(areas.progress_bar, col, row, dur);
                }
            } else if AppState::hit_rect(areas.quality_area, col, row) {
                app.open_quality_modal();
            } else if AppState::hit_rect(areas.playback_mode_area, col, row) {
                app.cycle_playback_mode();
            } else if AppState::hit_rect(areas.queue_btn_area, col, row) {
                if app.show_queue_modal {
                    app.close_queue_modal();
                } else {
                    app.open_queue_modal();
                }
            } else if AppState::hit_rect(areas.volume_icon_area, col, row) {
                let next_vol = app.toggle_mute_volume(player.volume());
                player.set_volume(next_vol);
                sessions.volume = next_vol;
                let _ = sessions.save_default();
            } else if app.start_volume_drag(areas.volume_bar_area, col, row) {
                // Preview updates live while dragging; volume commits on mouse release.
            } else if AppState::hit_rect(areas.fullscreen_btn_area, col, row) {
                app.exit_fullscreen();
            } else if AppState::hit_rect(areas.source_box, col, row) {
                app.open_source_modal();
            } else if AppState::hit_rect(areas.sidebar, col, row) {
                app.focus_sidebar();
                if let Some(mode) = AppState::sidebar_tab_at(&areas.sidebar_tabs, col, row) {
                    if app.set_sidebar_mode(mode) == SidebarMode::Library {
                        spawn_load_library(app.provider_filter, kugou.clone(), netease.clone(), tx.clone());
                    }
                    return;
                }
                let vis_len = app.visible_sidebar_indices().len();
                if let Some(hdr_idx) = areas.sidebar_sticky_header_idx {
                    let sticky_row = areas.sidebar.y.saturating_add(1);
                    if row == sticky_row {
                        app.selected_sidebar = hdr_idx;
                        app.sidebar_scroll_offset = app.sidebar_scroll_offset.min(hdr_idx);
                        handle_main_key(app, KeyCode::Enter, KeyModifiers::NONE, sessions, kugou, netease, player, cache, local_lib_path, tx);
                        return;
                    }
                }
                let sb_list_rect = if areas.sidebar_sticky_header_idx.is_some() {
                    ratatui::layout::Rect::new(
                        areas.sidebar.x,
                        areas.sidebar.y.saturating_add(1),
                        areas.sidebar.width,
                        areas.sidebar.height.saturating_sub(1),
                    )
                } else {
                    areas.sidebar
                };
                if let Some(idx) = AppState::list_click_index_with_offset(sb_list_rect, row, areas.sidebar_offset, vis_len) {
                    let was_same = idx == app.selected_sidebar;
                    app.selected_sidebar = idx;
                    if was_same {
                        handle_main_key(app, KeyCode::Enter, KeyModifiers::NONE, sessions, kugou, netease, player, cache, local_lib_path, tx);
                    }
                }
            } else if AppState::hit_rect(areas.main, col, row) {
                app.focus_main();
                if !app.showing_albums {
                    let vis_len = app.visible_main_track_indices().len();
                    let main_rows = ratatui::layout::Rect::new(
                        areas.main.x,
                        areas.main.y.saturating_add(1),
                        areas.main.width,
                        areas.main.height.saturating_sub(1),
                    );
                    if let Some(idx) = AppState::list_click_index_with_offset(main_rows, row, areas.main_offset, vis_len) {
                        let was_same = idx == app.selected_track;
                        app.selected_track = idx;
                        if was_same {
                            handle_main_key(app, KeyCode::Enter, KeyModifiers::NONE, sessions, kugou, netease, player, cache, local_lib_path, tx);
                        }
                    }
                }
            } else if AppState::hit_rect(areas.lyrics, col, row) {
                if let Some(ts) = AppState::lyric_click_timestamp_ms(
                    areas.lyrics,
                    &areas.lyric_row_targets,
                    col,
                    row,
                ) {
                    if app.restored_paused {
                        app.restored_position_ms = ts;
                        app.pending_resume_seek_ms = Some(ts);
                    } else {
                        player.seek_to(ts);
                    }
                    app.set_status(format!(
                        "跳至歌词 → {}",
                        sonata_core::format_duration_ms(ts)
                    ));
                }
            }
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            if app.has_modal_open() {
                app.dragging_progress = None;
                app.dragging_volume = None;
                return;
            }
            if app.dragging_progress.is_some() {
                if let Some(track) = app.now_playing.as_ref() {
                    let dur = player.snapshot().duration_ms.max(track.duration_ms);
                    app.update_progress_drag(areas.progress_bar, col, dur);
                }
            }
            if app.dragging_volume.is_some() {
                app.update_volume_drag(areas.volume_bar_area, col);
            }
        }
        MouseEventKind::Up(MouseButton::Left) => {
            if app.has_modal_open() {
                app.dragging_progress = None;
                app.dragging_volume = None;
                return;
            }
            if app.dragging_progress.is_some() {
                if let Some(track) = app.now_playing.as_ref() {
                    let dur = player.snapshot().duration_ms.max(track.duration_ms);
                    if let Some(target_ms) = app.commit_progress_drag(areas.progress_bar, col, dur) {
                        if app.restored_paused {
                            app.restored_position_ms = target_ms;
                            app.pending_resume_seek_ms = Some(target_ms);
                        } else {
                            player.seek_to(target_ms);
                        }
                        app.set_status(format!(
                            "跳转 → {}",
                            sonata_core::format_duration_ms(target_ms)
                        ));
                    }
                } else {
                    app.dragging_progress = None;
                }
            }
            if let Some(target_vol) = app.commit_volume_drag(areas.volume_bar_area, col) {
                player.set_volume(target_vol);
                if target_vol > 0.005 {
                    app.last_nonzero_volume = target_vol;
                }
                sessions.volume = target_vol;
                let _ = sessions.save_default();
                app.set_status(format!("音量: {}%", (target_vol * 100.0).round() as u32));
            }
        }
        MouseEventKind::Moved => {
            app.update_hover(&areas, col, row);
        }
        _ => {}
    }
}

fn sync_active_account_name(app: &mut AppState, sessions: &SessionStore) {
    let Some(provider) = (match app.provider_filter {
        ProviderFilter::Netease => Some(ProviderId::Netease),
        ProviderFilter::Local => None,
        ProviderFilter::KugouLite | ProviderFilter::All => Some(ProviderId::KugouLite),
    }) else {
        app.active_account_name = None;
        return;
    };
    let next = sessions.get(provider).filter(|s| s.is_logged_in()).map(|s| {
        s.user_name
            .as_deref()
            .filter(|n| !n.trim().is_empty())
            .or(s.user_id.as_deref())
            .unwrap_or("已登录")
            .to_string()
    });
    if app.active_account_name != next {
        app.active_account_name = next;
    }
}

fn provider_short_cn(pid: ProviderId) -> &'static str {
    match pid {
        ProviderId::Netease => "网易云音乐",
        ProviderId::KugouLite => "酷狗概念版",
        ProviderId::Local => "本地音乐",
    }
}

fn is_trial_note(note: Option<&str>) -> bool {
    note.is_some_and(|s| s.contains("试听"))
}

fn normalize_cross_key(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '（' | '）' | '(' | ')' | '[' | ']' | '-' | '_' | '·' | '•' | ',' | '，' | '。' | '/' | '&' | '、' | ':' | '：' | '\'' | '"'))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn is_live_or_remix_title(title: &str) -> bool {
    let lower = title.to_ascii_lowercase();
    lower.contains("live")
        || lower.contains("remix")
        || lower.contains("dj")
        || lower.contains("翻唱")
        || lower.contains("伴奏")
        || lower.contains("instrumental")
        || lower.contains("karaoke")
        || title.contains("现场")
        || title.contains("演唱会")
}

/// Rank cross-source candidate tracks strictly: exact normalized `title + artist`,
/// reject Live/remix unless the original is Live/remix, and sanity-check duration.
fn rank_cross_source_matches(original: &Track, candidates: &[Track]) -> Vec<Track> {
    let target_title = normalize_cross_key(&original.title);
    let target_artist = normalize_cross_key(
        original
            .artists
            .first()
            .map(String::as_str)
            .unwrap_or(""),
    );
    let orig_is_live = is_live_or_remix_title(&original.title);
    let orig_dur = original.duration_ms;

    let mut scored: Vec<(i32, Track)> = Vec::new();
    for cand in candidates {
        let cand_title = normalize_cross_key(&cand.title);
        if cand_title != target_title {
            continue;
        }
        let cand_artist_norm = normalize_cross_key(&cand.artists.join(" "));
        if !target_artist.is_empty() && !cand_artist_norm.contains(&target_artist) {
            continue;
        }
        if !orig_is_live && is_live_or_remix_title(&cand.title) {
            continue;
        }
        let mut score = 100i32;
        if orig_dur > 0 && cand.duration_ms > 0 {
            if orig_dur > 90_000 && cand.duration_ms < 45_000 {
                continue;
            }
            let diff = orig_dur.abs_diff(cand.duration_ms);
            if diff > 30_000 {
                continue;
            } else if diff <= 15_000 {
                score += 20;
            }
        }
        if cand_artist_norm == target_artist {
            score += 10;
        }
        scored.push((score, cand.clone()));
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.into_iter().map(|(_, t)| t).collect()
}

#[allow(dead_code)]
fn fallback_stage_plan(cross_source_fallback: bool) -> Vec<&'static str> {
    if cross_source_fallback {
        vec!["primary_studio", "same_source_studio", "cross_source_studio", "same_source_relaxed"]
    } else {
        vec!["primary_studio", "same_source_studio", "same_source_relaxed"]
    }
}

#[cfg(test)]
mod cross_source_tests {
    use super::*;

    fn mk(id: &str, title: &str, artist: &str, dur_ms: u64, provider: ProviderId) -> Track {
        Track {
            id: id.into(),
            provider,
            title: title.into(),
            artists: vec![artist.into()],
            album: String::new(),
            album_id: None,
            duration_ms: dur_ms,
            cover_url: None,
            extra: std::collections::HashMap::new(),
        }
    }

    #[test]
    fn rank_cross_source_matches_prefers_studio_and_rejects_live_and_short_previews() {
        let orig = mk("26075151", "我什么都没有", "陈奕迅", 252_000, ProviderId::Netease);
        let cands = vec![
            mk("1", "我什么都没有 (Live)", "陈奕迅", 255_000, ProviderId::KugouLite),
            mk("2", "我什么都没有", "陈奕迅", 30_000, ProviderId::KugouLite),
            mk("3", "我什么都没有", "陈奕迅", 300_000, ProviderId::KugouLite),
            mk("4", "我什么都没有", "其他歌手", 252_000, ProviderId::KugouLite),
            mk("5", "我什么都没有", "陈奕迅", 250_000, ProviderId::KugouLite),
        ];
        let ranked = rank_cross_source_matches(&orig, &cands);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].id, "5");
    }

    #[test]
    fn fallback_stage_plan_respects_toggle_and_prefers_cross_source_studio_over_live() {
        assert_eq!(
            fallback_stage_plan(true),
            vec!["primary_studio", "same_source_studio", "cross_source_studio", "same_source_relaxed"]
        );
        assert_eq!(
            fallback_stage_plan(false),
            vec!["primary_studio", "same_source_studio", "same_source_relaxed"]
        );
    }
}

#[cfg(test)]
mod fullscreen_tests {
    use super::*;

    #[test]
    fn v150_fullscreen_toggle_and_strict_input_isolation() {
        let mut app = AppState::default();
        let mut sessions = SessionStore::default();
        let kugou = Arc::new(KugouLiteProvider::new(None).unwrap());
        let netease = Arc::new(NeteaseProvider::new(None).unwrap());
        let player = AudioPlayer::new();
        let tmp_dir = std::env::temp_dir().join(format!("sonata_v150_test_{}", std::process::id()));
        let cache = CacheManager::new(tmp_dir.clone(), 16 * 1024 * 1024);
        let local_lib_path = tmp_dir.join("local_library.json");
        let (tx, _rx) = mpsc::unbounded_channel();

        // Toggle on with f, exit with Esc.
        app.toggle_fullscreen();
        assert!(app.fullscreen_now_playing);
        handle_fullscreen_key(&mut app, KeyCode::Esc, KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert!(!app.fullscreen_now_playing);

        // Strict isolation: main-window keys must not mutate sidebar, focus, filter, or playback.
        app.toggle_fullscreen();
        app.sidebar_mode = SidebarMode::Discover;
        app.focused_pane = FocusedPane::Main;
        let blocked = [
            KeyCode::Char('t'),
            KeyCode::Char('1'),
            KeyCode::Char('2'),
            KeyCode::Char('3'),
            KeyCode::Char('4'),
            KeyCode::Tab,
            KeyCode::Enter,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Char('/'),
            KeyCode::Char('d'),
            KeyCode::Char('a'),
            KeyCode::Char('['),
            KeyCode::Char(']'),
        ];
        for code in blocked {
            handle_fullscreen_key(&mut app, code, KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        }
        assert!(app.fullscreen_now_playing);
        assert_eq!(app.sidebar_mode, SidebarMode::Discover);
        assert_eq!(app.focused_pane, FocusedPane::Main);
        assert!(!app.list_filter_active);
        assert!(app.now_playing.is_none());

        // Popups (Queue p & Search Ctrl+F) open cleanly and closing returns to Fullscreen.
        handle_fullscreen_key(&mut app, KeyCode::Char('l'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert!(app.show_queue_modal);
        app.close_queue_modal();
        assert!(app.fullscreen_now_playing);

        handle_fullscreen_key(&mut app, KeyCode::Char('f'), KeyModifiers::CONTROL, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert!(app.show_search);
        app.close_search();
        assert!(app.fullscreen_now_playing);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn v152_case_sensitive_keymap_and_tab_two_pane_toggle() {
        let mut app = AppState::default();
        let mut sessions = SessionStore::default();
        let kugou = Arc::new(KugouLiteProvider::new(None).unwrap());
        let netease = Arc::new(NeteaseProvider::new(None).unwrap());
        let player = AudioPlayer::new();
        let tmp_dir = std::env::temp_dir().join(format!("sonata_v152_test_{}", std::process::id()));
        let mut cache = CacheManager::new(tmp_dir.clone(), 16 * 1024 * 1024);
        let local_lib_path = tmp_dir.join("local_library.json");
        let (tx, _rx) = mpsc::unbounded_channel();

        // Tab strictly toggles Sidebar <-> Main (2 panes only).
        app.focused_pane = FocusedPane::Sidebar;
        handle_main_key(&mut app, KeyCode::Tab, KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert_eq!(app.focused_pane, FocusedPane::Main);
        handle_main_key(&mut app, KeyCode::Tab, KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert_eq!(app.focused_pane, FocusedPane::Sidebar);

        // Uppercase Q opens quality, lowercase q quits.
        handle_main_key(&mut app, KeyCode::Char('Q'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert!(app.show_quality_modal);
        assert!(!app.should_quit);
        app.close_quality_modal();

        handle_main_key(&mut app, KeyCode::Char('q'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert!(app.should_quit);
        app.should_quit = false;

        // Lowercase l opens queue, ; opens settings.
        handle_main_key(&mut app, KeyCode::Char('l'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert!(app.show_queue_modal);
        app.close_queue_modal();

        handle_main_key(&mut app, KeyCode::Char(';'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert!(app.show_cache_modal);
        app.close_cache_modal();

        // Uppercase F is a no-op; lowercase f toggles fullscreen.
        handle_main_key(&mut app, KeyCode::Char('F'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert!(!app.fullscreen_now_playing);
        handle_main_key(&mut app, KeyCode::Char('f'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert!(app.fullscreen_now_playing);
        app.exit_fullscreen();

        // Removed aliases MUST all be strict no-ops in Main & Sidebar.
        app.focused_pane = FocusedPane::Main;
        app.selected_track = 0;
        let tracks = (0..5)
            .map(|i| Track {
                provider: ProviderId::KugouLite,
                id: i.to_string(),
                title: format!("T{}", i),
                artists: vec!["A".into()],
                album: String::new(),
                album_id: None,
                duration_ms: 180_000,
                cover_url: None,
                extra: Default::default(),
            })
            .collect();
        app.main_tracks = tracks;
        for (code, mods) in [
            (KeyCode::Char('j'), KeyModifiers::NONE),
            (KeyCode::Char('k'), KeyModifiers::NONE),
            (KeyCode::Char('p'), KeyModifiers::NONE),
            (KeyCode::Char('c'), KeyModifiers::NONE),
            (KeyCode::Char('x'), KeyModifiers::NONE),
            (KeyCode::Char('D'), KeyModifiers::NONE),
            (KeyCode::Char('N'), KeyModifiers::NONE),
            (KeyCode::Char('1'), KeyModifiers::NONE),
            (KeyCode::Char('2'), KeyModifiers::NONE),
            (KeyCode::Char('3'), KeyModifiers::NONE),
            (KeyCode::Char('4'), KeyModifiers::NONE),
            (KeyCode::BackTab, KeyModifiers::SHIFT),
            (KeyCode::PageUp, KeyModifiers::NONE),
            (KeyCode::PageDown, KeyModifiers::NONE),
            (KeyCode::Char('{'), KeyModifiers::NONE),
            (KeyCode::Char('}'), KeyModifiers::NONE),
            (KeyCode::Char('J'), KeyModifiers::NONE),
            (KeyCode::Char('K'), KeyModifiers::NONE),
        ] {
            let before_pane = app.focused_pane;
            let before_sel = app.selected_track;
            let before_q = app.show_queue_modal;
            let before_c = app.show_cache_modal;
            let before_w = app.sidebar_width;
            let before_h = app.spectrum_height;
            handle_main_key(&mut app, code, mods, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
            assert_eq!(app.focused_pane, before_pane, "key {:?} changed focus", code);
            assert_eq!(app.selected_track, before_sel, "key {:?} moved selection", code);
            assert_eq!(app.show_queue_modal, before_q, "key {:?} toggled queue", code);
            assert_eq!(app.show_cache_modal, before_c, "key {:?} toggled settings", code);
            assert_eq!(app.sidebar_width, before_w, "key {:?} changed width", code);
            assert_eq!(app.spectrum_height, before_h, "key {:?} changed height", code);
        }

        // Inside Search results: plain 's' and plain 'f' are strict no-ops.
        app.open_search();
        app.search_focus = SearchFocus::Results;
        app.search_query_dirty = false;
        handle_search_key(&mut app, KeyCode::Char('s'), KeyModifiers::NONE, &kugou, &netease, &cache, &local_lib_path, &tx);
        assert!(!app.show_source_modal, "plain s must not open source modal inside search");
        handle_search_key(&mut app, KeyCode::Char('f'), KeyModifiers::NONE, &kugou, &netease, &cache, &local_lib_path, &tx);
        assert!(!app.fullscreen_now_playing, "plain f must not trigger fullscreen inside search");
        handle_search_key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL, &kugou, &netease, &cache, &local_lib_path, &tx);
        assert!(app.show_source_modal, "Ctrl+s must open source modal inside search");
        app.close_source_modal();
        app.close_search();

        // Inside Settings modal: '1'-'4' are strict no-ops.
        app.open_cache_modal(cache.stats());
        let (_, _, mut tw) = theme::Theme::resolve(app.theme_mode);
        let (n1, n2, n3, n4) = (app.show_nums_sidebar, app.show_nums_main, app.show_nums_search, app.show_nums_queue);
        for d in ['1', '2', '3', '4'] {
            handle_cache_modal_key(&mut app, KeyCode::Char(d), KeyModifiers::NONE, &mut sessions, &mut cache, &mut tw);
        }
        assert_eq!((app.show_nums_sidebar, app.show_nums_main, app.show_nums_search, app.show_nums_queue), (n1, n2, n3, n4));

        // Sidebar clash resolution: 'R' renames local playlist, 'r' cycles global playback mode.
        let before_mode = app.playback_mode;
        app.focused_pane = FocusedPane::Sidebar;
        handle_main_key(&mut app, KeyCode::Char('r'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert_ne!(app.playback_mode, before_mode);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn v153_fullscreen_split_direction_and_settings_cache_cap() {
        let mut app = AppState::default();
        let mut sessions = SessionStore::default();
        let kugou = Arc::new(KugouLiteProvider::new(None).unwrap());
        let netease = Arc::new(NeteaseProvider::new(None).unwrap());
        let player = AudioPlayer::new();
        let tmp_dir = std::env::temp_dir().join(format!("sonata_v153_test_{}", std::process::id()));
        let mut cache = CacheManager::new(tmp_dir.clone(), 500 * 1024 * 1024);
        let local_lib_path = tmp_dir.join("local_library.json");
        let (tx, _rx) = mpsc::unbounded_channel();

        // 1. Fullscreen Ctrl+Up moves divider UP (grows viz ratio / shrinks lyrics), Ctrl+Down moves DOWN.
        app.toggle_fullscreen();
        let initial_viz = app.fullscreen_viz_ratio;
        handle_fullscreen_key(&mut app, KeyCode::Up, KeyModifiers::CONTROL, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert!(app.fullscreen_viz_ratio > initial_viz, "Ctrl+Up must move divider UP (grow visualizer)");
        let after_up = app.fullscreen_viz_ratio;
        handle_fullscreen_key(&mut app, KeyCode::Down, KeyModifiers::CONTROL, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert!(app.fullscreen_viz_ratio < after_up, "Ctrl+Down must move divider DOWN (shrink visualizer)");
        app.exit_fullscreen();

        // 2. Settings Left/Right genuinely cycles cache_cap_bytes and updates app.cache_stats.
        app.open_cache_modal(cache.stats());
        let (_, _, mut tw) = theme::Theme::resolve(app.theme_mode);
        let before_cap = app.cache_stats.as_ref().unwrap().cap_bytes;
        handle_cache_modal_key(&mut app, KeyCode::Right, KeyModifiers::NONE, &mut sessions, &mut cache, &mut tw);
        let after_right = app.cache_stats.as_ref().unwrap().cap_bytes;
        assert!(after_right > before_cap, "Right arrow must increase cache cap");
        assert_eq!(sessions.cache_cap_bytes, after_right);
        handle_cache_modal_key(&mut app, KeyCode::Left, KeyModifiers::NONE, &mut sessions, &mut cache, &mut tw);
        assert_eq!(app.cache_stats.as_ref().unwrap().cap_bytes, before_cap);
        assert_eq!(sessions.cache_cap_bytes, before_cap);

        // 3. Clicking Lyrics or Spectrum pane does NOT steal focus from Sidebar/Main.
        app.close_cache_modal();
        app.focused_pane = FocusedPane::Main;
        let mut areas = crate::app::LayoutAreas::default();
        areas.lyrics = ratatui::layout::Rect::new(80, 2, 30, 20);
        areas.spectrum = ratatui::layout::Rect::new(0, 22, 110, 10);
        let mut mouse = crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 90,
            row: 10,
            modifiers: KeyModifiers::NONE,
        };
        app.areas = areas;
        handle_mouse_event(&mut app, mouse, &mut sessions, &kugou, &netease, &player, &mut cache, &local_lib_path, &tx);
        assert_eq!(app.focused_pane, FocusedPane::Main, "clicking Lyrics must not steal focus");
        mouse.column = 20;
        mouse.row = 25;
        handle_mouse_event(&mut app, mouse, &mut sessions, &kugou, &netease, &player, &mut cache, &local_lib_path, &tx);
        assert_eq!(app.focused_pane, FocusedPane::Main, "clicking Spectrum must not steal focus");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn v154_true_viewport_paging_places_first_new_item_at_top() {
        let (sel, off) = AppState::page_down_viewport(0, 118, 36);
        assert_eq!(sel, 36, "pressing ] must select #37 (0-indexed 36)");
        assert_eq!(off, 36, "pressing ] must scroll so #37 sits at top row");
        assert_eq!(AppState::keep_scroll_offset(off, sel, 118, 36), 36);

        let (sel2, off2) = AppState::page_down_viewport(off, 118, 36);
        assert_eq!((sel2, off2), (72, 72));

        let (sel3, off3) = AppState::page_down_viewport(off2, 118, 36);
        assert_eq!((sel3, off3), (82, 82));

        let (up_sel, up_off) = AppState::page_up_viewport(off3, 36);
        assert_eq!((up_sel, up_off), (46, 46));
        assert_eq!(AppState::page_up_viewport(20, 36), (0, 0));
    }

    #[test]
    fn v160_b_removed_and_t_toggles_discover_local_only() {
        let mut app = AppState::default();
        let mut sessions = SessionStore::default();
        let kugou = Arc::new(KugouLiteProvider::new(None).unwrap());
        let netease = Arc::new(NeteaseProvider::new(None).unwrap());
        let player = AudioPlayer::new();
        let tmp_dir = std::env::temp_dir().join(format!("sonata_v160_test_{}", std::process::id()));
        let cache = CacheManager::new(tmp_dir.clone(), 16 * 1024 * 1024);
        let local_lib_path = tmp_dir.join("local_library.json");
        let (tx, _rx) = mpsc::unbounded_channel();

        app.sidebar_mode = SidebarMode::Discover;
        // 'b' must be a strict no-op.
        handle_main_key(&mut app, KeyCode::Char('b'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert_eq!(app.sidebar_mode, SidebarMode::Discover);

        // 't' toggles strictly Discover <-> Local.
        handle_main_key(&mut app, KeyCode::Char('t'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert_eq!(app.sidebar_mode, SidebarMode::Local);
        handle_main_key(&mut app, KeyCode::Char('t'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert_eq!(app.sidebar_mode, SidebarMode::Discover);

        // Backspace on child row collapses parent group and jumps back to header.
        app.provider_filter = ProviderFilter::KugouLite;
        app.focused_pane = FocusedPane::Sidebar;
        app.toggle_discover_group(app::DiscoverGroup::MyPlaylists);
        app.selected_sidebar = 3;
        handle_main_key(&mut app, KeyCode::Backspace, KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_lib_path, &tx);
        assert_eq!(app.selected_sidebar, 2);
        assert!(!app.expanded_groups.contains(&app::DiscoverGroup::MyPlaylists));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn v165_logged_in_account_badge_switches_to_discover_never_account() {
        let mut app = AppState::default();
        app.active_account_name = Some("Ynwz_".into());
        app.areas.account_badge_area = ratatui::layout::Rect::new(90, 0, 10, 1);

        // From Local -> clicking logged-in account badge switches cleanly to Discover ("发现").
        app.sidebar_mode = SidebarMode::Local;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let kugou = Arc::new(KugouLiteProvider::new(None).unwrap());
        let netease = Arc::new(NeteaseProvider::new(None).unwrap());
        let mut sessions = SessionStore::default();
        let player = AudioPlayer::new();
        let mut cache = CacheManager::default_cache();
        let local_path = std::env::temp_dir().join("sonata_v165_test_lib.json");
        let (tx, _rx) = mpsc::unbounded_channel();
        let click = crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 92,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_event(&mut app, click, &mut sessions, &kugou, &netease, &player, &mut cache, &local_path, &tx);
        assert_eq!(app.sidebar_mode, SidebarMode::Discover);
        assert_eq!(app.sidebar_mode.label(), "发现");

        // Already on Discover -> stays on Discover ("发现"), never "账号".
        handle_mouse_event(&mut app, click, &mut sessions, &kugou, &netease, &player, &mut cache, &local_path, &tx);
        assert_eq!(app.sidebar_mode, SidebarMode::Discover);
        assert_eq!(app.sidebar_mode.label(), "发现");
        assert_eq!(SidebarMode::Library.label(), "发现");
    }

    #[test]
    fn v167_scroll_never_steals_focus_and_isolates_fullscreen() {
        let mut app = AppState::default();
        app.focused_pane = FocusedPane::Main;
        app.spectrum_height = 10;
        app.areas.lyrics = ratatui::layout::Rect::new(80, 1, 40, 20);
        app.areas.spectrum = ratatui::layout::Rect::new(0, 21, 120, 10);

        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let kugou = Arc::new(KugouLiteProvider::new(None).unwrap());
        let netease = Arc::new(NeteaseProvider::new(None).unwrap());
        let mut sessions = SessionStore::default();
        let player = AudioPlayer::new();
        let mut cache = CacheManager::default_cache();
        let local_path = std::env::temp_dir().join("sonata_v167_test_lib.json");
        let (tx, _rx) = mpsc::unbounded_channel();

        // 1. Ctrl+ScrollUp over Lyrics moves upper/Spectrum divider UP (spectrum_height +1) without stealing focus.
        let ev_up_lyrics = crossterm::event::MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 90,
            row: 10,
            modifiers: KeyModifiers::CONTROL,
        };
        handle_mouse_event(&mut app, ev_up_lyrics, &mut sessions, &kugou, &netease, &player, &mut cache, &local_path, &tx);
        assert_eq!(app.focused_pane, FocusedPane::Main, "Ctrl+ScrollUp over lyrics must not steal focus");
        assert_eq!(app.spectrum_height, 11, "Ctrl+ScrollUp must move divider UP (grow spectrum)");

        // 2. Ctrl+ScrollDown over Spectrum moves divider DOWN (spectrum_height -1) without stealing focus.
        let ev_dn_spec = crossterm::event::MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 40,
            row: 24,
            modifiers: KeyModifiers::CONTROL,
        };
        handle_mouse_event(&mut app, ev_dn_spec, &mut sessions, &kugou, &netease, &player, &mut cache, &local_path, &tx);
        assert_eq!(app.focused_pane, FocusedPane::Main, "Ctrl+ScrollDown over spectrum must not steal focus");
        assert_eq!(app.spectrum_height, 10, "Ctrl+ScrollDown must move divider DOWN (shrink spectrum)");

        // 3. Shift+Scroll over Lyrics does not steal focus.
        let ev_shift_lyrics = crossterm::event::MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 90,
            row: 10,
            modifiers: KeyModifiers::SHIFT,
        };
        handle_mouse_event(&mut app, ev_shift_lyrics, &mut sessions, &kugou, &netease, &player, &mut cache, &local_path, &tx);
        assert_eq!(app.focused_pane, FocusedPane::Main, "Shift+Scroll over lyrics must not steal focus");

        // 4. Fullscreen isolation: Ctrl+Scroll adjusts fullscreen split only, leaving main spectrum_height & sidebar_width untouched.
        app.fullscreen_now_playing = true;
        let saved_spec = app.spectrum_height;
        let saved_sb = app.sidebar_width;
        let saved_split = app.fullscreen_viz_ratio;
        handle_mouse_event(&mut app, ev_up_lyrics, &mut sessions, &kugou, &netease, &player, &mut cache, &local_path, &tx);
        assert!(app.fullscreen_viz_ratio > saved_split, "Fullscreen Ctrl+ScrollUp must move divider UP (grow visualizer)");
        assert_eq!(app.spectrum_height, saved_spec, "Fullscreen scroll must not modify main spectrum_height");
        assert_eq!(app.sidebar_width, saved_sb, "Fullscreen scroll must not modify main sidebar_width");

        let after_up = app.fullscreen_viz_ratio;
        handle_mouse_event(&mut app, ev_dn_spec, &mut sessions, &kugou, &netease, &player, &mut cache, &local_path, &tx);
        assert!(app.fullscreen_viz_ratio < after_up, "Fullscreen Ctrl+ScrollDown must move divider DOWN (shrink visualizer)");
        assert_eq!(app.spectrum_height, saved_spec);
    }

    #[test]
    fn v170_tab_toggles_sidebar_drawer_and_t_only_switches_mode() {
        let mut app = AppState::default();
        let mut sessions = SessionStore::default();
        let kugou = Arc::new(KugouLiteProvider::new(None).unwrap());
        let netease = Arc::new(NeteaseProvider::new(None).unwrap());
        let player = AudioPlayer::new();
        let cache = CacheManager::new(
            std::env::temp_dir().join(format!("sonata_test_v170_drawer_{}", std::process::id())),
            1024 * 1024,
        );
        let local_path = std::env::temp_dir().join(format!("sonata_test_v170_lib_{}.json", std::process::id()));
        let (tx, _rx) = mpsc::unbounded_channel();

        app.areas.sidebar_auto_hidden = true;
        app.focus_main();
        app.sidebar_mode = SidebarMode::Discover;

        // When auto-hidden and drawer is closed, 't' is a no-op (must NOT open drawer or flip mode).
        handle_main_key(&mut app, KeyCode::Char('t'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_path, &tx);
        assert!(!app.sidebar_drawer_open, "'t' must not open sidebar drawer when closed");
        assert_eq!(app.sidebar_mode, SidebarMode::Discover);
        assert_eq!(app.focused_pane, FocusedPane::Main);

        // Tab opens the drawer and focuses inside it.
        handle_main_key(&mut app, KeyCode::Tab, KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_path, &tx);
        assert!(app.sidebar_drawer_open, "Tab must open sidebar drawer when auto-hidden");
        assert_eq!(app.focused_pane, FocusedPane::Sidebar);
        assert_eq!(app.sidebar_mode, SidebarMode::Discover);

        // 't' while drawer is open toggles Discover <-> Local.
        handle_main_key(&mut app, KeyCode::Char('t'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_path, &tx);
        assert!(app.sidebar_drawer_open);
        assert_eq!(app.sidebar_mode, SidebarMode::Local);

        // Esc closes drawer and returns focus to Main.
        handle_main_key(&mut app, KeyCode::Esc, KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_path, &tx);
        assert!(!app.sidebar_drawer_open, "Esc must close sidebar drawer");
        assert_eq!(app.focused_pane, FocusedPane::Main);

        // Tab toggles drawer open again, then closes it back to Main.
        handle_main_key(&mut app, KeyCode::Tab, KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_path, &tx);
        assert!(app.sidebar_drawer_open);
        assert_eq!(app.focused_pane, FocusedPane::Sidebar);
        handle_main_key(&mut app, KeyCode::Tab, KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_path, &tx);
        assert!(!app.sidebar_drawer_open, "Tab must close sidebar drawer when open");
        assert_eq!(app.focused_pane, FocusedPane::Main);
    }

    #[test]
    fn v180_yazi_multiselect_sidebar_headers_and_mixed_providers() {
        let mut app = AppState::default();
        let mut sessions = SessionStore::default();
        let kugou = Arc::new(KugouLiteProvider::new(None).unwrap());
        let netease = Arc::new(NeteaseProvider::new(None).unwrap());
        let player = AudioPlayer::new();
        let cache = CacheManager::new(
            std::env::temp_dir().join(format!("sonata_test_v180_ms_{}", std::process::id())),
            1024 * 1024,
        );
        let local_path = std::env::temp_dir().join(format!("sonata_test_v180_lib_{}.json", std::process::id()));
        let (tx, _rx) = mpsc::unbounded_channel();

        // Populate mixed-provider tracks in Main list
        let t_netease = Track {
            provider: ProviderId::Netease,
            id: "n1".into(),
            title: "网易云曲目".into(),
            artists: vec!["A".into()],
            album: "Al".into(),
            album_id: None,
            duration_ms: 1000,
            cover_url: None,
            extra: Default::default(),
        };
        let t_kugou = Track {
            provider: ProviderId::KugouLite,
            id: "k1".into(),
            title: "酷狗曲目".into(),
            artists: vec!["B".into()],
            album: "Al".into(),
            album_id: None,
            duration_ms: 2000,
            cover_url: None,
            extra: Default::default(),
        };
        let t_local = Track {
            provider: ProviderId::Local,
            id: "/tmp/local1.flac".into(),
            title: "本地曲目".into(),
            artists: vec!["C".into()],
            album: "Al".into(),
            album_id: None,
            duration_ms: 3000,
            cover_url: None,
            extra: Default::default(),
        };
        app.main_tracks = vec![t_netease.clone(), t_kugou.clone(), t_local.clone()];
        app.focus_main();
        app.selected_track = 0;

        // 1. Entering multi-select with 'm' does NOT auto-select focused row
        handle_main_key(&mut app, KeyCode::Char('m'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_path, &tx);
        assert!(app.main_multi_mode);
        assert!(app.marked_tracks.is_empty());

        // 2. Space selects current item and advances cursor without toggling playback
        handle_main_key(&mut app, KeyCode::Char(' '), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_path, &tx);
        assert_eq!(app.marked_tracks.len(), 1);
        assert!(app.marked_tracks.contains(&0));
        assert_eq!(app.selected_track, 1);

        // Select row 1 as well -> advances to row 2
        handle_main_key(&mut app, KeyCode::Char(' '), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_path, &tx);
        assert_eq!(app.marked_tracks.len(), 2);
        assert!(app.marked_tracks.contains(&1));
        assert_eq!(app.selected_track, 2);

        // 3. Esc exits multi-select mode and clears selections
        handle_main_key(&mut app, KeyCode::Esc, KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_path, &tx);
        assert!(!app.main_multi_mode);
        assert!(app.marked_tracks.is_empty());

        // 4. Sidebar parent headers (GroupHeader) are NOT multi-selectable
        app.provider_filter = ProviderFilter::Local;
        app.sidebar_mode = SidebarMode::Discover;
        app.focus_sidebar();
        app.selected_sidebar = 0;
        let entries = app.sidebar_entries();
        assert!(!entries.is_empty());
        let header_idx = entries.iter().position(|e| !e.is_multi_selectable()).expect("should have GroupHeader in local sidebar");
        app.selected_sidebar = header_idx;
        handle_main_key(&mut app, KeyCode::Char('m'), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_path, &tx);
        assert!(app.sidebar_multi_mode);
        handle_main_key(&mut app, KeyCode::Char(' '), KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_path, &tx);
        assert!(!app.marked_sidebar.contains(&header_idx), "GroupHeader must not be multi-selectable");
        handle_main_key(&mut app, KeyCode::Esc, KeyModifiers::NONE, &mut sessions, &kugou, &netease, &player, &cache, &local_path, &tx);
        assert!(!app.sidebar_multi_mode);

        // 5. Multi-provider mixing in 歌单 (LocalLibrary)
        let pid = app.local_library.create_playlist("混合歌单").id.clone();
        assert!(app.local_library.add_track(&pid, t_netease.clone()));
        assert!(app.local_library.add_track(&pid, t_kugou.clone()));
        assert!(app.local_library.add_track(&pid, t_local.clone()));
        // Duplicate add is rejected
        assert!(!app.local_library.add_track(&pid, t_local.clone()));
        let pl = app.local_library.custom_playlists.iter().find(|p| p.id == pid).unwrap();
        assert_eq!(pl.tracks.len(), 3);
        assert_eq!(pl.tracks[0].provider, ProviderId::Netease);
        assert_eq!(pl.tracks[1].provider, ProviderId::KugouLite);
        assert_eq!(pl.tracks[2].provider, ProviderId::Local);
        assert_eq!(SidebarMode::Local.label(), "歌单");
    }
}

#[cfg(test)]
mod kugou_vip_rollover_tests {
    use super::*;
    use sonata_provider_kugou_lite::DailyVipOutcome;

    fn logged_in_sessions(last_claimed: &str) -> SessionStore {
        let mut s = SessionStore::default();
        s.kugou_auto_claim_daily_vip = true;
        s.kugou_vip_last_claimed_date = last_claimed.to_string();
        s.set(
            ProviderId::KugouLite,
            ProviderSession {
                cookie: "token=test".into(),
                user_id: Some("1001".into()),
                user_name: None,
                token: Some("test".into()),
                extra: Default::default(),
            },
        );
        s
    }

    #[test]
    fn rollover_skips_same_day_and_triggers_after_beijing_midnight() {
        let mut guard = KugouVipClaimGuard::default();
        let now = std::time::Instant::now();
        let sessions = logged_in_sessions("2026-12-25");

        // Same day already claimed -> skip
        assert!(!guard.should_poll_rollover(&sessions, "2026-12-25", now));
        // Before 60s elapsed -> still rate-limited
        assert!(!guard.should_poll_rollover(
            &sessions,
            "2026-12-26",
            now + std::time::Duration::from_secs(30)
        ));
        // After 60s elapsed on new Beijing day -> triggers!
        assert!(guard.should_poll_rollover(
            &sessions,
            "2026-12-26",
            now + KUGOU_VIP_ROLLOVER_CHECK_INTERVAL
        ));
    }

    #[test]
    fn in_flight_prevents_concurrent_claims() {
        let mut guard = KugouVipClaimGuard::default();
        let now = std::time::Instant::now();
        let sessions = logged_in_sessions("");

        assert!(guard.can_auto_claim(&sessions, "2026-12-25", now));
        guard.mark_started(now);
        assert!(!guard.can_auto_claim(&sessions, "2026-12-25", now));
        assert!(!guard.can_auto_claim(&sessions, "2026-12-26", now));
    }

    #[test]
    fn risk_control_blocks_same_day_and_clears_on_next_day_or_manual_toggle() {
        let mut guard = KugouVipClaimGuard::default();
        let now = std::time::Instant::now();
        let sessions = logged_in_sessions("");

        guard.mark_started(now);
        guard.record_outcome(
            &DailyVipOutcome::RiskControl { message: "20028".into() },
            "2026-12-25",
            now,
        );
        // Same day blocked even hours later
        assert!(!guard.can_auto_claim(
            &sessions,
            "2026-12-25",
            now + std::time::Duration::from_secs(3600 * 6)
        ));
        // Next Beijing day allowed
        assert!(guard.can_auto_claim(&sessions, "2026-12-26", now));
        // Manual toggle clears cooldown immediately
        guard.clear_cooldowns();
        assert!(guard.can_auto_claim(&sessions, "2026-12-25", now));
    }

    #[test]
    fn transient_failure_respects_cooldown_and_manual_clear() {
        let mut guard = KugouVipClaimGuard::default();
        let now = std::time::Instant::now();
        let sessions = logged_in_sessions("");

        guard.mark_started(now);
        guard.record_outcome(
            &DailyVipOutcome::Failed { message: "timeout".into() },
            "2026-12-25",
            now,
        );
        // Within 30-min cooldown -> skip
        assert!(!guard.can_auto_claim(
            &sessions,
            "2026-12-25",
            now + std::time::Duration::from_secs(60 * 10)
        ));
        // After cooldown -> retry allowed
        assert!(guard.can_auto_claim(
            &sessions,
            "2026-12-25",
            now + KUGOU_VIP_TRANSIENT_COOLDOWN
        ));
        // Manual clear allows immediate retry before cooldown
        guard.clear_cooldowns();
        assert!(guard.can_auto_claim(&sessions, "2026-12-25", now));
    }
}
