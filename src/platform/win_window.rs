//! Cross-platform GPUI 0.3.0 floating Orb / expanded Card window controller.
//!
//! - Windows (`#[cfg(windows)]`): borderless transparent `WS_POPUP` host with `WS_EX_TOOLWINDOW`,
//!   configurable `WS_EX_TOPMOST`, Win11 `ACCENT_DISABLED` + DWM shadow/border suppression,
//!   RawInput click-through outside the orb circle, generous unclipped shadow-bleed host dimensions,
//!   smooth 4px-threshold multi-monitor orb drag, and smart `MonitorFromPoint` + `GetMonitorInfoW`
//!   card anchoring clamped strictly inside the active monitor's `rcWork`.
//! - macOS / Linux (`#[cfg(not(windows))]`): clean GPUI-friendly window state controller exposing
//!   the exact same public API (`WinWindowController` / `PlatformWindowController`) with zero
//!   Windows crate imports.

pub const WINDOW_TITLE: &str = "Token Meter";
pub const ORB_DIAMETER: f32 = 64.0;
pub const ORB_WINDOW_W: f32 = 240.0;
pub const ORB_WINDOW_H: f32 = 168.0;

/// Generous transparent shadow-bleed gutters around the 420×780 dark card so GPUI's soft drop
/// shadow decays completely to 0.000 alpha even over pure white (`#FFFFFF`) backgrounds.
pub const CARD_SHADOW_PAD_X: f32 = 36.0;
pub const CARD_SHADOW_PAD_TOP: f32 = 32.0;
pub const CARD_SHADOW_PAD_BOTTOM: f32 = 44.0;
pub const CARD_WINDOW_W: f32 = 420.0 + CARD_SHADOW_PAD_X * 2.0; // 492.0
pub const CARD_WINDOW_H: f32 = 780.0 + CARD_SHADOW_PAD_TOP + CARD_SHADOW_PAD_BOTTOM; // 856.0

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowMode {
    Hidden,
    Orb,
    Card,
}

impl WindowMode {
    pub(crate) fn to_u8(self) -> u8 {
        match self {
            WindowMode::Hidden => 0,
            WindowMode::Orb => 1,
            WindowMode::Card => 2,
        }
    }

