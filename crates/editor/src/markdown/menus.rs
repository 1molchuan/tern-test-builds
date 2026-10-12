//! The editor's floating UI: the block handle (`⋮⋮` drags a block or opens
//! its menu, `+` adds a block below), the drop line, the slash menu, the
//! source popover of atoms (math, diagrams, HTML, images: edited live, with
//! errors inline), the link card and the code blocks' language chips.
//!
//! Everything floats in the column (`position: absolute`) on the kit's
//! glass (`.pop`); keyboard first: the slash menu steers with ↑↓ ⏎ Esc and
//! filters with kit's `fuzzy`, closes on a press outside it, and the
//! popovers take focus and give it back.

use std::ops::Range;

use stencil_icons::Icon;
use stencil_kit::{MenuHandle, MenuItem, fuzzy::fuzzy};
use stencil_markdown::{AtomKind, CalloutKind, RunKind};
use stencil_textbuf::{Bias, Selection};
use stencil_ui::{
	Component, Event, EventKind, Key, NodeId, PointerButton, Tag, Ui, css::Property as P, gfx,
};

use super::{
	MarkdownEditor,
	input::{Did, report, with},
	ops::{
		self,
		block::{self, Insert, Turn},
	},
};
use crate::{Document, EditorHost, OpenTarget};

/// How long the pointer rests on a link before its card shows (ms).
const CARD_MS: f64 = 400.0;
/// How far a handle press moves before it drags (px).
const DRAG_SLOP: f32 = 4.0;

/// One slash-menu entry: its section, label, search words, icon, the
/// Markdown it is written with, and what it inserts.
struct Entry {
	/// The section it is listed under while nothing is typed.
	section: &'static str,
	/// The label.
	label:   &'static str,
	/// Extra words the filter matches.
	words:   &'static str,
	/// The icon.
	icon:    Icon,
	/// The Markdown that writes it, shown on the right as a menu shows a
	/// key equivalent (empty: none worth teaching).
	syntax:  &'static str,
	/// What it inserts.
	what:    Insert,
}

/// The slash menu's entries, in order, by section.
fn entries() -> Vec<Entry> {
	let e = |section, label, words, icon, syntax, what| Entry {
		section,
		label,
		words,
		icon,
		syntax,
		what,
	};
	let callout = |label, words, icon, kind| {
		e("Callouts", label, words, icon, "", Insert::Block(Turn::Callout(kind)))
	};
	vec![
		e("Text", "Text", "paragraph plain", Icon::Type, "", Insert::Block(Turn::Text)),
		e("Text", "Heading 1", "h1 title", Icon::Heading1, "#", Insert::Block(Turn::Heading(1))),
		e("Text", "Heading 2", "h2", Icon::Heading2, "##", Insert::Block(Turn::Heading(2))),
		e("Text", "Heading 3", "h3", Icon::Heading3, "###", Insert::Block(Turn::Heading(3))),
		e("Lists", "Bulleted list", "ul bullet", Icon::List, "-", Insert::Block(Turn::Bullet)),
		e(
			"Lists",
			"Numbered list",
			"ol ordered",
			Icon::ListOrdered,
			"1.",
			Insert::Block(Turn::Numbered),
		),
		e(
			"Lists",
			"To-do list",
			"task checkbox todo",
			Icon::ListChecks,
			"[ ]",
			Insert::Block(Turn::Todo),
		),
		e("Blocks", "Quote", "blockquote", Icon::TextQuote, ">", Insert::Block(Turn::Quote)),
		e("Blocks", "Code", "snippet fence", Icon::Code, "```", Insert::Block(Turn::Code(""))),
		e("Blocks", "Math block", "equation tex latex", Icon::Sigma, "$$", Insert::Block(Turn::Math)),
		e("Blocks", "Mermaid diagram", "chart flowchart graph", Icon::Diagram, "", Insert::Mermaid),
		e("Blocks", "Table", "grid", Icon::Table, "|", Insert::Table),
		e("Blocks", "Divider", "rule hr line", Icon::Minus, "---", Insert::Divider),
		e("Blocks", "Image", "picture photo", Icon::Image, "![]", Insert::Image(String::new())),
		callout("Note", "callout admonition", Icon::Info, CalloutKind::Note),
		callout("Tip", "callout", Icon::Lightbulb, CalloutKind::Tip),
		callout("Important", "callout", Icon::Message, CalloutKind::Important),
		callout("Warning", "callout", Icon::Warn, CalloutKind::Warning),
		callout("Caution", "callout danger", Icon::OctagonAlert, CalloutKind::Caution),
	]
}

/// The open slash menu.
pub struct Slash {
	/// Where the menu's text starts (the `/`, or the caret for `+`).
	pub at: usize,
	/// The popover.
	pop:    NodeId,
	/// The entries matching the query, best first.
	shown:  Vec<usize>,
	/// The highlighted row.
	index:  usize,
	/// The rows.
	rows:   Vec<NodeId>,
}

/// An atom's source popover.
struct Source {
	/// The popover.
	pop:   NodeId,
	/// Its text area.
	input: NodeId,
	/// The error line.
	error: NodeId,
	/// The body being edited (document offsets).
	body:  Range<usize>,
	/// Whether it is math (errors come from typesetting).
	math:  Option<stencil_math::Style>,
}

/// The link card.
struct Card {
	/// The popover.
	pop:     NodeId,
	/// The URL field (editing), else the URL line.
	input:   NodeId,
	/// A document offset inside the hovered link (`None`: the link at the
	/// selection, or the selection to link).
	at:      Option<usize>,
	/// The URL shown.
	url:     String,
	/// Being edited.
	editing: bool,
}

