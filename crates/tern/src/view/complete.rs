//! Native shell completion (protocol: [`stencil_term::completion`]).
//!
//! The focused pane's shell sends its Tab candidates (`cmp;q`); the session
//! acks them and queues them ([`Completing`]), and this popover shows them
//! under the terminal cursor (over it when there is no room below), the
//! words' first column lined up with the word being completed. Rows carry
//! an icon by kind (a file's by its name), the word in mono with its fuzzy
//! hits tinted and the parent of a path dim, and the description muted on
//! the right; several groups get headings. Words leave out the directory
//! they all share with the word being completed ([`shared`]; the head
//! shows it), so `/work/src/` lists `main.rs`, not `/work/src/main.rs`,
//! and the filter matches what the rows show. Unfiltered, the rows are listed
//! as the shell would list them: its groups in turn, a sorted group's words
//! in order. Keys stay here while it is open:
//! the filter field under its head takes focus.
//!
//! | keys | action |
//! |---|---|
//! | ↑ ↓, ⌃P ⌃N | move |
//! | ⇧⇥ | move up |
//! | ⇞ ⇟ | move a page (stopping at the ends) |
//! | ⇥, ↵, → | accept (`cmp;pick`) |
//! | Esc, ⌃G | dismiss (`cmp;none`) |
//! | letters, ⌫ | edit the filter; ⌫ on an empty one dismisses, then erases on the line |
//! | ⌃W | clear the filter |
//!
//! ⇥ accepts, as an editor's completion list does, rather than cycling
//! the line through candidates as a shell's own menu does: the list never
//! stays open over a line that already holds its pick.
//!
//! Hover selects, a click accepts, the wheel scrolls, input outside
//! dismisses. Every reply carries `q`, the word as the user left it (the
//! request's prefix and what they typed), so dismissing never loses typing.
//! The popover closes without a reply when the shell moves on (a command
//! starts or finishes, or its widget stops waiting, `cmp;end`), the pane's
//! program ends or the pane closes, or a new request replaces it; it
//! dismisses (replying, so the shell unblocks) when focus leaves the pane or
//! the window.
//!
//! A shell sends at most 2000 candidates (`more` when it had others). The
//! filter then asks its widget, when it can (`finds`), for all those it
//! matches (`cmp;find`), one ask at a time, and the rows switch to its
//! answer (`cmp;found`) when it comes; a narrower filter asks again only
//! when that answer was cut short too.
//!
//! No preview panel: Quick Look peeks at file blocks in their own overlay,
//! which a popover cannot host.
//!
//! On the phone ([`super::phone::on`]) the popover is a sheet docked on the
//! key row instead ([`dock`]), full width, under the command line: a
//! grabber, `Complete fe · 8` and Done over 44pt rows, the groups headed as
//! the shell names them, the typed prefix in accent. It rises out of the
//! row, its groups' rows following 20ms apart, and sinks back into it when
//! it closes. At most four and a half rows show; the pane lifts when the
//! sheet would cover the cursor's row. ⇥ moves the selection there, as ↑ ↓
//! do (a selection tick each), ↵ or a tap inserts (a light impact), Done
//! or Esc closes; a press on the key row is input inside it.

use std::cmp::Ordering;

use stencil_effects::glyph::DocumentGlyphEffects as _;
use stencil_files::sort::natural_cmp;
use stencil_hash::HashSet;
use stencil_i18n::tr;
use stencil_icons::Entry;
use stencil_kit::{
	Completion, CompletionPointer, KeyOutcome, ListboxReveal, ListboxRow, mark_hits,
};
use stencil_math::Size;
use stencil_term::{
	BridgeCompletion,
	completion::{self, Found, Group, Item, ItemKind, Request},
};
use stencil_tern_icons::Icon;
use stencil_textbuf::fuzzy::fuzzy;
use stencil_ui::{
	Component, Event, Held, InlineStyle, Key, NodeId,
	css::Property as P,
	gfx::Rect,
	placement::{Side, place},
	ui,
};

use super::{
	Tern, phone,
	touch::{self, Haptic},
};
use crate::session::Completing;

/// Most rows listed at once; the rest are a filter away.
const LIMIT: usize = 2000;

/// From the popover's left edge to its words' first column (the sheet's
/// px, times the zoom in window px): the list's padding, the row's, the
/// icon and the gap after it (`styles/complete.css`).
const WORD_INSET: f32 = 36.0;

/// Between the cursor's cell and the popover (the sheet's px).
const GAP: f32 = 4.0;

/// The popover keeps this far from the window's edges (px).
const EDGE: f32 = 8.0;

/// The phone sheet's grabber and head over its rows (px,
/// `styles/complete.css`).
const SHEET_HEAD: f32 = 62.0;

/// How many rows the phone sheet shows at most; the rest scroll.
const SHEET_ROWS: f32 = 4.5;

/// Between the cursor's row and the phone sheet (px).
const SHEET_GAP: f32 = 6.0;

/// How long the phone sheet takes to sink into the key row (ms,
/// `styles/complete.css`).
const SINK_MS: f64 = 250.0;

