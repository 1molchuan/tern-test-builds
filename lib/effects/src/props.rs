//! The shared clocks effects read: `-stencil-progress` (a number, 1 by
//! default: glyph reveals sample it) and `-stencil-time` (seconds, 0 by
//! default: color fields, ripples and CSS particles advance with it).
//!
//! Both
//! animate like any number or time, so `@keyframes` drive them.

use std::sync::LazyLock;

use stencil_ui::{
	ComputedStyle,
	css::{Invalidation, PResult, Parser, Property, PropertyDesc, Syntax, Value, grammar, invalid},
};

/// `-stencil-progress`.
static PROGRESS: LazyLock<Property> = LazyLock::new(|| {
	stencil_ui::css::register_property(PropertyDesc {
		name:         "-stencil-progress",
		syntax:       Syntax::Number,
		initial:      "1",
		inherited:    false,
		animatable:   true,
		invalidation: Invalidation::Paint,
	})
});

/// `-stencil-time`.
static TIME: LazyLock<Property> = LazyLock::new(|| {
	stencil_ui::css::register_property(PropertyDesc {
		name:         "-stencil-time",
		syntax:       Syntax::Native { parse: finite_time, interpolate: None },
		initial:      "0s",
		inherited:    false,
		animatable:   true,
		invalidation: Invalidation::Paint,
	})
});

/// Parses a finite `<time>`.
fn finite_time(input: &mut Parser<'_>) -> PResult<Value> {
	let t = grammar::time(input)?;
	if !t.is_finite() {
		return invalid(stencil_i18n::tr!("css.time-finite"));
	}
	Ok(Value::Time(t))
}

/// Registers both clocks.
pub(crate) fn register() {
	LazyLock::force(&PROGRESS);
	LazyLock::force(&TIME);
}

/// `-stencil-progress`: explicit effect progress, `Value::Number`.
pub fn progress() -> Property {
	*PROGRESS
}

/// `-stencil-time`: the effect clock, `Value::Time` in seconds.
pub fn time() -> Property {
	*TIME
}

/// `style`'s `-stencil-time` in seconds; static styles stay at zero.
pub fn seconds(style: &ComputedStyle) -> f32 {
	match style.get(*TIME) {
		Value::Time(t) => *t,
		_ => 0.0,
	}
}
