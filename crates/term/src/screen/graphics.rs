//! The kitty graphics protocol on the screen: APC routing and the graphics
//! managers of the main and alternate screens.
//!
//! scroll, disappear on the erase and reset commands, are relaid out when the
//! grid or the cell size changes, and the visible rows are rescanned for
//! Unicode placeholders before a frame is drawn.

use std::time::Instant;

use super::Screen;
use crate::{
	cell::Cell,
	graphics::{CellSize, Ctx, Graphics, ImageView, PlacementView, Scroll},
};

/// The codepoint that marks a cell as a Unicode placeholder for an image, the
/// `U+10EEEE` of [`crate::graphics::placeholders_in_row`].
const PLACEHOLDER_CHAR: char = '\u{10EEEE}';

impl Screen {
	pub(super) fn apc_dispatch(&mut self, data: &[u8]) {
		let Some(body) = data.strip_prefix(b"G") else {
			return;
		};
		let ctx = Ctx {
			cursor_row: self.cursor.row as u32,
			cursor_col: self.cursor.col as u32,
			rows:       self.rows as u32,
			cols:       self.cols as u32,
			cell:       self.cell_px,
		};
		let alt = self.main_stash.is_some();
		let mut outcome = if alt {
			self.graphics_alt.handle_command(body, &ctx)
		} else {
			self.graphics_main.handle_command(body, &ctx)
		};
		if let Some(reply) = outcome.reply.take() {
			self.replies.extend_from_slice(&reply);
		}
		if outcome.cursor_moved() {
			// The cursor is placed past the image, then the screen's own rules
			// apply: a column past the last one wraps, a row past the bottom
			// margin scrolls the region and the result is clamped.
			let in_margins = self.cursor.row >= self.top && self.cursor.row <= self.bottom;
			let mut row = self.cursor.row as i32 + outcome.cursor_dy;
			let mut col = self.cursor.col as i32 + outcome.cursor_dx;
			if col >= self.cols as i32 {
				col = 0;
				row += 1;
			}
			if row > self.bottom as i32 {
				// `screen_scroll` moves the text and its placements together.
				let count = (row - self.bottom as i32).min(self.rows as i32) as usize;
				self.scroll_up(count);
			}
			let (min_row, max_row) = if in_margins && self.modes.origin {
				(self.top, self.bottom)
			} else {
				(0, self.rows - 1)
			};
			self.cursor.row = row.clamp(min_row as i32, max_row as i32) as usize;
			self.cursor.col = col.clamp(0, self.cols as i32 - 1) as usize;
			self.cursor.wrap_pending = false;
		}
	}

	/// A hard reset (`RIS`) drops the images: the main screen keeps the ones
	/// only its scrollback refers to, the alternate screen loses everything.
	/// A soft reset (`DECSTR`) leaves them alone, as kitty's does.
	pub(super) fn graphics_reset(&mut self, hard: bool) {
		if !hard {
			return;
		}
		self.graphics_main.clear(false);
		self.graphics_alt.clear(true);
		self.graphics_rows.clear();
	}

	/// The graphics manager of the active screen buffer.
	const fn graphics_mut(&mut self) -> &mut Graphics {
		if self.main_stash.is_some() {
			&mut self.graphics_alt
		} else {
			&mut self.graphics_main
		}
	}

	/// scrollback as well and frees their images.
	pub(super) fn graphics_clear(&mut self, all: bool) {
		self.graphics_mut().clear(all);
	}

	/// Move the graphics placements with a line scroll of the region
	///
	/// Positive amounts scroll the text down (reverse index), negative amounts
	/// scroll it up. A placement that leaves the retained scrollback is dropped.
	pub(super) fn graphics_scroll(&mut self, amount: i32, top: usize, bottom: usize) {
		let alt = self.main_stash.is_some();
		let has_images = if alt {
			self.graphics_alt.has_any_images()
		} else {
			self.graphics_main.has_any_images()
		};
		if !has_images {
			return;
		}
		// how much of it is in use, so a placement is dropped exactly when the
		// line it sits on is evicted.
		let limit = if alt { 0 } else { -(self.history_cap as i32) };
		let margins = if self.top != 0 || self.bottom != self.rows - 1 {
			Some((top as u32, bottom as u32))
		} else {
			None
		};
		let cell = self.cell_px;
		self
			.graphics_mut()
			.scroll(&Scroll { amount, limit, margins }, cell);
	}

