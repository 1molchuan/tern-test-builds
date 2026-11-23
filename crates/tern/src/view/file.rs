//! File blocks in the window: opening files and the window side of the file
//! service.
//!
//! The one way to open a file is [`open`] (every entry point goes through it;
//! the ones a person starts go through [`open_from`] first, where plugins'
//! `tern.route.open` handlers may claim it), then what follows a file the
//! tree renamed or trashed ([`moved`],
//! [`removed`]). The file service side: which document each block shows,
//! loading it from its host's file hub
//! ([`crate::files`]), forwarding edits, saves and closes, and the states the
//! blocks show (loading, failures, disk conflicts, read-only).
//!
//! Which block shows a file is the session's policy
//! ([`Session::open_file`](crate::session::Session::open_file), [`Where`]);
//! this module resolves paths (canonical, so two spellings of one file are
//! one block), sends directories to the file tree instead, and renders.
//!
//! One [`Document`] per file per window: two blocks on one file share it
//! (each view keeps its own carets and scroll), and the hub keeps every
//! window's copy in step. Text files load as text chunks (the view paints
//! the first screen before the load ends); binaries and images load as
//! bytes (or show from disk) and follow their file there as a clean text
//! does ([`watched`]).
//!
//! Other blocks (notebooks, boards, databases) read and write their files
//! through the same documents, with a [`DocHandle`] per block and file
//! ([`open_document`]): their changes come in as changes from elsewhere
//! (no editor undo entry, no auto-save), and their saves report to them
//! alone ([`document_save_state`]). [`stat`] and [`fetch_bytes`] ask a
//! host's hub about other files for them.

use std::{
	cell::RefCell,
	path::{Path, PathBuf},
	rc::Rc,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use stencil_code::{CodeHost, DocMut, Document, FileMeta, Kind, MenuContext, Mode, OpenTarget};
use stencil_editor::{
	Bar, Crumb, EditorHost, EditorMut, Failure, FailureKind, FileAction, FileView, Load, SaveFailed,
	SaveRequest, Status,
};
use stencil_hash::HashMap;
use stencil_kit::{MenuHandle, MenuItem};
use stencil_system::{DialogResult, MessageBox, MessageKind, SaveDialog};
use stencil_textbuf::{ChangeSet, Rope, Transaction};
use stencil_ui::{KeyPress, Modifiers, NodeId, Ui};

use super::{Tern, guard};
pub use crate::session::file::{FileRef, Open, Where};
use crate::{
	daemon::client::Client,
	files::{
		client::{self, FileEvent, Origin},
		wire,
	},
	plugins::{self, Decision, OpenRequest},
	session::{Pane, hosts::HostId},
	settings::{AutoSave, sqlite::is_text_table},
};

mod disk;
mod info;
mod outline;
pub mod phone;
mod quick;
mod record;
pub mod send;
pub mod sheets;
mod undo;
mod web;

pub use disk::subtitle as disk_subtitle;
pub use phone::{Return, keep_as_tab, open_page, phone_crumbs, phone_pop};
pub use quick::quick_look;

/// How long a save may run before the dirty dot turns into a ring (ms).
const SAVING_MS: f64 = 150.0;
/// How long the "Updated from disk" chip stays (ms).
const UPDATED_MS: f64 = 2_000.0;
/// How long a binary's file must rest after a change before its blocks
/// read it again (ms): a build writing a PDF for seconds reloads it once,
/// written.
const SETTLE_MS: f64 = 400.0;

/// The window's open files and its link to their hubs.
#[derive(Default)]
pub struct Files {
	/// The file service client (one link per host).
	client:       client::Files,
	/// Hosts linked so far, with the daemon connection each goes through
	/// (`None`: this machine's in-process hub).
	linked:       Vec<(HostId, Option<Client>)>,
	/// This machine runs its hub in-process (no daemon).
	local:        bool,
	/// Every open document.
	docs:         Vec<Doc>,
	/// Index of [`Self::docs`] by document id.
	doc_index:    HashMap<u64, usize>,
	/// What each block shows: block id, the session's epoch for it, doc.
	blocks:       Vec<Shown>,
	/// Index of [`Self::blocks`] by block id.
	block_index:  HashMap<u64, usize>,
	/// The blocks a dialog asks about, one entry per dialog waiting for an
	/// answer (no auto-save meanwhile).
	asking:       Vec<u64>,
	/// Blocks told once that they are read-only.
	told:         Vec<u64>,
	/// The window's waker, for the documents' highlighters.
	waker:        stencil_thread::Wake,
	/// Byte fetches for other things than a document's own bytes.
	fetches:      Vec<Fetch>,
	/// Downloads of the web images rendered Markdown shows.
	web:          web::Downloads,
	/// Files opened lately, newest first (the Files scope lists them on
	/// top).
	recent:       Vec<FileRef>,
	/// Notes closed whose Undo has not run out: deleted when it does.
	closing:      Vec<ClosedNote>,
	/// New notes waiting for their (empty) text to load, and what they
	/// start out holding ([`seeded_note`]).
	seeds:        Vec<(FileRef, String)>,
	/// A recording of where the views stand is due ([`record_soon`]).
	recording:    bool,
	/// The auto-save delay's timer is set ([`arm_auto_save`]).
	auto_timer:   bool,
	/// Blocks' own documents ([`open_document`]).
	handles:      Vec<Bound>,
	/// Index of [`Self::handles`] by [`DocHandle`] id.
	handle_index: HashMap<u64, usize>,
	/// The last [`DocHandle`] given out.
	last_handle:  u64,
	/// Stats [`stat`] asked, by ticket, and where each answer goes.
	stats:        Vec<(u64, StatReply)>,
	/// Byte fetches of blocks that ended ([`fetch_bytes`]): block, key,
	/// bytes or why not.
	arrived:      Vec<(u64, String, Fetched)>,
	/// A pasted clipboard image, while the focused rendered Markdown view
	/// takes the paste ([`paste_markdown_image`]).
	pasted:       Option<stencil_window::Image>,
	/// The document the Files pane's hover card holds open ([`hold_peek`]).
	peeked:       Option<u64>,
	/// The phone's file pages' ways back ([`phone::Pages`]).
	pages:        phone::Pages,
	/// A tab or session closing as its blocks' unsaved text is settled
	/// ([`guard_close`]).
	settling:     Settling,
	/// Loads stop after each document's first chunk ([`hold_loads`]).
	hold:         bool,
	/// The events held back meanwhile, in order.
	held:         Vec<FileEvent>,
}

/// Where closing a tab or session stands with the unsaved text of its file
/// blocks ([`guard_close`]).
#[derive(Default)]
struct Settling {
	/// Blocks whose unsaved text the user chose not to save: the close
	/// loses it without asking again.
	discarded:   Vec<u64>,
	/// The close waiting on saves, and the blocks whose saves it waits on.
	after_saves: Option<(guard::Target, Vec<u64>)>,
	/// The close goes on after an answer ([`go_on`]): what was settled
	/// stays settled.
	continuing:  bool,
}

/// The stored git versions of a peeked document.
pub(super) enum PeekGit {
	Pending,
	Ready(Box<Option<stencil_code::git::Bases>>),
}

/// The document [`hold_peek`] holds, as far as it loaded.
pub(super) enum Peeked {
	/// Still arriving.
	Loading,
	/// Its text, metadata and stored git versions once the hub reads them.
	Text(Rope, FileMeta, PeekGit),
	/// It is no text the hub holds (a binary, too large, gone): read it
	/// by its bytes instead.
	Other,
}

/// Holds `file`'s document open for the Files pane's hover card (`None`:
/// lets it go), so its text and stored git versions load as a block's do,
/// and a block opening it next finds it loaded: one let go closes at the
/// next sync unless a block bound it (a click glimpsing the card's file).
/// False when `file`'s host has no hub linked.
pub(super) fn hold_peek(app: &mut Tern, file: Option<&FileRef>) -> bool {
	let files = &mut app.files;
	let held = match file.filter(|f| files.is_linked(f.host)) {
		Some(file) => Some(if let Some(d) = files.doc_of(file) {
			d.id
		} else {
			let id = files.client.open(file, false);
			files.push_doc(Doc::new(id, file.clone(), Kind::guess(&file.path)));
			id
		}),
		None => None,
	};
	files.peeked = held;
	held.is_some()
}

/// The document [`hold_peek`] holds, as far as it loaded; `None` without
/// one.
pub(super) fn peeked(app: &Tern) -> Option<Peeked> {
	let id = app.files.peeked?;
	let doc = app.files.doc(id)?;
	if doc.error.is_some() || matches!(doc.load, Load::Failed(_)) {
		return Some(Peeked::Other);
	}
	let text = doc.text.as_ref().filter(|_| doc.load == Load::Ready);
	Some(text.map_or(Peeked::Loading, |text| {
		let text = text.borrow();
		Peeked::Text(text.text.clone(), text.meta.clone(), doc.peek_git())
	}))
}

/// The stored git versions of the document [`hold_peek`] holds, for a card
/// that shows its text already and waits only for them: what [`peeked`]
/// would say of them, without copying the text again. `None` while
/// `peeked` has no text to give.
pub(super) fn peeked_git(app: &Tern) -> Option<PeekGit> {
	let id = app.files.peeked?;
	let doc = app.files.doc(id)?;
	let failed = doc.error.is_some() || matches!(doc.load, Load::Failed(_));
	(!failed && doc.text.is_some() && doc.load == Load::Ready).then(|| doc.peek_git())
}

/// Pastes clipboard `image` into the focused rendered Markdown view.
///
/// The view takes the paste (a paste without text) and asks for the image
/// ([`EditorHost::paste_image`]), which is saved beside the document and
/// inserted. Returns whether such a view has focus.
pub fn paste_markdown_image(app: &mut Tern, image: stencil_window::Image) -> bool {
	let Some(id) = app.session.focus_id() else {
		return false;
	};
	if app
		.stage
		.file_mut(id)
		.and_then(stencil_editor::FileView::markdown_mut)
		.is_none()
	{
		return false;
	}
	app.files.pasted = Some(image);
	stencil_ui::Ui::handle_input(app, stencil_ui::InputEvent::Paste(String::new()));
	app.files.pasted = None;
	true
}

/// Saves the pasted image of block `id` beside its document as
/// `<doc-stem>-<n>.png` (the first free `n`): its name, relative to the
/// document. `None` for documents not on this machine or not saved yet.
#[cfg(not(target_arch = "wasm32"))]
fn save_pasted(app: &Tern, id: u64, image: &stencil_window::Image) -> Option<String> {
	let block = app.session.pane(id).and_then(Pane::file)?;
	let path = &block.file.path;
	if block.is_note() || path.is_empty() || !crate::session::hosts::on_this_machine(block.file.host)
	{
		return None;
	}
	let dir = block.file.dir();
	let stem = path.file_stem()?.to_string_lossy().into_owned();
	let mut png = Vec::new();
	stencil_image::encode_png(image.width, image.height, &image.pixels, &mut png)
		.inspect_err(|error| tracing::warn!(%error, "pasted image not encoded"))
		.ok()?;
	let name = (1..=i32::MAX)
		.map(|n| format!("{stem}-{n}.png"))
		.find(|name| !dir.join(name).exists())?;
	std::fs::write(dir.join(&name), png)
		.inspect_err(|error| tracing::warn!(%error, %name, "pasted image not saved"))
		.ok()?;
	Some(name)
}

/// How a document in folder `dir` links to `path`: relative to `dir`
/// (`img/a.png`, `../b.pdf`) when both are absolute and share more than
/// the root, else `None` (the path as given).
fn relative_link(dir: &Path, path: &Path) -> Option<String> {
	use std::path::Component;
	if !dir.is_absolute() || !path.is_absolute() {
		return None;
	}
	let from: Vec<Component<'_>> = dir.components().collect();
	let to: Vec<Component<'_>> = path.components().collect();
	let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
	if !from[..common]
		.iter()
		.any(|c| matches!(c, Component::Normal(_)))
	{
		return None;
	}
	let mut parts: Vec<String> = vec![String::from(".."); from.len() - common];
	parts.extend(
		to[common..]
			.iter()
			.map(|c| c.as_os_str().to_string_lossy().into_owned()),
	);
	Some(parts.join("/"))
}

/// A block's fetched file bytes ([`fetch_bytes`]), or why not.
pub type Fetched = Result<Arc<[u8]>, String>;

/// Where a [`stat`] answer goes.
type StatReply = Box<dyn FnOnce(&mut Tern, Result<wire::Stat, wire::Error>)>;

/// A block's own document on a file ([`open_document`]): what a notebook,
/// board or database block reads and writes its file through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DocHandle(u64);

/// A [`DocHandle`]: its block, its file and the document it binds.
struct Bound {
	/// The handle.
	handle:  DocHandle,
	/// The block it belongs to (it goes with the block).
	block:   u64,
	/// The file.
	file:    FileRef,
	/// A missing file opens as a new, empty one.
	create:  bool,
	/// The document (client id) once its host's hub is linked.
	doc:     Option<u64>,
	/// Where its last save stands.
	save:    SaveState,
	/// Text [`replace_document`] gave before the document loaded.
	text:    Option<String>,
	/// A save [`save_document`] asked before the document loaded: to, over,
	/// create folders.
	saving:  Option<(Option<PathBuf>, Option<u64>, bool)>,
	/// [`close_document`] ran: it goes once what waits above is sent.
	closing: bool,
}

/// A block document as its block reads it ([`document`]).
#[derive(Clone, Debug)]
pub struct DocState {
	/// Where the load stands.
	pub load:      Load,
	/// The text (while it loads, what arrived; `None` for a binary).
	pub text:      Option<Rope>,
	/// The text's version: any change from anywhere bumps it.
	pub version:   u64,
	/// Bumped when the text changes from the disk (a reload, a revert, a
	/// hub that reopened it) or a save no handle asked for wrote it
	/// (another window's, a file block's).
	pub disk_seq:  u64,
	/// The text matches the disk.
	pub clean:     bool,
	/// The file does not exist (yet, or any more): a save creates it.
	pub missing:   bool,
	/// Why changes are refused.
	pub read_only: Option<String>,
	/// Decoding replaced bytes its encoding can't read: a save would not
	/// write them back.
	pub lossy:     bool,
	/// Why the hub could not open it as text.
	pub failed:    Option<wire::Error>,
}

/// Where a block document's last save stands ([`document_save_state`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SaveState {
	/// None asked.
	#[default]
	Idle,
	/// Asked, not written yet.
	Saving,
	/// Written (`created`: the file did not exist before).
	Saved {
		/// The save created the file.
		created: bool,
	},
	/// It failed, for this reason.
	Failed(String),
	/// The file changed on disk since the document last matched it: the
	/// disk as it is now (save with its hash as `over` to overwrite).
	Changed(wire::Disk),
}

/// A note closed whose Undo has not run out: what brings it back as it
/// was.
struct ClosedNote {
	/// The note.
	file: FileRef,
	/// Where its view stood.
	view: crate::session::file::ViewState,
	/// How it was shown (rendered or source).
	mode: Mode,
}

/// How long the views rest (caret, selection, scroll) before where they
/// stand is recorded into the session, which publishes it.
const RECORD_MS: f64 = 500.0;

/// How long a closed note can come back (the Undo toast's 6 s and its
/// fade) before it is deleted.
const NOTE_UNDO_MS: f64 = 6_500.0;

/// How many recently opened files the Files scope remembers.
const RECENT: usize = 24;

/// A byte fetch in flight and what it is for.
struct Fetch {
	/// The client's ticket.
	ticket: u64,
	/// What asked.
	what:   Fetching,
	/// The bytes so far.
	bytes:  Vec<u8>,
	/// The file's whole size (the fetch may ask for less).
	size:   u64,
}

/// What a [`Fetch`] is for.
enum Fetching {
	/// An asset block `id`'s view referenced by `path` (a Markdown image).
	Asset(u64, String),
	/// The disk version of block `id`'s file, for Compare.
	Disk(u64),
	/// The disk version of block `id`'s file, for the phone's
	/// changed-on-disk card ([`disk::fetched`]).
	Note(u64),
	/// A local copy of owner `id`'s remote file for the platform's reader
	/// or player (External kinds), streamed to disk as it arrives: a
	/// document's, or a surface media viewer's ([`super::surface_media`]).
	Copy(u64, std::fs::File, LocalCopy),
	/// The file surface media viewer `id` shows ([`super::surface_media`]).
	Media(u64),
	/// The file force-click peek `n` shows ([`super::quicklook`]).
	Peek(u64),
	/// Bytes block `block` asked for under a key ([`fetch_bytes`]).
	Block(u64, String),
	/// Profile block `block`'s file, parsed as its pieces come
	/// ([`read_profile`]).
	Profile(u64),
	/// A file of download `job`, written where it goes as its pieces come
	/// ([`fetch_download`]).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	Download(u64),
}

/// A file's copy on this machine for the platform's reader or player
/// (`stencil_editor::Media::External` needs a local path): a remote file
/// streamed down, or a git revision's bytes. It lives in this session's
/// temporary directory under its owner's key (a document, a media viewer)
/// and is removed when dropped.
pub(crate) struct LocalCopy(std::path::PathBuf);

impl LocalCopy {
	/// A new, empty copy named after `file`'s name, for owner `key`.
	fn create(key: u64, file: &FileRef) -> std::io::Result<(std::fs::File, Self)> {
		let name = file
			.path
			.file_name()
			.map_or_else(|| std::ffi::OsString::from("file"), ToOwned::to_owned);
		Self::open(key, &name)
	}

	/// A copy of `bytes` named `name` (its extension tells the reader the
	/// format), for owner `key`.
	pub(crate) fn write(key: u64, name: &std::ffi::OsStr, bytes: &[u8]) -> std::io::Result<Self> {
		use std::io::Write as _;
		let (mut out, copy) = Self::open(key, name)?;
		out.write_all(bytes)?;
		Ok(copy)
	}

	/// The copy's path.
	pub(crate) fn path(&self) -> &std::path::Path {
		&self.0
	}

	/// Creates owner `key`'s empty file `name`, in a folder of its own: a
	/// fresh copy of a file that changed has another address than the copy
	/// it replaces (which goes when dropped).
	fn open(key: u64, name: &std::ffi::OsStr) -> std::io::Result<(std::fs::File, Self)> {
		/// Tells one owner's copies apart.
		static NEXT: AtomicU64 = AtomicU64::new(0);
		let n = NEXT.fetch_add(1, Ordering::Relaxed);
		let dir = std::env::temp_dir()
			.join(format!("tern-files-{}", std::process::id()))
			.join(format!("{key}-{n}"));
		std::fs::create_dir_all(&dir)?;
		let path = dir.join(name);
		Ok((std::fs::File::create(&path)?, Self(path)))
	}
}

impl Drop for LocalCopy {
	fn drop(&mut self) {
		let _ = std::fs::remove_file(&self.0);
		if let Some(dir) = self.0.parent() {
			let _ = std::fs::remove_dir(dir);
		}
	}
}

/// A block and the document it shows.
#[derive(Clone, Copy, Debug)]
struct Shown {
	/// The block.
	id:     u64,
	/// The epoch it was bound at ([`crate::session::FileBlock::epoch`]).
	epoch:  u64,
	/// The document (client id).
	doc:    u64,
	/// The view was put back where the block stood
	/// ([`crate::session::FileBlock::view`]) once its text arrived.
	placed: bool,
	/// The view waits to show the file's first git change
	/// ([`crate::session::file::Start::FirstChange`]).
	first:  FirstChange,
	/// The document kind the block last took ([`follow_kinds`]; `None`:
	/// none yet).
	kind:   Option<Kind>,
}

/// A view waiting to show its file's first change against git
/// ([`crate::session::file::Start::FirstChange`]): the stored versions
/// arrive and the diff runs off the UI thread, so it moves there once they
/// land, and only if the view has not moved since it started waiting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum FirstChange {
	/// Not waiting.
	#[default]
	Off,
	/// Waiting; where the view stood (primary selection, scroll anchor)
	/// when it first had a place (`None`: not yet).
	Armed(Option<(stencil_textbuf::Selection, usize)>),
}

impl FirstChange {
	/// Starts waiting.
	pub(super) const fn arm() -> Self {
		Self::Armed(None)
	}

	/// Advances on `view` showing `doc` (`git_known`: the file's stored
	/// versions arrived, or none exist): once the view's diff for this text
	/// landed, moves the caret to the first change and centers it (no
	/// change: stays at the top) and stops; a view the user moved
	/// meanwhile stops where it is. Whether it moved the view.
	pub(super) fn advance(
		&mut self,
		ui: &mut Ui<Tern>,
		view: &mut FileView,
		doc: &Document,
		git_known: bool,
	) -> bool {
		let Self::Armed(start) = *self else {
			return false;
		};
		let Some(at) = view.position(ui, doc) else {
			return false;
		};
		let now = (at.selection, at.top);
		match start {
			None => *self = Self::Armed(Some(now)),
			Some(was) if was != now => {
				*self = Self::Off;
				return false;
			},
			Some(_) => {},
		}
		if !git_known || !view.git_settled(doc) {
			return false;
		}
		*self = Self::Off;
		let Some(line) = view.first_change(doc) else {
			return false;
		};
		view.goto(ui, doc, line, 0);
		true
	}
}

/// A question a dialog asks about a block.
#[derive(Clone, Debug)]
enum Ask {
	/// Where to Save As.
	SaveAs(u64),
	/// Save, don't save or cancel closing dirty block `id`.
	Close(u64),
	/// Save, don't save or cancel closing tab or session `target`, whose
	/// `blocks` hold unsaved text the close would lose ([`guard_close`]).
	CloseAll { blocks: Vec<u64>, target: guard::Target },
	/// Save, don't save or cancel showing dirty block `id`'s file as a
	/// table ([`show_table`]).
	Table(u64),
	/// Overwrite a file that changed on disk (its hash now).
	Overwrite(u64, u64),
}

impl Ask {
	/// The blocks asked about.
	fn blocks(&self) -> &[u64] {
		match self {
			Self::SaveAs(id) | Self::Close(id) | Self::Table(id) | Self::Overwrite(id, _) => {
				std::slice::from_ref(id)
			},
			Self::CloseAll { blocks, .. } => blocks,
		}
	}
}

/// Asks `message` about `ask`'s blocks; the answer goes to [`answer`].
fn ask_message(app: &mut Tern, message: MessageBox, ask: Ask) {
	app.files.asking.extend_from_slice(ask.blocks());
	app.system
		.message_box_then(message, move |app: &mut Tern, result| {
			answer(app, ask, &result);
		});
}

/// How a block leaves once its text is written (Save in a question about
/// it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leave {
	/// It closes.
	Close,
	/// Its file's table takes its place ([`show_table`]).
	Table,
	/// Its file is staged as resolved and the page goes
	/// ([`disk::staged`]).
	Stage,
}

/// One open file.
struct Doc {
	/// The client's id for it.
	id:          u64,
	/// The file.
	file:        FileRef,
	/// What it is (from the extension until its bytes say): the one
	/// decision every block showing it follows ([`follow_kinds`]).
	kind:        Kind,
	/// Its text, for text kinds once the hub sent its metadata.
	text:        Option<Rc<RefCell<Document>>>,
	/// Its bytes, for binary kinds once they arrived.
	bytes:       Option<Arc<[u8]>>,
	/// Its file paged from disk for the hex view (a binary or a text past
	/// the text limit on this machine: never read whole).
	pages:       Option<Arc<dyn stencil_editor::ByteSource>>,
	/// Bytes arriving for binary kinds (ticket, buffer).
	fetch:       Option<(u64, Vec<u8>)>,
	/// The local copy of a remote External file, once it arrived.
	local:       Option<LocalCopy>,
	/// Where the load stands.
	load:        Load,
	/// The file on disk as last seen (`None`: new or removed).
	disk:        Option<wire::Disk>,
	/// The path did not exist: the first save creates it.
	new_file:    bool,
	/// Why edits are refused.
	read_only:   Option<String>,
	/// The disk bar.
	bar:         Bar,
	/// Unsaved text came from a hot-exit journal.
	restored:    bool,
	/// Reloaded from disk at this time (the quiet chip).
	updated:     Option<f64>,
	/// A save started at this time.
	saving:      Option<f64>,
	/// The last save that left nothing unsaved finished at this time (the
	/// phone's `✓ Saved` under the title).
	saved:       Option<f64>,
	/// How many undo steps the text held at that save (the edits since
	/// count from it).
	saved_undo:  usize,
	/// The last save failed (the block shows why, with the fix).
	save_failed: Option<SaveFailed>,
	/// Blocks leaving once this save finishes.
	leaving:     Vec<(u64, Leave)>,
	/// The user kept their text over this disk version (its hash): the next
	/// save overwrites it without asking.
	over:        Option<u64>,
	/// The file's size.
	size:        u64,
	/// Modification time (ns since the epoch).
	mtime:       Option<i64>,
	/// The text version a note's title was taken from.
	titled:      Option<u64>,
	/// Its stored versions in its repository (the inline git diff).
	git:         Option<stencil_code::git::Bases>,
	/// The hub said what they are (none, too).
	git_known:   bool,
	/// Stages sent and not answered.
	staging:     u32,
	/// This window changed the text since it was last saved: what
	/// auto-save may write (another window's edits are its own to save).
	edited:      bool,
	/// When the auto-save delay runs out ([`AutoSave::AfterDelay`]).
	auto_at:     Option<f64>,
	/// The save in flight is an auto-save: a disk change it runs into
	/// raises the conflict bar instead of asking.
	auto:        bool,
	/// Bumped as [`DocState::disk_seq`] says.
	disk_seq:    u64,
	/// Why the hub could not open it ([`DocState::failed`]).
	error:       Option<wire::Error>,
	/// Who asked each save in flight, oldest first: a block (`None`), or
	/// a handle and whether the file was missing then.
	savers:      std::collections::VecDeque<Option<(DocHandle, bool)>>,
	/// A binary's file on disk as its watch last told ([`watched`]).
	seen:        Option<Result<wire::Stat, wire::Error>>,
	/// This window's text when its hub reopened the file, until the fresh
	/// text has loaded ([`reopened`]).
	mine:        Option<Mine>,
}

/// A document's text when its hub lost the buffer and reopened the file
/// ([`FileEvent::Reopened`]), and what this window knew of it then.
struct Mine {
	/// The text.
	text:     Rope,
	/// It held text the disk did not.
	dirty:    bool,
	/// The disk it was last told of.
	disk:     Option<wire::Disk>,
	/// The conflict bar showed.
	conflict: bool,
}

impl Doc {
	/// Its stored git versions as a hover card takes them ([`peeked`]).
	fn peek_git(&self) -> PeekGit {
		if self.git_known {
			PeekGit::Ready(Box::new(self.git.clone()))
		} else {
			PeekGit::Pending
		}
	}

	/// A document about to open `file` as client doc `id`.
	fn new(id: u64, file: FileRef, kind: Kind) -> Self {
		Self {
			id,
			file,
			kind,
			text: None,
			bytes: None,
			pages: None,
			fetch: None,
			local: None,
			load: Load::Opening,
			disk: None,
			new_file: false,
			read_only: None,
			bar: Bar::None,
			restored: false,
			updated: None,
			saving: None,
			saved: None,
			saved_undo: 0,
			save_failed: None,
			leaving: Vec::new(),
			over: None,
			size: 0,
			mtime: None,
			titled: None,
			git: None,
			git_known: false,
			staging: 0,
			edited: false,
			auto_at: None,
			auto: false,
			disk_seq: 0,
			error: None,
			savers: std::collections::VecDeque::new(),
			seen: None,
			mine: None,
		}
	}
}

/// What [`open_from`] did with a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opened {
	/// A block shows it (a plugin block a route chose included).
	Block(u64),
	/// A plugin's route took it with no block to show: it followed a URL
	/// instead, or handled the file itself (`handled = true`).
	Routed,
	/// Nothing opened it.
	Failed,
}

impl Opened {
	/// The block showing the file, if one does.
	pub const fn block(self) -> Option<u64> {
		match self {
			Self::Block(id) => Some(id),
			Self::Routed | Self::Failed => None,
		}
	}
}

impl From<Option<u64>> for Opened {
	fn from(block: Option<u64>) -> Self {
		block.map_or(Self::Failed, Self::Block)
	}
}

