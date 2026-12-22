use std::cell::Cell;
use std::f32::consts::PI;
use std::rc::Rc;

use gpui::{
    Bounds, IntoElement, LineJoin, MouseButton, MouseMoveEvent, ParentElement, PathBuilder,
    PathStyle, Pixels, Point, StrokeOptions, Styled, Window, canvas, div, linear_color_stop,
    linear_gradient, point, prelude::*, px, rgba,
};

use crate::model::{DashboardSnapshot, format_tokens_compact, format_tokens_exact};
use crate::ui::icons::{UiIcon, render_ui_icon};
use crate::ui::theme::{
    TEXT_MUTED, TEXT_PRIMARY, hex_hsla, hex_rgb, segment_gradient_pair, segment_rim_color,
};

/// Logical geometry of the hero semi-circular arc gauge matching the reference image.
pub const GAUGE_WIDTH: f32 = 376.0;
pub const GAUGE_HEIGHT: f32 = 204.0;
const OUTER_RADIUS: f32 = 166.0;
const INNER_RADIUS: f32 = 108.0;
const SEGMENT_GAP_PX: f32 = 4.4;
const CORNER_RADIUS_PX: f32 = 4.4;
const MIN_SEG_ANGLE: f32 = 0.048;

#[derive(Debug, Clone)]
pub struct GaugeSegment {
    /// `0..5` for Top 5 model rows, `5` (or `top_models.len()`) for Other models.
    pub index: usize,
    pub label: String,
    pub tokens: u64,
    pub percentage: f64,
    pub color_hex: u32,
    pub start_angle: f32,
    pub end_angle: f32,
}

/// Computes angular layout for Top 5 models + Other models across `[PI -> 0]`.
pub fn build_gauge_segments(snapshot: &DashboardSnapshot) -> Vec<GaugeSegment> {
    let mut raw: Vec<(usize, String, u64, f64, u32)> = Vec::new();
    for (idx, m) in snapshot.top_models.iter().enumerate() {
        if m.tokens > 0 {
            raw.push((
                idx,
                m.display_name.clone(),
                m.tokens,
                m.percentage,
                m.color_hex,
            ));
        }
    }
    if snapshot.other_models.tokens > 0 {
        raw.push((
            snapshot.top_models.len(),
            "Other models".to_string(),
            snapshot.other_models.tokens,
            snapshot.other_models.percentage,
            snapshot.other_models.color_hex,
        ));
    }

    if raw.is_empty() {
        return Vec::new();
    }

    let total: f64 = raw.iter().map(|r| r.2 as f64).sum();
    if total <= 0.0 {
        return Vec::new();
    }

    // Enforce a minimum angular floor so small models still render crisp readable chips.
    let mut spans: Vec<f32> = raw
        .iter()
        .map(|r| ((r.2 as f64 / total) as f32) * PI)
        .collect();

    if spans.len() > 1 {
        let mut deficit = 0.0_f32;
        let mut surplus_total = 0.0_f32;
        for s in &mut spans {
            if *s < MIN_SEG_ANGLE {
                deficit += MIN_SEG_ANGLE - *s;
                *s = MIN_SEG_ANGLE;
            } else {
                surplus_total += *s - MIN_SEG_ANGLE;
            }
        }
        if deficit > 0.0 && surplus_total > 0.001 {
            for s in &mut spans {
                if *s > MIN_SEG_ANGLE {
                    let take = deficit * ((*s - MIN_SEG_ANGLE) / surplus_total);
                    *s = (*s - take).max(MIN_SEG_ANGLE);
                }
            }
        }
        // Normalize exact sum to PI.
        let sum: f32 = spans.iter().sum();
        if sum > 0.0 {
            for s in &mut spans {
                *s = *s * PI / sum;
            }
        }
    } else {
        spans[0] = PI;
    }

    let mut out = Vec::with_capacity(raw.len());
    let mut cursor = PI;
    for (i, (idx, label, tokens, percentage, color_hex)) in raw.into_iter().enumerate() {
        let span = spans[i];
        let start_angle = cursor;
        let end_angle = (cursor - span).max(0.0);
        cursor = end_angle;
        out.push(GaugeSegment {
            index: idx,
            label,
            tokens,
            percentage,
            color_hex,
            start_angle,
            end_angle,
        });
    }
    out
}

