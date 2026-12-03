//! Media kinds (`docs/src/elements/text.md`, `data.md`): `math` and
//! `image`.
//!
//! - `math`: TeX in `text`, typeset by kit's markdown path (`stencil-tex` SVG
//!   in `currentColor`): `display:true` as a centered display block, else
//!   inline. A formula that does not typeset shows its source, titled with the
//!   error. DOM: `div.sf-math[.display] > div.md > …`.
//! - `image`: the blob `blob` (the sha256 of a `b` verb's bytes) decoded
//!   natively (PNG, JPEG, GIF, WebP; at most [`MAX_SIDE`] px a side), uploaded
//!   premultiplied and painted into a frame with the image's aspect ratio:
//!   `w`/`h` (source px) give the natural size and ratio (else the decoded
//!   size), the frame fills the width but never grows past it, and `max` bounds
//!   it (its width through the common props, its height here). Raster pixels
//!   are placed in the frame by its `object-fit` (`contain` unless a sheet says
//!   otherwise) and sampled by `image-rendering`. Animated GIF, APNG and WebP
//!   blobs upload every frame (see `anim`) and play on the document clock. SVG
//!   frames use the same intrinsic sizing as rasters. `alt` names it. Children
//!   are drawn over the picture in `div.sf-img-over` (the slot). A blob that is
//!   missing (not sent, or evicted) or does not decode shows a calm placeholder
//!   card instead: `div.sf-image.missing > div.sf-img-card > (image icon +
//!   alt)`. DOM when shown: `div.sf-image > img.sf-img-frame +
//!   div.sf-img-over`, `.portrait` when its natural size is taller than wide (a
//!   sheet that covers a box with pictures shows those whole instead). The
//!   upload is shared by blob id within the view; [`unmount`] returns it to a
//!   bounded idle cache so scrolling an image away and back does not decode it
//!   again. Raster misses decode on a bounded native worker pool, showing a
//!   loading card until a weak-view callback installs the pixels. wasm defers
//!   decoding to a `ui.after(0)` callback. A blob arriving after its image drew
//!   (a program may send the frame first) shows on the next sync ([`arrived`]).
//!   `builtin` names an image Tern ships ([`BUILTIN_IMAGES`]), drawn instead of
//!   any blob. A click on a drawn blob image (`.sf-zoom`, a zoom-in cursor)
//!   zooms it (the `zoom` action: [`crate::Output::Zoom`]) unless the node has
//!   a click action of its own; an `annotate` one ([`crate::Output::Annotate`])
//!   marks it `.sf-annotate` and lays a pen over the picture
//!   (`div.sf-img-edit`, after the slot) that shows on hover.

use std::{
	cell::{Cell, RefCell},
	rc::{Rc, Weak},
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use stencil_cache::Lru;
use stencil_hash::{HashMap, HashSet};
use stencil_i18n::tr;
use stencil_image::{Format, Limits};
use stencil_markdown_view::MarkdownHandle;
use stencil_math::Size;
use stencil_term::{Kind, Node, Surfaces};
use stencil_tern_icons::Icon;
use stencil_ui::{
	EventKind, HasUi, InlineStyle, NodeId, PaintCx, Painted, Tag, Ui,
	css::{Length, Property as P},
	gfx::{self, ImageData, ImageFormat},
};

use crate::{
	kinds::{chips, md},
	props::{Extent, Props},
	view::{Cx, Mounted, Pass, State},
};

mod anim;
mod decode_job;
mod thumb;
use anim::FrameSet;
use decode_job::Job;
pub(crate) use thumb::{thumb, thumb_release};

/// The longest image side decoded, in px.
pub const MAX_SIDE: u32 = 4096;

/// Most decoded bytes of one animation's frames; a larger animation (or one
/// with more than [`MAX_FRAMES`]) shows its first frame, still.
const ANIMATION_BYTES: u64 = 64 * 1024 * 1024;

/// Most frames of one animation played.
const MAX_FRAMES: u32 = 1024;

/// Corner radius of a painted image, in CSS px (zoomed with the region).
const RADIUS: f32 = 6.0;

/// Builds or patches a `math` or `image` node (see the module docs).
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	match node.kind() {
		Kind::Math => math(cx, node, m),
		Kind::Image => {
			if pass.first {
				zoom_on_click(cx, node, m);
				let over = cx.ui.create(Tag::Div);
				cx.ui.add_class(over, "sf-img-over");
				cx.ui.append(m.el, over);
				m.slot = Some(over);
				m.state::<ImageState>().over = Some(over);
			}
			image(cx, node, m);
		},
		_ => {},
	}
}

/// A click on the drawn image zooms it (see the module docs); one on its
/// children does not.
fn zoom_on_click<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &Mounted) {
	let (id, el) = (node.id().to_owned(), m.el);
	cx.on(el, EventKind::Click, move |st, ui, ev| {
		// `.sf-zoom` is off while the node has a click action of its own.
		if !ui.has_class(el, "sf-zoom")
			|| std::iter::once(ev.target)
				.chain(ui.ancestors(ev.target))
				.take_while(|&at| at != el)
				.any(|at| ui.has_class(at, "sf-img-over"))
		{
			return;
		}
		ev.stop();
		crate::view::run_action(st, ui, &id, "zoom", ev);
	});
}

/// The markdown source that typesets `tex`: a `$$` block for display math,
/// else an inline `\(…\)` span (display blocks drop blank lines, which
/// would end them; inline math is one line).
pub fn math_source(tex: &str, display: bool) -> String {
	if display {
		let body: Vec<&str> = tex.lines().filter(|l| !l.trim().is_empty()).collect();
		format!("$$\n{}\n$$\n", body.join("\n"))
	} else {
		format!("\\({}\\)", tex.replace(['\n', '\r'], " ").trim())
	}
}

/// A drawn `math` node.
struct MathState<A: 'static> {
	/// The markdown view.
	view:   Option<MarkdownHandle<A>>,
	/// The source shown.
	source: String,
}

impl<A: 'static> Default for MathState<A> {
	fn default() -> Self {
		Self { view: None, source: String::new() }
	}
}

/// Draws a `math` node.
fn math<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let p = Props(node.props());
	let display = p.flag("display");
	let source = math_source(p.str("text").unwrap_or_default(), display);
	let el = m.el;
	cx.ui.toggle_class(el, "display", display);
	let s = m.state::<MathState<A>>();
	if s.source == source && s.view.is_some() {
		return;
	}
	match &mut s.view {
		Some(view) => view.set_source(cx.ui, &source),
		None => {
			s.view = Some(md::mount_view(cx.ui, el, md::Content {
				source:      &source,
				streaming:   false,
				math:        true,
				marks:       md::Marks::default(),
				mark_hosts:  Rc::default(),
				definitions: Rc::default(),
				state:       Rc::downgrade(cx.rc),
				images:      None,
				code_icons:  false,
			}));
		},
	}
	s.source = source;
}

/// Images Tern ships, by `builtin` name, as SVG: `omp` is omp's gradient
/// mark, whose classes are animation hooks for the welcome card
/// (`omp-transcript.css`): `trace` (the outline, `pathLength=1` for a
/// draw-on), `mark` (the fills) and the gradient stops `s0`–`s2`.
const BUILTIN_IMAGES: &[(&str, &[u8])] = &[("omp", include_bytes!("../../images/omp.svg"))];

