//! The parts of GLib and GObject the web engines need, and the default
//! `GMainContext` driven from the host's own poll loop: the loop asks the
//! context for its descriptors and deadline before it sleeps
//! ([`Glib::prepare`]) and dispatches what became ready after
//! ([`Glib::dispatch`]), so the engines' sources (their IPC with the web
//! processes, timers, GDK's own Wayland connection) run on the main thread
//! without a second loop.

use std::{
	cell::RefCell,
	ffi::{CStr, CString, c_char, c_int, c_uint, c_void},
};

use super::dl::{Library, api};

/// A `GCallback`: any handler, cast to the signal's signature by GObject.
pub type Callback = unsafe extern "C" fn();

/// `GDestroyNotify`.
pub type Destroy = unsafe extern "C" fn(*mut c_void);

/// `GError`.
#[repr(C)]
pub struct GError {
	/// Its domain quark.
	pub domain:  u32,
	/// The domain's code.
	pub code:    c_int,
	/// What went wrong.
	pub message: *const c_char,
}

api! {
	/// GLib and GObject functions.
	pub struct Api {
		fn g_main_context_default() -> *mut c_void;
		fn g_main_context_acquire(*mut c_void) -> c_int;
		fn g_main_context_prepare(*mut c_void, *mut c_int) -> c_int;
		fn g_main_context_query(*mut c_void, c_int, *mut c_int, *mut libc::pollfd, c_int) -> c_int;
		fn g_main_context_check(*mut c_void, c_int, *mut libc::pollfd, c_int) -> c_int;
		fn g_main_context_dispatch(*mut c_void);
		fn g_signal_connect_data(*mut c_void, *const c_char, Callback, *mut c_void, Option<Destroy>, c_uint) -> u64;
		fn g_signal_handlers_disconnect_matched(*mut c_void, c_uint, c_uint, u32, *mut c_void, *mut c_void, *mut c_void) -> c_uint;
		fn g_object_ref(*mut c_void) -> *mut c_void;
		fn g_object_unref(*mut c_void);
		fn g_object_ref_sink(*mut c_void) -> *mut c_void;
	}
}

/// `G_SIGNAL_MATCH_DATA`.
const MATCH_DATA: c_uint = 1 << 4;

/// The loaded GLib.
pub struct Glib {
	/// Its functions.
	pub api:     Api,
	/// The default main context (acquired by the main thread).
	context:     *mut c_void,
	/// Its descriptors for the current poll, and the priority it prepared.
	polled:      RefCell<(Vec<libc::pollfd>, c_int)>,
}

impl Glib {
	/// GLib through `lib` (an engine linking it), the default main context
	/// acquired for this (the main) thread.
	pub fn load(lib: Library) -> Result<Self, String> {
		let api = Api::load(lib)?;
		// SAFETY: the default context always exists; acquiring it on the
		// main thread makes this thread its owner.
		let context = unsafe { (api.g_main_context_default)() };
		// SAFETY: as above.
		unsafe { (api.g_main_context_acquire)(context) };
		Ok(Self { api, context, polled: RefCell::new((Vec::new(), 0)) })
	}

	/// Prepares the context for a poll: appends its descriptors to `fds`
	/// and returns the milliseconds it may sleep (`-1`: forever).
	pub fn prepare(&self, fds: &mut Vec<libc::pollfd>) -> c_int {
		let mut polled = self.polled.borrow_mut();
		let (own, priority) = &mut *polled;
		let mut timeout = -1;
		// SAFETY: the context is acquired by this thread; `own` has room
		// for the count `query` asks for (grown and asked again).
		unsafe {
			if (self.api.g_main_context_prepare)(self.context, priority) != 0 {
				timeout = 0;
			}
			let mut wait = -1;
			loop {
				let n = (self.api.g_main_context_query)(
					self.context,
					*priority,
					&mut wait,
					own.as_mut_ptr(),
					own.len() as c_int,
				) as usize;
				if n <= own.len() {
					own.truncate(n);
					break;
				}
				own.resize(n, libc::pollfd { fd: -1, events: 0, revents: 0 });
			}
			if timeout != 0 {
				timeout = wait;
			}
		}
		fds.extend_from_slice(own);
		timeout
	}

	/// Hands the context what the poll found on its descriptors (`fds`,
	/// in the order [`prepare`](Self::prepare) appended them) and runs
	/// whatever became ready.
	pub fn dispatch(&self, fds: &[libc::pollfd]) {
		let ready = {
			let mut polled = self.polled.borrow_mut();
			let (own, priority) = &mut *polled;
			for (own, polled) in own.iter_mut().zip(fds) {
				own.revents = polled.revents;
			}
			// SAFETY: the context is acquired; `own` holds what `query`
			// filled.
			unsafe {
				(self.api.g_main_context_check)(self.context, *priority, own.as_mut_ptr(), own.len() as c_int)
					!= 0
			}
		};
		if ready {
			// SAFETY: as above; callbacks may reenter `prepare` only through a
			// nested loop, which they do not run.
			unsafe { (self.api.g_main_context_dispatch)(self.context) };
		}
	}

	/// Connects `handler` to `instance`'s `signal`, passing `data`, which
	/// `destroy` frees when the handler goes.
	///
	/// # Safety
	/// `instance` is a live `GObject` with that signal; `handler` has the
	/// signal's signature; `data` lives until `destroy`.
	pub unsafe fn connect(
		&self,
		instance: *mut c_void,
		signal: &CStr,
		handler: Callback,
		data: *mut c_void,
		destroy: Option<Destroy>,
	) {
		// SAFETY: per the caller.
		unsafe { (self.api.g_signal_connect_data)(instance, signal.as_ptr(), handler, data, destroy, 0) };
	}

	/// Disconnects every handler of `instance` connected with `data`.
	///
	/// # Safety
	/// `instance` is a live `GObject`.
	pub unsafe fn disconnect_data(&self, instance: *mut c_void, data: *mut c_void) {
		// SAFETY: per the caller.
		unsafe {
			(self.api.g_signal_handlers_disconnect_matched)(
				instance,
				MATCH_DATA,
				0,
				0,
				std::ptr::null_mut(),
				std::ptr::null_mut(),
				data,
			);
		}
	}

	/// Releases a reference to `object`.
	///
	/// # Safety
	/// The caller owns one reference to the live `object`.
	pub unsafe fn unref(&self, object: *mut c_void) {
		// SAFETY: per the caller.
		unsafe { (self.api.g_object_unref)(object) };
	}
}

/// A C string as Rust text (`None` for null).
///
/// # Safety
/// `ptr` is null or NUL-terminated.
pub unsafe fn text(ptr: *const c_char) -> Option<String> {
	// SAFETY: per the caller.
	(!ptr.is_null()).then(|| unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned())
}

/// `text` as a C string, cut at an interior NUL.
pub fn c_string(text: &str) -> CString {
	let text = text.split('\0').next().unwrap_or_default();
	CString::new(text).unwrap_or_default()
}
