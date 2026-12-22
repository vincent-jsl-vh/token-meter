use std::cell::Cell;
use std::rc::Rc;

use chrono::Datelike;
use gpui::{
    Bounds, IntoElement, MouseButton, MouseMoveEvent, ParentElement, Pixels, Styled, Window,
    bounds, canvas, div, fill, point, prelude::*, px, rgba, size,
};

use crate::model::{
    DailyBucket, DailyModelSlice, DashboardSnapshot, format_tokens_compact, format_tokens_exact,
};
use crate::ui::icons::{UiIcon, render_ui_icon};
use crate::ui::theme::{
    ACCENT_BLUE, CARD_BORDER_SUBTLE, CARD_SURFACE, TEXT_DIM, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_SECONDARY, hex_hsla, hex_rgb,
};

const CHART_W: f32 = 376.0;
const CHART_H: f32 = 216.0;
const PLOT_LEFT: f32 = 44.0;
const PLOT_RIGHT: f32 = 8.0;
const PLOT_TOP: f32 = 10.0;
const PLOT_BOTTOM: f32 = 24.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrendGranularity {
    #[default]
    Daily,
    Monthly,
}

fn nice_axis_max(raw_max: u64) -> u64 {
    if raw_max == 0 {
        return 1_000;
    }
    let val = raw_max as f64;
    let exp = val.log10().floor();
    let mag = 10_f64.powf(exp);
    let norm = val / mag;
    let nice = if norm <= 1.2 {
        1.2
    } else if norm <= 1.5 {
        1.5
    } else if norm <= 2.0 {
        2.0
    } else if norm <= 2.5 {
        2.5
    } else if norm <= 3.0 {
        3.0
    } else if norm <= 4.0 {
        4.0
    } else if norm <= 5.0 {
        5.0
    } else if norm <= 6.0 {
        6.0
    } else if norm <= 8.0 {
        8.0
    } else {
        10.0
    };
    (nice * mag).ceil() as u64
}

fn short_day_label(bucket: &DailyBucket, cross_year: bool) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let m = MONTHS[(bucket.date.month().saturating_sub(1) as usize).min(11)];
    if cross_year {
        format!("{m} '{:02}", bucket.date.year().rem_euclid(100))
    } else {
        format!("{m} {}", bucket.date.day())
    }
}

pub struct TrendChartParams<'a> {
    pub snapshot: &'a DashboardSnapshot,
    pub granularity: TrendGranularity,
    pub hovered_bar: Option<usize>,
    pub chart_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
}

struct BarSeriesItem<'a> {
    x_label: String,
    detail_title: String,
    total_tokens: u64,
    slices: &'a [DailyModelSlice],
}

