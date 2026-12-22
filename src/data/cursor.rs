use crate::model::{SourceHealth, SourceStatus, TokenBreakdown, ToolSource, UsageEvent};
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone, Timelike, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration as StdDuration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const CURSOR_CACHE_SCHEMA_VERSION: u32 = 3;

/// Number of completed past calendar months queried & permanently cached on disk.
pub const COMPLETED_MONTHS_LOOKBACK: usize = 12;

/// Bounded worker concurrency for pruned week/day Cursor backfill (verified 0 rate-limit errors).
const BACKFILL_CONCURRENCY: usize = 4;

fn cache_io_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Sub-second nanosecond marker applied to multi-day aggregated Cursor RPC slices (`since < until`)
/// so `aggregate::build_snapshot` keeps their totals in Overview/AllTime model rows and monthly
/// trend buckets while excluding them from single-day `daily_buckets`.
pub const MULTI_DAY_AGGREGATE_MARKER_NANOS: u32 = 1;

pub fn mark_multi_day_aggregate(ev: &mut UsageEvent) {
    if let Some(ts) = ev.timestamp.with_nanosecond(MULTI_DAY_AGGREGATE_MARKER_NANOS) {
        ev.timestamp = ts;
    }
}

pub fn is_multi_day_aggregate(ev: &UsageEvent) -> bool {
    ev.tool == ToolSource::Cursor
        && ev.timestamp.nanosecond() == MULTI_DAY_AGGREGATE_MARKER_NANOS
}

/// Immutable cached aggregate for one completed past calendar month (e.g. `"2026-04"`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedCursorMonth {
    pub month_start: NaiveDate,
    pub month_end: NaiveDate,
    #[serde(default)]
    pub events: Vec<UsageEvent>,
}

/// On-disk Cursor cache saved at `<app_data_dir>/cursor_cache.json` (`schema_version = 3`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CursorCacheFile {
    pub schema_version: u32,
    pub fetched_at: DateTime<Utc>,
    pub cache_day: NaiveDate,
    /// Permanently cached completed past calendar months (`"YYYY-MM"` -> immutable month slice).
    #[serde(default)]
    pub completed_months: BTreeMap<String, CachedCursorMonth>,
    /// Exact first active Cursor date inside the earliest non-empty completed month.
    #[serde(default)]
    pub earliest_active_date: Option<NaiveDate>,
    /// Permanently cached real per-day Cursor events populated by one-time pruned backfill.
    /// These events are single-day granular (`!is_multi_day_aggregate`) and plot on Daily Trend.
    #[serde(default)]
    pub daily_history: BTreeMap<NaiveDate, Vec<UsageEvent>>,
    /// Completed past months (`"YYYY-MM"`) whose daily breakdown has finished permanently.
    /// Empty completed months are automatically included here with zero extra requests.
    #[serde(default)]
    pub backfilled_months: BTreeSet<String>,
    /// Current month prior days in `[month_start ..= today - 7d]` (cached per calendar day).
    #[serde(default)]
    pub current_month_earlier_events: Vec<UsageEvent>,
    /// Current month recent days in `[max(month_start, today - 6d) ..= today - 1d]` (cached per day).
    #[serde(default)]
    pub current_month_week_tail_events: Vec<UsageEvent>,
    /// Single-day slice `[today ..= today]` (refreshed every TTL).
    #[serde(default)]
    pub today_events: Vec<UsageEvent>,
    #[serde(default)]
    pub last_error: Option<String>,
}

impl CursorCacheFile {
    /// Automatically marks any empty completed months as backfilled so they require 0 extra calls.
    pub fn mark_empty_months_backfilled(&mut self) -> bool {
        let mut changed = false;
        for (key, month) in &self.completed_months {
            if month.events.is_empty() && self.backfilled_months.insert(key.clone()) {
                changed = true;
            }
        }
        changed
    }

    /// Returns `Some((done, total))` while completed past months still need per-day backfill,
    /// or `None` once every completed month is backfilled (or none are cached yet).
    pub fn backfill_progress(&self) -> Option<(usize, usize)> {
        let total = self.completed_months.len();
        if total == 0 {
            return None;
        }
        let done = self
            .completed_months
            .iter()
            .filter(|(k, m)| m.events.is_empty() || self.backfilled_months.contains(*k))
            .count();
        if done >= total {
            None
        } else {
            Some((done, total))
        }
    }

    /// Chronological list of non-empty completed months not yet backfilled into `daily_history`.
    pub fn pending_backfill_months(&self) -> Vec<(String, NaiveDate, NaiveDate)> {
        self.completed_months
            .iter()
            .filter(|(k, m)| !m.events.is_empty() && !self.backfilled_months.contains(*k))
            .map(|(k, m)| (k.clone(), m.month_start, m.month_end))
            .collect()
    }

