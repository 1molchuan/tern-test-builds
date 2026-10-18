//! [`Command`]s: names, menu labels, default keys, and running them.
//!
//! # Default keys
//!
//! In Tern's keymap syntax (`cmd` is ⌘ on Apple keyboards and Ctrl on
//! PCs; `apple:`/`pc:` rows bind on one keyboard only):
//!
//! | Keys | Command |
//! |---|---|
//! | `v` `s` `d` `h` `x` `k` `a` `l` `p` `t` `r` `o` | select, lasso, draw, highlight, eraser, laser, arrow, line, polygon, text, rectangle, ellipse |
//! | `q` | tool lock |
//! | `cmd+z`; `apple:shift+cmd+z`, `pc:ctrl+y` | undo; redo |
//! | `cmd+d`, `cmd+a` | duplicate, select all |
//! | `cmd+g`, `shift+cmd+g` | group, ungroup |
//! | `shift+cmd+l` | lock |
//! | `]`, `[` | one step forward, one step back |
//! | `cmd+]`, `cmd+[` | to the front, to the back |
//! | `shift+1`, `shift+2`, `shift+0` | fit all, fit selection, 100% |
//! | `cmd+=`, `cmd+-` | zoom in, zoom out |
//!
//! The old engines' menus advertised ⌥⌘] for "to the front" while the
//! engine read ⌘]; this table is the one truth (⌥ plays no part). Digits
//! alone stay free. Delete, Backspace, the arrows, Escape, Enter and Space
//! are [`super::Editor::key_down`]'s, not commands.

use glam::DVec2;
use stencil_ui::{Key, KeyPress, Modifiers, Shortcut};

use super::{
	Command, Core, MenuFacts, Request, StyleEdit, Tool,
	arrange::{self, Edge, Order},
	clipboard, style,
	tools::Tools,
};
use crate::{
	camera::{self, Camera},
	geom::Rect,
	model::{Change, Form, Kind, Look, Meta, Op, Paper},
};

/// Padding around fitted content, view px.
const FIT_PAD: f64 = 64.0;

