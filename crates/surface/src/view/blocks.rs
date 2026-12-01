//! `main`'s blocks as engine virtual items: reconciling the regions,
//! estimating unmounted blocks' extents and mounting the window (see the
//! module docs).

use super::*;

/// Draws region `id` (`main`, `dock` or `layer`) into its element; true
/// when the DOM changed.
///
/// `main` keeps its [`Blocks`] in step with the document rather than
/// walking every block: it mounts the blocks the engine wants
/// ([`mount_main`]), a streaming frame restamps the blocks stamped since the
/// last, and the work fold and thought chains are found again only when
/// what they read of a block ([`decor_sig`]) changed, marked again when
/// that or the blocks mounted changed. After a `reflow` (width, spacing or
/// look) the blocks never laid out are estimated again.
pub(super) fn sync_region<A: HasUi>(
	cx: &mut Cx<'_, A>,
	id: &str,
	el: NodeId,
	reflow: bool,
) -> bool {
	let Some(node) = cx.doc().get(id) else {
		if let Some(m) = cx.st.nodes.remove(id) {
			for kid in m.kids {
				release(cx.ui, cx.st, cx.surface.doc(), &kid, id);
			}
		}
		if id == "main" {
			let heads: Vec<_> = cx.st.transcript.folds.drain().map(|(_, h)| h).collect();
			for head in heads {
				head.remove(cx.ui, cx.st);
			}
			cx.st.transcript.thoughts.clear();
			cx.st.transcript.blocks = Blocks::new();
			cx.st.transcript.fill = Filling::default();
			cx.ui.remove_class(el, "sf-filling");
			cx.ui.clear_items(el);
		}
		return true;
	};
	let mut m = cx
		.st
		.nodes
		.remove(id)
		.unwrap_or_else(|| Mounted::new(node, el));
	let stale = cx.st.look.force || m.subtree != node.subtree();
	if m.version != node.version() || cx.st.look.force {
		let p = Props(node.props());
		set_attr_opt(cx.ui, el, "data-role", p.str("role"));
	}
	if id != "main" {
		reconcile(cx, node, &mut m, el);
		m.version = node.version();
		m.subtree = node.subtree();
		cx.st.nodes.insert(id.to_owned(), m);
		return true;
	}
	let mut decor = false;
	let fresh = blocks(cx, node, reflow, &mut decor);
	// A new child list leaves the engine's window as of the old one: the
	// blocks mounted, followed to where they are now, stay until the next
	// layout says what it wants.
	let wanted = if fresh {
		cx.ui.mounted_items(el)
	} else {
		cx.ui.wanted_items(el)
	};
	let mounted = mount_main(cx, node, &mut m, wanted);
	m.version = node.version();
	m.subtree = node.subtree();
	cx.st.nodes.insert(id.to_owned(), m);
	// Blocks mounted, unmounted or drawn anew take the marks again; the
	// runs and chains are found again only when what they read changed.
	if decor || mounted {
		fold::sync(cx, node, el, decor);
		thoughts::sync(cx, node, decor);
	}
	stale || mounted
}

impl State {
	/// Has `main`'s block `id` stand in, until laid out, as the work fold
	/// ([`crate::fold`]) shows it: `folded`, without a box (`.sf-folded`),
	/// so a run folded away takes no room before its blocks mount
	/// ([`stencil_ui::Document::set_item_boxless`]).
	pub(crate) fn fold_block<A: 'static>(&self, ui: &mut Ui<A>, id: &str, folded: bool) {
		if let Some(&key) = self.transcript.blocks.keys.get(id) {
			ui.set_item_boxless(self.regions[0], key, folded);
		}
	}
}

/// Whether `main`'s block `block` is a prompt (chat part `prompt`), which
/// [`View::marks`] reports.
pub(super) fn is_prompt(block: &Node) -> bool {
	part::chat(block) == Some(part::Chat::Prompt)
}

