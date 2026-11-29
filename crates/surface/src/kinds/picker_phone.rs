//! Pickers on a phone ([`crate::Env::phone`]).
//!
//! Every `picker` becomes a bottom phone sheet in the grammar of
//! `omp-phone.css`, and omp's model sheet gets its phone verbs.
//! [`super::picker`] calls in here at build, render, row draw, fit and click;
//! the desktop never reaches this module.
//!
//! - **Frame.** `.ph` on the picker's root; a grabber (`div.pk-grab`) first in
//!   the sheet; `lg`/`screen` sheets take the large detent (`.ph-lg`), `md`
//!   ones float at the medium one. Dragging the grabber or head follows the
//!   finger (`--ph-dy`, `.ph-held`); released past [`phone_sheet::DISMISS`] (or
//!   flung) it sends the picker's escape action, pulled up past
//!   [`phone_sheet::RAISE`] a medium sheet goes large (`.ph-up`, as a tap on
//!   the search pill does). The head's esc keycap is the Done capsule; the
//!   search moves under the head as a 40px pill, the scopes become a segmented
//!   control (`div.pk-seg`: Models | Roles for omp's model hub) or a chip row.
//! - **Rows.** 52px for one line, 64px for two ([`super::picker`]'s row
//!   heights): tags and facts move from the label's line and the columns to a
//!   second line (`div.pk-l2`, [`row`]). A tap applies the row at once
//!   (`select` then `activate`) and omp closes the sheet when that is what the
//!   row does. A long press (a secondary press) sends `select` and lifts a
//!   preview card with the row's facts over a menu of what omp offers for it
//!   (its actions; Copy id for machine ids): `div.pk-peek`.
//! - **Footer.** One white pill (the primary action) and at most one quiet
//!   action, else a ⋯ circle whose menu holds the rest; the escape action is
//!   the head's Done. The model sheet's footer is the session's thinking level
//!   instead (`div.pk-think`): seven stops that set it through the composer's
//!   effort chip (`thinking.set`, [`effort::LEVELS`]), unless the program sends
//!   the picker's own `level` ([`super::picker_level`]).
//! - **Roles.** In omp's roles scope a row is a role (its fallbacks fold into
//!   it) with its model's leaf on the right; a tap pushes the role's page
//!   (`div.pk-page`): its model, the fallbacks with drag handles (a drag sends
//!   `roles:earlier`/`roles:later` per slot), Add fallback, Thinking level and
//!   In the model cycle, each selecting the role first since omp's roles
//!   actions apply to its selection. Removing a fallback waits for its undo
//!   toast to leave before it sends `roles:clear` (omp has no undo).
//!
//! The agent hub's pickers (nouns `agents`, `events`) keep the desktop's
//! row clicks and get no long press. Styles: `omp-phone-pickers.css`.

use std::hash::{Hash, Hasher};

use serde_json::{Value, json};
use stencil_hash::HashMap;
use stencil_i18n::tr;
use stencil_term::Document;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, HasUi, NodeId, PointerButton, Tag, Ui,
	css::{Length, Property as P},
};

use crate::{
	Haptic,
	kinds::{chips, effort, phone_sheet, picker},
	props::Props,
	text::{self, Span},
	view::{self, Cx, Output, State},
};

/// Nouns of the agent hub's pickers, which keep the desktop's row clicks.
const HUB: [&str; 2] = ["agents", "events"];
/// Down speed (px/ms) past which a released sheet drag closes it.
const FLING: f32 = 0.8;
/// Height (px) of a role page's fallback row, the reorder's slot.
const FALLBACK_H: f32 = 64.0;
/// What a role row's long press offers, as omp's roles actions.
fn role_menu() -> [(&'static str, std::borrow::Cow<'static, str>); 4] {
	[
		("roles:pick", tr!("picker_phone.pick_model")),
		("roles:fallback", tr!("picker_phone.add_fallback")),
		("roles:thinking", tr!("picker_phone.thinking_level")),
		("roles:cycle", tr!("picker_phone.in_the_model_cycle")),
	]
}

/// The picker's elements a phone sheet rearranges.
#[derive(Clone, Copy, Debug)]
pub(super) struct Frame {
	pub root:   NodeId,
	pub dim:    NodeId,
	pub sheet:  NodeId,
	pub title:  NodeId,
	pub search: NodeId,
	pub esc:    NodeId,
	pub bar:    NodeId,
}

/// One role of omp's roles scope, with the fallbacks that follow it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Role {
	/// `role:<name>` or `chain:<model>`.
	id:        String,
	label:     String,
	detail:    String,
	/// Its model (`auto → x` when auto-selected, `—` unassigned).
	model:     String,
	thinking:  Option<String>,
	/// Its stop in the quick-switch cycle (`cycle 2`).
	cycle:     Option<String>,
	/// The fallback models, in order: `(item id, model)`.
	fallbacks: Vec<(String, String)>,
}

impl Role {
	fn chain(&self) -> bool {
		self.id.starts_with("chain:")
	}
}

/// A drag of the sheet by its grabber or head.
#[derive(Clone, Copy, Debug)]
struct Drag {
	from: f32,
	at:   f32,
	t:    f64,
	v:    f32,
}

/// A fallback being dragged to another slot.
#[derive(Clone, Copy, Debug)]
struct Grip {
	from: usize,
	to:   usize,
	y:    f32,
}

/// A fallback removed while its undo toast shows: `(role id, item id)`.
type Pending = (String, String);

/// A picker's phone parts and state ([`super::picker`]'s `PickerState`).
pub(crate) struct Phone {
	f:        Frame,
	grab:     NodeId,
	seg:      NodeId,
	think:    NodeId,
	think_h:  NodeId,
	stops:    Vec<NodeId>,
	peek:     NodeId,
	page:     NodeId,
	toast:    NodeId,
	/// The agent hub's picker: rows click as on the desktop.
	hub:      bool,
	/// omp's roles scope is shown.
	roles:    bool,
	/// The model sheet: its footer is the thinking level.
	models:   bool,
	/// The program sends the picker's own `level` (its thinking slider, or
	/// `null` where none applies): the stops stay hidden.
	leveled:  bool,
	/// The roles of the roles scope by id.
	role_map: HashMap<String, Role>,
	/// Per fact column: the unit a phone fact shows after its value.
	units:    Vec<String>,
	/// What [`render`] last drew from: scopes, actions, current, roles.
	seen:     HashMap<&'static str, u64>,
	/// The role whose page is pushed.
	open:     Option<String>,
	/// The page drawn: its role's hash and the pending removal.
	page_key: u64,
	/// The fallback rows on the page.
	fb_rows:  Vec<NodeId>,
	/// The row a long press lifted (or `None` for the ⋯ menu).
	peeked:   Option<String>,
	/// The composer's effort node and the session's level ([`fit`]).
	effort:   Option<(String, String)>,
	/// The stop tapped, until the session's level follows.
	chosen:   Option<String>,
	/// The stop under a press sliding across the stops.
	stop_at:  Option<usize>,
	drag:     Option<Drag>,
	grip:     Option<Grip>,
	pending:  Option<Pending>,
	/// Alternates the toast's animation so a new one restarts it.
	flip:     bool,
}

// ---------------------------------------------------------------- helpers

/// Creates `tag.class` under `parent`.
fn el<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let e = ui.create(tag);
	for c in class.split(' ').filter(|c| !c.is_empty()) {
		ui.add_class(e, c);
	}
	ui.append(parent, e);
	e
}

/// A `span.class` with `t`.
fn text_el<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str, t: &str) -> NodeId {
	let e = el(ui, parent, Tag::Span, class);
	ui.append_text(e, t);
	e
}

/// The first child of `parent` with class `class`.
fn child<A: 'static>(ui: &Ui<A>, parent: NodeId, class: &str) -> Option<NodeId> {
	ui.children(parent)
		.iter()
		.copied()
		.find(|&c| ui.has_class(c, class))
}

