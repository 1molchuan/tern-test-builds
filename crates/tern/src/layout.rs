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
use stencil_window::grammar::Grammar;

/// Most splits from a tab's root down to a pane. A deeper tree, which only
/// a run of splits each inside the last makes (a script or plugin opening
/// block after block beside the newest), is rebuilt balanced over the same
/// panes: its JSON would nest past the 128 levels a layout is read back
/// with (two per split), so the next window would restore nothing and the
/// panes would run on in no tab; and its deepest panes are long invisible.
const MAX_DEPTH: usize = 32;

/// Which way a split divides its area, named for where the new pane goes
/// (`split right|down`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, Grammar)]
pub enum Axis {
	/// Side by side (split right): the divider is vertical.
	#[op("right")]
	Row,
	/// Stacked (split down): the divider is horizontal.
	#[op("down")]
	Column,
}

/// A direction to move focus or a divider in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, Grammar)]
pub enum Dir {
	/// Towards the left edge.
	#[op("left")]
	Left,
	/// Towards the right edge.
	#[op("right")]
	Right,
	/// Towards the top edge.
	#[op("up")]
	Up,
	/// Towards the bottom edge.
	#[op("down")]
	Down,
}

impl Dir {
	/// The axis a move in this direction crosses.
	pub const fn axis(self) -> Axis {
		match self {
			Self::Left | Self::Right => Axis::Row,
			Self::Up | Self::Down => Axis::Column,
		}
	}

	/// Whether it points towards the end of its axis (right, down).
	pub const fn forward(self) -> bool {
		matches!(self, Self::Right | Self::Down)
	}

	/// The direction pointing the other way.
	pub const fn opposite(self) -> Self {
		match self {
			Self::Left => Self::Right,
			Self::Right => Self::Left,
			Self::Up => Self::Down,
			Self::Down => Self::Up,
		}
	}
}

/// Where a moved pane lands, relative to the pane it is dropped on, by its
/// words: a side, `center` or a corner (`drag-pane 1 2 br`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Place {
	/// Beside it on this side: the two share its area half and half.
	#[op("{side}")]
	Edge(Dir),
	/// In its place; it takes the moved pane's.
	#[op("center")]
	Swap,
	/// Floating over it as a picture in picture in this corner (the
	/// session's move; the tree itself never takes it).
	#[op("{corner}")]
	Float(Corner),
}

/// A rectangle in fractions (0–1) of the tab's area.
pub use stencil_math::Rect;

/// The whole tab area, in fractions.
pub const FULL: Rect = Rect::new(0.0, 0.0, 1.0, 1.0);

/// Splits `rect` along `axis` at `ratio`: the first and second part.
fn cut(rect: Rect, axis: Axis, ratio: f32) -> (Rect, Rect) {
	match axis {
		Axis::Row => {
			let w = rect.w * ratio;
			(Rect { w, ..rect }, Rect { x: rect.x + w, w: rect.w - w, ..rect })
		},
		Axis::Column => {
			let h = rect.h * ratio;
			(Rect { h, ..rect }, Rect { y: rect.y + h, h: rect.h - h, ..rect })
		},
	}
}

/// The size along `axis` (width for `Row`, height for `Column`).
const fn extent(rect: Rect, axis: Axis) -> f32 {
	match axis {
		Axis::Row => rect.w,
		Axis::Column => rect.h,
	}
}

/// Smallest share a split gives either side; a [`Floor`] can raise it
/// (and, deep in nested splits, lower it).
pub const MIN_RATIO: f32 = 0.1;

/// The smallest pane, in fractions of the tab's width and height: the
/// absolute minimum every split keeps for the panes on both its sides,
/// however deeply they nest.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Floor {
	/// Width.
	pub w: f32,
	/// Height.
	pub h: f32,
}

impl Floor {
	/// No absolute minimum: only [`MIN_RATIO`] holds (a tab not yet
	/// measured).
	pub const NONE: Self = Self { w: 0.0, h: 0.0 };

