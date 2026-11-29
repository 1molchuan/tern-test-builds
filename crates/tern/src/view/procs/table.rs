//! The process table's rows: which processes show, in what order and how
//! deep ([`arrange`]), and how a pooled row shows one ([`Fill`]).

use std::{
	cmp::Ordering,
	collections::{HashMap, HashSet},
};

use stencil_i18n::tr;
use stencil_icons::IconHandle;
use stencil_procs::{Proc, State};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, NodeId, Tag, Ui,
	css::{BgSize, Length, Property as P, Value},
};

use super::{Tern, units};
use crate::{
	program::Program,
	session::procs::{Column, ProcsBlock},
};

/// Indent per tree level (px), as the kit's `.tree-row` guides space them.
pub const INDENT: f32 = 14.0;

/// One shown row: a process and where it sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
	/// The process's index in the snapshot.
	pub at:      usize,
	/// Its depth in the tree (0 in a flat list).
	pub depth:   u16,
	/// It has children shown (or folded away) under it.
	pub kids:    bool,
	/// How many children it has (the phone says so under a folded parent).
	pub helpers: u32,
	/// It shows only as the ancestor of a match of the filter.
	pub context: bool,
}

/// The rows `procs` shows as `block` arranges them, keeping those that
/// match `filter` (lowercase; empty keeps all): a flat list sorted by the
/// block's column, or a tree whose siblings sort among themselves, folded
/// under the parents in `shut`. Filtering a tree keeps each match's
/// ancestors (as context) and unfolds everything.
pub fn arrange(procs: &[Proc], block: ProcsBlock, filter: &str, shut: &HashSet<u32>) -> Vec<Row> {
	arrange_selected(
		procs,
		block,
		Selection {
			matched:  procs.iter().map(|p| matches(p, filter)).collect(),
			filtered: !filter.is_empty(),
		},
		shut,
	)
}

/// A process selection, whether filtered (to retain and unfold matching
/// ancestors).
pub struct Selection {
	/// Which process indices match.
	pub matched:  Vec<bool>,
	/// A filter is active.
	pub filtered: bool,
}

/// Arranges a checked selection with the same column order and tree as the
/// process table.
pub fn arrange_selected(
	procs: &[Proc],
	block: ProcsBlock,
	selection: Selection,
	shut: &HashSet<u32>,
) -> Vec<Row> {
	// Names fold case once per arrangement, not once per comparison.
	let names: Vec<String> = if block.sort == Column::Name {
		procs.iter().map(|p| p.name.to_lowercase()).collect()
	} else {
		Vec::new()
	};
	let order = |&a: &usize, &b: &usize| compare(procs, &names, a, b, block);
	let matched = selection.matched;
	if !block.tree {
		let mut at: Vec<usize> = (0..procs.len()).filter(|&i| matched[i]).collect();
		at.sort_by(order);
		return at
			.into_iter()
			.map(|at| Row { at, depth: 0, kids: false, helpers: 0, context: false })
			.collect();
	}
	let index: HashMap<u32, usize> = procs.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
	let parent = |i: usize| {
		procs[i]
			.parent
			.filter(|&pp| pp != procs[i].pid)
			.and_then(|pp| index.get(&pp).copied())
	};
	// Kept: every match and, while filtering, its ancestors.
	let mut kept = matched.clone();
	if selection.filtered {
		for i in (0..procs.len()).filter(|&i| matched[i]) {
			let mut at = parent(i);
			let mut steps = 0;
			while let Some(p) = at.filter(|&p| !kept[p] && steps < procs.len()) {
				kept[p] = true;
				at = parent(p);
				steps += 1;
			}
		}
	}
	let mut kids: Vec<Vec<usize>> = vec![Vec::new(); procs.len()];
	let mut roots = Vec::new();
	for i in (0..procs.len()).filter(|&i| kept[i]) {
		match parent(i) {
			Some(p) if kept[p] => kids[p].push(i),
			_ => roots.push(i),
		}
	}
	roots.sort_by(order);
	for list in &mut kids {
		list.sort_by(order);
	}
	let mut rows = Vec::with_capacity(roots.len());
	let mut seen = vec![false; procs.len()];
	// Folded subtrees are walked too (unshown), so only a loop no root
	// reaches is left unseen.
	let mut walk = |root: usize, rows: &mut Vec<Row>| {
		let mut stack = vec![(root, 0_u16, true)];
		while let Some((i, depth, shown)) = stack.pop() {
			if std::mem::replace(&mut seen[i], true) {
				continue;
			}
			if shown {
				rows.push(Row {
					at: i,
					depth,
					kids: !kids[i].is_empty(),
					helpers: u32::try_from(kids[i].len()).unwrap_or(u32::MAX),
					context: !matched[i],
				});
			}
			let open = shown && (selection.filtered || !shut.contains(&procs[i].pid));
			stack.extend(
				kids[i]
					.iter()
					.rev()
					.map(|&k| (k, depth.saturating_add(1), open)),
			);
		}
	};
	for root in roots {
		walk(root, &mut rows);
	}
	// Parents naming each other (a pid reused mid-sample) leave a loop no
	// root reaches: it hangs at the top level.
	let mut stray: Vec<usize> = (0..procs.len()).filter(|&i| kept[i]).collect();
	stray.sort_by(order);
	for i in stray {
		walk(i, &mut rows);
	}
	rows
}

