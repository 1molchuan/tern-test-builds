//! Source-tagged window wakes; queue consumers stay on the window's thread.

use std::sync::{
	Arc,
	atomic::{AtomicU64, Ordering},
};

use stencil_thread::Wake;

/// Number of 64-bit words backing [`Woken`] and [`Sources`] (128 bits total).
const WORDS: usize = 2;

/// Maximum number of distinct [`Source`] variants supported by the bitset.
const CAPACITY: usize = WORDS * 64;

/// A producer whose queued news can wake the window.
#[derive(Clone, Copy)]
#[repr(u8)]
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
	/// Background scrollback search results. Keep new variants before `Find`
	/// (or update the capacity assertion below) so the guard covers every
	/// target.
	Find,
}

const _: () =
	assert!((Source::Find as usize) < CAPACITY, "woken::Source exceeds 128-bit Sources capacity");

impl Source {
	/// The word index and bit mask reserved for discriminant `index`.
	const fn slot_for(index: usize) -> (usize, u64) {
		(index / 64, 1u64 << (index % 64))
	}

	/// The word index and bit mask reserved for this producer.
	const fn slot(self) -> (usize, u64) {
		Self::slot_for(self as usize)
	}
}

/// Pending producers shared by their wake callbacks and the window.
#[derive(Clone)]
pub struct Woken {
	bits: Arc<[AtomicU64; WORDS]>,
	base: Wake,
}

impl Woken {
	/// Wraps a window wake, keeping pending bits when its callback is replaced.
	pub(crate) fn new(base: Wake, previous: Option<Self>) -> Self {
		let bits = previous.map_or_else(
			|| {
				let (word, bit) = Source::All.slot();
				Arc::new([
					AtomicU64::new(if word == 0 { bit } else { 0 }),
					AtomicU64::new(if word == 1 { bit } else { 0 }),
				])
			},
			|old| old.bits,
		);
		Self { bits, base }
	}

	/// Marks a producer before requesting the window's refresh.
	pub(crate) fn tagged(&self, source: Source) -> Wake {
		let bits = Arc::clone(&self.bits);
		let base = self.base.clone();
		let (word, bit) = source.slot();
		Wake::new(move || {
			bits[word].fetch_or(bit, Ordering::Release);
			base.wake();
		})
	}

	/// Marks queued news without signaling, for a batched daemon read.
	pub(crate) fn mark(&self, source: Source) {
		let (word, bit) = source.slot();
		self.bits[word].fetch_or(bit, Ordering::Release);
	}

	/// Signals a batch whose producers were already marked; nothing when
	/// none was (output that panes parsing in the background take, whose
	/// jobs wake the window themselves), as an unmarked refresh polls every
	/// producer.
	pub(crate) fn wake(&self) {
		if (self.bits[0].load(Ordering::Acquire) | self.bits[1].load(Ordering::Acquire)) != 0 {
			self.base.wake();
		}
	}

	/// Takes pending producers without erasing wakes arriving during the drain.
	pub(crate) fn take(&self) -> Sources {
		let lo = self.bits[0].swap(0, Ordering::Acquire);
		let hi = self.bits[1].swap(0, Ordering::Acquire);
		// A host refresh without a tagged producer must retain the full poll.
		if (lo | hi) == 0 {
			Sources::all()
		} else {
			Sources([lo, hi])
		}
	}
}

/// The producers observed together at the beginning of one refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sources([u64; WORDS]);

impl Sources {
	/// Selects every consumer for input, timers and untagged refreshes.
	pub(crate) const fn all() -> Self {
		Self::from_slot(Source::All.slot())
	}

	/// Whether this producer's consumer must drain its queued news.
	pub(crate) const fn has(self, source: Source) -> bool {
		self.has_slot(source.slot())
	}

	/// Builds a mask containing a single `(word, bit)` slot.
	const fn from_slot((word, bit): (usize, u64)) -> Self {
		let mut words = [0; WORDS];
		words[word] = bit;
		Self(words)
	}

	/// Whether `self` selects `Source::All` or the given `(word, bit)` slot.
	const fn has_slot(self, (word, bit): (usize, u64)) -> bool {
		let (all_word, all_bit) = Source::All.slot();
		(self.0[all_word] & all_bit) != 0 || (self.0[word] & bit) != 0
	}
}

#[cfg(test)]
mod tests {
	use std::sync::{
		Arc,
		atomic::{AtomicUsize, Ordering},
	};

	use super::*;

	fn counter_wake() -> (Wake, Arc<AtomicUsize>) {
		let hits = Arc::new(AtomicUsize::new(0));
		let count = Arc::clone(&hits);
		let wake = Wake::new(move || {
			count.fetch_add(1, Ordering::Relaxed);
		});
		(wake, hits)
	}

	#[test]
	fn new_and_empty_take_select_all_sources() {
		let (wake, _) = counter_wake();
		let woken = Woken::new(wake, None);
		let initial = woken.take();
		assert!(initial.has(Source::Files));
		assert!(initial.has(Source::Find));
		assert_eq!(initial, Sources::all());

		// An unmarked refresh falls back to Sources::all().
		let empty = woken.take();
		assert_eq!(empty, Sources::all());
		assert!(empty.has(Source::Session));
		assert!(empty.has(Source::Find));
	}

	#[test]
	fn mark_and_tagged_track_individual_sources() {
		let (wake, hits) = counter_wake();
		let woken = Woken::new(wake, None);
		let _ = woken.take();

		woken.wake();
		assert_eq!(hits.load(Ordering::Relaxed), 0);

		woken.mark(Source::Find);
		assert_eq!(hits.load(Ordering::Relaxed), 0);
		woken.wake();
		assert_eq!(hits.load(Ordering::Relaxed), 1);

		let taken = woken.take();
		assert!(taken.has(Source::Find));
		assert!(!taken.has(Source::Files));
		assert!(!taken.has(Source::Session));

		let tagged = woken.tagged(Source::Files);
		tagged.wake();
		assert_eq!(hits.load(Ordering::Relaxed), 2);
		let taken = woken.take();
		assert!(taken.has(Source::Files));
		assert!(!taken.has(Source::Find));
	}

	#[test]
	fn high_word_bits_round_trip_without_overflow() {
		assert_eq!(Source::slot_for(0), (0, 1));
		assert_eq!(Source::slot_for(63), (0, 1 << 63));
		assert_eq!(Source::slot_for(64), (1, 1));
		assert_eq!(Source::slot_for(127), (1, 1 << 63));

		let (wake, hits) = counter_wake();
		let woken = Woken::new(wake, None);
		let _ = woken.take();

		let (word, bit) = Source::slot_for(70);
		assert_eq!(word, 1);
		woken.bits[word].fetch_or(bit, Ordering::Release);
		woken.wake();
		assert_eq!(hits.load(Ordering::Relaxed), 1);

		let taken = woken.take();
		assert!(taken.has_slot(Source::slot_for(70)));
		assert!(!taken.has_slot(Source::slot_for(69)));
		assert!(!taken.has(Source::Files));
		assert!(Sources::all().has_slot(Source::slot_for(70)));
		assert!(Sources::all().has_slot(Source::slot_for(127)));
	}
}
