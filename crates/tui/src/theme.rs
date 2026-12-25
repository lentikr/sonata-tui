use ratatui::style::Color;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use sonata_core::ThemeMode;

/// Full dynamic palette powering sonata-tui's modern corner-bracket layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub accent: Color,
    pub accent_dim: Color,
    pub text: Color,
    pub text_muted: Color,
    pub border_dim: Color,
    pub border_focus: Color,
    pub sel_bg: Color,
    pub sel_fg: Color,
    pub hover_bg: Color,
    pub surface_dim: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self::default_mint()
    }
}

impl Theme {
    /// Smooth linear RGB interpolation between two colors (`t` clamped to `0.0..=1.0`).
    /// Falls back cleanly to `a` (or `b` at `t >= 0.5`) when either color is non-RGB ANSI.
    pub fn mix_color(a: Color, b: Color, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        match (a, b) {
            (Color::Rgb(ar, ag, ab), Color::Rgb(br, bg, bb)) => Color::Rgb(
                (ar as f32 + (br as f32 - ar as f32) * t).round().clamp(0.0, 255.0) as u8,
                (ag as f32 + (bg as f32 - ag as f32) * t).round().clamp(0.0, 255.0) as u8,
                (ab as f32 + (bb as f32 - ab as f32) * t).round().clamp(0.0, 255.0) as u8,
            ),
            _ => if t < 0.5 { a } else { b },
        }
    }

    /// Continuous 3-stop vertical spectrum gradient derived from the active theme
    /// (`accent_dim` -> `accent` -> bright `accent`/`text` highlight).
    pub fn spectrum_gradient(&self, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        let tip = Self::mix_color(self.accent, self.text, 0.55);
        if t < 0.55 {
            Self::mix_color(self.accent_dim, self.accent, t / 0.55)
        } else {
            Self::mix_color(self.accent, tip, (t - 0.55) / 0.45)
        }
    }

    /// Continuous 4-stop radial/hill gradient inspired by Tune (`text` -> `accent` -> `accent_dim` -> subtle edge).
    pub fn radial_gradient(&self, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        let outer = Self::mix_color(self.accent_dim, self.surface_dim, 0.25);
        if t < 0.30 {
            Self::mix_color(self.text, self.accent, t / 0.30)
        } else if t < 0.65 {
            Self::mix_color(self.accent, self.accent_dim, (t - 0.30) / 0.35)
        } else {
            Self::mix_color(self.accent_dim, outer, (t - 0.65) / 0.35)
        }
    }

    /// Built-in Mint/Emerald palette matching sonata-tui's classic aesthetic.
    pub const fn default_mint() -> Self {
        Self {
            accent: Color::Rgb(110, 231, 183),      // emerald-300 / mint
            accent_dim: Color::Rgb(52, 168, 128),   // muted emerald
            text: Color::Rgb(226, 238, 232),        // soft crisp white-mint
            text_muted: Color::Rgb(130, 148, 140),  // slate muted
            border_dim: Color::Rgb(58, 76, 68),     // subtle corner brackets
            border_focus: Color::Rgb(110, 231, 183),
            sel_bg: Color::Rgb(110, 231, 183),      // high-contrast solid accent bar
            sel_fg: Color::Rgb(14, 24, 20),         // dark ink on accent bar
            hover_bg: Color::Rgb(46, 76, 62),       // clearly visible hover tint
            surface_dim: Color::Rgb(24, 34, 30),    // progress track / inactive pills
        }
    }

    /// Follow standard 16-color terminal ANSI palette.
    pub const fn ansi() -> Self {
        Self {
            accent: Color::Cyan,
            accent_dim: Color::Green,
            text: Color::Reset,
            text_muted: Color::DarkGray,
            border_dim: Color::DarkGray,
            border_focus: Color::Cyan,
            sel_bg: Color::Cyan,
            sel_fg: Color::Black,
            hover_bg: Color::Indexed(238),
            surface_dim: Color::Indexed(235),
        }
    }

