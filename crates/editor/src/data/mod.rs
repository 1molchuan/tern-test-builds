//! Structured data in the file view (`.ed-data`): a data file's outline
//! ([`outline`]), a package manifest's form ([`form`]) and a lockfile's
//! package explorer ([`lock`]), over one parse of the document.
//!
//! Every edit is an [`stencil_data::Op`] turned into splices and applied
//! with [`crate::host::apply_edit`]: the text stays the source of truth, one
//! undo history serves every mode.
//!
//! The parse is cached by document version: text under [`SYNC_PARSE`]
//! parses on the UI thread as it is shown, bigger text off it (the outline
//! shows its loading state, or the last tree, until it lands). Event
//! handlers always get the tree of the current text ([`DataView::tree`]).

pub mod form;
pub mod just;
pub mod lock;
pub mod outline;

use std::{
	path::{Path, PathBuf},
	sync::Arc,
};

use flume::{Receiver, TryRecvError};
use stencil_code::{Document, Mode};
use stencil_data::{Format, Node, Seg, Tree, Value};
use stencil_textbuf::Rope;
use stencil_thread::Wake;
use stencil_ui::{NodeId as El, Ui, ui};

use crate::EditorHost;

/// Text up to this many bytes parses on the UI thread.
pub const SYNC_PARSE: usize = 256 * 1024;

/// What the data views may fetch and where they keep it
/// ([`crate::FileView::set_net`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Net {
	/// Registries and schema catalogs may be asked (off in headless
	/// sessions and when the user turned online lookups off).
	pub online: bool,
	/// The folder fetched schemas and registry answers are cached in
	/// (`None`: nothing is fetched, cached or not).
	pub cache:  Option<PathBuf>,
}

/// A package script's run as the host saw it
/// ([`crate::FileView::set_script`]); times are the app clock (ms).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScriptState {
	/// Not run here.
	Idle,
	/// Running in a pane since `since`.
	Running {
		/// When it started.
		since: f64,
	},
	/// Exited 0 at `at`.
	Passed {
		/// When it ended.
		at: f64,
	},
	/// Exited non-zero at `at`.
	Failed {
		/// When it ended.
		at: f64,
	},
}

/// What [`DataView::show`] shows.
#[derive(Clone, Copy, Debug)]
pub struct Show<'a> {
	/// The file's path (its format and recipe come from its name).
	pub path: &'a str,
	/// Outline, Form or Packages.
	pub mode: Mode,
	/// The file as committed at `HEAD` (a lockfile's "Since HEAD").
	pub head: Option<&'a Rope>,
	/// What may be fetched.
	pub net:  &'a Net,
}

/// One parse: the text and its tree.
#[derive(Clone, Debug)]
pub struct Parsed {
	/// The document version parsed (`u64::MAX` for decoded bytes).
	pub version: u64,
	/// The text (empty for binary files: spans index their bytes).
	pub text:    Arc<str>,
	/// Its tree.
	pub tree:    Arc<Tree>,
}

impl Parsed {
	/// Parses `text` (document `version`) as `format`.
	fn new(format: Format, version: u64, text: Arc<str>) -> Self {
		let _span = tracing::debug_span!("data_parse", bytes = text.len(), ?format).entered();
		let tree = Arc::new(stencil_data::parse(format, &text));
		Self { version, text, tree }
	}

	/// Whether the text parsed without errors.
	pub fn good(&self) -> bool {
		self.tree.errors.is_empty()
	}
}