/// Attribute `name` of `n` as text.
fn attr<A: 'static>(ui: &Ui<A>, n: NodeId, name: &str) -> Option<String> {
	ui.attr(n, name)
		.and_then(|v| v.text())
		.map(|v| v.into_owned())
}

/// A stable hash of `v`.
fn hash<T: Hash>(v: &T) -> u64 {
	let mut h = stencil_hash::hasher();
	v.hash(&mut h);
	h.finish()
}

/// A hash of JSON `v` (its text).
fn hash_json(v: Option<&Value>) -> u64 {
	hash(&v.map(Value::to_string))
}

/// The leaf of a machine id: what follows its last `/`.
fn leaf(id: &str) -> &str {
	id.rsplit('/').next().unwrap_or(id)
}

/// A role's model as its row shows it: the leaf, `auto` kept as a prefix.
fn model_leaf(model: &str) -> (Option<&str>, &str) {
	match model.split_once(" → ") {
		Some((auto, model)) => (Some(auto), leaf(model)),
		None => (None, leaf(model)),
	}
}

/// `DEFAULT` → `Default`: omp's role names in sentence case.
fn title_case(s: &str) -> String {
	let mut out = String::with_capacity(s.len());
	for (i, c) in s.chars().enumerate() {
		if i == 0 {
			out.extend(c.to_uppercase());
		} else {
			out.extend(c.to_lowercase());
		}
	}
	out
}

/// The roles of omp's roles scope from its `items` and `order`: each
/// `role:`/`chain:` row with the `fallback:<key>:<i>` rows of its key.
fn read_roles(items: &[Value], order: &[Value]) -> Vec<Role> {
	let by_id: HashMap<&str, Props<'_>> = items
		.iter()
		.filter_map(|v| {
			let p = Props(v.as_object()?);
			Some((p.str("id")?, p))
		})
		.collect();
	let mut roles: Vec<Role> = Vec::new();
	for id in order.iter().filter_map(Value::as_str) {
		let Some(p) = by_id.get(id) else { continue };
		if let Some(rest) = id.strip_prefix("fallback:") {
			let key = rest.rsplit_once(':').map_or(rest, |(k, _)| k);
			let owner = roles
				.iter_mut()
				.rev()
				.find(|r| r.id.split_once(':').is_some_and(|(_, k)| k == key));
			if let Some(owner) = owner {
				owner
					.fallbacks
					.push((id.to_owned(), text::plain(&p.text("label"))));
			}
			continue;
		}
		if !(id.starts_with("role:") || id.starts_with("chain:")) {
			continue;
		}
		let facts = p.obj("facts");
		let fact = |k: &str| {
			facts
				.and_then(|f| f.get(k))
				.map(|v| text::plain(&Span::parse(v)))
		};
		let cycle = p
			.arr("badges")
			.iter()
			.filter_map(|b| b.get("text")?.as_str())
			.find(|t| t.starts_with("cycle"))
			.map(str::to_owned);
		let label = text::plain(&p.text("label"));
		roles.push(Role {
			id: id.to_owned(),
			model: fact("model").unwrap_or_else(|| label.clone()),
			label,
			detail: text::plain(&p.text("detail")),
			thinking: fact("thinking"),
			cycle,
			fallbacks: Vec::new(),
		});
	}
	roles
}

/// The menu a long press on a non-role row offers: omp's `actions` except
/// the escape one and the disabled, as `(act, label)`; `roles` drops the
/// roles actions (the role page and its menus hold them).
fn menu_actions(actions: &[Value], roles: bool) -> Vec<(String, String)> {
	actions
		.iter()
		.filter_map(|a| {
			let a = Props(a.as_object()?);
			let id = a.str("id")?;
			let escape = a
				.arr("keys")
				.iter()
				.any(|k| matches!(k.as_str(), Some("esc" | "escape")));
			let page = roles
				&& id.strip_prefix("roles:").is_some_and(|r| {
					matches!(
						r,
						"pick"
							| "fallback"
							| "clear"
							| "thinking"
							| "compaction"
							| "cycle"
							| "earlier"
							| "later"
					)
				});
			(!escape && !page && a.get("disabled").is_none_or(|d| d == &Value::Bool(false)))
				.then(|| (id.to_owned(), a.str("label").unwrap_or(id).to_owned()))
		})
		.collect()
}

/// The acts that move fallback `from` to slot `to`: `roles:earlier` or
/// `roles:later`, once per slot.
const fn reorder_acts(from: usize, to: usize) -> (&'static str, usize) {
	if to < from {
		("roles:earlier", from - to)
	} else {
		("roles:later", to - from)
	}
}

/// The item `id` of the picker's catalog (`items`, then `itemsAdd`).
fn find_item<'a>(drawn: &'a HashMap<&'static str, Value>, id: &str) -> Option<&'a Value> {
	let is = |v: &&Value| v.get("id").and_then(Value::as_str) == Some(id);
	drawn
		.get("items")
		.and_then(Value::as_array)
		.and_then(|a| a.iter().find(is))
		.or_else(|| {
			drawn
				.get("itemsPatch")
				.and_then(|p| p.get(0))
				.and_then(Value::as_array)
				.and_then(|a| a.iter().find(is))
		})
}

/// The head prop `key` (`title`, `subtitle`, `icon`, `placeholder`, `noun`).
fn head<'a>(drawn: &'a HashMap<&'static str, Value>, key: &str) -> Option<&'a Value> {
	let at = ["title", "subtitle", "icon", "placeholder", "noun"]
		.iter()
		.position(|k| *k == key)?;
	drawn.get("head")?.get(at).filter(|v| !v.is_null())
}

/// The escape action's id (what the backdrop sends).
fn close_act<A: 'static>(ui: &Ui<A>, f: Frame) -> String {
	attr(ui, f.dim, "data-v").unwrap_or_else(|| "close".to_owned())
}

/// A friendly name for a fact column's head on the preview card.
fn fact_name(head: &str) -> std::borrow::Cow<'_, str> {
	match head {
		"Ctx" => tr!("picker_phone.context"),
		"t/s" => tr!("picker_phone.speed"),
		"$/M" => std::borrow::Cow::Borrowed("$ / M"),
		"Int" => tr!("picker_phone.intelligence"),
		other => std::borrow::Cow::Borrowed(other),
	}
}

/// The unit a phone fact shows after its value: a lowercase head with a
/// slash (`t/s`); none for others.
fn unit(head: &str) -> String {
	if head.contains('/') && head.starts_with(|c: char| c.is_ascii_lowercase()) {
		head.to_owned()
	} else {
		String::new()
	}
}

// ---------------------------------------------------------------- build