/// Opens `open` for `origin`: what became of it.
///
/// `origin` is where a person asked: the palette, the Files pane, a
/// drop, a link, the system, `tern open`, a menu): the plugins'
/// `tern.route.open` handlers decide first (a plugin block, a URL, another
/// path, or nothing more), else [`open`].
pub fn open_from(app: &mut Tern, mut open: Open, origin: plugins::Origin) -> Opened {
	open.file.path = resolve(app, &open.file);
	let request = OpenRequest {
		path: open.file.path.to_string_lossy().into_owned(),
		line: open.line,
		col: open.col,
		host: app
			.session
			.host(open.file.host)
			.map_or_default(|h| h.name.clone()),
		how: String::from(how_name(open.how)),
		origin,
	};
	match plugins::route_open(app, &request) {
		None => {},
		Some(Decision::Block { kind, args }) => {
			let dir = open.file.path.parent().map(Path::to_path_buf);
			let id = app
				.session
				.routed_plugin_block(open.file.host, &kind, args, dir, open.how);
			app.render();
			return id.into();
		},
		Some(Decision::Url(url)) => {
			let focus = app.session.focus_id().unwrap_or_default();
			if !super::routed_link(app, focus, &url, Modifiers::default()) {
				super::follow_link(app, focus, &url, Modifiers::default(), false);
			}
			return Opened::Routed;
		},
		Some(Decision::Path { path, how }) => {
			open.file.path = PathBuf::from(path);
			if let Some(how) = how.and_then(|h| plugins::how(&h, app.session.focus_id())) {
				open.how = how;
			}
		},
		Some(Decision::Handled) => return Opened::Routed,
	}
	// A glimpse from the Files pane, the palette or the like keeps showing
	// the source; a link's shows the page as it always did.
	if (origin == plugins::Origin::Link || open.how != Where::Glimpse)
		&& let Some(id) = open_web_page(app, &open)
	{
		return Opened::Block(id);
	}
	self::open(app, open).into()
}

/// Shows a web page on this machine in a browser block; `None`, opening
/// nothing, for any other file.
///
/// A page is a `.html`, `.htm` or `.xhtml` file opened without a line (a
/// line asks for the source); it loads as a browser opening its `file://`
/// address would, stylesheets, scripts and images beside it included.
/// Where an editor would reuse a block (`Default`, `Preview`, `Replace`)
/// the browser block already showing the page reloads it; otherwise a new
/// one goes where `open.how` says.
pub fn open_web_page(app: &mut Tern, open: &Open) -> Option<u64> {
	let path = &open.file.path;
	let page = path.extension().is_some_and(|ext| {
		["html", "htm", "xhtml"]
			.iter()
			.any(|e| ext.eq_ignore_ascii_case(e))
	});
	if !page
		|| open.line.is_some()
		|| open.file.host != crate::session::hosts::LOCAL
		|| !path.is_file()
	{
		return None;
	}
	let url = stencil_os::path::file_url(path)?;
	let reuse = matches!(open.how, Where::Default | Where::Preview | Where::Replace(_));
	let id = if let Some(id) = app.session.browser_showing(&url).filter(|_| reuse) {
		app.session.focus(id);
		super::browser::load(app, id, &url);
		id
	} else {
		app.session.new_browser(&url, open.how)
	};
	tracing::debug!(id, "web page opened");
	app.render();
	Some(id)
}

/// The `how` name (`req.how` of `tern.route.open`) of `how`.
const fn how_name(how: Where) -> &'static str {
	match how {
		Where::Default => "default",
		Where::Preview => "preview",
		Where::Beside => "beside",
		Where::Below => "below",
		Where::Pip => "pip",
		Where::Split(..) => "split",
		Where::Tab => "tab",
		Where::Replace(_) => "replace",
		Where::Over(_) => "over",
		Where::Glimpse => "glimpse",
	}
}

/// Opens `open.file` per `open.how`; returns the block showing it (`None`
/// when its host is not attached, or it is a directory, which the file
/// tree shows instead).
pub fn open(app: &mut Tern, mut open: Open) -> Option<u64> {
	let _span = tracing::debug_span!("file_open", path = %open.file.path.display()).entered();
	open.file.path = resolve(app, &open.file);
	// On the phone a file opens as a page over where it was asked for.
	open.how = phone::how(app, open.how);
	// Chrome/V8 CPU profiles open in the profiler on their own host.
	if super::profiler::opens(&open.file.path) {
		return super::profiler::open_file(app, open.file, open.how);
	}
	// Databases, data files and DB4S projects open in a SQLite block on the
	// file's host (every route lands here: Finder, `tern open`, the Files
	// pane, drops, the palette); a line of a CSV file is in its text.
	let line = open.line.is_some() && is_text_table(&open.file.path);
	// On the phone CSV opens as a file page in its Table mode instead.
	let phone_table = !line && super::phone::on(app) && is_text_table(&open.file.path);
	if !line && !phone_table && super::sqlite::opens_on(app, &open.file) {
		let how = match open.how {
			// A preview never takes over a database.
			Where::Preview | Where::Replace(_) => Where::Default,
			how => how,
		};
		// The block goes in the file's host.
		app.session.switch_host(open.file.host);
		return super::sqlite::open_path(app, &open.file.path, false, how);
	}
	// Jupyter notebooks open in a notebook block on every host.
	if super::notebook::opens(&open.file.path) {
		let how = match open.how {
			Where::Preview | Where::Replace(_) => Where::Default,
			how => how,
		};
		return super::notebook::open_file(app, open.file, how);
	}
	let opened = app.session.open_file(&open)?;
	tracing::debug!(id = opened.id, path = %open.file.path.display(), "file block opened");
	if let Where::Over(under) = open.how {
		phone::cover(app, under);
	}
	if phone_table && opened.fresh {
		record::table_mode(app, opened.id);
	}
	app.files.note_recent(&open.file);
	app.render();
	if let Some((line, col)) = open.line.map(|l| (l, open.col.unwrap_or(1))) {
		goto(app, opened.id, line.saturating_sub(1), col.saturating_sub(1));
	}
	Some(opened.id)
}

/// Opens a file's source directly, bypassing specialized viewers.
pub(super) fn open_source(app: &mut Tern, open: Open) -> Option<u64> {
	let opened = app.session.open_file(&open)?;
	app.files.note_recent(&open.file);
	app.render();
	Some(opened.id)
}

/// What Tern opens for the system: files in file blocks, folders in a tab.
///
/// An alternate handler ("Open With"), never the default, for text, source
/// code, Markdown, images and SVG; folders get "Open in Tern"
/// ([`open_files`]); file managers start the terminal emulator in a folder
/// (`crate::view::world::BUNDLE`'s desktop entry,
/// `crate::view::world::boot`'s launch directory). The `tern:`
/// scheme carries "Connect from mobile" codes (`tern://pair?…`,
/// [`super::pair`]) and links to omp sessions (`tern://omp?…`,
/// `super::session_link`).
pub fn associations() -> stencil_window::Associations {
	use stencil_window::{FileRole, FileType, UrlScheme};
	let kind = |name: &str, role: FileRole, extensions: &[&str], mime: &[&str]| FileType {
		name: name.to_owned(),
		extensions: extensions.iter().map(|&e| e.to_owned()).collect(),
		mime_types: mime.iter().map(|&m| m.to_owned()).collect(),
		role,
		uti: None,
		icon: None,
	};
	stencil_window::Associations {
		schemes:    vec![UrlScheme {
			scheme: String::from("tern"),
			name:   String::from("Tern link"),
		}],
		file_types: vec![
			kind("Plain text", FileRole::Editor, &["txt", "text", "log"], &["text/plain"]),
			kind("Markdown", FileRole::Editor, &["md", "markdown", "mdown", "mkd"], &[
				"text/markdown",
			]),
			kind(
				"Source code",
				FileRole::Editor,
				&[
					"rs", "toml", "json", "yaml", "yml", "js", "mjs", "ts", "tsx", "jsx", "py", "rb",
					"go", "c", "h", "cc", "cpp", "hpp", "swift", "kt", "java", "sh", "zsh", "fish",
					"css", "html", "xml", "sql", "lua", "zig", "nix",
				],
				&["text/x-source"],
			),
			kind("Image", FileRole::Viewer, &["png", "jpg", "jpeg", "gif", "webp"], &[
				"image/png",
				"image/jpeg",
				"image/gif",
				"image/webp",
			]),
			kind("SVG drawing", FileRole::Editor, &["svg"], &["image/svg+xml"]),
			kind("SQLite project", FileRole::Editor, &["sqbpro"], &["application/x-sqbpro"]),
			kind("Jupyter notebook", FileRole::Editor, &["ipynb"], &["application/x-ipynb+json"]),
			kind("CPU profile", FileRole::Viewer, &["cpuprofile"], &[]),
		]
		.into_iter()
		// What database blocks open: databases to edit, data files to view.
		.chain(stencil_db::format::FORMATS.into_iter().map(|f| {
			let role = if f.table().is_some() {
				FileRole::Viewer
			} else {
				FileRole::Editor
			};
			kind(f.name, role, f.extensions, f.mime)
		}))
		.collect(),
		folders:    true,
	}
}

/// The system asked to open `paths`: each file in a tab of its own, in its
/// directory; a directory in a tab there.
///
/// Finder's "Open With", the Dock icon, `--open-file` and second launches
/// ask. A directory a window launched for takes its fresh tab
/// ([`Session::launch_in`](crate::session::Session::launch_in)).
pub fn open_files(app: &mut Tern, paths: &[PathBuf]) {
	for path in paths {
		#[cfg(not(target_arch = "wasm32"))]
		if path.is_dir() {
			app.session.launch_in(path.clone(), None);
			continue;
		}
		open_from(app, Open::new(FileRef::local(path.clone()), Where::Tab), plugins::Origin::System);
	}
	app.render();
}

/// A file the tree renamed or moved (or a directory holding open files):
/// blocks showing it follow to `to`, keeping their text, dirty state and
/// view; the hub learns the new path at the next save.
pub fn moved(app: &mut Tern, from: &FileRef, to: &FileRef) {
	if follow(app, from, to) {
		app.render();
	}
}

/// [`moved`] without the render: whether any block followed.
fn follow(app: &mut Tern, from: &FileRef, to: &FileRef) -> bool {
	let moved = app.session.file_moved(from, to);
	if moved.is_empty() {
		return false;
	}
	for doc in &mut app.files.docs {
		if doc.file.host != from.host {
			continue;
		}
		if doc.file.path == from.path {
			doc.file = to.clone();
		} else if let Ok(rest) = doc.file.path.strip_prefix(&from.path) {
			doc.file = FileRef { host: to.host, path: to.path.join(rest) };
		}
	}
	// The hub keys buffers by path: rebinding keeps the text (the moved
	// file's contents are identical) and the edits stay local until a
	// save writes them at the new path.
	for id in moved {
		if let Some(shown) = app.files.block_mut(id)
			&& let Some(block) = app.session.pane(id).and_then(Pane::file)
		{
			shown.epoch = block.epoch;
		}
	}
	true
}

/// A file the tree trashed (or a directory holding open files): clean
/// blocks show the deleted bar with Close, dirty ones keep their text as
/// unsaved work at the old path (Save recreates it).
pub fn removed(app: &mut Tern, file: &FileRef) {
	let mut any = false;
	for doc in &mut app.files.docs {
		let inside = doc.file.host == file.host
			&& (doc.file.path == file.path || doc.file.path.starts_with(&file.path));
		if inside {
			doc.disk = None;
			doc.bar = Bar::Deleted { dirty: app.files.client.dirty(doc.id) };
			any = true;
		}
	}
	if any {
		app.render();
	}
}

/// Moves file block `id`'s caret to `line`, `col` (0-based) and shows it.
pub fn goto(app: &mut Tern, id: u64, line: u32, col: u32) {
	let Tern { ui, stage, files, session, .. } = app;
	let Some(view) = stage.file_mut(id) else {
		return;
	};
	// A text still loading may not hold the line yet: the target waits
	// for the whole text (sync applies it).
	let doc = session
		.pane(id)
		.and_then(Pane::file)
		.and_then(|b| files.doc_of(&b.file))
		.filter(|d| d.load == Load::Ready)
		.and_then(|d| d.text.clone());
	match doc {
		Some(doc) => view.goto(ui, &doc.borrow(), line, col),
		None => {
			if let Some(block) = session.pane_mut(id).and_then(Pane::file_mut) {
				block.goto = Some((line, col));
			}
		},
	}
}

/// Links hubs, binds blocks to documents and shows each block's state.
/// Runs at the end of every stage sync.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("file_sync").entered();
	phone::follow_shell(app);
	phone::sweep(app);
	phone::follow_saving(app);
	link_hosts(app);
	bind_blocks(app);
	follow_kinds(app);
	name_notes(app);
	let now = app.ui.now;
	let phone_on = super::phone::on(app);
	if !phone_on {
		record::leave_tables(app);
	}
	let Tern { ui, stage, files, session, system, crumbs, .. } = app;
	let auto_save = matches!(session.settings.files.auto_save, AutoSave::AfterDelay(_));
	let line_height = if files.blocks.is_empty() {
		0.0
	} else {
		let settings = &session.settings;
		let scale = ui.scale;
		let row = crate::profile::row_height(&mut ui.fonts, settings, settings.font_size, scale);
		row / f32::from(settings.font_size)
	};
	let mut placed = Vec::new();
	let mut viewed = Vec::new();
	let mut want_hex = Vec::new();
	for shown in &files.blocks {
		let Some(block) = session.pane(shown.id).and_then(Pane::file) else {
			continue;
		};
		let Some(doc) = files.doc(shown.doc) else {
			continue;
		};
		let Some(view) = stage.file_mut(shown.id) else {
			continue;
		};
		if view.kind() != block.kind {
			view.set_kind(ui, block.kind, block.mode);
		} else if view.mode() != block.mode {
			view.set_mode(ui, doc.text.as_ref().map(|t| t.borrow()).as_deref(), block.mode);
		}
		view.set_table(ui, is_text_table(&block.file.path));
		let trail = if block.is_note() {
			Vec::new()
		} else {
			crumbs
				.trail(&block.file)
				.into_iter()
				.map(|s| s.label)
				.collect()
		};
		let mut status = status(doc, block, trail, now);
		status.auto_save = auto_save;
		view.set_touch(ui, phone_on);
		view.status(ui, &status, now);
		let settings = &session.settings;
		let prefs = stencil_editor::Prefs {
			font: settings.font_size,
			line_height,
			cell_width: settings.adjust_cell_width,
			wrap: wraps_block(settings, block),
			line_numbers: settings.files.line_numbers,
			cursor: settings.cursor.style(settings.cursor.editors),
			ime: settings.editor_ime,
		};
		view.set_prefs(ui, doc.text.as_ref().map(|t| t.borrow()).as_deref(), prefs);
		match (&doc.text, &doc.bytes, &doc.pages) {
			(Some(text), ..) => view.show(ui, Some(&text.borrow())),
			(None, Some(bytes), _) => view.show_bytes(ui, bytes),
			(None, None, Some(pages)) => view.show_pages(ui, pages),
			(None, None, None) => {},
		}
		// Once the text is in: back where the block stood (a reopen, a
		// restart, a note's Undo), on a caret target, or a new look waits
		// for the file's first change.
		if !shown.placed
			&& doc.load == Load::Ready
			&& let Some(text) = &doc.text
		{
			use crate::session::file::Start;
			let first = match block.start() {
				Start::Saved if block.view != crate::session::file::ViewState::default() => {
					let text = text.borrow();
					view.restore(ui, Some(&text), position_of(&text.text, &block.view));
					FirstChange::Off
				},
				Start::Saved | Start::Goto(..) => FirstChange::Off,
				Start::FirstChange => FirstChange::arm(),
			};
			placed.push((shown.id, first));
		}
		if doc.load == Load::Ready && doc.text.is_none() {
			match block.mode {
				Mode::External => {
					let local = if crate::session::hosts::on_this_machine(doc.file.host) {
						Some(doc.file.path.as_path())
					} else {
						doc.local.as_ref().map(|c| c.0.as_path())
					};
					view.show_external(ui, local, "Files on the host don't open in the browser");
				},
				Mode::Hex if doc.bytes.is_none() && doc.pages.is_none() && doc.fetch.is_none() => {
					want_hex.push(doc.id);
				},
				_ => {},
			}
		}
		if let (Some(text), Some((line, col))) = (&doc.text, block.goto)
			&& doc.load == Load::Ready
		{
			view.goto(ui, &text.borrow(), line, col);
		}
		if let (Some(text), Some(heading)) = (&doc.text, &block.heading)
			&& doc.load == Load::Ready
		{
			view.goto_anchor(ui, &text.borrow(), heading);
		}
		if let (Some(name), Some(model)) = (&block.viewpoint, view.model_mut()) {
			model.show_viewpoint(ui, name);
			viewed.push(shown.id);
		}
	}
	for (id, first) in placed {
		if let Some(shown) = files.block_mut(id) {
			shown.placed = true;
			shown.first = first;
		}
	}
	// Viewpoint targets went to their model views, which bind them once
	// their scene parsed.
	for id in viewed {
		if let Some(block) = session.pane_mut(id).and_then(Pane::file_mut) {
			block.viewpoint = None;
		}
	}
	// Pending caret targets were applied once their text arrived.
	for shown in &files.blocks {
		let ready = files
			.doc(shown.doc)
			.is_some_and(|d| d.text.is_some() && d.load == Load::Ready);
		if ready && let Some(block) = session.pane_mut(shown.id).and_then(Pane::file_mut) {
			block.goto = None;
			block.heading = None;
		}
	}
	// The window's proxy icon and edited dot follow the focused file block.
	let focused = session
		.focus_id()
		.and_then(|id| session.pane(id))
		.and_then(Pane::file);
	system.set_represented_path(focused.map(|b| b.file.path.as_path()).filter(|_| {
		focused.is_some_and(|b| crate::session::hosts::on_this_machine(b.file.host) && !b.is_note())
	}));
	system.set_edited(focused.is_some_and(|b| b.dirty));
	session.note_file_focus();
	for doc in want_hex {
		fetch_hex(app, doc);
	}
	// A mode switch or a newly shown file changed what the toolbar's facts
	// say (`Ln 12, Col 4` in Source, nothing in Rendered).
	super::stage::sync_heads(app);
	disk::sync(app);
}

/// Names every note block from its text's first heading or line, once
/// per change of the text ([`crate::session::file::note_title`]).
fn name_notes(app: &mut Tern) {
	let Tern { files, session, .. } = app;
	for doc in &mut files.docs {
		if !doc.file.is_note() || doc.load != Load::Ready {
			continue;
		}
		let Some(text) = &doc.text else {
			continue;
		};
		let text = text.borrow();
		if doc.titled == Some(text.version) {
			continue;
		}
		doc.titled = Some(text.version);
		let title = crate::session::file::note_title(text.text.lines_at(0).map(|(_, line)| line));
		for shown in files.blocks.iter().filter(|s| s.doc == doc.id) {
			session.set_note_title(shown.id, title.clone());
		}
	}
}

/// Opens a new note beside the focused block (⌥⌘N, the palette, File ›
/// New Note): an empty Markdown block, rendered, its caret ready.
pub fn new_note(app: &mut Tern) {
	if app.session.new_note().is_some() {
		app.render();
	}
}

/// Opens a new note as [`new_note`] does, holding `text` once it loads
/// (the launch's What's new); its block id. Like any note's text, the hub
/// keeps it and closing the note deletes it.
///
/// # Errors
///
/// Hands `text` back when the current host is not attached (nothing
/// opened).
pub fn seeded_note(app: &mut Tern, text: String) -> Result<u64, String> {
	let Some(id) = app.session.new_note() else {
		return Err(text);
	};
	if let Some(file) = app
		.session
		.pane(id)
		.and_then(Pane::file)
		.map(|b| b.file.clone())
	{
		app.files.seeds.push((file, text));
	}
	// The caret starts on the text's first line whether the view was made
	// before the seed went in (which would carry the caret past it) or after.
	if let Some(block) = app.session.pane_mut(id).and_then(Pane::file_mut) {
		block.goto = Some((0, 0));
	}
	app.render();
	Ok(id)
}

/// Advances the visible file blocks' views (caret blink, highlighting,
/// decoded frames, background work); returns whether frames are needed.
pub fn tick(app: &mut Tern, visible: &[u64], window: bool) -> bool {
	let _span = tracing::trace_span!("file_tick", count = visible.len()).entered();
	let now = app.ui.now;
	let mut frames = false;
	each_view(app, visible, |ui, view, doc| {
		frames |= view.tick(ui, doc, now, window);
	});
	if first_changes(app, visible) {
		// The widget bar names the caret's new line.
		app.render();
		frames = true;
	}
	frames |= super::quicklook::tick(app, window);
	frames |= super::lightbox::tick(app);
	stencil_code::work::drive(&mut app.ui);
	frames
}

/// Moves the visible views waiting for their file's first change there
/// once its diff landed ([`FirstChange`]); whether any moved.
fn first_changes(app: &mut Tern, visible: &[u64]) -> bool {
	let Tern { ui, stage, files, .. } = app;
	let Files { blocks, block_index, docs, doc_index, .. } = files;
	let mut moved = false;
	for &id in visible {
		let Some(&idx) = block_index.get(&id) else {
			continue;
		};
		let shown = &mut blocks[idx];
		if shown.first == FirstChange::Off {
			continue;
		}
		let Some(doc) = doc_index
			.get(&shown.doc)
			.and_then(|&i| docs.get(i))
			.filter(|d| d.load == Load::Ready)
		else {
			continue;
		};
		let (Some(text), Some(view)) = (&doc.text, stage.file_mut(shown.id)) else {
			continue;
		};
		moved |= shown.first.advance(ui, view, &text.borrow(), doc.git_known);
	}
	moved
}

/// Fits the visible file blocks' views and the peek's to the frame's
/// layout ([`stencil_window::Doc::fit`]): a rendered Markdown caret and
/// selection move with text a resize reflowed in this frame.
pub fn fit(app: &mut Tern, visible: &[u64]) {
	let _span = tracing::trace_span!("file_fit", count = visible.len()).entered();
	each_view(app, visible, |ui, view, doc| view.fit(ui, doc.as_deref()));
	super::quicklook::fit(app);
}

/// Runs `f` on the view of each file block in `visible`, with its document
/// (`None` until its text loaded).
fn each_view(
	app: &mut Tern,
	visible: &[u64],
	mut f: impl FnMut(&mut Ui<Tern>, &mut FileView, Option<&mut Document>),
) {
	let Tern { ui, stage, files, .. } = app;
	for &id in visible {
		let Some(shown) = files.block(id) else {
			continue;
		};
		let Some(view) = stage.file_mut(shown.id) else {
			continue;
		};
		let text = files.doc(shown.doc).and_then(|d| d.text.as_ref());
		let mut doc = text.map(|t| t.borrow_mut());
		f(ui, view, doc.as_deref_mut());
	}
}

/// Records where the file views stand [`RECORD_MS`] from now (once, however
/// often it is asked meanwhile).
pub fn record_soon(app: &mut Tern) {
	if std::mem::replace(&mut app.files.recording, true) {
		return;
	}
	app.ui.after(RECORD_MS, |app: &mut Tern| {
		app.files.recording = false;
		if record(app, None) {
			app.session.publish();
		}
	});
}

/// Records where the views of the file blocks (`only`: that block) stand
/// into the session ([`crate::session::FileBlock::view`]); whether any
/// changed. A view is recorded only once it was put back where its block
/// stood, so a view still loading never overwrites the saved place.
fn record(app: &mut Tern, only: Option<u64>) -> bool {
	let Tern { ui, stage, files, session, .. } = app;
	let mut changed = false;
	for shown in files
		.blocks
		.iter()
		.filter(|s| s.placed && only.is_none_or(|id| id == s.id))
	{
		let Some(text) = files
			.doc(shown.doc)
			.filter(|d| d.load == Load::Ready)
			.and_then(|d| d.text.as_ref())
		else {
			continue;
		};
		let Some(view) = stage.file_mut(shown.id) else {
			continue;
		};
		let text = text.borrow();
		let Some(position) = view.position(ui, &text) else {
			continue;
		};
		let Some(block) = session.pane(shown.id).and_then(Pane::file) else {
			continue;
		};
		let state = view_state(&text.text, position, block.view.zoom);
		if state != block.view {
			session.set_file_view(shown.id, state);
			changed = true;
		}
	}
	changed
}

/// Block view state `view` as a text position in `text`.
fn position_of(text: &Rope, view: &crate::session::file::ViewState) -> stencil_editor::Position {
	use stencil_editor::file::offset_at;
	let head = offset_at(text, view.line, view.col);
	let anchor = view
		.sel
		.map_or(head, |(line, col)| offset_at(text, line, col));
	stencil_editor::Position {
		selection: stencil_textbuf::Selection::new(anchor, head),
		top:       offset_at(text, view.top, view.top_col),
		y:         view.dy,
	}
}

/// Text position `position` in `text` as block view state (`zoom` kept).
fn view_state(
	text: &Rope,
	position: stencil_editor::Position,
	zoom: Option<f32>,
) -> crate::session::file::ViewState {
	use stencil_editor::file::line_col;
	let sel = position.selection;
	let (line, col) = line_col(text, sel.head);
	let (top, top_col) = line_col(text, position.top);
	crate::session::file::ViewState {
		line,
		col,
		sel: (sel.anchor != sel.head).then(|| line_col(text, sel.anchor)),
		top,
		top_col,
		dy: position.y,
		zoom,
	}
}

/// Drains the file service's events into the documents and hands landed
/// web images to their views; re-renders what changed.
pub fn poll(app: &mut Tern) {
	let _span = tracing::trace_span!("file_poll").entered();
	web::land(app);
	let now = app.ui.now;
	let events: Vec<FileEvent> = app.files.client.poll().collect();
	if events.is_empty() {
		return;
	}
	let mut render = false;
	for event in events {
		if app.files.hold && held_back(&app.files, &event) {
			app.files.held.push(event);
			continue;
		}
		render |= apply(app, event, now);
	}
	// Loads that ended let the handles' waiting text and saves go.
	render |= flush_handles(app);
	// Saves that ended let a tab or session waiting on them close.
	render |= poll_close(app);
	if render {
		app.render();
	}
}

/// Holds every load after its document's first chunk (`file hold`), or
/// lets what was held land (`file release`): a load shot mid-way shows the
/// same progress in every run, however fast the disk reads.
pub fn hold_loads(app: &mut Tern, hold: bool) {
	app.files.hold = hold;
	if hold {
		return;
	}
	let now = app.ui.now;
	let mut render = false;
	for event in std::mem::take(&mut app.files.held) {
		render |= apply(app, event, now);
	}
	render |= flush_handles(app);
	if render {
		app.render();
	}
}

/// Whether `event` waits while loads are held: what reaches a document
/// after its first chunk, and anything behind an event held already.
fn held_back(files: &Files, event: &FileEvent) -> bool {
	let Some(doc) = held_doc(event) else {
		return false;
	};
	files.held.iter().any(|e| held_doc(e) == Some(doc))
		|| files
			.doc(doc)
			.is_some_and(|d| matches!(d.load, Load::Loading { done, .. } if done > 0))
}

/// The document a load's event is for (its metadata, a chunk, its end).
const fn held_doc(event: &FileEvent) -> Option<u64> {
	match event {
		FileEvent::Meta { doc, .. } | FileEvent::Chunk { doc, .. } | FileEvent::Loaded { doc } => {
			Some(*doc)
		},
		_ => None,
	}
}

