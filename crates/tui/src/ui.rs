use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph,
        Tabs, Wrap,
    },
    Frame,
};

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use sonata_audio::AudioSnapshot;
use sonata_core::{format_cap_label, format_duration_ms, IconStyle, Quality, SearchItem, SearchKind};

use crate::app::{
    AppState, FocusedPane, HoverTarget, LayoutAreas, PlaybackMode, PlaylistInputMode, PlaylistModalState, ProviderFilter, SearchFocus, TOP_PROVIDERS,
    SidebarEntry, SidebarMode, VisualizerMode,
};
use crate::theme::Theme;

// Cohesive slate-and-neon palette designed for modern dark Wayland terminals.
const BORDER_SUBTLE: Color = Color::Indexed(240);
const BG_BAR: Color = Color::Indexed(235);
const TEXT_MUTED: Color = Color::Indexed(245);
const ACCENT_CYAN: Color = Color::Cyan;
const ACCENT_AMBER: Color = Color::Yellow;
const ACCENT_GREEN: Color = Color::Green;

/// Draws pigma-inspired subtle L-shaped corner brackets (`┌ ┐ └ ┘` only) with a faint
/// vertical accent bar (`│`) next to the pane title. Returns the inner content Rect.
fn draw_corner_panel(
    frame: &mut Frame<'_>,
    area: Rect,
    title: impl AsRef<str>,
    focused: bool,
    theme: &Theme,
) -> Rect {
    if area.width < 2 || area.height < 2 {
        return area;
    }
    let buf = frame.buffer_mut();
    let bc = if focused { theme.border_focus } else { theme.border_dim };
    let bstyle = Style::default().fg(bc);
    let x0 = area.x;
    let y0 = area.y;
    let x1 = area.x + area.width - 1;
    let y1 = area.y + area.height - 1;

    buf[(x0, y0)].set_symbol("┌").set_style(bstyle);
    buf[(x1, y0)].set_symbol("┐").set_style(bstyle);
    buf[(x0, y1)].set_symbol("└").set_style(bstyle);
    buf[(x1, y1)].set_symbol("┘").set_style(bstyle);

    let title_str = title.as_ref().trim();
    if !title_str.is_empty() && area.width > 4 {
        let title_x = x0 + 2;
        let max_tw = area.width.saturating_sub(4) as usize;
        let clipped = truncate_to_width(title_str, max_tw);
        let tstyle = if focused {
            Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.text_muted)
        };
        buf.set_stringn(title_x, y0, clipped, max_tw, tstyle);
    }

    Rect::new(
        area.x + 1,
        area.y + 1,
        area.width.saturating_sub(2),
        area.height.saturating_sub(2),
    )
}

/// Draws a unified v1.1.4 modern frameless modal card:
/// - Clears area and fills matte `theme.surface_dim` background
/// - Renders subtle L-shaped corner brackets (`┌ ┐ └ ┘`) in `theme.accent`
/// - Compact bold title at `(x + 2, y)` and muted footer hint at `(x + 2, y_bottom)`
/// - Returns padded inner content Rect with 2-col horizontal margin.
fn draw_modern_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    footer_hint: &str,
    theme: &Theme,
) -> Rect {
    frame.render_widget(Clear, area);
    if area.width < 4 || area.height < 3 {
        return area;
    }
    let buf = frame.buffer_mut();
    let bg_style = Style::default().bg(theme.surface_dim).fg(theme.text);
    for y in area.y..area.y.saturating_add(area.height) {
        for x in area.x..area.x.saturating_add(area.width) {
            buf[(x, y)].set_symbol(" ").set_style(bg_style);
        }
    }
    let bc = Style::default().fg(theme.accent).bg(theme.surface_dim);
    let x0 = area.x;
    let y0 = area.y;
    let x1 = area.x + area.width - 1;
    let y1 = area.y + area.height - 1;
    buf[(x0, y0)].set_symbol("┌").set_style(bc);
    buf[(x1, y0)].set_symbol("┐").set_style(bc);
    buf[(x0, y1)].set_symbol("└").set_style(bc);
    buf[(x1, y1)].set_symbol("┘").set_style(bc);

    if !title.trim().is_empty() && area.width > 6 {
        let max_tw = area.width.saturating_sub(6) as usize;
        let clipped = truncate_to_width(title.trim(), max_tw);
        buf.set_stringn(
            x0 + 2,
            y0,
            clipped,
            max_tw,
            Style::default()
                .fg(theme.accent)
                .bg(theme.surface_dim)
                .add_modifier(Modifier::BOLD),
        );
    }

    if !footer_hint.trim().is_empty() && area.width > 6 {
        let max_fw = area.width.saturating_sub(6) as usize;
        let clipped = truncate_to_width(footer_hint.trim(), max_fw);
        buf.set_stringn(
            x0 + 2,
            y1,
            clipped,
            max_fw,
            Style::default().fg(theme.text_muted).bg(theme.surface_dim),
        );
    }

    Rect::new(
        area.x + 2,
        area.y + 1,
        area.width.saturating_sub(4),
        area.height.saturating_sub(2),
    )
}

fn rounded_block(title: impl Into<String>, focused: bool) -> Block<'static> {
    let border_color = if focused { ACCENT_CYAN } else { BORDER_SUBTLE };
    let title_style = if focused {
        Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(TEXT_MUTED)
    };
    Block::default()
        .borders(Borders::ALL)
        .border_type(if focused { BorderType::Thick } else { BorderType::Rounded })
        .border_style(Style::default().fg(border_color))
        .title(Span::styled(title.into(), title_style))
}

/// Builds the top-left source box line displaying ONLY the currently active provider,
/// symmetrically centered via `UnicodeWidthStr::width`.
pub fn format_centered_source_line(
    inner_width: usize,
    active: ProviderFilter,
) -> (usize, usize, Line<'static>) {
    let label = match active {
        ProviderFilter::Netease => "网易云音乐",
        ProviderFilter::KugouLite | ProviderFilter::All => "酷狗概念版",
        ProviderFilter::Local => "本地音乐",
    };
    let content_w = label.width();
    let slack = inner_width.saturating_sub(content_w);
    let left_pad = slack / 2;
    let right_pad = slack - left_pad;
    let line = Line::from(vec![
        Span::raw(" ".repeat(left_pad)),
        Span::styled(
            label,
            Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" ".repeat(right_pad)),
    ]);
    (left_pad, right_pad, line)
}

/// Truncates `text` cleanly to at most `max_width` terminal display columns
/// without splitting multi-column CJK characters.
pub fn truncate_to_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if text.width() <= max_width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    let limit = max_width.saturating_sub(1);
    for ch in text.chars() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > limit {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}

/// Returns a display-width-safe circular marquee slice of `text` at column offset `offset_cols`.
/// If `text` fits inside `max_width`, it is returned unchanged.
pub fn marquee_slice(text: &str, max_width: usize, offset_cols: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if text.width() <= max_width {
        return text.to_string();
    }
    let sep = "   ·   ";
    let full = format!("{}{}", text, sep);
    let cycle_w = full.width();
    if cycle_w == 0 {
        return String::new();
    }
    let start_col = offset_cols % cycle_w;
    let mut skipped = 0usize;
    let mut out = String::new();
    let mut used = 0usize;
    let mut started = false;

    for ch in full.chars().chain(full.chars()) {
        let cw = ch.width().unwrap_or(0);
        if !started {
            if skipped + cw <= start_col {
                skipped += cw;
                continue;
            }
            if skipped < start_col {
                // Landed on the second half of a 2-col wide char: emit a single space to stay aligned.
                if used < max_width {
                    out.push(' ');
                    used += 1;
                }
                skipped += cw;
                started = true;
                continue;
            }
            started = true;
        }
        if used >= max_width {
            break;
        }
        if used + cw > max_width {
            // Remaining space is 1 col and next char is 2 cols: pad with space cleanly.
            out.push(' ');
            break;
        }
        out.push(ch);
        used += cw;
    }
    out
}

/// Computes actual visible inner row counts from current terminal dimensions so pagination
/// (`X/Y页 · 共N项`, `PgUp`/`PgDn`) matches the real viewport height seamlessly.
pub fn sync_viewport_rows(app: &mut AppState, term_w: u16, term_h: u16) {
    let main_area_h = term_h.saturating_sub(5);
    let vis_enabled = app.visualizer_mode != VisualizerMode::Off;
    let desired_spec = if term_w < 100 || term_h < 24 {
        app.spectrum_height.min(6)
    } else {
        app.spectrum_height
    };
    let (mid_h, _vis_h) = AppState::compute_vertical_heights(main_area_h, vis_enabled, desired_spec);
    app.sidebar_visible_rows = mid_h.saturating_sub(2).max(1) as usize;
    app.main_visible_rows = mid_h.saturating_sub(3).max(1) as usize;

    let queue_h = ((term_h as usize) * 74 / 100).saturating_sub(2).max(1);
    app.queue_visible_rows = queue_h;

    let search_h = ((term_h as usize) * 78 / 100).saturating_sub(11).max(1);
    app.search_visible_rows = search_h;
    app.playlist_picker_visible_rows = ((term_h as usize) * 56 / 100).saturating_sub(2).max(1);
}

pub fn draw(frame: &mut Frame<'_>, app: &AppState, snap: &AudioSnapshot, volume: f32) -> LayoutAreas {
    let mut areas = LayoutAreas::default();
    let area = frame.area();
    if AppState::responsive_tier(area.width, area.height) == crate::app::ResponsiveTier::Tiny {
        let msg = format!("窗口过小，请拉宽终端（当前 {}×{}）", area.width, area.height);
        let y = area.y + area.height / 2;
        let p = Paragraph::new(Line::from(Span::styled(
            msg,
            Style::default().fg(app.theme.text_muted).add_modifier(Modifier::BOLD),
        )))
        .alignment(Alignment::Center);
        if area.height > 0 && area.width > 0 {
            frame.render_widget(p, Rect::new(area.x, y, area.width, 1));
        }
        areas.sidebar_auto_hidden = true;
        return areas;
    }
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(8),
            Constraint::Length(2),
            Constraint::Length(1),
        ])
        .split(area);

    if app.fullscreen_now_playing {
        draw_fullscreen_top_bar(frame, root[0], app, &mut areas);
        draw_fullscreen_body(frame, root[2], app, snap, &mut areas);
    } else {
        draw_top_nav_bar(frame, root[0], app, &mut areas);
        draw_main_area(frame, root[2], app, snap, area.width, area.height, &mut areas);
        if app.sidebar_drawer_open && areas.sidebar_auto_hidden {
            let max_w = (area.width as usize * 60 / 100).max(18) as u16;
            let dw = app.sidebar_width.clamp(18, max_w).min(root[2].width);
            let drawer_rect = Rect::new(root[2].x, root[2].y, dw, root[2].height);
            frame.render_widget(Clear, drawer_rect);
            areas.sidebar_drawer = drawer_rect;
            areas.sidebar = drawer_rect;
            draw_sidebar(frame, drawer_rect, app, &mut areas);
        }
    }
    draw_bottom_dock(frame, root[3], app, snap, volume, &mut areas);
    draw_bottom_bar(frame, root[4], app);

    if app.show_search {
        draw_search_overlay(frame, app, &mut areas);
    }
    if app.show_source_modal {
        draw_source_modal(frame, app, &mut areas);
    }
    if app.show_quality_modal {
        draw_quality_modal(frame, app, &mut areas);
    }
    if app.show_help {
        draw_help_modal(frame, app, &mut areas);
    }
    if app.show_queue_modal {
        draw_queue_modal(frame, app, &mut areas);
    }
    if app.show_cache_modal {
        draw_cache_modal(frame, app, &mut areas);
    }
    if app.qr_modal.is_some() {
        draw_qr_modal(frame, app, &mut areas);
    }
    if app.playlist_modal.is_some() {
        draw_playlist_modal(frame, app, &mut areas);
    }
    if app.folder_picker.is_some() {
        draw_folder_picker_modal(frame, app, &mut areas);
    }
    areas
}

/// Ultra-clean single-row Tune-inspired top navigation bar:
/// Left: `SONATA` brand + clickable source pill (`酷狗lite [s]` / `网易云 [s]`).
/// Center: clickable pill tabs (`发现 | 本地 | 账号 | 搜索 | 设置`).
/// Right: clickable active-source account badge (`● 昵称` / `○ 未登录 [L]`).

/// Fixed 2-cell provider badge placed strictly before every song title / playlist name.

fn badge_fg_on_selected(provider: sonata_core::ProviderId, fallback: Style) -> Style {
    match provider {
        sonata_core::ProviderId::Netease => fallback.fg(Color::Rgb(185, 28, 28)),
        sonata_core::ProviderId::KugouLite | sonata_core::ProviderId::Local => {
            fallback.fg(Color::Rgb(29, 78, 216))
        }
    }
}

pub fn provider_badge_span<'a>(
    provider: sonata_core::ProviderId,
    icon_style: sonata_core::IconStyle,
    _theme: &crate::theme::Theme,
) -> Span<'a> {
    let (glyph, color) = match (provider, icon_style) {
        (sonata_core::ProviderId::Netease, sonata_core::IconStyle::NerdFont) => ("\u{f001}", Color::Rgb(230, 0, 38)),
        (sonata_core::ProviderId::KugouLite, sonata_core::IconStyle::NerdFont) => ("\u{f0c0a}", Color::Rgb(0, 169, 255)),
        (sonata_core::ProviderId::Local, sonata_core::IconStyle::NerdFont) => ("\u{f07b}", Color::Rgb(88, 166, 255)),
        (sonata_core::ProviderId::Netease, sonata_core::IconStyle::Unicode) => ("♪", Color::Rgb(230, 0, 38)),
        (sonata_core::ProviderId::KugouLite, sonata_core::IconStyle::Unicode) => ("K", Color::Rgb(0, 169, 255)),
        (sonata_core::ProviderId::Local, sonata_core::IconStyle::Unicode) => ("L", Color::Rgb(88, 166, 255)),
    };
    Span::styled(format!("{} ", glyph), Style::default().fg(color).add_modifier(Modifier::BOLD))
}

/// For custom playlists in `歌单`: single-provider playlists show that provider's badge;
/// empty or mixed (2+ providers) playlists show a neutral playlist icon in the same 2-cell slot.
pub fn custom_playlist_badge_span<'a>(
    tracks: &[sonata_core::Track],
    icon_style: sonata_core::IconStyle,
    theme: &crate::theme::Theme,
) -> Span<'a> {
    let mut first: Option<sonata_core::ProviderId> = None;
    let mut mixed = false;
    for t in tracks {
        match first {
            None => first = Some(t.provider),
            Some(p) if p != t.provider => {
                mixed = true;
                break;
            }
            Some(_) => {}
        }
    }
    match (first, mixed) {
        (Some(p), false) => provider_badge_span(p, icon_style, theme),
        _ => {
            let glyph = match icon_style {
                sonata_core::IconStyle::NerdFont => "\u{f0cb8}",
                sonata_core::IconStyle::Unicode => "♫",
            };
            Span::styled(format!("{} ", glyph), Style::default().fg(theme.text_muted))
        }
    }
}

fn draw_fullscreen_top_bar(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &AppState,
    areas: &mut LayoutAreas,
) {
    let theme = &app.theme;
    let buf = frame.buffer_mut();
    let base = Style::default().bg(theme.surface_dim).fg(theme.text);
    for x in area.x..area.x.saturating_add(area.width) {
        buf[(x, area.y)].set_symbol(" ").set_style(base);
    }

    let brand = " SONATA ";
    buf.set_string(
        area.x,
        area.y,
        brand,
        Style::default()
            .fg(theme.accent)
            .bg(theme.surface_dim)
            .add_modifier(Modifier::BOLD),
    );
    let badge = " 正在播放 ";
    let badge_x = area.x + brand.width() as u16;
    buf.set_string(
        badge_x,
        area.y,
        badge,
        Style::default()
            .fg(theme.sel_fg)
            .bg(theme.accent)
            .add_modifier(Modifier::BOLD),
    );
    let left_end = badge_x + badge.width() as u16 + 1;

    let toggle_label = "[f] 切换全屏";
    let toggle_w = toggle_label.width() as u16;
    let toggle_x = area.x.saturating_add(area.width).saturating_sub(toggle_w + 1);
    if toggle_x > left_end {
        areas.fullscreen_btn_area = Rect::new(toggle_x, area.y, toggle_w, 1);
        let t_bg = if app.hovered_target == Some(HoverTarget::FullscreenBtn) {
            theme.hover_bg
        } else {
            theme.surface_dim
        };
        let t_fg = if app.hovered_target == Some(HoverTarget::FullscreenBtn) {
            theme.accent
        } else {
            theme.text_muted
        };
        buf.set_string(toggle_x, area.y, toggle_label, Style::default().fg(t_fg).bg(t_bg));
    } else {
        areas.fullscreen_btn_area = Rect::default();
    }

    let center_raw = match &app.now_playing {
        Some(t) => format!("{} · {}", t.title, t.artist_display()),
        None => "暂无播放".to_string(),
    };
    let badge_w: u16 = if app.now_playing.is_some() { 2 } else { 0 };
    let right_start = if toggle_x > left_end { toggle_x.saturating_sub(1) } else { area.x + area.width };
    if right_start > left_end {
        let max_cw = (right_start - left_end).saturating_sub(badge_w) as usize;
        let shown = truncate_to_width(&center_raw, max_cw);
        let shown_w = badge_w + shown.width() as u16;
        let ideal_x = area.x + area.width.saturating_sub(shown_w) / 2;
        let max_cx = right_start.saturating_sub(shown_w);
        let mut cx = ideal_x.max(left_end).min(max_cx.max(left_end));
        if let Some(t) = &app.now_playing {
            let b = provider_badge_span(t.provider, app.icon_style, theme);
            buf.set_string(cx, area.y, b.content.as_ref(), b.style.bg(theme.surface_dim));
            cx = cx.saturating_add(2);
        }
        buf.set_string(
            cx,
            area.y,
            &shown,
            Style::default().fg(theme.text).bg(theme.surface_dim),
        );
    }
}

fn draw_fullscreen_body(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &AppState,
    snap: &AudioSnapshot,
    areas: &mut LayoutAreas,
) {
    let theme = &app.theme;
    let show_viz = app.visualizer_mode != VisualizerMode::Off;
    let show_lyr = app.show_lyrics;

    let (lyr_area, viz_area) = match (show_lyr, show_viz) {
        (true, true) => {
            let viz_pct = app.fullscreen_viz_ratio.clamp(30, 78);
            let lyr_pct = 100 - viz_pct;
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Percentage(lyr_pct),
                    Constraint::Percentage(viz_pct),
                ])
                .split(area);
            (Some(chunks[0]), Some(chunks[1]))
        }
        (true, false) => (Some(area), None),
        (false, true) => (None, Some(area)),
        (false, false) => (Some(area), None),
    };

    // Centered synced lyrics with distance-based fade & click-to-seek targets.
    if let Some(la) = lyr_area {
        areas.lyrics = la;
        areas.lyric_row_targets = [None; 64];
        if app.lyrics.is_empty() {
            let empty_msg = if app.now_playing.is_some() { "暂无歌词" } else { "按 Ctrl+f 搜索或返回主界面选歌" };
            let pad_top = la.height / 2;
            let mut lines = vec![Line::from(""); pad_top as usize];
            lines.push(Line::from(Span::styled(empty_msg, Style::default().fg(theme.text_muted))));
            frame.render_widget(Paragraph::new(lines).alignment(Alignment::Center), la);
        } else {
            // Smooth continuous scroll position (eased ~285ms at 60 FPS, snapped on seek/track change).
            let scroll_pos = if app.lyric_scroll_pos > 0.0 || app.active_lyric_idx(snap.position_ms).unwrap_or(0) == 0 {
                app.lyric_scroll_pos
            } else {
                app.active_lyric_idx(snap.position_ms).unwrap_or(0) as f32
            };
            // Insert 1 blank breathing row between lines when vertical space allows so lyrics fill the canvas gracefully.
            let step: i32 = if la.height >= 9 { 2 } else { 1 };
            let center_y = la.y as f32 + (la.height as f32 - 1.0) / 2.0;
            let y_min = la.y as i32;
            let y_max = (la.y + la.height) as i32;
            areas.lyrics = Rect::new(
                la.x,
                la.y.saturating_sub(1),
                la.width,
                la.height.saturating_add(2),
            );
            let buf = frame.buffer_mut();
            let note_icon = match app.icon_style {
                IconStyle::NerdFont => "\u{f075a}",
                IconStyle::Unicode => "♪",
            };
            let lifted_accent = Theme::mix_color(theme.accent, Color::Rgb(245, 255, 250), 0.35);
            let active_tint_bg = Theme::mix_color(theme.surface_dim, theme.accent, 0.14);
            let max_w = la.width.saturating_sub(4) as usize;

            for (idx, l) in app.lyrics.iter().enumerate() {
                let y_f = center_y + (idx as f32 - scroll_pos) * step as f32;
                let y = y_f.round() as i32;
                if y < y_min || y >= y_max {
                    continue;
                }
                let row_y = y as u16;
                let rel = (row_y - la.y) as usize;
                if rel < areas.lyric_row_targets.len() {
                    areas.lyric_row_targets[rel] = if l.text.trim().is_empty() {
                        None
                    } else {
                        Some(l.timestamp_ms)
                    };
                }
                let dist = (idx as f32 - scroll_pos).abs();
                let is_active = dist < 0.45;
                let hovered = app.hovered_target == Some(HoverTarget::LyricRow(rel));

                let raw_text = if is_active {
                    format!("  {}  {}  {}  ", note_icon, l.text, note_icon)
                } else {
                    l.text.clone()
                };
                let shown = truncate_to_width(&raw_text, max_w.max(4));
                let shown_w = shown.width() as u16;
                let x = la.x + la.width.saturating_sub(shown_w) / 2;

                let style = if is_active {
                    Style::default()
                        .fg(lifted_accent)
                        .bg(active_tint_bg)
                        .add_modifier(Modifier::BOLD)
                } else if hovered {
                    Style::default().fg(theme.text).bg(theme.hover_bg)
                } else if dist < 1.5 {
                    let t = ((dist - 0.45) / 1.05).clamp(0.0, 1.0);
                    let fg = Theme::mix_color(Theme::mix_color(theme.accent, theme.text, 0.55), theme.text, t);
                    Style::default().fg(fg)
                } else if dist < 3.0 {
                    let t = ((dist - 1.5) / 1.5).clamp(0.0, 1.0);
                    Style::default().fg(Theme::mix_color(theme.text, theme.text_muted, t))
                } else {
                    let t = ((dist - 3.0) / 2.5).clamp(0.0, 1.0);
                    Style::default().fg(Theme::mix_color(theme.text_muted, theme.surface_dim, t * 0.65))
                };
                buf.set_string(x, row_y, &shown, style);
            }
        }
    } else {
        areas.lyrics = Rect::default();
        areas.lyric_row_targets = [None; 64];
    }

    // Full-width visualizer panel reusing all 7 modes + dynamic theme gradients.
    if let Some(va) = viz_area {
        draw_visualizer(frame, va, app, snap);

    }
}

