//! The prompt editor's state machine (Hermes `composer.ts`). Tern draws the
//! `editor` node, its caret and its selection; the text, keys, undo history,
//! kill ring, prompt history and pasted images live here. Offsets are UTF-16
//! code units, as TSP's `cursor` and `edit` events count them.

use std::{
	collections::VecDeque,
	ops::Range,
	path::{Path, PathBuf},
	sync::Arc,
	time::{Duration, Instant},
};

use stencil_filetype::{Class, FileType};
use stencil_textbuf::segment::{
	self, next_grapheme, prev_grapheme, word_left as prev_word, word_right as next_word,
};
use tern_sdk::{Key, wire::Edit};

use crate::{
	history::{Browse, Dir, History, Sent},
	vim::Vim,
};

/// Typing within this window joins one undo step.
const UNDO_MERGE: Duration = Duration::from_millis(800);
/// The undo steps kept.
const UNDO_LIMIT: usize = 200;
/// A paste of more lines or more bytes than these folds into a label, as
/// omp's does.
const FOLD_LINES: usize = 10;
const FOLD_BYTES: usize = 1000;
/// The icon a folded paste's label starts with (Nerd Font's text file).
const PASTE_ICON: char = '\u{f15c}';
const IMAGE_ICON: char = '\u{f03e}';

/// One-based image number, as drawn by both the editor and sent prompts.
pub fn image_label(number: usize) -> String {
	format!("{IMAGE_ICON} #{number}")
}

/// Byte ranges and one-based numbers of attachment labels.
pub fn image_labels(text: &str) -> impl Iterator<Item = (Range<usize>, usize)> {
	numbered(text, IMAGE_ICON)
}

fn numbered(text: &str, icon: char) -> impl Iterator<Item = (Range<usize>, usize)> {
	text.match_indices(icon).filter_map(|(at, icon)| {
		let digits = at + icon.len() + 2;
		let rest = text[at + icon.len()..].strip_prefix(" #")?;
		let len = rest.bytes().take_while(u8::is_ascii_digit).count();
		let id = rest[..len].parse().ok()?;
		(id > 0).then_some((at..digits + len, id))
	})
}

/// A long paste the draft holds as its label (`<icon> #1`); it is sent whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folded {
	/// Its number, unique in the draft.
	pub id:   usize,
	/// What was pasted.
	pub text: String,
}

impl Folded {
	/// The text standing for it in the draft.
	pub fn label(&self) -> String {
		Self::label_of(self.id)
	}

	/// The label of paste number `id`.
	pub fn label_of(id: usize) -> String {
		format!("{PASTE_ICON} #{id}")
	}
}

/// The labels in `text` and the pastes among `folded` they stand for, in
/// order.
fn labels<'a>(
	text: &'a str,
	folded: &'a [Folded],
) -> impl Iterator<Item = (Range<usize>, &'a Folded)> {
	let text = if folded.is_empty() { "" } else { text };
	numbered(text, PASTE_ICON).filter_map(|(range, id)| {
		let paste = folded.iter().find(|p| p.id == id)?;
		Some((range, paste))
	})
}

/// An image or media file attached to the next prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attachment {
	Image {
		/// The encoded image, shared with the prompts it was sent in.
		data:    Arc<[u8]>,
		/// Its MIME type (`image/png`).
		mime:    String,
		/// Its thumbnail in Tern, uploaded once on paste and kept while queued or
		/// restored.
		preview: Option<Preview>,
	},
	Media {
		path: PathBuf,
		kind: FileType,
	},
	/// A long paste written out in the prompt's text, which its message shows
	/// as a label. In the composer it is in the draft, never a chip of its
	/// own.
	Pasted(String),
}

/// The attachment chip kind for audio, video and PDF files.
pub const fn media_kind(kind: FileType) -> Option<&'static str> {
	match kind.class() {
		Class::Audio => Some("audio"),
		Class::Video => Some("video"),
		_ if matches!(kind, FileType::Pdf) => Some("pdf"),
		_ => None,
	}
}

/// A pasted image as Tern holds it for the composer's chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
	/// The blob id Tern draws (and zooms) it from.
	pub blob: String,
	/// Its size in pixels, when its header says.
	pub size: Option<(u32, u32)>,
}

/// The largest image file read for a thumbnail.
const PREVIEW_MAX: u64 = 32 * 1024 * 1024;

impl Preview {
	/// The thumbnail of image file `path`; `None` for one that is too large,
	/// unreadable or no image.
	pub fn of(path: &Path, upload: impl FnOnce(Vec<u8>, &str) -> Option<String>) -> Option<Self> {
		if std::fs::metadata(path).ok()?.len() > PREVIEW_MAX {
			return None;
		}
		let data = std::fs::read(path).ok()?;
		let info = stencil_image::info(&data).ok()?;
		let blob = upload(data, FileType::from_path(path)?.mime())?;
		Some(Self { blob, size: Some((info.width, info.height)) })
	}
}

impl Attachment {
	/// `data` of type `mime`, not yet previewed.
	pub fn new(data: impl Into<Arc<[u8]>>, mime: String) -> Self {
		Self::Image { data: data.into(), mime, preview: None }
	}

	/// Attaches an existing audio, video or PDF file by absolute path.
	pub fn media(path: &Path) -> Option<Self> {
		let kind = FileType::from_path(path)?;
		media_kind(kind)?;
		(path.is_absolute() && path.is_file()).then(|| Self::Media { path: path.to_owned(), kind })
	}

