//! Whole-screen snapshots as compact bytes: what a session daemon keeps and
//! what a window attaching to it restores to draw at once.
//!
//! [`Screen::save`] covers everything on screen: both grids (main and, while
//! a full-screen program runs, alternate), whether the main one was cleared
//! since it last scrolled, the cursor and its saved copies,
//! the scroll region, modes, keyboard flags, character sets, tab stops,
//! titles, the working directory, shell-integration state and hyperlinks.
//! [`Screen::save_history`] is the scrollback: its cold pages are copied as
//! they are stored (already packed and deflated), so saving and restoring a
//! long scrollback costs a copy, not a re-encode. A mirror restores the
//! screen first ([`Screen::restore`]) and adds the scrollback when it
//! arrives ([`Screen::restore_history`]), above whatever arrived meanwhile.
//!
//! TSP surfaces ride along in [`Screen::save`], wherever their anchor row
//! is: after the screen state come the TSP messages that rebuild every
//! surface (`Screen::surfaces_snapshot`), which [`Screen::restore`] replays
//! through the parser. An inline surface anchored in the scrollback waits
//! for [`Screen::restore_history`] to bring its row. Lens blocks ride along
//! the same way (`o` with `mode:"block"`); one still running reopens its lens
//! and captures on (`screen/lens.rs`). Their blobs do not: the restore reads
//! them back from [`Config::blob_cache`] (`Surfaces::recover_blobs`).
//!
//! Lines use the packing in [`super::pack`]. Not carried: images, user
//! marks, program palette overrides, pushed titles, the viewport's scroll
//! position (each mirror keeps its own) and the pager history past the
//! scrollback.

use std::collections::VecDeque;

use super::{
	Charset, Cursor, CursorShape, Modes, Saved, Screen,
	links::HyperlinkPool,
	pack::{Corrupt, Reader, Writer},
	scrollback::Scrollback,
};
use crate::{
	Config,
	cell::{Line, Style},
	keys::KeyFlagStack,
	mouse::{MouseEncoding, MouseTracking},
	surface::SurfaceId,
};

/// The first bytes of a screen snapshot (with its format version).
const MAGIC: &[u8; 4] = b"TSS5";
/// The first bytes of a screen snapshot from before it carried whether the
/// screen was cleared (which it reads like [`MAGIC`]: not cleared).
const MAGIC_V4: &[u8; 4] = b"TSS4";
/// The first bytes of a screen snapshot from before prompt bars were live
/// (which it reads like [`MAGIC`]: its bars are past ones).
const MAGIC_V3: &[u8; 4] = b"TSS3";
/// The first bytes of a screen snapshot from before lines carried prompt
/// bars (which it reads like [`MAGIC`]: its lines have none).
const MAGIC_V2: &[u8; 4] = b"TSS2";
/// The first bytes of a screen snapshot from before surfaces were carried.
const MAGIC_V1: &[u8; 4] = b"TSS1";
/// The first bytes of a scrollback snapshot.
const HISTORY_MAGIC: &[u8; 4] = b"TSH3";
/// The first bytes of a scrollback snapshot from before prompt bars were
/// live (which it reads like [`HISTORY_MAGIC`]: its bars are past ones).
const HISTORY_MAGIC_V2: &[u8; 4] = b"TSH2";
/// The first bytes of a scrollback snapshot from before lines carried
/// prompt bars (which it reads like [`HISTORY_MAGIC`]).
const HISTORY_MAGIC_V1: &[u8; 4] = b"TSH1";

