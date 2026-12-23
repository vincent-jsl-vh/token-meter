pub mod aggregate;
pub mod antigravity;
pub mod cache;
pub mod claude;
pub mod codex;
pub mod cursor;
pub mod normalize;
pub mod opencode;
pub mod workbuddy;

use crate::config::{
    AppConfig, RATE_HALF_LIFE_MAX_SECS, RATE_HALF_LIFE_MIN_SECS, sanitize_cursor_ttl_secs,
};
use crate::data::cache::{CachedFileEntry, CompactEvent, FileFingerprint, IndexCache};
use crate::data::claude::ClaudeRecord;
use crate::data::cursor::CursorFetchResult;
use crate::data::workbuddy::WorkBuddyRecord;
use crate::model::{
    DashboardSnapshot, MetricMode, QueryFilter, RateSnapshot, RefreshSummary, SourceHealth,
    SourceStatus, SpeedThresholds, ToolSource, UsageEvent,
};
use chrono::{DateTime, Local, Utc};
use rayon::prelude::*;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime};

/// Resolves the current user's home directory cleanly across Windows, macOS, and Linux.
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Ok(p) = std::env::var("USERPROFILE")
            && !p.trim().is_empty()
        {
            return Some(PathBuf::from(p));
        }
        if let Ok(p) = std::env::var("HOME")
            && !p.trim().is_empty()
        {
            return Some(PathBuf::from(p));
        }
        None
    }

    #[cfg(not(windows))]
    {
        if let Ok(p) = std::env::var("HOME")
            && !p.trim().is_empty()
        {
            return Some(PathBuf::from(p));
        }
        None
    }
}

/// Configurable filesystem roots for all local log sources + cache paths (overrideable in tests).
#[derive(Debug, Clone)]
pub struct DataPaths {
    pub antigravity_root: Option<PathBuf>,
    pub claude_root: Option<PathBuf>,
    pub codex_root: Option<PathBuf>,
    pub codex_config_model: Option<String>,
    pub workbuddy_roots: Vec<PathBuf>,
    pub opencode_roots: Vec<PathBuf>,
    pub index_cache_path: PathBuf,
    pub cursor_cache_path: PathBuf,
}

impl DataPaths {
    pub fn from_environment() -> Self {
        Self {
            antigravity_root: antigravity::default_root(),
            claude_root: claude::default_root(),
            codex_root: codex::default_root(),
            codex_config_model: codex::read_default_config_model(),
            workbuddy_roots: workbuddy::default_roots(),
            opencode_roots: opencode::default_roots(),
            index_cache_path: AppConfig::index_cache_path(),
            cursor_cache_path: AppConfig::cursor_cache_path(),
        }
    }
}

/// Core stateful telemetry engine combining fast incremental JSONL/JSON indexing, global
/// deduplication, async-friendly Cursor caching, optional source toggles, aggregation, and
/// 5-minute live rate.
pub struct DataEngine {
    paths: DataPaths,
    thresholds: SpeedThresholds,
    rate_half_life_secs: u64,
    cursor_ttl_secs: u64,
    enabled_sources: BTreeSet<ToolSource>,
    cache: IndexCache,
    /// Flat combined local events across all currently-enabled local tools.
    local_events: Vec<UsageEvent>,
    /// Subset of `local_events` within the last 2 hours for sub-millisecond 3s EWMA updates.
    recent_rate_events: Vec<UsageEvent>,
    /// Cached Cursor events loaded from disk or background CLI fetch (empty when Cursor disabled).
    cursor_events: Vec<UsageEvent>,
    cursor_last_fetch: Option<DateTime<Utc>>,
    cursor_backfill_progress: Option<(usize, usize)>,
    source_status: HashMap<ToolSource, SourceStatus>,
    cache_dirty: AtomicBool,
    /// Recently-active local files tracked for sub-millisecond 3s `refresh_recent` checks.
    recent_hot_files: Vec<(ToolSource, PathBuf)>,
    /// Timestamp of last directory discovery pass for `refresh_recent` (re-walks every 15s or
    /// immediately whenever any watched top-level root directory's mtime changes).
    last_recent_discover: Option<Instant>,
    /// Last observed mtimes of top-level source roots to detect newly created sessions fast.
    root_dir_mtimes: HashMap<PathBuf, SystemTime>,
}

impl DataEngine {
    /// Creates a new `DataEngine`, immediately hydrating from disk caches without blocking on
    /// network or CLI calls.
    pub fn new(config: AppConfig) -> Self {
        Self::with_paths(config, DataPaths::from_environment())
    }

    pub fn with_paths(config: AppConfig, paths: DataPaths) -> Self {
        let cursor_ttl_secs = sanitize_cursor_ttl_secs(config.cursor_ttl_secs);
        let enabled_sources = config.enabled_sources.clone();
        let cache = IndexCache::load(&paths.index_cache_path);

        let cursor_enabled = enabled_sources.contains(&ToolSource::Cursor);
        let (cursor_events, cursor_last_fetch, cursor_backfill_progress, cursor_status) =
            if cursor_enabled {
                let c = cursor::load_cached_result(&paths.cursor_cache_path, cursor_ttl_secs);
                (c.events, c.status.last_updated, c.backfill_progress, c.status)
            } else {
                let detected =
                    paths.cursor_cache_path.is_file() || cursor::is_cli_available();
                (
                    Vec::new(),
                    None,
                    None,
                    SourceStatus {
                        tool: ToolSource::Cursor,
                        health: SourceHealth::Unavailable,
                        message: None,
                        event_count: 0,
                        file_count: 0,
                        last_updated: None,
                        enabled: false,
                        detected,
                    },
                )
            };

        let mut source_status = HashMap::new();
        for tool in [
            ToolSource::Antigravity,
            ToolSource::ClaudeCode,
            ToolSource::Codex,
            ToolSource::WorkBuddy,
            ToolSource::OpenCode,
        ] {
            let enabled = enabled_sources.contains(&tool);
            let detected = detect_local_source_present(&paths, tool);
            source_status.insert(
                tool,
                SourceStatus {
                    tool,
                    health: if enabled {
                        SourceHealth::Stale
                    } else {
                        SourceHealth::Unavailable
                    },
                    message: if enabled {
                        Some("Pending initial scan".to_string())
                    } else {
                        None
                    },
                    event_count: 0,
                    file_count: 0,
                    last_updated: None,
                    enabled,
                    detected,
                },
            );
        }
        source_status.insert(ToolSource::Cursor, cursor_status);

        let rate_half_life_secs = config
            .rate_half_life_secs
            .clamp(RATE_HALF_LIFE_MIN_SECS, RATE_HALF_LIFE_MAX_SECS);
        let mut engine = Self {
            paths,
            thresholds: config.speed_thresholds.sanitized(),
            rate_half_life_secs,
            cursor_ttl_secs,
            enabled_sources,
            cache,
            local_events: Vec::new(),
            recent_rate_events: Vec::new(),
            cursor_events,
            cursor_last_fetch,
            cursor_backfill_progress,
            source_status,
            cache_dirty: AtomicBool::new(false),
            recent_hot_files: Vec::new(),
            last_recent_discover: None,
            root_dir_mtimes: HashMap::new(),
        };
        engine.rebuild_local_events_from_cache();
        engine
    }

    pub fn cursor_cache_path(&self) -> &Path {
        &self.paths.cursor_cache_path
    }

    pub fn rate_half_life_secs(&self) -> u64 {
        self.rate_half_life_secs
    }

    pub fn set_rate_half_life_secs(&mut self, half_life_secs: u64) {
        self.rate_half_life_secs =
            half_life_secs.clamp(RATE_HALF_LIFE_MIN_SECS, RATE_HALF_LIFE_MAX_SECS);
    }

    pub fn is_source_enabled(&self, tool: ToolSource) -> bool {
        self.enabled_sources.contains(&tool)
    }

    pub fn enabled_sources(&self) -> &BTreeSet<ToolSource> {
        &self.enabled_sources
    }

    /// Detects whether local logs or CLI cache are present on this machine for `tool`.
    pub fn detect_source_present(&self, tool: ToolSource) -> bool {
        if tool == ToolSource::Cursor {
            self.paths.cursor_cache_path.is_file() || cursor::is_cli_available()
        } else {
            detect_local_source_present(&self.paths, tool)
        }
    }

    /// Enables or disables a telemetry source live. Turning a local source ON immediately scans
    /// its files incrementally; turning any source OFF immediately removes its events from queries.
    pub fn set_source_enabled(&mut self, tool: ToolSource, enabled: bool) -> RefreshSummary {
        let changed = if enabled {
            self.enabled_sources.insert(tool)
        } else {
            self.enabled_sources.remove(&tool)
        };

        if tool == ToolSource::Cursor {
            if enabled {
                let c = cursor::load_cached_result(
                    &self.paths.cursor_cache_path,
                    self.cursor_ttl_secs,
                );
                self.cursor_events = c.events;
                self.cursor_last_fetch = c.status.last_updated;
                self.cursor_backfill_progress = c.backfill_progress;
                self.source_status.insert(ToolSource::Cursor, c.status);
            } else {
                self.cursor_events.clear();
                self.cursor_last_fetch = None;
                self.cursor_backfill_progress = None;
                let detected = self.detect_source_present(ToolSource::Cursor);
                self.source_status.insert(
                    ToolSource::Cursor,
                    SourceStatus {
                        tool: ToolSource::Cursor,
                        health: SourceHealth::Unavailable,
                        message: None,
                        event_count: 0,
                        file_count: 0,
                        last_updated: None,
                        enabled: false,
                        detected,
                    },
                );
            }
            return RefreshSummary {
                files_scanned: 0,
                files_reparsed: 0,
                total_events: self.local_events.len() + self.cursor_events.len(),
                elapsed_ms: 0,
            };
        }

        if enabled && changed {
            return self.refresh_local_full();
        }

        self.rebuild_local_events_from_cache();
        let now = Utc::now();
        self.update_local_source_statuses(&HashMap::new(), now);
        RefreshSummary {
            files_scanned: 0,
            files_reparsed: 0,
            total_events: self.local_events.len() + self.cursor_events.len(),
            elapsed_ms: 0,
        }
    }

    pub fn set_speed_thresholds(&mut self, thresholds: SpeedThresholds) {
        self.thresholds = thresholds.sanitized();
    }

    pub fn set_cursor_ttl_secs(&mut self, ttl_secs: u64) {
        self.cursor_ttl_secs = sanitize_cursor_ttl_secs(ttl_secs);
        if let Some(st) = self.source_status.get_mut(&ToolSource::Cursor)
            && st.last_updated.is_some()
            && st.message.is_none()
        {
            if self.cursor_ttl_secs == 0 {
                st.health = SourceHealth::Ok;
            } else if let Some(ts) = st.last_updated {
                let age = Utc::now().signed_duration_since(ts).num_seconds().max(0) as u64;
                st.health = if age > self.cursor_ttl_secs.saturating_mul(2) {
                    SourceHealth::Stale
                } else {
                    SourceHealth::Ok
                };
            }
        }
    }

    /// Performs a full incremental scan across all currently-enabled local sources.
    /// Files whose `(mtime, size)` match the cache are skipped without disk reads; modified or
    /// newly discovered files are parsed in parallel via `rayon`.
    pub fn refresh_local_full(&mut self) -> RefreshSummary {
        let started = Instant::now();
        let now = Utc::now();

        let local_tools = [
            ToolSource::Antigravity,
            ToolSource::ClaudeCode,
            ToolSource::Codex,
            ToolSource::WorkBuddy,
            ToolSource::OpenCode,
        ];

        let mut discovered: Vec<(ToolSource, PathBuf, FileFingerprint)> = Vec::new();
        let mut live_keys: HashSet<String> = HashSet::new();
        let mut scanned_tools: HashSet<ToolSource> = HashSet::new();

        for tool in local_tools {
            if !self.is_source_enabled(tool) {
                continue;
            }
            scanned_tools.insert(tool);
            for p in discover_local_files(&self.paths, tool) {
                if let Some(fp) = FileFingerprint::from_path(&p) {
                    let key = path_cache_key(&p);
                    live_keys.insert(key);
                    discovered.push((tool, p, fp));
                }
            }
        }

        let files_scanned = discovered.len();

        // Remove deleted files only for tools scanned during this pass (preserve cached entries
        // of disabled tools so re-enabling them later is instant).
        let before_len = self.cache.entries.len();
        self.cache
            .entries
            .retain(|k, entry| !scanned_tools.contains(&entry.tool) || live_keys.contains(k));
        let removed_any = self.cache.entries.len() != before_len;

        // Collect only stale or unseen files to reparse in parallel.
        let to_parse: Vec<(ToolSource, PathBuf, String, FileFingerprint)> = discovered
            .iter()
            .filter_map(|(tool, p, fp)| {
                let key = path_cache_key(p);
                if self.cache.is_fresh(&key, *fp) {
                    None
                } else {
                    Some((*tool, p.clone(), key, *fp))
                }
            })
            .collect();

        let files_reparsed = to_parse.len();
        let codex_fallback = self.paths.codex_config_model.clone();

        let parsed_entries: Vec<(String, CachedFileEntry)> = to_parse
            .into_par_iter()
            .filter_map(|(tool, path, key, fp)| {
                let compact = parse_to_compact(tool, &path, codex_fallback.as_deref()).ok()?;
                Some((
                    key,
                    CachedFileEntry {
                        tool,
                        fp,
                        events: compact,
                    },
                ))
            })
            .collect();

        for (key, entry) in parsed_entries {
            self.cache.entries.insert(key, entry);
        }

        if files_reparsed > 0 || removed_any || self.local_events.is_empty() {
            self.rebuild_local_events_from_cache();
        }

        let mut file_counts: HashMap<ToolSource, usize> = HashMap::new();
        for (tool, _, _) in &discovered {
            *file_counts.entry(*tool).or_insert(0) += 1;
        }
        self.update_local_source_statuses(&file_counts, now);
        self.update_recent_hot_set_from_discovered(&discovered);

        if files_reparsed > 0 || removed_any {
            self.cache_dirty.store(true, Ordering::Relaxed);
            self.save_cache();
        }

        RefreshSummary {
            files_scanned,
            files_reparsed,
            total_events: self.local_events.len() + self.cursor_events.len(),
            elapsed_ms: started.elapsed().as_millis() as u64,
        }
    }

