//! The canvas as a `stencil-ui` widget.
//!
//! [`CanvasView`] draws an [`Editor`]
//! through [`Renderer`] on one painter node, feeds it the node's pointer,
//! wheel, pinch, Pencil, key, focus and drop events, edits text in place
//! with a real `<textarea>`, and (optionally) shows the house chrome: a
//! tool bar, a style panel, a zoom pill and menus. A Pencil squeeze opens the
//! Apple Pencil palette around the Pencil's tip (`palette`), chrome or not.
//!
//! # Hosting a canvas
//!
//! 1. Register the stylesheet once, after kit's sheets:
//!    `ui.add_compiled(&stencil_canvas::view::SHEET)`. The fonts the looks use
//!    (Geist, Berkeley Mono, Excalifont) come with `stencil_kit::install`.
//! 2. Implement [`CanvasHost`] on the app (once; route by key): give the
//!    handlers the [`CanvasView`] mounted under `key`, and take its
//!    [`CanvasEvent`]s:
//!    - [`CanvasEvent::Changed`]: local edits, oldest first: persist and relay
//!      them. Edits from elsewhere go in with [`CanvasView::receive`] (never
//!      recorded in undo), a resync with [`CanvasView::reset`].
//!    - [`CanvasEvent::Menu`]: show [`menu_items`] for its facts at its
//!      viewport point with the host's menu system (or the house popover,
//!      [`CanvasView::open_menu`]) and hand the choice to
//!      [`CanvasView::menu_command`] (native menus: [`MenuCommand::id`] /
//!      [`MenuCommand::from_id`]).
//!    - [`CanvasEvent::Copied`]: write the clip to the pasteboard
//!      ([`crate::editor::CLIP_TYPE`] flavor = `clip.data`, plus `clip.text` as
//!      text).
//!    - [`CanvasEvent::Paste`]: the object menu asked to paste: read the
//!      pasteboard and call [`CanvasView::paste`] with its `at`.
//!    - [`CanvasEvent::PickImage`]: let the user pick an image and call
//!      [`CanvasView::paste_image`] with the bytes and the page point.
//!    - [`CanvasEvent::Export`]: export the document ([`CanvasView::editor`]
//!      reads it).
//!    - [`CanvasEvent::Focus`]: the canvas gained or lost the keyboard.
//! 3. Mount it with [`CanvasView::mount`] and keep it where
//!    [`CanvasHost::canvas`] finds it; [`CanvasView::remove`] unmounts it.
//! 4. Keys. With [`Options::keys`] the canvas maps its own shortcuts
//!    ([`Command::from_key`]) and copies and cuts on ⌘C/⌘X itself (raising
//!    [`CanvasEvent::Copied`]); ⌘V is left to the host's paste path
//!    (`stencil_window::Doc::paste`), which reads the pasteboard and calls
//!    [`CanvasView::paste`] when [`CanvasView::holds_focus`]. A host with its
//!    own keymap (Tern) passes `keys: false`, binds [`Command::ALL`] by
//!    [`Command::keys`] and runs them with [`CanvasView::run`] while the canvas
//!    holds focus, and routes its copy/cut/paste commands to
//!    [`CanvasView::copy`], [`CanvasView::cut`] and [`CanvasView::paste`]. Keys
//!    no binding took (Space, Escape, Delete, arrows, Enter, Tab) reach the
//!    editor either way. Plain-letter bindings must skip text fields: the
//!    in-place editor is a `<textarea>` inside [`CanvasView::root`].
//! 5. Focus: [`CanvasView::focus`] gives the canvas the keys (a press on it
//!    does too). Losing focus cancels whatever the pointers were doing.
//! 6. Theme: the canvas follows the `color-scheme` of its node (kit's
//!    `data-theme`); call [`CanvasView::refresh`] after flipping it so the
//!    painter redraws at once. The chrome colors the renderer reads are CSS
//!    custom properties on `.cv` (`--canvas-accent`, …, see
//!    [`crate::theme::Overrides`]).
//! 7. Size: call [`CanvasView::fit`] every frame after layout so the chrome
//!    takes its narrow layouts as the view narrows (the view's own input refits
//!    it too).
//!
//! Everything happens on the UI thread: hosts never borrow the editor
//! across a call into the view.

mod chrome;
mod input;
mod measure;
mod menu;
mod palette;
mod textedit;

use std::{
	cell::{Ref, RefCell},
	rc::Rc,
};