    pub(crate) fn from_u8(v: u8) -> Self {
        match v {
            1 => WindowMode::Orb,
            2 => WindowMode::Card,
            _ => WindowMode::Hidden,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragUpdate {
    pub moved: bool,
    pub logical_x: f32,
    pub logical_y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragResult {
    pub was_drag: bool,
    pub logical_x: f32,
    pub logical_y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IntRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl IntRect {
    pub(crate) fn width(self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub(crate) fn height(self) -> i32 {
        (self.bottom - self.top).max(0)
    }
}

/// Clamps a window rectangle `(x, y, w, h)` strictly inside `work` with `margin` padding.
/// If `w` or `h` exceeds the available work area (e.g. compact / high-DPI monitors), shrinks
/// cleanly while staying within `rcWork`.
pub(crate) fn clamp_rect_to_work_area(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    work: IntRect,
    margin: i32,
) -> (i32, i32, i32, i32) {
    let avail_w = (work.width() - margin * 2).max(64);
    let avail_h = (work.height() - margin * 2).max(64);
    let actual_w = w.min(avail_w).max(1);
    let actual_h = h.min(avail_h).max(1);

    let min_x = work.left + margin;
    let max_x = (work.right - margin - actual_w).max(min_x);
    let min_y = work.top + margin;
    let max_y = (work.bottom - margin - actual_h).max(min_y);

    (x.clamp(min_x, max_x), y.clamp(min_y, max_y), actual_w, actual_h)
}

/// Computes smart `(x, y, w, h)` for the expanded card (including transparent shadow bleed)
/// anchored near the orb (`Some((ox, oy, ow, oh))`) or near the bottom-right system tray (`None`),
/// clamped strictly inside `work`.
pub(crate) fn compute_card_anchor_rect(
    card_w: i32,
    card_h: i32,
    anchor_orb: Option<(i32, i32, i32, i32)>,
    work: IntRect,
    margin: i32,
    orb_radius_px: i32,
    shadow_pad_x_px: i32,
    shadow_pad_top_px: i32,
    shadow_pad_bottom_px: i32,
) -> (i32, i32, i32, i32) {
    let (raw_x, raw_y) = if let Some((ox, oy, ow, oh)) = anchor_orb {
        let orb_cx = ox + ow / 2;
        let orb_cy = oy + oh / 2;
        let work_mid_x = work.left + work.width() / 2;
        let work_mid_y = work.top + work.height() / 2;

        // Open inward toward the screen center relative to the visible orb, compensating for
        // the card's transparent shadow bleed so the visible card aligns crisply with the orb.
        let x = if orb_cx >= work_mid_x {
            orb_cx + orb_radius_px + shadow_pad_x_px - card_w
        } else {
            orb_cx - orb_radius_px - shadow_pad_x_px
        };
        let y = if orb_cy >= work_mid_y {
            orb_cy + orb_radius_px + shadow_pad_bottom_px - card_h
        } else {
            orb_cy - orb_radius_px - shadow_pad_top_px
        };
        (x, y)
    } else {
        // Tray-only mode: anchor cleanly in the bottom-right corner above the taskbar.
        (
            work.right - margin - card_w,
            work.bottom - margin - card_h,
        )
    };

    clamp_rect_to_work_area(raw_x, raw_y, card_w, card_h, work, margin)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::{
        cell::RefCell,
        ffi::c_void,
        mem::size_of,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU8, Ordering},
        },
        thread,
    };

    use windows::{
        Win32::{
            Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
            Graphics::{
                Dwm::{
                    DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE, DWMNCRENDERINGPOLICY,
                    DWMNCRP_DISABLED, DWMSBT_NONE, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
                    DWMWA_NCRENDERING_POLICY, DWMWA_SYSTEMBACKDROP_TYPE,
                    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute,
                },
                Gdi::{
                    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST,
                    MONITOR_DEFAULTTOPRIMARY, MONITOR_FROM_FLAGS, MONITORINFO, MonitorFromPoint,
                    MonitorFromWindow,
                },
            },
            System::LibraryLoader::{GetModuleHandleA, GetProcAddress},
            UI::{
                HiDpi::GetDpiForWindow,
                Input::{RAWINPUTDEVICE, RIDEV_INPUTSINK, RegisterRawInputDevices},
                WindowsAndMessaging::{
                    CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumWindows, GWL_EXSTYLE,
                    GWL_STYLE, GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowLongPtrW,
                    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, HWND_MESSAGE,
                    HWND_NOTOPMOST, HWND_TOPMOST, IsWindowVisible, MSG, RegisterClassW, SW_HIDE,
                    SW_SHOW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
                    SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowLongPtrW,
                    SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
                    WM_INPUT, WNDCLASSW, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
                    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
                },
            },
        },
        core::{PCSTR, w},
    };

    const HIT_PAD_PX: i32 = 4;
    const DRAG_THRESHOLD_PX: i32 = 4;
    // Card window already contains 24..34px transparent shadow gutters, so a tight 4px outer
    // work-area margin preserves maximum usable height on compact/high-DPI monitors.
    const CARD_WORK_AREA_MARGIN_LOGICAL: f32 = 4.0;
    const ORB_DEFAULT_MARGIN_LOGICAL: f32 = 12.0;

    #[repr(C)]
    struct WindowCompositionAttribData {
        attrib: u32,
        pv_data: *mut c_void,
        cb_data: usize,
    }

    #[repr(C)]
    struct AccentPolicy {
        accent_state: u32,
        accent_flags: u32,
        gradient_color: u32,
        animation_id: u32,
    }

    fn int_rect_from_win(r: RECT) -> IntRect {
        IntRect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }

    struct SharedState {
        hwnd: AtomicIsize,
        mode: AtomicU8,
        always_on_top: AtomicBool,
        hit_valid: AtomicBool,
        hit_left: AtomicI32,
        hit_top: AtomicI32,
        hit_right: AtomicI32,
        hit_bottom: AtomicI32,
        click_through: AtomicBool,
        dragging: AtomicBool,
        drag_moved: AtomicBool,
        drag_start_cursor_x: AtomicI32,
        drag_start_cursor_y: AtomicI32,
        drag_start_win_x: AtomicI32,
        drag_start_win_y: AtomicI32,
        drag_win_w: AtomicI32,
        drag_win_h: AtomicI32,
    }

    impl SharedState {
        fn new(always_on_top: bool) -> Self {
            Self {
                hwnd: AtomicIsize::new(0),
                mode: AtomicU8::new(WindowMode::Hidden.to_u8()),
                always_on_top: AtomicBool::new(always_on_top),
                hit_valid: AtomicBool::new(false),
                hit_left: AtomicI32::new(0),
                hit_top: AtomicI32::new(0),
                hit_right: AtomicI32::new(0),
                hit_bottom: AtomicI32::new(0),
                click_through: AtomicBool::new(false),
                dragging: AtomicBool::new(false),
                drag_moved: AtomicBool::new(false),
                drag_start_cursor_x: AtomicI32::new(0),
                drag_start_cursor_y: AtomicI32::new(0),
                drag_start_win_x: AtomicI32::new(0),
                drag_start_win_y: AtomicI32::new(0),
                drag_win_w: AtomicI32::new(0),
                drag_win_h: AtomicI32::new(0),
            }
        }

        fn target_hwnd(&self) -> Option<HWND> {
            let raw = self.hwnd.load(Ordering::Acquire);
            if raw == 0 {
                None
            } else {
                Some(HWND(raw as *mut c_void))
            }
        }

        fn set_click_through(&self, hwnd: HWND, want_through: bool) {
            let prev = self.click_through.swap(want_through, Ordering::AcqRel);
            if prev == want_through {
                return;
            }
            unsafe {
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                let next = if want_through {
                    ex | WS_EX_TRANSPARENT.0 as isize
                } else {
                    ex & !(WS_EX_TRANSPARENT.0 as isize)
                };
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
            }
        }

        fn apply_hit_test(&self) {
            let Some(hwnd) = self.target_hwnd() else {
                return;
            };
            let mode = WindowMode::from_u8(self.mode.load(Ordering::Acquire));
            if mode != WindowMode::Orb
                || self.dragging.load(Ordering::Acquire)
                || !self.hit_valid.load(Ordering::Acquire)
            {
                self.set_click_through(hwnd, false);
                return;
            }

            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt) }.is_err() {
                return;
            }
            let inside = pt.x >= self.hit_left.load(Ordering::Relaxed) - HIT_PAD_PX
                && pt.x <= self.hit_right.load(Ordering::Relaxed) + HIT_PAD_PX
                && pt.y >= self.hit_top.load(Ordering::Relaxed) - HIT_PAD_PX
                && pt.y <= self.hit_bottom.load(Ordering::Relaxed) + HIT_PAD_PX;
            self.set_click_through(hwnd, !inside);
        }
    }

    #[derive(Clone)]
    pub struct WinWindowController {
        shared: Arc<SharedState>,
    }

    impl WinWindowController {
        pub fn start(always_on_top: bool) -> Self {
            let shared = Arc::new(SharedState::new(always_on_top));
            let shared_loop = Arc::clone(&shared);
            thread::Builder::new()
                .name("token-meter-rawinput".to_string())
                .spawn(move || {
                    run_rawinput_loop(shared_loop);
                })
                .ok();
            Self { shared }
        }

        pub fn attach(&self, title: &str) -> bool {
            let Some(hwnd) = find_own_hwnd_by_title(title) else {
                return false;
            };
            configure_borderless_transparent_hwnd(
                hwnd,
                self.shared.always_on_top.load(Ordering::Acquire),
            );
            self.shared.hwnd.store(hwnd.0 as isize, Ordering::Release);
            true
        }

        pub fn is_attached(&self) -> bool {
            self.shared.target_hwnd().is_some()
        }

        pub fn hwnd_raw(&self) -> isize {
            self.shared.hwnd.load(Ordering::Acquire)
        }

        pub fn mode(&self) -> WindowMode {
            WindowMode::from_u8(self.shared.mode.load(Ordering::Acquire))
        }

        pub fn always_on_top(&self) -> bool {
            self.shared.always_on_top.load(Ordering::Acquire)
        }

        pub fn scale_factor(&self) -> f32 {
            let Some(hwnd) = self.shared.target_hwnd() else {
                return 1.0;
            };
            hwnd_scale_factor(hwnd)
        }

        pub fn show_orb(
            &self,
            orb_win_w: f32,
            orb_win_h: f32,
            saved_logical_pos: Option<(f32, f32)>,
        ) -> (f32, f32) {
            let Some(hwnd) = self.shared.target_hwnd() else {
                return saved_logical_pos.unwrap_or((0.0, 0.0));
            };

            let scale = hwnd_scale_factor(hwnd);
            let phys_w = (orb_win_w * scale).round().max(32.0) as i32;
            let phys_h = (orb_win_h * scale).round().max(32.0) as i32;

            let (x, y, actual_w, actual_h) = if let Some((lx, ly)) = saved_logical_pos {
                let cand_x = (lx * scale).round() as i32;
                let cand_y = (ly * scale).round() as i32;
                let center = POINT {
                    x: cand_x + phys_w / 2,
                    y: cand_y + phys_h / 2,
                };
                let work = work_area_for_point(center, MONITOR_DEFAULTTONEAREST);
                clamp_rect_to_work_area(cand_x, cand_y, phys_w, phys_h, work, 4)
            } else {
                let work = primary_work_area(hwnd);
                let pad = (ORB_DEFAULT_MARGIN_LOGICAL * scale).round() as i32;
                let raw_x = work.right - phys_w - pad;
                let raw_y = work.bottom - phys_h - pad;
                clamp_rect_to_work_area(raw_x, raw_y, phys_w, phys_h, work, 4)
            };

            self.shared
                .mode
                .store(WindowMode::Orb.to_u8(), Ordering::Release);
            self.shared.hit_valid.store(false, Ordering::Release);
            self.shared.dragging.store(false, Ordering::Release);
            self.shared.click_through.store(false, Ordering::Release);

            unsafe {
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                let target_ex = orb_ex_style(ex);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, target_ex);

                let z_order = if self.shared.always_on_top.load(Ordering::Acquire) {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                };
                let _ = SetWindowPos(
                    hwnd,
                    z_order,
                    x,
                    y,
                    actual_w,
                    actual_h,
                    SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                // Re-assert ACCENT_DISABLED + DWM attributes after resize so Win11/GPUI never
                // reinstates a milky backdrop or rectangular DWM shadow/border.
                apply_dwm_transparent_attributes(hwnd);
            }

            let new_scale = hwnd_scale_factor(hwnd);
            (x as f32 / new_scale, y as f32 / new_scale)
        }

        pub fn show_card(
            &self,
            card_win_w: f32,
            card_win_h: f32,
            anchor_orb_pos: Option<(f32, f32)>,
            anchor_orb_size: Option<(f32, f32)>,
        ) -> (f32, f32) {
            let Some(hwnd) = self.shared.target_hwnd() else {
                return (card_win_w, card_win_h);
            };

            let scale = hwnd_scale_factor(hwnd);
            let phys_w = (card_win_w * scale).round().max(320.0) as i32;
            let phys_h = (card_win_h * scale).round().max(380.0) as i32;
            let margin = (CARD_WORK_AREA_MARGIN_LOGICAL * scale).round() as i32;
            let orb_radius = ((ORB_DIAMETER * 0.5) * scale).round() as i32;
            let pad_x = (CARD_SHADOW_PAD_X * scale).round() as i32;
            let pad_top = (CARD_SHADOW_PAD_TOP * scale).round() as i32;
            let pad_bot = (CARD_SHADOW_PAD_BOTTOM * scale).round() as i32;

            let (anchor_phys, work) = if let Some((ox, oy)) = anchor_orb_pos {
                let (ow_l, oh_l) = anchor_orb_size.unwrap_or((ORB_WINDOW_W, ORB_WINDOW_H));
                let ox_p = (ox * scale).round() as i32;
                let oy_p = (oy * scale).round() as i32;
                let ow_p = (ow_l * scale).round() as i32;
                let oh_p = (oh_l * scale).round() as i32;
                let center = POINT {
                    x: ox_p + ow_p / 2,
                    y: oy_p + oh_p / 2,
                };
                (
                    Some((ox_p, oy_p, ow_p, oh_p)),
                    work_area_for_point(center, MONITOR_DEFAULTTONEAREST),
                )
            } else {
                let mut cursor = POINT::default();
                let work = if unsafe { GetCursorPos(&mut cursor) }.is_ok() {
                    work_area_for_point(cursor, MONITOR_DEFAULTTOPRIMARY)
                } else {
                    primary_work_area(hwnd)
                };
                (None, work)
            };

            let (x, y, actual_w, actual_h) = compute_card_anchor_rect(
                phys_w,
                phys_h,
                anchor_phys,
                work,
                margin,
                orb_radius,
                pad_x,
                pad_top,
                pad_bot,
            );

            self.shared
                .mode
                .store(WindowMode::Card.to_u8(), Ordering::Release);
            self.shared.hit_valid.store(false, Ordering::Release);
            self.shared.dragging.store(false, Ordering::Release);
            self.shared.click_through.store(false, Ordering::Release);

            unsafe {
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                let target_ex = card_ex_style(ex);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, target_ex);

                let z_order = if self.shared.always_on_top.load(Ordering::Acquire) {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                };
                let _ = SetWindowPos(
                    hwnd,
                    z_order,
                    x,
                    y,
                    actual_w,
                    actual_h,
                    SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                );
                // Re-assert ACCENT_DISABLED + DWM attributes after resize/show so Win11 never
                // paints a translucent backdrop or rectangular border behind the expanded card.
                apply_dwm_transparent_attributes(hwnd);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }

            let new_scale = hwnd_scale_factor(hwnd);
            (actual_w as f32 / new_scale, actual_h as f32 / new_scale)
        }

        pub fn hide_window(&self) {
            self.shared
                .mode
                .store(WindowMode::Hidden.to_u8(), Ordering::Release);
            self.shared.hit_valid.store(false, Ordering::Release);
            self.shared.dragging.store(false, Ordering::Release);
            let Some(hwnd) = self.shared.target_hwnd() else {
                return;
            };
            self.shared.set_click_through(hwnd, false);
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }

        pub fn set_always_on_top(&self, always_on_top: bool) {
            self.shared
                .always_on_top
                .store(always_on_top, Ordering::Release);
            let Some(hwnd) = self.shared.target_hwnd() else {
                return;
            };
            unsafe {
                let z_order = if always_on_top {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                };
                let _ = SetWindowPos(
                    hwnd,
                    z_order,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }

        pub fn update_orb_hit_rect(
            &self,
            local_x: f32,
            local_y: f32,
            local_w: f32,
            local_h: f32,
            scale: f32,
        ) {
            let Some(hwnd) = self.shared.target_hwnd() else {
                return;
            };
            let mut origin = POINT { x: 0, y: 0 };
            if !unsafe { ClientToScreen(hwnd, &mut origin) }.as_bool() {
                return;
            }
            let s = scale.max(0.5);
            self.shared
                .hit_left
                .store(origin.x + (local_x * s).round() as i32, Ordering::Relaxed);
            self.shared
                .hit_top
                .store(origin.y + (local_y * s).round() as i32, Ordering::Relaxed);
            self.shared.hit_right.store(
                origin.x + ((local_x + local_w) * s).round() as i32,
                Ordering::Relaxed,
            );
            self.shared.hit_bottom.store(
                origin.y + ((local_y + local_h) * s).round() as i32,
                Ordering::Relaxed,
            );
            self.shared.hit_valid.store(true, Ordering::Release);
            self.shared.apply_hit_test();
        }

        pub fn clear_click_through(&self) {
            self.shared.hit_valid.store(false, Ordering::Release);
            if let Some(hwnd) = self.shared.target_hwnd() {
                self.shared.set_click_through(hwnd, false);
            }
        }

        pub fn begin_drag(&self) {
            let Some(hwnd) = self.shared.target_hwnd() else {
                return;
            };
            let mut cur = POINT::default();
            let mut wr = RECT::default();
            unsafe {
                let _ = GetCursorPos(&mut cur);
                if GetWindowRect(hwnd, &mut wr).is_err() {
                    return;
                }
            }
            self.shared
                .drag_start_cursor_x
                .store(cur.x, Ordering::Relaxed);
            self.shared
                .drag_start_cursor_y
                .store(cur.y, Ordering::Relaxed);
            self.shared.drag_start_win_x.store(wr.left, Ordering::Relaxed);
            self.shared.drag_start_win_y.store(wr.top, Ordering::Relaxed);
            self.shared
                .drag_win_w
                .store((wr.right - wr.left).max(1), Ordering::Relaxed);
            self.shared
                .drag_win_h
                .store((wr.bottom - wr.top).max(1), Ordering::Relaxed);
            self.shared.drag_moved.store(false, Ordering::Release);
            self.shared.dragging.store(true, Ordering::Release);
            self.shared.set_click_through(hwnd, false);
        }

        pub fn update_drag(&self) -> DragUpdate {
            let Some(hwnd) = self.shared.target_hwnd() else {
                return DragUpdate {
                    moved: false,
                    logical_x: 0.0,
                    logical_y: 0.0,
                };
            };
            if !self.shared.dragging.load(Ordering::Acquire) {
                let (lx, ly, _, _) = self.window_logical_bounds().unwrap_or((0.0, 0.0, 0.0, 0.0));
                return DragUpdate {
                    moved: false,
                    logical_x: lx,
                    logical_y: ly,
                };
            }

            let mut cur = POINT::default();
            if unsafe { GetCursorPos(&mut cur) }.is_err() {
                let (lx, ly, _, _) = self.window_logical_bounds().unwrap_or((0.0, 0.0, 0.0, 0.0));
                return DragUpdate {
                    moved: self.shared.drag_moved.load(Ordering::Acquire),
                    logical_x: lx,
                    logical_y: ly,
                };
            }

            let dx = cur.x - self.shared.drag_start_cursor_x.load(Ordering::Relaxed);
            let dy = cur.y - self.shared.drag_start_cursor_y.load(Ordering::Relaxed);
            let already_moved = self.shared.drag_moved.load(Ordering::Acquire);

            if !already_moved && dx.abs() < DRAG_THRESHOLD_PX && dy.abs() < DRAG_THRESHOLD_PX {
                let scale = hwnd_scale_factor(hwnd);
                return DragUpdate {
                    moved: false,
                    logical_x: self.shared.drag_start_win_x.load(Ordering::Relaxed) as f32 / scale,
                    logical_y: self.shared.drag_start_win_y.load(Ordering::Relaxed) as f32 / scale,
                };
            }

            self.shared.drag_moved.store(true, Ordering::Release);

            let win_w = self.shared.drag_win_w.load(Ordering::Relaxed);
            let win_h = self.shared.drag_win_h.load(Ordering::Relaxed);
            let raw_x = self.shared.drag_start_win_x.load(Ordering::Relaxed) + dx;
            let raw_y = self.shared.drag_start_win_y.load(Ordering::Relaxed) + dy;

            let work = work_area_for_point(cur, MONITOR_DEFAULTTONEAREST);
            let (next_x, next_y, _, _) = clamp_rect_to_work_area(raw_x, raw_y, win_w, win_h, work, 0);

            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    next_x,
                    next_y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }

            let scale = hwnd_scale_factor(hwnd);
            DragUpdate {
                moved: true,
                logical_x: next_x as f32 / scale,
                logical_y: next_y as f32 / scale,
            }
        }

        pub fn end_drag(&self) -> DragResult {
            let was_drag = self.shared.drag_moved.swap(false, Ordering::AcqRel);
            self.shared.dragging.store(false, Ordering::Release);
            self.shared.apply_hit_test();

            let (lx, ly, _, _) = self.window_logical_bounds().unwrap_or((0.0, 0.0, 0.0, 0.0));
            DragResult {
                was_drag,
                logical_x: lx,
                logical_y: ly,
            }
        }

        pub fn is_foreground(&self) -> bool {
            let Some(hwnd) = self.shared.target_hwnd() else {
                return false;
            };
            unsafe { GetForegroundWindow() == hwnd }
        }

        pub fn is_visible(&self) -> bool {
            let Some(hwnd) = self.shared.target_hwnd() else {
                return false;
            };
            unsafe { IsWindowVisible(hwnd).as_bool() }
        }

        pub fn window_logical_bounds(&self) -> Option<(f32, f32, f32, f32)> {
            let hwnd = self.shared.target_hwnd()?;
            let mut wr = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut wr) }.is_err() {
                return None;
            }
            let scale = hwnd_scale_factor(hwnd);
            Some((
                wr.left as f32 / scale,
                wr.top as f32 / scale,
                (wr.right - wr.left) as f32 / scale,
                (wr.bottom - wr.top) as f32 / scale,
            ))
        }
    }