/// The SVG of builtin image `name` ([`BUILTIN_IMAGES`]).
fn builtin(name: &str) -> Option<&'static [u8]> {
	BUILTIN_IMAGES
		.iter()
		.find(|(n, _)| *n == name)
		.map(|(_, svg)| *svg)
}

/// What an image shows: the builtin or blob and the sizing props.
#[derive(Clone, Debug, Default, PartialEq)]
struct Shown {
	/// The `builtin` name, empty for none.
	builtin: String,
	/// The blob id.
	blob:    String,
	/// `alt`.
	alt:     String,
	/// `w`, `h` (source px).
	size:    (Option<f32>, Option<f32>),
	/// The `max.h` bound in px.
	max_h:   Option<f32>,
}

/// A drawn `image` node.
#[derive(Default)]
struct ImageState {
	/// What is drawn (`None` before the first draw).
	shown:   Option<Shown>,
	/// The upload's frames.
	frames:  Option<Rc<FrameSet>>,
	/// The children's overlay (the slot), kept when the picture changes.
	over:    Option<NodeId>,
	/// Holds a reference to a raster cache entry, including loading/errors.
	raster:  bool,
	/// The pending decode's generation.
	loading: Option<u64>,
	/// Decoded pixel size (an SVG's `viewBox` size).
	pixels:  (u32, u32),
	/// The blob is SVG, mounted as inline `svg` DOM (see [`mount_svg`]).
	vector:  bool,
	/// The pen shown over an image a click annotates ([`show_click`]).
	edit:    Option<NodeId>,
}

impl ImageState {
	/// Whether it shows the program's picture (its blob drawn), which a
	/// click zooms or annotates; a builtin image shows Tern's own.
	fn blob_drawn(&self) -> bool {
		self.frames.is_some()
			|| self.vector
				&& self
					.shown
					.as_ref()
					.is_some_and(|shown| builtin(&shown.builtin).is_none())
	}
}

/// What a click on a drawn blob image does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Click {
	/// Zooms it: the node has no click action of its own.
	Zoom,
	/// Opens it in the host's annotator (its own `annotate`).
	Annotate,
	/// Runs the program's own action.
	Own,
}

impl Click {
	/// What a click on image `id` does.
	fn of(st: &State, id: &str) -> Self {
		match st.click_act(id) {
			None => Self::Zoom,
			Some("annotate") => Self::Annotate,
			Some(_) => Self::Own,
		}
	}
}

/// Shows on image `el` what `click` does once its blob is drawn: `.sf-zoom`
/// (the zoom-in cursor) when it zooms; `.sf-annotate` and the pen over the
/// picture (`div.sf-img-edit`, shown on hover) when it annotates; neither
/// for the program's own action, which keeps the hand of every click action.
fn show_click<A: 'static>(ui: &mut Ui<A>, el: NodeId, s: &mut ImageState, click: Click) {
	let drawn = s.blob_drawn();
	let annotates = drawn && click == Click::Annotate;
	ui.toggle_class(el, "sf-zoom", drawn && click == Click::Zoom);
	ui.toggle_class(el, "sf-annotate", annotates);
	match (annotates, s.edit) {
		(true, None) => {
			let edit = ui.create(Tag::Div);
			ui.add_class(edit, "sf-img-edit");
			chips::append_icon(ui, edit, Icon::Pen);
			// After the slot: frames and placeholders go before it, and
			// `size_image` takes the first child for the picture.
			ui.append(el, edit);
			s.edit = Some(edit);
		},
		(false, Some(edit)) => {
			ui.remove(edit);
			s.edit = None;
		},
		_ => {},
	}
}

/// Most decoded bytes retained after their last mounted image leaves.
const IDLE_IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// Bound the bookkeeping for very small images too.
const IDLE_IMAGES: usize = 256;

/// One shared raster upload.
#[derive(Clone)]
struct Upload {
	frames: Rc<FrameSet>,
	pixels: (u32, u32),
	bytes:  usize,
}

/// Decoded premultiplied RGBA8 frames of one size, ready for upload.
struct Decoded {
	width:  u32,
	height: u32,
	/// Each frame's pixels and delay in ms (one frame for a still).
	frames: Vec<(Vec<u8>, u32)>,
	/// How many times the animation plays: 0 forever.
	plays:  u32,
}

/// An entry may have mounted references before its pixels arrive.
enum CachedData {
	Loading(Job),
	Ready(Upload),
	Missing(Missing),
}

/// One shared raster decode/upload. Active images are never evicted.
struct CachedImage {
	data:  CachedData,
	users: HashSet<String>,
	epoch: u64,
}

impl CachedImage {
	/// Resident upload bytes; pending/error bookkeeping is bounded by count.
	const fn bytes(&self) -> usize {
		match &self.data {
			CachedData::Ready(upload) => upload.bytes,
			_ => 0,
		}
	}
}

/// Cache generations: an old callback never drives a replacement decode.
static IMAGE_GENERATION: AtomicU64 = AtomicU64::new(1);

/// A mounted image's cache reference.
enum Acquired {
	Ready(Upload),
	Loading { epoch: u64, start: bool },
	Missing(Missing),
}

/// A finished decode and the mounted nodes waiting for it.
type Completed = (Result<Upload, Missing>, Vec<String>);

/// Raster uploads owned by one view, with a bounded least-recently-used
/// idle queue. Keys cannot cross UI documents. Blob ids are content hashes;
/// callers still check the blob store before reusing a cached upload.
pub(crate) struct ImageCache {
	entries:  HashMap<String, CachedImage>,
	/// Unused entries by id, least recently released first, weighted by their
	/// resident bytes. Unbudgeted: [`ImageCache::trim`] evicts so the GPU
	/// frames of what goes are released too.
	idle:     Lru<String, ()>,
	/// Skip the active-entry eviction walk once every decoder has finished.
	decoding: usize,
	/// Mounted thumbnails by key ([`thumb`]).
	thumbs:   HashMap<String, thumb::Host>,
}

impl Default for ImageCache {
	fn default() -> Self {
		Self {
			entries:  HashMap::default(),
			idle:     Lru::new(usize::MAX),
			decoding: 0,
			thumbs:   HashMap::default(),
		}
	}
}

