use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::AddAssign;

/// Supported AI coding tools / telemetry sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSource {
    Antigravity,
    ClaudeCode,
    Codex,
    Cursor,
    WorkBuddy,
    OpenCode,
}

impl ToolSource {
    /// Core 4 sources enabled by default.
    pub const CORE: [ToolSource; 4] = [
        ToolSource::Antigravity,
        ToolSource::ClaudeCode,
        ToolSource::Codex,
        ToolSource::Cursor,
    ];

    /// Optional opt-in sources (disabled by default until enabled by user).
    pub const OPTIONAL: [ToolSource; 2] = [ToolSource::WorkBuddy, ToolSource::OpenCode];

    /// All supported sources in canonical display order.
    pub const ALL: [ToolSource; 6] = [
        ToolSource::Antigravity,
        ToolSource::ClaudeCode,
        ToolSource::Codex,
        ToolSource::Cursor,
        ToolSource::WorkBuddy,
        ToolSource::OpenCode,
    ];

    pub fn is_optional(self) -> bool {
        matches!(self, ToolSource::WorkBuddy | ToolSource::OpenCode)
    }

    pub fn from_slug(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "antigravity" | "ag" => Some(ToolSource::Antigravity),
            "claude_code" | "claude-code" | "claude" => Some(ToolSource::ClaudeCode),
            "codex" => Some(ToolSource::Codex),
            "cursor" => Some(ToolSource::Cursor),
            "workbuddy" | "work_buddy" | "work-buddy" => Some(ToolSource::WorkBuddy),
            "opencode" | "open_code" | "open-code" => Some(ToolSource::OpenCode),
            _ => None,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            ToolSource::Antigravity => "Antigravity",
            ToolSource::ClaudeCode => "Claude Code",
            ToolSource::Codex => "Codex",
            ToolSource::Cursor => "Cursor",
            ToolSource::WorkBuddy => "WorkBuddy",
            ToolSource::OpenCode => "OpenCode",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            ToolSource::Antigravity => "Antigravity",
            ToolSource::ClaudeCode => "Claude",
            ToolSource::Codex => "Codex",
            ToolSource::Cursor => "Cursor",
            ToolSource::WorkBuddy => "WorkBuddy",
            ToolSource::OpenCode => "OpenCode",
        }
    }

    /// Stable lowercase slug used in composite `(tool, model)` IDs.
    pub fn slug(self) -> &'static str {
        match self {
            ToolSource::Antigravity => "antigravity",
            ToolSource::ClaudeCode => "claude_code",
            ToolSource::Codex => "codex",
            ToolSource::Cursor => "cursor",
            ToolSource::WorkBuddy => "workbuddy",
            ToolSource::OpenCode => "opencode",
        }
    }

    /// Embedded SVG icon asset stem for this Agent's brand mark.
    pub fn icon_key(self) -> &'static str {
        match self {
            ToolSource::Antigravity => "agent_antigravity",
            ToolSource::ClaudeCode => "agent_claude",
            ToolSource::Codex => "agent_codex",
            ToolSource::Cursor => "agent_cursor",
            ToolSource::WorkBuddy => "agent_workbuddy",
            ToolSource::OpenCode => "agent_opencode",
        }
    }

    /// Signature luminous dark-mode brand color `0xRRGGBB` for this Agent.
    pub fn brand_color_hex(self) -> u32 {
        self.brand_palette()[0]
    }

    /// Ordered luminous dark-mode brand palette for distinguishing multiple models
    /// belonging to the same Agent without muddy hues.
    pub fn brand_palette(self) -> &'static [u32] {
        match self {
            ToolSource::Antigravity => &[0x5C9AFF, 0x75B5FF, 0x4C7CF0, 0x92C7FF, 0x3F6BE0],
            ToolSource::ClaudeCode => &[0xE88A64, 0xF2B488, 0xDF7052, 0xF6CA9F, 0xCC6148],
            ToolSource::Cursor => &[0x3FD8B6, 0x6AE6CB, 0x2BBF9F, 0x90F0DC],
            ToolSource::Codex => &[0xECEFF4, 0xC7D1DF, 0xA8B4C6],
            ToolSource::WorkBuddy => &[0x7C6CF6, 0x988BFF, 0x6656E5, 0xB4AAFF, 0x5647CC],
            ToolSource::OpenCode => &[0xF0C35E, 0xF6D686, 0xDFA83F, 0xFAE5AE, 0xC9922E],
        }
    }
}

