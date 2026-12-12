//! The editor's input: the scroller's handlers hand key presses, text input
//! and the pointer to [`stencil_markdown::edit::Editor`], the Markdown
//! chords ([`super::keys`]) to
//! [`Editor::run_chord`](stencil_markdown::edit::Editor::run_chord),
//! undo and redo to the document, and the context menu's commands.
//!
//! Every handler re-borrows the editor and its document through
//! [`EditorHost::editor`] ([`with`]), catching the editor up with the
//! document first, and gives the borrow back before telling the host what
//! happened ([`report`]: `edited`, `selection_changed`, `refused`, `open`,
//! `menu`).

use stencil_code::{Document, MenuContext, OpenTarget};
use stencil_math::Vec2;
use stencil_ui::{
	BeforeInput, EditCommand, Event, EventKind, Key, KeyPress, Modifiers, NodeId, PointerButton, Ui,
};

use super::{MarkdownEditor, chrome, hooks, keys::Chord, overlay};
use crate::{EditorHost, EditorMut};

/// What a handler did, reported to the host after the borrow.
pub enum Did {
	/// Nothing.
	Nothing,
	/// The selection moved.
	Moved,
	/// An edit was applied to the document.
	Edited(stencil_textbuf::Transaction),
	/// Refused: read-only.
	Refused,
	/// Open a link (`true`: beside).
	Open(OpenTarget, bool),
	/// Show the context menu at viewport point.
	Menu(Vec2),
	/// Ask the host for a clipboard image.
	PasteImage,
	/// Ask the host's picker for an image to insert at the selection (the
	/// slash palette's Image); without a picker, an image whose path the
	/// user types goes in.
	PickImage,
}

/// Runs `f` on block `id`'s editor and document, the editor caught up with
/// the document first; the status summary is remade after.
pub fn with<A: EditorHost, R>(
	app: &mut A,
	id: u64,
	f: impl FnOnce(&mut MarkdownEditor, &mut Ui<A>, &mut Document) -> R,
) -> Option<R> {
	let EditorMut { ui, view, doc } = app.editor(id)?;
	let mut doc = doc?;
	let ed = view.markdown_mut()?;
	ed.show(ui, &doc);
	let r = f(ed, ui, &mut doc);
	chrome::after(ed, ui);
	ed.note_summary(&doc);
	Some(r)
}

/// Undoes (`redo`: redoes) the last edit of block `id`'s rendered editor,
/// as ⌘Z does (a phone's Undo in the top bar).
pub fn history_step<A: EditorHost>(app: &mut A, id: u64, redo: bool) {
	if let Some(did) = with(app, id, |ed, ui, doc| ed.history(ui, doc, redo)) {
		report(app, id, vec![did]);
	}
}

/// Tells the host what a handler did, after what the editor's last tick
/// did (already in the document before it).
pub fn report<A: EditorHost>(app: &mut A, id: u64, dids: Vec<Did>) {
	let parked = app
		.editor(id)
		.and_then(|EditorMut { view, .. }| view.markdown_mut())
		.map_or_default(|ed| std::mem::take(&mut ed.parked));
	for did in parked.into_iter().chain(dids) {
		match did {
			Did::Nothing => {},
			Did::Moved => app.selection_changed(id),
			Did::Edited(tx) => {
				app.edited(id, &tx);
				app.selection_changed(id);
			},
			Did::Refused => app.refused(id),
			Did::Open(target, beside) => {
				let mods = Modifiers { primary: true, alt: beside, ..Modifiers::default() };
				app.open(id, &target, mods);
			},
			Did::Menu(..) => {},
			Did::PasteImage => {
				app.paste_image(id);
			},
			Did::PickImage => {
				if !app.pick_image(id)
					&& let Some(txs) = with(app, id, |ed, ui, doc| ed.insert_image(ui, doc, ""))
					&& !txs.is_empty()
				{
					report(app, id, txs.into_iter().map(Did::Edited).collect());
				}
			},
		}
	}
}