/// Builds the phone parts into the picker's frame and hooks the touch.
pub(super) fn build<A: HasUi>(cx: &mut Cx<'_, A>, id: &str, f: Frame) -> Phone {
	let ui = &mut *cx.ui;
	ui.add_class(f.root, "ph");
	let grab = ui.create(Tag::Div);
	ui.add_class(grab, "pk-grab");
	ui.set_attr(grab, "aria-hidden", "true");
	let first = ui.children(f.sheet).first().copied();
	ui.insert_before(f.sheet, grab, first);
	// Head, the scope control, then the search pill.
	let head = ui.parent(f.title).unwrap_or(f.sheet);
	let after = ui
		.children(f.sheet)
		.iter()
		.position(|&c| c == head)
		.and_then(|i| ui.children(f.sheet).get(i + 1).copied());
	let seg = ui.create(Tag::Div);
	ui.add_class(seg, "pk-seg");
	ui.add_class(seg, "sf-hidden");
	ui.set_attr(seg, "role", "tablist");
	ui.insert_before(f.sheet, seg, after);
	ui.insert_before(f.sheet, f.search, after);
	ui.set_attr(f.search, "data-pk", "ph-search");
	// The esc keycap is the Done capsule.
	ui.add_class(f.esc, "tp-press");
	ui.add_class(f.esc, "tp-btn");
	text_el(ui, f.esc, "pk-done", &tr!("picker_phone.done"));
	// The session's thinking level, under the bar.
	let think = el(ui, f.sheet, Tag::Div, "pk-think sf-hidden");
	let think_h = el(ui, think, Tag::Div, "pk-think-h");
	let track = el(ui, think, Tag::Div, "pk-stops");
	ui.set_attr(track, "role", "radiogroup");
	ui.set_attr(track, "aria-label", tr!("picker_phone.thinking_level"));
	let stops = effort::LEVELS
		.iter()
		.map(|(level, short)| {
			let b = el(ui, track, Tag::Button, "pk-stop");
			ui.set_attr(b, "role", "radio");
			ui.set_attr(b, "data-pk", "stop");
			ui.set_attr(b, "data-v", *level);
			ui.append_text(b, short);
			b
		})
		.collect();
	let page = el(ui, f.sheet, Tag::Div, "pk-page sf-hidden");
	let peek = el(ui, f.sheet, Tag::Div, "pk-peek sf-hidden");
	let toast = el(ui, f.sheet, Tag::Div, "pk-toast sf-hidden");
	ui.set_attr(toast, "role", "status");

	for kind in [
		EventKind::PointerDown,
		EventKind::PointerMove,
		EventKind::PointerUp,
		EventKind::PointerCancel,
	] {
		let key = id.to_owned();
		cx.on(f.root, kind, move |st: &mut State, ui, ev| pointer(st, ui, ev, &key));
	}
	for kind in [EventKind::AnimationEnd, EventKind::AnimationCancel] {
		let key = id.to_owned();
		cx.on(toast, kind, move |st: &mut State, ui, ev| {
			if ev.target == toast {
				commit(st, ui, &key);
			}
		});
	}
	Phone {
		f,
		grab,
		seg,
		think,
		think_h,
		stops,
		peek,
		page,
		toast,
		hub: false,
		roles: false,
		models: false,
		leveled: false,
		role_map: HashMap::default(),
		units: Vec::new(),
		seen: HashMap::default(),
		open: None,
		page_key: 0,
		fb_rows: Vec::new(),
		peeked: None,
		effort: None,
		chosen: None,
		stop_at: None,
		drag: None,
		grip: None,
		pending: None,
		flip: false,
	}
}

// ---------------------------------------------------------------- render

/// Whether `key`'s hash `h` differs from what was drawn (and records it).
fn moved(seen: &mut HashMap<&'static str, u64>, key: &'static str, h: u64) -> bool {
	seen.insert(key, h) != Some(h)
}

/// Applies the props the picker drew (`drawn`) to the phone parts.
pub(super) fn render<A: 'static>(
	ui: &mut Ui<A>,
	ph: &mut Phone,
	drawn: &HashMap<&'static str, Value>,
	leveled: bool,
) {
	let f = ph.f;
	ph.leveled = leveled;
	let noun = head(drawn, "noun")
		.and_then(Value::as_str)
		.unwrap_or("items");
	let scope = drawn
		.get("scopes")
		.and_then(|s| s.get(1))
		.and_then(Value::as_str);
	ph.hub = HUB.contains(&noun);
	ph.roles = noun == "roles" && scope == Some("roles");
	let root_lg = ui.has_class(f.root, "sz-lg") || ui.has_class(f.root, "sz-screen");
	ui.toggle_class(f.root, "ph-lg", root_lg);
	ui.toggle_class(f.root, "ph-roles", ph.roles);
	let inline = ui.has_class(f.root, "pk-inline");
	ui.toggle_class(f.root, "ph-inline", inline);

	// The model sheet: browsing models (not assigning, no strip open).
	let title = head(drawn, "title").and_then(Value::as_str).unwrap_or("");
	let sub = head(drawn, "subtitle").map_or_default(|v| text::plain(&Span::parse(v)));
	let assigning = ["Assigning", "Adding", "Replacing", "New fallback"]
		.iter()
		.any(|w| sub.starts_with(w));
	let strip = drawn.get("strip").is_some_and(|s| !s.is_null());
	ph.models = noun == "models"
		&& !strip
		&& !assigning
		&& !title.contains("task")
		&& !title.starts_with("Select");

	if moved(&mut ph.seen, "scopes", hash_json(drawn.get("scopes"))) {
		draw_seg(ui, ph, drawn);
	}
	if moved(&mut ph.seen, "columns", hash_json(drawn.get("columns"))) {
		ph.units = drawn
			.get("columns")
			.and_then(Value::as_array)
			.map_or_default(|cols| {
				cols
					.iter()
					.map(|c| unit(c.get("head").and_then(Value::as_str).unwrap_or("")))
					.collect()
			});
	}
	let footer = hash(&(hash_json(drawn.get("actions")), ph.roles, ph.models, strip));
	if moved(&mut ph.seen, "actions", footer) {
		draw_footer(ui, ph, drawn, strip);
	}
	if ph.roles {
		let key = hash(&(hash_json(drawn.get("items")), hash_json(drawn.get("order"))));
		if moved(&mut ph.seen, "roles", key) {
			let order = drawn.get("order").and_then(Value::as_array);
			let items = drawn.get("items").and_then(Value::as_array);
			let roles =
				read_roles(items.map_or(&[][..], Vec::as_slice), order.map_or(&[][..], Vec::as_slice));
			ph.role_map = roles.into_iter().map(|r| (r.id.clone(), r)).collect();
		}
	}
	draw_page(ui, ph);
	draw_think(ui, ph, drawn);
}

/// The scope control: Models | Roles for omp's model hub, chips for other
/// scoped pickers, none without scopes.
fn draw_seg<A: 'static>(ui: &mut Ui<A>, ph: &Phone, drawn: &HashMap<&'static str, Value>) {
	ui.clear_children(ph.seg);
	let scopes = drawn
		.get("scopes")
		.and_then(|s| s.get(0))
		.and_then(Value::as_array)
		.map_or(&[][..], Vec::as_slice);
	let active = drawn
		.get("scopes")
		.and_then(|s| s.get(1))
		.and_then(Value::as_str);
	let has = |id: &str| {
		scopes
			.iter()
			.any(|s| s.get("id").and_then(Value::as_str) == Some(id))
	};
	let hub = has("roles") && has("all");
	ui.toggle_class(ph.seg, "sf-hidden", scopes.is_empty());
	ui.toggle_class(ph.seg, "two", hub);
	ui.toggle_class(ph.seg, "chips", !hub);
	let opts: Vec<(String, String, bool)> = if hub {
		let roles = active == Some("roles");
		vec![
			("all".to_owned(), tr!("picker_phone.models").into_owned(), !roles),
			("roles".to_owned(), tr!("picker_phone.roles").into_owned(), roles),
		]
	} else {
		scopes
			.iter()
			.filter_map(|s| {
				let p = Props(s.as_object()?);
				let id = p.str("id")?;
				Some((id.to_owned(), text::plain(&p.text("label")), Some(id) == active))
			})
			.collect()
	};
	let wrap = el(ui, ph.seg, Tag::Div, "pk-seg-in");
	for (id, label, on) in opts {
		let b = el(ui, wrap, Tag::Button, "pk-segb tp-press");
		ui.toggle_class(b, "on", on);
		ui.set_attr(b, "role", "tab");
		ui.set_attr(b, "aria-selected", if on { "true" } else { "false" });
		ui.set_attr(b, "data-pk", "seg");
		ui.set_attr(b, "data-v", id);
		ui.append_text(b, &label);
	}
}