/// Canonical model vendor / provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Google,
    Anthropic,
    OpenAI,
    DeepSeek,
    Hunyuan,
    Qwen,
    Glm,
    Kimi,
    MiniMax,
    Doubao,
    Cursor,
    Other,
}

impl Provider {
    pub fn display_name(self) -> &'static str {
        match self {
            Provider::Google => "Google",
            Provider::Anthropic => "Anthropic",
            Provider::OpenAI => "OpenAI",
            Provider::DeepSeek => "DeepSeek",
            Provider::Hunyuan => "Hunyuan",
            Provider::Qwen => "Qwen",
            Provider::Glm => "GLM",
            Provider::Kimi => "Kimi",
            Provider::MiniMax => "MiniMax",
            Provider::Doubao => "Doubao",
            Provider::Cursor => "Cursor",
            Provider::Other => "Other",
        }
    }

    /// Key for matching embedded SVG provider icons in the UI.
    pub fn icon_key(self) -> &'static str {
        match self {
            Provider::Google => "google",
            Provider::Anthropic => "anthropic",
            Provider::OpenAI => "openai",
            Provider::DeepSeek => "deepseek",
            Provider::Hunyuan => "hunyuan",
            Provider::Qwen => "qwen",
            Provider::Glm => "glm",
            Provider::Kimi => "kimi",
            Provider::MiniMax => "minimax",
            Provider::Doubao => "doubao",
            Provider::Cursor => "cursor",
            Provider::Other => "generic",
        }
    }

    /// Primary dark-mode accent RGB hex (0xRRGGBB).
    pub fn default_color_hex(self) -> u32 {
        match self {
            Provider::Google => 0x5B8FF9,
            Provider::DeepSeek => 0x6C7BF2,
            Provider::OpenAI => 0xECEEF2,
            Provider::Anthropic => 0xC99A78,
            Provider::Hunyuan => 0x4E92FF,
            Provider::Qwen => 0x7C6CF6,
            Provider::Glm => 0x5C8DF5,
            Provider::Kimi => 0x6AA8FF,
            Provider::MiniMax => 0xE57A6D,
            Provider::Doubao => 0x4EC0FF,
            Provider::Cursor => 0x4EC9B0,
            Provider::Other => 0x6E7178,
        }
    }
}

/// Whether cached input tokens (cache_read + cache_write) are counted in totals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MetricMode {
    #[default]
    IncludeCache,
    ExcludeCache,
}

impl MetricMode {
    pub fn display_name(self) -> &'static str {
        match self {
            MetricMode::IncludeCache => "含缓存全量",
            MetricMode::ExcludeCache => "去缓存 (Input+Output)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            MetricMode::IncludeCache => "含缓存",
            MetricMode::ExcludeCache => "去缓存",
        }
    }
}

/// Query date range filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DateRange {
    #[default]
    AllTime,
    Today,
    Last7Days,
    Last30Days,
    ThisMonth,
    Custom(NaiveDate, NaiveDate),
}

impl DateRange {
    pub fn label_zh(self) -> &'static str {
        match self {
            DateRange::AllTime => "总量",
            DateRange::Today => "今日",
            DateRange::Last7Days => "7天",
            DateRange::Last30Days => "30天",
            DateRange::ThisMonth => "本月",
            DateRange::Custom(_, _) => "自定义",
        }
    }

    /// Resolves preset ranges into an inclusive `(start_date, end_date)` relative to `today`.
    /// Returns `None` for `AllTime`, indicating the aggregator should compute the actual
    /// `(min_date, max_date)` from the matching dataset.
    pub fn resolve(self, today: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
        match self {
            DateRange::AllTime => None,
            DateRange::Today => Some((today, today)),
            DateRange::Last7Days => Some((today - Duration::days(6), today)),
            DateRange::Last30Days => Some((today - Duration::days(29), today)),
            DateRange::ThisMonth => {
                let first = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today);
                Some((first, today))
            }
            DateRange::Custom(a, b) => {
                if a <= b {
                    Some((a, b))
                } else {
                    Some((b, a))
                }
            }
        }
    }
}

