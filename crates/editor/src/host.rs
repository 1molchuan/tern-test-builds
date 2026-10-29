//! The app side of a file view: [`EditorHost`], the trait an app implements
//! so the views' event handlers can reach their document and view by id.
//!
//! Ownership follows `stencil-termview`: the app owns documents and views,
//! the views own nothing but their DOM and caches, and every handler
//! re-borrows through [`EditorHost::editor`] (or the narrower
//! [`EditorHost::code`] / [`EditorHost::hex`] / [`EditorHost::media`] /
//! [`EditorHost::image`]) with
//! the id it was mounted with. Everything only the app can do — forwarding
//! edits to its file service, saving, opening links, menus, the shared font
//! size — comes back through the trait's other methods. Hosts implement
//! what they need: only
//! [`EditorHost::editor`], [`EditorHost::edited`], [`EditorHost::save`],
//! [`EditorHost::mode`], [`EditorHost::action`], [`EditorHost::waker`] and
//! [`EditorHost::set_font_size`] are required, so a host without a file hub
//! (Reel showing snippets) stays small.

use std::{
	cell::RefMut,
	ops::{Deref, DerefMut},
	path::PathBuf,
};

use stencil_kit::{MenuHandle, MenuItem};
use stencil_textbuf::Transaction;
use stencil_thread::Wake;
use stencil_ui::{HasUi, KeyPress, Modifiers, Ui};

use crate::{
	FileView, Mode,
	code::{CodeView, Exit},
	document::Document,
	hex::HexView,
	media::{ImageView, MediaView},
};