	/// The cell size in pixels changed: drop every cell image and relay out the
	pub(super) fn graphics_rescale(&mut self, size: CellSize) {
		self.graphics_cell_px = size;
		self.graphics_main.remove_all_cell_images();
		self.graphics_alt.remove_all_cell_images();
		self.graphics_main.rescale(size);
		self.graphics_alt.rescale(size);
		self.graphics_rows.fill(false);
	}

	/// The grid was resized: `content_lines_cut` rows left the top of the grid
	pub(super) fn graphics_on_resize(
		&mut self,
		old_columns: usize,
		new_columns: usize,
		content_lines_cut: usize,
	) {
		self.graphics_main.remove_all_cell_images();
		self.graphics_alt.remove_all_cell_images();
		self.graphics_rows.clear();
		let before = content_lines_cut as i32;
		self
			.graphics_main
			.resize(old_columns as i32, new_columns as i32, before, 0);
		self
			.graphics_alt
			.resize(old_columns as i32, new_columns as i32, before, 0);
	}

	/// The active screen buffer changed. Entering the alternate screen empties
	/// the alternate grid on the way in, so its images have to go with it.
	/// Either way the row flags are forgotten, so the first frame after the
	/// switch rescans every visible row.
	pub(super) fn graphics_switch_buffer(&mut self) {
		let alt = self.main_stash.is_some();
		if alt && !self.graphics_alt_active {
			self.graphics_alt.clear(true);
		}
		self.graphics_alt_active = alt;
		self.graphics_rows.clear();
	}

	/// Rescan the visible rows for Unicode placeholders and update their cell
	/// images; the renderer calls this once per frame, before it asks for the
	/// [`Screen::layers`].
	///
	/// A row is rescanned when its cells hold a placeholder character, so a row
	/// that gains placeholders is picked up even if the screen does not know
	/// about it yet, and when the previous scan found placeholders in it, so
	/// that erased or moved placeholders take their cell images away.
	pub fn graphics_frame(&mut self) {
		if self.cell_px != self.graphics_cell_px {
			// The embedder changed the font metrics; the placements were laid
			// out for the old cell size.
			self.graphics_rescale(self.cell_px);
		}
		let cell = self.cell_px;
		let offset = self.offset;
		self.graphics_rows.resize(self.rows, false);
		for visible in 0..self.rows {
			let line_row = visible as i32 - offset as i32;
			let cells: &[Cell] = if visible < offset {
				let index = (self.history.len() + visible).checked_sub(offset);
				match index.and_then(|index| self.history.get(index)) {
					Some(line) => &line.cells,
					None => &[],
				}
			} else {
				match self.grid.get(visible - offset) {
					Some(line) => &line.cells,
					None => &[],
				}
			};
			let has_marker = cells.iter().any(|cell| cell.ch == PLACEHOLDER_CHAR);
			if !has_marker && !self.graphics_rows[visible] {
				continue;
			}
			let present = if self.main_stash.is_some() {
				self
					.graphics_alt
					.update_row_placeholders(line_row, cells, cell)
			} else {
				self
					.graphics_main
					.update_row_placeholders(line_row, cells, cell)
			};
			self.graphics_rows[visible] = present;
		}
	}

	/// Every placement the renderer must draw, including the cell images of
	/// Unicode placeholders, sorted the way they stack.
	///
	/// The `row` of each placement is counted from the top of the viewport, so
	/// placements that scrolled back into history come back with a row of zero
	/// while the viewport is scrolled back. This rescans the placeholders first,
	/// so a renderer that only wants to draw can call it on its own.
	pub fn layers(&mut self) -> Vec<PlacementView> {
		self.graphics_frame();
		let offset = self.offset as i32;
		let mut views = if self.main_stash.is_some() {
			self.graphics_alt.visible_placements()
		} else {
			self.graphics_main.visible_placements()
		};
		for view in &mut views {
			view.row += offset;
		}
		views
	}

	/// Advance the animations of the active screen buffer to `now`, returning
	/// when the renderer should call this again, or `None` when nothing is
	/// animating.
	///
	/// The renderer drives this from its frame clock; an animation only runs
	/// while one of its placements was drawn in the last [`Screen::layers`].
	pub fn graphics_animate(&mut self, now: Instant) -> Option<Instant> {
		self.graphics_mut().animate(now)
	}

