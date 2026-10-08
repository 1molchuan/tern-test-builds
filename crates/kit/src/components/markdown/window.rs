//! Source-row windows. A scan stores byte ranges, never one owned string per
//! invisible row. Only the selected list/table slice is inline-parsed.

use stencil_mesh::Format;

use super::*;
use crate::model::fence;

pub(super) const CODE_LINE: f32 = 21.25;
pub(super) const CODE_HEAD: f32 = 48.0;
pub(super) const TABLE_HEAD: f32 = 38.0;
const OVERSCAN: f32 = 240.0;
const LIST_LINE: f32 = 31.66;
/// Source lines up to which a prose chunk (anything but a fence or a
/// windowed list or table) builds whole once any of it is in the window:
/// its blocks stand in by estimates until laid out, so a chunk built in
/// part would change height as the window cut it elsewhere, and at a
/// followed tail, where the window follows the height, never settle.
const WHOLE_LINES: usize = 400;
const TABLE_LINE: f32 = 39.25;
/// A model figure's extent: its stage's fixed height under its header.
const MODEL_HEIGHT: f32 = CODE_HEAD + fence::HEIGHT + 24.0;

/// A finite empty range mounts no body, including overscan.
pub(super) fn intersects(window: Option<&Range<f32>>, top: f32, height: f32) -> bool {
	window.is_none_or(|r| r.end > r.start && top + height > r.start && top < r.end)
}

pub(super) fn item_height(item: &ListItem<'_>, tight: bool, streaming: bool) -> f32 {
	item
		.blocks
		.iter()
		.enumerate()
		.map(|(i, b)| {
			if tight && i == 0 && matches!(b, Block::Paragraph(_)) {
				LIST_LINE - 5.0
			} else {
				block_height(b, streaming)
			}
		})
		.sum::<f32>()
		+ 5.0
}

pub(super) const fn table_row_height(_row: &[Cell<'_>]) -> f32 {
	TABLE_LINE
}

/// A block's estimated extent before it is laid out; `streaming` while the
/// source is still arriving (an open model fence is a figure then).
pub(super) fn block_height(block: &Block<'_>, streaming: bool) -> f32 {
	match block {
		Block::List { items, tight, .. } => {
			items
				.iter()
				.map(|i| item_height(i, *tight, streaming))
				.sum::<f32>()
				+ 16.0
		},
		Block::Table { rows, .. } => TABLE_HEAD + rows.len() as f32 * TABLE_LINE + 26.0,
		Block::Code { text, .. } => code_height(text),
		Block::Mermaid { source, .. } => code_height(source),
		Block::Svg { source, .. } => svg_height(source),
		Block::Model { lang, source, closed } if model_is_code(lang, source, *closed, streaming) => {
			code_height(source)
		},
		Block::Model { .. } => MODEL_HEIGHT,
		Block::Quote(blocks) | Block::Callout { blocks, .. } => {
			blocks
				.iter()
				.map(|b| block_height(b, streaming))
				.sum::<f32>()
				+ 20.0
		},
		Block::Heading { .. } => 56.0,
		Block::Rule => 20.0,
		_ => 42.0,
	}
}

/// An SVG's intrinsic extent before CSS fits it to the column and viewport.
/// An upper bound keeps a cold window over the figure's lower part drawable.
fn svg_height(source: &str) -> f32 {
	CODE_HEAD + crate::figure::root_size(source).map_or(0.0, |[_, h]| h) + 24.0
}

/// A code block's estimated extent: its header and `text`'s lines.
fn code_height(text: &str) -> f32 {
	CODE_HEAD + text.split('\n').count() as f32 * CODE_LINE + 38.0
}

/// Whether model fence `source` in language `lang` draws as its code block,
/// as the builder decides it ([`fence::is_code`]): a fence still open while
/// `streaming` is a figure.
fn model_is_code(lang: &str, source: &str, closed: bool, streaming: bool) -> bool {
	Format::from_name(lang).is_some_and(|f| fence::is_code(f, source, streaming && !closed))
}

/// Whether chunk `chunk`, a model fence, draws as its code block
/// ([`model_is_code`] of the fence it parses to).
fn fence_is_code(chunk: &str, streaming: bool) -> bool {
	let doc =
		stencil_markdown::parse_visible(chunk, &Options::default(), &Definitions::default(), 0..0);
	matches!(
		doc.blocks.first(),
		Some(Block::Model { lang, source, closed })
			if model_is_code(lang, source, *closed, streaming)
	)
}

/// Row shape recognized without inline parsing.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
	List {
		start: Option<u64>,
		tight: bool,
	},
	Table {
		prefix: usize,
	},
	/// A figure stays atomic regardless of how many lines describe it.
	Figure,
	Other,
}

/// One independently parsed top-level chunk.
struct Section {
	source:   Range<usize>,
	shape:    Shape,
	rows:     Vec<Range<usize>>,
	heights:  BTreeMap<usize, f32>,
	mounted:  Vec<(usize, NodeId)>,
	height:   f32,
	held:     bool,
	code:     bool,
	unit:     f32,
	width:    f32,
	/// A code line's height: [`CODE_LINE`] until one is measured.
	line:     f32,
	/// An independently parsed chunk's extent as laid out once built with
	/// no estimate inside, and the width it was laid out at: from then on
	/// what stands in for it, never an estimate.
	measured: Option<(f32, f32)>,
	/// A prose chunk's extent as last laid out with estimates inside (not
	/// [`Self::whole`]), and its width: what stands in for it unmounted
	/// until a whole build measures it. An estimate instead would change
	/// its height as it leaves the window, moving what follows it; at a
	/// followed tail that moved the window back over it, which mounted it
	/// again, every frame.
	seen:     Option<(f32, f32)>,
	/// Where the last build put it among the root's children; `None`: a
	/// spacer stood in for it.
	span:     Option<Range<usize>>,
	/// The last build drew it with no estimated spacer inside.
	whole:    bool,
}

