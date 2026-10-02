//! [`DrawnMenu`]: the context menu a window draws in its document where the
//! host has no native ones (Wayland): the document's
//! [`Menus::popup`](crate::Menus::popup) request as a kit popover
//! ([`Popover`], the `.pop` every app styles) of the rows [`menu::resolve`]
//! gives for Linux, with their check marks, shortcuts (`Ctrl+Shift+N`),
//! icons, section titles, separators and submenus. Sublabels and hover help
//! are left out, as on Windows.
//!
//! [`DocWindow`](crate::DocWindow) keeps it modal like a native menu: pointer
//! input outside it never reaches the document (a press there closes it, and
//! that button's release goes no further either), the window losing focus
//! closes it, and while it holds the focus the keys are its own (arrows,
//! Home/End, Enter, Esc, type-ahead). However it ends (a row chosen, Esc, a
//! press outside, focus moving away, or the document closing or replacing
//! it), the window ends it through the host
//! ([`Host::end_drawn_menu`](stencil_platform::Host::end_drawn_menu)), which
//! delivers the chosen row's action or performs its role, then
//! `MenuClosed`, as the native menus elsewhere do.

use std::{
	cell::{Cell, RefCell},
	rc::Rc,
};

use stencil_kit::{Menu as Popover, MenuHandle, MenuItem};
use stencil_platform::{
	Check, Event, Image, Keymap, MouseButton, Point,
	menu::{Command, Entry, Item},
};
use stencil_ui::{HasUi, ImageKey, NodeId, PaintCx, Tag, Ui, css::Property, gfx, paint::hit_test};

/// Largest icon edge in CSS px: the kit's `.ico`.
const ICON: f32 = 16.0;

/// How a shown menu ended, written by its rows and its close callback.
#[derive(Debug, Default)]
struct Ending {
	/// The popover closed itself (a row chosen, Esc, focus left it).
	closed: Cell<bool>,
	/// The row chosen.
	chosen: RefCell<Option<Command>>,
}

/// A menu on screen.
#[derive(Debug)]
struct Shown {
	/// The popover.
	handle: MenuHandle,
	/// How it ended, once it closed itself.
	ending: Rc<Ending>,
	/// Its rows' icons, released with it.
	icons:  Vec<ImageKey>,
}

/// How a shown menu ended ([`DrawnMenu::ended`]).
#[derive(Debug, PartialEq, Eq)]
pub struct Ended {
	/// The row chosen; `None` when dismissed.
	pub chosen: Option<Command>,
}

/// What a window does with an event while a [`DrawnMenu`] shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
	/// To the document as usual.
	Pass,
	/// Nowhere.
	Swallow,
	/// Ends the menu without a choice, then goes to the document when
	/// `deliver`.
	Dismiss {
		/// The event still reaches the document.
		deliver: bool,
	},
}

/// The context menu a window draws in its document (see the module docs).
#[derive(Debug, Default)]
pub struct DrawnMenu {
	/// The menu on screen.
	shown:     Option<Shown>,
	/// The button whose press outside closed the menu, until its release.
	swallowed: Option<MouseButton>,
}

impl DrawnMenu {
	/// Shows `rows` with the top-left corner at viewport `at`, kept on
	/// screen ([`stencil_kit::place_at`]); it takes the focus. The caller
	/// ends any shown menu first.
	pub fn open<A: HasUi>(&mut self, ui: &mut Ui<A>, rows: Vec<Entry>, at: [f32; 2]) {
		let ending = Rc::new(Ending::default());
		let mut icons = Vec::new();
		let items = items(ui, rows, &ending, &mut icons);
		let closed = Rc::clone(&ending);
		let handle = Popover::default()
			.items(items)
			.on_close(move |_: &mut A| closed.closed.set(true))
			.open_at(ui, at[0], at[1]);
		self.shown = Some(Shown { handle, ending, icons });
	}

