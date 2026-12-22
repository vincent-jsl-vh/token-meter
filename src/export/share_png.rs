//! High-DPI (2x, 840px wide) dark stats card PNG exporter & cross-platform clipboard copy.
//!
//! Renders an ultra-crisp vector card matching the live GPUI card 1:1:
//! - Elevated dark-glass rounded card (`#141416`, subtle translucent hairline rim + top specular sheen).
//! - Thick segmented 180° semi-circular arc gauge with luminous saturation-preserving gradients,
//!   smooth base depth, dark inter-segment gaps, and a crisp 1px bright translucent rim around every wedge.
//! - Centered bold total + date range rendered with OS-native system fonts (`Segoe UI` / `SF Pro` / `DejaVu`).
//! - Top 5 model rows with dedicated crisp Agent brand vector icons (`Antigravity`, `Claude Code`,
//!   `Cursor`, `Codex`, `WorkBuddy`, `OpenCode`) tinted in each row's exact `color_hex`, plus right-aligned colored progress bars.
//! - Dashed `Other models` card with 3 fanned dark mini-cards and clean footer.

use std::{
    f32::consts::PI,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use anyhow::{Context, Result, anyhow};
use chrono::Local;
use resvg::{
    tiny_skia::{Pixmap, Transform},
    usvg::{self, fontdb},
};

use crate::{
    config::AppConfig,
    model::{
        DashboardSnapshot, MetricMode, ToolSource, format_percentage, format_tokens_compact,
        hex_to_rgb,
    },
    platform::clipboard::copy_premultiplied_rgba_to_clipboard,
};

const CARD_W: f32 = 420.0;
const EXPORT_SCALE: f32 = 2.0;
const FONT_FAMILY_STACK: &str =
    "Segoe UI, SF Pro Display, Helvetica Neue, PingFang SC, Microsoft YaHei, DejaVu Sans, Noto Sans, Arial, sans-serif";

#[derive(Debug, Clone)]
pub struct ShareResult {
    pub file_path: PathBuf,
    pub copied_to_clipboard: bool,
}

static FONT_DB: OnceLock<Arc<fontdb::Database>> = OnceLock::new();

#[cfg(windows)]
fn platform_font_candidates() -> (&'static [&'static str], &'static str) {
    (
        &[
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\seguisb.ttf",
            r"C:\Windows\Fonts\segoeuib.ttf",
            r"C:\Windows\Fonts\segoeuisl.ttf",
            r"C:\Windows\Fonts\msyh.ttc",
            r"C:\Windows\Fonts\msyhbd.ttc",
            r"C:\Windows\Fonts\arial.ttf",
            r"C:\Windows\Fonts\arialbd.ttf",
        ],
        "Segoe UI",
    )
}

#[cfg(target_os = "macos")]
fn platform_font_candidates() -> (&'static [&'static str], &'static str) {
    (
        &[
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/SFNSDisplay.ttf",
            "/System/Library/Fonts/HelveticaNeue.ttc",
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        ],
        "SF Pro Display",
    )
}

#[cfg(target_os = "linux")]
fn platform_font_candidates() -> (&'static [&'static str], &'static str) {
    (
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        ],
        "DejaVu Sans",
    )
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn platform_font_candidates() -> (&'static [&'static str], &'static str) {
    (&[], "sans-serif")
}

fn load_font_db() -> Arc<fontdb::Database> {
    FONT_DB
        .get_or_init(|| {
            let mut db = fontdb::Database::new();
            let (candidates, default_family) = platform_font_candidates();
            for path in candidates {
                if Path::new(path).exists() {
                    let _ = db.load_font_file(path);
                }
            }
            if db.is_empty() {
                db.load_system_fonts();
            }
            db.set_sans_serif_family(default_family);
            Arc::new(db)
        })
        .clone()
}

/// Renders the Share Card PNG at 2x high-DPI (`840px` wide, adaptive height), saves it to
/// `<app_data_dir>/exports/token-meter-YYYYMMDD-HHMMSS.png`, and copies it to the system clipboard.
pub fn export_share_png(snapshot: &DashboardSnapshot) -> Result<ShareResult> {
    let export_dir = AppConfig::app_data_dir().join("exports");
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let file_path = export_dir.join(format!("token-meter-{stamp}.png"));
    export_share_png_to(snapshot, &file_path, true)
}

/// Renders the Share Card PNG to an explicit `output_path` and optionally copies it to clipboard.
pub fn export_share_png_to(
    snapshot: &DashboardSnapshot,
    output_path: &Path,
    copy_to_clipboard: bool,
) -> Result<ShareResult> {
    let (width, height, premul_rgba, png_bytes) = render_share_card_png(snapshot)?;

    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create export directory {}", parent.display()))?;
    }
    fs::write(output_path, &png_bytes)
        .with_context(|| format!("failed to write share PNG to {}", output_path.display()))?;

    let copied_to_clipboard = if copy_to_clipboard {
        copy_premultiplied_rgba_to_clipboard(width, height, &premul_rgba).is_ok()
    } else {
        false
    };

    Ok(ShareResult {
        file_path: output_path.to_path_buf(),
        copied_to_clipboard,
    })
}

/// Pure renderer returning `(pixel_width, pixel_height, premultiplied_rgba, png_bytes)`.
pub fn render_share_card_png(
    snapshot: &DashboardSnapshot,
) -> Result<(u32, u32, Vec<u8>, Vec<u8>)> {
    let (svg, logical_h) = build_share_card_svg(snapshot);

    let (_, default_family) = platform_font_candidates();
    let mut opt = usvg::Options::default();
    opt.font_family = default_family.to_string();
    opt.fontdb = load_font_db();

    let tree = usvg::Tree::from_str(&svg, &opt)
        .map_err(|e| anyhow!("failed to parse share card SVG: {e}"))?;

    let px_w = (CARD_W * EXPORT_SCALE).round() as u32;
    let px_h = (logical_h * EXPORT_SCALE).round() as u32;

    let mut pixmap =
        Pixmap::new(px_w, px_h).ok_or_else(|| anyhow!("failed to allocate {px_w}x{px_h} pixmap"))?;

    resvg::render(
        &tree,
        Transform::from_scale(EXPORT_SCALE, EXPORT_SCALE),
        &mut pixmap.as_mut(),
    );

    let premul_rgba = pixmap.data().to_vec();
    let png_bytes = pixmap
        .encode_png()
        .context("failed to encode share card PNG")?;

    Ok((px_w, px_h, premul_rgba, png_bytes))
}

