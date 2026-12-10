//! The editor over the view.
//!
//! An [`Editor`] owns the [`EditorState`], its [`DocView`], the file's
//! text with its [`Source`] (which turns every transaction into text edits
//! and outside text changes back into a step), the [`Keymap`], the input
//! rules' state and registered completion triggers. The host (the adapter
//! in `crates/editor`) feeds it the edit context's input
//! ([`Editor::before_input`], [`Editor::key_down`], the pointer calls),
//! applies the [`Output`]s it reports to the document's text and history,
//! hands outside changes back with [`Editor::read_text`], and paints the
//! caret and selection from the geometry calls.
//!
//! # Events
//!
//! Everything the host must act on is queued and taken with
//! [`Editor::take_events`], in order: [`EditorEvent::Changed`] for every
//! change of the text (the only place changes are reported:
//! [`Editor::dispatch`] and [`Editor::run`] return the same [`Output`] for
//! information), [`EditorEvent::SelectionChanged`], links to open, the
//! context menu, the link card, completion triggers and task toggles.
//!
//! # Input
//!
//! Text goes through [`keymap::wrap_selection`], then the input rules
//! (the typed text and the rule's conversion are separate changes, the
//! rule its own history group), then [`Transaction::insert_text`] with the
//! stored marks. Enter runs [`rules::handle_enter`] before the keymap.
//! Editing commands press their key name ([`keymap::edit_command_key`]) in
//! the keymap and fall back to the motion and deletion of
//! [`input`] (the browser acts
//! there; there is no native caret here). IME composition shows its text
//! through [`Editor::preedit`] (the host draws it at the caret; the
//! document does not change until the commit, after which the rules run).

#[cfg(test)]
mod tests;

use std::ops::Range;

use stencil_textbuf::EditKind;
use stencil_ui::{
	BeforeInput, EditCommand, EditContext, Key, KeyPress, Modifiers, NodeId, PointerButton,
	ScrollBehavior, Tag, Ui,
	gfx::{Rect, Size, Vec2},
};

use crate::edit::{
	commands::{
		self, Cx, blocks,
		core::{self, Active},
		list,
	},
	keymap::{self, ChordAction, Keymap},
	model::{Attrs, Fragment, MarkAttrs, MarkSet, MarkType, Node, NodeType, Slice},
	rules::{self, RuleRun},
	source::{self, Source, TextEdit},
	state::{EditorState, Selection, Transaction, UiEvent, gap_cursor_valid},
	transform::{Mappable, Mapping, Step},
	view::{
		DocView, NodeViews,
		input::{self, Unit, ViewLayout},
	},
};

/// The gap (px) kept between the caret and its scroll container's edge
/// when it is scrolled into view.
const SCROLL_MARGIN: f32 = 5.0;

/// A whole text read ahead for [`Editor::read_parsed`]: its tree and its
/// source index.
///
/// [`Parsed::of`] reads nothing but the text, so a host parses a file's
/// first text on a worker and hands the editor the result, where
/// [`Editor::read_text`] would parse it on the UI thread.
pub struct Parsed {
	/// The text.
	text:   String,
	/// Its document.
	doc:    Node,
	/// Its block spans.
	source: Source,
}

impl Parsed {
	/// Parses `text`.
	pub fn of(text: String) -> Self {
		let (doc, source) = Source::open(&text);
		Self { text, doc, source }
	}

	/// The text it was parsed from.
	pub fn text(&self) -> &str {
		&self.text
	}
}

/// A change the editor made to the text, for the host's document and
/// history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
	/// The text edits: ascending, non-overlapping ranges of the text before
	/// the change, each replaced by its text (one change set).
	pub edits:       Vec<TextEdit>,
	/// How it was made: typing and deleting runs coalesce into one undo
	/// group, everything else is its own.
	pub kind:        EditKind,
	/// Start a new undo group with this change even when it would coalesce
	/// (an input rule's conversion).
	pub break_group: bool,
	/// The selection before, as `(anchor, head)` offsets in the text before.
	pub before:      (usize, usize),
	/// The selection after, as `(anchor, head)` offsets in the text after.
	pub after:       (usize, usize),
}

/// Something the host acts on ([`Editor::take_events`]).
#[derive(Clone, Debug, PartialEq)]
pub enum EditorEvent {
	/// The text changed: apply the edits to the document and record them
	/// in its history.
	Changed(Output),
	/// The selection moved (or the document changed under it): repaint the
	/// caret and selection, break typing runs.
	SelectionChanged,
	/// Open a link's target (⌘-click; `true`: beside, ⌥⌘-click).
	Open(String, bool),
	/// The secondary button was pressed at viewport point (`x`, `y`), over
	/// document position `pos`: show the context menu.
	ContextMenu {
		/// Viewport x.
		x:   f32,
		/// Viewport y.
		y:   f32,
		/// The position under the point.
		pos: usize,
	},
	/// Show the link card (the `link` chord) for the link at the selection
	/// (`href`), or to link the selection (`None`).
	LinkCard {
		/// The target of the link at the selection.
		href: Option<String>,
	},
	/// A registered trigger is active or its query changed.
	Trigger {
		/// The host-supplied trigger identifier.
		id:    String,
		/// The trigger's document range.
		range: Range<usize>,
		/// What was typed after the trigger.
		query: String,
	},
	/// A previously active trigger has closed.
	TriggerExit {
		/// The host-supplied trigger identifier.
		id: String,
	},
	/// The to-do before position `pos` was toggled by a click on its box
	/// (already applied; its [`Changed`](Self::Changed) precedes this).
	ToggleTask(usize),
}

/// An IME composition in progress ([`Editor::preedit`]): the host draws
/// the marked text at the caret of `pos`; the document holds none of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preedit {
	/// The marked text.
	pub text:   String,
	/// The IME's selected byte range inside `text`.
	pub cursor: Option<(usize, usize)>,
	/// The document position it shows at, mapped through changes made
	/// while composing (a command the IME passed on).
	pub pos:    usize,
}

/// What caret motion remembers between moves.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Motion {
	/// The goal column (viewport x) of consecutive vertical moves.
	goal:  Option<f32>,
	/// The caret's side at a soft wrap: −1 draws it at the end of the line
	/// above (after a move to a line's end), 1 at the start of the next.
	assoc: i8,
}

impl Default for Motion {
	fn default() -> Self {
		Self { goal: None, assoc: 1 }
	}
}

/// A drag selecting with the primary button.
#[derive(Clone, Copy, Debug)]
struct Drag {
	/// The selection's anchor (by character).
	anchor: usize,
	/// The anchor's word, for a drag started by a double click.
	word:   Option<(usize, usize)>,
}

/// Where a registered trigger may begin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerStart {
	/// At the start of a text line.
	LineStart,
	/// At a word boundary.
	WordStart,
	/// At the start of text or after an ASCII space.
	SpaceStart,
	/// At any position.
	Anywhere,
}

/// A host-defined completion trigger and its placement rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
	/// Identifier delivered with trigger events.
	pub id:    String,
	/// Nonempty text that begins the query.
	pub text:  String,
	/// Allowed position of the trigger.
	pub start: TriggerStart,
}

/// The slash menu's trigger state.
#[derive(Clone, Debug, Default)]
struct Slash {
	/// A trigger is active.
	active:    bool,
	/// Identifier of the active trigger.
	id:        String,
	/// Its range.
	range:     Range<usize>,
	/// Its query.
	query:     String,
	/// A composition was open when it was last updated.
	composing: bool,
	/// The trigger dismissed with Esc (it stays closed until the caret
	/// leaves it or whitespace is typed).
	dismissed: Option<Range<usize>>,
}