/// Whether `p` matches `filter` (lowercase): in its name, user or command
/// line, or as the start of its id.
fn matches(p: &Proc, filter: &str) -> bool {
	if filter.is_empty() {
		return true;
	}
	let has = |text: &str| text.to_lowercase().contains(filter);
	(filter.bytes().all(|b| b.is_ascii_digit()) && p.pid.to_string().starts_with(filter))
		|| has(&p.name)
		|| p.user.as_deref().is_some_and(has)
		|| p.cmd.iter().any(|arg| has(arg))
}

/// Process `i` against `j` in `block`'s order (`names`: the lowercase
/// names when it sorts by name); ties go by id either way, so rows keep
/// their places between samples.
fn compare(procs: &[Proc], names: &[String], i: usize, j: usize, block: ProcsBlock) -> Ordering {
	let (a, b) = (&procs[i], &procs[j]);
	let key = match block.sort {
		Column::Name => names[i].cmp(&names[j]),
		Column::Pid => a.pid.cmp(&b.pid),
		Column::User => a.user.cmp(&b.user),
		Column::Cpu => a.cpu.total_cmp(&b.cpu),
		Column::Memory => a.memory.cmp(&b.memory),
		Column::Gpu => a.gpu.unwrap_or(-1.0).total_cmp(&b.gpu.unwrap_or(-1.0)),
		Column::Threads => a.threads.cmp(&b.threads),
		Column::Disk => (a.disk_read + a.disk_write).cmp(&(b.disk_read + b.disk_write)),
	};
	let key = if block.descending { key.reverse() } else { key };
	key.then(a.pid.cmp(&b.pid))
}

/// The shared process-table column declarations.
pub fn columns<'a>(
	labels: &'a [std::borrow::Cow<'static, str>; 8],
) -> [stencil_kit::table::Column<'a>; 8] {
	std::array::from_fn(|i| stencil_kit::table::Column {
		label:    &labels[i],
		class:    "pr-h",
		width:    None,
		grow:     0.0,
		align:    stencil_kit::table::Align::Start,
		sortable: true,
	})
}

/// The cells after the name, in table order.
const CELLS: [Column; 7] = [
	Column::Pid,
	Column::User,
	Column::Cpu,
	Column::Memory,
	Column::Gpu,
	Column::Threads,
	Column::Disk,
];

/// Row state bits, each a class on the row.
const BITS: [(u8, &str); 6] =
	[(1, "on"), (2, "cur"), (4, "leaf"), (8, "shut"), (16, "dim"), (32, "own")];

/// One mounted row's elements and what they show.
pub struct Cells {
	/// The fold chevron.
	tw:      NodeId,
	/// The program's app icon.
	svg:     IconHandle,
	/// The app icon shown; a new slot mounts [`Program::Other`]'s.
	icon:    Icon,
	/// The process name.
	name:    NodeId,
	/// Its arguments, dim after the name.
	args:    NodeId,
	/// The line under the name on the phone: a folded parent's helpers.
	sub:     NodeId,
	/// The helpers `sub` counts (0: none shown).
	helpers: u32,
	/// The cells after the name ([`CELLS`]).
	cols:    [NodeId; 7],
	/// What each text slot shows: name, arguments, then [`CELLS`].
	texts:   [String; 9],
	/// Bar lengths shown (CPU, memory), in percent.
	bars:    [u8; 2],
	/// State bits ([`BITS`]).
	bits:    u8,
	/// The process state shown.
	state:   Option<State>,
	/// Depth shown.
	depth:   u16,
}

