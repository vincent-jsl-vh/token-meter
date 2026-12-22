use std::f32::consts::{FRAC_PI_2, PI, TAU};

use gpui::{
    Bounds, BoxShadow, Hsla, IntoElement, LineCap, LineJoin, MouseButton, MouseMoveEvent,
    MouseUpEvent, ParentElement, PathBuilder, PathStyle, Pixels, Point, StrokeOptions, Styled,
    Window, bounds, canvas, div, fill, linear_color_stop, linear_gradient, point, prelude::*, px,
    rgba, size,
};

use crate::model::{RateSnapshot, SpeedTier, format_rate_compact};
use crate::ui::theme::{
    ORB_BG, ORB_DIAMETER, ORB_INNER_BG, ORB_RING_TRACK, TEXT_MUTED, TEXT_PRIMARY, hex_hsla,
    hex_rgb, speed_tier_ring_hex,
};

/// Local coordinates of the circular orb inside the enlarged transparent orb host (`240 x 168`).
/// Leaves 52px bottom clearance and 89px side clearance so drop shadow fades to 0 alpha on pure white.
pub const ORB_HOST_W: f32 = 240.0;
pub const ORB_HOST_H: f32 = 168.0;
pub const ORB_LEFT: f32 = (ORB_HOST_W - ORB_DIAMETER) * 0.5;
pub const ORB_TOP: f32 = 54.0;

pub struct OrbRenderParams<'a> {
    pub rate: &'a RateSnapshot,
    pub hovered: bool,
    pub dragging: bool,
    pub anim_phase: f32,
}

#[inline]
fn pt(x: f32, y: f32) -> Point<Pixels> {
    point(px(x), px(y))
}

#[inline]
fn rot_pt(ox: f32, oy: f32, lx: f32, ly: f32, cos_a: f32, sin_a: f32) -> Point<Pixels> {
    pt(ox + lx * cos_a - ly * sin_a, oy + lx * sin_a + ly * cos_a)
}

fn paint_circle_fill(window: &mut Window, cx: f32, cy: f32, r: f32, color: Hsla) {
    let b = bounds(point(px(cx - r), px(cy - r)), size(px(r * 2.0), px(r * 2.0)));
    window.paint_quad(fill(b, color).corner_radii(px(r)));
}

fn paint_circle_stroke(window: &mut Window, cx: f32, cy: f32, r: f32, width: f32, color: Hsla) {
    let steps = 28usize;
    let mut pb = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }));
    for i in 0..=steps {
        let a = (i as f32 / steps as f32) * TAU;
        let p = pt(cx + r * a.cos(), cy + r * a.sin());
        if i == 0 {
            pb.move_to(p);
        } else {
            pb.line_to(p);
        }
    }
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

fn paint_polyline(
    window: &mut Window,
    pts: &[Point<Pixels>],
    width: f32,
    color: Hsla,
    closed: bool,
) {
    if pts.len() < 2 {
        return;
    }
    let mut pb = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }));
    pb.move_to(pts[0]);
    for &p in &pts[1..] {
        pb.line_to(p);
    }
    if closed {
        pb.close();
    }
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

fn paint_polygon_fill(window: &mut Window, pts: &[Point<Pixels>], color: Hsla) {
    if pts.len() < 3 {
        return;
    }
    let mut pb = PathBuilder::fill();
    pb.move_to(pts[0]);
    for &p in &pts[1..] {
        pb.line_to(p);
    }
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

fn build_circle_arc_stroke(
    cx: f32,
    cy: f32,
    radius: f32,
    start_rad: f32,
    sweep_rad: f32,
    stroke_width: f32,
) -> Option<gpui::Path> {
    if sweep_rad <= 0.005 {
        return None;
    }
    let clamped_sweep = sweep_rad.min(TAU - 0.002);
    let steps = ((clamped_sweep * 24.0).ceil() as usize).clamp(8, 96);

    let mut pb = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: stroke_width,
        line_cap: LineCap::Round,
        ..Default::default()
    }));

    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let angle = start_rad + clamped_sweep * t;
        let x = cx + radius * angle.cos();
        let y = cy + radius * angle.sin();
        if i == 0 {
            pb.move_to(pt(x, y));
        } else {
            pb.line_to(pt(x, y));
        }
    }
    pb.build().ok()
}

