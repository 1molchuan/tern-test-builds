//! Tern's host for the TSP `media` kind (`docs/src/elements/data.md`): a
//! pane surface's `media` node names a file by path (and `rev`, a git
//! object), and Tern loads it (on the pane's host for a remote program) and
//! shows it in a [`stencil_editor::MediaView`] mounted into the node's slot.
//!
//! The surface view tells the window when a slot needs a viewer and when it
//! goes ([`stencil_surface::Output::Media`] and
//! [`stencil_surface::Output::Unmedia`], routed through
//! [`super::surface::Ask`]): [`mount`] resolves, loads and shows the file
//! (again when the node's props change), [`unmount`] drops the viewer. Slots
//! with the same `link` in one surface pan and zoom together.
//!
//! Hand-off point: the arguments reach here; loading and mounting the viewer
//! are not wired yet, so a slot shows empty.

use stencil_term::SurfaceId;
use stencil_ui::NodeId;

use super::Tern;

/// Shows file `path` (git object `rev` of it, when given) in a viewer
/// mounted into slot `el` of `media` node `node` of surface `key` of pane
/// `pane`, joining pan/zoom group `link`; a slot already showing a viewer
/// shows the new file in it.
#[expect(clippy::too_many_arguments, reason = "one Output::Media's fields")]
pub fn mount(
	_app: &mut Tern,
	_pane: u64,
	_key: SurfaceId,
	_node: String,
	_el: NodeId,
	_path: String,
	_rev: Option<String>,
	_link: Option<String>,
) {
}

/// Drops the viewer of `media` node `node` of surface `key` of pane `pane`,
/// whose slot went.
pub fn unmount(_app: &mut Tern, _pane: u64, _key: SurfaceId, _node: String) {}