/// Full filter passed to `DataEngine::query`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct QueryFilter {
    pub date_range: DateRange,
    pub tool_filter: Option<ToolSource>,
    pub metric_mode: MetricMode,
}

/// Detailed token counts by category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TokenBreakdown {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl TokenBreakdown {
    pub const ZERO: Self = Self {
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
    };

    pub fn new(
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
    ) -> Self {
        Self {
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
        }
    }

    pub fn total_include_cache(self) -> u64 {
        self.input_tokens
            .saturating_add(self.output_tokens)
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens)
    }

    pub fn total_exclude_cache(self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    pub fn total_for(self, mode: MetricMode) -> u64 {
        match mode {
            MetricMode::IncludeCache => self.total_include_cache(),
            MetricMode::ExcludeCache => self.total_exclude_cache(),
        }
    }

    pub fn is_zero(self) -> bool {
        self.total_include_cache() == 0
    }
}

impl AddAssign for TokenBreakdown {
    fn add_assign(&mut self, rhs: Self) {
        self.input_tokens = self.input_tokens.saturating_add(rhs.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(rhs.output_tokens);
        self.cache_read_tokens = self.cache_read_tokens.saturating_add(rhs.cache_read_tokens);
        self.cache_write_tokens = self.cache_write_tokens.saturating_add(rhs.cache_write_tokens);
    }
}

/// Normalized atomic usage event extracted from a local log or Cursor cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageEvent {
    pub timestamp: DateTime<Utc>,
    pub local_date: NaiveDate,
    pub tool: ToolSource,
    pub raw_model: String,
    pub breakdown: TokenBreakdown,
}

/// Per-tool token share within a single merged `ModelRow`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolTokenShare {
    pub tool: ToolSource,
    pub tokens: u64,
    pub breakdown: TokenBreakdown,
    pub event_count: u64,
}

/// Aggregated stats row for one canonical `(model, agent)` pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelRow {
    /// Stable composite identifier (`"{tool_slug}:{normalized_model_id}"`, e.g. `"antigravity:gemini-4-neon"`).
    pub model_id: String,
    /// Human-readable display title (e.g., `"Gemini 4 Neon"`).
    pub display_name: String,
    pub provider: Provider,
    /// Owning Agent / coding tool driving brand icon & color palette.
    pub primary_tool: ToolSource,
    /// Compact subtitle (`"{Agent} · {Provider}"`, e.g. `"Antigravity · Google"` or `"Cursor"`).
    pub subtitle: String,
    /// Luminous Agent-brand RGB accent color `0xRRGGBB` shared by arc gauge, badge, bar, and trend stack.
    pub color_hex: u32,
    /// Effective token total under the active `MetricMode`.
    pub tokens: u64,
    /// Percentage share of `DashboardSnapshot::total_tokens` in `0.0..=100.0`.
    pub percentage: f64,
    pub breakdown: TokenBreakdown,
    /// Per-tool breakdown (populated with `primary_tool`'s share).
    pub tool_shares: Vec<ToolTokenShare>,
    /// Distinct raw model identifiers merged into this `(model, agent)` row.
    pub raw_models: Vec<String>,
}

/// Summary of all models outside the top 5.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OtherModelsSummary {
    pub models: Vec<ModelRow>,
    pub model_count: usize,
    pub tokens: u64,
    pub percentage: f64,
    pub color_hex: u32,
}

