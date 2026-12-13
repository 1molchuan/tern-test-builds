//! The app side of a file view: [`EditorHost`], the trait an app implements
//! so the views' event handlers can reach their document and view by id.
//!
//! It extends `stencil-code`'s [`CodeHost`] (the code view's borrow, edits,
//! links, menus, font size) with the file views': every handler re-borrows
//! through [`EditorHost::editor`] (or the narrower [`CodeHost::code`] /
//! [`EditorHost::hex`] / [`EditorHost::media`] / [`EditorHost::image`])
//! with the id it was mounted with. Everything only the app can do —
//! saving, mode switches, assets, popovers, history — comes back through
//! the trait's other methods. Hosts implement what they need: beyond
//! [`CodeHost`]'s required methods only [`EditorHost::editor`],
//! [`EditorHost::save`], [`EditorHost::mode`], [`EditorHost::action`] and
//! [`EditorHost::waker`] are required.

use std::path::PathBuf;

use stencil_code::{CodeHost, CodeMut, DocMut, Mode};
use stencil_i18n::tr;
use stencil_kit::{MenuHandle, MenuItem};
use stencil_textbuf::{ChangeSet, EditKind, Selections, Transaction};
use stencil_thread::Wake;
use stencil_ui::{KeyPress, Ui};

use crate::{
	FileView,
	av::{AudioView, VideoView},
	hex::HexView,
	media::{ImageView, MediaView},
	pdf::PdfView,
	slides::SlidesView,
};

/// The app document hosting file views (see the module docs).
pub trait EditorHost: CodeHost {
	/// Whether the host shows mermaid diagrams large
	/// ([`EditorHost::view_diagram`]): rendered Markdown's figures carry an
	/// Open button only then.
	const VIEWS_DIAGRAMS: bool = false;

	/// Whether the host can open executable binaries in a native disassembler
	/// ([`FileAction::OpenInDisassembler`]): executable metadata cards carry an
	/// "Open in Disassembler" button only then.
	const OPENS_DISASSEMBLER: bool = false;

	/// The view and document of file block `id`; `None` when the block is
	/// gone.
	fn editor(&mut self, id: u64) -> Option<EditorMut<'_, Self>>;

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

	/// Opens a scratch file editor for a structured string from block `id`.
	/// Hosts without an expanded editor return false.
	fn open_value_editor(&mut self, _id: u64, _draft: crate::data::outline::ValueDraft) -> bool {
		false
	}

	/// The window's waker, handed to worker threads.
	fn waker(&self) -> Wake;

	/// Fetches the bytes of an asset `id` references (a Markdown image) and
	/// answers through the view. Hosts without assets ignore it.
	fn asset(&mut self, _id: u64, _path: &str) {}

	/// Shows mermaid diagram `source` of `id` large, to pan and zoom (a
	/// figure's Open); only asked of hosts with
	/// [`EditorHost::VIEWS_DIAGRAMS`].
	fn view_diagram(&mut self, _id: u64, _source: &str) {}

	/// Whether Markdown code blocks' language menus end with an "Add a
	/// language…" row, which runs [`EditorHost::add_language`].
	fn adds_languages(&self) -> bool {
		false
	}

	/// "Add a language…" was chosen in a code block's language menu of `id`:
	/// the host shows how to give it a language the menu lacks. Only asked of
	/// hosts whose [`EditorHost::adds_languages`] is true.
	fn add_language(&mut self, _id: u64) {}

	/// Shows image view `id`'s picture large, as a double-click or smart
	/// magnify on it asks (Tern opens an inline media slot's picture in its
	/// lightbox); false when the host has nowhere larger to show it, and the
	/// gesture toggles fit ↔ 100% in place.
	fn view_image(&mut self, _id: u64) -> bool {
		false
	}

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

	/// A finger tapped the row of record `record` of `id`'s table (the
	/// phone's CSV view, [`crate::table`]; 0 names the columns), or its `+`
	/// appended it: the host edits it as a record, writing values back with
	/// [`crate::table::set_field`]. Hosts without one ignore it.
	fn record(&mut self, _id: u64, _record: usize) {}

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

	/// The rendered Markdown chord `press` presses (asked after
	/// [`CodeHost::keeps`]). Hosts that let users rebind keys answer
	/// from their keymap.
	fn markdown_chord(&self, press: &KeyPress) -> Option<crate::markdown::keys::Chord> {
		crate::markdown::keys::chord(press)
	}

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

