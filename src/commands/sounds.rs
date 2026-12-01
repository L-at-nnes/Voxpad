use crate::ctx::Ctx;
use crate::models::PlayingSound;

pub fn play_sound(ctx: &Ctx, id: u32, no_repeat: bool) -> Option<PlayingSound> {
    let state = ctx.state();
    let (tab_id, sound) = {
        let data = state.data_lock();
        data.tabs.iter().find_map(|t| {
            t.sounds
                .iter()
                .find(|s| s.id == id)
                .map(|s| (t.id, s.clone()))
        })?
    };

    let settings = state.settings_lock().clone();
    let remote_device = settings.outputs.first().map(|s| s.as_str());

    let result = ctx
        .engine()?
        .play(tab_id, &sound, &settings, remote_device, no_repeat);
    if result.is_none() {
        log::warn!("Failed to play sound {id}");
    }
    result
}

pub fn stop_sound(ctx: &Ctx, id: u32) -> bool {
    ctx.engine().is_some_and(|e| e.stop(id))
}

pub fn stop_sounds(ctx: &Ctx) {
    if let Some(engine) = ctx.engine() {
        engine.stop_all();
    }
}

pub fn pause_sound(ctx: &Ctx, id: u32) -> Option<PlayingSound> {
    ctx.engine()?.pause(id)
}

pub fn resume_sound(ctx: &Ctx, id: u32) -> Option<PlayingSound> {
    ctx.engine()?.resume(id)
}

pub fn seek_sound(ctx: &Ctx, id: u32, seek_to: u64) -> Option<PlayingSound> {
    ctx.engine()?.seek(id, seek_to)
}
