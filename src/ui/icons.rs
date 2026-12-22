use gpui::{
    BoxShadow, Hsla, IntoElement, ParentElement, Styled, div, linear_color_stop, linear_gradient,
    point, px, rgb, rgba, svg,
};

use crate::model::{Provider, SpeedTier, ToolSource};
use crate::ui::theme::{agent_badge_palette, hex_hsla, provider_badge_style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiIcon {
    ChartBar,
    GaugeRing,
    Sliders,
    MinimizeOrb,
    DownloadShare,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    Pin,
    Refresh,
    Check,
}

impl UiIcon {
    pub fn asset_path(self) -> &'static str {
        match self {
            UiIcon::ChartBar => "icons/chart_bar.svg",
            UiIcon::GaugeRing => "icons/gauge_ring.svg",
            UiIcon::Sliders => "icons/sliders.svg",
            UiIcon::MinimizeOrb => "icons/minimize_orb.svg",
            UiIcon::DownloadShare => "icons/download_share.svg",
            UiIcon::ChevronDown => "icons/chevron_down.svg",
            UiIcon::ChevronLeft => "icons/chevron_left.svg",
            UiIcon::ChevronRight => "icons/chevron_right.svg",
            UiIcon::Pin => "icons/pin.svg",
            UiIcon::Refresh => "icons/refresh.svg",
            UiIcon::Check => "icons/check.svg",
        }
    }
}

#[allow(dead_code)]
pub fn speed_tier_icon_path(tier: SpeedTier) -> &'static str {
    match tier {
        SpeedTier::Idle => "icons/speed_idle.svg",
        SpeedTier::Snail => "icons/speed_snail.svg",
        SpeedTier::Bike => "icons/speed_bike.svg",
        SpeedTier::Car => "icons/speed_car.svg",
        SpeedTier::Plane => "icons/speed_plane.svg",
        SpeedTier::Rocket => "icons/speed_rocket.svg",
    }
}

pub fn agent_icon_path(tool: ToolSource) -> &'static str {
    match tool {
        ToolSource::Antigravity => "icons/agent_antigravity.svg",
        ToolSource::ClaudeCode => "icons/agent_claude.svg",
        ToolSource::Cursor => "icons/agent_cursor.svg",
        ToolSource::Codex => "icons/agent_codex.svg",
        ToolSource::WorkBuddy => "icons/agent_workbuddy.svg",
        ToolSource::OpenCode => "icons/agent_opencode.svg",
    }
}

pub fn provider_icon_path(provider: Provider) -> &'static str {
    match provider {
        Provider::Google => "icons/provider_google.svg",
        Provider::DeepSeek => "icons/provider_deepseek.svg",
        Provider::OpenAI => "icons/provider_openai.svg",
        Provider::Anthropic => "icons/provider_anthropic.svg",
        Provider::Cursor => "icons/provider_cursor.svg",
        Provider::Hunyuan
        | Provider::Qwen
        | Provider::Glm
        | Provider::Kimi
        | Provider::MiniMax
        | Provider::Doubao
        | Provider::Other => "icons/provider_generic.svg",
    }
}

pub fn render_ui_icon(icon: UiIcon, size_px: f32, color: impl Into<Hsla>) -> impl IntoElement {
    svg()
        .path(icon.asset_path())
        .w(px(size_px))
        .h(px(size_px))
        .text_color(color.into())
        .flex_shrink_0()
}

#[allow(dead_code)]
pub fn render_speed_icon(tier: SpeedTier, size_px: f32, color: impl Into<Hsla>) -> impl IntoElement {
    svg()
        .path(speed_tier_icon_path(tier))
        .w(px(size_px))
        .h(px(size_px))
        .text_color(color.into())
        .flex_shrink_0()
}

/// 36x36 glossy rounded-square Agent brand badge tinted 1:1 with the row's exact `color_hex`.
pub fn render_agent_badge(tool: ToolSource, color_hex: u32, box_size: f32) -> impl IntoElement {
    let (bg_top, bg_bot, glyph_hex, rim_col) = agent_badge_palette(color_hex);
    let glyph_sz = (box_size * 0.56).round();
    let radius = (box_size * 0.25).round();

    div()
        .w(px(box_size))
        .h(px(box_size))
        .rounded(px(radius))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(linear_gradient(
            180.0,
            linear_color_stop(bg_top, 0.0),
            linear_color_stop(bg_bot, 1.0),
        ))
        .border_1()
        .border_color(rim_col)
        .shadow(vec![BoxShadow {
            color: rgba(0x00000038).into(),
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(4.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .child(
            svg()
                .path(agent_icon_path(tool))
                .w(px(glyph_sz))
                .h(px(glyph_sz))
                .text_color(rgb(glyph_hex)),
        )
}

/// Fallback provider rounded-square badge.
#[allow(dead_code)]
pub fn render_provider_badge(provider: Provider, box_size: f32) -> impl IntoElement {
    let (bg_top, bg_bot, glyph_hex, border_col) = provider_badge_style(provider);
    let glyph_sz = (box_size * 0.58).round();
    let radius = (box_size * 0.25).round();

    div()
        .w(px(box_size))
        .h(px(box_size))
        .rounded(px(radius))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(linear_gradient(
            180.0,
            linear_color_stop(hex_hsla(bg_top, 1.0), 0.0),
            linear_color_stop(hex_hsla(bg_bot, 1.0), 1.0),
        ))
        .border_1()
        .border_color(border_col)
        .shadow(vec![BoxShadow {
            color: rgba(0x00000038).into(),
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(4.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .child(
            svg()
                .path(provider_icon_path(provider))
                .w(px(glyph_sz))
                .h(px(glyph_sz))
                .text_color(rgb(glyph_hex)),
        )
}

/// 3 stacked dark mini rounded-square icons on the left of the "Other models" card (matching screenshot).
pub fn render_other_models_stack() -> impl IntoElement {
    let mini_card = |left_px: f32, bg_hex: u32, icon_alpha: f32| {
        div()
            .absolute()
            .top(px(2.0))
            .left(px(left_px))
            .w(px(30.0))
            .h(px(30.0))
            .rounded(px(8.0))
            .bg(rgb(bg_hex))
            .border_1()
            .border_color(rgba(0xffffff1a))
            .flex()
            .items_center()
            .justify_center()
            .shadow(vec![BoxShadow {
                color: rgba(0x00000050).into(),
                offset: point(px(-2.0), px(1.0)),
                blur_radius: px(4.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .child(
                svg()
                    .path("icons/provider_generic.svg")
                    .w(px(15.0))
                    .h(px(15.0))
                    .text_color(hex_hsla(0xD8DCE4, icon_alpha)),
            )
    };

    div()
        .relative()
        .w(px(56.0))
        .h(px(34.0))
        .flex_shrink_0()
        .child(mini_card(0.0, 0x1A1B1F, 0.35))
        .child(mini_card(12.0, 0x202227, 0.55))
        .child(mini_card(24.0, 0x26282F, 0.92))
}