use glam::DVec2;
use stencil_kit::{Menu, MenuItem};
use stencil_ui::{
	Cursor, DropOp, Event, EventKind, HasUi, Key, Modifiers, NodeId, PaintCx, Painter, Sheet, Ui,
	css::{Property as P, Scheme},
	sheet, ui,
};

pub use self::{
	input::{button, pencil, phase, pointer},
	measure::Measurer,
	menu::{MenuCommand, MenuEntry, menu_items},
};
use crate::{
	editor::{Button, Clip, Command, Editor, Measure, MenuFacts, Paste, Request, StyleEdit, Tool},
	model::{Change, Form, Snapshot},
	render::{Frame, Renderer},
};

/// The canvas stylesheet: register it after kit's sheets.
pub const SHEET: Sheet = sheet!("canvas.css", "../../styles/canvas.css");

/// How often the view polls a busy editor (a press held, the camera
/// gliding) for timed requests and changes, ms.
const PUMP_MS: f64 = 48.0;

/// How a [`CanvasView`] behaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Options {
	/// The view maps [`Command::from_key`] itself; hosts with their own
	/// keymap pass `false` and call [`CanvasView::run`].
	pub keys:   bool,
	/// Show the tool bar, style panel, zoom pill and menus.
	pub chrome: bool,
}

impl Default for Options {
	fn default() -> Self {
		Self { keys: true, chrome: true }
	}
}

/// What to export ([`CanvasEvent::Export`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Export {
	/// A PNG image of the selection, else the document.
	Png,
	/// An SVG of the selection, else the document.
	Svg,
	/// The portable single-file canvas.
	Canvas,
}

/// What a canvas tells its host ([`CanvasHost::canvas_event`]).
#[derive(Clone, Debug, PartialEq)]
pub enum CanvasEvent {
	/// Local edits, oldest first: persist and relay them.
	Changed(Vec<Change>),
	/// Show the object menu ([`menu_items`] of `facts`) at viewport px
	/// (`x`, `y`) and route the choice to [`CanvasView::menu_command`].
	Menu {
		/// Viewport x.
		x:     f32,
		/// Viewport y.
		y:     f32,
		/// What the menu offers.
		facts: MenuFacts,
	},
	/// Put this clip on the pasteboard (a copy or a cut).
	Copied(Clip),
	/// The user asked to paste (the object menu): read the pasteboard and
	/// call [`CanvasView::paste`] with `at` (view px; `None`: the center).
	Paste {
		/// Where, view px.
		at: Option<DVec2>,
	},
	/// Let the user pick an image; insert it with
	/// [`CanvasView::paste_image`] at `at`.
	PickImage {
		/// Where, page units.
		at: DVec2,
	},
	/// Export the document.
	Export(Export),
	/// The canvas gained (`true`) or lost the keyboard.
	Focus(bool),
}

/// The app side of every mounted [`CanvasView`] (implemented once, routing
/// by key).
pub trait CanvasHost: HasUi + Sized + 'static {
	/// Canvas `key`; `None` once it is gone.
	fn canvas(&mut self, key: u64) -> Option<&mut CanvasView>;
	/// Canvas `key` reports something only the host can do.
	fn canvas_event(&mut self, key: u64, event: CanvasEvent);
}

/// One mounted canvas (see the module docs).
pub struct CanvasView {
	/// What the painter and the handlers share.
	inner: Rc<Inner>,
}

/// The view's nodes and state, shared by the painter and the handlers.
struct Inner {
	/// The host's key.
	key:     u64,
	/// How it behaves.
	options: Options,
	/// `.cv`.
	root:    NodeId,
	/// `.cv-surface`: the painter node.
	surface: NodeId,
	/// `.cv-text`: the in-place text editor.
	text:    NodeId,
	/// `.cv-hint`: the empty state.
	hint:    NodeId,
	/// The chrome's nodes, when shown.
	chrome:  Option<chrome::Chrome>,
	/// Mutable state.
	state:   RefCell<State>,
}

