use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::PathBuf;

use crate::models::AppSettings;
use crate::safe_io::write_bytes_atomic;

pub const MIN_SPLIT_TOKENS: usize = 1_000;

pub fn resolve_settings_path() -> PathBuf {
    resolve_settings_path_with(|key| std::env::var_os(key))
}

fn resolve_settings_path_with<F>(get_env: F) -> PathBuf
where
    F: Fn(&str) -> Option<OsString>,
{
    if let Some(custom) = get_env("CODE_KONPO_KUN_SETTINGS_PATH")
        && !custom.is_empty()
    {
        return PathBuf::from(custom);
    }

    #[cfg(windows)]
    {
        if let Some(local_app_data) = get_env("LOCALAPPDATA")
            && !local_app_data.is_empty()
        {
            return PathBuf::from(local_app_data)
                .join("Project2Prompt")
                .join("settings.json");
        }

        if let Some(profile) = get_env("USERPROFILE")
            && !profile.is_empty()
        {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join("Project2Prompt")
                .join("settings.json");
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = get_env("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Project2Prompt")
                .join("settings.json");
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = get_env("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return PathBuf::from(xdg)
                .join("Project2Prompt")
                .join("settings.json");
        }

        if let Some(home) = get_env("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home)
                .join(".config")
                .join("Project2Prompt")
                .join("settings.json");
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn env_map<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn custom_settings_path_takes_precedence_and_ignores_empty() {
        let p = resolve_settings_path_with(env_map(&[
            ("CODE_KONPO_KUN_SETTINGS_PATH", "/custom/settings.json"),
            ("XDG_CONFIG_HOME", "/xdg"),
            ("HOME", "/home/tester"),
        ]));
        assert_eq!(p, PathBuf::from("/custom/settings.json"));

        let fallback = resolve_settings_path_with(env_map(&[
            ("CODE_KONPO_KUN_SETTINGS_PATH", ""),
        ]));
        assert_eq!(
            fallback,
            PathBuf::from("Project2Prompt").join("settings.json")
        );
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn linux_prefers_xdg_config_home_and_falls_back_to_home_config() {
        let xdg = resolve_settings_path_with(env_map(&[
            ("XDG_CONFIG_HOME", "/tmp/xdg"),
            ("HOME", "/home/tester"),
        ]));
        assert_eq!(
            xdg,
            PathBuf::from("/tmp/xdg/Project2Prompt/settings.json")
        );

        let home_fallback = resolve_settings_path_with(env_map(&[
            ("XDG_CONFIG_HOME", ""),
            ("HOME", "/home/tester"),
        ]));
        assert_eq!(
            home_fallback,
            PathBuf::from("/home/tester/.config/Project2Prompt/settings.json")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_uses_application_support() {
        let p = resolve_settings_path_with(env_map(&[("HOME", "/Users/tester")]));
        assert_eq!(
            p,
            PathBuf::from("/Users/tester/Library/Application Support/Project2Prompt/settings.json")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_prefers_localappdata_and_falls_back_to_userprofile() {
        let local = resolve_settings_path_with(env_map(&[
            ("LOCALAPPDATA", r"C:\Users\t\AppData\Local"),
            ("USERPROFILE", r"C:\Users\t"),
        ]));
        assert_eq!(
            local,
            PathBuf::from(r"C:\Users\t\AppData\Local\Project2Prompt\settings.json")
        );

        let profile = resolve_settings_path_with(env_map(&[
            ("LOCALAPPDATA", ""),
            ("USERPROFILE", r"C:\Users\t"),
        ]));
        assert_eq!(
            profile,
            PathBuf::from(r"C:\Users\t\AppData\Local\Project2Prompt\settings.json")
        );
    }
}
