//! Notifications: new notes flash as toasts (the kit's check toast for
//! successes; info and errors stay longer with their own icon), and the
//! bell opens the log.

use stencil_icons::Icon;
use stencil_ui::{
	Event, NodeId, Tag,
	anim::{Fill, KeyframeSpec, Timing},
	css::Property,
	ui,
};

use super::{Kraken, fmt};
use crate::session::notes::{Level, Note};

/// How long an info or error toast stays (ms).
const LONG_TOAST_MS: f64 = 5200.0;
/// Toast fade-out (ms).
const FADE_MS: f64 = 260.0;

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
	if note.level == Level::Success {
		stencil_kit::toast(&mut app.ui, &note.text, &note.sub);
		return;
	}
	let ui = &mut app.ui;
	let body = ui.body();
	for n in ui.children(body).to_vec() {
		if ui.has_class(n, "toast") {
			ui.remove(n);
		}
	}
	let icon = if note.level == Level::Error { Icon::Warn } else { Icon::Info };
	let sub: String = note.sub.lines().next().unwrap_or_default().chars().take(120).collect();
	let root = ui!(ui, body =>
		<div class="toast" class:err={note.level == Level::Error} class:info={note.level == Level::Info}>
			{icon}<span>{note.text.clone()}</span><span class="mono">{sub}</span>
		</div>
	)
	.root;
	ui.after(LONG_TOAST_MS, move |app: &mut Kraken| {
		let ui = &mut app.ui;
		if !ui.contains(root) {
			return;
		}
		let frames = vec![
			KeyframeSpec { offset: None, easing: None, props: vec![(Property::Opacity, "1".to_owned())] },
			KeyframeSpec {
				offset: None,
				easing: None,
				props:  vec![
					(Property::Opacity, "0".to_owned()),
					(Property::Transform, "translate(-50%,6px)".to_owned()),
				],
			},
		];
		let anim = ui.animate(root, frames, Timing { duration: FADE_MS, fill: Fill::Forwards, ..Timing::default() });
		ui.on_finish(anim, move |app: &mut Kraken| {
			if app.ui.contains(root) {
				app.ui.remove(root);
			}
		});
	});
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
	app.ui.set_style_prop(pop, "right", &format!("{}px", right.max(8.0)));
	app.ui.set_style_prop(pop, "top", &format!("{}px", r.y + r.h + 6.0));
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
	let notes: Vec<Note> = app.session.notes.list.iter().rev().take(40).cloned().collect();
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