    /// Flattens all non-overlapping Cursor slices into normalized `UsageEvent` records:
    /// - For any completed month already in `backfilled_months`, emits its real single-day
    ///   `daily_history` entries (`!is_multi_day_aggregate`) INSTEAD of `completed_months[ym]`
    ///   (guaranteeing ZERO double-counting and full daily bars across the whole year!).
    /// - For any completed month not yet backfilled, emits `completed_months[ym]` marked
    ///   `is_multi_day_aggregate` (contributing to Overview & Monthly Trend without faking a
    ///   single-day spike).
    /// - Emits current-month prior slices (multi-day marked) + single-day `today_events`.
    pub fn all_events(&self) -> Vec<UsageEvent> {
        let earliest_month_key: Option<&String> = self
            .completed_months
            .iter()
            .find(|(_, m)| !m.events.is_empty())
            .map(|(k, _)| k);

        let mut out = Vec::new();

        for (month_key, month) in &self.completed_months {
            if month.events.is_empty() {
                continue;
            }
            if self.backfilled_months.contains(month_key) {
                for (&day, day_events) in self
                    .daily_history
                    .range(month.month_start..=month.month_end)
                {
                    let day_ts = Utc
                        .from_utc_datetime(&day.and_hms_opt(0, 0, 0).expect("valid midnight"));
                    for ev in day_events {
                        let mut clean = ev.clone();
                        clean.local_date = day;
                        clean.timestamp = day_ts;
                        out.push(clean);
                    }
                }
                continue;
            }

            let stamp_date = if earliest_month_key.is_some_and(|k| k == month_key) {
                self.earliest_active_date
                    .filter(|&d| d >= month.month_start && d <= month.month_end)
                    .unwrap_or(month.month_start)
            } else {
                month.month_start
            };
            let stamp_ts = Utc
                .from_utc_datetime(&stamp_date.and_hms_opt(0, 0, 0).expect("valid midnight"));

            for ev in &month.events {
                let mut tagged = ev.clone();
                tagged.local_date = stamp_date;
                tagged.timestamp = stamp_ts;
                mark_multi_day_aggregate(&mut tagged);
                out.push(tagged);
            }
        }

        for slice in [
            &self.current_month_earlier_events,
            &self.current_month_week_tail_events,
        ] {
            for ev in slice {
                let mut tagged = ev.clone();
                mark_multi_day_aggregate(&mut tagged);
                out.push(tagged);
            }
        }

        // Single-day today slice keeps exact day timestamp (not multi-day aggregated).
        out.extend(self.today_events.iter().cloned());
        out
    }
}

/// Result returned by lock-free background Cursor refresh (`fetch_cursor_blocking`) or a monthly
/// daily-backfill step (`backfill_next_cursor_month_blocking`).
#[derive(Debug, Clone)]
pub struct CursorFetchResult {
    pub events: Vec<UsageEvent>,
    pub status: SourceStatus,
    pub fetched_at: DateTime<Utc>,
    pub backfill_progress: Option<(usize, usize)>,
}

/// Outcome of backfilling one completed past Cursor month into `daily_history`.
#[derive(Debug, Clone)]
pub struct CursorBackfillStep {
    pub month_key: String,
    pub days_with_usage: usize,
    pub events_added: usize,
    pub result: CursorFetchResult,
}

