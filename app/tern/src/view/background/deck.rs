//! The worker's slideshow. Only the displayed slides keep their decoders.

use std::{
	collections::VecDeque,
	fs,
	io::Read as _,
	path::{Path, PathBuf},
};

use bytes::Bytes;
use stencil_av::{MediaSource, VideoFrame, VideoPlayer};
use stencil_filetype::{Class, FileType, HEAD_BYTES, sniff_binary};
use stencil_i18n::tr;
use stencil_image::{Format, Frames, Limits, PremulBitmap, decode_frames, fit, read_info};
use stencil_thread::Wake;

const MAX_BYTES: u64 = 64 << 20;
const MAX_SIDE: u32 = 3840;
const SOURCE_LIMITS: Limits = Limits { side: 16_384, pixels: 64 << 20 };

pub(super) enum Media {
	Still(PremulBitmap),
	Animated { first: TimedFrame, decoder: Box<Animation> },
	Video { player: VideoPlayer, seq: u64, first: VideoFrame },
}

pub(super) struct TimedFrame {
	pub(super) bitmap:   PremulBitmap,
	pub(super) delay_ms: u32,
}

/// Keep the compressed bytes for rewinding, not a filmstrip of decoded frames.
pub(super) struct Animation {
	format: Format,
	bytes:  Bytes,
	frames: Option<Frames<Bytes>>,
}

impl Animation {
	pub(super) fn advance(&mut self) -> Result<TimedFrame, String> {
		let frame = match self.frames.as_mut().and_then(Iterator::next) {
			Some(frame) => frame,
			None => {
				// Release the old canvas before allocating the next loop's. Unlike
				// a still preview, the compositor keeps a full-size canvas between
				// frames.
				self.frames = None;
				let frames = decode_frames(self.format, self.bytes.clone(), Limits::EMBEDDED)
					.map_err(|e| e.to_string())?;
				self.frames.insert(frames).next().ok_or_else(unreadable)?
			},
		}
		.map_err(|e| e.to_string())?;
		Ok(TimedFrame { bitmap: fit(frame.bitmap, MAX_SIDE), delay_ms: frame.delay_ms })
	}
}

/// The current path stays out of the draw until another slide succeeds.
/// This also excludes it across a round boundary, even after failed draws.
pub(super) struct Deck {
	files:     VecDeque<PathBuf>,
	current:   Option<PathBuf>,
	/// `None` in filename order. Otherwise the first n paths are the rest
	/// of a shuffled round; zero starts a fresh one.
	remaining: Option<usize>,
	folder:    bool,
}

impl Deck {
	/// List a folder once. Decoding is lazy, even for the first slide.
	pub(super) fn open(path: PathBuf, folder: bool) -> Result<Self, String> {
		let files = if folder {
			fs::read_dir(path)
				.map_err(|e| e.to_string())?
				.filter_map(|entry| {
					let entry = entry.ok()?;
					let path = entry.path();
					if extension(&path).is_none() && FileType::from_path(&path)?.class() != Class::Video
					{
						return None;
					}
					entry.file_type().ok()?.is_file().then_some(path)
				})
				.collect()
		} else {
			VecDeque::from([path])
		};
		if files.is_empty() {
			return Err(tr!("prefs.background.empty").into_owned());
		}
		Ok(Self { files, current: None, remaining: Some(0), folder })
	}

	/// Whether there is another candidate besides the displayed slide.
	pub(super) fn has_next(&self) -> bool {
		!self.files.is_empty()
	}

	/// `Ok(None)` leaves the current slide up when no alternative survived.
	pub(super) fn next(&mut self, shuffle: bool, wake: &Wake) -> Result<Option<Media>, String> {
		self.draw(shuffle, wake, crate::random)
	}

