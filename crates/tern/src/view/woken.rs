//! Source-tagged window wakes; queue consumers stay on the window's thread.

use std::sync::{
	Arc,
	atomic::{AtomicU64, Ordering},
};

use stencil_thread::Wake;

/// A producer whose queued news can wake the window.
#[derive(Clone, Copy)]
pub enum Source {
	/// A producer without a narrower polling contract.
	All,
	/// File service replies and document workers.
	Files,
	/// File tree engine listings, watches and operations.
	FileTree,
	/// Remote directory listings shared by browser pickers.
	Browse,
	/// Screen sharing frames and connection events.
	Screen,
	/// Repository objects, mutations and view workers.
	Git,
	/// Window open requests and their relayed replies.
	Open,
	/// Terminal path existence results.
	Termlinks,
	/// Process sampler replies.
	Procs,
	/// The widget bar's meters and usage reports.
	Widgets,
	/// SQLite engine replies and file watches.
	Sqlite,
	/// Notebook kernels and decoded images.
	Notebooks,
	/// Shell code block output.
	Runs,
	/// Canvas hub replies.
	Canvases,
	/// Profile recordings and reads.
	Profiles,
	/// Account avatar reads.
	#[cfg(not(target_arch = "wasm32"))]
	Picture,
	/// Pairing scanner replies.
	#[cfg(not(target_arch = "wasm32"))]
	Scan,
	/// Account and access changes.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	Account,
	/// Release checks and downloads.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	Update,
	/// The omp, ovnfs and ABKit managers' state.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	Managed,
	/// Cloud jobs and keepers.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	Cloud,
	/// Carly's agent and detached jobs.
	Carly,
	/// Process-wide window registry changes, applied during host sync.
	Windows,
	/// Window plugin VM work.
	Plugins,
	/// Browser-host font reads.
	#[cfg(target_arch = "wasm32")]
	WebFonts,
	/// Terminal output, prompts and session structure changes.
	Session,
	/// Directory picker listings.
	Picker,
	/// Palette path searches.
	Palette,
	/// Host installation and connection jobs.
	#[cfg(not(target_arch = "wasm32"))]
	Hosts,
	/// Cloud environment requests.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	CloudEnv,
	/// Mobile pairing requests.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	Pair,
	/// Session links' lookups in the daemon.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	SessionLinks,
	/// Upload and transfer progress and completion.
	#[cfg(not(target_arch = "wasm32"))]
	Upload,
	/// The push worker's grants, and a pushed notification's click to follow.
	#[cfg(not(target_arch = "wasm32"))]
	Push,
	/// Searches predicted for browser blocks' address fields.
	#[cfg(not(target_arch = "wasm32"))]
	Predictions,
	/// Preferences jobs whose results are applied by the common tail.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	Prefs,
}

impl Source {
	/// The pending bit reserved for this producer.
	const fn bit(self) -> u64 {
		1 << (self as u8)
	}
}

/// Pending producers shared by their wake callbacks and the window.
#[derive(Clone)]
pub struct Woken {
	bits: Arc<AtomicU64>,
	base: Wake,
}

impl Woken {
	/// Wraps a window wake, keeping pending bits when its callback is replaced.
	pub(crate) fn new(base: Wake, previous: Option<Self>) -> Self {
		let bits =
			previous.map_or_else(|| Arc::new(AtomicU64::new(Source::All.bit())), |old| old.bits);
		Self { bits, base }
	}

	/// Marks a producer before requesting the window's refresh.
	pub(crate) fn tagged(&self, source: Source) -> Wake {
		let bits = Arc::clone(&self.bits);
		let base = self.base.clone();
		Wake::new(move || {
			bits.fetch_or(source.bit(), Ordering::Release);
			base.wake();
		})
	}

	/// Marks queued news without signaling, for a batched daemon read.
	pub(crate) fn mark(&self, source: Source) {
		self.bits.fetch_or(source.bit(), Ordering::Release);
	}

	/// Signals a batch whose producers were already marked; nothing when
	/// none was (output that panes parsing in the background take, whose
	/// jobs wake the window themselves), as an unmarked refresh polls every
	/// producer.
	pub(crate) fn wake(&self) {
		if self.bits.load(Ordering::Acquire) != 0 {
			self.base.wake();
		}
	}

	/// Takes pending producers without erasing wakes arriving during the drain.
	pub(crate) fn take(&self) -> Sources {
		let bits = self.bits.swap(0, Ordering::Acquire);
		// A host refresh without a tagged producer must retain the full poll.
		if bits == 0 {
			Sources::all()
		} else {
			Sources(bits)
		}
	}
}

/// The producers observed together at the beginning of one refresh.
#[derive(Clone, Copy)]
pub struct Sources(u64);

impl Sources {
	/// Selects every consumer for input, timers and untagged refreshes.
	pub(crate) const fn all() -> Self {
		Self(Source::All.bit())
	}

	/// Whether this producer's consumer must drain its queued news.
	pub(crate) const fn has(self, source: Source) -> bool {
		self.0 & (Source::All.bit() | source.bit()) != 0
	}
}