/// What the work fold ([`fold`]) and the thought chains ([`thoughts`]) read
/// of `main`'s block `block`, hashed: its kind, role, chat part and whether
/// it is hidden; a tool's or card's `title`, `name`, `status`, `access` and
/// `took`; a
/// note's props (a Spotlight figure); a message's children's kinds and
/// whether they think, and the thinking ones' props. Text streaming into a
/// message, or arguments into a tool, leaves it be: a tool's line reads them
/// again once the next block arrives or it settles.
pub(super) fn decor_sig(doc: &Document, block: &Node) -> u64 {
	let p = Props(block.props());
	let mut h = stencil_hash::hasher();
	block.kind().as_str().hash(&mut h);
	p.str("role").unwrap_or_default().hash(&mut h);
	p.str("chatPart").hash(&mut h);
	p.flag("hidden").hash(&mut h);
	match block.kind() {
		Kind::Tool | Kind::Card => {
			p.str("title").hash(&mut h);
			p.str("name").hash(&mut h);
			p.str("status").hash(&mut h);
			p.str("access").hash(&mut h);
			p.num("took").map(f64::to_bits).hash(&mut h);
			p.num("at").map(f64::to_bits).hash(&mut h);
			fold::Stat::of(doc, block).hash(&mut h);
		},
		_ if part::chat(block) == Some(part::Chat::Note) => block.version().hash(&mut h),
		Kind::Col | Kind::Message if part::reply_shaped(block) => {
			p.num("at").map(f64::to_bits).hash(&mut h);
			fold::Shot::of(doc, block).hash(&mut h);
			for kid in doc.children(block) {
				let thinking = is_thought(kid);
				kid.kind().as_str().hash(&mut h);
				thinking.hash(&mut h);
				if thinking {
					kid.id().hash(&mut h);
					kid.version().hash(&mut h);
				}
			}
		},
		_ => {},
	}
	h.finish()
}

/// Brings `main`'s items ([`Blocks`], the engine's keyed items of `main`)
/// up to date with its blocks; true when its child list was taken anew. A
/// block keeps its laid-out extent by key whatever moves around it; one
/// not laid out yet stands in by its content rows ([`Wraps`]), counted
/// again when its content changes or a `rebuild` (a reflow) rewraps it.
/// Takes every block again after a change to `main`'s child list, else
/// only those stamped since the last call; sets `decor` when a block's
/// [`decor_sig`] changed (or all were taken).
pub(super) fn blocks<A: HasUi>(
	cx: &mut Cx<'_, A>,
	node: &Node,
	rebuild: bool,
	decor: &mut bool,
) -> bool {
	let main = cx.st.regions[0];
	let width = cx.ui.node(main).layout().width;
	let cols = cx.cols(width);
	let doc = cx.doc();
	let ids = node.children();
	let force = cx.st.look.force;
	let line = cx.st.text_line();
	let b = &mut cx.st.transcript.blocks;
	let stamp = |id: &str| doc.get(id).map_or_default(Node::subtree);
	// A new child list (or a redraw of everything) takes every mark again. A
	// document read anew (a remote session's after reconnects) can list other
	// blocks under the same `version`: blocks without a key, which the passes
	// below look up.
	let fresh = force
		|| b.version != node.version()
		|| b.sigs.len() != ids.len()
		|| ((rebuild || b.subtree != node.subtree())
			&& ids.iter().any(|id| !b.keys.contains_key(id)));
	if fresh {
		let mut old = std::mem::take(&mut b.keys);
		b.keys.reserve(ids.len());
		for id in ids {
			let key = old.remove(id).unwrap_or_else(|| {
				b.next_key += 1;
				b.next_key
			});
			b.keys.insert(Arc::clone(id), key);
		}
		let (keys, wraps) = (&b.keys, &mut b.wraps);
		cx.ui
			.sync_items(main, ids.iter().map(|id| (keys[id], stamp(id))), |i, _| {
				wraps.rows(doc, &ids[i], cols).max(ESTIMATE_LINES) * line
			});
		cx.ui.set_items_copied(main, true);
		b.sigs.clear();
		b.prompts.clear();
		for id in ids {
			let block = doc.get(id);
			b.sigs.push(block.map_or_default(|n| decor_sig(doc, n)));
			b.prompts.push(block.is_some_and(is_prompt));
		}
		b.wraps.retain(|id| keys.contains_key(id));
		b.listed.retain(|id| keys.contains_key(id));
		*decor = true;
		b.version = node.version();
	} else if b.subtree != node.subtree() {
		// Stamps only grow: the blocks stamped past the last call are the
		// ones that changed since.
		let seen = b.subtree;
		for (i, id) in ids.iter().enumerate() {
			let Some(block) = doc.get(id).filter(|n| n.subtree() > seen) else {
				continue;
			};
			let wraps = &mut b.wraps;
			cx.ui.restamp_item(main, b.keys[id], block.subtree(), || {
				wraps.rows(doc, id, cols).max(ESTIMATE_LINES) * line
			});
			let sig = decor_sig(doc, block);
			if b.sigs[i] != sig {
				b.sigs[i] = sig;
				*decor = true;
			}
			b.prompts[i] = is_prompt(block);
		}
	}
	if rebuild {
		// Rewrapped: what was never laid out is counted at the new width.
		cx.ui.constrain_items(main, width, line);
		for id in ids {
			let px = b.wraps.rows(doc, id, cols).max(ESTIMATE_LINES) * line;
			cx.ui.set_item_estimate(main, b.keys[id], px);
		}
	}
	b.subtree = node.subtree();
	fresh
}

