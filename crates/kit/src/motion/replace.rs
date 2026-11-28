//! Symbol replace: a glyph or short label swapping in place (stop ↔ send,
//! Copy → Copied, play ↔ pause) leaves and arrives as one object changing,
//! never two overlapping half-faded ones.
//!
//! The old content goes out (opacity 1 → 0, `scale` 1 → .8 over
//! [`OUT_MS`] on `--out`), then the swap runs and the new content comes in
//! (`scale` .8 → 1 on a brisk snappy spring, opacity 0 → 1 over its first
//! [`IN_FADE_MS`]). The two never overlap. Only the node's `opacity` and
//! `scale` animate, so its own `transform` and layout stay as they are.
//!
//! ```ignore
//! use stencil_kit::motion;
//!
//! // The composer's stop button becomes send once the turn ends.
//! motion::replace(ui, glyph, move |ui| {
//! 	ui.remove_class(glyph, "stop");
//! 	ui.add_class(glyph, "send");
//! });
//! ```

use stencil_ui::{
	HasUi, NodeId, TimerId, Ui,
	anim::{AnimId, Fill},
	css::{Property, TimingFunction},
};

use super::{Frame, OUT, fling::SpringParams, frames, spring_frames, timing};

/// How long the old content takes to go (ms).
const OUT_MS: f64 = 90.0;
/// How long the new content takes to become opaque (ms); its scale
/// settles on the spring.
const IN_FADE_MS: f64 = 100.0;
/// The scale content leaves to and arrives from.
const FROM_SCALE: f64 = 0.8;

/// The arrival spring: duration .16 s, bounce .15 (brisk, a touch of
/// settle).
fn spring() -> SpringParams {
	SpringParams::from_duration(0.16, 0.15)
}

/// A replace under way on a node.
struct Replacing<A: 'static> {
	/// The animation playing.
	anim:  AnimId,
	/// Which half.
	phase: Phase<A>,
}

/// A pending swap of what a replace shows.
type Change<A> = Box<dyn FnOnce(&mut Ui<A>)>;

/// A replace's half.
enum Phase<A: 'static> {
	/// The old content going; then `change` runs at `timer`.
	Out {
		/// When the swap runs.
		timer:  TimerId,
		/// The swap.
		change: Change<A>,
	},
	/// The new content arriving since `start` (document ms).
	In {
		/// When it started.
		start: f64,
	},
}

/// The new content's scale and opacity `ms` into its arrival.
fn arriving(ms: f64) -> (f64, f64) {
	let (x, _) = spring().eval(-1.0, 0.0, (ms / 1000.0).max(0.0));
	let progress = 1.0 + x;
	(FROM_SCALE + (1.0 - FROM_SCALE) * progress, (ms / IN_FADE_MS).clamp(0.0, 1.0))
}

/// Replaces what `node` shows.
///
/// Its old content goes out, then `change`
/// swaps it (sets the new glyph, label or class) and the new content comes
/// in, with no overlap. Called again mid-flight it turns from where it is:
/// while the old content is still going, the earlier swap runs at once
/// (unseen) and `change` waits for the same exit; while new content
/// arrives, that content goes out from its current scale and opacity.
///
/// Under reduced motion it is a plain cross-fade in sequence: no scale.
pub fn replace<A: HasUi>(ui: &mut Ui<A>, node: NodeId, change: impl FnOnce(&mut Ui<A>) + 'static) {
	if !ui.contains(node) {
		change(ui);
		return;
	}
	let from = match ui.take_state::<Replacing<A>>(node) {
		Some(Replacing { anim, phase: Phase::Out { timer, change: earlier } }) => {
			earlier(ui);
			ui.set_state(node, Replacing::<A> {
				anim,
				phase: Phase::Out { timer, change: Box::new(change) },
			});
			return;
		},
		Some(Replacing { anim, phase: Phase::In { start } }) => {
			let at = arriving(ui.now - start);
			ui.anim_cancel(anim);
			at
		},
		None => (1.0, 1.0),
	};
	let reduced = ui.reduced_motion;
	let scale = |s: f64| {
		if reduced {
			String::from("1")
		} else {
			format!("{s:.4}")
		}
	};
	let keys = frames([
		Frame::new()
			.set(Property::Opacity, format!("{:.3}", from.1))
			.set(Property::Scale, scale(from.0)),
		Frame::new()
			.set(Property::Opacity, "0")
			.set(Property::Scale, scale(FROM_SCALE * from.0)),
	]);
	let ms = OUT_MS * from.1.max(0.3);
	let anim = ui.animate_exact(node, keys, timing(ms, OUT, Fill::Forwards));
	let timer = ui.after(ms, move |app: &mut A| arrive(app.ui(), node));
	ui.set_state(node, Replacing::<A> {
		anim,
		phase: Phase::Out { timer, change: Box::new(change) },
	});
}

/// The swap, then the new content's arrival.
fn arrive<A: 'static>(ui: &mut Ui<A>, node: NodeId) {
	let Some(Replacing { anim, phase: Phase::Out { change, .. } }) =
		ui.take_state::<Replacing<A>>(node)
	else {
		return;
	};
	change(ui);
	ui.anim_cancel(anim);
	if !ui.contains(node) {
		return;
	}
	let reduced = ui.reduced_motion;
	let p = spring();
	let (keys, ms) = spring_frames(p.k, p.c, |x, _, t| {
		let fade = (t * 1000.0 / IN_FADE_MS).min(1.0);
		let scale = if reduced {
			1.0
		} else {
			FROM_SCALE + (1.0 - FROM_SCALE) * x
		};
		Frame::new()
			.set(Property::Opacity, format!("{fade:.3}"))
			.set(Property::Scale, format!("{scale:.4}"))
	});
	let anim = ui.animate_exact(node, keys, timing(ms, TimingFunction::Linear, Fill::None));
	let start = ui.now;
	ui.set_state(node, Replacing::<A> { anim, phase: Phase::In { start } });
}

#[cfg(test)]
mod tests {
	use std::{cell::Cell, rc::Rc};

	use stencil_ui::{HasUi, Tag, Ui};

	use super::{OUT_MS, arriving, replace};

	struct App {
		ui: Ui<Self>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	fn at(app: &mut App, ms: f64) {
		app.ui.update(ms);
		stencil_ui::run_callbacks(app);
	}

	/// The swap waits for the old content to go: no frame shows both.
	#[test]
	fn the_swap_runs_once_the_old_content_left() {
		let mut app = App { ui: Ui::new() };
		let body = app.ui.body();
		let glyph = app.ui.create(Tag::Span);
		app.ui.append(body, glyph);
		app.ui.update(0.0);
		let swapped = Rc::new(Cell::new(0));
		let s = Rc::clone(&swapped);
		replace(&mut app.ui, glyph, move |_| s.set(s.get() + 1));
		at(&mut app, OUT_MS / 2.0);
		assert_eq!(swapped.get(), 0, "still leaving");
		// A second swap mid-exit: the first runs unseen, the second at the
		// end of the same exit.
		let s = Rc::clone(&swapped);
		replace(&mut app.ui, glyph, move |_| s.set(s.get() + 10));
		assert_eq!(swapped.get(), 1);
		at(&mut app, OUT_MS + 1.0);
		assert_eq!(swapped.get(), 11);
	}

	#[test]
	fn arrival_starts_small_and_clear_and_lands_whole() {
		assert_eq!(arriving(0.0), (0.8, 0.0));
		let (scale, opacity) = arriving(600.0);
		assert!((scale - 1.0).abs() < 0.01 && opacity == 1.0);
	}
}
