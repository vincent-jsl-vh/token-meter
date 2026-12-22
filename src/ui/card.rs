use std::cell::Cell;
use std::rc::Rc;

use chrono::NaiveDate;
use gpui::{
    Bounds, BoxShadow, Hsla, IntoElement, MouseButton, MouseDownEvent, ParentElement, PathBuilder,
    Pixels, ScrollHandle, Styled, Window, bounds, canvas, div, fill, linear_color_stop,
    linear_gradient, point, prelude::*, px, rgb, rgba, size,
};

use crate::config::{CURSOR_TTL_1D, CURSOR_TTL_1H, CURSOR_TTL_6H, CURSOR_TTL_MANUAL};
use crate::model::{
    DashboardSnapshot, DateRange, MetricMode, ModelRow, QueryFilter, SourceHealth, ToolSource,
    format_percentage, format_tokens_compact, format_tokens_exact,
};
use crate::ui::date_picker::{DatePickerParams, DatePickerState, render_date_picker_popover};
use crate::ui::gauge::{GaugeRenderParams, render_arc_gauge};
use crate::ui::icons::{
    UiIcon, render_agent_badge, render_other_models_stack, render_ui_icon,
};
use crate::ui::theme::{
    ACCENT_BLUE, CARD_BG, CARD_BG_TOP, CARD_BORDER_SUBTLE, CARD_POPOVER_BG, CARD_RADIUS,
    CARD_SHADOW_PAD_BOTTOM, CARD_SHADOW_PAD_TOP, CARD_SHADOW_PAD_X, CARD_SURFACE, CARD_WIDTH,
    DASHED_BORDER, PROGRESS_TRACK, STATUS_ERR, STATUS_MUTED, STATUS_OK, STATUS_STALE, TEXT_DIM,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, hex_hsla, hex_rgb, relative_luminance,
};
use crate::ui::trend_chart::{TrendChartParams, TrendGranularity, render_trend_view};

pub const CARD_HEIGHT: f32 = 780.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CardTab {
    #[default]
    Overview,
    DailyTrend,
}

pub struct CardRenderState<'a> {
    pub snapshot: &'a DashboardSnapshot,
    pub query: QueryFilter,
    pub tab: CardTab,
    pub hovered_segment: Option<usize>,
    pub hovered_total: bool,
    pub expanded_model_id: Option<&'a str>,
    pub other_expanded: bool,
    pub date_picker_open: bool,
    pub date_picker_state: &'a DatePickerState,
    pub filter_popover_open: bool,
    pub always_on_top: bool,
    pub show_orb: bool,
    pub cursor_ttl_secs: u64,
    pub cursor_syncing: bool,
    pub refreshing: bool,
    pub toast_message: Option<&'a str>,
    pub trend_granularity: TrendGranularity,
    pub hovered_trend_day: Option<usize>,
    pub today: NaiveDate,
    pub gauge_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    pub chart_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    pub card_scroll_handle: &'a ScrollHandle,
    pub filter_scroll_handle: &'a ScrollHandle,
}

#[derive(Clone)]
pub struct CardActions {
    pub on_toggle_tab: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_toggle_filter_popover: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_collapse_to_orb: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_gutter_collapse: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_hover_segment: Rc<dyn Fn(Option<usize>, &mut Window, &mut gpui::App)>,
    pub on_hover_total: Rc<dyn Fn(bool, &mut Window, &mut gpui::App)>,
    pub on_click_model: Rc<dyn Fn(String, &mut Window, &mut gpui::App)>,
    pub on_toggle_other: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_toggle_date_picker: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_select_preset_range: Rc<dyn Fn(DateRange, &mut Window, &mut gpui::App)>,
    pub on_date_prev_month: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_date_next_month: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_date_click_day: Rc<dyn Fn(NaiveDate, &mut Window, &mut gpui::App)>,
    pub on_date_apply: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_date_reset: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_select_tool_filter: Rc<dyn Fn(Option<ToolSource>, &mut Window, &mut gpui::App)>,
    pub on_toggle_source_enabled: Rc<dyn Fn(ToolSource, bool, &mut Window, &mut gpui::App)>,
    pub on_select_metric_mode: Rc<dyn Fn(MetricMode, &mut Window, &mut gpui::App)>,
    pub on_toggle_always_on_top: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_toggle_show_orb: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_select_cursor_ttl: Rc<dyn Fn(u64, &mut Window, &mut gpui::App)>,
    pub on_sync_cursor_now: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_refresh_now: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_share_png: Rc<dyn Fn(&mut Window, &mut gpui::App)>,
    pub on_select_trend_granularity: Rc<dyn Fn(TrendGranularity, &mut Window, &mut gpui::App)>,
    pub on_hover_trend_day: Rc<dyn Fn(Option<usize>, &mut Window, &mut gpui::App)>,
}

/// Renders the exact split right-aligned 3.5px progress bar from the reference screenshot:
/// `[left muted gray track (1 - pct)] [4px dark gap] [right colored fill bar (pct)]`.
fn render_right_aligned_bar(percentage: f64, color_hex: u32, highlighted: bool, has_tokens: bool) -> impl IntoElement {
    let pct = (percentage as f32 / 100.0).clamp(0.0, 1.0);
    canvas(
        |_, _, _| (),
        move |b: Bounds<Pixels>, _, window: &mut Window, _| {
            let ox = f32::from(b.origin.x);
            let oy = f32::from(b.origin.y);
            let w = f32::from(b.size.width);
            if w <= 2.0 {
                return;
            }
            let bar_h = 3.5_f32;
            let y = oy + (f32::from(b.size.height) - bar_h) * 0.5;
            let rad = bar_h * 0.5;

            if !has_tokens || pct <= 0.0001 {
                let full = bounds(point(px(ox), px(y)), size(px(w), px(bar_h)));
                window.paint_quad(fill(full, hex_hsla(PROGRESS_TRACK, 0.85)).corner_radii(px(rad)));
                return;
            }

            let fill_w = (w * pct).clamp(4.0, w);
            let gap = 4.0_f32;
            let track_w = (w - fill_w - gap).max(0.0);

            if track_w >= 2.0 {
                let track = bounds(point(px(ox), px(y)), size(px(track_w), px(bar_h)));
                let track_alpha = if highlighted { 0.95 } else { 0.80 };
                window.paint_quad(
                    fill(track, hex_hsla(PROGRESS_TRACK, track_alpha)).corner_radii(px(rad)),
                );
            }

            let bar_x = ox + w - fill_w;
            let fill_rect = bounds(point(px(bar_x), px(y)), size(px(fill_w), px(bar_h)));
            window.paint_quad(fill(fill_rect, hex_hsla(color_hex, 1.0)).corner_radii(px(rad)));
        },
    )
    .w_full()
    .h(px(4.5))
}

