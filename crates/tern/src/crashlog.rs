//! Windows: where a Tern that stops says why.
//!
//! `tern.exe` is a GUI-subsystem program, so a panic's message goes to a
//! standard error nobody has, and a launch that panics before its window
//! opens just ends (exit code 101; a panic in a window procedure cannot
//! unwind and aborts the process instead). [`install`] makes every panic of
//! the process append an entry to `crash.log` in the state directory
//! (`%LOCALAPPDATA%\Tern`), with the build, the thread, the message and a
//! backtrace with the executable's base address (a stripped build shows
//! addresses only). A window launch also says so in a message box when it
//! is the main thread that panicked, which no panic survives.

use std::{
	backtrace::Backtrace,
	fs::{self, OpenOptions},
	io::{self, Write as _},
	panic::PanicHookInfo,
	path::{Path, PathBuf},
};

use stencil_platform::user::Env;

/// The log's name in the state directory.
const FILE: &str = "crash.log";

/// The log starts over once it holds more than this many bytes: the newest
/// crashes are the ones reported.
const CAP: u64 = 512 << 10;

/// Where [`install`]'s entries go (`None` without a state directory).
pub fn path() -> Option<PathBuf> {
	Env::current().state_dir("Tern").map(|dir| dir.join(FILE))
}

/// Makes every panic of this process append an entry to [`path`].
///
/// With `window` (a window launch, not the daemon or a command line) the
/// main thread's panic also shows in a message box, since nothing else tells
/// the user why no window opened.
pub fn install(window: bool) {
	let previous = std::panic::take_hook();
	std::panic::set_hook(Box::new(move |info| {
		let logged = path().filter(|path| append(path, &entry(info)).is_ok());
		previous(info);
		if window && std::thread::current().name() == Some("main") {
			let report = logged
				.map(|path| format!("\n\nThe details were written to {}.", path.display()))
				.unwrap_or_default();
			let message = format!("Tern stopped unexpectedly: {info}{report}");
			// On a thread of its own: the box's message loop would run this
			// thread's window procedure, which the panic may have interrupted
			// with the window's state borrowed.
			let shown = std::thread::Builder::new()
				.name(String::from("tern-crash-box"))
				.spawn(move || stencil_platform::console::alert("Tern", &message));
			if let Ok(shown) = shown {
				let _ = shown.join();
			}
		}
	}));
}

/// One log entry for `info`: a header naming the build and the process,
/// then the panic and the backtrace.
fn entry(info: &PanicHookInfo<'_>) -> String {
	let thread = std::thread::current();
	let role = std::env::args()
		.nth(1)
		.unwrap_or_else(|| String::from("window"));
	format!(
		"[{time}] tern {version} ({commit}) pid {pid} ({role}) image base {base:#x}\nthread \
		 '{thread}' {info}\n{backtrace:#}\n\n",
		time = jiff::Timestamp::now(),
		version = crate::VERSION,
		commit = crate::commit().unwrap_or("development"),
		pid = std::process::id(),
		base = image_base(),
		thread = thread.name().unwrap_or("<unnamed>"),
		backtrace = Backtrace::force_capture(),
	)
}

/// Where the executable is loaded: with it, a backtrace's addresses resolve
/// against the symbols of the same build.
fn image_base() -> usize {
	use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

	// SAFETY: a null name is the executable's own module.
	unsafe { GetModuleHandleW(std::ptr::null()) as usize }
}

/// Appends `entry` to the log at `path`, creating it and its directory.
fn append(path: &Path, entry: &str) -> io::Result<()> {
	if let Some(dir) = path.parent() {
		fs::create_dir_all(dir)?;
	}
	if fs::metadata(path).is_ok_and(|meta| meta.len() > CAP) {
		let _ = fs::remove_file(path);
	}
	let mut file = OpenOptions::new().create(true).append(true).open(path)?;
	file.write_all(entry.as_bytes())
}