	/// Every image stored for the active screen buffer, oldest first.
	pub fn graphics_images(&self) -> Vec<ImageView<'_>> {
		if self.main_stash.is_some() {
			self.graphics_alt.images().collect()
		} else {
			self.graphics_main.images().collect()
		}
	}

	/// A counter that changes whenever an image or placement of the active
	/// screen buffer changes, so a renderer can skip rebuilding its layers.
	pub const fn graphics_generation(&self) -> u64 {
		if self.main_stash.is_some() {
			self.graphics_alt.generation()
		} else {
			self.graphics_main.generation()
		}
	}
}

#[cfg(test)]
mod tests {
	use std::time::{Duration, Instant};

	use base64::prelude::{BASE64_STANDARD, Engine as _};

	use super::*;
	use crate::{config::Config, graphics::CellSize};

	/// A four by five cell screen whose cells are ten by twenty pixels.
	fn screen() -> Screen {
		let mut screen = Screen::new(4, 5);
		screen.set_cell_size(CellSize::new(10, 20));
		screen
	}

	/// The same screen with a scrollback of at most `lines` lines; the cap is
	/// never below the screen height, so five is the smallest useful value here.
	fn screen_with_scrollback(lines: usize) -> Screen {
		let config = Config { scrollback_lines: lines, ..Config::default() };
		let mut screen = Screen::with_config(4, 5, config);
		screen.set_cell_size(CellSize::new(10, 20));
		screen
	}

	/// An `APC G … ST` graphics command, with its payload base64 encoded the
	/// way the protocol requires.
	fn apc(text: &str, payload: &[u8]) -> Vec<u8> {
		let mut out = b"\x1b_G".to_vec();
		out.extend_from_slice(text.as_bytes());
		if !payload.is_empty() {
			out.push(b';');
			out.extend_from_slice(BASE64_STANDARD.encode(payload).as_bytes());
		}
		out.extend_from_slice(b"\x1b\\");
		out
	}

	/// An RGB payload for `pixels` pixels, all of the same byte.
	fn rgb(pixels: usize, value: u8) -> Vec<u8> {
		vec![value; pixels * 3]
	}

	/// The bytes the screen wants to write back to the program.
	fn replies(screen: &mut Screen) -> String {
		String::from_utf8(screen.take_replies()).expect("ascii")
	}

	/// Display a ten by twenty pixel image (one cell at the cursor).
	fn place(screen: &mut Screen, id: u32) {
		screen.feed(&apc(&format!("a=T,f=24,i={id},s=10,v=20"), &rgb(200, 7)));
	}

	/// The pixels of the frame the renderer is showing for the image the client
	/// called `id`.
	fn pixels(screen: &Screen, id: u32) -> Vec<u8> {
		let image = screen
			.graphics_main
			.image_by_id(id)
			.expect("the image is stored");
		image.pixels.to_vec()
	}

	#[test]
	fn a_displayed_image_is_placed_at_the_cursor_and_moves_it() {
		let mut screen = screen();
		place(&mut screen, 1);
		assert_eq!(replies(&mut screen), "\u{1b}_Gi=1;OK\u{1b}\\");
		let layers = screen.layers();
		assert_eq!(layers.len(), 1);
		assert_eq!((layers[0].row, layers[0].col, layers[0].cols, layers[0].rows), (0, 0, 1, 1));
		assert_eq!(screen.cursor(), Some((0, 1)), "the cursor is right of the image");
	}

	#[test]
	fn a_larger_image_moves_the_cursor_by_the_cells_it_covers() {
		let mut screen = screen();
		// A twenty by twenty pixel image in a two by one cell box.
		screen.feed(&apc("a=T,f=24,i=1,s=20,v=20,c=2,r=1", &rgb(400, 7)));
		assert_eq!(replies(&mut screen), "\u{1b}_Gi=1;OK\u{1b}\\");
		let layer = screen.layers().pop().expect("a placement");
		assert_eq!((layer.cols, layer.rows), (2, 1));
		assert_eq!(screen.cursor(), Some((0, 2)));
	}

