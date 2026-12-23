use crate::model::{DEFAULT_RATE_HALF_LIFE_SECS, MetricMode, SpeedThresholds, ToolSource};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

pub const CONFIG_SCHEMA_VERSION: u32 = 4;

/// Default live fast-scan interval (seconds) for responsive EWMA Orb updates.
pub const DEFAULT_FAST_RATE_REFRESH_SECS: u64 = 3;
pub const RATE_HALF_LIFE_MIN_SECS: u64 = 15;
pub const RATE_HALF_LIFE_MAX_SECS: u64 = 300;

/// Cursor sync interval presets (in seconds). `0` means manual-only.
pub const CURSOR_TTL_MANUAL: u64 = 0;
pub const CURSOR_TTL_1H: u64 = 3_600;
pub const CURSOR_TTL_6H: u64 = 21_600;
pub const CURSOR_TTL_1D: u64 = 86_400;
pub const CURSOR_TTL_MIN_SECS: u64 = 300;
pub const CURSOR_TTL_MAX_SECS: u64 = 604_800;

/// Legacy defaults migrated cleanly on schema upgrades.
const LEGACY_CURSOR_TTL_DEFAULT: u64 = 420;
const LEGACY_FAST_RATE_REFRESH_DEFAULT: u64 = 8;

fn legacy_config_version() -> u32 {
    1
}

/// Default enabled sources: core 4 ON; optional sources (`WorkBuddy`, `OpenCode`) opt-in OFF.
pub fn default_enabled_sources() -> BTreeSet<ToolSource> {
    ToolSource::CORE.into_iter().collect()
}

/// Sanitizes Cursor sync TTL: `0` stays `0` (manual-only); non-zero values clamp to `[5m, 7d]`.
pub fn sanitize_cursor_ttl_secs(ttl_secs: u64) -> u64 {
    if ttl_secs == CURSOR_TTL_MANUAL {
        CURSOR_TTL_MANUAL
    } else {
        ttl_secs.clamp(CURSOR_TTL_MIN_SECS, CURSOR_TTL_MAX_SECS)
    }
}

/// Persistent user configuration saved at `<app_data_dir>/config.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    #[serde(default = "legacy_config_version")]
    pub config_version: u32,
    pub speed_thresholds: SpeedThresholds,
    pub always_on_top: bool,
    pub show_orb: bool,
    pub autostart: bool,
    pub orb_x: Option<f32>,
    pub orb_y: Option<f32>,
    pub metric_mode: MetricMode,
    pub refresh_secs: u64,
    pub fast_rate_refresh_secs: u64,
    /// Continuous-time EWMA half-life in seconds (default `45`, clamped `[15, 300]`).
    pub rate_half_life_secs: u64,
    /// Cursor CLI auto-sync interval in seconds (`0` = manual-only, default `86_400` = 24h).
    pub cursor_ttl_secs: u64,
    /// Active telemetry sources (core 4 enabled by default; optional sources opt-in).
    #[serde(default = "default_enabled_sources")]
    pub enabled_sources: BTreeSet<ToolSource>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            config_version: CONFIG_SCHEMA_VERSION,
            speed_thresholds: SpeedThresholds::default(),
            always_on_top: true,
            show_orb: true,
            autostart: false,
            orb_x: None,
            orb_y: None,
            metric_mode: MetricMode::IncludeCache,
            refresh_secs: 60,
            fast_rate_refresh_secs: DEFAULT_FAST_RATE_REFRESH_SECS,
            rate_half_life_secs: DEFAULT_RATE_HALF_LIFE_SECS,
            cursor_ttl_secs: CURSOR_TTL_1D,
            enabled_sources: default_enabled_sources(),
        }
    }
}

