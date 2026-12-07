//! DirectWrite backend: installed families from the system font collection
//! (both family models), their faces picked by CSS font matching
//! ([`match_face`]), and GDI family and PostScript names found through the
//! system font set; fonts installed while the app runs found within
//! [`RECHECK`]; cascade fallback from DirectWrite's system fallback asked
//! like Blink asks it ([`fallback`]); face bytes mapped by DirectWrite's own
//! file loaders ([`files`]); and glyph rasterization with the setup of
//! Skia's `SkScalerContext_DW` ([`raster`]). Advances (the linear ones of
//! DirectWrite's natural measuring mode) and color glyphs come from the
//! font bytes, as in the portable backend ([`super::advances`],
//! [`super::color`]).
//!
//! Generic families (`system-ui`, `monospace`) resolve through
//! [`FontSystem::alias`] as they do with the portable backend.

mod fallback;
mod files;
mod raster;

use std::{
	ops::Deref,
	sync::{Arc, LazyLock, Once},
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use skrifa::raw::{FontData, FontRead, tables::fvar::Fvar};
use smallvec::SmallVec;
use stencil_hash::{HashMap, HashSet};
use stencil_thread::{Builder, Qos};
use windows::Win32::Graphics::DirectWrite::{
	DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FACE_TYPE_CFF,
	DWRITE_FONT_FACE_TYPE_OPENTYPE_COLLECTION, DWRITE_FONT_FACE_TYPE_TRUETYPE,
	DWRITE_FONT_FAMILY_MODEL_TYPOGRAPHIC, DWRITE_FONT_PROPERTY,
	DWRITE_FONT_PROPERTY_ID_POSTSCRIPT_NAME, DWRITE_FONT_PROPERTY_ID_WIN32_FAMILY_NAME,
	DWRITE_FONT_SIMULATIONS_NONE, DWRITE_FONT_STRETCH, DWRITE_FONT_STYLE, DWRITE_FONT_STYLE_NORMAL,
	DWRITE_FONT_WEIGHT, DWriteCreateFactory, IDWriteFactory2, IDWriteFactory3, IDWriteFactory6,
	IDWriteFont1, IDWriteFontCollection, IDWriteFontFace, IDWriteFontFace3, IDWriteFontFallback,
	IDWriteFontFamily, IDWriteFontFile, IDWriteFontFileLoader, IDWriteLocalFontFileLoader,
	IDWriteLocalizedStrings,
};
use windows_core::{BOOL, HSTRING, Interface, PCWSTR, w};

pub use self::{
	fallback::fallback,
	raster::{SizedHandle, glyph_mask, rasterize},
};
use super::color;
use crate::fonts::{
	Face, FaceData, FaceId, FaceStyle, FamilyInfo, FontSystem, SYSTEM_MONO, SYSTEM_UI, family_key,
	match_face, width_axis_range, width_percent,
};

/// A DirectWrite object kept across threads.
pub struct Com<T>(T);

impl<T> Deref for Com<T> {
	type Target = T;

	fn deref(&self) -> &T {
		&self.0
	}
}

// SAFETY: DirectWrite's factory and the objects it makes are free-threaded
// from Windows 10 on (Skia rasterizes through the same objects on several
// threads and serializes calls only on Windows 8.x, before
// `IDWriteFontFace4`); the Win32 bindings mark no interface `Send` or `Sync`.
// This holds for every `Com` impl below.
unsafe impl Send for Com<IDWriteFactory2> {}
// SAFETY: see above.
unsafe impl Sync for Com<IDWriteFactory2> {}
// SAFETY: see above.
unsafe impl Send for Com<IDWriteFontFallback> {}
// SAFETY: see above.
unsafe impl Sync for Com<IDWriteFontFallback> {}
// SAFETY: see above; ours ([`files::Memory`]) holds no state.
unsafe impl Send for Com<IDWriteFontFileLoader> {}
// SAFETY: see above.
unsafe impl Sync for Com<IDWriteFontFileLoader> {}
// SAFETY: see above.
unsafe impl Send for Com<IDWriteFontCollection> {}
// SAFETY: see above.
unsafe impl Sync for Com<IDWriteFontCollection> {}
// SAFETY: see above.
unsafe impl Send for Com<IDWriteFontFace> {}
// SAFETY: see above.
unsafe impl Sync for Com<IDWriteFontFace> {}

/// The process's DirectWrite objects.
struct DWrite {
	/// The shared factory: Windows 8.1's, with the system fallback and
	/// grayscale glyph analysis.
	factory:  Com<IDWriteFactory2>,
	/// The system's fallback cascade.
	fallback: Com<IDWriteFontFallback>,
	/// [`files::Memory`], registered with `factory`.
	memory:   Com<IDWriteFontFileLoader>,
}

impl DWrite {
	/// Creates the factory, its fallback and the registered faces' loader.
	fn new() -> windows_core::Result<Self> {
		// SAFETY: plain constructor.
		let factory: IDWriteFactory2 = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
		// SAFETY: plain getter on a live factory.
		let fallback = unsafe { factory.GetSystemFontFallback()? };
		let memory: IDWriteFontFileLoader = files::Memory.into();
		// SAFETY: the loader stays registered (and alive) for the process.
		unsafe { factory.RegisterFontFileLoader(&memory)? };
		Ok(Self { factory: Com(factory), fallback: Com(fallback), memory: Com(memory) })
	}
}

/// DirectWrite, created on first use; `None` (no installed fonts, glyphs
/// drawn from their outlines) where the system lacks it.
fn dwrite() -> Option<&'static DWrite> {
	static DWRITE: LazyLock<Option<DWrite>> = LazyLock::new(|| {
		DWrite::new()
			.inspect_err(|error| tracing::error!(%error, "DirectWrite unavailable"))
			.ok()
	});
	DWRITE.as_ref()
}

