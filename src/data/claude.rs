use crate::model::{TokenBreakdown, ToolSource, UsageEvent};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Deduplicated Claude usage record carrying its optional `(message.id, requestId)` key so
/// cross-file duplicates (e.g., resumed sessions or subagent copies) can also be deduplicated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeRecord {
    pub dedup_key: Option<String>,
    pub has_stop_reason: bool,
    pub event: UsageEvent,
}

#[derive(Debug, Deserialize)]
struct ClaudeLine {
    timestamp: Option<String>,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    message: Option<ClaudeMessage>,
}

#[derive(Debug, Deserialize)]
struct ClaudeMessage {
    id: Option<String>,
    model: Option<String>,
    stop_reason: Option<serde_json::Value>,
    usage: Option<ClaudeUsage>,
}

#[derive(Debug, Deserialize)]
struct ClaudeUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
}

/// Returns default Claude Code projects root: `~/.claude/projects`.
pub fn default_root() -> Option<PathBuf> {
    let home = crate::data::home_dir()?;
    Some(home.join(".claude").join("projects"))
}

/// Recursively discovers all `.jsonl` session files under `<root>`.
pub fn discover_files(root: &Path) -> Vec<PathBuf> {
    if !root.exists() {
        return Vec::new();
    }
    WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .filter(|e| {
            e.path()
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
        })
        .map(|e| e.into_path())
        .collect()
}

/// Parses one Claude Code `.jsonl` file, deduplicating streaming chunks within the file.
///
/// Rules verified against real `~/.claude/projects/**/*.jsonl` logs:
/// - Skips `<synthetic>` entries and zero-token usage records.
/// - Streaming chunks share `(message.id, requestId)` while `output_tokens` increases up to the
///   final chunk (which carries a non-null `stop_reason`). We retain the highest-usage record
///   per key (prioritizing `output_tokens`, then total tokens, then `has_stop_reason`, then latest
///   timestamp).
/// - All four usage fields (`input_tokens`, `output_tokens`, `cache_read_input_tokens`,
///   `cache_creation_input_tokens`) are separate and additive.
pub fn parse_file(path: &Path) -> Result<Vec<ClaudeRecord>, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let reader = BufReader::with_capacity(64 * 1024, file);
    parse_reader(reader)
}

pub fn parse_reader<R: BufRead>(reader: R) -> Result<Vec<ClaudeRecord>, String> {
    let mut keyed: HashMap<String, ClaudeRecord> = HashMap::new();
    let mut unkeyed: Vec<ClaudeRecord> = Vec::new();

    for line_res in reader.lines() {
        let Ok(line) = line_res else {
            continue;
        };
        if !line.contains("\"usage\"") {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<ClaudeLine>(&line) else {
            continue;
        };
        let Some(msg) = parsed.message else {
            continue;
        };
        let Some(usage) = msg.usage else {
            continue;
        };
        let Some(model) = msg.model.as_deref().map(str::trim) else {
            continue;
        };
        if model.is_empty() || model == "<synthetic>" || model.eq_ignore_ascii_case("synthetic") {
            continue;
        }

        let breakdown = TokenBreakdown::new(
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_input_tokens,
            usage.cache_creation_input_tokens,
        );
        if breakdown.is_zero() {
            continue;
        }

        let Some(ts_str) = parsed.timestamp.as_deref() else {
            continue;
        };
        let Ok(dt_fixed) = DateTime::parse_from_rfc3339(ts_str) else {
            continue;
        };
        let timestamp: DateTime<Utc> = dt_fixed.with_timezone(&Utc);
        let local_date = timestamp.with_timezone(&Local).date_naive();

        let has_stop_reason = msg
            .stop_reason
            .as_ref()
            .is_some_and(|v| !v.is_null());

        let dedup_key = match (
            msg.id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
            parsed
                .request_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) {
            (Some(mid), Some(rid)) => Some(format!("{mid}:{rid}")),
            (Some(mid), None) => Some(mid.to_string()),
            (None, Some(rid)) => Some(format!("req:{rid}")),
            (None, None) => None,
        };

        let record = ClaudeRecord {
            dedup_key: dedup_key.clone(),
            has_stop_reason,
            event: UsageEvent {
                timestamp,
                local_date,
                tool: ToolSource::ClaudeCode,
                raw_model: model.to_string(),
                breakdown,
            },
        };

        match dedup_key {
            Some(key) => {
                match keyed.get_mut(&key) {
                    Some(existing) => {
                        if should_replace(existing, &record) {
                            *existing = record;
                        }
                    }
                    None => {
                        keyed.insert(key, record);
                    }
                }
            }
            None => unkeyed.push(record),
        }
    }

    let mut out = Vec::with_capacity(keyed.len() + unkeyed.len());
    out.extend(keyed.into_values());
    out.extend(unkeyed);
    Ok(out)
}

/// Deduplicates `ClaudeRecord` entries globally across multiple session files.
pub fn deduplicate_global<'a>(
    records: impl IntoIterator<Item = &'a ClaudeRecord>,
) -> Vec<UsageEvent> {
    let mut keyed: HashMap<&'a str, &'a ClaudeRecord> = HashMap::new();
    let mut unkeyed: Vec<UsageEvent> = Vec::new();

    for rec in records {
        if let Some(key) = rec.dedup_key.as_deref() {
            match keyed.get_mut(key) {
                Some(existing) => {
                    if should_replace(existing, rec) {
                        *existing = rec;
                    }
                }
                None => {
                    keyed.insert(key, rec);
                }
            }
        } else {
            unkeyed.push(rec.event.clone());
        }
    }

    let mut out = Vec::with_capacity(keyed.len() + unkeyed.len());
    out.extend(keyed.into_values().map(|r| r.event.clone()));
    out.extend(unkeyed);
    out
}

fn should_replace(existing: &ClaudeRecord, candidate: &ClaudeRecord) -> bool {
    let e_key = (
        existing.event.breakdown.output_tokens,
        existing.event.breakdown.total_include_cache(),
        existing.has_stop_reason,
        existing.event.timestamp,
    );
    let c_key = (
        candidate.event.breakdown.output_tokens,
        candidate.event.breakdown.total_include_cache(),
        candidate.has_stop_reason,
        candidate.event.timestamp,
    );
    c_key > e_key
}