#[derive(Debug, Deserialize)]
struct CursorCliOutput {
    #[serde(default)]
    data: Vec<CursorDailyRow>,
    #[serde(default)]
    breakdown: Vec<CursorBreakdownRow>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CursorDailyRow {
    #[serde(default)]
    date: String,
    #[serde(default)]
    total_tokens: u64,
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CursorBreakdownRow {
    #[serde(default)]
    model: String,
    #[serde(default)]
    total_tokens: u64,
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

/// Loads previously cached Cursor data from disk without running any subprocess or network call.
/// Seamlessly upgrades `schema_version = 2` caches in-place to `v3` (preserving all permanently
/// cached completed months and `earliest_active_date`), while rejecting incompatible `v1` files.
pub fn load_cache(path: &Path) -> Option<CursorCacheFile> {
    let raw = fs::read_to_string(path).ok()?;
    let mut cache: CursorCacheFile = serde_json::from_str(&raw).ok()?;
    if cache.schema_version != CURSOR_CACHE_SCHEMA_VERSION && cache.schema_version != 2 {
        return None;
    }
    cache.schema_version = CURSOR_CACHE_SCHEMA_VERSION;
    cache.mark_empty_months_backfilled();
    Some(cache)
}

pub fn save_cache(path: &Path, cache: &CursorCacheFile) -> Result<(), String> {
    let _guard = cache_io_lock().lock().expect("cursor cache io lock poisoned");
    save_cache_unlocked(path, cache)
}

fn save_cache_unlocked(path: &Path, cache: &CursorCacheFile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create cursor cache dir failed: {e}"))?;
    }
    let json = serde_json::to_string_pretty(cache)
        .map_err(|e| format!("serialize cursor cache failed: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json).map_err(|e| format!("write temp cursor cache failed: {e}"))?;
    #[cfg(windows)]
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| format!("rename cursor cache failed: {e}"))?;
    Ok(())
}

/// Merges any newly backfilled daily history from the latest on-disk cache into `cache`
/// before saving, preventing a concurrent TTL refresh from clobbering background backfill progress.
fn save_cache_merging_backfill(path: &Path, cache: &mut CursorCacheFile) -> Result<(), String> {
    let _guard = cache_io_lock().lock().expect("cursor cache io lock poisoned");
    if let Some(latest) = load_cache(path) {
        for (day, evs) in latest.daily_history {
            cache.daily_history.entry(day).or_insert(evs);
        }
        for ym in latest.backfilled_months {
            cache.backfilled_months.insert(ym);
        }
        if let Some(d) = latest.earliest_active_date {
            cache.earliest_active_date = Some(match cache.earliest_active_date {
                Some(cur) => cur.min(d),
                None => d,
            });
        }
    }
    cache.mark_empty_months_backfilled();
    save_cache_unlocked(path, cache)
}

/// Builds a `CursorFetchResult` immediately from on-disk cache (zero blocking).
pub fn load_cached_result(cache_path: &Path, ttl_secs: u64) -> CursorFetchResult {
    let now = Utc::now();
    if let Some(cache) = load_cache(cache_path) {
        let events = cache.all_events();
        let backfill_progress = cache.backfill_progress();
        let age = now
            .signed_duration_since(cache.fetched_at)
            .num_seconds()
            .max(0) as u64;
        let health = if cache.last_error.is_some() {
            SourceHealth::Stale
        } else if ttl_secs == 0 {
            SourceHealth::Ok
        } else if age > ttl_secs.saturating_mul(2) {
            SourceHealth::Stale
        } else {
            SourceHealth::Ok
        };
        let status = SourceStatus {
            tool: ToolSource::Cursor,
            health,
            message: cache.last_error,
            event_count: events.len() as u64,
            file_count: 1,
            last_updated: Some(cache.fetched_at),
            enabled: true,
            detected: true,
        };
        CursorFetchResult {
            events,
            status,
            fetched_at: cache.fetched_at,
            backfill_progress,
        }
    } else {
        let detected = cache_path.is_file() || is_cli_available();
        CursorFetchResult {
            events: Vec::new(),
            status: SourceStatus {
                tool: ToolSource::Cursor,
                health: SourceHealth::Stale,
                message: Some("Waiting for background Cursor sync".to_string()),
                event_count: 0,
                file_count: 0,
                last_updated: None,
                enabled: true,
                detected,
            },
            fetched_at: DateTime::<Utc>::UNIX_EPOCH,
            backfill_progress: None,
        }
    }
}

/// Returns the `count` completed calendar months immediately preceding `today`'s month,
/// ordered chronologically from oldest to newest as `(key "YYYY-MM", first_day, last_day)`.
pub fn completed_past_months(
    today: NaiveDate,
    count: usize,
) -> Vec<(String, NaiveDate, NaiveDate)> {
    let mut year = today.year();
    let mut month = today.month() as i32;
    let mut out = Vec::with_capacity(count);

    for _ in 0..count {
        month -= 1;
        if month == 0 {
            month = 12;
            year -= 1;
        }
        let start = NaiveDate::from_ymd_opt(year, month as u32, 1).expect("valid month start");
        let (next_y, next_m) = if month == 12 {
            (year + 1, 1u32)
        } else {
            (year, (month + 1) as u32)
        };
        let next_start = NaiveDate::from_ymd_opt(next_y, next_m, 1).expect("valid next month");
        let end = next_start - Duration::days(1);
        out.push((format!("{year:04}-{month:02}"), start, end));
    }

    out.reverse();
    out
}

/// Partitions an inclusive calendar range `[month_start ..= month_end]` into contiguous 7-day
/// inclusive week chunks for pruned week -> day subdivision.
pub fn week_chunks_for_month(
    month_start: NaiveDate,
    month_end: NaiveDate,
) -> Vec<(NaiveDate, NaiveDate)> {
    let mut chunks = Vec::with_capacity(5);
    let mut cur = month_start;
    while cur <= month_end {
        let end = (cur + Duration::days(6)).min(month_end);
        chunks.push((cur, end));
        cur = end + Duration::days(1);
    }
    chunks
}

/// Splits the completed days of `today`'s current month (strictly before `today`) into up to two
/// non-overlapping slices so `Today`, `Last7Days`, and `ThisMonth` stay accurate:
/// - `earlier`: `[month_start ..= today - 7d]` (when `today.day() > 7`)
/// - `week_tail`: `[max(month_start, today - 6d) ..= today - 1d]` (when `today.day() > 1`)
pub fn current_month_prior_ranges(
    today: NaiveDate,
) -> (Option<(NaiveDate, NaiveDate)>, Option<(NaiveDate, NaiveDate)>) {
    let month_start = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today);
    if today <= month_start {
        return (None, None);
    }
    let yesterday = today - Duration::days(1);
    let week_start = (today - Duration::days(6)).max(month_start);
    let week_tail = Some((week_start, yesterday));
    let earlier = if week_start > month_start {
        Some((month_start, week_start - Duration::days(1)))
    } else {
        None
    };
    (earlier, week_tail)
}

/// Runs `cursor-usage` CLI on a background thread (lock-free) with strict per-call timeout and
/// graceful fallback to the existing disk cache on any error, timeout, or missing CLI.
///
/// Preserves all permanently cached `completed_months`, `earliest_active_date`, `daily_history`,
/// and `backfilled_months` across refreshes.
pub fn fetch_cursor_blocking(cache_path: &Path, timeout_secs: u64) -> CursorFetchResult {
    let now = Utc::now();
    let today = Local::now().date_naive();
    let existing = load_cache(cache_path);
    let per_call_timeout = StdDuration::from_secs(timeout_secs.clamp(8, 45));

    let same_day = existing.as_ref().is_some_and(|c| c.cache_day == today);
    let mut completed_months = existing
        .as_ref()
        .map(|c| c.completed_months.clone())
        .unwrap_or_default();
    let mut earliest_active_date = existing.as_ref().and_then(|c| c.earliest_active_date);
    let daily_history = existing
        .as_ref()
        .map(|c| c.daily_history.clone())
        .unwrap_or_default();
    let mut backfilled_months = existing
        .as_ref()
        .map(|c| c.backfilled_months.clone())
        .unwrap_or_default();

    let target_months = completed_past_months(today, COMPLETED_MONTHS_LOOKBACK);
    let missing_months: Vec<(String, NaiveDate, NaiveDate)> = target_months
        .iter()
        .filter(|(k, _, _)| !completed_months.contains_key(k))
        .cloned()
        .collect();

    let (earlier_range, week_tail_range) = current_month_prior_ranges(today);
    let need_current_prior = !same_day;

    #[derive(Clone)]
    enum SliceJob {
        CompletedMonth(String, NaiveDate, NaiveDate),
        CurrentEarlier(NaiveDate, NaiveDate),
        CurrentWeekTail(NaiveDate, NaiveDate),
        Today(NaiveDate),
    }

    let mut jobs: Vec<SliceJob> = Vec::new();
    for (key, start, end) in missing_months {
        jobs.push(SliceJob::CompletedMonth(key, start, end));
    }
    if need_current_prior {
        if let Some((s, e)) = earlier_range {
            jobs.push(SliceJob::CurrentEarlier(s, e));
        }
        if let Some((s, e)) = week_tail_range {
            jobs.push(SliceJob::CurrentWeekTail(s, e));
        }
    }
    jobs.push(SliceJob::Today(today));

    let worker_count = jobs.len().clamp(1, 6);
    let queue = Mutex::new(jobs.into_iter());
    let results: Mutex<Vec<(SliceJob, Result<Vec<UsageEvent>, String>)>> = Mutex::new(Vec::new());

    thread::scope(|s| {
        for _ in 0..worker_count {
            let queue_ref = &queue;
            let results_ref = &results;
            s.spawn(move || loop {
                let job = {
                    let mut q = queue_ref.lock().expect("cursor job queue poisoned");
                    q.next()
                };
                let Some(job) = job else {
                    break;
                };
                let res = match &job {
                    SliceJob::CompletedMonth(_, start, end) => {
                        run_cursor_inclusive_slice(*start, *end, per_call_timeout)
                    }
                    SliceJob::CurrentEarlier(start, end) => {
                        run_cursor_inclusive_slice(*start, *end, per_call_timeout)
                    }
                    SliceJob::CurrentWeekTail(start, end) => {
                        run_cursor_inclusive_slice(*start, *end, per_call_timeout)
                    }
                    SliceJob::Today(day) => run_cursor_inclusive_slice(*day, *day, per_call_timeout),
                };
                results_ref
                    .lock()
                    .expect("cursor results mutex poisoned")
                    .push((job, res));
            });
        }
    });

    let finished = results.into_inner().unwrap_or_default();
    let mut any_ok = false;
    let mut errors: Vec<String> = Vec::new();

    let mut today_events = existing
        .as_ref()
        .map(|c| c.today_events.clone())
        .unwrap_or_default();
    let mut current_month_earlier_events = if need_current_prior && earlier_range.is_none() {
        Vec::new()
    } else {
        existing
            .as_ref()
            .map(|c| c.current_month_earlier_events.clone())
            .unwrap_or_default()
    };
    let mut current_month_week_tail_events = if need_current_prior && week_tail_range.is_none() {
        Vec::new()
    } else {
        existing
            .as_ref()
            .map(|c| c.current_month_week_tail_events.clone())
            .unwrap_or_default()
    };

    for (job, res) in finished {
        match (job, res) {
            (SliceJob::CompletedMonth(key, month_start, month_end), Ok(events)) => {
                any_ok = true;
                if events.is_empty() {
                    backfilled_months.insert(key.clone());
                }
                completed_months.insert(
                    key,
                    CachedCursorMonth {
                        month_start,
                        month_end,
                        events,
                    },
                );
            }
            (SliceJob::CurrentEarlier(_, _), Ok(events)) => {
                any_ok = true;
                current_month_earlier_events = events;
            }
            (SliceJob::CurrentWeekTail(_, _), Ok(events)) => {
                any_ok = true;
                current_month_week_tail_events = events;
            }
            (SliceJob::Today(_), Ok(events)) => {
                any_ok = true;
                today_events = events;
            }
            (_, Err(e)) => {
                errors.push(e);
            }
        }
    }

    let err_summary = errors.first().cloned();

    // Persist completed months before running the one-time binary search so progress survives exit.
    if any_ok {
        let updated_day = if errors.is_empty() {
            today
        } else {
            existing.as_ref().map(|c| c.cache_day).unwrap_or(today)
        };
        let mut pre_cache = CursorCacheFile {
            schema_version: CURSOR_CACHE_SCHEMA_VERSION,
            fetched_at: now,
            cache_day: updated_day,
            completed_months: completed_months.clone(),
            earliest_active_date,
            daily_history: daily_history.clone(),
            backfilled_months: backfilled_months.clone(),
            current_month_earlier_events: current_month_earlier_events.clone(),
            current_month_week_tail_events: current_month_week_tail_events.clone(),
            today_events: today_events.clone(),
            last_error: err_summary.clone(),
        };
        pre_cache.mark_empty_months_backfilled();
        let _ = save_cache_merging_backfill(cache_path, &mut pre_cache);
    }

    // One-time binary search (~5 calls) to pinpoint the exact first active Cursor date in the
    // earliest non-empty completed month. Cached permanently in `earliest_active_date`.
    if any_ok
        && let Some((_, earliest_month)) = completed_months
            .iter()
            .find(|(_, m)| !m.events.is_empty())
    {
        let valid_cached = earliest_active_date.is_some_and(|d| {
            d >= earliest_month.month_start && d <= earliest_month.month_end
        });
        if !valid_cached
            && let Some(found) = binary_search_first_active_date(
                earliest_month.month_start,
                earliest_month.month_end,
                |s, e| {
                    run_cursor_inclusive_slice(s, e, per_call_timeout)
                        .map(|evs| evs.iter().any(|ev| !ev.breakdown.is_zero()))
                },
            )
        {
            earliest_active_date = Some(found);
        }
    }

    if any_ok {
        let updated_day = if errors.is_empty() {
            today
        } else {
            existing.as_ref().map(|c| c.cache_day).unwrap_or(today)
        };
        let mut cache = CursorCacheFile {
            schema_version: CURSOR_CACHE_SCHEMA_VERSION,
            fetched_at: now,
            cache_day: updated_day,
            completed_months,
            earliest_active_date,
            daily_history,
            backfilled_months,
            current_month_earlier_events,
            current_month_week_tail_events,
            today_events,
            last_error: err_summary.clone(),
        };
        cache.mark_empty_months_backfilled();
        let _ = save_cache_merging_backfill(cache_path, &mut cache);
        let events = cache.all_events();
        let backfill_progress = cache.backfill_progress();
        let health = if err_summary.is_some() {
            SourceHealth::Stale
        } else {
            SourceHealth::Ok
        };
        return CursorFetchResult {
            status: SourceStatus {
                tool: ToolSource::Cursor,
                health,
                message: err_summary,
                event_count: events.len() as u64,
                file_count: 1,
                last_updated: Some(now),
                enabled: true,
                detected: true,
            },
            events,
            fetched_at: now,
            backfill_progress,
        };
    }

    // Complete failure: fall back cleanly to previous cache if available.
    if let Some(prev_cache) = existing {
        let events = prev_cache.all_events();
        let backfill_progress = prev_cache.backfill_progress();
        return CursorFetchResult {
            status: SourceStatus {
                tool: ToolSource::Cursor,
                health: SourceHealth::Stale,
                message: err_summary,
                event_count: events.len() as u64,
                file_count: 1,
                last_updated: Some(prev_cache.fetched_at),
                enabled: true,
                detected: true,
            },
            events,
            fetched_at: now,
            backfill_progress,
        };
    }

    let health = if err_summary
        .as_deref()
        .is_some_and(|m| m.contains("not found") || m.contains("cannot find"))
    {
        SourceHealth::Unavailable
    } else {
        SourceHealth::Error
    };
    CursorFetchResult {
        events: Vec::new(),
        status: SourceStatus {
            tool: ToolSource::Cursor,
            health,
            message: err_summary,
            event_count: 0,
            file_count: 0,
            last_updated: None,
            enabled: true,
            detected: is_cli_available(),
        },
        fetched_at: now,
        backfill_progress: None,
    }
}

/// Resumable, pruned, one-time per-day backfill for ONE pending non-empty completed month.
///
/// Strategy:
/// 1. Splits `[month_start ..= month_end]` into 7-day week chunks queried at concurrency 4
///    (retrying once on transient failure).
/// 2. Prunes every week that returns 0 tokens (skipping all 7 daily queries!).
/// 3. Queries each single day `[d, d + 1d)` of non-empty weeks at concurrency 4 (retry once).
/// 4. Atomically persists `cursor_cache.json` (`schema_version = 3`) immediately after the month
///    completes so progress is permanent forever and future startups require 0 network calls.
///
/// Returns `Ok(Some(step))` when one month was backfilled, or `Ok(None)` when all completed
/// months are already backfilled (or cache is not yet initialized).
pub fn backfill_next_cursor_month_blocking(
    cache_path: &Path,
    timeout_secs: u64,
) -> Result<Option<CursorBackfillStep>, String> {
    let Some(mut cache) = load_cache(cache_path) else {
        return Ok(None);
    };

    let auto_marked = cache.mark_empty_months_backfilled();
    let pending = cache.pending_backfill_months();
    let Some((month_key, month_start, month_end)) = pending.into_iter().next() else {
        if auto_marked {
            let _ = save_cache(cache_path, &cache);
        }
        return Ok(None);
    };

    let per_call_timeout = StdDuration::from_secs(timeout_secs.clamp(8, 45));
    let day_map = backfill_month_parallel(month_start, month_end, per_call_timeout)?;

    // Replace any existing daily entries inside this month and mark permanently backfilled.
    let stale_days: Vec<NaiveDate> = cache
        .daily_history
        .range(month_start..=month_end)
        .map(|(&d, _)| d)
        .collect();
    for d in stale_days {
        cache.daily_history.remove(&d);
    }

    let mut days_with_usage = 0usize;
    let mut events_added = 0usize;
    for (day, evs) in day_map {
        if !evs.is_empty() {
            days_with_usage += 1;
            events_added += evs.len();
            cache.daily_history.insert(day, evs);
        }
    }

    cache.backfilled_months.insert(month_key.clone());
    if let Some(&first_daily) = cache.daily_history.keys().next() {
        cache.earliest_active_date = Some(match cache.earliest_active_date {
            Some(prev) => prev.min(first_daily),
            None => first_daily,
        });
    }

    let now = Utc::now();
    cache.schema_version = CURSOR_CACHE_SCHEMA_VERSION;
    cache.fetched_at = now;
    save_cache(cache_path, &cache)?;

    let events = cache.all_events();
    let backfill_progress = cache.backfill_progress();
    let result = CursorFetchResult {
        status: SourceStatus {
            tool: ToolSource::Cursor,
            health: SourceHealth::Ok,
            message: cache.last_error.clone(),
            event_count: events.len() as u64,
            file_count: 1,
            last_updated: Some(now),
            enabled: true,
            detected: true,
        },
        events,
        fetched_at: now,
        backfill_progress,
    };

    Ok(Some(CursorBackfillStep {
        month_key,
        days_with_usage,
        events_added,
        result,
    }))
}

fn backfill_month_parallel(
    month_start: NaiveDate,
    month_end: NaiveDate,
    per_call_timeout: StdDuration,
) -> Result<BTreeMap<NaiveDate, Vec<UsageEvent>>, String> {
    let weeks = week_chunks_for_month(month_start, month_end);
    let week_results = run_parallel_slice_queries(&weeks, BACKFILL_CONCURRENCY, per_call_timeout)?;

    let mut candidate_days: Vec<(NaiveDate, NaiveDate)> = Vec::new();
    for ((w_start, w_end), evs) in week_results {
        if evs.iter().all(|e| e.breakdown.is_zero()) {
            continue;
        }
        let mut d = w_start;
        while d <= w_end {
            candidate_days.push((d, d));
            d += Duration::days(1);
        }
    }

    if candidate_days.is_empty() {
        return Ok(BTreeMap::new());
    }

    let day_results =
        run_parallel_slice_queries(&candidate_days, BACKFILL_CONCURRENCY, per_call_timeout)?;
    let mut day_map: BTreeMap<NaiveDate, Vec<UsageEvent>> = BTreeMap::new();

    for ((day, _), mut evs) in day_results {
        let day_ts = Utc.from_utc_datetime(&day.and_hms_opt(0, 0, 0).expect("valid midnight"));
        evs.retain(|e| !e.breakdown.is_zero());
        for ev in &mut evs {
            ev.local_date = day;
            ev.timestamp = day_ts;
        }
        if !evs.is_empty() {
            day_map.insert(day, evs);
        }
    }

    Ok(day_map)
}

/// Pure pruned week -> day subdivision helper (injectable fetcher for deterministic unit testing).
pub fn backfill_month_pruned_with<F>(
    month_start: NaiveDate,
    month_end: NaiveDate,
    mut fetch_slice: F,
) -> Result<BTreeMap<NaiveDate, Vec<UsageEvent>>, String>
where
    F: FnMut(NaiveDate, NaiveDate) -> Result<Vec<UsageEvent>, String>,
{
    let mut out: BTreeMap<NaiveDate, Vec<UsageEvent>> = BTreeMap::new();
    for (w_start, w_end) in week_chunks_for_month(month_start, month_end) {
        let week_evs = fetch_slice(w_start, w_end)?;
        if week_evs.iter().all(|e| e.breakdown.is_zero()) {
            continue;
        }
        let mut d = w_start;
        while d <= w_end {
            let mut evs = fetch_slice(d, d)?;
            let day_ts = Utc.from_utc_datetime(&d.and_hms_opt(0, 0, 0).expect("valid midnight"));
            evs.retain(|e| !e.breakdown.is_zero());
            for ev in &mut evs {
                ev.local_date = d;
                ev.timestamp = day_ts;
            }
            if !evs.is_empty() {
                out.insert(d, evs);
            }
            d += Duration::days(1);
        }
    }
    Ok(out)
}

fn run_parallel_slice_queries(
    slices: &[(NaiveDate, NaiveDate)],
    max_workers: usize,
    per_call_timeout: StdDuration,
) -> Result<Vec<((NaiveDate, NaiveDate), Vec<UsageEvent>)>, String> {
    if slices.is_empty() {
        return Ok(Vec::new());
    }
    let worker_count = slices.len().clamp(1, max_workers.max(1));
    let queue = Mutex::new(slices.iter().copied());
    let outputs: Mutex<Vec<((NaiveDate, NaiveDate), Result<Vec<UsageEvent>, String>)>> =
        Mutex::new(Vec::with_capacity(slices.len()));

    thread::scope(|s| {
        for _ in 0..worker_count {
            let queue_ref = &queue;
            let outputs_ref = &outputs;
            s.spawn(move || loop {
                let item = {
                    let mut q = queue_ref.lock().expect("cursor slice queue poisoned");
                    q.next()
                };
                let Some((since, until)) = item else {
                    break;
                };
                let res = run_cursor_inclusive_slice_with_retry(since, until, per_call_timeout);
                outputs_ref
                    .lock()
                    .expect("cursor slice outputs poisoned")
                    .push(((since, until), res));
            });
        }
    });

    let mut finished = outputs.into_inner().unwrap_or_default();
    finished.sort_by_key(|((s, e), _)| (*s, *e));
    let mut ok_list = Vec::with_capacity(finished.len());
    for (range, res) in finished {
        ok_list.push((range, res?));
    }
    Ok(ok_list)
}

fn run_cursor_inclusive_slice_with_retry(
    since_inclusive: NaiveDate,
    until_inclusive: NaiveDate,
    timeout: StdDuration,
) -> Result<Vec<UsageEvent>, String> {
    match run_cursor_inclusive_slice(since_inclusive, until_inclusive, timeout) {
        Ok(v) => Ok(v),
        Err(_) => {
            thread::sleep(StdDuration::from_millis(350));
            run_cursor_inclusive_slice(since_inclusive, until_inclusive, timeout)
        }
    }
}

/// Binary searches `[month_start ..= month_end]` (~5 steps for a 31-day month) using a predicate
/// `has_usage(since_inclusive, until_inclusive)` to pinpoint the exact earliest active calendar day.
pub fn binary_search_first_active_date<F>(
    month_start: NaiveDate,
    month_end: NaiveDate,
    mut has_usage: F,
) -> Option<NaiveDate>
where
    F: FnMut(NaiveDate, NaiveDate) -> Result<bool, String>,
{
    if month_start > month_end {
        return None;
    }
    let mut lo = month_start;
    let mut hi = month_end;
    while lo < hi {
        let span = (hi - lo).num_days();
        let mid = lo + Duration::days(span / 2);
        match has_usage(month_start, mid) {
            Ok(true) => hi = mid,
            Ok(false) => lo = mid + Duration::days(1),
            Err(_) => return None,
        }
    }
    Some(lo)
}

/// Queries an inclusive calendar date range `[since_inclusive ..= until_inclusive]` by passing
/// half-open UTC bounds `--since <since_inclusive> --until <until_inclusive + 1 day>` to
/// `cursor-usage` (matching `cursor-usage`'s `YYYY-MM-DDT00:00:00Z` parser with zero last-day loss).
fn run_cursor_inclusive_slice(
    since_inclusive: NaiveDate,
    until_inclusive: NaiveDate,
    timeout: StdDuration,
) -> Result<Vec<UsageEvent>, String> {
    let until_exclusive = until_inclusive + Duration::days(1);
    let since_str = since_inclusive.format("%Y-%m-%d").to_string();
    let until_str = until_exclusive.format("%Y-%m-%d").to_string();
    let stdout = exec_cursor_cli(
        &[
            "daily",
            "--since",
            &since_str,
            "--until",
            &until_str,
            "--breakdown",
            "--json",
        ],
        timeout,
    )?;
    parse_cursor_cli_json(&stdout, since_inclusive, until_inclusive)
}

/// Returns true if the `cursor-usage` CLI binary is discoverable on this machine.
pub fn is_cli_available() -> bool {
    resolve_cursor_cmd().is_some()
}

#[cfg(windows)]
fn resolve_cursor_cmd() -> Option<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for candidate in ["cursor-usage.cmd", "cursor-usage.exe", "cursor-usage"] {
                let p = dir.join(candidate);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    let nvm_default = PathBuf::from(r"C:\nvm4w\nodejs\cursor-usage.cmd");
    if nvm_default.is_file() {
        return Some(nvm_default);
    }
    None
}

#[cfg(unix)]
fn resolve_cursor_cmd() -> Option<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let p = dir.join("cursor-usage");
            if p.is_file() {
                return Some(p);
            }
        }
    }

    for static_path in [
        "/opt/homebrew/bin/cursor-usage",
        "/usr/local/bin/cursor-usage",
    ] {
        let p = PathBuf::from(static_path);
        if p.is_file() {
            return Some(p);
        }
    }

    if let Some(home) = crate::data::home_dir() {
        for rel in [
            ".local/bin/cursor-usage",
            ".npm-global/bin/cursor-usage",
            ".volta/bin/cursor-usage",
        ] {
            let p = home.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
        let nvm_dir = home.join(".nvm").join("versions").join("node");
        if let Ok(entries) = fs::read_dir(&nvm_dir) {
            let mut candidates: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path().join("bin").join("cursor-usage"))
                .filter(|p| p.is_file())
                .collect();
            candidates.sort();
            if let Some(latest) = candidates.pop() {
                return Some(latest);
            }
        }
    }
    None
}

