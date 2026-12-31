//! Looks: start icons, tile shapes, color palettes, and picking colors from a
//! wallpaper. No Windows code here.

use crate::Glyph;
use slint::Color;

/// "none": no button at all; the icon sits right on the bar.
pub const SHAPES: [&str; 6] = ["rounded", "circle", "square", "hexagon", "leaf", "none"];
pub const STYLES: [&str; 4] = ["color", "mono", "accent", "line"];

pub const BAR_TONES: [(&str, &str); 12] = [
    ("#0E121E", "Midnight"),
    ("#141414", "Graphite"),
    ("#000000", "Black"),
    ("#1A1F2B", "Slate"),
    ("#0F1B2E", "Navy"),
    ("#0D1F1E", "Deep teal"),
    ("#112016", "Forest"),
    ("#1E1228", "Plum"),
    ("#24111A", "Wine"),
    ("#24180E", "Espresso"),
    ("#2A2E38", "Steel"),
    ("#3A3F4B", "Storm"),
];

pub const ACCENTS: [(&str, &str); 12] = [
    ("#F5A524", "Gold"),
    ("#FF8A4C", "Orange"),
    ("#FF5C5C", "Red"),
    ("#FF7BD5", "Pink"),
    ("#C784FF", "Purple"),
    ("#7C74FF", "Indigo"),
    ("#5D86FF", "Blue"),
    ("#62B6FF", "Sky"),
    ("#3BC9C2", "Teal"),
    ("#72DE90", "Green"),
    ("#C9EE6A", "Lime"),
    ("#E8ECF5", "White"),
];

/// Which part of a start icon is drawn in the accent color vs. white.
#[derive(Clone, Copy)]
enum Ink {
    Accent,
    White,
}

struct StartIcon {
    id: &'static str,
    d1: &'static str,
    fill1: bool,
    w1: f32,
    ink1: Ink,
    d2: &'static str,
    fill2: bool,
    w2: f32,
    ink2: Ink,
    /// How far it turns (degrees) while the launcher is open.
    turn: f32,
}

const CONSTELLATION_DOTS: &str = "M3.8 5.5a1.7 1.7 0 1 0 3.4 0a1.7 1.7 0 1 0 -3.4 0M10.3 5.5a1.7 1.7 0 1 0 3.4 0a1.7 1.7 0 1 0 -3.4 0M16.8 5.5a1.7 1.7 0 1 0 3.4 0a1.7 1.7 0 1 0 -3.4 0M3.8 12a1.7 1.7 0 1 0 3.4 0a1.7 1.7 0 1 0 -3.4 0M16.8 12a1.7 1.7 0 1 0 3.4 0a1.7 1.7 0 1 0 -3.4 0M3.8 18.5a1.7 1.7 0 1 0 3.4 0a1.7 1.7 0 1 0 -3.4 0M10.3 18.5a1.7 1.7 0 1 0 3.4 0a1.7 1.7 0 1 0 -3.4 0M16.8 18.5a1.7 1.7 0 1 0 3.4 0a1.7 1.7 0 1 0 -3.4 0";

