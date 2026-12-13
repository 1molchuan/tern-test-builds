//! Select a displayable entry without changing its original bundle key.

use stencil_filetype::notebook::{self, Choice, Destination};
use stencil_notebook::MimeBundle;

pub(super) fn choose(bundle: &MimeBundle, interactive: bool) -> Choice<'_> {
	notebook::choose(bundle.0.keys().map(String::as_str), Destination::Display { interactive })
}