impl Section {
	fn row_height(&self, row: usize) -> f32 {
		self
			.heights
			.get(&row)
			.copied()
			.unwrap_or_else(|| match self.shape {
				Shape::List { tight, .. } => {
					let lines = self.rows[row].len();
					// A conservative estimate for very wide source rows; measured
					// wrapped heights replace this as soon as layout visits them.
					self.unit * (1 + lines / 160) as f32 + if tight { 0.0 } else { 14.0 }
				},
				Shape::Table { .. } => self.unit,
				Shape::Figure | Shape::Other => {
					if self.code {
						self.line
					} else {
						self.total() / self.rows.len().max(1) as f32
					}
				},
			})
	}

	const fn head(&self) -> f32 {
		if matches!(self.shape, Shape::Table { .. }) {
			TABLE_HEAD
		} else if self.code {
			CODE_HEAD
		} else {
			0.0
		}
	}

	const fn foot(&self) -> f32 {
		if matches!(self.shape, Shape::Table { .. }) {
			26.0
		} else {
			16.0
		}
	}

	fn total(&self) -> f32 {
		if matches!(self.shape, Shape::Figure | Shape::Other) {
			self
				.measured
				.or(self.seen)
				.map_or(self.height, |(extent, _)| extent)
		} else {
			self.head()
				+ (0..self.rows.len())
					.map(|i| self.row_height(i))
					.sum::<f32>()
				+ self.foot()
		}
	}

	/// Takes what `old`, a section of the replaced source `was`, measured
	/// that still holds for this one of `source`: all of it for the same
	/// text, else, for the same shape, the row heights of the leading rows
	/// whose text is unchanged (all but the tail of a streamed append).
	fn keep(&mut self, old: &Self, was: &str, source: &str) {
		if self.shape != old.shape || self.code != old.code {
			return;
		}
		let same = |old: &Range<usize>, new: &Range<usize>| was[old.clone()] == source[new.clone()];
		// The unit and width the heights were measured at: without them the
		// next measure would take the style for changed and drop the heights.
		self.unit = old.unit;
		self.width = old.width;
		let kept = self
			.rows
			.iter()
			.zip(&old.rows)
			.take_while(|(new, old)| same(old, new))
			.count();
		self.heights = old
			.heights
			.range(..kept)
			.map(|(&row, &h)| (row, h))
			.collect();
		if same(&old.source, &self.source) {
			self.height = old.height;
			self.measured = old.measured;
			self.seen = old.seen;
		}
	}

	/// Whether rows `rows` stand in by measured heights.
	fn measured_rows(&self, mut rows: impl Iterator<Item = usize>) -> bool {
		rows.all(|row| self.heights.contains_key(&row))
	}

	/// Whether it builds whole once any of it is in the window
	/// ([`WHOLE_LINES`]).
	const fn builds_whole(&self) -> bool {
		matches!(self.shape, Shape::Figure)
			|| (matches!(self.shape, Shape::Other) && !self.code && self.rows.len() <= WHOLE_LINES)
	}

	/// What a build for content interval `range` mounts of this section,
	/// starting at `y`.
	fn pick(&self, range: &Range<f32>, y: f32) -> Pick {
		if matches!(self.shape, Shape::Figure | Shape::Other) {
			return if !intersects(Some(range), y, self.total()) {
				Pick::Skip
			} else if self.builds_whole() {
				Pick::Bytes(self.source.clone())
			} else {
				Pick::Bytes(source_window(self, range, y))
			};
		}
		let mut top = y + self.head();
		let (mut first, mut end) = (self.rows.len(), self.rows.len());
		for i in 0..self.rows.len() {
			let height = self.row_height(i);
			if intersects(Some(range), top, height) {
				first = first.min(i);
				end = i + 1;
			}
			top += height;
		}
		if first == self.rows.len() {
			Pick::Skip
		} else {
			Pick::Rows(first, end)
		}
	}
}

/// What a build mounts of one section.
#[derive(Clone, Debug, PartialEq)]
enum Pick {
	/// Nothing: a spacer stands in for it.
	Skip,
	/// The chunk parsed from these source bytes, its builder bounding the
	/// lines of fences.
	Bytes(Range<usize>),
	/// These rows, first to end.
	Rows(usize, usize),
}

impl Pick {
	/// Whether this mounts all `other` does.
	fn covers(&self, other: &Self) -> bool {
		match (self, other) {
			(_, Self::Skip) => true,
			(Self::Bytes(a), Self::Bytes(b)) => a.start <= b.start && b.end <= a.end,
			(Self::Rows(a, b), Self::Rows(c, d)) => a <= c && d <= b,
			_ => false,
		}
	}
}

/// What a windowed Markdown view measured of its sections, by their text.
///
/// Taken from a view a host lets go of ([`super::MarkdownHandle::measures`]),
/// it starts each section of the view mounted again from it
/// ([`super::MarkdownView::measures`]) at the extents that section was laid
/// out at, not at estimates.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measures {
	/// Each section's measurements, in order.
	sections:  Vec<Taken>,
	/// A code line's measured height (px).
	code_line: Option<f32>,
}

/// One section's measurements in [`Measures`].
#[derive(Clone, Debug, PartialEq)]
struct Taken {
	/// Its text's hash.
	text:     u64,
	measured: Option<(f32, f32)>,
	seen:     Option<(f32, f32)>,
	heights:  BTreeMap<usize, f32>,
	unit:     f32,
	width:    f32,
}

/// Prepared structure and only the mounted rows' measured corrections.
#[derive(Default)]
pub(super) struct Prepared {
	sections:  Vec<Section>,
	defs:      Definitions,
	visible:   Range<usize>,
	/// Overscan is forbidden until visible rows have actually painted.
	painted:   Option<u64>,
	overscan:  bool,
	/// What the last build mounted of each section.
	picks:     Vec<Pick>,
	/// A code line's measured height (px), which windowed fences space
	/// their unmounted lines by.
	code_line: Option<f32>,
	/// A code line the last build mounted, to measure it.
	probe:     Option<NodeId>,
	/// Every spacer of the last build stood in by measured extents.
	exact:     bool,
	/// The interval the last build mounted.
	reached:   Option<Range<f32>>,
}

impl Prepared {
	pub(super) const fn is_empty(&self) -> bool {
		self.sections.is_empty()
	}

