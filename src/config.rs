//! Settings file: %APPDATA%\Resobar\config.toml
//!
//! Created on first run. Edit it by hand (or via the bar's right-click menu →
//! "Open config file"), then choose "Reload config".

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Icon size in logical pixels (32–72). Tiles are 14px larger.
    pub icon_size: f32,
    /// Tile shape: rounded, circle, square, hexagon or leaf.
    pub shape: String,
    /// Icon style: color (original), mono (white), accent, or line (line
    /// icons where there's one for the app).
    pub icon_style: String,
    /// Line icon color: app (each app's own color), white, accent, or a hex color.
    pub line_color: String,
    /// Line icon colors chosen by hand, by app name (lower case): hex colors.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub line_tints: std::collections::BTreeMap<String, String>,
    /// Line icons chosen by hand, by app name (lower case): an icon name, or
    /// "none" to keep the app's own icon.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub line_icons: std::collections::BTreeMap<String, String>,
    /// Start button icon: spark, constellation, orbit, bloom, compass or bolt.
    pub start_icon: String,
    /// Take the bar color and accent from the desktop wallpaper.
    pub match_wallpaper: bool,
    /// Accent color (Start button, focus marker, top glow).
    pub accent: String,
    /// Bar background color.
    pub bar_color: String,
    /// Start button position: far-left, left-of-icons or right-of-icons.
    pub start_position: String,
    /// Pinned icons: center or left.
    pub icon_align: String,
    /// The launcher's size if you've resized it (logical pixels: width, height).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher_size: Option<[f32; 2]>,
    /// Where the launcher opens: above-start or center (middle of the screen).
    pub launcher_position: String,
    /// Highlight for apps asking for attention (hex color).
    pub attention: String,
    /// How bar icons react to the pointer: lift, grow, highlight or none.
    pub hover_effect: String,
    /// Show previews of an app's windows when resting on its icon.
    pub window_previews: bool,
    /// Show what's playing (media pill and now-playing panel) by the tray.
    pub media_player: bool,
    /// How windows are drawn: software (CPU, lighter) or gpu. Blur always
    /// uses gpu.
    pub renderer: String,
    /// bar (full width along the bottom) or dock (floating, sized to its icons).
    pub bar_style: String,
    /// Blur behind the bar: off, light or strong.
    pub blur: String,
    /// Slide the bar away until the pointer reaches the bottom edge.
    pub auto_hide: bool,
    /// Icons swell under the pointer, neighbors a little.
    pub magnify: bool,
    /// Tile color: default, or app (each tile filled with its app's color).
    pub tile_color: String,
    /// Clock: show seconds, wrap in [brackets], show the date, font ("" for
    /// the usual), and its color (hex, "" for the bar's text color).
    pub clock_seconds: bool,
    pub clock_brackets: bool,
    pub clock_date: bool,
    pub clock_font: String,
    pub clock_color: String,
    /// One color for all the bar's text and tray icons (hex), "" for automatic.
    pub ink: String,
    /// Running-app indicator color (hex, "" for the usual) and a soft glow.
    pub indicator_color: String,
    pub indicator_glow: bool,
    /// Line icons: every other one in this color, and the focused app's in
    /// this one (hex, "" for none).
    pub line_color_alt: String,
    pub line_color_focus: String,
    /// A word in place of the Start glyph (">_"), "" for the glyph.
    pub start_text: String,
    /// The bar's top edge: default (a fine line), glow, or none.
    pub edge: String,
    /// The theme last picked, or "" for My look.
    pub theme: String,
    /// The picked theme has been changed by hand since.
    pub theme_edited: bool,
    /// Use a 24-hour clock.
    pub clock_24h: bool,
    /// The Windows key opens Resobar's launcher (false = Windows Start menu).
    pub windows_key: bool,
    /// Host the system tray (false = leave tray icons to Windows).
    pub system_tray: bool,
    /// Pinned apps, left to right.
    pub pinned: Vec<Pinned>,
    /// Apps pinned in the launcher (their "shell:AppsFolder\..." launch IDs).
    /// Left out = start with the apps pinned to the taskbar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher_pinned: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Pinned {
    /// Label shown in menus.
    pub name: String,
    /// The program's .exe. Used to match open windows and to pull the icon.
    pub path: String,
    /// What to run when clicked, if different from `path`
    /// (a .lnk shortcut, or "shell:AppsFolder\<AppID>" for Store apps).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<String>,
    /// Command-line arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<String>,
    /// Custom icon (SVG or PNG). Overrides the app's own icon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Recolor the custom icon (handy for single-color SVGs like Simple Icons).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint: Option<String>,
    /// The app's AppUserModelID, which tells apart apps that share one
    /// program, like web apps (PWAs) that run inside a browser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            icon_size: 46.0,
            shape: "rounded".into(),
            icon_style: "color".into(),
            line_color: "app".into(),
            line_tints: Default::default(),
            line_icons: Default::default(),
            start_icon: "spark".into(),
            match_wallpaper: false,
            accent: "#F5A524".into(),
            bar_color: "#0E121E".into(),
            start_position: "far-left".into(),
            icon_align: "center".into(),
            launcher_position: "above-start".into(),
            launcher_size: None,
            attention: "#FF8A4C".into(),
            hover_effect: "lift".into(),
            window_previews: true,
            media_player: false,
            renderer: "software".into(),
            bar_style: "bar".into(),
            blur: "off".into(),
            auto_hide: false,
            magnify: false,
            tile_color: "default".into(),
            clock_seconds: false,
            clock_brackets: false,
            clock_date: true,
            clock_font: String::new(),
            clock_color: String::new(),
            ink: String::new(),
            indicator_color: String::new(),
            indicator_glow: false,
            line_color_alt: String::new(),
            line_color_focus: String::new(),
            start_text: String::new(),
            edge: "default".into(),
            theme: String::new(),
            theme_edited: false,
            clock_24h: false,
            windows_key: true,
            system_tray: true,
            launcher_pinned: None,
            pinned: vec![Pinned {
                name: "File Explorer".into(),
                path: r"C:\Windows\explorer.exe".into(),
                launch: None,
                args: None,
                icon: None,
                tint: None,
                app_id: None,
            }],
        }
    }
}