/// Computes `(thumb_top_offset, thumb_height)` for the minimal right-edge scrollbar pill.
/// Returns `None` when the container does not overflow (`max_scroll_y <= 1.0`).
pub fn compute_scrollbar_thumb(
    viewport_h: f32,
    scroll_offset_y: f32,
    max_scroll_y: f32,
) -> Option<(f32, f32)> {
    if max_scroll_y <= 1.0 || viewport_h <= 24.0 {
        return None;
    }
    let pad = 10.0_f32;
    let track_h = (viewport_h - pad * 2.0).max(24.0);
    let content_h = viewport_h + max_scroll_y;
    let thumb_h = ((viewport_h / content_h) * track_h).clamp(28.0, track_h);
    // GPUI scroll offsets are negative as content scrolls down (`0.0` at top, `-max_scroll_y` at bottom).
    let scrolled = (-scroll_offset_y).clamp(0.0, max_scroll_y);
    let ratio = (scrolled / max_scroll_y).clamp(0.0, 1.0);
    let thumb_top = pad + ratio * (track_h - thumb_h);
    Some((thumb_top, thumb_h))
}

/// Renders a sleek, zero-layout-shift right-edge scrollbar indicator driven directly by `ScrollHandle`.
fn render_scrollbar_overlay(scroll_handle: ScrollHandle) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b: Bounds<Pixels>, _, window: &mut Window, _| {
            let max_y = f32::from(scroll_handle.max_offset().y);
            let offset_y = f32::from(scroll_handle.offset().y);
            let view_h = f32::from(b.size.height);
            let Some((thumb_top, thumb_h)) = compute_scrollbar_thumb(view_h, offset_y, max_y)
            else {
                return;
            };
            let thumb_w = 3.5_f32;
            let x = f32::from(b.origin.x) + f32::from(b.size.width) - thumb_w - 3.5;
            let y = f32::from(b.origin.y) + thumb_top;
            let rect = bounds(point(px(x), px(y)), size(px(thumb_w), px(thumb_h)));
            window.paint_quad(fill(rect, rgba(0xffffff32)).corner_radii(px(thumb_w * 0.5)));
        },
    )
    .absolute()
    .top_0()
    .right_0()
    .bottom_0()
    .w(px(10.0))
}

/// Renders a crisp dashed rounded rectangle border via GPUI `PathBuilder::dash_array`.
fn render_dashed_border_canvas(radius: f32, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b: Bounds<Pixels>, _, window: &mut Window, _| {
            let inset = 0.75_f32;
            let x0 = f32::from(b.origin.x) + inset;
            let y0 = f32::from(b.origin.y) + inset;
            let x1 = f32::from(b.origin.x) + f32::from(b.size.width) - inset;
            let y1 = f32::from(b.origin.y) + f32::from(b.size.height) - inset;
            let w = (x1 - x0).max(0.0);
            let h = (y1 - y0).max(0.0);
            if w <= 4.0 || h <= 4.0 {
                return;
            }
            let r = radius.min(w * 0.5).min(h * 0.5);

            let mut pb = PathBuilder::stroke(px(1.1)).dash_array(&[px(4.5), px(3.5)]);
            pb.move_to(point(px(x0 + r), px(y0)));
            pb.line_to(point(px(x1 - r), px(y0)));
            pb.curve_to(point(px(x1), px(y0 + r)), point(px(x1), px(y0)));
            pb.line_to(point(px(x1), px(y1 - r)));
            pb.curve_to(point(px(x1 - r), px(y1)), point(px(x1), px(y1)));
            pb.line_to(point(px(x0 + r), px(y1)));
            pb.curve_to(point(px(x0), px(y1 - r)), point(px(x0), px(y1)));
            pb.line_to(point(px(x0), px(y0 + r)));
            pb.curve_to(point(px(x0 + r), px(y0)), point(px(x0), px(y0)));
            pb.close();

            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        },
    )
    .absolute()
    .inset_0()
}

fn render_model_drawer(row: &ModelRow) -> impl IntoElement {
    let total_all = row.breakdown.total_include_cache().max(1);
    let cells = [
        ("Input", row.breakdown.input_tokens, 0x5B8FF9),
        ("Output", row.breakdown.output_tokens, 0x4EC9B0),
        ("Cache Read", row.breakdown.cache_read_tokens, 0x9E8CFC),
        ("Cache Write", row.breakdown.cache_write_tokens, 0xD9AB87),
    ];

    let metric_grid = div()
        .flex()
        .flex_wrap()
        .gap(px(6.0))
        .children(cells.into_iter().map(move |(label, val, dot_hex)| {
            let share = (val as f64 / total_all as f64) * 100.0;
            div()
                .w(px(167.0))
                .px(px(9.0))
                .py(px(6.0))
                .rounded(px(8.0))
                .bg(rgba(0x141519d8))
                .border_1()
                .border_color(rgba(0xffffff0d))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .w(px(5.5))
                                        .h(px(5.5))
                                        .rounded_full()
                                        .bg(hex_rgb(dot_hex)),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(hex_rgb(TEXT_MUTED))
                                        .child(label),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(hex_rgb(TEXT_DIM))
                                .child(format!("{share:.0}%")),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(hex_rgb(TEXT_PRIMARY))
                        .child(format_tokens_exact(val)),
                )
        }));

    let mut tools_list = div().flex().flex_col().gap(px(4.0)).w_full();
    for share in &row.tool_shares {
        tools_list = tools_list.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(11.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .px(px(6.0))
                                .py(px(1.5))
                                .rounded(px(5.0))
                                .bg(rgba(0xffffff0f))
                                .text_size(px(10.5))
                                .text_color(hex_hsla(TEXT_PRIMARY, 0.88))
                                .child(share.tool.display_name()),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(hex_rgb(TEXT_DIM))
                                .child(format!("{} 次调用", share.event_count)),
                        ),
                )
                .child(
                    div()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(hex_hsla(TEXT_PRIMARY, 0.90))
                        .child(format_tokens_exact(share.tokens)),
                ),
        );
    }

    div()
        .mt(px(8.0))
        .p(px(10.0))
        .rounded(px(11.0))
        .bg(hex_rgb(CARD_SURFACE))
        .border_1()
        .border_color(hex_rgb(CARD_BORDER_SUBTLE))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(metric_grid)
        .when(!row.tool_shares.is_empty(), |el| {
            el.child(div().w_full().h(px(1.0)).bg(rgba(0xffffff0c)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(hex_rgb(TEXT_DIM))
                                .child("来源工具分布"),
                        )
                        .child(tools_list),
                )
        })
}

