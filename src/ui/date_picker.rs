use chrono::{Datelike, Duration, NaiveDate};
use gpui::{
    BoxShadow, IntoElement, MouseButton, ParentElement, Styled, Window, div, point, prelude::*, px,
    rgb, rgba,
};

use crate::model::{DateRange, format_date_range};
use crate::ui::icons::{UiIcon, render_ui_icon};
use crate::ui::theme::{
    ACCENT_BLUE, CARD_BORDER_SUBTLE, CARD_POPOVER_BG, CARD_SURFACE, TEXT_DIM, TEXT_MUTED,
    TEXT_PRIMARY, hex_hsla, hex_rgb,
};

/// Persistent UI state for the interactive date-range popover.
#[derive(Debug, Clone)]
pub struct DatePickerState {
    pub view_year: i32,
    pub view_month: u32,
    pub draft_start: Option<NaiveDate>,
    pub draft_end: Option<NaiveDate>,
}

impl DatePickerState {
    pub fn for_today(today: NaiveDate) -> Self {
        Self {
            view_year: today.year(),
            view_month: today.month(),
            draft_start: None,
            draft_end: None,
        }
    }

    pub fn sync_from_range(
        &mut self,
        range: DateRange,
        display_start: Option<NaiveDate>,
        display_end: Option<NaiveDate>,
        today: NaiveDate,
    ) {
        let anchor = display_end.unwrap_or(today);
        self.view_year = anchor.year();
        self.view_month = anchor.month();
        match range {
            DateRange::Custom(a, b) => {
                let (s, e) = if a <= b { (a, b) } else { (b, a) };
                self.draft_start = Some(s);
                self.draft_end = Some(e);
            }
            _ => {
                self.draft_start = display_start;
                self.draft_end = display_end;
            }
        }
    }

    pub fn prev_month(&mut self) {
        if self.view_month == 1 {
            self.view_year -= 1;
            self.view_month = 12;
        } else {
            self.view_month -= 1;
        }
    }

    pub fn next_month(&mut self) {
        if self.view_month == 12 {
            self.view_year += 1;
            self.view_month = 1;
        } else {
            self.view_month += 1;
        }
    }

    pub fn click_day(&mut self, day: NaiveDate) {
        match (self.draft_start, self.draft_end) {
            (None, _) | (Some(_), Some(_)) => {
                self.draft_start = Some(day);
                self.draft_end = None;
            }
            (Some(s), None) => {
                if day < s {
                    self.draft_start = Some(day);
                    self.draft_end = Some(s);
                } else {
                    self.draft_end = Some(day);
                }
            }
        }
    }

    pub fn resolved_draft(&self) -> Option<(NaiveDate, NaiveDate)> {
        match (self.draft_start, self.draft_end) {
            (Some(s), Some(e)) => Some(if s <= e { (s, e) } else { (e, s) }),
            (Some(s), None) => Some((s, s)),
            _ => None,
        }
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let next_first = NaiveDate::from_ymd_opt(ny, nm, 1).unwrap();
    let this_first = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
    (next_first - this_first).num_days() as u32
}

pub struct DatePickerParams<'a> {
    pub state: &'a DatePickerState,
    pub active_range: DateRange,
    pub today: NaiveDate,
    pub min_available: Option<NaiveDate>,
    pub max_available: Option<NaiveDate>,
}

