//! Small pure helpers that turn library data into what the views display.

use slint::Color;

/// FNV-1a, so a name always maps to the same colour.
fn hash(name: &str) -> u32 {
    let mut h: u32 = 2_166_136_261;
    for b in name.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16_777_619);
    }
    h
}

/// An OKLCH colour as an sRGB `Color`, the notation the palette is written in.
pub fn oklch(l: f32, c: f32, h_deg: f32) -> Color {
    let h = h_deg.to_radians();
    let (a, b) = (c * h.cos(), c * h.sin());
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    let lin = [
        4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3,
        -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_4 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3,
    ];
    let gamma = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        let e = if v <= 0.003_130_8 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (e * 255.0).round() as u8
    };
    Color::from_rgb_u8(gamma(lin[0]), gamma(lin[1]), gamma(lin[2]))
}

/// The two ends of a board's gradient when it has no cover: warm to violet, from its name.
pub fn board_colors(name: &str) -> (Color, Color) {
    let h = hash(if name.is_empty() { "voxpad" } else { name });
    let warm = 15.0 + (h % 45) as f32;
    let violet = 290.0 + ((h >> 5) % 50) as f32;
    (oklch(0.62, 0.19, warm), oklch(0.55, 0.2, violet))
}

/// A subtler pair for a sound tile, blue to magenta, so a full grid does not vibrate.
pub fn sound_colors(name: &str) -> (Color, Color) {
    let h = hash(if name.is_empty() { "sound" } else { name });
    let a = 250.0 + (h % 90) as f32;
    let b = a - 40.0 - ((h >> 4) % 30) as f32;
    (oklch(0.5, 0.13, a), oklch(0.38, 0.1, b))
}

/// The average colour of the left and right edges of a picture (RGBA bytes). The banner shows a
/// cover whole, and fills the space beside it with a gradient between these two.
pub fn edge_colors(rgba: &[u8], width: u32, height: u32) -> (Color, Color) {
    let strip = (width / 8).max(1);
    let mean = |x0: u32, x1: u32| {
        let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
        for y in (0..height).step_by(((height / 48).max(1)) as usize) {
            for x in (x0..x1).step_by(((strip / 6).max(1)) as usize) {
                let at = ((y * width + x) * 4) as usize;
                r += rgba[at] as u64;
                g += rgba[at + 1] as u64;
                b += rgba[at + 2] as u64;
                n += 1;
            }
        }
        let n = n.max(1);
        Color::from_rgb_u8((r / n) as u8, (g / n) as u8, (b / n) as u8)
    };
    (mean(0, strip), mean(width - strip, width))
}

/// Up to two letters standing for a board name: "My Board" -> "MB", "stream" -> "ST".
pub fn initials(name: &str) -> String {
    let parts: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || "_-.".contains(c))
        .filter(|p| !p.is_empty())
        .collect();
    let letters: String = match parts.as_slice() {
        [] => return "?".into(),
        [one] => one.chars().take(2).collect(),
        [first, second, ..] => first
            .chars()
            .take(1)
            .chain(second.chars().take(1))
            .collect(),
    };
    letters.to_uppercase()
}

/// `m:ss`, or `h:mm:ss` from one hour up.
pub fn format_duration(ms: u64) -> String {
    let secs = ms / 1000;
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{}:{s:02}", m)
    }
}

pub fn sound_count(n: usize) -> String {
    format!("{n} {}", if n == 1 { "SOUND" } else { "SOUNDS" })
}

pub fn track_count(n: usize) -> String {
    format!("{n} {}", if n == 1 { "track" } else { "tracks" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_formatted_like_a_player() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(2_400), "0:02");
        assert_eq!(format_duration(65_000), "1:05");
        assert_eq!(format_duration(3_723_000), "1:02:03");
    }

    #[test]
    fn initials_use_one_letter_of_each_of_the_first_two_words() {
        assert_eq!(initials("My Board"), "MB");
        assert_eq!(initials("stream"), "ST");
        assert_eq!(initials("a_b-c"), "AB");
        assert_eq!(initials("x"), "X");
        assert_eq!(initials("   "), "?");
        assert_eq!(initials("été"), "ÉT");
    }

    #[test]
    fn colors_are_stable_per_name_and_differ_between_names() {
        assert_eq!(board_colors("Stream"), board_colors("Stream"));
        assert_eq!(sound_colors("Airhorn"), sound_colors("Airhorn"));
        assert_ne!(sound_colors("Airhorn"), sound_colors("Boo"));
    }

    #[test]
    fn oklch_matches_known_colors() {
        // white and black, and the accent: a bright magenta, red and blue high, green low
        assert_eq!(oklch(1.0, 0.0, 0.0), Color::from_rgb_u8(255, 255, 255));
        assert_eq!(oklch(0.0, 0.0, 0.0), Color::from_rgb_u8(0, 0, 0));
        let accent = oklch(0.7, 0.19, 320.0);
        assert!(
            accent.red() > 200 && accent.blue() > 180 && accent.green() < 130,
            "{accent:?}"
        );
        // the page background is a very dark violet-grey
        let bg = oklch(0.16, 0.022, 290.0);
        assert!(
            bg.red() < 30 && bg.blue() < 40 && bg.blue() > bg.green(),
            "{bg:?}"
        );
    }

    #[test]
    fn edge_colors_read_the_two_sides_of_a_picture() {
        // 8x2: left half red, right half blue
        let mut rgba = Vec::new();
        for _y in 0..2 {
            for x in 0..8 {
                rgba.extend(if x < 4 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                });
            }
        }
        let (left, right) = edge_colors(&rgba, 8, 2);
        assert_eq!((left.red(), left.blue()), (255, 0));
        assert_eq!((right.red(), right.blue()), (0, 255));
    }

    #[test]
    fn counts_are_pluralized() {
        assert_eq!(sound_count(1), "1 SOUND");
        assert_eq!(sound_count(0), "0 SOUNDS");
        assert_eq!(track_count(1), "1 track");
        assert_eq!(track_count(3), "3 tracks");
    }
}
