use crate::model::{Provider, ToolSource};

/// Canonical normalized identity for a raw model identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedModel {
    pub model_id: String,
    pub display_name: String,
    pub provider: Provider,
    pub base_color_hex: u32,
}

const EFFORT_OR_MODE_SUFFIXES: &[&str] = &[
    "xhigh",
    "high",
    "medium",
    "med",
    "low",
    "minimal",
    "tiered",
    "thinking",
    "fast",
    "preview",
    "latest",
    "exp",
    "beta",
    "max",
    "reasoning",
];

/// Normalizes a raw model identifier (optionally scoped by `tool` for ambiguous aliases like
/// `"default"` / `"premium"` in Cursor or empty strings) into a canonical model key, display name,
/// provider, and signature dark-mode accent color.
pub fn normalize_model(raw: &str, tool: Option<ToolSource>) -> NormalizedModel {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("unknown") || trimmed.eq_ignore_ascii_case("none") {
        let (id, name, provider) = match tool {
            Some(ToolSource::Codex) => ("gpt-6".to_string(), "GPT-6".to_string(), Provider::OpenAI),
            Some(ToolSource::Cursor) => ("cursor-auto".to_string(), "Cursor Auto".to_string(), Provider::Cursor),
            Some(ToolSource::Antigravity) => ("gemini-antigravity".to_string(), "Gemini".to_string(), Provider::Google),
            Some(ToolSource::ClaudeCode) => ("claude".to_string(), "Claude".to_string(), Provider::Anthropic),
            None => ("unknown".to_string(), "Unknown Model".to_string(), Provider::Other),
        };
        let color = color_for_model(&id, provider);
        return NormalizedModel {
            model_id: id,
            display_name: name,
            provider,
            base_color_hex: color,
        };
    }

    let mut s = trimmed.to_ascii_lowercase();

    // Strip provider namespace prefixes (e.g., "anthropic/claude-...", "openai/gpt-...").
    let mut had_cursor_prefix = false;
    for prefix in [
        "anthropic/",
        "openai/",
        "google/",
        "deepseek/",
        "xai/",
        "cursor/",
        "models/",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            if prefix == "cursor/" {
                had_cursor_prefix = true;
            }
            s = rest.to_string();
        }
    }
    if let Some(rest) = s.strip_prefix("cursor-") {
        had_cursor_prefix = true;
        s = rest.to_string();
    }

    // Handle special Cursor & placeholder aliases before generic token stripping.
    if s == "default" || s == "auto" || s == "all" {
        let provider = if tool == Some(ToolSource::Cursor) || had_cursor_prefix {
            Provider::Cursor
        } else {
            Provider::Other
        };
        let (id, name) = if provider == Provider::Cursor {
            ("cursor-auto".to_string(), "Cursor Auto".to_string())
        } else {
            ("default".to_string(), "Default".to_string())
        };
        return NormalizedModel {
            base_color_hex: color_for_model(&id, provider),
            model_id: id,
            display_name: name,
            provider,
        };
    }
    if s == "premium" {
        let provider = Provider::Cursor;
        let id = "cursor-premium".to_string();
        return NormalizedModel {
            base_color_hex: color_for_model(&id, provider),
            model_id: id,
            display_name: "Cursor Premium".to_string(),
            provider,
        };
    }
    if let Some(rest) = s.strip_prefix("model_placeholder_") {
        let code = rest.to_ascii_uppercase();
        let id = format!("model-placeholder-{}", rest.to_ascii_lowercase());
        let provider = if tool == Some(ToolSource::Antigravity) {
            Provider::Google
        } else {
            Provider::Other
        };
        return NormalizedModel {
            base_color_hex: color_for_model(&id, provider),
            model_id: id,
            display_name: format!("Model {code}"),
            provider,
        };
    }

    // Normalize separators to '-'.
    let normalized_sep = s.replace(['_', ' '], "-");
    let mut parts: Vec<String> = normalized_sep
        .split('-')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();

    // Repeatedly strip trailing date stamps and effort/tier/thinking suffixes.
    loop {
        let before = parts.len();
        strip_trailing_date(&mut parts);
        while let Some(last) = parts.last() {
            if parts.len() > 1 && EFFORT_OR_MODE_SUFFIXES.contains(&last.as_str()) {
                parts.pop();
            } else {
                break;
            }
        }
        // Also strip trailing standalone "v1"/"001" style build revisions only when >= 3 digits
        if parts.len() > 2
            && let Some(last) = parts.last()
            && last.len() == 8
            && last.chars().all(|c| c.is_ascii_digit())
        {
            parts.pop();
        }
        if parts.len() == before {
            break;
        }
    }

    // Handle "grok-bot-default" -> "grok-bot"
    if parts.len() > 1 && parts.last().map(String::as_str) == Some("default") {
        parts.pop();
    }

    // Dispatch by provider family for clean canonical IDs & human-friendly titles.
    let joined = parts.join("-");
    if joined.starts_with("claude") {
        return normalize_claude(&parts);
    }
    if joined.starts_with("gemini") {
        return normalize_gemini(&parts);
    }
    if joined.starts_with("gpt") || is_openai_o_series(&parts) || joined.starts_with("codex") {
        return normalize_openai(&parts);
    }
    if joined.starts_with("deepseek") {
        return normalize_deepseek(&parts);
    }
    if joined.starts_with("composer") {
        return normalize_composer(&parts);
    }
    if joined.starts_with("grok") {
        return normalize_grok(&parts, had_cursor_prefix);
    }

    let provider = if had_cursor_prefix || tool == Some(ToolSource::Cursor) {
        Provider::Cursor
    } else {
        Provider::Other
    };
    let display = parts
        .iter()
        .map(|p| title_token(p))
        .collect::<Vec<_>>()
        .join(" ");
    let id = if joined.is_empty() {
        trimmed.to_ascii_lowercase()
    } else {
        joined
    };
    NormalizedModel {
        base_color_hex: color_for_model(&id, provider),
        model_id: id,
        display_name: if display.is_empty() {
            trimmed.to_string()
        } else {
            display
        },
        provider,
    }
}