/// The app document hosting file views (see the module docs).
pub trait EditorHost: HasUi + Sized + 'static {
	/// Whether the host shows mermaid diagrams large
	/// ([`EditorHost::view_diagram`]): rendered Markdown's figures carry an
	/// Open button only then.
	const VIEWS_DIAGRAMS: bool = false;

	/// The view and document of file block `id`; `None` when the block is
	/// gone.
	fn editor(&mut self, id: u64) -> Option<EditorMut<'_, Self>>;

	/// A local edit was applied to `id`'s document: forward it to the file
	/// service and mark the block dirty. Runs on the typing path, so it must
	/// not block (queue, don't send).
	fn edited(&mut self, id: u64, tx: &Transaction);

	/// Saves `id` (the document version to write; `as_path` for Save As).
	fn save(&mut self, id: u64, req: SaveRequest);

	/// The user switched `id`'s mode (the segmented control, ⌘E): persist it
	/// and apply it with [`FileView::set_mode`].
	fn mode(&mut self, id: u64, mode: Mode);

	/// The keys the host shows for the mode toggle (the segmented control
	/// and the folded button), appended to their tooltips: `⌘E` by default.
	/// A host whose users can rebind the toggle answers with the label of
	/// the first keys its keymap binds it to in a view, on the keyboard in
	/// effect — `⌘E` on Apple keyboards, `Ctrl+E` on PCs — or nothing when
	/// no key runs it.
	fn mode_keys() -> String {
		String::from("⌘E")
	}

	/// A toolbar, bar or card button of `id` that only the app can carry
	/// out.
	fn action(&mut self, id: u64, action: FileAction);

	/// The window's waker, handed to worker threads.
	fn waker(&self) -> Wake;

	/// Opens a link or path clicked in `id` (⌘-click, Markdown links, the
	/// location field). Hosts that open nothing ignore it.
	fn open(&mut self, _id: u64, _target: &OpenTarget, _mods: Modifiers) {}

	/// Fetches the bytes of an asset `id` references (a Markdown image) and
	/// answers through the view. Hosts without assets ignore it.
	fn asset(&mut self, _id: u64, _path: &str) {}

	/// Shows mermaid diagram `source` of `id` large, to pan and zoom (a
	/// figure's Open); only asked of hosts with
	/// [`EditorHost::VIEWS_DIAGRAMS`].
	fn view_diagram(&mut self, _id: u64, _source: &str) {}

	/// Shows image view `id`'s picture large, as a double-click or smart
	/// magnify on it asks (Tern opens an inline media slot's picture in its
	/// lightbox); false when the host has nowhere larger to show it, and the
	/// gesture toggles fit ↔ 100% in place.
	fn view_image(&mut self, _id: u64) -> bool {
		false
	}

	/// Opens the context menu of `id` at viewport (`x`, `y`).
	fn menu(&mut self, _id: u64, _x: f32, _y: f32, _at: MenuContext) {}

	/// Shows popover menu `items` of `id`, opened from control `invoker`
	/// (the image view's zoom button), with its top-left corner at viewport
	/// (`x`, `y`). The app keeps one popover open at a time, on screen,
	/// closed by input outside it and `invoker` (light dismiss) or Esc;
	/// asked again for the same `invoker` while its menu shows, it closes
	/// that menu instead (the control toggles it) and returns `None`, else
	/// the mounted menu. Hosts without popovers ignore it.
	fn popup(
		&mut self,
		_id: u64,
		_x: f32,
		_y: f32,
		_invoker: stencil_ui::NodeId,
		_items: Vec<MenuItem<Self>>,
	) -> Option<MenuHandle> {
		None
	}

	/// Crumb `at` of `id`'s location was clicked (`crumb`, its button): the
	/// host shows what lies beside it to browse to and open (Tern: the
	/// folder holding it, under the crumb), marking the crumb `.open` while
	/// that shows. Hosts that browse nothing ignore it.
	fn crumb(&mut self, _id: u64, _at: Crumb, _crumb: stencil_ui::NodeId) {}

	/// Goes back (`forward` false) or forward through the files `id` showed;
	/// false when there is nowhere to go (the swipe is then not claimed).
	fn history(&mut self, _id: u64, _forward: bool) -> bool {
		false
	}

	/// Whether the app keeps key press `press` (its own chords) instead of
	/// the view.
	fn keeps(&self, _press: &KeyPress) -> bool {
		false
	}

	/// The code or hex view chord `press` presses (asked after
	/// [`EditorHost::keeps`]). Hosts that let users rebind keys answer
	/// from their keymap.
	fn chord(&self, press: &KeyPress) -> Option<crate::keys::Chord> {
		crate::keys::chord(press)
	}

	/// The rendered Markdown chord `press` presses (asked after
	/// [`EditorHost::keeps`]). Hosts that let users rebind keys answer
	/// from their keymap.
	fn markdown_chord(&self, press: &KeyPress) -> Option<crate::markdown::keys::Chord> {
		crate::markdown::keys::chord(press)
	}

	/// The user asked for text size `px` in `id` (pinch, ⌘+/−): the app
	/// changes its shared size and sets it on every text view.
	fn set_font_size(&mut self, id: u64, px: u16);

	/// Stages a hunk of `id`'s file into the index: `hunk` is its
	/// unified-diff hunk against the index (`@@ … @@` and lines,
	/// [`crate::code::git::stage_patch`]) for the host to apply under the
	/// file's `diff --git` header (the hunk hover bar's Stage, offered when
	/// the view's git bases say the host stages). Hosts without a
	/// repository ignore it.
	fn stage(&mut self, _id: u64, _hunk: String) {}

	/// The carets or selections of `id` changed (the status facts read them
	/// through the view).
	fn selection_changed(&mut self, _id: u64) {}

	/// The user tried to edit read-only `id`: flash the lock, tell why once.
	fn refused(&mut self, _id: u64) {}

	/// A paste into rendered Markdown brought no text: when the clipboard
	/// holds an image, save it beside the document as `<doc-stem>-<n>.png`
	/// and answer with `MarkdownEditor::insert_image`. False without one.
	fn paste_image(&mut self, _id: u64) -> bool {
		false
	}

	/// Offers a file picker for an image (the slash menu's Image) and
	/// answers with `MarkdownEditor::insert_image`. False without a
	/// picker: the view inserts an image whose path the user types.
	fn pick_image(&mut self, _id: u64) -> bool {
		false
	}

	/// How document `id` links to dropped file `path` (relative to the
	/// document's folder when it can be); `None`: the path as given.
	fn link_path(&self, _id: u64, _path: &std::path::Path) -> Option<String> {
		None
	}

	/// Block `id` took keyboard focus or a press anywhere inside it, or its
	/// external page took focus: hosts tracking an active view among several
	/// update it here (Tern selects a notebook's cell; which pane has focus
	/// it decides from its pane containers' own listeners).
	fn activate(&mut self, _id: u64) {}

	/// Keyboard focus left block `id` (DOM `focusout` on its view or its
	/// toolbar; [`FileView::contains_focus`] tells whether it only moved
	/// inside the block): hosts that save on focus change save here.
	fn focus_left(&mut self, _id: u64) {}

	/// Force click on `target` in `id` (a link or path under the pointer):
	/// the host shows a Quick-Look-style peek of it anchored at viewport
	/// rectangle `at` (the token's box); false when it has none, and the
	/// press goes on as a click.
	fn peek(&mut self, _id: u64, _target: &OpenTarget, _at: stencil_ui::gfx::Rect) -> bool {
		false
	}

	/// The context menu's Paste in `id`: read the clipboard and deliver it
	/// as a paste to the focused view (it has focus when this is called).
	/// Hosts without a clipboard ignore it.
	fn request_paste(&mut self, _id: u64) {}

	/// Puts the image `id` shows on the clipboard (⌘C, the context menu's
	/// Copy image): straight-alpha RGBA, as the platform clipboard's
	/// `ClipboardData.image` takes it. Hosts without a clipboard ignore it.
	fn copy_image(&mut self, _id: u64, _image: &stencil_image::Bitmap) {}

	/// The caret leaves inline code view `slot` of block `id` (↑ on its
	/// first row, ↓ on its last, ⌘⏎, Esc): the host's view around it (a
	/// notebook's cells) takes the caret back. A file block's own view
	/// (slot 0) never exits.
	fn code_exit(&mut self, _id: u64, _slot: u32, _exit: Exit) {}

	/// Code view `slot` of block `id` with its document: a file block has
	/// only its own (slot 0); other slots are the host's (a notebook's
	/// cells).
	fn code(&mut self, id: u64, slot: u32) -> Option<CodeMut<'_, Self>> {
		if slot != 0 {
			return None;
		}
		let EditorMut { ui, view, doc } = self.editor(id)?;
		let doc = doc?;
		Some(CodeMut { ui, view: view.code_mut()?, doc })
	}

	/// The hex view of block `id` with its document, if any.
	fn hex(&mut self, id: u64) -> Option<HexMut<'_, Self>> {
		let EditorMut { ui, view, doc } = self.editor(id)?;
		Some(HexMut { ui, view: view.hex_mut()?, doc })
	}

	/// The media viewer `id` (a file block's, by default): its model and
	/// external views' handlers reach them through it. Hosts showing
	/// [`MediaView`]s outside file views (a git compare, a surface's media
	/// node) return them here, keyed by the id each was made with.
	fn media(&mut self, id: u64) -> Option<MediaMut<'_, Self>> {
		let EditorMut { ui, view, .. } = self.editor(id)?;
		Some(MediaMut { ui, view: view.media_mut() })
	}

	/// The image view `id` (a media viewer's, [`EditorHost::media`], by
	/// default). Hosts showing bare [`ImageView`]s (the lightbox) return them
	/// here, keyed by the id each was mounted with.
	fn image(&mut self, id: u64) -> Option<ImageMut<'_, Self>> {
		let MediaMut { ui, view } = self.media(id)?;
		Some(ImageMut { ui, view: view.image_mut()? })
	}
}

