//! Grid item placement and the implicit grid
//! (<https://www.w3.org/TR/css-grid-1/#placement>), with `grid-auto-flow: row` (sparse).

use std::cmp::{max, min};

use super::{
	item::GridItem,
	types::{MAX_OZ_LINE, MIN_OZ_LINE, OriginZeroLine, Placement, TrackCounts},
};
use crate::geometry::{AbsoluteAxis, InBothAbsAxis, Line};

/// An item's `grid-column` (horizontal) and `grid-row` (vertical) in
/// origin-zero coordinates.
pub(super) type ItemPlacement = InBothAbsAxis<Line<Placement>>;

/// The auto-placement cursor's primary axis: `grid-auto-flow: row` fills each
/// row in turn.
const PRIMARY_AXIS: AbsoluteAxis = AbsoluteAxis::Horizontal;

/// Estimates the column and row counts of the grid. Leading implicit and
/// explicit counts are exact; trailing implicit counts are a lower bound that
/// auto-placement may raise.
pub(super) fn compute_grid_size_estimate(
	explicit_col_count: u16,
	explicit_row_count: u16,
	placements: &[ItemPlacement],
) -> (TrackCounts, TrackCounts) {
	// Iterate over children, producing an estimate of the min and max grid lines
	// (in origin-zero coordinates) along with the span of each item
	let (col_min, col_max, col_max_span, row_min, row_max, row_max_span) =
		get_known_child_positions(placements);

	// Compute *track* count estimates for each axis from:
	//   - The explicit track counts
	//   - The origin-zero coordinate min and max grid line variables
	let negative_implicit_inline_tracks = col_min.implied_negative_implicit_tracks();
	let explicit_inline_tracks = explicit_col_count;
	let mut positive_implicit_inline_tracks =
		col_max.implied_positive_implicit_tracks(explicit_col_count);
	let negative_implicit_block_tracks = row_min.implied_negative_implicit_tracks();
	let explicit_block_tracks = explicit_row_count;
	let mut positive_implicit_block_tracks =
		row_max.implied_positive_implicit_tracks(explicit_row_count);

	// In each axis, adjust positive track estimate if any items have a span that
	// does not fit within the total number of tracks in the estimate
	let tot_inline_tracks =
		negative_implicit_inline_tracks + explicit_inline_tracks + positive_implicit_inline_tracks;
	if tot_inline_tracks < col_max_span {
		positive_implicit_inline_tracks =
			col_max_span - explicit_inline_tracks - negative_implicit_inline_tracks;
	}

	let tot_block_tracks =
		negative_implicit_block_tracks + explicit_block_tracks + positive_implicit_block_tracks;
	if tot_block_tracks < row_max_span {
		positive_implicit_block_tracks =
			row_max_span - explicit_block_tracks - negative_implicit_block_tracks;
	}

	let column_counts = TrackCounts {
		negative_implicit: negative_implicit_inline_tracks,
		explicit:          explicit_inline_tracks,
		positive_implicit: positive_implicit_inline_tracks,
	};
	let row_counts = TrackCounts {
		negative_implicit: negative_implicit_block_tracks,
		explicit:          explicit_block_tracks,
		positive_implicit: positive_implicit_block_tracks,
	};
	(column_counts, row_counts)
}

/// The smallest and largest grid lines the items' placements name, and the
/// largest span of the items placed without a line, per axis (columns, then
/// rows).
fn get_known_child_positions(
	placements: &[ItemPlacement],
) -> (OriginZeroLine, OriginZeroLine, u16, OriginZeroLine, OriginZeroLine, u16) {
	let (mut col_min, mut col_max, mut col_max_span) = (OriginZeroLine(0), OriginZeroLine(0), 0);
	let (mut row_min, mut row_max, mut row_max_span) = (OriginZeroLine(0), OriginZeroLine(0), 0);
	for placement in placements {
		// Note: that the children reference the lines in between (and around) the
		// tracks not tracks themselves, and thus we must subtract 1 to get
		// an accurate estimate of the number of tracks
		let (child_col_min, child_col_max, child_col_span) =
			child_min_line_max_line_span(placement.horizontal);
		let (child_row_min, child_row_max, child_row_span) =
			child_min_line_max_line_span(placement.vertical);

		col_min = min(col_min, child_col_min);
		col_max = max(col_max, child_col_max);
		col_max_span = max(col_max_span, child_col_span);
		row_min = min(row_min, child_row_min);
		row_max = max(row_max, child_row_max);
		row_max_span = max(row_max_span, child_row_span);
	}

	(col_min, col_max, col_max_span, row_min, row_max, row_max_span)
}