fn draw_top_nav_bar(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &AppState,
    areas: &mut LayoutAreas,
) {
    let theme = &app.theme;
    let buf = frame.buffer_mut();
    // Fill subtle clean header background row
    for x in area.x..area.x.saturating_add(area.width) {
        buf[(x, area.y)]
            .set_symbol(" ")
            .set_style(Style::default().bg(theme.surface_dim));
    }
    if area.height == 0 || area.width < 20 {
        return;
    }

    let y = area.y;
    let mut x = area.x.saturating_add(1);

    // Left: Crisp brand wordmark only (`SONATA`).
    let brand = "SONATA";
    buf.set_string(
        x,
        y,
        brand,
        Style::default()
            .fg(theme.accent)
            .bg(theme.surface_dim)
            .add_modifier(Modifier::BOLD),
    );
    x = x.saturating_add(brand.width() as u16 + 1);

    // Right: Always-visible NF icon + platform name legend, plus account badge for online providers.
    let active_prov = app.provider_filter.active_provider();
    let badge_span = provider_badge_span(active_prov, app.icon_style, theme);
    let prov_name = app.provider_filter.label();
    let src_text = format!("{} ", prov_name);
    let src_w = 1 + 2 + src_text.width() as u16; // leading space + icon+space + "平台名 " 
    let is_local_provider = app.provider_filter == ProviderFilter::Local;
    let sep = "·";
    let sep_w = if is_local_provider { 0 } else { sep.width() as u16 };
    let logged_in = app.active_account_name.as_deref().is_some_and(|s| !s.trim().is_empty());
    let login_icon = match app.icon_style {
        IconStyle::NerdFont => "\u{f0342}", // nf-md-login
        IconStyle::Unicode => "→",
    };
    let acc_text = if is_local_provider {
        String::new()
    } else {
        match &app.active_account_name {
            Some(name) if !name.trim().is_empty() => format!(" ● {} ", truncate_to_width(name.trim(), 14)),
            _ => format!(" {} 登录 ", login_icon),
        }
    };
    let acc_w = acc_text.width() as u16;
    let right_edge = area.x.saturating_add(area.width).saturating_sub(1);
    let acc_x = right_edge.saturating_sub(acc_w);
    let src_x = acc_x.saturating_sub(sep_w).saturating_sub(src_w);
    let right_boundary = if src_x > x + 4 {
        let src_hovered = app.hovered_target == Some(HoverTarget::SourcePill);
        let src_bg = if src_hovered { theme.hover_bg } else { theme.surface_dim };
        let src_fg = if src_hovered { theme.accent } else { theme.text };
        areas.source_box = Rect::new(src_x, y, src_w, 1);
        let icon_glyph = badge_span.content.trim_end();
        buf.set_string(src_x, y, " ", Style::default().bg(src_bg));
        buf.set_string(
            src_x + 1,
            y,
            format!("{} ", icon_glyph),
            badge_span.style.bg(src_bg),
        );
        buf.set_string(
            src_x + 3,
            y,
            &src_text,
            Style::default().fg(src_fg).bg(src_bg).add_modifier(Modifier::BOLD),
        );

        if is_local_provider {
            areas.account_badge_area = Rect::default();
        } else {
            buf.set_string(
                src_x + src_w,
                y,
                sep,
                Style::default().fg(theme.text_muted).bg(theme.surface_dim),
            );
            areas.account_badge_area = Rect::new(acc_x, y, acc_w, 1);
            let acc_hovered = app.hovered_target == Some(HoverTarget::AccountBadge);
            let (acc_fg, acc_bg, acc_mod) = if logged_in {
                (
                    theme.accent,
                    if acc_hovered { theme.hover_bg } else { theme.surface_dim },
                    Modifier::empty(),
                )
            } else if acc_hovered {
                (theme.sel_fg, theme.accent, Modifier::BOLD)
            } else {
                (theme.text, theme.hover_bg, Modifier::BOLD)
            };
            buf.set_string(acc_x, y, &acc_text, Style::default().fg(acc_fg).bg(acc_bg).add_modifier(acc_mod));
        }
        src_x
    } else {
        areas.source_box = Rect::default();
        areas.account_badge_area = Rect::default();
        right_edge
    };

    // Center: Strictly 4 clickable pill tabs (`发现 | 本地 | 搜索 | 设置`), truly centered against full `area.width`.
    let nav_icons = match app.icon_style {
        IconStyle::NerdFont => ["\u{f01d8}", "\u{f024b}", "\u{f0349}", "\u{f0493}"],
        IconStyle::Unicode => ["◎", "▤", "⌕", "⚙"],
    };
    let tabs: [(&str, bool); 4] = [
        ("发现", !app.show_search && !app.show_cache_modal && app.sidebar_mode != SidebarMode::Local),
        ("歌单", !app.show_search && !app.show_cache_modal && app.sidebar_mode == SidebarMode::Local),
        ("搜索", app.show_search),
        ("设置", app.show_cache_modal),
    ];
    let rendered_tabs: Vec<String> = tabs
        .iter()
        .enumerate()
        .map(|(i, (label, _))| format!(" {} {} ", nav_icons[i], label))
        .collect();
    let total_tabs_w: u16 = rendered_tabs.iter().map(|s| s.width() as u16).sum::<u16>()
        + (tabs.len().saturating_sub(1) as u16); // 1-col spacing
    let avail_center = right_boundary.saturating_sub(x);
    if avail_center >= total_tabs_w {
        let ideal_tx = area.x + area.width.saturating_sub(total_tabs_w) / 2;
        let max_tx = right_boundary.saturating_sub(total_tabs_w);
        let mut tx = ideal_tx.max(x).min(max_tx.max(x));
        for (idx, ((_, active), label)) in tabs.iter().zip(rendered_tabs.iter()).enumerate() {
            let tw = label.width() as u16;
            let hovered = app.hovered_target == Some(HoverTarget::NavTab(idx));
            let style = if *active {
                Style::default()
                    .fg(theme.sel_fg)
                    .bg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else if hovered {
                Style::default()
                    .fg(theme.text)
                    .bg(theme.hover_bg)
            } else {
                Style::default()
                    .fg(theme.text_muted)
                    .bg(theme.surface_dim)
            };
            areas.top_nav_tabs[idx] = Rect::new(tx, y, tw, 1);
            buf.set_string(tx, y, label, style);
            tx = tx.saturating_add(tw + 1);
        }
    } else {
        areas.top_nav_tabs = [Rect::default(); 4];
    }
}

/// Sleek 2-line bottom player dock fusing Tune + pigma:
/// Line 1: `MM:SS  ━━━──────  MM:SS` full-width continuous progress bar (Down -> Drag -> Up seeking).
/// Line 2: Left (title — artist), Center (strictly symmetric `|< ▶ >|` / `|< ‖ >|`),
///         Right (quality pill, volume icon + continuous bar, playback mode).
fn draw_bottom_dock(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &AppState,
    snap: &AudioSnapshot,
    volume: f32,
    areas: &mut LayoutAreas,
) {
    if area.height < 2 || area.width < 20 {
        return;
    }
    let theme = &app.theme;
    let buf = frame.buffer_mut();
    let y0 = area.y;
    let y1 = area.y + 1;

    // Subtle dock backdrop
    for x in area.x..area.x.saturating_add(area.width) {
        buf[(x, y0)].set_symbol(" ").set_style(Style::default().bg(theme.surface_dim));
        buf[(x, y1)].set_symbol(" ").set_style(Style::default().bg(theme.surface_dim));
    }

    // --- Line 1: Full-width thin continuous progress bar ---
    let (dur, pos, ratio) = match &app.now_playing {
        Some(track) => {
            let d = snap.duration_ms.max(track.duration_ms).max(1);
            let p = if let Some(preview_ms) = app.dragging_progress {
                preview_ms.min(d)
            } else if app.restored_paused && snap.position_ms == 0 {
                app.restored_position_ms
            } else {
                snap.position_ms
            };
            (d, p, (p as f64 / d as f64).clamp(0.0, 1.0))
        }
        None => (0, 0, 0.0),
    };
    let pos_str = format_duration_ms(pos);
    let dur_str = format_duration_ms(dur);
    let left_x = area.x.saturating_add(1);
    let right_edge = area.x.saturating_add(area.width).saturating_sub(1);
    buf.set_string(
        left_x,
        y0,
        &pos_str,
        Style::default()
            .fg(if app.dragging_progress.is_some() { theme.accent } else { theme.text_muted })
            .bg(theme.surface_dim),
    );
    let dur_x = right_edge.saturating_sub(dur_str.width() as u16);
    buf.set_string(
        dur_x,
        y0,
        &dur_str,
        Style::default().fg(theme.text_muted).bg(theme.surface_dim),
    );
    let bar_x = left_x.saturating_add(pos_str.width() as u16 + 2);
    let bar_end = dur_x.saturating_sub(2);
    let bar_w = bar_end.saturating_sub(bar_x);
    if bar_w >= 4 {
        areas.progress_bar = Rect::new(bar_x, y0, bar_w, 1);
        let filled = ((bar_w as f64) * ratio).round() as u16;
        let prog_hovered = app.hovered_target == Some(HoverTarget::ProgressBar) || app.dragging_progress.is_some();
        for i in 0..bar_w {
            let cx = bar_x + i;
            let (sym, fg) = if i < filled {
                ("━", theme.accent)
            } else if i == filled && app.now_playing.is_some() && prog_hovered {
                ("●", theme.accent)
            } else {
                ("─", theme.border_dim)
            };
            buf[(cx, y0)]
                .set_symbol(sym)
                .set_style(Style::default().fg(fg).bg(theme.surface_dim));
        }
    } else {
        areas.progress_bar = Rect::default();
    }

    // --- Line 2: Left (track) | Center (transport) | Right (quality · vol · mode) ---
    let compact = area.width < 88;
    let is_actively_playing = !app.restored_paused && snap.is_playing;
    let (prev_g, play_g, next_g, btn_w) = match app.icon_style {
        IconStyle::NerdFont => (
            "\u{f04ae}",
            if is_actively_playing { "\u{f03e4}" } else { "\u{f040a}" },
            "\u{f04ad}",
            1u16,
        ),
        IconStyle::Unicode => (
            "|<",
            if is_actively_playing { "‖" } else { "▶" },
            ">|",
            2u16,
        ),
    };
    let pp_w: u16 = 1;
    let gap: u16 = if app.icon_style == IconStyle::NerdFont { 2 } else { 1 };
    let ctrl_w: u16 = btn_w + gap + pp_w + gap + btn_w;
    let ctrl_x = area.x + area.width.saturating_sub(ctrl_w) / 2;
    let pp_x = ctrl_x + btn_w + gap;
    let next_x = pp_x + pp_w + gap;
    areas.prev_btn_area = Rect::new(ctrl_x, y1, btn_w, 1);
    areas.play_pause_btn_area = Rect::new(pp_x, y1, pp_w, 1);
    areas.next_btn_area = Rect::new(next_x, y1, btn_w, 1);

    let prev_bg = if app.hovered_target == Some(HoverTarget::PrevBtn) { theme.hover_bg } else { theme.surface_dim };
    let pp_bg = if app.hovered_target == Some(HoverTarget::PlayPauseBtn) { theme.hover_bg } else { theme.surface_dim };
    let next_bg = if app.hovered_target == Some(HoverTarget::NextBtn) { theme.hover_bg } else { theme.surface_dim };

    buf.set_string(ctrl_x, y1, prev_g, Style::default().fg(theme.text).bg(prev_bg).add_modifier(Modifier::BOLD));
    buf.set_string(pp_x, y1, play_g, Style::default().fg(theme.accent).bg(pp_bg).add_modifier(Modifier::BOLD));
    buf.set_string(next_x, y1, next_g, Style::default().fg(theme.text).bg(next_bg).add_modifier(Modifier::BOLD));

    // Left: Track title & artist (marquee if long)
    let track_avail = ctrl_x.saturating_sub(left_x + 2) as usize;
    if track_avail >= 4 {
        let track_label = match &app.now_playing {
            Some(t) => format!("{} — {}", t.title, t.artist_display()),
            None => "sonata-tui · 空闲中".to_string(),
        };
        let shown = if app.now_playing.is_some() && track_label.width() > track_avail {
            marquee_slice(&track_label, track_avail, app.marquee_offset_cols())
        } else {
            truncate_to_width(&track_label, track_avail)
        };
        let title_x = if let Some(t) = &app.now_playing {
            let b = provider_badge_span(t.provider, app.icon_style, theme);
            buf.set_string(left_x, y1, b.content.as_ref(), b.style.bg(theme.surface_dim));
            left_x.saturating_add(2)
        } else {
            left_x
        };
        buf.set_string(
            title_x,
            y1,
            &shown,
            Style::default()
                .fg(if app.now_playing.is_some() { theme.text } else { theme.text_muted })
                .bg(theme.surface_dim),
        );
    }

    // Right: quality · volume icon + bar · playback mode
    let eff_vol = app.dragging_volume.unwrap_or(volume);
    let vol_text = AppState::volume_badge(eff_vol);
    let q_label = app.quality.short_label();
    let mode_label_owned = match (app.icon_style, app.playback_mode) {
        (IconStyle::NerdFont, PlaybackMode::LoopAll) => "\u{f0456} 顺序循环".to_string(),
        (IconStyle::NerdFont, PlaybackMode::RepeatOne) => "\u{f0458} 单曲循环".to_string(),
        (IconStyle::NerdFont, PlaybackMode::Shuffle) => "\u{f049d} 随机播放".to_string(),
        (IconStyle::Unicode, _) => app.playback_mode.label().to_string(),
    };
    let mode_label = mode_label_owned.as_str();
    let qb_label = match app.icon_style {
        IconStyle::NerdFont => "\u{f0cb}",
        IconStyle::Unicode => "≡",
    };
    let right_str = if compact {
        format!("{}  {}  {}", q_label, vol_text, qb_label)
    } else {
        format!("{}  │  {}  │  {}  │  {}", q_label, vol_text, mode_label, qb_label)
    };
    let right_w = right_str.width() as u16;
    let right_avail = right_edge.saturating_sub(ctrl_x + ctrl_w + 2);
    if right_avail >= right_w {
        let rx = right_edge.saturating_sub(right_w);
        areas.volume_box = Rect::new(rx, y1, right_w, 1);

        // Quality pill
        let q_w = q_label.width() as u16;
        areas.quality_area = Rect::new(rx, y1, q_w, 1);
        let q_bg = if app.hovered_target == Some(HoverTarget::Quality) { theme.hover_bg } else { theme.surface_dim };
        buf.set_string(rx, y1, q_label, Style::default().fg(theme.accent_dim).bg(q_bg).add_modifier(Modifier::BOLD));

        let sep1 = if compact { "  " } else { "  │  " };
        let sep1_x = rx + q_w;
        buf.set_string(sep1_x, y1, sep1, Style::default().fg(theme.border_dim).bg(theme.surface_dim));

        // Volume icon + 6-cell continuous bar + percent
        let vol_x = sep1_x + sep1.width() as u16;
        let v_icon = match app.icon_style {
            IconStyle::NerdFont => {
                if eff_vol <= 0.005 {
                    "\u{f0581}"
                } else if eff_vol < 0.33 {
                    "\u{f057f}"
                } else if eff_vol < 0.66 {
                    "\u{f0580}"
                } else {
                    "\u{f057e}"
                }
            }
            IconStyle::Unicode => if eff_vol <= 0.005 { "×" } else { "♪" },
        };
        areas.volume_icon_area = Rect::new(vol_x, y1, 1, 1);
        areas.volume_bar_area = Rect::new(vol_x + 2, y1, 6, 1);
        let vi_bg = if app.hovered_target == Some(HoverTarget::VolumeIcon) { theme.hover_bg } else { theme.surface_dim };
        let vb_bg = if app.hovered_target == Some(HoverTarget::VolumeBar) || app.dragging_volume.is_some() { theme.hover_bg } else { theme.surface_dim };
        buf.set_string(vol_x, y1, v_icon, Style::default().fg(if eff_vol <= 0.005 { theme.text_muted } else { theme.accent }).bg(vi_bg));
        let bar_filled = (eff_vol.clamp(0.0, 1.0) * 6.0).round() as usize;
        let bar_str = format!("{}{}", "━".repeat(bar_filled), "─".repeat(6 - bar_filled));
        buf.set_string(vol_x + 2, y1, &bar_str, Style::default().fg(theme.accent).bg(vb_bg));
        let pct_str = format!(" {:>3}%", (eff_vol.clamp(0.0, 1.0) * 100.0).round() as u32);
        buf.set_string(vol_x + 8, y1, &pct_str, Style::default().fg(theme.text_muted).bg(theme.surface_dim));

        let qb_x = if !compact {
            let sep2 = "  │  ";
            let sep2_x = vol_x + vol_text.width() as u16;
            buf.set_string(sep2_x, y1, sep2, Style::default().fg(theme.border_dim).bg(theme.surface_dim));
            let mode_x = sep2_x + sep2.width() as u16;
            let mode_w = mode_label.width() as u16;
            areas.playback_mode_area = Rect::new(mode_x, y1, mode_w, 1);
            let m_bg = if app.hovered_target == Some(HoverTarget::PlaybackMode) { theme.hover_bg } else { theme.surface_dim };
            buf.set_string(mode_x, y1, mode_label, Style::default().fg(theme.text).bg(m_bg));
            let sep3 = "  │  ";
            let sep3_x = mode_x + mode_w;
            buf.set_string(sep3_x, y1, sep3, Style::default().fg(theme.border_dim).bg(theme.surface_dim));
            sep3_x + sep3.width() as u16
        } else {
            areas.playback_mode_area = Rect::default();
            let sep2 = "  ";
            let sep2_x = vol_x + vol_text.width() as u16;
            buf.set_string(sep2_x, y1, sep2, Style::default().fg(theme.border_dim).bg(theme.surface_dim));
            sep2_x + sep2.width() as u16
        };
        let qb_w = qb_label.width() as u16;
        areas.queue_btn_area = Rect::new(qb_x, y1, qb_w, 1);
        let qb_bg = if app.hovered_target == Some(HoverTarget::QueueBtn) || app.show_queue_modal {
            theme.hover_bg
        } else {
            theme.surface_dim
        };
        let qb_fg = if app.show_queue_modal { theme.accent } else { theme.text };
        buf.set_string(qb_x, y1, qb_label, Style::default().fg(qb_fg).bg(qb_bg).add_modifier(Modifier::BOLD));
    } else {
        areas.volume_box = Rect::default();
        areas.quality_area = Rect::default();
        areas.volume_icon_area = Rect::default();
        areas.volume_bar_area = Rect::default();
        areas.playback_mode_area = Rect::default();
        areas.queue_btn_area = Rect::default();
    }
}

/// Breathable responsive layout:
/// - Wide terminals (`>= 100x24`): 3-panel view (list + synced lyrics + live visualizer strip),
///   plus sidebar when `>= 118` cols.
/// - Standard/compact terminals: clean uncluttered track list + slim visualizer strip,
///   with focused actions in crisp shortcut overlays (`/`, `q`, `l`, `y`, `?`).
fn draw_main_area(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &AppState,
    snap: &AudioSnapshot,
    total_w: u16,
    total_h: u16,
    areas: &mut LayoutAreas,
) {
    let tier = AppState::responsive_tier(total_w, total_h);
    let show_sidebar = tier == crate::app::ResponsiveTier::Wide;
    let show_lyrics = app.show_lyrics && tier != crate::app::ResponsiveTier::Narrow;
    areas.sidebar_auto_hidden = !show_sidebar;

    let vis_enabled = app.visualizer_mode != VisualizerMode::Off;
    let (_mid_h, vis_height) = if tier == crate::app::ResponsiveTier::Narrow {
        let vh = if vis_enabled { app.spectrum_height.min(5).min(area.height / 3) } else { 0 };
        (area.height.saturating_sub(vh), vh)
    } else {
        AppState::compute_vertical_heights(area.height, vis_enabled, app.spectrum_height)
    };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(crate::app::MIN_MIDDLE_HEIGHT.min(area.height.saturating_sub(vis_height))),
            Constraint::Length(vis_height),
        ])
        .split(area);

    let (sb_w, _main_w, lyr_w) = AppState::compute_layout_widths(
        total_w,
        show_sidebar,
        show_lyrics,
        app.sidebar_width,
        app.lyrics_width,
    );
    let top_cols = if show_sidebar && show_lyrics {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(sb_w),
                Constraint::Min(crate::app::MIN_MAIN_WIDTH),
                Constraint::Length(lyr_w),
            ])
            .split(rows[0])
    } else if show_lyrics {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Min(crate::app::MIN_MAIN_WIDTH),
                Constraint::Length(lyr_w),
            ])
            .split(rows[0])
    } else if show_sidebar {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(sb_w),
                Constraint::Min(crate::app::MIN_MAIN_WIDTH),
            ])
            .split(rows[0])
    } else {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(100)])
            .split(rows[0])
    };

    let mut col_idx = 0;
    if show_sidebar {
        areas.sidebar = top_cols[col_idx];
        draw_sidebar(frame, top_cols[col_idx], app, areas);
        col_idx += 1;
    }
    areas.main = top_cols[col_idx];
    draw_center_list(frame, top_cols[col_idx], app, areas);
    col_idx += 1;
    if show_lyrics {
        areas.lyrics = top_cols[col_idx];
        draw_lyrics_panel(frame, top_cols[col_idx], app, snap, areas);
    }

    areas.spectrum = rows[1];
    draw_visualizer(frame, rows[1], app, snap);
}

