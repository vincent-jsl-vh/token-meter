use crate::data::cursor::is_multi_day_aggregate;
use crate::data::normalize::{
    agent_brand_palette, agent_model_key, format_agent_model_subtitle, normalize_model,
};
use crate::model::{
    DEFAULT_RATE_HALF_LIFE_SECS, DailyBucket, DailyModelSlice, DashboardSnapshot, MetricMode,
    ModelRow, MonthlyBucket, OtherModelsSummary, Provider, QueryFilter, RateSnapshot, SourceStatus,
    SpeedThresholds, SpeedTier, TokenBreakdown, ToolSource, ToolTokenShare, UsageEvent,
};
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const OTHER_COLOR_HEX: u32 = 0x6E737D;
const MAX_CONTINUOUS_DAYS: i64 = 800;
const MAX_CONTINUOUS_MONTHS: usize = 60;

struct ModelAccumulator {
    model_id: String,
    display_name: String,
    provider: Provider,
    primary_tool: ToolSource,
    breakdown: TokenBreakdown,
    event_count: u64,
    raw_models: BTreeSet<String>,
}

struct DayAccumulator {
    breakdown: TokenBreakdown,
    by_model: BTreeMap<String, u64>,
    total_tokens: u64,
}

/// Builds a complete `DashboardSnapshot` using the default 45s EWMA half-life.
pub fn build_snapshot(
    all_events: &[UsageEvent],
    filter: &QueryFilter,
    thresholds: SpeedThresholds,
    source_status: Vec<SourceStatus>,
    now: DateTime<Utc>,
    today: NaiveDate,
) -> DashboardSnapshot {
    build_snapshot_with_half_life(
        all_events,
        filter,
        thresholds,
        DEFAULT_RATE_HALF_LIFE_SECS as f64,
        source_status,
        now,
        today,
    )
}