/// Renders the Daily / Monthly stacked bar chart inside the exact same card footprint.
pub fn render_trend_view<FHoverBar, FClickDate, FSelectGran>(
    params: TrendChartParams<'_>,
    on_hover_bar: FHoverBar,
    on_click_date: FClickDate,
    on_select_granularity: FSelectGran,
) -> impl IntoElement
where
    FHoverBar: Fn(Option<usize>, &mut Window, &mut gpui::App) + 'static,
    FClickDate: Fn(&mut Window, &mut gpui::App) + 'static,
    FSelectGran: Fn(TrendGranularity, &mut Window, &mut gpui::App) + 'static,
{
    let granularity = params.granularity;
    let is_monthly = granularity == TrendGranularity::Monthly;

    // Build unified series items for either Daily or Monthly granularity.
    let items: Vec<BarSeriesItem<'_>> = match granularity {
        TrendGranularity::Daily => {
            let buckets = &params.snapshot.daily_buckets;
            let cross_year = match (buckets.first(), buckets.last()) {
                (Some(a), Some(b)) => a.date.year() != b.date.year(),
                _ => false,
            };
            buckets
                .iter()
                .map(|b| BarSeriesItem {
                    x_label: short_day_label(b, cross_year),
                    detail_title: b.date.format("%Y-%m-%d").to_string(),
                    total_tokens: b.total_tokens,
                    slices: &b.slices,
                })
                .collect()
        }
        TrendGranularity::Monthly => params
            .snapshot
            .monthly_buckets
            .iter()
            .map(|m| BarSeriesItem {
                x_label: m.label.clone(),
                detail_title: format!("{}年 {:02}月", m.year, m.month),
                total_tokens: m.total_tokens,
                slices: &m.slices,
            })
            .collect(),
    };

    let bar_count = items.len();
    let max_bar_tokens = items.iter().map(|b| b.total_tokens).max().unwrap_or(0);
    let axis_max = nice_axis_max(max_bar_tokens);

    // KPI values tailored cleanly to Daily vs Monthly view
    let (kpi1_label, kpi1_val, kpi2_label, kpi2_val, kpi3_label, kpi3_val, kpi3_sub) =
        if is_monthly {
            let active_months = items.iter().filter(|m| m.total_tokens > 0).count();
            let monthly_avg = if active_months > 0 {
                params.snapshot.total_tokens / active_months as u64
            } else {
                0
            };
            (
                "月均",
                format_tokens_compact(monthly_avg),
                "峰值单月",
                format_tokens_compact(max_bar_tokens),
                "活跃月份",
                format!("{active_months} 月"),
                format!("活跃 {} 天", params.snapshot.active_days),
            )
        } else {
            let active_days = params.snapshot.active_days;
            let daily_avg = if active_days > 0 {
                let daily_sum: u64 = items.iter().map(|b| b.total_tokens).sum();
                daily_sum / active_days as u64
            } else {
                0
            };
            (
                "日均",
                format_tokens_compact(daily_avg),
                "峰值单日",
                format_tokens_compact(max_bar_tokens),
                "活跃天数",
                format!("{active_days} 天"),
                format!("跨度 {} 天", params.snapshot.span_days.max(bar_count)),
            )
        };

    // Default inspection target: hovered bar, or latest active non-zero bar, or last bar.
    let inspected_idx = params.hovered_bar.filter(|&i| i < bar_count).or_else(|| {
        items
            .iter()
            .rposition(|b| b.total_tokens > 0)
            .or_else(|| bar_count.checked_sub(1))
    });

    // Y-axis ticks (top, 2/3, 1/3, 0)
    let y_ticks = [
        (0.0_f32, format_tokens_compact(axis_max)),
        (0.333_f32, format_tokens_compact((axis_max * 2) / 3)),
        (0.667_f32, format_tokens_compact(axis_max / 3)),
        (1.0_f32, "0".to_string()),
    ];

    // Evenly spaced X-axis ticks (all labels if <= 6 months or <= 4 days; else 4 anchor ticks)
    let x_tick_indices: Vec<usize> = if bar_count == 0 {
        vec![]
    } else if (is_monthly && bar_count <= 6) || (!is_monthly && bar_count <= 4) {
        (0..bar_count).collect()
    } else {
        vec![0, bar_count / 3, (bar_count * 2) / 3, bar_count - 1]
    };

    let paint_bars: Vec<(u64, Vec<(u32, u64)>)> = items
        .iter()
        .map(|b| {
            let slices = b
                .slices
                .iter()
                .filter(|s| s.tokens > 0)
                .map(|s| (s.color_hex, s.tokens))
                .collect();
            (b.total_tokens, slices)
        })
        .collect();

    let hovered_bar = params.hovered_bar;
    let bounds_paint = Rc::clone(&params.chart_bounds_cell);
    let bounds_move = Rc::clone(&params.chart_bounds_cell);
    let on_hover_rc = Rc::new(on_hover_bar);
    let on_leave_rc = Rc::clone(&on_hover_rc);
    let on_gran_rc = Rc::new(on_select_granularity);
    let on_gran_daily = Rc::clone(&on_gran_rc);
    let on_gran_monthly = Rc::clone(&on_gran_rc);

    // Legend entries (Top 5 + Other if present)
    let mut legend_items: Vec<(String, u32)> = params
        .snapshot
        .top_models
        .iter()
        .map(|m| (m.display_name.clone(), m.color_hex))
        .collect();
    if params.snapshot.other_models.tokens > 0 {
        legend_items.push(("Other".to_string(), params.snapshot.other_models.color_hex));
    }

    let plot_h = CHART_H - PLOT_TOP - PLOT_BOTTOM;
    let plot_w = CHART_W - PLOT_LEFT - PLOT_RIGHT;

    // Stacked bar chart canvas
    let chart_box = div()
        .id("trend-chart-canvas")
        .relative()
        .w(px(CHART_W))
        .h(px(CHART_H))
        .mx_auto()
        .on_mouse_move(move |ev: &MouseMoveEvent, window, cx| {
            if bar_count == 0 {
                return;
            }
            let b = bounds_move.get();
            let local_x = f32::from(ev.position.x) - f32::from(b.origin.x) - PLOT_LEFT;
            let local_y = f32::from(ev.position.y) - f32::from(b.origin.y);
            if local_x >= 0.0
                && local_x <= plot_w
                && local_y >= PLOT_TOP - 4.0
                && local_y <= CHART_H - PLOT_BOTTOM + 6.0
            {
                let idx = ((local_x / plot_w) * bar_count as f32).floor() as usize;
                on_hover_rc(Some(idx.min(bar_count - 1)), window, cx);
            } else {
                on_hover_rc(None, window, cx);
            }
        })
        .on_hover(move |h: &bool, window, cx| {
            if !*h {
                on_leave_rc(None, window, cx);
            }
        })
        .child(
            canvas(
                move |b, _, _| {
                    bounds_paint.set(b);
                },
                move |b: Bounds<Pixels>, _, window: &mut Window, _| {
                    let ox = f32::from(b.origin.x);
                    let oy = f32::from(b.origin.y);
                    let px0 = ox + PLOT_LEFT;
                    let py0 = oy + PLOT_TOP;

                    // Horizontal subtle gridlines
                    for frac in [0.0_f32, 0.333, 0.667, 1.0] {
                        let y = py0 + plot_h * frac;
                        let line_b = bounds(point(px(px0), px(y)), size(px(plot_w), px(1.0)));
                        let col = if (frac - 1.0).abs() < 0.01 {
                            rgba(0xffffff1a)
                        } else {
                            rgba(0xffffff0c)
                        };
                        window.paint_quad(fill(line_b, col));
                    }

                    if paint_bars.is_empty() || axis_max == 0 {
                        return;
                    }

                    let n = paint_bars.len() as f32;
                    let slot_w = plot_w / n;
                    let is_dense = slot_w < 2.2;
                    let (bar_w, radius) = if is_dense {
                        // Dense 300-400+ daily bars: keep crisp >=1.35px strokes so bars stay vivid without moiré gaps
                        ((slot_w * 0.95).max(1.35), 0.0_f32)
                    } else if slot_w < 5.0 {
                        ((slot_w - 0.8).max(1.6), 0.75_f32)
                    } else {
                        let gap = (slot_w * 0.28).clamp(2.0, 9.0);
                        let bw = (slot_w - gap).clamp(2.5, 26.0);
                        (bw, (bw * 0.22).min(3.5))
                    };

                    for (i, (bar_total, slices)) in paint_bars.iter().enumerate() {
                        let slot_left = px0 + i as f32 * slot_w;
                        let slot_cx = slot_left + slot_w * 0.5;
                        let bar_left = (slot_cx - bar_w * 0.5).clamp(px0, px0 + plot_w - bar_w);
                        let is_hl = hovered_bar == Some(i);

                        if is_hl {
                            if is_dense {
                                // Crisp vertical crosshair + soft strip for dense daily timeline
                                let strip = bounds(
                                    point(px((slot_cx - 3.5).max(px0)), px(py0)),
                                    size(px(7.0), px(plot_h)),
                                );
                                window.paint_quad(fill(strip, rgba(0xffffff0b)).corner_radii(px(2.0)));
                                let line = bounds(
                                    point(px(slot_cx - 0.5), px(py0)),
                                    size(px(1.0), px(plot_h)),
                                );
                                window.paint_quad(fill(line, rgba(0xffffff28)));
                            } else {
                                let hl_b = bounds(
                                    point(px(slot_left), px(py0)),
                                    size(px(slot_w), px(plot_h)),
                                );
                                window.paint_quad(fill(hl_b, rgba(0xffffff0b)).corner_radii(px(4.0)));
                            }
                        }

                        if *bar_total == 0 {
                            continue;
                        }

                        let alpha = match hovered_bar {
                            Some(_) if is_hl => 1.0,
                            Some(_) => 0.42,
                            None => 0.95,
                        };
                        let draw_w = if is_hl && is_dense { bar_w.max(2.6) } else { bar_w };
                        let draw_left = if is_hl && is_dense {
                            (slot_cx - draw_w * 0.5).clamp(px0, px0 + plot_w - draw_w)
                        } else {
                            bar_left
                        };

                        let mut y_cursor = py0 + plot_h;
                        let slice_count = slices.len();
                        for (s_idx, &(color_hex, tokens)) in slices.iter().enumerate() {
                            let h = ((tokens as f64 / axis_max as f64) as f32 * plot_h).max(1.2);
                            let top_y = (y_cursor - h).max(py0);
                            let actual_h = (y_cursor - top_y).max(1.0);
                            let rect = bounds(
                                point(px(draw_left), px(top_y)),
                                size(px(draw_w), px(actual_h)),
                            );
                            let is_top_slice = s_idx + 1 == slice_count;
                            let mut quad = fill(rect, hex_hsla(color_hex, alpha));
                            if is_top_slice && radius > 0.25 && actual_h >= 2.0 {
                                quad = quad.corner_radii(px(radius));
                            }
                            window.paint_quad(quad);
                            y_cursor = top_y;
                        }
                    }
                },
            )
            .size_full(),
        )
        // Y-axis tick labels
        .children(y_ticks.into_iter().map(move |(frac, label)| {
            let top = PLOT_TOP + plot_h * frac - 6.0;
            div()
                .absolute()
                .left_0()
                .top(px(top))
                .w(px(PLOT_LEFT - 6.0))
                .flex()
                .justify_end()
                .text_size(px(10.0))
                .text_color(hex_rgb(TEXT_DIM))
                .child(label)
        }))
        // X-axis ticks
        .child(
            div()
                .absolute()
                .left(px(PLOT_LEFT))
                .right(px(PLOT_RIGHT))
                .bottom(px(2.0))
                .h(px(17.0))
                .flex()
                .items_center()
                .justify_between()
                .children(x_tick_indices.into_iter().filter_map(|i| {
                    items.get(i).map(|b| {
                        div()
                            .text_size(px(10.0))
                            .text_color(hex_rgb(TEXT_DIM))
                            .whitespace_nowrap()
                            .child(b.x_label.clone())
                    })
                })),
        );

    // Inspected day/month detail panel
    let inspected_panel = match inspected_idx.and_then(|i| items.get(i)) {
        Some(item) => {
            let mut slice_rows = div().flex().flex_col().gap(px(5.0)).w_full();
            let active_slices: Vec<_> = item.slices.iter().filter(|s| s.tokens > 0).collect();
            if active_slices.is_empty() {
                slice_rows = slice_rows.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(hex_rgb(TEXT_DIM))
                        .child(if is_monthly {
                            "当月无 Token 记录"
                        } else {
                            "当日无 Token 记录"
                        }),
                );
            } else {
                for s in active_slices.iter().take(6) {
                    let pct = if item.total_tokens > 0 {
                        (s.tokens as f64 / item.total_tokens as f64) * 100.0
                    } else {
                        0.0
                    };
                    slice_rows = slice_rows.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .w(px(7.5))
                                            .h(px(7.5))
                                            .rounded_full()
                                            .flex_shrink_0()
                                            .bg(hex_rgb(s.color_hex)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(hex_hsla(TEXT_PRIMARY, 0.90))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(s.display_name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .flex_shrink_0()
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(hex_rgb(TEXT_PRIMARY))
                                            .child(format_tokens_compact(s.tokens)),
                                    )
                                    .child(
                                        div()
                                            .w(px(38.0))
                                            .flex()
                                            .justify_end()
                                            .text_size(px(11.0))
                                            .text_color(hex_rgb(TEXT_MUTED))
                                            .child(format!("{pct:.1}%")),
                                    ),
                            ),
                    );
                }
            }

            let tag_text = match (hovered_bar.is_some(), is_monthly) {
                (true, true) => "悬停月明细",
                (true, false) => "悬停日明细",
                (false, true) => "最近活跃月",
                (false, false) => "最近活跃日",
            };

            div()
                .w_full()
                .p(px(11.0))
                .rounded(px(12.0))
                .bg(hex_rgb(CARD_SURFACE))
                .border_1()
                .border_color(hex_rgb(CARD_BORDER_SUBTLE))
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(hex_rgb(TEXT_PRIMARY))
                                        .child(item.detail_title.clone()),
                                )
                                .child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(1.5))
                                        .rounded_full()
                                        .bg(rgba(0xffffff0f))
                                        .text_size(px(10.0))
                                        .text_color(hex_rgb(TEXT_MUTED))
                                        .child(tag_text),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_end()
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(hex_rgb(TEXT_PRIMARY))
                                        .child(format_tokens_compact(item.total_tokens)),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(hex_rgb(TEXT_DIM))
                                        .child(format_tokens_exact(item.total_tokens)),
                                ),
                        ),
                )
                .child(div().w_full().h(px(1.0)).bg(rgba(0xffffff0c)))
                .child(slice_rows)
        }
        None => div()
            .w_full()
            .p(px(14.0))
            .rounded(px(12.0))
            .bg(hex_rgb(CARD_SURFACE))
            .border_1()
            .border_color(hex_rgb(CARD_BORDER_SUBTLE))
            .text_size(px(12.0))
            .text_color(hex_rgb(TEXT_MUTED))
            .child("当前时间范围内暂无趋势数据"),
    };

    // Legend pills
    let legend = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(11.0))
        .gap_y(px(5.0))
        .px(px(2.0))
        .children(legend_items.into_iter().map(|(name, color)| {
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(hex_rgb(color)))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(hex_rgb(TEXT_SECONDARY))
                        .child(name),
                )
        }));

    // Compact `按日` / `按月` segmented toggle pill
    let gran_toggle = div()
        .p(px(2.0))
        .rounded(px(8.0))
        .bg(hex_rgb(CARD_SURFACE))
        .border_1()
        .border_color(rgba(0xffffff14))
        .flex()
        .items_center()
        .gap(px(2.0))
        .child(
            div()
                .id("trend-gran-daily")
                .h(px(20.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(10.5))
                .when(!is_monthly, |el| {
                    el.bg(hex_hsla(ACCENT_BLUE, 0.24))
                        .text_color(hex_rgb(TEXT_PRIMARY))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                })
                .when(is_monthly, |el| {
                    el.text_color(hex_rgb(TEXT_MUTED))
                        .hover(|h| h.text_color(hex_rgb(TEXT_PRIMARY)))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| on_gran_daily(TrendGranularity::Daily, window, cx))
                .child("按日"),
        )
        .child(
            div()
                .id("trend-gran-monthly")
                .h(px(20.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(10.5))
                .when(is_monthly, |el| {
                    el.bg(hex_hsla(ACCENT_BLUE, 0.24))
                        .text_color(hex_rgb(TEXT_PRIMARY))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                })
                .when(!is_monthly, |el| {
                    el.text_color(hex_rgb(TEXT_MUTED))
                        .hover(|h| h.text_color(hex_rgb(TEXT_PRIMARY)))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    on_gran_monthly(TrendGranularity::Monthly, window, cx)
                })
                .child("按月"),
        );

    let title_str = if is_monthly {
        "每月消耗趋势"
    } else {
        "每日消耗趋势"
    };

    div()
        .w_full()
        .px(px(22.0))
        .pt(px(18.0))
        .flex()
        .flex_col()
        .gap(px(12.0))
        // Header block: title + `按日`/`按月` segmented toggle + hero total & date trigger + optional backfill chip
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .pr(px(88.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(hex_rgb(TEXT_MUTED))
                                .child(title_str),
                        )
                        .child(gran_toggle),
                )
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .flex_wrap()
                        .gap_x(px(9.0))
                        .gap_y(px(4.0))
                        .child(
                            div()
                                .text_size(px(26.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .line_height(px(30.0))
                                .text_color(hex_rgb(TEXT_PRIMARY))
                                .child(params.snapshot.formatted_total()),
                        )
                        .child(
                            div()
                                .id("trend-date-trigger")
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(rgba(0xffffff0c))
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(hex_rgb(TEXT_SECONDARY))
                                .hover(|h| h.bg(rgba(0xffffff18)).text_color(hex_rgb(TEXT_PRIMARY)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, window, cx| on_click_date(window, cx))
                                .child(params.snapshot.formatted_date_range())
                                .child(render_ui_icon(
                                    UiIcon::ChevronDown,
                                    10.0,
                                    hex_hsla(TEXT_MUTED, 0.8),
                                )),
                        ),
                )
                .when_some(params.snapshot.cursor_backfill_progress, |el, (done, total)| {
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .pt(px(1.0))
                            .child(
                                div()
                                    .w(px(5.5))
                                    .h(px(5.5))
                                    .rounded_full()
                                    .bg(hex_rgb(0x3FD8B6)),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(hex_hsla(0x6AE6CB, 0.90))
                                    .child(format!("Cursor 逐日同步 {done}/{total}")),
                            ),
                    )
                }),
        )
        // Compact KPI strip: Daily/Monthly Avg + Peak + Active Days (with span subtitle)
        .child(
            div()
                .flex()
                .items_stretch()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(10.0))
                        .bg(hex_rgb(CARD_SURFACE))
                        .border_1()
                        .border_color(rgba(0xffffff0c))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(2.0))
                        .child(div().text_size(px(10.5)).text_color(hex_rgb(TEXT_MUTED)).child(kpi1_label))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(hex_rgb(TEXT_PRIMARY))
                                .child(kpi1_val),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(10.0))
                        .bg(hex_rgb(CARD_SURFACE))
                        .border_1()
                        .border_color(rgba(0xffffff0c))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(2.0))
                        .child(div().text_size(px(10.5)).text_color(hex_rgb(TEXT_MUTED)).child(kpi2_label))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(hex_rgb(TEXT_PRIMARY))
                                .child(kpi2_val),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(10.0))
                        .bg(hex_rgb(CARD_SURFACE))
                        .border_1()
                        .border_color(rgba(0xffffff0c))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(1.5))
                        .child(div().text_size(px(10.5)).text_color(hex_rgb(TEXT_MUTED)).child(kpi3_label))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(hex_rgb(TEXT_PRIMARY))
                                .child(kpi3_val),
                        )
                        .child(
                            div()
                                .text_size(px(9.5))
                                .text_color(hex_rgb(TEXT_DIM))
                                .child(kpi3_sub),
                        ),
                ),
        )
        // Stacked bar chart
        .child(chart_box)
        // Legend
        .child(legend)
        // Hovered / active day or month detail panel
        .child(inspected_panel)
}
