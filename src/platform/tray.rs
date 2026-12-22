//! Cross-platform System Tray controller.
//!
//! - Windows: native Win32 `Shell_NotifyIconW` on a dedicated message thread with programmatic
//!   32x32 anti-aliased RGBA icon (`tiny-skia` + `CreateIconIndirect`), left-click toggle,
//!   right-click localized Chinese popup menu, live tooltip updates, `TaskbarCreated` recovery,
//!   and lock/borrow-free re-entrant callback handling (`Arc<TrayThreadCtx>` + `AtomicBool`).
//! - macOS / Linux: zero-native-C-dep graceful fallback keeping the floating Orb active without
//!   requiring system tray shared libraries (`libappindicator`/`gtk`).

use std::sync::mpsc::Receiver;

use anyhow::Result;
use tiny_skia::{Color, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ToggleCard,
    ToggleOrb,
    ToggleAlwaysOnTop,
    ToggleAutostart,
    RefreshNow,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayState {
    pub card_expanded: bool,
    pub show_orb: bool,
    pub always_on_top: bool,
    pub autostart: bool,
    pub tooltip: String,
}

impl Default for TrayState {
    fn default() -> Self {
        Self {
            card_expanded: false,
            show_orb: true,
            always_on_top: true,
            autostart: false,
            tooltip: "Token Meter".to_string(),
        }
    }
}

/// Renders a crisp programmatic 32x32 straight-alpha RGBA dark badge with a glowing blue/indigo arc gauge.
pub(crate) fn render_tray_icon_rgba() -> Vec<u8> {
    let size = 32u32;
    let mut pixmap = Pixmap::new(size, size).expect("32x32 pixmap");

    // 1. Dark obsidian rounded-square badge (#15161B)
    let mut bg_paint = Paint::default();
    bg_paint.set_color(Color::from_rgba8(0x15, 0x16, 0x1B, 0xFF));
    bg_paint.anti_alias = true;
    if let Some(bg_path) = rounded_rect_path(2.0, 2.0, 28.0, 28.0, 7.5) {
        pixmap.fill_path(
            &bg_path,
            &bg_paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    // 2. Subtle metallic rim border (#363C4E)
    let mut border_paint = Paint::default();
    border_paint.set_color(Color::from_rgba8(0x36, 0x3C, 0x4E, 0xFF));
    border_paint.anti_alias = true;
    let border_stroke = Stroke {
        width: 1.25,
        ..Stroke::default()
    };
    if let Some(border_path) = rounded_rect_path(2.6, 2.6, 26.8, 26.8, 7.0) {
        pixmap.stroke_path(
            &border_path,
            &border_paint,
            &border_stroke,
            Transform::identity(),
            None,
        );
    }

    // 3. Soft blue glow halo behind the arc gauge
    let cx = 16.0_f32;
    let cy = 18.8_f32;
    let r = 9.0_f32;
    let mut glow_paint = Paint::default();
    glow_paint.set_color(Color::from_rgba8(0x5C, 0x9A, 0xFF, 0x48));
    glow_paint.anti_alias = true;
    let glow_stroke = Stroke {
        width: 6.0,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    if let Some(glow_arc) = arc_stroke_path(cx, cy, r, 185.0, 0.0) {
        pixmap.stroke_path(
            &glow_arc,
            &glow_paint,
            &glow_stroke,
            Transform::identity(),
            None,
        );
    }

    // 4. Segmented semi-circular arc gauge (Antigravity blue, Claude coral, Cursor mint)
    let arc_stroke = Stroke {
        width: 3.4,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    let segments = [
        (185.0_f32, 110.0_f32, Color::from_rgba8(0x5C, 0x9A, 0xFF, 0xFF)),
        (95.0_f32, 42.0_f32, Color::from_rgba8(0xE8, 0x8A, 0x64, 0xFF)),
        (27.0_f32, -5.0_f32, Color::from_rgba8(0x3F, 0xD8, 0xB6, 0xFF)),
    ];
    for (start_deg, end_deg, color) in segments {
        let mut p = Paint::default();
        p.set_color(color);
        p.anti_alias = true;
        if let Some(path) = arc_stroke_path(cx, cy, r, start_deg, end_deg) {
            pixmap.stroke_path(&path, &p, &arc_stroke, Transform::identity(), None);
        }
    }

    // 5. Crisp glowing center indicator dot
    let mut core_halo = Paint::default();
    core_halo.set_color(Color::from_rgba8(0x5C, 0x9A, 0xFF, 0x66));
    core_halo.anti_alias = true;
    if let Some(circle) = PathBuilder::from_circle(cx, cy, 3.3) {
        pixmap.fill_path(
            &circle,
            &core_halo,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    let mut core_dot = Paint::default();
    core_dot.set_color(Color::from_rgba8(0xF4, 0xF6, 0xFA, 0xFF));
    core_dot.anti_alias = true;
    if let Some(circle) = PathBuilder::from_circle(cx, cy, 1.9) {
        pixmap.fill_path(
            &circle,
            &core_dot,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    // Convert premultiplied RGBA -> straight RGBA
    let src = pixmap.data();
    let mut straight = Vec::with_capacity(src.len());
    for px in src.chunks_exact(4) {
        let a = px[3];
        if a == 0 {
            straight.extend_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            straight.extend_from_slice(px);
        } else {
            let a_u32 = a as u32;
            straight.push(((px[0] as u32 * 255) / a_u32).min(255) as u8);
            straight.push(((px[1] as u32 * 255) / a_u32).min(255) as u8);
            straight.push(((px[2] as u32 * 255) / a_u32).min(255) as u8);
            straight.push(a);
        }
    }
    straight
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w * 0.5).min(h * 0.5);
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn arc_stroke_path(
    cx: f32,
    cy: f32,
    radius: f32,
    start_deg: f32,
    end_deg: f32,
) -> Option<tiny_skia::Path> {
    let steps = 28usize;
    let mut pb = PathBuilder::new();
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let deg = start_deg + (end_deg - start_deg) * t;
        let rad = deg.to_radians();
        let x = cx + radius * rad.cos();
        let y = cy - radius * rad.sin();
        if i == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    pb.finish()
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        ffi::c_void,
        mem::size_of,
        ptr,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicIsize, Ordering},
            mpsc::{self, Receiver, Sender},
        },
        thread::{self, JoinHandle},
    };

    use anyhow::anyhow;
    use windows::{
        Win32::{
            Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
            Graphics::Gdi::{
                BI_BITFIELDS, BITMAPINFO, BITMAPV5HEADER, CreateBitmap, CreateDIBSection,
                DIB_RGB_COLORS, DeleteObject, GetDC, ReleaseDC,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::{
                Shell::{
                    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
                    NOTIFYICONDATAW, Shell_NotifyIconW,
                },
                WindowsAndMessaging::{
                    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW,
                    DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW,
                    GetCursorPos, GetMessageW, HICON, ICONINFO, MF_CHECKED, MF_SEPARATOR,
                    MF_STRING, MF_UNCHECKED, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
                    RegisterWindowMessageW, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
                    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
                    WINDOW_EX_STYLE, WM_APP, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONUP, WM_NULL,
                    WM_RBUTTONUP, WNDCLASSW, WS_POPUP,
                },
            },
        },
        core::{PCWSTR, w},
    };

    const TRAY_ICON_ID: u32 = 1;
    pub(super) const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
    const WM_TRAY_UPDATE: u32 = WM_APP + 2;
    const WM_TRAY_QUIT: u32 = WM_APP + 3;

    const ID_TOGGLE_CARD: usize = 1001;
    const ID_TOGGLE_ORB: usize = 1002;
    const ID_TOGGLE_TOPMOST: usize = 1003;
    const ID_TOGGLE_AUTOSTART: usize = 1004;
    const ID_REFRESH_NOW: usize = 1005;
    const ID_QUIT: usize = 1006;

    pub struct TrayHandle {
        pub(super) hwnd: Arc<AtomicIsize>,
        state: Arc<Mutex<TrayState>>,
        closed: Arc<AtomicBool>,
        thread: Mutex<Option<JoinHandle<()>>>,
    }

    impl TrayHandle {
        pub fn spawn(initial: TrayState) -> Result<(Self, Receiver<TrayCommand>)> {
            let (cmd_tx, cmd_rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<isize>>(1);

            let state = Arc::new(Mutex::new(initial));
            let hwnd_atomic = Arc::new(AtomicIsize::new(0));
            let closed = Arc::new(AtomicBool::new(false));

            let state_thread = Arc::clone(&state);
            let hwnd_thread = Arc::clone(&hwnd_atomic);

            let join_handle = thread::Builder::new()
                .name("token-meter-tray".to_string())
                .spawn(move || {
                    run_tray_thread(state_thread, cmd_tx, hwnd_thread, ready_tx);
                })
                .map_err(|e| anyhow!("failed to spawn tray thread: {e}"))?;

            let raw_hwnd = ready_rx
                .recv()
                .map_err(|_| anyhow!("tray thread terminated before initialization"))??;
            hwnd_atomic.store(raw_hwnd, Ordering::SeqCst);

            Ok((
                Self {
                    hwnd: hwnd_atomic,
                    state,
                    closed,
                    thread: Mutex::new(Some(join_handle)),
                },
                cmd_rx,
            ))
        }

        pub fn update_state(&self, next: TrayState) {
            if self.closed.load(Ordering::Acquire) {
                return;
            }
            if let Ok(mut guard) = self.state.lock() {
                *guard = next;
            }
            let raw = self.hwnd.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut c_void),
                        WM_TRAY_UPDATE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }

        pub fn shutdown(&self) {
            if self.closed.swap(true, Ordering::AcqRel) {
                return;
            }
            let raw = self.hwnd.swap(0, Ordering::AcqRel);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut c_void),
                        WM_TRAY_QUIT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            if let Ok(mut guard) = self.thread.lock()
                && let Some(handle) = guard.take()
                && handle.thread().id() != thread::current().id()
            {
                let _ = handle.join();
            }
        }
    }

    impl Drop for TrayHandle {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    struct TrayThreadCtx {
        hwnd: HWND,
        hicon: HICON,
        state: Arc<Mutex<TrayState>>,
        cmd_tx: Sender<TrayCommand>,
        icon_added: AtomicBool,
    }

    impl TrayThreadCtx {
        fn make_nid(
            &self,
            flags: windows::Win32::UI::Shell::NOTIFY_ICON_DATA_FLAGS,
        ) -> NOTIFYICONDATAW {
            let tooltip = self
                .state
                .lock()
                .map(|s| s.tooltip.clone())
                .unwrap_or_else(|_| "Token Meter".to_string());
            let mut nid = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_ICON_ID,
                uFlags: flags,
                uCallbackMessage: WM_TRAY_CALLBACK,
                hIcon: self.hicon,
                ..Default::default()
            };
            write_tooltip(&mut nid.szTip, &tooltip);
            nid
        }

        fn add_icon(&self) -> bool {
            let nid = self.make_nid(NIF_MESSAGE | NIF_ICON | NIF_TIP);
            let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
            if ok {
                self.icon_added.store(true, Ordering::Release);
            }
            ok
        }

        fn update_tooltip(&self) {
            if !self.icon_added.load(Ordering::Acquire) {
                return;
            }
            let nid = self.make_nid(NIF_TIP);
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
            }
        }

        fn remove_icon(&self) {
            if self.icon_added.swap(false, Ordering::AcqRel) {
                let nid = NOTIFYICONDATAW {
                    cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: self.hwnd,
                    uID: TRAY_ICON_ID,
                    ..Default::default()
                };
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                }
            }
        }

        fn show_context_menu(&self) {
            let snapshot = self.state.lock().map(|s| s.clone()).unwrap_or_default();

            unsafe {
                let Ok(menu) = CreatePopupMenu() else {
                    return;
                };

                let check_flag = |checked: bool| {
                    if checked {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING | MF_UNCHECKED
                    }
                };

                let _ = AppendMenuW(menu, MF_STRING, ID_TOGGLE_CARD, w!("展开/收起统计卡片"));
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(
                    menu,
                    check_flag(snapshot.show_orb),
                    ID_TOGGLE_ORB,
                    w!("显示圆形挂件"),
                );
                let _ = AppendMenuW(
                    menu,
                    check_flag(snapshot.always_on_top),
                    ID_TOGGLE_TOPMOST,
                    w!("挂件置顶"),
                );
                let _ = AppendMenuW(
                    menu,
                    check_flag(snapshot.autostart),
                    ID_TOGGLE_AUTOSTART,
                    w!("开机自启"),
                );
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, ID_REFRESH_NOW, w!("立即刷新"));
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, w!("退出"));

                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = SetForegroundWindow(self.hwnd);

                let selected = TrackPopupMenu(
                    menu,
                    TPM_LEFTALIGN
                        | TPM_BOTTOMALIGN
                        | TPM_RIGHTBUTTON
                        | TPM_RETURNCMD
                        | TPM_NONOTIFY,
                    pt.x,
                    pt.y,
                    0,
                    self.hwnd,
                    None,
                );
                let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
                let _ = DestroyMenu(menu);

                let cmd = match selected.0 as usize {
                    ID_TOGGLE_CARD => Some(TrayCommand::ToggleCard),
                    ID_TOGGLE_ORB => Some(TrayCommand::ToggleOrb),
                    ID_TOGGLE_TOPMOST => Some(TrayCommand::ToggleAlwaysOnTop),
                    ID_TOGGLE_AUTOSTART => Some(TrayCommand::ToggleAutostart),
                    ID_REFRESH_NOW => Some(TrayCommand::RefreshNow),
                    ID_QUIT => Some(TrayCommand::Quit),
                    _ => None,
                };
                if let Some(cmd) = cmd {
                    let _ = self.cmd_tx.send(cmd);
                }
            }
        }
    }

    thread_local! {
        static TRAY_CTX: RefCell<Option<Arc<TrayThreadCtx>>> = const { RefCell::new(None) };
        static TASKBAR_CREATED_MSG: Cell<u32> = const { Cell::new(0) };
    }

    fn current_tray_ctx() -> Option<Arc<TrayThreadCtx>> {
        TRAY_CTX.with(|cell| cell.borrow().clone())
    }

    pub(super) fn write_tooltip(dst: &mut [u16; 128], text: &str) {
        dst.fill(0);
        for (slot, unit) in dst.iter_mut().take(127).zip(text.encode_utf16()) {
            *slot = unit;
        }
    }

    pub(super) fn create_tray_hicon() -> Result<HICON> {
        let rgba = render_tray_icon_rgba();
        let width = 32i32;
        let height = 32i32;

        unsafe {
            let mut bi = BITMAPV5HEADER::default();
            bi.bV5Size = size_of::<BITMAPV5HEADER>() as u32;
            bi.bV5Width = width;
            bi.bV5Height = -height; // top-down DIB
            bi.bV5Planes = 1;
            bi.bV5BitCount = 32;
            bi.bV5Compression = BI_BITFIELDS;
            bi.bV5RedMask = 0x00FF_0000;
            bi.bV5GreenMask = 0x0000_FF00;
            bi.bV5BlueMask = 0x0000_00FF;
            bi.bV5AlphaMask = 0xFF00_0000;

            let hdc = GetDC(HWND::default());
            let mut bits_ptr: *mut c_void = ptr::null_mut();
            let hbm_color = CreateDIBSection(
                hdc,
                (&bi as *const BITMAPV5HEADER).cast::<BITMAPINFO>(),
                DIB_RGB_COLORS,
                &mut bits_ptr,
                None,
                0,
            );
            let _ = ReleaseDC(HWND::default(), hdc);
            let hbm_color = hbm_color.map_err(|e| anyhow!("CreateDIBSection failed: {e}"))?;

            if bits_ptr.is_null() {
                let _ = DeleteObject(hbm_color);
                return Err(anyhow!("CreateDIBSection returned null pixel buffer"));
            }

            let dst =
                std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), (width * height * 4) as usize);
            for (dst_px, src_px) in dst.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
                dst_px[0] = src_px[2]; // B
                dst_px[1] = src_px[1]; // G
                dst_px[2] = src_px[0]; // R
                dst_px[3] = src_px[3]; // A
            }

            let mask_bytes = [0u8; 32 * 4];
            let hbm_mask = CreateBitmap(width, height, 1, 1, Some(mask_bytes.as_ptr().cast()));

            let icon_info = ICONINFO {
                fIcon: BOOL(1),
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: hbm_mask,
                hbmColor: hbm_color,
            };
            let icon_res = CreateIconIndirect(&icon_info);

            let _ = DeleteObject(hbm_color);
            if !hbm_mask.is_invalid() {
                let _ = DeleteObject(hbm_mask);
            }

            icon_res.map_err(|e| anyhow!("CreateIconIndirect failed: {e}"))
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_TRAY_CALLBACK {
            let mouse_event = (lparam.0 as u32) & 0xFFFF;
            match mouse_event {
                WM_LBUTTONUP => {
                    if let Some(ctx) = current_tray_ctx() {
                        unsafe {
                            let _ = SetForegroundWindow(ctx.hwnd);
                        }
                        let _ = ctx.cmd_tx.send(TrayCommand::ToggleCard);
                    }
                    return LRESULT(0);
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    if let Some(ctx) = current_tray_ctx() {
                        ctx.show_context_menu();
                    }
                    return LRESULT(0);
                }
                _ => return LRESULT(0),
            }
        }

        if msg == WM_TRAY_UPDATE {
            if let Some(ctx) = current_tray_ctx() {
                ctx.update_tooltip();
            }
            return LRESULT(0);
        }

        if msg == WM_TRAY_QUIT {
            if let Some(ctx) = current_tray_ctx() {
                ctx.remove_icon();
            }
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }

        if msg == WM_DESTROY {
            if let Some(ctx) = current_tray_ctx() {
                ctx.remove_icon();
            }
            unsafe {
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }

        let taskbar_msg = TASKBAR_CREATED_MSG.with(Cell::get);
        if taskbar_msg != 0 && msg == taskbar_msg {
            if let Some(ctx) = current_tray_ctx() {
                ctx.add_icon();
            }
            return LRESULT(0);
        }

        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn run_tray_thread(
        state: Arc<Mutex<TrayState>>,
        cmd_tx: Sender<TrayCommand>,
        hwnd_atomic: Arc<AtomicIsize>,
        ready_tx: mpsc::SyncSender<Result<isize>>,
    ) {
        let hicon = match create_tray_hicon() {
            Ok(icon) => icon,
            Err(err) => {
                let _ = ready_tx.send(Err(err));
                return;
            }
        };

        unsafe {
            let hinstance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let class_name = w!("TokenMeterTrayWindowClass");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(tray_wnd_proc),
                hInstance: hinstance,
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            // Top-level hidden WS_POPUP window so it receives TaskbarCreated broadcasts.
            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!("TokenMeterTrayHost"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                hinstance,
                None,
            ) {
                Ok(h) => h,
                Err(err) => {
                    let _ = DestroyIcon(hicon);
                    let _ = ready_tx.send(Err(anyhow!("CreateWindowExW for tray failed: {err}")));
                    return;
                }
            };

            let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
            TASKBAR_CREATED_MSG.with(|cell| cell.set(taskbar_created_msg));

            let ctx = Arc::new(TrayThreadCtx {
                hwnd,
                hicon,
                state,
                cmd_tx,
                icon_added: AtomicBool::new(false),
            });

            if !ctx.add_icon() {
                TASKBAR_CREATED_MSG.with(|cell| cell.set(0));
                let _ = DestroyWindow(hwnd);
                let _ = DestroyIcon(hicon);
                let _ = ready_tx.send(Err(anyhow!("Shell_NotifyIconW(NIM_ADD) failed")));
                return;
            }

            let raw_hwnd = hwnd.0 as isize;
            hwnd_atomic.store(raw_hwnd, Ordering::SeqCst);

            TRAY_CTX.with(|cell| {
                *cell.borrow_mut() = Some(Arc::clone(&ctx));
            });

            let _ = ready_tx.send(Ok(raw_hwnd));

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            TASKBAR_CREATED_MSG.with(|cell| cell.set(0));
            let final_ctx = TRAY_CTX.with(|cell| cell.borrow_mut().take());
            if let Some(ctx) = final_ctx {
                ctx.remove_icon();
                let _ = DestroyIcon(ctx.hicon);
            }
            hwnd_atomic.store(0, Ordering::SeqCst);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    };

    /// Lightweight cross-platform tray handle for macOS/Linux (keeps floating Orb active cleanly
    /// with zero external C/GTK shared-library dependencies).
    pub struct TrayHandle {
        state: Arc<Mutex<TrayState>>,
        _cmd_tx: Sender<TrayCommand>,
    }

    impl TrayHandle {
        pub fn spawn(initial: TrayState) -> Result<(Self, Receiver<TrayCommand>)> {
            let (cmd_tx, cmd_rx) = mpsc::channel();
            Ok((
                Self {
                    state: Arc::new(Mutex::new(initial)),
                    _cmd_tx: cmd_tx,
                },
                cmd_rx,
            ))
        }

        pub fn update_state(&self, next: TrayState) {
            if let Ok(mut guard) = self.state.lock() {
                *guard = next;
            }
        }

        pub fn shutdown(&self) {}
    }

    impl Drop for TrayHandle {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

pub struct TrayHandle(imp::TrayHandle);

impl TrayHandle {
    /// Spawns the platform system tray controller and returns `(TrayHandle, Receiver<TrayCommand>)`.
    pub fn spawn(initial: TrayState) -> Result<(Self, Receiver<TrayCommand>)> {
        let (inner, rx) = imp::TrayHandle::spawn(initial)?;
        Ok((Self(inner), rx))
    }

    /// Updates menu checkmarks and live tooltip text safely from any thread.
    pub fn update_state(&self, next: TrayState) {
        self.0.update_state(next);
    }

    /// Removes any active tray icon and shuts down background tray resources cleanly.
    pub fn shutdown(&self) {
        self.0.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_renders_non_empty_32x32_rgba() {
        let rgba = render_tray_icon_rgba();
        assert_eq!(rgba.len(), 32 * 32 * 4);
        let opaque_pixels = rgba.chunks_exact(4).filter(|p| p[3] > 200).count();
        assert!(
            opaque_pixels > 400,
            "expected solid badge pixels, got {opaque_pixels}"
        );
        // Verify glowing electric-blue arc pixels exist
        let blue_pixels = rgba
            .chunks_exact(4)
            .filter(|p| p[3] > 180 && p[2] > 200 && (p[2] as i16) > (p[0] as i16) + 40)
            .count();
        assert!(
            blue_pixels > 15,
            "expected blue arc pixels, got {blue_pixels}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn creates_and_destroys_native_win32_tray_hicon() {
        use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;

        let hicon = imp::create_tray_hicon().expect("create_tray_hicon");
        assert!(!hicon.is_invalid());
        unsafe {
            let _ = DestroyIcon(hicon);
        }
    }

    #[cfg(windows)]
    #[test]
    fn tooltip_truncates_cleanly_at_127_utf16_units() {
        let mut buf = [0u16; 128];
        let long = "测".repeat(200);
        imp::write_tooltip(&mut buf, &long);
        assert_eq!(buf[127], 0);
        assert_ne!(buf[126], 0);
    }

    #[cfg(windows)]
    #[test]
    fn reentrant_tray_callbacks_do_not_panic_or_abort() {
        use std::{ffi::c_void, sync::atomic::Ordering, thread, time::Duration};
        use windows::Win32::{
            Foundation::{HWND, LPARAM, WPARAM},
            UI::WindowsAndMessaging::{
                PostMessageW, SendMessageW, WM_CANCELMODE, WM_LBUTTONUP, WM_RBUTTONUP,
            },
        };

        let (handle, rx) = TrayHandle::spawn(TrayState::default()).expect("spawn tray");
        let raw = handle.0.hwnd.load(Ordering::Acquire);
        assert_ne!(raw, 0, "tray hwnd should be initialized");
        let hwnd = HWND(raw as *mut c_void);

        // 1. Left-click triggers synchronous SetForegroundWindow re-entrancy -> must not panic.
        unsafe {
            let _ = SendMessageW(
                hwnd,
                imp::WM_TRAY_CALLBACK,
                WPARAM(0),
                LPARAM(WM_LBUTTONUP as isize),
            );
        }
        let cmd = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected ToggleCard from left-click");
        assert_eq!(cmd, TrayCommand::ToggleCard);

        // 2. Right-click opens TrackPopupMenu (re-entering tray_wnd_proc); dismiss cleanly via WM_CANCELMODE.
        unsafe {
            let _ = PostMessageW(
                hwnd,
                imp::WM_TRAY_CALLBACK,
                WPARAM(0),
                LPARAM(WM_RBUTTONUP as isize),
            );
        }
        thread::sleep(Duration::from_millis(80));
        unsafe {
            let _ = PostMessageW(hwnd, WM_CANCELMODE, WPARAM(0), LPARAM(0));
        }
        thread::sleep(Duration::from_millis(80));

        // 3. Tooltip update + clean shutdown removes tray icon and joins thread cleanly.
        handle.update_state(TrayState {
            tooltip: "Token Meter · Test OK".to_string(),
            ..TrayState::default()
        });
        thread::sleep(Duration::from_millis(40));
        handle.shutdown();
    }
}