/// 1) Idle: Smooth crescent moon gently bobbing + 3 drifting rising Z strokes.
fn paint_anim_idle(window: &mut Window, cx: f32, cy: f32, phase: f32, hovered: bool) {
    let bob = (phase * 0.85).sin() * 1.1;
    let mx = cx - 2.6;
    let my = cy + 1.2 + bob;
    let base_alpha = if hovered { 0.90 } else { 0.74 };
    let moon_col = hex_hsla(0xE8ECF6, base_alpha);

    // Outer circle of crescent moon
    paint_circle_fill(window, mx, my, 7.6, moon_col);
    // Cutout orb interior circle offset up-right to form a crisp crescent
    paint_circle_fill(window, mx + 3.2, my - 2.5, 6.2, hex_hsla(0x191A20, 1.0));

    // 3 drifting Z strokes rising smoothly up-right with fade envelope
    for i in 0..3 {
        let u = ((phase * 0.24) + (i as f32 / 3.0)).rem_euclid(1.0);
        let fade = (u * PI).sin().powf(0.75);
        let alpha = fade * (if hovered { 0.88 } else { 0.72 });
        if alpha < 0.04 {
            continue;
        }
        let zx = cx + 3.2 + u * 5.8 + (u * TAU).sin() * 0.7;
        let zy = cy - 0.8 - u * 9.2;
        let sz = 2.0 + u * 1.35;
        let z_pts = [
            pt(zx - sz * 0.55, zy - sz * 0.55),
            pt(zx + sz * 0.55, zy - sz * 0.55),
            pt(zx - sz * 0.55, zy + sz * 0.55),
            pt(zx + sz * 0.55, zy + sz * 0.55),
        ];
        paint_polyline(window, &z_pts, 1.25, hex_hsla(0xD5DCEB, alpha), false);
    }
}