fn draw_sidebar(frame: &mut Frame<'_>, area: Rect, app: &AppState, areas: &mut LayoutAreas) {
    let theme = &app.theme;
    let entries = app.sidebar_entries();
    let vis_indices = app.visible_sidebar_indices();
    let sb_total = vis_indices.len();
    let sb_page = AppState::compact_page_label(app.selected_sidebar, sb_total, app.sidebar_visible_rows);
    let sb_sel = AppState::multi_mode_badge(app.sidebar_multi_mode, app.marked_sidebar.len());
    let filter_badge = if app.is_filter_applied_to(FocusedPane::Sidebar) {
        format!(" · 筛:{}", app.list_filter_query.trim())
    } else {
        String::new()
    };
    let title = format!("{} · {}{}{}", app.sidebar_mode.label(), sb_page, sb_sel, filter_badge);
    let inner = draw_corner_panel(frame, area, title, app.focused_pane == FocusedPane::Sidebar, theme);

    // Keep sidebar_tabs cleared so clicks route through top_nav_tabs cleanly
    areas.sidebar_tabs = [Rect::default(); 3];

    let inner_h = inner.height as usize;
    let inner_w = inner.width as usize;
    let sel = if sb_total == 0 { 0 } else { app.selected_sidebar.min(sb_total - 1) };
    let (exp_icon, col_icon, leaf_icon) = match app.icon_style {
        IconStyle::NerdFont => ("\u{f0140}", "\u{f0142}", "\u{f0386}"),
        IconStyle::Unicode => ("▾", "▸", "♪"),
    };

    // Determine whether an expanded parent group header should be pinned at row 0.
    let raw_off = AppState::keep_scroll_offset(app.sidebar_scroll_offset, sel, sb_total, inner_h);
    let sticky_candidate = if inner_h >= 2 {
        app.sidebar_sticky_header(&entries, &vis_indices, raw_off)
    } else {
        None
    };
    let (sticky_opt, list_area, off) = if let Some((hdr_idx, parent_grp)) = sticky_candidate {
        let list_h = inner_h.saturating_sub(1);
        let adj_off = AppState::keep_scroll_offset(app.sidebar_scroll_offset, sel, sb_total, list_h);
        if let Some((hdr_idx2, grp2)) = app.sidebar_sticky_header(&entries, &vis_indices, adj_off) {
            (
                Some((hdr_idx2, grp2)),
                Rect::new(inner.x, inner.y.saturating_add(1), inner.width, inner.height.saturating_sub(1)),
                adj_off,
            )
        } else {
            let _ = (hdr_idx, parent_grp);
            (None, inner, raw_off)
        }
    } else {
        (None, inner, raw_off)
    };
    areas.sidebar_sticky_header_idx = sticky_opt.map(|(idx, _)| idx);

    if let Some((hdr_idx, _parent_grp)) = sticky_opt {
        if let Some(SidebarEntry::GroupHeader { title, count, .. }) = vis_indices.get(hdr_idx).and_then(|&ri| entries.get(ri)) {
            let sticky_hovered = app.hovered_target == Some(HoverTarget::SidebarStickyHeader(hdr_idx));
            let sticky_bg = if sticky_hovered { theme.hover_bg } else { theme.surface_dim };
            let sticky_style = Style::default()
                .fg(theme.accent)
                .bg(sticky_bg)
                .add_modifier(Modifier::BOLD);
            let sticky_count_style = Style::default()
                .fg(theme.text_muted)
                .bg(sticky_bg);
            let prefix = "  ";
            let num_prefix = if app.show_nums_sidebar {
                AppState::format_row_number(hdr_idx + 1, sb_total.max(10))
            } else {
                String::new()
            };
            let label = format!("{} {}", exp_icon, title);
            let lead_w = prefix.width() + num_prefix.width();
            let avail_w = inner_w.saturating_sub(lead_w);
            let count_str = count.filter(|&n| n > 0).map(|n| n.to_string()).unwrap_or_default();
            let show_count = !count_str.is_empty() && avail_w > count_str.width() + 2;
            let name_avail_w = if show_count {
                avail_w.saturating_sub(count_str.width() + 1)
            } else {
                avail_w
            };
            let shown_label = truncate_to_width(&label, name_avail_w);
            let left_text = format!("{}{}{}", prefix, num_prefix, shown_label);
            let sticky_line = if show_count {
                let pad = avail_w.saturating_sub(shown_label.width() + count_str.width()).max(1);
                Line::from(vec![
                    Span::styled(left_text, sticky_style),
                    Span::styled(" ".repeat(pad), sticky_style),
                    Span::styled(count_str, sticky_count_style),
                ])
            } else {
                let pad = avail_w.saturating_sub(shown_label.width());
                Line::from(Span::styled(format!("{}{}", left_text, " ".repeat(pad)), sticky_style))
            };
            frame.render_widget(Paragraph::new(sticky_line), Rect::new(inner.x, inner.y, inner.width, 1));
        }
    }

    let items: Vec<ListItem<'_>> = vis_indices
        .iter()
        .enumerate()
        .filter_map(|(i, &real_idx)| entries.get(real_idx).map(|entry| (i, entry)))
        .map(|(i, entry)| {
            let selected = i == app.selected_sidebar;
            let hovered = app.hovered_target == Some(HoverTarget::SidebarRow(i));
            let prefix = if selected { "▸ " } else { "  " };
            let (tree_guide, label, base_color, count, is_group) = match entry {
                SidebarEntry::GroupHeader { title, expanded, count, .. } => {
                    let tri = if *expanded { exp_icon } else { col_icon };
                    (
                        "",
                        format!("{} {}", tri, title),
                        theme.accent,
                        (*count).filter(|&n| n > 0),
                        true,
                    )
                }
                SidebarEntry::LeafAction { title, .. } => (
                    "",
                    format!("{} {}", leaf_icon, title),
                    theme.text,
                    None,
                    true,
                ),
                SidebarEntry::ChildPlaylist { playlist: p, .. } => (
                    "│ ",
                    p.name.clone(),
                    theme.text,
                    p.track_count.filter(|&n| n > 0),
                    false,
                ),
                SidebarEntry::GroupHint { text, .. } => (
                    "│ ",
                    (*text).to_string(),
                    theme.text_muted,
                    None,
                    false,
                ),
                SidebarEntry::Bookmarked(p) => (
                    "",
                    p.name.clone(),
                    theme.accent,
                    p.track_count.filter(|&n| n > 0),
                    false,
                ),
                SidebarEntry::Local(p) => (
                    "",
                    p.name.clone(),
                    theme.accent_dim,
                    (!p.tracks.is_empty()).then_some(p.tracks.len()),
                    false,
                ),
            };
            let style = if selected {
                Style::default()
                    .fg(theme.sel_fg)
                    .bg(theme.sel_bg)
                    .add_modifier(Modifier::BOLD)
            } else if hovered {
                Style::default().fg(theme.text).bg(theme.hover_bg)
            } else if is_group {
                Style::default().fg(base_color).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(base_color)
            };
            let guide_style = if selected {
                Style::default().fg(theme.sel_fg).bg(theme.sel_bg)
            } else if hovered {
                Style::default().fg(theme.text_muted).bg(theme.hover_bg)
            } else {
                Style::default().fg(theme.text_muted)
            };
            let count_style = if selected {
                Style::default().fg(theme.sel_fg).bg(theme.sel_bg)
            } else if hovered {
                Style::default().fg(theme.text_muted).bg(theme.hover_bg)
            } else {
                Style::default().fg(theme.text_muted)
            };
            let chk = if !app.sidebar_multi_mode && app.marked_sidebar.is_empty() {
                ""
            } else if !entry.is_multi_selectable() {
                "    "
            } else if app.marked_sidebar.contains(&i) {
                "[✓] "
            } else {
                "[ ] "
            };
            let num_prefix = if app.show_nums_sidebar {
                AppState::format_row_number(i + 1, sb_total.max(10))
            } else {
                String::new()
            };
            let badge_opt: Option<Span<'_>> = match entry {
                SidebarEntry::ChildPlaylist { playlist: p, .. } => {
                    Some(provider_badge_span(p.provider, app.icon_style, theme))
                }
                SidebarEntry::Bookmarked(p) => {
                    Some(provider_badge_span(p.provider, app.icon_style, theme))
                }
                SidebarEntry::Local(p) => {
                    Some(custom_playlist_badge_span(&p.tracks, app.icon_style, theme))
                }
                _ => None,
            };
            let badge_w: usize = if badge_opt.is_some() { 2 } else { 0 };
            let lead_w = prefix.width() + chk.width() + num_prefix.width() + tree_guide.width() + badge_w;
            let avail_w = inner_w.saturating_sub(lead_w);
            let count_str = count.map(|n| n.to_string()).unwrap_or_default();
            let show_count = !count_str.is_empty() && avail_w > count_str.width() + 2;
            let name_avail_w = if show_count {
                avail_w.saturating_sub(count_str.width() + 1)
            } else {
                avail_w
            };
            let shown_label = if selected && app.focused_pane == FocusedPane::Sidebar {
                marquee_slice(&label, name_avail_w, app.marquee_offset_cols())
            } else {
                truncate_to_width(&label, name_avail_w)
            };
            let head_text = format!("{}{}{}", prefix, chk, num_prefix);
            let mut spans = vec![Span::styled(head_text, style)];
            if !tree_guide.is_empty() {
                spans.push(Span::styled(tree_guide, guide_style));
            }
            if let Some(b) = badge_opt {
                let b_style = if selected {
                    let prov_for_sel = match entry {
                        SidebarEntry::ChildPlaylist { playlist: p, .. } => Some(p.provider),
                        SidebarEntry::Bookmarked(p) => Some(p.provider),
                        SidebarEntry::Local(p) => {
                            let mut first = None;
                            let mut mixed = false;
                            for t in &p.tracks {
                                match first {
                                    None => first = Some(t.provider),
                                    Some(pr) if pr != t.provider => { mixed = true; break; }
                                    Some(_) => {}
                                }
                            }
                            if mixed { None } else { first }
                        }
                        _ => None,
                    };
                    let base = b.style.bg(theme.sel_bg);
                    match prov_for_sel {
                        Some(pr) => badge_fg_on_selected(pr, base),
                        None => base.fg(theme.sel_fg),
                    }
                } else if hovered {
                    b.style.bg(theme.hover_bg)
                } else {
                    b.style
                };
                spans.push(Span::styled(b.content.into_owned(), b_style));
            }
            spans.push(Span::styled(shown_label.clone(), style));
            if show_count {
                let pad = avail_w.saturating_sub(shown_label.width() + count_str.width()).max(1);
                spans.push(Span::styled(" ".repeat(pad), style));
                spans.push(Span::styled(count_str, count_style));
            } else {
                let pad = avail_w.saturating_sub(shown_label.width());
                spans.push(Span::styled(" ".repeat(pad), style));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    areas.sidebar_offset = off;
    let mut state = ListState::default().with_offset(off);
    if sb_total > 0 {
        state.select(Some(sel));
    }
    frame.render_stateful_widget(List::new(items), list_area, &mut state);
    areas.sidebar_offset = state.offset();
}

fn draw_center_list(frame: &mut Frame<'_>, area: Rect, app: &AppState, areas: &mut LayoutAreas) {
    let theme = &app.theme;
    if app.showing_albums {
        let vis_albums = app.visible_main_album_indices();
        let filter_badge = if app.is_filter_applied_to(FocusedPane::Main) {
            format!(" · 筛选:{}", app.list_filter_query.trim())
        } else {
            String::new()
        };
        let title = format!("{} ({} 张专辑{} · Esc 返回)", app.main_title, vis_albums.len(), filter_badge);
        let inner = draw_corner_panel(frame, area, title, true, theme);
        let items: Vec<ListItem<'_>> = vis_albums
            .iter()
            .enumerate()
            .filter_map(|(i, &real_idx)| app.drill_albums.get(real_idx).map(|a| (i, a)))
            .map(|(i, a)| {
                let selected = i == app.selected_album;
                let hovered = app.hovered_target == Some(HoverTarget::MainRow(i));
                let marker = if selected { "▸" } else { " " };
                let style = if selected {
                    Style::default().fg(theme.sel_fg).bg(theme.sel_bg).add_modifier(Modifier::BOLD)
                } else if hovered {
                    Style::default().fg(theme.text).bg(theme.hover_bg)
                } else {
                    Style::default().fg(theme.text)
                };
                ListItem::new(format!(
                    "{} [{}] {} — {}",
                    marker,
                    a.provider.short_name(),
                    a.name,
                    a.artist
                ))
                .style(style)
            })
            .collect();
        let mut state = ListState::default();
        if !vis_albums.is_empty() {
            state.select(Some(app.selected_album.min(vis_albums.len() - 1)));
        }
        frame.render_stateful_widget(List::new(items), inner, &mut state);
        return;
    }

    if app.main_tracks.is_empty() {
        let title = format!("{} (0)", app.main_title);
        let inner = draw_corner_panel(frame, area, title, app.focused_pane == FocusedPane::Main, theme);
        let hint = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled(
                "按下 Ctrl+f 开始搜索歌曲、歌手、专辑或歌单",
                Style::default().fg(theme.accent),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "按 L 扫码登录  ·  按 Q 切换音质  ·  按 ? 查看全部快捷键",
                Style::default().fg(theme.text_muted),
            )),
        ])
        .alignment(Alignment::Center);
        frame.render_widget(hint, inner);
        return;
    }

    let vis_tracks = app.visible_main_track_indices();
    let vis_total = vis_tracks.len();
    let page = AppState::page_label(app.selected_track, vis_total, app.main_visible_rows);
    let sel_badge = AppState::multi_mode_badge(app.main_multi_mode, app.marked_tracks.len());
    let filter_badge = if app.is_filter_applied_to(FocusedPane::Main) {
        format!(" · 筛选:{}", app.list_filter_query.trim())
    } else {
        String::new()
    };
    let title = format!("{} · {}{}{}", app.main_title, page, sel_badge, filter_badge);
    let inner = draw_corner_panel(frame, area, title, app.focused_pane == FocusedPane::Main, theme);
    if inner.height == 0 || inner.width < 12 {
        return;
    }

    // Strictly budgeted pigma-inspired column layout:
    // marker(2) + chk(0|4) + #(0|num_col_w) + src(0|5 mixed-only) + 歌曲(flex) + gap(2) + 歌手(capped) + gap(2) + 时长(fixed 5)
    let is_mixed = app.main_tracks_is_mixed();
    let num_col_w = if app.show_nums_main {
        AppState::format_row_number(vis_total.max(1), vis_total.max(1)).width()
    } else {
        0
    };
    let dur_col_w = 5usize; // exact width of "04:37" — NEVER truncated!
    let chk_col_w = if !app.main_multi_mode && app.marked_tracks.is_empty() { 0 } else { 4 };
    let _ = is_mixed;
    let src_col_w = 2; // Fixed 2-cell slot (1-col icon + 1 space gap) before every song title
    let fixed_w = 2 + chk_col_w + num_col_w + src_col_w + 2 + 2 + dur_col_w;
    let remaining = (inner.width as usize).saturating_sub(fixed_w);
    let artist_col_w = if remaining >= 20 {
        (remaining * 36 / 100).clamp(10, 36).min(remaining.saturating_sub(10))
    } else {
        remaining.saturating_sub(8)
    };
    let title_col_w = remaining.saturating_sub(artist_col_w);

    let header_rect = Rect::new(inner.x, inner.y, inner.width, 1);
    let num_hdr = if app.show_nums_main {
        format!("{:<width$}", "#", width = num_col_w)
    } else {
        String::new()
    };
    let t_h_pad = title_col_w.saturating_sub("歌曲".width());
    let a_h_pad = artist_col_w.saturating_sub("歌手".width());
    let d_h_pad = dur_col_w.saturating_sub("时长".width());
    let hdr_str = format!(
        "  {}{}{}歌曲{}  歌手{}  {}时长",
        " ".repeat(chk_col_w),
        num_hdr,
        " ".repeat(src_col_w),
        " ".repeat(t_h_pad),
        " ".repeat(a_h_pad),
        " ".repeat(d_h_pad),
    );
    frame.render_widget(
        Paragraph::new(hdr_str).style(Style::default().fg(theme.text_muted)),
        header_rect,
    );

    let list_area = Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        inner.width,
        inner.height.saturating_sub(1),
    );
    let inner_h = list_area.height as usize;
    let sel = if vis_total == 0 { 0 } else { app.selected_track.min(vis_total - 1) };
    let off = AppState::keep_scroll_offset(app.main_scroll_offset, sel, vis_total, inner_h);

    let items: Vec<ListItem<'_>> = vis_tracks
        .iter()
        .enumerate()
        .filter_map(|(i, &real_idx)| app.main_tracks.get(real_idx).map(|t| (i, t)))
        .map(|(i, t)| {
            let selected = i == app.selected_track;
            let hovered = app.hovered_target == Some(HoverTarget::MainRow(i));
            let marker = if selected { "▸" } else if hovered { "·" } else { " " };
            let chk = if !app.main_multi_mode && app.marked_tracks.is_empty() {
                ""
            } else if app.marked_tracks.contains(&i) {
                "[✓] "
            } else {
                "[ ] "
            };
            let is_playing = app
                .now_playing
                .as_ref()
                .is_some_and(|np| np.provider == t.provider && np.id == t.id);
            let style = if selected {
                Style::default()
                    .fg(theme.sel_fg)
                    .bg(theme.sel_bg)
                    .add_modifier(Modifier::BOLD)
            } else if hovered {
                Style::default().fg(theme.text).bg(theme.hover_bg)
            } else if is_playing {
                Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text)
            };
            let num_prefix = if app.show_nums_main {
                AppState::format_row_number(i + 1, vis_total)
            } else {
                String::new()
            };
            let play_icon = if is_playing { "♪ " } else { "" };
            let t_raw = format!("{}{}", play_icon, t.title);
            let shown_title = if selected && app.focused_pane == FocusedPane::Main {
                marquee_slice(&t_raw, title_col_w, app.marquee_offset_cols())
            } else {
                truncate_to_width(&t_raw, title_col_w)
            };
            let t_pad = title_col_w.saturating_sub(shown_title.width());
            let artist_raw = t.artist_display();
            let shown_artist = if selected && app.focused_pane == FocusedPane::Main {
                marquee_slice(&artist_raw, artist_col_w, app.marquee_offset_cols())
            } else {
                truncate_to_width(&artist_raw, artist_col_w)
            };
            let a_pad = artist_col_w.saturating_sub(shown_artist.width());
            let dur_str = t.duration_display();
            let prefix_str = format!("{} {}{}", marker, chk, num_prefix);
            let badge = provider_badge_span(t.provider, app.icon_style, theme);
            let badge_style = if selected && app.focused_pane == FocusedPane::Main {
                badge_fg_on_selected(t.provider, badge.style.bg(theme.sel_bg))
            } else if hovered {
                badge.style.bg(theme.hover_bg)
            } else {
                badge.style
            };
            let badge_text = (badge.content.into_owned(), badge_style);
            let tail_str = format!(
                "{}{}  {}{}  {:>5}",
                shown_title,
                " ".repeat(t_pad),
                shown_artist,
                " ".repeat(a_pad),
                dur_str
            );
            ListItem::new(Line::from(vec![
                Span::styled(prefix_str, style),
                Span::styled(badge_text.0, badge_text.1),
                Span::styled(tail_str, style),
            ])).style(style)
        })
        .collect();

    areas.main_offset = off;
    let mut state = ListState::default().with_offset(off);
    if vis_total > 0 {
        state.select(Some(sel));
    }
    frame.render_stateful_widget(List::new(items), list_area, &mut state);
    areas.main_offset = state.offset();
}

fn braille_bit(sub_x: usize, sub_y_from_top: usize) -> u8 {
    match (sub_x, sub_y_from_top) {
        (0, 0) => 0x01,
        (0, 1) => 0x02,
        (0, 2) => 0x04,
        (0, 3) => 0x40,
        (1, 0) => 0x08,
        (1, 1) => 0x10,
        (1, 2) => 0x20,
        (1, 3) => 0x80,
        _ => 0,
    }
}

fn draw_visualizer(frame: &mut Frame<'_>, area: Rect, app: &AppState, snap: &AudioSnapshot) {
    if area.height == 0 || app.visualizer_mode == VisualizerMode::Off {
        return;
    }
    let focused = app.focused_pane == FocusedPane::Spectrum;
    let theme = &app.theme;
    match app.visualizer_mode {
        VisualizerMode::Bars => draw_gradient_bars(frame, area, snap, focused, theme),
        VisualizerMode::Oscilloscope => draw_oscilloscope(frame, area, snap, focused, theme),
        VisualizerMode::Circle => draw_circle_spectrum(frame, area, snap, focused, theme),
        VisualizerMode::Particles => {
            draw_particles_spectrum(frame, area, snap, app.marquee_raw_tick, focused, theme)
        }
        VisualizerMode::Mirror => draw_mirror_bars(frame, area, snap, focused, theme),
        VisualizerMode::Led => draw_led_bars(frame, area, snap, focused, theme),
        VisualizerMode::Off => {}
    }
}

/// Map normalized fill fraction in `[0.0, 1.0]` to 8-level vertical fractional block (`▁`..=`█`).
fn fractional_block_str(frac: f32) -> &'static str {
    const BLOCKS: [&str; 8] = ["▁ ", "▂ ", "▃ ", "▄ ", "▅ ", "▆ ", "▇ ", "█ "];
    let idx = ((frac.clamp(0.0, 1.0) * 8.0).floor() as usize).min(7);
    BLOCKS[idx]
}

fn fractional_block_char(frac: f32) -> &'static str {
    match (frac.clamp(0.0, 1.0) * 8.0).round() as usize {
        0 => " ",
        1 => "▁",
        2 => "▂",
        3 => "▃",
        4 => "▄",
        5 => "▅",
        6 => "▆",
        7 => "▇",
        _ => "█",
    }
}

/// Smoothly resample FFT bands via linear interpolation.
fn resample_bars(src: &[f32], target: usize) -> Vec<f32> {
    if src.is_empty() || target == 0 {
        return vec![0.0; target];
    }
    if src.len() == 1 || target == 1 {
        return vec![src[0].clamp(0.0, 1.0); target];
    }
    let last = (src.len() - 1) as f32;
    let denom = (target - 1) as f32;
    (0..target)
        .map(|i| {
            let pos = (i as f32 / denom) * last;
            let lo = pos.floor() as usize;
            let hi = (lo + 1).min(src.len() - 1);
            let t = pos - lo as f32;
            (src[lo] * (1.0 - t) + src[hi] * t).clamp(0.0, 1.0)
        })
        .collect()
}

fn resample_signed(src: &[f32], target: usize) -> Vec<f32> {
    if src.is_empty() || target == 0 {
        return vec![0.0; target];
    }
    if src.len() == 1 || target == 1 {
        return vec![src[0].clamp(-1.0, 1.0); target];
    }
    let last = (src.len() - 1) as f32;
    let denom = (target - 1) as f32;
    (0..target)
        .map(|i| {
            let pos = (i as f32 / denom) * last;
            let lo = pos.floor() as usize;
            let hi = (lo + 1).min(src.len() - 1);
            let t = pos - lo as f32;
            (src[lo] * (1.0 - t) + src[hi] * t).clamp(-1.0, 1.0)
        })
        .collect()
}

