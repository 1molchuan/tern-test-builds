//! The rules view's event handlers and edits.
//!
//! | Keys | Does |
//! |---|---|
//! | ↑ ↓, Home End | move the selection |
//! | ⏎ | edit the pattern inline (⏎ commits, Esc cancels) |
//! | ⌘⏎ | a new rule after the selection |
//! | ⌥⏎ | edit the comment above the rule |
//! | ⌘↑ ⌘↓ | move the rule |
//! | ⌫ | delete the rule |
//! | ⌘. | apply the lint's fix |
//! | ⌘F | filter the rules |
//! | ⌘L | check a path |
//! | ⇧F10, the menu key | the context menu |

use std::sync::Arc;

use stencil_data::{
	Splice,
	rules::{RuleOp, State},
};
use stencil_i18n::tr;
use stencil_kit::MenuItem;
use stencil_textbuf::{ChangeSet, EditKind};
use stencil_ui::{Event, EventKind, Key, NodeId, PointerButton, Tag, Ui};

use super::{Edit, RulesView, model::Row};
use crate::{EditorHost, EditorMut, GitOp};

/// The elements handlers are wired to.
pub(super) struct Nodes {
	pub root:     NodeId,
	pub list:     NodeId,
	pub check_in: NodeId,
	pub verdict:  NodeId,
	pub find_in:  NodeId,
	pub add_in:   NodeId,
	pub foot:     NodeId,
	pub pane:     NodeId,
}

/// Re-borrows block `id`'s rules view with its UI.
fn view<A: EditorHost>(app: &mut A, id: u64) -> Option<(&mut Ui<A>, &mut RulesView)> {
	let EditorMut { ui, view, .. } = app.editor(id)?;
	let r = view.data_mut()?.rules_mut()?;
	Some((ui, r))
}

/// Wires the view's listeners (rows delegate to the list, chips to their
/// pane).
pub(super) fn wire<A: EditorHost>(ui: &mut Ui<A>, id: u64, n: &Nodes) {
	ui.on(n.root, EventKind::KeyDown, move |app: &mut A, ev| keydown(app, id, ev));
	ui.on(n.list, EventKind::PointerDown, move |app: &mut A, ev| press(app, id, ev));
	ui.on(n.list, EventKind::Click, move |app: &mut A, ev| click(app, id, ev));
	ui.on(n.list, EventKind::DblClick, move |app: &mut A, ev| {
		if ev.button == PointerButton::Primary && part(app.ui(), ev.target).1.is_none() {
			act(app, id, Act::Edit);
		}
	});
	ui.on(n.check_in, EventKind::Input, move |app: &mut A, _| check(app, id));
	ui.on(n.check_in, EventKind::KeyDown, move |app: &mut A, ev| {
		ev.stop();
		if ev.key == Some(Key::Escape) || ev.key == Some(Key::Down) {
			ev.prevent();
			if let Some((ui, r)) = view(app, id) {
				ui.focus(r.root);
			}
		}
	});
	ui.on(n.verdict, EventKind::Click, move |app: &mut A, _| decider(app, id));
	ui.on(n.find_in, EventKind::Input, move |app: &mut A, _| filtered(app, id));
	ui.on(n.find_in, EventKind::KeyDown, move |app: &mut A, ev| {
		ev.stop();
		if matches!(ev.key, Some(Key::Escape | Key::Enter | Key::Down)) {
			ev.prevent();
			let close = ev.key == Some(Key::Escape);
			if let Some((ui, r)) = view(app, id) {
				if close {
					ui.set_input_value(r.find_in, "");
					ui.set_attr(r.find, "hidden", true);
					if !r.query.is_empty() {
						r.query.clear();
						r.render_rows(ui);
					}
				}
				ui.focus(r.root);
			}
		}
	});
	ui.on(n.add_in, EventKind::KeyDown, move |app: &mut A, ev| {
		ev.stop();
		match ev.key {
			Some(Key::Enter) => {
				ev.prevent();
				let line = app.ui().input_value(ev.current).trim_end().to_owned();
				if line.is_empty() {
					return;
				}
				let end = view(app, id)
					.and_then(|(_, r)| r.rules.as_ref().map(|x| x.rules.len()))
					.unwrap_or(0);
				if apply(app, id, &Op::Insert { index: end, line }, Some(end)) {
					app.ui().set_input_value(ev.current, "");
				}
			},
			Some(Key::Escape) => {
				ev.prevent();
				if let Some((ui, r)) = view(app, id) {
					ui.set_input_value(r.add_in, "");
					ui.focus(r.root);
				}
			},
			_ => {},
		}
	});
	ui.on(n.foot, EventKind::Click, move |app: &mut A, ev| foot_click(app, id, ev));
	ui.on(n.pane, EventKind::Click, move |app: &mut A, ev| pane_click(app, id, ev));
}