impl Screen {
	/// The screen, without its scrollback, as bytes [`Screen::restore`]
	/// reads back (see the module docs).
	#[must_use]
	pub fn save(&self) -> Vec<u8> {
		let _span =
			tracing::trace_span!("screen_snapshot", cols = self.cols, rows = self.rows).entered();
		let mut w = Writer(Vec::with_capacity(self.cols * self.rows + 256));
		w.0.extend_from_slice(MAGIC);
		w.size(self.cols);
		w.size(self.rows);
		lines(&mut w, &self.grid);
		w.bool(self.main_stash.is_some());
		if let Some(main) = &self.main_stash {
			lines(&mut w, main);
		}
		cursor(&mut w, &self.cursor);
		for saved in &self.saved {
			w.bool(saved.is_some());
			if let Some(s) = saved {
				cursor(&mut w, &s.cursor);
				w.u8(flags(&[s.origin, s.autowrap, s.reverse_video, s.shape_set, s.blink]));
				w.u8(shape_code(s.shape));
				w.u8(charset_code(s.charsets[0]));
				w.u8(charset_code(s.charsets[1]));
				w.size(s.shift);
			}
		}
		w.size(self.top);
		w.size(self.bottom);
		modes(&mut w, &self.modes);
		w.size(self.tabs.iter().filter(|t| **t).count());
		for (col, _) in self.tabs.iter().enumerate().filter(|(_, t)| **t) {
			w.size(col);
		}
		w.u8(charset_code(self.charsets[0]));
		w.u8(charset_code(self.charsets[1]));
		w.size(self.shift);
		w.str(&self.title);
		w.str(&self.icon_title);
		w.bool(self.cwd.is_some());
		if let Some(cwd) = &self.cwd {
			w.str(&cwd.to_string_lossy());
		}
		for stack in &self.key_flags {
			w.0.extend_from_slice(&stack.entries());
		}
		w.u8(shape_code(self.cursor_shape));
		w.bool(self.cursor_shape_set);
		w.int(i64::from(self.last_exit_status));
		w.bool(self.command_running);
		w.uint(u64::from(self.active_link));
		let keys: Vec<&[u8]> = self.links.keys().collect();
		w.size(keys.len());
		for key in keys {
			w.bytes(key);
		}
		w.uint(u64::from(self.surfaces.next));
		w.bytes(&self.surfaces_snapshot());
		w.bool(self.cleared);
		w.0
	}

	/// A screen from [`Screen::save`] bytes, with `config` (the scrollback
	/// comes later through [`Screen::restore_history`]).
	///
	/// # Errors
	/// When the bytes are not a screen snapshot.
	pub fn restore(bytes: &[u8], config: Config) -> Result<Self, Corrupt> {
		let _span = tracing::debug_span!("screen_restore", bytes = bytes.len()).entered();
		let mut r = Reader::new(bytes);
		let magic = r.take(4)?;
		let carries_surfaces =
			magic == MAGIC || magic == MAGIC_V4 || magic == MAGIC_V3 || magic == MAGIC_V2;
		if !carries_surfaces && magic != MAGIC_V1 {
			return Err(Corrupt);
		}
		let cols = r.size()?;
		let rows = r.size()?;
		let (Ok(c), Ok(rw)) = (u16::try_from(cols), u16::try_from(rows)) else {
			return Err(Corrupt);
		};
		if cols == 0 || rows == 0 {
			return Err(Corrupt);
		}
		let mut s = Self::with_config(c, rw, config);
		s.blocks = true;
		s.grid = read_lines(&mut r, rows, cols)?;
		if r.bool()? {
			s.main_stash = Some(read_lines(&mut r, rows, cols)?);
			s.graphics_alt_active = true;
		}
		s.cursor = read_cursor(&mut r, rows, cols)?;
		for slot in &mut s.saved {
			if r.bool()? {
				let cursor = read_cursor(&mut r, rows, cols)?;
				let [origin, autowrap, reverse_video, shape_set, blink] = read_flags(r.u8()?);
				*slot = Some(Saved {
					cursor,
					origin,
					autowrap,
					reverse_video,
					shape_set,
					blink,
					shape: shape_from(r.u8()?)?,
					charsets: [charset_from(r.u8()?)?, charset_from(r.u8()?)?],
					shift: r.size()?.min(1),
				});
			}
		}
		s.top = r.size()?;
		s.bottom = r.size()?;
		if s.top > s.bottom || s.bottom >= rows {
			return Err(Corrupt);
		}
		s.modes = read_modes(&mut r)?;
		s.tabs = vec![false; cols];
		for _ in 0..r.size()? {
			let col = r.size()?;
			*s.tabs.get_mut(col).ok_or(Corrupt)? = true;
		}
		s.charsets = [charset_from(r.u8()?)?, charset_from(r.u8()?)?];
		s.shift = r.size()?.min(1);
		r.str()?.clone_into(&mut s.title);
		r.str()?.clone_into(&mut s.icon_title);
		if r.bool()? {
			s.cwd = Some(r.str()?.into());
		}
		for stack in &mut s.key_flags {
			let entries = r
				.take(KeyFlagStack::DEPTH)?
				.try_into()
				.map_err(|_| Corrupt)?;
			*stack = KeyFlagStack::from_entries(entries);
		}
		s.cursor_shape = shape_from(r.u8()?)?;
		s.cursor_shape_set = r.bool()?;
		s.last_exit_status = i32::try_from(r.int()?).map_err(|_| Corrupt)?;
		s.command_running = r.bool()?;
		s.active_link = r.u32()?;
		let count = r.size()?;
		let mut keys = Vec::with_capacity(count.min(1024));
		for _ in 0..count {
			keys.push(r.bytes()?.to_vec());
		}
		s.links = HyperlinkPool::from_keys(keys);
		let surfaces = if carries_surfaces {
			let next = u32::try_from(r.uint()?).map_err(|_| Corrupt)?;
			Some((next, r.bytes()?))
		} else {
			None
		};
		if magic == MAGIC {
			s.cleared = r.bool()?;
		}
		if !r.done() {
			return Err(Corrupt);
		}
		match surfaces {
			Some((next, messages)) => s.restore_surfaces(next, messages, true),
			None => s.restore_surfaces(1, &[], true),
		}
		Ok(s)
	}

