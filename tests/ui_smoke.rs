use slint::ComponentHandle;
use voxpad_lib::ui::{headless, MainWindow};

#[test]
fn the_window_renders() {
    headless::install();
    let ui = MainWindow::new().unwrap();
    ui.show().unwrap();
    let (w, h) = (1280, 720);
    let pixels = headless::render(w, h);
    // the background is not pure black: something was drawn
    assert!(pixels.iter().any(|p| p.r > 8 || p.g > 8 || p.b > 8));
    let out = std::env::temp_dir().join("voxpad_smoke.png");
    headless::save_png(&out, w, h, &pixels);
}