/// 1. Bars: 8-level vertical fractional blocks with smooth continuous theme RGB gradient.
fn draw_gradient_bars(
    frame: &mut Frame<'_>,
    area: Rect,
    snap: &AudioSnapshot,
    focused: bool,
    theme: &Theme,
) {
    let inner = draw_corner_panel(frame, area, "", focused, theme);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let num_bars = (inner.width / 2).max(1) as usize;
    let vals = resample_bars(&snap.spectrum, num_bars);
    let h = inner.height as usize;

    let mut lines: Vec<Line<'_>> = Vec::with_capacity(h);
    for row in 0..h {
        let row_from_bottom = h - 1 - row;
        let level_lo = row_from_bottom as f32 / h as f32;
        let level_hi = (row_from_bottom + 1) as f32 / h as f32;
        let row_t = if h <= 1 {
            1.0
        } else {
            row_from_bottom as f32 / (h - 1) as f32
        };
        let row_color = theme.spectrum_gradient(row_t);
        let mut spans: Vec<Span<'_>> = Vec::with_capacity(num_bars);
        for &v in &vals {
            if v >= level_hi {
                spans.push(Span::styled("█ ", Style::default().fg(row_color)));
            } else if v > level_lo {
                let frac = ((v - level_lo) / (level_hi - level_lo)).clamp(0.0, 1.0);
                spans.push(Span::styled(
                    fractional_block_str(frac),
                    Style::default().fg(row_color),
                ));
            } else {
                spans.push(Span::raw("  "));
            }
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

/// 2. Oscilloscope: 2×4 Unicode Braille continuous waveform curve from real live PCM samples.
fn draw_oscilloscope(
    frame: &mut Frame<'_>,
    area: Rect,
    snap: &AudioSnapshot,
    focused: bool,
    theme: &Theme,
) {
    let inner = draw_corner_panel(frame, area, "", focused, theme);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let cw = inner.width as usize;
    let ch = inner.height as usize;
    let pw = cw * 2;
    let ph = ch * 4;
    let wave = resample_signed(&snap.waveform, pw);

    let mut bits = vec![0u8; cw * ch];
    let mid_y = (ph.saturating_sub(1)) as f32 * 0.5;
    let amp = (ph as f32 * 0.44).max(1.0);

    let mut prev_y: Option<usize> = None;
    for px in 0..pw {
        let y = (mid_y - wave[px] * amp).round().clamp(0.0, (ph - 1) as f32) as usize;
        let y0 = prev_y.unwrap_or(y).min(y);
        let y1 = prev_y.unwrap_or(y).max(y);
        for py in y0..=y1 {
            let cx = px / 2;
            let cy = py / 4;
            if cx < cw && cy < ch {
                bits[cy * cw + cx] |= braille_bit(px % 2, py % 4);
            }
        }
        prev_y = Some(y);
    }

    let mut lines: Vec<Line<'_>> = Vec::with_capacity(ch);
    for cy in 0..ch {
        let dist = if ch <= 1 {
            0.0
        } else {
            ((cy as f32 / (ch - 1) as f32) - 0.5).abs() * 2.0
        };
        let color = theme.spectrum_gradient(1.0 - dist * 0.55);
        let mut s = String::with_capacity(cw * 3);
        for cx in 0..cw {
            let b = bits[cy * cw + cx];
            s.push(char::from_u32(0x2800 + b as u32).unwrap_or(' '));
        }
        lines.push(Line::from(Span::styled(s, Style::default().fg(color))));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

/// 3. Circle: 2×4 Unicode Braille radial spectrum ring pulsing inner radius with bass energy.
fn draw_circle_spectrum(
    frame: &mut Frame<'_>,
    area: Rect,
    snap: &AudioSnapshot,
    focused: bool,
    theme: &Theme,
) {
    let inner = draw_corner_panel(frame, area, "", focused, theme);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let cw = inner.width as usize;
    let ch = inner.height as usize;
    let pw = cw * 2;
    let ph = ch * 4;
    let mut bits = vec![0u8; cw * ch];

    let cx_px = pw as f32 * 0.5;
    let cy_px = ph as f32 * 0.5;
    let max_r = (cx_px.min(cy_px) - 1.0).max(2.0);
    let bass = if snap.spectrum.is_empty() {
        0.0
    } else {
        let n = snap.spectrum.len().min(4);
        snap.spectrum[..n].iter().sum::<f32>() / n as f32
    };
    let base_r = max_r * (0.34 + bass * 0.14);
    let ray_count = (pw.max(48)).min(160);
    let vals = resample_bars(&snap.spectrum, ray_count);

    for (i, &val) in vals.iter().enumerate() {
        let angle = (i as f32 / ray_count as f32) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
        let outer_r = (base_r + val * (max_r - base_r)).min(max_r);
        let steps = ((outer_r - base_r).ceil() as usize).max(1);
        for s in 0..=steps {
            let r = base_r + (outer_r - base_r) * (s as f32 / steps as f32);
            let px = (cx_px + r * angle.cos()).round() as isize;
            let py = (cy_px + r * angle.sin()).round() as isize;
            if px >= 0 && px < pw as isize && py >= 0 && py < ph as isize {
                let ux = px as usize;
                let uy = py as usize;
                bits[(uy / 4) * cw + (ux / 2)] |= braille_bit(ux % 2, uy % 4);
            }
        }
    }

    let ccx = cw as f32 * 0.5;
    let ccy = ch as f32 * 0.5;
    let max_cd = (ccx * ccx + ccy * ccy).sqrt().max(1.0);
    let mut lines: Vec<Line<'_>> = Vec::with_capacity(ch);
    for cy in 0..ch {
        let mut spans: Vec<Span<'_>> = Vec::with_capacity(cw);
        for cx in 0..cw {
            let b = bits[cy * cw + cx];
            let dx = cx as f32 - ccx;
            let dy = (cy as f32 - ccy) * 1.6;
            let norm = ((dx * dx + dy * dy).sqrt() / max_cd).clamp(0.0, 1.0);
            let glyph = char::from_u32(0x2800 + b as u32).unwrap_or(' ');
            spans.push(Span::styled(
                glyph.to_string(),
                Style::default().fg(theme.radial_gradient(norm)),
            ));
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

/// 4. Particles: 2×4 Unicode Braille smooth rolling hill contour + rising peak particles.
fn draw_particles_spectrum(
    frame: &mut Frame<'_>,
    area: Rect,
    snap: &AudioSnapshot,
    tick: u64,
    focused: bool,
    theme: &Theme,
) {
    let inner = draw_corner_panel(frame, area, "", focused, theme);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let cw = inner.width as usize;
    let ch = inner.height as usize;
    let pw = cw * 2;
    let ph = ch * 4;
    let vals = resample_bars(&snap.spectrum, pw);
    let mut bits = vec![0u8; cw * ch];

    for px in 0..pw {
        let hill_h = (vals[px] * ph as f32 * 0.72).round() as usize;
        let top_y = ph.saturating_sub(hill_h);
        for py in top_y..ph {
            bits[(py / 4) * cw + (px / 2)] |= braille_bit(px % 2, py % 4);
        }
    }

    let stride = 3usize;
    for px in (1..pw).step_by(stride) {
        let v = vals[px];
        if v < 0.14 {
            continue;
        }
        let hill_h = (v * ph as f32 * 0.72).round() as usize;
        let peak_y = ph.saturating_sub(hill_h);
        let drift = ((tick as usize * 2 + px * 7) % (ph.max(4) + 1)) as f32;
        let lift = (drift / ph.max(1) as f32) * (ph as f32 * 0.45 * v);
        let py = (peak_y as f32 - 1.0 - lift).round() as isize;
        if py >= 0 && py < ph as isize {
            let uy = py as usize;
            bits[(uy / 4) * cw + (px / 2)] |= braille_bit(px % 2, uy % 4);
        }
    }

    let mut lines: Vec<Line<'_>> = Vec::with_capacity(ch);
    for cy in 0..ch {
        let t = if ch <= 1 {
            0.0
        } else {
            cy as f32 / (ch - 1) as f32
        };
        let color = theme.radial_gradient(t);
        let mut s = String::with_capacity(cw * 3);
        for cx in 0..cw {
            let b = bits[cy * cw + cx];
            s.push(char::from_u32(0x2800 + b as u32).unwrap_or(' '));
        }
        lines.push(Line::from(Span::styled(s, Style::default().fg(color))));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

/// 5. Mirror: horizontal center-axis symmetric bars with 8-level fractional blocks and RGB gradient.
fn draw_mirror_bars(
    frame: &mut Frame<'_>,
    area: Rect,
    snap: &AudioSnapshot,
    focused: bool,
    theme: &Theme,
) {
    let inner = draw_corner_panel(frame, area, "", focused, theme);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let num_bars = (inner.width / 2).max(1) as usize;
    let vals = resample_bars(&snap.spectrum, num_bars);
    let h = inner.height as usize;
    let half = (h as f32 * 0.5).max(1.0);

    let mut lines: Vec<Line<'_>> = Vec::with_capacity(h);
    for row in 0..h {
        let dist = ((row as f32 + 0.5) - half).abs();
        let row_lo = (dist - 0.5).max(0.0) / half;
        let row_hi = (dist + 0.5).min(half) / half;
        let grad_t = (dist / half).clamp(0.0, 1.0);
        let color = theme.spectrum_gradient(1.0 - grad_t * 0.65);
        let is_upper = (row as f32 + 0.5) < half;

        let mut spans: Vec<Span<'_>> = Vec::with_capacity(num_bars);
        for &v in &vals {
            if v >= row_hi {
                spans.push(Span::styled("█ ", Style::default().fg(color)));
            } else if v > row_lo {
                let frac = ((v - row_lo) / (row_hi - row_lo).max(1e-4)).clamp(0.0, 1.0);
                let ch = if is_upper {
                    fractional_block_char(frac)
                } else if frac > 0.55 {
                    "█"
                } else {
                    "▀"
                };
                spans.push(Span::styled(format!("{} ", ch), Style::default().fg(color)));
            } else if dist <= 0.55 {
                spans.push(Span::styled("─ ", Style::default().fg(theme.border_dim)));
            } else {
                spans.push(Span::raw("  "));
            }
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

/// 6. Led: crisp segmented LED bars using continuous theme RGB gradient.
fn draw_led_bars(
    frame: &mut Frame<'_>,
    area: Rect,
    snap: &AudioSnapshot,
    focused: bool,
    theme: &Theme,
) {
    let inner = draw_corner_panel(frame, area, "", focused, theme);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let num_bars = (inner.width / 2).max(1) as usize;
    let vals = resample_bars(&snap.spectrum, num_bars);
    let h = inner.height as usize;

    let mut lines: Vec<Line<'_>> = Vec::with_capacity(h);
    for row in 0..h {
        let level = (h - row) as f32 / h as f32;
        let t = if h <= 1 {
            1.0
        } else {
            (h - 1 - row) as f32 / (h - 1) as f32
        };
        let color = theme.spectrum_gradient(t);
        let mut spans: Vec<Span<'_>> = Vec::with_capacity(num_bars);
        for &v in &vals {
            if v >= level - (0.5 / h as f32) {
                spans.push(Span::styled("■ ", Style::default().fg(color)));
            } else {
                spans.push(Span::styled("· ", Style::default().fg(theme.border_dim)));
            }
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_lyrics_panel(frame: &mut Frame<'_>, area: Rect, app: &AppState, snap: &AudioSnapshot, areas: &mut LayoutAreas) {
    let theme = &app.theme;
    let inner = draw_corner_panel(frame, area, "", app.focused_pane == FocusedPane::Lyrics, theme);
    if app.lyrics.is_empty() {
        let empty = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled("暂无歌词", Style::default().fg(theme.text_muted))),
        ])
        .alignment(Alignment::Center);
        frame.render_widget(empty, inner);
        return;
    }

    let active_idx = app.active_lyric_idx(snap.position_ms).unwrap_or(0);
    let visible_height = inner.height as usize;
    let half = visible_height / 2;
    let start = active_idx.saturating_sub(half);
    let end = (start + visible_height).min(app.lyrics.len());

    let inner_w = inner.width.max(1) as usize;
    let mut row_cursor = 0usize;
    let lines: Vec<Line<'_>> = app.lyrics[start..end]
        .iter()
        .enumerate()
        .map(|(offset, l)| {
            let idx = start + offset;
            let text_str = if idx == active_idx {
                format!("♪ {}", l.text)
            } else {
                l.text.clone()
            };
            let w = text_str.width();
            let wrapped_rows = if w == 0 { 1 } else { (w + inner_w - 1) / inner_w };
            let hovered = (row_cursor..row_cursor + wrapped_rows)
                .any(|r| app.hovered_target == Some(HoverTarget::LyricRow(r)));
            for _ in 0..wrapped_rows {
                if row_cursor < areas.lyric_row_targets.len() {
                    areas.lyric_row_targets[row_cursor] = if l.text.trim().is_empty() {
                        None
                    } else {
                        Some(l.timestamp_ms)
                    };
                    row_cursor += 1;
                }
            }
            if idx == active_idx {
                Line::from(Span::styled(
                    text_str,
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ))
            } else if hovered {
                Line::from(Span::styled(
                    text_str,
                    Style::default().fg(theme.text).bg(theme.hover_bg),
                ))
            } else {
                Line::from(Span::styled(text_str, Style::default().fg(theme.text_muted)))
            }
        })
        .collect();

    let para = Paragraph::new(lines)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true });
    frame.render_widget(para, inner);
}

fn draw_search_overlay(frame: &mut Frame<'_>, app: &AppState, areas: &mut LayoutAreas) {
    let area = centered_rect(78, 78, frame.area());
    let theme = &app.theme;
    areas.search_modal = area;
    let inner = draw_modern_modal(
        frame,
        area,
        &format!("搜索 {}", app.search_mode_label()),
        "",
        theme,
    );

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(1),
        ])
        .split(inner);

    let top_row = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(56), Constraint::Percentage(44)])
        .split(chunks[0]);

    let kind_titles: Vec<&str> = SearchKind::ALL.iter().map(|k| k.label()).collect();
    let kind_idx = SearchKind::ALL
        .iter()
        .position(|&k| k == app.search_kind)
        .unwrap_or(0);
    let kind_tabs = Tabs::new(kind_titles)
        .block(rounded_block(" 类型 [←/→ 或 1-4] ", false))
        .select(kind_idx)
        .highlight_style(
            Style::default()
                .fg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        );
    frame.render_widget(kind_tabs, top_row[0]);

    let prov_inner_w = top_row[1].width.saturating_sub(2) as usize;
    let (_, _, prov_line) = format_centered_source_line(prov_inner_w, app.provider_filter);
    let prov_box = Paragraph::new(prov_line)
        .block(rounded_block(" 音源 [Ctrl+s] ", false));
    areas.search_source_box = top_row[1];
    frame.render_widget(prov_box, top_row[1]);

    let input_focused = app.search_focus == SearchFocus::Input || app.search_query_dirty;
    let input_title = if app.search_query_dirty {
        " 关键词* [输入中] [Enter 重新搜索 · Tab/↓ 浏览 · Ctrl+s 换源] "
    } else if input_focused {
        " 关键词 [输入中] [Enter 搜索 · Tab/↓ 浏览 · Ctrl+s 换源] "
    } else {
        " 关键词 [浏览中] [Tab 切输入框 · Ctrl+s 换源 · Enter 播放/打开] "
    };
    areas.search_input = chunks[1];
    areas.search_results = chunks[2];
    let input = Paragraph::new(app.search_input.as_str())
        .block(rounded_block(input_title, input_focused));
    frame.render_widget(input, chunks[1]);

    let search_max_num = app
        .search_total
        .unwrap_or(app.search_page.offset + app.search_results.len())
        .max(1);
    let items: Vec<ListItem<'_>> = app
        .search_results
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let selected = i == app.selected_search;
            let hovered = app.hovered_target == Some(HoverTarget::ModalRow(i));
            let marker = if selected { "▸" } else if hovered { "·" } else { " " };
            let chk = if !app.search_multi_mode && app.marked_search.is_empty() {
                ""
            } else if app.marked_search.contains(&i) {
                "[✓] "
            } else {
                "[ ] "
            };
            let num_prefix = if app.show_nums_search {
                AppState::format_row_number(app.search_page.offset + i + 1, search_max_num)
            } else {
                String::new()
            };
            let style = if selected {
                Style::default()
                    .fg(theme.sel_fg)
                    .bg(theme.sel_bg)
                    .add_modifier(Modifier::BOLD)
            } else if hovered {
                Style::default().fg(theme.text).bg(theme.hover_bg)
            } else {
                Style::default().fg(theme.text).bg(theme.surface_dim)
            };
            let (prov, prefix_str, body_str) = match item {
                SearchItem::Track(t) => (
                    t.provider,
                    format!("{} {}{}", marker, chk, num_prefix),
                    format!("{} — {} ({})", t.title, t.artist_display(), t.duration_display()),
                ),
                SearchItem::Artist(a) => (
                    a.provider,
                    format!("{} {}{}", marker, chk, num_prefix),
                    format!("歌手: {}  (Enter 查看专辑)", a.name),
                ),
                SearchItem::Album(a) => (
                    a.provider,
                    format!("{} {}{}", marker, chk, num_prefix),
                    format!("专辑: {} — {}  (Enter 查看曲目)", a.name, a.artist),
                ),
                SearchItem::Playlist(p) => {
                    let count_str = p
                        .track_count
                        .map(|n| format!(" · {}首", n))
                        .unwrap_or_default();
                    (
                        p.provider,
                        format!("{} {}{}", marker, chk, num_prefix),
                        format!("歌单: {}{}", p.name, count_str),
                    )
                }
            };
            let badge = provider_badge_span(prov, app.icon_style, theme);
            let badge_style = if selected {
                badge_fg_on_selected(prov, badge.style.bg(theme.sel_bg))
            } else if hovered {
                badge.style.bg(theme.hover_bg)
            } else {
                badge.style.bg(theme.surface_dim)
            };
            let badge_str = badge.content.into_owned();
            ListItem::new(Line::from(vec![
                Span::styled(prefix_str, style),
                Span::styled(badge_str, badge_style),
                Span::styled(body_str, style),
            ])).style(style)
        })
        .collect();

    let results_title = if app.search_loading {
        " 结果 (加载中...) "
    } else {
        " 结果 "
    };
    let results_focused = app.search_focus == SearchFocus::Results && !app.search_query_dirty;
    let inner_h = chunks[2].height.saturating_sub(2) as usize;
    let sel = if app.search_results.is_empty() { 0 } else { app.selected_search.min(app.search_results.len() - 1) };
    let off = AppState::keep_scroll_offset(app.search_scroll_offset, sel, app.search_results.len(), inner_h);
    areas.search_offset = off;
    let mut s_state = ListState::default().with_offset(off);
    if !app.search_results.is_empty() {
        s_state.select(Some(sel));
    }
    let res_inner = draw_corner_panel(frame, chunks[2], results_title.trim(), results_focused, theme);
    frame.render_stateful_widget(List::new(items), res_inner, &mut s_state);
    areas.search_offset = s_state.offset();

    let footer = Paragraph::new(format!(
        "{}{}  │  [/] 翻页 · m 多选 · M 全选 · * 收藏 · a 加歌单",
        app.search_page_summary(),
        AppState::multi_mode_badge(app.search_multi_mode, app.marked_search.len())
    ))
    .alignment(Alignment::Center)
    .style(Style::default().fg(theme.text_muted));
    frame.render_widget(footer, chunks[3]);
}

fn draw_source_modal(frame: &mut Frame<'_>, app: &AppState, areas: &mut LayoutAreas) {
    let w = 44u16.min(frame.area().width.saturating_sub(4));
    let h = 9u16.min(frame.area().height.saturating_sub(4));
    let x = frame.area().x + frame.area().width.saturating_sub(w) / 2;
    let y = frame.area().y + frame.area().height.saturating_sub(h) / 2;
    let area = Rect::new(x, y, w, h);
    areas.source_modal = area;

    let theme = &app.theme;
    let inner = draw_modern_modal(frame, area, "选择音源", "↑/↓ 选择 · 点击直切 · Esc 关闭", theme);
    let buf = frame.buffer_mut();
    for (idx, &prov) in TOP_PROVIDERS.iter().enumerate() {
        let row_y = inner.y.saturating_add(1 + idx as u16);
        if row_y >= inner.y + inner.height {
            break;
        }
        let row_rect = Rect::new(inner.x, row_y, inner.width, 1);
        if idx < areas.source_modal_rows.len() {
            areas.source_modal_rows[idx] = row_rect;
        }
        let active = prov == app.provider_filter;
        let selected = idx == app.source_cursor;
        let hovered = app.hovered_target == Some(HoverTarget::ModalRow(idx));
        let (label, desc) = match prov {
            ProviderFilter::KugouLite => ("酷狗概念版", "Kugou Lite"),
            ProviderFilter::Netease => ("网易云音乐", "NetEase Cloud"),
            ProviderFilter::Local => ("本地音乐", "Local Files"),
            ProviderFilter::All => ("全部音源", "All"),
        };
        let dot = if active { "●" } else { "○" };
        let badge = provider_badge_span(prov.active_provider(), app.icon_style, theme);
        let prefix = format!(" {} ", dot);
        let tail = format!("{}   {}", label, desc);
        let style = if selected {
            Style::default().fg(theme.sel_fg).bg(theme.sel_bg).add_modifier(Modifier::BOLD)
        } else if hovered {
            Style::default().fg(theme.text).bg(theme.hover_bg)
        } else if active {
            Style::default().fg(theme.accent).bg(theme.surface_dim).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.text).bg(theme.surface_dim)
        };
        let b_style = if selected {
            badge_fg_on_selected(prov.active_provider(), badge.style.bg(theme.sel_bg))
        } else if hovered {
            badge.style.bg(theme.hover_bg)
        } else {
            badge.style.bg(theme.surface_dim)
        };
        let total_w = prefix.width() + 2 + tail.width();
        let pad = (inner.width as usize).saturating_sub(total_w);
        let mut cx = inner.x;
        buf.set_string(cx, row_y, &prefix, style);
        cx = cx.saturating_add(prefix.width() as u16);
        buf.set_string(cx, row_y, badge.content.as_ref(), b_style);
        cx = cx.saturating_add(2);
        let rem = (inner.x + inner.width).saturating_sub(cx) as usize;
        buf.set_stringn(cx, row_y, format!("{}{}", tail, " ".repeat(pad)), rem, style);
    }
}

fn draw_quality_modal(frame: &mut Frame<'_>, app: &AppState, areas: &mut LayoutAreas) {
    let w = 52u16.min(frame.area().width.saturating_sub(4));
    let h = 10u16.min(frame.area().height.saturating_sub(4));
    let x = frame.area().x + frame.area().width.saturating_sub(w) / 2;
    let y = frame.area().y + frame.area().height.saturating_sub(h) / 2;
    let area = Rect::new(x, y, w, h);
    areas.quality_modal = area;

    let theme = &app.theme;
    let inner = draw_modern_modal(frame, area, "选择音质", "↑/↓ 选择 · 点击直切 · Esc 关闭", theme);
    let buf = frame.buffer_mut();
    for (idx, &q) in Quality::ALL.iter().enumerate() {
        let row_y = inner.y.saturating_add(1 + idx as u16);
        if row_y >= inner.y + inner.height {
            break;
        }
        let row_rect = Rect::new(inner.x, row_y, inner.width, 1);
        if idx < areas.quality_modal_rows.len() {
            areas.quality_modal_rows[idx] = row_rect;
        }
        let active = q == app.quality;
        let selected = idx == app.quality_cursor;
        let hovered = app.hovered_target == Some(HoverTarget::ModalRow(idx));
        let dot = if active { "●" } else { "○" };
        let desc = match q {
            Quality::Standard => "128 kbps · 省流量",
            Quality::High => "320 kbps · 均衡推荐",
            Quality::Lossless => "FLAC · 需会员/登录",
            Quality::HiRes => "Hi-Res · 最高解析度",
        };
        let label = q.label();
        let l_pad = 12usize.saturating_sub(label.width());
        let line = format!(" {} {}{}  {}", dot, label, " ".repeat(l_pad), desc);
        let style = if selected {
            Style::default().fg(theme.sel_fg).bg(theme.sel_bg).add_modifier(Modifier::BOLD)
        } else if hovered {
            Style::default().fg(theme.text).bg(theme.hover_bg)
        } else if active {
            Style::default().fg(theme.accent).bg(theme.surface_dim).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.text).bg(theme.surface_dim)
        };
        let pad = (inner.width as usize).saturating_sub(line.width());
        buf.set_stringn(
            inner.x,
            row_y,
            format!("{}{}", line, " ".repeat(pad)),
            inner.width as usize,
            style,
        );
    }
}

fn draw_help_modal(frame: &mut Frame<'_>, app: &AppState, areas: &mut LayoutAreas) {
    let area = centered_rect(76, 80, frame.area());
    areas.help_modal = area;
    let theme = &app.theme;
    let inner = draw_modern_modal(
        frame,
        area,
        "快捷键",
        "↑/↓ 或滚轮滚动 · Esc 或点击空白关闭",
        theme,
    );

    let sections: &[(&str, &[(&str, &str)])] = &[
        (
            "全局播放与控制（严格区分大小写）",
            &[
                ("Space", "播放 / 暂停"),
                ("← / →", "快退 / 快进 5s（Shift ±20s）"),
                ("< / > 或 , / .", "上一首 / 下一首"),
                ("+ / = · -", "音量 ±5%"),
                ("r", "切换播放模式（顺序 / 单曲 / 随机）"),
                ("s / Q / L", "切换音源 / 切换音质 / 扫码登录"),
                ("l / Ctrl+f / ;", "播放队列 / 全局搜索 / 设置与缓存"),
                ("y / v / f", "开关歌词 / 切换频谱 / 全屏正在播放"),
                ("? / q / ^C", "快捷键帮助 / 保存并退出"),
            ],
        ),
        (
            "焦点与布局缩放",
            &[
                ("Tab", "在侧边栏与主列表间切换焦点"),
                ("Ctrl+← / →", "调整面板宽度"),
                ("Ctrl+↑ / ↓", "调整面板高度（全屏下调歌词/频谱比例）"),
            ],
        ),
        (
            "侧边栏与主列表",
            &[
                ("t", "循环切页签 / 直达我的歌单"),
                ("n / R / d", "新建歌单 / 重命名(大写R) / 删除或移除"),
                ("*", "收藏 / 取消收藏外部歌单"),
                ("a / m / M", "加入本地歌单 / 单条多选 / 全选或清空"),
                ("/ · #", "跨页实时筛选 / 开关当前列表行号"),
                ("[ / ] · gg / G", "翻页 / 跳至首尾（:N 直达序号）"),
            ],
        ),
        (
            "弹窗快捷操作",
            &[
                ("队列 (l)", "/ 筛选 · Enter 播放 · d 移除 · l/Esc 关"),
                ("搜索 (Ctrl+f)", "1-4 切类型 · Ctrl+s 换源 · Tab 切焦点"),
                ("设置 (;)", "t 主题 · i 图标 · g 封面 · f 自动换源"),
            ],
        ),
    ];

    let key_col_w = 15usize;
    let mut lines: Vec<Line<'_>> = Vec::new();
    for (s_idx, (heading, items)) in sections.iter().enumerate() {
        if s_idx > 0 {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {} ", heading),
                Style::default()
                    .fg(theme.accent_dim)
                    .bg(theme.surface_dim)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
        for (k, v) in *items {
            let pad = key_col_w.saturating_sub(k.width());
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {}{}", k, " ".repeat(pad)),
                    Style::default()
                        .fg(theme.accent)
                        .bg(theme.surface_dim)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    *v,
                    Style::default().fg(theme.text).bg(theme.surface_dim),
                ),
            ]));
        }
    }

    let visible_h = inner.height as usize;
    let max_scroll = lines.len().saturating_sub(visible_h);
    let scroll = app.help_scroll.min(max_scroll) as u16;
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((scroll, 0))
            .style(Style::default().bg(theme.surface_dim).fg(theme.text)),
        inner,
    );
}

