//! A tab's split tree: panes laid out by nested binary splits.
//!
//! A [`Node`] is a pane (leaf) or a [`Split`] of its area between two
//! children along an [`Axis`] at a ratio. Geometry is in fractions of the
//! tab's area ([`Rect`]), so the view positions panes in percentages and
//! only converts to pixels while a divider is dragged. Pane ids and split
//! ids come from one counter in the session, so they never collide.

mod pip;

pub use pip::{
	Corner, FOCUS_GROWTH, Home, MIN_SIZE, Pip, Removed, Side, dock, on_leaf_removed, owned, rebind,
	stack,
};

/// Which way a split divides its area.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Axis {
	/// Side by side (split right): the divider is vertical.
	Row,
	/// Stacked (split down): the divider is horizontal.
	Column,
}

/// A direction to move focus or a divider in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Dir {
	/// Towards the left edge.
	Left,
	/// Towards the right edge.
	Right,
	/// Towards the top edge.
	Up,
	/// Towards the bottom edge.
	Down,
}

impl Dir {
	/// The axis a move in this direction crosses.
	const fn axis(self) -> Axis {
		match self {
			Self::Left | Self::Right => Axis::Row,
			Self::Up | Self::Down => Axis::Column,
		}
	}

	/// Whether it points towards the end of its axis (right, down).
	const fn forward(self) -> bool {
		matches!(self, Self::Right | Self::Down)
	}
}

/// Where a moved pane lands, relative to the pane it is dropped on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
	/// Beside it on this side: the two share its area half and half.
	Edge(Dir),
	/// In its place; it takes the moved pane's.
	Swap,
	/// Floating over it as a picture in picture in this corner (the
	/// session's move; the tree itself never takes it).
	Float(Corner),
}

/// A rectangle in fractions (0–1) of the tab's area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
	/// Left edge.
	pub x: f32,
	/// Top edge.
	pub y: f32,
	/// Width.
	pub w: f32,
	/// Height.
	pub h: f32,
}

impl Rect {
	/// The whole area.
	pub const FULL: Self = Self { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };

	/// Splits along `axis` at `ratio`: the first and second part.
	fn cut(self, axis: Axis, ratio: f32) -> (Self, Self) {
		match axis {
			Axis::Row => {
				let w = self.w * ratio;
				(Self { w, ..self }, Self { x: self.x + w, w: self.w - w, ..self })
			},
			Axis::Column => {
				let h = self.h * ratio;
				(Self { h, ..self }, Self { y: self.y + h, h: self.h - h, ..self })
			},
		}
	}

	/// The centre.
	fn centre(self) -> (f32, f32) {
		(self.x + self.w / 2.0, self.y + self.h / 2.0)
	}
}

/// Smallest share a split gives either side.
pub const MIN_RATIO: f32 = 0.1;
/// Geometry tolerance when comparing edges.
const EPS: f32 = 1e-4;

/// Two children sharing an area.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Split {
	/// Stable id (the divider's key while dragging).
	pub id:    u64,
	/// How the area is divided.
	pub axis:  Axis,
	/// The first child's share, `MIN_RATIO..=1 - MIN_RATIO`.
	pub ratio: f32,
	/// Left or top child.
	pub a:     Box<Node>,
	/// Right or bottom child.
	pub b:     Box<Node>,
}

/// A pane or a split.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Node {
	/// A pane, by id.
	Leaf(u64),
	/// Two children.
	Split(Split),
}

/// A divider between a split's children.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Divider {
	/// The split it belongs to.
	pub split: u64,
	/// The split's axis (`Row`: a vertical line).
	pub axis:  Axis,
	/// The split's whole area (ratio drags map into it).
	pub area:  Rect,
}

impl Divider {
	/// The divider's position along its axis, in fractions of the tab.
	pub fn at(&self, ratio: f32) -> f32 {
		match self.axis {
			Axis::Row => self.area.x + self.area.w * ratio,
			Axis::Column => self.area.y + self.area.h * ratio,
		}
	}
}

impl Node {
	/// Pane ids in reading order (left to right, top to bottom).
	pub fn leaves(&self) -> Vec<u64> {
		let mut out = Vec::new();
		self.collect(&mut out);
		out
	}

	/// Appends the pane ids under this node to `out`.
	fn collect(&self, out: &mut Vec<u64>) {
		match self {
			Self::Leaf(id) => out.push(*id),
			Self::Split(s) => {
				s.a.collect(out);
				s.b.collect(out);
			},
		}
	}