/// A handle press, until release.
struct HandleDrag {
	/// The unit's document range.
	unit:     Range<usize>,
	/// Where the press was.
	from:     [f32; 2],
	/// Whether it moved past the slop.
	dragging: bool,
	/// The drop point: a line start before which the block lands.
	to:       Option<usize>,
	/// The block menu was open at the press (which closed it): released in
	/// place, it stays closed.
	closes:   bool,
}

/// The floating UI's state.
pub struct Menus {
	/// `div.mde-handle`.
	handle:    NodeId,
	/// The unit the handle is on.
	unit:      Option<Range<usize>>,
	/// `div.mde-drop`: the insertion line.
	drop:      NodeId,
	/// The slash menu.
	pub slash: Option<Slash>,
	/// The source popover.
	source:    Option<Source>,
	/// The link card.
	card:      Option<Card>,
	/// A link under the pointer, and since when.
	hovering:  Option<(OpenTarget, f64, gfx::Rect, usize)>,
	/// A handle press.
	press:     Option<HandleDrag>,
	/// The block menu the grip opened ([`EditorHost::popup`]).
	menu:      Option<MenuHandle>,
	/// The column.
	col:       NodeId,
	/// The host's block id.
	id:        u64,
}

impl Menus {
	/// Mounts the handle and drop line into column `col` of block `id`.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, col: NodeId, id: u64) -> Self {
		let r = stencil_ui::ui!(ui, col =>
			<div class="mde-handle" aria-hidden="true">
				<button ref=plus class="mde-plus" title="Add a block below" aria-label="Add block" tabindex="-1">"+"</button>
				<button ref=grip class="mde-grip" title="Drag to move · click for the block menu" aria-label="Block menu" tabindex="-1">"⋮⋮"</button>
			</div>
		);
		let drop = ui.create(Tag::Div);
		ui.add_class(drop, "mde-drop");
		ui.set_attr(drop, "aria-hidden", "true");
		ui.append(col, drop);
		ui.on(r.grip, EventKind::PointerDown, move |app: &mut A, ev| grip_down(app, id, ev));
		ui.on(r.grip, EventKind::PointerMove, move |app: &mut A, ev| grip_move(app, id, ev));
		ui.on(r.grip, EventKind::PointerUp, move |app: &mut A, ev| grip_up(app, id, ev));
		ui.on(r.plus, EventKind::Click, move |app: &mut A, ev| {
			ev.prevent();
			plus(app, id);
		});
		// A press anywhere outside the slash menu closes it (the `+` opens it
		// on the click that follows its own press).
		let body = ui.body();
		ui.on(body, EventKind::PointerDown, move |app: &mut A, ev| {
			let target = ev.target;
			let _ = with(app, id, |ed, ui, _| {
				if ed
					.menus
					.slash
					.as_ref()
					.is_some_and(|s| !super::view::is_inside(ui, target, s.pop))
				{
					ed.menus.close_slash(ui);
				}
			});
		});
		Self {
			handle: r.root,
			unit: None,
			drop,
			slash: None,
			source: None,
			card: None,
			hovering: None,
			press: None,
			menu: None,
			col,
			id,
		}
	}

	/// Per frame: the link card's rest delay; true while waiting.
	pub fn tick<A: EditorHost>(&mut self, ui: &mut Ui<A>, now: f64) -> bool {
		let Some((target, since, rect, at)) = self.hovering.clone() else {
			return false;
		};
		if self.card.is_some() {
			return false;
		}
		if now - since < CARD_MS {
			return true;
		}
		let url = match &target {
			OpenTarget::Url(u) | OpenTarget::Anchor(u) => u.clone(),
			OpenTarget::Path { path, .. } => path.clone(),
		};
		let url = if matches!(target, OpenTarget::Anchor(_)) {
			format!("#{url}")
		} else {
			url
		};
		self.show_card(ui, rect, url, Some(at), false);
		let id = self.id;
		self.wire_card(ui, id);
		false
	}

	/// The pointer left the editor.
	pub fn leave<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if self.press.is_none() {
			ui.remove_class(self.handle, "on");
			self.unit = None;
		}
		self.hovering = None;
	}

	/// The view scrolled: hover state is stale.
	pub fn scrolled<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.hovering = None;
		if self.press.is_none() {
			ui.remove_class(self.handle, "on");
			self.unit = None;
		}
	}

	/// The pointer rests at (`x`, `y`) over `target`: the handle goes to the
	/// unit there; a link starts its card's delay.
	pub fn hover<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		_id: u64,
		x: f32,
		y: f32,
		target: NodeId,
		units: &[(NodeId, Range<usize>, gfx::Rect)],
		link: Option<(OpenTarget, usize)>,
	) {
		let col = ui.rect(self.col);
		let z = ui.current_zoom(self.col);
		// The innermost unit whose box holds the pointer's line.
		let unit = units
			.iter()
			.filter(|(_, _, r)| r.y <= y && y < r.y + r.h && x >= 40.0f32.mul_add(-z, col.x))
			.min_by(|a, b| a.2.h.total_cmp(&b.2.h));
		match unit {
			Some((el, range, rect)) => {
				if self.unit.as_ref() != Some(range) {
					self.unit = Some(range.clone());
					// A list item's handle sits left of its marker (drawn in
					// the list's padding), never over it.
					let left = match ui.parent(*el) {
						Some(list) if ui.node(*el).tag() == Some(Tag::Li) => ui.rect(list).x,
						_ => rect.x,
					};
					ui.style(self.handle)
						.set(P::Top, (rect.y - col.y).round() / z)
						.set(P::Left, (left - col.x).round() / z);
				}
				ui.add_class(self.handle, "on");
			},
			None if self.press.is_none() => {
				ui.remove_class(self.handle, "on");
				self.unit = None;
			},
			None => {},
		}
		if let Some((t, at)) = link {
			if self.hovering.as_ref().is_none_or(|h| h.0 != t) {
				let a = ui.closest(target, "a,.ilink").unwrap_or(target);
				let rect = ui.rect(a);
				self.hovering = Some((t, ui.now, rect, at));
			}
		} else {
			self.hovering = None;
			if let Some(card) = &self.card
				&& !card.editing
				&& !super::view::is_inside(ui, target, card.pop)
			{
				self.close_card(ui);
			}
		}
	}

	/// Closes the topmost transient (Esc); true when one was open.
	pub fn close_top<A: 'static>(&mut self, ui: &mut Ui<A>) -> bool {
		if self.source.is_some() {
			self.close_source(ui);
			return true;
		}
		if self.card.is_some() {
			self.close_card(ui);
			return true;
		}
		if self.slash.is_some() {
			self.close_slash(ui);
			return true;
		}
		false
	}

	/// Closes the slash menu.
	pub fn close_slash<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some(s) = self.slash.take() {
			ui.remove(s.pop);
		}
	}

	/// Closes the link card.
	pub fn close_card<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some(c) = self.card.take() {
			ui.remove(c.pop);
		}
		self.hovering = None;
	}

	/// Closes the source popover.
	fn close_source<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some(s) = self.source.take() {
			ui.remove(s.pop);
		}
	}

	/// Moves the slash menu's highlight by `by` rows.
	pub fn slash_step<A: 'static>(&mut self, ui: &mut Ui<A>, by: isize) {
		let Some(s) = &mut self.slash else {
			return;
		};
		if s.shown.is_empty() {
			return;
		}
		let n = s.shown.len() as isize;
		let to = ((s.index as isize + by).rem_euclid(n)) as usize;
		self.slash_highlight(ui, to);
		if let Some(&row) = self.slash.as_ref().and_then(|s| s.rows.get(to)) {
			ui.scroll_into_view(row, stencil_ui::ScrollBlock::Nearest);
		}
	}

	/// Highlights the slash menu's row `index` (the keys, or the pointer
	/// resting on it, as a menu's highlight follows the pointer).
	fn slash_highlight<A: 'static>(&mut self, ui: &mut Ui<A>, index: usize) {
		let Some(s) = &mut self.slash else {
			return;
		};
		s.index = index;
		for (k, &row) in s.rows.iter().enumerate() {
			ui.toggle_class(row, "on", k == index);
			ui.set_attr(row, "aria-selected", if k == index { "true" } else { "false" });
		}
	}

	/// Shows the link card for `url` under `rect` (viewport px); `sel`: the
	/// link (a caret inside it) or the selection to link.
	fn show_card<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		rect: gfx::Rect,
		url: String,
		at: Option<usize>,
		editing: bool,
	) {
		self.close_card(ui);
		let col = ui.rect(self.col);
		let z = ui.current_zoom(self.col);
		let pop = ui.create(Tag::Div);
		ui.add_class(pop, "pop");
		ui.add_class(pop, "mde-pop");
		ui.add_class(pop, "mde-card");
		ui.set_attr(pop, "role", "dialog");
		ui.set_attr(pop, "aria-label", "Link");
		ui.style(pop)
			.set(P::Top, ((rect.y + rect.h - col.y) / z + 6.0).round())
			.set(P::Left, ((rect.x - col.x) / z).round());
		ui.append(self.col, pop);
		let input = if editing {
			let input = ui.create(Tag::Input);
			ui.add_class(input, "mde-card-in");
			ui.set_attr(input, "placeholder", "Paste or type a link");
			ui.set_attr(input, "spellcheck", "false");
			ui.set_attr(input, "aria-label", "Link address");
			ui.append(pop, input);
			ui.set_input_value(input, &url);
			ui.focus(input);
			input
		} else {
			let line = ui.create(Tag::Span);
			ui.add_class(line, "mde-card-url");
			ui.set_attr(line, "title", url.clone());
			ui.append_text(line, if url.is_empty() { "No link" } else { &url });
			ui.append(pop, line);
			for (label, title, class) in [
				("Edit", "Edit  ⇧⌘K", "edit"),
				("Open", "Open  ⌘-click", "open"),
				("Copy", "Copy link", "copy"),
			] {
				let b = ui.create(Tag::Button);
				ui.add_class(b, "btn");
				ui.add_class(b, "sm");
				ui.add_class(b, "quiet");
				ui.add_class(b, class);
				ui.set_attr(b, "title", title);
				ui.append_text(b, label);
				ui.append(pop, b);
			}
			line
		};
		self.card = Some(Card { pop, input, at, url, editing });
	}

	/// Opens the link card for editing (⇧⌘K).
	pub fn open_card<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		id: u64,
		rect: gfx::Rect,
		url: String,
		editing: bool,
	) {
		self.show_card(ui, rect, url, None, editing);
		self.wire_card(ui, id);
	}

	/// Wires the card's buttons and field.
	fn wire_card<A: EditorHost>(&self, ui: &mut Ui<A>, id: u64) {
		let Some(card) = &self.card else {
			return;
		};
		if card.editing {
			ui.on(card.input, EventKind::KeyDown, move |app: &mut A, ev| card_key(app, id, ev));
			return;
		}
		for &b in &ui.children(card.pop).to_vec() {
			if ui.node(b).tag() != Some(Tag::Button) {
				continue;
			}
			ui.on(b, EventKind::Click, move |app: &mut A, ev| card_button(app, id, ev));
		}
	}

	/// Opens the source popover of an atom.
	#[allow(clippy::too_many_arguments, reason = "one popover's facts")]
	pub fn open_source<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		id: u64,
		rect: gfx::Rect,
		_atom: Range<usize>,
		body: Range<usize>,
		source: String,
		kind: Option<RunKind>,
	) {
		self.close_source(ui);
		let col = ui.rect(self.col);
		let z = ui.current_zoom(self.col);
		let (label, math) = match kind {
			Some(RunKind::Atom(AtomKind::Math)) => {
				let display = source.contains('\n');
				(
					"Math",
					Some(if display {
						stencil_math::Style::Display
					} else {
						stencil_math::Style::Inline
					}),
				)
			},
			Some(RunKind::Atom(AtomKind::Mermaid)) => ("Diagram", None),
			Some(RunKind::Atom(AtomKind::Image)) => ("Image", None),
			_ => ("HTML", None),
		};
		let r = stencil_ui::ui!(ui, self.col =>
			<div class="pop mde-pop mde-src" role="dialog" aria-label={label}>
				<div class="mde-src-head">{label}<span class="mde-src-keys">"⌘⏎ done · Esc"</span></div>
				<textarea ref=input class="mde-src-in" spellcheck="false" aria-label={label}/>
				<div ref=error class="mde-src-err" role="status"/>
			</div>
		);
		ui.style(r.root)
			.set(P::Top, ((rect.y + rect.h - col.y) / z + 8.0).round())
			.set(P::Left, ((rect.x - col.x) / z).round().max(0.0));
		ui.set_input_value(r.input, &source);
		ui.focus(r.input);
		ui.on(r.input, EventKind::Input, move |app: &mut A, _ev| source_input(app, id));
		ui.on(r.input, EventKind::KeyDown, move |app: &mut A, ev| source_key(app, id, ev));
		self.source = Some(Source { pop: r.root, input: r.input, error: r.error, body, math });
		self.check_source(ui, &source);
	}

	/// Shows the source's error inline (math that does not typeset).
	fn check_source<A: 'static>(&self, ui: &mut Ui<A>, text: &str) {
		let Some(s) = &self.source else {
			return;
		};
		let error = s
			.math
			.and_then(|style| stencil_math::render(text, style).err());
		ui.clear_children(s.error);
		if let Some(e) = error {
			ui.append_text(s.error, &e.to_string());
			ui.add_class(s.pop, "bad");
		} else {
			ui.remove_class(s.pop, "bad");
		}
	}
}