impl ImageCache {
	/// Acquires a mounted reference. A miss only queues shared bytes; no
	/// raster decoding or upload happens on the native UI thread.
	fn acquire(&mut self, id: &str, node: &str, bytes: Arc<[u8]>) -> Acquired {
		if self.entries.get(id).is_some_and(|image| {
			image.users.is_empty() && matches!(image.data, CachedData::Missing(Missing::Absent))
		}) {
			self.entries.remove(id);
			self.idle.remove(id);
		}
		if let Some(image) = self.entries.get_mut(id) {
			if image.users.is_empty() {
				self.idle.remove(id);
			}
			if matches!(image.data, CachedData::Missing(Missing::Absent)) {
				// The source returned before the old poll installed its absent
				// card. Reuse that pending generation and all its subscribers.
				image.data = CachedData::Loading(Job::start(bytes));
				self.decoding += 1;
			}
			image.users.insert(node.to_owned());
			return match &image.data {
				CachedData::Ready(upload) => Acquired::Ready(upload.clone()),
				CachedData::Loading(_) => Acquired::Loading { epoch: image.epoch, start: false },
				CachedData::Missing(why) => Acquired::Missing(*why),
			};
		}
		let epoch = IMAGE_GENERATION.fetch_add(1, Ordering::Relaxed);
		self.decoding += 1;
		self.entries.insert(id.to_owned(), CachedImage {
			data: CachedData::Loading(Job::start(bytes)),
			users: HashSet::<_>::from_iter([node.to_owned()]),
			epoch,
		});
		Acquired::Loading { epoch, start: true }
	}

	/// Publishes a result once, only for this live generation. References
	/// disappeared in the meantime cannot create an orphan upload.
	fn complete<A: 'static>(&mut self, ui: &mut Ui<A>, id: &str, epoch: u64) -> Option<Completed> {
		let image = self
			.entries
			.get_mut(id)
			.filter(|image| image.epoch == epoch)?;
		if let CachedData::Loading(job) = &image.data {
			let decoded = job.take()?;
			self.decoding -= 1;
			image.data = match decoded {
				Some(Decoded { width, height, frames, plays }) => {
					let mut bytes = 0;
					let mut keys = Vec::with_capacity(frames.len());
					let mut delays = Vec::with_capacity(frames.len());
					for (pixels, delay) in frames {
						bytes += pixels.len();
						delays.push(delay);
						keys.push(ui.add_image(ImageData {
							width,
							height,
							format: ImageFormat::Rgba8Premul,
							bytes: pixels,
						}));
					}
					let frames = FrameSet { keys: keys.into(), delays: delays.into(), plays };
					CachedData::Ready(Upload { frames: Rc::new(frames), pixels: (width, height), bytes })
				},
				None => CachedData::Missing(Missing::Undecodable),
			};
		}
		let result = match &image.data {
			CachedData::Ready(upload) => Ok(upload.clone()),
			CachedData::Missing(why) => Err(*why),
			CachedData::Loading(_) => unreachable!("a pending decode returned above"),
		};
		Some((result, image.users.iter().cloned().collect()))
	}

	/// Whether any raster still awaits its completion callback.
	pub(crate) fn pending_images(&self) -> bool {
		self.decoding != 0
			|| self.entries.values().any(|image| {
				!image.users.is_empty() && matches!(image.data, CachedData::Missing(Missing::Absent))
			})
	}

	/// Whether this callback still has a live decode to drive.
	fn pending(&self, id: &str, epoch: u64) -> bool {
		self
			.entries
			.get(id)
			.is_some_and(|image| image.epoch == epoch && matches!(image.data, CachedData::Loading(_)))
	}

	/// Returns a mounted reference; keep recent unused uploads for remounts.
	fn release<A: 'static>(&mut self, ui: &mut Ui<A>, id: &str, node: &str) {
		let Some(image) = self.entries.get_mut(id) else {
			return;
		};
		if !image.users.remove(node) || !image.users.is_empty() {
			return;
		}
		if matches!(image.data, CachedData::Loading(_)) {
			// Dropping the job cancels it. Do not cache work nobody needs.
			self.decoding -= 1;
			self.entries.remove(id);
			return;
		}
		self.idle.insert(id.to_owned(), (), image.bytes());
		self.trim(ui, IDLE_IMAGE_BYTES);
	}

	/// Evicts only unused uploads, oldest first.
	fn trim<A: 'static>(&mut self, ui: &mut Ui<A>, bytes: usize) {
		while self.idle.weight() > bytes || self.idle.len() > IDLE_IMAGES {
			let Some((id, ())) = self.idle.pop_lru() else {
				break;
			};
			if let Some(image) = self.entries.remove(&id)
				&& let CachedData::Ready(upload) = image.data
			{
				upload.frames.remove(ui);
			}
		}
	}

	/// The blob store may evict data independently of the viewport. Do not
	/// retain its idle upload; mounted images keep their current pixels.
	pub(crate) fn prune<A: 'static>(&mut self, ui: &mut Ui<A>, surfaces: &Surfaces) {
		self.idle.retain(|id, ()| {
			if surfaces.blob(id).is_some() {
				return true;
			}
			if let Some(image) = self.entries.remove(id)
				&& let CachedData::Ready(upload) = image.data
			{
				upload.frames.remove(ui);
			}
			false
		});
		if self.decoding != 0 {
			for (id, image) in &mut self.entries {
				if matches!(image.data, CachedData::Loading(_)) && surfaces.blob(id).is_none() {
					// The existing poll installs an absent card, not pixels whose
					// source vanished before decoding completed.
					image.data = CachedData::Missing(Missing::Absent);
					self.decoding -= 1;
				}
			}
		}
	}

	/// Releases active and idle uploads when their whole view is removed.
	pub(crate) fn clear<A: 'static>(&mut self, ui: &mut Ui<A>) {
		for (_, image) in self.entries.drain() {
			if let CachedData::Ready(upload) = image.data {
				upload.frames.remove(ui);
			}
		}
		self.idle.clear();
		self.decoding = 0;
		self.thumbs.clear();
	}
}

/// Why an image shows its placeholder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Missing {
	/// The blob is not in the store.
	Absent,
	/// Validity is not known yet: the queued decoder has not finished.
	Loading,
	/// The bytes are no image this decodes (or too large).
	Undecodable,
}

/// Decodes `bytes` to premultiplied RGBA8 frames: every frame of an
/// animation within [`ANIMATION_BYTES`] and [`MAX_FRAMES`], else the first.
/// A frame that fails to decode ends the animation where it is.
fn decode(bytes: &[u8]) -> Option<Decoded> {
	let format = Format::sniff(bytes)?;
	let limits = Limits { side: MAX_SIDE, pixels: u64::from(MAX_SIDE) * u64::from(MAX_SIDE) };
	let mut source = stencil_image::decode_frames(format, bytes, limits).ok()?;
	let count = source.frame_count();
	let frame_bytes = u64::from(source.width()) * u64::from(source.height()) * 4;
	let animate = (2..=MAX_FRAMES).contains(&count)
		&& u64::from(count).saturating_mul(frame_bytes) <= ANIMATION_BYTES;
	let plays = source.plays();
	let (mut width, mut height) = (0, 0);
	let mut frames = Vec::new();
	for frame in source.by_ref() {
		let Ok(frame) = frame else { break };
		let bitmap = frame.bitmap.premultiply();
		(width, height) = (bitmap.width, bitmap.height);
		frames.push((bytemuck::allocation::cast_vec(bitmap.pixels), frame.delay_ms));
		if !animate {
			break;
		}
	}
	if frames.len() == 1 {
		frames[0].1 = 0;
	}
	(!frames.is_empty()).then_some(Decoded { width, height, frames, plays })
}