	#[test]
	fn a_placement_scrolls_into_history_and_is_dropped_past_the_scrollback() {
		let mut screen = screen_with_scrollback(5);
		place(&mut screen, 1);
		// Five line feeds: four to reach the bottom row, one to scroll.
		screen.feed(&[b'\n'; 5]);
		assert_eq!(screen.history_len(), 1);
		let layer = screen.layers().pop().expect("the placement in history");
		assert_eq!(layer.row, -1);
		// Four more scrolls fill the scrollback; the placement is still on a
		// line that is kept.
		screen.feed(&[b'\n'; 4]);
		assert_eq!(screen.history_len(), 5);
		assert_eq!(screen.layers().len(), 1);
		// The next scroll pushes its line out of the scrollback for good.
		screen.feed(b"\n");
		assert_eq!(screen.history_len(), 5);
		assert!(screen.layers().is_empty());
	}

	#[test]
	fn erase_display_and_the_hard_reset_drop_images() {
		let mut screen = screen();
		place(&mut screen, 1);
		screen.feed(b"\x1b[2J");
		assert!(screen.layers().is_empty());
		assert_eq!(screen.graphics_images().len(), 0, "ED 2 frees the image");
		// A hard reset drops a visible image but keeps one whose only placement
		// is in the scrollback.
		place(&mut screen, 2);
		screen.feed(&[b'\n'; 5]);
		assert_eq!(screen.history_len(), 1);
		assert_eq!(screen.layers()[0].row, -1);
		screen.feed(b"\x1bc");
		assert_eq!(screen.graphics_images().len(), 1);
		assert_eq!(screen.layers().len(), 1);
	}

	#[test]
	fn the_alternate_screen_has_its_own_images() {
		let mut screen = screen();
		place(&mut screen, 1);
		screen.feed(b"\x1b[?1049h");
		assert!(screen.layers().is_empty(), "the alternate screen starts empty");
		place(&mut screen, 2);
		assert_eq!(screen.layers().len(), 1);
		screen.feed(b"\x1b[?1049l");
		let layers = screen.layers();
		assert_eq!(layers.len(), 1);
		assert_eq!(layers[0].image_id, 1, "the main screen's image is back");
		// Entering the alternate screen again empties it.
		screen.feed(b"\x1b[?1049h");
		assert!(screen.layers().is_empty());
	}

	#[test]
	fn a_scroll_region_clips_placements() {
		let mut screen = screen();
		// Rows two to four (one based) are the scrolling region.
		screen.feed(b"\x1b[2;4r");
		screen.feed(b"\x1b[2;1H");
		// A one column, two row image at the top of the region.
		screen.feed(&apc("a=T,f=24,i=1,s=10,v=40", &rgb(400, 7)));
		let layer = screen.layers().pop().expect("a placement");
		assert_eq!((layer.row, layer.rows), (1, 2));
		// Indexing at the bottom scrolls the region up and clips the top row.
		screen.feed(b"\x1b[4;1H\x1bD");
		let layer = screen.layers().pop().expect("the clipped placement");
		assert_eq!((layer.row, layer.rows), (1, 1));
		assert_eq!(layer.normalized_src_rect(), (0.0, 0.5, 1.0, 1.0));
	}

	#[test]
	fn placeholder_cells_become_cell_images() {
		let mut screen = screen();
		// A twenty by twenty pixel image with a virtual four by two placement.
		screen.feed(&apc("a=T,U=1,q=2,i=42,c=4,r=2,s=20,v=20,f=24", &rgb(400, 7)));
		assert!(screen.layers().is_empty(), "a virtual placement draws nothing");
		// Two placeholder cells of the first row and first two columns.
		screen.feed("\x1b[38;5;42m\u{10EEEE}\u{305}\u{305}\u{10EEEE}\u{305}\u{30D}".as_bytes());
		let layers = screen.layers();
		assert_eq!(layers.len(), 1);
		assert!(layers[0].is_cell_image);
		assert_eq!(
			(layers[0].row, layers[0].col, layers[0].cols, layers[0].rows, layers[0].z_index),
			(0, 0, 2, 1, -1)
		);
		assert_eq!(layers[0].normalized_src_rect(), (0.0, 0.0, 0.5, 0.5));
		// Erasing the text takes the cell image away; the image itself stays.
		screen.feed(b"\x1b[2K");
		assert!(screen.layers().is_empty());
		assert_eq!(screen.graphics_images().len(), 1);
	}