	/// The scrollback as bytes [`Screen::restore_history`] reads back.
	#[must_use]
	pub fn save_history(&self) -> Vec<u8> {
		let _span = tracing::trace_span!("history_snapshot").entered();
		let mut w = Writer::default();
		w.0.extend_from_slice(HISTORY_MAGIC);
		w.size(self.cols);
		self.history.save(&mut w);
		w.0
	}

	/// [`Screen::save_history`] of the newest lines that fit in `max` bytes:
	/// the newest cold pages whole, then the recent lines (those alone may
	/// be over `max`). Costs what it writes, however long the scrollback.
	#[must_use]
	pub fn save_history_within(&self, max: usize) -> Vec<u8> {
		let _span = tracing::trace_span!("history_snapshot", max).entered();
		let mut w = Writer::default();
		w.0.extend_from_slice(HISTORY_MAGIC);
		w.size(self.cols);
		let header = w.0.len();
		self.history.save_within(&mut w, max.saturating_sub(header));
		w.0
	}

	/// Puts the scrollback a [`Screen::save_history`] describes above this
	/// screen's own, rewrapped when the width changed since. Absolute line
	/// numbers shift, so the selection is dropped.
	///
	/// # Errors
	/// When the bytes are not a scrollback snapshot (nothing changes).
	pub fn restore_history(&mut self, bytes: &[u8]) -> Result<(), Corrupt> {
		let _span = tracing::debug_span!("history_restore", bytes = bytes.len()).entered();
		self.touch();
		let mut r = Reader::new(bytes);
		let magic = r.take(4)?;
		if magic != HISTORY_MAGIC && magic != HISTORY_MAGIC_V2 && magic != HISTORY_MAGIC_V1 {
			return Err(Corrupt);
		}
		let cols = r.size()?;
		let mut older = Scrollback::restore(&mut r)?;
		if !r.done() {
			return Err(Corrupt);
		}
		self.blocks = true;
		if cols != self.cols
			&& let Ok(c) = u16::try_from(cols)
		{
			// Rewrap through a scratch screen of the old width.
			let mut scratch = Self::with_config(c.max(1), 1, self.config.clone());
			scratch.pushed = older.len() as u64;
			scratch.history = older;
			scratch.resize(self.cols(), 1);
			older = std::mem::replace(&mut scratch.history, Scrollback::new());
		}
		// Restored surfaces awaiting their anchor may find it here; any
		// other anchor names a surface this screen never had. One pass over
		// the lines, a page unpacked at a time, finds both and the bars.
		let awaiting = std::mem::take(&mut self.surfaces.awaiting);
		let mut stray = false;
		let mut found: Vec<(usize, SurfaceId)> = Vec::new();
		let mut bars = VecDeque::new();
		let mut index = 0;
		older.scan(|line| {
			if let Some(key) = line.surface {
				if awaiting.contains(&key) {
					found.push((index, key));
				} else {
					stray = true;
				}
			}
			if let Some(bar) = &line.bar {
				bars.push_back((index as u64, bar.clone()));
			}
			index += 1;
		});
		if stray {
			older.for_each_mut(|line| {
				let stray = line.surface.is_some_and(|key| !awaiting.contains(&key));
				if stray {
					line.surface = None;
				}
				stray
			});
		}
		let added = u64::try_from(older.len()).unwrap_or(u64::MAX);
		self.bar_history_prepending(added, bars);
		self.history.prepend(older);
		self.pushed += added;
		// Absolute numbers of the lines already here moved up by `added`.
		for (abs, _) in &mut self.surface_anchors {
			*abs += added;
		}
		let base = self.pushed - self.history.len() as u64;
		for &(i, key) in found.iter().rev() {
			self.surface_anchors.push_front((base + i as u64, key));
		}
		for key in awaiting {
			if !found.iter().any(|(_, k)| *k == key) {
				self.surfaces.remove(key);
			}
		}
		while self.history.len() > self.history_cap {
			if let Some(key) = self.history.drop_front() {
				self.surface_evicted(key);
			}
		}
		self.bar_index_trim();
		self.selection = None;
		self.last_visited_prompt = None;
		Ok(())
	}
}