	/// Renames every pane and split id under this node through `f` (ids
	/// travel to a remote host's daemon in its own namespace).
	pub fn map_ids(&mut self, f: impl Fn(u64) -> u64 + Copy) {
		match self {
			Self::Leaf(id) => *id = f(*id),
			Self::Split(s) => {
				s.id = f(s.id);
				s.a.map_ids(f);
				s.b.map_ids(f);
			},
		}
	}

	/// Whether pane `id` is under this node.
	pub fn contains(&self, id: u64) -> bool {
		match self {
			Self::Leaf(leaf) => *leaf == id,
			Self::Split(s) => s.a.contains(id) || s.b.contains(id),
		}
	}

	/// Splits pane `pane` along `axis` with `new` after it, as split
	/// `split`; false when `pane` is not in the tree.
	pub fn split(&mut self, pane: u64, new: u64, split: u64, axis: Axis) -> bool {
		match self {
			Self::Leaf(id) if *id == pane => {
				*self = Self::Split(Split {
					id: split,
					axis,
					ratio: 0.5,
					a: Box::new(Self::Leaf(pane)),
					b: Box::new(Self::Leaf(new)),
				});
				true
			},
			Self::Leaf(_) => false,
			Self::Split(s) => s.a.split(pane, new, split, axis) || s.b.split(pane, new, split, axis),
		}
	}

	/// Removes pane `pane`, its sibling taking the parent split's place;
	/// false when it is not in the tree or is the root itself (the caller
	/// closes the tab then).
	pub fn remove(&mut self, pane: u64) -> bool {
		let Self::Split(s) = self else {
			return false;
		};
		let keep = if *s.a == Self::Leaf(pane) {
			std::mem::replace(&mut *s.b, Self::Leaf(0))
		} else if *s.b == Self::Leaf(pane) {
			std::mem::replace(&mut *s.a, Self::Leaf(0))
		} else {
			return s.a.remove(pane) || s.b.remove(pane);
		};
		*self = keep;
		true
	}

	/// Every pane's rectangle within `area` and every divider, in reading
	/// order.
	pub fn layout(&self, area: Rect) -> (Vec<(u64, Rect)>, Vec<Divider>) {
		let mut panes = Vec::new();
		let mut dividers = Vec::new();
		self.place(area, &mut panes, &mut dividers);
		(panes, dividers)
	}

	/// [`Self::layout`] into `panes` and `dividers`.
	fn place(&self, area: Rect, panes: &mut Vec<(u64, Rect)>, dividers: &mut Vec<Divider>) {
		match self {
			Self::Leaf(id) => panes.push((*id, area)),
			Self::Split(s) => {
				let (a, b) = area.cut(s.axis, s.ratio);
				dividers.push(Divider { split: s.id, axis: s.axis, area });
				s.a.place(a, panes, dividers);
				s.b.place(b, panes, dividers);
			},
		}
	}

	/// Split `split`'s ratio.
	pub fn ratio(&self, split: u64) -> Option<f32> {
		match self {
			Self::Leaf(_) => None,
			Self::Split(s) if s.id == split => Some(s.ratio),
			Self::Split(s) => s.a.ratio(split).or_else(|| s.b.ratio(split)),
		}
	}

	/// Sets split `split`'s ratio (clamped); false when there is no such
	/// split.
	pub fn set_ratio(&mut self, split: u64, ratio: f32) -> bool {
		match self {
			Self::Leaf(_) => false,
			Self::Split(s) if s.id == split => {
				s.ratio = ratio.clamp(MIN_RATIO, 1.0 - MIN_RATIO);
				true
			},
			Self::Split(s) => s.a.set_ratio(split, ratio) || s.b.set_ratio(split, ratio),
		}
	}

	/// Moves the divider nearest to pane `pane` that `dir` crosses by
	/// `step` (a fraction of that split's area); false when no split on the
	/// pane's path runs that way.
	pub fn resize(&mut self, pane: u64, dir: Dir, step: f32) -> bool {
		let Some(split) = self.nearest_split(pane, dir.axis()) else {
			return false;
		};
		let ratio = self.ratio(split).unwrap_or(0.5);
		let delta = if dir.forward() { step } else { -step };
		self.set_ratio(split, ratio + delta)
	}

	/// The deepest split along `axis` on the path from here to pane `pane`.
	fn nearest_split(&self, pane: u64, axis: Axis) -> Option<u64> {
		let Self::Split(s) = self else {
			return None;
		};
		let child = if s.a.contains(pane) {
			&s.a
		} else if s.b.contains(pane) {
			&s.b
		} else {
			return None;
		};
		child
			.nearest_split(pane, axis)
			.or_else(|| (s.axis == axis).then_some(s.id))
	}

