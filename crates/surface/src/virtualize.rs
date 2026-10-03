//! Variable-height content windows shared by nested flows and Markdown chunks.

use std::ops::Range;

/// Cached extents and prefix positions; measurements update the index once per
/// fit.
#[derive(Default)]
pub(crate) struct Window {
	heights: Vec<f32>,
	prefix:  Vec<f32>,
	gap:     f32,
	dirty:   bool,
}

/// Mounted indices and the space replacing omitted content.
pub(crate) struct Slice {
	/// Visible content and its overscan.
	pub range: Range<usize>,
	/// Spacer above the window, excluding its following CSS gap.
	pub above: f32,
	/// Spacer below the window, excluding its preceding CSS gap.
	pub below: f32,
}

impl Window {
	/// Keeps `len` extent slots; new items start unmeasured.
	pub fn resize(&mut self, len: usize) {
		if self.heights.len() != len {
			self.heights.resize(len, 0.0);
			self.dirty = true;
		}
	}

	/// An item's estimated or measured height in window pixels.
	pub fn height(&self, index: usize) -> f32 {
		self.heights[index]
	}

	/// Sets an estimated or measured border-box height in window pixels.
	pub fn set(&mut self, index: usize, height: f32) -> bool {
		let height = height.max(0.0);
		if self.heights[index] == height {
			return false;
		}
		self.heights[index] = height;
		self.dirty = true;
		true
	}

	/// Changes the gap between content items, in window pixels.
	pub fn gap(&mut self, gap: f32) {
		let gap = gap.max(0.0);
		if self.gap != gap {
			self.gap = gap;
			self.dirty = true;
		}
	}

	/// Rebuilds the prefix index only after extents changed.
	fn index(&mut self) {
		if !self.dirty && self.prefix.len() == self.heights.len() + 1 {
			return;
		}
		self.prefix.clear();
		self.prefix.push(0.0);
		let mut top = 0.0;
		for (index, &height) in self.heights.iter().enumerate() {
			top += height;
			if index + 1 < self.heights.len() {
				top += self.gap;
			}
			self.prefix.push(top);
		}
		self.dirty = false;
	}

	/// The full content height, including gaps.
	pub fn total(&mut self) -> f32 {
		self.index();
		self.prefix.last().copied().unwrap_or(0.0)
	}

	/// An item's estimated or measured position from the flow's top.
	pub fn top(&mut self, index: usize) -> f32 {
		self.index();
		self.prefix[index]
	}

	/// Selects intersecting items, without mounting overscan for an invisible
	/// interval.
	pub fn slice(&mut self, bounds: (f32, f32), over: f32) -> Slice {
		self.index();
		let total = self.prefix.last().copied().unwrap_or(0.0);
		if bounds.1 <= bounds.0 {
			return Slice { range: 0..0, above: 0.0, below: total };
		}
		let len = self.heights.len();
		let start = self.prefix[1..].partition_point(|&end| {
			let edge = if end < total { end - self.gap } else { end };
			edge < bounds.0 - over
		});
		let end = self.prefix[..len].partition_point(|&top| top <= bounds.1 + over);
		self.span(start.min(end)..end)
	}

	/// [`Self::slice`], keeping the items mounted (`held`) while they still
	/// cover it and reach no further than three overscans: a viewport moving
	/// a little (as a scroll anchor corrects it) then mounts and unmounts
	/// nothing at the window's edges, where items settling to new heights
	/// would move it again.
	pub fn slice_holding(&mut self, bounds: (f32, f32), over: f32, held: Range<usize>) -> Slice {
		let need = self.slice(bounds, over);
		if held.is_empty() || need.range.is_empty() || held.end > self.heights.len() {
			return need;
		}
		let hold = self.slice(bounds, over * 3.0).range;
		let covers = held.start <= need.range.start && need.range.end <= held.end;
		if covers && hold.start <= held.start && held.end <= hold.end {
			return self.span(held);
		}
		need
	}

	/// `range` mounted, with the space of the items around it.
	fn span(&mut self, range: Range<usize>) -> Slice {
		self.index();
		let total = self.prefix.last().copied().unwrap_or(0.0);
		let occupied = !range.is_empty();
		let above = (self.prefix[range.start]
			- if occupied && range.start > 0 {
				self.gap
			} else {
				0.0
			})
		.max(0.0);
		let below = (total - self.prefix[range.end]).max(0.0);
		Slice { range, above, below }
	}
}

#[cfg(test)]
mod tests {
	use super::Window;

	#[test]
	fn gaps_and_omitted_extents_preserve_height_across_windows() {
		let mut window = Window::default();
		window.resize(4);
		window.gap(2.0);
		for (index, height) in [10.0, 20.0, 30.0, 40.0].into_iter().enumerate() {
			window.set(index, height);
		}
		assert_eq!(window.total(), 106.0);
		let middle = window.slice((34.0, 60.0), 0.0);
		assert_eq!(middle.range, 2..3);
		assert_eq!(middle.above + 2.0, window.top(2));
		assert_eq!(middle.above + 2.0 + 30.0 + 2.0 + middle.below, window.total());
		let hidden = window.slice((0.0, 0.0), 100.0);
		assert!(hidden.range.is_empty());
		assert_eq!(hidden.above + hidden.below, window.total());
		window.set(0, 25.0);
		assert_eq!(window.top(2), 49.0);
		assert_eq!(window.total(), 121.0);
		assert_eq!(window.slice((200.0, 300.0), 0.0).range, 4..4);
	}
}