fn draw_queue_modal(frame: &mut Frame<'_>, app: &AppState, areas: &mut LayoutAreas) {
    let area = centered_rect(76, 76, frame.area());
    let theme = &app.theme;
    areas.queue_modal = area;

    let vis = app.visible_queue_indices();
    let total_vis = vis.len();
    let q_page = AppState::page_label(app.queue_cursor, total_vis, app.queue_visible_rows);
    let q_sel = AppState::multi_mode_badge(app.queue_multi_mode, app.marked_queue.len());
    let title = format!("[l] 播放队列 · {}{}", q_page, q_sel);
    let inner = draw_modern_modal(frame, area, &title, "Enter 播放 · / 筛选 · m 多选 · a 加歌单 · d 移除 · # 行号 · Esc 关闭", theme);
    if inner.height == 0 || inner.width < 12 {
        areas.queue_list = Rect::default();
        areas.queue_offset = 0;
        return;
    }

    if app.queue.is_empty() || vis.is_empty() {
        let msg = if app.queue.is_empty() {
            "当前播放队列为空"
        } else {
            "未找到匹配的队列歌曲（按 Esc 清除筛选）"
        };
        let empty = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled(msg, Style::default().fg(theme.text_muted))),
        ])
        .alignment(Alignment::Center);
        frame.render_widget(empty, inner);
        areas.queue_list = Rect::default();
        areas.queue_offset = 0;
        return;
    }

    // Aligned column layout matching [2] Main list:
    // marker(2) + chk(0|4) + #(0|num_col_w) + src(0|5 mixed-only) + 歌曲(flex) + gap(2) + 歌手(capped) + gap(2) + 时长(fixed 5)
    let _is_mixed = app.queue_tracks_is_mixed();
    let num_col_w = if app.show_nums_queue {
        AppState::format_row_number(app.queue.len().max(1), app.queue.len().max(1)).width()
    } else {
        0
    };
    let dur_col_w = 5usize;
    let chk_col_w = if !app.queue_multi_mode && app.marked_queue.is_empty() { 0 } else { 4 };
    let src_col_w = 2; // Fixed 2-cell slot (1-col icon + 1 space gap)
    let fixed_w = 2 + chk_col_w + num_col_w + src_col_w + 2 + 2 + dur_col_w;
    let remaining = (inner.width as usize).saturating_sub(fixed_w);
    let artist_col_w = if remaining >= 20 {
        (remaining * 36 / 100).clamp(10, 36).min(remaining.saturating_sub(10))
    } else {
        remaining.saturating_sub(8)
    };
    let title_col_w = remaining.saturating_sub(artist_col_w);

    let header_rect = Rect::new(inner.x, inner.y, inner.width, 1);
    let num_hdr = if app.show_nums_queue {
        format!("{:<width$}", "#", width = num_col_w)
    } else {
        String::new()
    };
    let t_h_pad = title_col_w.saturating_sub("歌曲".width());
    let a_h_pad = artist_col_w.saturating_sub("歌手".width());
    let d_h_pad = dur_col_w.saturating_sub("时长".width());
    let hdr_str = format!(
        "  {}{}{}歌曲{}  歌手{}  {}时长",
        " ".repeat(chk_col_w),
        num_hdr,
        " ".repeat(src_col_w),
        " ".repeat(t_h_pad),
        " ".repeat(a_h_pad),
        " ".repeat(d_h_pad),
    );
    frame.render_widget(
        Paragraph::new(hdr_str).style(Style::default().fg(theme.text_muted).bg(theme.surface_dim)),
        header_rect,
    );

    let list_area = Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        inner.width,
        inner.height.saturating_sub(1),
    );
    // Keep 1-cell virtual border envelope so both list_click_index_with_offset & update_hover map exact rows.
    areas.queue_list = Rect::new(
        list_area.x,
        list_area.y.saturating_sub(1),
        list_area.width,
        list_area.height.saturating_add(2),
    );
    let inner_h = list_area.height as usize;
    let sel = app.queue_cursor.min(total_vis - 1);
    let off = AppState::keep_scroll_offset(app.queue_scroll_offset, sel, total_vis, inner_h);

    let items: Vec<ListItem<'_>> = vis
        .iter()
        .enumerate()
        .filter_map(|(vis_i, &real_i)| app.queue.get(real_i).map(|t| (vis_i, real_i, t)))
        .map(|(vis_i, real_i, t)| {
            let selected = vis_i == sel;
            let hovered = app.hovered_target == Some(HoverTarget::ModalRow(vis_i));
            let is_playing = app.queue_index == Some(real_i);
            let marker = if selected { "▸" } else if hovered { "·" } else { " " };
            let chk = if !app.queue_multi_mode && app.marked_queue.is_empty() {
                ""
            } else if app.marked_queue.contains(&real_i) {
                "[✓] "
            } else {
                "[ ] "
            };
            let style = if selected {
                Style::default()
                    .fg(theme.sel_fg)
                    .bg(theme.sel_bg)
                    .add_modifier(Modifier::BOLD)
            } else if hovered {
                Style::default().fg(theme.text).bg(theme.hover_bg)
            } else if is_playing {
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.surface_dim)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text).bg(theme.surface_dim)
            };
            let num_prefix = if app.show_nums_queue {
                AppState::format_row_number(real_i + 1, app.queue.len())
            } else {
                String::new()
            };
            let play_icon = if is_playing { "♪ " } else { "" };
            let t_raw = format!("{}{}", play_icon, t.title);
            let shown_title = if selected {
                marquee_slice(&t_raw, title_col_w, app.marquee_offset_cols())
            } else {
                truncate_to_width(&t_raw, title_col_w)
            };
            let t_pad = title_col_w.saturating_sub(shown_title.width());
            let artist_raw = t.artist_display();
            let shown_artist = if selected {
                marquee_slice(&artist_raw, artist_col_w, app.marquee_offset_cols())
            } else {
                truncate_to_width(&artist_raw, artist_col_w)
            };
            let a_pad = artist_col_w.saturating_sub(shown_artist.width());
            let dur_raw = t.duration_display();
            let dur_shown = format!("{:>width$}", dur_raw, width = dur_col_w);
            let prefix_str = format!("{} {}{}", marker, chk, num_prefix);
            let badge = provider_badge_span(t.provider, app.icon_style, theme);
            let badge_style = if selected {
                badge_fg_on_selected(t.provider, badge.style.bg(theme.sel_bg))
            } else if hovered {
                badge.style.bg(theme.hover_bg)
            } else {
                badge.style.bg(theme.surface_dim)
            };
            let badge_str = badge.content.into_owned();
            let tail_str = format!(
                "{}{}  {}{}  {}",
                shown_title,
                " ".repeat(t_pad),
                shown_artist,
                " ".repeat(a_pad),
                dur_shown,
            );
            ListItem::new(Line::from(vec![
                Span::styled(prefix_str, style),
                Span::styled(badge_str, badge_style),
                Span::styled(tail_str, style),
            ]))
            .style(style)
        })
        .collect();

    let mut state = ListState::default().with_offset(off);
    state.select(Some(sel));
    frame.render_stateful_widget(List::new(items), list_area, &mut state);
    areas.queue_offset = state.offset();
}

fn setting_row_icon(action_idx: usize, style: IconStyle) -> &'static str {
    match (action_idx, style) {
        (0, IconStyle::NerdFont) => "\u{f03d8}", // nf-md-palette
        (0, IconStyle::Unicode) => "◐",
        (1, IconStyle::NerdFont) => "\u{f005}", // fa-star
        (1, IconStyle::Unicode) => "◈",
        (2, IconStyle::NerdFont) => "\u{f02e9}", // nf-md-image
        (2, IconStyle::Unicode) => "▣",
        (3, IconStyle::NerdFont) => "\u{f021}", // fa-refresh / sync
        (3, IconStyle::Unicode) => "⇄",
        (6, IconStyle::NerdFont) => "\u{f01a5}", // nf-md-crown (Kugou VIP)
        (6, IconStyle::Unicode) => "★",
        (5, IconStyle::NerdFont) => "\u{f1c0}", // fa-database (cache cap)
        (5, IconStyle::Unicode) => "⛁",
        (4, IconStyle::NerdFont) => "\u{f1f8}", // fa-trash (clear cache)
        (4, IconStyle::Unicode) => "×",
        (_, IconStyle::NerdFont) => "\u{f07b}", // fa-folder
        (_, IconStyle::Unicode) => "▤",
    }
}

fn short_theme_label(mode: sonata_core::ThemeMode) -> &'static str {
    match mode {
        sonata_core::ThemeMode::Auto => "自动",
        sonata_core::ThemeMode::Noctalia => "Noctalia",
        sonata_core::ThemeMode::Mint => "薄荷",
        sonata_core::ThemeMode::Ansi => "ANSI",
    }
}

fn short_icon_style_label(style: IconStyle) -> &'static str {
    match style {
        IconStyle::NerdFont => "Nerd",
        IconStyle::Unicode => "Unicode",
    }
}

fn format_setting_left(icon: &str, label: &str, hotkey: &str, max_w: usize) -> String {
    let icon_prefix = format!("{} ", icon);
    let icon_w = icon_prefix.width();
    let hotkey_suffix = if hotkey.is_empty() {
        String::new()
    } else {
        format!(" {}", hotkey)
    };
    let hotkey_w = hotkey_suffix.width();
    let full = format!("{}{}{}", icon_prefix, label, hotkey_suffix);
    if full.width() <= max_w {
        return full;
    }
    let avail_label_w = max_w.saturating_sub(icon_w + hotkey_w);
    let trimmed_label = truncate_to_width(label, avail_label_w).trim_end().to_string();
    if trimmed_label.is_empty() {
        format!("{}{}", icon_prefix, hotkey)
    } else {
        format!("{}{}{}", icon_prefix, trimmed_label, hotkey_suffix)
    }
}

fn draw_cache_modal(frame: &mut Frame<'_>, app: &AppState, areas: &mut LayoutAreas) {
    let fa = frame.area();
    let max_w = fa.width.saturating_sub(2).max(1);
    let max_h = fa.height.saturating_sub(2).max(1);
    let target_w = ((fa.width as u32 * 72) / 100) as u16;
    let target_h = ((fa.height as u32 * 72) / 100) as u16;
    let w = target_w.clamp(36.min(max_w), 76.min(max_w));
    let h = target_h.clamp(20.min(max_h), 32.min(max_h));
    let area = Rect::new(
        fa.x + fa.width.saturating_sub(w) / 2,
        fa.y + fa.height.saturating_sub(h) / 2,
        w,
        h,
    );
    areas.cache_modal = area;
    let theme = &app.theme;

    // Contextual detail/status line rendered directly in the modal's bottom footer bar.
    let detail_line = match app.hovered_target {
        Some(HoverTarget::CacheAction(0)) => {
            format!("主题来源：{} · {}", app.theme_mode.label(), app.theme_source_label)
        }
        Some(HoverTarget::CacheAction(1)) => {
            format!("图标模式：{}（切换回退兼容性）", app.icon_style.label())
        }
        Some(HoverTarget::CacheAction(2)) => {
            if app.mpris_cover_art {
                "MPRIS 封面已开启（同步系统媒体通知封面）".to_string()
            } else {
                "MPRIS 封面已关闭（节省流量）".to_string()
            }
        }
        Some(HoverTarget::CacheAction(3)) => {
            if app.cross_source_fallback {
                "自动换源已开启（当前音源失败时尝试其他音源）".to_string()
            } else {
                "自动换源已关闭（仅使用当前音源）".to_string()
            }
        }
        Some(HoverTarget::CacheAction(6)) => match app.kugou_vip_status.as_deref() {
            Some(s) if !s.is_empty() => format!("酷狗概念版每日 VIP：{}", s),
            _ => "酷狗概念版每日自动检查并领取听歌 VIP".to_string(),
        },
        Some(HoverTarget::CacheAction(5)) => {
            if let Some(stats) = &app.cache_stats {
                format!(
                    "已缓存 {} 首 · {} 歌词 · {:.2} MB / {}",
                    stats.audio_count,
                    stats.lyrics_count,
                    stats.total_mb(),
                    format_cap_label(stats.cap_bytes)
                )
            } else {
                String::new()
            }
        }
        Some(HoverTarget::CacheAction(4)) => "点击或按 x 清空全部本地音频与歌词缓存".to_string(),
        _ => {
            let mut parts: Vec<String> = Vec::new();
            if let Some(s) = app.kugou_vip_status.as_deref() {
                if !s.is_empty() {
                    parts.push(format!("酷狗VIP: {}", s));
                }
            }
            if let Some(stats) = &app.cache_stats {
                parts.push(format!(
                    "{} 首 · {} 歌词 · {:.2} MB",
                    stats.audio_count,
                    stats.lyrics_count,
                    stats.total_mb()
                ));
            }
            parts.join(" · ")
        }
    };
    let footer_budget = area.width.saturating_sub(6) as usize;
    let footer_text = if detail_line.is_empty() {
        "Esc 关闭".to_string()
    } else if detail_line.width() + 12 <= footer_budget {
        format!("{} · Esc 关闭", detail_line)
    } else {
        detail_line
    };

    let inner = draw_modern_modal(
        frame,
        area,
        "设置与缓存",
        &footer_text,
        theme,
    );
    areas.cache_modal_actions = [Rect::default(); 7];
    let buf = frame.buffer_mut();

    let usable_w = inner.width.saturating_sub(2) as usize;
    let left_x = inner.x + 1;
    let row_step: u16 = if inner.height >= 23 { 2 } else { 1 };
    let mut row = inner.y.saturating_add(1);

    let draw_action_row = |buf: &mut ratatui::buffer::Buffer,
                           y: u16,
                           action_idx: usize,
                           label: &str,
                           hotkey: &str,
                           value: &str,
                           hovered: bool,
                           accent_val: bool| {
        if y >= inner.y + inner.height || usable_w == 0 {
            return Rect::default();
        }
        let rect = Rect::new(inner.x, y, inner.width, 1);
        let bg = if hovered { theme.hover_bg } else { theme.surface_dim };
        if hovered {
            for x in rect.x..rect.x + rect.width {
                buf[(x, y)].set_symbol(" ").set_style(Style::default().bg(bg));
            }
        }
        let icon = setting_row_icon(action_idx, app.icon_style);
        let val_w = value.width();
        let max_left_w = usable_w.saturating_sub(val_w + 1);
        let left_text = format_setting_left(icon, label, hotkey, max_left_w);

        let icon_prefix = format!("{} ", icon);
        let icon_w = icon_prefix.width() as u16;
        let icon_color = if accent_val { theme.accent } else { theme.text_muted };
        buf.set_string(
            left_x,
            y,
            &icon_prefix,
            Style::default().fg(icon_color).bg(bg),
        );
        let rest_left = left_text.strip_prefix(&icon_prefix).unwrap_or(&left_text);
        let rest_max = usable_w.saturating_sub(icon_w as usize + val_w + 1);
        buf.set_stringn(
            left_x + icon_w,
            y,
            rest_left,
            rest_max,
            Style::default().fg(theme.text_muted).bg(bg),
        );

        let val_x = left_x + usable_w.saturating_sub(val_w) as u16;
        buf.set_stringn(
            val_x,
            y,
            value,
            val_w.min(usable_w),
            Style::default()
                .fg(if accent_val { theme.accent } else { theme.text })
                .bg(bg)
                .add_modifier(if accent_val { Modifier::BOLD } else { Modifier::empty() }),
        );
        rect
    };

    // Action 0: Theme Mode
    areas.cache_modal_actions[0] = draw_action_row(
        buf,
        row,
        0,
        "界面主题",
        "[t]",
        short_theme_label(app.theme_mode),
        app.hovered_target == Some(HoverTarget::CacheAction(0)),
        true,
    );
    row = row.saturating_add(row_step);

    // Action 1: Icon Style
    areas.cache_modal_actions[1] = draw_action_row(
        buf,
        row,
        1,
        "图标风格",
        "[i]",
        short_icon_style_label(app.icon_style),
        app.hovered_target == Some(HoverTarget::CacheAction(1)),
        true,
    );
    row = row.saturating_add(row_step);

    // Action 2: MPRIS cover
    areas.cache_modal_actions[2] = draw_action_row(
        buf,
        row,
        2,
        "MPRIS 封面",
        "[g]",
        if app.mpris_cover_art { "开" } else { "关" },
        app.hovered_target == Some(HoverTarget::CacheAction(2)),
        app.mpris_cover_art,
    );
    row = row.saturating_add(row_step);

    // Action 3: Cross-source fallback (MusicFree-style)
    areas.cache_modal_actions[3] = draw_action_row(
        buf,
        row,
        3,
        "自动换源",
        "[f]",
        if app.cross_source_fallback { "开" } else { "关" },
        app.hovered_target == Some(HoverTarget::CacheAction(3)),
        app.cross_source_fallback,
    );
    row = row.saturating_add(row_step);

    // Action 6: Kugou Concept Edition daily VIP auto-claim
    areas.cache_modal_actions[6] = draw_action_row(
        buf,
        row,
        6,
        "酷狗VIP领",
        "[v]",
        if app.kugou_auto_claim_daily_vip { "开" } else { "关" },
        app.hovered_target == Some(HoverTarget::CacheAction(6)),
        app.kugou_auto_claim_daily_vip,
    );
    row = row.saturating_add(row_step);

    if let Some(stats) = &app.cache_stats {
        if row < inner.y + inner.height {
            let cap_label = format_cap_label(stats.cap_bytes);
            areas.cache_modal_actions[5] = draw_action_row(
                buf,
                row,
                5,
                "缓存上限",
                "[←/→]",
                &cap_label,
                app.hovered_target == Some(HoverTarget::CacheAction(5)),
                true,
            );
            row = row.saturating_add(row_step);
        }
        // Action 4: Clear cache
        areas.cache_modal_actions[4] = draw_action_row(
            buf,
            row,
            4,
            "清理缓存",
            "[x]",
            "清理",
            app.hovered_target == Some(HoverTarget::CacheAction(4)),
            false,
        );
        // Clean blank line directly between 清理缓存 [x] and 本地音乐目录.
        row = row.saturating_add(if inner.height >= 16 { 2 } else { 1 });
    }

    // Local music directories section
    if row < inner.y + inner.height {
        let dir_icon = setting_row_icon(usize::MAX, app.icon_style);
        let dir_title = format!(
            "{} 本地音乐目录 ({})  [a 添加 · d 移除 · r 扫描]",
            dir_icon,
            app.local_music_dirs.len()
        );
        buf.set_stringn(
            left_x,
            row,
            dir_title,
            usable_w,
            Style::default().fg(theme.accent).bg(theme.surface_dim).add_modifier(Modifier::BOLD),
        );
        row = row.saturating_add(1);
    }
    if app.local_dir_input_active && row < inner.y + inner.height {
        let prompt = format!("输入路径: {}▌", app.local_dir_input);
        buf.set_stringn(
            inner.x + 2,
            row,
            prompt,
            inner.width.saturating_sub(3) as usize,
            Style::default().fg(theme.sel_fg).bg(theme.sel_bg),
        );
        row = row.saturating_add(1);
    }
    if app.local_music_dirs.is_empty() && row < inner.y + inner.height {
        buf.set_stringn(
            inner.x + 2,
            row,
            "（未添加目录 — 按 a 手动添加，不自动扫描 ~/Music）",
            inner.width.saturating_sub(3) as usize,
            Style::default().fg(theme.text_muted).bg(theme.surface_dim),
        );
    } else {
        for (i, dir) in app.local_music_dirs.iter().enumerate() {
            if row >= inner.y + inner.height {
                break;
            }
            let sel = i == app.selected_local_dir;
            let prefix = if sel { "▸ " } else { "  " };
            let line = format!("{}{}", prefix, dir);
            let style = if sel {
                Style::default().fg(theme.sel_fg).bg(theme.sel_bg).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text).bg(theme.surface_dim)
            };
            buf.set_stringn(inner.x + 2, row, line, inner.width.saturating_sub(3) as usize, style);
            row = row.saturating_add(1);
        }
    }
}

