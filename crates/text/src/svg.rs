//! [`SvgFonts`]: the font database SVG documents draw `<text>` with
//! (feature `svg`).

use std::sync::{Arc, LazyLock, OnceLock};

use crate::{FaceData, FontSystem, registrations::Registration};

/// The installed fonts, indexed once per process on first use (files
/// memory-mapped, read only for the faces text uses).
static INSTALLED: LazyLock<fontdb::Database> = LazyLock::new(|| {
	let _span = tracing::debug_span!("svg_installed_fonts").entered();
	let mut db = fontdb::Database::new();
	db.load_system_fonts();
	db
});

/// The fonts an SVG document the app shows (an SVG file, pasted markup)
/// draws `<text>` with.
///
/// The installed fonts, then the faces registered with
/// the [`FontSystem`] it came from ([`FontSystem::svg_fonts`]) in
/// registration order. Cheap to clone and send to a worker, which builds the
/// database there ([`Self::database`]).
#[derive(Clone)]
pub struct SvgFonts(Arc<Inner>);

/// The state behind [`SvgFonts`].
struct Inner {
	/// The registered `@font-face` and cascade fallback faces.
	faces: Vec<FaceData>,
	/// The database, built by the first [`SvgFonts::database`].
	db:    OnceLock<Arc<fontdb::Database>>,
}

impl SvgFonts {
	/// The database for `usvg::Options::fontdb`, built by the first call (on
	/// the first in the process, the installed fonts are indexed too, which
	/// takes a moment: call it off the UI thread where it can wait).
	pub fn database(&self) -> Arc<fontdb::Database> {
		Arc::clone(self.0.db.get_or_init(|| {
			let _span = tracing::debug_span!("svg_fonts", faces = self.0.faces.len()).entered();
			let mut db = INSTALLED.clone();
			for data in &self.0.faces {
				db.load_font_source(fontdb::Source::Binary(data.shared()));
			}
			Arc::new(db)
		}))
	}
}

impl FontSystem {
	/// [`SvgFonts`] over this registry's faces: the same one until another
	/// face is registered (built then with one allocation; the database
	/// itself builds where it is first used).
	pub fn svg_fonts(&mut self) -> SvgFonts {
		let registrations = &self.registrations;
		self
			.svg
			.get_or_insert_with(|| {
				let faces = registrations
					.iter()
					.filter_map(|registration| match registration {
						Registration::Face { data, .. } | Registration::Fallback { data, .. } => {
							Some(data.clone())
						},
						Registration::Alias { .. } => None,
					})
					.collect();
				SvgFonts(Arc::new(Inner { faces, db: OnceLock::new() }))
			})
			.clone()
	}
}
