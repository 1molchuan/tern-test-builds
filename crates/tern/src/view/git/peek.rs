//! Commit peek: a glass card anchored under a git block's graph row.
//!
//! It shows the commit's author, date, subject, first body line, refs and
//! full SHA. A force click on the row (or one of its ref chips) opens it,
//! and so does Space on the selected commit; Esc, Space again or a press
//! outside closes it. One peek is open in the window at a time.

use stencil_ui::{NodeId, css::Property as P, ui};

use super::{commit_row, fmt, ref_label};
use crate::view::Tern;

/// Gap between the card and the viewport edge (px).
const EDGE: f32 = 8.0;
/// Gap between the card and its row (px).
const GAP: f32 = 4.0;

/// The open peek.
#[derive(Clone, Copy, Debug, Default)]
pub struct PeekView {
	/// The `.pop.gb-peek` card.
	pop: Option<NodeId>,
}

/// Opens the peek for commit `commit` of git block `id` under `row`, its
/// left edge near viewport `x`; false when the commit is not loaded.
///
/// Replaces any open peek or menu. Input outside it closes it
/// ([`stencil_ui::Ui::light_dismiss`]).
pub fn open(app: &mut Tern, id: u64, commit: &str, row: NodeId, x: f32) -> bool {
	let _span = tracing::trace_span!("git_peek", id).entered();
	let Some(c) =
		super::repo(app, id).and_then(|r| r.snap.commits.iter().find(|c| c.id == commit).cloned())
	else {
		return false;
	};
	close(app);
	crate::view::menus::close(app);
	let body = app.ui.body();
	let ui = &mut app.ui;
	let r = ui!(ui, body =>
		<div class="pop gb-peek" role="dialog" aria-label={format!("Commit {}", c.short())}>
			<div class="kpk-head">
				<span ref=av class="kpk-av"/>
				<div class="kpk-who">
					<span class="nm">{c.author.clone()}</span>
					<span class="em">{c.email.clone()}</span>
				</div>
				<span class="kpk-date">{fmt::date(c.time)}</span>
			</div>
			<div ref=subject class="kpk-subj"/>
			<div ref=sum class="kpk-sum">{c.summary.clone()}</div>
			<div ref=refs class="kpk-refs"/>
			<div class="kpk-foot">
				<span class="kpk-sha">{c.id.clone()}</span>
				<span ref=local class="kpk-local">"Not pushed"</span>
			</div>
		</div>
	);
	if c.summary.is_empty() {
		ui.remove(r.sum);
	}
	if !c.local {
		ui.remove(r.local);
	}
	if c.refs.is_empty() {
		ui.remove(r.refs);
	}
	for label in &c.refs {
		ref_label::mount(app, r.refs, label, ref_label::Style::Peek);
	}
	commit_row::fill(app, &c, commit_row::Slots {
		subject:      r.subject,
		sha:          None,
		avatar:       r.av,
		avatar_class: "lg",
	});
	place(app, r.root, row, x);
	app.git.peek.pop = Some(r.root);
	app.ui.light_dismiss(r.root, None, |app: &mut Tern| {
		close(app);
	});
	true
}

/// Positions `pop` under `row` (above it when there is no room below),
/// starting at `x`, kept on screen.
fn place(app: &mut Tern, pop: NodeId, row: NodeId, x: f32) {
	// Measured by its box: its bounding rect is still scaled down by the
	// opening animation.
	let anchor = app.ui.rect(row);
	app.ui.rect(pop);
	let size = app.ui.box_size(pop);
	let (w, h) = (size.w, size.h);
	let (vw, vh) = (app.ui.viewport.w, app.ui.viewport.h);
	let left = (x - 24.0).min(vw - w - EDGE).max(EDGE);
	let below = anchor.y + anchor.h + GAP;
	let top = if below + h > vh - EDGE {
		(anchor.y - GAP - h).max(EDGE)
	} else {
		below
	};
	app.ui.toggle_class(pop, "above", top < anchor.y);
	// Window px, in the card's zoomed px (`--tn-zoom`).
	let z = app.ui.zoom_of(pop);
	app.ui
		.style(pop)
		.set(P::Left, z.local(left))
		.set(P::Top, z.local(top));
}

/// Closes the peek; returns whether it was open.
pub fn close(app: &mut Tern) -> bool {
	match app.git.peek.pop.take() {
		Some(pop) if app.ui.contains(pop) => {
			app.ui.remove(pop);
			true
		},
		_ => false,
	}
}

/// The open peek.
pub const fn root(app: &Tern) -> Option<NodeId> {
	app.git.peek.pop
}