impl Command {
	/// Every command with a fixed meaning (the document looks and papers
	/// included), in menu order.
	pub const ALL: &'static [Self] = &[
		Self::Tool(Tool::Select),
		Self::Tool(Tool::Lasso),
		Self::Tool(Tool::Hand),
		Self::Tool(Tool::Draw),
		Self::Tool(Tool::Highlight),
		Self::Tool(Tool::Eraser),
		Self::Tool(Tool::Laser),
		Self::Tool(Tool::Arrow),
		Self::Tool(Tool::Line),
		Self::Tool(Tool::Geo(Form::Rect)),
		Self::Tool(Tool::Geo(Form::Ellipse)),
		Self::Tool(Tool::Geo(Form::Diamond)),
		Self::Tool(Tool::Geo(Form::Triangle)),
		Self::Tool(Tool::Geo(Form::Hexagon)),
		Self::Tool(Tool::Geo(Form::Parallelogram)),
		Self::Tool(Tool::Geo(Form::Star)),
		Self::Tool(Tool::Geo(Form::Cylinder)),
		Self::Tool(Tool::Geo(Form::Pill)),
		Self::Tool(Tool::Geo(Form::Bracket)),
		Self::Tool(Tool::Geo(Form::Brace)),
		Self::Tool(Tool::Polygon),
		Self::Tool(Tool::Curve),
		Self::Tool(Tool::Text),
		Self::ToggleToolLock,
		Self::Undo,
		Self::Redo,
		Self::Delete,
		Self::Duplicate,
		Self::SelectAll,
		Self::Deselect,
		Self::Group,
		Self::Ungroup,
		Self::ToggleLock,
		Self::CopyStyle,
		Self::PasteStyle,
		Self::BringToFront,
		Self::BringForward,
		Self::SendBackward,
		Self::SendToBack,
		Self::AlignLeft,
		Self::AlignCenter,
		Self::AlignRight,
		Self::AlignTop,
		Self::AlignMiddle,
		Self::AlignBottom,
		Self::DistributeH,
		Self::DistributeV,
		Self::FlipH,
		Self::FlipV,
		Self::EditText,
		Self::InsertImage,
		Self::ZoomIn,
		Self::ZoomOut,
		Self::ZoomToFit,
		Self::ZoomToSelection,
		Self::ZoomReset,
		Self::Look(Look::Clean),
		Self::Look(Look::Mono),
		Self::Look(Look::Sketch),
		Self::Paper(Paper::Dots),
		Self::Paper(Paper::Grid),
		Self::Paper(Paper::Lines),
		Self::Paper(Paper::None),
	];

	/// The command's `snake_case` name (`"tool_rect"`, `"bring_to_front"`).
	#[must_use]
	pub const fn id(self) -> &'static str {
		match self {
			Self::Tool(Tool::Select) => "tool_select",
			Self::Tool(Tool::Lasso) => "tool_lasso",
			Self::Tool(Tool::Hand) => "tool_hand",
			Self::Tool(Tool::Draw) => "tool_draw",
			Self::Tool(Tool::Highlight) => "tool_highlight",
			Self::Tool(Tool::Eraser) => "tool_eraser",
			Self::Tool(Tool::Laser) => "tool_laser",
			Self::Tool(Tool::Arrow) => "tool_arrow",
			Self::Tool(Tool::Line) => "tool_line",
			Self::Tool(Tool::Geo(Form::Rect)) => "tool_rect",
			Self::Tool(Tool::Geo(Form::Ellipse)) => "tool_ellipse",
			Self::Tool(Tool::Geo(Form::Diamond)) => "tool_diamond",
			Self::Tool(Tool::Geo(Form::Triangle)) => "tool_triangle",
			Self::Tool(Tool::Geo(Form::Hexagon)) => "tool_hexagon",
			Self::Tool(Tool::Geo(Form::Parallelogram)) => "tool_parallelogram",
			Self::Tool(Tool::Geo(Form::Star)) => "tool_star",
			Self::Tool(Tool::Geo(Form::Cylinder)) => "tool_cylinder",
			Self::Tool(Tool::Geo(Form::Pill)) => "tool_pill",
			Self::Tool(Tool::Geo(Form::Bracket)) => "tool_bracket",
			Self::Tool(Tool::Geo(Form::Brace)) => "tool_brace",
			Self::Tool(Tool::Polygon) => "tool_polygon",
			Self::Tool(Tool::Curve) => "tool_curve",
			Self::Tool(Tool::Text) => "tool_text",
			Self::ToggleToolLock => "toggle_tool_lock",
			Self::Undo => "undo",
			Self::Redo => "redo",
			Self::Delete => "delete",
			Self::Duplicate => "duplicate",
			Self::SelectAll => "select_all",
			Self::Deselect => "deselect",
			Self::Group => "group",
			Self::Ungroup => "ungroup",
			Self::ToggleLock => "toggle_lock",
			Self::CopyStyle => "copy_style",
			Self::PasteStyle => "paste_style",
			Self::BringToFront => "bring_to_front",
			Self::BringForward => "bring_forward",
			Self::SendBackward => "send_backward",
			Self::SendToBack => "send_to_back",
			Self::AlignLeft => "align_left",
			Self::AlignCenter => "align_center",
			Self::AlignRight => "align_right",
			Self::AlignTop => "align_top",
			Self::AlignMiddle => "align_middle",
			Self::AlignBottom => "align_bottom",
			Self::DistributeH => "distribute_horizontally",
			Self::DistributeV => "distribute_vertically",
			Self::FlipH => "flip_horizontally",
			Self::FlipV => "flip_vertically",
			Self::EditText => "edit_text",
			Self::InsertImage => "insert_image",
			Self::ZoomIn => "zoom_in",
			Self::ZoomOut => "zoom_out",
			Self::ZoomToFit => "zoom_to_fit",
			Self::ZoomToSelection => "zoom_to_selection",
			Self::ZoomReset => "zoom_reset",
			Self::Look(Look::Clean) => "look_clean",
			Self::Look(Look::Mono) => "look_mono",
			Self::Look(Look::Sketch) => "look_sketch",
			Self::Paper(Paper::Dots) => "paper_dots",
			Self::Paper(Paper::Grid) => "paper_grid",
			Self::Paper(Paper::Lines) => "paper_lines",
			Self::Paper(Paper::None) => "paper_none",
		}
	}

	/// The command named `id` ([`Command::id`]).
	#[must_use]
	pub fn from_id(id: &str) -> Option<Self> {
		Self::ALL.iter().copied().find(|c| c.id() == id)
	}

	/// Menu text, sentence case; ending in `…` when it asks for more.
	#[must_use]
	pub const fn label(self) -> &'static str {
		match self {
			Self::Tool(Tool::Select) => "Select",
			Self::Tool(Tool::Lasso) => "Lasso",
			Self::Tool(Tool::Hand) => "Hand",
			Self::Tool(Tool::Draw) => "Draw",
			Self::Tool(Tool::Highlight) => "Highlight",
			Self::Tool(Tool::Eraser) => "Eraser",
			Self::Tool(Tool::Laser) => "Laser pointer",
			Self::Tool(Tool::Arrow) => "Arrow",
			Self::Tool(Tool::Line) => "Line",
			Self::Tool(Tool::Geo(Form::Rect)) => "Rectangle",
			Self::Tool(Tool::Geo(Form::Ellipse)) => "Ellipse",
			Self::Tool(Tool::Geo(Form::Diamond)) => "Diamond",
			Self::Tool(Tool::Geo(Form::Triangle)) => "Triangle",
			Self::Tool(Tool::Geo(Form::Hexagon)) => "Hexagon",
			Self::Tool(Tool::Geo(Form::Parallelogram)) => "Parallelogram",
			Self::Tool(Tool::Geo(Form::Star)) => "Star",
			Self::Tool(Tool::Geo(Form::Cylinder)) => "Cylinder",
			Self::Tool(Tool::Geo(Form::Pill)) => "Pill",
			Self::Tool(Tool::Geo(Form::Bracket)) => "Bracket",
			Self::Tool(Tool::Geo(Form::Brace)) => "Brace",
			Self::Tool(Tool::Polygon) => "Polygon",
			Self::Tool(Tool::Curve) => "Curve",
			Self::Tool(Tool::Text) => "Text",
			Self::ToggleToolLock => "Keep tool selected",
			Self::Undo => "Undo",
			Self::Redo => "Redo",
			Self::Delete => "Delete",
			Self::Duplicate => "Duplicate",
			Self::SelectAll => "Select all",
			Self::Deselect => "Deselect",
			Self::Group => "Group",
			Self::Ungroup => "Ungroup",
			Self::ToggleLock => "Lock",
			Self::CopyStyle => "Copy style",
			Self::PasteStyle => "Paste style",
			Self::BringToFront => "Bring to front",
			Self::BringForward => "Bring forward",
			Self::SendBackward => "Send backward",
			Self::SendToBack => "Send to back",
			Self::AlignLeft => "Align left",
			Self::AlignCenter => "Align centers",
			Self::AlignRight => "Align right",
			Self::AlignTop => "Align top",
			Self::AlignMiddle => "Align middles",
			Self::AlignBottom => "Align bottom",
			Self::DistributeH => "Distribute horizontally",
			Self::DistributeV => "Distribute vertically",
			Self::FlipH => "Flip horizontally",
			Self::FlipV => "Flip vertically",
			Self::EditText => "Edit text",
			Self::InsertImage => "Insert image…",
			Self::ZoomIn => "Zoom in",
			Self::ZoomOut => "Zoom out",
			Self::ZoomToFit => "Zoom to fit",
			Self::ZoomToSelection => "Zoom to selection",
			Self::ZoomReset => "Zoom to 100%",
			Self::Look(Look::Clean) => "Clean",
			Self::Look(Look::Mono) => "Mono",
			Self::Look(Look::Sketch) => "Sketch",
			Self::Paper(Paper::Dots) => "Dots",
			Self::Paper(Paper::Grid) => "Grid",
			Self::Paper(Paper::Lines) => "Lines",
			Self::Paper(Paper::None) => "None",
		}
	}

	/// The default keys, in Tern's keymap syntax (see the module docs);
	/// empty for commands without one.
	#[must_use]
	pub const fn keys(self) -> &'static [&'static str] {
		match self {
			Self::Tool(Tool::Select) => &["v"],
			Self::Tool(Tool::Lasso) => &["s"],
			Self::Tool(Tool::Draw) => &["d"],
			Self::Tool(Tool::Highlight) => &["h"],
			Self::Tool(Tool::Eraser) => &["x"],
			Self::Tool(Tool::Laser) => &["k"],
			Self::Tool(Tool::Arrow) => &["a"],
			Self::Tool(Tool::Line) => &["l"],
			Self::Tool(Tool::Polygon) => &["p"],
			Self::Tool(Tool::Text) => &["t"],
			Self::Tool(Tool::Geo(Form::Rect)) => &["r"],
			Self::Tool(Tool::Geo(Form::Ellipse)) => &["o"],
			Self::ToggleToolLock => &["q"],
			Self::Undo => &["cmd+z"],
			Self::Redo => &["apple:shift+cmd+z", "pc:ctrl+y"],
			Self::Duplicate => &["cmd+d"],
			Self::SelectAll => &["cmd+a"],
			Self::Group => &["cmd+g"],
			Self::Ungroup => &["shift+cmd+g"],
			Self::ToggleLock => &["shift+cmd+l"],
			Self::BringForward => &["]"],
			Self::SendBackward => &["["],
			Self::BringToFront => &["cmd+]"],
			Self::SendToBack => &["cmd+["],
			Self::ZoomToFit => &["shift+1"],
			Self::ZoomToSelection => &["shift+2"],
			Self::ZoomReset => &["shift+0"],
			Self::ZoomIn => &["cmd+="],
			Self::ZoomOut => &["cmd+-"],
			_ => &[],
		}
	}

	/// The default chords on this platform's keyboard, as hosts report
	/// them (on PCs `cmd` and `ctrl` are the Ctrl key, reported as ⌘).
	fn chords(self) -> impl Iterator<Item = Shortcut> {
		let apple = cfg!(any(target_os = "macos", target_os = "ios"));
		self.keys().iter().filter_map(move |row| {
			let spelled = match (row.strip_prefix("apple:"), row.strip_prefix("pc:")) {
				(Some(keys), _) => apple.then_some(keys)?,
				(_, Some(keys)) => (!apple).then_some(keys)?,
				_ => row,
			};
			let mut chord: Shortcut = spelled.parse().ok()?;
			if !apple {
				chord.mods.meta |= chord.mods.ctrl;
				chord.mods.ctrl = false;
			}
			Some(chord)
		})
	}

	/// The first default chord as keycaps for this platform (`"⇧⌘Z"`,
	/// `"R"`); `None` without one.
	#[must_use]
	pub fn hint(self) -> Option<String> {
		let chord = self.chords().next()?;
		let apple = cfg!(any(target_os = "macos", target_os = "ios"));
		let caps = chord.caps();
		Some(if apple {
			caps.concat()
		} else {
			caps
				.iter()
				.map(|&c| match c {
					"⌘" => "Ctrl",
					"⇧" => "Shift",
					"⌥" => "Alt",
					"⌃" => "Ctrl",
					other => other,
				})
				.collect::<Vec<_>>()
				.join("+")
		})
	}

	/// The command a key press runs by default on this platform.
	#[must_use]
	pub fn from_key(key: &Key, mods: Modifiers) -> Option<Self> {
		let mut presses = vec![KeyPress::new(key.clone(), mods)];
		// Without the physical key, read a US keyboard's shifted digits and
		// symbols as their keys.
		if let Key::Char(c) = key
			&& let Some(base) = unshifted(*c)
		{
			presses.push(KeyPress::new(Key::Char(base), mods));
		}
		let chords: Vec<Shortcut> = presses.iter().flat_map(Shortcut::pressed).collect();
		Self::ALL
			.iter()
			.copied()
			.find(|c| c.chords().any(|k| chords.contains(&k)))
	}
}

