//! The synthetic recorder: while process monitors sample the synthetic
//! process table ([`stencil_procs::synthetic`], headless runs) the processes
//! shown are not this machine's, so a recording samples nothing real. It
//! samples until it is stopped or its duration runs out, then writes the
//! same profile every time: Tern's main thread drawing frames, its render
//! thread, its process sampler and an idle runtime worker.

use std::time::{Duration, Instant};

use super::{Error, Meta, folded::Folder, record::Job};

/// How often a waiting recording checks whether it was stopped.
const STEP: Duration = Duration::from_millis(10);

/// The frames every main-thread stack starts with.
const MAIN: &[(&str, &str)] = &[
	("start", "dyld"),
	("main", "tern"),
	("std::rt::lang_start_internal", "tern"),
	("tern::main", "tern"),
	("stencil_window::app::run", "tern"),
];

/// The frames every other thread's stack starts with.
const SPAWNED: &[(&str, &str)] = &[
	("thread_start", "libsystem_pthread.dylib"),
	("_pthread_start", "libsystem_pthread.dylib"),
	("stencil_thread::Builder::spawn::{{closure}}", "tern"),
];

/// A stack's frames: function and binary of each.
type Frames = &'static [(&'static str, &'static str)];

/// The stacks: thread, whether it starts as [`MAIN`] (else [`SPAWNED`]), the
/// frames after that (name, binary) and the samples (one per ms) that caught
/// it.
#[rustfmt::skip]
const STACKS: &[(&str, bool, Frames, u64)] = &[
	("main", true, &[("stencil_window::app::App::frame", "tern"), ("stencil_ui::layout::compute", "tern"), ("stencil_layout::flex::place", "tern")], 412),
	("main", true, &[("stencil_window::app::App::frame", "tern"), ("stencil_ui::layout::compute", "tern"), ("stencil_ui::text::shape", "tern")], 238),
	("main", true, &[("stencil_window::app::App::frame", "tern"), ("stencil_ui::paint::emit", "tern"), ("stencil_ui::paint::emit::glyphs", "tern")], 286),
	("main", true, &[("stencil_window::app::App::frame", "tern"), ("stencil_tern::view::Tern::tick", "tern"), ("stencil_tern::view::procs::sync", "tern"), ("stencil_tern::view::procs::table::arrange", "tern")], 174),
	("main", true, &[("stencil_window::app::App::frame", "tern"), ("stencil_tern::view::Tern::tick", "tern"), ("stencil_tern::view::procs::sync", "tern"), ("stencil_tern::view::procs::sync_meters", "tern")], 96),
	("main", true, &[("stencil_window::app::App::frame", "tern"), ("stencil_tern::view::Tern::tick", "tern"), ("stencil_tern::view::terminal::draw", "tern"), ("stencil_term::grid::Grid::rows", "tern")], 220),
	("main", true, &[("stencil_window::app::App::wait", "tern"), ("CFRunLoopRunSpecific", "CoreFoundation"), ("mach_msg2_trap", "libsystem_kernel.dylib")], 574),
	("tern-render", false, &[("stencil_gpu::renderer::Renderer::run", "tern"), ("stencil_gpu::renderer::Renderer::encode", "tern"), ("stencil_gpu::batch::Batch::push", "tern")], 210),
	("tern-render", false, &[("stencil_gpu::renderer::Renderer::run", "tern"), ("stencil_gpu::renderer::Renderer::submit", "tern"), ("wgpu_core::device::queue::Queue::submit", "tern")], 380),
	("tern-render", false, &[("stencil_gpu::renderer::Renderer::run", "tern"), ("parking_lot::condvar::Condvar::wait", "tern"), ("psynch_cvwait", "libsystem_kernel.dylib")], 1410),
	("procs", false, &[("stencil_procs::monitor::run", "tern"), ("stencil_procs::sampler::Sampler::sample", "tern"), ("sysinfo::System::refresh_processes_specifics", "tern")], 90),
	("procs", false, &[("stencil_procs::monitor::run", "tern"), ("parking_lot::condvar::Condvar::wait_until", "tern"), ("psynch_cvwait", "libsystem_kernel.dylib")], 1910),
	("tokio-runtime-worker", false, &[("tokio::runtime::scheduler::multi_thread::worker::run", "tern"), ("tokio::runtime::driver::Driver::park", "tern"), ("kevent", "libsystem_kernel.dylib")], 2000),
];

/// Waits until `job` is stopped or its duration ran out, then writes the
/// synthetic profile to `job.out`.
pub(super) fn record(job: &Job) -> Result<(), Error> {
	if let Some(dir) = job.out.parent() {
		std::fs::create_dir_all(dir)
			.map_err(|err| Error::Failed(format!("{}: {err}", dir.display())))?;
	}
	let _ = job.sleep_until(Instant::now() + job.duration, STEP);
	let mut folder = Folder::new();
	let mut main = 0;
	for &(thread, on_main, frames, samples) in STACKS {
		let base = if on_main { MAIN } else { SPAWNED };
		folder.add(
			thread,
			base
				.iter()
				.chain(frames)
				.map(|&(name, module)| (name, Some(module))),
			samples,
		);
		if on_main {
			main += samples;
		}
	}
	let meta = Meta {
		process: String::from("tern"),
		pid: job.pid,
		path: Some(String::from("/Applications/Tern.app/Contents/MacOS/tern")),
		tool: String::from("synthetic"),
		interval_us: 1000,
		duration_ms: main,
		..Meta::default()
	};
	folder.write(&job.out, &meta).map_err(Error::from)
}
