//! [`ExternalView`]: PDFs, video and audio shown by the platform's own
//! reader and players: the page area is a web view slot
//! ([`stencil_webview::WebDocument::embed_web`]) pointed at the file's `file:`
//! URL. macOS and iOS load it with `WebKit`'s
//! `loadFileURL:allowingReadAccessToURL:` scoped to that one file (nothing
//! beside it is readable to the page), and `WebView2` on Windows serves the
//! file from a private origin that answers for that one file only; the engines'
//! built-in PDF viewer and media controls do the rest. Video and audio ask for
//! an engine that plays them ([`WebNeeds::Media`]): on Windows they are
//! `WebView2`'s unless the installed WPE WebKit build plays media.
//!
//! Where there is no web view (Linux reports a failure, the web client and
//! headless runs have no local file to hand over) or the engine cannot open
//! the file, the view is **unavailable**, with a reason: the file view shows
//! the External metadata card ("Open in default app") in its place.
//!
//! Policy stays with the app, as for browser blocks: it hides
//! [`ExternalView::page`] where it must not show at all
//! ([`stencil_webview::WebDocument::set_web_hidden`]; whatever paints over
//! the page covers it by itself) and says when the page takes keyboard focus
//! ([`stencil_webview::WebDocument::web_focus`]).
//! The page taking focus itself (a click into it, which the native view keeps
//! from the document) activates the block ([`EditorHost::activate`]). Motion
//! the native view cannot follow (a picture-in-picture morph) is stood in for
//! by the window's stills.

use std::path::Path;

use stencil_ui::{NodeId, TimerId, Ui, ui};
use stencil_webview::{WebDocument as _, WebEvent, WebNav, WebNeeds};

use crate::{EditorHost, MediaMut};

/// The block's external view, through the host.
fn with<A: EditorHost, R>(
	app: &mut A,
	id: u64,
	f: impl FnOnce(&mut Ui<A>, &mut ExternalView) -> R,
) -> Option<R> {
	let MediaMut { ui, view } = app.media(id)?;
	let external = view.external_mut()?;
	Some(f(ui, external))
}

/// What a page showing the file at `path` needs: playback, but for a PDF
/// (the engine's reader).
fn needs(path: &Path) -> WebNeeds {
	if path
		.extension()
		.is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
	{
		WebNeeds::Basic
	} else {
		WebNeeds::Media
	}
}

/// When the file is tried again after the page's web process ended
/// ([`WebEvent::Gone`]), ms after each end in a row: a process that keeps
/// ending is left on the card after the last.
const RETRIES: [f64; 3] = [2_000.0, 8_000.0, 30_000.0];

/// Shows a file in the platform's reader or player (see the module docs).
pub struct ExternalView {
	/// The block's id.
	id:          u64,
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
	/// The `file:` URL the engine failed to open: shown again only on a
	/// [`reload`](Self::reload), so a failing engine is not handed it anew
	/// on every sync.
	failed:      Option<String>,
	/// The `file:` URL last handed to the engine.
	url:         Option<String>,
	/// What the page showing it needs ([`needs`]).
	needs:       WebNeeds,
	/// Tries since the page's web process last ended ([`RETRIES`]).
	retries:     usize,
	/// The next try's timer.
	retry:       Option<TimerId>,
}

impl ExternalView {
	/// Mounts an empty view of block `id` into `parent`.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-ext">
				<div ref=page class="ed-ext-page" role="document" aria-label={stencil_i18n::tr!("media_external.file")}
					on:native={move |app: &mut A, ev| {
						let Some(event) = WebEvent::of(ev) else {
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
			id,
			root: r.root,
			page: r.page,
			unavailable: None,
			loaded: false,
			changed: false,
			failed: None,
			url: None,
			needs: WebNeeds::Basic,
			retries: 0,
			retry: None,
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
		if let Some(path) = local
			&& let Some(url) = stencil_os::path::file_url(path)
		{
			self.failed = None;
			self.needs = needs(path);
			let same = ui.web_slot(self.page).is_some_and(|s| s.url == url);
			if self.url.as_deref() != Some(url.as_str()) {
				self.retries = 0;
				if let Some(timer) = self.retry.take() {
					ui.cancel_timer(timer);
				}
			}
			if !same {
				self.loaded = false;
				ui.add_class(self.root, "loading");
			}
			self.set_unavailable(None);
			ui.set_web_needs(self.page, self.needs);
			ui.embed_web(self.page, &url);
			self.url = Some(url);
		} else {
			ui.unembed_web(self.page);
			self.set_unavailable(Some(reason.to_owned()));
		}
	}

	/// Loads the file again (it changed on disk): the engine keeps the
	/// reader's place where it can. Nothing without a page showing.
	/// A file the engine failed to open is tried again.
	pub fn reload<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some(url) = self.failed.take() {
			self.loaded = false;
			ui.add_class(self.root, "loading");
			self.set_unavailable(None);
			ui.set_web_needs(self.page, self.needs);
			ui.embed_web(self.page, &url);
			// The file view swaps its card out on the next frame.
			let now = ui.now;
			ui.wake_at(now);
		} else if ui.web_slot(self.page).is_some() {
			ui.web_nav(self.page, WebNav::Reload);
		}
	}

	/// Whether the engine failed to open `url` (and it was not tried again
	/// since).
	pub fn failed_on(&self, url: &str) -> bool {
		self.failed.as_deref() == Some(url)
	}

	/// What the web view reported.
	fn report<A: EditorHost>(&mut self, ui: &mut Ui<A>, event: &WebEvent) {
		match event {
			// A navigation away from the file failed: the reader stays.
			WebEvent::Failed(message) if self.loaded => {
				tracing::debug!(error = %message, "a navigation of a file's page failed");
			},
			WebEvent::Failed(message) | WebEvent::Gone(message) => {
				tracing::warn!(error = %message, "the web view failed to load a file");
				self.failed.clone_from(&self.url);
				ui.unembed_web(self.page);
				ui.remove_class(self.root, "loading");
				self.set_unavailable(Some(message.clone()));
				if matches!(event, WebEvent::Gone(_)) {
					self.schedule_retry(ui);
				}
				// The file view swaps in its card on the next frame.
				let now = ui.now;
				ui.wake_at(now);
			},
			WebEvent::Progress(p) if *p >= 1.0 => {
				self.loaded = true;
				self.retries = 0;
				ui.remove_class(self.root, "loading");
			},
			_ => {},
		}
	}

	/// Tries the file again after its page's web process ended (a crash, the
	/// engine's host restarting), unless it ended [`RETRIES`] times in a row.
	fn schedule_retry<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let Some(&ms) = RETRIES.get(self.retries) else {
			return;
		};
		self.retries += 1;
		if let Some(timer) = self.retry.take() {
			ui.cancel_timer(timer);
		}
		let id = self.id;
		self.retry = Some(ui.after(ms, move |app: &mut A| {
			with(app, id, |ui, v| {
				v.retry = None;
				v.reload(ui);
			});
		}));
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
		if let Some(timer) = self.retry {
			ui.cancel_timer(timer);
		}
		ui.unembed_web(self.page);
		if ui.contains(self.root) {
			ui.remove(self.root);
		}
	}
}
