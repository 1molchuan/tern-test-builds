//! The rendered Markdown editor: the host side of
//! [`stencil_markdown::edit::Editor`].
//!
//! The editor itself (document tree, transactions, commands, keymap, input
//! rules, the view drawing the tree into `stencil-ui` and every input
//! intent) lives in `stencil-markdown`; this module plugs it into a file
//! view:
//!
//! - **Text.** The file is a [`Document`] (a rope with one undo history shared
//!   with Source mode, other windows and git gutters). Every change the editor
//!   reports ([`EditorEvent::Changed`]) becomes a [`Transaction`] applied to
//!   the document and told to the host ([`stencil_code::CodeHost::edited`]);
//!   every change from elsewhere (Source mode, undo/redo, another window, a
//!   reload) is replayed into the editor from [`Document::since`]
//!   ([`Editor::read_text`]), which re-reads only the blocks it touched.
//! - **Input.** The scroller's handlers re-borrow the editor through
//!   [`EditorHost::editor`] ([`input`]): key presses, text input and the
//!   pointer go to the editor; undo and redo are the document's.
//! - **Node views.** Math, figures, images and code highlighting are kit's
//!   ([`nodes::KitViews`]).
//! - **Painting.** The caret (in the host's caret style, with its glide, blink,
//!   trails and pulses), the selection, the gap cursor, a selected node's ring,
//!   the IME composition and the git change marks are drawn over the column by
//!   [`overlay`] from the editor's geometry.
//! - **Chrome.** Menus and popovers around the document (slash menu, bubble
//!   bar, block handle, link card, source popovers, language chip, drops) plug
//!   in at the dispatch points of [`chrome`].
//! - **Find.** The code view's find bar searches the text the view draws
//!   ([`find`]).
//!
//! **DOM.** `div.mde` (the scroller) holds `div.mde-col` (the reading
//! column), which holds the editor's view root (`div.md`, the focus node
//! with the edit context: one `section.mde-chunk` per run of top-level
//! blocks, `content-visibility: auto`), the overlay painter
//! (`div.mde-over`) and, while composing, the marked text
//! (`span.mde-preedit`). The find bar's host (`div.ed-findhost`) is the
//! scroller's sibling, so the bar stays put while the document scrolls.
//!
//! **Positions.** The host speaks source offsets (selections, the ⌘E
//! anchor, goto, git lines); the editor maps them to tree positions
//! ([`Editor::pos_of`], [`Editor::offset_of`]).
//!
//! **Accessibility.** The blocks on screen are the edit context's text
//! window for assistive technologies, with the selection in it ([`a11y`]);
//! a selection they make there comes back as the editor's.
//!
//! **`PiP`.** While an ancestor has `.pip-moving` (the picture-in-picture
//! morph) the editor reads no outside changes, lands no images or
//! highlights and measures nothing: the pane lays out once at its final
//! size (its size observer records it) and the editor catches up when the
//! morph lands. Under `.pip-glance` the overlay and
//! the scrollbar are hidden (`mdedit.css`; the host decides what of the
//! pointer reaches the editor), and the caret neither blinks nor glides (no
//! frames).
//!
//! Keys: see [`keys`].

mod a11y;
mod chrome;
pub(crate) mod find;
mod input;
pub mod keys;
pub mod nodes;
mod overlay;
#[cfg(test)]
mod tests;
mod wraps;

use std::{borrow::Cow, cell::RefCell, ops::Range, rc::Rc, sync::Arc};

pub(crate) use chrome::clipboard::{menu_command, menu_copy_markdown, menu_diagram};
pub use find::find_chord;
pub use input::{history_step, run_chord};
use stencil_code::{
	Document, Mode,
	document::{Change, Since},
	find::FindBar,
};
use stencil_kit::caret::{self, CursorStyle};
pub use stencil_markdown::edit::editor::Parsed;
use stencil_markdown::{
	anchor::{self, Slugger},
	edit::{
		Attrs, Editor, EditorEvent, Image, MarkType, Node, NodeType, Output,
		Selection as TreeSelection, commands::blocks, view::input as view_input,
	},
};
use stencil_markdown_view::Hooks;
use stencil_math::{Size, Vec2};
use stencil_textbuf::{ChangeSet, Selection, Selections, Transaction};
use stencil_thread::Wake;
use stencil_ui::{NodeId, Ui, ui};

use self::{find::MarkdownFind, input::Did, nodes::KitViews, overlay::Overlay};
use crate::{EditorHost, EditorMut};

/// Where the rendered and source views line up across the ⌘E toggle.
///
/// A source offset and its distance from the viewport's top (px). Both views
/// address the text by source offset, so the caret maps exactly.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Anchor {
	/// Source offset (the caret, or the top visible block's start).
	pub offset: usize,
	/// Its top's distance below the viewport's top (negative: above).
	pub y:      f32,
}

