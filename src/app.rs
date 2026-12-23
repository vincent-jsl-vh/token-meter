use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use chrono::Local;
use gpui::{
    AnyWindowHandle, Bounds, Context, FocusHandle, IntoElement, KeyDownEvent, ParentElement,
    Pixels, Render, ScrollHandle, Styled, Window, div, point, prelude::*, px,
};

use crate::config::AppConfig;
use crate::data::DataEngine;
use crate::data::cursor::{backfill_next_cursor_month_blocking, fetch_cursor_blocking};
use crate::export::{export_share_png, export_share_png_to};
use crate::model::{
    DashboardSnapshot, DateRange, QueryFilter, RateSnapshot, SpeedTier, ToolSource,
    format_rate_compact,
};
use crate::platform::{
    CARD_WINDOW_H, CARD_WINDOW_W, ORB_WINDOW_H, ORB_WINDOW_W, TrayCommand, TrayHandle, TrayState,
    WinWindowController, WindowMode, is_autostart_enabled, set_autostart_enabled,
};
use crate::ui::card::{CardActions, CardRenderState, CardTab, render_card};
use crate::ui::date_picker::DatePickerState;
use crate::ui::orb::{ORB_LEFT, ORB_TOP, OrbRenderParams, render_orb};
use crate::ui::theme::ORB_DIAMETER;
use crate::ui::trend_chart::TrendGranularity;

#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    pub start_expanded: bool,
    pub start_trend: bool,
    pub start_trend_monthly: bool,
    pub start_date_picker: bool,
    pub start_filter: bool,
    pub no_blur_collapse: bool,
    pub export_share_path: Option<PathBuf>,
    pub demo_tier: Option<SpeedTier>,
    pub demo_phase: Option<f32>,
    /// Optional in-memory source overrides (never written to `config.json` automatically).
    pub enable_sources: Vec<ToolSource>,
    pub initial_tool_filter: Option<ToolSource>,
}

fn parse_demo_tier(val: &str) -> Option<SpeedTier> {
    match val.to_ascii_lowercase().as_str() {
        "idle" => Some(SpeedTier::Idle),
        "walk" | "snail" => Some(SpeedTier::Snail),
        "bike" => Some(SpeedTier::Bike),
        "car" => Some(SpeedTier::Car),
        "plane" => Some(SpeedTier::Plane),
        "rocket" => Some(SpeedTier::Rocket),
        _ => None,
    }
}

impl LaunchOptions {
    pub fn from_args() -> Self {
        let mut opts = Self::default();
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--start-expanded" | "--card" => opts.start_expanded = true,
                "--trend" => {
                    opts.start_expanded = true;
                    opts.start_trend = true;
                }
                "--trend-monthly" => {
                    opts.start_expanded = true;
                    opts.start_trend = true;
                    opts.start_trend_monthly = true;
                }
                "--open-date-picker" => {
                    opts.start_expanded = true;
                    opts.start_date_picker = true;
                }
                "--open-filter" => {
                    opts.start_expanded = true;
                    opts.start_filter = true;
                }
                "--no-blur-collapse" => opts.no_blur_collapse = true,
                "--export-share" => {
                    if let Some(p) = args.next() {
                        opts.export_share_path = Some(PathBuf::from(p));
                    }
                }
                "--demo-tier" => {
                    if let Some(t) = args.next() {
                        opts.demo_tier = parse_demo_tier(&t);
                    }
                }
                "--demo-phase" => {
                    if let Some(p) = args.next() {
                        opts.demo_phase = p.parse::<f32>().ok();
                    }
                }
                "--enable-source" => {
                    if let Some(s) = args.next()
                        && let Some(tool) = ToolSource::from_slug(&s)
                    {
                        opts.enable_sources.push(tool);
                    }
                }
                "--tool-filter" => {
                    if let Some(s) = args.next()
                        && let Some(tool) = ToolSource::from_slug(&s)
                    {
                        opts.initial_tool_filter = Some(tool);
                    }
                }
                _ => {}
            }
        }
        opts
    }
}

pub struct TokenMeterApp {
    win: WinWindowController,
    window_handle: AnyWindowHandle,
    tray: Option<TrayHandle>,
    tray_rx: Option<mpsc::Receiver<TrayCommand>>,
    engine: Arc<Mutex<DataEngine>>,
    config: AppConfig,
    launch: LaunchOptions,
    focus_handle: FocusHandle,

    mode: WindowMode,
    transition_in_flight: bool,
    last_mode_switch: Option<Instant>,
    orb_pos: Option<(f32, f32)>,
    orb_hovered: bool,
    dragging_orb: bool,
    anim_phase: f32,
    card_opened_at: Option<Instant>,

    query: QueryFilter,
    snapshot: DashboardSnapshot,
    tab: CardTab,
    hovered_segment: Option<usize>,
    hovered_total: bool,
    expanded_model_id: Option<String>,
    other_expanded: bool,
    trend_granularity: TrendGranularity,
    hovered_trend_day: Option<usize>,

    date_picker_open: bool,
    date_picker_state: DatePickerState,
    filter_popover_open: bool,

    refreshing: bool,
    cursor_in_flight: bool,
    cursor_backfill_in_flight: bool,
    toast_message: Option<String>,
    toast_until: Option<Instant>,

    gauge_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    chart_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    card_scroll_handle: ScrollHandle,
    filter_scroll_handle: ScrollHandle,
}