    fn hwnd_scale_factor(hwnd: HWND) -> f32 {
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi > 0 {
            (dpi as f32 / 96.0).max(0.5)
        } else {
            1.0
        }
    }

    fn work_area_for_point(pt: POINT, flags: MONITOR_FROM_FLAGS) -> IntRect {
        unsafe {
            let mon = MonitorFromPoint(pt, flags);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                int_rect_from_win(mi.rcWork)
            } else {
                IntRect {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1040,
                }
            }
        }
    }

    fn primary_work_area(hwnd: HWND) -> IntRect {
        unsafe {
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                int_rect_from_win(mi.rcWork)
            } else {
                IntRect {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1040,
                }
            }
        }
    }

    fn find_own_hwnd_by_title(target_title: &str) -> Option<HWND> {
        struct SearchCtx<'a> {
            pid: u32,
            title: &'a str,
            found: HWND,
        }

        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            unsafe {
                let ctx = &mut *(lparam.0 as *mut SearchCtx<'_>);
                let mut win_pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
                if win_pid != ctx.pid {
                    return BOOL(1);
                }
                let mut buf = [0u16; 256];
                let len = GetWindowTextW(hwnd, &mut buf);
                if len > 0 {
                    let text = String::from_utf16_lossy(&buf[..len as usize]);
                    if text == ctx.title {
                        ctx.found = hwnd;
                        return BOOL(0);
                    }
                }
                BOOL(1)
            }
        }

        let mut ctx = SearchCtx {
            pid: std::process::id(),
            title: target_title,
            found: HWND::default(),
        };
        unsafe {
            let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize));
        }
        if ctx.found.0.is_null() {
            None
        } else {
            Some(ctx.found)
        }
    }

    fn reset_window_composition_accent(hwnd: HWND) {
        unsafe {
            type SetWindowCompositionAttributeFn =
                unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> BOOL;

            let Ok(user32) =
                GetModuleHandleA(PCSTR::from_raw(c"user32.dll".as_ptr().cast::<u8>()))
            else {
                return;
            };
            let Some(proc_addr) = GetProcAddress(
                user32,
                PCSTR::from_raw(c"SetWindowCompositionAttribute".as_ptr().cast::<u8>()),
            ) else {
                return;
            };
            let set_wca: SetWindowCompositionAttributeFn = std::mem::transmute(proc_addr);

            let accent = AccentPolicy {
                accent_state: 0,
                accent_flags: 0,
                gradient_color: 0,
                animation_id: 0,
            };
            let mut data = WindowCompositionAttribData {
                attrib: 0x13, // WCA_ACCENT_POLICY
                pv_data: (&accent as *const AccentPolicy) as *mut c_void,
                cb_data: size_of::<AccentPolicy>(),
            };
            let _ = set_wca(hwnd, &mut data);
        }
    }

    fn apply_dwm_transparent_attributes(hwnd: HWND) {
        unsafe {
            reset_window_composition_accent(hwnd);

            let ncrp: DWMNCRENDERINGPOLICY = DWMNCRP_DISABLED;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_NCRENDERING_POLICY,
                (&ncrp as *const DWMNCRENDERINGPOLICY).cast::<c_void>(),
                size_of::<DWMNCRENDERINGPOLICY>() as u32,
            );
            let backdrop: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_NONE;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&backdrop as *const DWM_SYSTEMBACKDROP_TYPE).cast::<c_void>(),
                size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
            );
            let border_none: u32 = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&border_none as *const u32).cast::<c_void>(),
                size_of::<u32>() as u32,
            );
            let no_round: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&no_round as *const DWM_WINDOW_CORNER_PREFERENCE).cast::<c_void>(),
                size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
        }
    }

    /// Extended style for compact Orb mode (`240×168`): keeps `WS_EX_LAYERED` so dynamic
    /// `WS_EX_TRANSPARENT` click-through works outside the circular orb while preserving GPUI's
    /// `WS_EX_NOREDIRECTIONBITMAP` DirectComposition surface.
    pub(super) fn orb_ex_style(current_ex: isize) -> isize {
        ((current_ex & !(WS_EX_APPWINDOW.0 as isize)) & !(WS_EX_TRANSPARENT.0 as isize))
            | WS_EX_LAYERED.0 as isize
            | WS_EX_TOOLWINDOW.0 as isize
            | WS_EX_NOACTIVATE.0 as isize
    }

    /// Extended style for expanded Card mode (`492×856`, up to `2140+` physical px at 250% DPI):
    /// MUST strip `WS_EX_LAYERED` while preserving GPUI's native DirectComposition
    /// `WS_EX_NOREDIRECTIONBITMAP` surface! Combining `WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED`
    /// without `SetLayeredWindowAttributes` causes Win11 DWM hit-testing to drop clicks below
    /// `relPhysY ≈ 1660px` (making `Other models` and the Footer click-through!).
    pub(super) fn card_ex_style(current_ex: isize) -> isize {
        (current_ex
            & !(WS_EX_APPWINDOW.0 as isize)
            & !(WS_EX_LAYERED.0 as isize)
            & !(WS_EX_TRANSPARENT.0 as isize)
            & !(WS_EX_NOACTIVATE.0 as isize))
            | WS_EX_TOOLWINDOW.0 as isize
    }

    fn configure_borderless_transparent_hwnd(hwnd: HWND, always_on_top: bool) {
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_STYLE, WS_POPUP.0 as isize);

            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let mut target_ex = (ex
                & !(WS_EX_APPWINDOW.0 as isize)
                & !(WS_EX_LAYERED.0 as isize)
                & !(WS_EX_TRANSPARENT.0 as isize))
                | WS_EX_TOOLWINDOW.0 as isize;
            if always_on_top {
                target_ex |= WS_EX_TOPMOST.0 as isize;
            } else {
                target_ex &= !(WS_EX_TOPMOST.0 as isize);
            }
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, target_ex);

            apply_dwm_transparent_attributes(hwnd);
        }
    }

    thread_local! {
        static RAW_SHARED: RefCell<Option<Arc<SharedState>>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn raw_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_INPUT {
            let shared = RAW_SHARED.with(|cell| cell.borrow().clone());
            if let Some(shared) = shared {
                shared.apply_hit_test();
            }
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn run_rawinput_loop(shared: Arc<SharedState>) {
        RAW_SHARED.with(|cell| {
            *cell.borrow_mut() = Some(shared);
        });

        unsafe {
            let class_name = w!("TokenMeterRawInputSink");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(raw_wnd_proc),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let Ok(sink) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                None,
                None,
                None,
            ) else {
                return;
            };

            let rid = RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x02,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: sink,
            };
            let _ = RegisterRawInputDevices(&[rid], size_of::<RAWINPUTDEVICE>() as u32);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    };

    #[derive(Debug, Clone, Copy)]
    struct BoundsState {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        scale: f32,
    }

    struct UnixState {
        attached: AtomicBool,
        mode: AtomicU8,
        always_on_top: AtomicBool,
        foreground: AtomicBool,
        dragging: AtomicBool,
        drag_moved: AtomicBool,
        bounds: Mutex<BoundsState>,
    }

    /// Clean cross-platform window state controller for macOS & Linux GPUI hosts.
    #[derive(Clone)]
    pub struct WinWindowController {
        state: Arc<UnixState>,
    }

    impl WinWindowController {
        pub fn start(always_on_top: bool) -> Self {
            Self {
                state: Arc::new(UnixState {
                    attached: AtomicBool::new(false),
                    mode: AtomicU8::new(WindowMode::Hidden.to_u8()),
                    always_on_top: AtomicBool::new(always_on_top),
                    foreground: AtomicBool::new(true),
                    dragging: AtomicBool::new(false),
                    drag_moved: AtomicBool::new(false),
                    bounds: Mutex::new(BoundsState {
                        x: 80.0,
                        y: 80.0,
                        w: ORB_WINDOW_W,
                        h: ORB_WINDOW_H,
                        scale: 1.0,
                    }),
                }),
            }
        }

        pub fn attach(&self, _title: &str) -> bool {
            self.state.attached.store(true, Ordering::Release);
            true
        }

        pub fn is_attached(&self) -> bool {
            self.state.attached.load(Ordering::Acquire)
        }

        pub fn hwnd_raw(&self) -> isize {
            0
        }

        pub fn mode(&self) -> WindowMode {
            WindowMode::from_u8(self.state.mode.load(Ordering::Acquire))
        }

        pub fn always_on_top(&self) -> bool {
            self.state.always_on_top.load(Ordering::Acquire)
        }

        pub fn scale_factor(&self) -> f32 {
            self.state
                .bounds
                .lock()
                .map(|b| b.scale)
                .unwrap_or(1.0)
        }

        pub fn show_orb(
            &self,
            orb_win_w: f32,
            orb_win_h: f32,
            saved_logical_pos: Option<(f32, f32)>,
        ) -> (f32, f32) {
            self.state
                .mode
                .store(WindowMode::Orb.to_u8(), Ordering::Release);
            let (x, y) = saved_logical_pos.unwrap_or((80.0, 80.0));
            if let Ok(mut b) = self.state.bounds.lock() {
                b.x = x;
                b.y = y;
                b.w = orb_win_w;
                b.h = orb_win_h;
            }
            (x, y)
        }

        pub fn show_card(
            &self,
            card_win_w: f32,
            card_win_h: f32,
            anchor_orb_pos: Option<(f32, f32)>,
            _anchor_orb_size: Option<(f32, f32)>,
        ) -> (f32, f32) {
            self.state
                .mode
                .store(WindowMode::Card.to_u8(), Ordering::Release);
            self.state.foreground.store(true, Ordering::Release);
            if let Ok(mut b) = self.state.bounds.lock() {
                if let Some((ox, oy)) = anchor_orb_pos {
                    b.x = (ox - CARD_SHADOW_PAD_X).max(8.0);
                    b.y = (oy - CARD_SHADOW_PAD_TOP).max(8.0);
                }
                b.w = card_win_w;
                b.h = card_win_h;
            }
            (card_win_w, card_win_h)
        }

        pub fn hide_window(&self) {
            self.state
                .mode
                .store(WindowMode::Hidden.to_u8(), Ordering::Release);
            self.state.foreground.store(false, Ordering::Release);
        }

        pub fn set_always_on_top(&self, always_on_top: bool) {
            self.state
                .always_on_top
                .store(always_on_top, Ordering::Release);
        }

        pub fn update_orb_hit_rect(
            &self,
            _local_x: f32,
            _local_y: f32,
            _local_w: f32,
            _local_h: f32,
            scale: f32,
        ) {
            if let Ok(mut b) = self.state.bounds.lock() {
                b.scale = scale.max(0.5);
            }
        }

        pub fn clear_click_through(&self) {}

        pub fn begin_drag(&self) {
            self.state.dragging.store(true, Ordering::Release);
            self.state.drag_moved.store(false, Ordering::Release);
        }

        pub fn update_drag(&self) -> DragUpdate {
            let (lx, ly, _, _) = self.window_logical_bounds().unwrap_or((80.0, 80.0, ORB_WINDOW_W, ORB_WINDOW_H));
            DragUpdate {
                moved: self.state.drag_moved.load(Ordering::Acquire),
                logical_x: lx,
                logical_y: ly,
            }
        }

        pub fn end_drag(&self) -> DragResult {
            let was_drag = self.state.drag_moved.swap(false, Ordering::AcqRel);
            self.state.dragging.store(false, Ordering::Release);
            let (lx, ly, _, _) = self.window_logical_bounds().unwrap_or((80.0, 80.0, ORB_WINDOW_W, ORB_WINDOW_H));
            DragResult {
                was_drag,
                logical_x: lx,
                logical_y: ly,
            }
        }

        pub fn is_foreground(&self) -> bool {
            self.state.foreground.load(Ordering::Acquire)
        }

        pub fn is_visible(&self) -> bool {
            self.mode() != WindowMode::Hidden
        }

        pub fn window_logical_bounds(&self) -> Option<(f32, f32, f32, f32)> {
            let b = self.state.bounds.lock().ok()?;
            Some((b.x, b.y, b.w, b.h))
        }
    }
}

