//! A second file for the `lens-rg` golden.

/// Widths a sheet's frozen columns keep while it scrolls.
pub fn track_widths(frozen: &[f32], scale: f32) -> Vec<f32> {
	frozen.iter().map(|w| (w * scale).round() / scale).collect()
}