/// A rules edit, owned (paths resolve against the text it applies to).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Op {
	Insert {
		index: usize,
		line:  String,
	},
	AddSection {
		title: Option<String>,
		lines: Vec<String>,
	},
	Remove(usize),
	Move {
		rule:  usize,
		index: usize,
	},
	SetPattern {
		rule:    usize,
		pattern: String,
	},
	SetAttr {
		rule:  usize,
		name:  String,
		state: Option<State>,
	},
	Comment {
		rule: usize,
		text: Option<String>,
	},
	/// A lint's fix: its replacement for the bytes at fault.
	Splice(Splice),
}

/// Applies `op` to block `id`'s text as one undoable edit, selecting rule
/// `select` once it shows; an error shows under the list. True when the
/// text changed.
pub(super) fn apply<A: EditorHost>(app: &mut A, id: u64, op: &Op, select: Option<usize>) -> bool {
	let (len, splices) = {
		let Some(EditorMut { ui, view, doc: Some(doc) }) = app.editor(id) else {
			return false;
		};
		let text = doc.text.text(0..doc.text.len()).into_owned();
		let read_only = doc.meta.read_only.clone();
		let len = doc.text.len();
		let Some(r) = view.data_mut().and_then(|d| d.rules_mut()) else {
			return false;
		};
		if let Some(reason) = read_only {
			r.set_status(ui, Some(&reason));
			return false;
		}
		let rules = stencil_data::rules::parse(&text, r.flavor);
		let result = match op {
			Op::Insert { index, line } => {
				stencil_data::rules::edit(&rules, &text, &RuleOp::Insert { index: *index, line })
			},
			Op::AddSection { title, lines } => {
				let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
				stencil_data::rules::edit(&rules, &text, &RuleOp::AddSection {
					title: title.as_deref(),
					lines: &lines,
				})
			},
			Op::Remove(rule) => {
				stencil_data::rules::edit(&rules, &text, &RuleOp::Remove { rule: *rule })
			},
			Op::Move { rule, index } => {
				stencil_data::rules::edit(&rules, &text, &RuleOp::Move { rule: *rule, index: *index })
			},
			Op::SetPattern { rule, pattern } => {
				stencil_data::rules::edit(&rules, &text, &RuleOp::SetPattern { rule: *rule, pattern })
			},
			Op::SetAttr { rule, name, state } => {
				stencil_data::rules::edit(&rules, &text, &RuleOp::SetAttr {
					rule: *rule,
					name,
					state: state.clone(),
				})
			},
			Op::Comment { rule, text: comment } => {
				stencil_data::rules::edit(&rules, &text, &RuleOp::Comment {
					rule: *rule,
					text: comment.as_deref(),
				})
			},
			Op::Splice(s) => Ok(vec![s.clone()]),
		};
		match result {
			Err(e) => {
				tracing::debug!(error = %e, "rules edit refused");
				r.set_status(ui, Some(&e.to_string()));
				return false;
			},
			Ok(splices) => {
				r.set_status(ui, None);
				r.pending = select;
				(len, splices)
			},
		}
	};
	if splices.is_empty() {
		return false;
	}
	let edits = splices
		.into_iter()
		.map(|s| (s.range, Arc::<str>::from(s.text)));
	let Ok(changes) = ChangeSet::from_edits(len, edits) else {
		tracing::warn!("rules splices out of order");
		return false;
	};
	tracing::debug!(?op, "rules edit");
	crate::host::apply_edit(app, id, changes, EditKind::Other);
	true
}

