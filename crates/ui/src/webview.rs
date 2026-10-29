//! Web views embedded in the document (Electron's `WebContentsView`): an
//! element whose box shows a web page drawn by the system's browser engine.
//!
//! [`Document::embed_web`] gives an element a web view slot: the address the
//! page should show. Drivers own the native views and keep them in step with
//! [`Document::web_slots`] after every event and frame, the way they hand a
//! [`Document::start_drag`] request to the host: one view per slot, placed
//! over its element's box, hidden while the element is out of sight or the
//! app hides it ([`Document::set_web_hidden`]: its overlays cover the area,
//! since the page draws above everything the document draws), loading the
//! slot's address when it changes, passing on history commands
//! ([`Document::web_nav`]) and keyboard focus ([`Document::web_focus`]),
//! zooming the page as the app asks ([`Document::set_web_page_zoom`]), and
//! gone with the slot ([`Document::unembed_web`], or removing the element).
//! A page the app keeps working with while its element does not show stays
//! live out of sight instead of hiding ([`Document::set_web_offstage`]).
//!
//! What the page reports reaches the element as [`EventKind::WebView`]
//! (with [`Event::web`]) through [`Ui::web_event`], bubbling like other
//! events; headless drivers, which have no web views, play those reports
//! from scenario commands.
//!
//! The native view mirrors its element's CSS ([`Document::web_layers`]):
//! the per-corner `border-radius`, the ancestors' `overflow` clip, the
//! opacity it composites with (animations included), `pointer-events`
//! (`none`: clicks reach the document under it; `-stencil-wheel` keeps
//! the wheel with the page and lets the rest through), the paint
//! order (views stack like their elements paint), and elements with the
//! attribute `data-web-hole` painting above it, which the view does not
//! cover (a terminal floating over a page).
//!
//! Motion a native view cannot follow (scaling, cropping) shows a still of
//! the page instead: [`Document::web_snapshot`] asks for one, which arrives
//! as [`WebEvent::Snapshot`] (an image registered with the document), and
//! [`Document::set_web_frozen`] hides the native view while the document
//! draws the still. Hosts that cannot take one (the web, headless) never
//! answer, nor does a page before its first frame (Linux) or a failed
//! capture; the element's own content shows meanwhile. The native page never
//! shows in a capture of the document (a subtree snapshot): one meant to
//! show the page waits for a still and draws it in the element, as for a
//! frozen view.

use std::ops::Range;

use crate::{Document, Event, EventKind, ImageKey, NodeId, Ui, input::dispatch};

/// A history or loading command for a web view ([`Document::web_nav`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebNav {
	/// Back one history entry.
	Back,
	/// Forward one history entry.
	Forward,
	/// Load the page again.
	Reload,
	/// Stop loading.
	Stop,
}

/// What a web view reported ([`EventKind::WebView`], [`Event::web`]).
#[derive(Clone, Debug, PartialEq)]
pub enum WebEvent {
	/// The page's title changed (empty: it has none).
	Title(String),
	/// The address shown changed: a navigation committed, redirected or
	/// moved within the document.
	Url(String),
	/// Loading progressed, `0..=1`; `1` when the page finished loading or
	/// failed.
	Progress(f64),
	/// Loading failed, or the host cannot show web pages: the engine's
	/// message.
	Failed(String),
	/// Whether history can go back and forward now.
	History {
		/// [`WebNav::Back`] has somewhere to go.
		back:    bool,
		/// [`WebNav::Forward`] has somewhere to go.
		forward: bool,
	},
	/// The web view gained (`true`) or lost keyboard focus.
	Focus(bool),
	/// The page asked for a new window (a `target="_blank"` link,
	/// `window.open`) at this address; nothing opens unless the app does.
	NewWindow(String),
	/// The still asked for with [`Document::web_snapshot`]: `key` is the
	/// image, registered with the document and kept by the slot as its
	/// [`WebSlot::still`]; `size` its device pixels, of the page as it
	/// showed when taken.
	Snapshot {
		/// The image.
		key:  ImageKey,
		/// Width and height in device pixels.
		size: [u32; 2],
	},
	/// The Web Inspector asked for with [`Document::web_inspect`] did not
	/// open in a window of its own: where it is instead.
	Inspector(WebInspector),
	/// The page asked for a security key or passkey (WebAuthn) and the
	/// engine refused it: the app is not entitled to serve them to any site
	/// (macOS `WebKit`), so the user may want the page in another browser.
	SecurityKey,
	/// The page tried to play audio or video the engine cannot load (WebKitGTK
	/// on Linux): what the user can do about it.
	MediaBlocked(String),
}