/// 2) Tier 1 (`步行` / Walk): Stylized walking person with articulated alternating legs (bent knees),
/// opposite swinging arms, vertical walk bob, and scrolling ground dashes.
fn paint_anim_walk(window: &mut Window, cx: f32, cy: f32, phase: f32, ring_hex: u32) {
    let bob = -((phase * 2.0).cos().abs()) * 1.15;
    let base_y = cy + bob;

    let near_col = hex_hsla(TEXT_PRIMARY, 0.98);
    let far_col = hex_hsla(TEXT_PRIMARY, 0.50);
    let dash_col = hex_hsla(ring_hex, 0.65);

    // Key joints (slight natural forward lean toward right)
    let head_x = cx + 1.4;
    let head_y = base_y - 8.5;
    let sh_x = cx + 0.6;
    let sh_y = base_y - 4.5;
    let hip_x = cx - 0.6;
    let hip_y = base_y + 1.3;

    let compute_leg = |p: f32| -> (Point<Pixels>, Point<Pixels>) {
        // Thigh swings forward (+x) and backward (-x); knee bends naturally on recovery swing.
        let thigh_a = p.sin() * 0.60 + 0.06;
        let bend = ((p.cos() * 0.5 + 0.5).powf(1.15)) * 0.78 + 0.08;
        let l1 = 4.9_f32;
        let l2 = 4.8_f32;
        let kx = hip_x + l1 * thigh_a.sin();
        let ky = hip_y + l1 * thigh_a.cos();
        let shin_a = thigh_a - bend;
        let fx = kx + l2 * shin_a.sin();
        let fy = ky + l2 * shin_a.cos();
        (pt(kx, ky), pt(fx, fy))
    };

    let compute_arm = |p: f32| -> (Point<Pixels>, Point<Pixels>) {
        let upper_a = p.sin() * 0.66;
        let elbow_flex = 0.36 + 0.32 * (p.sin() * 0.5 + 0.5);
        let a1 = 3.5_f32;
        let a2 = 3.2_f32;
        let ex = sh_x + a1 * upper_a.sin();
        let ey = sh_y + a1 * upper_a.cos();
        let fore_a = upper_a + elbow_flex;
        let hx = ex + a2 * fore_a.sin();
        let hy = ey + a2 * fore_a.cos();
        (pt(ex, ey), pt(hx, hy))
    };

    // Scrolling ground dashes underneath feet (right -> left synced with stride)
    let ground_y = cy + 11.4;
    for i in 0..2 {
        let u = ((phase / PI) * 0.5 + i as f32 * 0.5).rem_euclid(1.0);
        let fade = (u * PI).sin();
        let gx = cx + 9.5 - u * 19.0;
        let len = 4.2_f32;
        paint_polyline(
            window,
            &[pt(gx - len * 0.5, ground_y), pt(gx + len * 0.5, ground_y)],
            1.35,
            Hsla {
                a: dash_col.a * fade,
                ..dash_col
            },
            false,
        );
    }

    // Back limb pass (far arm + far leg)
    let (far_elbow, far_hand) = compute_arm(phase);
    paint_polyline(window, &[pt(sh_x, sh_y), far_elbow, far_hand], 1.65, far_col, false);

    let (far_knee, far_foot) = compute_leg(phase + PI);
    paint_polyline(window, &[pt(hip_x, hip_y), far_knee, far_foot], 2.0, far_col, false);

    // Torso & head
    paint_polyline(window, &[pt(sh_x, sh_y), pt(hip_x, hip_y)], 2.35, near_col, false);
    paint_circle_fill(window, head_x, head_y, 2.55, near_col);

    // Front limb pass (near leg + near arm)
    let (near_knee, near_foot) = compute_leg(phase);
    paint_polyline(window, &[pt(hip_x, hip_y), near_knee, near_foot], 2.15, near_col, false);

    let (near_elbow, near_hand) = compute_arm(phase + PI);
    paint_polyline(window, &[pt(sh_x, sh_y), near_elbow, near_hand], 1.8, near_col, false);
}

/// 3) Bike: Minimalist bicycle with rotating spokes, diamond frame, crank, and wind streak.
fn paint_anim_bike(window: &mut Window, cx: f32, cy: f32, phase: f32, ring_hex: u32) {
    let bounce = (phase * 2.0).sin() * 0.45;
    let by = cy + bounce;
    let main_col = hex_hsla(TEXT_PRIMARY, 0.96);
    let spoke_col = hex_hsla(TEXT_PRIMARY, 0.52);

    let r_wheel = 4.5_f32;
    let rw_x = cx - 6.8;
    let fw_x = cx + 6.8;
    let wy = by + 4.2;

    // Animated horizontal wind streaks gliding right -> left behind the bike
    for (i, &vy) in [cy - 7.8, cy - 2.4].iter().enumerate() {
        let u = (phase * 0.35 + i as f32 * 0.52).rem_euclid(1.0);
        let fade = (u * PI).sin();
        let x0 = cx - 2.0 - u * 11.5;
        let len = if i == 0 { 5.2 } else { 3.8 };
        paint_polyline(
            window,
            &[pt(x0 - len, vy), pt(x0, vy)],
            1.2,
            hex_hsla(ring_hex, 0.65 * fade),
            false,
        );
    }

    // Rotating spokes inside both wheels
    let spoke_rot = phase * 1.6;
    for &wx in &[rw_x, fw_x] {
        for s in 0..3 {
            let a = spoke_rot + (s as f32) * (PI / 3.0);
            let dx = (r_wheel - 0.7) * a.cos();
            let dy = (r_wheel - 0.7) * a.sin();
            paint_polyline(
                window,
                &[pt(wx - dx, wy - dy), pt(wx + dx, wy + dy)],
                0.95,
                spoke_col,
                false,
            );
        }
        paint_circle_stroke(window, wx, wy, r_wheel, 1.65, main_col);
        paint_circle_fill(window, wx, wy, 1.0, main_col);
    }

    // Crisp diamond frame
    let bb = pt(cx - 0.6, wy);
    let seat_top = pt(cx - 3.6, by - 3.6);
    let head_top = pt(cx + 4.2, by - 3.0);
    let rw = pt(rw_x, wy);
    let fw = pt(fw_x, wy);

    paint_polyline(window, &[rw, bb, seat_top, rw], 1.55, main_col, false);
    paint_polyline(window, &[bb, head_top, fw], 1.55, main_col, false);
    paint_polyline(window, &[seat_top, head_top], 1.55, main_col, false);
    // Saddle & handlebar
    paint_polyline(
        window,
        &[pt(cx - 5.2, by - 4.0), pt(cx - 2.0, by - 4.0)],
        1.75,
        main_col,
        false,
    );
    paint_polyline(
        window,
        &[head_top, pt(cx + 5.6, by - 4.2), pt(cx + 7.2, by - 3.8)],
        1.65,
        main_col,
        false,
    );

    // Spinning crank indicator dot at bottom bracket
    let crank_a = phase * 1.6;
    paint_polyline(
        window,
        &[
            bb,
            pt(cx - 0.6 + 2.2 * crank_a.cos(), wy + 2.2 * crank_a.sin()),
        ],
        1.3,
        hex_hsla(ring_hex, 0.95),
        false,
    );
}