struct GaugeSegment {
    tokens: u64,
    color_hex: u32,
}

fn build_share_card_svg(snapshot: &DashboardSnapshot) -> (String, f32) {
    let top_models = &snapshot.top_models[..snapshot.top_models.len().min(5)];
    let has_other = snapshot.other_models.model_count > 0 || snapshot.other_models.tokens > 0;

    let rows_start_y: f32 = 246.0;
    let row_stride: f32 = 76.0;
    let rows_end_y = if top_models.is_empty() {
        rows_start_y + 44.0
    } else {
        rows_start_y + (top_models.len() as f32) * row_stride
    };

    let other_card_y = rows_end_y + 6.0;
    let other_card_h: f32 = 74.0;
    let content_end_y = if has_other {
        other_card_y + other_card_h
    } else {
        rows_end_y
    };

    let footer_y = content_end_y + 34.0;
    let card_h = (footer_y + 26.0).ceil();

    let mut defs = String::with_capacity(4096);
    let mut body = String::with_capacity(10240);

    // Subtle card top-to-bottom depth & top specular sheen matching the elevated dark-glass GPUI card
    let _ = writeln!(
        defs,
        r##"<linearGradient id="card_bg_grad" x1="0%" y1="0%" x2="0%" y2="100%">
  <stop offset="0%" stop-color="#17171B"/>
  <stop offset="16%" stop-color="#141416"/>
  <stop offset="100%" stop-color="#121215"/>
</linearGradient>
<linearGradient id="card_top_sheen" x1="0%" y1="0%" x2="100%" y2="0%">
  <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.0"/>
  <stop offset="22%" stop-color="#FFFFFF" stop-opacity="0.12"/>
  <stop offset="78%" stop-color="#FFFFFF" stop-opacity="0.12"/>
  <stop offset="100%" stop-color="#FFFFFF" stop-opacity="0.0"/>
</linearGradient>"##
    );

    // 1. Elevated dark-glass rounded card (#141416 + crisp translucent hairline rim)
    let _ = writeln!(
        body,
        r##"<rect x="0.5" y="0.5" width="{w:.1}" height="{h:.1}" rx="20" fill="url(#card_bg_grad)" stroke="#FFFFFF" stroke-opacity="0.10" stroke-width="1"/>"##,
        w = CARD_W - 1.0,
        h = card_h - 1.0
    );
    let _ = writeln!(
        body,
        r##"<line x1="26" y1="1.5" x2="{x2:.1}" y2="1.5" stroke="url(#card_top_sheen)" stroke-width="1"/>"##,
        x2 = CARD_W - 26.0
    );

    // 2. Exquisite luminous segmented semi-circular arc gauge with 1px bright rim strokes
    let cx = CARD_W * 0.5;
    let cy = 204.0_f32;
    let r_out = 178.0_f32;
    let r_in = 109.0_f32;

    let mut segments: Vec<GaugeSegment> = top_models
        .iter()
        .filter(|m| m.tokens > 0)
        .map(|m| GaugeSegment {
            tokens: m.tokens,
            color_hex: m.color_hex,
        })
        .collect();
    if snapshot.other_models.tokens > 0 {
        segments.push(GaugeSegment {
            tokens: snapshot.other_models.tokens,
            color_hex: snapshot.other_models.color_hex,
        });
    }

    if segments.is_empty() {
        let path = annular_sector_path(cx, cy, r_in, r_out, PI, 2.0 * PI, 5.0);
        let _ = writeln!(
            body,
            r##"<path d="{path}" fill="#26282F" stroke="#FFFFFF" stroke-opacity="0.14" stroke-width="1.0"/>"##
        );
    } else {
        let total_seg_tokens: u64 = segments.iter().map(|s| s.tokens).sum();
        let n = segments.len();
        let gap_rad = if n > 1 { 0.036_f32 } else { 0.0 };
        let usable_rad = (PI - gap_rad * (n.saturating_sub(1) as f32)).max(0.2);

        let min_span = (0.038_f32).min(usable_rad / (n as f32 * 2.0));
        let mut raw_spans: Vec<f32> = segments
            .iter()
            .map(|s| {
                if total_seg_tokens == 0 {
                    usable_rad / n as f32
                } else {
                    (s.tokens as f64 / total_seg_tokens as f64) as f32 * usable_rad
                }
            })
            .collect();
        let mut deficit = 0.0_f32;
        let mut slack = 0.0_f32;
        for span in &mut raw_spans {
            if *span < min_span {
                deficit += min_span - *span;
                *span = min_span;
            } else {
                slack += *span - min_span;
            }
        }
        if deficit > 0.0 && slack > 0.0 {
            let scale = ((slack - deficit) / slack).clamp(0.0, 1.0);
            for span in &mut raw_spans {
                if *span > min_span {
                    *span = min_span + (*span - min_span) * scale;
                }
            }
        }

        let mut cursor = PI;
        for (idx, (seg, span)) in segments.iter().zip(raw_spans.iter()).enumerate() {
            let a0 = cursor;
            let a1 = (cursor + *span).min(2.0 * PI);
            cursor = a1 + gap_rad;

            let is_anchor_edge = idx == 0 || idx + 1 == n;
            let (top_hex, mid_hex, bot_hex, rim_hex) =
                luminous_segment_palette(seg.color_hex, is_anchor_edge);
            let grad_id = format!("seg_grad_{idx}");
            let _ = writeln!(
                defs,
                r##"<linearGradient id="{grad_id}" x1="0%" y1="0%" x2="0%" y2="100%">
  <stop offset="0%" stop-color="{top_hex}"/>
  <stop offset="56%" stop-color="{mid_hex}"/>
  <stop offset="100%" stop-color="{bot_hex}"/>
</linearGradient>"##
            );

            let path = annular_sector_path(cx, cy, r_in, r_out, a0, a1, 4.8);
            // Fill jewel-cut gradient wedge + crisp 1px bright translucent contour rim
            let _ = writeln!(
                body,
                r##"<path d="{path}" fill="url(#{grad_id})" stroke="{rim_hex}" stroke-opacity="0.50" stroke-width="1.05" stroke-linejoin="round"/>"##
            );
        }
    }

    // 3. Centered big total + date range inside arch with arch-chord dynamic font sizing
    let raw_total = snapshot.formatted_total();
    let raw_range = snapshot.formatted_date_range();
    let hero_font_size = fit_arch_hero_font_size(&raw_total, r_in, cy - 160.0);
    let range_font_size = fit_arch_subtitle_font_size(&raw_range, r_in, cy - 186.0);
    let total_label = escape_xml(&raw_total);
    let range_label = escape_xml(&raw_range);
    let _ = writeln!(
        body,
        r##"<text x="{cx:.1}" y="160" text-anchor="middle" font-family="{FONT_FAMILY_STACK}" font-size="{hero_font_size:.1}" font-weight="700" fill="#F4F5F7" letter-spacing="-0.6">{total_label}</text>"##
    );
    let _ = writeln!(
        body,
        r##"<text x="{cx:.1}" y="186" text-anchor="middle" font-family="{FONT_FAMILY_STACK}" font-size="{range_font_size:.1}" font-weight="400" fill="#8A8D96">{range_label}</text>"##
    );

    // 4. Top 5 model rows (Agent brand vector badges tinted in row.color_hex + right-aligned bars)
    if top_models.is_empty() {
        let _ = writeln!(
            body,
            r##"<text x="{cx:.1}" y="{y:.1}" text-anchor="middle" font-family="{FONT_FAMILY_STACK}" font-size="14" fill="#7D8089">No token usage in selected range</text>"##,
            y = rows_start_y + 20.0
        );
    } else {
        for (idx, row) in top_models.iter().enumerate() {
            let y = rows_start_y + (idx as f32) * row_stride;
            let badge_x = 24.0_f32;
            let badge_y = y + 1.5;

            render_agent_badge_svg(
                &mut defs,
                &mut body,
                idx,
                row.primary_tool,
                row.color_hex,
                badge_x,
                badge_y,
                35.0,
            );

            let title = escape_xml(&truncate_chars(&row.display_name, 25));
            let subtitle = escape_xml(&truncate_chars(&row.subtitle, 30));
            let tok_str = escape_xml(&format_tokens_compact(row.tokens));
            let pct_str = escape_xml(&format_percentage(row.percentage));
            let fill_color = format_hex_css(row.color_hex);

            let _ = writeln!(
                body,
                r##"<text x="72" y="{ty:.1}" font-family="{FONT_FAMILY_STACK}" font-size="15.5" font-weight="600" fill="#F2F3F5">{title}</text>"##,
                ty = y + 16.0
            );
            let _ = writeln!(
                body,
                r##"<text x="72" y="{sy:.1}" font-family="{FONT_FAMILY_STACK}" font-size="13" font-weight="400" fill="#848790">{subtitle}</text>"##,
                sy = y + 36.5
            );
            let _ = writeln!(
                body,
                r##"<text x="396" y="{ty:.1}" text-anchor="end" font-family="{FONT_FAMILY_STACK}" font-size="15.5" font-weight="600" fill="#F2F3F5">{tok_str}</text>"##,
                ty = y + 16.0
            );
            let _ = writeln!(
                body,
                r##"<text x="396" y="{sy:.1}" text-anchor="end" font-family="{FONT_FAMILY_STACK}" font-size="13" font-weight="400" fill="#8A8D96">{pct_str}</text>"##,
                sy = y + 36.5
            );

            // Signature right-aligned colored progress bar over dark gray track with crisp gap
            let bar_x = 24.0_f32;
            let bar_w = 372.0_f32;
            let bar_y = y + 54.0;
            let bar_h = 3.6_f32;
            let bar_r = 1.8_f32;

            let ratio = (row.percentage / 100.0).clamp(0.0, 1.0) as f32;
            let fill_w = if row.tokens == 0 {
                0.0
            } else {
                (ratio * bar_w).max(4.5).min(bar_w)
            };

            if fill_w <= 0.1 {
                let _ = writeln!(
                    body,
                    r##"<rect x="{bar_x:.1}" y="{bar_y:.1}" width="{bar_w:.1}" height="{bar_h:.1}" rx="{bar_r:.1}" fill="#2E3036"/>"##
                );
            } else if fill_w >= bar_w - 4.0 {
                let _ = writeln!(
                    body,
                    r##"<rect x="{bar_x:.1}" y="{bar_y:.1}" width="{bar_w:.1}" height="{bar_h:.1}" rx="{bar_r:.1}" fill="{fill_color}"/>"##
                );
            } else {
                let track_gap = 4.0_f32;
                let left_track_w = (bar_w - fill_w - track_gap).max(0.0);
                if left_track_w > 1.0 {
                    let _ = writeln!(
                        body,
                        r##"<rect x="{bar_x:.1}" y="{bar_y:.1}" width="{left_track_w:.1}" height="{bar_h:.1}" rx="{bar_r:.1}" fill="#2E3036"/>"##
                    );
                }
                let fill_x = bar_x + bar_w - fill_w;
                let _ = writeln!(
                    body,
                    r##"<rect x="{fill_x:.1}" y="{bar_y:.1}" width="{fill_w:.1}" height="{bar_h:.1}" rx="{bar_r:.1}" fill="{fill_color}"/>"##
                );
            }
        }
    }

    // 5. Dashed "Other models" card
    if has_other {
        let _ = writeln!(
            body,
            r##"<rect x="14" y="{other_card_y:.1}" width="392" height="{other_card_h:.1}" rx="12" fill="#151518" stroke="#31333B" stroke-width="1.2" stroke-dasharray="4 4"/>"##
        );

        let stack_y = other_card_y + 22.0;
        let stack_cards = [
            (26.0_f32, "#1C1D22", "#2D2F38", 0.55_f32),
            (38.0_f32, "#202228", "#33353F", 0.72_f32),
            (50.0_f32, "#262830", "#3C3F4B", 1.0_f32),
        ];
        for (sx, fill_c, stroke_c, bolt_opacity) in stack_cards {
            let _ = writeln!(
                body,
                r##"<rect x="{sx:.1}" y="{stack_y:.1}" width="29" height="29" rx="7.5" fill="{fill_c}" stroke="{stroke_c}" stroke-width="1"/>"##
            );
            let bx = sx + 14.5;
            let by = stack_y + 14.5;
            let _ = writeln!(
                body,
                r##"<path d="M {x0:.1} {y0:.1} L {x1:.1} {y1:.1} L {x2:.1} {y2:.1} L {x3:.1} {y3:.1} L {x4:.1} {y4:.1} L {x5:.1} {y5:.1} Z" fill="#E6E8EE" fill-opacity="{bolt_opacity:.2}"/>"##,
                x0 = bx + 1.2,
                y0 = by - 7.0,
                x1 = bx - 4.8,
                y1 = by + 0.8,
                x2 = bx - 0.5,
                y2 = by + 0.8,
                x3 = bx - 1.5,
                y3 = by + 7.2,
                x4 = bx + 4.8,
                y4 = by - 0.9,
                x5 = bx + 0.5,
                y5 = by - 0.9,
            );
        }

        let other_count = snapshot.other_models.model_count;
        let other_tok = escape_xml(&format_tokens_compact(snapshot.other_models.tokens));
        let other_pct = escape_xml(&format_percentage(snapshot.other_models.percentage));

        let _ = writeln!(
            body,
            r##"<text x="96" y="{ty:.1}" font-family="{FONT_FAMILY_STACK}" font-size="15" font-weight="600" fill="#F2F3F5">Other models</text>"##,
            ty = other_card_y + 32.5
        );
        let _ = writeln!(
            body,
            r##"<text x="96" y="{sy:.1}" font-family="{FONT_FAMILY_STACK}" font-size="13" font-weight="400" fill="#848790">{other_count}</text>"##,
            sy = other_card_y + 52.5
        );
        let _ = writeln!(
            body,
            r##"<text x="392" y="{ty:.1}" text-anchor="end" font-family="{FONT_FAMILY_STACK}" font-size="15" font-weight="600" fill="#F2F3F5">{other_tok}</text>"##,
            ty = other_card_y + 32.5
        );
        let _ = writeln!(
            body,
            r##"<text x="392" y="{sy:.1}" text-anchor="end" font-family="{FONT_FAMILY_STACK}" font-size="13" font-weight="400" fill="#8A8D96">{other_pct}</text>"##,
            sy = other_card_y + 52.5
        );
    }

    // 6. Clean footer matching reference typography
    let top_n = top_models.len().max(1);
    let footer_text = match (snapshot.query.tool_filter, snapshot.query.metric_mode) {
        (Some(tool), MetricMode::ExcludeCache) => {
            format!(
                "Top {top_n} models  ·  {}  ·  Excl. Cache  ·  Token Meter",
                tool.display_name()
            )
        }
        (Some(tool), MetricMode::IncludeCache) => {
            format!("Top {top_n} models  ·  {}  ·  Token Meter", tool.display_name())
        }
        (None, MetricMode::ExcludeCache) => {
            format!("Top {top_n} models  ·  Excl. Cache  ·  Token Meter")
        }
        (None, MetricMode::IncludeCache) => {
            format!("Top {top_n} models  ·  Token Meter")
        }
    };
    let footer_xml = escape_xml(&footer_text);
    let _ = writeln!(
        body,
        r##"<text x="{cx:.1}" y="{footer_y:.1}" text-anchor="middle" font-family="{FONT_FAMILY_STACK}" font-size="12.5" font-weight="400" fill="#7C7F88">{footer_xml}</text>"##
    );

    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{CARD_W:.0}" height="{card_h:.0}" viewBox="0 0 {CARD_W:.0} {card_h:.0}">
<defs>
{defs}
</defs>
{body}
</svg>"##
    );
    (svg, card_h)
}