/// A conservative estimate of the smallest and largest grid lines one item's
/// placement uses, and its span when it names no line, clamped into the limited
/// grid.
fn child_min_line_max_line_span(
	placement: Line<Placement>,
) -> (OriginZeroLine, OriginZeroLine, u16) {
	use Placement::{Auto, Line, Span};

	// 8.3.1. Grid Placement Conflict Handling
	// A. If the placement for a grid item contains two lines, and the start line
	// is further end-ward than the end line, swap the two lines.
	// B. If the start line is equal to the end line, remove the end line.
	// C. If the placement contains two spans, remove the one contributed by the
	// end grid-placement property.
	// D. If the placement contains only a span for a named line, replace it with
	// a span of 1.

	let min = match (placement.start, placement.end) {
		// Both tracks specified (rules A and B)
		(Line(track1), Line(track2)) => {
			if track1 == track2 {
				track1
			} else {
				min(track1, track2)
			}
		},

		// Start track specified
		(Line(track), Auto | Span(_)) => track,

		// End track specified: an auto start with a definite end resolves to a span of 1
		// ending at that line
		(Auto, Line(track)) => track - 1,
		(Span(span), Line(track)) => track - span,

		// Only spans or autos: spans are accounted for separately
		(Auto | Span(_), Auto | Span(_)) => OriginZeroLine(0),
	};

	let max = match (placement.start, placement.end) {
		// Both tracks specified (rules A and B)
		(Line(track1), Line(track2)) => {
			if track1 == track2 {
				track1 + 1
			} else {
				max(track1, track2)
			}
		},

		// Start track specified
		(Line(track), Auto) => track + 1,
		(Line(track), Span(span)) => track + span,

		// End track specified
		(Auto | Span(_), Line(track)) => track,

		// Only spans or autos: spans are accounted for separately
		(Auto | Span(_), Auto | Span(_)) => OriginZeroLine(0),
	};

	// Calculate span only for indefinitely placed items as we don't need for
	// other items (whose required space will be taken into account by min and
	// max)
	let span = match (placement.start, placement.end) {
		(Auto | Span(_), Auto | Span(_)) => placement.indefinite_span(),
		_ => 1,
	};

	// Clamp the min and max lines into the limited grid so that the estimated
	// implicit track counts stay within the maximum track limit, as placement
	// clamps item placements
	let clamped_min = OriginZeroLine(min.0.max(MIN_OZ_LINE));
	let clamped_max = OriginZeroLine(max.0.min(MAX_OZ_LINE));

	(clamped_min, clamped_max, span)
}

/// How a grid cell came to be occupied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CellOccupancyState {
	/// By an item with a definite position.
	DefinitelyPlaced,
	/// By an item placed by the auto-placement algorithm.
	AutoPlaced,
}

/// A run of occupied cells within one track, in origin-zero lines along the
/// track.
#[derive(Clone, Debug, PartialEq, Eq)]
struct OccupiedInterval {
	/// The cells' start line to end line.
	range: std::ops::Range<i16>,
	/// How every cell in the run is occupied.
	state: CellOccupancyState,
}

impl OccupiedInterval {
	/// Whether the run overlaps `range`.
	const fn overlaps(&self, range: &std::ops::Range<i16>) -> bool {
		self.range.start < range.end && self.range.end > range.start
	}
}

/// The occupied cells of one track: sorted, disjoint runs, touching runs of the
/// same state merged.
#[derive(Clone, Debug, Default)]
struct TrackIntervals {
	/// The runs, in order.
	intervals:             Vec<OccupiedInterval>,
	/// The furthest end line of an auto-placed item starting in this (row)
	/// track: sparse placement never places an item of the row before it.
	auto_placement_cursor: Option<OriginZeroLine>,
}