/// Applies one file service event; whether the blocks need a render.
fn apply(app: &mut Tern, event: FileEvent, now: f64) -> bool {
	let waker = app.files.waker.clone();
	match event {
		FileEvent::Meta { doc, meta, size, first, .. } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			// The disk holds the text now: no conflict is left to resolve.
			let clean = meta.clean && !first;
			if clean && d.bar == Bar::Conflict {
				d.bar = Bar::None;
			}
			d.size = size;
			d.new_file = meta.disk.is_none() && first;
			d.disk = meta.disk;
			d.mtime = meta.disk.map(|disk| disk.mtime);
			let tier = stencil_code::limits::Tier::of(size);
			d.read_only = if tier.editable() {
				meta
					.read_only
					.then(|| String::from("You don't have permission to change this file"))
			} else {
				tier.reason().map(str::to_owned)
			};
			d.restored = meta.restored;
			let kind = if matches!(d.kind, Kind::Markdown | Kind::Vector | Kind::Model) {
				d.kind
			} else {
				Kind::Code
			};
			d.kind = kind;
			if first || d.text.is_none() {
				let mut file_meta = FileMeta::new(meta.path.clone(), kind, size, meta.text, meta.lossy);
				file_meta.read_only.clone_from(&d.read_only);
				d.text = Some(Rc::new(RefCell::new(Document::new(Rope::new(), file_meta, &waker))));
				d.load = Load::Loading { done: 0, total: size };
			} else if let Some(text) = &d.text {
				let mut text = text.borrow_mut();
				text.meta.stored = meta.text;
				text.meta.lossy = meta.lossy;
				text.meta.read_only.clone_from(&d.read_only);
				text.meta.size = size;
			}
			if clean {
				let dirty = app.files.client.dirty(doc);
				mark_dirty(app, doc, dirty);
			}
			true
		},
		FileEvent::Chunk { doc, offset, text, done, total } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			if let Some(buffer) = &d.text {
				let mut buffer = buffer.borrow_mut();
				if offset == 0 && !buffer.text.is_empty() {
					buffer.reset(text);
				} else {
					buffer.append(text);
				}
			}
			d.load = Load::Loading { done, total };
			true
		},
		FileEvent::Loaded { doc } => {
			let Files { docs, doc_index, seeds, client: files, .. } = &mut app.files;
			let Some(d) = doc_index.get(&doc).copied().and_then(|i| docs.get_mut(i)) else {
				return false;
			};
			d.load = Load::Ready;
			let mine = d.mine.take();
			tracing::debug!(id = doc, path = %d.file.path.display(), "file loaded");
			let seed = seeds
				.iter()
				.position(|(file, _)| *file == d.file)
				.map(|at| seeds.swap_remove(at).1);
			if let Some(text) = &d.text {
				let mut text = text.borrow_mut();
				// The seed is not the user's edit: undo never takes it out.
				if let Some(seed) = seed.filter(|_| text.text.is_empty()) {
					let changes = ChangeSet::insert(0, 0, seed);
					text.apply_remote(&changes);
					files.edit(doc, &changes);
				}
				let detected = stencil_textbuf::encoding::Indent::detect(&text.text);
				if let Some(indent) = detected {
					text.meta.indent = indent;
				}
				// A text model is told by its content: a PLY header makes
				// any file one, a `.ply` without it is text.
				if matches!(d.kind, Kind::Code | Kind::Model) {
					let len = text.text.len();
					let head = text
						.text
						.text(0..text.text.floor_char(len.min(stencil_editor::SNIFF_LEN)));
					let kind = stencil_editor::sniff(&d.file.path, head.as_bytes());
					if matches!(kind, Kind::Code | Kind::Model) && kind != d.kind {
						d.kind = kind;
						text.meta.kind = kind;
					}
				}
			}
			if let Some(mine) = mine {
				reopened(app, doc, mine, now);
			}
			true
		},
		FileEvent::Reopened { doc, meta, version, size, dirty } => {
			// The hub lost the buffer (a restart without its journal, a clean
			// one let go while the link was down): the fresh text follows as
			// chunks over this window's, kept until it has loaded.
			if let Some(d) = app.files.doc_mut(doc) {
				if d.mine.is_none()
					&& let Some(text) = &d.text
				{
					d.mine = Some(Mine {
						text: text.borrow().text.snapshot(),
						dirty,
						disk: d.disk,
						conflict: d.bar == Bar::Conflict,
					});
				}
				d.disk_seq += 1;
			}
			apply(app, FileEvent::Meta { doc, meta, version, size, first: false }, now)
		},
		FileEvent::Bytes { ticket, offset, bytes, size, last } => {
			if let Some(at) = app.files.fetches.iter().position(|f| f.ticket == ticket) {
				let fetch = &mut app.files.fetches[at];
				fetch.size = size;
				// A profile parses each piece as it comes.
				if let Fetching::Profile(block) = fetch.what {
					if last {
						app.files.fetches.remove(at);
					}
					return super::profiler::piece(app, block, ticket, &bytes, size, last);
				}
				// A download writes each piece as it comes.
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
				if let Fetching::Download(job) = fetch.what {
					if last {
						app.files.fetches.remove(at);
					}
					return super::transfer::piece(app, job, ticket, &bytes, size, last);
				}
				if let Fetching::Copy(doc, file, _) = &mut fetch.what {
					let doc = *doc;
					if let Err(error) = std::io::Write::write_all(file, &bytes) {
						tracing::warn!(id = doc, error = %error, "cannot write fetched file");
						app.files.fetches.remove(at);
						let error = wire::Error::Io(error.to_string());
						if super::surface_media::owns(doc) {
							super::surface_media::unread(app, doc, &error);
						} else if let Some(d) = app.files.doc_mut(doc) {
							d.load = Load::Failed(failure(&error));
						}
						return true;
					}
					if !last {
						if let Some(d) = app.files.doc_mut(doc) {
							d.load = Load::Loading { done: offset + bytes.len() as u64, total: size };
						}
						return true;
					}
				} else {
					fetch.bytes.extend_from_slice(&bytes);
				}
				if last {
					let fetch = app.files.fetches.remove(at);
					// A block reads its bytes when it next renders.
					let block = matches!(fetch.what, Fetching::Block(..));
					fetched(app, fetch);
					return block;
				}
				return false;
			}
			let Some(d) = app
				.files
				.docs
				.iter_mut()
				.find(|d| d.fetch.as_ref().is_some_and(|f| f.0 == ticket))
			else {
				return false;
			};
			let Some((_, buffer)) = d.fetch.as_mut() else {
				return false;
			};
			if buffer.capacity() == 0 {
				buffer.reserve_exact(usize::try_from(size).unwrap_or(0));
			}
			let at = usize::try_from(offset).unwrap_or(usize::MAX);
			if buffer.len() == at {
				buffer.extend_from_slice(&bytes);
			}
			d.size = size;
			if last {
				let (_, buffer) = d.fetch.take().unwrap_or_default();
				let head = &buffer[..buffer.len().min(stencil_editor::SNIFF_LEN)];
				// The hub found it binary: content that sniffs as text
				// (NULs past the window) still shows as hex.
				let kind = stencil_editor::sniff(&d.file.path, head);
				d.kind = if kind.is_text() { Kind::Hex } else { kind };
				d.bytes = Some(Arc::from(buffer));
				d.load = Load::Ready;
			} else {
				d.load = Load::Loading { done: offset + bytes.len() as u64, total: size };
			}
			true
		},
		FileEvent::Watched { doc, stat } => {
			watched(app, doc, stat);
			false
		},
		FileEvent::Found { ticket, root, files, done, capped } => {
			super::palette::found(app, ticket, &root, files, done, capped);
			false
		},
		FileEvent::Stat { ticket, stat, .. } => {
			if let Some(at) = app.files.stats.iter().position(|(t, _)| *t == ticket) {
				let (_, reply) = app.files.stats.swap_remove(at);
				reply(app, stat);
				return true;
			}
			super::termlinks::answer(app, ticket, stat.ok().map(|s| s.kind))
		},
		FileEvent::Edited { doc, changes, origin, ack } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			if !ack && let Some(text) = &d.text {
				let mut text = text.borrow_mut();
				// The text here and the one the replica's changes track parted:
				// read it again rather than apply a change made against another.
				if changes.base_len() != text.text.len() {
					drop(text);
					app.files.client.resync(doc);
					return false;
				}
				text.apply_remote(&changes);
			}
			if origin == Origin::Disk {
				d.updated = Some(now);
				d.disk_seq += 1;
			}
			let dirty = app.files.client.dirty(doc);
			mark_dirty(app, doc, dirty);
			!ack
		},
		FileEvent::Saved { doc, disk, clean } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			// Whose save it is: a clean one wrote what every save asked so
			// far would have.
			let savers: Vec<Option<(DocHandle, bool)>> = if clean {
				d.savers.drain(..).collect()
			} else {
				d.savers.pop_front().into_iter().collect()
			};
			let handles: Vec<(DocHandle, bool)> = savers.into_iter().flatten().collect();
			if handles.is_empty() {
				d.disk_seq += 1;
			}
			d.saving = None;
			d.save_failed = None;
			if clean {
				d.saved = Some(app.ui.now);
				d.saved_undo = d.text.as_ref().map_or(0, |t| t.borrow().history.undo_len());
			}
			tracing::debug!(id = doc, path = %d.file.path.display(), clean, "file saved");
			d.disk = Some(disk);
			d.mtime = Some(disk.mtime);
			d.new_file = false;
			d.bar = Bar::None;
			d.restored = false;
			d.auto = false;
			// Typed while it saved: that text is still this window's to write.
			d.edited &= !clean;
			let later = d.edited && d.auto_at.is_none();
			let leaving = std::mem::take(&mut d.leaving);
			mark_dirty(app, doc, !clean);
			for (id, leave) in leaving {
				match leave {
					Leave::Close => app.session.close_pane(id),
					Leave::Table => swap_to_table(app, id),
					Leave::Stage => disk::staged(app, id),
				}
			}
			if later && let AutoSave::AfterDelay(ms) = app.session.settings.files.auto_save {
				auto_save_later(app, doc, ms);
			}
			if clean {
				phone::saved(app);
			}
			for (handle, created) in handles {
				if let Some(b) = app.files.handle_mut(handle) {
					b.save = SaveState::Saved { created };
				}
			}
			true
		},
		FileEvent::SaveFailed { doc, failure } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			// A handle's save tells its handle only: no box, no bar.
			if let Some((handle, _)) = d.savers.pop_front().flatten() {
				let state = match failure {
					wire::SaveFailure::Changed(disk) => SaveState::Changed(disk),
					wire::SaveFailure::Error(error) => {
						tracing::warn!(
							id = doc, path = %d.file.path.display(), error = %error,
							"cannot save block document"
						);
						SaveState::Failed(error.to_string())
					},
				};
				if let Some(b) = app.files.handle_mut(handle) {
					b.save = state;
				}
				return true;
			}
			d.saving = None;
			d.leaving.clear();
			let auto = std::mem::take(&mut d.auto);
			let name = d.file.name().to_owned();
			match failure {
				// An auto-save never writes over a change it did not see, and
				// never asks: the conflict bar offers Compare / Keep mine.
				wire::SaveFailure::Changed(disk) if auto => {
					d.disk = Some(disk);
					d.mtime = Some(disk.mtime);
					d.bar = Bar::Conflict;
				},
				wire::SaveFailure::Changed(disk) => {
					let hash = disk.hash;
					let block = app.files.blocks.iter().find(|s| s.doc == doc).map(|s| s.id);
					if let Some(block) = block {
						let message = MessageBox {
							kind:     MessageKind::Warning,
							title:    Some(String::from("Save")),
							message:  format!("{name} changed on disk since you opened it. Overwrite?"),
							detail:   Some(String::from("Compare shows the disk version beside yours.")),
							buttons:  vec![
								String::from("Overwrite"),
								String::from("Compare"),
								String::from("Cancel"),
							],
							default:  0,
							cancel:   Some(2),
							checkbox: None,
						};
						ask_message(app, message, Ask::Overwrite(block, hash));
					}
				},
				wire::SaveFailure::Error(error) => {
					tracing::warn!(
						id = doc, path = %d.file.path.display(), error = %error, "cannot save file"
					);
					// The block shows the failure inline with the fix
					// (Retry, Save As…, or Create folders).
					d.save_failed = Some(SaveFailed {
						message:        error.to_string(),
						missing_parent: matches!(error, wire::Error::MissingParent),
					});
				},
			}
			cancel_close(app, doc);
			true
		},
		FileEvent::Changed { doc, kind: wire::DiskChange::Binary, .. } => {
			// The hub let go of the text: the blocks start over on the file
			// as a binary opens (an image decodes, the rest shows as hex).
			let Some(file) = app.files.doc_mut(doc).map(|d| d.file.clone()) else {
				return false;
			};
			tracing::debug!(id = doc, path = %file.path.display(), "file turned binary");
			app.session.reset_file(&file);
			app.files.reopen(doc);
			true
		},
		FileEvent::Changed { doc, disk, kind, clean } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			d.disk = disk;
			d.mtime = disk.map(|d| d.mtime);
			d.bar = match kind {
				wire::DiskChange::Deleted => Bar::Deleted { dirty: !clean },
				wire::DiskChange::Modified if !clean => Bar::Conflict,
				wire::DiskChange::Modified | wire::DiskChange::Reloaded | wire::DiskChange::Binary => {
					Bar::None
				},
			};
			if kind == wire::DiskChange::Reloaded {
				d.updated = Some(now);
			}
			true
		},
		FileEvent::Refused { doc, reason } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			d.read_only = Some(reason.clone());
			// The client dropped the saves it held: the handles' end here.
			let savers: Vec<(DocHandle, bool)> = d.savers.drain(..).flatten().collect();
			if let Some(text) = &d.text {
				text.borrow_mut().meta.read_only = Some(reason.clone());
			}
			for (handle, _) in savers {
				if let Some(b) = app.files.handle_mut(handle) {
					b.save = SaveState::Failed(reason.clone());
				}
			}
			true
		},
		FileEvent::Git { doc, bases, staged } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			let bases = bases.map(|b| stencil_code::git::Bases {
				index: b.index.map(|s| Rope::from(s.as_str())),
				head:  b.head.map(|s| Rope::from(s.as_str())),
				stage: b.stage,
			});
			d.git.clone_from(&bases);
			d.git_known = true;
			if staged.is_some() {
				d.staging = d.staging.saturating_sub(1);
			}
			let name = d.file.name().to_owned();
			let Tern { ui, stage, files, .. } = app;
			let text = files.doc(doc).and_then(|d| d.text.clone());
			for shown in files.blocks.iter().filter(|s| s.doc == doc) {
				if let Some(view) = stage.file_mut(shown.id) {
					view.set_git_bases(ui, text.as_ref().map(|t| t.borrow()).as_deref(), bases.clone());
				}
			}
			match staged {
				Some(Ok(())) => stencil_kit::toast(&mut app.ui, "Staged change", &name),
				Some(Err(why)) => {
					tracing::warn!(id = doc, error = %why, "cannot stage file change");
					stencil_kit::toast(&mut app.ui, "Couldn't stage the change", &why);
				},
				None => {},
			}
			true
		},
		FileEvent::Failed { ticket, error } => {
			if super::palette::search_failed(app, ticket, &error) {
				return false;
			}
			if let Some(at) = app.files.stats.iter().position(|(t, _)| *t == ticket) {
				let (_, reply) = app.files.stats.swap_remove(at);
				reply(app, Err(error));
				return true;
			}
			if super::termlinks::answer(app, ticket, None) {
				return true;
			}
			if let Some(at) = app.files.fetches.iter().position(|f| f.ticket == ticket) {
				tracing::warn!(id = ticket, error = %error, "cannot fetch file bytes");
				let fetch = app.files.fetches.remove(at);
				match fetch.what {
					Fetching::Asset(block, path) => {
						answer_asset(app, block, &path, Err(error.to_string()));
					},
					Fetching::Copy(doc, ..) if super::surface_media::owns(doc) => {
						super::surface_media::unread(app, doc, &error);
					},
					Fetching::Copy(doc, ..) => {
						if let Some(d) = app.files.doc_mut(doc) {
							d.load = Load::Failed(failure(&error));
						}
					},
					Fetching::Media(id) => super::surface_media::unread(app, id, &error),
					Fetching::Peek(n) => super::quicklook::failed(app, n, failure(&error)),
					Fetching::Disk(_) | Fetching::Note(_) => {},
					Fetching::Block(block, key) => {
						app.files.arrived.push((block, key, Err(error.to_string())));
					},
					Fetching::Profile(block) => super::profiler::unread(app, block, ticket, &error),
					#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
					Fetching::Download(job) => super::transfer::unread(app, job, ticket, &error),
				}
				return true;
			}
			let Some(at) = app.files.doc_index.get(&ticket).copied().or_else(|| {
				app.files
					.docs
					.iter()
					.position(|d| d.fetch.as_ref().is_some_and(|f| f.0 == ticket))
			}) else {
				return false;
			};
			let d = &mut app.files.docs[at];
			d.error = Some(error.clone());
			// A binary its blocks show (from disk, read whole, paged) follows
			// its file there as a text does ([`watched`]).
			let shown = match error {
				wire::Error::Binary(_) => true,
				wire::Error::TooLarge(_) => crate::session::hosts::on_this_machine(d.file.host),
				_ => false,
			};
			if shown && d.id == ticket {
				app.files.client.watch(d.id, &d.file);
			}
			match error {
				wire::Error::Binary(size) if d.kind == Kind::External => {
					// The platform's reader or player shows it from disk:
					// no bytes to hold here (hex fetches them on demand).
					// A remote file streams to a local copy first.
					d.size = size;
					let (id, file) = (d.id, d.file.clone());
					if crate::session::hosts::on_this_machine(file.host) || cfg!(target_arch = "wasm32")
					{
						// The card's Modified row (the hub sent only the size).
						d.mtime = local_mtime(&file.path);
						d.load = Load::Ready;
					} else {
						copy_external(app, id, &file);
					}
				},
				wire::Error::Binary(size) if crate::session::hosts::on_this_machine(d.file.host) => {
					// A binary on this machine pages from disk into the hex
					// view; only images, models and Word documents are read
					// whole (to decode).
					d.size = size;
					let (id, file) = (d.id, d.file.clone());
					match open_pages(&file) {
						Ok((pages, head)) => {
							let kind = stencil_editor::sniff(&file.path, &head);
							if matches!(kind, Kind::Image | Kind::Vector | Kind::Model | Kind::Document) {
								fetch_whole(app, &file, size);
							} else if let Some(d) = app.files.doc_mut(id) {
								d.kind = if kind.is_text() { Kind::Hex } else { kind };
								if d.kind == Kind::Unsupported {
									// The card's Modified row, as for External.
									d.mtime = local_mtime(&file.path);
								}
								d.pages = Some(pages);
								d.load = Load::Ready;
							}
						},
						Err(error) => {
							tracing::warn!(
								path = %file.path.display(), error = %error, "cannot open file pages"
							);
							d.load = Load::Failed(failure(&wire::Error::Io(error.to_string())));
						},
					}
				},
				wire::Error::TooLarge(size) if crate::session::hosts::on_this_machine(d.file.host) => {
					// Text past the text limit: hex, paged from disk.
					d.size = size;
					let file = d.file.clone();
					match open_pages(&file) {
						Ok((pages, _)) => {
							d.kind = Kind::Hex;
							d.pages = Some(pages);
							d.read_only = stencil_code::limits::Tier::of(size)
								.reason()
								.map(str::to_owned);
							d.load = Load::Ready;
						},
						Err(error) => {
							tracing::warn!(
								path = %file.path.display(), error = %error, "cannot open file pages"
							);
							d.load = Load::Failed(failure(&wire::Error::Io(error.to_string())));
						},
					}
				},
				wire::Error::Binary(size) => {
					// A remote binary: fetched whole as bytes.
					d.size = size;
					let file = d.file.clone();
					let ticket = app.files.client.bytes(&file, 0..size);
					if let Some(d) = app.files.doc_mut(ticket_owner(&app.files.docs, &file)) {
						d.fetch = Some((ticket, Vec::new()));
						d.load = Load::Loading { done: 0, total: size };
					}
				},
				error => {
					d.fetch = None;
					tracing::warn!(
						id = d.id, path = %d.file.path.display(), error = %error, "cannot load file"
					);
					d.load = Load::Failed(failure(&error));
				},
			}
			true
		},
	}
}

/// Opens local `file` for paging, with its first [`stencil_editor::SNIFF_LEN`]
/// bytes (to tell what it is).
fn open_pages(file: &FileRef) -> std::io::Result<(Arc<dyn stencil_editor::ByteSource>, Vec<u8>)> {
	let pages = stencil_editor::DiskBytes::open(&file.path)?;
	let mut head = vec![0; stencil_editor::SNIFF_LEN];
	let n = stencil_editor::ByteSource::read_at(&pages, 0, &mut head)?;
	head.truncate(n);
	Ok((Arc::new(pages), head))
}

/// Fetches `file`'s `size` bytes whole (an image to decode, a remote
/// binary).
fn fetch_whole(app: &mut Tern, file: &FileRef, size: u64) {
	let ticket = app.files.client.bytes(file, 0..size);
	if let Some(d) = app.files.doc_mut(ticket_owner(&app.files.docs, file)) {
		d.fetch = Some((ticket, Vec::new()));
		d.load = Load::Loading { done: 0, total: size };
	}
}

/// The id of the document showing `file`.
fn ticket_owner(docs: &[Doc], file: &FileRef) -> u64 {
	docs
		.iter()
		.find(|d| &d.file == file)
		.map_or_default(|d| d.id)
}

/// The hub's watch told what binary document `doc`'s file is now
/// ([`client::Files::watch`]): its first word is what the blocks show; a
/// change from there is read again once the file rests ([`SETTLE_MS`]),
/// in place, the way a clean text follows the disk.
fn watched(app: &mut Tern, doc: u64, stat: Result<wire::Stat, wire::Error>) {
	let Some(d) = app.files.doc_mut(doc) else {
		return;
	};
	if d.seen.as_ref() == Some(&stat) {
		return;
	}
	let first = d.seen.is_none();
	d.seen = Some(stat.clone());
	if let Ok(s) = &stat {
		d.mtime = Some(s.mtime);
	}
	if !first {
		app.ui
			.after(SETTLE_MS, move |app: &mut Tern| reread(app, doc, &stat));
	}
}

/// Binary document `doc`'s file rested at `stat` after a change: every
/// block showing it shows the file as it is now, keeping its mode and
/// place, with the "Updated from disk" chip; a file gone shows the deleted
/// bar until it is back. A later change has a timer of its own.
fn reread(app: &mut Tern, doc: u64, stat: &Result<wire::Stat, wire::Error>) {
	let now = app.ui.now;
	let Some(d) = app
		.files
		.doc_mut(doc)
		.filter(|d| d.seen.as_ref() == Some(stat))
	else {
		return;
	};
	let stat = match stat {
		Ok(stat) => stat,
		Err(wire::Error::NotFound) => {
			d.bar = Bar::Deleted { dirty: false };
			app.render();
			return;
		},
		Err(error) => {
			tracing::debug!(id = doc, path = %d.file.path.display(), error = %error,
				"cannot follow binary file");
			return;
		},
	};
	tracing::debug!(id = doc, path = %d.file.path.display(), "binary file changed on disk");
	d.bar = Bar::None;
	d.size = stat.size;
	d.updated = Some(now);
	let file = d.file.clone();
	let local = crate::session::hosts::on_this_machine(file.host);
	if d.pages.is_some() {
		match open_pages(&file) {
			Ok((pages, _)) => d.pages = Some(pages),
			Err(error) => {
				tracing::warn!(path = %file.path.display(), error = %error, "cannot open file pages");
			},
		}
	}
	let (bytes, copy, external) = (d.bytes.is_some(), d.local.is_some(), d.kind == Kind::External);
	if bytes {
		fetch_whole(app, &file, stat.size);
	}
	if copy {
		// A fresh copy at a new address: the reader loads it there.
		copy_external(app, doc, &file);
	} else if external && local {
		// The reader shows the file itself: it loads it again.
		let Tern { ui, stage, files, .. } = app;
		for shown in files.blocks.iter().filter(|s| s.doc == doc) {
			if let Some(page) = stage.file_mut(shown.id).and_then(FileView::external_mut) {
				page.reload(ui);
			}
		}
	}
	app.render();
}

/// What the error card says for a hub error.
pub(super) fn failure(error: &wire::Error) -> Failure {
	let kind = match error {
		wire::Error::NotFound => FailureKind::NotFound,
		wire::Error::Denied => FailureKind::Denied,
		wire::Error::Directory => FailureKind::IsDirectory,
		wire::Error::TooLarge(size) => FailureKind::TooLarge(*size),
		wire::Error::NotFile
		| wire::Error::Binary(_)
		| wire::Error::MissingParent
		| wire::Error::Io(_) => FailureKind::Other,
	};
	Failure { kind, detail: error.to_string() }
}

/// Settles document `doc` once the text its hub reopened has loaded over
/// `mine` ([`FileEvent::Reopened`]). The same text changed nothing, and
/// text without unsaved changes follows the disk; unsaved text goes back on
/// top, under the conflict bar when the disk changed under it (the deleted
/// bar when the file went).
fn reopened(app: &mut Tern, doc: u64, mine: Mine, now: f64) {
	let Some(d) = app.files.doc_mut(doc) else {
		return;
	};
	let Some(text) = d.text.clone() else {
		return;
	};
	let gone = d.disk.is_none() && mine.disk.is_some();
	if gone {
		d.bar = Bar::Deleted { dirty: mine.dirty };
	}
	let changes = {
		let mut text = text.borrow_mut();
		if text.text == mine.text {
			return;
		}
		if !mine.dirty {
			if !gone {
				d.updated = Some(now);
			}
			return;
		}
		let changes = crate::files::diff::line_changes(&text.text, &mine.text);
		text.apply_remote(&changes);
		changes
	};
	let moved = d.disk.map(|disk| disk.hash) != mine.disk.map(|disk| disk.hash);
	if !gone && (mine.conflict || moved) {
		d.bar = Bar::Conflict;
	}
	remote_edit(app, doc, &changes);
}

/// Marks every block showing document `doc` dirty or clean.
fn mark_dirty(app: &mut Tern, doc: u64, dirty: bool) {
	let blocks: Vec<u64> = app
		.files
		.blocks
		.iter()
		.filter(|s| s.doc == doc)
		.map(|s| s.id)
		.collect();
	for id in blocks {
		app.session.set_file_dirty(id, dirty);
	}
}

/// What block `block`'s view shows about document `doc`, its location's
/// folders named `crumbs` ([`super::crumbs::Crumbs::trail`]).
fn status(doc: &Doc, block: &crate::session::FileBlock, crumbs: Vec<String>, now: f64) -> Status {
	let tier = doc.text.as_ref().map(|t| t.borrow().meta.tier());
	let fallback = doc.text.as_ref().and_then(|t| {
		let t = t.borrow();
		t.meta
			.lossy
			.then(|| encoding_name(t.meta.stored.encoding).to_owned())
	});
	let note = block.is_note();
	Status {
		path: if note {
			block.name().to_owned()
		} else {
			block.file.path.to_string_lossy().into_owned()
		},
		crumbs,
		note,
		load: doc.load.clone(),
		bar: doc.bar,
		new_file: doc.new_file,
		read_only: doc.read_only.clone().or_else(|| {
			tier.and_then(|t| (!t.editable()).then(|| t.reason().unwrap_or_default().to_owned()))
		}),
		restored: doc.restored,
		updated: doc.updated.is_some_and(|at| now - at < UPDATED_MS),
		fallback,
		large: tier.and_then(|t| t.reason()).map(str::to_owned),
		back: !block.back.is_empty(),
		forward: !block.forward.is_empty(),
		size: Some(doc.size),
		modified: doc.mtime.map(modified),
		preview: block.preview,
		dirty: block.dirty,
		saving: doc.saving.is_some_and(|at| now - at >= SAVING_MS),
		save_failed: doc.save_failed.clone(),
		auto_save: false,
	}
}

/// An encoding as the reopen menu names it (`Western (Windows 1252)`),
/// else its WHATWG name.
fn encoding_name(encoding: &'static stencil_textbuf::encoding::Encoding) -> &'static str {
	let name = encoding.name();
	stencil_editor::file::ENCODINGS
		.iter()
		.find(|(label, _)| label.eq_ignore_ascii_case(name))
		.map_or(name, |&(_, human)| human)
}

/// Streams remote document `id`'s file (`file`) into a local copy for the
/// platform's reader or player.
fn copy_external(app: &mut Tern, id: u64, file: &FileRef) {
	let failed = stream_copy(app, id, file)
		.err()
		.map(|error| Load::Failed(failure(&wire::Error::Io(error.to_string()))));
	if let Some(d) = app.files.doc_mut(id) {
		d.load = failed.unwrap_or(Load::Loading { done: 0, total: d.size });
	}
}

/// Streams `file` into a local copy owned by `key` (a document, or a
/// surface media viewer: [`super::surface_media::copied`] gets it), for the
/// platform's reader or player.
///
/// # Errors
/// The copy's file cannot be created.
pub(crate) fn stream_copy(app: &mut Tern, key: u64, file: &FileRef) -> std::io::Result<()> {
	let (out, copy) = LocalCopy::create(key, file)?;
	let ticket = app.files.client.bytes(file, 0..u64::MAX);
	app.files.fetches.push(Fetch {
		ticket,
		what: Fetching::Copy(key, out, copy),
		bytes: Vec::new(),
		size: 0,
	});
	Ok(())
}

/// Streams `file` for download `job` ([`super::transfer::piece`] writes
/// each piece where it goes, [`super::transfer::unread`] hears why not);
/// the hub's ticket.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub(crate) fn fetch_download(app: &mut Tern, job: u64, file: &FileRef) -> u64 {
	let ticket = app.files.client.bytes(file, 0..u64::MAX);
	app.files.fetches.push(Fetch {
		ticket,
		what: Fetching::Download(job),
		bytes: Vec::new(),
		size: 0,
	});
	ticket
}

/// Reads `file` whole for surface media viewer `id`
/// ([`super::surface_media::fetched`] gets the bytes, `unread` why not).
pub(crate) fn fetch_media(app: &mut Tern, id: u64, file: &FileRef) {
	let ticket = app.files.client.bytes(file, 0..u64::MAX);
	app.files
		.fetches
		.push(Fetch { ticket, what: Fetching::Media(id), bytes: Vec::new(), size: 0 });
}

/// Reads `file` whole as asset `path` of media viewer `id` (a model's
/// sibling file): the answer goes to the viewer ([`EditorHost::media`]).
pub(crate) fn fetch_asset(app: &mut Tern, id: u64, file: &FileRef, path: &str) {
	let ticket = app.files.client.bytes(file, 0..u64::MAX);
	app.files.fetches.push(Fetch {
		ticket,
		what: Fetching::Asset(id, path.to_owned()),
		bytes: Vec::new(),
		size: 0,
	});
}