/// What a key or menu item does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
	Step(isize),
	First,
	Last,
	Edit,
	Insert,
	Comment,
	MoveBy(isize),
	Delete,
	Fix,
	Find,
	Check,
	Copy,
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
	let a = match press.key.lowercase() {
		Key::Up if m.primary => Act::MoveBy(-1),
		Key::Down if m.primary => Act::MoveBy(1),
		Key::Up => Act::Step(-1),
		Key::Down => Act::Step(1),
		Key::Home => Act::First,
		Key::End => Act::Last,
		Key::Enter if m.primary => Act::Insert,
		Key::Enter if m.alt => Act::Comment,
		Key::Enter => Act::Edit,
		Key::Backspace | Key::Delete if !m.primary => Act::Delete,
		Key::Char('.') if m.primary => Act::Fix,
		Key::Char('f') if m.primary && !m.shift => Act::Find,
		Key::Char('l') if m.primary && !m.shift => Act::Check,
		Key::Char('c') if m.primary && !m.shift => Act::Copy,
		Key::F(10) if m.shift => Act::Menu,
		Key::Other(stencil_ui::Code::ContextMenu) => Act::Menu,
		_ => return,
	};
	ev.prevent();
	ev.stop();
	act(app, id, a);
}

/// Carries out `a` on the selection.
fn act<A: EditorHost>(app: &mut A, id: u64, a: Act) {
	let op = {
		let Some((ui, r)) = view(app, id) else {
			return;
		};
		let order: Vec<usize> = r
			.rows
			.iter()
			.filter_map(|row| {
				if let Row::Rule(i) = row {
					Some(*i)
				} else {
					None
				}
			})
			.collect();
		let at = r.sel.and_then(|s| order.iter().position(|&i| i == s));
		let n = r.rules.as_ref().map_or(0, |x| x.rules.len());
		let editable = !r.read_only;
		match a {
			Act::Step(by) => {
				let to = match at {
					Some(k) => order.get((k as isize + by).clamp(0, order.len() as isize - 1) as usize),
					None => order.first(),
				};
				r.select(ui, to.copied(), true);
				None
			},
			Act::First => {
				r.select(ui, order.first().copied(), true);
				None
			},
			Act::Last => {
				r.select(ui, order.last().copied(), true);
				None
			},
			Act::Edit if editable => {
				if let Some(s) = r.sel {
					begin(ui, r, Edit::Pattern(s));
				}
				None
			},
			Act::Insert if editable => {
				let at = r.sel.map_or(n, |s| s + 1);
				begin(ui, r, Edit::Insert(at));
				None
			},
			Act::Comment if editable => {
				if let Some(s) = r.sel {
					begin(ui, r, Edit::Comment(s));
				}
				None
			},
			Act::MoveBy(by) if editable => r.sel.and_then(|s| {
				let index = if by < 0 {
					s.checked_sub(1)?
				} else {
					(s + 1 < n).then_some(s + 2)?
				};
				let to = if by < 0 { s - 1 } else { s + 1 };
				Some((Op::Move { rule: s, index }, Some(to)))
			}),
			Act::Delete if editable => r
				.sel
				.map(|s| (Op::Remove(s), Some(s.min(n.saturating_sub(2))))),
			Act::Fix if editable => r.sel.and_then(|s| {
				let l = r.lints.iter().find(|l| l.rule == s && l.fix.is_some())?;
				let (text, _) = l.fix.clone()?;
				Some((Op::Splice(Splice { range: l.span.clone(), text }), Some(s)))
			}),
			Act::Find => {
				r.open_find(ui);
				None
			},
			Act::Check => {
				ui.focus(r.check_in);
				ui.select_input(r.check_in);
				None
			},
			Act::Copy => {
				if let Some(rule) = r.selected() {
					let text = r.text.get(rule.span.clone()).unwrap_or_default().to_owned();
					ui.copy(text);
				}
				None
			},
			Act::Menu => None,
			_ => None,
		}
	};
	if a == Act::Menu {
		let at = view(app, id).and_then(|(ui, r)| {
			let s = r.sel?;
			let el = r.row_els.iter().find(|(k, _)| *k == s)?.1;
			let rect = ui.rect(el);
			Some((rect.x + 40.0, rect.y + rect.h, el))
		});
		if let Some((x, y, el)) = at {
			menu(app, id, x, y, el);
		}
		return;
	}
	if let Some((op, select)) = op {
		apply(app, id, &op, select);
	}
	app.selection_changed(id);
}

