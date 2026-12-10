//! The outline's event handlers: keys, pointer, the inline editor, the
//! filter, the context menu, and the edits they make.
//!
//! | Keys | Does |
//! |---|---|
//! | ↑ ↓, Home End, Page Up/Down | move the selection |
//! | ← → | fold / go to the parent; unfold / go to the first child |
//! | ⏎ | edit the value (toggles a boolean, opens the enum picker) |
//! | typing | starts editing the value with what was typed |
//! | ⇥ ⇧⇥ (editing) | commit and edit the next / previous value |
//! | Esc (editing) | cancel |
//! | ⌘⏎ (multiline editor) | save; plain ⏎ inserts a line break |
//! | F2 | rename the key |
//! | ⌘↑ ⌘↓ | move the entry among its siblings |
//! | ⌘D | duplicate |
//! | ⌫ | delete |
//! | ⌥⏎ | edit the comment above |
//! | ⌘⏎ | insert a sibling after (shape from its siblings) |
//! | ⇧⌘C | copy the path |
//! | ⌘C / ⌘V | copy the value as JSON / paste JSON as a value or sibling |
//! | ⌘. | apply the schema's fix |
//! | ⇧F10, the menu key | the context menu |

use std::sync::Arc;

use serde_json::{Map as JsonMap, Value as Json};
use stencil_data::{Format, NodeId, Seg, Tree, Value, schema::Fix};
use stencil_i18n::tr;
use stencil_kit::MenuItem;
use stencil_textbuf::{ChangeSet, EditKind, Rope};
use stencil_ui::{
	BeforeInput, EditCommand, Event, EventKind, Key, NodeId as El, PointerButton, Tag, Ui,
};

use super::{
	Drag, EditStart, Editing, Like, OutlineView, PopValue, Target,
	model::{self, Kind, Row, Typed},
	ops::{self, Step, Val},
	outline,
};
use crate::{EditorHost, EditorMut};

/// Edits to make and the path to select after them.
type Edit = (Vec<Step>, Option<Vec<Seg>>);

/// A row's action part: its `data-act` and `data-n`.
type Part = (String, usize);

/// The elements handlers are wired to.
pub(super) struct Nodes {
	pub root:      El,
	pub list:      El,
	pub find_in:   El,
	pub find_x:    El,
	pub edit_in:   El,
	pub pop:       El,
	pub pop_link:  El,
	pub ribbon_go: El,
	pub card_go:   El,
}

/// Wires the outline's listeners (one set per element; rows delegate to
/// the list).
pub(super) fn wire<A: EditorHost>(ui: &mut Ui<A>, id: u64, n: &Nodes) {
	ui.on(n.root, EventKind::KeyDown, move |app: &mut A, ev| keydown(app, id, ev));
	ui.on(n.root, EventKind::BeforeInput, move |app: &mut A, ev| before_input(app, id, ev));
	ui.on(n.root, EventKind::PointerUp, move |app: &mut A, ev| drag_end(app, id, ev));
	ui.on(n.list, EventKind::PointerDown, move |app: &mut A, ev| pointer_down(app, id, ev));
	ui.on(n.list, EventKind::Click, move |app: &mut A, ev| click(app, id, ev));
	ui.on(n.list, EventKind::DblClick, move |app: &mut A, ev| double(app, id, ev));
	ui.on(n.list, EventKind::PointerMove, move |app: &mut A, ev| drag_move(app, id, ev));
	ui.on(n.find_in, EventKind::Input, move |app: &mut A, _| filtered(app, id));
	ui.on(n.find_in, EventKind::KeyDown, move |app: &mut A, ev| find_key(app, id, ev));
	ui.on(n.find_x, EventKind::Click, move |app: &mut A, _| close_find(app, id));
	ui.on(n.edit_in, EventKind::KeyDown, move |app: &mut A, ev| edit_key(app, id, ev));
	ui.on(n.edit_in, EventKind::Input, move |app: &mut A, _| edit_input(app, id));
	ui.on(n.edit_in, EventKind::Blur, move |app: &mut A, _| {
		if outline(app, id)
			.is_some_and(|(_, o)| o.editing.as_ref().is_some_and(|e| e.expanded.is_none()))
		{
			commit(app, id, None, false);
		}
	});
	ui.on(n.pop, EventKind::PointerDown, move |app: &mut A, ev| pop_press(app, id, ev));
	ui.on(n.pop_link, EventKind::Click, move |app: &mut A, ev| {
		let url = app
			.ui()
			.attr(ev.current, "data-url")
			.and_then(|v| v.text().map(|t| t.into_owned()));
		if let Some(url) = url {
			app.open_url(&url);
		}
	});
	ui.on(n.ribbon_go, EventKind::Click, move |app: &mut A, _| go_error(app, id));
	ui.on(n.card_go, EventKind::Click, move |app: &mut A, _| go_error(app, id));
}

/// Mounts row `i` (the virtual container's builder).
pub(super) fn mount_row<A: EditorHost>(app: &mut A, id: u64, i: usize) -> El {
	match outline(app, id) {
		Some((ui, o)) => o.row_el(ui, i),
		None => app.ui().create(Tag::Div),
	}
}

/// Takes row `i`'s element back (the virtual container's releaser).
pub(super) fn unmount_row<A: EditorHost>(app: &mut A, id: u64, i: usize, el: El) {
	match outline(app, id) {
		Some((_, o)) => o.release(i, el),
		None => app.ui().remove(el),
	}
}

/// What a key or menu item does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Act {
	Step(isize),
	First,
	Last,
	Left,
	Right,
	Activate,
	Rename,
	Insert,
	Duplicate,
	MoveBy(isize),
	Delete,
	Comment,
	CopyPath,
	CopyValue,
	Fix,
	Find,
	Escape,
	Menu,
}

/// Keys on the rows (see the module docs).
fn keydown<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if ev.target != ev.current {
		return;
	}
	let Some(press) = ev.key_press() else {
		return;
	};
	if app.keeps(&press) {
		return;
	}
	let m = press.mods;
	let (cmd, shift, alt) = (m.primary, m.shift, m.alt);
	let act = match press.key.lowercase() {
		Key::Up if cmd => Act::MoveBy(-1),
		Key::Down if cmd => Act::MoveBy(1),
		Key::Up => Act::Step(-1),
		Key::Down => Act::Step(1),
		Key::PageUp => Act::Step(-12),
		Key::PageDown => Act::Step(12),
		Key::Home => Act::First,
		Key::End => Act::Last,
		Key::Left if !cmd => Act::Left,
		Key::Right if !cmd => Act::Right,
		Key::Enter if cmd => Act::Insert,
		Key::Enter if alt => Act::Comment,
		Key::Enter if !shift => Act::Activate,
		Key::Space if !cmd => Act::Activate,
		Key::F(2) => Act::Rename,
		Key::F(10) if shift => Act::Menu,
		Key::Other(stencil_ui::Code::ContextMenu) => Act::Menu,
		Key::Char('d') if cmd && !shift && !alt => Act::Duplicate,
		Key::Char('c') if cmd && shift && !alt => Act::CopyPath,
		Key::Char('.') if cmd => Act::Fix,
		Key::Char('f') if cmd && !shift && !alt => Act::Find,
		Key::Backspace | Key::Delete if !cmd => Act::Delete,
		Key::Escape => Act::Escape,
		_ => return,
	};
	if act == Act::Escape
		&& !outline(app, id).is_some_and(|(_, o)| !o.query.is_empty() || o.drag.is_some())
	{
		return;
	}
	ev.prevent();
	ev.stop();
	act_on(app, id, act);
}