	/// The context menu's Paste in `id`: read the clipboard and deliver it
	/// as a paste to the focused view (it has focus when this is called).
	/// Hosts without a clipboard ignore it.
	fn request_paste(&mut self, _id: u64) {}

	/// Puts the image `id` shows on the clipboard (⌘C, the context menu's
	/// Copy image): `data` with its image set, natively its pixels, in the
	/// browser its SVG for the page to draw inside the copy's gesture
	/// ([`stencil_ui::picture::copy`]). Hosts without a clipboard ignore it.
	fn copy_image(&mut self, _id: u64, _data: stencil_ui::ClipboardData) {}

	/// Opens an attachment extracted from document `id` (e.g. an email
	/// attachment in Document mode): `name` is its file name, `bytes` its raw
	/// contents. Hosts that do not open attachments ignore it.
	fn open_attachment(&mut self, _id: u64, _name: &str, _bytes: std::sync::Arc<[u8]>) {}

	/// Runs package script `script` (its text `command`) in a terminal
	/// pane beside block `id`, in folder `cwd` (a manifest form's ▶): the
	/// run's state comes back through [`FileView::set_script`]. Hosts
	/// without terminals ignore it.
	fn run_script(&mut self, _id: u64, _script: &str, _command: &str, _cwd: &std::path::Path) {}

	/// Runs the one-off `command` (an install) in a terminal pane beside
	/// block `id`, in folder `cwd`. Hosts without terminals ignore it.
	fn run_command(&mut self, _id: u64, _command: &str, _cwd: &std::path::Path) {}

	/// Opens the file at `path` beside block `id`, revealing the entry at
	/// key path `key` (empty: the top): a workspace-inherited Cargo field,
	/// a tsconfig's `extends`. Hosts that show one file ignore it.
	fn open_beside(&mut self, _id: u64, _path: &std::path::Path, _key: &[String]) {}

	/// Opens `url` outside (release notes, a registry's package page).
	/// Hosts without a browser ignore it.
	fn open_url(&mut self, _url: &str) {}

	/// Checks `rel` (a path relative to the rules file's folder, as typed)
	/// against the rules in effect for block `id`'s ignore or attributes
	/// file; the answer comes back through [`FileView::feed`] as
	/// [`crate::data::Feed::Verdict`]. Hosts without a worktree ignore it.
	fn check_path(&mut self, _id: u64, _rel: &str) {}

	/// Asks for the tags of action repository `repo` (`owner/repo`) for
	/// block `id`'s workflow (Update, Pin to SHA); the answer comes back
	/// through [`FileView::feed`] as [`crate::data::Feed::Tags`]. Offline
	/// hosts ignore it.
	fn action_tags(&mut self, _id: u64, _repo: &str) {}

	/// Carries out git operation `op` for block `id`'s rules file (the host
	/// confirms destructive ones first). Hosts without git ignore it.
	fn git_op(&mut self, _id: u64, _op: GitOp) {}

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

	/// The PDF view of block `id`, if mounted.
	fn pdf(&mut self, id: u64) -> Option<PdfMut<'_, Self>> {
		let EditorMut { ui, view, .. } = self.editor(id)?;
		Some(PdfMut { ui, view: view.pdf_mut()? })
	}

	/// The Slides view of block `id`, if mounted.
	fn slides(&mut self, id: u64) -> Option<SlidesMut<'_, Self>> {
		let EditorMut { ui, view, .. } = self.editor(id)?;
		Some(SlidesMut { ui, view: view.slides_mut()? })
	}

	/// The Audio view of block `id`, if mounted.
	fn audio(&mut self, id: u64) -> Option<AudioMut<'_, Self>> {
		let EditorMut { ui, view, .. } = self.editor(id)?;
		Some(AudioMut { ui, view: view.audio_mut()? })
	}

	/// The Video view of block `id`, if mounted.
	fn video(&mut self, id: u64) -> Option<VideoMut<'_, Self>> {
		let EditorMut { ui, view, .. } = self.editor(id)?;
		Some(VideoMut { ui, view: view.video_mut()? })
	}
}

/// The code view of file block `id` with its document: what a host's
/// [`CodeHost::code`] answers for its file blocks (only slot 0; other slots
/// are the host's own, a notebook's cells).
pub fn file_code<A: EditorHost>(app: &mut A, id: u64, slot: u32) -> Option<CodeMut<'_, A>> {
	if slot != 0 {
		return None;
	}
	let EditorMut { ui, view, doc } = app.editor(id)?;
	let doc = doc?;
	Some(CodeMut { ui, view: view.code_mut()?, doc })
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