/// How often [`installed_generation`] asks DirectWrite whether the installed
/// fonts changed.
const RECHECK: Duration = Duration::from_secs(1);

/// The installed fonts as of an [`installed_generation`].
struct Collection {
	/// DirectWrite's system font collection in the weight-stretch-style
	/// family model (Chrome's), replaced when fonts change.
	fonts:       Com<IDWriteFontCollection>,
	/// The same fonts in the typographic family model (Windows 10 1803),
	/// whose families some names only name: `Segoe UI Variable`, where the
	/// other model has `Segoe UI Variable Display` and `… Text`.
	typographic: Option<Com<IDWriteFontCollection>>,
	/// Changes to the collection seen so far.
	generation:  u64,
	/// When DirectWrite was last asked for changes.
	checked:     Instant,
	/// The family each [`family_key`] of a localized family name names,
	/// listed on the first lookup: `fonts`' families, then the typographic
	/// families of names `fonts` lacks.
	families:    Option<HashMap<String, FamilyAt>>,
	/// `fonts`' families as [`installed_families`] lists them, on its first
	/// call.
	listing:     Option<Arc<[FamilyInfo]>>,
}

/// Where a family is: its collection and index there.
#[derive(Clone, Copy)]
struct FamilyAt {
	/// In [`Collection::typographic`], else [`Collection::fonts`].
	typographic: bool,
	/// Its index in the collection.
	index:       u32,
}

impl Collection {
	/// The family `key` names, listing the families on first use.
	fn family(&mut self, key: &str) -> Option<IDWriteFontFamily> {
		let families = self.families.get_or_insert_with(|| {
			let _span = tracing::debug_span!("font_discovery").entered();
			let start = Instant::now();
			let mut families = HashMap::default();
			list_families(&self.fonts, false, &mut families);
			if let Some(typographic) = &self.typographic {
				list_families(typographic, true, &mut families);
			}
			tracing::info!(count = families.len(), elapsed = ?start.elapsed(), "font database loaded");
			families
		});
		let at = *families.get(key)?;
		let fonts = if at.typographic {
			self.typographic.as_deref()?
		} else {
			&self.fonts
		};
		// SAFETY: an index the collection listed.
		unsafe { fonts.GetFontFamily(at.index) }.ok()
	}
}

