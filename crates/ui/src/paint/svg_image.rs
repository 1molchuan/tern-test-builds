//! URL images cached by source: SVG drawing operations stay vector, while
//! raster formats upload once. The document decodes text-free `data:` SVG
//! itself and hands every other URL to its [`UrlLoader`]
//! ([`Document::set_url_loader`]) with the document's fonts, so SVG `<text>`
//! draws with them and indexing the installed fonts stays off the UI thread.

use std::{rc::Rc, sync::Arc};

use smallvec::{SmallVec, smallvec};
use stencil_encoding::base64::decode_forgiving;
use stencil_hash::HashMap;

use crate::{Document, NodeId, gfx, text as txt};

/// Builds without use after which a cached image is released.
const MAX_AGE: u64 = 600;

/// Largest image side and pixel count decoded for a `url()`.
const LIMITS: ImageLimits = ImageLimits { side: 4096, pixels: 16_777_216 };

/// The URL a host leaves in place of one it refused to resolve (CSS's
/// invalid URL): loads nothing, and the host already said why.
const INVALID_URL: &str = "about:invalid";

/// The largest raster a [`UrlLoader`] decodes for a `url()` image; a larger
/// one is [`UrlResource::Failed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageLimits {
	/// The longest allowed width or height, in px.
	pub side:   u32,
	/// The most pixels (`width × height`) allowed.
	pub pixels: u64,
}

/// Loads the `url()` images a document does not decode itself.
///
/// Those are backgrounds, masks and filter textures other than text-free
/// `data:` SVG (a `data:` SVG with `<text>` comes here, so its fonts index
/// off the UI thread). Installed by the host with
/// [`Document::set_url_loader`] (`stencil-ui-loaders`' `FileLoader` reads
/// local files). Called on the paint path: a load that takes time answers
/// [`UrlResource::Pending`] and finishes off the UI thread.
pub trait UrlLoader: 'static {
	/// The resource at `url` (trimmed), decoded within `limits`; an SVG's
	/// `<text>` draws with `fonts`, the document's (build its database off the
	/// UI thread, and only for markup that needs it:
	/// [`txt::SvgFonts::database_for`]). Called once per cache miss (one dynamic
	/// call); hits never reach the loader. After [`UrlResource::Pending`], the
	/// URL is asked for again once [`Self::poll`] reports it.
	fn load(&self, url: &str, limits: ImageLimits, fonts: &txt::SvgFonts) -> UrlResource;

	/// Reports each URL whose pending load finished since the last call to
	/// `loaded`; the next [`Self::load`] of it returns the result. Called
	/// before every scene build while a load is pending (the document asks
	/// for frames until then), never otherwise.
	fn poll(&self, loaded: &mut dyn FnMut(&str));
}

/// What a [`UrlLoader`] has for a URL.
pub enum UrlResource {
	/// A drawing, kept as vector operations.
	Svg(gfx::Svg),
	/// Pixels to upload, its CSS size its pixel size.
	Bitmap(gfx::ImageData),
	/// Still loading: the URL draws nothing until [`UrlLoader::poll`] reports
	/// it.
	Pending,
	/// It does not load (missing, unreadable, too large, not an image); the
	/// loader logged why. Cached: it is not asked for again.
	Failed,
}

/// A URL's retained drawing or leased raster upload.
#[derive(Clone)]
pub enum UrlImage {
	/// Scale-independent drawing operations.
	Vector(Arc<gfx::Svg>),
	/// Uploaded pixels and intrinsic dimensions.
	Raster { image: gfx::ImageLease, size: gfx::Size },
}

impl UrlImage {
	/// Intrinsic dimensions in CSS pixels.
	pub fn size(&self) -> gfx::Size {
		match self {
			Self::Vector(svg) => svg.size(),
			Self::Raster { size, .. } => *size,
		}
	}

	/// Draws the source into `rect`, retaining any sampled upload.
	pub fn draw(&self, scene: &mut gfx::Scene, rect: gfx::Rect, sampling: gfx::Sampling) {
		match self {
			Self::Vector(svg) => svg.draw(scene, rect, None),
			Self::Raster { image, .. } => {
				scene.retain_image(image);
				scene.image(rect, gfx::Radii::ZERO, image.id(), 1.0, sampling);
			},
		}
	}
}