/// The editor, the renderer and what the view tracks of its input.
struct State {
	/// The editor.
	editor:   Editor,
	/// The renderer.
	renderer: Renderer,
	/// The view size given to the editor.
	size:     DVec2,
	/// Pointers pressed on the surface and the button each pressed.
	pressed:  Vec<(u32, Button)>,
	/// A pump timer is pending.
	pump:     bool,
	/// The canvas holds focus.
	focused:  bool,
	/// The cursor set on the surface.
	cursor:   Option<Cursor>,
	/// The shape the `<textarea>` edits.
	edit:     Option<crate::model::Id>,
	/// The empty state shows.
	empty:    Option<bool>,
	/// Where the last object menu opened, view px.
	menu_at:  Option<DVec2>,
	/// The chrome's own state.
	chrome:   chrome::Local,
	/// The Pencil palette's state.
	palette:  palette::Local,
}

impl State {
	/// The button pointer `id` pressed.
	fn held(&self, id: u32) -> Option<Button> {
		self.pressed.iter().find(|(p, _)| *p == id).map(|&(_, b)| b)
	}

	/// Forgets pointer `id`'s press; the button it pressed.
	fn release(&mut self, id: u32) -> Option<Button> {
		let at = self.pressed.iter().position(|(p, _)| *p == id)?;
		Some(self.pressed.remove(at).1)
	}

	/// Whether timed work may be pending: a press is held or the camera
	/// moves.
	fn busy(&self) -> bool {
		!self.pressed.is_empty() || self.editor.moving()
	}
}

impl Inner {
	/// Brings the editor's view size up to date with the surface as painted
	/// (untransformed); the surface's origin on screen.
	fn sync_size<A: 'static>(&self, ui: &mut Ui<A>) -> [f32; 2] {
		let r = ui.rect(self.surface);
		let [w, h] = ui.box_size(self.surface);
		let size = DVec2::new(f64::from(w), f64::from(h));
		let mut st = self.state.borrow_mut();
		if size != st.size && size.x > 0.0 && size.y > 0.0 {
			st.size = size;
			st.editor.set_view(size);
		}
		[r.x, r.y]
	}

	/// Cancels every press (focus left, the capture was lost).
	fn cancel_presses(&self) {
		let mut st = self.state.borrow_mut();
		for (id, _) in std::mem::take(&mut st.pressed) {
			st.editor.pointer_cancel(id);
		}
	}
}

/// The painter: ticks the editor and draws it.
fn painter(inner: Rc<Inner>) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		let mut guard = inner.state.borrow_mut();
		let st = &mut *guard;
		let size = DVec2::new(f64::from(cx.content.w), f64::from(cx.content.h));
		if size != st.size && size.x > 0.0 && size.y > 0.0 {
			st.size = size;
			st.editor.set_view(size);
		}
		let more = st.editor.tick(cx.now);
		let frame = Frame {
			doc:     st.editor.doc(),
			camera:  st.editor.camera(),
			overlay: st.editor.overlay(),
			dark:    cx.style.scheme() == Scheme::Dark,
			moving:  st.editor.moving(),
		};
		st.renderer.paint(cx, &frame);
		if more {
			cx.request_frame();
		} else if let Some(at) = st.editor.wake() {
			cx.request_frame_at(at);
		}
	})
}

/// Canvas `key`'s shared parts.
fn inner_of<A: CanvasHost>(app: &mut A, key: u64) -> Option<Rc<Inner>> {
	app.canvas(key).map(|v| Rc::clone(&v.inner))
}

