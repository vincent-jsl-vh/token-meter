use crate::model::{TokenBreakdown, ToolSource, UsageEvent};
use chrono::{DateTime, Local, Utc};
use serde::Deserialize;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Deserialize)]
struct CodexLine {
    timestamp: Option<String>,
    #[serde(rename = "type")]
    record_type: Option<String>,
    payload: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
struct CodexTokenUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cached_input_tokens: u64,
    #[serde(default)]
    cache_write_input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    total_tokens: u64,
}

/// Returns default Codex sessions root: `~/.codex/sessions`.
pub fn default_root() -> Option<PathBuf> {
    let home = crate::data::home_dir()?;
    Some(home.join(".codex").join("sessions"))
}

/// Reads ONLY the non-secret `model = "..."` setting from `~/.codex/config.toml`,
/// if present. NEVER reads `auth.json` or any key/token fields.
pub fn read_default_config_model() -> Option<String> {
    let home = crate::data::home_dir()?;
    let cfg_path = home.join(".codex").join("config.toml");
    parse_config_model_from_file(&cfg_path)
}

pub fn parse_config_model_from_file(path: &Path) -> Option<String> {
    let content = fs::read_to_string(path).ok()?;
    let mut in_table = false;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_table = true;
            continue;
        }
        if in_table {
            continue;
        }
        if let Some((key, val)) = line.split_once('=')
            && key.trim() == "model"
        {
            let cleaned = val
                .split('#')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim();
            if !cleaned.is_empty() {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

/// Recursively discovers all `rollout-*.jsonl` files under `<root>`.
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
            e.file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("rollout-") && name.ends_with(".jsonl"))
        })
        .map(|e| e.into_path())
        .collect()
}

/// Parses one Codex `rollout-*.jsonl` file into delta `UsageEvent` records.
///
/// Rules verified against real `~/.codex/sessions/**/rollout-*.jsonl` logs:
/// - Tracks model from `turn_context.payload.model`, `turn_context.payload.collaboration_mode.settings.model`,
///   `session_meta.payload.model`, `token_count.info.model`, `session_meta.payload.base_instructions.text`
///   (e.g., "based on GPT-6"), and finally `config_fallback_model`.
/// - Computes non-negative deltas from cumulative `payload.info.total_token_usage` (falling back
///   to `last_token_usage` when cumulative counters reset/decrease or are absent).
/// - OpenAI/Codex `input_tokens` ALREADY includes `cached_input_tokens` and `output_tokens` ALREADY
///   includes `reasoning_output_tokens`. We store `non_cached_input = d_input.saturating_sub(d_cached)`
///   plus `cache_read = d_cached` so `IncludeCache` equals exact `total_tokens` without double-counting,
///   and `ExcludeCache` accurately excludes cached input tokens!
/// - For external-import summaries where `input == 0 && output == 0 && total_tokens > 0`, we preserve
///   `d_total` in `input_tokens` so those tokens are not lost.
pub fn parse_file(
    path: &Path,
    config_fallback_model: Option<&str>,
) -> Result<Vec<UsageEvent>, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let reader = BufReader::with_capacity(64 * 1024, file);
    parse_reader(reader, config_fallback_model)
}