impl TokenMeterApp {
    pub fn new(
        win: WinWindowController,
        window_handle: AnyWindowHandle,
        mut config: AppConfig,
        launch: LaunchOptions,
        cx: &mut Context<Self>,
    ) -> Self {
        // Sync autostart toggle state with actual OS autostart registration (default OFF).
        config.autostart = is_autostart_enabled();

        // Apply optional in-memory CLI source overrides without writing them to config.json.
        for &src in &launch.enable_sources {
            config.set_source_enabled(src, true);
        }

        let query = QueryFilter {
            date_range: DateRange::AllTime,
            tool_filter: launch.initial_tool_filter,
            metric_mode: config.metric_mode,
        };

        let engine = DataEngine::new(config.clone());
        let initial_snapshot = engine.query(&query);
        let engine = Arc::new(Mutex::new(engine));

        let initial_mode = if launch.start_expanded {
            WindowMode::Card
        } else if config.show_orb {
            WindowMode::Orb
        } else {
            WindowMode::Hidden
        };

        let initial_tray_state = Self::build_tray_state(
            initial_mode == WindowMode::Card,
            &config,
            &initial_snapshot,
        );
        let (tray, tray_rx) = match TrayHandle::spawn(initial_tray_state) {
            Ok((h, rx)) => (Some(h), Some(rx)),
            Err(_) => (None, None),
        };

        let today = Local::now().date_naive();
        let mut date_picker_state = DatePickerState::for_today(today);
        date_picker_state.sync_from_range(
            query.date_range,
            initial_snapshot.display_start_date,
            initial_snapshot.display_end_date,
            today,
        );

        let orb_pos = match (config.orb_x, config.orb_y) {
            (Some(x), Some(y)) => Some((x, y)),
            _ => None,
        };

        let mut app = Self {
            win,
            window_handle,
            tray,
            tray_rx,
            engine,
            config,
            launch: launch.clone(),
            focus_handle: cx.focus_handle(),
            mode: initial_mode,
            transition_in_flight: false,
            last_mode_switch: None,
            orb_pos,
            orb_hovered: false,
            dragging_orb: false,
            anim_phase: launch.demo_phase.unwrap_or(0.0),
            card_opened_at: if initial_mode == WindowMode::Card {
                Some(Instant::now())
            } else {
                None
            },
            query,
            snapshot: initial_snapshot,
            tab: if launch.start_trend {
                CardTab::DailyTrend
            } else {
                CardTab::Overview
            },
            hovered_segment: None,
            hovered_total: false,
            expanded_model_id: None,
            other_expanded: false,
            trend_granularity: if launch.start_trend_monthly {
                TrendGranularity::Monthly
            } else {
                TrendGranularity::Daily
            },
            hovered_trend_day: None,
            date_picker_open: launch.start_date_picker,
            date_picker_state,
            filter_popover_open: launch.start_filter,
            refreshing: true,
            cursor_in_flight: false,
            cursor_backfill_in_flight: false,
            toast_message: None,
            toast_until: None,
            gauge_bounds_cell: Rc::new(Cell::new(Bounds::default())),
            chart_bounds_cell: Rc::new(Cell::new(Bounds::default())),
            card_scroll_handle: ScrollHandle::new(),
            filter_scroll_handle: ScrollHandle::new(),
        };

        app.spawn_background_loops(cx);
        // Never force Cursor CLI on startup: only sync Cursor if TTL has elapsed (default 24h).
        app.trigger_full_refresh(false, cx);
        app
    }

    fn build_tray_state(
        card_expanded: bool,
        config: &AppConfig,
        snapshot: &DashboardSnapshot,
    ) -> TrayState {
        let rate = &snapshot.rate_snapshot;
        let tooltip = format!(
            "Token Meter · {} ({}) · 总量 {}",
            format_rate_compact(rate.tokens_per_min),
            rate.speed_tier.label_zh(),
            snapshot.formatted_total()
        );
        TrayState {
            card_expanded,
            show_orb: config.show_orb,
            always_on_top: config.always_on_top,
            autostart: config.autostart,
            tooltip,
        }
    }