/// The rendered Markdown editor of one file block (see the module docs).
pub struct MarkdownEditor {
	/// The host's block id.
	id:          u64,
	/// `div.mde`, the scroller.
	root:        NodeId,
	/// `div.mde-col`, the column.
	col:         NodeId,
	/// `div.mde-over`, the overlay painter.
	over:        NodeId,
	/// What the overlay painter draws.
	overlay:     Rc<RefCell<Overlay>>,
	/// The editor.
	editor:      Editor,
	/// Kit's node views' state.
	kit:         KitViews,
	/// The document version the editor shows (`None`: never shown, or out
	/// of step: the next show reads the whole text).
	version:     Option<u64>,
	/// A selection taken over from the other mode, placed at the next
	/// [`Self::set_anchor`] or tick.
	taken:       Option<Selection>,
	/// When the caret blink phase started.
	epoch:       f64,
	/// The host's caret style ([`Self::set_cursor`]).
	cursor:      CursorStyle,
	/// Where the caret shows mid-glide and the boxes its effects run
	/// between (column px).
	travel:      caret::Motion,
	/// The selection head when `travel` was last fed: the caret's box
	/// changing under the same head is a re-layout, which jumps.
	travel_head: Option<usize>,
	/// The marked text of an IME composition (`span.mde-preedit`).
	preedit_el:  Option<NodeId>,
	/// The scroller's size, as last laid out while shown ([`resized`]).
	size:        Size,
	/// The overlay needs recomputing at the next [`Self::fit`].
	dirty:       bool,
	/// New git hunks landed: the change marks are laid out anew at the
	/// next [`Self::fit`].
	marks_due:   bool,
	/// The mode toggle's cross-fade started here.
	fade:        Option<f64>,
	/// The last pointer point of a drag (sent again every frame while the
	/// drag lasts, so autoscroll goes on).
	drag_at:     Option<Vec2>,
	/// The git changes against the host's bases (margin marks).
	git:         stencil_code::git::Changes,
	/// The status summary ([`Self::summary`]).
	summary:     String,
	/// What the summary was made for: (selection, version).
	summary_of:  Option<(TreeSelection, u64)>,
	/// The chrome's state (menus, popovers, handle).
	chrome:      chrome::Chrome,
	/// The accessibility text window last published.
	a11y:        a11y::Window,
	/// What the window was scheduled for: (selection, version, scroll,
	/// size).
	a11y_of:     Option<(TreeSelection, u64, Vec2, Size)>,
	/// When the window is due (0: not due).
	a11y_due:    f64,
	/// The find bar.
	find:        FindBar,
	/// `div.ed-findhost`, the bar's host beside the scroller.
	find_host:   NodeId,
	/// The text find searches, as last made ([`find`]).
	haystack:    Option<find::Haystack>,
	/// The key strip a finger's keyboard rides with (`div.ed-keys.mde-keys`,
	/// beside the scroller), while a finger drives the view
	/// ([`Self::set_touch`]).
	keys:        Option<NodeId>,
	/// The document whose blocks README HTML spans were last folded and
	/// aligned ([`wraps`]).
	folded:      Option<Node>,
	/// The blocks [`wraps::apply`] last aligned or folded.
	wrapped:     Vec<NodeId>,
	/// What a [`Self::tick`] did, already in the document, for the host:
	/// [`input::report`] tells it before anything done after.
	parked:      Vec<Did>,
}

/// Kit's hooks for block `id`: figures' Open shows the diagram large on
/// hosts that do.
fn hooks<A: EditorHost>(id: u64) -> Hooks<A> {
	Hooks {
		on_open: A::VIEWS_DIAGRAMS.then(|| {
			Rc::new(move |app: &mut A, _: usize, source: &str, _: NodeId| app.view_diagram(id, source))
				as stencil_markdown_view::OnOpen<A>
		}),
		on_details: Some(Rc::new(move |app: &mut A, details: NodeId, open: bool| {
			let _ = input::with(app, id, |ed, ui, _| ed.details_toggled(ui, details, open));
		})),
		..Hooks::default()
	}
}

/// Block `id`'s scroller laid out at `size` (its size observer, registered
/// by [`MarkdownEditor::mount`]). While the view shows (Rendered mode) a new
/// size dirties the overlay; observers run before the host's `Doc::fit`, so
/// [`MarkdownEditor::fit`] lays it out anew in the same frame. In another
/// mode the scroller is `display: none` and keeps its last box, so the
/// first layout back is told only when the size moved meanwhile. During the
/// `PiP` morph the size is recorded too and `fit` applies it once the morph
/// lands (the tick keeps the overlay dirty until then).
fn resized<A: EditorHost>(app: &mut A, id: u64, size: stencil_ui::gfx::Size) {
	let Some(EditorMut { view, .. }) = app.editor(id) else {
		return;
	};
	if view.mode() != Mode::Rendered {
		return;
	}
	let Some(md) = view.markdown_mut() else {
		return;
	};
	if size != md.size {
		md.size = size;
		md.dirty = true;
	}
}