/// The rich Markdown editor: state, view, source
/// sync, keymap, input rules and slash trigger.
///
/// Not tied to an app type: every call that touches the [`Ui`] is generic
/// over its app `A` and takes the host's [`NodeViews`] for it (as
/// [`DocView`] does), so a host stores the editor in a plain field.
pub struct Editor {
	/// The current state.
	state:         EditorState,
	/// The view drawing it.
	view:          DocView,
	/// The text's block spans (tree ↔ text).
	source:        Source,
	/// The text the source describes.
	text:          String,
	/// The key bindings.
	keymap:        Keymap,
	/// Whether `Mod` is ⌘.
	mac:           bool,
	/// Whether the text may change.
	editable:      bool,
	/// Caret motion memory.
	motion:        Motion,
	/// The drag selecting, if any.
	drag:          Option<Drag>,
	/// The IME composition, if any.
	preedit:       Option<Preedit>,
	/// The id of the last composition.
	composition:   u32,
	/// Registered completion triggers, in precedence order.
	triggers:      Vec<Trigger>,
	/// The active trigger.
	slash:         Slash,
	/// The head's rect after the last scroll into view, until taken.
	scroll_target: Option<Rect>,
	/// Events not yet taken.
	events:        Vec<EditorEvent>,
}

impl Editor {
	/// An editor of Markdown `src` in a new view appended to `parent`. The
	/// view's root becomes a multi-line edit context (the host focuses it
	/// and routes its input here); the caret starts at the document's start.
	pub fn mount<A: 'static>(
		ui: &mut Ui<A>,
		parent: NodeId,
		src: &str,
		views: &mut dyn NodeViews<A>,
	) -> Self {
		let _span = tracing::debug_span!("md_editor_mount", bytes = src.len()).entered();
		let (doc, source) = Source::open(src);
		let mut view = DocView::mount(ui, parent);
		ui.set_edit_context(view.root(), Some(EditContext { multiline: true, read_only: false }));
		view.update(ui, &doc, views);
		let mac = cfg!(target_os = "macos");
		Self {
			state: EditorState::new(doc),
			view,
			source,
			text: src.to_owned(),
			keymap: Keymap::new(mac),
			mac,
			editable: true,
			motion: Motion::default(),
			drag: None,
			preedit: None,
			composition: 0,
			triggers: Vec::new(),
			slash: Slash::default(),
			scroll_target: None,
			events: Vec::new(),
		}
	}

	/// Removes the view (telling `views` of every node view it drew).
	pub fn destroy<A: 'static>(self, ui: &mut Ui<A>, views: &mut dyn NodeViews<A>) {
		self.view.destroy(ui, views);
	}

	/// Replaces the completion triggers; earlier entries win ties.
	pub fn set_triggers(&mut self, triggers: Vec<Trigger>) {
		self.triggers = triggers
			.into_iter()
			.filter(|trigger| !trigger.text.is_empty())
			.collect();
		self.update_slash(&[], false);
	}

	/// The view's root element (`div.md`, the edit context).
	pub const fn root(&self) -> NodeId {
		self.view.root()
	}

	/// The view.
	pub const fn view(&self) -> &DocView {
		&self.view
	}

	/// The view, to redraw nodes whose host views changed
	/// ([`DocView::redraw`]).
	pub const fn view_mut(&mut self) -> &mut DocView {
		&mut self.view
	}

	/// The current state.
	pub const fn state(&self) -> &EditorState {
		&self.state
	}

	/// The text the editor's document is (what its edits applied to the
	/// host's text produce).
	pub fn text(&self) -> &str {
		&self.text
	}

	/// The commands' view of the layout, for running commands outside
	/// [`Self::run`].
	pub fn layout<'a, A: 'static>(&'a self, ui: &'a mut Ui<A>) -> ViewLayout<'a> {
		ViewLayout::new(&self.view, ui)
	}

	/// Whether the text may change.
	pub const fn editable(&self) -> bool {
		self.editable
	}

	/// Makes the text changeable or not: a read-only editor still moves
	/// its selection and copies; the edit context reports the flag.
	pub fn set_editable<A: 'static>(&mut self, ui: &mut Ui<A>, editable: bool) {
		if self.editable == editable {
			return;
		}
		self.editable = editable;
		let ctx = EditContext { multiline: true, read_only: !editable };
		ui.set_edit_context(self.view.root(), Some(ctx));
		if !editable {
			self.preedit = None;
			self.update_slash(&[], false);
		}
	}

	/// The events since the last call, in order.
	pub fn take_events(&mut self) -> Vec<EditorEvent> {
		std::mem::take(&mut self.events)
	}

	/// Applies `tr`: the state and view update,
	/// the text follows (queued as [`EditorEvent::Changed`]); a
	/// transaction asking for input rules
	/// ([`Meta::apply_input_rules`](crate::edit::state::Meta)) runs them
	/// after.
	pub fn dispatch<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		tr: Transaction,
		views: &mut dyn NodeViews<A>,
	) -> Output {
		let meta = tr.meta.apply_input_rules.clone();
		let kind = kind_of(&tr);
		let out = self.apply(ui, tr, kind, Motion::default(), views);
		self.follow_rules(ui, meta, views);
		out
	}

	/// Runs `cmd` with the view's layout and dispatches its transaction
	/// `None` when it does not apply.
	pub fn run<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		cmd: impl Fn(&mut Cx<'_>) -> bool,
		views: &mut dyn NodeViews<A>,
	) -> Option<Output> {
		if !self.editable {
			return None;
		}
		let tr = commands::run(&self.state, cmd, Some(&ViewLayout::new(&self.view, ui)))?;
		Some(self.dispatch(ui, tr, views))
	}

	/// Whether `cmd` applies.
	pub fn can(&self, cmd: impl Fn(&mut Cx<'_>) -> bool) -> bool {
		self.editable && commands::can(&self.state, cmd)
	}

	/// Runs one of the old editor's chord ids ([`keymap::chord_action`]):
	/// its command, or the link card ([`EditorEvent::LinkCard`]). Whether
	/// the id is known and acted on.
	pub fn run_chord<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		id: &str,
		views: &mut dyn NodeViews<A>,
	) -> bool {
		match keymap::chord_action(id) {
			Some(ChordAction::Run(handler)) => self.run(ui, |cx| handler(cx), views).is_some(),
			Some(ChordAction::LinkCard) => {
				let href = match self.mark_attributes(MarkType::Link) {
					Some(MarkAttrs::Link { href, .. }) => Some(href.to_string()),
					_ => None,
				};
				self.events.push(EditorEvent::LinkCard { href });
				true
			},
			None => false,
		}
	}

	/// Whether a node or mark is active in the selection.
	pub fn is_active(&self, active: Active) -> bool {
		let s = &self.state;
		core::is_active(&s.doc, s.selection, s.stored_marks.as_ref(), active)
	}

	/// The attributes of the first mark of `kind` at the selection.
	pub fn mark_attributes(&self, kind: MarkType) -> Option<MarkAttrs> {
		let s = &self.state;
		core::get_mark_attributes(&s.doc, s.selection, s.stored_marks.as_ref(), kind)
	}

	/// The attributes of the innermost node of `kind` in the selection.
	pub fn node_attributes(&self, kind: NodeType) -> Option<Attrs> {
		core::get_node_attributes(&self.state.doc, self.state.selection, kind)
	}

	/// The text changed outside the editor (Source mode, undo/redo, another
	/// window, a reload): `edits` are ascending, non-overlapping ranges of
	/// the old text, each replaced by that many bytes of `new_src` (the new
	/// text). The touched blocks are re-read and swapped in with one step,
	/// so the selection maps; `selection` (offsets `(anchor, head)` in
	/// `new_src`, e.g. an undo's) replaces it. Reports no
	/// [`EditorEvent::Changed`] (the text is already the host's).
	pub fn read_text<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		edits: &[(Range<usize>, usize)],
		new_src: &str,
		selection: Option<(usize, usize)>,
		views: &mut dyn NodeViews<A>,
	) {
		let _span = tracing::trace_span!("md_editor_read_text", edits = edits.len()).entered();
		let old = self.state.clone();
		let step = self.source.read_edits(&self.state.doc, edits, new_src);
		self.text.clear();
		self.text.push_str(new_src);
		self.preedit = None;
		let mut tr = self.state.tr();
		if let Some(step) = step
			&& let Err(e) = tr.step(step)
		{
			// The source and the tree disagree: read the text afresh.
			tracing::warn!("outside change did not apply to the tree: {e}");
			let (doc, source) = Source::open(new_src);
			self.reopen(doc, source);
			tr = self.state.tr();
		}
		self.land(ui, &old, tr, selection, views);
	}

	/// [`Self::read_text`] for a whole text read ahead ([`Parsed`]): its
	/// tree and index are taken as parsed, and nothing is parsed here. The
	/// text replaces all the editor held (a file's first showing);
	/// `selection` is as there.
	pub fn read_parsed<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		parsed: Parsed,
		selection: Option<(usize, usize)>,
		views: &mut dyn NodeViews<A>,
	) {
		let _span =
			tracing::trace_span!("md_editor_read_parsed", bytes = parsed.text.len()).entered();
		let old = self.state.clone();
		let Parsed { text, doc, source } = parsed;
		self.text = text;
		self.preedit = None;
		self.reopen(doc, source);
		let tr = self.state.tr();
		self.land(ui, &old, tr, selection, views);
	}

	/// Starts over on `doc` and the `source` index of its text.
	fn reopen(&mut self, doc: Node, source: Source) {
		self.source = source;
		self.state = EditorState::new(doc);
		// No mapping leads into the fresh tree.
		self.drag = None;
	}

	/// Applies `tr`, an outside change of the text (never history's;
	/// `selection`, offsets in the new text, replaces the mapped one), and
	/// brings the view, the caret and the listeners up to it. `old` is the
	/// state before the change.
	fn land<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		old: &EditorState,
		mut tr: Transaction,
		selection: Option<(usize, usize)>,
		views: &mut dyn NodeViews<A>,
	) {
		tr.meta.add_to_history = Some(false);
		tr.meta.prevent_clear_document = true;
		if let Some((anchor, head)) = selection {
			let doc = tr.doc().clone();
			let (a, h) = (self.source.pos_of(&doc, anchor), self.source.pos_of(&doc, head));
			tr.set_selection(Selection::between(&doc, a, h, None));
		}
		let (state, trs) = self.state.apply_transaction(tr);
		self.state = state;
		self.motion = Motion::default();
		self.map_held(&trs);
		self.view.update(ui, &self.state.doc, views);
		self.sync_caret(ui);
		if self.state.selection != old.selection || !self.state.doc.ptr_eq(&old.doc) {
			self.events.push(EditorEvent::SelectionChanged);
		}
		self.update_slash(&trs, false);
	}

	/// Handles the edit context's text input ([`BeforeInput`]); whether it
	/// was handled (the host prevents the event then). A read-only editor
	/// swallows text and edits but still moves the selection and copies.
	/// [`BeforeInput::Select`] (offsets into the host's accessibility text
	/// window) is the host's to map: it calls [`Self::select_offsets`].
	pub fn before_input<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		input: &BeforeInput,
		views: &mut dyn NodeViews<A>,
	) -> bool {
		match input {
			BeforeInput::Insert(text) => {
				if self.editable {
					self.insert(ui, text, views);
				}
				true
			},
			BeforeInput::Preedit { text, cursor } => {
				if self.editable {
					self.compose(ui, text, *cursor, views);
				}
				true
			},
			BeforeInput::Command(cmd) => self.command(ui, *cmd, views),
			BeforeInput::Paste(text) => {
				if self.editable {
					self.paste(ui, text, views);
				}
				true
			},
			BeforeInput::Select { .. } => false,
		}
	}

	/// Handles a key press before the text input system sees it
	/// (`prosemirror-view`'s `handleKeyDown`): Esc closes the slash trigger;
	/// plain Enter runs the input rules; then the keymap. Whether it was
	/// handled (the host prevents the key then, and no command follows).
	/// While a slash menu is open the host routes ↑ ↓ ⏎ Tab to its menu
	/// first.
	pub fn key_down<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		press: &KeyPress,
		views: &mut dyn NodeViews<A>,
	) -> bool {
		if self.preedit.is_some() {
			return false;
		}
		let plain = plain(press.mods);
		if press.key == Key::Escape && plain && self.slash.active {
			self.update_slash(&[], true);
			return true;
		}
		if !self.editable {
			return false;
		}
		if matches!(press.key, Key::Backspace | Key::Delete)
			&& plain
			&& self.delete_picked_blocks(ui, views)
		{
			return true;
		}
		if press.key == Key::Enter
			&& plain
			&& let Some(run) = rules::handle_enter(&self.state)
		{
			self.apply_run(ui, run, views);
			return true;
		}
		let tr = self
			.keymap
			.handle(&self.state, press, Some(&ViewLayout::new(&self.view, ui)));
		let Some(tr) = tr else {
			return false;
		};
		let kind = match press.key {
			Key::Backspace | Key::Delete => EditKind::Delete,
			Key::Enter if plain => EditKind::Insert,
			_ => kind_of(&tr),
		};
		self.apply(ui, tr, kind, Motion::default(), views);
		true
	}

	/// A button press at viewport point (`x`, `y`) with the platform's
	/// click count; whether the editor took it.
	///
	/// Secondary: [`EditorEvent::ContextMenu`] (the caret moves there unless
	/// the press is in the selection). Primary: a task box toggles its
	/// to-do, ⌘-click (Ctrl elsewhere) on a link opens it, a press left of
	/// the column selects the block there (block selection: its innermost
	/// list item, else its top-level block); else one click places the
	/// caret (an atom is node-selected, ⇧ extends), two select a word,
	/// three the whole text of the textblock (a block without text is
	/// node-selected), and a drag follows ([`Self::pointer_move`]).
	#[allow(clippy::too_many_arguments, reason = "a pointer event's fields")]
	pub fn pointer_down<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		x: f32,
		y: f32,
		button: PointerButton,
		clicks: u32,
		mods: Modifiers,
		views: &mut dyn NodeViews<A>,
	) -> bool {
		let root = self.view.root();
		let doc = self.state.doc.clone();
		match button {
			PointerButton::Primary => {},
			PointerButton::Secondary => {
				let Some(at) = self.view.pos_at_coords(ui, x, y) else {
					return false;
				};
				let sel = self.state.selection;
				if at.pos < sel.from() || at.pos > sel.to() {
					let near = Selection::near(&doc.resolve(at.pos), 1);
					self.select(ui, near, Motion::default(), true, views);
				}
				self
					.events
					.push(EditorEvent::ContextMenu { x, y, pos: at.pos });
				return true;
			},
			_ => return false,
		}
		self.drag = None;
		let hit = ui
			.hit_test(x, y)
			.filter(|&h| h == root || ui.ancestors(h).any(|a| a == root));
		if let Some(hit) = hit {
			let chain: Vec<NodeId> = std::iter::once(hit)
				.chain(ui.ancestors(hit))
				.take_while(|&n| n != root)
				.collect();
			if let Some(&cb) = chain.iter().find(|&&n| ui.has_class(n, "cb")) {
				if let Some(item) = self.view.node_from_dom(ui, cb)
					&& self.run(ui, list::toggle_task(item), views).is_some()
				{
					self.events.push(EditorEvent::ToggleTask(item));
				}
				return true;
			}
			// ⌘-click, or Ctrl-click on a PC: hosts report both as `primary`.
			if mods.primary
				&& let Some(&a) = chain.iter().find(|&&n| ui.node(n).tag() == Some(Tag::A))
				&& let Some(href) = self.link_href(ui, a)
			{
				self.events.push(EditorEvent::Open(href, mods.alt));
				return true;
			}
		}
		ui.focus(root);
		let column = ui.rect_now(root);
		let margin = x < column.x;
		let Some(at) = self
			.view
			.pos_at_coords(ui, if margin { column.x + 1.0 } else { x }, y)
		else {
			return false;
		};
		if margin {
			return self.pick_block_at(ui, at.pos, views);
		}
		let sel = match clicks {
			2 => input::word_selection(&doc, at.pos).or_else(|| input::clicked_leaf(&doc, at.inside)),
			n if n >= 3 => input::textblock_selection(&doc, at.inside),
			_ if mods.shift => {
				Some(Selection::between(&doc, self.state.selection.anchor(), at.pos, None))
			},
			_ => input::clicked_leaf(&doc, at.inside).or_else(|| Some(caret_near(&doc, at.pos))),
		};
		let Some(sel) = sel else {
			return true;
		};
		self.drag = match (clicks, sel) {
			(2, Selection::Text { anchor, head }) => {
				Some(Drag { anchor, word: Some((anchor.min(head), anchor.max(head))) })
			},
			(1, Selection::Text { anchor, .. }) => Some(Drag { anchor, word: None }),
			_ => None,
		};
		self.select(ui, sel, Motion::default(), true, views);
		true
	}

	/// Selects the word at viewport point (`x`, `y`) (an inline leaf there is
	/// node-selected); a point inside a range selection keeps it. A finger's
	/// long press does this before its context menu, as iOS selects on a
	/// hold.
	pub fn select_word_at<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		x: f32,
		y: f32,
		views: &mut dyn NodeViews<A>,
	) {
		let Some(at) = self.view.pos_at_coords(ui, x, y) else {
			return;
		};
		let sel = self.state.selection;
		if !sel.empty() && (sel.from()..=sel.to()).contains(&at.pos) {
			return;
		}
		let doc = self.state.doc.clone();
		let word =
			input::word_selection(&doc, at.pos).or_else(|| input::clicked_leaf(&doc, at.inside));
		if let Some(word) = word {
			self.select(ui, word, Motion::default(), true, views);
		}
	}

	/// The pointer moved to (`x`, `y`) with the primary button down: a drag
	/// extends the selection to the point (by words after a double click),
	/// scrolling the scroll container when the point is past its edge. The
	/// host sends the last point again every frame while [`Self::dragging`]
	/// for the autoscroll to continue. Whether a drag is on.
	pub fn pointer_move<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		x: f32,
		y: f32,
		views: &mut dyn NodeViews<A>,
	) -> bool {
		let Some(drag) = self.drag else {
			return false;
		};
		let at = match input::scroller(ui, self.view.root()) {
			Some(s) => input::autoscroll(ui, s, x, y),
			None => Vec2::new(x, y),
		};
		let Some(at) = self.view.pos_at_coords(ui, at.x, at.y) else {
			return true;
		};
		let doc = self.state.doc.clone();
		let sel = match (drag.word, input::word_selection(&doc, at.pos)) {
			(Some((a0, a1)), Some(w)) if at.pos < a0 => Selection::text(a1, w.from().min(a0)),
			(Some((a0, a1)), Some(w)) => Selection::text(a0, w.to().max(a1)),
			_ => Selection::between(&doc, drag.anchor, at.pos, None),
		};
		self.select(ui, sel, Motion::default(), true, views);
		true
	}

	/// Moves the positions held across changes through `trs` into the new
	/// document: a drag's anchor (and word), for a change landing mid-drag
	/// (a reload, another window), and the composition's, for a command run
	/// while composing (one the IME passed on, such as deleting the line).
	fn map_held(&mut self, trs: &[Transaction]) {
		if (self.drag.is_none() && self.preedit.is_none()) || !trs.iter().any(|t| t.doc_changed()) {
			return;
		}
		let mapping = mapping_of(trs);
		if let Some(drag) = &mut self.drag {
			drag.anchor = mapping.map(drag.anchor, 1);
			drag.word = drag
				.word
				.map(|(from, to)| (mapping.map(from, 1), mapping.map(to, 1)));
		}
		if let Some(preedit) = &mut self.preedit {
			preedit.pos = mapping.map(preedit.pos, 1);
		}
	}

	/// The primary button was released: the drag ends. Whether one was on.
	pub const fn pointer_up(&mut self) -> bool {
		self.drag.take().is_some()
	}

	/// Whether a drag is selecting.
	pub const fn dragging(&self) -> bool {
		self.drag.is_some()
	}

	/// The caret (viewport px, zero width, as tall as its line) of an empty
	/// text selection; `None` for other selections or when it is not laid
	/// out.
	pub fn caret_rect<A: 'static>(&self, ui: &mut Ui<A>) -> Option<Rect> {
		let head = self.state.selection.cursor()?;
		self.view.coords_at_pos(ui, head, self.motion.assoc)
	}

	/// Appends the rects (viewport px) of a visible range selection (text,
	/// or everything) to `out`.
	pub fn selection_rects<A: 'static>(&self, ui: &mut Ui<A>, out: &mut Vec<Rect>) {
		let sel = self.state.selection;
		if sel.visible() && !sel.empty() {
			self.view.selection_rects(ui, sel.from(), sel.to(), out);
		}
	}

	/// The gap cursor (a zero-height line between blocks, viewport px).
	pub fn gap_cursor_rect<A: 'static>(&self, ui: &mut Ui<A>) -> Option<Rect> {
		match self.state.selection {
			Selection::Gap { pos } => self.view.coords_at_pos(ui, pos, 1),
			_ => None,
		}
	}

	/// The border box (viewport px) of the selected node.
	pub fn node_selection_rect<A: 'static>(&self, ui: &mut Ui<A>) -> Option<Rect> {
		match self.state.selection {
			Selection::Node { from, .. } => {
				let dom = self.view.node_dom(from)?;
				ui.flush();
				Some(ui.rect_now(dom))
			},
			_ => None,
		}
	}

	/// The screen rect of document position `pos` ([`DocView::coords_at_pos`]),
	/// to place menus (the slash menu at its range's start).
	pub fn coords_at_pos<A: 'static>(&self, ui: &mut Ui<A>, pos: usize, side: i8) -> Option<Rect> {
		self.view.coords_at_pos(ui, pos, side)
	}

	/// The IME composition in progress: its text shows at
	/// [`Self::caret_rect`].
	pub const fn preedit(&self) -> Option<&Preedit> {
		self.preedit.as_ref()
	}

	/// The document's Markdown conventions (line endings, bullets, …), for
	/// writing clipboard flavors of any slice with [`source::write_slice`].
	pub const fn style(&self) -> &source::Style {
		self.source.style()
	}

	/// The offset in [`Self::text`] of document position `pos`
	/// ([`Source::offset_of`]): inside text, the byte that draws it; on
	/// hidden syntax, the nearest caret's.
	pub fn offset_of(&self, pos: usize) -> usize {
		self.source.offset_of(&self.state.doc, pos)
	}

	/// The document position of offset `offset` in [`Self::text`]
	/// ([`Source::pos_of`]): the nearest caret position.
	pub fn pos_of(&self, offset: usize) -> usize {
		self.source.pos_of(&self.state.doc, offset)
	}

	/// The selection as `(anchor, head)` offsets in [`Self::text`].
	pub fn selection_offsets(&self) -> (usize, usize) {
		let doc = &self.state.doc;
		let sel = self.state.selection;
		(self.source.offset_of(doc, sel.anchor()), self.source.offset_of(doc, sel.head()))
	}

	/// Selects from text offset `anchor` to `head` (the nearest caret
	/// positions), scrolling the head into view.
	pub fn select_offsets<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		anchor: usize,
		head: usize,
		views: &mut dyn NodeViews<A>,
	) {
		let doc = self.state.doc.clone();
		let (a, h) = (self.source.pos_of(&doc, anchor), self.source.pos_of(&doc, head));
		self.select(ui, Selection::between(&doc, a, h, None), Motion::default(), false, views);
	}

	/// The selection head's rect (viewport px) after the last scroll into
	/// view, once: the host may bring it into view in containers outside
	/// its own scroll container.
	pub const fn scroll_target(&mut self) -> Option<Rect> {
		self.scroll_target.take()
	}

	/// The selection as the rendered document reads (the plain text Copy
	/// puts on the clipboard): its text without Markdown syntax, list items
	/// under their drawn markers, a table's cells as tab-separated rows
	/// ([`source::write_slice_plain`]); `None` for an empty selection.
	pub fn copy_text(&self) -> Option<String> {
		let sel = self.state.selection;
		(!sel.empty()).then(|| source::write_slice_plain(&sel.content(&self.state.doc)))
	}

	/// The selection's Markdown, as Copy as Markdown copies it
	/// ([`source::write_slice`]); `None` for an empty selection.
	pub fn copy_markdown(&self) -> Option<String> {
		let sel = self.state.selection;
		(!sel.empty())
			.then(|| source::write_slice(&sel.content(&self.state.doc), self.source.style()))
	}

	// -----------------------------------------------------------------
	// Applying changes

	/// Applies `tr` (and what the state's hooks append): new state, text
	/// edits through the source, view update, scroll, events.
	fn apply<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		tr: Transaction,
		kind: EditKind,
		motion: Motion,
		views: &mut dyn NodeViews<A>,
	) -> Output {
		let before = self.selection_offsets();
		let old = self.state.clone();
		let (state, trs) = self.state.apply_transaction(tr);
		let changed = trs.iter().any(|t| t.doc_changed());
		let edits = if changed {
			let mapping = mapping_of(&trs);
			let edits = self
				.source
				.write_tr(&old.doc, &state.doc, &mapping, &self.text);
			apply_edits(&mut self.text, &edits);
			edits
		} else {
			Vec::new()
		};
		self.map_held(&trs);
		let scroll = trs.iter().any(Transaction::scrolled_into_view);
		let break_group = trs
			.iter()
			.any(|t| t.meta.close_history || t.meta.from_input_rule);
		self.state = state;
		self.motion = motion;
		if changed {
			self.view.update(ui, &self.state.doc, views);
		}
		if scroll {
			self.scroll_head(ui);
		}
		self.sync_caret(ui);
		let out = Output { edits, kind, break_group, before, after: self.selection_offsets() };
		if !out.edits.is_empty() {
			self.events.push(EditorEvent::Changed(out.clone()));
		}
		if changed || old.selection != self.state.selection {
			self.events.push(EditorEvent::SelectionChanged);
		}
		self.update_slash(&trs, false);
		out
	}

	/// Applies an input rule's run: the typed text (typing), then the
	/// conversion (its own group).
	fn apply_run<A: 'static>(&mut self, ui: &mut Ui<A>, run: RuleRun, views: &mut dyn NodeViews<A>) {
		if let Some(typed) = run.typed {
			self.apply(ui, typed, EditKind::Insert, Motion::default(), views);
		}
		let mut rule = run.rule;
		rule.scroll_into_view();
		self.apply(ui, rule, EditKind::Other, Motion::default(), views);
	}

	/// Runs the input rules over text a transaction inserted at a position.
	fn follow_rules<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		meta: Option<(usize, String)>,
		views: &mut dyn NodeViews<A>,
	) {
		let Some((from, text)) = meta else {
			return;
		};
		let to = from + text.len();
		if to <= self.state.doc.content().size()
			&& let Some(run) = rules::handle_text_input(&self.state, from, to, &text)
		{
			self.apply_run(ui, run, views);
		}
	}

	/// Sets the selection (with the motion memory to keep), scrolling its
	/// head into view.
	fn select<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		sel: Selection,
		motion: Motion,
		pointer: bool,
		views: &mut dyn NodeViews<A>,
	) {
		if sel == self.state.selection {
			self.motion = motion;
			self.scroll_head(ui);
			self.sync_caret(ui);
			return;
		}
		let mut tr = self.state.tr();
		tr.set_selection(sel);
		tr.scroll_into_view();
		tr.meta.pointer = pointer;
		self.apply(ui, tr, EditKind::Other, motion, views);
	}

	// -----------------------------------------------------------------
	// Input

	/// Typed (or AT-inserted) text.
	fn insert<A: 'static>(&mut self, ui: &mut Ui<A>, text: &str, views: &mut dyn NodeViews<A>) {
		if self.preedit.is_some() {
			self.commit(ui, text, views);
			return;
		}
		if let Some(tr) = keymap::wrap_selection(&self.state, text) {
			self.apply(ui, tr, EditKind::Other, Motion::default(), views);
			return;
		}
		self.fill_gap(ui, views);
		let sel = self.state.selection;
		if let Some(run) = rules::handle_text_input(&self.state, sel.from(), sel.to(), text) {
			self.apply_run(ui, run, views);
			return;
		}
		let mut tr = self.state.tr();
		tr.insert_text(text, None);
		tr.scroll_into_view();
		self.apply(ui, tr, EditKind::Insert, Motion::default(), views);
	}

	/// Typing at a gap cursor first puts the block text goes in there (a
	/// paragraph) and the caret in it (`prosemirror-gapcursor`'s
	/// `beforeinput`).
	fn fill_gap<A: 'static>(&mut self, ui: &mut Ui<A>, views: &mut dyn NodeViews<A>) {
		let Selection::Gap { pos } = self.state.selection else {
			return;
		};
		let r = self.state.doc.resolve(pos);
		let Some(block) = core::default_block_at(r.parent().content_match_at(r.index(r.depth())))
			.and_then(|kind| kind.create_and_fill(None, Fragment::empty(), MarkSet::none()))
		else {
			return;
		};
		let mut tr = self.state.tr();
		if let Err(e) = tr.insert(pos, Fragment::from_node(block)) {
			tracing::warn!("no block fits the gap cursor: {e}");
			return;
		}
		tr.set_selection(Selection::cursor_at(pos + 1));
		self.apply(ui, tr, EditKind::Insert, Motion::default(), views);
	}

	/// An IME composition update: it starts (deleting a range selection),
	/// changes, or (empty) is canceled.
	fn compose<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		text: &str,
		cursor: Option<(usize, usize)>,
		views: &mut dyn NodeViews<A>,
	) {
		if text.is_empty() {
			if self.preedit.take().is_some() {
				self.update_slash(&[], false);
			}
			return;
		}
		if self.preedit.is_none() {
			self.composition += 1;
			self.fill_gap(ui, views);
			if !self.state.selection.empty() {
				let mut tr = self.state.tr();
				tr.delete_selection();
				tr.meta.composition = Some(self.composition);
				self.apply(ui, tr, EditKind::Delete, Motion::default(), views);
			}
		}
		let pos = self.state.selection.head();
		self.preedit = Some(Preedit { text: text.to_owned(), cursor, pos });
		self.update_slash(&[], false);
	}

	/// The composition's committed text goes in, then the input rules run.
	fn commit<A: 'static>(&mut self, ui: &mut Ui<A>, text: &str, views: &mut dyn NodeViews<A>) {
		self.preedit = None;
		if !text.is_empty() {
			let mut tr = self.state.tr();
			tr.insert_text(text, None);
			tr.meta.composition = Some(self.composition);
			tr.scroll_into_view();
			self.apply(ui, tr, EditKind::Insert, Motion::default(), views);
		}
		if let Some(run) = rules::handle_composition_end(&self.state) {
			self.apply_run(ui, run, views);
		}
	}

	/// Pasted text: Markdown parsed into a slice (inside code, plain text).
	fn paste<A: 'static>(&mut self, ui: &mut Ui<A>, text: &str, views: &mut dyn NodeViews<A>) {
		self.fill_gap(ui, views);
		let mut tr = self.state.tr();
		let sel = self.state.selection;
		if sel.rfrom(&self.state.doc).parent().kind().is_code() {
			tr.insert_text(&text.replace("\r\n", "\n"), None);
		} else {
			let parsed = source::parse(text);
			let content = keep_edge_spaces(parsed.doc.content(), text);
			let slice = Slice::max_open(content, true);
			match single_node(&slice) {
				Some(node) => {
					tr.replace_selection_with(node, false);
				},
				None => {
					tr.replace_selection(&slice);
				},
			}
		}
		tr.scroll_into_view();
		tr.meta.ui_event = Some(UiEvent::Paste);
		self.apply(ui, tr, EditKind::Paste, Motion::default(), views);
	}

	/// Copy (and Cut): the selection's text ([`Self::copy_text`]) goes to
	/// the clipboard, with its Markdown and that Markdown's HTML.
	fn copy<A: 'static>(&mut self, ui: &mut Ui<A>, cut: bool, views: &mut dyn NodeViews<A>) -> bool {
		let sel = self.state.selection;
		if sel.empty() {
			return false;
		}
		let slice = sel.content(&self.state.doc);
		let markdown = source::write_slice(&slice, self.source.style());
		let html = crate::html::render(&markdown);
		ui.copy_markdown(source::write_slice_plain(&slice), html, markdown);
		if cut && self.editable {
			let mut tr = self.state.tr();
			tr.delete_selection();
			tr.scroll_into_view();
			tr.meta.ui_event = Some(UiEvent::Cut);
			self.apply(ui, tr, EditKind::Other, Motion::default(), views);
		}
		true
	}

	/// An editing command: the keymap by key name, else the native motion
	/// or deletion.
	fn command<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		cmd: EditCommand,
		views: &mut dyn NodeViews<A>,
	) -> bool {
		use EditCommand as C;
		match cmd {
			C::Copy => return self.copy(ui, false, views),
			C::Cut => return self.copy(ui, true, views),
			C::Undo | C::Redo | C::Paste | C::Yank => return false,
			C::ScrollToStart | C::ScrollToEnd => {
				if let Some(s) = input::scroller(ui, self.view.root()) {
					let top = if cmd == C::ScrollToStart {
						0.0
					} else {
						ui.max_scroll(s)[1]
					};
					let left = ui.node(s).scroll[0];
					ui.scroll_to(s, left, top, ScrollBehavior::Auto);
				}
				return true;
			},
			_ => {},
		}
		let edits = matches!(
			cmd,
			C::DeleteBackward
				| C::DeleteForward
				| C::DeleteWordBackward
				| C::DeleteWordForward
				| C::DeleteToLineStart
				| C::DeleteToLineEnd
				| C::InsertNewline
				| C::InsertTab
		);
		if edits && !self.editable {
			return true;
		}
		if matches!(cmd, C::DeleteBackward | C::DeleteForward) && self.delete_picked_blocks(ui, views)
		{
			return true;
		}
		if cmd == C::InsertNewline
			&& let Some(run) = rules::handle_enter(&self.state)
		{
			self.apply_run(ui, run, views);
			return true;
		}
		if self.editable
			&& let Some(name) = keymap::edit_command_key(cmd, self.mac)
		{
			let tr =
				self
					.keymap
					.handle_name(&self.state, name, Some(&ViewLayout::new(&self.view, ui)));
			if let Some(tr) = tr {
				let kind = match cmd {
					C::DeleteBackward
					| C::DeleteForward
					| C::DeleteWordBackward
					| C::DeleteWordForward
					| C::DeleteToLineStart
					| C::DeleteToLineEnd => EditKind::Delete,
					C::InsertNewline => EditKind::Insert,
					_ => kind_of(&tr),
				};
				self.apply(ui, tr, kind, Motion::default(), views);
				return true;
			}
		}
		match cmd {
			C::MoveLeft { extend } => self.move_h(ui, -1, Unit::Char, extend, views),
			C::MoveRight { extend } => self.move_h(ui, 1, Unit::Char, extend, views),
			C::MoveWordLeft { extend } => self.move_h(ui, -1, Unit::Word, extend, views),
			C::MoveWordRight { extend } => self.move_h(ui, 1, Unit::Word, extend, views),
			C::MoveLineStart { extend } | C::MoveParagraphBackward { extend } => {
				self.move_line(ui, -1, extend, views);
			},
			C::MoveLineEnd { extend } | C::MoveParagraphForward { extend } => {
				self.move_line(ui, 1, extend, views);
			},
			C::MoveUp { extend } => self.move_v(ui, -1, extend, views),
			C::MoveDown { extend } => self.move_v(ui, 1, extend, views),
			C::MoveDocStart { extend } => self.move_doc(ui, -1, extend, views),
			C::MoveDocEnd { extend } => self.move_doc(ui, 1, extend, views),
			C::PageUp { extend } => self.move_page(ui, -1, extend, views),
			C::PageDown { extend } => self.move_page(ui, 1, extend, views),
			C::DeleteBackward => self.delete(ui, -1, Unit::Char, views),
			C::DeleteForward => self.delete(ui, 1, Unit::Char, views),
			C::DeleteWordBackward => self.delete(ui, -1, Unit::Word, views),
			C::DeleteWordForward => self.delete(ui, 1, Unit::Word, views),
			C::DeleteToLineStart => self.delete(ui, -1, Unit::Line, views),
			C::DeleteToLineEnd => self.delete(ui, 1, Unit::Line, views),
			C::SelectAll => {
				let all = Selection::all(&self.state.doc);
				self.select(ui, all, Motion::default(), false, views);
			},
			C::Cancel => return self.cancel(ui, views),
			C::InsertTab => return false,
			_ => {},
		}
		true
	}

	/// Esc: closes the slash trigger, else selects the block around the
	/// selection (the old editor's layers; the host closes its own menus
	/// first). Not handled when a block is already selected.
	fn cancel<A: 'static>(&mut self, ui: &mut Ui<A>, views: &mut dyn NodeViews<A>) -> bool {
		if self.slash.active {
			self.update_slash(&[], true);
			return true;
		}
		let sel = self.state.selection;
		if sel
			.selected_node(&self.state.doc)
			.is_some_and(|n| n.is_block())
		{
			return false;
		}
		let tr = commands::run(&self.state, blocks::select_block, None);
		match tr {
			Some(tr) => {
				self.apply(ui, tr, EditKind::Other, Motion::default(), views);
				true
			},
			None => false,
		}
	}

	/// A press left of the column: the block around position `pos` is
	/// node-selected (block selection).
	fn pick_block_at<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		pos: usize,
		views: &mut dyn NodeViews<A>,
	) -> bool {
		let doc = self.state.doc.clone();
		let mut tr = self.state.tr();
		tr.set_selection(caret_near(&doc, pos));
		if !blocks::select_block(&mut Cx { tr: &mut tr, dry: false, layout: None }) {
			return false;
		}
		tr.meta.pointer = true;
		self.apply(ui, tr, EditKind::Other, Motion::default(), views);
		true
	}

	/// ⌫ / ⌦ on a block selection (a selected block, or a text selection
	/// over whole sibling blocks, more than one) deletes the blocks
	/// ([`blocks::delete_blocks`]); whether it did.
	fn delete_picked_blocks<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		views: &mut dyn NodeViews<A>,
	) -> bool {
		let doc = &self.state.doc;
		let sel = self.state.selection;
		let picked = blocks::block_selection(doc, sel)
			.is_some_and(|r| sel.is_node() || r.end_index - r.start_index > 1);
		if !picked {
			return false;
		}
		let Some(tr) = commands::run(&self.state, blocks::delete_blocks, None) else {
			return false;
		};
		self.apply(ui, tr, EditKind::Delete, Motion::default(), views);
		true
	}

	/// The target of the link drawn by element `a`.
	fn link_href<A: 'static>(&self, ui: &Ui<A>, a: NodeId) -> Option<String> {
		let pos = self.view.pos_from_dom(ui, a, 0, 1)?;
		let node = self.state.doc.resolve(pos).node_after()?;
		match &node.marks().get(MarkType::Link)?.attrs {
			MarkAttrs::Link { href, .. } => Some(href.to_string()),
			MarkAttrs::None => None,
		}
	}

	// -----------------------------------------------------------------
	// Native motion and deletion

	/// ← / → by grapheme or word.
	fn move_h<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		dir: i8,
		unit: Unit,
		extend: bool,
		views: &mut dyn NodeViews<A>,
	) {
		let sel =
			input::horizontal(&self.view, &self.state.doc, self.state.selection, dir, unit, extend);
		if let Some(sel) = sel {
			self.select(ui, sel, Motion::default(), false, views);
		}
	}

	/// ⌘← / ⌘→: the visual line's edge.
	fn move_line<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		dir: i8,
		extend: bool,
		views: &mut dyn NodeViews<A>,
	) {
		let doc = self.state.doc.clone();
		let sel = self.state.selection;
		let head = if extend {
			sel.head()
		} else if dir < 0 {
			sel.from()
		} else {
			sel.to()
		};
		let Some((pos, assoc)) = input::line_edge(&self.view, ui, &doc, head, self.motion.assoc, dir)
		else {
			return;
		};
		let next = if extend {
			Selection::between(&doc, sel.anchor(), pos, None)
		} else {
			Selection::cursor_at(pos)
		};
		self.select(ui, next, Motion { goal: None, assoc }, false, views);
	}

	/// ↑ / ↓ with the goal column.
	fn move_v<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		dir: i8,
		extend: bool,
		views: &mut dyn NodeViews<A>,
	) {
		let doc = self.state.doc.clone();
		let m = self.motion;
		let v = input::vertical(
			&self.view,
			ui,
			&doc,
			self.state.selection,
			(dir, extend),
			(m.assoc, m.goal),
		);
		if let Some(v) = v {
			self.select(ui, v.selection, Motion { goal: v.goal, assoc: 1 }, false, views);
		}
	}

	/// ⌘↑ / ⌘↓: the document's start or end.
	fn move_doc<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		dir: i8,
		extend: bool,
		views: &mut dyn NodeViews<A>,
	) {
		let doc = self.state.doc.clone();
		let target = if dir < 0 {
			Selection::at_start(&doc)
		} else {
			Selection::at_end(&doc)
		};
		let next = if extend {
			Selection::between(&doc, self.state.selection.anchor(), target.head(), None)
		} else {
			target
		};
		self.select(ui, next, Motion::default(), false, views);
	}

	/// Page up / down.
	fn move_page<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		dir: i8,
		extend: bool,
		views: &mut dyn NodeViews<A>,
	) {
		let doc = self.state.doc.clone();
		let sel = self.state.selection;
		let s = input::scroller(ui, self.view.root());
		let m = self.motion;
		let Some((pos, goal)) =
			input::page(&self.view, ui, &doc, s, (sel.head(), m.assoc), (dir, m.goal))
		else {
			return;
		};
		let anchor = if extend { sel.anchor() } else { pos };
		let next = Selection::between(&doc, anchor, pos, Some(dir));
		self.select(ui, next, Motion { goal, assoc: 1 }, false, views);
	}

	/// A deletion no keymap command handled: the browser's own (a
	/// grapheme, a word, to the visual line's edge, an inline leaf).
	fn delete<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		dir: i8,
		unit: Unit,
		views: &mut dyn NodeViews<A>,
	) {
		let sel = self.state.selection;
		if !sel.is_text() {
			return;
		}
		let doc = self.state.doc.clone();
		let range = if sel.empty() {
			input::delete_range(&self.view, ui, &doc, (sel.head(), self.motion.assoc), dir, unit)
		} else {
			Some((sel.from(), sel.to()))
		};
		let Some((from, to)) = range else {
			return;
		};
		let mut tr = self.state.tr();
		if let Err(e) = tr.delete(from, to) {
			tracing::warn!("deleting {from}..{to} failed: {e}");
			return;
		}
		tr.scroll_into_view();
		self.apply(ui, tr, EditKind::Delete, Motion::default(), views);
	}

	// -----------------------------------------------------------------
	// Geometry

	/// The selection head's rect: the caret, the selected node's box, the
	/// gap cursor's line.
	fn head_rect<A: 'static>(&self, ui: &mut Ui<A>) -> Option<Rect> {
		match self.state.selection {
			Selection::Node { from, .. } => {
				let dom = self.view.node_dom(from)?;
				ui.flush();
				Some(ui.rect_now(dom))
			},
			sel => self.view.coords_at_pos(ui, sel.head(), self.motion.assoc),
		}
	}

	/// Scrolls the selection's head into view (its block first when it is
	/// not laid out).
	fn scroll_head<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let rect = if let Some(r) = self.head_rect(ui) {
			r
		} else {
			input::reveal(&self.view, ui, &self.state.doc, self.state.selection.head());
			let Some(r) = self.head_rect(ui) else {
				return;
			};
			r
		};
		if let Some(s) = input::scroller(ui, self.view.root()) {
			input::scroll_rect_into_view(ui, s, rect, SCROLL_MARGIN);
		}
		self.scroll_target = self.head_rect(ui);
	}

	/// Reports the caret to the edit context (the IME's candidate window
	/// opens beside it).
	fn sync_caret<A: 'static>(&self, ui: &mut Ui<A>) {
		if let Some(r) = self.head_rect(ui) {
			let rect = Rect::from_origin_size(r.origin(), r.size().max(Size::new(1.0, 1.0)));
			ui.set_edit_caret(self.view.root(), rect);
		}
	}

	// -----------------------------------------------------------------
	// Slash trigger

	/// Updates the slash trigger after `trs` (`exit`: true on Esc) and queues
	/// what changed.
	fn update_slash(&mut self, trs: &[Transaction], exit: bool) {
		let prev = self.slash.clone();
		let mut next = prev.clone();
		if exit {
			next.dismissed = if prev.active {
				Some(prev.range.clone())
			} else {
				prev.dismissed.clone()
			};
			next.active = false;
		} else {
			let composing = self.preedit.is_some();
			next.composing = composing;
			if let Some(d) = &next.dismissed
				&& trs.iter().any(|t| t.doc_changed())
			{
				let mapping = mapping_of(trs);
				next.dismissed = Some(mapping.map(d.start, 1)..mapping.map(d.end, 1));
			}
			let sel = self.state.selection;
			next.active = false;
			if self.editable && (sel.empty() || composing) {
				match find_trigger(&self.state.doc, sel.from(), &self.triggers) {
					Some((id, range, query)) => {
						if let Some(d) = &next.dismissed
							&& (range.start != d.start || inserted_whitespace(trs))
						{
							next.dismissed = None;
						}
						if next.dismissed.is_none() {
							next.active = true;
							next.id = id;
							next.range = range;
							next.query = query;
						}
					},
					None => next.dismissed = None,
				}
			}
		}
		if !next.active {
			next.range = 0..0;
			next.query.clear();
		}
		if prev.active && (!next.active || prev.id != next.id) {
			self
				.events
				.push(EditorEvent::TriggerExit { id: prev.id.clone() });
		}
		if next.active
			&& (!prev.active
				|| prev.id != next.id
				|| prev.range != next.range
				|| prev.query != next.query)
		{
			self.events.push(EditorEvent::Trigger {
				id:    next.id.clone(),
				range: next.range.clone(),
				query: next.query.clone(),
			});
		}
		self.slash = next;
	}
}