impl CanvasView {
	/// Mounts canvas `key` editing `editor` under `parent` (which it fills).
	///
	/// DOM: `<div class="cv"><div class="cv-surface" tabindex=0
	/// role=application aria-label="Canvas">` (the painter) `<textarea
	/// class="cv-text">` (in-place text) `<div class="cv-hint">` (empty
	/// state), then with chrome `.cv-tools` (bottom center), `.cv-nav`
	/// (bottom left), `.cv-style` (top right) `</div>`.
	pub fn mount<A: CanvasHost>(
		ui: &mut Ui<A>,
		parent: NodeId,
		key: u64,
		editor: Editor,
		options: Options,
	) -> Self {
		let r = ui!(ui, parent =>
			<div class="cv">
				<div ref=surface class="cv-surface" tabindex="0" role="application"
					aria-label="Canvas" aria-roledescription="canvas"/>
				<textarea ref=text class="cv-text" hidden aria-label="Text" autocomplete="off"/>
				<div ref=hint class="cv-hint" aria-hidden="true">
					<span>"Draw, or press "</span><span ref=hint_key class="kbd"/>
					<span>" for a rectangle"</span>
				</div>
			</div>
		);
		let rect_key = Command::Tool(Tool::Geo(Form::Rect))
			.hint()
			.unwrap_or_else(|| "R".to_owned());
		ui.set_text(r.hint_key, &rect_key);
		let chrome = options.chrome.then(|| chrome::mount::<A>(ui, r.root, key));
		let inner = Rc::new(Inner {
			key,
			options,
			root: r.root,
			surface: r.surface,
			text: r.text,
			hint: r.hint,
			chrome,
			state: RefCell::new(State {
				editor,
				renderer: Renderer::new(),
				size: DVec2::ZERO,
				pressed: Vec::new(),
				pump: false,
				focused: false,
				cursor: None,
				edit: None,
				empty: None,
				menu_at: None,
				chrome: chrome::Local::default(),
				palette: palette::Local::default(),
			}),
		});
		ui.set_painter(r.surface, Some(painter(Rc::clone(&inner))));
		let s = r.surface;
		for kind in [
			EventKind::PointerDown,
			EventKind::PointerMove,
			EventKind::PointerUp,
			EventKind::PointerCancel,
			EventKind::PointerLeave,
			EventKind::LostPointerCapture,
			EventKind::Wheel,
			EventKind::Magnify,
			EventKind::SmartMagnify,
		] {
			ui.on(s, kind, move |app: &mut A, ev| surface_event(app, key, ev));
		}
		for kind in [EventKind::DragEnter, EventKind::DragOver, EventKind::DragLeave, EventKind::Drop]
		{
			ui.on(s, kind, move |app: &mut A, ev| drag_event(app, key, ev));
		}
		let root = r.root;
		ui.on(root, EventKind::PointerDown, move |app: &mut A, ev| palette::press(app, key, ev));
		ui.on(root, EventKind::KeyDown, move |app: &mut A, ev| key_event(app, key, ev, true));
		ui.on(root, EventKind::KeyUp, move |app: &mut A, ev| key_event(app, key, ev, false));
		ui.on(root, EventKind::Pencil, move |app: &mut A, ev| pencil_event(app, key, ev));
		ui.on(root, EventKind::FocusIn, move |app: &mut A, _| focus_event(app, key));
		ui.on(root, EventKind::FocusOut, move |app: &mut A, _| {
			// Focus may be moving to another element of the canvas: look once
			// it has landed.
			app.ui()
				.after(0.0, move |app: &mut A| focus_event(app, key));
		});
		textedit::wire::<A>(ui, r.text, key);
		let view = Self { inner };
		refresh_view(ui, &view.inner, true);
		view
	}

	/// `.cv`, the view's root.
	#[must_use]
	pub fn root(&self) -> NodeId {
		self.inner.root
	}

	/// `.cv-surface`, the painter node that takes the keys.
	#[must_use]
	pub fn surface(&self) -> NodeId {
		self.inner.surface
	}

