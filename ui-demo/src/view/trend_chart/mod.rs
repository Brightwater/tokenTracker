mod axis;
mod palette;
mod raster;

pub use axis::{nice_ceiling, nice_percent_ceiling, percent_y_ticks, point_coords, y_axis_ticks};
pub use palette::chat_series_rgb;

use axis::{PLOT_BOTTOM, PLOT_TOP};

use palette::{palette_for, palette_from_rgb, palette_secondary};
use raster::{SSAA, downsample_to_image, draw_series};
use slint::Image;
use tiny_skia::Pixmap;

/// One colored series in a multi-chat line chart.
pub struct MultiLineSeries {
    pub coords: Vec<(f32, f32)>,
    pub rgb: (u8, u8, u8),
    pub highlighted: bool,
}

/// Supersampled canvas and scaled layout metrics shared by all chart rasterizers.
struct ChartCanvas {
    pixmap: Pixmap,
    target_w: u32,
    target_h: u32,
    w: f32,
    h: f32,
    top_y: f32,
    baseline_y: f32,
    px: f32,
}

impl ChartCanvas {
    /// Allocates a 2x supersampled pixmap clamped to safe chart dimensions.
    fn new(phys_w: u32, phys_h: u32, dpr: f32) -> Option<Self> {
        let target_w = phys_w.clamp(120, 2400);
        let target_h = phys_h.clamp(80, 1000);
        let ss_w = target_w * SSAA;
        let ss_h = target_h * SSAA;
        let pixmap = Pixmap::new(ss_w, ss_h)?;
        let w = ss_w as f32;
        let h = ss_h as f32;
        Some(Self {
            pixmap,
            target_w,
            target_h,
            w,
            h,
            top_y: PLOT_TOP * h,
            baseline_y: PLOT_BOTTOM * h,
            px: dpr.clamp(1.0, 3.0) * SSAA as f32,
        })
    }

    /// Maps normalized `[0.0, 1.0]` coordinates into supersampled canvas pixel coordinates.
    fn scale_points(&self, coords: &[(f32, f32)]) -> Vec<(f32, f32)> {
        coords
            .iter()
            .map(|&(nx, ny)| (nx * self.w, ny * self.h))
            .collect()
    }

    /// Downsamples the supersampled canvas into a 1:1 Slint `Image`.
    fn into_image(self) -> Image {
        downsample_to_image(&self.pixmap, self.target_w, self.target_h)
    }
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
    let Some(mut canvas) = ChartCanvas::new(phys_w, phys_h, dpr) else {
        return Image::default();
    };
    if !coords.is_empty() {
        let palette = palette_for(theme_mode, is_usd);
        let pts = canvas.scale_points(coords);
        draw_series(
            &mut canvas.pixmap,
            &pts,
            &palette,
            canvas.top_y,
            canvas.baseline_y,
            canvas.px,
            true,
        );
    }
    canvas.into_image()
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
    let Some(mut canvas) = ChartCanvas::new(phys_w, phys_h, dpr) else {
        return Image::default();
    };

    if !secondary_coords.is_empty() {
        let secondary_palette = palette_secondary(theme_mode);
        let pts = canvas.scale_points(secondary_coords);
        draw_series(
            &mut canvas.pixmap,
            &pts,
            &secondary_palette,
            canvas.top_y,
            canvas.baseline_y,
            canvas.px,
            false,
        );
    }

    if !primary_coords.is_empty() {
        let primary_palette = palette_for(theme_mode, true);
        let pts = canvas.scale_points(primary_coords);
        draw_series(
            &mut canvas.pixmap,
            &pts,
            &primary_palette,
            canvas.top_y,
            canvas.baseline_y,
            canvas.px,
            true,
        );
    }

    canvas.into_image()
}

/// Rasterizes multiple colored chat burn curves onto one 2x supersampled image, drawing any highlighted chat on top.
pub fn render_multi_line_image(
    series: &[MultiLineSeries],
    theme_mode: i32,
    phys_w: u32,
    phys_h: u32,
    dpr: f32,
) -> Image {
    let Some(mut canvas) = ChartCanvas::new(phys_w, phys_h, dpr) else {
        return Image::default();
    };
    let any_highlighted = series.iter().any(|s| s.highlighted);

    for item in series.iter().filter(|s| !s.highlighted) {
        if item.coords.is_empty() {
            continue;
        }
        let alpha = if any_highlighted { 145 } else { 235 };
        let palette = palette_from_rgb(theme_mode, item.rgb, alpha);
        let pts = canvas.scale_points(&item.coords);
        draw_series(
            &mut canvas.pixmap,
            &pts,
            &palette,
            canvas.top_y,
            canvas.baseline_y,
            canvas.px,
            false,
        );
    }

    for item in series.iter().filter(|s| s.highlighted) {
        if item.coords.is_empty() {
            continue;
        }
        let palette = palette_from_rgb(theme_mode, item.rgb, 255);
        let pts = canvas.scale_points(&item.coords);
        draw_series(
            &mut canvas.pixmap,
            &pts,
            &palette,
            canvas.top_y,
            canvas.baseline_y,
            canvas.px,
            true,
        );
    }

    canvas.into_image()
}
