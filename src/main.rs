#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

use gpui::{
    App, AppContext, Bounds, QuitMode, TaskExt, TitlebarOptions, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions, point, px, size,
};

use token_meter::app::{LaunchOptions, TokenMeterApp};
use token_meter::assets::EmbeddedAssets;
use token_meter::config::AppConfig;
use token_meter::platform::{
    CARD_WINDOW_H, CARD_WINDOW_W, ORB_WINDOW_H, ORB_WINDOW_W, WINDOW_TITLE, WinWindowController,
};

fn main() {
    let launch = LaunchOptions::from_args();
    let config = AppConfig::load();

    let (init_w, init_h) = if launch.start_expanded {
        (CARD_WINDOW_W, CARD_WINDOW_H)
    } else {
        (ORB_WINDOW_W, ORB_WINDOW_H)
    };

    gpui_platform::application()
        .with_assets(EmbeddedAssets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            let win = WinWindowController::start(config.always_on_top);
            let saved_orb = match (config.orb_x, config.orb_y) {
                (Some(x), Some(y)) => Some((x, y)),
                _ => None,
            };

            let bounds = Bounds::new(point(px(200.0), px(200.0)), size(px(init_w), px(init_h)));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(WINDOW_TITLE.into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                focus: launch.start_expanded,
                // On Windows, create hidden so win.attach() strips borders/backdrop before first paint;
                // on macOS/Linux, show directly via GPUI native windowing.
                show: cfg!(not(windows)),
                kind: WindowKind::PopUp,
                is_movable: false,
                // Keep resizable enabled so programmatic Orb <-> Card resizing is never blocked
                // (borderless WS_POPUP prevents manual edge dragging on Windows).
                is_resizable: true,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            };

            let win_for_view = win.clone();
            let config_for_view = config.clone();
            let launch_for_view = launch.clone();
            cx.open_window(options, move |window, cx| {
                let wh = window.window_handle();
                cx.new(|cx| TokenMeterApp::new(win_for_view, wh, config_for_view, launch_for_view, cx))
            })
            .detach_and_log_err(cx);

            let start_expanded = launch.start_expanded;
            let show_orb = config.show_orb;
            cx.foreground_executor()
                .spawn(async move {
                    if win.attach(WINDOW_TITLE) {
                        if start_expanded {
                            win.show_card(CARD_WINDOW_W, CARD_WINDOW_H, saved_orb, None);
                        } else if show_orb {
                            win.show_orb(ORB_WINDOW_W, ORB_WINDOW_H, saved_orb);
                        } else {
                            win.hide_window();
                        }
                    }
                })
                .detach();
        });
}