/// What rows fill from, borrowed per sync.
pub struct Fill<'a> {
	/// The snapshot's processes.
	pub procs:    &'a [Proc],
	/// The rows shown.
	pub rows:     &'a [Row],
	/// The selected processes.
	pub selected: &'a HashSet<u32>,
	/// The keyboard cursor's process.
	pub cursor:   Option<u32>,
	/// Folded parents.
	pub shut:     &'a HashSet<u32>,
	/// The biggest resident memory shown (the memory bars' full length).
	pub memory:   u64,
	/// Tern's own process, when the rows are this machine's.
	pub own:      Option<u32>,
	/// Indent per tree level (px): [`INDENT`], wider on the phone.
	pub indent:   f32,
}

impl Cells {
	/// Forgets the indent shown, so the next fill writes it again (the
	/// indent per level changed).
	pub const fn forget_indent(&mut self) {
		self.depth = u16::MAX;
	}
}

impl Fill<'_> {
	/// Builds a new row's children in `node` (a `div.tree-row`) once.
	pub fn create(
		ui: &mut Ui<Tern>,
		node: NodeId,
		columns: &[stencil_kit::table::ColumnGeometry],
	) -> Cells {
		ui.add_class(node, "pr-row");
		ui.add_class(node, "tp-press");
		stencil_kit::table::row(ui, node);
		let tw = Component::<Tern>::mount(Icon::Chev, ui, node).root;
		ui.add_class(tw, "tw");
		ui.set_attr(tw, "aria-hidden", "true");
		let span = |ui: &mut Ui<Tern>, parent: NodeId, class: &str| {
			let s = ui.create(Tag::Span);
			ui.add_class(s, class);
			ui.append(parent, s);
			s
		};
		let ic = span(ui, node, "pr-ic");
		ui.set_attr(ic, "aria-hidden", "true");
		let svg = Component::<Tern>::mount(Program::Other.icon(), ui, ic);
		let lbl = span(ui, node, "lbl");
		stencil_kit::table::cell(ui, lbl, columns[0]);
		let name = span(ui, lbl, "pr-n");
		let args = span(ui, lbl, "pr-a");
		let sub = span(ui, lbl, "pr-sub");
		let cols = std::array::from_fn(|index| {
			let cell = span(ui, node, "pr-c");
			ui.add_class(cell, CELLS[index].code());
			stencil_kit::table::cell(ui, cell, columns[index + 1]);
			cell
		});
		Cells {
			tw,
			svg,
			icon: Program::Other.icon(),
			name,
			args,
			sub,
			helpers: 0,
			cols,
			texts: Default::default(),
			bars: [u8::MAX; 2],
			bits: u8::MAX,
			state: None,
			depth: u16::MAX,
		}
	}

	/// Shows `row` in `node`; writes only what differs from `slot`.
	pub fn fill(&self, ui: &mut Ui<Tern>, node: NodeId, slot: &mut Cells, row: usize) {
		let Some(&r) = self.rows.get(row) else { return };
		let p = &self.procs[r.at];
		let flag = |on: bool, bit: u8| if on { bit } else { 0 };
		let bits = flag(self.selected.contains(&p.pid), 1)
			| flag(self.cursor == Some(p.pid), 2)
			| flag(!r.kids, 4)
			| flag(r.kids && self.shut.contains(&p.pid), 8)
			| flag(r.context, 16)
			| flag(Some(p.pid) == self.own, 32);
		if slot.bits != bits {
			// `u8::MAX`: never filled, every class is written.
			let changed = if slot.bits == u8::MAX {
				u8::MAX
			} else {
				slot.bits ^ bits
			};
			for (bit, class) in BITS {
				if changed & bit != 0 {
					ui.toggle_class(node, class, bits & bit != 0);
				}
			}
			ui.set_attr(node, "aria-selected", if bits & 1 != 0 { "true" } else { "false" });
			if r.kids {
				ui.set_attr(node, "aria-expanded", if bits & 8 == 0 { "true" } else { "false" });
			} else {
				ui.remove_attr(node, "aria-expanded");
			}
			slot.bits = bits;
		}
		if slot.state != Some(p.state) {
			if let Some(old) = slot.state {
				ui.toggle_class(node, state_class(old), false);
			}
			ui.toggle_class(node, state_class(p.state), true);
			slot.state = Some(p.state);
		}
		let helpers = if bits & 8 == 0 { 0 } else { r.helpers };
		if slot.helpers != helpers {
			slot.helpers = helpers;
			let text = match helpers {
				0 => String::new(),
				1 => tr!("widgets.procs_table.label_1_helper").into_owned(),
				n => tr!("widgets.procs_table.helpers", n = stencil_i18n::Arg::display(&n)),
			};
			ui.set_text(slot.sub, &text);
			ui.toggle_class(node, "subbed", helpers > 0);
		}
		if slot.depth != r.depth {
			slot.depth = r.depth;
			let indent = f32::from(r.depth) * self.indent;
			ui.style(slot.tw).set(P::MarginLeft, indent);
			ui.style(node).set(
				P::BackgroundSize,
				Value::Sizes(
					[BgSize::Explicit(Some(Length::Px(indent)), Some(Length::Percent(100.0)))].into(),
				),
			);
			ui.set_attr(node, "aria-level", u32::from(r.depth) + 1);
		}
		let icon = glyph(p);
		if slot.icon != icon {
			slot.svg.show(ui, icon);
			slot.icon = icon;
		}
		let gpu = p.gpu.map_or_default(units::share);
		let texts = [
			p.name.clone(),
			arguments(p),
			p.pid.to_string(),
			p.user.clone().unwrap_or_default(),
			units::share(p.cpu),
			units::size(p.memory),
			gpu,
			p.threads.map_or_default(|t| t.to_string()),
			units::rate(p.disk_read + p.disk_write),
		];
		let mut nodes = [slot.name; 9];
		nodes[1] = slot.args;
		nodes[2..].copy_from_slice(&slot.cols);
		for ((text, shown), node) in texts.into_iter().zip(&mut slot.texts).zip(nodes) {
			if *shown != text {
				ui.set_text(node, &text);
				*shown = text;
			}
		}
		let bars = [percent(p.cpu / 100.0), percent(ratio(p.memory, self.memory))];
		for (i, cell) in [(0, slot.cols[2]), (1, slot.cols[3])] {
			if slot.bars[i] != bars[i] {
				slot.bars[i] = bars[i];
				ui.style(cell)
					.var("--p", Length::Percent(f32::from(bars[i])));
			}
		}
	}
}