/// The source popover's text changed: the atom's source follows, live.
fn source_input<A: EditorHost>(app: &mut A, id: u64) {
	let did = with(app, id, |ed, ui, doc| {
		let Some(s) = &ed.menus.source else {
			return Did::Nothing;
		};
		let text = ui.input_value(s.input).to_owned();
		let body = s.body.clone();
		let sel = ed.sel;
		let did = ed.edit(ui, doc, |ctx, _| ops::set_atom_source(ctx, sel, body.clone(), &text));
		if let (Did::Edited(_), Some(s)) = (&did, &mut ed.menus.source) {
			s.body = body.start..body.start + text.len();
		}
		ed.menus.check_source(ui, &text);
		// The selection stays on the atom, whose source changed under it.
		ed.sel = match &did {
			Did::Edited(tx) => {
				let forward = sel.anchor <= sel.head;
				let map = |at, end: bool| {
					tx.changes
						.map(at, if end { Bias::After } else { Bias::Before })
				};
				Selection::new(map(sel.anchor, !forward), map(sel.head, forward))
			},
			_ => sel,
		};
		did
	});
	report(app, id, did.unwrap_or(Did::Nothing));
}

/// Keys in the source popover: Esc and ⌘⏎ close it and give the text its
/// focus back (the host acts on neither).
fn source_key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let close =
		matches!(ev.key, Some(Key::Escape)) || (matches!(ev.key, Some(Key::Enter)) && ev.mods.meta);
	if !close {
		return;
	}
	ev.prevent();
	ev.stop();
	let _ = with(app, id, |ed, ui, _| {
		ed.menus.close_source(ui);
		ed.focus(ui);
	});
}