/// The current [`Collection`], loaded on first use.
static COLLECTION: Mutex<Option<Collection>> = Mutex::new(None);

/// Runs `f` on the current [`Collection`], first taking DirectWrite's
/// newer system collection when [`RECHECK`] has passed since the last look
/// and the installed fonts changed. DirectWrite collections are snapshots:
/// another one means other fonts. `None` without DirectWrite.
fn with_collection<R>(f: impl FnOnce(&mut Collection) -> R) -> Option<R> {
	let dwrite = dwrite()?;
	let mut current = COLLECTION.lock();
	let now = Instant::now();
	if current
		.as_ref()
		.is_none_or(|collection| now.duration_since(collection.checked) >= RECHECK)
	{
		let mut fonts = None;
		// SAFETY: the out pointer is a live local. Without forcing a check,
		// DirectWrite still sees changes through the font cache service.
		match unsafe {
			dwrite
				.factory
				.GetSystemFontCollection(&raw mut fonts, false)
		} {
			Ok(()) => {},
			Err(error) => tracing::warn!(%error, "system font collection unavailable"),
		}
		// SAFETY: plain getter on a live factory.
		let typographic = || unsafe {
			let factory: IDWriteFactory6 = dwrite.factory.cast().ok()?;
			let fonts = factory
				.GetSystemFontCollection(false, DWRITE_FONT_FAMILY_MODEL_TYPOGRAPHIC)
				.ok()?;
			Some(Com(fonts.into()))
		};
		match (current.as_mut(), fonts) {
			(Some(collection), Some(fonts)) if fonts.as_raw() != collection.fonts.as_raw() => {
				tracing::info!("installed fonts changed");
				collection.fonts = Com(fonts);
				collection.typographic = typographic();
				collection.generation += 1;
				collection.families = None;
				collection.listing = None;
				collection.checked = now;
			},
			(Some(collection), _) => collection.checked = now,
			(None, Some(fonts)) => {
				*current = Some(Collection {
					fonts:       Com(fonts),
					typographic: typographic(),
					generation:  0,
					checked:     now,
					families:    None,
					listing:     None,
				});
			},
			(None, None) => return None,
		}
	}
	current.as_mut().map(f)
}

/// A counter of changes to the installed fonts, for retrying family lookups
/// that missed: a font installed while the app runs resolves within
/// [`RECHECK`].
pub fn installed_generation() -> u64 {
	with_collection(|collection| collection.generation).unwrap_or(0)
}

/// The installed families (those of the weight-stretch-style model, as
/// Chrome lists them), each once by its English name, with whether each is
/// fixed-pitch.
pub fn installed_families(_fonts: &FontSystem) -> Arc<[FamilyInfo]> {
	with_collection(|collection| {
		Arc::clone(
			collection
				.listing
				.get_or_insert_with(|| list_installed(&collection.fonts)),
		)
	})
	.unwrap_or_else(|| Arc::from([]))
}

/// Every family of `fonts` by its English name (its first one without),
/// fixed-pitch (`IDWriteFont1::IsMonospacedFont`) and symbolic
/// (`IDWriteFont::IsSymbolFont`) as its first face is.
fn list_installed(fonts: &IDWriteFontCollection) -> Arc<[FamilyInfo]> {
	let _span = tracing::debug_span!("font_family_listing").entered();
	// SAFETY: plain getter on a live collection.
	let count = unsafe { fonts.GetFontFamilyCount() };
	let mut seen = HashSet::default();
	let mut families = Vec::new();
	for index in 0..count {
		// SAFETY: `index` is below the family count.
		let Ok(family) = (unsafe { fonts.GetFontFamily(index) }) else {
			continue;
		};
		// SAFETY: plain getter on a live family.
		let Some(name) = unsafe { family.GetFamilyNames() }
			.ok()
			.and_then(|names| english(&names))
		else {
			continue;
		};
		// SAFETY: plain getter on a live family.
		let Ok(font) = (unsafe { family.GetFont(0) }) else {
			continue;
		};
		// SAFETY: plain getters on a live font.
		let (mono, symbol) = unsafe {
			(
				font
					.cast::<IDWriteFont1>()
					.is_ok_and(|font| font.IsMonospacedFont().as_bool()),
				font.IsSymbolFont().as_bool(),
			)
		};
		if seen.insert(family_key(&name)) {
			families.push(FamilyInfo { name, mono, symbol, registered: false });
		}
	}
	tracing::debug!(count = families.len(), "font families listed");
	Arc::from(families)
}