/// A code view borrowed with its document ([`EditorHost::code`]).
pub struct CodeMut<'a, A: 'static> {
	/// The document's UI.
	pub ui:   &'a mut Ui<A>,
	/// The code view.
	pub view: &'a mut CodeView,
	/// Its document.
	pub doc:  DocMut<'a>,
}

/// A hex view borrowed with its document, if any ([`EditorHost::hex`]:
/// binaries have none; the view shows bytes the host handed it).
pub struct HexMut<'a, A: 'static> {
	/// The document's UI.
	pub ui:   &'a mut Ui<A>,
	/// The hex view.
	pub view: &'a mut HexView,
	/// Its document.
	pub doc:  Option<DocMut<'a>>,
}

/// An image view borrowed from its [`EditorHost`] ([`EditorHost::image`]).
pub struct ImageMut<'a, A: 'static> {
	/// The document's UI.
	pub ui:   &'a mut Ui<A>,
	/// The image view.
	pub view: &'a mut ImageView,
}

/// A media viewer borrowed from its [`EditorHost`] ([`EditorHost::media`]).
pub struct MediaMut<'a, A: 'static> {
	/// The document's UI.
	pub ui:   &'a mut Ui<A>,
	/// The viewer.
	pub view: &'a mut MediaView,
}

/// A file block borrowed from its [`EditorHost`]: the UI, the view and its
/// document (`None` for kinds without a text buffer: images, media).
pub struct EditorMut<'a, A: 'static> {
	/// The document's UI.
	pub ui:   &'a mut Ui<A>,
	/// The block's view.
	pub view: &'a mut FileView,
	/// Its document.
	pub doc:  Option<DocMut<'a>>,
}

