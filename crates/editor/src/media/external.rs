//! [`ExternalView`]: PDFs, video and audio shown by the platform's own
//! reader and players (plan §4.6, §5.8): the page area is a web view slot
//! ([`stencil_ui::Document::embed_web`]) pointed at the file's `file:` URL.
//! macOS and iOS load it with `WebKit`'s `loadFileURL:allowingReadAccessToURL:`
//! scoped to that one file (nothing beside it is readable to the page), and
//! `WebView2` on Windows serves the file from a private origin that answers
//! for that one file only; the engines' built-in PDF viewer and media
//! controls do the rest.
//!
//! Where there is no web view (Linux reports a failure, the web client and
//! headless runs have no local file to hand over) or the engine cannot open
//! the file, the view is **unavailable**, with a reason: the file view shows
//! the External metadata card ("Open in default app") in its place.
//!
//! Policy stays with the app, as for browser blocks: a web view draws above
//! everything, so the app hides [`ExternalView::page`] while its overlays
//! cover it ([`stencil_ui::Document::set_web_hidden`]) and says when the page
//! takes keyboard focus ([`stencil_ui::Document::web_focus`]). The page
//! taking focus itself (a click into it, which the native view keeps from
//! the document) activates the block ([`EditorHost::activate`]). Motion the
//! native view cannot follow (a picture-in-picture morph) is stood in for by
//! the window's stills; `.pip-glance` makes the page ignore the pointer.

use std::path::Path;

use stencil_ui::{NodeId, Ui, WebEvent, ui};

use crate::{EditorHost, EditorMut};

/// The block's external view, through the host.
fn with<A: EditorHost, R>(
	app: &mut A,
	id: u64,
	f: impl FnOnce(&mut Ui<A>, &mut ExternalView) -> R,
) -> Option<R> {
	let EditorMut { ui, view, .. } = app.editor(id)?;
	let external = view.external_mut()?;
	Some(f(ui, external))
}

/// Shows a file in the platform's reader or player (see the module docs).
pub struct ExternalView {
	/// `.ed-ext`.
	root:        NodeId,
	/// `.ed-ext-page`: the element the web view fills.
	page:        NodeId,
	/// Why the file cannot show here (`None`: it shows, or is loading).
	unavailable: Option<String>,
	/// The page finished loading.
	loaded:      bool,
	/// Availability changed since the host last looked.
	changed:     bool,
}