/// Blocks' content as their wrapped-height estimates count it, by block id:
/// a reflow estimates the blocks never laid out at its new width from
/// these, reading a block's content again only once its `subtree` stamp
/// moved.
#[derive(Default)]
pub struct Wraps(HashMap<Arc<str>, Wrap>);

impl Wraps {
	/// The rows block `id`'s content takes wrapped at `cols` columns,
	/// roughly: the text, terminal lines and diff lines of its subtree. 0
	/// for a block not in `doc`.
	pub(crate) fn rows(&mut self, doc: &Document, id: &Arc<str>, cols: usize) -> f32 {
		let Some(block) = doc.get(id) else {
			return 0.0;
		};
		if let Some(wrap) = self.0.get_mut(&**id) {
			if wrap.stamp != block.subtree() {
				*wrap = Wrap::of(doc, block);
			}
			return wrap.rows(cols);
		}
		let wrap = Wrap::of(doc, block);
		let rows = wrap.rows(cols);
		self.0.insert(Arc::clone(id), wrap);
		rows
	}

	/// Forgets the blocks `keep` turns down.
	pub(crate) fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
		self.0.retain(|id, _| keep(id));
	}
}

/// The rows `node`'s content takes wrapped at `cols` columns, roughly
/// ([`Wraps::rows`] uncached): a nested child's height estimate.
pub fn content_rows(doc: &Document, node: &Node, cols: usize) -> f32 {
	Wrap::of(doc, node).rows(cols)
}

/// One block's content counted for [`Wraps`]: the lines that wrap kept by
/// width, the rest as rows.
struct Wrap {
	/// The block's `subtree` stamp when counted.
	stamp: u64,
	/// Rows at any width an estimate wraps at (at least [`ESTIMATE_COLS`]):
	/// the lines no wider, terminal lines and diff hunk heads.
	fixed: usize,
	/// The cells of each line wider than [`ESTIMATE_COLS`].
	wide:  Vec<u32>,
}

impl Wrap {
	/// Counts `block`'s subtree ([`content_lines`]).
	fn of(doc: &Document, block: &Node) -> Self {
		let mut fixed = 0;
		let mut wide = Vec::new();
		content_lines(doc, block, |cells, filled| {
			if cells > ESTIMATE_COLS {
				wide.push(u32::try_from(cells).unwrap_or(u32::MAX));
			} else if cells > 0 || filled {
				fixed += 1;
			}
		});
		Self { stamp: block.subtree(), fixed, wide }
	}

	/// The rows it takes wrapped at `cols` columns.
	#[expect(clippy::cast_precision_loss, reason = "a row count")]
	fn rows(&self, cols: usize) -> f32 {
		debug_assert!(cols >= ESTIMATE_COLS, "estimates wrap at {ESTIMATE_COLS} columns or more");
		let wrapped: usize = self
			.wide
			.iter()
			.map(|&cells| (cells as usize).div_ceil(cols))
			.sum();
		(self.fixed + wrapped) as f32
	}
}

