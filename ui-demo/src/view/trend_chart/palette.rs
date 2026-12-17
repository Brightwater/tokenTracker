use tiny_skia::Color;

/// Theme-matched colors used when rasterizing the area and line chart.
pub(super) struct ChartPalette {
    pub(super) line: Color,
    pub(super) glow: Color,
    pub(super) fill_top: Color,
    pub(super) fill_bottom: Color,
    pub(super) ring_bg: Color,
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

/// Selects chart stroke, glow, gradient, and marker-ring colors matching `Theme.mode`.
pub(super) fn palette_for(theme_mode: i32, is_usd: bool) -> ChartPalette {
    let (r, g, b) = match (theme_mode, is_usd) {
        (0, true) => (43, 110, 83),    // Light USD: #2b6e53
        (0, false) => (58, 122, 106),  // Light Tokens: #3a7a6a
        (1, true) => (88, 184, 143),   // Dark USD: #58b88f
        (1, false) => (104, 184, 157), // Dark Tokens: #68b89d
        (_, true) => (94, 196, 152),   // OLED USD: #5ec498
        (_, false) => (112, 196, 168), // OLED Tokens: #70c4a8
    };
    let (br, bg, bb) = ring_background_rgb(theme_mode);

    ChartPalette {
        line: Color::from_rgba8(r, g, b, 255),
        glow: Color::from_rgba8(r, g, b, if theme_mode == 0 { 32 } else { 44 }),
        fill_top: Color::from_rgba8(r, g, b, if theme_mode == 0 { 64 } else { 82 }),
        fill_bottom: Color::from_rgba8(r, g, b, 0),
        ring_bg: Color::from_rgba8(br, bg, bb, 255),
    }
}

/// Selects contrasting warm amber colors for the secondary line in dual-line quota charts.
pub(super) fn palette_secondary(theme_mode: i32) -> ChartPalette {
    let (r, g, b) = match theme_mode {
        0 => (184, 107, 26), // Light: Theme.warn #b86b1a
        1 => (217, 155, 82), // Dark: Theme.warn #d99b52
        _ => (224, 163, 88), // OLED: Theme.warn #e0a358
    };
    let (br, bg, bb) = ring_background_rgb(theme_mode);

    ChartPalette {
        line: Color::from_rgba8(r, g, b, 255),
        glow: Color::from_rgba8(r, g, b, if theme_mode == 0 { 28 } else { 38 }),
        fill_top: Color::from_rgba8(r, g, b, 0),
        fill_bottom: Color::from_rgba8(r, g, b, 0),
        ring_bg: Color::from_rgba8(br, bg, bb, 255),
    }
}

/// Builds a `ChartPalette` from an arbitrary RGB color and line alpha matching `Theme.mode`.
pub(super) fn palette_from_rgb(
    theme_mode: i32,
    (r, g, b): (u8, u8, u8),
    line_alpha: u8,
) -> ChartPalette {
    let (br, bg, bb) = ring_background_rgb(theme_mode);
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

/// Returns the card surface RGB used as the cutout ring behind data-point markers.
fn ring_background_rgb(theme_mode: i32) -> (u8, u8, u8) {
    match theme_mode {
        0 => (255, 255, 255),
        1 => (32, 44, 39),
        _ => (0, 0, 0),
    }
}
