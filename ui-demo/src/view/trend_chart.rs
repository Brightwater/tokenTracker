use super::{compact, format_usd_exact};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder,
    Pixmap, Point, SpreadMode, Stroke, Transform,
};

/// Horizontal margin inside the chart canvas so edge points and stroke caps never clip.
pub const PLOT_PAD_X: f32 = 0.04;
/// Top margin inside the chart canvas leaving room for point value labels above peaks.
pub const PLOT_TOP: f32 = 0.14;
/// Bottom baseline inside the chart canvas.
pub const PLOT_BOTTOM: f32 = 0.94;

/// Supersampling factor used to render smooth anti-aliased curves before downsampling 1:1.
const SSAA: u32 = 2;

/// Theme-matched colors used when rasterizing the area and line chart.
struct ChartPalette {
    line: Color,
    glow: Color,
    fill_top: Color,
    fill_bottom: Color,
    ring_bg: Color,
}

/// Computes a clean upper Y-axis bound divisible by 3 so all four axis ticks are round numbers.
pub fn nice_ceiling(raw_max: f64, is_usd: bool) -> f64 {
    let min_floor = if is_usd { 0.3 } else { 3.0 };
    let target = raw_max.max(min_floor);
    let exponent = target.log10().floor();
    let base = 10_f64.powf(exponent);
    let normalized = target / base;

    let nice_mult = [1.5, 3.0, 4.5, 6.0, 9.0, 12.0, 15.0]
        .into_iter()
        .find(|&candidate| candidate >= normalized - 1e-9)
        .unwrap_or(15.0);

    nice_mult * base
}

/// Computes a clean percentage Y-axis ceiling divisible by 3 (or 100.0 for full-scale).
pub fn nice_percent_ceiling(raw_max: f64) -> f64 {
    if raw_max <= 0.0 {
        return 15.0;
    }
    let candidates = [
        1.5, 3.0, 6.0, 9.0, 15.0, 30.0, 45.0, 60.0, 75.0, 90.0, 100.0, 150.0, 300.0, 600.0,
    ];
    candidates
        .into_iter()
        .find(|&c| c >= raw_max - 1e-9)
        .unwrap_or_else(|| nice_ceiling(raw_max, false))
}

/// Formats the four percentage Y-axis tick labels from top (`max`) to bottom (`0%`).
pub fn percent_y_ticks(y_max: f64) -> [String; 4] {
    let steps = [y_max, y_max * (2.0 / 3.0), y_max / 3.0, 0.0];
    steps.map(|val| {
        if val <= 1e-9 {
            "0%".into()
        } else if y_max < 6.0 {
            format!("{val:.1}%")
        } else {
            format!("{:.0}%", val.round())
        }
    })
}

/// Formats the four Y-axis tick labels from top (`max`) to bottom (`0`).
pub fn y_axis_ticks(y_max: f64, is_usd: bool) -> [String; 4] {
    let steps = [y_max, y_max * (2.0 / 3.0), y_max / 3.0, 0.0];
    steps.map(|val| format_tick(val, y_max, is_usd))
}