    /// Parse `#RRGGBB` or `RRGGBB` into `(r, g, b)`.
    pub fn parse_hex(raw: &str) -> Option<(u8, u8, u8)> {
        let s = raw.trim().trim_start_matches('#');
        if s.len() != 6 {
            return None;
        }
        let r = u8::from_str_radix(&s[0..2], 16).ok()?;
        let g = u8::from_str_radix(&s[2..4], 16).ok()?;
        let b = u8::from_str_radix(&s[4..6], 16).ok()?;
        Some((r, g, b))
    }

    fn blend(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> Color {
        let clamp = t.clamp(0.0, 1.0);
        let r = (a.0 as f32 + (b.0 as f32 - a.0 as f32) * clamp).round() as u8;
        let g = (a.1 as f32 + (b.1 as f32 - a.1 as f32) * clamp).round() as u8;
        let bl = (a.2 as f32 + (b.2 as f32 - a.2 as f32) * clamp).round() as u8;
        Color::Rgb(r, g, bl)
    }

    fn luminance(rgb: (u8, u8, u8)) -> f32 {
        0.299 * rgb.0 as f32 + 0.587 * rgb.1 as f32 + 0.114 * rgb.2 as f32
    }

    fn hover_color(bg: (u8, u8, u8), fg: (u8, u8, u8), accent: (u8, u8, u8)) -> Color {
        if (Self::luminance(accent) - Self::luminance(bg)).abs() < 40.0 {
            Self::blend(bg, fg, 0.20)
        } else {
            Self::blend(bg, accent, 0.28)
        }
    }

    fn contrast_fg(rgb: (u8, u8, u8)) -> Color {
        // Perceived luminance (ITU-R BT.709)
        let lum = 0.2126 * rgb.0 as f32 + 0.7152 * rgb.1 as f32 + 0.0722 * rgb.2 as f32;
        if lum > 145.0 {
            Color::Rgb(16, 18, 20)
        } else {
            Color::Rgb(245, 247, 250)
        }
    }

    fn build_from_rgb(bg: (u8, u8, u8), fg: (u8, u8, u8), accent: (u8, u8, u8)) -> Self {
        Self {
            accent: Color::Rgb(accent.0, accent.1, accent.2),
            accent_dim: Self::blend(bg, accent, 0.62),
            text: Color::Rgb(fg.0, fg.1, fg.2),
            text_muted: Self::blend(bg, fg, 0.56),
            border_dim: Self::blend(bg, fg, 0.24),
            border_focus: Color::Rgb(accent.0, accent.1, accent.2),
            sel_bg: Color::Rgb(accent.0, accent.1, accent.2),
            sel_fg: Self::contrast_fg(accent),
            hover_bg: Self::hover_color(bg, fg, accent),
            surface_dim: Self::blend(bg, fg, 0.08),
        }
    }

    /// Optional custom JSON theme override (`~/.config/sonata-tui/theme.json`).
    pub fn parse_override_json(raw: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(raw).ok()?;
        let obj = v.as_object()?;
        let get_hex = |k: &str| obj.get(k).and_then(|x| x.as_str()).and_then(Self::parse_hex);
        let accent = get_hex("accent")?;
        let bg = get_hex("bg").or_else(|| get_hex("background")).unwrap_or((18, 22, 20));
        let fg = get_hex("fg").or_else(|| get_hex("text")).unwrap_or((230, 236, 232));
        let mut theme = Self::build_from_rgb(bg, fg, accent);
        if let Some(c) = get_hex("accent_dim") {
            theme.accent_dim = Color::Rgb(c.0, c.1, c.2);
        }
        if let Some(c) = get_hex("text_muted") {
            theme.text_muted = Color::Rgb(c.0, c.1, c.2);
        }
        if let Some(c) = get_hex("border_dim") {
            theme.border_dim = Color::Rgb(c.0, c.1, c.2);
        }
        if let Some(c) = get_hex("border_focus") {
            theme.border_focus = Color::Rgb(c.0, c.1, c.2);
        }
        if let Some(c) = get_hex("sel_bg") {
            theme.sel_bg = Color::Rgb(c.0, c.1, c.2);
        }
        if let Some(c) = get_hex("sel_fg") {
            theme.sel_fg = Color::Rgb(c.0, c.1, c.2);
        }
        if let Some(c) = get_hex("hover_bg") {
            theme.hover_bg = Color::Rgb(c.0, c.1, c.2);
        }
        if let Some(c) = get_hex("surface_dim") {
            theme.surface_dim = Color::Rgb(c.0, c.1, c.2);
        }
        Some(theme)
    }

    /// Parse pywal / DMS JSON (`~/.cache/wal/dank-pywalfox.json` or `colors.json`).
    pub fn parse_pywal_json(raw: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(raw).ok()?;
        let special = v.get("special")?;
        let colors = v.get("colors")?;
        let bg = special
            .get("background")
            .and_then(|x| x.as_str())
            .and_then(Self::parse_hex)
            .unwrap_or((18, 22, 24));
        let fg = special
            .get("foreground")
            .and_then(|x| x.as_str())
            .and_then(Self::parse_hex)
            .unwrap_or((232, 236, 240));
        // Prefer bright, harmonious accents generated by DMS / Matugen.
        let accent = ["color4", "color6", "color2", "color12", "color14", "color1"]
            .iter()
            .find_map(|k| colors.get(*k).and_then(|x| x.as_str()).and_then(Self::parse_hex))?;
        Some(Self::build_from_rgb(bg, fg, accent))
    }

    /// Parse GTK 3/4 DMS CSS (`@define-color accent_color #...;`).
    pub fn parse_gtk_css(raw: &str) -> Option<Self> {
        let mut map: HashMap<String, (u8, u8, u8)> = HashMap::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if !trimmed.starts_with("@define-color ") {
                continue;
            }
            let rest = trimmed.trim_start_matches("@define-color ").trim_end_matches(';');
            let mut parts = rest.split_whitespace();
            if let (Some(name), Some(val)) = (parts.next(), parts.next()) {
                if let Some(rgb) = Self::parse_hex(val) {
                    map.insert(name.to_string(), rgb);
                }
            }
        }
        let accent = map
            .get("accent_color")
            .or_else(|| map.get("accent_bg_color"))
            .or_else(|| map.get("theme_selected_bg_color"))
            .copied()?;
        let bg = map
            .get("window_bg_color")
            .or_else(|| map.get("view_bg_color"))
            .copied()
            .unwrap_or((18, 22, 24));
        let fg = map
            .get("window_fg_color")
            .or_else(|| map.get("view_fg_color"))
            .copied()
            .unwrap_or((232, 236, 240));
        Some(Self::build_from_rgb(bg, fg, accent))
    }

