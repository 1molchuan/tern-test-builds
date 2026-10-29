//! The hosts' `trash_path`: [`stencil_sys::trash`]'s results as host call
//! results.

use std::io;
#[cfg(not(windows))]
use std::path::Path;

use stencil_sys::trash::Trashed;

use crate::HostError;

/// A host's `trash_path` of one path: [`stencil_sys::trash::trash`]'s result
/// as a [`HostError`].
#[cfg(not(windows))]
pub fn trash_path(path: &Path) -> Result<(), HostError> {
	host_result(stencil_sys::trash::trash(&[path.to_path_buf()]))
}

/// The one result of a single-path trash as a host call's result.
pub fn host_result(mut results: Vec<io::Result<Trashed>>) -> Result<(), HostError> {
	match results.pop() {
		Some(Ok(_)) | None => Ok(()),
		Some(Err(error)) => Err(HostError::Failed(error.to_string())),
	}
}
