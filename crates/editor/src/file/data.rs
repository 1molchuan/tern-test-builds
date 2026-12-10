//! Structured data in the file block: the data views ([`crate::data`]) under
//! the body for the Outline, Form and Packages modes, the location's key
//! crumbs after the file name (the outline's selection, or the caret's
//! place in Source), the format, schema and read-only chips, and what the
//! host pushes for them (what may be fetched, package scripts' runs).

use stencil_data::{Format, Seg, Tree};
use stencil_textbuf::{Selection, Selections};

use super::*;
use crate::data::{DataView, Feed, Net, ScriptState, Show};

/// Source files larger than this (bytes) keep their crumbs to the file
/// name: following the caret would parse them on the UI thread.
const FOLLOW_MAX: usize = 1 << 20;

/// The data views' state the block keeps across mounts: what the host
/// pushed, and the toolbar parts showing the data's place and kind.
pub(super) struct DataState {
	/// What the data views may fetch ([`FileView::set_net`]).
	net:             Net,
	/// The package scripts' runs, by name ([`FileView::set_script`]):
	/// replayed to a data view mounted later.
	script:          Vec<(String, ScriptState)>,
	/// The latest of each kind of [`Feed`] the host pushed
	/// ([`FileView::feed`]): replayed to a data view mounted later.
	feeds:           [Option<Feed>; FEEDS],
	/// A place in the text Source opens at next ([`source_at`]), instead of
	/// the data view's selection.
	pub(super) jump: Option<usize>,
	/// `.ed-keys` in the location: the key crumbs after the file name.
	keys:            NodeId,
	/// The key crumbs shown.
	shown:           Vec<String>,
	/// The key path the crumbs name in Source (a crumb's click goes there).
	path:            Vec<Seg>,
	/// The document version and caret the Source crumbs follow.
	follow:          Option<(u64, usize)>,
	/// `.ed-dchips`: the format, schema or read-only chip.
	chips:           NodeId,
	/// What the chip shows.
	chip:            DataChip,
}

/// What the data chip says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum DataChip {
	/// Nothing (not data, or Hex).
	#[default]
	None,
	/// The syntax (`TOML`, `JSONC`).
	Format(&'static str),
	/// The schema the file follows (its label) and how many problems it
	/// finds.
	Schema(String, usize),
	/// Nothing here edits the file (a lockfile's packages, binary data).
	ReadOnly,
}

impl DataState {
	/// The state of a block whose key crumbs mount in `keys` and chip in
	/// `chips`.
	pub(super) fn new(keys: NodeId, chips: NodeId) -> Self {
		Self {
			net: Net::default(),
			script: Vec::new(),
			feeds: Default::default(),
			jump: None,
			keys,
			shown: Vec::new(),
			path: Vec::new(),
			follow: None,
			chips,
			chip: DataChip::None,
		}
	}
}

/// How many kinds of [`Feed`] a block keeps.
const FEEDS: usize = 4;

/// Where a block keeps the latest `feed` of its kind.
const fn feed_slot(feed: &Feed) -> usize {
	match feed {
		Feed::Rules(_) => 0,
		Feed::Verdict(_) => 1,
		Feed::Runs(_) => 2,
		Feed::Tags(_) => 3,
	}
}

/// Whether `mode` is one the data views show.
pub(super) const fn data_mode(mode: Mode) -> bool {
	matches!(mode, Mode::Outline | Mode::Form | Mode::Packages | Mode::Rules)
}

/// Whether `kind` is structured data (its Source has key crumbs and a
/// format chip).
const fn data_kind(kind: Kind) -> bool {
	matches!(kind, Kind::Data | Kind::Manifest | Kind::Lockfile | Kind::BinaryData)
}

/// A key path step as a crumb: a member's key, a list item's `[i]`.
fn seg_label(seg: &Seg) -> String {
	match seg {
		Seg::Key(name) => name.clone(),
		Seg::Index(i) => format!("[{i}]"),
	}
}

/// The key path of the entry at byte `at` of `tree`.
fn path_at(tree: &Tree, at: usize) -> Vec<Seg> {
	tree.path(tree.at(at))
}

impl FileView {
	/// Says what the data views may fetch and where they cache it (the host
	/// pushes it at bind and when its settings change); shown views take it
	/// at their next [`Self::show`].
	pub fn set_net<A: EditorHost>(&mut self, _ui: &mut Ui<A>, net: Net) {
		self.data.net = net;
	}

