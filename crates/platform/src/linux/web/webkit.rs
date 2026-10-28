//! What both engines share: WPE WebKit and WebKitGTK export the same
//! `WebKitWebView` API under the same names, so one table ([`Api`], loaded
//! from whichever library the engine opened) and one wrapper ([`View`])
//! navigate, read and report a page for both. Only creating the view,
//! getting its frames and feeding it input differ ([`super::wpe`],
//! [`super::gtk`]).
//!
//! Page driving (`super::drive`) builds on this too:
//! `webkit_web_view_call_async_javascript_function`
//! (page or named script world), the user content manager's scripts and
//! `script-message-received` handlers have the same names in both
//! libraries, so they join [`Api`] and [`View`] once for both engines.

use std::ffi::{c_char, c_int, c_uint, c_void};

use super::{
	dl::api,
	glib::{self, AsyncReady, GError, GList, Glib},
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
		fn webkit_web_view_is_loading(*mut c_void) -> c_int;
		fn webkit_web_view_can_go_back(*mut c_void) -> c_int;
		fn webkit_web_view_can_go_forward(*mut c_void) -> c_int;
		fn webkit_web_view_get_back_forward_list(*mut c_void) -> *mut c_void;
		fn webkit_navigation_policy_decision_get_navigation_action(*mut c_void) -> *mut c_void;
		fn webkit_navigation_action_get_request(*mut c_void) -> *mut c_void;
		fn webkit_uri_request_get_uri(*mut c_void) -> *const c_char;
		fn webkit_policy_decision_ignore(*mut c_void);
		fn webkit_network_error_quark() -> u32;
		fn webkit_policy_error_quark() -> u32;
		fn webkit_web_view_call_async_javascript_function(*mut c_void, *const c_char, isize, *mut c_void, *const c_char, *const c_char, *mut c_void, AsyncReady, *mut c_void);
		fn webkit_web_view_call_async_javascript_function_finish(*mut c_void, *mut c_void, *mut *mut GError) -> *mut c_void;
		fn jsc_value_is_string(*mut c_void) -> c_int;
		fn jsc_value_to_string(*mut c_void) -> *mut c_char;
		fn webkit_web_view_get_user_content_manager(*mut c_void) -> *mut c_void;
		fn webkit_user_script_new(*const c_char, c_uint, c_uint, *const *const c_char, *const *const c_char) -> *mut c_void;
		fn webkit_user_script_new_for_world(*const c_char, c_uint, c_uint, *const c_char, *const *const c_char, *const *const c_char) -> *mut c_void;
		fn webkit_user_script_unref(*mut c_void);
		fn webkit_user_content_manager_add_script(*mut c_void, *mut c_void);
		fn webkit_user_content_manager_remove_script(*mut c_void, *mut c_void);
		fn webkit_user_content_manager_add_filter(*mut c_void, *mut c_void);
		fn webkit_user_content_manager_remove_filter(*mut c_void, *mut c_void);
		fn webkit_user_content_filter_store_new(*const c_char) -> *mut c_void;
		fn webkit_user_content_filter_store_save(*mut c_void, *const c_char, *mut c_void, *mut c_void, AsyncReady, *mut c_void);
		fn webkit_user_content_filter_store_save_finish(*mut c_void, *mut c_void, *mut *mut GError) -> *mut c_void;
		fn webkit_user_content_filter_unref(*mut c_void);
		fn webkit_web_view_execute_editing_command(*mut c_void, *const c_char);
		fn webkit_web_view_execute_editing_command_with_argument(*mut c_void, *const c_char, *const c_char);
		fn webkit_web_view_get_settings(*mut c_void) -> *mut c_void;
		fn webkit_settings_set_user_agent(*mut c_void, *const c_char);
		fn webkit_settings_set_enable_developer_extras(*mut c_void, c_int);
		fn webkit_script_dialog_get_dialog_type(*mut c_void) -> c_uint;
		fn webkit_script_dialog_get_message(*mut c_void) -> *const c_char;
		fn webkit_script_dialog_prompt_get_default_text(*mut c_void) -> *const c_char;
		fn webkit_script_dialog_confirm_set_confirmed(*mut c_void, c_int);
		fn webkit_script_dialog_prompt_set_text(*mut c_void, *const c_char);
		fn webkit_script_dialog_close(*mut c_void);
		fn webkit_script_dialog_ref(*mut c_void) -> *mut c_void;
		fn webkit_script_dialog_unref(*mut c_void);
		fn webkit_file_chooser_request_get_select_multiple(*mut c_void) -> c_int;
		fn webkit_file_chooser_request_select_files(*mut c_void, *const *const c_char);
		fn webkit_file_chooser_request_cancel(*mut c_void);
		fn webkit_download_get_web_view(*mut c_void) -> *mut c_void;
		fn webkit_download_get_request(*mut c_void) -> *mut c_void;
		fn webkit_download_set_destination(*mut c_void, *const c_char);
		fn webkit_download_cancel(*mut c_void);
		fn webkit_response_policy_decision_get_response(*mut c_void) -> *mut c_void;
		fn webkit_response_policy_decision_is_main_frame_main_resource(*mut c_void) -> c_int;
		fn webkit_response_policy_decision_is_mime_type_supported(*mut c_void) -> c_int;
		fn webkit_uri_response_get_uri(*mut c_void) -> *const c_char;
		fn webkit_uri_response_get_status_code(*mut c_void) -> c_uint;
		fn webkit_uri_response_get_mime_type(*mut c_void) -> *const c_char;
		fn webkit_uri_response_get_http_headers(*mut c_void) -> *mut c_void;
		fn soup_message_headers_foreach(*mut c_void, HeaderEach, *mut c_void);
		fn webkit_policy_decision_use(*mut c_void);
		fn webkit_policy_decision_download(*mut c_void);
		fn webkit_authentication_request_is_retry(*mut c_void) -> c_int;
		fn webkit_authentication_request_get_scheme(*mut c_void) -> c_uint;
		fn webkit_authentication_request_authenticate(*mut c_void, *mut c_void);
		fn webkit_credential_new(*const c_char, *const c_char, c_uint) -> *mut c_void;
		fn webkit_credential_free(*mut c_void);
		fn webkit_cookie_manager_get_all_cookies(*mut c_void, *mut c_void, AsyncReady, *mut c_void);
		fn webkit_cookie_manager_get_all_cookies_finish(*mut c_void, *mut c_void, *mut *mut GError) -> *mut GList;
		fn webkit_cookie_manager_add_cookie(*mut c_void, *mut c_void, *mut c_void, AsyncReady, *mut c_void);
		fn webkit_cookie_manager_add_cookie_finish(*mut c_void, *mut c_void, *mut *mut GError) -> c_int;
		fn webkit_cookie_manager_delete_cookie(*mut c_void, *mut c_void, *mut c_void, AsyncReady, *mut c_void);
		fn webkit_cookie_manager_delete_cookie_finish(*mut c_void, *mut c_void, *mut *mut GError) -> c_int;
		fn soup_cookie_new(*const c_char, *const c_char, *const c_char, *const c_char, c_int) -> *mut c_void;
		fn soup_cookie_free(*mut c_void);
		fn soup_cookie_get_name(*mut c_void) -> *const c_char;
		fn soup_cookie_get_value(*mut c_void) -> *const c_char;
		fn soup_cookie_get_domain(*mut c_void) -> *const c_char;
		fn soup_cookie_get_path(*mut c_void) -> *const c_char;
		fn soup_cookie_get_expires(*mut c_void) -> *mut c_void;
		fn soup_cookie_get_http_only(*mut c_void) -> c_int;
		fn soup_cookie_get_secure(*mut c_void) -> c_int;
		fn soup_cookie_get_same_site_policy(*mut c_void) -> c_uint;
		fn soup_cookie_set_expires(*mut c_void, *mut c_void);
		fn soup_cookie_set_http_only(*mut c_void, c_int);
		fn soup_cookie_set_secure(*mut c_void, c_int);
		fn soup_cookie_set_same_site_policy(*mut c_void, c_uint);
		fn webkit_website_data_manager_clear(*mut c_void, c_uint, i64, *mut c_void, AsyncReady, *mut c_void);
		fn webkit_website_data_manager_clear_finish(*mut c_void, *mut c_void, *mut *mut GError) -> c_int;
	}
}

