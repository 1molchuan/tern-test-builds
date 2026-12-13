//! Language-server documentation, anchored to the symbol's row.

use serde_json::json;
use stencil_lsp::types::Hover;
use stencil_markdown_view::{Builder, Hooks};
use stencil_ui::{EventKind, NodeId, TimerId, Ui, css::Property as P, gfx, ui};

use super::{Pending, caret_rect_of, focused_code_context};
use crate::view::Tern;

const GAP: f32 = 4.0;
const MAX_HEIGHT: f32 = 360.0;

const DWELL_MS: f64 = 350.0;
const LEAVE_MS: f64 = 180.0;

/// One target from the moment a request starts through reading its card.
struct Active {
	block:  u64,
	anchor: gfx::Rect,
	body:   Body,
}

enum Body {
	Request { ticket: u64, doc: u64, version: u64 },
	Card { root: NodeId, leave: Option<TimerId> },
}

#[derive(Default)]
pub(super) struct State {
	dwell:  Option<(u64, TimerId)>,
	active: Option<Active>,
}

/// Moving inside a target keeps both its request and its scroll position.
pub(in crate::view::file) fn moved(app: &mut Tern, block: u64, point: Option<gfx::Vec2>) {
	let state = &mut app.files.lsp.hover;
	if let Some((_, timer)) = state
		.dwell
		.take_if(|(id, _)| *id == block || point.is_some())
	{
		app.ui.cancel_timer(timer);
	}
	if let Some(active) = &state.active {
		if active.block == block && point.is_some_and(|p| active.anchor.contains(p)) {
			stay(app);
			return;
		}
		if active.block == block || point.is_some() {
			leave(app);
		}
	}
	if let Some(point) = point {
		let timer = app.ui.after(DWELL_MS, move |app: &mut Tern| {
			app.files.lsp.hover.dwell = None;
			dwell(app, block, point);
		});
		app.files.lsp.hover.dwell = Some((block, timer));
	}
}

fn dwell(app: &mut Tern, block: u64, point: gfx::Vec2) {
	let Some(doc) = app.files.doc_of_block(block) else {
		return;
	};
	let Some(text) = &doc.text else { return };
	let Some(view) = app.stage.file(block).and_then(|v| v.code()) else {
		return;
	};
	let text = text.borrow();
	let Some(hit) = view.hover_target(&mut app.ui, &text, point) else {
		return;
	};
	let id = doc.id;
	drop(text);
	if let Some(markdown) = hit.markdown {
		app.files.lsp.hover.active = Some(card(&mut app.ui, block, hit.rect, markdown));
	} else {
		request(app, block, id, hit.byte, hit.rect);
	}
}

/// The keyboard command shares the pointer card without waiting for dwell.
pub(super) fn at_caret(app: &mut Tern) {
	let Some((block, doc, _, byte)) = focused_code_context(app) else {
		return;
	};
	let Some(anchor) = caret_rect_of(app, block, doc) else {
		return;
	};
	close(app);
	request(app, block, doc, byte, anchor);
}

fn request(app: &mut Tern, block: u64, doc: u64, byte: usize, anchor: gfx::Rect) {
	if !app.session.settings.lsp.enabled
		|| !app.session.settings.lsp.hover
		|| !app.files.lsp.capabilities(doc).is_some_and(|c| c.hover)
		|| !app.files.client.lsp_synced(doc)
	{
		return;
	}
	let Some(text) = app.files.doc(doc).and_then(|d| d.text.as_ref()) else {
		return;
	};
	let version = text.borrow().version;
	let params = json!({ "byte": byte }).to_string();
	if let Some(ticket) = app.files.client.lsp_request(doc, "hover", params) {
		app.files.lsp.pending.insert(ticket, Pending::Hover);
		app.files.lsp.hover.active =
			Some(Active { block, anchor, body: Body::Request { ticket, doc, version } });
	}
}

/// Only a live ticket can reach here; an edit can still invalidate its byte.
pub(super) fn response(app: &mut Tern, payload: &str) -> bool {
	let Some(Active { block, anchor, body: Body::Request { doc, version, .. } }) =
		app.files.lsp.hover.active.take()
	else {
		return false;
	};
	if !app.files.doc_of_block(block).is_some_and(|d| {
		d.id == doc
			&& d
				.text
				.as_ref()
				.is_some_and(|t| t.borrow().version == version)
	}) {
		return false;
	}
	let Ok(hover) = serde_json::from_str::<Hover>(payload) else {
		return false;
	};
	let markdown = hover.contents.to_markdown();
	if markdown.trim().is_empty() {
		return false;
	}
	app.files.lsp.hover.active = Some(card(&mut app.ui, block, anchor, &markdown));
	true
}

fn stay(app: &mut Tern) {
	if let Some(Active { body: Body::Card { leave, .. }, .. }) = &mut app.files.lsp.hover.active
		&& let Some(timer) = leave.take()
	{
		app.ui.cancel_timer(timer);
	}
}

// The card is a sibling of the editor. Give the pointer time to cross the
// gap in either direction, without postponing dismissal on every move.
fn leave(app: &mut Tern) {
	let Some(active) = &mut app.files.lsp.hover.active else {
		return;
	};
	match &mut active.body {
		Body::Request { .. } => hide(app),
		Body::Card { leave, .. } => {
			leave.get_or_insert_with(|| app.ui.after(LEAVE_MS, hide));
		},
	}
}

