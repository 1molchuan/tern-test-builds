//! The signed-in Stencil account's profile picture (the `id_token`'s
//! `picture` claim, [`account::picture`]) on the account's avatars: the tab
//! bar's peer stack and the host popover (`view::hosts`).
//!
//! A picture loads off the UI thread once per [`Source`]. Its URL is
//! content-addressed (a changed picture is a new URL), so the bytes are kept
//! under `<cache>/avatars/<sha256(url)>` and never fetched again. It is
//! decoded, center-cropped to a square of at most [`MAX_SIDE`] px and
//! uploaded with its smaller mip levels; each avatar paints the smallest
//! level that covers its device pixels. Until it arrives, and when it fails,
//! the avatar keeps its initial. Signing out or another account drops it.

#[cfg(not(target_arch = "wasm32"))]
use std::{io::Read as _, path::Path};
use std::{path::PathBuf, rc::Rc};

#[cfg(not(target_arch = "wasm32"))]
use flume::Receiver;
#[cfg(not(target_arch = "wasm32"))]
use stencil_image::{Format, Limits, PixelRect, PremulBitmap};
#[cfg(not(target_arch = "wasm32"))]
use stencil_ui::gfx::{ImageData, ImageFormat};
use stencil_ui::{ImageKey, NodeId, PaintCx, Painted, Ui, gfx};

use super::{Tern, account};

/// The largest picture file or download read, in bytes.
#[cfg(not(target_arch = "wasm32"))]
const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// Pictures with more pixels than this are refused.
#[cfg(not(target_arch = "wasm32"))]
const MAX_PIXELS: u64 = 16 * 1024 * 1024;

/// The largest level kept, in px a side (Stencil serves 256).
#[cfg(not(target_arch = "wasm32"))]
const MAX_SIDE: u32 = 256;

/// The smallest level kept, in px a side.
#[cfg(not(target_arch = "wasm32"))]
const MIN_SIDE: u32 = 16;

/// Where a picture comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
	/// The `picture` claim: an absolute URL.
	Url(String),
	/// A local image (the `account signed-in … picture "<file>"` scenario).
	File(PathBuf),
}

/// The account picture: what shows, what loads.
#[derive(Default)]
pub struct Picture {
	/// The picture shown or loading.
	source:  Option<Source>,
	/// Its uploaded levels, largest first: side in px and image.
	levels:  Rc<[(u32, ImageKey)]>,
	/// The decoded levels of [`Self::source`], until they arrive.
	#[cfg(not(target_arch = "wasm32"))]
	loading: Option<Receiver<Option<Vec<PremulBitmap>>>>,
	/// Wakes the window when they do.
	#[cfg(not(target_arch = "wasm32"))]
	wake:    stencil_thread::Wake,
}

impl Picture {
	/// Takes the window's wake for the loads to come.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn set_wake(&mut self, wake: stencil_thread::Wake) {
		self.wake = wake;
	}

	/// What the avatars show: the uploaded picture's first image, if any
	/// (it changes with the picture).
	pub fn shown(&self) -> Option<ImageKey> {
		self.levels.first().map(|&(_, key)| key)
	}

	/// Paints the picture over avatar `node` (`.tn-peer-av.tn-me`), its initial
	/// hidden; nothing until there is one.
	pub fn paint(&self, ui: &mut Ui<Tern>, node: NodeId) {
		if self.levels.is_empty() {
			return;
		}
		ui.add_class(node, "has-img");
		ui.set_painted(node, Avatar(Rc::clone(&self.levels)));
	}
}

/// The picture on one avatar: the smallest level covering its device pixels.
struct Avatar(Rc<[(u32, ImageKey)]>);

impl Painted for Avatar {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let size = cx.content.w.min(cx.content.h);
		let device = size * cx.scale;
		let Some(&(_, key)) = self
			.0
			.iter()
			.rev()
			.find(|&&(side, _)| side as f32 >= device)
			.or_else(|| self.0.first())
		else {
			return;
		};
		let Some(image) = cx.image(key) else {
			return;
		};
		let rect = gfx::Rect { x: cx.content.x, y: cx.content.y, w: size, h: size };
		cx.scene
			.image(rect, gfx::Radii::all(size / 2.0), image, 1.0, gfx::Sampling::Linear);
	}
}