#[inline]
fn polar_pt(cx: f32, cy: f32, r: f32, theta: f32) -> Point<Pixels> {
    point(px(cx + r * theta.cos()), px(cy - r * theta.sin()))
}

#[inline]
fn lerp_pt(a: Point<Pixels>, b: Point<Pixels>, t: f32) -> Point<Pixels> {
    let ax = f32::from(a.x);
    let ay = f32::from(a.y);
    let bx = f32::from(b.x);
    let by = f32::from(b.y);
    point(px(ax + (bx - ax) * t), px(ay + (by - ay) * t))
}

#[inline]
fn dist_pt(a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    let dx = f32::from(b.x) - f32::from(a.x);
    let dy = f32::from(b.y) - f32::from(a.y);
    (dx * dx + dy * dy).sqrt()
}

/// Traces a rounded annular wedge with parallel constant-width gaps into `pb`.
fn trace_rounded_wedge(
    pb: &mut PathBuilder,
    cx: f32,
    cy: f32,
    r_inner: f32,
    r_outer: f32,
    seg_start: f32,
    seg_end: f32,
    has_left_gap: bool,
    has_right_gap: bool,
    extra_gap_inset: f32,
) {
    let half_gap = SEGMENT_GAP_PX * 0.5;
    let left_px = if has_left_gap {
        half_gap + extra_gap_inset
    } else {
        extra_gap_inset
    };
    let right_px = if has_right_gap {
        half_gap + extra_gap_inset
    } else {
        extra_gap_inset
    };

    let d_out_l = left_px / r_outer;
    let d_out_r = right_px / r_outer;
    let d_in_l = left_px / r_inner;
    let d_in_r = right_px / r_inner;

    let mut a0_out = seg_start - d_out_l;
    let mut a1_out = seg_end + d_out_r;
    let mut a0_in = seg_start - d_in_l;
    let mut a1_in = seg_end + d_in_r;

    if a0_out <= a1_out + 0.004 {
        let mid = (seg_start + seg_end) * 0.5;
        a0_out = mid + 0.003;
        a1_out = mid - 0.003;
    }
    if a0_in <= a1_in + 0.004 {
        let mid = (seg_start + seg_end) * 0.5;
        a0_in = mid + 0.003;
        a1_in = mid - 0.003;
    }

    let p_a = polar_pt(cx, cy, r_outer, a0_out); // outer-left
    let p_b = polar_pt(cx, cy, r_outer, a1_out); // outer-right
    let p_c = polar_pt(cx, cy, r_inner, a1_in); // inner-right
    let p_d = polar_pt(cx, cy, r_inner, a0_in); // inner-left

    let left_len = dist_pt(p_d, p_a).max(1.0);
    let right_len = dist_pt(p_b, p_c).max(1.0);
    let inner_arc_len = (a0_in - a1_in).max(0.0) * r_inner;
    let outer_arc_len = (a0_out - a1_out).max(0.0) * r_outer;

    let cr = CORNER_RADIUS_PX
        .min(left_len * 0.35)
        .min(right_len * 0.35)
        .min(inner_arc_len * 0.38)
        .min(outer_arc_len * 0.38)
        .max(0.0);

    let ca_out = cr / r_outer;
    let ca_in = cr / r_inner;
    let t_left = (cr / left_len).clamp(0.0, 0.45);
    let t_right = (cr / right_len).clamp(0.0, 0.45);

    let p_a_in = lerp_pt(p_d, p_a, 1.0 - t_left);
    let p_a_arc = polar_pt(cx, cy, r_outer, a0_out - ca_out);
    let p_b_in = lerp_pt(p_b, p_c, t_right);
    let p_c_out = lerp_pt(p_b, p_c, 1.0 - t_right);
    let p_c_arc = polar_pt(cx, cy, r_inner, a1_in + ca_in);
    let p_d_out = lerp_pt(p_d, p_a, t_left);

    pb.move_to(p_a_in);
    if cr > 0.25 {
        pb.curve_to(p_a_arc, p_a);
    } else {
        pb.line_to(p_a);
    }

    // Outer arc from (a0_out - ca_out) down to (a1_out + ca_out)
    let out_start = a0_out - ca_out;
    let out_end = a1_out + ca_out;
    let out_steps = (((out_start - out_end).abs() * 48.0).ceil() as usize).clamp(4, 96);
    for i in 1..=out_steps {
        let t = i as f32 / out_steps as f32;
        let theta = out_start + (out_end - out_start) * t;
        pb.line_to(polar_pt(cx, cy, r_outer, theta));
    }

    if cr > 0.25 {
        pb.curve_to(p_b_in, p_b);
    } else {
        pb.line_to(p_b);
    }
    pb.line_to(p_c_out);

    if cr > 0.25 {
        pb.curve_to(p_c_arc, p_c);
    } else {
        pb.line_to(p_c);
    }

    // Inner arc from (a1_in + ca_in) up to (a0_in - ca_in)
    let in_start = a1_in + ca_in;
    let in_end = a0_in - ca_in;
    let in_steps = (((in_end - in_start).abs() * 40.0).ceil() as usize).clamp(4, 80);
    for i in 1..=in_steps {
        let t = i as f32 / in_steps as f32;
        let theta = in_start + (in_end - in_start) * t;
        pb.line_to(polar_pt(cx, cy, r_inner, theta));
    }

    if cr > 0.25 {
        pb.curve_to(p_d_out, p_d);
    } else {
        pb.line_to(p_d);
    }
    pb.line_to(p_a_in);
    pb.close();
}