/// Erases every entry of `types` (the engine's `WEBKIT_WEBSITE_DATA_ALL`)
/// that website data `manager` keeps, whenever it was made, then runs
/// `then` (also when it failed, which is logged).
pub fn clear_data(
	api: &'static Api,
	glib: &'static Glib,
	manager: *mut c_void,
	types: c_uint,
	then: impl FnOnce() + 'static,
) {
	let (callback, data) = glib::ready(move |manager, result| {
		let mut error: *mut GError = std::ptr::null_mut();
		// SAFETY: the call's manager and result.
		let cleared =
			unsafe { (api.webkit_website_data_manager_clear_finish)(manager, result, &raw mut error) };
		if cleared == 0 {
			// SAFETY: an error of ours (or null).
			let why = unsafe { glib::take_error(glib, error, "refused") };
			tracing::warn!(error = %why, "cannot erase website data");
		} else {
			tracing::debug!("website data erased");
		}
		then();
	});
	// SAFETY: a live manager; a timespan of 0 takes every entry, whenever
	// made; no cancellable; GIO calls `callback` once with `data`.
	unsafe {
		(api.webkit_website_data_manager_clear)(
			manager,
			types,
			0,
			std::ptr::null_mut(),
			callback,
			data,
		);
	}
}

/// `SoupMessageHeadersForeachFunc`: a header's name and value, the data.
pub type HeaderEach = unsafe extern "C" fn(*const c_char, *const c_char, *mut c_void);