/// The key a US keyboard types `c` on with Shift.
const fn unshifted(c: char) -> Option<char> {
	Some(match c {
		'!' => '1',
		'@' => '2',
		'#' => '3',
		'$' => '4',
		'%' => '5',
		'^' => '6',
		'&' => '7',
		'*' => '8',
		'(' => '9',
		')' => '0',
		'+' => '=',
		'_' => '-',
		'{' => '[',
		'}' => ']',
		_ => return None,
	})
}

/// What commands work on besides the core.
pub struct Cx<'a> {
	/// Shared state.
	pub core:   &'a mut Core,
	/// Tools.
	pub tools:  &'a mut Tools,
	/// The copied style.
	pub copied: &'a mut Option<Vec<StyleEdit>>,
}

/// Whether `command` would do something now.
#[must_use]
pub fn can(core: &Core, copied: bool, command: Command) -> bool {
	let selected = !core.selection.is_empty();
	let movable = || {
		core
			.roots(&core.selection)
			.into_iter()
			.filter(|&id| !core.locked(id))
			.count()
	};
	match command {
		Command::Tool(_)
		| Command::ToggleToolLock
		| Command::InsertImage
		| Command::ZoomIn
		| Command::ZoomOut
		| Command::ZoomReset => true,
		Command::Undo => core.history.can_undo() || core.editing.is_some(),
		Command::Redo => core.history.can_redo(),
		Command::Delete | Command::Duplicate | Command::CopyStyle | Command::ZoomToSelection => {
			selected
		},
		Command::Deselect => selected || core.focus.is_some(),
		Command::SelectAll => !core.doc.children(core.focus).is_empty(),
		Command::Group => {
			let ids = core.roots(&core.selection);
			ids.len() >= 2 && ids.iter().all(|&id| core.parent(id) == core.parent(ids[0]))
		},
		Command::Ungroup => core
			.selection
			.iter()
			.any(|&id| matches!(core.doc.shape(id).map(|s| &s.kind), Some(Kind::Group))),
		Command::ToggleLock => selected,
		Command::PasteStyle => selected && copied,
		Command::BringToFront
		| Command::BringForward
		| Command::SendBackward
		| Command::SendToBack
		| Command::FlipH
		| Command::FlipV => movable() > 0,
		Command::AlignLeft
		| Command::AlignCenter
		| Command::AlignRight
		| Command::AlignTop
		| Command::AlignMiddle
		| Command::AlignBottom => movable() >= 2,
		Command::DistributeH | Command::DistributeV => movable() >= 3,
		Command::EditText => editable(core).is_some(),
		Command::ZoomToFit => !core.doc.children(None).is_empty(),
		Command::Look(look) => core.doc.meta().look != look,
		Command::Paper(paper) => core.doc.meta().paper != paper,
	}
}