/// Starts the inline edit `edit`: an input on the rule's row (a new row
/// for an insert), or in the right pane for attribute values.
fn begin<A: EditorHost>(ui: &mut Ui<A>, r: &mut RulesView, edit: Edit) {
	let Some(rules) = &r.rules else {
		return;
	};
	let id = r.id;
	let row_of = |i: usize| r.row_els.iter().find(|(k, _)| *k == i).map(|&(_, e)| e);
	let (host, initial, hint) = match &edit {
		Edit::Pattern(i) => {
			let Some(rule) = rules.rules.get(*i) else {
				return;
			};
			let Some(el) = row_of(*i) else { return };
			let p = ui
				.children(el)
				.iter()
				.copied()
				.find(|&c| ui.has_class(c, "ed-dr-p"))
				.unwrap_or(el);
			ui.clear_children(p);
			ui.add_class(p, "editing");
			(
				p,
				r.text
					.get(rule.pattern_span.clone())
					.unwrap_or_default()
					.to_owned(),
				None,
			)
		},
		Edit::Insert(i) => {
			let row = ui.create(Tag::Div);
			ui.add_class(row, "ed-dr-row");
			ui.add_class(row, "new");
			let after = i.checked_sub(1).and_then(row_of);
			let next = after.and_then(|a| {
				let kids = ui.children(r.list);
				kids
					.iter()
					.position(|&c| c == a)
					.and_then(|p| kids.get(p + 1).copied())
			});
			ui.insert_before(r.list, row, next);
			let n = ui.create(Tag::Span);
			ui.add_class(n, "ed-dr-n");
			ui.append(row, n);
			let p = ui.create(Tag::Span);
			ui.add_class(p, "ed-dr-p");
			ui.append(row, p);
			ui.scroll_into_view(row, stencil_ui::ScrollBlock::Nearest);
			(p, String::new(), Some(tr!("data_rules.add_pattern").into_owned()))
		},
		Edit::Comment(i) => {
			let Some(rule) = rules.rules.get(*i) else {
				return;
			};
			let Some(el) = row_of(*i) else { return };
			let row = ui.create(Tag::Div);
			ui.add_class(row, "ed-dr-sec");
			ui.add_class(row, "new");
			ui.insert_before(r.list, row, Some(el));
			let m = ui.create(Tag::Span);
			ui.add_class(m, "m");
			ui.set_text(m, "#");
			ui.append(row, m);
			let t = ui.create(Tag::Span);
			ui.add_class(t, "t");
			ui.append(row, t);
			let first = rules.rules.iter().position(|x| x.section == rule.section) == Some(*i);
			let title = rule
				.section
				.filter(|_| first)
				.and_then(|s| rules.sections.get(s))
				.map(|s| s.title.clone());
			if let Some(prev) = ui
				.children(r.list)
				.iter()
				.copied()
				.take_while(|&c| c != row)
				.last()
				&& title.is_some()
				&& ui.has_class(prev, "ed-dr-sec")
			{
				ui.add_class(prev, "ed-off");
			}
			(t, title.unwrap_or_default(), Some(tr!("data_rules.comment").into_owned()))
		},
		Edit::AttrValue(i, name) => {
			let Some(rule) = rules.rules.get(*i) else {
				return;
			};
			let value = rule
				.attrs
				.iter()
				.find(|a| &a.name == name)
				.and_then(|a| match &a.state {
					State::Value(v) => Some(v.clone()),
					_ => None,
				});
			let host = attr_host(ui, r);
			(host, value.unwrap_or_default(), Some(format!("{name}=")))
		},
		Edit::AttrNew(_) => {
			let host = attr_host(ui, r);
			(host, String::new(), Some(tr!("data_rules.attr_placeholder").into_owned()))
		},
	};
	let input = ui.create(Tag::Input);
	ui.add_class(input, "ed-dr-in");
	ui.set_attr(input, "type", "text");
	ui.set_attr(input, "spellcheck", "false");
	ui.set_attr(input, "autocomplete", "off");
	if let Some(h) = hint {
		ui.set_attr(input, "placeholder", h);
	}
	ui.append(host, input);
	ui.set_input_value(input, &initial);
	ui.on(input, EventKind::KeyDown, move |app: &mut A, ev| {
		ev.stop();
		match ev.key {
			Some(Key::Enter) => {
				ev.prevent();
				commit(app, id);
			},
			Some(Key::Escape) => {
				ev.prevent();
				cancel(app, id);
			},
			Some(Key::Tab) => {
				ev.prevent();
				commit(app, id);
			},
			_ => {},
		}
	});
	ui.on(input, EventKind::Blur, move |app: &mut A, _| {
		if view(app, id).is_some_and(|(_, r)| r.editing.is_some()) {
			commit(app, id);
		}
	});
	r.editing = Some((edit, input));
	ui.focus(input);
	ui.select_input(input);
}