/// Builds a complete `DashboardSnapshot` from normalized events, filter parameters, thresholds,
/// EWMA half-life, and per-tool health statuses.
pub fn build_snapshot_with_half_life(
    all_events: &[UsageEvent],
    filter: &QueryFilter,
    thresholds: SpeedThresholds,
    rate_half_life_secs: f64,
    source_status: Vec<SourceStatus>,
    now: DateTime<Utc>,
    today: NaiveDate,
) -> DashboardSnapshot {
    let mut min_available_date: Option<NaiveDate> = None;
    let mut max_available_date: Option<NaiveDate> = None;

    for ev in all_events {
        if let Some(tf) = filter.tool_filter
            && ev.tool != tf
        {
            continue;
        }
        if ev.breakdown.total_for(filter.metric_mode) == 0 {
            continue;
        }
        min_available_date = Some(match min_available_date {
            Some(cur) => cur.min(ev.local_date),
            None => ev.local_date,
        });
        max_available_date = Some(match max_available_date {
            Some(cur) => cur.max(ev.local_date),
            None => ev.local_date,
        });
    }

    let resolved_range = filter.date_range.resolve(today);
    let (display_start_date, display_end_date) = match resolved_range {
        Some((start, end)) => (Some(start), Some(end)),
        None => (min_available_date, max_available_date),
    };

    let mut total_breakdown = TokenBreakdown::ZERO;
    let mut models_map: HashMap<String, ModelAccumulator> = HashMap::new();
    let mut days_map: BTreeMap<NaiveDate, DayAccumulator> = BTreeMap::new();
    let mut months_map: BTreeMap<(i32, u32), DayAccumulator> = BTreeMap::new();

    for ev in all_events {
        if let Some(tf) = filter.tool_filter
            && ev.tool != tf
        {
            continue;
        }
        if let Some((start, end)) = resolved_range
            && (ev.local_date < start || ev.local_date > end)
        {
            continue;
        }

        let eff_tokens = ev.breakdown.total_for(filter.metric_mode);
        if eff_tokens == 0 {
            continue;
        }

        total_breakdown += ev.breakdown;
        let norm = normalize_model(&ev.raw_model, Some(ev.tool));
        let composite_id = agent_model_key(ev.tool, &norm.model_id);

        let acc = models_map
            .entry(composite_id.clone())
            .or_insert_with(|| ModelAccumulator {
                model_id: composite_id.clone(),
                display_name: norm.display_name.clone(),
                provider: norm.provider,
                primary_tool: ev.tool,
                breakdown: TokenBreakdown::ZERO,
                event_count: 0,
                raw_models: BTreeSet::new(),
            });
        acc.breakdown += ev.breakdown;
        acc.event_count += 1;
        if !ev.raw_model.is_empty() {
            acc.raw_models.insert(ev.raw_model.clone());
        }

        // Monthly buckets ALWAYS include every event in range (both daily-granular events AND
        // any not-yet-backfilled monthly Cursor slices) so Monthly Trend shows the complete year.
        let ym = (ev.local_date.year(), ev.local_date.month());
        let month_acc = months_map.entry(ym).or_insert_with(|| DayAccumulator {
            breakdown: TokenBreakdown::ZERO,
            by_model: BTreeMap::new(),
            total_tokens: 0,
        });
        month_acc.breakdown += ev.breakdown;
        month_acc.total_tokens = month_acc.total_tokens.saturating_add(eff_tokens);
        *month_acc.by_model.entry(composite_id.clone()).or_insert(0) += eff_tokens;

        // Keep multi-day aggregated Cursor RPC slices in period totals, model rows, and monthly
        // buckets, but omit them from single-day `daily_buckets` so an unbackfilled multi-day
        // slice never renders as a fake single-day needle on Daily Trend.
        if !is_multi_day_aggregate(ev) {
            let day = days_map
                .entry(ev.local_date)
                .or_insert_with(|| DayAccumulator {
                    breakdown: TokenBreakdown::ZERO,
                    by_model: BTreeMap::new(),
                    total_tokens: 0,
                });
            day.breakdown += ev.breakdown;
            day.total_tokens = day.total_tokens.saturating_add(eff_tokens);
            *day.by_model.entry(composite_id).or_insert(0) += eff_tokens;
        }
    }

    let total_tokens = total_breakdown.total_for(filter.metric_mode);

    let mut all_models: Vec<ModelRow> = models_map
        .into_values()
        .filter_map(|acc| {
            let tokens = acc.breakdown.total_for(filter.metric_mode);
            if tokens == 0 {
                return None;
            }
            let percentage = if total_tokens > 0 {
                (tokens as f64 / total_tokens as f64) * 100.0
            } else {
                0.0
            };

            let tool_shares = vec![ToolTokenShare {
                tool: acc.primary_tool,
                tokens,
                breakdown: acc.breakdown,
                event_count: acc.event_count,
            }];
            let subtitle = format_agent_model_subtitle(acc.primary_tool, acc.provider);

            Some(ModelRow {
                model_id: acc.model_id,
                display_name: acc.display_name,
                provider: acc.provider,
                primary_tool: acc.primary_tool,
                subtitle,
                color_hex: acc.primary_tool.brand_color_hex(),
                tokens,
                percentage,
                breakdown: acc.breakdown,
                tool_shares,
                raw_models: acc.raw_models.into_iter().collect(),
            })
        })
        .collect();

    all_models.sort_by(|a, b| {
        b.tokens
            .cmp(&a.tokens)
            .then_with(|| a.display_name.cmp(&b.display_name))
            .then_with(|| a.primary_tool.cmp(&b.primary_tool))
    });

    // Assign ordered luminous Agent-brand palette shades across ranked rows so multiple models
    // sharing the same Agent get crisp, high-contrast companion hues.
    assign_agent_brand_colors(&mut all_models);

    let top_len = all_models.len().min(5);
    let top_models = all_models[..top_len].to_vec();
    let other_list = all_models[top_len..].to_vec();
    let other_tokens: u64 = other_list
        .iter()
        .fold(0u64, |acc, m| acc.saturating_add(m.tokens));
    let other_pct = if total_tokens > 0 {
        (other_tokens as f64 / total_tokens as f64) * 100.0
    } else {
        0.0
    };
    let other_models = OtherModelsSummary {
        model_count: other_list.len(),
        models: other_list,
        tokens: other_tokens,
        percentage: other_pct,
        color_hex: OTHER_COLOR_HEX,
    };

    let (daily_start, daily_end) = if resolved_range.is_none() && !days_map.is_empty() {
        // For AllTime, span the continuous daily-granular timeline (avoiding months of empty
        // leading zeros when historical multi-day Cursor monthly aggregates predate local logs).
        (
            days_map.keys().next().copied(),
            days_map.keys().next_back().copied(),
        )
    } else {
        (display_start_date, display_end_date)
    };

    let daily_buckets = build_daily_buckets(&days_map, &top_models, daily_start, daily_end);
    let monthly_buckets = build_monthly_buckets(
        &months_map,
        &top_models,
        display_start_date,
        display_end_date,
    );
    let active_days = daily_buckets.iter().filter(|b| b.total_tokens > 0).count();
    let span_days = match (display_start_date, display_end_date) {
        (Some(s), Some(e)) => ((e - s).num_days().abs() + 1) as usize,
        (Some(_), None) | (None, Some(_)) => 1,
        (None, None) => 0,
    };

    let rate_snapshot = compute_rate_snapshot_with_half_life(
        all_events,
        filter.metric_mode,
        thresholds,
        rate_half_life_secs,
        now,
    );

    DashboardSnapshot {
        query: *filter,
        total_tokens,
        total_breakdown,
        display_start_date,
        display_end_date,
        min_available_date,
        max_available_date,
        top_models,
        other_models,
        all_models,
        daily_buckets,
        monthly_buckets,
        active_days,
        span_days,
        cursor_backfill_progress: None,
        source_status,
        rate_snapshot,
        generated_at: now,
    }
}