fn strip_trailing_date(parts: &mut Vec<String>) {
    // Pattern: YYYY-MM-DD (3 parts)
    if parts.len() >= 4 {
        let n = parts.len();
        if parts[n - 3].len() == 4
            && parts[n - 3].starts_with("20")
            && parts[n - 3].chars().all(|c| c.is_ascii_digit())
            && parts[n - 2].len() == 2
            && parts[n - 2].chars().all(|c| c.is_ascii_digit())
            && parts[n - 1].len() == 2
            && parts[n - 1].chars().all(|c| c.is_ascii_digit())
        {
            parts.truncate(n - 3);
            return;
        }
    }
    // Pattern: MM-DD after preview/exp (2 parts, e.g., 05-06)
    if parts.len() >= 4 {
        let n = parts.len();
        if parts[n - 2].len() == 2
            && parts[n - 1].len() == 2
            && parts[n - 2].chars().all(|c| c.is_ascii_digit())
            && parts[n - 1].chars().all(|c| c.is_ascii_digit())
            && (parts[n - 3] == "preview" || parts[n - 3] == "exp")
        {
            parts.truncate(n - 2);
            return;
        }
    }
    // Pattern: YYYYMMDD (1 part)
    if parts.len() >= 2
        && let Some(last) = parts.last()
        && last.len() == 8
        && last.starts_with("20")
        && last.chars().all(|c| c.is_ascii_digit())
    {
        parts.pop();
    }
}

