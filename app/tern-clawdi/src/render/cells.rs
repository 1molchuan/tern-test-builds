//! Cell mappings: where each cell of a part's pattern grid lands, in pixels
//! of a given pose.
//!
//! `cell-mappings.pb` (`proto/assets.proto`) holds one design grid
//! (`cells_x × cells_y`) per pose element whose cells list pixel offsets
//! from the mapping's origin; each offset is one 1×1 rect in pose units.

use std::{collections::HashMap, sync::Arc};

use prost::Message as _;
use stencil_math::DVec2;

use crate::assets::pb;

/// Why the cell mappings could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum CellMappingsError {
	/// The bytes are not a `CellMappings` message.
	#[error("cell mappings protobuf: {0}")]
	Decode(#[from] prost::DecodeError),
	/// An alias names a mapping that is missing or itself an alias.
	#[error("cell mapping {pose}:{element} aliases missing {same_as}:{element}")]
	UnknownAlias {
		/// The aliasing pose.
		pose:    String,
		/// The element both poses map.
		element: String,
		/// The pose it claims to copy.
		same_as: String,
	},
	/// The cell counts do not cover the grid or the offsets.
	#[error("cell mapping {pose}:{element}: counts do not match its grid or offsets")]
	Malformed {
		/// The pose.
		pose:    String,
		/// The element.
		element: String,
	},
}

/// A mapping with its cells resolved to absolute pixel positions.
#[derive(Clone, Debug, Default)]
pub struct CellPixelMapping {
	/// Grid columns.
	cells_x: i32,
	/// Grid rows.
	cells_y: i32,
	/// Row-major cell → start of its pixels in `points`; one extra end entry.
	starts:  Vec<u32>,
	/// Every cell's pixels, in cell order.
	points:  Vec<DVec2>,
}

impl CellPixelMapping {
	fn new(mapping: &pb::CellMapping) -> Option<Self> {
		let cells_x = i32::try_from(mapping.cells_x).ok()?;
		let cells_y = i32::try_from(mapping.cells_y).ok()?;
		if mapping.counts.len() != usize::try_from(cells_x.checked_mul(cells_y)?).ok()? {
			return None;
		}
		let mut starts = Vec::with_capacity(mapping.counts.len() + 1);
		let mut points = Vec::with_capacity(mapping.offsets.len() / 2);
		let mut offsets = mapping.offsets.as_chunks::<2>().0.iter();
		let origin = DVec2::new(f64::from(mapping.origin_x), f64::from(mapping.origin_y));
		for (index, &count) in mapping.counts.iter().enumerate() {
			starts.push(u32::try_from(points.len()).ok()?);
			let index = i32::try_from(index).ok()?;
			let (column, row) = (index % cells_x, index / cells_x);
			for _ in 0..count {
				let &[dx, dy] = offsets.next()?;
				points.push(origin + DVec2::new(f64::from(dx + column), f64::from(dy + row)));
			}
		}
		if offsets.next().is_some() || !mapping.offsets.len().is_multiple_of(2) {
			return None;
		}
		starts.push(u32::try_from(points.len()).ok()?);
		Some(Self { cells_x, cells_y, starts, points })
	}

	/// Top-left corners of the 1×1 pixels cell `(x, y)` paints; `None` for a
	/// cell outside the grid.
	pub fn points(&self, x: i32, y: i32) -> Option<&[DVec2]> {
		if !(0..self.cells_x).contains(&x) || !(0..self.cells_y).contains(&y) {
			return None;
		}
		let index = usize::try_from(y * self.cells_x + x).ok()?;
		let start = self.starts[index] as usize;
		let end = self.starts[index + 1] as usize;
		Some(&self.points[start..end])
	}
}

/// Every cell mapping, by pose and element.
#[derive(Clone, Debug, Default)]
pub struct CellMappings {
	/// pose → element → resolved pixels (aliases share their source's).
	by_pose: HashMap<String, HashMap<String, Arc<CellPixelMapping>>>,
	len:     usize,
}