	#[test]
	fn scrolling_moves_a_cell_image_with_its_text() {
		let mut screen = screen();
		screen.feed(&apc("a=T,U=1,q=2,i=42,c=1,r=1,s=10,v=20,f=24", &rgb(200, 7)));
		screen.feed("\x1b[38;5;42m\u{10EEEE}\u{305}".as_bytes());
		let layer = screen.layers().pop().expect("a cell image");
		assert_eq!((layer.row, layer.col), (0, 0));
		screen.feed(&[b'\n'; 5]);
		let layer = screen.layers().pop().expect("the cell image scrolled");
		assert_eq!((layer.row, layer.is_cell_image), (-1, true));
	}

	#[test]
	fn animation_frames_reply_and_change_the_current_frame() {
		let mut screen = screen();
		screen.feed(&apc("a=T,f=24,i=1,s=4,v=3", &rgb(12, b'a')));
		assert_eq!(replies(&mut screen), "\u{1b}_Gi=1;OK\u{1b}\\");
		// A chunked frame replies once, at the end, naming the frame it created.
		screen.feed(&apc("a=f,i=1,s=4,v=3,f=24,z=77,m=1", &rgb(6, b'b')));
		assert_eq!(replies(&mut screen), "", "the upload is still in progress");
		screen.feed(&apc("m=0", &rgb(6, b'b')));
		assert_eq!(replies(&mut screen), "\u{1b}_Gi=1,r=2;OK\u{1b}\\");
		// The new frame is not shown until the client asks for it.
		assert_eq!(pixels(&screen, 1)[0], b'a');
		screen.feed(&apc("a=a,i=1,c=2", &[]));
		assert_eq!(replies(&mut screen), "", "animation control never replies");
		assert_eq!(pixels(&screen, 1)[0], b'b');
		// Naming an image that does not exist answers an error.
		screen.feed(&apc("a=a,i=99,s=3", &[]));
		assert_eq!(
			replies(&mut screen),
			"\u{1b}_Gi=99;ENOENT:Animation command refers to non-existent image with id: 99 and \
			 number: 0\u{1b}\\"
		);
	}

	#[test]
	fn deleting_frames_keeps_the_shown_frame_consistent() {
		let mut screen = screen();
		screen.feed(&apc("a=T,f=24,i=1,s=4,v=3", &rgb(12, b'a')));
		screen.feed(&apc("a=f,i=1,s=4,v=3,f=24,z=11", &rgb(12, b'b')));
		screen.feed(&apc("a=f,i=1,s=4,v=3,f=24,z=22", &rgb(12, b'c')));
		replies(&mut screen);
		screen.feed(&apc("a=a,i=1,c=2", &[]));
		assert_eq!(pixels(&screen, 1)[0], b'b');
		// Removing the root promotes the old second frame to root, and the frame
		// being shown stays the same one.
		screen.feed(&apc("a=d,d=f,i=1,r=1", &[]));
		assert_eq!(replies(&mut screen), "", "frame deletion never replies");
		assert_eq!(pixels(&screen, 1)[0], b'b');
		// The third frame is now the second one.
		screen.feed(&apc("a=a,i=1,c=2", &[]));
		assert_eq!(pixels(&screen, 1)[0], b'c');
		// Deleting the frame that is shown falls back to the root frame.
		screen.feed(&apc("a=d,d=f,i=1,r=2", &[]));
		assert_eq!(pixels(&screen, 1)[0], b'b');
		// An image with no frames left is only freed by the uppercase form.
		screen.feed(&apc("a=d,d=f,i=1", &[]));
		assert_eq!(screen.graphics_images().len(), 1);
		screen.feed(&apc("a=d,d=F,i=1", &[]));
		assert_eq!(screen.graphics_images().len(), 0);
	}