/// Writes `lines` with their count.
fn lines(w: &mut Writer, lines: &VecDeque<Line>) {
	w.size(lines.len());
	for line in lines {
		w.line(line);
	}
}

/// Reads `rows` lines, each fitted to `cols` cells.
fn read_lines(r: &mut Reader<'_>, rows: usize, cols: usize) -> Result<VecDeque<Line>, Corrupt> {
	if r.size()? != rows {
		return Err(Corrupt);
	}
	(0..rows)
		.map(|_| {
			let mut line = r.line()?;
			line.fit(cols);
			Ok(line)
		})
		.collect()
}

/// Writes a cursor.
fn cursor(w: &mut Writer, c: &Cursor) {
	w.size(c.row);
	w.size(c.col);
	w.pen(&c.style.pen());
	w.bool(c.wrap_pending);
}

/// Reads a cursor inside a `rows`×`cols` grid.
fn read_cursor(r: &mut Reader<'_>, rows: usize, cols: usize) -> Result<Cursor, Corrupt> {
	let row = r.size()?;
	let col = r.size()?;
	if row >= rows || col >= cols {
		return Err(Corrupt);
	}
	Ok(Cursor { row, col, style: Style::new(&r.pen()?), wrap_pending: r.bool()? })
}

/// Booleans as bits of one byte (at most eight).
fn flags(bits: &[bool]) -> u8 {
	bits
		.iter()
		.enumerate()
		.fold(0, |acc, (i, &b)| acc | (u8::from(b) << i))
}

/// The first `N` bits of `byte`.
fn read_flags<const N: usize>(byte: u8) -> [bool; N] {
	std::array::from_fn(|i| byte & (1 << i) != 0)
}

/// Writes the modes.
fn modes(w: &mut Writer, m: &Modes) {
	w.u8(flags(&[
		m.app_cursor,
		m.show_cursor,
		m.bracketed_paste,
		m.autowrap,
		m.origin,
		m.insert,
		m.newline,
		m.reverse_video,
	]));
	w.u8(flags(&[
		m.auto_repeat,
		m.columns_132,
		m.cursor_blink,
		m.focus_events,
		m.synchronized,
		m.color_scheme,
		m.visibility,
		m.inband_resize,
	]));
	w.u8(flags(&[m.paste_events, m.termios_signals, m.decsace]));
	w.u8(match m.mouse_tracking {
		MouseTracking::Off => 0,
		MouseTracking::Normal => 1,
		MouseTracking::Button => 2,
		MouseTracking::Any => 3,
	});
	w.u8(match m.mouse_encoding {
		MouseEncoding::Legacy => 0,
		MouseEncoding::Utf8 => 1,
		MouseEncoding::Sgr => 2,
		MouseEncoding::Urxvt => 3,
		MouseEncoding::SgrPixel => 4,
	});
}

