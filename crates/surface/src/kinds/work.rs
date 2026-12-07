//! `checklist` and `agent` (`docs/src/elements/work.md`): omp's todo list
//! and subagent rows as live data.
//!
//! `checklist` DOM, by `mode`:
//! - `full` (default): `div.sf-checklist.full > div.sf-ck-phase[.done]
//!   [.folded] > [div.sf-ck-ph(role=button) > svg.sf-ring + span.t + span.n] +
//!   div.sf-ck-items > div.sf-ck-item.st-<status>[.fresh] > [span.sf-ck-g,
//!   span.sf-ck-t, div.sf-ck-note]`. A lone untitled phase drops its phase row.
//!   Completed phases fold to their row; a click on the row unfolds it (local
//!   state by phase id).
//! - `hud`: `div.sf-checklist.hud[.open] > button.sf-ck-pill > svg.sf-ring +
//!   span.t (the active item) + span.n` over a glass `div.sf-ck-pop` holding
//!   the `full` list; a click opens or closes the popover and tells the program
//!   (`activate`, item `hud`), as input outside the checklist closing it does
//!   ([`Ui::light_dismiss`]). The pill stays between draws: a new active item
//!   swaps in where the CSS asks (`--sf-swap`, `view::swap_text`), the count
//!   changes as text (so a CSS text effect can roll it) and the ring's fill
//!   moves on by its transition.
//! - `reminder`: `div.sf-checklist.reminder[.open] > [div.sf-ck-rh` (role
//!   button: icon, `span.t` "4 todos still open", `span.n` with the `note`,
//!   chevron) `+ div.sf-ck-items]` (the open items only, disclosed on click).
//!
//! Items that turned `done` since the last draw get `.fresh`: the check
//! scales in and the strike draws once, never again on redraws.
//!
//! `agent` DOM: `div.sf-agent.st-<status>[.collapsible][.collapsed] >
//! [div.sf-agent-row(role=button when collapsible) > span.sf-agent-g +
//! span.sf-agent-name + span.sf-badge… + span.sf-agent-task + span.sf-sp +
//! span.sf-agent-stats > (span.tools, span.req, span.sf-agent-meter,
//! span.cost, span.time)] + div.sf-agent-now (running: tool icon, name,
//! shimmering intent, the tool's timer; or the retry countdown) +
//! div.sf-agent-kids (children)]`. The row's timer runs in the view's table
//! under the node id; the tool/retry timer under [`sub_timer`]. Each starts
//! from its nested `age` advanced since that age last changed
//! (`Node::nested_age_at`), so redraws for other props keep counting. The
//! node's hover card opens over the row only ([`card_host`]), not over its
//! children; the task then shows no `title` tooltip of its own.
//!
//! A status draws its fleet glyph ([`crate::fleet`]): `failed` ▲,
//! `aborted` ■, `running` ● (pulsing), `done` ✓, `pending` ○; one at rest
//! (`idle`, `parked`) a quiet ring.
//!
//! An unfolded agent (`open`, its thread) is `.open`: its row heads a card
//! (the glyph becomes a pill with the state's word) over its children,
//! omp's `omp.agent.tail` (`omp.agent.ev` rows by `state`), `.out` and
//! `.acts` (buttons, each `[data-click]` with its click action's name, so
//! the sheet puts Fold in the head and Kill at the end). Kill asks to be
//! pressed again within [`KILL_GUARD_MS`] before its action goes
//! (`.armed[data-confirm]`). A bumped `reveal` asks the host to scroll the
//! row into view ([`Output::Reveal`]) and focuses it; Escape there folds
//! the thread (its Fold button's action) and gives focus back.

use std::collections::HashSet;

use serde_json::Value;
use stencil_i18n::tr;
use stencil_term::{Kind, Node, RevealAt};
use stencil_tern_icons::Icon;
use stencil_ui::{
	EventKind, HasUi, Key, NodeId, SvgElement, Tag, Ui,
	css::{Length, Property as P, Value as CssValue},
};

use crate::{
	clock::{Format, Timer},
	fleet::Status,
	icons,
	kinds::{chips, layout, meter},
	props::Props,
	text::{self, Span},
	view::{self, Cx, FitWhen, LocalKey, Mounted, Output, Pass, State, local_key},
};

/// Builds or patches a `checklist` or `agent`.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	match node.kind() {
		Kind::Checklist => {
			if pass.props {
				checklist(cx, node, m);
			}
		},
		Kind::Agent => agent(cx, node, m, pass),
		_ => {},
	}
}

/// Creates a `tag` element with `class` under `parent`.
fn el<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let e = ui.create(tag);
	ui.add_class(e, class);
	ui.append(parent, e);
	e
}

/// A 14px progress ring for `done` of `total` (`success` fill): the `svg`
/// and its fill circle.
fn ring<A: 'static>(ui: &mut Ui<A>, parent: NodeId, done: usize, total: usize) -> [NodeId; 2] {
	let svg = el(ui, parent, Tag::Svg, "sf-ring");
	ui.set_attr(svg, "viewBox", "0 0 16 16");
	ui.set_attr(svg, "aria-hidden", "true");
	let track = el(ui, svg, Tag::SvgElement(SvgElement::Circle), "tr");
	let fill = el(ui, svg, Tag::SvgElement(SvgElement::Circle), "fl");
	for c in [track, fill] {
		ui.set_attr(c, "cx", "8");
		ui.set_attr(c, "cy", "8");
		ui.set_attr(c, "r", "6");
		ui.set_attr(c, "fill", "none");
	}
	ui.set_attr(fill, "pathLength", "1");
	ui.set_attr(fill, "transform", "rotate(-90 8 8)");
	fill_ring(ui, [svg, fill], done, total);
	[svg, fill]
}