	/// Shows package script `script`'s run as the host saw it on the
	/// manifest's form (kept for a form mounted later).
	pub fn set_script<A: EditorHost>(&mut self, ui: &mut Ui<A>, script: &str, state: ScriptState) {
		match self.data.script.iter_mut().find(|(name, _)| name == script) {
			Some((_, shown)) => *shown = state,
			None => self.data.script.push((script.to_owned(), state)),
		}
		if let Some(data) = self.views.data.as_mut() {
			data.set_script(ui, script, state);
		}
	}

	/// Pushes what the host measured or fetched for the file (a rules
	/// census, a checked path's verdict, a workflow's runs, an action's
	/// tags) to its data view, kept for a view mounted later.
	pub fn feed<A: EditorHost>(&mut self, ui: &mut Ui<A>, feed: Feed) {
		let slot = feed_slot(&feed);
		if let Some(data) = self.views.data.as_mut() {
			data.feed(ui, feed.clone());
		}
		self.data.feeds[slot] = Some(feed);
	}

	/// Mounts the data views into the body unless they are there, with the
	/// scripts' runs the host pushed so far.
	pub(super) fn ensure_data<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> &mut DataView {
		let (body, id, waker) = (self.frame.body, self.id, &self.waker);
		let (script, feeds) = (&self.data.script, &self.data.feeds);
		self.views.data.get_or_insert_with(|| {
			let mut data = DataView::mount(ui, body, id, waker);
			for (name, state) in script {
				data.set_script(ui, name, *state);
			}
			for feed in feeds.iter().flatten() {
				data.feed(ui, feed.clone());
			}
			data
		})
	}

