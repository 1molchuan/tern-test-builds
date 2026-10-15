//! Tern for Android: the NativeActivity loads this library and calls
//! [`android_main`] on a thread of its own, which runs Tern's window as
//! `tern` with no arguments does.
//!
//! An app has no `HOME`: Tern's directories (`~/.config/tern`,
//! `~/.local/state/tern`, …) go under the app's internal storage, its
//! temporary files under the app's cache. Standard output and error, which
//! Android discards, go to logcat under the tag `tern`.
#![cfg(target_os = "android")]

use std::{
	ffi::{CStr, CString},
	io::{BufRead, BufReader},
	os::fd::FromRawFd,
	path::Path,
};

use jni::{JavaVM, objects::JObject};
use stencil_platform::android::{self, AndroidApp};

/// The logcat tag of standard output and error.
const TAG: &CStr = c"tern";
/// `ANDROID_LOG_INFO`.
const LOG_INFO: libc::c_int = 4;

#[link(name = "log")]
unsafe extern "C" {
	/// liblog's `__android_log_write`: one line to logcat.
	fn __android_log_write(
		priority: libc::c_int,
		tag: *const libc::c_char,
		text: *const libc::c_char,
	) -> libc::c_int;
}

/// The activity's entry point: runs Tern in it.
#[unsafe(no_mangle)]
fn android_main(activity: AndroidApp) {
	log_to_logcat();
	if let Some(files) = activity.internal_data_path() {
		set_home(&files);
	}
	init_certificate_verifier(&activity).expect("initialize Android's certificate verifier");
	android::set_activity(activity);
	let _ = stencil_tern::view::world::main();
}

/// Gives HTTPS clients Android's trust manager and application class loader
/// before Tern starts networking on background threads.
fn init_certificate_verifier(app: &AndroidApp) -> Result<(), jni::errors::Error> {
	// SAFETY: the activity's VM pointer stays valid for the process.
	let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
	vm.attach_current_thread(|env| {
		// SAFETY: the glue owns this global reference for the activity's
		// lifetime; `JObject` borrows it without deleting it.
		let context = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
		rustls_platform_verifier::android::init_with_env(env, context)
	})
}

/// Points `HOME` at the app's internal storage `files` and `TMPDIR` at its
/// cache beside it.
fn set_home(files: &Path) {
	let cache = files.parent().map(|data| data.join("cache"));
	// SAFETY: no thread of this process reads the environment yet:
	// `android_main` runs before Tern starts any.
	unsafe {
		std::env::set_var("HOME", files);
		if let Some(cache) = cache {
			std::env::set_var("TMPDIR", cache);
		}
	}
}

/// Sends standard output and error to logcat, a line at a time, from a
/// thread reading the pipe they now write to.
fn log_to_logcat() {
	let mut ends = [0; 2];
	// SAFETY: `pipe` writes two descriptors through a valid pointer;
	// `dup2` replaces descriptors 1 and 2 with its write end.
	let piped = unsafe {
		libc::pipe(ends.as_mut_ptr()) == 0
			&& libc::dup2(ends[1], libc::STDOUT_FILENO) != -1
			&& libc::dup2(ends[1], libc::STDERR_FILENO) != -1
	};
	if !piped {
		return;
	}
	// SAFETY: the read end is a fresh descriptor only this reader owns.
	let reader = BufReader::new(unsafe { std::fs::File::from_raw_fd(ends[0]) });
	let spawned = std::thread::Builder::new()
		.name("logcat".into())
		.spawn(move || {
			for line in reader.lines().map_while(Result::ok) {
				if let Ok(text) = CString::new(line) {
					// SAFETY: both strings are NUL-terminated and outlive the call.
					unsafe { __android_log_write(LOG_INFO, TAG.as_ptr(), text.as_ptr()) };
				}
			}
		});
	drop(spawned);
}
