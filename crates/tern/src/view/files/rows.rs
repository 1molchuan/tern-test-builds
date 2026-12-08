//! The Files pane's rows: an engine virtual container
//! ([`stencil_kit::rows`]) whose mounted rows are filled with only what
//! differs from what they showed ([`Slot`]), and the path line over the top
//! ([`path`]).
//!
//! DOM of a row (kit `.tree-row`, guides from `--d`):
//!
//! ```text
//! div.tree-row.ft-row[role=treeitem][aria-level][aria-selected][aria-expanded]
//!                     [data-name][data-ext][data-kind][data-open]
//!   svg.ico.tw          chevron (hidden for files)
//!   span.ft-ic > svg.ico  the entry's icon ([`Icon::for_entry`]; + .ln symlink badge); the row's data-*
//!   span.lbl            name (compact chains: span.seg / span.sep; filter hits: mark);
//!                       a file's with an extension is .split: span.stem + span.ext,
//!                       the stem cut short with an ellipsis so the extension shows
//!   span.ft-meta        huge-folder count, "Empty", "No permission", errors
//!   span.ft-here > svg  you-are-here marker (the focused block's directory)
//!   span.ft-st          git letter (files) or dot (folders)
//!   span.ft-dot         open in a block (dirty: strong)
//! ```
//!
//! The `data-*` attributes are the entry's identity for icon themes (plugin
//! sheets, `docs`): `data-name` its lowercased name, `data-ext` the
//! text after its last dot (empty for folders, dotfiles like `.env` and
//! names without one), `data-kind` `dir` or `file`, and a folder's
//! `data-open` `true` or `false` (files have none). A compact chain's row is
//! its last folder's.

use std::collections::{HashMap, HashSet};

use stencil_files::{
	listing::Flags,
	matcher::PathMatcher,
	model::{Flat, Load, NodeIx, Row, Splice, Tree, View},
	proto::listing_error_message,
	status::Status,
};
use stencil_icons::{Entry, Icon, IconHandle};
use stencil_kit::{
	Selection,
	motion::{self, Frame},
};
use stencil_ui::{
	Component, NodeId, Tag, Ui,
	anim::{AnimId, Fill as AnimFill},
	css::{BgSize, Length, Property, Value},
};

use super::Tern;

/// Rows' `aria-posinset` / `aria-setsize`: each shown node's 1-based place
/// among its shown siblings and their count.
///
/// Built per parent on first use (one pass over its kids) and kept until the
/// tree, the view settings or the shown tree (filter results) change, so
/// scrolling a 10 000-entry folder costs one lookup per row.
#[derive(Default)]
pub struct Sets {
	/// What the entries were computed for: tree generation, settings,
	/// filtering.
	key:  Option<(u64, View, bool)>,
	/// Parents whose kids are in `rank`.
	done: HashSet<NodeIx>,
	/// Node → (posinset, setsize).
	rank: HashMap<NodeIx, (u32, u32)>,
}

impl Sets {
	/// Drops everything unless `key` is what the entries were built for.
	fn validate(&mut self, key: (u64, View, bool)) {
		if self.key != Some(key) {
			self.key = Some(key);
			self.done.clear();
			self.rank.clear();
		}
	}

	/// `node`'s place and set size.
	fn of(&mut self, tree: &Tree, view: View, node: NodeIx) -> (u32, u32) {
		if let Some(&r) = self.rank.get(&node) {
			return r;
		}
		let parent = tree.parent(node);
		if parent == NodeIx::NONE || !self.done.insert(parent) {
			return (1, 1);
		}
		let kids = tree.kids(parent);
		let size = kids.iter().filter(|&&k| view.shows(tree, k)).count() as u32;
		let mut at = 0;
		for &k in kids {
			if view.shows(tree, k) {
				at += 1;
				self.rank.insert(k, (at, size));
			}
		}
		self.rank.get(&node).copied().unwrap_or((1, 1))
	}
}

/// Indent per depth level in px (kit `tree.css`: `--d × 14px`).
const INDENT: f32 = 14.0;
/// Folders past this many entries show their count.
const HUGE: usize = 20_000;

/// The rows' stride: [`stencil_kit::TREE_ROW`] at the font size's zoom.
///
/// The engine places, reveals and hit-tests items in window px, while the
/// pane's own row math (pinned stack, scroll offsets over the zoom) runs in
/// the sheet's px.
pub fn stride(app: &Tern) -> f32 {
	stencil_kit::TREE_ROW * super::zoom::factor(app)
}

/// How the rows moved since they were last drawn, played by the next fill.
///
/// A row that was there slides from its old place (a fold opening pushes
/// the rows below it down, closing pulls them up); a new row fades in, the
/// first few staggered. Transform and opacity only, so nothing lays out
/// again while it plays.
pub struct Motion {
	/// The rows' splices, oldest first.
	splices: Vec<Splice>,
}

/// Where a row of the new rows came from ([`Motion::came`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Came {
	/// It was row `n`.
	From(usize),
	/// The `k`-th row a splice inserted.
	New(usize),
}

impl Motion {
	/// A row sliding down (a fold opening above it), ms.
	const DOWN_MS: f64 = 180.0;
	/// A new row's fade, ms.
	const FADE_MS: f64 = 120.0;
	/// Most rows a change may add and remove and still play.
	const MAX_ROWS: usize = 200;
	/// New rows past this many share the last delay.
	const STAGGERED: usize = 12;
	/// Stagger between new rows, ms.
	const STAGGER_MS: f64 = 8.0;
	/// A row sliding up (a fold closing above it), ms.
	const UP_MS: f64 = 160.0;

	/// The motion of `splices`; `None` when nothing moved or too much did.
	pub fn new(splices: Vec<Splice>) -> Option<Self> {
		let rows: usize = splices.iter().map(|s| s.removed + s.inserted).sum();
		(rows > 0 && rows <= Self::MAX_ROWS).then_some(Self { splices })
	}

