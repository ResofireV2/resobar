//! Recolors a full-color icon into shades of one color while keeping its
//! detail: each pixel's lightness picks a point on a dark → color → light ramp.
//! Used for the Mono and Accent icon styles.

/// Tone-maps straight (non-premultiplied) RGBA pixels toward `color`.
pub fn tone_map(rgba: &[u8], color: (u8, u8, u8)) -> Vec<u8> {
    let lum =
        |p: &[u8]| (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0;

    // Stretch each icon's own lightness range across the whole ramp, so a
    // mostly-dark or mostly-light icon still shows its shapes.
    let (mut lo, mut hi) = (1.0f32, 0.0f32);
    for p in rgba.chunks_exact(4).filter(|p| p[3] >= 96) {
        let l = lum(p);
        lo = lo.min(l);
        hi = hi.max(l);
    }
    let flat = hi - lo < 0.08;

    let mid = [color.0 as f32, color.1 as f32, color.2 as f32];
    let dark = mid.map(|v| v * 0.32);
    let light = mid.map(|v| v + (255.0 - v) * 0.88);
    let mix = |a: [f32; 3], b: [f32; 3], t: f32| {
        [0, 1, 2].map(|i| (a[i] + (b[i] - a[i]) * t).round().clamp(0.0, 255.0) as u8)
    };

    let mut out = Vec::with_capacity(rgba.len());
    for p in rgba.chunks_exact(4) {
        // A one-color icon (a glyph) becomes exactly the chosen color.
        let n = if flat {
            0.5
        } else {
            ((lum(p) - lo) / (hi - lo)).clamp(0.0, 1.0)
        };
        let c = if n < 0.5 {
            mix(dark, mid, n * 2.0)
        } else {
            mix(mid, light, (n - 0.5) * 2.0)
        };
        out.extend_from_slice(&[c[0], c[1], c[2], p[3]]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_detail_and_alpha() {
        // Red background with a white mark, plus one transparent pixel.
        let px = [200, 30, 40, 255, 255, 255, 255, 255, 0, 0, 0, 0];
        let out = tone_map(&px, (245, 165, 36));
        assert!(out[0] < out[4], "background darker than the mark");
        assert_eq!(out[3], 255);
        assert_eq!(out[11], 0);
    }

    #[test]
    fn flat_icon_is_exact_color() {
        let px = [10, 10, 10, 255, 10, 10, 10, 128];
        let out = tone_map(&px, (245, 165, 36));
        assert_eq!(&out[..4], &[245, 165, 36, 255]);
        assert_eq!(out[7], 128);
    }
}