	/// The interval a build mounts for content interval `range`: with
	/// overscan once the visible rows painted.
	fn reach(&self, range: Range<f32>) -> Range<f32> {
		if self.overscan && range.end > range.start {
			range.start - OVERSCAN..range.end + OVERSCAN
		} else {
			range
		}
	}

	/// Whether the last build still serves `range`: it mounted every row a
	/// build for `range` would, and none past what one for `range` widened
	/// by two overscans would. A scroll within the mounted rows then keeps
	/// their DOM (and what the host anchors its scroll position on) instead
	/// of rebuilding it, and a window moved back and forth a little (a
	/// scroll anchor correcting for rows settling) does not mount and drop
	/// the rows at its edges, whose estimates would move it again.
	pub(super) fn holds(&self, range: &Range<f32>) -> bool {
		let need = self.reach(range.clone());
		let wide = if self.overscan && need.end > need.start {
			need.start - 2.0 * OVERSCAN..need.end + 2.0 * OVERSCAN
		} else {
			need.clone()
		};
		let mut y = 0.0;
		self.picks.len() == self.sections.len()
			&& self
				.sections
				.iter()
				.zip(&self.picks)
				.all(|(section, held)| {
					let fits =
						held.covers(&section.pick(&need, y)) && section.pick(&wide, y).covers(held);
					y += section.total();
					fits
				})
	}

	pub(super) fn visible_source(&self) -> Range<usize> {
		self.visible.clone()
	}

	/// Whether the last build's DOM is as tall as the content: every
	/// spacer in it stands in by measured extents, none by estimates.
	pub(super) const fn exact(&self) -> bool {
		self.exact
	}

	pub(super) fn height(&self) -> f32 {
		self.sections.iter().map(Section::total).sum()
	}

	pub(super) const fn pending(&self) -> bool {
		self.painted.is_some() && !self.overscan
	}

	pub(super) fn allow_overscan<A: HasUi>(&mut self, ui: &Ui<A>) -> bool {
		if !self.overscan
			&& self
				.painted
				.is_some_and(|frame| ui.painted_frames() > frame)
		{
			self.overscan = true;
			return true;
		}
		false
	}

	/// Sections `source`, `streaming` while it is still arriving.
	pub(super) fn new(source: &str, streaming: bool) -> Self {
		Self {
			sections:  stencil_markdown::chunk_iter(source)
				.map(|range| section(source, range, streaming))
				.collect(),
			defs:      stencil_markdown::definitions(source),
			visible:   0..0,
			painted:   None,
			overscan:  false,
			picks:     Vec::new(),
			code_line: None,
			probe:     None,
			exact:     false,
			reached:   None,
		}
	}

	/// What the sections of `source` measured ([`Measures`]).
	pub(super) fn measures(&self, source: &str) -> Measures {
		use std::hash::BuildHasher as _;
		let hasher = rustc_hash::FxBuildHasher;
		Measures {
			sections:  self
				.sections
				.iter()
				.map(|s| Taken {
					text:     hasher.hash_one(&source[s.source.clone()]),
					measured: s.measured,
					seen:     s.seen,
					heights:  s.heights.clone(),
					unit:     s.unit,
					width:    s.width,
				})
				.collect(),
			code_line: self.code_line,
		}
	}

	/// Starts the sections of `source` from what an earlier view of it
	/// measured: each section takes the measurements of the one with the
	/// same text, at the same place first.
	pub(super) fn restore(&mut self, source: &str, measures: &Measures) {
		use std::hash::BuildHasher as _;
		let hasher = rustc_hash::FxBuildHasher;
		let mut taken = vec![false; measures.sections.len()];
		for (index, section) in self.sections.iter_mut().enumerate() {
			let text = hasher.hash_one(&source[section.source.clone()]);
			let found = measures
				.sections
				.get(index)
				.filter(|m| m.text == text && !taken[index])
				.map(|_| index)
				.or_else(|| {
					(0..measures.sections.len())
						.find(|&i| measures.sections[i].text == text && !taken[i])
				});
			let Some(at) = found else {
				continue;
			};
			taken[at] = true;
			let m = &measures.sections[at];
			section.measured = m.measured;
			section.seen = m.seen;
			section.heights.clone_from(&m.heights);
			section.unit = m.unit;
			section.width = m.width;
		}
		if let Some(line) = measures.code_line {
			self.code_line = Some(line);
			for section in self.sections.iter_mut().filter(|s| s.code) {
				section.line = line;
				section.height = CODE_HEAD + section.rows.len() as f32 * line + 38.0;
			}
		}
	}

	/// Prepares `source`, which replaced `was`, keeping what was measured
	/// and painted of the content both share. A streamed append then leaves
	/// everything above its tail as tall as it was laid out: estimated
	/// again, the rows above a viewport inside the document would move what
	/// it shows on every append, until the next measure moved it back.
	/// New link definitions start over (links may wrap differently).
	pub(super) fn revise(&mut self, was: &str, source: &str, streaming: bool) {
		let mut fresh = Self::new(source, streaming);
		if fresh.defs != self.defs {
			*self = fresh;
			return;
		}
		for (new, old) in fresh.sections.iter_mut().zip(&self.sections) {
			new.keep(old, was, source);
		}
		if let Some(line) = self.code_line {
			for section in fresh.sections.iter_mut().filter(|s| s.code) {
				section.line = line;
				section.height = CODE_HEAD + section.rows.len() as f32 * line + 38.0;
			}
		}
		fresh.code_line = self.code_line;
		fresh.painted = self.painted;
		fresh.overscan = self.overscan;
		fresh.reached = self.reached.take();
		*self = fresh;
	}