/// Keys in the link card's field: ⏎ applies, Esc cancels (the host acts on
/// neither).
fn card_key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	match ev.key {
		Some(Key::Enter) => {
			ev.prevent();
			ev.stop();
			let did = with(app, id, |ed, ui, doc| {
				let Some(card) = &ed.menus.card else {
					return Did::Nothing;
				};
				let url = ui.input_value(card.input).trim().to_owned();
				let sel = card.at.map_or(ed.sel, Selection::caret);
				let did = if url.is_empty() {
					ed.edit(ui, doc, |ctx, _| ops::unlink(ctx, sel))
				} else {
					ed.edit(ui, doc, |ctx, _| ops::link(ctx, sel, &url))
				};
				ed.menus.close_card(ui);
				ed.focus(ui);
				did
			});
			report(app, id, did.unwrap_or(Did::Nothing));
		},
		Some(Key::Escape) => {
			ev.prevent();
			ev.stop();
			let _ = with(app, id, |ed, ui, _| {
				ed.menus.close_card(ui);
				ed.focus(ui);
			});
		},
		_ => {},
	}
}

/// The card's buttons: Edit, Open, Copy.
fn card_button<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let class = ["edit", "open", "copy"]
		.into_iter()
		.find(|c| app.ui().has_class(ev.current, c));
	let Some(class) = class else {
		return;
	};
	ev.prevent();
	let url = with(app, id, |ed, ui, _| {
		let card = ed.menus.card.as_ref()?;
		let (url, at) = (card.url.clone(), card.at);
		if class == "edit" {
			// The card's rect, back to the link's above it (the card's
			// 6 px gap and a 24 px line, in the column's CSS px).
			let rect = ui.rect(card.pop);
			let z = ui.current_zoom(card.pop);
			let rect = gfx::Rect::new(rect.x, 30.0f32.mul_add(-z, rect.y), rect.w, 24.0 * z);
			ed.menus.show_card(ui, rect, url, at, true);
			ed.menus.wire_card(ui, id);
			return None;
		}
		ed.menus.close_card(ui);
		Some(url)
	});
	let Some(Some(url)) = url else {
		return;
	};
	match class {
		"open" => app.open(id, &super::input::target_of(&url), stencil_ui::Modifiers {
			meta: true,
			..Default::default()
		}),
		_ => app.ui().input.copied = Some(url),
	}
}

