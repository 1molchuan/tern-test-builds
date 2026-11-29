//! The device toolbar under the devtools toolbar (⇧⌘M).
//!
//! It holds the dimensions menu (Responsive and the presets), width × height,
//! the device pixel ratio, the touch toggle (the mouse as fingers), rotate
//! and reset, and what the window itself is while another size is emulated.
//!
//! ```text
//! ┌─── [iPhone 15 ▾]  393 × 852  │ DPR 3 │ [☝] [⟲] [↺] ───── window 1440 × 900 @2 ┐
//! ```

use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_kit::{FloatRange, Menu, MenuItem, NumberField};
use stencil_ui::{Component, Event, EventKind, Key, NodeId, Ui, gfx::Size, ui};

use super::{PRESETS, Request as R};
use crate::{
	link::Request,
	view::{Front, Hosts},
};

/// The mounted Device toolbar panel.
pub struct Panel {
	/// Its root element.
	pub root:    NodeId,
	/// The dimensions menu's button.
	preset:      NodeId,
	/// Its label.
	preset_text: NodeId,
	/// Width field.
	width:       NodeId,
	/// Height field.
	height:      NodeId,
	/// Device pixel ratio field.
	scale:       NodeId,
	/// The touch emulation toggle.
	touch:       NodeId,
	/// The window's own size while another is emulated.
	note:        NodeId,
	/// The model version last rendered.
	seen:        u64,
}

impl Panel {
	/// Mounts the panel into its host.
	pub fn mount(ui: &mut Ui<Front>, hosts: &Hosts) -> Self {
		let r = ui!(ui, hosts.device =>
			<div class="dt-dev" role="toolbar" aria-label={tr!("device.toolbar")}>
				<span class="dt-fill"/>
				<button ref=preset class="dt-dev-preset" title={tr!("device.dimensions")} aria-label={tr!("device.dimensions")}
					aria-haspopup="menu" on:click={|dt: &mut Front, _| presets(dt)}>
					<span ref=preset_text>{tr!("device.responsive")}</span><i:chev/>
				</button>
				<span ref=width_host/>
				<span class="dt-dev-x" aria-hidden="true">"×"</span>
				<span ref=height_host/>
				<span class="dt-sep" aria-hidden="true"/>
				<label ref=dpr class="dt-dev-dpr">{tr!("device.dpr")}<span ref=scale_host/></label>
				<span class="dt-sep" aria-hidden="true"/>
				<button ref=touch class="dt-tool"
					title={tr!("device.touch_tip")}
					aria-label={tr!("device.touch")} aria-pressed="false"
					on:click={|dt: &mut Front, _| {
						let on = !dt.model().device.touch;
						dt.send(Request::Device(R::Touch(on)));
					}}><i:hand/></button>
				<button class="dt-tool" title={tr!("device.rotate")} aria-label={tr!("device.rotate")}
					on:click={|dt: &mut Front, _| dt.send(Request::Device(R::Rotate))}><i:swap/></button>
				<button class="dt-tool" title={tr!("device.reset")} aria-label={tr!("device.reset")}
					on:click={|dt: &mut Front, _| dt.send(Request::Device(R::Reset))}><i:revert/></button>
				<span class="dt-fill"/>
				<span ref=note class="dt-dev-note"/>
			</div>
		);
		let dimension = |ui: &mut Ui<Front>, host, label| {
			let handle = NumberField::<Front>::default()
				.label(label)
				.live(false)
				.stepper(false)
				.on_change(|dt, _| apply(dt))
				.mount(ui, host);
			ui.add_class(handle.field.root, "dt-dev-num");
			handle.field.input
		};
		let width = dimension(ui, r.width_host, tr!("device.width"));
		let height = dimension(ui, r.height_host, tr!("device.height"));
		let range = FloatRange {
			min:       f64::from(f32::MIN),
			max:       f64::from(f32::MAX),
			step:      0.1,
			precision: 2,
		};
		let scale = NumberField::<Front>::float(0.0, range, |dt, value| {
			if let Some(input) = dt.ui.focused()
				&& let Ok(value) = value.to_string().parse::<f32>()
			{
				dt.ui.set_input_value(input, &number(value));
			}
			apply(dt);
		})
		.label(tr!("device.dpr_label"))
		.live(false)
		.stepper(false)
		.mount(ui, r.scale_host);
		ui.add_class(scale.field.root, "dt-dev-num");
		let scale = scale.field.input;
		if let Some(frame) = ui.parent(scale) {
			ui.add_class(frame, "sm");
		}
		ui.set_attr(width, "title", tr!("device.width_tip"));
		ui.set_attr(height, "title", tr!("device.height_tip"));
		for field in [width, height, scale] {
			ui.on(field, EventKind::KeyDown, move |dt: &mut Front, ev: &mut Event| {
				key(dt, ev, field);
			});
			ui.on(field, EventKind::Blur, |dt: &mut Front, _| apply(dt));
		}
		ui.set_attr(r.dpr, "title", dpr_title(1.0));
		Self {
			root: r.root,
			preset: r.preset,
			preset_text: r.preset_text,
			width,
			height,
			scale,
			touch: r.touch,
			note: r.note,
			seen: u64::MAX,
		}
	}