/// Where image `name` (as a Markdown file `base` names it, decoded) is:
/// under the file's folder, or, `/`-rooted, under the root of the
/// repository holding the file, as GitHub reads a README's (the
/// filesystem's outside one, or for a file on another host).
fn asset_path(base: &FileRef, name: &str) -> PathBuf {
	let dir = base.dir();
	if let Some(rest) = name.strip_prefix('/')
		&& crate::session::hosts::on_this_machine(base.host)
		&& let Some(root) = dir.ancestors().find(|d| d.join(".git").exists())
	{
		return root.join(rest);
	}
	dir.join(name)
}

/// Drops owner `key`'s reads under way (a surface media viewer's file, its
/// local copy, its model's sibling files): it reloads or went. Their
/// answers are ignored; a copy's file is removed.
pub(crate) fn cancel_fetches(app: &mut Tern, key: u64) {
	app.files.fetches.retain(|f| {
		!matches!(
			f.what,
			Fetching::Media(id) | Fetching::Copy(id, ..) | Fetching::Asset(id, _) if id == key
		)
	});
}

/// Fetches External document `id`'s bytes for the hex view (they are not
/// held while the platform's reader shows the file).
fn fetch_hex(app: &mut Tern, id: u64) {
	let Some(file) = app
		.files
		.doc_mut(id)
		.filter(|d| d.fetch.is_none())
		.map(|d| d.file.clone())
	else {
		return;
	};
	if crate::session::hosts::on_this_machine(file.host) {
		// On this machine: paged from disk, never read whole.
		let opened = open_pages(&file);
		if let Some(d) = app.files.doc_mut(id) {
			match opened {
				Ok((pages, _)) => d.pages = Some(pages),
				Err(error) => d.load = Load::Failed(failure(&wire::Error::Io(error.to_string()))),
			}
		}
		return;
	}
	let ticket = app.files.client.bytes(&file, 0..u64::MAX);
	if let Some(d) = app.files.doc_mut(id) {
		d.fetch = Some((ticket, Vec::new()));
		d.load = Load::Loading { done: 0, total: d.size };
	}
}

/// A byte fetch finished: hands an asset to its view, opens Compare,
/// shows a remote External file's local copy, or keeps a block's bytes
/// for [`fetched_bytes`].
fn fetched(app: &mut Tern, fetch: Fetch) {
	match fetch.what {
		Fetching::Peek(n) => super::quicklook::fetched(app, n, fetch.bytes, fetch.size),
		Fetching::Asset(block, path) => answer_asset(app, block, &path, Ok(Arc::from(fetch.bytes))),
		Fetching::Copy(doc, out, copy) => {
			// Closed before the copy shows, so it reads complete.
			#[cfg_attr(
				target_arch = "wasm32",
				expect(clippy::drop_non_drop, reason = "the web's `File` holds nothing to close")
			)]
			drop(out);
			if super::surface_media::owns(doc) {
				super::surface_media::copied(app, doc, copy);
			} else if let Some(d) = app.files.doc_mut(doc) {
				d.local = Some(copy);
				d.load = Load::Ready;
			}
		},
		Fetching::Media(id) => super::surface_media::fetched(app, id, Arc::from(fetch.bytes)),
		Fetching::Disk(block) => {
			let Tern { ui, stage, files, .. } = app;
			let Some(text) = files.doc_of_block(block).and_then(|d| d.text.clone()) else {
				return;
			};
			let Some(view) = stage.file_mut(block) else {
				return;
			};
			let text = text.borrow();
			let disk = stencil_textbuf::encoding::decode_as(&fetch.bytes, text.meta.stored.encoding);
			view.compare(ui, &text, &disk.rope);
		},
		Fetching::Note(block) => disk::fetched(app, block, &fetch.bytes),
		Fetching::Block(block, key) => {
			app.files
				.arrived
				.push((block, key, Ok(Arc::from(fetch.bytes))));
		},
		// Parsed as its pieces came (`profiler::piece`).
		Fetching::Profile(_) => {},
		// Written as its pieces came (`transfer::piece`).
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		Fetching::Download(_) => {},
	}
}

/// Hands asset `path` of block `block` (a file block, or the peek's view)
/// to its view; any other media viewer's id ([`EditorHost::media`]: a git
/// compare side, a surface's media node) to that viewer.
fn answer_asset(app: &mut Tern, block: u64, path: &str, bytes: Result<Arc<[u8]>, String>) {
	if let Some(EditorMut { ui, view, .. }) = EditorHost::editor(app, block) {
		view.asset(ui, path, bytes);
	} else if let Some(stencil_editor::MediaMut { ui, view }) = EditorHost::media(app, block) {
		view.asset(ui, path, bytes);
	}
}

/// When the file at `path` on this machine last changed (ns since the
/// epoch), for a card the hub sent only the size for.
fn local_mtime(path: &Path) -> Option<i64> {
	std::fs::metadata(path)
		.and_then(|m| m.modified())
		.ok()
		.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
		.and_then(|t| i64::try_from(t.as_nanos()).ok())
}

/// A modification time as people read it.
fn modified(ns: i64) -> String {
	let secs = ns.div_euclid(1_000_000_000);
	jiff_like(secs)
}

/// `secs` since the epoch as `2026-09-29 08:41` in UTC (headless-stable).
fn jiff_like(secs: i64) -> String {
	let days = secs.div_euclid(86_400);
	let rem = secs.rem_euclid(86_400);
	let (h, m) = (rem / 3600, (rem % 3600) / 60);
	// Civil from days (Howard Hinnant's algorithm).
	let z = days + 719_468;
	let era = z.div_euclid(146_097);
	let doe = z - era * 146_097;
	let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
	let y = yoe + era * 400;
	let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
	let mp = (5 * doy + 2) / 153;
	let d = doy - (153 * mp + 2) / 5 + 1;
	let mo = if mp < 10 { mp + 3 } else { mp - 9 };
	let y = if mo <= 2 { y + 1 } else { y };
	format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}")
}

/// Links every attached host's hub through its daemon connection, again
/// when another connection replaced the one linked (Restart session
/// daemon, a reattach: the old one is gone), and this machine's in-process
/// hub once it settled without a daemon ([`Session::files_in_process`]; that
/// link is never moved to another hub, so linking it before a daemon
/// attaches would hide the daemon's notes and buffers for the window's
/// lifetime).
///
/// [`Session::files_in_process`]: crate::session::Session::files_in_process
fn link_hosts(app: &mut Tern) {
	let Tern { session, files, .. } = app;
	let links = session.file_links();
	for (host, client) in &links {
		let linked = files.linked.iter().find(|(h, _)| h == host);
		// The same connection, or this machine's in-process hub, stays.
		if linked.is_some_and(|(_, c)| c.as_ref().is_none_or(|c| c.same(client))) {
			continue;
		}
		files.client.connect(*host, client);
		files.linked.retain(|(h, _)| h != host);
		files.linked.push((*host, Some(client.clone())));
	}
	#[cfg(not(target_arch = "wasm32"))]
	if !files.is_linked(crate::session::hosts::LOCAL) && !files.local && session.files_in_process() {
		files.local = true;
		if let Some(hub) = local_hub(session.is_ephemeral()) {
			files.client.in_process(crate::session::hosts::LOCAL, &hub);
			files.linked.push((crate::session::hosts::LOCAL, None));
		}
	}
	// Hosts that went away drop their link (their blocks go too).
	let alive: Vec<HostId> = links.iter().map(|(h, _)| *h).collect();
	files.linked.retain(|(h, _)| {
		let keep = alive.contains(h) || (*h == crate::session::hosts::LOCAL && files.local);
		if !keep {
			files.client.disconnect(*h);
		}
		keep
	});
}

/// This process's hub for this machine's files when no daemon serves them
/// (one per process, shared by its windows, journaling into the window
/// state directory for hot exit). Ephemeral sessions (headless shots,
/// tests) get a hub of their own that journals nothing.
#[cfg(not(target_arch = "wasm32"))]
fn local_hub(ephemeral: bool) -> Option<Arc<crate::files::hub::Hub>> {
	use std::sync::Weak;

	use parking_lot::Mutex;

	use crate::files::hub::Hub;
	static SHARED: Mutex<Weak<Hub>> = Mutex::new(Weak::new());
	if ephemeral {
		return Hub::start(None)
			.inspect_err(|error| tracing::warn!(error = %error, "cannot start ephemeral file hub"))
			.ok()
			.map(Arc::new);
	}
	let mut shared = SHARED.lock();
	if let Some(hub) = shared.upgrade() {
		return Some(hub);
	}
	let hub = Arc::new(
		Hub::start(crate::daemon::window_journals())
			.inspect_err(|error| tracing::warn!(error = %error, "cannot start local file hub"))
			.ok()?,
	);
	*shared = Arc::downgrade(&hub);
	Some(hub)
}

/// Binds each file block and each block document handle to its file's
/// document (opening documents as needed) and closes documents none binds.
/// A block whose host has no hub linked yet waits for it; handles go with
/// their block.
fn bind_blocks(app: &mut Tern) {
	let Tern { session, files, stage, ui, .. } = app;
	let blocks: Vec<(u64, u64, FileRef, Kind)> = session
		.panes
		.iter()
		.filter_map(|p| p.file().map(|b| (p.id, b.epoch, b.file.clone(), b.kind)))
		.collect();
	files.retain_blocks(|s| blocks.iter().any(|(id, ..)| *id == s.id));
	files.retain_handles(|b| session.pane(b.block).is_some());
	files.arrived.retain(|(b, ..)| session.pane(*b).is_some());
	for (id, epoch, file, kind) in blocks {
		let bound = files.block(id).copied();
		if bound.is_some_and(|s| s.epoch == epoch) || !files.is_linked(file.host) {
			continue;
		}
		let doc = if let Some(d) = files.docs.iter().find(|d| d.file == file) {
			d.id
		} else {
			let doc = files.client.open(&file, true);
			files.push_doc(Doc::new(doc, file.clone(), kind));
			doc
		};
		if let Some(view) = stage.file_mut(id) {
			view.reset(ui);
			if let Some(d) = files.doc(doc) {
				let text = d.text.as_ref().map(|t| t.borrow());
				view.set_git_bases(ui, text.as_deref(), d.git.clone());
			}
		}
		let shown = Shown { id, epoch, doc, placed: false, first: FirstChange::Off, kind: None };
		files.upsert_block(shown);
	}
	files.bind_handles();
	files.close_unused();
}

/// Shows every bound block as its document's kind ([`Doc::kind`]): the one
/// decision of what a file is, so every way of opening it (the palette, the
/// Files pane, a split, a restore) lands in the same view, a block bound to
/// a document another block opened included. A block takes the kind once
/// per change; between changes its own choice ("Open as Text Anyway")
/// stands.
fn follow_kinds(app: &mut Tern) {
	let Tern { session, files, .. } = app;
	let Files { blocks, docs, doc_index, .. } = files;
	for shown in blocks {
		let Some(kind) = doc_index
			.get(&shown.doc)
			.and_then(|&i| docs.get(i))
			.map(|d| d.kind)
		else {
			continue;
		};
		if shown.kind != Some(kind) {
			shown.kind = Some(kind);
			session.set_file_kind(shown.id, kind);
		}
	}
}

impl Files {
	/// Whether host `host`'s hub is linked ([`link_hosts`]): its blocks
	/// open their files.
	fn is_linked(&self, host: HostId) -> bool {
		self.linked.iter().any(|(h, _)| *h == host)
	}

	/// Files opened lately, newest first.
	pub fn recent(&self) -> &[FileRef] {
		&self.recent
	}

	/// Asks `file`'s hub what it is; the answer goes to
	/// [`super::termlinks::answer`] by the returned ticket.
	pub fn stat(&mut self, file: &FileRef) -> u64 {
		self.client.stat(file)
	}

	/// Notes `file` as just opened.
	pub fn note_recent(&mut self, file: &FileRef) {
		self.recent.retain(|f| f != file);
		self.recent.insert(0, file.clone());
		self.recent.truncate(RECENT);
	}

	/// The document showing `file`.
	fn doc_of(&self, file: &FileRef) -> Option<&Doc> {
		self.docs.iter().find(|d| &d.file == file)
	}

	/// Document `id` in O(1).
	fn doc(&self, id: u64) -> Option<&Doc> {
		self.doc_index.get(&id).and_then(|&i| self.docs.get(i))
	}

	/// Document `id`, mutably, in O(1).
	fn doc_mut(&mut self, id: u64) -> Option<&mut Doc> {
		self
			.doc_index
			.get(&id)
			.copied()
			.and_then(|i| self.docs.get_mut(i))
	}

	/// Bound block `id` in O(1).
	fn block(&self, id: u64) -> Option<&Shown> {
		self.block_index.get(&id).and_then(|&i| self.blocks.get(i))
	}

	/// Bound block `id`, mutably, in O(1).
	fn block_mut(&mut self, id: u64) -> Option<&mut Shown> {
		self
			.block_index
			.get(&id)
			.copied()
			.and_then(|i| self.blocks.get_mut(i))
	}

	/// Handle `h`'s binding in O(1), closing handles included.
	fn handle(&self, h: DocHandle) -> Option<&Bound> {
		self
			.handle_index
			.get(&h.0)
			.and_then(|&i| self.handles.get(i))
	}

	/// Handle `h`'s binding, mutably, in O(1), closing handles included.
	fn handle_mut(&mut self, h: DocHandle) -> Option<&mut Bound> {
		self
			.handle_index
			.get(&h.0)
			.copied()
			.and_then(|i| self.handles.get_mut(i))
	}

	/// Appends `doc` and records its index in [`Self::doc_index`].
	fn push_doc(&mut self, doc: Doc) {
		let idx = self.docs.len();
		self.doc_index.insert(doc.id, idx);
		self.docs.push(doc);
	}

	/// Retains documents matching `f`, rebuilding [`Self::doc_index`] if any
	/// were dropped.
	fn retain_docs(&mut self, f: impl FnMut(&Doc) -> bool) {
		let before = self.docs.len();
		self.docs.retain(f);
		if self.docs.len() != before {
			self.rebuild_doc_index();
		}
	}

	/// Rebuilds [`Self::doc_index`] from [`Self::docs`].
	fn rebuild_doc_index(&mut self) {
		self.doc_index.clear();
		for (i, d) in self.docs.iter().enumerate() {
			self.doc_index.insert(d.id, i);
		}
	}

	/// Inserts or replaces `shown` in [`Self::blocks`], keeping
	/// [`Self::block_index`] in sync.
	fn upsert_block(&mut self, shown: Shown) {
		if let Some(&idx) = self.block_index.get(&shown.id) {
			self.blocks[idx] = shown;
		} else {
			let idx = self.blocks.len();
			self.block_index.insert(shown.id, idx);
			self.blocks.push(shown);
		}
	}

	/// Retains blocks matching `f`, rebuilding [`Self::block_index`] if any
	/// were dropped.
	fn retain_blocks(&mut self, f: impl FnMut(&Shown) -> bool) {
		let before = self.blocks.len();
		self.blocks.retain(f);
		if self.blocks.len() != before {
			self.rebuild_block_index();
		}
	}

	/// Rebuilds [`Self::block_index`] from [`Self::blocks`].
	fn rebuild_block_index(&mut self) {
		self.block_index.clear();
		for (i, s) in self.blocks.iter().enumerate() {
			self.block_index.insert(s.id, i);
		}
	}

	/// Appends `bound` and records its index in [`Self::handle_index`].
	fn push_handle(&mut self, bound: Bound) {
		let idx = self.handles.len();
		self.handle_index.insert(bound.handle.0, idx);
		self.handles.push(bound);
	}

	/// Removes handle `h` from [`Self::handles`], preserving order and
	/// rebuilding [`Self::handle_index`].
	fn remove_handle(&mut self, h: DocHandle) {
		if let Some(&idx) = self.handle_index.get(&h.0) {
			self.handles.remove(idx);
			self.rebuild_handle_index();
		}
	}

	/// Retains handles matching `f`, rebuilding [`Self::handle_index`] if any
	/// were dropped.
	fn retain_handles(&mut self, f: impl FnMut(&Bound) -> bool) {
		let before = self.handles.len();
		self.handles.retain(f);
		if self.handles.len() != before {
			self.rebuild_handle_index();
		}
	}

	/// Rebuilds [`Self::handle_index`] from [`Self::handles`].
	fn rebuild_handle_index(&mut self) {
		self.handle_index.clear();
		for (i, b) in self.handles.iter().enumerate() {
			self.handle_index.insert(b.handle.0, i);
		}
	}

	/// Closes document `doc` and unbinds its blocks: the next sync opens
	/// their file afresh ([`bind_blocks`]).
	fn reopen(&mut self, doc: u64) {
		self.retain_docs(|d| d.id != doc);
		self.client.close(doc);
		self.retain_blocks(|s| s.doc != doc);
		for b in &mut self.handles {
			if b.doc == Some(doc) {
				b.doc = None;
			}
		}
	}

	/// Binds every handle whose host's hub is linked to its file's document,
	/// opening it as needed.
	fn bind_handles(&mut self) {
		let Self { client, linked, docs, doc_index, handles, .. } = self;
		let waiting = handles
			.iter_mut()
			.filter(|b| b.doc.is_none() && linked.iter().any(|(h, _)| *h == b.file.host));
		for b in waiting {
			let doc = if let Some(d) = docs.iter().find(|d| d.file == b.file) {
				d.id
			} else {
				let doc = client.open(&b.file, b.create);
				let idx = docs.len();
				doc_index.insert(doc, idx);
				docs.push(Doc::new(doc, b.file.clone(), Kind::guess(&b.file.path)));
				doc
			};
			b.doc = Some(doc);
		}
	}

	/// Closes the documents no block shows and no handle binds.
	fn close_unused(&mut self) {
		let Self { client, blocks, handles, docs, doc_index, peeked, .. } = self;
		let before = docs.len();
		docs.retain(|d| {
			let used = blocks.iter().any(|s| s.doc == d.id)
				|| handles.iter().any(|b| b.doc == Some(d.id))
				|| *peeked == Some(d.id);
			if !used {
				client.close(d.id);
			}
			used
		});
		if docs.len() != before {
			doc_index.clear();
			for (i, d) in docs.iter().enumerate() {
				doc_index.insert(d.id, i);
			}
		}
	}

	/// Handle `h`'s binding, unless it was closed.
	fn bound(&self, h: DocHandle) -> Option<&Bound> {
		self.handle(h).filter(|b| !b.closing)
	}

	/// Handle `h`'s binding, mutably, unless it was closed.
	fn bound_mut(&mut self, h: DocHandle) -> Option<&mut Bound> {
		self.handle_mut(h).filter(|b| !b.closing)
	}

	/// The document handle `h` binds.
	fn doc_of_handle(&self, h: DocHandle) -> Option<&Doc> {
		self.doc(self.bound(h)?.doc?)
	}

	/// The document block `id` shows.
	fn doc_of_block(&self, id: u64) -> Option<&Doc> {
		self.doc(self.block(id)?.doc)
	}

	/// Gives the service the window's waker (and the documents' highlighters
	/// theirs).
	pub fn set_wake(&mut self, wake: stencil_thread::Wake) {
		self.waker = wake.clone();
		self.client.set_wake(wake);
	}

	/// Whether any block shows unsaved text (the quit hot-exits it).
	pub fn any_dirty(&self) -> bool {
		self.docs.iter().any(|d| self.client.dirty(d.id))
	}
}

/// The app quits: notes closed within their Undo go for good, and an
/// in-process hub writes what is not on disk yet.
pub fn quit(app: &mut Tern) {
	if record(app, None) {
		app.session.publish();
	}
	for closed in std::mem::take(&mut app.files.closing) {
		app.files.client.delete_note(&closed.file);
	}
	#[cfg(not(target_arch = "wasm32"))]
	app.files.client.flush();
}

/// Closes note block `id`: an empty note goes at once, one with text
/// hides with an Undo toast and goes for good when the Undo runs out.
fn close_note(app: &mut Tern, id: u64) {
	// Where it stood comes back with Undo.
	record(app, Some(id));
	let Some(block) = app.session.pane(id).and_then(Pane::file).cloned() else {
		return;
	};
	// Another block on the same note keeps it.
	let shared = app.session.blocks_showing(&block.file).len() > 1;
	let empty = app
		.files
		.doc_of_block(id)
		.and_then(|d| d.text.as_ref().filter(|_| d.load == Load::Ready))
		.is_some_and(|t| t.borrow().text.chunks().all(|c| c.trim().is_empty()));
	app.session.close_pane(id);
	app.render();
	if shared {
		return;
	}
	if empty {
		app.files.client.delete_note(&block.file);
		return;
	}
	let file = block.file.clone();
	app.files.closing.retain(|c| c.file != file);
	app.files
		.closing
		.push(ClosedNote { file: file.clone(), view: block.view, mode: block.mode });
	let undo = file.clone();
	stencil_kit::toast_action(
		&mut app.ui,
		stencil_kit::ToastLevel::Info,
		"Note closed",
		block.name(),
		"Undo",
		&super::keymap::shown_label(&super::keymap::Action::Run(
			super::commands::Command::ReopenNote,
		)),
		move |app: &mut Tern| reopen_note(app, &undo),
	);
	app.ui.after(NOTE_UNDO_MS, move |app: &mut Tern| {
		let at = app.files.closing.iter().position(|c| c.file == file);
		if let Some(at) = at {
			app.files.closing.remove(at);
			if app.session.blocks_showing(&file).is_empty() {
				app.files.client.delete_note(&file);
			}
		}
	});
}

/// Whether a closed note can still come back (its Undo toast is up):
/// ⌘Z then reopens it, whatever has focus.
pub const fn note_undo_pending(app: &Tern) -> bool {
	!app.files.closing.is_empty()
}

/// ⌘Z while a closed note's Undo is up: the note closed last comes back
/// and its toast goes.
pub fn reopen_last_note(app: &mut Tern) {
	let Some(file) = app.files.closing.last().map(|c| c.file.clone()) else {
		return;
	};
	let body = app.ui.body();
	let toasts: Vec<_> = app
		.ui
		.children(body)
		.iter()
		.copied()
		.filter(|&n| app.ui.has_class(n, "toast"))
		.collect();
	for toast in toasts {
		app.ui.remove(toast);
	}
	reopen_note(app, &file);
}

/// Undo of closed note `file`: it comes back beside the focused block,
/// its caret where it was.
fn reopen_note(app: &mut Tern, file: &FileRef) {
	let Some(at) = app.files.closing.iter().position(|c| &c.file == file) else {
		return;
	};
	let ClosedNote { view, mode, .. } = app.files.closing.remove(at);
	let open = Open { file: file.clone(), line: None, col: None, how: Where::Beside };
	if let Some(opened) = app.session.open_file(&open) {
		app.session.set_file_mode(opened.id, mode);
		app.session.set_file_view(opened.id, view);
	}
	app.render();
}

/// Closes pane `id`, asking first when it is a file block with unsaved
/// text (Save / Don't Save / Cancel); returns whether it closed now.
pub fn close_pane(app: &mut Tern, id: u64) -> bool {
	// A canvas goes as a note does: kept for the Undo, else deleted.
	if super::canvas::close_block(app, id) {
		return true;
	}
	if app
		.session
		.pane(id)
		.and_then(Pane::file)
		.is_some_and(crate::session::FileBlock::is_note)
	{
		close_note(app, id);
		return true;
	}
	if !loses_text(app, id) {
		app.session.close_pane(id);
		app.render();
		return true;
	}
	let name = app
		.session
		.pane(id)
		.and_then(Pane::file)
		.map_or_default(|b| b.file.name().to_owned());
	let message = MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Close")),
		message:  format!("Save changes to {name}?"),
		detail:   Some(String::from("Your changes are lost if you don't save them.")),
		buttons:  vec![String::from("Save"), String::from("Don't Save"), String::from("Cancel")],
		default:  0,
		cancel:   Some(2),
		checkbox: None,
	};
	ask_message(app, message, Ask::Close(id));
	false
}

/// Whether file block `id` going loses text: it has unsaved changes no
/// other block on the same file keeps.
pub(super) fn loses_text(app: &Tern, id: u64) -> bool {
	!losing_text(app, &[id]).is_empty()
}

/// The blocks of `closing` whose unsaved text closing them all together
/// loses: no block outside them shows the same file. One block per file.
fn losing_text(app: &Tern, closing: &[u64]) -> Vec<u64> {
	let files = &app.files;
	let mut docs = Vec::new();
	let mut losing = Vec::new();
	for &id in closing {
		if !app
			.session
			.pane(id)
			.and_then(Pane::file)
			.is_some_and(|b| b.dirty)
		{
			continue;
		}
		let doc = files.doc_of_block(id).map(|d| d.id);
		let kept = doc.is_some_and(|doc| {
			docs.contains(&doc)
				|| files
					.blocks
					.iter()
					.any(|s| s.doc == doc && !closing.contains(&s.id))
		});
		if !kept {
			losing.push(id);
			docs.extend(doc);
		}
	}
	losing
}

/// Asks Save / Don't Save / Cancel before closing tab or session `target`
/// loses unsaved text of its file blocks; whether it asked.
///
/// A block alone asks in [`close_pane`]. A fresh close starts over; one
/// going on after an answer keeps what was settled. The answer goes on with
/// the close ([`guard::perform`]).
pub fn guard_close(app: &mut Tern, target: guard::Target) -> bool {
	let settling = &mut app.files.settling;
	if !std::mem::take(&mut settling.continuing) {
		*settling = Settling::default();
	}
	let blocks = guard::blocks(app, target);
	let discarded = &app.files.settling.discarded;
	let unsaved: Vec<u64> = losing_text(app, &blocks)
		.into_iter()
		.filter(|id| !discarded.contains(id))
		.collect();
	let names: Vec<&str> = unsaved
		.iter()
		.filter_map(|&id| app.session.pane(id).and_then(Pane::file))
		.map(|b| b.file.name())
		.collect();
	let message = match names.as_slice() {
		[] => return false,
		[name] => format!("Save changes to {name}?"),
		many => format!("Save changes to {} files?", many.len()),
	};
	let message = MessageBox {
		kind: MessageKind::Warning,
		title: Some(String::from("Close")),
		message,
		detail: Some(String::from("Your changes are lost if you don't save them.")),
		buttons: vec![String::from("Save"), String::from("Don't Save"), String::from("Cancel")],
		default: 0,
		cancel: Some(2),
		checkbox: None,
	};
	ask_message(app, message, Ask::CloseAll { blocks: unsaved, target });
	true
}

/// Table (a CSV file's Table / Text switch): file block `id`'s file as a
/// table, in a SQLite block in its place. Unsaved text asks first (Save /
/// Don't Save / Cancel), the table reading the file as saved.
pub fn show_table(app: &mut Tern, id: u64) {
	let Some(name) = app
		.session
		.pane(id)
		.and_then(Pane::file)
		.map(|b| b.file.name().to_owned())
	else {
		return;
	};
	if !loses_text(app, id) {
		swap_to_table(app, id);
		return;
	}
	// Text shows until the answer.
	if let Some(view) = app.stage.file(id) {
		view.reset_mode_control(&mut app.ui);
	}
	let message = MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Show as Table")),
		message:  format!("Save changes to {name}?"),
		detail:   Some(String::from("The table shows the file as saved.")),
		buttons:  vec![String::from("Save"), String::from("Don't Save"), String::from("Cancel")],
		default:  0,
		cancel:   Some(2),
		checkbox: None,
	};
	ask_message(app, message, Ask::Table(id));
}

/// Puts file block `id`'s file's table in its place now.
fn swap_to_table(app: &mut Tern, id: u64) {
	if let Some(table) = app.session.swap_to_table(id) {
		tracing::debug!(id, table, "file shown as a table");
	}
	app.render();
}

/// Writes block `block`'s text; returns its document, unless it has none.
fn save_block(app: &mut Tern, block: u64) -> Option<u64> {
	let doc = app.files.doc_of_block(block)?.id;
	app.files.client.save(doc, None, None);
	let now = app.ui.now;
	if let Some(d) = app.files.doc_mut(doc) {
		d.saving = Some(now);
		d.savers.push_back(None);
	}
	Some(doc)
}

/// Writes block `block`'s text; once written, the block leaves as `leave`
/// says.
fn save_then(app: &mut Tern, block: u64, leave: Leave) {
	let Some(doc) = save_block(app, block) else {
		return;
	};
	if let Some(d) = app.files.doc_mut(doc) {
		d.leaving.push((block, leave));
	}
}

/// The question about closing `target` answered `button` for `blocks`:
/// Save writes them and the close goes on once they are written
/// ([`poll_close`]); Don't Save drops their text and the close goes on.
fn answer_close(app: &mut Tern, blocks: &[u64], target: guard::Target, button: usize) {
	match button {
		0 => {
			let saving: Vec<u64> = blocks
				.iter()
				.copied()
				.filter(|&id| save_block(app, id).is_some())
				.collect();
			if saving.is_empty() {
				go_on(app, target);
			} else {
				app.files.settling.after_saves = Some((target, saving));
			}
		},
		1 => {
			for &id in blocks {
				if let Some(doc) = app.files.doc_of_block(id).map(|d| d.id) {
					app.files.client.revert(doc);
				}
			}
			app.files.settling.discarded.extend_from_slice(blocks);
			go_on(app, target);
		},
		_ => {},
	}
}

