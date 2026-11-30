use crate::ctx::Ctx;

/// Starts or cancels the capture of a new key chord.
pub fn request_hotkey(ctx: &Ctx, capture: bool) {
    if let Some(manager) = ctx.hotkeys() {
        manager.should_notify(capture);
    }
}
