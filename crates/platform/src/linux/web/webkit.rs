//! What both engines share: WPE WebKit and WebKitGTK export the same
//! `WebKitWebView` API under the same names, so one table ([`Api`], loaded
//! from whichever library the engine opened) and one wrapper ([`View`])
//! navigate, read and report a page for both. Only creating the view,
//! getting its frames and feeding it input differ ([`super::wpe`],
//! [`super::gtk`]).
//!
//! Page driving builds on this too: `webkit_web_view_evaluate_javascript`
//! (page or named script world), the user content manager's scripts and
//! `script-message-received` handlers have the same names in both
//! libraries, so they join [`Api`] and [`View`] once for both engines.

use std::ffi::{c_char, c_int, c_uint, c_void};

use super::{
	dl::api,
	glib::{self, GError, Glib},
};
use crate::{WebNav, WebViewEvent};

api! {
	/// The `WebKitWebView` functions both engines export.
	pub struct Api {
		fn webkit_web_view_load_uri(*mut c_void, *const c_char);
		fn webkit_web_view_go_back(*mut c_void);
		fn webkit_web_view_go_forward(*mut c_void);
		fn webkit_web_view_reload(*mut c_void);
		fn webkit_web_view_stop_loading(*mut c_void);
		fn webkit_web_view_get_title(*mut c_void) -> *const c_char;
		fn webkit_web_view_get_uri(*mut c_void) -> *const c_char;
		fn webkit_web_view_get_estimated_load_progress(*mut c_void) -> f64;
		fn webkit_web_view_can_go_back(*mut c_void) -> c_int;
		fn webkit_web_view_can_go_forward(*mut c_void) -> c_int;
		fn webkit_web_view_get_back_forward_list(*mut c_void) -> *mut c_void;
		fn webkit_navigation_policy_decision_get_navigation_action(*mut c_void) -> *mut c_void;
		fn webkit_navigation_action_get_request(*mut c_void) -> *mut c_void;
		fn webkit_uri_request_get_uri(*mut c_void) -> *const c_char;
		fn webkit_policy_decision_ignore(*mut c_void);
		fn webkit_network_error_quark() -> u32;
	}
}

/// `WEBKIT_LOAD_FINISHED`.
const LOAD_FINISHED: c_uint = 3;
/// `WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION`.
const NEW_WINDOW_ACTION: c_uint = 1;
/// `WEBKIT_NETWORK_ERROR_CANCELLED`.
const CANCELLED: c_int = 302;

/// Where a view's page reports go.
pub type Report = Box<dyn Fn(WebViewEvent)>;

/// What a view's signal handlers need.
struct Hooks {
	/// The engine's functions.
	api:    &'static Api,
	/// The view (for its back-forward list's handler).
	view:   *mut c_void,
	/// Where events go.
	report: Report,
}

/// One `WebKitWebView` (a reference the wrapper owns) and the handlers
/// reporting its title, address, loading, failures, history and new-window
/// requests (which open nothing here).
pub struct View {
	/// The engine's functions.
	api:   &'static Api,
	/// GLib.
	glib:  &'static Glib,
	/// The view.
	raw:   *mut c_void,
	/// Its back-forward list (owned by the view).
	list:  *mut c_void,
	/// The handlers' data, freed once they are disconnected.
	hooks: *mut Hooks,
}

impl View {
	/// Wraps `raw` (a reference the caller hands over) and reports what its
	/// page does through `report`.
	///
	/// # Safety
	/// `raw` is a live `WebKitWebView` of the engine `api` was loaded from.
	pub unsafe fn new(api: &'static Api, glib: &'static Glib, raw: *mut c_void, report: Report) -> Self {
		let hooks = Box::into_raw(Box::new(Hooks { api, view: raw, report }));
		let data = hooks.cast::<c_void>();
		// SAFETY: a live view; each handler matches its signal's signature
		// and `data` lives until `Drop` disconnects them.
		unsafe {
			let notify: glib::Callback = std::mem::transmute(on_notify as unsafe extern "C" fn(_, _, _));
			glib.connect(raw, c"notify::title", notify, data, None);
			glib.connect(raw, c"notify::uri", notify, data, None);
			glib.connect(raw, c"notify::estimated-load-progress", notify, data, None);
			let changed: glib::Callback =
				std::mem::transmute(on_load_changed as unsafe extern "C" fn(_, _, _));
			glib.connect(raw, c"load-changed", changed, data, None);
			let failed: glib::Callback =
				std::mem::transmute(on_load_failed as unsafe extern "C" fn(_, _, _, _, _) -> _);
			glib.connect(raw, c"load-failed", failed, data, None);
			let policy: glib::Callback =
				std::mem::transmute(on_decide_policy as unsafe extern "C" fn(_, _, _, _) -> _);
			glib.connect(raw, c"decide-policy", policy, data, None);
		}
		// SAFETY: a live view owns its list.
		let list = unsafe { (api.webkit_web_view_get_back_forward_list)(raw) };
		if !list.is_null() {
			// SAFETY: as above, on the list.
			unsafe {
				let history: glib::Callback =
					std::mem::transmute(on_history as unsafe extern "C" fn(_, _, _, _));
				glib.connect(list, c"changed", history, data, None);
			}
		}
		Self { api, glib, raw, list, hooks }
	}

	/// The `WebKitWebView`.
	pub const fn raw(&self) -> *mut c_void {
		self.raw
	}