/// 4) Car: Sleek fastback silhouette + spinning alloy wheel hubs + zooming speed dashes.
fn paint_anim_car(window: &mut Window, cx: f32, cy: f32, phase: f32, ring_hex: u32) {
    let bounce = (phase * 3.2).sin() * 0.45;
    let oy = cy + 0.8 + bounce;
    let ox = cx + 1.4;
    let body_col = hex_hsla(TEXT_PRIMARY, 0.96);
    let cutout_col = hex_hsla(ORB_BG, 1.0);

    // 2 animated speed dashes shooting behind the car
    for (i, &(dy, len)) in [(-3.0_f32, 5.4_f32), (1.8_f32, 4.4_f32)].iter().enumerate() {
        let u = (phase * 0.55 + i as f32 * 0.48).rem_euclid(1.0);
        let fade = (u * PI).sin();
        let sx = cx - 9.0 - u * 6.0;
        paint_polyline(
            window,
            &[pt(sx - len, cy + dy), pt(sx, cy + dy)],
            1.4,
            hex_hsla(ring_hex, 0.80 * fade),
            false,
        );
    }

    // Sleek aerodynamic fastback body polygon
    let body_pts = [
        pt(ox - 10.6, oy + 3.4),
        pt(ox - 10.8, oy + 0.2),
        pt(ox - 9.2, oy - 1.2),
        pt(ox - 5.2, oy - 5.0),
        pt(ox + 1.2, oy - 5.0),
        pt(ox + 5.4, oy - 1.4),
        pt(ox + 10.2, oy - 0.4),
        pt(ox + 11.2, oy + 1.2),
        pt(ox + 10.8, oy + 3.4),
    ];
    paint_polygon_fill(window, &body_pts, body_col);

    // Sleek cabin window cutout
    let cabin_pts = [
        pt(ox - 6.8, oy - 1.2),
        pt(ox - 4.4, oy - 3.7),
        pt(ox + 0.8, oy - 3.7),
        pt(ox + 3.6, oy - 1.2),
    ];
    paint_polygon_fill(window, &cabin_pts, cutout_col);

    // Two spinning wheels
    let wheel_rot = phase * 2.5;
    for &wx in &[ox - 6.0, ox + 5.8] {
        let wy = oy + 3.6;
        paint_circle_fill(window, wx, wy, 3.6, cutout_col);
        paint_circle_stroke(window, wx, wy, 2.8, 1.45, body_col);
        for s in 0..3 {
            let a = wheel_rot + (s as f32) * (PI / 3.0);
            let dx = 2.0 * a.cos();
            let dy = 2.0 * a.sin();
            paint_polyline(
                window,
                &[pt(wx - dx, wy - dy), pt(wx + dx, wy + dy)],
                0.9,
                hex_hsla(ring_hex, 0.85),
                false,
            );
        }
        paint_circle_fill(window, wx, wy, 0.85, body_col);
    }
}