/// Computes the real-time continuous-time EWMA rate snapshot using the default 45s half-life.
pub fn compute_rate_snapshot(
    all_events: &[UsageEvent],
    metric_mode: MetricMode,
    thresholds: SpeedThresholds,
    now: DateTime<Utc>,
) -> RateSnapshot {
    compute_rate_snapshot_with_half_life(
        all_events,
        metric_mode,
        thresholds,
        DEFAULT_RATE_HALF_LIFE_SECS as f64,
        now,
    )
}

/// Computes the real-time continuous-time exponential moving average (EWMA) token rate snapshot:
///
/// - Time constant in minutes: `tau_min = (half_life_secs / 60.0) / ln(2)`
/// - Each local event at age `dt_secs >= 0` contributes:
///   `(tokens as f64) * 0.5_f64.powf(dt_secs / half_life_secs) / tau_min` tokens/min.
/// - Cutoff horizon: `(8.0 * half_life_secs).max(360.0)` seconds (weight `< 0.4%`), with a `+60s`
///   future clock-skew tolerance.
/// - Aggregated `ToolSource::Cursor` summaries are excluded because Cursor's RPC does not expose
///   real per-second event timestamps.
/// - `tokens_last_5m` continues reporting the exact 5-minute local token sum for compatibility.
pub fn compute_rate_snapshot_with_half_life(
    all_events: &[UsageEvent],
    metric_mode: MetricMode,
    thresholds: SpeedThresholds,
    half_life_secs: f64,
    now: DateTime<Utc>,
) -> RateSnapshot {
    let h_secs = if half_life_secs.is_finite() {
        half_life_secs.clamp(15.0, 300.0)
    } else {
        DEFAULT_RATE_HALF_LIFE_SECS as f64
    };
    let tau_min = (h_secs / 60.0) / std::f64::consts::LN_2;
    let horizon_secs = (8.0 * h_secs).max(360.0);
    let horizon_start = now - Duration::milliseconds((horizon_secs * 1000.0).round() as i64);
    let window_5m_start = now - Duration::minutes(5);
    let skew_cap = now + Duration::seconds(60);

    let mut ewma_tokens_per_min: f64 = 0.0;
    let mut tokens_last_5m: u64 = 0;
    let mut latest_ts: Option<DateTime<Utc>> = None;
    let mut latest_model: Option<(String, ToolSource)> = None;

    for ev in all_events {
        if ev.tool == ToolSource::Cursor {
            continue;
        }
        if ev.timestamp > skew_cap {
            continue;
        }
        let eff = ev.breakdown.total_for(metric_mode);
        if eff == 0 {
            continue;
        }
        if ev.timestamp >= window_5m_start {
            tokens_last_5m = tokens_last_5m.saturating_add(eff);
        }
        if ev.timestamp < horizon_start {
            continue;
        }

        let dt_secs = (now - ev.timestamp).num_milliseconds().max(0) as f64 / 1000.0;
        let weight = 0.5_f64.powf(dt_secs / h_secs);
        ewma_tokens_per_min += (eff as f64) * weight / tau_min;

        if latest_ts.is_none_or(|t| ev.timestamp >= t) {
            latest_ts = Some(ev.timestamp);
            latest_model = Some((ev.raw_model.clone(), ev.tool));
        }
    }

    let tokens_per_min = if !ewma_tokens_per_min.is_finite() || ewma_tokens_per_min < 1.0 {
        0.0
    } else {
        ewma_tokens_per_min
    };
    let (speed_tier, tier_progress, overall_progress) = thresholds.classify(tokens_per_min);

    let (active_model_name, active_provider, active_provider_color) =
        if speed_tier == SpeedTier::Idle {
            (None, None, SpeedTier::Idle.default_color_hex())
        } else if let Some((raw, tool)) = latest_model {
            let norm = normalize_model(&raw, Some(tool));
            (
                Some(norm.display_name),
                Some(norm.provider),
                tool.brand_color_hex(),
            )
        } else {
            (None, None, speed_tier.default_color_hex())
        };

    RateSnapshot {
        tokens_per_min,
        tokens_last_5m,
        speed_tier,
        tier_progress,
        overall_progress,
        active_model_name,
        active_provider,
        active_provider_color,
        computed_at: now,
    }
}

