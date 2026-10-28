//! Native shell completion (protocol: [`stencil_term::completion`]).
//!
//! The focused pane's shell sends its Tab candidates (`cmp;q`); the session
//! acks them and queues them ([`Completing`]), and this popover shows them
//! under the terminal cursor (over it when there is no room below), the
//! words' first column lined up with the word being completed. Rows carry
//! an icon by kind (a file's by its name), the word in mono with its fuzzy
//! hits tinted and the parent of a path dim, and the description muted on
//! the right; several groups get headings. Unfiltered, the rows are listed
//! as the shell would list them: its groups in turn, a sorted group's words
//! in order. Keys stay here while it is open:
//! the filter field under its head takes focus.
//!
//! | keys | action |
//! |---|---|
//! | ↑ ↓, ⌃P ⌃N | move |
//! | ⇥, ⇧⇥ | show the selected candidate in the line (⇧⇥: the one before), or move |
//! | ⇞ ⇟ | move a page (stopping at the ends) |
//! | ↵, → | accept (`cmp;pick`) |
//! | Esc, ⌃G | dismiss (`cmp;none`) |
//! | letters, ⌫ | edit the filter; ⌫ on an empty one dismisses, then erases on the line |
//! | ⌃W | clear the filter |
//!
//! Tab completes into the line, as in a shell's own menu, when the shell's
//! widget can show a candidate there while the list is open
//! ([`Request::inline`]; zsh's): the selected candidate goes in (`cmp;sel`)
//! and focus goes back to the pane. From then on ⇥ ⇧⇥ ↑ ↓ ⌃N ⌃P ⇞ ⇟ move
//! with the line following, Esc and ⌃G dismiss (the line goes back), and
//! any other key picks the candidate shown and goes on to the shell: ↵
//! runs the line, Space starts the next word, a letter types on. Without
//! it Tab moves.
//!
//! Hover selects (not while a candidate shows in the line), a click
//! accepts, the wheel scrolls, input outside dismisses. Every reply
//! carries `q`, the word as the user left it (the request's prefix and
//! what they typed), so dismissing never loses typing. The popover closes
//! without a reply when the shell moves on (a command starts or finishes,
//! or its widget stops waiting, `cmp;end`), the pane's program ends or the
//! pane closes, or a new request replaces it; it dismisses (replying, so
//! the shell unblocks) when focus leaves the pane or the window. Input
//! outside or focus leaving keeps a candidate shown in the line (it is
//! picked).
//!
//! A shell sends at most 2000 candidates (`more` when it had others). The
//! filter then asks its widget, when it can (`finds`), for all those it
//! matches (`cmp;find`), one ask at a time, and the rows switch to its
//! answer (`cmp;found`) when it comes; a narrower filter asks again only
//! when that answer was cut short too.
//!
//! No preview panel: Quick Look peeks at file blocks in their own overlay,
//! which a popover cannot host.

use std::cmp::Ordering;

use stencil_files::sort::natural_cmp;
use stencil_icons::{Entry, Icon};
use stencil_kit::fuzzy::fuzzy;
use stencil_term::completion::{self, Found, Item, ItemKind, Request};
use stencil_ui::{
	Component, Event, EventKind, InlineStyle, Key, Modifiers, NodeId, ScrollBlock, Ui,
	css::Property as P, ui,
};

use super::{Tern, palette::mark_hits};
use crate::session::Completing;

/// Most rows listed at once; the rest are a filter away.
const LIMIT: usize = 200;

/// From the popover's left edge to its words' first column (the sheet's
/// px, times the zoom in window px): the list's padding, the row's, the
/// icon and the gap after it (`styles/complete.css`).
const WORD_INSET: f32 = 36.0;

/// Between the cursor's cell and the popover (the sheet's px).
const GAP: f32 = 4.0;

/// The popover keeps this far from the window's edges (px).
const EDGE: f32 = 8.0;

/// The macOS key codes of the modifier keys, `kVK_RightCommand` to
/// `kVK_Function` (as `super::keys` reads them): pressed alone they type
/// nothing.
const MODIFIER_KEYS: std::ops::RangeInclusive<u16> = 0x36..=0x3f;

/// The mounted popover and the request it shows.
#[derive(Default)]
pub struct Complete {
	/// `#cmp`, the glass card; `[hidden]` while closed.
	root:   NodeId,
	/// The word being completed, before the filter.
	prefix: NodeId,
	/// The filter field.
	input:  NodeId,
	/// How many candidates match (rolls as the filter narrows or widens).
	found:  NodeId,
	/// ` of 48` after `found` while a filter narrows them, else empty.
	of:     NodeId,
	/// The scrolling rows.
	list:   NodeId,
	/// The open request (`None`: closed).
	open:   Option<Open>,
}

/// An open popover.
struct Open {
	/// The pane whose shell asked.
	pane:      u64,
	/// What it asked with, the candidates the shell found for `found_for`
	/// in place of its own.
	request:   Request,
	/// How many candidates the request carried (the count after `of`).
	total:     usize,
	/// The filter the candidates in `request` are for (empty: the shell's
	/// first list).
	found_for: String,
	/// Whether a [`completion::find`] waits for its answer.
	finding:   bool,
	/// The rows shown, in order.
	hits:      Vec<Hit>,
	/// `.tn-cmp-row`s, parallel to `hits`.
	rows:      Vec<NodeId>,
	/// The selected row.
	sel:       usize,
	/// Whether the selected candidate shows in the shell's line (the user
	/// tabbed to it): keys go to the pane, [`shown_key`] keeps those that
	/// move.
	shown:     bool,
}

