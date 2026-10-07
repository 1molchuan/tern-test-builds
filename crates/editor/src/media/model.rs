//! [`ModelView`]: the 3D model block's viewer (OBJ, PLY, VRML97 and X3D
//! Classic, plain or gzip-compressed).
//!
//! DOM: `.ed-mdl` holds the stage `.ed-mdl-stage` (a
//! [`ModelStage`] capturing the wheel: `role=img`, focusable), the loading
//! placeholder `.ed-mdl-ph` (after 50 ms), the error line `.ed-mdl-err` and
//! the `ⓘ` popover `.ed-info.ed-mdl-info` when open. Its toolbar controls
//! (`.ed-mdl-tools`: Reset view and `ⓘ`) sit in the file view's tools slot.
//!
//! Loading: the file inflates (gzip) and parses on a worker
//! ([`stencil_mesh::inflate`], then [`stencil_mesh::parse`] in the format its
//! first bytes prove, else its extension says, else OBJ; then [`build`]) and
//! shows at once in the stage's base color, with any images it embeds. Then
//! what it names loads through the host's assets ([`EditorHost::asset`],
//! paths relative to the file's folder, `\` read as `/`):
//!
//! - each MTL library, applied in the order the file names them whatever order
//!   they arrive in ([`Mesh::apply_library`]: the first definition of a
//!   material wins; a library that cannot be read is passed over);
//! - each VRML `Inline` scene, parsed on a worker and merged under its
//!   transform ([`Mesh::merge`]), then its own inlines: at most [`MAX_INLINES`]
//!   files, [`MAX_DEPTH`] deep, never a file inside itself;
//! - each diffuse map a material names (relative to the library that defined
//!   it), its candidate files tried in order until one loads and decodes
//!   (premultiplied, on a worker); `http:` and other URLs are not fetched.
//!
//! Every arrival rebuilds the model on a worker and the stage shows it;
//! files that cannot be read are facts in the popover, never errors — those
//! parts keep fallback colors. A reload keeps the camera: the stage reframes
//! only when the bounds change.
//!
//! Keys, while the model has focus: the stage's (drag or arrows orbit,
//! ⇧ pans, `+`/`−` zoom, `0`/Home or a double-click flies home), `i` for the
//! popover and Esc to close it.

use std::{fmt::Write as _, path::Path, sync::Arc};

use rustc_hash::FxHashSet;
use stencil_color::Rgba;
use stencil_kit::model::{ModelStage, Texture, Wheel, build};
use stencil_mesh::{Format, Input, Map, MapSource, Mesh};
use stencil_ui::{
	Event, InlineStyle, Key, NodeId, Ui,
	css::Property as P,
	gfx::{self, ImageData, ImageFormat},
	ui,
};

use crate::{
	EditorHost, EditorMut, Waker, human_size,
	work::{self, Budget, Handle, Task},
};

/// How long a load may run before its placeholder shows (ms).
const PLACEHOLDER_MS: f64 = 50.0;
/// Widest texture kept (px): larger diffuse maps are halved down to it.
const TEXTURE_MAX_PX: u32 = 4096;
/// Most inlined scene files (VRML `Inline`) one model loads.
const MAX_INLINES: usize = 64;
/// Deepest `Inline` nesting followed (the file's own inlines: 1).
const MAX_DEPTH: usize = 8;
/// The error line of a scene that shows nothing because its inlines did
/// not load.
const HOLLOW: &str = "Nothing to show: the files this scene inlines did not load";

/// What the status facts show for a model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelFacts {
	/// `OBJ`, `PLY` or `VRML`: the format it parsed as, told by its content
	/// before its name (empty before it parsed).
	pub format:    &'static str,
	/// Vertices in the file.
	pub vertices:  usize,
	/// Faces in the file.
	pub faces:     usize,
	/// Triangles drawn (faces triangulated).
	pub triangles: usize,
	/// Line segments drawn.
	pub lines:     usize,
	/// Points drawn (a point cloud's vertices).
	pub points:    usize,
	/// The file's size.
	pub bytes:     u64,
}

impl ModelFacts {
	/// `12,345 vertices`.
	pub fn vertex_count(&self) -> String {
		count(self.vertices, "vertex", "vertices")
	}

	/// What it draws: `24,576 triangles`, `3,000 points`, or several joined
	/// by ` · `; empty when it draws nothing.
	pub fn primitives(&self) -> String {
		let mut out = String::new();
		for (n, one, many) in [
			(self.triangles, "triangle", "triangles"),
			(self.lines, "line", "lines"),
			(self.points, "point", "points"),
		] {
			if n > 0 {
				if !out.is_empty() {
					out.push_str(" · ");
				}
				out.push_str(&count(n, one, many));
			}
		}
		out
	}
}

/// `n` with its digits grouped and the noun agreeing: `1 vertex`,
/// `12,345 vertices`.
fn count(n: usize, one: &str, many: &str) -> String {
	format!("{} {}", crate::find::thousands(n), if n == 1 { one } else { many })
}

/// The worker's parse: the format it read, the mesh, and its model drawn
/// without libraries, inlines or image files yet.
type Parsed = Result<(Format, Mesh, gfx::Model), String>;

/// Inflates, parses and builds a model file on a worker.
struct Parse {
	/// The file's name (its path).
	name:  String,
	/// The file.
	bytes: Arc<[u8]>,
}

impl Task for Parse {
	type Out = Parsed;

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Parsed>) -> bool {
		let _span = tracing::debug_span!("model_parse", bytes = self.bytes.len()).entered();
		out.push(read(&self.name, &self.bytes, Format::Obj).map(|(format, mesh)| {
			let model = build(&mesh, Vec::new());
			(format, mesh, model)
		}));
		true
	}
}

/// Inflates and parses an inlined scene file on a worker.
struct ParseInline {
	/// Its path, relative to the model's folder.
	path:  String,
	/// The file.
	bytes: Arc<[u8]>,
}

impl Task for ParseInline {
	type Out = Result<Mesh, String>;

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		let _span = tracing::debug_span!("model_inline", bytes = self.bytes.len()).entered();
		out.push(read(&self.path, &self.bytes, Format::Vrml).map(|(_, mesh)| mesh));
		true
	}
}

/// Model file `name`'s `bytes` inflated (when gzip) and parsed whole, in the
/// format [`format_of`] tells, else `fallback`.
fn read(name: &str, bytes: &[u8], fallback: Format) -> Result<(Format, Mesh), String> {
	let bytes = stencil_mesh::inflate(bytes).map_err(|e| e.to_string())?;
	let format = format_of(name, &bytes).unwrap_or(fallback);
	let mesh = stencil_mesh::parse(format, &bytes, Input::Complete).map_err(|e| e.to_string())?;
	Ok((format, mesh))
}

/// The format of model file `name` holding `bytes` (inflated): the one its
/// signature proves (PLY, VRML and X3D headers) — a PLY named `.obj` is a
/// PLY — else the one its extension names, a trailing `.gz` set aside
/// (`wrz`, `x3dvz`: compressed VRML). None when neither tells (OBJ has no
/// signature).
fn format_of(name: &str, bytes: &[u8]) -> Option<Format> {
	Format::sniff(bytes).or_else(|| {
		let file = name
			.rsplit(['/', '\\'])
			.next()
			.unwrap_or(name)
			.to_ascii_lowercase();
		let file = file.strip_suffix(".gz").unwrap_or(&file);
		match file.rsplit_once('.')?.1 {
			"wrz" | "x3dvz" => Some(Format::Vrml),
			ext => Format::from_name(ext),
		}
	})
}

/// Rebuilds the GPU model with the materials and textures loaded so far.
struct Rebuild {
	/// The mesh, its libraries applied and inlines merged.
	mesh:     Arc<Mesh>,
	/// Decoded diffuse maps, indexed like the mesh's materials.
	textures: Vec<Option<Texture>>,
}