	/// Removes the shown menu without ending it (the caller does); returns
	/// whether one was shown.
	pub fn close<A: 'static>(&mut self, ui: &mut Ui<A>) -> bool {
		let Some(shown) = self.shown.take() else {
			return false;
		};
		shown.handle.close(ui);
		for key in shown.icons {
			ui.remove_image(key);
		}
		true
	}

	/// How the shown menu ended, once it closed itself or left the
	/// document; `None` while it shows (or none does).
	pub fn ended<A: 'static>(&mut self, ui: &mut Ui<A>) -> Option<Ended> {
		let shown = self.shown.as_ref()?;
		if !shown.ending.closed.get() && shown.handle.is_open(ui) {
			return None;
		}
		let chosen = shown.ending.chosen.take();
		self.close(ui);
		Some(Ended { chosen })
	}

	/// Where `event` goes while a menu shows, as under a native menu: pointer
	/// input outside it goes nowhere, and a press there dismisses it (its
	/// release goes nowhere either); the window losing focus dismisses it.
	/// Releases pass, so the document never keeps a button down.
	pub fn route<A: 'static>(&mut self, ui: &Ui<A>, event: &Event) -> Route {
		if let Event::PointerUp { button, .. } = *event
			&& self.swallowed == Some(button)
		{
			self.swallowed = None;
			return Route::Swallow;
		}
		let Some(shown) = &self.shown else {
			return Route::Pass;
		};
		let pos = match *event {
			Event::WindowFocus(false) => return Route::Dismiss { deliver: true },
			Event::PointerDown { pos, .. }
			| Event::PointerMove { pos, .. }
			| Event::Scroll { pos, .. }
			| Event::Magnify { pos, .. }
			| Event::Rotate { pos, .. }
			| Event::SmartMagnify { pos }
			| Event::Swipe { pos, .. }
			| Event::FingerSwipe { pos, .. }
			| Event::Pressure { pos, .. } => pos,
			_ => return Route::Pass,
		};
		if over(ui, shown.handle.root, pos) {
			return Route::Pass;
		}
		match *event {
			Event::PointerDown { button, .. } => {
				self.swallowed = Some(button);
				Route::Dismiss { deliver: false }
			},
			_ => Route::Swallow,
		}
	}
}

/// Whether viewport point `pos` is over popover `root` or one of its open
/// submenus (which hang outside its box).
fn over<A: 'static>(ui: &Ui<A>, root: NodeId, pos: Point) -> bool {
	hit_test(ui, pos.x as f32, pos.y as f32)
		.is_some_and(|hit| ui.inclusive_ancestors(hit).any(|a| a == root))
}

/// The popover rows of `rows`; choosing one records its command in
/// `ending`. Icons are registered with the document and listed in `icons`.
fn items<A: HasUi>(
	ui: &mut Ui<A>,
	rows: Vec<Entry>,
	ending: &Rc<Ending>,
	icons: &mut Vec<ImageKey>,
) -> Vec<MenuItem<A>> {
	let mut out = Vec::with_capacity(rows.len());
	for row in rows {
		out.push(match row {
			Entry::Item(item) => item_row(ui, item, ending, icons),
			Entry::Branch(branch) => {
				let sub = items(ui, branch.entries, ending, icons);
				MenuItem::submenu(branch.label, sub).disabled(!branch.enabled)
			},
			Entry::Separator => MenuItem::separator(),
			Entry::Header(text) => MenuItem::section(text),
			// Linux resolves none: it has no share sheet.
			Entry::Share(_) => continue,
		});
	}
	out
}