/// The right pane's place for an attribute input (under the chips).
fn attr_host<A: 'static>(ui: &mut Ui<A>, r: &RulesView) -> NodeId {
	let chips = find_class(ui, r.pane, "ed-dr-chips").unwrap_or(r.pane);
	let host = ui.create(Tag::Div);
	ui.add_class(host, "ed-dr-attr-in");
	ui.append(chips, host);
	host
}

/// The first element of class `class` under `root`.
fn find_class<A: 'static>(ui: &Ui<A>, root: NodeId, class: &str) -> Option<NodeId> {
	let mut stack = vec![root];
	while let Some(n) = stack.pop() {
		if ui.has_class(n, class) {
			return Some(n);
		}
		stack.extend(ui.children(n).iter().rev().copied());
	}
	None
}

/// Drops the inline edit, showing the rows as they were.
fn cancel<A: EditorHost>(app: &mut A, id: u64) {
	if let Some((ui, r)) = view(app, id) {
		r.editing = None;
		r.render_rows(ui);
		r.render_pane(ui);
		ui.focus(r.root);
	}
}

/// Commits the inline edit.
fn commit<A: EditorHost>(app: &mut A, id: u64) {
	let op = {
		let Some((ui, r)) = view(app, id) else {
			return;
		};
		let Some((edit, input)) = r.editing.take() else {
			return;
		};
		let value = ui.input_value(input).to_owned();
		let rules = r.rules.as_ref();
		let op = match edit {
			Edit::Pattern(i) => {
				let old = rules
					.and_then(|x| x.rules.get(i))
					.and_then(|x| r.text.get(x.pattern_span.clone()));
				(old != Some(value.trim_end()) && !value.trim().is_empty())
					.then(|| (Op::SetPattern { rule: i, pattern: value.trim_end().to_owned() }, Some(i)))
			},
			Edit::Insert(i) => (!value.trim().is_empty())
				.then(|| (Op::Insert { index: i, line: value.trim_end().to_owned() }, Some(i))),
			Edit::Comment(i) => {
				let text = value.trim();
				Some((
					Op::Comment { rule: i, text: (!text.is_empty()).then(|| text.to_owned()) },
					Some(i),
				))
			},
			Edit::AttrValue(i, name) => (!value.is_empty()).then(|| {
				(Op::SetAttr { rule: i, name, state: Some(State::Value(value.clone())) }, Some(i))
			}),
			Edit::AttrNew(i) => parse_attr(&value)
				.map(|(name, state)| (Op::SetAttr { rule: i, name, state: Some(state) }, Some(i))),
		};
		r.render_rows(ui);
		r.render_pane(ui);
		ui.focus(r.root);
		op
	};
	if let Some((op, select)) = op {
		apply(app, id, &op, select);
	}
}

