use std::fs;
use std::io;
use std::path::PathBuf;

use crate::models::AppSettings;
use crate::safe_io::write_bytes_atomic;

pub const MIN_SPLIT_TOKENS: usize = 1_000;

pub fn resolve_settings_path() -> PathBuf {
    if let Some(custom) = std::env::var_os("CODE_KONPO_KUN_SETTINGS_PATH")
        && !custom.is_empty()
    {
        return PathBuf::from(custom);
    }

    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA")
        && !local_app_data.is_empty()
    {
        return PathBuf::from(local_app_data)
            .join("Project2Prompt")
            .join("settings.json");
    }

    if let Some(profile) = std::env::var_os("USERPROFILE")
        && !profile.is_empty()
    {
        return PathBuf::from(profile)
            .join("AppData")
            .join("Local")
            .join("Project2Prompt")
            .join("settings.json");
    }

    PathBuf::from("Project2Prompt").join("settings.json")
}

pub fn load_settings() -> AppSettings {
    let path = resolve_settings_path();
    let Ok(raw) = fs::read_to_string(path) else {
        return AppSettings::default();
    };
    let clean = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
    let mut settings: AppSettings = serde_json::from_str(clean).unwrap_or_default();
    if settings.split_tokens < MIN_SPLIT_TOKENS {
        settings.split_tokens = MIN_SPLIT_TOKENS;
    }
    settings
}

pub fn save_settings(settings: &AppSettings) -> io::Result<()> {
    let path = resolve_settings_path();
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut normalized = settings.clone();
    if normalized.split_tokens < MIN_SPLIT_TOKENS {
        normalized.split_tokens = MIN_SPLIT_TOKENS;
    }

    let json = serde_json::to_string_pretty(&normalized).map_err(io::Error::other)?;
    write_bytes_atomic(&path, json.as_bytes())
}