/// A press on the grip: a drag or, released in place, the block menu
/// (closing it when it was open); the secondary button opens the menu at
/// once.
fn grip_down<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let (x, y, current, button) = (ev.x, ev.y, ev.current, ev.button);
	ev.prevent();
	if button == PointerButton::Secondary {
		// The text's context menu is not this block's.
		ev.stop();
	} else if button != PointerButton::Primary {
		return;
	}
	let unit = with(app, id, |ed, ui, _| {
		let unit = ed.menus.unit.clone()?;
		if button == PointerButton::Secondary {
			return Some(unit);
		}
		// The host closes it on this press (outside the menu).
		let closes = ed.menus.menu.take().is_some_and(|m| m.is_open(ui));
		ui.set_pointer_capture(current);
		ed.menus.press = Some(HandleDrag { unit, from: [x, y], dragging: false, to: None, closes });
		None
	});
	if let Some(Some(unit)) = unit {
		block_menu(app, id, unit, x, y);
	}
}

/// Dragging a block: the drop line follows the pointer between siblings.
fn grip_move<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let (x, y) = (ev.x, ev.y);
	let _ = with(app, id, |ed, ui, _| {
		let Some(press) = &mut ed.menus.press else {
			return;
		};
		if !press.dragging && (x - press.from[0]).hypot(y - press.from[1]) < DRAG_SLOP {
			return;
		}
		press.dragging = true;
		let unit = press.unit.clone();
		let units = ed.units(ui);
		// Siblings: units of the same kind (top level, or items of one
		// list) — the one the block is.
		let item = ed.is_item(unit.start);
		let mut best: Option<(f32, f32, usize)> = None;
		for (_, range, rect) in &units {
			if ed.is_item(range.start) != item || (item && !ed.same_list(range.start, unit.start)) {
				continue;
			}
			for (edge, at) in
				[(rect.y, ed.line_of(range.start)), (rect.y + rect.h, ed.after_unit(range.end))]
			{
				let d = (edge - y).abs();
				if best.is_none_or(|b| d < b.0) {
					best = Some((d, edge, at));
				}
			}
		}
		let col = ui.rect(ed.col);
		let z = ui.current_zoom(ed.col);
		if let Some((_, edge, at)) = best {
			ui.style(ed.menus.drop)
				.set(P::Top, ((edge - col.y) / z - 1.0).round());
			ui.add_class(ed.menus.drop, "on");
			if let Some(p) = &mut ed.menus.press {
				p.to = Some(at);
			}
		}
		ui.add_class(ed.root, "mde-dragging");
	});
}

/// Release on the grip: drops the block, or opens its menu.
fn grip_up<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let (x, y) = (ev.x, ev.y);
	ev.prevent();
	let menu = with(app, id, |ed, ui, doc| {
		ui.release_pointer_capture();
		ui.remove_class(ed.menus.drop, "on");
		ui.remove_class(ed.root, "mde-dragging");
		let press = ed.menus.press.take()?;
		if press.dragging {
			let to = press.to?;
			let unit = press.unit;
			ed.sel = Selection::caret(ed.snap(unit.start));
			let did = ed.edit(ui, doc, |ctx, sel| {
				let u = block::unit_of(ctx, ctx.block_at(ctx.local(unit.start)?)?);
				block::move_to(ctx, sel, u, ctx.local(to)?)
			});
			return Some(Err(did));
		}
		(!press.closes).then_some(Ok(press.unit))
	});
	match menu.flatten() {
		Some(Err(did)) => report(app, id, did),
		Some(Ok(unit)) => block_menu(app, id, unit, x, y),
		None => {},
	}
}

/// `+`: an empty block below the handle's block, with the slash menu.
fn plus<A: EditorHost>(app: &mut A, id: u64) {
	let did = with(app, id, |ed, ui, doc| {
		let Some(unit) = ed.menus.unit.clone() else {
			return Did::Nothing;
		};
		ed.sel = Selection::caret(unit.end);
		ui.focus(ed.root);
		let did = ed.edit(ui, doc, |ctx, sel| {
			let end = ctx.local(unit.end)?;
			let top = ctx.leaf_at(end.saturating_sub(1)).map(|l| ctx.top(l))?;
			let (edit, gap) = ops::gap_after(ctx, ctx.block(top).span.end as usize);
			Some(ctx.tx(vec![edit], sel, Selection::caret(gap), stencil_textbuf::EditKind::Insert))
		});
		if let Did::Edited(_) = &did {
			let at = ed.sel.head;
			ed.open_slash(ui, at);
		}
		did
	});
	report(app, id, did.unwrap_or(Did::Nothing));
}