	/// The floor for panes at least `min` (width, height) px in a tab
	/// `tab` px; [`Self::NONE`] for an empty tab.
	pub fn new(min: stencil_math::Size, tab: stencil_math::Size) -> Self {
		if tab.w <= 0.0 || tab.h <= 0.0 {
			return Self::NONE;
		}
		Self { w: min.w / tab.w, h: min.h / tab.h }
	}

	/// The minimum along `axis`.
	const fn along(self, axis: Axis) -> f32 {
		match axis {
			Axis::Row => self.w,
			Axis::Column => self.h,
		}
	}
}
/// Geometry tolerance when comparing edges.
const EPS: f32 = 1e-4;

/// Two children sharing an area.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Split {
	/// Stable id (the divider's key while dragging).
	pub id:    u64,
	/// How the area is divided.
	pub axis:  Axis,
	/// The first child's share, `MIN_RATIO..=1 - MIN_RATIO` unless a
	/// [`Floor`] moved the bounds.
	pub ratio: f32,
	/// Left or top child.
	pub a:     Box<Node>,
	/// Right or bottom child.
	pub b:     Box<Node>,
}

impl Split {
	/// The ratios this split may take over an `extent` (fractions of the
	/// tab along its axis) so that both sides keep their [`Node::least`]:
	/// within `MIN_RATIO..=1 - MIN_RATIO` where the floor allows. When the
	/// two minimums do not fit (the window shrank too far) it shares the
	/// area in proportion to them, so every pane gives way alike.
	fn bounds(&self, extent: f32, floor: Floor) -> (f32, f32) {
		let (a, b) = (self.a.least(self.axis, floor), self.b.least(self.axis, floor));
		let (lo, hi) = (a / extent, 1.0 - b / extent);
		if extent <= 0.0 || lo >= hi {
			let r = if a + b > 0.0 { a / (a + b) } else { 0.5 };
			return (r, r);
		}
		let (mlo, mhi) = (lo.max(MIN_RATIO), hi.min(1.0 - MIN_RATIO));
		if mlo <= mhi { (mlo, mhi) } else { (lo, hi) }
	}

	/// Clamps the ratio into [`Self::bounds`] over `area`, then its
	/// children into theirs; true when any ratio changed.
	fn fit(&mut self, area: Rect, floor: Floor) -> bool {
		let (lo, hi) = self.bounds(extent(area, self.axis), floor);
		let ratio = self.ratio.clamp(lo, hi);
		let changed = ratio != self.ratio;
		self.ratio = ratio;
		let (a, b) = cut(area, self.axis, ratio);
		let a = self.a.fit_in(a, floor);
		let b = self.b.fit_in(b, floor);
		changed || a || b
	}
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

	/// Chooses the largest pane for automatic insertion and how to split it
	/// in a tab of `size` px: below it when it is narrower than `narrow` px,
	/// else along its longer dimension (a square pane splits right). Equal
	/// areas prefer `preferred`, then reading order.
	pub fn split_target(
		&self,
		size: stencil_math::Size,
		narrow: f32,
		preferred: u64,
	) -> (u64, Axis) {
		let (pane, rect) = self.largest(FULL, preferred);
		let (w, h) = (rect.w * size.w, rect.h * size.h);
		let axis = if w < narrow || w < h {
			Axis::Column
		} else {
			Axis::Row
		};
		(pane, axis)
	}

	/// Pane `pane`'s rectangle within `area`; `None` when it is not in the
	/// tree.
	pub fn rect(&self, pane: u64, area: Rect) -> Option<Rect> {
		match self {
			Self::Leaf(id) => (*id == pane).then_some(area),
			Self::Split(s) => {
				let (a, b) = cut(area, s.axis, s.ratio);
				s.a.rect(pane, a).or_else(|| s.b.rect(pane, b))
			},
		}
	}

