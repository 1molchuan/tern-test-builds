//! Edit Cell's Binary mode: an editable hex editor (DB4S's `QHexEdit`).
//!
//! ```text
//! 0000  89 50 4e 47 0d 0a 1a 0a  00 00 00 0d 49 48 44 52  .PNG........IHDR
//! ```
//!
//! Rows of sixteen bytes: the offset, the bytes in hex (a gap after the
//! eighth) and as ASCII (dots for the rest). Rows are a pool of absolutely
//! placed elements refilled as the box scrolls, so a large blob costs the
//! rows on screen. The editor is an edit context: typing goes to the side
//! the caret is in — hex digits in the hex side (high nibble, then low),
//! characters in the ASCII side — inserting bytes, or overwriting them
//! while the sheet's shared mode overwrites (Insert or the foot's chip,
//! handled by the sheet). Tab
//! changes sides; arrows move a byte (↑↓ a row, ⇞⇟ a page, Home/End the
//! row, ⌘↑↓ the ends), ⇧ extends the selection, a drag selects; ⌫ and
//! ⌦ delete the selection or a byte; ⌘A selects all; ⌘C copies the
//! selection as hex (the ASCII side: as text); a paste inserts hex digits
//! in the hex side (else the text's bytes); ⌘Z/⇧⌘Z undo and redo.

use std::{collections::VecDeque, ops::Range};

use stencil_encoding::hex;
use stencil_i18n::tr;
use stencil_ui::{
	BeforeInput, EditCommand, EditContext, Event, Key, NodeId, PointerButton, Ui,
	css::Property as P, ui,
};

use crate::view::Tern;

/// Row height (px, the sheet's: on screen times its zoom).
pub const ROW_H: f32 = 20.0;
/// Rows kept beyond the visible ones.
const SPARE: usize = 2;
/// Undo steps kept.
const UNDO: usize = 64;

/// Which side of a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
	/// The hex digits.
	Hex,
	/// The ASCII characters.
	Ascii,
}

/// One undoable edit: replaces the bytes `cut` at `at` with `put`.
/// Applying it yields the edit that reverts it, so undo and redo share it.
struct Step {
	/// Where the edit starts.
	at:    usize,
	/// The bytes there now, removed.
	cut:   Vec<u8>,
	/// The bytes put in their place.
	put:   Vec<u8>,
	/// The caret once applied.
	caret: usize,
}

/// Bytes an `n`-byte write at `at` of `len` bytes replaces: those it lands
/// on when overwriting, none when inserting.
fn overwritten(len: usize, at: usize, n: usize, overwrite: bool) -> usize {
	if overwrite {
		n.min(len.saturating_sub(at))
	} else {
		0
	}
}

impl Step {
	/// Applies it to `bytes` (the caret now `caret`); the step that reverts it.
	fn apply(self, bytes: &mut Vec<u8>, caret: usize) -> Self {
		let Self { at, cut, put, .. } = self;
		bytes
			.splice(at..at + cut.len(), put.iter().copied())
			.for_each(drop);
		Self { at, cut: put, put: cut, caret }
	}
}

/// One pooled row.
struct Row {
	/// The row element.
	root:  NodeId,
	/// Its offset.
	off:   NodeId,
	/// Its sixteen hex cells.
	hex:   Vec<NodeId>,
	/// Its sixteen ASCII cells.
	ascii: Vec<NodeId>,
	/// The data row it shows (`usize::MAX`: none).
	shows: usize,
}

/// The hex editor.
pub struct HexEditor {
	/// `.sq-hex`, the edit context.
	pub root:    NodeId,
	/// The scroll container.
	scroller:    NodeId,
	/// Sized to every row.
	spacer:      NodeId,
	/// The pool.
	rows:        Vec<Row>,
	/// The block (handlers find the editor through it).
	id:          u64,
	/// The bytes.
	bytes:       Vec<u8>,
	/// The caret's byte (`bytes.len()`: after the last).
	caret:       usize,
	/// The caret is on the low nibble.
	low:         bool,
	/// The selection's other end.
	anchor:      Option<usize>,
	/// The side the caret is in.
	side:        Side,
	/// Typing overwrites (else inserts).
	overwrite:   bool,
	/// Edits are refused.
	read_only:   bool,
	/// A pointer drag selects.
	dragging:    bool,
	/// Edits that revert the last ones, newest last, for undo.
	undo:        VecDeque<Step>,
	/// Edits that redo what was undone, newest last.
	redo:        Vec<Step>,
	/// Bumps with every edit.
	pub version: u64,
	/// Offset digits.
	digits:      usize,
}