/// Where a page's Web Inspector is when it does not open in a window of its
/// own ([`WebEvent::Inspector`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebInspector {
	/// A web page at this address, for the app to show (WPE WebKit's
	/// inspector server).
	Page(String),
	/// Nowhere in the app: for the user, where to inspect the page instead
	/// (Safari on a Mac, the browser's developer tools) or why it cannot be.
	Unavailable(String),
}

/// How a web view slot's page shows this frame ([`Document::web_layers`]),
/// in viewport CSS px: what a driver keeps its native view in step with.
#[derive(Clone, Debug, PartialEq)]
pub struct WebLayer {
	/// The element.
	pub node:        NodeId,
	/// The element's box through transforms (`[x, y, w, h]`), where the
	/// page lays out; `None` while it does not show (the app hides it; the
	/// element is detached, undisplayed, invisible, empty or clipped away).
	pub rect:        Option<[f32; 4]>,
	/// The element's own box size (`[w, h]`, before transforms): the size the
	/// page lays out at; while it does not show, the size it stays live at
	/// when [`Self::offstage`].
	pub size:        [f32; 2],
	/// It does not show, yet the app keeps its page live out of sight at
	/// `size` ([`Document::set_web_offstage`]): drivers that can show a page
	/// translucent keep the native view laid out at `size`, invisible
	/// (`alpha` 0) and taking no input, behind the shown ones; else it hides.
	pub offstage:    bool,
	/// The element's box-to-viewport matrix (column-major, mapping `(0, 0)
	/// … size` onto the viewport) when it is more than a translation and a
	/// uniform scale (rotated, tilted in perspective, scaled unevenly);
	/// `None` when the page shows at `rect` (scaled by `zoom`).
	pub transform:   Option<[f32; 16]>,
	/// The uniform scale the element shows at (1 unscaled) when it has no
	/// `transform`: the page keeps its layout viewport at `size` and is
	/// drawn `zoom` times as large at `rect` (never reflowed, still
	/// interactive).
	pub zoom:        f32,
	/// The page zoom ([`Document::set_web_page_zoom`]; 1: none): the page
	/// lays out at `size` over it and draws its content that many times
	/// larger (reflowed, as a browser's ⌘+ does), then shows at `zoom` or
	/// through `transform` as any page does.
	pub page_zoom:   f32,
	/// `border-radius` per corner (top-left, top-right, bottom-right,
	/// bottom-left), in the element's own box (before `transform`).
	pub radius:      [f32; 4],
	/// The part of `rect` the ancestors' `overflow` clips leave showing;
	/// `None` when they leave all of it.
	pub clip:        Option<[f32; 4]>,
	/// The product of the element's and its ancestors' `opacity`
	/// (animations included).
	pub alpha:       f32,
	/// `pointer-events` is neither `none` nor `-stencil-wheel`: the page
	/// takes clicks and moves; else they reach the document under it.
	pub interactive: bool,
	/// The page takes the wheel: it is `interactive`, or the element's
	/// `pointer-events` is `-stencil-wheel`.
	pub wheel:       bool,
	/// The page shows its scrollbars: the element's `scrollbar-width` is not
	/// `none` (hosts hide them without changing the page's layout).
	pub scrollbars:  bool,
	/// The page is isolated ([`Document::set_web_isolated`]): the web
	/// platform gives its frame an opaque origin; native hosts ignore it.
	pub isolated:    bool,
	/// The document draws a still in its place ([`Document::set_web_frozen`]):
	/// drivers keep the native view where it was, invisible and taking no
	/// input (so it stays live and can still take a snapshot).
	pub frozen:      bool,
	/// The `data-web-hole` elements painting above it that overlap what
	/// shows: indices into the holes [`Document::web_layers`] filled.
	pub holes:       Range<usize>,
}

/// An element with the attribute `data-web-hole` a web view does not cover
/// ([`WebLayer::holes`]), in viewport CSS px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WebHole {
	/// What shows of its box through transforms (`[x, y, w, h]`).
	pub rect:   [f32; 4],
	/// Its `border-radius` per corner (top-left, top-right, bottom-right,
	/// bottom-left).
	pub radius: [f32; 4],
}