    fn sync_tray(&self) {
        if let Some(ref tray) = self.tray {
            tray.update_state(Self::build_tray_state(
                self.mode == WindowMode::Card,
                &self.config,
                &self.snapshot,
            ));
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.toast_message = Some(msg.into());
        self.toast_until = Some(Instant::now() + Duration::from_millis(2600));
        cx.notify();
    }

    fn effective_orb_rate(&self) -> RateSnapshot {
        if let Some(tier) = self.launch.demo_tier {
            let (tpm, overall) = match tier {
                SpeedTier::Idle => (0.0, 0.0),
                SpeedTier::Snail => (65_000.0, 0.24),
                SpeedTier::Bike => (310_000.0, 0.44),
                SpeedTier::Car => (680_000.0, 0.64),
                SpeedTier::Plane => (1_450_000.0, 0.82),
                SpeedTier::Rocket => (2_800_000.0, 0.96),
            };
            let mut r = self.snapshot.rate_snapshot.clone();
            r.tokens_per_min = tpm;
            r.tokens_last_5m = (tpm * 5.0) as u64;
            r.speed_tier = tier;
            r.tier_progress = 0.55;
            r.overall_progress = overall;
            r.active_provider_color = tier.default_color_hex();
            if r.active_model_name.is_none() {
                r.active_model_name = Some(format!("Demo · {}", tier.label_zh()));
            }
            return r;
        }
        self.snapshot.rate_snapshot.clone()
    }

    fn spawn_background_loops(&mut self, cx: &mut Context<Self>) {
        // 1) Lightweight 90ms UI event pump: drains TrayCommands, handles Card blur collapse,
        //    and expires toast pills.
        let bg_ui = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                bg_ui.timer(Duration::from_millis(90)).await;
                let keep = this.update(cx, |this, cx| {
                    let mut changed = false;

                    // Drain tray commands
                    let mut cmds = Vec::new();
                    if let Some(ref rx) = this.tray_rx {
                        while let Ok(cmd) = rx.try_recv() {
                            cmds.push(cmd);
                        }
                    }
                    for cmd in cmds {
                        this.handle_tray_command(cmd, cx);
                        changed = true;
                    }

                    // Toast expiration
                    if let Some(until) = this.toast_until
                        && Instant::now() >= until
                    {
                        this.toast_until = None;
                        this.toast_message = None;
                        changed = true;
                    }

                    // Collapse expanded card when focus leaves the window
                    if this.mode == WindowMode::Card
                        && !this.transition_in_flight
                        && !this.launch.no_blur_collapse
                        && this.win.is_attached()
                        && let Some(opened) = this.card_opened_at
                        && opened.elapsed() > Duration::from_millis(450)
                        && !this.win.is_foreground()
                    {
                        this.collapse_card(cx);
                        changed = true;
                    }

                    if changed {
                        cx.notify();
                    }
                });
                if keep.is_err() {
                    break;
                }
            }
        })
        .detach();

        // 2) Adaptive Orb animation loop:
        //    - Active Orb: ~30fps (33ms), cadence scaled smoothly by SpeedTier & tier_progress.
        //    - Idle Orb: gentle ~8Hz (125ms) for bobbing moon + drifting Zzz.
        //    - Card / Hidden: paused (250ms sleep, zero repaints, zero wasted CPU).
        let bg_anim = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let mut last_tick = Instant::now();
            loop {
                let state = this.update(cx, |this, _| {
                    let rate = this.effective_orb_rate();
                    (
                        this.mode,
                        rate.speed_tier,
                        rate.tier_progress,
                        this.launch.demo_phase.is_some(),
                    )
                });
                let Ok((mode, tier, tier_progress, fixed_phase)) = state else {
                    break;
                };

                if mode != WindowMode::Orb || fixed_phase {
                    bg_anim.timer(Duration::from_millis(250)).await;
                    last_tick = Instant::now();
                    continue;
                }

                let sleep_ms = if tier == SpeedTier::Idle { 125 } else { 33 };
                bg_anim.timer(Duration::from_millis(sleep_ms)).await;
                let now = Instant::now();
                let dt = now.duration_since(last_tick).as_secs_f32().clamp(0.005, 0.25);
                last_tick = now;

                let base_rad_per_sec = match tier {
                    SpeedTier::Idle => 1.45,
                    SpeedTier::Snail => 4.6,
                    SpeedTier::Bike => 5.6,
                    SpeedTier::Car => 6.8,
                    SpeedTier::Plane => 3.8,
                    SpeedTier::Rocket => 6.4,
                };
                let speed_mul = if tier == SpeedTier::Idle {
                    1.0
                } else {
                    0.85 + 0.55 * tier_progress.clamp(0.0, 1.0)
                };
                let delta = dt * base_rad_per_sec * speed_mul;

                let ok = this.update(cx, |this, cx| {
                    if this.mode == WindowMode::Orb {
                        this.anim_phase = (this.anim_phase + delta).rem_euclid(std::f32::consts::TAU * 100.0);
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();

        // 3) Fast live-rate refresh loop (every fast_rate_refresh_secs, default 3s).
        // Recomputes continuous-time EWMA against `Utc::now()` even with zero disk writes so the
        // orb coasts smoothly down (Rocket -> Plane -> Car -> Bike -> Walk -> Idle) in real time.
        let fast_secs = self.config.fast_rate_refresh_secs.max(1);
        let bg_fast = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                bg_fast.timer(Duration::from_secs(fast_secs)).await;
                let req = this.update(cx, |this, _| {
                    (Arc::clone(&this.engine), this.query.metric_mode)
                });
                let Ok((engine, mode)) = req else {
                    break;
                };

                let rate = cx
                    .background_executor()
                    .spawn(async move {
                        let mut guard = engine.lock().ok()?;
                        let _ = guard.refresh_recent(10);
                        Some(guard.current_rate(mode))
                    })
                    .await;

                if let Some(rate) = rate {
                    let ok = this.update(cx, |this, cx| {
                        let prev = &this.snapshot.rate_snapshot;
                        let active_or_decaying = prev.speed_tier != SpeedTier::Idle
                            || rate.speed_tier != SpeedTier::Idle
                            || (prev.tokens_per_min - rate.tokens_per_min).abs() >= 1.0
                            || prev.active_model_name != rate.active_model_name;
                        let tray_changed = prev.speed_tier != rate.speed_tier
                            || format_rate_compact(prev.tokens_per_min)
                                != format_rate_compact(rate.tokens_per_min);

                        this.snapshot.rate_snapshot = rate;
                        if tray_changed {
                            this.sync_tray();
                        }
                        if active_or_decaying {
                            cx.notify();
                        }
                    });
                    if ok.is_err() {
                        break;
                    }
                }
            }
        })
        .detach();

        // 3) Full local refresh loop (every refresh_secs, default 60s) + periodic Cursor TTL check
        let full_secs = self.config.refresh_secs.max(15);
        let bg_full = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                bg_full.timer(Duration::from_secs(full_secs)).await;
                let ok = this.update(cx, |this, cx| {
                    this.trigger_full_refresh(false, cx);
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn trigger_full_refresh(&mut self, force_cursor: bool, cx: &mut Context<Self>) {
        self.refreshing = true;
        cx.notify();

        let engine = Arc::clone(&self.engine);
        let query = self.query;
        let export_on_ready = self.launch.export_share_path.take();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut guard = engine.lock().ok()?;
                    let _ = guard.refresh_local_full();
                    guard.save_cache();
                    let needs_cursor = force_cursor || guard.needs_cursor_refresh();
                    let needs_backfill = guard.needs_cursor_backfill();
                    let snap = guard.query(&query);
                    Some((snap, needs_cursor, needs_backfill))
                })
                .await;

            if let Some((snap, needs_cursor, needs_backfill)) = result {
                if let Some(path) = export_on_ready {
                    let snap_for_export = snap.clone();
                    let _ = cx
                        .background_executor()
                        .spawn(async move { export_share_png_to(&snap_for_export, &path, false) })
                        .await;
                }

                let _ = this.update(cx, |this, cx| {
                    this.snapshot = snap;
                    this.refreshing = false;
                    this.sync_tray();
                    if needs_cursor {
                        this.trigger_cursor_refresh_async(false, cx);
                    } else if needs_backfill {
                        this.trigger_cursor_backfill_async(cx);
                    }
                    cx.notify();
                });
            } else {
                let _ = this.update(cx, |this, cx| {
                    this.refreshing = false;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Runs `cursor-usage` CLI completely off-mutex on a background thread so UI never stutters.
    fn trigger_cursor_refresh_async(&mut self, notify_toast: bool, cx: &mut Context<Self>) {
        if self.cursor_in_flight {
            if notify_toast {
                self.show_toast("Cursor 正在同步中...", cx);
            }
            return;
        }
        self.cursor_in_flight = true;
        if notify_toast {
            self.show_toast("正在同步 Cursor...", cx);
        } else {
            cx.notify();
        }

        let cache_path = AppConfig::cursor_cache_path();

        cx.spawn(async move |this, cx| {
            let fetch_res = cx
                .background_executor()
                .spawn(async move { fetch_cursor_blocking(&cache_path, 20) })
                .await;

            let updated_snap = this
                .update(cx, |this, _| (Arc::clone(&this.engine), this.query))
                .ok();

            if let Some((engine_arc, query)) = updated_snap {
                let snap_and_more = cx
                    .background_executor()
                    .spawn(async move {
                        let mut guard = engine_arc.lock().ok()?;
                        guard.apply_cursor_result(fetch_res);
                        let needs_backfill = guard.needs_cursor_backfill();
                        Some((guard.query(&query), needs_backfill))
                    })
                    .await;

                let _ = this.update(cx, |this, cx| {
                    this.cursor_in_flight = false;
                    if let Some((s, needs_backfill)) = snap_and_more {
                        this.snapshot = s;
                        this.sync_tray();
                        if notify_toast {
                            this.show_toast("Cursor 已同步", cx);
                        }
                        if needs_backfill {
                            this.trigger_cursor_backfill_async(cx);
                        }
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// Explicit manual Cursor sync triggered only when the user clicks `立即同步`.
    fn trigger_cursor_sync_now(&mut self, cx: &mut Context<Self>) {
        self.trigger_cursor_refresh_async(true, cx);
    }

    /// Toggles a telemetry source ON/OFF live, persists `config.json` (unless ephemeral CLI override),
    /// and asynchronously parses or clears that source's events in `DataEngine`.
    fn set_source_enabled(&mut self, tool: ToolSource, enabled: bool, cx: &mut Context<Self>) {
        self.config.set_source_enabled(tool, enabled);
        if self.launch.enable_sources.is_empty() {
            let _ = self.config.save();
        }
        if !enabled && self.query.tool_filter == Some(tool) {
            self.query.tool_filter = None;
        }

        let engine = Arc::clone(&self.engine);
        let query = self.query;
        self.refreshing = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut guard = engine.lock().ok()?;
                    let _ = guard.set_source_enabled(tool, enabled);
                    guard.save_cache();
                    let needs_cursor =
                        tool == ToolSource::Cursor && enabled && guard.needs_cursor_refresh();
                    let needs_backfill =
                        tool == ToolSource::Cursor && enabled && guard.needs_cursor_backfill();
                    Some((guard.query(&query), needs_cursor, needs_backfill))
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                this.refreshing = false;
                if let Some((snap, needs_cursor, needs_backfill)) = result {
                    this.snapshot = snap;
                    this.hovered_segment = None;
                    this.hovered_trend_day = None;
                    this.sync_tray();
                    let verb = if enabled { "已启用" } else { "已停用" };
                    this.show_toast(format!("{verb} {}", tool.display_name()), cx);
                    if needs_cursor {
                        this.trigger_cursor_refresh_async(false, cx);
                    } else if needs_backfill {
                        this.trigger_cursor_backfill_async(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Updates Cursor auto-sync interval live, persists `config.json`, and refreshes status health.
    fn set_cursor_ttl_secs(&mut self, ttl_secs: u64, cx: &mut Context<Self>) {
        let sanitized = crate::config::sanitize_cursor_ttl_secs(ttl_secs);
        self.config.cursor_ttl_secs = sanitized;
        let _ = self.config.save();
        if let Ok(mut guard) = self.engine.lock() {
            guard.set_cursor_ttl_secs(sanitized);
            self.snapshot = guard.query(&self.query);
        }
        self.sync_tray();
        cx.notify();
    }

    /// Progressively backfills one completed Cursor month at a time in the background
    /// (pruned week -> day subdivision, persisted permanently to `cursor_cache.json` v3).
    fn trigger_cursor_backfill_async(&mut self, cx: &mut Context<Self>) {
        if self.cursor_backfill_in_flight {
            return;
        }
        self.cursor_backfill_in_flight = true;

        let bg_yield = cx.background_executor().clone();

        cx.spawn(async move |this, cx| {
            loop {
                let cache_path = AppConfig::cursor_cache_path();
                let step_res = cx
                    .background_executor()
                    .spawn(async move { backfill_next_cursor_month_blocking(&cache_path, 25) })
                    .await;

                match step_res {
                    Ok(Some(step)) => {
                        let req = this
                            .update(cx, |this, _| (Arc::clone(&this.engine), this.query))
                            .ok();
                        let Some((engine_arc, query)) = req else {
                            break;
                        };
                        let snap = cx
                            .background_executor()
                            .spawn(async move {
                                let mut guard = engine_arc.lock().ok()?;
                                guard.apply_cursor_result(step.result);
                                Some(guard.query(&query))
                            })
                            .await;

                        let keep = this.update(cx, |this, cx| {
                            if let Some(s) = snap {
                                this.snapshot = s;
                                this.sync_tray();
                                cx.notify();
                            }
                        });
                        if keep.is_err() {
                            break;
                        }
                        bg_yield.timer(Duration::from_millis(200)).await;
                    }
                    Ok(None) | Err(_) => {
                        let _ = this.update(cx, |this, cx| {
                            this.cursor_backfill_in_flight = false;
                            this.requery_snapshot(cx);
                        });
                        break;
                    }
                }
            }
        })
        .detach();
    }

    fn requery_snapshot(&mut self, cx: &mut Context<Self>) {
        if let Ok(guard) = self.engine.lock() {
            self.snapshot = guard.query(&self.query);
            self.hovered_segment = None;
            self.hovered_trend_day = None;
            self.card_scroll_handle.set_offset(point(px(0.0), px(0.0)));
            self.sync_tray();
            cx.notify();
        }
    }

    /// Defers native Win32/OS window resize outside any active GPUI mouse/key/update borrow!
    /// Prevents GPUI 0.3.0 from dropping synchronous `WM_SIZE` callbacks during `WM_LBUTTONUP`,
    /// guaranteeing both single-click and double-click on the Orb expand to the full Card size.
    fn expand_card(&mut self, cx: &mut Context<Self>) {
        if self.mode == WindowMode::Card || self.transition_in_flight {
            return;
        }
        if let Some(last) = self.last_mode_switch
            && last.elapsed() < Duration::from_millis(220)
        {
            return;
        }

        self.transition_in_flight = true;
        self.last_mode_switch = Some(Instant::now());
        self.orb_hovered = false;
        self.dragging_orb = false;

        if self.mode == WindowMode::Orb
            && let Some((x, y, _, _)) = self.win.window_logical_bounds()
        {
            self.orb_pos = Some((x, y));
        }

        let (anchor_pos, anchor_size) = if self.config.show_orb
            && let Some((wx, wy)) = self.orb_pos
        {
            (
                Some((wx + ORB_LEFT, wy + ORB_TOP)),
                Some((ORB_DIAMETER, ORB_DIAMETER)),
            )
        } else {
            (None, None)
        };

        let win = self.win.clone();
        let wh = self.window_handle;

        cx.spawn(async move |this, cx| {
            // Executed on the next foreground turn with ZERO App/Window borrows held:
            // Win32 SetWindowPos -> WM_SIZE -> GPUI window.bounds_changed(cx) runs cleanly!
            let (applied_w, applied_h) =
                win.show_card(CARD_WINDOW_W, CARD_WINDOW_H, anchor_pos, anchor_size);

            #[cfg(not(windows))]
            {
                let _ = wh.update(cx, |_, window, _| {
                    window.resize(gpui::size(gpui::px(applied_w), gpui::px(applied_h)));
                });
            }
            #[cfg(windows)]
            {
                let _ = (applied_w, applied_h);
            }

            let _ = this.update(cx, |this, cx| {
                this.transition_in_flight = false;
                this.mode = WindowMode::Card;
                this.orb_hovered = false;
                this.dragging_orb = false;
                this.card_opened_at = Some(Instant::now());
                this.sync_tray();
                cx.notify();
            });
            let _ = wh.update(cx, |_, window, _| {
                window.refresh();
            });
        })
        .detach();
    }

    /// Defers native window collapse outside any active GPUI event borrow so `WM_SIZE` updates cleanly.
    fn collapse_card(&mut self, cx: &mut Context<Self>) {
        if self.mode != WindowMode::Card || self.transition_in_flight {
            return;
        }
        self.transition_in_flight = true;
        self.last_mode_switch = Some(Instant::now());
        self.date_picker_open = false;
        self.filter_popover_open = false;
        self.hovered_segment = None;
        self.hovered_total = false;
        self.hovered_trend_day = None;
        self.card_opened_at = None;
        self.card_scroll_handle.set_offset(point(px(0.0), px(0.0)));

        let show_orb = self.config.show_orb;
        let saved_orb = self.orb_pos;
        let win = self.win.clone();
        let wh = self.window_handle;

        cx.spawn(async move |this, cx| {
            let (next_mode, applied_pos) = if show_orb {
                let pos = win.show_orb(ORB_WINDOW_W, ORB_WINDOW_H, saved_orb);
                #[cfg(not(windows))]
                {
                    let _ = wh.update(cx, |_, window, _| {
                        window.resize(gpui::size(gpui::px(ORB_WINDOW_W), gpui::px(ORB_WINDOW_H)));
                    });
                }
                (WindowMode::Orb, Some(pos))
            } else {
                win.hide_window();
                (WindowMode::Hidden, saved_orb)
            };

            let _ = this.update(cx, |this, cx| {
                this.transition_in_flight = false;
                this.mode = next_mode;
                if let Some(p) = applied_pos {
                    this.orb_pos = Some(p);
                }
                this.sync_tray();
                cx.notify();
            });
            let _ = wh.update(cx, |_, window, _| {
                window.refresh();
            });
        })
        .detach();
    }

    fn toggle_card(&mut self, cx: &mut Context<Self>) {
        if self.mode == WindowMode::Card {
            self.collapse_card(cx);
        } else {
            self.expand_card(cx);
        }
    }

    fn toggle_show_orb(&mut self, cx: &mut Context<Self>) {
        self.config.show_orb = !self.config.show_orb;
        let _ = self.config.save();

        if self.mode != WindowMode::Card {
            let show_orb = self.config.show_orb;
            let saved_orb = self.orb_pos;
            let win = self.win.clone();
            let wh = self.window_handle;

            cx.spawn(async move |this, cx| {
                let (next_mode, applied_pos) = if show_orb {
                    let pos = win.show_orb(ORB_WINDOW_W, ORB_WINDOW_H, saved_orb);
                    #[cfg(not(windows))]
                    {
                        let _ = wh.update(cx, |_, window, _| {
                            window.resize(gpui::size(
                                gpui::px(ORB_WINDOW_W),
                                gpui::px(ORB_WINDOW_H),
                            ));
                        });
                    }
                    (WindowMode::Orb, Some(pos))
                } else {
                    win.hide_window();
                    (WindowMode::Hidden, saved_orb)
                };

                let _ = this.update(cx, |this, cx| {
                    this.mode = next_mode;
                    if let Some(p) = applied_pos {
                        this.orb_pos = Some(p);
                    }
                    this.sync_tray();
                    cx.notify();
                });
                let _ = wh.update(cx, |_, window, _| {
                    window.refresh();
                });
            })
            .detach();
        } else {
            self.sync_tray();
            cx.notify();
        }
    }

    fn toggle_always_on_top(&mut self, cx: &mut Context<Self>) {
        self.config.always_on_top = !self.config.always_on_top;
        self.win.set_always_on_top(self.config.always_on_top);
        let _ = self.config.save();
        self.sync_tray();
        cx.notify();
    }

    fn toggle_autostart(&mut self, cx: &mut Context<Self>) {
        let next = !self.config.autostart;
        if set_autostart_enabled(next).is_ok() {
            self.config.autostart = is_autostart_enabled();
            let _ = self.config.save();
            self.sync_tray();
            cx.notify();
        }
    }

    fn trigger_share_png(&mut self, cx: &mut Context<Self>) {
        let snap = self.snapshot.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { export_share_png(&snap) })
                .await;

            let _ = this.update(cx, |this, cx| match res {
                Ok(share) => {
                    if share.copied_to_clipboard {
                        this.show_toast("已复制分享图到剪贴板", cx);
                    } else {
                        this.show_toast(
                            format!("已保存分享图: {}", share.file_path.display()),
                            cx,
                        );
                    }
                }
                Err(_) => {
                    this.show_toast("导出分享图失败，请重试", cx);
                }
            });
        })
        .detach();
    }

    fn handle_tray_command(&mut self, cmd: TrayCommand, cx: &mut Context<Self>) {
        match cmd {
            TrayCommand::ToggleCard => self.toggle_card(cx),
            TrayCommand::ToggleOrb => self.toggle_show_orb(cx),
            TrayCommand::ToggleAlwaysOnTop => self.toggle_always_on_top(cx),
            TrayCommand::ToggleAutostart => self.toggle_autostart(cx),
            TrayCommand::RefreshNow => self.trigger_full_refresh(false, cx),
            TrayCommand::Quit => {
                if let Some(ref tray) = self.tray {
                    tray.shutdown();
                }
                cx.quit();
            }
        }
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.key == "escape" {
            if self.date_picker_open {
                self.date_picker_open = false;
                cx.notify();
            } else if self.filter_popover_open {
                self.filter_popover_open = false;
                cx.notify();
            } else if self.mode == WindowMode::Card {
                self.collapse_card(cx);
            }
        }
    }

    fn build_card_actions(&self, cx: &mut Context<Self>) -> CardActions {
        let this_tab = cx.entity().downgrade();
        let this_filter = cx.entity().downgrade();
        let this_collapse = cx.entity().downgrade();
        let this_gutter = cx.entity().downgrade();
        let this_hover_seg = cx.entity().downgrade();
        let this_hover_tot = cx.entity().downgrade();
        let this_click_model = cx.entity().downgrade();
        let this_other = cx.entity().downgrade();
        let this_dp = cx.entity().downgrade();
        let this_preset = cx.entity().downgrade();
        let this_prev = cx.entity().downgrade();
        let this_next = cx.entity().downgrade();
        let this_day = cx.entity().downgrade();
        let this_apply = cx.entity().downgrade();
        let this_reset = cx.entity().downgrade();
        let this_tool = cx.entity().downgrade();
        let this_toggle_src = cx.entity().downgrade();
        let this_metric = cx.entity().downgrade();
        let this_pin = cx.entity().downgrade();
        let this_orb = cx.entity().downgrade();
        let this_cursor_ttl = cx.entity().downgrade();
        let this_cursor_sync = cx.entity().downgrade();
        let this_refresh = cx.entity().downgrade();
        let this_share = cx.entity().downgrade();
        let this_gran = cx.entity().downgrade();
        let this_trend_day = cx.entity().downgrade();

        CardActions {
            on_toggle_tab: Rc::new(move |_, cx| {
                let _ = this_tab.update(cx, |this, cx| {
                    this.tab = match this.tab {
                        CardTab::Overview => CardTab::DailyTrend,
                        CardTab::DailyTrend => CardTab::Overview,
                    };
                    this.hovered_segment = None;
                    this.hovered_trend_day = None;
                    this.card_scroll_handle.set_offset(point(px(0.0), px(0.0)));
                    cx.notify();
                });
            }),
            on_toggle_filter_popover: Rc::new(move |_, cx| {
                let _ = this_filter.update(cx, |this, cx| {
                    this.filter_popover_open = !this.filter_popover_open;
                    if this.filter_popover_open {
                        this.date_picker_open = false;
                    }
                    cx.notify();
                });
            }),
            on_collapse_to_orb: Rc::new(move |_, cx| {
                let _ = this_collapse.update(cx, |this, cx| {
                    this.collapse_card(cx);
                });
            }),
            on_gutter_collapse: Rc::new(move |_, cx| {
                let _ = this_gutter.update(cx, |this, cx| {
                    // Guard against the second click of a rapid orb double-click landing in the gutter.
                    if let Some(opened) = this.card_opened_at
                        && opened.elapsed() < Duration::from_millis(350)
                    {
                        return;
                    }
                    this.collapse_card(cx);
                });
            }),
            on_hover_segment: Rc::new(move |seg, _, cx| {
                let _ = this_hover_seg.update(cx, |this, cx| {
                    if this.hovered_segment != seg {
                        this.hovered_segment = seg;
                        cx.notify();
                    }
                });
            }),
            on_hover_total: Rc::new(move |hovered, _, cx| {
                let _ = this_hover_tot.update(cx, |this, cx| {
                    if this.hovered_total != hovered {
                        this.hovered_total = hovered;
                        cx.notify();
                    }
                });
            }),
            on_click_model: Rc::new(move |model_id, _, cx| {
                let _ = this_click_model.update(cx, |this, cx| {
                    if this.expanded_model_id.as_deref() == Some(model_id.as_str()) {
                        this.expanded_model_id = None;
                    } else {
                        this.expanded_model_id = Some(model_id);
                    }
                    cx.notify();
                });
            }),
            on_toggle_other: Rc::new(move |_, cx| {
                let _ = this_other.update(cx, |this, cx| {
                    this.other_expanded = !this.other_expanded;
                    if this.other_expanded {
                        cx.notify();
                        // Defer one frame so GPUI prepaint recomputes `max_offset().y`, then scroll
                        // down smoothly so 5-6 expanded Other models rows appear immediately in view.
                        let bg = cx.background_executor().clone();
                        cx.spawn(async move |this, cx| {
                            bg.timer(Duration::from_millis(24)).await;
                            let _ = this.update(cx, |this, cx| {
                                if this.other_expanded {
                                    let max_y = f32::from(this.card_scroll_handle.max_offset().y);
                                    if max_y > 1.0 {
                                        let target = 260.0_f32.min(max_y);
                                        this.card_scroll_handle
                                            .set_offset(point(px(0.0), px(-target)));
                                        cx.notify();
                                    }
                                }
                            });
                        })
                        .detach();
                    } else {
                        this.card_scroll_handle.set_offset(point(px(0.0), px(0.0)));
                        cx.notify();
                    }
                });
            }),
            on_toggle_date_picker: Rc::new(move |_, cx| {
                let _ = this_dp.update(cx, |this, cx| {
                    this.date_picker_open = !this.date_picker_open;
                    if this.date_picker_open {
                        this.filter_popover_open = false;
                        let today = Local::now().date_naive();
                        this.date_picker_state.sync_from_range(
                            this.query.date_range,
                            this.snapshot.display_start_date,
                            this.snapshot.display_end_date,
                            today,
                        );
                    }
                    cx.notify();
                });
            }),
            on_select_preset_range: Rc::new(move |range, _, cx| {
                let _ = this_preset.update(cx, |this, cx| {
                    this.query.date_range = range;
                    this.date_picker_open = false;
                    this.requery_snapshot(cx);
                });
            }),
            on_date_prev_month: Rc::new(move |_, cx| {
                let _ = this_prev.update(cx, |this, cx| {
                    this.date_picker_state.prev_month();
                    cx.notify();
                });
            }),
            on_date_next_month: Rc::new(move |_, cx| {
                let _ = this_next.update(cx, |this, cx| {
                    this.date_picker_state.next_month();
                    cx.notify();
                });
            }),
            on_date_click_day: Rc::new(move |day, _, cx| {
                let _ = this_day.update(cx, |this, cx| {
                    this.date_picker_state.click_day(day);
                    cx.notify();
                });
            }),
            on_date_apply: Rc::new(move |_, cx| {
                let _ = this_apply.update(cx, |this, cx| {
                    if let Some((s, e)) = this.date_picker_state.resolved_draft() {
                        this.query.date_range = DateRange::Custom(s, e);
                        this.date_picker_open = false;
                        this.requery_snapshot(cx);
                    } else {
                        this.date_picker_open = false;
                        cx.notify();
                    }
                });
            }),
            on_date_reset: Rc::new(move |_, cx| {
                let _ = this_reset.update(cx, |this, cx| {
                    this.query.date_range = DateRange::AllTime;
                    this.date_picker_open = false;
                    this.requery_snapshot(cx);
                });
            }),
            on_select_tool_filter: Rc::new(move |tool, _, cx| {
                let _ = this_tool.update(cx, |this, cx| {
                    this.query.tool_filter = tool;
                    this.requery_snapshot(cx);
                });
            }),
            on_toggle_source_enabled: Rc::new(move |tool, enabled, _, cx| {
                let _ = this_toggle_src.update(cx, |this, cx| {
                    this.set_source_enabled(tool, enabled, cx);
                });
            }),
            on_select_metric_mode: Rc::new(move |mode, _, cx| {
                let _ = this_metric.update(cx, |this, cx| {
                    if this.query.metric_mode != mode {
                        this.query.metric_mode = mode;
                        this.config.metric_mode = mode;
                        let _ = this.config.save();
                        this.requery_snapshot(cx);
                    }
                });
            }),
            on_toggle_always_on_top: Rc::new(move |_, cx| {
                let _ = this_pin.update(cx, |this, cx| {
                    this.toggle_always_on_top(cx);
                });
            }),
            on_toggle_show_orb: Rc::new(move |_, cx| {
                let _ = this_orb.update(cx, |this, cx| {
                    this.toggle_show_orb(cx);
                });
            }),
            on_select_cursor_ttl: Rc::new(move |ttl_secs, _, cx| {
                let _ = this_cursor_ttl.update(cx, |this, cx| {
                    this.set_cursor_ttl_secs(ttl_secs, cx);
                });
            }),
            on_sync_cursor_now: Rc::new(move |_, cx| {
                let _ = this_cursor_sync.update(cx, |this, cx| {
                    this.trigger_cursor_sync_now(cx);
                });
            }),
            on_refresh_now: Rc::new(move |_, cx| {
                let _ = this_refresh.update(cx, |this, cx| {
                    this.trigger_full_refresh(false, cx);
                });
            }),
            on_share_png: Rc::new(move |_, cx| {
                let _ = this_share.update(cx, |this, cx| {
                    this.trigger_share_png(cx);
                });
            }),
            on_select_trend_granularity: Rc::new(move |gran, _, cx| {
                let _ = this_gran.update(cx, |this, cx| {
                    if this.trend_granularity != gran {
                        this.trend_granularity = gran;
                        this.hovered_trend_day = None;
                        cx.notify();
                    }
                });
            }),
            on_hover_trend_day: Rc::new(move |day_idx, _, cx| {
                let _ = this_trend_day.update(cx, |this, cx| {
                    if this.hovered_trend_day != day_idx {
                        this.hovered_trend_day = day_idx;
                        cx.notify();
                    }
                });
            }),
        }
    }
}

impl Render for TokenMeterApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.mode == WindowMode::Orb {
            self.win.update_orb_hit_rect(
                ORB_LEFT,
                ORB_TOP,
                ORB_DIAMETER,
                ORB_DIAMETER,
                window.scale_factor(),
            );

            let this_hover = cx.entity().downgrade();
            let this_down = cx.entity().downgrade();
            let this_move = cx.entity().downgrade();
            let this_up = cx.entity().downgrade();
            let this_right = cx.entity().downgrade();

            let orb_rate = self.effective_orb_rate();
            return div()
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(Self::handle_key_down))
                .size_full()
                .child(render_orb(
                    OrbRenderParams {
                        rate: &orb_rate,
                        hovered: self.orb_hovered,
                        dragging: self.dragging_orb,
                        anim_phase: self.anim_phase,
                    },
                    move |hovered, _, cx| {
                        let _ = this_hover.update(cx, |this, cx| {
                            if this.orb_hovered != hovered {
                                this.orb_hovered = hovered;
                                cx.notify();
                            }
                        });
                    },
                    move |_, cx| {
                        let _ = this_down.update(cx, |this, cx| {
                            if this.transition_in_flight || this.mode != WindowMode::Orb {
                                return;
                            }
                            this.dragging_orb = true;
                            this.win.begin_drag();
                            cx.notify();
                        });
                    },
                    move |_, _, cx| {
                        let _ = this_move.update(cx, |this, _| {
                            if this.dragging_orb {
                                let upd = this.win.update_drag();
                                if upd.moved {
                                    this.orb_pos = Some((upd.logical_x, upd.logical_y));
                                }
                            }
                        });
                    },
                    move |_, _, cx| {
                        let _ = this_up.update(cx, |this, cx| {
                            if !this.dragging_orb {
                                return;
                            }
                            this.dragging_orb = false;
                            let res = this.win.end_drag();
                            if res.was_drag {
                                this.orb_pos = Some((res.logical_x, res.logical_y));
                                this.config.orb_x = Some(res.logical_x);
                                this.config.orb_y = Some(res.logical_y);
                                let _ = this.config.save();
                                cx.notify();
                            } else {
                                this.expand_card(cx);
                            }
                        });
                    },
                    move |_, cx| {
                        let _ = this_right.update(cx, |this, cx| {
                            this.expand_card(cx);
                        });
                    },
                ));
        }

        if self.mode == WindowMode::Hidden {
            return div().size_full();
        }

        // Card mode: ensure keyboard focus for Escape collapse
        if !self.focus_handle.is_focused(window) {
            self.focus_handle.focus(window, cx);
        }

        let actions = self.build_card_actions(cx);
        let today = Local::now().date_naive();

        let state = CardRenderState {
            snapshot: &self.snapshot,
            query: self.query,
            tab: self.tab,
            hovered_segment: self.hovered_segment,
            hovered_total: self.hovered_total,
            expanded_model_id: self.expanded_model_id.as_deref(),
            other_expanded: self.other_expanded,
            date_picker_open: self.date_picker_open,
            date_picker_state: &self.date_picker_state,
            filter_popover_open: self.filter_popover_open,
            always_on_top: self.config.always_on_top,
            show_orb: self.config.show_orb,
            cursor_ttl_secs: self.config.cursor_ttl_secs,
            cursor_syncing: self.cursor_in_flight,
            refreshing: self.refreshing,
            toast_message: self.toast_message.as_deref(),
            trend_granularity: self.trend_granularity,
            hovered_trend_day: self.hovered_trend_day,
            today,
            gauge_bounds_cell: Rc::clone(&self.gauge_bounds_cell),
            chart_bounds_cell: Rc::clone(&self.chart_bounds_cell),
            card_scroll_handle: &self.card_scroll_handle,
            filter_scroll_handle: &self.filter_scroll_handle,
        };

        div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .size_full()
            .child(render_card(state, actions))
    }
}