impl TrackIntervals {
	/// Whether no cell of the track is occupied.
	const fn is_empty(&self) -> bool {
		self.intervals.is_empty()
	}

	/// Sets the cells of `range` to `state`, overwriting cells already occupied.
	fn paint(&mut self, range: std::ops::Range<i16>, state: CellOccupancyState) {
		if range.start >= range.end {
			return;
		}

		// Fast path: the painted range lies entirely after all existing intervals
		// (the common case, as placement queries and inserts mostly advance
		// forwards)
		match self.intervals.last_mut() {
			None => {
				self.intervals.push(OccupiedInterval { range, state });
				return;
			},
			Some(last) if last.range.end <= range.start => {
				if last.state == state && last.range.end == range.start {
					last.range.end = range.end;
				} else {
					self.intervals.push(OccupiedInterval { range, state });
				}
				return;
			},
			_ => {},
		}

		let mut result: Vec<OccupiedInterval> = Vec::with_capacity(self.intervals.len() + 2);

		// Intervals (or partial intervals) entirely before the painted range
		for interval in &self.intervals {
			if interval.range.end <= range.start {
				result.push(interval.clone());
			} else if interval.range.start < range.start {
				result.push(OccupiedInterval {
					range: interval.range.start..range.start,
					state: interval.state,
				});
			}
		}

		// The painted range, merged with the preceding interval if it touches and
		// has the same state
		match result.last_mut() {
			Some(last) if last.state == state && last.range.end == range.start => {
				last.range.end = range.end;
			},
			_ => result.push(OccupiedInterval { range: range.clone(), state }),
		}

		// Intervals (or partial intervals) entirely after the painted range
		for interval in &self.intervals {
			let trimmed = if interval.range.start >= range.end {
				interval.clone()
			} else if interval.range.end > range.end {
				OccupiedInterval { range: range.end..interval.range.end, state: interval.state }
			} else {
				continue;
			};
			match result.last_mut() {
				#[expect(
					clippy::suspicious_operation_groupings,
					reason = "a run continues the last one where it starts at its end"
				)]
				Some(last) if last.state == trimmed.state && last.range.end == trimmed.range.start => {
					last.range.end = trimmed.range.end;
				},
				_ => result.push(trimmed),
			}
		}

		self.intervals = result;
	}

	/// The last occupied cell of the last run overlapping `range` (every search
	/// position before it collides with that run too), or `None` when `range`
	/// is unoccupied.
	fn collision_extent(&self, range: &std::ops::Range<i16>) -> Option<i16> {
		let interval = self
			.intervals
			.iter()
			.rev()
			.take_while(|interval| interval.range.end > range.start)
			.find(|interval| interval.overlaps(range))?;
		Some(interval.range.end - 1)
	}
}

/// The grid's occupied cells during placement, stored per track in both
/// orientations, and its track counts, which grow as items are placed.
pub(super) struct CellOccupancyMatrix {
	/// Column counts.
	columns:          TrackCounts,
	/// Row counts.
	rows:             TrackCounts,
	/// Each row's occupied cells, in column lines.
	row_intervals:    Vec<TrackIntervals>,
	/// Each column's occupied cells, in row lines.
	column_intervals: Vec<TrackIntervals>,
}

impl CellOccupancyMatrix {
	/// An empty grid of the estimated track counts.
	pub(super) fn with_track_counts(columns: TrackCounts, rows: TrackCounts) -> Self {
		Self {
			columns,
			rows,
			row_intervals: vec![TrackIntervals::default(); rows.len()],
			column_intervals: vec![TrackIntervals::default(); columns.len()],
		}
	}

	/// The tracks of `track_axis` (columns for horizontal), each holding its
	/// cells in the other axis' lines.
	fn track_lists(&self, track_axis: AbsoluteAxis) -> &[TrackIntervals] {
		match track_axis {
			AbsoluteAxis::Horizontal => &self.column_intervals,
			AbsoluteAxis::Vertical => &self.row_intervals,
		}
	}

	/// The track counts of `track_type` (columns for horizontal).
	pub(super) const fn track_counts(&self, track_type: AbsoluteAxis) -> TrackCounts {
		match track_type {
			AbsoluteAxis::Horizontal => self.columns,
			AbsoluteAxis::Vertical => self.rows,
		}
	}

