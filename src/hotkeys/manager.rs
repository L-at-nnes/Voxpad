use crate::ctx::{Ctx, Event};
use crate::hotkeys::is_close_match;
use crate::models::{Settings, Sound, Tab};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A capture nobody finished is dropped after this long, so a forgotten one cannot leave every
/// global hotkey dead.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(15);

/// Cross-platform hotkey matching/capture state machine — ported 1:1 from the old
/// `hotkeys.cpp`'s `onKeyDown`/`onKeyUp`/`getBestMatch`/`isCloseMatch`. The actual OS-level key
/// listener (Windows low-level hook / Linux XInput2) feeds key events into this via
/// `on_key_down`/`on_key_up`; this struct owns none of the OS specifics.
pub struct HotkeyManager {
    ctx: Ctx,
    pressed_keys: Mutex<Vec<i32>>,
    /// True while the frontend is capturing a new hotkey assignment (`requestHotkey(true)`) —
    /// while set, key events are only used to detect the completed chord, never to trigger a
    /// sound or the stop-hotkey.
    notify: AtomicBool,
    capture_started: Mutex<Option<Instant>>,
}

impl HotkeyManager {
    pub fn new(ctx: Ctx) -> Arc<Self> {
        Arc::new(HotkeyManager {
            ctx,
            pressed_keys: Mutex::new(Vec::new()),
            notify: AtomicBool::new(false),
            capture_started: Mutex::new(None),
        })
    }

    pub fn should_notify(&self, state: bool) {
        self.pressed_keys.lock().unwrap().clear();
        *self.capture_started.lock().unwrap() = state.then(Instant::now);
        self.notify.store(state, Ordering::Relaxed);
    }

    /// Ends a capture that has outlived `CAPTURE_TIMEOUT`.
    fn expire_capture(&self) {
        if !self.notify.load(Ordering::Relaxed) {
            return;
        }
        let expired = self
            .capture_started
            .lock()
            .unwrap()
            .is_none_or(|t| t.elapsed() > CAPTURE_TIMEOUT);
        if expired {
            log::warn!("hotkey capture timed out, back to normal hotkeys");
            self.should_notify(false);
        }
    }

    pub fn on_key_down(&self, key: i32) {
        self.expire_capture();
        {
            let mut pressed = self.pressed_keys.lock().unwrap();
            if pressed.contains(&key) {
                return;
            }
            pressed.push(key);
        }

        if self.notify.load(Ordering::Relaxed) {
            return;
        }

        let state = self.ctx.state();
        let settings = state.settings_lock().clone();
        let pressed_keys = self.pressed_keys.lock().unwrap().clone();

        if !settings.stop_hotkey.is_empty()
            && (pressed_keys == settings.stop_hotkey
                || is_close_match(&pressed_keys, &settings.stop_hotkey))
        {
            if let Some(engine) = self.ctx.engine() {
                engine.stop_all();
            }
            return;
        }

        let best_match = pick_sound(&state.data_lock().tabs, &settings, &pressed_keys);

        if let Some(sound) = best_match {
            if let Some(engine) = self.ctx.engine() {
                let engine = engine.clone();
                let data = state.data_lock();
                let tab_id = data
                    .tabs
                    .iter()
                    .find(|t| t.sounds.iter().any(|s| s.id == sound.id))
                    .map(|t| t.id);
                drop(data);
                if let Some(tab_id) = tab_id {
                    // `engine.play()` decodes the whole file synchronously before it starts
                    // streaming. Doing that inline here would run it on this thread — the
                    // dedicated thread pumping the WH_KEYBOARD_LL hook — and Windows silently
                    // unhooks a low-level hook that takes too long to return (~300ms default),
                    // which would kill every global hotkey until the app is restarted. Hand the
                    // decode+play off to its own thread instead.
                    std::thread::spawn(move || {
                        let remote_device_name = settings.outputs.first().cloned();
                        engine.play(
                            tab_id,
                            &sound,
                            &settings,
                            remote_device_name.as_deref(),
                            false,
                        );
                    });
                }
            }
        }
    }