	/// The editor, to read (the document for export, the selection, the
	/// state for tests). Do not hold it across a call into the view.
	#[must_use]
	pub fn editor(&self) -> Ref<'_, Editor> {
		Ref::map(self.inner.state.borrow(), |s| &s.editor)
	}

	/// Gives the canvas the keyboard.
	pub fn focus<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.focus(self.inner.surface);
	}

	/// Whether focus is in the canvas (its surface, its text editor or its
	/// chrome).
	#[must_use]
	pub fn holds_focus<A: 'static>(&self, ui: &Ui<A>) -> bool {
		let root = self.inner.root;
		ui.focused()
			.is_some_and(|f| f == root || ui.ancestors(f).any(|a| a == root))
	}

	/// Unmounts the view.
	pub fn remove<A: 'static>(self, ui: &mut Ui<A>) {
		palette::remove(ui, &self.inner);
		ui.set_painter(self.inner.surface, None);
		ui.remove(self.inner.root);
	}

	/// Runs `f` on canvas `key`'s editor (with a [`Measure`] over the
	/// document's fonts), then brings the view up to date and raises the
	/// events it caused. `None` when the canvas is gone.
	pub fn edit<A: CanvasHost, R>(
		app: &mut A,
		key: u64,
		f: impl FnOnce(&mut Editor, &mut dyn Measure) -> R,
	) -> Option<R> {
		let inner = inner_of(app, key)?;
		let out = {
			let ui = app.ui();
			inner.sync_size(ui);
			let mut st = inner.state.borrow_mut();
			f(&mut st.editor, &mut Measurer(&mut ui.fonts))
		};
		settle(app, &inner, true);
		Some(out)
	}

	/// Brings canvas `key`'s view size up to date with its surface, as the
	/// next paint would, so [`Editor::visible`] answers for what shows now;
	/// `false` when the canvas is gone.
	pub fn sync_view<A: CanvasHost>(app: &mut A, key: u64) -> bool {
		let Some(inner) = inner_of(app, key) else {
			return false;
		};
		inner.sync_size(app.ui());
		true
	}

	/// Runs `command` on canvas `key`; whether it applied (hosts fall
	/// through otherwise).
	pub fn run<A: CanvasHost>(app: &mut A, key: u64, command: Command) -> bool {
		Self::edit(app, key, |e, m| e.run_measured(command, m)).unwrap_or(false)
	}

	/// Changes canvas `key`'s style (the selection's, and new shapes').
	pub fn set_style<A: CanvasHost>(app: &mut A, key: u64, edit: StyleEdit) {
		Self::edit(app, key, |e, m| e.set_style(edit, m));
	}

	/// Canvas `key`'s selection as a clip for the pasteboard.
	pub fn copy<A: CanvasHost>(app: &mut A, key: u64) -> Option<Clip> {
		app.canvas(key)?.editor().copy()
	}

	/// Cuts canvas `key`'s selection: the clip for the pasteboard.
	pub fn cut<A: CanvasHost>(app: &mut A, key: u64) -> Option<Clip> {
		Self::edit(app, key, |e, _| e.cut()).flatten()
	}

	/// Pastes into canvas `key` at view point `at` (the center when
	/// `None`); whether anything landed.
	pub fn paste<A: CanvasHost>(app: &mut A, key: u64, paste: Paste, at: Option<DVec2>) -> bool {
		Self::edit(app, key, |e, m| e.paste(paste, at, m)).unwrap_or(false)
	}

	/// Inserts the encoded image `bytes` at page point `at` (the view center
	/// when `None`); `false` when they are no image the canvas reads.
	pub fn paste_image<A: CanvasHost>(
		app: &mut A,
		key: u64,
		bytes: Vec<u8>,
		at: Option<DVec2>,
	) -> bool {
		let Some(paste) = image_paste(bytes) else {
			return false;
		};
		Self::edit(app, key, |e, m| {
			let at = at.map(|p| e.camera().to_view(p));
			e.paste(paste, at, m)
		})
		.unwrap_or(false)
	}

	/// Applies an edit made elsewhere to canvas `key`.
	pub fn receive<A: CanvasHost>(app: &mut A, key: u64, change: &Change) {
		Self::edit(app, key, |e, _| e.receive(change));
	}

	/// Replaces canvas `key`'s document (a resync).
	pub fn reset<A: CanvasHost>(app: &mut A, key: u64, snapshot: Snapshot) {
		Self::edit(app, key, |e, _| e.reset(snapshot));
	}

	/// Redraws canvas `key` and its chrome (after a theme change).
	pub fn refresh<A: CanvasHost>(app: &mut A, key: u64) {
		if let Some(inner) = inner_of(app, key) {
			inner.state.borrow_mut().chrome.shown = None;
			settle(app, &inner, true);
		}
	}

	/// Fits the chrome's layout to the view's width (`.cv-narrow`,
	/// `.cv-tiny`) after a layout pass; cheap while the width stays, so
	/// hosts call it every frame (`stencil_window::Doc::fit`).
	pub fn fit<A: 'static>(&self, ui: &mut Ui<A>) {
		chrome::fit(ui, &self.inner);
	}

	/// Does what an object menu item chose; whether it did something.
	pub fn menu_command<A: CanvasHost>(app: &mut A, key: u64, command: MenuCommand) -> bool {
		match command {
			MenuCommand::Run(c) => Self::run(app, key, c),
			MenuCommand::Copy => {
				let clip = Self::copy(app, key);
				let done = clip.is_some();
				if let Some(clip) = clip {
					app.canvas_event(key, CanvasEvent::Copied(clip));
				}
				done
			},
			MenuCommand::Cut => {
				let clip = Self::cut(app, key);
				let done = clip.is_some();
				if let Some(clip) = clip {
					app.canvas_event(key, CanvasEvent::Copied(clip));
				}
				done
			},
			MenuCommand::Paste => {
				let Some(inner) = inner_of(app, key) else {
					return false;
				};
				let at = inner.state.borrow_mut().menu_at.take();
				app.canvas_event(key, CanvasEvent::Paste { at });
				true
			},
		}
	}

	/// Opens canvas `key`'s object menu for `facts` at viewport (`x`, `y`)
	/// as the house popover (for hosts without native context menus).
	pub fn open_menu<A: CanvasHost>(app: &mut A, key: u64, x: f32, y: f32, facts: &MenuFacts) {
		let items = menu_items(facts)
			.into_iter()
			.flat_map(|entry| popover_item::<A>(key, entry))
			.collect::<Vec<_>>();
		Menu::default()
			.label("Canvas")
			.items(items)
			.open_at(app.ui(), x, y);
	}
}