#[cfg(not(any(windows, unix)))]
fn resolve_cursor_cmd() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn build_cursor_command(args: &[&str]) -> Command {
    let mut cmd = if let Some(bin) = resolve_cursor_cmd() {
        if bin
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
        {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(bin);
            c.args(args);
            c
        } else {
            let mut c = Command::new(bin);
            c.args(args);
            c
        }
    } else {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg("cursor-usage");
        c.args(args);
        c
    };
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

#[cfg(not(windows))]
fn build_cursor_command(args: &[&str]) -> Command {
    let mut cmd = match resolve_cursor_cmd() {
        Some(bin) => Command::new(bin),
        None => Command::new("cursor-usage"),
    };
    cmd.args(args);
    cmd
}

fn exec_cursor_cli(args: &[&str], timeout: StdDuration) -> Result<String, String> {
    let mut cmd = build_cursor_command(args);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn cursor-usage failed: {e}"))?;

    let mut stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| "cursor-usage stdout pipe unavailable".to_string())?;
    let mut stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| "cursor-usage stderr pipe unavailable".to_string())?;

    let stdout_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let stderr_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(format!(
                        "cursor-usage timed out after {}s",
                        timeout.as_secs()
                    ));
                }
                thread::sleep(StdDuration::from_millis(50));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("cursor-usage wait failed: {e}"));
            }
        }
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();

    if !status.success() {
        let detail = if !stderr.trim().is_empty() {
            stderr.trim().lines().next().unwrap_or("CLI error").to_string()
        } else if !stdout.trim().is_empty() {
            stdout.trim().lines().next().unwrap_or("CLI error").to_string()
        } else {
            format!("exit status {status}")
        };
        return Err(format!("cursor-usage failed: {detail}"));
    }

    Ok(stdout)
}