/// Typed text, Copy and Paste on the rows.
fn before_input<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if ev.target != ev.current {
		return;
	}
	let Some(input) = ev.before_input.clone() else {
		return;
	};
	match input {
		BeforeInput::Insert(text) => {
			ev.prevent();
			if text.chars().any(|c| !c.is_control()) && text != " " {
				type_to_edit(app, id, &text);
			}
		},
		BeforeInput::Paste(text) => {
			ev.prevent();
			paste(app, id, &text);
		},
		BeforeInput::Command(EditCommand::Copy) => {
			ev.prevent();
			act_on(app, id, Act::CopyValue);
		},
		BeforeInput::Command(EditCommand::Cut) => {
			ev.prevent();
			act_on(app, id, Act::CopyValue);
			act_on(app, id, Act::Delete);
		},
		BeforeInput::Command(EditCommand::SelectAll) | BeforeInput::Preedit { .. } => ev.prevent(),
		_ => {},
	}
}

/// The selected row.
fn selected(o: &OutlineView) -> Option<(usize, Row)> {
	let i = o.sel?;
	Some((i, *o.rows.rows.get(i)?))
}

/// Path, parent path and index among the parent's children of `id`.
fn place(tree: &Tree, id: NodeId) -> Option<(Vec<Seg>, Vec<Seg>, usize)> {
	let parent = tree.node(id).parent?;
	let index = tree.node(parent).children.iter().position(|&c| c == id)?;
	Some((tree.path(id), tree.path(parent), index))
}

/// Carries out `act` on the selection.
pub(super) fn act_on<A: EditorHost>(app: &mut A, id: u64, act: Act) {
	let mut edit: Option<Edit> = None;
	let mut after: Option<Target> = None;
	{
		let Some((ui, o)) = outline(app, id) else {
			return;
		};
		let Some(shown) = o.shown.clone() else {
			return;
		};
		let tree = &*shown.tree;
		let sel = selected(o);
		let node = sel.and_then(|(_, r)| match r.kind {
			Kind::Entry { node } if node != NodeId::ROOT => Some(node),
			Kind::GridRow { item, .. } => Some(item),
			_ => None,
		});
		let editable = !o.read_only && o.error.is_none();
		match act {
			Act::Step(by) => {
				let n = o.rows.rows.len();
				if n == 0 {
					return;
				}
				let from = sel.map_or(if by > 0 { -1 } else { n as isize }, |(i, _)| i as isize);
				let mut to = (from + by).clamp(0, n as isize - 1) as usize;
				let dir = by.signum();
				while !model::selectable(&o.rows.rows[to]) {
					let next = to as isize + dir;
					if next < 0 || next >= n as isize {
						to = o.selectable_near(to);
						break;
					}
					to = next as usize;
				}
				o.select(ui, Some(to), true);
			},
			Act::First => {
				let to = o.rows.rows.iter().position(model::selectable);
				o.select(ui, to, true);
			},
			Act::Last => {
				let to = o.rows.rows.iter().rposition(model::selectable);
				o.select(ui, to, true);
			},
			Act::Left | Act::Right => {
				let Some((i, row)) = sel else {
					return;
				};
				let foldable = matches!(row.kind, Kind::Entry { node } if tree.node(node).value.is_container()
					&& model::shape(tree, node) != model::Shape::Chips);
				let open =
					foldable && (o.unfold_matches() || o.folds.open(row.hash, row.depth as usize, tree));
				match act {
					Act::Left if open && !o.unfold_matches() => {
						o.folds.set(row.hash, row.depth as usize, tree, false);
						o.relayout(ui);
					},
					Act::Left => {
						let parent = (0..i).rev().find(|&k| {
							o.rows.rows[k].depth < row.depth && model::selectable(&o.rows.rows[k])
						});
						if parent.is_some() {
							o.select(ui, parent, true);
						}
					},
					Act::Right if foldable && !open => {
						o.folds.set(row.hash, row.depth as usize, tree, true);
						o.relayout(ui);
					},
					_ => {
						if open
							&& let Some(next) = o.rows.rows.get(i + 1)
							&& next.depth > row.depth
						{
							let to = o.selectable_near(i + 1);
							o.select(ui, Some(to), true);
						}
					},
				}
			},
			Act::Activate => {
				let Some((i, row)) = sel else {
					return;
				};
				match row.kind {
					Kind::Entry { node } => match &tree.node(node).value {
						Value::Bool(b) if editable => {
							edit = Some((
								vec![Step::Set {
									at:    tree.path(node),
									value: Val::Typed(Typed::Bool(!b)),
								}],
								Some(tree.path(node)),
							));
						},
						v if v.is_container() => {
							if model::shape(tree, node) == model::Shape::Chips {
								o.begin(ui, Target::Chip { list: tree.path(node), index: None }, None);
							} else if !o.unfold_matches() {
								let open = o.folds.open(row.hash, row.depth as usize, tree);
								o.folds.set(row.hash, row.depth as usize, tree, !open);
								o.relayout(ui);
							}
						},
						_ => o.begin(ui, Target::Value(tree.path(node)), None),
					},
					Kind::GridRow { item, .. } => {
						o.begin(ui, Target::Cell { item: tree.path(item), column: 0 }, None);
					},
					Kind::GridAdd { list } if editable => {
						let (steps, select, then) = new_record(tree, list);
						edit = Some((steps, select));
						after = then;
					},
					Kind::AddOption { map, .. } => o.begin(ui, Target::AddOption(tree.path(map)), None),
					Kind::Inherited { index } => o.begin(ui, Target::Inherited(index as usize), None),
					_ => {},
				}
				let _ = i;
			},
			Act::Rename => {
				if let Some(n) = node
					&& tree.node(n).key.is_some()
				{
					o.begin(ui, Target::Key(tree.path(n)), None);
				}
			},
			Act::Insert if editable => {
				let (steps, then) = insert_after(o, tree);
				if let Some(t) = then {
					o.begin(ui, t, None);
				}
				if let Some(steps) = steps {
					edit = Some(steps);
				}
			},
			Act::Duplicate if editable => {
				if let Some(n) = node
					&& let Some((_, parent, k)) = place(tree, n)
				{
					let value = Val::Json(tree.to_json(n));
					let pid = tree.node(n).parent.unwrap_or(NodeId::ROOT);
					let key = tree
						.node(n)
						.name()
						.map(|name| model::copy_key(name, &|k: &str| tree.child(pid, k).is_some()));
					let mut select = parent.clone();
					select.push(key.clone().map_or(Seg::Index(k + 1), Seg::Key));
					edit = Some((vec![Step::Insert { parent, index: k + 1, key, value }], Some(select)));
				}
			},
			Act::MoveBy(by) if editable => {
				if let Some(n) = node
					&& let Some((path, parent, k)) = place(tree, n)
				{
					let len = tree
						.node(tree.node(n).parent.unwrap_or(NodeId::ROOT))
						.children
						.len();
					let to = if by < 0 {
						k.checked_sub(1)
					} else {
						(k + 1 < len).then_some(k + 2)
					};
					if let Some(index) = to {
						let mut select = parent;
						select.push(match tree.node(n).name() {
							Some(name) => Seg::key(name),
							None => Seg::Index(if by < 0 { k - 1 } else { k + 1 }),
						});
						edit = Some((vec![Step::Move { at: path, index }], Some(select)));
					}
				}
			},
			Act::Delete if editable => {
				if let Some(n) = node {
					o.sel_hash = None;
					edit = Some((vec![Step::Remove { at: tree.path(n) }], None));
				}
			},
			Act::Comment if editable => {
				if let Some(n) = node {
					o.begin(ui, Target::Comment(tree.path(n)), None);
				}
			},
			Act::CopyPath => {
				if let Some(path) = sel.and_then(|(_, r)| o.row_path(&r)) {
					ui.copy(model::dotted(&path));
				}
			},
			Act::CopyValue => {
				let value = match sel.map(|(_, r)| r.kind) {
					Some(Kind::Inherited { index }) => {
						o.extends.get(index as usize).map(|i| match &i.value {
							Value::Str(s) => Json::String(s.clone()),
							_ => serde_json::from_str(&i.literal).unwrap_or(Json::Null),
						})
					},
					Some(Kind::Entry { node } | Kind::GridRow { item: node, .. }) => {
						Some(tree.to_json(node))
					},
					_ => None,
				};
				if let Some(v) = value {
					let text = if v.is_object() || v.is_array() {
						serde_json::to_string_pretty(&v).unwrap_or_default()
					} else {
						v.to_string()
					};
					ui.copy(text);
				}
			},
			Act::Fix if editable => {
				if let Some((_, row)) = sel
					&& let Some(n) = model::node_of(&row)
				{
					let fix = o.schema.problems(row.hash).find_map(|p| p.fix.clone());
					match fix {
						Some(Fix::Rename(to)) => {
							let path = tree.path(n);
							let mut select = path.clone();
							select.pop();
							select.push(Seg::key(to.clone()));
							edit = Some((vec![Step::Rename { at: path, key: to }], Some(select)));
						},
						Some(Fix::Value(v)) => {
							edit = Some((
								vec![Step::Set { at: tree.path(n), value: Val::Json(v) }],
								Some(tree.path(n)),
							));
						},
						None => {},
					}
				}
			},
			Act::Find => o.open_find(ui),
			Act::Escape => {
				if o.drag.take().is_some() {
					ui.remove_class(o.root, "dragging");
					ui.set_attr(o.drop, "hidden", true);
				} else {
					close_find_in(ui, o);
				}
			},
			Act::Menu => {},
			Act::Insert | Act::Duplicate | Act::MoveBy(_) | Act::Delete | Act::Comment | Act::Fix => {
			},
		}
	}
	if act == Act::Menu {
		let at = outline(app, id).and_then(|(ui, o)| {
			let i = o.sel?;
			let el = o.mounted.iter().find(|(k, _)| *k == i).map(|&(_, e)| e)?;
			let r = ui.rect(el);
			Some((r.x + 40.0, r.y + r.h, el))
		});
		if let Some((x, y, el)) = at {
			menu(app, id, x, y, el);
		}
		return;
	}
	if let Some((steps, select)) = edit {
		let _ = apply(app, id, &steps, select);
		if let Some(t) = after
			&& let Some((ui, o)) = outline(app, id)
		{
			o.pending = Some(t.clone());
			if o
				.shown
				.as_ref()
				.is_some_and(|s| s.tree.find(target_path(&t)).is_some())
			{
				o.pending = None;
				o.begin(ui, t, None);
			}
		}
	}
	app.selection_changed(id);
}

