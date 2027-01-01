//! Themes: a whole look (sizes, shapes, colors, bar style) saved under a
//! name, switched in one click. They leave your pins, per-app icons and
//! where things sit on the bar alone.

use serde::{Deserialize, Serialize};

use crate::config::Config;

/// Everything a theme sets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub icon_size: f32,
    pub shape: String,
    pub icon_style: String,
    pub line_color: String,
    pub start_icon: String,
    pub match_wallpaper: bool,
    pub accent: String,
    pub bar_color: String,
    pub hover_effect: String,
    pub bar_style: String,
    pub blur: String,
    pub auto_hide: bool,
    pub magnify: bool,
    pub tile_color: String,
    pub clock_24h: bool,
    pub clock_seconds: bool,
    pub clock_brackets: bool,
    pub clock_date: bool,
    pub clock_font: String,
    pub clock_color: String,
    pub ink: String,
    pub indicator_color: String,
    pub indicator_glow: bool,
    pub line_color_alt: String,
    pub line_color_focus: String,
    pub start_text: String,
    pub edge: String,
}

impl Default for Look {
    fn default() -> Self {
        Look::from(&Config::default())
    }
}

impl From<&Config> for Look {
    fn from(c: &Config) -> Self {
        Look {
            icon_size: c.icon_size,
            shape: c.shape.clone(),
            icon_style: c.icon_style.clone(),
            line_color: c.line_color.clone(),
            start_icon: c.start_icon.clone(),
            match_wallpaper: c.match_wallpaper,
            accent: c.accent.clone(),
            bar_color: c.bar_color.clone(),
            hover_effect: c.hover_effect.clone(),
            bar_style: c.bar_style.clone(),
            blur: c.blur.clone(),
            auto_hide: c.auto_hide,
            magnify: c.magnify,
            tile_color: c.tile_color.clone(),
            clock_24h: c.clock_24h,
            clock_seconds: c.clock_seconds,
            clock_brackets: c.clock_brackets,
            clock_date: c.clock_date,
            clock_font: c.clock_font.clone(),
            clock_color: c.clock_color.clone(),
            ink: c.ink.clone(),
            indicator_color: c.indicator_color.clone(),
            indicator_glow: c.indicator_glow,
            line_color_alt: c.line_color_alt.clone(),
            line_color_focus: c.line_color_focus.clone(),
            start_text: c.start_text.clone(),
            edge: c.edge.clone(),
        }
    }
}

impl Look {
    pub fn apply(&self, c: &mut Config) {
        c.icon_size = self.icon_size;
        c.shape = self.shape.clone();
        c.icon_style = self.icon_style.clone();
        c.line_color = self.line_color.clone();
        c.start_icon = self.start_icon.clone();
        c.match_wallpaper = self.match_wallpaper;
        c.accent = self.accent.clone();
        c.bar_color = self.bar_color.clone();
        c.hover_effect = self.hover_effect.clone();
        c.bar_style = self.bar_style.clone();
        c.blur = self.blur.clone();
        c.auto_hide = self.auto_hide;
        c.magnify = self.magnify;
        c.tile_color = self.tile_color.clone();
        c.clock_24h = self.clock_24h;
        c.clock_seconds = self.clock_seconds;
        c.clock_brackets = self.clock_brackets;
        c.clock_date = self.clock_date;
        c.clock_font = self.clock_font.clone();
        c.clock_color = self.clock_color.clone();
        c.ink = self.ink.clone();
        c.indicator_color = self.indicator_color.clone();
        c.indicator_glow = self.indicator_glow;
        c.line_color_alt = self.line_color_alt.clone();
        c.line_color_focus = self.line_color_focus.clone();
        c.start_text = self.start_text.clone();
        c.edge = self.edge.clone();
    }
}

pub struct Theme {
    pub name: &'static str,
    pub look: Look,
}

fn look(f: impl FnOnce(&mut Look)) -> Look {
    let mut l = Look::default();
    f(&mut l);
    l
}

