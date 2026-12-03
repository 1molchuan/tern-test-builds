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
	let doc = cx.doc();
	let Some(node) = doc.get(id) else {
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
			cx.st.transcript.fold_index = fold::Index::default();
			cx.st.transcript.fold_motion.clear_pending();
			cx.st.transcript.fold_scan = fold::Scan::default();
			cx.st.transcript.fold_touched.clear();
			cx.st.transcript.rail_seats.clear();
			cx.st.transcript.thoughts.clear();
			cx.st.transcript.blocks = Blocks::new();
			cx.st.transcript.fill = Filling::default();
			cx.ui.remove_class(el, "sf-filling");
			cx.ui.clear_items(el);
		}
		return true;
	};
	let (key, mut m) = cx
		.st
		.nodes
		.remove_entry(id)
		.unwrap_or_else(|| (id.to_owned(), Mounted::new(node, el)));
	let force = cx.st.look.force;
	let stale = force || m.subtree != node.subtree();
	if m.version != node.version() || force {
		let p = Props(node.props());
		set_attr_opt(cx.ui, el, "data-role", p.str("role"));
	}
	if id != "main" {
		reconcile(cx, node, &mut m, el);
		m.version = node.version();
		m.subtree = node.subtree();
		cx.st.nodes.insert(key, m);
		return true;
	}
	let b = &cx.st.transcript.blocks;
	let mut decor = b.dirty_from.is_some();
	// A window-only update can use the existing item model and estimates.
	let fresh = (reflow
		|| force
		|| b.version == u64::MAX
		|| b.version != node.version()
		|| b.subtree != node.subtree()
		|| b.restored != doc.restored()
		|| b.sigs.len() != node.children().len())
		&& blocks(cx, node, reflow, &mut decor);
	// Find the work fold's runs before the window mounts, so a block of a
	// folded step takes no room and mounts as a lightweight stub.
	if decor {
		fold::rescan(cx, node);
	}
	// A new child list leaves the engine's window as of the old one: the
	// blocks mounted, followed to where they are now, stay until the next
	// layout says what it wants.
	let wanted = if fresh {
		cx.ui.mounted_items(el)
	} else {
		cx.ui.wanted_items(el)
	};
	let unfolded = std::mem::take(&mut cx.st.transcript.blocks.unfolded);
	let mut changed = Vec::new();
	// A reflow can update estimates without changing the last layout's
	// window, held items or copied selection yet.
	let mount = !reflow || stale || fresh || decor || unfolded || cx.ui.items_pending(el);
	let mounted = mount && mount_main(cx, node, &mut m, wanted, &mut changed);
	m.version = node.version();
	m.subtree = node.subtree();
	cx.st.nodes.insert(key, m);
	// Blocks mounted, unmounted or drawn anew take the marks again; the
	// runs and chains are found again only when what they read changed.
	if decor || mounted || unfolded || force {
		fold::sync(cx, el, &changed, unfolded);
		thoughts::sync(cx, node, decor);
	}
	stale || mounted || unfolded
}

impl Blocks {
	/// Updates `id`'s folded status in `region`'s virtual item model and
	/// records whether `mount_block` may stand it in with a stub.
	pub(crate) fn fold_block<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		region: NodeId,
		id: &str,
		folded: bool,
	) {
		if let Some(&key) = self.keys.get(id) {
			ui.set_item_boxless(region, key, folded);
		}
		if folded {
			let id = self
				.keys
				.get_key_value(id)
				.map_or_else(|| Arc::from(id), |(k, _)| Arc::clone(k));
			self.folded.insert(id);
		} else if self.folded.remove(id) {
			self.unfolded = true;
		}
	}
}