	/// Reads already-computed geometry under `root` as the last build laid
	/// it out; never forces layout during input. A new line height or width
	/// re-estimates the unmounted rows, so the spacers standing in for them
	/// no longer hold ([`Self::holds`]). A chunk built with no estimate
	/// inside takes its extent as laid out, once per width: what stands in
	/// for it unmounted is then what it took mounted, so its extent never
	/// depends on which of its rows or neighbors are mounted. A prose chunk
	/// built with estimates inside keeps its latest extent as laid out
	/// ([`Section::seen`]).
	///
	/// Every node a build mounts is new, so one with a box was laid out
	/// since that build, whatever else the document has pending: chunks
	/// are measured then, not only once the whole document is laid out
	/// (a pane moving its blocks between two fits never left it so).
	pub(super) fn measure<A: HasUi>(&mut self, ui: &Ui<A>, root: NodeId) -> bool {
		let mut changed = false;
		let mut rescaled = false;
		// Kept once taken: only off a layout of the last build.
		let current = !ui.needs_flush();
		if let Some(probe) = self
			.probe
			.filter(|&n| current && ui.contains(n) && ui.node(n).layout.has_box)
		{
			let n = ui.node(probe);
			let line = n.layout.height / n.style.computed.zoom().max(0.01);
			if line > 0.0 && self.code_line.is_none_or(|old| (old - line).abs() > 0.01) {
				self.code_line = Some(line);
				for section in self.sections.iter_mut().filter(|s| s.code) {
					section.line = line;
					section.height = CODE_HEAD + section.rows.len() as f32 * line + 38.0;
				}
				changed = true;
				rescaled = true;
			}
		}
		let kids = ui.children(root);
		for section in &mut self.sections {
			let Some(span) = section.span.clone().filter(|_| {
				section.whole
					|| (!section.code && matches!(section.shape, Shape::Figure | Shape::Other))
			}) else {
				continue;
			};
			let Some(&first) = kids
				.get(span.start)
				.filter(|&&n| ui.contains(n) && ui.node(n).layout.has_box)
			else {
				continue;
			};
			let n = ui.node(first);
			let zoom = n.style.computed.zoom().max(0.01);
			let width = n.layout.width / zoom;
			if section
				.measured
				.is_some_and(|(_, at)| (at - width).abs() <= 0.5)
			{
				continue;
			}
			let top = ui.offset_in(first, root)[1];
			let end = kids
				.get(span.end)
				.map_or_else(|| ui.box_size(root)[1], |&next| ui.offset_in(next, root)[1]);
			let extent = (end - top) / zoom;
			if extent <= 0.0 {
				continue;
			}
			if section.whole {
				section.measured = Some((extent, width));
				changed = true;
			} else if section
				.seen
				.is_none_or(|(was, at)| (was - extent).abs() > 0.5 || (at - width).abs() > 0.5)
			{
				section.seen = Some((extent, width));
				changed = true;
			}
		}
		for section in &mut self.sections {
			for &(row, node) in &section.mounted {
				if !ui.contains(node) {
					continue;
				}
				let n = ui.node(node);
				let zoom = n.style.computed.zoom().max(0.01);
				let height = n.layout.height / zoom;
				if n.layout.has_box && height > 0.0 {
					let style = &n.style.computed;
					let line = style
						.number(P::LineHeight)
						.map(|n| n * style.font_size())
						.or_else(|| style.px_opt(P::LineHeight, style.font_size()))
						.unwrap_or_else(|| style.font_size() * 1.2)
						/ zoom;
					let unit = line
						+ if matches!(section.shape, Shape::List { .. }) {
							5.0
						} else {
							19.0
						};
					let width = n.layout.width / zoom;
					if (section.unit - unit).abs() > 0.1 || (section.width - width).abs() > 0.5 {
						section.heights.clear();
						section.unit = unit;
						section.width = width;
						changed = true;
						rescaled = true;
					}
					let height = height
						+ if matches!(section.shape, Shape::List { .. }) {
							5.0
						} else {
							0.0
						};
					if section
						.heights
						.get(&row)
						.is_none_or(|old| (old - height).abs() > 0.1)
					{
						section.heights.insert(row, height);
						changed = true;
					}
				}
			}
		}
		if rescaled {
			self.picks.clear();
		}
		changed
	}

	pub(super) fn source_y(&self, offset: usize) -> f32 {
		let mut y = 0.0;
		for section in &self.sections {
			if offset < section.source.end {
				y += section.head();
				for (i, row) in section.rows.iter().enumerate() {
					if offset < row.end {
						return y;
					}
					y += section.row_height(i);
				}
				return y;
			}
			y += section.total();
		}
		y
	}

