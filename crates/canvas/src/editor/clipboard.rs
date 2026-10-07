//! Copying shapes out ([`CLIP_TYPE`](super::CLIP_TYPE) JSON plus plain
//! text) and putting shapes in: pasted clips, Freeform imports, text,
//! images and duplicates. Every insertion remints ids, remaps parents and
//! the bindings internal to it (others are dropped), lands above
//! everything at the current group level, is one undo step and selects
//! what landed.

use std::sync::Arc;

use glam::DVec2;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use super::{Clip, Core, Measure};
use crate::{
	doc::Doc,
	geom::Rect,
	model::{
		Asset, AssetId, Change, Id, Image, Kind, Op, Shape, Snapshot, Text, TextStyle, ZIndex,
		sanitize,
	},
};

/// The offset of a duplicate, and of a paste over its visible original.
pub const OFFSET: DVec2 = DVec2::new(16.0, 16.0);

/// The [`super::CLIP_TYPE`] payload.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipData {
	/// The shapes, parents before children; top-level ones have no parent
	/// and their page placement, back to front.
	pub shapes: Vec<Shape>,
	/// The assets they show.
	#[serde(default)]
	pub assets: Vec<Asset>,
	/// Their page bounds `[x, y, w, h]` when copied.
	pub bounds: [f64; 4],
}

impl ClipData {
	fn bounds(&self) -> Rect {
		let [x, y, w, h] = self.bounds;
		Rect::new(x, y, w, h)
	}

	/// The top-level shapes' ids.
	fn roots(&self) -> Vec<Id> {
		let ids: FxHashSet<Id> = self.shapes.iter().map(|s| s.id).collect();
		self
			.shapes
			.iter()
			.filter(|s| s.parent.is_none_or(|p| !ids.contains(&p)))
			.map(|s| s.id)
			.collect()
	}
}

/// The selection with everything inside it, the assets it shows and the
/// bindings internal to it, top-level shapes placed on the page.
#[must_use]
pub fn gather(core: &Core, ids: &[Id]) -> Option<ClipData> {
	let mut roots = core.roots(ids);
	if roots.is_empty() {
		return None;
	}
	roots.sort_by_key(|&id| core.doc.depth(id));
	let mut order: Vec<Id> = Vec::new();
	for &root in &roots {
		order.extend(core.subtree(root));
	}
	let set: FxHashSet<Id> = order.iter().copied().collect();
	// Top-level keys in paint order, whatever groups they came from.
	let root_keys: FxHashMap<Id, ZIndex> = roots
		.iter()
		.copied()
		.zip(ZIndex::n_between(None, None, roots.len()))
		.collect();
	let mut assets: Vec<Asset> = Vec::new();
	let mut shapes = Vec::with_capacity(order.len());
	for &id in &order {
		let Some(shape) = core.doc.shape(id) else {
			continue;
		};
		let mut s = shape.clone();
		if roots.contains(&id) {
			let m = core.doc.transform(id);
			s.parent = None;
			s.x = m.translation.x;
			s.y = m.translation.y;
			s.rotation = m.matrix2.x_axis.y.atan2(m.matrix2.x_axis.x);
			s.index = root_keys[&id].clone();
		}
		match &mut s.kind {
			Kind::Arrow(a) => {
				for end in [&mut a.start, &mut a.end] {
					if end.bind.is_some_and(|b| !set.contains(&b.target)) {
						end.bind = None;
					}
				}
			},
			Kind::Image(i) => {
				if !assets.iter().any(|a| a.id == i.asset)
					&& let Some(asset) = core.doc.asset(i.asset)
				{
					assets.push(asset.clone());
				}
			},
			_ => {},
		}
		shapes.push(s);
	}
	let b = roots
		.iter()
		.map(|&id| core.doc.bounds(id))
		.reduce(|a, b| a.union(&b))
		.unwrap_or_default();
	Some(ClipData { shapes, assets, bounds: [b.x, b.y, b.w, b.h] })
}