	/// Adds implicit tracks at either end of either axis so the spans fit in the
	/// grid.
	fn expand_to_fit_range(
		&mut self,
		row_span: Line<OriginZeroLine>,
		col_span: Line<OriginZeroLine>,
	) {
		// Calculate number of rows and columns missing to accommodate ranges (if
		// any)
		let req_negative_rows = max(-(self.rows.negative_implicit as i16) - row_span.start.0, 0);
		let req_positive_rows = max(row_span.end.0 - self.rows.implicit_end_line().0, 0);
		let req_negative_cols = max(-(self.columns.negative_implicit as i16) - col_span.start.0, 0);
		let req_positive_cols = max(col_span.end.0 - self.columns.implicit_end_line().0, 0);

		// Add empty tracks to the front and/or back of the per-track interval
		// lists. Interval contents are stored in origin-zero coordinates,
		// so they do not need to shift.
		if req_negative_rows > 0 {
			self.row_intervals.splice(
				0..0,
				std::iter::repeat_with(TrackIntervals::default).take(req_negative_rows as usize),
			);
		}
		if req_positive_rows > 0 {
			let new_len = self.row_intervals.len() + req_positive_rows as usize;
			self
				.row_intervals
				.resize(new_len, TrackIntervals::default());
		}
		if req_negative_cols > 0 {
			self.column_intervals.splice(
				0..0,
				std::iter::repeat_with(TrackIntervals::default).take(req_negative_cols as usize),
			);
		}
		if req_positive_cols > 0 {
			let new_len = self.column_intervals.len() + req_positive_cols as usize;
			self
				.column_intervals
				.resize(new_len, TrackIntervals::default());
		}

		self.rows.negative_implicit += req_negative_rows as u16;
		self.rows.positive_implicit += req_positive_rows as u16;
		self.columns.negative_implicit += req_negative_cols as u16;
		self.columns.positive_implicit += req_positive_cols as u16;
	}

	/// Marks the cells of an area occupied, growing the grid to fit it.
	fn mark_area_as(
		&mut self,
		primary_span: Line<OriginZeroLine>,
		secondary_span: Line<OriginZeroLine>,
		value: CellOccupancyState,
	) {
		let (row_span, column_span) = (secondary_span, primary_span);

		self.expand_to_fit_range(row_span, column_span);

		if value == CellOccupancyState::AutoPlaced
			&& primary_span.start < primary_span.end
			&& secondary_span.start < secondary_span.end
		{
			self.advance_auto_placement_cursor(secondary_span.start, primary_span.end);
		}

		let row_range = self.rows.oz_line_range_to_track_range(row_span);
		let col_range = self.columns.oz_line_range_to_track_range(column_span);
		for row_index in row_range {
			self.row_intervals[row_index as usize]
				.paint(column_span.start.0..column_span.end.0, value);
		}
		for column_index in col_range {
			self.column_intervals[column_index as usize]
				.paint(row_span.start.0..row_span.end.0, value);
		}
	}

	/// `None` when the area is unoccupied, else the next search position along
	/// `primary_axis` that does not certainly collide with the cells found
	/// occupied, so the search can jump past collisions rather than advance
	/// one track at a time.
	fn line_area_collision_jump(
		&self,
		primary_axis: AbsoluteAxis,
		primary_span: Line<OriginZeroLine>,
		secondary_span: Line<OriginZeroLine>,
	) -> Option<OriginZeroLine> {
		let track_lists = self.track_lists(primary_axis.other_axis());
		let secondary_counts = self.track_counts(primary_axis.other_axis());
		let secondary_range = secondary_counts.oz_line_range_to_track_range(secondary_span);

		// Out of bounds cells are considered unoccupied, so clamp the secondary
		// range to the tracks which actually exist
		let secondary_start = max(secondary_range.start, 0);
		let secondary_end = min(secondary_range.end, track_lists.len() as i16);

		let primary_range = primary_span.start.0..primary_span.end.0;

		let mut extent: Option<i16> = None;
		for secondary_index in secondary_start..secondary_end {
			let Some(cell) = track_lists[secondary_index as usize].collision_extent(&primary_range)
			else {
				continue;
			};
			extent = Some(match extent {
				None => cell,
				Some(best) => max(best, cell),
			});
		}

		extent.map(|cell| OriginZeroLine(cell + 1))
	}