/// The path a target's row is found by.
fn target_path(t: &Target) -> &[Seg] {
	match t {
		Target::Value(p) | Target::Key(p) | Target::Comment(p) | Target::AddOption(p) => p,
		Target::Cell { item, .. } => item,
		Target::Chip { list, .. } => list,
		Target::NewKey { parent, .. } | Target::NewValue { parent, .. } => parent,
		Target::Inherited(_) => &[],
	}
}

/// ⌘⏎: a sibling after the selection, shaped like it (steps to apply,
/// or an edit to start for its key or value).
fn insert_after(o: &OutlineView, tree: &Tree) -> (Option<Edit>, Option<Target>) {
	let row = selected(o).map(|(_, r)| r);
	let (parent, index, like_node) = match row.map(|r| r.kind) {
		Some(Kind::Entry { node }) if node != NodeId::ROOT => {
			let p = tree.node(node).parent.unwrap_or(NodeId::ROOT);
			let k = tree
				.node(p)
				.children
				.iter()
				.position(|&c| c == node)
				.unwrap_or(0);
			(p, k + 1, Some(node))
		},
		Some(Kind::GridRow { list, item }) => {
			let k = tree
				.node(list)
				.children
				.iter()
				.position(|&c| c == item)
				.unwrap_or(0);
			let (steps, select, then) = new_record_at(tree, list, k + 1);
			let _ = then;
			return (Some((steps, select)), None);
		},
		Some(Kind::GridAdd { list } | Kind::GridHead { list }) => {
			let (steps, select, _) = new_record(tree, list);
			return (Some((steps, select)), None);
		},
		Some(Kind::AddOption { map, .. }) => return (None, Some(Target::AddOption(tree.path(map)))),
		Some(Kind::Inherited { index }) => return (None, Some(Target::Inherited(index as usize))),
		_ => {
			let root = tree.root();
			if !root.value.is_container() {
				return (None, None);
			}
			(NodeId::ROOT, root.children.len(), root.children.last().copied())
		},
	};
	let like = match like_node.map(|n| &tree.node(n).value) {
		Some(Value::Map) => Like::Map,
		Some(Value::List) => Like::List,
		other => Like::Scalar(other.cloned()),
	};
	let parent_path = tree.path(parent);
	if tree.node(parent).value == Value::Map {
		return (None, Some(Target::NewKey { parent: parent_path, index, like }));
	}
	let mut select = parent_path.clone();
	select.push(Seg::Index(index));
	match like {
		Like::Map => {
			let value = like_node.map_or(Val::Map, |n| template(tree, n).map_or(Val::Map, Val::Json));
			(
				Some((
					vec![Step::Insert { parent: parent_path, index, key: None, value }],
					Some(select),
				)),
				None,
			)
		},
		Like::List => (
			Some((
				vec![Step::Insert { parent: parent_path, index, key: None, value: Val::List }],
				Some(select),
			)),
			None,
		),
		Like::Scalar(like) => {
			(None, Some(Target::NewValue { parent: parent_path, index, key: None, like }))
		},
	}
}

/// An empty record shaped like map `like` when it holds scalars only
/// (a grid's new row): strings empty, numbers 0, booleans false.
fn template(tree: &Tree, like: NodeId) -> Option<Json> {
	let node = tree.node(like);
	if node.children.is_empty()
		|| node
			.children
			.iter()
			.any(|&c| tree.node(c).value.is_container())
	{
		return None;
	}
	let mut map = JsonMap::new();
	for &c in &node.children {
		let value = match tree.node(c).value {
			Value::Int(_) => Json::from(0),
			Value::Float(_) | Value::Number(_) => Json::from(0.0),
			Value::Bool(_) => Json::Bool(false),
			Value::Null => Json::Null,
			_ => Json::String(String::new()),
		};
		map.insert(tree.node(c).name().unwrap_or_default().to_owned(), value);
	}
	Some(Json::Object(map))
}

/// A new record at the end of grid `list`, then its first cell's edit.
fn new_record(tree: &Tree, list: NodeId) -> (Vec<Step>, Option<Vec<Seg>>, Option<Target>) {
	new_record_at(tree, list, tree.node(list).children.len())
}

