//! The UI session: view state (open board, tag filter, selection, search...), the playback
//! bookkeeping, and every action the views can trigger. It turns the library into the models
//! the `.slint` files render and pushes them into the `Store` global.

use super::convert::{
    board_colors, edge_colors, format_duration, initials, sound_colors, sound_count, track_count,
};
use super::{
    Actions, AlbumItem, BoardItem, LiveAppItem, MainWindow, OutputItem, PlaybackInfo, QueueItem,
    SoundItem, SoundRow, Store, TagItem,
};
use crate::audio::apps::{self, AppInfo};
use crate::audio::live::LiveError;
use crate::commands::{boards, hotkeys as hotkey_cmd, settings as settings_cmd, sounds, system};
use crate::ctx::{Ctx, Event};
use crate::models::{ErrorCode, Output, PlayingSound, Settings, Sound, Tab, TabViewMode};
use crate::player::{Next, Player, TagFilter};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

/// Tile sizes: the sound grid offers this many zoom levels.
pub const ZOOM_LEVELS: i32 = 6;
const TEXT_SCALE_MIN: i32 = 90;
const TEXT_SCALE_MAX: i32 = 140;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Capture {
    None,
    Sound(u32),
    Stop,
}

/// From this length a sound gets the transport bar; shorter ones only show the compact card in the
/// inspector (unless shuffle is on, which needs previous/next).
const LONG_SOUND_MS: u64 = 30_000;

fn tag_or_dash(value: Option<&str>) -> &str {
    value.filter(|v| !v.is_empty()).unwrap_or("—")
}

/// "2019 · #3 · Disc 1", whatever the file's tags give.
fn sound_extra(sound: &Sound) -> String {
    let mut parts = Vec::new();
    if let Some(year) = sound.year.as_deref().filter(|v| !v.is_empty()) {
        parts.push(year.to_string());
    }
    if let Some(track) = sound.track_number.as_deref().filter(|v| !v.is_empty()) {
        parts.push(format!("#{track}"));
    }
    if let Some(disc) = sound.disc_number.as_deref().filter(|v| !v.is_empty()) {
        parts.push(format!("Disc {disc}"));
    }
    parts.join(" · ")
}

struct State {
    /// Id of the open board (not its index: ids survive reordering).
    board: Option<u32>,
    filter: TagFilter,
    selected: Option<u32>,
    search: String,
    album: Option<String>,
    columns: usize,
    capture: Capture,
    outputs: Vec<Output>,
    vb_ready: bool,
    vb_installing: bool,
    images: HashMap<String, slint::Image>,
    /// The colours of the left and right edges of each decoded cover, for the banner's fill.
    edges: HashMap<String, (slint::Color, slint::Color)>,
    /// The album a board's shuffle was started inside of, so it only picks from that album.
    shuffle_album: HashMap<u32, String>,
    /// The board whose playback bar is on screen, and whether the user just stopped it.
    bar_board: Option<u32>,
    release_bar: bool,
    /// Live mode is relaying the PC's sound; `live_busy` while it is still being started.
    live: bool,
    live_busy: bool,
    /// The smoothed loudness shown by the live button.
    live_level: f32,
    /// A change came in while live mode was starting: it is restarted once up.
    live_dirty: bool,
    /// The running programs offered by the live mode dialog, and what is typed in its search.
    live_apps: Vec<AppInfo>,
    live_app_search: String,
}

pub struct Session {
    ctx: Ctx,
    win: Weak<MainWindow>,
    st: RefCell<State>,
    player: RefCell<Player>,
    toast_timer: slint::Timer,
    live_timer: slint::Timer,
    settings_hook: RefCell<Option<SettingsHook>>,
}

type SettingsHook = Box<dyn Fn(bool)>;

thread_local! {
    static SESSION: RefCell<Option<Rc<Session>>> = const { RefCell::new(None) };
}

/// Runs `f` on the UI thread with the session, if it still exists.
pub fn with_session(f: impl FnOnce(&Rc<Session>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        let session = SESSION.with(|s| s.borrow().clone());
        if let Some(session) = session {
            f(&session);
        }
    });
}

fn filter_of(kind: i32, name: &str) -> TagFilter {
    match kind {
        1 => TagFilter::NoTag,
        2 => TagFilter::Tag(name.to_string()),
        _ => TagFilter::All,
    }
}

fn tag_counts(tab: &Tab) -> (Vec<(String, usize)>, usize) {
    // the user's saved order first, then any tag only found on sounds (not ordered yet) A→Z
    let mut counts: Vec<(String, usize)> = tab.tags.iter().map(|t| (t.clone(), 0)).collect();
    let mut extra: Vec<(String, usize)> = Vec::new();
    let mut untagged = 0;
    for sound in &tab.sounds {
        if sound.tags.is_empty() {
            untagged += 1;
        }
        for tag in &sound.tags {
            if let Some(entry) = counts.iter_mut().find(|(t, _)| t == tag) {
                entry.1 += 1;
            } else if let Some(entry) = extra.iter_mut().find(|(t, _)| t == tag) {
                entry.1 += 1;
            } else {
                extra.push((tag.clone(), 1));
            }
        }
    }
    extra.sort_by_key(|(t, _)| t.to_lowercase());
    counts.extend(extra);
    (counts, untagged)
}

/// The filter only applies while at least one sound still carries the tag, so removing the
/// last occurrence falls back to "All" instead of showing an empty board.
fn effective_filter(tab: &Tab, wanted: &TagFilter) -> TagFilter {
    match wanted {
        TagFilter::All => TagFilter::All,
        TagFilter::NoTag if tab.sounds.iter().any(|s| s.tags.is_empty()) => TagFilter::NoTag,
        TagFilter::Tag(t)
            if tab.sounds.iter().any(|s| s.tags.contains(t)) || tab.tags.contains(t) =>
        {
            TagFilter::Tag(t.clone())
        }
        _ => TagFilter::All,
    }
}