/// The themes that come with Resobar.
pub fn builtins() -> Vec<Theme> {
    vec![
        Theme {
            name: "Paper",
            look: look(|l| {
                l.icon_size = 34.0;
                l.shape = "none".into();
                l.icon_style = "line".into();
                l.line_color = "#2A2A2A".into();
                l.start_icon = "orbit".into();
                l.match_wallpaper = false;
                l.accent = "#2A2A2A".into();
                l.bar_color = "#F6F5F1".into();
                l.hover_effect = "highlight".into();
                l.bar_style = "bar".into();
                l.blur = "off".into();
                l.auto_hide = false;
                l.magnify = false;
                l.tile_color = "default".into();
            }),
        },
        Theme {
            name: "Carnival",
            look: look(|l| {
                l.icon_size = 56.0;
                l.shape = "rounded".into();
                l.icon_style = "line".into();
                l.line_color = "app".into();
                l.start_icon = "bloom".into();
                l.match_wallpaper = false;
                l.accent = "#FFD23F".into();
                l.bar_color = "#2A0F3D".into();
                l.hover_effect = "lift".into();
                l.bar_style = "dock".into();
                l.blur = "off".into();
                l.auto_hide = false;
                l.magnify = true;
                l.tile_color = "app".into();
            }),
        },
        Theme {
            name: "Frost",
            look: look(|l| {
                l.icon_size = 46.0;
                l.shape = "none".into();
                l.icon_style = "line".into();
                l.line_color = "white".into();
                l.start_icon = "spark".into();
                l.match_wallpaper = false;
                l.accent = "#8FB8FF".into();
                l.bar_color = "#141A33".into();
                l.hover_effect = "highlight".into();
                l.bar_style = "dock".into();
                l.blur = "strong".into();
                l.auto_hide = true;
                l.magnify = true;
                l.tile_color = "default".into();
            }),
        },
        Theme {
            name: "Overdrive",
            look: look(|l| {
                l.icon_size = 46.0;
                l.shape = "hexagon".into();
                l.icon_style = "line".into();
                l.line_color = "#FF2E88".into();
                l.line_color_alt = "#00E5FF".into();
                l.start_icon = "bolt".into();
                l.match_wallpaper = false;
                l.accent = "#FF2E88".into();
                l.bar_color = "#07070B".into();
                l.hover_effect = "lift".into();
                l.bar_style = "bar".into();
                l.blur = "off".into();
                l.magnify = false;
                l.clock_font = "Cascadia Mono".into();
                l.clock_24h = true;
                l.clock_date = false;
                l.clock_color = "#00E5FF".into();
                l.indicator_color = "#00E5FF".into();
                l.indicator_glow = true;
                l.edge = "glow".into();
            }),
        },
        Theme {
            name: "Phosphor",
            look: look(|l| {
                l.icon_size = 38.0;
                l.shape = "square".into();
                l.icon_style = "line".into();
                l.line_color = "#33FF66".into();
                l.start_text = ">_".into();
                l.match_wallpaper = false;
                l.accent = "#33FF66".into();
                l.bar_color = "#010402".into();
                l.hover_effect = "highlight".into();
                l.bar_style = "bar".into();
                l.blur = "off".into();
                l.magnify = false;
                l.clock_font = "Cascadia Mono".into();
                l.clock_24h = true;
                l.clock_seconds = true;
                l.clock_brackets = true;
                l.clock_date = false;
                l.ink = "#33FF66".into();
                l.indicator_color = "#33FF66".into();
            }),
        },
        Theme {
            name: "Bayou",
            look: look(|l| {
                l.icon_size = 46.0;
                l.shape = "leaf".into();
                l.icon_style = "line".into();
                l.line_color = "#9FD4A8".into();
                l.line_color_focus = "#F2B84B".into();
                l.start_icon = "orbit".into();
                l.match_wallpaper = false;
                l.accent = "#F2B84B".into();
                l.bar_color = "#0F1C17".into();
                l.hover_effect = "lift".into();
                l.bar_style = "bar".into();
                l.blur = "light".into();
                l.magnify = false;
                l.clock_font = "Georgia".into();
                l.clock_color = "#F3E3B5".into();
                l.indicator_color = "#F2B84B".into();
                l.indicator_glow = true;
            }),
        },
    ]
}

fn my_look_file() -> std::path::PathBuf {
    crate::config::dir().join("my-look.toml")
}

/// Your own look, saved the first time you switched to a theme from it.
pub fn my_look() -> Option<Look> {
    toml::from_str(&std::fs::read_to_string(my_look_file()).ok()?).ok()
}

pub fn save_my_look(l: &Look) {
    if let Ok(text) = toml::to_string_pretty(l) {
        let _ = std::fs::create_dir_all(crate::config::dir());
        let _ = std::fs::write(my_look_file(), text);
    }
}

impl Look {
    /// The settings themes had before the clock and color options came
    /// along: what an older config can be matched to a theme by.
    pub fn same_basics(&self, o: &Look) -> bool {
        self.icon_size == o.icon_size
            && self.shape == o.shape
            && self.icon_style == o.icon_style
            && self.line_color == o.line_color
            && self.start_icon == o.start_icon
            && self.match_wallpaper == o.match_wallpaper
            && self.accent == o.accent
            && self.bar_color == o.bar_color
            && self.hover_effect == o.hover_effect
            && self.bar_style == o.bar_style
            && self.blur == o.blur
            && self.tile_color == o.tile_color
    }
}

/// True if this bar color calls for dark text and icons.
pub fn is_light(c: slint::Color) -> bool {
    let lum = 0.2126 * c.red() as f32 + 0.7152 * c.green() as f32 + 0.0722 * c.blue() as f32;
    lum > 150.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_round_trips_through_config() {
        for t in builtins() {
            let mut c = Config::default();
            t.look.apply(&mut c);
            assert_eq!(Look::from(&c), t.look, "{}", t.name);
        }
    }

    #[test]
    fn light_bars_are_detected() {
        assert!(is_light(slint::Color::from_rgb_u8(0xF6, 0xF5, 0xF1)));
        assert!(!is_light(slint::Color::from_rgb_u8(0x0E, 0x12, 0x1E)));
        assert!(!is_light(slint::Color::from_rgb_u8(0x2A, 0x0F, 0x3D)));
    }
}