impl ExternalView {
	/// Mounts an empty view of block `id` into `parent`.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-ext">
				<div ref=page class="ed-ext-page" role="document" aria-label="File"
					on:webview={move |app: &mut A, ev| {
						let Some(event) = ev.web.as_ref() else {
							return;
						};
						with(app, id, |ui, v| v.report(ui, event));
						if matches!(event, WebEvent::Focus(true)) {
							app.activate(id);
						}
					}}/>
			</div>
		);
		Self {
			root:        r.root,
			page:        r.page,
			unavailable: None,
			loaded:      false,
			changed:     false,
		}
	}

	/// `.ed-ext`.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// The page area the web view fills (for the app's covering and focus
	/// policy).
	pub const fn page(&self) -> NodeId {
		self.page
	}

	/// Shows the file `name` from its local copy at `local` (the file itself
	/// on this machine, or the hub's per-session copy of a remote one);
	/// `None` when there is none to show here: the view is unavailable with
	/// `reason`.
	pub fn show<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		local: Option<&Path>,
		name: &str,
		reason: &str,
	) {
		ui.set_attr(self.page, "aria-label", name.to_owned());
		tracing::trace!(name, local = local.is_some(), "external view shown");
		if let Some(url) = local.and_then(file_url) {
			let same = ui.web_slot(self.page).is_some_and(|s| s.url == url);
			if !same {
				self.loaded = false;
				ui.add_class(self.root, "loading");
			}
			self.set_unavailable(None);
			ui.embed_web(self.page, &url);
		} else {
			ui.unembed_web(self.page);
			self.set_unavailable(Some(reason.to_owned()));
		}
	}

	/// What the web view reported.
	fn report<A: 'static>(&mut self, ui: &mut Ui<A>, event: &WebEvent) {
		match event {
			WebEvent::Failed(message) => {
				tracing::warn!(error = %message, "the web view failed to load a file");
				ui.unembed_web(self.page);
				ui.remove_class(self.root, "loading");
				self.set_unavailable(Some(message.clone()));
				// The file view swaps in its card on the next frame.
				let now = ui.now;
				ui.wake_at(now);
			},
			WebEvent::Progress(p) if *p >= 1.0 => {
				self.loaded = true;
				ui.remove_class(self.root, "loading");
			},
			_ => {},
		}
	}

	/// Records availability.
	fn set_unavailable(&mut self, reason: Option<String>) {
		if self.unavailable != reason {
			self.unavailable = reason;
			self.changed = true;
		}
	}

	/// Why the file cannot show here: the file view shows the External card
	/// with this note instead. `None` while it shows or loads.
	pub fn unavailable(&self) -> Option<&str> {
		self.unavailable.as_deref()
	}

	/// Whether the page finished loading.
	pub const fn loaded(&self) -> bool {
		self.loaded
	}

	/// Whether availability changed since the last call (the file view
	/// re-syncs its card).
	pub const fn take_changed(&mut self) -> bool {
		std::mem::replace(&mut self.changed, false)
	}

	/// Removes the view and its web view.
	pub fn unmount<A: 'static>(self, ui: &mut Ui<A>) {
		ui.unembed_web(self.page);
		if ui.contains(self.root) {
			ui.remove(self.root);
		}
	}
}

/// The `file:` URL of absolute path `path` (RFC 8089): every byte outside
/// the path-safe set percent-encoded, Windows drive paths as
/// `file:///C:/…`, UNC paths as `file://server/share/…`. `None` for a
/// relative path.
pub fn file_url(path: &Path) -> Option<String> {
	#[cfg(unix)]
	let (text, windows) = {
		use std::os::unix::ffi::OsStrExt;
		(std::borrow::Cow::Borrowed(path.as_os_str().as_bytes()), false)
	};
	#[cfg(not(unix))]
	let (text, windows) = {
		let s = path.to_string_lossy().replace('\\', "/");
		(std::borrow::Cow::Owned(s.into_bytes()), cfg!(windows))
	};
	let bytes: &[u8] = &text;
	let mut out = String::with_capacity(bytes.len() + 16);
	let rest = if let Some(unc) = bytes.strip_prefix(b"//").filter(|_| windows) {
		out.push_str("file://");
		unc
	} else if windows && bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
		out.push_str("file:///");
		out.push(char::from(bytes[0]));
		out.push(':');
		&bytes[2..]
	} else if bytes.first() == Some(&b'/') {
		out.push_str("file://");
		bytes
	} else {
		return None;
	};
	for &b in rest {
		if b.is_ascii_alphanumeric() || b"/-._~!$&'()*+,;=:@".contains(&b) {
			out.push(char::from(b));
		} else {
			out.push('%');
			out.push(char::from(b"0123456789ABCDEF"[usize::from(b >> 4)]));
			out.push(char::from(b"0123456789ABCDEF"[usize::from(b & 15)]));
		}
	}
	Some(out)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn file_urls_encode_what_a_path_may_hold() {
		assert_eq!(
			file_url(Path::new("/Users/a/Report.pdf")).as_deref(),
			Some("file:///Users/a/Report.pdf")
		);
		assert_eq!(
			file_url(Path::new("/tmp/My Movie #2 (100%)?.mp4")).as_deref(),
			Some("file:///tmp/My%20Movie%20%232%20(100%25)%3F.mp4")
		);
		assert_eq!(
			file_url(Path::new("/tmp/café.pdf")).as_deref(),
			Some("file:///tmp/caf%C3%A9.pdf")
		);
		assert_eq!(file_url(Path::new("docs/a.pdf")), None);
	}
}
