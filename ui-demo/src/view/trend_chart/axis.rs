use super::super::{compact, format_usd_exact};

/// Horizontal margin inside the chart canvas so edge points and stroke caps never clip.
const PLOT_PAD_X: f32 = 0.04;
/// Top margin inside the chart canvas leaving room for point value labels above peaks.
pub(super) const PLOT_TOP: f32 = 0.14;
/// Bottom baseline inside the chart canvas.
pub(super) const PLOT_BOTTOM: f32 = 0.94;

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
