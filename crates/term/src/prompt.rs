//! The native prompt's header, laid out directly in terminal cells.

use crate::{
	Color, Pen, Run,
	width::{Segmenter, cluster_width},
};

/// The two sides of a prompt header, each in reading order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct PromptBar {
	/// Segments from the left edge.
	pub left:  Vec<PromptPart>,
	/// Segments against the right edge, status first by default.
	pub right: Vec<PromptPart>,
}

/// A segment without its divider or cap.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct PromptPart {
	/// Plain text including padding.
	pub text: String,
	/// The text style and the segment's background.
	pub pen:  Pen,
}

impl PromptPart {
	/// Each segment pays for one divider or, at the gap, a solid cap.
	fn cost(&self) -> usize {
		1 + cells(&self.text)
			.map(|(_, w)| usize::from(w))
			.sum::<usize>()
	}
}

impl PromptBar {
	/// The empty input row of a startup preview, never written to the PTY grid.
	#[must_use]
	pub fn preview_input(cols: u16) -> Vec<Run> {
		let mut row = Row::default();
		let frame = Pen { fg: Color::Indexed(8), ..Pen::default() };
		for ch in ["╰", "─", " "]
			.into_iter()
			.take(usize::from(cols.saturating_sub(1)))
		{
			row.cell(ch, 1, frame);
		}
		if row.col + 2 < cols {
			row.col = cols - 2;
			row.width = 0;
			row.put("─╯", frame);
		}
		row.runs
	}

	/// Fit the header to one full row. Keep the leading segment on each
	/// side before adding other segments, left first. Only the directory
	/// can be shortened; keep its leaf rather than its ancestors.
	#[must_use]
	pub fn runs(&self, cols: u16) -> Vec<Run> {
		let frame = Pen { fg: Color::Indexed(8), ..Pen::default() };
		let mut row = Row::default();
		let cols = usize::from(cols);
		if cols < 4 {
			row.put(["", "╭", "╭╮", "╭─╮"][cols], frame);
			return row.runs;
		}

		let mut room = cols - 4;
		// A leading icon-only badge gives way to the directory on narrow
		// panes. Keep the directory's leaf even if its parents won't fit.
		let status = self.right.first().map_or(0, PromptPart::cost);
		let parts = match self.left.as_slice() {
			[icon, rest @ ..]
				if !rest.is_empty()
					&& icon.text.trim().chars().count() == 1
					&& icon.cost() + rest[0].cost() + status > room =>
			{
				rest
			},
			parts => parts,
		};
		let dir = parts.first().map_or(0, PromptPart::cost);
		let mut right = 0;
		if status > 0 && dir.min(6) + status <= room {
			right = 1;
			room -= status;
		}
		let mut left = 0;
		let cut = dir.saturating_sub(room);
		if dir > 0 && room >= 2 {
			room = room.saturating_sub(dir);
			left = 1 + fit(&parts[1..], &mut room);
		}
		if right > 0 {
			right += fit(&self.right[1..], &mut room);
		}

		row.put("╭─", frame);
		for (i, part) in parts[..left].iter().enumerate() {
			if i > 0 {
				row.cell("\u{e0b1}", 1, Pen { bg: part.pen.bg, ..frame });
			}
			if cut > 0 {
				// Cutting through a wide cell gives its spare column to the gap.
				let mut skip = cut + 1;
				let mut text = part.text.as_str();
				if dir - cut <= 4
					&& let Some(unpadded) = text.strip_suffix(' ')
				{
					text = unpadded;
					skip -= 1;
				}
				row.cell("…", 1, part.pen);
				for (cluster, width) in cells(text) {
					if skip == 0 {
						row.cell(cluster, width, part.pen);
					} else {
						room += usize::from(width).saturating_sub(skip);
						skip = skip.saturating_sub(usize::from(width));
					}
				}
			} else {
				row.put(&part.text, part.pen);
			}
			if i + 1 == left {
				row.cell("\u{e0b0}", 1, Pen { fg: part.pen.bg, ..frame });
			}
		}
		for _ in 0..room {
			row.cell("─", 1, frame);
		}
		for (i, part) in self.right[..right].iter().enumerate() {
			if i == 0 {
				row.cell("\u{e0b2}", 1, Pen { fg: part.pen.bg, ..frame });
			} else {
				row.cell("\u{e0b3}", 1, Pen { bg: part.pen.bg, ..frame });
			}
			row.put(&part.text, part.pen);
		}
		row.put("─╮", frame);
		row.runs
	}
}

/// How many more whole segments fit, debiting them from `room`.
fn fit(parts: &[PromptPart], room: &mut usize) -> usize {
	for (i, part) in parts.iter().enumerate() {
		let cost = part.cost();
		if cost > *room {
			return i;
		}
		*room -= cost;
	}
	parts.len()
}