pub fn parse_reader<R: BufRead>(
    reader: R,
    config_fallback_model: Option<&str>,
) -> Result<Vec<UsageEvent>, String> {
    let mut events: Vec<UsageEvent> = Vec::new();
    let mut current_model: Option<String> = None;
    let mut inferred_session_model: Option<String> = None;
    let mut prev_total: Option<CodexTokenUsage> = None;
    let mut pending_model_indices: Vec<usize> = Vec::new();

    for line_res in reader.lines() {
        let Ok(line) = line_res else {
            continue;
        };
        if !line.contains("token_count")
            && !line.contains("turn_context")
            && !line.contains("session_meta")
        {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<CodexLine>(&line) else {
            continue;
        };
        let Some(rec_type) = parsed.record_type.as_deref() else {
            continue;
        };
        let Some(payload) = parsed.payload.as_ref() else {
            continue;
        };

        match rec_type {
            "session_meta" => {
                if let Some(m) = extract_model_from_payload(payload) {
                    current_model = Some(m);
                } else if inferred_session_model.is_none() {
                    inferred_session_model = infer_model_from_session_meta(payload);
                }
            }
            "turn_context" => {
                if let Some(m) = extract_model_from_payload(payload) {
                    current_model = Some(m);
                }
            }
            "event_msg" => {
                if payload.get("type").and_then(|v| v.as_str()) != Some("token_count") {
                    continue;
                }
                let Some(info) = payload.get("info").filter(|v| v.is_object()) else {
                    continue;
                };
                if let Some(m) = info
                    .get("model")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    current_model = Some(m.to_string());
                }

                let total_opt: Option<CodexTokenUsage> = info
                    .get("total_token_usage")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                let last_opt: Option<CodexTokenUsage> = info
                    .get("last_token_usage")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());

                let delta = match total_opt {
                    Some(cur) => {
                        let d = match prev_total {
                            None => cur,
                            Some(prev) => {
                                let decreased = cur.total_tokens < prev.total_tokens
                                    || cur.input_tokens < prev.input_tokens
                                    || cur.output_tokens < prev.output_tokens;
                                if decreased {
                                    // Counter reset in session: prefer `last_token_usage` if present,
                                    // otherwise the new cumulative counter itself.
                                    last_opt.unwrap_or(cur)
                                } else {
                                    CodexTokenUsage {
                                        input_tokens: cur.input_tokens.saturating_sub(prev.input_tokens),
                                        cached_input_tokens: cur
                                            .cached_input_tokens
                                            .saturating_sub(prev.cached_input_tokens),
                                        cache_write_input_tokens: cur
                                            .cache_write_input_tokens
                                            .saturating_sub(prev.cache_write_input_tokens),
                                        output_tokens: cur.output_tokens.saturating_sub(prev.output_tokens),
                                        total_tokens: cur.total_tokens.saturating_sub(prev.total_tokens),
                                    }
                                }
                            }
                        };
                        prev_total = Some(cur);
                        d
                    }
                    None => match last_opt {
                        Some(last) => last,
                        None => continue,
                    },
                };

                let breakdown = codex_usage_to_breakdown(delta);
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

                let raw_model = match current_model.as_ref() {
                    Some(m) => m.clone(),
                    None => {
                        pending_model_indices.push(events.len());
                        String::new()
                    }
                };

                events.push(UsageEvent {
                    timestamp,
                    local_date,
                    tool: ToolSource::Codex,
                    raw_model,
                    breakdown,
                });
            }
            _ => {}
        }
    }

    if !pending_model_indices.is_empty() {
        let fallback = current_model
            .or(inferred_session_model)
            .or_else(|| config_fallback_model.map(str::to_string))
            .unwrap_or_else(|| "gpt-6".to_string());
        for idx in pending_model_indices {
            if let Some(ev) = events.get_mut(idx) {
                ev.raw_model = fallback.clone();
            }
        }
    }

    Ok(events)
}

fn codex_usage_to_breakdown(u: CodexTokenUsage) -> TokenBreakdown {
    let cache_read = u.cached_input_tokens;
    let cache_write = u.cache_write_input_tokens;
    let output = u.output_tokens;
    // Codex/OpenAI `input_tokens` already includes `cached_input_tokens`.
    let non_cached_input = u.input_tokens.saturating_sub(cache_read);
    let known_sum = non_cached_input
        .saturating_add(output)
        .saturating_add(cache_read)
        .saturating_add(cache_write);

    let input = if known_sum == 0 && u.total_tokens > 0 {
        u.total_tokens
    } else if u.total_tokens > known_sum {
        non_cached_input.saturating_add(u.total_tokens.saturating_sub(known_sum))
    } else {
        non_cached_input
    };

    TokenBreakdown::new(input, output, cache_read, cache_write)
}

fn extract_model_from_payload(payload: &serde_json::Value) -> Option<String> {
    if let Some(m) = payload
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(m.to_string());
    }
    if let Some(cm) = payload.get("collaboration_mode") {
        if let Some(m) = cm
            .get("model")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(m.to_string());
        }
        if let Some(m) = cm
            .get("settings")
            .and_then(|s| s.get("model"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(m.to_string());
        }
    }
    None
}

fn infer_model_from_session_meta(payload: &serde_json::Value) -> Option<String> {
    if let Some(text) = payload
        .get("base_instructions")
        .and_then(|b| b.get("text"))
        .and_then(|t| t.as_str())
    {
        let lower = text.to_ascii_lowercase();
        for (needle, model) in [
            ("gpt-6-luna", "gpt-6-luna"),
            ("gpt-6", "gpt-6"),
            ("gpt-5.4", "gpt-5.4"),
            ("gpt-5.3", "gpt-5.3"),
            ("gpt-5.2", "gpt-5.2"),
            ("gpt-5.1", "gpt-5.1"),
            ("gpt-5", "gpt-5"),
            ("gpt-4o", "gpt-4o"),
            ("o4-mini", "o4-mini"),
            ("o3", "o3"),
        ] {
            if lower.contains(needle) {
                return Some(model.to_string());
            }
        }
    }
    if payload
        .get("model_provider")
        .and_then(|v| v.as_str())
        .is_some_and(|p| p.eq_ignore_ascii_case("openai"))
    {
        return Some("gpt-6".to_string());
    }
    None
}