    /// Parse Qt6ct Matugen INI (`[ColorScheme]` `active_colors=...`).
    pub fn parse_qt6ct_conf(raw: &str) -> Option<Self> {
        let mut in_scheme = false;
        let mut active_line: Option<&str> = None;
        for line in raw.lines() {
            let t = line.trim();
            if t.starts_with('[') && t.ends_with(']') {
                in_scheme = t.eq_ignore_ascii_case("[ColorScheme]");
                continue;
            }
            if in_scheme && t.starts_with("active_colors=") {
                active_line = Some(t.trim_start_matches("active_colors="));
                break;
            }
        }
        let items: Vec<(u8, u8, u8)> = active_line?
            .split(',')
            .filter_map(|p| {
                let hex = p.trim();
                // Qt6ct can store #AARRGGBB (8 hex) or #RRGGBB (6 hex)
                let clean = hex.trim_start_matches('#');
                if clean.len() == 8 {
                    Self::parse_hex(&clean[2..8])
                } else {
                    Self::parse_hex(clean)
                }
            })
            .collect();
        // Standard QPalette roles: 0=WindowText, 9=Base/Bg, 12=Highlight/Accent
        let fg = items.first().copied().unwrap_or((232, 236, 240));
        let bg = items.get(9).or_else(|| items.get(1)).copied().unwrap_or((18, 22, 24));
        let accent = items.get(12).copied()?;
        Some(Self::build_from_rgb(bg, fg, accent))
    }