impl Default for OtherModelsSummary {
    fn default() -> Self {
        Self {
            models: Vec::new(),
            model_count: 0,
            tokens: 0,
            percentage: 0.0,
            color_hex: 0x6E737D,
        }
    }
}

/// Pre-colored segment for stacked daily trend charts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyModelSlice {
    pub model_id: String,
    pub display_name: String,
    pub color_hex: u32,
    pub tokens: u64,
    pub is_other: bool,
}

/// Token consumption bucket for one local calendar day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyBucket {
    pub date: NaiveDate,
    pub total_tokens: u64,
    pub breakdown: TokenBreakdown,
    /// Map of composite `model_id` -> effective tokens on this day.
    pub by_model: BTreeMap<String, u64>,
    /// Ordered slices aligned with `top_models` + optional `"other"` bucket for stacked bars.
    pub slices: Vec<DailyModelSlice>,
}

/// Token consumption bucket for one local calendar month.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonthlyBucket {
    pub year: i32,
    pub month: u32,
    /// Compact label (e.g. `"25-12"`, `"26-04"`).
    pub label: String,
    pub total_tokens: u64,
    pub breakdown: TokenBreakdown,
    /// Map of composite `model_id` -> effective tokens in this month.
    pub by_model: BTreeMap<String, u64>,
    /// Ordered slices aligned with `top_models` + optional `"other"` bucket for stacked bars.
    pub slices: Vec<DailyModelSlice>,
}

/// 6-tier live speed classification driven by 5-minute sliding tokens/min.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpeedTier {
    #[default]
    Idle,
    Snail,
    Bike,
    Car,
    Plane,
    Rocket,
}

impl SpeedTier {
    pub const ALL: [SpeedTier; 6] = [
        SpeedTier::Idle,
        SpeedTier::Snail,
        SpeedTier::Bike,
        SpeedTier::Car,
        SpeedTier::Plane,
        SpeedTier::Rocket,
    ];

    pub fn index(self) -> usize {
        match self {
            SpeedTier::Idle => 0,
            SpeedTier::Snail => 1,
            SpeedTier::Bike => 2,
            SpeedTier::Car => 3,
            SpeedTier::Plane => 4,
            SpeedTier::Rocket => 5,
        }
    }

    pub fn icon_key(self) -> &'static str {
        match self {
            SpeedTier::Idle => "idle",
            SpeedTier::Snail => "snail",
            SpeedTier::Bike => "bike",
            SpeedTier::Car => "car",
            SpeedTier::Plane => "plane",
            SpeedTier::Rocket => "rocket",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            SpeedTier::Idle => "休眠",
            SpeedTier::Snail => "步行",
            SpeedTier::Bike => "骑行",
            SpeedTier::Car => "疾驰",
            SpeedTier::Plane => "巡航",
            SpeedTier::Rocket => "火箭",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            SpeedTier::Idle => "Idle",
            SpeedTier::Snail => "Walk",
            SpeedTier::Bike => "Bike",
            SpeedTier::Car => "Car",
            SpeedTier::Plane => "Plane",
            SpeedTier::Rocket => "Rocket",
        }
    }

    /// Fallback accent RGB hex for orb glow/ring.
    pub fn default_color_hex(self) -> u32 {
        match self {
            SpeedTier::Idle => 0x525663,
            SpeedTier::Snail => 0x4EC9B0,
            SpeedTier::Bike => 0x5B8FF9,
            SpeedTier::Car => 0x6C7BF2,
            SpeedTier::Plane => 0xE0A86E,
            SpeedTier::Rocket => 0xFF6B6B,
        }
    }
}

/// Default exponential moving average half-life (seconds) for the live token rate kernel.
pub const DEFAULT_RATE_HALF_LIFE_SECS: u64 = 45;

/// Configurable thresholds (in tokens/minute for the continuous-time EWMA live rate).
/// Default values are calibrated against real local H=45s EWMA active-tick percentiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeedThresholds {
    /// Minimum tokens/min to exit `Idle` and enter `Walk` (`SpeedTier::Snail`, must be >= 1).
    pub snail_min: u64,
    pub bike_min: u64,
    pub car_min: u64,
    pub plane_min: u64,
    pub rocket_min: u64,
}

