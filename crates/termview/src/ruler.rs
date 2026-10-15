//! A surface block's [`Ruler`]: where each child of the block's view (a
//! transcript's messages) sits, measured or estimated. The grid holds its
//! scroll position inside a block as a [`Spot`] on the ruler, a child and
//! how far into it, not as px into the block: those move whenever a child
//! above settles to its height (an estimate measured as the view mounts
//! it), the pane narrows or the view remounts its window, while the spot
//! stays on the content it shows.

use stencil_ui::NodeId;

/// Where each child of a surface block's view sits in the block, as the
/// view last laid them out ([`crate::Grid::set_ruler`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ruler {
	/// Where the first child starts (block px).
	pub top:      f32,
	/// The children, in order.
	pub children: Vec<Child>,
	/// A count its producer raises whenever the ruler changes, so
	/// [`crate::Grid::set_ruler`] takes an unchanged one at once; 0:
	/// compared by content.
	pub version:  u64,
}

/// One child of the view on a [`Ruler`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Child {
	/// Stable identity, unique within this ruler's producer. Never reuse it
	/// for a different child while a saved spot can still refer to it.
	pub id:       u64,
	/// The px it takes, its margins and the gap after it included.
	pub px:       f32,
	/// The part of `px` after its box: its bottom margin and the gap. A
	/// spot there is the next child's, as the content below it is.
	pub after:    f32,
	/// The layout it was last measured in (a count the view raises whenever
	/// its width or look changes, not when its content does); 0: estimated.
	pub measured: u32,
	/// The element that produced this measurement; absent for estimates or
	/// rulers without DOM anchors. Hosts ignore it once it is unmounted.
	pub element:  Option<NodeId>,
}

/// A place on a [`Ruler`]: a child and how far into it, or how far above
/// it inside the gap before it.
///
/// It stays on the same content as the children change height: those
/// above it carry it along, and its own child's new extent keeps the px
/// into it while the extent stays measured in the same layout (text
/// streamed in below the spot, a card opened), or scales them with it
/// otherwise (an estimate measured, the child rewrapped at a new width).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
	/// The child's index when captured; a lookup hint, not its identity.
	pub index: usize,
	/// How far into the child (px; negative above it).
	into:      f64,
	/// The child as the spot was taken.
	child:     Child,
}

impl Spot {
	/// The measured child the grid may anchor inside, while it stays mounted.
	pub(crate) const fn element(self) -> Option<NodeId> {
		self.child.element
	}
}

impl Ruler {
	/// The spot at block y `y`: on the first child whose box reaches below
	/// it; `None` above the first child or past the last.
	pub fn spot(&self, y: f64) -> Option<Spot> {
		let mut top = f64::from(self.top);
		if y < top {
			return None;
		}
		// Past a child's box: the next child that takes room has the spot.
		let mut after = None;
		for (index, &child) in self.children.iter().enumerate() {
			if child.px <= 0.0 {
				continue;
			}
			let end = top + f64::from(child.px);
			if after.is_some() || y < end - f64::from(child.after) {
				return Some(Spot { index, into: y - top, child });
			}
			if y < end {
				after = Some(Spot { index, into: y - top, child });
			}
			top = end;
		}
		after
	}

	/// Block y of `spot` with the children as they are now. A removed child
	/// falls back to the start of the child at its former index, or the end
	/// of the last remaining child. An empty ruler places nothing.
	pub fn y(&self, spot: Spot) -> Option<f64> {
		// The common height-only update keeps the index. Search identities
		// only after structural edits; Spot is refreshed after layout.
		let index = if self
			.children
			.get(spot.index)
			.is_some_and(|c| c.id == spot.child.id)
		{
			Some(spot.index)
		} else {
			self.children.iter().position(|c| c.id == spot.child.id)
		};
		let Some(index) = index else {
			if self.children.is_empty() {
				return None;
			}
			let before = spot.index.min(self.children.len());
			return Some(
				f64::from(self.top)
					+ self.children[..before]
						.iter()
						.map(|c| f64::from(c.px))
						.sum::<f64>(),
			);
		};
		let now = self.children[index];
		let above: f64 = self.children[..index].iter().map(|c| f64::from(c.px)).sum();
		let px = f64::from(now.px);
		let into = if spot.into < 0.0 {
			spot.into
		} else if now.measured != 0 && now.measured == spot.child.measured {
			spot.into.min(px)
		} else if spot.child.px > 0.0 {
			spot.into * px / f64::from(spot.child.px)
		} else {
			0.0
		};
		Some(f64::from(self.top) + above + into)
	}