fn draw_qr_modal(frame: &mut Frame<'_>, app: &AppState, areas: &mut LayoutAreas) {
    let Some(modal) = &app.qr_modal else {
        return;
    };
    let area = centered_rect(54, 80, frame.area());
    areas.qr_modal = area;
    frame.render_widget(Clear, area);

    let block = rounded_block(
        format!(
            " 扫码登录 · {} [Esc 关闭] ",
            modal.provider.display_name()
        ),
        true,
    );

    let mut content = Vec::new();
    if let Some(sess) = &modal.session {
        for line in sess.half_blocks.lines() {
            content.push(Line::from(Span::styled(
                line.to_string(),
                Style::default().fg(Color::White).bg(Color::Black),
            )));
        }
        content.push(Line::from(""));
    }
    let status_color = if modal.completed {
        ACCENT_GREEN
    } else if modal.failed {
        Color::Red
    } else {
        ACCENT_AMBER
    };
    content.push(Line::from(Span::styled(
        modal.status_text.clone(),
        Style::default()
            .fg(status_color)
            .add_modifier(Modifier::BOLD),
    )));

    let para = Paragraph::new(content)
        .alignment(Alignment::Center)
        .block(block);
    frame.render_widget(para, area);
}

fn draw_playlist_modal(frame: &mut Frame<'_>, app: &AppState, areas: &mut LayoutAreas) {
    let _ = &mut *areas;
    let Some(modal) = &app.playlist_modal else {
        return;
    };
    match modal {
        PlaylistModalState::PickForTracks { tracks, cursor } => {
            let area = centered_rect(58, 56, frame.area());
            frame.render_widget(Clear, area);
            let mut items: Vec<ListItem<'_>> = app
                .local_library
                .custom_playlists
                .iter()
                .enumerate()
                .map(|(i, pl)| {
                    let marker = if i == *cursor { "▸ " } else { "  " };
                    let style = if i == *cursor {
                        Style::default()
                            .fg(ACCENT_AMBER)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::Indexed(251))
                    };
                    ListItem::new(format!("{}♪ {} ({})", marker, pl.name, pl.tracks.len()))
                        .style(style)
                })
                .collect();

            let create_idx = app.local_library.custom_playlists.len();
            let create_marker = if *cursor == create_idx { "▸ " } else { "  " };
            let create_style = if *cursor == create_idx {
                Style::default()
                    .fg(ACCENT_GREEN)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(ACCENT_GREEN)
            };
            items.push(
                ListItem::new(format!("{}+ 新建本地歌单并加入", create_marker)).style(create_style),
            );

            let p_page = AppState::page_label(*cursor, items.len(), app.playlist_picker_visible_rows);
            let title = if tracks.len() == 1 {
                format!(" 加入歌单 · {} · {} [Enter 确认 · [/] 翻页 · Esc 取消] ", tracks[0].title, p_page)
            } else {
                format!(" 批量加入 {} 首歌曲 · {} [Enter 确认 · [/] 翻页 · Esc 取消] ", tracks.len(), p_page)
            };
            let inner_h = area.height.saturating_sub(2) as usize;
            let sel = (*cursor).min(items.len().saturating_sub(1));
            let off = AppState::keep_scroll_offset(app.picker_scroll_offset, sel, items.len(), inner_h);
            areas.picker_offset = off;
            let mut state = ListState::default().with_offset(off);
            state.select(Some(sel));
            frame.render_stateful_widget(
                List::new(items).block(rounded_block(title, true)),
                area,
                &mut state,
            );
            areas.picker_offset = state.offset();
        }
        PlaylistModalState::PickForCollections { collections, cursor } => {
            let area = centered_rect(58, 56, frame.area());
            frame.render_widget(Clear, area);
            let mut items: Vec<ListItem<'_>> = app
                .local_library
                .custom_playlists
                .iter()
                .enumerate()
                .map(|(i, pl)| {
                    let marker = if i == *cursor { "▸ " } else { "  " };
                    let style = if i == *cursor {
                        Style::default().fg(ACCENT_AMBER).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::Indexed(251))
                    };
                    ListItem::new(format!("{}♪ {} ({})", marker, pl.name, pl.tracks.len())).style(style)
                })
                .collect();
            let create_idx = app.local_library.custom_playlists.len();
            let create_marker = if *cursor == create_idx { "▸ " } else { "  " };
            let create_style = Style::default().fg(ACCENT_GREEN).add_modifier(if *cursor == create_idx { Modifier::BOLD } else { Modifier::empty() });
            items.push(ListItem::new(format!("{}+ 新建歌单并加入全部曲目", create_marker)).style(create_style));
            let p_page = AppState::page_label(*cursor, items.len(), app.playlist_picker_visible_rows);
            let title = if collections.len() == 1 {
                format!(" 加入合集曲目 · {} · {} [Enter 确认 · Esc 取消] ", collections[0].display_name(), p_page)
            } else {
                format!(" 批量加入 {} 个歌单/专辑曲目 · {} [Enter 确认 · Esc 取消] ", collections.len(), p_page)
            };
            let inner_h = area.height.saturating_sub(2) as usize;
            let sel = (*cursor).min(items.len().saturating_sub(1));
            let off = AppState::keep_scroll_offset(app.picker_scroll_offset, sel, items.len(), inner_h);
            areas.picker_offset = off;
            let mut state = ListState::default().with_offset(off);
            state.select(Some(sel));
            frame.render_stateful_widget(
                List::new(items).block(rounded_block(title, true)),
                area,
                &mut state,
            );
        }
        PlaylistModalState::InputName { mode, input } => {
            let area = centered_rect(56, 22, frame.area());
            frame.render_widget(Clear, area);
            let title = match mode {
                PlaylistInputMode::Create => " 新建本地歌单 [Enter 创建 · Esc 取消] ",
                PlaylistInputMode::CreateAndAdd(_) => " 新建歌单并加入歌曲 [Enter 确认 · Esc 取消] ",
                PlaylistInputMode::Rename { .. } => " 重命名歌单 [Enter 保存 · Esc 取消] ",
                PlaylistInputMode::CreateAndAddCollections(_) => " 新建歌单并加入全部曲目 [Enter 创建 · Esc 取消] ",
            };
            let para = Paragraph::new(input.as_str())
                .block(rounded_block(title, true))
                .style(Style::default().fg(ACCENT_AMBER));
            frame.render_widget(para, area);
        }
    }
}

fn draw_bottom_bar(frame: &mut Frame<'_>, area: Rect, app: &AppState) {
    let max_chars = area.width.saturating_sub(2) as usize;
    let (raw, fg) = if app.jump_active {
        (app.jump_bar_text(), ACCENT_AMBER)
    } else if app.show_queue_modal && (app.queue_filter_active || !app.queue_filter_query.is_empty()) {
        let color = if app.queue_filter_active {
            ACCENT_AMBER
        } else {
            ACCENT_CYAN
        };
        (app.queue_filter_bar_text(), color)
    } else if app.list_filter_active || !app.list_filter_query.is_empty() {
        let color = if app.list_filter_active {
            ACCENT_AMBER
        } else {
            ACCENT_CYAN
        };
        (app.list_filter_bar_text(), color)
    } else {
        (app.bottom_bar_text().to_string(), Color::Indexed(252))
    };
    let text: String = raw.chars().take(max_chars).collect();
    let line = Paragraph::new(format!(" {}", text))
        .style(Style::default().fg(fg).bg(BG_BAR));
    frame.render_widget(line, area);
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(popup_layout[1])[1]
}


fn draw_folder_picker_modal(frame: &mut Frame<'_>, app: &AppState, areas: &mut LayoutAreas) {
    let Some(fp) = &app.folder_picker else {
        areas.folder_picker_modal = Rect::default();
        return;
    };
    let area = centered_rect(72, 68, frame.area());
    areas.folder_picker_modal = area;
    let theme = &app.theme;
    let count_badge = if fp.selected.is_empty() {
        String::new()
    } else {
        format!(" · 已选 {} 项", fp.selected.len())
    };
    let title = format!("选择本地音乐文件夹{}", count_badge);
    let inner = draw_modern_modal(
        frame,
        area,
        &title,
        "↑/↓ 移动 · Enter 进入 · Backspace 上级 · Space 多选 · Ctrl+S 确认 · / 输入路径 · Esc 取消",
        theme,
    );
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(3)])
        .split(inner);

    let header = if fp.path_input_active {
        format!("路径: {}▌", fp.path_input)
    } else {
        format!("当前: {}", fp.current_dir.to_string_lossy())
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_to_width(&header, rows[0].width as usize),
            Style::default().fg(if fp.path_input_active { theme.accent } else { theme.text_muted }).bg(theme.surface_dim),
        )),
        rows[0],
    );

    let list_area = rows[1];
    let folder_icon = match app.icon_style {
        IconStyle::NerdFont => "\u{f07b}",
        IconStyle::Unicode => "▤",
    };
    if fp.entries.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  (无子文件夹，按 Ctrl+S 添加当前目录或 Backspace 返回上级)",
                Style::default().fg(theme.text_muted).bg(theme.surface_dim),
            )),
            list_area,
        );
        return;
    }

    let inner_h = list_area.height as usize;
    let sel = fp.cursor.min(fp.entries.len().saturating_sub(1));
    let off = AppState::keep_scroll_offset(fp.scroll_offset, sel, fp.entries.len(), inner_h);
    let items: Vec<ListItem<'_>> = fp
        .entries
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let selected = i == sel;
            let checked = fp.selected.contains(path);
            let marker = if selected { "▸" } else { " " };
            let chk = if checked { "[✓] " } else { "[ ] " };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| path.to_string_lossy().to_string());
            let style = if selected {
                Style::default().fg(theme.sel_fg).bg(theme.sel_bg).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text).bg(theme.surface_dim)
            };
            let icon_color = if selected {
                Color::Rgb(29, 78, 216)
            } else {
                Color::Rgb(88, 166, 255)
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{} {}", marker, chk), style),
                Span::styled(format!("{} ", folder_icon), style.fg(icon_color)),
                Span::styled(truncate_to_width(&name, list_area.width.saturating_sub(10) as usize), style),
            ]))
            .style(style)
        })
        .collect();
    let mut state = ListState::default().with_offset(off);
    state.select(Some(sel));
    frame.render_stateful_widget(List::new(items), list_area, &mut state);
}

#[cfg(test)]
mod tests {
    use crate::app::DiscoverGroup;
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    fn buffer_text_compact(buf: &ratatui::buffer::Buffer) -> String {
        buf.content()
            .iter()
            .map(|c| c.symbol())
            .filter(|sym| !sym.chars().all(char::is_whitespace))
            .collect()
    }

    #[test]
    fn renders_three_panels_simultaneously_on_wide_terminal() {
        let backend = TestBackend::new(124, 34);
        let mut terminal = Terminal::new(backend).unwrap();
        let app = AppState::default();
        let snap = AudioSnapshot::default();

        terminal.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
        let text = buffer_text_compact(terminal.backend().buffer());

        assert!(text.contains("曲目列表"), "track list panel missing");
        assert!(!text.contains("歌词[y]"), "lyrics corner title must be removed");
        assert!(!text.contains("渐变频谱[v]"), "visualizer corner title must be removed");
        assert!(!text.contains("PCM波形"), "PCM waveform must be OFF by default");
        assert!(text.contains("HQ"), "quality badge missing");
        assert!(text.contains("SONATA"), "brand label missing");
        assert!(text.contains("SONATA") && !text.contains("[s]") && !text.contains("酷狗lite"), "top bar must show clean SONATA without [s] or 酷狗lite");
        assert!(text.contains("发现"), "nav tab missing");
        assert!(text.contains("登录"), "login button missing");
        assert!(text.contains("80%"), "volume badge missing");
        assert!(areas_top_no_overlap(&app, &snap));
    }

    #[test]
    fn renders_all_six_visualizer_modes_cleanly() {
        let mut snap = AudioSnapshot::default();
        for (i, v) in snap.spectrum.iter_mut().enumerate() {
            *v = ((i % 8) as f32 + 1.0) / 8.0;
        }
        snap.peak_spectrum = snap.spectrum.iter().map(|v| (v + 0.1).min(1.0)).collect();

        for mode in [
            VisualizerMode::Bars,
            VisualizerMode::Oscilloscope,
            VisualizerMode::Circle,
            VisualizerMode::Particles,
            VisualizerMode::Mirror,
            VisualizerMode::Led,
            VisualizerMode::Off,
        ] {
            let mut app = AppState::default();
            app.visualizer_mode = mode;
            let mut term = Terminal::new(TestBackend::new(100, 26)).unwrap();
            term.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
            let text = buffer_text_compact(term.backend().buffer());
            assert!(!text.contains("[v]"), "mode {:?} must not render [v] corner title", mode);
        }
    }