impl Default for SpeedThresholds {
    fn default() -> Self {
        // Calibrated against real local H=45s EWMA distribution across 81,937 events
        // (197,020 10s active ticks: P10=23K, P20=87K / 162K(>=20K), P40=319K / 393K,
        //  P60=615K / 680K, P80=1.09M / 1.15M, P95=2.13M / 2.21M tok/min).
        // `snail_min = 30_000` provides a clean Idle snap floor so stopping after an active
        // session coasts smoothly down Rocket -> Plane -> Car -> Bike -> Walk -> Idle.
        Self {
            snail_min: 30_000,
            bike_min: 180_000,
            car_min: 450_000,
            plane_min: 1_100_000,
            rocket_min: 2_200_000,
        }
    }
}

impl SpeedThresholds {
    /// Legacy v1-v3 5-minute boxcar defaults, used only to migrate untouched user configs cleanly.
    pub const fn legacy_v1_defaults() -> Self {
        Self {
            snail_min: 1,
            bike_min: 200_000,
            car_min: 450_000,
            plane_min: 1_000_000,
            rocket_min: 2_000_000,
        }
    }
    /// Ensures thresholds are strictly monotonic and valid.
    pub fn sanitized(self) -> Self {
        let snail = self.snail_min.max(1);
        let bike = self.bike_min.max(snail + 1);
        let car = self.car_min.max(bike + 1);
        let plane = self.plane_min.max(car + 1);
        let rocket = self.rocket_min.max(plane + 1);
        Self {
            snail_min: snail,
            bike_min: bike,
            car_min: car,
            plane_min: plane,
            rocket_min: rocket,
        }
    }

    /// Classifies `tokens_per_min` into `(tier, tier_progress, overall_progress)`.
    /// - `tier_progress`: `0.0..=1.0` progress within the current tier band.
    /// - `overall_progress`: `0.0..=1.0` monotonic progress across all 6 tiers (0.0 for Idle, 1.0 at 2x Rocket).
    pub fn classify(self, tokens_per_min: f64) -> (SpeedTier, f32, f32) {
        let t = self.sanitized();
        if !tokens_per_min.is_finite() || tokens_per_min < t.snail_min as f64 {
            return (SpeedTier::Idle, 0.0, 0.0);
        }

        let lerp = |val: f64, lo: u64, hi: u64| -> f32 {
            if hi <= lo {
                return 1.0;
            }
            ((val - lo as f64) / (hi - lo) as f64).clamp(0.0, 1.0) as f32
        };

        let (tier, tier_prog, band_idx) = if tokens_per_min < t.bike_min as f64 {
            (SpeedTier::Snail, lerp(tokens_per_min, t.snail_min, t.bike_min), 0.0_f32)
        } else if tokens_per_min < t.car_min as f64 {
            (SpeedTier::Bike, lerp(tokens_per_min, t.bike_min, t.car_min), 1.0_f32)
        } else if tokens_per_min < t.plane_min as f64 {
            (SpeedTier::Car, lerp(tokens_per_min, t.car_min, t.plane_min), 2.0_f32)
        } else if tokens_per_min < t.rocket_min as f64 {
            (SpeedTier::Plane, lerp(tokens_per_min, t.plane_min, t.rocket_min), 3.0_f32)
        } else {
            let cap = t.rocket_min.saturating_mul(2);
            (SpeedTier::Rocket, lerp(tokens_per_min, t.rocket_min, cap), 4.0_f32)
        };

        // 5 active bands map onto (0.12 ..= 1.0) so Snail still shows a visible live ring arc.
        let overall = (0.12 + ((band_idx + tier_prog) / 5.0) * 0.88).clamp(0.0, 1.0);
        (tier, tier_prog, overall)
    }
}