	#[allow(
		clippy::too_many_arguments,
		reason = "shares the Markdown builder's existing render inputs"
	)]
	pub(super) fn build<A: HasUi>(
		&mut self,
		ui: &mut Ui<A>,
		root: NodeId,
		source: &Arc<str>,
		opts: Options,
		defs: &Definitions,
		hooks: &Hooks<A>,
		highlights: &mut Vec<highlight::Fill>,
		streaming: bool,
		range: Range<f32>,
	) -> Built {
		self.painted.get_or_insert_with(|| ui.painted_frames());
		self.allow_overscan(ui);
		let need = self.reach(range);
		// What the last build mounted stays, within two overscans: rows
		// coming into the window then join those mounted rather than replace
		// them, so the content around the viewport keeps its elements (and
		// its laid-out heights) as the window moves.
		let range = match self.reached.clone() {
			Some(was) if self.overscan && need.end > need.start => {
				let (lo, hi) = (need.start - 2.0 * OVERSCAN, need.end + 2.0 * OVERSCAN);
				was.start.max(lo).min(need.start)..was.end.min(hi).max(need.end)
			},
			_ => need,
		};
		self.reached = Some(range.clone());
		self.picks.clear();
		let mut defs = defs.clone();
		defs.append(self.defs.clone());
		let mut out =
			Built { held: streaming && self.sections.iter().any(|s| s.held), ..Built::default() };
		let mut visible: Option<Range<usize>> = None;
		let mut y = 0.0;
		let mut exact = true;
		let mut retained = std::mem::take(highlights).into_iter();
		for (ordinal, section) in self.sections.iter_mut().enumerate() {
			section.mounted.clear();
			section.span = None;
			let opts = Options { skip_title: opts.skip_title && ordinal == 0, ..opts };
			let part = &source[section.source.clone()];
			let pick = section.pick(&range, y);
			self.picks.push(pick.clone());
			if matches!(section.shape, Shape::Figure | Shape::Other) {
				let Pick::Bytes(bytes) = pick else {
					exact &= section.measured.is_some();
					space(ui, root, section.total());
					y += section.total();
					continue;
				};
				// Prose up to WHOLE_LINES builds whole. Fences are cheap
				// borrowed slices: the builder bounds their lines (and the
				// blocks of longer prose).
				//
				// For those the rows picked stand at the section's average
				// row height, while the builder mounts by each block's own
				// estimate ([`block_height`], [`item_height`]): a paragraph
				// ahead of a list puts every item lower for the builder.
				// Leaves are prepared a window's length past either end, so
				// none the builder mounts is left empty (an item filling in on
				// the next build would move everything below it).
				let leaves = if section.builds_whole() {
					bytes.clone()
				} else {
					let reach = range.end - range.start;
					source_window(section, &(range.start - reach..range.end + reach), y)
				};
				let doc = stencil_markdown::parse_visible(
					part,
					&opts,
					&defs,
					leaves.start.saturating_sub(section.source.start)
						..leaves.end.saturating_sub(section.source.start),
				);
				section.height = if section.code {
					CODE_HEAD + section.rows.len() as f32 * section.line + 38.0
				} else {
					doc.blocks.iter().map(|b| block_height(b, streaming)).sum()
				};
				let mut fills = vec![retained.next().unwrap_or_default()];
				let mut builder = Builder::new(ui, hooks, &mut fills)
					.streaming(streaming)
					.code_line(self.code_line);
				if !section.builds_whole() {
					builder = builder.window(range.start - y..range.end - y);
				}
				builder.backing = Some(Arc::clone(source));
				if hooks.on_task.is_some() || hooks.fences {
					let before = ordinals(&source[..section.source.start]);
					builder.task = before.tasks;
					builder.fence = before.fences;
				}
				let previous = builder.ui.children(root).len();
				let mut built = builder.build(root, &doc);
				// CRLF/container normalization can own the fence text. Its
				// physical source rows still map exactly to the mounted lines.
				if section.code
					&& built.source_rows.is_empty()
					&& let Some(wrap) = ui.children(root).get(previous).copied()
				{
					let pre = ui
						.children(wrap)
						.iter()
						.copied()
						.find(|&n| ui.node(n).tag() == Some(Tag::Pre));
					let code = pre.and_then(|n| {
						ui.children(n)
							.iter()
							.copied()
							.find(|&n| ui.node(n).tag() == Some(Tag::Code))
					});
					if let Some(code) = code {
						let first = ((range.start - y - CODE_HEAD) / section.line)
							.floor()
							.max(0.0) as usize;
						built.source_rows.extend(
							ui.children(code)
								.iter()
								.copied()
								.filter(|&n| {
									ui.node(n).tag() == Some(Tag::Span)
										&& !ui.has_class(n, "md-window-space")
								})
								.enumerate()
								.filter_map(|(i, node)| {
									section.rows.get(first + i).map(|row| (row.clone(), node))
								}),
						);
						if let (Some((first, _)), Some((last, _))) =
							(built.source_rows.first(), built.source_rows.last())
						{
							built.visible_source = Some(first.start..last.end);
						}
					}
				}
				highlights.extend(fills);
				include(&mut visible, built.visible_source.clone().unwrap_or(bytes));
				section.span = Some(previous..ui.children(root).len());
				section.whole = !built.estimated;
				exact &= section.whole;
				merge(&mut out, built);
				y += section.total();
				continue;
			}
			let Pick::Rows(first, end) = pick else {
				exact &= section.measured_rows(0..section.rows.len());
				space(ui, root, section.total());
				y += section.total();
				continue;
			};
			exact &= section.measured_rows((0..first).chain(end..section.rows.len()));
			let before: f32 = (0..first).map(|i| section.row_height(i)).sum();
			let after: f32 = (end..section.rows.len())
				.map(|i| section.row_height(i))
				.sum();
			let hidden_head = first > 0 && matches!(section.shape, Shape::Table { .. });
			space(ui, root, before + if hidden_head { TABLE_HEAD } else { 0.0 });
			let slice = section.rows[first].start..section.rows[end - 1].end;
			include(
				&mut visible,
				if first == 0 {
					section.source.start..slice.end
				} else {
					slice.clone()
				},
			);
			let table_source;
			let visible = match section.shape {
				Shape::Table { prefix } => {
					table_source =
						format!("{}{}", &source[section.source.start..prefix], &source[slice.clone()]);
					table_source.as_str()
				},
				_ => &source[slice.clone()],
			};
			let mut doc = stencil_markdown::parse_with(visible, &opts, &defs);
			if let Shape::List { start, tight } = section.shape
				&& let Some(Block::List { start: n, tight: t, .. }) = doc.blocks.first_mut()
			{
				*n = start.map(|n| n.saturating_add(first as u64));
				*t = tight;
			}
			let previous = ui.children(root).len();
			let mut fills = vec![retained.next().unwrap_or_default()];
			// These rows were selected using measured heights. Do not apply a
			// second estimated window that could silently omit their prefix.
			let mut builder = Builder::new(ui, hooks, &mut fills).streaming(streaming);
			if hooks.on_task.is_some() || hooks.fences {
				let before = ordinals(&source[..slice.start]);
				builder.task = before.tasks;
				builder.fence = before.fences;
			}
			builder.backing = Some(Arc::clone(source));
			let built = builder.build(root, &doc);
			highlights.extend(fills);
			merge(&mut out, built);
			let Some(host) = ui.children(root).get(previous).copied() else {
				y += section.total();
				continue;
			};
			ui.add_class(host, "md-window-slice");
			let row_parent = if matches!(section.shape, Shape::Table { .. }) {
				let table = ui
					.children(host)
					.iter()
					.copied()
					.find(|&n| ui.node(n).tag() == Some(Tag::Table));
				table.and_then(|table| {
					ui.set_attr(table, "aria-rowcount", (section.rows.len() + 1).to_string());
					if hidden_head {
						let head = ui
							.children(table)
							.iter()
							.copied()
							.find(|&n| ui.node(n).tag() == Some(Tag::Thead));
						if let Some(head) = head {
							ui.remove(head);
						}
					}
					ui.children(table)
						.iter()
						.copied()
						.find(|&n| ui.node(n).tag() == Some(Tag::Tbody))
				})
			} else {
				Some(host)
			};
			if let Some(parent) = row_parent {
				let tag = if matches!(section.shape, Shape::Table { .. }) {
					Tag::Tr
				} else {
					Tag::Li
				};
				section.mounted.extend(
					ui.children(parent)
						.iter()
						.copied()
						.filter(|&n| ui.node(n).tag() == Some(tag) && !ui.has_class(n, "md-window-space"))
						.take(end - first)
						.enumerate()
						.map(|(i, node)| (first + i, node)),
				);
				for &(row, node) in &section.mounted {
					out.source_rows.push((section.rows[row].clone(), node));
					ui.set_attr(
						node,
						if tag == Tag::Tr {
							"aria-rowindex"
						} else {
							"aria-posinset"
						},
						(row + if tag == Tag::Tr { 2 } else { 1 }).to_string(),
					);
					if tag == Tag::Li {
						ui.set_attr(node, "aria-setsize", section.rows.len().to_string());
					}
				}
			}
			// Hidden row spacers replace body height, not paragraph/list margins.
			space(ui, root, after);
			y += section.total();
		}
		self.visible = visible.unwrap_or(0..0);
		self.exact = exact;
		self.probe = out.code_line;
		out
	}
}