    #[test]
    fn compacts_cleanly_on_narrow_terminal_and_renders_popups() {
        let backend = TestBackend::new(72, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = AppState::default();
        let snap = AudioSnapshot::default();

        terminal.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
        let text = buffer_text_compact(terminal.backend().buffer());
        assert!(text.contains("曲目列表"));
        assert!(!text.contains("渐变频谱[v]"));

        let mut t_queue = Terminal::new(TestBackend::new(80, 24)).unwrap();
        app.open_queue_modal();
        t_queue.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
        assert!(buffer_text_compact(t_queue.backend().buffer()).contains("播放队列"));
        app.close_queue_modal();

        let mut t_cache = Terminal::new(TestBackend::new(80, 24)).unwrap();
        app.open_cache_modal(sonata_core::CacheStats {
            path: std::path::PathBuf::from("/tmp/sonata-cache"),
            audio_count: 3,
            lyrics_count: 2,
            total_bytes: 12 * 1024 * 1024,
            cap_bytes: 500 * 1024 * 1024,
        });
        t_cache.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
        assert!(buffer_text_compact(t_cache.backend().buffer()).contains("设置与缓存"));
        app.close_cache_modal();

        let mut t_q = Terminal::new(TestBackend::new(72, 20)).unwrap();
        app.open_quality_modal();
        t_q.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
        let qtext = buffer_text_compact(t_q.backend().buffer());
        assert!(qtext.contains("选择音质"));

        let mut t_h = Terminal::new(TestBackend::new(72, 20)).unwrap();
        app.close_quality_modal();
        app.toggle_help();
        t_h.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
        let htext = buffer_text_compact(t_h.backend().buffer());
        assert!(htext.contains("快捷键") && htext.contains("全局播放") && htext.contains("焦点") && htext.contains("点击空白关闭"), "htext was: {}", htext);
    }

    #[test]
    fn queue_modal_scrolls_long_list_without_overflowing_selection() {
        let mut app = AppState::default();
        let tracks: Vec<sonata_core::Track> = (0..30)
            .map(|i| sonata_core::Track {
                provider: sonata_core::ProviderId::Netease,
                id: i.to_string(),
                title: format!("Track-{:02}", i),
                artists: vec!["Artist".into()],
                album: "Album".into(),
                album_id: None,
                duration_ms: 180_000,
                cover_url: None,
                extra: Default::default(),
            })
            .collect();
        app.set_queue_and_select(tracks.clone(), 28);
        app.now_playing = Some(tracks[28].clone());
        app.open_queue_modal();
        assert_eq!(app.queue_cursor, 28);

        let snap = AudioSnapshot::default();
        let mut term = Terminal::new(TestBackend::new(80, 16)).unwrap();
        term.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
        let text = buffer_text_compact(term.backend().buffer());
        assert!(
            text.contains("Track-28"),
            "scrolled queue modal must render selected track 28 inside viewport"
        );
    }

    #[test]
    fn search_playlist_renders_track_count() {
        let mut app = AppState::default();
        app.open_search();
        app.search_results.push(SearchItem::Playlist(sonata_core::Playlist {
            provider: sonata_core::ProviderId::Netease,
            id: "123".into(),
            name: "深夜歌单".into(),
            description: None,
            cover_url: None,
            track_count: Some(194),
            creator: None,
            is_chart: false,
            extra: Default::default(),
        }));
        let snap = AudioSnapshot::default();
        let mut term = Terminal::new(TestBackend::new(90, 24)).unwrap();
        term.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
        let text = buffer_text_compact(term.backend().buffer());
        assert!(text.contains("194首"), "expected '194首' in search modal, got: {}", text);
    }

    #[test]
    fn top_source_box_padding_is_symmetric() {
        for inner_w in 20..=30 {
            for filter in [ProviderFilter::KugouLite, ProviderFilter::Netease] {
                let (lp, rp, line) = format_centered_source_line(inner_w, filter);
                assert!(
                    (lp as i32 - rp as i32).abs() <= 1,
                    "inner_w={inner_w}, left={lp}, right={rp}"
                );
                let rendered: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                assert_eq!(rendered.width(), inner_w);
            }
        }
        // Default box width 18 (inner 16) shows only active provider, centered cleanly.
        let (lp, rp, line) = format_centered_source_line(16, ProviderFilter::KugouLite);
        assert_eq!((lp, rp), (3, 3));
        let rendered: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(rendered.contains("酷狗概念版"));
        assert!(!rendered.contains("网易云音乐"));
        let (lp_n, rp_n, line_n) = format_centered_source_line(16, ProviderFilter::Netease);
        assert_eq!((lp_n, rp_n), (3, 3));
        let rendered_n: String = line_n.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(rendered_n.contains("网易云音乐"));
        assert!(!rendered_n.contains("酷狗概念版"));
    }

    #[test]
    fn cjk_safe_circular_marquee_and_truncate() {
        let short = "苦瓜 — 陈奕迅";
        assert_eq!(marquee_slice(short, 20, 5), short);

        let long = "回到夏天 — 江语绮 (傲七爷) / 小田音乐社";
        assert!(long.width() > 20);
        for offset in 0..80 {
            let s = marquee_slice(long, 20, offset);
            assert!(
                s.width() <= 20,
                "offset={offset} overflowed: '{}' width={}",
                s,
                s.width()
            );
            assert_eq!(
                s.width(),
                20,
                "offset={offset} should fill target width cleanly: '{}' width={}",
                s,
                s.width()
            );
        }

        // Wrapping back by full cycle length repeats identical slice.
        let cycle_w = format!("{}   ·   ", long).width();
        assert_eq!(marquee_slice(long, 20, 0), marquee_slice(long, 20, cycle_w));

        let trunc = truncate_to_width(long, 15);
        assert!(trunc.width() <= 15);
        assert!(trunc.ends_with('…'));
    }
    fn areas_top_no_overlap(app: &AppState, snap: &AudioSnapshot) -> bool {
        let backend = TestBackend::new(140, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut out = LayoutAreas::default();
        terminal.draw(|f| { out = draw(f, app, snap, 0.8); }).unwrap();
        out.sidebar.y >= out.source_box.y + out.source_box.height + 1
            && out.main.y >= out.source_box.y + out.source_box.height + 1
            && out.lyrics.y >= out.source_box.y + out.source_box.height + 1
    }

    #[test]
    fn v111_duration_never_clipped_and_single_source_omits_prefix() {
        let mut app = AppState::default();
        app.main_tracks = vec![sonata_core::Track {
            provider: sonata_core::ProviderId::Netease,
            id: "1".into(),
            title: "葡萄成熟时（Live in Hong Kong 2013）".into(),
            artists: vec!["陈奕迅".into()],
            album: "Concert".into(),
            album_id: Some("a1".into()),
            duration_ms: 277_000, // 04:37
            cover_url: None,
            extra: Default::default(),
        }];
        let snap = AudioSnapshot::default();
        for (w, h) in [(120u16, 36u16), (160u16, 45u16)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            let mut areas = LayoutAreas::default();
            terminal.draw(|f| { areas = draw(f, &app, &snap, 0.8); }).unwrap();
            let text = buffer_text_compact(terminal.backend().buffer());
            assert!(text.contains("时长"), "duration header clipped at {}x{}", w, h);
            assert!(text.contains("04:37"), "04:37 duration clipped at {}x{}: {}", w, h, text);
            assert!(!text.contains("[网易云]"), "single-source list must omit [网易云] prefix");
            assert!(areas.sidebar.y >= 2, "sidebar must sit below top nav + spacer");
            assert!(!text.contains("│[1]"), "redundant │ bar before [1] should be removed");
        }

        // Mixed local playlist shows compact [酷] / [网] tags
        app.main_tracks.push(sonata_core::Track {
            provider: sonata_core::ProviderId::KugouLite,
            id: "2".into(),
            title: "富士山下".into(),
            artists: vec!["陈奕迅".into()],
            album: "What's Going On".into(),
            album_id: Some("a2".into()),
            duration_ms: 259_000,
            cover_url: None,
            extra: Default::default(),
        });
        assert!(app.main_tracks_is_mixed());
        let backend = TestBackend::new(140, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
        let text = buffer_text_compact(terminal.backend().buffer());
        assert!(text.contains("N") || text.contains("\u{f001}"), "mixed playlist must show provider badges");
        assert!(text.contains("04:37") && text.contains("04:19"));

        // Unicode fallback renders |< ▶ >| cleanly with exact hit-test widths
        app.icon_style = IconStyle::Unicode;
        let backend = TestBackend::new(140, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut areas = LayoutAreas::default();
        terminal.draw(|f| { areas = draw(f, &app, &snap, 0.8); }).unwrap();
        let text = buffer_text_compact(terminal.backend().buffer());
        assert!(text.contains("|<") && text.contains(">|"));
        assert_eq!(areas.prev_btn_area.width, 2);
        assert_eq!(areas.play_pause_btn_area.width, 1);
        assert_eq!(areas.next_btn_area.width, 2);
    }

    #[test]
    fn v113_balanced_artist_column_and_selected_artist_marquee() {
        let mut app = AppState::default();
        app.focused_pane = FocusedPane::Main;
        app.selected_track = 0;
        let long_artist = "陈奕迅 / Renée Fleming / Very Long Symphony Orchestra Ensemble";
        app.main_tracks = vec![sonata_core::Track {
            provider: sonata_core::ProviderId::KugouLite,
            id: "1".into(),
            title: "I Want...".into(),
            artists: vec![long_artist.into()],
            album: "Duet".into(),
            album_id: None,
            duration_ms: 261_000, // 04:21
            cover_url: None,
            extra: Default::default(),
        }];
        let snap = AudioSnapshot::default();

        // Advance marquee past initial pause so selected artist row scrolls cleanly
        let t0 = std::time::Instant::now();
        for i in 0..16u64 {
            app.tick_marquee_at(t0 + std::time::Duration::from_millis(i * 220));
        }
        assert!(app.marquee_offset_cols() > 0);

        let backend = TestBackend::new(140, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
        let text = buffer_text_compact(terminal.backend().buffer());
        assert!(text.contains("04:21"), "duration must remain intact");
        assert!(text.contains("Fleming") || text.contains("Orchestra"), "selected artist marquee should reveal later chars");
    }

    #[test]
    fn v143_hover_highlight_renders_distinct_bg_on_non_focused_main_row() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        use sonata_audio::AudioSnapshot;
        use sonata_core::{ProviderId, Track};

        let make_track = |id: &str, title: &str| Track {
            id: id.into(),
            provider: ProviderId::Netease,
            title: title.into(),
            artists: vec!["陈奕迅".into()],
            album: "我的快乐时代".into(),
            album_id: Some("2374013".into()),
            duration_ms: 240_000,
            cover_url: None,
            extra: Default::default(),
        };

        for (label, theme) in [
            ("mint", crate::theme::Theme::default_mint()),
            (
                "dms_dark",
                crate::theme::Theme::parse_pywal_json(
                    r##"{"special":{"background":"#101418","foreground":"#e2e8f0"},"colors":{"color1":"#22303c"}}"##,
                )
                .expect("valid pywal theme"),
            ),
        ] {
            let mut app = AppState::default();
            app.theme = theme;
            app.focused_pane = FocusedPane::Sidebar; // Main pane is NON-focused!
            app.main_title = "我的快乐时代".into();
            app.main_tracks = vec![
                make_track("1", "我什么都没有"),
                make_track("2", "我的快乐时代"),
                make_track("3", "天下无双"),
            ];
            app.selected_track = 0;

            let backend = TestBackend::new(120, 36);
            let mut terminal = Terminal::new(backend).unwrap();
            let snap = AudioSnapshot::default();
            let mut areas = LayoutAreas::default();

            // First frame to populate real LayoutAreas.
            terminal
                .draw(|f| {
                    areas = draw(f, &app, &snap, 0.8);
                })
                .unwrap();

            // Move mouse over row index 2 (non-selected, non-focused track in [2] Main list).
            let hover_x = areas.main.x + 6;
            let hover_y = areas.main.y + 2 + 2; // border + header + row index 2
            assert_eq!(
                app.update_hover(&areas, hover_x, hover_y),
                Some(HoverTarget::MainRow(2)),
                "{}: expected hover on MainRow(2)",
                label
            );

            // Second frame renders the hover highlight.
            terminal
                .draw(|f| {
                    draw(f, &app, &snap, 0.8);
                })
                .unwrap();

            let buf = terminal.backend().buffer();
            // Check column 2 of the row (inside ListItem content, avoiding wide-CJK trailing cell).
            let check_x = areas.main.x + 2;
            let hovered_bg = buf[(check_x, hover_y)].bg;
            let normal_bg = buf[(check_x, hover_y - 1)].bg; // row index 1 (not selected, not hovered)
            assert_ne!(
                hovered_bg, normal_bg,
                "{}: hovered row bg {:?} must differ from adjacent normal row bg {:?}",
                label, hovered_bg, normal_bg
            );
            assert_eq!(
                hovered_bg, app.theme.hover_bg,
                "{}: hovered row bg should match theme.hover_bg",
                label
            );
        }
    }

    #[test]
    fn v116_fractional_block_levels_and_spectrum_heights() {
        assert_eq!(fractional_block_char(0.0), " ");
        assert_eq!(fractional_block_char(0.125), "▁");
        assert_eq!(fractional_block_char(0.25), "▂");
        assert_eq!(fractional_block_char(0.375), "▃");
        assert_eq!(fractional_block_char(0.50), "▄");
        assert_eq!(fractional_block_char(0.625), "▅");
        assert_eq!(fractional_block_char(0.75), "▆");
        assert_eq!(fractional_block_char(0.875), "▇");
        assert_eq!(fractional_block_char(1.0), "█");

        let mut app = AppState::default();
        let snap = AudioSnapshot {
            spectrum: (0..32).map(|i| (i as f32 / 31.0).sin().abs()).collect(),
            peak_spectrum: vec![0.85; 32],
            is_playing: true,
            ..Default::default()
        };
        for h in [4u16, 8, 12, 20] {
            for mode in [
                VisualizerMode::Bars,
                VisualizerMode::Oscilloscope,
                VisualizerMode::Circle,
                VisualizerMode::Particles,
                VisualizerMode::Mirror,
                VisualizerMode::Led,
                VisualizerMode::Off,
            ] {
                app.visualizer_mode = mode;
                let mut term = Terminal::new(TestBackend::new(60, h)).unwrap();
                term.draw(|f| {
                    draw_visualizer(f, Rect::new(0, 0, 60, h), &app, &snap);
                })
                .unwrap();
            }
        }
    }

    #[test]
    fn v144_bottom_dock_queue_btn_hit_test_and_hover_hint() {
        let app = AppState::default();
        let snap = AudioSnapshot::default();
        let mut areas = LayoutAreas::default();
        let mut term = Terminal::new(TestBackend::new(120, 3)).unwrap();
        term.draw(|f| {
            draw_bottom_dock(f, Rect::new(0, 0, 120, 3), &app, &snap, 0.8, &mut areas);
        })
        .unwrap();
        assert!(areas.queue_btn_area.width > 0);
        let hit = AppState::resolve_hover(
            &areas,
            areas.queue_btn_area.x,
            areas.queue_btn_area.y,
        );
        assert_eq!(hit, Some(HoverTarget::QueueBtn));

        let mut hovered_app = AppState::default();
        hovered_app.hovered_target = Some(HoverTarget::QueueBtn);
        let hint = hovered_app.hover_hint().unwrap_or_default();
        assert!(hint.contains("播放队列"));

        // Compact 80-col dock also renders a clickable queue button.
        let mut compact_areas = LayoutAreas::default();
        let mut compact_term = Terminal::new(TestBackend::new(80, 3)).unwrap();
        compact_term
            .draw(|f| {
                draw_bottom_dock(f, Rect::new(0, 0, 80, 3), &app, &snap, 0.8, &mut compact_areas);
            })
            .unwrap();
        assert!(compact_areas.queue_btn_area.width > 0);
    }

    #[test]
    fn v145_queue_filter_renders_in_bottom_bar_not_modal_title() {
        let mut app = AppState::default();
        app.queue = vec![
            sonata_core::Track {
                id: "1".into(),
                provider: sonata_core::ProviderId::KugouLite,
                title: "富士山下".into(),
                artists: vec!["陈奕迅".into()],
                album: "What's Going On".into(),
                album_id: None,
                duration_ms: 259_000,
                cover_url: None,
                extra: Default::default(),
            },
            sonata_core::Track {
                id: "2".into(),
                provider: sonata_core::ProviderId::Netease,
                title: "晴天".into(),
                artists: vec!["周杰伦".into()],
                album: "叶惠美".into(),
                album_id: None,
                duration_ms: 269_000,
                cover_url: None,
                extra: Default::default(),
            },
        ];
        app.show_queue_modal = true;
        app.open_queue_filter();
        app.queue_filter_push_char('晴');

        let mut areas = LayoutAreas::default();
        let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
        term.draw(|f| {
            draw_queue_modal(f, &app, &mut areas);
            draw_bottom_bar(f, Rect::new(0, 23, 100, 1), &app);
        })
        .unwrap();

        let buf = term.backend().buffer();
        let modal_title_row: String = (0..100)
            .map(|x| buf[(x, areas.queue_modal.y)].symbol())
            .collect();
        assert!(!modal_title_row.contains("筛选"), "modal title should stay clean: {}", modal_title_row);
        assert!(!modal_title_row.contains('晴'), "modal title should not show query: {}", modal_title_row);

        let row_text = |b: &ratatui::buffer::Buffer, y: u16| -> String {
            let mut s = String::new();
            let mut skip = false;
            for x in 0..100 {
                if skip {
                    skip = false;
                    continue;
                }
                let sym = b[(x, y)].symbol();
                s.push_str(sym);
                if sym.width() > 1 {
                    skip = true;
                }
            }
            s
        };
        let bottom_row = row_text(buf, 23);
        assert!(bottom_row.contains("/ 晴_ · 共 1 项"), "bottom bar should show active queue filter: {}", bottom_row);

        app.commit_queue_filter();
        term.draw(|f| {
            draw_bottom_bar(f, Rect::new(0, 23, 100, 1), &app);
        })
        .unwrap();
        let committed_row = row_text(term.backend().buffer(), 23);
        assert!(
            committed_row.contains("筛选: 晴 · 共 1 项"),
            "bottom bar should show committed queue filter: {}",
            committed_row
        );
    }

    #[test]
    fn v145_queue_modal_hover_highlight_distinct_bg() {
        let mut app = AppState::default();
        app.queue = (0..4)
            .map(|i| sonata_core::Track {
                id: i.to_string(),
                provider: sonata_core::ProviderId::KugouLite,
                title: format!("歌曲{}", i),
                artists: vec!["歌手A".into()],
                album: "专辑".into(),
                album_id: None,
                duration_ms: 210_000,
                cover_url: None,
                extra: Default::default(),
            })
            .collect();
        app.show_queue_modal = true;
        app.queue_cursor = 0;

        let mut areas = LayoutAreas::default();
        let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
        term.draw(|f| draw_queue_modal(f, &app, &mut areas)).unwrap();

        // Hover over non-selected row 2 (accounting for header row inside modal).
        let row2_y = areas.queue_list.y + 1 + 2;
        let hit = app.update_hover(&areas, areas.queue_list.x + 2, row2_y);
        assert_eq!(hit, Some(HoverTarget::ModalRow(2)));

        term.draw(|f| draw_queue_modal(f, &app, &mut areas)).unwrap();
        let buf = term.backend().buffer();
        let hovered_bg = buf[(areas.queue_list.x + 2, row2_y)].bg;
        let non_hovered_bg = buf[(areas.queue_list.x + 2, areas.queue_list.y + 1 + 1)].bg;
        assert_eq!(hovered_bg, app.theme.hover_bg);
        assert_ne!(hovered_bg, non_hovered_bg);
        assert_eq!(buf[(areas.queue_list.x, row2_y)].symbol(), "·");
    }

    #[test]
    fn v145_search_modal_hover_highlight_distinct_bg() {
        let mut app = AppState::default();
        app.show_search = true;
        app.search_focus = SearchFocus::Results;
        app.selected_search = 0;
        app.search_results = (0..4)
            .map(|i| {
                sonata_core::SearchItem::Track(sonata_core::Track {
                    id: i.to_string(),
                    provider: sonata_core::ProviderId::Netease,
                    title: format!("搜索歌{}", i),
                    artists: vec!["测试歌手".into()],
                    album: "测试专辑".into(),
                    album_id: None,
                    duration_ms: 195_000,
                    cover_url: None,
                    extra: Default::default(),
                })
            })
            .collect();

        let mut areas = LayoutAreas::default();
        let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
        term.draw(|f| draw_search_overlay(f, &app, &mut areas)).unwrap();

        let row2_y = areas.search_results.y + 1 + 2;
        let hit = app.update_hover(&areas, areas.search_results.x + 2, row2_y);
        assert_eq!(hit, Some(HoverTarget::ModalRow(2)));

        term.draw(|f| draw_search_overlay(f, &app, &mut areas)).unwrap();
        let buf = term.backend().buffer();
        let hovered_bg = buf[(areas.search_results.x + 2, row2_y)].bg;
        let non_hovered_bg = buf[(areas.search_results.x + 2, areas.search_results.y + 1 + 1)].bg;
        assert_eq!(hovered_bg, app.theme.hover_bg);
        assert_ne!(hovered_bg, non_hovered_bg);
        assert_eq!(buf[(areas.search_results.x + 1, row2_y)].symbol(), "·");
    }

    #[test]
    fn v150_fullscreen_now_playing_renders_cleanly() {
        let mut app = AppState::default();
        app.fullscreen_now_playing = true;
        app.now_playing = Some(sonata_core::Track {
            id: "1".into(),
            provider: sonata_core::ProviderId::Netease,
            title: "伤信".into(),
            artists: vec!["陈奕迅".into()],
            album: "伤信".into(),
            album_id: None,
            duration_ms: 280_000,
            cover_url: None,
            extra: Default::default(),
        });
        app.lyrics = vec![
            sonata_core::LyricLine { timestamp_ms: 1000, text: "第一行歌词".into() },
            sonata_core::LyricLine { timestamp_ms: 5000, text: "当前歌词行".into() },
            sonata_core::LyricLine { timestamp_ms: 9000, text: "第三行歌词".into() },
        ];
        let snap = AudioSnapshot {
            position_ms: 5500,
            duration_ms: 280_000,
            spectrum: vec![0.4; 32],
            is_playing: true,
            ..Default::default()
        };

        let mut term = Terminal::new(TestBackend::new(100, 28)).unwrap();
        term.draw(|f| {
            let areas = draw(f, &app, &snap, 0.5);
            assert!(areas.fullscreen_btn_area.width > 0);
            assert_eq!(areas.sidebar, Rect::default());
            assert_eq!(areas.main, Rect::default());
        })
        .unwrap();
        let text = buffer_text_compact(term.backend().buffer());
        assert!(text.contains("正在播放"));
        assert!(text.contains("伤信"));
        assert!(text.contains("切换全屏"));
        assert!(text.contains("当前歌词行"));

        // Verify toggling lyrics off and visualizer Off both render cleanly.
        app.show_lyrics = false;
        term.draw(|f| { draw(f, &app, &snap, 0.5); }).unwrap();
        app.show_lyrics = true;
        app.visualizer_mode = VisualizerMode::Off;
        term.draw(|f| { draw(f, &app, &snap, 0.5); }).unwrap();
    }

    #[test]
    fn v151_fullscreen_lyrics_spacing_and_multistop_fade() {
        let mut app = AppState::default();
        app.fullscreen_now_playing = true;
        app.now_playing = Some(sonata_core::Track {
            id: "1".into(),
            provider: sonata_core::ProviderId::Netease,
            title: "伤信".into(),
            artists: vec!["陈奕迅".into()],
            album: "伤信".into(),
            album_id: None,
            duration_ms: 280_000,
            cover_url: None,
            extra: Default::default(),
        });
        app.lyrics = (0..11)
            .map(|i| sonata_core::LyricLine {
                timestamp_ms: i * 4000,
                text: format!("测试歌词行{}", i),
            })
            .collect();
        app.lyric_scroll_pos = 5.0;
        let snap = AudioSnapshot {
            position_ms: 20_500,
            duration_ms: 280_000,
            spectrum: vec![0.4; 32],
            is_playing: true,
            ..Default::default()
        };

        let mut term = Terminal::new(TestBackend::new(100, 36)).unwrap();
        term.draw(|f| { draw(f, &app, &snap, 0.5); }).unwrap();
        let text = buffer_text_compact(term.backend().buffer());
        assert!(text.contains("测试歌词行5"));
        assert!(text.contains("测试歌词行3"));
        assert!(text.contains("测试歌词行7"));
    }

    #[test]
    fn v153_modal_footers_muted_and_clean() {
        let snap = AudioSnapshot::default();

        // 1. Settings modal: no 列表序号, no 1-4 序号, footer includes f 自动换源 and ←/→ 上限
        let mut app = AppState::default();
        app.open_cache_modal(sonata_core::CacheStats {
            path: std::path::PathBuf::from("/tmp/sonata-cache"),
            audio_count: 5,
            lyrics_count: 3,
            total_bytes: 10 * 1024 * 1024,
            cap_bytes: 500 * 1024 * 1024,
        });
        let mut t_set = Terminal::new(TestBackend::new(100, 30)).unwrap();
        t_set.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
        let stext = buffer_text_compact(t_set.backend().buffer());
        assert!(!stext.contains("列表序号"), "Settings modal must not render 列表序号");
        assert!(!stext.contains("1-4序号"), "Settings footer must not contain 1-4 序号");
        assert!(!stext.contains("t主题·i图标"), "Settings footer must not show redundant hotkey list");
        assert!(stext.contains("Esc关闭"), "Settings footer must show Esc 关闭 when room permits");
        app.close_cache_modal();

        // 2. Search modal footer: no PgUp/PgDn, and fg is theme.text_muted (not ACCENT_GREEN)
        app.open_search();
        let mut t_srch = Terminal::new(TestBackend::new(100, 30)).unwrap();
        t_srch.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
        let srch_text = buffer_text_compact(t_srch.backend().buffer());
        assert!(!srch_text.contains("PgUp/PgDn"), "Search footer must not mention PgUp/PgDn");
        assert!(srch_text.contains("[/]翻页"), "Search footer must mention [/] 翻页");
        let buf = t_srch.backend().buffer();
        let mut found_muted = false;
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                if buf[(x, y)].symbol() == "翻" {
                    assert_eq!(buf[(x, y)].fg, app.theme.text_muted, "Search footer must use muted fg");
                    found_muted = true;
                }
            }
        }
        assert!(found_muted, "could not locate Search footer text");
        app.close_search();

        // 3. Queue modal footer renders inside the modal with muted style, not via context_hint()
        app.open_queue_modal();
        assert!(!app.context_hint().contains("d 移除"), "Queue hint belongs inside Queue modal, not context_hint");
        let mut t_q = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut areas = LayoutAreas::default();
        t_q.draw(|f| draw_queue_modal(f, &app, &mut areas)).unwrap();
        let qtext = buffer_text_compact(t_q.backend().buffer());
        assert!(qtext.contains("Enter播放"), "Queue modal footer missing");
        assert!(qtext.contains("Esc关闭"), "Queue modal footer missing Esc 关闭");
    }

    #[test]
    fn v154_top_bar_centering_icons_and_clean_corners() {
        let snap = AudioSnapshot::default();
        let mut app = AppState::default();
        app.now_playing = Some(sonata_core::Track {
            provider: sonata_core::ProviderId::Netease,
            id: "1".into(),
            title: "AB".into(),
            artists: vec!["CD".into()],
            album: String::new(),
            album_id: None,
            duration_ms: 180_000,
            cover_url: None,
            extra: Default::default(),
        });

        // 1. Main window: nav tabs truly centered against full width & Nerd Font/Unicode icons + click hits match.
        for style in [IconStyle::NerdFont, IconStyle::Unicode] {
            app.icon_style = style;
            let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
            let mut areas = LayoutAreas::default();
            term.draw(|f| { areas = draw(f, &app, &snap, 0.8); }).unwrap();
            let tabs_start = areas.top_nav_tabs[0].x;
            let tabs_end = areas.top_nav_tabs[3].x + areas.top_nav_tabs[3].width;
            let tabs_mid = (tabs_start + tabs_end) / 2;
            assert!((tabs_mid as i16 - 60).abs() <= 2, "nav tabs mid {} not centered on 120-col screen for {:?}", tabs_mid, style);
            assert!(areas.top_nav_tabs[0].width >= 6, "tab rect must include icon + label");
            let text = buffer_text_compact(term.backend().buffer());
            assert!(!text.contains("歌词[y]"));
            assert!(!text.contains("渐变频谱[v]"));
        }

        // 2. Fullscreen: title truly centered against full width & no visualizer [v] title.
        app.toggle_fullscreen();
        let mut fs_term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        fs_term.draw(|f| { draw(f, &app, &snap, 0.8); }).unwrap();
        let fs_buf = fs_term.backend().buffer();
        let mut title_x = None;
        for x in 20..100u16 {
            if fs_buf[(x, 0)].symbol() == "A" {
                title_x = Some(x);
                break;
            }
        }
        let tx = title_x.expect("fullscreen title AB not found on row 0");
        assert!((tx as i16 - 56).abs() <= 2, "fullscreen title x={} not truly centered around 56", tx);
        let fs_text = buffer_text_compact(fs_buf);
        assert!(!fs_text.contains("渐变频谱[v]"), "fullscreen visualizer must not show corner title");
    }

    #[test]
    fn v154_sidebar_renders_right_aligned_track_counts_and_omits_unknown() {
        let mut app = AppState::default();
        app.sidebar_mode = SidebarMode::Discover;
        app.expanded_groups.insert(DiscoverGroup::Charts);
        app.charts = vec![
            sonata_core::Playlist {
                provider: sonata_core::ProviderId::Netease,
                id: "1".into(),
                name: "飙升榜超长歌单名称测试截断".into(),
                description: None,
                cover_url: None,
                track_count: Some(100),
                creator: None,
                is_chart: true,
                extra: Default::default(),
            },
            sonata_core::Playlist {
                provider: sonata_core::ProviderId::KugouLite,
                id: "2".into(),
                name: "未知数量榜".into(),
                description: None,
                cover_url: None,
                track_count: None,
                creator: None,
                is_chart: true,
                extra: Default::default(),
            },
        ];
        let mut areas = LayoutAreas::default();
        let mut term = Terminal::new(TestBackend::new(26, 8)).unwrap();
        term.draw(|f| { draw_sidebar(f, f.area(), &app, &mut areas); }).unwrap();
        let buf = term.backend().buffer();
        let row1: String = (0..26).map(|x| buf[(x, 2)].symbol()).collect();
        let row2: String = (0..26).map(|x| buf[(x, 3)].symbol()).collect();
        assert!(row1.trim_end().ends_with("100"), "row1 should right-align track count 100: {:?}", row1);
        assert!(row1.contains(" 100"), "row1 must keep at least 1 space gap before count: {:?}", row1);
        assert!(!row2.contains('0') && !row2.contains('?'), "row2 with None count must omit 0/?: {:?}", row2);

        // Opening the playlist in Main backfills track_count on the matching sidebar item.
        app.active_external_playlist = Some(app.charts[1].clone());
        let dummy_tracks = (0..42).map(|i| sonata_core::Track {
            provider: sonata_core::ProviderId::KugouLite,
            id: i.to_string(),
            title: "T".into(),
            artists: vec!["A".into()],
            album: String::new(),
            album_id: None,
            duration_ms: 100_000,
            cover_url: None,
            extra: Default::default(),
        }).collect();
        app.set_tracks("未知数量榜", dummy_tracks);
        assert_eq!(app.charts[1].track_count, Some(42));
    }

    #[test]
    fn v160_four_tabs_and_collapsible_discover_menus() {
        let snap = AudioSnapshot::default();
        let mut app = AppState::default();

        // 1. Strictly 4 top nav tabs (发现 / 本地 / 搜索 / 设置), no 账号 tab.
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        let mut areas = LayoutAreas::default();
        term.draw(|f| { areas = draw(f, &app, &snap, 0.8); }).unwrap();
        let top_row: String = (0..120).map(|x| term.backend().buffer()[(x, 0)].symbol()).filter(|s| *s != " ").collect();
        assert!(top_row.contains("发现") && top_row.contains("歌单") && top_row.contains("搜索") && top_row.contains("设置"));
        assert!(!top_row.contains("账号"), "账号 tab must be removed in v1.6.0");
        assert!(areas.top_nav_tabs[3].width > 0);

        // 2. NetEase Discover menu has 5 top-level items (all collapsed by default).
        app.sidebar_mode = SidebarMode::Discover;
        app.provider_filter = ProviderFilter::Netease;
        let ne_entries = app.sidebar_entries();
        assert_eq!(ne_entries.len(), 5);
        assert!(matches!(ne_entries[0], SidebarEntry::GroupHeader { group: DiscoverGroup::Charts, .. }));
        assert!(matches!(ne_entries[1], SidebarEntry::GroupHeader { group: DiscoverGroup::Recommended, .. }));
        assert!(matches!(ne_entries[2], SidebarEntry::LeafAction { id: "daily_recommend", .. }));
        assert!(matches!(ne_entries[3], SidebarEntry::LeafAction { id: "personal_fm", .. }));
        assert!(matches!(ne_entries[4], SidebarEntry::GroupHeader { group: DiscoverGroup::MyPlaylists, .. }));

        // 3. Kugou Lite Discover menu has 3 top-level items.
        app.provider_filter = ProviderFilter::KugouLite;
        let kg_entries = app.sidebar_entries();
        assert_eq!(kg_entries.len(), 3);
        assert!(matches!(kg_entries[0], SidebarEntry::GroupHeader { group: DiscoverGroup::Charts, .. }));
        assert!(matches!(kg_entries[1], SidebarEntry::GroupHeader { group: DiscoverGroup::Recommended, .. }));
        assert!(matches!(kg_entries[2], SidebarEntry::GroupHeader { group: DiscoverGroup::MyPlaylists, .. }));

        // 4. Expanding MyPlaylists while logged out shows login hint; Backspace collapses parent & jumps cursor back.
        app.active_account_name = None;
        app.toggle_discover_group(DiscoverGroup::MyPlaylists);
        let exp_entries = app.sidebar_entries();
        assert_eq!(exp_entries.len(), 4);
        assert!(matches!(exp_entries[3], SidebarEntry::GroupHint { parent: DiscoverGroup::MyPlaylists, text: "请先按 L 登录查看" }));
        app.selected_sidebar = 3;
        assert!(app.collapse_parent_of_selected_sidebar());
        assert_eq!(app.selected_sidebar, 2);
        assert!(!app.expanded_groups.contains(&DiscoverGroup::MyPlaylists));
    }

    #[test]
    fn v161_sidebar_child_indent_and_sticky_parent_header() {
        let mut app = AppState::default();
        app.icon_style = IconStyle::Unicode;
        app.sidebar_mode = SidebarMode::Discover;
        app.provider_filter = ProviderFilter::KugouLite;
        app.show_nums_sidebar = true;
        app.expanded_groups.insert(DiscoverGroup::Charts);
        app.charts = (1..=80)
            .map(|i| sonata_core::Playlist {
                provider: sonata_core::ProviderId::KugouLite,
                id: format!("c{}", i),
                name: format!("榜单{}", i),
                description: None,
                cover_url: None,
                track_count: Some(50),
                creator: None,
                is_chart: true,
                extra: Default::default(),
            })
            .collect();

        // 0. Collapsed (3 rows) vs expanded (83 rows): line-number col stays 2 digits so header never shifts horizontally.
        app.expanded_groups.clear();
        app.selected_sidebar = 0;
        app.sidebar_scroll_offset = 0;
        let mut areas = LayoutAreas::default();
        let mut term = Terminal::new(TestBackend::new(28, 12)).unwrap();
        term.draw(|f| { draw_sidebar(f, f.area(), &app, &mut areas); }).unwrap();
        let collapsed_hdr_col = (0..28).find(|&x| term.backend().buffer()[(x, 1)].symbol() == "排").unwrap();
        app.expanded_groups.insert(DiscoverGroup::Charts);

        // 1. At top: child row is clearly indented right of parent header `排行榜`, and NO duplicate sticky row.
        term.draw(|f| { draw_sidebar(f, f.area(), &app, &mut areas); }).unwrap();
        let buf = term.backend().buffer();
        let hdr_row: String = (0..28).map(|x| buf[(x, 1)].symbol()).filter(|c| *c != " ").collect();
        let child_row: String = (0..28).map(|x| buf[(x, 2)].symbol()).collect();
        assert_eq!(areas.sidebar_sticky_header_idx, None, "header visible at top must not pin duplicate sticky row");
        assert!(hdr_row.contains("▾") && hdr_row.contains("排行榜"), "row 0 should be expanded header: {:?}", hdr_row);
        assert!(child_row.contains("│ "), "child row must render tree guide + indent: {:?}", child_row);
        let hdr_col = (0..28).find(|&x| buf[(x, 1)].symbol() == "排").unwrap();
        assert_eq!(hdr_col, collapsed_hdr_col, "expanding/collapsing must not shift sidebar header horizontally");
        let child_col = (0..28).find(|&x| buf[(x, 2)].symbol() == "榜").unwrap();
        assert!(child_col > hdr_col, "child name col ({}) must be strictly indented right of header col ({})", child_col, hdr_col);

        // 2. Scrolled deep (item #70): parent `▾ 排行榜` pinned at inner.y (row 1), hover/click/paging account for sticky row.
        app.selected_sidebar = 70;
        app.sidebar_scroll_offset = 65;
        term.draw(|f| { draw_sidebar(f, f.area(), &app, &mut areas); }).unwrap();
        areas.sidebar = Rect::new(0, 0, 28, 12);
        app.areas = areas;
        app.sidebar_visible_rows = 10;
        let buf = term.backend().buffer();
        let sticky_row: String = (0..28).map(|x| buf[(x, 1)].symbol()).filter(|c| *c != " ").collect();
        assert_eq!(areas.sidebar_sticky_header_idx, Some(0), "scrolled deep inside Charts must pin header index 0");
        assert!(sticky_row.contains("▾") && sticky_row.contains("排行榜") && sticky_row.contains("80"),
            "pinned row 0 must show parent header & right-aligned count: {:?}", sticky_row);
        // Hover row 1 = sticky header; row 2 = first visible child at areas.sidebar_offset.
        assert_eq!(AppState::resolve_hover(&areas, 3, 1), Some(HoverTarget::SidebarStickyHeader(0)));
        assert_eq!(AppState::resolve_hover(&areas, 3, 2), Some(HoverTarget::SidebarRow(areas.sidebar_offset)));
        // Effective page step shrinks by 1 when sticky row occupies 1 row.
        assert_eq!(app.sidebar_effective_page_rows(), 9);
    }

    #[test]
    fn v162_topbar_merged_platform_icon_and_branding() {
        let mut app = AppState::default();
        app.icon_style = IconStyle::Unicode;
        app.provider_filter = ProviderFilter::KugouLite;
        app.active_account_name = Some("166".into());
        let mut areas = LayoutAreas::default();
        let mut term = Terminal::new(TestBackend::new(100, 1)).unwrap();
        term.draw(|f| { draw_top_nav_bar(f, f.area(), &app, &mut areas); }).unwrap();
        let row: String = (0..100).map(|x| term.backend().buffer()[(x, 0)].symbol()).collect();
        assert!(row.contains("SONATA"));
        assert!(!row.contains("[s]"), "top bar must not display [s]: {:?}", row);
        assert!(!row.contains("酷狗lite"), "top bar must not show 酷狗lite: {:?}", row);
        assert!(row.contains("K") && row.contains("166"), "merged Unicode icon + account must appear right-aligned: {:?}", row);
        // Independent hit-testing for platform icon vs account badge
        assert_eq!(AppState::resolve_hover(&areas, areas.source_box.x, 0), Some(HoverTarget::SourcePill));
        assert_eq!(AppState::resolve_hover(&areas, areas.account_badge_area.x, 0), Some(HoverTarget::AccountBadge));
        assert!(areas.source_box.x < areas.account_badge_area.x);
        assert!(areas.source_box.x > 50, "platform icon should sit right-aligned beside account badge");
        app.hovered_target = Some(HoverTarget::SourcePill);
        assert!(app.hover_hint().unwrap().contains("酷狗概念版"));

        // NetEase uses ◎ in Unicode mode and mentions 网易云音乐 in hover hint
        app.provider_filter = ProviderFilter::Netease;
        term.draw(|f| { draw_top_nav_bar(f, f.area(), &app, &mut areas); }).unwrap();
        let ne_row: String = (0..100).map(|x| term.backend().buffer()[(x, 0)].symbol()).collect();
        assert!(ne_row.contains("◎") && ne_row.contains("166"));
        assert!(app.hover_hint().unwrap().contains("网易云音乐"));

        // Logged-out state shows clickable `→ 登录` button in Unicode mode (no `未登录`).
        app.active_account_name = None;
        app.hovered_target = Some(HoverTarget::AccountBadge);
        let mut term = Terminal::new(TestBackend::new(100, 1)).unwrap();
        term.draw(|f| { draw_top_nav_bar(f, f.area(), &app, &mut areas); }).unwrap();
        let lo_row: String = (0..100).map(|x| term.backend().buffer()[(x, 0)].symbol()).filter(|c| *c != " ").collect();
        assert!(lo_row.contains("→登录") && !lo_row.contains("未登录"), "logged-out button missing: {:?}", lo_row);
        assert!(app.hover_hint().unwrap().contains("登录"));
    }


    #[test]
    fn v168_responsive_tiers_never_orphan_lyrics_and_preserve_prefs() {
        let snap = AudioSnapshot::default();
        let mut app = AppState::default();
        app.show_lyrics = true;
        app.sidebar_width = 26;
        app.now_playing = Some(sonata_core::Track {
            provider: sonata_core::ProviderId::KugouLite,
            id: "t1".into(),
            title: "Song".into(),
            artists: vec!["Artist".into()],
            album: String::new(),
            album_id: None,
            duration_ms: 180_000,
            cover_url: None,
            extra: Default::default(),
        });

        // 1. Wide (130x36): Sidebar + Main + Lyrics all visible.
        let mut term = Terminal::new(TestBackend::new(130, 36)).unwrap();
        let mut areas = LayoutAreas::default();
        term.draw(|f| { areas = draw(f, &app, &snap, 0.8); }).unwrap();
        assert!(!areas.sidebar_auto_hidden);
        assert!(areas.sidebar.width > 0 && areas.main.width > 0 && areas.lyrics.width > 0);

        // 2. Medium (96x30): Auto-hides Sidebar, keeps Main + Lyrics.
        let mut term = Terminal::new(TestBackend::new(96, 30)).unwrap();
        term.draw(|f| { areas = draw(f, &app, &snap, 0.8); }).unwrap();
        assert!(areas.sidebar_auto_hidden);
        assert_eq!(areas.sidebar.width, 0);
        assert!(areas.main.width > 0 && areas.lyrics.width > 0);

        // 3. Narrow (60x20): Auto-hides Sidebar AND Lyrics, keeps Main ONLY (never orphan Lyrics!).
        let mut term = Terminal::new(TestBackend::new(60, 20)).unwrap();
        term.draw(|f| { areas = draw(f, &app, &snap, 0.8); }).unwrap();
        assert!(areas.sidebar_auto_hidden);
        assert_eq!(areas.sidebar.width, 0);
        assert_eq!(areas.lyrics.width, 0);
        assert!(areas.main.width > 0);

        // Persisted user preferences must NEVER be mutated by auto-hide!
        assert!(app.show_lyrics);
        assert_eq!(app.sidebar_width, 26);

        // 4. Overlay drawer renders on top when open at Narrow width.
        app.open_sidebar_drawer();
        let mut term = Terminal::new(TestBackend::new(60, 20)).unwrap();
        term.draw(|f| { areas = draw(f, &app, &snap, 0.8); }).unwrap();
        assert!(areas.sidebar_drawer.width > 0 && areas.sidebar_drawer.width <= 36);
        assert_eq!(areas.sidebar, areas.sidebar_drawer);

        // 5. Tiny (32x10): shows centered "窗口过小" hint without panicking.
        let mut term = Terminal::new(TestBackend::new(32, 10)).unwrap();
        term.draw(|f| { areas = draw(f, &app, &snap, 0.8); }).unwrap();
        let tiny_text = buffer_text_compact(term.backend().buffer());
        assert!(tiny_text.contains("窗口过小"), "tiny terminal should show hint, got: {:?}", tiny_text);
    }

    #[test]
    fn v181_local_topbar_blue_folder_clean_dock_and_folder_picker() {
        let mut app = AppState::default();
        app.provider_filter = ProviderFilter::Local;
        app.now_playing = Some(sonata_core::Track {
            provider: sonata_core::ProviderId::Local,
            id: "/tmp/a.flac".into(),
            title: "阿怪".into(),
            artists: vec!["陈奕迅".into()],
            album: "专辑".into(),
            album_id: None,
            duration_ms: 314_000,
            cover_url: None,
            extra: Default::default(),
        });
        let snap = AudioSnapshot::default();
        let mut term = Terminal::new(TestBackend::new(120, 32)).unwrap();
        term.draw(|f| { draw(f, &app, &snap, 0.58); }).unwrap();
        let text = buffer_text_compact(term.backend().buffer());
        assert!(text.contains("本地音乐"), "Top-right badge must show 本地音乐 when Local provider is active");
        let row0: String = (0..120).map(|x| term.backend().buffer()[(x, 0)].symbol()).collect::<String>().chars().filter(|c| !c.is_whitespace()).collect();
        assert!(row0.contains("本地音乐"), "Top-right badge on row 0 must show 本地音乐");
        assert!(!row0.contains("登录"), "Top-right on row 0 must NOT show 登录 when Local provider is active");
        assert!(!text.contains("♪阿怪"), "Bottom Now Playing bar must not show redundant ♪ after provider badge");
        assert!(text.contains("阿怪—陈奕迅"), "Bottom Now Playing bar must render title — artist cleanly");

        // Local badge uses classic folder blue (normal) and deeper blue (selected)
        let normal_badge = provider_badge_span(sonata_core::ProviderId::Local, IconStyle::NerdFont, &app.theme);
        assert_eq!(normal_badge.style.fg, Some(Color::Rgb(88, 166, 255)));
        let sel_badge = badge_fg_on_selected(sonata_core::ProviderId::Local, normal_badge.style.bg(app.theme.sel_bg));
        assert_eq!(sel_badge.fg, Some(Color::Rgb(29, 78, 216)));

        // FolderPickerState multi-select and occlusion
        let tmp = std::env::temp_dir().join(format!("sonata_fp_test_{}", std::process::id()));
        let d1 = tmp.join("alpha");
        let d2 = tmp.join("beta");
        let _ = std::fs::create_dir_all(&d1);
        let _ = std::fs::create_dir_all(&d2);
        let mut fp = crate::app::FolderPickerState::open(tmp.clone());
        assert_eq!(fp.entries.len(), 2);
        fp.toggle_select_and_advance();
        assert_eq!(fp.selected.len(), 1);
        assert_eq!(fp.cursor, 1);
        assert_eq!(fp.selected_or_current(), vec![d1]);
        let _ = std::fs::remove_dir_all(&tmp);
    }


    #[test]
    fn v183_nf_legend_topbar_source_modal_and_zero_kitty_escapes() {
        let snap = AudioSnapshot::default();
        for (prov, expected_name, expect_login) in [
            (ProviderFilter::KugouLite, "酷狗概念版", true),
            (ProviderFilter::Netease, "网易云音乐", true),
            (ProviderFilter::Local, "本地音乐", false),
        ] {
            let mut app = AppState::default();
            app.provider_filter = prov;
            app.icon_style = IconStyle::NerdFont;
            let mut term = Terminal::new(TestBackend::new(120, 32)).unwrap();
            term.draw(|f| { draw(f, &app, &snap, 0.5); }).unwrap();
            let row0: String = (0..120)
                .map(|x| term.backend().buffer()[(x, 0)].symbol())
                .collect::<String>()
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            assert!(row0.contains(expected_name), "Top bar must show {} for {:?}", expected_name, prov);
            assert_eq!(row0.contains("登录"), expect_login, "Top bar 登录 mismatch for {:?}", prov);
            assert!(!row0.contains("\x1b_G"), "Must never emit Kitty graphics escapes");
        }

        // Source switcher modal shows all 3 providers with distinct NF icons + names
        let mut app = AppState::default();
        app.show_source_modal = true;
        app.icon_style = IconStyle::NerdFont;
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| { draw(f, &app, &snap, 0.5); }).unwrap();
        let text = buffer_text_compact(term.backend().buffer());
        assert!(text.contains("酷狗概念版") && text.contains("网易云音乐") && text.contains("本地音乐"));
        assert!(text.contains("\u{f0c0a}酷狗概念版"), "Kugou circle-K NF icon + name missing in source modal");
        let b_k = provider_badge_span(sonata_core::ProviderId::KugouLite, IconStyle::NerdFont, &app.theme);
        assert_eq!(b_k.content.chars().count(), 2, "Badge must be compact 2-cell slot (icon + 1 space)");
        assert_eq!(b_k.content.as_ref(), "\u{f0c0a} ");
        let b_mixed = custom_playlist_badge_span(&[], IconStyle::NerdFont, &app.theme);
        assert_eq!(b_mixed.content.as_ref(), "\u{f0cb8} ", "Mixed/empty custom playlist must use nf-md-playlist_music");
        assert_ne!(b_mixed.content.trim(), "\u{f0cb}", "Custom playlist icon must differ from Queue button icon");
        assert!(text.contains("\u{f001}"), "NetEase note NF icon missing in source modal");
        assert!(text.contains("\u{f07b}"), "Local folder NF icon missing in source modal");
        assert!(!text.contains("\x1b_G"), "Must never emit Kitty graphics escapes");
    }

    #[test]
    fn v198_settings_modal_icons_spacing_label_and_footer() {
        let mut app = AppState::default();
        app.show_cache_modal = true;
        app.kugou_vip_status = Some("今日已领·已升级".into());
        app.cache_stats = Some(sonata_core::CacheStats {
            path: std::path::PathBuf::from("/tmp/cache"),
            audio_count: 12,
            lyrics_count: 8,
            total_bytes: 45_000_000,
            cap_bytes: 4 * 1024 * 1024 * 1024,
        });

        for style in [IconStyle::NerdFont, IconStyle::Unicode] {
            app.icon_style = style;
            for (w, h) in [(100u16, 36u16), (44u16, 28u16)] {
                let backend = TestBackend::new(w, h);
                let mut terminal = Terminal::new(backend).unwrap();
                let mut areas = LayoutAreas::default();
                let snap = AudioSnapshot::default();
                terminal
                    .draw(|f| {
                        areas = draw(f, &app, &snap, 0.8);
                    })
                    .unwrap();
                let buf = terminal.backend().buffer();
                let row_text = |rect: Rect| -> String {
                    let mut out = String::new();
                    let mut x = rect.x;
                    let end = rect.x + rect.width;
                    while x < end {
                        let sym = buf[(x, rect.y)].symbol();
                        out.push_str(sym);
                        x = x.saturating_add(sym.width().max(1) as u16);
                    }
                    out
                };

                let checks = [
                    (0usize, "[t]", "自动"),
                    (1usize, "[i]", short_icon_style_label(style)),
                    (2usize, "[g]", "开"),
                    (3usize, "[f]", "开"),
                    (6usize, "[v]", "开"),
                    (5usize, "[←/→]", "4 GB"),
                    (4usize, "[x]", "清理"),
                ];
                // Verify Action 4 label renamed to 清理缓存
                let clear_text = row_text(areas.cache_modal_actions[4]);
                assert!(
                    clear_text.contains("清理缓存"),
                    "Action 4 must be labeled 清理缓存, got: {:?}",
                    clear_text
                );
                // Verify verified NF v3 codepoints for palette, image, and crown
                if style == IconStyle::NerdFont {
                    assert_eq!(setting_row_icon(0, style), "\u{f03d8}");
                    assert_eq!(setting_row_icon(2, style), "\u{f02e9}");
                    assert_eq!(setting_row_icon(6, style), "\u{f01a5}");
                }
                // Verify footer is concise and never truncated with "..."
                let footer_y = areas.cache_modal.y + areas.cache_modal.height.saturating_sub(1);
                let footer_text = row_text(Rect::new(areas.cache_modal.x, footer_y, areas.cache_modal.width, 1));
                if w >= 80 {
                    assert!(
                        !footer_text.contains("...") && !footer_text.contains('…'),
                        "Settings footer must not truncate at {}x{}: {:?}",
                        w, h, footer_text
                    );
                }
                assert!(
                    footer_text.contains("酷狗VIP: 今日已领"),
                    "Settings footer must show dynamic detail/status at {}x{}: {:?}",
                    w, h, footer_text
                );
                // Verify 1 blank line immediately below 清理缓存 followed directly by 本地音乐目录
                if h >= 30 {
                    let below_y = areas.cache_modal_actions[4].y + 1;
                    let below_text = row_text(Rect::new(
                        areas.cache_modal.x + 1,
                        below_y,
                        areas.cache_modal.width.saturating_sub(2),
                        1,
                    ));
                    assert!(
                        below_text.trim().is_empty(),
                        "Expected blank breathing line below 清理缓存, got: {:?}",
                        below_text
                    );
                    let dir_line = row_text(Rect::new(
                        areas.cache_modal.x + 1,
                        below_y + 1,
                        areas.cache_modal.width.saturating_sub(2),
                        1,
                    ));
                    assert!(
                        dir_line.contains("本地音乐目录"),
                        "Expected 本地音乐目录 right after blank line, got: {:?}",
                        dir_line
                    );
                }
                for (idx, hotkey, val) in checks {
                    let r = areas.cache_modal_actions[idx];
                    assert!(r.width > 0, "action {} must be visible at {}x{}", idx, w, h);
                    let text = row_text(r);
                    let icon = setting_row_icon(idx, style);
                    assert!(
                        text.contains(icon),
                        "row {} missing icon {:?} at {}x{} ({:?}): {:?}",
                        idx, icon, w, h, style, text
                    );
                    assert!(
                        text.contains(hotkey),
                        "row {} clipped hotkey {} at {}x{}: {:?}",
                        idx, hotkey, w, h, text
                    );
                    assert!(
                        text.contains(val),
                        "row {} clipped value {} at {}x{}: {:?}",
                        idx, val, w, h, text
                    );
                    // Must have at least 1 space gap between hotkey and right-aligned value
                    let after_hk = text.split(hotkey).nth(1).unwrap_or("");
                    assert!(
                        after_hk.starts_with(' '),
                        "row {} missing gap after {} at {}x{}: {:?}",
                        idx, hotkey, w, h, text
                    );
                }
            }
        }
    }
}
