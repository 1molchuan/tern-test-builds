//! Mouse cursor shapes.

use std::fmt;

/// Declares [`Cursor`] from its CSS keywords.
macro_rules! cursors {
	($($variant:ident => $name:literal,)*) => {
		/// Mouse cursors a document requests and hosts show: every CSS `cursor`
		/// keyword but `auto` (resolved to `default` or `text`), and a turned
		/// rotate cursor CSS has no keyword for.
		///
		/// A host without a matching system cursor shows the closest one (the
		/// web passes the keyword through and draws the rotate cursor as an
		/// SVG `url()`).
		#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
		pub enum Cursor {
			/// `default`: the arrow.
			#[default]
			Default,
			$(
				#[doc = concat!("`", $name, "`.")]
				$variant,
			)*
			/// A rotate cursor (a curved double arrow) turned this many
			/// degrees clockwise from its pose at a box's top-left corner,
			/// where its arc bulges up and left: a multiple of
			/// [`Cursor::ROTATE_STEP`] below 360 ([`Cursor::rotate`]).
			/// Desktop hosts draw it at the display's scale and cache each
			/// angle they draw.
			Rotate(u16),
		}

		impl Cursor {
			/// Every CSS keyword cursor, `Default` first.
			pub const ALL: &[Self] = &[Self::Default, $(Self::$variant,)*];

			/// The CSS `cursor` keyword, which the web host sets as is and
			/// Linux cursor themes (Adwaita, Breeze, …) name their cursors
			/// after; [`Cursor::Rotate`], which has none, names `grab`, its
			/// stand-in where no rotate image can show.
			pub const fn name(self) -> &'static str {
				match self {
					Self::Default => "default",
					$(Self::$variant => $name,)*
					Self::Rotate(_) => "grab",
				}
			}
		}
	};
}

cursors! {
	None => "none",
	ContextMenu => "context-menu",
	Help => "help",
	Pointer => "pointer",
	Progress => "progress",
	Wait => "wait",
	Cell => "cell",
	Crosshair => "crosshair",
	Text => "text",
	VerticalText => "vertical-text",
	Alias => "alias",
	Copy => "copy",
	Move => "move",
	NoDrop => "no-drop",
	NotAllowed => "not-allowed",
	Grab => "grab",
	Grabbing => "grabbing",
	AllScroll => "all-scroll",
	ColResize => "col-resize",
	RowResize => "row-resize",
	NResize => "n-resize",
	EResize => "e-resize",
	SResize => "s-resize",
	WResize => "w-resize",
	NeResize => "ne-resize",
	NwResize => "nw-resize",
	SeResize => "se-resize",
	SwResize => "sw-resize",
	EwResize => "ew-resize",
	NsResize => "ns-resize",
	NeswResize => "nesw-resize",
	NwseResize => "nwse-resize",
	ZoomIn => "zoom-in",
	ZoomOut => "zoom-out",
}

impl Cursor {
	/// The angle step (degrees) [`Cursor::Rotate`] turns by: fine enough to
	/// follow a rotation smoothly, coarse enough that hosts cache every
	/// image they draw.
	pub const ROTATE_STEP: u16 = 5;

	/// The rotate cursor turned `radians` clockwise (screen axes, y down)
	/// from its top-left-corner pose, to the nearest [`Self::ROTATE_STEP`].
	#[must_use]
	pub fn rotate(radians: f64) -> Self {
		let step = f64::from(Self::ROTATE_STEP);
		let degrees = ((radians.to_degrees() / step).round() * step).rem_euclid(360.0);
		// In `0..=360` (NaN saturates to 0), so the cast is exact.
		let degrees = degrees as u16 % 360;
		Self::Rotate(degrees)
	}
}

/// The CSS keyword, or `rotate(<degrees>deg)` for [`Cursor::Rotate`] (as
/// headless `stats` reports it).
impl fmt::Display for Cursor {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Rotate(degrees) => write!(f, "rotate({degrees}deg)"),
			cursor => f.write_str(cursor.name()),
		}
	}
}