/// 5) Plane: Swept-wing jet smoothly banking/gliding + animated diagonal slipstream streaks.
fn paint_anim_plane(window: &mut Window, cx: f32, cy: f32, phase: f32, ring_hex: u32) {
    let glide_x = (phase * 0.9).cos() * 0.85;
    let glide_y = (phase * 0.9).sin() * 1.25;
    let bank = (phase * 0.9).cos() * 0.06;
    let angle = -PI * 0.25 + bank;
    let (sin_a, cos_a) = angle.sin_cos();

    let px0 = cx + 0.8 + glide_x;
    let py0 = cy - 0.6 + glide_y;

    // 3 diagonal airflow slipstreams passing smoothly down-left
    let dir_x = -angle.cos();
    let dir_y = -angle.sin();
    let perp_x = -dir_y;
    let perp_y = dir_x;
    for (i, &(lat, len)) in [(-7.5_f32, 6.2_f32), (7.5_f32, 5.6_f32), (0.0_f32, 5.0_f32)]
        .iter()
        .enumerate()
    {
        let u = (phase * 0.42 + i as f32 * 0.34).rem_euclid(1.0);
        let fade = (u * PI).sin();
        let travel = -4.0 + u * 16.0;
        let sx = cx + perp_x * lat + dir_x * travel;
        let sy = cy + perp_y * lat + dir_y * travel;
        let ex = sx + dir_x * len;
        let ey = sy + dir_y * len;
        paint_polyline(
            window,
            &[pt(sx, sy), pt(ex, ey)],
            1.25,
            hex_hsla(ring_hex, 0.68 * fade),
            false,
        );
    }

    // Crisp symmetrical swept-wing jet silhouette (local +X = nose, local Y = wing span)
    let local_jet: [(f32, f32); 14] = [
        (10.8, 0.0),   // nose tip
        (7.8, -1.6),
        (2.4, -1.8),
        (-2.8, -10.4), // left wingtip
        (-5.2, -9.8),
        (-2.8, -1.9),
        (-7.4, -1.4),
        (-10.2, -4.6), // left tail
        (-11.4, -3.8),
        (-9.6, 0.0),   // tail cone
        (-11.4, 3.8),  // right tail
        (-10.2, 4.6),
        (-7.4, 1.4),
        (-2.8, 1.9),
    ];
    let local_jet_full: [(f32, f32); 17] = [
        local_jet[0],
        local_jet[1],
        local_jet[2],
        local_jet[3],
        local_jet[4],
        local_jet[5],
        local_jet[6],
        local_jet[7],
        local_jet[8],
        local_jet[9],
        local_jet[10],
        local_jet[11],
        local_jet[12],
        local_jet[13],
        (-5.2, 9.8),
        (-2.8, 10.4), // right wingtip
        (2.4, 1.8),
    ];
    // Close smoothly back through right nose shoulder
    let mut jet_pts = Vec::with_capacity(18);
    for &(lx, ly) in &local_jet_full {
        jet_pts.push(rot_pt(px0, py0, lx, ly, cos_a, sin_a));
    }
    jet_pts.push(rot_pt(px0, py0, 7.8, 1.6, cos_a, sin_a));

    paint_polygon_fill(window, &jet_pts, hex_hsla(TEXT_PRIMARY, 0.98));
}