/// Parses `cursor-usage daily --breakdown --json` stdout into `UsageEvent` records stamped within
/// `[since ..= until]`.
pub fn parse_cursor_cli_json(
    stdout: &str,
    since: NaiveDate,
    until: NaiveDate,
) -> Result<Vec<UsageEvent>, String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() || trimmed.contains("No usage events found") {
        return Ok(Vec::new());
    }

    let json_slice = match (trimmed.find('{'), trimmed.rfind('}')) {
        (Some(start), Some(end)) if end >= start => &trimmed[start..=end],
        _ => {
            return Err("cursor-usage did not return JSON output".to_string());
        }
    };

    let parsed: CursorCliOutput = serde_json::from_str(json_slice)
        .map_err(|e| format!("parse cursor-usage JSON failed: {e}"))?;

    // Determine representative date inside [since ..= until] (never exceeding `until`).
    let stamp_date = parsed
        .data
        .iter()
        .filter_map(|row| NaiveDate::parse_from_str(row.date.trim(), "%Y-%m-%d").ok())
        .filter(|&d| d >= since && d <= until)
        .max()
        .unwrap_or(until);

    let stamp_ts = Utc
        .from_utc_datetime(&stamp_date.and_hms_opt(0, 0, 0).expect("valid midnight"));
    let is_multi_day_slice = since < until;

    let mut events = Vec::new();

    if !parsed.breakdown.is_empty() {
        for row in parsed.breakdown {
            let input = row.input_tokens;
            let output = row.output_tokens;
            let cache_read = row
                .total_tokens
                .saturating_sub(input.saturating_add(output));
            let breakdown = TokenBreakdown::new(input, output, cache_read, 0);
            if breakdown.is_zero() {
                continue;
            }
            let model = if row.model.trim().is_empty() {
                "default".to_string()
            } else {
                row.model.trim().to_string()
            };
            let mut ev = UsageEvent {
                timestamp: stamp_ts,
                local_date: stamp_date,
                tool: ToolSource::Cursor,
                raw_model: model,
                breakdown,
            };
            if is_multi_day_slice {
                mark_multi_day_aggregate(&mut ev);
            }
            events.push(ev);
        }
        return Ok(events);
    }

    // Fallback when breakdown was not emitted: convert `data` daily rows directly.
    for row in parsed.data {
        let date = NaiveDate::parse_from_str(row.date.trim(), "%Y-%m-%d")
            .ok()
            .map(|d| d.clamp(since, until))
            .unwrap_or(stamp_date);
        let ts = Utc.from_utc_datetime(&date.and_hms_opt(0, 0, 0).expect("valid midnight"));
        let input = row.input_tokens;
        let output = row.output_tokens;
        let cache_read = row
            .total_tokens
            .saturating_sub(input.saturating_add(output));
        let breakdown = TokenBreakdown::new(input, output, cache_read, 0);
        if breakdown.is_zero() {
            continue;
        }
        events.push(UsageEvent {
            timestamp: ts,
            local_date: date,
            tool: ToolSource::Cursor,
            raw_model: "default".to_string(),
            breakdown,
        });
    }

    Ok(events)
}