/// Real-time continuous-time EWMA consumption rate for the floating orb & tray tooltip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RateSnapshot {
    pub tokens_per_min: f64,
    pub tokens_last_5m: u64,
    pub speed_tier: SpeedTier,
    /// Progress within the current `SpeedTier` (`0.0..=1.0`).
    pub tier_progress: f32,
    /// Monotonic overall ring sweep (`0.0..=1.0`).
    pub overall_progress: f32,
    pub active_model_name: Option<String>,
    pub active_provider: Option<Provider>,
    pub active_provider_color: u32,
    pub computed_at: DateTime<Utc>,
}

impl Default for RateSnapshot {
    fn default() -> Self {
        Self {
            tokens_per_min: 0.0,
            tokens_last_5m: 0,
            speed_tier: SpeedTier::Idle,
            tier_progress: 0.0,
            overall_progress: 0.0,
            active_model_name: None,
            active_provider: None,
            active_provider_color: SpeedTier::Idle.default_color_hex(),
            computed_at: Utc::now(),
        }
    }
}

/// Health state for an individual telemetry source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceHealth {
    Ok,
    Stale,
    Unavailable,
    Error,
}

fn default_true() -> bool {
    true
}

/// Sync status for one of the supported tools.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceStatus {
    pub tool: ToolSource,
    pub health: SourceHealth,
    pub message: Option<String>,
    pub event_count: u64,
    pub file_count: usize,
    pub last_updated: Option<DateTime<Utc>>,
    /// Whether this telemetry source is currently enabled in user settings.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Whether local logs / CLI data were detected on this machine for this source.
    #[serde(default)]
    pub detected: bool,
}

/// Complete immutable snapshot consumed by GPUI views and the Share PNG exporter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DashboardSnapshot {
    pub query: QueryFilter,
    pub total_tokens: u64,
    pub total_breakdown: TokenBreakdown,
    pub display_start_date: Option<NaiveDate>,
    pub display_end_date: Option<NaiveDate>,
    pub min_available_date: Option<NaiveDate>,
    pub max_available_date: Option<NaiveDate>,
    pub top_models: Vec<ModelRow>,
    pub other_models: OtherModelsSummary,
    pub all_models: Vec<ModelRow>,
    pub daily_buckets: Vec<DailyBucket>,
    #[serde(default)]
    pub monthly_buckets: Vec<MonthlyBucket>,
    /// Count of real days in `daily_buckets` with `total_tokens > 0`.
    #[serde(default)]
    pub active_days: usize,
    /// Inclusive calendar day span from `display_start_date` to `display_end_date`.
    #[serde(default)]
    pub span_days: usize,
    /// `Some((done_months, total_months))` while one-time per-day Cursor backfill is running;
    /// `None` once all completed past months are backfilled permanently on disk.
    #[serde(default)]
    pub cursor_backfill_progress: Option<(usize, usize)>,
    pub source_status: Vec<SourceStatus>,
    pub rate_snapshot: RateSnapshot,
    pub generated_at: DateTime<Utc>,
}

impl Default for DashboardSnapshot {
    fn default() -> Self {
        Self {
            query: QueryFilter::default(),
            total_tokens: 0,
            total_breakdown: TokenBreakdown::ZERO,
            display_start_date: None,
            display_end_date: None,
            min_available_date: None,
            max_available_date: None,
            top_models: Vec::new(),
            other_models: OtherModelsSummary::default(),
            all_models: Vec::new(),
            daily_buckets: Vec::new(),
            monthly_buckets: Vec::new(),
            active_days: 0,
            span_days: 0,
            cursor_backfill_progress: None,
            source_status: Vec::new(),
            rate_snapshot: RateSnapshot::default(),
            generated_at: Utc::now(),
        }
    }
}

impl DashboardSnapshot {
    pub fn formatted_total(&self) -> String {
        format_tokens_compact(self.total_tokens)
    }

    pub fn formatted_total_exact(&self) -> String {
        format_tokens_exact(self.total_tokens)
    }

    pub fn formatted_date_range(&self) -> String {
        format_date_range(self.display_start_date, self.display_end_date)
    }
}