/// Walks the lines of `block`'s subtree as wrapped-height estimates count
/// them: its texts split at newlines, terminal lines (a row each) and diff
/// lines. `line` takes each line's cells (a wide character, CJK or emoji,
/// takes two) and whether it takes a row even when empty: every line but a
/// text's last.
fn content_lines(doc: &Document, block: &Node, line: impl FnMut(usize, bool)) {
	let mut lines = Lines { col: 0, line };
	let mut stack = vec![block];
	while let Some(node) = stack.pop() {
		match node.prop("text") {
			Some(Value::String(s)) => lines.text(s),
			Some(Value::Array(spans)) => {
				for span in spans {
					let text = match span {
						Value::String(s) => s.as_str(),
						Value::Object(o) => o.get("t").and_then(Value::as_str).unwrap_or_default(),
						_ => "",
					};
					lines.push(text);
				}
				lines.end();
			},
			_ => {},
		}
		if let Some(Value::Array(rows)) = node.prop("lines") {
			for _ in rows {
				(lines.line)(0, true);
			}
		}
		if let Some(Value::Array(hunks)) = node.prop("hunks") {
			// A diff's lines wrap: one row each at least.
			for hunk in hunks {
				(lines.line)(0, true);
				for diff_line in hunk
					.get("lines")
					.and_then(Value::as_array)
					.into_iter()
					.flatten()
				{
					let cells = diff_line
						.as_str()
						.map_or_default(stencil_textbuf::segment::width);
					(lines.line)(cells, true);
				}
			}
		}
		stack.extend(doc.children(node));
	}
}

/// The rows text `s` takes wrapped at `cols` columns, every line at least
/// one (a blank line stands in for the margin between Markdown blocks).
#[expect(clippy::cast_precision_loss, reason = "a row count")]
pub fn text_rows(s: &str, cols: usize) -> f32 {
	let mut rows = 0;
	let line = |cells: usize, filled: bool| {
		let wrapped = cells.div_ceil(cols);
		rows += if filled { wrapped.max(1) } else { wrapped };
	};
	Lines { col: 0, line }.text(s);
	rows as f32
}

/// Splits texts into lines for `line` ([`content_lines`]), the open line
/// carried across the runs of one text.
struct Lines<F> {
	/// Cells on the open line.
	col:  usize,
	/// Takes each line ended: its cells and whether it takes a row even
	/// when empty.
	line: F,
}

impl<F: FnMut(usize, bool)> Lines<F> {
	/// Adds `s` to the open line, ending a line at each newline.
	fn push(&mut self, s: &str) {
		for (i, piece) in s.split('\n').enumerate() {
			if i > 0 {
				(self.line)(self.col, true);
				self.col = 0;
			}
			self.col += stencil_textbuf::segment::width(piece);
		}
	}

	/// Ends the open line, which takes no row when empty.
	fn end(&mut self) {
		(self.line)(self.col, false);
		self.col = 0;
	}

	/// The lines of one text.
	fn text(&mut self, s: &str) {
		self.push(s);
		self.end();
	}
}