	/// `None` when every row of `span` is empty, else the line after the last
	/// non-empty one: an item spanning every column fits only in a stripe of
	/// empty rows.
	fn occupied_row_jump(&self, span: Line<OriginZeroLine>) -> Option<OriginZeroLine> {
		let counts = self.rows;
		let track_lists = &self.row_intervals;
		let range = counts.oz_line_range_to_track_range(span);
		let start = max(range.start, 0);
		let end = min(range.end, track_lists.len() as i16);
		let found = (start..end)
			.rev()
			.find(|&index| !track_lists[index as usize].is_empty());
		found.map(|track_index| counts.track_to_prev_oz_line(track_index as u16) + 1)
	}

	/// The sparse placement cursor of the row starting at `start_at`.
	fn auto_placement_cursor(&self, start_at: OriginZeroLine) -> Option<OriginZeroLine> {
		let track_computed_index = self.rows.oz_line_to_next_track(start_at);
		if track_computed_index < 0 || track_computed_index >= self.row_intervals.len() as i16 {
			// Index out of bounds: no tracks to search
			return None;
		}
		self.row_intervals[track_computed_index as usize].auto_placement_cursor
	}

	/// Advances the sparse placement cursor of the row starting at
	/// `secondary_start` (which exists) to at least `primary_end`.
	fn advance_auto_placement_cursor(
		&mut self,
		secondary_start: OriginZeroLine,
		primary_end: OriginZeroLine,
	) {
		let track_index = self.rows.oz_line_to_next_track(secondary_start) as usize;
		let cursor = &mut self.row_intervals[track_index].auto_placement_cursor;
		*cursor = max(*cursor, Some(primary_end));
	}
}

/// Places the items (in document order, `placements[i]` holding `items[i]`'s
/// placement) in the grid, adding implicit tracks as needed
/// (<https://www.w3.org/TR/css-grid-1/#auto-placement-algo>).
pub(super) fn place_grid_items(
	cell_occupancy_matrix: &mut CellOccupancyMatrix,
	items: &mut [GridItem],
	placements: &[ItemPlacement],
) {
	debug_assert_eq!(items.len(), placements.len(), "one placement per item");
	let primary_axis = PRIMARY_AXIS;
	let secondary_axis = primary_axis.other_axis();

	// 1. Place children with definite positions
	for (item, &placement) in items.iter_mut().zip(placements) {
		if !(placement.horizontal.is_definite() && placement.vertical.is_definite()) {
			continue;
		}
		let (primary_span, secondary_span) = place_definite_grid_item(placement);
		record_grid_placement(
			cell_occupancy_matrix,
			item,
			primary_span,
			secondary_span,
			CellOccupancyState::DefinitelyPlaced,
		);
	}

	// 2. Place remaining children with definite secondary axis positions
	for (item, &placement) in items.iter_mut().zip(placements) {
		if !placement.get(secondary_axis).is_definite() || placement.get(primary_axis).is_definite() {
			continue;
		}
		let (primary_span, secondary_span) =
			place_definite_secondary_axis_item(cell_occupancy_matrix, placement);
		record_grid_placement(
			cell_occupancy_matrix,
			item,
			primary_span,
			secondary_span,
			CellOccupancyState::AutoPlaced,
		);
	}

	// 3. Determine the number of columns in the implicit grid: already accounted
	//    for by the grid size estimate (3.1, 3.3) and by `expand_to_fit_range`
	//    as items are recorded (3.2).

	// 4. Position the remaining grid items (which either have definite position
	//    only in the secondary axis or indefinite positions in both axis)
	let primary_axis_grid_start_line = cell_occupancy_matrix
		.track_counts(primary_axis)
		.implicit_start_line();
	let secondary_axis_grid_start_line = cell_occupancy_matrix
		.track_counts(secondary_axis)
		.implicit_start_line();
	let mut grid_position = (primary_axis_grid_start_line, secondary_axis_grid_start_line);
	for (item, &placement) in items.iter_mut().zip(placements) {
		if placement.get(secondary_axis).is_definite() {
			continue;
		}

		let (primary_span, secondary_span) =
			place_indefinitely_positioned_item(cell_occupancy_matrix, placement, grid_position);
		record_grid_placement(
			cell_occupancy_matrix,
			item,
			primary_span,
			secondary_span,
			CellOccupancyState::AutoPlaced,
		);

		// Sparse placement: the next item is placed after this one
		grid_position = (primary_span.end, secondary_span.start);
	}
}