	/// Loads `url`.
	pub fn load(&self, url: &str) {
		let url = glib::c_string(url);
		// SAFETY: a live view; WebKit copies the address.
		unsafe { (self.api.webkit_web_view_load_uri)(self.raw, url.as_ptr()) };
	}

	/// Moves through history, reloads or stops.
	pub fn go(&self, nav: WebNav) {
		let call = match nav {
			WebNav::Back => self.api.webkit_web_view_go_back,
			WebNav::Forward => self.api.webkit_web_view_go_forward,
			WebNav::Reload => self.api.webkit_web_view_reload,
			WebNav::Stop => self.api.webkit_web_view_stop_loading,
		};
		// SAFETY: a live view.
		unsafe { call(self.raw) };
	}
}

impl Drop for View {
	fn drop(&mut self) {
		// SAFETY: the view (and the list it owns) are alive until the unref
		// below; with the handlers gone nothing reads `hooks`.
		unsafe {
			if !self.list.is_null() {
				self.glib.disconnect_data(self.list, self.hooks.cast());
			}
			self.glib.disconnect_data(self.raw, self.hooks.cast());
			drop(Box::from_raw(self.hooks));
			self.glib.unref(self.raw);
		}
	}
}

impl Hooks {
	/// The view's history state.
	unsafe fn history(&self, view: *mut c_void) -> WebViewEvent {
		// SAFETY: per the caller, a live view.
		unsafe {
			WebViewEvent::History {
				back:    (self.api.webkit_web_view_can_go_back)(view) != 0,
				forward: (self.api.webkit_web_view_can_go_forward)(view) != 0,
			}
		}
	}
}

/// `notify::title`, `notify::uri`, `notify::estimated-load-progress`.
unsafe extern "C" fn on_notify(view: *mut c_void, pspec: *mut c_void, data: *mut c_void) {
	/// `GParamSpec`'s head: its type instance, then its name.
	#[repr(C)]
	struct ParamSpec {
		/// `GTypeInstance`.
		instance: *mut c_void,
		/// The property's name.
		name:     *const c_char,
	}
	// SAFETY: GObject passes the live view, the property's spec and the
	// data connected with it.
	unsafe {
		let hooks = &*data.cast::<Hooks>();
		let name = glib::text((*pspec.cast::<ParamSpec>()).name).unwrap_or_default();
		let api = hooks.api;
		let event = match name.as_str() {
			"title" => {
				WebViewEvent::Title(glib::text((api.webkit_web_view_get_title)(view)).unwrap_or_default())
			},
			"uri" => match glib::text((api.webkit_web_view_get_uri)(view)) {
				Some(uri) if !uri.is_empty() => WebViewEvent::Url(uri),
				_ => return,
			},
			"estimated-load-progress" => {
				WebViewEvent::Progress((api.webkit_web_view_get_estimated_load_progress)(view))
			},
			_ => return,
		};
		(hooks.report)(event);
	}
}

/// `load-changed`: a finished load reports its progress and history.
unsafe extern "C" fn on_load_changed(view: *mut c_void, event: c_uint, data: *mut c_void) {
	if event != LOAD_FINISHED {
		return;
	}
	// SAFETY: GObject passes the live view and its handler's data.
	unsafe {
		let hooks = &*data.cast::<Hooks>();
		(hooks.report)(WebViewEvent::Progress(1.0));
		(hooks.report)(hooks.history(view));
	}
}

/// `load-failed`: the engine's message, unless the load was cancelled (a
/// new navigation, stop). The engine still shows its error page.
unsafe extern "C" fn on_load_failed(
	_view: *mut c_void,
	_event: c_uint,
	_uri: *const c_char,
	error: *mut GError,
	data: *mut c_void,
) -> c_int {
	// SAFETY: GObject passes the error (owned by the emitter) and the data.
	unsafe {
		let hooks = &*data.cast::<Hooks>();
		if error.is_null() {
			return 0;
		}
		let cancelled = (*error).domain == (hooks.api.webkit_network_error_quark)()
			&& (*error).code == CANCELLED;
		if !cancelled {
			let message = glib::text((*error).message).unwrap_or_default();
			(hooks.report)(WebViewEvent::Failed(message));
		}
	}
	0
}

/// `decide-policy`: a new-window request is reported and ignored.
unsafe extern "C" fn on_decide_policy(
	_view: *mut c_void,
	decision: *mut c_void,
	kind: c_uint,
	data: *mut c_void,
) -> c_int {
	if kind != NEW_WINDOW_ACTION {
		return 0;
	}
	// SAFETY: GObject passes a navigation decision for this kind, and the
	// data.
	unsafe {
		let hooks = &*data.cast::<Hooks>();
		let api = hooks.api;
		let action = (api.webkit_navigation_policy_decision_get_navigation_action)(decision);
		let request = if action.is_null() {
			std::ptr::null_mut()
		} else {
			(api.webkit_navigation_action_get_request)(action)
		};
		let uri = if request.is_null() {
			None
		} else {
			glib::text((api.webkit_uri_request_get_uri)(request))
		};
		(api.webkit_policy_decision_ignore)(decision);
		if let Some(uri) = uri {
			(hooks.report)(WebViewEvent::NewWindow(uri));
		}
	}
	1
}

/// The back-forward list's `changed`.
unsafe extern "C" fn on_history(
	_list: *mut c_void,
	_added: *mut c_void,
	_removed: *mut c_void,
	data: *mut c_void,
) {
	// SAFETY: GObject passes the data, whose view owns the list.
	unsafe {
		let hooks = &*data.cast::<Hooks>();
		(hooks.report)(hooks.history(hooks.view));
	}
}
