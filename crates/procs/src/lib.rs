//! UI-free process sampling engine for process manager views.
//!
//! A [`Sampler`] reads the machine's process table and totals on demand; each
//! [`Snapshot`] carries per-process CPU, memory, GPU and disk rates measured
//! against the previous sample. A [`Monitor`] runs a sampler on its own thread
//! at an interval, keeps the latest snapshot and wakes the front end after each
//! one.
//!
//! [`Vitals`] are the machine-wide figures alone (CPU, memory, GPU, home
//! volume, network rates, load; on macOS what memory holds and its pressure)
//! without the process table, so far cheaper to take; a [`VitalsMonitor`]
//! samples them on its own thread like [`Monitor`].
//!
//! GPU figures come from the platform's own accounting: the `IOAccelerator`
//! registry on macOS, DRM fdinfo on Linux, PDH GPU counters on Windows. Values
//! a platform cannot tell are `None`, never zero.
//!
//! Headless runs sample a synthetic table instead of the machine
//! ([`force_synthetic`], `STENCIL_PROCS_SOURCE=synthetic`): the same processes
//! every run, sampled only when a monitor starts or is asked to.
//!
//! The data types build on every target and serialize (serde), so a sample
//! taken on another machine can cross a wire; sampling exists only
//! where [`SUPPORTED`] is true (desktop macOS, Linux and Windows).
//!
//! ```no_run
//! # #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
//! # {
//! use std::time::Duration;
//!
//! use stencil_thread::Wake;
//!
//! let monitor = stencil_procs::Monitor::start(Duration::from_secs(1), Wake::Noop);
//! std::thread::sleep(Duration::from_millis(100));
//! if let Some(snapshot) = monitor.latest() {
//! 	let busiest = snapshot.procs.iter().max_by(|a, b| a.cpu.total_cmp(&b.cpu));
//! 	println!("{:?}", busiest.map(|p| &p.name));
//! }
//! # }
//! ```

use std::{path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize};

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod gpu;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod monitor;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod sampler;
#[cfg_attr(
	any(target_arch = "wasm32", target_os = "ios", target_os = "android"),
	expect(dead_code, reason = "no monitor samples the table on these targets")
)]
mod synthetic;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod threads;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod users;
mod vitals;
#[cfg(target_os = "macos")]
mod vm;

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub use monitor::Monitor;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub use sampler::Sampler;
pub use synthetic::{force_synthetic, is_synthetic, own_pid, synthetic};
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub use vitals::VitalsMonitor;
pub use vitals::{MemoryParts, Pressure, Tasks, Vitals};

/// Sends `signal` to process `pid` ([`stencil_sys::process::signal`]).
///
/// While [`synthetic`], a process the table shows ([`is_synthetic`]) is not
/// this machine's, so nothing is sent to it; any other pid is one the caller
/// knows from elsewhere (a program it started) and gets its signal.
///
/// # Errors
/// The system's refusal; [`std::io::ErrorKind::Unsupported`] for a process
/// of the synthetic table.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn signal(pid: u32, signal: stencil_sys::process::Signal) -> std::io::Result<()> {
	if synthetic() && is_synthetic(pid) {
		return Err(std::io::Error::new(
			std::io::ErrorKind::Unsupported,
			"the synthetic processes take no signals",
		));
	}
	stencil_sys::process::signal(pid, signal)
}

/// Whether this target can sample processes ([`Sampler`] and [`Monitor`]
/// exist).
pub const SUPPORTED: bool =
	cfg!(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")));

/// The most a group of processes could be given on this machine
/// ([`capacity`]; Tern's tab resource limits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capacity {
	/// Logical CPUs available to this process.
	pub cpus:   usize,
	/// Physical memory in bytes.
	pub memory: u64,
}

/// This machine's [`Capacity`].
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn capacity() -> Capacity {
	use sysinfo::{MemoryRefreshKind, RefreshKind, System};

	let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
	let sys = System::new_with_specifics(
		RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
	)
	.expect("sysinfo has a backend on every `SUPPORTED` platform");
	Capacity { cpus, memory: sys.total_memory() }
}

/// Scheduling state of a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
	/// On a CPU or ready to run.
	Running,
	/// Waiting for an event.
	Sleeping,
	/// Idle (Linux idle kernel threads, macOS processes being created).
	Idle,
	/// Stopped by a signal or a debugger.
	Stopped,
	/// Exited but not yet reaped by its parent.
	Zombie,
	/// Any other state (uninterruptible sleep, dead, unknown).
	Other,
}

/// One process in a [`Snapshot`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proc {
	/// Process id.
	pub pid:        u32,
	/// Parent process id, when it has one.
	pub parent:     Option<u32>,
	/// Short name (comm or the executable's file name).
	pub name:       String,
	/// Executable path, when readable.
	pub exe:        Option<PathBuf>,
	/// Current working directory, when readable.
	pub cwd:        Option<PathBuf>,
	/// Command line arguments; empty when not readable.
	pub cmd:        Vec<String>,
	/// Owning user's name; `None` when unknown.
	pub user:       Option<String>,
	/// Scheduling state.
	pub state:      State,
	/// Percent of one core since the previous sample (can exceed 100); 0 on its
	/// first sample.
	pub cpu:        f32,
	/// Resident memory in bytes.
	pub memory:     u64,
	/// Percent of the GPU since the previous sample; `None` where the platform
	/// can't tell for this process.
	pub gpu:        Option<f32>,
	/// Bytes of GPU memory attributed to the process, when the platform tells.
	pub gpu_memory: Option<u64>,
	/// Disk bytes read per second since the previous sample.
	pub disk_read:  u64,
	/// Disk bytes written per second since the previous sample.
	pub disk_write: u64,
	/// Thread count, when readable.
	pub threads:    Option<u32>,
	/// Start time in unix seconds.
	pub started:    u64,
}

/// Whole-machine figures in a [`Snapshot`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Totals {
	/// Machine CPU usage, 0..=100.
	pub cpu:          f32,
	/// Usage per logical core, 0..=100.
	pub cores:        Vec<f32>,
	/// Used physical memory in bytes.
	pub memory_used:  u64,
	/// Physical memory in bytes.
	pub memory_total: u64,
	/// Used swap in bytes.
	pub swap_used:    u64,
	/// Swap size in bytes.
	pub swap_total:   u64,
	/// GPU device utilization 0..=100, when known.
	pub gpu:          Option<f32>,
	/// Unix load averages over 1, 5 and 15 minutes; `None` on Windows or
	/// when the system doesn't report them.
	pub load:         Option<[f64; 3]>,
	/// Seconds since boot; 0 when the system doesn't report it.
	pub uptime:       u64,
}

/// One sample of the process table.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
	/// Sample number, 1, 2, 3… per [`Sampler`] or [`Monitor`].
	pub seq:    u64,
	/// Processes, unsorted.
	pub procs:  Vec<Proc>,
	/// Machine totals.
	pub totals: Totals,
	/// How long sampling took.
	pub took:   Duration,
}