	/// Where row `row` came from, undoing the splices newest first.
	fn came(&self, mut row: usize) -> Came {
		for s in self.splices.iter().rev() {
			if row < s.at {
				continue;
			}
			if row < s.at + s.inserted {
				return Came::New(row - s.at);
			}
			row = row - s.inserted + s.removed;
		}
		Came::From(row)
	}

	/// Starts row `row`'s motion on its element `node`; `None` when it
	/// stayed in place.
	fn start(&self, ui: &mut Ui<Tern>, node: NodeId, row: usize) -> Option<AnimId> {
		match self.came(row) {
			Came::New(k) => {
				let keys = motion::frames([
					Frame::new().set(Property::Opacity, "0"),
					Frame::new().set(Property::Opacity, "1"),
				]);
				let mut timing = motion::timing(Self::FADE_MS, motion::OUT, AnimFill::Backwards);
				timing.delay = k.min(Self::STAGGERED) as f64 * Self::STAGGER_MS;
				Some(ui.animate(node, keys, timing))
			},
			Came::From(old) if old != row => {
				let dy = (old as f64 - row as f64) * f64::from(stencil_kit::TREE_ROW);
				let ms = if dy < 0.0 { Self::DOWN_MS } else { Self::UP_MS };
				let keys = motion::frames([
					Frame::new().set(Property::Transform, motion::translate(0.0, dy)),
					Frame::new().set(Property::Transform, motion::translate(0.0, 0.0)),
				]);
				Some(ui.animate(node, keys, motion::timing(ms, motion::OUT, AnimFill::None)))
			},
			Came::From(_) => None,
		}
	}
}

/// Row state bits.
struct Bit;

impl Bit {
	const CUR: u32 = 1 << 13;
	const CURSOR: u32 = 1 << 1;
	const CUT: u32 = 1 << 8;
	const DENIED: u32 = 1 << 15;
	const DIM: u32 = 1 << 16;
	const DIR: u32 = 1 << 2;
	const DIRTY: u32 = 1 << 12;
	const FAILED: u32 = 1 << 6;
	const HERE: u32 = 1 << 9;
	const HERE_IN: u32 = 1 << 10;
	const IGNORED: u32 = 1 << 4;
	const LINK: u32 = 1 << 7;
	const LOADING: u32 = 1 << 5;
	const MATCH: u32 = 1 << 14;
	const ON: u32 = 1;
	/// Selected, as the row below is.
	const ON_DOWN: u32 = 1 << 18;
	/// Selected, as the row above is: the selection runs on as one plate.
	const ON_UP: u32 = 1 << 17;
	const OPEN: u32 = 1 << 3;
	const OPEN_FILE: u32 = 1 << 11;
}

/// Classes toggled per bit.
const CLASSES: [(u32, &str); 18] = [
	(Bit::ON, "on"),
	(Bit::CURSOR, "cursor"),
	(Bit::DIR, "dir"),
	(Bit::OPEN, "open"),
	(Bit::IGNORED, "ign"),
	(Bit::LOADING, "loading"),
	(Bit::FAILED, "failed"),
	(Bit::LINK, "link"),
	(Bit::CUT, "cut"),
	(Bit::HERE, "here"),
	(Bit::HERE_IN, "here-in"),
	(Bit::OPEN_FILE, "opened"),
	(Bit::DIRTY, "dirty"),
	(Bit::CUR, "cur"),
	(Bit::MATCH, "hit"),
	(Bit::DENIED, "denied"),
	(Bit::ON_UP, "on-up"),
	(Bit::ON_DOWN, "on-down"),
];

/// What a slot shows now, compared before writing.
pub struct Slot {
	/// The chevron (the row's first item: it carries the indent).
	tw:         NodeId,
	/// The label.
	lbl:        NodeId,
	/// The label's text node (plain labels; the stem's in a split one).
	text:       Option<NodeId>,
	/// A split plain label's extension text node ([`ext_at`]).
	ext:        Option<NodeId>,
	/// Meta text.
	meta:       NodeId,
	/// Git letter or dot.
	st:         NodeId,
	/// The icon's `span.ft-ic`.
	ic:         NodeId,
	/// The lowercased name in `data-name`.
	name_lc:    String,
	/// Whether `data-kind` says `dir` (`None`: not set yet).
	is_dir:     Option<bool>,
	/// The entry and compact chain shown.
	entry:      Option<Row>,
	/// The tree generation it was filled at.
	generation: u64,
	/// The catalog and locale revision of the text it shows.
	locale:     u64,
	/// The icon shown.
	icon:       Option<Icon>,
	/// Its `<svg>` (mounted with the slot, so a first fill lays out no new
	/// box), repainted when the icon changes.
	svg:        IconHandle,
	/// The label's text (or a signature of a rich label).
	label:      String,
	/// State bits.
	bits:       u32,
	/// Depth.
	depth:      u16,
	/// Git glyph and tone.
	status:     Status,
	/// Meta text.
	meta_s:     String,
	/// The row index (aria / tabindex).
	row:        usize,
	/// Accessible name.
	aria:       String,
	/// Its [`Motion`] playing, canceled when the slot takes another row.
	motion:     Option<AnimId>,
}

/// What rows are filled from, borrowed from the session per sync.
pub struct Fill<'a> {
	/// The tree shown.
	tree:    &'a Tree,
	/// Its rows.
	flat:    &'a Flat,
	/// The selection.
	sel:     &'a Selection<NodeIx>,
	/// The you-are-here folder.
	here:    Option<NodeIx>,
	/// Rows whose collapsed folder holds the marker.
	here_in: HashSet<NodeIx>,
	/// Files open in the active tab's blocks, dirty or not.
	opened:  HashMap<NodeIx, bool>,
	/// The active editor's file.
	cur:     Option<NodeIx>,
	/// Cut paths' nodes.
	cut:     HashSet<NodeIx>,
	/// Filtering: matched nodes and the query's matcher.
	filter:  Option<(&'a HashSet<NodeIx>, PathMatcher)>,
	/// Scratch.
	scratch: Vec<u8>,
	/// Scratch positions.
	hits:    Vec<u32>,
	/// Scratch label.
	text:    String,
	/// Scratch runs of a hit label: byte range, marked.
	runs:    Vec<(usize, usize, bool)>,
	/// The view settings.
	view:    View,
	/// The catalog and locale revision for this fill.
	locale:  u64,
	/// Places among siblings.
	sets:    &'a mut Sets,
	/// How the rows moved, played by this sync's fills.
	motion:  Option<Motion>,
}