/// `entry` as kit menu rows (a separator first when it has one).
fn popover_item<A: CanvasHost>(key: u64, entry: MenuEntry) -> Vec<MenuItem<A>> {
	let mut out = Vec::with_capacity(2);
	if entry.separator {
		out.push(MenuItem::separator());
	}
	let mut item = if entry.submenu.is_empty() {
		let mut item = MenuItem::new(entry.label);
		if let Some(command) = entry.command {
			item = item.on_click(move |app: &mut A| {
				CanvasView::menu_command(app, key, command);
			});
		}
		item
	} else {
		let rows = entry
			.submenu
			.into_iter()
			.flat_map(|e| popover_item::<A>(key, e))
			.collect();
		MenuItem::submenu(entry.label, rows)
	};
	if let Some(keys) = entry.keys {
		item = item.sub(keys);
	}
	out.push(item.disabled(!entry.enabled));
	out
}

/// An image file's bytes as a paste, its size read from its header.
fn image_paste(bytes: Vec<u8>) -> Option<Paste> {
	let info = stencil_image::info(&bytes).ok()?;
	let mime = info.format.mime().to_owned();
	Some(Paste::Image { bytes, mime, width: info.width, height: info.height })
}

/// After the editor ran: drains its changes and requests into events,
/// repaints, updates the cursor, the text editor, the empty state and
/// (when `full`) the chrome, keeps the pump going while it is busy, and
/// raises the events.
fn settle<A: CanvasHost>(app: &mut A, inner: &Rc<Inner>, full: bool) {
	let mut events = Vec::new();
	let requests = {
		let mut st = inner.state.borrow_mut();
		let changes = st.editor.take_changes();
		if !changes.is_empty() {
			events.push(CanvasEvent::Changed(changes));
		}
		st.editor.take_requests()
	};
	let ui = app.ui();
	refresh_view(ui, inner, full);
	let busy = {
		let mut st = inner.state.borrow_mut();
		let arm = st.busy() && !st.pump;
		st.pump |= arm;
		arm
	};
	if busy {
		let key = inner.key;
		ui.after(PUMP_MS, move |app: &mut A| pump(app, key));
	}
	for request in requests {
		match request {
			Request::Menu { at } => {
				let r = ui.rect(inner.surface);
				let facts = {
					let mut st = inner.state.borrow_mut();
					st.menu_at = Some(at);
					st.editor.menu()
				};
				events.push(CanvasEvent::Menu { x: r.x + at.x as f32, y: r.y + at.y as f32, facts });
			},
			Request::Palette { at } => palette::open::<A>(ui, inner, at),
			Request::PickImage { at } => events.push(CanvasEvent::PickImage { at }),
		}
	}
	for event in events {
		app.canvas_event(inner.key, event);
	}
}

/// Repaints and brings the cursor, the text editor, the empty state and
/// (when `full`) the chrome up to date.
fn refresh_view<A: 'static>(ui: &mut Ui<A>, inner: &Inner, full: bool) {
	ui.mark_paint(inner.surface);
	let (cursor, empty) = {
		let st = inner.state.borrow();
		// The hint invites drawing: tools that only point at or pick what is
		// there (the laser, the lasso) have nothing to say on an empty page.
		let empty = st.editor.doc().paint_order().is_empty()
			&& st.editor.editing().is_none()
			&& st.pressed.is_empty()
			&& !matches!(st.editor.tool(), Tool::Lasso | Tool::Laser);
		(st.editor.cursor(), empty)
	};
	{
		let mut st = inner.state.borrow_mut();
		if st.cursor != Some(cursor) {
			st.cursor = Some(cursor);
			ui.style(inner.surface).text(P::Cursor, cursor.name());
		}
		if st.empty != Some(empty) {
			st.empty = Some(empty);
			ui.set_attr(inner.hint, "hidden", !empty);
		}
	}
	textedit::sync(ui, inner);
	if full {
		chrome::fit(ui, inner);
		chrome::sync(ui, inner);
		palette::sync(ui, inner);
	}
}

