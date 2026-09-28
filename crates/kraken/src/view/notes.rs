//! Notifications: new notes flash as the kit's level toasts, and the bell
//! opens the log.

use stencil_icons::Icon;
use stencil_kit::ToastLevel;
use stencil_ui::{Event, NodeId, Tag, ui};

use super::{Kraken, fmt};
use crate::session::notes::{Level, Note};

/// The bell popover, when open.
#[derive(Clone, Copy, Debug, Default)]
pub struct NotesView {
	/// The `.pop.notes-pop` element.
	pop: Option<NodeId>,
}

/// Nothing to mount up front.
pub const fn mount(_app: &mut Kraken) {}

/// Flashes fresh notes.
pub fn sync(app: &mut Kraken) {
	let fresh = app.session.notes.take_fresh();
	if let Some(note) = fresh.last() {
		toast(app, note);
	}
	if let Some(pop) = app.notes.pop
		&& app.ui.contains(pop)
	{
		fill(app, pop);
	}
}

/// Shows `note` as the toast, replacing any other.
fn toast(app: &mut Kraken, note: &Note) {
	let level = match note.level {
		Level::Success => ToastLevel::Success,
		Level::Info => ToastLevel::Info,
		Level::Error => ToastLevel::Error,
	};
	stencil_kit::toast_level(&mut app.ui, level, &note.text, &note.sub);
}

/// Opens or closes the bell list under the bell button.
pub fn toggle(app: &mut Kraken, ev: &mut Event) {
	if close(app) {
		return;
	}
	super::menus::close(app);
	let r = app.ui.rect(ev.current);
	let body = app.ui.body();
	let pop = app.ui.create(Tag::Div);
	app.ui.add_class(pop, "pop");
	app.ui.add_class(pop, "notes-pop");
	let right = app.ui.viewport[0] - (r.x + r.w);
	app.ui
		.set_style_prop(pop, "right", &format!("{}px", right.max(8.0)));
	app.ui
		.set_style_prop(pop, "top", &format!("{}px", r.y + r.h + 6.0));
	app.ui.append(body, pop);
	app.notes.pop = Some(pop);
	app.session.notes.read();
	fill(app, pop);
	ev.stop();
	app.render();
}

/// Closes the bell list; returns whether it was open.
pub fn close(app: &mut Kraken) -> bool {
	match app.notes.pop.take() {
		Some(pop) if app.ui.contains(pop) => {
			app.ui.remove(pop);
			true
		},
		_ => false,
	}
}

/// The open bell list (for outside-click checks).
pub const fn open_root(app: &Kraken) -> Option<NodeId> {
	app.notes.pop
}

/// Rebuilds the bell list's rows.
fn fill(app: &mut Kraken, pop: NodeId) {
	let now = fmt::now();
	let notes: Vec<Note> = app
		.session
		.notes
		.list
		.iter()
		.rev()
		.take(40)
		.cloned()
		.collect();
	let ui = &mut app.ui;
	ui.clear_children(pop);
	ui!(ui, pop =>
		<div class="np-head">
			"Notifications"
			<button class="act" on:click={|app: &mut Kraken, ev| {
				app.session.notes.list.clear();
				ev.stop();
				app.render();
			}}>"Clear"</button>
		</div>
	);
	if notes.is_empty() {
		ui!(ui, pop => <div class="np-empty">"Nothing yet: operations, fetches and errors show up here."</div>);
		return;
	}
	let list = ui!(ui, pop => <div class="np-list"/>).root;
	for note in notes {
		let icon = match note.level {
			Level::Success => Icon::Check,
			Level::Info => Icon::Info,
			Level::Error => Icon::Warn,
		};
		let class = match note.level {
			Level::Success => "ok",
			Level::Info => "info",
			Level::Error => "err",
		};
		let row = ui!(ui, list =>
			<div class="np-row">
				<span ref=ic class="np-ic">{icon}</span>
				<div class="np-main">
					<div class="np-t">{note.text.clone()}</div>
					if !note.sub.is_empty() { <div class="np-s mono">{note.sub.clone()}</div> }
				</div>
				<span class="np-age mono">{fmt::ago(note.time, now)}</span>
			</div>
		);
		ui.add_class(row.ic, class);
	}
}