    /// Parse Noctalia v5 theme JSON.
    /// Supports both:
    /// 1) Flat semantic Material role keys (`primary`, `on_primary`, `secondary`,
    ///    `surface`, `on_surface`, `surface_variant`, `on_surface_variant`,
    ///    `outline`, `hover`, `on_hover`, `error`).
    /// 2) Noctalia v5 palette JSON keys (`mPrimary`, `mOnPrimary`, `mSecondary`,
    ///    `mSurface`, `mOnSurface`, `mSurfaceVariant`, `mOnSurfaceVariant`,
    ///    `mOutline`, `mHover`, `mOnHover`, `mError`), including optional
    ///    `dark` / `light` nesting.
    pub fn parse_noctalia_json(raw: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(raw).ok()?;
        let root = v.as_object()?;
        let has_primary = |m: &serde_json::Map<String, Value>| {
            m.contains_key("primary") || m.contains_key("mPrimary")
        };
        let obj = if has_primary(root) {
            root
        } else {
            let prefer_light = root
                .get("mode")
                .and_then(|x| x.as_str())
                .is_some_and(|m| m.eq_ignore_ascii_case("light"));
            let order = if prefer_light { ["light", "dark"] } else { ["dark", "light"] };
            order
                .iter()
                .find_map(|k| root.get(*k).and_then(|x| x.as_object()).filter(|m| has_primary(m)))?
        };
        let get_hex = |k1: &str, k2: &str| {
            obj.get(k1)
                .or_else(|| obj.get(k2))
                .and_then(|x| x.as_str())
                .and_then(Self::parse_hex)
        };
        let accent = get_hex("primary", "mPrimary")?;
        let bg = get_hex("surface", "mSurface").unwrap_or((18, 22, 24));
        let fg = get_hex("on_surface", "mOnSurface").unwrap_or((232, 236, 240));
        let mut theme = Self::build_from_rgb(bg, fg, accent);

        if let Some(c) = get_hex("on_primary", "mOnPrimary") {
            if (Self::luminance(c) - Self::luminance(accent)).abs() >= 60.0 {
                theme.sel_fg = Color::Rgb(c.0, c.1, c.2);
            }
        }
        if let Some(c) = get_hex("secondary", "mSecondary") {
            theme.accent_dim = Color::Rgb(c.0, c.1, c.2);
        }
        if let Some(c) = get_hex("surface_variant", "mSurfaceVariant") {
            theme.surface_dim = Color::Rgb(c.0, c.1, c.2);
        }
        if let Some(c) = get_hex("on_surface_variant", "mOnSurfaceVariant") {
            if (Self::luminance(c) - Self::luminance(bg)).abs() >= 35.0 {
                theme.text_muted = Color::Rgb(c.0, c.1, c.2);
            }
        }
        if let Some(c) = get_hex("outline", "mOutline") {
            theme.border_dim = Color::Rgb(c.0, c.1, c.2);
        }
        if let Some(c) = get_hex("hover", "mHover") {
            if (Self::luminance(c) - Self::luminance(bg)).abs() >= 10.0 {
                theme.hover_bg = Color::Rgb(c.0, c.1, c.2);
            }
        }
        Some(theme)
    }