/// Selects source leaves before inline preparation, including overscan.
fn source_window(section: &Section, range: &Range<f32>, origin: f32) -> Range<usize> {
	let mut y = origin + section.head();
	let mut first = None;
	let mut end = section.source.start;
	for (i, row) in section.rows.iter().enumerate() {
		let height = section.row_height(i);
		if intersects(Some(range), y, height) {
			first.get_or_insert(row.start);
			end = row.end;
		}
		y += height;
	}
	first.unwrap_or(section.source.start)..end
}

fn include(visible: &mut Option<Range<usize>>, range: Range<usize>) {
	match visible {
		Some(current) => {
			current.start = current.start.min(range.start);
			current.end = current.end.max(range.end);
		},
		None => *visible = Some(range),
	}
}

fn merge(out: &mut Built, built: Built) {
	out.headings.extend(built.headings);
	out.figures.extend(built.figures);
	out.images.0.extend(built.images.0);
	out.source_rows.extend(built.source_rows);
	out.held |= built.held;
	out.estimated |= built.estimated;
	out.code_line = out.code_line.or(built.code_line);
	out.fences.extend(built.fences);
}

fn space<A: HasUi>(ui: &mut Ui<A>, root: NodeId, height: f32) {
	if height <= 0.0 {
		return;
	}
	let el = ui.create(Tag::Div);
	ui.add_class(el, "md-window-space");
	ui.set_attr(el, "aria-hidden", "true");
	ui.set_style(
		el,
		format!("height:{height}px;margin:0;padding:0;pointer-events:none;user-select:none"),
	);
	ui.append(root, el);
}

/// Byte ranges of physical source lines, including the terminator.
fn lines(source: &str, range: Range<usize>) -> Vec<Range<usize>> {
	let mut at = range.start;
	source[range]
		.split_inclusive('\n')
		.map(|line| {
			let row = at..at + line.len();
			at = row.end;
			row
		})
		.collect()
}

fn section(source: &str, range: Range<usize>, streaming: bool) -> Section {
	let physical = lines(source, range.clone());
	let mut section = Section {
		source:   range,
		shape:    Shape::Other,
		rows:     physical.clone(),
		heights:  BTreeMap::new(),
		mounted:  Vec::new(),
		height:   42.0,
		held:     false,
		code:     false,
		unit:     LIST_LINE,
		width:    0.0,
		line:     CODE_LINE,
		measured: None,
		seen:     None,
		span:     None,
		whole:    false,
	};
	let Some(first) = physical.first() else {
		return section;
	};
	let opening = source[first.clone()].trim_start();
	section.height = physical.len() as f32 * LIST_LINE;
	if opening.starts_with("```") || opening.starts_with("~~~") {
		section.code = true;
		let delimiter = opening.as_bytes()[0];
		let width = opening.bytes().take_while(|&b| b == delimiter).count();
		let language = opening[width..]
			.split_whitespace()
			.next()
			.unwrap_or_default();
		// A figure is one block, never windowed by its source lines.
		if language.eq_ignore_ascii_case("svg") {
			section.shape = Shape::Figure;
			section.code = false;
			section.height = svg_height(&source[first.end..section.source.end]);
			return section;
		}
		// So is a model fence, unless it draws as its code.
		if Format::from_name(language).is_some()
			&& !fence_is_code(&source[section.source.clone()], streaming)
		{
			section.shape = Shape::Figure;
			section.code = false;
			section.height = MODEL_HEIGHT;
			return section;
		}
		section.held = language == "mermaid";
		section.rows = physical.iter().skip(1).cloned().collect();
		if let Some(last) = section.rows.last() {
			let text = source[last.clone()].trim();
			let closed = text.bytes().take_while(|&b| b == delimiter).count();
			if closed >= width && text[closed..].trim().is_empty() {
				section.held = false;
				section.rows.pop();
			}
		}
		section.height = CODE_HEAD + section.rows.len() as f32 * CODE_LINE + 38.0;
		return section;
	}
	if let Some((ordered, start, indent, delimiter)) = marker(&source[first.clone()]) {
		let mut rows: Vec<Range<usize>> = Vec::new();
		let last_content = physical
			.iter()
			.rposition(|r| !source[r.clone()].trim().is_empty())
			.unwrap_or(0);
		let tight = !physical[..=last_content]
			.iter()
			.any(|r| source[r.clone()].trim().is_empty());
		for line in physical {
			let text = &source[line.clone()];
			if let Some((kind, _, depth, mark)) = marker(text) {
				if depth == indent && (kind != ordered || mark != delimiter) {
					return section;
				}
				if depth == indent {
					if let Some(row) = rows.last_mut() {
						row.end = line.start;
					}
					rows.push(line.clone());
				}
			}
			if let Some(row) = rows.last_mut() {
				row.end = line.end;
			}
		}
		if rows.len() > 128
			&& rows.iter().all(|row| {
				!source[row.clone()]
					.trim_end_matches(['\n', '\r'])
					.contains('\n')
			}) {
			section.shape = Shape::List { start, tight };
			section.rows = rows;
		}
	} else if physical.len() > 130 && physical.len() >= 2 {
		let delimiter = source[physical[1].clone()].trim().trim_matches('|');
		let valid = delimiter.split('|').all(|cell| {
			let cell = cell.trim().trim_matches(':');
			!cell.is_empty() && cell.bytes().all(|b| b == b'-')
		});
		if valid && source[first.clone()].contains('|') {
			let prefix = physical[1].end;
			section.shape = Shape::Table { prefix };
			section.unit = TABLE_LINE;
			section.rows = physical
				.into_iter()
				.skip(2)
				.filter(|line| !source[line.clone()].trim().is_empty())
				.collect();
		}
	}
	section
}

