//! Shared libraries loaded at run time (`dlopen`) and tables of their
//! functions, so the host starts without the web engines installed.

use std::ffi::{CStr, c_void};

/// A library loaded for the rest of the process (never closed: the engines
/// keep threads and callbacks into it).
#[derive(Clone, Copy, Debug)]
pub struct Library(*mut c_void);

impl Library {
	/// The first of `names` (sonames) that loads, else `None`.
	pub fn open(names: &[&CStr]) -> Option<Self> {
		names.iter().find_map(|name| {
			// SAFETY: a NUL-terminated soname; the result is checked.
			let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
			if handle.is_null() {
				tracing::debug!(library = ?name, error = %last_error(), "cannot load the library");
			} else {
				tracing::debug!(library = ?name, "library loaded");
			}
			(!handle.is_null()).then_some(Self(handle))
		})
	}

	/// The address of `name` in this library or the ones it depends on.
	pub fn symbol(self, name: &CStr) -> Option<*mut c_void> {
		// SAFETY: a live handle and a NUL-terminated name.
		let symbol = unsafe { libc::dlsym(self.0, name.as_ptr()) };
		(!symbol.is_null()).then_some(symbol)
	}
}

/// What the last failed `dlopen`/`dlsym` of this thread reported.
fn last_error() -> String {
	// SAFETY: null or a NUL-terminated message, valid until the next `dl*`
	// call of this thread, and copied before.
	let message = unsafe { libc::dlerror() };
	if message.is_null() {
		return String::new();
	}
	// SAFETY: as above, not null.
	unsafe { CStr::from_ptr(message) }
		.to_string_lossy()
		.into_owned()
}

// SAFETY: a `dlopen` handle may be used from any thread.
unsafe impl Send for Library {}
// SAFETY: as above.
unsafe impl Sync for Library {}

/// Declares a struct of C function pointers and its `load`, which looks
/// every one up by its field's name and fails naming the first missing.
macro_rules! api {
	(
		$(#[$meta:meta])*
		$vis:vis struct $name:ident {
			$(
				$(#[$field_meta:meta])*
				fn $field:ident($($arg:ty),* $(,)?) $(-> $ret:ty)?;
			)*
		}
	) => {
		$(#[$meta])*
		#[allow(
			non_snake_case,
			clippy::struct_field_names,
			reason = "fields are the C functions' names"
		)]
		$vis struct $name {
			$(
				$(#[$field_meta])*
				pub $field: unsafe extern "C" fn($($arg),*) $(-> $ret)?,
			)*
		}

		impl $name {
			/// Looks every function up in `lib`; the error names the first
			/// one missing.
			pub fn load(lib: $crate::linux::web::dl::Library) -> Result<Self, String> {
				Ok(Self {
					$(
						$field: {
							let name = concat!(stringify!($field), "\0");
							let cname = std::ffi::CStr::from_bytes_with_nul(name.as_bytes())
								.expect("a NUL-terminated literal");
							let symbol = lib
								.symbol(cname)
								.ok_or_else(|| format!("missing {}", stringify!($field)))?;
							// SAFETY: the symbol is the C function of this name,
							// whose signature the field declares.
							unsafe {
								std::mem::transmute::<
									*mut std::ffi::c_void,
									unsafe extern "C" fn($($arg),*) $(-> $ret)?,
								>(symbol)
							}
						},
					)*
				})
			}
		}
	};
}

pub(crate) use api;