impl MarkdownEditor {
	/// Mounts the editor of block `id` into `parent`; `waker` wakes the
	/// window when an image decode or a highlight lands. It shows nothing
	/// until [`Self::show`] and is read-only until [`Self::set_editable`].
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, waker: Wake) -> Self {
		let r = ui!(ui, parent =>
			<div class="mde" aria-label={stencil_i18n::tr!("markdown_editor.document")} spellcheck="false">
				<div ref=col class="mde-col"/>
			</div>
		);
		let mut kit = KitViews::new(waker, &mut ui.fonts);
		let mut editor = Editor::mount(ui, r.col, "", &mut kit.views(&hooks::<A>(id)));
		editor.set_triggers(vec![stencil_markdown::edit::Trigger {
			id:    "slash".into(),
			text:  "/".into(),
			start: stencil_markdown::edit::TriggerStart::SpaceStart,
		}]);
		editor.set_editable(ui, false);
		let over = ui!(ui, r.col => <div class="mde-over" aria-hidden="true"/>).root;
		let overlay = Rc::new(RefCell::new(Overlay::default()));
		ui.set_painted(over, overlay::OverlayPainted(Rc::clone(&overlay)));
		input::wire(ui, r.root, editor.root(), id);
		let find_host = ui!(ui, parent => <div class="ed-findhost"/>).root;
		let find =
			FindBar::mount(ui, find_host, id, MarkdownFind, stencil_code::find::FindSkin::EDITOR);
		ui.observe_size(r.root, move |app: &mut A, _, size| resized(app, id, size));
		Self {
			id,
			root: r.root,
			col: r.col,
			over,
			overlay,
			editor,
			kit,
			version: None,
			taken: None,
			epoch: 0.0,
			cursor: CursorStyle::PLAIN,
			travel: caret::Motion::default(),
			travel_head: None,
			preedit_el: None,
			size: Size::new(0.0, 0.0),
			dirty: true,
			marks_due: false,
			fade: None,
			drag_at: None,
			git: stencil_code::git::Changes::default(),
			summary: String::new(),
			summary_of: None,
			chrome: chrome::Chrome::default(),
			a11y: a11y::Window::default(),
			a11y_of: None,
			a11y_due: 0.0,
			find,
			find_host,
			haystack: None,
			keys: None,
			folded: None,
			wrapped: Vec::new(),
			parked: Vec::new(),
		}
	}

	/// Whether a finger drives the view (a phone's shell): mounts the key
	/// strip beside the scroller (hidden until the host shows it while the
	/// keyboard is in the text, [`Self::keys`]), whose ⇥ and ⇤ nest and lift
	/// list items (the next and previous table cell) as Tab and ⇧Tab do.
	/// Its keys keep the keyboard up.
	pub fn set_touch<A: EditorHost>(&mut self, ui: &mut Ui<A>, on: bool) {
		if on == self.keys.is_some() {
			return;
		}
		if let Some(keys) = self.keys.take() {
			ui.remove(keys);
			return;
		}
		let Some(parent) = ui.parent(self.root) else {
			return;
		};
		let id = self.id;
		let r = ui!(ui, parent =>
			<div class="ed-keys mde-keys" role="toolbar" aria-label={stencil_i18n::tr!("markdown_editor.markdown_keys")} hidden
				on:pointerdown={|_app: &mut A, ev| {
					// The keyboard stays up.
					ev.keep_focus();
					ev.stop();
				}}/>
		);
		// Tab and ⇧Tab are missing from the phone's keyboard.
		for (out, label, name) in [
			(false, "⇥", stencil_i18n::tr!("markdown_editor.indent")),
			(true, "⇤", stencil_i18n::tr!("markdown_editor.outdent")),
		] {
			ui!(ui, r.root =>
				<button class="ed-key tp-press tp-btn" aria-label={name}
					on:click={move |app: &mut A, _| input::indent(app, id, out)}>{label}</button>
			);
		}
		self.keys = Some(r.root);
	}

	/// The key strip ([`Self::set_touch`]): the host shows it while the
	/// keyboard is in the text.
	pub const fn keys(&self) -> Option<NodeId> {
		self.keys
	}

	/// The root element (`div.mde`: visibility, measurement).
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// The find bar's host element (shown and hidden with [`Self::root`]).
	pub const fn find_host(&self) -> NodeId {
		self.find_host
	}

	/// The selection (document offsets): a text range starts at the first
	/// byte it draws, past syntax opening that text (`**bold**` selected
	/// whole is `bold`), so Source mode selects what this view did.
	pub fn selection(&self) -> Selection {
		let (mut anchor, mut head) = self.editor.selection_offsets();
		let sel = self.editor.state().selection;
		if sel.is_text() && !sel.empty() {
			let from = self.drawn_offset(sel.from());
			if sel.anchor() < sel.head() {
				anchor = from;
			} else {
				head = from;
			}
		}
		Selection::new(anchor, head)
	}

	/// The source offset of the first byte drawn after position `pos`:
	/// [`Editor::offset_of`] (at a run's end, before the syntax closing it)
	/// moved past the syntax between it and the next drawn byte.
	fn drawn_offset(&self, pos: usize) -> usize {
		let len = self.editor.text().len();
		let mut at = self.editor.offset_of(pos);
		while at < len && self.editor.pos_of(at + 1) == pos {
			at += 1;
		}
		at
	}

	/// Textblocks drawn or redrawn so far (perf checks: a keystroke redraws
	/// one).
	pub const fn rebuilt(&self) -> u64 {
		self.editor.view().rebuilt()
	}

	/// Whether edits are allowed.
	pub const fn editable(&self) -> bool {
		self.editor.editable()
	}

	/// Allows or refuses edits (read-only documents): a read-only editor
	/// still moves its selection and copies; the caret shows while editable.
	pub fn set_editable<A: EditorHost>(&mut self, ui: &mut Ui<A>, editable: bool) {
		if self.editor.editable() == editable {
			return;
		}
		if !editable {
			self
				.editor
				.close_math(ui, &mut self.kit.views(&hooks::<A>(self.id)));
		}
		self.editor.set_editable(ui, editable);
		ui.toggle_class(self.root, "editable", editable);
		self.dirty = true;
	}

	/// Sets the host's caret style: the caret's shape, blink, glide and the
	/// trails and pulses it leaves (focused).
	pub fn set_cursor<A: 'static>(&mut self, ui: &mut Ui<A>, style: CursorStyle) {
		if style == self.cursor {
			return;
		}
		self.cursor = style;
		self.overlay.borrow_mut().shape = style.shape;
		// The caret's cell (a character's width) is measured anew at the
		// next fit.
		self.dirty = true;
		ui.mark_paint(self.over);
		let now = ui.now;
		ui.wake_at(now);
	}

	/// Turns input methods (IME) on or off ([`stencil_ui::Document::set_ime`]).
	pub fn set_ime<A: 'static>(&self, ui: &mut Ui<A>, on: bool) {
		ui.set_ime(self.editor.root(), on);
	}

	/// Shows `doc`: replays its changes since the version last shown into
	/// the editor (which re-reads only the blocks they touched).
	pub fn show<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		self.sync(ui, doc, None);
	}

	/// Catches the editor up with `doc`; `selection` (offsets in the new
	/// text, an undo's) replaces the mapped selection.
	fn sync<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		selection: Option<(usize, usize)>,
	) {
		if self.version == Some(doc.version) {
			return;
		}
		let _span = tracing::trace_span!("md_show", version = doc.version).entered();
		let edits = match self.version.map(|v| doc.since(v)) {
			Some(Since::Current) => Some(Vec::new()),
			Some(Since::Changes(changes)) => outside_edits(changes.map(|(_, c)| c)),
			Some(Since::Lost) | None => None,
		};
		let src = doc.text.text(0..doc.text.len());
		let (edits, selection) = if let Some(edits) = edits {
			(edits, selection)
		} else {
			// The whole text is read again: a fresh view's caret starts at
			// the top, a shown one keeps its offsets.
			let (a, h) = match self.version {
				Some(_) => self.editor.selection_offsets(),
				None => (0, 0),
			};
			let keep = (a.min(src.len()), h.min(src.len()));
			(vec![(0..self.editor.text().len(), src.len())], selection.or(Some(keep)))
		};
		let hooks = hooks::<A>(self.id);
		self
			.editor
			.read_text(ui, &edits, &src, selection, &mut self.kit.views(&hooks));
		self.caught_up(ui, doc);
	}

	/// [`Self::show`] for an editor never shown whose text the host read
	/// ahead off the UI thread ([`Parsed::of`]): the editor takes the
	/// parsed tree, and `doc`'s text is not parsed here. An editor already
	/// showing, or a `parsed` that is not of `doc`'s text as it stands, is
	/// shown the usual way.
	pub fn show_parsed<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document, parsed: Parsed) {
		if self.version.is_some() || doc.text.text(0..doc.text.len()) != parsed.text() {
			self.show(ui, doc);
			return;
		}
		let _span = tracing::trace_span!("md_show", version = doc.version).entered();
		let hooks = hooks::<A>(self.id);
		// A fresh view's caret starts at the top.
		self
			.editor
			.read_parsed(ui, parsed, Some((0, 0)), &mut self.kit.views(&hooks));
		self.caught_up(ui, doc);
	}

	/// The editor's tree is `doc`'s text as it stands: what follows a read.
	fn caught_up<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		self.version = Some(doc.version);
		self.find.edited();
		self.settle(ui);
		self.dirty = true;
		self.note_summary(doc);
	}

	/// Takes the events of a call that changes no text (a selection placed
	/// by the host, an outside change read): selection changes are dropped
	/// (the host reads the selection when told), the slash trigger's go to
	/// the palette, which follows the trigger's range or closes with it.
	fn settle<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		for ev in self.editor.take_events() {
			debug_assert!(!matches!(ev, EditorEvent::Changed(_)), "a text change went unapplied");
			if matches!(ev, EditorEvent::Trigger { .. } | EditorEvent::TriggerExit { .. }) {
				chrome::event(self, ui, &ev);
			}
		}
	}

	/// Takes the events the editor queued: text changes go to `doc` (and
	/// the host, through `out`), the rest to the chrome and the host.
	fn drain<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document, out: &mut Vec<Did>) {
		let events = self.editor.take_events();
		if events.is_empty() {
			return;
		}
		for ev in events {
			if chrome::event(self, ui, &ev) {
				continue;
			}
			match ev {
				EditorEvent::Changed(change) => {
					if let Some(tx) = self.commit(ui, doc, &change) {
						out.push(Did::Edited(tx));
					}
				},
				EditorEvent::SelectionChanged => {
					self.epoch = ui.now;
					if !out.iter().any(|d| matches!(d, Did::Moved)) {
						out.push(Did::Moved);
					}
				},
				EditorEvent::Open(href, beside) => out.push(Did::Open(input::target_of(&href), beside)),
				EditorEvent::ContextMenu { x, y, pos } => {
					self.chrome.clipboard.menu = chrome::clipboard::menu_at(self, ui, x, y, pos);
					out.push(Did::Menu(Vec2::new(x, y)));
				},
				// The task toggle's change came first; the slash menu and
				// the link card are the chrome's (not consumed until they
				// land, see `chrome`).
				EditorEvent::ToggleTask(_)
				| EditorEvent::LinkCard { .. }
				| EditorEvent::Trigger { .. }
				| EditorEvent::TriggerExit { .. } => {},
			}
		}
		self.dirty = true;
	}

	/// Applies one of the editor's changes to `doc`: its history records it
	/// (a forced group break first when the change asks for one). The
	/// transaction applied, for the host.
	fn commit<A: 'static>(
		&mut self,
		ui: &Ui<A>,
		doc: &mut Document,
		change: &Output,
	) -> Option<Transaction> {
		let edits = change
			.edits
			.iter()
			.map(|e| (e.range.clone(), Arc::<str>::from(e.text.as_str())));
		let changes = match ChangeSet::from_edits(doc.text.len(), edits) {
			Ok(cs) if cs.is_empty() => return None,
			Ok(cs) => cs,
			Err(e) => {
				// The editor's text and the document's disagree: read the
				// document afresh at the next show.
				tracing::warn!("a Markdown edit did not apply to the document: {e}");
				self.version = None;
				return None;
			},
		};
		// A popover's live edits are one undo step: one caret, one time,
		// a coalescing kind.
		let group = chrome::edit_group(self);
		let ((a, h), (a2, h2), kind, at_ms) = match group {
			Some((at, since)) => ((at, at), (at, at), stencil_textbuf::EditKind::Insert, since),
			None => (change.before, change.after, change.kind, ui.now),
		};
		let tx = Transaction {
			changes,
			before: Selections::single(Selection::new(a, h)),
			after: Selections::single(Selection::new(a2, h2)),
			kind,
			at_ms,
		};
		if change.break_group {
			doc.history.break_group();
		}
		let current = self.version == Some(doc.version);
		doc.apply(&tx);
		self.find.edited();
		// The editor already shows its own change; out of step, it reads
		// the whole text again.
		self.version = current.then_some(doc.version);
		Some(tx)
	}

	/// Undo (`redo` false) or redo: the document's history; the editor
	/// reads the change back with the selection it restores.
	fn history<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document, redo: bool) -> Did {
		if !self.editor.editable() || doc.read_only() {
			return Did::Refused;
		}
		let tx = if redo { doc.redo() } else { doc.undo() };
		let Some(tx) = tx else {
			return Did::Nothing;
		};
		let sel = tx.after.primary();
		self.sync(ui, doc, Some((sel.anchor, sel.head)));
		self.epoch = ui.now;
		Did::Edited(tx)
	}

	/// Moves the caret (a collapsed selection) to `offset` and centers it
	/// in the viewport (⌃G, a find match, a git change).
	pub fn goto<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document, offset: usize) {
		self.show(ui, doc);
		let at = offset.min(self.editor.text().len());
		self.select(ui, at, at);
		let head = self.editor.state().selection.head();
		let h = self
			.editor
			.coords_at_pos(ui, head, 1)
			.map_or_default(|r| r.h);
		let view = self.viewport(ui);
		self.place(ui, head, (view.h - h) / 2.0);
		overlay::update(self, ui);
		self.epoch = ui.now;
		self.note_summary(doc);
	}

	/// Selects `anchor..head` (source offsets), scrolling the head into
	/// view.
	fn select<A: EditorHost>(&mut self, ui: &mut Ui<A>, anchor: usize, head: usize) {
		let hooks = hooks::<A>(self.id);
		self
			.editor
			.select_offsets(ui, anchor, head, &mut self.kit.views(&hooks));
		self.settle(ui);
		self.dirty = true;
		overlay::update(self, ui);
	}

	/// Scrolls to the heading link fragment `slug` names (a `#slug` link,
	/// as GitHub anchors headings: [`anchor`]) and puts the caret there;
	/// false when the document has none.
	pub fn goto_anchor<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		slug: &str,
	) -> bool {
		self.show(ui, doc);
		let want = anchor::fragment(slug);
		let mut slugs = Slugger::default();
		let mut found = None;
		self.editor.state().doc.descendants(&mut |node, pos, _, _| {
			if found.is_some() {
				return false;
			}
			if node.kind() == NodeType::Heading && slugs.unique(&heading_slug(node)) == want {
				found = Some(pos + 1);
			}
			!node.is_textblock()
		});
		let Some(pos) = found else {
			return false;
		};
		let at = self.editor.offset_of(pos);
		self.select(ui, at, at);
		self.place(ui, pos, 16.0);
		overlay::update(self, ui);
		self.epoch = ui.now;
		self.note_summary(doc);
		true
	}

	/// The user toggled README `<details>` element `details` (drawn by an
	/// HTML block's view) to `open`: it stays so when drawn again, and the
	/// blocks it folds follow at the next tick ([`wraps`]).
	fn details_toggled<A: 'static>(&mut self, ui: &Ui<A>, details: NodeId, open: bool) {
		let view = self.editor.view();
		let Some(pos) = view.node_from_dom(ui, details) else {
			return;
		};
		let (Some(node), Some(dom)) = (self.editor.state().doc.node_at(pos), view.node_dom(pos))
		else {
			return;
		};
		let Some(index) = nodes::descendants_with(ui, dom, "md-details")
			.iter()
			.position(|&d| d == details)
		else {
			return;
		};
		self.kit.set_details(&node.text_content(), index, open);
		self.dirty = true;
	}

	/// Whether a paste now takes Markdown (the clipboard's
	/// [`stencil_ui::MARKDOWN_FLAVOR`]) over plain text: the editor has
	/// focus and the selection is not inside code, where text pastes as
	/// it is.
	pub fn takes_markdown<A: 'static>(&self, ui: &Ui<A>) -> bool {
		let state = self.editor.state();
		ui.focused() == Some(self.editor.root())
			&& !state.selection.rfrom(&state.doc).parent().kind().is_code()
	}

	/// Gives the editor keyboard focus.
	pub fn focus<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if ui.focused() != Some(self.editor.root()) {
			ui.focus(self.editor.root());
		}
		self.epoch = ui.now;
		self.dirty = true;
	}

	/// Takes the selection over from the other mode (source offsets; the
	/// nearest caret positions), placed at the next [`Self::set_anchor`]
	/// or tick.
	pub const fn take_selection(&mut self, sel: Selection) {
		self.taken = Some(sel);
		self.dirty = true;
	}

	/// Places a selection taken over from the other mode.
	fn place_taken<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		if let Some(sel) = self.taken.take() {
			let len = self.editor.text().len();
			self.select(ui, sel.anchor.min(len), sel.head.min(len));
		}
	}

	/// The scroller's viewport (viewport px).
	fn viewport<A: 'static>(&self, ui: &Ui<A>) -> stencil_ui::gfx::Rect {
		ui.rect_now(self.root)
	}

	/// Where the view stands for the mode toggle (⌘E): the caret when it is
	/// on screen, else the top visible block.
	pub fn anchor<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> Anchor {
		ui.flush();
		let view = self.viewport(ui);
		let head = self.editor.state().selection.head();
		if let Some(rect) = self.editor.coords_at_pos(ui, head, 1)
			&& rect.y >= view.y
			&& rect.y + rect.h <= view.y + view.h
		{
			return Anchor { offset: self.editor.selection_offsets().1, y: rect.y - view.y };
		}
		let (offset, y) = self.top_block(ui);
		Anchor { offset, y }
	}

	/// The start of the textblock at the viewport's top (source offset) and
	/// its distance below the viewport's top.
	fn top_block<A: 'static>(&self, ui: &mut Ui<A>) -> (usize, f32) {
		ui.flush();
		let view = self.viewport(ui);
		let left = ui.rect_now(self.editor.root()).x + 1.0;
		let doc = &self.editor.state().doc;
		let Some(at) = self.editor.view().pos_at_coords(ui, left, view.y + 1.0) else {
			return (0, 0.0);
		};
		let rp = doc.resolve(TreeSelection::near(&doc.resolve(at.pos), 1).head());
		let pos = if rp.parent().is_textblock() {
			rp.start(rp.depth())
		} else {
			rp.pos()
		};
		let y = self
			.editor
			.coords_at_pos(ui, pos, 1)
			.map_or_default(|r| r.y - view.y);
		(self.editor.offset_of(pos), y)
	}

	/// Scrolls so `anchor.offset` sits `anchor.y` below the viewport's top
	/// (±0 px for a caret that has a position on screen), with the
	/// toggle's 150 ms cross-fade. A
	/// selection taken over is placed; without a range selection the caret
	/// goes to the anchor.
	pub fn set_anchor<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document, anchor: Anchor) {
		self.show(ui, doc);
		self.place_taken(ui);
		let at = anchor.offset.min(self.editor.text().len());
		if self.editor.state().selection.empty() {
			self.select(ui, at, at);
		}
		let pos = self.editor.pos_of(at);
		self.place(ui, pos, anchor.y);
		ui.remove_class(self.root, "mde-enter");
		ui.add_class(self.root, "mde-enter");
		self.fade = Some(ui.now);
		overlay::update(self, ui);
		self.note_summary(doc);
	}

	/// Scrolls so position `pos` sits `y` below the viewport's top: the
	/// sections it passes lay out on the way (`content-visibility`), so it
	/// measures again until it stands.
	fn place<A: 'static>(&self, ui: &mut Ui<A>, pos: usize, y: f32) {
		for _ in 0..4 {
			ui.flush();
			let Some(rect) = self.editor.coords_at_pos(ui, pos, 1) else {
				let doc = self.editor.state().doc.clone();
				view_input::reveal(self.editor.view(), ui, &doc, pos);
				continue;
			};
			let dy = rect.y - self.viewport(ui).y - y;
			if dy.abs() < 0.25 {
				return;
			}
			let (sx, sy) = {
				let s = ui.node(self.root).scroll;
				(s.x, s.y)
			};
			ui.set_scroll(self.root, sx, (sy + dy).max(0.0));
		}
	}

	/// The status summary: the block the caret is in and its position
	/// (`Heading 2 · Ln 12, Col 4`), what a selection spans, or how many
	/// blocks are selected. Kept current as the selection and the document
	/// change.
	pub fn summary(&self) -> &str {
		&self.summary
	}

	/// Remakes the summary when the selection or the document changed
	/// since it was made.
	fn note_summary(&mut self, doc: &Document) {
		let of = (self.editor.state().selection, doc.version);
		if self.summary_of == Some(of) {
			return;
		}
		self.summary_of = Some(of);
		let offsets = self.editor.selection_offsets();
		let state = self.editor.state();
		let sel = state.selection;
		if let Some(range) = blocks::block_selection(&state.doc, sel)
			&& (sel.is_node() || range.end_index - range.start_index > 1)
		{
			let n = range.end_index - range.start_index;
			self.summary = stencil_i18n::tr!("markdown_status.blocks_selected", count = n);
			return;
		}
		let kind = block_name(&state.doc, sel);
		// The editor's offsets lag a change to `doc` it has not read yet: they
		// may fall past the text or inside a character.
		let (anchor, head) = (doc.text.floor_char(offsets.0), doc.text.floor_char(offsets.1));
		if sel.empty() {
			let line = doc.text.byte_to_line(head);
			let start = doc.text.line_to_byte(line);
			let col = doc.text.byte_to_char(head) - doc.text.byte_to_char(start) + 1;
			self.summary =
				stencil_i18n::tr!("markdown_status.caret", kind = kind, line = line + 1, column = col,);
		} else {
			let n = doc.text.byte_to_char(anchor.max(head)) - doc.text.byte_to_char(anchor.min(head));
			self.summary = stencil_i18n::tr!("markdown_status.selected", kind = kind, count = n);
		}
	}

	/// The host's answer to [`EditorHost::asset`]: the bytes of image
	/// `path` (as written in the document), or why there are none. Decoding
	/// runs off the UI thread; the image shows once ready ([`Self::tick`]).
	pub fn asset<A: EditorHost>(
		&mut self,
		_ui: &mut Ui<A>,
		path: &str,
		bytes: Result<Arc<[u8]>, String>,
	) {
		self.kit.asset(path, bytes);
	}

	/// Inserts an image of `path` (relative to the document) at the
	/// selection: the host's answer to a pasted or picked image
	/// ([`EditorHost::paste_image`], [`EditorHost::pick_image`]). The
	/// transactions applied to `doc`, in order, for the host to forward.
	pub fn insert_image<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		path: &str,
	) -> Vec<Transaction> {
		self.show(ui, doc);
		let image = Image { src: path.to_owned(), alt: String::new(), title: None, tag: None };
		let hooks = hooks::<A>(self.id);
		if self
			.editor
			.run(ui, blocks::set_image(image), &mut self.kit.views(&hooks))
			.is_none()
		{
			return Vec::new();
		}
		let mut out = Vec::new();
		self.drain(ui, doc, &mut out);
		overlay::update(self, ui);
		// Every change is in `doc` already: the host hears of each.
		out.into_iter()
			.filter_map(|d| match d {
				Did::Edited(tx) => Some(tx),
				_ => None,
			})
			.collect()
	}

	/// Frees the uploaded images (the host calls it before dropping the
	/// view).
	pub fn release<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.kit.release(ui);
		if let Some(keys) = self.keys.take() {
			ui.remove(keys);
		}
	}

	/// Sets the stored versions the margin's change marks compare against
	/// (see [`stencil_code::CodeView::set_git_bases`]); `None` removes the
	/// marks.
	pub fn set_git_bases<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		bases: Option<stencil_code::git::Bases>,
	) {
		self.git.set_bases(bases);
		overlay::update_marks(self, ui, &doc.text);
	}

	/// The git changes (baseline, hunks).
	pub const fn changes(&self) -> &stencil_code::git::Changes {
		&self.git
	}

	/// Moves the caret to the next git change's first line (`back`: the
	/// previous one's), wrapping; false without changes.
	pub fn step_change<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		back: bool,
	) -> bool {
		let head = self.editor.selection_offsets().1.min(doc.text.len());
		let line = doc.text.byte_to_line(head);
		let Some(target) =
			stencil_code::git::step(self.git.hunks(), line, doc.text.len_lines() - 1, back)
		else {
			return false;
		};
		self.goto(ui, doc, doc.text.line_to_byte(target));
		true
	}

	/// Per frame, before layout: replays the document's changes, lands
	/// decoded images, highlights and git hunks, keeps a drag's autoscroll
	/// going and blinks the caret. The overlay follows once the frame is
	/// laid out ([`Self::fit`]). Returns whether more frames are needed.
	pub fn tick<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document, now: f64) -> bool {
		let _span = tracing::trace_span!("md_tick").entered();
		let mut more = false;
		if let Some(t) = self.fade
			&& now - t > 150.0
		{
			ui.remove_class(self.root, "mde-enter");
			self.fade = None;
		}
		more |= self.fade.is_some();
		if stencil_code::within(ui, self.root, "pip-moving") {
			// The morph lays the pane out once, at its final size: the
			// text, images, highlights, overlay, marks and the window wait
			// until it lands (then everything is measured again).
			let pull = self.git.pull(doc, now);
			if let Some(at) = pull.wake_at {
				ui.wake_at(at);
			}
			self.dirty = true;
			return more;
		}
		self.show(ui, doc);
		self.place_taken(ui);
		// The count's landings update the bar's label; marks done fading go.
		self.find.pull();
		if self.find.tick(ui, now) {
			self.dirty = true;
		}
		let hooks = hooks::<A>(self.id);
		more |= self.kit.tick(ui, self.editor.view_mut(), &hooks);
		let requests = self.kit.take_requests();
		if !requests.is_empty() {
			let id = self.id;
			ui.after(0.0, move |app: &mut A| {
				for path in requests {
					app.asset(id, &path);
				}
			});
		}
		if self.editor.dragging()
			&& let Some(at) = self.drag_at
		{
			self
				.editor
				.pointer_move(ui, at.x, at.y, &mut self.kit.views(&hooks));
			more = true;
		}
		let mut dids = Vec::new();
		self.drain(ui, doc, &mut dids);
		let shown = &self.editor.state().doc;
		if self.kit.take_folds() || !self.folded.as_ref().is_some_and(|d| d.ptr_eq(shown)) {
			let shown = shown.clone();
			wraps::apply(ui, self.editor.view(), &shown, &mut self.wrapped);
			self.folded = Some(shown);
		}
		dids.retain(|d| !matches!(d, Did::Nothing));
		// The host has no part in a tick: its changes wait for the next
		// report, which tells them first (a press handled before the timer
		// reported a later change first, and the file's replica took it
		// against a text it did not have).
		if !dids.is_empty() {
			if self.parked.is_empty() {
				let id = self.id;
				ui.after(0.0, move |app: &mut A| input::report(app, id, Vec::new()));
			}
			self.parked.extend(dids);
		}
		more |= chrome::tick(self, ui, now);
		let pull = self.git.pull(doc, now);
		if let Some(at) = pull.wake_at {
			ui.wake_at(at);
		}
		self.marks_due |= pull.landed;
		self.schedule_a11y(ui, doc, now);
		// A glance hides the overlay: nothing to blink.
		if !stencil_code::within(ui, self.root, "pip-glance") {
			overlay::blink(self, ui, now);
		}
		self.note_summary(doc);
		more
	}

	/// Once the frame is laid out (the host's post-layout pass, `Doc::fit`):
	/// lays the caret, selection, find marks and change marks over the text
	/// where this frame draws it, and steps the caret's glide. Measured in
	/// [`Self::tick`], before layout, they would trail text that a resize
	/// or an animated split reflows by a frame. A resize is not read here:
	/// the scroller's size observer ([`resized`]) marks the overlay dirty
	/// before this runs; what stays per frame is laying out what is due and
	/// the glide's step.
	pub fn fit<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let _span = tracing::trace_span!("md_fit").entered();
		// The morph lays the pane out at its final size once it lands.
		if stencil_code::within(ui, self.root, "pip-moving") {
			return;
		}
		if self.dirty {
			self.dirty = false;
			self.marks_due = false;
			overlay::update(self, ui);
			// Hunks below an edit shift with it until the next diff lands.
			self.git.follow(doc);
			overlay::update_marks(self, ui, &doc.text);
		} else if std::mem::take(&mut self.marks_due) {
			overlay::update_marks(self, ui, &doc.text);
		}
		// A glance hides the overlay: nothing to glide.
		if !stencil_code::within(ui, self.root, "pip-glance") && overlay::step_caret(self, ui, ui.now)
		{
			let now = ui.now;
			ui.wake_at(now);
		}
	}

	/// Publishes the accessibility window once the selection, the text,
	/// the scroll position and the size have held for [`a11y::A11Y_MS`].
	fn schedule_a11y<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, now: f64) {
		let of = (self.editor.state().selection, doc.version, ui.node(self.root).scroll, self.size);
		if self.a11y_of != Some(of) {
			self.a11y_of = Some(of);
			self.a11y_due = now + a11y::A11Y_MS;
		}
		if self.a11y_due > 0.0 && now >= self.a11y_due {
			self.a11y_due = 0.0;
			a11y::publish(self, ui, &doc.text);
		} else if self.a11y_due > now {
			ui.wake_at(self.a11y_due);
		}
	}

	/// An assistive technology selected `anchor..focus` in the window
	/// (byte offsets into its text): the editor's selection.
	fn select_window<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		anchor: usize,
		focus: usize,
		out: &mut Vec<Did>,
	) {
		let (Some(a), Some(h)) = (self.a11y.pos_at(anchor), self.a11y.pos_at(focus)) else {
			return;
		};
		let state = self.editor.state();
		let sel = TreeSelection::between(&state.doc, a, h, None);
		let mut tr = state.tr();
		tr.set_selection(sel);
		let hooks = hooks::<A>(self.id);
		self.editor.dispatch(ui, tr, &mut self.kit.views(&hooks));
		self.drain(ui, doc, out);
		self.epoch = ui.now;
		overlay::update(self, ui);
	}
}