/// The positions of the document before `trs` into the one after them.
fn mapping_of(trs: &[Transaction]) -> Mapping {
	let mut mapping = Mapping::new();
	for t in trs {
		mapping.append_mapping(t.mapping());
	}
	mapping
}

/// Applies ascending, non-overlapping `edits` (old coordinates) to `text`.
fn apply_edits(text: &mut String, edits: &[TextEdit]) {
	for e in edits.iter().rev() {
		text.replace_range(e.range.clone(), &e.text);
	}
}

/// How a dispatched transaction was made, from its metadata.
const fn kind_of(tr: &Transaction) -> EditKind {
	match tr.meta.ui_event {
		Some(UiEvent::Paste | UiEvent::Drop) => EditKind::Paste,
		_ => EditKind::Other,
	}
}

/// Whether no modifier is held.
const fn plain(m: Modifiers) -> bool {
	!(m.shift || m.secondary || m.alt || m.primary)
}

/// The selection a click at `pos` makes: a caret in inline content, a gap
/// cursor where one may be, else the nearest selection.
fn caret_near(doc: &Node, pos: usize) -> Selection {
	let r = doc.resolve(pos);
	if r.parent().inline_content() {
		Selection::cursor_at(pos)
	} else if gap_cursor_valid(&r) {
		Selection::gap(pos)
	} else {
		Selection::near(&r, 1)
	}
}

