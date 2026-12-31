//! The one message type every view's handlers produce.

/// What a node's handler tells the app.
#[derive(Clone, Debug)]
pub enum Msg {
	/// A transcript node acted.
	Transcript(crate::view::Action),
	/// A dock node acted.
	Dock(crate::view::dock::Action),
	/// A node of the Git page acted.
	Git(crate::view::git::Action),
	/// A node of the overlay with this key acted.
	Overlay(String, crate::overlay::Action),
}