	fn draw(
		&mut self,
		shuffle: bool,
		wake: &Wake,
		mut random: impl FnMut() -> Option<u128>,
	) -> Result<Option<Media>, String> {
		if !shuffle && self.remaining.take().is_some() {
			let paths = self.files.make_contiguous();
			paths.sort_unstable();
			if let Some(current) = &self.current {
				let next = paths.partition_point(|p| p < current);
				self.files.rotate_left(next);
			}
		}
		while !self.files.is_empty() {
			let remaining = self.remaining.unwrap_or(0);
			let choices = if remaining == 0 {
				self.files.len()
			} else {
				remaining
			};
			let index = if shuffle && choices > 1 {
				(random().unwrap_or_default() % choices as u128) as usize
			} else {
				0
			};
			let path = self.files.swap_remove_front(index).expect("a candidate");
			if remaining != 0 {
				self.remaining = Some(remaining - 1);
			}
			let slide = match media(&path, wake) {
				Ok(slide) => slide,
				Err(_) if self.folder => continue,
				Err(error) => return Err(error),
			};
			if let Some(previous) = self.current.replace(path) {
				self.files.push_back(previous);
			}
			if shuffle && remaining == 0 {
				self.remaining = Some(self.files.len());
			}
			return Ok(Some(slide));
		}
		if self.current.is_none() {
			return Err(tr!("prefs.background.empty").into_owned());
		}
		Ok(None)
	}
}

fn extension(path: &Path) -> Option<Format> {
	Format::from_extension(path.extension()?.to_str()?)
}

fn unreadable() -> String {
	tr!("stage.surface_media.can_t_read_the_file").into_owned()
}

fn media(path: &Path, wake: &Wake) -> Result<Media, String> {
	// A file may have been replaced since the folder was listed.
	let mut file = stencil_os::fs::open_no_follow(path, fs::File::options().read(true))
		.map_err(|e| e.to_string())?;
	let meta = file.metadata().map_err(|e| e.to_string())?;
	if !meta.is_file() {
		return Err(tr!("files_carly.carly_attach.not_a_regular_file").into_owned());
	}
	let size = meta.len();
	let hint = extension(path);
	// Read only the header of a movie. For pictures, read into the same
	// allocation the decoder will own and leave room to detect a growing file.
	let head = size.min(HEAD_BYTES as u64) as usize;
	let mut bytes = Vec::with_capacity(if hint.is_some() && size <= MAX_BYTES {
		size as usize + 1
	} else {
		head
	});
	bytes.resize(head, 0);
	file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
	if video_container(&bytes) {
		return video(path, wake);
	}
	if size > MAX_BYTES {
		return Err(tr!("blocks.notebook.image_too_large").into_owned());
	}
	let remaining = size + 1 - head as u64;
	bytes.reserve_exact(remaining as usize);
	file
		.take(remaining)
		.read_to_end(&mut bytes)
		.map_err(|e| e.to_string())?;
	if bytes.len() != size as usize {
		return Err(unreadable());
	}
	let format = Format::sniff(&bytes)
		.or_else(|| hint.filter(|f| f.extension_only()))
		.ok_or_else(unreadable)?;
	if matches!(format, Format::Gif | Format::Png | Format::Webp)
		&& let Ok(info) = read_info(format, &bytes)
		&& info.frames > 1
	{
		if info.width == 0 || info.height == 0 {
			return Err(unreadable());
		}
		let mut decoder = Box::new(Animation { format, bytes: bytes.into(), frames: None });
		let first = decoder.advance()?;
		return Ok(Media::Animated { first, decoder });
	}
	format
		.preview(&bytes, MAX_SIDE, SOURCE_LIMITS)
		.map(Media::Still)
		.ok_or_else(unreadable)
}

/// An extension or NUL byte alone must never send a playlist to ffmpeg.
fn video_container(head: &[u8]) -> bool {
	if !sniff_binary(head) {
		return false;
	}
	if let Some(kind) = FileType::sniff(head) {
		return kind.class() == Class::Video;
	}
	// MPEG program / sequence headers and older QuickTime movies without ftyp.
	matches!(head, [0, 0, 1, 0xba | 0xb3, ..])
		|| matches!(head.get(4..8), Some(b"moov" | b"mdat" | b"wide"))
}

