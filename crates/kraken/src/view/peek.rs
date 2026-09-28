//! Commit peek: a glass card anchored under a graph row.
//!
//! It shows the commit's author, date, subject, first body line, refs and
//! full SHA. A force click on the row (or one of its ref chips) opens it,
//! and so does Space on the selected commit; Esc, Space again or a press
//! outside closes it.

use stencil_icons::Icon;
use stencil_ui::{NodeId, ui};

use super::{Kraken, avatar, fmt};
use crate::git::model::{RefKind, RefLabel};

/// Gap between the card and the viewport edge (px).
const EDGE: f32 = 8.0;
/// Gap between the card and its row (px).
const GAP: f32 = 4.0;

/// The open peek.
#[derive(Clone, Copy, Debug, Default)]
pub struct PeekView {
	/// The `.pop.k-peek` card.
	pop: Option<NodeId>,
}

/// Opens the peek for commit `id` under `row`, its left edge near viewport
/// `x`; replaces any open peek or menu. False when `id` is not loaded.
pub fn open(app: &mut Kraken, id: &str, row: NodeId, x: f32) -> bool {
	let Some(c) = app
		.session
		.repo()
		.and_then(|r| r.snap.commits.iter().find(|c| c.id == id).cloned())
	else {
		return false;
	};
	close(app);
	super::menus::close(app);
	let body = app.ui.body();
	let ui = &mut app.ui;
	let r = ui!(ui, body =>
		<div class="pop k-peek" role="dialog" aria-label={format!("Commit {}", c.short())}>
			<div class="kpk-head">
				<span ref=av class="kpk-av"/>
				<div class="kpk-who">
					<span class="nm">{c.author.clone()}</span>
					<span class="em">{c.email.clone()}</span>
				</div>
				<span class="kpk-date">{fmt::date(c.time)}</span>
			</div>
			<div class="kpk-subj">{c.subject.clone()}</div>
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
		let (icon, class) = look(label);
		let chip = ui!(ui, r.refs => <span class="kpk-ref">{icon}<span class="nm">{name(label)}</span></span>).root;
		ui.add_class(chip, class);
	}
	avatar::mount(app, r.av, &c.author, &c.email, "lg");
	place(app, r.root, row, x);
	app.peek.pop = Some(r.root);
	true
}

/// Positions `pop` under `row` (above it when there is no room below),
/// starting at `x`, kept on screen.
fn place(app: &mut Kraken, pop: NodeId, row: NodeId, x: f32) {
	let (anchor, card) = (app.ui.rect(row), app.ui.rect(pop));
	let [vw, vh] = app.ui.viewport;
	let left = (x - 24.0).min(vw - card.w - EDGE).max(EDGE);
	let below = anchor.y + anchor.h + GAP;
	let top = if below + card.h > vh - EDGE {
		(anchor.y - GAP - card.h).max(EDGE)
	} else {
		below
	};
	app.ui.toggle_class(pop, "above", top < anchor.y);
	app.ui.set_style_prop(pop, "left", &format!("{left}px"));
	app.ui.set_style_prop(pop, "top", &format!("{top}px"));
}

/// A ref label's icon and tint class.
const fn look(label: &RefLabel) -> (Icon, &'static str) {
	match label.kind {
		RefKind::Branch if label.local && label.head => (Icon::Check, "br"),
		RefKind::Branch if label.local => (Icon::Branch, "br"),
		RefKind::Branch => (Icon::Globe, "rm"),
		RefKind::Tag => (Icon::Tag, "tg"),
		RefKind::Worktree => (Icon::Layers, "wt"),
		RefKind::Head => (Icon::Commit, "hd"),
	}
}

/// A ref label's full name (`origin/x` for a remote-only branch, `main ·
/// origin` for a local branch with remote twins).
fn name(label: &RefLabel) -> String {
	match (label.kind, label.local, label.remotes.as_slice()) {
		(RefKind::Branch, false, [remote, ..]) => format!("{remote}/{}", label.name),
		(RefKind::Branch, true, remotes) if !remotes.is_empty() => {
			format!("{} · {}", label.name, remotes.join(", "))
		},
		(RefKind::Head, ..) => String::from("HEAD"),
		_ => label.name.clone(),
	}
}

/// Closes the peek; returns whether it was open.
pub fn close(app: &mut Kraken) -> bool {
	match app.peek.pop.take() {
		Some(pop) if app.ui.contains(pop) => {
			app.ui.remove(pop);
			true
		},
		_ => false,
	}
}

/// The open peek (for outside-press checks).
pub const fn root(app: &Kraken) -> Option<NodeId> {
	app.peek.pop
}