impl Fill<'_> {
	/// Builds a new row's children in `node` (a `div.tree-row`) once.
	pub fn create(ui: &mut Ui<Tern>, node: NodeId) -> Slot {
		ui.add_class(node, "ft-row");
		ui.set_attr(node, "role", "treeitem");
		ui.set_attr(node, "tabindex", "-1");
		let chev = Component::<Tern>::mount(Icon::Chev, ui, node).root;
		ui.add_class(chev, "tw");
		ui.set_attr(chev, "aria-hidden", "true");
		let span = |ui: &mut Ui<Tern>, class: &str| {
			let s = ui.create(Tag::Span);
			ui.add_class(s, class);
			ui.append(node, s);
			s
		};
		let ic = span(ui, "ft-ic");
		ui.set_attr(ic, "aria-hidden", "true");
		let svg = Component::<Tern>::mount(Icon::File, ui, ic);
		let lbl = span(ui, "lbl");
		let meta = span(ui, "ft-meta");
		let here = span(ui, "ft-here");
		ui.set_attr(here, "aria-hidden", "true");
		ui.set_attr(
			here,
			"title",
			stencil_i18n::tr!("files_carly.files_rows.the_focused_block_s_directory"),
		);
		Component::<Tern>::mount(Icon::Terminal, ui, here);
		let st = span(ui, "ft-st");
		ui.set_attr(st, "aria-hidden", "true");
		let dot = span(ui, "ft-dot");
		ui.set_attr(dot, "aria-hidden", "true");
		Slot {
			tw: chev,
			lbl,
			text: None,
			ext: None,
			meta,
			st,
			ic,
			name_lc: String::new(),
			is_dir: None,
			entry: None,
			generation: u64::MAX,
			locale: u64::MAX,
			icon: None,
			svg,
			label: String::new(),
			bits: u32::MAX,
			depth: u16::MAX,
			status: Status::Clean,
			meta_s: String::new(),
			row: usize::MAX,
			aria: String::new(),
			motion: None,
		}
	}

	/// Shows `row` in `node`; writes only what differs from `slot`.
	fn fill(&mut self, ui: &mut Ui<Tern>, node: NodeId, slot: &mut Slot, row: usize) {
		let Some(r) = self.flat.get(row) else { return };
		// A motion belongs to the row it started for: a row element showing
		// another row, or a row starting a new one, drops it.
		if (slot.row != row || self.motion.is_some())
			&& let Some(id) = slot.motion.take()
		{
			ui.anim_cancel(id);
		}
		if let Some(motion) = &self.motion {
			slot.motion = motion.start(ui, node, row);
		}
		self.refresh(ui, node, slot, r, row);
	}

	/// Repaints only when the entry or its row state changed.
	fn refresh(&mut self, ui: &mut Ui<Tern>, node: NodeId, slot: &mut Slot, r: Row, row: usize) {
		let bits = self.bits(r, row);
		if slot.entry != Some(r)
			|| slot.generation != self.tree.generation()
			|| slot.row != row
			|| slot.bits != bits
			|| slot.locale != self.locale
		{
			self.paint(ui, node, slot, r, row, bits);
		}
	}

	/// The visible and accessible state of `r` independent of the slot showing
	/// it.
	fn bits(&self, r: Row, row: usize) -> u32 {
		let tree = self.tree;
		let tail = r.tail;
		let kind = tree.kind(tail);
		let dir = kind.is_dir();
		let flags = tree.flags(r.node);
		let mut bits = 0;
		let mut set = |b: u32, on: bool| {
			if on {
				bits |= b;
			}
		};
		let on = self.sel.contains(&tail);
		let on_at = |at: Option<usize>| {
			at.and_then(|at| self.flat.get(at))
				.is_some_and(|n| self.sel.contains(&n.tail))
		};
		set(Bit::ON, on);
		set(Bit::ON_UP, on && on_at(row.checked_sub(1)));
		set(Bit::ON_DOWN, on && on_at(row.checked_add(1)));
		set(Bit::CURSOR, self.sel.cursor() == Some(&tail));
		set(Bit::DIR, dir);
		set(Bit::OPEN, dir && tree.is_open(tail));
		set(Bit::IGNORED, flags.has(Flags::IGNORED));
		set(Bit::LOADING, dir && tree.load(tail) == Load::Loading);
		set(Bit::FAILED, dir && tree.load(tail) == Load::Failed);
		set(Bit::LINK, kind.is_link());
		set(Bit::CUT, self.cut.contains(&tail) || tree.is_cut(tail));
		set(Bit::HERE, self.here == Some(tail));
		set(Bit::HERE_IN, self.here_in.contains(&tail));
		let opened = self.opened.get(&tail).copied();
		set(Bit::OPEN_FILE, opened.is_some());
		set(Bit::DIRTY, opened == Some(true));
		set(Bit::CUR, self.cur == Some(tail));
		if let Some((matched, _)) = &self.filter {
			let matched = matched.contains(&tail);
			set(Bit::MATCH, matched);
			set(Bit::DIM, !matched);
		}
		// Styling follows the wire value, not the localized row text.
		set(Bit::DENIED, dir && tree.error(tail) == Some("No permission"));
		bits
	}

	/// Writes row `r` (index `row`) into the slot, only what changed.
	fn paint(
		&mut self,
		ui: &mut Ui<Tern>,
		node: NodeId,
		slot: &mut Slot,
		r: Row,
		row: usize,
		bits: u32,
	) {
		let tree = self.tree;
		let tail = r.tail;
		let dir = bits & Bit::DIR != 0;
		let status = if dir {
			tree.aggregate(tail)
		} else {
			tree.status(tail)
		};
		// A row element taking another entry (a fold above it moved the rows
		// through the pool) shows that entry's chevron at once: only a folder
		// folding in place turns it (`.swap`, files.css).
		let swapped = slot.entry.is_none_or(|old| old.node != r.node);
		let fresh = swapped || slot.generation != tree.generation() || slot.row != row;

		if slot.depth != r.depth {
			slot.depth = r.depth;
			// The indent and guides kit's `.tree-row` derives from `--d`, set
			// directly: a custom property is inherited (changing it restyles
			// every element of the row), and an indent as the row's padding
			// would resize its content box (laying out every item again). As
			// the chevron's margin it moves the items and narrows the label.
			let indent = f32::from(r.depth) * INDENT;
			ui.style(slot.tw).set(Property::MarginLeft, indent);
			ui.style(node).set(
				Property::BackgroundSize,
				Value::Sizes(
					[BgSize::Explicit(Some(Length::Px(indent)), Some(Length::Percent(100.0)))].into(),
				),
			);
			ui.set_attr(node, "aria-level", u32::from(r.depth) + 1);
		}
		if fresh {
			let (pos, size) = self.sets.of(tree, self.view, r.node);
			ui.set_attr(node, "aria-posinset", pos);
			ui.set_attr(node, "aria-setsize", size);
			self.ident(ui, node, slot, tail, dir);
		}
		if slot.row != row {
			slot.row = row;
		}
		if fresh || slot.bits != bits {
			let changed = slot.bits ^ bits;
			for (bit, class) in CLASSES {
				if changed & bit != 0 || slot.bits == u32::MAX {
					ui.toggle_class(node, class, bits & bit != 0);
				}
			}
			if changed & Bit::DIM != 0 || slot.bits == u32::MAX {
				ui.toggle_class(node, "dim", bits & Bit::DIM != 0);
			}
			ui.toggle_class(node, "swap", swapped);
			ui.toggle_class(node, "shut", dir && bits & Bit::OPEN == 0);
			ui.toggle_class(node, "leaf", !dir);
			ui.set_attr(node, "aria-selected", if bits & Bit::ON != 0 { "true" } else { "false" });
			ui.set_attr(node, "tabindex", if bits & Bit::CURSOR != 0 { "0" } else { "-1" });
			if dir {
				let open = if bits & Bit::OPEN != 0 {
					"true"
				} else {
					"false"
				};
				ui.set_attr(node, "aria-expanded", open);
				ui.set_attr(node, "data-open", open);
				ui.set_attr(slot.ic, "data-open", open);
			} else {
				ui.remove_attr(node, "aria-expanded");
				ui.remove_attr(node, "data-open");
				ui.remove_attr(slot.ic, "data-open");
			}
		}
		// Icon: by the name `ident` lowercased, swapped only when it changes.
		let entry = if dir {
			Entry::Folder { open: bits & Bit::OPEN != 0 }
		} else {
			Entry::File { exec: tree.flags(tail).has(Flags::EXEC) }
		};
		let icon = Icon::for_entry(&slot.name_lc, entry);
		if slot.icon != Some(icon) {
			slot.icon = Some(icon);
			slot.svg.show(ui, icon);
		}
		// Label.
		if fresh || bits & Bit::MATCH != slot.bits & Bit::MATCH {
			self.label(ui, slot, r);
		}
		// Meta: huge counts, empty, errors.
		self.text.clear();
		if dir && tree.load(tail) == Load::Loaded && bits & Bit::OPEN != 0 {
			let shown = tree.kids(tail).len();
			if shown == 0 {
				self
					.text
					.push_str(&stencil_i18n::tr!("files_carly.files_rows.empty"));
			} else if shown > HUGE {
				self.text.push_str(&group(shown));
			}
		} else if let Some(err) = tree.error(tail) {
			self.text.push_str(&listing_error_message(err));
		}
		if slot.meta_s != self.text {
			slot.meta_s.clone_from(&self.text);
			ui.set_text(slot.meta, &self.text);
		}
		// Folders draw a CSS dot; files show the status glyph.
		if slot.status != status || (slot.bits ^ bits) & Bit::DIR != 0 {
			ui.set_text(slot.st, if dir { "" } else { status.glyph() });
		}
		if slot.status != status {
			slot.status = status;
			for (s, class) in [
				(Status::Untracked, "s-new"),
				(Status::Staged, "s-stg"),
				(Status::Modified, "s-mod"),
				(Status::Conflicted, "s-bad"),
			] {
				ui.toggle_class(node, class, status == s);
			}
		}
		// Accessible name: "files.rs, modified" / "node_modules, folder,
		// ignored"; a compact row names its chain ("crates/tern, folder").
		self.text.clear();
		if r.span > 0 {
			// The last `span + 1` segments of the tail's path.
			tree.rel_path(tail, &mut self.scratch);
			let path = &self.scratch[..];
			let start = path
				.iter()
				.enumerate()
				.rev()
				.filter(|&(_, &c)| c == b'/')
				.nth(usize::from(r.span))
				.map_or_default(|(i, _)| i + 1);
			self.text.push_str(&String::from_utf8_lossy(&path[start..]));
		} else {
			self.text.push_str(&tree.name_str(tail));
		}
		if dir {
			self.text.push_str(", folder");
		}
		if status != Status::Clean {
			self.text.push_str(", ");
			self.text.push_str(&status.localized_word());
		}
		if bits & Bit::IGNORED != 0 {
			self.text.push_str(", ignored");
		}
		if slot.aria != self.text {
			slot.aria.clone_from(&self.text);
			ui.set_attr(node, "aria-label", self.text.clone());
		}
		slot.entry = Some(r);
		slot.generation = tree.generation();
		slot.locale = self.locale;
		slot.bits = bits;
	}

	/// The entry's identity on the row and its icon (module docs):
	/// `data-name`, `data-ext` and `data-kind`, written when they change.
	fn ident(&mut self, ui: &mut Ui<Tern>, node: NodeId, slot: &mut Slot, tail: NodeIx, dir: bool) {
		self.text.clear();
		self.text.extend(
			self
				.tree
				.name_str(tail)
				.chars()
				.flat_map(char::to_lowercase),
		);
		if slot.is_dir == Some(dir) && slot.name_lc == self.text {
			return;
		}
		slot.name_lc.clone_from(&self.text);
		slot.is_dir = Some(dir);
		let ext = if dir {
			""
		} else {
			ext_at(&slot.name_lc).map_or_default(|at| &slot.name_lc[at + 1..])
		};
		for n in [node, slot.ic] {
			ui.set_attr(n, "data-name", slot.name_lc.clone());
			ui.set_attr(n, "data-ext", ext.to_owned());
			ui.set_attr(n, "data-kind", if dir { "dir" } else { "file" });
		}
	}

	/// The label: a text node (a file's stem and extension: [`ext_at`]); a
	/// compact chain's segments; filter hits.
	fn label(&mut self, ui: &mut Ui<Tern>, slot: &mut Slot, r: Row) {
		let tree = self.tree;
		let rich = r.span > 0
			|| self
				.filter
				.as_ref()
				.is_some_and(|(m, _)| m.contains(&r.tail));
		let file = !tree.kind(r.tail).is_dir();
		if !rich {
			let name = tree.name_str(r.node);
			let cut = file.then(|| ext_at(&name)).flatten();
			let (stem, ext) = cut.map_or((&*name, None), |at| (&name[..at], Some(&name[at..])));
			if slot.text.is_none() || slot.label != name || slot.ext.is_some() != ext.is_some() {
				match (slot.text, slot.ext, ext) {
					(Some(t), None, None) => ui.set_text(t, stem),
					(Some(t), Some(e), Some(x)) => {
						ui.set_text(t, stem);
						ui.set_text(e, x);
					},
					_ => {
						ui.clear_children(slot.lbl);
						ui.toggle_class(slot.lbl, "split", ext.is_some());
						if let Some(x) = ext {
							let [s, e] = split_hosts(ui, slot.lbl);
							slot.text = Some(ui.append_text(s, stem));
							slot.ext = Some(ui.append_text(e, x));
						} else {
							slot.text = Some(ui.append_text(slot.lbl, stem));
							slot.ext = None;
						}
					},
				}
				slot.label.clear();
				slot.label.push_str(&name);
			}
			return;
		}
		// A hit label showing hits already keeps its text runs and marks
		// when the new one has the same shape (typing on: new names and
		// positions, the same runs): rebuilding restyled each mark and the
		// label with it. `\u{2}` marks a hit label, `\u{3}` a split one.
		let hits_shown = slot.text.is_none() && slot.label == "\u{2}";
		let split_shown = slot.text.is_none() && slot.label == "\u{3}";
		slot.text = None;
		slot.ext = None;
		slot.label.clear();
		if r.span > 0 {
			ui.clear_children(slot.lbl);
			ui.remove_class(slot.lbl, "split");
			// Compact chain: head / … / tail, each segment its own target.
			let mut chain = Vec::with_capacity(usize::from(r.span) + 1);
			let mut at = r.tail;
			loop {
				chain.push(at);
				if at == r.node || at == NodeIx::NONE {
					break;
				}
				at = tree.parent(at);
			}
			chain.reverse();
			for (k, seg) in chain.iter().enumerate() {
				if k > 0 {
					let sep = ui.create(Tag::Span);
					ui.add_class(sep, "sep");
					ui.append_text(sep, "/");
					ui.append(slot.lbl, sep);
				}
				let s = ui.create(Tag::Span);
				ui.add_class(s, "seg");
				ui.set_attr(s, "data-seg", k.to_string());
				ui.append_text(s, &tree.name_str(*seg));
				ui.append(slot.lbl, s);
			}
			slot.label.push('\u{1}');
			return;
		}
		// Filter hits: the path's positions that fall in the name.
		let name = tree.name_str(r.tail).into_owned();
		tree.rel_path(r.tail, &mut self.scratch);
		let start = self.scratch.len() - tree.name(r.tail).len();
		self.hits.clear();
		if let Some((_, m)) = self.filter.as_mut() {
			m.positions(&self.scratch, &mut self.hits);
		}
		let mut at = 0;
		let bytes = name.as_bytes();
		let marks: Vec<usize> = self
			.hits
			.iter()
			.filter_map(|&p| (p as usize).checked_sub(start))
			.filter(|&p| p < bytes.len() && name.is_char_boundary(p))
			.collect();
		// The runs: plain text, then marked, in order.
		let runs = &mut self.runs;
		runs.clear();
		let mut k = 0;
		while k < marks.len() {
			let s = marks[k];
			let mut e = s + utf8_len(bytes[s]);
			while k + 1 < marks.len() && marks[k + 1] == e {
				k += 1;
				e += utf8_len(bytes[e]);
			}
			if s > at {
				runs.push((at, s, false));
			}
			runs.push((s, e, true));
			at = e;
			k += 1;
		}
		if at < name.len() {
			runs.push((at, name.len(), false));
		}
		// A file's runs part at its extension: the stem's go in `.stem`, the
		// rest in `.ext`.
		let cut = file.then(|| ext_at(&name)).flatten();
		if let Some(c) = cut {
			let mut i = 0;
			while i < runs.len() {
				let (s, e, mark) = runs[i];
				if s < c && c < e {
					runs[i] = (s, c, mark);
					runs.insert(i + 1, (c, e, mark));
					i += 1;
				}
				i += 1;
			}
		}
		let stem_runs = cut.map_or(runs.len(), |c| runs.iter().take_while(|r| r.0 < c).count());
		slot
			.label
			.push(if cut.is_some() { '\u{3}' } else { '\u{2}' });
		// At most two hosts (`span.stem`, `span.ext`) and parts: fixed arrays
		// trimmed to `n`, no allocation per fill.
		let n = if cut.is_some() { 2 } else { 1 };
		let parts: [&[(usize, usize, bool)]; 2] = if cut.is_some() {
			[&runs[..stem_runs], &runs[stem_runs..]]
		} else {
			[&runs[..], &[]]
		};
		let parts = &parts[..n];
		let mut shown = [slot.lbl; 2];
		let shown_n = if cut.is_some() && split_shown {
			let kids = ui.children(slot.lbl);
			for (d, &k) in shown.iter_mut().zip(kids) {
				*d = k;
			}
			kids.len()
		} else {
			1
		};
		let hosts = &shown[..shown_n.min(2)];
		let same = (if cut.is_some() {
			split_shown
		} else {
			hits_shown
		}) && shown_n == parts.len()
			&& hosts.iter().zip(parts).all(|(&host, part)| {
				let kids = ui.children(host);
				kids.len() == part.len()
					&& kids.iter().zip(part.iter()).all(|(&c, &(_, _, mark))| {
						if mark {
							ui.node(c).tag() == Some(Tag::Mark)
						} else {
							ui.node(c).is_text()
						}
					})
			});
		if same {
			for (&host, part) in hosts.iter().zip(parts) {
				for (i, &(s, e, _)) in part.iter().enumerate() {
					let c = ui.children(host)[i];
					ui.set_text(c, &name[s..e]);
				}
			}
			return;
		}
		ui.clear_children(slot.lbl);
		ui.toggle_class(slot.lbl, "split", cut.is_some());
		let hosts = if cut.is_some() {
			split_hosts(ui, slot.lbl)
		} else {
			[slot.lbl; 2]
		};
		for (&host, part) in hosts.iter().zip(parts) {
			for &(s, e, mark) in *part {
				if mark {
					let mark = ui.create(Tag::Mark);
					ui.append_text(mark, &name[s..e]);
					ui.append(host, mark);
				} else {
					ui.append_text(host, &name[s..e]);
				}
			}
		}
	}
}