/// The mounted popover and the request it shows.
#[derive(Default)]
pub struct Complete {
	/// `#cmp`, the glass card; `[hidden]` while closed.
	root:    NodeId,
	/// The word being completed, before the filter.
	prefix:  NodeId,
	/// The filter field.
	input:   NodeId,
	/// How many candidates match (rolls as the filter narrows or widens).
	found:   NodeId,
	/// ` of 48` after `found` while a filter narrows them, else empty.
	of:      NodeId,
	/// The mounted completion list.
	list:    Option<Completion<Tern>>,
	/// The open request (`None`: closed).
	open:    Option<Open>,
	/// Pending Tier 2 shell-bridge completion when Tier 1 had zero items.
	pending: Option<PendingBridge>,
	/// The pane whose body the phone sheet lifts clear of the cursor's row
	/// (`.tn-pane.cmp-lift`).
	lifted:  Option<u64>,
}

/// Where an accepted or dismissed completion writes back to.
#[derive(Clone, Copy, Debug)]
enum Sink {
	/// Legacy / raw PTY APC `cmp;` sink.
	Pty,
	/// Renderer-owned native command editor sink.
	Native { word_start: usize, cursor: usize, anchor: Rect },
}

/// A Tier 2 shell-bridge completion request waiting to open the popover once
/// candidates arrive (when Tier 1 produced zero items).
struct PendingBridge {
	pane:       u64,
	id:         u64,
	word_start: usize,
	cursor:     usize,
	anchor:     Rect,
	prefix:     String,
	line:       String,
}

/// An open popover.
struct Open {
	/// The pane whose shell asked.
	pane:      u64,
	/// Where results go (raw PTY vs native command editor).
	sink:      Sink,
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
}

/// A candidate the filter matches.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Hit {
	/// Its index in the request's items.
	item: usize,
	/// Matched char indices into its word past the shared directory
	/// ([`shared`]).
	word: Vec<usize>,
	/// Matched char indices into its description (when only it matched).
	desc: Vec<usize>,
}