/// Fills [`ring`] `[svg, fill]` to `done` of `total`; a ring drawn before
/// moves there by its CSS transition.
fn fill_ring<A: 'static>(ui: &mut Ui<A>, [svg, fill]: [NodeId; 2], done: usize, total: usize) {
	#[expect(clippy::cast_precision_loss, reason = "small counts")]
	let frac = if total == 0 {
		0.0
	} else {
		done as f32 / total as f32
	};
	ui.style(fill)
		.set(P::StrokeDasharray, CssValue::Dashes(vec![Length::Px(frac), Length::Px(1.0)]));
	ui.toggle_class(svg, "full", total > 0 && done == total);
}

// ─── checklist ─────────────────────────────────────────────────────────────

/// One item as drawn.
struct Item {
	/// Its id.
	id:     String,
	/// Its text.
	text:   Vec<Span>,
	/// `pending`, `active`, `done`, `dropped` or `blocked`.
	status: String,
	/// The note under it.
	note:   Vec<Span>,
}

/// One phase as read.
struct Phase {
	/// Its id.
	id:        String,
	/// Its title.
	title:     Vec<Span>,
	/// Its items.
	items:     Vec<Item>,
	/// The program folds it.
	collapsed: Option<bool>,
}

impl Phase {
	/// Items done or dropped, and the total.
	fn progress(&self) -> (usize, usize) {
		let done = self
			.items
			.iter()
			.filter(|i| matches!(i.status.as_str(), "done" | "dropped"))
			.count();
		(done, self.items.len())
	}
}

/// A drawn checklist.
#[derive(Default)]
struct Checklist {
	/// Items drawn done (freshly done ones animate once).
	done:  HashSet<String>,
	/// Whether it was drawn before.
	drawn: bool,
	/// Phase folds the user flipped (id → folded).
	folds: Vec<(String, bool)>,
	/// Reminder or HUD popover open.
	open:  bool,
	/// The props last drawn (redraws after a local flip).
	last:  Option<Value>,
	/// The HUD pill, kept between draws: its text and count change in place
	/// (as the CSS asks: a swap, a roll) and its ring fills on.
	pill:  Option<Pill>,
	/// The text the pill shows.
	shown: Vec<Span>,
}

/// A HUD checklist's drawn pill.
#[derive(Clone, Copy)]
struct Pill {
	/// `button.sf-ck-pill`.
	el:   NodeId,
	/// [`ring`]'s `svg` and fill.
	ring: [NodeId; 2],
	/// `span.t`, the active item.
	t:    NodeId,
	/// `span.n`, the count.
	n:    NodeId,
}

/// Reads the `phases` prop.
fn phases(p: Props<'_>) -> Vec<Phase> {
	p.arr("phases")
		.iter()
		.filter_map(|ph| {
			let ph = Props(ph.as_object()?);
			let items = ph
				.arr("items")
				.iter()
				.filter_map(|it| {
					let it = Props(it.as_object()?);
					Some(Item {
						id:     it.str("id")?.to_owned(),
						text:   it.text("text"),
						status: it.str("status").unwrap_or("pending").to_owned(),
						note:   it.text("note"),
					})
				})
				.collect();
			Some(Phase {
				id: ph.str("id").unwrap_or_default().to_owned(),
				title: ph.text("title"),
				items,
				collapsed: ph.bool("collapsed"),
			})
		})
		.collect()
}

/// Draws a checklist (see the module docs).
fn checklist<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	// A HUD's popover is bounded by the pane ([`fit`]).
	let hud = Props(node.props()).str("mode") == Some("hud");
	m.fit = hud.then_some(FitWhen { resize: true, ..FitWhen::default() });
	let value = Value::Object(node.props().clone());
	m.state::<Checklist>().last = Some(value);
	if let Some((was, ms)) = draw_checklist(cx.ui, m, node.id(), cx.rc) {
		cx.st.linger(cx.ui, was, ms);
	}
}