impl Task for Rebuild {
	type Out = gfx::Model;

	fn run(&mut self, _budget: &Budget, out: &mut Vec<gfx::Model>) -> bool {
		out.push(build(&self.mesh, std::mem::take(&mut self.textures)));
		true
	}
}

/// Decodes a diffuse map premultiplied on a worker.
struct Decode {
	/// The image file.
	bytes: Arc<[u8]>,
}

impl Task for Decode {
	type Out = Result<Texture, String>;

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		out.push(decode(&self.bytes).map(Texture::new));
		true
	}
}

/// `bytes` as a premultiplied texture at most [`TEXTURE_MAX_PX`] wide or
/// high.
fn decode(bytes: &[u8]) -> Result<ImageData, String> {
	let _span = tracing::debug_span!("model_texture", bytes = bytes.len()).entered();
	let format = stencil_image::Format::sniff(bytes).ok_or("not an image this reads")?;
	let limits = stencil_image::Limits { side: 32_768, pixels: 100_000_000 };
	let bitmap = stencil_image::decode(format, bytes, limits).map_err(|e| e.to_string())?;
	let mut bitmap = bitmap.premultiply();
	while bitmap.width.max(bitmap.height) > TEXTURE_MAX_PX {
		bitmap = stencil_image::halve(&bitmap);
	}
	Ok(ImageData {
		width:  bitmap.width,
		height: bitmap.height,
		format: ImageFormat::Rgba8Premul,
		bytes:  bytemuck::allocation::cast_vec(bitmap.pixels),
	})
}

/// Asset requests: paths asked of the host and not answered yet (one
/// request serves everything waiting on a path), and those not sent yet.
#[derive(Default)]
struct Requests {
	/// Asked and not answered.
	pending: FxHashSet<String>,
	/// Not sent to the host yet.
	queue:   Vec<String>,
}

impl Requests {
	/// Asks for `path` unless it is asked already.
	fn ask(&mut self, path: &str) {
		if self.pending.insert(path.to_owned()) {
			self.queue.push(path.to_owned());
		}
	}

	/// Takes `path`'s answer: whether it was asked.
	fn answered(&mut self, path: &str) -> bool {
		self.pending.remove(path)
	}

	/// Forgets every request (a new load).
	fn clear(&mut self) {
		self.pending.clear();
		self.queue.clear();
	}
}

/// Where an MTL library the file names stands.
enum LibraryState {
	/// Asked, not answered yet.
	Waiting,
	/// In, waiting for the libraries named before it.
	Arrived(String),
	/// Applied to the materials.
	Applied,
	/// Could not be read: why.
	Missing(String),
}

/// An MTL library the file names.
struct Library {
	/// Its path as asked (relative to the file's folder).
	path:  String,
	/// Its state.
	state: LibraryState,
}

/// Where a diffuse map stands.
enum TextureState {
	/// Its current candidate is asked, not answered yet.
	Waiting,
	/// Its current candidate is being decoded.
	Decoding(Handle<Result<Texture, String>>),
	/// In.
	Ready(Texture),
	/// No candidate loaded.
	Missing,
}

/// A diffuse map some materials name.
struct TextureFile {
	/// The files it may come from (relative to the model's folder), in
	/// preference order.
	candidates: Vec<String>,
	/// The candidate asked, or loaded.
	at:         usize,
	/// Its state.
	state:      TextureState,
	/// Candidates that could not be read or decoded, and why.
	failed:     Vec<(String, String)>,
}

impl TextureFile {
	/// The file it shows as: the candidate asked or loaded, else the last
	/// one tried.
	fn path(&self) -> &str {
		self
			.candidates
			.get(self.at)
			.or_else(|| self.candidates.last())
			.or_else(|| self.failed.first().map(|(path, _)| path))
			.map_or("", String::as_str)
	}

	/// Whether it is still on its way.
	const fn pending(&self) -> bool {
		matches!(self.state, TextureState::Waiting | TextureState::Decoding(_))
	}
}

/// Where an inlined scene stands.
enum InlineState {
	/// Its current candidate is asked, not answered yet.
	Waiting,
	/// Its current candidate is being parsed.
	Parsing(Handle<Result<Mesh, String>>),
	/// Merged into the mesh.
	Merged,
	/// Not loaded.
	Missing,
}

/// A scene a VRML `Inline` pulls in.
struct InlineFile {
	/// Index into the mesh's inlines.
	index:      usize,
	/// The files it may come from (relative to the model's folder), in
	/// preference order.
	candidates: Vec<String>,
	/// The candidate asked, or merged.
	at:         usize,
	/// How deep it nests: the model's own inlines are 1.
	depth:      usize,
	/// The files it sits in, outermost (the model) first: a candidate among
	/// them would inline a file into itself.
	chain:      Vec<String>,
	/// Its state.
	state:      InlineState,
	/// Candidates that could not be read or parsed, and why.
	failed:     Vec<(String, String)>,
}

impl InlineFile {
	/// Whether it is still on its way.
	const fn pending(&self) -> bool {
		matches!(self.state, InlineState::Waiting | InlineState::Parsing(_))
	}
}

/// The model view (see the module docs).
pub struct ModelView {
	/// The file block's id (handlers reach the view through the host).
	id:           u64,
	/// `.ed-mdl`.
	root:         NodeId,
	/// `.ed-mdl-stage`.
	stage_el:     NodeId,
	/// `.ed-mdl-ph`.
	ph:           NodeId,
	/// `.ed-mdl-err`.
	err:          NodeId,
	/// `.ed-mdl-tools`.
	tools:        NodeId,
	/// The `ⓘ` button.
	info_btn:     NodeId,
	/// The open popover.
	popover:      Option<NodeId>,
	/// The stage: camera, input and painter.
	stage:        ModelStage,
	/// The file's name (its path).
	name:         String,
	/// The file's size.
	bytes:        u64,
	/// The format it parsed as (None before its first parse landed).
	format:       Option<Format>,
	/// The parse running.
	parse:        Option<Handle<Parsed>>,
	/// The rebuild running.
	build:        Option<Handle<gfx::Model>>,
	/// Materials, textures or inlines changed since the last build started.
	stale:        bool,
	/// The mesh, its loaded libraries applied and inlines merged.
	mesh:         Option<Arc<Mesh>>,
	/// The libraries the mesh names, in its order.
	libraries:    Vec<Library>,
	/// How many of `libraries` are settled (applied or passed over), in
	/// order.
	applied:      usize,
	/// The diffuse maps its materials name.
	textures:     Vec<TextureFile>,
	/// Per material: its entry in `textures`.
	texture_of:   Vec<Option<usize>>,
	/// Per material: the folder its map paths are relative to (that of the
	/// library defining it; empty: the model's).
	bases:        Vec<String>,
	/// The inlined scenes, in the order they were found.
	inlines:      Vec<InlineFile>,
	/// Inlined files asked for so far (at most [`MAX_INLINES`]).
	inline_count: usize,
	/// Asset requests.
	requests:     Requests,
	/// Why it cannot be shown.
	failure:      Option<String>,
	/// The error line says the model shows nothing (its inlines failed).
	hollow:       bool,
	/// The window's waker (from the last load).
	wake:         Option<Waker>,
	/// When the load started (ms), until something shows.
	opened:       Option<f64>,
	/// The view's size last tick.
	view:         [f32; 2],
	/// In a picture-in-picture glance: home, no input.
	glance:       bool,
}

/// Model view `id`, through the host.
fn with<A: EditorHost, R>(
	app: &mut A,
	id: u64,
	f: impl FnOnce(&mut Ui<A>, &mut ModelView) -> R,
) -> Option<R> {
	let EditorMut { ui, view, .. } = app.editor(id)?;
	Some(f(ui, view.model_mut()?))
}