impl HexEditor {
	/// Mounts an empty editor of block `id` into `parent`.
	pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> Self {
		let r = ui!(ui, parent =>
			<div class="sq-hex" tabindex="0" role="textbox" aria-label={tr!("sqlite.cell_hex.bytes")} aria-multiline="true"
				on:keydown={move |app: &mut Tern, ev| key(app, id, ev)}
				on:pointerdown={move |app: &mut Tern, ev| pressed(app, id, ev)}
				on:pointerup={move |app: &mut Tern, _| pointer_up(app, id)}>
				<div ref=scroller class="sq-hex-scroll" on:scroll={move |app: &mut Tern, _| scrolled(app, id)}>
					<div ref=spacer class="sq-hex-space"/>
				</div>
			</div>
		);
		ui.style(r.root).var("--sq-hex-row", &format!("{ROW_H}px"));
		ui.set_edit_context(r.root, Some(EditContext { multiline: true, read_only: false }));
		ui.on(r.root, stencil_ui::EventKind::BeforeInput, move |app: &mut Tern, ev: &mut Event| {
			before_input(app, id, ev);
		});
		Self {
			root: r.root,
			scroller: r.scroller,
			spacer: r.spacer,
			rows: Vec::new(),
			id,
			bytes: Vec::new(),
			caret: 0,
			low: false,
			anchor: None,
			side: Side::Hex,
			overwrite: false,
			read_only: false,
			dragging: false,
			undo: VecDeque::new(),
			redo: Vec::new(),
			version: 0,
			digits: 4,
		}
	}

	/// Shows `bytes` (the history starts over, the caret at the start).
	pub fn set_bytes(&mut self, ui: &mut Ui<Tern>, bytes: Vec<u8>) {
		self.bytes = bytes;
		self.caret = 0;
		self.low = false;
		self.anchor = None;
		self.undo.clear();
		self.redo.clear();
		self.digits = address_digits(self.bytes.len());
		ui.set_scroll(self.scroller, 0.0, 0.0);
		self.render(ui);
	}

	/// The bytes.
	pub fn bytes(&self) -> &[u8] {
		&self.bytes
	}

	/// Refuses edits (or allows them again).
	pub fn set_read_only(&mut self, ui: &mut Ui<Tern>, read_only: bool) {
		self.read_only = read_only;
		ui.set_edit_context(self.root, Some(EditContext { multiline: true, read_only }));
		ui.toggle_class(self.root, "ro", read_only);
		self.render(ui);
	}

	/// Makes typing overwrite bytes (or insert them): the sheet's shared
	/// mode (DB4S: Insert).
	pub fn set_overwrite(&mut self, ui: &mut Ui<Tern>, overwrite: bool) {
		self.overwrite = overwrite;
		self.render(ui);
	}

	/// The selected bytes (empty: none).
	pub fn selection(&self) -> Range<usize> {
		match self.anchor {
			Some(a) if a != self.caret => a.min(self.caret)..a.max(self.caret).min(self.bytes.len()),
			_ => self.caret..self.caret,
		}
	}

	/// The selection, or everything without one, as a readable dump
	/// (Copy Hex and ASCII).
	pub fn dump(&self) -> String {
		let sel = self.selection();
		let bytes = if sel.is_empty() {
			&self.bytes[..]
		} else {
			&self.bytes[sel]
		};
		stencil_db::sqlite::data::hex_dump(bytes)
	}

	/// The selection as hex digits (`48 65 6c`), or as text on the ASCII
	/// side; `None` without a selection.
	pub fn copied(&self) -> Option<String> {
		let sel = self.selection();
		if sel.is_empty() {
			return None;
		}
		let bytes = &self.bytes[sel];
		Some(match self.side {
			Side::Hex => bytes
				.iter()
				.map(|b| format!("{b:02x}"))
				.collect::<Vec<_>>()
				.join(" "),
			Side::Ascii => String::from_utf8_lossy(bytes).into_owned(),
		})
	}