/// Builds both the filled wedge and its crisp 1.0px inset jewel-rim stroke contour.
fn build_rounded_wedge_fill_and_rim(
    cx: f32,
    cy: f32,
    r_inner: f32,
    r_outer: f32,
    seg_start: f32,
    seg_end: f32,
    has_left_gap: bool,
    has_right_gap: bool,
) -> (Option<gpui::Path>, Option<gpui::Path>) {
    let mut fill_pb = PathBuilder::fill();
    trace_rounded_wedge(
        &mut fill_pb,
        cx,
        cy,
        r_inner,
        r_outer,
        seg_start,
        seg_end,
        has_left_gap,
        has_right_gap,
        0.0,
    );

    let mut rim_pb = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: 1.0,
        line_join: LineJoin::Round,
        ..Default::default()
    }));
    trace_rounded_wedge(
        &mut rim_pb,
        cx,
        cy,
        r_inner + 0.5,
        r_outer - 0.5,
        seg_start,
        seg_end,
        has_left_gap,
        has_right_gap,
        0.45,
    );

    (fill_pb.build().ok(), rim_pb.build().ok())
}

/// Hit-tests a pointer position in window coordinates against the semi-circular gauge segments.
pub fn hit_test_gauge_segment(
    bounds: Bounds<Pixels>,
    mouse_pos: Point<Pixels>,
    segments: &[GaugeSegment],
) -> Option<usize> {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 1.0 || h <= 1.0 || segments.is_empty() {
        return None;
    }
    let cx = f32::from(bounds.origin.x) + w * 0.5;
    let cy = f32::from(bounds.origin.y) + h - 14.0;
    let dx = f32::from(mouse_pos.x) - cx;
    let dy = cy - f32::from(mouse_pos.y);

    if dy < -4.0 {
        return None;
    }
    let r = (dx * dx + dy * dy).sqrt();
    if r < INNER_RADIUS - 4.0 || r > OUTER_RADIUS + 8.0 {
        return None;
    }
    let theta = dy.max(0.0).atan2(dx).clamp(0.0, PI);
    for seg in segments {
        if theta <= seg.start_angle + 0.005 && theta >= seg.end_angle - 0.005 {
            return Some(seg.index);
        }
    }
    None
}

pub struct GaugeRenderParams<'a> {
    pub snapshot: &'a DashboardSnapshot,
    pub hovered_segment: Option<usize>,
    pub hovered_total: bool,
    pub date_picker_open: bool,
    pub gauge_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
}

