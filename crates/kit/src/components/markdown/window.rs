//! Source-row windows. A scan stores byte ranges, never one owned string per
//! invisible row. Only the selected list/table slice is inline-parsed.

use super::*;

pub(super) const CODE_LINE: f32 = 21.25;
pub(super) const CODE_HEAD: f32 = 48.0;
pub(super) const TABLE_HEAD: f32 = 38.0;
const OVERSCAN: f32 = 240.0;
const LIST_LINE: f32 = 31.66;
const TABLE_LINE: f32 = 39.25;

/// A finite empty range mounts no body, including overscan.
pub(super) fn intersects(window: Option<&Range<f32>>, top: f32, height: f32) -> bool {
	window.is_none_or(|r| r.end > r.start && top + height > r.start && top < r.end)
}

pub(super) fn item_height(item: &ListItem<'_>, tight: bool) -> f32 {
	item
		.blocks
		.iter()
		.enumerate()
		.map(|(i, b)| {
			if tight && i == 0 && matches!(b, Block::Paragraph(_)) {
				LIST_LINE - 5.0
			} else {
				block_height(b)
			}
		})
		.sum::<f32>()
		+ 5.0
}

pub(super) fn table_row_height(_row: &[Cell<'_>]) -> f32 {
	TABLE_LINE
}

pub(super) fn block_height(block: &Block<'_>) -> f32 {
	match block {
		Block::List { items, tight, .. } => {
			items.iter().map(|i| item_height(i, *tight)).sum::<f32>() + 16.0
		},
		Block::Table { rows, .. } => TABLE_HEAD + rows.len() as f32 * TABLE_LINE + 26.0,
		Block::Code { text, .. } => CODE_HEAD + text.split('\n').count() as f32 * CODE_LINE + 38.0,
		Block::Mermaid { source, .. } => {
			CODE_HEAD + source.split('\n').count() as f32 * CODE_LINE + 38.0
		},
		Block::Quote(blocks) | Block::Callout { blocks, .. } => {
			blocks.iter().map(block_height).sum::<f32>() + 20.0
		},
		Block::Heading { .. } => 56.0,
		Block::Rule => 20.0,
		_ => 42.0,
	}
}

/// Row shape recognized without inline parsing.
#[derive(Clone, Copy)]
enum Shape {
	List { start: Option<u64>, tight: bool },
	Table { prefix: usize },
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
	/// Where the last build put it among the root's children; `None`: a
	/// spacer stood in for it.
	span:     Option<Range<usize>>,
	/// The last build drew it with no estimated spacer inside.
	whole:    bool,
}

impl Section {
	fn row_height(&self, row: usize) -> f32 {
		self.heights.get(&row).copied().unwrap_or(match self.shape {
			Shape::List { tight, .. } => {
				let lines = self.rows[row].len();
				// A conservative estimate for very wide source rows; measured
				// wrapped heights replace this as soon as layout visits them.
				self.unit * (1 + lines / 160) as f32 + if tight { 0.0 } else { 14.0 }
			},
			Shape::Table { .. } => self.unit,
			Shape::Other => {
				if self.code {
					self.line
				} else {
					self.total() / self.rows.len().max(1) as f32
				}
			},
		})
	}

	fn head(&self) -> f32 {
		if matches!(self.shape, Shape::Table { .. }) {
			TABLE_HEAD
		} else if self.code {
			CODE_HEAD
		} else {
			0.0
		}
	}

	fn foot(&self) -> f32 {
		if matches!(self.shape, Shape::Table { .. }) {
			26.0
		} else {
			16.0
		}
	}

	fn total(&self) -> f32 {
		if matches!(self.shape, Shape::Other) {
			self.measured.map_or(self.height, |(extent, _)| extent)
		} else {
			self.head()
				+ (0..self.rows.len())
					.map(|i| self.row_height(i))
					.sum::<f32>()
				+ self.foot()
		}
	}

	/// Whether rows `rows` stand in by measured heights.
	fn measured_rows(&self, mut rows: impl Iterator<Item = usize>) -> bool {
		rows.all(|row| self.heights.contains_key(&row))
	}

	/// What a build for content interval `range` mounts of this section,
	/// starting at `y`.
	fn pick(&self, range: &Range<f32>, y: f32) -> Pick {
		if matches!(self.shape, Shape::Other) {
			return if intersects(Some(range), y, self.total()) {
				Pick::Bytes(source_window(self, range, y))
			} else {
				Pick::Skip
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
	pub(super) fn is_empty(&self) -> bool {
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

	pub(super) fn pending(&self) -> bool {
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

	pub(super) fn new(source: &str) -> Self {
		Self {
			sections:  stencil_markdown::chunk_iter(source)
				.map(|range| section(source, range))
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

	/// Reads already-computed geometry under `root` as the last build laid
	/// it out; never forces layout during input. A new line height or width
	/// re-estimates the unmounted rows, so the spacers standing in for them
	/// no longer hold ([`Self::holds`]). A chunk built with no estimate
	/// inside takes its extent as laid out, once per width: what stands in
	/// for it unmounted is then what it took mounted, so its extent never
	/// depends on which of its rows or neighbors are mounted.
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
			let Some(span) = section.span.clone().filter(|_| current && section.whole) else {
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
				.map_or(ui.box_size(root)[1], |&next| ui.offset_in(next, root)[1]);
			let extent = (end - top) / zoom;
			if extent > 0.0 {
				section.measured = Some((extent, width));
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
						.unwrap_or(style.font_size() * 1.2)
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
		opts: &Options,
		defs: &Definitions,
		hooks: &Hooks<A>,
		highlights: &mut Vec<highlight::Fill>,
		streaming: bool,
		range: Range<f32>,
	) -> Built {
		self.painted.get_or_insert(ui.painted_frames());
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
			let opts = Options { skip_title: opts.skip_title && ordinal == 0 };
			let part = &source[section.source.clone()];
			let pick = section.pick(&range, y);
			self.picks.push(pick.clone());
			if matches!(section.shape, Shape::Other) {
				let Pick::Bytes(bytes) = pick else {
					exact &= section.measured.is_some();
					space(ui, root, section.total());
					y += section.total();
					continue;
				};
				// Fences are cheap borrowed slices. Builder bounds their lines
				// (and nested rich rows in unusual complex chunks).
				let doc = stencil_markdown::parse_visible(
					part,
					&opts,
					&defs,
					bytes.start.saturating_sub(section.source.start)
						..bytes.end.saturating_sub(section.source.start),
				);
				section.height = if section.code {
					CODE_HEAD + section.rows.len() as f32 * section.line + 38.0
				} else {
					doc.blocks.iter().map(block_height).sum()
				};
				let mut fills = vec![retained.next().unwrap_or_default()];
				let mut builder = Builder::new(ui, hooks, &mut fills)
					.streaming(streaming)
					.window(range.start - y..range.end - y)
					.code_line(self.code_line);
				builder.backing = Some(Arc::clone(source));
				if hooks.on_task.is_some() {
					builder.task = task_count(&source[..section.source.start]);
				}
				let previous = builder.ui.children(root).len();
				let mut built = builder.build(root, &doc);
				// CRLF/container normalization can own the fence text. Its
				// physical source rows still map exactly to the mounted lines.
				if section.code && built.source_rows.is_empty() {
					if let Some(wrap) = ui.children(root).get(previous).copied() {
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
			if let Shape::List { start, tight } = section.shape {
				if let Some(Block::List { start: n, tight: t, .. }) = doc.blocks.first_mut() {
					*n = start.map(|n| n.saturating_add(first as u64));
					*t = tight;
				}
			}
			let previous = ui.children(root).len();
			let mut fills = vec![retained.next().unwrap_or_default()];
			// These rows were selected using measured heights. Do not apply a
			// second estimated window that could silently omit their prefix.
			let mut builder = Builder::new(ui, hooks, &mut fills).streaming(streaming);
			if hooks.on_task.is_some() {
				builder.task = task_count(&source[..slice.start]);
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

fn section(source: &str, range: Range<usize>) -> Section {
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

/// Editable task hooks need semantic source ordinals: markers inside fences
/// or indented code are not tasks. Inline preparation remains deferred.
fn task_count(source: &str) -> u32 {
	fn count(blocks: &[Block<'_>]) -> u32 {
		blocks
			.iter()
			.map(|block| match block {
				Block::List { items, .. } => items
					.iter()
					.map(|item| u32::from(item.task.is_some()).saturating_add(count(&item.blocks)))
					.sum(),
				Block::Quote(blocks) | Block::Callout { blocks, .. } => count(blocks),
				_ => 0,
			})
			.sum()
	}
	let doc =
		stencil_markdown::parse_visible(source, &Options::default(), &Definitions::default(), 0..0);
	count(&doc.blocks)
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
		let first_height = block_height(&blocks[0]);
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

	#[test]
	fn task_source_ordinals_ignore_code_and_include_nested_tasks() {
		let source = "```text\n- [x] not a task\n```\n\n    - [ ] code\n\n- [ ] first\n  - [x] \
		              second\n- plain\n";
		assert_eq!(task_count(source), 2);
	}
}