/// Pasted Markdown that is one paragraph, with the spaces and tabs around
/// `text` the parse dropped put back as text, so inline content pasted
/// into a line keeps its spacing from the neighbors (as a plain-text
/// paste would). Other content is returned as parsed.
fn keep_edge_spaces(content: &Fragment, text: &str) -> Fragment {
	let para = match content.first_child() {
		Some(p) if content.child_count() == 1 && p.kind() == NodeType::Paragraph => p,
		_ => return content.clone(),
	};
	let blank = |c: char| c == ' ' || c == '\t';
	let body = text.trim_end_matches(['\r', '\n']);
	let lead = &body[..body.len() - body.trim_start_matches(blank).len()];
	let trail = &body[body.trim_end_matches(blank).len()..];
	if body.trim_matches(blank).is_empty() {
		return content.clone();
	}
	let have = para.text_content();
	let have_lead = have.len() - have.trim_start_matches(blank).len();
	let have_trail = have.len() - have.trim_end_matches(blank).len();
	let (add_lead, add_trail) =
		(&lead[have_lead.min(lead.len())..], &trail[..trail.len().saturating_sub(have_trail)]);
	if add_lead.is_empty() && add_trail.is_empty() {
		return content.clone();
	}
	let text_frag = |s: &str| {
		if s.is_empty() {
			Fragment::empty()
		} else {
			Fragment::from_node(Node::text_node(s, MarkSet::none()))
		}
	};
	let inline = text_frag(add_lead)
		.append(para.content())
		.append(&text_frag(add_trail));
	Fragment::from_node(para.copy(inline))
}

