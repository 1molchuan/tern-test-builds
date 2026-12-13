//! The app side of a code view: [`CodeHost`], the trait an app implements
//! so the view's event handlers can reach their document and view by id.
//!
//! Ownership follows `stencil-termview`: the app owns documents and views,
//! the views own nothing but their DOM and caches, and every handler
//! re-borrows through [`CodeHost::code`] with the id and slot it was
//! mounted with. Everything only the app can do — forwarding edits to its
//! file service, opening links, menus, the shared font size — comes back
//! through the trait's other methods. Hosts implement what they need: only
//! [`CodeHost::code`], [`CodeHost::edited`] and [`CodeHost::set_font_size`]
//! are required, so a host showing snippets (a review view, the devtools'
//! Sources) stays small. A file editor's host builds the file views' host on
//! this one.

use std::{
	cell::RefMut,
	ops::{Deref, DerefMut},
};

use stencil_textbuf::Transaction;
use stencil_ui::{HasUi, KeyPress, Modifiers, Ui};

use crate::{AtomKind, CodeView, Exit, document::Document};

/// The app document hosting code views (see the module docs).
pub trait CodeHost: HasUi + Sized + 'static {
	/// Code view `slot` of block `id` with its document: a file block has
	/// only its own (slot 0); other slots are the host's (a notebook's
	/// cells).
	fn code(&mut self, id: u64, slot: u32) -> Option<CodeMut<'_, Self>>;

	/// A local edit was applied to `id`'s document: forward it to the file
	/// service and mark the block dirty. Runs on the typing path, so it must
	/// not block (queue, don't send).
	fn edited(&mut self, id: u64, tx: &Transaction);

	/// The user asked for text size `px` in `id` (pinch, ⌘+/−): the app
	/// changes its shared size and sets it on every text view.
	fn set_font_size(&mut self, id: u64, px: u16);

	/// The wrap chord in `id`: turn soft wrap on or off for the file's kind
	/// (persisted by the app). Hosts without the setting ignore it.
	fn toggle_wrap(&mut self, _id: u64) {}

	/// Opens a link or path clicked in `id` (⌘-click, Markdown links, the
	/// location field). Hosts that open nothing ignore it.
	fn open(&mut self, _id: u64, _target: &OpenTarget, _mods: Modifiers) {}

	/// Opens the context menu of `id` at viewport (`x`, `y`).
	fn menu(&mut self, _id: u64, _x: f32, _y: f32, _at: MenuContext) {}

	/// Whether the app keeps key press `press` (its own chords) instead of
	/// the view.
	fn keeps(&self, _press: &KeyPress) -> bool {
		false
	}

	/// The code or hex view chord `press` presses (asked after
	/// [`CodeHost::keeps`]). Hosts that let users rebind keys answer
	/// from their keymap.
	fn chord(&self, press: &KeyPress) -> Option<crate::keys::Chord> {
		crate::keys::chord(press)
	}

	/// Stages a hunk of `id`'s file into the index: `hunk` is its
	/// unified-diff hunk against the index (`@@ … @@` and lines,
	/// [`crate::git::stage_patch`]) for the host to apply under the
	/// file's `diff --git` header (the hunk hover bar's Stage, offered when
	/// the view's git bases say the host stages). Hosts without a
	/// repository ignore it.
	fn stage(&mut self, _id: u64, _hunk: String) {}

	/// The carets or selections of `id` changed (the status facts read them
	/// through the view).
	fn selection_changed(&mut self, _id: u64) {}

	/// The user tried to edit read-only `id`: flash the lock, tell why once.
	fn refused(&mut self, _id: u64) {}

	/// Force click on `target` in `id` (a link or path under the pointer):
	/// the host shows a Quick-Look-style peek of it anchored at viewport
	/// rectangle `at` (the token's box); false when it has none, and the
	/// press goes on as a click.
	fn peek(&mut self, _id: u64, _target: &OpenTarget, _at: stencil_ui::gfx::Rect) -> bool {
		false
	}

	/// Plays `feel` for a moment the user caused in a view (a phone's
	/// haptics: a step, a detent, an outcome). Hosts without them ignore it.
	fn feel(&mut self, _feel: Feel) {}

	/// A finger made `what` in code view `slot` of `id` at once (a phone:
	/// Replace All, a reverted change): the host offers to undo it, e.g.
	/// from a toast naming its scope whose Undo runs the view's
	/// [`crate::keys::Chord::Undo`]. Hosts without one ignore it.
	fn undoable(&mut self, _id: u64, _slot: u32, _what: Undoable) {}

	/// The caret leaves inline code view `slot` of block `id` (↑ on its
	/// first row, ↓ on its last, ⌘⏎, Esc): the host's view around it (a
	/// notebook's cells) takes the caret back. A file block's own view
	/// (slot 0) never exits.
	fn code_exit(&mut self, _id: u64, _slot: u32, _exit: Exit) {}

	/// The pointer moved onto an atom of code view `slot` of `id`
	/// ([`CodeView::set_atoms`]), or off it or the view (`None`): the host
	/// shows or hides its preview, applying any delay. Hosts without
	/// previews ignore it.
	fn atom_hover(&mut self, _id: u64, _slot: u32, _hover: Option<AtomHover>) {}

	/// The user clicked a gutter runnable play button (`▶`) in block `id`
	/// (a test, suite, benchmark, or program entry point). Hosts without an
	/// execution target ignore it.
	fn run_target(&mut self, _id: u64, _runnable: &stencil_ast::Runnable) {}

	/// Intercepts a key press in `id` for host-managed code-intelligence
	/// popups (autocomplete navigation/accept, hover/references/actions
	/// dismissal). Returns `true` when the key was consumed.
	fn lsp_key(&mut self, _id: u64, _press: &KeyPress) -> bool {
		false
	}

	/// Handles ⌘-click (PC: Ctrl-click) at document byte `byte` in `id` for
	/// LSP Go to Definition; returns `true` if handled, or `false` to fall
	/// back to URL/path links or normal click handling.
	fn lsp_click(
		&mut self,
		_id: u64,
		_byte: usize,
		_mods: Modifiers,
		_fallback: Option<&OpenTarget>,
	) -> bool {
		false
	}

	/// Called after the pointer rests over text in `id` (`Some(byte)`) or
	/// leaves the view (`None`), so the host can display an LSP hover popover
	/// anchored at `rect`.
	fn lsp_hover(&mut self, _id: u64, _byte: Option<usize>, _rect: Option<stencil_ui::gfx::Rect>) {}

	/// Called after text `text` is inserted by typing in `id`, so the host can
	/// trigger or update autocomplete / signature help.
	fn lsp_typed(&mut self, _id: u64, _text: &str) {}

	/// The editor lost keyboard focus; discard completions anchored to it.
	fn lsp_blur(&mut self, _id: u64) {}
	/// The user submitted an Inline AI edit prompt in code view `slot` of `id`:
	/// the host streams response chunks back via
	/// [`CodeView::push_inline_ai_chunk`], [`CodeView::finish_inline_ai`], or
	/// [`CodeView::fail_inline_ai`]. Hosts without inline AI ignore it.
	fn inline_ai_submit(&mut self, _id: u64, _slot: u32, _request: crate::InlineAiRequest) {}

	/// The user cancelled an in-flight Inline AI stream in code view `slot` of
	/// `id`. Hosts without inline AI ignore it.
	fn inline_ai_cancel(&mut self, _id: u64, _slot: u32) {}
	/// A Vim Ex command targeting the host (`:w`, `:q`, `:wq`, `:e`, `:vs`,
	/// `:sp`).
	fn vim_ex(&mut self, _id: u64, _cmd: stencil_vim::ExCommand) {}

	/// Records a departure byte `offset` in `id` before a large jump (Go to
	/// Line, Vim `gg`/`G`/`/`/`%`/marks) into the host's global jump list.
	fn jump_record(&mut self, _id: u64, _offset: usize) {}

	/// Steps backward (`forward == false`: Vim `⌃O`) or forward (`⌃I`) in the
	/// host's global jump list. Returns true if the host navigated.
	fn jump_nav(&mut self, _id: u64, _forward: bool) -> bool {
		false
	}

	/// Reads plain text currently on the system clipboard, if available
	/// (for Vim `"+p` / `"*p` and snippet `$CLIPBOARD`).
	fn clipboard_text(&self) -> Option<String> {
		None
	}
	/// Opens commit `sha` (from a git blame hover card) in the host's git
	/// block. Hosts without a git view ignore it.
	fn open_commit(&mut self, _id: u64, _sha: &str) {}
}