	/// Block y where the next child taking room after the one at block y
	/// `y` starts (its top margin); `None` when none follows it or `y` is on
	/// no child.
	pub fn next_start(&self, y: f64) -> Option<f64> {
		let at = self.spot(y)?.index;
		let mut top = f64::from(self.top);
		for (index, child) in self.children.iter().enumerate() {
			if index > at && child.px > 0.0 {
				return Some(top);
			}
			top += f64::from(child.px);
		}
		None
	}

	/// Whether `now` (this ruler's children later) replaced what `spot`
	/// shows and everything after it with other children: the spot's child
	/// and every one below it are gone, and new ones came. A view showing
	/// another document in the block does that (omp viewing another agent's
	/// transcript), which leaves the spot nothing of its own to hold to.
	pub fn replaced_from(&self, now: &Self, spot: Spot) -> bool {
		let has = |r: &Self, id: u64| r.children.iter().any(|c| c.id == id);
		// The common case, every frame a view streams: the spot's child stays.
		if now
			.children
			.get(spot.index)
			.is_some_and(|c| c.id == spot.child.id)
			|| has(now, spot.child.id)
		{
			return false;
		}
		let Some(at) = self.children.iter().position(|c| c.id == spot.child.id) else {
			return false;
		};
		self.children[at..].iter().all(|c| !has(now, c.id))
			&& now.children.iter().any(|c| !has(self, c.id))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A child of `px` (10 of them after its box) measured in `layout`.
	const fn measured(px: f32, layout: u32) -> Child {
		Child { id: 1, px, after: 10.0, measured: layout, element: None }
	}

	/// A child of `px` (10 of them after its box) estimated.
	const fn guessed(px: f32) -> Child {
		Child { id: 3, px, after: 10.0, measured: 0, element: None }
	}

	/// Children of 100, 0 (hidden) and 300 px from y 10, the last guessed.
	fn ruler() -> Ruler {
		Ruler {
			top:      10.0,
			children: vec![measured(100.0, 1), Child { id: 2, ..measured(0.0, 1) }, guessed(300.0)],
			version:  0,
		}
	}

	#[test]
	fn spots_fall_on_the_first_box_reaching_below_them() {
		let r = ruler();
		let at = |y: f64| r.spot(y).map(|s| (s.index, s.into));
		assert_eq!(at(9.9), None, "above the first child");
		assert_eq!(at(10.0), Some((0, 0.0)));
		assert_eq!(at(99.0), Some((0, 89.0)));
		// The gap after a box goes to the next child taking room.
		assert_eq!(at(105.0), Some((2, -5.0)));
		assert_eq!(at(110.0), Some((2, 0.0)));
		// The last child keeps the gap after it.
		assert_eq!(at(405.0), Some((2, 295.0)));
		assert_eq!(at(410.0), None, "past the last child");
	}

	#[test]
	fn a_spot_rides_on_children_above_it_settling() {
		let mut r = ruler();
		let on_guess = r.spot(160.0).expect("on the guessed child");
		let in_gap = r.spot(105.0).expect("in the gap above it");
		r.children[0] = measured(40.0, 1);
		r.children[1] = Child { id: 2, ..measured(25.0, 1) };
		assert_eq!(r.y(on_guess), Some(10.0 + 65.0 + 50.0));
		assert_eq!(r.y(in_gap), Some(10.0 + 65.0 - 5.0));
	}

	#[test]
	fn its_own_child_scales_it_only_when_estimated_or_rewrapped() {
		let r = ruler();
		let on_guess = r.spot(160.0).expect("50 px into the guessed child");
		let on_measured = r.spot(60.0).expect("50 px into the first child");
		// The estimate measured: the same share of the child.
		let mut settled = r.clone();
		settled.children[2] = Child { id: 3, ..measured(30.0, 1) };
		assert_eq!(settled.y(on_guess), Some(110.0 + 5.0));
		// Text streamed in below the spot: the px into the child hold, and a
		// child that shrank past the spot ends it.
		let mut grown = r.clone();
		grown.children[0] = measured(180.0, 1);
		assert_eq!(grown.y(on_measured), Some(60.0));
		// Taken again on the grown child as text keeps streaming: still the
		// same px into it, not a share that slides down the message.
		let regrown = grown.spot(60.0).expect("50 px into the grown child");
		grown.children[0] = measured(900.0, 1);
		assert_eq!(grown.y(regrown), Some(60.0));
		grown.children[0] = measured(20.0, 1);
		assert_eq!(grown.y(on_measured), Some(30.0));
		// Rewrapped at a new width: the same share again.
		let mut rewrapped = r;
		rewrapped.children[0] = measured(200.0, 2);
		assert_eq!(rewrapped.y(on_measured), Some(110.0));
	}

	#[test]
	fn identity_survives_prepend_delete_and_reorder() {
		let mut r = ruler();
		let spot = r.spot(160.0).unwrap();
		let gap = r.spot(105.0).unwrap();
		r.children.insert(0, Child { id: 4, ..measured(70.0, 1) });
		assert_eq!(r.y(spot), Some(230.0));
		assert_eq!(r.y(gap), Some(175.0));
		r.children.remove(1);
		assert_eq!(r.y(spot), Some(130.0));
		r.children.swap(0, 2);
		assert_eq!(r.y(spot), Some(60.0));
		assert_eq!(r.y(gap), Some(5.0));
	}

	#[test]
	fn removal_uses_the_replacement_start_not_the_removed_childs_offset() {
		let mut r = ruler();
		let spot = r.spot(60.0).unwrap();
		r.children.remove(0);
		assert_eq!(r.y(spot), Some(10.0));
	}

	#[test]
	fn a_removed_child_falls_back_to_its_former_slot_or_the_end() {
		let mut r = ruler();
		let spot = r.spot(160.0).expect("on the last child");
		r.children.pop();
		assert_eq!(r.y(spot), Some(110.0));
		r.children.clear();
		assert_eq!(r.y(spot), None);
	}

	#[test]
	fn only_new_children_in_place_of_the_spots_and_all_below_replace_it() {
		let r = ruler();
		let spot = r.spot(60.0).expect("on the first child");
		let fresh = |id| Child { id, ..measured(50.0, 1) };
		// Another document: every child from the spot's on, swapped.
		let swapped = Ruler { children: vec![fresh(7), fresh(8)], ..r };
		assert!(r.replaced_from(&swapped, spot));
		// Children above the spot's stay (a header above a transcript).
		let below = r.spot(160.0).expect("on the last child");
		let mut under = r.clone();
		under.children[2] = fresh(9);
		assert!(r.replaced_from(&under, below));
		// The spot's child alone removed, or swapped with the next kept.
		let mut removed = r.clone();
		removed.children.remove(0);
		assert!(!r.replaced_from(&removed, spot));
		let mut one = r.clone();
		one.children[0] = fresh(9);
		assert!(!r.replaced_from(&one, spot), "the children after it stay");
		// All gone, nothing new: the content ended above it.
		let mut emptied = r.clone();
		emptied.children.clear();
		assert!(!r.replaced_from(&emptied, spot));
		// The spot's child stays.
		assert!(!r.replaced_from(&under, spot));
	}
}