/// The data views of one file block (see the module docs).
pub struct DataView {
	id:        u64,
	root:      El,
	waker:     Wake,
	/// The file's path and its format.
	path:      String,
	format:    Option<Format>,
	/// The mode shown.
	mode:      Option<Mode>,
	/// What may be fetched.
	net:       Net,
	/// The parse of the current version (or the newest one finished).
	parsed:    Option<Parsed>,
	/// The last parse without errors.
	good:      Option<Parsed>,
	/// An off-thread parse and the version it reads.
	parsing:   Option<(u64, Receiver<Parsed>)>,
	/// The document version last shown, and whether it is read-only.
	version:   Option<u64>,
	read_only: bool,
	/// The version, mode and read-only state last shown ([`Self::show`]
	/// returns at once while they hold).
	last:      Option<(u64, Mode, bool)>,
	/// The bytes decoded (binary files), by identity.
	bytes:     Option<Arc<[u8]>>,
	/// The lockfile version last given to the explorer.
	lock_seen: Option<u64>,
	/// The tree last given to the form.
	form_seen: Option<u64>,
	/// The justfile version last given to the recipe list.
	just_seen: Option<u64>,
	/// Script states, replayed into a form mounted later.
	scripts:   Vec<(String, ScriptState)>,
	outline:   Option<outline::OutlineView>,
	form:      Option<form::FormView>,
	lock:      Option<lock::LockView>,
	just:      Option<just::JustView>,
}