/// A candidate the filter matches.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Hit {
	/// Its index in the request's items.
	item: usize,
	/// Matched char indices into its word.
	word: Vec<usize>,
	/// Matched char indices into its description (when only it matched).
	desc: Vec<usize>,
}

/// What a key does while the popover is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
	/// Move the selection this many rows (wrapping).
	Move(isize),
	/// Move the selection a page down (`true`) or up, stopping at the ends.
	Page(bool),
	/// Move the selection this many rows (wrapping) and show its candidate
	/// in the shell's line, keys going to the pane from now on.
	Show(isize),
	/// Pick the selected candidate.
	Accept,
	/// Close, keeping what was typed.
	Dismiss,
	/// Dismiss, then erase a character on the shell's line (⌫ on an empty
	/// filter).
	Erase,
	/// Empty the filter.
	Clear,
}

/// Mounts the hidden popover into `<body>`.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div id="cmp" class="tn-cmp" role="dialog" aria-label="Completions" hidden
			on:pointerdown={keep_focus}>
			<div class="tn-cmp-q">
				<i:search/>
				<span ref=prefix class="tn-cmp-pre"/>
				<input ref=input autocomplete="off" spellcheck="false" aria-label="Filter completions"
					on:input={|app: &mut Tern, _| narrow(app)}
					on:keydown={keydown}/>
				<span class="tn-cmp-n"><span ref=found/><span ref=of/></span>
			</div>
			<div ref=list class="tn-cmp-list" role="listbox" aria-label="Completions"></div>
		</div>
	);
	ui.on_capture(body, EventKind::KeyDown, shown_key);
	app.complete = Complete {
		root:   r.root,
		prefix: r.prefix,
		input:  r.input,
		found:  r.found,
		of:     r.of,
		list:   r.list,
		open:   None,
	};
}

/// Whether the popover shows.
pub const fn is_open(app: &Tern) -> bool {
	app.complete.open.is_some()
}

/// Whether the popover shows and its rows are the shell's for the filter:
/// no [`completion::find`] waits for its answer (the `completing` scenario
/// op).
pub const fn is_settled(app: &Tern) -> bool {
	matches!(&app.complete.open, Some(o) if !o.finding)
}

/// Applies the session's completion traffic, then closes a popover whose
/// pane is gone or ended and leaves one whose pane lost focus ([`leave`]).
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("completion_sync").entered();
	for event in std::mem::take(&mut app.session.completions) {
		match event {
			Completing::Asked { pane, request } => open(app, pane, request),
			Completing::Moved(pane) => {
				if app.complete.open.as_ref().is_some_and(|o| o.pane == pane) {
					close(app);
				}
			},
			Completing::Found { pane, found } => fill(app, pane, found),
			Completing::Ended { pane, id } => {
				if app
					.complete
					.open
					.as_ref()
					.is_some_and(|o| o.pane == pane && o.request.id == id)
				{
					close(app);
				}
			},
		}
	}
	let Some(pane) = app.complete.open.as_ref().map(|o| o.pane) else {
		return;
	};
	if app.session.pane(pane).is_none_or(|p| p.term.is_none()) {
		close(app);
	} else if app.session.focus_id() != Some(pane) || !app.session.window_focused {
		leave(app);
	}
}

/// Closes as the user turns elsewhere (input outside the popover, focus
/// leaving): a candidate shown in the line stays there (picked), else
/// nothing was picked.
fn leave(app: &mut Tern) {
	match &app.complete.open {
		Some(o) if o.shown => {
			let sel = o.sel;
			accept(app, sel);
		},
		Some(_) => dismiss(app),
		None => {},
	}
}

/// Shows `request` from pane `pane`'s shell, replacing an open popover (its
/// widget asked again, so it waits no more). Input outside it leaves it
/// ([`leave`]).
fn open(app: &mut Tern, pane: u64, request: Request) {
	let c = &app.complete;
	let (root, prefix, input) = (c.root, c.prefix, c.input);
	let ui = &mut app.ui;
	ui.set_text(prefix, &request.prefix);
	ui.set_input_value(input, "");
	ui.set_style(root, "");
	ui.remove_attr(root, "hidden");
	ui.light_dismiss(root, None, leave);
	app.complete.open = Some(Open {
		pane,
		total: request.items.len(),
		request,
		found_for: String::new(),
		finding: false,
		hits: Vec::new(),
		rows: Vec::new(),
		sel: 0,
		shown: false,
	});
	render(app);
	// A new popover's count shows at once; the filter's changes roll.
	let (found, of) = (app.complete.found, app.complete.of);
	app.ui.clear_glyph_effects(found);
	app.ui.clear_glyph_effects(of);
	place(app);
	app.ui.focus(input);
}

