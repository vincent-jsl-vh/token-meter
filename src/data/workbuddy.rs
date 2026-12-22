use crate::model::{TokenBreakdown, ToolSource, UsageEvent};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Deduplicated WorkBuddy usage record carrying its optional record `id` for cross-file dedup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkBuddyRecord {
    pub dedup_key: Option<String>,
    pub event: UsageEvent,
}

#[derive(Debug, Deserialize)]
struct WorkBuddyLine {
    id: Option<String>,
    timestamp: Option<serde_json::Value>,
    #[serde(rename = "providerData")]
    provider_data: Option<WorkBuddyModelHolder>,
    #[serde(rename = "_meta")]
    meta: Option<WorkBuddyModelHolder>,
    message: Option<WorkBuddyMessage>,
}

#[derive(Debug, Deserialize)]
struct WorkBuddyModelHolder {
    model: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WorkBuddyMessage {
    model: Option<String>,
    usage: Option<WorkBuddyUsage>,
}

#[derive(Debug, Deserialize)]
struct WorkBuddyUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    total_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    #[serde(default)]
    cached_input_tokens: u64,
    #[serde(default)]
    cache_read_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
    #[serde(default)]
    cache_write_input_tokens: u64,
    #[serde(default)]
    cache_write_tokens: u64,
}

/// Returns default WorkBuddy project roots across Windows, macOS, and Linux:
/// - `~/.workbuddy/projects`
/// - `~/.workbuddy-ai/projects`
pub fn default_roots() -> Vec<PathBuf> {
    let Some(home) = crate::data::home_dir() else {
        return Vec::new();
    };
    vec![
        home.join(".workbuddy").join("projects"),
        home.join(".workbuddy-ai").join("projects"),
    ]
}

/// Recursively discovers all `.jsonl` session logs under all existing WorkBuddy project roots.
pub fn discover_files(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    for root in roots {
        if !root.exists() {
            continue;
        }
        for entry in WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_map(Result::ok)
        {
            if !entry.file_type().is_file() {
                continue;
            }
            if !entry
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
            {
                continue;
            }
            let p = entry.into_path();
            let key = p.to_string_lossy().to_ascii_lowercase();
            if seen.insert(key) {
                files.push(p);
            }
        }
    }
    files
}

/// Returns true if any WorkBuddy project root exists and contains at least one `.jsonl` log.
pub fn is_detected(roots: &[PathBuf]) -> bool {
    for root in roots {
        if !root.exists() {
            continue;
        }
        let found = WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_map(Result::ok)
            .any(|e| {
                e.file_type().is_file()
                    && e.path()
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
            });
        if found {
            return true;
        }
    }
    false
}

/// Parses one WorkBuddy `.jsonl` log into deduplicated `WorkBuddyRecord` entries.
///
/// Anti-double-count semantics:
/// - WorkBuddy logs report `input_tokens` inclusive of `cache_read_input_tokens` such that
///   `input_tokens + output_tokens == total_tokens`. When detected, we store
///   `uncached_input = input_tokens.saturating_sub(cache_read_input_tokens)` so
///   `breakdown.total_include_cache() == total_tokens` exactly and `ExcludeCache` accurately
///   excludes cached input tokens.
/// - If a log uses additive counts (`input + output + cache_read + cache_write == total_tokens`),
///   `input_tokens` is preserved directly.
pub fn parse_file(path: &Path) -> Result<Vec<WorkBuddyRecord>, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let reader = BufReader::with_capacity(64 * 1024, file);
    parse_reader(reader)
}