/// The pump: ticks a busy editor between input events (a long press, a
/// glide) and raises what it produced.
fn pump<A: CanvasHost>(app: &mut A, key: u64) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let now = app.ui().now;
	{
		let mut st = inner.state.borrow_mut();
		st.pump = false;
		st.editor.tick(now);
	}
	settle(app, &inner, true);
}

/// A pointer, wheel or pinch event on the surface.
fn surface_event<A: CanvasHost>(app: &mut A, key: u64, ev: &mut Event) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let ui = app.ui();
	let origin = inner.sync_size(ui);
	let at = DVec2::new(f64::from(ev.x - origin[0]), f64::from(ev.y - origin[1]));
	let mut full = true;
	match ev.kind {
		EventKind::PointerDown => {
			let Some(button) = input::button(ev) else {
				return;
			};
			// Raw contacts: no long-press menu, no focus default; the canvas
			// takes the keys itself.
			ev.prevent();
			ev.stop();
			// The palette's band takes its own presses; touching the canvas
			// anywhere else puts the palette away.
			if palette::on_band(&inner, at) {
				return;
			}
			palette::close(ui, &inner);
			chrome::close_style(ui, &inner);
			textedit::commit(ui, &inner);
			ui.focus(inner.surface);
			ui.set_pointer_capture(inner.surface);
			let p = input::pointer(ev, origin, button);
			let mut st = inner.state.borrow_mut();
			st.release(p.id);
			st.pressed.push((p.id, button));
			st.editor.pointer_down(&p);
		},
		EventKind::PointerMove => {
			let mut st = inner.state.borrow_mut();
			let button = st.held(ev.pointer.id).unwrap_or(if ev.pointer.eraser {
				Button::Eraser
			} else {
				Button::Primary
			});
			st.editor.pointer_move(&input::pointer(ev, origin, button));
			full = false;
		},
		EventKind::PointerUp => {
			let mut st = inner.state.borrow_mut();
			// The button of its press: an eraser's release may not say so.
			let Some(button) = st.release(ev.pointer.id) else {
				return;
			};
			st.editor.pointer_up(&input::pointer(ev, origin, button));
			if st.pressed.is_empty() {
				ui.release_pointer_capture();
			}
		},
		EventKind::PointerCancel => {
			let mut st = inner.state.borrow_mut();
			if st.release(ev.pointer.id).is_some() {
				st.editor.pointer_cancel(ev.pointer.id);
			}
		},
		EventKind::LostPointerCapture => inner.cancel_presses(),
		EventKind::PointerLeave => {
			let mut st = inner.state.borrow_mut();
			if st.pressed.is_empty() {
				st.editor.pointer_leave();
			}
			full = false;
		},
		EventKind::Wheel => {
			ev.prevent();
			ev.stop();
			let delta = DVec2::new(f64::from(ev.delta[0]), f64::from(ev.delta[1]));
			inner
				.state
				.borrow_mut()
				.editor
				.wheel(at, delta, ev.precise, ev.mods, ev.time);
		},
		EventKind::Magnify => {
			ev.prevent();
			ev.stop();
			inner.state.borrow_mut().editor.magnify(
				at,
				f64::from(ev.scale),
				input::phase(ev.phase),
				ev.time,
			);
		},
		EventKind::SmartMagnify => {
			ev.prevent();
			ev.stop();
			inner.state.borrow_mut().editor.smart_magnify(at, ev.time);
		},
		_ => return,
	}
	settle(app, &inner, full);
}