/// Whether `node` or an ancestor has `class` (picture-in-picture states).
fn within<A: 'static>(ui: &Ui<A>, node: NodeId, class: &str) -> bool {
	let mut at = Some(node);
	while let Some(n) = at {
		if ui.has_class(n, class) {
			return true;
		}
		at = ui.parent(n);
	}
	false
}

impl ModelView {
	/// Mounts an empty view of block `id` into `parent`, its toolbar
	/// controls into `tools` (the file view's tools slot).
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, tools: NodeId, id: u64) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-mdl"
				on:keydown={move |app: &mut A, ev| key(app, id, ev)}
				on:pointerdown={move |app: &mut A, _| press(app, id)}>
				<div ref=stage class="ed-mdl-stage" role="img" aria-label="3D model"/>
				<div ref=ph class="ed-mdl-ph" aria-hidden="true"><i:cube/></div>
				<div ref=err class="ed-mdl-err" role="status"/>
			</div>
		);
		let t = ui!(ui, tools =>
			<span class="ed-mdl-tools">
				<button class="icon-btn ed-mdl-reset" title="Reset view  0 · Double-click" aria-label="Reset view"
					on:pointerdown={|_app: &mut A, ev| ev.stop()}
					on:click={move |app: &mut A, _| reset(app, id)}><i:home/></button>
				<button ref=info_btn class="icon-btn ed-info-btn" title="Info  I" aria-label="Info" aria-expanded="false"
					on:pointerdown={|_app: &mut A, ev| ev.stop()}
					on:click={move |app: &mut A, _| info(app, id)}><i:info/></button>
			</span>
		);
		let stage = ModelStage::new(Wheel::Capture);
		stage.mount(ui, r.stage);
		Self {
			id,
			root: r.root,
			stage_el: r.stage,
			ph: r.ph,
			err: r.err,
			tools: t.root,
			info_btn: t.info_btn,
			popover: None,
			stage,
			name: String::new(),
			bytes: 0,
			format: None,
			parse: None,
			build: None,
			stale: false,
			mesh: None,
			libraries: Vec::new(),
			applied: 0,
			textures: Vec::new(),
			texture_of: Vec::new(),
			bases: Vec::new(),
			inlines: Vec::new(),
			inline_count: 0,
			requests: Requests::default(),
			failure: None,
			hollow: false,
			wake: None,
			opened: None,
			view: [0.0, 0.0],
			glance: false,
		}
	}

	/// `.ed-mdl`.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Removes the view and its toolbar controls.
	pub fn unmount<A: 'static>(self, ui: &mut Ui<A>) {
		for node in [self.root, self.tools].into_iter().chain(self.popover) {
			if ui.contains(node) {
				ui.remove(node);
			}
		}
	}

	/// Gives the model keyboard focus.
	pub fn focus<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.focus(self.stage_el);
	}

	/// Shows `bytes`, the file `name` (its path): inflated when gzip and
	/// parsed on a worker (its content tells the format, else its name),
	/// then what it names asked of the host. `waker` wakes the window as
	/// results land. The camera stays where it is unless the bounds change.
	pub fn load<A: 'static>(&mut self, ui: &mut Ui<A>, bytes: Arc<[u8]>, name: &str, waker: &Waker) {
		let _span = tracing::debug_span!("model_load", name, bytes = bytes.len()).entered();
		self.wake = Some(Arc::clone(waker));
		name.clone_into(&mut self.name);
		self.bytes = bytes.len() as u64;
		self.failure = None;
		self.hollow = false;
		self.build = None;
		self.stale = false;
		self.libraries.clear();
		self.applied = 0;
		self.textures.clear();
		self.texture_of.clear();
		self.bases.clear();
		self.inlines.clear();
		self.inline_count = 0;
		self.requests.clear();
		self.opened = Some(ui.now);
		let task = Parse { name: name.to_owned(), bytes };
		self.parse = Some(work::spawn(task, Arc::clone(waker)));
		ui.set_text(self.err, "");
		ui.remove_class(self.err, "on");
		ui.add_class(self.root, "loading");
	}

	/// An asset the view asked for arrived (`Err`: why it could not be
	/// read): a library applies to the materials in its turn, a texture
	/// decodes, an inlined scene parses; a failure moves on to the next
	/// candidate file. Answers to anything not asked are ignored.
	pub fn asset<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		path: &str,
		bytes: Result<Arc<[u8]>, String>,
	) {
		if !self.requests.answered(path) {
			return;
		}
		let mut libraries = false;
		for lib in &mut self.libraries {
			if lib.path != path || !matches!(lib.state, LibraryState::Waiting) {
				continue;
			}
			libraries = true;
			lib.state = match &bytes {
				Ok(bytes) => {
					tracing::debug!(name = %self.name, library = path, "material library loaded");
					LibraryState::Arrived(String::from_utf8_lossy(bytes).into_owned())
				},
				Err(why) => {
					tracing::debug!(name = %self.name, library = path, why, "material library missing");
					LibraryState::Missing(why.clone())
				},
			};
		}
		let mut texture_failures = Vec::new();
		for (at, tex) in self.textures.iter_mut().enumerate() {
			if !matches!(tex.state, TextureState::Waiting)
				|| tex.candidates.get(tex.at).is_none_or(|c| c != path)
			{
				continue;
			}
			match (&bytes, &self.wake) {
				(Ok(bytes), Some(wake)) => {
					let task = Decode { bytes: Arc::clone(bytes) };
					tex.state = TextureState::Decoding(work::spawn(task, Arc::clone(wake)));
				},
				(Ok(_), None) => texture_failures.push((at, String::from("no worker"))),
				(Err(why), _) => texture_failures.push((at, why.clone())),
			}
		}
		let mut inline_failures = Vec::new();
		for (at, load) in self.inlines.iter_mut().enumerate() {
			if !matches!(load.state, InlineState::Waiting)
				|| load.candidates.get(load.at).is_none_or(|c| c != path)
			{
				continue;
			}
			match (&bytes, &self.wake) {
				(Ok(bytes), Some(wake)) => {
					let task = ParseInline { path: path.to_owned(), bytes: Arc::clone(bytes) };
					load.state = InlineState::Parsing(work::spawn(task, Arc::clone(wake)));
				},
				(Ok(_), None) => inline_failures.push((at, String::from("no worker"))),
				(Err(why), _) => inline_failures.push((at, why.clone())),
			}
		}
		if libraries {
			self.apply_libraries();
		}
		for (at, why) in texture_failures {
			self.texture_failed(at, why);
		}
		for (at, why) in inline_failures {
			self.inline_failed(at, why);
		}
		self.flush(ui);
		if let Some(wake) = &self.wake {
			wake();
		}
	}

	/// Asks for the libraries the mesh names that are not asked yet (the
	/// mesh only ever appends them).
	fn ask_libraries(&mut self) {
		let Some(mesh) = &self.mesh else {
			return;
		};
		for name in mesh.libraries.iter().skip(self.libraries.len()) {
			let path = resolve("", name);
			self.requests.ask(&path);
			self
				.libraries
				.push(Library { path, state: LibraryState::Waiting });
		}
	}

	/// Applies the libraries that arrived, in the mesh's order, up to the
	/// first still on its way: a library defines the materials no earlier
	/// one did, and their maps resolve from its folder. Then asks for the
	/// maps that names.
	fn apply_libraries(&mut self) {
		while let Some(lib) = self.libraries.get_mut(self.applied) {
			match std::mem::replace(&mut lib.state, LibraryState::Applied) {
				LibraryState::Waiting => {
					lib.state = LibraryState::Waiting;
					break;
				},
				LibraryState::Arrived(text) => {
					if let Some(mesh) = self.mesh.as_mut() {
						let mesh = Arc::make_mut(mesh);
						let undefined: Vec<usize> = (0..mesh.materials.len())
							.filter(|&at| !mesh.materials[at].defined)
							.collect();
						mesh.apply_library(&text);
						let base = folder(&lib.path);
						for at in undefined
							.into_iter()
							.filter(|&at| mesh.materials[at].defined)
						{
							if self.bases.len() <= at {
								self.bases.resize(at + 1, String::new());
							}
							self.bases[at].clone_from(&base);
						}
					}
					tracing::debug!(name = %self.name, library = %lib.path, "material library applied");
					self.stale = true;
				},
				missing @ LibraryState::Missing(_) => lib.state = missing,
				LibraryState::Applied => {},
			}
			self.applied += 1;
		}
		self.ask_textures();
	}

	/// Asks for the diffuse maps of materials not asked yet: each map's
	/// first local candidate, relative to the folder of the library that
	/// defined the material. Materials naming the same files share one
	/// texture.
	fn ask_textures(&mut self) {
		let Some(mesh) = &self.mesh else {
			return;
		};
		if self.texture_of.len() < mesh.materials.len() {
			self.texture_of.resize(mesh.materials.len(), None);
		}
		for (at, m) in mesh.materials.iter().enumerate() {
			if self.texture_of[at].is_some() {
				continue;
			}
			let Some(Map { source: MapSource::Files(paths), .. }) = &m.diffuse_map else {
				continue;
			};
			let Some(first) = paths.first() else {
				continue;
			};
			let base = self.bases.get(at).map_or("", String::as_str);
			let mut candidates: Vec<String> = Vec::with_capacity(paths.len());
			for path in paths.iter().filter(|p| !is_url(p)) {
				let path = resolve(base, path);
				if !candidates.contains(&path) {
					candidates.push(path);
				}
			}
			if let Some(shared) = self
				.textures
				.iter()
				.position(|t| !candidates.is_empty() && t.candidates == candidates)
			{
				self.texture_of[at] = Some(shared);
				continue;
			}
			let mut tex =
				TextureFile { candidates, at: 0, state: TextureState::Waiting, failed: Vec::new() };
			if let Some(path) = tex.candidates.first() {
				self.requests.ask(path);
			} else {
				tex.failed
					.push((first.clone(), String::from("remote images are not loaded")));
				tex.state = TextureState::Missing;
			}
			self.texture_of[at] = Some(self.textures.len());
			self.textures.push(tex);
		}
	}

	/// Texture `at`'s current candidate could not be read or decoded
	/// (`why`): the next is asked, or the texture is missing.
	fn texture_failed(&mut self, at: usize, why: String) {
		let Some(tex) = self.textures.get_mut(at) else {
			return;
		};
		if let Some(path) = tex.candidates.get(tex.at) {
			tracing::debug!(name = %self.name, texture = %path, why, "model texture not loaded");
			tex.failed.push((path.clone(), why));
		}
		tex.at += 1;
		match tex.candidates.get(tex.at) {
			Some(next) => {
				tex.state = TextureState::Waiting;
				self.requests.ask(next);
			},
			None => tex.state = TextureState::Missing,
		}
	}

	/// Starts loading the mesh's inline `index`, `depth` deep inside the
	/// files `chain`, unless the limits say no (a fact then).
	fn queue_inline(&mut self, index: usize, depth: usize, chain: Vec<String>) {
		let Some(inline) = self.mesh.as_ref().and_then(|m| m.inlines.get(index)) else {
			return;
		};
		let mut candidates: Vec<String> = Vec::with_capacity(inline.urls.len());
		for url in inline.urls.iter().filter(|u| !is_url(u)) {
			let path = resolve("", url);
			if !candidates.contains(&path) {
				candidates.push(path);
			}
		}
		let shown = candidates
			.first()
			.or_else(|| inline.urls.first())
			.cloned()
			.unwrap_or_default();
		let refused = if candidates.is_empty() {
			Some(String::from("remote scenes are not loaded"))
		} else if depth > MAX_DEPTH {
			Some(format!("inlined more than {MAX_DEPTH} deep"))
		} else if self.inline_count >= MAX_INLINES {
			Some(format!("more than {MAX_INLINES} inlined files"))
		} else {
			None
		};
		let mut load = InlineFile {
			index,
			candidates,
			at: 0,
			depth,
			chain,
			state: InlineState::Missing,
			failed: Vec::new(),
		};
		let at = self.inlines.len();
		if let Some(why) = refused {
			tracing::debug!(name = %self.name, inline = %shown, why, "inline not loaded");
			load.failed.push((shown, why));
			self.inlines.push(load);
		} else {
			self.inline_count += 1;
			self.inlines.push(load);
			self.try_inline(at);
		}
	}

	/// Asks for inline `k`'s current candidate, passing over those that
	/// would inline a file into itself; missing when none is left.
	fn try_inline(&mut self, k: usize) {
		let Some(load) = self.inlines.get_mut(k) else {
			return;
		};
		while let Some(path) = load.candidates.get(load.at) {
			if load.chain.contains(path) {
				load
					.failed
					.push((path.clone(), String::from("inlines itself")));
				load.at += 1;
				continue;
			}
			load.state = InlineState::Waiting;
			self.requests.ask(path);
			return;
		}
		load.state = InlineState::Missing;
	}

	/// Inline `k`'s current candidate could not be read or parsed (`why`):
	/// the next is tried.
	fn inline_failed(&mut self, k: usize, why: String) {
		let Some(load) = self.inlines.get_mut(k) else {
			return;
		};
		if let Some(path) = load.candidates.get(load.at) {
			tracing::debug!(name = %self.name, inline = %path, why, "inline not loaded");
			load.failed.push((path.clone(), why));
		}
		load.at += 1;
		self.try_inline(k);
	}

	/// Merges `inlined`, the scene inline `k` loaded, into the mesh under
	/// the inline's transform (its paths rebased from its folder), then
	/// starts on what it names: its own inlines, libraries and maps.
	fn merge_inline(&mut self, k: usize, inlined: &Mesh) {
		let Some(load) = self.inlines.get_mut(k) else {
			return;
		};
		let Some(path) = load.candidates.get(load.at).cloned() else {
			return;
		};
		load.state = InlineState::Merged;
		let (index, depth) = (load.index, load.depth);
		let mut chain = load.chain.clone();
		chain.push(path.clone());
		let Some(mesh) = self.mesh.as_mut() else {
			return;
		};
		let mesh = Arc::make_mut(mesh);
		let Some(transform) = mesh.inlines.get(index).map(|inline| inline.transform) else {
			return;
		};
		let before = mesh.inlines.len();
		mesh.merge(inlined, transform, &folder(&path));
		let after = mesh.inlines.len();
		tracing::debug!(
			name = %self.name,
			inline = %path,
			triangles = inlined.stats.triangles,
			inlines = after - before,
			"inline merged"
		);
		for index in before..after {
			self.queue_inline(index, depth + 1, chain.clone());
		}
		self.ask_libraries();
		self.ask_textures();
		self.stale = true;
	}

	/// Sends the queued asset requests to the host.
	fn flush<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		if self.requests.queue.is_empty() {
			return;
		}
		let asks = std::mem::take(&mut self.requests.queue);
		let id = self.id;
		ui.after(0.0, move |app: &mut A| {
			for path in asks {
				app.asset(id, &path);
			}
		});
	}

	/// Whether the load finished: parsed and shown (or failed), every
	/// library, inline and texture answered and the last rebuild on screen.
	/// Scenarios settle on it.
	pub fn settled(&self) -> bool {
		self.parse.is_none()
			&& (self.failure.is_some()
				|| (self.build.is_none()
					&& !self.stale
					&& self.requests.queue.is_empty()
					&& self
						.libraries
						.iter()
						.all(|l| matches!(l.state, LibraryState::Applied | LibraryState::Missing(_)))
					&& !self.textures.iter().any(TextureFile::pending)
					&& !self.inlines.iter().any(InlineFile::pending)))
	}

	/// The status facts.
	pub fn facts(&self) -> ModelFacts {
		let Some(mesh) = &self.mesh else {
			return ModelFacts { bytes: self.bytes, ..ModelFacts::default() };
		};
		let s = mesh.stats;
		ModelFacts {
			format:    self.format.map_or("", Format::label),
			vertices:  s.vertices,
			faces:     s.faces,
			triangles: s.triangles,
			lines:     s.lines,
			points:    s.points,
			bytes:     self.bytes,
		}
	}

	/// The toolbar's summary: `12,345 vertices` (empty before it parsed).
	pub fn summary(&self) -> String {
		if self.mesh.is_none() {
			return String::new();
		}
		self.facts().vertex_count()
	}

	/// Advances the view to `now` (ms): lands the parse, inlines, rebuilds
	/// and decoded textures, asks for assets, shows the placeholder.
	/// Returns whether frames are needed (the stage asks for its own while
	/// it moves).
	pub fn tick<A: EditorHost>(&mut self, ui: &mut Ui<A>, now: f64) -> bool {
		work::drive(ui);
		self.land(ui);
		if self.stale
			&& self.build.is_none()
			&& let (Some(mesh), Some(wake)) = (&self.mesh, &self.wake)
		{
			self.stale = false;
			let textures = self.texture_list(mesh.materials.len());
			let task = Rebuild { mesh: Arc::clone(mesh), textures };
			self.build = Some(work::spawn(task, Arc::clone(wake)));
		}
		self.flush(ui);
		let size = ui.box_size(self.stage_el);
		if size[0] > 0.0 && size[1] > 0.0 && size != self.view {
			self.view = size;
			let glance = within(ui, self.root, "pip-glance");
			if glance && !self.glance {
				self.stage.reset(ui);
			}
			self.glance = glance;
		}
		if let Some(at) = self.opened {
			if now - at >= PLACEHOLDER_MS {
				ui.add_class(self.ph, "on");
			} else {
				ui.wake_at(at + PLACEHOLDER_MS);
			}
		}
		false
	}

	/// The decoded textures, indexed like the mesh's `n` materials.
	fn texture_list(&self, n: usize) -> Vec<Option<Texture>> {
		(0..n)
			.map(|at| {
				let tex = self.texture_of.get(at).copied().flatten()?;
				match &self.textures.get(tex)?.state {
					TextureState::Ready(texture) => Some(texture.clone()),
					_ => None,
				}
			})
			.collect()
	}

	/// Lands worker results: the parse, inlined scenes, decoded textures,
	/// rebuilds.
	fn land<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let mut parsed = None;
		if let Some(parse) = &self.parse
			&& parse.drain(|out| parsed = Some(out))
		{
			self.parse = None;
		}
		match parsed {
			Some(Ok((format, mesh, model))) => {
				tracing::debug!(
					name = %self.name,
					format = format.label(),
					vertices = mesh.stats.vertices,
					triangles = mesh.stats.triangles,
					points = mesh.stats.points,
					libraries = mesh.libraries.len(),
					inlines = mesh.inlines.len(),
					"model parsed"
				);
				self.format = Some(format);
				let viewpoint = mesh.viewpoint;
				let inlines = mesh.inlines.len();
				self.mesh = Some(Arc::new(mesh));
				self.ask_libraries();
				// Inline `newmtl` blocks, VRML and PLY name maps already.
				self.ask_textures();
				let top = vec![resolve("", &file_name(&self.name))];
				for index in 0..inlines {
					self.queue_inline(index, 1, top.clone());
				}
				self.stage.show(ui, Some(Arc::new(model)), viewpoint);
				let label = format!("{}, 3D model, {}", self.name, self.facts().vertex_count());
				ui.set_attr(self.stage_el, "aria-label", label);
				self.shown(ui);
			},
			Some(Err(why)) => {
				tracing::warn!(name = %self.name, error = %why, "cannot read a model");
				self.failure = Some(why.clone());
				self.mesh = None;
				self.stage.show(ui, None, None);
				ui.set_text(self.err, &format!("Cannot read this model: {why}"));
				ui.add_class(self.err, "on");
				self.shown(ui);
			},
			None => {},
		}
		for k in 0..self.inlines.len() {
			let InlineState::Parsing(handle) = &self.inlines[k].state else {
				continue;
			};
			let mut out = None;
			let done = handle.drain(|r| out = Some(r));
			match out {
				Some(Ok(inlined)) => self.merge_inline(k, &inlined),
				Some(Err(why)) => self.inline_failed(k, why),
				None if done => self.inline_failed(k, String::from("not parsed")),
				None => {},
			}
		}
		for k in 0..self.textures.len() {
			let TextureState::Decoding(handle) = &self.textures[k].state else {
				continue;
			};
			let mut out = None;
			let done = handle.drain(|d| out = Some(d));
			match out {
				Some(Ok(texture)) => {
					self.textures[k].state = TextureState::Ready(texture);
					self.stale = true;
				},
				Some(Err(why)) => self.texture_failed(k, why),
				None if done => self.texture_failed(k, String::from("not decoded")),
				None => {},
			}
		}
		let mut built = None;
		if let Some(build) = &self.build
			&& build.drain(|out| built = Some(out))
		{
			self.build = None;
		}
		if let Some(model) = built {
			let viewpoint = self.mesh.as_ref().and_then(|m| m.viewpoint);
			self.stage.show(ui, Some(Arc::new(model)), viewpoint);
		}
		// A scene of inlines only, none of which loaded, shows nothing.
		let hollow = self.mesh.as_ref().is_some_and(|m| m.is_empty())
			&& self.parse.is_none()
			&& !self.inlines.iter().any(InlineFile::pending);
		if hollow != self.hollow {
			self.hollow = hollow;
			let text = if hollow { HOLLOW } else { "" };
			ui.set_text(self.err, text);
			ui.toggle_class(self.err, "on", hollow);
		}
	}

	/// Something shows (or the failure does): the placeholder goes.
	fn shown<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.opened = None;
		ui.remove_class(self.root, "loading");
		ui.remove_class(self.ph, "on");
	}

	/// Opens or closes the popover.
	fn toggle_info<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some(pop) = self.popover.take() {
			if ui.contains(pop) {
				ui.remove(pop);
			}
			ui.set_attr(self.info_btn, "aria-expanded", "false");
			ui.remove_class(self.info_btn, "on");
			return;
		}
		let Some(mesh) = &self.mesh else {
			return;
		};
		let title = Path::new(&self.name)
			.file_name()
			.map_or_else(|| self.name.clone(), |n| n.to_string_lossy().into_owned());
		let r = ui!(ui, self.root =>
			<div class="ed-info ed-mdl-info" role="dialog" aria-label="Model info">
				<div class="ed-info-t">{title}</div>
				<dl ref=dl class="ed-info-dl"/>
			</div>
		);
		for (label, value) in rows(self.format.unwrap_or(Format::Obj), mesh, self.bytes) {
			ui!(ui, r.dl => <dt>{label.to_owned()}</dt>);
			ui!(ui, r.dl => <dd>{value}</dd>);
		}
		if !mesh.materials.is_empty() {
			let m = ui!(ui, r.root =>
				<div class="ed-mdl-sec">
					<div class="ed-mdl-h">"Materials"</div>
					<ul ref=list class="ed-mdl-list"/>
				</div>
			);
			for (at, mat) in mesh.materials.iter().enumerate() {
				let tex = self
					.texture_of
					.get(at)
					.copied()
					.flatten()
					.and_then(|t| self.textures.get(t));
				let embedded =
					matches!(&mat.diffuse_map, Some(Map { source: MapSource::Pixels(_), .. }));
				let note = match (mat.defined, tex) {
					(false, _) => String::from("not defined"),
					(true, Some(t)) if matches!(t.state, TextureState::Missing) => {
						format!("{} missing", file_name(t.path()))
					},
					(true, Some(t)) => file_name(t.path()),
					(true, None) if embedded => String::from("embedded image"),
					(true, None) => mat.diffuse.map_or_default(|[r, g, b]| {
						let [r, g, b, _] = Rgba::new(r, g, b, 1.0).to_rgba8().0;
						format!("#{r:02X}{g:02X}{b:02X}")
					}),
				};
				let note = match (mat.unlit, note.is_empty()) {
					(true, true) => String::from("unlit"),
					(true, false) => format!("unlit · {note}"),
					(false, _) => note,
				};
				let row = ui!(ui, m.list =>
					<li class="ed-mdl-mat">
						<span ref=sw class="ed-mdl-sw" aria-hidden="true"/>
						<span class="ed-mdl-mn">{mat.name.clone()}</span>
						<span class="ed-mdl-mx">{note}</span>
					</li>
				);
				ui.toggle_class(row.root, "missing", !mat.defined);
				match mat.diffuse.filter(|_| mat.defined) {
					Some([r, g, b]) => {
						ui.set_style(
							row.sw,
							InlineStyle::new().with(P::BackgroundColor, Rgba::new(r, g, b, 1.0)),
						);
					},
					None => ui.add_class(row.sw, "none"),
				}
			}
		}
		let missing: Vec<(&str, &str)> = self
			.libraries
			.iter()
			.filter_map(|l| match &l.state {
				LibraryState::Missing(why) => Some((l.path.as_str(), why.as_str())),
				_ => None,
			})
			.chain(
				self
					.inlines
					.iter()
					.flat_map(|i| &i.failed)
					.map(|(p, w)| (p.as_str(), w.as_str())),
			)
			.chain(
				self
					.textures
					.iter()
					.flat_map(|t| &t.failed)
					.map(|(p, w)| (p.as_str(), w.as_str())),
			)
			.collect();
		if !missing.is_empty() {
			let m = ui!(ui, r.root =>
				<div class="ed-mdl-sec">
					<div class="ed-mdl-h">"Not loaded"</div>
					<ul ref=list class="ed-mdl-list"/>
				</div>
			);
			for (path, why) in missing {
				ui!(ui, m.list =>
					<li class="ed-mdl-miss" title={why.to_owned()}>
						<span class="ed-mdl-mn">{path.to_owned()}</span>
						<span class="ed-mdl-mx">{why.to_owned()}</span>
					</li>
				);
			}
		}
		self.popover = Some(r.root);
		ui.set_attr(self.info_btn, "aria-expanded", "true");
		ui.add_class(self.info_btn, "on");
	}

	/// Closes the popover; true when it was open.
	fn close_info<A: 'static>(&mut self, ui: &mut Ui<A>) -> bool {
		if self.popover.is_some() {
			self.toggle_info(ui);
			true
		} else {
			false
		}
	}
}