/// The natural CSS size of an image: `w`/`h` when given (one of them
/// completes through the decoded ratio), else the decoded size.
pub fn natural_size(props: (Option<f32>, Option<f32>), pixels: (u32, u32)) -> Size {
	#[expect(clippy::cast_precision_loss, reason = "sides are at most MAX_SIDE px")]
	let (pw, ph) = (pixels.0.max(1) as f32, pixels.1.max(1) as f32);
	match props {
		(Some(w), Some(h)) => Size::new(w, h),
		(Some(w), None) => Size::new(w, w * ph / pw),
		(None, Some(h)) => Size::new(h * pw / ph, h),
		(None, None) => Size::new(pw, ph),
	}
}

/// Draws an `image` node: its picture, then what a click on it does.
fn image<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	picture(cx, node, m);
	let click = Click::of(cx.st, node.id());
	show_click(cx.ui, m.el, m.state::<ImageState>(), click);
}

/// Draws an `image` node's picture: the frame, SVG or placeholder.
fn picture<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let p = Props(node.props());
	let positive = |key: &str| p.num(key).filter(|v| *v > 0.0).map(px);
	let size = (positive("w"), positive("h"));
	let max_h = p
		.obj("max")
		.and_then(|mx| mx.get("h"))
		.and_then(Extent::parse)
		.and_then(|e| match e {
			Extent::Lines(n) => Some(px(n) * cx.st.text_line()),
			Extent::Ch(n) => Some(px(n) * cx.env.cell.w),
			Extent::Fraction(_) => None,
		});
	let shown = Shown {
		builtin: p.str("builtin").unwrap_or_default().to_owned(),
		blob: p.str("blob").unwrap_or_default().to_owned(),
		alt: p.str("alt").unwrap_or_default().to_owned(),
		size,
		max_h,
	};
	let el = m.el;
	let s = m.state::<ImageState>();
	let blob_changed = s
		.shown
		.as_ref()
		.is_none_or(|old| (&old.builtin, &old.blob) != (&shown.builtin, &shown.blob));
	if !blob_changed && s.shown.as_ref() == Some(&shown) && (s.raster || s.vector) {
		return;
	}
	let ui = &mut *cx.ui;
	// Only an absent image retries on a change. Pending and invalid blobs
	// retain their shared reference instead of restarting the decoder.
	if blob_changed || (!s.raster && !s.vector) {
		if s.raster
			&& let Some(old) = &s.shown
		{
			cx.st.resources.images.release(ui, &old.blob, node.id());
		}
		s.frames = None;
		s.raster = false;
		s.loading = None;
		s.vector = false;
		clear_picture(ui, el, s);
		let blob = cx.env.surfaces.blob(&shown.blob);
		let svg = builtin(&shown.builtin).or_else(|| {
			blob
				.filter(|blob| blob.mime() == SVG_MIME)
				.map(stencil_term::Blob::bytes)
		});
		let missing = match (svg, blob) {
			(Some(svg), _) => match mount_svg(ui, el, s.over, svg, &format!("sf{}", node.id())) {
				None => Some(Missing::Undecodable),
				Some(pixels) => {
					s.vector = true;
					s.pixels = pixels;
					None
				},
			},
			(None, None) => Some(Missing::Absent),
			(None, Some(blob)) => {
				s.raster = true;
				match cx
					.st
					.resources
					.images
					.acquire(&shown.blob, node.id(), blob.shared())
				{
					Acquired::Ready(upload) => {
						s.frames = Some(upload.frames);
						s.pixels = upload.pixels;
						None
					},
					Acquired::Loading { epoch, start } => {
						s.loading = Some(epoch);
						if start {
							poll_image(ui, Rc::downgrade(cx.rc), shown.blob.clone(), epoch);
						}
						Some(Missing::Loading)
					},
					Acquired::Missing(why) => Some(why),
				}
			},
		};
		match (&s.frames, missing) {
			(Some(frames), _) => frame(ui, el, s.over, Rc::clone(frames), s.pixels),
			(None, None) => {},
			(None, Some(why)) => placeholder(ui, el, s.over, &shown.alt, why),
		}
		ui.toggle_class(el, "missing", s.frames.is_none() && !s.vector);
	} else if s.frames.is_none() && !s.vector {
		clear_picture(ui, el, s);
		let why = if s.loading.is_some() {
			Missing::Loading
		} else {
			Missing::Undecodable
		};
		placeholder(ui, el, s.over, &shown.alt, why);
	}
	size_image(ui, el, s, &shown);
	s.shown = Some(shown);
}

/// Draws again the mounted images whose blob was absent and is in the store
/// now; [`crate::View::sync`] calls it when blobs came since it last did.
/// Returns whether any did.
pub(crate) fn arrived<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let surfaces = cx.env.surfaces;
	let waiting: Vec<String> = cx
		.st
		.nodes
		.iter()
		.filter(|(_, m)| m.kind == Kind::Image)
		.filter_map(|(id, m)| {
			let s = m.state.as_ref()?.downcast_ref::<ImageState>()?;
			let blob = &s.shown.as_ref()?.blob;
			(!s.raster && !s.vector && surfaces.blob(blob).is_some()).then(|| id.clone())
		})
		.collect();
	for id in &waiting {
		let Some(node) = cx.doc().get(id) else {
			continue;
		};
		let Some(mut m) = cx.st.nodes.remove(id) else {
			continue;
		};
		image(cx, node, &mut m);
		cx.st.nodes.insert(id.clone(), m);
	}
	if thumb::arrived(cx) {
		return true;
	}
	!waiting.is_empty()
}

/// Applies the latest sizing/name props, whether rendered or completed.
fn size_image<A: 'static>(ui: &mut Ui<A>, el: NodeId, s: &ImageState, shown: &Shown) {
	let size = natural_size(shown.size, s.pixels);
	ui.toggle_class(el, "portrait", (s.vector || s.frames.is_some()) && size.h > size.w);
	if s.vector
		&& let Some(&svg) = ui.children(el).first()
	{
		ui.set_intrinsic(svg, Some(size));
		let mut style = InlineStyle::new().with(P::MaxWidth, Length::Percent(100.0));
		if let Some(mh) = shown.max_h {
			style = style.with(P::MaxHeight, mh);
		}
		ui.set_style(svg, style);
		let name = if shown.alt.is_empty() {
			"Image"
		} else {
			shown.alt.as_str()
		};
		ui.set_attr(svg, "aria-label", name.to_owned());
	} else if s.frames.is_some()
		&& let Some(&frame) = ui.children(el).first()
	{
		ui.set_intrinsic(frame, Some(size));
		ui.set_style(
			frame,
			shown
				.max_h
				.map_or_else(InlineStyle::new, |mh| InlineStyle::new().with(P::MaxHeight, mh)),
		);
		let name = if shown.alt.is_empty() {
			"Image"
		} else {
			shown.alt.as_str()
		};
		ui.set_attr(frame, "alt", name.to_owned());
	}
}