/// Result returned after a local refresh pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RefreshSummary {
    pub files_scanned: usize,
    pub files_reparsed: usize,
    pub total_events: usize,
    pub elapsed_ms: u64,
}

// ============================================================================
// Formatting & Color Helpers
// ============================================================================

/// Compact K / M / B token formatter:
/// - `< 1_000`: exact integer (`0`, `842`)
/// - `1_000 .. 1_000_000`: 1 decimal K (`12.4K`, `847.6K`)
/// - `1_000_000 .. 1_000_000_000`: 1 decimal M (`847.6M`, `4.2M`)
/// - `1_000_000_000 .. 10_000_000_000`: 2 decimals B (`1.24B`)
/// - `>= 10_000_000_000`: 1 decimal B (`847.6B`)
pub fn format_tokens_compact(tokens: u64) -> String {
    const K: f64 = 1_000.0;
    const M: f64 = 1_000_000.0;
    const B: f64 = 1_000_000_000.0;

    if tokens >= 10_000_000_000 {
        format!("{:.1}B", tokens as f64 / B)
    } else if tokens >= 1_000_000_000 {
        format!("{:.2}B", tokens as f64 / B)
    } else if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / M)
    } else if tokens >= 1_000 {
        format!("{:.1}K", tokens as f64 / K)
    } else {
        tokens.to_string()
    }
}

/// Compact rate string for orb tooltip / tray title (e.g. `"0/m"`, `"184K/m"`, `"1.2M/m"`).
pub fn format_rate_compact(tokens_per_min: f64) -> String {
    if !tokens_per_min.is_finite() || tokens_per_min <= 0.5 {
        return "0/m".to_string();
    }
    let val = tokens_per_min.round() as u64;
    if val >= 1_000_000 {
        format!("{:.1}M/m", val as f64 / 1_000_000.0)
    } else if val >= 100_000 {
        format!("{:.0}K/m", val as f64 / 1_000.0)
    } else if val >= 1_000 {
        format!("{:.1}K/m", val as f64 / 1_000.0)
    } else {
        format!("{val}/m")
    }
}

/// Exact comma-separated integer formatter (e.g. `"847,612,340"`).
pub fn format_tokens_exact(tokens: u64) -> String {
    let s = tokens.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (s.len() - idx) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Percentage formatter matching the reference card (`37.3%`, `6.8%`, `<0.1%`, `0.0%`).
pub fn format_percentage(pct: f64) -> String {
    if !pct.is_finite() || pct <= 0.0 {
        "0.0%".to_string()
    } else if pct < 0.05 {
        "<0.1%".to_string()
    } else {
        format!("{pct:.1}%")
    }
}

/// Formats an inclusive date range in the clean card header style (e.g. `"Sep 28 → Dec 22"`).
pub fn format_date_range(start: Option<NaiveDate>, end: Option<NaiveDate>) -> String {
    match (start, end) {
        (Some(s), Some(e)) => {
            let (s, e) = if s <= e { (s, e) } else { (e, s) };
            if s == e {
                format_short_date(s, false)
            } else if s.year() == e.year() {
                format!(
                    "{} → {}",
                    format_short_date(s, false),
                    format_short_date(e, false)
                )
            } else {
                format!(
                    "{} → {}",
                    format_short_date(s, true),
                    format_short_date(e, true)
                )
            }
        }
        (Some(d), None) | (None, Some(d)) => format_short_date(d, false),
        (None, None) => "No data".to_string(),
    }
}

fn format_short_date(date: NaiveDate, include_year: bool) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let m = MONTHS[(date.month().saturating_sub(1) as usize).min(11)];
    if include_year {
        format!("{m} {}, {}", date.day(), date.year())
    } else {
        format!("{m} {}", date.day())
    }
}

/// Extracts `(r, g, b)` bytes from `0xRRGGBB`.
pub fn hex_to_rgb(hex: u32) -> (u8, u8, u8) {
    (
        ((hex >> 16) & 0xFF) as u8,
        ((hex >> 8) & 0xFF) as u8,
        (hex & 0xFF) as u8,
    )
}
