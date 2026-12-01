//! The native user interface, written in Slint (`ui/*.slint`). This module is the glue: it
//! owns the session state, turns the library into models the views render, and forwards the
//! views' callbacks to the core.

pub mod convert;
pub mod demo;
pub mod headless;
pub mod session;

slint::include_modules!();

use crate::audio::engine::AudioEngine;
use crate::ctx::{Ctx, Event, EventSink};
use crate::hotkeys::manager::HotkeyManager;
use crate::state::AppState;
use slint::{CloseRequestResponse, ComponentHandle, PhysicalPosition, PhysicalSize};
use std::sync::Arc;

/// Builds the core (state, audio engine, hotkeys) wired to deliver its events to the session.
pub fn build_core(state: AppState) -> Ctx {
    let sink: EventSink = Arc::new(|event: Event| {
        session::with_session(move |s| s.on_event(event));
    });
    let ctx = Ctx::new(state, sink);
    let engine = AudioEngine::new(ctx.clone());
    ctx.set_engine(engine);
    let hotkeys = HotkeyManager::new(ctx.clone());
    ctx.set_hotkeys(hotkeys.clone());
    crate::hotkeys::platform::init(hotkeys);
    ctx
}

fn restore_geometry(ui: &MainWindow, ctx: &Ctx) {
    let (x, y, w, h) = {
        let data = ctx.state().data_lock();
        (data.pos_x, data.pos_y, data.width, data.height)
    };
    if w > 0 && h > 0 {
        ui.window().set_size(PhysicalSize::new(w as u32, h as u32));
    }
    if x >= 0 && y >= 0 {
        ui.window().set_position(PhysicalPosition::new(x, y));
    }
}

fn save_geometry(ui: &MainWindow, ctx: &Ctx) {
    let (pos, size) = (ui.window().position(), ui.window().size());
    // a minimized window reports a far off-screen position and no size: keep the last good one
    if pos.x > -30000 && pos.y > -30000 && size.width > 0 && size.height > 0 {
        let mut data = ctx.state().data_lock();
        data.pos_x = pos.x;
        data.pos_y = pos.y;
        data.width = size.width as i32;
        data.height = size.height as i32;
    }
    ctx.state().persist();
}

/// Files and folders dropped from the file manager onto the window are imported into the open
/// board. winit reports one event per file, so they are gathered for a moment and imported
/// together.
fn accept_dropped_files(ui: &MainWindow) {
    use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::time::Duration;

    let pending: Rc<RefCell<Vec<PathBuf>>> = Rc::default();
    let timer = Rc::new(slint::Timer::default());
    ui.window().on_winit_window_event(move |_, event| {
        if let WindowEvent::DroppedFile(path) = event {
            pending.borrow_mut().push(path.clone());
            let pending = pending.clone();
            timer.start(
                slint::TimerMode::SingleShot,
                Duration::from_millis(150),
                move || {
                    let paths = std::mem::take(&mut *pending.borrow_mut());
                    session::with_session(move |s| s.import_dropped(paths));
                },
            );
        }
        EventResult::Propagate
    });
}

pub fn run() -> Result<(), slint::PlatformError> {
    crate::init_logging();
    if !crate::single_instance::acquire() {
        log::info!("Voxpad is already running, exiting");
        return Ok(());
    }

    let state = AppState::load();
    // older boards reference their cover image in place: convert them before the UI loads
    crate::covers::migrate(&state);
    let ctx = build_core(state);
    crate::commands::boards::spawn_normalization_backfill(ctx.clone());

    let ui = MainWindow::new()?;
    restore_geometry(&ui, &ctx);
    let session = session::Session::new(ctx.clone(), &ui);
    session.refresh_outputs();
    if let Some(message) = crate::config::take_recovery_notice() {
        session.notice(&message);
    }

    let tray = AppTray::new()?;
    tray.set_shown(ctx.state().settings_lock().minimize_to_tray);
    {
        let weak = ui.as_weak();
        tray.on_show_window(move || {
            if let Some(ui) = weak.upgrade() {
                let _ = ui.show();
            }
        });
        let weak = ui.as_weak();
        let quit_ctx = ctx.clone();
        tray.on_quit(move || {
            if let Some(ui) = weak.upgrade() {
                save_geometry(&ui, &quit_ctx);
            }
            let _ = slint::quit_event_loop();
        });
    }
    session.on_settings_changed({
        let tray = tray.as_weak();
        move |minimize| {
            if let Some(tray) = tray.upgrade() {
                tray.set_shown(minimize);
            }
        }
    });

    {
        let weak = ui.as_weak();
        let close_ctx = ctx.clone();
        ui.window().on_close_requested(move || {
            if let Some(ui) = weak.upgrade() {
                save_geometry(&ui, &close_ctx);
            }
            if !close_ctx.state().settings_lock().minimize_to_tray {
                let _ = slint::quit_event_loop();
            }
            // with the tray on, the visible tray icon keeps the event loop alive
            CloseRequestResponse::HideWindow
        });
    }

    ui.show()?;
    accept_dropped_files(&ui);
    slint::run_event_loop_until_quit()?;
    ctx.state().persist();
    Ok(())
}