    fn update_local_source_statuses(
        &mut self,
        file_counts: &HashMap<ToolSource, usize>,
        now: DateTime<Utc>,
    ) {
        let mut event_counts: HashMap<ToolSource, u64> = HashMap::new();
        for ev in &self.local_events {
            *event_counts.entry(ev.tool).or_insert(0) += 1;
        }

        for tool in [
            ToolSource::Antigravity,
            ToolSource::ClaudeCode,
            ToolSource::Codex,
            ToolSource::WorkBuddy,
            ToolSource::OpenCode,
        ] {
            let enabled = self.is_source_enabled(tool);
            let f_count = if enabled {
                file_counts.get(&tool).copied().unwrap_or_else(|| {
                    self.cache
                        .entries
                        .values()
                        .filter(|e| e.tool == tool)
                        .count()
                })
            } else {
                0
            };
            let e_count = if enabled {
                event_counts.get(&tool).copied().unwrap_or(0)
            } else {
                0
            };
            let detected = if f_count > 0 {
                true
            } else {
                detect_local_source_present(&self.paths, tool)
            };

            let (health, msg, last_updated) = if !enabled {
                (SourceHealth::Unavailable, None, None)
            } else if !detected && f_count == 0 {
                (
                    SourceHealth::Unavailable,
                    Some("Log directory not found".to_string()),
                    Some(now),
                )
            } else {
                (SourceHealth::Ok, None, Some(now))
            };

            self.source_status.insert(
                tool,
                SourceStatus {
                    tool,
                    health,
                    message: msg,
                    event_count: e_count,
                    file_count: f_count,
                    last_updated,
                    enabled,
                    detected,
                },
            );
        }
    }

    /// Fast hot-path pass for 3s live EWMA orb updates:
    /// - Re-stats the small `recent_hot_files` set (typically 1-5 active files -> `<1ms` warm).
    /// - Re-walks enabled source directories only when a watched root directory's mtime changes,
    ///   when `recent_hot_files` has not been seeded yet, or every 15s (to pick up brand-new
    ///   nested session files cleanly without walking 1,000+ files every 3s).
    pub fn refresh_recent(&mut self, lookback_mins: u64) -> RateSnapshot {
        self.refresh_recent_for_mode(lookback_mins, MetricMode::IncludeCache)
    }

    pub fn refresh_recent_for_mode(
        &mut self,
        lookback_mins: u64,
        metric_mode: MetricMode,
    ) -> RateSnapshot {
        const REDISCOVER_INTERVAL_SECS: u64 = 15;
        let cutoff = SystemTime::now()
            .checked_sub(std::time::Duration::from_secs(lookback_mins.max(1) * 60))
            .unwrap_or(SystemTime::UNIX_EPOCH);

        let root_changed = self.check_and_update_root_mtimes();
        let need_rediscover = root_changed
            || self.last_recent_discover.is_none_or(|t| {
                t.elapsed() >= std::time::Duration::from_secs(REDISCOVER_INTERVAL_SECS)
            });

        let mut candidates: Vec<(ToolSource, PathBuf, String, FileFingerprint)> = Vec::new();

        if need_rediscover {
            let hot_cutoff = SystemTime::now()
                .checked_sub(std::time::Duration::from_secs(
                    lookback_mins.max(30) * 60,
                ))
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let mut new_hot: Vec<(ToolSource, PathBuf)> = Vec::new();
            for tool in [
                ToolSource::Antigravity,
                ToolSource::ClaudeCode,
                ToolSource::Codex,
                ToolSource::WorkBuddy,
                ToolSource::OpenCode,
            ] {
                if !self.is_source_enabled(tool) {
                    continue;
                }
                for p in discover_local_files(&self.paths, tool) {
                    let Ok(meta) = std::fs::metadata(&p) else {
                        continue;
                    };
                    let Ok(modified) = meta.modified() else {
                        continue;
                    };
                    if modified >= hot_cutoff {
                        new_hot.push((tool, p.clone()));
                    }
                    if modified < cutoff {
                        continue;
                    }
                    let fp = FileFingerprint::from_metadata(&meta);
                    let key = path_cache_key(&p);
                    if !self.cache.is_fresh(&key, fp) {
                        candidates.push((tool, p, key, fp));
                    }
                }
            }
            self.recent_hot_files = new_hot;
            self.last_recent_discover = Some(Instant::now());
        } else {
            // Fast path: stat ONLY the active hot files (~1-5 files, sub-millisecond).
            for (tool, p) in &self.recent_hot_files {
                if !self.is_source_enabled(*tool) {
                    continue;
                }
                let Ok(meta) = std::fs::metadata(p) else {
                    continue;
                };
                let fp = FileFingerprint::from_metadata(&meta);
                let key = path_cache_key(p);
                if !self.cache.is_fresh(&key, fp) {
                    candidates.push((*tool, p.clone(), key, fp));
                }
            }
        }

        if !candidates.is_empty() {
            let codex_fallback = self.paths.codex_config_model.clone();
            let parsed: Vec<(String, CachedFileEntry)> = candidates
                .into_par_iter()
                .filter_map(|(tool, path, key, fp)| {
                    let compact =
                        parse_to_compact(tool, &path, codex_fallback.as_deref()).ok()?;
                    Some((
                        key,
                        CachedFileEntry {
                            tool,
                            fp,
                            events: compact,
                        },
                    ))
                })
                .collect();

            if !parsed.is_empty() {
                for (key, entry) in parsed {
                    self.cache.entries.insert(key, entry);
                }
                self.cache_dirty.store(true, Ordering::Relaxed);
                self.rebuild_local_events_from_cache();
                let now = Utc::now();
                for tool in [
                    ToolSource::Antigravity,
                    ToolSource::ClaudeCode,
                    ToolSource::Codex,
                    ToolSource::WorkBuddy,
                    ToolSource::OpenCode,
                ] {
                    if self.is_source_enabled(tool)
                        && let Some(st) = self.source_status.get_mut(&tool)
                    {
                        st.last_updated = Some(now);
                    }
                }
            }
        }

        self.current_rate(metric_mode)
    }

    fn update_recent_hot_set_from_discovered(
        &mut self,
        discovered: &[(ToolSource, PathBuf, FileFingerprint)],
    ) {
        let now_secs = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let hot_cutoff_secs = now_secs.saturating_sub(30 * 60);
        self.recent_hot_files = discovered
            .iter()
            .filter(|(_, _, fp)| fp.mtime_secs >= hot_cutoff_secs)
            .map(|(tool, path, _)| (*tool, path.clone()))
            .collect();
        let _ = self.check_and_update_root_mtimes();
        self.last_recent_discover = Some(Instant::now());
    }

    fn check_and_update_root_mtimes(&mut self) -> bool {
        let mut changed = false;
        let mut dirs: Vec<PathBuf> = Vec::new();
        if self.is_source_enabled(ToolSource::Antigravity)
            && let Some(r) = self.paths.antigravity_root.as_ref()
        {
            dirs.push(r.clone());
        }
        if self.is_source_enabled(ToolSource::ClaudeCode)
            && let Some(r) = self.paths.claude_root.as_ref()
        {
            dirs.push(r.clone());
        }
        if self.is_source_enabled(ToolSource::Codex)
            && let Some(r) = self.paths.codex_root.as_ref()
        {
            dirs.push(r.clone());
        }
        if self.is_source_enabled(ToolSource::WorkBuddy) {
            dirs.extend(self.paths.workbuddy_roots.iter().cloned());
        }
        if self.is_source_enabled(ToolSource::OpenCode) {
            dirs.extend(self.paths.opencode_roots.iter().cloned());
        }

        for dir in dirs {
            let Ok(meta) = std::fs::metadata(&dir) else {
                continue;
            };
            let Ok(mtime) = meta.modified() else {
                continue;
            };
            match self.root_dir_mtimes.get(&dir) {
                Some(&prev) if prev == mtime => {}
                _ => {
                    self.root_dir_mtimes.insert(dir, mtime);
                    changed = true;
                }
            }
        }
        changed
    }

    /// Returns `true` when Cursor is enabled and the Cursor TTL has expired.
    /// Returns `false` unconditionally when Cursor is disabled or `cursor_ttl_secs == 0`.
    pub fn needs_cursor_refresh(&self) -> bool {
        if !self.is_source_enabled(ToolSource::Cursor) || self.cursor_ttl_secs == 0 {
            return false;
        }
        match self.cursor_last_fetch {
            None => true,
            Some(ts) => {
                let elapsed = Utc::now().signed_duration_since(ts).num_seconds();
                elapsed < 0 || elapsed as u64 >= self.cursor_ttl_secs
            }
        }
    }

    /// Returns `Some((done_months, total_months))` while one-time per-day Cursor backfill is
    /// still in progress, or `None` once complete (or when Cursor is disabled).
    pub fn cursor_backfill_progress(&self) -> Option<(usize, usize)> {
        if !self.is_source_enabled(ToolSource::Cursor) {
            return None;
        }
        self.cursor_backfill_progress
    }

    /// Returns `true` when Cursor is enabled and completed past months still need daily backfill.
    pub fn needs_cursor_backfill(&self) -> bool {
        self.is_source_enabled(ToolSource::Cursor) && self.cursor_backfill_progress.is_some()
    }

    /// Applies the result of a lock-free background `cursor::fetch_cursor_blocking(...)` or
    /// `cursor::backfill_next_cursor_month_blocking(...)` call.
    pub fn apply_cursor_result(&mut self, mut result: CursorFetchResult) {
        if !self.is_source_enabled(ToolSource::Cursor) {
            self.cursor_events.clear();
            self.cursor_backfill_progress = None;
            result.status.enabled = false;
            result.status.event_count = 0;
            result.status.health = SourceHealth::Unavailable;
            self.source_status.insert(ToolSource::Cursor, result.status);
            return;
        }
        result.status.enabled = true;
        self.cursor_events = result.events;
        self.cursor_last_fetch = Some(result.fetched_at);
        self.cursor_backfill_progress = result.backfill_progress;
        self.source_status.insert(ToolSource::Cursor, result.status);
    }

    /// Convenience synchronous Cursor refresh (prefers background `fetch_cursor_blocking` +
    /// `apply_cursor_result` when called from a UI app holding a mutex).
    pub fn refresh_cursor_blocking(&mut self, force: bool) -> bool {
        if !force && !self.needs_cursor_refresh() {
            return false;
        }
        let res = cursor::fetch_cursor_blocking(&self.paths.cursor_cache_path, 25);
        self.apply_cursor_result(res);
        true
    }

    /// Persists the incremental local file index cache to disk if modified since last save.
    pub fn save_cache(&self) {
        if self.cache_dirty.swap(false, Ordering::AcqRel)
            && self.cache.save(&self.paths.index_cache_path).is_err()
        {
            self.cache_dirty.store(true, Ordering::Release);
        }
    }

    /// Produces a complete `DashboardSnapshot` for the requested `QueryFilter`.
    pub fn query(&self, filter: &QueryFilter) -> DashboardSnapshot {
        self.query_at(filter, Utc::now(), Local::now().date_naive())
    }

    pub fn query_at(
        &self,
        filter: &QueryFilter,
        now: DateTime<Utc>,
        today: chrono::NaiveDate,
    ) -> DashboardSnapshot {
        let mut combined = Vec::with_capacity(self.local_events.len() + self.cursor_events.len());
        combined.extend(self.local_events.iter().cloned());
        combined.extend(self.cursor_events.iter().cloned());

        let status_list: Vec<SourceStatus> = ToolSource::ALL
            .iter()
            .filter_map(|t| self.source_status.get(t).cloned())
            .collect();

        let mut snap = aggregate::build_snapshot_with_half_life(
            &combined,
            filter,
            self.thresholds,
            self.rate_half_life_secs as f64,
            status_list,
            now,
            today,
        );
        snap.cursor_backfill_progress = self.cursor_backfill_progress;
        snap
    }

