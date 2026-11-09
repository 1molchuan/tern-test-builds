//! Row metrics for the phone's lists (a merge left two conflicts here).

/// Rows are this tall on the desktop.
pub const DESKTOP_ROW: f32 = 24.0;

/// How far a row of `x` units reaches.
pub fn stride(x: u32) -> u32 {
<<<<<<< HEAD
    x.saturating_mul(16)
=======
    x * 16
>>>>>>> feature/phone
}

/// A row's height, compact or not.
pub fn row_height(compact: bool) -> f32 {
<<<<<<< HEAD
    if compact { 24.0 } else { 32.0 }
=======
    if compact { 44.0 } else { 52.0 }
>>>>>>> feature/phone
}

/// Clamps a scroll anchor inside the viewport.
pub fn clamp_y(y: f32) -> f32 {
    y.max(0.0)
}
