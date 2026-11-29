//! The functions sheet's rows: every function the flame graph shows with
//! its self and total share, the most self time first (or the most total),
//! filtered by the search. A row is a virtual container item ([`Fill`]).

use std::cmp::Reverse;

use stencil_i18n::tr;
use stencil_ui::{NodeId, Tag, Ui, css::Length};
use stencil_window::grammar::Grammar;

use crate::{
	profiling::{Function, Profile, compact, short},
	view::Tern,
};

/// What the sheet sorts by, by its name in world commands and `state`
/// (`profile sort total`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Grammar)]
pub enum Sort {
	/// Samples that ended in the function.
	#[default]
	#[op("self")]
	Own,
	/// Samples with the function anywhere on the stack.
	#[op("total")]
	Total,
}

/// The rows `functions` shows sorted by `sort`, keeping those whose name
/// holds `query` (lowercase; empty keeps all): indices into `functions`.
pub fn arrange(profile: &Profile, functions: &[Function], sort: Sort, query: &str) -> Vec<usize> {
	let mut rows: Vec<usize> = (0..functions.len())
		.filter(|&i| {
			query.is_empty()
				|| profile.frames[functions[i].frame as usize]
					.name
					.to_lowercase()
					.contains(query)
		})
		.collect();
	if sort == Sort::Total {
		rows.sort_by_key(|&i| (Reverse(functions[i].total), Reverse(functions[i].own), i));
	}
	rows
}

/// `part` of `whole` in percent.
pub fn percent(part: u64, whole: u64) -> f64 {
	if whole == 0 {
		return 0.0;
	}
	#[expect(clippy::cast_precision_loss, reason = "shares shown to one decimal")]
	let share = part as f64 * 100.0 / whole as f64;
	share
}

/// A share as the sheet says it (`12.3%`, `<0.1%`).
pub fn share(part: u64, whole: u64) -> String {
	let p = percent(part, whole);
	if part > 0 && p < 0.1 {
		String::from("<0.1%")
	} else {
		format!("{p:.1}%")
	}
}

/// A profile weight as elapsed time or a sample count.
pub fn weight(value: u64, time_weighted: bool) -> String {
	if !time_weighted {
		return stencil_code::find::thousands(usize::try_from(value).unwrap_or(usize::MAX));
	}
	if value >= 1_000_000 {
		tr!(
			"widgets.profiler_functions.s_2",
			value1 = stencil_i18n::Arg::display(&(value / 1_000_000)),
			value2 = format!("{:03}", value % 1_000_000 / 1_000),
		)
	} else if value >= 1_000 {
		tr!(
			"widgets.profiler_functions.ms",
			value1 = stencil_i18n::Arg::display(&(value / 1_000)),
			value2 = format!("{:03}", value % 1_000),
		)
	} else {
		tr!("widgets.profiler_functions.s", value = stencil_i18n::Arg::display(&value))
	}
}

/// The shared functions-table column declarations.
pub fn columns<'a>(
	labels: &'a [std::borrow::Cow<'static, str>; 3],
) -> [stencil_kit::table::Column<'a>; 3] {
	[
		stencil_kit::table::Column {
			label:    &labels[0],
			class:    "fl-h own",
			width:    None,
			grow:     0.0,
			align:    stencil_kit::table::Align::Start,
			sortable: true,
		},
		stencil_kit::table::Column {
			label:    &labels[1],
			class:    "fl-h total",
			width:    None,
			grow:     0.0,
			align:    stencil_kit::table::Align::Start,
			sortable: true,
		},
		stencil_kit::table::Column {
			label:    &labels[2],
			class:    "fl-h name",
			width:    None,
			grow:     0.0,
			align:    stencil_kit::table::Align::Start,
			sortable: false,
		},
	]
}

/// One mounted row's elements and what they show.
pub struct Cells {
	/// Self share.
	own:   NodeId,
	/// Total share.
	total: NodeId,
	/// The function's name.
	name:  NodeId,
	/// Its binary.
	from:  NodeId,
	/// What it shows: the function and its picked and cursor state.
	shown: Option<(usize, bool, bool, u64)>,
}

/// What rows fill from, borrowed per sync.
pub struct Fill<'a> {
	/// The profile.
	pub profile:   &'a Profile,
	/// Every function shown.
	pub functions: &'a [Function],
	/// The rows: indices into `functions`.
	pub rows:      &'a [usize],
	/// The samples shown (the shares' whole).
	pub whole:     u64,
	/// The picked function's frame.
	pub picked:    Option<u32>,
	/// The keyboard cursor's row.
	pub cursor:    Option<usize>,
	/// Bumped whenever what the rows show changes under the same indices.
	pub epoch:     u64,
}

impl Fill<'_> {
	/// Builds a new row's children in `node` (a `div.tree-row`) once.
	pub fn create(
		ui: &mut Ui<Tern>,
		node: NodeId,
		columns: &[stencil_kit::table::ColumnGeometry],
	) -> Cells {
		ui.add_class(node, "fl-row");
		stencil_kit::table::row(ui, node);
		let span = |ui: &mut Ui<Tern>, class: &str, index: usize| {
			let s = ui.create(Tag::Span);
			ui.add_class(s, class);
			stencil_kit::table::cell(ui, s, columns[index]);
			ui.append(node, s);
			s
		};
		let own = span(ui, "fl-c", 0);
		ui.add_class(own, "own");
		let total = span(ui, "fl-c", 1);
		ui.add_class(total, "total");
		let label = span(ui, "lbl", 2);
		let name = ui.create(Tag::Span);
		ui.add_class(name, "fl-fn");
		ui.append(label, name);
		let from = ui.create(Tag::Span);
		ui.add_class(from, "fl-fm");
		ui.append(label, from);
		Cells { own, total, name, from, shown: None }
	}

	/// Shows `row` in `node`; writes only what differs from `slot`.
	pub fn fill(&self, ui: &mut Ui<Tern>, node: NodeId, slot: &mut Cells, row: usize) {
		let Some(&at) = self.rows.get(row) else {
			return;
		};
		let f = self.functions[at];
		let picked = self.picked == Some(f.frame);
		let cursor = self.cursor == Some(row);
		let key = (at, picked, cursor, self.epoch);
		if slot.shown == Some(key) {
			return;
		}
		slot.shown = Some(key);
		ui.toggle_class(node, "on", picked);
		ui.toggle_class(node, "cur", cursor);
		ui.set_attr(node, "aria-selected", if picked { "true" } else { "false" });
		let frame = &self.profile.frames[f.frame as usize];
		ui.set_text(slot.own, &share(f.own, self.whole));
		#[expect(clippy::cast_possible_truncation, reason = "a percentage")]
		let bar = percent(f.own, self.whole) as f32;
		ui.style(slot.own).var("--p", Length::Percent(bar));
		ui.set_text(slot.total, &share(f.total, self.whole));
		ui.set_text(slot.name, &compact(&short(&frame.name)));
		ui.set_attr(node, "title", frame.name.clone());
		ui.toggle_class(node, "idle", frame.idle);
		ui.set_text(slot.from, self.profile.module(f.frame).unwrap_or_default());
	}
}