/// 6) Rocket: Angled high-energy rocket + 2-layer flickering coral/gold exhaust flame + star streaks.
fn paint_anim_rocket(window: &mut Window, cx: f32, cy: f32, phase: f32) {
    let jx = (phase * 5.2).sin() * 0.42;
    let jy = (phase * 6.8).cos() * 0.42;
    let angle = -PI * 0.25;
    let (sin_a, cos_a) = angle.sin_cos();

    let rx = cx + 1.6 + jx;
    let ry = cy - 1.6 + jy;

    // 3 fast streaking star dashes shooting past the hull
    let dir_x = -cos_a;
    let dir_y = -sin_a;
    let perp_x = -dir_y;
    let perp_y = dir_x;
    for (i, &(lat, len)) in [(-9.0_f32, 4.6_f32), (9.0_f32, 4.2_f32), (-5.5_f32, 3.2_f32)]
        .iter()
        .enumerate()
    {
        let u = (phase * 0.72 + i as f32 * 0.33).rem_euclid(1.0);
        let fade = (u * PI).sin();
        let travel = -7.0 + u * 18.0;
        let sx = cx + perp_x * lat + dir_x * travel;
        let sy = cy + perp_y * lat + dir_y * travel;
        paint_polyline(
            window,
            &[pt(sx, sy), pt(sx + dir_x * len, sy + dir_y * len)],
            1.2,
            hex_hsla(0xFFE6B8, 0.72 * fade),
            false,
        );
    }

    // 2-layer flickering exhaust flame shooting from local (-6.2, 0) backward (-X)
    let flicker = (phase * 6.2).sin() * 2.2 + (phase * 11.4).cos() * 1.1;
    let sway = (phase * 8.5).sin() * 0.75;
    let flame_len = (7.2 + flicker).clamp(4.6, 10.5);

    let outer_flame = [
        rot_pt(rx, ry, -5.4, -2.5, cos_a, sin_a),
        rot_pt(rx, ry, -5.4 - flame_len * 0.55, -2.8 + sway * 0.3, cos_a, sin_a),
        rot_pt(rx, ry, -5.4 - flame_len, sway, cos_a, sin_a),
        rot_pt(rx, ry, -5.4 - flame_len * 0.55, 2.8 + sway * 0.3, cos_a, sin_a),
        rot_pt(rx, ry, -5.4, 2.5, cos_a, sin_a),
    ];
    paint_polygon_fill(window, &outer_flame, hex_hsla(0xFF7E55, 0.94));

    let inner_len = flame_len * 0.58;
    let inner_flame = [
        rot_pt(rx, ry, -5.4, -1.45, cos_a, sin_a),
        rot_pt(rx, ry, -5.4 - inner_len, sway * 0.5, cos_a, sin_a),
        rot_pt(rx, ry, -5.4, 1.45, cos_a, sin_a),
    ];
    paint_polygon_fill(window, &inner_flame, hex_hsla(0xFFF3C8, 0.98));

    // Swept side fins in vibrant coral-orange accent
    let left_fin = [
        rot_pt(rx, ry, -1.6, -3.2, cos_a, sin_a),
        rot_pt(rx, ry, -6.2, -6.4, cos_a, sin_a),
        rot_pt(rx, ry, -7.0, -5.0, cos_a, sin_a),
        rot_pt(rx, ry, -5.4, -2.6, cos_a, sin_a),
    ];
    let right_fin = [
        rot_pt(rx, ry, -1.6, 3.2, cos_a, sin_a),
        rot_pt(rx, ry, -6.2, 6.4, cos_a, sin_a),
        rot_pt(rx, ry, -7.0, 5.0, cos_a, sin_a),
        rot_pt(rx, ry, -5.4, 2.6, cos_a, sin_a),
    ];
    paint_polygon_fill(window, &left_fin, hex_hsla(0xFF7E55, 0.95));
    paint_polygon_fill(window, &right_fin, hex_hsla(0xFF7E55, 0.95));

    // Sleek crisp white rocket fuselage
    let hull = [
        rot_pt(rx, ry, 10.2, 0.0, cos_a, sin_a),
        rot_pt(rx, ry, 6.6, -2.6, cos_a, sin_a),
        rot_pt(rx, ry, 1.4, -3.6, cos_a, sin_a),
        rot_pt(rx, ry, -5.4, -3.0, cos_a, sin_a),
        rot_pt(rx, ry, -6.0, 0.0, cos_a, sin_a),
        rot_pt(rx, ry, -5.4, 3.0, cos_a, sin_a),
        rot_pt(rx, ry, 1.4, 3.6, cos_a, sin_a),
        rot_pt(rx, ry, 6.6, 2.6, cos_a, sin_a),
    ];
    paint_polygon_fill(window, &hull, hex_hsla(0xF8FAFC, 0.98));

    // Porthole window with luminous inner core
    let win_c = rot_pt(rx, ry, 2.4, 0.0, cos_a, sin_a);
    paint_circle_fill(window, f32::from(win_c.x), f32::from(win_c.y), 2.1, hex_hsla(0x181A22, 1.0));
    paint_circle_fill(window, f32::from(win_c.x), f32::from(win_c.y), 1.15, hex_hsla(0x75B5FF, 0.92));
}