fn assign_agent_brand_colors(all_models: &mut [ModelRow]) {
    let mut per_agent_count: HashMap<ToolSource, usize> = HashMap::new();
    for row in all_models.iter_mut() {
        let palette = agent_brand_palette(row.primary_tool);
        let idx = per_agent_count.entry(row.primary_tool).or_insert(0);
        row.color_hex = palette[*idx % palette.len()];
        *idx += 1;
    }
}

fn build_daily_buckets(
    days_map: &BTreeMap<NaiveDate, DayAccumulator>,
    top_models: &[ModelRow],
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
) -> Vec<DailyBucket> {
    let top_lookup: Vec<(&str, &str, u32)> = top_models
        .iter()
        .map(|m| (m.model_id.as_str(), m.display_name.as_str(), m.color_hex))
        .collect();
    let top_ids: HashSet<&str> = top_lookup.iter().map(|(id, _, _)| *id).collect();

    let dates: Vec<NaiveDate> = match (start, end) {
        (Some(s), Some(e)) if s <= e && (e - s).num_days() <= MAX_CONTINUOUS_DAYS => {
            let mut v = Vec::with_capacity(((e - s).num_days() + 1) as usize);
            let mut cur = s;
            while cur <= e {
                v.push(cur);
                cur += Duration::days(1);
            }
            v
        }
        _ => days_map.keys().copied().collect(),
    };

    dates
        .into_iter()
        .map(|date| {
            if let Some(acc) = days_map.get(&date) {
                let slices = build_model_slices(&acc.by_model, &top_lookup, &top_ids);
                DailyBucket {
                    date,
                    total_tokens: acc.total_tokens,
                    breakdown: acc.breakdown,
                    by_model: acc.by_model.clone(),
                    slices,
                }
            } else {
                DailyBucket {
                    date,
                    total_tokens: 0,
                    breakdown: TokenBreakdown::ZERO,
                    by_model: BTreeMap::new(),
                    slices: Vec::new(),
                }
            }
        })
        .collect()
}

