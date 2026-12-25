//! Colors that the guest graphics calls give no theme role for, as
//! `0xRRGGBB`. All come from the Material palette of Core. One value serves the
//! light and the dark theme, so each one keeps a contrast of at least 3:1
//! (WCAG, graphics and large text) with both backgrounds.

/// Series of a chart, in order: blue 600, brown 400 and purple 400. No series has
/// the color of a threshold level.
pub const SERIES: [u32; 3] = [0x1E88E5, 0x8D6E63, 0xAB47BC];
/// Green 700.
pub const SUCCESS: u32 = 0x388E3C;
/// Orange 800.
pub const WARNING: u32 = 0xEF6C00;
/// Red 600.
pub const ERROR: u32 = 0xE53935;

#[cfg(test)]
mod tests {
    use super::*;

    /// Relative luminance of WCAG 2.
    fn luminance(color: u32) -> f64 {
        [(16, 0.2126), (8, 0.7152), (0, 0.0722)]
            .into_iter()
            .map(|(shift, weight)| {
                let value = f64::from((color >> shift) & 0xFF) / 255.0;
                weight
                    * if value <= 0.04045 {
                        value / 12.92
                    } else {
                        ((value + 0.055) / 1.055).powf(2.4)
                    }
            })
            .sum()
    }

    #[test]
    fn colors_show_on_the_light_and_the_dark_theme() {
        // Background and card of the zinc theme: light, then dark.
        let backgrounds = [0xFFFFFF, 0x09090B, 0x18181B];
        for color in SERIES.into_iter().chain([SUCCESS, WARNING, ERROR]) {
            for background in backgrounds {
                let [a, b] = [luminance(color), luminance(background)];
                let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(
                    contrast >= 3.0,
                    "#{color:06X} on #{background:06X}: {contrast:.2}"
                );
            }
        }
    }
}