/// The primary and secondary axis lines of an item placed by lines in both
/// axes.
fn place_definite_grid_item(
	placement: ItemPlacement,
) -> (Line<OriginZeroLine>, Line<OriginZeroLine>) {
	let primary_span = placement.get(PRIMARY_AXIS).resolve_definite_grid_lines();
	let secondary_span = placement
		.get(PRIMARY_AXIS.other_axis())
		.resolve_definite_grid_lines();
	(primary_span, secondary_span)
}

/// Step 2: places an item with a definite row at the first free position of
/// that row past the items already auto-placed in it.
fn place_definite_secondary_axis_item(
	cell_occupancy_matrix: &CellOccupancyMatrix,
	placement: ItemPlacement,
) -> (Line<OriginZeroLine>, Line<OriginZeroLine>) {
	let primary_axis = PRIMARY_AXIS;
	let secondary_axis = primary_axis.other_axis();
	let primary_axis_grid_start_line = cell_occupancy_matrix
		.track_counts(primary_axis)
		.implicit_start_line();

	let secondary_axis_placement = placement.get(secondary_axis).resolve_definite_grid_lines();
	let starting_position = cell_occupancy_matrix
		.auto_placement_cursor(secondary_axis_placement.start)
		.unwrap_or(primary_axis_grid_start_line);
	let primary_axis_span = placement.get(primary_axis).indefinite_span();

	let mut position: OriginZeroLine = starting_position;
	loop {
		let primary_axis_placement = resolve_indefinite_grid_span(position, primary_axis_span);

		let collision = cell_occupancy_matrix.line_area_collision_jump(
			primary_axis,
			primary_axis_placement,
			secondary_axis_placement,
		);

		match collision {
			None => return (primary_axis_placement, secondary_axis_placement),
			Some(next_position) => position = next_position,
		}
	}
}

