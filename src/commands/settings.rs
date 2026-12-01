use crate::audio::devices;
use crate::ctx::Ctx;
use crate::models::{Output, Settings};

pub fn get_settings(ctx: &Ctx) -> Settings {
    ctx.state().settings_lock().clone()
}

/// Stores the new settings, persists them and applies the ones that matter to a sound that is
/// already playing. Returns what was stored.
pub fn change_settings(ctx: &Ctx, new_settings: Settings) -> Settings {
    let state = ctx.state();
    let was_normalizing = state.settings_lock().normalize;
    *state.settings_lock() = new_settings;
    state.persist();
    let result = state.settings_lock().clone();
    if let Some(engine) = ctx.engine() {
        engine.apply_settings_live(&result);
    }
    // sounds imported before the switch was on have no loudness yet
    if result.normalize && !was_normalizing {
        crate::commands::boards::spawn_normalization_backfill(ctx.clone());
    }
    result
}

pub fn get_outputs() -> Vec<Output> {
    devices::list_output_devices()
}