/// Follows the window's account: drops the picture of an account no longer
/// signed in and starts loading the new one's.
pub fn sync(app: &mut Tern) {
	let wanted = account::picture(app);
	if app.picture.source.as_ref() == wanted {
		return;
	}
	let wanted = wanted.cloned();
	for &(_, key) in app.picture.levels.iter() {
		app.ui.remove_image(key);
	}
	app.picture.levels = Rc::new([]);
	#[cfg(not(target_arch = "wasm32"))]
	{
		app.picture.loading = wanted.clone().map(|source| {
			let (tx, rx) = flume::unbounded();
			let wake = app.picture.wake.clone();
			stencil_thread::Builder::new("stencil-account-picture", stencil_thread::Qos::User)
				.spawn(move || {
					let _span = tracing::debug_span!("account_picture").entered();
					let levels = load(&source)
						.inspect_err(|e| match &source {
							Source::File(path) => tracing::warn!(
								path = %path.display(), error = %e, "cannot load account picture"
							),
							Source::Url(url) => tracing::warn!(
								error = %e.replace(url, "[picture URL]"), "cannot load account picture"
							),
						})
						.ok();
					if tx.send(levels).is_ok() {
						wake.wake();
					}
				})
				.expect("failed to spawn thread");
			rx
		});
	}
	app.picture.source = wanted;
}

/// Whether the account's picture has loaded (or failed to), or it has none.
#[cfg(not(target_arch = "wasm32"))]
pub fn settled(app: &Tern) -> bool {
	account::picture(app).is_none_or(|wanted| {
		app.picture.source.as_ref() == Some(wanted) && app.picture.loading.is_none()
	})
}

/// Uploads the picture once it loaded and shows it.
#[cfg(not(target_arch = "wasm32"))]
pub fn poll(app: &mut Tern) {
	let Some(rx) = &app.picture.loading else {
		return;
	};
	let levels = match rx.try_recv() {
		Ok(levels) => levels,
		Err(flume::TryRecvError::Empty) => return,
		Err(error) => {
			tracing::warn!(error = %error, "account picture worker disconnected");
			None
		},
	};
	app.picture.loading = None;
	let Some(levels) = levels else {
		return;
	};
	app.picture.levels = levels
		.into_iter()
		.map(|level| {
			let key = app.ui.add_image(ImageData {
				width:  level.width,
				height: level.height,
				format: ImageFormat::Rgba8Premul,
				bytes:  level.pixels.iter().flat_map(|px| px.0).collect(),
			});
			(level.width, key)
		})
		.collect();
	app.render();
}

/// Reads and decodes `source`'s picture.
#[cfg(not(target_arch = "wasm32"))]
fn load(source: &Source) -> Result<Vec<PremulBitmap>, String> {
	match source {
		Source::File(path) => {
			let bytes = read(path).map_err(|e| format!("{}: {e}", path.display()))?;
			levels(&bytes)
		},
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		Source::Url(url) => fetch(url),
		#[cfg(any(target_os = "ios", target_os = "android"))]
		Source::Url(url) => Err(format!("{url}: not fetched on iOS")),
	}
}

/// The picture at `url`: from the cache, else downloaded (and cached once
/// it decodes).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn fetch(url: &str) -> Result<Vec<PremulBitmap>, String> {
	use sha2::{Digest, Sha256};
	use stencil_encoding::hex;
	use stencil_sys::user::Env;

	let cached = Env::current()
		.cache_dir("Tern")
		.map(|dir| dir.join("avatars").join(hex::encode(&Sha256::digest(url))));
	if let Some(levels) = cached
		.as_deref()
		.and_then(|path| {
			read(path)
				.inspect_err(|error| {
					if error.kind() != std::io::ErrorKind::NotFound {
						tracing::warn!(
							path = %path.display(), error = %error, "cannot read picture cache"
						);
					}
				})
				.ok()
		})
		.and_then(|bytes| {
			levels(&bytes)
				.inspect_err(|error| tracing::warn!(error = %error, "cannot decode cached picture"))
				.ok()
		}) {
		return Ok(levels);
	}
	// The issuer's own origin may be plain HTTP in development.
	let origin = crate::account::origin();
	if !url.starts_with("https://") && !url.starts_with(&format!("{origin}/")) {
		return Err(format!("{url}: not an https URL"));
	}
	let mut response = crate::account::http_agent(Some(std::time::Duration::from_secs(30)))
		.get(url)
		.call()
		.map_err(|e| format!("{url}: {e}"))?;
	let status = response.status().as_u16();
	if status != 200 {
		return Err(format!("{url} answered {status}"));
	}
	let bytes = response
		.body_mut()
		.with_config()
		.limit(MAX_BYTES)
		.read_to_vec()
		.map_err(|e| format!("{url}: {e}"))?;
	let levels = levels(&bytes).map_err(|e| format!("{url}: {e}"))?;
	if let Some(path) = cached {
		store(&path, &bytes);
	}
	Ok(levels)
}

