//! `RowPool::sync` allocates nothing when no slot element is created: a
//! counting global allocator over scroll steps and content refills.

use std::{
	alloc::{GlobalAlloc, Layout, System},
	cell::Cell,
};

use stencil_kit::{RowPool, RowView};
use stencil_ui::{NodeId, Tag, Ui};

/// Counts allocations made on threads that opted in.
struct Counting;

thread_local! {
	/// Whether this thread's allocations are counted.
	static COUNTING: Cell<bool> = const { Cell::new(false) };
	/// Allocations counted on this thread.
	static COUNT: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: forwards to the system allocator; the counters are thread-local
// `Cell`s with const initializers (no allocation, no reentrancy).
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		if COUNTING.with(Cell::get) {
			COUNT.with(|c| c.set(c.get() + 1));
		}
		// SAFETY: same contract as the caller's.
		unsafe { System.alloc(layout) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: `ptr` came from `alloc` above.
		unsafe { System.dealloc(ptr, layout) }
	}

	unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
		if COUNTING.with(Cell::get) {
			COUNT.with(|c| c.set(c.get() + 1));
		}
		// SAFETY: same contract as the caller's.
		unsafe { System.realloc(ptr, layout, new_size) }
	}
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Allocations `f` makes on this thread.
fn allocations<T>(f: impl FnOnce() -> T) -> (T, usize) {
	COUNT.with(|c| c.set(0));
	COUNTING.with(|c| c.set(true));
	let out = f();
	COUNTING.with(|c| c.set(false));
	(out, COUNT.with(Cell::get))
}

/// Toggles a class per fill, like an app writing only what changed.
struct View;

impl RowView<()> for View {
	type Slot = usize;

	fn create(&mut self, _: &mut Ui<()>, _: NodeId) -> usize {
		usize::MAX
	}

	fn fill(&mut self, ui: &mut Ui<()>, node: NodeId, slot: &mut usize, row: usize) {
		*slot = row;
		ui.toggle_class(node, "odd", row % 2 == 1);
	}
}

#[test]
fn sync_allocates_nothing_without_new_slots() {
	let mut ui = Ui::new();
	ui.set_viewport(240.0, 600.0, 1.0);
	let body = ui.body();
	let scroller = ui.create(Tag::Div);
	ui.set_style(scroller, "height:100vh;overflow:auto");
	ui.append(body, scroller);
	let mut pool = RowPool::new(&mut ui, scroller, 24.0, 6);
	pool.set_len(&mut ui, 500_000);
	ui.update(0.0);
	let mut view = View;
	let (_, created) = allocations(|| pool.sync(&mut ui, &mut view, false));
	assert!(created > 0, "creating the slots allocates (the counter counts)");
	// Warm up: every slot reassigned once (inline `top` and class storage).
	for step in 1..=4_u16 {
		ui.set_scroll(scroller, 0.0, f32::from(step) * 2_400.0);
		pool.sync(&mut ui, &mut view, false);
		ui.update(0.0);
	}
	let mut filled = 0;
	for step in 0..200_u16 {
		// 1 to 5 rows per step, some partial.
		let top = 24.0f32.mul_add(3.0 * f32::from(step), 10_000.0) + f32::from(step % 5);
		ui.set_scroll(scroller, 0.0, top);
		let (n, count) = allocations(|| pool.sync(&mut ui, &mut view, false));
		assert_eq!(count, 0, "step {step}: {count} allocations filling {n} slots");
		filled += n;
		ui.update(0.0);
	}
	assert!(filled >= 600, "the steps did refill slots ({filled})");
	let (n, count) = allocations(|| pool.sync(&mut ui, &mut view, true));
	assert_eq!(count, 0, "a full refill of {n} slots");
	// Pinning the cursor row and scrolling it out creates one element; the
	// steps after it allocate nothing.
	pool.pin(pool.visible().start.checked_add(1));
	ui.set_scroll(scroller, 0.0, 400_000.0);
	pool.sync(&mut ui, &mut view, false);
	ui.update(0.0);
	for step in 0..20_u16 {
		ui.set_scroll(scroller, 0.0, 24.0f32.mul_add(f32::from(step), 400_000.0));
		let (_, count) = allocations(|| pool.sync(&mut ui, &mut view, false));
		assert_eq!(count, 0, "pinned step {step}");
		ui.update(0.0);
	}
}