	/// Gives every pane in a run of same-axis splits an equal share.
	pub fn equalize(&mut self) {
		if let Self::Split(s) = self {
			let (a, b) = (s.a.weight(s.axis), s.b.weight(s.axis));
			#[expect(clippy::cast_precision_loss, reason = "pane counts are small")]
			let ratio = a as f32 / (a + b) as f32;
			s.ratio = ratio.clamp(MIN_RATIO, 1.0 - MIN_RATIO);
			s.a.equalize();
			s.b.equalize();
		}
	}

	/// How many equal shares this node takes along `axis`: the panes of a
	/// run of `axis` splits, else one.
	fn weight(&self, axis: Axis) -> usize {
		match self {
			Self::Split(s) if s.axis == axis => s.a.weight(axis) + s.b.weight(axis),
			_ => 1,
		}
	}

	/// The pane next to `from` in direction `dir`: of the panes whose edge
	/// touches `from`'s edge on that side, the one overlapping it most
	/// (on ties the nearest centre, then the first in reading order).
	pub fn neighbor(&self, from: u64, dir: Dir) -> Option<u64> {
		let (panes, _) = self.layout(Rect::FULL);
		let r = panes.iter().find(|(id, _)| *id == from)?.1;
		let touches = |o: Rect| match dir {
			Dir::Left => (o.x + o.w - r.x).abs() < EPS,
			Dir::Right => (r.x + r.w - o.x).abs() < EPS,
			Dir::Up => (o.y + o.h - r.y).abs() < EPS,
			Dir::Down => (r.y + r.h - o.y).abs() < EPS,
		};
		let overlap = |o: Rect| match dir.axis() {
			Axis::Row => (r.y + r.h).min(o.y + o.h) - r.y.max(o.y),
			Axis::Column => (r.x + r.w).min(o.x + o.w) - r.x.max(o.x),
		};
		let (cx, cy) = r.centre();
		let distance = |o: Rect| {
			let (ox, oy) = o.centre();
			(ox - cx).hypot(oy - cy)
		};
		// Reversed: `max_by` keeps the last of equal elements.
		panes
			.iter()
			.rev()
			.filter(|(id, o)| *id != from && touches(*o) && overlap(*o) > EPS)
			.max_by(|(_, a), (_, b)| {
				overlap(*a)
					.total_cmp(&overlap(*b))
					.then_with(|| distance(*b).total_cmp(&distance(*a)))
			})
			.map(|(id, _)| *id)
	}

	/// The pane `step` places after `from` in reading order, wrapping.
	pub fn cycle(&self, from: u64, step: isize) -> Option<u64> {
		let leaves = self.leaves();
		let at = leaves.iter().position(|&id| id == from)?;
		let n = leaves.len() as isize;
		Some(leaves[(at as isize + step).rem_euclid(n) as usize])
	}

	/// Puts pane `new` where pane `old` is; false when `old` is not in the
	/// tree.
	pub fn replace(&mut self, old: u64, new: u64) -> bool {
		match self {
			Self::Leaf(id) if *id == old => {
				*id = new;
				true
			},
			Self::Leaf(_) => false,
			Self::Split(s) => s.a.replace(old, new) || s.b.replace(old, new),
		}
	}

	/// Swaps panes `a` and `b`; false (untouched) unless both are in the
	/// tree and differ.
	pub fn swap(&mut self, a: u64, b: u64) -> bool {
		if a == b || !self.contains(a) || !self.contains(b) {
			return false;
		}
		// `a` takes a placeholder while `b` moves into its place.
		self.replace(a, u64::MAX) && self.replace(b, a) && self.replace(u64::MAX, b)
	}

	/// Splits pane `target` with pane `pane` on its `dir` side, half and
	/// half, as split `split`; false when `target` is not in the tree.
	pub fn insert(&mut self, target: u64, pane: u64, split: u64, dir: Dir) -> bool {
		match self {
			Self::Leaf(id) if *id == target => {
				let (a, b) = if dir.forward() {
					(target, pane)
				} else {
					(pane, target)
				};
				*self = Self::Split(Split {
					id:    split,
					axis:  dir.axis(),
					ratio: 0.5,
					a:     Box::new(Self::Leaf(a)),
					b:     Box::new(Self::Leaf(b)),
				});
				true
			},
			Self::Leaf(_) => false,
			Self::Split(s) => {
				s.a.insert(target, pane, split, dir) || s.b.insert(target, pane, split, dir)
			},
		}
	}