fn normalize_claude(parts: &[String]) -> NormalizedModel {
    // Handle both:
    // - claude-opus-5-5 / claude-opus-5.5 / claude-opus-5
    // - claude-4.6-opus / claude-4-6-opus / claude-3-5-sonnet / claude-4.5-sonnet
    // - claude-fable-5-2 / claude-sonnet-5-5
    const FAMILIES: &[&str] = &["opus", "sonnet", "haiku", "fable"];

    let tail = &parts[1..];
    let mut family: Option<&str> = None;
    let mut version_nums: Vec<String> = Vec::new();
    let mut extras: Vec<String> = Vec::new();

    for tok in tail {
        if family.is_none()
            && let Some(&f) = FAMILIES.iter().find(|&&f| f == tok.as_str())
        {
            family = Some(f);
            continue;
        }
        if is_version_token(tok) {
            version_nums.push(tok.clone());
        } else if !EFFORT_OR_MODE_SUFFIXES.contains(&tok.as_str()) {
            extras.push(tok.clone());
        }
    }

    let version = merge_version_parts(&version_nums);

    let mut id_parts = vec!["claude".to_string()];
    let mut disp_parts = vec!["Claude".to_string()];
    if let Some(f) = family {
        id_parts.push(f.to_string());
        disp_parts.push(title_token(f));
    }
    if let Some(v) = version {
        id_parts.push(v.clone());
        disp_parts.push(v);
    }
    for e in extras {
        id_parts.push(e.clone());
        disp_parts.push(title_token(&e));
    }

    let id = id_parts.join("-");
    let display = disp_parts.join(" ");
    NormalizedModel {
        base_color_hex: color_for_model(&id, Provider::Anthropic),
        model_id: id,
        display_name: display,
        provider: Provider::Anthropic,
    }
}

fn normalize_gemini(parts: &[String]) -> NormalizedModel {
    // Examples:
    // - gemini-4-neon -> Gemini 4 Neon
    // - gemini-4-hydrogen -> Gemini 4 Hydrogen
    // - gemini-4-carbon -> Gemini 4 Carbon
    // - gemini-helium -> Gemini Helium
    // - gemini-2-5-pro / gemini-2.5-pro -> Gemini 2.5 Pro
    let mut out_tokens: Vec<String> = Vec::new();
    let mut i = 1;
    while i < parts.len() {
        // Merge adjacent single-digit version pairs like "2", "5" -> "2.5" ONLY when followed by
        // a tier word like pro/flash/ultra/lite or at the end (NOT "4", "neon").
        if i + 1 < parts.len()
            && parts[i].len() == 1
            && parts[i].chars().all(|c| c.is_ascii_digit())
            && parts[i + 1].len() == 1
            && parts[i + 1].chars().all(|c| c.is_ascii_digit())
        {
            out_tokens.push(format!("{}.{}", parts[i], parts[i + 1]));
            i += 2;
            continue;
        }
        out_tokens.push(parts[i].clone());
        i += 1;
    }

    let mut id_parts = vec!["gemini".to_string()];
    let mut disp_parts = vec!["Gemini".to_string()];
    for t in out_tokens {
        id_parts.push(t.clone());
        disp_parts.push(title_token(&t));
    }
    let id = id_parts.join("-");
    let display = disp_parts.join(" ");
    NormalizedModel {
        base_color_hex: color_for_model(&id, Provider::Google),
        model_id: id,
        display_name: display,
        provider: Provider::Google,
    }
}

fn is_openai_o_series(parts: &[String]) -> bool {
    let Some(first) = parts.first() else {
        return false;
    };
    matches!(first.as_str(), "o1" | "o3" | "o4" | "o5")
}