/// Converts a point index and value into normalized `[0.0, 1.0]` canvas coordinates.
pub fn point_coords(index: usize, count: usize, value: f64, y_max: f64) -> (f32, f32) {
    let x = if count <= 1 {
        0.5
    } else {
        PLOT_PAD_X + (index as f32 / (count - 1) as f32) * (1.0 - 2.0 * PLOT_PAD_X)
    };
    let ratio = if y_max > 0.0 {
        (value / y_max).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let y = PLOT_BOTTOM - ratio * (PLOT_BOTTOM - PLOT_TOP);
    (x, y)
}

/// Rasterizes the chart at 2x supersampled resolution and downsamples to exact physical pixels.
pub fn render_trend_image(
    coords: &[(f32, f32)],
    theme_mode: i32,
    is_usd: bool,
    phys_w: u32,
    phys_h: u32,
    dpr: f32,
) -> Image {
    let target_w = phys_w.clamp(120, 2400);
    let target_h = phys_h.clamp(80, 1000);
    let ss_w = target_w * SSAA;
    let ss_h = target_h * SSAA;

    let Some(mut pixmap) = Pixmap::new(ss_w, ss_h) else {
        return Image::default();
    };
    let palette = palette_for(theme_mode, is_usd);
    let w = ss_w as f32;
    let h = ss_h as f32;
    let px = dpr.clamp(1.0, 3.0) * SSAA as f32;

    if !coords.is_empty() {
        let pts: Vec<(f32, f32)> = coords.iter().map(|&(nx, ny)| (nx * w, ny * h)).collect();
        draw_series(
            &mut pixmap,
            &pts,
            &palette,
            PLOT_TOP * h,
            PLOT_BOTTOM * h,
            px,
            true,
        );
    }

    downsample_to_image(&pixmap, target_w, target_h)
}

/// Rasterizes up to two overlaid smooth line series (e.g. 5h + Weekly quota) at 2x supersampling.
pub fn render_dual_line_image(
    primary_coords: &[(f32, f32)],
    secondary_coords: &[(f32, f32)],
    theme_mode: i32,
    phys_w: u32,
    phys_h: u32,
    dpr: f32,
) -> Image {
    let target_w = phys_w.clamp(120, 2400);
    let target_h = phys_h.clamp(80, 1000);
    let ss_w = target_w * SSAA;
    let ss_h = target_h * SSAA;

    let Some(mut pixmap) = Pixmap::new(ss_w, ss_h) else {
        return Image::default();
    };
    let w = ss_w as f32;
    let h = ss_h as f32;
    let top_y = PLOT_TOP * h;
    let baseline_y = PLOT_BOTTOM * h;
    let px = dpr.clamp(1.0, 3.0) * SSAA as f32;

    if !secondary_coords.is_empty() {
        let secondary_palette = palette_secondary(theme_mode);
        let pts: Vec<(f32, f32)> = secondary_coords
            .iter()
            .map(|&(nx, ny)| (nx * w, ny * h))
            .collect();
        draw_series(
            &mut pixmap,
            &pts,
            &secondary_palette,
            top_y,
            baseline_y,
            px,
            false,
        );
    }

    if !primary_coords.is_empty() {
        let primary_palette = palette_for(theme_mode, true);
        let pts: Vec<(f32, f32)> = primary_coords
            .iter()
            .map(|&(nx, ny)| (nx * w, ny * h))
            .collect();
        draw_series(
            &mut pixmap,
            &pts,
            &primary_palette,
            top_y,
            baseline_y,
            px,
            true,
        );
    }

    downsample_to_image(&pixmap, target_w, target_h)
}

/// One colored series in a multi-chat line chart.
pub struct MultiLineSeries {
    pub coords: Vec<(f32, f32)>,
    pub rgb: (u8, u8, u8),
    pub highlighted: bool,
}

/// Returns a theme-matched RGB color for a chat series slot (no blue, cohesive warm sage/earth palette).
pub fn chat_series_rgb(theme_mode: i32, slot: usize) -> (u8, u8, u8) {
    const LIGHT: [(u8, u8, u8); 6] = [
        (58, 122, 106), // sage-mint
        (194, 120, 3),  // warm amber
        (194, 89, 63),  // terracotta
        (107, 127, 54), // olive-moss
        (142, 74, 103), // muted plum
        (156, 107, 48), // warm ochre
    ];
    const DARK: [(u8, u8, u8); 6] = [
        (104, 184, 157), // sage-mint
        (245, 158, 11),  // warm amber
        (224, 122, 95),  // terracotta
        (163, 184, 108), // olive-moss
        (201, 123, 155), // muted rose
        (212, 163, 89),  // warm sand
    ];
    let table = if theme_mode == 0 { &LIGHT } else { &DARK };
    table[slot % table.len()]
}

/// Rasterizes multiple colored chat burn curves onto one 2x supersampled image, drawing any highlighted chat on top.
pub fn render_multi_line_image(
    series: &[MultiLineSeries],
    theme_mode: i32,
    phys_w: u32,
    phys_h: u32,
    dpr: f32,
) -> Image {
    let target_w = phys_w.clamp(120, 2400);
    let target_h = phys_h.clamp(80, 1000);
    let ss_w = target_w * SSAA;
    let ss_h = target_h * SSAA;

    let Some(mut pixmap) = Pixmap::new(ss_w, ss_h) else {
        return Image::default();
    };
    let w = ss_w as f32;
    let h = ss_h as f32;
    let top_y = PLOT_TOP * h;
    let baseline_y = PLOT_BOTTOM * h;
    let px = dpr.clamp(1.0, 3.0) * SSAA as f32;
    let any_highlighted = series.iter().any(|s| s.highlighted);

    for item in series.iter().filter(|s| !s.highlighted) {
        if item.coords.is_empty() {
            continue;
        }
        let alpha = if any_highlighted { 145 } else { 235 };
        let palette = palette_from_rgb(theme_mode, item.rgb, alpha);
        let pts: Vec<(f32, f32)> = item
            .coords
            .iter()
            .map(|&(nx, ny)| (nx * w, ny * h))
            .collect();
        draw_series(&mut pixmap, &pts, &palette, top_y, baseline_y, px, false);
    }

    for item in series.iter().filter(|s| s.highlighted) {
        if item.coords.is_empty() {
            continue;
        }
        let palette = palette_from_rgb(theme_mode, item.rgb, 255);
        let pts: Vec<(f32, f32)> = item
            .coords
            .iter()
            .map(|&(nx, ny)| (nx * w, ny * h))
            .collect();
        draw_series(&mut pixmap, &pts, &palette, top_y, baseline_y, px, true);
    }

    downsample_to_image(&pixmap, target_w, target_h)
}

/// Builds a `ChartPalette` from an arbitrary RGB color and line alpha matching `Theme.mode`.
fn palette_from_rgb(theme_mode: i32, (r, g, b): (u8, u8, u8), line_alpha: u8) -> ChartPalette {
    let (br, bg, bb) = match theme_mode {
        0 => (255, 255, 255),
        1 => (32, 44, 39),
        _ => (0, 0, 0),
    };
    let glow_alpha = if line_alpha < 200 {
        16
    } else if theme_mode == 0 {
        32
    } else {
        44
    };
    ChartPalette {
        line: Color::from_rgba8(r, g, b, line_alpha),
        glow: Color::from_rgba8(r, g, b, glow_alpha),
        fill_top: Color::from_rgba8(r, g, b, if theme_mode == 0 { 52 } else { 68 }),
        fill_bottom: Color::from_rgba8(r, g, b, 0),
        ring_bg: Color::from_rgba8(br, bg, bb, 255),
    }
}

/// Renders one spline curve, optional gradient fill, outer halo, and markers onto the pixmap.
fn draw_series(
    pixmap: &mut Pixmap,
    pts: &[(f32, f32)],
    palette: &ChartPalette,
    top_y: f32,
    baseline_y: f32,
    px: f32,
    with_fill: bool,
) {
    if pts.len() >= 2 {
        let tangents = smooth_monotone_tangents(pts);
        if with_fill && let Some(area_path) = build_area_path(pts, &tangents, top_y, baseline_y) {
            fill_area(pixmap, &area_path, top_y, baseline_y, palette);
        }
        if let Some(line_path) = build_curve_path(pts, &tangents, top_y, baseline_y) {
            // Soft outer halo smooths line edges against both light and dark surfaces.
            let mut glow_paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            glow_paint.set_color(palette.glow);
            let glow_stroke = Stroke {
                width: 5.5 * px,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &line_path,
                &glow_paint,
                &glow_stroke,
                Transform::identity(),
                None,
            );

            let mut line_paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            line_paint.set_color(palette.line);
            let line_stroke = Stroke {
                width: 2.3 * px,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &line_path,
                &line_paint,
                &line_stroke,
                Transform::identity(),
                None,
            );
        }
    }

    draw_markers(pixmap, pts, px, palette);
}

/// Formats a single Y-axis tick label cleanly for USD or compact token counts.
fn format_tick(value: f64, y_max: f64, is_usd: bool) -> String {
    if value <= 1e-9 {
        return if is_usd { "$0".into() } else { "0".into() };
    }
    if is_usd {
        if y_max < 3.0 {
            format!("${value:.2}")
        } else if (value - value.round()).abs() < 0.05 {
            format!("${:.0}", value.round())
        } else {
            format_usd_exact(value)
        }
    } else {
        format_token_tick(value)
    }
}

/// Formats a token Y-axis tick without redundant trailing decimals (e.g. `90M`, `1.5M`, `500k`).
fn format_token_tick(value: f64) -> String {
    let (scaled, suffix) = if value >= 1_000_000_000.0 {
        (value / 1_000_000_000.0, "B")
    } else if value >= 1_000_000.0 {
        (value / 1_000_000.0, "M")
    } else if value >= 1_000.0 {
        (value / 1_000.0, "k")
    } else {
        return compact(value.round() as i64);
    };

    if (scaled - scaled.round()).abs() < 0.05 {
        format!("{:.0}{suffix}", scaled.round())
    } else {
        format!("{scaled:.1}{suffix}")
    }
}

/// Selects chart stroke, glow, gradient, and marker-ring colors matching `Theme.mode`.
fn palette_for(theme_mode: i32, is_usd: bool) -> ChartPalette {
    let (r, g, b) = match (theme_mode, is_usd) {
        (0, true) => (43, 110, 83),    // Light USD: #2b6e53
        (0, false) => (58, 122, 106),  // Light Tokens: #3a7a6a
        (1, true) => (88, 184, 143),   // Dark USD: #58b88f
        (1, false) => (104, 184, 157), // Dark Tokens: #68b89d
        (_, true) => (94, 196, 152),   // OLED USD: #5ec498
        (_, false) => (112, 196, 168), // OLED Tokens: #70c4a8
    };
    let (br, bg, bb) = match theme_mode {
        0 => (255, 255, 255),
        1 => (32, 44, 39),
        _ => (0, 0, 0),
    };

    ChartPalette {
        line: Color::from_rgba8(r, g, b, 255),
        glow: Color::from_rgba8(r, g, b, if theme_mode == 0 { 32 } else { 44 }),
        fill_top: Color::from_rgba8(r, g, b, if theme_mode == 0 { 64 } else { 82 }),
        fill_bottom: Color::from_rgba8(r, g, b, 0),
        ring_bg: Color::from_rgba8(br, bg, bb, 255),
    }
}

/// Selects contrasting warm amber colors for the secondary line in dual-line quota charts.
fn palette_secondary(theme_mode: i32) -> ChartPalette {
    let (r, g, b) = match theme_mode {
        0 => (184, 107, 26), // Light: Theme.warn #b86b1a
        1 => (217, 155, 82), // Dark: Theme.warn #d99b52
        _ => (224, 163, 88), // OLED: Theme.warn #e0a358
    };
    let (br, bg, bb) = match theme_mode {
        0 => (255, 255, 255),
        1 => (32, 44, 39),
        _ => (0, 0, 0),
    };

    ChartPalette {
        line: Color::from_rgba8(r, g, b, 255),
        glow: Color::from_rgba8(r, g, b, if theme_mode == 0 { 28 } else { 38 }),
        fill_top: Color::from_rgba8(r, g, b, 0),
        fill_bottom: Color::from_rgba8(r, g, b, 0),
        ring_bg: Color::from_rgba8(br, bg, bb, 255),
    }
}

/// Computes Fritsch-Carlson monotone tangents so the spline stays smooth without overshooting.
fn smooth_monotone_tangents(pts: &[(f32, f32)]) -> Vec<f32> {
    let n = pts.len();
    let mut slopes = Vec::with_capacity(n - 1);
    for i in 0..(n - 1) {
        let dx = (pts[i + 1].0 - pts[i].0).max(1e-4);
        slopes.push((pts[i + 1].1 - pts[i].1) / dx);
    }

    let mut tangents = vec![0.0_f32; n];
    tangents[0] = slopes[0] * 0.65;
    tangents[n - 1] = slopes[n - 2] * 0.65;

    for i in 1..(n - 1) {
        if slopes[i - 1] * slopes[i] <= 0.0 {
            tangents[i] = 0.0;
        } else {
            tangents[i] = 0.5 * (slopes[i - 1] + slopes[i]);
        }
    }

    for i in 0..(n - 1) {
        if slopes[i].abs() < 1e-6 {
            tangents[i] = 0.0;
            tangents[i + 1] = 0.0;
        } else {
            let alpha = tangents[i] / slopes[i];
            let beta = tangents[i + 1] / slopes[i];
            let norm = alpha.hypot(beta);
            if norm > 2.6 {
                let scale = 2.6 / norm;
                tangents[i] = scale * alpha * slopes[i];
                tangents[i + 1] = scale * beta * slopes[i];
            }
        }
    }

    tangents
}

/// Builds the open cubic Bezier path for the stroked trend line.
fn build_curve_path(
    pts: &[(f32, f32)],
    tangents: &[f32],
    top_y: f32,
    baseline_y: f32,
) -> Option<Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].0, pts[0].1);
    append_spline_segments(&mut pb, pts, tangents, top_y, baseline_y);
    pb.finish()
}