/// The popover row of a choosable `item`.
fn item_row<A: HasUi>(
	ui: &mut Ui<A>,
	item: Item,
	ending: &Rc<Ending>,
	icons: &mut Vec<ImageKey>,
) -> MenuItem<A> {
	let Item { command, label, accelerator, enabled, check, icon, .. } = item;
	let mut row = MenuItem::new(label).disabled(!enabled);
	if let Some(accelerator) = accelerator {
		row = row.sub(accelerator.label(Keymap::Pc));
	}
	row = match check {
		Some(Check::Box(on)) => row.checked(on),
		Some(Check::Radio(on)) => row.radio(on),
		None => row,
	};
	if let Some(image) = icon {
		row = row.lead(icon_node(ui, &image, icons));
	}
	let ending = Rc::clone(ending);
	row.on_click(move |_: &mut A| {
		ending.chosen.replace(Some(command.clone()));
	})
}

/// A detached `.ico` span painting `image` at its point size (at most
/// [`ICON`] on a side): a template tinted like the row's text, as menus
/// tint them, else as it is.
fn icon_node<A: 'static>(ui: &mut Ui<A>, image: &Image, icons: &mut Vec<ImageKey>) -> NodeId {
	let node = ui.create(Tag::Span);
	ui.add_class(node, "ico");
	ui.set_attr(node, "aria-hidden", "true");
	let (bytes, format) = if image.template {
		(image.pixels.iter().map(|p| p.0[3]).collect(), gfx::ImageFormat::A8)
	} else {
		(
			image
				.pixels
				.iter()
				.flat_map(|p| p.premultiply().0)
				.collect(),
			gfx::ImageFormat::Rgba8Premul,
		)
	};
	let key =
		ui.add_image(gfx::ImageData { width: image.width, height: image.height, format, bytes });
	icons.push(key);
	let points = [image.width, image.height].map(|px| (f64::from(px) / image.scale) as f32);
	let fit = (ICON / points[0].max(points[1])).min(1.0);
	ui.set_style_prop(node, "width", &format!("{}px", points[0] * fit));
	ui.set_style_prop(node, "height", &format!("{}px", points[1] * fit));
	let template = image.template;
	ui.set_painter(
		node,
		Some(Rc::new(move |cx: &mut PaintCx<'_>| {
			let Some(id) = cx.image(key) else {
				return;
			};
			if template {
				let paint = gfx::Paint::Solid(cx.style.color(Property::Color));
				cx.scene.mask(cx.content, id, &paint);
			} else {
				let radii = gfx::Radii::all(0.0);
				cx.scene
					.image(cx.content, radii, id, 1.0, gfx::Sampling::Linear);
			}
		})),
	);
	node
}

#[cfg(test)]
mod tests {
	use stencil_platform::{
		Action, Menu, Role, Submenu,
		menu::{Target, resolve},
	};
	use stencil_ui::{InputEvent, Key, Modifiers, PointerButton};

	use super::*;
	use crate::dump::query;

	/// A document with the kit's sheets.
	struct Page {
		/// Its UI.
		ui: Ui<Self>,
	}

	impl HasUi for Page {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	/// The test menu: Cut (a role), a checked action with a shortcut, a
	/// disabled one, and a submenu.
	fn menu() -> Menu {
		Menu::new()
			.role(Role::Cut)
			.separator()
			.item(
				Action::new("wrap", "Wrap")
					.keys("CmdOrCtrl+Shift+W")
					.checked(true),
			)
			.item(Action::new("off", "Off").enabled(false))
			.item(Submenu::new("More", Menu::new().item(Action::new("deep", "Deep"))))
	}

	/// `menu()` drawn at (40, 30) in an 800 × 600 document.
	fn shown() -> (Page, DrawnMenu) {
		let mut doc = Page { ui: Ui::new() };
		stencil_kit::install(&mut doc.ui);
		doc.ui.set_viewport(800.0, 600.0, 1.0);
		let mut drawn = DrawnMenu::default();
		drawn.open(&mut doc.ui, resolve(&menu(), Target::Linux, "App"), [40.0, 30.0]);
		doc.ui.update(0.0);
		(doc, drawn)
	}

