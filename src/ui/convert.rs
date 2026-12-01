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

/// A calm flat colour for a board without a cover: warm or violet, picked from the name.
pub fn board_tint(name: &str) -> Color {
    let h = hash(if name.is_empty() { "voxpad" } else { name });
    let hue = if h.is_multiple_of(2) {
        15.0 + (h >> 3) as f32 % 45.0
    } else {
        290.0 + (h >> 3) as f32 % 50.0
    };
    Color::from_hsva(hue, 0.36, 0.5, 1.0)
}

/// A subdued flat colour for a sound tile, blue to magenta, so a full grid does not vibrate.
pub fn sound_tint(name: &str) -> Color {
    let h = hash(if name.is_empty() { "sound" } else { name });
    let hue = 235.0 + (h % 105) as f32;
    Color::from_hsva(hue, 0.34, 0.42, 1.0)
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
        assert_eq!(board_tint("Stream"), board_tint("Stream"));
        assert_eq!(sound_tint("Airhorn"), sound_tint("Airhorn"));
        assert_ne!(sound_tint("Airhorn"), sound_tint("Boo"));
    }

    #[test]
    fn counts_are_pluralized() {
        assert_eq!(sound_count(1), "1 SOUND");
        assert_eq!(sound_count(0), "0 SOUNDS");
        assert_eq!(track_count(1), "1 track");
        assert_eq!(track_count(3), "3 tracks");
    }
}