/// Mounts `main`'s blocks `wanted` (the engine's window, clamped to the
/// blocks) as its children in order, releasing the blocks leaving it and
/// drawing the ones staying (a block stamped since is patched), and tells
/// the engine ([`stencil_ui::Document::set_mounted_items_held`]). Beyond the
/// window it mounts the blocks the engine holds
/// ([`stencil_ui::Document::held_items`]: a pinned block, and in a copied
/// container those holding the selection's ends), so a selection spanning
/// the transcript keeps only its ends mounted; the text of the blocks
/// between comes from the surface document
/// ([`stencil_ui::Document::set_item_text`]). True when the blocks mounted
/// changed.
pub(super) fn mount_main<A: HasUi>(
	cx: &mut Cx<'_, A>,
	node: &Node,
	m: &mut Mounted,
	wanted: Range<usize>,
) -> bool {
	let main = cx.st.regions[0];
	let ids = node.children();
	let wanted = wanted.start.min(ids.len())..wanted.end.min(ids.len());
	let wanted = paced(cx, wanted);
	// The blocks the engine keeps mounted outside the window, ascending.
	let mut held = cx.ui.held_items(main);
	held.retain(|i| *i < ids.len() && !wanted.contains(i));
	// Their place among the children: before the window when they precede
	// it, after it when they follow.
	let ordered = || {
		held
			.iter()
			.copied()
			.filter(|&i| i < wanted.start)
			.chain(wanted.clone())
			.chain(held.iter().copied().filter(|&i| i >= wanted.end))
	};
	let ordered_len = held.len() + (wanted.end - wanted.start);
	let same = m.kids.len() == ordered_len
		&& m
			.kids
			.iter()
			.zip(ordered())
			.all(|(a, i)| a.as_str() == &*ids[i]);
	if !same {
		let mut prev_kids = std::mem::take(&mut cx.st.transcript.blocks.prev_kids);
		std::mem::swap(&mut prev_kids, &mut m.kids);
		if ordered_len <= 16 {
			for old in &prev_kids {
				if !ordered().any(|i| &*ids[i] == old.as_str()) {
					release(cx.ui, cx.st, cx.surface.doc(), old, node.id());
				}
			}
		} else {
			let mut live = HashSet::with_capacity_and_hasher(ordered_len, Default::default());
			live.extend(ordered().map(|i| &*ids[i]));
			for old in &prev_kids {
				if !live.contains(old.as_str()) {
					release(cx.ui, cx.st, cx.surface.doc(), old, node.id());
				}
			}
		}
		prev_kids.clear();
		cx.st.transcript.blocks.prev_kids = prev_kids;
	}
	let mut order = std::mem::take(&mut cx.st.transcript.blocks.next);
	order.clear();
	order.reserve(ordered_len);
	// What `order` mounts, by block index: held blocks before the window, the
	// window as far as it mounts, held blocks after it.
	let mut mounted = std::mem::take(&mut cx.st.transcript.blocks.mounted);
	mounted.clear();
	let mut held_pairs = std::mem::take(&mut cx.st.transcript.blocks.held);
	held_pairs.clear();
	for i in held.iter().copied().filter(|&i| i < wanted.start) {
		if let Some(el) = mount_block(cx, &ids[i]) {
			order.push(el);
			held_pairs.push((i, el));
			if !same {
				mounted.push(i);
			}
		}
	}
	let first = order.len();
	for i in wanted.clone() {
		let Some(el) = mount_block(cx, &ids[i]) else {
			break;
		};
		order.push(el);
		if !same {
			mounted.push(i);
		}
	}
	let len = order.len() - first;
	for i in held.iter().copied().filter(|&i| i >= wanted.end) {
		if let Some(el) = mount_block(cx, &ids[i]) {
			order.push(el);
			held_pairs.push((i, el));
			if !same {
				mounted.push(i);
			}
		}
	}
	if !same {
		m.kids.clear();
		m.kids.reserve(mounted.len());
		for &i in &mounted {
			m.kids.push(ids[i].to_string());
			if !cx.st.transcript.blocks.listed.contains(&*ids[i]) {
				cx.st.transcript.blocks.listed.insert(Arc::clone(&ids[i]));
			}
		}
	}
	let range = wanted.start..wanted.start + len;
	// The selected blocks the app keeps unmounted: copying takes their text
	// from the surface document instead of mounting every block between a
	// selection's ends.
	let doc = cx.doc();
	for i in cx.ui.missing_item_texts(main) {
		let Some(block) = ids.get(i).and_then(|id| doc.get(id)) else {
			continue;
		};
		let text: Rc<str> = Rc::from(copy_text(doc, block));
		// An md block copies its source in the DOM ([`kinds::md`]): its text
		// is set apart by a blank line like it.
		cx.ui.set_item_text(main, i, text, block.kind() == Kind::Md);
	}
	if order == cx.st.transcript.blocks.order && cx.ui.mounted_items(main) == range {
		cx.st.transcript.blocks.next = order;
		cx.st.transcript.blocks.mounted = mounted;
		cx.st.transcript.blocks.held = held_pairs;
		return false;
	}
	place(cx.ui, main, &order);
	cx.ui
		.set_mounted_items_held(main, range.start, &order[first..first + len], &held_pairs);
	cx.st.transcript.blocks.next = std::mem::replace(&mut cx.st.transcript.blocks.order, order);
	cx.st.transcript.blocks.mounted = mounted;
	cx.st.transcript.blocks.held = held_pairs;
	true
}