fn normalize_openai(parts: &[String]) -> NormalizedModel {
    // Examples:
    // - gpt-6-luna -> id: "gpt-6-luna", display: "GPT-6 Luna"
    // - gpt-5.6-sol -> id: "gpt-5.6-sol", display: "GPT-5.6 Sol"
    // - gpt-5-6-sol -> id: "gpt-5.6-sol", display: "GPT-5.6 Sol"
    // - gpt-4o-mini -> id: "gpt-4o-mini", display: "GPT-4o Mini"
    // - o3-mini -> id: "o3-mini", display: "o3 Mini"
    if parts.first().map(String::as_str) == Some("gpt") {
        let mut rest: Vec<String> = Vec::new();
        let mut i = 1;
        while i < parts.len() {
            if i == 1
                && i + 1 < parts.len()
                && parts[i].len() <= 2
                && parts[i].chars().all(|c| c.is_ascii_digit())
                && parts[i + 1].len() <= 2
                && parts[i + 1].chars().all(|c| c.is_ascii_digit())
            {
                rest.push(format!("{}.{}", parts[i], parts[i + 1]));
                i += 2;
                continue;
            }
            rest.push(parts[i].clone());
            i += 1;
        }
        let id = if rest.is_empty() {
            "gpt".to_string()
        } else {
            format!("gpt-{}", rest.join("-"))
        };
        let display = if let Some((ver, tail)) = rest.split_first() {
            let ver_fmt = format_gpt_version(ver);
            if tail.is_empty() {
                format!("GPT-{ver_fmt}")
            } else {
                let tail_fmt = tail.iter().map(|t| title_token(t)).collect::<Vec<_>>().join(" ");
                format!("GPT-{ver_fmt} {tail_fmt}")
            }
        } else {
            "GPT".to_string()
        };
        return NormalizedModel {
            base_color_hex: color_for_model(&id, Provider::OpenAI),
            model_id: id,
            display_name: display,
            provider: Provider::OpenAI,
        };
    }

    let id = parts.join("-");
    let display = parts
        .iter()
        .enumerate()
        .map(|(idx, p)| {
            if idx == 0 && matches!(p.as_str(), "o1" | "o3" | "o4" | "o5") {
                p.clone()
            } else {
                title_token(p)
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    NormalizedModel {
        base_color_hex: color_for_model(&id, Provider::OpenAI),
        model_id: id,
        display_name: display,
        provider: Provider::OpenAI,
    }
}

fn format_gpt_version(v: &str) -> String {
    // Keep "4o" lowercase 'o', keep digits/dots as-is.
    if v.eq_ignore_ascii_case("4o") {
        "4o".to_string()
    } else {
        v.to_string()
    }
}

fn normalize_deepseek(parts: &[String]) -> NormalizedModel {
    let id = parts.join("-");
    let mut disp = vec!["DeepSeek".to_string()];
    for p in &parts[1..] {
        if p.starts_with('v') && p.len() > 1 && p[1..].chars().all(|c| c.is_ascii_digit() || c == '.') {
            disp.push(format!("V{}", &p[1..]));
        } else if p.starts_with('r') && p.len() > 1 && p[1..].chars().all(|c| c.is_ascii_digit() || c == '.') {
            disp.push(format!("R{}", &p[1..]));
        } else {
            disp.push(title_token(p));
        }
    }
    NormalizedModel {
        base_color_hex: color_for_model(&id, Provider::DeepSeek),
        model_id: id,
        display_name: disp.join(" "),
        provider: Provider::DeepSeek,
    }
}

fn normalize_composer(parts: &[String]) -> NormalizedModel {
    let id = parts.join("-");
    let mut disp = vec!["Composer".to_string()];
    for p in &parts[1..] {
        disp.push(title_token(p));
    }
    NormalizedModel {
        base_color_hex: color_for_model(&id, Provider::Cursor),
        model_id: id,
        display_name: disp.join(" "),
        provider: Provider::Cursor,
    }
}

fn normalize_grok(parts: &[String], had_cursor_prefix: bool) -> NormalizedModel {
    let id = parts.join("-");
    let mut disp = vec!["Grok".to_string()];
    for p in &parts[1..] {
        disp.push(title_token(p));
    }
    let provider = if had_cursor_prefix {
        Provider::Cursor
    } else {
        Provider::Other
    };
    NormalizedModel {
        base_color_hex: color_for_model(&id, provider),
        model_id: id,
        display_name: disp.join(" "),
        provider,
    }
}

fn is_version_token(tok: &str) -> bool {
    !tok.is_empty()
        && tok.chars().all(|c| c.is_ascii_digit() || c == '.')
        && tok.chars().any(|c| c.is_ascii_digit())
}

fn merge_version_parts(nums: &[String]) -> Option<String> {
    if nums.is_empty() {
        return None;
    }
    if nums.len() == 1 {
        return Some(nums[0].clone());
    }
    // e.g., ["5", "5"] -> "5.5", ["4", "7"] -> "4.7"
    if nums.iter().all(|n| !n.contains('.')) {
        Some(nums.join("."))
    } else {
        Some(nums.join("-"))
    }
}

fn title_token(tok: &str) -> String {
    if tok.is_empty() {
        return String::new();
    }
    if tok.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return tok.to_string();
    }
    let mut chars = tok.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut s = String::with_capacity(tok.len());
    s.push(first.to_ascii_uppercase());
    s.push_str(chars.as_str());
    s
}

/// Curated dark-mode color palette per model family, matching the reference card aesthetic.
pub fn color_for_model(model_id: &str, provider: Provider) -> u32 {
    match model_id {
        "gemini-4-neon" => 0x5B8FF9,     // Google signature blue
        "gemini-4-carbon" => 0x5483D9,   // Secondary Google slate-blue
        "gemini-4-hydrogen" => 0x4EA6F2, // Crisp Google sky-cyan
        "gemini-4-argon" => 0x7BA6FF,    // Light Google periwinkle
        "gemini-helium" => 0x62C2E8,     // Google light aqua
        "claude-opus-5.5" => 0xC99A78,   // Anthropic signature warm peach
        "claude-opus-5" => 0xD9866A,     // Anthropic terracotta coral
        "claude-sonnet-5.5" => 0xE0B88A, // Anthropic warm sand
        "claude-sonnet-5" => 0xD4A373,   // Anthropic caramel
        "claude-fable-5.2" | "claude-fable-5" => 0xB88268,
        "claude-opus-4.8" => 0xC77B63,
        "claude-opus-4.7" => 0xBA8E74,
        "claude-opus-4.6" => 0xAD7E66,
        "gpt-6-luna" | "gpt-6" => 0xECEEF2, // OpenAI crisp white
        "gpt-5.6-sol" => 0xCDD4E0,          // OpenAI cool silver
        "cursor-auto" => 0x4EC9B0,          // Cursor sleek teal
        "cursor-premium" => 0x3FB39A,       // Cursor deeper emerald
        "composer-2.5" | "composer-2" => 0x68D8C2,
        id if id.starts_with("grok") => 0x9B7BF7, // Vibrant violet
        id if id.starts_with("deepseek") => 0x6C7BF2, // DeepSeek indigo
        _ => provider.default_color_hex(),
    }
}

/// Returns alternate distinct shades for a provider so two Top-5 models never collide on the same hex.
pub fn provider_palette(provider: Provider) -> &'static [u32] {
    match provider {
        Provider::Google => &[0x5B8FF9, 0x5483D9, 0x4EA6F2, 0x7BA6FF, 0x62C2E8, 0x3D6EC9],
        Provider::Anthropic => &[0xC99A78, 0xD9866A, 0xE0B88A, 0xB88268, 0xE89B7E, 0xA6755D],
        Provider::OpenAI => &[0xECEEF2, 0xC8D0DC, 0xA9B5C7, 0xDFE6F0],
        Provider::DeepSeek => &[0x6C7BF2, 0x8592FA, 0x5766DB, 0x9CA6FF],
        Provider::Cursor => &[0x4EC9B0, 0x68D8C2, 0x3FB39A, 0x8CE3D0, 0x9B7BF7],
        Provider::Other => &[0x9B7BF7, 0xE07A9A, 0x7EC47F, 0xE6C26E, 0x6E7178],
    }
}

/// Returns the ordered luminous Agent-brand palette for distinguishing multiple models
/// belonging to the same Agent without muddy hues.
pub fn agent_brand_palette(tool: ToolSource) -> &'static [u32] {
    tool.brand_palette()
}

/// Builds the concise Agent-first subtitle (`"{Agent} · {Provider}"`, e.g.
/// `"Antigravity · Google"`, `"Claude Code · Anthropic"`, `"Codex · OpenAI"`, and `"Cursor"`
/// when Agent == Provider).
pub fn format_agent_model_subtitle(tool: ToolSource, provider: Provider) -> String {
    let agent = tool.display_name();
    let prov = provider.display_name();
    if agent.eq_ignore_ascii_case(prov) {
        agent.to_string()
    } else {
        format!("{agent} · {prov}")
    }
}

/// Builds a concise subtitle given a provider and active tool list.
/// For single-tool rows, renders `"{Agent} · {Provider}"` (or `"Cursor"` when identical).
pub fn format_model_subtitle(provider: Provider, tools: &[ToolSource]) -> String {
    match tools.len() {
        0 => provider.display_name().to_string(),
        1 => format_agent_model_subtitle(tools[0], provider),
        n => format!("{} · {n} tools", provider.display_name()),
    }
}

/// Builds the stable composite key grouping one normalized model with its owning Agent.
pub fn agent_model_key(tool: ToolSource, normalized_model_id: &str) -> String {
    format!("{}:{normalized_model_id}", tool.slug())
}