pub use imp::WinWindowController;
pub type PlatformWindowController = WinWindowController;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_anchors_above_bottom_right_orb_strictly_in_work_area() {
        let work = IntRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        let (x, y, w, h) = compute_card_anchor_rect(
            CARD_WINDOW_W as i32,
            CARD_WINDOW_H as i32,
            Some((1660, 860, ORB_WINDOW_W as i32, ORB_WINDOW_H as i32)),
            work,
            4,
            32,
            CARD_SHADOW_PAD_X as i32,
            CARD_SHADOW_PAD_TOP as i32,
            CARD_SHADOW_PAD_BOTTOM as i32,
        );
        assert!(x >= work.left + 4);
        assert!(x + w <= work.right - 4);
        assert!(y >= work.top + 4);
        assert!(y + h <= work.bottom - 4);
        assert_eq!((w, h), (492, 856));
    }

    #[test]
    fn card_anchors_near_tray_when_orb_hidden() {
        let work = IntRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        let (x, y, w, h) = compute_card_anchor_rect(
            CARD_WINDOW_W as i32,
            CARD_WINDOW_H as i32,
            None,
            work,
            4,
            32,
            CARD_SHADOW_PAD_X as i32,
            CARD_SHADOW_PAD_TOP as i32,
            CARD_SHADOW_PAD_BOTTOM as i32,
        );
        assert_eq!(x, 1920 - 4 - 492);
        assert_eq!(y, 1032 - 4 - 856);
        assert_eq!((w, h), (492, 856));
    }

    #[test]
    fn card_shrinks_height_safely_on_compact_high_dpi_monitor() {
        let work = IntRect {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 680,
        };
        let (x, y, w, h) = compute_card_anchor_rect(
            CARD_WINDOW_W as i32,
            CARD_WINDOW_H as i32,
            None,
            work,
            4,
            32,
            CARD_SHADOW_PAD_X as i32,
            CARD_SHADOW_PAD_TOP as i32,
            CARD_SHADOW_PAD_BOTTOM as i32,
        );
        assert_eq!(h, 680 - 8);
        assert_eq!(y, 4);
        assert!(x + w <= 1280 - 4);
    }

    #[cfg(windows)]
    #[test]
    fn card_ex_style_strips_ws_ex_layered_to_preserve_full_height_hit_testing() {
        use windows::Win32::UI::WindowsAndMessaging::{
            WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
        };

        let orb_initial = (WS_EX_NOREDIRECTIONBITMAP.0
            | WS_EX_LAYERED.0
            | WS_EX_TOOLWINDOW.0
            | WS_EX_TOPMOST.0
            | WS_EX_NOACTIVATE.0
            | WS_EX_TRANSPARENT.0) as isize;

        let card = imp::card_ex_style(orb_initial);
        assert_ne!(card & WS_EX_NOREDIRECTIONBITMAP.0 as isize, 0);
        assert_ne!(card & WS_EX_TOOLWINDOW.0 as isize, 0);
        assert_ne!(card & WS_EX_TOPMOST.0 as isize, 0);
        assert_eq!(card & WS_EX_LAYERED.0 as isize, 0, "Card must strip WS_EX_LAYERED");
        assert_eq!(card & WS_EX_TRANSPARENT.0 as isize, 0);
        assert_eq!(card & WS_EX_NOACTIVATE.0 as isize, 0);
        assert_eq!(card & WS_EX_APPWINDOW.0 as isize, 0);

        let orb = imp::orb_ex_style(card | WS_EX_APPWINDOW.0 as isize);
        assert_ne!(orb & WS_EX_NOREDIRECTIONBITMAP.0 as isize, 0);
        assert_ne!(orb & WS_EX_LAYERED.0 as isize, 0);
        assert_ne!(orb & WS_EX_TOOLWINDOW.0 as isize, 0);
        assert_ne!(orb & WS_EX_NOACTIVATE.0 as isize, 0);
        assert_eq!(orb & WS_EX_TRANSPARENT.0 as isize, 0);
        assert_eq!(orb & WS_EX_APPWINDOW.0 as isize, 0);
    }
}