pub fn render_orb<FHover, FDown, FMove, FUp, FRight>(
    params: OrbRenderParams<'_>,
    on_hover: FHover,
    on_mouse_down: FDown,
    on_mouse_move: FMove,
    on_mouse_up: FUp,
    on_right_click: FRight,
) -> impl IntoElement
where
    FHover: Fn(bool, &mut Window, &mut gpui::App) + 'static,
    FDown: Fn(&mut Window, &mut gpui::App) + 'static,
    FMove: Fn(&MouseMoveEvent, &mut Window, &mut gpui::App) + 'static,
    FUp: Fn(&MouseUpEvent, &mut Window, &mut gpui::App) + 'static,
    FRight: Fn(&mut Window, &mut gpui::App) + 'static,
{
    let tier = params.rate.speed_tier;
    let is_active = tier != SpeedTier::Idle;
    let ring_hex = speed_tier_ring_hex(tier, params.rate.active_provider_color);
    let sweep_ratio = if is_active {
        params.rate.overall_progress.clamp(0.14, 1.0)
    } else {
        0.0
    };

    let anim_phase = params.anim_phase;
    let hovered = params.hovered;
    let pulse = if is_active {
        0.5 + 0.5 * (anim_phase * 0.65).sin()
    } else {
        0.0
    };
    let glow_alpha = if is_active {
        0.14 + 0.08 * pulse
    } else if hovered {
        0.10
    } else {
        0.0
    };

    let rate_text = format_rate_compact(params.rate.tokens_per_min);
    let model_text = params
        .rate
        .active_model_name
        .clone()
        .unwrap_or_else(|| tier.label_zh().to_string());

    let show_tooltip = hovered && !params.dragging;

    div()
        .relative()
        .w(px(ORB_HOST_W))
        .h(px(ORB_HOST_H))
        // Compact dark hover tooltip pill floating cleanly above the circular badge
        .when(show_tooltip, |root| {
            root.child(
                div()
                    .absolute()
                    .top(px(10.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .max_w(px(ORB_HOST_W - 16.0))
                            .h(px(30.0))
                            .px(px(11.0))
                            .rounded_full()
                            .bg(rgba(0x16171bf2))
                            .border_1()
                            .border_color(rgba(0xffffff20))
                            .shadow(vec![BoxShadow {
                                color: rgba(0x0000005e).into(),
                                offset: point(px(0.0), px(4.0)),
                                blur_radius: px(12.0),
                                spread_radius: px(0.0),
                                inset: false,
                            }])
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .w(px(6.5))
                                    .h(px(6.5))
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(hex_rgb(ring_hex)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(hex_rgb(TEXT_PRIMARY))
                                    .whitespace_nowrap()
                                    .child(rate_text),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(hex_rgb(TEXT_MUTED))
                                    .child("·"),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(11.0))
                                    .text_color(hex_hsla(TEXT_PRIMARY, 0.80))
                                    .child(model_text),
                            ),
                    ),
            )
        })
        // Circular floating dark-glass orb badge
        .child(
            div()
                .id("floating-orb")
                .absolute()
                .left(px(ORB_LEFT))
                .top(px(ORB_TOP))
                .w(px(ORB_DIAMETER))
                .h(px(ORB_DIAMETER))
                .rounded_full()
                .cursor_pointer()
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(hex_hsla(ORB_INNER_BG, 0.98), 0.0),
                    linear_color_stop(hex_hsla(ORB_BG, 0.98), 1.0),
                ))
                .border_1()
                .border_color(if hovered {
                    hex_hsla(ring_hex, 0.62)
                } else {
                    rgba(0xffffff20).into()
                })
                .shadow(vec![
                    BoxShadow {
                        color: rgba(0x00000024).into(),
                        offset: point(px(0.0), px(2.0)),
                        blur_radius: px(5.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                    BoxShadow {
                        color: rgba(0x00000018).into(),
                        offset: point(px(0.0), px(6.0)),
                        blur_radius: px(14.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                    BoxShadow {
                        color: hex_hsla(ring_hex, glow_alpha),
                        offset: point(px(0.0), px(0.0)),
                        blur_radius: px(8.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                ])
                .flex()
                .items_center()
                .justify_center()
                .on_hover(move |h: &bool, window, cx| {
                    on_hover(*h, window, cx);
                })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    on_mouse_down(window, cx);
                })
                .on_mouse_move(move |ev, window, cx| {
                    on_mouse_move(ev, window, cx);
                })
                .on_mouse_up(MouseButton::Left, move |ev, window, cx| {
                    on_mouse_up(ev, window, cx);
                })
                .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                    on_right_click(window, cx);
                })
                // Single unified GPU canvas: outer circular speed progress ring + animated center vector icon
                .child(
                    canvas(
                        |_, _, _| (),
                        move |b: Bounds<Pixels>, _, window: &mut Window, _| {
                            let cx = f32::from(b.origin.x) + f32::from(b.size.width) * 0.5;
                            let cy = f32::from(b.origin.y) + f32::from(b.size.height) * 0.5;
                            let radius = f32::from(b.size.width) * 0.5 - 4.2;

                            // 1) Subtle full outer track ring
                            if let Some(track) = build_circle_arc_stroke(
                                cx,
                                cy,
                                radius,
                                -FRAC_PI_2,
                                TAU - 0.01,
                                2.8,
                            ) {
                                window.paint_path(track, hex_hsla(ORB_RING_TRACK, 0.72));
                            }

                            // 2) Active speed progress sweep arc
                            if is_active {
                                let sweep = sweep_ratio * TAU;
                                if let Some(glow) = build_circle_arc_stroke(
                                    cx,
                                    cy,
                                    radius,
                                    -FRAC_PI_2,
                                    sweep,
                                    5.4,
                                ) {
                                    window.paint_path(
                                        glow,
                                        hex_hsla(ring_hex, 0.22 + 0.14 * pulse),
                                    );
                                }
                                if let Some(arc) = build_circle_arc_stroke(
                                    cx,
                                    cy,
                                    radius,
                                    -FRAC_PI_2,
                                    sweep,
                                    3.1,
                                ) {
                                    window.paint_path(arc, hex_hsla(ring_hex, 0.96));
                                }
                            } else if let Some(idle_arc) = build_circle_arc_stroke(
                                cx,
                                cy,
                                radius,
                                -FRAC_PI_2 - 0.35 + (anim_phase * 0.4).sin() * 0.12,
                                0.70,
                                2.4,
                            ) {
                                window.paint_path(idle_arc, hex_hsla(0x6D7280, 0.45));
                            }

                            // 3) Procedural animated center vector icon for all 6 SpeedTiers
                            match tier {
                                SpeedTier::Idle => paint_anim_idle(window, cx, cy, anim_phase, hovered),
                                SpeedTier::Snail => paint_anim_walk(window, cx, cy, anim_phase, ring_hex),
                                SpeedTier::Bike => paint_anim_bike(window, cx, cy, anim_phase, ring_hex),
                                SpeedTier::Car => paint_anim_car(window, cx, cy, anim_phase, ring_hex),
                                SpeedTier::Plane => paint_anim_plane(window, cx, cy, anim_phase, ring_hex),
                                SpeedTier::Rocket => paint_anim_rocket(window, cx, cy, anim_phase),
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
        )
}
