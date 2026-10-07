//! The drawer's Rendering tab: the overlay options (paint and layout
//! flashing, layer borders, the frame-rate HUD) as checkboxes with what
//! each shows, and the emulated media features as dropdowns.

use stencil_kit::{Checkbox, CheckboxHandle, Select, SelectHandle};
use stencil_ui::{Component, NodeId, Tag, Ui, ui};

use super::{Flag, Request};
use crate::{
	Media,
	link::{DrawerTab, Request as Top},
	perf::view::{el, text},
	view::{Devtools, Hosts},
};

/// An emulated media feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Feature {
	/// `prefers-color-scheme`.
	ColorScheme,
	/// `prefers-reduced-motion`.
	ReducedMotion,
	/// `prefers-reduced-transparency`.
	ReducedTransparency,
	/// `prefers-contrast`.
	Contrast,
	/// Differentiate Without Color.
	Differentiate,
	/// The window's key focus.
	Focused,
}

impl Feature {
	/// Every feature, in the tab's order.
	const ALL: [Self; 6] = [
		Self::ColorScheme,
		Self::ReducedMotion,
		Self::ReducedTransparency,
		Self::Contrast,
		Self::Differentiate,
		Self::Focused,
	];

	/// Its label (the media feature's name).
	const fn label(self) -> &'static str {
		match self {
			Self::ColorScheme => "prefers-color-scheme",
			Self::ReducedMotion => "prefers-reduced-motion",
			Self::ReducedTransparency => "prefers-reduced-transparency",
			Self::Contrast => "prefers-contrast",
			Self::Differentiate => "Differentiate without color",
			Self::Focused => "Focused page",
		}
	}

	/// The choices' labels for `Some(true)` and `Some(false)`.
	const fn choices(self) -> [&'static str; 2] {
		match self {
			Self::ColorScheme => ["dark", "light"],
			Self::ReducedMotion | Self::ReducedTransparency => ["reduce", "no-preference"],
			Self::Contrast => ["more", "no-preference"],
			Self::Differentiate => ["on", "off"],
			Self::Focused => ["focused", "unfocused"],
		}
	}

	/// The field of `media` it sets.
	const fn field(self, media: &mut Media) -> &mut Option<bool> {
		match self {
			Self::ColorScheme => &mut media.dark,
			Self::ReducedMotion => &mut media.reduce_motion,
			Self::ReducedTransparency => &mut media.reduce_transparency,
			Self::Contrast => &mut media.increase_contrast,
			Self::Differentiate => &mut media.differentiate_without_color,
			Self::Focused => &mut media.focused,
		}
	}
}

/// The mounted Rendering tab.
pub struct Panel {
	/// Its root element.
	pub root: NodeId,
	/// One checkbox per [`Flag`].
	flags:    Vec<CheckboxHandle>,
	/// One dropdown per [`Feature`].
	features: Vec<SelectHandle<Devtools, Option<bool>>>,
	/// The model version last rendered.
	seen:     u64,
}

impl Panel {
	/// Mounts the panel into its host.
	pub fn mount(ui: &mut Ui<Devtools>, hosts: &Hosts) -> Self {
		let host = hosts.drawer(DrawerTab::Rendering);
		let r = ui!(ui, host =>
			<div class="dt-rendering">
				<section ref=options class="rnd-sec" aria-label="Overlays">
					<h3 class="rnd-h">"Overlays"</h3>
				</section>
				<section ref=emulation class="rnd-sec" aria-label="Emulation">
					<div class="rnd-hrow">
						<h3 class="rnd-h">"Emulate media features"</h3>
						<button class="rnd-reset" title="Follow the system again"
							on:click={|dt: &mut Devtools, _| {
								dt.send(Top::Rendering(Request::Emulate(Media::default())));
							}}>"Reset"</button>
					</div>
				</section>
			</div>
		);
		let flags = Flag::ALL
			.iter()
			.map(|&flag| {
				let item = el(ui, r.options, Tag::Div, "rnd-opt");
				let check = Component::mount(
					Checkbox::<Devtools>::default()
						.label(flag.label())
						.on_change(move |dt: &mut Devtools, on| {
							dt.send(Top::Rendering(Request::Set(flag, on)));
						}),
					ui,
					item,
				);
				text(ui, item, "rnd-desc", flag.description());
				check
			})
			.collect();
		let features = Feature::ALL
			.iter()
			.map(|&feature| {
				let row = el(ui, r.emulation, Tag::Div, "rnd-row");
				text(ui, row, "rnd-label", feature.label());
				let [on, off] = feature.choices();
				Component::mount(
					Select::<Devtools, Option<bool>>::default()
						.option(None, "No emulation")
						.option(Some(true), on)
						.option(Some(false), off)
						.value(None)
						.label(format!("Emulate {}", feature.label()))
						.sm(true)
						.on_change(move |dt: &mut Devtools, value: &Option<bool>| {
							let mut media = dt.model().rendering.media;
							*feature.field(&mut media) = *value;
							dt.send(Top::Rendering(Request::Emulate(media)));
						}),
					ui,
					row,
				)
			})
			.collect();
		Self { root: r.root, flags, features, seen: u64::MAX }
	}

	/// Renders what the agent published.
	pub fn render(dt: &mut Devtools) {
		if !dt.view().drawer_shows(DrawerTab::Rendering) {
			return;
		}
		let (version, flags, mut media) = {
			let model = dt.model();
			let m = &model.rendering;
			(m.version, m.flags, m.media)
		};
		let p = &mut dt.panels.rendering;
		if p.seen == version {
			return;
		}
		p.seen = version;
		for (check, flag) in p.flags.iter().zip(Flag::ALL) {
			check.set_state(&mut dt.ui, flags.get(flag));
		}
		for (select, feature) in p.features.iter().zip(Feature::ALL) {
			select.set_value(&mut dt.ui, Some(*feature.field(&mut media)));
		}
	}
}