/// Reads the modes.
fn read_modes(r: &mut Reader<'_>) -> Result<Modes, Corrupt> {
	let [app_cursor, show_cursor, bracketed_paste, autowrap, origin, insert, newline, reverse_video] =
		read_flags(r.u8()?);
	let [
		auto_repeat,
		columns_132,
		cursor_blink,
		focus_events,
		synchronized,
		color_scheme,
		visibility,
		inband_resize,
	] = read_flags(r.u8()?);
	let [paste_events, termios_signals, decsace] = read_flags(r.u8()?);
	let mouse_tracking = match r.u8()? {
		0 => MouseTracking::Off,
		1 => MouseTracking::Normal,
		2 => MouseTracking::Button,
		3 => MouseTracking::Any,
		_ => return Err(Corrupt),
	};
	let mouse_encoding = match r.u8()? {
		0 => MouseEncoding::Legacy,
		1 => MouseEncoding::Utf8,
		2 => MouseEncoding::Sgr,
		3 => MouseEncoding::Urxvt,
		4 => MouseEncoding::SgrPixel,
		_ => return Err(Corrupt),
	};
	Ok(Modes {
		app_cursor,
		show_cursor,
		bracketed_paste,
		autowrap,
		origin,
		insert,
		newline,
		reverse_video,
		auto_repeat,
		columns_132,
		cursor_blink,
		mouse_tracking,
		mouse_encoding,
		focus_events,
		synchronized,
		color_scheme,
		visibility,
		inband_resize,
		paste_events,
		termios_signals,
		decsace,
	})
}

/// The byte a cursor shape packs to.
const fn shape_code(shape: CursorShape) -> u8 {
	match shape {
		CursorShape::Block => 0,
		CursorShape::Underline => 1,
		CursorShape::Beam => 2,
	}
}

/// The cursor shape [`shape_code`] packed.
const fn shape_from(code: u8) -> Result<CursorShape, Corrupt> {
	Ok(match code {
		0 => CursorShape::Block,
		1 => CursorShape::Underline,
		2 => CursorShape::Beam,
		_ => return Err(Corrupt),
	})
}

/// The byte a character set packs to.
const fn charset_code(set: Charset) -> u8 {
	match set {
		Charset::Ascii => 0,
		Charset::LineDrawing => 1,
		Charset::Cp437 => 2,
		Charset::Vax42 => 3,
		Charset::Uk => 4,
	}
}

/// The character set [`charset_code`] packed.
const fn charset_from(code: u8) -> Result<Charset, Corrupt> {
	Ok(match code {
		0 => Charset::Ascii,
		1 => Charset::LineDrawing,
		2 => Charset::Cp437,
		3 => Charset::Vax42,
		4 => Charset::Uk,
		_ => return Err(Corrupt),
	})
}

#[cfg(test)]
mod tests {
	use std::time::Instant;

	use super::*;

	/// What a viewer sees of `s`: every visible row's runs, the cursor, the
	/// modes a program set and the whole scrollback's text.
	fn seen(s: &Screen) -> impl PartialEq + std::fmt::Debug {
		let rows: Vec<_> = (0..s.rows()).map(|r| s.runs(r)).collect();
		(
			rows,
			s.cursor(),
			(s.app_cursor(), s.bracketed_paste(), s.alt_screen(), s.mouse_reporting()),
			(s.title().to_owned(), s.cwd().map(std::path::Path::to_path_buf)),
			(s.history_len(), s.scrollback_text()),
		)
	}

	/// A screen with a long scrollback, a style-heavy region, links, wide
	/// text and a full-screen program's modes.
	fn busy() -> Screen {
		let mut s = Screen::new(80, 24);
		for i in 0..2000 {
			s.feed(
				format!(
					"\x1b[38;5;{}mline {i} \x1b[1;4:3;48;2;{};40;90mstyled\x1b[m plain text\r\n",
					i % 256,
					i % 256
				)
				.as_bytes(),
			);
		}
		s.feed("\x1b]2;btop\x07\x1b]7;file://host/tmp/work\x07\x1b]8;;https://stencil.so\x1b\\link\x1b]8;;\x1b\\ 漢字 e\u{301}".as_bytes());
		for row in 0..8 {
			s.feed(format!("\x1b[{};1H", row + 3).as_bytes());
			for col in 0..40 {
				s.feed(format!("\x1b[{};{}m█", 30 + (row + col) % 8, 40 + col % 8).as_bytes());
			}
		}
		s.feed(
			b"\x1b[m\x1b[?1h\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b[5;20r\x1b[>1u\x1b[6 q\x1b[12;7H",
		);
		s
	}

	/// `s` saved and restored, scrollback included.
	fn round_trip(s: &Screen) -> Screen {
		let mut copy = Screen::restore(&s.save(), Config::default()).expect("restores");
		copy
			.restore_history(&s.save_history())
			.expect("restores history");
		copy
	}

