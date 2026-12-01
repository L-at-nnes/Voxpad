//! A display-less Slint platform: windows render into a pixel buffer. Used by the UI tests and
//! by the screenshot generator for the docs.

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{PhysicalSize, PlatformError, Rgb8Pixel};
use std::cell::RefCell;
use std::rc::Rc;

thread_local! {
    static WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
}

struct Headless;

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        WINDOW.with(|w| *w.borrow_mut() = Some(window.clone()));
        Ok(window)
    }
}

/// Installs the headless platform for the current thread. Call before creating any component.
pub fn install() {
    // calling it twice on one thread is harmless: the first platform stays
    let _ = slint::platform::set_platform(Box::new(Headless));
}

/// Renders the current thread's window to an RGB8 buffer of the given size. The component must
/// have been shown (`ComponentHandle::show`) first.
pub fn render(width: u32, height: u32) -> Vec<Rgb8Pixel> {
    let window = WINDOW
        .with(|w| w.borrow().clone())
        .expect("no headless window: call install() and create a component first");
    window.set_size(PhysicalSize::new(width, height));
    slint::platform::update_timers_and_animations();
    let mut buffer = vec![Rgb8Pixel::default(); (width * height) as usize];
    window.draw_if_needed(|renderer| {
        renderer.render(&mut buffer, width as usize);
    });
    buffer
}

/// Writes an RGB8 buffer produced by [`render`] as a PNG file.
pub fn save_png(path: &std::path::Path, width: u32, height: u32, pixels: &[Rgb8Pixel]) {
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    image::save_buffer(path, &bytes, width, height, image::ColorType::Rgb8)
        .expect("failed to write the png");
}
