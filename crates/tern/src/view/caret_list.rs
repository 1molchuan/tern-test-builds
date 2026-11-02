//! A completion list anchored at an editor caret.
//!
//! The SQLite block's SQL completion and the notebook block's kernel
//! completion share it: a glass popover under the caret (over it near the
//! window's bottom) listing rows — the kind's icon, the word with its typed
//! start marked, a muted detail on the right — and an optional
//! documentation line under the list.
//!
//! The owner keeps the [`CaretList`] in its own state, routes the keys
//! (↑ ↓ ⇞ ⇟ through [`CaretList::step_to`] and [`CaretList::select`], ⏎ ⇥
//! to its accept) and fills the documentation line for the selected row
//! ([`CaretList::set_doc`]); a click on a row picks it, hovering selects.
//!
//! ```text
//! .tn-clist.<owner class>   role=listbox
//!   .tn-clist-list          .tn-cmp-row × n (+ .tn-cmp-more)
//!   .tn-clist-doc[.on]
//! ```

use std::rc::Rc;

use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, EventKind, InlineStyle, NodeId, ScrollBlock, Ui, css::Property as P, gfx::Rect, ui,
};

use super::Tern;

/// Rows mounted at most (the rest are a narrower start away).
pub const LIMIT: usize = 80;

/// The popover's width (px; `styles/complete.css`).
const WIDTH: f32 = 380.0;

/// The popover's tallest (px): above the caret when it wouldn't fit below.
const HEIGHT: f32 = 260.0;

/// Between the caret and the popover (px).
const GAP: f32 = 4.0;

/// One row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
	/// The kind's icon.
	pub icon:   Icon,
	/// The word.
	pub word:   String,
	/// How many chars at the word's start are what was typed (marked).
	pub marked: usize,
	/// Muted on the right.
	pub detail: String,
}

/// Picks or selects row `i` for the list's owner.
pub type OnRow = Rc<dyn Fn(&mut Tern, usize)>;

/// A mounted list.
pub struct CaretList {
	/// `.tn-clist`.
	root: NodeId,
	/// `.tn-clist-doc`.
	doc:  NodeId,
	/// The rows mounted, in order.
	rows: Vec<NodeId>,
	/// The selected row.
	sel:  usize,
}

impl CaretList {
	/// Mounts `rows` (at most [`LIMIT`]; the rest counted at the end) into
	/// `<body>` by the viewport box `caret`, the first one selected.
	/// `class` names the owner's flavor, `label` the listbox; a click on a
	/// row calls `pick`, the pointer moving over one calls `hover`.
	pub fn mount(
		ui: &mut Ui<Tern>,
		class: &str,
		label: &str,
		rows: &[Row],
		caret: Rect,
		pick: OnRow,
		hover: OnRow,
	) -> Self {
		let body = ui.body();
		let r = ui!(ui, body =>
			<div class="tn-clist" role="listbox" aria-label={label.to_owned()}
				on:pointerdown={|_app: &mut Tern, ev| { ev.prevent(); ev.stop(); }}>
				<div ref=list class="tn-clist-list"/>
				<div ref=doc class="tn-clist-doc"/>
			</div>
		);
		ui.add_class(r.root, class);
		let mut nodes = Vec::with_capacity(rows.len().min(LIMIT));
		for (i, row) in rows.iter().take(LIMIT).enumerate() {
			let (typed, rest) = split_chars(&row.word, row.marked);
			let pick = Rc::clone(&pick);
			let n = ui!(ui, r.list =>
				<div class="tn-cmp-row" role="option" aria-selected={if i == 0 { "true" } else { "false" }}
					on:click={move |app: &mut Tern, _| pick(app, i)}>
					<span ref=ic class="tn-cmp-ic"/>
					<span class="tn-cmp-w mono"><mark>{typed.to_owned()}</mark><span>{rest.to_owned()}</span></span>
					<span class="tn-cmp-d">{row.detail.clone()}</span>
				</div>
			);
			Component::<Tern>::mount(row.icon, ui, n.ic);
			let hover = Rc::clone(&hover);
			ui.on(n.root, EventKind::PointerMove, move |app: &mut Tern, _| hover(app, i));
			nodes.push(n.root);
		}
		if rows.len() > LIMIT {
			ui!(ui, r.list => <div class="tn-cmp-more">{format!("{} more · type to narrow", rows.len() - LIMIT)}</div>);
		}
		// Window px, in the popover's own px: it follows the font size
		// (complete.css).
		let z = ui.zoom_of(r.root);
		let (vw, vh) = (ui.viewport.w, ui.viewport.h);
		// The sheet's px fused into window-px sums (`mul_add`): the raw factor.
		let left = z.local(caret.x.min(WIDTH.mul_add(-z.factor(), vw)).max(8.0));
		let below = caret.y + caret.h + GAP;
		let style = if HEIGHT.mul_add(z.factor(), below) > vh && caret.y > z.window(HEIGHT) {
			InlineStyle::new()
				.with(P::Left, left)
				.with(P::Bottom, z.local(vh - caret.y + GAP))
		} else {
			InlineStyle::new()
				.with(P::Left, left)
				.with(P::Top, z.local(below))
		};
		ui.set_style(r.root, style);
		Self { root: r.root, doc: r.doc, rows: nodes, sel: 0 }
	}

	/// The selected row.
	pub const fn sel(&self) -> usize {
		self.sel
	}

	/// Selects row `i` (`reveal`: scrolls it into view); whether the
	/// selection changed.
	pub fn select(&mut self, ui: &mut Ui<Tern>, i: usize, reveal: bool) -> bool {
		if i >= self.rows.len() || i == self.sel {
			return false;
		}
		ui.set_attr(self.rows[self.sel], "aria-selected", "false");
		ui.set_attr(self.rows[i], "aria-selected", "true");
		self.sel = i;
		if reveal {
			ui.scroll_into_view(self.rows[i], ScrollBlock::Nearest);
		}
		true
	}

	/// The row `by` rows from the selected one: a single step wraps around
	/// the ends, a page step stops at them.
	pub fn step_to(&self, by: isize) -> usize {
		let len = isize::try_from(self.rows.len())
			.unwrap_or(isize::MAX)
			.max(1);
		let at = isize::try_from(self.sel).unwrap_or(0) + by;
		let to = if by.abs() == 1 {
			at.rem_euclid(len)
		} else {
			at.clamp(0, len - 1)
		};
		usize::try_from(to).unwrap_or(0)
	}

	/// Shows `text` in the documentation line under the list (`None` hides
	/// it).
	pub fn set_doc(&self, ui: &mut Ui<Tern>, text: Option<&str>) {
		ui.toggle_class(self.doc, "on", text.is_some());
		ui.set_text(self.doc, text.unwrap_or(""));
	}

	/// Unmounts the list.
	pub fn remove(self, ui: &mut Ui<Tern>) {
		ui.remove(self.root);
	}
}

/// `text` split after its first `n` chars.
fn split_chars(text: &str, n: usize) -> (&str, &str) {
	let at = text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
	text.split_at(at)
}