	/// Puts the caret at byte `offset` in the hex side and shows it.
	#[cfg(native)]
	pub fn goto(&mut self, ui: &mut Ui<Tern>, offset: usize) {
		self.side = Side::Hex;
		self.move_to(offset, false);
		self.reveal(ui);
		self.render(ui);
	}

	/// Types `text` at the caret as the keyboard would (hex digits in the
	/// hex side).
	#[cfg(native)]
	pub fn type_text(&mut self, ui: &mut Ui<Tern>, text: &str) {
		if !self.read_only && self.typed(text) {
			self.reveal(ui);
			self.render(ui);
		}
	}

	/// Gives it keyboard focus.
	pub fn focus(&self, ui: &mut Ui<Tern>) {
		ui.focus(self.root);
	}

	/// Whether it (or a row) has keyboard focus.
	pub fn focused(&self, ui: &Ui<Tern>) -> bool {
		ui.focused()
			.is_some_and(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root))
	}

	/// The caret's byte and side, for the foot.
	pub const fn caret(&self) -> (usize, Side) {
		(self.caret, self.side)
	}

	/// Rows the data takes (one more for the append slot when editable
	/// and the last row is full).
	fn row_count(&self) -> usize {
		let slots = self.bytes.len() + usize::from(!self.read_only);
		slots.div_ceil(16).max(1)
	}

	/// Refills the pool for the scroll position.
	pub fn render(&mut self, ui: &mut Ui<Tern>) {
		let count = self.row_count();
		ui.style(self.spacer).set(P::Height, count as f32 * ROW_H);
		let [top, height] = self.viewport(ui);
		let height = height.max(ROW_H * 8.0);
		let first = (top / ROW_H).floor().max(0.0) as usize;
		let visible = (height / ROW_H).ceil() as usize + SPARE;
		while self.rows.len() < visible {
			let slot = self.rows.len();
			self.rows.push(mount_row(ui, self.spacer, self.id, slot));
		}
		let sel = self.selection();
		for (slot, row) in self.rows.iter_mut().enumerate() {
			let r = first + slot;
			if r >= count {
				if row.shows != usize::MAX {
					ui.toggle_class(row.root, "off", true);
					row.shows = usize::MAX;
				}
				continue;
			}
			ui.toggle_class(row.root, "off", false);
			if row.shows != r {
				ui.style(row.root).set(P::Top, r as f32 * ROW_H);
				ui.set_text(row.off, &format!("{:0w$x}", r * 16, w = self.digits));
				row.shows = r;
			}
			for col in 0..16 {
				let at = r * 16 + col;
				let byte = self.bytes.get(at).copied();
				let (h, a) = match byte {
					Some(b) => (
						format!("{b:02x}"),
						String::from(if (0x20..0x7f).contains(&b) {
							char::from(b)
						} else {
							'.'
						}),
					),
					None => (String::new(), String::new()),
				};
				ui.set_text(row.hex[col], &h);
				ui.set_text(row.ascii[col], &a);
				let selected = sel.contains(&at);
				let cur = at == self.caret;
				let slot_here = byte.is_none() && at == self.bytes.len() && !self.read_only;
				for (node, side) in [(row.hex[col], Side::Hex), (row.ascii[col], Side::Ascii)] {
					ui.toggle_class(node, "sel", selected);
					ui.toggle_class(node, "cur", cur && side == self.side);
					ui.toggle_class(node, "cur2", cur && side != self.side);
					ui.toggle_class(node, "lo", cur && self.low && side == Side::Hex);
					ui.toggle_class(node, "slot", slot_here);
					ui.toggle_class(node, "none", byte.is_none() && !slot_here);
				}
				ui.toggle_class(row.hex[col], "zero", byte == Some(0));
				ui.toggle_class(row.ascii[col], "np", byte.is_some_and(|b| !(0x20..0x7f).contains(&b)));
			}
		}
		ui.toggle_class(self.root, "ovr", self.overwrite);
	}

	/// The scroller's scroll top and height in the view's px (window px
	/// over its zoom: the sheet follows the font size).
	fn viewport(&self, ui: &mut Ui<Tern>) -> [f32; 2] {
		let z = ui.zoom_of(self.scroller);
		[z.local(ui.node(self.scroller).scroll[1]), z.local(ui.box_size(self.scroller).h)]
	}

	/// Scrolls so the caret's row shows.
	fn reveal(&self, ui: &mut Ui<Tern>) {
		let row = self.caret / 16;
		let [top, height] = self.viewport(ui);
		let y = row as f32 * ROW_H;
		let new = if y < top {
			y
		} else if y + ROW_H > top + height && height > 0.0 {
			y + ROW_H - height
		} else {
			top
		};
		if (new - top).abs() > 0.5 {
			let top = ui.zoom_of(self.scroller).window(new);
			ui.set_scroll(self.scroller, 0.0, top);
		}
	}

	/// Moves the caret to `at` (extending the selection with `extend`).
	fn move_to(&mut self, at: usize, extend: bool) {
		let at = at.min(self.bytes.len());
		if extend {
			self.anchor.get_or_insert(self.caret);
		} else {
			self.anchor = None;
		}
		self.caret = at;
		self.low = false;
	}

	/// Records an undo step (the caret as it is now) and drops the redo ones.
	fn record(&mut self, at: usize, cut: Vec<u8>, put: Vec<u8>) {
		self
			.undo
			.push_back(Step { at, cut, put, caret: self.caret });
		if self.undo.len() > UNDO {
			self.undo.pop_front();
		}
		self.redo.clear();
		self.version += 1;
	}

	/// Replaces `cut` bytes at `at` with `put`, as one undo step. The caret
	/// and selection are the caller's to move after.
	fn splice(&mut self, at: usize, cut: usize, put: &[u8]) {
		let old: Vec<u8> = self
			.bytes
			.splice(at..at + cut, put.iter().copied())
			.collect();
		self.record(at, put.to_vec(), old);
	}

	/// Puts `new` bytes at the caret (over the selection), overwriting or
	/// inserting.
	fn put(&mut self, new: &[u8]) {
		let sel = self.selection();
		let (at, cut) = if sel.is_empty() {
			(self.caret, overwritten(self.bytes.len(), self.caret, new.len(), self.overwrite))
		} else {
			(sel.start, sel.len())
		};
		self.splice(at, cut, new);
		if !sel.is_empty() {
			self.anchor = None;
		}
		self.caret = at + new.len();
		self.low = false;
	}

	/// Deletes the selection, else the byte before (`back`) or at the
	/// caret.
	fn erase(&mut self, back: bool) {
		let sel = self.selection();
		let (at, cut) = if !sel.is_empty() {
			(sel.start, sel.len())
		} else if back && self.caret > 0 {
			(self.caret - 1, 1)
		} else if !back && self.caret < self.bytes.len() {
			(self.caret, 1)
		} else {
			(self.caret, 0)
		};
		self.splice(at, cut, &[]);
		if !sel.is_empty() {
			self.anchor = None;
		}
		self.caret = at;
		self.low = false;
	}

	/// Types hex digit `d` at the caret: the high nibble, then the low one.
	fn nibble(&mut self, d: u8) {
		let at = self.caret;
		if self.low && at < self.bytes.len() {
			let old = self.bytes[at];
			let new = (old & 0xf0) | d;
			self.bytes[at] = new;
			// The high nibble's step covers the whole byte.
			match self.undo.back_mut() {
				Some(step) if step.at == at && step.cut.len() == 1 => {
					step.cut[0] = new;
					self.version += 1;
				},
				_ => self.record(at, vec![new], vec![old]),
			}
			self.caret += 1;
			self.low = false;
			return;
		}
		let sel = self.selection();
		if !sel.is_empty() {
			self.splice(sel.start, sel.len(), &[d << 4]);
			self.anchor = None;
			self.caret = sel.start;
		} else if self.overwrite && at < self.bytes.len() {
			self.splice(at, 1, &[(d << 4) | (self.bytes[at] & 0x0f)]);
		} else {
			self.splice(at, 0, &[d << 4]);
		}
		self.low = true;
	}

	/// Undoes (or redoes) the last edit; whether there was one.
	fn step(&mut self, undo: bool) -> bool {
		let step = if undo {
			self.undo.pop_back()
		} else {
			self.redo.pop()
		};
		let Some(step) = step else {
			return false;
		};
		let caret = step.caret;
		let back = step.apply(&mut self.bytes, self.caret);
		if undo {
			self.redo.push(back);
		} else {
			self.undo.push_back(back);
		}
		self.move_to(caret, false);
		self.version += 1;
		true
	}

	/// Typed `text`; whether anything changed.
	fn typed(&mut self, text: &str) -> bool {
		match self.side {
			Side::Hex => {
				let mut changed = false;
				for c in text.chars() {
					if let Some(d) = c.to_digit(16) {
						self.nibble(d as u8);
						changed = true;
					}
				}
				changed
			},
			Side::Ascii => {
				let bytes: Vec<u8> = text.bytes().collect();
				if bytes.is_empty() {
					return false;
				}
				self.put(&bytes);
				true
			},
		}
	}

	/// Pasted `text`: hex digits in the hex side (when it holds only
	/// those, spaces and `0x`), else its bytes.
	fn pasted(&mut self, text: &str) -> bool {
		let hex = if self.side == Side::Hex {
			parse_hex(text)
		} else {
			None
		};
		match hex {
			Some(bytes) => {
				self.put(&bytes);
				true
			},
			None if !text.is_empty() => {
				self.put(text.as_bytes());
				true
			},
			None => false,
		}
	}

	/// Runs a text-system command; whether the bytes changed.
	fn command(&mut self, cmd: EditCommand) -> Option<bool> {
		let len = self.bytes.len();
		let row_start = self.caret / 16 * 16;
		match cmd {
			EditCommand::MoveLeft { extend } => self.move_to(self.caret.saturating_sub(1), extend),
			EditCommand::MoveRight { extend } => self.move_to(self.caret + 1, extend),
			EditCommand::MoveWordLeft { extend } => self.move_to(self.caret.saturating_sub(8), extend),
			EditCommand::MoveWordRight { extend } => self.move_to(self.caret + 8, extend),
			EditCommand::MoveUp { extend } => self.move_to(self.caret.saturating_sub(16), extend),
			EditCommand::MoveDown { extend } => self.move_to((self.caret + 16).min(len), extend),
			EditCommand::MoveLineStart { extend } | EditCommand::MoveParagraphBackward { extend } => {
				self.move_to(row_start, extend);
			},
			EditCommand::MoveLineEnd { extend } | EditCommand::MoveParagraphForward { extend } => {
				self.move_to((row_start + 15).min(len), extend);
			},
			EditCommand::MoveDocStart { extend } | EditCommand::PageUp { extend } => {
				self.move_to(0, extend);
			},
			EditCommand::MoveDocEnd { extend } | EditCommand::PageDown { extend } => {
				self.move_to(len, extend);
			},
			EditCommand::SelectAll => {
				self.anchor = Some(0);
				self.caret = len;
				self.low = false;
			},
			EditCommand::InsertTab => {
				self.side = if self.side == Side::Hex {
					Side::Ascii
				} else {
					Side::Hex
				};
				self.low = false;
			},
			EditCommand::Cancel => {
				self.anchor = None;
				return None;
			},
			EditCommand::DeleteBackward
			| EditCommand::DeleteWordBackward
			| EditCommand::DeleteToLineStart => {
				if self.read_only {
					return Some(false);
				}
				self.erase(true);
				return Some(true);
			},
			EditCommand::DeleteForward
			| EditCommand::DeleteWordForward
			| EditCommand::DeleteToLineEnd => {
				if self.read_only {
					return Some(false);
				}
				self.erase(false);
				return Some(true);
			},
			EditCommand::Undo => {
				if !self.read_only && self.step(true) {
					return Some(true);
				}
			},
			EditCommand::Redo => {
				if !self.read_only && self.step(false) {
					return Some(true);
				}
			},
			EditCommand::InsertNewline
			| EditCommand::Copy
			| EditCommand::Cut
			| EditCommand::Paste
			| EditCommand::Yank
			| EditCommand::ScrollToStart
			| EditCommand::ScrollToEnd => {
				return None;
			},
		}
		Some(false)
	}
}