	/// Moves pane `pane` to `place` relative to pane `target` (an edge
	/// becomes split `split`); the split it leaves collapses into its other
	/// child. False, with the tree untouched, for a drop onto itself or when
	/// either pane is missing.
	pub fn move_pane(&mut self, pane: u64, target: u64, place: Place, split: u64) -> bool {
		if pane == target || !self.contains(pane) || !self.contains(target) {
			return false;
		}
		match place {
			Place::Swap => self.swap(pane, target),
			Place::Edge(dir) => self.remove(pane) && self.insert(target, pane, split, dir),
			Place::Float(_) => false,
		}
	}

	/// Moves pane `pane` to the whole tree's `dir` edge, the rest keeping
	/// the other half, as split `split`. False, untouched, when it is the
	/// only pane or already spans that edge.
	pub fn dock(&mut self, pane: u64, dir: Dir, split: u64) -> bool {
		let (panes, _) = self.layout(Rect::FULL);
		let Some(&(_, r)) = panes.iter().find(|(id, _)| *id == pane) else {
			return false;
		};
		let spans = match dir {
			Dir::Left => r.x < EPS && r.h > 1.0 - EPS,
			Dir::Right => r.x + r.w > 1.0 - EPS && r.h > 1.0 - EPS,
			Dir::Up => r.y < EPS && r.w > 1.0 - EPS,
			Dir::Down => r.y + r.h > 1.0 - EPS && r.w > 1.0 - EPS,
		};
		if panes.len() < 2 || spans || !self.remove(pane) {
			return false;
		}
		let rest = std::mem::replace(self, Self::Leaf(pane));
		let (a, b) = if dir.forward() {
			(rest, Self::Leaf(pane))
		} else {
			(Self::Leaf(pane), rest)
		};
		*self = Self::Split(Split {
			id:    split,
			axis:  dir.axis(),
			ratio: 0.5,
			a:     Box::new(a),
			b:     Box::new(b),
		});
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// 1 | (2 / 3): pane 1 left, 2 over 3 on the right.
	fn tree() -> Node {
		let mut root = Node::Leaf(1);
		assert!(root.split(1, 2, 10, Axis::Row));
		assert!(root.split(2, 3, 11, Axis::Column));
		root
	}

	#[test]
	fn splitting_places_the_new_pane_after_the_old_one() {
		let root = tree();
		assert_eq!(root.leaves(), [1, 2, 3]);
		let (panes, dividers) = root.layout(Rect::FULL);
		assert_eq!(panes[0], (1, Rect { x: 0.0, y: 0.0, w: 0.5, h: 1.0 }));
		assert_eq!(panes[1], (2, Rect { x: 0.5, y: 0.0, w: 0.5, h: 0.5 }));
		assert_eq!(panes[2], (3, Rect { x: 0.5, y: 0.5, w: 0.5, h: 0.5 }));
		assert_eq!(dividers.len(), 2);
		assert_eq!(dividers[1].at(0.5), 0.5);
		assert!(!tree().split(9, 4, 12, Axis::Row));
	}

	#[test]
	fn removing_a_pane_promotes_its_sibling() {
		let mut root = tree();
		assert!(root.remove(2));
		assert_eq!(root.leaves(), [1, 3]);
		assert!(root.remove(1));
		assert_eq!(root, Node::Leaf(3));
		// The root leaf is the caller's to close.
		assert!(!root.remove(3));
		assert!(!tree().remove(7));
	}

	#[test]
	fn neighbours_follow_the_geometry() {
		let root = tree();
		assert_eq!(root.neighbor(1, Dir::Right), Some(2));
		assert_eq!(root.neighbor(3, Dir::Left), Some(1));
		assert_eq!(root.neighbor(2, Dir::Down), Some(3));
		assert_eq!(root.neighbor(3, Dir::Up), Some(2));
		assert_eq!(root.neighbor(1, Dir::Left), None);
		assert_eq!(root.neighbor(2, Dir::Up), None);
	}

	#[test]
	fn neighbour_prefers_the_largest_overlap() {
		let mut root = tree();
		root.set_ratio(11, 0.8);
		// Pane 2 covers 80% of pane 1's right edge.
		assert_eq!(root.neighbor(1, Dir::Right), Some(2));
		root.set_ratio(11, 0.2);
		assert_eq!(root.neighbor(1, Dir::Right), Some(3));
	}

	#[test]
	fn resize_moves_the_nearest_divider_on_that_axis() {
		let mut root = tree();
		let near = |r: Option<f32>, want: f32| r.is_some_and(|r| (r - want).abs() < EPS);
		assert!(root.resize(3, Dir::Up, 0.1));
		assert!(near(root.ratio(11), 0.4));
		assert!(root.resize(3, Dir::Left, 0.1));
		assert!(near(root.ratio(10), 0.4));
		assert!(near(root.ratio(11), 0.4));
		// Clamped at the minimum share.
		assert!(root.resize(1, Dir::Left, 5.0));
		assert_eq!(root.ratio(10), Some(MIN_RATIO));
		assert!(!Node::Leaf(1).resize(1, Dir::Left, 0.1));
	}

	#[test]
	fn equalize_shares_runs_of_the_same_axis() {
		let mut root = tree();
		root.split(3, 4, 12, Axis::Row);
		root.split(1, 5, 13, Axis::Row);
		root.set_ratio(10, 0.9);
		root.equalize();
		// 1 | 5 | (2 / (3 | 4)): three columns at the top level.
		let (panes, _) = root.layout(Rect::FULL);
		let width = |id| {
			panes
				.iter()
				.find(|(p, _)| *p == id)
				.map(|(_, r)| r.w)
				.unwrap_or_default()
		};
		assert!((width(1) - 1.0 / 3.0).abs() < EPS);
		assert!((width(5) - 1.0 / 3.0).abs() < EPS);
		assert!((width(2) - 1.0 / 3.0).abs() < EPS);
		assert!((width(3) - 1.0 / 6.0).abs() < EPS);
	}

	#[test]
	fn moving_to_an_edge_splits_the_target_on_that_side() {
		let mut root = tree();
		assert!(root.move_pane(1, 3, Place::Edge(Dir::Down), 12));
		// 2 / (3 / 1): pane 1 takes the bottom half of pane 3's old area.
		assert_eq!(root.leaves(), [2, 3, 1]);
		let (panes, _) = root.layout(Rect::FULL);
		assert_eq!(panes[2], (1, Rect { x: 0.0, y: 0.75, w: 1.0, h: 0.25 }));
		let mut root = tree();
		assert!(root.move_pane(3, 1, Place::Edge(Dir::Left), 12));
		assert_eq!(root.leaves(), [3, 1, 2]);
	}

	#[test]
	fn swapping_trades_places_and_keeps_the_splits() {
		let mut root = tree();
		assert!(root.move_pane(1, 3, Place::Swap, 12));
		assert_eq!(root.leaves(), [3, 2, 1]);
		assert_eq!(root.ratio(10), Some(0.5));
		assert_eq!(root.ratio(11), Some(0.5));
		assert!(!root.swap(1, 9));
		assert_eq!(root.leaves(), [3, 2, 1]);
	}

	#[test]
	fn dropping_a_pane_onto_itself_changes_nothing() {
		let mut root = tree();
		for place in [Place::Swap, Place::Edge(Dir::Left), Place::Edge(Dir::Down)] {
			assert!(!root.move_pane(2, 2, place, 12));
			assert_eq!(root, tree());
		}
		assert!(!root.move_pane(2, 9, Place::Swap, 12));
		assert_eq!(root, tree());
	}

	#[test]
	fn moving_the_last_pane_of_a_split_collapses_it() {
		let mut root = tree();
		// Pane 3 leaves split 11 (2 / 3): pane 2 takes its whole area.
		assert!(root.move_pane(3, 1, Place::Edge(Dir::Right), 12));
		assert_eq!(root.ratio(11), None);
		assert_eq!(root.leaves(), [1, 3, 2]);
		let (panes, _) = root.layout(Rect::FULL);
		assert_eq!(panes[2], (2, Rect { x: 0.5, y: 0.0, w: 0.5, h: 1.0 }));
	}

	#[test]
	fn docking_moves_a_pane_to_the_tabs_edge_once() {
		let mut root = tree();
		assert!(root.dock(2, Dir::Down, 12));
		// (1 | 3) / 2.
		assert_eq!(root.leaves(), [1, 3, 2]);
		assert!(!root.dock(2, Dir::Down, 13));
		assert!(!Node::Leaf(1).dock(1, Dir::Left, 13));
	}

	#[test]
	fn cycling_wraps_in_reading_order() {
		let root = tree();
		assert_eq!(root.cycle(3, 1), Some(1));
		assert_eq!(root.cycle(1, -1), Some(3));
		assert_eq!(root.cycle(9, 1), None);
	}
}