/// (Re)draws a checklist from its last props. Returns the old text a HUD
/// pill swapped out ([`view::swap_text`]), for the view to keep while it
/// leaves.
fn draw_checklist<A: HasUi>(
	ui: &mut Ui<A>,
	m: &mut Mounted,
	id: &str,
	rc: &std::rc::Rc<std::cell::RefCell<State>>,
) -> Option<(NodeId, f64)> {
	let root = m.el;
	let s = m.state::<Checklist>();
	let Some(Value::Object(props)) = s.last.clone() else {
		return None;
	};
	let p = Props(&props);
	let mode = p.str("mode").unwrap_or("full");
	for m in ["full", "hud", "reminder"] {
		ui.toggle_class(root, m, m == mode);
	}
	let phases = phases(p);
	let fresh: HashSet<String> = phases
		.iter()
		.flat_map(|ph| ph.items.iter())
		.filter(|i| i.status == "done" && s.drawn && !s.done.contains(&i.id))
		.map(|i| i.id.clone())
		.collect();
	s.done = phases
		.iter()
		.flat_map(|ph| ph.items.iter())
		.filter(|i| i.status == "done")
		.map(|i| i.id.clone())
		.collect();
	s.drawn = true;
	let folds = s.folds.clone();
	let open = s.open;
	// A HUD keeps its pill; everything else is drawn anew.
	let pill = s
		.pill
		.filter(|p| mode == "hud" && ui.parent(p.el) == Some(root));
	s.pill = pill;
	// What a kept pill shows; a new one shows nothing yet.
	let shown = std::mem::take(&mut s.shown);
	let shown = if pill.is_some() { shown } else { Vec::new() };
	let mut swapped = None;
	for kid in ui.children(root).to_vec() {
		if pill.is_none_or(|p| p.el != kid) && ui.node(kid).pseudo.is_none() {
			ui.remove(kid);
		}
	}
	let (done, total) = phases.iter().fold((0, 0), |(d, t), ph| {
		let (a, b) = ph.progress();
		(d + a, t + b)
	});
	match mode {
		"hud" => {
			let pill = pill.unwrap_or_else(|| {
				let pill = el(ui, root, Tag::Button, "sf-ck-pill");
				let ring = ring(ui, pill, done, total);
				let t = el(ui, pill, Tag::Span, "t");
				let n = el(ui, pill, Tag::Span, "n");
				let (key, pop_rc) = (id.to_owned(), std::rc::Rc::clone(rc));
				on(ui, rc, pill, move |st, ui| {
					flip_open(st, ui, &key);
					st.event(serde_json::json!({ "ev": "activate", "id": key, "item": "hud" }));
					light_dismiss(st, ui, &pop_rc, root, &key);
				});
				let pill = Pill { el: pill, ring, t, n };
				m.state::<Checklist>().pill = Some(pill);
				pill
			});
			fill_ring(ui, pill.ring, done, total);
			let active = phases
				.iter()
				.flat_map(|ph| ph.items.iter())
				.find(|i| i.status == "active")
				.or_else(|| {
					phases
						.iter()
						.flat_map(|ph| ph.items.iter())
						.find(|i| i.status == "pending")
				});
			let words = active.map_or_else(
				|| {
					vec![Span::plain(&if total > 0 && done == total {
						tr!("work.all_done")
					} else {
						tr!("work.todos")
					})]
				},
				|item| item.text.clone(),
			);
			// A new active item blur-replaces the old where the CSS asks.
			if words != shown {
				swapped = if shown.is_empty() {
					None
				} else {
					view::swap_text(ui, pill.t)
				};
				if swapped.is_none() {
					ui.clear_children(pill.t);
				}
				text::append(ui, pill.t, &words);
			}
			m.state::<Checklist>().shown = words;
			// The count changes as text, so a CSS text effect can roll it.
			ui.set_text(pill.n, &format!("{done}/{total}"));
			ui.set_attr(pill.el, "aria-expanded", if open { "true" } else { "false" });
			ui.set_attr(
				pill.el,
				"aria-label",
				tr!("work.completed_todos", done = done, total = total),
			);
			let pop = el(ui, root, Tag::Div, "sf-ck-pop");
			ui.toggle_class(pop, "sf-hidden", !open);
			full(ui, pop, &phases, &folds, &fresh, id, rc);
		},
		"reminder" => {
			let open_items: Vec<&Item> = phases
				.iter()
				.flat_map(|ph| ph.items.iter())
				.filter(|i| matches!(i.status.as_str(), "pending" | "active" | "blocked"))
				.collect();
			let head = el(ui, root, Tag::Div, "sf-ck-rh");
			ui.set_attr(head, "role", "button");
			ui.set_attr(head, "tabindex", "0");
			ui.set_attr(head, "aria-expanded", if open { "true" } else { "false" });
			let ic = el(ui, head, Tag::Span, "ic");
			chips::append_icon(ui, ic, Icon::Warn);
			let t = el(ui, head, Tag::Span, "t");
			let n = open_items.len();
			ui.append_text(
				t,
				&if n == 1 {
					"1 todo still open".to_owned()
				} else {
					format!("{n} todos still open")
				},
			);
			let note = p.text("note");
			if !note.is_empty() {
				let nn = el(ui, head, Tag::Span, "n");
				text::append(ui, nn, &note);
			}
			let chev = el(ui, head, Tag::Span, "sf-chev");
			chips::append_icon(ui, chev, Icon::Chev);
			let items = el(ui, root, Tag::Div, "sf-ck-items");
			ui.toggle_class(root, "open", open);
			for item in open_items {
				item_row(ui, items, item, false);
			}
			let key = id.to_owned();
			on(ui, rc, head, move |st, ui| {
				flip_open(st, ui, &key);
			});
		},
		_ => full(ui, root, &phases, &folds, &fresh, id, rc),
	}
	ui.set_attr(root, "role", "group");
	ui.set_attr(root, "aria-label", tr!("work.completed_todos", done = done, total = total));
	swapped
}

/// Subscribes a click and Enter/Space on `el` to `f`.
fn on<A: HasUi>(
	ui: &mut Ui<A>,
	rc: &std::rc::Rc<std::cell::RefCell<State>>,
	target: NodeId,
	f: impl Fn(&mut State, &mut Ui<A>) + 'static,
) {
	let f = std::rc::Rc::new(f);
	let (rc1, f1) = (std::rc::Rc::clone(rc), std::rc::Rc::clone(&f));
	ui.on(target, EventKind::Click, move |app: &mut A, ev| {
		ev.stop();
		if let Ok(mut st) = rc1.try_borrow_mut() {
			f1(&mut st, app.ui());
		}
	});
	let rc2 = std::rc::Rc::clone(rc);
	ui.on(target, EventKind::KeyDown, move |app: &mut A, ev| {
		if matches!(ev.key, Some(Key::Enter | Key::Space)) {
			ev.prevent();
			if let Ok(mut st) = rc2.try_borrow_mut() {
				f(&mut st, app.ui());
			}
		}
	});
}

/// Flips a checklist's popover/reminder disclosure.
fn flip_open<A: HasUi>(st: &mut State, ui: &mut Ui<A>, id: &str) {
	let Some(m) = st.nodes.get_mut(id) else {
		return;
	};
	let s = m.state::<Checklist>();
	s.open = !s.open;
	let open = s.open;
	let root = m.el;
	// Cheap flip without a full redraw: the classes carry it.
	ui.toggle_class(root, "open", open);
	if let Some(&pop) = ui.children(root).iter().find(|&&c| {
		ui.node(c)
			.classes
			.iter()
			.any(|k| k.text().as_ref() == "sf-ck-pop")
	}) {
		ui.toggle_class(pop, "sf-hidden", !open);
	}
	if let Some(&head) = ui.children(root).first() {
		ui.set_attr(head, "aria-expanded", if open { "true" } else { "false" });
	}
	if open {
		// Bounded by the pane once laid out ([`fit`]).
		st.refit.push(id.to_owned());
	}
	st.dirty = true;
}