/// The block menu for the unit at `unit`: Turn into…, Copy (its
/// Markdown), Duplicate, Move up/down, Copy link to heading, Delete.
fn block_menu<A: EditorHost>(app: &mut A, id: u64, unit: Range<usize>, x: f32, y: f32) {
	let start = unit.start;
	let facts = with(app, id, |ed, _, _| (ed.is_turnable(start), ed.heading_slug(start)));
	let Some((turnable, slug)) = facts else {
		return;
	};
	let mut items = Vec::new();
	if turnable {
		items.push(
			MenuItem::new("Turn into…")
				.sub("›")
				.on_click(move |app: &mut A| turn_menu(app, id, start, x, y)),
		);
	}
	items.extend([
		MenuItem::new("Copy")
			.sub("⌘C")
			.on_click(move |app: &mut A| {
				let copied = with(app, id, |ed, _, _| ed.units_copied(std::slice::from_ref(&unit)));
				if let Some((text, html)) = copied.flatten() {
					report(app, id, Did::Copy(text, html));
				}
			}),
		MenuItem::new("Duplicate")
			.sub("⌘D")
			.on_click(move |app: &mut A| unit_op(app, id, start, UnitOp::Duplicate)),
		MenuItem::new("Move up")
			.sub("⌥↑")
			.on_click(move |app: &mut A| unit_op(app, id, start, UnitOp::Move(false))),
		MenuItem::new("Move down")
			.sub("⌥↓")
			.on_click(move |app: &mut A| unit_op(app, id, start, UnitOp::Move(true))),
	]);
	if let Some(slug) = slug {
		items.push(MenuItem::new("Copy link to heading").on_click(move |app: &mut A| {
			app.ui().input.copied = Some(format!("#{slug}"));
			stencil_kit::toast(app.ui(), "Copied link to heading", "");
		}));
	}
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new("Delete")
			.sub("⌫")
			.on_click(move |app: &mut A| unit_op(app, id, start, UnitOp::Delete)),
	);
	let menu = app.popup(id, x, y, items);
	let _ = with(app, id, |ed, _, _| ed.menus.menu = menu);
}

/// The Turn into… menu.
fn turn_menu<A: EditorHost>(app: &mut A, id: u64, start: usize, x: f32, y: f32) {
	let kinds: [(&str, Turn); 11] = [
		("Text", Turn::Text),
		("Heading 1", Turn::Heading(1)),
		("Heading 2", Turn::Heading(2)),
		("Heading 3", Turn::Heading(3)),
		("Bulleted list", Turn::Bullet),
		("Numbered list", Turn::Numbered),
		("To-do list", Turn::Todo),
		("Quote", Turn::Quote),
		("Callout", Turn::Callout(CalloutKind::Note)),
		("Code", Turn::Code("")),
		("Math block", Turn::Math),
	];
	let items = kinds
		.into_iter()
		.map(|(label, turn)| {
			MenuItem::new(label)
				.on_click(move |app: &mut A| unit_op(app, id, start, UnitOp::Turn(turn)))
		})
		.collect();
	let menu = app.popup(id, x, y, items);
	let _ = with(app, id, |ed, _, _| ed.menus.menu = menu);
}

/// What the block menu does to a unit.
#[derive(Clone, Copy)]
enum UnitOp {
	/// Duplicate it.
	Duplicate,
	/// Move it up (false) or down.
	Move(bool),
	/// Delete it.
	Delete,
	/// Turn it into another kind.
	Turn(Turn),
}

/// Runs `op` on the unit starting at `start`.
fn unit_op<A: EditorHost>(app: &mut A, id: u64, start: usize, op: UnitOp) {
	let did = with(app, id, |ed, ui, doc| {
		ed.sel = Selection::caret(ed.snap(start));
		ed.edit(ui, doc, |ctx, sel| {
			let leaf = ctx.block_at(ctx.local(start)?)?;
			let unit = block::unit_of(ctx, leaf);
			match op {
				UnitOp::Duplicate => block::duplicate(ctx, sel, unit),
				UnitOp::Move(down) => block::move_by(ctx, sel, unit, down),
				UnitOp::Delete => block::delete_blocks(ctx, sel, &[unit]),
				UnitOp::Turn(turn) => {
					block::turn(ctx, Selection::caret(ctx.base + ctx.first_stop(leaf)), turn)
				},
			}
		})
	});
	report(app, id, did.unwrap_or(Did::Nothing));
}

/// Mounts or updates the language chip of an inline code block.
pub fn lang_chip<A: EditorHost>(
	ui: &mut Ui<A>,
	host: NodeId,
	id: u64,
	slot: u32,
	lang: &str,
	editable: bool,
) {
	let existing = ui
		.children(host)
		.iter()
		.copied()
		.find(|&n| ui.has_class(n, "mde-chip"));
	let chip = existing.unwrap_or_else(|| {
		let b = ui.create(Tag::Button);
		ui.add_class(b, "mde-chip");
		ui.set_attr(b, "title", "Language");
		let first = ui.children(host).first().copied();
		ui.insert_before(host, b, first);
		ui.on(b, EventKind::Click, move |app: &mut A, ev| {
			ev.prevent();
			let r = app.ui().rect(ev.current);
			lang_menu(app, id, slot, r.x, r.y + r.h + 4.0);
		});
		b
	});
	ui.clear_children(chip);
	ui.append_text(chip, if lang.is_empty() { "Plain text" } else { lang });
	ui.set_attr(
		chip,
		"aria-label",
		format!("Language: {}", if lang.is_empty() { "plain text" } else { lang }),
	);
	if editable {
		ui.remove_attr(chip, "disabled");
	} else {
		ui.set_attr(chip, "disabled", true);
	}
}