	/// Uploads the image to Tern for its chip; the bytes the agent gets stay
	/// as pasted. An upload that fails leaves the plain pill.
	pub fn upload_preview(&mut self, upload: impl FnOnce(Vec<u8>, &str) -> Option<String>) {
		if let Self::Image { data, mime, preview } = self
			&& let Some(blob) = upload(data.to_vec(), mime)
		{
			let size = stencil_image::info(data).ok().map(|i| (i.width, i.height));
			*preview = Some(Preview { blob, size });
		}
	}
}

/// What a key asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyResult {
	/// The key isn't the composer's.
	Ignored,
	/// The composer used it.
	Handled,
	/// Enter: send the draft.
	Submit,
}

/// The text and caret an undo step restores.
#[derive(Clone, Debug)]
struct Snapshot {
	text:   String,
	cursor: usize,
}

/// The prompt editor: text, caret, undo/redo, prompt history, kill ring and
/// attachments, driven by keys and Tern's native edits.
#[derive(Debug)]
pub struct Composer {
	/// The draft.
	pub text:    String,
	/// The caret, in UTF-16 units.
	pub cursor:  usize,
	/// The caret's byte offset used by editing operations.
	byte_cursor: usize,
	/// Bumped on every change, so the app knows to render.
	pub rev:     u64,
	undo:        VecDeque<Snapshot>,
	redo:        Vec<Snapshot>,
	/// When the last mergeable edit happened; `None` ends the typing burst.
	last_edit:   Option<Instant>,
	/// The kill ring's one entry (`ctrl+y` yanks it).
	kill:        String,
	/// The history entry shown while browsing it.
	browse:      Browse,
	history:     History,
	attachments: Vec<(u64, Attachment)>,
	/// As with folded text, only images whose labels still occur are sent.
	/// Keep the others until submission so undo can restore their bytes.
	pictures:    Vec<(u64, Attachment)>,
	/// The long pastes of this draft; one whose label an edit removed stays,
	/// for undo to bring back.
	folded:      Vec<Folded>,
	/// The pastes the draft last taken had, until its attachments are.
	taken:       Vec<String>,
	/// Modal editing, when the user turned it on.
	vim:         Option<Box<Vim>>,
}

impl Composer {
	/// An empty composer browsing `history`.
	pub const fn new(history: History) -> Self {
		Self {
			text: String::new(),
			cursor: 0,
			byte_cursor: 0,
			rev: 0,
			undo: VecDeque::new(),
			redo: Vec::new(),
			last_edit: None,
			kill: String::new(),
			browse: Browse::new(),
			history,
			attachments: Vec::new(),
			pictures: Vec::new(),
			folded: Vec::new(),
			taken: Vec::new(),
			vim: None,
		}
	}

	/// Turns Vim's modal editing on or off. The draft starts ready to type.
	pub fn set_vim(&mut self, on: bool) {
		if on != self.vim.is_some() {
			self.vim = on.then(Box::default);
			self.changed();
		}
	}

	/// What Vim shows, while it is on.
	pub fn vim(&self) -> Option<&Vim> {
		self.vim.as_deref()
	}

	/// Offers Vim `key`, ahead of the chat's own shortcuts: `None` when it is
	/// not Vim's, else what a yank put on the clipboard, if anything.
	#[expect(clippy::option_option, reason = "outer: Vim took the key; inner: what it yanked")]
	pub fn vim_key(&mut self, key: &Key) -> Option<Option<String>> {
		let mut vim = self.vim.take()?;
		let taken = vim.key(key, self);
		self.vim = Some(vim);
		taken
	}

	/// The folded pastes the draft shows, by the bytes their labels take.
	pub fn pastes(&self) -> impl Iterator<Item = (Range<usize>, &Folded)> {
		labels(&self.text, &self.folded)
	}

	/// The pictures in reading order, including their stable chip keys.
	pub fn pictures(&self) -> impl Iterator<Item = (Range<usize>, usize, u64, &Attachment)> {
		image_labels(&self.text).filter_map(|(range, number)| {
			let (key, image) = self.pictures.get(number - 1)?;
			Some((range, number, *key, image))
		})
	}

	/// Paste an image at the caret, in one undo step. Media files live in
	/// the attachment row alone.
	pub fn paste_attachment(&mut self, attachment: Attachment) {
		if !matches!(attachment, Attachment::Image { .. }) {
			return self.attach(attachment);
		}
		let label = image_label(self.pictures.len() + 1);
		self.splice(self.cursor, self.cursor, &format!("{label} "));
		self.pictures.push((self.rev, attachment));
		self.changed();
	}

	/// Restore a sent draft, or prepend a queued one to the current draft.
	/// Older messages can have attachments without any inline labels.
	pub fn restore(&mut self, text: &str, files: Vec<Attachment>) {
		let mut draft = tern_mentions::visible(text).to_owned();
		let images = files
			.iter()
			.filter(|a| matches!(a, Attachment::Image { .. }))
			.count();
		let labels: Vec<_> = image_labels(&draft)
			.enumerate()
			.take_while(|(i, (_, n))| *i < images && *n == *i + 1)
			.map(|(_, (range, _))| range)
			.collect();
		for (i, range) in labels.iter().enumerate().rev() {
			draft.replace_range(range.clone(), &image_label(self.pictures.len() + i + 1));
		}
		if !self.text.is_empty() {
			draft.push('\n');
			draft.push_str(&self.text);
		}
		self.set(draft, None);
		let mut left = labels.len();
		for file in files {
			if left > 0 && matches!(file, Attachment::Image { .. }) {
				self.pictures.push((self.rev, file));
				self.changed();
				left -= 1;
			} else {
				self.attach(file);
			}
		}
	}