/// The edits (old range, new length) that took the text from a view's
/// version through `changes`: a single change's own edits, else one edit
/// spanning them all; `None` for a reset (read everything).
fn outside_edits<'a>(
	mut changes: impl Iterator<Item = &'a Change>,
) -> Option<Vec<(Range<usize>, usize)>> {
	let first = changes.next()?;
	let edits = |c: &Change| -> Option<Vec<(Range<usize>, usize)>> {
		match c {
			Change::Edit(cs, _) => Some(
				cs.edits()
					.iter()
					.map(|e| (e.range.clone(), e.text.len()))
					.collect(),
			),
			Change::Append { at, len, .. } => Some(vec![(*at..*at, *len)]),
			Change::Reset => None,
		}
	};
	let mut list = edits(first)?;
	// Several changes: one edit covering them all (`start..old_end` of the
	// first text is `start..new_end` of the latest).
	let mut hull: Option<(usize, usize, usize)> = None;
	for next in changes {
		let (start, old_end, new_end) = match hull {
			Some(h) => h,
			None => hull_of(&list)?,
		};
		let more = edits(next)?;
		let Some((lo, hi, delta)) = span_of(&more) else {
			continue;
		};
		let end = new_end.max(hi);
		let old_end = end - new_end + old_end;
		hull = Some((start.min(lo), old_end, end.saturating_add_signed(delta)));
		list.clear();
	}
	if let Some((start, old_end, new_end)) = hull {
		list = vec![(start..old_end, new_end - start)];
	}
	Some(list)
}

