//! Linux hosting: the graphical session's own protocol, Wayland (the desktop
//! portal over `PipeWire`, [`wayland`]) before X11 ([`x11`]), since an X11
//! display in a Wayland session is Xwayland, which sees only X clients.

mod wayland;
mod x11;

use crate::{
	Display, Failure, FailureKind,
	source::{Sink, Source},
};

/// What the session's displays are.
pub fn displays() -> Result<Vec<Display>, Failure> {
	if wayland::detect() {
		wayland::displays()
	} else if x11::detect() {
		x11::displays()
	} else {
		Err(no_session())
	}
}

/// Starts sharing `display` into `sink`.
pub fn open(display: &Display, sink: Sink) -> Result<Box<dyn Source>, Failure> {
	if wayland::detect() {
		wayland::open(display, sink)
	} else if x11::detect() {
		x11::open(display, sink)
	} else {
		Err(no_session())
	}
}

/// Neither protocol reaches a graphical session.
fn no_session() -> Failure {
	Failure::new(
		FailureKind::Unsupported,
		"No graphical session to share: nobody is signed in to a desktop on this host",
	)
}