/// Where a cached URL stands.
enum State {
	/// Decoded, or `None` for a failure, so unreadable sources warn once.
	Loaded(Option<UrlImage>),
	/// The loader is still at it; the nodes that painted it since then
	/// repaint when it lands ([`Document::url_loaded`]).
	Pending(SmallVec<[NodeId; 2]>),
}

/// A cached URL.
struct Entry {
	state: State,
	used:  u64,
}

/// Source cache independent of device scale or destination dimensions.
#[derive(Default)]
pub struct UrlCache {
	entries: HashMap<String, Entry>,
	/// The host's loader for everything but text-free `data:` SVG.
	loader:  Option<Rc<dyn UrlLoader>>,
	/// How many entries are [`State::Pending`].
	pending: usize,
}

impl UrlCache {
	/// The image at `url` that `node` paints: loaded on first use (vectors
	/// parsed, their text drawn with `fonts`; rasters uploaded), `None` while
	/// it is pending or when it does not load.
	pub fn get(
		&mut self,
		url: &str,
		node: NodeId,
		fonts: &mut txt::FontSystem,
		gpu: &gfx::Gpu,
		renderer: &mut gfx::Renderer,
		frame: u64,
	) -> Option<UrlImage> {
		let url = url.trim();
		if let Some(entry) = self.entries.get_mut(url) {
			entry.used = frame;
			return match &mut entry.state {
				State::Loaded(image) => image.clone(),
				State::Pending(waiting) => {
					if !waiting.contains(&node) {
						waiting.push(node);
					}
					None
				},
			};
		}
		let state = match self.load(url, fonts) {
			UrlResource::Svg(svg) => State::Loaded(Some(UrlImage::Vector(Arc::new(svg)))),
			UrlResource::Bitmap(data) => {
				let size = gfx::Size::new(data.width as f32, data.height as f32);
				let image = renderer.upload_image(gpu, &data);
				State::Loaded(Some(UrlImage::Raster {
					image: renderer.retire_image_on_drop(image),
					size,
				}))
			},
			UrlResource::Pending => {
				self.pending += 1;
				State::Pending(smallvec![node])
			},
			UrlResource::Failed => {
				if url != INVALID_URL {
					tracing::warn!(url = url.get(..120).unwrap_or(url), "cannot load CSS image url()");
				}
				State::Loaded(None)
			},
		};
		let image = match &state {
			State::Loaded(image) => image.clone(),
			State::Pending(_) => None,
		};
		self
			.entries
			.insert(url.to_owned(), Entry { state, used: frame });
		image
	}

	/// Text-free `data:` SVG decoded here; anything else from the loader with
	/// the document's fonts (taken from `fonts` only then). Without a loader,
	/// `data:` SVG decodes here whatever it holds, its text not drawn.
	fn load(&self, url: &str, fonts: &mut txt::FontSystem) -> UrlResource {
		if url == INVALID_URL {
			return UrlResource::Failed;
		}
		if is_data_svg(url) {
			let Some(markup) = decode_image_url(url) else {
				return UrlResource::Failed;
			};
			if self.loader.is_none() || !txt::SvgFonts::draws_text(&markup) {
				return parse_svg(&markup);
			}
		}
		self.loader.as_ref().map_or_else(
			|| {
				tracing::debug!("no URL loader installed: only data: SVG url() images load");
				UrlResource::Failed
			},
			|loader| loader.load(url, LIMITS, &fonts.svg_fonts()),
		)
	}

	/// Releases unused sources; scenes retain uploads they still sample.
	pub fn evict(&mut self, frame: u64) {
		let pending = &mut self.pending;
		self.entries.retain(|_, entry| {
			let keep = entry.used + MAX_AGE >= frame;
			if !keep && matches!(entry.state, State::Pending(_)) {
				*pending -= 1;
			}
			keep
		});
	}

	/// Whether a load is pending: the document keeps asking for frames.
	pub(super) const fn waiting(&self) -> bool {
		self.pending > 0
	}