/// A new record at `index` of grid `list`, then its first cell's edit.
fn new_record_at(
	tree: &Tree,
	list: NodeId,
	index: usize,
) -> (Vec<Step>, Option<Vec<Seg>>, Option<Target>) {
	let like = tree.node(list).children.first().copied();
	let value = like
		.and_then(|n| template(tree, n))
		.map_or(Val::Map, Val::Json);
	let parent = tree.path(list);
	let mut item = parent.clone();
	item.push(Seg::Index(index));
	let then = Target::Cell { item: item.clone(), column: 0 };
	(vec![Step::Insert { parent, index, key: None, value }], Some(item), Some(then))
}

/// Applies `steps` to block `id`'s text as one undoable edit, selecting
/// `select` after; an error shows in the foot. True when the text
/// changed.
fn apply<A: EditorHost>(
	app: &mut A,
	id: u64,
	steps: &[Step],
	select: Option<Vec<Seg>>,
) -> Result<bool, String> {
	let (len, splices) = {
		let Some(EditorMut { ui, view, doc: Some(doc) }) = app.editor(id) else {
			return Ok(false);
		};
		let Some(data) = view.data_mut() else {
			return Ok(false);
		};
		let (tree, text) = data.current(&doc);
		let result = match &doc.meta.read_only {
			Some(reason) => Err(reason.clone()),
			None => ops::run(&tree, &text, steps).map_err(|e| e.to_string()),
		};
		let Some(o) = data.outline_mut() else {
			return Ok(false);
		};
		match result {
			Err(msg) => {
				tracing::debug!(%msg, "outline edit refused");
				o.status = Some(msg.clone());
				o.foot(ui);
				return Err(msg);
			},
			Ok(splices) => {
				if let Some(path) = &select {
					o.sel_hash = Some(model::path_hash(path));
				}
				(doc.text.len(), splices)
			},
		}
	};
	if splices.is_empty() {
		return Ok(false);
	}
	let edits = splices
		.into_iter()
		.map(|s| (s.range, Arc::<str>::from(s.text)));
	let changes = match ChangeSet::from_edits(len, edits) {
		Ok(c) => c,
		Err(error) => {
			tracing::warn!(?error, "outline splices out of order");
			return Err(error.to_string());
		},
	};
	tracing::debug!(steps = steps.len(), "outline edit");
	crate::host::apply_edit(app, id, changes, EditKind::Other);
	if let Some(EditorMut { ui, view, doc: Some(doc) }) = app.editor(id)
		&& let Some(data) = view.data_mut()
	{
		data.resync(ui, &doc);
	}
	Ok(true)
}

/// Typing on a row starts editing its value with what was typed.
fn type_to_edit<A: EditorHost>(app: &mut A, id: u64, typed: &str) {
	let Some((ui, o)) = outline(app, id) else {
		return;
	};
	let Some(shown) = o.shown.clone() else {
		return;
	};
	let tree = &*shown.tree;
	let target = match selected(o).map(|(_, r)| r.kind) {
		Some(Kind::Entry { node }) => match &tree.node(node).value {
			Value::Map | Value::List if model::shape(tree, node) == model::Shape::Chips => {
				Target::Chip { list: tree.path(node), index: None }
			},
			v if v.is_container() => return,
			_ => Target::Value(tree.path(node)),
		},
		Some(Kind::GridRow { item, .. }) => Target::Cell { item: tree.path(item), column: 0 },
		Some(Kind::Inherited { index }) => Target::Inherited(index as usize),
		Some(Kind::AddOption { map, .. }) => Target::AddOption(tree.path(map)),
		_ => return,
	};
	o.begin(ui, target, Some(typed));
}

/// ⌘V: pasted JSON (else text as a string) as the selected value, or as
/// siblings after it (a list item; an object's members beside a member).
fn paste<A: EditorHost>(app: &mut A, id: u64, text: &str) {
	let plan = {
		let Some((_, o)) = outline(app, id) else {
			return;
		};
		if o.read_only || o.error.is_some() {
			return;
		}
		let Some(shown) = o.shown.clone() else {
			return;
		};
		let tree = &*shown.tree;
		let json = serde_json::from_str::<Json>(text.trim())
			.unwrap_or_else(|_| Json::String(text.trim_end_matches(['\n', '\r']).to_owned()));
		let (parent, index, member) = match selected(o).map(|(_, r)| r.kind) {
			Some(Kind::Entry { node } | Kind::GridRow { item: node, .. }) if node != NodeId::ROOT => {
				let p = tree.node(node).parent.unwrap_or(NodeId::ROOT);
				let k = tree
					.node(p)
					.children
					.iter()
					.position(|&c| c == node)
					.unwrap_or(0);
				(p, k + 1, Some(node))
			},
			_ => (NodeId::ROOT, tree.root().children.len(), None),
		};
		let ppath = tree.path(parent);
		match (&tree.node(parent).value, json) {
			(Value::List, json) => {
				let mut select = ppath.clone();
				select.push(Seg::Index(index));
				Some((
					vec![Step::Insert { parent: ppath, index, key: None, value: Val::Json(json) }],
					Some(select),
				))
			},
			(Value::Map, Json::Object(members)) => {
				let mut steps = Vec::new();
				let mut at = index;
				let mut first = None;
				for (key, value) in members {
					let mut path = ppath.clone();
					path.push(Seg::key(key.clone()));
					first.get_or_insert_with(|| path.clone());
					if tree.child(parent, &key).is_some() {
						steps.push(Step::Set { at: path, value: Val::Json(value) });
					} else {
						steps.push(Step::Insert {
							parent: ppath.clone(),
							index:  at,
							key:    Some(key),
							value:  Val::Json(value),
						});
						at += 1;
					}
				}
				Some((steps, first))
			},
			(Value::Map, json) => member.map(|m| {
				(vec![Step::Set { at: tree.path(m), value: Val::Json(json) }], Some(tree.path(m)))
			}),
			_ => None,
		}
	};
	if let Some((steps, select)) = plan {
		let _ = apply(app, id, &steps, select);
	}
}

/// Finds the row and the action part under event target `target`.
fn hit<A: 'static>(ui: &Ui<A>, target: El) -> Option<(El, usize, Option<Part>)> {
	let mut act = None;
	for el in ui.inclusive_ancestors(target) {
		if act.is_none()
			&& let Some(a) = ui
				.attr(el, "data-act")
				.and_then(|v| v.text().map(|t| t.into_owned()))
		{
			let n = match ui.attr(el, "data-n") {
				Some(stencil_ui::AttrValue::Num(n)) => *n as usize,
				_ => 0,
			};
			act = Some((a, n));
		}
		if ui.has_class(el, "ed-dt-row") {
			let i = match ui.attr(el, "data-row") {
				Some(stencil_ui::AttrValue::Num(n)) => *n as usize,
				_ => return None,
			};
			return Some((el, i, act));
		}
	}
	None
}