/// A PDF view borrowed from its [`EditorHost`] ([`EditorHost::pdf`]).
pub struct PdfMut<'a, A: 'static> {
	/// The document's UI.
	pub ui:   &'a mut Ui<A>,
	/// The PDF view.
	pub view: &'a mut PdfView,
}

/// A Slides view borrowed from its [`EditorHost`] ([`EditorHost::slides`]).
pub struct SlidesMut<'a, A: 'static> {
	/// The document's UI.
	pub ui:   &'a mut Ui<A>,
	/// The Slides view.
	pub view: &'a mut SlidesView,
}

/// An Audio view borrowed from its [`EditorHost`] ([`EditorHost::audio`]).
pub struct AudioMut<'a, A: 'static> {
	/// The document's UI.
	pub ui:   &'a mut Ui<A>,
	/// The Audio view.
	pub view: &'a mut AudioView,
}

/// A Video view borrowed from its [`EditorHost`] ([`EditorHost::video`]).
pub struct VideoMut<'a, A: 'static> {
	/// The document's UI.
	pub ui:   &'a mut Ui<A>,
	/// The Video view.
	pub view: &'a mut VideoView,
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

/// A git operation a rules view asks of the host ([`EditorHost::git_op`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitOp {
	/// Stop tracking these paths, keeping the files (`git rm --cached`):
	/// "N files tracked" under an ignore rule.
	Untrack(Vec<String>),
	/// Store files matching the pattern in Git LFS (`git lfs track`).
	LfsTrack(String),
	/// Stop storing files matching the pattern in Git LFS.
	LfsUntrack(String),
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
			label:   label.into(),
			action:  Some(action),
			checked: false,
			radio:   false,
			enabled: true,
			sub:     Vec::new(),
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
		.map(|&(label, key)| {
			let on = current.is_some_and(|c| c.name().eq_ignore_ascii_case(label));
			MenuEntry::new(tr!(key), FileAction::ReopenWith(label)).checked(on)
		})
		.collect()
}