	/// Drops `url`'s entry; the nodes that waited on it, if it was pending.
	fn forget(&mut self, url: &str) -> SmallVec<[NodeId; 2]> {
		match self.entries.remove(url).map(|entry| entry.state) {
			Some(State::Pending(waiting)) => {
				self.pending -= 1;
				waiting
			},
			_ => SmallVec::new(),
		}
	}
}

/// Hands the loads that finished to the document before a build: one
/// dynamic call per build while any is pending, nothing otherwise.
pub(super) fn poll(doc: &mut Document) {
	let urls = &doc.paint.caches.urls;
	let Some(loader) = urls
		.loader
		.as_ref()
		.filter(|_| urls.waiting())
		.map(Rc::clone)
	else {
		return;
	};
	loader.poll(&mut |url| doc.url_loaded(url));
}

impl Document {
	/// Installs the loader of every `url()` image but text-free `data:` SVG
	/// (which the document decodes itself); without one, those draw nothing
	/// and `data:` SVG text is not drawn. Install it before the first paint,
	/// one loader per document: URLs already cached keep what they loaded as.
	pub fn set_url_loader(&mut self, loader: Rc<dyn UrlLoader>) {
		self.paint.caches.urls.loader = Some(loader);
	}

	/// The resource at `url` is ready (a [`UrlResource::Pending`] load
	/// finished) or changed: drops its cache entry and repaints the nodes
	/// that waited on it, which ask the loader again. Called by
	/// [`UrlLoader::poll`]'s callback, or by hosts that learn of it otherwise.
	pub fn url_loaded(&mut self, url: &str) {
		// An already loaded URL may have no waiting nodes or even an image
		// handle (for vector content), so a chunk cannot track it by version.
		self.paint.lists.get_mut().clear();
		for node in self.paint.caches.urls.forget(url.trim()) {
			if self.nodes.contains_key(node) {
				self.mark_repaint(node);
			}
		}
		self.paint.dirty = true;
	}
}

/// Whether `url` is a `data:image/svg+xml` URL.
fn is_data_svg(url: &str) -> bool {
	url.get(..5)
		.filter(|scheme| scheme.eq_ignore_ascii_case("data:"))
		.and_then(|_| url[5..].split([',', ';']).next())
		.is_some_and(|mime| mime.trim().eq_ignore_ascii_case("image/svg+xml"))
}

/// SVG markup as a drawing without fonts (`Failed` when it does not parse).
fn parse_svg(markup: &[u8]) -> UrlResource {
	let _span = tracing::debug_span!("svg_parse", bytes = markup.len()).entered();
	match usvg::Tree::from_data(markup, &usvg::Options::default()) {
		Ok(tree) => UrlResource::Svg(gfx::Svg::new(Arc::new(tree))),
		Err(error) => {
			tracing::debug!(bytes = markup.len(), %error, "cannot parse a data: SVG image");
			UrlResource::Failed
		},
	}
}

/// The bytes of an image data URL (`data:image/…[;base64],…`): `None` for
/// another URL or undecodable base64. For [`UrlLoader`]s that decode
/// `data:` rasters and SVG as the document decodes text-free `data:` SVG.
pub fn decode_image_url(url: &str) -> Option<Vec<u8>> {
	let rest = url.trim().strip_prefix("data:")?;
	let (meta, data) = rest.split_once(',')?;
	if !meta.to_ascii_lowercase().starts_with("image/") {
		return None;
	}
	let decoded = percent_decode(data);
	if meta.ends_with(";base64") {
		decode_forgiving(&decoded).ok()
	} else {
		Some(decoded)
	}
}

/// `%XX` decoding.
fn percent_decode(s: &str) -> Vec<u8> {
	let bytes = s.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		if bytes[i] == b'%'
			&& i + 2 < bytes.len()
			&& let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
		{
			out.push(h << 4 | l);
			i += 3;
			continue;
		}
		out.push(bytes[i]);
		i += 1;
	}
	out
}