	/// Finds the largest leaf without materializing pane and divider lists.
	fn largest(&self, area: Rect, preferred: u64) -> (u64, Rect) {
		match self {
			Self::Leaf(id) => (*id, area),
			Self::Split(s) => {
				let (a, b) = cut(area, s.axis, s.ratio);
				let a = s.a.largest(a, preferred);
				let b = s.b.largest(b, preferred);
				let difference = b.1.w * b.1.h - a.1.w * a.1.h;
				if difference > EPS || (difference.abs() <= EPS && b.0 == preferred) {
					b
				} else {
					a
				}
			},
		}
	}

	/// Splits pane `pane` along `axis` with `new` after it, as split
	/// `split`; false when `pane` is not in the tree. Past [`MAX_DEPTH`]
	/// the tree is rebuilt balanced.
	pub fn split(&mut self, pane: u64, new: u64, split: u64, axis: Axis) -> bool {
		let done = self.split_in(pane, new, split, axis);
		self.keep_shallow();
		done
	}

	/// [`Self::split`] without the depth check.
	fn split_in(&mut self, pane: u64, new: u64, split: u64, axis: Axis) -> bool {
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
			Self::Split(s) => {
				s.a.split_in(pane, new, split, axis) || s.b.split_in(pane, new, split, axis)
			},
		}
	}

	/// The most splits from this node down to a pane.
	fn depth(&self) -> usize {
		match self {
			Self::Leaf(_) => 0,
			Self::Split(s) => 1 + s.a.depth().max(s.b.depth()),
		}
	}

	/// Appends the split ids under this node to `out`, outer first.
	fn split_ids(&self, out: &mut Vec<u64>) {
		if let Self::Split(s) = self {
			out.push(s.id);
			s.a.split_ids(out);
			s.b.split_ids(out);
		}
	}

	/// Rebuilds a tree deeper than [`MAX_DEPTH`] balanced: the same panes
	/// in reading order, each with an equal share, under its own split ids.
	fn keep_shallow(&mut self) {
		if self.depth() <= MAX_DEPTH {
			return;
		}
		let leaves = self.leaves();
		let mut ids = Vec::with_capacity(leaves.len());
		self.split_ids(&mut ids);
		*self = Self::balanced(&leaves, &mut ids.into_iter(), Axis::Row);
	}

	/// A balanced tree over `panes` (at least one), splitting along `axis`
	/// first and alternating, its splits taking ids from `ids`.
	fn balanced(panes: &[u64], ids: &mut impl Iterator<Item = u64>, axis: Axis) -> Self {
		let [first, rest @ ..] = panes else {
			return Self::Leaf(0);
		};
		if rest.is_empty() {
			return Self::Leaf(*first);
		}
		let mid = panes.len() / 2;
		let next = if axis == Axis::Row {
			Axis::Column
		} else {
			Axis::Row
		};
		Self::Split(Split {
			id: ids.next().unwrap_or_default(),
			axis,
			ratio: mid as f32 / panes.len() as f32,
			a: Box::new(Self::balanced(&panes[..mid], ids, next)),
			b: Box::new(Self::balanced(&panes[mid..], ids, next)),
		})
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
		let _span = tracing::trace_span!("split_layout").entered();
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
				let (a, b) = cut(area, s.axis, s.ratio);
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

	/// Sets split `split`'s ratio, clamped so every pane on both sides
	/// keeps `floor` (the splits beneath give way, the nearest panes first
	/// in proportion); false when there is no such split.
	pub fn set_ratio(&mut self, split: u64, ratio: f32, floor: Floor) -> bool {
		self.set_ratio_in(FULL, split, ratio, floor)
	}

	/// [`Self::set_ratio`] for this node laid out over `area`.
	fn set_ratio_in(&mut self, area: Rect, split: u64, ratio: f32, floor: Floor) -> bool {
		let Self::Split(s) = self else {
			return false;
		};
		if s.id == split {
			s.ratio = ratio;
			s.fit(area, floor);
			return true;
		}
		let (a, b) = cut(area, s.axis, s.ratio);
		s.a.set_ratio_in(a, split, ratio, floor) || s.b.set_ratio_in(b, split, ratio, floor)
	}

	/// Gives pane `pane` `share` (a fraction, 0 to 1) of the split it is a
	/// direct child of, clamped as [`Self::set_ratio`] clamps; false when no
	/// split holds it directly (it is missing or the only pane).
	pub fn set_share(&mut self, pane: u64, share: f32, floor: Floor) -> bool {
		self.set_share_in(FULL, pane, share, floor)
	}

	/// [`Self::set_share`] for this node laid out over `area`.
	fn set_share_in(&mut self, area: Rect, pane: u64, share: f32, floor: Floor) -> bool {
		let Self::Split(s) = self else {
			return false;
		};
		let ratio = if *s.a == Self::Leaf(pane) {
			share
		} else if *s.b == Self::Leaf(pane) {
			1.0 - share
		} else {
			let (a, b) = cut(area, s.axis, s.ratio);
			return s.a.set_share_in(a, pane, share, floor) || s.b.set_share_in(b, pane, share, floor);
		};
		s.ratio = ratio;
		s.fit(area, floor);
		true
	}

	/// Clamps every split's ratio so each pane keeps `floor` (after the
	/// tab shrank or the floor grew); true when any ratio changed.
	pub fn fit(&mut self, floor: Floor) -> bool {
		let _span = tracing::trace_span!("split_fit").entered();
		self.fit_in(FULL, floor)
	}

	/// [`Self::fit`] for this node laid out over `area`.
	fn fit_in(&mut self, area: Rect, floor: Floor) -> bool {
		match self {
			Self::Leaf(_) => false,
			Self::Split(s) => s.fit(area, floor),
		}
	}

	/// The least this node can take along `axis` (fractions of the tab)
	/// with every pane under it keeping `floor`: side by side minimums add
	/// up, across the axis the largest counts.
	fn least(&self, axis: Axis, floor: Floor) -> f32 {
		match self {
			Self::Leaf(_) => floor.along(axis),
			Self::Split(s) if s.axis == axis => s.a.least(axis, floor) + s.b.least(axis, floor),
			Self::Split(s) => s.a.least(axis, floor).max(s.b.least(axis, floor)),
		}
	}

	/// Moves the divider nearest to pane `pane` that `dir` crosses by
	/// `step` (a fraction of that split's area), keeping `floor`; false
	/// when no split on the pane's path runs that way.
	pub fn resize(&mut self, pane: u64, dir: Dir, step: f32, floor: Floor) -> bool {
		let Some(split) = self.nearest_split(pane, dir.axis()) else {
			return false;
		};
		let ratio = self.ratio(split).unwrap_or(0.5);
		let delta = if dir.forward() { step } else { -step };
		self.set_ratio(split, ratio + delta, floor)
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

	/// Gives every pane in a run of same-axis splits an equal share, as far
	/// as `floor` lets it.
	pub fn equalize(&mut self, floor: Floor) {
		self.equalize_in(FULL, floor);
	}

	/// [`Self::equalize`] for this node laid out over `area`.
	fn equalize_in(&mut self, area: Rect, floor: Floor) {
		if let Self::Split(s) = self {
			let (a, b) = (s.a.weight(s.axis), s.b.weight(s.axis));
			#[expect(clippy::cast_precision_loss, reason = "pane counts are small")]
			let ratio = a as f32 / (a + b) as f32;
			let (lo, hi) = s.bounds(extent(area, s.axis), floor);
			s.ratio = ratio.clamp(lo, hi);
			let (ra, rb) = cut(area, s.axis, s.ratio);
			s.a.equalize_in(ra, floor);
			s.b.equalize_in(rb, floor);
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
	/// (on ties the nearest center, then the first in reading order).
	pub fn neighbor(&self, from: u64, dir: Dir) -> Option<u64> {
		self.neighbor_by(from, dir, |_| 0)
	}

	/// [`Self::neighbor`] that first prefers the candidate focused most
	/// recently, as tmux, Vim and kitty do: `recency` ranks a pane (higher
	/// is more recent, 0 never focused). Going one way and back then returns
	/// to the pane left, whatever the overlaps of a T-junction.
	pub fn neighbor_by(&self, from: u64, dir: Dir, recency: impl Fn(u64) -> usize) -> Option<u64> {
		let (panes, _) = self.layout(FULL);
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
		let c = r.center();
		let distance = |o: Rect| {
			let o = o.center();
			o.distance(c)
		};
		// Reversed: `max_by` keeps the last of equal elements.
		panes
			.iter()
			.rev()
			.filter(|(id, o)| *id != from && touches(*o) && overlap(*o) > EPS)
			.max_by(|(a_id, a), (b_id, b)| {
				recency(*a_id)
					.cmp(&recency(*b_id))
					.then_with(|| overlap(*a).total_cmp(&overlap(*b)))
					.then_with(|| distance(*b).total_cmp(&distance(*a)))
			})
			.map(|(id, _)| *id)
	}

	/// The pane along this node's `side` edge that `recency` ranks highest
	/// (as [`Self::neighbor_by`] does), else the first along it (the top or
	/// left one): where focus lands coming in from that side.
	pub fn edge(&self, side: Dir, recency: impl Fn(u64) -> usize) -> Option<u64> {
		let (panes, _) = self.layout(FULL);
		let on = |r: Rect| match side {
			Dir::Left => r.x < EPS,
			Dir::Right => (r.x + r.w - 1.0).abs() < EPS,
			Dir::Up => r.y < EPS,
			Dir::Down => (r.y + r.h - 1.0).abs() < EPS,
		};
		let along = |r: Rect| match side.axis() {
			Axis::Row => r.y,
			Axis::Column => r.x,
		};
		panes
			.iter()
			.filter(|(_, r)| on(*r))
			.max_by(|(a, ra), (b, rb)| {
				recency(*a)
					.cmp(&recency(*b))
					.then_with(|| along(*rb).total_cmp(&along(*ra)))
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
	/// half, as split `split`; false when `target` is not in the tree. Past
	/// [`MAX_DEPTH`] the tree is rebuilt balanced.
	pub fn insert(&mut self, target: u64, pane: u64, split: u64, dir: Dir) -> bool {
		let inserted = self.insert_in(target, pane, split, dir);
		self.keep_shallow();
		inserted
	}

	/// [`Self::insert`] without the depth check.
	fn insert_in(&mut self, target: u64, pane: u64, split: u64, dir: Dir) -> bool {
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
				s.a.insert_in(target, pane, split, dir) || s.b.insert_in(target, pane, split, dir)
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
		let (panes, _) = self.layout(FULL);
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
		self.keep_shallow();
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_run_of_nested_splits_stays_shallow_enough_to_read_back() {
		let mut root = Node::Leaf(1);
		for pane in 2..=200 {
			assert!(root.split(pane - 1, pane, 1000 + pane, Axis::Row));
		}
		assert!(root.insert(200, 201, 2000, Dir::Down));
		assert!(root.depth() <= MAX_DEPTH, "{}", root.depth());
		assert_eq!(root.leaves(), (1..=201).collect::<Vec<_>>());
		let json = serde_json::to_string(&root).expect("writes");
		assert_eq!(serde_json::from_str::<Node>(&json).expect("reads back"), root);
	}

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
		let (panes, dividers) = root.layout(FULL);
		assert_eq!(panes[0], (1, Rect { x: 0.0, y: 0.0, w: 0.5, h: 1.0 }));
		assert_eq!(panes[1], (2, Rect { x: 0.5, y: 0.0, w: 0.5, h: 0.5 }));
		assert_eq!(panes[2], (3, Rect { x: 0.5, y: 0.5, w: 0.5, h: 0.5 }));
		assert_eq!(dividers.len(), 2);
		assert_eq!(dividers[1].at(0.5), 0.5);
		assert!(!tree().split(9, 4, 12, Axis::Row));
	}

	#[test]
	fn automatic_splits_choose_area_not_focus_or_tree_depth() {
		let mut root = tree();
		let wide = stencil_math::Size::new(1280.0, 800.0);
		assert_eq!(root.split_target(wide, 0.0, 3), (1, Axis::Column));
		root.set_ratio(10, 0.2, Floor::NONE);
		root.set_ratio(11, 0.75, Floor::NONE);
		assert_eq!(root.split_target(wide, 0.0, 3), (2, Axis::Row));
		// The same fractional rectangle becomes tall in a portrait window.
		assert_eq!(
			root.split_target(stencil_math::Size::new(600.0, 1200.0), 0.0, 3),
			(2, Axis::Column)
		);
		// Pane 2 is 1024px wide: split beside it unless that counts as narrow.
		assert_eq!(root.split_target(wide, 1000.0, 3), (2, Axis::Row));
		assert_eq!(root.split_target(wide, 1100.0, 3), (2, Axis::Column));
	}

	#[test]
	fn automatic_split_ties_prefer_focus_then_reading_order() {
		let mut root = Node::Leaf(1);
		root.split(1, 2, 10, Axis::Row);
		let size = stencil_math::Size::new(1600.0, 800.0);
		assert_eq!(root.split_target(size, 0.0, 2), (2, Axis::Row));
		assert_eq!(root.split_target(size, 0.0, 99), (1, Axis::Row));
	}

	#[test]
	fn repeated_automatic_splits_fill_a_grid_instead_of_narrowing_focus() {
		let mut root = Node::Leaf(1);
		let mut focus = 1;
		for pane in 2..=4 {
			let (target, axis) = root.split_target(stencil_math::Size::new(1280.0, 800.0), 0.0, focus);
			root.split(target, pane, pane + 10, axis);
			focus = pane;
		}
		let (panes, _) = root.layout(FULL);
		assert_eq!(panes, [
			(1, Rect { x: 0.0, y: 0.0, w: 0.5, h: 0.5 }),
			(4, Rect { x: 0.0, y: 0.5, w: 0.5, h: 0.5 }),
			(2, Rect { x: 0.5, y: 0.0, w: 0.5, h: 0.5 }),
			(3, Rect { x: 0.5, y: 0.5, w: 0.5, h: 0.5 }),
		]);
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
	fn neighbors_follow_the_geometry() {
		let root = tree();
		assert_eq!(root.neighbor(1, Dir::Right), Some(2));
		assert_eq!(root.neighbor(3, Dir::Left), Some(1));
		assert_eq!(root.neighbor(2, Dir::Down), Some(3));
		assert_eq!(root.neighbor(3, Dir::Up), Some(2));
		assert_eq!(root.neighbor(1, Dir::Left), None);
		assert_eq!(root.neighbor(2, Dir::Up), None);
	}

	#[test]
	fn neighbor_prefers_the_largest_overlap() {
		let mut root = tree();
		root.set_ratio(11, 0.8, Floor::NONE);
		// Pane 2 covers 80% of pane 1's right edge.
		assert_eq!(root.neighbor(1, Dir::Right), Some(2));
		root.set_ratio(11, 0.2, Floor::NONE);
		assert_eq!(root.neighbor(1, Dir::Right), Some(3));
	}

	#[test]
	fn a_t_junction_goes_back_to_the_pane_focus_came_from() {
		// Pane 1 fills the left half; 2 over 3 on the right.
		let root = tree();
		// Never focused: geometry decides (equal overlaps, reading order).
		assert_eq!(root.neighbor_by(1, Dir::Right, |_| 0), Some(2));
		// Left from 3, then right: back to 3, not 2.
		let recent = |id: u64| usize::from(id == 3);
		assert_eq!(root.neighbor_by(3, Dir::Left, recent), Some(1));
		assert_eq!(root.neighbor_by(1, Dir::Right, recent), Some(3));
		// Recency only picks among the panes on that side.
		assert_eq!(root.neighbor_by(2, Dir::Down, |id| usize::from(id == 1)), Some(3));
	}

	#[test]
	fn coming_in_from_a_side_lands_on_the_pane_along_it_focused_last() {
		// Pane 1 fills the left half; 2 over 3 on the right.
		let root = tree();
		assert_eq!(root.edge(Dir::Left, |_| 0), Some(1));
		assert_eq!(root.edge(Dir::Right, |_| 0), Some(2));
		assert_eq!(root.edge(Dir::Right, |id| usize::from(id == 3)), Some(3));
		// A pane off that edge never wins, however recent.
		assert_eq!(root.edge(Dir::Left, |id| usize::from(id != 1) * 9), Some(1));
		assert_eq!(root.edge(Dir::Down, |_| 0), Some(1));
	}

	#[test]
	fn resize_moves_the_nearest_divider_on_that_axis() {
		let mut root = tree();
		let near = |r: Option<f32>, want: f32| r.is_some_and(|r| (r - want).abs() < EPS);
		assert!(root.resize(3, Dir::Up, 0.1, Floor::NONE));
		assert!(near(root.ratio(11), 0.4));
		assert!(root.resize(3, Dir::Left, 0.1, Floor::NONE));
		assert!(near(root.ratio(10), 0.4));
		assert!(near(root.ratio(11), 0.4));
		// Clamped at the minimum share.
		assert!(root.resize(1, Dir::Left, 5.0, Floor::NONE));
		assert_eq!(root.ratio(10), Some(MIN_RATIO));
		assert!(!Node::Leaf(1).resize(1, Dir::Left, 0.1, Floor::NONE));
	}

	#[test]
	fn a_share_sizes_the_pane_on_either_side_of_its_own_split() {
		let mut root = tree();
		let near = |r: Option<f32>, want: f32| r.is_some_and(|r| (r - want).abs() < EPS);
		// Pane 1 is split 10's first child, pane 3 split 11's second.
		assert!(root.set_share(1, 0.25, Floor::NONE));
		assert!(near(root.ratio(10), 0.25));
		assert!(root.set_share(3, 0.3, Floor::NONE));
		assert!(near(root.ratio(11), 0.7));
		assert!(near(root.ratio(10), 0.25), "only the pane's own split moves");
		// Held to the floor like a dragged divider.
		assert!(root.set_share(1, 0.01, Floor { w: 0.2, h: 0.1 }));
		assert!(near(root.ratio(10), 0.2));
		assert!(!root.set_share(9, 0.5, Floor::NONE));
		assert!(!Node::Leaf(1).set_share(1, 0.5, Floor::NONE));
	}

	/// 1 / (2 / (3 / 4)): four panes stacked by three nested splits.
	fn stacked() -> Node {
		let mut root = Node::Leaf(1);
		assert!(root.split(1, 2, 10, Axis::Column));
		assert!(root.split(2, 3, 11, Axis::Column));
		assert!(root.split(3, 4, 12, Axis::Column));
		root
	}

	/// Every pane's height in `root`, in reading order.
	fn heights(root: &Node) -> Vec<f32> {
		root.layout(FULL).0.iter().map(|(_, r)| r.h).collect()
	}

	/// A floor of a tenth of the tab each way.
	const TENTH: Floor = Floor { w: 0.1, h: 0.1 };

	#[test]
	fn nested_splits_keep_every_pane_above_the_floor() {
		let mut root = stacked();
		// The deepest divider pushed down: pane 4 stops at the floor, not at
		// a tenth of its split's eighth of the tab.
		assert!(root.set_ratio(12, 1.0, TENTH));
		assert!((heights(&root)[3] - 0.1).abs() < EPS);
		// The outer divider pushed down: the panes beneath shrink until each
		// sits at the floor, and no further.
		assert!(root.set_ratio(10, 1.0, TENTH));
		let h = heights(&root);
		assert!((h[0] - 0.7).abs() < EPS, "{h:?}");
		assert!(h[1..].iter().all(|&h| (h - 0.1).abs() < EPS), "{h:?}");
		// And up: pane 1 keeps its floor, the run below keeps theirs.
		assert!(root.set_ratio(10, 0.0, TENTH));
		let h = heights(&root);
		assert!((h[0] - 0.1).abs() < EPS, "{h:?}");
		assert!(h.iter().all(|&h| h >= 0.1 - EPS), "{h:?}");
		// Without a floor the per-split share compounds down the tree.
		let mut bare = stacked();
		for split in [10, 11, 12] {
			bare.set_ratio(split, 1.0, Floor::NONE);
		}
		assert!(heights(&bare)[3] < 0.01);
	}

	#[test]
	fn keyboard_resizing_stops_at_the_floor_across_the_axis() {
		// 1 | (2 / 3): the divider stops where pane 1, or the stack on the
		// right (one floor wide: 2 and 3 sit across the axis), keeps its
		// width.
		let mut root = tree();
		let floor = Floor { w: 0.3, h: 0.1 };
		assert!(root.resize(2, Dir::Right, 5.0, floor));
		assert!((root.ratio(10).unwrap_or_default() - 0.7).abs() < EPS);
		assert!(root.resize(1, Dir::Left, 5.0, floor));
		assert!((root.ratio(10).unwrap_or_default() - 0.3).abs() < EPS);
	}

	#[test]
	fn a_grown_floor_fits_the_tree_and_an_impossible_one_shares_alike() {
		let mut root = stacked();
		for split in [10, 11, 12] {
			root.set_ratio(split, 0.9, Floor::NONE);
		}
		assert!(heights(&root)[3] < 0.1);
		// The window shrank: the dividers make room for every pane.
		assert!(root.fit(TENTH));
		assert!(heights(&root).iter().all(|&h| h >= 0.1 - EPS));
		assert!(!root.fit(TENTH), "fitting twice moves nothing");
		// Too small for four floors: all four panes give way alike.
		assert!(root.fit(Floor { w: 0.5, h: 0.5 }));
		assert!(heights(&root).iter().all(|&h| (h - 0.25).abs() < EPS));
	}

	#[test]
	fn equalize_stays_above_the_floor() {
		// 1 | 5 | (2 / (3 | 4)): equal columns would leave 3 and 4 a sixth
		// each; a fifth-wide floor takes their room from 1 and 5.
		let mut root = tree();
		root.split(3, 4, 12, Axis::Row);
		root.split(1, 5, 13, Axis::Row);
		root.equalize(Floor { w: 0.2, h: 0.1 });
		let widths: Vec<f32> = root.layout(FULL).0.iter().map(|(_, r)| r.w).collect();
		// Reading order: 1, 5, 2, 3, 4.
		for (w, want) in widths.iter().zip([0.3, 0.3, 0.4, 0.2, 0.2]) {
			assert!((w - want).abs() < EPS, "{widths:?}");
		}
	}

	#[test]
	fn equalize_shares_runs_of_the_same_axis() {
		let mut root = tree();
		root.split(3, 4, 12, Axis::Row);
		root.split(1, 5, 13, Axis::Row);
		root.set_ratio(10, 0.9, Floor::NONE);
		root.equalize(Floor::NONE);
		// 1 | 5 | (2 / (3 | 4)): three columns at the top level.
		let (panes, _) = root.layout(FULL);
		let width = |id| {
			panes
				.iter()
				.find(|(p, _)| *p == id)
				.map_or_default(|(_, r)| r.w)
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
		let (panes, _) = root.layout(FULL);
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
		let (panes, _) = root.layout(FULL);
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