/// Builds the closed area path extending from the trend curve down to the chart baseline.
fn build_area_path(
    pts: &[(f32, f32)],
    tangents: &[f32],
    top_y: f32,
    baseline_y: f32,
) -> Option<Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].0, baseline_y);
    pb.line_to(pts[0].0, pts[0].1);
    append_spline_segments(&mut pb, pts, tangents, top_y, baseline_y);
    if let Some(&(last_x, _)) = pts.last() {
        pb.line_to(last_x, baseline_y);
    }
    pb.close();
    pb.finish()
}

/// Appends finely sampled cubic Bezier segments clamped inside `[top_y, baseline_y]`.
/// Sampling avoids tiny-skia's inflection-point offset-curve stroke artifacts on S-curves.
fn append_spline_segments(
    pb: &mut PathBuilder,
    pts: &[(f32, f32)],
    tangents: &[f32],
    top_y: f32,
    baseline_y: f32,
) {
    const STEPS: usize = 24;
    for i in 0..(pts.len() - 1) {
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[i + 1];
        let dx = x1 - x0;
        let handle = dx * 0.42;
        let c1x = x0 + handle;
        let c1y = (y0 + tangents[i] * handle * 0.8).clamp(top_y, baseline_y);
        let c2x = x1 - handle;
        let c2y = (y1 - tangents[i + 1] * handle * 0.8).clamp(top_y, baseline_y);

        for step in 1..=STEPS {
            let t = step as f32 / STEPS as f32;
            let u = 1.0 - t;
            let uu = u * u;
            let tt = t * t;
            let x = uu * u * x0 + 3.0 * uu * t * c1x + 3.0 * u * tt * c2x + tt * t * x1;
            let y = (uu * u * y0 + 3.0 * uu * t * c1y + 3.0 * u * tt * c2y + tt * t * y1)
                .clamp(top_y, baseline_y);
            pb.line_to(x, y);
        }
    }
}