/// The text a clip's shapes show, one block per line group.
fn plain(shapes: &[Shape]) -> Option<String> {
	let texts: Vec<&str> = shapes
		.iter()
		.filter_map(|s| match &s.kind {
			Kind::Text(t) => Some(t.text.as_str()),
			Kind::Geo(g) => Some(g.label.text.as_str()),
			Kind::Polygon(p) => Some(p.label.text.as_str()),
			Kind::Arrow(a) => Some(a.label.as_str()),
			_ => None,
		})
		.map(str::trim)
		.filter(|t| !t.is_empty())
		.collect();
	(!texts.is_empty()).then(|| texts.join("\n"))
}

/// The selection as a clip; `None` when nothing is selected.
#[must_use]
pub fn copy(core: &Core) -> Option<Clip> {
	let data = gather(core, &core.selection)?;
	Some(Clip {
		text:   plain(&data.shapes),
		bounds: data.bounds(),
		ids:    data.roots(),
		data:   serde_json::to_vec(&data).expect("clips always serialize"),
	})
}

/// Inserts `shapes` (top-level ones placed on the page) moved by `offset`
/// with `assets`, as one undo step selecting the top-level ones; their new
/// ids.
pub fn insert(core: &mut Core, shapes: &[Shape], assets: &[Asset], offset: DVec2) -> Vec<Id> {
	core.mark();
	let landed = place(core, shapes, assets, offset);
	core.mark();
	landed
}

/// [`insert`] inside the open undo step (an ⌥-drag's copies undo with
/// the drag).
pub fn place(core: &mut Core, shapes: &[Shape], assets: &[Asset], offset: DVec2) -> Vec<Id> {
	let map: FxHashMap<Id, Id> = shapes.iter().map(|s| (s.id, core.ids.mint())).collect();
	let parent = core
		.focus
		.filter(|&f| matches!(core.doc.shape(f).map(|s| &s.kind), Some(Kind::Group)));
	let to_parent = core.parent_transform(parent).inverse();
	let turn = core.page_rotation(parent);
	let mut roots: Vec<&Shape> = shapes
		.iter()
		.filter(|s| s.parent.is_none_or(|p| !map.contains_key(&p)))
		.collect();
	roots.sort_by(|a, b| a.index.cmp(&b.index).then(a.id.cmp(&b.id)));
	let top = core
		.doc
		.children(parent)
		.last()
		.and_then(|&id| core.doc.shape(id));
	let keys = ZIndex::n_between(top.map(|s| &s.index), None, roots.len());
	let root_keys: FxHashMap<Id, ZIndex> = roots.iter().map(|s| s.id).zip(keys).collect();
	let mut ops: Vec<Op> = assets
		.iter()
		.filter(|a| core.doc.asset(a.id).is_none())
		.map(|a| Op::PutAsset(a.clone()))
		.collect();
	let mut landed = Vec::new();
	for s in shapes {
		let mut n = s.clone();
		n.id = map[&s.id];
		if let Some(index) = root_keys.get(&s.id) {
			let at = to_parent.transform_point2(DVec2::new(s.x, s.y) + offset);
			n.parent = parent;
			n.index = index.clone();
			n.x = at.x;
			n.y = at.y;
			n.rotation = s.rotation - turn;
			landed.push(n.id);
		} else {
			n.parent = s.parent.map(|p| map[&p]);
		}
		if let Kind::Arrow(a) = &mut n.kind {
			for end in [&mut a.start, &mut a.end] {
				end.bind = end.bind.and_then(|mut b| {
					b.target = *map.get(&b.target)?;
					Some(b)
				});
			}
		}
		ops.push(Op::Put(n));
	}
	core.commit(Change { ops });
	landed.sort_by_key(|&id| core.doc.depth(id));
	core.set_selection(landed.clone());
	landed
}