/// A mutable document borrow: owned by the host directly, or shared between
/// blocks on one file through a `RefCell` (Tern keys one document per file).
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
		/// `Anchor` to `world.wrl#Entry`).
		fragment: Option<String>,
	},
	/// A URL (`https:`, `mailto:`, …).
	Url(String),
	/// An anchor in the same document (`#slug`).
	Anchor(String),
}

/// A crumb of a file view's location ([`EditorHost::crumb`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crumb {
	/// The `i`th folder of [`crate::Status::crumbs`], outermost first.
	Folder(usize),
	/// The file's own name.
	File,
}

/// A save the user asked for ([`EditorHost::save`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveRequest {
	/// The document version to write.
	pub version: u64,
	/// Save As: the new path.
	pub as_path: Option<PathBuf>,
	/// Save As without a path yet: ask for one (the save dialog, or the
	/// location field for remote files).
	pub ask:     bool,
}

/// What was under the pointer when a context menu was asked for
/// ([`EditorHost::menu`]).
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
	/// The block itself (its header or toolbar), not its content.
	Block,
	/// The toolbar's `⋯` button: [`FileView::more_entries`].
	More {
		/// The button, which toggles the menu; `None` when something else
		/// asked for it.
		invoker: Option<stencil_ui::NodeId>,
	},
	/// The encoding chip or Reopen with Encoding…: [`encoding_entries`].
	Encoding {
		/// The chip, which toggles the menu; `None` for Reopen with
		/// Encoding….
		invoker: Option<stencil_ui::NodeId>,
	},
	/// Line endings…: [`line_ending_entries`].
	LineEndings,
}

/// One row of a file menu the host shows: the `⋯` menu and the encoding and
/// line-ending menus.
///
/// The host builds its menu from these, with the keys its keymap gives the
/// rows' actions, and hands a chosen row's [`FileAction`] back to
/// [`EditorHost::action`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuEntry {
	/// The label.
	pub label:   String,
	/// What choosing it does; `None` for a separator.
	pub action:  Option<FileAction>,
	/// A check mark (the current encoding or line ending).
	pub checked: bool,
	/// One of a group of exclusive choices (`checked` is the chosen one):
	/// a radio row.
	pub radio:   bool,
	/// It can be chosen now (a disabled row shows grayed).
	pub enabled: bool,
	/// A submenu's rows (`action` is then `None`).
	pub sub:     Vec<Self>,
}

impl MenuEntry {
	/// A row running `action`.
	pub fn new(label: impl Into<String>, action: FileAction) -> Self {
		Self {
			label: label.into(),
			action: Some(action),
			checked: false,
			radio: false,
			enabled: true,
			sub: Vec::new(),
		}
	}

	/// A submenu of `rows`.
	pub fn submenu(label: impl Into<String>, rows: Vec<Self>) -> Self {
		Self {
			label:   label.into(),
			action:  None,
			checked: false,
			radio:   false,
			enabled: true,
			sub:     rows,
		}
	}

	/// A separator.
	pub const fn separator() -> Self {
		Self {
			label:   String::new(),
			action:  None,
			checked: false,
			radio:   false,
			enabled: true,
			sub:     Vec::new(),
		}
	}

	/// Whether it is a separator.
	pub const fn is_separator(&self) -> bool {
		self.action.is_none() && self.sub.is_empty()
	}

	/// With a check mark when `on`.
	#[must_use]
	pub const fn checked(mut self, on: bool) -> Self {
		self.checked = on;
		self
	}

	/// A radio row, chosen when `on`.
	#[must_use]
	pub const fn radio(mut self, on: bool) -> Self {
		self.radio = true;
		self.checked = on;
		self
	}

	/// Grayed out unless `on`.
	#[must_use]
	pub const fn enabled(mut self, on: bool) -> Self {
		self.enabled = on;
		self
	}
}