/// The `en-us` string of `strings`, else its first.
fn english(strings: &IDWriteLocalizedStrings) -> Option<String> {
	let mut index = 0;
	let mut exists = BOOL(0);
	// SAFETY: the out pointers are live locals.
	let found = unsafe { strings.FindLocaleName(w!("en-us"), &raw mut index, &raw mut exists) };
	let index = if found.is_ok() && exists.as_bool() {
		index
	} else {
		0
	};
	// SAFETY: `index` is a listed string's or 0, checked by the getters; the
	// buffer holds the string and its terminating NUL.
	unsafe {
		let len = strings.GetStringLength(index).ok()? as usize;
		let mut buffer = vec![0u16; len + 1];
		strings.GetString(index, &mut buffer).ok()?;
		Some(String::from_utf16_lossy(&buffer[..len]))
	}
}

/// Adds every family of `fonts` (the typographic collection or not) to
/// `families` under the [`family_key`] of each of its localized names, for
/// the keys no family listed before has.
fn list_families(
	fonts: &IDWriteFontCollection,
	typographic: bool,
	families: &mut HashMap<String, FamilyAt>,
) {
	// SAFETY: plain getter on a live collection.
	let count = unsafe { fonts.GetFontFamilyCount() };
	for index in 0..count {
		// SAFETY: `index` is below the family count.
		let Ok(names) = (unsafe {
			fonts
				.GetFontFamily(index)
				.and_then(|family| family.GetFamilyNames())
		}) else {
			continue;
		};
		for name in localized(&names) {
			families
				.entry(family_key(&name))
				.or_insert(FamilyAt { typographic, index });
		}
	}
}

/// Every locale's string of `strings`.
fn localized(strings: &IDWriteLocalizedStrings) -> impl Iterator<Item = String> + '_ {
	// SAFETY: plain getter on live strings.
	let count = unsafe { strings.GetCount() };
	(0..count).filter_map(move |index| {
		// SAFETY: `index` is below the count; the buffer holds the string and
		// its terminating NUL.
		unsafe {
			let len = strings.GetStringLength(index).ok()? as usize;
			let mut buffer = vec![0u16; len + 1];
			strings.GetString(index, &mut buffer).ok()?;
			Some(String::from_utf16_lossy(&buffer[..len]))
		}
	})
}

/// The design-space width range of a DirectWrite face, if variable.
fn variable_width(face: &IDWriteFontFace) -> Option<(f32, f32)> {
	let mut data = std::ptr::null_mut();
	let mut len = 0;
	let mut context = std::ptr::null_mut();
	let mut exists = BOOL(0);
	// SAFETY: out pointers name live variables; the face owns the table
	// until we release its context, after parsing and copying the range.
	unsafe {
		face
			.TryGetFontTable(
				u32::from_le_bytes(*b"fvar"),
				&raw mut data,
				&raw mut len,
				&raw mut context,
				&raw mut exists,
			)
			.ok()?;
		if !exists.as_bool() {
			return None;
		}
		let width = if data.is_null() {
			None
		} else {
			let bytes = std::slice::from_raw_parts(data.cast::<u8>(), len as usize);
			Fvar::read(FontData::new(bytes))
				.ok()
				.and_then(width_axis_range)
		};
		face.ReleaseFontTable(context);
		width
	}
}