/// Places the popover under the cursor's cell (over it when there is more
/// room above), its words lined up with the word being completed, and
/// keeps its width while the filter narrows it. Without a visible cursor it
/// floats near the top of the window. It follows the font size
/// (`super::zoom`): its sheet's px are window px over the zoom, so the
/// window px measured here are written divided by it.
fn place(app: &mut Tern) {
	let Some(o) = &app.complete.open else {
		return;
	};
	let (pane, back) = (o.pane, o.request.prefix.chars().count());
	let Tern { ui, stage, session, complete, .. } = app;
	let root = complete.root;
	let z = ui.current_zoom(root);
	let (inset, gap) = (WORD_INSET * z, GAP * z);
	let cell = session
		.pane(pane)
		.and_then(|p| p.term.as_ref())
		.and_then(|t| t.screen().cursor_cell());
	let anchor = cell.and_then(|(row, col)| {
		let start = col.saturating_sub(u16::try_from(back).unwrap_or(u16::MAX));
		stage.grid(pane)?.cell_rect(ui, row, start, 1)
	});
	// Its layout box: the rect is mid open animation (scaled down).
	let [w, h] = ui.box_size(root);
	let [vw, vh] = ui.viewport;
	let style = if let Some(r) = anchor {
		let left = (r.x - inset).min(vw - w - EDGE).max(EDGE);
		let top = r.y + r.h + gap;
		let (below, above) = (vh - EDGE - top, r.y - gap - EDGE);
		let up = h > below && above > below;
		ui.toggle_class(root, "up", up);
		if up {
			InlineStyle::new()
				.with(P::Left, left / z)
				.with(P::Bottom, (vh - r.y + gap) / z)
				.with(P::MinWidth, w / z)
				.with(P::MaxHeight, above / z)
		} else {
			InlineStyle::new()
				.with(P::Left, left / z)
				.with(P::Top, top / z)
				.with(P::MinWidth, w / z)
				.with(P::MaxHeight, below / z)
		}
	} else {
		ui.remove_class(root, "up");
		InlineStyle::new()
			.with(P::Left, ((vw - w) / 2.0).max(EDGE) / z)
			.with(P::Top, vh * 0.2 / z)
			.with(P::MinWidth, w / z)
	};
	ui.set_style(root, style);
}

/// Hides the popover without replying; focus returns to the pane.
fn close(app: &mut Tern) {
	if app.complete.open.take().is_none() {
		return;
	}
	let root = app.complete.root;
	app.ui.set_attr(root, "hidden", true);
	app.ui.blur();
	super::stage::focus_grid(app);
}

/// The word as the user left it: the request's prefix and the filter.
fn query(app: &Tern, request: &Request) -> String {
	format!("{}{}", request.prefix, app.ui.input_value(app.complete.input))
}

/// Writes `bytes` to pane `pane`'s program.
fn send(app: &mut Tern, pane: u64, bytes: &[u8]) {
	if let Some(term) = app.session.pane_mut(pane).and_then(|p| p.term.as_mut()) {
		term.write(bytes);
	}
}

/// Closes, telling the shell nothing was picked (`cmp;none`) and what the
/// word became.
fn dismiss(app: &mut Tern) {
	let Some(o) = &app.complete.open else {
		return;
	};
	let (pane, bytes) = (o.pane, completion::dismiss(o.request.id, &query(app, &o.request)));
	close(app);
	send(app, pane, &bytes);
}

/// Picks row `i` (`cmp;pick`); with no rows, dismisses.
fn accept(app: &mut Tern, i: usize) {
	let Some(o) = &app.complete.open else {
		return;
	};
	let pane = o.pane;
	let picked = o.hits.get(i).map(|h| {
		completion::pick(o.request.id, &o.request.items[h.item].word, &query(app, &o.request))
	});
	match picked {
		Some(bytes) => {
			close(app);
			send(app, pane, &bytes);
		},
		None => dismiss(app),
	}
}

/// The filter changed: asks the shell for the candidates it left out when
/// the filter needs them ([`refine`]) and rebuilds the rows meanwhile.
fn narrow(app: &mut Tern) {
	refine(app);
	render(app);
}

/// Whether candidates found for the filter `found` hold every candidate
/// `filter` matches: it is the same filter, or a narrower one (each
/// candidate it matches also matches `found`) when the shell left none out
/// (`more`).
fn covers(found: &str, more: bool, filter: &str) -> bool {
	filter == found || (!more && filter.starts_with(found))
}

/// Asks the shell for the candidates the filter matches
/// ([`completion::find`]) when those shown may lack some ([`covers`]) and
/// its widget answers ([`Request::finds`]). One ask at a time: its answer
/// ([`fill`]) asks again if the filter moved on meanwhile.
fn refine(app: &mut Tern) {
	let filter = app.ui.input_value(app.complete.input);
	let Some(o) = &mut app.complete.open else {
		return;
	};
	if !o.request.finds || o.finding || o.shown || covers(&o.found_for, o.request.more, filter) {
		return;
	}
	o.finding = true;
	let (pane, bytes) = (o.pane, completion::find(o.request.id, filter));
	send(app, pane, &bytes);
}

/// Shows the candidates pane `pane`'s shell found for a filter
/// ([`refine`]) in place of those of its request, unless one of them shows
/// in the line (the rows stay as they are).
fn fill(app: &mut Tern, pane: u64, found: Found) {
	let Some(o) = &mut app.complete.open else {
		return;
	};
	if o.pane != pane || o.request.id != found.id {
		return;
	}
	o.finding = false;
	if o.shown {
		return;
	}
	o.request.groups = found.groups;
	o.request.items = found.items;
	o.request.more = found.more;
	o.found_for = found.filter;
	narrow(app);
}

