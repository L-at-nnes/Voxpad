//! A made-up library, used by the UI tests and the screenshot generator. Nothing here is read
//! from the user's data folder and the sound files do not exist: it only has to be displayed.

use crate::models::{Config, Data, Sound, Tab, TabViewMode};

const CTRL: i32 = 0xA2;
// F1..F5 print the same on every keyboard layout, unlike the digit row
const F1: i32 = 0x70;

fn sound(id: u32, name: &str, secs: u64, tags: &[&str], album: &str, key: Option<i32>) -> Sound {
    Sound {
        id,
        name: name.into(),
        path: format!("demo/{id}.mp3"),
        modified_date: id as u64,
        length_in_ms: Some(secs * 1000),
        tags: tags.iter().map(|t| t.to_string()).collect(),
        album: (!album.is_empty()).then(|| album.to_string()),
        hotkeys: key.map(|k| vec![CTRL, k]).unwrap_or_default(),
        ..Default::default()
    }
}

pub fn demo_config() -> Config {
    let stream = Tab {
        id: 0,
        name: "Stream".into(),
        tags: vec!["Effects".into(), "Crowd".into(), "Games".into()],
        sounds: vec![
            sound(1, "Airhorn", 3, &["Effects"], "Classics", Some(F1)),
            sound(2, "Sad Trombone", 4, &["Effects"], "Classics", Some(F1 + 1)),
            sound(3, "Rimshot", 2, &["Effects"], "Classics", Some(F1 + 2)),
            sound(4, "Applause", 8, &["Crowd"], "Crowd", None),
            sound(5, "Boo", 5, &["Crowd"], "Crowd", None),
            sound(6, "Laugh Track", 7, &["Crowd"], "Crowd", Some(F1 + 3)),
            sound(7, "Drum Roll", 6, &["Effects"], "Classics", None),
            sound(8, "Cash Register", 2, &["Games"], "", None),
            sound(9, "Level Up", 3, &["Games"], "", Some(F1 + 4)),
            sound(10, "Game Over", 4, &["Games"], "", None),
            sound(11, "Crickets", 6, &[], "", None),
            sound(12, "Dun Dun Dun", 3, &[], "", None),
        ],
        ..Default::default()
    };
    let list = |id: u32, name: &str| Tab {
        id,
        name: name.into(),
        view_mode: Some(TabViewMode::List),
        ..Default::default()
    };
    Config {
        data: Data {
            tabs: vec![
                stream,
                list(1, "Games"),
                list(2, "Podcast"),
                list(3, "Drops"),
            ],
            sound_id_counter: 12,
            ..Default::default()
        },
        ..Default::default()
    }
}