fn video(path: &Path, wake: &Wake) -> Result<Media, String> {
	// A relative filename may look like a URL or a command-line option.
	let path = std::path::absolute(path).map_err(|e| e.to_string())?;
	let player = VideoPlayer::open(MediaSource::path(path), true, Some(wake.clone()))
		.map_err(|e| e.to_string())?;
	player.set_looping(true);
	let (seq, first) = player.latest_frame().ok_or_else(unreadable)?;
	if first.width() == 0
		|| first.height() == 0
		|| !SOURCE_LIMITS.allow(first.width(), first.height())
	{
		return Err(unreadable());
	}
	Ok(Media::Video { player, seq, first })
}

#[cfg(test)]
mod tests {
	use super::*;

	fn png(path: &Path, width: u32) {
		let mut bytes = Vec::new();
		let pixels = vec![stencil_color::Rgba8::new(9, 8, 7, 255); width as usize];
		stencil_image::encode_png(width, 1, &pixels, &mut bytes).unwrap();
		fs::write(path, bytes).unwrap();
	}

	fn folder(dir: &Path) -> Result<Deck, String> {
		Deck::open(dir.to_owned(), true)
	}

	fn width(result: Result<Option<Media>, String>) -> u32 {
		let Some(Media::Still(bitmap)) = result.unwrap() else {
			panic!("expected a still")
		};
		bitmap.width
	}

	#[test]
	fn filename_order_loops_over_only_readable_top_level_images() {
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path();
		png(&root.join("c.PNG"), 3);
		png(&root.join("a.png"), 1);
		fs::write(root.join("b.jpg"), b"broken").unwrap();
		png(&root.join("d.txt"), 4);
		fs::create_dir(root.join("e.png")).unwrap();
		png(&root.join("e.png/child.png"), 5);
		let mut deck = folder(root).unwrap();
		for width in [1, 3, 1, 3] {
			assert_eq!(self::width(deck.next(false, &Wake::Noop)), width);
		}
	}

	#[test]
	fn shuffled_rounds_visit_each_image_once_without_repeating_at_the_seam() {
		let dir = tempfile::tempdir().unwrap();
		for width in 1..=4 {
			png(&dir.path().join(format!("{width}.png")), width);
		}
		let mut deck = folder(dir.path()).unwrap();
		let mut last = width(deck.next(false, &Wake::Noop));
		let mut rolls = [2, 0, 1, 0, 1, 2].into_iter().cycle();
		for _ in 0..4 {
			let mut round = [0; 4];
			for width in &mut round {
				*width = self::width(deck.draw(true, &Wake::Noop, || rolls.next()));
				assert_ne!(*width, last);
				last = *width;
			}
			round.sort_unstable();
			assert_eq!(round, [1, 2, 3, 4]);
		}
		assert_eq!(width(deck.next(false, &Wake::Noop)), last % 4 + 1);
	}

	#[test]
	fn failed_draws_never_redisplay_the_current_image() {
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path();
		png(&root.join("a.png"), 1);
		fs::write(root.join("b.png"), b"broken").unwrap();
		png(&root.join("c.png"), 3);
		let mut deck = folder(root).unwrap();
		assert_eq!(width(deck.next(false, &Wake::Noop)), 1);
		assert_eq!(width(deck.draw(true, &Wake::Noop, || Some(0))), 3);
		fs::remove_file(root.join("a.png")).unwrap();
		assert!(deck.has_next());
		assert!(deck.next(true, &Wake::Noop).unwrap().is_none());
		assert!(!deck.has_next());
	}

	#[test]
	fn empty_and_unreadable_folders_fail_before_any_picture() {
		let dir = tempfile::tempdir().unwrap();
		let empty = tr!("prefs.background.empty");
		assert_eq!(folder(dir.path()).err().unwrap(), empty);
		fs::write(dir.path().join("broken.png"), b"not a picture").unwrap();
		assert_eq!(
			folder(dir.path())
				.unwrap()
				.next(false, &Wake::Noop)
				.err()
				.unwrap(),
			empty
		);
	}