/// Where a page keeps its cookies, storage and caches
/// ([`Document::set_web_profile`]). Hosts without stores of their own keep
/// every page in the default one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum WebProfile {
	/// The app's default store, shared by every page that names no other.
	#[default]
	Default,
	/// A persistent store of its own: the same name finds the same data in
	/// every run, and every page naming it shares it.
	Named(String),
	/// A store of the web view's own that is never written to disk: its
	/// data goes with the view.
	Private,
}

/// One element's web view: what the document wants it to show and what it
/// reported last.
#[derive(Clone, Debug, PartialEq)]
pub struct WebSlot {
	/// The element whose box the page fills.
	pub node:      NodeId,
	/// The address the page shows or is to load (empty: nothing yet, no web
	/// view).
	pub url:       String,
	/// The title the page reported last.
	pub title:     String,
	/// The app hides the page ([`Document::set_web_hidden`]).
	pub hidden:    bool,
	/// The document draws a still of the page in its place
	/// ([`Document::set_web_frozen`]): the native view does not show.
	pub frozen:    bool,
	/// The driver shows a still of the page in its place because the host
	/// cannot show the native view as the element shows (transformed, where
	/// web views cannot be): it hides the view and delivers fresh stills
	/// ([`WebEvent::Snapshot`]) while this lasts.
	pub stand_in:  bool,
	/// The latest still of the page ([`WebEvent::Snapshot`]): its image and
	/// device pixel size. The slot owns it: the next still, removing the
	/// slot or [`Document::release_web_still`] removes the image.
	pub still:     Option<(ImageKey, [u32; 2])>,
	/// The page has keyboard focus: as last asked
	/// ([`Document::web_focus`]) or reported ([`WebEvent::Focus`]).
	pub focused:   bool,
	/// Where the page keeps its cookies and storage
	/// ([`Document::set_web_profile`]).
	pub profile:   WebProfile,
	/// The page zoom asked for ([`Document::set_web_page_zoom`]; 1: none).
	pub page_zoom: f32,
	/// The page is isolated ([`Document::set_web_isolated`]).
	pub isolated:  bool,
	/// While the element does not show, the size (CSS px) its page stays
	/// live at out of sight ([`Document::set_web_offstage`]); `None`: it
	/// hides.
	pub offstage:  Option<[f32; 2]>,
	/// `url` changed since the driver last took the slot's requests.
	load:          bool,
	/// History and loading commands for the driver.
	navs:          Vec<WebNav>,
	/// A keyboard focus change for the driver.
	focus:         Option<bool>,
	/// A still was asked for and not taken by the driver yet.
	snapshot:      bool,
	/// The Web Inspector was asked for and not opened by the driver yet.
	inspect:       bool,
}

/// What a driver owes a slot's web view ([`Document::take_web_requests`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebRequests {
	/// Load the slot's `url` (it was re-pointed).
	pub load:     bool,
	/// History and loading commands, oldest first.
	pub navs:     Vec<WebNav>,
	/// Give the page keyboard focus (`true`) or hand it back to the
	/// document.
	pub focus:    Option<bool>,
	/// Take a still of the page ([`Document::web_snapshot`]).
	pub snapshot: bool,
	/// Open the page's Web Inspector ([`Document::web_inspect`]).
	pub inspect:  bool,
}

impl Document {
	/// Gives element `node` a web view showing `url`, or points its web view
	/// there (a blank `url` changes nothing: the page has nowhere to go yet).
	pub fn embed_web(&mut self, node: NodeId, url: &str) {
		let slot = self.web_slot_or_new(node);
		if !url.is_empty() && slot.url != url {
			url.clone_into(&mut slot.url);
			slot.load = true;
			tracing::debug!(id = ?node, "web view navigation requested");
		}
	}

	/// Keeps element `node`'s page in `profile`'s store, giving the element
	/// a slot with no address yet when it has none. A web view made already
	/// in another store is made again in this one: it loads the slot's
	/// address afresh there, its history gone.
	pub fn set_web_profile(&mut self, node: NodeId, profile: &WebProfile) {
		let slot = self.web_slot_or_new(node);
		if slot.profile != *profile {
			slot.profile = profile.clone();
		}
	}