	/// `text` with the folded pastes its labels stand for written out.
	pub fn expand(&self, text: &str) -> String {
		let mut out = String::with_capacity(text.len());
		let mut from = 0;
		for (range, paste) in labels(text, &self.folded) {
			out.push_str(&text[from..range.start]);
			out.push_str(&paste.text);
			from = range.end;
		}
		out.push_str(&text[from..]);
		out
	}

	/// Replaces folded paste `id` with `text`, as edited in Tern's editor;
	/// an empty one goes.
	pub fn edit_paste(&mut self, id: usize, text: String) {
		if text.is_empty() {
			let found = self.pastes().find(|(_, p)| p.id == id).map(|(r, _)| r);
			if let Some(range) = found {
				self.remove(range.start, range.end);
			}
		} else if let Some(paste) = self.folded.iter_mut().find(|p| p.id == id) {
			paste.text = text;
			self.changed();
		}
	}

	/// Puts pasted `text` in place of UTF-16 `[from, to)`: a long one as a
	/// label.
	pub fn paste(&mut self, from: usize, to: usize, text: &str) {
		if text.len() <= FOLD_BYTES && text.lines().nth(FOLD_LINES).is_none() {
			return self.splice(from, to, text);
		}
		let id = self.folded.last().map_or(1, |p| p.id + 1);
		let paste = Folded { id, text: text.to_owned() };
		let label = paste.label();
		self.folded.push(paste);
		// Anything typed next to it must not run into its number.
		self.splice(from, to, &format!("{label} "));
	}

	/// Replaces the draft (one undo step), the caret at `cursor` or the end.
	pub fn set(&mut self, text: impl Into<String>, cursor: Option<usize>) {
		self.record(false);
		self.text = text.into();
		let end = len16(&self.text);
		self.place(byte_of(&self.text, cursor.unwrap_or(end)));
		self.changed();
	}

	/// Clears the draft after a submit, remembering it in the prompt history:
	/// its text, folded pastes written out.
	pub fn take(&mut self) -> String {
		self.taken.clear();
		// Number in reading order, even after deletion or an insertion
		// before an earlier picture. History has no bytes to go with a label.
		let mut history = None;
		if !self.pictures.is_empty() {
			let mut plain = String::with_capacity(self.text.len());
			let mut numbered = String::with_capacity(self.text.len());
			let mut pictures = Vec::new();
			let mut start = 0;
			for (range, _, key, file) in self.pictures() {
				let before = &self.text[start..range.start];
				plain.push_str(before);
				numbered.push_str(before);
				pictures.push((key, file.clone()));
				numbered.push_str(&image_label(pictures.len()));
				start = range.end;
			}
			plain.push_str(&self.text[start..]);
			numbered.push_str(&self.text[start..]);
			history = Some(self.expand(&plain));
			self.text = numbered;
			self.pictures.clear();
			self.attachments.splice(..0, pictures);
		}
		let text = if self.folded.is_empty() {
			std::mem::take(&mut self.text)
		} else {
			let text = self.expand(&self.text);
			self.taken = self.pastes().map(|(_, p)| p.text.clone()).collect();
			self.text.clear();
			self.folded.clear();
			text
		};
		if let Some(vim) = &mut self.vim {
			vim.insert();
		}
		self.history.push(history.as_deref().unwrap_or(&text));
		self.undo.clear();
		self.redo.clear();
		self.last_edit = None;
		self.browse.reset();
		self.cursor = 0;
		self.byte_cursor = 0;
		self.changed();
		text
	}

	/// Types `s` at the caret; consecutive typing merges into one undo step.
	pub fn insert(&mut self, s: &str) {
		self.record(true);
		let at = self.at();
		self.text.insert_str(at, s);
		self.place(at + s.len());
		self.changed();
	}

	/// Replaces UTF-16 `[from, to)` with `s` as its own undo step, the caret
	/// after it: completions and pastes.
	pub fn splice(&mut self, from: usize, to: usize, s: &str) {
		self.replace(from, to, s, from + len16(s), false);
	}

	/// A TSP `edit` event from Tern's native editing; ignored when the text
	/// changed since Tern saw it (`len` differs).
	pub fn edit(&mut self, edit: &Edit) {
		if edit.len != len16(&self.text) {
			return;
		}
		if edit.from == edit.to && edit.text.is_empty() {
			self.place(byte_of(&self.text, edit.cursor));
			self.changed();
			return;
		}
		// Native typing arrives one character per edit: those join the typing
		// burst like keys do.
		let mut chars = edit.text.chars();
		let typed =
			edit.from == edit.to && chars.next().is_some_and(|c| c != '\n') && chars.next().is_none();
		self.replace(edit.from, edit.to, &edit.text, edit.cursor, typed);
	}

	/// Restores the text before the last undo step.
	pub fn undo(&mut self) {
		let Some(prev) = self.undo.pop_back() else {
			return;
		};
		let now = Snapshot {
			text:   std::mem::replace(&mut self.text, prev.text),
			cursor: self.byte_cursor,
		};
		self.redo.push(now);
		self.place(prev.cursor);
		self.last_edit = None;
		self.changed();
	}

