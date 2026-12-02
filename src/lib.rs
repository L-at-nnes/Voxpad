pub mod audio;
pub mod commands;
pub mod config;
pub mod covers;
pub mod ctx;
pub mod hotkeys;
pub mod metadata;
pub mod models;
pub mod player;
pub mod single_instance;
pub mod state;
pub mod ui;

/// Logs go to `data/voxpad.log` (next to the portable `data/config.json`) — this app has no
/// console window, so stderr goes nowhere the user could see; a plain text file they can just
/// open (or send back) is far more useful for diagnosing playback issues than asking them to
/// launch from a terminal with RUST_LOG set. Also mirrors to stderr for when it *is* run from a
/// terminal.
pub fn init_logging() {
    let log_path = config::config_path().with_file_name("voxpad.log");
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        builder.target(env_logger::Target::Pipe(Box::new(file)));
    }
    builder.init();
    log::info!("=== Voxpad starting, log file: {} ===", log_path.display());
    log_panics();
}

/// A panic in a build without a console would otherwise vanish: with `panic = "abort"` the
/// process just disappears. Write it to the log first, then let the default hook run.
fn log_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!(
            "panic: {info}
{}",
            std::backtrace::Backtrace::force_capture()
        );
        previous(info);
    }));
}