/// Builds a closed SVG path for an annular sector with smoothly rounded corners.
fn annular_sector_path(
    cx: f32,
    cy: f32,
    r_in: f32,
    r_out: f32,
    a0: f32,
    a1: f32,
    desired_corner_r: f32,
) -> String {
    let span = (a1 - a0).max(0.005);
    let thickness = (r_out - r_in).max(2.0);
    let max_r_by_arc = (span * r_in * 0.35).max(0.5);
    let cr = desired_corner_r.min(thickness * 0.35).min(max_r_by_arc);

    let da_out = (cr / r_out).min(span * 0.4);
    let da_in = (cr / r_in).min(span * 0.4);

    let pt = |r: f32, a: f32| (cx + r * a.cos(), cy + r * a.sin());

    let c_out0 = pt(r_out, a0);
    let c_out1 = pt(r_out, a1);
    let c_in1 = pt(r_in, a1);
    let c_in0 = pt(r_in, a0);

    let p_rad0_out = pt(r_out - cr, a0);
    let p_out_start = pt(r_out, a0 + da_out);
    let p_out_end = pt(r_out, a1 - da_out);
    let p_rad1_out = pt(r_out - cr, a1);
    let p_rad1_in = pt(r_in + cr, a1);
    let p_in_end = pt(r_in, a1 - da_in);
    let p_in_start = pt(r_in, a0 + da_in);
    let p_rad0_in = pt(r_in + cr, a0);

    let large_arc_out = if (a1 - da_out) - (a0 + da_out) > PI { 1 } else { 0 };
    let large_arc_in = if (a1 - da_in) - (a0 + da_in) > PI { 1 } else { 0 };

    format!(
        "M {:.2} {:.2} Q {:.2} {:.2} {:.2} {:.2} A {:.2} {:.2} 0 {} 1 {:.2} {:.2} Q {:.2} {:.2} {:.2} {:.2} L {:.2} {:.2} Q {:.2} {:.2} {:.2} {:.2} A {:.2} {:.2} 0 {} 0 {:.2} {:.2} Q {:.2} {:.2} {:.2} {:.2} Z",
        p_rad0_out.0,
        p_rad0_out.1,
        c_out0.0,
        c_out0.1,
        p_out_start.0,
        p_out_start.1,
        r_out,
        r_out,
        large_arc_out,
        p_out_end.0,
        p_out_end.1,
        c_out1.0,
        c_out1.1,
        p_rad1_out.0,
        p_rad1_out.1,
        p_rad1_in.0,
        p_rad1_in.1,
        c_in1.0,
        c_in1.1,
        p_in_end.0,
        p_in_end.1,
        r_in,
        r_in,
        large_arc_in,
        p_in_start.0,
        p_in_start.1,
        c_in0.0,
        c_in0.1,
        p_rad0_in.0,
        p_rad0_in.1,
    )
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= 1e-5 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - rf).abs() < 1e-5 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < 1e-5 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h /= 6.0;
    (h, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    if s <= 1e-5 {
        let v = (l * 255.0).round().clamp(0.0, 255.0) as u8;
        return (v, v, v);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue_to_rgb = |mut t: f32| -> f32 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    let r = (hue_to_rgb(h + 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8;
    let g = (hue_to_rgb(h) * 255.0).round().clamp(0.0, 255.0) as u8;
    let b = (hue_to_rgb(h - 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8;
    (r, g, b)
}

fn format_rgb_css(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn relative_luminance(hex: u32) -> f32 {
    let (r, g, b) = hex_to_rgb(hex);
    (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0
}

/// Computes saturation-preserving luminous 3-stop shading + crisp bright rim color so warm hues
/// (like Claude coral/champagne) stay radiant and jewel-like instead of turning muddy brown.
fn luminous_segment_palette(hex: u32, is_anchor_edge: bool) -> (String, String, String, String) {
    let (r, g, b) = hex_to_rgb(hex);
    let (h, s, l) = rgb_to_hsl(r, g, b);

    // Crisp specular top lift
    let (tr, tg, tb) = hsl_to_rgb(h, (s * 1.04).min(1.0), (l + 0.09).min(0.96));
    // Rich luminous mid-body
    let (mr, mg, mb) = (r, g, b);
    // Clean bottom depth: slightly richer saturation & cool shadow blend for anchor edges
    let (br, bg, bb) = if is_anchor_edge {
        let (dr, dg, db) = hsl_to_rgb(h, (s * 1.08).min(1.0), (l * 0.72).max(0.18));
        // Subtle blend toward deep obsidian card surface (#1A1C24) at the arch foot
        (
            ((dr as f32) * 0.78 + 26.0 * 0.22).round().clamp(0.0, 255.0) as u8,
            ((dg as f32) * 0.78 + 28.0 * 0.22).round().clamp(0.0, 255.0) as u8,
            ((db as f32) * 0.78 + 36.0 * 0.22).round().clamp(0.0, 255.0) as u8,
        )
    } else {
        hsl_to_rgb(h, (s * 1.06).min(1.0), (l * 0.84).max(0.24))
    };

    // Crisp bright 1px jewel rim highlight
    let (rr, rg, rb) = hsl_to_rgb(h, (s * 0.85).min(1.0), (l + 0.22).min(0.98));

    (
        format_rgb_css(tr, tg, tb),
        format_rgb_css(mr, mg, mb),
        format_rgb_css(br, bg, bb),
        format_rgb_css(rr, rg, rb),
    )
}

/// Renders a glossy Agent brand rounded-square badge tinted in `color_hex` with the exact
/// vector emblem matching `assets/icons/agent_*.svg`.
#[allow(clippy::too_many_arguments)]
fn render_agent_badge_svg(
    defs: &mut String,
    body: &mut String,
    idx: usize,
    tool: ToolSource,
    color_hex: u32,
    x: f32,
    y: f32,
    size: f32,
) {
    let (r, g, b) = hex_to_rgb(color_hex);
    let (h, s, l) = rgb_to_hsl(r, g, b);
    let (tr, tg, tb) = hsl_to_rgb(h, (s * 1.02).min(1.0), (l + 0.08).min(0.97));
    let (br, bg, bb) = hsl_to_rgb(h, (s * 1.06).min(1.0), (l * 0.85).max(0.20));

    let grad_id = format!("badge_grad_{idx}");
    let _ = writeln!(
        defs,
        r##"<linearGradient id="{grad_id}" x1="0%" y1="0%" x2="0%" y2="100%">
  <stop offset="0%" stop-color="{top}"/>
  <stop offset="100%" stop-color="{bot}"/>
</linearGradient>"##,
        top = format_rgb_css(tr, tg, tb),
        bot = format_rgb_css(br, bg, bb),
    );

    // Glossy rounded-square tile with delicate inner rim
    let _ = writeln!(
        body,
        r##"<rect x="{x:.1}" y="{y:.1}" width="{size:.1}" height="{size:.1}" rx="9" fill="url(#{grad_id})" stroke="#FFFFFF" stroke-opacity="0.24" stroke-width="1"/>"##
    );

    // Dark obsidian glyph on light tiles (Codex white/silver, OpenCode amber-gold, pale accents);
    // crisp white glyph on deeper saturated tiles.
    let glyph = if relative_luminance(color_hex) > 0.62 {
        "#14161B"
    } else {
        "#FFFFFF"
    };

    // Scale 24x24 agent SVG viewBox cleanly to 19.5x19.5 centered inside the 35x35 badge
    let icon_sz = 19.5_f32;
    let scale = icon_sz / 24.0;
    let tx = x + (size - icon_sz) * 0.5;
    let ty = y + (size - icon_sz) * 0.5;

    let _ = writeln!(
        body,
        r##"<g transform="translate({tx:.2} {ty:.2}) scale({scale:.4})">"##
    );
    match tool {
        ToolSource::Antigravity => {
            let _ = writeln!(
                body,
                r##"<path d="M12 3.2c.65 0 1.24.36 1.54.94l6.65 13.1c.46.91-.37 1.93-1.35 1.65l-5.72-1.63a4.1 4.1 0 0 0-2.24 0l-5.72 1.63c-.98.28-1.81-.74-1.35-1.65l6.65-13.1c.3-.58.89-.94 1.54-.94Zm0 4.35-3.42 6.95 2.75-.78a2.5 2.5 0 0 1 1.34 0l2.75.78L12 7.55Z" fill="{glyph}" fill-rule="evenodd"/>"##
            );
            let _ = writeln!(
                body,
                r##"<circle cx="12" cy="18.9" r="1.65" fill="{glyph}"/>"##
            );
        }
        ToolSource::ClaudeCode => {
            let _ = writeln!(
                body,
                r##"<path d="M12 2.4c.55 0 1 .45 1 1v5.1l3.6-3.6a1 1 0 1 1 1.42 1.42L14.42 9.9l5.18-.01a1 1 0 1 1 0 2l-5.12.01 3.54 3.54a1 1 0 0 1-1.42 1.42L13 13.26v5.34a1 1 0 1 1-2 0v-5.34l-3.6 3.6a1 1 0 0 1-1.42-1.42l3.54-3.54H4.4a1 1 0 1 1 0-2h5.18L5.98 6.32A1 1 0 0 1 7.4 4.9L11 8.5V3.4c0-.55.45-1 1-1Z" fill="{glyph}"/>"##
            );
        }
        ToolSource::Codex => {
            let _ = writeln!(
                body,
                r##"<path d="M12 2.6 19.9 7.15v9.7L12 21.4 4.1 16.85v-9.7L12 2.6Z" fill="none" stroke="{glyph}" stroke-width="1.9" stroke-linejoin="round"/>"##
            );
            let _ = writeln!(
                body,
                r##"<path d="m8.2 9.6 3.1 2.4-3.1 2.4" fill="none" stroke="{glyph}" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"/>"##
            );
            let _ = writeln!(
                body,
                r##"<path d="M12.6 14.5h3.5" fill="none" stroke="{glyph}" stroke-width="2.0" stroke-linecap="round"/>"##
            );
        }
        ToolSource::Cursor => {
            let _ = writeln!(
                body,
                r##"<path d="M12 2.4 20.4 7.2v9.6L12 21.6 3.6 16.8V7.2L12 2.4Z" fill="none" stroke="{glyph}" stroke-width="1.85" stroke-linejoin="round"/>"##
            );
            let _ = writeln!(
                body,
                r##"<path d="M12 2.6v9.4m0 0 8.2-4.7M12 12 3.8 7.3M12 12v9.4" fill="none" stroke="{glyph}" stroke-width="1.5" stroke-linejoin="round" stroke-opacity="0.72"/>"##
            );
            let _ = writeln!(
                body,
                r##"<path d="M12 6.8 17.2 9.8v5.8L12 12.6l-5.2 3V9.8L12 6.8Z" fill="{glyph}"/>"##
            );
        }
        ToolSource::WorkBuddy => {
            let _ = writeln!(
                body,
                r##"<path d="M3.6 7.4 7.1 17.6c.22.64 1.12.66 1.37.03l3.1-7.82a.46.46 0 0 1 .86 0l3.1 7.82c.25.63 1.15.61 1.37-.03l3.5-10.2" fill="none" stroke="{glyph}" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"/>"##
            );
            let _ = writeln!(
                body,
                r##"<path d="M12 2.8 13.3 5.1 12 6.8 10.7 5.1 12 2.8Z" fill="{glyph}"/>"##
            );
        }
        ToolSource::OpenCode => {
            let _ = writeln!(
                body,
                r##"<rect x="2.8" y="4.2" width="18.4" height="15.6" rx="3.4" fill="none" stroke="{glyph}" stroke-width="1.85"/>"##
            );
            let _ = writeln!(
                body,
                r##"<path d="M8.8 9.2 6.1 12l2.7 2.8" fill="none" stroke="{glyph}" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"##
            );
            let _ = writeln!(
                body,
                r##"<path d="M15.2 9.2 17.9 12l-2.7 2.8" fill="none" stroke="{glyph}" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"##
            );
            let _ = writeln!(
                body,
                r##"<path d="m13.1 8.6-2.2 6.8" fill="none" stroke="{glyph}" stroke-width="1.8" stroke-linecap="round"/>"##
            );
        }
    }
    let _ = writeln!(body, r##"</g>"##);
}

fn weighted_hero_em_width(text: &str) -> f32 {
    text.chars()
        .map(|ch| match ch {
            'M' | 'W' => 0.90,
            'B' | 'K' | 'G' | 'T' => 0.68,
            '0'..='9' => 0.63,
            '.' | ',' => 0.30,
            ' ' => 0.32,
            _ => 0.62,
        })
        .sum()
}

/// Computes a bold hero font size guaranteed to fit cleanly inside the circular inner arch chord
/// at the text's cap-height with generous horizontal breathing room on both sides.
fn fit_arch_hero_font_size(text: &str, r_in: f32, baseline_above_center: f32) -> f32 {
    let em_width = weighted_hero_em_width(text).max(1.0);
    let mut font_size = 33.0_f32;
    for _ in 0..5 {
        let y_top = (baseline_above_center + font_size * 0.74).min(r_in - 6.0);
        let chord = 2.0 * (r_in * r_in - y_top * y_top).max(0.0).sqrt();
        // Reserve 26px horizontal breathing room on each side inside the inner circular arch wall.
        let safe_width = (chord - 52.0).max(64.0);
        font_size = (safe_width / em_width).clamp(18.0, 33.0);
    }
    font_size
}

/// Computes a subtitle font size for the centered date range so long cross-year labels like
/// `"Dec 16, 2025 → Dec 22, 2026"` stay comfortably inside the inner arch base.
fn fit_arch_subtitle_font_size(text: &str, r_in: f32, baseline_above_center: f32) -> f32 {
    let char_count = text.chars().count();
    let max_size = if char_count > 18 { 11.2 } else { 13.0 };
    let em_width: f32 = text
        .chars()
        .map(|ch| match ch {
            '→' | 'M' | 'W' => 0.85,
            ' ' | ',' | '.' => 0.30,
            '0'..='9' => 0.56,
            _ => 0.54,
        })
        .sum::<f32>()
        .max(1.0);
    let y_top = (baseline_above_center + max_size * 0.76).min(r_in - 6.0);
    let chord = 2.0 * (r_in * r_in - y_top * y_top).max(0.0).sqrt();
    let safe_width = (chord - 28.0).max(80.0);
    (safe_width / em_width).clamp(9.5, max_size)
}

fn format_hex_css(hex: u32) -> String {
    let (r, g, b) = hex_to_rgb(hex);
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ModelRow, OtherModelsSummary, Provider, TokenBreakdown};
    use chrono::NaiveDate;

    fn sample_snapshot() -> DashboardSnapshot {
        let mut snap = DashboardSnapshot::default();
        snap.total_tokens = 25_740_000_000;
        snap.display_start_date = NaiveDate::from_ymd_opt(2026, 8, 3);
        snap.display_end_date = NaiveDate::from_ymd_opt(2026, 12, 22);
        snap.top_models = vec![
            ModelRow {
                model_id: "antigravity:gemini-4-neon".into(),
                display_name: "Gemini 4 Neon".into(),
                provider: Provider::Google,
                primary_tool: ToolSource::Antigravity,
                subtitle: "Antigravity · Google".into(),
                color_hex: 0x5C9AFF,
                tokens: 7_620_000_000,
                percentage: 29.6,
                breakdown: TokenBreakdown::ZERO,
                tool_shares: vec![],
                raw_models: vec![],
            },
            ModelRow {
                model_id: "claude_code:claude-opus-5.5".into(),
                display_name: "Claude Opus 5.5".into(),
                provider: Provider::Anthropic,
                primary_tool: ToolSource::ClaudeCode,
                subtitle: "Claude Code · Anthropic".into(),
                color_hex: 0xE88A64,
                tokens: 7_500_000_000,
                percentage: 29.1,
                breakdown: TokenBreakdown::ZERO,
                tool_shares: vec![],
                raw_models: vec![],
            },
            ModelRow {
                model_id: "claude_code:claude-opus-5".into(),
                display_name: "Claude Opus 5".into(),
                provider: Provider::Anthropic,
                primary_tool: ToolSource::ClaudeCode,
                subtitle: "Claude Code · Anthropic".into(),
                color_hex: 0xF2B488,
                tokens: 5_470_000_000,
                percentage: 21.3,
                breakdown: TokenBreakdown::ZERO,
                tool_shares: vec![],
                raw_models: vec![],
            },
            ModelRow {
                model_id: "cursor:cursor-auto".into(),
                display_name: "Cursor Auto".into(),
                provider: Provider::Cursor,
                primary_tool: ToolSource::Cursor,
                subtitle: "Cursor".into(),
                color_hex: 0x3FD8B6,
                tokens: 3_656_000_000,
                percentage: 14.2,
                breakdown: TokenBreakdown::ZERO,
                tool_shares: vec![],
                raw_models: vec![],
            },
            ModelRow {
                model_id: "codex:gpt-5.3-codex".into(),
                display_name: "GPT-5.3 Codex".into(),
                provider: Provider::OpenAI,
                primary_tool: ToolSource::Codex,
                subtitle: "Codex · OpenAI".into(),
                color_hex: 0xECEFF4,
                tokens: 890_000_000,
                percentage: 3.5,
                breakdown: TokenBreakdown::ZERO,
                tool_shares: vec![],
                raw_models: vec![],
            },
        ];
        snap.other_models = OtherModelsSummary {
            models: vec![],
            model_count: 14,
            tokens: 604_000_000,
            percentage: 2.3,
            color_hex: 0x6E737D,
        };
        snap
    }

    #[test]
    fn renders_high_dpi_share_png_with_expected_dimensions_and_signature() {
        let snap = sample_snapshot();
        let (w, h, rgba, png) = render_share_card_png(&snap).expect("render_share_card_png");
        assert_eq!(w, 840);
        assert!(h >= 1450 && h <= 1650, "unexpected share card height: {h}");
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);

        let bright_pixels = rgba
            .chunks_exact(4)
            .filter(|p| p[3] > 200 && (p[0] > 180 || p[1] > 180 || p[2] > 180))
            .count();
        assert!(
            bright_pixels > 15_000,
            "expected substantial rendered gauge/text pixels, got {bright_pixels}"
        );
    }

    #[test]
    fn export_share_png_to_writes_file_on_disk() {
        let snap = sample_snapshot();
        let tmp_path = std::env::temp_dir().join(format!(
            "token-meter-test-share-{}.png",
            std::process::id()
        ));
        let res = export_share_png_to(&snap, &tmp_path, false).expect("export_share_png_to");
        assert_eq!(res.file_path, tmp_path);
        assert!(!res.copied_to_clipboard);
        let bytes = fs::read(&tmp_path).expect("read exported png");
        assert_eq!(&bytes[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        let _ = fs::remove_file(&tmp_path);
    }

    #[test]
    fn renders_empty_snapshot_without_error() {
        let snap = DashboardSnapshot::default();
        let (w, h, _, png) = render_share_card_png(&snap).expect("empty render");
        assert_eq!(w, 840);
        assert!(h > 600);
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    }

    #[test]
    fn arch_chord_dynamic_font_sizing_scales_wide_totals_and_long_dates_cleanly() {
        let r_in = 109.0_f32;
        let short_hero = fit_arch_hero_font_size("25.8B", r_in, 44.0);
        let wide_hero = fit_arch_hero_font_size("882.9M", r_in, 44.0);
        let huge_hero = fit_arch_hero_font_size("1,234.5B", r_in, 44.0);

        assert!((short_hero - 33.0).abs() < 0.01, "short hero: {short_hero}");
        assert!(
            wide_hero < short_hero && wide_hero >= 24.0,
            "882.9M should scale cleanly inside arch: {wide_hero}"
        );
        assert!(
            huge_hero < wide_hero && huge_hero >= 22.0,
            "1,234.5B should scale down further: {huge_hero}"
        );

        // Verify fitted hero text stays strictly within inner arch chord with >=48px total margin
        for label in ["25.8B", "882.9M", "1,234.5B", "99,999.9B"] {
            let sz = fit_arch_hero_font_size(label, r_in, 44.0);
            let y_top = 44.0 + sz * 0.74;
            let chord = 2.0 * (r_in * r_in - y_top * y_top).sqrt();
            let est_w = weighted_hero_em_width(label) * sz;
            assert!(
                est_w <= chord - 48.0,
                "{label} at {sz:.1}px ({est_w:.1}px) too tight for chord {chord:.1}px"
            );
        }

        let short_date = fit_arch_subtitle_font_size("Nov 23 → Dec 22", r_in, 18.0);
        let long_date = fit_arch_subtitle_font_size("Dec 16, 2025 → Dec 22, 2026", r_in, 18.0);
        assert!((short_date - 13.0).abs() < 0.01);
        assert!(long_date <= 11.2 && long_date >= 9.5);
    }

    #[test]
    fn renders_wide_882m_share_png_cleanly() {
        let mut snap = sample_snapshot();
        snap.total_tokens = 882_900_000;
        snap.display_start_date = NaiveDate::from_ymd_opt(2025, 12, 16);
        snap.display_end_date = NaiveDate::from_ymd_opt(2026, 12, 22);
        let (w, h, _, png) = render_share_card_png(&snap).expect("wide 882.9M render");
        assert_eq!(w, 840);
        assert!(h >= 1450);
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    }

    #[test]
    fn renders_workbuddy_and_opencode_domestic_models_share_png() {
        let mut snap = DashboardSnapshot::default();
        snap.total_tokens = 186_400_000;
        snap.display_start_date = NaiveDate::from_ymd_opt(2026, 11, 1);
        snap.display_end_date = NaiveDate::from_ymd_opt(2026, 12, 22);
        snap.top_models = vec![
            ModelRow {
                model_id: "workbuddy:deepseek-v4.1-flash".into(),
                display_name: "DeepSeek V4.1 Flash".into(),
                provider: Provider::DeepSeek,
                primary_tool: ToolSource::WorkBuddy,
                subtitle: "WorkBuddy · DeepSeek".into(),
                color_hex: 0x7C6CF6,
                tokens: 78_200_000,
                percentage: 42.0,
                breakdown: TokenBreakdown::ZERO,
                tool_shares: vec![],
                raw_models: vec![],
            },
            ModelRow {
                model_id: "workbuddy:hunyuan-4".into(),
                display_name: "Hunyuan 4".into(),
                provider: Provider::Hunyuan,
                primary_tool: ToolSource::WorkBuddy,
                subtitle: "WorkBuddy · Hunyuan".into(),
                color_hex: 0x988BFF,
                tokens: 46_500_000,
                percentage: 24.9,
                breakdown: TokenBreakdown::ZERO,
                tool_shares: vec![],
                raw_models: vec![],
            },
            ModelRow {
                model_id: "opencode:qwen-3-coder".into(),
                display_name: "Qwen 3 Coder".into(),
                provider: Provider::Qwen,
                primary_tool: ToolSource::OpenCode,
                subtitle: "OpenCode · Qwen".into(),
                color_hex: 0xF0C35E,
                tokens: 31_400_000,
                percentage: 16.8,
                breakdown: TokenBreakdown::ZERO,
                tool_shares: vec![],
                raw_models: vec![],
            },
            ModelRow {
                model_id: "opencode:glm-5".into(),
                display_name: "GLM 5".into(),
                provider: Provider::Glm,
                primary_tool: ToolSource::OpenCode,
                subtitle: "OpenCode · GLM".into(),
                color_hex: 0xF6D686,
                tokens: 18_300_000,
                percentage: 9.8,
                breakdown: TokenBreakdown::ZERO,
                tool_shares: vec![],
                raw_models: vec![],
            },
            ModelRow {
                model_id: "workbuddy:kimi-k2".into(),
                display_name: "Kimi K2".into(),
                provider: Provider::Kimi,
                primary_tool: ToolSource::WorkBuddy,
                subtitle: "WorkBuddy · Kimi".into(),
                color_hex: 0x6656E5,
                tokens: 12_000_000,
                percentage: 6.4,
                breakdown: TokenBreakdown::ZERO,
                tool_shares: vec![],
                raw_models: vec![],
            },
        ];
        let (w, h, rgba, png) =
            render_share_card_png(&snap).expect("workbuddy + opencode share png");
        assert_eq!(w, 840);
        assert!(h >= 1200 && h <= 1650);
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        // Verify both Indigo-Violet (WorkBuddy) and Amber-Gold (OpenCode) pixels are rendered
        let indigo_px = rgba
            .chunks_exact(4)
            .filter(|p| p[3] > 200 && p[2] > 200 && p[0] > 90 && p[0] < 180 && p[1] < 160)
            .count();
        let gold_px = rgba
            .chunks_exact(4)
            .filter(|p| p[3] > 200 && p[0] > 210 && p[1] > 165 && p[2] < 150)
            .count();
        assert!(indigo_px > 2_000, "expected WorkBuddy indigo pixels, got {indigo_px}");
        assert!(gold_px > 1_000, "expected OpenCode amber-gold pixels, got {gold_px}");
    }
}
