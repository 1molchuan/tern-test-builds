//! Arranging the selection: paint order, alignment, distribution,
//! grouping, locking and flipping. Each operation is one undo step and
//! returns whether it changed anything.

use glam::{DAffine2, DVec2};
use rustc_hash::FxHashSet;

use super::{Core, transform};
use crate::{
	geom::Rect,
	model::{Change, Id, Kind, Op, Shape, ZIndex},
};

/// A paint-order move among siblings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
	/// Above every sibling.
	Front,
	/// Above the next sibling up.
	Forward,
	/// Below the next sibling down.
	Backward,
	/// Below every sibling.
	Back,
}

/// Commits `ops` as one undo step; whether there were any.
fn step(core: &mut Core, ops: Vec<Op>) -> bool {
	if ops.is_empty() {
		return false;
	}
	core.mark();
	core.commit(Change { ops });
	core.mark();
	true
}

/// The selected shapes that may change (unlocked), top-level only.
fn movable(core: &Core) -> Vec<Id> {
	core
		.roots(&core.selection)
		.into_iter()
		.filter(|&id| !core.locked(id))
		.collect()
}

/// Moves the selection in paint order among its siblings, rewriting as
/// few keys as it can.
pub fn reorder(core: &mut Core, order: Order) -> bool {
	let selected: FxHashSet<Id> = movable(core).into_iter().collect();
	let mut parents: Vec<Option<Id>> = selected.iter().map(|&id| core.parent(id)).collect();
	parents.sort_unstable();
	parents.dedup();
	let mut ops = Vec::new();
	for parent in parents {
		let before: Vec<Id> = core.doc.children(parent).to_vec();
		let picked = |id: &Id| selected.contains(id);
		let mut after = before.clone();
		match order {
			Order::Front => {
				after.sort_by_key(|id| picked(id));
			},
			Order::Back => {
				after.sort_by_key(|id| !picked(id));
			},
			Order::Forward => {
				for i in (0..after.len().saturating_sub(1)).rev() {
					if picked(&after[i]) && !picked(&after[i + 1]) {
						after.swap(i, i + 1);
					}
				}
			},
			Order::Backward => {
				for i in 1..after.len() {
					if picked(&after[i]) && !picked(&after[i - 1]) {
						after.swap(i, i - 1);
					}
				}
			},
		}
		if after == before {
			continue;
		}
		ops.extend(rekey(core, &after, &picked));
	}
	step(core, ops)
}

/// New keys for the picked shapes so they sort in `order` among the rest:
/// each run of picked shapes takes keys between its unpicked neighbours,
/// unless its keys already fit there.
fn rekey(core: &Core, order: &[Id], picked: &dyn Fn(&Id) -> bool) -> Vec<Op> {
	let key = |id: Id| core.doc.shape(id).map(|s| s.index.clone());
	let mut ops = Vec::new();
	let mut i = 0;
	while i < order.len() {
		if !picked(&order[i]) {
			i += 1;
			continue;
		}
		let start = i;
		while i < order.len() && picked(&order[i]) {
			i += 1;
		}
		let run = &order[start..i];
		let lo = start.checked_sub(1).and_then(|j| key(order[j]));
		let hi = order.get(i).and_then(|&id| key(id));
		let keys: Vec<Option<ZIndex>> = run.iter().map(|&id| key(id)).collect();
		let fits = keys.windows(2).all(|w| w[0] < w[1])
			&& keys.first().is_some_and(|k| lo.is_none() || *k > lo)
			&& keys
				.last()
				.is_some_and(|k| hi.is_none() || k.as_ref() < hi.as_ref());
		if fits {
			continue;
		}
		let fresh = ZIndex::n_between(lo.as_ref(), hi.as_ref(), run.len());
		for (&id, index) in run.iter().zip(fresh) {
			if let Some(shape) = core.doc.shape(id) {
				ops.push(Op::Put(Shape { index, ..shape.clone() }));
			}
		}
	}
	ops
}

/// Which edge or center [`align`] lines up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
	/// Left edges.
	Left,
	/// Horizontal centers.
	Center,
	/// Right edges.
	Right,
	/// Top edges.
	Top,
	/// Vertical middles.
	Middle,
	/// Bottom edges.
	Bottom,
}

/// Lines up two or more selected shapes on the union box's `edge`.
pub fn align(core: &mut Core, edge: Edge) -> bool {
	let ids = movable(core);
	if ids.len() < 2 {
		return false;
	}
	let boxes: Vec<(Id, Rect)> = ids
		.iter()
		.filter_map(|&id| Some((id, core.page_frame(id)?)))
		.collect();
	let Some(all) = boxes.iter().map(|(_, b)| *b).reduce(|a, b| a.union(&b)) else {
		return false;
	};
	let ops = boxes
		.iter()
		.filter_map(|&(id, b)| {
			let d = match edge {
				Edge::Left => DVec2::new(all.x - b.x, 0.0),
				Edge::Center => DVec2::new(all.center().x - b.center().x, 0.0),
				Edge::Right => DVec2::new(all.max().x - b.max().x, 0.0),
				Edge::Top => DVec2::new(0.0, all.y - b.y),
				Edge::Middle => DVec2::new(0.0, all.center().y - b.center().y),
				Edge::Bottom => DVec2::new(0.0, all.max().y - b.max().y),
			};
			moved(core, id, d)
		})
		.collect();
	step(core, ops)
}

/// The record of `id` moved by page `d`; `None` for a negligible move.
fn moved(core: &Core, id: Id, d: DVec2) -> Option<Op> {
	if d.length() <= 1e-9 {
		return None;
	}
	Some(Op::Put(transform::translate(core, core.doc.shape(id)?, d)))
}