/// Attaches the editor's handlers: input to the focus node (`view`, the
/// editor's root), the pointer to the scroller (`root`: a press beside the
/// column lands on its line).
pub fn wire<A: EditorHost>(ui: &mut Ui<A>, root: NodeId, view: NodeId, id: u64) {
	ui.on(root, EventKind::BeforeInput, move |app: &mut A, ev| before_input(app, id, ev));
	ui.on(root, EventKind::KeyDown, move |app: &mut A, ev| keydown(app, id, ev));
	ui.on(root, EventKind::PointerDown, move |app: &mut A, ev| pointerdown(app, id, ev));
	ui.on(root, EventKind::PointerMove, move |app: &mut A, ev| pointermove(app, id, ev));
	ui.on(root, EventKind::PointerUp, move |app: &mut A, _ev| pointerup(app, id));
	ui.on(root, EventKind::Click, move |app: &mut A, ev| tap(app, id, ev));
	ui.on(root, EventKind::PointerLeave, move |app: &mut A, _ev| {
		let _ = with(app, id, |ed, ui, _| chrome::leave(ed, ui));
	});
	ui.on(root, EventKind::Scroll, move |app: &mut A, _ev| {
		let _ = with(app, id, |ed, ui, _| {
			chrome::scrolled(ed, ui);
			// The IME window follows the caret.
			overlay::update(ed, ui);
		});
	});
	ui.on(view, EventKind::Focus, move |app: &mut A, _ev| {
		let _ = with(app, id, |ed, ui, _| {
			ed.epoch = ui.now;
			overlay::update(ed, ui);
		});
	});
	ui.on(view, EventKind::Blur, move |app: &mut A, _ev| {
		let mut out = Vec::new();
		let _ = with(app, id, |ed, ui, doc| {
			ed.editor
				.close_math(ui, &mut ed.kit.views(&hooks::<A>(ed.id)));
			ed.drain(ui, doc, &mut out);
			overlay::update(ed, ui);
		});
		report(app, id, out);
	});
	ui.on(root, EventKind::DragOver, move |app: &mut A, ev| {
		let _ = with(app, id, |ed, ui, _| chrome::drag_over(ed, ui, ev));
	});
	ui.on(root, EventKind::DragLeave, move |app: &mut A, _ev| {
		let _ = with(app, id, |ed, ui, _| chrome::drag_leave(ed, ui));
	});
	ui.on(root, EventKind::Drop, move |app: &mut A, ev| chrome::drop(app, id, ev));
}

/// Whether `target` is a field of the chrome (its keys and text are its
/// own).
fn in_field<A: 'static>(ui: &Ui<A>, target: NodeId) -> bool {
	ui.closest(target, "input,textarea").is_some()
}

/// Whether `cmd` would change the text.
const fn edits(cmd: EditCommand) -> bool {
	!matches!(
		cmd,
		EditCommand::MoveLeft { .. }
			| EditCommand::MoveRight { .. }
			| EditCommand::MoveWordLeft { .. }
			| EditCommand::MoveWordRight { .. }
			| EditCommand::MoveLineStart { .. }
			| EditCommand::MoveLineEnd { .. }
			| EditCommand::MoveParagraphBackward { .. }
			| EditCommand::MoveParagraphForward { .. }
			| EditCommand::MoveUp { .. }
			| EditCommand::MoveDown { .. }
			| EditCommand::MoveDocStart { .. }
			| EditCommand::MoveDocEnd { .. }
			| EditCommand::PageUp { .. }
			| EditCommand::PageDown { .. }
			| EditCommand::ScrollToStart
			| EditCommand::ScrollToEnd
			| EditCommand::SelectAll
			| EditCommand::Copy
			| EditCommand::Cancel
	)
}

impl MarkdownEditor {
	/// Text input from the edit context: undo and redo are the document's,
	/// a paste without text asks the host for an image, the rest is the
	/// editor's. Whether it was handled.
	pub(super) fn input<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		input: &BeforeInput,
		out: &mut Vec<Did>,
	) -> bool {
		let editable = self.editor.editable() && !doc.read_only();
		match input {
			BeforeInput::Command(EditCommand::Undo) => out.push(self.history(ui, doc, false)),
			BeforeInput::Command(EditCommand::Redo) => out.push(self.history(ui, doc, true)),
			BeforeInput::Paste(text) if text.is_empty() => {
				out.push(if editable {
					Did::PasteImage
				} else {
					Did::Refused
				});
			},
			BeforeInput::Select { anchor, focus } => {
				self.select_window(ui, doc, *anchor, *focus, out);
				return true;
			},
			_ => {
				let edit = match input {
					BeforeInput::Command(cmd) => edits(*cmd),
					_ => true,
				};
				if edit && !editable {
					out.push(Did::Refused);
					return true;
				}
				if let BeforeInput::Command(cmd @ (EditCommand::Copy | EditCommand::Cut)) = input
					&& chrome::clipboard::copy_blocks(self, ui, doc, *cmd == EditCommand::Cut, out)
				{
					return true;
				}
				let handled =
					self
						.editor
						.before_input(ui, input, &mut self.kit.views(&hooks::<A>(self.id)));
				self.drain(ui, doc, out);
				overlay::update(self, ui);
				return handled;
			},
		}
		overlay::update(self, ui);
		true
	}

	/// A key press: the chrome's menus first, then Esc closes the find bar,
	/// then the editor's keymap. Whether it was handled.
	fn key<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		press: &KeyPress,
		out: &mut Vec<Did>,
	) -> bool {
		if chrome::key(self, ui, press, out) {
			// What a menu ran on the key (a slash choice) reaches the
			// document.
			self.drain(ui, doc, out);
			overlay::update(self, ui);
			return true;
		}
		if press.key == Key::Escape && press.mods == Modifiers::default() && self.find.is_open() {
			self.close_find(ui);
			return true;
		}
		let handled = self
			.editor
			.key_down(ui, press, &mut self.kit.views(&hooks::<A>(self.id)));
		self.drain(ui, doc, out);
		if handled {
			overlay::update(self, ui);
		}
		handled
	}
}