/// `share` (0–1, clamped) in whole percent.
fn percent(share: f32) -> u8 {
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0–100")]
	let p = (share.clamp(0.0, 1.0) * 100.0).round() as u8;
	p
}

/// `part` of `whole` (0 when the whole is).
fn ratio(part: u64, whole: u64) -> f32 {
	if whole == 0 {
		return 0.0;
	}
	#[expect(clippy::cast_precision_loss, reason = "a bar's length")]
	let r = part as f32 / whole as f32;
	r
}

/// The row class a process state adds (`run`, `stop`, …; none for the
/// usual sleeping or idle).
const fn state_class(state: State) -> &'static str {
	match state {
		State::Running => "run",
		State::Stopped => "stop",
		State::Zombie => "zombie",
		State::Sleeping | State::Idle | State::Other => "rest",
	}
}

/// What follows the name: the arguments past the program, joined, their
/// paths down to file names (`server.js --port 3000`).
fn arguments(p: &Proc) -> String {
	let mut out = String::new();
	for arg in p.cmd.iter().skip(1).take(8) {
		if !out.is_empty() {
			out.push(' ');
		}
		let short = if arg.starts_with('/') {
			arg.rsplit('/').next().unwrap_or(arg)
		} else {
			arg
		};
		out.push_str(short);
		if out.len() > 120 {
			break;
		}
	}
	out
}

/// The app icon of the program a process runs ([`Program::of_process`]):
/// the generic executable's for a program Tern doesn't know.
pub fn glyph(p: &Proc) -> Icon {
	Program::of_process(&p.name, &p.cmd).icon()
}

/// The name of a sort column.
pub(super) fn label(column: Column) -> std::borrow::Cow<'static, str> {
	match column {
		Column::Name => tr!("widgets.procs_table.name"),
		Column::Pid => tr!("widgets.procs_table.pid"),
		Column::User => tr!("widgets.procs_table.user"),
		Column::Cpu => tr!("widgets.procs_table.cpu"),
		Column::Memory => tr!("widgets.procs_table.memory"),
		Column::Gpu => tr!("widgets.procs_table.gpu"),
		Column::Threads => tr!("widgets.procs_table.threads"),
		Column::Disk => tr!("widgets.procs_table.disk"),
	}
}

#[cfg(test)]
mod tests {
	use std::collections::HashSet;

	use stencil_procs::{Proc, State};

	use super::{Row, arrange};
	use crate::session::procs::{Column, ProcsBlock};