/// The selected shape whose text [`Command::EditText`] edits.
fn editable(core: &Core) -> Option<crate::model::Id> {
	let [id] = core.selection.as_slice() else {
		return None;
	};
	let shape = core.doc.shape(*id)?;
	(!core.locked(*id) && shape.kind.text().is_some()).then_some(*id)
}

/// What the object menu offers.
#[must_use]
pub fn menu(core: &Core, copied: bool) -> MenuFacts {
	let n = core.selection.len();
	MenuFacts {
		selected: n > 0,
		several:  n >= 2,
		many:     n >= 3,
		group:    core
			.selection
			.iter()
			.any(|&id| matches!(core.doc.shape(id).map(|s| &s.kind), Some(Kind::Group))),
		locked:   n > 0
			&& core
				.selection
				.iter()
				.all(|&id| core.doc.shape(id).is_some_and(|s| s.locked)),
		style:    copied,
	}
}

/// Flies the camera to `target`.
const fn fly(core: &mut Core, target: Camera) {
	core.motion.fly(&core.camera, target, false, core.now);
}

/// Flies the camera to fit page area `bounds` with [`FIT_PAD`] around it,
/// zooming in no further than `max_zoom`.
pub fn frame(core: &mut Core, bounds: Rect, max_zoom: f64) {
	let target = camera::fit(bounds, core.view, FIT_PAD, max_zoom);
	fly(core, target);
}