/// Languages the chip offers (the info string written).
const LANGS: &[&str] = &[
	"",
	"bash",
	"c",
	"cpp",
	"csharp",
	"css",
	"diff",
	"go",
	"html",
	"java",
	"javascript",
	"json",
	"kotlin",
	"lua",
	"markdown",
	"php",
	"python",
	"ruby",
	"rust",
	"sql",
	"swift",
	"toml",
	"tsx",
	"typescript",
	"xml",
	"yaml",
];

/// The language menu of inline code view `slot`.
fn lang_menu<A: EditorHost>(app: &mut A, id: u64, slot: u32, x: f32, y: f32) {
	let items = LANGS.iter().map(|&lang| {
		let label = if lang.is_empty() { "Plain text" } else { lang };
		MenuItem::new(label).on_click(move |app: &mut A| {
			let did = with(app, id, |ed, ui, doc| {
				let Some(body) = ed.codes.iter().find(|c| c.slot == slot).map(|c| c.body.clone()) else {
					return Did::Nothing;
				};
				ed.edit(ui, doc, |ctx, sel| {
					let l = ctx.local(body.start)?;
					let code = (0..u32::try_from(ctx.map.blocks.len()).ok()?).find(|&b| {
						matches!(&ctx.block(b).kind, stencil_markdown::BlockKind::Code { body: cb, .. } if cb.start as usize == l)
					})?;
					block::set_info(ctx, sel, code, lang)
				})
			});
			report(app, id, did.unwrap_or(Did::Nothing));
		})
	});
	app.popup(id, x, y, items.collect());
}

impl MarkdownEditor {
	/// Opens the slash menu for text starting at `at` (the `/`).
	pub(super) fn open_slash<A: EditorHost>(&mut self, ui: &mut Ui<A>, at: usize) {
		self.menus.close_slash(ui);
		let pop = ui.create(Tag::Div);
		ui.add_class(pop, "pop");
		ui.add_class(pop, "mde-pop");
		ui.add_class(pop, "mde-slash");
		ui.set_attr(pop, "role", "listbox");
		ui.set_attr(pop, "aria-label", "Insert block");
		ui.append(self.col, pop);
		self.menus.slash = Some(Slash { at, pop, shown: Vec::new(), index: 0, rows: Vec::new() });
		self.update_slash(ui);
	}