fn render_model_row(
    idx: usize,
    row: &ModelRow,
    is_hovered: bool,
    any_hovered: bool,
    is_expanded: bool,
    actions: &CardActions,
) -> impl IntoElement {
    let on_hover = Rc::clone(&actions.on_hover_segment);
    let on_click = Rc::clone(&actions.on_click_model);
    let model_id = row.model_id.clone();

    let dimmed = any_hovered && !is_hovered;

    div()
        .id(("model-row", idx))
        .w_full()
        .px(px(6.0))
        .py(px(6.5))
        .rounded(px(12.0))
        .cursor_pointer()
        .when(is_hovered || is_expanded, |s| s.bg(rgba(0xffffff08)))
        .when(dimmed, |s| s.opacity(0.62))
        .on_hover(move |h: &bool, window, cx| {
            on_hover(if *h { Some(idx) } else { None }, window, cx);
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            on_click(model_id.clone(), window, cx);
        })
        .flex()
        .flex_col()
        .gap(px(9.0))
        // Upper flex row: provider badge + model name/subtitle + right-aligned count & %
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .min_w_0()
                        .flex_1()
                        .child(render_agent_badge(row.primary_tool, row.color_hex, 36.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(1.5))
                                .child(
                                    div()
                                        .text_size(px(14.5))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .line_height(px(19.0))
                                        .text_color(hex_rgb(TEXT_PRIMARY))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(row.display_name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .line_height(px(16.0))
                                        .text_color(hex_rgb(TEXT_MUTED))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(row.subtitle.clone()),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(1.5))
                        .child(
                            div()
                                .text_size(px(14.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .line_height(px(19.0))
                                .text_color(hex_rgb(TEXT_PRIMARY))
                                .child(format_tokens_compact(row.tokens)),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .line_height(px(16.0))
                                .text_color(hex_rgb(TEXT_MUTED))
                                .child(format_percentage(row.percentage)),
                        ),
                ),
        )
        // Lower full-width 3.5px right-aligned split progress bar
        .child(render_right_aligned_bar(
            row.percentage,
            row.color_hex,
            is_hovered,
            row.tokens > 0,
        ))
        // Expandable inline breakdown drawer
        .when(is_expanded, |el| el.child(render_model_drawer(row)))
}

fn render_other_models_card(
    state: &CardRenderState<'_>,
    actions: &CardActions,
) -> impl IntoElement {
    let other = &state.snapshot.other_models;
    let other_seg_idx = state.snapshot.top_models.len();
    let is_hovered = state.hovered_segment == Some(other_seg_idx);
    let any_hovered = state.hovered_segment.is_some();
    let dimmed = any_hovered && !is_hovered;

    let on_hover = Rc::clone(&actions.on_hover_segment);
    let on_toggle = Rc::clone(&actions.on_toggle_other);

    let border_col = if is_hovered || state.other_expanded {
        hex_hsla(0x525663, 0.95)
    } else {
        hex_hsla(DASHED_BORDER, 0.95)
    };

    let mut container = div()
        .id("other-models-card")
        .relative()
        .w_full()
        .rounded(px(14.0))
        .when(is_hovered || state.other_expanded, |s| {
            s.bg(rgba(0xffffff05))
        })
        .when(dimmed, |s| s.opacity(0.62))
        .on_hover(move |h: &bool, window, cx| {
            on_hover(if *h { Some(other_seg_idx) } else { None }, window, cx);
        })
        // Crisp dashed rounded border painted via canvas
        .child(render_dashed_border_canvas(14.0, border_col))
        // Clickable summary header ONLY (never wraps expanded list so clicks inside list never collapse Other models)
        .child(
            div()
                .id("other-models-header")
                .relative()
                .w_full()
                .px(px(14.0))
                .py(px(13.0))
                .rounded(px(14.0))
                .cursor_pointer()
                .hover(|h| h.bg(rgba(0xffffff06)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    on_toggle(window, cx);
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .min_w_0()
                        .child(render_other_models_stack())
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(1.5))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .child(
                                            div()
                                                .text_size(px(14.5))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .line_height(px(19.0))
                                                .text_color(hex_rgb(TEXT_PRIMARY))
                                                .child("Other models"),
                                        )
                                        .child(render_ui_icon(
                                            UiIcon::ChevronDown,
                                            11.0,
                                            hex_hsla(
                                                TEXT_MUTED,
                                                if state.other_expanded { 0.95 } else { 0.65 },
                                            ),
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .line_height(px(16.0))
                                        .text_color(hex_rgb(TEXT_MUTED))
                                        .child(if state.other_expanded {
                                            format!("{} · 点击收起", other.model_count)
                                        } else {
                                            other.model_count.to_string()
                                        }),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(1.5))
                        .child(
                            div()
                                .text_size(px(14.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .line_height(px(19.0))
                                .text_color(hex_rgb(TEXT_PRIMARY))
                                .child(format_tokens_compact(other.tokens)),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .line_height(px(16.0))
                                .text_color(hex_rgb(TEXT_MUTED))
                                .child(format_percentage(other.percentage)),
                        ),
                ),
        );

    if state.other_expanded && !other.models.is_empty() {
        // Expanded list lives directly in unified `#card-body-scroll` flow (no nested scroll trap!).
        let mut list = div()
            .id("other-models-expanded-list")
            .relative()
            .w_full()
            .px(px(12.0))
            .pb(px(12.0))
            .pt(px(8.0))
            .border_t_1()
            .border_color(rgba(0xffffff0f))
            .flex()
            .flex_col()
            .gap(px(6.0));

        for (i, m) in other.models.iter().enumerate() {
            let on_click_m = Rc::clone(&actions.on_click_model);
            let m_id = m.model_id.clone();
            let expanded = state.expanded_model_id == Some(m.model_id.as_str());
            list = list.child(
                div()
                    .id(("other-row", i))
                    .w_full()
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .hover(|h| h.bg(rgba(0xffffff08)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| on_click_m(m_id.clone(), window, cx))
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .min_w_0()
                                    .flex_1()
                                    .child(render_agent_badge(m.primary_tool, m.color_hex, 24.0))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(hex_rgb(TEXT_PRIMARY))
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .child(m.display_name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(hex_rgb(TEXT_DIM))
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .child(m.subtitle.clone()),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_end()
                                    .flex_shrink_0()
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(hex_rgb(TEXT_PRIMARY))
                                            .child(format_tokens_compact(m.tokens)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(hex_rgb(TEXT_MUTED))
                                            .child(format_percentage(m.percentage)),
                                    ),
                            ),
                    )
                    .when(expanded, |el| el.child(render_model_drawer(m))),
            );
        }
        container = container.child(list);
    }

    container
}

fn health_dot_color(health: SourceHealth) -> u32 {
    match health {
        SourceHealth::Ok => STATUS_OK,
        SourceHealth::Stale => STATUS_STALE,
        SourceHealth::Error => STATUS_ERR,
        SourceHealth::Unavailable => STATUS_MUTED,
    }
}

fn render_filter_popover(state: &CardRenderState<'_>, actions: &CardActions) -> impl IntoElement {
    let on_close = Rc::clone(&actions.on_toggle_filter_popover);

    let mut tool_pills = div().flex().flex_wrap().gap(px(6.0)).w_full();

    // "全部" pill
    let all_active = state.query.tool_filter.is_none();
    let on_all = Rc::clone(&actions.on_select_tool_filter);
    tool_pills = tool_pills.child(
        div()
            .id("filter-tool-all")
            .h(px(27.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .flex()
            .items_center()
            .gap(px(5.0))
            .cursor_pointer()
            .text_size(px(11.5))
            .when(all_active, |el| {
                el.bg(hex_hsla(ACCENT_BLUE, 0.22))
                    .border_1()
                    .border_color(hex_hsla(ACCENT_BLUE, 0.65))
                    .text_color(hex_rgb(TEXT_PRIMARY))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
            })
            .when(!all_active, |el| {
                el.bg(hex_rgb(CARD_SURFACE))
                    .border_1()
                    .border_color(rgba(0xffffff10))
                    .text_color(hex_hsla(TEXT_PRIMARY, 0.78))
                    .hover(|h| h.bg(rgba(0xffffff16)))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| on_all(None, window, cx))
            .child("全部"),
    );

    // Show only currently enabled sources in the filter pills so disabled optional sources never clutter.
    let enabled_statuses: Vec<_> = state
        .snapshot
        .source_status
        .iter()
        .filter(|s| s.enabled)
        .collect();
    for (idx, status) in enabled_statuses.iter().enumerate() {
        let tool = status.tool;
        let active = state.query.tool_filter == Some(tool);
        let dot_col = health_dot_color(status.health);
        let on_sel = Rc::clone(&actions.on_select_tool_filter);

        tool_pills = tool_pills.child(
            div()
                .id(("filter-tool", idx))
                .h(px(27.0))
                .px(px(9.0))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .gap(px(5.5))
                .cursor_pointer()
                .text_size(px(11.5))
                .when(active, |el| {
                    el.bg(hex_hsla(ACCENT_BLUE, 0.22))
                        .border_1()
                        .border_color(hex_hsla(ACCENT_BLUE, 0.65))
                        .text_color(hex_rgb(TEXT_PRIMARY))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                })
                .when(!active, |el| {
                    el.bg(hex_rgb(CARD_SURFACE))
                        .border_1()
                        .border_color(rgba(0xffffff10))
                        .text_color(hex_hsla(TEXT_PRIMARY, 0.80))
                        .hover(|h| h.bg(rgba(0xffffff16)))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| on_sel(Some(tool), window, cx))
                .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(hex_rgb(dot_col)))
                .child(tool.display_name()),
        );
    }

    // Metric mode segmented toggle
    let inc_active = state.query.metric_mode == MetricMode::IncludeCache;
    let on_inc = Rc::clone(&actions.on_select_metric_mode);
    let on_exc = Rc::clone(&actions.on_select_metric_mode);

    let on_pin = Rc::clone(&actions.on_toggle_always_on_top);
    let on_orb = Rc::clone(&actions.on_toggle_show_orb);
    let on_sync_cursor = Rc::clone(&actions.on_sync_cursor_now);

    // Cursor sync frequency preset pills: 1 天 (default), 6 小时, 1 小时, 仅手动
    let cursor_presets: [(&'static str, u64); 4] = [
        ("1 天", CURSOR_TTL_1D),
        ("6 小时", CURSOR_TTL_6H),
        ("1 小时", CURSOR_TTL_1H),
        ("仅手动", CURSOR_TTL_MANUAL),
    ];
    let mut cursor_ttl_pills = div().flex().items_center().gap(px(5.0)).w_full();
    for (idx, (label, ttl_val)) in cursor_presets.into_iter().enumerate() {
        let active = state.cursor_ttl_secs == ttl_val;
        let on_sel_ttl = Rc::clone(&actions.on_select_cursor_ttl);
        cursor_ttl_pills = cursor_ttl_pills.child(
            div()
                .id(("cursor-ttl-preset", idx))
                .flex_1()
                .h(px(26.0))
                .rounded(px(7.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(11.0))
                .when(active, |el| {
                    el.bg(hex_hsla(ACCENT_BLUE, 0.22))
                        .border_1()
                        .border_color(hex_hsla(ACCENT_BLUE, 0.65))
                        .text_color(hex_rgb(TEXT_PRIMARY))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                })
                .when(!active, |el| {
                    el.bg(hex_rgb(CARD_SURFACE))
                        .border_1()
                        .border_color(rgba(0xffffff10))
                        .text_color(hex_hsla(TEXT_PRIMARY, 0.78))
                        .hover(|h| h.bg(rgba(0xffffff16)).text_color(hex_rgb(TEXT_PRIMARY)))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| on_sel_ttl(ttl_val, window, cx))
                .child(label),
        );
    }

    // Interactive source enable/disable & status rows (core 4 + optional WorkBuddy/OpenCode)
    let mut status_lines = div().flex().flex_col().gap(px(4.0)).w_full();
    for (idx, s) in state.snapshot.source_status.iter().enumerate() {
        let tool = s.tool;
        let enabled = s.enabled;
        let is_optional = tool.is_optional();
        let dot_col = if enabled {
            health_dot_color(s.health)
        } else if s.detected {
            tool.brand_color_hex()
        } else {
            STATUS_MUTED
        };
        let (status_txt, status_col) = if enabled {
            match s.health {
                SourceHealth::Ok | SourceHealth::Stale => {
                    (format!("{} 条", s.event_count), hex_hsla(TEXT_DIM, 1.0))
                }
                SourceHealth::Unavailable => ("未检测到".to_string(), hex_hsla(TEXT_DIM, 1.0)),
                SourceHealth::Error => (
                    s.message
                        .clone()
                        .unwrap_or_else(|| "同步异常".to_string()),
                    hex_hsla(STATUS_ERR, 0.90),
                ),
            }
        } else if s.detected {
            ("已检测到本地日志".to_string(), hex_hsla(tool.brand_color_hex(), 0.92))
        } else {
            ("未检测到".to_string(), hex_hsla(TEXT_DIM, 0.85))
        };

        let on_toggle_src = Rc::clone(&actions.on_toggle_source_enabled);

        status_lines = status_lines.child(
            div()
                .id(("src-toggle-row", idx))
                .h(px(27.0))
                .px(px(7.0))
                .rounded(px(7.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .cursor_pointer()
                .hover(|h| h.bg(rgba(0xffffff0b)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| on_toggle_src(tool, !enabled, window, cx))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .child(div().w(px(5.5)).h(px(5.5)).rounded_full().flex_shrink_0().bg(hex_rgb(dot_col)))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(if enabled {
                                    hex_rgb(TEXT_PRIMARY)
                                } else {
                                    hex_rgb(TEXT_SECONDARY)
                                })
                                .whitespace_nowrap()
                                .child(tool.display_name()),
                        )
                        .when(is_optional, |el| {
                            el.child(
                                div()
                                    .px(px(4.5))
                                    .py(px(0.5))
                                    .rounded(px(4.0))
                                    .bg(rgba(0xffffff0c))
                                    .text_size(px(9.0))
                                    .text_color(hex_rgb(TEXT_MUTED))
                                    .child("可选"),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .flex_shrink_0()
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(status_col)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .max_w(px(96.0))
                                .child(status_txt),
                        )
                        .child(render_mini_toggle_pill(enabled, tool.brand_color_hex())),
                ),
        );
    }

    div()
        .id("filter-popover-backdrop")
        .absolute()
        .inset_0()
        .bg(rgba(0x00000048))
        .rounded(px(CARD_RADIUS))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            on_close(window, cx);
        })
        .child(
            div()
                .id("filter-popover-panel")
                .absolute()
                .top(px(46.0))
                .right(px(16.0))
                .w(px(312.0))
                .max_h(px(650.0))
                .overflow_y_scroll()
                .track_scroll(state.filter_scroll_handle)
                .p(px(14.0))
                .rounded(px(16.0))
                .bg(hex_rgb(CARD_POPOVER_BG))
                .border_1()
                .border_color(hex_rgb(CARD_BORDER_SUBTLE))
                .shadow(vec![BoxShadow {
                    color: rgba(0x000000a8).into(),
                    offset: point(px(0.0), px(12.0)),
                    blur_radius: px(28.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .flex()
                .flex_col()
                .gap(px(11.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                // Tool source filter
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(7.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(hex_rgb(TEXT_MUTED))
                                .child("数据来源筛选"),
                        )
                        .child(tool_pills),
                )
                // Metric mode toggle
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(7.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(hex_rgb(TEXT_MUTED))
                                .child("统计口径"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("metric-include-cache")
                                        .flex_1()
                                        .h(px(28.0))
                                        .rounded(px(8.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .text_size(px(11.0))
                                        .when(inc_active, |el| {
                                            el.bg(hex_hsla(ACCENT_BLUE, 0.22))
                                                .border_1()
                                                .border_color(hex_hsla(ACCENT_BLUE, 0.65))
                                                .text_color(hex_rgb(TEXT_PRIMARY))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                        })
                                        .when(!inc_active, |el| {
                                            el.bg(hex_rgb(CARD_SURFACE))
                                                .border_1()
                                                .border_color(rgba(0xffffff10))
                                                .text_color(hex_hsla(TEXT_PRIMARY, 0.78))
                                                .hover(|h| h.bg(rgba(0xffffff16)))
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(move |_, window, cx| {
                                            on_inc(MetricMode::IncludeCache, window, cx)
                                        })
                                        .child("含缓存全量"),
                                )
                                .child(
                                    div()
                                        .id("metric-exclude-cache")
                                        .flex_1()
                                        .h(px(28.0))
                                        .rounded(px(8.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .text_size(px(11.0))
                                        .when(!inc_active, |el| {
                                            el.bg(hex_hsla(ACCENT_BLUE, 0.22))
                                                .border_1()
                                                .border_color(hex_hsla(ACCENT_BLUE, 0.65))
                                                .text_color(hex_rgb(TEXT_PRIMARY))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                        })
                                        .when(inc_active, |el| {
                                            el.bg(hex_rgb(CARD_SURFACE))
                                                .border_1()
                                                .border_color(rgba(0xffffff10))
                                                .text_color(hex_hsla(TEXT_PRIMARY, 0.78))
                                                .hover(|h| h.bg(rgba(0xffffff16)))
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(move |_, window, cx| {
                                            on_exc(MetricMode::ExcludeCache, window, cx)
                                        })
                                        .child("去缓存 (In+Out)"),
                                ),
                        ),
                )
                // Cursor sync frequency setting + explicit manual sync button
                .child(
                    div()
                        .pt(px(8.0))
                        .border_t_1()
                        .border_color(rgba(0xffffff0f))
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
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(hex_rgb(TEXT_MUTED))
                                        .child("Cursor 同步频率"),
                                )
                                .child(
                                    div()
                                        .id("btn-cursor-sync-now")
                                        .px(px(7.0))
                                        .py(px(2.0))
                                        .rounded(px(6.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .cursor_pointer()
                                        .bg(rgba(0xffffff0a))
                                        .text_size(px(10.5))
                                        .text_color(if state.cursor_syncing {
                                            hex_hsla(0x6AE6CB, 0.92)
                                        } else {
                                            hex_hsla(ACCENT_BLUE, 0.92)
                                        })
                                        .hover(|h| {
                                            h.bg(rgba(0xffffff16))
                                                .text_color(hex_rgb(TEXT_PRIMARY))
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(move |_, window, cx| on_sync_cursor(window, cx))
                                        .child(render_ui_icon(
                                            UiIcon::Refresh,
                                            10.5,
                                            if state.cursor_syncing {
                                                hex_hsla(0x6AE6CB, 0.92)
                                            } else {
                                                hex_hsla(ACCENT_BLUE, 0.90)
                                            },
                                        ))
                                        .child(if state.cursor_syncing {
                                            "同步中..."
                                        } else {
                                            "立即同步"
                                        }),
                                ),
                        )
                        .child(cursor_ttl_pills),
                )
                // Window options: Always-on-top & Show Orb
                .child(
                    div()
                        .pt(px(8.0))
                        .border_t_1()
                        .border_color(rgba(0xffffff0f))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("opt-always-on-top")
                                .h(px(30.0))
                                .px(px(8.0))
                                .rounded(px(8.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .cursor_pointer()
                                .hover(|h| h.bg(rgba(0xffffff0c)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, window, cx| on_pin(window, cx))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.0))
                                        .child(render_ui_icon(
                                            UiIcon::Pin,
                                            13.0,
                                            if state.always_on_top {
                                                hex_hsla(ACCENT_BLUE, 1.0)
                                            } else {
                                                hex_hsla(TEXT_MUTED, 0.85)
                                            },
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(hex_rgb(TEXT_PRIMARY))
                                                .child("挂件置顶"),
                                        ),
                                )
                                .child(render_toggle_pill(state.always_on_top)),
                        )
                        .child(
                            div()
                                .id("opt-show-orb")
                                .h(px(30.0))
                                .px(px(8.0))
                                .rounded(px(8.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .cursor_pointer()
                                .hover(|h| h.bg(rgba(0xffffff0c)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, window, cx| on_orb(window, cx))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.0))
                                        .child(render_ui_icon(
                                            UiIcon::MinimizeOrb,
                                            13.0,
                                            if state.show_orb {
                                                hex_hsla(ACCENT_BLUE, 1.0)
                                            } else {
                                                hex_hsla(TEXT_MUTED, 0.85)
                                            },
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(hex_rgb(TEXT_PRIMARY))
                                                .child("显示圆形挂件"),
                                        ),
                                )
                                .child(render_toggle_pill(state.show_orb)),
                        ),
                )
                // Per-source enable/disable & sync status section
                .when(!state.snapshot.source_status.is_empty(), |el| {
                    el.child(
                        div()
                            .pt(px(8.0))
                            .border_t_1()
                            .border_color(rgba(0xffffff0f))
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(hex_rgb(TEXT_MUTED))
                                    .child("数据源开关与状态"),
                            )
                            .child(status_lines),
                    )
                }),
        )
}

fn render_mini_toggle_pill(enabled: bool, accent_hex: u32) -> impl IntoElement {
    let knob_hex = if enabled && relative_luminance(accent_hex) > 0.62 {
        0x16181F
    } else {
        0xFFFFFF
    };
    div()
        .w(px(26.0))
        .h(px(15.0))
        .p(px(1.5))
        .rounded_full()
        .bg(if enabled {
            hex_rgb(accent_hex)
        } else {
            rgb(0x2F3139)
        })
        .flex()
        .items_center()
        .when(enabled, |el| el.justify_end())
        .when(!enabled, |el| el.justify_start())
        .child(div().w(px(12.0)).h(px(12.0)).rounded_full().bg(rgb(knob_hex)))
}

fn render_toggle_pill(enabled: bool) -> impl IntoElement {
    div()
        .w(px(32.0))
        .h(px(18.0))
        .p(px(2.0))
        .rounded_full()
        .bg(if enabled {
            hex_rgb(ACCENT_BLUE)
        } else {
            rgb(0x2F3139)
        })
        .flex()
        .items_center()
        .when(enabled, |el| el.justify_end())
        .when(!enabled, |el| el.justify_start())
        .child(div().w(px(14.0)).h(px(14.0)).rounded_full().bg(rgb(0xFFFFFF)))
}

/// Top-level expanded dark stats card matching the reference screenshot with 1:1 fidelity.
pub fn render_card(state: CardRenderState<'_>, actions: CardActions) -> impl IntoElement {
    let filter_active =
        state.query.tool_filter.is_some() || state.query.metric_mode != MetricMode::IncludeCache;

    // Overview tab body
    let body_content = match state.tab {
        CardTab::Overview => {
            let on_hover_seg = Rc::clone(&actions.on_hover_segment);
            let on_click_model_for_gauge = Rc::clone(&actions.on_click_model);
            let on_toggle_other_for_gauge = Rc::clone(&actions.on_toggle_other);
            let on_hover_total = Rc::clone(&actions.on_hover_total);
            let on_click_date = Rc::clone(&actions.on_toggle_date_picker);

            let top_ids: Vec<String> = state
                .snapshot
                .top_models
                .iter()
                .map(|m| m.model_id.clone())
                .collect();

            let gauge = render_arc_gauge(
                GaugeRenderParams {
                    snapshot: state.snapshot,
                    hovered_segment: state.hovered_segment,
                    hovered_total: state.hovered_total,
                    date_picker_open: state.date_picker_open,
                    gauge_bounds_cell: Rc::clone(&state.gauge_bounds_cell),
                },
                move |seg, window, cx| on_hover_seg(seg, window, cx),
                move |seg_idx, window, cx| {
                    if let Some(id) = top_ids.get(seg_idx) {
                        on_click_model_for_gauge(id.clone(), window, cx);
                    } else {
                        on_toggle_other_for_gauge(window, cx);
                    }
                },
                move |h, window, cx| on_hover_total(h, window, cx),
                move |window, cx| on_click_date(window, cx),
            );

            let mut rows_col = div().w_full().flex().flex_col().gap(px(11.0));
            if state.snapshot.top_models.is_empty() {
                rows_col = rows_col.child(
                    div()
                        .w_full()
                        .py(px(36.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(hex_rgb(TEXT_SECONDARY))
                                .child("当前筛选范围暂无模型数据"),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(hex_rgb(TEXT_DIM))
                                .child("点击上方日期或筛选按钮切换范围"),
                        ),
                );
            } else {
                let any_hovered = state.hovered_segment.is_some();
                for (idx, row) in state.snapshot.top_models.iter().enumerate() {
                    let is_hovered = state.hovered_segment == Some(idx);
                    let is_expanded = state.expanded_model_id == Some(row.model_id.as_str());
                    rows_col = rows_col.child(render_model_row(
                        idx,
                        row,
                        is_hovered,
                        any_hovered,
                        is_expanded,
                        &actions,
                    ));
                }
            }

            div()
                .w_full()
                .pt(px(20.0))
                .pb(px(14.0))
                .px(px(18.0))
                .flex()
                .flex_col()
                .gap(px(15.0))
                .child(gauge)
                .child(rows_col)
                .when(state.snapshot.other_models.model_count > 0, |el| {
                    el.child(
                        div()
                            .px(px(4.0))
                            .pt(px(2.0))
                            .child(render_other_models_card(&state, &actions)),
                    )
                })
        }
        CardTab::DailyTrend => {
            let on_hover_day = Rc::clone(&actions.on_hover_trend_day);
            let on_click_date = Rc::clone(&actions.on_toggle_date_picker);
            let on_select_gran = Rc::clone(&actions.on_select_trend_granularity);
            div().w_full().child(render_trend_view(
                TrendChartParams {
                    snapshot: state.snapshot,
                    granularity: state.trend_granularity,
                    hovered_bar: state.hovered_trend_day,
                    chart_bounds_cell: Rc::clone(&state.chart_bounds_cell),
                },
                move |d, window, cx| on_hover_day(d, window, cx),
                move |window, cx| on_click_date(window, cx),
                move |g, window, cx| on_select_gran(g, window, cx),
            ))
        }
    };

    // Subtle footer matching screenshot: `Top 5 models · Updates every min · ↓ Share`
    let footer_left = match (state.query.tool_filter, state.query.metric_mode) {
        (Some(t), MetricMode::ExcludeCache) => format!("{} · 去缓存", t.short_name()),
        (Some(t), MetricMode::IncludeCache) => format!("Top 5 · {}", t.short_name()),
        (None, MetricMode::ExcludeCache) => "Top 5 models · 去缓存".to_string(),
        (None, MetricMode::IncludeCache) => "Top 5 models".to_string(),
    };
    let refresh_label = if state.refreshing {
        "Refreshing..."
    } else {
        "Updates every min"
    };

    let on_refresh = Rc::clone(&actions.on_refresh_now);
    let on_share = Rc::clone(&actions.on_share_png);

    let footer = div()
        .w_full()
        .pt(px(12.0))
        .pb(px(18.0))
        .px(px(20.0))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(7.0))
        .text_size(px(12.0))
        .text_color(hex_rgb(TEXT_MUTED))
        .child(div().child(footer_left))
        .child(div().text_color(hex_rgb(TEXT_DIM)).child("·"))
        .child(
            div()
                .id("footer-refresh-trigger")
                .cursor_pointer()
                .rounded(px(5.0))
                .px(px(3.0))
                .hover(|h| h.text_color(hex_rgb(TEXT_PRIMARY)).bg(rgba(0xffffff0c)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| on_refresh(window, cx))
                .child(refresh_label),
        )
        .child(div().text_color(hex_rgb(TEXT_DIM)).child("·"))
        .child(
            div()
                .id("footer-share-trigger")
                .cursor_pointer()
                .rounded(px(5.0))
                .px(px(4.0))
                .py(px(1.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .hover(|h| h.text_color(hex_rgb(TEXT_PRIMARY)).bg(rgba(0xffffff0c)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| on_share(window, cx))
                .child(render_ui_icon(
                    UiIcon::DownloadShare,
                    12.5,
                    hex_hsla(TEXT_MUTED, 0.90),
                ))
                .child(
                    div()
                        .border_b_1()
                        .border_color(hex_hsla(TEXT_MUTED, 0.55))
                        .line_height(px(14.0))
                        .child("Share"),
                ),
        );

    // Top-right minimal subtle micro-controls (stay low-contrast until hovered!)
    let on_tab = Rc::clone(&actions.on_toggle_tab);
    let on_filter = Rc::clone(&actions.on_toggle_filter_popover);
    let on_collapse = Rc::clone(&actions.on_collapse_to_orb);
    let trend_active = state.tab == CardTab::DailyTrend;

    let micro_controls = div()
        .absolute()
        .top(px(14.0))
        .right(px(14.0))
        .flex()
        .items_center()
        .gap(px(3.0))
        .child(
            div()
                .id("ctrl-toggle-tab")
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(trend_active, |el| el.bg(hex_hsla(ACCENT_BLUE, 0.18)))
                .when(!trend_active, |el| el.opacity(0.45))
                .hover(|h| h.opacity(1.0).bg(rgba(0xffffff12)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| on_tab(window, cx))
                .child(render_ui_icon(
                    if trend_active {
                        UiIcon::GaugeRing
                    } else {
                        UiIcon::ChartBar
                    },
                    14.0,
                    if trend_active {
                        hex_hsla(ACCENT_BLUE, 1.0)
                    } else {
                        hex_hsla(TEXT_PRIMARY, 0.85)
                    },
                )),
        )
        .child(
            div()
                .id("ctrl-toggle-filter")
                .relative()
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(state.filter_popover_open || filter_active, |el| {
                    el.bg(hex_hsla(ACCENT_BLUE, 0.16))
                })
                .when(!state.filter_popover_open && !filter_active, |el| {
                    el.opacity(0.45)
                })
                .hover(|h| h.opacity(1.0).bg(rgba(0xffffff12)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| on_filter(window, cx))
                .child(render_ui_icon(
                    UiIcon::Sliders,
                    14.0,
                    if state.filter_popover_open || filter_active {
                        hex_hsla(ACCENT_BLUE, 1.0)
                    } else {
                        hex_hsla(TEXT_PRIMARY, 0.85)
                    },
                ))
                .when(filter_active, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(4.0))
                            .right(px(4.0))
                            .w(px(5.0))
                            .h(px(5.0))
                            .rounded_full()
                            .bg(hex_rgb(ACCENT_BLUE)),
                    )
                }),
        )
        .child(
            div()
                .id("ctrl-collapse-orb")
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .opacity(0.45)
                .hover(|h| h.opacity(1.0).bg(rgba(0xffffff12)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| on_collapse(window, cx))
                .child(render_ui_icon(
                    UiIcon::MinimizeOrb,
                    14.0,
                    hex_hsla(TEXT_PRIMARY, 0.85),
                )),
        );

    // Date picker popover if open
    let date_popover = if state.date_picker_open {
        let on_preset = Rc::clone(&actions.on_select_preset_range);
        let on_prev = Rc::clone(&actions.on_date_prev_month);
        let on_next = Rc::clone(&actions.on_date_next_month);
        let on_day = Rc::clone(&actions.on_date_click_day);
        let on_apply = Rc::clone(&actions.on_date_apply);
        let on_reset = Rc::clone(&actions.on_date_reset);
        let on_close = Rc::clone(&actions.on_toggle_date_picker);

        Some(render_date_picker_popover(
            DatePickerParams {
                state: state.date_picker_state,
                active_range: state.query.date_range,
                today: state.today,
                min_available: state.snapshot.min_available_date,
                max_available: state.snapshot.max_available_date,
            },
            move |r, w, cx| on_preset(r, w, cx),
            move |w, cx| on_prev(w, cx),
            move |w, cx| on_next(w, cx),
            move |d, w, cx| on_day(d, w, cx),
            move |w, cx| on_apply(w, cx),
            move |w, cx| on_reset(w, cx),
            move |w, cx| on_close(w, cx),
        ))
    } else {
        None
    };

    // Outer transparent shadow gutter: `#token-meter-card` uses GPUI's native `on_mouse_down_out`
    // so clicks strictly inside the 420x780 card hitbox can NEVER accidentally trigger gutter collapse.
    let on_gutter = Rc::clone(&actions.on_gutter_collapse);
    let scrollbar_handle = state.card_scroll_handle.clone();

    div()
        .id("card-shadow-gutter")
        .size_full()
        .pl(px(CARD_SHADOW_PAD_X))
        .pr(px(CARD_SHADOW_PAD_X))
        .pt(px(CARD_SHADOW_PAD_TOP))
        .pb(px(CARD_SHADOW_PAD_BOTTOM))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .id("token-meter-card")
                .relative()
                .w(px(CARD_WIDTH))
                .max_w_full()
                .h_full()
                .max_h(px(CARD_HEIGHT))
                .rounded(px(CARD_RADIUS))
                .overflow_hidden()
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(hex_hsla(CARD_BG_TOP, 1.0), 0.0),
                    linear_color_stop(hex_hsla(CARD_BG, 1.0), 0.24),
                ))
                .border_1()
                .border_color(rgba(0xffffff16))
                .shadow(vec![
                    BoxShadow {
                        color: rgba(0x00000022).into(),
                        offset: point(px(0.0), px(2.0)),
                        blur_radius: px(6.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                    BoxShadow {
                        color: rgba(0x00000028).into(),
                        offset: point(px(0.0), px(10.0)),
                        blur_radius: px(22.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                ])
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(move |ev: &MouseDownEvent, window, cx| {
                    if ev.button == MouseButton::Left {
                        on_gutter(window, cx);
                    }
                })
                .flex()
                .flex_col()
                // Unified scrollable middle area + sleek right-edge scrollbar indicator
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(
                            div()
                                .id("card-body-scroll")
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(state.card_scroll_handle)
                                .child(body_content),
                        )
                        .child(render_scrollbar_overlay(scrollbar_handle)),
                )
                // Clean pinned footer
                .child(footer)
                // Delicate 1px top inner glass specular highlight sheen
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(22.0))
                        .right(px(22.0))
                        .h(px(1.0))
                        .bg(rgba(0xffffff0f)),
                )
                // Top-right minimal subtle micro-controls
                .child(micro_controls)
                // Toast notification pill (e.g. Share PNG copied)
                .when_some(state.toast_message, |el, msg| {
                    el.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom(px(52.0))
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .px(px(14.0))
                                    .py(px(7.0))
                                    .rounded_full()
                                    .bg(rgba(0x1f222af2))
                                    .border_1()
                                    .border_color(rgba(0xffffff24))
                                    .shadow(vec![BoxShadow {
                                        color: rgba(0x00000080).into(),
                                        offset: point(px(0.0), px(6.0)),
                                        blur_radius: px(16.0),
                                        spread_radius: px(0.0),
                                        inset: false,
                                    }])
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(render_ui_icon(
                                        UiIcon::Check,
                                        13.0,
                                        hex_hsla(STATUS_OK, 1.0),
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(hex_rgb(TEXT_PRIMARY))
                                            .child(msg.to_string()),
                                    ),
                            ),
                    )
                })
                // Floating Date Picker popover
                .when_some(date_popover, |el, pop| el.child(pop))
                // Floating Filter/Options popover
                .when(state.filter_popover_open, |el| {
                    el.child(render_filter_popover(&state, &actions))
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::compute_scrollbar_thumb;

    #[test]
    fn scrollbar_thumb_computes_visibility_and_travel_bounds() {
        assert_eq!(compute_scrollbar_thumb(700.0, 0.0, 0.0), None);
        assert_eq!(compute_scrollbar_thumb(700.0, 0.0, 0.5), None);

        let (top0, h0) = compute_scrollbar_thumb(700.0, 0.0, 600.0).expect("scrollable");
        let (top_mid, h_mid) = compute_scrollbar_thumb(700.0, -300.0, 600.0).expect("mid");
        let (top_end, h_end) = compute_scrollbar_thumb(700.0, -600.0, 600.0).expect("end");

        assert!((top0 - 10.0).abs() < 0.01);
        assert!((h0 - h_mid).abs() < 0.01 && (h0 - h_end).abs() < 0.01);
        assert!(top_mid > top0 && top_end > top_mid);
        assert!((top_end + h_end - 690.0).abs() < 0.05);
    }
}