/// The hull of one change's `edits` as (start, old end, new end).
fn hull_of(edits: &[(Range<usize>, usize)]) -> Option<(usize, usize, usize)> {
	let (lo, hi, delta) = span_of(edits)?;
	Some((lo, hi, hi.saturating_add_signed(delta)))
}

/// The first edit's start, the last's end and the length change of
/// `edits`.
fn span_of(edits: &[(Range<usize>, usize)]) -> Option<(usize, usize, isize)> {
	let lo = edits.first()?.0.start;
	let hi = edits.last()?.0.end;
	let delta = edits
		.iter()
		.map(|(r, n)| *n as isize - r.len() as isize)
		.sum();
	Some((lo, hi, delta))
}

/// Whether `node` is a mermaid diagram.
fn is_mermaid(node: &Node) -> bool {
	node.kind() == NodeType::CodeBlock
		&& node
			.attrs()
			.language()
			.is_some_and(|l| l.eq_ignore_ascii_case("mermaid"))
}

/// The slug of heading `node`, as the renderer slugs heading ids
/// ([`anchor::slug`] of the text it draws: raw HTML tags left out).
fn heading_slug(node: &Node) -> String {
	let mut text = String::new();
	for (child, ..) in node.content().iter_offsets() {
		if child.is_text() && !child.marks().has(MarkType::Html) {
			text.push_str(child.text_str());
		}
	}
	anchor::slug(&text)
}

