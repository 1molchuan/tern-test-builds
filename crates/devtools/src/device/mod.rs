//! Device toolbar: Chrome's device mode for the inspected viewport.
//!
//! Presets and width × height (and, headless, the device pixel ratio) resize
//! the inspected window's content through
//! [`Driver::set_viewport`](stencil_window::Driver::set_viewport);
//! rotate swaps the sides, reset and [`detach`] restore the window's own
//! size.

pub mod view;

use crate::agent::Cx;

/// A device the toolbar emulates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preset {
	/// Its name in the menu.
	pub name:   &'static str,
	/// Viewport width in CSS px.
	pub width:  f32,
	/// Viewport height in CSS px.
	pub height: f32,
	/// Its device pixel ratio; `None` keeps the window's.
	pub scale:  Option<f32>,
}

/// The presets after Responsive: desktop sizes first (the house
/// verification sizes 1440×900 and 1280×800 among them), then tablets and
/// phones.
pub const PRESETS: &[Preset] = &[
	Preset { name: "Desktop", width: 1440.0, height: 900.0, scale: None },
	Preset { name: "Desktop (small)", width: 1280.0, height: 800.0, scale: None },
	Preset { name: "MacBook Pro 14″", width: 1512.0, height: 982.0, scale: None },
	Preset { name: "iPad (landscape)", width: 1024.0, height: 768.0, scale: None },
	Preset { name: "iPad Pro 11″", width: 834.0, height: 1194.0, scale: None },
	Preset { name: "iPhone 15", width: 393.0, height: 852.0, scale: Some(3.0) },
	Preset { name: "Pixel 7", width: 412.0, height: 915.0, scale: Some(2.6) },
];

/// What the Device toolbar panel shows.
#[derive(Debug, Default)]
pub struct Model {
	/// Bumped on every republish.
	pub version:  u64,
	/// The viewport: width and height in CSS px, device scale.
	pub viewport: [f32; 3],
	/// The window's own viewport while the toolbar emulates another.
	pub original: Option<[f32; 3]>,
	/// The preset the viewport is ([`PRESETS`] index); `None`: Responsive.
	pub preset:   Option<usize>,
}

/// What the Device toolbar panel asks of the agent.
#[derive(Debug)]
pub enum Request {
	/// Resizes the viewport; `scale` sets the device pixel ratio (headless
	/// only), `None` keeps it.
	Set {
		/// Width in CSS px.
		width:  f32,
		/// Height in CSS px.
		height: f32,
		/// Device pixel ratio.
		scale:  Option<f32>,
	},
	/// Emulates the preset at this index of [`PRESETS`].
	Preset(usize),
	/// Swaps width and height.
	Rotate,
	/// Restores the window's own viewport (Responsive).
	Reset,
}

/// The agent's Device toolbar state for one inspected document.
#[derive(Debug, Default)]
pub struct State {
	/// The window's own viewport, from the first emulated size until reset.
	original: Option<[f32; 3]>,
	/// A request changed something: republish now.
	dirty:    bool,
}

/// Smallest side the toolbar sets (px).
const MIN_SIDE: f32 = 50.0;
/// Largest side the toolbar sets (px).
const MAX_SIDE: f32 = 10_000.0;

/// Applies `request`.
pub(crate) fn serve(state: &mut State, cx: &mut Cx<'_>, _model: &mut Model, request: Request) {
	state.dirty = true;
	let now = cx.target.viewport();
	let original = *state.original.get_or_insert(now);
	match request {
		Request::Set { width, height, scale } => {
			let scale = scale
				.filter(|s| s.is_finite() && *s > 0.0)
				.map(|s| s.clamp(0.5, 5.0));
			cx.target
				.set_viewport(side(width, now[0]), side(height, now[1]), scale);
		},
		Request::Preset(index) => {
			if let Some(p) = PRESETS.get(index) {
				cx.target
					.set_viewport(p.width, p.height, Some(p.scale.unwrap_or(original[2])));
			}
		},
		Request::Rotate => cx.target.set_viewport(now[1], now[0], None),
		Request::Reset => reset(state, cx),
	}
}

/// Brings `model` up to date while the toolbar shows.
pub(crate) fn publish(state: &mut State, cx: &mut Cx<'_>, model: &mut Model) {
	if !cx.view.device && !state.dirty {
		return;
	}
	let viewport = cx.target.viewport();
	if !state.dirty && model.viewport == viewport && model.original == state.original {
		return;
	}
	state.dirty = false;
	model.viewport = viewport;
	model.original = state.original;
	model.preset = PRESETS.iter().position(|p| {
		p.width == viewport[0] && p.height == viewport[1] && p.scale.is_none_or(|s| s == viewport[2])
	});
	cx.bump(&mut model.version);
}

/// Restores the window's own viewport (the devtools close).
pub(crate) fn detach(state: &mut State, cx: &mut Cx<'_>) {
	reset(state, cx);
}

/// Restores the window's own viewport, if the toolbar changed it.
fn reset(state: &mut State, cx: &mut Cx<'_>) {
	if let Some([width, height, scale]) = state.original.take()
		&& cx.target.viewport() != [width, height, scale]
	{
		cx.target.set_viewport(width, height, Some(scale));
	}
}

/// A side the user typed, clamped; `fallback` when it is no number.
const fn side(value: f32, fallback: f32) -> f32 {
	if value.is_finite() {
		value.round().clamp(MIN_SIDE, MAX_SIDE)
	} else {
		fallback
	}
}

#[cfg(test)]
mod tests {
	use super::{PRESETS, Request as R};
	use crate::{Request, testing::Pair};

	#[test]
	fn presets_rotate_and_detach_restore_the_window_viewport() {
		let mut p = Pair::default();
		p.front.show_device(true);
		let phone = PRESETS.iter().position(|d| d.name == "iPhone 15").unwrap();
		p.send(Request::Device(R::Preset(phone)));
		p.settle();
		assert_eq!(p.target.viewport, [393.0, 852.0, 3.0]);
		assert_eq!(p.front.model().device.preset, Some(phone));

		p.send(Request::Device(R::Rotate));
		p.settle();
		assert_eq!(p.target.viewport, [852.0, 393.0, 3.0]);
		assert_eq!(p.front.model().device.preset, None);

		p.send(Request::Device(R::Preset(0)));
		p.settle();
		assert_eq!(
			p.target.viewport,
			[1440.0, 900.0, 1.0],
			"desktop presets keep the window's scale"
		);

		p.send(Request::Device(R::Set { width: 900.4, height: 10.0, scale: Some(2.0) }));
		p.settle();
		assert_eq!(p.target.viewport, [900.0, 50.0, 2.0]);
		assert_eq!(p.front.model().device.original, Some([1024.0, 768.0, 1.0]));

		p.inspector.detach(&mut p.target);
		assert_eq!(p.target.viewport, [1024.0, 768.0, 1.0]);
	}

	#[test]
	fn reset_restores_the_window_size_and_forgets_it() {
		let mut p = Pair::default();
		p.send(Request::Device(R::Preset(1)));
		p.settle();
		assert_eq!(p.target.viewport, [1280.0, 800.0, 1.0]);
		p.send(Request::Device(R::Reset));
		p.settle();
		assert_eq!(p.target.viewport, [1024.0, 768.0, 1.0]);
		assert_eq!(p.front.model().device.original, None);
	}
}