/// A press on a row selects it (the secondary button opens the menu, the
/// grip starts a drag).
fn pointer_down<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let menu_at = {
		let Some((ui, o)) = outline(app, id) else {
			return;
		};
		let Some((el, i, act)) = hit(ui, ev.target) else {
			return;
		};
		let Some(row) = o.rows.rows.get(i).copied() else {
			return;
		};
		if model::selectable(&row) {
			o.select(ui, Some(i), false);
		}
		if o.editing.is_none() {
			ui.focus(o.root);
		}
		if ev.button == PointerButton::Secondary {
			ev.prevent();
			Some((ev.x, ev.y, el))
		} else {
			if act.as_ref().is_some_and(|(a, _)| a == "grip") && !o.read_only && o.error.is_none() {
				ev.prevent();
				o.drag = Some(Drag { row: i, target: None });
				ui.add_class(o.root, "dragging");
			}
			None
		}
	};
	app.selection_changed(id);
	if let Some((x, y, el)) = menu_at {
		menu(app, id, x, y, el);
	}
}

/// A click on a row's part: chevron, switch, chip, cell, actions, links.
fn click<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	enum Then {
		Act(Act),
		Edit(Vec<Step>, Option<Vec<Seg>>),
		Menu(f32, f32, El),
		Beside(std::path::PathBuf, Vec<String>),
		None,
	}
	let then = {
		let Some((ui, o)) = outline(app, id) else {
			return;
		};
		let Some((el, i, act)) = hit(ui, ev.target) else {
			return;
		};
		let Some(row) = o.rows.rows.get(i).copied() else {
			return;
		};
		let Some(shown) = o.shown.clone() else {
			return;
		};
		let tree = &*shown.tree;
		let editable = !o.read_only && o.error.is_none();
		let act = act.as_ref().map(|(a, n)| (a.as_str(), *n));
		match (act, row.kind) {
			(Some(("tw", _)), Kind::Entry { .. }) if !o.unfold_matches() => {
				let open = o.folds.open(row.hash, row.depth as usize, tree);
				o.folds.set(row.hash, row.depth as usize, tree, !open);
				o.relayout(ui);
				Then::None
			},
			(Some(("switch", _)), Kind::Entry { node }) if editable => match tree.node(node).value {
				Value::Bool(b) => Then::Edit(
					vec![Step::Set { at: tree.path(node), value: Val::Typed(Typed::Bool(!b)) }],
					Some(tree.path(node)),
				),
				_ => Then::None,
			},
			(Some(("preview", n)), kind) => {
				let target = match kind {
					Kind::Entry { node } if tree.node(node).value.is_container() => {
						Target::Chip { list: tree.path(node), index: Some(n) }
					},
					Kind::Entry { node } => Target::Value(tree.path(node)),
					Kind::GridRow { item, .. } => Target::Cell { item: tree.path(item), column: n },
					Kind::Inherited { index } => Target::Inherited(index as usize),
					_ => return,
				};
				o.edit_target(ui, target, EditStart::Expand);
				Then::None
			},
			(Some(("chip", n)), Kind::Entry { node }) => {
				o.begin(ui, Target::Chip { list: tree.path(node), index: Some(n) }, None);
				Then::None
			},
			(Some(("add-chip", _)), Kind::Entry { node }) => {
				o.begin(ui, Target::Chip { list: tree.path(node), index: None }, None);
				Then::None
			},
			(Some(("cell", col)), Kind::GridRow { list, item }) => {
				let column = o
					.rows
					.grids
					.get(&list)
					.and_then(|g| g.columns.get(col))
					.cloned();
				let cell = column.as_deref().and_then(|c| tree.child(item, c));
				match cell.map(|c| &tree.node(c).value) {
					Some(Value::Bool(b)) if editable => Then::Edit(
						vec![Step::Set {
							at:    tree.path(cell.unwrap_or(item)),
							value: Val::Typed(Typed::Bool(!b)),
						}],
						Some(tree.path(item)),
					),
					_ => {
						o.begin(ui, Target::Cell { item: tree.path(item), column: col }, None);
						Then::None
					},
				}
			},
			(_, Kind::GridAdd { list }) if editable => {
				let (steps, select, then) = new_record(tree, list);
				o.pending = then;
				Then::Edit(steps, select)
			},
			(Some(("ins", _)), _) => Then::Act(Act::Insert),
			(Some(("more", _)), _) => {
				let r = ui.rect(ev.target);
				Then::Menu(r.x, r.y + r.h + 4.0, el)
			},
			(Some(("fix", _)), _) => Then::Act(Act::Fix),
			(Some(("extends", _)), Kind::Entry { node }) => match &tree.node(node).value {
				Value::Str(spec) => {
					let dir = std::path::Path::new(&o.path)
						.parent()
						.unwrap_or_else(|| std::path::Path::new(""));
					super::Extends::target(dir, spec).map_or(Then::None, |p| Then::Beside(p, Vec::new()))
				},
				_ => Then::None,
			},
			(Some(("base", _)), Kind::Inherited { index }) => {
				o.extends.get(index as usize).map_or(Then::None, |i| {
					Then::Beside(i.from.clone(), vec!["compilerOptions".to_owned(), i.key.clone()])
				})
			},
			(_, Kind::AddOption { map, .. }) => {
				o.begin(ui, Target::AddOption(tree.path(map)), None);
				Then::None
			},
			_ => Then::None,
		}
	};
	match then {
		Then::Act(a) => act_on(app, id, a),
		Then::Edit(steps, select) => {
			let _ = apply(app, id, &steps, select);
			if let Some((ui, o)) = outline(app, id)
				&& let Some(t) = o.pending.take()
			{
				o.begin(ui, t, None);
			}
		},
		Then::Menu(x, y, el) => menu(app, id, x, y, el),
		Then::Beside(path, key) => app.open_beside(id, &path, &key),
		Then::None => {},
	}
}

/// A double click edits the value (the key on the key).
fn double<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let on_key = {
		let Some((ui, _)) = outline(app, id) else {
			return;
		};
		if hit(ui, ev.target).is_some_and(|(_, _, a)| a.is_some()) {
			return;
		}
		ui.inclusive_ancestors(ev.target)
			.any(|e| ui.has_class(e, "ed-dt-k"))
	};
	act_on(app, id, if on_key { Act::Rename } else { Act::Activate });
}

/// Where a dragged row would land under viewport `y`: a row index and
/// whether below its middle.
fn drop_at<A: 'static>(ui: &mut Ui<A>, o: &OutlineView, y: f32) -> Option<(usize, bool)> {
	let top = ui.rect(o.list).y;
	let stride = ui.zoom_of(o.list).window(model::ROW);
	let at = ((y - top) / stride).max(0.0);
	let i = (at as usize).min(o.rows.rows.len().checked_sub(1)?);
	Some((i, at.fract() > 0.5))
}

/// The sibling index a drag of row `from` onto `(to, below)` moves to.
fn drop_index(
	o: &OutlineView,
	from: usize,
	(to, below): (usize, bool),
) -> Option<(Vec<Seg>, usize)> {
	let tree = &o.shown.as_ref()?.tree;
	let node = model::node_of(o.rows.rows.get(from)?)?;
	let other = model::node_of(o.rows.rows.get(to)?)?;
	let parent = tree.node(node).parent?;
	if tree.node(other).parent != Some(parent)
		|| !matches!(o.rows.rows[to].kind, Kind::Entry { .. } | Kind::GridRow { .. })
	{
		return None;
	}
	let kids = &tree.node(parent).children;
	let k = kids.iter().position(|&c| c == node)?;
	let m = kids.iter().position(|&c| c == other)? + usize::from(below);
	(m != k && m != k + 1).then(|| (tree.path(node), m))
}

