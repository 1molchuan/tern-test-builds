//! The find bar: search a pane's scrollback.
//!
//! A glass bar over the focused pane's top-right corner marks every
//! case-insensitive match in its scrollback and screen (the grid draws marks
//! as a highlight), counts them, and jumps between the lines holding them
//! (↵ older, ⇧↵ newer). Esc or closing clears the marks; the query is kept
//! for the next ⌘F.

use stencil_term::Marker;
use stencil_ui::{Event, Key, NodeId, ui};

use super::Tern;
use crate::layout::Rect;

/// The mounted find bar and its state.
#[derive(Default)]
pub struct Find {
	/// `.tn-find`; `[hidden]` while closed.
	root:  NodeId,
	/// The query field.
	input: NodeId,
	/// Match count.
	count: NodeId,
	/// The pane searched, while open.
	pane:  Option<u64>,
	/// Matches of the current query.
	hits:  usize,
}

/// Mounts the hidden bar into the stage (its panes' coordinates, whatever
/// the layout keeps above them).
pub fn mount(app: &mut Tern) {
	let stage = app.stage.root();
	let ui = &mut app.ui;
	let r = ui!(ui, stage =>
		<div class="tn-find" role="search" hidden>
			<i:search/>
			<input ref=input class="tn-find-in" placeholder="Find in scrollback" spellcheck="false" autocomplete="off"
				on:input={|app: &mut Tern, _| apply(app)}
				on:keydown={keydown}/>
			<span ref=count class="tn-find-n"/>
			<button class="icon-btn" title="Older match  ↵" aria-label="Older match"
				on:click={|app: &mut Tern, _| step(app, true)}><i:chev-up/></button>
			<button class="icon-btn" title="Newer match  ⇧↵" aria-label="Newer match"
				on:click={|app: &mut Tern, _| step(app, false)}><i:chev/></button>
			<button class="icon-btn" title="Close  esc" aria-label="Close find"
				on:click={|app: &mut Tern, _| close(app)}><i:x/></button>
		</div>
	);
	app.find = Find { root: r.root, input: r.input, count: r.count, pane: None, hits: 0 };
}

/// Opens the bar on the focused pane (moves it there when open on
/// another) and focuses the query.
pub fn open(app: &mut Tern) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	super::menus::close(app);
	if let Some(old) = app.find.pane.filter(|&p| p != id) {
		unmark(app, old);
	}
	app.find.pane = Some(id);
	let (root, input) = (app.find.root, app.find.input);
	app.ui.remove_attr(root, "hidden");
	sync(app);
	app.ui.focus(input);
	apply(app);
}

/// Closes the bar and clears the marks.
pub fn close(app: &mut Tern) {
	let Some(id) = app.find.pane.take() else {
		return;
	};
	unmark(app, id);
	let root = app.find.root;
	app.ui.set_attr(root, "hidden", true);
	app.render();
}

/// Whether the bar is open.
pub const fn is_open(app: &Tern) -> bool {
	app.find.pane.is_some()
}

/// Whether the query field has keyboard focus.
pub fn has_focus(app: &Tern) -> bool {
	is_open(app) && app.ui.focused() == Some(app.find.input)
}

/// The query and match count (automation state).
pub fn state(app: &Tern) -> Option<(String, usize)> {
	app.find
		.pane
		.map(|_| (app.ui.input_value(app.find.input).to_owned(), app.find.hits))
}

/// Types `query` into the open bar (automation).
pub fn set_query(app: &mut Tern, query: &str) {
	let input = app.find.input;
	app.ui.set_input_value(input, query);
	apply(app);
}

/// Keeps the bar at its pane's top-right corner; closes it when the pane is
/// gone or no longer visible.
pub fn sync(app: &mut Tern) {
	let Some(id) = app.find.pane else {
		return;
	};
	let rect = app.session.tab().and_then(|t| {
		if t.zoomed {
			return (t.focus == id).then_some(Rect::FULL);
		}
		t.root.layout(Rect::FULL).0.into_iter().find(|(p, _)| *p == id).map(|(_, r)| r)
	});
	let root = app.find.root;
	let Some(r) = rect else {
		app.find.pane = None;
		unmark(app, id);
		app.ui.set_attr(root, "hidden", true);
		return;
	};
	let right = (1.0 - r.x - r.w) * 100.0;
	let top = r.y * 100.0;
	app.ui.set_style(root, format!("right:calc({right}% + 12px);top:calc({top}% + 10px)").as_str());
	let multi = app.session.tab().is_some_and(|t| t.visible().len() > 1);
	app.ui.toggle_class(root, "below-head", multi);
}

/// Clears pane `id`'s marks.
fn unmark(app: &mut Tern, id: u64) {
	if let Some(term) = app.session.pane_mut(id).and_then(|p| p.term.as_mut()) {
		term.screen_mut().set_marker(None);
	}
}

/// Marks the query in the pane and counts the matches.
fn apply(app: &mut Tern) {
	let Some(id) = app.find.pane else {
		return;
	};
	let query = app.ui.input_value(app.find.input).to_owned();
	let marker = (!query.is_empty())
		.then(|| Marker::itext(&query, 1).ok())
		.flatten();
	let hits = app
		.session
		.pane_mut(id)
		.and_then(|p| p.term.as_mut())
		.map_or(0, |term| {
			let screen = term.screen_mut();
			screen.set_marker(marker);
			screen.marker_matches()
		});
	app.find.hits = hits;
	let text = match (query.is_empty(), hits) {
		(true, _) => String::new(),
		(false, 0) => String::from("No matches"),
		(false, 1) => String::from("1 match"),
		(false, n) => format!("{n} matches"),
	};
	let (root, count) = (app.find.root, app.find.count);
	app.ui.set_text(count, &text);
	app.ui.toggle_class(root, "none", !query.is_empty() && hits == 0);
	redraw(app, id);
}

/// Jumps the pane's view to the next line with a match: older (`back`) or
/// newer.
pub fn step(app: &mut Tern, back: bool) {
	let Some(id) = app.find.pane else {
		return;
	};
	if let Some(term) = app.session.pane_mut(id).and_then(|p| p.term.as_mut()) {
		// Marks are computed for the text present when set: refresh them
		// for output printed since.
		let query = app.ui.input_value(app.find.input).to_owned();
		if !query.is_empty() {
			let screen = term.screen_mut();
			screen.set_marker(Marker::itext(&query, 1).ok());
			screen.scroll_to_mark(0, back);
		}
	}
	redraw(app, id);
}

/// Redraws pane `id`'s grid.
fn redraw(app: &mut Tern, id: u64) {
	let Tern { ui, session, stage, .. } = app;
	if let (Some(grid), Some(term)) =
		(stage.grid_mut(id), session.pane(id).and_then(|p| p.term.as_ref()))
	{
		grid.draw(ui, term);
	}
}

/// The query's keys: ↵ older match, ⇧↵ newer, Esc closes.
fn keydown(app: &mut Tern, ev: &mut Event) {
	match ev.key {
		Some(Key::Enter) => step(app, !ev.mods.shift),
		Some(Key::Escape) => close(app),
		_ => return,
	}
	ev.prevent();
	ev.stop();
}
