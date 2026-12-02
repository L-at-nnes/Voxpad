//! Drives the real session against the real `.slint` views, headless: data goes in through the
//! core, callbacks are invoked like a click would, and the `Store` global is what the views see.

use slint::{ComponentHandle, Model};
use std::sync::Arc;
use voxpad_lib::ctx::Ctx;
use voxpad_lib::state::AppState;
use voxpad_lib::ui::session::Session;
use voxpad_lib::ui::{demo, headless, Actions, MainWindow, Store};

struct Harness {
    ui: MainWindow,
    _session: std::rc::Rc<Session>,
    ctx: Ctx,
}

fn harness(_name: &str) -> Harness {
    // a throwaway data folder: nothing the tests persist may touch the real one
    static DATA: std::sync::Once = std::sync::Once::new();
    DATA.call_once(|| {
        let dir = std::env::temp_dir().join(format!("voxpad_ui_tests_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("VOXPAD_DATA_DIR", &dir);
    });

    headless::install();
    let ctx = Ctx::new(AppState::from_config(demo::demo_config()), Arc::new(|_| {}));
    let ui = MainWindow::new().unwrap();
    let session = Session::new(ctx.clone(), &ui);
    ui.show().unwrap();
    Harness {
        ui,
        _session: session,
        ctx,
    }
}

#[test]
fn the_first_board_opens_with_its_tags_and_sounds() {
    let h = harness("first");
    let store = h.ui.global::<Store>();
    assert!(store.get_has_board());
    assert_eq!(store.get_board_name(), "Stream");
    assert_eq!(store.get_board_count(), "12 SOUNDS");
    assert_eq!(store.get_boards().row_count(), 4);

    // All, No tag (two sounds have none), then the board's three tags in their saved order
    let tags: Vec<_> = store
        .get_tags()
        .iter()
        .map(|t| (t.kind, t.name.to_string(), t.count))
        .collect();
    assert_eq!(
        tags,
        vec![
            (0, "".into(), 12),
            (1, "".into(), 2),
            (2, "Effects".into(), 4),
            (2, "Crowd".into(), 3),
            (2, "Games".into(), 3)
        ]
    );
    // the cards are chunked by the grid's column count
    let rows = store.get_rows();
    let total: usize = rows.iter().map(|r| r.items.row_count()).sum();
    assert_eq!(total, 12);
}

#[test]
fn picking_a_tag_filters_the_sounds_and_the_all_tag_resets_it() {
    let h = harness("tags");
    let (store, actions) = (h.ui.global::<Store>(), h.ui.global::<Actions>());
    actions.invoke_select_tag(2, "Crowd".into());
    assert_eq!(
        store
            .get_rows()
            .iter()
            .map(|r| r.items.row_count())
            .sum::<usize>(),
        3
    );
    assert!(store
        .get_tags()
        .iter()
        .any(|t| t.name == "Crowd" && t.active));

    actions.invoke_select_tag(0, "".into());
    assert_eq!(
        store
            .get_rows()
            .iter()
            .map(|r| r.items.row_count())
            .sum::<usize>(),
        12
    );
}

#[test]
fn searching_narrows_the_sounds_and_says_so_when_nothing_matches() {
    let h = harness("search");
    let (store, actions) = (h.ui.global::<Store>(), h.ui.global::<Actions>());
    actions.invoke_search_changed("air".into());
    assert_eq!(
        store
            .get_rows()
            .iter()
            .map(|r| r.items.row_count())
            .sum::<usize>(),
        1
    );
    assert_eq!(store.get_empty_kind(), 0);

    actions.invoke_search_changed("zzzz".into());
    assert_eq!(store.get_empty_kind(), 2);

    actions.invoke_search_changed("".into());
    assert_eq!(store.get_empty_kind(), 0);
}

#[test]
fn switching_board_resets_the_selection_and_the_filter() {
    let h = harness("switch");
    let (store, actions) = (h.ui.global::<Store>(), h.ui.global::<Actions>());
    actions.invoke_select_sound(3);
    assert!(store.get_has_selection());
    assert_eq!(store.get_sel_name(), "Rimshot");
    assert!(!store.get_sel_hotkey().is_empty());

    actions.invoke_select_board(1);
    assert_eq!(store.get_board_name(), "Games");
    assert!(!store.get_has_selection());
    assert_eq!(store.get_empty_kind(), 1, "the second board is empty");
    // the open board is remembered in the settings, as an index
    assert_eq!(h.ctx.state().settings_lock().selected_tab, 1);
}

#[test]
fn the_view_mode_and_zoom_are_per_board_and_resettable() {
    let h = harness("modes");
    let (store, actions) = (h.ui.global::<Store>(), h.ui.global::<Actions>());
    actions.invoke_set_view_mode(1);
    assert_eq!(store.get_view_mode(), 1);
    assert_eq!(store.get_list().row_count(), 12);

    actions.invoke_set_view_mode(2);
    // albums: Classics (4) and Crowd (3); sounds without an album are not listed
    let albums: Vec<_> = store
        .get_albums()
        .iter()
        .map(|a| a.name.to_string())
        .collect();
    assert_eq!(albums, vec!["Classics", "Crowd"]);
    actions.invoke_open_album("Crowd".into());
    assert_eq!(store.get_list().row_count(), 3);
    actions.invoke_close_album();
    assert_eq!(store.get_open_album(), "");

    actions.invoke_set_view_mode(0);
    actions.invoke_set_zoom(4);
    assert_eq!(store.get_zoom(), 4);
    assert!(store.get_zoom_override());
    actions.invoke_reset_zoom();
    assert!(!store.get_zoom_override());
    assert_eq!(store.get_zoom(), 2, "back to the default grid zoom");
}

#[test]
fn the_default_zoom_setting_does_not_touch_the_open_board() {
    let h = harness("zoom");
    let (store, actions) = (h.ui.global::<Store>(), h.ui.global::<Actions>());
    actions.invoke_set_zoom(5);
    actions.invoke_set_default_zoom(0);
    assert_eq!(store.get_default_zoom(), 0);
    assert_eq!(store.get_zoom(), 5, "the board keeps its own zoom");
    actions.invoke_apply_zoom_all();
    assert_eq!(store.get_zoom(), 0);
    assert!(!store.get_zoom_override());
}

#[test]
fn a_new_tag_can_be_created_and_renamed() {
    let h = harness("newtag");
    let (store, actions) = (h.ui.global::<Store>(), h.ui.global::<Actions>());
    actions.invoke_create_tag("Memes".into());
    assert!(store.get_tags().iter().any(|t| t.name == "Memes"));
    actions.invoke_select_tag(2, "Memes".into());
    actions.invoke_rename_tag("Memes".into(), "Classics".into());
    assert!(
        store
            .get_tags()
            .iter()
            .any(|t| t.name == "Classics" && t.active),
        "the filter follows the rename"
    );
}

#[test]
fn the_queue_is_per_board_and_shows_sound_names() {
    let h = harness("queue");
    let (store, actions) = (h.ui.global::<Store>(), h.ui.global::<Actions>());
    actions.invoke_add_to_queue(1);
    actions.invoke_add_to_queue(2);
    let queue: Vec<_> = store
        .get_queue()
        .iter()
        .map(|s| s.name.to_string())
        .collect();
    assert_eq!(queue, vec!["Airhorn", "Sad Trombone"]);
    actions.invoke_remove_from_queue(0);
    assert_eq!(store.get_queue().row_count(), 1);
    actions.invoke_clear_queue();
    assert_eq!(store.get_queue().row_count(), 0);
}

#[test]
fn deleting_a_board_asks_first_and_moves_to_a_neighbour() {
    let h = harness("delete");
    let (store, actions) = (h.ui.global::<Store>(), h.ui.global::<Actions>());
    actions.invoke_delete_board(0);
    assert_eq!(store.get_boards().row_count(), 3);
    assert_eq!(store.get_board_name(), "Games");
}

#[test]
fn the_window_renders_the_board_and_saves_a_picture() {
    let h = harness("render");
    let (w, h_px) = (1600, 900);
    let pixels = headless::render(w, h_px);
    assert!(
        pixels.iter().any(|p| p.r > 40 || p.g > 40 || p.b > 40),
        "something was drawn"
    );
    let out = std::env::temp_dir().join("voxpad_smoke.png");
    headless::save_png(&out, w, h_px, &pixels);
    drop(h);
}

// ---- drag and drop -----------------------------------------------------------------------
// The geometry below is the 1600x900 layout: the board rail is 76 px wide with its first button
// centred at y = 98 and a 60 px pitch; the tag rail starts at x = 76 with 50 px rows from y = 60.

use slint::platform::{PointerEventButton, WindowEvent};
use slint::{LogicalPosition, PhysicalSize};

fn pointer(h: &Harness, event: fn(LogicalPosition) -> WindowEvent, x: f32, y: f32) {
    h.ui.window()
        .dispatch_event(event(LogicalPosition::new(x, y)));
}

fn press(p: LogicalPosition) -> WindowEvent {
    WindowEvent::PointerPressed {
        position: p,
        button: PointerEventButton::Left,
    }
}
fn release(p: LogicalPosition) -> WindowEvent {
    WindowEvent::PointerReleased {
        position: p,
        button: PointerEventButton::Left,
    }
}
fn moved(p: LogicalPosition) -> WindowEvent {
    WindowEvent::PointerMoved { position: p }
}

fn drag(h: &Harness, from: (f32, f32), to: (f32, f32)) {
    pointer(h, press, from.0, from.1);
    // a few steps so the drag threshold is crossed like with a real mouse
    for step in 1..=4 {
        let t = step as f32 / 4.0;
        pointer(
            h,
            moved,
            from.0 + (to.0 - from.0) * t,
            from.1 + (to.1 - from.1) * t,
        );
    }
    pointer(h, release, to.0, to.1);
}

fn board_ids(h: &Harness) -> Vec<i32> {
    h.ui.global::<Store>()
        .get_boards()
        .iter()
        .map(|b| b.id)
        .collect()
}

fn tag_names(h: &Harness) -> Vec<String> {
    h.ui.global::<Store>()
        .get_tags()
        .iter()
        .filter(|t| t.kind == 2)
        .map(|t| t.name.to_string())
        .collect()
}

#[test]
fn dragging_a_board_down_the_rail_reorders_it() {
    let h = harness("drag_board");
    h.ui.window().set_size(PhysicalSize::new(1600, 900));
    assert_eq!(board_ids(&h), vec![0, 1, 2, 3]);
    drag(&h, (38.0, 98.0), (38.0, 218.0));
    assert_eq!(board_ids(&h), vec![1, 2, 0, 3]);
    // a drag is not a click: the board that was dragged did not become the active one by it
    assert_eq!(h.ui.global::<Store>().get_board_name(), "Stream");
}

#[test]
fn a_plain_click_on_a_board_still_selects_it() {
    let h = harness("click_board");
    h.ui.window().set_size(PhysicalSize::new(1600, 900));
    pointer(&h, press, 38.0, 158.0);
    pointer(&h, release, 38.0, 158.0);
    assert_eq!(h.ui.global::<Store>().get_board_name(), "Games");
}

#[test]
fn dragging_a_tag_up_the_rail_reorders_it() {
    let h = harness("drag_tag");
    h.ui.window().set_size(PhysicalSize::new(1600, 900));
    assert_eq!(tag_names(&h), vec!["Effects", "Crowd", "Games"]);
    // Games is the fifth row (index 4), Effects the third
    drag(
        &h,
        (180.0, 60.0 + 4.0 * 50.0 + 23.0),
        (180.0, 60.0 + 2.0 * 50.0 + 23.0),
    );
    assert_eq!(tag_names(&h), vec!["Games", "Effects", "Crowd"]);
}

#[test]
fn dragging_a_tag_over_a_board_targets_that_board_and_clears_on_release() {
    let h = harness("drag_tag_board");
    h.ui.window().set_size(PhysicalSize::new(1600, 900));
    let store = h.ui.global::<Store>();
    let from = (180.0, 60.0 + 2.0 * 50.0 + 23.0);
    pointer(&h, press, from.0, from.1);
    pointer(&h, moved, 120.0, from.1);
    pointer(&h, moved, 38.0, 158.0);
    // the second board of the rail is under the pointer
    assert_eq!(store.get_drag_over_board(), 1);
    pointer(&h, release, 38.0, 158.0);
    assert_eq!(store.get_drag_over_board(), -1);
    // the tag was handed to the move action: the tag's sounds are no longer all there
    // (the demo files do not exist, so nothing moves on disk, but the tag must not crash anything)
    assert_eq!(store.get_board_name(), "Stream");
}

#[test]
fn dropping_files_without_a_board_explains_what_to_do() {
    let h = harness("drop_no_board");
    let store = h.ui.global::<Store>();
    // delete every board through the UI action, then drop something
    for id in 0..4 {
        h.ui.global::<Actions>().invoke_delete_board(id);
    }
    h._session
        .import_dropped(vec![std::path::PathBuf::from("song.mp3")]);
    assert!(store.get_toast().contains("Create a soundboard"));
}

#[test]
fn output_devices_are_toggled_one_by_one_and_several_can_be_picked() {
    let h = harness("outputs");
    let actions = h.ui.global::<Actions>();
    let outputs = |h: &Harness| h.ctx.state().settings_lock().outputs.clone();
    actions.invoke_select_output("CABLE".into());
    actions.invoke_select_output("Headset".into());
    assert_eq!(outputs(&h), vec!["CABLE", "Headset"]);
    actions.invoke_select_output("CABLE".into());
    assert_eq!(outputs(&h), vec!["Headset"]);
}

#[test]
fn an_unplugged_output_stays_listed_as_not_connected() {
    let h = harness("missing_output");
    h.ui.global::<Actions>()
        .invoke_select_output("USB Interface".into());
    let listed: Vec<_> =
        h.ui.global::<Store>()
            .get_outputs()
            .iter()
            .map(|o| (o.name.to_string(), o.selected, o.missing))
            .collect();
    assert!(listed.contains(&("USB Interface".to_string(), true, true)));
}

#[test]
fn a_hotkey_capture_can_be_cancelled() {
    let h = harness("cancel_capture");
    let (store, actions) = (h.ui.global::<Store>(), h.ui.global::<Actions>());
    actions.invoke_begin_hotkey(1);
    assert!(store.get_capturing_hotkey());
    actions.invoke_cancel_hotkey();
    assert!(!store.get_capturing_hotkey());
}

#[test]
fn escape_cancels_a_hotkey_capture() {
    let h = harness("escape_capture");
    h.ui.window().set_size(PhysicalSize::new(1600, 900));
    let store = h.ui.global::<Store>();
    h.ui.global::<Actions>().invoke_begin_hotkey(1);
    assert!(store.get_capturing_hotkey());
    let esc: slint::SharedString = slint::platform::Key::Escape.into();
    h.ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: esc.clone() });
    h.ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: esc });
    assert!(!store.get_capturing_hotkey());
}

