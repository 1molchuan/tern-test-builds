//! The navigator's right edge: dragging it sizes the navigator, a double
//! click brings the default width back.
//!
//! With tabs across the top the navigator has a width of its own
//! ([`Settings::agents_width`](crate::settings::Settings::agents_width),
//! `--ap-w`). With tabs down the side it takes the tab column's place, whose
//! own edge sizes both (`view::sidebar`).

use stencil_ui::{EventKind, NodeId, PointerButton, css::Length, ui};

use super::super::{Tern, defer, zoom};
use crate::settings::{DEFAULT_AGENTS_WIDTH, MAX_AGENTS_WIDTH, MIN_AGENTS_WIDTH};

/// The most of the window the navigator takes (`agent-panel.css` holds it to
/// that as the window narrows).
const SHARE: f32 = 0.42;

/// A drag of the edge.
#[derive(Clone, Copy)]
pub(super) struct Drag {
	/// Viewport `x` where it started.
	from:  f32,
	/// The navigator's width then (CSS px at the frame's zoom).
	width: f32,
	/// The width saved then, back if the drag is canceled.
	saved: Option<u16>,
}

/// Mounts the edge into the navigator `root`.
pub(super) fn mount(app: &mut Tern, root: NodeId) {
	let doc = &mut app.ui;
	let hint =
		stencil_i18n::tr!("files_carly.files_mod.drag_to_resize_double_click_for_the_default_width");
	let grip = ui!(retain doc, root =>
		<div class="ap-grip" role="separator" aria-orientation="vertical" aria-description={hint}/>
	);
	doc.on_event(grip, EventKind::PointerDown, move |doc, ev| {
		if ev.button != PointerButton::Primary {
			return;
		}
		ev.stop();
		ev.prevent();
		let x = ev.x;
		defer(doc, move |app| {
			// A drag can catch the edge while the sidebar is still sliding in.
			let edge = app.ui.rect_now(root).raw().right();
			let left = app.ui.offset_in(root, app.ui.body()).x;
			let width = (edge - left) / zoom::factor(app).max(f32::EPSILON);
			app.agent_panel.drag =
				Some(Drag { from: x, width, saved: app.session.settings.agents_width });
			app.ui.set_pointer_capture(grip);
			app.ui.add_class(grip, "dragging");
		});
	});
	doc.on_event(grip, EventKind::PointerMove, |doc, ev| {
		let x = ev.x;
		defer(doc, move |app| {
			let Some(drag) = app.agent_panel.drag else {
				return;
			};
			app.ui.remove_class(app.ui.root(), "tn-agents-sliding");
			let width = drag.width + (x - drag.from) / zoom::factor(app).max(f32::EPSILON);
			app.session.settings.agents_width = Some(clamp(app, width));
			sync(app);
		});
	});
	for kind in [EventKind::PointerUp, EventKind::LostPointerCapture] {
		doc.on_event(grip, kind, move |doc, _| {
			defer(doc, move |app| {
				let Some(drag) = app.agent_panel.drag.take() else {
					return;
				};
				app.ui.remove_class(grip, "dragging");
				if app.session.settings.agents_width != drag.saved {
					app.session.save_settings();
				}
			});
		});
	}
	doc.on_event(grip, EventKind::PointerCancel, move |doc, _| {
		defer(doc, move |app| {
			if let Some(drag) = app.agent_panel.drag.take() {
				app.ui.remove_class(grip, "dragging");
				app.session.settings.agents_width = drag.saved;
				sync(app);
			}
		});
	});
	doc.on_event(grip, EventKind::DblClick, |doc, ev| {
		ev.stop();
		defer(doc, |app| {
			if app.session.settings.agents_width.take().is_some() {
				app.session.save_settings();
			}
			sync(app);
		});
	});
}

/// `width` within the limits and [`SHARE`] of the window.
fn clamp(app: &Tern, width: f32) -> u16 {
	let room = app.ui.viewport.w * SHARE / zoom::factor(app).max(f32::EPSILON);
	let most = room.clamp(f32::from(MIN_AGENTS_WIDTH), f32::from(MAX_AGENTS_WIDTH));
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "clamped to a positive u16 range"
	)]
	let width = width.round().clamp(f32::from(MIN_AGENTS_WIDTH), most) as u16;
	width
}

/// Gives the page the width saved, which it fits to the window.
pub(super) fn sync(app: &mut Tern) {
	let saved = app.session.settings.agents_width;
	let width = saved.unwrap_or(DEFAULT_AGENTS_WIDTH);
	let html = app.ui.root();
	app.ui.memo::<Drag, _>(html, width, |doc, html| {
		doc.style(html).var("--ap-w", Length::Px(f32::from(width)));
	});
}