/// The footer: the escape action is the head's Done; on the model sheet and
/// in the roles scope the rest moves to long presses and the role page;
/// elsewhere the primary stays a white pill beside one quiet action, or a ⋯
/// circle when there are more.
fn draw_footer<A: 'static>(
	ui: &mut Ui<A>,
	ph: &Phone,
	drawn: &HashMap<&'static str, Value>,
	strip: bool,
) {
	let bar = ph.f.bar;
	let actions = drawn
		.get("actions")
		.and_then(Value::as_array)
		.map_or(&[][..], Vec::as_slice);
	let rest: Vec<String> = menu_actions(actions, ph.roles)
		.into_iter()
		.map(|(id, _)| id)
		.collect();
	let hide_all = ph.models && !strip;
	let mut quiet = Vec::new();
	for b in ui.children(bar).to_vec() {
		let Some(v) = attr(ui, b, "data-v") else {
			continue;
		};
		let primary = ui.has_class(b, "primary");
		let keep = !hide_all && rest.contains(&v);
		if keep && !primary {
			quiet.push(b);
		}
		ui.toggle_class(b, "ph-x", !keep);
	}
	if quiet.len() > 1 && !strip {
		for &b in &quiet {
			ui.add_class(b, "ph-x");
		}
		let more = el(ui, bar, Tag::Button, "pk-more tp-press tp-btn");
		ui.set_attr(more, "data-pk", "more");
		ui.set_attr(more, "aria-label", tr!("picker_phone.more_actions"));
		chips::append_icon(ui, more, Icon::More);
		let first = ui.children(bar).first().copied();
		ui.insert_before(bar, more, first);
	}
	let shown = ui.children(bar).iter().any(|&b| {
		(ui.has_class(b, "pk-btn") && !ui.has_class(b, "ph-x")) || ui.has_class(b, "pk-more")
	});
	ui.toggle_class(ph.f.root, "ph-nobar", !shown);
}

/// The thinking stops on the model sheet: shown once the composer's effort
/// chip is found ([`fit`]), the session's level (or the stop just tapped)
/// lit.
fn draw_think<A: 'static>(ui: &mut Ui<A>, ph: &mut Phone, drawn: &HashMap<&'static str, Value>) {
	let on = ph.models && !ph.leveled && ph.effort.is_some();
	ui.toggle_class(ph.think, "sf-hidden", !on);
	ui.toggle_class(ph.f.root, "ph-think", on);
	if !on {
		return;
	}
	let level = ph
		.chosen
		.clone()
		.or_else(|| ph.effort.as_ref().map(|(_, l)| l.clone()))
		.unwrap_or_default();
	let lit = ph
		.stop_at
		.or_else(|| effort::LEVELS.iter().position(|(l, _)| *l == level));
	for (i, &b) in ph.stops.iter().enumerate() {
		ui.toggle_class(b, "on", Some(i) == lit);
		ui.set_attr(b, "aria-checked", if Some(i) == lit { "true" } else { "false" });
	}
	let model = drawn
		.get("current")
		.and_then(|c| c.get(0))
		.and_then(Value::as_str)
		.map_or("this session", leaf);
	let key = hash(&model);
	if moved(&mut ph.seen, "think", key) {
		ui.clear_children(ph.think_h);
		let l = el(ui, ph.think_h, Tag::Span, "l");
		ui.append_text(l, &tr!("picker_phone.thinking_for"));
		text_el(ui, l, "m", model);
	}
}

// ---------------------------------------------------------------- rows

/// Rearranges row `e` (item `id`, freshly drawn) for the phone: a press
/// tint, and in `rows` layout the tags, detail and facts on a second line;
/// roles get their model's leaf and a chevron on the right.
pub(super) fn row<A: 'static>(ui: &mut Ui<A>, e: NodeId, id: Option<&str>, rows: bool, ph: &Phone) {
	let Some(id) = id else { return };
	ui.add_class(e, "tp-press");
	if !rows {
		return;
	}
	let Some(txt) = child(ui, e, "pk-txt") else {
		return;
	};
	let Some(l1) = child(ui, txt, "pk-l1") else {
		return;
	};
	let facts = child(ui, e, "pk-facts");
	if let Some(role) = ph.role_map.get(id).filter(|_| ph.roles) {
		if let Some(label) = child(ui, l1, "pk-label").filter(|_| !role.chain()) {
			ui.set_text(label, &title_case(&role.label));
		}
		let l2 = el(ui, txt, Tag::Div, "pk-l2");
		let n = role.fallbacks.len();
		let line = match n {
			0 => role.detail.clone(),
			1 => "+1 fallback".to_owned(),
			_ => format!("+{n} fallbacks"),
		};
		text_el(ui, l2, "pk-l2t", &line);
		if let Some(d) = child(ui, l1, "pk-detail") {
			ui.remove(d);
		}
		if let Some(f) = facts {
			ui.add_class(f, "sf-hidden");
		}
		let cur = child(ui, e, "pk-cur");
		let val = ui.create(Tag::Span);
		ui.add_class(val, "pk-val");
		if !role.chain() {
			let (auto, model) = model_leaf(&role.model);
			if let Some(auto) = auto {
				text_el(ui, val, "auto", &format!("{auto} "));
			}
			ui.append_text(val, model);
		}
		ui.insert_before(e, val, cur);
		let go = ui.create(Tag::Span);
		ui.add_class(go, "pk-go");
		chips::append_icon(ui, go, Icon::ChevR);
		ui.insert_before(e, go, cur);
		return;
	}
	let l2 = el(ui, txt, Tag::Div, "pk-l2");
	if let Some(tags) = child(ui, l1, "pk-tags") {
		ui.append(l2, tags);
	}
	if let Some(d) = child(ui, l1, "pk-detail") {
		ui.append(l2, d);
	}
	if let Some(facts) = facts {
		ui.append(l2, facts);
		for (i, &fact) in ui.children(facts).to_vec().iter().enumerate() {
			let empty = ui.children(fact).is_empty();
			ui.toggle_class(fact, "nil", empty);
			if let Some(u) = ph.units.get(i).filter(|u| !u.is_empty() && !empty) {
				text_el(ui, fact, "u", &format!(" {u}"));
			}
		}
	}
	if ui.children(l2).is_empty() {
		ui.remove(l2);
	}
}

// ---------------------------------------------------------------- role page

