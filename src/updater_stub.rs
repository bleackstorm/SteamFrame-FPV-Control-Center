//! Stub léger lorsque la feature Cargo `updater` est désactivée (ex. paquets distro/Flatpak).

#![allow(dead_code)]

use anyhow::{bail, Result};
use std::time::Duration;

pub const GITHUB_REPO: &str = "bleackstorm/SteamFrame-FPV-Control-Center";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: String,
    pub name: String,
    pub body: String,
    pub html_url: String,
    pub prerelease: bool,
    pub published_at: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_api_url: Option<String>,
    pub asset_size: u64,
    pub checksum_url: Option<String>,
    pub checksum_api_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate {
        checked_at: String,
        latest_tag: Option<String>,
    },
    Available(ReleaseInfo),
    Downloading {
        info: ReleaseInfo,
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    Installing {
        info: ReleaseInfo,
        stage: String,
    },
    Installed {
        version: String,
        backup_available: bool,
    },
    Error(String),
}

#[derive(Debug, Clone)]
pub struct UpdateSnapshot {
    pub status: UpdateStatus,
    pub backup_available: bool,
    pub arch: &'static str,
    pub current_exe_display: String,
}

#[derive(Clone, Default)]
pub struct UpdateManager;

impl UpdateManager {
    pub fn new() -> Self {
        Self
    }

    pub fn revision(&self) -> u64 {
        0
    }

    pub fn snapshot(&self) -> UpdateSnapshot {
        UpdateSnapshot {
            status: UpdateStatus::Idle,
            backup_available: false,
            arch: target_arch_token(),
            current_exe_display: std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "Inconnu".to_string()),
        }
    }

    pub fn check_async(
        &self,
        _include_prereleases: bool,
        _initial_delay: Option<Duration>,
        _silent_on_error: bool,
    ) {
    }

    pub fn download_and_install_async(&self, _info: ReleaseInfo) {}

    pub fn rollback_async(&self) {}
}

pub fn target_arch_token() -> &'static str {
    std::env::consts::ARCH
}

pub fn spawn_relaunch_process() -> Result<()> {
    bail!("Auto-updater désactivé à la compilation (feature `updater`)")
}