	#[test]
	fn a_snapshot_round_trips_scrollback_modes_and_styles() {
		let s = busy();
		let copy = round_trip(&s);
		assert_eq!(seen(&copy), seen(&s));
		assert_eq!(copy.key_flags[0].current(), 1);
		assert_eq!((copy.top, copy.bottom), (4, 19));
		assert_eq!(copy.links.keys().collect::<Vec<_>>(), s.links.keys().collect::<Vec<_>>());
		assert!(
			copy
				.grid
				.iter()
				.flat_map(|l| l.cells())
				.any(|c| copy.hyperlink(c.link()) == Some("https://stencil.so"))
		);
	}

	#[test]
	fn a_snapshot_keeps_the_main_screen_under_a_full_screen_program() {
		let mut s = Screen::new(10, 3);
		s.feed(b"shell$ ls\r\nfile\r\n\x1b[?1049h\x1b[2;3Hvim\x1b[?25l");
		let mut copy = round_trip(&s);
		assert_eq!(seen(&copy), seen(&s));
		s.feed(b"\x1b[?1049l");
		copy.feed(b"\x1b[?1049l");
		assert_eq!(seen(&copy), seen(&s));
	}

	#[test]
	fn restored_history_goes_above_what_arrived_since_at_the_new_width() {
		let mut s = Screen::new(8, 2);
		for i in 0..300 {
			s.feed(format!("line {i}\r\n").as_bytes());
		}
		let history = s.save_history();
		let mut copy = Screen::restore(&s.save(), Config::default()).expect("restores");
		copy.feed(b"next\r\nmore\r\n");
		s.feed(b"next\r\nmore\r\n");
		copy.restore_history(&history).expect("restores history");
		assert_eq!(copy.scrollback_text(), s.scrollback_text());
		let mut wide = Screen::new(12, 2);
		wide.restore_history(&history).expect("restores history");
		assert!(wide.scrollback_text().starts_with("line 0\nline 1\n"));
	}

	#[test]
	fn snapshots_from_before_prompt_bars_live_bars_and_clears_still_restore() {
		let s = busy();
		let old =
			[(MAGIC_V2, HISTORY_MAGIC_V1), (MAGIC_V3, HISTORY_MAGIC_V2), (MAGIC_V4, HISTORY_MAGIC)];
		for (magic, history_magic) in old {
			let mut screen = s.save();
			// Older snapshots end before the cleared flag.
			screen.pop();
			screen[..4].copy_from_slice(magic);
			let mut history = s.save_history();
			history[..4].copy_from_slice(history_magic);
			let mut copy = Screen::restore(&screen, Config::default()).expect("restores");
			copy.restore_history(&history).expect("restores history");
			assert_eq!(seen(&copy), seen(&s));
		}
	}

	#[test]
	fn corrupt_snapshots_are_refused() {
		let s = busy();
		let bytes = s.save();
		assert!(Screen::restore(&bytes[..bytes.len() - 1], Config::default()).is_err());
		assert!(Screen::restore(b"nope", Config::default()).is_err());
		let mut copy = Screen::new(80, 24);
		assert!(copy.restore_history(&bytes).is_err());
		assert_eq!(copy.history_len(), 0);
		copy.feed(b"existing\r\nstate");
		let screen_before = copy.save();
		let history_before = copy.save_history();
		let mut history = s.save_history();
		let truncated = &history[..history.len() - 1];
		assert!(copy.restore_history(truncated).is_err());
		assert_eq!(copy.save(), screen_before);
		assert_eq!(copy.save_history(), history_before);
		history.push(0);
		assert!(copy.restore_history(&history).is_err());
		assert_eq!(copy.save(), screen_before);
		assert_eq!(copy.save_history(), history_before);
		assert!(!copy.blocks, "invalid history must not change block handling");
	}

	#[test]
	fn saving_and_restoring_a_normal_screen_takes_microseconds() {
		let s = busy();
		let rounds = 200_u32;
		let start = Instant::now();
		for _ in 0..rounds {
			let bytes = s.save();
			let copy = Screen::restore(&bytes, Config::default()).expect("restores");
			assert_eq!(copy.rows(), 24);
		}
		let each = start.elapsed() / rounds;
		// Generous for debug builds and loaded CI machines; release builds
		// take tens of microseconds.
		assert!(each.as_millis() < 5, "save + restore took {each:?}");
	}
}