/// Estimates visual advance width (in em units) of a bold hero token readout string.
pub fn weighted_hero_em_width(text: &str) -> f32 {
    let raw: f32 = text
        .chars()
        .map(|ch| match ch {
            'M' | 'W' => 0.94,
            'B' | 'K' | 'G' | 'T' => 0.74,
            '0'..='9' => 0.68,
            '.' | ',' => 0.32,
            ' ' => 0.28,
            _ => 0.66,
        })
        .sum();
    // Account for bold weight optical width expansion on DirectWrite / CoreText.
    (raw * 1.08).max(1.0)
}

/// Computes the exact horizontal inner chord width of the semicircular arch at height `h_above_base`.
#[inline]
pub fn arch_inner_chord_width(r_inner: f32, h_above_base: f32) -> f32 {
    if h_above_base <= 0.0 {
        return r_inner * 2.0;
    }
    if h_above_base >= r_inner {
        return 0.0;
    }
    2.0 * (r_inner * r_inner - h_above_base * h_above_base).sqrt()
}

/// Fits the centered hero readout font size strictly inside the inner arch chord width at its
/// actual vertical position, guaranteeing generous dark breathing room in both idle and hovered states.
pub fn compute_hero_font_size(text: &str, hovered_with_pill: bool) -> f32 {
    let em_w = weighted_hero_em_width(text);
    // Use the hovered inner radius (106.5) as the conservative envelope when a wedge expands inward.
    let r_in = if hovered_with_pill {
        INNER_RADIUS - 1.5
    } else {
        INNER_RADIUS
    };
    let (min_fs, max_fs, base_y, horiz_margin) = if hovered_with_pill {
        // Stack sits at bottom=8px (cy-6): date(~20) + gap(3) + pill(~19) + gap(3) => ~42px above cy.
        (20.0_f32, 29.0_f32, 42.0_f32, 56.0_f32)
    } else {
        // Default stack sits at bottom=14px (cy): date(~21) + gap(4.5) => ~26px above cy.
        (22.0_f32, 36.0_f32, 26.0_f32, 52.0_f32)
    };

    let mut fs = max_fs;
    for _ in 0..3 {
        let y_top = base_y + fs * 0.92;
        let chord = arch_inner_chord_width(r_in, y_top);
        let safe_w = (chord - horiz_margin).max(60.0);
        let fit = (safe_w / em_w).clamp(min_fs, max_fs);
        if (fit - fs).abs() < 0.25 {
            fs = fit;
            break;
        }
        fs = fit;
    }
    fs.clamp(min_fs, max_fs)
}