/// Draws the pushed role page (or hides it).
fn draw_page<A: 'static>(ui: &mut Ui<A>, ph: &mut Phone) {
	let role = ph
		.open
		.as_ref()
		.filter(|_| ph.roles)
		.and_then(|id| ph.role_map.get(id))
		.cloned();
	ui.toggle_class(ph.page, "sf-hidden", role.is_none());
	ui.toggle_class(ph.f.root, "ph-page", role.is_some());
	let Some(role) = role else {
		ph.page_key = 0;
		return;
	};
	let key = hash(&(&role, &ph.pending));
	if key == ph.page_key {
		return;
	}
	ph.page_key = key;
	let close = close_act(ui, ph.f);
	let page = ph.page;
	ui.clear_children(page);
	let head = el(ui, page, Tag::Div, "pg-head");
	let back = el(ui, head, Tag::Button, "pg-back tp-press tp-btn");
	ui.set_attr(back, "data-pk", "pg-back");
	let chev = el(ui, back, Tag::Span, "pg-chev");
	chips::append_icon(ui, chev, Icon::ChevR);
	ui.append_text(back, &tr!("picker_phone.roles"));
	let title = el(ui, head, Tag::Div, "pg-title");
	if role.chain() {
		text_el(ui, title, "t", &tr!("picker_phone.fallback_chain"));
		text_el(ui, title, "sub", &role.label);
	} else {
		text_el(ui, title, "t", &title_case(&role.label));
		text_el(ui, title, "sub", &role.detail.to_lowercase());
	}
	let done = el(ui, head, Tag::Button, "pg-done tp-press tp-btn");
	ui.set_attr(done, "data-pk", "act");
	ui.set_attr(done, "data-v", close);
	ui.append_text(done, &tr!("picker_phone.done"));

	let body = el(ui, page, Tag::Div, "pg-scroll");
	text_el(
		ui,
		body,
		"pg-sec",
		&if role.chain() {
			tr!("picker_phone.protects_and_falls_back_to")
		} else {
			tr!("picker_phone.model_and_fallbacks")
		},
	);
	let group = el(ui, body, Tag::Div, "pg-group");
	// The role's own model (a chain's protected model).
	let first = el(ui, group, Tag::Div, "pg-row pg-model tp-press");
	ui.set_attr(first, "data-pk", "pg");
	ui.set_attr(first, "data-v", if role.chain() { "" } else { "roles:pick" });
	text_el(ui, first, "pg-n", "1");
	let t = el(ui, first, Tag::Div, "pg-txt");
	path_label(
		ui,
		t,
		if role.chain() {
			&role.label
		} else {
			&role.model
		},
	);
	let sub = match (&role.thinking, role.chain()) {
		(_, true) => tr!("picker_phone.protected").into_owned(),
		(Some(th), false) => tr!("picker_phone.primary_thinking", level = th),
		(None, false) => tr!("picker_phone.primary").into_owned(),
	};
	text_el(ui, t, "pg-sub", &sub);
	if !role.chain() {
		let go = el(ui, first, Tag::Span, "pk-go");
		chips::append_icon(ui, go, Icon::ChevR);
	}
	ph.fb_rows.clear();
	let shown: Vec<(usize, &(String, String))> = role
		.fallbacks
		.iter()
		.enumerate()
		.filter(|(_, (id, _))| ph.pending.as_ref().is_none_or(|(_, p)| p != id))
		.collect();
	for (n, (i, (_, model))) in shown.iter().enumerate() {
		let r = el(ui, group, Tag::Div, "pg-row pg-fb tp-press");
		ui.set_attr(r, "data-pk", "pg-fb");
		ui.set_attr(r, "data-v", i.to_string());
		text_el(ui, r, "pg-n", &(n + 2).to_string());
		let t = el(ui, r, Tag::Div, "pg-txt");
		path_label(ui, t, model);
		text_el(ui, t, "pg-sub", &tr!("picker_phone.fallback_number", number = n + 1));
		let grip = el(ui, r, Tag::Span, "pg-grip");
		ui.set_attr(grip, "data-pk", "grip");
		ui.set_attr(grip, "data-v", i.to_string());
		ui.set_attr(grip, "aria-label", tr!("picker_phone.reorder"));
		chips::append_icon(ui, grip, Icon::Grip);
		ph.fb_rows.push(r);
	}
	let add = el(ui, group, Tag::Div, "pg-row pg-add tp-press");
	ui.set_attr(add, "data-pk", "pg");
	ui.set_attr(
		add,
		"data-v",
		if role.chain() {
			"roles:pick"
		} else {
			"roles:fallback"
		},
	);
	let plus = el(ui, add, Tag::Span, "pg-plus");
	chips::append_icon(ui, plus, Icon::Plus);
	text_el(ui, add, "pg-l", &tr!("picker_phone.add_fallback"));

	text_el(ui, body, "pg-sec", &tr!("picker_phone.behaviour"));
	let group = el(ui, body, Tag::Div, "pg-group");
	if role.chain() {
		let r = el(ui, group, Tag::Div, "pg-row pg-danger tp-press");
		ui.set_attr(r, "data-pk", "pg");
		ui.set_attr(r, "data-v", "roles:clear");
		text_el(ui, r, "pg-l", &tr!("picker_phone.remove_chain"));
	} else {
		let r = el(ui, group, Tag::Div, "pg-row tp-press");
		ui.set_attr(r, "data-pk", "pg");
		ui.set_attr(r, "data-v", "roles:thinking");
		text_el(ui, r, "pg-l", &tr!("picker_phone.thinking_level"));
		text_el(ui, r, "pg-val", role.thinking.as_deref().unwrap_or("default"));
		let go = el(ui, r, Tag::Span, "pk-go");
		chips::append_icon(ui, go, Icon::ChevR);
		let r = el(ui, group, Tag::Div, "pg-row tp-press");
		ui.set_attr(r, "data-pk", "pg");
		ui.set_attr(r, "data-v", "roles:cycle");
		ui.set_attr(r, "role", "switch");
		let on = role.cycle.is_some();
		ui.set_attr(r, "aria-checked", if on { "true" } else { "false" });
		text_el(ui, r, "pg-l", &tr!("picker_phone.in_the_model_cycle"));
		if let Some(c) = &role.cycle {
			text_el(ui, r, "pg-val", c);
		}
		let sw = el(ui, r, Tag::Span, "pg-sw");
		ui.toggle_class(sw, "on", on);
		el(ui, sw, Tag::I, "");
	}
}

/// An identifier (`mono`): dim directory, strong leaf.
fn path_label<A: 'static>(ui: &mut Ui<A>, parent: NodeId, s: &str) {
	let l = el(ui, parent, Tag::Div, "pk-label mono path");
	match s.rfind('/') {
		Some(at) => {
			let (dir, name) = s.split_at(at + 1);
			text_el(ui, l, "dir", dir);
			text_el(ui, l, "name", name);
		},
		None => {
			text_el(ui, l, "name", s);
		},
	}
}

/// Shows the undo toast for the fallback just removed.
fn show_toast<A: 'static>(ui: &mut Ui<A>, ph: &mut Phone, model: &str) {
	let t = ph.toast;
	ui.clear_children(t);
	let ic = el(ui, t, Tag::Span, "ic");
	chips::append_icon(ui, ic, Icon::Check);
	text_el(ui, t, "t", &tr!("picker_phone.removed_model", model = leaf(model)));
	let undo = el(ui, t, Tag::Button, "undo tp-press tp-btn");
	ui.set_attr(undo, "data-pk", "undo");
	ui.append_text(undo, &tr!("picker_phone.undo"));
	ph.flip = !ph.flip;
	ui.remove_class(t, "sf-hidden");
	ui.toggle_class(t, "on-a", ph.flip);
	ui.toggle_class(t, "on-b", !ph.flip);
}

/// Sends the removal the toast held back, once it leaves.
fn commit<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str) {
	let Some((ph, _)) = picker::phone_of(st, id) else {
		return;
	};
	ui.add_class(ph.toast, "sf-hidden");
	let Some((_, item)) = ph.pending.take() else {
		return;
	};
	ph.page_key = 0;
	st.event(json!({ "ev": "select", "id": id, "item": item }));
	st.event(json!({ "ev": "action", "id": id, "act": "roles:clear" }));
}

// ---------------------------------------------------------------- peek

/// One menu entry of a long press: `(act, label, danger)`.
type Entry = (String, String, bool);

/// Lifts row `item`'s preview card (when `card`) over menu `entries`.
fn open_peek<A: 'static>(
	ui: &mut Ui<A>,
	ph: &mut Phone,
	drawn: &HashMap<&'static str, Value>,
	item: Option<&str>,
	card: bool,
	entries: &[Entry],
) {
	let peek = ph.peek;
	ui.clear_children(peek);
	ph.peeked = item.map(str::to_owned);
	let bg = el(ui, peek, Tag::Div, "pk-peek-bg");
	ui.set_attr(bg, "data-pk", "peek-x");
	if card && let Some(v) = item.and_then(|i| find_item(drawn, i)) {
		draw_card(ui, peek, drawn, v);
	}
	let menu = el(ui, peek, Tag::Div, "pk-pmenu");
	ui.set_attr(menu, "role", "menu");
	for (act, label, danger) in entries {
		let m = el(ui, menu, Tag::Div, "pm-i tp-press");
		ui.toggle_class(m, "danger", *danger);
		ui.set_attr(m, "role", "menuitem");
		ui.set_attr(m, "data-pk", "pm");
		ui.set_attr(m, "data-v", act.clone());
		text_el(ui, m, "l", label);
		let icon = match act.as_str() {
			"copy" => Some(Icon::Copy),
			"assign" | "roles:thinking" | "roles:fallback" | "roles:pick" => Some(Icon::ChevR),
			"remove" => Some(Icon::X),
			_ => None,
		};
		if let Some(icon) = icon {
			let ic = el(ui, m, Tag::Span, "ic");
			chips::append_icon(ui, ic, icon);
		}
	}
	ui.remove_class(peek, "sf-hidden");
	ui.add_class(ph.f.root, "ph-peek");
}

/// Closes the long-press card and menu.
fn close_peek<A: 'static>(ui: &mut Ui<A>, ph: &mut Phone) {
	ui.add_class(ph.peek, "sf-hidden");
	ui.remove_class(ph.f.root, "ph-peek");
	ui.clear_children(ph.peek);
	ph.peeked = None;
}