/// Goes on with closing `target` once its question was settled.
fn go_on(app: &mut Tern, target: guard::Target) {
	app.files.settling.continuing = true;
	guard::perform(app, target);
	app.files.settling.continuing = false;
}

/// Goes on with the close waiting on saves once they all ended; whether it
/// did.
fn poll_close(app: &mut Tern) -> bool {
	let files = &app.files;
	let written = files
		.settling
		.after_saves
		.as_ref()
		.is_some_and(|(_, blocks)| {
			blocks
				.iter()
				.all(|&id| files.doc_of_block(id).is_none_or(|d| d.saving.is_none()))
		});
	let Some((target, _)) = app.files.settling.after_saves.take_if(|_| written) else {
		return false;
	};
	go_on(app, target);
	true
}

/// A close waiting on document `doc`'s save stops: the save failed, so its
/// blocks stay open with their text.
fn cancel_close(app: &mut Tern, doc: u64) {
	let Files { settling, blocks, .. } = &mut app.files;
	let waits = settling.after_saves.as_ref().is_some_and(|(_, waiting)| {
		blocks
			.iter()
			.any(|s| s.doc == doc && waiting.contains(&s.id))
	});
	if waits {
		settling.after_saves = None;
	}
}

/// The dialog asking `ask` answered `result`.
fn answer(app: &mut Tern, ask: Ask, result: &DialogResult) {
	for id in ask.blocks() {
		if let Some(at) = app.files.asking.iter().position(|b| b == id) {
			app.files.asking.remove(at);
		}
	}
	match (ask, result) {
		(Ask::SaveAs(block), DialogResult::Save(Some(path))) => {
			if let Some(doc) = app.files.doc_of_block(block).map(|d| d.id) {
				let to = path.clone();
				app.files.client.save(doc, Some(to.clone()), None);
				if let Some(d) = app.files.doc_mut(doc) {
					d.saving = Some(app.ui.now);
					d.savers.push_back(None);
				}
				let host = app
					.session
					.pane(block)
					.and_then(Pane::file)
					.map_or_default(|b| b.file.host);
				let file = FileRef { host, path: to };
				let from = app
					.session
					.pane(block)
					.and_then(Pane::file)
					.map(|b| b.file.clone());
				if let Some(from) = from {
					moved(app, &from, &file);
				}
			}
		},
		// Save, then close once it is written (a new file is created).
		(Ask::Close(block), DialogResult::Message { button: 0, .. }) => {
			save_then(app, block, Leave::Close);
		},
		(Ask::Close(block), DialogResult::Message { button: 1, .. }) => {
			// Don't Save: the unsaved text goes with the block.
			if let Some(doc) = app.files.doc_of_block(block).map(|d| d.id) {
				app.files.client.revert(doc);
			}
			app.session.close_pane(block);
		},
		// Save, then the table once it is written.
		(Ask::Table(block), DialogResult::Message { button: 0, .. }) => {
			save_then(app, block, Leave::Table);
		},
		(Ask::Table(block), DialogResult::Message { button: 1, .. }) => {
			if let Some(doc) = app.files.doc_of_block(block).map(|d| d.id) {
				app.files.client.revert(doc);
			}
			swap_to_table(app, block);
		},
		(Ask::Overwrite(block, hash), DialogResult::Message { button: 0, .. }) => {
			if let Some(doc) = app.files.doc_of_block(block).map(|d| d.id) {
				app.files.client.save(doc, None, Some(hash));
				if let Some(d) = app.files.doc_mut(doc) {
					d.saving = Some(app.ui.now);
					d.savers.push_back(None);
				}
			}
		},
		(Ask::Overwrite(block, _), DialogResult::Message { button: 1, .. }) => {
			action(app, block, FileAction::Compare);
		},
		(Ask::CloseAll { blocks, target }, DialogResult::Message { button, .. }) => {
			answer_close(app, &blocks, target, *button);
		},
		_ => {},
	}
	app.render();
}

/// Saves file block `id` (⌘S): writes its text, or asks where for a new
/// file on this machine that has no name yet.
pub fn save(app: &mut Tern, id: u64) {
	let _span = tracing::debug_span!("file_save", id).entered();
	let version = app
		.files
		.doc_of_block(id)
		.and_then(|d| d.text.as_ref())
		.map_or_default(|t| t.borrow().version);
	EditorHost::save(app, id, SaveRequest { version, as_path: None, ask: false });
}

/// A local edit changed document `doc` (`dirty`: it now differs from the
/// disk): with [`AutoSave::AfterDelay`] the delay starts over.
fn edited_for_auto_save(app: &mut Tern, doc: u64, dirty: bool) {
	let Some(d) = app.files.doc_mut(doc) else {
		return;
	};
	// Undone back to the saved text: nothing of this window's to write.
	d.edited = dirty;
	if !dirty {
		d.auto_at = None;
		return;
	}
	if let AutoSave::AfterDelay(ms) = app.session.settings.files.auto_save {
		auto_save_later(app, doc, ms);
	}
}

/// Document `doc` saves by itself `ms` from now, unless typing moves the
/// deadline again.
fn auto_save_later(app: &mut Tern, doc: u64, ms: u32) {
	let at = app.ui.now + f64::from(ms);
	if let Some(d) = app.files.doc_mut(doc) {
		d.auto_at = Some(at);
	}
	arm_auto_save(app, f64::from(ms));
}

/// Sets the one auto-save timer to fire `ms` from now, unless it is set:
/// a timer per delay, not per keystroke (when it fires early for a
/// deadline typing moved, it sets itself again for the rest).
fn arm_auto_save(app: &mut Tern, ms: f64) {
	if std::mem::replace(&mut app.files.auto_timer, true) {
		return;
	}
	app.ui.after(ms, |app: &mut Tern| {
		app.files.auto_timer = false;
		auto_save_due(app);
	});
}

/// The auto-save timer fired: saves the documents whose delay ran out and
/// sets the timer for the next deadline.
fn auto_save_due(app: &mut Tern) {
	if !matches!(app.session.settings.files.auto_save, AutoSave::AfterDelay(_)) {
		for d in &mut app.files.docs {
			d.auto_at = None;
		}
		return;
	}
	let now = app.ui.now;
	let due: Vec<u64> = app
		.files
		.docs
		.iter_mut()
		.filter(|d| d.auto_at.is_some_and(|at| at <= now + 0.5))
		.map(|d| {
			d.auto_at = None;
			d.id
		})
		.collect();
	for doc in due {
		auto_save(app, doc);
	}
	if let Some(next) = app
		.files
		.docs
		.iter()
		.filter_map(|d| d.auto_at)
		.reduce(f64::min)
	{
		arm_auto_save(app, (next - now).max(1.0));
	}
}

/// The window lost key focus: with [`AutoSave::OnFocusChange`] every
/// document this window edited saves (the focused block lost focus with
/// the window).
pub fn window_blurred(app: &mut Tern) {
	if app.session.settings.files.auto_save != AutoSave::OnFocusChange {
		return;
	}
	let edited: Vec<u64> = app
		.files
		.docs
		.iter()
		.filter(|d| d.edited)
		.map(|d| d.id)
		.collect();
	for doc in edited {
		auto_save(app, doc);
	}
}

/// Saves document `doc` by itself ([`AutoSave`]) when that is safe: this
/// window changed its text, it loaded and may be written, the disk shows
/// what the buffer was based on (no conflict or deletion bar, so an
/// outside change is never overwritten), no save or question about it is
/// under way, and it has a path (a note saves itself; a new file without a
/// name waits for Save As). Unsaved text otherwise stays safe in the
/// hot-exit journal.
fn auto_save(app: &mut Tern, doc: u64) {
	let files = &app.files;
	let Some(d) = files.doc(doc) else {
		return;
	};
	let blocks: Vec<u64> = files
		.blocks
		.iter()
		.filter(|s| s.doc == doc)
		.map(|s| s.id)
		.collect();
	let asking = files.asking.iter().any(|id| blocks.contains(id));
	let safe = d.edited
		&& d.text.is_some()
		&& d.load == Load::Ready
		&& !d.file.is_note()
		&& !d.file.path.is_empty()
		&& d.read_only.is_none()
		&& d.bar == Bar::None
		&& d.save_failed.is_none()
		&& d.saving.is_none()
		&& d.leaving.is_empty()
		&& !asking
		&& files.client.dirty(doc);
	let Some(&block) = blocks.first().filter(|_| safe) else {
		return;
	};
	if let Some(d) = app.files.doc_mut(doc) {
		d.auto = true;
	}
	save(app, block);
}

/// The focused file block, when the focused pane is one.
pub fn focused(app: &Tern) -> Option<u64> {
	app.session
		.focus_id()
		.filter(|&id| app.session.pane(id).and_then(Pane::file).is_some())
}

/// The text file block `id`'s editor holds, unsaved changes included
/// (`None` before it loads, or for a file shown as media or hex): Copy as
/// Markdown, and what Carly reads of a file block.
pub fn text(app: &Tern, id: u64) -> Option<String> {
	app.files
		.doc_of_block(id)
		.and_then(|d| d.text.as_ref())
		.map(|t| t.borrow().text.to_string())
}

/// Reads the loaded file document without copying text outside the requested
/// line window.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn read_content(app: &Tern, id: u64, caps: &super::read::Caps) -> serde_json::Value {
	use serde_json::json;
	let Some(doc) = app.files.doc_of_block(id) else {
		return json!({ "load": "opening" });
	};
	let mut value = json!({
		"load": match &doc.load {
			Load::Opening => json!("opening"),
			Load::Loading { done, total } => json!({ "done": done, "total": total }),
			Load::Ready => json!("ready"), Load::Failed(_) => json!("failed"),
		},
	});
	if doc.load != Load::Opening {
		value["size"] = json!(doc.size);
	}
	if let Load::Failed(failure) = &doc.load {
		value["error"] = json!(super::read::prefix(&failure.detail, caps.chars));
	}
	let block = app.session.pane(id).and_then(Pane::file);
	let view = app.stage.file(id);
	if let Some(bytes) = view.and_then(stencil_editor::FileView::hex_selection) {
		value["hex"] = json!({ "selection": [bytes.start, bytes.end] });
	}
	if let Some(image) = view.and_then(stencil_editor::FileView::image_facts) {
		value["image"] = json!({
			"width": image.width, "height": image.height, "format": image.format,
		});
	}
	if let Some(model) = view.and_then(stencil_editor::FileView::model_facts) {
		value["model"] = json!({
			"format": model.format, "vertices": model.vertices, "faces": model.faces,
			"triangles": model.triangles, "lines": model.lines, "points": model.points,
		});
	}
	if block.is_none_or(|b| !b.mode.is_text()) {
		return value;
	}
	let Some(text) = &doc.text else {
		return value;
	};
	let doc = text.borrow();
	let total = doc.text.len_lines();
	let current = view.and_then(stencil_editor::FileView::text_selection);
	if let Some((selection, count)) = current {
		let head = selection.head.min(doc.text.len());
		let line = doc.text.byte_to_line(head);
		let prefix = doc.text.text(doc.text.line_to_byte(line)..head);
		let col = view
			.and_then(stencil_editor::FileView::text_tab_width)
			.map_or_else(
				|| prefix.chars().count(),
				|tab| stencil_code::cells::col_from(&prefix, (0, 0), prefix.len(), tab) as usize,
			);
		value["caret"] = json!({ "line": line + 1, "col": col + 1 });
		value["selections"] = json!(count);
		if selection.anchor != selection.head {
			value["selection"] = json!({ "anchor": selection.anchor, "head": selection.head });
		}
	}
	let default = value["caret"]["line"]
		.as_u64()
		.and_then(|n| usize::try_from(n).ok())
		.map_or_else(
			|| block.map_or(1, |b| b.view.top as usize + 1),
			|n| n.saturating_sub(caps.lines / 2).max(1),
		);
	let from = caps.from.unwrap_or(default).saturating_sub(1).min(total);
	let mut chars = caps.chars;
	let mut cut = false;
	let end = from.saturating_add(caps.lines).min(total);
	let lines: Vec<_> = (from..end)
		.map(|line| {
			let range = doc.text.line_range(line);
			let bytes: usize = doc
				.text
				.chars_at(range.start)
				.take(chars)
				.take_while(|ch| *ch != '\n' && *ch != '\r')
				.map(char::len_utf8)
				.sum();
			let stop = range.start.saturating_add(bytes).min(range.end);
			cut |= stop < range.end;
			let text = doc.text.text(range.start..stop);
			chars = chars.saturating_sub(text.chars().count() + 1);
			text.into_owned()
		})
		.collect();
	value["chars_clipped"] = json!(cut);
	value["first"] = json!(from + 1);
	value["total"] = json!(total);
	value["more"] = json!(total.saturating_sub(from + lines.len()));
	value["lines"] = json!(lines);
	value
}

/// Where file block `id`'s document load stands (`None`: it shows no
/// document yet). For world commands and `state`.
pub fn load(app: &Tern, id: u64) -> Option<Load> {
	app.files.doc_of_block(id).map(|d| d.load.clone())
}

/// The file a path in block `id` names (a link ⌘-clicked or force-clicked),
/// on the block's host: [`linked_path`] from the block's folder.
pub(super) fn linked_file(app: &Tern, id: u64, path: &str) -> Option<FileRef> {
	let file = &app.session.pane(id).and_then(Pane::file)?.file;
	Some(FileRef { host: file.host, path: linked_path(file.host, &file.dir(), path) })
}

/// Where `path`, linked from a document in folder `dir` on `host`, points:
/// [`anchored`] against `dir`, `.` and `..` folded.
fn linked_path(host: crate::session::hosts::HostId, dir: &Path, path: &str) -> PathBuf {
	normalize(&anchored(host, Path::new(path), || dir.to_path_buf()))
}

/// The text of `file` as this window has it open (unsaved edits
/// included), with its metadata, once it loaded.
pub(super) fn open_text(app: &Tern, file: &FileRef) -> Option<(Rope, FileMeta)> {
	let doc = app.files.doc_of(file).filter(|d| d.load == Load::Ready)?;
	let text = doc.text.as_ref()?.borrow();
	Some((text.text.clone(), text.meta.clone()))
}

/// The pane showing `file`, including while its document is still loading.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn document_pane(app: &Tern, file: &FileRef) -> Option<u64> {
	app.session
		.panes
		.iter()
		.find(|p| p.file().is_some_and(|b| b.file == *file))
		.map(|p| p.id)
}

/// A ready document snapshot and its edit version, or its loading/error state.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn document_snapshot(app: &Tern, id: u64) -> Result<Option<(Rope, u64)>, String> {
	let Some(doc) = app.files.doc_of_block(id) else {
		return Ok(None);
	};
	let state = state_of(doc, &app.files.client);
	match state.load {
		Load::Opening | Load::Loading { .. } => Ok(None),
		Load::Failed(failure) => Err(format!("{failure:?}")),
		Load::Ready => state
			.text
			.map(|text| Some((text, state.version)))
			.ok_or_else(|| String::from("document is not editable text")),
	}
}

/// Applies an API edit through the document's undo, hub and autosave machinery.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn document_edit(
	app: &mut Tern,
	id: u64,
	version: u64,
	changes: ChangeSet,
) -> Result<(), String> {
	let doc = app.files.doc_of_block(id).ok_or("document was closed")?;
	let text = doc.text.as_ref().ok_or("document is not text")?.clone();
	let mut text = text.borrow_mut();
	check_change(&text, version, &changes)?;
	let before = {
		let Tern { ui, stage, .. } = app;
		stage.file_mut(id).and_then(|view| view.position(ui, &text))
	}
	.map_or_else(
		|| {
			let block = app.session.pane(id).and_then(Pane::file);
			let position = block.map_or_else(
				|| stencil_textbuf::Selection::caret(0),
				|b| position_of(&text.text, &b.view).selection,
			);
			stencil_textbuf::Selections::single(position)
		},
		|position| stencil_textbuf::Selections::single(position.selection),
	);
	let tx = Transaction {
		after: before.mapped(&changes),
		before,
		changes,
		kind: stencil_textbuf::EditKind::Replace,
		at_ms: app.ui.now,
	};
	text.apply(&tx);
	drop(text);
	CodeHost::edited(app, id, &tx);
	app.render();
	Ok(())
}

/// Completes a document save only once its hub confirms it, or reports failure.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn document_saved(app: &Tern, id: u64) -> Result<bool, String> {
	let doc = app.files.doc_of_block(id).ok_or("document was closed")?;
	match block_save_state(doc) {
		SaveState::Saving => Ok(false),
		SaveState::Idle | SaveState::Saved { .. } => Ok(true),
		SaveState::Failed(why) => Err(why),
		SaveState::Changed(_) => {
			Err(String::from("document has a disk conflict; resolve it before saving"))
		},
	}
}

/// Where the file blocks' last save of `doc` stands, as a handle's reads:
/// a disk bar fails it until the block resolves it.
#[cfg(not(target_arch = "wasm32"))]
fn block_save_state(doc: &Doc) -> SaveState {
	if let Some(failure) = &doc.save_failed {
		SaveState::Failed(format!("{failure:?}"))
	} else if doc.bar != Bar::None {
		SaveState::Failed(String::from("document has a disk conflict; resolve it before saving"))
	} else if doc.saving.is_some() {
		SaveState::Saving
	} else {
		SaveState::Idle
	}
}

/// Whether `changes` may go into `text` as made against `version`.
fn check_change(text: &Document, version: u64, changes: &ChangeSet) -> Result<(), String> {
	if text.version != version {
		return Err(String::from("document changed while the edit was prepared; retry the edit"));
	}
	if let Some(reason) = &text.meta.read_only {
		return Err(reason.clone());
	}
	changes.check(&text.text).map_err(|e| e.to_string())
}

/// Document `doc` as a block reads it.
fn state_of(doc: &Doc, client: &client::Files) -> DocState {
	let text = doc.text.as_ref().map(|t| t.borrow());
	DocState {
		load:      doc.load.clone(),
		version:   text.as_ref().map_or_default(|t| t.version),
		text:      text.as_ref().map(|t| t.text.clone()),
		disk_seq:  doc.disk_seq,
		clean:     !client.dirty(doc.id),
		missing:   doc.text.is_some() && doc.disk.is_none(),
		read_only: doc.read_only.clone(),
		lossy:     text.as_ref().is_some_and(|t| t.meta.lossy),
		failed:    doc.error.clone(),
	}
}

/// Opens block `block`'s own document on `file` and returns its handle.
///
/// `create`: a missing file opens as a new, empty one. The same block and
/// file get the same handle again. The window's one document per file is
/// shared with the file blocks and other handles on it; it stays open
/// until [`close_document`] or the block goes.
pub fn open_document(app: &mut Tern, block: u64, file: &FileRef, create: bool) -> DocHandle {
	let files = &mut app.files;
	if let Some(b) = files
		.handles
		.iter()
		.find(|b| b.block == block && b.file == *file && !b.closing)
	{
		return b.handle;
	}
	files.last_handle += 1;
	let handle = DocHandle(files.last_handle);
	tracing::debug!(
		handle = handle.0, block, path = %file.path.display(), "block document opened"
	);
	files.push_handle(Bound {
		handle,
		block,
		file: file.clone(),
		create,
		doc: None,
		save: SaveState::Idle,
		text: None,
		saving: None,
		closing: false,
	});
	files.bind_handles();
	handle
}

/// Handle `h`'s document as it stands (`None`: the handle was closed or
/// went with its block); [`Load::Opening`] until its host's hub is linked.
pub fn document(app: &Tern, h: DocHandle) -> Option<DocState> {
	app.files.bound(h)?;
	let Some(doc) = app.files.doc_of_handle(h) else {
		return Some(DocState {
			load:      Load::Opening,
			text:      None,
			version:   0,
			disk_seq:  0,
			clean:     true,
			missing:   false,
			read_only: None,
			lossy:     false,
			failed:    None,
		});
	};
	Some(state_of(doc, &app.files.client))
}

/// Puts `changes`, made against version `version` of handle `h`'s text,
/// into its document as a change from elsewhere.
///
/// The editors showing it record no undo entry for it, and nothing
/// auto-saves it. The caller renders.
///
/// # Errors
///
/// The document has not loaded or is not text, its text moved past
/// `version`, it refuses changes, or `changes` do not fit its text.
pub fn change_document(
	app: &mut Tern,
	h: DocHandle,
	version: u64,
	changes: &ChangeSet,
) -> Result<(), String> {
	let doc = app
		.files
		.doc_of_handle(h)
		.filter(|d| d.load == Load::Ready)
		.ok_or("document is not loaded")?;
	let id = doc.id;
	let text = doc.text.clone().ok_or("document is not text")?;
	{
		let mut text = text.borrow_mut();
		check_change(&text, version, changes)?;
		text.apply_remote(changes);
	}
	remote_edit(app, id, changes);
	Ok(())
}

/// Makes handle `h`'s text `text`, as one [`change_document`] of the lines
/// that differ; given before the document loaded, once it has.
pub fn replace_document(app: &mut Tern, h: DocHandle, text: &str) {
	if let Some(b) = app.files.bound_mut(h) {
		b.text = Some(text.to_owned());
	}
	flush_handles(app);
}

/// Saves handle `h`'s document, after any text [`replace_document`] gave.
///
/// To `to` for Save As (the handle, and the blocks showing the file, move
/// there), over the disk content hash `over` a [`SaveState::Changed`]
/// reported, and creating missing folders when `create_dirs`. Only
/// [`document_save_state`] tells how it went: no file block asks or shows
/// a bar about it.
pub fn save_document(
	app: &mut Tern,
	h: DocHandle,
	to: Option<PathBuf>,
	over: Option<u64>,
	create_dirs: bool,
) {
	if let Some(b) = app.files.bound_mut(h) {
		b.saving = Some((to, over, create_dirs));
		b.save = SaveState::Saving;
	}
	flush_handles(app);
}

/// Where handle `h`'s last save stands ([`SaveState::Idle`] for a handle
/// that never saved, or is gone).
pub fn document_save_state(app: &Tern, h: DocHandle) -> SaveState {
	app.files
		.handle(h)
		.map_or(SaveState::Idle, |b| b.save.clone())
}

/// Drops the unsaved changes of handle `h`'s document (every window's):
/// its text becomes the disk's, as a change from the disk
/// ([`DocState::disk_seq`]).
pub fn revert_document(app: &mut Tern, h: DocHandle) {
	if let Some(b) = app.files.bound_mut(h) {
		b.text = None;
	}
	if let Some(doc) = app.files.doc_of_handle(h).map(|d| d.id) {
		app.files.client.revert(doc);
	}
}

/// Closes handle `h` once the text and save it gave before the document
/// loaded are sent; the document closes when no file block shows it and
/// no other handle binds it.
pub fn close_document(app: &mut Tern, h: DocHandle) {
	let Some(b) = app.files.handle_mut(h) else {
		return;
	};
	if b.text.is_some() || b.saving.is_some() {
		b.closing = true;
	} else {
		app.files.remove_handle(h);
	}
	app.files.close_unused();
}

/// Asks `file`'s hub what it is; `reply` gets the answer.
pub fn stat(
	app: &mut Tern,
	file: &FileRef,
	reply: impl FnOnce(&mut Tern, Result<wire::Stat, wire::Error>) + 'static,
) {
	let ticket = app.files.client.stat(file);
	let reply: StatReply = Box::new(reply);
	app.files.stats.push((ticket, reply));
}

/// Finds `query` in the project holding `dir` on `host` through its hub
/// ([`client::Files::search`]), ending the search before; the finds go to
/// [`super::palette::found`].
pub(super) fn search(app: &mut Tern, host: HostId, dir: &Path, query: &str) -> u64 {
	let ticket = app.files.client.search(host, dir, query);
	// A search that fails at once (no link, an old daemon) is heard on the
	// next poll.
	app.files.waker.wake();
	ticket
}

/// Stops search `ticket` ([`search`]).
pub(super) fn end_search(app: &mut Tern, ticket: u64) {
	app.files.client.end_search(ticket);
}

/// Reads `file` whole through its host's hub for block `block`: the bytes,
/// or why not, come from [`fetched_bytes`] under `key`.
pub fn fetch_bytes(app: &mut Tern, block: u64, file: &FileRef, key: String) {
	let ticket = app.files.client.bytes(file, 0..u64::MAX);
	app.files.fetches.push(Fetch {
		ticket,
		what: Fetching::Block(block, key),
		bytes: Vec::new(),
		size: 0,
	});
}

/// Block `block`'s [`fetch_bytes`] that ended since the last call: key,
/// and the bytes or why not.
pub fn fetched_bytes(app: &mut Tern, block: u64) -> Vec<(String, Fetched)> {
	app.files
		.arrived
		.extract_if(.., |(b, ..)| *b == block)
		.map(|(_, key, bytes)| (key, bytes))
		.collect()
}

/// Block `block`'s [`fetch_bytes`] under keys starting with `prefix` that
/// ended since the last call.
///
/// Each is its key, and the bytes or why not. Readers
/// sharing a block (a pane's images, a surface's file reads) each take
/// only their own.
pub fn fetched_bytes_under(app: &mut Tern, block: u64, prefix: &str) -> Vec<(String, Fetched)> {
	app.files
		.arrived
		.extract_if(.., |(b, key, _)| *b == block && key.starts_with(prefix))
		.map(|(_, key, bytes)| (key, bytes))
		.collect()
}

/// Hands a change already in document `doc`'s text to its hub and marks
/// the blocks showing it.
fn remote_edit(app: &mut Tern, doc: u64, changes: &ChangeSet) {
	app.files.client.edit(doc, changes);
	let dirty = app.files.client.dirty(doc);
	mark_dirty(app, doc, dirty);
}

/// Sends the text and saves handles gave before their document loaded
/// once it has, fails them on a document that cannot take them, and lets
/// closed handles with nothing left to send go; whether any document
/// changed.
fn flush_handles(app: &mut Tern) -> bool {
	let mut changed = false;
	for at in 0..app.files.handles.len() {
		let b = &app.files.handles[at];
		if b.text.is_none() && b.saving.is_none() {
			continue;
		}
		let Some(doc) = b.doc.and_then(|id| app.files.doc(id)) else {
			continue;
		};
		let id = doc.id;
		// Why it cannot take them, if it cannot.
		let refused = match &doc.load {
			Load::Opening | Load::Loading { .. } => continue,
			Load::Failed(_) => Some(
				doc.error
					.as_ref()
					.map_or_else(|| String::from("The file could not be read"), ToString::to_string),
			),
			Load::Ready if doc.text.is_none() => Some(String::from("The file is not text")),
			Load::Ready => doc.read_only.clone(),
		};
		let text = doc.text.clone();
		if let Some(why) = refused {
			let b = &mut app.files.handles[at];
			b.text = None;
			if b.saving.take().is_some() {
				b.save = SaveState::Failed(why);
			}
			changed = true;
			continue;
		}
		if let (Some(new), Some(text)) = (app.files.handles[at].text.take(), text) {
			let changes = {
				let mut text = text.borrow_mut();
				let changes = crate::files::diff::line_changes(&text.text, &Rope::from(new.as_str()));
				if !changes.is_empty() {
					text.apply_remote(&changes);
				}
				changes
			};
			if !changes.is_empty() {
				remote_edit(app, id, &changes);
				changed = true;
			}
		}
		if let Some((to, over, create_dirs)) = app.files.handles[at].saving.take() {
			save_handle(app, at, id, to, over, create_dirs);
			changed = true;
		}
	}
	let before = app.files.handles.len();
	app.files
		.retain_handles(|b| !b.closing || b.text.is_some() || b.saving.is_some());
	if app.files.handles.len() != before {
		app.files.close_unused();
	}
	changed
}

/// Saves document `doc` for the handle at `at` in [`Files::handles`]
/// (moving it, the other handles on the document and the blocks showing
/// it to `to` for Save As).
fn save_handle(
	app: &mut Tern,
	at: usize,
	doc: u64,
	to: Option<PathBuf>,
	over: Option<u64>,
	create_dirs: bool,
) {
	let handle = app.files.handles[at].handle;
	if let Some(d) = app.files.doc_mut(doc) {
		let created = d.disk.is_none();
		d.savers.push_back(Some((handle, created)));
	}
	if create_dirs {
		app.files.client.save_creating(doc, to.clone(), over);
	} else {
		app.files.client.save(doc, to.clone(), over);
	}
	let Some(path) = to else {
		return;
	};
	let from = app.files.handles[at].file.clone();
	let to = FileRef { host: from.host, path };
	follow(app, &from, &to);
	if let Some(d) = app.files.doc_mut(doc) {
		d.file = to.clone();
	}
	for b in &mut app.files.handles {
		if b.doc == Some(doc) {
			b.file = to.clone();
		}
	}
}