/// `WEBKIT_LOAD_FINISHED`.
const LOAD_FINISHED: c_uint = 3;
/// `WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION`.
const NEW_WINDOW_ACTION: c_uint = 1;
/// `WEBKIT_NETWORK_ERROR_CANCELLED`.
const CANCELED: c_int = 302;
/// `WEBKIT_WEB_PROCESS_EXCEEDED_MEMORY_LIMIT`.
const EXCEEDED_MEMORY_LIMIT: c_uint = 1;
/// `WEBKIT_WEB_PROCESS_TERMINATED_BY_API`.
const TERMINATED_BY_API: c_uint = 2;

/// Answers, within [`COPY_WAIT_MS`], the plain text the page's next copy
/// or cut puts on its clipboard: what a handler that took it over set, else
/// the selection of the focused field or of the focused (same-origin) frame;
/// `null` when none comes, nothing is selected or the field is a password.
/// It listens where the copy reaches last, so it sees the page's handlers.
const WATCH_COPY: &str = r"let d = document;
while (d.activeElement && d.activeElement.contentDocument) d = d.activeElement.contentDocument;
const w = d.defaultView || window;
return await new Promise((done) => {
	const read = (e) => {
		if (e.defaultPrevented) return e.clipboardData ? e.clipboardData.getData('text/plain') : null;
		const a = d.activeElement;
		if (a && (a.tagName === 'TEXTAREA' || (a.tagName === 'INPUT' && a.selectionStart !== null))) {
			return a.type === 'password' ? null : a.value.slice(a.selectionStart, a.selectionEnd);
		}
		const s = d.getSelection();
		return s ? s.toString() : null;
	};
	let timer = 0;
	const on = (e) => finish(read(e));
	const finish = (text) => {
		w.removeEventListener('copy', on);
		w.removeEventListener('cut', on);
		clearTimeout(timer);
		done(text);
	};
	w.addEventListener('copy', on);
	w.addEventListener('cut', on);
	timer = setTimeout(() => finish(null), __WAIT__);
});";

