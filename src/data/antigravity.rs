use crate::model::{TokenBreakdown, ToolSource, UsageEvent};
use chrono::{DateTime, Local, Utc};
use serde::Deserialize;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
struct AntigravityLine {
    created_at: Option<String>,
    model: Option<String>,
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_read_tokens: u64,
    #[serde(default)]
    cache_write_tokens: u64,
    #[serde(default)]
    cache_creation_tokens: u64,
}

/// Returns the default Antigravity brain root: `~/.gemini/antigravity/brain`.
pub fn default_root() -> Option<PathBuf> {
    let home = crate::data::home_dir()?;
    Some(home.join(".gemini").join("antigravity").join("brain"))
}

/// Discovers all `transcript.jsonl` files under `<root>\*\.system_generated\logs\transcript.jsonl`.
pub fn discover_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = fs::read_dir(root) else {
        return files;
    };
    for entry in entries.flatten() {
        let candidate = entry
            .path()
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        if candidate.is_file() {
            files.push(candidate);
        }
    }
    files
}

/// Parses one Antigravity `transcript.jsonl` file into normalized `UsageEvent` records.
///
/// Notes verified against real transcripts:
/// - `input_tokens`, `cache_read_tokens`, `cache_write_tokens`, and `output_tokens` are additive.
/// - `CHECKPOINT` steps consume real tokens but omit `model`; we inherit the session's last seen
///   model (or first seen model in the file) so checkpoints aren't misattributed to "unknown".
pub fn parse_file(path: &Path) -> Result<Vec<UsageEvent>, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let reader = BufReader::with_capacity(64 * 1024, file);
    parse_reader(reader)
}

pub fn parse_reader<R: BufRead>(reader: R) -> Result<Vec<UsageEvent>, String> {
    let mut events: Vec<UsageEvent> = Vec::new();
    let mut pending_model_indices: Vec<usize> = Vec::new();
    let mut last_seen_model: Option<String> = None;
    let mut first_seen_model: Option<String> = None;

    for line_res in reader.lines() {
        let Ok(line) = line_res else {
            continue;
        };
        // Fast pre-filter: skip lines that cannot carry token counts or model identity.
        if !line.contains("_tokens") && !line.contains("\"model\"") {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<AntigravityLine>(&line) else {
            continue;
        };

        if let Some(m) = parsed
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("null"))
        {
            if first_seen_model.is_none() {
                first_seen_model = Some(m.to_string());
            }
            last_seen_model = Some(m.to_string());
        }

        let cache_write = parsed
            .cache_write_tokens
            .saturating_add(parsed.cache_creation_tokens);
        let breakdown = TokenBreakdown::new(
            parsed.input_tokens,
            parsed.output_tokens,
            parsed.cache_read_tokens,
            cache_write,
        );
        if breakdown.is_zero() {
            continue;
        }

        let Some(ts_str) = parsed.created_at.as_deref() else {
            continue;
        };
        let Ok(dt_fixed) = DateTime::parse_from_rfc3339(ts_str) else {
            continue;
        };
        let timestamp: DateTime<Utc> = dt_fixed.with_timezone(&Utc);
        let local_date = timestamp.with_timezone(&Local).date_naive();

        let raw_model = match parsed
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            Some(m) => m.to_string(),
            None => match last_seen_model.as_ref() {
                Some(m) => m.clone(),
                None => {
                    pending_model_indices.push(events.len());
                    String::new()
                }
            },
        };

        events.push(UsageEvent {
            timestamp,
            local_date,
            tool: ToolSource::Antigravity,
            raw_model,
            breakdown,
        });
    }

    if !pending_model_indices.is_empty() {
        let fallback = first_seen_model.unwrap_or_else(|| "gemini-antigravity".to_string());
        for idx in pending_model_indices {
            if let Some(ev) = events.get_mut(idx) {
                ev.raw_model = fallback.clone();
            }
        }
    }

    Ok(events)
}