/// Runs `command`; whether it applied.
pub fn run(cx: &mut Cx<'_>, command: Command) -> bool {
	let Cx { core, tools, copied } = cx;
	let core: &mut Core = core;
	match command {
		Command::Tool(tool) => {
			tools.set_tool(core, tool);
			return true;
		},
		Command::ToggleToolLock => {
			tools.toggle_lock();
			return true;
		},
		Command::Undo | Command::Redo => {
			tools.finish(core);
			if core.editing.is_some() {
				super::edit::cancel(core);
			}
			return if command == Command::Undo {
				core.undo()
			} else {
				core.redo()
			};
		},
		_ => {},
	}
	if !can(core, copied.is_some(), command) {
		return false;
	}
	tools.finish(core);
	let center = core.view * 0.5;
	match command {
		Command::Delete => {
			let ids: Vec<_> = core
				.roots(&core.selection)
				.into_iter()
				.filter(|&id| !core.locked(id))
				.collect();
			core.mark();
			core.delete(&ids);
			core.mark();
			!ids.is_empty()
		},
		Command::Duplicate => !clipboard::duplicate(core, clipboard::OFFSET).is_empty(),
		Command::SelectAll => {
			let ids: Vec<_> = core
				.doc
				.children(core.focus)
				.iter()
				.copied()
				.filter(|&id| !core.locked(id))
				.collect();
			core.set_selection(ids);
			true
		},
		Command::Deselect => {
			if let Some(group) = core.focus {
				core.focus = core.parent(group);
				core.set_selection(vec![group]);
			} else {
				core.set_selection(Vec::new());
			}
			true
		},
		Command::Group => arrange::group(core),
		Command::Ungroup => arrange::ungroup(core),
		Command::ToggleLock => arrange::toggle_lock(core),
		Command::CopyStyle => {
			let first = core.leaves(&core.selection).first().copied();
			**copied = first.and_then(|id| core.doc.shape(id)).map(style::edits);
			copied.is_some()
		},
		Command::PasteStyle => {
			if let Some(edits) = copied.as_ref() {
				style::paste(core, edits);
			}
			true
		},
		Command::BringToFront => arrange::reorder(core, Order::Front),
		Command::BringForward => arrange::reorder(core, Order::Forward),
		Command::SendBackward => arrange::reorder(core, Order::Backward),
		Command::SendToBack => arrange::reorder(core, Order::Back),
		Command::AlignLeft => arrange::align(core, Edge::Left),
		Command::AlignCenter => arrange::align(core, Edge::Center),
		Command::AlignRight => arrange::align(core, Edge::Right),
		Command::AlignTop => arrange::align(core, Edge::Top),
		Command::AlignMiddle => arrange::align(core, Edge::Middle),
		Command::AlignBottom => arrange::align(core, Edge::Bottom),
		Command::DistributeH => arrange::distribute(core, true),
		Command::DistributeV => arrange::distribute(core, false),
		Command::FlipH => arrange::flip(core, true),
		Command::FlipV => arrange::flip(core, false),
		Command::EditText => match editable(core) {
			Some(id) => {
				core.begin_edit(id, false);
				true
			},
			None => false,
		},
		Command::InsertImage => {
			let at = core.page(center);
			core.request(Request::PickImage { at });
			true
		},
		Command::ZoomIn | Command::ZoomOut => {
			let zoom = camera::step(core.camera.zoom, command == Command::ZoomIn);
			let target = core.camera.zoomed_about(center, zoom);
			fly(core, target);
			true
		},
		Command::ZoomReset => {
			let target = core.camera.zoomed_about(center, 1.0);
			fly(core, target);
			true
		},
		Command::ZoomToFit => {
			let all: Vec<_> = core.doc.children(None).to_vec();
			let bounds = all
				.iter()
				.map(|&id| core.doc.bounds(id))
				.reduce(|a, b| a.union(&b));
			match bounds {
				Some(bounds) => {
					frame(core, bounds, 1.0);
					true
				},
				None => false,
			}
		},
		Command::ZoomToSelection => {
			let sel = core.selection.clone();
			let bounds = sel
				.iter()
				.map(|&id| core.doc.bounds(id))
				.reduce(|a, b| a.union(&b));
			match bounds {
				Some(bounds) => {
					frame(core, bounds, 4.0);
					true
				},
				None => false,
			}
		},
		Command::Look(look) => set_meta(core, Meta { look, ..*core.doc.meta() }),
		Command::Paper(paper) => set_meta(core, Meta { paper, ..*core.doc.meta() }),
		Command::Tool(_) | Command::ToggleToolLock | Command::Undo | Command::Redo => true,
	}
}

/// Replaces the document settings as one undo step.
fn set_meta(core: &mut Core, meta: Meta) -> bool {
	core.mark();
	core.commit(Change::from(Op::Meta(meta)));
	core.mark();
	true
}

/// The camera a smart magnify goes to: fit everything when at 100%, else
/// 100% about `at`.
#[must_use]
pub fn smart_target(core: &Core, at: DVec2) -> Camera {
	let all: Vec<_> = core.doc.children(None).to_vec();
	let bounds = all
		.iter()
		.map(|&id| core.doc.bounds(id))
		.reduce(|a, b| a.union(&b));
	match bounds {
		Some(b) if (core.camera.zoom - 1.0).abs() < 1e-3 => camera::fit(b, core.view, FIT_PAD, 1.0),
		_ => core.camera.zoomed_about(at, 1.0),
	}
}