	/// Reapplies the last undone step.
	pub fn redo(&mut self) {
		let Some(next) = self.redo.pop() else {
			return;
		};
		let now = Snapshot {
			text:   std::mem::replace(&mut self.text, next.text),
			cursor: self.byte_cursor,
		};
		self.undo.push_back(now);
		self.place(next.cursor);
		self.last_edit = None;
		self.changed();
	}

	/// Handles one editing key: readline motions and kills, history on ↑/↓
	/// at the first/last line, undo/redo, pastes and typing.
	pub fn key(&mut self, key: &Key) -> KeyResult {
		let Key { alt, ctrl, meta, shift, .. } = *key;
		let name = key.name.as_str();
		let at = self.at();
		let text = self.text.as_str();
		if name == "paste" {
			// One undo step of its own, never merged with the typing around it.
			let s = key
				.text
				.as_deref()
				.unwrap_or_default()
				.replace("\r\n", "\n")
				.replace('\r', "\n");
			self.paste(self.cursor, self.cursor, &s);
			return KeyResult::Handled;
		}
		// Ctrl+J is a line feed, as in Claude Code's prompt.
		if name == "enter" || key.is("ctrl+j") {
			if shift || alt || name == "j" {
				self.insert("\n");
				return KeyResult::Handled;
			}
			if text[..at].ends_with('\\') {
				self.splice(self.cursor - 1, self.cursor, "\n");
				return KeyResult::Handled;
			}
			return KeyResult::Submit;
		}
		// Ctrl+_ undoes too, as readline and Claude Code have it.
		if key.is("ctrl+_") {
			self.undo();
			return KeyResult::Handled;
		}
		if (ctrl || meta) && name == "z" {
			if shift {
				self.redo();
			} else {
				self.undo();
			}
			return KeyResult::Handled;
		}
		if ctrl && !meta && !alt {
			match name {
				"a" => self.move_to(line_start(text, at)),
				"e" => self.move_to(line_end(text, at)),
				"b" => self.move_to(prev_grapheme(text, at)),
				"f" => self.move_to(next_grapheme(text, at)),
				"d" => self.remove(at, next_grapheme(text, at)),
				"k" => {
					// At a line's end, kill the newline itself (readline joins the
					// lines).
					let end = line_end(text, at);
					let to = if end == at {
						next_grapheme(text, end)
					} else {
						end
					};
					self.cut(at, to);
				},
				"u" => self.cut(line_start(text, at), at),
				"w" | "backspace" => self.cut(prev_word(text, at), at),
				"y" => {
					if !self.kill.is_empty() {
						let kill = self.kill.clone();
						self.splice(self.cursor, self.cursor, &kill);
					}
				},
				"delete" => self.cut(at, next_word(text, at)),
				"home" => self.move_to(0),
				"end" => self.move_to(text.len()),
				"left" => self.move_to(prev_word(text, at)),
				"right" => self.move_to(next_word(text, at)),
				_ => return KeyResult::Ignored,
			}
			return KeyResult::Handled;
		}
		// Readline's Meta word keys (Alt+B/F/D), as terminals send them.
		if alt && !ctrl && !meta && matches!(name, "b" | "f" | "d") {
			match name {
				"b" => self.move_to(prev_word(text, at)),
				"f" => self.move_to(next_word(text, at)),
				_ => self.cut(at, next_word(text, at)),
			}
			return KeyResult::Handled;
		}
		match name {
			"backspace" if meta => self.cut(line_start(text, at), at),
			"backspace" => {
				let from = if alt {
					prev_word(text, at)
				} else {
					prev_grapheme(text, at)
				};
				self.remove(from, at);
			},
			"delete" => {
				let to = if alt {
					next_word(text, at)
				} else {
					next_grapheme(text, at)
				};
				self.remove(at, to);
			},
			"left" => self.move_to(if meta {
				line_start(text, at)
			} else if alt {
				prev_word(text, at)
			} else {
				prev_grapheme(text, at)
			}),
			"right" => self.move_to(if meta {
				line_end(text, at)
			} else if alt {
				next_word(text, at)
			} else {
				next_grapheme(text, at)
			}),
			"home" => self.move_to(line_start(text, at)),
			"end" => self.move_to(line_end(text, at)),
			"up" if meta => self.move_to(0),
			"up" => self.vertical(Dir::Up),
			"down" if meta => self.move_to(text.len()),
			"down" => self.vertical(Dir::Down),
			_ => match key.text.as_deref() {
				Some(s) if !ctrl && !meta => self.insert(s),
				_ => return KeyResult::Ignored,
			},
		}
		KeyResult::Handled
	}

	/// The prompts sent before, oldest first.
	pub fn history(&self) -> &[Sent] {
		self.history.items()
	}

	/// The line the caret is on.
	pub fn line(&self) -> &str {
		let at = self.at();
		&self.text[line_start(&self.text, at)..line_end(&self.text, at)]
	}

	/// The chat moved to `cwd`: prompts are remembered with it.
	pub fn moved(&mut self, cwd: PathBuf) {
		self.history.set_cwd(cwd);
	}

	/// Applies a native edit, turning dropped media paths into removable chips.
	pub fn edit_draft(&mut self, edit: &Edit) {
		if edit.text.len() > 1
			&& edit.len == len16(&self.text)
			&& self.attach_paths_at(&edit.text, edit.from, edit.to)
		{
			return;
		}
		// Tern's draft editor hands the whole draft back; anything else this
		// long was pasted.
		let whole = edit.from == 0 && edit.to == edit.len && edit.len > 0;
		if edit.len == len16(&self.text) && !whole && edit.text.len() > FOLD_LINES {
			return self.paste(edit.from, edit.to, &edit.text);
		}
		self.edit(edit);
	}

