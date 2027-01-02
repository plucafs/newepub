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

/// Ensure Linux desktop-data directories include the system locations where
/// Vulkan and EGL driver metadata lives. Some AppImage launchers overwrite or
/// malform `XDG_DATA_DIRS`, leaving wgpu without a usable Vulkan adapter.
pub fn normalize_data_dirs() {
    #[cfg(target_os = "linux")]
    {
        let current = env::var("XDG_DATA_DIRS").unwrap_or_default();
        let normalized = normalized_data_dirs(&current);
        if normalized != current {
            // Called first thing in main, before any threads or renderers start.
            unsafe {
                env::set_var("XDG_DATA_DIRS", normalized);
            }
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn normalized_data_dirs(value: &str) -> String {
    let mut value = value;
    while let Some(rest) = value.strip_prefix("XDG_DATA_DIRS=") {
        value = rest;
    }

    let mut directories: Vec<&str> = Vec::new();
    for directory in value.split(':') {
        if !directory.is_empty() && !directories.contains(&directory) {
            directories.push(directory);
        }
    }
    for system in ["/usr/local/share", "/usr/share"] {
        if !directories.contains(&system) {
            directories.push(system);
        }
    }
    directories.join(":")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_xdg_data_dirs_for_vulkan_driver_discovery() {
        assert_eq!(normalized_data_dirs(""), "/usr/local/share:/usr/share");
        assert_eq!(
            normalized_data_dirs("XDG_DATA_DIRS=/tmp/app/usr/share:"),
            "/tmp/app/usr/share:/usr/local/share:/usr/share"
        );
        assert_eq!(
            normalized_data_dirs("/usr/share:/opt/share:/usr/share"),
            "/usr/share:/opt/share:/usr/local/share"
        );
        assert_eq!(
            normalized_data_dirs("/opt/share:/usr/local/share:/usr/share"),
            "/opt/share:/usr/local/share:/usr/share"
        );
    }
}