impl DataView {
	/// Mounts the views of block `id` under `parent`; `waker` wakes the
	/// window when background work (parses, schemas, registry answers)
	/// finishes, and the host then calls [`Self::refresh`].
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: El, id: u64, waker: &Wake) -> Self {
		let root = ui!(ui, parent => <div class="ed-data"/>).root;
		Self {
			id,
			root,
			waker: waker.clone(),
			path: String::new(),
			format: None,
			mode: None,
			net: Net::default(),
			parsed: None,
			good: None,
			parsing: None,
			version: None,
			read_only: false,
			last: None,
			bytes: None,
			lock_seen: None,
			form_seen: None,
			just_seen: None,
			scripts: Vec::new(),
			outline: None,
			form: None,
			lock: None,
			just: None,
		}
	}

	/// The root element.
	pub const fn root(&self) -> El {
		self.root
	}

	/// Takes the path, mode and network of `show`; true when the path
	/// changed (everything parsed is dropped).
	fn take_show<A: EditorHost>(&mut self, ui: &mut Ui<A>, show: &Show<'_>) -> bool {
		let moved = self.path != show.path;
		if moved {
			show.path.clone_into(&mut self.path);
			self.format = Format::from_path(Path::new(show.path));
			self.parsed = None;
			self.good = None;
			self.parsing = None;
			self.bytes = None;
			self.version = None;
			self.lock_seen = None;
			self.form_seen = None;
			self.just_seen = None;
		}
		self.net = show.net.clone();
		if self.mode != Some(show.mode) {
			self.mode = Some(show.mode);
			self.toggle(ui);
		}
		moved
	}

	/// Shows the sub-view of the mode, steps the others aside.
	fn toggle<A: EditorHost>(&self, ui: &mut Ui<A>) {
		let mode = self.mode;
		if let Some(o) = &self.outline {
			ui.toggle_class(o.root(), "ed-off", !matches!(mode, Some(Mode::Outline)));
		}
		let just = is_just(&self.path);
		if let Some(f) = &self.form {
			ui.toggle_class(f.root(), "ed-off", mode != Some(Mode::Form) || just);
		}
		if let Some(j) = &self.just {
			ui.toggle_class(j.root(), "ed-off", mode != Some(Mode::Form) || !just);
		}
		if let Some(l) = &self.lock {
			ui.toggle_class(l.root(), "ed-off", mode != Some(Mode::Packages));
		}
	}

	/// Shows `doc` as `show.mode`; cheap when nothing changed since the last
	/// call.
	pub fn show<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document, show: &Show<'_>) {
		let key = (doc.version, show.mode, doc.meta.read_only.is_some());
		if self.last == Some(key) && self.path == show.path && self.net == *show.net {
			return;
		}
		self.last = Some(key);
		self.take_show(ui, show);
		self.read_only = doc.meta.read_only.is_some();
		match show.mode {
			Mode::Packages => {
				if self.lock.is_none() {
					let view = lock::LockView::mount(ui, self.root, self.id, &self.waker);
					self.lock = Some(view);
					self.lock_seen = None;
					self.toggle(ui);
				}
				if self.lock_seen != Some(doc.version) {
					self.lock_seen = Some(doc.version);
					let text = doc.text.text(0..doc.text.len());
					if let Some(lock) = &mut self.lock {
						lock.show(ui, &text, doc.version, show);
					}
				}
			},
			Mode::Form if is_just(&self.path) => {
				if self.just.is_none() {
					let view = just::JustView::mount(ui, self.root, self.id, &self.waker);
					self.just = Some(view);
					self.just_seen = None;
					for (name, state) in &self.scripts {
						if let Some(j) = &mut self.just {
							j.set_script(ui, name, *state);
						}
					}
					self.toggle(ui);
				}
				if self.just_seen != Some(doc.version) {
					self.just_seen = Some(doc.version);
					let text = doc.text.text(0..doc.text.len());
					if let Some(j) = &mut self.just {
						j.show(ui, &text, doc.version, show);
					}
				}
			},
			Mode::Form => {
				self.ensure(doc);
				if self.form.is_none() {
					let view = form::FormView::mount(ui, self.root, self.id, &self.waker);
					self.form = Some(view);
					self.form_seen = None;
					for (name, state) in &self.scripts {
						if let Some(f) = &mut self.form {
							f.set_script(ui, name, *state);
						}
					}
					self.toggle(ui);
				}
				self.show_form(ui, show);
			},
			_ => {
				if self.format.is_some() {
					self.ensure(doc);
				}
				self.version = Some(doc.version);
				self.show_outline(ui);
			},
		}
	}

	/// Hands the form the newest parse, once per version.
	fn show_form<A: EditorHost>(&mut self, ui: &mut Ui<A>, show: &Show<'_>) {
		let (Some(form), Some(p)) = (&mut self.form, &self.parsed) else {
			return;
		};
		if self.form_seen == Some(p.version) {
			return;
		}
		self.form_seen = Some(p.version);
		form.show(ui, &p.text, &p.tree, p.version, show);
	}

	/// Mounts the outline when needed and shows the parse.
	fn show_outline<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		if self.outline.is_none() {
			let view = outline::OutlineView::mount(ui, self.root, self.id, &self.waker);
			self.outline = Some(view);
			self.toggle(ui);
		}
		let current = self
			.parsed
			.as_ref()
			.filter(|p| Some(p.version) == self.version || p.version == u64::MAX);
		let cx = outline::Context {
			path:      &self.path,
			net:       &self.net,
			format:    self.format,
			read_only: self.read_only || self.bytes.is_some(),
			pending:   self.parsing.is_some(),
		};
		if let Some(o) = &mut self.outline {
			o.show(ui, current.or(self.parsed.as_ref()), self.good.as_ref(), &cx);
		}
	}

	/// Parses the current version: at once when small, else off the UI
	/// thread (unless that parse is out already).
	fn ensure(&mut self, doc: &Document) {
		let version = doc.version;
		if self.parsed.as_ref().is_some_and(|p| p.version == version)
			|| self.parsing.as_ref().is_some_and(|(v, _)| *v == version)
		{
			return;
		}
		let Some(format) = self.format else {
			return;
		};
		if doc.text.len() <= SYNC_PARSE {
			let text: Arc<str> = Arc::from(doc.text.text(0..doc.text.len()));
			self.parsing = None;
			self.land(Parsed::new(format, version, text));
			return;
		}
		let rope = doc.text.clone();
		self.parsing = Some((
			version,
			background(&self.waker, move || {
				let text: Arc<str> = Arc::from(rope.text(0..rope.len()));
				Parsed::new(format, version, text)
			}),
		));
	}

	/// Takes a finished parse.
	fn land(&mut self, parsed: Parsed) {
		if parsed.good() {
			self.good = Some(parsed.clone());
		}
		self.parsed = Some(parsed);
	}

	/// Shows a binary file's `bytes` (`BSON`, `MessagePack`, `CBOR`) as a
	/// read-only outline.
	pub fn show_bytes<A: EditorHost>(&mut self, ui: &mut Ui<A>, bytes: &Arc<[u8]>, show: &Show<'_>) {
		self.take_show(ui, show);
		self.read_only = true;
		let same = self.bytes.as_ref().is_some_and(|b| Arc::ptr_eq(b, bytes));
		if !same {
			self.bytes = Some(Arc::clone(bytes));
			self.parsed = None;
			self.good = None;
			if let Some(format) = self.format {
				let bytes = Arc::clone(bytes);
				let decode = move || {
					let _span = tracing::debug_span!("data_decode", bytes = bytes.len()).entered();
					let tree = Arc::new(stencil_data::decode(format, &bytes));
					Parsed { version: u64::MAX, text: Arc::from(""), tree }
				};
				if self.bytes.as_ref().is_some_and(|b| b.len() <= SYNC_PARSE) {
					self.parsing = None;
					self.land(decode());
				} else {
					self.parsing = Some((u64::MAX, background(&self.waker, decode)));
				}
			}
		}
		self.version = Some(u64::MAX);
		self.show_outline(ui);
	}

	/// Applies finished background work; true when anything changed.
	pub fn refresh<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> bool {
		let mut changed = false;
		if let Some((_, rx)) = &self.parsing {
			match rx.try_recv() {
				Ok(parsed) => {
					self.parsing = None;
					self.land(parsed);
					changed = true;
					match self.mode {
						Some(Mode::Form) => {
							if let Some(p) = &self.parsed
								&& let Some(form) = &mut self.form
							{
								self.form_seen = Some(p.version);
								let show =
									Show { path: &self.path, mode: Mode::Form, head: None, net: &self.net };
								form.show(ui, &p.text, &p.tree, p.version, &show);
							}
						},
						Some(Mode::Packages) => {},
						_ => self.show_outline(ui),
					}
				},
				Err(TryRecvError::Disconnected) => self.parsing = None,
				Err(TryRecvError::Empty) => {},
			}
		}
		if let Some(o) = &mut self.outline {
			changed |= o.refresh(ui);
		}
		if let Some(f) = &mut self.form {
			changed |= f.refresh(ui);
		}
		if let Some(l) = &mut self.lock {
			changed |= l.refresh(ui);
		}
		if let Some(j) = &mut self.just {
			changed |= j.refresh(ui);
		}
		changed
	}

	/// Whether no background work is out (scenarios settle on it).
	pub fn settled(&self) -> bool {
		self.parsing.is_none()
			&& self
				.outline
				.as_ref()
				.is_none_or(outline::OutlineView::settled)
			&& self.form.as_ref().is_none_or(form::FormView::settled)
			&& self.lock.as_ref().is_none_or(lock::LockView::settled)
			&& self.just.as_ref().is_none_or(just::JustView::settled)
	}

	/// Gives the shown view the keyboard.
	pub fn focus<A: 'static>(&self, ui: &mut Ui<A>) {
		match self.mode {
			Some(Mode::Form) if is_just(&self.path) => {
				if let Some(j) = &self.just {
					j.focus(ui);
				}
			},
			Some(Mode::Form) => {
				if let Some(f) = &self.form {
					f.focus(ui);
				}
			},
			Some(Mode::Packages) => {
				if let Some(l) = &self.lock {
					l.focus(ui);
				}
			},
			_ => {
				if let Some(o) = &self.outline {
					o.focus(ui);
				}
			},
		}
	}

	/// The tree of `doc`, parsed again when `doc` changed since the last
	/// parse: what event handlers compute edits on.
	pub fn tree(&mut self, doc: &Document) -> &Tree {
		let _ = self.current(doc);
		match &self.parsed {
			Some(p) => &p.tree,
			None => empty_tree(),
		}
	}

	/// The tree and text of `doc` (parsed now when stale).
	pub fn current(&mut self, doc: &Document) -> (Arc<Tree>, Arc<str>) {
		if self.bytes.is_none()
			&& self
				.parsed
				.as_ref()
				.is_none_or(|p| p.version != doc.version)
		{
			let format = self.format.unwrap_or(Format::Json);
			let text: Arc<str> = Arc::from(doc.text.text(0..doc.text.len()));
			if self
				.parsing
				.as_ref()
				.is_some_and(|(v, _)| *v == doc.version)
			{
				self.parsing = None;
			}
			self.land(Parsed::new(format, doc.version, text));
		}
		match &self.parsed {
			Some(p) => (Arc::clone(&p.tree), Arc::clone(&p.text)),
			None => (Arc::new(empty_tree().clone()), Arc::from("")),
		}
	}

	/// Shows the outline again from the current version of `doc` (after
	/// an edit, before the host's next show).
	pub(crate) fn resync<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		if self.mode == Some(Mode::Outline) && self.format.is_some() && self.bytes.is_none() {
			self.ensure(doc);
			self.version = Some(doc.version);
			self.show_outline(ui);
		}
	}

	/// The selection's key path (`server`, `port`): the toolbar's crumbs
	/// after the file name. List items read `[i]`.
	pub fn crumbs(&self) -> Vec<String> {
		match self.mode {
			Some(Mode::Packages) => self.lock.as_ref().map_or_default(lock::LockView::crumbs),
			Some(Mode::Form) if is_just(&self.path) => {
				self.just.as_ref().map_or_default(just::JustView::crumbs)
			},
			Some(Mode::Form) => self
				.form
				.as_ref()
				.and_then(form::FormView::selected)
				.map_or_default(|p| p.iter().map(crumb).collect()),
			_ => self
				.outline
				.as_ref()
				.map_or_default(outline::OutlineView::crumbs),
		}
	}

	/// The selection's byte offset in the text (⌘E to Source lands there).
	pub fn offset(&self) -> Option<usize> {
		match self.mode {
			Some(Mode::Form) if is_just(&self.path) => self.just.as_ref()?.offset(),
			Some(Mode::Form) => {
				let path = self.form.as_ref()?.selected()?;
				let p = self.parsed.as_ref()?;
				let id = p.tree.find(&path)?;
				let node = p.tree.node(id);
				Some(node.key.as_ref().map_or(node.span.start, |k| k.span.start))
			},
			Some(Mode::Packages) => None,
			_ => self.outline.as_ref()?.offset(),
		}
	}

	/// Selects and scrolls to the entry at byte `offset` (⌘E from Source).
	pub fn reveal<A: EditorHost>(&mut self, ui: &mut Ui<A>, offset: usize) {
		match self.mode {
			Some(Mode::Form) if is_just(&self.path) => {
				if let Some(j) = &mut self.just {
					j.reveal(ui, offset);
				}
			},
			Some(Mode::Form) => {
				let Some(p) = &self.parsed else {
					return;
				};
				let path = p.tree.path(p.tree.at(offset));
				if let Some(f) = &mut self.form {
					f.select(ui, &path);
				}
			},
			Some(Mode::Packages) => {},
			_ => {
				if let Some(o) = &mut self.outline {
					o.reveal(ui, offset);
				}
			},
		}
	}

	/// Selects and scrolls to the entry at `path` (a crumb, a form's "More
	/// fields" row opening the outline).
	pub fn reveal_path<A: EditorHost>(&mut self, ui: &mut Ui<A>, path: &[Seg]) {
		match self.mode {
			Some(Mode::Form) if is_just(&self.path) => {},
			Some(Mode::Form) => {
				if let Some(f) = &mut self.form {
					f.select(ui, path);
				}
			},
			Some(Mode::Packages) => {},
			_ => {
				if let Some(o) = &mut self.outline {
					o.reveal_path(ui, path);
				}
			},
		}
	}

	/// Opens the shown view's filter (⌘F).
	pub fn open_find<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		match self.mode {
			Some(Mode::Packages) => {
				if let Some(l) = &mut self.lock {
					l.open_find(ui);
				}
			},
			Some(Mode::Form) if is_just(&self.path) => {
				if let Some(j) = &mut self.just {
					j.open_find(ui);
				}
			},
			Some(Mode::Form) => {},
			_ => {
				if let Some(o) = &mut self.outline {
					o.open_find(ui);
				}
			},
		}
	}

	/// Shows script `name`'s run state on the form.
	pub fn set_script<A: EditorHost>(&mut self, ui: &mut Ui<A>, name: &str, state: ScriptState) {
		match self.scripts.iter_mut().find(|(n, _)| n == name) {
			Some((_, s)) => *s = state,
			None => self.scripts.push((name.to_owned(), state)),
		}
		if let Some(f) = &mut self.form {
			f.set_script(ui, name, state);
		}
		if let Some(j) = &mut self.just {
			j.set_script(ui, name, state);
		}
	}

	/// The schema's label for the toolbar chip (`tsconfig schema`) and how
	/// many problems the document has against it; `None` without a schema.
	pub fn schema_chip(&self) -> Option<(String, usize)> {
		if self.mode.is_some_and(|m| m != Mode::Outline) {
			return None;
		}
		self.outline.as_ref()?.schema_chip()
	}

	/// The format the file is read as (`None`: not one the outline reads).
	pub const fn format(&self) -> Option<Format> {
		self.format
	}

	/// The outline, when mounted.
	pub const fn outline_mut(&mut self) -> Option<&mut outline::OutlineView> {
		self.outline.as_mut()
	}

	/// The manifest form, when mounted.
	pub const fn form_mut(&mut self) -> Option<&mut form::FormView> {
		self.form.as_mut()
	}

	/// The lockfile explorer, when mounted.
	pub const fn lock_mut(&mut self) -> Option<&mut lock::LockView> {
		self.lock.as_mut()
	}

	/// A justfile's recipe list, when mounted.
	pub const fn just_mut(&mut self) -> Option<&mut just::JustView> {
		self.just.as_mut()
	}
}