/// The last component of `path`.
fn file_name(path: &str) -> String {
	Path::new(path)
		.file_name()
		.map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned())
}

/// The popover's rows: label and value.
fn rows(format: Format, mesh: &Mesh, bytes: u64) -> Vec<(&'static str, String)> {
	let s = mesh.stats;
	let mut rows =
		vec![("Format", format.label().to_owned()), ("Vertices", crate::find::thousands(s.vertices))];
	if s.faces > 0 {
		rows.push(("Faces", crate::find::thousands(s.faces)));
	}
	for (label, n) in [("Triangles", s.triangles), ("Lines", s.lines), ("Points", s.points)] {
		if n > 0 {
			rows.push((label, crate::find::thousands(n)));
		}
	}
	if let Some(b) = mesh.bounds() {
		let mut size = String::new();
		for (i, axis) in (0..3).map(|i| b.max[i] - b.min[i]).enumerate() {
			if i > 0 {
				size.push_str(" × ");
			}
			let _ = write!(size, "{}", fmt_len(axis));
		}
		rows.push(("Size", size));
	}
	rows.push(("File size", human_size(bytes)));
	if s.skipped > 0 {
		rows.push(("Skipped", count(s.skipped, "record", "records")));
	}
	rows
}

/// A model length to three significant digits, without a pointless
/// fraction (`2`, `1.25`, `0.0312`, `1250`).
fn fmt_len(v: f32) -> String {
	if v == 0.0 {
		return String::from("0");
	}
	let digits = (2 - v.abs().log10().floor() as i32).clamp(0, 6) as usize;
	let s = format!("{v:.digits$}");
	if s.contains('.') {
		s.trim_end_matches('0').trim_end_matches('.').to_owned()
	} else {
		s
	}
}