/// The file at `path`, refused past [`MAX_BYTES`].
#[cfg(not(target_arch = "wasm32"))]
fn read(path: &Path) -> std::io::Result<Vec<u8>> {
	let mut bytes = Vec::new();
	std::fs::File::open(path)?
		.take(MAX_BYTES + 1)
		.read_to_end(&mut bytes)?;
	if bytes.len() as u64 > MAX_BYTES {
		return Err(std::io::Error::other("too large for a picture"));
	}
	Ok(bytes)
}

/// Writes `bytes` to `path` whole (a rename); failing only costs a refetch.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn store(path: &Path, bytes: &[u8]) {
	let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
	let stored = path
		.parent()
		.map_or(Ok(()), std::fs::create_dir_all)
		.and_then(|()| std::fs::write(&tmp, bytes))
		.and_then(|()| std::fs::rename(&tmp, path));
	if let Err(e) = stored {
		let _ = std::fs::remove_file(&tmp);
		tracing::warn!(path = %path.display(), error = %e, "cannot cache account picture");
	}
}

/// Decodes a PNG, JPEG, GIF or WebP picture into premultiplied levels,
/// largest first: its center square halved down to at most [`MAX_SIDE`],
/// then halved again down to [`MIN_SIDE`].
#[cfg(not(target_arch = "wasm32"))]
fn levels(bytes: &[u8]) -> Result<Vec<PremulBitmap>, String> {
	let _span = tracing::debug_span!("picture_decode", bytes = bytes.len()).entered();
	let format = Format::sniff(bytes).ok_or("not a PNG, JPEG, GIF or WebP image")?;
	let limits = Limits { pixels: MAX_PIXELS, ..Limits::NONE };
	let bitmap = stencil_image::decode(format, bytes, limits).map_err(|e| e.to_string())?;
	let side = bitmap.width.min(bitmap.height);
	let square = PixelRect::new((bitmap.width - side) / 2, (bitmap.height - side) / 2, side, side);
	let mut top = bitmap.crop(square).premultiply();
	while top.width > MAX_SIDE {
		top = stencil_image::halve(&top);
	}
	let mut levels = vec![top];
	while let Some(last) = levels.last().filter(|l| l.width / 2 >= MIN_SIDE) {
		let next = stencil_image::halve(last);
		levels.push(next);
	}
	Ok(levels)
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgba8;

	use super::*;

	#[test]
	fn pictures_crop_to_their_center_square_and_shrink_to_mip_levels() {
		// 600 × 400: red sides around a blue center square.
		let (w, h) = (600, 400);
		let pixels: Vec<Rgba8> = (0..w * h)
			.map(|i| {
				if (100..500).contains(&(i % w)) {
					Rgba8([0, 0, 255, 255])
				} else {
					Rgba8([255, 0, 0, 255])
				}
			})
			.collect();
		let mut png = Vec::new();
		stencil_image::encode_png(w, h, &pixels, &mut png).expect("png");
		let decoded = levels(&png).expect("decodes");
		let sides: Vec<u32> = decoded.iter().map(|l| l.width).collect();
		assert_eq!(sides, [200, 100, 50, 25]);
		assert!(decoded.iter().all(|l| l.height == l.width));
		assert!(
			decoded[0].pixels.iter().all(|px| px.0 == [0, 0, 255, 255]),
			"only the center square is kept"
		);
		assert!(levels(b"<html>not found</html>").is_err());
	}
}