/// Value of a hex digit.
const fn hex(b: u8) -> Option<u8> {
	match b {
		b'0'..=b'9' => Some(b - b'0'),
		b'a'..=b'f' => Some(b - b'a' + 10),
		b'A'..=b'F' => Some(b - b'A' + 10),
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	use std::cell::{Cell, RefCell};

	use super::*;

	/// A loader that answers `Pending` until [`Self::finish`], then a 2×1
	/// raster.
	#[derive(Default)]
	struct Later {
		loads:    Cell<u32>,
		finished: RefCell<Vec<String>>,
		done:     Cell<bool>,
	}

	impl Later {
		fn finish(&self, url: &str) {
			self.done.set(true);
			self.finished.borrow_mut().push(url.to_owned());
		}
	}

	impl UrlLoader for Later {
		fn load(&self, _url: &str, _limits: ImageLimits, _fonts: &txt::SvgFonts) -> UrlResource {
			self.loads.set(self.loads.get() + 1);
			if !self.done.get() {
				return UrlResource::Pending;
			}
			UrlResource::Bitmap(gfx::ImageData {
				width:  2,
				height: 1,
				format: gfx::ImageFormat::Rgba8Premul,
				bytes:  vec![255; 8],
			})
		}

		fn poll(&self, loaded: &mut dyn FnMut(&str)) {
			for url in self.finished.take() {
				loaded(&url);
			}
		}
	}

	#[test]
	fn data_svg_decodes_without_a_loader_and_other_urls_need_one() {
		let svg =
			"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='8'/%3E";
		let mut fonts = txt::FontSystem::new();
		let cache = UrlCache::default();
		let UrlResource::Svg(drawing) = cache.load(svg, &mut fonts) else {
			panic!("a data: SVG stays vector");
		};
		assert_eq!(drawing.size(), gfx::Size::new(16.0, 8.0));
		assert!(matches!(cache.load("data:image/svg+xml,<nope", &mut fonts), UrlResource::Failed));
		assert!(!is_data_svg("data:image/png;base64,AAAA"), "rasters go to the loader");
		assert!(!is_data_svg("/tmp/a.svg"));
		assert!(matches!(cache.load("/tmp/a.svg", &mut fonts), UrlResource::Failed));
		assert!(matches!(cache.load(INVALID_URL, &mut fonts), UrlResource::Failed));
	}

	#[test]
	fn data_svg_with_text_goes_to_the_loader() {
		let plain =
			"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='8'/%3E";
		let text = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' \
		            height='8'%3E%3Ctext y='8'%3Ea%3C/text%3E%3C/svg%3E";
		let mut fonts = txt::FontSystem::new();
		let mut cache = UrlCache::default();
		assert!(
			matches!(cache.load(text, &mut fonts), UrlResource::Svg(_)),
			"without a loader, text SVG decodes here as before"
		);
		let loader = Rc::new(Later::default());
		cache.loader = Some(Rc::clone(&loader) as Rc<dyn UrlLoader>);
		assert!(matches!(cache.load(plain, &mut fonts), UrlResource::Svg(_)));
		assert_eq!(loader.loads.get(), 0, "text-free data: SVG decodes here");
		assert!(matches!(cache.load(text, &mut fonts), UrlResource::Pending));
		assert_eq!(loader.loads.get(), 1, "text indexes fonts off the UI thread");
	}

	#[test]
	fn a_pending_url_repaints_its_nodes_when_the_loader_reports_it() {
		let mut doc = Document::new();
		let node = doc.create(crate::Tag::Div);
		let root = doc.root();
		doc.append(root, node);
		let loader = Rc::new(Later::default());
		doc.set_url_loader(Rc::clone(&loader) as Rc<dyn UrlLoader>);
		let urls = &mut doc.paint.caches.urls;
		urls
			.entries
			.insert("/a.png".into(), Entry { state: State::Pending(smallvec![node]), used: 0 });
		urls.pending = 1;
		poll(&mut doc);
		assert!(doc.paint.caches.urls.waiting(), "nothing reported yet");
		loader.finish("/a.png");
		poll(&mut doc);
		assert!(!doc.paint.caches.urls.waiting());
		assert!(doc.paint.caches.urls.entries.is_empty(), "the next paint asks the loader again");
		assert!(doc.paint.dirty);
	}
}
