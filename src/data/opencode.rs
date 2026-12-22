use crate::model::{TokenBreakdown, ToolSource, UsageEvent};
use chrono::{DateTime, Local, Utc};
use serde::Deserialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Deserialize)]
struct OpenCodeMessage {
    role: Option<String>,
    #[serde(rename = "modelID")]
    model_id: Option<String>,
    #[serde(rename = "providerID")]
    provider_id: Option<String>,
    model: Option<serde_json::Value>,
    time: Option<OpenCodeTime>,
    timestamp: Option<serde_json::Value>,
    tokens: Option<OpenCodeTokens>,
}

#[derive(Debug, Deserialize)]
struct OpenCodeTime {
    completed: Option<serde_json::Value>,
    created: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct OpenCodeTokens {
    #[serde(default)]
    input: u64,
    #[serde(default)]
    output: u64,
    #[serde(default)]
    reasoning: u64,
    #[serde(default)]
    cache: Option<OpenCodeCache>,
    #[serde(rename = "cacheRead", default)]
    cache_read: u64,
    #[serde(rename = "cacheWrite", default)]
    cache_write: u64,
}

#[derive(Debug, Deserialize)]
struct OpenCodeCache {
    #[serde(default)]
    read: u64,
    #[serde(default)]
    write: u64,
}

/// Returns default OpenCode message storage roots across Windows, macOS, and Linux:
/// - `$XDG_DATA_HOME/opencode/storage/message`
/// - `~/.local/share/opencode/storage/message`
/// - Windows `%APPDATA%\opencode\storage\message` and `%LOCALAPPDATA%\opencode\storage\message`
pub fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut seen = HashSet::new();

    let mut push_unique = |p: PathBuf| {
        let key = p.to_string_lossy().to_ascii_lowercase();
        if seen.insert(key) {
            roots.push(p);
        }
    };

    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.trim().is_empty()
    {
        push_unique(
            PathBuf::from(xdg)
                .join("opencode")
                .join("storage")
                .join("message"),
        );
    }

    if let Some(home) = crate::data::home_dir() {
        push_unique(
            home.join(".local")
                .join("share")
                .join("opencode")
                .join("storage")
                .join("message"),
        );
    }

    #[cfg(windows)]
    {
        for var in ["APPDATA", "LOCALAPPDATA"] {
            if let Ok(base) = std::env::var(var)
                && !base.trim().is_empty()
            {
                push_unique(
                    PathBuf::from(base)
                        .join("opencode")
                        .join("storage")
                        .join("message"),
                );
            }
        }
    }

    roots
}

/// Recursively discovers all `.json` assistant message files under OpenCode storage roots.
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
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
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

/// Returns true if any OpenCode message storage directory exists and contains at least one `.json`.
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
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            });
        if found {
            return true;
        }
    }
    false
}

/// Parses one OpenCode message `.json` file into normalized `UsageEvent` records.
pub fn parse_file(path: &Path) -> Result<Vec<UsageEvent>, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    parse_str(&raw)
}

pub fn parse_str(raw: &str) -> Result<Vec<UsageEvent>, String> {
    if !raw.contains("\"tokens\"") {
        return Ok(Vec::new());
    }
    let trimmed = raw.trim();
    if trimmed.starts_with('[') {
        let msgs: Vec<OpenCodeMessage> =
            serde_json::from_str(trimmed).map_err(|e| format!("parse opencode array: {e}"))?;
        return Ok(msgs.into_iter().filter_map(message_to_event).collect());
    }
    let msg: OpenCodeMessage =
        serde_json::from_str(trimmed).map_err(|e| format!("parse opencode json: {e}"))?;
    Ok(message_to_event(msg).into_iter().collect())
}

fn message_to_event(msg: OpenCodeMessage) -> Option<UsageEvent> {
    if !msg
        .role
        .as_deref()
        .is_some_and(|r| r.eq_ignore_ascii_case("assistant"))
    {
        return None;
    }

    let tokens = msg.tokens.as_ref()?;
    let (cache_read, cache_write) = match tokens.cache.as_ref() {
        Some(c) => (c.read.max(tokens.cache_read), c.write.max(tokens.cache_write)),
        None => (tokens.cache_read, tokens.cache_write),
    };
    let output = tokens.output.saturating_add(tokens.reasoning);
    let breakdown = TokenBreakdown::new(tokens.input, output, cache_read, cache_write);
    if breakdown.is_zero() {
        return None;
    }

    let timestamp = msg
        .time
        .as_ref()
        .and_then(|t| t.completed.as_ref().or(t.created.as_ref()))
        .or(msg.timestamp.as_ref())
        .and_then(parse_timestamp_value)?;
    let local_date = timestamp.with_timezone(&Local).date_naive();

    let raw_model = extract_model(&msg).unwrap_or_else(|| "unknown".to_string());

    Some(UsageEvent {
        timestamp,
        local_date,
        tool: ToolSource::OpenCode,
        raw_model,
        breakdown,
    })
}

fn extract_model(msg: &OpenCodeMessage) -> Option<String> {
    if let Some(m) = msg
        .model_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(m.to_string());
    }
    if let Some(val) = msg.model.as_ref() {
        if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s.to_string());
        }
        if let Some(obj) = val.as_object() {
            for key in ["modelID", "modelId", "id", "name"] {
                if let Some(s) = obj
                    .get(key)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(s.to_string());
                }
            }
        }
    }
    msg.provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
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