/// Rebuilds the rows for the filter; the selection goes to the first.
fn render(app: &mut Tern) {
	let _span = tracing::trace_span!("completion_render").entered();
	let filter = app.ui.input_value(app.complete.input).to_owned();
	let c = &mut app.complete;
	let (list, found_n, of) = (c.list, c.found, c.of);
	let Some(o) = &mut c.open else {
		return;
	};
	let mut hits = rank(&o.request, &filter);
	let found = hits.len();
	hits.truncate(LIMIT);
	o.sel = 0;
	let total = o.total;
	let groups = {
		let mut seen: Vec<Option<usize>> =
			hits.iter().map(|h| o.request.items[h.item].group).collect();
		seen.dedup();
		seen.len() > 1
	};
	let ui = &mut app.ui;
	ui.clear_children(list);
	let (n, rest) = if filter.is_empty() {
		(total, String::new())
	} else {
		(found, format!(" of {total}"))
	};
	ui.set_text(found_n, &n.to_string());
	ui.set_text(of, &rest);
	let mut rows = Vec::with_capacity(hits.len());
	let mut group = None;
	for (i, hit) in hits.iter().enumerate() {
		let item = &o.request.items[hit.item];
		if groups && (i == 0 || item.group != group) {
			group = item.group;
			let name = item
				.group
				.and_then(|g| o.request.groups.get(g))
				.map_or("Other", |g| heading(&g.name));
			ui!(ui, list => <div class="tn-cmp-g">{name.to_owned()}</div>);
		}
		rows.push(mount_row(ui, list, item, hit, i == 0));
	}
	if hits.is_empty() {
		let empty = if o.finding {
			"Searching…"
		} else {
			"No matches"
		};
		ui!(ui, list => <div class="tn-cmp-empty">{empty}</div>);
	} else if found > hits.len() || o.request.more {
		let more = if found > hits.len() {
			format!("{} more · type to narrow", found - hits.len())
		} else {
			String::from("The shell sent the first ones · type to narrow")
		};
		ui!(ui, list => <div class="tn-cmp-more">{more}</div>);
	}
	o.hits = hits;
	o.rows = rows;
	ui.set_scroll(list, 0.0, 0.0);
}

/// One `.tn-cmp-row`: the kind's icon, the word (a path's parent dim) and
/// the description.
fn mount_row(ui: &mut Ui<Tern>, list: NodeId, item: &Item, hit: &Hit, on: bool) -> NodeId {
	let r = ui!(ui, list =>
		<div class="tn-cmp-row" role="option" aria-selected={if on { "true" } else { "false" }}>
			<span ref=ic class="tn-cmp-ic"/>
			<span ref=word class="tn-cmp-w"/>
		</div>
	);
	Component::<Tern>::mount(icon(item), ui, r.ic);
	let split = if is_path(item.kind) {
		parent_len(&item.word)
	} else {
		0
	};
	let (parent, name) = item
		.word
		.char_indices()
		.nth(split)
		.map_or((item.word.as_str(), ""), |(at, _)| item.word.split_at(at));
	let (dim_hits, name_hits): (Vec<usize>, Vec<usize>) = hit.word.iter().partition(|&&h| h < split);
	if !parent.is_empty() {
		let dim = ui!(ui, r.word => <span class="dim"/>).root;
		mark_hits(ui, dim, parent, &dim_hits);
	}
	let name_hits: Vec<usize> = name_hits.into_iter().map(|h| h - split).collect();
	mark_hits(ui, r.word, name, &name_hits);
	if let Some(desc) = item.desc.as_deref().filter(|d| !d.is_empty()) {
		let d = ui!(ui, r.root => <span class="tn-cmp-d"/>).root;
		mark_hits(ui, d, desc, &hit.desc);
	}
	let root = r.root;
	ui.on(root, EventKind::PointerMove, move |app: &mut Tern, _| {
		// The line shows the selected candidate: only keys move it.
		if app.complete.open.as_ref().is_some_and(|o| o.shown) {
			return;
		}
		if let Some(i) = row_of(app, root) {
			select(app, i, false);
		}
	});
	ui.on(root, EventKind::Click, move |app: &mut Tern, _| {
		if let Some(i) = row_of(app, root) {
			accept(app, i);
		}
	});
	root
}

/// Row `node`'s index.
fn row_of(app: &Tern, node: NodeId) -> Option<usize> {
	app.complete
		.open
		.as_ref()?
		.rows
		.iter()
		.position(|&r| r == node)
}

/// Selects row `i` (`reveal`: scrolls it into view).
fn select(app: &mut Tern, i: usize, reveal: bool) {
	let Some(o) = &mut app.complete.open else {
		return;
	};
	if i == o.sel || i >= o.rows.len() {
		return;
	}
	let (was, now) = (o.rows[o.sel], o.rows[i]);
	o.sel = i;
	app.ui.set_attr(was, "aria-selected", "false");
	app.ui.set_attr(now, "aria-selected", "true");
	if reveal {
		app.ui.scroll_into_view(now, ScrollBlock::Nearest);
	}
}

