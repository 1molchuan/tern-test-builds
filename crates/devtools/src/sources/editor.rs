//! The Sources editors: one [`File`] per open tab (a stylesheet or a
//! snippet) with its [`CodeView`] over a [`Document`], and the
//! [`EditorHost`] the views reach them through.

use std::rc::Rc;

use stencil_editor::{
	CodeMut, CodeView, DocMut, Document, EditorHost, EditorMut, FileAction, Mode, SaveRequest,
};
use stencil_textbuf::Transaction;
use stencil_thread::Wake;
use stencil_ui::{Key as UiKey, KeyPress, NodeId};

use super::{SheetError, view};
use crate::view::Devtools;

/// What an open tab edits.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
	/// A stylesheet of the inspected document.
	Sheet(String),
	/// A Luau snippet, by number.
	Snippet(u32),
}

impl Key {
	/// The navigator item's id.
	pub fn item_id(&self) -> String {
		match self {
			Self::Sheet(name) => format!("sheet:{name}"),
			Self::Snippet(n) => format!("snip:{n}"),
		}
	}

	/// The key a navigator item id names.
	pub fn from_item(id: &str) -> Option<Self> {
		if let Some(name) = id.strip_prefix("sheet:") {
			return Some(Self::Sheet(name.to_owned()));
		}
		id.strip_prefix("snip:")?.parse().ok().map(Self::Snippet)
	}
}

/// One open tab.
pub struct File {
	/// What it edits.
	pub key:     Key,
	/// The editor id its view was mounted with.
	pub id:      u64,
	/// The code view.
	pub view:    CodeView,
	/// Its text.
	pub doc:     Document,
	/// The tab in the strip.
	pub tab:     NodeId,
	/// The tab's label.
	pub label:   NodeId,
	/// The tab's close button.
	pub close:   NodeId,
	/// The element holding the view (shown while active).
	pub pane:    NodeId,
	/// The document version last sent to the agent (sheets).
	pub applied: u64,
	/// The document version last saved (to disk, or the snippet store).
	pub saved:   u64,
	/// The sheet text last loaded from the agent.
	pub shown:   Option<Rc<str>>,
	/// The parse errors shown as diagnostics.
	pub errors:  Vec<SheetError>,
	/// A line and column to go to once the view has laid out.
	pub goto:    Option<(u32, u32)>,
}

impl File {
	/// Edits not yet saved.
	pub const fn dirty(&self) -> bool {
		self.doc.version != self.saved
	}
}

/// Whether `press` is ⌘ (Ctrl off macOS) with `key` and no other modifier.
pub fn command(press: &KeyPress, key: &UiKey) -> bool {
	let mods = press.mods;
	let cmd = if cfg!(target_os = "macos") {
		mods.meta
	} else {
		mods.ctrl
	};
	let same = match (&press.key, key) {
		(UiKey::Char(a), UiKey::Char(b)) => a.eq_ignore_ascii_case(b),
		(a, b) => a == b,
	};
	cmd && !mods.shift && !mods.alt && same
}

/// The panel's chords the code views leave to it: ⌘S save, ⌘W close,
/// ⌘⏎ run.
pub fn panel_chord(press: &KeyPress) -> bool {
	[UiKey::Char('s'), UiKey::Char('w'), UiKey::Enter]
		.iter()
		.any(|key| command(press, key))
}

/// The Sources editors' host: lookup by id, edits schedule the live apply,
/// the panel keeps its own chords.
impl EditorHost for Devtools {
	/// No file blocks: the views are bare code views ([`Self::code`]).
	fn editor(&mut self, _id: u64) -> Option<EditorMut<'_, Self>> {
		None
	}

	/// Open tab `id`'s view.
	fn code(&mut self, id: u64, slot: u32) -> Option<CodeMut<'_, Self>> {
		let Self { ui, panels, .. } = self;
		let file = panels
			.sources
			.files
			.iter_mut()
			.find(|f| f.id == id && slot == 0)?;
		Some(CodeMut { ui, view: &mut file.view, doc: DocMut::from(&mut file.doc) })
	}

	fn edited(&mut self, id: u64, _tx: &Transaction) {
		view::edited(self, id);
	}

	fn save(&mut self, _id: u64, _req: SaveRequest) {
		view::save(self);
	}

	fn mode(&mut self, _id: u64, _mode: Mode) {}

	fn action(&mut self, _id: u64, action: FileAction) {
		match action {
			FileAction::Save => view::save(self),
			FileAction::Close => view::close_active(self),
			FileAction::Reveal => view::reveal_in_finder(self),
			_ => {},
		}
	}

	fn waker(&self) -> Wake {
		self.panels.sources.waker.clone()
	}

	/// The panel's text keeps its size.
	fn set_font_size(&mut self, _id: u64, _px: u16) {}

	fn keeps(&self, press: &KeyPress) -> bool {
		panel_chord(press)
	}
}
