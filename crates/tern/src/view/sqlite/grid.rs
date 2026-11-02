//! Tern's side of the kit data grid ([`GridHost`]).
//!
//! Every SQLite grid —
//! a Browse Data tab's, the Execute SQL results', a dialog's preview — is
//! keyed by its block, its area and a slot within the area ([`key`]), and
//! routed to the area that owns it.

use stencil_kit::{
	Grid,
	grid::{GridCtx, GridEvent, GridHost, GridPolicy},
};
use stencil_ui::{NodeId, Ui};

use super::browse;
use crate::view::Tern;

/// The area owning a grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridArea {
	/// A Browse Data tab's grid (slot = the tab's uid).
	Browse,
	/// The Execute SQL results grid.
	Execute,
	/// A dialog's grid (the CSV import preview).
	Dialog,
}

/// DB4S's grid conventions: a table's first look caps each column at 300 px.
pub const POLICY: GridPolicy = GridPolicy { autofit_cap: Some(300.0) };

/// A grid under `parent` keyed `key` (see [`key`]), on [`POLICY`].
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, key: u64) -> Grid {
	let mut grid = Grid::mount(ui, parent, key);
	grid.set_policy(POLICY);
	grid
}

/// Bits of a key holding the slot.
const SLOT_BITS: u32 = 18;

/// Bits of a key holding the area.
const AREA_BITS: u32 = 2;

/// Grid `slot` of `area` in block `block` as one key: the block in the
/// high bits, the area, then the slot (`slot < 2^18`).
pub fn key(block: u64, area: GridArea, slot: u32) -> u64 {
	let area: u64 = match area {
		GridArea::Browse => 0,
		GridArea::Execute => 1,
		GridArea::Dialog => 2,
	};
	(block << (SLOT_BITS + AREA_BITS))
		| (area << SLOT_BITS)
		| (u64::from(slot) & ((1 << SLOT_BITS) - 1))
}

/// The block, area and slot [`key`] packed.
pub fn unkey(key: u64) -> (u64, GridArea, u32) {
	let area = match (key >> SLOT_BITS) & ((1 << AREA_BITS) - 1) {
		0 => GridArea::Browse,
		1 => GridArea::Execute,
		_ => GridArea::Dialog,
	};
	let slot = u32::try_from(key & ((1 << SLOT_BITS) - 1)).unwrap_or(0);
	(key >> (SLOT_BITS + AREA_BITS), area, slot)
}

impl GridHost for Tern {
	fn with_grid(&mut self, key: u64, f: &mut dyn FnMut(GridCtx<'_, Self>)) {
		match unkey(key) {
			(id, GridArea::Browse, slot) => browse::with_grid(self, id, slot, f),
			(id, GridArea::Execute, slot) => super::execute::with_grid(self, id, slot, f),
			(id, GridArea::Dialog, _) => super::dialogs::with_grid(self, id, f),
		}
	}

	fn grid_event(&mut self, key: u64, event: GridEvent) {
		match unkey(key) {
			(id, GridArea::Browse, slot) => browse::grid_event(self, id, slot, event),
			(id, GridArea::Execute, slot) => super::execute::grid_event(self, id, slot, event),
			(id, GridArea::Dialog, _) => super::dialogs::grid_event(self, id, event),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{GridArea, key, unkey};

	#[test]
	fn keys_round_trip() {
		for (block, area, slot) in [
			(1, GridArea::Browse, 0),
			(77, GridArea::Execute, 3),
			(5, GridArea::Dialog, 0),
			(u64::from(u32::MAX), GridArea::Browse, (1 << 18) - 1),
		] {
			assert_eq!(unkey(key(block, area, slot)), (block, area, slot));
		}
		assert_ne!(key(1, GridArea::Browse, 0), key(1, GridArea::Execute, 0));
	}
}