    /// Computes the current continuous-time EWMA rate snapshot directly using the hot recent slice.
    pub fn current_rate(&self, mode: MetricMode) -> RateSnapshot {
        aggregate::compute_rate_snapshot_with_half_life(
            &self.recent_rate_events,
            mode,
            self.thresholds,
            self.rate_half_life_secs as f64,
            Utc::now(),
        )
    }

    fn rebuild_local_events_from_cache(&mut self) {
        let mut plain_events: Vec<UsageEvent> = Vec::new();
        let mut claude_records: Vec<ClaudeRecord> = Vec::new();
        let mut workbuddy_records: Vec<WorkBuddyRecord> = Vec::new();

        for entry in self.cache.entries.values() {
            if !self.enabled_sources.contains(&entry.tool) {
                continue;
            }
            match entry.tool {
                ToolSource::ClaudeCode => {
                    for c in &entry.events {
                        if let Some(rec) = c.to_claude() {
                            claude_records.push(rec);
                        }
                    }
                }
                ToolSource::WorkBuddy => {
                    for c in &entry.events {
                        if let Some(rec) = c.to_workbuddy() {
                            workbuddy_records.push(rec);
                        }
                    }
                }
                ToolSource::Antigravity | ToolSource::Codex | ToolSource::OpenCode => {
                    for c in &entry.events {
                        if let Some(ev) = c.to_usage(entry.tool) {
                            plain_events.push(ev);
                        }
                    }
                }
                ToolSource::Cursor => {}
            }
        }

        let deduped_claude = claude::deduplicate_global(&claude_records);
        let deduped_workbuddy = workbuddy::deduplicate_global(&workbuddy_records);
        let mut all = Vec::with_capacity(
            plain_events.len() + deduped_claude.len() + deduped_workbuddy.len(),
        );
        all.extend(plain_events);
        all.extend(deduped_claude);
        all.extend(deduped_workbuddy);
        // Keep only the last 2 hours of local events in `recent_rate_events` (comfortably exceeds
        // max 8 * 300s = 40min EWMA horizon + 5min boxcar) so 3s live rate ticks run in < 1ms.
        let recent_cutoff = Utc::now() - chrono::Duration::hours(2);
        self.recent_rate_events = all
            .iter()
            .filter(|ev| ev.timestamp >= recent_cutoff)
            .cloned()
            .collect();
        self.local_events = all;
    }
}

fn discover_local_files(paths: &DataPaths, tool: ToolSource) -> Vec<PathBuf> {
    match tool {
        ToolSource::Antigravity => paths
            .antigravity_root
            .as_deref()
            .map(antigravity::discover_files)
            .unwrap_or_default(),
        ToolSource::ClaudeCode => paths
            .claude_root
            .as_deref()
            .map(claude::discover_files)
            .unwrap_or_default(),
        ToolSource::Codex => paths
            .codex_root
            .as_deref()
            .map(codex::discover_files)
            .unwrap_or_default(),
        ToolSource::WorkBuddy => workbuddy::discover_files(&paths.workbuddy_roots),
        ToolSource::OpenCode => opencode::discover_files(&paths.opencode_roots),
        ToolSource::Cursor => Vec::new(),
    }
}

fn detect_local_source_present(paths: &DataPaths, tool: ToolSource) -> bool {
    match tool {
        ToolSource::Antigravity => paths.antigravity_root.as_deref().is_some_and(Path::exists),
        ToolSource::ClaudeCode => paths.claude_root.as_deref().is_some_and(Path::exists),
        ToolSource::Codex => paths.codex_root.as_deref().is_some_and(Path::exists),
        ToolSource::WorkBuddy => workbuddy::is_detected(&paths.workbuddy_roots),
        ToolSource::OpenCode => opencode::is_detected(&paths.opencode_roots),
        ToolSource::Cursor => paths.cursor_cache_path.is_file() || cursor::is_cli_available(),
    }
}

fn path_cache_key(path: &Path) -> String {
    #[cfg(windows)]
    {
        path.to_string_lossy().to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().into_owned()
    }
}