/// The open HUD checklist whose popover `m` draws: its `div.sf-ck-pop`.
fn open_pop<A: 'static>(ui: &Ui<A>, m: &Mounted) -> Option<NodeId> {
	let s = m.get::<Checklist>()?;
	if !s.open || s.pill.is_none() {
		return None;
	}
	ui.children(m.el).iter().copied().find(|&c| {
		ui.node(c)
			.classes
			.iter()
			.any(|k| k.text().as_ref() == "sf-ck-pop")
	})
}

/// Light-dismisses HUD checklist `id`'s popover when it is open: input
/// outside the checklist (`root`, its pill included) closes it as a click
/// on the pill does.
fn light_dismiss<A: HasUi>(
	st: &State,
	ui: &mut Ui<A>,
	rc: &std::rc::Rc<std::cell::RefCell<State>>,
	root: NodeId,
	id: &str,
) {
	let seen: &Ui<A> = ui;
	if st.nodes.get(id).is_none_or(|m| open_pop(seen, m).is_none()) {
		return;
	}
	let (rc, id) = (std::rc::Rc::clone(rc), id.to_owned());
	ui.light_dismiss(root, None, move |app: &mut A| {
		let Ok(mut st) = rc.try_borrow_mut() else {
			return;
		};
		let ui = app.ui();
		let seen: &Ui<A> = ui;
		if st
			.nodes
			.get(&id)
			.is_some_and(|m| open_pop(seen, m).is_some())
		{
			flip_open(&mut st, ui, &id);
			st.event(serde_json::json!({ "ev": "activate", "id": id, "item": "hud" }));
		}
	});
}

/// Whether a HUD checklist's popover is open.
pub fn popover_open<A: 'static>(st: &State, ui: &Ui<A>) -> bool {
	st.nodes.values().any(|m| open_pop(ui, m).is_some())
}

/// Closes every open HUD popover (Escape), as a click on its pill does;
/// whether any closed.
pub fn dismiss<A: HasUi>(st: &mut State, ui: &mut Ui<A>) -> bool {
	let seen: &Ui<A> = ui;
	let open: Vec<String> = st
		.nodes
		.iter()
		.filter(|(_, m)| open_pop(seen, m).is_some())
		.map(|(id, _)| id.clone())
		.collect();
	for id in &open {
		flip_open(st, ui, id);
		st.event(serde_json::json!({ "ev": "activate", "id": id, "item": "hud" }));
	}
	!open.is_empty()
}

/// Bounds an open HUD popover by its pane.
///
/// Bounds an open HUD popover by the pane: it opens up from the pill and
/// ends [`POP_MARGIN`] under the top of the layer region (which covers the
/// pane), so a long list scrolls inside it instead of running off the pane
/// (`--sf-ck-room`, which its CSS `max-height` reads).
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, _node: &Node, m: &mut Mounted) {
	let ui = &mut *cx.ui;
	let Some(pop) = open_pop(ui, m) else {
		return;
	};
	let (layer, pop_r) = (ui.rect_now(cx.st.regions[2]), ui.rect_now(pop));
	if layer.h <= 0.0 || pop_r.h <= 0.0 {
		return;
	}
	let room = (cx.st.css(pop_r.y + pop_r.h - layer.y) - POP_MARGIN)
		.floor()
		.max(0.0);
	ui.style(pop).var("--sf-ck-room", Length::Px(room));
}

/// The least gap between a HUD popover and the pane's top (CSS px).
const POP_MARGIN: f32 = 8.0;

/// Draws the `full` list into `parent`.
fn full<A: HasUi>(
	ui: &mut Ui<A>,
	parent: NodeId,
	phases: &[Phase],
	folds: &[(String, bool)],
	fresh: &HashSet<String>,
	id: &str,
	rc: &std::rc::Rc<std::cell::RefCell<State>>,
) {
	let lone = phases.len() == 1 && text::plain(&phases[0].title).trim().is_empty();
	for ph in phases {
		let (done, total) = ph.progress();
		let complete = total > 0 && done == total;
		let folded = folds
			.iter()
			.find(|(p, _)| *p == ph.id)
			.map_or_else(|| ph.collapsed.unwrap_or(complete), |(_, f)| *f);
		let box_ = el(ui, parent, Tag::Div, "sf-ck-phase");
		ui.toggle_class(box_, "done", complete);
		ui.toggle_class(box_, "folded", folded && !lone);
		if !lone {
			let head = el(ui, box_, Tag::Div, "sf-ck-ph");
			ring(ui, head, done, total);
			let t = el(ui, head, Tag::Span, "t");
			text::append(ui, t, &ph.title);
			let n = el(ui, head, Tag::Span, "n");
			ui.append_text(n, &format!("{done}/{total}"));
			ui.set_attr(head, "role", "button");
			ui.set_attr(head, "tabindex", "0");
			ui.set_attr(head, "aria-expanded", if folded { "false" } else { "true" });
			let (key, phase, own) = (id.to_owned(), ph.id.clone(), std::rc::Rc::clone(rc));
			on(ui, rc, head, move |st, ui| {
				let Some(m) = st.nodes.get_mut(&key) else {
					return;
				};
				let s = m.state::<Checklist>();
				match s.folds.iter().position(|(p, _)| *p == phase) {
					Some(i) => s.folds[i].1 = !s.folds[i].1,
					None => s.folds.push((phase.clone(), !folded)),
				}
				// A fold redraws the same pill text: nothing is swapped out.
				let _ = draw_checklist(ui, m, &key, &own);
				// The redrawn popover is bounded again ([`fit`]).
				st.refit.push(key.clone());
				st.dirty = true;
			});
		}
		let items = el(ui, box_, Tag::Div, "sf-ck-items");
		for item in &ph.items {
			item_row(ui, items, item, fresh.contains(&item.id));
		}
	}
}