/// An attribute as typed: `name`, `-name`, `!name`, `name=value`.
pub(super) fn parse_attr(s: &str) -> Option<(String, State)> {
	let s = s.trim();
	let (name, state) = if let Some(n) = s.strip_prefix('-') {
		(n, State::Unset)
	} else if let Some(n) = s.strip_prefix('!') {
		(n, State::Unspecified)
	} else if let Some((n, v)) = s.split_once('=') {
		(n, State::Value(v.to_owned()))
	} else {
		(s, State::Set)
	};
	let ok = !name.is_empty() && !name.contains(char::is_whitespace) && !name.contains('=');
	ok.then(|| (name.to_owned(), state))
}

/// The row and action part under `target`: rule index, `data-act`, `data-n`.
fn part<A: 'static>(ui: &Ui<A>, target: NodeId) -> (Option<usize>, Option<(String, usize)>) {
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
		if let Some(stencil_ui::AttrValue::Num(n)) = ui.attr(el, "data-rule") {
			return (Some(*n as usize), act);
		}
	}
	(None, act)
}

/// A press on a row selects it; the secondary button opens the menu.
fn press<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let menu_at = {
		let Some((ui, r)) = view(app, id) else {
			return;
		};
		let (rule, _) = part(ui, ev.target);
		let Some(rule) = rule else {
			return;
		};
		if r.editing.is_none() {
			ui.focus(r.root);
		}
		r.select(ui, Some(rule), false);
		(ev.button == PointerButton::Secondary).then(|| {
			ev.prevent();
			let el = r
				.row_els
				.iter()
				.find(|(k, _)| *k == rule)
				.map_or(ev.target, |&(_, e)| e);
			(ev.x, ev.y, el)
		})
	};
	app.selection_changed(id);
	if let Some((x, y, el)) = menu_at {
		menu(app, id, x, y, el);
	}
}

/// A click on a row's part: Untrack…, the fix.
fn click<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let (rule, act_part) = part(app.ui(), ev.target);
	let (Some(rule), Some((a, _))) = (rule, act_part) else {
		return;
	};
	match a.as_str() {
		"untrack" => {
			let tracked = view(app, id)
				.and_then(|(_, r)| {
					r.facts()
						.and_then(|f| f.rules.get(rule))
						.map(|f| f.tracked.clone())
				})
				.unwrap_or_default();
			if !tracked.is_empty() {
				app.git_op(id, GitOp::Untrack(tracked));
			}
		},
		"fix" => act(app, id, Act::Fix),
		_ => {},
	}
}

/// The check field changed: ask the host about the path.
fn check<A: EditorHost>(app: &mut A, id: u64) {
	let rel = {
		let Some((ui, r)) = view(app, id) else {
			return;
		};
		let rel = ui.input_value(r.check_in).trim().to_owned();
		if rel.is_empty() {
			r.verdict_v = None;
		}
		r.render_verdict(ui);
		if rel.is_empty() {
			r.render_pane(ui);
		}
		rel
	};
	if !rel.is_empty() {
		app.check_path(id, &rel);
	}
}

/// The verdict's rule: select it here, or open its file beside.
fn decider<A: EditorHost>(app: &mut A, id: u64) {
	let target = {
		let Some((ui, r)) = view(app, id) else {
			return;
		};
		let Some(d) = r.verdict_v.as_ref().and_then(|v| v.ignore.clone()) else {
			return;
		};
		match (&d.source, &d.path) {
			(None, _) => {
				let i = r
					.rules
					.as_ref()
					.and_then(|x| x.rules.iter().position(|ru| ru.line == d.line));
				r.select(ui, i, true);
				ui.focus(r.root);
				None
			},
			(Some(_), Some(path)) => Some(path.clone()),
			(Some(_), None) => None,
		}
	};
	if let Some(path) = target {
		app.open_beside(id, std::path::Path::new(&path), &[]);
	}
	app.selection_changed(id);
}