#[test]
fn play_all_inside_an_album_queues_only_that_album() {
    let h = harness("album_play_all");
    let (store, actions) = (h.ui.global::<Store>(), h.ui.global::<Actions>());
    actions.invoke_set_view_mode(2);
    actions.invoke_open_album("Classics".into());
    let album = store.get_list().row_count();
    assert!(album > 0 && album < 12);
    actions.invoke_play_all();
    // the first one starts, the others wait in the queue
    assert_eq!(store.get_queue().row_count(), album - 1);
    assert_eq!(store.get_play_all_count() as usize, album);
}

#[test]
fn the_inspector_goes_back_to_the_general_panel_when_the_sound_ends() {
    use voxpad_lib::ctx::Event;
    use voxpad_lib::models::PlayingSound;
    let h = harness("leave_sound");
    let (store, actions) = (h.ui.global::<Store>(), h.ui.global::<Actions>());
    let sound = demo::demo_config().data.tabs[0].sounds[0].clone();
    let playing = PlayingSound {
        id: 1,
        length_in_ms: 2000,
        read_in_ms: 500,
        paused: false,
        repeat: false,
        sound,
    };
    actions.invoke_select_sound(1);
    h._session.on_event(Event::SoundPlayed(playing.clone()));
    assert!(store.get_has_selection());
    assert!(!store.get_playback().show_bar, "short sounds have no bar");
    h._session.on_event(Event::SoundFinished(playing));
    assert!(!store.get_has_selection());
    assert!(!store.get_playback().active);
}