impl CellMappings {
	/// Decodes `cell-mappings.pb`.
	pub fn from_pb(bytes: &[u8]) -> Result<Self, CellMappingsError> {
		let file = pb::CellMappings::decode(bytes)?;
		let mut mappings = Self::default();
		for mapping in file.mappings {
			let resolved = if mapping.same_as.is_empty() {
				CellPixelMapping::new(&mapping)
					.map(Arc::new)
					.ok_or_else(|| CellMappingsError::Malformed {
						pose:    mapping.pose.clone(),
						element: mapping.element.clone(),
					})?
			} else {
				mappings
					.mapping_arc(&mapping.same_as, &mapping.element)
					.ok_or_else(|| CellMappingsError::UnknownAlias {
						pose:    mapping.pose.clone(),
						element: mapping.element.clone(),
						same_as: mapping.same_as.clone(),
					})?
			};
			let previous = mappings
				.by_pose
				.entry(mapping.pose)
				.or_default()
				.insert(mapping.element, resolved);
			if previous.is_none() {
				mappings.len += 1;
			}
		}
		Ok(mappings)
	}

	/// Number of mappings.
	pub const fn len(&self) -> usize {
		self.len
	}

	/// Whether there are no mappings.
	pub const fn is_empty(&self) -> bool {
		self.len == 0
	}

	fn mapping_arc(&self, pose: &str, element: &str) -> Option<Arc<CellPixelMapping>> {
		self.by_pose.get(pose)?.get(element).map(Arc::clone)
	}

	/// The resolved mapping for `element` in `pose`.
	pub fn mapping(&self, pose: &str, element: &str) -> Option<&CellPixelMapping> {
		self.by_pose.get(pose)?.get(element).map(Arc::as_ref)
	}

	/// The pixels cell `(x, y)` paints: `None` without a mapping, empty for a
	/// cell outside the grid or one that paints nothing.
	pub fn pixels(&self, pose: &str, element: &str, x: i32, y: i32) -> Option<Vec<DVec2>> {
		let mapping = self.mapping(pose, element)?;
		Some(mapping.points(x, y).map_or_default(<[_]>::to_vec))
	}

	/// The design grid size of `element` in `pose`.
	pub fn dimensions(&self, pose: &str, element: &str) -> Option<(i32, i32)> {
		self.mapping(pose, element).map(|m| (m.cells_x, m.cells_y))
	}
}

#[cfg(test)]
mod tests {
	use crate::assets;

	#[test]
	fn representative_lookup_and_missing_behavior() {
		let mappings = assets::cell_mappings();
		assert_eq!(mappings.dimensions("cat-idle-follow-v2", "head"), Some((22, 18)));
		assert_eq!(
			mappings.pixels("cat-idle-follow-v2", "head", 0, 0),
			Some(vec![stencil_math::DVec2::new(3.0, 5.0)])
		);
		assert_eq!(mappings.pixels("cat-idle-follow-v2", "head", 999, 999), Some(vec![]));
		assert_eq!(mappings.pixels("missing-pose", "head", 0, 0), None);
		assert_eq!(mappings.dimensions("cat-idle-follow-v2", "missing-element"), None);
	}

	#[test]
	fn offsets_and_aliases_resolve() {
		let mappings = assets::cell_mappings();
		// Several pixels, some above the origin: offsets are relative to the
		// cell.
		assert_eq!(
			mappings.pixels("jump-ing", "body", 0, 0),
			Some(vec![
				stencil_math::DVec2::new(10.0, 25.0),
				stencil_math::DVec2::new(13.0, 21.0),
				stencil_math::DVec2::new(13.0, 22.0)
			])
		);
		// `sleep-curl` aliases the idle pose's head.
		for (x, y) in [(0, 0), (5, 7), (21, 17)] {
			assert_eq!(
				mappings.pixels("sleep-curl", "head", x, y),
				mappings.pixels("cat-idle-follow-v2", "head", x, y)
			);
		}
		assert_eq!(mappings.dimensions("sleep-curl", "head"), Some((22, 18)));
	}
}