/// A dragged row follows the pointer: the drop line shows where it lands.
fn drag_move<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let Some((ui, o)) = outline(app, id) else {
		return;
	};
	let Some(drag) = o.drag else {
		return;
	};
	let target = drop_at(ui, o, ev.y);
	let valid = target.filter(|&t| drop_index(o, drag.row, t).is_some());
	o.drag = Some(Drag { target: valid, ..drag });
	match valid {
		Some((i, below)) => {
			ui.style(o.drop).var("--i", i + usize::from(below));
			ui.style(o.drop)
				.var("--d", usize::from(o.rows.rows[drag.row].depth));
			ui.remove_attr(o.drop, "hidden");
		},
		None => ui.set_attr(o.drop, "hidden", true),
	}
}

/// The drag ends: the row moves where the line showed.
fn drag_end<A: EditorHost>(app: &mut A, id: u64, _ev: &mut Event) {
	let step = {
		let Some((ui, o)) = outline(app, id) else {
			return;
		};
		let Some(drag) = o.drag.take() else {
			return;
		};
		ui.remove_class(o.root, "dragging");
		ui.set_attr(o.drop, "hidden", true);
		drag.target.and_then(|t| drop_index(o, drag.row, t))
	};
	if let Some((at, index)) = step {
		let _ = apply(app, id, &[Step::Move { at, index }], None);
		app.selection_changed(id);
	}
}

/// The context menu of the selected row at viewport (`x`, `y`).
fn menu<A: EditorHost>(app: &mut A, id: u64, x: f32, y: f32, invoker: El) {
	let Some((_, o)) = outline(app, id) else {
		return;
	};
	let Some((_, row)) = selected(o) else {
		return;
	};
	let Some(shown) = o.shown.clone() else {
		return;
	};
	let tree = &*shown.tree;
	let editable = !o.read_only && o.error.is_none();
	let node = match row.kind {
		Kind::Entry { node } if node != NodeId::ROOT => Some(node),
		Kind::GridRow { item, .. } => Some(item),
		_ => None,
	};
	let fix = o.schema.problems(row.hash).any(|p| p.fix.is_some());
	let item = |label: std::borrow::Cow<'static, str>, keys: &str, act: Act| {
		MenuItem::new(label.into_owned())
			.keys(keys)
			.on_click(move |app: &mut A| act_on(app, id, act))
	};
	let mut items = Vec::new();
	if editable && fix {
		items.push(item(tr!("data_outline.menu_fix"), "⌘.", Act::Fix));
		items.push(MenuItem::separator());
	}
	if editable {
		items.push(item(tr!("data_outline.menu_edit"), "⏎", Act::Activate));
		if node.is_some_and(|n| tree.node(n).key.is_some()) {
			items.push(item(tr!("data_outline.menu_rename"), "F2", Act::Rename));
		}
		items.push(item(tr!("data_outline.menu_insert"), "⌘⏎", Act::Insert));
		if node.is_some() {
			items.push(item(tr!("data_outline.menu_duplicate"), "⌘D", Act::Duplicate));
			items.push(item(tr!("data_outline.menu_move_up"), "⌘↑", Act::MoveBy(-1)));
			items.push(item(tr!("data_outline.menu_move_down"), "⌘↓", Act::MoveBy(1)));
			if o.format.and_then(Format::comment).is_some() {
				items.push(item(tr!("data_outline.menu_comment"), "⌥⏎", Act::Comment));
			}
		}
		items.push(MenuItem::separator());
	}
	items.push(item(tr!("data_outline.menu_copy_path"), "⇧⌘C", Act::CopyPath));
	if node.is_some() || matches!(row.kind, Kind::Inherited { .. }) {
		items.push(item(tr!("data_outline.menu_copy_value"), "⌘C", Act::CopyValue));
	}
	if editable {
		items.push(
			MenuItem::new(tr!("data_outline.menu_paste"))
				.keys("⌘V")
				.on_click(move |app: &mut A| app.request_paste(id)),
		);
		if node.is_some() {
			items.push(MenuItem::separator());
			items.push(item(tr!("data_outline.menu_delete"), "⌫", Act::Delete).danger());
		}
	}
	app.popup(id, x, y, invoker, items);
}

/// The filter changed: the rows follow.
fn filtered<A: EditorHost>(app: &mut A, id: u64) {
	let Some((ui, o)) = outline(app, id) else {
		return;
	};
	let input = ui.input_value(o.find_in).trim();
	let q = if o.format == Some(Format::Jsonl)
		&& (model::jq_program(input).is_some() || model::field_filter(input).is_some())
	{
		input.to_owned()
	} else {
		input.to_lowercase()
	};
	if q == o.query {
		return;
	}
	o.query = q;
	if o.query.is_empty() {
		ui.set_text(o.find_n, "");
	}
	o.sel_hash = None;
	o.sel = None;
	o.relayout(ui);
	let first = o
		.rows
		.rows
		.iter()
		.position(|r| r.hit)
		.or_else(|| o.rows.rows.iter().position(model::selectable));
	o.select(ui, first, true);
}

/// Keys in the filter: Esc closes it, ⏎ and ↓ go to the rows.
fn find_key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	match press.key {
		Key::Escape => {
			ev.prevent();
			ev.stop();
			close_find(app, id);
		},
		Key::Enter | Key::Down => {
			ev.prevent();
			ev.stop();
			if let Some((ui, o)) = outline(app, id) {
				ui.focus(o.root);
			}
		},
		_ => ev.stop(),
	}
}

/// Closes the filter, showing every row again.
fn close_find<A: EditorHost>(app: &mut A, id: u64) {
	if let Some((ui, o)) = outline(app, id) {
		close_find_in(ui, o);
	}
}

/// See [`close_find`].
fn close_find_in<A: EditorHost>(ui: &mut Ui<A>, o: &mut OutlineView) {
	ui.set_attr(o.find, "hidden", o.format != Some(Format::Jsonl));
	ui.remove_class(o.root, "finding");
	ui.set_input_value(o.find_in, "");
	if o.format != Some(Format::Jsonl) {
		ui.set_text(o.find_n, "");
	}
	if !o.query.is_empty() {
		o.query.clear();
		o.relayout(ui);
		let sel = o.sel;
		o.select(ui, sel, true);
	}
	ui.focus(o.root);
}

/// The broken-source ribbon's Go to line: Source, at the error.
fn go_error<A: EditorHost>(app: &mut A, id: u64) {
	let at = outline(app, id).and_then(|(_, o)| o.error.as_ref().map(|e| e.0));
	if let Some(at) = at {
		crate::file::source_at(app, id, at);
	}
}

/// Keys in the inline editor.
fn edit_key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	ev.stop();
	match press.key {
		Key::Enter if !press.mods.primary && !press.mods.alt => {
			ev.prevent();
			commit(app, id, None, true);
		},
		Key::Escape => {
			ev.prevent();
			cancel_edit(app, id);
		},
		Key::Tab => {
			ev.prevent();
			commit(app, id, Some(!press.mods.shift), false);
		},
		Key::Up | Key::Down => {
			if let Some((ui, o)) = outline(app, id)
				&& o.pop_step(ui, if press.key == Key::Up { -1 } else { 1 })
			{
				ev.prevent();
			}
		},
		_ => {},
	}
}

/// Discards the current field edit and returns focus to the outline.
pub(super) fn cancel_edit<A: EditorHost>(app: &mut A, id: u64) {
	if let Some((ui, o)) = outline(app, id) {
		o.close_edit(ui);
		ui.focus(o.root);
	}
}

