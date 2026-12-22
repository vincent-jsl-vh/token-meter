use gpui::{Hsla, Rgba, rgb, rgba};

use crate::model::{Provider, SpeedTier, hex_to_rgb};

/// Core dark glass theme tokens calibrated against the reference stats card.
pub const CARD_BG: u32 = 0x141416;
pub const CARD_BG_TOP: u32 = 0x18191D;
pub const CARD_SURFACE: u32 = 0x1B1C20;
pub const CARD_SURFACE_HOVER: u32 = 0x222328;
pub const CARD_POPOVER_BG: u32 = 0x191A1E;
pub const CARD_BORDER: u32 = 0x26262B;
pub const CARD_BORDER_SUBTLE: u32 = 0x2E3038;
pub const DASHED_BORDER: u32 = 0x353841;

pub const ORB_BG: u32 = 0x161619;
pub const ORB_INNER_BG: u32 = 0x1E2026;
pub const ORB_RIM: u32 = 0x30333C;
pub const ORB_RING_TRACK: u32 = 0x2A2C33;

pub const TEXT_PRIMARY: u32 = 0xF4F5F7;
pub const TEXT_SECONDARY: u32 = 0x90949E;
pub const TEXT_MUTED: u32 = 0x797D86;
pub const TEXT_DIM: u32 = 0x585C65;

pub const PROGRESS_TRACK: u32 = 0x43454C;
pub const ACCENT_BLUE: u32 = 0x5C9AFF;
pub const STATUS_OK: u32 = 0x3ECF8E;
pub const STATUS_STALE: u32 = 0xE5A93C;
pub const STATUS_ERR: u32 = 0xEF5350;
pub const STATUS_MUTED: u32 = 0x5E626C;

pub const CARD_WIDTH: f32 = 420.0;
pub const CARD_RADIUS: f32 = 20.0;
pub const CARD_SHADOW_PAD_X: f32 = 36.0;
pub const CARD_SHADOW_PAD_TOP: f32 = 32.0;
pub const CARD_SHADOW_PAD_BOTTOM: f32 = 44.0;
pub const ORB_DIAMETER: f32 = 62.0;

#[inline]
pub fn hex_rgb(hex: u32) -> Rgba {
    rgb(hex)
}

#[inline]
pub fn hex_hsla(hex: u32, alpha: f32) -> Hsla {
    let (r, g, b) = hex_to_rgb(hex);
    let mut c: Hsla = Rgba {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: alpha.clamp(0.0, 1.0),
    }
    .into();
    c.a = alpha.clamp(0.0, 1.0);
    c
}

