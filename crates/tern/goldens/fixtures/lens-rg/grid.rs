//! The `lens-rg` golden's search tree: its `rg -n` finds three matches in
//! two files.

/// Column widths of a table, measured once per layout.
pub struct Table {
	pub columns: Vec<f32>,
}

impl Table {
	/// The width of every track, fixed columns first.
	pub fn track_widths(&self, available: f32) -> Vec<f32> {
		let fixed: f32 = self.columns.iter().sum();
		let spare = (available - fixed).max(0.0);
		self.columns.iter().map(|w| w + spare / self.columns.len() as f32).collect()
	}
}

/// Tracks of a grid that only sizes its rows.
pub fn track_widths_rows_only(count: usize) -> Vec<f32> {
	vec![0.0; count]
}