pub fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Resobar")
}

pub fn path() -> PathBuf {
    dir().join("config.toml")
}

const HEADER: &str = "\
# Resobar settings.
# After editing, right-click an empty spot on the bar and choose \"Reload config\".
#
# windows_key: true = the Windows key opens Resobar's launcher
# system_tray: true = Resobar shows apps' tray icons (false = leave them to Windows)
# Most of these are easier to change in the Appearance window
# (right-click the bar, or Settings in the launcher).
#
# icon_size  : 32-72
# shape      : rounded, circle, square, hexagon, leaf
# icon_style : color, mono, accent
# start_icon : spark, constellation, orbit, bloom, compass, bolt
# colors     : \"#RRGGBB\"
#
# Each [[pinned]] app needs a name and a path to its .exe.
# Optional: launch (shortcut or shell:AppsFolder\\AppID), args, icon (SVG/PNG), tint.

";

impl Config {
    /// Loads the config, creating it on first run. `seed` provides pinned apps
    /// for a brand-new config (imported from the Windows taskbar's pins).
    pub fn load_or_create(seed: impl FnOnce() -> Vec<Pinned>) -> Config {
        let p = path();
        match std::fs::read_to_string(&p) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(cfg) => cfg.clamped(),
                Err(e) => {
                    eprintln!("config.toml has an error, using defaults for now: {e}");
                    Config::default()
                }
            },
            Err(_) => {
                let mut cfg = Config::default();
                let seeded = seed();
                if !seeded.is_empty() {
                    cfg.pinned = seeded;
                }
                cfg.save();
                cfg
            }
        }
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(dir());
        if let Ok(body) = toml::to_string_pretty(self) {
            let _ = std::fs::write(path(), format!("{HEADER}{body}"));
        }
    }

    fn clamped(mut self) -> Self {
        self.icon_size = self.icon_size.clamp(32.0, 72.0);
        if !crate::style::SHAPES.contains(&self.shape.as_str()) {
            self.shape = "rounded".into();
        }
        if !crate::style::STYLES.contains(&self.icon_style.as_str()) {
            self.icon_style = "color".into();
        }
        self
    }
}

/// Parses "#RRGGBB" or "#RRGGBBAA" into a Slint color.
pub fn color(hex: &str, fallback: slint::Color) -> slint::Color {
    let h = hex.trim().trim_start_matches('#');
    let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
    match h.len() {
        6 => match (byte(0), byte(2), byte(4)) {
            (Some(r), Some(g), Some(b)) => slint::Color::from_rgb_u8(r, g, b),
            _ => fallback,
        },
        8 => match (byte(0), byte(2), byte(4), byte(6)) {
            (Some(r), Some(g), Some(b), Some(a)) => slint::Color::from_argb_u8(a, r, g, b),
            _ => fallback,
        },
        _ => fallback,
    }
}
