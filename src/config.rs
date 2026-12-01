use crate::models::Config;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Voxpad is portable: all state lives in a "data" folder next to the executable, so the
/// whole app folder can be moved anywhere without losing config. Mirrors `Config::path` in
/// the old `config.cpp`.
pub fn config_path() -> PathBuf {
    // tests and the screenshot generator run against a throwaway data folder
    if let Some(dir) = std::env::var_os("VOXPAD_DATA_DIR") {
        return PathBuf::from(dir).join("config.json");
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    exe_dir.join("data").join("config.json")
}

pub fn sounds_dir(tab_id: u32) -> PathBuf {
    config_path()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("data"))
        .join("sounds")
        .join(tab_id.to_string())
}

/// Where a board's cover banner and thumbnail are stored.
pub fn covers_dir(tab_id: u32) -> PathBuf {
    config_path()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("data"))
        .join("covers")
        .join(tab_id.to_string())
}

/// Loads `data/config.json`. Missing file → default config (first run). Corrupted JSON or a
/// schema too old to parse → the file is moved aside as `config_old_<epoch>.json` (never
/// overwritten/lost) and a default config is returned, matching `Config::load`'s recovery
/// behavior in the old backend.
pub fn load() -> Config {
    let path = config_path();
    if !path.exists() {
        log::info!("Config not found, starting with defaults");
        return Config::default();
    }

    let content = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) => {
            log::warn!("Failed to read config: {e}");
            return Config::default();
        }
    };

    // `data` (the sound library) and `settings` are parsed independently: a schema mismatch
    // confined to one of them (e.g. a stray/renamed field in `settings`) must not discard the
    // other. Parsing the whole `Config` in one shot used to mean any single bad field anywhere
    // wiped the in-memory library down to Config::default() — the user's boards would just look
    // gone, with nothing to say why.
    let root: serde_json::Value = match serde_json::from_str(&content) {
        Ok(v) => v,
        Err(e) => {
            log::warn!("Found possibly old/corrupt config format ({e}), moving old config...");
            move_aside(&path);
            return Config::default();
        }
    };

    let mut recovered_partially = false;

    let data = root
        .get("data")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_else(|| {
            log::warn!(
                "Failed to parse config `data` (sound library) — starting with an empty library"
            );
            recovered_partially = true;
            Default::default()
        });

    let settings = root
        .get("settings")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_else(|| {
            log::warn!("Failed to parse config `settings` — falling back to defaults");
            recovered_partially = true;
            Default::default()
        });

    if recovered_partially {
        // Keep a forensic copy of the original file: config.json itself is likely to be
        // overwritten with the recovered (partially-default) config on the very next save.
        backup_copy(&path);
    } else {
        log::info!("Config read");
    }

    let schema_version = root
        .get("schemaVersion")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    Config {
        schema_version,
        data,
        settings,
    }
}

/// What `load` had to do to read the config, for the UI to tell the user once.
static RECOVERY_NOTICE: Mutex<Option<String>> = Mutex::new(None);

fn set_notice(message: String) {
    *RECOVERY_NOTICE.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
}

/// The message about a config that could not be fully read, if any. Returned once.
pub fn take_recovery_notice() -> Option<String> {
    RECOVERY_NOTICE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
}

fn move_aside(path: &Path) {
    let epoch_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    if let Some(parent) = path.parent() {
        let dest = parent.join(format!("config_old_{epoch_nanos}.json"));
        match fs::rename(path, &dest) {
            Ok(()) => set_notice(format!(
                "Your settings file could not be read. It was kept as {} and Voxpad started fresh.",
                dest.file_name().unwrap_or_default().to_string_lossy()
            )),
            Err(e) => log::warn!("Failed to move aside corrupt config: {e}"),
        }
    }
}

/// Like `move_aside`, but copies rather than renames — used when only part of the config failed
/// to parse and `path` should keep being used normally (with defaults substituted for the
/// broken section) rather than replaced.
fn backup_copy(path: &Path) {
    let epoch_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    if let Some(parent) = path.parent() {
        let dest = parent.join(format!("config_old_{epoch_nanos}.json"));
        match fs::copy(path, &dest) {
            Ok(_) => set_notice(format!(
                "Part of your library could not be read. The original was saved as {}.",
                dest.file_name().unwrap_or_default().to_string_lossy()
            )),
            Err(e) => log::warn!("Failed to back up config before partial recovery: {e}"),
        }
    }
}

/// Serializes writers so two saves can never interleave.
static SAVE_LOCK: Mutex<()> = Mutex::new(());

/// Writes `data/config.json`, creating the `data/` directory if needed. The file is written to a
/// temporary sibling and renamed over the original, so a crash mid-write leaves the previous
/// config intact instead of a truncated one.
pub fn save(config: &Config) {
    let _guard = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = config_path();
    if let Some(parent) = path.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            log::error!("Failed to create config directory: {e}");
            return;
        }
    }

    let json = match serde_json::to_string(config) {
        Ok(j) => j,
        Err(e) => {
            log::error!("Failed to serialize config: {e}");
            return;
        }
    };
    let tmp = path.with_extension("json.tmp");
    if let Err(e) = fs::write(&tmp, json) {
        log::error!("Failed to write config: {e}");
        return;
    }
    // on Windows `rename` replaces an existing destination
    if let Err(e) = fs::rename(&tmp, &path) {
        log::error!("Failed to replace config: {e}");
        let _ = fs::remove_file(&tmp);
    } else {
        log::info!("Config written");
    }
}

/// Tests that point `VOXPAD_DATA_DIR` at their own folder must not overlap: they hold this.
#[cfg(test)]
pub static TEST_ENV: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    use super::TEST_ENV as ENV;

    #[test]
    fn save_replaces_the_file_and_leaves_no_temp_file() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("voxpad_cfg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        std::env::set_var("VOXPAD_DATA_DIR", &dir);
        let mut config = Config::default();
        save(&config);
        config.data.pos_x = 321;
        save(&config);
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["data"]["posX"], 321);
        assert!(!path.with_extension("json.tmp").exists());
        std::env::remove_var("VOXPAD_DATA_DIR");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_config_is_kept_aside_and_announced() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("voxpad_cfg_bad_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("VOXPAD_DATA_DIR", &dir);
        fs::write(dir.join("config.json"), "{ not json").unwrap();
        let config = load();
        assert!(config.data.tabs.is_empty());
        let notice = take_recovery_notice().expect("the user must be told");
        assert!(notice.contains("config_old_"), "{notice}");
        assert!(take_recovery_notice().is_none(), "the notice is shown once");
        let kept = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("config_old_"));
        assert!(kept);
        std::env::remove_var("VOXPAD_DATA_DIR");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_field_keeps_the_boards() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("voxpad_cfg_load_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("VOXPAD_DATA_DIR", &dir);
        // no soundIdCounter, width or height in `data`, and one tab without sounds
        fs::write(
            dir.join("config.json"),
            r#"{"data":{"tabs":[{"id":3,"name":"Keep me"},{"id":4,"name":"Me too","sounds":[]}]}}"#,
        )
        .unwrap();
        let config = load();
        assert_eq!(config.data.tabs.len(), 2);
        assert_eq!(config.data.tabs[0].name, "Keep me");
        assert_eq!(config.data.width, 1600);
        assert_eq!(config.schema_version, 0);
        std::env::remove_var("VOXPAD_DATA_DIR");
        let _ = fs::remove_dir_all(&dir);
    }
}