/// `QHexEdit`'s offset width: at least 4 hex digits.
fn address_digits(len: usize) -> usize {
	format!("{len:x}").len().max(4)
}

/// `text` as bytes when it is hex digits (spaces, newlines, `0x` and
/// commas between allowed) of whole bytes.
fn parse_hex(text: &str) -> Option<Vec<u8>> {
	let cleaned: String = text
		.split(|c: char| c.is_whitespace() || c == ',')
		.map(|w| w.trim_start_matches("0x").trim_start_matches("0X"))
		.collect();
	hex::decode(cleaned.as_bytes()).filter(|bytes| !bytes.is_empty())
}

/// Mounts pool row `slot`.
fn mount_row(ui: &mut Ui<Tern>, parent: NodeId, id: u64, slot: usize) -> Row {
	let r = ui!(ui, parent =>
		<div class="sq-hex-row off">
			<span ref=off class="sq-hex-off"/>
			<span ref=hex class="sq-hex-h"/>
			<span ref=ascii class="sq-hex-a"/>
		</div>
	);
	let mut hex = Vec::with_capacity(16);
	let mut ascii = Vec::with_capacity(16);
	for col in 0..16 {
		for (parent, side, out) in [(r.hex, Side::Hex, &mut hex), (r.ascii, Side::Ascii, &mut ascii)]
		{
			let c = ui!(ui, parent =>
				<span class="b" class:gap={side == Side::Hex && col == 7}
					on:pointerdown={move |app: &mut Tern, ev| cell_down(app, id, slot, col, side, ev)}
					on:pointermove={move |app: &mut Tern, ev| cell_move(app, id, slot, col, side, ev)}/>
			);
			out.push(c.root);
		}
	}
	Row { root: r.root, off: r.off, hex, ascii, shows: usize::MAX }
}