/// Where file name `name`'s extension starts (its last `.`), which a label
/// keeps in sight when the name is cut short: none without one, for a
/// dotfile's leading dot, or a trailing dot.
fn ext_at(name: &str) -> Option<usize> {
	let at = name.rfind('.')?;
	(at > 0 && at + 1 < name.len()).then_some(at)
}

/// Mounts a split label's `span.stem` and `span.ext` into (empty) `lbl`.
fn split_hosts(ui: &mut Ui<Tern>, lbl: NodeId) -> [NodeId; 2] {
	["stem", "ext"].map(|class| {
		let s = ui.create(Tag::Span);
		ui.add_class(s, class);
		ui.append(lbl, s);
		s
	})
}

/// A UTF-8 lead byte's sequence length.
const fn utf8_len(b: u8) -> usize {
	match b {
		0xf0.. => 4,
		0xe0.. => 3,
		0xc0.. => 2,
		_ => 1,
	}
}

/// `42318` as `42,318`.
fn group(n: usize) -> String {
	let s = n.to_string();
	let mut out = String::with_capacity(s.len() + s.len() / 3);
	for (i, c) in s.chars().enumerate() {
		if i > 0 && (s.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// What [`run`] fills.
#[derive(Clone, Copy)]
enum Step {
	/// Fills the mounted rows again when `all` or `layout` (the row count
	/// first), then the path line.
	Sync { all: bool, layout: bool },
	/// Fills the row element the engine just mounted for a row.
	Mount(NodeId, usize),
}

/// Fills the mounted rows again (when `all`, or `layout` changed the row
/// count) and the path line.
pub fn fill(app: &mut Tern, all: bool, layout: bool) {
	let _span = tracing::trace_span!("file_rows_fill", all, layout).entered();
	run(app, Step::Sync { all, layout });
	// The hover tooltip (and accessible description) names the entry its
	// row shows now: an unchanged entry keeps it (so a refill during the
	// rest does not cancel it); a row unmounted drops it.
	if let Some(titled) = app.tree.titled {
		if let Some(i) = app
			.tree
			.items
			.and_then(|items| app.ui.item_index(items, titled))
		{
			super::input::set_title(app, titled, i);
		} else {
			app.tree.titled = None;
			app.ui.remove_attr(titled, "title");
		}
	}
}

/// Builds a row element for the engine to mount, showing `row`.
pub fn mount(app: &mut Tern, row: usize) -> NodeId {
	let node = stencil_kit::rows::row(&mut app.ui, "tree-row");
	let slot = Fill::create(&mut app.ui, node);
	app.tree.slots.insert(node, slot);
	run(app, Step::Mount(node, row));
	node
}

/// Releases a row element the engine unmounted.
pub fn unmount(app: &mut Tern, node: NodeId) {
	if let Some(id) = app.tree.slots.remove(&node).and_then(|s| s.motion) {
		app.ui.anim_cancel(id);
	}
	if app.tree.titled == Some(node) {
		app.tree.titled = None;
	}
	app.ui.remove(node);
}

/// Borrows what rows are filled from and runs `step`.
fn run(app: &mut Tern, step: Step) {
	let here = super::here(app);
	let focused = super::has_focus(app);
	let nav = app.tree.root;
	app.ui.toggle_class(nav, "focus", focused);
	let zoom = super::zoom::factor(app);
	let stride = stride(app);
	let Tern { ui, session, tree: view, .. } = app;
	let Some(root) = session.files.root() else {
		if let Some(items) = view.items {
			ui.set_uniform_items(items, 0, stride);
		}
		return;
	};
	let (tree, flat, sel) = root.shown();
	let filtering = root.filtering();
	// Where the marker hides: the nearest shown ancestor of a collapsed
	// folder holding it.
	let mut here_in = HashSet::new();
	if let Some(h) = here.filter(|_| !filtering) {
		let mut at = tree.parent(h);
		let mut hidden = false;
		let mut probe = h;
		while at != NodeIx::NONE && at != tree.root() {
			if !tree.is_open(at) {
				hidden = true;
				probe = at;
			}
			at = tree.parent(at);
		}
		if hidden {
			here_in.insert(probe);
		}
	}
	// Open files in the active tab's blocks.
	let mut opened = HashMap::new();
	let mut cur = None;
	if let Some(tab) = session.tab() {
		let active = session.active_file_block();
		for id in tab.visible() {
			let Some(block) = session.pane(id).and_then(|p| p.file()) else {
				continue;
			};
			if block.file.host != root.key.host {
				continue;
			}
			let Some(rel) = stencil_files::proto::rel_of(&root.key.path, &block.file.path) else {
				continue;
			};
			if let Some(n) = tree.resolve(&rel) {
				opened.insert(n, block.dirty);
				if active == Some(id) {
					cur = Some(n);
				}
			}
		}
	}
	let cut = session
		.files
		.cut
		.as_ref()
		.filter(|(h, _)| *h == root.key.host)
		.map_or_default(|(_, paths)| {
			paths
				.iter()
				.filter_map(|p| stencil_files::proto::rel_of(&root.key.path, p))
				.filter_map(|rel| tree.resolve(&rel))
				.collect()
		});
	let filter = root
		.filter
		.as_ref()
		.filter(|f| f.answered)
		.map(|f| (&f.matched, PathMatcher::new(&f.query)));
	let settings = crate::filetree::view_of(&session.settings.file_tree);
	view.sets.validate((tree.generation(), settings, filtering));
	let mut fill = Fill {
		tree,
		flat,
		sel,
		here: here.filter(|_| !filtering),
		here_in,
		opened,
		cur,
		cut,
		filter,
		scratch: Vec::new(),
		hits: Vec::new(),
		text: String::new(),
		runs: Vec::new(),
		locale: stencil_i18n::revision(),
		view: settings,
		sets: &mut view.sets,
		motion: if matches!(step, Step::Sync { .. }) {
			view.motion.take()
		} else {
			None
		},
	};
	let Some(items) = view.items else {
		return;
	};
	match step {
		Step::Mount(node, row) => {
			if let Some(slot) = view.slots.get_mut(&node) {
				fill.fill(ui, node, slot, row);
			}
		},
		Step::Sync { all, layout } => {
			ui.pin_item(
				items,
				sel.cursor()
					.and_then(|&key| flat.find(tree, key))
					.filter(|_| focused),
			);
			if layout {
				ui.set_uniform_items(items, flat.len(), stride);
			}
			if all || layout {
				for (&node, slot) in &mut view.slots {
					if let Some(row) = ui.item_index(items, node) {
						fill.fill(ui, node, slot, row);
					}
				}
			}
			let scroll = ui.node(view.body).scroll[1] / zoom;
			let was = std::mem::replace(&mut view.top, scroll);
			let line = Line { body: view.body, node: view.path, zoom };
			path(ui, line, &mut view.segs, &fill, (was, scroll), all || layout);
		},
	}
}

/// After a scroll: the path line follows.
pub fn scrolled(app: &mut Tern) {
	fill(app, false, false);
}

/// The path line over the body's top: the folders the scrolled rows sit
/// in ([`folders`]), outermost first, one `span.ft-crumb` each (a `›`
/// separator but for the first, and a `span.ft-seg` naming the folder, a
/// compact chain's folders as its row names them). A press on a name folds
/// that folder and brings its row back below the line ([`super::input`]);
/// a drop on one lands in that folder ([`super::drag`]); the cursor's
/// folder reads as selected.
///
/// The folders both lines share stay put; the rest roll as the rows do:
/// scrolling down (or a deeper line when nothing scrolled), the old ones
/// leave upward and the new ones arrive from below, and the other way
/// scrolling up (`.rise`, `.sink`, `.rise-out`, `.sink-out`: files.css).
/// One leaving lies out of the flow where it stood until it is gone
/// ([`CRUMB_OUT_MS`]), so what arrives takes its place at once. A refill
/// (`refill`) renames the kept ones in place; a scroll within a folder
/// touches nothing but classes.
///
/// The body fades out at its top once scrolled (`.scrolled`) and under the
/// line while it shows (`.pathed`, files.css); the line lies over the rows
/// there, so they take no clicks.
fn path(
	ui: &mut Ui<Tern>,
	Line { body, node: line, zoom }: Line,
	segs: &mut Vec<Seg>,
	fill: &Fill<'_>,
	(was, scroll): (f32, f32),
	refill: bool,
) {
	let (tree, flat) = (fill.tree, fill.flat);
	let rows = folders(flat, scroll, stencil_kit::TREE_ROW);
	ui.toggle_class(body, "scrolled", scroll >= 0.5);
	ui.toggle_class(body, "pathed", !rows.is_empty());
	let kept = segs
		.iter()
		.zip(&rows)
		.take_while(|(s, row)| flat.get(**row).is_some_and(|r| r.tail == s.tail))
		.count();
	for (s, &row) in segs.iter_mut().zip(&rows).take(kept) {
		if s.row != row {
			s.row = row;
			ui.set_attr(s.name, "data-row", row.to_string());
		}
		if refill && let Some(r) = flat.get(row) {
			ui.set_text(s.name, &chain_name(tree, r));
		}
	}
	if kept < segs.len() || kept < rows.len() {
		let down = if (scroll - was).abs() >= 0.5 {
			scroll > was
		} else {
			rows.len() > segs.len()
		};
		let at = ui.rect(line);
		for s in segs.drain(kept..) {
			let r = ui.rect(s.node);
			ui.remove_class(s.node, "last");
			ui.remove_class(s.node, "rise");
			ui.remove_class(s.node, "sink");
			ui.style(s.node).set(Property::Left, (r.x - at.x) / zoom);
			ui.style(s.node).set(Property::Width, r.w / zoom);
			ui.add_class(s.node, if down { "rise-out" } else { "sink-out" });
			let node = s.node;
			ui.after(CRUMB_OUT_MS, move |app: &mut Tern| {
				if app.ui.contains(node) {
					app.ui.remove(node);
				}
				if app.ui.contains(line) && app.ui.children(line).is_empty() {
					app.ui.remove_class(line, "on");
				}
			});
		}
		for (k, &row) in rows.iter().enumerate().skip(kept) {
			let Some(r) = flat.get(row) else {
				continue;
			};
			let node = ui.create(Tag::Span);
			ui.add_class(node, "ft-crumb");
			ui.add_class(node, if down { "rise" } else { "sink" });
			if k > 0 {
				let sep = ui.create(Tag::Span);
				ui.add_class(sep, "ft-sep");
				ui.append_text(sep, "›");
				ui.append(node, sep);
			}
			let name = ui.create(Tag::Span);
			ui.add_class(name, "ft-seg");
			ui.set_attr(name, "data-row", row.to_string());
			ui.append_text(name, &chain_name(tree, r));
			ui.append(node, name);
			ui.append(line, node);
			segs.push(Seg { row, tail: r.tail, node, name });
		}
		let last = segs.len().checked_sub(1);
		for (k, s) in segs.iter().enumerate() {
			ui.toggle_class(s.node, "last", Some(k) == last);
		}
		if !segs.is_empty() {
			ui.add_class(line, "on");
		}
	}
	// The cursor on a folder the line names: that folder reads as selected.
	let cursor = fill.sel.cursor().and_then(|&key| flat.find(tree, key));
	for s in &*segs {
		ui.toggle_class(s.name, "on", cursor == Some(s.row));
	}
}

/// The path line's elements ([`path`]).
struct Line {
	/// The body (`div.ft-body`) it lies over.
	body: NodeId,
	/// `div.ft-path`.
	node: NodeId,
	/// The pane's zoom: its lengths are the sheet's px times it.
	zoom: f32,
}

/// How long a folder takes to leave the path line (ms; files.css
/// `.ft-crumb.rise-out`, `.sink-out`).
const CRUMB_OUT_MS: f64 = 140.0;

/// What folder row `r` reads as: its name, a compact chain's folders
/// joined as its row shows them.
fn chain_name(tree: &Tree, r: Row) -> String {
	let mut names = Vec::with_capacity(usize::from(r.span) + 1);
	let mut at = r.tail;
	loop {
		names.push(tree.name_str(at));
		if at == r.node || at == NodeIx::NONE {
			break;
		}
		at = tree.parent(at);
	}
	names.reverse();
	names.join(" / ")
}

/// A folder the path line names ([`path`]).
pub struct Seg {
	/// Its row.
	row:  usize,
	/// Its entry (a compact chain's last folder).
	tail: NodeIx,
	/// Its `span.ft-crumb`.
	node: NodeId,
	/// Its name, `span.ft-seg`.
	name: NodeId,
}

/// The rows of the folders the path line names, outermost first.
///
/// At scroll offset `scroll` (the sheet's px, rows `row_h` tall;
/// [`super::zoom`]): those enclosing the row under the line's lower edge;
/// none before the body scrolls.
pub fn folders(flat: &Flat, scroll: f32, row_h: f32) -> Vec<usize> {
	if scroll < 0.5 || flat.is_empty() {
		return Vec::new();
	}
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a row index")]
	let under = (((scroll + row_h) / row_h) as usize).min(flat.len() - 1);
	let mut rows = ancestors(flat, under);
	rows.reverse();
	rows
}

/// Rows of the folders enclosing row `first` that start above it,
/// innermost first (bounded: stops at the top level).
pub fn ancestors(flat: &Flat, first: usize) -> Vec<usize> {
	let mut out = Vec::new();
	let Some(row) = flat.get(first) else {
		return out;
	};
	let mut depth = row.depth;
	let mut i = first;
	while depth > 0 && i > 0 {
		i -= 1;
		let r = flat.rows()[i];
		if r.depth < depth {
			out.push(i);
			depth = r.depth;
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use stencil_files::model::Splice;

	use super::{Came, Motion, ext_at};

	#[test]
	fn a_cut_name_keeps_its_last_extension_in_sight() {
		fn split(name: &str) -> Option<(&str, &str)> {
			ext_at(name).map(|at| name.split_at(at))
		}
		assert_eq!(split("quarterly-report.pdf"), Some(("quarterly-report", ".pdf")));
		assert_eq!(split("archive.tar.gz"), Some(("archive.tar", ".gz")));
		assert_eq!(split(".env.local"), Some((".env", ".local")));
		// A dotfile's leading dot, a trailing dot or none: nothing to keep.
		assert_eq!(split(".gitignore"), None);
		assert_eq!(split("notes."), None);
		assert_eq!(split("Dockerfile"), None);
	}

	#[test]
	fn rows_trace_back_through_splices_newest_first() {
		let splice = |at, removed, inserted| Splice { at, removed, inserted };
		// Row 2 opens 3 rows, then row 8 (row 5 before) closes 2.
		let m = Motion::new(vec![splice(3, 0, 3), splice(9, 2, 0)]).expect("small change");
		let came: Vec<Came> = (0..10).map(|r| m.came(r)).collect();
		assert_eq!(came, [
			Came::From(0),
			Came::From(1),
			Came::From(2),
			Came::New(0),
			Came::New(1),
			Came::New(2),
			Came::From(3),
			Came::From(4),
			Came::From(5),
			Came::From(8),
		]);
		assert!(Motion::new(vec![splice(0, 0, 201)]).is_none(), "too many rows skip");
		assert!(Motion::new(Vec::new()).is_none());
	}
}
