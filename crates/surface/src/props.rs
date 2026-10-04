//! Typed reads of a node's JSON props (`docs/sdk/src/elements/`).
//!
//! Every read is lenient:
//! a missing or mistyped prop reads as absent, never as an error, because
//! unknown and malformed fields are ignored by the protocol
//! (`docs/sdk/src/protocol/transport.md`).

use serde_json::{Map, Value};
use stencil_ui::css::Length;

use crate::text::Span;

/// A node's props, read by name.
#[derive(Clone, Copy)]
pub struct Props<'a>(pub &'a Map<String, Value>);

impl<'a> Props<'a> {
	/// The raw value of `key`.
	pub fn get(self, key: &str) -> Option<&'a Value> {
		self.0.get(key)
	}

	/// A string prop.
	pub fn str(self, key: &str) -> Option<&'a str> {
		self.0.get(key)?.as_str()
	}

	/// A boolean prop (absent: `false`).
	pub fn flag(self, key: &str) -> bool {
		self.0.get(key).and_then(Value::as_bool).unwrap_or(false)
	}

	/// A boolean prop, `None` when absent.
	pub fn bool(self, key: &str) -> Option<bool> {
		self.0.get(key)?.as_bool()
	}

	/// A number prop.
	pub fn num(self, key: &str) -> Option<f64> {
		self.0.get(key)?.as_f64().filter(|v| v.is_finite())
	}

	/// A non-negative integer prop (numbers are truncated).
	pub fn count(self, key: &str) -> Option<usize> {
		let v = self.num(key)?;
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "clamped to 0..=2^32"
		)]
		(v >= 0.0).then(|| v.min(4_294_967_295.0) as usize)
	}

	/// An object prop.
	pub fn obj(self, key: &str) -> Option<Self> {
		self.0.get(key)?.as_object().map(Props)
	}

	/// An array prop.
	pub fn arr(self, key: &str) -> &'a [Value] {
		self
			.0
			.get(key)
			.and_then(Value::as_array)
			.map_or(&[], Vec::as_slice)
	}

	/// A `TspText` prop (a plain string or spans), as spans.
	pub fn text(self, key: &str) -> Vec<Span> {
		self.0.get(key).map_or_else(Vec::new, Span::parse)
	}

	/// The node's text as spans: `spans` when given, else `text`.
	pub fn spans_or_text(self) -> Vec<Span> {
		match self.0.get("spans") {
			Some(spans @ Value::Array(_)) => Span::parse(spans),
			_ => self
				.str("text")
				.map(|t| vec![Span::plain(t)])
				.unwrap_or_default(),
		}
	}

	/// The common `tone` prop, when it names a known tone.
	pub fn tone(self) -> Option<&'a str> {
		self
			.str("tone")
			.filter(|t| crate::tokens::TONES.contains(t))
	}
}

/// A size bound (the common `min`/`max` props): `"40ch"`, `"10lines"` or a
/// fraction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Extent {
	/// Character cells.
	Ch(f64),
	/// Text lines.
	Lines(f64),
	/// A fraction of the available extent.
	Fraction(f64),
}

impl Extent {
	/// Parses a wire extent; anything else is `None`.
	pub fn parse(value: &Value) -> Option<Self> {
		match value {
			Value::Number(n) => n
				.as_f64()
				.filter(|f| f.is_finite() && *f >= 0.0)
				.map(Self::Fraction),
			Value::String(s) => {
				let s = s.trim();
				let (num, unit): (&str, fn(f64) -> Self) = if let Some(n) = s.strip_suffix("lines") {
					(n, Self::Lines)
				} else {
					let n = s.strip_suffix("ch")?;
					(n, Self::Ch)
				};
				num.trim()
					.parse::<f64>()
					.ok()
					.filter(|f| f.is_finite() && *f >= 0.0)
					.map(unit)
			},
			_ => None,
		}
	}

	/// The extent as a CSS length: cells and lines in the surface's cell
	/// width and line height (`--sf-cw`, `--sf-lh`), fractions in percent.
	pub fn css(self) -> String {
		match self {
			Self::Ch(n) => format!("calc({n} * var(--sf-cw))"),
			Self::Lines(n) => format!("calc({n} * var(--sf-lh))"),
			Self::Fraction(f) => {
				#[expect(clippy::cast_possible_truncation, reason = "a CSS percentage")]
				let pct = (f * 100.0) as f32;
				Length::Percent(pct).to_string()
			},
		}
	}
}