const START_ICONS: [StartIcon; 6] = [
    StartIcon {
        id: "spark",
        d1: "M11 3c.8 5 2.2 6.3 7 7-4.8.8-6.2 2-7 7-.8-5-2.2-6.2-7-7 4.8-.7 6.2-2 7-7z",
        fill1: true,
        w1: 1.5,
        ink1: Ink::Accent,
        d2: "M18.5 15c.3 1.7.8 2.2 2.5 2.5-1.7.3-2.2.8-2.5 2.5-.3-1.7-.8-2.2-2.5-2.5 1.7-.3 2.2-.8 2.5-2.5z",
        fill2: true,
        w2: 1.0,
        ink2: Ink::White,
        turn: 90.0,
    },
    StartIcon {
        id: "constellation",
        d1: CONSTELLATION_DOTS,
        fill1: true,
        w1: 0.0,
        ink1: Ink::White,
        d2: "M9.6 12a2.4 2.4 0 1 0 4.8 0a2.4 2.4 0 1 0 -4.8 0",
        fill2: true,
        w2: 0.0,
        ink2: Ink::Accent,
        turn: 45.0,
    },
    StartIcon {
        id: "orbit",
        d1: "M12 4.5a7.5 7.5 0 1 0 0 15a7.5 7.5 0 1 0 0-15M12 1.5v3M12 19.5v3",
        fill1: false,
        w1: 2.2,
        ink1: Ink::Accent,
        d2: "M12 9.6a2.4 2.4 0 1 0 0 4.8a2.4 2.4 0 1 0 0-4.8",
        fill2: true,
        w2: 1.0,
        ink2: Ink::White,
        turn: 180.0,
    },
    StartIcon {
        id: "bloom",
        d1: "M12 12c-1.6-3-1.6-6 0-9 1.6 3 1.6 6 0 9zM12 12c3-1.6 6-1.6 9 0-3 1.6-6 1.6-9 0zM12 12c1.6 3 1.6 6 0 9-1.6-3-1.6-6 0-9zM12 12c-3 1.6-6 1.6-9 0 3-1.6 6-1.6 9 0z",
        fill1: true,
        w1: 1.2,
        ink1: Ink::Accent,
        d2: "M12 10.6a1.4 1.4 0 1 0 0 2.8a1.4 1.4 0 1 0 0-2.8",
        fill2: true,
        w2: 1.0,
        ink2: Ink::White,
        turn: 45.0,
    },
    StartIcon {
        id: "compass",
        d1: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18",
        fill1: false,
        w1: 1.9,
        ink1: Ink::White,
        d2: "M16 8l-2.4 5.6L8 16l2.4-5.6z",
        fill2: true,
        w2: 1.2,
        ink2: Ink::Accent,
        turn: 90.0,
    },
    StartIcon {
        id: "bolt",
        d1: "M13.5 2.5L5 13.5h6l-1 8 8.5-11h-6z",
        fill1: true,
        w1: 1.4,
        ink1: Ink::Accent,
        d2: "",
        fill2: false,
        w2: 1.0,
        ink2: Ink::White,
        turn: 12.0,
    },
];

const WHITE: Color = Color::from_rgb_u8(0xE8, 0xEC, 0xF5);

fn ink(i: Ink, accent: Color) -> Color {
    match i {
        Ink::Accent => accent,
        Ink::White => WHITE,
    }
}

pub fn start_ids() -> Vec<&'static str> {
    START_ICONS.iter().map(|s| s.id).collect()
}

pub fn start_index(id: &str) -> usize {
    START_ICONS.iter().position(|s| s.id == id).unwrap_or(0)
}

pub fn start_turn(id: &str) -> f32 {
    START_ICONS[start_index(id)].turn
}

/// A start icon, colored with the accent.
pub fn glyph(id: &str, accent: Color) -> Glyph {
    let s = &START_ICONS[start_index(id)];
    let (c1, c2) = (ink(s.ink1, accent), ink(s.ink2, accent));
    Glyph {
        d1: s.d1.into(),
        fill1: if s.fill1 {
            c1
        } else {
            Color::from_argb_u8(0, 0, 0, 0)
        },
        stroke1: if s.w1 > 0.0 {
            c1
        } else {
            Color::from_argb_u8(0, 0, 0, 0)
        },
        w1: s.w1,
        d2: s.d2.into(),
        fill2: if s.fill2 {
            c2
        } else {
            Color::from_argb_u8(0, 0, 0, 0)
        },
        stroke2: if s.w2 > 0.0 {
            c2
        } else {
            Color::from_argb_u8(0, 0, 0, 0)
        },
        w2: s.w2,
    }
}

pub fn all_glyphs(accent: Color) -> Vec<Glyph> {
    START_ICONS.iter().map(|s| glyph(s.id, accent)).collect()
}

pub fn hex(c: Color) -> String {
    format!("#{:02X}{:02X}{:02X}", c.red(), c.green(), c.blue())
}

/// Name of a palette color, or "Custom #RRGGBB".
pub fn color_name(palette: &[(&str, &str)], value: &str) -> String {
    palette
        .iter()
        .find(|(h, _)| h.eq_ignore_ascii_case(value))
        .map(|(_, n)| n.to_string())
        .unwrap_or_else(|| format!("Custom {}", value.to_uppercase()))
}

// ---------------------------------------------------------------------------
// Wallpaper colors
// ---------------------------------------------------------------------------

fn to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

fn from_hsv(h: f32, s: f32, v: f32) -> Color {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Color::from_rgb_u8(to(r), to(g), to(b))
}