/// The preview card of item `v`: its id (dim prefix, strong leaf), tags and
/// the facts the desktop shows in columns.
fn draw_card<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	drawn: &HashMap<&'static str, Value>,
	v: &Value,
) {
	let Some(p) = v.as_object().map(Props) else {
		return;
	};
	let card = el(ui, parent, Tag::Div, "pk-pcard");
	let label = text::plain(&p.text("label"));
	if p.flag("mono") {
		path_label(ui, card, &label);
	} else {
		text_el(ui, card, "pc-t", &label);
	}
	let detail = p.text("detail");
	if !detail.is_empty() {
		let d = el(ui, card, Tag::Div, "pc-d");
		text::append(ui, d, &detail);
	}
	let tags = el(ui, card, Tag::Div, "pc-tags");
	for b in p.arr("badges") {
		let Some(b) = b.as_object().map(Props) else {
			continue;
		};
		let e = text_el(ui, tags, "pk-badge", b.str("text").unwrap_or_default());
		if let Some(t) = b.str("tone") {
			ui.set_attr(e, "data-tone", t.to_owned());
		}
	}
	for c in p.arr("chips") {
		let Some(c) = c.as_object().map(Props) else {
			continue;
		};
		let e = el(ui, tags, Tag::Span, "pk-chip");
		ui.toggle_class(e, "on", c.flag("on"));
		ui.toggle_class(e, "auto", c.flag("auto"));
		if let Some(dot) = c.str("dot") {
			let d = el(ui, e, Tag::I, "pk-cdot");
			ui.style(d).text(
				P::Background,
				&crate::tokens::fill_color(dot).unwrap_or_else(|| "var(--t3)".to_owned()),
			);
		}
		ui.append_text(e, c.str("text").unwrap_or_default());
	}
	if ui.children(tags).is_empty() {
		ui.remove(tags);
	}
	let facts = p.obj("facts");
	let columns = drawn
		.get("columns")
		.and_then(Value::as_array)
		.map_or(&[][..], Vec::as_slice);
	let grid = el(ui, card, Tag::Div, "pc-facts");
	for c in columns {
		let Some(c) = c.as_object().map(Props) else {
			continue;
		};
		let (Some(col), Some(f)) = (c.str("id"), facts) else {
			continue;
		};
		let Some(val) = f.get(col) else { continue };
		let head = c.str("head").unwrap_or(col);
		let cell = el(ui, grid, Tag::Div, "pc-f");
		text_el(ui, cell, "k", &fact_name(head));
		let v = el(ui, cell, Tag::Span, "v");
		match (c.str("format"), val.as_f64()) {
			(Some("bar"), Some(n)) => {
				let track = el(ui, v, Tag::Span, "pk-meter");
				let fill = el(ui, track, Tag::I, "");
				#[expect(clippy::cast_possible_truncation, reason = "a CSS percentage")]
				let pct = (n.clamp(0.0, 1.0) * 100.0) as f32;
				ui.style(fill).set(P::Width, Length::Percent(pct));
				if let Some(t) = p.str("title") {
					text_el(ui, v, "n", t.rsplit(' ').next().unwrap_or(t));
				}
			},
			(_, Some(n)) => {
				ui.append_text(v, &picker::compact(n));
			},
			_ => text::append(ui, v, &Span::parse(val)),
		}
		let u = unit(head);
		if !u.is_empty() {
			text_el(ui, v, "u", &format!(" {u}"));
		}
	}
	if ui.children(grid).is_empty() {
		ui.remove(grid);
	}
}

/// What a long press on row `item` offers.
fn row_menu(ph: &Phone, drawn: &HashMap<&'static str, Value>, item: &str) -> Vec<Entry> {
	if let Some(role) = ph.role_map.get(item).filter(|_| ph.roles) {
		if role.chain() {
			return vec![
				("roles:pick".to_owned(), tr!("picker_phone.add_fallback").into_owned(), false),
				("roles:clear".to_owned(), tr!("picker_phone.remove_chain").into_owned(), true),
			];
		}
		let mut out: Vec<Entry> = role_menu()
			.into_iter()
			.map(|(act, label)| {
				let label = match act {
					"roles:cycle" if role.cycle.is_some() => tr!("picker_phone.leave_the_model_cycle"),
					"roles:cycle" => tr!("picker_phone.add_to_the_model_cycle"),
					_ => label,
				};
				(act.to_owned(), label.into_owned(), false)
			})
			.collect();
		if !role.model.starts_with("auto") && role.model != "\u{2014}" {
			out.push(("roles:clear".to_owned(), tr!("picker_phone.clear_model").into_owned(), true));
		}
		return out;
	}
	let actions = drawn
		.get("actions")
		.and_then(Value::as_array)
		.map_or(&[][..], Vec::as_slice);
	let mut out: Vec<Entry> = menu_actions(actions, ph.roles)
		.into_iter()
		.map(|(act, label)| (act, label, false))
		.collect();
	if find_item(drawn, item).is_some_and(|v| v.get("mono") == Some(&Value::Bool(true))) {
		out.push(("copy".to_owned(), tr!("picker_phone.copy_id").into_owned(), false));
	}
	out
}

/// What a long press on fallback `i` of the open role offers.
fn fallback_menu(role: &Role, i: usize) -> Vec<Entry> {
	let mut out = Vec::new();
	if i > 0 {
		out.push(("roles:earlier".to_owned(), tr!("picker_phone.move_up").into_owned(), false));
	}
	if i + 1 < role.fallbacks.len() {
		out.push(("roles:later".to_owned(), tr!("picker_phone.move_down").into_owned(), false));
	}
	out.push(("roles:pick".to_owned(), tr!("picker_phone.replace").into_owned(), false));
	out.push(("remove".to_owned(), tr!("picker_phone.remove").into_owned(), true));
	out
}

// ---------------------------------------------------------------- fit

/// After layout: finds the composer's effort chip (the session's thinking
/// level) for the stops; true when the DOM changed.
pub(super) fn fit<A: 'static>(
	ui: &mut Ui<A>,
	st: &State,
	doc: &Document,
	ph: &mut Phone,
	drawn: &HashMap<&'static str, Value>,
) -> bool {
	let effort = if ph.models && !ph.leveled {
		effort::session(st, doc)
	} else {
		None
	};
	if effort == ph.effort {
		return false;
	}
	if effort.as_ref().map(|(_, l)| l) != ph.effort.as_ref().map(|(_, l)| l) {
		ph.chosen = None;
	}
	ph.effort = effort;
	draw_think(ui, ph, drawn);
	true
}

// ---------------------------------------------------------------- input

/// Sends `select {item}` then `activate {item}` (a phone tap).
fn apply(st: &mut State, id: &str, item: &str) {
	st.event(json!({ "ev": "select", "id": id, "item": item }));
	st.event(json!({ "ev": "activate", "id": id, "item": item }));
}

/// Selects `item` and runs omp's action `act` on it.
fn act_on(st: &mut State, id: &str, item: &str, act: &str) {
	st.event(json!({ "ev": "select", "id": id, "item": item }));
	st.event(json!({ "ev": "action", "id": id, "act": act }));
}

/// A tap on row `item` (`off`: disabled) of picker `id`; false when the
/// desktop's row click should run (the agent hub's pickers, disabled rows).
pub(super) fn tap<A: 'static>(
	st: &mut State,
	ui: &mut Ui<A>,
	id: &str,
	item: &str,
	off: bool,
) -> bool {
	let Some((ph, _)) = picker::phone_of(st, id) else {
		return false;
	};
	if ph.hub || off {
		return false;
	}
	if ph.roles && ph.role_map.contains_key(item) {
		ph.open = Some(item.to_owned());
		draw_page(ui, ph);
		st.event(json!({ "ev": "select", "id": id, "item": item }));
		return true;
	}
	apply(st, id, item);
	st.out.push(Output::Haptic(Haptic::Selection));
	true
}