/// `BeforeInput`: typing, composition, commands, paste.
fn before_input<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if in_field(app.ui(), ev.target) {
		return;
	}
	let Some(input) = ev.before_input.take() else {
		return;
	};
	let mut out = Vec::new();
	let handled = with(app, id, |ed, ui, doc| ed.input(ui, doc, &input, &mut out));
	if handled == Some(true) {
		ev.prevent();
	} else {
		ev.before_input = Some(input);
	}
	report(app, id, out);
}

/// Key presses: the host's own keys stay the host's; Markdown chords and
/// the editor's keymap act before the text system's commands.
fn keydown<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	if app.keeps(&press) || in_field(app.ui(), ev.target) {
		return;
	}
	if let Some(chord) = app.markdown_chord(&press)
		&& run_chord(app, id, chord)
	{
		ev.prevent();
		return;
	}
	// Find's keys are the code view's (⌘F, ⌘G / ⇧⌘G).
	if let Some(chord) = app.chord(&press)
		&& super::find_chord(app, id, chord)
	{
		ev.prevent();
		return;
	}
	let mut out = Vec::new();
	if with(app, id, |ed, ui, doc| ed.key(ui, doc, &press, &mut out)) == Some(true) {
		ev.prevent();
	}
	report(app, id, out);
}

/// The key strip's ⇥ (`out`: ⇤) on block `id`: Tab (⇧Tab) as a hardware
/// keyboard presses it, so it nests (lifts) the list item at the caret, or
/// moves to the next (previous) table cell; a read-only document refuses it.
pub fn indent<A: EditorHost>(app: &mut A, id: u64, out: bool) {
	let press = KeyPress::new(Key::Tab, Modifiers { shift: out, ..Modifiers::default() });
	let mut dids = Vec::new();
	let _ = with(app, id, |ed, ui, doc| {
		if ed.editor.editable() {
			ed.key(ui, doc, &press, &mut dids);
		} else {
			dids.push(Did::Refused);
		}
	});
	report(app, id, dids);
}

/// Runs a Markdown chord, returning whether the selection accepts it
/// (⌘D duplicates only in block selection, else the key stays the
/// host's).
pub fn run_chord<A: EditorHost>(app: &mut A, id: u64, chord: Chord) -> bool {
	let mut out = Vec::new();
	let ran = with(app, id, |ed, ui, doc| {
		let state = ed.editor.state();
		if chord == Chord::Duplicate
			&& stencil_markdown::edit::commands::blocks::block_selection(&state.doc, state.selection)
				.is_none()
		{
			return false;
		}
		if !ed.editor.editable() && chord != Chord::Link && !matches!(chord, Chord::ExtendBlocks(_)) {
			out.push(Did::Refused);
			return true;
		}
		let ran = ed
			.editor
			.run_chord(ui, chord.id(), &mut ed.kit.views(&hooks::<A>(id)));
		ed.drain(ui, doc, &mut out);
		overlay::update(ed, ui);
		ran
	});
	report(app, id, out);
	ran == Some(true)
}

/// A press ([`press`]), taken unless a finger's: its primary press waits
/// for the tap ([`tap`]), so a pan from it scrolls the document and a long
/// press opens the context menu instead of selecting as it goes.
fn pointerdown<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if app.ui().direct(ev.pointer) && ev.button == PointerButton::Primary {
		// Focus stays where it is: scrolling brings up no keyboard.
		ev.keep_focus();
		return;
	}
	if press(app, id, ev) {
		ev.prevent();
	}
}

/// A finger's tap: the primary press it held back ([`pointerdown`]).
fn tap<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	if app.ui().direct(ev.pointer) {
		press(app, id, ev);
	}
}

