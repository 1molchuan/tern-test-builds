//! How every screen looks and behaves ([`Looks`]): what a window sets, the
//! daemon client keeps for the screens it hands out and every daemon applies
//! to its panes.

use stencil_prompt::Layout;
use stencil_term::{SurfaceEnv, Theme};

/// The screen settings a window gives every pane, its own and its daemons':
/// colors, the surface `hello`, scrollback, native prompts and the prompt
/// segment layout.
#[derive(Clone, Debug)]
pub struct Looks {
	/// The colors programs see.
	pub theme:         Theme,
	/// What screens tell programs in the surface `hello`, and whether new
	/// shells get lenses and native completion.
	pub surfaces:      SurfaceEnv,
	/// Lines of scrollback each pane keeps.
	pub scrollback:    usize,
	/// Shells run Tern's native prompt and input layer (off: raw shell mode).
	pub native_prompt: bool,
	/// Which prompt segments the prompt engine computes.
	pub prompt_layout: Layout,
}

/// The look before anyone says otherwise: default colors, surfaces off,
/// [`crate::profile::SCROLLBACK_LINES`] of scrollback, native prompts on, and
/// the default prompt layout. A daemon client starts from it until its window
/// tells it more; the daemon replaces the surfaces with its settings' at once.
impl Default for Looks {
	fn default() -> Self {
		Self {
			theme:         Theme::default(),
			surfaces:      SurfaceEnv::default(),
			scrollback:    crate::profile::SCROLLBACK_LINES,
			native_prompt: true,
			prompt_layout: Layout::default_layout(),
		}
	}
}