	/// Renders what the agent published, while the toolbar shows.
	pub fn render(dt: &mut Front) {
		if !dt.view().device {
			return;
		}
		let (version, (Size { w: width, h: height }, scale), original, preset, touch) = {
			let model = &dt.model().device;
			(model.version, model.viewport, model.original, model.preset, model.touch)
		};
		let panel = &mut dt.panels.device;
		if panel.seen == version {
			return;
		}
		panel.seen = version;
		let ui = &mut dt.ui;
		let focused = ui.focused();
		for (field, value) in [(panel.width, width), (panel.height, height), (panel.scale, scale)] {
			if focused != Some(field) {
				ui.set_input_value(field, &number(value));
			}
		}
		let name = preset
			.and_then(|i| PRESETS.get(i))
			.map_or_else(|| tr!("device.responsive"), |p| tr!(p.name_key));
		ui.set_text(panel.preset_text, &name);
		ui.toggle_class(panel.touch, "on", touch);
		ui.set_attr(panel.touch, "aria-pressed", if touch { "true" } else { "false" });
		if let Some(dpr) = ui.closest(panel.scale, ".dt-dev-dpr") {
			ui.set_attr(dpr, "title", dpr_title(scale));
		}
		let note = original
			.filter(|o| *o != (Size::new(width, height), scale))
			.map_or_default(|(Size { w, h }, s)| {
				tr!("device.original_size", width = number(w), height = number(h), scale = number(s))
			});
		ui.set_text(panel.note, &note);
	}
}

/// The DPR field's title: what it does where.
fn dpr_title(scale: f32) -> String {
	tr!("device.dpr_tip", scale = number(scale))
}

/// A side or ratio as the fields show it (`393`, `2.6`).
fn number(v: f32) -> String {
	let r = (v * 100.0).round() / 100.0;
	format!("{r}")
}

/// Sends the fields' size and ratio, when they differ from the viewport.
fn apply(dt: &mut Front) {
	let panel = &dt.panels.device;
	let read = |node| dt.ui.input_value(node).trim().parse::<f32>().ok();
	let (width, height, scale) = (read(panel.width), read(panel.height), read(panel.scale));
	let (Size { w, h }, s) = dt.model().device.viewport;
	let width = width.unwrap_or(w);
	let height = height.unwrap_or(h);
	let scale = scale.filter(|v| (v - s).abs() > f32::EPSILON);
	if width.round() != w || height.round() != h || scale.is_some() {
		dt.send(Request::Device(R::Set { width, height, scale }));
	}
	// Bad input goes back to the viewport's values.
	dt.panels.device.seen = u64::MAX;
	Panel::render(dt);
}

/// Enter applies and Escape restores all fields.
fn key(dt: &mut Front, ev: &mut Event, _field: NodeId) {
	match ev.key {
		Some(Key::Enter) => {
			ev.prevent();
			ev.stop();
			apply(dt);
		},
		Some(Key::Escape) => {
			ev.prevent();
			ev.stop();
			let (Size { w, h }, s) = dt.model().device.viewport;
			let panel = &dt.panels.device;
			for (field, value) in [(panel.width, w), (panel.height, h), (panel.scale, s)] {
				dt.ui.set_input_value(field, &number(value));
			}
			dt.ui.blur();
		},
		_ => {},
	}
}

/// The dimensions menu: Responsive (the window's own size), then the
/// presets.
fn presets(dt: &mut Front) {
	let current = dt.model().device.preset;
	let mut menu = Menu::<Front>::default()
		.label(tr!("device.dimensions"))
		.item(
			MenuItem::new(tr!("device.responsive"))
				.radio(current.is_none())
				.sub(tr!("device.window"))
				.on_click(|dt: &mut Front| dt.send(Request::Device(R::Reset))),
		)
		.item(MenuItem::separator());
	for (i, p) in PRESETS.iter().enumerate() {
		let width = number(p.width);
		let height = number(p.height);
		let size = if let Some(scale) = p.scale {
			tr!("device.preset_size_scaled", width = width, height = height, scale = number(scale))
		} else {
			tr!("device.preset_size", width = width, height = height)
		};
		menu = menu.item(
			MenuItem::new(tr!(p.name_key))
				.radio(current == Some(i))
				.sub(size)
				.on_click(move |dt: &mut Front| dt.send(Request::Device(R::Preset(i)))),
		);
	}
	let anchor = dt.panels.device.preset;
	dt.open_menu_below(menu, anchor);
}
