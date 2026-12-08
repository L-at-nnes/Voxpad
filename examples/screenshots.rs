//! Renders the screenshots used in the README and the docs, headless, from the demo library:
//!
//!     cargo run --example screenshots
//!
//! The pictures land in `docs/images/`. Nothing is read from the user's data folder.

use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::Path;
use std::sync::Arc;
use voxpad_lib::ctx::{Ctx, Event};
use voxpad_lib::models::{PlayingSound, Sound};
use voxpad_lib::state::AppState;
use voxpad_lib::ui::session::Session;
use voxpad_lib::ui::{demo, headless, Actions, LiveAppItem, MainWindow, OutputItem, Store};

const W: u32 = 1600;
const H: u32 = 900;

fn shot(name: &str) {
    let out = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs")
        .join("images")
        .join(name);
    let pixels = headless::render(W, H);
    headless::save_png(&out, W, H, &pixels);
    println!("wrote {}", out.display());
}

fn playing(sound: &Sound, at_ms: u64, instance: u32) -> PlayingSound {
    PlayingSound {
        id: instance,
        length_in_ms: sound.length_in_ms.unwrap_or(1000),
        read_in_ms: at_ms,
        paused: false,
        repeat: false,
        sound: sound.clone(),
    }
}

fn main() {
    let dir = std::env::temp_dir().join(format!("voxpad_screens_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("VOXPAD_DATA_DIR", &dir);

    headless::install();
    let config = demo::demo_config();
    let sounds = config.data.tabs[0].sounds.clone();
    let ctx = Ctx::new(AppState::from_config(config), Arc::new(|_| {}));
    let ui = MainWindow::new().unwrap();
    let session = Session::new(ctx, &ui);
    ui.show().unwrap();
    let (store, actions) = (ui.global::<Store>(), ui.global::<Actions>());

    // 1. cards, one sound playing and selected
    actions.invoke_select_sound(3);
    session.on_event(Event::SoundPlayed(playing(&sounds[2], 600, 1)));
    shot("board.png");

    // 2. list view
    actions.invoke_set_view_mode(1);
    shot("list.png");

    // 3. album view, one album open
    actions.invoke_set_view_mode(2);
    actions.invoke_open_album("Classics".into());
    shot("album.png");
    actions.invoke_close_album();
    shot("albums.png");

    // 4. play all, on the Effects tag, with the queue filled
    actions.invoke_set_view_mode(0);
    actions.invoke_select_sound(-1);
    actions.invoke_select_tag(2, "Effects".into());
    actions.invoke_add_to_queue(2);
    actions.invoke_add_to_queue(7);
    session.on_event(Event::SoundPlayed(playing(&sounds[0], 1400, 2)));
    shot("play-all.png");

    // 5. a long sound: the playback bar along the bottom
    actions.invoke_select_tag(0, "".into());
    let mut long = playing(&sounds[1], 125_000, 3);
    long.length_in_ms = 225_000;
    long.sound.name =
        "3éme étape - Le Retour du Grand Duc v2 - une version très très longue du titre".into();
    session.on_event(Event::SoundPlayed(long));
    shot("playbar.png");

    // 6. live mode on: the rail button lights up and its bars follow the sound
    store.set_live_on(true);
    store.set_live_level(0.8);
    shot("live.png");
    store.set_live_on(false);

    // 7. the programs left out of live mode
    let app = |name: &str, excluded: bool, playing: bool| LiveAppItem {
        name: name.into(),
        excluded,
        playing,
    };
    store.set_live_apps(ModelRc::new(VecModel::from(vec![
        app("Discord.exe", true, true),
        app("Fluxer.exe", true, false),
        app("chrome.exe", false, true),
        app("Code.exe", false, false),
        app("explorer.exe", false, false),
        app("firefox.exe", false, false),
        app("obs64.exe", false, false),
        app("Spotify.exe", false, false),
        app("steam.exe", false, false),
    ])));
    store.set_live_excluded_count(2);
    store.set_dialog(10);
    shot("live-programs.png");

    // 8. settings
    store.set_is_windows(true);
    store.set_vb_ready(true);
    store.set_outputs(ModelRc::new(VecModel::from(vec![
        OutputItem {
            name: "CABLE Input (VB-Audio Virtual Cable)".into(),
            selected: true,
            is_default: false,
            missing: false,
        },
        OutputItem {
            name: "Speakers (Realtek Audio)".into(),
            selected: false,
            is_default: true,
            missing: false,
        },
        OutputItem {
            name: "Headphones (USB Audio Device)".into(),
            selected: false,
            is_default: false,
            missing: false,
        },
    ])));
    store.set_dialog(1);
    shot("settings.png");
}