/// Interactive date range picker popover with presets and visual calendar month grid.
pub fn render_date_picker_popover<FPreset, FPrev, FNext, FDay, FApply, FReset, FClose>(
    params: DatePickerParams<'_>,
    on_select_preset: FPreset,
    on_prev_month: FPrev,
    on_next_month: FNext,
    on_click_day: FDay,
    on_apply: FApply,
    on_reset: FReset,
    on_close: FClose,
) -> impl IntoElement
where
    FPreset: Fn(DateRange, &mut Window, &mut gpui::App) + 'static,
    FPrev: Fn(&mut Window, &mut gpui::App) + 'static,
    FNext: Fn(&mut Window, &mut gpui::App) + 'static,
    FDay: Fn(NaiveDate, &mut Window, &mut gpui::App) + 'static,
    FApply: Fn(&mut Window, &mut gpui::App) + 'static,
    FReset: Fn(&mut Window, &mut gpui::App) + 'static,
    FClose: Fn(&mut Window, &mut gpui::App) + 'static,
{
    let on_preset = std::rc::Rc::new(on_select_preset);
    let on_day = std::rc::Rc::new(on_click_day);

    let presets = [
        DateRange::AllTime,
        DateRange::Today,
        DateRange::Last7Days,
        DateRange::Last30Days,
        DateRange::ThisMonth,
    ];

    let first_of_month =
        NaiveDate::from_ymd_opt(params.state.view_year, params.state.view_month, 1)
            .unwrap_or(params.today);
    let leading_blanks = first_of_month.weekday().num_days_from_sunday() as usize;
    let total_days = days_in_month(params.state.view_year, params.state.view_month) as usize;
    let grid_start = first_of_month - Duration::days(leading_blanks as i64);
    let total_cells: usize = if leading_blanks + total_days > 35 { 42 } else { 35 };

    let draft_pair = params.state.resolved_draft();
    let draft_summary = match draft_pair {
        Some((s, e)) => format_date_range(Some(s), Some(e)),
        None => "选择起止日期".to_string(),
    };

    let month_title = format!("{}年 {}月", params.state.view_year, params.state.view_month);
    let weekdays = ["日", "一", "二", "三", "四", "五", "六"];

    // Build preset pills row
    let mut preset_row = div().flex().items_center().gap(px(5.0)).w_full();
    for (idx, preset) in presets.into_iter().enumerate() {
        let active = params.active_range == preset;
        let cb = std::rc::Rc::clone(&on_preset);
        preset_row = preset_row.child(
            div()
                .id(("dp-preset", idx))
                .flex_1()
                .h(px(26.0))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(11.5))
                .font_weight(if active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::NORMAL
                })
                .when(active, |el| {
                    el.bg(hex_hsla(ACCENT_BLUE, 0.22))
                        .border_1()
                        .border_color(hex_hsla(ACCENT_BLUE, 0.65))
                        .text_color(hex_rgb(TEXT_PRIMARY))
                })
                .when(!active, |el| {
                    el.bg(hex_rgb(CARD_SURFACE))
                        .border_1()
                        .border_color(rgba(0xffffff0f))
                        .text_color(hex_hsla(TEXT_PRIMARY, 0.78))
                        .hover(|h| h.bg(rgba(0xffffff14)).text_color(hex_rgb(TEXT_PRIMARY)))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| cb(preset, window, cx))
                .child(preset.label_zh()),
        );
    }

    // Build calendar rows
    let mut cal_rows = div().flex().flex_col().gap(px(2.0)).w_full();
    for week in 0..(total_cells / 7) {
        let mut row = div().flex().items_center().w_full();
        for dow in 0..7 {
            let cell_idx: usize = week * 7 + dow;
            let day = grid_start + Duration::days(cell_idx as i64);
            let in_month = day.month() == params.state.view_month;
            let is_today = day == params.today;
            let is_future = day > params.today;

            let (is_edge, in_range) = match draft_pair {
                Some((s, e)) => (day == s || day == e, day >= s && day <= e),
                None => (false, false),
            };
            let has_data = match (params.min_available, params.max_available) {
                (Some(mn), Some(mx)) => day >= mn && day <= mx,
                _ => false,
            };

            let cb = std::rc::Rc::clone(&on_day);
            row = row.child(
                div()
                    .id(("dp-day", cell_idx))
                    .flex_1()
                    .h(px(29.0))
                    .rounded(px(7.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(is_edge, |el| {
                        el.bg(hex_rgb(ACCENT_BLUE))
                            .text_color(rgb(0xFFFFFF))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                    })
                    .when(!is_edge && in_range, |el| {
                        el.bg(hex_hsla(ACCENT_BLUE, 0.18))
                            .text_color(hex_rgb(TEXT_PRIMARY))
                    })
                    .when(!is_edge && !in_range, |el| {
                        el.text_color(if !in_month || is_future {
                            hex_hsla(TEXT_DIM, 1.0)
                        } else {
                            hex_hsla(TEXT_PRIMARY, 0.88)
                        })
                        .hover(|h| h.bg(rgba(0xffffff12)).text_color(hex_rgb(TEXT_PRIMARY)))
                    })
                    .when(is_today && !is_edge, |el| {
                        el.border_1().border_color(hex_hsla(ACCENT_BLUE, 0.55))
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| cb(day, window, cx))
                    .child(div().text_size(px(11.5)).line_height(px(13.0)).child(day.day().to_string()))
                    .when(has_data && !is_edge && in_month, |el| {
                        el.child(
                            div()
                                .w(px(3.0))
                                .h(px(3.0))
                                .mt(px(1.0))
                                .rounded_full()
                                .bg(hex_hsla(ACCENT_BLUE, 0.65)),
                        )
                    }),
            );
        }
        cal_rows = cal_rows.child(row);
    }

    // Popover overlay container (clicking backdrop closes popover)
    div()
        .id("date-picker-backdrop")
        .absolute()
        .inset_0()
        .bg(rgba(0x0000005c))
        .rounded(px(20.0))
        .flex()
        .flex_col()
        .items_center()
        .pt(px(142.0))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            on_close(window, cx);
        })
        .child(
            div()
                .id("date-picker-panel")
                .w(px(332.0))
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
                // Quick preset pills
                .child(preset_row)
                // Divider
                .child(div().w_full().h(px(1.0)).bg(rgba(0xffffff0f)))
                // Month navigation header
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(2.0))
                        .child(
                            div()
                                .id("dp-prev-month")
                                .w(px(26.0))
                                .h(px(26.0))
                                .rounded(px(7.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|h| h.bg(rgba(0xffffff14)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, window, cx| on_prev_month(window, cx))
                                .child(render_ui_icon(
                                    UiIcon::ChevronLeft,
                                    14.0,
                                    hex_hsla(TEXT_PRIMARY, 0.8),
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(hex_rgb(TEXT_PRIMARY))
                                .child(month_title),
                        )
                        .child(
                            div()
                                .id("dp-next-month")
                                .w(px(26.0))
                                .h(px(26.0))
                                .rounded(px(7.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|h| h.bg(rgba(0xffffff14)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, window, cx| on_next_month(window, cx))
                                .child(render_ui_icon(
                                    UiIcon::ChevronRight,
                                    14.0,
                                    hex_hsla(TEXT_PRIMARY, 0.8),
                                )),
                        ),
                )
                // Weekday labels
                .child(
                    div()
                        .flex()
                        .items_center()
                        .w_full()
                        .children(weekdays.into_iter().map(|wd| {
                            div()
                                .flex_1()
                                .flex()
                                .justify_center()
                                .text_size(px(10.5))
                                .text_color(hex_rgb(TEXT_MUTED))
                                .child(wd)
                        })),
                )
                // Calendar grid
                .child(cal_rows)
                // Footer: draft summary + Reset + Apply
                .child(
                    div()
                        .pt(px(6.0))
                        .border_t_1()
                        .border_color(rgba(0xffffff0f))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(hex_rgb(TEXT_MUTED))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(draft_summary),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("dp-reset")
                                        .h(px(26.0))
                                        .px(px(10.0))
                                        .rounded(px(7.0))
                                        .bg(hex_rgb(CARD_SURFACE))
                                        .border_1()
                                        .border_color(rgba(0xffffff12))
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .text_size(px(11.5))
                                        .text_color(hex_hsla(TEXT_PRIMARY, 0.8))
                                        .hover(|h| h.bg(rgba(0xffffff16)).text_color(hex_rgb(TEXT_PRIMARY)))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(move |_, window, cx| on_reset(window, cx))
                                        .child("重置"),
                                )
                                .child(
                                    div()
                                        .id("dp-apply")
                                        .h(px(26.0))
                                        .px(px(12.0))
                                        .rounded(px(7.0))
                                        .bg(hex_rgb(ACCENT_BLUE))
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .text_size(px(11.5))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(0xFFFFFF))
                                        .hover(|h| h.bg(rgb(0x6D9CFA)))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(move |_, window, cx| on_apply(window, cx))
                                        .child("应用"),
                                ),
                        ),
                ),
        )
}