pub fn parse_reader<R: BufRead>(reader: R) -> Result<Vec<WorkBuddyRecord>, String> {
    let mut keyed: HashMap<String, WorkBuddyRecord> = HashMap::new();
    let mut unkeyed: Vec<WorkBuddyRecord> = Vec::new();

    for line_res in reader.lines() {
        let Ok(line) = line_res else {
            continue;
        };
        if !line.contains("\"usage\"") {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<WorkBuddyLine>(&line) else {
            continue;
        };
        let Some(msg) = parsed.message else {
            continue;
        };
        let Some(usage) = msg.usage else {
            continue;
        };

        let breakdown = usage_to_breakdown(&usage);
        if breakdown.is_zero() {
            continue;
        }

        let Some(timestamp) = parsed.timestamp.as_ref().and_then(parse_timestamp_value) else {
            continue;
        };
        let local_date = timestamp.with_timezone(&Local).date_naive();

        let raw_model = parsed
            .provider_data
            .as_ref()
            .and_then(|p| p.model.as_deref())
            .or_else(|| parsed.meta.as_ref().and_then(|m| m.model.as_deref()))
            .or(msg.model.as_deref())
            .map(str::trim)
            .filter(|m| !m.is_empty() && *m != "<synthetic>")
            .unwrap_or("unknown")
            .to_string();

        let dedup_key = parsed
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let record = WorkBuddyRecord {
            dedup_key: dedup_key.clone(),
            event: UsageEvent {
                timestamp,
                local_date,
                tool: ToolSource::WorkBuddy,
                raw_model,
                breakdown,
            },
        };

        match dedup_key {
            Some(key) => match keyed.get_mut(&key) {
                Some(existing) => {
                    if should_replace(existing, &record) {
                        *existing = record;
                    }
                }
                None => {
                    keyed.insert(key, record);
                }
            },
            None => unkeyed.push(record),
        }
    }

    let mut out = Vec::with_capacity(keyed.len() + unkeyed.len());
    out.extend(keyed.into_values());
    out.extend(unkeyed);
    Ok(out)
}

/// Deduplicates `WorkBuddyRecord` entries globally across multiple files by record `id`.
pub fn deduplicate_global<'a>(
    records: impl IntoIterator<Item = &'a WorkBuddyRecord>,
) -> Vec<UsageEvent> {
    let mut keyed: HashMap<&'a str, &'a WorkBuddyRecord> = HashMap::new();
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

fn should_replace(existing: &WorkBuddyRecord, candidate: &WorkBuddyRecord) -> bool {
    (
        candidate.event.breakdown.total_include_cache(),
        candidate.event.breakdown.output_tokens,
        candidate.event.timestamp,
    ) > (
        existing.event.breakdown.total_include_cache(),
        existing.event.breakdown.output_tokens,
        existing.event.timestamp,
    )
}

fn usage_to_breakdown(u: &WorkBuddyUsage) -> TokenBreakdown {
    let cache_read = u
        .cache_read_input_tokens
        .max(u.cached_input_tokens)
        .max(u.cache_read_tokens);
    let cache_write = u
        .cache_creation_input_tokens
        .max(u.cache_write_input_tokens)
        .max(u.cache_write_tokens);
    let output = u.output_tokens;
    let total = u.total_tokens;

    if total > 0 {
        let additive_sum = u
            .input_tokens
            .saturating_add(output)
            .saturating_add(cache_read)
            .saturating_add(cache_write);
        if cache_read > 0
            && u.input_tokens >= cache_read
            && u.input_tokens.saturating_add(output) == total
        {
            // Standard WorkBuddy schema: `input_tokens` already includes `cache_read_input_tokens`.
            let uncached_input = u.input_tokens.saturating_sub(cache_read);
            return TokenBreakdown::new(uncached_input, output, cache_read, cache_write);
        }
        if additive_sum == total {
            return TokenBreakdown::new(u.input_tokens, output, cache_read, cache_write);
        }
        if cache_read > 0
            && u.input_tokens >= cache_read
            && u.input_tokens
                .saturating_add(output)
                .saturating_add(cache_write)
                == total
        {
            let uncached_input = u.input_tokens.saturating_sub(cache_read);
            return TokenBreakdown::new(uncached_input, output, cache_read, cache_write);
        }
        if additive_sum == 0 {
            return TokenBreakdown::new(total, 0, 0, 0);
        }
    }

    TokenBreakdown::new(u.input_tokens, output, cache_read, cache_write)
}

fn parse_timestamp_value(val: &serde_json::Value) -> Option<DateTime<Utc>> {
    match val {
        serde_json::Value::Number(num) => {
            if let Some(i) = num.as_i64() {
                epoch_to_utc(i)
            } else if let Some(u) = num.as_u64() {
                i64::try_from(u).ok().and_then(epoch_to_utc)
            } else if let Some(f) = num.as_f64() {
                epoch_to_utc(f.round() as i64)
            } else {
                None
            }
        }
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                return Some(dt.with_timezone(&Utc));
            }
            trimmed.parse::<i64>().ok().and_then(epoch_to_utc)
        }
        _ => None,
    }
}

fn epoch_to_utc(raw: i64) -> Option<DateTime<Utc>> {
    if raw <= 0 {
        return None;
    }
    if raw >= 10_000_000_000 {
        DateTime::<Utc>::from_timestamp_millis(raw)
    } else {
        DateTime::<Utc>::from_timestamp(raw, 0)
    }
}
