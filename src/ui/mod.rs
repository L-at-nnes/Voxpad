//! The native user interface, written in Slint (`ui/*.slint`). This module is the glue: it
//! owns the session state, turns the library into models the views render, and forwards the
//! views' callbacks to the core.

pub mod headless;

slint::include_modules!();

pub fn run() -> Result<(), slint::PlatformError> {
    crate::init_logging();
    let window = MainWindow::new()?;
    window.run()
}
