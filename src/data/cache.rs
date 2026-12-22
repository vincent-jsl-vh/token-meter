use crate::data::claude::ClaudeRecord;
use crate::data::workbuddy::WorkBuddyRecord;
use crate::model::{TokenBreakdown, ToolSource, UsageEvent};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

const INDEX_CACHE_SCHEMA_VERSION: u32 = 1;

/// File metadata signature used to skip unchanged JSONL logs during incremental refreshes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFingerprint {
    pub mtime_secs: i64,
    pub mtime_nanos: u32,
    pub file_size: u64,
}

impl FileFingerprint {
    pub fn from_metadata(meta: &fs::Metadata) -> Self {
        let (mtime_secs, mtime_nanos) = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| (d.as_secs() as i64, d.subsec_nanos()))
            .unwrap_or((0, 0));
        Self {
            mtime_secs,
            mtime_nanos,
            file_size: meta.len(),
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        fs::metadata(path).ok().map(|m| Self::from_metadata(&m))
    }
}

/// Compact serialized representation of a parsed usage event (keeps disk cache small & fast).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactEvent {
    /// Timestamp in UTC milliseconds since epoch.
    pub ts: i64,
    /// `local_date.num_days_from_ce()`.
    pub d: i32,
    /// Raw model string.
    pub m: String,
    pub i: u64,
    pub o: u64,
    pub cr: u64,
    pub cw: u64,
    /// Optional Claude deduplication key (`msg_id:req_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k: Option<String>,
    /// Whether Claude message carried a non-null `stop_reason`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub sr: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl CompactEvent {
    pub fn from_usage(ev: &UsageEvent) -> Self {
        Self {
            ts: ev.timestamp.timestamp_millis(),
            d: ev.local_date.num_days_from_ce(),
            m: ev.raw_model.clone(),
            i: ev.breakdown.input_tokens,
            o: ev.breakdown.output_tokens,
            cr: ev.breakdown.cache_read_tokens,
            cw: ev.breakdown.cache_write_tokens,
            k: None,
            sr: false,
        }
    }

    pub fn from_claude(rec: &ClaudeRecord) -> Self {
        let mut c = Self::from_usage(&rec.event);
        c.k = rec.dedup_key.clone();
        c.sr = rec.has_stop_reason;
        c
    }

    pub fn from_workbuddy(rec: &WorkBuddyRecord) -> Self {
        let mut c = Self::from_usage(&rec.event);
        c.k = rec.dedup_key.clone();
        c
    }

    pub fn to_usage(&self, tool: ToolSource) -> Option<UsageEvent> {
        let timestamp = DateTime::<Utc>::from_timestamp_millis(self.ts)?;
        let local_date = NaiveDate::from_num_days_from_ce_opt(self.d)?;
        Some(UsageEvent {
            timestamp,
            local_date,
            tool,
            raw_model: self.m.clone(),
            breakdown: TokenBreakdown::new(self.i, self.o, self.cr, self.cw),
        })
    }

    pub fn to_claude(&self) -> Option<ClaudeRecord> {
        let event = self.to_usage(ToolSource::ClaudeCode)?;
        Some(ClaudeRecord {
            dedup_key: self.k.clone(),
            has_stop_reason: self.sr,
            event,
        })
    }

    pub fn to_workbuddy(&self) -> Option<WorkBuddyRecord> {
        let event = self.to_usage(ToolSource::WorkBuddy)?;
        Some(WorkBuddyRecord {
            dedup_key: self.k.clone(),
            event,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedFileEntry {
    pub tool: ToolSource,
    pub fp: FileFingerprint,
    pub events: Vec<CompactEvent>,
}

/// Persistent incremental file index stored at `%APPDATA%\token-meter\index_cache.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexCache {
    pub schema_version: u32,
    pub entries: HashMap<String, CachedFileEntry>,
}

impl Default for IndexCache {
    fn default() -> Self {
        Self {
            schema_version: INDEX_CACHE_SCHEMA_VERSION,
            entries: HashMap::new(),
        }
    }
}

impl IndexCache {
    pub fn load(path: &Path) -> Self {
        let Ok(bytes) = fs::read(path) else {
            return Self::default();
        };
        match serde_json::from_slice::<Self>(&bytes) {
            Ok(cache) if cache.schema_version == INDEX_CACHE_SCHEMA_VERSION => cache,
            _ => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create cache dir failed: {e}"))?;
        }
        let bytes =
            serde_json::to_vec(self).map_err(|e| format!("serialize index cache failed: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, bytes).map_err(|e| format!("write temp index cache failed: {e}"))?;
        #[cfg(windows)]
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&tmp, path).map_err(|e| format!("rename index cache failed: {e}"))?;
        Ok(())
    }

    pub fn is_fresh(&self, key: &str, fp: FileFingerprint) -> bool {
        self.entries.get(key).is_some_and(|e| e.fp == fp)
    }
}