/// The kind of block the selection is in, for the status summary.
fn block_name(doc: &Node, sel: TreeSelection) -> Cow<'static, str> {
	if let Some(node) = sel.selected_node(doc).filter(Node::is_block) {
		return match node.kind() {
			NodeType::CodeBlock if is_mermaid(&node) => stencil_i18n::tr!("markdown_block.diagram"),
			NodeType::CodeBlock | NodeType::FrontMatter => stencil_i18n::tr!("markdown_block.code"),
			NodeType::MathBlock => stencil_i18n::tr!("markdown_block.math"),
			NodeType::HtmlBlock => stencil_i18n::tr!("markdown_block.html"),
			NodeType::HorizontalRule => stencil_i18n::tr!("markdown_block.divider"),
			NodeType::Table => stencil_i18n::tr!("markdown_block.table"),
			NodeType::Heading | NodeType::Paragraph => text_name(&node, None),
			_ => stencil_i18n::tr!("markdown_block.text"),
		};
	}
	let rp = doc.resolve(sel.head());
	let outer = rp.depth().checked_sub(1).map(|d| rp.node(d));
	match rp.parent().kind() {
		NodeType::CodeBlock if is_mermaid(rp.parent()) => stencil_i18n::tr!("markdown_block.diagram"),
		NodeType::CodeBlock | NodeType::FrontMatter => stencil_i18n::tr!("markdown_block.code"),
		NodeType::HtmlBlock => stencil_i18n::tr!("markdown_block.html"),
		NodeType::TableCell | NodeType::TableHeader => stencil_i18n::tr!("markdown_block.table"),
		_ => text_name(rp.parent(), outer),
	}
}

/// The name of textblock `node` in `outer`.
fn text_name(node: &Node, outer: Option<&Node>) -> Cow<'static, str> {
	match node.attrs() {
		Attrs::Heading { level: 1, .. } => return stencil_i18n::tr!("markdown_block.heading_1"),
		Attrs::Heading { level: 2, .. } => return stencil_i18n::tr!("markdown_block.heading_2"),
		Attrs::Heading { level: 3, .. } => return stencil_i18n::tr!("markdown_block.heading_3"),
		Attrs::Heading { .. } => return stencil_i18n::tr!("markdown_block.heading"),
		_ => {},
	}
	match outer.map(|o| (o.kind(), o.attrs())) {
		Some((NodeType::ListItem, Attrs::ListItem { checked: Some(_) })) => {
			stencil_i18n::tr!("markdown_block.to_do")
		},
		Some((NodeType::ListItem, _)) => stencil_i18n::tr!("markdown_block.list_item"),
		Some((NodeType::Blockquote, _)) => stencil_i18n::tr!("markdown_block.quote"),
		Some((NodeType::Callout, _)) => stencil_i18n::tr!("markdown_block.callout"),
		_ => stencil_i18n::tr!("markdown_block.text"),
	}
}