	#[test]
	fn animation_runs_with_its_gaps_and_loops() {
		let mut screen = screen();
		screen.feed(&apc("a=T,f=24,i=1,s=4,v=3", &rgb(12, b'a')));
		screen.feed(&apc("a=f,i=1,s=4,v=3,f=24,z=30", &rgb(12, b'b')));
		replies(&mut screen);
		screen.feed(&apc("a=a,i=1,r=1,z=10", &[]));
		// A stopped animation never has a deadline.
		let start = Instant::now();
		assert_eq!(screen.graphics_animate(start), None);
		assert_eq!(pixels(&screen, 1)[0], b'a');
		screen.feed(&apc("a=a,i=1,s=3", &[]));
		screen.layers();
		// The root frame's gap, then the second frame's, then back to the root.
		assert_eq!(screen.graphics_animate(start), Some(start + Duration::from_millis(10)));
		assert_eq!(pixels(&screen, 1)[0], b'a', "the first frame is still shown");
		assert_eq!(
			screen.graphics_animate(start + Duration::from_millis(10)),
			Some(start + Duration::from_millis(40))
		);
		assert_eq!(pixels(&screen, 1)[0], b'b');
		assert_eq!(
			screen.graphics_animate(start + Duration::from_millis(40)),
			Some(start + Duration::from_millis(50))
		);
		assert_eq!(pixels(&screen, 1)[0], b'a', "the animation looped");
		// `v=2` asks for a single loop, after which the last frame stays.
		let later = start + Duration::from_secs(1);
		screen.feed(&apc("a=a,i=1,s=1", &[]));
		screen.feed(&apc("a=a,i=1,v=2", &[]));
		screen.feed(&apc("a=a,i=1,s=3", &[]));
		screen.layers();
		assert_eq!(screen.graphics_animate(later), Some(later + Duration::from_millis(10)));
		assert_eq!(
			screen.graphics_animate(later + Duration::from_millis(10)),
			Some(later + Duration::from_millis(40))
		);
		assert_eq!(pixels(&screen, 1)[0], b'b');
		// The loop ends instead of wrapping around, and the frame stays put.
		assert_eq!(screen.graphics_animate(later + Duration::from_millis(40)), None);
		assert_eq!(pixels(&screen, 1)[0], b'b', "the last frame stays");
	}

	#[test]
	fn gapless_frames_are_skipped() {
		let mut screen = screen();
		screen.feed(&apc("a=T,f=24,i=1,s=4,v=3", &rgb(12, b'a')));
		screen.feed(&apc("a=f,i=1,s=4,v=3,f=24,z=25", &rgb(12, b'b')));
		replies(&mut screen);
		// A negative gap makes the root frame gapless, so it is never shown.
		screen.feed(&apc("a=a,i=1,r=1,z=-1", &[]));
		screen.feed(&apc("a=a,i=1,s=3", &[]));
		screen.layers();
		let start = Instant::now();
		assert_eq!(screen.graphics_animate(start), Some(start + Duration::from_millis(25)));
		assert_eq!(pixels(&screen, 1)[0], b'b');
	}

	#[test]
	fn composing_frames_copies_a_rectangle() {
		let mut screen = screen();
		screen.feed(&apc("a=T,f=24,i=1,s=4,v=3", &rgb(12, b'a')));
		assert_eq!(replies(&mut screen), "\u{1b}_Gi=1;OK\u{1b}\\");
		screen.feed(&apc("a=f,i=1,s=4,v=3,f=24", &rgb(12, b'b')));
		assert_eq!(replies(&mut screen), "\u{1b}_Gi=1,r=2;OK\u{1b}\\");
		// Copy the whole first row of the root frame onto the middle row of the
		// second frame.
		screen.feed(&apc("a=c,i=1,r=1,c=2,w=4,h=1,x=0,y=1", &[]));
		assert_eq!(replies(&mut screen), "\u{1b}_Gi=1;OK\u{1b}\\");
		screen.feed(&apc("a=a,i=1,c=2", &[]));
		let data = pixels(&screen, 1);
		// Three rows of four pixels; the middle one is now from the root frame.
		// Both frames came from RGB data, so every pixel is opaque.
		assert_eq!(&data[0..4], b"bbb\xff", "row 0 keeps the frame's pixels");
		assert_eq!(&data[16..20], b"aaa\xff", "row 1 was composed over");
		assert_eq!(&data[32..36], b"bbb\xff", "row 2 is untouched");
		// Errors are reported with kitty's codes and messages.
		screen.feed(&apc("a=c,i=1,r=9,c=2", &[]));
		assert_eq!(
			replies(&mut screen),
			"\u{1b}_Gi=1;ENOENT:No source frame number 9 exists in image id: 1\n\u{1b}\\"
		);
		screen.feed(&apc("a=c,i=1,r=1,c=2,x=4294967295", &[]));
		assert_eq!(
			replies(&mut screen),
			"\u{1b}_Gi=1;EINVAL:The destination rectangle is out of bounds\u{1b}\\"
		);
	}
}