/// The inline editor's text changed: the popover filters, a literal is
/// checked.
fn edit_input<A: EditorHost>(app: &mut A, id: u64) {
	let Some(EditorMut { ui, view, doc }) = app.editor(id) else {
		return;
	};
	let Some(data) = view.data_mut() else {
		return;
	};
	let current = doc.map(|d| data.current(&d));
	let Some(o) = data.outline_mut() else {
		return;
	};
	let input = ui.input_value(o.edit_in).to_owned();
	o.filter_pop(ui, &input);
	let Some(ed) = &o.editing else {
		return;
	};
	let Some(format) = o.format else {
		return;
	};
	let mut error = None;
	if let Target::Value(path) = &ed.target
		&& let Typed::Literal(lit) = model::convert(&input, ed.was.as_ref(), format, &ed.types)
		&& let Some((tree, text)) = &current
	{
		let step = Step::Set { at: path.clone(), value: Val::Typed(Typed::Literal(lit)) };
		if let Err(e) = ops::run(tree, text, &[step]) {
			error = Some(e.to_string());
		}
	}
	ui.toggle_class(o.edit, "bad", error.is_some());
	ui.set_text(o.edit_err, error.as_deref().unwrap_or(""));
}

/// A press on a popover row chooses it (the editor keeps the keyboard).
fn pop_press<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	ev.prevent();
	ev.stop();
	let n = {
		let Some((ui, o)) = outline(app, id) else {
			return;
		};
		let row = ui
			.inclusive_ancestors(ev.target)
			.find(|&e| ui.has_class(e, "ed-dt-pi"));
		let n = row.and_then(|r| match ui.attr(r, "data-n") {
			Some(stencil_ui::AttrValue::Num(n)) => Some(*n as usize),
			_ => None,
		});
		let Some(n) = n else {
			return;
		};
		o.pop_sel = Some(n);
		n
	};
	let _ = n;
	commit(app, id, None, true);
}

/// What committing the inline editor does.
enum Plan {
	/// Nothing changed.
	Nothing,
	/// Make these edits, select this path.
	Steps(Vec<Step>, Option<Vec<Seg>>),
	/// Go on editing this (a new member's value after its key).
	Next(Target),
}

/// Commits the inline editor (`pick`: take the popover's highlighted row);
/// `advance` then edits the next (`true`) or previous value.
fn commit<A: EditorHost>(app: &mut A, id: u64, advance: Option<bool>, pick: bool) {
	let (plan, target, input, next) = {
		let Some(EditorMut { ui, view, doc: Some(doc) }) = app.editor(id) else {
			return;
		};
		let Some(data) = view.data_mut() else {
			return;
		};
		let (tree, text) = data.current(&doc);
		let Some(o) = data.outline_mut() else {
			return;
		};
		let Some(ed) = o.editing.as_ref() else {
			return;
		};
		let input = ui.input_value(o.edit_in).to_owned();
		let picked = pick
			.then(|| {
				o.pop_sel
					.and_then(|s| o.pop_shown.get(s))
					.and_then(|&i| o.pop_items.get(i))
			})
			.flatten()
			.map(|p| p.value.clone());
		let next = advance.and_then(|forward| next_target(o, ed, forward));
		let plan = plan(o, &tree, &text, ed, &input, picked);
		let target = ed.target.clone();
		o.close_edit(ui);
		ui.focus(o.root);
		(plan, target, input, next)
	};
	let reopen = |app: &mut A, msg: Option<String>| {
		if let Some((ui, o)) = outline(app, id) {
			o.begin(ui, target.clone(), Some(&input));
			if let Some(msg) = msg {
				ui.add_class(o.edit, "bad");
				ui.set_text(o.edit_err, &msg);
			}
		}
	};
	match plan {
		Plan::Nothing => {
			if let Some(t) = next
				&& let Some((ui, o)) = outline(app, id)
			{
				o.begin(ui, t, None);
			}
		},
		Plan::Next(t) => {
			if let Some((ui, o)) = outline(app, id) {
				o.begin(ui, t, None);
			}
		},
		Plan::Steps(steps, select) => {
			if let Some((_, o)) = outline(app, id) {
				o.pending.clone_from(&next);
			}
			match apply(app, id, &steps, select) {
				Ok(true) => {},
				Ok(false) => {
					if let Some((ui, o)) = outline(app, id)
						&& let Some(t) = o.pending.take()
					{
						o.begin(ui, t, None);
					}
				},
				Err(msg) => {
					if let Some((_, o)) = outline(app, id) {
						o.pending = None;
					}
					reopen(app, Some(msg));
				},
			}
		},
	}
	app.selection_changed(id);
}

/// Applies the host editor's draft as one undoable outline edit.
///
/// # Errors
/// Returns the source-format or read-only error if the value cannot be saved.
pub fn save_value<A: EditorHost>(app: &mut A, id: u64, input: &Rope) -> Result<(), String> {
	let plan = {
		let Some(EditorMut { view, doc: Some(doc), .. }) = app.editor(id) else {
			return Ok(());
		};
		let Some(data) = view.data_mut() else {
			return Ok(());
		};
		let (tree, text) = data.current(&doc);
		let Some(o) = data.outline_mut() else {
			return Ok(());
		};
		let Some(ed) = o.editing.as_ref() else {
			return Ok(());
		};
		let Some(original) = ed.expanded.as_ref() else {
			return Ok(());
		};
		if input == original {
			return Ok(());
		}
		plan(o, &tree, &text, ed, &input.to_string(), None)
	};
	if let Plan::Steps(steps, select) = plan {
		apply(app, id, &steps, select)?;
		app.selection_changed(id);
	}
	Ok(())
}

