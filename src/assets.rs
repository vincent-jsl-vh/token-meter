use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

/// Compile-time embedded SVG icons so the release binary is completely self-contained.
pub struct EmbeddedAssets;

const ASSETS: &[(&str, &[u8])] = &[
    // Speed tiers (floating orb)
    ("icons/speed_idle.svg", include_bytes!("../assets/icons/speed_idle.svg")),
    ("icons/speed_snail.svg", include_bytes!("../assets/icons/speed_snail.svg")),
    ("icons/speed_bike.svg", include_bytes!("../assets/icons/speed_bike.svg")),
    ("icons/speed_car.svg", include_bytes!("../assets/icons/speed_car.svg")),
    ("icons/speed_plane.svg", include_bytes!("../assets/icons/speed_plane.svg")),
    ("icons/speed_rocket.svg", include_bytes!("../assets/icons/speed_rocket.svg")),
    // Coding Agent brand icons
    ("icons/agent_antigravity.svg", include_bytes!("../assets/icons/agent_antigravity.svg")),
    ("icons/agent_claude.svg", include_bytes!("../assets/icons/agent_claude.svg")),
    ("icons/agent_cursor.svg", include_bytes!("../assets/icons/agent_cursor.svg")),
    ("icons/agent_codex.svg", include_bytes!("../assets/icons/agent_codex.svg")),
    ("icons/agent_workbuddy.svg", include_bytes!("../assets/icons/agent_workbuddy.svg")),
    ("icons/agent_opencode.svg", include_bytes!("../assets/icons/agent_opencode.svg")),
    // Model providers
    ("icons/provider_google.svg", include_bytes!("../assets/icons/provider_google.svg")),
    ("icons/provider_deepseek.svg", include_bytes!("../assets/icons/provider_deepseek.svg")),
    ("icons/provider_openai.svg", include_bytes!("../assets/icons/provider_openai.svg")),
    ("icons/provider_anthropic.svg", include_bytes!("../assets/icons/provider_anthropic.svg")),
    ("icons/provider_cursor.svg", include_bytes!("../assets/icons/provider_cursor.svg")),
    ("icons/provider_generic.svg", include_bytes!("../assets/icons/provider_generic.svg")),
    // UI micro controls
    ("icons/chart_bar.svg", include_bytes!("../assets/icons/chart_bar.svg")),
    ("icons/gauge_ring.svg", include_bytes!("../assets/icons/gauge_ring.svg")),
    ("icons/sliders.svg", include_bytes!("../assets/icons/sliders.svg")),
    ("icons/minimize_orb.svg", include_bytes!("../assets/icons/minimize_orb.svg")),
    ("icons/download_share.svg", include_bytes!("../assets/icons/download_share.svg")),
    ("icons/chevron_down.svg", include_bytes!("../assets/icons/chevron_down.svg")),
    ("icons/chevron_left.svg", include_bytes!("../assets/icons/chevron_left.svg")),
    ("icons/chevron_right.svg", include_bytes!("../assets/icons/chevron_right.svg")),
    ("icons/pin.svg", include_bytes!("../assets/icons/pin.svg")),
    ("icons/refresh.svg", include_bytes!("../assets/icons/refresh.svg")),
    ("icons/check.svg", include_bytes!("../assets/icons/check.svg")),
];

impl AssetSource for EmbeddedAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ASSETS
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ASSETS
            .iter()
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}