/// One item row.
fn item_row<A: 'static>(ui: &mut Ui<A>, parent: NodeId, item: &Item, fresh: bool) {
	let row = el(ui, parent, Tag::Div, "sf-ck-item");
	let status = match item.status.as_str() {
		s @ ("active" | "done" | "dropped" | "blocked") => s,
		_ => "pending",
	};
	ui.add_class(row, &format!("st-{status}"));
	ui.toggle_class(row, "fresh", fresh);
	let g = el(ui, row, Tag::Span, "sf-ck-g");
	ui.set_attr(g, "aria-hidden", "true");
	match status {
		"done" => {
			chips::append_icon(ui, g, Icon::Check);
		},
		"dropped" => {
			chips::append_icon(ui, g, Icon::Minus);
		},
		"blocked" => {
			chips::append_icon(ui, g, Icon::Warn);
		},
		"active" => {
			el(ui, g, Tag::I, "dot");
		},
		_ => {},
	}
	let t = el(ui, row, Tag::Span, "sf-ck-t");
	text::append(ui, t, &item.text);
	ui.set_attr(row, "aria-label", format!("{}, {status}", text::plain(&item.text)));
	if !item.note.is_empty() {
		let n = el(ui, row, Tag::Div, "sf-ck-note");
		text::append(ui, n, &item.note);
	}
}

// ─── agent ─────────────────────────────────────────────────────────────────

/// The timer key of an agent's tool or retry timer in the view's table (its
/// own row timer uses the node id).
pub fn sub_timer(id: &str) -> String {
	format!("{id}\u{1f}now")
}

/// A drawn agent row.
#[derive(Default)]
struct Agent {
	/// The row (line 1).
	row:         Option<NodeId>,
	/// Line 2.
	now:         Option<NodeId>,
	/// The children slot.
	kids:        Option<NodeId>,
	/// The node's sibling-scoped local-state identity.
	key:         LocalKey<'static>,
	/// Whether the row toggles.
	collapsible: bool,
	/// Collapsed now.
	collapsed:   bool,
	/// The `collapsed` prop last seen.
	prop:        Option<bool>,
	/// Unfolded (`open`).
	open:        bool,
	/// The `reveal` prop last seen.
	reveal:      Option<f64>,
	/// Whether this draw's `reveal` is a new request.
	revealing:   bool,
	/// The thread's Fold button node and its click action.
	fold:        Option<(String, String)>,
	/// Where focus was before a reveal took it.
	restore:     Option<NodeId>,
}

/// Statuses the row knows.
const AGENT_STATUSES: &[&str] =
	&["pending", "running", "done", "failed", "aborted", "idle", "parked"];

/// How long a first press on an unfolded agent's Kill waits for the
/// second that kills (ms).
pub const KILL_GUARD_MS: f64 = 3000.0;

/// Builds or patches an agent row (see the module docs).
fn agent<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let id = node.id().to_owned();
	if pass.first {
		let ui = &mut *cx.ui;
		let row = el(ui, m.el, Tag::Div, "sf-agent-row");
		let now = el(ui, m.el, Tag::Div, "sf-agent-now");
		let kids = el(ui, m.el, Tag::Div, "sf-agent-kids");
		m.state = Some(Box::new(Agent {
			row: Some(row),
			now: Some(now),
			kids: Some(kids),
			..Agent::default()
		}));
		let key = id.clone();
		cx.on(row, EventKind::Click, move |st: &mut State, ui, ev| {
			if crate::agents::enter(st, ui, row, ev) {
				return;
			}
			let collapsible = st
				.nodes
				.get(&key)
				.and_then(|m| m.get::<Agent>())
				.is_some_and(|s| s.collapsible);
			if collapsible && !ev.mods.primary && !view::click_selected(ui) {
				st.toggle(ui, &key);
			}
		});
		let key = id.clone();
		cx.on(row, EventKind::PointerDown, move |st: &mut State, ui, ev| {
			crate::agents::row_menu(st, ui, &key, row, ev);
		});
		let key = id.clone();
		cx.on(row, EventKind::KeyDown, move |st: &mut State, ui, ev| {
			if matches!(ev.key, Some(Key::Enter | Key::Space)) {
				ev.prevent();
				// Taken here: a host passing on what a thread leaves
				// ([`thread_focused`]) must not send it to the program too.
				ev.stop();
				st.toggle(ui, &key);
			} else if ev.key == Some(Key::Escape)
				&& !(ev.mods.shift || ev.mods.alt || ev.mods.primary || ev.mods.secondary)
			{
				fold(st, ui, &key, ev);
			}
		});
		let agent_el = m.el;
		cx.on_capture(agent_el, EventKind::Click, move |_st: &mut State, ui, ev| {
			guard_kill(ui, agent_el, ev);
		});
	}
	if pass.props {
		agent_props(cx, node, m, pass.first);
	}
	let collapsed = m.get::<Agent>().is_some_and(|s| s.collapsible) && cx.collapsed(node);
	apply_agent_collapsed(cx.ui, m, collapsed);
	let kids = m.state::<Agent>().kids;
	if let Some(kids) = kids {
		let ids: Vec<&str> = node.children().iter().map(|c| &**c).collect();
		m.kids = cx.place_children(kids, &ids);
		cx.ui.toggle_class(kids, "sf-hidden", m.kids.is_empty());
	}
	m.slot = kids;
	thread_buttons(cx, node, m);
	let agent_el = m.el;
	let s = m.state::<Agent>();
	if std::mem::take(&mut s.revealing)
		&& let Some(row) = s.row
	{
		let was = cx.ui.focused();
		if was.is_none_or(|f| !cx.ui.inclusive_ancestors(f).any(|a| a == agent_el)) {
			s.restore = was;
		}
		cx.st
			.out
			.push(Output::Reveal { id, span: None, at: RevealAt::Nearest });
		cx.ui.focus(row);
	}
}