/// How CSS font matching sees a face of DirectWrite's `weight`, `stretch`
/// and `style`.
fn face_style(
	face: &IDWriteFontFace,
	weight: DWRITE_FONT_WEIGHT,
	stretch: DWRITE_FONT_STRETCH,
	style: DWRITE_FONT_STYLE,
) -> FaceStyle {
	let width = width_percent(stretch.0 as u16);
	FaceStyle {
		weight: weight.0 as f32,
		width:  variable_width(face).unwrap_or((width, width)),
		italic: style != DWRITE_FONT_STYLE_NORMAL,
	}
}

/// The face CSS font matching picks from installed family `name` (any of
/// its localized names, compared by [`family_key`]) at `weight` and style,
/// plus whether italic must be synthesized. DirectWrite's simulated faces
/// are left out: this crate synthesizes italic itself and bold never.
fn family_font(
	name: &str,
	weight: f32,
	italic: bool,
	width: f32,
) -> Option<(IDWriteFontFace, bool, bool)> {
	let key = family_key(name);
	let family = with_collection(|collection| collection.family(&key))??;
	// SAFETY: plain getter on a live family.
	let count = unsafe { family.GetFontCount() };
	let faces: SmallVec<[(IDWriteFontFace, FaceStyle); 8]> = (0..count)
		// SAFETY: `index` is below the font count.
		.filter_map(|index| unsafe { family.GetFont(index) }.ok())
		// SAFETY: plain getters on live fonts.
		.filter(|font| unsafe { font.GetSimulations() } == DWRITE_FONT_SIMULATIONS_NONE)
		// SAFETY: plain getters on a live font.
		.filter_map(|font| unsafe {
			let face = font.CreateFontFace().ok()?;
			let style = face_style(&face, font.GetWeight(), font.GetStretch(), font.GetStyle());
			Some((face, style))
		})
		.collect();
	let ((face, style), synthetic) = match_face(&faces, |(_, style)| *style, weight, italic, width)?;
	Some((face.clone(), style.italic, synthetic))
}

/// The face CSS font matching picks at `weight` and style among the
/// installed faces whose GDI family name (`name` ID 1: `JetBrainsMono NFM`,
/// the short name Nerd Fonts give Windows; `… NFM Light` holds only the
/// Light faces) or else PostScript name is `name`, found through the system
/// font set (Windows 10); with whether it is italic and whether italic must
/// be synthesized. The family models list neither name.
fn named_face(
	name: &str,
	weight: f32,
	italic: bool,
	width: f32,
) -> Option<(IDWriteFontFace, bool, bool)> {
	let factory: IDWriteFactory3 = dwrite()?.factory.cast().ok()?;
	// SAFETY: plain getter on a live factory.
	let fonts = unsafe { factory.GetSystemFontSet() }.ok()?;
	let name = HSTRING::from(name);
	[DWRITE_FONT_PROPERTY_ID_WIN32_FAMILY_NAME, DWRITE_FONT_PROPERTY_ID_POSTSCRIPT_NAME]
		.into_iter()
		.find_map(|id| {
			let property = DWRITE_FONT_PROPERTY {
				propertyId:    id,
				propertyValue: PCWSTR(name.as_ptr()),
				localeName:    w!(""),
			};
			// SAFETY: the property's strings outlive the call; indices are
			// below the count.
			let faces: SmallVec<[(IDWriteFontFace3, FaceStyle); 4]> = unsafe {
				let found = fonts.GetMatchingFonts2(&[property]).ok()?;
				(0..found.GetFontCount())
					.filter_map(|index| found.GetFontFaceReference(index).ok())
					.filter(|reference| reference.GetSimulations() == DWRITE_FONT_SIMULATIONS_NONE)
					.filter_map(|reference| reference.CreateFontFace().ok())
					.map(|face| {
						let style =
							face_style(&face, face.GetWeight(), face.GetStretch(), face.GetStyle());
						(face, style)
					})
					.collect()
			};
			let ((face, style), synthetic) =
				match_face(&faces, |(_, style)| *style, weight, italic, width)?;
			Some((face.clone().into(), style.italic, synthetic))
		})
}