/// What a key does while the popover is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
	/// Move the selection this many rows (wrapping).
	Move(isize),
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
		<div id="cmp" class="tn-cmp" role="dialog" aria-label={tr!("stage.complete.completions")} hidden
			on:pointerdown={keep_focus}>
			<div class="tn-cmp-grab" aria-hidden="true"/>
			<div class="tn-cmp-q">
				<i:search/>
				<span class="tn-cmp-title">{tr!("stage.complete.complete")}</span>
				<span ref=prefix class="tn-cmp-pre"/>
				<input ref=input autocomplete="off" spellcheck="false" aria-label={tr!("stage.complete.filter_completions")}
					on:input={|app: &mut Tern, _| narrow(app)}
					on:keydown={keydown}/>
				<span class="tn-cmp-n"><span class="tn-cmp-dot" aria-hidden="true">"·"</span><span ref=found/><span ref=of/></span>
				<button class="tn-cmp-done tp-press tp-btn"
					on:click={|app: &mut Tern, _| dismiss(app)}>{tr!("stage.complete.done")}</button>
			</div>
		</div>
	);
	app.complete = Complete {
		root:    r.root,
		prefix:  r.prefix,
		input:   r.input,
		found:   r.found,
		of:      r.of,
		list:    None,
		open:    None,
		pending: None,
		lifted:  None,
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
/// pane is gone or ended and dismisses one whose pane lost focus.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("completion_sync").entered();
	for (pane, comp) in app.session.out.take_bridge_completions() {
		merge_bridge(app, pane, comp);
	}
	for event in app.session.out.take_completions() {
		match event {
			Completing::Asked { pane, request } => open(app, pane, request),
			Completing::Moved(pane) => {
				if app
					.complete
					.pending
					.as_ref()
					.is_some_and(|p| p.pane == pane)
				{
					app.complete.pending = None;
				}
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
	if let Some(p) = &app.complete.pending
		&& (app
			.session
			.pane(p.pane)
			.is_none_or(|pane| pane.term.is_none())
			|| app.session.focus_id() != Some(p.pane)
			|| !app.session.window_focused)
	{
		app.complete.pending = None;
	}
	let Some(pane) = app.complete.open.as_ref().map(|o| o.pane) else {
		return;
	};
	if app.session.pane(pane).is_none_or(|p| p.term.is_none()) {
		close(app);
	} else if app.session.focus_id() != Some(pane) || !app.session.window_focused {
		dismiss(app);
	}
}

/// Shows `request` from pane `pane`'s native command editor, anchored at
/// `anchor` (the editor's caret rect in viewport coordinates).
pub fn open_native(
	app: &mut Tern,
	pane: u64,
	word_start: usize,
	cursor: usize,
	anchor: Rect,
	request: Request,
) {
	open_with(app, pane, request, Sink::Native { word_start, cursor, anchor });
}

/// Records a pending Tier 2 shell-bridge completion when Tier 1 returned zero
/// candidates so [`merge_bridge`] opens the popover automatically when the
/// shell answers.
#[allow(clippy::too_many_arguments, reason = "pending native completion metadata")]
pub fn register_pending(
	app: &mut Tern,
	pane: u64,
	id: u64,
	word_start: usize,
	cursor: usize,
	anchor: Rect,
	prefix: String,
	line: String,
) {
	app.complete.pending =
		Some(PendingBridge { pane, id, word_start, cursor, anchor, prefix, line });
}

/// Merges Tier 2 shell-bridge candidates (`BridgeCompletion`) into an open
/// native completion popover (or opens one if a matching pending request was
/// registered).
pub fn merge_bridge(app: &mut Tern, pane: u64, comp: BridgeCompletion) {
	let merged_open = if let Some(o) = &mut app.complete.open
		&& o.pane == pane
		&& matches!(o.sink, Sink::Native { .. })
		&& o.request.id == comp.id
	{
		merge_into_request(&mut o.request, &comp);
		o.total = o.request.items.len();
		true
	} else {
		false
	};
	if merged_open {
		render(app);
		if phone::on(app) {
			dock(app);
		}
		return;
	}
	if app
		.complete
		.pending
		.as_ref()
		.is_some_and(|p| p.pane == pane && p.id == comp.id)
	{
		let Some(pending) = app.complete.pending.take() else {
			return;
		};
		if comp.items.is_empty()
			|| app.session.focus_id() != Some(pane)
			|| !app.session.window_focused
		{
			return;
		}
		let mut request = Request {
			id:     comp.id,
			prefix: pending.prefix,
			line:   pending.line,
			cursor: pending.cursor,
			groups: Vec::new(),
			items:  Vec::new(),
			more:   false,
			finds:  false,
		};
		merge_into_request(&mut request, &comp);
		open_native(app, pane, pending.word_start, pending.cursor, pending.anchor, request);
	}
}

/// Converts a bridge item's optional kind tag to [`ItemKind`].
fn bridge_item_kind(kind: Option<&str>) -> ItemKind {
	match kind.unwrap_or_default() {
		"file" => ItemKind::File,
		"dir" => ItemKind::Dir,
		"link" => ItemKind::Link,
		"exec" => ItemKind::Exec,
		"command" => ItemKind::Command,
		"builtin" => ItemKind::Builtin,
		"alias" => ItemKind::Alias,
		"function" => ItemKind::Function,
		"option" => ItemKind::Option,
		"value" => ItemKind::Value,
		"branch" => ItemKind::Branch,
		"tag" => ItemKind::Tag,
		"remote" => ItemKind::Remote,
		"host" => ItemKind::Host,
		"user" => ItemKind::User,
		"process" => ItemKind::Process,
		"env" => ItemKind::Env,
		_ => ItemKind::Other,
	}
}

/// Appends deduplicated groups and items from `comp` into `request`.
fn merge_into_request(request: &mut Request, comp: &BridgeCompletion) {
	let mut group_map: Vec<usize> = Vec::with_capacity(comp.groups.len());
	for g in &comp.groups {
		let idx = request
			.groups
			.iter()
			.position(|existing| existing.name == g.name)
			.unwrap_or_else(|| {
				let idx = request.groups.len();
				request
					.groups
					.push(Group { name: g.name.clone(), sorted: g.sorted });
				idx
			});
		group_map.push(idx);
	}
	let mut seen: HashSet<(Option<usize>, String)> = request
		.items
		.iter()
		.map(|it| (it.group, it.word.clone()))
		.collect();
	for item in &comp.items {
		let group = item.group.and_then(|g| group_map.get(g).copied());
		if !seen.insert((group, item.word.clone())) {
			continue;
		}
		request.items.push(Item {
			word: item.word.clone(),
			desc: item.desc.clone(),
			group,
			kind: bridge_item_kind(item.kind.as_deref()),
			suffix: item.suffix.clone(),
		});
	}
	request.more |= comp.more;
}

/// Shows `request` from pane `pane`'s shell, replacing an open popover (its
/// widget asked again, so it waits no more). Input outside it dismisses it.
fn open(app: &mut Tern, pane: u64, request: Request) {
	open_with(app, pane, request, Sink::Pty);
}

fn open_with(app: &mut Tern, pane: u64, request: Request, sink: Sink) {
	app.complete.pending = None;
	let c = &app.complete;
	let (root, prefix, input) = (c.root, c.prefix, c.input);
	let ui = &mut app.ui;
	ui.set_text(prefix, &request.prefix);
	ui.set_input_value(input, "");
	ui.set_style(root, "");
	ui.remove_attr(root, "hidden");
	ui.remove_class(root, "out");
	// On a touch client the key row under the sheet types into it: input
	// there is no input outside.
	let keys = phone::client(app)
		.then(|| app.ui.query_all("#tn-ph-keys").ok())
		.flatten()
		.and_then(|n| n.first().copied());
	app.ui.light_dismiss(root, keys, dismiss);
	app.complete.open = Some(Open {
		pane,
		sink,
		total: request.items.len(),
		request,
		found_for: String::new(),
		finding: false,
		hits: Vec::new(),
	});
	render(app);
	// A new popover's count shows at once; the filter's changes roll.
	let (found, of) = (app.complete.found, app.complete.of);
	app.ui.clear_glyph_effects(found);
	app.ui.clear_glyph_effects(of);
	position(app);
	if phone::on(app) {
		app.ui.add_class(root, "rise");
		stagger(app);
	}
	app.ui.focus(input);
}

/// The phone sheet's rows rise after it by group, 20ms apart
/// (`--cmp-g`, `styles/complete.css`).
fn stagger(app: &mut Tern) {
	let Some(list) = &app.complete.list else {
		return;
	};
	let slot = list.status_slot();
	let mut group = 0_u16;
	for node in app.ui.children(slot).to_vec() {
		if app.ui.has_class(node, "cmpl-group") {
			group += 1;
		}
		app.ui
			.style(node)
			.var("--cmp-g", group.to_string().as_str());
	}
}

/// Places the popover under the cursor's cell (over it when there is more
/// room above), its words lined up with the word being completed, and
/// keeps its width while the filter narrows it. Without a visible cursor it
/// floats near the top of the window. It follows the font size
/// (`super::zoom`): its sheet's px are window px over the zoom, so the
/// window px measured here are written divided by it.
fn position(app: &mut Tern) {
	if phone::on(app) {
		dock(app);
		return;
	}
	let Some(o) = &app.complete.open else {
		return;
	};
	let (pane, back, sink) = (o.pane, o.request.prefix.chars().count(), o.sink);
	let Tern { ui, stage, session, complete, .. } = app;
	let root = complete.root;
	let z = ui.zoom_of(root);
	let anchor = match sink {
		Sink::Native { anchor, .. } => Some(anchor),
		Sink::Pty => {
			let cell = session
				.pane(pane)
				.and_then(|p| p.term.as_ref())
				.and_then(|t| t.screen().cursor_cell());
			cell.and_then(|(row, col)| {
				let start = col.saturating_sub(u16::try_from(back).unwrap_or(u16::MAX));
				stage.grid(pane)?.cell_rect(ui, row, start, 1)
			})
		},
	};
	let stencil_ui::gfx::Size { w, h } = ui.box_size(root);
	let stencil_ui::gfx::Size { w: vw, h: vh } = ui.viewport;
	let bounds = Rect::new(0.0, 0.0, vw, vh);
	let missing = anchor.is_none();
	let anchor = anchor.map_or_else(
		|| Rect::new((vw - w) / 2.0, vh * 0.2, 0.0, 0.0),
		|mut r| {
			r.x -= z.window(WORD_INSET);
			r
		},
	);
	let p = place(
		anchor,
		Size::new(w, h),
		bounds,
		if missing { 0.0 } else { z.window(GAP) },
		EDGE,
		Side::Below,
	);
	ui.toggle_class(root, "up", p.side == Side::Above);
	let style = InlineStyle::new()
		.with(P::Left, z.local(p.x))
		.with(P::MinWidth, z.local(w))
		.with(P::MaxHeight, z.local(p.max_h));
	let style = if p.side == Side::Above {
		style.with(P::Bottom, z.local(vh - (p.y + h.min(p.max_h))))
	} else {
		style.with(P::Top, z.local(p.y))
	};
	ui.set_style(root, style);
}

/// Docks the phone sheet on the key row (over the home indicator without
/// one), full width, at most [`SHEET_ROWS`] rows tall and never past the
/// top of the pane, then lifts the pane's body (`.tn-pane.cmp-lift`) as far
/// as the sheet would cover the cursor's row.
fn dock(app: &mut Tern) {
	let Some((pane, sink)) = app.complete.open.as_ref().map(|o| (o.pane, o.sink)) else {
		return;
	};
	let Tern { ui, stage, session, complete, regions, home_indicator, .. } = app;
	let root = complete.root;
	// The filter is as wide as what it holds, the count right after it.
	let typed = ui.input_value(complete.input).chars().count().max(1);
	ui.style(complete.input)
		.text(P::Width, &format!("{typed}ch"));
	let vh = ui.viewport.h;
	let panel = ui.rect(regions.panel);
	let bottom = (vh - (panel.y + panel.h)).max(*home_indicator as f32);
	let cell = match sink {
		Sink::Native { anchor, .. } => Some(anchor),
		Sink::Pty => session
			.pane(pane)
			.and_then(|p| p.term.as_ref())
			.and_then(|t| t.screen().cursor_cell())
			.and_then(|(row, col)| stage.grid(pane)?.cell_rect(ui, row, col, 1)),
	};
	let row_h = cell.map_or(touch::ROW / 2.0, |c| c.h);
	// The cursor's row stays in sight under the top of the pane.
	let room = vh - bottom - panel.y - row_h - SHEET_GAP;
	let max_h = SHEET_HEAD.max(room.min(SHEET_HEAD + SHEET_ROWS * touch::ROW));
	ui.set_style(
		root,
		InlineStyle::new()
			.with(P::Bottom, bottom)
			.with(P::MaxHeight, max_h),
	);
	let top = vh - bottom - ui.rect(root).h.min(max_h);
	let body = stage.pane_root(pane).and_then(|p| {
		let body = ui
			.children(p)
			.iter()
			.copied()
			.find(|&n| ui.has_class(n, "tn-body"))?;
		Some((p, body))
	});
	let lift = match (cell, body) {
		(Some(cell), Some((p, body))) => {
			// Where the cursor's row is with the body unlifted: its layout
			// offset in the pane less where it shows now.
			let shown = ui.rect(body).y - ui.rect(p).y;
			let laid = ui.offset_in(body, p)[1];
			(cell.y + cell.h + (laid - shown) + SHEET_GAP - top).max(0.0)
		},
		_ => 0.0,
	};
	let lifted = (lift > 0.0).then_some(pane);
	if let Some(old) = complete.lifted.filter(|&p| Some(p) != lifted) {
		unlift(ui, stage, old);
	}
	complete.lifted = lifted;
	if let Some((p, _)) = body.filter(|_| lift > 0.0) {
		ui.add_class(p, "cmp-lift");
		ui.style(p).var("--cmp-lift", format!("{lift}px").as_str());
	}
}

/// Puts pane `pane`'s body back where it was before the phone sheet lifted
/// it.
fn unlift(ui: &mut stencil_ui::Ui<Tern>, stage: &super::stage::Stage, pane: u64) {
	if let Some(p) = stage.pane_root(pane) {
		ui.remove_class(p, "cmp-lift");
		ui.style(p).clear_var("--cmp-lift");
	}
}

/// Hides the popover without replying; focus returns to the pane. The
/// phone sheet sinks into the key row first ([`SINK_MS`]).
fn close(app: &mut Tern) {
	if app.complete.open.take().is_none() {
		return;
	}
	let root = app.complete.root;
	if let Some(pane) = app.complete.lifted.take() {
		unlift(&mut app.ui, &app.stage, pane);
	}
	if phone::on(app) {
		app.ui.add_class(root, "out");
		app.ui.after(SINK_MS, |app: &mut Tern| {
			if app.complete.open.is_none() {
				hide(app);
			}
		});
	} else {
		hide(app);
	}
	app.ui.blur();
	super::stage::focus_grid(app);
}

/// Unmounts the rows and hides the closed popover.
fn hide(app: &mut Tern) {
	if let Some(list) = app.complete.list.take() {
		list.remove(&mut app.ui);
	}
	let (root, input) = (app.complete.root, app.complete.input);
	app.ui.remove_class(root, "out");
	app.ui.set_attr(root, "hidden", true);
	app.ui.style(input).clear(P::Width);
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
/// word became (or splicing typed filter text back into the native prompt
/// editor).
fn dismiss(app: &mut Tern) {
	let Some(o) = &app.complete.open else {
		return;
	};
	let pane = o.pane;
	match o.sink {
		Sink::Pty => {
			let bytes = completion::dismiss(o.request.id, &query(app, &o.request));
			close(app);
			send(app, pane, &bytes);
		},
		Sink::Native { word_start, cursor, .. } => {
			let typed = app.ui.input_value(app.complete.input).to_owned();
			let q = (!typed.is_empty()).then(|| query(app, &o.request));
			close(app);
			if let Some(q) = q {
				super::prompt_input::apply_completion(app, pane, word_start, cursor, &q);
			}
		},
	}
}

/// Picks row `i` (`cmp;pick` or native editor splice); with no rows, dismisses.
fn accept(app: &mut Tern, i: usize) {
	let Some(o) = &app.complete.open else {
		return;
	};
	let pane = o.pane;
	match o.sink {
		Sink::Pty => {
			let picked = o.hits.get(i).map(|h| {
				completion::pick(o.request.id, &o.request.items[h.item].word, &query(app, &o.request))
			});
			match picked {
				Some(bytes) => {
					touch::haptic(app, Haptic::Light);
					close(app);
					send(app, pane, &bytes);
				},
				None => dismiss(app),
			}
		},
		Sink::Native { word_start, cursor, .. } => {
			let picked = o.hits.get(i).map(|h| {
				let item = &o.request.items[h.item];
				(item.word.clone(), item.kind, item.suffix.clone())
			});
			match picked {
				Some((word, kind, suffix)) => {
					touch::haptic(app, Haptic::Light);
					let dialect = super::prompt_input::dialect_of(app, pane);
					let replacement = super::prompt_input::format_completion_replacement(
						dialect,
						&word,
						kind,
						suffix.as_deref(),
					);
					close(app);
					super::prompt_input::apply_completion(app, pane, word_start, cursor, &replacement);
				},
				None => dismiss(app),
			}
		},
	}
}

/// The filter changed: asks the shell for the candidates it left out when
/// the filter needs them ([`refine`]) and rebuilds the rows meanwhile (the
/// phone sheet docks again for their height).
fn narrow(app: &mut Tern) {
	refine(app);
	render(app);
	if phone::on(app) {
		let root = app.complete.root;
		app.ui.remove_class(root, "rise");
		dock(app);
	}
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
	if !o.request.finds || o.finding || covers(&o.found_for, o.request.more, filter) {
		return;
	}
	o.finding = true;
	let (pane, bytes) = (o.pane, completion::find(o.request.id, filter));
	send(app, pane, &bytes);
}

/// Shows the candidates pane `pane`'s shell found for a filter
/// ([`refine`]) in place of those of its request.
fn fill(app: &mut Tern, pane: u64, found: Found) {
	let Some(o) = &mut app.complete.open else {
		return;
	};
	if o.pane != pane || o.request.id != found.id {
		return;
	}
	o.finding = false;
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
	let on_phone = phone::on(app);
	let c = &mut app.complete;
	let Some(o) = &mut c.open else {
		return;
	};
	let cut = shared(&o.request);
	let mut hits = rank(&o.request, cut, &filter);
	if on_phone {
		// The phone tints the typed prefix too, not only the filter's hits.
		let prefix = &o.request.prefix[cut..];
		for hit in &mut hits {
			lead_hits(&o.request.items[hit.item].word[cut..], prefix, &mut hit.word);
		}
	}
	let found = hits.len();
	hits.truncate(LIMIT);
	let groups = {
		let mut seen: Vec<Option<usize>> =
			hits.iter().map(|h| o.request.items[h.item].group).collect();
		seen.dedup();
		seen.len() > 1
	};
	let rows: Vec<ListboxRow> = hits
		.iter()
		.map(|hit| {
			let item = &o.request.items[hit.item];
			let group = if groups {
				item
					.group
					.and_then(|g| o.request.groups.get(g))
					.map_or_else(
						|| tr!("stage.complete.other").into_owned(),
						|g| heading(&g.name).to_owned(),
					)
			} else {
				String::new()
			};
			let group = if on_phone { capitalized(&group) } else { group };
			ListboxRow {
				group,
				label: item.word[cut..].to_owned(),
				detail: item.desc.clone().unwrap_or_default(),
				marks: Some(hit.word.clone()),
				..Default::default()
			}
		})
		.collect();
	let total = o.total;
	let finding = o.finding;
	let more = o.request.more;
	let ui = &mut app.ui;
	if let Some(list) = c.list.take() {
		list.remove(ui);
	}
	let (n, rest) = if filter.is_empty() {
		(total, String::new())
	} else {
		(found, tr!("stage.complete.of_total", total = total))
	};
	ui.set_text(c.found, n.format_into(&mut std::fmt::NumBuffer::new()));
	ui.set_text(c.of, &rest);
	let mut list = Completion::mount_with_pointer(
		ui,
		"tn-cmp-completion",
		&tr!("stage.complete.completions"),
		&rows,
		Rect::new(0.0, 0.0, 0.0, 0.0),
		LIMIT,
		accept,
		|app, i| select(app, i, ListboxReveal::None),
		CompletionPointer::Host,
	);
	ui.append(c.root, list.root());
	ui.set_style(list.root(), "");
	list.attach_anchor(ui, c.input);
	for (i, hit) in hits.iter().enumerate() {
		let item = &o.request.items[hit.item];
		let Some(parts) = list.row(i) else {
			continue;
		};
		if on_phone {
			ui.add_class(parts.root, "tp-press");
		}
		if let Some(lead) = list.lead_slot(ui, i) {
			Component::<Tern>::mount(icon(item), ui, lead);
		}
		let (label, detail) = (parts.label, parts.detail);
		ui.clear_children(label);
		let word = &item.word[cut..];
		let split = if is_path(item.kind) {
			parent_len(word)
		} else {
			0
		};
		let (parent, name) = word
			.char_indices()
			.nth(split)
			.map_or((word, ""), |(at, _)| word.split_at(at));
		let (dim_hits, name_hits): (Vec<usize>, Vec<usize>) =
			hit.word.iter().partition(|&&h| h < split);
		if !parent.is_empty() {
			let dim = ui!(ui, label => <span class="dim"/>).root;
			mark_hits(ui, dim, parent, &dim_hits);
		}
		let name_hits: Vec<usize> = name_hits.into_iter().map(|h| h - split).collect();
		mark_hits(ui, label, name, &name_hits);
		if let (Some(detail), Some(desc)) = (detail, item.desc.as_deref()) {
			ui.clear_children(detail);
			mark_hits(ui, detail, desc, &hit.desc);
		}
	}
	let slot = list.status_slot();
	if hits.is_empty() {
		let empty = if finding {
			tr!("stage.complete.searching")
		} else {
			tr!("stage.complete.no_matches")
		};
		ui!(ui, slot => <div class="tn-cmp-empty">{empty}</div>);
	} else if found > hits.len() || more {
		let message = if found > hits.len() {
			tr!("stage.complete.more_type_to_narrow", count = found - hits.len())
		} else {
			tr!("stage.complete.the_shell_sent_the_first_ones_type").into_owned()
		};
		ui!(ui, slot => <div class="cmpl-more">{message}</div>);
	}
	o.hits = hits;
	c.list = Some(list);
}

/// Selects an option through the completion controller.
fn select(app: &mut Tern, i: usize, reveal: ListboxReveal) {
	if let Some(list) = &mut app.complete.list {
		list.select(&mut app.ui, i, reveal);
	}
}

/// The filter's keys (see the module docs); the rest edit it.
fn keydown(app: &mut Tern, ev: &mut Event) {
	if phone::on(app) && ev.key == Some(Key::Tab) {
		let held = ev.mods.physical(app.session.settings.keyboard().keymap());
		if !(held.ctrl || held.meta || held.alt) {
			// The phone sheet's ⇥ moves, as ↓ does: ↵ or a tap inserts.
			ev.prevent();
			ev.stop();
			run(app, Act::Move(if held.shift { -1 } else { 1 }));
			return;
		}
	}
	let outcome = app
		.complete
		.list
		.as_ref()
		.map_or(KeyOutcome::Ignored, |list| list.key(ev));
	if outcome != KeyOutcome::Ignored {
		ev.prevent();
		ev.stop();
		match outcome {
			KeyOutcome::Select(i) => {
				touch::haptic(app, Haptic::Selection);
				select(app, i, ListboxReveal::Nearest);
			},
			KeyOutcome::Accept(i) => accept(app, i),
			KeyOutcome::Dismiss => dismiss(app),
			KeyOutcome::Ignored => {},
		}
		return;
	}
	let Some(key) = ev.key else {
		return;
	};
	let empty = app.ui.input_value(app.complete.input).is_empty();
	let held = ev.mods.physical(app.session.settings.keyboard().keymap());
	let Some(act) = act(key, held, empty) else {
		return;
	};
	ev.prevent();
	ev.stop();
	run(app, act);
}

/// Does what a key asked for.
fn run(app: &mut Tern, act: Act) {
	match act {
		Act::Move(by) => {
			if let Some(list) = &app.complete.list {
				let to = list.step_to(by);
				touch::haptic(app, Haptic::Selection);
				select(app, to, ListboxReveal::Nearest);
			}
		},
		Act::Accept => {
			let sel = app.complete.list.as_ref().map_or(0, Completion::sel);
			accept(app, sel);
		},
		Act::Dismiss => dismiss(app),
		Act::Erase => {
			let target = app.complete.open.as_ref().map(|o| (o.pane, o.sink));
			dismiss(app);
			match target {
				Some((pane, Sink::Pty)) => send(app, pane, b"\x7f"),
				Some((pane, Sink::Native { cursor, .. })) => {
					super::prompt_input::erase_before(app, pane, cursor);
				},
				None => {},
			}
		},
		Act::Clear => {
			let input = app.complete.input;
			app.ui.set_input_value(input, "");
			narrow(app);
		},
	}
}

/// A mouse or tablet pen press inside the popover keeps focus in the filter
/// (rows still click); a finger's (or a pen's that touches as one) is left
/// alone, so it pans the list, keeping focus too on the phone, so the
/// keyboard stays up under the sheet.
fn keep_focus(app: &mut Tern, ev: &mut Event) {
	if ev.target == app.complete.input {
		return;
	}
	if !app.ui.direct(ev.pointer) {
		ev.prevent();
	} else if phone::on(app) {
		ev.keep_focus();
	}
}

/// Adds the chars of `prefix` that `word` starts with (ignoring case) to
/// its `hits`, kept sorted.
fn lead_hits(word: &str, prefix: &str, hits: &mut Vec<usize>) {
	if prefix.is_empty() || !starts_with(word, prefix) {
		return;
	}
	hits.extend(0..prefix.chars().count());
	hits.sort_unstable();
	hits.dedup();
}

/// `text` with its first char upper case (a shell's `local branch` heads
/// the phone sheet's group as `Local branch`).
fn capitalized(text: &str) -> String {
	let mut chars = text.chars();
	chars
		.next()
		.map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// What `key` with physical keys `held` does in the filter; `empty`: the
/// filter is empty.
const fn act(key: Key, held: Held, empty: bool) -> Option<Act> {
	let ctrl = held.ctrl && !held.meta && !held.alt;
	let plain = !(held.ctrl || held.meta || held.alt || held.shift);
	Some(match key {
		Key::Tab if held.shift => Act::Move(-1),
		Key::Tab | Key::Enter if plain => Act::Accept,
		Key::Char('p') if ctrl => Act::Move(-1),
		Key::Char('n') if ctrl => Act::Move(1),
		Key::Right if plain => Act::Accept,
		Key::Char('g') if ctrl => Act::Dismiss,
		Key::Char('w') if ctrl => Act::Clear,
		Key::Backspace if empty && plain => Act::Erase,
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
/// descriptions; by fuzzy score within a tier, then as listed. Words and
/// the prefix are matched past their first `cut` bytes, the directory they
/// share ([`shared`]): what the rows show.
fn rank(request: &Request, cut: usize, filter: &str) -> Vec<Hit> {
	let _span = tracing::trace_span!("completion_rank", count = request.items.len()).entered();
	let place = listed(request);
	let prefix = &request.prefix[cut..];
	let typed = format!("{prefix}{filter}");
	let skip = prefix.chars().count();
	let width = filter.chars().count();
	let mut ranked: Vec<((u8, f64, usize), Hit)> = request
		.items
		.iter()
		.enumerate()
		.filter_map(|(i, item)| {
			let word = &item.word[cut..];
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

/// Bytes of the directory every candidate's word shares with the prefix
/// (`/work/src/ma` with `/work/src/main.rs` and `/work/src/map/` → 10),
/// which the rows leave out. Words that split inside the prefix's
/// directory (the shell matched it ignoring case) share the directories
/// before the split; a word that is the directory itself keeps it all.
fn shared(request: &Request) -> usize {
	let prefix = request.prefix.as_bytes();
	let dir = |len: usize| {
		prefix[..len]
			.iter()
			.rposition(|&b| b == b'/')
			.map_or(0, |at| at + 1)
	};
	request.items.iter().fold(dir(prefix.len()), |end, item| {
		let word = item.word.as_bytes();
		if end == 0 || (word.len() > end && word.starts_with(&prefix[..end])) {
			return end;
		}
		let same = prefix[..end]
			.iter()
			.zip(word)
			.take_while(|(a, b)| a == b)
			.count();
		dir(same.min(end - 1))
	})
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
	Icon::from(stencil_icons::Icon::for_entry(last_part(&item.word).trim_end_matches('/'), entry))
}

#[cfg(test)]
mod tests {
	use stencil_term::completion::{Group, Item, ItemKind, Request};
	use stencil_ui::{Held, Key};

	use super::{Act, Hit, act, capitalized, covers, heading, lead_hits, rank, shared};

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
			finds: false,
		}
	}

	fn hits(r: &Request, filter: &str) -> Vec<Hit> {
		rank(r, shared(r), filter)
	}

	fn words(r: &Request, filter: &str) -> Vec<String> {
		hits(r, filter)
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
		assert_eq!(hits(&r, "t")[0].word, [2], "the typed char continues the prefix");
		assert_eq!(hits(&r, "t")[3].desc, [0]);
		// Last path parts starting with the filter, then a description hit.
		assert_eq!(words(&r, "lens"), ["feature/lens-x", "feature/lens", "fe-owl"]);
		assert_eq!(words(&r, "zz"), Vec::<String>::new());
	}

	#[test]
	fn paths_match_past_the_directory_they_share() {
		let r = request(
			"/work/sys/sy",
			vec![
				item("/work/sys/agents.md", None, None),
				item("/work/sys/sync.md", None, None),
				item("/work/sys/system/", None, None),
			],
			&[],
		);
		// Every full path has a "y" then an "s"; one name does.
		assert_eq!(words(&r, "ys"), ["/work/sys/system/"]);
		// "sys" continues "system/": the typed char is its third.
		assert_eq!(hits(&r, "s")[0].word, [2]);
	}

	#[test]
	fn the_shared_directory_ends_where_words_split_and_never_empties_one() {
		let r = |prefix: &str, words: &[&str]| {
			shared(&request(prefix, words.iter().map(|w| item(w, None, None)).collect(), &[]))
		};
		assert_eq!(r("/work/pi/sy", &["/work/pi/sync.md", "/work/pi/system/"]), 9);
		// Matched ignoring case: the directories before the split.
		assert_eq!(r("/work/Pi/sy", &["/work/pi/sync.md", "/work/pi/system/"]), 6);
		assert_eq!(r("src/", &["src/", "src/main.rs"]), 0);
		assert_eq!(r("feature/le", &["feature/lens", "fe-owl"]), 0);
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
	fn the_phone_tints_the_typed_prefix_with_the_filters_hits_and_heads_groups_capitalized() {
		let mut hits = vec![2, 3];
		lead_hits("feature/lens", "fe", &mut hits);
		assert_eq!(hits, [0, 1, 2, 3]);
		let mut hits = vec![1];
		lead_hits("Feature", "fe", &mut hits);
		assert_eq!(hits, [0, 1]);
		let mut hits = vec![4];
		lead_hits("main.rs", "fe", &mut hits);
		assert_eq!(hits, [4]);
		assert_eq!(capitalized("local branch"), "Local branch");
		assert_eq!(capitalized(""), "");
	}

	#[test]
	fn keys_move_accept_dismiss_and_erase_only_on_an_empty_filter() {
		let none = Held::default();
		let ctrl = Held { ctrl: true, ..Held::default() };
		let shift = Held { shift: true, ..Held::default() };
		// ⇥ picks the selected candidate, closing the list; ⇧⇥ moves up.
		assert_eq!(act(Key::Tab, none, false), Some(Act::Accept));
		assert_eq!(act(Key::Tab, none, true), Some(Act::Accept));
		assert_eq!(act(Key::Tab, shift, false), Some(Act::Move(-1)));
		assert_eq!(act(Key::Char('p'), ctrl, false), Some(Act::Move(-1)));
		assert_eq!(act(Key::Char('p'), none, false), None, "a letter edits the filter");
		assert_eq!(act(Key::Right, none, false), Some(Act::Accept));
		assert_eq!(act(Key::Right, shift, false), None, "⇧→ selects in the field");
		assert_eq!(act(Key::Char('g'), ctrl, true), Some(Act::Dismiss));
		assert_eq!(act(Key::Char('w'), ctrl, false), Some(Act::Clear));
		assert_eq!(act(Key::Backspace, none, true), Some(Act::Erase));
		assert_eq!(act(Key::Backspace, none, false), None, "⌫ edits a non-empty filter");
	}

	#[test]
	fn merge_into_request_deduplicates_and_remaps_bridge_groups() {
		use stencil_term::{BridgeCompletion, BridgeGroup, BridgeItem};

		let mut req =
			request("ch", vec![item("checkout", Some("switch branches"), Some(0))], &["subcommands"]);
		let comp = BridgeCompletion {
			id:     1,
			groups: vec![BridgeGroup { name: "subcommands".to_owned(), sorted: true }, BridgeGroup {
				name:   "options".to_owned(),
				sorted: false,
			}],
			items:  vec![
				BridgeItem {
					word:   "checkout".to_owned(),
					desc:   Some("duplicate".to_owned()),
					group:  Some(0),
					kind:   Some("command".to_owned()),
					suffix: None,
				},
				BridgeItem {
					word:   "cherry-pick".to_owned(),
					desc:   Some("apply commits".to_owned()),
					group:  Some(0),
					kind:   Some("command".to_owned()),
					suffix: None,
				},
				BridgeItem {
					word:   "--check".to_owned(),
					desc:   Some("check whitespace".to_owned()),
					group:  Some(1),
					kind:   Some("option".to_owned()),
					suffix: Some(" ".to_owned()),
				},
			],
			more:   true,
		};
		super::merge_into_request(&mut req, &comp);
		assert_eq!(req.groups.len(), 2);
		assert_eq!(req.groups[0].name, "subcommands");
		assert_eq!(req.groups[1].name, "options");
		assert!(!req.groups[1].sorted);
		assert_eq!(req.items.len(), 3);
		assert_eq!(req.items[0].word, "checkout");
		assert_eq!(req.items[1].word, "cherry-pick");
		assert_eq!(req.items[1].group, Some(0));
		assert_eq!(req.items[1].kind, ItemKind::Command);
		assert_eq!(req.items[2].word, "--check");
		assert_eq!(req.items[2].group, Some(1));
		assert_eq!(req.items[2].kind, ItemKind::Option);
		assert_eq!(req.items[2].suffix.as_deref(), Some(" "));
		assert!(req.more);
	}
}