/// Polls once per frame only while this blob's generation is pending.
/// A weak view and per-blob generation keep unmount/replacement callbacks
/// from reviving DOM or uploads.
fn poll_image<A: HasUi>(ui: &mut Ui<A>, rc: Weak<RefCell<State>>, id: String, epoch: u64) {
	let delay = if cfg!(wasm) { 0.0 } else { 16.0 };
	ui.after(delay, move |app: &mut A| {
		let Some(strong) = rc.upgrade() else { return };
		let ui = app.ui();
		let again = match strong.try_borrow_mut() {
			Err(_) => true,
			Ok(mut st) => match st.resources.images.complete(ui, &id, epoch) {
				None => st.resources.images.pending(&id, epoch),
				Some((result, nodes)) => {
					land_images(ui, &mut st, &id, epoch, result, nodes);
					false
				},
			},
		};
		if again {
			poll_image(ui, rc, id, epoch);
		}
	});
}

/// Patches only mounted subscribers; no document/subtree replay is needed.
fn land_images<A: 'static>(
	ui: &mut Ui<A>,
	st: &mut State,
	id: &str,
	epoch: u64,
	result: Result<Upload, Missing>,
	nodes: Vec<String>,
) {
	let mut landed = false;
	for node in nodes {
		if thumb::land(ui, st, id, epoch, &result, &node) {
			landed = true;
			continue;
		}
		let click = Click::of(st, &node);
		let Some(m) = st.nodes.get_mut(&node) else {
			st.resources.images.release(ui, id, &node);
			continue;
		};
		let el = m.el;
		let Some(s) = m
			.state
			.as_mut()
			.and_then(|state| state.downcast_mut::<ImageState>())
		else {
			st.resources.images.release(ui, id, &node);
			continue;
		};
		if s.loading != Some(epoch) || s.shown.as_ref().is_none_or(|shown| shown.blob != id) {
			st.resources.images.release(ui, id, &node);
			continue;
		}
		s.loading = None;
		clear_picture(ui, el, s);
		match &result {
			Ok(upload) => {
				s.frames = Some(Rc::clone(&upload.frames));
				s.pixels = upload.pixels;
				frame(ui, el, s.over, Rc::clone(&upload.frames), upload.pixels);
			},
			&Err(why) => {
				if why == Missing::Absent {
					s.raster = false;
					st.resources.images.release(ui, id, &node);
				}
				let alt = &s.shown.as_ref().expect("a pending image is shown").alt;
				placeholder(ui, el, s.over, alt, why);
			},
		}
		ui.toggle_class(el, "missing", s.frames.is_none());
		show_click(ui, el, s, click);
		size_image(ui, el, s, s.shown.as_ref().expect("a pending image is shown"));
		// Fits above an image may depend on its now-known natural height.
		for ancestor in ui.ancestors(el) {
			if let Some(id) = ui
				.node(ancestor)
				.attr("data-id".into())
				.and_then(|v| v.text())
			{
				st.refit.push(id.into_owned());
			}
		}
		st.dirty = true;
		landed = true;
	}
	if landed {
		// The host's sync/fit precedes app callbacks. Give its queued
		// ancestor fits a frame even when this was the final decode.
		let now = ui.now;
		ui.wake_at(now);
	}
}

/// A wire number as CSS px.
#[expect(clippy::cast_possible_truncation, reason = "CSS px sizes fit f32")]
const fn px(v: f64) -> f32 {
	v as f32
}

/// Removes the drawn picture (frame, SVG or placeholder) from `el`, keeping
/// the children's overlay and the pen.
fn clear_picture<A: 'static>(ui: &mut Ui<A>, el: NodeId, s: &ImageState) {
	for child in ui.children(el).to_vec() {
		if ![s.over, s.edit].contains(&Some(child)) && ui.node(child).pseudo.is_none() {
			ui.remove(child);
		}
	}
}

/// Mounts the painted frame of upload `frames` into `el`, before `over`.
/// The frame's `object-fit` places the pixels (natural size: the decoded
/// px), clipped to its content box; `image-rendering` samples them. An
/// animation starts at its first paint, shows the frame the document clock
/// is on and asks for a repaint when the next one is due while in view;
/// seeking the timeline (`motion-at`) moves its start.
fn frame<A: 'static>(
	ui: &mut Ui<A>,
	el: NodeId,
	over: Option<NodeId>,
	frames: Rc<FrameSet>,
	pixels: (u32, u32),
) {
	let frame = painted(ui, frames, pixels, RADIUS);
	ui.add_class(frame, "sf-img-frame");
	ui.insert_before(el, frame, over);
}

/// An upload's painted `img` (see [`frame`]): the frame the document clock
/// is on.
struct Picture {
	/// The upload's frames.
	frames:  Rc<FrameSet>,
	/// The decoded size, px.
	natural: Size,
	/// Corner radius, CSS px.
	radius:  f32,
	/// When the animation started on the document clock (NaN before its
	/// first paint), shared with the node's seek hook.
	start:   Rc<Cell<f64>>,
}

impl Painted for Picture {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let Self { frames, natural, radius, start } = self;
		let (index, next) = if frames.animated() {
			if start.get().is_nan() {
				start.set(cx.now);
			}
			let (index, next) = anim::frame_at(&frames.delays, frames.plays, cx.now - start.get());
			(index, next.map(|at| start.get() + at))
		} else {
			(0, None)
		};
		if let Some(at) = next
			&& cx.in_view(cx.content)
		{
			cx.request_frame_at(at);
		}
		let Some(image) = cx.image(frames.keys[index]) else {
			return;
		};
		let rect = cx.object_rect(*natural);
		let shown = rect.intersect(&cx.content);
		if shown.is_empty() {
			return;
		}
		let radii = gfx::Radii::all(*radius * cx.style.zoom());
		let sampling = cx.image_sampling();
		if shown == rect {
			cx.scene.image(rect, radii, image, 1.0, sampling);
		} else {
			cx.scene.push_clip(shown, radii);
			cx.scene.image(rect, gfx::Radii::ZERO, image, 1.0, sampling);
			cx.scene.pop_clip();
		}
	}
}

/// A detached `img` painting upload `frames` (decoded size `pixels`) with
/// corners of `radius` px (see [`frame`]).
#[expect(clippy::cast_precision_loss, reason = "decoded sides are at most MAX_SIDE px")]
fn painted<A: 'static>(
	ui: &mut Ui<A>,
	frames: Rc<FrameSet>,
	pixels: (u32, u32),
	radius: f32,
) -> NodeId {
	let natural = Size::new(pixels.0 as f32, pixels.1 as f32);
	// An `img` is replaced content: its intrinsic size (the decoded px,
	// unless the caller sets another) keeps the ratio as one side follows
	// the other.
	let frame = ui.create(Tag::Img);
	ui.set_intrinsic(frame, Some(natural));
	// When the animation started on the document clock (NaN before its
	// first paint).
	let start = Rc::new(Cell::new(f64::NAN));
	if frames.animated() {
		let start = Rc::clone(&start);
		ui.set_painter_timeline(frame, Some(Rc::new(move |now, elapsed| start.set(now - elapsed))));
	}
	ui.set_painted(frame, Picture { frames, natural, radius, start });
	frame
}

/// The MIME type of blobs mounted as inline SVG.
const SVG_MIME: &str = "image/svg+xml";

/// The largest SVG blob mounted inline; bigger ones show the placeholder.
const SVG_MAX_BYTES: usize = 256 * 1024;

