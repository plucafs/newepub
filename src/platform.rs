//! Platform-specific data locations and shell integration.

use std::env;
use std::path::PathBuf;

#[cfg(not(windows))]
use std::process::Command;

#[cfg(windows)]
fn app_data_dir(variable: &str, fallback: &[&str]) -> PathBuf {
    if let Some(dir) = env::var_os(variable).filter(|value| !value.is_empty()) {
        return PathBuf::from(dir).join("newepub");
    }
    if let Some(profile) = env::var_os("USERPROFILE").filter(|value| !value.is_empty()) {
        let mut dir = PathBuf::from(profile);
        for part in fallback {
            dir.push(part);
        }
        return dir.join("newepub");
    }
    env::temp_dir().join("newepub")
}

pub fn settings_path() -> PathBuf {
    #[cfg(windows)]
    {
        app_data_dir("APPDATA", &["AppData", "Roaming"]).join("settings.json")
    }
    #[cfg(not(windows))]
    {
        if let Some(config_home) = env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty())
        {
            return PathBuf::from(config_home)
                .join("newepub")
                .join("settings.json");
        }
        if let Some(home) = env::var_os("HOME").filter(|value| !value.is_empty()) {
            return PathBuf::from(home)
                .join(".config")
                .join("newepub")
                .join("settings.json");
        }
        env::temp_dir().join("newepub-settings.json")
    }
}

pub fn positions_path() -> PathBuf {
    #[cfg(windows)]
    {
        app_data_dir("LOCALAPPDATA", &["AppData", "Local"]).join("positions.json")
    }
    #[cfg(not(windows))]
    {
        if let Some(state_home) = env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()) {
            return PathBuf::from(state_home)
                .join("newepub")
                .join("positions.json");
        }
        if let Some(home) = env::var_os("HOME").filter(|value| !value.is_empty()) {
            return PathBuf::from(home)
                .join(".local")
                .join("state")
                .join("newepub")
                .join("positions.json");
        }
        env::temp_dir().join("newepub-positions.json")
    }
}

/// Open an http(s) URL with the user's default browser.
pub fn open_url(target: &str) -> bool {
    #[cfg(windows)]
    {
        open::that(target).is_ok()
    }
    #[cfg(not(windows))]
    {
        if Command::new("xdg-open").arg(target).spawn().is_ok() {
            return true;
        }
        Command::new("gio").args(["open", target]).spawn().is_ok()
    }
}