/// Installed family `name` at CSS `weight` and style, plus whether italic
/// must be synthesized; failing that, the faces whose GDI family name or
/// PostScript name it is ([`named_face`]). The system UI and monospace keys
/// have no installed counterpart here: they resolve through
/// [`FontSystem::alias`].
pub fn system(
	fonts: &mut FontSystem,
	name: &str,
	weight: f32,
	italic: bool,
	width: f32,
) -> Option<(FaceId, bool)> {
	if name == SYSTEM_UI || name == SYSTEM_MONO {
		return None;
	}
	let (face, italic_face, synthetic) = family_font(name, weight, italic, width)
		.or_else(|| named_face(name, weight, italic, width))?;
	load(fonts, &face, italic_face).map(|face| (face, synthetic))
}

/// Font file (loader identity, reference key) and face index: what a loaded
/// installed face is known by.
type FileKey = (usize, Box<[u8]>, u32);

/// The installed faces one [`FontSystem`] loaded, by [`FileKey`]: a
/// variable font's named instances and a face's simulated styles share one
/// face.
#[derive(Default)]
pub struct Installed {
	/// File and face index → loaded face.
	loaded: HashMap<FileKey, FaceId>,
}

impl Installed {
	/// No faces loaded yet; starts listing the installed families on a
	/// background thread (once per process), so the first lookup rarely
	/// waits for it.
	pub fn new() -> Self {
		static PREWARM: Once = Once::new();
		PREWARM.call_once(|| {
			// Without a thread the first lookup lists them instead. It waits
			// for this one otherwise: the user class.
			if let Err(error) = Builder::new("font index", Qos::User)
				.spawn(|| with_collection(|collection| collection.family("")))
			{
				tracing::warn!(error = %error, "cannot start font indexing worker");
			}
		});
		Self::default()
	}
}

/// The single file of `face`; `None` for faces of several files (Type 1).
fn sole_file(face: &IDWriteFontFace) -> Option<IDWriteFontFile> {
	let mut count = 0;
	// SAFETY: the first call counts the files, the second fills that many.
	unsafe {
		face.GetFiles(&raw mut count, None).ok()?;
		if count != 1 {
			return None;
		}
		let mut file = None;
		face.GetFiles(&raw mut count, Some(&raw mut file)).ok()?;
		file
	}
}

/// Loads installed face `face` into `fonts` once per font file and face
/// index, its bytes mapped by its file's DirectWrite loader; `italic` is its
/// style. The DirectWrite face drawn with has no bold or oblique simulation:
/// CSS matching and synthetic italic are this crate's. `None` for faces
/// skrifa cannot read (Type 1, bitmap and vector fonts).
fn load(fonts: &mut FontSystem, face: &IDWriteFontFace, italic: bool) -> Option<FaceId> {
	// SAFETY: plain getters on a live face.
	let (kind, index, simulations) =
		unsafe { (face.GetType(), face.GetIndex(), face.GetSimulations()) };
	if ![
		DWRITE_FONT_FACE_TYPE_TRUETYPE,
		DWRITE_FONT_FACE_TYPE_CFF,
		DWRITE_FONT_FACE_TYPE_OPENTYPE_COLLECTION,
	]
	.contains(&kind)
	{
		return None;
	}
	let file = sole_file(face)?;
	let reference = files::FileRef::of(&file).ok()?;
	let (loader, key) = reference.id();
	let key = (loader, key, index);
	if let Some(&id) = fonts.installed.loaded.get(&key) {
		return Some(id);
	}
	let path = local_path(&file);
	let _span = tracing::debug_span!("font_load", path = %path, index).entered();
	let data = reference
		.map()
		.map_err(|error| tracing::warn!(path = %path, %error, "cannot read installed font"))
		.ok()?;
	let base = if simulations == DWRITE_FONT_SIMULATIONS_NONE {
		face.clone()
	} else {
		let factory = &dwrite()?.factory;
		// SAFETY: the face's own file and index.
		unsafe { factory.CreateFontFace(kind, &[Some(file)], index, DWRITE_FONT_SIMULATIONS_NONE) }
			.ok()?
	};
	let data: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(data);
	let handle = FaceHandle { base: Base::Made(Com(base)), ..FaceHandle::default() };
	let face = Face::new(data.into(), index, None, italic, false, None, handle)
		.map_err(|error| tracing::warn!(path = %path, %error, "cannot parse installed font"))
		.ok()?;
	let id = fonts.push_face(face);
	tracing::debug!(id, path = %path, "installed font loaded");
	fonts.installed.loaded.insert(key, id);
	Some(id)
}