	/// Erases every cookie, storage and cache entry of the store `profile`
	/// names: the driver asks the host at its next sync ([`Private`] is
	/// ignored: that data goes with its view). Once erased, every web view
	/// of this window keeping its data there reloads. Hosts without stores
	/// of their own erase nothing.
	///
	/// [`Private`]: WebProfile::Private
	pub fn clear_web_data(&mut self, profile: &WebProfile) {
		if *profile != WebProfile::Private && !self.web_clears.contains(profile) {
			self.web_clears.push(profile.clone());
			tracing::debug!("website data erasure requested");
		}
	}

	/// Zooms element `node`'s page by `zoom` (positive; 1: none) as a
	/// browser's page zoom does: it lays out at its box over `zoom`, its text
	/// and images that many times larger ([`WebLayer::page_zoom`]). Ignored
	/// without a web view.
	pub fn set_web_page_zoom(&mut self, node: NodeId, zoom: f32) {
		if let Some(slot) = self.web_slot_mut(node)
			&& slot.page_zoom != zoom
		{
			slot.page_zoom = zoom;
			self.mark_paint(node);
		}
	}

	/// Isolates element `node`'s page from the app: the web platform loads
	/// it in a sandboxed frame with an opaque origin (scripts run, no
	/// same-origin access, no referrer); native hosts ignore it. Gives the
	/// element a slot with no address yet when it has none
	/// ([`WebLayer::isolated`]).
	pub fn set_web_isolated(&mut self, node: NodeId, isolated: bool) {
		let slot = self.web_slot_or_new(node);
		if slot.isolated != isolated {
			slot.isolated = isolated;
			self.mark_paint(node);
		}
	}

	/// Keeps element `node`'s page live while the element does not show:
	/// laid out at `size` (CSS px), painting and running its timers as a
	/// shown page does, but invisible and taking no input
	/// ([`WebLayer::offstage`]), for a page something still works with out of
	/// the user's sight (a browser automation drives it). `None` (the
	/// default): the page hides while the element does not show, as a
	/// background tab does. Ignored without a web view.
	pub fn set_web_offstage(&mut self, node: NodeId, size: Option<[f32; 2]>) {
		if let Some(slot) = self.web_slot_mut(node)
			&& slot.offstage != size
		{
			slot.offstage = size;
			self.mark_paint(node);
		}
	}

	/// Element `node`'s web view slot, made (without an address) when it has
	/// none.
	fn web_slot_or_new(&mut self, node: NodeId) -> &mut WebSlot {
		let at = if let Some(at) = self.web.iter().position(|s| s.node == node) {
			at
		} else {
			self.web.push(WebSlot {
				node,
				url: String::new(),
				title: String::new(),
				hidden: false,
				frozen: false,
				stand_in: false,
				still: None,
				focused: false,
				profile: WebProfile::Default,
				page_zoom: 1.0,
				isolated: false,
				offstage: None,
				load: false,
				navs: Vec::new(),
				focus: None,
				snapshot: false,
				inspect: false,
			});
			tracing::debug!(id = ?node, "web view slot created");
			self.web.len() - 1
		};
		&mut self.web[at]
	}

	/// Removes element `node`'s web view (removing the element does too).
	pub fn unembed_web(&mut self, node: NodeId) {
		self.release_web_still(node);
		tracing::debug!(id = ?node, "web view slot removed");
		self.web.retain(|s| s.node != node);
	}

	/// Drops element `node`'s still ([`WebSlot::still`]) and its image.
	pub fn release_web_still(&mut self, node: NodeId) {
		if let Some((key, _)) = self.web_slot_mut(node).and_then(|s| s.still.take()) {
			self.remove_image(key);
		}
	}

	/// Moves element `node`'s web view through its history, reloads or stops
	/// it (ignored without one).
	pub fn web_nav(&mut self, node: NodeId, nav: WebNav) {
		if let Some(slot) = self.web_slot_mut(node) {
			slot.navs.push(nav);
		}
	}

	/// Gives element `node`'s web view keyboard focus (`true`) or hands it
	/// back to the document; asking for what it already has does nothing.
	pub fn web_focus(&mut self, node: NodeId, focus: bool) {
		if let Some(slot) = self.web_slot_mut(node)
			&& slot.focused != focus
		{
			slot.focused = focus;
			slot.focus = Some(focus);
		}
	}

	/// Hides element `node`'s web view while `hidden` (app policy: its
	/// overlays cover the element).
	pub fn set_web_hidden(&mut self, node: NodeId, hidden: bool) {
		if let Some(slot) = self.web_slot_mut(node) {
			slot.hidden = hidden;
		}
	}