/// Marks the buttons of an unfolded agent's `omp.agent.acts` with their
/// click action's name (`data-click`) and
/// keeps its Fold button for Escape.
fn thread_buttons<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let mut fold = None;
	let surface = cx.surface;
	let doc = surface.doc();
	let groups = doc
		.children(node)
		.filter(|c| Props(c.props()).str("role") == Some("omp.agent.acts"));
	for group in groups {
		let mut stack: Vec<&Node> = doc.children(group).collect();
		while let Some(b) = stack.pop() {
			if b.kind() != Kind::Button {
				stack.extend(doc.children(b));
				continue;
			}
			let Some(act) = Props(b.props()).obj("actions").and_then(|a| a.str("click")) else {
				continue;
			};
			let name = act.split_once('=').map_or(act, |(name, _)| name);
			if let Some(el_) = cx.st.nodes.get(b.id()).map(|bm| bm.el) {
				cx.ui.set_attr(el_, "data-click", name.to_owned());
			}
			if name == "agent.fold" {
				fold = Some((b.id().to_owned(), act.to_owned()));
			}
		}
	}
	m.state::<Agent>().fold = fold;
}

/// Escape on unfolded agent `key`'s row: runs its Fold button's action and
/// gives focus back to where a reveal took it from.
fn fold<A: 'static>(st: &mut State, ui: &mut Ui<A>, key: &str, ev: &mut stencil_ui::Event) {
	let Some(s) = st
		.nodes
		.get_mut(key)
		.and_then(|m| m.state.as_mut())
		.and_then(|s| s.downcast_mut::<Agent>())
		.filter(|s| s.open)
	else {
		return;
	};
	let Some((button, act)) = s.fold.clone() else {
		return;
	};
	let back = s.restore.take();
	ev.prevent();
	ev.stop();
	view::run_action(st, ui, &button, &act, ev);
	match back.filter(|&b| ui.contains(b) && ui.is_attached(b)) {
		Some(back) => ui.focus(back),
		// The host's own place for the keys (the pane) takes them back.
		None => ui.blur(),
	}
}

/// Whether keyboard focus is on the head of an unfolded agent in the view
/// (a reveal put it there): the keys its row does not take go on to the
/// program as from the composer, as the tray's do.
pub fn thread_focused<A: 'static>(st: &State, ui: &Ui<A>) -> bool {
	let main = st.regions[0];
	ui.focused().is_some_and(|f| {
		ui.matches(f, ".sf-agent.open > .sf-agent-row") && ui.ancestors(f).any(|a| a == main)
	})
}

/// A click on Kill inside `agent` (not a nested agent's): the first arms
/// it ("Kill? press again", [`KILL_GUARD_MS`]) and goes no further; a
/// second while armed lets the click through to the button's action.
fn guard_kill<A: HasUi>(ui: &mut Ui<A>, agent: NodeId, ev: &mut stencil_ui::Event) {
	let Some(button) = ui.closest(ev.target, "[data-click='tray.kill']") else {
		return;
	};
	if ui.closest(button, ".sf-agent") != Some(agent) {
		return;
	}
	let now = ui.now;
	let armed = ui
		.attr(button, "data-armed")
		.and_then(|v| v.text())
		.and_then(|t| t.parse::<f64>().ok());
	if armed.is_some_and(|at| now - at < KILL_GUARD_MS) {
		disarm(ui, button);
		return;
	}
	ev.stop();
	ev.prevent();
	let stamp = format!("{now}");
	ui.set_attr(button, "data-armed", stamp.clone());
	ui.set_attr(button, "data-confirm", tr!("work.kill_confirm").into_owned());
	ui.add_class(button, "armed");
	ui.after(KILL_GUARD_MS, move |app: &mut A| {
		let ui = app.ui();
		if ui.contains(button)
			&& ui
				.attr(button, "data-armed")
				.and_then(|v| v.text())
				.is_some_and(|v| *v == *stamp)
		{
			disarm(ui, button);
		}
	});
}

/// Takes the second-press ask off Kill.
fn disarm<A: 'static>(ui: &mut Ui<A>, button: NodeId) {
	ui.remove_attr(button, "data-armed");
	ui.remove_attr(button, "data-confirm");
	ui.remove_class(button, "armed");
}