fn hide(app: &mut Tern) {
	let Some(active) = app.files.lsp.hover.active.take() else {
		return;
	};
	match active.body {
		Body::Request { ticket, .. } => {
			app.files.lsp.pending.remove(&ticket);
			app.files.client.lsp_cancel(ticket);
		},
		Body::Card { root, leave } => {
			if let Some(timer) = leave {
				app.ui.cancel_timer(timer);
			}
			app.ui.remove(root);
		},
	}
}

/// Dismiss the overlay when its editor changes selection.
pub(in crate::view::file) fn dismiss_for(app: &mut Tern, block: u64) {
	let state = &app.files.lsp.hover;
	if state.active.as_ref().is_some_and(|a| a.block == block)
		|| state.dwell.is_some_and(|(id, _)| id == block)
	{
		close(app);
	}
}

/// Cancels even an unfired dwell; only a request or open card consumes Esc.
pub(super) fn close(app: &mut Tern) -> bool {
	if let Some((_, timer)) = app.files.lsp.hover.dwell.take() {
		app.ui.cancel_timer(timer);
	}
	let active = app.files.lsp.hover.active.is_some();
	hide(app);
	active
}

fn card(ui: &mut Ui<Tern>, block: u64, anchor: gfx::Rect, markdown: &str) -> Active {
	let parent = ui.root();
	let r = ui!(ui, parent =>
		<div class="lsp-pop lsp-hover" role="tooltip">
			<div ref=body class="lsp-hover-body md"/>
		</div>
	);
	ui.on(r.root, EventKind::PointerEnter, |app: &mut Tern, _| stay(app));
	ui.on(r.root, EventKind::PointerLeave, |app: &mut Tern, _| leave(app));
	// Highlight fenced code without resolving images from server content.
	let mut fills = Vec::new();
	Builder::new(ui, &Hooks::default(), &mut fills)
		.build(r.body, &stencil_markdown::parse(markdown, &Default::default()));
	if !fills.is_empty() {
		ui.set_state(r.body, fills);
	}

	// Measure at the card's natural width before choosing a side. Prefer
	// above when it fits; a longer document gets the side with more room.
	let size = ui.rect(r.root);
	let z = ui.zoom_of(r.root);
	let edge = z.window(8.0);
	let gfx::Size { w, h } = ui.viewport;
	let left = anchor.x.min(w - edge - size.w).max(edge);
	let top = anchor.y + anchor.h + GAP;
	let above = anchor.y - GAP - edge;
	let below = h - edge - top;
	let (side, inset, room) = if above >= size.h.min(z.window(MAX_HEIGHT)) || above >= below {
		(P::Bottom, h - anchor.y + GAP, above)
	} else {
		(P::Top, top, below)
	};
	ui.style(r.root)
		.set(P::Left, z.local(left))
		.set(side, z.local(inset))
		.set(P::MaxHeight, z.local(room).clamp(0.0, MAX_HEIGHT));
	Active { block, anchor, body: Body::Card { root: r.root, leave: None } }
}

#[cfg(test)]
mod tests {
	use stencil_ui::{InputEvent, Pointer, ScrollPhase, run_callbacks};

	use super::*;
	use crate::{session::Session, settings::Settings};

	#[test]
	fn documentation_stays_open_across_the_gap_and_scrolls_without_reopening() {
		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		app.ui.set_viewport(640.0, 400.0, 1.0);
		let anchor = gfx::Rect::new(584.0, 335.0, 40.0, 18.0);
		let markdown =
			format!("```rust\nv: &Rc<str>\n```\n\n---\n\n{}", "**Size**: `8`\n\n".repeat(40));
		app.files.lsp.hover.active = Some(card(&mut app.ui, 1, anchor, &markdown));
		app.ui.update(0.0);
		let root = app.ui.query_all(".lsp-hover").unwrap()[0];
		let rect = app.ui.rect(root);
		assert!(rect.bottom() <= anchor.y && rect.y >= 0.0 && rect.right() <= 640.0, "{rect:?}");
		assert!(!app.ui.query_all(".lsp-hover pre code").unwrap().is_empty());
		assert!(!app.ui.query_all(".lsp-hover strong").unwrap().is_empty());
		let advance = |app: &mut Tern, ms| {
			app.ui.update(ms);
			run_callbacks(app);
		};
		let point = rect.center();
		let move_to = |app: &mut Tern, p: gfx::Vec2| {
			Ui::handle_input(app, InputEvent::PointerMove {
				x:       p.x,
				y:       p.y,
				pointer: Pointer::MOUSE,
				mods:    Default::default(),
			});
		};
		moved(&mut app, 1, Some(anchor.center()));
		moved(&mut app, 1, None);
		advance(&mut app, 60.0);
		move_to(&mut app, point);
		advance(&mut app, 500.0);
		assert!(app.ui.contains(root));
		Ui::handle_input(&mut app, InputEvent::Wheel {
			x:        point.x,
			y:        point.y,
			dx:       0.0,
			dy:       80.0,
			precise:  true,
			phase:    ScrollPhase::Changed,
			momentum: ScrollPhase::None,
			mods:     Default::default(),
		});
		advance(&mut app, 550.0);
		assert!(app.ui.node(root).scroll.y > 0.0);
		move_to(&mut app, anchor.center());
		moved(&mut app, 1, Some(anchor.center()));
		advance(&mut app, 1100.0);
		assert!(app.ui.contains(root) && app.ui.node(root).scroll.y > 0.0);
		moved(&mut app, 1, None);
		advance(&mut app, 1500.0);
		assert!(!app.ui.contains(root));
	}
}