/// The node of a closed single-node slice (pasted as that node,
/// `prosemirror-view`'s `sliceSingleNode`).
fn single_node(slice: &Slice) -> Option<Node> {
	(slice.open_start == 0 && slice.open_end == 0 && slice.content.child_count() == 1)
		.then(|| slice.content.child(0).clone())
}

/// Finds the closest registered trigger before the caret, using registry order
/// for ties.
fn find_trigger(
	doc: &Node,
	pos: usize,
	triggers: &[Trigger],
) -> Option<(String, Range<usize>, String)> {
	let resolved = doc.resolve(pos);
	let before = resolved.node_before()?;
	let text = before.text()?;
	let start = resolved.parent_offset().saturating_sub(text.len());
	let preceding = (start > 0)
		.then(|| {
			resolved
				.parent()
				.text_between(0, start, Some(""), Some("\0"))
		})
		.and_then(|s| s.chars().next_back());
	let mut best: Option<(&Trigger, stencil_textbuf::trigger::Match<'_>)> = None;
	for trigger in triggers {
		let policy = match trigger.start {
			TriggerStart::LineStart => stencil_textbuf::trigger::Start::Line,
			TriggerStart::WordStart => stencil_textbuf::trigger::Start::Word,
			TriggerStart::SpaceStart => stencil_textbuf::trigger::Start::Space,
			TriggerStart::Anywhere => stencil_textbuf::trigger::Start::Anywhere,
		};
		if let Some(found) =
			stencil_textbuf::trigger::find(text, text.len(), &trigger.text, policy, preceding)
			&& best
				.as_ref()
				.is_none_or(|(_, old)| found.range.start > old.range.start)
		{
			best = Some((trigger, found));
		}
	}
	let (trigger, found) = best?;
	let start = pos - text.len();
	Some((trigger.id.clone(), start + found.range.start..pos, found.query.to_owned()))
}

/// Whether `trs` inserted any whitespace.
fn inserted_whitespace(trs: &[Transaction]) -> bool {
	trs.iter().flat_map(|t| t.steps()).any(|step| {
		let slice = match step {
			Step::Replace(s) => &s.slice,
			Step::ReplaceAround(s) => &s.slice,
			_ => return false,
		};
		slice
			.content
			.text_between(0, slice.content.size(), Some("\n"), None)
			.chars()
			.any(char::is_whitespace)
	})
}