/// A key on the canvas (not in its text editor).
fn key_event<A: CanvasHost>(app: &mut A, key: u64, ev: &mut Event, down: bool) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let ui = app.ui();
	if ui.closest(ev.target, "textarea,input").is_some() {
		return;
	}
	let Some(k) = ev.key.clone() else {
		return;
	};
	let mods = ev.mods;
	if down && k == Key::Escape && (palette::escape(ui, &inner) || chrome::close_style(ui, &inner)) {
		ev.prevent();
		ev.stop();
		return;
	}
	let mut copied = None;
	let used = {
		let mut st = inner.state.borrow_mut();
		let e = &mut st.editor;
		if down {
			let mut used = false;
			if inner.options.keys {
				if let Some(command) = Command::from_key(&k, mods) {
					used = e.run_measured(command, &mut Measurer(&mut ui.fonts));
				}
				if !used && accel(mods) {
					copied = match k {
						Key::Char('c') => e.copy(),
						Key::Char('x') => e.cut(),
						_ => None,
					};
					used = copied.is_some();
				}
			}
			used || e.key_down(&k, mods)
		} else {
			e.key_up(&k, mods)
		}
	};
	if used {
		ev.prevent();
		ev.stop();
	}
	if let Some(clip) = copied {
		app.canvas_event(key, CanvasEvent::Copied(clip));
	}
	settle(app, &inner, true);
}

/// Whether `mods` hold this platform's command key alone.
const fn accel(mods: Modifiers) -> bool {
	if cfg!(any(target_os = "macos", target_os = "ios")) {
		mods.meta && !mods.ctrl && !mods.alt
	} else {
		mods.ctrl && !mods.meta && !mods.alt
	}
}

/// An Apple Pencil gesture while the canvas holds focus.
fn pencil_event<A: CanvasHost>(app: &mut A, key: u64, ev: &mut Event) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let Some(gesture) = input::pencil(ev) else {
		return;
	};
	ev.stop();
	// The palette opens where the Pencil hovers, when the host knows.
	let origin = inner.sync_size(app.ui());
	let hover = ev
		.pencil
		.and_then(|p| p.hover)
		.filter(|_| gesture == crate::editor::Pencil::Squeeze)
		.map(|[x, y]| DVec2::new(f64::from(x - origin[0]), f64::from(y - origin[1])));
	{
		let mut st = inner.state.borrow_mut();
		st.palette.hover = hover;
		st.editor.pencil(gesture);
	}
	settle(app, &inner, true);
}

/// Focus moved into or out of the canvas: leaving it cancels the presses
/// and the held keys.
fn focus_event<A: CanvasHost>(app: &mut A, key: u64) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let ui = app.ui();
	let root = inner.root;
	let inside = ui
		.focused()
		.is_some_and(|f| f == root || ui.ancestors(f).any(|a| a == root));
	let changed = {
		let mut st = inner.state.borrow_mut();
		let changed = st.focused != inside;
		st.focused = inside;
		changed
	};
	if !changed {
		return;
	}
	if !inside {
		palette::close(ui, &inner);
		inner.cancel_presses();
		inner
			.state
			.borrow_mut()
			.editor
			.key_up(&Key::Space, Modifiers::default());
		ui.release_pointer_capture();
	}
	app.canvas_event(key, CanvasEvent::Focus(inside));
	settle(app, &inner, true);
}

/// A system drag over the surface: images, image files and text drop in.
fn drag_event<A: CanvasHost>(app: &mut A, key: u64, ev: &mut Event) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let ui = app.ui();
	match ev.kind {
		EventKind::DragEnter | EventKind::DragOver => {
			if ev.kinds.files > 0 || ev.kinds.text {
				ev.set_drop_operation(Some(DropOp::Copy));
				ui.add_class(inner.root, "drop");
			}
		},
		EventKind::DragLeave => ui.remove_class(inner.root, "drop"),
		EventKind::Drop => {
			ui.remove_class(inner.root, "drop");
			let Some(data) = ev.data.take() else {
				return;
			};
			let origin = inner.sync_size(ui);
			let mut at = DVec2::new(f64::from(ev.x - origin[0]), f64::from(ev.y - origin[1]));
			let mut pastes: Vec<Paste> = data
				.blobs
				.iter()
				.filter_map(|b| image_paste(b.bytes.to_vec()))
				.collect();
			for path in &data.files {
				match std::fs::read(path) {
					Ok(bytes) => pastes.extend(image_paste(bytes)),
					Err(e) => tracing::debug!(path = %path.display(), %e, "dropped file unread"),
				}
			}
			if pastes.is_empty()
				&& let Some(text) = data.text
			{
				pastes.push(Paste::Text(text));
			}
			{
				let mut st = inner.state.borrow_mut();
				for paste in pastes {
					st.editor
						.paste(paste, Some(at), &mut Measurer(&mut ui.fonts));
					at += DVec2::splat(24.0);
				}
			}
			ui.focus(inner.surface);
			settle(app, &inner, true);
		},
		_ => {},
	}
}

#[cfg(test)]
mod tests;