/// A tap on a scope, tab or strip chip: the selection haptic on a phone.
pub(super) fn chip_tap(st: &mut State, id: &str) {
	if picker::phone_of(st, id).is_some() {
		st.out.push(Output::Haptic(Haptic::Selection));
	}
}

/// A click on a phone part of picker `id` (`kind`/`v` its `data-pk`/`data-v`).
pub(super) fn click<A: 'static>(
	st: &mut State,
	ui: &mut Ui<A>,
	ev: &Event,
	id: &str,
	kind: &str,
	v: &str,
) {
	let Some((ph, drawn)) = picker::phone_of(st, id) else {
		return;
	};
	match kind {
		"seg" => {
			st.out.push(Output::Haptic(Haptic::Selection));
			st.event(json!({ "ev": "action", "id": id, "act": "scope", "value": v }));
		},
		"ph-search" => {
			if !ui.has_class(ph.f.root, "ph-lg") && !ui.has_class(ph.f.root, "ph-up") {
				ui.add_class(ph.f.root, "ph-up");
				st.out.push(Output::Haptic(Haptic::Light));
			}
		},
		"pg-back" => {
			ph.open = None;
			draw_page(ui, ph);
		},
		"pg" => {
			let Some(role) = ph.open.clone() else { return };
			if v.is_empty() {
				return;
			}
			if v == "roles:cycle" {
				st.out.push(Output::Haptic(Haptic::Selection));
			}
			act_on(st, id, &role, v);
		},
		"pg-fb" => {
			let Some(role) = ph.open.as_ref().and_then(|r| ph.role_map.get(r)) else {
				return;
			};
			let Some((item, _)) = v.parse::<usize>().ok().and_then(|i| role.fallbacks.get(i)) else {
				return;
			};
			let item = item.clone();
			act_on(st, id, &item, "roles:pick");
		},
		"undo" => {
			ph.pending = None;
			ui.add_class(ph.toast, "sf-hidden");
			draw_page(ui, ph);
		},
		"more" => {
			let actions = drawn
				.get("actions")
				.and_then(Value::as_array)
				.map_or(&[][..], Vec::as_slice);
			let entries: Vec<Entry> = menu_actions(actions, ph.roles)
				.into_iter()
				.filter(|(act, _)| {
					ui.children(ph.f.bar).iter().any(|&b| {
						attr(ui, b, "data-v").as_deref() == Some(act.as_str())
							&& !ui.has_class(b, "primary")
					})
				})
				.map(|(act, label)| (act, label, false))
				.collect();
			open_peek(ui, ph, drawn, None, false, &entries);
		},
		"peek-x" => close_peek(ui, ph),
		"pm" => menu_pick(st, ui, ev, id, v),
		_ => {},
	}
}

/// A pick in the long-press (or ⋯) menu: omp's action on the row the long
/// press selected; Copy id copies it; a fallback's Remove waits for its
/// undo toast.
fn menu_pick<A: 'static>(st: &mut State, ui: &mut Ui<A>, _ev: &Event, id: &str, act: &str) {
	let Some((ph, _)) = picker::phone_of(st, id) else {
		return;
	};
	let item = ph.peeked.clone();
	close_peek(ui, ph);
	match (act, item) {
		("copy", Some(item)) => {
			st.out
				.push(Output::Copy { text: item, node: Some(id.to_owned()) });
		},
		("remove", Some(item)) => {
			let role = ph.open.clone().unwrap_or_default();
			let model = ph
				.role_map
				.get(&role)
				.and_then(|r| r.fallbacks.iter().find(|(f, _)| *f == item))
				.map_or_default(|(_, m)| m.clone());
			// A removal still waiting goes now.
			let earlier = ph.pending.replace((role, item));
			show_toast(ui, ph, &model);
			draw_page(ui, ph);
			if let Some((_, earlier)) = earlier {
				act_on(st, id, &earlier, "roles:clear");
			}
		},
		(act, _) => st.event(json!({ "ev": "action", "id": id, "act": act })),
	}
}

/// The pointer on the picker: the sheet drag (grabber, head), long presses
/// (rows, fallbacks), the stops slid across and fallbacks dragged by their
/// handle.
fn pointer<A: 'static>(st: &mut State, ui: &mut Ui<A>, ev: &mut Event, id: &str) {
	let zoom = st.zoom.max(0.01);
	let now = ui.now;
	let Some((ph, drawn)) = picker::phone_of(st, id) else {
		return;
	};
	match ev.kind {
		EventKind::PointerDown if ev.button == PointerButton::Secondary => {
			// A long press: lift the row's card, or a fallback's menu.
			if let Some(r) = ui.closest(ev.target, ".pg-fb") {
				let Some(role) = ph.open.as_ref().and_then(|r| ph.role_map.get(r)).cloned() else {
					return;
				};
				let Some(i) = attr(ui, r, "data-v").and_then(|v| v.parse::<usize>().ok()) else {
					return;
				};
				let Some((item, _)) = role.fallbacks.get(i).cloned() else {
					return;
				};
				ev.stop();
				let entries = fallback_menu(&role, i);
				open_peek(ui, ph, drawn, Some(&item), false, &entries);
				st.event(json!({ "ev": "select", "id": id, "item": item }));
				st.out.push(Output::Haptic(Haptic::Medium));
				return;
			}
			if ph.hub {
				return;
			}
			let Some(r) = ui.closest(ev.target, ".pk-row[data-pk='row']") else {
				return;
			};
			if ui.has_class(r, "off") {
				return;
			}
			let Some(item) = attr(ui, r, "data-v") else {
				return;
			};
			ev.stop();
			let entries = row_menu(ph, drawn, &item);
			let card = !ph.roles;
			open_peek(ui, ph, drawn, Some(&item), card, &entries);
			st.event(json!({ "ev": "select", "id": id, "item": item }));
			st.out.push(Output::Haptic(Haptic::Medium));
		},
		EventKind::PointerDown if ev.button == PointerButton::Primary => {
			if let Some(g) = ui.closest(ev.target, ".pg-grip") {
				let Some(i) = attr(ui, g, "data-v").and_then(|v| v.parse::<usize>().ok()) else {
					return;
				};
				let Some(slot) = ph.fb_rows.iter().position(|&r| {
					attr(ui, r, "data-v").and_then(|v| v.parse::<usize>().ok()) == Some(i)
				}) else {
					return;
				};
				ev.prevent();
				ph.grip = Some(Grip { from: slot, to: slot, y: ev.y });
				ui.add_class(ph.fb_rows[slot], "lift");
				st.out.push(Output::Haptic(Haptic::Light));
				return;
			}
			if let Some(s) = ui.closest(ev.target, ".pk-stop") {
				ph.stop_at = ph.stops.iter().position(|&b| b == s);
				ev.prevent();
				draw_think(ui, ph, drawn);
				return;
			}
			let on_sheet_head = ui
				.inclusive_ancestors(ev.target)
				.any(|n| n == ph.grab || ui.parent(ph.f.title) == Some(n));
			if on_sheet_head && ui.closest(ev.target, "button").is_none() {
				ph.drag = Some(Drag { from: ev.y, at: ev.y, t: now, v: 0.0 });
				ev.prevent();
			}
		},
		EventKind::PointerMove => {
			if let Some(g) = &mut ph.grip {
				ev.prevent();
				let dy = (ev.y - g.y) / zoom;
				#[expect(
					clippy::cast_possible_truncation,
					clippy::cast_sign_loss,
					clippy::cast_precision_loss,
					reason = "a slot index"
				)]
				let to = ((g.from as f32 + dy / FALLBACK_H).round().max(0.0) as usize)
					.min(ph.fb_rows.len().saturating_sub(1));
				let g = *g;
				for (k, &r) in ph.fb_rows.iter().enumerate() {
					let shift = if k == g.from {
						dy
					} else if g.from < to && k > g.from && k <= to {
						-FALLBACK_H
					} else if to < g.from && k >= to && k < g.from {
						FALLBACK_H
					} else {
						0.0
					};
					ui.style(r).var("--pg-dy", Length::Px(shift));
				}
				if let Some(g) = &mut ph.grip {
					g.to = to;
				}
				if to != g.to {
					st.out.push(Output::Haptic(Haptic::Selection));
				}
				return;
			}
			if ph.stop_at.is_some() {
				ev.prevent();
				let x = ev.x;
				let at = ph.stops.iter().position(|&b| {
					let r = ui.rect(b);
					x >= r.x && x < r.x + r.w
				});
				if at.is_some() && at != ph.stop_at {
					ph.stop_at = at;
					draw_think(ui, ph, drawn);
					st.out.push(Output::Haptic(Haptic::Selection));
				}
				return;
			}
			let root = ph.f.root;
			let Some(d) = &mut ph.drag else { return };
			ev.prevent();
			let dt = (now - d.t).max(1.0);
			#[expect(clippy::cast_possible_truncation, reason = "ms")]
			let v = (ev.y - d.at) / dt as f32;
			d.v = v;
			d.at = ev.y;
			d.t = now;
			let dy = (d.at - d.from) / zoom;
			follow(ui, root, dy);
		},
		EventKind::PointerUp | EventKind::PointerCancel => {
			let cancel = ev.kind == EventKind::PointerCancel;
			if let Some(g) = ph.grip.take() {
				for &r in &ph.fb_rows {
					ui.style(r).var("--pg-dy", Length::Px(0.0));
					ui.remove_class(r, "lift");
				}
				if cancel || g.to == g.from {
					return;
				}
				let Some(role) = ph.open.as_ref().and_then(|r| ph.role_map.get(r)) else {
					return;
				};
				let slot = |s: usize| {
					attr(ui, ph.fb_rows[s], "data-v")
						.and_then(|v| v.parse::<usize>().ok())
						.and_then(|i| role.fallbacks.get(i))
						.map(|(item, _)| item.clone())
				};
				let Some(item) = slot(g.from) else { return };
				st.out.push(Output::Haptic(Haptic::Light));
				let (act, n) = reorder_acts(g.from, g.to);
				st.event(json!({ "ev": "select", "id": id, "item": item }));
				for _ in 0..n {
					st.event(json!({ "ev": "action", "id": id, "act": act }));
				}
				return;
			}
			if let Some(at) = ph.stop_at.take() {
				if cancel {
					draw_think(ui, ph, drawn);
					return;
				}
				let level = effort::LEVELS[at].0;
				ph.chosen = Some(level.to_owned());
				draw_think(ui, ph, drawn);
				let node = ph.effort.as_ref().map(|(n, _)| n.clone());
				st.out.push(Output::Haptic(Haptic::Selection));
				if let Some(node) = node {
					view::run_action(st, ui, &node, &effort::set_act(level), ev);
				}
				return;
			}
			let root = ph.f.root;
			let Some(d) = ph.drag.take() else { return };
			follow(ui, root, 0.0);
			if cancel {
				return;
			}
			let dy = (d.at - d.from) / zoom;
			if dy > phone_sheet::DISMISS || (dy > 16.0 && d.v > FLING) {
				let close = close_act(ui, ph.f);
				st.event(json!({ "ev": "action", "id": id, "act": close }));
			} else if dy < -phone_sheet::RAISE
				&& !ui.has_class(root, "ph-up")
				&& !ui.has_class(root, "ph-lg")
			{
				ui.add_class(root, "ph-up");
				st.out.push(Output::Haptic(Haptic::Light));
			} else if dy > 24.0 && ui.has_class(root, "ph-up") {
				ui.remove_class(root, "ph-up");
				st.out.push(Output::Haptic(Haptic::Light));
			}
		},
		_ => {},
	}
}