	fn key(doc: &mut Page, key: Key) {
		let event = InputEvent::KeyDown {
			key,
			mods: Modifiers::default(),
			repeat: false,
			physical: Default::default(),
		};
		Ui::handle_input(doc, Page::ui, event);
		doc.ui.update(0.0);
	}

	/// The rows' texts.
	fn rows(doc: &mut Page) -> Vec<String> {
		let rows = query(&mut doc.ui, ".mi").expect("selector");
		rows.into_iter().map(|n| doc.ui.text_content(n)).collect()
	}

	/// Center of the row labeled `label`.
	fn row(doc: &mut Page, label: &str) -> Point {
		let rows = query(&mut doc.ui, ".mi").expect("selector");
		let node = rows
			.into_iter()
			.find(|&n| doc.ui.text_content(n).starts_with(label))
			.unwrap_or_else(|| panic!("no row {label}"));
		let r = doc.ui.rect(node);
		Point { x: f64::from(r.x + r.w / 2.0), y: f64::from(r.y + r.h / 2.0) }
	}

	fn click(doc: &mut Page, at: Point) {
		let (x, y) = (at.x as f32, at.y as f32);
		let button = PointerButton::Primary;
		let pointer = stencil_ui::Pointer::MOUSE;
		let mods = Modifiers::default();
		for event in [
			InputEvent::PointerMove { x, y, pointer, mods },
			InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods },
			InputEvent::PointerUp { x, y, button, pointer, mods },
		] {
			Ui::handle_input(doc, Page::ui, event);
		}
		doc.ui.update(0.0);
	}

	#[test]
	fn rows_carry_linux_labels_shortcuts_and_state() {
		let (mut doc, _drawn) = shown();
		assert_eq!(rows(&mut doc), ["CutCtrl+X", "WrapCtrl+Shift+W", "Off", "More", "Deep"]);
	}

	#[test]
	fn a_chosen_row_ends_the_menu_with_its_command_once() {
		let (mut doc, mut drawn) = shown();
		let at = row(&mut doc, "Wrap");
		click(&mut doc, at);
		let chosen = Some(Command::Id("wrap".into()));
		assert_eq!(drawn.ended(&mut doc.ui), Some(Ended { chosen }));
		assert_eq!(drawn.ended(&mut doc.ui), None);
		assert!(rows(&mut doc).is_empty());
	}

	#[test]
	fn a_disabled_row_neither_chooses_nor_closes() {
		let (mut doc, mut drawn) = shown();
		let at = row(&mut doc, "Off");
		click(&mut doc, at);
		assert_eq!(drawn.ended(&mut doc.ui), None);
	}

	#[test]
	fn escape_ends_the_menu_without_a_choice() {
		let (mut doc, mut drawn) = shown();
		key(&mut doc, Key::Escape);
		assert_eq!(drawn.ended(&mut doc.ui), Some(Ended { chosen: None }));
	}

	#[test]
	fn a_press_outside_dismisses_and_its_release_goes_nowhere() {
		let (mut doc, mut drawn) = shown();
		let pointer = stencil_platform::Pointer::MOUSE;
		let mods = stencil_platform::Modifiers::default();
		let button = MouseButton::Right;
		let inside = row(&mut doc, "Cut");
		let outside = Point { x: 700.0, y: 500.0 };
		let moved = |pos| Event::PointerMove { pos, pressed: false, pointer, mods };
		assert_eq!(drawn.route(&doc.ui, &moved(inside)), Route::Pass);
		assert_eq!(drawn.route(&doc.ui, &moved(outside)), Route::Swallow);
		let down = Event::PointerDown { pos: outside, button, clicks: 1, pointer, mods };
		assert_eq!(drawn.route(&doc.ui, &down), Route::Dismiss { deliver: false });
		let up = Event::PointerUp { pos: outside, button, pointer, mods };
		assert_eq!(drawn.route(&doc.ui, &up), Route::Swallow);
		assert_eq!(drawn.route(&doc.ui, &up), Route::Pass);
	}
}