	/// Attaches pasted media and inserts other paths at the caret.
	pub fn attach_paths(&mut self, text: &str) -> bool {
		self.attach_paths_at(text, self.cursor, self.cursor)
	}

	fn attach_paths_at(&mut self, text: &str, from: usize, to: usize) -> bool {
		let Some((files, rest)) = crate::prompt::media_paths(text) else {
			return false;
		};
		for file in files {
			self.attach(file);
		}
		if from != to || !rest.is_empty() {
			self.splice(from, to, &rest);
		}
		true
	}

	/// Adds a pasted image or media file to the draft; a long paste its text
	/// holds folds again.
	pub fn attach(&mut self, attachment: Attachment) {
		if let Attachment::Pasted(text) = attachment {
			if let Some(at) = self.text.find(&text) {
				let id = self.folded.last().map_or(1, |p| p.id + 1);
				let paste = Folded { id, text };
				let end = at + paste.text.len();
				let caret = self.at();
				self.text.replace_range(at..end, &paste.label());
				self.place(if caret >= end {
					caret - paste.text.len() + paste.label().len()
				} else {
					caret.min(at)
				});
				self.folded.push(paste);
				self.changed();
			}
			return;
		}
		if matches!(attachment, Attachment::Media { .. })
			&& self.attachments.iter().any(|(_, a)| *a == attachment)
		{
			return;
		}
		self.attachments.push((self.rev, attachment));
		self.changed();
	}

	/// Removes the attachment identified by its chip's key.
	pub fn detach(&mut self, key: u64) {
		let found = self
			.pictures()
			.find(|(_, _, id, _)| *id == key)
			.map(|(range, ..)| range);
		if let Some(range) = found {
			return self.cut_out(range);
		}
		if let Some(index) = self.attachments.iter().position(|(id, _)| *id == key) {
			self.attachments.remove(index);
			self.changed();
		}
	}

	/// The attachments in order, keyed by the revision at which each was added.
	pub fn attachments(&self) -> &[(u64, Attachment)] {
		&self.attachments
	}

	/// Hands the attachments to a prompt, clearing them.
	pub fn take_attachments(&mut self) -> Vec<Attachment> {
		self.pictures.clear();
		let pastes = std::mem::take(&mut self.taken);
		if self.attachments.is_empty() && pastes.is_empty() {
			return Vec::new();
		}
		self.changed();
		self
			.attachments
			.drain(..)
			.map(|(_, file)| file)
			.chain(pastes.into_iter().map(Attachment::Pasted))
			.collect()
	}

	/// Takes bytes `range` out of the draft, with a space after it.
	pub fn cut_out(&mut self, range: Range<usize>) {
		let space = usize::from(self.text[range.end..].starts_with(' '));
		self.last_edit = None;
		self.remove(range.start, range.end + space);
	}

	/// Swaps the image at `key` for `data` of type `mime`, as drawn on in
	/// Tern.
	pub fn redraw(&mut self, key: u64, data: Vec<u8>, mime: String) {
		if let Some((_, attachment)) = self
			.attachments
			.iter_mut()
			.chain(&mut self.pictures)
			.find(|(id, _)| *id == key)
		{
			*attachment = Attachment::new(data, mime);
			self.changed();
		}
	}

	/// Uploads the images added since that have no thumbnail yet.
	pub fn upload_previews(&mut self, mut upload: impl FnMut(Vec<u8>, &str) -> Option<String>) {
		for (_, attachment) in self.attachments.iter_mut().chain(&mut self.pictures) {
			if matches!(attachment, Attachment::Image { preview: None, .. }) {
				attachment.upload_preview(&mut upload);
			}
		}
	}

	/// The caret's byte offset.
	pub(crate) const fn at(&self) -> usize {
		self.byte_cursor
	}

	/// `at` moved off the inside of a folded paste's label: to its start when
	/// `back`, else past it.
	fn snap(&self, at: usize, back: bool) -> usize {
		self
			.pastes()
			.map(|(range, _)| range)
			.chain(self.pictures().map(|(range, ..)| range))
			.find(|range| range.start < at && at < range.end)
			.map_or(at, |range| if back { range.start } else { range.end })
	}

	/// Puts the caret at byte offset `byte`.
	fn place(&mut self, byte: usize) {
		self.byte_cursor = byte;
		self.cursor = len16(&self.text[..byte]);
	}

	/// Replaces UTF-16 `[from, to)` with `s`, the caret at UTF-16 `cursor`.
	fn replace(&mut self, from: usize, to: usize, s: &str, cursor: usize, merge: bool) {
		self.record(merge);
		let from = byte_of(&self.text, from);
		let to = byte_of(&self.text, to).max(from);
		let (start, end) = (self.snap(from, true), self.snap(to, false));
		self.text.replace_range(start..end, s);
		self.place(if start == from {
			byte_of(&self.text, cursor)
		} else {
			start + s.len()
		});
		self.changed();
	}