/// Block `id`'s hex editor with its UI.
fn editor(app: &mut Tern, id: u64) -> Option<(&mut Ui<Tern>, &mut HexEditor)> {
	let Tern { ui, stage, .. } = app;
	let view = stage.sqlite_mut(id)?;
	Some((ui, &mut view.cell.hex))
}

/// After a handler: redraw, keep the caret in view, tell the sheet when
/// the bytes changed.
fn after(app: &mut Tern, id: u64, changed: bool, reveal: bool) {
	if let Some((ui, hex)) = editor(app, id) {
		if reveal {
			hex.reveal(ui);
		}
		hex.render(ui);
	}
	if changed {
		super::hex_edited(app, id);
	}
}

/// Typing, the text system's commands and pastes.
fn before_input(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(input) = ev.before_input.take() else {
		return;
	};
	let mut copy = None;
	let changed = {
		let Some((_, hex)) = editor(app, id) else {
			return;
		};
		match input {
			BeforeInput::Insert(text) if !hex.read_only => hex.typed(&text),
			BeforeInput::Paste(text) if !hex.read_only => hex.pasted(&text),
			BeforeInput::Command(EditCommand::Copy) => {
				copy = hex.copied();
				false
			},
			BeforeInput::Command(EditCommand::Cut) => {
				copy = hex.copied();
				if hex.read_only || copy.is_none() {
					false
				} else {
					hex.erase(false);
					true
				}
			},
			BeforeInput::Command(cmd) => match hex.command(cmd) {
				Some(changed) => changed,
				None => return,
			},
			BeforeInput::Insert(_) | BeforeInput::Paste(_) => {
				super::refused(app, id);
				ev.prevent();
				return;
			},
			BeforeInput::Preedit { .. } | BeforeInput::Select { .. } => return,
		}
	};
	if let Some(text) = copy {
		app.system
			.set_clipboard(stencil_window::ClipboardData { text: Some(text), ..Default::default() });
	}
	ev.prevent();
	after(app, id, changed, true);
}