/// The SVG element tags an inline image mounts: the ones stencil-ui's SVG
/// module draws. Every other element (`script`, `foreignObject`, `image`,
/// `use`, `title`, …) has nothing to draw it and is dropped with its subtree.
const SVG_TAGS: [Tag; 10] = [
	Tag::G,
	Tag::Defs,
	Tag::LinearGradient,
	Tag::Stop,
	Tag::Path,
	Tag::Circle,
	Tag::Line,
	Tag::Rect,
	Tag::Mask,
	Tag::Text,
];

/// An SVG element to mount: its tag, attributes and children.
#[derive(Debug, PartialEq)]
struct SvgEl {
	/// The element (`Tag::Svg` at the root).
	tag:      Tag,
	/// Attributes as written, ids and local references prefixed.
	attrs:    Vec<(String, String)>,
	/// Child elements, or the text of a `text` element.
	children: Vec<SvgChild>,
}

/// A child of an SVG element to mount.
#[derive(Debug, PartialEq)]
enum SvgChild {
	/// An element.
	El(SvgEl),
	/// Text content (inside `text` only).
	Text(String),
}

/// An SVG document to mount and its `viewBox` size (else `width`/`height`).
#[derive(Debug, PartialEq)]
struct Svg {
	/// The root `svg` element.
	root: SvgEl,
	/// The natural size in px.
	size: Size,
}

/// Parses SVG `bytes` into the elements Tern draws ([`SVG_TAGS`]).
/// Attributes pass through as written: nothing in an SVG runs or loads, and
/// the cascade reads only presentation attributes (inline `style` and event
/// handlers do nothing). Two are rewritten: every `id` and local `url(#id)`
/// gets `prefix`, so two mounted copies never share ids, and the root drops
/// `width`/`height`, so CSS sizes it. `tabindex` is dropped: it would let the
/// drawing take keyboard focus from the pane. `None` for a non-`svg`
/// document, one without a size, or one over [`SVG_MAX_BYTES`].
fn parse_svg(bytes: &[u8], prefix: &str) -> Option<Svg> {
	if bytes.len() > SVG_MAX_BYTES {
		return None;
	}
	let doc = usvg::roxmltree::Document::parse(std::str::from_utf8(bytes).ok()?).ok()?;
	let root = doc.root_element();
	if root.tag_name().name() != "svg" {
		return None;
	}
	let num = |name: &str| {
		root
			.attribute(name)
			.and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
	};
	let view: Vec<f32> = root
		.attribute("viewBox")
		.map_or_default(|v| v.split([' ', ',']).filter_map(|n| n.parse().ok()).collect());
	let size = match view[..] {
		[_, _, w, h] => Size::new(w, h),
		_ => Size::new(num("width")?, num("height")?),
	};
	let mut el = svg_el(Tag::Svg, root, prefix);
	el.attrs
		.retain(|(name, _)| !matches!(name.as_str(), "width" | "height"));
	Some(Svg { root: el, size })
}

/// Parses one element and its subtree (see [`parse_svg`]).
fn svg_el(tag: Tag, node: usvg::roxmltree::Node<'_, '_>, prefix: &str) -> SvgEl {
	let attrs = node
		.attributes()
		.filter(|a| a.namespace().is_none() && a.name() != "tabindex")
		.map(|a| {
			let value = if a.name() == "id" {
				format!("{prefix}-{}", a.value())
			} else {
				prefix_refs(a.value(), prefix)
			};
			(a.name().to_owned(), value)
		})
		.collect();
	let children = node
		.children()
		.filter_map(|child| {
			if child.is_text() {
				return (tag == Tag::Text)
					.then(|| SvgChild::Text(child.text().unwrap_or_default().to_owned()));
			}
			let tag = SVG_TAGS
				.into_iter()
				.find(|t| t.name() == child.tag_name().name())?;
			Some(SvgChild::El(svg_el(tag, child, prefix)))
		})
		.collect();
	SvgEl { tag, attrs, children }
}

/// `value` with every local `url(#id)` (quoted or not) pointing at the
/// `prefix`ed id; other references stay as written.
fn prefix_refs(value: &str, prefix: &str) -> String {
	let mut out = String::with_capacity(value.len());
	let mut rest = value;
	while let Some(at) = rest.find("url(") {
		let (head, tail) = rest.split_at(at + "url(".len());
		out.push_str(head);
		let inner = tail.trim_start_matches([' ', '"', '\'']);
		out.push_str(&tail[..tail.len() - inner.len()]);
		rest = match inner.strip_prefix('#') {
			Some(id) => {
				out.push('#');
				out.push_str(prefix);
				out.push('-');
				id
			},
			None => inner,
		};
	}
	out.push_str(rest);
	out
}

/// Mounts SVG `bytes` into `el` (before `over`) as `svg.sf-img-svg[role=img]`
/// DOM, so the cascade styles and animates it (gradients, strokes, keyframes);
/// ids are prefixed with `prefix`. Returns the natural size, or `None` when the
/// bytes do not parse as a sized SVG ([`parse_svg`]).
fn mount_svg<A: 'static>(
	ui: &mut Ui<A>,
	el: NodeId,
	over: Option<NodeId>,
	bytes: &[u8],
	prefix: &str,
) -> Option<(u32, u32)> {
	let svg = parse_svg(bytes, prefix)?;
	let root = build_svg(ui, &svg.root);
	ui.add_class(root, "sf-img-svg");
	ui.set_attr(root, "role", "img");
	ui.insert_before(el, root, over);
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "SVG sizes are small positive px"
	)]
	Some((svg.size.w.max(1.0).round() as u32, svg.size.h.max(1.0).round() as u32))
}

/// Creates the DOM of a parsed element.
fn build_svg<A: 'static>(ui: &mut Ui<A>, svg: &SvgEl) -> NodeId {
	let el = ui.create(svg.tag);
	for (name, value) in &svg.attrs {
		if name == "class" {
			for class in value.split_ascii_whitespace() {
				ui.add_class(el, class);
			}
		} else {
			ui.set_attr(el, name, value.clone());
		}
	}
	for child in &svg.children {
		match child {
			SvgChild::El(child) => {
				let child = build_svg(ui, child);
				ui.append(el, child);
			},
			SvgChild::Text(text) => {
				ui.append_text(el, text);
			},
		}
	}
	el
}

/// Mounts the placeholder card into `el`, before `over`.
fn placeholder<A: 'static>(
	ui: &mut Ui<A>,
	el: NodeId,
	over: Option<NodeId>,
	alt: &str,
	why: Missing,
) {
	let card = ui.create(Tag::Div);
	ui.add_class(card, "sf-img-card");
	ui.set_attr(card, "role", "img");
	ui.set_attr(
		card,
		"aria-busy",
		if why == Missing::Loading {
			"true"
		} else {
			"false"
		},
	);
	ui.set_attr(card, "title", match why {
		Missing::Absent => tr!("media.the_image_data_has_not_arrived"),
		Missing::Loading => tr!("media.the_image_is_loading"),
		Missing::Undecodable => tr!("media.not_an_image_format_tern_can"),
	});
	let icon = ui.create(Tag::Span);
	ui.add_class(icon, "sf-img-ic");
	chips::append_icon(ui, icon, Icon::Image);
	ui.append(card, icon);
	let text = ui.create(Tag::Span);
	ui.add_class(text, "sf-img-alt");
	let status = if why == Missing::Loading {
		tr!("media.image_loading")
	} else {
		tr!("media.image_unavailable")
	};
	let label = if alt.is_empty() {
		if why == Missing::Loading {
			tr!("media.image_loading_2")
		} else {
			tr!("media.image_unavailable_2")
		}
	} else {
		std::borrow::Cow::Borrowed(alt)
	};
	ui.append_text(text, &label);
	ui.append(card, text);
	ui.insert_before(el, card, over);
	ui.set_attr(card, "aria-label", tr!("media.image_label", label = label, status = status));
}