fn parse_to_compact(
    tool: ToolSource,
    path: &Path,
    codex_fallback: Option<&str>,
) -> Result<Vec<CompactEvent>, String> {
    match tool {
        ToolSource::Antigravity => {
            let events = antigravity::parse_file(path)?;
            Ok(events.iter().map(CompactEvent::from_usage).collect())
        }
        ToolSource::ClaudeCode => {
            let records = claude::parse_file(path)?;
            Ok(records.iter().map(CompactEvent::from_claude).collect())
        }
        ToolSource::Codex => {
            let events = codex::parse_file(path, codex_fallback)?;
            Ok(events.iter().map(CompactEvent::from_usage).collect())
        }
        ToolSource::WorkBuddy => {
            let records = workbuddy::parse_file(path)?;
            Ok(records.iter().map(CompactEvent::from_workbuddy).collect())
        }
        ToolSource::OpenCode => {
            let events = opencode::parse_file(path)?;
            Ok(events.iter().map(CompactEvent::from_usage).collect())
        }
        ToolSource::Cursor => Ok(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        format_date_range, format_percentage, format_rate_compact, format_tokens_compact,
        format_tokens_exact, DateRange, Provider, SpeedTier, TokenBreakdown,
    };
    use chrono::{Duration, NaiveDate, TimeZone};
    use std::io::Cursor as IoCursor;

    #[test]
    fn test_antigravity_parser_and_checkpoint_inheritance() {
        let sample = concat!(
            "{\"step_index\":0,\"type\":\"SYSTEM_MESSAGE\",\"created_at\":\"2026-12-01T10:00:00Z\"}\n",
            "{\"step_index\":1,\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"2026-12-01T10:01:00Z\",\"model\":\"gemini-4-neon-xhigh\",\"input_tokens\":1000,\"cache_read_tokens\":5000,\"output_tokens\":250}\n",
            "{\"step_index\":2,\"type\":\"CHECKPOINT\",\"created_at\":\"2026-12-01T10:05:00Z\",\"model\":null,\"input_tokens\":400,\"cache_read_tokens\":8000,\"output_tokens\":120}\n",
            "{\"step_index\":3,\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"2026-12-01T10:06:00Z\",\"model\":\"gemini-4-carbon-high\",\"input_tokens\":0,\"cache_read_tokens\":0,\"output_tokens\":0}\n"
        );
        let events = antigravity::parse_reader(IoCursor::new(sample)).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].raw_model, "gemini-4-neon-xhigh");
        assert_eq!(events[0].breakdown.total_include_cache(), 6250);
        assert_eq!(events[0].breakdown.total_exclude_cache(), 1250);
        // Checkpoint inherits last seen model in the same session!
        assert_eq!(events[1].raw_model, "gemini-4-neon-xhigh");
        assert_eq!(events[1].breakdown.total_include_cache(), 8520);
    }

    #[test]
    fn test_claude_streaming_dedup_and_synthetic_skip() {
        let sample = concat!(
            // Streaming chunk 1 (partial output)
            "{\"timestamp\":\"2026-11-10T08:00:01Z\",\"requestId\":\"req_1\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-opus-5-5\",\"stop_reason\":null,\"usage\":{\"input_tokens\":10,\"output_tokens\":15,\"cache_read_input_tokens\":30000,\"cache_creation_input_tokens\":2000}}}\n",
            // Streaming chunk 2 (final output with stop_reason)
            "{\"timestamp\":\"2026-11-10T08:00:03Z\",\"requestId\":\"req_1\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-opus-5-5\",\"stop_reason\":\"tool_use\",\"usage\":{\"input_tokens\":10,\"output_tokens\":180,\"cache_read_input_tokens\":30000,\"cache_creation_input_tokens\":2000}}}\n",
            // Duplicate chunk re-emitted out-of-order with smaller output
            "{\"timestamp\":\"2026-11-10T08:00:02Z\",\"requestId\":\"req_1\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-opus-5-5\",\"stop_reason\":null,\"usage\":{\"input_tokens\":10,\"output_tokens\":50,\"cache_read_input_tokens\":30000,\"cache_creation_input_tokens\":2000}}}\n",
            // Synthetic entry must be skipped
            "{\"timestamp\":\"2026-11-10T08:00:04Z\",\"requestId\":\"req_2\",\"message\":{\"id\":\"msg_syn\",\"model\":\"<synthetic>\",\"stop_reason\":\"end_turn\",\"usage\":{\"input_tokens\":999,\"output_tokens\":999,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0}}}\n",
            // Second distinct message
            "{\"timestamp\":\"2026-11-10T08:01:00Z\",\"requestId\":\"req_3\",\"message\":{\"id\":\"msg_2\",\"model\":\"claude-sonnet-5\",\"stop_reason\":\"end_turn\",\"usage\":{\"input_tokens\":100,\"output_tokens\":400,\"cache_read_input_tokens\":10000,\"cache_creation_input_tokens\":500}}}\n"
        );
        let records = claude::parse_reader(IoCursor::new(sample)).unwrap();
        assert_eq!(records.len(), 2);

        // Also test cross-file global dedup (same msg_1:req_1 appearing in a second file)
        let dup_file = concat!(
            "{\"timestamp\":\"2026-11-10T08:00:03Z\",\"requestId\":\"req_1\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-opus-5-5\",\"stop_reason\":\"tool_use\",\"usage\":{\"input_tokens\":10,\"output_tokens\":180,\"cache_read_input_tokens\":30000,\"cache_creation_input_tokens\":2000}}}\n"
        );
        let records2 = claude::parse_reader(IoCursor::new(dup_file)).unwrap();
        let all_recs: Vec<ClaudeRecord> = records.into_iter().chain(records2).collect();
        let deduped = claude::deduplicate_global(&all_recs);
        assert_eq!(deduped.len(), 2);

        let opus = deduped
            .iter()
            .find(|e| e.raw_model == "claude-opus-5-5")
            .unwrap();
        assert_eq!(opus.breakdown.output_tokens, 180);
        assert_eq!(opus.breakdown.total_include_cache(), 32190);
        assert_eq!(opus.breakdown.total_exclude_cache(), 190);
    }

    #[test]
    fn test_codex_delta_math_no_cache_double_count_and_fallback() {
        let sample = concat!(
            "{\"timestamp\":\"2026-11-07T08:50:00Z\",\"type\":\"session_meta\",\"payload\":{\"model_provider\":\"openai\",\"base_instructions\":{\"text\":\"You are Codex, an agent based on GPT-6.\"}}}\n",
            "{\"timestamp\":\"2026-11-07T08:50:10Z\",\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6-luna\"}}\n",
            // Cumulative snapshot 1: input=19254 (includes 12544 cached), output=6, total=19260
            "{\"timestamp\":\"2026-11-07T08:50:20Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":19254,\"cached_input_tokens\":12544,\"cache_write_input_tokens\":0,\"output_tokens\":6,\"reasoning_output_tokens\":2,\"total_tokens\":19260}}}}\n",
            // Cumulative snapshot 2: delta input=10000 (cached delta=8000), delta output=200, delta total=10200
            "{\"timestamp\":\"2026-11-07T08:50:40Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":29254,\"cached_input_tokens\":20544,\"cache_write_input_tokens\":0,\"output_tokens\":206,\"reasoning_output_tokens\":12,\"total_tokens\":29460}}}}\n",
            // Repeated identical cumulative snapshot -> 0 delta (skipped)
            "{\"timestamp\":\"2026-11-07T08:50:45Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":29254,\"cached_input_tokens\":20544,\"cache_write_input_tokens\":0,\"output_tokens\":206,\"reasoning_output_tokens\":12,\"total_tokens\":29460}}}}\n",
            // Counter reset -> falls back cleanly to last_token_usage without underflow
            "{\"timestamp\":\"2026-11-07T08:51:00Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":500,\"cached_input_tokens\":100,\"output_tokens\":50,\"total_tokens\":550},\"last_token_usage\":{\"input_tokens\":500,\"cached_input_tokens\":100,\"output_tokens\":50,\"total_tokens\":550}}}}\n"
        );
        let events = codex::parse_reader(IoCursor::new(sample), None).unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].raw_model, "gpt-6-luna");
        // Verify ZERO double-counting of cached_input_tokens:
        assert_eq!(events[0].breakdown.input_tokens, 6710);
        assert_eq!(events[0].breakdown.cache_read_tokens, 12544);
        assert_eq!(events[0].breakdown.output_tokens, 6);
        assert_eq!(events[0].breakdown.total_include_cache(), 19260);
        assert_eq!(events[0].breakdown.total_exclude_cache(), 6716);

        // Delta 2
        assert_eq!(events[1].breakdown.input_tokens, 2000);
        assert_eq!(events[1].breakdown.cache_read_tokens, 8000);
        assert_eq!(events[1].breakdown.output_tokens, 200);
        assert_eq!(events[1].breakdown.total_include_cache(), 10200);

        // Reset delta 3
        assert_eq!(events[2].breakdown.total_include_cache(), 550);

        // Also test external-import session without turn_context (infers GPT-6 + preserves total_tokens)
        let ext = concat!(
            "{\"timestamp\":\"2026-11-13T14:12:20Z\",\"type\":\"session_meta\",\"payload\":{\"model_provider\":\"openai\",\"base_instructions\":{\"text\":\"You are Codex, an agent based on GPT-6.\"}}}\n",
            "{\"timestamp\":\"2026-11-13T14:12:21Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":0,\"cached_input_tokens\":0,\"output_tokens\":0,\"total_tokens\":9255}}}}\n"
        );
        let ext_ev = codex::parse_reader(IoCursor::new(ext), None).unwrap();
        assert_eq!(ext_ev.len(), 1);
        assert_eq!(ext_ev[0].raw_model, "gpt-6");
        assert_eq!(ext_ev[0].breakdown.total_include_cache(), 9255);
    }

    #[test]
    fn test_cursor_cli_json_parsing_and_empty_message() {
        let empty = "⚠ No usage events found for this period\n";
        let d = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        assert!(cursor::parse_cursor_cli_json(empty, d, d).unwrap().is_empty());

        let json = r#"{
            "command": "daily",
            "data": [{ "date": "2026-12-08", "totalTokens": 1200000, "inputTokens": 100000, "outputTokens": 20000 }],
            "breakdown": [
                { "model": "default", "count": 2, "totalTokens": 1000000, "inputTokens": 80000, "outputTokens": 10000 },
                { "model": "claude-opus-5-thinking-medium", "count": 1, "totalTokens": 200000, "inputTokens": 20000, "outputTokens": 10000 }
            ]
        }"#;
        let since = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let until = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let events = cursor::parse_cursor_cli_json(json, since, until).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].local_date, NaiveDate::from_ymd_opt(2026, 12, 8).unwrap());
        assert_eq!(events[0].breakdown.total_include_cache(), 1_000_000);
        assert_eq!(events[0].breakdown.total_exclude_cache(), 90_000);
        assert_eq!(events[0].breakdown.cache_read_tokens, 910_000);
    }

    #[test]
    fn test_model_normalization_and_cross_tool_merging() {
        assert_eq!(
            normalize::normalize_model("gemini-4-neon-xhigh", Some(ToolSource::Antigravity))
                .display_name,
            "Gemini 4 Neon"
        );
        assert_eq!(
            normalize::normalize_model("gemini-4-neon-medium", Some(ToolSource::Antigravity))
                .model_id,
            normalize::normalize_model("gemini-4-neon-xhigh", Some(ToolSource::Antigravity))
                .model_id
        );
        assert_eq!(
            normalize::normalize_model(
                "gemini-4-hydrogen-tiered-xhigh",
                Some(ToolSource::Antigravity)
            )
            .display_name,
            "Gemini 4 Hydrogen"
        );
        let c1 = normalize::normalize_model("claude-opus-5-5-high", Some(ToolSource::Antigravity));
        let c2 = normalize::normalize_model("claude-opus-5-5", Some(ToolSource::ClaudeCode));
        assert_eq!(c1.model_id, c2.model_id);
        assert_eq!(c1.display_name, "Claude Opus 5.5");
        assert_eq!(c1.provider, Provider::Anthropic);

        let c3 = normalize::normalize_model("claude-4.6-opus-high-thinking", Some(ToolSource::Cursor));
        assert_eq!(c3.model_id, "claude-opus-4.6");
        assert_eq!(c3.display_name, "Claude Opus 4.6");

        let g = normalize::normalize_model("gpt-6-luna", Some(ToolSource::Codex));
        assert_eq!(g.display_name, "GPT-6 Luna");
        assert_eq!(g.provider, Provider::OpenAI);
        assert_eq!(g.base_color_hex, 0xECEEF2);

        let cur = normalize::normalize_model("default", Some(ToolSource::Cursor));
        assert_eq!(cur.display_name, "Cursor Auto");
        assert_eq!(cur.provider, Provider::Cursor);
        assert_eq!(
            normalize::format_agent_model_subtitle(ToolSource::Cursor, Provider::Cursor),
            "Cursor"
        );
        assert_eq!(
            normalize::format_agent_model_subtitle(ToolSource::Antigravity, Provider::Google),
            "Antigravity · Google"
        );
        assert_eq!(
            normalize::format_agent_model_subtitle(ToolSource::ClaudeCode, Provider::Anthropic),
            "Claude Code · Anthropic"
        );
        assert_eq!(
            normalize::format_agent_model_subtitle(ToolSource::Codex, Provider::OpenAI),
            "Codex · OpenAI"
        );
        assert_eq!(
            normalize::format_agent_model_subtitle(ToolSource::Cursor, Provider::Anthropic),
            "Cursor · Anthropic"
        );
        assert_eq!(
            normalize::format_model_subtitle(Provider::Cursor, &[ToolSource::Cursor]),
            "Cursor"
        );
    }

    #[test]
    fn test_multi_day_cursor_aggregate_excluded_from_daily_buckets() {
        let hist_since = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let hist_until = NaiveDate::from_ymd_opt(2026, 11, 22).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 22, 12, 0, 0).unwrap();

        let hist_json = r#"{
            "command": "daily",
            "data": [{ "date": "2026-11-22", "totalTokens": 3000000000, "inputTokens": 200000000, "outputTokens": 20000000 }],
            "breakdown": [
                { "model": "default", "count": 2, "totalTokens": 3000000000, "inputTokens": 200000000, "outputTokens": 20000000 }
            ]
        }"#;
        let today_json = r#"{
            "command": "daily",
            "data": [{ "date": "2026-12-22", "totalTokens": 500000, "inputTokens": 40000, "outputTokens": 10000 }],
            "breakdown": [
                { "model": "default", "count": 1, "totalTokens": 500000, "inputTokens": 40000, "outputTokens": 10000 }
            ]
        }"#;

        let mut events = cursor::parse_cursor_cli_json(hist_json, hist_since, hist_until).unwrap();
        assert!(cursor::is_multi_day_aggregate(&events[0]));

        let today_evs = cursor::parse_cursor_cli_json(today_json, today, today).unwrap();
        assert!(!cursor::is_multi_day_aggregate(&today_evs[0]));
        events.extend(today_evs);

        // Real local event on 2026-11-22 (100M) and 2026-12-22 (200M)
        events.push(UsageEvent {
            timestamp: Utc.with_ymd_and_hms(2026, 11, 22, 10, 0, 0).unwrap(),
            local_date: hist_until,
            tool: ToolSource::Antigravity,
            raw_model: "gemini-4-neon-xhigh".to_string(),
            breakdown: TokenBreakdown::new(10_000_000, 1_000_000, 89_000_000, 0),
        });
        events.push(UsageEvent {
            timestamp: Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap(),
            local_date: today,
            tool: ToolSource::Antigravity,
            raw_model: "gemini-4-neon-xhigh".to_string(),
            breakdown: TokenBreakdown::new(20_000_000, 2_000_000, 178_000_000, 0),
        });

        let snap = aggregate::build_snapshot(
            &events,
            &QueryFilter::default(),
            SpeedThresholds::default(),
            vec![],
            now,
            today,
        );

        // Overview totals & model rows STILL include full 3B historical Cursor total + 500K today
        assert_eq!(snap.total_tokens, 3_300_500_000);
        let cursor_row = snap
            .all_models
            .iter()
            .find(|m| m.model_id == "cursor:cursor-auto")
            .unwrap();
        assert_eq!(cursor_row.primary_tool, ToolSource::Cursor);
        assert_eq!(cursor_row.tokens, 3_000_500_000);
        assert_eq!(cursor_row.subtitle, "Cursor");
        assert_eq!(cursor_row.color_hex, 0x3FD8B6);

        // Daily bucket on 2026-11-22 must NOT contain the 3B multi-day historical dump!
        let nov22 = snap
            .daily_buckets
            .iter()
            .find(|b| b.date == hist_until)
            .unwrap();
        assert_eq!(nov22.total_tokens, 100_000_000);

        // Single-day Cursor slice on 2026-12-22 IS included cleanly with 1:1 matching model_id/color
        let dec22 = snap
            .daily_buckets
            .iter()
            .find(|b| b.date == today)
            .unwrap();
        assert_eq!(dec22.total_tokens, 200_500_000);
        let cur_slice = dec22
            .slices
            .iter()
            .find(|s| s.model_id == cursor_row.model_id)
            .unwrap();
        assert_eq!(cur_slice.color_hex, cursor_row.color_hex);
        assert_eq!(cur_slice.tokens, 500_000);

        // Peak daily bucket is 200.5M, not a fake 3.1B spike
        let max_day = snap
            .daily_buckets
            .iter()
            .map(|b| b.total_tokens)
            .max()
            .unwrap();
        assert_eq!(max_day, 200_500_000);

        // Also verify CursorCacheFile v2 `all_events`:
        // - earliest non-empty completed month stamps at `earliest_active_date`
        // - subsequent completed months stamp at `month_start` (enabling custom monthly queries)
        // - all completed months remain multi-day aggregated (excluded from daily_buckets)
        // - single-day `today_events` stays non-aggregated
        let mut completed_months = std::collections::BTreeMap::new();
        completed_months.insert(
            "2026-04".to_string(),
            cursor::CachedCursorMonth {
                month_start: NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
                month_end: NaiveDate::from_ymd_opt(2026, 4, 30).unwrap(),
                events: vec![UsageEvent {
                    timestamp: Utc.with_ymd_and_hms(2026, 4, 30, 0, 0, 0).unwrap(),
                    local_date: NaiveDate::from_ymd_opt(2026, 4, 30).unwrap(),
                    tool: ToolSource::Cursor,
                    raw_model: "default".to_string(),
                    breakdown: TokenBreakdown::new(400_000_000, 10_000_000, 60_000_000, 0),
                }],
            },
        );
        completed_months.insert(
            "2026-07".to_string(),
            cursor::CachedCursorMonth {
                month_start: NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
                month_end: NaiveDate::from_ymd_opt(2026, 7, 31).unwrap(),
                events: vec![UsageEvent {
                    timestamp: Utc.with_ymd_and_hms(2026, 7, 31, 0, 0, 0).unwrap(),
                    local_date: NaiveDate::from_ymd_opt(2026, 7, 31).unwrap(),
                    tool: ToolSource::Cursor,
                    raw_model: "default".to_string(),
                    breakdown: TokenBreakdown::new(900_000_000, 20_000_000, 280_000_000, 0),
                }],
            },
        );

        let v2_cache = cursor::CursorCacheFile {
            schema_version: cursor::CURSOR_CACHE_SCHEMA_VERSION,
            fetched_at: now,
            cache_day: today,
            completed_months,
            earliest_active_date: Some(NaiveDate::from_ymd_opt(2026, 4, 7).unwrap()),
            daily_history: std::collections::BTreeMap::new(),
            backfilled_months: std::collections::BTreeSet::new(),
            current_month_earlier_events: vec![],
            current_month_week_tail_events: vec![],
            today_events: vec![UsageEvent {
                timestamp: Utc.with_ymd_and_hms(2026, 12, 22, 0, 0, 0).unwrap(),
                local_date: today,
                tool: ToolSource::Cursor,
                raw_model: "default".to_string(),
                breakdown: TokenBreakdown::new(100, 10, 0, 0),
            }],
            last_error: None,
        };
        assert_eq!(v2_cache.backfill_progress(), Some((0, 2)));
        let loaded = v2_cache.all_events();
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded[0].local_date, NaiveDate::from_ymd_opt(2026, 4, 7).unwrap());
        assert!(cursor::is_multi_day_aggregate(&loaded[0]));
        assert_eq!(loaded[1].local_date, NaiveDate::from_ymd_opt(2026, 7, 1).unwrap());
        assert!(cursor::is_multi_day_aggregate(&loaded[1]));
        assert_eq!(loaded[2].local_date, today);
        assert!(!cursor::is_multi_day_aggregate(&loaded[2]));

        // Combined with local logs starting Aug 3:
        // - AllTime Overview starts Apr 7 (Cursor's true earliest active date!)
        // - AllTime Daily Trend starts Aug 3 before backfill (no empty desert or spike!)
        // - AllTime Monthly Trend covers ALL 9 months Apr..Dec (26-04 .. 26-12) immediately!
        // - Custom(Apr 1..Apr 30) returns April's exact 470M Cursor usage!
        let mut combined_v2 = loaded;
        combined_v2.push(UsageEvent {
            timestamp: Utc.with_ymd_and_hms(2026, 8, 3, 10, 0, 0).unwrap(),
            local_date: NaiveDate::from_ymd_opt(2026, 8, 3).unwrap(),
            tool: ToolSource::ClaudeCode,
            raw_model: "claude-opus-5".to_string(),
            breakdown: TokenBreakdown::new(50_000_000, 5_000_000, 45_000_000, 0),
        });
        let snap_all = aggregate::build_snapshot(
            &combined_v2,
            &QueryFilter::default(),
            SpeedThresholds::default(),
            vec![],
            now,
            today,
        );
        assert_eq!(
            snap_all.display_start_date,
            Some(NaiveDate::from_ymd_opt(2026, 4, 7).unwrap())
        );
        assert_eq!(snap_all.display_end_date, Some(today));
        assert_eq!(snap_all.total_tokens, 470_000_000 + 1_200_000_000 + 110 + 100_000_000);
        // Daily buckets span Aug 3..Dec 22 (real daily-granular span before backfill)
        assert_eq!(
            snap_all.daily_buckets.first().unwrap().date,
            NaiveDate::from_ymd_opt(2026, 8, 3).unwrap()
        );
        assert_eq!(snap_all.daily_buckets.last().unwrap().date, today);
        assert_eq!(snap_all.active_days, 2); // Aug 3 + Dec 22
        assert_eq!(
            snap_all.span_days,
            ((today - NaiveDate::from_ymd_opt(2026, 4, 7).unwrap()).num_days() + 1) as usize
        );
        // Monthly buckets span 26-04 .. 26-12 (9 continuous months) including unbackfilled Cursor!
        assert_eq!(snap_all.monthly_buckets.len(), 9);
        assert_eq!(snap_all.monthly_buckets[0].label, "26-04");
        assert_eq!(snap_all.monthly_buckets[0].total_tokens, 470_000_000);
        assert_eq!(snap_all.monthly_buckets[3].label, "26-07");
        assert_eq!(snap_all.monthly_buckets[3].total_tokens, 1_200_000_000);
        assert_eq!(snap_all.monthly_buckets[4].label, "26-08");
        assert_eq!(snap_all.monthly_buckets[4].total_tokens, 100_000_000);
        assert_eq!(snap_all.monthly_buckets[8].label, "26-12");
        assert_eq!(snap_all.monthly_buckets[8].total_tokens, 110);

        let snap_apr = aggregate::build_snapshot(
            &combined_v2,
            &QueryFilter {
                date_range: DateRange::Custom(
                    NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
                    NaiveDate::from_ymd_opt(2026, 4, 30).unwrap(),
                ),
                tool_filter: None,
                metric_mode: MetricMode::IncludeCache,
            },
            SpeedThresholds::default(),
            vec![],
            now,
            today,
        );
        assert_eq!(snap_apr.total_tokens, 470_000_000);
    }

    #[test]
    fn test_cursor_v3_pruned_daily_backfill_and_zero_double_count() {
        let m_start = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
        let m_end = NaiveDate::from_ymd_opt(2026, 4, 30).unwrap();
        let chunks = cursor::week_chunks_for_month(m_start, m_end);
        assert_eq!(chunks.len(), 5);
        assert_eq!(chunks[0], (m_start, NaiveDate::from_ymd_opt(2026, 4, 7).unwrap()));
        assert_eq!(chunks[4], (NaiveDate::from_ymd_opt(2026, 4, 29).unwrap(), m_end));

        // Simulate a sparse month where ONLY week 1 (Apr 1 & Apr 7) and week 5 (Apr 30) have usage.
        // Weeks 2, 3, 4 are 0-token and must be pruned completely (21 day calls skipped!).
        let d1 = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
        let d7 = NaiveDate::from_ymd_opt(2026, 4, 7).unwrap();
        let d30 = NaiveDate::from_ymd_opt(2026, 4, 30).unwrap();
        let day_totals: std::collections::BTreeMap<NaiveDate, u64> =
            [(d1, 6_000_000), (d7, 2_000_000), (d30, 4_000_000)]
                .into_iter()
                .collect();

        let mut query_count = 0usize;
        let backfilled = cursor::backfill_month_pruned_with(m_start, m_end, |s, e| {
            query_count += 1;
            let sum: u64 = day_totals.range(s..=e).map(|(_, &v)| v).sum();
            if sum == 0 {
                return Ok(Vec::new());
            }
            Ok(vec![UsageEvent {
                timestamp: Utc.with_ymd_and_hms(2026, 4, 1, 0, 0, 0).unwrap(),
                local_date: e,
                tool: ToolSource::Cursor,
                raw_model: "default".to_string(),
                breakdown: TokenBreakdown::new(sum, 0, 0, 0),
            }])
        })
        .unwrap();

        // 5 week probes + 7 days (week 1) + 2 days (week 5) = 14 calls instead of 35!
        assert_eq!(query_count, 14);
        assert_eq!(backfilled.len(), 3);
        assert_eq!(backfilled[&d1][0].breakdown.total_include_cache(), 6_000_000);
        assert_eq!(backfilled[&d7][0].breakdown.total_include_cache(), 2_000_000);
        assert_eq!(backfilled[&d30][0].breakdown.total_include_cache(), 4_000_000);

        // Build v3 cache with completed_months["2026-04"] (12M) + empty "2026-02" + backfilled "2026-04"
        let today = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 22, 12, 0, 0).unwrap();
        let mut completed_months = std::collections::BTreeMap::new();
        completed_months.insert(
            "2026-02".to_string(),
            cursor::CachedCursorMonth {
                month_start: NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(),
                month_end: NaiveDate::from_ymd_opt(2026, 2, 28).unwrap(),
                events: vec![],
            },
        );
        completed_months.insert(
            "2026-04".to_string(),
            cursor::CachedCursorMonth {
                month_start: m_start,
                month_end: m_end,
                events: vec![UsageEvent {
                    timestamp: Utc.with_ymd_and_hms(2026, 4, 30, 0, 0, 0).unwrap(),
                    local_date: m_end,
                    tool: ToolSource::Cursor,
                    raw_model: "default".to_string(),
                    breakdown: TokenBreakdown::new(12_000_000, 0, 0, 0),
                }],
            },
        );

        let mut cache = cursor::CursorCacheFile {
            schema_version: cursor::CURSOR_CACHE_SCHEMA_VERSION,
            fetched_at: now,
            cache_day: today,
            completed_months,
            earliest_active_date: Some(d1),
            daily_history: backfilled,
            backfilled_months: ["2026-04".to_string()].into_iter().collect(),
            current_month_earlier_events: vec![],
            current_month_week_tail_events: vec![],
            today_events: vec![],
            last_error: None,
        };
        cache.mark_empty_months_backfilled();
        assert_eq!(cache.backfill_progress(), None);

        // `all_events` emits ONLY the 3 daily_history records (NOT the 12M monthly aggregate!)
        let evs = cache.all_events();
        assert_eq!(evs.len(), 3);
        assert!(evs.iter().all(|e| !cursor::is_multi_day_aggregate(e)));

        let snap = aggregate::build_snapshot(
            &evs,
            &QueryFilter::default(),
            SpeedThresholds::default(),
            vec![],
            now,
            today,
        );
        // Zero double-counting: exact 12M total, 3 active days plotted in daily_buckets!
        assert_eq!(snap.total_tokens, 12_000_000);
        assert_eq!(snap.active_days, 3);
        assert_eq!(snap.daily_buckets.first().unwrap().date, d1);
        assert_eq!(snap.daily_buckets.last().unwrap().date, d30);
        assert_eq!(snap.monthly_buckets.len(), 1);
        assert_eq!(snap.monthly_buckets[0].label, "26-04");
        assert_eq!(snap.monthly_buckets[0].total_tokens, 12_000_000);

        // Verify v2 -> v3 seamless on-disk migration preserves completed_months
        let tmp = std::env::temp_dir().join(format!(
            "token_meter_cursor_v2_mig_{}.json",
            std::process::id()
        ));
        let v2_json = serde_json::json!({
            "schema_version": 2,
            "fetched_at": now.to_rfc3339(),
            "cache_day": "2026-12-22",
            "completed_months": {
                "2026-02": { "month_start": "2026-02-01", "month_end": "2026-02-28", "events": [] },
                "2026-04": { "month_start": "2026-04-01", "month_end": "2026-04-30", "events": [{
                    "timestamp": "2026-04-30T00:00:00Z",
                    "local_date": "2026-04-30",
                    "tool": "cursor",
                    "raw_model": "default",
                    "breakdown": { "input_tokens": 1000, "output_tokens": 0, "cache_read_tokens": 0, "cache_write_tokens": 0 }
                }] }
            },
            "earliest_active_date": "2026-04-01",
            "current_month_earlier_events": [],
            "current_month_week_tail_events": [],
            "today_events": [],
            "last_error": null
        });
        std::fs::write(&tmp, v2_json.to_string()).unwrap();
        let migrated = cursor::load_cache(&tmp).unwrap();
        assert_eq!(migrated.schema_version, 3);
        assert_eq!(migrated.completed_months.len(), 2);
        // Empty 2026-02 auto-counted as done; 2026-04 pending -> Some((1, 2))
        assert_eq!(migrated.backfill_progress(), Some((1, 2)));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn test_cursor_monthly_helpers_and_binary_search() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        let months = cursor::completed_past_months(today, 12);
        assert_eq!(months.len(), 12);
        assert_eq!(months[0].0, "2025-12");
        assert_eq!(months[0].1, NaiveDate::from_ymd_opt(2025, 12, 1).unwrap());
        assert_eq!(months[0].2, NaiveDate::from_ymd_opt(2025, 12, 31).unwrap());
        assert_eq!(months[2].0, "2026-02");
        assert_eq!(months[2].2, NaiveDate::from_ymd_opt(2026, 2, 28).unwrap());
        assert_eq!(months[11].0, "2026-11");
        assert_eq!(months[11].2, NaiveDate::from_ymd_opt(2026, 11, 30).unwrap());

        let (earlier, week_tail) = cursor::current_month_prior_ranges(today);
        assert_eq!(
            earlier,
            Some((
                NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
                NaiveDate::from_ymd_opt(2026, 12, 15).unwrap()
            ))
        );
        assert_eq!(
            week_tail,
            Some((
                NaiveDate::from_ymd_opt(2026, 12, 16).unwrap(),
                NaiveDate::from_ymd_opt(2026, 12, 21).unwrap()
            ))
        );
        assert_eq!(
            cursor::current_month_prior_ranges(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap()),
            (None, None)
        );
        assert_eq!(
            cursor::current_month_prior_ranges(NaiveDate::from_ymd_opt(2026, 12, 4).unwrap()),
            (
                None,
                Some((
                    NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
                    NaiveDate::from_ymd_opt(2026, 12, 3).unwrap()
                ))
            )
        );

        // Verify binary search finds any target day in <= 5 calls
        let m_start = NaiveDate::from_ymd_opt(2025, 12, 1).unwrap();
        let m_end = NaiveDate::from_ymd_opt(2025, 12, 31).unwrap();
        for target_day in [1u32, 16, 26, 31] {
            let target = NaiveDate::from_ymd_opt(2025, 12, target_day).unwrap();
            let mut calls = 0usize;
            let found = cursor::binary_search_first_active_date(m_start, m_end, |s, e| {
                calls += 1;
                Ok(target >= s && target <= e)
            });
            assert_eq!(found, Some(target));
            assert!(calls <= 5, "expected <= 5 binary search calls, got {calls}");
        }
    }

    #[test]
    fn test_aggregation_date_filter_cache_toggle_and_daily_buckets() {
        let d1 = NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap();

        let events = vec![
            // Same model across Antigravity + ClaudeCode -> separate Agent-branded rows!
            UsageEvent {
                timestamp: Utc.with_ymd_and_hms(2026, 12, 18, 10, 0, 0).unwrap(),
                local_date: d1,
                tool: ToolSource::Antigravity,
                raw_model: "claude-opus-5-5-high".to_string(),
                breakdown: TokenBreakdown::new(100, 50, 1000, 0),
            },
            UsageEvent {
                timestamp: Utc.with_ymd_and_hms(2026, 12, 20, 11, 58, 0).unwrap(),
                local_date: d2,
                tool: ToolSource::ClaudeCode,
                raw_model: "claude-opus-5-5".to_string(),
                breakdown: TokenBreakdown::new(200, 100, 2000, 500),
            },
            // Additional models across all 4 Agents so we exercise Top 5 + OtherModelsSummary + Agent palettes
            UsageEvent {
                timestamp: now - Duration::minutes(2),
                local_date: d2,
                tool: ToolSource::Antigravity,
                raw_model: "gemini-4-neon-xhigh".to_string(),
                breakdown: TokenBreakdown::new(500, 100, 5000, 0),
            },
            UsageEvent {
                timestamp: now - Duration::minutes(10),
                local_date: d2,
                tool: ToolSource::Antigravity,
                raw_model: "gemini-4-carbon-high".to_string(),
                breakdown: TokenBreakdown::new(400, 50, 3000, 0),
            },
            UsageEvent {
                timestamp: now - Duration::minutes(20),
                local_date: d2,
                tool: ToolSource::Codex,
                raw_model: "gpt-6-luna".to_string(),
                breakdown: TokenBreakdown::new(300, 50, 1500, 0),
            },
            UsageEvent {
                timestamp: now - Duration::minutes(30),
                local_date: d2,
                tool: ToolSource::Cursor,
                raw_model: "default".to_string(),
                breakdown: TokenBreakdown::new(150, 50, 800, 0),
            },
            UsageEvent {
                timestamp: now - Duration::minutes(40),
                local_date: d2,
                tool: ToolSource::ClaudeCode,
                raw_model: "claude-opus-5".to_string(),
                breakdown: TokenBreakdown::new(50, 10, 200, 0),
            },
        ];

        // 1. AllTime IncludeCache
        let snap = aggregate::build_snapshot(
            &events,
            &QueryFilter {
                date_range: DateRange::AllTime,
                tool_filter: None,
                metric_mode: MetricMode::IncludeCache,
            },
            SpeedThresholds::default(),
            vec![],
            now,
            d2,
        );
        assert_eq!(snap.display_start_date, Some(d1));
        assert_eq!(snap.display_end_date, Some(d2));
        assert_eq!(snap.top_models.len(), 5);
        assert_eq!(snap.all_models.len(), 7);
        assert_eq!(snap.other_models.model_count, 2);
        assert_eq!(snap.other_models.tokens, 1000 + 260);
        assert_eq!(snap.other_models.color_hex, 0x6E737D);
        // Continuous daily buckets: Dec 18, Dec 19 (empty!), Dec 20
        assert_eq!(snap.daily_buckets.len(), 3);
        assert_eq!(snap.daily_buckets[1].total_tokens, 0);

        // Verify Agent-brand grouping, palettes, and subtitles!
        let ag_neon = snap
            .all_models
            .iter()
            .find(|m| m.model_id == "antigravity:gemini-4-neon")
            .unwrap();
        assert_eq!(ag_neon.primary_tool, ToolSource::Antigravity);
        assert_eq!(ag_neon.subtitle, "Antigravity · Google");
        assert_eq!(ag_neon.color_hex, 0x5C9AFF); // Antigravity #0

        let ag_carbon = snap
            .all_models
            .iter()
            .find(|m| m.model_id == "antigravity:gemini-4-carbon")
            .unwrap();
        assert_eq!(ag_carbon.color_hex, 0x75B5FF); // Antigravity #1

        let cl_opus = snap
            .all_models
            .iter()
            .find(|m| m.model_id == "claude_code:claude-opus-5.5")
            .unwrap();
        assert_eq!(cl_opus.primary_tool, ToolSource::ClaudeCode);
        assert_eq!(cl_opus.subtitle, "Claude Code · Anthropic");
        assert_eq!(cl_opus.color_hex, 0xE88A64); // Claude Code #0
        assert_eq!(cl_opus.tool_shares.len(), 1);
        assert_eq!(cl_opus.tokens, 2800);

        let ag_opus = snap
            .all_models
            .iter()
            .find(|m| m.model_id == "antigravity:claude-opus-5.5")
            .unwrap();
        assert_eq!(ag_opus.primary_tool, ToolSource::Antigravity);
        assert_eq!(ag_opus.subtitle, "Antigravity · Anthropic");
        assert_eq!(ag_opus.color_hex, 0x4C7CF0); // Antigravity #2
        assert_eq!(ag_opus.tokens, 1150);

        let cl_opus5 = snap
            .all_models
            .iter()
            .find(|m| m.model_id == "claude_code:claude-opus-5")
            .unwrap();
        assert_eq!(cl_opus5.color_hex, 0xF2B488); // Claude Code #1

        let cx_luna = snap
            .all_models
            .iter()
            .find(|m| m.model_id == "codex:gpt-6-luna")
            .unwrap();
        assert_eq!(cx_luna.primary_tool, ToolSource::Codex);
        assert_eq!(cx_luna.subtitle, "Codex · OpenAI");
        assert_eq!(cx_luna.color_hex, 0xECEFF4); // Codex #0

        // Verify DailyModelSlice matches Top 5 model_id and color_hex 1:1
        let d2_bucket = &snap.daily_buckets[2];
        for top in &snap.top_models {
            if let Some(slice) = d2_bucket.slices.iter().find(|s| s.model_id == top.model_id) {
                assert_eq!(slice.color_hex, top.color_hex);
            }
        }

        // 2. ExcludeCache toggle
        let snap_no_cache = aggregate::build_snapshot(
            &events,
            &QueryFilter {
                date_range: DateRange::Today,
                tool_filter: None,
                metric_mode: MetricMode::ExcludeCache,
            },
            SpeedThresholds::default(),
            vec![],
            now,
            d2,
        );
        assert_eq!(snap_no_cache.daily_buckets.len(), 1);
        assert_eq!(snap_no_cache.total_tokens, 300 + 600 + 450 + 350 + 200 + 60);

        // 3. ToolSource filter
        let snap_codex = aggregate::build_snapshot(
            &events,
            &QueryFilter {
                date_range: DateRange::AllTime,
                tool_filter: Some(ToolSource::Codex),
                metric_mode: MetricMode::IncludeCache,
            },
            SpeedThresholds::default(),
            vec![],
            now,
            d2,
        );
        assert_eq!(snap_codex.all_models.len(), 1);
        assert_eq!(snap_codex.all_models[0].subtitle, "Codex · OpenAI");
        assert_eq!(snap_codex.total_tokens, 1850);
    }

    #[test]
    fn test_5min_sliding_rate_and_speed_tiers() {
        let now = Utc.with_ymd_and_hms(2026, 12, 22, 12, 0, 0).unwrap();
        let today = now.date_naive();
        let th = SpeedThresholds::default();

        // Idle when empty
        let idle = aggregate::compute_rate_snapshot(&[], MetricMode::IncludeCache, th, now);
        assert_eq!(idle.speed_tier, SpeedTier::Idle);
        assert_eq!(idle.tokens_last_5m, 0);

        // Events inside vs outside EWMA horizon + Cursor ignored for live rate
        let evs = vec![
            // Outside 8*H=360s horizon (7 min ago) -> excluded from both EWMA and 5-min sum
            UsageEvent {
                timestamp: now - Duration::minutes(7),
                local_date: today,
                tool: ToolSource::Antigravity,
                raw_model: "gemini-4-neon-xhigh".to_string(),
                breakdown: TokenBreakdown::new(10_000_000, 0, 0, 0),
            },
            // Cursor event inside horizon -> excluded from live rate
            UsageEvent {
                timestamp: now - Duration::minutes(1),
                local_date: today,
                tool: ToolSource::Cursor,
                raw_model: "default".to_string(),
                breakdown: TokenBreakdown::new(50_000_000, 0, 0, 0),
            },
            // 90s ago (= 2 * H = 2 * 45s): weight = 0.25.
            // EWMA rate = 3_000_000 * 0.25 / tau_min ≈ 693,147 tok/min -> Car tier (450K..1.1M)
            UsageEvent {
                timestamp: now - Duration::seconds(90),
                local_date: today,
                tool: ToolSource::Antigravity,
                raw_model: "gemini-4-neon-xhigh".to_string(),
                breakdown: TokenBreakdown::new(500_000, 100_000, 2_400_000, 0),
            },
        ];
        let snap = aggregate::compute_rate_snapshot(&evs, MetricMode::IncludeCache, th, now);
        assert_eq!(snap.tokens_last_5m, 3_000_000);
        let tau_min = (45.0_f64 / 60.0) / std::f64::consts::LN_2;
        let expected_rate = 3_000_000.0 * 0.25 / tau_min;
        assert!((snap.tokens_per_min - expected_rate).abs() < 1.0);
        assert_eq!(snap.speed_tier, SpeedTier::Car);
        assert_eq!(snap.active_model_name.as_deref(), Some("Gemini 4 Neon"));
        assert_eq!(snap.active_provider, Some(Provider::Google));
        assert!(snap.tier_progress > 0.0 && snap.tier_progress < 1.0);

        // Verify all 6 tier boundaries and localized Walk labels
        assert_eq!(SpeedTier::Snail.label_zh(), "步行");
        assert_eq!(SpeedTier::Snail.label_en(), "Walk");
        assert_eq!(th.classify(0.0).0, SpeedTier::Idle);
        assert_eq!(th.classify(29_999.0).0, SpeedTier::Idle);
        assert_eq!(th.classify(50_000.0).0, SpeedTier::Snail);
        assert_eq!(th.classify(250_000.0).0, SpeedTier::Bike);
        assert_eq!(th.classify(600_000.0).0, SpeedTier::Car);
        assert_eq!(th.classify(1_500_000.0).0, SpeedTier::Plane);
        assert_eq!(th.classify(2_500_000.0).0, SpeedTier::Rocket);
    }

    #[test]
    fn test_ewma_convergence_half_life_and_smooth_coast_down() {
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        let today = now.date_naive();
        let th = SpeedThresholds::default();
        let h = 45.0_f64;
        let tau_min = (h / 60.0) / std::f64::consts::LN_2;

        // 1. Steady-state convergence: constant 600,000 tok/min (10,000 tok/sec over 360s)
        let steady: Vec<UsageEvent> = (0..360)
            .map(|sec_ago| UsageEvent {
                timestamp: now - Duration::seconds(sec_ago),
                local_date: today,
                tool: ToolSource::Antigravity,
                raw_model: "gemini-4-neon-xhigh".to_string(),
                breakdown: TokenBreakdown::new(10_000, 0, 0, 0),
            })
            .collect();
        let steady_snap = aggregate::compute_rate_snapshot_with_half_life(
            &steady,
            MetricMode::IncludeCache,
            th,
            h,
            now,
        );
        // Theoretical convergence within 1.5% of 600,000 tok/min (Car tier)
        assert!(
            (steady_snap.tokens_per_min - 600_000.0).abs() / 600_000.0 < 0.015,
            "expected ~600,000 tok/min, got {}",
            steady_snap.tokens_per_min
        );
        assert_eq!(steady_snap.speed_tier, SpeedTier::Car);

        // 2. Exact half-life halving and smooth multi-tier coast-down (Rocket -> Plane -> Car -> Bike -> Walk -> Idle)
        let burst = vec![UsageEvent {
            timestamp: now,
            local_date: today,
            tool: ToolSource::ClaudeCode,
            raw_model: "claude-opus-5-5".to_string(),
            breakdown: TokenBreakdown::new(500_000, 100_000, 2_400_000, 0), // 3,000,000 tokens
        }];
        let eval_at = |elapsed_secs: i64| {
            aggregate::compute_rate_snapshot_with_half_life(
                &burst,
                MetricMode::IncludeCache,
                th,
                h,
                now + Duration::seconds(elapsed_secs),
            )
        };

        let r0 = eval_at(0);
        let r1 = eval_at(45);
        let r2 = eval_at(90);
        let r3 = eval_at(135);
        let r5 = eval_at(225);
        let r7 = eval_at(315);
        let r_far = eval_at(400);

        let expected_r0 = 3_000_000.0 / tau_min; // ~2,772,589 tok/min
        assert!((r0.tokens_per_min - expected_r0).abs() < 1.0);
        assert!((r1.tokens_per_min - r0.tokens_per_min * 0.5).abs() < 1.0);
        assert!((r2.tokens_per_min - r0.tokens_per_min * 0.25).abs() < 1.0);
        assert!((r3.tokens_per_min - r0.tokens_per_min * 0.125).abs() < 1.0);

        assert_eq!(r0.speed_tier, SpeedTier::Rocket);
        assert_eq!(r1.speed_tier, SpeedTier::Plane);
        assert_eq!(r2.speed_tier, SpeedTier::Car);
        assert_eq!(r3.speed_tier, SpeedTier::Bike);
        assert_eq!(r5.speed_tier, SpeedTier::Snail);
        assert_eq!(r7.speed_tier, SpeedTier::Idle);
        assert_eq!(r_far.speed_tier, SpeedTier::Idle);
        assert_eq!(r_far.tokens_per_min, 0.0);

        // No 60s cliff drop: 59s vs 61s decays smoothly by ~3%
        let r59 = eval_at(59);
        let r61 = eval_at(61);
        let ratio = r61.tokens_per_min / r59.tokens_per_min;
        assert!(ratio > 0.96 && ratio < 0.98, "unexpected 60s jump ratio: {ratio}");
    }

    #[test]
    fn test_format_helpers() {
        assert_eq!(format_tokens_compact(0), "0");
        assert_eq!(format_tokens_compact(950), "950");
        assert_eq!(format_tokens_compact(12_400), "12.4K");
        assert_eq!(format_tokens_compact(847_600_000), "847.6M");
        assert_eq!(format_tokens_compact(1_240_000_000), "1.24B");
        assert_eq!(format_tokens_compact(25_700_000_000), "25.7B");
        assert_eq!(format_tokens_exact(847_612_340), "847,612,340");
        assert_eq!(format_rate_compact(0.0), "0/m");
        assert_eq!(format_rate_compact(184_200.0), "184K/m");
        assert_eq!(format_rate_compact(1_250_000.0), "1.2M/m");
        assert_eq!(format_percentage(37.34), "37.3%");
        assert_eq!(format_percentage(0.02), "<0.1%");
        let a = NaiveDate::from_ymd_opt(2026, 9, 28).unwrap();
        let b = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        assert_eq!(format_date_range(Some(a), Some(b)), "Sep 28 → Dec 22");
    }

    #[test]
    fn test_incremental_engine_and_disk_cache() {
        let base = std::env::temp_dir().join(format!(
            "token_meter_engine_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let ag_dir = base
            .join("ag")
            .join("sess1")
            .join(".system_generated")
            .join("logs");
        let cl_dir = base.join("cl").join("proj1");
        let cx_dir = base.join("cx").join("2026").join("12");
        std::fs::create_dir_all(&ag_dir).unwrap();
        std::fs::create_dir_all(&cl_dir).unwrap();
        std::fs::create_dir_all(&cx_dir).unwrap();

        std::fs::write(
            ag_dir.join("transcript.jsonl"),
            "{\"created_at\":\"2026-12-20T10:00:00Z\",\"model\":\"gemini-4-neon-xhigh\",\"input_tokens\":1000,\"cache_read_tokens\":9000,\"output_tokens\":500}\n",
        )
        .unwrap();
        std::fs::write(
            cl_dir.join("s1.jsonl"),
            "{\"timestamp\":\"2026-12-20T11:00:00Z\",\"requestId\":\"r1\",\"message\":{\"id\":\"m1\",\"model\":\"claude-opus-5-5\",\"stop_reason\":\"end_turn\",\"usage\":{\"input_tokens\":200,\"output_tokens\":300,\"cache_read_input_tokens\":5000,\"cache_creation_input_tokens\":500}}}\n",
        )
        .unwrap();
        std::fs::write(
            cx_dir.join("rollout-test.jsonl"),
            "{\"timestamp\":\"2026-12-20T12:00:00Z\",\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6-luna\"}}\n{\"timestamp\":\"2026-12-20T12:01:00Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":2000,\"cached_input_tokens\":1500,\"output_tokens\":100,\"total_tokens\":2100}}}}\n",
        )
        .unwrap();

        let paths = DataPaths {
            antigravity_root: Some(base.join("ag")),
            claude_root: Some(base.join("cl")),
            codex_root: Some(base.join("cx")),
            codex_config_model: None,
            workbuddy_roots: Vec::new(),
            opencode_roots: Vec::new(),
            index_cache_path: base.join("index_cache.json"),
            cursor_cache_path: base.join("cursor_cache.json"),
        };

        // Cold load
        let mut engine = DataEngine::with_paths(AppConfig::default(), paths.clone());
        let cold = engine.refresh_local_full();
        assert_eq!(cold.files_scanned, 3);
        assert_eq!(cold.files_reparsed, 3);

        let snap = engine.query(&QueryFilter::default());
        assert_eq!(snap.total_tokens, 10_500 + 6_000 + 2_100);
        assert_eq!(snap.all_models.len(), 3);

        // Warm load from disk cache: 0 files reparsed!
        let mut engine2 = DataEngine::with_paths(AppConfig::default(), paths);
        let warm = engine2.refresh_local_full();
        assert_eq!(warm.files_scanned, 3);
        assert_eq!(warm.files_reparsed, 0);
        let snap2 = engine2.query(&QueryFilter::default());
        assert_eq!(snap2.total_tokens, snap.total_tokens);

        // Append a fresh event to test fast refresh_recent path
        let now_ts = Utc::now().to_rfc3339();
        let line2 = format!(
            "{{\"created_at\":\"{now_ts}\",\"model\":\"gemini-4-neon-high\",\"input_tokens\":500000,\"cache_read_tokens\":1000000,\"output_tokens\":25000}}\n"
        );
        let existing = std::fs::read_to_string(ag_dir.join("transcript.jsonl")).unwrap();
        std::fs::write(ag_dir.join("transcript.jsonl"), format!("{existing}{line2}")).unwrap();
        let rate = engine2.refresh_recent(10);
        assert_eq!(rate.tokens_last_5m, 1_525_000);
        // Immediate EWMA takeoff: 1,525,000 / 1.082 ≈ 1.41M tok/min -> Plane tier!
        assert_eq!(rate.speed_tier, SpeedTier::Plane);
        assert_eq!(rate.active_model_name.as_deref(), Some("Gemini 4 Neon"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_app_config_roundtrip_and_corrupt_fallback() {
        let base = std::env::temp_dir().join(format!(
            "token_meter_cfg_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let cfg_path = base.join("config.json");

        let mut cfg = AppConfig::default();
        assert_eq!(cfg.config_version, crate::config::CONFIG_SCHEMA_VERSION);
        assert_eq!(cfg.cursor_ttl_secs, crate::config::CURSOR_TTL_1D);
        assert!(cfg.always_on_top);
        assert!(cfg.show_orb);
        assert!(!cfg.autostart);
        cfg.orb_x = Some(1234.5);
        cfg.orb_y = Some(567.0);
        cfg.metric_mode = MetricMode::ExcludeCache;
        cfg.cursor_ttl_secs = crate::config::CURSOR_TTL_MANUAL;
        cfg.save_to(&cfg_path).unwrap();

        let loaded = AppConfig::load_from(&cfg_path);
        assert_eq!(loaded.orb_x, Some(1234.5));
        assert_eq!(loaded.orb_y, Some(567.0));
        assert_eq!(loaded.metric_mode, MetricMode::ExcludeCache);
        assert_eq!(loaded.cursor_ttl_secs, crate::config::CURSOR_TTL_MANUAL);

        // Legacy v1 config (missing config_version, cursor_ttl_secs=420) migrates cleanly to 86_400
        let legacy_json = r#"{"always_on_top":true,"show_orb":true,"cursor_ttl_secs":420}"#;
        std::fs::write(&cfg_path, legacy_json).unwrap();
        let migrated = AppConfig::load_from(&cfg_path);
        assert_eq!(migrated.config_version, crate::config::CONFIG_SCHEMA_VERSION);
        assert_eq!(migrated.cursor_ttl_secs, crate::config::CURSOR_TTL_1D);
        // Verify migration was persisted back to disk
        let persisted_raw = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(persisted_raw.contains("86400"));

        // Corrupt JSON gracefully returns defaults without panicking
        std::fs::write(&cfg_path, "{ not valid json").unwrap();
        let fallback = AppConfig::load_from(&cfg_path);
        assert_eq!(fallback, AppConfig::default());

        // v3 -> v4 migration upgrades untouched 8s fast scan + v1-v3 thresholds to EWMA defaults
        // while preserving user's orb_x/orb_y, cursor_ttl_secs, autostart, and enabled_sources
        let v3_default_json = r#"{
            "config_version": 3,
            "speed_thresholds": {
                "snail_min": 1,
                "bike_min": 200000,
                "car_min": 450000,
                "plane_min": 1000000,
                "rocket_min": 2000000
            },
            "always_on_top": true,
            "show_orb": true,
            "autostart": true,
            "orb_x": 888.0,
            "orb_y": 444.0,
            "fast_rate_refresh_secs": 8,
            "cursor_ttl_secs": 86400,
            "enabled_sources": ["antigravity", "claude_code", "codex", "cursor", "work_buddy"]
        }"#;
        std::fs::write(&cfg_path, v3_default_json).unwrap();
        let mig_v4 = AppConfig::load_from(&cfg_path);
        assert_eq!(mig_v4.config_version, 4);
        assert_eq!(mig_v4.fast_rate_refresh_secs, 3);
        assert_eq!(mig_v4.rate_half_life_secs, 45);
        assert_eq!(mig_v4.speed_thresholds, SpeedThresholds::default());
        assert_eq!(mig_v4.orb_x, Some(888.0));
        assert_eq!(mig_v4.orb_y, Some(444.0));
        assert!(mig_v4.autostart);
        assert!(mig_v4.is_source_enabled(ToolSource::WorkBuddy));

        // v3 -> v4 migration preserves custom user speed_thresholds & custom fast_rate_refresh_secs
        let v3_custom_json = r#"{
            "config_version": 3,
            "speed_thresholds": {
                "snail_min": 10000,
                "bike_min": 100000,
                "car_min": 300000,
                "plane_min": 800000,
                "rocket_min": 1500000
            },
            "fast_rate_refresh_secs": 5,
            "cursor_ttl_secs": 3600
        }"#;
        std::fs::write(&cfg_path, v3_custom_json).unwrap();
        let mig_custom = AppConfig::load_from(&cfg_path);
        assert_eq!(mig_custom.config_version, 4);
        assert_eq!(mig_custom.fast_rate_refresh_secs, 5);
        assert_eq!(mig_custom.rate_half_life_secs, 45);
        assert_eq!(mig_custom.speed_thresholds.snail_min, 10_000);
        assert_eq!(mig_custom.speed_thresholds.rocket_min, 1_500_000);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_cursor_ttl_manual_only_and_live_updates() {
        let base = std::env::temp_dir().join(format!(
            "token_meter_ttl_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let cursor_path = base.join("cursor_cache.json");
        let old_fetch = Utc::now() - Duration::days(3);
        let old_cache = cursor::CursorCacheFile {
            schema_version: cursor::CURSOR_CACHE_SCHEMA_VERSION,
            fetched_at: old_fetch,
            cache_day: old_fetch.date_naive(),
            completed_months: std::collections::BTreeMap::new(),
            earliest_active_date: None,
            daily_history: std::collections::BTreeMap::new(),
            backfilled_months: std::collections::BTreeSet::new(),
            current_month_earlier_events: vec![],
            current_month_week_tail_events: vec![],
            today_events: vec![],
            last_error: None,
        };
        cursor::save_cache(&cursor_path, &old_cache).unwrap();

        // Manual-only (0): cached data reports Ok (not Stale!) and needs_cursor_refresh is false
        let loaded_manual = cursor::load_cached_result(&cursor_path, crate::config::CURSOR_TTL_MANUAL);
        assert_eq!(loaded_manual.status.health, SourceHealth::Ok);

        let paths = DataPaths {
            antigravity_root: None,
            claude_root: None,
            codex_root: None,
            codex_config_model: None,
            workbuddy_roots: Vec::new(),
            opencode_roots: Vec::new(),
            index_cache_path: base.join("index_cache.json"),
            cursor_cache_path: cursor_path.clone(),
        };

        let mut cfg = AppConfig::default();
        cfg.cursor_ttl_secs = crate::config::CURSOR_TTL_MANUAL;
        let mut engine = DataEngine::with_paths(cfg, paths.clone());
        assert!(!engine.needs_cursor_refresh());

        // Switching live to 1D (86_400) makes 3-day-old cache need refresh
        engine.set_cursor_ttl_secs(crate::config::CURSOR_TTL_1D);
        assert!(engine.needs_cursor_refresh());

        // Applying a fresh result satisfies 1D TTL (no refresh needed)
        let fresh = cursor::CursorFetchResult {
            events: vec![],
            status: SourceStatus {
                tool: ToolSource::Cursor,
                health: SourceHealth::Ok,
                message: None,
                event_count: 0,
                file_count: 1,
                last_updated: Some(Utc::now()),
                enabled: true,
                detected: true,
            },
            fetched_at: Utc::now(),
            backfill_progress: None,
        };
        engine.apply_cursor_result(fresh);
        assert!(!engine.needs_cursor_refresh());

        // Switching back to manual-only keeps needs_cursor_refresh false even with no cache
        let mut empty_cfg = AppConfig::default();
        empty_cfg.cursor_ttl_secs = crate::config::CURSOR_TTL_MANUAL;
        let empty_paths = DataPaths {
            cursor_cache_path: base.join("missing_cursor_cache.json"),
            ..paths
        };
        let empty_engine = DataEngine::with_paths(empty_cfg, empty_paths);
        assert!(!empty_engine.needs_cursor_refresh());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_real_local_logs_smoke_if_present() {
        let Some(ag_root) = antigravity::default_root() else {
            return;
        };
        if !ag_root.exists() {
            return;
        }
        let base = std::env::temp_dir().join(format!(
            "token_meter_real_smoke_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let paths = DataPaths {
            antigravity_root: antigravity::default_root(),
            claude_root: claude::default_root(),
            codex_root: codex::default_root(),
            codex_config_model: codex::read_default_config_model(),
            workbuddy_roots: workbuddy::default_roots(),
            opencode_roots: opencode::default_roots(),
            index_cache_path: base.join("index_cache.json"),
            cursor_cache_path: base.join("cursor_cache.json"),
        };

        let mut engine = DataEngine::with_paths(AppConfig::default(), paths.clone());
        let cold = engine.refresh_local_full();
        assert!(cold.files_scanned > 0);

        let snap_inc = engine.query(&QueryFilter::default());
        assert!(snap_inc.total_tokens > 0);
        assert!(snap_inc.display_start_date.is_some());
        assert!(snap_inc.display_end_date.is_some());
        assert!(!snap_inc.top_models.is_empty());
        // No <synthetic> or unstripped -xhigh suffix in canonical display names
        for m in &snap_inc.all_models {
            assert!(!m.display_name.contains("synthetic"));
            assert!(!m.display_name.to_ascii_lowercase().contains("xhigh"));
        }

        let snap_exc = engine.query(&QueryFilter {
            date_range: DateRange::AllTime,
            tool_filter: None,
            metric_mode: MetricMode::ExcludeCache,
        });
        assert!(snap_exc.total_tokens > 0);
        assert!(snap_exc.total_tokens < snap_inc.total_tokens);

        // Warm refresh from cached index should skip almost all files (allow a few active swarm logs)
        let mut engine2 = DataEngine::with_paths(AppConfig::default(), paths);
        let warm = engine2.refresh_local_full();
        assert!(warm.files_reparsed <= 25);

        // Benchmark warm 3s fast-path `refresh_recent` latency
        let recent_t0 = std::time::Instant::now();
        let live_rate = engine2.refresh_recent(10);
        let recent_us = recent_t0.elapsed().as_micros();

        eprintln!(
            "REAL LOG SMOKE: files={} cold={}ms warm={}ms (reparsed={}) recent_3s={}us live_rate={} ({:?}) total_inc={} total_exc={} range={} top5={:?}",
            cold.files_scanned,
            cold.elapsed_ms,
            warm.elapsed_ms,
            warm.files_reparsed,
            recent_us,
            format_rate_compact(live_rate.tokens_per_min),
            live_rate.speed_tier,
            format_tokens_compact(snap_inc.total_tokens),
            format_tokens_compact(snap_exc.total_tokens),
            snap_inc.formatted_date_range(),
            snap_inc
                .top_models
                .iter()
                .map(|m| format!("{} ({}, {})", m.display_name, format_tokens_compact(m.tokens), format_percentage(m.percentage)))
                .collect::<Vec<_>>()
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_workbuddy_parser_anti_double_count_and_dedup() {
        let sample = concat!(
            // Standard WorkBuddy line: input_tokens (38436) already includes cache_read (10624),
            // and input_tokens + output_tokens == total_tokens (39735).
            "{\"id\":\"wb-1\",\"timestamp\":1795597622425,\"providerData\":{\"model\":\"deepseek-v4.1-flash-gw\"},\"message\":{\"usage\":{\"input_tokens\":38436,\"output_tokens\":1299,\"total_tokens\":39735,\"cache_read_input_tokens\":10624}}}\n",
            // Duplicate record id with smaller tokens should NOT overwrite wb-1
            "{\"id\":\"wb-1\",\"timestamp\":1795597622425,\"providerData\":{\"model\":\"deepseek-v4.1-flash-gw\"},\"message\":{\"usage\":{\"input_tokens\":1000,\"output_tokens\":10,\"total_tokens\":1010,\"cache_read_input_tokens\":500}}}\n",
            // Model fallback via _meta.model + RFC3339 timestamp
            "{\"id\":\"wb-2\",\"timestamp\":\"2026-11-26T10:00:00Z\",\"_meta\":{\"model\":\"hy4-preview-gw\"},\"message\":{\"usage\":{\"input_tokens\":10000,\"output_tokens\":500,\"total_tokens\":10500,\"cache_read_input_tokens\":8000}}}\n"
        );
        let recs = workbuddy::parse_reader(IoCursor::new(sample)).unwrap();
        assert_eq!(recs.len(), 2);

        let wb1 = recs.iter().find(|r| r.dedup_key.as_deref() == Some("wb-1")).unwrap();
        assert_eq!(wb1.event.tool, ToolSource::WorkBuddy);
        // Zero double-counting: uncached_input = 38436 - 10624 = 27812
        assert_eq!(wb1.event.breakdown.input_tokens, 27_812);
        assert_eq!(wb1.event.breakdown.cache_read_tokens, 10_624);
        assert_eq!(wb1.event.breakdown.output_tokens, 1_299);
        assert_eq!(wb1.event.breakdown.total_include_cache(), 39_735);
        assert_eq!(wb1.event.breakdown.total_exclude_cache(), 29_111);

        let wb2 = recs.iter().find(|r| r.dedup_key.as_deref() == Some("wb-2")).unwrap();
        assert_eq!(wb2.event.raw_model, "hy4-preview-gw");
        assert_eq!(wb2.event.breakdown.total_include_cache(), 10_500);
        assert_eq!(wb2.event.breakdown.total_exclude_cache(), 2_500);
    }

    #[test]
    fn test_opencode_parser_assistant_messages() {
        let sample_assistant = r#"{
            "role": "assistant",
            "modelID": "deepseek-v4.1-flash",
            "time": { "created": 1795597600000, "completed": 1795597622000 },
            "tokens": {
                "input": 4200,
                "output": 350,
                "reasoning": 150,
                "cache": { "read": 12000, "write": 800 }
            }
        }"#;
        let evs = opencode::parse_str(sample_assistant).unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].tool, ToolSource::OpenCode);
        assert_eq!(evs[0].raw_model, "deepseek-v4.1-flash");
        assert_eq!(evs[0].breakdown.input_tokens, 4_200);
        assert_eq!(evs[0].breakdown.output_tokens, 500); // 350 + 150 reasoning
        assert_eq!(evs[0].breakdown.cache_read_tokens, 12_000);
        assert_eq!(evs[0].breakdown.cache_write_tokens, 800);
        assert_eq!(evs[0].breakdown.total_include_cache(), 17_500);
        assert_eq!(evs[0].breakdown.total_exclude_cache(), 4_700);

        // User role message must be skipped
        let sample_user = r#"{"role":"user","time":{"created":1795597600000},"tokens":{"input":100,"output":0}}"#;
        assert!(opencode::parse_str(sample_user).unwrap().is_empty());
    }

    #[test]
    fn test_domestic_model_normalization() {
        let cases = [
            ("deepseek-v4.1-flash-gw", "DeepSeek V4.1 Flash", Provider::DeepSeek),
            ("deepseek-v3.2", "DeepSeek V3.2", Provider::DeepSeek),
            ("deepseek-r1", "DeepSeek R1", Provider::DeepSeek),
            ("deepseek-chat", "DeepSeek Chat", Provider::DeepSeek),
            ("deepseek-reasoner", "DeepSeek Reasoner", Provider::DeepSeek),
            ("hy4-preview-gw", "Hunyuan 4 Preview", Provider::Hunyuan),
            ("hy4-flash-gw", "Hunyuan 4 Flash", Provider::Hunyuan),
            ("hy4-gw", "Hunyuan 4", Provider::Hunyuan),
            ("hunyuan-t1", "Hunyuan T1", Provider::Hunyuan),
            ("hunyuan-turbos", "Hunyuan TurboS", Provider::Hunyuan),
            ("claude-sonnet-5.5-gw", "Claude Sonnet 5.5", Provider::Anthropic),
            ("qwen3-coder", "Qwen 3 Coder", Provider::Qwen),
            ("qwen2.5-max", "Qwen 2.5 Max", Provider::Qwen),
            ("qwq-32b", "QwQ 32B", Provider::Qwen),
            ("glm-5", "GLM 5", Provider::Glm),
            ("glm-4.5", "GLM 4.5", Provider::Glm),
            ("glm-4-plus", "GLM 4 Plus", Provider::Glm),
            ("kimi-k2", "Kimi K2", Provider::Kimi),
            ("kimi-k1.5", "Kimi K1.5", Provider::Kimi),
            ("moonshot-v1-128k", "Moonshot V1 128K", Provider::Kimi),
            ("minimax-m1", "MiniMax M1", Provider::MiniMax),
            ("minimax-01", "MiniMax 01", Provider::MiniMax),
            ("doubao-1.5-pro", "Doubao 1.5 Pro", Provider::Doubao),
            ("doubao-seed", "Doubao Seed", Provider::Doubao),
        ];
        for (raw, expected_name, expected_prov) in cases {
            let norm = normalize::normalize_model(raw, Some(ToolSource::WorkBuddy));
            assert_eq!(norm.display_name, expected_name, "raw={raw}");
            assert_eq!(norm.provider, expected_prov, "raw={raw}");
        }
    }

    #[test]
    fn test_optional_source_toggle_and_v2_config_migration() {
        let base = std::env::temp_dir().join(format!(
            "token_meter_opt_sources_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let wb_dir = base.join("wb").join("proj1");
        let oc_dir = base.join("oc").join("sess1");
        std::fs::create_dir_all(&wb_dir).unwrap();
        std::fs::create_dir_all(&oc_dir).unwrap();

        std::fs::write(
            wb_dir.join("session.jsonl"),
            "{\"id\":\"wb-a\",\"timestamp\":1795597622425,\"providerData\":{\"model\":\"deepseek-v4.1-flash-gw\"},\"message\":{\"usage\":{\"input_tokens\":50000,\"output_tokens\":1000,\"total_tokens\":51000,\"cache_read_input_tokens\":40000}}}\n",
        )
        .unwrap();
        std::fs::write(
            oc_dir.join("msg1.json"),
            r#"{"role":"assistant","modelID":"qwen3-coder","time":{"completed":1795597622425},"tokens":{"input":2000,"output":500,"reasoning":0,"cache":{"read":8000,"write":0}}}"#,
        )
        .unwrap();

        // v2 config migrates to v3 preserving cursor_ttl_secs and keeping optional sources OFF
        let cfg_path = base.join("config.json");
        std::fs::write(
            &cfg_path,
            r#"{"config_version":2,"always_on_top":true,"show_orb":true,"orb_x":99.0,"cursor_ttl_secs":21600}"#,
        )
        .unwrap();
        let cfg = AppConfig::load_from(&cfg_path);
        assert_eq!(cfg.config_version, crate::config::CONFIG_SCHEMA_VERSION);
        assert_eq!(cfg.cursor_ttl_secs, crate::config::CURSOR_TTL_6H);
        assert_eq!(cfg.orb_x, Some(99.0));
        assert!(cfg.is_source_enabled(ToolSource::Antigravity));
        assert!(!cfg.is_source_enabled(ToolSource::WorkBuddy));
        assert!(!cfg.is_source_enabled(ToolSource::OpenCode));

        let paths = DataPaths {
            antigravity_root: None,
            claude_root: None,
            codex_root: None,
            codex_config_model: None,
            workbuddy_roots: vec![base.join("wb")],
            opencode_roots: vec![base.join("oc")],
            index_cache_path: base.join("index_cache.json"),
            cursor_cache_path: base.join("cursor_cache.json"),
        };

        let mut engine = DataEngine::with_paths(cfg, paths);
        engine.refresh_local_full();
        // Optional sources are detected on disk, disabled by default -> 0 tokens loaded
        assert!(engine.detect_source_present(ToolSource::WorkBuddy));
        assert!(engine.detect_source_present(ToolSource::OpenCode));
        assert_eq!(engine.query(&QueryFilter::default()).total_tokens, 0);

        // Toggle WorkBuddy ON -> immediately parses & exposes DeepSeek V4.1 Flash (Indigo-Violet!)
        engine.set_source_enabled(ToolSource::WorkBuddy, true);
        let snap_wb = engine.query(&QueryFilter::default());
        assert_eq!(snap_wb.total_tokens, 51_000);
        assert_eq!(snap_wb.top_models[0].display_name, "DeepSeek V4.1 Flash");
        assert_eq!(snap_wb.top_models[0].primary_tool, ToolSource::WorkBuddy);
        assert_eq!(snap_wb.top_models[0].subtitle, "WorkBuddy · DeepSeek");
        assert_eq!(snap_wb.top_models[0].color_hex, 0x7C6CF6);

        // Toggle OpenCode ON -> adds Qwen 3 Coder (Amber-Gold!)
        engine.set_source_enabled(ToolSource::OpenCode, true);
        let snap_both = engine.query(&QueryFilter::default());
        assert_eq!(snap_both.total_tokens, 51_000 + 10_500);
        let oc_row = snap_both
            .all_models
            .iter()
            .find(|m| m.primary_tool == ToolSource::OpenCode)
            .unwrap();
        assert_eq!(oc_row.display_name, "Qwen 3 Coder");
        assert_eq!(oc_row.subtitle, "OpenCode · Qwen");
        assert_eq!(oc_row.color_hex, 0xF0C35E);

        // Toggle WorkBuddy OFF -> immediately drops its events cleanly
        engine.set_source_enabled(ToolSource::WorkBuddy, false);
        let snap_oc_only = engine.query(&QueryFilter::default());
        assert_eq!(snap_oc_only.total_tokens, 10_500);
        let wb_status = snap_oc_only
            .source_status
            .iter()
            .find(|s| s.tool == ToolSource::WorkBuddy)
            .unwrap();
        assert!(!wb_status.enabled);
        assert!(wb_status.detected);
        assert_eq!(wb_status.event_count, 0);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_real_workbuddy_logs_smoke_if_present() {
        let roots = workbuddy::default_roots();
        if !workbuddy::is_detected(&roots) {
            return;
        }
        let base = std::env::temp_dir().join(format!(
            "token_meter_real_wb_smoke_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);

        let mut cfg = AppConfig::default();
        assert!(!cfg.is_source_enabled(ToolSource::WorkBuddy));
        cfg.set_source_enabled(ToolSource::WorkBuddy, true);

        let paths = DataPaths {
            antigravity_root: None,
            claude_root: None,
            codex_root: None,
            codex_config_model: None,
            workbuddy_roots: roots,
            opencode_roots: Vec::new(),
            index_cache_path: base.join("index_cache.json"),
            cursor_cache_path: base.join("cursor_cache.json"),
        };

        let mut engine = DataEngine::with_paths(cfg, paths);
        let summary = engine.refresh_local_full();
        assert!(summary.files_scanned > 0);

        let snap = engine.query(&QueryFilter {
            date_range: DateRange::AllTime,
            tool_filter: Some(ToolSource::WorkBuddy),
            metric_mode: MetricMode::IncludeCache,
        });
        assert!(snap.total_tokens > 0);
        let snap_exc = engine.query(&QueryFilter {
            date_range: DateRange::AllTime,
            tool_filter: Some(ToolSource::WorkBuddy),
            metric_mode: MetricMode::ExcludeCache,
        });
        assert!(snap_exc.total_tokens > 0 && snap_exc.total_tokens < snap.total_tokens);

        eprintln!(
            "REAL WORKBUDDY SMOKE: files={} events={} total_inc={} ({}) total_exc={} models={:?}",
            summary.files_scanned,
            summary.total_events,
            format_tokens_compact(snap.total_tokens),
            snap.total_tokens,
            format_tokens_compact(snap_exc.total_tokens),
            snap.all_models
                .iter()
                .map(|m| format!("{} [{}] ({})", m.display_name, m.subtitle, format_tokens_compact(m.tokens)))
                .collect::<Vec<_>>()
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