	/// Shows `doc` in the data view the mode names, once it loaded, at the
	/// place a mode switch carried over.
	pub(super) fn show_data<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let loaded = self
			.disk
			.shown
			.as_ref()
			.is_none_or(|s| s.load == Load::Ready);
		if !loaded {
			return;
		}
		let path = self.shown_path();
		let pending = self.fed.pending_anchor.take();
		self.ensure_data(ui);
		let Self { views, git, data: state, mode, .. } = self;
		let Some(data) = views.data.as_mut() else {
			return;
		};
		let head = git.bases.as_ref().and_then(|b| b.head.as_ref());
		data.show(ui, doc, &Show { path: &path, mode: *mode, head, net: &state.net });
		if let Some((at, _, sel)) = pending {
			data.reveal(ui, sel.map_or(at, |s| s.head));
		}
	}

	/// Shows a binary data file's `bytes` as a read-only outline.
	pub(super) fn show_data_bytes<A: EditorHost>(&mut self, ui: &mut Ui<A>, bytes: &Arc<[u8]>) {
		let path = self.shown_path();
		self.ensure_data(ui);
		let Self { views, data: state, .. } = self;
		if let Some(data) = views.data.as_mut() {
			let show = Show { path: &path, mode: Mode::Outline, head: None, net: &state.net };
			data.show_bytes(ui, bytes, &show);
		}
	}

	/// The place a switch from a data mode carries to the text view: the
	/// data view's selection (or the place [`source_at`] asked for), its
	/// line a third down the view.
	pub(super) fn data_anchor<A: 'static>(
		&mut self,
		ui: &Ui<A>,
	) -> Option<(usize, f32, Option<Selection>)> {
		let at = self
			.data
			.jump
			.take()
			.or_else(|| self.views.data.as_ref().and_then(DataView::offset))?;
		let body = self.frame.body;
		let y = ui.box_size(body).h / ui.node(body).style().computed.zoom() / 3.0;
		Some((at, y, Some(Selection::caret(at))))
	}

	/// Drops the data view and what the toolbar showed of it (the block
	/// shows another file).
	pub(super) fn reset_data<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		if let Some(data) = self.views.data.take() {
			ui.remove(data.root());
		}
		self.data.script.clear();
		self.data.feeds = Default::default();
		self.data.jump = None;
		self.data.follow = None;
		self.data.path.clear();
		self.set_keys(ui, Vec::new());
		self.set_data_chip(ui, DataChip::None);
	}

	/// Applies the data view's finished background work and syncs the key
	/// crumbs and the chip with it (and, in Source, with the caret).
	pub(super) fn tick_data<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: Option<&Document>) {
		if let Some(data) = self.views.data.as_mut() {
			data.refresh(ui);
		}
		let keys = if data_mode(self.mode) {
			self.data.follow = None;
			self.views.data.as_ref().map_or_default(DataView::crumbs)
		} else if self.mode == Mode::Source && data_kind(self.kind) {
			match self.source_keys(ui, doc) {
				Some(keys) => keys,
				None => return self.sync_data_chip(ui),
			}
		} else {
			self.data.follow = None;
			Vec::new()
		};
		self.set_keys(ui, keys);
		self.sync_data_chip(ui);
	}

	/// The key crumbs of the caret's place in Source (through the data
	/// view's tree, mounted hidden for it once the text loaded; none past
	/// [`FOLLOW_MAX`]); `None` while the caret and the text are where the
	/// crumbs follow already.
	fn source_keys<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: Option<&Document>,
	) -> Option<Vec<String>> {
		let loaded = self
			.disk
			.shown
			.as_ref()
			.is_none_or(|s| s.load == Load::Ready);
		if self.views.data.is_none()
			&& loaded
			&& self.views.code.is_some()
			&& doc.is_some_and(|d| d.text.len() <= FOLLOW_MAX)
		{
			let root = self.ensure_data(ui).root();
			ui.add_class(root, "ed-off");
		}
		let (Some(doc), Some(code), Some(data)) =
			(doc, self.views.code.as_ref(), self.views.data.as_mut())
		else {
			self.data.follow = None;
			self.data.path.clear();
			return Some(Vec::new());
		};
		let at = code.selections().primary().head;
		if self.data.follow == Some((doc.version, at)) {
			return None;
		}
		self.data.follow = Some((doc.version, at));
		self.data.path = if doc.text.len() > FOLLOW_MAX {
			Vec::new()
		} else {
			path_at(data.tree(doc), at)
		};
		Some(self.data.path.iter().map(seg_label).collect())
	}

	/// Shows `keys` as the location's key crumbs, the last the current one.
	fn set_keys<A: EditorHost>(&mut self, ui: &mut Ui<A>, keys: Vec<String>) {
		if self.data.shown == keys {
			return;
		}
		let id = self.id;
		ui.clear_children(self.data.keys);
		let n = keys.len();
		for (i, key) in keys.iter().enumerate() {
			let r = ui!(ui, self.data.keys =>
				<span class="ed-step ed-kstep">
					<i:chev-r class="ed-sep"/>
					<button ref=crumb class="ed-crumb ed-key"
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| key_crumb(app, id, i)}>
						{key.clone()}
					</button>
				</span>
			);
			if i + 1 == n {
				ui.add_class(r.crumb, "cur");
				ui.set_attr(r.crumb, "aria-current", "location");
			}
		}
		self.data.shown = keys;
		self.head.fitting.widths = None;
	}

	/// Syncs the chip with the kind, mode and the data view's format and
	/// schema: read-only for a lockfile's packages and binary data, else
	/// the schema when the file follows one, else the syntax.
	fn sync_data_chip<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let chip = if !data_kind(self.kind) || !(data_mode(self.mode) || self.mode == Mode::Source) {
			DataChip::None
		} else if self.kind == Kind::BinaryData || self.mode == Mode::Packages {
			DataChip::ReadOnly
		} else if let Some((name, problems)) =
			self.views.data.as_ref().and_then(DataView::schema_chip)
		{
			DataChip::Schema(name, problems)
		} else {
			let format = self
				.views
				.data
				.as_ref()
				.and_then(DataView::format)
				.or_else(|| {
					self
						.disk
						.shown
						.as_ref()
						.and_then(|s| Format::from_path(Path::new(&s.path)))
				});
			format.map_or(DataChip::None, |f| DataChip::Format(f.name()))
		};
		self.set_data_chip(ui, chip);
	}

	/// Shows `chip` in `.ed-dchips`.
	fn set_data_chip<A: 'static>(&mut self, ui: &mut Ui<A>, chip: DataChip) {
		if self.data.chip == chip {
			return;
		}
		ui.clear_children(self.data.chips);
		let at = self.data.chips;
		match &chip {
			DataChip::None => {},
			DataChip::Format(name) => {
				Chip::default()
					.class("ed-chip")
					.label(*name)
					.title(tr!("file_data.format_hint", format = *name))
					.mount(ui, at);
			},
			DataChip::Schema(name, 0) => {
				let chip = Chip::default()
					.class("ed-chip")
					.tone(ChipTone::Success)
					.icon(Icon::Check)
					.label(name.clone())
					.title(tr!("file_data.schema_hint", schema = name.as_str()))
					.mount(ui, at)
					.root;
				ui.add_class(chip, "schema");
			},
			DataChip::Schema(name, n) => {
				let chip = Chip::default()
					.class("ed-chip")
					.tone(ChipTone::Warning)
					.label(tr!("file_data.schema_problems", schema = name.as_str(), count = *n))
					.title(tr!("file_data.schema_hint", schema = name.as_str()))
					.mount(ui, at)
					.root;
				ui.add_class(chip, "schema");
			},
			DataChip::ReadOnly => {
				Chip::default()
					.class("ed-chip")
					.icon(Icon::Lock)
					.label(tr!("file_data.read_only"))
					.title(tr!("file_data.read_only_hint"))
					.mount(ui, at);
			},
		}
		self.data.chip = chip;
		self.head.fitting.widths = None;
	}

	/// Goes to the entry key crumb `i` names: the data view selects it; in
	/// Source the caret moves to its key.
	fn reveal_key<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: Option<&Document>, i: usize) {
		let Some(doc) = doc else {
			return;
		};
		if data_mode(self.mode) {
			// A rules file's lines and a justfile's recipes have no key
			// tree to walk: a crumb goes back to the selection.
			if !data_kind(self.kind) {
				if let Some(data) = self.views.data.as_mut() {
					if let Some(at) = data.offset() {
						data.reveal(ui, at);
					}
					data.focus(ui);
				}
				return;
			}
			let n = self.data.shown.len();
			let Some(data) = self.views.data.as_mut() else {
				return;
			};
			let Some(at) = data.offset() else {
				return;
			};
			let path = path_at(data.tree(doc), at);
			// Crumbs one per step (the outline and the form); a lockfile's
			// package names no path in the text.
			if path.len() == n && i < n {
				data.reveal_path(ui, &path[..=i]);
				data.focus(ui);
			}
			return;
		}
		if self.mode != Mode::Source || i >= self.data.path.len() {
			return;
		}
		let (Some(data), Some(code)) = (self.views.data.as_mut(), self.views.code.as_mut()) else {
			return;
		};
		let tree = data.tree(doc);
		let Some(node) = tree.find(&self.data.path[..=i]) else {
			return;
		};
		let node = tree.node(node);
		let at = node.key.as_ref().map_or(node.span.start, |k| k.span.start);
		code.set_selections(ui, doc, Selections::single(Selection::caret(at)));
		code.reveal(ui, doc, at, true);
		code.focus(ui);
	}

	/// The data modes' facts: how the file is stored when it is not the
	/// usual UTF-8 with LF endings (the place is in the key crumbs).
	pub(super) fn data_summary(&self) -> Option<String> {
		self.views.data.as_ref()?;
		let status = self.disk.shown.as_ref()?;
		let parts: Vec<&str> = [&status.encoding, &status.eol]
			.into_iter()
			.flatten()
			.map(String::as_str)
			.filter(|p| !matches!(*p, "UTF-8" | "LF"))
			.collect();
		Some(parts.join(" · "))
	}
}