/// Fills the area under the curve with a vertical gradient fading to transparent at the baseline.
fn fill_area(
    pixmap: &mut Pixmap,
    area_path: &Path,
    top_y: f32,
    bottom_y: f32,
    palette: &ChartPalette,
) {
    let Some(shader) = LinearGradient::new(
        Point::from_xy(0.0, top_y),
        Point::from_xy(0.0, bottom_y),
        vec![
            GradientStop::new(0.0, palette.fill_top),
            GradientStop::new(1.0, palette.fill_bottom),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) else {
        return;
    };
    let paint = Paint {
        shader,
        anti_alias: true,
        ..Paint::default()
    };
    pixmap.fill_path(
        area_path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

/// Draws data-point markers along the curve, keeping dense series subtle and sparse series crisp.
fn draw_markers(pixmap: &mut Pixmap, pts: &[(f32, f32)], px: f32, palette: &ChartPalette) {
    let sparse = pts.len() <= 14;
    let outer_r = (if sparse { 4.8 } else { 3.0 }) * px;
    let inner_r = (if sparse { 2.9 } else { 1.8 }) * px;

    let mut ring_paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    ring_paint.set_color(palette.ring_bg);

    let mut dot_paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    dot_paint.set_color(palette.line);

    for &(x, y) in pts {
        if let Some(outer) = PathBuilder::from_circle(x, y, outer_r) {
            pixmap.fill_path(
                &outer,
                &ring_paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        if let Some(inner) = PathBuilder::from_circle(x, y, inner_r) {
            pixmap.fill_path(
                &inner,
                &dot_paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
}

/// Box-downsamples a 2x supersampled premultiplied RGBA pixmap into a 1:1 Slint `Image`.
fn downsample_to_image(pixmap: &Pixmap, target_w: u32, target_h: u32) -> Image {
    let src = pixmap.data();
    let src_w = pixmap.width() as usize;
    let out_w = target_w as usize;
    let out_h = target_h as usize;
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(target_w, target_h);
    let dst = buffer.make_mut_slice();

    for y in 0..out_h {
        let sy = y * 2;
        let row0 = sy * src_w * 4;
        let row1 = (sy + 1) * src_w * 4;
        for x in 0..out_w {
            let sx = x * 8;
            let i00 = row0 + sx;
            let i01 = i00 + 4;
            let i10 = row1 + sx;
            let i11 = i10 + 4;

            let r = (u16::from(src[i00])
                + u16::from(src[i01])
                + u16::from(src[i10])
                + u16::from(src[i11])
                + 2)
                >> 2;
            let g = (u16::from(src[i00 + 1])
                + u16::from(src[i01 + 1])
                + u16::from(src[i10 + 1])
                + u16::from(src[i11 + 1])
                + 2)
                >> 2;
            let b = (u16::from(src[i00 + 2])
                + u16::from(src[i01 + 2])
                + u16::from(src[i10 + 2])
                + u16::from(src[i11 + 2])
                + 2)
                >> 2;
            let a = (u16::from(src[i00 + 3])
                + u16::from(src[i01 + 3])
                + u16::from(src[i10 + 3])
                + u16::from(src[i11 + 3])
                + 2)
                >> 2;

            dst[y * out_w + x] = Rgba8Pixel::new(r as u8, g as u8, b as u8, a as u8);
        }
    }

    Image::from_rgba8_premultiplied(buffer)
}
