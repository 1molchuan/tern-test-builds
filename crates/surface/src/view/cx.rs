//! [`Cx`]: what a sync's kinds draw with.

use super::*;

impl<'a, A: HasUi> Cx<'a, A> {
	/// The document (borrowed from the surface, not from the context, so
	/// nodes stay usable while the context mutates the DOM).
	pub const fn doc(&self) -> &'a Document {
		self.surface.doc()
	}

	/// Draws (mounts or patches) node `id` and returns its element; `None`
	/// when the document has no such node. Kinds that own their children
	/// call this for each child they place and list the placed ids in their
	/// [`Mounted::kids`].
	pub fn child(&mut self, id: &str) -> Option<NodeId> {
		sync_node(self, id)
	}

	/// Draws children `ids` into `slot`, in order, and returns the ids drawn
	/// (unknown ones are skipped). `slot` holds nothing else: whatever else is
	/// in it is detached, and a child shown elsewhere ([`port`]) stays there.
	/// Kinds that own their children add the result to [`Mounted::kids`].
	pub fn place_children<S: AsRef<str>>(&mut self, slot: NodeId, ids: &[S]) -> Vec<String> {
		let mut placed = Vec::new();
		self.place_children_into(slot, ids, &mut placed);
		placed
	}

	/// Draws children into a slot, reusing the mounted id list.
	pub(crate) fn place_children_into<S: AsRef<str>>(
		&mut self,
		slot: NodeId,
		ids: &[S],
		placed: &mut Vec<String>,
	) {
		placed.reserve(ids.len().saturating_sub(placed.len()));
		let mut n = 0;
		for id in ids {
			let id = id.as_ref();
			if sync_node(self, id).is_none() {
				continue;
			}
			match placed.get_mut(n) {
				Some(old) if old != id => {
					old.clear();
					old.push_str(id);
				},
				Some(_) => {},
				None => placed.push(id.to_owned()),
			}
			n += 1;
		}
		placed.truncate(n);
		walk::place_mounted(self.ui, self.st, slot, placed);
	}

	/// Removes node `id`'s element and forgets it and its drawn
	/// descendants.
	pub fn drop_node(&mut self, id: &str) {
		drop_node(self.ui, self.st, self.surface.doc(), id);
	}

	/// Queues a TSP event.
	pub fn event(&mut self, value: Value) {
		self.st.event(value);
	}

	/// Queues text a field kept for the program ([`Output::Typed`]).
	pub fn typed(&mut self, text: String) {
		self.st.out.push(Output::Typed(text));
	}

	/// Subscribes `f` to `kind` on `el`; it gets the view state and the DOM.
	pub fn on(
		&mut self,
		el: NodeId,
		kind: EventKind,
		f: impl Fn(&mut State, &mut Ui<A>, &mut Event) + 'static,
	) {
		let h = self.handler(f);
		self.ui.on(el, kind, h);
	}

	/// [`Self::on`] in the capture phase: `f` runs before `el`'s own
	/// handlers, which an `ev.stop()` in it skips.
	pub fn on_capture(
		&mut self,
		el: NodeId,
		kind: EventKind,
		f: impl Fn(&mut State, &mut Ui<A>, &mut Event) + 'static,
	) {
		let h = self.handler(f);
		self.ui.on_capture(el, kind, h);
	}

	/// `f` as a DOM handler with the view state, failing the view on a panic.
	fn handler(
		&self,
		f: impl Fn(&mut State, &mut Ui<A>, &mut Event) + 'static,
	) -> impl Fn(&mut A, &mut Event) + 'static {
		let rc = Rc::clone(self.rc);
		move |app: &mut A, ev| {
			let Ok(mut st) = rc.try_borrow_mut() else {
				return;
			};
			if !matches!(st.fault, Fault::None) {
				return;
			}
			// The view fails at its next entry point, which a frame runs.
			if let Err(why) = catch(|| f(&mut st, app.ui(), ev)) {
				st.fault = Fault::Pending(why);
				let ui = app.ui();
				let now = ui.now;
				ui.wake_at(now);
			}
		}
	}

	/// The text columns `width` px holds at the terminal's cell width, for
	/// wrapped-height estimates ([`Wraps`], [`text_rows`]): at least
	/// [`ESTIMATE_COLS`]; the viewport's width stands in before layout, and
	/// without a cell nothing wraps.
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a column count")]
	pub(crate) fn cols(&self, width: f32) -> usize {
		let width = if width > 0.0 {
			width
		} else {
			self.ui.viewport.w
		};
		if width > 0.0 && self.env.cell.w > 0.0 {
			((width / self.env.cell.w) as usize).max(ESTIMATE_COLS)
		} else {
			usize::MAX
		}
	}

	/// The disclosure `node` sits in: its nearest collapsible card,
	/// section or tool ancestor; `None` outside any.
	pub fn disclosure(&self, node: &Node) -> Option<&'a Node> {
		let doc = self.doc();
		let mut at = node.parent().and_then(|p| doc.get(p));
		while let Some(n) = at {
			if matches!(n.kind(), Kind::Card | Kind::Section | Kind::Tool)
				&& Props(n.props()).flag("collapsible")
			{
				return Some(n);
			}
			at = n.parent().and_then(|p| doc.get(p));
		}
		None
	}

	/// Whether `node`'s disclosure ([`Self::disclosure`]) is open: its own
	/// previews give way then (a `preview` applies while collapsed).
	pub fn opened(&self, node: &Node) -> bool {
		self.disclosure(node).is_some_and(|d| !self.collapsed(d))
	}

	/// The id of `node`'s disclosure ([`Self::disclosure`]) while it is
	/// folded: a preview's button opens it ([`State::toggle`]) rather than
	/// expanding only its own block.
	pub fn folded(&self, node: &Node) -> Option<String> {
		self
			.disclosure(node)
			.filter(|d| self.collapsed(d))
			.map(|d| d.id().to_owned())
	}

	/// Whether node `id`'s card, section or tool is collapsed: the local state
	/// by sibling-scoped `key` (else id) when toggled, else the `collapsed`
	/// prop; never for a thought [`Self::held_open`].
	pub fn collapsed(&self, node: &Node) -> bool {
		if self.held_open(node) {
			return false;
		}
		let p = Props(node.props());
		self
			.st
			.local
			.collapsed
			.get(&local_key(node))
			.copied()
			.unwrap_or_else(|| p.flag("collapsed"))
	}

	/// Whether `node` is a thought section ([`is_thought`]) with
	/// [`Env::expand_thoughts`] on: it stays open and offers no toggle. Not a
	/// thought the program sends folded while it streams: omp folds a live
	/// one only when its thinking is hidden (Ctrl+T), which Tern's setting
	/// must not undo.
	pub fn held_open(&self, node: &Node) -> bool {
		self.env.expand_thoughts
			&& node.kind() == Kind::Section
			&& is_thought(node)
			&& !hidden_thought(node)
	}
}