/// The encodings a reopen offers, the current one (`current`) checked.
pub fn encoding_entries(
	current: Option<&'static stencil_textbuf::encoding::Encoding>,
) -> Vec<MenuEntry> {
	crate::file::ENCODINGS
		.iter()
		.map(|&(label, name)| {
			let on = current.is_some_and(|c| c.name().eq_ignore_ascii_case(label));
			MenuEntry::new(name, FileAction::ReopenWith(label)).checked(on)
		})
		.collect()
}

/// The line endings a convert offers, the current style checked.
pub fn line_ending_entries(current: Option<stencil_textbuf::encoding::Eol>) -> Vec<MenuEntry> {
	use stencil_textbuf::encoding::Eol;
	[(Eol::Lf, "LF (macOS, Linux)"), (Eol::CrLf, "CRLF (Windows)")]
		.into_iter()
		.map(|(eol, label)| {
			MenuEntry::new(label, FileAction::LineEndings(eol)).checked(current == Some(eol))
		})
		.collect()
}

/// An item of a file block's context menu ([`context_command`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextCommand {
	/// Cut the selection.
	Cut,
	/// Copy the selection.
	Copy,
	/// Paste at the carets.
	Paste,
	/// Select everything.
	SelectAll,
	/// Put the selection into the find bar's query.
	FindSelection,
	/// Copy the image (in rendered Markdown: the diagram under the
	/// pointer).
	CopyImage,
	/// Copy the mermaid source of the diagram under the pointer.
	CopySource,
	/// Copy the color under the pointer.
	CopyColor,
}

/// Runs context-menu item `what` on block `id`'s shown view.
pub fn context_command<A: EditorHost>(app: &mut A, id: u64, what: ContextCommand) {
	use stencil_ui::EditCommand;
	let Some(EditorMut { ui, view, doc }) = app.editor(id) else {
		return;
	};
	let mode = view.mode();
	view.focus(ui);
	match (mode, what) {
		(Mode::Rendered, ContextCommand::CopyImage | ContextCommand::CopySource) => {
			drop(doc);
			crate::markdown::menu_diagram(app, id, what == ContextCommand::CopySource);
		},
		(_, ContextCommand::CopyImage) => {
			drop(doc);
			crate::media::copy_image(app, id);
		},
		(_, ContextCommand::CopySource) => {},
		(_, ContextCommand::CopyColor) => {
			drop(doc);
			crate::media::copy_color(app, id);
		},
		(Mode::Hex, ContextCommand::Copy | ContextCommand::Cut) => {
			if let Some(hex) = view.hex_mut() {
				hex.copy(ui);
			}
		},
		(Mode::Hex, ContextCommand::SelectAll) => {
			if let Some(hex) = view.hex_mut() {
				hex.select_all(ui);
			}
		},
		(Mode::Hex, _) => {},
		(Mode::Rendered, ContextCommand::FindSelection) => {
			drop(doc);
			crate::markdown::find::use_selection(app, id);
		},
		(_, ContextCommand::FindSelection) => {
			if let (Some(code), Some(doc)) = (view.code_mut(), doc.as_deref()) {
				code.use_selection_for_find(ui, doc);
			}
		},
		(_, ContextCommand::Paste) => {
			drop(doc);
			app.request_paste(id);
		},
		(_, ContextCommand::Cut | ContextCommand::Copy | ContextCommand::SelectAll) => {
			drop(doc);
			let cmd = match what {
				ContextCommand::Cut => EditCommand::Cut,
				ContextCommand::Copy => EditCommand::Copy,
				_ => EditCommand::SelectAll,
			};
			if mode == Mode::Rendered {
				crate::markdown::menu_command(app, id, cmd);
			} else {
				crate::code::command(app, id, 0, cmd);
			}
		},
	}
}