/// The line endings a convert offers, the current style checked.
pub fn line_ending_entries(current: Option<stencil_textbuf::encoding::Eol>) -> Vec<MenuEntry> {
	use stencil_textbuf::encoding::Eol;
	[(Eol::Lf, tr!("file_encoding.lf")), (Eol::CrLf, tr!("file_encoding.crlf"))]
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
	/// Copy the selection's Markdown as text (rendered Markdown; elsewhere
	/// Copy).
	CopyMarkdown,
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
	let is_markup = view.kind() == stencil_code::Kind::Markup;
	view.focus(ui);
	match (mode, what) {
		(Mode::Rendered, ContextCommand::CopyImage | ContextCommand::CopySource) if !is_markup => {
			drop(doc);
			crate::markdown::menu_diagram(app, id, what == ContextCommand::CopySource);
		},
		(Mode::Video, ContextCommand::CopyImage) => {
			drop(doc);
			crate::av::copy_video_frame(app, id);
		},
		(_, ContextCommand::CopyImage) => {
			drop(doc);
			crate::media::copy_image(app, id);
		},
		(_, ContextCommand::CopySource) => {},
		(Mode::Rendered, ContextCommand::CopyMarkdown) if !is_markup => {
			drop(doc);
			crate::markdown::menu_copy_markdown(app, id);
		},
		(_, ContextCommand::CopyColor) => {
			drop(doc);
			crate::media::copy_color(app, id);
		},
		(Mode::Hex, ContextCommand::Copy | ContextCommand::CopyMarkdown | ContextCommand::Cut) => {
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
		(Mode::Pdf, ContextCommand::Copy | ContextCommand::CopyMarkdown | ContextCommand::Cut) => {
			if let Some(pdf) = view.pdf_mut() {
				pdf.copy(ui);
			}
		},
		(Mode::Pdf, ContextCommand::SelectAll) => {
			if let Some(pdf) = view.pdf_mut() {
				pdf.select_all(ui);
			}
		},
		(Mode::Pdf, ContextCommand::FindSelection) => {
			if let Some(pdf) = view.pdf_mut() {
				pdf.use_selection_for_find(ui);
			}
		},
		(Mode::Pdf, _) => {},
		(Mode::Slides, _) => {},
		(Mode::Font, _) => {},
		(Mode::Audio | Mode::Video, _) => {},
		(Mode::Rendered, ContextCommand::FindSelection) if !is_markup => {
			drop(doc);
			crate::markdown::find::use_selection(app, id);
		},
		(Mode::Rendered, _) if is_markup => {},
		(_, ContextCommand::FindSelection) => {
			if let (Some(code), Some(doc)) = (view.code_mut(), doc.as_deref()) {
				code.use_selection_for_find(ui, doc);
			}
		},
		(_, ContextCommand::Paste) => {
			drop(doc);
			app.request_paste(id);
		},
		(
			_,
			ContextCommand::Cut
			| ContextCommand::Copy
			| ContextCommand::CopyMarkdown
			| ContextCommand::SelectAll,
		) => {
			drop(doc);
			let cmd = match what {
				ContextCommand::Cut => EditCommand::Cut,
				ContextCommand::Copy | ContextCommand::CopyMarkdown => EditCommand::Copy,
				_ => EditCommand::SelectAll,
			};
			if mode == Mode::Rendered {
				crate::markdown::menu_command(app, id, cmd);
			} else {
				stencil_code::command(app, id, 0, cmd);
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
	/// Open an executable binary in the host's native disassembler workspace.
	OpenInDisassembler,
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
	/// The shown view's facts (a phone's `ⓘ`: a sheet of what the image
	/// or model is).
	Info,
	/// Hand the file to the system's share sheet (a phone's Open in…, Save
	/// to Files).
	Share,
	/// Every merge conflict is resolved: save the file, stage it and go
	/// back (a phone's `✓ Stage Resolved`).
	StageResolved,
	/// Clicked the LSP status chip in the toolbar (toggle / restart server).
	LspMenu,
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
			Self::OpenInDisassembler => "open-disassembler",
			Self::ViewAsText => "view-text",
			Self::Save => "save",
			Self::Revert => "revert",
			Self::ToggleWrap => "wrap",
			Self::CopyPath => "copy-path",
			Self::CopyRelativePath => "copy-relative-path",
			Self::CreateFolders => "create-folders",
			Self::CopyAsMarkdown => "copy-markdown",
			Self::Info => "info",
			Self::Share => "share",
			Self::StageResolved => "stage-resolved",
			Self::LspMenu => "lsp-menu",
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
			"open-disassembler" => Self::OpenInDisassembler,
			"view-text" => Self::ViewAsText,
			"save" => Self::Save,
			"revert" => Self::Revert,
			"wrap" => Self::ToggleWrap,
			"copy-path" => Self::CopyPath,
			"copy-relative-path" => Self::CopyRelativePath,
			"create-folders" => Self::CreateFolders,
			"copy-markdown" => Self::CopyAsMarkdown,
			"stage-resolved" => Self::StageResolved,
			"lsp-menu" => Self::LspMenu,
			"eol:lf" => Self::LineEndings(Eol::Lf),
			"eol:crlf" => Self::LineEndings(Eol::CrLf),
			"eol:cr" => Self::LineEndings(Eol::Cr),
			_ => return None,
		})
	}
}

/// Applies `changes` to block `id`'s document as one undo group.
///
/// The changes are made by the host or the file view (line-ending
/// conversion, trimming at save, "Take disk"): the block's code view's
/// selections map through it, the views follow, and the host is told.
pub fn apply_edit<A: EditorHost>(app: &mut A, id: u64, changes: ChangeSet, kind: EditKind) {
	let tx = {
		let Some(EditorMut { ui, view, doc: Some(mut doc) }) = app.editor(id) else {
			return;
		};
		let now = ui.now;
		let before = view
			.code_mut()
			.map_or_else(|| Selections::caret(0), |v| v.selections().clone());
		let after = before.mapped(&changes);
		let tx = Transaction { changes, before, after, kind, at_ms: now };
		match view.code_mut() {
			Some(code) => code.apply(ui, &mut doc, &tx),
			None => doc.apply(&tx),
		}
		// A data view shows the edit now: the host re-shows a block only
		// when its dirty state flips.
		if matches!(view.mode(), Mode::Outline | Mode::Form | Mode::Packages | Mode::Rules) {
			view.show(ui, Some(&*doc));
		}
		drop(doc);
		tx
	};
	app.edited(id, &tx);
	app.selection_changed(id);
}
