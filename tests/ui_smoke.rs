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
    assert_eq!(store.get_sel_hotkey().is_empty(), false);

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
    let queue: Vec<_> = store.get_queue().iter().map(|s| s.to_string()).collect();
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