/// Keys the text system doesn't turn into commands: pages (Insert
/// bubbles to the sheet, which switches every editor).
fn key(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some((ui, hex)) = editor(app, id) else {
		return;
	};
	let page = ((hex.viewport(ui)[1] / ROW_H) as usize).max(1) * 16;
	match ev.key {
		Some(Key::PageUp) => hex.move_to(hex.caret.saturating_sub(page), ev.mods.shift),
		Some(Key::PageDown) => hex.move_to(hex.caret + page, ev.mods.shift),
		_ => return,
	}
	ev.prevent();
	ev.stop();
	after(app, id, false, true);
	super::hex_moved(app, id);
}

/// A press on a cell: the caret goes there (⇧ extends) and a drag starts.
fn cell_down(app: &mut Tern, id: u64, slot: usize, col: usize, side: Side, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let Some((ui, hex)) = editor(app, id) else {
		return;
	};
	let Some(row) = hex
		.rows
		.get(slot)
		.map(|r| r.shows)
		.filter(|r| *r != usize::MAX)
	else {
		return;
	};
	hex.side = side;
	hex.move_to(row * 16 + col, ev.mods.shift);
	hex.dragging = true;
	ui.focus(hex.root);
	ev.prevent();
	after(app, id, false, false);
	super::hex_moved(app, id);
}

