//! Transient confirmation toast (`.toast`).

use stencil_icons::Icon;
use stencil_ui::{
	Component, HasUi, NodeId, Tag, Ui,
	anim::{Fill, KeyframeSpec, Timing},
	css::Property,
};

/// How long a toast stays before fading, in ms (the page's `setTimeout`).
const TOAST_MS: f64 = 2200.0;
/// Fade-out duration in ms.
const FADE_MS: f64 = 260.0;

/// Shows `<div class="toast"><svg class="ico">check</svg><span>text</span><span
/// class="mono">sub</span></div>` under `<body>`, replacing any previous toast;
/// it fades after 2.2 s and is then removed.
pub fn toast<A: HasUi>(ui: &mut Ui<A>, text: &str, sub: &str) {
	let body = ui.body();
	let old: Vec<NodeId> = ui
		.children(body)
		.iter()
		.copied()
		.filter(|&n| ui.has_class(n, "toast"))
		.collect();
	for n in old {
		ui.remove(n);
	}
	let root = ui.create(Tag::Div);
	ui.add_class(root, "toast");
	Component::<A>::mount(Icon::Check, ui, root);
	let main = ui.create(Tag::Span);
	ui.append_text(main, text);
	ui.append(root, main);
	let mono = ui.create(Tag::Span);
	ui.add_class(mono, "mono");
	ui.append_text(mono, sub);
	ui.append(root, mono);
	ui.append(body, root);
	ui.after(TOAST_MS, move |app: &mut A| {
		let ui = app.ui();
		if !ui.contains(root) {
			return;
		}
		let frames = vec![
			KeyframeSpec {
				offset: None,
				easing: None,
				props:  vec![(Property::Opacity, "1".to_owned())],
			},
			KeyframeSpec {
				offset: None,
				easing: None,
				props:  vec![
					(Property::Opacity, "0".to_owned()),
					(Property::Transform, "translate(-50%,6px)".to_owned()),
				],
			},
		];
		let anim = ui.animate(root, frames, Timing {
			duration: FADE_MS,
			fill: Fill::Forwards,
			..Timing::default()
		});
		ui.on_finish(anim, move |app: &mut A| {
			let ui = app.ui();
			if ui.contains(root) {
				ui.remove(root);
			}
		});
	});
}