	/// Keeps element `node`'s native web view out of sight while `frozen`
	/// (live, where it was, taking no input): the document draws a still of
	/// the page there instead ([`Document::web_snapshot`]), so motion the
	/// native view cannot follow (scaling, cropping) shows the page moving.
	pub fn set_web_frozen(&mut self, node: NodeId, frozen: bool) {
		if let Some(slot) = self.web_slot_mut(node) {
			slot.frozen = frozen;
		}
	}

	/// Marks element `node`'s page as shown by a still the driver keeps
	/// fresh ([`WebSlot::stand_in`]); its element repaints.
	pub fn set_web_stand_in(&mut self, node: NodeId, stand_in: bool) {
		if let Some(slot) = self.web_slot_mut(node)
			&& slot.stand_in != stand_in
		{
			slot.stand_in = stand_in;
			self.mark_paint(node);
		}
	}

	/// Asks element `node`'s web view for a still of its page, delivered as
	/// [`WebEvent::Snapshot`] (ignored without one; hosts that cannot take
	/// one never answer).
	pub fn web_snapshot(&mut self, node: NodeId) {
		if let Some(slot) = self.web_slot_mut(node) {
			slot.snapshot = true;
		}
	}

	/// Opens element `node`'s page's Web Inspector (ignored without a web
	/// view): in a window of its own, or where the host says instead
	/// ([`WebEvent::Inspector`]). Headless drivers never open one.
	pub fn web_inspect(&mut self, node: NodeId) {
		if let Some(slot) = self.web_slot_mut(node) {
			slot.inspect = true;
		}
	}

	/// Fills `layers` with how every web view slot's page shows now (the
	/// ones that do not show first, in slot order; then the shown ones in
	/// paint order, back to front: native views stack that way) and
	/// `holes` with the [`WebLayer::holes`] they index. Reads the last
	/// paint's order while nothing changed since, else works it out; the
	/// buffers keep their capacity.
	pub fn web_layers(&mut self, layers: &mut Vec<WebLayer>, holes: &mut Vec<WebHole>) {
		crate::paint::web::layers(self, layers, holes);
	}

	/// Element `node`'s web view slot.
	pub fn web_slot(&self, node: NodeId) -> Option<&WebSlot> {
		self.web.iter().find(|s| s.node == node)
	}

	/// Whether a shown page has keyboard focus ([`WebSlot::focused`]): key
	/// presses the document's handlers leave unprevented go on to it
	/// (`input::keys::down`).
	pub(crate) fn page_focused(&self) -> bool {
		self.web.iter().any(|s| s.focused && !s.hidden)
	}

	/// Every web view slot, in the order they were embedded (drivers keep
	/// their native views in step with them).
	pub fn web_slots(&self) -> &[WebSlot] {
		&self.web
	}

	/// Takes what element `node`'s web view is owed since the driver last
	/// asked: a load of its address, history commands, a focus change, a
	/// still, the Web Inspector.
	pub fn take_web_requests(&mut self, node: NodeId) -> WebRequests {
		self
			.web_slot_mut(node)
			.map_or_else(WebRequests::default, |slot| WebRequests {
				load:     std::mem::take(&mut slot.load),
				navs:     std::mem::take(&mut slot.navs),
				focus:    slot.focus.take(),
				snapshot: std::mem::take(&mut slot.snapshot),
				inspect:  std::mem::take(&mut slot.inspect),
			})
	}

	/// Takes the stores whose website data the driver is to erase
	/// ([`Document::clear_web_data`]), each once, oldest first.
	pub fn take_web_clears(&mut self) -> Vec<WebProfile> {
		std::mem::take(&mut self.web_clears)
	}

	/// Element `node`'s web view slot, mutably.
	fn web_slot_mut(&mut self, node: NodeId) -> Option<&mut WebSlot> {
		self.web.iter_mut().find(|s| s.node == node)
	}

	/// Drops the slots of removed elements, with their stills.
	pub(crate) fn prune_web(&mut self) {
		if self.web.iter().all(|s| self.nodes.contains_key(s.node)) {
			return;
		}
		tracing::debug!("removed elements' web view slots pruned");
		let mut stills = Vec::new();
		self.web.retain(|s| {
			let kept = self.nodes.contains_key(s.node);
			if !kept && let Some((key, _)) = s.still {
				stills.push(key);
			}
			kept
		});
		for key in stills {
			self.remove_image(key);
		}
	}
}