/// Reads `range` of `file`'s bytes through its host's hub for force-click
/// peek `n` (the answer comes to [`super::quicklook::fetched`]).
pub(super) fn fetch_peek(app: &mut Tern, n: u64, file: &FileRef, range: std::ops::Range<u64>) {
	let ticket = app.files.client.bytes(file, range);
	app.files
		.fetches
		.push(Fetch { ticket, what: Fetching::Peek(n), bytes: Vec::new(), size: 0 });
}

/// Reads profile block `block`'s `file` through its host's hub, at most
/// [`super::profiler::MAX_PROFILE_BYTES`] of it, when that hub is reached
/// (`None`: not now). Its pieces go to [`super::profiler::piece`] by the
/// returned ticket, a failure to [`super::profiler::unread`].
pub(super) fn read_profile(app: &mut Tern, block: u64, file: &FileRef) -> Option<u64> {
	if !app.files.client.reaches(file.host) {
		return None;
	}
	let ticket = app
		.files
		.client
		.bytes(file, 0..super::profiler::MAX_PROFILE_BYTES);
	app.files.fetches.push(Fetch {
		ticket,
		what: Fetching::Profile(block),
		bytes: Vec::new(),
		size: 0,
	});
	Some(ticket)
}

/// Whether file block `id` waits on the app's clock to settle
/// ([`stencil_editor::FileView::clock_due`]: a debounce after edits).
pub fn clock_due(app: &Tern, id: u64) -> bool {
	app.stage
		.file(id)
		.is_some_and(stencil_editor::FileView::clock_due)
}

/// Whether the hub has heard of what is on disk now for every document of a
/// file on this machine.
///
/// Its last write (size and modification time) or its removal reached the
/// document. What `file disk` and `notebook disk` wait for after writing:
/// the watcher reports in real time.
pub fn disk_caught_up(app: &Tern) -> bool {
	app.files.docs.iter().all(|d| {
		let Some(disk) = d.disk.filter(|_| d.load == Load::Ready) else {
			return true;
		};
		if !crate::session::hosts::on_this_machine(d.file.host) {
			return true;
		}
		std::fs::metadata(&d.file.path)
			.is_ok_and(|m| m.len() == disk.size && local_mtime(&d.file.path) == Some(disk.mtime))
	})
}

/// Whether a save is under way (`file wait saved` waits for it).
pub fn saving(app: &Tern) -> bool {
	app.files.docs.iter().any(|d| d.saving.is_some())
}

/// Whether an auto-save delay is pending (`file wait saved` waits for it).
pub fn auto_save_pending(app: &Tern) -> bool {
	app.files.docs.iter().any(|d| d.auto_at.is_some())
}

/// The disk bar file block `id` shows (`none`, `conflict`, `deleted`), for
/// `state`.
pub fn bar_name(app: &Tern, id: u64) -> &'static str {
	match app.files.doc_of_block(id).map(|d| d.bar) {
		None | Some(Bar::None) => "none",
		Some(Bar::Conflict) => "conflict",
		Some(Bar::Deleted { .. }) => "deleted",
	}
}

/// Whether file block `id` settled: what the `file wait` world command
/// waits for.
///
/// It finished loading (or failed), its image, hex or Compare view finished
/// its background work, no disk version it asked for is on its way and, for
/// text, its highlighter knows every line, its git changes are current, its
/// wrapped rows are measured and its find bar counted.
pub fn settled(app: &Tern, id: u64) -> bool {
	let Some(doc) = app.files.doc_of_block(id) else {
		return false;
	};
	// The disk version on its way, for Compare or the phone's changed-on-disk
	// card: what they show lands with it.
	if app
		.files
		.fetches
		.iter()
		.any(|f| matches!(f.what, Fetching::Disk(b) | Fetching::Note(b) if b == id))
	{
		return false;
	}
	match doc.load {
		// Held after its first chunk (`file hold`): as far as it gets.
		Load::Loading { done, .. } if app.files.hold => done > 0,
		Load::Opening | Load::Loading { .. } => false,
		Load::Failed(_) => true,
		Load::Ready
			if !app
				.stage
				.file(id)
				.is_none_or(stencil_editor::FileView::media_settled) =>
		{
			false
		},
		Load::Ready => doc.text.as_ref().is_none_or(|t| {
			let text = t.borrow();
			let highlighted = text.highlighter().is_none_or(|h| {
				let (known, lines) = h.progress();
				known >= lines
			});
			// Git changes: the hub's read (none for notes) and every stage
			// answered, the diff of this version landed.
			let git = (doc.git_known || doc.file.is_note())
				&& doc.staging == 0
				&& app.stage.file(id).is_none_or(|v| v.git_settled(&text));
			// Wrapped rows and the find bar's count: both on a worker, they
			// move what a jump shows and what the bar says.
			let view = app.stage.file(id);
			let wrapped = view.is_none_or(stencil_editor::FileView::measured);
			let counted = view
				.and_then(stencil_editor::FileView::code)
				.is_none_or(stencil_code::CodeView::find_counted);
			highlighted && git && wrapped && counted
		}),
	}
}

/// Whether this build opens another host's file in the default app, as a
/// copy brought here ([`super::transfer::open_copy`]); a phone or a
/// browser tab has no default app to hand it to.
const OPENS_COPIES: bool =
	cfg!(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")));

/// Opens another host's `file` in the default app: a copy brought here
/// ([`OPENS_COPIES`]), else a toast that it is on another host.
fn open_copy(app: &mut Tern, file: &FileRef) {
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	super::transfer::open_copy(app, file);
	#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
	elsewhere(app, file);
}

/// Says `file` is on another host (where this machine cannot reveal or
/// open it).
fn elsewhere(app: &mut Tern, file: &FileRef) {
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Info,
		"The file is on another host",
		&file.path.to_string_lossy(),
	);
}

/// A file block's toolbar or bar button (and the matching commands).
pub fn action(app: &mut Tern, id: u64, action: FileAction) {
	let Some(file) = app
		.session
		.pane(id)
		.and_then(Pane::file)
		.map(|b| b.file.clone())
	else {
		return;
	};
	let local = crate::session::hosts::on_this_machine(file.host);
	let doc = app.files.doc_of_block(id).map(|d| d.id);
	disk::feel(app, action);
	match action {
		FileAction::Save | FileAction::Recreate => save(app, id),
		FileAction::UseDisk if super::phone::on(app) => disk::use_disk(app, id),
		FileAction::StageResolved => disk::stage_resolved(app, id),
		FileAction::SaveAs => {
			let version = app
				.files
				.doc_of_block(id)
				.and_then(|d| d.text.as_ref())
				.map_or_default(|t| t.borrow().version);
			EditorHost::save(app, id, SaveRequest { version, as_path: None, ask: true });
		},
		FileAction::Revert | FileAction::UseDisk | FileAction::Discard => {
			if let Some(doc) = doc {
				app.files.client.revert(doc);
				if let Some(d) = app.files.doc_mut(doc) {
					d.bar = Bar::None;
					d.restored = false;
				}
			}
		},
		FileAction::KeepMine => {
			// The disk version is seen: the next save overwrites it.
			if let Some(d) = doc.and_then(|doc| app.files.doc_mut(doc)) {
				d.bar = Bar::None;
				d.over = d.disk.map(|disk| disk.hash);
			}
		},
		FileAction::Compare => compare(app, id),
		FileAction::Close => {
			super::guard::close(app, super::guard::Target::Pane(id));
		},
		FileAction::CopyAsMarkdown => {
			if let Some(text) = text(app, id) {
				copy_text(app, &text);
			}
		},
		FileAction::Reveal
		| FileAction::OpenOutside
		| FileAction::CopyPath
		| FileAction::CopyRelativePath
			if file.is_note() =>
		{
			stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Info,
				"A note has no file",
				"Save As… to make it one  ⌥⇧⌘S",
			);
		},
		FileAction::Reveal if local => app.system.reveal_path(&file.path),
		FileAction::OpenOutside if local => app.system.open_path(&file.path),
		FileAction::OpenOutside => open_copy(app, &file),
		FileAction::Reveal => elsewhere(app, &file),
		FileAction::Retry
			if doc.is_some_and(|doc| {
				app.files
					.doc_mut(doc)
					.is_some_and(|d| d.save_failed.is_some())
			}) =>
		{
			save(app, id);
		},
		FileAction::Retry => {
			if let Some(doc) = doc {
				app.files.reopen(doc);
			}
		},
		FileAction::ReopenWith(label) => {
			if let Some(doc) = doc {
				app.files.client.reopen(doc, label);
			}
		},
		FileAction::ViewAsHex => app.session.set_file_mode(id, Mode::Hex),
		FileAction::Show(mode) => EditorHost::mode(app, id, mode),
		FileAction::ViewAsText => {
			app.session.set_file_kind(id, Kind::Code);
			app.session.set_file_mode(id, Mode::Text);
		},
		FileAction::ToggleWrap => toggle_wrap(app, id),
		FileAction::CopyPath => copy_text(app, &file.path.to_string_lossy()),
		FileAction::CopyRelativePath => {
			let base = relative_base(app, &file);
			let rel = file.path.strip_prefix(&base).unwrap_or(&file.path);
			copy_text(app, &rel.to_string_lossy());
		},
		FileAction::LineEndings(eol) => stencil_editor::file::convert_eol(app, id, eol),
		FileAction::Info => info::info(app, id),
		FileAction::Share => phone::share(app, id),
		FileAction::CreateFolders => {
			if let Some(doc) = doc {
				let over = app.files.doc_mut(doc).and_then(|d| {
					d.saving = Some(app.ui.now);
					d.savers.push_back(None);
					d.save_failed = None;
					d.over.take()
				});
				app.files.client.save_creating(doc, None, over);
			}
		},
	}
	app.render();
}

/// Block `id`'s menu at viewport (`x`, `y`) for what was under the pointer
/// (`at`), as the house popover ([`super::menus`]).
///
/// The `⋯` menu, the encoding and line-ending menus (the `⋯` button and the
/// encoding chip toggle theirs), the block's menu ([`block_items`]), a
/// folder crumb's ([`folder_items`]), or the content's context menu: the
/// edit actions that apply there, then the file's.
pub fn menu(app: &mut Tern, id: u64, x: f32, y: f32, at: &MenuContext) {
	use stencil_editor::{ContextCommand as C, encoding_entries, line_ending_entries};
	use stencil_tern_icons::Icon;

	use super::{commands::Command, menus::item};
	if app.session.focus_id() != Some(id) {
		app.session.focus(id);
		app.render();
	}
	let text = app.files.doc_of_block(id).and_then(|d| d.text.clone());
	let stored = text.as_ref().map(|t| t.borrow().meta.stored);
	// Edit action `what` on the view, with the chord `keys` spelled as
	// keybinds spell it (empty: none).
	let edit = |label: &str, icon: Icon, keys: &str, what: C| {
		let row = MenuItem::new(label)
			.lead(icon)
			.on_click(move |app: &mut Tern| {
				stencil_editor::context_command(app, id, what);
				app.render();
			});
		if keys.is_empty() {
			row
		} else {
			row.sub(super::menus::spelled(keys))
		}
	};
	let (mut items, invoker) = match at {
		MenuContext::More { invoker } => {
			let entries = app
				.stage
				.file(id)
				.map(|v| v.more_entries(text.as_ref().map(|t| t.borrow()).as_deref()));
			let mut items = entry_items(id, entries.unwrap_or_default());
			let file = app
				.session
				.pane(id)
				.and_then(Pane::file)
				.map(|b| b.file.clone());
			if let Some(file) = file {
				let openers = opener_items(app, &file);
				if !openers.is_empty() {
					items.push(MenuItem::separator());
					items.extend(openers);
				}
			}
			(items, *invoker)
		},
		MenuContext::Encoding { invoker } => {
			(entry_items(id, encoding_entries(stored.map(|m| m.encoding))), *invoker)
		},
		MenuContext::LineEndings => {
			(entry_items(id, line_ending_entries(stored.map(|m| m.eol))), None)
		},
		MenuContext::Text { selection, target, read_only, block, diagram } => {
			let mut items = Vec::new();
			if *selection && !*read_only {
				items.push(edit("Cut", Icon::Scissors, "cmd+x", C::Cut));
			}
			if *selection || *block {
				items.push(edit("Copy", Command::Copy.icon(), "cmd+c", C::Copy));
			}
			if *diagram {
				items.push(edit("Copy Image", Icon::Image, "", C::CopyImage));
				items.push(edit("Copy Mermaid Source", Icon::Copy, "", C::CopySource));
			}
			if !*read_only {
				items.push(edit("Paste", Command::Paste.icon(), "cmd+v", C::Paste));
			}
			items.push(edit("Select All", Icon::Selection, "cmd+a", C::SelectAll));
			items.push(MenuItem::separator());
			if *selection {
				items.push(edit("Use Selection for Find", Icon::Search, "cmd+e", C::FindSelection));
				if send::snippet(app, id).is_some() {
					items.push(item(Command::SendSelectionToAgent));
				}
			}
			items.push(item(Command::GoToLine));
			if let Some(target) = target.clone() {
				let (label, icon) = if matches!(target, OpenTarget::Url(_)) {
					("Open Link", Icon::Link)
				} else {
					("Open", Icon::Open)
				};
				items.push(
					MenuItem::new(label)
						.lead(icon)
						.on_click(move |app: &mut Tern| {
							CodeHost::open(app, id, &target, Modifiers::default());
							app.render();
						}),
				);
			}
			(items, None)
		},
		MenuContext::Hex { selection } => {
			let mut items = Vec::new();
			if *selection {
				items.push(edit("Copy", Command::Copy.icon(), "cmd+c", C::Copy));
			}
			items.push(edit("Select All", Icon::Selection, "cmd+a", C::SelectAll));
			items.push(item(Command::GoToLine));
			(items, None)
		},
		MenuContext::Image { pixel } => {
			let mut items = vec![edit("Copy Image", Icon::Copy, "cmd+c", C::CopyImage)];
			if pixel.is_some() {
				items.push(edit("Copy Color", Icon::Image, "shift+cmd+c", C::CopyColor));
			}
			items.push(item(Command::SaveAs));
			(items, None)
		},
		MenuContext::Block => (block_items(app, id), None),
		MenuContext::Folder(i) => (folder_items(app, id, *i), None),
	};
	let context =
		matches!(at, MenuContext::Text { .. } | MenuContext::Hex { .. } | MenuContext::Image { .. });
	if context {
		items.extend([
			MenuItem::separator(),
			item(Command::CopyFilePath),
			item(Command::RevealFile),
			item(Command::OpenFileOutside),
			MenuItem::separator(),
			item(Command::ClosePane),
		]);
	}
	match invoker {
		Some(invoker) => {
			super::menus::toggle_at(app, invoker, x, y, items);
		},
		None => {
			super::menus::open_at(app, x, y, items);
		},
	}
}

/// File block `id`'s own menu, from its header or its toolbar (VS Code's
/// editor title menu): save, the file's paths, where else to see or open
/// it, keeping a preview, the pane's moves, close. A note, which has no
/// file, skips the paths and places.
fn block_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	use stencil_tern_icons::Icon;

	use super::{commands::Command, menus::item};
	let Some(block) = app.session.pane(id).and_then(Pane::file) else {
		return Vec::new();
	};
	let (file, preview) = (&block.file, block.preview);
	let mut items = vec![item(Command::Save), item(Command::SaveAs), MenuItem::separator()];
	if !file.is_note() {
		let local = crate::session::hosts::on_this_machine(file.host);
		items.extend([
			action_item(id, "Copy Path", Icon::Copy, FileAction::CopyPath),
			action_item(id, "Copy Relative Path", Icon::Copy, FileAction::CopyRelativePath),
			MenuItem::separator(),
		]);
		if local {
			items.push(action_item(id, stencil_platform::REVEAL, Icon::FolderGo, FileAction::Reveal));
		}
		items.push(
			MenuItem::new("Reveal in Files")
				.lead(Command::RevealActiveFile.icon())
				.sub(super::menus::keycaps(Command::RevealActiveFile))
				.on_click(|app: &mut Tern| Command::RevealActiveFile.run(app)),
		);
		if local || OPENS_COPIES {
			items.push(action_item(id, "Open in Default App", Icon::Open, FileAction::OpenOutside));
		}
		items.extend(
			opener_items(app, file)
				.into_iter()
				.map(|row| row.lead(Icon::Puzzle)),
		);
		items.push(MenuItem::separator());
	}
	if preview {
		items.extend([
			MenuItem::new("Keep Open")
				.lead(Icon::Pin)
				.on_click(move |app: &mut Tern| {
					app.session.pin(id);
					app.render();
				}),
			MenuItem::separator(),
		]);
	}
	items.extend([Command::SplitDown, Command::MovePaneToTab, Command::ParkPane].map(item));
	items.extend([MenuItem::separator(), item(Command::ClosePane)]);
	items
}

/// The menu of folder crumb `i` of file block `id`'s location (as a folder
/// in an IDE's navigation bar or Finder's path bar): a shell there, the
/// folder's paths, where else to see it.
fn folder_items(app: &mut Tern, id: u64, i: usize) -> Vec<MenuItem<Tern>> {
	use stencil_tern_icons::Icon;

	use super::commands::Command;
	let Some(file) = app
		.session
		.pane(id)
		.and_then(Pane::file)
		.map(|b| b.file.clone())
	else {
		return Vec::new();
	};
	let Some(dir) = app.crumbs.trail(&file).into_iter().nth(i).map(|s| s.path) else {
		return Vec::new();
	};
	let copy = |label: &str, text: String| {
		MenuItem::new(label)
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| copy_text(app, &text))
	};
	let mut items = Vec::new();
	// A shell starts on the current space's host, which knows no remote
	// `~` spelling.
	if file.host == app.session.current_host() && dir.is_absolute() {
		let (tab, split) = (dir.clone(), dir.clone());
		items.extend([
			MenuItem::new("New Tab Here")
				.lead(Command::NewTab.icon())
				.on_click(move |app: &mut Tern| {
					app.session.new_tab_in(tab.clone());
					app.render();
				}),
			MenuItem::new("Split Here")
				.lead(Icon::Split)
				.on_click(move |app: &mut Tern| {
					app.session
						.split_in(crate::layout::Axis::Row, split.clone());
					app.render();
				}),
			MenuItem::separator(),
		]);
	}
	items.push(copy("Copy Path", dir.to_string_lossy().into_owned()));
	if let Ok(rel) = dir.strip_prefix(relative_base(app, &file))
		&& !rel.is_empty()
	{
		items.push(copy("Copy Relative Path", rel.to_string_lossy().into_owned()));
	}
	items.push(MenuItem::separator());
	if crate::session::hosts::on_this_machine(file.host) {
		let shown = dir.clone();
		items.push(
			MenuItem::new(stencil_platform::REVEAL)
				.lead(Icon::FolderGo)
				.on_click(move |app: &mut Tern| app.system.reveal_path(shown.clone())),
		);
	}
	let folder = FileRef { host: file.host, path: dir };
	items.push(
		MenuItem::new("Reveal in Files")
			.lead(Command::RevealActiveFile.icon())
			.on_click(move |app: &mut Tern| super::files::open_dir(app, &folder)),
	);
	items
}

/// Row `label` with icon `icon` running file action `what` on block `id`,
/// with the keys of the command doing the same ([`command_of`]).
fn action_item(
	id: u64,
	label: &str,
	icon: stencil_tern_icons::Icon,
	what: FileAction,
) -> MenuItem<Tern> {
	let row = MenuItem::new(label)
		.lead(icon)
		.on_click(move |app: &mut Tern| action(app, id, what));
	match command_of(what) {
		Some(command) => row.sub(super::menus::keycaps(command)),
		None => row,
	}
}

/// "Open with <title>" rows for `file`, one per plugin block type opening
/// it ([`openers`]).
fn opener_items(app: &Tern, file: &FileRef) -> Vec<MenuItem<Tern>> {
	openers(app, file)
		.into_iter()
		.enumerate()
		.map(|(i, (_, title))| {
			let file = file.clone();
			MenuItem::new(format!("Open with {title}"))
				.on_click(move |app: &mut Tern| open_with(app, &file, i))
		})
		.collect()
}

/// What Copy Relative Path copies `file`'s paths relative to: the focused
/// shell's directory, else the file's checkout, else its folder.
fn relative_base(app: &Tern, file: &FileRef) -> PathBuf {
	app.session
		.focused()
		.filter(|p| p.file().is_none())
		.map(|p| p.dir.path.clone())
		.or_else(|| crate::gitinfo::root_of(&file.path))
		.unwrap_or_else(|| file.dir())
}

/// The rows of the editor's menu `entries` for block `id`: each runs its
/// [`FileAction`] and shows the keys of the command doing the same
/// ([`command_of`]).
fn entry_items(id: u64, entries: Vec<stencil_editor::MenuEntry>) -> Vec<MenuItem<Tern>> {
	entries
		.into_iter()
		.map(|e| {
			let Some(what) = e.action else {
				return if e.is_separator() {
					MenuItem::separator()
				} else {
					MenuItem::submenu(e.label, entry_items(id, e.sub))
				};
			};
			let mut row = MenuItem::new(e.label)
				.disabled(!e.enabled)
				.on_click(move |app: &mut Tern| action(app, id, what));
			if let Some(command) = command_of(what) {
				row = row.sub(super::menus::keycaps(command));
			}
			if e.radio {
				row.radio(e.checked)
			} else if e.checked {
				row.checked(true)
			} else {
				row
			}
		})
		.collect()
}

/// The command doing what `⋯` menu action `what` does, whose keys its row
/// shows.
const fn command_of(what: FileAction) -> Option<super::commands::Command> {
	use super::commands::Command;
	Some(match what {
		FileAction::Save => Command::Save,
		FileAction::SaveAs => Command::SaveAs,
		FileAction::Revert => Command::Revert,
		FileAction::ToggleWrap => Command::ToggleWrap,
		FileAction::Reveal => Command::RevealFile,
		FileAction::OpenOutside => Command::OpenFileOutside,
		FileAction::CopyPath => Command::CopyFilePath,
		_ => return None,
	})
}

/// The plugin block types that open `file` ("Open with <title>"), as
/// (kind, title): those of the Ready plugins on its host whose `files`
/// globs match its name. None for a file on a host other than the current
/// space's, where the block would start.
pub(super) fn openers(app: &Tern, file: &FileRef) -> Vec<(String, String)> {
	if file.host != app.session.current_host() {
		return Vec::new();
	}
	let Some(name) = file.path.file_name().map(|n| n.to_string_lossy()) else {
		return Vec::new();
	};
	app.session.host(file.host).map_or_default(|h| {
		h.plugins
			.catalog
			.openers(&name)
			.into_iter()
			.map(|(entry, block)| (format!("{}.{}", entry.id, block.id), block.title.clone()))
			.collect()
	})
}

/// Opens `file` in its `i`th [`openers`] block type, beside the focused
/// pane in the file's folder (a menu's "Open with <title>").
pub(super) fn open_with(app: &mut Tern, file: &FileRef, i: usize) {
	let Some((kind, _)) = openers(app, file).into_iter().nth(i) else {
		return;
	};
	let path = file.path.to_string_lossy().into_owned();
	let dir = file.path.parent().map(Path::to_path_buf);
	app.session
		.new_plugin_block(file.host, &kind, vec![path], dir, Where::Beside);
	app.render();
}

/// Runs a file-block command on the focused file block.
pub fn command(app: &mut Tern, command: super::commands::Command) {
	use super::commands::Command;
	let Some(id) = focused(app) else {
		return;
	};
	match command {
		Command::Save => save(app, id),
		Command::SaveAs => action(app, id, FileAction::SaveAs),
		Command::Revert => action(app, id, FileAction::Revert),
		Command::BrowseFolder => {
			if let Some(name) = app.stage.file(id).and_then(|v| v.crumb(Crumb::File)) {
				super::crumbs::open(app, id, Crumb::File, name);
			}
		},
		Command::RevealFile => action(app, id, FileAction::Reveal),
		Command::OpenFileOutside => action(app, id, FileAction::OpenOutside),
		Command::CopyFilePath => action(app, id, FileAction::CopyPath),
		Command::ToggleWrap => toggle_wrap(app, id),
		Command::NextChange | Command::PrevChange => {
			stencil_editor::file::step_change(app, id, command == Command::PrevChange);
		},
		Command::FoldAll | Command::UnfoldAll => {
			let chord = if command == Command::FoldAll {
				stencil_code::keys::Chord::FoldAll
			} else {
				stencil_code::keys::Chord::UnfoldAll
			};
			stencil_code::run_chord(app, id, 0, chord);
		},
		Command::ToggleSource => {
			let mode = app.session.pane(id).and_then(Pane::file).map(|b| b.mode);
			let next = match mode {
				Some(Mode::Rendered) => Mode::Source,
				Some(Mode::Source) => Mode::Rendered,
				_ => return,
			};
			EditorHost::mode(app, id, next);
		},
		Command::GoToLine => {
			if let Some(view) = app.stage.file(id) {
				view.focus_goto(&mut app.ui);
			}
		},
		Command::FocusAddress => {
			if let Some(view) = app.stage.file(id) {
				view.focus_location(&mut app.ui);
			}
		},
		Command::ReopenWithEncoding | Command::LineEndings => {
			// Under the toolbar's right end, where the ⋯ button opens.
			if let Some(bar) = app.stage.file(id).map(stencil_editor::FileView::toolbar) {
				let r = app.ui.rect(bar);
				let at = if command == Command::LineEndings {
					MenuContext::LineEndings
				} else {
					MenuContext::Encoding { invoker: None }
				};
				menu(app, id, r.x + r.w - 8.0, r.y + r.h, &at);
			}
		},
		_ => {},
	}
	app.render();
}

/// Whether block `id` shows git changes (the change navigation applies).
pub fn has_changes(app: &Tern, id: u64) -> bool {
	app.stage
		.file(id)
		.is_some_and(|v| v.git_changes().is_some())
}

/// Puts `text` on the clipboard with the copy feedback.
fn copy_text(app: &mut Tern, text: &str) {
	app.ui.copy(text.to_owned());
	stencil_kit::toast(&mut app.ui, "Copied", text);
}

/// Turns soft wrap on or off for block `id`'s kind (code or prose) and
/// saves it; every text view follows.
pub fn toggle_wrap(app: &mut Tern, id: u64) {
	let Some(kind) = app.session.pane(id).and_then(Pane::file).map(|b| b.kind) else {
		return;
	};
	let prose = matches!(kind, Kind::Markdown)
		|| is_prose(
			app.session
				.pane(id)
				.and_then(Pane::file)
				.map(|b| b.file.path.as_path()),
		);
	let files = &mut app.session.settings.files;
	if prose {
		files.wrap_prose = !files.wrap_prose;
	} else {
		files.wrap_code = !files.wrap_code;
	}
	app.session.save_settings();
}

/// Whether a path names prose (plain text wraps like Markdown).
fn is_prose(path: Option<&Path>) -> bool {
	path.is_some_and(|p| {
		p.extension()
			.is_none_or(|e| e.eq_ignore_ascii_case("txt") || e.eq_ignore_ascii_case("text"))
	})
}

/// Whether block `id` wraps lines (its kind's setting).
pub fn wraps(app: &Tern, id: u64) -> bool {
	app.session
		.pane(id)
		.and_then(Pane::file)
		.is_some_and(|block| wraps_block(&app.session.settings, block))
}

/// Whether `block` wraps lines (its kind's setting).
fn wraps_block(settings: &crate::settings::Settings, block: &crate::session::FileBlock) -> bool {
	let files = &settings.files;
	if block.kind == Kind::Markdown || is_prose(Some(&block.file.path)) {
		files.wrap_prose
	} else {
		files.wrap_code
	}
}

/// Opens the disk version beside the buffer, hunk by hunk: fetches the
/// file's bytes, then decodes them in the buffer's encoding.
fn compare(app: &mut Tern, id: u64) {
	let Some(file) = app
		.session
		.pane(id)
		.and_then(Pane::file)
		.map(|b| b.file.clone())
	else {
		return;
	};
	let ticket = app.files.client.bytes(&file, 0..u64::MAX);
	app.files
		.fetches
		.push(Fetch { ticket, what: Fetching::Disk(id), bytes: Vec::new(), size: 0 });
}

/// The file name Save As offers for a note called `title`: the title
/// without characters file systems refuse, as Markdown.
fn note_file_name(title: &str) -> String {
	let name: String = title
		.chars()
		.map(|c| {
			if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
				'-'
			} else {
				c
			}
		})
		.collect();
	let name = name.trim().trim_start_matches('.');
	format!("{}.md", if name.is_empty() { "Note" } else { name })
}

