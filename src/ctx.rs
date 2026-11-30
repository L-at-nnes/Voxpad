use crate::audio::engine::AudioEngine;
use crate::hotkeys::manager::HotkeyManager;
use crate::models::{ErrorCode, PlayingSound};
use crate::state::AppState;
use std::sync::{Arc, OnceLock};

/// What the core tells the user interface. Sent from audio and hotkey threads, so the receiver
/// is responsible for hopping onto its own thread.
#[derive(Debug, Clone)]
pub enum Event {
    SoundPlayed(PlayingSound),
    SoundProgress(PlayingSound),
    SoundFinished(PlayingSound),
    /// A requested stop (button, hotkey, skip, board removal) completed.
    SoundStopped(PlayingSound),
    AllSoundsFinished,
    /// A chord finished while a hotkey capture was active.
    HotkeyReceived(Vec<i32>),
    Error(ErrorCode),
}

pub type EventSink = Arc<dyn Fn(Event) + Send + Sync>;

struct Inner {
    state: AppState,
    sink: EventSink,
    engine: OnceLock<Arc<AudioEngine>>,
    hotkeys: OnceLock<Arc<HotkeyManager>>,
}

/// Cheap-to-clone handle on everything the core owns: persisted state, the audio engine, the
/// hotkey manager and the channel back to the UI.
#[derive(Clone)]
pub struct Ctx(Arc<Inner>);

impl Ctx {
    pub fn new(state: AppState, sink: EventSink) -> Self {
        Ctx(Arc::new(Inner {
            state,
            sink,
            engine: OnceLock::new(),
            hotkeys: OnceLock::new(),
        }))
    }

    pub fn state(&self) -> &AppState {
        &self.0.state
    }

    pub fn emit(&self, event: Event) {
        (self.0.sink)(event);
    }

    pub fn engine(&self) -> Option<&Arc<AudioEngine>> {
        self.0.engine.get()
    }

    pub fn hotkeys(&self) -> Option<&Arc<HotkeyManager>> {
        self.0.hotkeys.get()
    }

    pub fn set_engine(&self, engine: Arc<AudioEngine>) {
        let _ = self.0.engine.set(engine);
    }

    pub fn set_hotkeys(&self, hotkeys: Arc<HotkeyManager>) {
        let _ = self.0.hotkeys.set(hotkeys);
    }
}