/// Use the same cell boundaries and presentation widths as the screen.
fn cells(text: &str) -> impl Iterator<Item = (&str, u16)> {
	let mut segmenter = Segmenter::new();
	let mut start = 0;
	text
		.char_indices()
		.filter_map(move |(i, c)| (!segmenter.step(c)).then_some(i))
		.chain(std::iter::once(text.len()))
		.filter_map(move |end| {
			let cluster = &text[start..end];
			start = end;
			let width = cluster_width(cluster);
			(width > 0).then_some((cluster, u16::from(width)))
		})
}

#[derive(Default)]
struct Row {
	runs:  Vec<Run>,
	col:   u16,
	width: u16,
}

impl Row {
	fn put(&mut self, text: &str, pen: Pen) {
		for (cluster, width) in cells(text) {
			self.cell(cluster, width, pen);
		}
	}

	/// A run has one cell width. Only allocate a byte-offset table once a
	/// cell contains more than one scalar, just as in `Screen::runs`.
	fn cell(&mut self, cluster: &str, width: u16, pen: Pen) {
		if self.width != width || self.runs.last().is_none_or(|run| run.pen != pen) {
			self.width = width;
			self.runs.push(Run {
				text: String::new(),
				clusters: Vec::new(),
				pen,
				link: 0,
				mark: 0,
				selected: false,
				col: self.col,
				cols: 0,
				multicell: None,
			});
		}
		let run = self.runs.last_mut().expect("started a prompt run");
		if run.clusters.is_empty() && cluster.chars().nth(1).is_some() {
			run.clusters
				.extend(run.text.char_indices().map(|(i, _)| i as u32));
			run.clusters.push(run.text.len() as u32);
		} else if !run.clusters.is_empty() {
			run.clusters.push(run.text.len() as u32);
		}
		run.text.push_str(cluster);
		run.cols += width;
		self.col += width;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn part(text: &str, bg: u8) -> PromptPart {
		PromptPart { text: text.to_owned(), pen: Pen { bg: Color::Indexed(bg), ..Pen::default() } }
	}

	fn line(bar: &PromptBar, cols: u16) -> String {
		let mut text = String::new();
		let mut col = 0;
		for run in bar.runs(cols) {
			assert_eq!(run.col, col);
			assert_eq!(usize::from(run.cols), xutf::width_str(&run.text));
			col += run.cols;
			text.push_str(&run.text);
		}
		assert_eq!(col, cols);
		text
	}

	#[test]
	fn header_pins_mixed_widths_and_caps_to_their_cells() {
		let bar = PromptBar {
			left:  vec![part(" a\u{301}界 ", 1), part(" v ", 2)],
			right: vec![part(" ! ", 3), part(" t ", 4)],
		};
		assert_eq!(line(&bar, 24), "╭─ a\u{301}界 \u{e0b1} v \u{e0b0}──\u{e0b2} ! \u{e0b3} t ─╮");
		let runs = bar.runs(24);
		let at = |col| runs.iter().find(|r| r.col == col).unwrap();
		assert_eq!(at(2).clusters, [0, 1]);
		assert_eq!((at(4).text.as_str(), at(4).cols), ("界", 2));
		assert_eq!(at(11).pen.fg, Color::Indexed(2));
		assert_eq!(at(12).pen.fg, Color::Indexed(8));
		assert_eq!(at(14).pen.fg, Color::Indexed(3));
		assert_eq!(line(&bar, 18), "╭─ a\u{301}界 \u{e0b1} v \u{e0b0}\u{e0b2} ! ─╮");
		assert_eq!(line(&bar, 14), "╭─ a\u{301}界 \u{e0b0}\u{e0b2} ! ─╮");
	}

	#[test]
	fn directory_outlives_the_os_badge_on_a_narrow_pane() {
		let bar = PromptBar {
			left:  vec![part(" \u{f179} ", 1), part(" ~/project/leaf ", 2)],
			right: vec![part(" ! ", 3)],
		};
		let text = line(&bar, 16);
		assert!(text.contains("leaf") && text.contains('!'));
		assert!(!text.contains('\u{f179}'));
	}

	#[test]
	fn clipping_keeps_the_directory_tail_and_never_splits_a_cell() {
		let bar =
			PromptBar { left: vec![part(" ~/parent/界e\u{301} ", 1)], right: vec![part(" ! ", 2)] };
		assert_eq!(line(&bar, 14), "╭─…界e\u{301} \u{e0b0}\u{e0b2} ! ─╮");
		assert_eq!(line(&bar, 9), "╭─…e\u{301} \u{e0b0}──╮");
		assert_eq!(line(&bar, 7), "╭─…e\u{301}\u{e0b0}─╮");
		for (cols, expected) in ["", "╭", "╭╮", "╭─╮", "╭──╮", "╭───╮", "╭─…\u{e0b0}─╮"]
			.into_iter()
			.enumerate()
		{
			assert_eq!(line(&bar, cols as u16), expected);
		}
	}
}
