//! Opt-in timestamps shared by the synthetic host and its loopback viewer.
//! One append per record so processes never share a buffered writer.
use std::{
	fs::{File, OpenOptions},
	io::Write as _,
	path::Path,
	sync::LazyLock,
	time::{SystemTime, UNIX_EPOCH},
};

use parking_lot::Mutex;

static TRACE: LazyLock<Mutex<Option<File>>> = LazyLock::new(|| {
	Mutex::new(std::env::var_os("STENCIL_SCREEN_BENCH").map(|path| open(Path::new(&path))))
});

fn open(path: &Path) -> File {
	OpenOptions::new()
		.create(true)
		.append(true)
		.open(path)
		.expect("benchmark trace")
}

pub fn viewer(path: Option<&Path>) {
	*TRACE.lock() = path.map(open);
}

pub fn active() -> bool {
	TRACE.lock().is_some()
}

pub fn now() -> u64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.unwrap()
		.as_micros() as u64
}

pub fn mark(stage: &str, seq: u64, value: usize) {
	let at = now();
	if let Some(file) = TRACE.lock().as_mut() {
		file
			.write_all(format!("{at} {stage} {seq} {value}\n").as_bytes())
			.unwrap();
	}
}