/// Returns the image's upload reference to the view's idle cache.
pub fn unmount<A: 'static>(ui: &mut Ui<A>, st: &mut State, m: &Mounted) {
	if let Some(s) = m.get::<ImageState>()
		&& s.raster
		&& let Some(shown) = &s.shown
	{
		let id = ui
			.node(m.el)
			.attr("data-id".into())
			.and_then(|v| v.text())
			.map(|id| id.into_owned());
		if let Some(id) = id {
			st.resources.images.release(ui, &shown.blob, &id);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A 1×1 two-frame GIF: red for 100 ms, then blue for 200 ms, looping
	/// forever when `forever` (a NETSCAPE block), else playing once.
	fn gif(forever: bool) -> Vec<u8> {
		let mut gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xff\x00\x00\x00\x00\xff".to_vec();
		if forever {
			gif.extend_from_slice(b"\x21\xff\x0bNETSCAPE2.0\x03\x01\x00\x00\x00");
		}
		for (delay_cs, lzw) in [(10u8, 0x44u8), (20, 0x4c)] {
			gif.extend_from_slice(&[0x21, 0xf9, 4, 0, delay_cs, 0, 0, 0]);
			gif.extend_from_slice(&[0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0]);
			gif.extend_from_slice(&[2, 2, lzw, 1, 0]);
		}
		gif.push(0x3b);
		gif
	}

	#[test]
	fn animated_gifs_decode_every_frame_with_delays_and_plays() {
		let decoded = decode(&gif(true)).expect("GIF");
		assert_eq!((decoded.width, decoded.height, decoded.plays), (1, 1, 0));
		assert_eq!(decoded.frames, [(vec![255, 0, 0, 255], 100), (vec![0, 0, 255, 255], 200)]);
		assert_eq!(decode(&gif(false)).expect("GIF").plays, 1);
		// A still decodes to one frame with no delay.
		let still = decode(&png(2, 1)).expect("PNG");
		assert_eq!((still.width, still.frames.len(), still.frames[0].1), (2, 1, 0));
	}

	/// Real straight-alpha pixels shared by the cache/job regressions.
	fn png(width: u32, height: u32) -> Arc<[u8]> {
		let mut bytes = Vec::new();
		stencil_image::encode_png(
			width,
			height,
			&vec![stencil_ui::color::Rgba8::new(120, 80, 40, 128); (width * height) as usize],
			&mut bytes,
		)
		.expect("PNG");
		bytes.into()
	}

	/// Acquiring a miss never installs an upload, even if its worker finishes.
	fn queued(cache: &mut ImageCache, id: &str, node: &str, bytes: Arc<[u8]>) -> u64 {
		let Acquired::Loading { epoch, start: true } = cache.acquire(id, node, bytes) else {
			panic!("a cache miss queues one job")
		};
		epoch
	}

	/// Waits only in the regression: production callbacks never block.
	fn complete(cache: &mut ImageCache, ui: &mut Ui<()>, id: &str, epoch: u64) -> Completed {
		let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
		loop {
			if let Some(completed) = cache.complete(ui, id, epoch) {
				return completed;
			}
			assert!(std::time::Instant::now() < deadline, "decode timed out");
			std::thread::sleep(std::time::Duration::from_millis(1));
		}
	}

	#[test]
	fn raster_cache_queues_once_shares_pixels_and_evicts_only_idle_uploads() {
		let png = png(1, 1);
		let mut ui = Ui::<()>::new();
		let mut cache = ImageCache::default();
		let epoch = queued(&mut cache, "first", "a", Arc::clone(&png));
		assert!(ui.images.is_empty(), "a miss does not decode/upload synchronously");
		assert!(matches!(
			cache.acquire("first", "b", Arc::clone(&png)),
			Acquired::Loading { epoch: shared, start: false } if shared == epoch
		));
		let (first, users) = complete(&mut cache, &mut ui, "first", epoch);
		let first = first.expect("first upload");
		assert_eq!(users.len(), 2);
		assert_eq!(first.pixels, (1, 1));
		assert_eq!(
			ui.images[&first.frames.keys[0]]
				.pending
				.as_ref()
				.expect("pixels")
				.bytes,
			[60, 40, 20, 128],
			"workers preserve premultiplied RGBA8"
		);
		cache.release(&mut ui, "first", "a");
		cache.trim(&mut ui, 0);
		assert!(matches!(
			cache.acquire("first", "c", Arc::clone(&png)),
			Acquired::Ready(upload) if Rc::ptr_eq(&upload.frames, &first.frames)
		));
		cache.release(&mut ui, "first", "b");
		cache.release(&mut ui, "first", "c");
		assert!(matches!(
			cache.acquire("first", "d", Arc::clone(&png)),
			Acquired::Ready(upload) if Rc::ptr_eq(&upload.frames, &first.frames)
		));
		cache.release(&mut ui, "first", "d");
		cache.trim(&mut ui, 0);
		assert_eq!(ui.images[&first.frames.keys[0]].size, [0, 0]);
		let epoch = queued(&mut cache, "first", "e", png);
		let next = complete(&mut cache, &mut ui, "first", epoch)
			.0
			.expect("new upload");
		assert_ne!(next.frames.keys[0], first.frames.keys[0]);
		cache.release(&mut ui, "first", "e");
		cache.prune(&mut ui, &Surfaces::default());
		assert_eq!(ui.images[&next.frames.keys[0]].size, [0, 0]);
		cache.clear(&mut ui);
		assert!(cache.entries.is_empty());
	}

	#[test]
	fn raster_failures_resolve_once_without_uploading_and_obey_limits() {
		let mut ui = Ui::<()>::new();
		let mut cache = ImageCache::default();
		for (id, bytes) in [
			("invalid", Arc::<[u8]>::from(&b"\x89PNG\r\n\x1a\ninvalid"[..])),
			("oversized", png(MAX_SIDE + 1, 1)),
		] {
			let epoch = queued(&mut cache, id, "node", Arc::clone(&bytes));
			assert!(matches!(complete(&mut cache, &mut ui, id, epoch).0, Err(Missing::Undecodable)));
			assert!(matches!(
				cache.acquire(id, "node", bytes),
				Acquired::Missing(Missing::Undecodable)
			));
			cache.release(&mut ui, id, "node");
		}
		assert!(ui.images.is_empty(), "errors never allocate uploads");
	}

	#[test]
	fn raster_unmount_replacement_and_clear_discard_stale_completions() {
		let mut ui = Ui::<()>::new();
		let mut cache = ImageCache::default();
		let bytes = png(2, 1);
		let old = queued(&mut cache, "same", "node", Arc::clone(&bytes));
		cache.release(&mut ui, "same", "node");
		assert!(cache.complete(&mut ui, "same", old).is_none());
		assert!(!cache.pending("same", old));
		let new = queued(&mut cache, "same", "node", bytes);
		assert_ne!(old, new);
		assert!(cache.complete(&mut ui, "same", old).is_none());
		let upload = complete(&mut cache, &mut ui, "same", new)
			.0
			.expect("replacement");
		assert_eq!(
			ui.images
				.values()
				.filter(|entry| entry.size != [0, 0])
				.count(),
			1
		);
		cache.clear(&mut ui);
		assert_eq!(ui.images[&upload.frames.keys[0]].size, [0, 0]);
		assert!(cache.complete(&mut ui, "same", new).is_none());
		let pending = queued(&mut cache, "pending", "node", png(1, 1));
		cache.clear(&mut ui);
		assert!(cache.complete(&mut ui, "pending", pending).is_none());
		assert!(cache.entries.is_empty());
	}

	#[test]
	fn raster_source_eviction_cancels_pending_pixels_and_can_retry_on_arrival() {
		let mut ui = Ui::<()>::new();
		let mut cache = ImageCache::default();
		let bytes = png(2, 1);
		let epoch = queued(&mut cache, "source", "node", Arc::clone(&bytes));
		cache.prune(&mut ui, &Surfaces::default());
		assert!(matches!(cache.complete(&mut ui, "source", epoch), Some((Err(Missing::Absent), _))));
		assert!(ui.images.is_empty());
		cache.release(&mut ui, "source", "node");
		let replacement = queued(&mut cache, "source", "node", bytes);
		assert_ne!(replacement, epoch);
		assert!(
			complete(&mut cache, &mut ui, "source", replacement)
				.0
				.is_ok()
		);

		// Arrival before the absent callback runs preserves the old pending
		// subscribers and its already-scheduled generation.
		let bytes = png(1, 2);
		let epoch = queued(&mut cache, "race", "old", Arc::clone(&bytes));
		cache.prune(&mut ui, &Surfaces::default());
		assert!(matches!(
			cache.acquire("race", "new", bytes),
			Acquired::Loading { epoch: same, start: false } if same == epoch
		));
		let (upload, users) = complete(&mut cache, &mut ui, "race", epoch);
		assert!(upload.is_ok());
		assert_eq!(users.len(), 2);
		assert_eq!(cache.decoding, 0);
	}

	#[test]
	fn raster_idle_cache_bounds_small_image_bookkeeping_too() {
		let mut ui = Ui::<()>::new();
		let mut cache = ImageCache::default();
		for i in 0..=IDLE_IMAGES {
			let id = format!("image{i}");
			let epoch = queued(&mut cache, &id, "node", png(u32::try_from(i + 1).expect("small"), 1));
			assert!(complete(&mut cache, &mut ui, &id, epoch).0.is_ok());
			cache.release(&mut ui, &id, "node");
		}
		assert_eq!(cache.entries.len(), IDLE_IMAGES);
		assert_eq!(cache.idle.len(), IDLE_IMAGES);
		assert!(cache.idle.weight() <= IDLE_IMAGE_BYTES);
		assert_eq!(
			ui.images
				.values()
				.filter(|entry| entry.size != [0, 0])
				.count(),
			IDLE_IMAGES
		);
		cache.clear(&mut ui);
		assert!(ui.images.values().all(|entry| entry.size == [0, 0]));
	}

	#[test]
	fn math_sources_pick_delimiters_by_display() {
		assert_eq!(math_source("a^2\n\n+ b", true), "$$\na^2\n+ b\n$$\n");
		assert_eq!(math_source(" x\ny ", false), "\\(x y\\)");
	}

	#[test]
	fn svg_parser_keeps_attributes_drops_undrawn_elements_and_prefixes_ids() {
		let attr = |name: &str, value: &str| (name.to_owned(), value.to_owned());
		let src = br#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="32" viewBox="0 0 64 32" font-family="Geist, sans-serif" letter-spacing="1"><script>x()</script><linearGradient id="g"><stop offset="0"/></linearGradient><path d="M0 0h1" fill="url(#g)" mask="url( '#m')" stroke="url(other.svg#g)" tabindex="0"/><foreignObject/></svg>"#;
		let svg = parse_svg(src, "n1").expect("parses");
		assert_eq!(svg.size, Size::new(64.0, 32.0));
		// No fixed list to fall off: an attribute the drawing relies on (its
		// font) reaches the cascade; only the root's size goes to CSS.
		assert_eq!(svg.root.attrs, [
			attr("viewBox", "0 0 64 32"),
			attr("font-family", "Geist, sans-serif"),
			attr("letter-spacing", "1"),
		]);
		let [SvgChild::El(grad), SvgChild::El(path)] = &svg.root.children[..] else {
			panic!("{:?}", svg.root.children)
		};
		assert_eq!((grad.tag, &grad.attrs[..]), (Tag::LinearGradient, &[attr("id", "n1-g")][..]));
		assert_eq!(path.attrs, [
			attr("d", "M0 0h1"),
			attr("fill", "url(#n1-g)"),
			attr("mask", "url( '#n1-m')"),
			attr("stroke", "url(other.svg#g)"),
		]);
		assert!(parse_svg(b"<html/>", "n1").is_none());
		assert!(parse_svg(&vec![b' '; SVG_MAX_BYTES + 1], "n1").is_none());
	}

	#[test]
	fn builtin_images_keep_their_animation_hooks() {
		for (name, svg) in BUILTIN_IMAGES {
			let svg = parse_svg(svg, "b").unwrap_or_else(|| panic!("{name} parses"));
			assert!(svg.size.w > 0.0 && svg.size.h > 0.0, "{name}");
		}
		let omp = parse_svg(BUILTIN_IMAGES[0].1, "b").expect("omp");
		let mut classes = Vec::new();
		let mut stack = vec![&omp.root];
		while let Some(el) = stack.pop() {
			classes.extend(
				el.attrs
					.iter()
					.filter(|(n, _)| *n == "class")
					.map(|(_, v)| v.as_str()),
			);
			stack.extend(el.children.iter().filter_map(|c| match c {
				SvgChild::El(el) => Some(el),
				SvgChild::Text(_) => None,
			}));
		}
		for hook in ["trace", "mark", "s0", "s1", "s2"] {
			assert!(classes.contains(&hook), "{hook} in {classes:?}");
		}
	}

	#[test]
	fn natural_size_completes_the_ratio_from_pixels() {
		assert_eq!(natural_size((Some(200.0), Some(50.0)), (10, 10)), Size::new(200.0, 50.0));
		assert_eq!(natural_size((Some(200.0), None), (400, 100)), Size::new(200.0, 50.0));
		assert_eq!(natural_size((None, Some(50.0)), (400, 100)), Size::new(200.0, 50.0));
		assert_eq!(natural_size((None, None), (400, 100)), Size::new(400.0, 100.0));
	}
}