impl AppConfig {
    /// Returns the OS-idiomatic persistent application data directory:
    /// - Windows: `%APPDATA%\token-meter`
    /// - macOS: `~/Library/Application Support/token-meter`
    /// - Linux / Unix: `$XDG_CONFIG_HOME/token-meter` or `~/.config/token-meter`
    pub fn app_data_dir() -> PathBuf {
        #[cfg(windows)]
        {
            if let Ok(appdata) = std::env::var("APPDATA")
                && !appdata.trim().is_empty()
            {
                return PathBuf::from(appdata).join("token-meter");
            }
            if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"))
                && !home.trim().is_empty()
            {
                return PathBuf::from(home).join(".token-meter");
            }
            PathBuf::from("token-meter-data")
        }

        #[cfg(target_os = "macos")]
        {
            if let Ok(home) = std::env::var("HOME")
                && !home.trim().is_empty()
            {
                return PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("token-meter");
            }
            PathBuf::from("token-meter-data")
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
                && !xdg.trim().is_empty()
            {
                return PathBuf::from(xdg).join("token-meter");
            }
            if let Ok(home) = std::env::var("HOME")
                && !home.trim().is_empty()
            {
                return PathBuf::from(home).join(".config").join("token-meter");
            }
            PathBuf::from("token-meter-data")
        }

        #[cfg(not(any(windows, unix)))]
        {
            PathBuf::from("token-meter-data")
        }
    }

    pub fn config_path() -> PathBuf {
        Self::app_data_dir().join("config.json")
    }

    pub fn index_cache_path() -> PathBuf {
        Self::app_data_dir().join("index_cache.json")
    }

    pub fn cursor_cache_path() -> PathBuf {
        Self::app_data_dir().join("cursor_cache.json")
    }

    pub fn load() -> Self {
        Self::load_from(&Self::config_path())
    }

    pub fn is_source_enabled(&self, tool: ToolSource) -> bool {
        self.enabled_sources.contains(&tool)
    }

    pub fn set_source_enabled(&mut self, tool: ToolSource, enabled: bool) {
        if enabled {
            self.enabled_sources.insert(tool);
        } else {
            self.enabled_sources.remove(&tool);
        }
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&raw) {
            Ok(mut cfg) => {
                let mut migrated = false;
                if cfg.config_version < 2 && cfg.cursor_ttl_secs == LEGACY_CURSOR_TTL_DEFAULT {
                    cfg.cursor_ttl_secs = CURSOR_TTL_1D;
                    migrated = true;
                }
                if cfg.config_version < 3 && cfg.enabled_sources.is_empty() {
                    cfg.enabled_sources = default_enabled_sources();
                    migrated = true;
                }
                if cfg.config_version < CONFIG_SCHEMA_VERSION {
                    if cfg.fast_rate_refresh_secs == LEGACY_FAST_RATE_REFRESH_DEFAULT {
                        cfg.fast_rate_refresh_secs = DEFAULT_FAST_RATE_REFRESH_SECS;
                    }
                    if cfg.speed_thresholds == SpeedThresholds::legacy_v1_defaults() {
                        cfg.speed_thresholds = SpeedThresholds::default();
                    }
                    if cfg.rate_half_life_secs == 0 {
                        cfg.rate_half_life_secs = DEFAULT_RATE_HALF_LIFE_SECS;
                    }
                    cfg.config_version = CONFIG_SCHEMA_VERSION;
                    migrated = true;
                }
                cfg.speed_thresholds = cfg.speed_thresholds.sanitized();
                cfg.refresh_secs = cfg.refresh_secs.clamp(10, 3600);
                cfg.fast_rate_refresh_secs = cfg.fast_rate_refresh_secs.clamp(1, 60);
                cfg.rate_half_life_secs = cfg
                    .rate_half_life_secs
                    .clamp(RATE_HALF_LIFE_MIN_SECS, RATE_HALF_LIFE_MAX_SECS);
                cfg.cursor_ttl_secs = sanitize_cursor_ttl_secs(cfg.cursor_ttl_secs);
                if migrated {
                    let _ = cfg.save_to(path);
                }
                cfg
            }
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::config_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create config dir failed: {e}"))?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("serialize config failed: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| format!("write temp config failed: {e}"))?;
        #[cfg(windows)]
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&tmp, path).map_err(|e| format!("rename config failed: {e}"))?;
        Ok(())
    }
}