/// Whether file `path` is a justfile (`justfile`, `.justfile`, `*.just`):
/// its Form mode is the recipe list.
pub fn is_just(path: &str) -> bool {
	let name = Path::new(path)
		.file_name()
		.and_then(|n| n.to_str())
		.unwrap_or("");
	let lower = name.to_ascii_lowercase();
	lower == "justfile"
		|| lower == ".justfile"
		|| Path::new(&lower).extension().is_some_and(|e| e == "just")
}

/// A crumb's label: a key, or `[i]` for a list item.
pub fn crumb(seg: &Seg) -> String {
	match seg {
		Seg::Key(k) => k.clone(),
		Seg::Index(i) => format!("[{i}]"),
	}
}

/// The tree of a file no format reads: an empty document.
fn empty_tree() -> &'static Tree {
	static EMPTY: std::sync::LazyLock<Tree> =
		std::sync::LazyLock::new(|| Tree::new(Format::Json, Node::new(Value::Null, 0..0)));
	&EMPTY
}

/// Runs `job` off the UI thread (inline on targets without threads) and
/// wakes `waker` when its answer is in the returned channel.
pub(crate) fn background<T: Send + 'static>(
	waker: &Wake,
	job: impl FnOnce() -> T + Send + 'static,
) -> Receiver<T> {
	let (tx, rx) = flume::bounded(1);
	let wake = waker.clone();
	let run = move || {
		let _ = tx.send(job());
		wake.wake();
	};
	#[cfg(native)]
	stencil_thread::pool(stencil_thread::Qos::Utility).spawn(run);
	#[cfg(not(native))]
	run();
	rx
}
