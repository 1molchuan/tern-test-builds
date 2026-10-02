//! JavaScript number semantics for strings and values that must match a page
//! digit for digit: `Number.prototype.toFixed`, `String(x)`, `Math.round` and
//! the page's `clamp`.
//!
//! # Example
//! ```
//! use stencil_kit::js::{fixed, js_num, js_round};
//!
//! assert_eq!(fixed(0.125, 2), "0.13"); // JS rounds exact ties away from zero
//! assert_eq!(fixed(-0.0, 1), "0.0");
//! assert_eq!(js_num(-0.0), "0");
//! assert_eq!(js_round(-2.5), -2.0);
//! ```

/// The page's `clamp(v, a, b)`: `a` wins when the range is empty.
pub const fn clamp(v: f64, a: f64, b: f64) -> f64 {
	if v < a {
		a
	} else if v > b {
		b
	} else {
		v
	}
}

/// `Number.prototype.toFixed` for non-negative `x`: exact ties round away
/// from zero like JS (Rust rounds them to even). Chrome text formatting
/// (status bar, transcript timers) uses it.
pub fn to_fixed(x: f64, digits: usize) -> String {
	let exact = format!("{x:.60}");
	let tie = exact.split_once('.').is_some_and(|(_, f)| {
		f.get(digits..)
			.is_some_and(|r| r.starts_with('5') && r[1..].bytes().all(|b| b == b'0'))
	});
	if !tie {
		return format!("{x:.digits$}");
	}
	#[expect(clippy::cast_possible_truncation, clippy::cast_possible_wrap, reason = "digits ≤ 20")]
	let step = 10f64.powi(-(digits as i32));
	format!("{:.digits$}", x + step / 2.0)
}

/// `Number.prototype.toFixed` for any sign: `-0` prints unsigned, exact
/// ties round away from zero.
///
/// Every transform/opacity string the ring writes goes through it so the
/// strings match the page's digit for digit.
pub fn fixed(x: f64, digits: usize) -> String {
	let a = x.abs();
	// An exact tie needs `a = m / 2^(digits + 1)`; everything else formats
	// the same under Rust's rounding, without the exact-decimal check.
	#[expect(clippy::cast_possible_truncation, clippy::cast_possible_wrap, reason = "digits ≤ 20")]
	let scale = 2f64.powi(digits as i32 + 1);
	let s = if (a * scale).fract() == 0.0 {
		to_fixed(a, digits)
	} else {
		format!("{a:.digits$}")
	};
	if x < 0.0 { format!("-{s}") } else { s }
}

/// JS `toFixed` as a number, for typed style values ported from pages that
/// formatted them with it: ties round away from zero.
pub fn round_to(x: f64, digits: usize) -> f64 {
	#[expect(clippy::cast_possible_truncation, clippy::cast_possible_wrap, reason = "digits ≤ 20")]
	let s = 10f64.powi(digits as i32);
	(x * s).round() / s
}

/// JavaScript's `String(x)` for a finite number: `-0` prints as `0`.
pub fn js_num(x: f64) -> String {
	if x == 0.0 {
		"0".to_owned()
	} else {
		format!("{x}")
	}
}

/// JavaScript's `Math.round`: ties round toward `+∞`.
pub fn js_round(x: f64) -> f64 {
	(x + 0.5).floor()
}