/// The pointer over a cell while dragging extends the selection.
fn cell_move(app: &mut Tern, id: u64, slot: usize, col: usize, _side: Side, _ev: &mut Event) {
	let Some((_, hex)) = editor(app, id) else {
		return;
	};
	if !hex.dragging {
		return;
	}
	let Some(row) = hex
		.rows
		.get(slot)
		.map(|r| r.shows)
		.filter(|r| *r != usize::MAX)
	else {
		return;
	};
	let at = (row * 16 + col + 1).min(hex.bytes.len());
	if hex.caret != at {
		hex.move_to(at, true);
		after(app, id, false, false);
	}
}

/// A secondary press opens the editor's menu.
fn pressed(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.button == PointerButton::Secondary {
		if let Some((ui, hex)) = editor(app, id) {
			ui.focus(hex.root);
		}
		super::hex_menu(app, id, ev.x, ev.y);
		ev.prevent();
		ev.stop();
	}
}

/// Selects every byte (the menu's Select All).
pub fn select_all(app: &mut Tern, id: u64) {
	if let Some((_, hex)) = editor(app, id) {
		hex.command(EditCommand::SelectAll);
	}
	after(app, id, false, false);
}

/// Copies the selection (the menu's Copy).
pub fn copy_selection(app: &mut Tern, id: u64) {
	let text = editor(app, id).and_then(|(_, hex)| hex.copied());
	if let Some(text) = text {
		app.system
			.set_clipboard(stencil_window::ClipboardData { text: Some(text), ..Default::default() });
	}
}

/// The drag ends.
fn pointer_up(app: &mut Tern, id: u64) {
	if let Some((_, hex)) = editor(app, id) {
		hex.dragging = false;
	}
}

/// The box scrolled: refill the pool.
fn scrolled(app: &mut Tern, id: u64) {
	if let Some((ui, hex)) = editor(app, id) {
		hex.render(ui);
	}
}

#[cfg(test)]
mod tests {
	use super::{Step, address_digits, overwritten, parse_hex};

	#[test]
	fn writes_replace_only_what_they_overwrite() {
		assert_eq!(overwritten(4, 1, 2, false), 0, "inserting replaces nothing");
		assert_eq!(overwritten(4, 1, 2, true), 2, "overwriting replaces the bytes it lands on");
		assert_eq!(overwritten(4, 3, 3, true), 1, "past the end, overwriting appends");
		assert_eq!(overwritten(4, 4, 3, true), 0);
	}

	#[test]
	fn a_step_applied_twice_restores_the_bytes() {
		let mut bytes = vec![0x11, 0xaa, 0xbb];
		let undo = Step { at: 1, cut: vec![0xaa, 0xbb], put: vec![0x22], caret: 0 };
		let redo = undo.apply(&mut bytes, 3);
		assert_eq!(bytes, [0x11, 0x22]);
		assert_eq!(redo.caret, 3, "the reverting step carries the caret it was applied at");
		let again = redo.apply(&mut bytes, 0);
		assert_eq!(bytes, [0x11, 0xaa, 0xbb]);
		assert_eq!((again.at, again.cut, again.put), (1, vec![0xaa, 0xbb], vec![0x22]));
	}

	#[test]
	fn pasted_hex_reads_as_bytes() {
		assert_eq!(parse_hex("48 65 6c"), Some(vec![0x48, 0x65, 0x6c]));
		assert_eq!(parse_hex("0x48,0x65"), Some(vec![0x48, 0x65]));
		assert_eq!(parse_hex("DEADbeef"), Some(vec![0xde, 0xad, 0xbe, 0xef]));
		assert_eq!(parse_hex("486"), None);
		assert_eq!(parse_hex("hello"), None);
		assert_eq!(parse_hex(""), None);
		assert_eq!(address_digits(10), 4);
		assert_eq!(address_digits(0x1_0000), 5);
	}
}