/// Perceived relative luminance (0.0..=1.0) for selecting crisp light vs dark foreground icons.
#[inline]
pub fn relative_luminance(hex: u32) -> f32 {
    let (r, g, b) = hex_to_rgb(hex);
    (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0
}

/// Saturation-preserving luminous `(lit_top, cool_deep_bottom)` gradient pair for jewel-cut arc tiles.
/// Preserves chroma so warm coral/champagne hues stay vibrant and clean instead of turning muddy brown.
pub fn segment_gradient_pair(hex: u32, highlighted: bool, edge_anchor: bool, alpha: f32) -> (Hsla, Hsla) {
    let base = hex_hsla(hex, alpha);
    let is_neutral = base.s < 0.12;

    let top = Hsla {
        h: base.h,
        s: if is_neutral {
            base.s
        } else {
            (base.s + if highlighted { 0.08 } else { 0.04 }).clamp(0.0, 1.0)
        },
        l: (base.l + if highlighted { 0.11 } else { 0.065 }).clamp(0.0, 0.96),
        a: alpha,
    };

    // Edge anchor wedges (leftmost / rightmost touching the base line) taper deeper smoothly into dark card bg,
    // while keeping saturation alive so colors never turn murky.
    let l_drop = match (highlighted, edge_anchor) {
        (true, true) => 0.13,
        (true, false) => 0.06,
        (false, true) => 0.17,
        (false, false) => 0.095,
    };
    let bottom = Hsla {
        h: base.h,
        s: if is_neutral {
            base.s
        } else {
            (base.s + 0.03).clamp(0.0, 1.0)
        },
        l: (base.l - l_drop).clamp(0.14, 0.88),
        a: alpha,
    };

    (top, bottom)
}

/// Crisp luminous 1px rim highlight around each arc segment tile (jewel-cut glass edge).
pub fn segment_rim_color(hex: u32, highlighted: bool, alpha_scale: f32) -> Hsla {
    let base = hex_hsla(hex, 1.0);
    let rim_alpha = (if highlighted { 0.78 } else { 0.44 }) * alpha_scale;
    Hsla {
        h: base.h,
        s: if base.s < 0.12 {
            base.s
        } else {
            (base.s * 0.85).clamp(0.0, 1.0)
        },
        l: (base.l + 0.22).clamp(0.48, 0.96),
        a: rim_alpha.clamp(0.0, 1.0),
    }
}

/// Computes glossy rounded-square badge `(top_hsla, bottom_hsla, glyph_rgb, rim_rgba)` locked 1:1
/// to a row's exact Agent-brand `color_hex`.
pub fn agent_badge_palette(color_hex: u32) -> (Hsla, Hsla, u32, Rgba) {
    let base = hex_hsla(color_hex, 1.0);
    let is_light = relative_luminance(color_hex) > 0.62;
    let top = Hsla {
        h: base.h,
        s: (base.s + 0.03).clamp(0.0, 1.0),
        l: (base.l + if is_light { 0.04 } else { 0.055 }).clamp(0.0, 0.97),
        a: 1.0,
    };
    let bottom = Hsla {
        h: base.h,
        s: (base.s + 0.04).clamp(0.0, 1.0),
        l: (base.l - if is_light { 0.09 } else { 0.10 }).clamp(0.12, 0.88),
        a: 1.0,
    };
    let glyph = if is_light { 0x16181F } else { 0xFFFFFF };
    let rim = if is_light {
        rgba(0xffffff55)
    } else {
        rgba(0xffffff26)
    };
    (top, bottom, glyph, rim)
}

/// Legacy provider badge style fallback.
pub fn provider_badge_style(provider: Provider) -> (u32, u32, u32, Rgba) {
    match provider {
        Provider::Google => (0x67A2FF, 0x457EE8, 0xFFFFFF, rgba(0xffffff22)),
        Provider::DeepSeek => (0x6779F8, 0x4A5BE0, 0xFFFFFF, rgba(0xffffff22)),
        Provider::OpenAI => (0xECEFF4, 0xCFD6E2, 0x16181F, rgba(0xffffff44)),
        Provider::Anthropic => (0xEE9874, 0xD47452, 0xFFFFFF, rgba(0xffffff24)),
        Provider::Cursor => (0x4CE2C0, 0x2AB899, 0xFFFFFF, rgba(0xffffff26)),
        Provider::Hunyuan => (0x5B9BFF, 0x3D7AE0, 0xFFFFFF, rgba(0xffffff22)),
        Provider::Qwen => (0x8B7CFF, 0x6758E5, 0xFFFFFF, rgba(0xffffff22)),
        Provider::Glm => (0x58B4FF, 0x3992E0, 0xFFFFFF, rgba(0xffffff22)),
        Provider::Kimi => (0x4CD9C0, 0x2DB69E, 0xFFFFFF, rgba(0xffffff22)),
        Provider::MiniMax => (0xF28A72, 0xD46850, 0xFFFFFF, rgba(0xffffff22)),
        Provider::Doubao => (0x62C8FF, 0x3EA6E6, 0xFFFFFF, rgba(0xffffff22)),
        Provider::Other => (0x2A2C33, 0x1E2026, 0xD8DCE4, rgba(0xffffff1a)),
    }
}

/// Accent color for the floating orb speed ring & subtle icon tint.
pub fn speed_tier_ring_hex(tier: SpeedTier, active_provider_color: u32) -> u32 {
    match tier {
        SpeedTier::Idle => 0x4B4F5B,
        SpeedTier::Snail => 0x3FD8B6,
        SpeedTier::Bike => {
            if active_provider_color != 0
                && active_provider_color != SpeedTier::Idle.default_color_hex()
            {
                active_provider_color
            } else {
                0x5C9AFF
            }
        }
        SpeedTier::Car => {
            if active_provider_color != 0
                && active_provider_color != SpeedTier::Idle.default_color_hex()
            {
                active_provider_color
            } else {
                0x75B5FF
            }
        }
        SpeedTier::Plane => 0xF2B488,
        SpeedTier::Rocket => 0xFF6B6B,
    }
}