/// A key crumb's click: block `id` goes to the entry crumb `i` names.
fn key_crumb<A: EditorHost>(app: &mut A, id: u64, i: usize) {
	{
		let Some(EditorMut { ui, view, doc }) = app.editor(id) else {
			return;
		};
		view.reveal_key(ui, doc.as_deref(), i);
	}
	app.selection_changed(id);
}

/// Shows block `id`'s text in Source with the caret at byte `offset`, in
/// view: an outline's broken-source ribbon's Go to line.
pub fn source_at<A: EditorHost>(app: &mut A, id: u64, offset: usize) {
	let switch = {
		let Some(EditorMut { ui, view, doc }) = app.editor(id) else {
			return;
		};
		if view.mode == Mode::Source {
			if let (Some(doc), Some(code)) = (doc.as_deref(), view.views.code.as_mut()) {
				let at = offset.min(doc.text.len());
				code.set_selections(ui, doc, Selections::single(Selection::caret(at)));
				code.reveal(ui, doc, at, true);
				code.focus(ui);
			}
			false
		} else {
			view.data.jump = Some(offset);
			true
		}
	};
	if switch {
		app.mode(id, Mode::Source);
		// A host that did not switch leaves no place waiting.
		if let Some(EditorMut { view, .. }) = app.editor(id) {
			view.data.jump = None;
		}
	} else {
		app.selection_changed(id);
	}
}