fn matches_search(sound: &Sound, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let q = query.to_lowercase();
    [
        Some(&sound.name),
        sound.artist.as_ref(),
        sound.album.as_ref(),
    ]
    .into_iter()
    .flatten()
    .any(|field| field.to_lowercase().contains(&q))
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

impl Session {
    pub fn new(ctx: Ctx, win: &MainWindow) -> Rc<Self> {
        let session = Rc::new(Session {
            ctx,
            win: win.as_weak(),
            st: RefCell::new(State {
                board: None,
                filter: TagFilter::All,
                selected: None,
                search: String::new(),
                album: None,
                columns: 4,
                capture: Capture::None,
                outputs: Vec::new(),
                vb_ready: false,
                vb_installing: false,
                images: HashMap::new(),
                edges: HashMap::new(),
                shuffle_album: HashMap::new(),
                bar_board: None,
                release_bar: false,
                live: false,
                live_busy: false,
                live_level: 0.0,
                live_dirty: false,
                live_apps: Vec::new(),
                live_app_search: String::new(),
            }),
            player: RefCell::new(Player::default()),
            toast_timer: slint::Timer::default(),
            live_timer: slint::Timer::default(),
            settings_hook: RefCell::new(None),
        });
        SESSION.with(|s| *s.borrow_mut() = Some(session.clone()));
        session.restore_active_board();
        session.wire(win);
        session.refresh_all();
        session
    }

    fn ui(&self) -> Option<MainWindow> {
        self.win.upgrade()
    }

    // ---- state helpers --------------------------------------------------------------------

    fn restore_active_board(&self) {
        let selected = self.ctx.state().settings_lock().selected_tab as usize;
        let data = self.ctx.state().data_lock();
        let id = data
            .tabs
            .get(selected)
            .or_else(|| data.tabs.first())
            .map(|t| t.id);
        drop(data);
        self.st.borrow_mut().board = id;
    }

    fn active_tab(&self) -> Option<Tab> {
        let id = self.st.borrow().board?;
        self.ctx
            .state()
            .data_lock()
            .tabs
            .iter()
            .find(|t| t.id == id)
            .cloned()
    }

    fn tab_of_sound(&self, sound_id: u32) -> Option<u32> {
        self.ctx
            .state()
            .data_lock()
            .tabs
            .iter()
            .find(|t| t.sounds.iter().any(|s| s.id == sound_id))
            .map(|t| t.id)
    }

    fn tab_by_id(&self, id: u32) -> Option<Tab> {
        self.ctx
            .state()
            .data_lock()
            .tabs
            .iter()
            .find(|t| t.id == id)
            .cloned()
    }

    fn settings(&self) -> Settings {
        self.ctx.state().settings_lock().clone()
    }

    fn update_settings(&self, change: impl FnOnce(&mut Settings)) -> Settings {
        let mut s = self.settings();
        change(&mut s);
        let stored = settings_cmd::change_settings(&self.ctx, s);
        if let Some(hook) = self.settings_hook.borrow().as_ref() {
            hook(stored.minimize_to_tray);
        }
        self.refresh_settings();
        stored
    }

    /// Called with the "minimize to tray" value every time settings are saved.
    pub fn on_settings_changed(&self, hook: impl Fn(bool) + 'static) {
        *self.settings_hook.borrow_mut() = Some(Box::new(hook));
    }

    /// Sound ids of a board that fall under a filter (what shuffle and "Play all" use).
    fn pool(&self, board: u32, filter: &TagFilter) -> Vec<u32> {
        self.tab_by_id(board)
            .map(|t| {
                t.sounds
                    .iter()
                    .filter(|s| filter.matches(s))
                    .map(|s| s.id)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The sounds a shuffle may pick from: the tag filter, narrowed to the album it was started in.
    fn shuffle_pool(&self, board: u32, filter: &TagFilter) -> Vec<u32> {
        let mut pool = self.pool(board, filter);
        let album = self.st.borrow().shuffle_album.get(&board).cloned();
        if let (Some(album), Some(tab)) = (album, self.tab_by_id(board)) {
            pool.retain(|id| {
                tab.sounds
                    .iter()
                    .any(|s| s.id == *id && s.album.as_deref() == Some(album.as_str()))
            });
        }
        pool
    }

    /// The album open in the album view, if any.
    fn open_album_name(&self) -> Option<String> {
        let ui = self.ui()?;
        let store = ui.global::<Store>();
        let name = store.get_open_album();
        (store.get_view_mode() == 2 && !name.is_empty()).then(|| name.to_string())
    }

    fn effective_active_filter(&self, tab: &Tab) -> TagFilter {
        effective_filter(tab, &self.st.borrow().filter)
    }

    fn image(&self, path: &str) -> Option<slint::Image> {
        if path.is_empty() {
            return None;
        }
        if let Some(img) = self.st.borrow().images.get(path) {
            return Some(img.clone());
        }
        let decoded = image::open(Path::new(path)).ok()?.into_rgba8();
        let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
            decoded.as_raw(),
            decoded.width(),
            decoded.height(),
        );
        let img = slint::Image::from_rgba8(buffer);
        let mut st = self.st.borrow_mut();
        st.edges.insert(
            path.to_string(),
            edge_colors(decoded.as_raw(), decoded.width(), decoded.height()),
        );
        st.images.insert(path.to_string(), img.clone());
        Some(img)
    }

    /// Forgets decoded pictures of covers that are no longer in the library.
    fn prune_images(&self, tabs: &[Tab]) {
        let live: Vec<&str> = tabs
            .iter()
            .flat_map(|t| [t.cover.as_str(), t.cover_thumb.as_str()])
            .collect();
        let mut st = self.st.borrow_mut();
        st.images.retain(|path, _| live.contains(&path.as_str()));
        st.edges.retain(|path, _| live.contains(&path.as_str()));
    }

    fn toast(&self, message: &str) {
        self.toast_for(message, 4);
    }

    /// A longer toast for things the user has to read, like a recovered config.
    pub fn notice(&self, message: &str) {
        self.toast_for(message, 12);
    }

    fn toast_for(&self, message: &str, seconds: u64) {
        let Some(ui) = self.ui() else { return };
        ui.global::<Store>().set_toast(message.into());
        let weak = self.win.clone();
        self.toast_timer.start(
            slint::TimerMode::SingleShot,
            Duration::from_secs(seconds),
            move || {
                if let Some(ui) = weak.upgrade() {
                    ui.global::<Store>().set_toast("".into());
                }
            },
        );
    }

    /// Runs blocking work on a thread, then hands the result back to the UI thread.
    fn background<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&Rc<Session>, T) + Send + 'static,
    ) {
        std::thread::spawn(move || {
            let result = work();
            with_session(move |s| done(s, result));
        });
    }

    // ---- models ---------------------------------------------------------------------------

    pub fn refresh_all(&self) {
        self.refresh_boards();
        self.refresh_library();
        self.refresh_settings();
        self.refresh_playback();
    }

    fn refresh_boards(&self) {
        let Some(ui) = self.ui() else { return };
        let tabs = boards::get_tabs(self.ctx.state());
        self.prune_images(&tabs);
        let active = self.st.borrow().board;
        let items: Vec<BoardItem> = tabs
            .iter()
            .map(|t| {
                let thumb_path = if t.cover_thumb.is_empty() {
                    &t.cover
                } else {
                    &t.cover_thumb
                };
                let thumb = self.image(thumb_path);
                BoardItem {
                    id: t.id as i32,
                    name: t.name.clone().into(),
                    initials: initials(&t.name).into(),
                    has_thumb: thumb.is_some(),
                    thumb: thumb.unwrap_or_default(),
                    tint: board_colors(&t.name).0,
                    tint2: board_colors(&t.name).1,
                    active: Some(t.id) == active,
                    playing: self
                        .player
                        .borrow()
                        .get(t.id)
                        .is_some_and(|b| b.playing.is_some()),
                    count: t.sounds.len() as i32,
                }
            })
            .collect();
        ui.global::<Store>().set_boards(model(items));
    }

    /// Everything that depends on the open board: tags, banner, the sound views, the inspector.
    pub fn refresh_library(&self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let settings = self.settings();
        let Some(tab) = self.active_tab() else {
            store.set_has_board(false);
            store.set_tags(model(vec![]));
            store.set_rows(model(vec![]));
            store.set_list(model(vec![]));
            store.set_albums(model(vec![]));
            store.set_has_selection(false);
            return;
        };
        store.set_has_board(true);

        let filter = self.effective_active_filter(&tab);
        let (selected, search, album, columns) = {
            let st = self.st.borrow();
            (
                st.selected,
                st.search.clone(),
                st.album.clone(),
                st.columns.max(1),
            )
        };

        // tags
        let (counts, untagged) = tag_counts(&tab);
        let mut tags = vec![TagItem {
            kind: 0,
            name: SharedString::new(),
            count: tab.sounds.len() as i32,
            active: filter == TagFilter::All,
        }];
        if untagged > 0 {
            tags.push(TagItem {
                kind: 1,
                name: SharedString::new(),
                count: untagged as i32,
                active: filter == TagFilter::NoTag,
            });
        }
        for (name, count) in &counts {
            tags.push(TagItem {
                kind: 2,
                name: name.clone().into(),
                count: *count as i32,
                active: filter == TagFilter::Tag(name.clone()),
            });
        }
        store.set_tags(model(tags));

        // banner
        let cover = self.image(&tab.cover);
        store.set_board_name(tab.name.clone().into());
        store.set_board_count(sound_count(tab.sounds.len()).into());
        store.set_has_cover(cover.is_some());
        store.set_has_folders(!tab.imported_folders.is_empty());
        let (tint, tint2) = self
            .st
            .borrow()
            .edges
            .get(&tab.cover)
            .copied()
            .unwrap_or_else(|| board_colors(&tab.name));
        store.set_cover(cover.unwrap_or_default());
        store.set_cover_tint(tint);
        store.set_cover_tint2(tint2);

        // views
        let view_mode = tab.view_mode.unwrap_or_default();
        store.set_view_mode(view_mode as i32);
        store.set_zoom(
            tab.zoom
                .unwrap_or(settings.grid_zoom)
                .clamp(0, ZOOM_LEVELS - 1),
        );
        store.set_zoom_override(tab.zoom.is_some());

        let in_filter: Vec<&Sound> = tab.sounds.iter().filter(|s| filter.matches(s)).collect();
        let visible: Vec<&Sound> = in_filter
            .iter()
            .copied()
            .filter(|s| matches_search(s, &search))
            .collect();
        let playing = self
            .player
            .borrow()
            .get(tab.id)
            .and_then(|b| b.playing.clone());
        let item = |s: &Sound| SoundItem {
            id: s.id as i32,
            name: s.name.clone().into(),
            album: s.album.clone().unwrap_or_default().into(),
            duration: s
                .length_in_ms
                .map(format_duration)
                .unwrap_or_default()
                .into(),
            hotkey: crate::hotkeys::get_key_sequence(&s.hotkeys).into(),
            tint: sound_colors(&s.name).0,
            tint2: sound_colors(&s.name).1,
            selected: Some(s.id) == selected,
            playing: playing.as_ref().is_some_and(|p| p.sound.id == s.id),
            paused: playing
                .as_ref()
                .is_some_and(|p| p.sound.id == s.id && p.paused),
        };

        // albums: sounds grouped by their album tag, A→Z
        let mut groups: Vec<(String, Vec<&Sound>)> = Vec::new();
        if view_mode == TabViewMode::Album {
            for s in &visible {
                let name = s.album.clone().unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                match groups.iter_mut().find(|(n, _)| *n == name) {
                    Some((_, v)) => v.push(s),
                    None => groups.push((name, vec![s])),
                }
            }
            groups.sort_by_key(|(n, _)| n.to_lowercase());
        }
        let open_album = album.filter(|a| groups.iter().any(|(n, _)| n == a));
        store.set_open_album(open_album.clone().unwrap_or_default().into());
        if let Some(a) = &open_album {
            store.set_album_tint(board_colors(a).0);
            store.set_album_tint2(board_colors(a).1);
            let n = groups
                .iter()
                .find(|(name, _)| name == a)
                .map_or(0, |(_, v)| v.len());
            store.set_album_tracks(track_count(n).into());
        }
        store.set_albums(model(
            groups
                .iter()
                .map(|(name, v)| AlbumItem {
                    name: name.clone().into(),
                    tracks: track_count(v.len()).into(),
                    tint: board_colors(name).0,
                    tint2: board_colors(name).1,
                })
                .collect(),
        ));

        let list: Vec<SoundItem> = match (&view_mode, &open_album) {
            (TabViewMode::Album, Some(a)) => groups
                .iter()
                .find(|(n, _)| n == a)
                .map(|(_, v)| v.iter().map(|s| item(s)).collect())
                .unwrap_or_default(),
            _ => visible.iter().map(|s| item(s)).collect(),
        };
        let rows: Vec<SoundRow> = if view_mode == TabViewMode::Cards {
            visible
                .chunks(columns)
                .map(|chunk| SoundRow {
                    items: model(chunk.iter().map(|s| item(s)).collect()),
                })
                .collect()
        } else {
            Vec::new()
        };
        let album_len = list.len();
        store.set_rows(model(rows));
        store.set_list(model(list));

        // what to say when there is nothing to show
        let empty_kind = if tab.sounds.is_empty() {
            1
        } else if in_filter.is_empty() {
            if filter == TagFilter::NoTag {
                4
            } else {
                3
            }
        } else if visible.is_empty() {
            2
        } else if view_mode == TabViewMode::Album && groups.is_empty() {
            5
        } else {
            0
        };
        store.set_empty_kind(empty_kind);

        // inspector
        let sel = selected.and_then(|id| tab.sounds.iter().find(|s| s.id == id));
        store.set_has_selection(sel.is_some());
        if let Some(s) = sel {
            store.set_sel_id(s.id as i32);
            store.set_sel_name(s.name.clone().into());
            store.set_sel_duration(
                s.length_in_ms
                    .map(format_duration)
                    .unwrap_or_default()
                    .into(),
            );
            store.set_sel_hotkey(crate::hotkeys::get_key_sequence(&s.hotkeys).into());
            store.set_sel_tint(board_colors(&s.name).0);
            store.set_sel_tint2(board_colors(&s.name).1);
            store.set_sel_volume(s.local_volume.unwrap_or(settings.local_volume));
            store.set_sel_volume_custom(s.local_volume.is_some());
            store.set_sel_loop(s.repeat.unwrap_or(settings.default_loop));
            store.set_sel_loop_custom(s.repeat.is_some());
            store.set_sel_tags(model(
                s.tags
                    .iter()
                    .map(|t| SharedString::from(t.as_str()))
                    .collect(),
            ));
        }
        // the tags dialog lists the board's tags, lit when the sound has them
        let dialog_sound = if ui.global::<Store>().get_dialog() == 4 {
            let id = ui.global::<Store>().get_dialog_id();
            tab.sounds.iter().find(|s| s.id as i32 == id)
        } else {
            None
        };
        store.set_sound_tags(model(
            counts
                .iter()
                .map(|(name, count)| TagItem {
                    kind: 2,
                    name: name.clone().into(),
                    count: *count as i32,
                    active: dialog_sound.is_some_and(|s| s.tags.contains(name)),
                })
                .collect(),
        ));

        // general panel
        store.set_board_duration(
            format_duration(tab.sounds.iter().filter_map(|s| s.length_in_ms).sum()).into(),
        );
        let play = self.player.borrow();
        let board_play = play.get(tab.id);
        store.set_shuffle_on(board_play.is_some_and(|b| b.shuffle));
        store.set_play_all_active(
            board_play.is_some_and(|b| b.play_all && (!b.queue.is_empty() || b.playing.is_some())),
        );
        store.set_play_all_count(if open_album.is_some() {
            album_len
        } else {
            in_filter.len()
        } as i32);
        let queued: Vec<&Sound> = board_play
            .map(|b| {
                b.queue
                    .iter()
                    .filter_map(|id| tab.sounds.iter().find(|s| s.id == *id))
                    .collect()
            })
            .unwrap_or_default();
        let queue_ms: u64 = queued.iter().filter_map(|s| s.length_in_ms).sum();
        store.set_queue_total(if queue_ms > 0 {
            format_duration(queue_ms).into()
        } else {
            SharedString::new()
        });
        store.set_queue(model(
            queued
                .iter()
                .map(|s| QueueItem {
                    name: s.name.clone().into(),
                    duration: s
                        .length_in_ms
                        .map(format_duration)
                        .unwrap_or_default()
                        .into(),
                    tint: sound_colors(&s.name).0,
                    tint2: sound_colors(&s.name).1,
                })
                .collect(),
        ));
        store.set_sel_playing(sel.is_some_and(|s| {
            board_play
                .and_then(|b| b.playing.as_ref())
                .is_some_and(|p| p.sound.id == s.id)
        }));
    }

    fn refresh_settings(&self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let s = self.settings();
        let st = self.st.borrow();
        store.set_master_volume(s.local_volume);
        store.set_default_loop(s.default_loop);
        store.set_normalize(s.normalize);
        store.set_normalize_strength(s.normalize_strength);
        store.set_play_all_shuffle(s.play_all_shuffle);
        store.set_minimize_to_tray(s.minimize_to_tray);
        store.set_launch_on_startup(s.launch_on_startup);
        store.set_tab_hotkeys_only(s.tab_hotkeys_only);
        store.set_default_zoom(s.grid_zoom.clamp(0, ZOOM_LEVELS - 1));
        store.set_text_scale(s.text_scale.clamp(TEXT_SCALE_MIN, TEXT_SCALE_MAX));
        ui.global::<super::Theme>()
            .set_font_scale(s.text_scale.clamp(TEXT_SCALE_MIN, TEXT_SCALE_MAX) as f32 / 100.0);
        store.set_stop_hotkey(crate::hotkeys::get_key_sequence(&s.stop_hotkey).into());
        store.set_settings_capture(if st.capture == Capture::Stop { 1 } else { 0 });
        store.set_capturing_hotkey(matches!(st.capture, Capture::Sound(_)));
        store.set_is_windows(cfg!(windows));
        store.set_live_excluded_count(s.live_excluded.len() as i32);
        store.set_vb_ready(st.vb_ready);
        store.set_vb_installing(st.vb_installing);
        // a device picked earlier but unplugged now stays listed, so the choice is not lost
        let missing = s
            .outputs
            .iter()
            .filter(|name| !st.outputs.iter().any(|o| &o.name == *name))
            .map(|name| OutputItem {
                name: name.clone().into(),
                selected: true,
                is_default: false,
                missing: true,
            });
        store.set_outputs(model(
            st.outputs
                .iter()
                .map(|o| OutputItem {
                    name: o.name.clone().into(),
                    selected: s.outputs.contains(&o.name),
                    is_default: o.is_default,
                    missing: false,
                })
                .chain(missing)
                .collect(),
        ));
    }

    /// The transport bar follows the sound playing on the open board. Cheap: runs on every
    /// progress tick.
    pub fn refresh_playback(&self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let board = self.st.borrow().board;
        let info = board.and_then(|b| {
            let player = self.player.borrow();
            let play = player.get(b)?;
            let p = play.playing.as_ref()?;
            let len = p.length_in_ms.max(1);
            let pool_len = self.tab_by_id(b).map(|t| t.sounds.len()).unwrap_or(0);
            Some(PlaybackInfo {
                active: true,
                name: p.sound.name.clone().into(),
                paused: p.paused,
                position: format_duration(p.read_in_ms).into(),
                remaining: format!(
                    "-{}",
                    format_duration(p.length_in_ms.saturating_sub(p.read_in_ms))
                )
                .into(),
                progress: (p.read_in_ms as f32 / len as f32).clamp(0.0, 1.0),
                can_previous: player.can_skip_previous(b),
                can_next: player.can_skip_next(b, pool_len),
                tint: sound_colors(&p.sound.name).0,
                tint2: sound_colors(&p.sound.name).1,
                show_bar: p.length_in_ms >= LONG_SOUND_MS || p.length_in_ms == 0 || play.shuffle,
                restart: false,
                total: format_duration(p.length_in_ms).into(),
                artist: tag_or_dash(p.sound.artist.as_deref()).into(),
                album: tag_or_dash(p.sound.album.as_deref()).into(),
                extra: sound_extra(&p.sound).into(),
            })
        });
        // between two sounds of a shuffle, an album or a queue the bar stays and only updates
        let release = self
            .st
            .try_borrow_mut()
            .map(|mut st| std::mem::take(&mut st.release_bar))
            .unwrap_or(false);
        if info.is_none() && !release {
            let pending = board.is_some_and(|b| {
                self.player
                    .borrow()
                    .get(b)
                    .is_some_and(|p| p.shuffle || p.play_all || !p.queue.is_empty())
            });
            let held = store.get_playback();
            if pending && held.active && held.show_bar && self.st.borrow().bar_board == board {
                return;
            }
        }
        if let Ok(mut st) = self.st.try_borrow_mut() {
            st.bar_board = if info.is_some() { board } else { None };
        }
        let info = info.map(|mut i| {
            // a bar that jumps back (the next sound, a loop, a seek back) snaps instead of gliding
            let before = store.get_playback();
            i.restart = !before.active || i.progress + 0.001 < before.progress;
            i
        });
        store.set_playback(info.unwrap_or(PlaybackInfo {
            active: false,
            name: SharedString::new(),
            paused: false,
            position: SharedString::new(),
            remaining: SharedString::new(),
            progress: 0.0,
            can_previous: false,
            can_next: false,
            tint: Default::default(),
            tint2: Default::default(),
            show_bar: false,
            restart: false,
            total: SharedString::new(),
            artist: SharedString::new(),
            album: SharedString::new(),
            extra: SharedString::new(),
        }));
    }

    // ---- playback -------------------------------------------------------------------------

    /// Starts a sound without blocking the UI: the engine decodes the whole file first.
    fn start(&self, sound: u32, no_repeat: bool) {
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            if sounds::play_sound(&ctx, sound, no_repeat).is_none() {
                ctx.emit(Event::Error(ErrorCode::FailedToPlay));
            }
        });
    }

    fn follow(&self, next: Next) {
        if let Next::Play { sound, no_repeat } = next {
            self.start(sound, no_repeat);
        }
    }

    /// Plays on the open board, or the board that owns the sound.
    fn play_by_hand(&self, sound: u32) {
        if let Some(board) = self.tab_of_sound(sound) {
            self.player.borrow_mut().on_manual_play(board);
        }
        self.start(sound, false);
    }

    fn stop_board_sound(&self, board: u32) {
        if let Ok(mut st) = self.st.try_borrow_mut() {
            st.release_bar = true;
        }
        let playing = self
            .player
            .borrow()
            .get(board)
            .and_then(|b| b.playing.as_ref().map(|p| p.id));
        if let Some(id) = playing {
            sounds::stop_sound(&self.ctx, id);
        }
        self.player.borrow_mut().clear_playing(board);
    }

    /// Once nothing plays on the open board any more, the inspector leaves the sound it was
    /// showing and goes back to the general panel. `force` ignores a shuffle or play all that
    /// would otherwise start something next (a manual stop).
    fn leave_if_idle(&self, board: u32, force: bool) {
        if self.st.borrow().board != Some(board) || self.st.borrow().capture != Capture::None {
            return;
        }
        let idle = self.player.borrow().get(board).is_none_or(|b| {
            b.playing.is_none() && (force || (b.queue.is_empty() && !b.shuffle && !b.play_all))
        });
        if idle && self.st.borrow().selected.is_some() {
            self.st.borrow_mut().selected = None;
            self.refresh_library();
        }
    }

    pub fn on_event(&self, event: Event) {
        match event {
            Event::SoundPlayed(p) => {
                let Some(board) = self.tab_of_sound(p.sound.id) else {
                    return;
                };
                self.player.borrow_mut().on_played(board, p);
                self.refresh_boards();
                self.refresh_library();
                self.refresh_playback();
            }
            Event::SoundProgress(p) => {
                let Some(board) = self.tab_of_sound(p.sound.id) else {
                    return;
                };
                self.player.borrow_mut().on_progress(board, &p);
                if self.st.borrow().board == Some(board) {
                    self.refresh_playback();
                }
            }
            Event::SoundFinished(p) => {
                let Some(board) = self.tab_of_sound(p.sound.id) else {
                    return;
                };
                let filter = self
                    .player
                    .borrow()
                    .get(board)
                    .map(|b| b.shuffle_filter.clone())
                    .unwrap_or_default();
                let pool = self.shuffle_pool(board, &filter);
                let next = self
                    .player
                    .borrow_mut()
                    .on_finished(board, p.sound.id, &pool);
                self.follow(next);
                self.refresh_boards();
                self.refresh_library();
                self.refresh_playback();
                self.leave_if_idle(board, false);
            }
            Event::SoundStopped(p) => {
                let Some(board) = self.tab_of_sound(p.sound.id) else {
                    return;
                };
                let same = self
                    .player
                    .borrow()
                    .get(board)
                    .and_then(|b| b.playing.as_ref().map(|x| x.id))
                    == Some(p.id);
                if same {
                    self.player.borrow_mut().clear_playing(board);
                    self.refresh_boards();
                    self.refresh_library();
                    self.refresh_playback();
                    self.leave_if_idle(board, false);
                }
            }
            Event::AllSoundsFinished => {}
            Event::HotkeyReceived(keys) => self.on_hotkey_chord(keys),
            Event::Error(code) => {
                let message = match code {
                    ErrorCode::FailedToPlay => "Failed to play sound",
                    ErrorCode::FailedToSeek => "Failed to seek",
                    ErrorCode::FailedToPause => "Failed to pause",
                    ErrorCode::FailedToResume => "Failed to resume",
                    ErrorCode::FailedToSetHotkey => "Failed to set hotkey",
                    ErrorCode::FailedToDelete => "Failed to delete file",
                    _ => "Something went wrong. Please try again.",
                };
                self.toast(message);
            }
        }
    }

    // ---- hotkey capture -------------------------------------------------------------------

    fn begin_capture(&self, capture: Capture) {
        self.st.borrow_mut().capture = capture;
        hotkey_cmd::request_hotkey(&self.ctx, true);
        self.refresh_settings();
    }

    /// Always leaves capture mode: a chord that arrives after the target went away must not
    /// leave the global hotkeys swallowed.
    fn end_capture(&self) {
        self.st.borrow_mut().capture = Capture::None;
        hotkey_cmd::request_hotkey(&self.ctx, false);
        self.refresh_settings();
    }

    fn on_hotkey_chord(&self, keys: Vec<i32>) {
        let capture = self.st.borrow().capture;
        self.end_capture();
        match capture {
            Capture::Sound(id) => {
                boards::set_hotkey(self.ctx.state(), id, keys);
                self.refresh_library();
            }
            Capture::Stop => {
                self.update_settings(|s| s.stop_hotkey = keys);
            }
            Capture::None => {}
        }
    }

    // ---- wiring ---------------------------------------------------------------------------

    fn wire(self: &Rc<Self>, win: &MainWindow) {
        let a = win.global::<Actions>();
        macro_rules! on {
            ($register:ident, |$s:ident $(, $arg:ident)*| $body:expr) => {{
                let me = self.clone();
                a.$register(move |$($arg),*| {
                    let $s = &me;
                    $body
                });
            }};
        }

        // boards
        on!(on_select_board, |s, id| s.select_board(id as u32));
        on!(on_move_board, |s, id, delta| s.move_board(id as u32, delta));
        on!(on_create_board, |s, name, cover| s
            .create_board(name.to_string(), cover.to_string()));
        on!(on_delete_board, |s, id| s.delete_board(id as u32));
        on!(on_merge_board, |s, id, dest, tag| s.merge_board(
            id as u32,
            dest as u32,
            tag.to_string()
        ));
        on!(on_import_files, |s| s.import_files());
        on!(on_import_folder, |s| s.import_folder());
        on!(on_refresh_folders, |s| s.refresh_folders());
        // an empty path means the picker was cancelled
        on!(on_set_cover, |s, path| {
            if !path.is_empty() {
                s.apply_cover(path.to_string());
            }
        });
        on!(on_remove_cover, |s| s.apply_cover(String::new()));
        a.on_pick_image(|| pick_image().into());

        // tags
        on!(on_select_tag, |s, kind, name| s
            .select_tag(kind, name.to_string()));
        on!(on_create_tag, |s, name| s.create_tag(name.to_string()));
        on!(on_rename_tag, |s, old, new| s
            .rename_tag(old.to_string(), new.to_string()));
        on!(on_delete_tag, |s, tag| s.delete_tag(tag.to_string()));
        on!(on_tag_to_board, |s, tag, name| s
            .tag_to_board(tag.to_string(), name.to_string()));
        on!(on_move_tag, |s, tag, dest| s
            .move_tag(tag.to_string(), dest as u32));
        on!(on_move_tag_order, |s, tag, delta| s
            .move_tag_order(tag.to_string(), delta));

        // views
        on!(on_search_changed, |s, text| s.set_search(text.to_string()));
        on!(on_set_view_mode, |s, mode| s.set_view_mode(mode));
        on!(on_set_zoom, |s, level| s.set_zoom(Some(level)));
        on!(on_reset_zoom, |s| s.set_zoom(None));
        on!(on_columns_changed, |s, cols| s
            .set_columns(cols.max(1) as usize));
        on!(on_open_album, |s, name| s
            .open_album(Some(name.to_string())));
        on!(on_close_album, |s| s.open_album(None));

        // sounds
        on!(on_select_sound, |s, id| s.select_sound(if id < 0 {
            None
        } else {
            Some(id as u32)
        }));
        on!(on_play_sound, |s, id| s.play_by_hand(id as u32));
        on!(on_add_to_queue, |s, id| s.add_to_queue(id as u32));
        on!(on_remove_from_queue, |s, index| s
            .remove_from_queue(index as usize));
        on!(on_clear_queue, |s| s.clear_queue());
        on!(on_delete_sound, |s, id| s.delete_sound(id as u32));
        on!(on_begin_hotkey, |s, id| s
            .begin_capture(Capture::Sound(id as u32)));
        on!(on_cancel_hotkey, |s| s.end_capture());
        on!(on_clear_hotkey, |s, id| s.clear_hotkey(id as u32));
        on!(on_set_sound_volume, |s, id, v| s
            .set_sound_volume(id as u32, Some(v)));
        on!(on_reset_sound_volume, |s, id| s
            .set_sound_volume(id as u32, None));
        on!(on_set_sound_loop, |s, id, on| s
            .set_sound_loop(id as u32, Some(on)));
        on!(on_reset_sound_loop, |s, id| s
            .set_sound_loop(id as u32, None));
        on!(on_add_sound_tag, |s, id, tag| s
            .add_sound_tag(id as u32, tag.to_string()));
        on!(on_remove_sound_tag, |s, id, tag| s
            .remove_sound_tag(id as u32, tag.to_string()));

        // general panel
        on!(on_set_master_volume, |s, v| s.set_master_volume(v));
        on!(on_set_default_loop, |s, v| {
            s.update_settings(|x| x.default_loop = v);
            s.refresh_library();
        });
        on!(on_set_normalize, |s, v| {
            s.update_settings(|x| x.normalize = v);
        });
        on!(on_set_normalize_strength, |s, v| {
            s.update_settings(|x| x.normalize_strength = v);
        });
        on!(on_toggle_shuffle, |s| s.toggle_shuffle());
        on!(on_play_all, |s| s.play_all());
        on!(on_set_play_all_shuffle, |s, v| {
            s.update_settings(|x| x.play_all_shuffle = v);
        });

        // transport
        on!(on_toggle_pause, |s| s.toggle_pause());
        on!(on_stop, |s| s.stop_open_board());
        on!(on_seek, |s, ratio| s.seek_ratio(ratio));
        on!(on_skip, |s, delta| s.skip_by(delta as i64));
        on!(on_previous, |s| s.previous());
        on!(on_next, |s| s.next());

        // settings
        on!(on_select_output, |s, name| {
            // clicking a device adds it to the outputs, clicking it again removes it
            s.update_settings(|x| {
                if let Some(pos) = x.outputs.iter().position(|o| *o == name.as_str()) {
                    x.outputs.remove(pos);
                } else {
                    x.outputs.push(name.to_string());
                }
            });
            s.restart_live();
        });
        on!(on_toggle_live, |s| s.toggle_live());
        on!(on_open_live_apps, |s| s.open_live_apps());
        on!(on_toggle_live_app, |s, name| s
            .toggle_live_app(name.as_str()));
        on!(on_add_live_app, |s| s.add_live_app());
        on!(on_refresh_live_apps, |s| s.refresh_live_apps());
        on!(on_search_live_apps, |s, text| {
            s.st.borrow_mut().live_app_search = text.to_string();
            s.rebuild_live_apps();
        });
        on!(on_refresh_outputs, |s| s.refresh_outputs());
        on!(on_install_vb, |s| s.install_vb());
        on!(on_set_tray, |s, v| {
            s.update_settings(|x| x.minimize_to_tray = v);
        });
        on!(on_set_startup, |s, v| s.set_startup(v));
        on!(on_set_tab_hotkeys_only, |s, v| {
            s.update_settings(|x| x.tab_hotkeys_only = v);
        });
        on!(on_set_default_zoom, |s, level| {
            s.update_settings(|x| x.grid_zoom = level.clamp(0, ZOOM_LEVELS - 1));
            s.refresh_library();
        });
        on!(on_set_text_scale, |s, percent| {
            s.update_settings(|x| x.text_scale = percent.clamp(TEXT_SCALE_MIN, TEXT_SCALE_MAX));
        });
        on!(on_apply_zoom_all, |s| s.apply_zoom_all());
        on!(on_begin_stop_hotkey, |s| s.begin_capture(Capture::Stop));
        on!(on_clear_stop_hotkey, |s| {
            s.update_settings(|x| x.stop_hotkey.clear());
        });
        a.on_open_url(|url| system::open_url(&url));
        on!(on_dialog_closed, |s| s.end_capture());
    }

    // ---- boards ---------------------------------------------------------------------------

    fn remember_active_board(&self) {
        let Some(id) = self.st.borrow().board else {
            return;
        };
        let index = self
            .ctx
            .state()
            .data_lock()
            .tabs
            .iter()
            .position(|t| t.id == id);
        if let Some(index) = index {
            self.update_settings(|s| s.selected_tab = index as u32);
        }
    }

    pub fn select_board(&self, id: u32) {
        if self.tab_by_id(id).is_none() {
            return;
        }
        {
            let mut st = self.st.borrow_mut();
            if st.board == Some(id) {
                return;
            }
            st.board = Some(id);
            st.selected = None;
            st.filter = TagFilter::All;
            st.search.clear();
            st.album = None;
        }
        // the capture target lives on the board that was just left
        if self.st.borrow().capture != Capture::None {
            self.end_capture();
        }
        if let Some(ui) = self.ui() {
            ui.global::<Store>().set_search("".into());
        }
        self.remember_active_board();
        self.refresh_boards();
        self.refresh_library();
        self.refresh_playback();
    }

    fn move_board(&self, id: u32, delta: i32) {
        let mut order: Vec<u32> = self
            .ctx
            .state()
            .data_lock()
            .tabs
            .iter()
            .map(|t| t.id)
            .collect();
        let Some(pos) = order.iter().position(|b| *b == id) else {
            return;
        };
        let to = (pos as i32 + delta).clamp(0, order.len() as i32 - 1) as usize;
        if to == pos {
            return;
        }
        let item = order.remove(pos);
        order.insert(to, item);
        boards::reorder_tabs(self.ctx.state(), order);
        self.remember_active_board();
        self.refresh_boards();
    }

    fn create_board(&self, name: String, cover: String) {
        close_dialog(self);
        let state = self.ctx.state().clone();
        self.background(
            move || boards::create_tab_with_cover(&state, name, cover),
            |s, tab| {
                if let Some(tab) = tab {
                    s.st.borrow_mut().board = None;
                    s.select_board(tab.id);
                    s.refresh_boards();
                }
            },
        );
    }

    fn delete_board(&self, id: u32) {
        close_dialog(self);
        self.stop_board_sound(id);
        let tabs = boards::remove_tab(self.ctx.state(), id);
        self.player.borrow_mut().remove_board(id);
        if self.st.borrow().board == Some(id) {
            let next = tabs.first().map(|t| t.id);
            {
                let mut st = self.st.borrow_mut();
                st.board = next;
                st.selected = None;
                st.filter = TagFilter::All;
                st.album = None;
            }
            self.remember_active_board();
        }
        self.refresh_all();
    }

    fn merge_board(&self, id: u32, dest: u32, tag: String) {
        close_dialog(self);
        self.stop_board_sound(id);
        let Some(tabs) = boards::board_to_tag(self.ctx.state(), id, dest, tag.clone()) else {
            self.toast("Something went wrong. Please try again.");
            return;
        };
        self.player.borrow_mut().remove_board(id);
        let wanted = tag.trim().to_lowercase();
        let spelled = tabs
            .iter()
            .find(|t| t.id == dest)
            .and_then(|t| t.tags.iter().find(|x| x.to_lowercase() == wanted).cloned());
        {
            let mut st = self.st.borrow_mut();
            st.board = Some(dest);
            st.selected = None;
            st.album = None;
            // show what just arrived, using the spelling the board ended up with
            st.filter = spelled.map(TagFilter::Tag).unwrap_or_default();
        }
        self.remember_active_board();
        self.refresh_all();
    }

    fn import_files(&self) {
        let Some(id) = self.st.borrow().board else {
            return;
        };
        let Some(files) = rfd::FileDialog::new()
            .add_filter("Audio", &["mp3", "wav", "flac"])
            .pick_files()
        else {
            return;
        };
        let paths: Vec<String> = files
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        let ctx = self.ctx.clone();
        self.background(
            move || boards::import_files(&ctx, id, &paths),
            |s, _| s.refresh_all(),
        );
    }

    fn import_folder(&self) {
        let Some(id) = self.st.borrow().board else {
            return;
        };
        let Some(folder) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        let ctx = self.ctx.clone();
        self.background(
            move || boards::import_folder(&ctx, id, &folder),
            |s, _| s.refresh_all(),
        );
    }

    /// Imports what was dropped on the window into the open board: folders are scanned, files
    /// are added, anything that is not audio is skipped.
    pub fn import_dropped(&self, dropped: Vec<std::path::PathBuf>) {
        let Some(id) = self.st.borrow().board else {
            self.toast("Create a soundboard first, then drop the files on it.");
            return;
        };
        let ctx = self.ctx.clone();
        self.background(
            move || {
                let (folders, files): (Vec<_>, Vec<_>) =
                    dropped.into_iter().partition(|p| p.is_dir());
                for folder in &folders {
                    boards::import_folder(&ctx, id, folder);
                }
                if !files.is_empty() {
                    let files: Vec<String> = files
                        .iter()
                        .map(|p| p.to_string_lossy().to_string())
                        .collect();
                    boards::import_files(&ctx, id, &files);
                }
            },
            |s, _| s.refresh_all(),
        );
    }

    fn refresh_folders(&self) {
        let Some(id) = self.st.borrow().board else {
            return;
        };
        let ctx = self.ctx.clone();
        self.background(
            move || boards::refresh_imported_folders(&ctx, id),
            |s, _| s.refresh_all(),
        );
    }

    /// Sets the open board's cover; an empty path removes it.
    fn apply_cover(&self, path: String) {
        let Some(id) = self.st.borrow().board else {
            return;
        };
        let state = self.ctx.state().clone();
        self.background(
            move || boards::set_tab_cover(&state, id, &path),
            |s, tab| {
                if tab.is_none() {
                    s.toast("That file could not be read as an image.");
                }
                s.refresh_boards();
                s.refresh_library();
            },
        );
    }

    // ---- tags -----------------------------------------------------------------------------

    fn select_tag(&self, kind: i32, name: String) {
        {
            let mut st = self.st.borrow_mut();
            st.filter = filter_of(kind, &name);
            st.album = None;
        }
        self.refresh_library();
    }

    fn create_tag(&self, name: String) {
        close_dialog(self);
        let Some(id) = self.st.borrow().board else {
            return;
        };
        boards::create_tag(self.ctx.state(), id, name);
        self.refresh_library();
    }

    fn rename_tag(&self, old: String, new: String) {
        close_dialog(self);
        let Some(id) = self.st.borrow().board else {
            return;
        };
        if boards::rename_tag(self.ctx.state(), id, old.clone(), new.clone()).is_some() {
            let mut st = self.st.borrow_mut();
            if st.filter == TagFilter::Tag(old) {
                st.filter = TagFilter::Tag(new.trim().to_string());
            }
        }
        self.refresh_library();
    }

    fn delete_tag(&self, tag: String) {
        let Some(id) = self.st.borrow().board else {
            return;
        };
        boards::delete_tag(self.ctx.state(), id, tag);
        self.refresh_library();
    }

    /// Stops the sound of the open board if it is one of the sounds about to change board.
    fn stop_if_tagged(&self, tab: &Tab, tag: &str) {
        let playing = self
            .player
            .borrow()
            .get(tab.id)
            .and_then(|b| b.playing.as_ref().map(|p| p.sound.id));
        let moving = playing.and_then(|id| tab.sounds.iter().find(|s| s.id == id));
        if moving.is_some_and(|s| s.tags.iter().any(|t| t == tag)) {
            self.stop_board_sound(tab.id);
        }
    }

    fn tag_to_board(&self, tag: String, name: String) {
        close_dialog(self);
        let Some(tab) = self.active_tab() else { return };
        self.stop_if_tagged(&tab, &tag);
        if boards::tag_to_board(self.ctx.state(), tab.id, tag, name).is_none() {
            self.toast("Something went wrong. Please try again.");
        }
        self.refresh_all();
    }

    fn move_tag(&self, tag: String, dest: u32) {
        close_dialog(self);
        let Some(tab) = self.active_tab() else { return };
        self.stop_if_tagged(&tab, &tag);
        if boards::move_tag_to_board(self.ctx.state(), tab.id, tag, dest).is_none() {
            self.toast("Something went wrong. Please try again.");
        }
        self.refresh_all();
    }

    fn move_tag_order(&self, tag: String, delta: i32) {
        let Some(tab) = self.active_tab() else { return };
        // the rail shows saved order first, then tags only found on sounds
        let (counts, _) = tag_counts(&tab);
        let mut order: Vec<String> = counts.into_iter().map(|(t, _)| t).collect();
        let Some(pos) = order.iter().position(|t| *t == tag) else {
            return;
        };
        let to = (pos as i32 + delta).clamp(0, order.len() as i32 - 1) as usize;
        let item = order.remove(pos);
        order.insert(to, item);
        boards::reorder_tags(self.ctx.state(), tab.id, order);
        self.refresh_library();
    }

    // ---- views ----------------------------------------------------------------------------

    fn set_search(&self, text: String) {
        self.st.borrow_mut().search = text;
        self.refresh_library();
    }

    fn set_view_mode(&self, mode: i32) {
        let Some(id) = self.st.borrow().board else {
            return;
        };
        let mode = match mode {
            1 => TabViewMode::List,
            2 => TabViewMode::Album,
            _ => TabViewMode::Cards,
        };
        boards::set_tab_view_mode(self.ctx.state(), id, Some(mode));
        self.st.borrow_mut().album = None;
        self.refresh_library();
    }

    fn set_zoom(&self, level: Option<i32>) {
        let Some(id) = self.st.borrow().board else {
            return;
        };
        boards::set_tab_zoom(
            self.ctx.state(),
            id,
            level.map(|l| l.clamp(0, ZOOM_LEVELS - 1)),
        );
        self.refresh_library();
    }

    fn apply_zoom_all(&self) {
        let ids: Vec<u32> = self
            .ctx
            .state()
            .data_lock()
            .tabs
            .iter()
            .filter(|t| t.zoom.is_some())
            .map(|t| t.id)
            .collect();
        for id in ids {
            boards::set_tab_zoom(self.ctx.state(), id, None);
        }
        self.refresh_library();
    }

    fn set_columns(&self, columns: usize) {
        if self.st.borrow().columns == columns {
            return;
        }
        self.st.borrow_mut().columns = columns;
        self.refresh_library();
    }

    fn open_album(&self, name: Option<String>) {
        self.st.borrow_mut().album = name;
        self.refresh_library();
    }

    // ---- sounds ---------------------------------------------------------------------------

    fn select_sound(&self, id: Option<u32>) {
        self.st.borrow_mut().selected = id;
        if self.st.borrow().capture != Capture::None {
            self.end_capture();
        }
        self.refresh_library();
    }

    fn add_to_queue(&self, sound: u32) {
        if let Some(board) = self.tab_of_sound(sound) {
            self.player.borrow_mut().add_to_queue(board, sound);
            self.refresh_library();
            self.refresh_playback();
        }
    }

    fn remove_from_queue(&self, index: usize) {
        if let Some(board) = self.st.borrow().board {
            self.player.borrow_mut().remove_from_queue(board, index);
            self.refresh_library();
        }
    }

    fn clear_queue(&self) {
        if let Some(board) = self.st.borrow().board {
            self.player.borrow_mut().clear_queue(board);
            self.refresh_library();
            self.refresh_playback();
        }
    }

    fn delete_sound(&self, id: u32) {
        let board = self.tab_of_sound(id);
        let is_playing = board.is_some_and(|b| {
            self.player
                .borrow()
                .get(b)
                .and_then(|p| p.playing.as_ref().map(|x| x.sound.id))
                == Some(id)
        });
        if is_playing {
            self.stop_board_sound(board.unwrap_or_default());
        }
        if boards::delete_sound(self.ctx.state(), id) {
            let mut st = self.st.borrow_mut();
            if st.selected == Some(id) {
                st.selected = None;
            }
            drop(st);
            self.refresh_boards();
            self.refresh_library();
            self.refresh_playback();
        } else {
            self.toast("Failed to delete file");
        }
    }

    fn clear_hotkey(&self, id: u32) {
        boards::set_hotkey(self.ctx.state(), id, Vec::new());
        self.refresh_library();
    }

    fn set_sound_volume(&self, id: u32, volume: Option<i32>) {
        boards::set_custom_local_volume(&self.ctx, id, volume);
        boards::set_custom_remote_volume(&self.ctx, id, volume);
        self.refresh_library();
    }

    fn set_sound_loop(&self, id: u32, repeat: Option<bool>) {
        boards::set_sound_repeat(&self.ctx, id, repeat);
        self.refresh_library();
    }

    fn add_sound_tag(&self, id: u32, tag: String) {
        let Some(tab) = self.active_tab() else { return };
        let Some(sound) = tab.sounds.iter().find(|s| s.id == id) else {
            return;
        };
        let mut tags = sound.tags.clone();
        if tags
            .iter()
            .any(|t| t.to_lowercase() == tag.trim().to_lowercase())
        {
            return;
        }
        tags.push(tag);
        boards::set_sound_tags(self.ctx.state(), id, tags);
        self.refresh_library();
    }

    fn remove_sound_tag(&self, id: u32, tag: String) {
        let Some(tab) = self.active_tab() else { return };
        let Some(sound) = tab.sounds.iter().find(|s| s.id == id) else {
            return;
        };
        let tags: Vec<String> = sound.tags.iter().filter(|t| **t != tag).cloned().collect();
        boards::set_sound_tags(self.ctx.state(), id, tags);
        self.refresh_library();
    }

    // ---- general panel and transport ------------------------------------------------------

    fn set_master_volume(&self, v: i32) {
        self.update_settings(|s| {
            s.local_volume = v;
            s.remote_volume = v;
        });
    }

    fn toggle_shuffle(&self) {
        let Some(tab) = self.active_tab() else { return };
        let was_on = self.player.borrow().get(tab.id).is_some_and(|b| b.shuffle);
        let filter = self.effective_active_filter(&tab);
        // started inside an open album: only that album (and tag) is shuffled
        match (was_on, self.open_album_name()) {
            (false, Some(album)) => {
                self.st.borrow_mut().shuffle_album.insert(tab.id, album);
            }
            _ => {
                self.st.borrow_mut().shuffle_album.remove(&tab.id);
            }
        }
        let pool = self.shuffle_pool(tab.id, &filter);
        let first = self
            .player
            .borrow_mut()
            .toggle_shuffle(tab.id, filter, &pool);
        if was_on {
            self.stop_board_sound(tab.id);
        } else if let Some(first) = first {
            // a looping pick would never finish and freeze the auto-advance chain
            self.start(first, true);
        }
        self.refresh_boards();
        self.refresh_library();
        self.refresh_playback();
        self.leave_if_idle(tab.id, false);
    }

    fn play_all(&self) {
        let Some(tab) = self.active_tab() else { return };
        let running = self.player.borrow().get(tab.id).is_some_and(|b| b.play_all);
        if running {
            // second click: cut the sound and empty the queue, the queue goes first so nothing
            // can start behind the stop
            self.player.borrow_mut().stop_play_all(tab.id);
            self.stop_board_sound(tab.id);
        } else {
            let filter = self.effective_active_filter(&tab);
            let mut pool = self.pool(tab.id, &filter);
            // inside an open album, "play all" plays that album
            if let Some(ui) = self.ui() {
                if self.open_album_name().is_some() {
                    let album: Vec<u32> = ui
                        .global::<Store>()
                        .get_list()
                        .iter()
                        .map(|s| s.id as u32)
                        .collect();
                    pool.retain(|id| album.contains(id));
                }
            }
            let shuffle = self.settings().play_all_shuffle;
            let first = self
                .player
                .borrow_mut()
                .start_play_all(tab.id, pool, shuffle);
            if let Some(first) = first {
                self.start(first, false);
            }
        }
        self.refresh_boards();
        self.refresh_library();
        self.refresh_playback();
        self.leave_if_idle(tab.id, false);
    }

    fn playing_on_open_board(&self) -> Option<(u32, PlayingSound)> {
        let board = self.st.borrow().board?;
        let playing = self.player.borrow().get(board)?.playing.clone()?;
        Some((board, playing))
    }

    fn toggle_pause(&self) {
        let Some((board, p)) = self.playing_on_open_board() else {
            return;
        };
        let updated = if p.paused {
            sounds::resume_sound(&self.ctx, p.id)
        } else {
            sounds::pause_sound(&self.ctx, p.id)
        };
        if let Some(u) = updated {
            self.player.borrow_mut().on_progress(board, &u);
            self.refresh_library();
            self.refresh_playback();
        } else {
            self.toast(if p.paused {
                "Failed to resume"
            } else {
                "Failed to pause"
            });
        }
    }

    fn stop_open_board(&self) {
        let Some(board) = self.st.borrow().board else {
            return;
        };
        self.player.borrow_mut().board(board).play_all = false;
        self.stop_board_sound(board);
        self.refresh_boards();
        self.refresh_library();
        self.refresh_playback();
        self.leave_if_idle(board, true);
    }

    fn seek_to(&self, ms: u64) {
        let Some((board, p)) = self.playing_on_open_board() else {
            return;
        };
        let ms = ms.min(p.length_in_ms);
        if let Some(u) = sounds::seek_sound(&self.ctx, p.id, ms) {
            self.player.borrow_mut().on_progress(board, &u);
            self.refresh_playback();
        } else {
            self.toast("Failed to seek");
        }
    }

    fn seek_ratio(&self, ratio: f32) {
        let Some((_, p)) = self.playing_on_open_board() else {
            return;
        };
        self.seek_to((ratio.clamp(0.0, 1.0) as f64 * p.length_in_ms as f64) as u64);
    }

    fn skip_by(&self, delta_ms: i64) {
        let Some((_, p)) = self.playing_on_open_board() else {
            return;
        };
        self.seek_to((p.read_in_ms as i64 + delta_ms).max(0) as u64);
    }

    fn next(&self) {
        let Some(tab) = self.active_tab() else { return };
        let filter = self
            .player
            .borrow()
            .get(tab.id)
            .map(|b| b.shuffle_filter.clone())
            .unwrap_or_default();
        let pool = self.shuffle_pool(tab.id, &filter);
        let next = self.player.borrow_mut().skip_next(tab.id, &pool);
        self.follow(next);
        self.refresh_library();
    }

    fn previous(&self) {
        let Some(tab) = self.active_tab() else { return };
        let prev = self.player.borrow_mut().skip_previous(tab.id);
        self.follow(prev);
        self.refresh_library();
    }

    // ---- settings -------------------------------------------------------------------------

    pub fn refresh_outputs(&self) {
        self.background(settings_cmd::get_outputs, |s, outputs| {
            s.st.borrow_mut().outputs = outputs;
            s.refresh_settings();
        });
        #[cfg(windows)]
        self.background(
            crate::commands::windows_audio::is_vb_cable_properly_setup,
            |s, ready| {
                s.st.borrow_mut().vb_ready = ready;
                s.refresh_settings();
            },
        );
    }

    /// Switches live mode: the PC's whole sound goes to the virtual microphone.
    fn toggle_live(self: &Rc<Self>) {
        let (live, busy) = {
            let st = self.st.borrow();
            (st.live, st.live_busy)
        };
        if busy {
            return;
        }
        if live {
            self.stop_live(Some("Live mode off"));
            return;
        }
        let Some(engine) = self.ctx.engine().cloned() else {
            return;
        };
        let settings = self.settings();
        self.st.borrow_mut().live_busy = true;
        // opening the devices can take a moment
        self.background(
            move || engine.start_live(&settings),
            |s, result| {
                let dirty = {
                    let mut st = s.st.borrow_mut();
                    st.live_busy = false;
                    std::mem::take(&mut st.live_dirty)
                };
                match result {
                    Ok(()) if dirty => {
                        // the choices changed while it started
                        s.live_started();
                        s.restart_live();
                    }
                    Ok(()) => s.live_started(),
                    Err(LiveError::NoTarget) => s.toast(
                        "Live mode needs the virtual microphone: tick it in Settings > Outputs",
                    ),
                    Err(LiveError::CaptureFailed) => {
                        s.toast("Live mode could not record the sound of the PC")
                    }
                    Err(LiveError::OutputFailed) => {
                        s.toast("Live mode could not open the virtual microphone")
                    }
                    Err(LiveError::NeedsNewerWindows) => s.toast(
                        "Leaving programs out of live mode needs Windows 10 version 2004 or later",
                    ),
                }
            },
        );
    }

    /// Starts live mode over with the current settings, when it is on.
    fn restart_live(self: &Rc<Self>) {
        let (live, busy) = {
            let st = self.st.borrow();
            (st.live, st.live_busy)
        };
        if busy {
            self.st.borrow_mut().live_dirty = true;
        } else if live {
            self.stop_live(None);
            self.toggle_live();
        }
    }

    fn open_live_apps(self: &Rc<Self>) {
        {
            let mut st = self.st.borrow_mut();
            st.live_app_search.clear();
        }
        if let Some(ui) = self.ui() {
            let store = ui.global::<Store>();
            store.set_live_app_search("".into());
            store.set_dialog(10);
        }
        self.rebuild_live_apps();
        self.refresh_live_apps();
    }

    /// Looks the running programs up again; the list is shown as soon as they are known.
    fn refresh_live_apps(&self) {
        self.background(apps::running_apps, |s, running| {
            s.st.borrow_mut().live_apps = running;
            s.rebuild_live_apps();
        });
    }

    /// Fills the dialog's list: the left-out programs first, then those making sound, then the
    /// others, narrowed by the search.
    fn rebuild_live_apps(&self) {
        let Some(ui) = self.ui() else { return };
        let excluded = self.settings().live_excluded;
        let (running, playing, search) = {
            let st = self.st.borrow();
            (
                st.live_apps
                    .iter()
                    .map(|a| a.name.clone())
                    .collect::<Vec<_>>(),
                st.live_apps
                    .iter()
                    .filter(|a| a.playing)
                    .map(|a| a.name.clone())
                    .collect::<Vec<_>>(),
                st.live_app_search.to_lowercase(),
            )
        };
        let items: Vec<LiveAppItem> = apps::merge_apps(running, &playing, &excluded)
            .into_iter()
            .filter(|a| a.name.to_lowercase().contains(search.trim()))
            .map(|a| LiveAppItem {
                excluded: excluded.iter().any(|e| apps::same_app(e, &a.name)),
                name: a.name.into(),
                playing: a.playing,
            })
            .collect();
        let store = ui.global::<Store>();
        store.set_live_apps(model(items));
        store.set_live_excluded_count(excluded.len() as i32);
    }

    fn toggle_live_app(self: &Rc<Self>, name: &str) {
        self.update_settings(|x| {
            if let Some(pos) = x.live_excluded.iter().position(|e| apps::same_app(e, name)) {
                x.live_excluded.remove(pos);
            } else {
                x.live_excluded.push(name.to_string());
            }
        });
        self.rebuild_live_apps();
        self.restart_live();
    }

    /// Adds a program that is not running (or not listed) by picking its executable.
    fn add_live_app(self: &Rc<Self>) {
        let picked = rfd::FileDialog::new()
            .add_filter("Program", &["exe"])
            .pick_file();
        let Some(name) = picked
            .as_deref()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().to_string())
        else {
            return;
        };
        if !self
            .settings()
            .live_excluded
            .iter()
            .any(|e| apps::same_app(e, &name))
        {
            self.toggle_live_app(&name);
        }
    }

    fn live_started(self: &Rc<Self>) {
        {
            let mut st = self.st.borrow_mut();
            st.live = true;
            st.live_level = 0.0;
        }
        if let Some(ui) = self.ui() {
            let store = ui.global::<Store>();
            store.set_live_level(0.0);
            store.set_live_on(true);
        }
        let weak = Rc::downgrade(self);
        self.live_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(50),
            move || {
                if let Some(s) = weak.upgrade() {
                    s.tick_live();
                }
            },
        );
        self.toast("Live mode on: everything the PC plays goes to the virtual microphone");
    }

    /// Moves the bars with the sound, and ends live mode when a device went away.
    fn tick_live(&self) {
        let status = self.ctx.engine().and_then(|e| e.live_status());
        match status {
            Some((peak, true)) => {
                let level = {
                    let mut st = self.st.borrow_mut();
                    // rises at once, falls gently; the root makes quiet sounds visible
                    st.live_level = peak.sqrt().max(st.live_level * 0.8);
                    st.live_level
                };
                if let Some(ui) = self.ui() {
                    ui.global::<Store>().set_live_level(level);
                }
            }
            Some((_, false)) => {
                self.stop_live(Some("Live mode stopped: an audio device went away"))
            }
            None => self.stop_live(None),
        }
    }

    fn stop_live(&self, message: Option<&str>) {
        if let Some(engine) = self.ctx.engine() {
            engine.stop_live();
        }
        self.live_timer.stop();
        {
            let mut st = self.st.borrow_mut();
            st.live = false;
            st.live_level = 0.0;
        }
        if let Some(ui) = self.ui() {
            let store = ui.global::<Store>();
            store.set_live_on(false);
            store.set_live_level(0.0);
        }
        if let Some(message) = message {
            self.toast(message);
        }
    }

    fn install_vb(&self) {
        #[cfg(windows)]
        {
            self.st.borrow_mut().vb_installing = true;
            self.refresh_settings();
            self.background(
                || {
                    crate::commands::windows_audio::install_vb_cable();
                    crate::commands::windows_audio::is_vb_cable_properly_setup()
                },
                |s, ready| {
                    {
                        let mut st = s.st.borrow_mut();
                        st.vb_ready = ready;
                        st.vb_installing = false;
                    }
                    s.refresh_settings();
                },
            );
        }
    }

    fn set_startup(&self, enabled: bool) {
        #[cfg(windows)]
        crate::commands::windows_audio::set_launch_on_startup(enabled);
        self.update_settings(|s| s.launch_on_startup = enabled);
    }
}

fn close_dialog(session: &Session) {
    if let Some(ui) = session.ui() {
        ui.global::<Store>().set_dialog(0);
    }
}

fn pick_image() -> String {
    rfd::FileDialog::new()
        .add_filter("Image", &["png", "jpg", "jpeg", "gif", "webp", "bmp"])
        .pick_file()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default()
}