/// Spaces three or more selected shapes' centers evenly between the two
/// outermost, horizontally or vertically.
pub fn distribute(core: &mut Core, horizontal: bool) -> bool {
	let ids = movable(core);
	let axis = |v: DVec2| if horizontal { v.x } else { v.y };
	let mut items: Vec<(Id, f64)> = ids
		.iter()
		.filter_map(|&id| Some((id, axis(core.page_frame(id)?.center()))))
		.collect();
	if items.len() < 3 {
		return false;
	}
	items.sort_by(|a, b| a.1.total_cmp(&b.1));
	let (first, last) = (items[0].1, items[items.len() - 1].1);
	let step_len = (last - first) / (items.len() - 1) as f64;
	let ops = items
		.iter()
		.enumerate()
		.filter_map(|(i, &(id, c))| {
			let d = first + step_len * i as f64 - c;
			moved(
				core,
				id,
				if horizontal {
					DVec2::new(d, 0.0)
				} else {
					DVec2::new(0.0, d)
				},
			)
		})
		.collect();
	step(core, ops)
}

/// Groups two or more selected siblings: a group at the members' box
/// corner, at the topmost member's place in paint order, members rebased
/// into it. Selects the group.
pub fn group(core: &mut Core) -> bool {
	let ids = movable(core);
	if ids.len() < 2 {
		return false;
	}
	let parent = core.parent(ids[0]);
	if ids.iter().any(|&id| core.parent(id) != parent) {
		return false;
	}
	let to_parent = core.parent_transform(parent).inverse();
	let corner = ids
		.iter()
		.filter_map(|&id| core.page_frame(id))
		.flat_map(|r| r.corners())
		.map(|p| to_parent.transform_point2(p))
		.reduce(DVec2::min)
		.unwrap_or_default();
	let mut members: Vec<Shape> = ids
		.iter()
		.filter_map(|&id| core.doc.shape(id).cloned())
		.collect();
	members.sort_by(|a, b| a.index.cmp(&b.index).then(a.id.cmp(&b.id)));
	let Some(top) = members.last() else {
		return false;
	};
	let mut g = Shape::new(core.ids.mint(), top.index.clone(), Kind::Group);
	g.parent = parent;
	g.x = corner.x;
	g.y = corner.y;
	let mut ops = vec![Op::Put(g.clone())];
	for m in members {
		ops.push(Op::Put(Shape { parent: Some(g.id), x: m.x - g.x, y: m.y - g.y, ..m }));
	}
	let done = step(core, ops);
	core.set_selection(vec![g.id]);
	done
}

/// Dissolves the selected groups: their children move to each group's
/// parent where it sat in paint order, keeping their page placement and
/// opacity. Selects the released children.
pub fn ungroup(core: &mut Core) -> bool {
	let groups: Vec<Id> = movable(core)
		.into_iter()
		.filter(|&id| matches!(core.doc.shape(id).map(|s| &s.kind), Some(Kind::Group)))
		.collect();
	let mut ops = Vec::new();
	let mut released = Vec::new();
	for gid in &groups {
		let Some(g) = core.doc.shape(*gid).cloned() else {
			continue;
		};
		let parent = core.parent(*gid);
		let siblings = core.doc.children(parent);
		let at = siblings.iter().position(|id| id == gid).unwrap_or(0);
		let key = |i: Option<usize>| {
			i.and_then(|i| siblings.get(i))
				.and_then(|&id| core.doc.shape(id))
				.map(|s| s.index.clone())
		};
		let (lo, hi) = (key(at.checked_sub(1)), key(Some(at + 1)));
		let kids: Vec<Id> = core.doc.children(Some(*gid)).to_vec();
		let keys = ZIndex::n_between(lo.as_ref(), hi.as_ref(), kids.len());
		let place = DAffine2::from_angle_translation(g.rotation, DVec2::new(g.x, g.y));
		for (kid, index) in kids.iter().zip(keys) {
			let Some(k) = core.doc.shape(*kid) else {
				continue;
			};
			let p = place.transform_point2(DVec2::new(k.x, k.y));
			ops.push(Op::Put(Shape {
				parent,
				index,
				x: p.x,
				y: p.y,
				rotation: k.rotation + g.rotation,
				opacity: k.opacity * g.opacity,
				..k.clone()
			}));
			released.push(*kid);
		}
		ops.push(Op::Remove(*gid));
	}
	let done = step(core, ops);
	if done {
		core.set_selection(released);
	}
	done
}

/// Locks the selection, or unlocks it when every selected shape is locked.
pub fn toggle_lock(core: &mut Core) -> bool {
	let ids = core.roots(&core.selection);
	let lock = !ids
		.iter()
		.all(|&id| core.doc.shape(id).is_some_and(|s| s.locked));
	let ops = ids
		.iter()
		.filter_map(|&id| core.doc.shape(id))
		.filter(|s| s.locked != lock)
		.map(|s| Op::Put(Shape { locked: lock, ..s.clone() }))
		.collect();
	step(core, ops)
}

/// Mirrors the selection about its box's center.
pub fn flip(core: &mut Core, horizontal: bool) -> bool {
	let ids = movable(core);
	let Some(center) = core.union_frame(&ids).map(|r| r.center()) else {
		return false;
	};
	let ops = core
		.leaves(&ids)
		.into_iter()
		.filter_map(|id| core.doc.shape(id))
		.map(|s| Op::Put(transform::flip(core, s, horizontal, center)))
		.collect();
	step(core, ops)
}