	/// Applies Vim's edit: `text` in place of the draft as one undo step, the
	/// caret at byte `at`. What it changes of a folded paste's label takes the
	/// whole label. `typing`: what is typed next joins the step.
	pub(crate) fn rewrite(&mut self, text: &str, at: usize, typing: bool) {
		let old = self.text.as_bytes();
		let new = text.as_bytes();
		let same = |(a, b): &(&u8, &u8)| a == b;
		let head = old.iter().zip(new).take_while(same).count();
		let head = self.text.floor_char_boundary(head);
		let tail = old[head..]
			.iter()
			.rev()
			.zip(new[head..].iter().rev())
			.take_while(same)
			.count();
		let to = self.text.ceil_char_boundary(self.text.len() - tail);
		let tail = self.text.len() - to;
		let with = &text[head..text.len() - tail];
		let (start, end) = (self.snap(head, true), self.snap(to, false));
		self.record(false);
		self.text.replace_range(start..end, with);
		self.place(if (start, end) == (head, to) {
			at
		} else {
			(start + with.len()).min(self.text.len())
		});
		self.last_edit = typing.then(Instant::now);
		self.changed();
	}

	/// Whether the caret is on the draft's first (`Up`) or last line.
	pub(crate) fn on_edge(&self, dir: Dir) -> bool {
		match dir {
			Dir::Up => line_start(&self.text, self.at()) == 0,
			Dir::Down => line_end(&self.text, self.at()) == self.text.len(),
		}
	}

	/// Moves the caret to line `dir`, or past the first/last line into the
	/// prompt history, falling back to the text's start or end when history
	/// does not step.
	fn vertical(&mut self, dir: Dir) {
		let text = self.text.as_str();
		let at = self.at();
		let start = line_start(text, at);
		let end = line_end(text, at);
		let edge = match dir {
			Dir::Up => start == 0,
			Dir::Down => end == text.len(),
		};
		if edge {
			if !self.browse_history(dir) {
				let to = match dir {
					Dir::Up => 0,
					Dir::Down => self.text.len(),
				};
				self.move_to(to);
			}
			return;
		}
		let col = len16(&text[start..at]);
		let target = match dir {
			Dir::Up => line_start(text, prev_grapheme(text, start)),
			Dir::Down => next_grapheme(text, end),
		};
		let line = &text[target..line_end(text, target)];
		// The same UTF-16 column can fall inside a wider grapheme (an emoji) on
		// the target line.
		let to = target + segment::snap(line, byte_of(line, col));
		self.move_to(to);
	}

	/// Steps through the prompt history; stepping past the newest entry
	/// restores the unsent draft. Returns whether history stepped.
	pub(crate) fn browse_history(&mut self, dir: Dir) -> bool {
		let Some(text) = self.browse.step(&self.history, &self.text, dir) else {
			return false;
		};
		self.text = text;
		self.place(self.text.len());
		self.changed();
		true
	}

	/// Moves the caret to byte offset `to`, ending the typing burst.
	pub(crate) fn move_to(&mut self, to: usize) {
		let to = self.snap(to, to < self.at());
		if to != self.at() {
			self.place(to.min(self.text.len()));
			self.last_edit = None;
			self.changed();
		}
	}

	/// Deletes bytes `[from, to)` as part of the typing burst.
	fn remove(&mut self, from: usize, to: usize) {
		if from == to {
			return;
		}
		let (from, to) = (self.snap(from, true), self.snap(to, false));
		self.record(true);
		self.text.replace_range(from..to, "");
		self.place(from);
		self.changed();
	}

	/// Deletes bytes `[from, to)` into the kill ring, as its own undo step.
	fn cut(&mut self, from: usize, to: usize) {
		if from >= to {
			return;
		}
		let (from, to) = (self.snap(from, true), self.snap(to, false));
		self.kill = self.text[from..to].to_owned();
		self.record(false);
		self.text.replace_range(from..to, "");
		self.place(from);
		self.changed();
	}

	/// Saves an undo step; a typing burst (`merge`) within
	/// [`UNDO_MERGE`] of the last one joins it.
	fn record(&mut self, merge: bool) {
		let now = Instant::now();
		// Under Vim one stay in insert mode is one step, however long.
		let burst = self
			.last_edit
			.is_some_and(|last| self.vim.is_some() || now.duration_since(last) <= UNDO_MERGE);
		if !merge || !burst || self.undo.is_empty() {
			self
				.undo
				.push_back(Snapshot { text: self.text.clone(), cursor: self.byte_cursor });
			if self.undo.len() > UNDO_LIMIT {
				self.undo.pop_front();
			}
		}
		self.last_edit = merge.then_some(now);
		self.redo.clear();
		self.browse.reset();
	}

	/// Has the composer drawn again: Vim's mode moved, the text did not.
	pub(crate) const fn touch(&mut self) {
		self.changed();
	}

	/// Marks a change for the next render.
	const fn changed(&mut self) {
		self.rev += 1;
	}
}

/// `text`'s length in UTF-16 units.
fn len16(text: &str) -> usize {
	text.chars().map(char::len_utf16).sum()
}

/// The byte offset of UTF-16 offset `at` in `text`: clamped to its end, and
/// back to the character's start inside a surrogate pair.
fn byte_of(text: &str, at: usize) -> usize {
	let mut units = 0;
	for (i, c) in text.char_indices() {
		let next = units + c.len_utf16();
		if next > at {
			return i;
		}
		units = next;
	}
	text.len()
}

/// The start of the line holding byte offset `at`.
fn line_start(text: &str, at: usize) -> usize {
	segment::line_at(text, at).0
}