	/// Re-filters the slash menu from the text typed after its `/`; closes
	/// it when the caret left that text, or a space ends a query with no
	/// match.
	pub(super) fn update_slash<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let Some(s) = &self.menus.slash else {
			return;
		};
		let (at, head) = (s.at, self.sel.head);
		// The text from the `/` to the caret; none once an edit took the `/`
		// away (⌘⌫ over it, say), or `at` no longer starts at a character.
		let query = (self.sel.is_empty() && head >= at)
			.then(|| self.chunks.src.get(at..head))
			.flatten()
			.and_then(|typed| typed.strip_prefix('/'));
		let Some(query) = query else {
			self.menus.close_slash(ui);
			return;
		};
		if query.contains('\n') || query.len() > 40 {
			self.menus.close_slash(ui);
			return;
		}
		let all = entries();
		let mut scored: Vec<(f64, usize)> = all
			.iter()
			.enumerate()
			.filter_map(|(k, e)| {
				let label = fuzzy(query.trim(), e.label).map(|m| m.score + 1.0);
				let words = fuzzy(query.trim(), e.words).map(|m| m.score);
				label.or(words).map(|s| (s, k))
			})
			.collect();
		if scored.is_empty() && query.ends_with(' ') {
			// "/" + text + Space with no match: the text stays, the menu goes.
			self.menus.close_slash(ui);
			return;
		}
		if !query.trim().is_empty() {
			scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
		}
		let rect = self.caret_rect(ui, at);
		let col = ui.rect(self.col);
		let z = ui.current_zoom(self.col);
		let Some(s) = &mut self.menus.slash else {
			return;
		};
		if let Some(r) = rect {
			ui.style(s.pop)
				.set(P::Top, ((r.y + r.h - col.y) / z + 6.0).round())
				.set(P::Left, ((r.x - col.x) / z).round().max(0.0));
		}
		s.shown = scored.into_iter().map(|(_, k)| k).collect();
		s.index = 0;
		ui.clear_children(s.pop);
		s.rows.clear();
		if s.shown.is_empty() {
			let none = ui.create(Tag::Div);
			ui.add_class(none, "mde-slash-none");
			ui.append_text(none, "No blocks match");
			ui.append(s.pop, none);
		}
		let id = self.id;
		// Nothing typed: the blocks under their sections; a query lists the
		// matches best first.
		let grouped = query.trim().is_empty();
		let mut section = "";
		for (row_k, &k) in s.shown.iter().enumerate() {
			let e = &all[k];
			if grouped && e.section != section {
				section = e.section;
				let head = ui.create(Tag::Div);
				ui.add_class(head, "mi-sec");
				ui.set_attr(head, "role", "presentation");
				ui.append_text(head, section);
				ui.append(s.pop, head);
			}
			let row = ui.create(Tag::Div);
			ui.add_class(row, "mi");
			ui.set_attr(row, "role", "option");
			ui.set_attr(row, "aria-selected", if row_k == 0 { "true" } else { "false" });
			ui.toggle_class(row, "on", row_k == 0);
			let icon = Component::<A>::mount(e.icon, ui, row).root;
			ui.set_attr(icon, "aria-hidden", "true");
			let label = ui.create(Tag::Span);
			ui.add_class(label, "mde-slash-l");
			ui.append_text(label, e.label);
			ui.append(row, label);
			if !e.syntax.is_empty() {
				let syntax = ui.create(Tag::Span);
				ui.add_class(syntax, "sub");
				ui.set_attr(syntax, "aria-hidden", "true");
				ui.append_text(syntax, e.syntax);
				ui.append(row, syntax);
			}
			ui.append(s.pop, row);
			ui.on(row, EventKind::PointerEnter, move |app: &mut A, _ev| {
				let _ = with(app, id, |ed, ui, _| ed.menus.slash_highlight(ui, row_k));
			});
			ui.on(row, EventKind::PointerDown, move |app: &mut A, ev| {
				ev.prevent();
				let did = with(app, id, |ed, ui, doc| {
					if let Some(s) = &mut ed.menus.slash {
						s.index = row_k;
					}
					ed.choose_slash(ui, doc)
				});
				report(app, id, did.unwrap_or(Did::Nothing));
			});
			s.rows.push(row);
		}
	}

	/// Inserts the slash menu's highlighted entry.
	pub(super) fn choose_slash<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document) -> Did {
		let Some(s) = self.menus.slash.take() else {
			return Did::Nothing;
		};
		ui.remove(s.pop);
		let Some(&k) = s.shown.get(s.index) else {
			return Did::Nothing;
		};
		let what = entries().swap_remove(k).what;
		let query = s.at..self.sel.head;
		if what == Insert::Image(String::new()) {
			// The query goes; the host's picker (or a path to type) follows.
			let did = self.edit(ui, doc, |ctx, sel| {
				ops::delete(ctx, Selection::new(query.start, query.end)).map(|mut t| {
					t.before = stencil_textbuf::Selections::single(sel);
					t
				})
			});
			return match did {
				Did::Edited(tx) => {
					let _ = tx;
					Did::PickImage
				},
				_ => Did::PickImage,
			};
		}
		self.chunks.settle_style();
		let did = self.edit(ui, doc, |ctx, sel| block::insert_block(ctx, sel, query.clone(), &what));
		if let Did::Edited(_) = &did
			&& matches!(what, Insert::Block(Turn::Math) | Insert::Mermaid)
		{
			// Math and diagrams are edited in their source popover.
			let head = self.sel.head;
			if let Some(atom) = self.ctx(head..head, false, |ctx| {
				let l = ctx.local(head)?;
				let leaf = ctx.leaf_at(l)?;
				let r = &ctx.block(leaf).span;
				Some(r.start as usize + ctx.base..r.end as usize + ctx.base)
			}) {
				self.sel = Selection::new(atom.start, atom.end);
				self.open_atom(ui, doc, atom);
			}
		}
		did
	}

	/// Whether the unit starting at `at` is a list item.
	pub(super) fn is_item(&mut self, at: usize) -> bool {
		self.ctx(at..at, false, |ctx| {
			ctx.local(at).is_some_and(|l| {
				ctx.map.blocks.iter().any(|b| {
					b.span.start as usize == l
						&& matches!(b.kind, stencil_markdown::BlockKind::ListItem { .. })
				})
			})
		})
	}

	/// Whether the items starting at `a` and `b` are in one list.
	pub(super) fn same_list(&mut self, a: usize, b: usize) -> bool {
		let lo = a.min(b);
		let hi = a.max(b);
		self.ctx(lo..hi, false, |ctx| {
			let item = |at: usize| {
				let l = ctx.local(at)?;
				ctx.map.blocks.iter().position(|x| {
					x.span.start as usize == l
						&& matches!(x.kind, stencil_markdown::BlockKind::ListItem { .. })
				})
			};
			match (item(a), item(b)) {
				(Some(x), Some(y)) => ctx.map.blocks[x].parent == ctx.map.blocks[y].parent,
				_ => false,
			}
		})
	}

	/// The start of the line holding document offset `at`.
	pub(super) fn line_of(&self, at: usize) -> usize {
		self.chunks.src[..at]
			.rfind(['\n', '\r'])
			.map_or(0, |k| k + 1)
	}

	/// The start of the line after the unit ending at `end` (where a block
	/// dropped after it lands).
	pub(super) fn after_unit(&self, end: usize) -> usize {
		let src = &self.chunks.src;
		match src[end..].find('\n') {
			Some(k) => {
				// Past the blank lines after it: before the next block.
				let mut at = end + k + 1;
				while at < src.len() {
					let line_end = src[at..].find('\n').map_or(src.len(), |e| at + e);
					if !src[at..line_end].trim().is_empty() {
						break;
					}
					at = (line_end + 1).min(src.len());
				}
				at
			},
			None => src.len(),
		}
	}

	/// Whether the unit at `at` is a text block "Turn into" applies to.
	fn is_turnable(&mut self, at: usize) -> bool {
		self.ctx(at..at, false, |ctx| {
			ctx.local(at)
				.and_then(|l| ctx.block_at(l))
				.is_some_and(|leaf| {
					matches!(
						ctx.block(leaf).kind,
						stencil_markdown::BlockKind::Paragraph
							| stencil_markdown::BlockKind::Heading { .. }
					)
				})
		})
	}

	/// The slug of the heading starting at `at`, if it is one.
	fn heading_slug(&self, at: usize) -> Option<String> {
		let line_end = self.chunks.src[at..]
			.find('\n')
			.map_or(self.chunks.src.len(), |k| at + k);
		let line = &self.chunks.src[at..line_end];
		let doc = stencil_markdown::parse(line, &stencil_markdown::Options::default());
		match doc.blocks.first()? {
			stencil_markdown::Block::Heading { id, .. } => Some(id.clone()),
			_ => None,
		}
	}
}