/// Step 4: places an item without a definite row from the cursor
/// `grid_position`.
fn place_indefinitely_positioned_item(
	cell_occupancy_matrix: &CellOccupancyMatrix,
	placement: ItemPlacement,
	grid_position: (OriginZeroLine, OriginZeroLine),
) -> (Line<OriginZeroLine>, Line<OriginZeroLine>) {
	let primary_axis = PRIMARY_AXIS;
	let secondary_axis = primary_axis.other_axis();

	let primary_placement_style = placement.get(primary_axis);
	let secondary_placement_style = placement.get(secondary_axis);

	let secondary_span = secondary_placement_style.indefinite_span();
	let has_definite_primary_axis_position = primary_placement_style.is_definite();
	let primary_axis_grid_start_line = cell_occupancy_matrix
		.track_counts(primary_axis)
		.implicit_start_line();
	let primary_axis_grid_end_line = cell_occupancy_matrix
		.track_counts(primary_axis)
		.implicit_end_line();

	let (mut primary_idx, mut secondary_idx) = grid_position;

	if has_definite_primary_axis_position {
		let primary_span = primary_placement_style.resolve_definite_grid_lines();

		// Compute secondary axis starting position for search
		if primary_span.start < primary_idx {
			secondary_idx = advance_position(secondary_idx);
		}

		// Item has fixed primary axis position: so we simply increment the
		// secondary axis position until we find a space that the item fits
		// in
		loop {
			let secondary_span = resolve_indefinite_grid_span(secondary_idx, secondary_span);

			// If area is occupied, jump the index past the collision and try again
			let collision = cell_occupancy_matrix.line_area_collision_jump(
				secondary_axis,
				secondary_span,
				primary_span,
			);
			if let Some(next_position) = collision {
				secondary_idx = next_position;
				continue;
			}

			// Once we find a free space, return that position
			return (primary_span, secondary_span);
		}
	}

	let primary_span = primary_placement_style.indefinite_span();

	// Whether the item spans every track in the primary axis. Such an item can
	// only be placed at the primary axis grid start, in a stripe of entirely
	// unoccupied tracks.
	let spans_all_primary_tracks =
		primary_span as usize >= cell_occupancy_matrix.track_counts(primary_axis).len();

	// Item does not have any fixed axis, so we search along the primary axis
	// until we hit the end of the already existent tracks, and then we reset
	// the primary axis back to zero and increment the secondary axis index.
	// We continue in this vein until we find a space that the item fits in.
	loop {
		let primary_span = resolve_indefinite_grid_span(primary_idx, primary_span);
		let secondary_span = resolve_indefinite_grid_span(secondary_idx, secondary_span);

		// If the primary index is out of bounds, then increment the secondary
		// index and reset the primary index back to the start of the grid
		let primary_out_of_bounds = primary_span.end > primary_axis_grid_end_line;
		if primary_out_of_bounds {
			// If the span is out of bounds even at the search start position then
			// it can never fit, as searching only ever moves the span
			// further away from the start of the grid. Bail out and let
			// `record_grid_placement` clamp the placement into the
			// limited grid
			if primary_idx == primary_axis_grid_start_line {
				return (primary_span, secondary_span);
			}
			secondary_idx = advance_position(secondary_idx);
			primary_idx = primary_axis_grid_start_line;
			continue;
		}

		// If the item spans every primary axis track, it fits if and only if all
		// of the secondary axis tracks it spans are entirely unoccupied.
		// Jump the secondary index past any non-empty tracks in the spanned
		// stripe.
		if spans_all_primary_tracks {
			match cell_occupancy_matrix.occupied_row_jump(secondary_span) {
				Some(next_position) => {
					secondary_idx = next_position;
					primary_idx = primary_axis_grid_start_line;
					continue;
				},
				None => return (primary_span, secondary_span),
			}
		}

		// If area is occupied, jump the primary index past the collision and try
		// again
		let collision =
			cell_occupancy_matrix.line_area_collision_jump(primary_axis, primary_span, secondary_span);
		if let Some(next_position) = collision {
			primary_idx = next_position;
			continue;
		}

		// Once we find a free space that's in bounds, return that position
		return (primary_span, secondary_span);
	}
}

/// The cursor advanced by one track.
const fn advance_position(position: OriginZeroLine) -> OriginZeroLine {
	OriginZeroLine(position.0.saturating_add(1))
}

/// An indefinite span of `span` tracks starting at `position`.
fn resolve_indefinite_grid_span(position: OriginZeroLine, span: u16) -> Line<OriginZeroLine> {
	let position = i32::from(position.0);
	let span = i32::from(span);
	let line =
		|value: i32| OriginZeroLine(value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16);
	Line { start: line(position), end: line(position + span) }
}

/// A placement clamped into the limited grid, spanning at least one track
/// (<https://www.w3.org/TR/css-grid-1/#overlarge-grids>).
fn clamp_span_to_limited_grid(span: Line<OriginZeroLine>) -> Line<OriginZeroLine> {
	let start = span.start.0.clamp(MIN_OZ_LINE, MAX_OZ_LINE - 1);
	let end = span.end.0.clamp(start + 1, MAX_OZ_LINE);
	Line { start: OriginZeroLine(start), end: OriginZeroLine(end) }
}

/// Records an item's placement in the occupancy matrix and on the item.
fn record_grid_placement(
	cell_occupancy_matrix: &mut CellOccupancyMatrix,
	item: &mut GridItem,
	primary_span: Line<OriginZeroLine>,
	secondary_span: Line<OriginZeroLine>,
	placement_type: CellOccupancyState,
) {
	// Clamp placements into the limited grid to prevent arithmetic overflow when
	// growing the implicit grid
	let primary_span = clamp_span_to_limited_grid(primary_span);
	let secondary_span = clamp_span_to_limited_grid(secondary_span);

	// Mark area of grid as occupied
	cell_occupancy_matrix.mark_area_as(primary_span, secondary_span, placement_type);

	// Record placement on the item
	item.column = primary_span;
	item.row = secondary_span;
}
