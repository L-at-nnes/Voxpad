pub fn open_url(url: &str) {
    if let Err(e) = open::that(url) {
        log::warn!("Failed to open url: {e}");
    }
}