/// Primary press: the editor's (caret, words, blocks, atoms, task boxes,
/// ⌘-click links, the margin); a link opens on any click while read-only;
/// secondary: the context menu, after a finger's long press selected the
/// word under it. Whether the editor took the press.
fn press<A: EditorHost>(app: &mut A, id: u64, ev: &Event) -> bool {
	let (x, y, button, clicks, mods, target) =
		(ev.x, ev.y, ev.button, ev.clicks, ev.mods, ev.target);
	if !matches!(button, PointerButton::Primary | PointerButton::Secondary) {
		return false;
	}
	let touch = app.ui().direct(ev.pointer);
	let adds_languages = app.adds_languages();
	let mut out = Vec::new();
	let took = with(app, id, |ed, ui, doc| {
		// Kit's buttons (figures' Copy and Open) and the chrome take their
		// own presses.
		if ui.closest(target, "button,input,textarea").is_some()
			|| chrome::press(ed, ui, target, adds_languages)
		{
			return false;
		}
		if button == PointerButton::Primary
			&& !ed.editor.editable()
			&& let Some(t) = link_target(ui, target)
		{
			out.push(Did::Open(t, mods.alt));
			return true;
		}
		// Beside the column (its padding, the scroller's sides) a press
		// lands on the line there; left of the text it selects blocks.
		let r = ui.rect_now(ed.editor.root());
		let x = if x > r.x { x.min(r.x + r.w - 1.0) } else { x };
		let y = y.clamp(r.y + 1.0, (r.y + r.h - 1.0).max(r.y + 1.0));
		let views = &mut ed.kit.views(&hooks::<A>(id));
		if touch && button == PointerButton::Secondary {
			ed.editor.select_word_at(ui, x, y, views);
		}
		let took = ed
			.editor
			.pointer_down(ui, x, y, button, clicks, mods, views);
		ed.drain(ui, doc, &mut out);
		if ed.editor.dragging() {
			// A tap's press is over: no drag follows it.
			if touch {
				ed.editor.pointer_up();
			} else {
				ed.drag_at = Some(Vec2::new(x, y));
				ui.set_pointer_capture(ed.root);
			}
		}
		ed.epoch = ui.now;
		overlay::update(ed, ui);
		took
	});
	for did in &mut out {
		if let Did::Menu(pos) = *did {
			let at = with(app, id, |ed, ui, _| MenuContext::Text {
				selection: !ed.editor.state().selection.empty(),
				target:    link_target(ui, target),
				read_only: !ed.editor.editable(),
				block:     ed.chrome.clipboard.menu.block.is_some(),
				diagram:   ed.chrome.clipboard.menu.diagram.is_some(),
			});
			if let Some(at) = at {
				app.menu(id, pos.x, pos.y, at);
			}
			*did = Did::Nothing;
		}
	}
	report(app, id, out);
	took == Some(true)
}

/// Pointer moves: a drag extends the selection; otherwise the chrome's
/// hover affordances.
fn pointermove<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let (x, y, target) = (ev.x, ev.y, ev.target);
	let mut out = Vec::new();
	let _ = with(app, id, |ed, ui, doc| {
		if !ed.editor.dragging() {
			chrome::hover(ed, ui, x, y, target);
			return;
		}
		ed.drag_at = Some(Vec2::new(x, y));
		ed.editor
			.pointer_move(ui, x, y, &mut ed.kit.views(&hooks::<A>(id)));
		ed.drain(ui, doc, &mut out);
		overlay::update(ed, ui);
	});
	report(app, id, out);
}

/// Release: ends a drag.
fn pointerup<A: EditorHost>(app: &mut A, id: u64) {
	let _ = with(app, id, |ed, ui, _| {
		if ed.editor.pointer_up() {
			ui.release_pointer_capture();
		}
		ed.drag_at = None;
	});
}

/// The link target under `node`, if any.
fn link_target<A: 'static>(ui: &Ui<A>, node: NodeId) -> Option<OpenTarget> {
	let a = ui.closest(node, "a")?;
	let href = ui.attr(a, "href")?.text()?.into_owned();
	Some(target_of(&href))
}

/// What a link's href asks to open: `#slug` in this document, a URL, or a
/// path relative to the document, at a line (`#L12`) or at the heading its
/// fragment names (`guide.md#setup`).
pub fn target_of(href: &str) -> OpenTarget {
	if let Some(slug) = href.strip_prefix('#') {
		return OpenTarget::Anchor(slug.to_owned());
	}
	if crate::file::has_scheme(href) {
		return OpenTarget::Url(href.to_owned());
	}
	let (path, line, col) = crate::file::path_link(href);
	let fragment = href
		.split_once('#')
		.map(|(_, f)| f)
		.filter(|f| !f.is_empty() && line.is_none())
		.map(str::to_owned);
	OpenTarget::Path { path, line, col, fragment }
}