/// The model's keys beyond the stage's: `i` toggles the popover, Esc
/// closes it.
fn key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	if app.keeps(&press) || app.ui().closest(ev.target, "input,textarea").is_some() {
		return;
	}
	let mods = press.mods;
	if mods.meta || mods.ctrl || mods.alt {
		return;
	}
	let handled = match press.latin_key() {
		Key::Char('i') => with(app, id, |ui, v| v.toggle_info(ui)).is_some(),
		Key::Escape => with(app, id, |ui, v| v.close_info(ui)).unwrap_or(false),
		_ => false,
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// A press in the view: the popover closes.
fn press<A: EditorHost>(app: &mut A, id: u64) {
	with(app, id, |ui, v| v.close_info(ui));
}

/// The Reset view button: the camera flies home.
fn reset<A: EditorHost>(app: &mut A, id: u64) {
	with(app, id, |ui, v| {
		v.stage.reset(ui);
		v.focus(ui);
	});
}

/// The `ⓘ` button.
fn info<A: EditorHost>(app: &mut A, id: u64) {
	with(app, id, |ui, v| v.toggle_info(ui));
}

/// `path` (as a file names it, relative to folder `base` of the model's
/// folder; empty: that folder) relative to the model's folder: `\` read as
/// `/` (paths written on Windows), `.` and `..` folded. Absolute paths
/// (`/…`, `~/…`, `C:/…`) stay absolute.
fn resolve(base: &str, path: &str) -> String {
	let path = path.replace('\\', "/");
	let absolute =
		path.starts_with('/') || path.starts_with('~') || path.as_bytes().get(1) == Some(&b':');
	let joined = if base.is_empty() || absolute {
		path
	} else {
		format!("{base}/{path}")
	};
	let rooted = joined.starts_with('/');
	let mut parts: Vec<&str> = Vec::new();
	for part in joined.split('/') {
		match part {
			"" | "." => {},
			".." if parts.last().is_some_and(|&p| p != "..") => {
				parts.pop();
			},
			".." if rooted => {},
			part => parts.push(part),
		}
	}
	let tidy = parts.join("/");
	if rooted { format!("/{tidy}") } else { tidy }
}

/// The folder of `path` (a [`resolve`]d file): empty for one in the
/// model's folder.
fn folder(path: &str) -> String {
	match path.rsplit_once('/') {
		Some(("", _)) => String::from("/"),
		Some((dir, _)) => dir.to_owned(),
		None => String::new(),
	}
}

/// Whether `url` names a URL with a scheme (`http:`, `https:`, `data:`, …)
/// rather than a file: those are not fetched (`C:` is a drive).
fn is_url(url: &str) -> bool {
	url.split_once(':').is_some_and(|(scheme, _)| {
		scheme.len() > 1
			&& scheme.starts_with(|c: char| c.is_ascii_alphabetic())
			&& scheme
				.bytes()
				.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
	})
}

#[cfg(test)]
mod tests {
	use std::time::{Duration, Instant};

	use stencil_color::Rgba8;
	use stencil_textbuf::Transaction;
	use stencil_ui::{HasUi, Tag};

	use super::*;
	use crate::{FileAction, Mode, SaveRequest};

	#[test]
	fn facts_count_what_it_draws() {
		let f = ModelFacts {
			format: "OBJ",
			vertices: 12_345,
			faces: 1,
			triangles: 24_576,
			points: 1,
			..ModelFacts::default()
		};
		assert_eq!(f.vertex_count(), "12,345 vertices");
		assert_eq!(f.primitives(), "24,576 triangles · 1 point");
	}

	#[test]
	fn lengths_keep_three_digits() {
		assert_eq!(fmt_len(2.0), "2");
		assert_eq!(fmt_len(1.25), "1.25");
		assert_eq!(fmt_len(0.031_25), "0.0312");
		assert_eq!(fmt_len(1250.0), "1250");
	}

	#[test]
	fn rows_describe_the_mesh() {
		let obj = b"v 0 0 0\nv 2 0 0\nv 2 1 0\nv 0 1 3\nf 1 2 3 4\nbogus\n";
		let mesh = stencil_mesh::parse(Format::Obj, obj, Input::Complete).unwrap();
		let rows = rows(Format::Obj, &mesh, 2_400);
		let get = |l: &str| rows.iter().find(|(k, _)| *k == l).map(|(_, v)| v.as_str());
		assert_eq!(get("Format"), Some("OBJ"));
		assert_eq!(get("Vertices"), Some("4"));
		assert_eq!(get("Triangles"), Some("2"));
		assert_eq!(get("Size"), Some("2 × 1 × 3"));
		assert_eq!(get("File size"), Some("2.4 KB"));
	}

	#[test]
	fn the_signature_tells_the_format_before_the_name() {
		let ply = b"ply\nformat ascii 1.0\nelement vertex 0\nend_header\n";
		assert_eq!(format_of("scan.obj", ply), Some(Format::Ply), "a PLY named .obj");
		assert_eq!(format_of("scan.wrl", ply), Some(Format::Ply));
		assert_eq!(format_of("notes.txt", ply), Some(Format::Ply));
		let wrl = b"#VRML V2.0 utf8\nGroup {}\n";
		assert_eq!(format_of("house.obj", wrl), Some(Format::Vrml));
		// Without a signature the name says it, `.gz` set aside.
		assert_eq!(format_of("dir/house.obj", b"v 0 0 0\n"), Some(Format::Obj));
		assert_eq!(format_of("C:\\m\\SCAN.PLY.GZ", b"garbage"), Some(Format::Ply));
		assert_eq!(format_of("world.wrz", b"Group {}"), Some(Format::Vrml));
		assert_eq!(format_of("world.x3dvz", b"Group {}"), Some(Format::Vrml));
		assert_eq!(format_of("world.x3dv", b"Group {}"), Some(Format::Vrml));
		assert_eq!(format_of("notes.txt", b"v 0 0 0\n"), None);
		assert_eq!(format_of("Makefile", b"v 0 0 0\n"), None);
	}

	#[test]
	fn paths_resolve_against_their_folder_with_windows_separators() {
		assert_eq!(resolve("", "dir\\a.mtl"), "dir/a.mtl");
		assert_eq!(resolve("mats", "..\\tex/./wood.png"), "tex/wood.png");
		assert_eq!(resolve("sub", "../../up.wrl"), "../up.wrl");
		assert_eq!(resolve("sub", "/abs/a.png"), "/abs/a.png");
		assert_eq!(resolve("/", "a.png"), "/a.png");
		assert_eq!(resolve("x", "C:\\tex\\a.png"), "C:/tex/a.png");
		assert_eq!(folder("dir/a.mtl"), "dir");
		assert_eq!(folder("a.mtl"), "");
		assert_eq!(folder("/a.mtl"), "/");
		assert!(is_url("http://example.com/a.png") && is_url("data:image/png;base64,AA"));
		assert!(!is_url("C:/a.png") && !is_url("a.png") && !is_url("tex/a:b.png"));
	}

	/// A host holding one model view: records what it is asked for.
	struct App {
		/// The UI.
		ui:    Ui<Self>,
		/// The view.
		model: ModelView,
		/// Assets asked, oldest first.
		asked: Vec<String>,
		/// Document time (ms).
		now:   f64,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl EditorHost for App {
		fn editor(&mut self, _id: u64) -> Option<EditorMut<'_, Self>> {
			None
		}

		fn edited(&mut self, _id: u64, _tx: &Transaction) {}

		fn save(&mut self, _id: u64, _req: SaveRequest) {}

		fn mode(&mut self, _id: u64, _mode: Mode) {}

		fn action(&mut self, _id: u64, _action: FileAction) {}

		fn waker(&self) -> Waker {
			Arc::new(|| {})
		}

		fn set_font_size(&mut self, _id: u64, _px: u16) {}

		fn asset(&mut self, _id: u64, path: &str) {
			self.asked.push(path.to_owned());
		}
	}

	impl App {
		/// A model view loading `bytes` as the file `name`, parsed.
		fn open(bytes: &[u8], name: &str) -> Self {
			let mut ui = Ui::<Self>::new();
			let body = ui.body();
			let tools = ui.create(Tag::Div);
			ui.append(body, tools);
			let model = ModelView::mount(&mut ui, body, tools, 1);
			let mut app = Self { ui, model, asked: Vec::new(), now: 0.0 };
			let waker: Waker = Arc::new(|| {});
			let Self { ui, model, .. } = &mut app;
			model.load(ui, Arc::from(bytes), name, &waker);
			app.until("the parse", |app| app.model.parse.is_none());
			app
		}

		/// One frame: the view's tick, then due callbacks (its requests).
		fn frame(&mut self) {
			self.now += 1.0;
			let now = self.now;
			self.ui.update(now);
			let Self { ui, model, .. } = self;
			model.tick(ui, now);
			stencil_ui::run_callbacks(self);
		}

		/// Frames (with real time for the workers) until `done`.
		fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
			let start = Instant::now();
			loop {
				self.frame();
				if done(self) {
					return;
				}
				assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for {what}");
				std::thread::sleep(Duration::from_millis(1));
			}
		}

		/// Frames until the view settled.
		fn settle(&mut self) {
			self.until("the view to settle", |app| app.model.settled());
		}

		/// The assets asked since the last call (after a frame sends them).
		fn asks(&mut self) -> Vec<String> {
			self.frame();
			std::mem::take(&mut self.asked)
		}

		/// Answers the request for `path`.
		fn answer(&mut self, path: &str, bytes: Result<&[u8], &str>) {
			let Self { ui, model, .. } = self;
			model.asset(ui, path, bytes.map(Arc::from).map_err(str::to_owned));
		}

		/// The mesh shown.
		fn mesh(&self) -> &Mesh {
			self.model.mesh.as_deref().expect("parsed")
		}

		/// The model on the stage.
		fn shown(&self) -> Arc<gfx::Model> {
			self.model.stage.model().expect("a model")
		}

		/// The popover's "Not loaded" paths of inlines and textures, sorted
		/// (workers land in any order).
		fn failed(&self) -> Vec<&str> {
			let m = &self.model;
			let mut paths: Vec<&str> = m
				.inlines
				.iter()
				.flat_map(|i| &i.failed)
				.chain(m.textures.iter().flat_map(|t| &t.failed))
				.map(|(path, _)| path.as_str())
				.collect();
			paths.sort_unstable();
			paths
		}
	}

	/// A gzip file of `data` (stored deflate blocks).
	fn gzip(data: &[u8]) -> Vec<u8> {
		let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
		let mut chunks = data.chunks(0xffff).peekable();
		if chunks.peek().is_none() {
			out.extend([1, 0, 0, 0xff, 0xff]);
		}
		while let Some(chunk) = chunks.next() {
			let len = chunk.len() as u16;
			out.push(u8::from(chunks.peek().is_none()));
			out.extend(len.to_le_bytes());
			out.extend((!len).to_le_bytes());
			out.extend_from_slice(chunk);
		}
		let crc = !data.iter().fold(!0u32, |mut c, &b| {
			c ^= u32::from(b);
			for _ in 0..8 {
				c = if c & 1 == 0 {
					c >> 1
				} else {
					0xedb8_8320 ^ (c >> 1)
				};
			}
			c
		});
		out.extend(crc.to_le_bytes());
		out.extend((data.len() as u32).to_le_bytes());
		out
	}

	/// A `width × 1` PNG of `pixels`.
	fn png(pixels: &[Rgba8]) -> Vec<u8> {
		let mut out = Vec::new();
		stencil_image::encode_png(pixels.len() as u32, 1, pixels, &mut out).expect("encodes");
		out
	}

	/// The diffuse of material `name`.
	fn diffuse(mesh: &Mesh, name: &str) -> Option<[f32; 3]> {
		mesh.materials.iter().find(|m| m.name == name)?.diffuse
	}

	#[test]
	fn compressed_files_inflate_and_their_content_names_the_format() {
		let ply = b"ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\n\
			property float z\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n\
			0 0 0\n1 0 0\n0 1 0\n3 0 1 2\n";
		let mut app = App::open(&gzip(ply), "scan.obj.gz");
		app.settle();
		let facts = app.model.facts();
		assert_eq!((facts.format, facts.triangles), ("PLY", 1), "{facts:?}");
		let wrl = b"#VRML V2.0 utf8\nShape { geometry Box {} }\n";
		let mut app = App::open(&gzip(wrl), "world.wrz");
		app.settle();
		assert_eq!(app.model.facts().format, "VRML");
		assert_eq!(app.mesh().stats.triangles, 12);
		let mut app = App::open(&gzip(wrl)[..20], "world.wrz");
		app.settle();
		assert!(
			app.model
				.failure
				.as_deref()
				.is_some_and(|w| w.contains("decompress"))
		);
	}

	#[test]
	fn libraries_apply_in_the_order_named_whatever_order_they_arrive() {
		let obj = b"mtllib a.mtl b.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl paint\nf 1 2 3\n";
		let red = b"newmtl paint\nKd 1 0 0\n";
		let blue = b"newmtl paint\nKd 0 0 1\nmap_Kd b.png\n";
		let mut app = App::open(obj, "models/house.obj");
		assert_eq!(app.asks(), ["a.mtl", "b.mtl"]);
		app.answer("b.mtl", Ok(blue));
		assert_eq!(diffuse(app.mesh(), "paint"), None, "b waits for a");
		app.answer("a.mtl", Ok(red));
		app.settle();
		assert_eq!(diffuse(app.mesh(), "paint"), Some([1.0, 0.0, 0.0]), "a, named first, wins");
		assert!(app.asks().is_empty(), "b's map is not the material's");

		// A first library that fails passes the turn on.
		let mut app = App::open(obj, "models/house.obj");
		assert_eq!(app.asks().len(), 2);
		app.answer("b.mtl", Ok(blue));
		app.answer("a.mtl", Err("not found"));
		assert_eq!(diffuse(app.mesh(), "paint"), Some([0.0, 0.0, 1.0]));
		assert_eq!(app.asks(), ["b.png"]);
	}

	#[test]
	fn windows_library_paths_ask_with_slashes_and_maps_resolve_from_the_library() {
		let obj = b"mtllib mats\\a.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\n\
			usemtl wood\nf 1/1 2/2 3/3\n";
		let mut app = App::open(obj, "house.obj");
		assert_eq!(app.asks(), ["mats/a.mtl"]);
		app.answer("mats/a.mtl", Ok(b"newmtl wood\nmap_Kd tex\\oak.png\n"));
		assert_eq!(app.asks(), ["mats/tex/oak.png"]);
	}

	#[test]
	fn a_texture_falls_back_to_its_next_candidate_until_one_decodes() {
		let wrl = b"#VRML V2.0 utf8\nShape { appearance Appearance { texture ImageTexture {\n\
			url [\"http://example.com/a.png\" \"missing.png\" \"bad.png\" \"good.png\"] } }\n\
			geometry Box {} }\n";
		let mut app = App::open(wrl, "scene.wrl");
		assert_eq!(app.asks(), ["missing.png"], "the remote one is not fetched");
		app.answer("missing.png", Err("no such file"));
		assert_eq!(app.asks(), ["bad.png"]);
		app.answer("bad.png", Ok(b"not an image"));
		app.until("the decode to fail", |app| !app.asked.is_empty());
		assert_eq!(app.asks(), ["good.png"]);
		app.answer("good.png", Ok(&png(&[Rgba8::new(0, 128, 255, 255)])));
		app.settle();
		assert_eq!(app.failed(), ["bad.png", "missing.png"]);
		let model = app.shown();
		assert_eq!(model.textures().len(), 1);
		assert!(model.materials().iter().any(|m| m.texture.is_some()));
	}

	#[test]
	fn embedded_images_texture_the_model_without_any_request() {
		let wrl = b"#VRML V2.0 utf8\nShape { appearance Appearance {\n\
			texture PixelTexture { image 2 1 3 0xFF0000 0x0000FF } } geometry Box {} }\n";
		let mut app = App::open(wrl, "scene.wrl");
		app.settle();
		assert!(app.asks().is_empty());
		let model = app.shown();
		assert_eq!(model.textures().len(), 1);
		assert_eq!(model.textures()[0].bytes[..4], [255, 0, 0, 255]);
	}

	#[test]
	fn inlines_merge_nested_skipping_cycles_and_falling_back_past_missing_files() {
		let top = b"#VRML V2.0 utf8\nInline { url \"a.wrl\" }\n\
			Transform { translation 5 0 0 children Inline { url [\"missing.wrl\" \"sub/b.wrl\"] } }\n";
		// `a.wrl` inlines the top file back: a cycle, not followed.
		let a = b"#VRML V2.0 utf8\nShape { geometry Box {} }\nInline { url \"top.wrl\" }\n";
		// Relative to its own folder: `sub/c.wrl`.
		let b = b"#VRML V2.0 utf8\nShape { geometry Box { size 1 1 1 } }\nInline { url \"c.wrl\" }\n";
		let mut app = App::open(top, "models/top.wrl");
		assert!(app.mesh().is_empty(), "a scene of inlines only still shows");
		assert_eq!(app.asks(), ["a.wrl", "missing.wrl"]);
		app.answer("missing.wrl", Err("no such file"));
		assert_eq!(app.asks(), ["sub/b.wrl"]);
		app.answer("a.wrl", Ok(&gzip(a)));
		app.answer("sub/b.wrl", Ok(b));
		app.until("both merged", |app| app.mesh().stats.triangles == 24);
		assert_eq!(app.asks(), ["sub/c.wrl"]);
		app.answer("sub/c.wrl", Err("no such file"));
		app.settle();
		assert_eq!(app.failed(), ["missing.wrl", "sub/c.wrl", "top.wrl"]);
		let bounds = app.mesh().bounds().expect("geometry");
		assert!(bounds.max[0] >= 5.4, "b sits under its transform: {bounds:?}");
		assert_eq!(app.shown().parts().len(), app.mesh().parts.len());
		assert!(!app.model.hollow);
	}

	#[test]
	fn a_scene_whose_inlines_all_fail_says_it_shows_nothing() {
		let top = b"#VRML V2.0 utf8\nInline { url \"gone.wrl\" }\n";
		let mut app = App::open(top, "top.wrl");
		assert_eq!(app.asks(), ["gone.wrl"]);
		app.answer("gone.wrl", Err("no such file"));
		app.settle();
		assert!(app.model.hollow);
		assert!(app.model.failure.is_none(), "not an error: the popover still lists why");
	}
}