/// What committing `ed` with `input` (or a popover `picked` row) does.
fn plan(
	o: &OutlineView,
	tree: &Tree,
	text: &str,
	ed: &Editing,
	input: &str,
	picked: Option<PopValue>,
) -> Plan {
	let Some(format) = o.format else {
		return Plan::Nothing;
	};
	let typed = |was: Option<&Value>| {
		if ed.expanded.is_some() {
			Typed::Str(input.to_owned())
		} else {
			model::convert(input, was, format, &ed.types)
		}
	};
	let as_val = |was: Option<&Value>| match &picked {
		Some(PopValue::Json(j)) => Val::Json(j.clone()),
		_ => Val::Typed(typed(was)),
	};
	match &ed.target {
		Target::Value(path) => {
			let Some(id) = tree.find(path) else {
				return Plan::Nothing;
			};
			let unchanged = picked.is_none() && input == model::edit_text(tree, Some(text), id);
			if unchanged {
				return Plan::Nothing;
			}
			let value = as_val(Some(&tree.node(id).value));
			if let Val::Json(j) = &value
				&& tree.to_json(id) == *j
			{
				return Plan::Nothing;
			}
			Plan::Steps(vec![Step::Set { at: path.clone(), value }], Some(path.clone()))
		},
		Target::Key(path) => {
			let Some(id) = tree.find(path) else {
				return Plan::Nothing;
			};
			if input.is_empty() || tree.node(id).name() == Some(input) {
				return Plan::Nothing;
			}
			let mut select = path.clone();
			select.pop();
			select.push(Seg::key(input));
			Plan::Steps(vec![Step::Rename { at: path.clone(), key: input.to_owned() }], Some(select))
		},
		Target::NewKey { parent, index, like } => {
			let key = input.trim();
			if key.is_empty() {
				return Plan::Nothing;
			}
			let mut select = parent.clone();
			select.push(Seg::key(key));
			let value = match like {
				Like::Map => Val::Map,
				Like::List => Val::List,
				Like::Scalar(like) => {
					return Plan::Next(Target::NewValue {
						parent: parent.clone(),
						index:  *index,
						key:    Some(key.to_owned()),
						like:   like.clone(),
					});
				},
			};
			Plan::Steps(
				vec![Step::Insert {
					parent: parent.clone(),
					index: *index,
					key: Some(key.to_owned()),
					value,
				}],
				Some(select),
			)
		},
		Target::NewValue { parent, index, key, like } => {
			let mut select = parent.clone();
			select.push(key.clone().map_or(Seg::Index(*index), Seg::Key));
			let value = as_val(like.as_ref());
			Plan::Steps(
				vec![Step::Insert { parent: parent.clone(), index: *index, key: key.clone(), value }],
				Some(select),
			)
		},
		Target::Cell { item, column } => {
			let Some(id) = tree.find(item) else {
				return Plan::Nothing;
			};
			let list = tree.node(id).parent.unwrap_or(NodeId::ROOT);
			let Some(name) = model::grid_columns(tree, list).and_then(|c| c.get(*column).cloned())
			else {
				return Plan::Nothing;
			};
			match tree.child(id, &name) {
				Some(cell) => {
					if input == model::edit_text(tree, Some(text), cell) {
						return Plan::Nothing;
					}
					let mut at = item.clone();
					at.push(Seg::key(name));
					Plan::Steps(
						vec![Step::Set { at, value: as_val(Some(&tree.node(cell).value)) }],
						Some(item.clone()),
					)
				},
				None if input.is_empty() => Plan::Nothing,
				None => {
					let index = tree.node(id).children.len();
					Plan::Steps(
						vec![Step::Insert {
							parent: item.clone(),
							index,
							key: Some(name),
							value: as_val(None),
						}],
						Some(item.clone()),
					)
				},
			}
		},
		Target::Chip { list, index } => {
			let Some(id) = tree.find(list) else {
				return Plan::Nothing;
			};
			match index.and_then(|n| tree.node(id).children.get(n).copied().map(|c| (n, c))) {
				Some((n, chip)) => {
					let mut at = list.clone();
					at.push(Seg::Index(n));
					if input.is_empty() {
						return Plan::Steps(vec![Step::Remove { at }], Some(list.clone()));
					}
					if input == model::edit_text(tree, Some(text), chip) {
						return Plan::Nothing;
					}
					Plan::Steps(
						vec![Step::Set { at, value: as_val(Some(&tree.node(chip).value)) }],
						Some(list.clone()),
					)
				},
				None if input.is_empty() => Plan::Nothing,
				None => {
					let like = tree
						.node(id)
						.children
						.first()
						.map(|&c| tree.node(c).value.clone());
					let index = tree.node(id).children.len();
					Plan::Steps(
						vec![Step::Insert {
							parent: list.clone(),
							index,
							key: None,
							value: as_val(like.as_ref()),
						}],
						Some(list.clone()),
					)
				},
			}
		},
		Target::Comment(path) => {
			let Some(id) = tree.find(path) else {
				return Plan::Nothing;
			};
			let old: Vec<&str> = tree
				.node(id)
				.comments
				.before
				.iter()
				.map(|c| c.text.as_str())
				.collect();
			if old.join(" ") == input {
				return Plan::Nothing;
			}
			let text = (!input.trim().is_empty()).then(|| input.to_owned());
			Plan::Steps(vec![Step::Comment { at: path.clone(), text }], Some(path.clone()))
		},
		Target::Inherited(k) => {
			let Some(opt) = o.extends.get(*k) else {
				return Plan::Nothing;
			};
			let initial = match &opt.value {
				Value::Str(s) => s.clone(),
				_ => opt.literal.clone(),
			};
			if picked.is_none() && input == initial {
				return Plan::Nothing;
			}
			let value = as_val(Some(&opt.value));
			let parent = vec![Seg::key("compilerOptions")];
			let Some(map) = tree.find(&parent) else {
				return Plan::Nothing;
			};
			let mut select = parent.clone();
			select.push(Seg::key(opt.key.clone()));
			let index = tree.node(map).children.len();
			Plan::Steps(
				vec![Step::Insert { parent, index, key: Some(opt.key.clone()), value }],
				Some(select),
			)
		},
		Target::AddOption(path) => {
			let Some(map) = tree.find(path) else {
				return Plan::Nothing;
			};
			let index = tree.node(map).children.len();
			let key = match picked {
				Some(PopValue::Property(name)) => name,
				_ if input.trim().is_empty() => return Plan::Nothing,
				_ => input.trim().to_owned(),
			};
			if tree.child(map, &key).is_some() {
				let mut at = path.clone();
				at.push(Seg::key(key));
				return Plan::Next(Target::Value(at));
			}
			let mut at = path.clone();
			at.push(Seg::key(key.clone()));
			let info = o.schema.describe(&at);
			let value = info.as_ref().and_then(|i| {
				i.default
					.clone()
					.or_else(|| i.choices.first().cloned())
					.or_else(|| {
						use stencil_data::schema::Type;
						i.types.iter().find(|&&t| t != Type::Null).map(|t| match t {
							Type::String => Json::String(String::new()),
							Type::Integer | Type::Number => Json::from(0),
							Type::Boolean => Json::Bool(false),
							Type::Object => Json::Object(JsonMap::new()),
							Type::Array => Json::Array(Vec::new()),
							Type::Null => Json::Null,
						})
					})
			});
			match value {
				Some(v) => Plan::Steps(
					vec![Step::Insert {
						parent: path.clone(),
						index,
						key: Some(key),
						value: Val::Json(v),
					}],
					Some(at),
				),
				None => Plan::Next(Target::NewValue {
					parent: path.clone(),
					index,
					key: Some(key),
					like: None,
				}),
			}
		},
	}
}

/// The value ⇥ (or ⇧⇥) moves to from the edit `ed`: the next cell of a
/// record, else the next row with a value.
fn next_target(o: &OutlineView, ed: &Editing, forward: bool) -> Option<Target> {
	let tree = &*o.shown.as_ref()?.tree;
	if let Target::Cell { item, column } = &ed.target {
		let cols = tree
			.find(item)
			.and_then(|id| tree.node(id).parent)
			.and_then(|l| o.rows.grids.get(&l))
			.map_or(0, |g| g.columns.len());
		if forward && column + 1 < cols {
			return Some(Target::Cell { item: item.clone(), column: column + 1 });
		}
		if !forward && *column > 0 {
			return Some(Target::Cell { item: item.clone(), column: column - 1 });
		}
	}
	let n = o.rows.rows.len();
	let mut i = ed.row as isize;
	loop {
		i += if forward { 1 } else { -1 };
		if i < 0 || i >= n as isize {
			return None;
		}
		let row = o.rows.rows[i as usize];
		match row.kind {
			Kind::Entry { node } if !tree.node(node).value.is_container() => {
				return Some(Target::Value(tree.path(node)));
			},
			Kind::GridRow { list, item } => {
				let last = o
					.rows
					.grids
					.get(&list)
					.map_or(0, |g| g.columns.len().saturating_sub(1));
				return Some(Target::Cell {
					item:   tree.path(item),
					column: if forward { 0 } else { last },
				});
			},
			Kind::Inherited { index } => return Some(Target::Inherited(index as usize)),
			_ => {},
		}
	}
}