/// The path of `file` when the system's local loader reads it, for logs.
fn local_path(file: &IDWriteFontFile) -> String {
	// SAFETY: the key is valid while `file` is; the buffer holds the path and
	// its terminating NUL.
	let path = || unsafe {
		let loader: IDWriteLocalFontFileLoader = file.GetLoader().ok()?.cast().ok()?;
		let (mut key, mut size) = (std::ptr::null_mut(), 0);
		file.GetReferenceKey(&raw mut key, &raw mut size).ok()?;
		let len = loader.GetFilePathLengthFromKey(key, size).ok()? as usize;
		let mut buffer = vec![0u16; len + 1];
		loader.GetFilePathFromKey(key, size, &mut buffer).ok()?;
		Some(String::from_utf16_lossy(&buffer[..len]))
	};
	path().unwrap_or_default()
}

/// A face's DirectWrite face.
#[derive(Default)]
enum Base {
	/// A registered face's, made from its bytes on its first raster.
	#[default]
	Unmade,
	/// The face at its default variation position.
	Made(Com<IDWriteFontFace>),
	/// DirectWrite rejects the bytes; glyphs fill their outlines instead.
	Rejected,
}

/// DirectWrite state of a face: its DirectWrite face (an installed face's
/// from the start) and the parsed SVG documents every size of the face
/// shares.
#[derive(Default)]
pub struct FaceHandle {
	/// The DirectWrite face.
	base:         Base,
	/// A registered face's bytes as DirectWrite reads them; dropped after
	/// `base`.
	registration: Option<files::Registration>,
}

impl FaceHandle {
	/// The DirectWrite face of the face with bytes `data` and collection
	/// `index`, made from them on first use for a registered face; `None`
	/// when DirectWrite is missing or rejects them.
	fn base(&mut self, data: &FaceData, index: u32) -> Option<&IDWriteFontFace> {
		if matches!(self.base, Base::Unmade) {
			self.base = match register(data, index) {
				Ok((face, registration)) => {
					self.registration = Some(registration);
					Base::Made(Com(face))
				},
				Err(error) => {
					tracing::warn!(%error, "DirectWrite rejects a registered font");
					Base::Rejected
				},
			};
		}
		match &self.base {
			Base::Made(face) => Some(face),
			Base::Unmade | Base::Rejected => None,
		}
	}
}

/// A DirectWrite face over `data` (face `index`), read through
/// [`files::Memory`] under a new registration.
fn register(
	data: &FaceData,
	index: u32,
) -> windows_core::Result<(IDWriteFontFace, files::Registration)> {
	let dwrite = dwrite().ok_or(windows::Win32::Foundation::E_NOTIMPL)?;
	let registration = files::Registration::new(data.clone());
	let key: *const u64 = registration.key();
	// SAFETY: the key is the registration's 8 bytes, copied by DirectWrite;
	// the loader is registered with the factory. `Analyze`'s out pointers
	// are live locals.
	let face = unsafe {
		let file = dwrite.factory.CreateCustomFontFileReference(
			key.cast(),
			size_of::<u64>() as u32,
			&*dwrite.memory,
		)?;
		let (mut supported, mut file_kind, mut kind, mut faces) = Default::default();
		file.Analyze(&raw mut supported, &raw mut file_kind, Some(&raw mut kind), &raw mut faces)?;
		if !supported.as_bool() || index >= faces {
			return Err(windows::Win32::Foundation::E_INVALIDARG.into());
		}
		dwrite
			.factory
			.CreateFontFace(kind, &[Some(file)], index, DWRITE_FONT_SIMULATIONS_NONE)?
	};
	Ok((face, registration))
}
