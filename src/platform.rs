//! Abstraction légère des spécificités OS (chemins de configuration, etc.).

use std::path::PathBuf;

/// Dossier de configuration persistant spécifique à l'OS :
/// - Linux : `$XDG_CONFIG_HOME/steamframe-fpv` ou `$HOME/.config/steamframe-fpv`
/// - Windows : `%APPDATA%\steamframe-fpv`
/// - macOS : `$HOME/Library/Application Support/steamframe-fpv`
pub fn config_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        return std::env::var("APPDATA")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(|v| PathBuf::from(v).join("steamframe-fpv"));
    }

    #[cfg(target_os = "macos")]
    {
        return std::env::var("HOME")
            .ok()
            .filter(|h| !h.trim().is_empty())
            .map(|h| {
                PathBuf::from(h)
                    .join("Library")
                    .join("Application Support")
                    .join("steamframe-fpv")
            });
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed).join("steamframe-fpv"));
            }
        }
        std::env::var("HOME")
            .ok()
            .filter(|h| !h.trim().is_empty())
            .map(|h| PathBuf::from(h).join(".config").join("steamframe-fpv"))
    }
}