/// The filter changed: the rows follow.
fn filtered<A: EditorHost>(app: &mut A, id: u64) {
	if let Some((ui, r)) = view(app, id) {
		r.query = ui.input_value(r.find_in).trim().to_lowercase();
		r.render_rows(ui);
	}
}

/// A suggestion chip, Add template…, or Track both.
fn foot_click<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let (_, act_part) = part(app.ui(), ev.target);
	let Some((a, n)) = act_part else {
		return;
	};
	match a.as_str() {
		"suggest" => {
			let pattern = view(app, id).and_then(|(_, r)| {
				r.facts()
					.and_then(|f| f.untracked.get(n))
					.map(|s| s.pattern.clone())
			});
			if let Some(p) = pattern {
				let end = view(app, id)
					.and_then(|(_, r)| r.rules.as_ref().map(|x| x.rules.len()))
					.unwrap_or(0);
				apply(app, id, &Op::AddSection { title: None, lines: vec![p] }, Some(end));
			}
		},
		"template" => {
			let items: Vec<MenuItem<A>> = stencil_data::rules::templates()
				.iter()
				.map(|t| {
					let name = t.name;
					MenuItem::new(name).on_click(move |app: &mut A| {
						let Some(t) = stencil_data::rules::templates()
							.iter()
							.find(|t| t.name == name)
						else {
							return;
						};
						let lines = super::model::template_lines(t)
							.into_iter()
							.map(str::to_owned)
							.collect();
						let end = view(app, id)
							.and_then(|(_, r)| r.rules.as_ref().map(|x| x.rules.len()))
							.unwrap_or(0);
						apply(
							app,
							id,
							&Op::AddSection { title: Some(name.to_owned()), lines },
							Some(end),
						);
					})
				})
				.collect();
			let rect = app.ui().rect(ev.target);
			app.popup(id, rect.x, rect.y + rect.h + 4.0, ev.target, items);
		},
		"track" => {
			let patterns: Vec<String> = view(app, id)
				.and_then(|(_, r)| {
					r.facts()
						.map(|f| f.large.iter().map(|l| l.pattern.clone()).collect())
				})
				.unwrap_or_default();
			for p in patterns {
				app.git_op(id, GitOp::LfsTrack(p));
			}
		},
		_ => {},
	}
}

/// A click in the right pane: a rules file, an attribute chip, the LFS
/// switch, the four attributes.
fn pane_click<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let (rule_at, act_part) = part(app.ui(), ev.target);
	let Some((a, n)) = act_part else {
		return;
	};
	let sel = view(app, id).and_then(|(_, r)| r.sel);
	match a.as_str() {
		"source" => {
			let path = view(app, id).and_then(|(_, r)| {
				r.facts
					.as_ref()
					.and_then(|f| f.sources.get(n))
					.map(|s| s.path.clone())
			});
			if let Some(p) = path {
				app.open_beside(id, std::path::Path::new(&p), &[]);
			}
		},
		"lfs" => {
			let pattern = view(app, id).and_then(|(_, r)| {
				let rule = r.selected()?;
				Some((r.written(rule).to_owned(), stencil_data::rules::is_lfs(rule)))
			});
			if let Some((p, on)) = pattern {
				app.git_op(
					id,
					if on {
						GitOp::LfsUntrack(p)
					} else {
						GitOp::LfsTrack(p)
					},
				);
			}
		},
		"quad" => {
			if let Some((ui, r)) = view(app, id) {
				r.show_quad = !r.show_quad;
				r.render_pane(ui);
			}
		},
		"attr-add" => {
			if let (Some(s), Some((ui, r))) = (sel, view(app, id))
				&& !r.read_only
			{
				begin(ui, r, Edit::AttrNew(s));
			}
		},
		"attr" => {
			let Some(rule) = rule_at.or(sel) else {
				return;
			};
			attr_menu(app, id, rule, n, ev.target);
		},
		_ => {},
	}
}