fn build_monthly_buckets(
    months_map: &BTreeMap<(i32, u32), DayAccumulator>,
    top_models: &[ModelRow],
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
) -> Vec<MonthlyBucket> {
    let top_lookup: Vec<(&str, &str, u32)> = top_models
        .iter()
        .map(|m| (m.model_id.as_str(), m.display_name.as_str(), m.color_hex))
        .collect();
    let top_ids: HashSet<&str> = top_lookup.iter().map(|(id, _, _)| *id).collect();

    let months: Vec<(i32, u32)> = match (start, end) {
        (Some(s), Some(e)) if s <= e => {
            let span_months = ((e.year() - s.year()) * 12 + (e.month() as i32 - s.month() as i32) + 1)
                .max(0) as usize;
            if span_months <= MAX_CONTINUOUS_MONTHS {
                let mut v = Vec::with_capacity(span_months);
                let mut y = s.year();
                let mut m = s.month();
                let end_ym = (e.year(), e.month());
                while (y, m) <= end_ym {
                    v.push((y, m));
                    if m == 12 {
                        y += 1;
                        m = 1;
                    } else {
                        m += 1;
                    }
                }
                v
            } else {
                months_map.keys().copied().collect()
            }
        }
        _ => months_map.keys().copied().collect(),
    };

    months
        .into_iter()
        .map(|(year, month)| {
            let label = format!("{:02}-{:02}", year.rem_euclid(100), month);
            if let Some(acc) = months_map.get(&(year, month)) {
                let slices = build_model_slices(&acc.by_model, &top_lookup, &top_ids);
                MonthlyBucket {
                    year,
                    month,
                    label,
                    total_tokens: acc.total_tokens,
                    breakdown: acc.breakdown,
                    by_model: acc.by_model.clone(),
                    slices,
                }
            } else {
                MonthlyBucket {
                    year,
                    month,
                    label,
                    total_tokens: 0,
                    breakdown: TokenBreakdown::ZERO,
                    by_model: BTreeMap::new(),
                    slices: Vec::new(),
                }
            }
        })
        .collect()
}

fn build_model_slices(
    by_model: &BTreeMap<String, u64>,
    top_lookup: &[(&str, &str, u32)],
    top_ids: &HashSet<&str>,
) -> Vec<DailyModelSlice> {
    let mut slices = Vec::with_capacity(top_lookup.len() + 1);
    for &(id, name, color) in top_lookup {
        if let Some(&tok) = by_model.get(id)
            && tok > 0
        {
            slices.push(DailyModelSlice {
                model_id: id.to_string(),
                display_name: name.to_string(),
                color_hex: color,
                tokens: tok,
                is_other: false,
            });
        }
    }
    let other_tok: u64 = by_model
        .iter()
        .filter(|(id, _)| !top_ids.contains(id.as_str()))
        .map(|(_, &v)| v)
        .fold(0u64, |a, b| a.saturating_add(b));
    if other_tok > 0 {
        slices.push(DailyModelSlice {
            model_id: "other".to_string(),
            display_name: "Other models".to_string(),
            color_hex: OTHER_COLOR_HEX,
            tokens: other_tok,
            is_other: true,
        });
    }
    slices
}