/// The task items and code blocks of a source prefix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Ordinals {
	tasks:  u32,
	fences: u32,
}

/// What a build of the source after `source` numbers its task items and code
/// blocks from: editable task hooks and recorded fences need semantic source
/// ordinals (markers inside fences or indented code are not tasks; nested
/// tasks and fences count). Inline preparation remains deferred.
fn ordinals(source: &str) -> Ordinals {
	fn count(blocks: &[Block<'_>], into: &mut Ordinals) {
		for block in blocks {
			match block {
				Block::List { items, .. } => {
					for item in items {
						into.tasks += u32::from(item.task.is_some());
						count(&item.blocks, into);
					}
				},
				Block::Quote(blocks) | Block::Callout { blocks, .. } => count(blocks, into),
				Block::Code { .. } => into.fences += 1,
				_ => {},
			}
		}
	}
	let mut into = Ordinals::default();
	if !source.is_empty() {
		let doc = stencil_markdown::parse_visible(
			source,
			&Options::default(),
			&Definitions::default(),
			0..0,
		);
		count(&doc.blocks, &mut into);
	}
	into
}

/// Root marker, including delimiter identity (mixing bullets splits lists).
fn marker(line: &str) -> Option<(bool, Option<u64>, usize, u8)> {
	let bytes = line.as_bytes();
	let indent = bytes.iter().take_while(|&&b| b == b' ').count();
	if indent > 3 {
		return None;
	}
	let bytes = &bytes[indent..];
	let first = *bytes.first()?;
	if matches!(first, b'-' | b'+' | b'*') && bytes.get(1).is_some_and(u8::is_ascii_whitespace) {
		return Some((false, None, indent, first));
	}
	let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
	if digits == 0 || digits > 9 {
		return None;
	}
	let delimiter = *bytes.get(digits)?;
	if !matches!(delimiter, b'.' | b')')
		|| !bytes.get(digits + 1).is_some_and(u8::is_ascii_whitespace)
	{
		return None;
	}
	Some((true, line[indent..indent + digits].parse().ok(), indent, delimiter))
}

#[cfg(test)]
mod tests {
	use super::*;

	struct App {
		ui: Ui<Self>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	#[test]
	fn hidden_nested_tables_keep_their_original_copy_ordinal() {
		let source: Arc<str> = Arc::from(format!(
			"> | First |\n> |---|\n{}>\n> | Second |\n> |---|\n> | selected |\n",
			"> | hidden |\n".repeat(10_500)
		));
		let doc = stencil_markdown::parse_with(&source, &Options::default(), &Definitions::default());
		let Block::Quote(blocks) = &doc.blocks[0] else {
			panic!("quote");
		};
		let first_height = block_height(&blocks[0], false);
		let mut app = App { ui: Ui::new() };
		crate::install(&mut app.ui);
		let root = app.ui.create(Tag::Div);
		let body = app.ui.body();
		app.ui.append(body, root);
		let hooks = Hooks::default();
		let mut fills = Vec::new();
		let mut builder = Builder::new(&mut app.ui, &hooks, &mut fills)
			.window(first_height + 5.0..first_height + 200.0);
		builder.backing = Some(Arc::clone(&source));
		builder.build(root, &doc);
		let tables = app.ui.query_all("table").expect("tables");
		assert_eq!(tables.len(), 1, "the earlier nested table has no body DOM");
		assert_eq!(
			app.ui
				.attr(tables[0], "data-md-table")
				.and_then(|v| v.text())
				.as_deref(),
			Some("1")
		);
		assert!(app.ui.text_content(tables[0]).contains("selected"));
	}

	/// A windowed view of `source` over `window` in a `width` px column,
	/// laid out.
	fn windowed(app: &mut App, source: &str, window: Range<f32>, width: f32) -> MarkdownHandle<App> {
		crate::install(&mut app.ui);
		let body = app.ui.body();
		let column = app.ui.create(Tag::Div);
		app.ui.set_style(column, format!("width:{width}px"));
		app.ui.append(body, column);
		let view = MarkdownView::<App>::default()
			.source(source)
			.streaming(true)
			.window(window);
		let handle = Component::<App>::mount(view, &mut app.ui, column);
		app.ui.flush();
		handle
	}

	/// A tight list of `n` one-line items, `- item <i><rest>`.
	fn list(n: usize, rest: &str) -> String {
		use std::fmt::Write;
		let mut source = String::new();
		for i in 0..n {
			let _ = writeln!(source, "- item {i}{rest}");
		}
		source
	}

	/// The mounted list items' texts and tops in the view.
	fn items(app: &App, handle: &MarkdownHandle<App>) -> Vec<(String, f32)> {
		let lis = app.ui.query_all("li").expect("list items");
		lis.iter()
			.map(|&li| (app.ui.text_content(li), app.ui.offset_in(li, handle.root)[1]))
			.collect()
	}

	#[test]
	fn svg_windows_use_the_figure_extent_not_its_source_lines() {
		for rows in [1, 396, 397] {
			let source = format!(
				"```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 400 \
				 900\">\n{}</svg>\n```",
				"<rect width=\"400\" height=\"900\" fill=\"currentColor\"/>\n".repeat(rows),
			);
			let mut app = App { ui: Ui::new() };
			app.ui.set_viewport(1000.0, 1200.0, 1.0);
			let mut handle = windowed(&mut app, &source, 820.0..860.0, 800.0);
			let figures = app
				.ui
				.query_all(".sfig-body > svg")
				.expect("figure selector");
			assert_eq!(figures.len(), 1, "{rows} source rows: the lower part of the SVG draws");
			let svg = figures[0];
			assert!(
				app.ui.offset_in(svg, handle.root)[1] + app.ui.box_size(svg)[1] > 820.0,
				"the figure reaches the requested window"
			);
			let height = app.ui.box_size(handle.root)[1];
			handle.set_window(&mut app.ui, Some(0.0..0.0));
			app.ui.flush();
			assert!(app.ui.query_all(".sfig-body > svg").unwrap().is_empty());
			assert!(
				(app.ui.box_size(handle.root)[1] - height).abs() < 1.0,
				"unmounting the figure preserves its measured height"
			);
			handle.set_window(&mut app.ui, Some(820.0..860.0));
			app.ui.flush();
			assert_eq!(app.ui.query_all(".sfig-body > svg").unwrap().len(), 1);
			assert!((app.ui.box_size(handle.root)[1] - height).abs() < 1.0);
		}
	}

	#[test]
	fn a_streamed_append_leaves_the_rows_in_view_where_they_were() {
		// Items wrapping to several lines in the narrow column: taller laid
		// out than their one-line estimates.
		let source = list(300, " wraps across a few lines of a narrow column");
		let window = 4000.0..4600.0;
		let mut app = App { ui: Ui::new() };
		let mut handle = windowed(&mut app, &source, 0.0..600.0, 160.0);
		// Read down to the window: the rows above it are measured on the way.
		for start in (0..=40).map(|step| step as f32 * 100.0) {
			for _ in 0..2 {
				handle.set_window(&mut app.ui, Some(start..start + 600.0));
				app.ui.flush();
			}
		}
		let before = items(&app, &handle);
		let shown = before
			.iter()
			.find(|(_, y)| window.contains(y))
			.cloned()
			.expect("an item in view");
		handle.set_source(&mut app.ui, &format!("{source}- item 300"));
		app.ui.flush();
		let after = items(&app, &handle);
		assert_eq!(after.iter().find(|(text, _)| *text == shown.0), Some(&shown));
	}

	/// The extent of the view's first chunk: its first child to its second.
	fn first_chunk(app: &App, handle: &MarkdownHandle<App>) -> f32 {
		let kids = app.ui.children(handle.root);
		app.ui.offset_in(kids[1], handle.root)[1] - app.ui.offset_in(kids[0], handle.root)[1]
	}

	/// Moves `handle`'s window to `window` with layout pending elsewhere in
	/// the document (as a pane moves its blocks between two fits), then lays
	/// it out.
	fn move_window(app: &mut App, handle: &mut MarkdownHandle<App>, window: Range<f32>) {
		let elsewhere = app.ui.create(Tag::Div);
		let body = app.ui.body();
		app.ui.append(body, elsewhere);
		app.ui.set_style(elsewhere, "height:1px");
		handle.set_window(&mut app.ui, Some(window));
		app.ui.flush();
	}

	#[test]
	fn a_chunk_is_as_tall_wherever_the_window_cuts_it() {
		use std::fmt::Write;
		// Cells wrapping in a narrow column: the table lays out far taller
		// than its rows' estimates.
		let mut source = String::from("| Question | Decision | Why |\n|---|---|---|\n");
		for i in 0..60 {
			let _ = writeln!(
				source,
				"| question {i} asks something long | decision {i} says a lot too | because it wraps |"
			);
		}
		source.push_str("\nAfter the table.\n");
		let mut app = App { ui: Ui::new() };
		let mut handle = windowed(&mut app, &source, 0.0..600.0, 160.0);
		let top = first_chunk(&app, &handle);
		for window in [1500.0..2100.0, 9000.0..9600.0] {
			move_window(&mut app, &mut handle, window.clone());
			let at = first_chunk(&app, &handle);
			assert!((at - top).abs() < 1.0, "window {window:?}: {at}, {top} at the top");
		}
	}

	#[test]
	fn a_long_chunk_built_in_part_keeps_its_height_out_of_the_window() {
		// Items of two source lines each: past WHOLE_LINES, built in part.
		let source: String = (0..300)
			.map(|i| format!("- item {i}\n  goes on\n"))
			.collect::<Vec<_>>()
			.concat();
		let source = format!("{source}\nAfter the list.\n");
		let mut app = App { ui: Ui::new() };
		let mut handle = windowed(&mut app, &source, 0.0..600.0, 720.0);
		let mounted = first_chunk(&app, &handle);
		move_window(&mut app, &mut handle, 90_000.0..90_600.0);
		assert!(
			app.ui
				.has_class(app.ui.children(handle.root)[0], "md-window-space")
		);
		let left = first_chunk(&app, &handle);
		assert!((left - mounted).abs() < 1.0, "{mounted} mounted, {left} left");
	}

	#[test]
	fn items_a_paragraph_pushes_down_mount_with_their_text() {
		// Past WHOLE_LINES: the builder windows the items.
		let source = format!("Intro.\n{}", list(450, ""));
		// The paragraph's estimate places each item ~10 px lower for the
		// builder than the rows' average height does: a window starting in
		// that band reaches an item the byte selection alone would skip.
		for k in 5..15 {
			let start = 70.0 + k as f32 * LIST_LINE;
			let mut app = App { ui: Ui::new() };
			let handle = windowed(&mut app, &source, start..start + 300.0, 720.0);
			let empty: Vec<(String, f32)> = items(&app, &handle)
				.into_iter()
				.filter(|(text, _)| text.trim().is_empty())
				.collect();
			assert!(empty.is_empty(), "window from {start}: {empty:?}");
		}
	}

	#[test]
	fn source_ordinals_count_nested_tasks_and_every_code_block() {
		let source = "```text\n- [x] not a task\n```\n\n    - [ ] code\n\n- [ ] first\n  - [x] \
		              second\n- plain\n\n  ```sh\n  ls\n  ```\n";
		assert_eq!(ordinals(source), Ordinals { tasks: 2, fences: 3 });
	}
}