/// Mounts or draws block `id` of `main` ([`sync_node`]). A block mounted
/// before scrolls back rather than arriving: `.sf-back` skips its arrival
/// animations, which would fade in every block a scroll remounts.
fn mount_block<A: HasUi>(cx: &mut Cx<'_, A>, id: &Arc<str>) -> Option<NodeId> {
	let back = !cx.st.nodes.contains_key(&**id) && cx.st.transcript.blocks.listed.contains(id);
	let el = sync_node(cx, id)?;
	if back {
		cx.ui.add_class(el, "sf-back");
	}
	Some(el)
}

/// Mounts the visible interval immediately on scroll. Only growing the
/// lookahead spends the remaining frame budget. A first or returning fill
/// is hidden, so its visible blocks use the same budget as its lookahead.
fn paced<A: HasUi>(cx: &mut Cx<'_, A>, wanted: Range<usize>) -> Range<usize> {
	if !(cx.st.transcript.paced && cx.env.visible) {
		return wanted;
	}
	let main = cx.st.regions[0];
	let mounted = cx.ui.mounted_items(main);
	let held = mounted.start.max(wanted.start)..mounted.end.min(wanted.end);
	let missing = wanted.len() - held.len();
	if missing == 0 {
		return wanted;
	}
	let fill = &mut cx.st.transcript.fill;
	if !fill.hidden
		&& (mounted.is_empty() || (cx.st.transcript.back && held.is_empty()))
		&& wanted.len() > FILL_BLOCKS
	{
		tracing::debug!(sf = cx.st.sf, blocks = wanted.len(), "paced fill started");
		cx.ui.add_class(main, "sf-filling");
		fill.hidden = true;
	}
	let frame = Some(cx.ui.frame_count());
	if fill.frame != frame {
		fill.frame = frame;
		fill.left = FILL_BLOCKS;
	}
	if missing <= fill.left {
		fill.left -= missing;
		return wanted;
	}
	let mut window = held.clone();
	if !fill.hidden {
		let visible = cx.ui.visible_items(main);
		let visible = visible.start.max(wanted.start)..visible.end.min(wanted.end);
		if !visible.is_empty() {
			// Keep the mounted overlap too: a provisional layout must not
			// tear down blocks the final layout may put back in sight.
			window = if held.is_empty() {
				visible
			} else {
				held.start.min(visible.start)..held.end.max(visible.end)
			};
			fill.left = fill.left.saturating_sub(window.len() - held.len());
		}
	}
	if window.is_empty() {
		window = wanted.start..wanted.start;
	}
	while fill.left > 0 && window != wanted {
		if window.end < wanted.end {
			window.end += 1;
			fill.left -= 1;
		}
		if fill.left > 0 && window.start > wanted.start {
			window.start -= 1;
			fill.left -= 1;
		}
	}
	window
}

/// Ends the paced first fill ([`Filling`]) once `main` holds every block
/// its window wants and this frame mounted none for it (the measurements
/// of the last it mounted may widen the window): `main` fades in (at once
/// when a hidden sync completed it).
pub(super) fn end_fill<A: HasUi>(cx: &mut Cx<'_, A>) {
	let main = cx.st.regions[0];
	let fill = &mut cx.st.transcript.fill;
	if !fill.hidden {
		return;
	}
	let mounting =
		cx.env.visible && fill.frame == Some(cx.ui.frame_count()) && fill.left < FILL_BLOCKS;
	if mounting || cx.ui.items_pending(main) {
		return;
	}
	fill.hidden = false;
	tracing::debug!(sf = cx.st.sf, blocks = cx.ui.mounted_items(main).len(), "paced fill ended");
	cx.ui.remove_class(main, "sf-filling");
	if !cx.env.visible {
		return;
	}
	cx.ui.animate(
		main,
		frames([Frame::new().set(Property::Opacity, "0"), Frame::new().set(Property::Opacity, "1")]),
		timing(FILL_FADE_MS, stencil_kit::motion::OUT, Fill::None),
	);
}