    pub fn on_key_up(&self, key: i32) {
        let mut pressed = self.pressed_keys.lock().unwrap();
        if self.notify.load(Ordering::Relaxed) && !pressed.is_empty() && pressed.contains(&key) {
            let keys = pressed.clone();
            pressed.clear();
            drop(pressed);
            self.ctx.emit(Event::HotkeyReceived(keys));
        } else {
            pressed.retain(|k| *k != key);
        }
    }

    pub fn press_keys(&self, keys: &[i32]) {
        crate::hotkeys::platform::press_keys(keys);
    }

    pub fn release_keys(&self, keys: &[i32]) {
        crate::hotkeys::platform::release_keys(keys);
    }
}

/// The sound a chord triggers: among the current board's sounds when `tab_hotkeys_only` is on,
/// among all of them otherwise. `selected_tab` is the position of the board in the list, not its id.
fn pick_sound(tabs: &[Tab], settings: &Settings, pressed_keys: &[i32]) -> Option<Sound> {
    if settings.tab_hotkeys_only {
        tabs.get(settings.selected_tab as usize)
            .and_then(|t| get_best_match(t.sounds.iter(), pressed_keys))
    } else {
        get_best_match(tabs.iter().flat_map(|t| t.sounds.iter()), pressed_keys)
    }
}

/// Finds the sound whose hotkey chord best matches `pressed_keys`: an exact match wins
/// outright; otherwise the shortest chord that's a subset of what's held down. Mirrors
/// `getBestMatch` in the old `hotkeys.cpp`.
fn get_best_match<'a>(
    sounds: impl Iterator<Item = &'a Sound>,
    pressed_keys: &[i32],
) -> Option<Sound> {
    let mut best: Option<&Sound> = None;
    for sound in sounds {
        if sound.hotkeys.is_empty() {
            continue;
        }
        if sound.hotkeys == pressed_keys {
            return Some(sound.clone());
        }
        if let Some(current) = best {
            if current.hotkeys.len() <= sound.hotkeys.len() {
                continue;
            }
        }
        if is_close_match(pressed_keys, &sound.hotkeys) {
            best = Some(sound);
        }
    }
    best.cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;
    use std::sync::Arc;

    fn manager() -> Arc<HotkeyManager> {
        let ctx = Ctx::new(AppState::from_config(Default::default()), Arc::new(|_| {}));
        HotkeyManager::new(ctx)
    }

    fn tab(id: u32, sound_id: u32, key: i32) -> Tab {
        Tab {
            id,
            sounds: vec![Sound {
                id: sound_id,
                hotkeys: vec![key],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn current_board_hotkeys_follow_the_position_not_the_id() {
        // board ids 5 and 9 sit at positions 0 and 1 after the board 0 was deleted
        let tabs = vec![tab(5, 1, 65), tab(9, 2, 65)];
        let settings = Settings {
            tab_hotkeys_only: true,
            selected_tab: 1,
            ..Default::default()
        };
        assert_eq!(pick_sound(&tabs, &settings, &[65]).map(|s| s.id), Some(2));
        let all = Settings {
            selected_tab: 1,
            ..Default::default()
        };
        assert_eq!(pick_sound(&tabs, &all, &[65]).map(|s| s.id), Some(1));
    }

    #[test]
    fn a_fresh_capture_survives_key_events() {
        let m = manager();
        m.should_notify(true);
        m.on_key_down(65);
        assert!(m.notify.load(Ordering::Relaxed));
    }

    #[test]
    fn an_abandoned_capture_is_dropped_on_the_next_key() {
        let m = manager();
        m.should_notify(true);
        *m.capture_started.lock().unwrap() =
            Some(Instant::now() - CAPTURE_TIMEOUT - Duration::from_secs(1));
        m.on_key_down(65);
        assert!(!m.notify.load(Ordering::Relaxed));
    }
}