/// Moves the sheet of picker `root` `dy` CSS px down (none at 0; up
/// rubber-bands to a third).
fn follow<A: 'static>(ui: &mut Ui<A>, root: NodeId, dy: f32) {
	ui.toggle_class(root, "ph-held", dy != 0.0);
	let dy = if dy < 0.0 { dy / 3.0 } else { dy };
	ui.style(root).var("--ph-dy", Length::Px(dy));
}

/// The picker goes: a removal its toast still held back is sent now.
pub(super) fn unmount(st: &mut State, id: &str, ph: &Phone) {
	if let Some((_, item)) = &ph.pending {
		act_on(st, id, item, "roles:clear");
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn roles_gather_their_fallbacks() {
		let items = json!([
			{ "id": "role:default", "label": "DEFAULT", "detail": "Default",
			  "facts": { "model": "demo/demo", "thinking": "high" },
			  "badges": [{ "text": "cycle 2", "tone": "accent" }] },
			{ "id": "fallback:default:0", "label": "anthropic/claude-sonnet-4-6", "depth": 1 },
			{ "id": "fallback:default:1", "label": "openai/gpt-5.5", "depth": 1 },
			{ "id": "role:tiny", "label": "TINY", "facts": { "model": "auto \u{2192} anthropic/claude-haiku-4-5" } },
			{ "id": "chain:anthropic/*", "label": "anthropic/*", "mono": true },
			{ "id": "fallback:anthropic/*:0", "label": "openrouter/anthropic/claude-sonnet-4.6" },
			{ "id": "newRole", "label": "New role…" }
		]);
		let order = json!([
			{ "group": "chat", "label": "Chat roles" },
			"role:default", "fallback:default:0", "fallback:default:1", "role:tiny",
			"newRole", "chain:anthropic/*", "fallback:anthropic/*:0"
		]);
		let roles = read_roles(items.as_array().expect("items"), order.as_array().expect("order"));
		let ids: Vec<&str> = roles.iter().map(|r| r.id.as_str()).collect();
		assert_eq!(ids, ["role:default", "role:tiny", "chain:anthropic/*"]);
		assert_eq!(roles[0].cycle.as_deref(), Some("cycle 2"));
		assert_eq!(roles[0].thinking.as_deref(), Some("high"));
		let fb: Vec<&str> = roles[0].fallbacks.iter().map(|(_, m)| m.as_str()).collect();
		assert_eq!(fb, ["anthropic/claude-sonnet-4-6", "openai/gpt-5.5"]);
		assert!(roles[1].fallbacks.is_empty());
		assert_eq!(roles[2].fallbacks[0].0, "fallback:anthropic/*:0");
		assert!(roles[2].chain());
	}

	#[test]
	fn model_leaves_keep_auto() {
		assert_eq!(model_leaf("anthropic/claude-opus-4-8"), (None, "claude-opus-4-8"));
		assert_eq!(model_leaf("auto \u{2192} web/parallel"), (Some("auto"), "parallel"));
		assert_eq!(model_leaf("\u{2014}"), (None, "\u{2014}"));
		assert_eq!(title_case("DEFAULT"), "Default");
	}

	#[test]
	fn the_menu_leaves_escape_disabled_and_page_actions_out() {
		let actions = json!([
			{ "id": "use", "label": "Use for session", "keys": ["enter"], "primary": true },
			{ "id": "task", "label": "Task model" },
			{ "id": "off", "label": "Off", "disabled": "No model selected" },
			{ "id": "close", "label": "Close", "keys": ["esc"] },
			{ "id": "roles:pick", "label": "Pick model" },
			{ "id": "roles:new", "label": "New role" }
		]);
		let acts = |roles| -> Vec<String> {
			menu_actions(actions.as_array().expect("actions"), roles)
				.into_iter()
				.map(|(a, _)| a)
				.collect()
		};
		assert_eq!(acts(false), ["use", "task", "roles:pick", "roles:new"]);
		assert_eq!(acts(true), ["use", "task", "roles:new"]);
	}

	#[test]
	fn reorders_step_one_slot_per_act() {
		assert_eq!(reorder_acts(2, 0), ("roles:earlier", 2));
		assert_eq!(reorder_acts(0, 1), ("roles:later", 1));
	}

	#[test]
	fn units_follow_lowercase_slash_heads() {
		assert_eq!(unit("t/s"), "t/s");
		assert_eq!(unit("$/M"), "");
		assert_eq!(unit("Ctx"), "");
	}
}