/// Selects row `i` and shows its candidate in the shell's line
/// (`cmp;sel`); the first time, focus goes back to the pane, so keys reach
/// the shell from then on ([`shown_key`]).
fn show(app: &mut Tern, i: usize) {
	select(app, i, true);
	let Some(o) = &mut app.complete.open else {
		return;
	};
	let Some(hit) = o.hits.get(o.sel) else {
		return;
	};
	let bytes = completion::show(o.request.id, &o.request.items[hit.item].word);
	let (pane, first) = (o.pane, !o.shown);
	o.shown = true;
	send(app, pane, &bytes);
	if first {
		app.ui.blur();
		super::stage::focus_grid(app);
	}
}

/// Selects row `i`, showing it in the line when the line shows the
/// selection.
fn go(app: &mut Tern, i: usize) {
	if app.complete.open.as_ref().is_some_and(|o| o.shown) {
		show(app, i);
	} else {
		select(app, i, true);
	}
}

/// The filter's keys (see the module docs); the rest edit it.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(key) = &ev.key else {
		return;
	};
	let empty = app.ui.input_value(app.complete.input).is_empty();
	let inline = app.complete.open.as_ref().is_some_and(|o| o.request.inline);
	let mods = app.session.settings.keyboard().physical(ev.mods);
	let Some(act) = act(key, mods, empty, inline) else {
		return;
	};
	ev.prevent();
	ev.stop();
	run(app, act);
}

/// Keys while a candidate shows in the shell's line, focus in the pane:
/// those that move it ([`shown_act`]) stay here; any other picks it and
/// goes on to the shell, so ↵ runs the line and Space starts the next
/// word, as in the shell's own menu. A modifier pressed alone waits for
/// its key.
fn shown_key(app: &mut Tern, ev: &mut Event) {
	let Some(sel) = app
		.complete
		.open
		.as_ref()
		.filter(|o| o.shown)
		.map(|o| o.sel)
	else {
		return;
	};
	let Some(key) = &ev.key else {
		return;
	};
	if matches!(key, Key::Other(code) if MODIFIER_KEYS.contains(code)) {
		return;
	}
	let mods = app.session.settings.keyboard().physical(ev.mods);
	match shown_act(key, mods) {
		Some(act) => {
			ev.prevent();
			ev.stop();
			run(app, act);
		},
		None => accept(app, sel),
	}
}

/// The row `by` rows from the selected one, wrapping; `None` without rows.
fn step(app: &Tern, by: isize) -> Option<usize> {
	let o = app.complete.open.as_ref()?;
	let n = o.rows.len() as isize;
	(n > 0).then(|| (o.sel as isize + by).rem_euclid(n) as usize)
}

/// Does what a key asked for.
fn run(app: &mut Tern, act: Act) {
	match act {
		Act::Move(by) => {
			if let Some(to) = step(app, by) {
				go(app, to);
			}
		},
		Act::Show(by) => {
			if let Some(to) = step(app, by) {
				show(app, to);
			}
		},
		Act::Page(down) => {
			if let Some(o) = &app.complete.open
				&& !o.rows.is_empty()
			{
				let page = super::palette::PAGE;
				let to = if down {
					(o.sel + page).min(o.rows.len() - 1)
				} else {
					o.sel.saturating_sub(page)
				};
				go(app, to);
			}
		},
		Act::Accept => {
			let sel = app.complete.open.as_ref().map_or(0, |o| o.sel);
			accept(app, sel);
		},
		Act::Dismiss => dismiss(app),
		Act::Erase => {
			let pane = app.complete.open.as_ref().map(|o| o.pane);
			dismiss(app);
			if let Some(pane) = pane {
				send(app, pane, b"\x7f");
			}
		},
		Act::Clear => {
			let input = app.complete.input;
			app.ui.set_input_value(input, "");
			narrow(app);
		},
	}
}

/// A mouse or tablet pen press inside the popover keeps focus where it is,
/// in the filter or, while a candidate shows in the line, in the pane (rows
/// still click); a finger's (or a pen's that touches as one) is left alone,
/// so it pans the list.
fn keep_focus(app: &mut Tern, ev: &mut Event) {
	let shown = app.complete.open.as_ref().is_some_and(|o| o.shown);
	if (shown || ev.target != app.complete.input) && !app.ui.direct(ev.pointer) {
		ev.prevent();
	}
}

/// What `key` with physical `mods` ([`stencil_termview::Keyboard::physical`]:
/// `ctrl` is the Ctrl key on every host) does in the filter; `empty`: the
/// filter is empty; `inline`: the shell can show a candidate in its line
/// ([`Request::inline`]), so Tab does.
const fn act(key: &Key, mods: Modifiers, empty: bool, inline: bool) -> Option<Act> {
	let ctrl = mods.ctrl && !mods.meta && !mods.alt;
	let plain = !(mods.ctrl || mods.meta || mods.alt || mods.shift);
	Some(match key {
		Key::Up => Act::Move(-1),
		Key::Down => Act::Move(1),
		Key::Tab if inline && mods.shift => Act::Show(-1),
		Key::Tab if inline => Act::Show(0),
		Key::Tab if mods.shift => Act::Move(-1),
		Key::Tab => Act::Move(1),
		Key::Char('p') if ctrl => Act::Move(-1),
		Key::Char('n') if ctrl => Act::Move(1),
		Key::PageDown => Act::Page(true),
		Key::PageUp => Act::Page(false),
		Key::Enter => Act::Accept,
		Key::Right if plain => Act::Accept,
		Key::Escape => Act::Dismiss,
		Key::Char('g') if ctrl => Act::Dismiss,
		Key::Char('w') if ctrl => Act::Clear,
		Key::Backspace if empty && plain => Act::Erase,
		_ => return None,
	})
}