/// How long [`WATCH_COPY`] waits for the copy (ms): the key behind it may
/// go through an input method first.
const COPY_WAIT_MS: u32 = 1000;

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
/// reporting its title, address, loading, failures, history, new-window
/// requests (which open nothing here) and the death of its web process.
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
	pub unsafe fn new(
		api: &'static Api,
		glib: &'static Glib,
		raw: *mut c_void,
		report: Report,
	) -> Self {
		let hooks = Box::into_raw(Box::new(Hooks { api, view: raw, report }));
		let data = hooks.cast::<c_void>();
		// SAFETY: a live view; each handler matches its signal's signature
		// and `data` lives until `Drop` disconnects them.
		unsafe {
			let notify: glib::Callback =
				std::mem::transmute(on_notify as unsafe extern "C" fn(_, _, _));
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
			let terminated: glib::Callback =
				std::mem::transmute(on_terminated as unsafe extern "C" fn(_, _, _));
			glib.connect(raw, c"web-process-terminated", terminated, data, None);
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

	/// Inserts `text` where the page edits, as if typed (WebKit's
	/// `InsertText`), without the engine's clipboard.
	pub fn insert_text(&self, text: &str) {
		let text = glib::c_string(text);
		// SAFETY: a live view; WebKit copies the command and text.
		unsafe {
			(self
				.api
				.webkit_web_view_execute_editing_command_with_argument)(
				self.raw,
				c"InsertText".as_ptr(),
				text.as_ptr(),
			);
		}
	}

	/// Calls `then` with the plain text the page's next copy or cut (within
	/// a second) puts on the engine's clipboard, `None` without one
	/// ([`WATCH_COPY`]). Ask before the key that copies goes in.
	pub fn watch_copy(&self, then: impl FnOnce(Option<String>) + 'static) {
		let (api, glib) = (self.api, self.glib);
		let (callback, data) = glib::ready(move |view, result| {
			let mut error: *mut GError = std::ptr::null_mut();
			// SAFETY: the call's view and result; the value and error are
			// ours to release.
			let text = unsafe {
				let value = (api.webkit_web_view_call_async_javascript_function_finish)(
					view,
					result,
					&raw mut error,
				);
				if value.is_null() {
					let why = glib::take_error(glib, error, "the script failed");
					tracing::debug!(error = %why, "cannot read a page's copy");
					None
				} else {
					let text = if (api.jsc_value_is_string)(value) != 0 {
						glib::take_text(glib, (api.jsc_value_to_string)(value))
					} else {
						None
					};
					glib.unref(value);
					text
				}
			};
			then(text);
		});
		let body = glib::c_string(&WATCH_COPY.replace("__WAIT__", &COPY_WAIT_MS.to_string()));
		let g = &glib.api;
		// SAFETY: a live view; the (empty) arguments dictionary is built,
		// sunk, read during the call and released; WebKit calls `callback`
		// once.
		unsafe {
			// WPE WebKit runs nothing with null arguments.
			let dict = (g.g_variant_dict_new)(std::ptr::null_mut());
			let arguments = (g.g_variant_ref_sink)((g.g_variant_dict_end)(dict));
			(g.g_variant_dict_unref)(dict);
			(api.webkit_web_view_call_async_javascript_function)(
				self.raw,
				body.as_ptr(),
				-1,
				arguments,
				std::ptr::null(),
				std::ptr::null(),
				std::ptr::null_mut(),
				callback,
				data,
			);
			(g.g_variant_unref)(arguments);
		}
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

/// `notify::title`, `notify::uri`, `notify::estimated-load-progress`. A
/// progress below 1 outside a load is no load starting but the reset that
/// follows a web process's death (after its `web-process-terminated`),
/// which would clear the failure that reported.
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
			"title" => WebViewEvent::Title(
				glib::text((api.webkit_web_view_get_title)(view)).unwrap_or_default(),
			),
			"uri" => match glib::text((api.webkit_web_view_get_uri)(view)) {
				Some(uri) if !uri.is_empty() => WebViewEvent::Url(uri),
				_ => return,
			},
			"estimated-load-progress" => {
				let progress = (api.webkit_web_view_get_estimated_load_progress)(view);
				if progress < 1.0 && (api.webkit_web_view_is_loading)(view) == 0 {
					return;
				}
				WebViewEvent::Progress(progress)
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

/// `load-failed`: the engine's message, unless the load was canceled (a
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
		let canceled =
			(*error).domain == (hooks.api.webkit_network_error_quark)() && (*error).code == CANCELED;
		if !canceled {
			tracing::debug!(code = (*error).code, "web page load failed");
			let message = glib::text((*error).message).unwrap_or_default();
			(hooks.report)(WebViewEvent::Failed(message));
		}
	}
	0
}

/// `web-process-terminated`: the page's web process crashed (a renderer
/// failing to start on the GPU, say) or went over its memory limit. Only
/// that process is gone: the view shows nothing more until a reload or
/// another load starts a new one, which WebKit leaves to the app (it does
/// not reload on its own), so the death is reported as a failure.
unsafe extern "C" fn on_terminated(_view: *mut c_void, reason: c_uint, data: *mut c_void) {
	let message = match reason {
		TERMINATED_BY_API => return,
		EXCEEDED_MEMORY_LIMIT => "The page's web process went over its memory limit",
		_ => "The page's web process crashed",
	};
	tracing::warn!(reason, "the web process of a page terminated");
	// SAFETY: GObject passes the data connected with the handler.
	let hooks = unsafe { &*data.cast::<Hooks>() };
	(hooks.report)(WebViewEvent::Failed(String::from(message)));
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
		tracing::debug!(has_uri = uri.is_some(), "new window request ignored");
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
