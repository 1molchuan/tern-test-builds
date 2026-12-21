//! The worker's slideshow. Keep paths, not decoded pictures, between turns.

use std::{
	collections::VecDeque,
	fs,
	io::Read as _,
	path::{Path, PathBuf},
};

use stencil_i18n::tr;
use stencil_image::{Format, Limits, PremulBitmap};

const MAX_BYTES: u64 = 64 << 20;
const MAX_SIDE: u32 = 3840;
const SOURCE_LIMITS: Limits = Limits { side: 16_384, pixels: 64 << 20 };

/// The current path stays out of the draw until another picture succeeds.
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
	/// List a folder once. Decoding is lazy, even for the first picture.
	pub(super) fn open(path: PathBuf, folder: bool) -> Result<Self, String> {
		let files = if folder {
			fs::read_dir(path)
				.map_err(|e| e.to_string())?
				.filter_map(|entry| {
					let entry = entry.ok()?;
					let path = entry.path();
					extension(&path)?;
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

	/// Whether there is another candidate besides the displayed picture.
	pub(super) fn has_next(&self) -> bool {
		!self.files.is_empty()
	}

	/// `Ok(None)` leaves the current picture up when no alternative survived.
	pub(super) fn next(&mut self, shuffle: bool) -> Result<Option<PremulBitmap>, String> {
		self.draw(shuffle, crate::random)
	}

	fn draw(
		&mut self,
		shuffle: bool,
		mut random: impl FnMut() -> Option<u128>,
	) -> Result<Option<PremulBitmap>, String> {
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
			let bitmap = match picture(&path) {
				Ok(bitmap) => bitmap,
				Err(_) if self.folder => continue,
				Err(error) => return Err(error),
			};
			if let Some(previous) = self.current.replace(path) {
				self.files.push_back(previous);
			}
			if shuffle && remaining == 0 {
				self.remaining = Some(self.files.len());
			}
			return Ok(Some(bitmap));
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

fn picture(path: &Path) -> Result<PremulBitmap, String> {
	// A file may have been replaced since the folder was listed.
	let file = stencil_os::fs::open_no_follow(path, fs::File::options().read(true))
		.map_err(|e| e.to_string())?;
	let meta = file.metadata().map_err(|e| e.to_string())?;
	if !meta.is_file() {
		return Err(tr!("files_carly.carly_attach.not_a_regular_file").into_owned());
	}
	let size = meta.len();
	if size > MAX_BYTES {
		return Err(tr!("blocks.notebook.image_too_large").into_owned());
	}
	let mut bytes = Vec::with_capacity(size as usize + 1);
	file
		.take(size + 1)
		.read_to_end(&mut bytes)
		.map_err(|e| e.to_string())?;
	if bytes.len() == size as usize
		&& let Some(format) =
			Format::sniff(&bytes).or_else(|| extension(path).filter(|f| f.extension_only()))
		&& let Some(bitmap) = format.preview(&bytes, MAX_SIDE, SOURCE_LIMITS)
	{
		return Ok(bitmap);
	}
	Err(tr!("stage.annotate.tern_can_t_read_the_picture_s").into_owned())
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
			assert_eq!(deck.next(false).unwrap().unwrap().width, width);
		}
	}

	#[test]
	fn shuffled_rounds_visit_each_image_once_without_repeating_at_the_seam() {
		let dir = tempfile::tempdir().unwrap();
		for width in 1..=4 {
			png(&dir.path().join(format!("{width}.png")), width);
		}
		let mut deck = folder(dir.path()).unwrap();
		let mut last = deck.next(false).unwrap().unwrap().width;
		let mut rolls = [2, 0, 1, 0, 1, 2].into_iter().cycle();
		for _ in 0..4 {
			let mut round = [0; 4];
			for width in &mut round {
				*width = deck.draw(true, || rolls.next()).unwrap().unwrap().width;
				assert_ne!(*width, last);
				last = *width;
			}
			round.sort_unstable();
			assert_eq!(round, [1, 2, 3, 4]);
		}
		assert_eq!(deck.next(false).unwrap().unwrap().width, last % 4 + 1);
	}

	#[test]
	fn failed_draws_never_redisplay_the_current_image() {
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path();
		png(&root.join("a.png"), 1);
		fs::write(root.join("b.png"), b"broken").unwrap();
		png(&root.join("c.png"), 3);
		let mut deck = folder(root).unwrap();
		assert_eq!(deck.next(false).unwrap().unwrap().width, 1);
		assert_eq!(deck.draw(true, || Some(0)).unwrap().unwrap().width, 3);
		fs::remove_file(root.join("a.png")).unwrap();
		assert!(deck.has_next());
		assert!(deck.next(true).unwrap().is_none());
		assert!(!deck.has_next());
	}

	#[test]
	fn empty_and_unreadable_folders_fail_before_any_picture() {
		let dir = tempfile::tempdir().unwrap();
		let empty = tr!("prefs.background.empty");
		assert_eq!(folder(dir.path()).err().unwrap(), empty);
		fs::write(dir.path().join("broken.png"), b"not a picture").unwrap();
		assert_eq!(folder(dir.path()).unwrap().next(false).err().unwrap(), empty);
	}

	#[test]
	fn a_single_picture_is_sniffed_and_never_scheduled_again() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("picture.bin");
		png(&path, 7);
		let mut deck = Deck::open(path.clone(), false).unwrap();
		assert_eq!(deck.next(true).unwrap().unwrap().width, 7);
		assert!(!deck.has_next());
		fs::write(&path, b"broken").unwrap();
		assert!(Deck::open(path, false).unwrap().next(false).is_err());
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
		assert!(deck.next(false).is_err());
	}
}