/// What `key` with physical `mods` does while a candidate shows in the
/// shell's line: move it, or dismiss; `None` for keys the shell gets.
const fn shown_act(key: &Key, mods: Modifiers) -> Option<Act> {
	let ctrl = mods.ctrl && !mods.meta && !mods.alt;
	let held = mods.ctrl || mods.meta || mods.alt;
	let plain = !(held || mods.shift);
	Some(match key {
		Key::Tab if !held && mods.shift => Act::Move(-1),
		Key::Tab if !held => Act::Move(1),
		Key::Up if plain => Act::Move(-1),
		Key::Down if plain => Act::Move(1),
		Key::Char('p') if ctrl => Act::Move(-1),
		Key::Char('n') if ctrl => Act::Move(1),
		Key::PageDown if plain => Act::Page(true),
		Key::PageUp if plain => Act::Page(false),
		Key::Escape if plain => Act::Dismiss,
		Key::Char('g') if ctrl => Act::Dismiss,
		_ => return None,
	})
}

/// A group's heading without the decoration a shell's format put around it
/// (`-- external command --`); a name that is all decoration stays whole.
fn heading(name: &str) -> &str {
	let deco = |c: char| c.is_whitespace() || matches!(c, '-' | '=' | '*' | ':');
	match name.trim_matches(deco) {
		"" => name,
		plain => plain,
	}
}

/// Each candidate's place in the list the shell would show (by index in
/// `request.items`): the groups in the order they first come, a sorted
/// group's words in natural order ignoring case, the others' (and
/// ungrouped ones) as they came.
fn listed(request: &Request) -> Vec<usize> {
	let items = &request.items;
	let mut groups: Vec<Option<usize>> = Vec::new();
	let turn: Vec<usize> = items
		.iter()
		.map(|item| {
			groups
				.iter()
				.position(|&g| g == item.group)
				.unwrap_or_else(|| {
					groups.push(item.group);
					groups.len() - 1
				})
		})
		.collect();
	let sorted = |i: usize| {
		items[i]
			.group
			.and_then(|g| request.groups.get(g))
			.is_some_and(|g| g.sorted)
	};
	let mut order: Vec<usize> = (0..items.len()).collect();
	order.sort_by(|&a, &b| {
		turn[a]
			.cmp(&turn[b])
			.then_with(|| {
				if sorted(a) {
					natural_cmp(items[a].word.as_bytes(), items[b].word.as_bytes())
				} else {
					Ordering::Equal
				}
			})
			.then(a.cmp(&b))
	});
	let mut place = vec![0; items.len()];
	for (at, &i) in order.iter().enumerate() {
		place[i] = at;
	}
	place
}