impl State {
	/// Has `main`'s block `id` stand in, until laid out, as the work fold
	/// ([`crate::fold`]) shows it: `folded`, without a box (`.sf-folded`),
	/// so a run folded away takes no room before its blocks mount
	/// ([`stencil_ui::Document::set_item_boxless`]).
	pub(crate) fn fold_block<A: 'static>(&mut self, ui: &mut Ui<A>, id: &str, folded: bool) {
		self
			.transcript
			.blocks
			.fold_block(ui, self.regions[0], id, folded);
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
/// note's props (a Spotlight figure); a reply's `interrupted`, its children's
/// kinds, whether they think or stream, and the thinking ones' props. Text
/// streaming into a message, or arguments into a tool, leaves it be: a tool's
/// line reads them again once the next block arrives or it settles.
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
			p.flag("interrupted").hash(&mut h);
			fold::Shot::of(doc, block).hash(&mut h);
			for kid in doc.children(block) {
				let thinking = is_thought(kid);
				kid.kind().as_str().hash(&mut h);
				thinking.hash(&mut h);
				Props(kid.props()).flag("stream").hash(&mut h);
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
/// Updates the child list as needed and recalculates [`decor_sig`] only
/// where stamps are new or cannot be compared. Sets `decor` when the fold
/// has not yet read a child-list or signature change.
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
	// A document read anew can list other blocks under the same version
	// (after a remote reconnect), so don't compare stamps in that case.
	let reset = force
		|| b.version == u64::MAX
		|| b.restored != doc.restored()
		|| b.subtree > node.subtree()
		|| (b.version == node.version()
			&& (b.sigs.len() != ids.len()
				|| ((rebuild || b.subtree != node.subtree())
					&& ids.iter().any(|id| !b.keys.contains_key(id)))));
	let fresh = reset || b.version != node.version();
	let mut dirty = b.dirty_from;
	let mut stale = b.stale_from;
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
		if reset {
			dirty = Some(0);
		} else if ids.len() < b.sigs.len() {
			// A removed tail differs just past the last remaining child.
			dirty = Some(dirty.map_or(ids.len(), |old| old.min(ids.len())));
		}
		b.prompts.reset(ids.len());
		let seen = b.subtree;
		for (i, id) in ids.iter().enumerate() {
			let block = doc.get(id);
			let restamped = block.is_some_and(|n| n.subtree() > seen);
			if restamped {
				stale = Some(stale.map_or(i, |old| old.min(i)));
			}
			let changed = if let Some((index, sig)) = b.sigs.get_mut(id) {
				let next = if reset || restamped {
					block.map_or_default(|n| decor_sig(doc, n))
				} else {
					*sig
				};
				let changed = *index != i || *sig != next;
				*index = i;
				*sig = next;
				changed
			} else {
				stale = Some(stale.map_or(i, |old| old.min(i)));
				let sig = block.map_or_default(|n| decor_sig(doc, n));
				b.sigs.insert(Arc::clone(id), (i, sig));
				true
			};
			if changed {
				dirty = Some(dirty.map_or(i, |old| old.min(i)));
			}
			if block.is_some_and(is_prompt) {
				b.prompts.push(i);
			}
		}
		for id in old.keys() {
			b.sigs.remove(id);
		}
		b.wraps.retain(|id| keys.contains_key(id));
		b.listed.retain(|id| keys.contains_key(id));
		b.folded.retain(|id| keys.contains_key(id));
		b.version = node.version();
		b.restored = doc.restored();
	} else if b.subtree != node.subtree() {
		// Stamps only grow: the blocks stamped past the last call are the
		// ones that changed since.
		let seen = b.subtree;
		for (i, id) in ids.iter().enumerate() {
			let Some(block) = doc.get(id).filter(|n| n.subtree() > seen) else {
				continue;
			};
			stale = Some(stale.map_or(i, |old| old.min(i)));
			let wraps = &mut b.wraps;
			cx.ui.restamp_item(main, b.keys[id], block.subtree(), || {
				wraps.rows(doc, id, cols).max(ESTIMATE_LINES) * line
			});
			let sig = decor_sig(doc, block);
			let (_, old_sig) = b.sigs.get_mut(id).expect("current block has a signature");
			if *old_sig != sig {
				*old_sig = sig;
				dirty = Some(dirty.map_or(i, |old| old.min(i)));
			}
			b.prompts.restamped(i, is_prompt(block));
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
	b.dirty_from = dirty;
	b.stale_from = stale;
	*decor = dirty.is_some();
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
/// changed. `changed` collects mounts, releases, hydrations and blocks
/// whose decorations may have moved relative to them.
pub(super) fn mount_main<A: HasUi>(
	cx: &mut Cx<'_, A>,
	node: &Node,
	m: &mut Mounted,
	wanted: Range<usize>,
	changed: &mut Vec<String>,
) -> bool {
	let main = cx.st.regions[0];
	let ids = node.children();
	let wanted = wanted.start.min(ids.len())..wanted.end.min(ids.len());
	let wanted = paced(cx, wanted, ids);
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
		let live: Option<HashSet<&str>> =
			(ordered_len > 16).then(|| ordered().map(|i| &*ids[i]).collect());
		#[expect(clippy::iter_with_drain, reason = "the emptied list is kept as `prev_kids`")]
		for old in prev_kids.drain(..) {
			let kept = live.as_ref().map_or_else(
				|| ordered().any(|i| &*ids[i] == old.as_str()),
				|live| live.contains(old.as_str()),
			);
			if !kept {
				release(cx.ui, cx.st, cx.surface.doc(), &old, node.id());
				changed.push(old);
			}
		}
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
	let mut hydrated = false;
	let mut mount = |i: usize| {
		let id = &ids[i];
		let (el, was_stub) = mount_block(cx, id)?;
		if was_stub {
			hydrated = true;
			changed.push(id.to_string());
		}
		Some(el)
	};
	for i in held.iter().copied().filter(|&i| i < wanted.start) {
		if let Some(el) = mount(i) {
			order.push(el);
			held_pairs.push((i, el));
			if !same {
				mounted.push(i);
			}
		}
	}
	let first = order.len();
	for i in wanted.clone() {
		let Some(el) = mount(i) else {
			break;
		};
		order.push(el);
		if !same {
			mounted.push(i);
		}
	}
	let len = order.len() - first;
	for i in held.iter().copied().filter(|&i| i >= wanted.end) {
		if let Some(el) = mount(i) {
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
		return hydrated;
	}
	let prev = &cx.st.transcript.blocks.order;
	if order != *prev {
		let live: Option<HashSet<NodeId>> =
			(order.len() > 16).then(|| order.iter().copied().collect());
		let mut kept = prev
			.iter()
			.copied()
			.filter(|el| {
				live
					.as_ref()
					.map_or_else(|| order.contains(el), |live| live.contains(el))
			})
			.peekable();
		let mut inserted = false;
		for (id, &el) in m.kids.iter().zip(&order) {
			let same = kept.next_if(|&old| old == el).is_some();
			// `place` inserts before the next block, after any decorations
			// preceding it. That block must reseat them too.
			if !same || inserted {
				changed.push(id.clone());
			}
			inserted = !same;
		}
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
/// animations, which would fade in every block a scroll remounts. The
/// second result reports whether an existing stub was hydrated.
fn mount_block<A: HasUi>(cx: &mut Cx<'_, A>, id: &Arc<str>) -> Option<(NodeId, bool)> {
	// A block of a folded step mounts as a lightweight stub (its whole tree
	// is hidden anyway) or keeps the stub it has; `sync_node` hydrates it in
	// place when the fold opens.
	if cx.st.transcript.blocks.folded.contains(&**id) {
		if let Some(m) = cx.st.nodes.get_mut(&**id) {
			m.drawn = cx.st.walk.pass;
			return Some((m.el, false));
		}
		if cx.st.walk.orphans.contains_key(&**id) {
			return sync_node(cx, id).map(|el| (el, false));
		}
		let node = cx.doc().get(id)?;
		let el = cx.ui.create(kinds::tag(node));
		cx.ui.add_class(el, "sf");
		cx.ui.add_class(el, "sf-work");
		cx.ui.add_class(el, "sf-folded");
		cx.ui.set_attr(el, "data-id", id.to_string());
		let mut m = Mounted::new(node, el);
		m.folded_stub = true;
		m.drawn = cx.st.walk.pass;
		cx.st.nodes.insert(id.to_string(), m);
		return Some((el, false));
	}
	let prior = cx.st.nodes.get(&**id);
	let was_stub = prior.is_some_and(|m| m.folded_stub);
	let back = prior.is_none() && cx.st.transcript.blocks.listed.contains(id);
	let el = sync_node(cx, id)?;
	if back {
		cx.ui.add_class(el, "sf-back");
	}
	Some((el, was_stub))
}

/// The most visible real (unfolded) blocks a first or returning fill mounts
/// at once: up to a screenful shows on the first frame instead of hiding
/// until the whole lookahead fills.
const VISIBLE_MOUNT: usize = 12;

/// Mounts the blocks the clip shows at once, then grows the window over the
/// remaining frame budget. A first or returning fill hides its region only
/// until the visible blocks are in; the lookahead follows over the next
/// frames. A folded block costs no budget: it mounts as a stub, so a long
/// folded transcript fills in one layout.
fn paced<A: HasUi>(cx: &mut Cx<'_, A>, wanted: Range<usize>, ids: &[Arc<str>]) -> Range<usize> {
	if !(cx.st.transcript.paced && cx.env.visible) {
		return wanted;
	}
	let main = cx.st.regions[0];
	let folded = &cx.st.transcript.blocks.folded;
	let is_free = |i: usize| folded.contains(&*ids[i]);
	let mounted = cx.ui.mounted_items(main);
	let held = mounted.start.max(wanted.start)..mounted.end.min(wanted.end);
	// What the window wants beyond what it holds, budgeted: a folded block
	// is free.
	let charged = wanted
		.clone()
		.filter(|i| !held.contains(i) && !is_free(*i))
		.count();
	if charged == 0 {
		return wanted;
	}
	// What the clip shows, clamped to the window.
	let visible = cx.ui.visible_items(main);
	let visible = visible.start.max(wanted.start)..visible.end.min(wanted.end);
	// A chat is read from its bottom: reach its end first when that is
	// nearer the window's end than its start.
	let from_bottom =
		visible.is_empty() || (wanted.end - visible.end) <= (visible.start - wanted.start);
	// Up to a screenful of visible real blocks mounts at once, so the pane's
	// content shows on the first frame.
	let visible_real = visible
		.clone()
		.filter(|i| !held.contains(i) && !is_free(*i))
		.count();
	let immediate = !visible.is_empty() && visible_real <= VISIBLE_MOUNT;
	let fill = &mut cx.st.transcript.fill;
	if !fill.hidden
		&& !immediate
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
	if charged <= fill.left {
		fill.left -= charged;
		return wanted;
	}
	let mut window = if immediate {
		// The visible blocks and the mounted overlap mount at once.
		let window = if held.is_empty() {
			visible.clone()
		} else if held.start <= visible.end && visible.start <= held.end {
			held.start.min(visible.start)..held.end.max(visible.end)
		} else {
			visible.clone()
		};
		let spent = window
			.clone()
			.filter(|i| !held.contains(i) && !is_free(*i))
			.count();
		fill.left = fill.left.saturating_sub(spent);
		if window.start <= visible.start && window.end >= visible.end {
			// The visible part is whole: show the pane now; its lookahead
			// mounts over the frames after.
			fill.hidden = false;
			cx.ui.remove_class(main, "sf-filling");
		}
		// A first or returning fill shows its pane before its lookahead.
		if mounted.is_empty() || cx.st.transcript.back {
			return window;
		}
		window
	} else if !held.is_empty() {
		held
	} else {
		// Grow from the visible edge, upward for a chat (from the window's
		// own end before a first layout).
		let at = if visible.is_empty() {
			if from_bottom {
				wanted.end
			} else {
				wanted.start
			}
		} else if from_bottom {
			visible.end
		} else {
			visible.start
		};
		at..at
	};
	// Reach into the window on the remaining budget, from the bottom up for
	// a chat; a folded block charges nothing.
	while fill.left > 0 && window != wanted {
		if !grow(&mut window, &wanted, from_bottom, fill, &is_free) {
			break;
		}
	}
	window
}

/// Grows `window` one block toward `bound`: up from its start first when
/// `from_bottom` (a chat), else down from its end; a folded block charges no
/// budget. False when `window` already reaches `bound`.
fn grow(
	window: &mut Range<usize>,
	bound: &Range<usize>,
	from_bottom: bool,
	fill: &mut Filling,
	is_free: &dyn Fn(usize) -> bool,
) -> bool {
	let (at_end, idx) = if from_bottom {
		if window.start > bound.start {
			(false, window.start - 1)
		} else if window.end < bound.end {
			(true, window.end)
		} else {
			return false;
		}
	} else if window.end < bound.end {
		(true, window.end)
	} else if window.start > bound.start {
		(false, window.start - 1)
	} else {
		return false;
	};
	if !is_free(idx) {
		fill.left -= 1;
	}
	if at_end {
		window.end += 1;
	} else {
		window.start -= 1;
	}
	true
}

/// Ends the paced first fill ([`Filling`]) once the visible blocks are in and
/// this frame mounted none for it (the measurements of the last it mounted
/// may widen the window): `main` fades in (at once when a hidden sync
/// completed it). The off-screen lookahead may still be filling.
pub(super) fn end_fill<A: HasUi>(cx: &mut Cx<'_, A>) {
	let main = cx.st.regions[0];
	let fill = &mut cx.st.transcript.fill;
	if !fill.hidden {
		return;
	}
	let mounting =
		cx.env.visible && fill.frame == Some(cx.ui.frame_count()) && fill.left < FILL_BLOCKS;
	if mounting {
		return;
	}
	// Reveal as soon as the visible blocks are mounted, not when the whole
	// off-screen lookahead is: the pane shows its content first.
	let visible = cx.ui.visible_items(main);
	let mounted = cx.ui.mounted_items(main);
	let visible_ready =
		visible.is_empty() || (mounted.start <= visible.start && mounted.end >= visible.end);
	if !visible_ready {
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