/// The atom under the pointer ([`CodeHost::atom_hover`]).
#[derive(Clone, Debug, PartialEq)]
pub struct AtomHover {
	/// Its label.
	pub label: String,
	/// Its kind.
	pub kind:  AtomKind,
	/// Viewport box of its text (on the row where it starts).
	pub rect:  stencil_ui::gfx::Rect,
}

/// What a moment the user caused feels like under a finger
/// ([`CodeHost::feel`]): one per meaningful moment, never on scrolling or
/// typing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feel {
	/// A discrete value changed: a match, a segment, a byte.
	Selection,
	/// A light snap: a commit, an arrival, a detent.
	Light,
	/// Something lifted or crossed a threshold: a long press.
	Medium,
	/// An action succeeded where its effect isn't in sight.
	Success,
	/// An action needs attention: a revert, a warning shown.
	Warning,
	/// An action failed.
	Error,
}

/// An edit a finger made at once that the host offers to undo
/// ([`CodeHost::undoable`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undoable {
	/// Replace All replaced this many matches.
	Replaced(usize),
	/// A change went back to its base: this many lines.
	Reverted(usize),
}

/// A code view borrowed with its document ([`CodeHost::code`]).
pub struct CodeMut<'a, A: 'static> {
	/// The document's UI.
	pub ui:   &'a mut Ui<A>,
	/// The code view.
	pub view: &'a mut CodeView,
	/// Its document.
	pub doc:  DocMut<'a>,
}