/// Picks (bar color, accent) from a wallpaper's pixels (RGB, any size; a
/// thumbnail is plenty). The accent is the most prominent vivid hue; the bar
/// is a very dark tone of the image's overall color.
pub fn colors_from_pixels(rgb: &[u8]) -> (Color, Color) {
    const BINS: usize = 24;
    let mut weight = [0f32; BINS];
    let mut sum = [[0f32; 3]; BINS];
    let (mut dr, mut dg, mut db, mut dn) = (0f32, 0f32, 0f32, 0f32);
    for p in rgb.chunks_exact(3) {
        let (r, g, b) = (
            p[0] as f32 / 255.0,
            p[1] as f32 / 255.0,
            p[2] as f32 / 255.0,
        );
        let (h, s, v) = to_hsv(r, g, b);
        dr += r;
        dg += g;
        db += b;
        dn += 1.0;
        if s > 0.3 && v > 0.35 {
            let bin = ((h / 360.0 * BINS as f32) as usize).min(BINS - 1);
            let w = s * v;
            weight[bin] += w;
            sum[bin][0] += r * w;
            sum[bin][1] += g * w;
            sum[bin][2] += b * w;
        }
    }
    // Accent: the strongest vivid hue, pushed bright enough to stand out.
    let best = (0..BINS)
        .max_by(|a, b| weight[*a].total_cmp(&weight[*b]))
        .unwrap_or(0);
    let accent = if weight[best] > 0.0 {
        let w = weight[best];
        let (h, s, v) = to_hsv(sum[best][0] / w, sum[best][1] / w, sum[best][2] / w);
        from_hsv(h, s.clamp(0.5, 0.85), v.max(0.88))
    } else {
        Color::from_rgb_u8(0xE8, 0xEC, 0xF5)
    };
    // Bar: overall tint of the image, very dark and only slightly saturated.
    let bar = if dn > 0.0 {
        let (h, s, _) = to_hsv(dr / dn, dg / dn, db / dn);
        from_hsv(h, (s * 0.8).min(0.45), 0.11)
    } else {
        Color::from_rgb_u8(0x0E, 0x12, 0x1E)
    };
    (bar, accent)
}

/// The main color of an app icon (straight RGBA pixels), bright enough to
/// read as a line on a dark bar. None if the icon is basically black, white
/// or gray.
pub fn icon_color(rgba: &[u8]) -> Option<Color> {
    const BINS: usize = 24;
    let mut weight = [0f32; BINS];
    let mut sum = [[0f32; 3]; BINS];
    let mut seen = 0f32;
    for p in rgba.chunks_exact(4).filter(|p| p[3] > 128) {
        let (r, g, b) = (
            p[0] as f32 / 255.0,
            p[1] as f32 / 255.0,
            p[2] as f32 / 255.0,
        );
        let (h, s, v) = to_hsv(r, g, b);
        seen += 1.0;
        if s > 0.25 && v > 0.25 {
            let bin = ((h / 360.0 * BINS as f32) as usize).min(BINS - 1);
            let w = s * v;
            weight[bin] += w;
            sum[bin][0] += r * w;
            sum[bin][1] += g * w;
            sum[bin][2] += b * w;
        }
    }
    let best = (0..BINS).max_by(|a, b| weight[*a].total_cmp(&weight[*b]))?;
    // A few colored pixels in a mostly gray icon don't count.
    if seen == 0.0 || weight[best] / seen < 0.02 {
        return None;
    }
    let w = weight[best];
    let (h, s, v) = to_hsv(sum[best][0] / w, sum[best][1] / w, sum[best][2] / w);
    // Lighter and a little softer than the icon itself, so a thin line of it
    // reads well on a dark bar.
    Some(from_hsv(h, s.clamp(0.4, 0.72), v.max(0.95)))
}

/// How bar icons react to the pointer.
pub const HOVER_EFFECTS: [&str; 4] = ["lift", "grow", "highlight", "none"];

#[cfg(test)]
mod icon_color_tests {
    use super::*;

    #[test]
    fn picks_main_color_or_none() {
        // Mostly red icon with a white mark.
        let mut px = Vec::new();
        for i in 0..100 {
            px.extend_from_slice(if i < 80 {
                &[220, 30, 40, 255]
            } else {
                &[255, 255, 255, 255]
            });
        }
        let c = icon_color(&px).unwrap();
        assert!(c.red() > 200 && c.green() < 120);
        // Black and white icon: no color.
        let bw: Vec<u8> = (0..100)
            .flat_map(|i| {
                if i % 2 == 0 {
                    [0, 0, 0, 255]
                } else {
                    [255, 255, 255, 255]
                }
            })
            .collect();
        assert!(icon_color(&bw).is_none());
        // Transparent pixels are ignored.
        let clear: Vec<u8> = (0..100).flat_map(|_| [220, 30, 40, 0]).collect();
        assert!(icon_color(&clear).is_none());
    }
}

