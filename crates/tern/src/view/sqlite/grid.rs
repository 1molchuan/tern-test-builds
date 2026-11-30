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
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, key: u128) -> Grid {
	let mut grid = Grid::mount(ui, parent, key);
	grid.set_policy(POLICY);
	grid
}

/// Grid `slot` of `area` in block `block` as one key: the block in the
/// high 64 bits (every bit of it: host tags and daemon id blocks fill
/// them), the area in the next 32, the slot in the low 32.
pub fn key(block: u64, area: GridArea, slot: u32) -> u128 {
	let area: u128 = match area {
		GridArea::Browse => 0,
		GridArea::Execute => 1,
		GridArea::Dialog => 2,
	};
	(u128::from(block) << 64) | (area << 32) | u128::from(slot)
}

/// The block, area and slot [`key`] packed.
pub const fn unkey(key: u128) -> (u64, GridArea, u32) {
	let area = match (key >> 32) as u32 {
		0 => GridArea::Browse,
		1 => GridArea::Execute,
		_ => GridArea::Dialog,
	};
	((key >> 64) as u64, area, key as u32)
}

impl GridHost for Tern {
	fn with_grid(&mut self, key: u128, f: &mut dyn FnMut(GridCtx<'_, Self>)) {
		match unkey(key) {
			(id, GridArea::Browse, slot) => browse::with_grid(self, id, slot, f),
			(id, GridArea::Execute, slot) => super::execute::with_grid(self, id, slot, f),
			(id, GridArea::Dialog, _) => super::dialogs::with_grid(self, id, f),
		}
	}

	fn grid_event(&mut self, key: u128, event: GridEvent) {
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
			// A block from a daemon past its 4096th id block (past 2^44).
			((0x1103 << 32) | 0x40, GridArea::Browse, 1),
			// A block on a remote host (its tag in the top byte).
			(u64::MAX, GridArea::Execute, u32::MAX),
		] {
			assert_eq!(unkey(key(block, area, slot)), (block, area, slot));
		}
		assert_ne!(key(1, GridArea::Browse, 0), key(1, GridArea::Execute, 0));
	}
}