/// A mutable document borrow: owned by the host directly, or shared between
/// blocks on one file through a `RefCell` (e.g. one document per file).
pub enum DocMut<'a> {
	/// A plain borrow.
	Ref(&'a mut Document),
	/// A borrow of a shared document.
	Cell(RefMut<'a, Document>),
}

impl Deref for DocMut<'_> {
	type Target = Document;

	fn deref(&self) -> &Document {
		match self {
			Self::Ref(doc) => doc,
			Self::Cell(doc) => doc,
		}
	}
}

impl DerefMut for DocMut<'_> {
	fn deref_mut(&mut self) -> &mut Document {
		match self {
			Self::Ref(doc) => doc,
			Self::Cell(doc) => doc,
		}
	}
}

impl<'a> From<&'a mut Document> for DocMut<'a> {
	fn from(doc: &'a mut Document) -> Self {
		Self::Ref(doc)
	}
}

impl<'a> From<RefMut<'a, Document>> for DocMut<'a> {
	fn from(doc: RefMut<'a, Document>) -> Self {
		Self::Cell(doc)
	}
}

/// What a click or the location field asks the host to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenTarget {
	/// A file path (absolute, or relative to the block's file), optionally
	/// at a 1-based line and column.
	Path {
		/// The path as written.
		path:     String,
		/// 1-based line.
		line:     Option<u32>,
		/// 1-based column.
		col:      Option<u32>,
		/// A named place to show it at: the viewpoint of a 3D scene (a VRML
		/// `Anchor` to `world.wrl#Entry`), a Markdown file's heading
		/// (`guide.md#setup`).
		fragment: Option<String>,
	},
	/// A URL (`https:`, `mailto:`, …).
	Url(String),
	/// An anchor in the same document (`#slug`).
	Anchor(String),
}

/// What was under the pointer when a context menu was asked for
/// ([`CodeHost::menu`]): the code view's text, or (in a file editor's file
/// views) rendered Markdown, the hex view, an image or the block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuContext {
	/// Text in a code view or rendered Markdown.
	Text {
		/// Something is selected (Cut/Copy apply).
		selection: bool,
		/// A link or path under the pointer.
		target:    Option<OpenTarget>,
		/// The document is read-only (Cut/Paste do not apply).
		read_only: bool,
		/// A rendered Markdown block is under the pointer (Copy copies it
		/// when nothing is selected).
		block:     bool,
		/// A rendered diagram is under the pointer (Copy Image, Copy Mermaid
		/// Source).
		diagram:   bool,
	},
	/// Bytes in the hex view.
	Hex {
		/// Bytes are selected.
		selection: bool,
	},
	/// An image, with the image pixel under the pointer when it is over one.
	Image {
		/// Image pixel (x, y).
		pixel: Option<(u32, u32)>,
	},
	/// The block itself (its header, or its toolbar outside the folder
	/// crumbs), not its content.
	Block,
	/// A folder crumb of the file view's location: the `i`th folder of
	/// the host's location crumbs, outermost first.
	Folder(usize),
	/// The toolbar's `⋯` button's entries.
	More {
		/// The button, which toggles the menu; `None` when something else
		/// asked for it.
		invoker: Option<stencil_ui::NodeId>,
	},
	/// The encoding chip or Reopen with Encoding…: the file editor's
	/// `encoding_entries`.
	Encoding {
		/// The chip, which toggles the menu; `None` for Reopen with
		/// Encoding….
		invoker: Option<stencil_ui::NodeId>,
	},
	/// Line endings…: the file editor's entries.
	LineEndings,
}