/// A button of the file view that only the app can carry out
/// ([`EditorHost::action`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileAction {
	/// Conflict bar: compare the disk version with the buffer.
	Compare,
	/// Conflict bar: keep the buffer, overwrite on the next save.
	KeepMine,
	/// Conflict bar: replace the buffer with the disk version (undoable).
	UseDisk,
	/// Deleted bar: save to recreate the file.
	Recreate,
	/// Close the block.
	Close,
	/// Discard restored unsaved changes.
	Discard,
	/// Reveal the file in the file manager.
	Reveal,
	/// Open the file in the system's default app.
	OpenOutside,
	/// Retry the failed load or save.
	Retry,
	/// Save As….
	SaveAs,
	/// Reopen with the encoding of this `encoding_rs` label.
	ReopenWith(&'static str),
	/// Show the file in the hex view.
	ViewAsHex,
	/// Show a binary file as text anyway.
	ViewAsText,
	/// Save (⌘S from the `⋯` menu).
	Save,
	/// Revert to the saved file (an undoable edit).
	Revert,
	/// Turn soft wrap on or off for the file's kind (persisted by the app).
	ToggleWrap,
	/// Copy the file's absolute path.
	CopyPath,
	/// Copy the file's path relative to the block's working directory or
	/// repository.
	CopyRelativePath,
	/// Create the missing parent folders, then save.
	CreateFolders,
	/// Convert every line break to this style (one undoable edit; Enter
	/// inserts it from now on): [`crate::file::convert_eol`].
	LineEndings(stencil_textbuf::encoding::Eol),
	/// Copy the whole text as Markdown (a note's `⋯` menu).
	CopyAsMarkdown,
	/// Show the file in this mode (the `⋯` menu's mode rows).
	Show(Mode),
}

impl FileAction {
	/// The `⋯` menu action's stable id (`wrap`, `view-hex`, `eol:lf`), as
	/// scenarios name it.
	pub fn menu_id(self) -> String {
		use stencil_textbuf::encoding::Eol;
		let id = match self {
			Self::Compare => "compare",
			Self::KeepMine => "keep-mine",
			Self::UseDisk => "use-disk",
			Self::Recreate => "recreate",
			Self::Close => "close",
			Self::Discard => "discard",
			Self::Reveal => "reveal",
			Self::OpenOutside => "open-outside",
			Self::Retry => "retry",
			Self::SaveAs => "save-as",
			Self::ReopenWith(label) => return format!("reopen:{label}"),
			Self::ViewAsHex => "view-hex",
			Self::ViewAsText => "view-text",
			Self::Save => "save",
			Self::Revert => "revert",
			Self::ToggleWrap => "wrap",
			Self::CopyPath => "copy-path",
			Self::CopyRelativePath => "copy-relative-path",
			Self::CreateFolders => "create-folders",
			Self::CopyAsMarkdown => "copy-markdown",
			Self::Show(mode) => return format!("mode:{}", mode.name()),
			Self::LineEndings(Eol::CrLf) => "eol:crlf",
			Self::LineEndings(Eol::Cr) => "eol:cr",
			Self::LineEndings(_) => "eol:lf",
		};
		id.to_owned()
	}

	/// The action a [`FileAction::menu_id`] names.
	pub fn from_menu_id(id: &str) -> Option<Self> {
		use stencil_textbuf::encoding::Eol;
		if let Some(mode) = id.strip_prefix("mode:") {
			return Mode::parse(mode).map(Self::Show);
		}
		if let Some(label) = id.strip_prefix("reopen:") {
			return crate::file::ENCODINGS
				.iter()
				.find(|(l, _)| *l == label)
				.map(|&(l, _)| Self::ReopenWith(l));
		}
		Some(match id {
			"compare" => Self::Compare,
			"keep-mine" => Self::KeepMine,
			"use-disk" => Self::UseDisk,
			"recreate" => Self::Recreate,
			"close" => Self::Close,
			"discard" => Self::Discard,
			"reveal" => Self::Reveal,
			"open-outside" => Self::OpenOutside,
			"retry" => Self::Retry,
			"save-as" => Self::SaveAs,
			"view-hex" => Self::ViewAsHex,
			"view-text" => Self::ViewAsText,
			"save" => Self::Save,
			"revert" => Self::Revert,
			"wrap" => Self::ToggleWrap,
			"copy-path" => Self::CopyPath,
			"copy-relative-path" => Self::CopyRelativePath,
			"create-folders" => Self::CreateFolders,
			"copy-markdown" => Self::CopyAsMarkdown,
			"eol:lf" => Self::LineEndings(Eol::Lf),
			"eol:crlf" => Self::LineEndings(Eol::CrLf),
			"eol:cr" => Self::LineEndings(Eol::Cr),
			_ => return None,
		})
	}
}
