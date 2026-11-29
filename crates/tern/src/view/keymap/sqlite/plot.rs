//! Plot chords: `sqlite.plot.ID` keymap actions that run in the Plot sheet
//! of the focused SQLite block (`crate::view::sqlite::plot` runs them) while
//! it shows. DB4S binds only Copy (Ctrl+C on the plot), which Tern's ⌘C
//! already does while the chart has focus; the rest are menu and palette
//! actions without default keys.

/// A Plot action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
	/// Copy the chart as an image.
	Copy,
	/// Save the chart as PNG, JPG or SVG.
	Save,
	/// Fetch every row and redraw.
	LoadAll,
	/// Fit the chart to its data again.
	Reset,
	/// Show or hide the legend.
	Legend,
	/// Stack bars instead of grouping them.
	Stacked,
	/// Fixed number format on the axes.
	Fixed,
	/// Logarithmic X axis.
	LogX,
	/// Logarithmic Y axes.
	LogY,
}

impl Key {
	/// Every action, in palette order.
	pub const ALL: [Self; 9] = [
		Self::Copy,
		Self::Save,
		Self::LoadAll,
		Self::Reset,
		Self::Legend,
		Self::Stacked,
		Self::Fixed,
		Self::LogX,
		Self::LogY,
	];

	/// Its name after `sqlite.plot.`.
	pub const fn id(self) -> &'static str {
		match self {
			Self::Copy => "copy",
			Self::Save => "save",
			Self::LoadAll => "load_all",
			Self::Reset => "reset",
			Self::Legend => "legend",
			Self::Stacked => "stacked",
			Self::Fixed => "fixed",
			Self::LogX => "log_x",
			Self::LogY => "log_y",
		}
	}

	/// What the palette and the Keyboard page call it.
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Copy => stencil_i18n::tr!("files_carly.keymap_sqlite_plot.plot_copy_image"),
			Self::Save => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_plot.plot_save_as_png_jpg_or_svg")
			},
			Self::LoadAll => stencil_i18n::tr!("files_carly.keymap_sqlite_plot.plot_load_all_data"),
			Self::Reset => stencil_i18n::tr!("files_carly.keymap_sqlite_plot.plot_reset_view"),
			Self::Legend => stencil_i18n::tr!("files_carly.keymap_sqlite_plot.plot_show_legend"),
			Self::Stacked => stencil_i18n::tr!("files_carly.keymap_sqlite_plot.plot_stacked_bars"),
			Self::Fixed => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_plot.plot_fixed_number_format")
			},
			Self::LogX => stencil_i18n::tr!("files_carly.keymap_sqlite_plot.plot_logarithmic_scale_x"),
			Self::LogY => stencil_i18n::tr!("files_carly.keymap_sqlite_plot.plot_logarithmic_scale_y"),
		}
	}
}

/// Default keys.
pub const DEFAULTS: &[(&str, Key)] = &[];