/// The path (percent-decoded) and line/column a `file://host/path` URL
/// clicked in a pane on `host` names (`#L12`, `#L12C4` or `#12` fragments
/// give the line); `None` for other URLs.
///
/// The link resolves on `host`, the host of the pane that printed it, so the
/// URL's host part (`ls --hyperlink` writes its machine's name) is dropped,
/// except in a Windows client's own panes, where another machine's name is
/// a UNC server: `file://server/share/a.txt` is `\\server\share\a.txt`, and
/// a Linux path (`file:///home/me/a.txt`, from a program in WSL) is the WSL
/// file system's ([`crate::pathlink::wsl`]). A drive path keeps its drive
/// on a Windows client and in any other host's pane, which may run Windows.
pub fn file_url(
	url: &str,
	host: crate::session::hosts::HostId,
) -> Option<(PathBuf, Option<u32>, Option<u32>)> {
	let here = crate::session::hosts::on_this_machine(host);
	let shares = cfg!(windows) && here;
	let (path, line, col) = file_url_text(url, cfg!(windows) || !here, |server| {
		shares && !crate::session::hosts::names_this_machine(server)
	})?;
	#[cfg(windows)]
	if shares && let Some(native) = crate::pathlink::wsl(Path::new(&path)) {
		return Some((native, line, col));
	}
	Some((PathBuf::from(path), line, col))
}

/// [`file_url`]'s path as text, by Windows' rules when `windows`:
/// a drive path is RFC 8089's `file:///C:/x` or, as tools also write it, a
/// drive where the host goes (`file://C:/x`; eza's `file://C:\x`), with `\`
/// and `/` alike. Taken for a host, that drive would be dropped and the rest
/// opened as a new file on the current drive.
///
/// Any other authority (`file://server/share/a.txt`) is a UNC path's server
/// (`\\server\share\a.txt`, RFC 8089's UNC form) when `windows` and
/// `server(authority)` say so; otherwise, like `localhost`, it names the
/// machine the path is on and is dropped.
fn file_url_text(
	url: &str,
	windows: bool,
	server: impl FnOnce(&str) -> bool,
) -> Option<(String, Option<u32>, Option<u32>)> {
	let rest = url.strip_prefix("file://")?;
	let (rest, fragment) = rest
		.split_once('#')
		.map_or((rest, None), |(r, f)| (r, Some(f)));
	let bytes = rest.as_bytes();
	let drive = windows
		&& bytes.len() >= 2
		&& bytes[0].is_ascii_alphabetic()
		&& bytes[1] == b':'
		&& bytes.get(2).is_none_or(|&b| b == b'/' || b == b'\\');
	let (authority, path) = if drive {
		("", rest)
	} else {
		rest.split_at(rest.find('/')?)
	};
	let mut path = stencil_editor::file::percent_decode(path)?;
	if windows && stencil_editor::file::drive_path(&path).len() < path.len() {
		path.remove(0);
	} else if windows && !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
		let authority = stencil_editor::file::percent_decode(authority)?;
		if server(&authority) {
			path = format!(r"\\{authority}{}", path.replace('/', "\\"));
		}
	}
	let (line, col) = fragment.map_or_default(stencil_editor::file::fragment_position);
	Some((path, line, col))
}

/// The path, line and column the link `url` clicked in pane `id` names when it
/// is a path rather than a URL (see [`crate::pathlink::linked`]).
///
/// `~` is home, a relative path is under the pane's directory (the home folder
/// before the shell reports one). On another machine `~` stays as written:
/// the host's hub expands it. A WSL program's Linux path names the WSL file
/// system ([`crate::pathlink::resolve_in`]).
pub fn link_path(app: &Tern, id: u64, url: &str) -> Option<(PathBuf, Option<u32>, Option<u32>)> {
	let (written, line, col) = crate::pathlink::linked(url)?;
	let host = crate::session::hosts::host_of(id);
	let home = if crate::session::hosts::on_this_machine(host) {
		crate::session::home_dir()
	} else {
		PathBuf::from("~")
	};
	let cwd = app
		.session
		.pane(id)
		.map_or_else(|| home.clone(), |p| p.dir.path.clone());
	let mut path = PathBuf::new();
	crate::pathlink::resolve_in(&mut path, host, &written, &cwd, &home);
	Some((path, line, col))
}

/// `file`'s path as the session identifies it: absolute (relative paths
/// resolve against the focused pane's directory) and, on this machine,
/// canonical when it exists (symlinks and `..` resolved). A remote host's
/// path keeps its `~` (the host's hub expands it) and counts as absolute
/// when rooted: `/home/me` is not absolute to a Windows client.
pub(crate) fn resolve(app: &Tern, file: &FileRef) -> PathBuf {
	if file.is_note() {
		return file.path.clone();
	}
	resolve_at(file.host, &file.path, || {
		app.session
			.focused()
			.map_or_else(crate::session::home_dir, |p| p.dir.path.clone())
	})
}

/// `path` on `host` as the session identifies it, relative paths under
/// `base` (a pane's directory: [`resolve`], a surface's media node):
/// absolute and, on this machine, canonical when it exists.
pub(crate) fn resolve_at(
	host: crate::session::hosts::HostId,
	path: &Path,
	base: impl FnOnce() -> PathBuf,
) -> PathBuf {
	let path = anchored(host, path, base);
	if crate::session::hosts::on_this_machine(host) {
		#[cfg(not(target_arch = "wasm32"))]
		if let Ok(canonical) = dunce::canonicalize(&path) {
			return canonical;
		}
	}
	normalize(&path)
}

/// `path` on `host` made absolute (not folded): on this machine `~` is its
/// home; another machine's path keeps its `~` (the host's hub expands it)
/// and counts as absolute when rooted (`/home/me` is not absolute to a
/// Windows client), as a Windows drive or server path does on any machine
/// ([`crate::pathlink::windows_absolute`]: `C:\x` is not absolute to a Mac);
/// any other relative path is under `base`. On a Windows client a pane on
/// this machine may run a program in WSL: its Linux path, or a relative one
/// under its Linux directory, names the WSL file system
/// ([`crate::pathlink::wsl_at`]).
fn anchored(
	host: crate::session::hosts::HostId,
	path: &Path,
	base: impl FnOnce() -> PathBuf,
) -> PathBuf {
	let remote = !crate::session::hosts::on_this_machine(host);
	let path = if remote {
		path.to_path_buf()
	} else {
		expand_home(path)
	};
	if let Some(windows) = path.to_str().and_then(crate::pathlink::windows_absolute) {
		return PathBuf::from(windows);
	}
	if path.is_absolute() || remote && (path.has_root() || path.starts_with("~")) {
		return path;
	}
	let base = base();
	#[cfg(windows)]
	if !remote && let Some(native) = crate::pathlink::wsl_at(&path, &base) {
		return native;
	}
	base.join(path)
}

/// `~` and `~/…` expanded to this machine's home.
fn expand_home(path: &Path) -> PathBuf {
	match path.strip_prefix("~") {
		Ok(rest) => crate::session::home_dir().join(rest),
		Err(_) => path.to_path_buf(),
	}
}

/// `path` with `.` and `..` components folded (lexically: for files that
/// don't exist yet, or live on another host; a `..` above another host's
/// `~` stays for its hub, see [`crate::pathlink::up`]). On Windows a path
/// without a drive or UNC prefix is a remote host's POSIX path and keeps
/// `/` ([`fold_posix`]).
pub(crate) fn normalize(path: &Path) -> PathBuf {
	use std::path::Component;
	#[cfg(windows)]
	if !matches!(path.components().next(), Some(Component::Prefix(_))) {
		return PathBuf::from(fold_posix(&path.to_string_lossy()));
	}
	let mut out = PathBuf::new();
	for part in path.components() {
		match part {
			Component::CurDir => {},
			Component::ParentDir => crate::pathlink::up(&mut out),
			other => out.push(other),
		}
	}
	out
}

/// A remote host's POSIX path as a Windows client holds it, `.` and `..`
/// folded and spelled with `/`: `\` separates too (Windows' `PathBuf` joins
/// with it), a leading `/` and `~` stay, and so does a `..` above the `~`
/// (the host's hub expands it: `~/..` is its home's parent).
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows clients only; tested everywhere"))]
fn fold_posix(path: &str) -> String {
	let rooted = path.starts_with(['/', '\\']);
	let mut parts: Vec<&str> = Vec::new();
	for part in path.split(['/', '\\']) {
		match part {
			"" | "." => {},
			".."
				if parts
					.last()
					.is_some_and(|p| *p != ".." && (rooted || parts.len() > 1 || *p != "~")) =>
			{
				parts.pop();
			},
			".." if rooted => {},
			part => parts.push(part),
		}
	}
	let joined = parts.join("/");
	if rooted { format!("/{joined}") } else { joined }
}

impl CodeHost for Tern {
	fn code(&mut self, id: u64, slot: u32) -> Option<stencil_code::CodeMut<'_, Self>> {
		if super::sqlite::code_of(id).is_some() {
			return super::sqlite::code(self, id);
		}
		if super::notebook::code_of(id).is_some() {
			return super::notebook::code(self, id);
		}
		if slot != 0 {
			return None;
		}
		let EditorMut { ui, view, doc } = self.editor(id)?;
		let doc = doc?;
		Some(stencil_code::CodeMut { ui, view: view.code_mut()?, doc })
	}

	fn edited(&mut self, id: u64, tx: &Transaction) {
		if super::sqlite::code_of(id).is_some() {
			super::sqlite::edited(self, id, tx);
			return;
		}
		if super::notebook::code_of(id).is_some() {
			super::notebook::edited(self, id, tx);
			return;
		}
		let Some(doc) = self.files.doc_of_block(id).map(|d| d.id) else {
			return;
		};
		self.files.client.edit(doc, &tx.changes);
		// A note is never dirty (its hub saves it by itself).
		let dirty = self.files.client.dirty(doc);
		edited_for_auto_save(self, doc, dirty);
		let already = self
			.session
			.pane(id)
			.and_then(Pane::file)
			.is_some_and(|b| b.dirty == dirty && !(dirty && b.preview));
		// A note's first line names it: the header and tab follow as it is
		// typed.
		let title = |app: &Self| {
			app.session
				.pane(id)
				.and_then(Pane::file)
				.and_then(|b| b.title.clone())
		};
		let before = title(self);
		name_notes(self);
		let retitled = title(self) != before;
		if !already || retitled {
			mark_dirty(self, doc, dirty);
			self.render();
		} else {
			// Other blocks on the same document repaint; the header is as
			// it was.
			let others: Vec<u64> = self
				.files
				.blocks
				.iter()
				.filter(|s| s.doc == doc && s.id != id)
				.map(|s| s.id)
				.collect();
			let text = self.files.doc(doc).and_then(|d| d.text.clone());
			if let Some(text) = text {
				for other in others {
					if let Some(view) = self.stage.file_mut(other) {
						view.show(&mut self.ui, Some(&text.borrow()));
					}
				}
			}
		}
	}

	fn open(&mut self, id: u64, target: &OpenTarget, mods: Modifiers) {
		// A link in the peek opens as one in the block it peeks from.
		let id = if id == super::quicklook::BLOCK {
			super::quicklook::owner(self).unwrap_or(id)
		} else {
			id
		};
		match target {
			OpenTarget::Path { path, line, col, .. } if path.is_empty() => {
				if let Some(line) = line {
					goto(self, id, line.saturating_sub(1), col.unwrap_or(1).saturating_sub(1));
				}
			},
			OpenTarget::Path { path, line, col, fragment } => {
				let Some(file) = linked_file(self, id, path) else {
					return;
				};
				let how = if mods.alt {
					Where::Beside
				} else {
					Where::Replace(id)
				};
				let open = Open { file, line: *line, col: *col, how };
				let opened = open_from(self, open, plugins::Origin::Link);
				// A Markdown file scrolls to the heading its text names once
				// that arrives; a scene's viewpoint binds once its model view
				// parsed it.
				if let (Some(name), Some(block)) = (
					fragment,
					opened
						.block()
						.and_then(|b| self.session.pane_mut(b))
						.and_then(Pane::file_mut),
				) {
					if block.kind == Kind::Markdown {
						block.heading = Some(name.clone());
					} else {
						block.viewpoint = Some(name.clone());
					}
					self.render();
				}
			},
			OpenTarget::Url(url) => {
				if super::routed_link(self, id, url, mods) {
					return;
				}
				if mods.alt {
					self.session.focus(id);
					super::browser::open(self, url);
				} else {
					self.system.open_url(url.clone());
				}
			},
			OpenTarget::Anchor(anchor) => {
				let Self { ui, stage, files, .. } = self;
				if let (Some(view), Some(text)) =
					(stage.file_mut(id), files.doc_of_block(id).and_then(|d| d.text.clone()))
				{
					view.goto_anchor(ui, &text.borrow(), anchor);
				}
			},
		}
	}

	fn menu(&mut self, id: u64, x: f32, y: f32, at: MenuContext) {
		if super::surface_media::owns(id) {
			if let MenuContext::Image { pixel } = at {
				super::surface_media::menu(self, id, x, y, pixel.is_some());
			}
			return;
		}
		if super::sqlite::code_of(id).is_some() {
			super::sqlite::editor_menu(self, id, x, y, &at);
			return;
		}
		if super::notebook::code_of(id).is_some() {
			super::notebook::editor_menu(self, id, x, y, &at);
			return;
		}
		if id == super::lightbox::BLOCK {
			if let MenuContext::Image { pixel } = at {
				super::lightbox::menu(self, x, y, pixel.is_some());
			}
			return;
		}
		if super::git::editor::hosts(self, id) {
			super::git::editor::menu(self, id, x, y, at);
			return;
		}
		menu(self, id, x, y, &at);
	}

	fn keeps(&self, press: &KeyPress) -> bool {
		if super::git::editor::keeps(self, press) {
			return true;
		}
		if super::sqlite::keeps(self, press) {
			return true;
		}
		if super::notebook::keeps(self, press) {
			return true;
		}
		super::lightbox::keeps(self, &press.key, press.mods) || super::keys::kept_in_file(self, press)
	}

	fn chord(&self, press: &KeyPress) -> Option<stencil_code::keys::Chord> {
		super::keys::code_chord(self, press)
	}

	fn set_font_size(&mut self, id: u64, px: u16) {
		if super::git::editor::hosts(self, id) {
			super::git::diff::set_font_size(self, id, px);
			return;
		}
		if super::sqlite::code_of(id).is_some() {
			super::sqlite::set_font_size(self, id, px);
			return;
		}
		if super::notebook::code_of(id).is_some() {
			super::notebook::set_font_size(self, id, px);
			return;
		}
		self.session.zoom_font(px);
		self.render();
	}

	fn toggle_wrap(&mut self, id: u64) {
		EditorHost::action(self, id, FileAction::ToggleWrap);
	}

	fn selection_changed(&mut self, id: u64) {
		if super::git::editor::hosts(self, id) {
			super::git::editor::selection_changed(self, id);
			return;
		}
		if super::sqlite::code_of(id).is_some() {
			super::sqlite::selection_changed(self, id);
			return;
		}
		if super::notebook::code_of(id).is_some() {
			super::notebook::selection_changed(self, id);
			return;
		}
		super::stage::sync_heads(self);
		super::widgets::sync(self);
		record_soon(self);
	}

	fn stage(&mut self, id: u64, hunk: String) {
		if super::git::editor::hosts(self, id) {
			super::git::editor::stage(self, id, hunk);
			return;
		}
		let Some(doc) = self.files.block(id).map(|s| s.doc) else {
			return;
		};
		self.files.client.stage(doc, hunk);
		if let Some(d) = self.files.doc_mut(doc) {
			d.staging += 1;
		}
	}

	fn peek(&mut self, id: u64, target: &OpenTarget, at: stencil_ui::gfx::Rect) -> bool {
		if id == super::quicklook::BLOCK {
			return false;
		}
		// On the phone a long press on a path lifts Quick Look with its menu.
		if super::phone::on(self)
			&& let OpenTarget::Path { path, line, .. } = target
			&& !path.is_empty()
			&& let Some(file) = linked_file(self, id, path)
		{
			return quick_look(self, file, *line, at, None);
		}
		super::quicklook::open(self, id, target, at)
	}

	fn code_exit(&mut self, id: u64, _slot: u32, exit: stencil_code::Exit) {
		if super::notebook::code_of(id).is_some() {
			super::notebook::code_exit(self, id, exit);
		}
	}

	fn feel(&mut self, feel: stencil_code::Feel) {
		use super::touch::Haptic;
		let h = match feel {
			stencil_code::Feel::Selection => Haptic::Selection,
			stencil_code::Feel::Light => Haptic::Light,
			stencil_code::Feel::Medium => Haptic::Medium,
			stencil_code::Feel::Success => Haptic::Success,
			stencil_code::Feel::Warning => Haptic::Warning,
			stencil_code::Feel::Error => Haptic::Error,
		};
		super::touch::haptic(self, h);
	}

	fn undoable(&mut self, id: u64, slot: u32, what: stencil_code::Undoable) {
		undo::offer(self, id, slot, what);
	}

	fn refused(&mut self, id: u64) {
		if super::git::editor::hosts(self, id) {
			super::git::editor::refused(self, id);
			return;
		}
		if super::sqlite::code_of(id).is_some() {
			super::sqlite::refused(self, id);
			return;
		}
		if super::notebook::code_of(id).is_some() {
			return;
		}
		if let Some(view) = self.stage.file(id) {
			view.flash_lock(&mut self.ui);
		}
		if self.files.told.contains(&id) {
			return;
		}
		self.files.told.push(id);
		let Some(name) = self
			.session
			.pane(id)
			.and_then(Pane::file)
			.map(|b| b.file.name().to_owned())
		else {
			return;
		};
		stencil_kit::toast_level(
			&mut self.ui,
			stencil_kit::ToastLevel::Info,
			&format!("{name} is read-only"),
			"Save As… to keep changes  ⌥⇧⌘S",
		);
	}
}

impl EditorHost for Tern {
	const VIEWS_DIAGRAMS: bool = true;

	fn editor(&mut self, id: u64) -> Option<EditorMut<'_, Self>> {
		if id == super::quicklook::BLOCK {
			return super::quicklook::editor(self);
		}
		if super::git::editor::hosts(self, id) {
			return super::git::editor::editor(self, id);
		}
		let Self { ui, stage, files, .. } = self;
		let view = stage.file_mut(id)?;
		let doc = files
			.doc_of_block(id)
			.and_then(|d| d.text.as_ref())
			.map(|t| DocMut::from(t.borrow_mut()));
		Some(EditorMut { ui, view, doc })
	}

	fn save(&mut self, id: u64, req: SaveRequest) {
		let Some(block) = self.session.pane(id).and_then(Pane::file).cloned() else {
			return;
		};
		let Some(doc) = self.files.doc_of_block(id).map(|d| d.id) else {
			return;
		};
		if req.ask
			|| req.as_path.is_none()
				&& self
					.files
					.doc_mut(doc)
					.is_some_and(|d| d.new_file && d.file.path.is_empty())
		{
			if crate::session::hosts::on_this_machine(block.file.host) {
				let dialog = SaveDialog {
					title:       Some(String::from("Save As")),
					message:     None,
					button:      Some(String::from("Save")),
					directory:   Some(if block.is_note() {
						crate::session::home_dir()
					} else {
						block.file.dir()
					}),
					name:        Some(if block.is_note() {
						note_file_name(block.name())
					} else {
						block.file.name().to_owned()
					}),
					filters:     Vec::new(),
					show_hidden: false,
				};
				self.files.asking.push(id);
				self
					.system
					.save_dialog_then(dialog, move |app: &mut Self, result| {
						answer(app, Ask::SaveAs(id), &result);
					});
			} else if let Some(view) = self.stage.file(id) {
				// No native dialog browses another host: the location
				// field takes the new path.
				view.focus_location(&mut self.ui);
			}
			return;
		}
		let now = self.ui.now;
		let over = self.files.doc_mut(doc).and_then(|d| {
			d.saving = Some(now);
			d.savers.push_back(None);
			d.save_failed = None;
			d.over.take()
		});
		self.files.client.save(doc, req.as_path, over);
	}

	fn mode(&mut self, id: u64, mode: Mode) {
		if mode == Mode::Table {
			if super::phone::on(self) {
				record::table_mode(self, id);
			} else {
				show_table(self, id);
			}
			return;
		}
		self.session.set_file_mode(id, mode);
		self.render();
	}

	fn mode_keys() -> String {
		super::keymap::shown_label(&super::keymap::Action::Run(
			super::commands::Command::ToggleSource,
		))
	}

	fn action(&mut self, id: u64, what: FileAction) {
		if id == super::quicklook::BLOCK {
			super::quicklook::action(self, what);
			return;
		}
		if super::git::editor::hosts(self, id) {
			super::git::editor::action(self, id, what);
			return;
		}
		action(self, id, what);
	}

	fn waker(&self) -> stencil_thread::Wake {
		self.files.waker.clone()
	}

	fn asset(&mut self, id: u64, path: &str) {
		if id == super::lightbox::MODEL {
			super::lightbox::asset(self, path);
			return;
		}
		if super::surface_media::owns(id) {
			super::surface_media::asset(self, id, path);
			return;
		}
		// A web image downloads, whichever host the file is on.
		if web::is_web(path) {
			web::start(self, id, path);
			return;
		}
		if super::git::diff::media::owner(id).is_some() && super::git::editor::hosts(self, id) {
			super::git::diff::media::asset(self, id, path);
			return;
		}
		let base = if id == super::quicklook::BLOCK {
			super::quicklook::file(self)
		} else {
			self
				.session
				.pane(id)
				.and_then(Pane::file)
				.map(|b| b.file.clone())
		};
		let Some(base) = base else {
			return;
		};
		// A local image's `?query` and `#fragment` (GitHub's
		// `#gh-dark-mode-only`) name no part of its file; its `%XX` escapes
		// are its name's.
		let name = path.split(['#', '?']).next().unwrap_or(path);
		let name = stencil_editor::file::percent_decode(name).unwrap_or_else(|| name.to_owned());
		let file = FileRef { host: base.host, path: normalize(&asset_path(&base, &name)) };
		fetch_asset(self, id, &file, path);
	}

	fn view_diagram(&mut self, _id: u64, source: &str) {
		super::lightbox::open_diagram(self, source);
	}

	fn view_image(&mut self, id: u64) -> bool {
		super::surface_media::owns(id) && super::surface_media::expand(self, id)
	}

	fn paste_image(&mut self, id: u64) -> bool {
		let Some(image) = self.files.pasted.take() else {
			return false;
		};
		#[cfg(not(target_arch = "wasm32"))]
		{
			let Some(name) = save_pasted(self, id, &image) else {
				stencil_kit::toast(&mut self.ui, "The pasted image can't be saved here", "");
				return false;
			};
			let tx = self.editor(id).and_then(|EditorMut { ui, view, doc }| {
				let mut doc = doc?;
				view.markdown_mut()?.insert_image(ui, &mut doc, &name)
			});
			if let Some(tx) = tx {
				self.edited(id, &tx);
				self.selection_changed(id);
			}
			true
		}
		#[cfg(target_arch = "wasm32")]
		{
			let _ = (id, image);
			false
		}
	}

	fn link_path(&self, id: u64, path: &Path) -> Option<String> {
		let block = self.session.pane(id).and_then(Pane::file)?;
		if block.is_note() || !crate::session::hosts::on_this_machine(block.file.host) {
			return None;
		}
		relative_link(&block.file.dir(), path)
	}

	fn popup(
		&mut self,
		_id: u64,
		x: f32,
		y: f32,
		invoker: NodeId,
		items: Vec<MenuItem<Self>>,
	) -> Option<MenuHandle> {
		super::menus::toggle_at(self, invoker, x, y, items)
	}

	fn record(&mut self, id: u64, record: usize) {
		record::open(self, id, record);
	}

	fn crumb(&mut self, id: u64, at: Crumb, crumb: NodeId) {
		super::crumbs::open(self, id, at, crumb);
	}

	fn history(&mut self, id: u64, forward: bool) -> bool {
		let went = self.session.file_history(id, forward);
		if went {
			self.render();
		}
		went
	}

	fn markdown_chord(&self, press: &KeyPress) -> Option<stencil_editor::markdown::keys::Chord> {
		super::keys::markdown_chord(self, press)
	}

	/// Auto-save on focus change: focus went somewhere outside block `id`.
	fn focus_left(&mut self, id: u64) {
		phone::keyboard_moved(self);
		if self.session.settings.files.auto_save != AutoSave::OnFocusChange
			|| self
				.stage
				.file(id)
				.is_some_and(|v| v.contains_focus(&self.ui))
		{
			return;
		}
		if let Some(doc) = self.files.doc_of_block(id).map(|d| d.id) {
			auto_save(self, doc);
		}
	}

	/// A notebook's cell editor makes its cell the selection; which pane
	/// has focus the stage's pane listeners decide, as for every block.
	fn activate(&mut self, id: u64) {
		phone::keyboard_moved(self);
		super::notebook::activate(self, id);
	}

	fn media(&mut self, id: u64) -> Option<stencil_editor::MediaMut<'_, Self>> {
		if id == super::lightbox::MODEL {
			return super::lightbox::media(self);
		}
		if super::surface_media::owns(id) {
			return super::surface_media::media(self, id);
		}
		if super::git::diff::media::owner(id).is_some() && super::git::editor::hosts(self, id) {
			return super::git::diff::media::media(self, id);
		}
		let EditorMut { ui, view, .. } = self.editor(id)?;
		Some(stencil_editor::MediaMut { ui, view: view.media_mut() })
	}

	fn image(&mut self, id: u64) -> Option<stencil_editor::ImageMut<'_, Self>> {
		if id == super::lightbox::BLOCK {
			return super::lightbox::image(self);
		}
		if super::surface_media::owns(id) {
			return super::surface_media::image(self, id);
		}
		if super::git::editor::hosts(self, id) {
			return super::git::diff::media::image(self, id);
		}
		if super::sqlite::code_of(id).is_some() {
			return super::sqlite::image(self, id);
		}
		let EditorMut { ui, view, .. } = self.editor(id)?;
		Some(stencil_editor::ImageMut { ui, view: view.image_mut()? })
	}

	fn copy_image(&mut self, _id: u64, image: &stencil_image::Bitmap) {
		self.system.set_clipboard(stencil_window::ClipboardData {
			image: Some(stencil_window::Image {
				width:    image.width,
				height:   image.height,
				scale:    1.0,
				pixels:   Arc::from(image.pixels.as_slice()),
				template: false,
			}),
			..stencil_window::ClipboardData::default()
		});
	}

	fn request_paste(&mut self, _id: u64) {
		// The window reads the clipboard and pastes into the focused view.
		self.paste = Some(super::Paste::Text);
	}
}

#[cfg(all(test, unix))]
mod tests {
	use std::{
		thread,
		time::{Duration, Instant},
	};

	use super::*;
	use crate::{
		daemon::client::Update,
		session::{Session, hosts::LOCAL},
		settings::Settings,
	};

	#[test]
	fn rooted_markdown_images_resolve_from_the_repository_root() {
		let tmp = tempfile::tempdir().expect("a temporary folder");
		let repo = tmp.path().join("repo");
		std::fs::create_dir_all(repo.join(".git")).expect("a repository");
		std::fs::create_dir_all(repo.join("docs")).expect("a folder in it");
		let readme = FileRef { host: LOCAL, path: repo.join("docs/README.md") };
		assert_eq!(asset_path(&readme, "/img/a.png"), repo.join("img/a.png"));
		assert_eq!(asset_path(&readme, "b.png"), repo.join("docs/b.png"));
		let outside = FileRef { host: LOCAL, path: tmp.path().join("notes.md") };
		assert_eq!(asset_path(&outside, "/img/a.png"), PathBuf::from("/img/a.png"));
	}

	#[test]
	fn cpu_profiles_open_as_profiles_and_source_opens_as_a_file() {
		let dir = tempfile::tempdir().expect("tmp");
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, dir.path().to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		let path = dir.path().join("capture.CPUPROFILE");
		let file = FileRef::local(&path);
		let id = open(&mut app, Open::new(file.clone(), Where::Tab)).expect("profile");
		assert_eq!(
			app.session
				.pane(id)
				.and_then(Pane::profile)
				.map(|b| &b.path),
			Some(&path)
		);
		let source = open_source(&mut app, Open::new(file, Where::Tab)).expect("source");
		assert!(app.session.pane(source).and_then(Pane::file).is_some());
		assert_ne!(source, id);
		assert!(
			associations()
				.file_types
				.iter()
				.any(|f| f.extensions.iter().any(|e| e == "cpuprofile"))
		);
	}