	fn proc(pid: u32, parent: u32, name: &str, cpu: f32) -> Proc {
		Proc {
			pid,
			parent: Some(parent),
			name: name.to_owned(),
			exe: None,
			cwd: None,
			cmd: vec![name.to_owned(), format!("--id={pid}")],
			user: Some(String::from("can")),
			state: State::Sleeping,
			cpu,
			memory: 0,
			gpu: None,
			gpu_memory: None,
			disk_read: 0,
			disk_write: 0,
			threads: None,
			started: 0,
		}
	}

	/// launchd(1) ─ zsh(10) ─ cargo(11) ─ rustc(12); launchd ─ node(20).
	fn family() -> Vec<Proc> {
		vec![
			proc(12, 11, "rustc", 90.0),
			proc(1, 0, "launchd", 0.5),
			proc(20, 1, "node", 40.0),
			proc(10, 1, "zsh", 0.0),
			proc(11, 10, "cargo", 1.0),
		]
	}

	fn pids(procs: &[Proc], rows: &[Row]) -> Vec<(u32, u16)> {
		rows.iter().map(|r| (procs[r.at].pid, r.depth)).collect()
	}

	const BUSIEST: ProcsBlock =
		ProcsBlock { sort: Column::Cpu, descending: true, tree: false };

	#[test]
	fn a_flat_list_sorts_by_the_column_with_ties_by_id() {
		let mut procs = family();
		procs.push(proc(5, 1, "idle", 0.0));
		let rows = arrange(&procs, BUSIEST, "", &HashSet::new());
		let order: Vec<u32> = rows.iter().map(|r| procs[r.at].pid).collect();
		assert_eq!(order, [12, 20, 11, 1, 5, 10], "busiest first; 0% ties by id");
		let up = ProcsBlock { descending: false, ..BUSIEST };
		let rows = arrange(&procs, up, "", &HashSet::new());
		assert_eq!(procs[rows[0].at].pid, 5, "ascending: the idle tie still goes by id");
	}

	#[test]
	fn a_tree_nests_children_and_sorts_siblings() {
		let procs = family();
		let tree = ProcsBlock { tree: true, ..BUSIEST };
		let rows = arrange(&procs, tree, "", &HashSet::new());
		assert_eq!(pids(&procs, &rows), [(1, 0), (20, 1), (10, 1), (11, 2), (12, 3)]);
		assert!(rows[0].kids && !rows[1].kids);
	}

	#[test]
	fn a_folded_parent_hides_its_subtree_but_still_has_kids() {
		let procs = family();
		let tree = ProcsBlock { tree: true, ..BUSIEST };
		let rows = arrange(&procs, tree, "", &HashSet::from([10]));
		assert_eq!(pids(&procs, &rows), [(1, 0), (20, 1), (10, 1)]);
		assert!(rows[2].kids, "the fold keeps its chevron");
	}

	#[test]
	fn filtering_a_tree_keeps_ancestors_as_context_and_unfolds() {
		let procs = family();
		let tree = ProcsBlock { tree: true, ..BUSIEST };
		let rows = arrange(&procs, tree, "rustc", &HashSet::from([10]));
		assert_eq!(pids(&procs, &rows), [(1, 0), (10, 1), (11, 2), (12, 3)]);
		let context: Vec<bool> = rows.iter().map(|r| r.context).collect();
		assert_eq!(context, [true, true, true, false]);
	}

	#[test]
	fn the_filter_matches_names_arguments_users_and_id_prefixes() {
		let procs = family();
		let hits = |q: &str| {
			let rows = arrange(&procs, BUSIEST, q, &HashSet::new());
			let mut p: Vec<u32> = rows.iter().map(|r| procs[r.at].pid).collect();
			p.sort_unstable();
			p
		};
		assert_eq!(hits("car"), [11]);
		assert_eq!(hits("--id=2"), [20]);
		assert_eq!(hits("1"), [1, 10, 11, 12], "digits match ids by their start");
		assert_eq!(hits("can").len(), 5, "the user");
	}

	#[test]
	fn a_parent_cycle_or_self_parent_still_lists_every_process_once() {
		let procs = vec![proc(1, 1, "kernel", 0.0), proc(2, 3, "a", 0.0), proc(3, 2, "b", 0.0)];
		let tree = ProcsBlock { tree: true, ..BUSIEST };
		let rows = arrange(&procs, tree, "", &HashSet::new());
		let mut seen: Vec<u32> = rows.iter().map(|r| procs[r.at].pid).collect();
		seen.sort_unstable();
		assert_eq!(seen, [1, 2, 3]);
	}
}