/// The end of the line holding byte offset `at` (its newline).
fn line_end(text: &str, at: usize) -> usize {
	segment::line_at(text, at).1
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn mixed_drop_keeps_other_paths_in_the_edited_range() {
		let dir = tempfile::tempdir().unwrap();
		let pdf = dir.path().join("brief.pdf");
		let notes = dir.path().join("my notes.txt");
		std::fs::write(&pdf, b"%PDF").unwrap();
		std::fs::write(&notes, b"notes").unwrap();
		let text = format!("'{}'", notes.display());
		let mut composer = Composer::new(History::default());
		composer.set("see this.", None);
		composer.edit_draft(&Edit {
			text: format!("{text} '{}'", pdf.display()),
			from: 4,
			to: 8,
			len: 9,
			..Edit::default()
		});
		assert_eq!(composer.text, format!("see {text}."));
		assert!(
			matches!(composer.attachments(), [(_, Attachment::Media { path, .. })] if *path == pdf)
		);
	}

	fn key(name: &str) -> Key {
		Key::named(name)
	}

	fn typed(c: &mut Composer, text: &str) {
		for ch in text.chars() {
			c.key(&Key { text: Some(ch.to_string()), ..Key::named(ch.to_string()) });
		}
	}

	fn history(items: &[&str]) -> History {
		let mut history = History::default();
		for item in items {
			history.push(item);
		}
		history
	}

	#[test]
	fn ignores_an_edit_whose_len_is_stale() {
		let mut c = Composer::new(History::default());
		c.set("hello", None);
		let mut edit =
			Edit { from: 0, to: 0, text: "X".into(), cursor: 1, len: 4, ..Edit::default() };
		c.edit(&edit);
		assert_eq!(c.text, "hello");
		edit.len = 5;
		c.edit(&edit);
		assert_eq!(c.text, "Xhello");
		assert_eq!(c.cursor, 1);
	}

	#[test]
	fn a_typing_burst_is_one_undo_step_until_the_window_passes() {
		let mut c = Composer::new(History::default());
		typed(&mut c, "abc");
		// Two seconds pass before the next keys.
		c.last_edit = c
			.last_edit
			.and_then(|t| t.checked_sub(Duration::from_secs(2)));
		typed(&mut c, "de");
		c.undo();
		assert_eq!(c.text, "abc");
		c.undo();
		assert_eq!(c.text, "");
		c.redo();
		assert_eq!(c.text, "abc");
	}

	#[test]
	fn ctrl_j_breaks_the_line_and_ctrl_underscore_undoes_as_in_claude_code() {
		let ctrl = |name: &str| Key { ctrl: true, ..Key::named(name) };
		let mut c = Composer::new(History::default());
		typed(&mut c, "one");
		assert_eq!(c.key(&ctrl("j")), KeyResult::Handled, "Ctrl+J doesn't send");
		typed(&mut c, "two");
		assert_eq!(c.text, "one\ntwo");
		assert_eq!(c.key(&ctrl("enter")), KeyResult::Submit);
		c.set("", None);
		c.key(&ctrl("_"));
		assert_eq!(c.text, "one\ntwo", "a cleared draft comes back");
	}

	#[test]
	fn history_browse_restores_the_unsent_draft() {
		let mut c = Composer::new(history(&["first", "second"]));
		typed(&mut c, "draft");
		c.key(&key("up"));
		assert_eq!(c.text, "second");
		c.key(&key("up"));
		assert_eq!(c.text, "first");
		c.key(&key("down"));
		c.key(&key("down"));
		assert_eq!(c.text, "draft");
		assert_eq!(c.take(), "draft");
		c.key(&key("up"));
		assert_eq!(c.text, "draft", "a sent prompt joins the history");
	}

	#[test]
	fn unicode_motion_and_undo_keep_wire_cursor_in_sync() {
		let mut c = Composer::new(History::default());
		c.set("a👩‍💻b", None);
		c.key(&key("left"));
		c.key(&key("backspace"));
		assert_eq!(c.text, "ab");
		assert_eq!(c.cursor, 1);
		c.undo();
		assert_eq!(c.text, "a👩‍💻b");
		assert_eq!(c.cursor, 6);
		c.redo();
		assert_eq!(c.cursor, 1);
	}

	#[test]
	fn moves_between_lines_before_reaching_history() {
		let mut c = Composer::new(history(&["old"]));
		c.set("one\ntwo", None);
		c.key(&key("up"));
		assert_eq!(c.text, "one\ntwo");
		assert_eq!(c.cursor, 3);
	}

	#[test]
	fn down_on_last_line_moves_to_end_when_not_browsing_history() {
		let mut c = Composer::new(history(&["old"]));
		c.set("first line\nsecond line", Some(14));
		c.key(&key("down"));
		assert_eq!(c.text, "first line\nsecond line");
		assert_eq!(c.cursor, len16("first line\nsecond line"));
	}

	#[test]
	fn up_on_first_line_moves_to_start_when_history_cannot_step() {
		let mut c = Composer::new(History::default());
		c.set("first line\nsecond line", Some(5));
		c.key(&key("up"));
		assert_eq!(c.cursor, 0);

		let mut c = Composer::new(history(&["oldest"]));
		c.key(&key("up"));
		assert_eq!(c.text, "oldest");
		assert_eq!(c.cursor, 6);
		c.key(&key("up"));
		assert_eq!(c.text, "oldest");
		assert_eq!(c.cursor, 0);
	}

	#[test]
	fn editing_a_recalled_prompt_ends_history_browsing() {
		let mut c = Composer::new(history(&["old"]));
		typed(&mut c, "draft");
		c.key(&key("up"));
		assert_eq!(c.text, "old");
		typed(&mut c, " edited");
		c.key(&key("left"));
		c.key(&key("left"));
		c.key(&key("down"));
		assert_eq!(c.text, "old edited");
		assert_eq!(c.cursor, len16("old edited"));
	}

	/// A draft reading `see <label> ` with a 12-line paste folded in it.
	fn pasted() -> (Composer, String) {
		let mut c = Composer::new(History::default());
		typed(&mut c, "see ");
		let text = "line\n".repeat(12);
		c.key(&Key { text: Some(text.clone()), ..key("paste") });
		(c, text)
	}

	#[test]
	fn a_long_paste_folds_and_is_sent_and_remembered_whole() {
		let (mut c, text) = pasted();
		assert_eq!(c.text, "see \u{f15c} #1 ");
		typed(&mut c, "ok");
		let whole = format!("see {text} ok");
		assert_eq!(c.take(), whole);
		assert_eq!(c.pastes().count(), 0);
		c.key(&key("up"));
		assert_eq!(c.text, whole.trim(), "the history has no label left dangling");
	}

	#[test]
	fn a_label_goes_whole_and_comes_back_with_undo() {
		let (mut c, text) = pasted();
		c.key(&key("backspace"));
		c.key(&key("backspace"));
		assert_eq!(c.text, "see ");
		c.undo();
		assert_eq!(c.expand(&c.text), format!("see {text} "));
		// The caret steps over it.
		c.move_to(c.text.len() - 1);
		c.key(&key("left"));
		assert_eq!(c.at(), 4);
	}

	#[test]
	fn an_edited_paste_is_sent_as_edited_and_an_emptied_one_is_gone() {
		let (mut c, _) = pasted();
		c.edit_paste(1, "short".into());
		assert_eq!(c.expand(&c.text), "see short ");
		c.edit_paste(1, String::new());
		assert_eq!(c.text, "see  ");
	}

	/// The composer with Vim on after `keys`, `esc` between brackets.
	fn vim(text: &str, keys: &str) -> Composer {
		let mut c = Composer::new(history(&["old"]));
		c.set(text, None);
		c.set_vim(true);
		press(&mut c, keys);
		c
	}

	fn press(c: &mut Composer, keys: &str) {
		for k in keys.chars() {
			let k = match k {
				'\u{1b}' => key("escape"),
				k => Key { text: Some(k.to_string()), ..Key::named(k.to_lowercase().to_string()) },
			};
			if c.vim_key(&k).is_none() {
				c.key(&k);
			}
		}
	}

	#[test]
	fn vim_types_first_then_edits_with_counts_operators_and_undo() {
		let mut c = vim("", "one two three\u{1b}02dw");
		assert_eq!(c.text, "three");
		press(&mut c, "u");
		assert_eq!(c.text, "one two three");
		press(&mut c, "$bcwfour\u{1b}");
		assert_eq!(c.text, "one two four");
		press(&mut c, "u");
		assert_eq!(c.text, "one two three", "a change and what it typed are one step");
		press(&mut c, "0vey$p");
		assert_eq!(c.text, "one two threeone");
	}

	#[test]
	fn vim_leaves_the_chat_its_keys_and_the_prompt_history() {
		let mut c = vim("draft", "\u{1b}");
		assert!(c.vim_key(&key("escape")).is_none(), "Esc in normal mode is the chat's");
		assert!(c.vim_key(&key("enter")).is_none(), "Enter sends");
		press(&mut c, "k");
		assert_eq!(c.text, "old");
		press(&mut c, "j");
		assert_eq!(c.text, "draft");
		c.take();
		press(&mut c, "x");
		assert_eq!(c.text, "x", "the next prompt starts ready to type");
	}

	#[test]
	fn vim_deletes_a_folded_paste_whole() {
		let (mut c, _) = pasted();
		c.set_vim(true);
		press(&mut c, "\u{1b}bx");
		assert!(!c.text.contains(PASTE_ICON) && !c.text.contains('#'), "{:?}", c.text);
	}

	#[test]
	fn inline_pictures_keep_their_order_when_deleted_undone_and_queued() {
		let mut editor = Composer::new(History::default());
		let one = Attachment::new(vec![1], "image/png".into());
		let two = Attachment::new(vec![2], "image/png".into());
		editor.set("A B", None);
		editor.paste_attachment(one.clone());
		editor.move_to(1);
		editor.paste_attachment(two.clone());
		editor.key(&key("backspace"));
		editor.key(&key("backspace"));
		assert_eq!(editor.text, "A B\u{f03e} #1 ");
		editor.undo();
		let text = editor.take();
		let files = editor.take_attachments();
		assert_eq!(files, [two.clone(), one.clone()]);
		assert_eq!(text, "A\u{f03e} #1  B\u{f03e} #2 ");
		editor.paste_attachment(one.clone());
		editor.restore(&text, files);
		let _ = editor.take();
		assert_eq!(editor.take_attachments(), [two, one.clone(), one]);
	}

	#[test]
	fn a_queued_prompt_taken_back_folds_its_paste_again() {
		let (mut c, text) = pasted();
		let sent = c.take();
		let kept = c.take_attachments();
		c.set(sent, None);
		for attachment in kept {
			c.attach(attachment);
		}
		assert_eq!(c.text, "see \u{f15c} #1 ");
		assert_eq!(c.expand(&c.text), format!("see {text} "));
		assert!(c.take_attachments().is_empty(), "the draft holds it, not a chip");
	}
}