/// The menu of attribute `k` of rule `rule`: set, unset, unspecified, a
/// value, remove.
fn attr_menu<A: EditorHost>(app: &mut A, id: u64, rule: usize, k: usize, chip: NodeId) {
	let Some(name) = view(app, id).and_then(|(_, r)| {
		if r.read_only {
			return None;
		}
		r.rules
			.as_ref()?
			.rules
			.get(rule)?
			.attrs
			.get(k)
			.map(|a| (a.name.clone(), a.state.clone()))
	}) else {
		return;
	};
	let (name, state) = name;
	let set = |label: std::borrow::Cow<'static, str>, to: Option<State>, on: bool| {
		let name = name.clone();
		MenuItem::new(label.into_owned())
			.checked(on)
			.on_click(move |app: &mut A| {
				apply(
					app,
					id,
					&Op::SetAttr { rule, name: name.clone(), state: to.clone() },
					Some(rule),
				);
			})
	};
	let value_name = name.clone();
	let mut items = vec![
		set(tr!("data_rules.state_set_menu"), Some(State::Set), state == State::Set),
		set(tr!("data_rules.state_unset_menu"), Some(State::Unset), state == State::Unset),
		set(
			tr!("data_rules.state_unspecified_menu"),
			Some(State::Unspecified),
			state == State::Unspecified,
		),
		MenuItem::new(tr!("data_rules.state_value_menu").into_owned())
			.checked(matches!(state, State::Value(_)))
			.on_click(move |app: &mut A| {
				// After the menu closes and hands focus back to the chip.
				let name = value_name.clone();
				app.ui().after(0.0, move |app: &mut A| {
					if let Some((ui, r)) = view(app, id) {
						begin(ui, r, Edit::AttrValue(rule, name));
					}
				});
			}),
		MenuItem::separator(),
	];
	items.push(set(tr!("data_rules.attr_remove"), None, false).danger());
	let rect = app.ui().rect(chip);
	app.popup(id, rect.x, rect.y + rect.h + 4.0, chip, items);
}

/// The context menu of the selected rule.
fn menu<A: EditorHost>(app: &mut A, id: u64, x: f32, y: f32, invoker: NodeId) {
	let Some((editable, fix)) = view(app, id).map(|(_, r)| {
		let fix = r
			.sel
			.is_some_and(|s| r.lints.iter().any(|l| l.rule == s && l.fix.is_some()));
		(!r.read_only, fix)
	}) else {
		return;
	};
	let item = |label: std::borrow::Cow<'static, str>, keys: &str, a: Act| {
		MenuItem::new(label.into_owned())
			.keys(keys)
			.on_click(move |app: &mut A| act(app, id, a))
	};
	let mut items = Vec::new();
	if editable && fix {
		items.push(item(tr!("data_rules.menu_fix"), "⌘.", Act::Fix));
		items.push(MenuItem::separator());
	}
	if editable {
		items.push(item(tr!("data_rules.menu_edit"), "⏎", Act::Edit));
		items.push(item(tr!("data_rules.menu_insert"), "⌘⏎", Act::Insert));
		items.push(item(tr!("data_rules.menu_comment"), "⌥⏎", Act::Comment));
		items.push(item(tr!("data_rules.menu_move_up"), "⌘↑", Act::MoveBy(-1)));
		items.push(item(tr!("data_rules.menu_move_down"), "⌘↓", Act::MoveBy(1)));
		items.push(MenuItem::separator());
	}
	items.push(item(tr!("data_rules.menu_copy"), "⌘C", Act::Copy));
	if editable {
		items.push(MenuItem::separator());
		items.push(item(tr!("data_rules.menu_delete"), "⌫", Act::Delete).danger());
	}
	app.popup(id, x, y, invoker, items);
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn typed_attributes_read_as_states() {
		assert_eq!(parse_attr("text"), Some(("text".into(), State::Set)));
		assert_eq!(parse_attr("-diff"), Some(("diff".into(), State::Unset)));
		assert_eq!(parse_attr("!eol"), Some(("eol".into(), State::Unspecified)));
		assert_eq!(parse_attr(" eol=lf "), Some(("eol".into(), State::Value("lf".into()))));
		assert_eq!(parse_attr("a b"), None);
		assert_eq!(parse_attr("=x"), None);
		assert_eq!(parse_attr(""), None);
	}
}