/// Duplicates the selection by `offset` as one undo step; the copies' ids
/// (selected).
pub fn duplicate(core: &mut Core, offset: DVec2) -> Vec<Id> {
	let Some(data) = gather(core, &core.selection) else {
		return Vec::new();
	};
	insert(core, &data.shapes, &data.assets, offset)
}

/// Pastes a clip's bytes centered at page point `at`, or by [`OFFSET`]
/// from its originals when no point is given and they are in view.
pub fn paste_clip(core: &mut Core, bytes: &[u8], at: Option<DVec2>) -> bool {
	let Ok(mut data) = serde_json::from_slice::<ClipData>(bytes) else {
		tracing::debug!("pasted clip did not decode");
		return false;
	};
	sanitize::shapes(&mut data.shapes);
	data.bounds = data.bounds.map(sanitize::coord);
	if data.shapes.is_empty() {
		return false;
	}
	let bounds = data.bounds();
	let visible = core.camera.visible(core.view);
	let originals = data.roots();
	let in_view = originals.iter().all(|&id| {
		core
			.doc
			.shape(id)
			.is_some_and(|_| core.doc.bounds(id).intersects(&visible))
	});
	let offset = match at {
		Some(p) => p - bounds.center(),
		None if in_view => OFFSET,
		None => visible.center() - bounds.center(),
	};
	!insert(core, &data.shapes, &data.assets, offset).is_empty()
}

/// Pastes shapes decoded elsewhere (their top-left at the origin)
/// centered at page point `at`.
pub fn paste_shapes(core: &mut Core, shapes: Vec<Shape>, assets: &[Asset], at: DVec2) -> bool {
	if shapes.is_empty() {
		return false;
	}
	let probe = Doc::new(Snapshot { shapes: shapes.clone(), ..Snapshot::default() });
	let bounds = probe
		.children(None)
		.iter()
		.map(|&id| probe.bounds(id))
		.reduce(|a, b| a.union(&b))
		.unwrap_or_default();
	!insert(core, &shapes, assets, at - bounds.center()).is_empty()
}

/// A text box holding `text`, centered at page point `at`.
pub fn paste_text(core: &mut Core, text: &str, at: DVec2, measure: &mut dyn Measure) -> bool {
	let text = text.trim_end();
	if text.trim().is_empty() {
		return false;
	}
	let style = TextStyle { size: core.style.text.size.max(12.0), ..core.style.text };
	let size = measure.measure(text, &style, core.doc.meta().look, None);
	let (w, h) = (size.x.max(1.0), size.y.max(1.0));
	let kind = Kind::Text(Text { text: text.to_owned(), w, h, style, autosize: true });
	let shape = core.new_shape(kind, DVec2::ZERO);
	let placed = Shape { x: -w * 0.5, y: -h * 0.5, parent: None, rotation: 0.0, ..shape };
	!insert(core, &[placed], &[], at).is_empty()
}

/// An image of `width`×`height` pixels, scaled to fit half the view,
/// centered at page point `at`.
pub fn paste_image(
	core: &mut Core,
	bytes: Vec<u8>,
	mime: String,
	(width, height): (u32, u32),
	at: DVec2,
) -> bool {
	if bytes.is_empty() || width == 0 || height == 0 {
		return false;
	}
	let asset = Asset { id: AssetId::of(&bytes), mime, width, height, bytes: Arc::from(bytes) };
	let room = core.view / core.camera.zoom * 0.5;
	let (pw, ph) = (f64::from(width), f64::from(height));
	let fit = (room.x / pw).min(room.y / ph).min(1.0);
	let (w, h) = (pw * fit, ph * fit);
	let kind = Kind::Image(Image { asset: asset.id, w, h, crop: None });
	let shape = core.new_shape(kind, DVec2::ZERO);
	let placed = Shape { x: -w * 0.5, y: -h * 0.5, parent: None, rotation: 0.0, ..shape };
	!insert(core, &[placed], &[asset], at).is_empty()
}
