//! [`Fixture`]: a file a world command reads (`feed "<file>"`, `surface-play
//! "<file.jsonl>"`, `file open …`), as given when it exists from the current
//! directory, else under the crate: goldens run from the repository or the
//! crate.
//!
//! The crate is `STENCIL_FIXTURE_ROOT` (see the [`super::world`] docs); the
//! web client runs no world commands and takes paths as given.

use std::{
	fmt,
	path::{Path, PathBuf},
	str::FromStr,
};

use stencil_window::grammar::Arg;

/// A fixture file's path, resolved when read ([`FromStr`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fixture(pub PathBuf);

impl Fixture {
	/// The resolved path.
	pub fn path(&self) -> &Path {
		&self.0
	}
}

impl FromStr for Fixture {
	type Err = String;

	fn from_str(path: &str) -> Result<Self, String> {
		let given = PathBuf::from(path.trim());
		if given.is_absolute() || given.exists() {
			return Ok(Self(given));
		}
		under_crate(given).map(Self)
	}
}

/// `path` under the crate directory (`STENCIL_FIXTURE_ROOT`).
#[cfg(not(target_arch = "wasm32"))]
fn under_crate(path: PathBuf) -> Result<PathBuf, String> {
	stencil_window::fixture_root!()
		.map(|root| root.join(path))
		.map_err(|e| e.to_string())
}

/// The web client has no crate directory: the path as given.
#[cfg(target_arch = "wasm32")]
fn under_crate(path: PathBuf) -> Result<PathBuf, String> {
	Ok(path)
}

impl fmt::Display for Fixture {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.0.display())
	}
}

impl Arg for Fixture {}