impl<A: 'static> Ui<A> {
	/// Delivers what element `node`'s web view reported: the slot keeps the
	/// title and the address it shows now (nothing to load), then
	/// [`EventKind::WebView`] with [`Event::web`] runs at `node` and bubbles.
	/// Returns whether a handler ran; `false` when `node` has no web view.
	pub fn web_event(
		app: &mut A,
		ui_of: fn(&mut A) -> &mut Self,
		node: NodeId,
		event: WebEvent,
	) -> bool {
		let doc: &mut Document = ui_of(app);
		let Some(slot) = doc.web_slot_mut(node) else {
			tracing::debug!(id = ?node, "web view event has no slot");
			return false;
		};
		let mut replaced = None;
		match &event {
			WebEvent::Title(title) => title.clone_into(&mut slot.title),
			WebEvent::Url(url) if !url.is_empty() => url.clone_into(&mut slot.url),
			WebEvent::Focus(focused) => slot.focused = *focused,
			WebEvent::Snapshot { key, size } => {
				replaced = slot.still.replace((*key, *size)).map(|(old, _)| old);
			},
			_ => {},
		}
		if let Some(old) = replaced {
			doc.remove_image(old);
		}
		let mut dispatched = Event::new(EventKind::WebView, node);
		dispatched.web = Some(event);
		dispatch::dispatch(app, ui_of, &mut dispatched)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{HasUi, Tag};

	/// An app logging the web events its root sees.
	struct App {
		/// The UI.
		ui:  Ui<Self>,
		/// Web events as the body sees them.
		log: Vec<WebEvent>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	#[test]
	fn slots_load_when_repointed_and_go_with_their_element() {
		let mut doc = Document::new();
		let page = doc.create(Tag::Div);
		doc.append(doc.body(), page);
		doc.embed_web(page, "");
		assert!(!doc.take_web_requests(page).load, "a blank page has nowhere to go");
		doc.embed_web(page, "https://example.com/");
		doc.web_nav(page, WebNav::Reload);
		doc.web_focus(page, true);
		doc.web_focus(page, true);
		doc.web_inspect(page);
		assert_eq!(doc.take_web_requests(page), WebRequests {
			load:     true,
			navs:     vec![WebNav::Reload],
			focus:    Some(true),
			snapshot: false,
			inspect:  true,
		});
		doc.embed_web(page, "https://example.com/");
		assert_eq!(doc.take_web_requests(page), WebRequests::default());
		doc.remove(page);
		assert!(doc.web_slots().is_empty());
	}

	#[test]
	fn data_erasures_reach_the_driver_once_per_store_and_never_for_private_pages() {
		let mut doc = Document::new();
		let named = WebProfile::Named(String::from("work"));
		doc.clear_web_data(&named);
		doc.clear_web_data(&WebProfile::Private);
		doc.clear_web_data(&WebProfile::Default);
		doc.clear_web_data(&named);
		assert_eq!(doc.take_web_clears(), [named, WebProfile::Default]);
		assert!(doc.take_web_clears().is_empty());
	}

	/// A 400×300 document whose body holds `.stage` (overflow hidden) and a
	/// page element `page` with a web view, placed by `page_css`.
	fn scene(page_css: &str) -> (Document, NodeId, NodeId) {
		let mut doc = Document::new();
		doc.set_viewport(400.0, 300.0, 1.0);
		let body = doc.body();
		doc.set_style(body, "margin:0");
		let stage = doc.create(Tag::Div);
		doc.set_style(stage, "position:relative;width:400px;height:300px;overflow:hidden");
		doc.append(body, stage);
		let page = doc.create(Tag::Div);
		doc.set_style(page, page_css);
		doc.append(stage, page);
		doc.embed_web(page, "https://example.com/");
		(doc, stage, page)
	}

	/// `doc`'s layers and holes.
	fn derive(doc: &mut Document) -> (Vec<WebLayer>, Vec<WebHole>) {
		let (mut layers, mut holes) = (Vec::new(), Vec::new());
		doc.web_layers(&mut layers, &mut holes);
		(layers, holes)
	}

	#[test]
	fn a_page_mirrors_corners_clip_opacity_and_pointer_events() {
		let (mut doc, stage, page) = scene(
			"position:absolute;left:300px;top:200px;width:200px;height:150px;border-radius:0 0 12px \
			 12px;opacity:.5;pointer-events:none",
		);
		doc.set_style(stage, "position:relative;width:400px;height:300px;overflow:hidden;opacity:.5");
		let (layers, _) = derive(&mut doc);
		let layer = &layers[0];
		assert_eq!(layer.rect, Some([300.0, 200.0, 200.0, 150.0]));
		assert_eq!(layer.radius, [0.0, 0.0, 12.0, 12.0], "per corner");
		assert_eq!(layer.clip, Some([300.0, 200.0, 100.0, 100.0]), "the stage clips it");
		assert!((layer.alpha - 0.25).abs() < 1e-6, "own and ancestors' opacity multiply");
		assert!(!layer.interactive && !layer.wheel);
		doc.set_style(
			stage,
			"position:relative;width:400px;height:300px;pointer-events:-stencil-wheel",
		);
		doc.set_style(page, "position:absolute;width:100px;height:100px");
		let layer = derive(&mut doc).0.remove(0);
		assert!(!layer.interactive && layer.wheel, "the wheel alone stays with the page");
		doc.set_style(stage, "position:relative;width:400px;height:300px;pointer-events:none");
		doc.set_style(page, "position:absolute;width:100px;height:100px;pointer-events:auto");
		let layer = derive(&mut doc).0.remove(0);
		assert!(layer.interactive, "pointer-events inherits and can be turned back on");
		assert_eq!(layer.clip, None, "nothing clips it now");
		assert!(layer.scrollbars);
		doc.set_style(page, "position:absolute;width:100px;height:100px;scrollbar-width:none");
		assert!(!derive(&mut doc).0[0].scrollbars, "scrollbar-width:none hides the page's bars");
	}

	#[test]
	fn isolation_reaches_the_layer() {
		let (mut doc, _, page) = scene("width:100px;height:100px");
		assert!(!derive(&mut doc).0[0].isolated, "pages share the app's origin by default");
		doc.set_web_isolated(page, true);
		assert!(derive(&mut doc).0[0].isolated);
		doc.set_web_isolated(page, false);
		assert!(!derive(&mut doc).0[0].isolated);
	}

	#[test]
	fn a_running_animation_fades_the_page() {
		let (mut doc, _, page) = scene("width:100px;height:100px");
		doc.update(0.0);
		let fade = crate::anim::KeyframeSpec {
			offset: None,
			easing: None,
			props:  vec![(crate::css::Property::Opacity, String::from(".2"))],
		};
		doc.animate(page, vec![fade.clone(), fade], crate::anim::Timing {
			duration: 1000.0,
			..crate::anim::Timing::default()
		});
		doc.update(100.0);
		assert!((derive(&mut doc).0[0].alpha - 0.2).abs() < 1e-3);
	}

	#[test]
	fn holes_cut_only_where_they_float_above_and_overlap() {
		let (mut doc, stage, page) = scene("position:absolute;left:0;top:0;width:200px;height:200px");
		let hole = |doc: &mut Document, css: &str| {
			let node = doc.create(Tag::Div);
			doc.set_style(node, css);
			doc.set_attr(node, "data-web-hole", true);
			doc.append(stage, node);
			node
		};
		let over = hole(
			&mut doc,
			"position:absolute;left:150px;top:150px;width:100px;height:100px;border-radius:8px",
		);
		hole(&mut doc, "position:absolute;left:300px;top:0;width:50px;height:50px");
		let under = hole(&mut doc, "position:absolute;left:10px;top:10px;width:40px;height:40px");
		doc.set_style(
			under,
			"position:absolute;left:10px;top:10px;width:40px;height:40px;z-index:-1",
		);
		let (layers, holes) = derive(&mut doc);
		let cut = &holes[layers[0].holes.clone()];
		assert_eq!(cut.len(), 1, "the one beside it and the one under it do not cut");
		assert_eq!(cut[0].rect, [150.0, 150.0, 100.0, 100.0]);
		assert_eq!(cut[0].radius, [8.0; 4]);
		// Over the same paint order, the attribute alone decides.
		doc.remove_attr(over, "data-web-hole");
		assert!(derive(&mut doc).0[0].holes.is_empty(), "unmarked, it cuts nothing");
		doc.set_attr(over, "data-web-hole", true);
		assert_eq!(derive(&mut doc).0[0].holes.len(), 1, "marked again, it cuts");
		doc.set_style(page, "position:absolute;left:0;top:0;width:200px;height:200px;z-index:1");
		let (layers, _) = derive(&mut doc);
		assert!(layers[0].holes.is_empty(), "painting above them, nothing cuts it");
	}

	#[test]
	fn pages_stack_in_paint_order() {
		let (mut doc, stage, back) = scene("position:absolute;width:100px;height:100px;z-index:2");
		let front = doc.create(Tag::Div);
		doc.set_style(front, "position:absolute;width:100px;height:100px;z-index:1");
		doc.append(stage, front);
		doc.embed_web(front, "https://example.org/");
		let order = |doc: &mut Document| derive(doc).0.iter().map(|l| l.node).collect::<Vec<_>>();
		assert_eq!(order(&mut doc), [front, back], "z-index, not embedding order");
		doc.set_style(front, "position:absolute;width:100px;height:100px;z-index:3");
		assert_eq!(order(&mut doc), [back, front]);
		doc.set_web_hidden(back, true);
		let (layers, _) = derive(&mut doc);
		assert_eq!(layers[0].node, back, "hidden pages come first");
		assert_eq!(layers[0].rect, None);
	}

	#[test]
	fn an_offstage_page_stays_live_out_of_sight_only_while_its_element_does_not_show() {
		let (mut doc, _, page) = scene("position:absolute;width:300px;height:200px");
		doc.set_web_offstage(page, Some([1280.0, 800.0]));
		let shown = derive(&mut doc).0.remove(0);
		assert_eq!(shown.rect, Some([0.0, 0.0, 300.0, 200.0]), "shown, it is where it shows");
		assert_eq!((shown.offstage, shown.interactive, shown.alpha), (false, true, 1.0));
		doc.set_style(page, "display:none");
		let off = derive(&mut doc).0.remove(0);
		assert_eq!((off.rect, off.offstage, off.size), (None, true, [1280.0, 800.0]));
		assert_eq!((off.alpha, off.interactive, off.wheel), (0.0, false, false), "invisible, inert");
		doc.set_web_offstage(page, None);
		let hidden = derive(&mut doc).0.remove(0);
		assert!(!hidden.offstage && hidden.rect.is_none(), "without a size it hides");
	}

	#[test]
	fn a_uniform_scale_is_a_zoom_and_a_tilt_a_transform() {
		let (mut doc, _, page) = scene(
			"position:absolute;left:10px;top:20px;width:1280px;height:800px;transform-origin:0 \
			 0;transform:scale(.25)",
		);
		let layer = derive(&mut doc).0.remove(0);
		assert_eq!(layer.transform, None);
		assert!((layer.zoom - 0.25).abs() < 1e-6);
		assert_eq!(layer.size, [1280.0, 800.0], "the page keeps its layout size");
		assert_eq!(layer.rect, Some([10.0, 20.0, 320.0, 200.0]));
		doc.set_style(
			page,
			"position:absolute;width:400px;height:200px;transform:perspective(1400px) rotateY(-4deg)",
		);
		let layer = derive(&mut doc).0.remove(0);
		assert!(layer.transform.is_some());
		assert_eq!(layer.zoom, 1.0);
		doc.set_style(page, "position:absolute;width:400px;height:200px;transform:scale(.5, .25)");
		assert!(derive(&mut doc).0[0].transform.is_some(), "an uneven scale is no uniform zoom");
	}

	#[test]
	fn reports_update_the_slot_and_bubble_to_handlers() {
		let mut app = App { ui: Ui::new(), log: Vec::new() };
		let page = app.ui.create(Tag::Div);
		let body = app.ui.body();
		app.ui.append(body, page);
		app.ui.on(body, EventKind::WebView, |app: &mut App, ev| {
			app.log.extend(ev.web.clone());
		});
		let url = WebEvent::Url(String::from("https://example.com/next"));
		assert!(!Ui::web_event(&mut app, App::ui, page, url.clone()), "no web view yet");
		app.ui.embed_web(page, "https://example.com/");
		app.ui.take_web_requests(page);
		assert!(Ui::web_event(&mut app, App::ui, page, url.clone()));
		let title = WebEvent::Title(String::from("Next"));
		assert!(Ui::web_event(&mut app, App::ui, page, title.clone()));
		assert_eq!(app.log, [url, title]);
		let slot = app.ui.web_slot(page).expect("the slot");
		assert_eq!((slot.url.as_str(), slot.title.as_str()), ("https://example.com/next", "Next"));
		assert!(!app.ui.take_web_requests(page).load, "the page is already there");
	}
}
