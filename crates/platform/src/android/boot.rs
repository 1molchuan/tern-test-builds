//! What an app's process lacks next to a desktop program's, made up for
//! before the app starts ([`init`](super::init)): a home directory, standard
//! output and error that go somewhere, and HTTPS clients that can reach the
//! system's trust store.

use std::{
	ffi::{CStr, CString},
	io::{BufRead, BufReader},
	os::fd::FromRawFd,
	path::Path,
};

use android_activity::AndroidApp;
use jni::{
	JavaVM, jni_sig, jni_str,
	objects::{JClass, JObject, JValue},
};
use stencil_thread::{Builder, Qos};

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

/// Points `HOME` at the app's internal storage `files` and `TMPDIR` at its
/// cache beside it.
///
/// # Safety
/// No other thread may read or write the environment meanwhile.
pub(super) unsafe fn set_home(files: &Path) {
	let cache = files.parent().map(|data| data.join("cache"));
	// SAFETY: the caller's.
	unsafe {
		std::env::set_var("HOME", files);
		if let Some(cache) = cache {
			std::env::set_var("TMPDIR", cache);
		}
	}
}

/// Gives HTTPS clients (`rustls-platform-verifier`) Android's trust manager
/// and the app's class loader.
pub(super) fn init_certificate_verifier(app: &AndroidApp) -> Result<(), jni::errors::Error> {
	// SAFETY: the activity's VM pointer stays valid for the process.
	let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
	vm.attach_current_thread(|env| {
		// SAFETY: the glue owns this global reference for the activity's
		// lifetime; `JObject` borrows it without deleting it.
		let context = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
		rustls_platform_verifier::android::init_with_env(env, context)
	})
}

/// Keeps Android's starting window until the first native buffer is queued.
/// Both calls run on the Java UI thread; neither blocks lifecycle callbacks.
pub(super) fn startup(app: &AndroidApp, presented: bool) {
	let activity = app.clone();
	app.run_on_java_main_thread(Box::new(move || {
		// SAFETY: the activity's VM stays valid for the process.
		let vm = unsafe { JavaVM::from_raw(activity.vm_as_ptr().cast()) };
		let result = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
			// SAFETY: borrow the glue's global reference without deleting it.
			let activity = unsafe { JObject::from_raw(env, activity.activity_as_ptr().cast()) };
			let loader = env
				.call_method(
					&activity,
					jni_str!("getClassLoader"),
					jni_sig!("()Ljava/lang/ClassLoader;"),
					&[],
				)?
				.l()?;
			let name = env.new_string("so.stencil.platform.Startup")?;
			let class = env
				.call_method(
					&loader,
					jni_str!("loadClass"),
					jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"),
					&[JValue::Object(&name)],
				)?
				.l()?;
			let class = env.cast_local::<JClass>(class)?;
			let method = if presented {
				jni_str!("presented")
			} else {
				jni_str!("install")
			};
			env.call_static_method(&class, method, jni_sig!("(Landroid/app/Activity;)V"), &[
				JValue::Object(&activity),
			])?;
			Ok(())
		});
		if let Err(error) = result {
			tracing::error!(%error, presented, "cannot update Android startup gate");
		}
	}));
}

/// Sends standard output and error to logcat under `tag`, a line at a time,
/// from a thread reading the pipe they now write to.
pub(super) fn log_to_logcat(tag: &'static CStr) {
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
	let spawned = Builder::new("logcat", Qos::Background).spawn(move || {
		for line in reader.lines().map_while(Result::ok) {
			if let Ok(text) = CString::new(line) {
				// SAFETY: both strings are NUL-terminated and outlive the call.
				unsafe { __android_log_write(LOG_INFO, tag.as_ptr(), text.as_ptr()) };
			}
		}
	});
	drop(spawned);
}