	#[test]
	fn a_local_page_from_the_files_pane_opens_in_a_browser_block() {
		let dir = tempfile::tempdir().expect("tmp");
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, dir.path().to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		// Opens resolve this machine's paths to canonical ones (macOS's
		// `/var` is `/private/var`).
		let path = dir.path().canonicalize().expect("dir").join("index.html");
		std::fs::write(&path, "<h1>hi</h1>").expect("write");
		let url = stencil_os::path::file_url(&path).expect("url");
		let file = FileRef::local(&path);
		let page = open_from(&mut app, Open::new(file.clone(), Where::Tab), plugins::Origin::Files)
			.block()
			.expect("page");
		assert_eq!(app.session.browser_showing(&url), Some(page));
		assert!(app.session.pane(page).and_then(Pane::file).is_none());
		// A line asks for the source.
		let mut source = Open::new(file, Where::Tab);
		source.line = Some(1);
		let source = open_from(&mut app, source, plugins::Origin::Files)
			.block()
			.expect("source");
		assert!(app.session.pane(source).and_then(Pane::file).is_some());
	}

	/// A file dropped on a document links relative to the document's folder
	/// when they share more than the root.
	#[test]
	fn dropped_files_link_relative_to_the_document() {
		let dir = Path::new("/Users/me/notes");
		let link = |p: &str| relative_link(dir, Path::new(p));
		assert_eq!(link("/Users/me/notes/img/cat photo.png").as_deref(), Some("img/cat photo.png"));
		assert_eq!(link("/Users/me/Desktop/a.pdf").as_deref(), Some("../Desktop/a.pdf"));
		assert_eq!(link("/Users/you/a.pdf").as_deref(), Some("../../you/a.pdf"));
		assert_eq!(link("/tmp/a.png"), None, "only the root in common");
		assert_eq!(relative_link(dir, Path::new("rel/a.png")), None);
	}

	/// A Windows client opens the drive path every way tools write it, not a
	/// path on the current drive that does not exist.
	#[test]
	fn windows_file_urls_keep_their_drive() {
		let text = |url: &str| file_url_text(url, true, |_| true).map(|(path, ..)| path);
		let memo = "C:/Users/山田/メモ.txt";
		for url in [
			"file:///C:/Users/%E5%B1%B1%E7%94%B0/%E3%83%A1%E3%83%A2.txt",
			"file://host/C:/Users/山田/メモ.txt",
			"file://C:/Users/山田/メモ.txt",
		] {
			assert_eq!(text(url).as_deref(), Some(memo), "{url}");
		}
		let eza = r"file://C:\Users\山田\メモ.txt";
		assert_eq!(text(eza).as_deref(), Some(r"C:\Users\山田\メモ.txt"));
		assert_eq!(text(r"file://host/C:\x").as_deref(), Some(r"C:\x"));
		let at = file_url_text("file:///C:/a.rs#L3C9", true, |_| true);
		assert_eq!(at, Some((String::from("C:/a.rs"), Some(3), Some(9))));
		// Elsewhere the first segment is the host.
		let unix = file_url_text("file://C:/x", false, |_| true);
		assert_eq!(unix.map(|(path, ..)| path).as_deref(), Some("/x"));
	}

	/// The links Lens writes for Windows paths (`file_url_of`) open those
	/// paths: a drive path, and a UNC share on its server rather than
	/// `\share\…` on the current drive, escapes and all.
	#[test]
	fn windows_file_urls_round_trip_from_lens() {
		// `me` is this machine; any other name is a server.
		let open = |url: &str| file_url_text(url, true, |server| server != "me");
		let path = |p: &str| {
			let url =
				stencil_os::path::file_url_of(p.as_bytes(), stencil_os::path::PathStyle::Windows)?;
			open(&url).map(|(path, ..)| path)
		};
		let memo = "C:/Users/山田/メモ #1.txt";
		assert_eq!(path(memo).as_deref(), Some(memo));
		let share = path("//server/share/山田/メモ.txt");
		assert_eq!(share.as_deref(), Some(r"\\server\share\山田\メモ.txt"));
		assert_eq!(path("//サーバ/共有/a.txt").as_deref(), Some(r"\\サーバ\共有\a.txt"));
		let at = open("file://server/share/a.rs#L3");
		assert_eq!(at, Some((String::from(r"\\server\share\a.rs"), Some(3), None)));
		// This machine's own name, `localhost` or none: a path here.
		for url in ["file://me/Users/x", "file://localhost/Users/x", "file:///Users/x"] {
			assert_eq!(open(url).map(|(path, ..)| path).as_deref(), Some("/Users/x"), "{url}");
		}
		// A remote host's pane on a Windows client: the name is that host.
		let remote = file_url_text("file://box/home/me/x", true, |_| false);
		assert_eq!(remote.map(|(path, ..)| path).as_deref(), Some("/home/me/x"));
	}

	/// A remote document's `~` link is the remote home, not this machine's,
	/// and a `..` above it stays for the host's hub to resolve.
	#[test]
	fn remote_document_links_keep_the_hosts_home() {
		let (host, dir) = (3, Path::new("/home/me/docs"));
		assert_eq!(linked_path(host, dir, "~/notes.md"), Path::new("~/notes.md"));
		assert_eq!(linked_path(host, dir, "~/../file"), Path::new("~/../file"));
		assert_eq!(linked_path(host, dir, "~/a/../../file"), Path::new("~/../file"));
		assert_eq!(linked_path(host, dir, "../a.md"), Path::new("/home/me/a.md"));
		assert_eq!(linked_path(host, dir, "/etc/hosts"), Path::new("/etc/hosts"));
		// On this machine `~` is its home.
		let home = crate::session::home_dir();
		assert_eq!(linked_path(LOCAL, dir, "~/notes.md"), home.join("notes.md"));
	}

	/// A remote Windows host's path stays whole on a Mac, whose rules call
	/// it relative, rather than going under the pane's directory.
	#[test]
	fn remote_windows_paths_are_absolute_on_any_client() {
		let (host, dir) = (3, Path::new(r"C:\Users\me\proj"));
		let shot = r"C:\Users\me\.cache\tern\attachments\00ab\shot.png";
		assert_eq!(linked_path(host, dir, shot), Path::new(shot));
		// omp's and `file:` URLs' form of a drive path.
		assert_eq!(linked_path(host, dir, "/C:/Users/me/a.png"), Path::new("C:/Users/me/a.png"));
		let unc = r"\\server\share\a.md";
		assert_eq!(linked_path(host, Path::new("/home/me"), unc), Path::new(unc));
		let link = file_url("file:///C:/Users/me/a.rs#L3", host);
		assert_eq!(link, Some((PathBuf::from("C:/Users/me/a.rs"), Some(3), None)));
		let eza = file_url(r"file://C:\Users\me\a.rs", host).map(|(path, ..)| path);
		assert_eq!(eza, Some(PathBuf::from(r"C:\Users\me\a.rs")));
	}

	/// A window whose daemon attaches after its first frames (one boot
	/// started, a stale one replaced) shows the daemon's notes, not empty
	/// ones of its own in-process hub.
	#[test]
	fn a_daemon_attaching_after_the_first_frames_serves_its_notes() {
		let dir = tempfile::tempdir().expect("tmp");
		let socket = crate::daemon::private_socket(dir.path());
		// The daemon's notes: `<socket>.state` → `<socket>.buffers` →
		// `<socket>.notes`.
		let journals = socket.with_added_extension("buffers");
		let notes = crate::files::hub::notes_dir(&journals);
		std::fs::create_dir_all(&notes).expect("notes dir");
		let id = "0123456789abcdef0123456789abcdef";
		std::fs::write(notes.join(format!("{id}.md")), "kept by the daemon\n").expect("note");
		let served = socket.clone();
		stencil_thread::Builder::new("tern-test-daemon", stencil_thread::Qos::User)
			.spawn(move || crate::daemon::serve(&served))
			.expect("daemon thread");

		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, dir.path().to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		let deadline = Instant::now() + Duration::from_secs(5);
		let (client, welcome) = loop {
			match Client::connect_to(&socket) {
				Ok(attached) => break attached,
				Err(error) => assert!(Instant::now() < deadline, "no daemon: {error}"),
			}
			thread::sleep(Duration::from_millis(5));
		};
		app.session.attach(client, welcome);
		app.session.set_wake(stencil_thread::Wake::Noop);
		let block = open(&mut app, Open::new(FileRef::note(LOCAL, id), Where::Default))
			.expect("the note's block");

		let deadline = Instant::now() + Duration::from_secs(10);
		let text = loop {
			poll(&mut app);
			app.render();
			let doc = app.files.doc_of_block(block);
			if let Some(text) = doc
				.filter(|d| d.load == Load::Ready)
				.and_then(|d| d.text.clone())
			{
				break text.borrow().text.to_string();
			}
			assert!(Instant::now() < deadline, "the note never loaded");
			thread::sleep(Duration::from_millis(10));
		};
		assert_eq!(text, "kept by the daemon\n");
	}

	/// A window whose daemon connection was replaced (Restart session
	/// daemon, a reattach) opens files through the new one, though the old
	/// connection's loss reaches the file link only after.
	#[test]
	fn files_open_through_a_replaced_daemon_connection() {
		let dir = tempfile::tempdir().expect("tmp");
		let socket = crate::daemon::private_socket(dir.path());
		let served = socket.clone();
		stencil_thread::Builder::new("tern-test-daemon", stencil_thread::Qos::User)
			.spawn(move || crate::daemon::serve(&served))
			.expect("daemon thread");
		let path = dir.path().join("CHANGELOG.md");
		std::fs::write(&path, "# Changelog\n").expect("file");
		let connect = || {
			let deadline = Instant::now() + Duration::from_secs(5);
			loop {
				match Client::connect_to(&socket) {
					Ok(attached) => break attached,
					Err(error) => assert!(Instant::now() < deadline, "no daemon: {error}"),
				}
				thread::sleep(Duration::from_millis(5));
			}
		};

		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, dir.path().to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		let (old, welcome) = connect();
		app.session.attach(old.clone(), welcome);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.render();
		// The new connection takes over and the old one closes; its loss is
		// queued for the file link (it hears before the session does).
		let (new, welcome) = connect();
		app.session.attach(new, welcome);
		let deadline = Instant::now() + Duration::from_secs(5);
		while !old.updates().contains(&Update::Lost) {
			assert!(Instant::now() < deadline, "the old connection never closed");
			thread::sleep(Duration::from_millis(5));
		}
		app.render();
		poll(&mut app);

		let block =
			open(&mut app, Open::new(FileRef::local(&path), Where::Default)).expect("the block");
		let deadline = Instant::now() + Duration::from_secs(10);
		loop {
			poll(&mut app);
			app.render();
			match app.files.doc_of_block(block).map(|d| &d.load) {
				Some(Load::Ready) => break,
				Some(Load::Failed(failure)) => panic!("the file did not open: {failure:?}"),
				_ => assert!(Instant::now() < deadline, "the file never loaded"),
			}
			thread::sleep(Duration::from_millis(10));
		}
	}

	/// Every block on a file shows it the one way its content settled: a
	/// second block on a binary `.obj` (a compiler's object file) shows
	/// hex as the first does, not the 3D view the name suggests.
	#[test]
	fn a_block_opened_on_an_open_file_shows_its_settled_kind() {
		let dir = tempfile::tempdir().expect("tmp");
		let path = dir.path().join("main.obj");
		std::fs::write(&path, b"\x64\x86\x01\0\0\0\0\0\0\0\0\0\0\0\0\0.text\0\0\0").expect("file");
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, dir.path().to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.render();
		let shown = |app: &Tern, id: u64| {
			app.session
				.pane(id)
				.and_then(Pane::file)
				.map(|b| (b.kind, b.mode))
		};
		let file = FileRef::local(&path);
		let first = open(&mut app, Open::new(file.clone(), Where::Default)).expect("the block");
		let deadline = Instant::now() + Duration::from_secs(10);
		while shown(&app, first) != Some((Kind::Hex, Mode::Hex)) {
			assert!(Instant::now() < deadline, "never settled: {:?}", shown(&app, first));
			poll(&mut app);
			app.render();
			thread::sleep(Duration::from_millis(10));
		}

		let second = open(&mut app, Open::new(file, Where::Beside)).expect("a second block");
		app.render();
		assert_ne!(second, first);
		assert_eq!(shown(&app, second), Some((Kind::Hex, Mode::Hex)));
	}

	/// A file `name` holding `text` in `dir`, by its canonical path.
	fn file_in(dir: &Path, name: &str, text: &str) -> FileRef {
		let path = dir.join(name);
		std::fs::write(&path, text).expect("fixture");
		FileRef::local(path.canonicalize().expect("canonical"))
	}

	/// A window whose files on this machine go to `hub` in process, and a
	/// file block in it (on `block.md`) for documents to belong to.
	fn window_on(hub: &Arc<crate::files::hub::Hub>, dir: &Path) -> (Tern, u64) {
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, dir.to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.files.client.in_process(LOCAL, hub);
		app.files.linked.push((LOCAL, None));
		app.files.local = true;
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.render();
		let file = file_in(dir, "block.md", "");
		let block = open(&mut app, Open::new(file, Where::Default)).expect("a block");
		app.render();
		(app, block)
	}

	/// A hub without journals.
	fn hub() -> Arc<crate::files::hub::Hub> {
		Arc::new(crate::files::hub::Hub::start(None).expect("hub"))
	}

	/// Polls `app` until `done` holds.
	fn until(app: &mut Tern, what: &str, done: impl Fn(&Tern) -> bool) {
		let deadline = Instant::now() + Duration::from_secs(10);
		while !done(app) {
			assert!(Instant::now() < deadline, "gave up waiting for {what}");
			poll(app);
			app.render();
			thread::sleep(Duration::from_millis(5));
		}
	}

	/// Polls another window's `files` until it hears an event `done` accepts.
	fn hear(files: &mut client::Files, what: &str, done: impl Fn(&FileEvent) -> bool) {
		let deadline = Instant::now() + Duration::from_secs(10);
		loop {
			let heard: Vec<FileEvent> = files.poll().collect();
			if heard.iter().any(&done) {
				return;
			}
			assert!(Instant::now() < deadline, "gave up waiting for {what}");
			thread::sleep(Duration::from_millis(5));
		}
	}

	/// Whether handle `h`'s document loaded.
	fn loaded(app: &Tern, h: DocHandle) -> bool {
		document(app, h).is_some_and(|s| s.load == Load::Ready)
	}

	/// Handle `h`'s text.
	fn text_of(app: &Tern, h: DocHandle) -> Option<String> {
		document(app, h)?.text.map(|t| t.to_string())
	}

	/// The palette's Search scope finds a line through the hub, marks the
	/// match and opens the file at it.
	#[test]
	fn project_search_lists_matching_lines_and_opens_the_file_at_one() {
		use super::super::palette::{self, Scope};

		let dir = tempfile::tempdir().expect("tmp");
		let hub = hub();
		let (mut app, _) = window_on(&hub, dir.path());
		file_in(dir.path(), "notes.txt", "alpha\nbeta needle\n");
		palette::open_scope(&mut app, Scope::Search);
		palette::set_query(&mut app, "needle");
		let deadline = Instant::now() + Duration::from_secs(10);
		let rows = loop {
			poll(&mut app);
			let rows = palette::find(&mut app, Scope::Search, "needle");
			if !rows.is_empty() {
				break rows;
			}
			assert!(Instant::now() < deadline, "gave up waiting for the search");
			thread::sleep(Duration::from_millis(5));
		};
		let row = &rows[0];
		assert_eq!(rows.len(), 1);
		assert_eq!((row.group.as_str(), row.label.as_str()), ("notes.txt", "beta needle"));
		assert_eq!((row.sub.as_str(), &row.marks[..]), ("line 2", &[5, 6, 7, 8, 9, 10][..]));
		palette::run_found(&mut app, row, "needle");
		let opened = app
			.session
			.panes
			.iter()
			.filter_map(Pane::file)
			.find(|b| b.file.name() == "notes.txt")
			.expect("the file opened");
		assert_eq!(opened.goto, Some((1, 5)));
	}

	/// One block holds a document on each of two files, each saving its
	/// own file.
	#[test]
	fn a_block_holds_documents_on_two_files() {
		let dir = tempfile::tempdir().expect("tmp");
		let hub = hub();
		let (mut app, block) = window_on(&hub, dir.path());
		let a = file_in(dir.path(), "a.md", "alpha\n");
		let b = file_in(dir.path(), "b.md", "beta\n");
		let ha = open_document(&mut app, block, &a, false);
		let hb = open_document(&mut app, block, &b, false);
		assert_ne!(ha, hb);
		assert_eq!(open_document(&mut app, block, &a, false), ha);
		until(&mut app, "both loads", |app| loaded(app, ha) && loaded(app, hb));
		assert_eq!(text_of(&app, ha).as_deref(), Some("alpha\n"));
		assert_eq!(text_of(&app, hb).as_deref(), Some("beta\n"));

		replace_document(&mut app, ha, "alpha 2\n");
		save_document(&mut app, ha, None, None, false);
		until(&mut app, "the save", |app| {
			document_save_state(app, ha) == SaveState::Saved { created: false }
		});
		assert_eq!(std::fs::read_to_string(&a.path).expect("a"), "alpha 2\n");
		assert_eq!(std::fs::read_to_string(&b.path).expect("b"), "beta\n");
		assert_eq!(document_save_state(&app, hb), SaveState::Idle);
		assert!(document(&app, ha).is_some_and(|s| s.clean));
	}

	/// A handle and a file block on one file share its document: the
	/// handle's change shows in the block, without an undo entry there.
	#[test]
	fn a_handle_and_a_file_block_share_one_document() {
		let dir = tempfile::tempdir().expect("tmp");
		let hub = hub();
		let (mut app, block) = window_on(&hub, dir.path());
		let file = file_in(dir.path(), "shared.md", "one\n");
		let shown = open(&mut app, Open::new(file.clone(), Where::Beside)).expect("a file block");
		let h = open_document(&mut app, block, &file, true);
		until(&mut app, "the load", |app| loaded(app, h));
		let doc = app.files.doc_of_handle(h).map(|d| d.id);
		assert!(doc.is_some());
		assert_eq!(app.files.doc_of_block(shown).map(|d| d.id), doc);

		let state = document(&app, h).expect("open");
		let changes = ChangeSet::insert(state.text.as_ref().map_or_default(Rope::len), 0, "zero\n");
		change_document(&mut app, h, state.version, &changes).expect("the change");
		assert!(
			change_document(&mut app, h, state.version, &changes).is_err(),
			"a change against an old version is refused"
		);
		let text = app
			.files
			.doc_of_block(shown)
			.and_then(|d| d.text.clone())
			.expect("the block's text");
		assert_eq!(text.borrow().text.to_string(), "zero\none\n");
		assert!(text.borrow_mut().undo().is_none(), "no undo entry in the block");
		assert!(!document(&app, h).expect("open").clean);
		assert!(
			app.session
				.pane(shown)
				.and_then(Pane::file)
				.is_some_and(|b| b.dirty)
		);
	}

	/// A handle's save over a change on disk reports `Changed` to the
	/// handle alone (no Overwrite? box), and overwrites with its hash.
	#[test]
	fn a_save_over_an_outside_change_reports_changed() {
		let dir = tempfile::tempdir().expect("tmp");
		let hub = hub();
		let (mut app, block) = window_on(&hub, dir.path());
		let file = file_in(dir.path(), "c.md", "x\n");
		let h = open_document(&mut app, block, &file, false);
		until(&mut app, "the load", |app| loaded(app, h));
		replace_document(&mut app, h, "mine\nx\n");
		std::fs::write(&file.path, "theirs\n").expect("outside write");
		save_document(&mut app, h, None, None, false);
		assert_eq!(document_save_state(&app, h), SaveState::Saving);
		until(&mut app, "the save's answer", |app| document_save_state(app, h) != SaveState::Saving);
		let SaveState::Changed(disk) = document_save_state(&app, h) else {
			panic!("not a conflict: {:?}", document_save_state(&app, h));
		};
		assert!(app.files.asking.is_empty(), "no Overwrite? box for a handle's save");
		assert!(
			app.files
				.doc_of_handle(h)
				.is_some_and(|d| d.save_failed.is_none())
		);

		save_document(&mut app, h, None, Some(disk.hash), false);
		until(&mut app, "the overwrite", |app| {
			matches!(document_save_state(app, h), SaveState::Saved { .. })
		});
		assert_eq!(std::fs::read_to_string(&file.path).expect("read"), "mine\nx\n");
	}

	/// Another window's save reaches a handle as a disk change.
	#[test]
	fn another_windows_save_moves_the_disk_sequence() {
		let dir = tempfile::tempdir().expect("tmp");
		let hub = hub();
		let (mut app, block) = window_on(&hub, dir.path());
		let file = file_in(dir.path(), "notes.md", "one\n");
		let h = open_document(&mut app, block, &file, false);
		until(&mut app, "the load", |app| loaded(app, h));
		let seq = document(&app, h).expect("open").disk_seq;

		let mut other = client::Files::new();
		other.in_process(LOCAL, &hub);
		let doc = other.open(&file, false);
		hear(&mut other, "the other window's load", |e| matches!(e, FileEvent::Loaded { .. }));
		other.edit(doc, &ChangeSet::insert(4, 4, "two\n"));
		other.save(doc, None, None);
		hear(&mut other, "the other window's save", |e| matches!(e, FileEvent::Saved { .. }));

		until(&mut app, "the save here", |app| document(app, h).is_some_and(|s| s.disk_seq > seq));
		let state = document(&app, h).expect("open");
		assert_eq!(state.text.map(|t| t.to_string()).as_deref(), Some("one\ntwo\n"));
		assert!(state.clean);
		assert_eq!(document_save_state(&app, h), SaveState::Idle);
	}

	/// A hub that lost its buffers (a restart) reopens each file: the bar
	/// shows only where the window's unsaved text and the disk both changed.
	#[test]
	fn a_reopened_file_raises_the_bar_only_over_a_real_conflict() {
		let dir = tempfile::tempdir().expect("tmp");
		let (mut app, block) = window_on(&hub(), dir.path());
		let names = ["same.md", "theirs.md", "mine.md", "both.md"];
		let files: Vec<FileRef> = names
			.iter()
			.map(|n| file_in(dir.path(), n, "x\n"))
			.collect();
		let handles: Vec<DocHandle> = files
			.iter()
			.map(|f| open_document(&mut app, block, f, false))
			.collect();
		until(&mut app, "the loads", |app| handles.iter().all(|&h| loaded(app, h)));
		replace_document(&mut app, handles[2], "mine\nx\n");
		replace_document(&mut app, handles[3], "mine\nx\n");
		let seqs: Vec<u64> = handles
			.iter()
			.map(|&h| document(&app, h).expect("open").disk_seq)
			.collect();
		app.files.client.disconnect(LOCAL);
		std::fs::write(&files[1].path, "theirs\n").expect("outside write");
		std::fs::write(&files[3].path, "theirs\n").expect("outside write");
		app.files.client.in_process(LOCAL, &hub());
		until(&mut app, "the reopens", |app| {
			handles.iter().zip(&seqs).all(|(&h, &seq)| {
				app.files
					.doc_of_handle(h)
					.is_some_and(|d| d.disk_seq > seq && d.mine.is_none() && d.load == Load::Ready)
			})
		});
		let seen: Vec<(String, Bar, bool, bool)> = handles
			.iter()
			.map(|&h| {
				let d = app.files.doc_of_handle(h).expect("open");
				let state = document(&app, h).expect("open");
				(text_of(&app, h).expect("text"), d.bar, state.clean, d.updated.is_some())
			})
			.collect();
		let expected = [
			(String::from("x\n"), Bar::None, true, false),
			(String::from("theirs\n"), Bar::None, true, true),
			(String::from("mine\nx\n"), Bar::None, false, false),
			(String::from("mine\nx\n"), Bar::Conflict, false, false),
		];
		assert_eq!(seen, expected, "{names:?}");
	}

	/// A document stays open while a file block or a handle binds it, and
	/// closes with the last; a handle goes with its block.
	#[test]
	fn closing_the_last_binder_closes_the_document() {
		let dir = tempfile::tempdir().expect("tmp");
		let hub = hub();
		let (mut app, block) = window_on(&hub, dir.path());
		let file = file_in(dir.path(), "kept.md", "kept\n");
		let shown = open(&mut app, Open::new(file.clone(), Where::Beside)).expect("a file block");
		// A block that stays, so the window keeps a pane.
		let rest = file_in(dir.path(), "rest.md", "");
		open(&mut app, Open::new(rest, Where::Beside)).expect("another block");
		let h = open_document(&mut app, block, &file, false);
		until(&mut app, "the load", |app| loaded(app, h));
		let doc = app.files.doc_of_handle(h).map(|d| d.id).expect("bound");
		assert_eq!(app.files.doc_of_block(shown).map(|d| d.id), Some(doc));
		let open_doc = |app: &Tern| app.files.docs.iter().any(|d| d.id == doc);

		app.session.close_pane(shown);
		app.render();
		assert!(open_doc(&app), "the handle keeps it open");
		close_document(&mut app, h);
		assert!(!open_doc(&app), "closed with its last binder");
		assert!(document(&app, h).is_none());

		let again = open_document(&mut app, block, &file, false);
		until(&mut app, "the load again", |app| loaded(app, again));
		app.session.close_pane(block);
		app.render();
		assert!(document(&app, again).is_none(), "gone with its block");
		assert!(app.files.docs.iter().all(|d| d.file != file));
	}

	/// Closing a tab whose blocks hold unsaved text asks once about all of
	/// them; Save writes each file, and the tab closes once they are written.
	#[test]
	fn closing_a_tab_writes_each_unsaved_file_before_it_closes() {
		let dir = tempfile::tempdir().expect("tmp");
		let hub = hub();
		let (mut app, _) = window_on(&hub, dir.path());
		app.session.settings.confirm_close = crate::settings::ConfirmClose::Never;
		app.session.new_tab();
		let files = [file_in(dir.path(), "a.md", "alpha\n"), file_in(dir.path(), "b.md", "beta\n")];
		let mut handles = Vec::new();
		for file in &files {
			let shown = open(&mut app, Open::new(file.clone(), Where::Beside)).expect("a file block");
			handles.push(open_document(&mut app, shown, file, false));
		}
		until(&mut app, "the loads", |app| handles.iter().all(|&h| loaded(app, h)));
		for &h in &handles {
			replace_document(&mut app, h, "edited\n");
		}
		let tab = app.session.tab().map(|t| t.id).expect("the new tab");
		let open_tab = |app: &Tern| app.session.tabs.iter().any(|t| t.id == tab);

		assert_eq!(guard::close(&mut app, guard::Target::Tab(tab)), guard::Closing::Asking);
		let [id] = app.system.dialogs().collect::<Vec<_>>()[..] else {
			panic!("one question about both files");
		};
		assert!(open_tab(&app), "nothing closes before the answer");
		let save = DialogResult::Message { button: 0, checked: false };
		stencil_system::answer_dialog(&mut app, id, save);
		until(&mut app, "the tab closing once its files are written", |app| !open_tab(app));
		for file in &files {
			assert_eq!(std::fs::read_to_string(&file.path).expect("the file"), "edited\n");
		}
	}

	/// Save in a block's close question writes a file that does not exist
	/// yet before the block closes.
	#[test]
	fn saving_a_new_file_on_close_writes_it_before_the_block_closes() {
		let dir = tempfile::tempdir().expect("tmp");
		let hub = hub();
		let (mut app, _) = window_on(&hub, dir.path());
		let path = dir.path().canonicalize().expect("canonical").join("new.md");
		let file = FileRef::local(&path);
		let shown = open(&mut app, Open::new(file.clone(), Where::Beside)).expect("a file block");
		let h = open_document(&mut app, shown, &file, true);
		until(&mut app, "the load", |app| loaded(app, h));
		assert!(app.files.doc_of_block(shown).is_some_and(|d| d.new_file), "not on disk yet");
		replace_document(&mut app, h, "fresh\n");

		assert!(!close_pane(&mut app, shown), "unsaved text asks first");
		let [id] = app.system.dialogs().collect::<Vec<_>>()[..] else {
			panic!("one close question");
		};
		let save = DialogResult::Message { button: 0, checked: false };
		stencil_system::answer_dialog(&mut app, id, save);
		until(&mut app, "the block closing once written", |app| app.session.pane(shown).is_none());
		assert_eq!(std::fs::read_to_string(&path).expect("the new file"), "fresh\n");
	}

	/// A Linux host's path a Windows client folded keeps `/`, so the host
	/// opens that file rather than a new, empty one named with `\`.
	#[test]
	fn remote_paths_fold_with_slashes() {
		assert_eq!(fold_posix(r"/home/me/proj\src\main.rs"), "/home/me/proj/src/main.rs");
		assert_eq!(fold_posix(r"\home\me\proj\..\notes.md"), "/home/me/notes.md");
		assert_eq!(fold_posix("/home/me/./a/../../.."), "/");
		assert_eq!(fold_posix("~/src/../notes.md"), "~/notes.md");
		// Above the host's home: its hub expands `~` first.
		assert_eq!(fold_posix("~/../file"), "~/../file");
		assert_eq!(fold_posix(r"~\a\..\..\file"), "~/../file");
		assert_eq!(fold_posix("/~/../file"), "/file");
	}
}