/// The candidates `filter` matches, best first within groups, the groups
/// in the order of their best candidate. Without a filter, every
/// candidate as the shell would list it ([`listed`]). Ranked in tiers:
/// words the typing continues (`prefix` + `filter`), words (or their last
/// path part) starting with the filter, other fuzzy hits in words, hits in
/// descriptions; by fuzzy score within a tier, then as listed.
fn rank(request: &Request, filter: &str) -> Vec<Hit> {
	let _span = tracing::trace_span!("completion_rank", count = request.items.len()).entered();
	let place = listed(request);
	let typed = format!("{}{filter}", request.prefix);
	let skip = request.prefix.chars().count();
	let width = filter.chars().count();
	let mut ranked: Vec<((u8, f64, usize), Hit)> = request
		.items
		.iter()
		.enumerate()
		.filter_map(|(i, item)| {
			let word = item.word.as_str();
			let at = place[i];
			if filter.is_empty() {
				return Some(((0, 0.0, at), Hit { item: i, word: Vec::new(), desc: Vec::new() }));
			}
			if starts_with(word, &typed) {
				let hits = (skip..skip + width).collect();
				return Some(((0, 0.0, at), Hit { item: i, word: hits, desc: Vec::new() }));
			}
			if let Some(m) = fuzzy(filter, word) {
				let tier = if starts_with(word, filter) || starts_with(last_part(word), filter) {
					1
				} else {
					2
				};
				return Some(((tier, -m.score, at), Hit { item: i, word: m.hits, desc: Vec::new() }));
			}
			let m = fuzzy(filter, item.desc.as_deref()?)?;
			Some(((3, -m.score, at), Hit { item: i, word: Vec::new(), desc: m.hits }))
		})
		.collect();
	ranked.sort_by(|(a, _), (b, _)| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
	let mut order: Vec<Option<usize>> = Vec::new();
	for (_, hit) in &ranked {
		let group = request.items[hit.item].group;
		if !order.contains(&group) {
			order.push(group);
		}
	}
	let mut hits: Vec<Hit> = ranked.into_iter().map(|(_, hit)| hit).collect();
	hits.sort_by_key(|h| order.iter().position(|&g| g == request.items[h.item].group));
	hits
}

/// Whether `word` starts with `start`, ignoring case.
fn starts_with(word: &str, start: &str) -> bool {
	let mut chars = word.chars().flat_map(char::to_lowercase);
	start
		.chars()
		.flat_map(char::to_lowercase)
		.all(|c| chars.next() == Some(c))
}

/// A path's last part (`src/view/` → `view/`).
fn last_part(word: &str) -> &str {
	let body = word.strip_suffix('/').unwrap_or(word);
	body.rfind('/').map_or(word, |at| &word[at + 1..])
}

/// How many chars of `word` are its parent directory (`src/view/` → 4).
fn parent_len(word: &str) -> usize {
	word[..word.len() - last_part(word).len()].chars().count()
}

/// Whether words of `kind` are paths.
const fn is_path(kind: ItemKind) -> bool {
	matches!(kind, ItemKind::File | ItemKind::Dir | ItemKind::Link | ItemKind::Exec)
}

/// A candidate's icon: a file's or folder's by its name (the Files pane's
/// icons), else its kind's.
fn icon(item: &Item) -> Icon {
	let entry = match item.kind {
		ItemKind::File => Entry::File { exec: false },
		ItemKind::Exec => Entry::File { exec: true },
		ItemKind::Dir => Entry::Folder { open: false },
		ItemKind::Link => return Icon::Link,
		ItemKind::Command => return Icon::Terminal,
		ItemKind::Builtin => return Icon::Prompt,
		ItemKind::Alias => return Icon::CornerDownRight,
		ItemKind::Function => return Icon::Code,
		ItemKind::Option => return Icon::Sliders,
		ItemKind::Value => return Icon::Hash,
		ItemKind::Branch => return Icon::Branch,
		ItemKind::Tag => return Icon::Tag,
		ItemKind::Remote => return Icon::Globe,
		ItemKind::Host => return Icon::Server,
		ItemKind::User => return Icon::User,
		ItemKind::Process => return Icon::Activity,
		ItemKind::Env => return Icon::Key,
		ItemKind::Other => return Icon::Type,
	};
	Icon::for_entry(last_part(&item.word).trim_end_matches('/'), entry)
}

#[cfg(test)]
mod tests {
	use stencil_term::completion::{Group, Item, ItemKind, Request};
	use stencil_ui::{Key, Modifiers};

	use super::{Act, act, covers, heading, rank, shown_act};

	fn item(word: &str, desc: Option<&str>, group: Option<usize>) -> Item {
		Item {
			word: word.to_owned(),
			desc: desc.map(str::to_owned),
			group,
			kind: ItemKind::Branch,
			suffix: None,
		}
	}

	fn request(prefix: &str, items: Vec<Item>, groups: &[&str]) -> Request {
		Request {
			id: 1,
			prefix: prefix.to_owned(),
			line: String::new(),
			cursor: 0,
			groups: groups
				.iter()
				.map(|g| Group { name: (*g).to_owned(), sorted: true })
				.collect(),
			items,
			more: false,
			inline: false,
			finds: false,
		}
	}

	fn words(r: &Request, filter: &str) -> Vec<String> {
		rank(r, filter)
			.into_iter()
			.map(|h| r.items[h.item].word.clone())
			.collect()
	}

	#[test]
	fn no_filter_keeps_the_shells_order_and_a_filter_ranks_continuations_then_fuzzy_then_descriptions()
	 {
		let r = request(
			"fe",
			vec![
				item("feature/lens-x", None, None),
				item("fetch-all", Some("download everything"), None),
				item("feature/lens", None, None),
				item("fe-owl", Some("the lens owl"), None),
			],
			&[],
		);
		assert_eq!(words(&r, ""), ["feature/lens-x", "fetch-all", "feature/lens", "fe-owl"]);
		// "fet" continues "fetch-all"; "t" is a fuzzy hit in the features;
		// the owl has no "t" in its word, only in its description.
		assert_eq!(words(&r, "t"), ["fetch-all", "feature/lens-x", "feature/lens", "fe-owl"]);
		assert_eq!(rank(&r, "t")[0].word, [2], "the typed char continues the prefix");
		assert_eq!(rank(&r, "t")[3].desc, [0]);
		// Last path parts starting with the filter, then a description hit.
		assert_eq!(words(&r, "lens"), ["feature/lens-x", "feature/lens", "fe-owl"]);
		assert_eq!(words(&r, "zz"), Vec::<String>::new());
	}

	#[test]
	fn groups_stay_together_ordered_by_their_best_candidate() {
		let r = request(
			"",
			vec![
				item("main", None, Some(0)),
				item("origin/lens", None, Some(1)),
				item("doctor", None, Some(0)),
				item("origin/main", None, Some(1)),
			],
			&["local branch", "remote branch"],
		);
		assert_eq!(words(&r, ""), ["doctor", "main", "origin/lens", "origin/main"]);
		// The remote branches start with "or", the local one only has it
		// scattered: the remote group leads, whole.
		assert_eq!(words(&r, "or"), ["origin/lens", "origin/main", "doctor"]);
		// A continued word beats a last path part starting alike.
		assert_eq!(words(&r, "ma"), ["main", "origin/main"]);
	}

	#[test]
	fn sorted_groups_list_by_word_and_unsorted_ones_as_the_shell_sent_them() {
		let mut r = request(
			"l",
			vec![
				item("libnetcfg5.34", None, Some(0)),
				item("lzless", None, Some(0)),
				item("Lake", None, Some(0)),
				item("lame10", None, Some(0)),
				item("lame9", None, Some(0)),
				item("ls-last", None, Some(1)),
				item("ls-first", None, Some(1)),
			],
			&["external command", "recent"],
		);
		r.groups[1].sorted = false;
		assert_eq!(words(&r, ""), [
			"Lake",
			"lame9",
			"lame10",
			"libnetcfg5.34",
			"lzless",
			"ls-last",
			"ls-first",
		]);
		// Continuations of the typed word tie, so they keep that order,
		// sorted or as sent.
		assert_eq!(words(&r, "a"), ["Lake", "lame9", "lame10", "ls-last"]);
		assert_eq!(words(&r, "s"), ["ls-last", "ls-first", "lzless"]);
	}

	#[test]
	fn the_shell_is_asked_again_only_when_its_candidates_may_lack_some() {
		// A complete list serves every filter; a cut-short one only its own.
		assert!(covers("", false, "zq"));
		assert!(!covers("", true, "zq"));
		assert!(covers("", true, ""));
		// What a filter found serves narrower ones unless it was cut short
		// too, and never a wider or different one.
		assert!(covers("z", false, "zq"));
		assert!(!covers("z", true, "zq"));
		assert!(covers("z", true, "z"));
		assert!(!covers("zq", false, "z"));
		assert!(!covers("zq", false, ""));
		assert!(!covers("zq", false, "qz"));
	}

	#[test]
	fn headings_lose_a_formats_decoration_only() {
		assert_eq!(heading("-- external command --"), "external command");
		assert_eq!(heading("== files:"), "files");
		assert_eq!(heading("local-directories"), "local-directories");
		assert_eq!(heading("---"), "---");
	}

	#[test]
	fn keys_move_accept_dismiss_and_erase_only_on_an_empty_filter() {
		let none = Modifiers::default();
		let ctrl = Modifiers { ctrl: true, ..Modifiers::default() };
		let shift = Modifiers { shift: true, ..Modifiers::default() };
		assert_eq!(act(&Key::Tab, none, false, false), Some(Act::Move(1)));
		assert_eq!(act(&Key::Tab, shift, false, false), Some(Act::Move(-1)));
		assert_eq!(act(&Key::Char('p'), ctrl, false, false), Some(Act::Move(-1)));
		assert_eq!(act(&Key::Char('p'), none, false, false), None, "a letter edits the filter");
		assert_eq!(act(&Key::Right, none, false, false), Some(Act::Accept));
		assert_eq!(act(&Key::Right, shift, false, false), None, "⇧→ selects in the field");
		assert_eq!(act(&Key::Char('g'), ctrl, true, false), Some(Act::Dismiss));
		assert_eq!(act(&Key::Char('w'), ctrl, false, false), Some(Act::Clear));
		assert_eq!(act(&Key::Backspace, none, true, false), Some(Act::Erase));
		assert_eq!(act(&Key::Backspace, none, false, false), None, "⌫ edits a non-empty filter");
	}

	#[test]
	fn tab_shows_the_candidate_in_a_line_that_can_and_then_only_moving_keys_stay() {
		let none = Modifiers::default();
		let ctrl = Modifiers { ctrl: true, ..Modifiers::default() };
		let shift = Modifiers { shift: true, ..Modifiers::default() };
		let cmd = Modifiers { meta: true, ..Modifiers::default() };
		// The first ⇥ shows the selected candidate, ⇧⇥ the one before it;
		// ↓ still only moves in the list and ↵ still only picks.
		assert_eq!(act(&Key::Tab, none, false, true), Some(Act::Show(0)));
		assert_eq!(act(&Key::Tab, shift, false, true), Some(Act::Show(-1)));
		assert_eq!(act(&Key::Down, none, false, true), Some(Act::Move(1)));
		assert_eq!(act(&Key::Enter, none, false, true), Some(Act::Accept));
		// Shown: moving keys and Esc stay with the list.
		assert_eq!(shown_act(&Key::Tab, none), Some(Act::Move(1)));
		assert_eq!(shown_act(&Key::Tab, shift), Some(Act::Move(-1)));
		assert_eq!(shown_act(&Key::Up, none), Some(Act::Move(-1)));
		assert_eq!(shown_act(&Key::Char('n'), ctrl), Some(Act::Move(1)));
		assert_eq!(shown_act(&Key::PageDown, none), Some(Act::Page(true)));
		assert_eq!(shown_act(&Key::Escape, none), Some(Act::Dismiss));
		// The rest go to the shell: the line runs, the next word starts,
		// typing goes on, the app's chords still work.
		assert_eq!(shown_act(&Key::Enter, none), None);
		assert_eq!(shown_act(&Key::Space, none), None);
		assert_eq!(shown_act(&Key::Char('x'), none), None);
		assert_eq!(shown_act(&Key::Backspace, none), None);
		assert_eq!(shown_act(&Key::Right, none), None);
		assert_eq!(shown_act(&Key::Tab, ctrl), None);
		assert_eq!(shown_act(&Key::Down, cmd), None);
	}
}