/// Renders the segmented semi-circular arc gauge + centered hero total & clickable date range.
pub fn render_arc_gauge<FHoverSeg, FClickSeg, FHoverTotal, FClickDate>(
    params: GaugeRenderParams<'_>,
    on_hover_segment: FHoverSeg,
    on_click_segment: FClickSeg,
    on_hover_total: FHoverTotal,
    on_click_date: FClickDate,
) -> impl IntoElement
where
    FHoverSeg: Fn(Option<usize>, &mut Window, &mut gpui::App) + 'static,
    FClickSeg: Fn(usize, &mut Window, &mut gpui::App) + 'static,
    FHoverTotal: Fn(bool, &mut Window, &mut gpui::App) + 'static,
    FClickDate: Fn(&mut Window, &mut gpui::App) + 'static,
{
    let segments = build_gauge_segments(params.snapshot);
    let hovered = params.hovered_segment;
    let hovered_total = params.hovered_total;
    let date_picker_open = params.date_picker_open;

    // Determine center readout: show hovered segment details or full total.
    let (has_active_seg, center_big, exact_label) =
        match hovered.and_then(|h| segments.iter().find(|s| s.index == h)) {
            Some(seg) => (
                true,
                format_tokens_compact(seg.tokens),
                format!("{} · {} tokens", seg.label, format_tokens_exact(seg.tokens)),
            ),
            None => (
                false,
                params.snapshot.formatted_total(),
                format!("{} tokens", params.snapshot.formatted_total_exact()),
            ),
        };
    let date_label = params.snapshot.formatted_date_range();
    let show_detail_pill = hovered_total || has_active_seg;
    let hero_font_size = compute_hero_font_size(&center_big, show_detail_pill);
    let hero_line_height = (hero_font_size * 1.12).round();
    let is_long_date = date_label.chars().count() > 18;
    let date_font_size = if is_long_date { 11.0 } else { 12.5 };
    let date_line_height = if is_long_date { 14.0 } else { 16.0 };
    let center_bottom = if show_detail_pill { 8.0 } else { 14.0 };
    let center_gap = if show_detail_pill { 3.0 } else { 4.5 };

    let segs_paint = segments.clone();
    let segs_move = segments.clone();
    let segs_click = segments;

    let bounds_paint = Rc::clone(&params.gauge_bounds_cell);
    let bounds_move = Rc::clone(&params.gauge_bounds_cell);
    let bounds_click = Rc::clone(&params.gauge_bounds_cell);

    let on_hover_seg = Rc::new(on_hover_segment);
    let on_hover_leave = Rc::clone(&on_hover_seg);

    div()
        .id("arc-gauge-wrap")
        .relative()
        .w(px(GAUGE_WIDTH))
        .h(px(GAUGE_HEIGHT))
        .mx_auto()
        .on_mouse_move(move |ev: &MouseMoveEvent, window, cx| {
            let b = bounds_move.get();
            let hit = hit_test_gauge_segment(b, ev.position, &segs_move);
            on_hover_seg(hit, window, cx);
        })
        .on_hover(move |is_hovered: &bool, window, cx| {
            if !*is_hovered {
                on_hover_leave(None, window, cx);
            }
        })
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let b = bounds_click.get();
            if let Some(seg_idx) = hit_test_gauge_segment(b, ev.position, &segs_click) {
                cx.stop_propagation();
                on_click_segment(seg_idx, window, cx);
            }
        })
        // Vector canvas for the jewel-cut arch tiles
        .child(
            canvas(
                move |b, _, _| {
                    bounds_paint.set(b);
                },
                move |b: Bounds<Pixels>, _, window: &mut Window, _| {
                    let cx = f32::from(b.origin.x) + f32::from(b.size.width) * 0.5;
                    let cy = f32::from(b.origin.y) + f32::from(b.size.height) - 14.0;

                    if segs_paint.is_empty() {
                        let (fill_path, rim_path) = build_rounded_wedge_fill_and_rim(
                            cx,
                            cy,
                            INNER_RADIUS,
                            OUTER_RADIUS,
                            PI,
                            0.0,
                            false,
                            false,
                        );
                        if let Some(path) = fill_path {
                            let (top, bot) = segment_gradient_pair(0x2E313A, false, true, 0.85);
                            window.paint_path(
                                path,
                                linear_gradient(
                                    180.0,
                                    linear_color_stop(top, 0.0),
                                    linear_color_stop(bot, 1.0),
                                ),
                            );
                        }
                        if let Some(rim) = rim_path {
                            window.paint_path(rim, segment_rim_color(0x3A3E48, false, 0.65));
                        }
                        return;
                    }

                    let count = segs_paint.len();
                    for (i, seg) in segs_paint.iter().enumerate() {
                        let is_hl = hovered == Some(seg.index);
                        let alpha = match hovered {
                            Some(_) if is_hl => 1.0,
                            Some(_) => 0.42,
                            None => 1.0,
                        };
                        let r_out = if is_hl { OUTER_RADIUS + 4.0 } else { OUTER_RADIUS };
                        let r_in = if is_hl { INNER_RADIUS - 1.5 } else { INNER_RADIUS };

                        let has_left = i > 0;
                        let has_right = i + 1 < count;
                        let is_edge_anchor = i == 0 || i + 1 == count;

                        let (fill_path, rim_path) = build_rounded_wedge_fill_and_rim(
                            cx,
                            cy,
                            r_in,
                            r_out,
                            seg.start_angle,
                            seg.end_angle,
                            has_left,
                            has_right,
                        );
                        if let Some(path) = fill_path {
                            let (top, bot) =
                                segment_gradient_pair(seg.color_hex, is_hl, is_edge_anchor, alpha);
                            window.paint_path(
                                path,
                                linear_gradient(
                                    180.0,
                                    linear_color_stop(top, 0.0),
                                    linear_color_stop(bot, 1.0),
                                ),
                            );
                        }
                        if let Some(rim) = rim_path {
                            window.paint_path(rim, segment_rim_color(seg.color_hex, is_hl, alpha));
                        }
                    }
                },
            )
            .size_full(),
        )
        // Centered total + clickable date range sitting naturally inside the arch cavity
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(center_bottom))
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .gap(px(center_gap))
                .child(
                    div()
                        .id("gauge-total-readout")
                        .relative()
                        .px(px(6.0))
                        .py(px(0.5))
                        .rounded(px(8.0))
                        .cursor_default()
                        .on_hover(move |h: &bool, window, cx| {
                            on_hover_total(*h, window, cx);
                        })
                        .child(
                            div()
                                .text_size(px(hero_font_size))
                                .font_weight(gpui::FontWeight::BOLD)
                                .line_height(px(hero_line_height))
                                .text_color(hex_rgb(TEXT_PRIMARY))
                                .whitespace_nowrap()
                                .child(center_big),
                        ),
                )
                .when(show_detail_pill, |el| {
                    el.child(
                        div()
                            .max_w(px(174.0))
                            .px(px(8.0))
                            .py(px(1.5))
                            .rounded_full()
                            .bg(rgba(0x23252ce8))
                            .border_1()
                            .border_color(rgba(0xffffff16))
                            .text_size(px(10.0))
                            .line_height(px(14.0))
                            .text_color(hex_hsla(TEXT_PRIMARY, 0.88))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(exact_label),
                    )
                })
                .child(
                    div()
                        .id("gauge-date-trigger")
                        .max_w(px(196.0))
                        .px(px(if is_long_date { 6.0 } else { 9.0 }))
                        .py(px(2.5))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .gap(px(if is_long_date { 3.0 } else { 4.0 }))
                        .cursor_pointer()
                        .when(date_picker_open, |s| {
                            s.bg(rgba(0xffffff14)).text_color(hex_rgb(TEXT_PRIMARY))
                        })
                        .when(!date_picker_open, |s| {
                            s.text_color(hex_rgb(TEXT_MUTED))
                                .hover(|h| h.bg(rgba(0xffffff0f)).text_color(hex_rgb(TEXT_PRIMARY)))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, window, cx| {
                            on_click_date(window, cx);
                        })
                        .child(
                            div()
                                .text_size(px(date_font_size))
                                .line_height(px(date_line_height))
                                .whitespace_nowrap()
                                .child(date_label),
                        )
                        .child(render_ui_icon(
                            UiIcon::ChevronDown,
                            if is_long_date { 10.0 } else { 11.0 },
                            hex_hsla(TEXT_MUTED, 0.72),
                        )),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hero_font_fits_strictly_inside_arch_chord_idle_and_hovered() {
        let idle_short = compute_hero_font_size("25.8B", false);
        let idle_wide = compute_hero_font_size("882.9M", false);
        let hover_wide = compute_hero_font_size("882.9M", true);
        let hover_ultra = compute_hero_font_size("1,234.5B", true);

        assert!((34.0..=36.0).contains(&idle_short), "idle_short={idle_short}");
        assert!((29.0..=33.0).contains(&idle_wide), "idle_wide={idle_wide}");
        assert!((23.5..=27.5).contains(&hover_wide), "hover_wide={hover_wide}");
        assert!(hover_ultra >= 20.0 && hover_ultra < hover_wide, "hover_ultra={hover_ultra}");

        // Verify exact geometric clearance at top of hovered wide string inside r_in=106.5:
        let width_px = hover_wide * weighted_hero_em_width("882.9M");
        let chord_px = arch_inner_chord_width(INNER_RADIUS - 1.5, 42.0 + hover_wide * 0.92);
        assert!(
            chord_px - width_px >= 50.0,
            "hovered 882.9M width={width_px:.1} should have >=50px clearance inside chord={chord_px:.1}"
        );
    }
}