    /// Candidate Noctalia v5 theme files in priority order.
    pub fn noctalia_candidates() -> Vec<(PathBuf, &'static str)> {
        let mut list = Vec::new();
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            let xdg = xdg.trim();
            if !xdg.is_empty() {
                list.push((
                    PathBuf::from(xdg).join("sonata-tui").join("noctalia-colors.json"),
                    "Noctalia v5 (noctalia-colors.json)",
                ));
            }
        }
        if let Some(cfg) = dirs::config_dir() {
            let p = cfg.join("sonata-tui").join("noctalia-colors.json");
            if !list.iter().any(|(existing, _)| existing == &p) {
                list.push((p, "Noctalia v5 (noctalia-colors.json)"));
            }
        }
        if let Ok(noctalia_cfg) = std::env::var("NOCTALIA_CONFIG_HOME") {
            let noctalia_cfg = noctalia_cfg.trim();
            if !noctalia_cfg.is_empty() {
                list.push((
                    PathBuf::from(noctalia_cfg).join("colors.json"),
                    "Noctalia v5 (colors.json)",
                ));
            }
        }
        if let Some(cfg) = dirs::config_dir() {
            let p = cfg.join("noctalia").join("colors.json");
            if !list.iter().any(|(existing, _)| existing == &p) {
                list.push((p, "Noctalia v5 (colors.json)"));
            }
        }
        list
    }

    /// Attempts to load live colors from Noctalia v5, falling back to Mint.
    pub fn load_noctalia() -> (Self, String, Option<(PathBuf, SystemTime)>) {
        Self::load_noctalia_from(&Self::noctalia_candidates())
    }

    fn load_noctalia_from(candidates: &[(PathBuf, &'static str)]) -> (Self, String, Option<(PathBuf, SystemTime)>) {
        for (path, label) in candidates {
            if !path.exists() {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(path) {
                if let Some(theme) = Self::parse_noctalia_json(&raw) {
                    let mtime = std::fs::metadata(path)
                        .and_then(|m| m.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    return (theme, (*label).to_string(), Some((path.clone(), mtime)));
                }
            }
        }
        (Self::default_mint(), "薄荷绿 (Noctalia 未配置)".to_string(), None)
    }

    /// Candidate DMS / Matugen theme files in priority order.
    pub fn dux_shell_candidates() -> Vec<(PathBuf, &'static str)> {
        let mut list = Vec::new();
        if let Some(cfg) = dirs::config_dir() {
            list.push((cfg.join("sonata-tui").join("theme.json"), "theme.json"));
        }
        if let Some(cache) = dirs::cache_dir() {
            list.push((cache.join("wal").join("dank-pywalfox.json"), "dux shell (pywalfox)"));
            list.push((cache.join("wal").join("colors.json"), "dux shell (colors.json)"));
        }
        if let Some(cfg) = dirs::config_dir() {
            list.push((cfg.join("gtk-3.0").join("dank-colors.css"), "dux shell (gtk3)"));
            list.push((cfg.join("gtk-4.0").join("dank-colors.css"), "dux shell (gtk4)"));
            list.push((cfg.join("qt6ct").join("colors").join("matugen.conf"), "dux shell (matugen)"));
        }
        list
    }

    pub fn load_from_path(path: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(path).ok()?;
        let fname = path.file_name()?.to_string_lossy().to_lowercase();
        if fname == "theme.json" {
            Self::parse_override_json(&raw)
        } else if fname.contains("noctalia") {
            Self::parse_noctalia_json(&raw)
        } else if fname == "colors.json" {
            Self::parse_noctalia_json(&raw).or_else(|| Self::parse_pywal_json(&raw))
        } else if fname.ends_with(".json") {
            Self::parse_pywal_json(&raw)
        } else if fname.ends_with(".css") {
            Self::parse_gtk_css(&raw)
        } else if fname.ends_with(".conf") {
            Self::parse_qt6ct_conf(&raw)
        } else {
            None
        }
    }

    /// Attempts to load live colors from dux shell (DMS), falling back to Mint.
    pub fn load_dux_shell() -> (Self, String, Option<(PathBuf, SystemTime)>) {
        for (path, label) in Self::dux_shell_candidates() {
            if !path.exists() {
                continue;
            }
            if let Some(theme) = Self::load_from_path(&path) {
                let mtime = std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                return (theme, label.to_string(), Some((path, mtime)));
            }
        }
        (Self::default_mint(), "薄荷绿 (默认回退)".to_string(), None)
    }

    /// Resolves active theme for the selected `ThemeMode`.
    pub fn resolve(mode: ThemeMode) -> (Self, String, Option<(PathBuf, SystemTime)>) {
        match mode {
            ThemeMode::Auto => Self::load_dux_shell(),
            ThemeMode::Noctalia => Self::load_noctalia(),
            ThemeMode::Mint => (Self::default_mint(), "薄荷绿 (内置)".to_string(), None),
            ThemeMode::Ansi => (Self::ansi(), "跟随终端 ANSI".to_string(), None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pywal_json_colors() {
        let sample = r##"{
            "special": { "background": "#101418", "foreground": "#e6edf3" },
            "colors": { "color4": "#58a6ff", "color6": "#39c5cf" }
        }"##;
        let t = Theme::parse_pywal_json(sample).expect("pywal parse should succeed");
        assert_eq!(t.accent, Color::Rgb(0x58, 0xa6, 0xff));
        assert_eq!(t.text, Color::Rgb(0xe6, 0xed, 0xf3));
        assert_eq!(t.border_focus, t.accent);
    }

    #[test]
    fn parses_gtk_dank_colors_css() {
        let sample = r#"
            @define-color window_bg_color #121619;
            @define-color window_fg_color #eceff4;
            @define-color accent_color #88c0d0;
        "#;
        let t = Theme::parse_gtk_css(sample).expect("gtk css parse should succeed");
        assert_eq!(t.accent, Color::Rgb(0x88, 0xc0, 0xd0));
        assert_eq!(t.text, Color::Rgb(0xec, 0xef, 0xf4));
    }

    #[test]
    fn parses_qt6ct_matugen_conf_and_falls_back_safely() {
        let bad = "not valid theme content";
        assert!(Theme::parse_pywal_json(bad).is_none());
        assert!(Theme::parse_gtk_css(bad).is_none());
        assert!(Theme::parse_qt6ct_conf(bad).is_none());
        assert!(Theme::parse_override_json(bad).is_none());

        let mint = Theme::default_mint();
        assert_eq!(mint.accent, Color::Rgb(110, 231, 183));
        let (ansi, _, _) = Theme::resolve(ThemeMode::Ansi);
        assert_eq!(ansi.accent, Color::Cyan);
    }

    #[test]
    fn v120_rgb_gradient_interpolation_is_smooth_and_clamped() {
        let theme = Theme::default_mint();
        let low = theme.spectrum_gradient(-0.5);
        let mid = theme.spectrum_gradient(0.5);
        let high = theme.spectrum_gradient(1.5);
        assert_eq!(low, theme.accent_dim);
        match (low, mid, high) {
            (Color::Rgb(r0, g0, b0), Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) => {
                assert!(r0 <= r1 && r1 <= r2, "red should rise monotonically");
                assert!(g0 <= g1 && g1 <= g2, "green should rise monotonically");
                assert!(b0 <= b1 && b1 <= b2, "blue should rise monotonically");
            }
            _ => panic!("expected RGB colors for default_mint"),
        }
        // ANSI fallback must never panic.
        assert_eq!(Theme::mix_color(Color::Cyan, Color::Green, 0.2), Color::Cyan);
        assert_eq!(Theme::mix_color(Color::Cyan, Color::Green, 0.8), Color::Green);
    }

    #[test]
    fn v190_parses_noctalia_flat_template_json() {
        let sample = r##"{
            "primary": "#a8c7fa",
            "on_primary": "#062e6f",
            "secondary": "#bcc7dc",
            "surface": "#111318",
            "on_surface": "#e2e2e9",
            "surface_variant": "#44474e",
            "on_surface_variant": "#c4c6d0",
            "outline": "#8e9099",
            "hover": "#282a2f",
            "on_hover": "#e2e2e9",
            "error": "#ffb4ab"
        }"##;
        let t = Theme::parse_noctalia_json(sample).expect("flat noctalia json should parse");
        assert_eq!(t.accent, Color::Rgb(0xa8, 0xc7, 0xfa));
        assert_eq!(t.sel_bg, Color::Rgb(0xa8, 0xc7, 0xfa));
        assert_eq!(t.sel_fg, Color::Rgb(0x06, 0x2e, 0x6f));
        assert_eq!(t.accent_dim, Color::Rgb(0xbc, 0xc7, 0xdc));
        assert_eq!(t.text, Color::Rgb(0xe2, 0xe2, 0xe9));
        assert_eq!(t.text_muted, Color::Rgb(0xc4, 0xc6, 0xd0));
        assert_eq!(t.border_dim, Color::Rgb(0x8e, 0x90, 0x99));
        assert_eq!(t.hover_bg, Color::Rgb(0x28, 0x2a, 0x2f));
        assert_eq!(t.surface_dim, Color::Rgb(0x44, 0x47, 0x4e));
    }

    #[test]
    fn v190_parses_noctalia_palette_m_keys_and_nested_modes() {
        let flat_m = r##"{
            "mPrimary": "#89b4fa",
            "mOnPrimary": "#11111b",
            "mSecondary": "#94e2d5",
            "mSurface": "#1e1e2e",
            "mOnSurface": "#cdd6f4",
            "mSurfaceVariant": "#313244",
            "mOnSurfaceVariant": "#a6adc8",
            "mOutline": "#585b70",
            "mHover": "#45475a",
            "mOnHover": "#cdd6f4",
            "mError": "#f38ba8"
        }"##;
        let t = Theme::parse_noctalia_json(flat_m).expect("m* noctalia json should parse");
        assert_eq!(t.accent, Color::Rgb(0x89, 0xb4, 0xfa));
        assert_eq!(t.sel_fg, Color::Rgb(0x11, 0x11, 0x1b));
        assert_eq!(t.hover_bg, Color::Rgb(0x45, 0x47, 0x5a));

        let nested = r##"{
            "mode": "dark",
            "dark": {
                "mPrimary": "#cba6f7",
                "mOnPrimary": "#11111b",
                "mSurface": "#181825",
                "mOnSurface": "#cdd6f4"
            },
            "light": {
                "mPrimary": "#8839ef",
                "mOnPrimary": "#eff1f5",
                "mSurface": "#eff1f5",
                "mOnSurface": "#4c4f69"
            }
        }"##;
        let td = Theme::parse_noctalia_json(nested).expect("nested dark noctalia json should parse");
        assert_eq!(td.accent, Color::Rgb(0xcb, 0xa6, 0xf7));

        let nested_light = nested.replace(r#""mode": "dark""#, r#""mode": "light""#);
        let tl = Theme::parse_noctalia_json(&nested_light).expect("nested light noctalia json should parse");
        assert_eq!(tl.accent, Color::Rgb(0x88, 0x39, 0xef));
    }

    #[test]
    fn v190_noctalia_missing_or_invalid_falls_back_to_mint() {
        let missing = vec![(PathBuf::from("/nonexistent/sonata-tui/noctalia-colors.json"), "Noctalia v5")];
        let (t, lbl, watch) = Theme::load_noctalia_from(&missing);
        assert_eq!(t, Theme::default_mint());
        assert!(lbl.contains("Noctalia"));
        assert!(watch.is_none());
        assert!(Theme::parse_noctalia_json("not json").is_none());
        assert!(Theme::parse_noctalia_json(r##"{"surface": "#111111"}"##).is_none());
    }
}