/// Applies an agent's props.
fn agent_props<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, first: bool) {
	let p = Props(node.props());
	let id = node.id().to_owned();
	let status = p
		.str("status")
		.filter(|s| AGENT_STATUSES.contains(s))
		.unwrap_or("pending");
	let now = cx.env.now;
	let clock = cx.env.surfaces.clock();
	// Nested age `sent` of prop `key`, advanced by the screen clock since it
	// changed, so a redraw for another prop keeps the count.
	#[expect(clippy::cast_precision_loss, reason = "ms ages far below 2^52")]
	let aged = |key: &str, sent: f64| node.nested_age_at(key, clock).map_or(sent, |a| a as f64);
	let stats = p.obj("stats");
	let el_ = m.el;
	let s = m.state::<Agent>();
	s.key = local_key(node).into_owned();
	s.collapsible = p.flag("collapsible");
	let prop = p.bool("collapsed");
	if prop != s.prop {
		s.prop = prop;
		if !first {
			cx.st.local.collapsed.remove(&s.key);
		}
	}
	let (Some(row), Some(line2)) = (s.row, s.now) else {
		return;
	};
	let collapsible = s.collapsible;
	let open = p.flag("open");
	s.open = open;
	let reveal = p.num("reveal");
	if reveal != s.reveal {
		s.reveal = reveal;
		// A restored thread shows where it is: only a bump moves the view.
		s.revealing = !first && reveal.is_some();
	}
	let ui = &mut *cx.ui;
	for st in AGENT_STATUSES {
		ui.toggle_class(el_, &format!("st-{st}"), *st == status);
	}
	ui.toggle_class(el_, "collapsible", collapsible);
	ui.toggle_class(el_, "open", open);
	let depth = p.count("depth").unwrap_or(0).min(6);
	ui.style(el_).var("--sf-depth", depth);
	// Line 1.
	ui.clear_children(row);
	let g = el(ui, row, Tag::Span, "sf-agent-g");
	ui.set_attr(g, "aria-hidden", "true");
	let fleet = Status::of_agent(status);
	match fleet {
		Some(fleet) => {
			crate::fleet::glyph(ui, g, fleet);
		},
		// At rest (idle, parked): a quiet ring.
		None => {
			el(ui, g, Tag::I, "hollow");
		},
	}
	// Unfolded, the glyph is a pill with the state's word.
	if open && let Some(fleet) = fleet {
		let w = el(ui, g, Tag::Span, "w");
		ui.append_text(w, &fleet.word());
		ui.set_attr(g, "data-status", fleet.name());
		ui.remove_attr(g, "aria-hidden");
	} else {
		ui.remove_attr(g, "data-status");
	}
	let name = p.str("name").unwrap_or_default();
	let n = el(ui, row, Tag::Span, "sf-agent-name");
	ui.append_text(n, name);
	// On the phone a tap enters the agent ([`crate::agents::enter`]).
	let enters = cx.env.phone && !name.is_empty();
	ui.toggle_class(row, "ag-enter", enters);
	ui.toggle_class(row, "tp-press", enters);
	if enters {
		ui.set_attr(row, "data-agent", crate::agents::agent_id(name));
		ui.set_attr(row, "role", "button");
		ui.set_attr(row, "aria-label", tr!("work.open_named", name = name));
	} else {
		ui.remove_attr(row, "data-agent");
		ui.remove_attr(row, "aria-label");
	}
	if let Some(kind) = p.str("agent").filter(|a| !a.is_empty()) {
		let b = el(ui, row, Tag::Span, "sf-badge");
		stencil_kit::Badge::new(kind).mount_into(ui, b);
	}
	for badge in p.arr("badges") {
		let Some(b) = badge.as_object().map(Props) else {
			continue;
		};
		let Some(label) = b.str("text") else { continue };
		let chip = el(ui, row, Tag::Span, "sf-badge");
		stencil_kit::Badge::new(label).mount_into(ui, chip);
		if let Some(tone) = b.tone() {
			ui.set_attr(chip, "data-tone", tone.to_owned());
		}
	}
	let task = p.text("task");
	if !task.is_empty() {
		let t = el(ui, row, Tag::Span, "sf-agent-task");
		text::append(ui, t, &task);
		// The card stands in for the tooltip; this one would show over it.
		if node.card().is_none() {
			ui.set_attr(t, "title", text::plain(&task));
		}
	}
	el(ui, row, Tag::Span, "sf-sp");
	let stats_el = el(ui, row, Tag::Span, "sf-agent-stats");
	if enters {
		let chev = el(ui, row, Tag::Span, "ag-chev");
		ui.set_attr(chev, "aria-hidden", "true");
		chips::append_icon(ui, chev, Icon::ChevR);
	}
	if let Some(model) = p.str("model").filter(|m| !m.is_empty()) {
		let mc = el(ui, stats_el, Tag::Span, "model");
		if let Some(tok) = p.str("thinking") {
			let dot = el(ui, mc, Tag::I, "dot");
			ui.style(dot).text(
				P::Background,
				&crate::tokens::fill_color(tok).unwrap_or_else(|| "var(--t4)".to_owned()),
			);
		}
		ui.append_text(mc, model.rsplit('/').next().unwrap_or(model));
		ui.set_attr(mc, "title", model.to_owned());
	}
	let timer = if let Some(st) = stats {
		if let Some(tools) = st.count("tools").filter(|&n| n > 0) {
			let t = el(ui, stats_el, Tag::Span, "tools");
			chips::append_icon(ui, t, Icon::Wrench);
			ui.append_text(t, tools.format_into(&mut std::fmt::NumBuffer::new()));
			ui.set_attr(t, "title", format!("{tools} tool calls"));
		}
		if let Some(req) = st.count("requests").filter(|&n| n > 0) {
			let r = el(ui, stats_el, Tag::Span, "req");
			ui.append_text(r, &format!("{req} req"));
		}
		if let Some(done) = st.num("done").filter(|_| status == "running") {
			let pct = (done.clamp(0.0, 1.0) * 100.0).round();
			let d = el(ui, stats_el, Tag::Span, "done");
			meter::inline_ring(ui, d, pct / 100.0);
			ui.append_text(d, &format!("{pct}%"));
			ui.set_attr(d, "title", format!("~{pct}% done (agent's own estimate)"));
			ui.set_attr(d, "role", "meter");
			ui.set_attr(d, "aria-valuenow", format!("{pct}"));
		}
		if let Some(ctx) = st.num("context") {
			let frac = if ctx > 1.0 { ctx / 100.0 } else { ctx }.clamp(0.0, 1.0);
			let meter = el(ui, stats_el, Tag::Span, "sf-agent-meter");
			ui.toggle_class(meter, "warn", frac >= 0.75);
			ui.toggle_class(meter, "bad", frac >= 0.9);
			let fill = el(ui, meter, Tag::I, "fill");
			#[expect(clippy::cast_possible_truncation, reason = "a CSS percentage")]
			let width = Length::Percent((frac * 100.0) as f32);
			ui.style(fill).set(P::Width, width);
			let label = st
				.str("contextLabel")
				.map_or_else(|| format!("{:.0}% context", frac * 100.0), str::to_owned);
			ui.set_attr(meter, "title", label.clone());
			ui.set_attr(meter, "role", "meter");
			ui.set_attr(meter, "aria-label", label);
			ui.set_attr(meter, "aria-valuenow", format!("{:.0}", frac * 100.0));
		} else if let Some(tokens) = st.num("tokens").filter(|t| *t > 0.0) {
			let t = el(ui, stats_el, Tag::Span, "tok");
			ui.append_text(t, &compact(tokens));
		}
		if let Some(cost) = st.num("cost").filter(|c| *c > 0.0) {
			let c = el(ui, stats_el, Tag::Span, "cost");
			ui.append_text(
				c,
				&if cost < 0.01 {
					"<$0.01".to_owned()
				} else {
					format!("${cost:.2}")
				},
			);
		}
		let live = matches!(status, "running" | "pending");
		match (live, st.num("age"), st.num("took")) {
			(true, Some(age), _) => Some(Timer::new(now, aged("stats", age), None, Format::Short)),
			(false, _, Some(took)) | (false, Some(took), None) => {
				Some(Timer::new(now, took, Some(took), Format::Short))
			},
			_ => None,
		}
	} else {
		None
	};
	cx.st.clocks.timers.remove(&id);
	if let Some(t) = timer {
		let time = el(cx.ui, stats_el, Tag::Span, "time");
		cx.ui.set_text(time, &t.text(now));
		cx.ui.set_attr(time, "role", "timer");
		if t.stopped.is_none() {
			cx.st.clocks.timers.insert(id.clone(), (time, t));
		}
	}
	// Line 2: the tool running now, or the retry countdown.
	let ui = &mut *cx.ui;
	ui.clear_children(line2);
	let sub = sub_timer(&id);
	cx.st.clocks.timers.remove(&sub);
	let retry = p.obj("retry");
	let tool = p.obj("tool");
	let mut sub_t = None;
	if let Some(r) = retry {
		let (attempt, max) = (r.count("attempt").unwrap_or(1), r.count("max").unwrap_or(1));
		let left = r.num("delay").unwrap_or(0.0) - r.num("age").map_or_default(|a| aged("retry", a));
		let w = el(ui, line2, Tag::Span, "retry");
		ui.append_text(w, &format!("\u{21bb} retry {attempt}/{max} in "));
		let t = el(ui, w, Tag::Span, "time");
		let timer = Timer::new(now, -left, None, Format::Short).counting_down();
		ui.set_text(t, &timer.text(now));
		sub_t = Some((t, timer));
		if let Some(err) = r.str("error") {
			ui.set_attr(w, "title", err.to_owned());
		}
	} else if let (Some(t), "running") = (tool, status) {
		let tname = t.str("name").unwrap_or_default();
		let ic = el(ui, line2, Tag::Span, "ic");
		if let Some(icon) = icons::for_role(&format!("omp.tool.{tname}")) {
			chips::append_icon(ui, ic, icon);
		}
		let tn = el(ui, line2, Tag::Span, "tn");
		ui.append_text(tn, tname);
		let intent = t.text("intent");
		if !intent.is_empty() {
			let i = el(ui, line2, Tag::Span, "intent");
			// One band across the whole intent, not one per span.
			text::effect(ui, i, "shimmer");
			text::append(ui, i, &intent);
		}
		if let Some(age) = t.num("age") {
			let tt = el(ui, line2, Tag::Span, "time");
			let timer = Timer::new(now, aged("tool", age), None, Format::Short);
			ui.set_text(tt, &timer.text(now));
			sub_t = Some((tt, timer));
		}
	}
	let shown = !ui.children(line2).is_empty();
	ui.toggle_class(line2, "sf-hidden", !shown);
	if let Some((el_t, t)) = sub_t {
		cx.st.clocks.timers.insert(sub, (el_t, t));
	}
	let ui = &mut *cx.ui;
	// Accessibility.
	ui.set_attr(row, "aria-label", format!("{name}, {status}"));
	if collapsible || open {
		ui.set_attr(row, "role", "button");
		ui.set_attr(row, "tabindex", "0");
	} else {
		ui.remove_attr(row, "role");
		ui.remove_attr(row, "tabindex");
		ui.remove_attr(row, "aria-expanded");
	}
}