	#[test]
	fn a_single_picture_is_sniffed_and_never_scheduled_again() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("picture.bin");
		png(&path, 7);
		let mut deck = Deck::open(path.clone(), false).unwrap();
		assert_eq!(width(deck.next(true, &Wake::Noop)), 7);
		assert!(!deck.has_next());
		fs::write(&path, b"broken").unwrap();
		assert!(
			Deck::open(path, false)
				.unwrap()
				.next(false, &Wake::Noop)
				.is_err()
		);
	}

	// A 1x1 GIF with red and green palette entries, no repeat extension.
	const GIF: &[u8] = b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\xff\0";
	const RED: &[u8] = b"!\xf9\x04\0\x03\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0";
	const GREEN: &[u8] = b"!\xf9\x04\0\x0b\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02\x4c\x01\0";

	#[test]
	fn an_animation_loops_at_its_own_delays_without_advancing_the_deck() {
		let dir = tempfile::tempdir().unwrap();
		fs::write(dir.path().join("a.gif"), [GIF, RED, GREEN, b";"].concat()).unwrap();
		fs::write(dir.path().join("b.gif"), [GIF, RED, b";"].concat()).unwrap();
		let mut deck = folder(dir.path()).unwrap();
		let Some(Media::Animated { first, mut decoder }) = deck.next(false, &Wake::Noop).unwrap()
		else {
			panic!("expected an animation");
		};
		let sample = |frame: TimedFrame| (frame.bitmap.pixel(0, 0).0, frame.delay_ms);
		let red = ([255, 0, 0, 255], 30);
		let green = ([0, 255, 0, 255], 110);
		assert_eq!(sample(first), red);
		for expected in [green, red, green, red] {
			assert_eq!(sample(decoder.advance().unwrap()), expected);
		}
		assert_eq!(width(deck.next(false, &Wake::Noop)), 1);
	}

	#[test]
	fn an_invalid_later_frame_is_not_decoded_with_the_first() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("animation.bin");
		// A complete second block whose frame is wider than the canvas limit.
		let oversized: &[u8] = b",\0\0\0\0\xff\xff\x01\0\0\x02\x02\x4c\x01\0;";
		fs::write(&path, [GIF, RED, oversized].concat()).unwrap();
		let mut deck = Deck::open(path, false).unwrap();
		let Some(Media::Animated { first, mut decoder }) = deck.next(true, &Wake::Noop).unwrap()
		else {
			panic!("expected an animation");
		};
		assert_eq!(first.bitmap.pixel(0, 0).0, [255, 0, 0, 255]);
		assert!(decoder.advance().is_err());
		assert!(!deck.has_next());
	}

	#[test]
	fn video_extensions_do_not_force_the_video_backend() {
		let dir = tempfile::tempdir().unwrap();
		png(&dir.path().join("renamed.MP4"), 7);
		let mut deck = folder(dir.path()).unwrap();
		assert_eq!(width(deck.next(false, &Wake::Noop)), 7);
		assert!(!video_container(b"#EXTM3U\n#EXTINF:1,\nclip.ts\n\0"));
		assert!(!video_container(b"ffconcat version 1.0\nfile clip.mp4\n\0"));
		assert!(video_container(b"\0\0\0\x18ftypisom\0\0\0\0isommp42"));
	}

	#[cfg(unix)]
	#[test]
	fn a_file_swapped_for_a_link_after_listing_is_not_followed() {
		let dir = tempfile::tempdir().unwrap();
		let outside = tempfile::tempdir().unwrap();
		let path = dir.path().join("picture.png");
		let target = outside.path().join("other.png");
		png(&path, 1);
		png(&target, 2);
		let mut deck = folder(dir.path()).unwrap();
		fs::remove_file(&path).unwrap();
		std::os::unix::fs::symlink(target, path).unwrap();
		assert!(deck.next(false, &Wake::Noop).is_err());
	}
}