/// `12345` → `12K`, `1234567` → `1.2M`.
pub fn compact(n: f64) -> String {
	if n >= 1_000_000.0 {
		format!("{:.1}M", n / 1_000_000.0)
	} else if n >= 1000.0 {
		format!("{:.0}K", n / 1000.0)
	} else {
		format!("{n:.0}")
	}
}

/// Shows an agent's collapse state.
fn apply_agent_collapsed<A: 'static>(ui: &mut Ui<A>, m: &mut Mounted, collapsed: bool) {
	let el_ = m.el;
	let s = m.state::<Agent>();
	s.collapsed = collapsed;
	ui.toggle_class(el_, "collapsed", collapsed);
	if let Some(row) = s.row
		&& s.collapsible
	{
		ui.set_attr(row, "aria-expanded", if collapsed { "false" } else { "true" });
	}
}

/// The element an agent's hover card opens over: its row (line 1), so the
/// pointer on its body (the assignment, calls, report) opens none.
pub fn card_host(m: &Mounted) -> Option<NodeId> {
	m.get::<Agent>()?.row
}

/// Whether a collapsible agent is drawn collapsed; `None` for anything else.
pub fn collapsed(m: &Mounted) -> Option<bool> {
	m.get::<Agent>()
		.filter(|s| s.collapsible)
		.map(|s| s.collapsed)
}

/// Flips an agent's local collapse state (the `toggle` action); `None` for
/// anything else.
pub fn toggle<A: 'static>(ui: &mut Ui<A>, m: &mut Mounted) -> Option<layout::Toggle> {
	let s = m.get::<Agent>()?;
	if !s.collapsible {
		return None;
	}
	let collapsed = !s.collapsed;
	let key = s.key.clone();
	apply_agent_collapsed(ui, m, collapsed);
	Some(layout::Toggle { key, collapsed })
}

#[cfg(test)]
mod tests {
	use super::compact;

	#[test]
	fn token_counts_read_compactly() {
		assert_eq!(compact(950.0), "950");
		assert_eq!(compact(19_400.0), "19K");
		assert_eq!(compact(1_250_000.0), "1.2M");
	}
}
