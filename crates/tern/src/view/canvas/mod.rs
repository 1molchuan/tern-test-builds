//! Canvas blocks: an endless page of shapes, ink, arrows, text and images
//! among the terminals.
//!
//! `stencil_canvas`'s editor and view draw it, with its tool bar, style
//! panel and zoom pill.
//!
//! A canvas has no file: a block names `canvas:<id>` and the hub of its
//! host keeps it ([`crate::canvas`]), so it saves as it changes, comes back
//! with the session, opens in every window and works on remote hosts like
//! notes. Each block opens the canvas through the window's
//! [`crate::canvas::client::Canvases`] ([`Canvases`] links it to every
//! attached host's daemon, or to this process's hub without one), shows
//! the hub's snapshot, pushes every edit and applies other windows'
//! (another block on the same canvas included) as they arrive. Undo is the
//! block's own: it undoes this window's edits. An edit the host's hub
//! cannot read (its session daemon runs an older Tern, which does not know
//! a newer shape) is refused and goes from the block as it resyncs; an
//! error toast says so, once per canvas until the hub takes one of its
//! edits again, with Restart (session daemon) on this machine or Update
//! for a remote host.
//!
//! Keys: the canvas chords (`keymap::canvas`: tools, undo, the clipboard,
//! arrangement, zoom) apply while the canvas holds the keys outside its
//! text editor; Space, Esc, ⏎, ⌫ and the arrows reach the canvas itself.
//! ⌘C/⌘X put the selection on the pasteboard as the canvas's own flavor,
//! its text and a PNG (on the web the flavor rides in the HTML); ⌘V (and
//! Edit › Paste) takes the canvas's own shapes, Apple Freeform's, image
//! files, an image or text, ⇧⌘V the canvas's own shapes exactly where they
//! were copied. A secondary press opens the object menu; the pane menu
//! exports PNG, SVG or a portable canvas file. Closing a canvas keeps it
//! while its Undo toast is up (⌘Z reopens it, as a closed note), then
//! deletes it; an empty one goes at once.

pub mod script;
#[cfg(native)]
pub mod world;

use std::cell::Ref;

use serde_json::{Value, json};
use stencil_canvas::{
	camera::Camera,
	editor::{CLIP_TYPE, Clip, Command, Editor},
	export,
	geom::DRect,
	model::{Change, Ids, Look, Op, Paper, Snapshot},
	view::{
		CanvasEvent, CanvasHost, CanvasView, Export, Feel, ImageFormat, MenuCommand, MoreFacts,
		Options,
	},
};
use stencil_i18n::tr;
use stencil_kit::{MenuData, MenuItem, Theme, ToastLevel};
use stencil_math::DVec2;
use stencil_system::{DialogResult, FileFilter, OpenDialog};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, NodeId, Ui,
	picture::{self as pictures, Picture},
	ui,
};
use stencil_window::{Clipboard, ClipboardData};

use super::{
	Tern,
	annotate::{self, Annotator},
	keymap::CanvasChord,
	phone_sheet::{self, Detent, Dismiss, Row, Spec},
	stage::Stage,
	touch::{self, Haptic},
};
use crate::{
	canvas::client::{self, Canvases as Client},
	daemon::client::Client as Daemon,
	session::{
		Pane,
		canvas::{self as model, CanvasBlock},
		file::Where,
		hosts::{self, HostId},
	},
};

/// How long a closed canvas can come back (its Undo toast), ms: as long as
/// a closed note's.
const UNDO_MS: f64 = 6_500.0;

/// How long the view rests before where it looks is saved, ms.
const CAMERA_MS: f64 = 600.0;

/// The window's side of every canvas block: the links to the hosts'
/// canvases, the dialogs waiting for answers and the canvases closed
/// within their Undo.
pub struct Canvases {
	/// This window's random bits for its editors' id seeds.
	salt:              u64,
	/// The canvas client: links and documents.
	pub(crate) client: Client,
	/// Hosts linked, with the daemon connection used (`None`: this
	/// process's hub).
	linked:            Vec<(HostId, Option<Daemon>)>,
	/// This machine's in-process hub is linked.
	local:             bool,
	/// Open documents: block, document.
	open:              Vec<(u64, u64)>,
	/// Snapshots waiting for their new block's canvas to open (Open canvas
	/// file…).
	imports:           Vec<(u64, Snapshot)>,
	/// Canvases closed within their Undo, oldest first.
	closing:           Vec<Closed>,
	/// A paste waiting for the clipboard (the object menu's, a chord's):
	/// the block, where (view px; `None`: where the editor puts it) and
	/// whether in place.
	paste_at:          Option<(u64, Option<DVec2>, bool)>,
	/// The canvas block whose selection the phone's Style sheet shows.
	styling:           Option<u64>,
}

impl Default for Canvases {
	fn default() -> Self {
		Self {
			salt:     salt(),
			client:   Client::new(),
			linked:   Vec::new(),
			local:    false,
			open:     Vec::new(),
			imports:  Vec::new(),
			closing:  Vec::new(),
			paste_at: None,
			styling:  None,
		}
	}
}

/// Random bits (the clock where the platform gives no randomness).
fn salt() -> u64 {
	#[cfg(native)]
	{
		let mut bytes = [0u8; 8];
		if getrandom::fill(&mut bytes).is_ok() {
			return u64::from_le_bytes(bytes);
		}
	}
	web_time::SystemTime::now()
		.duration_since(web_time::UNIX_EPOCH)
		.map_or_default(|d| d.as_nanos() as u64)
}

impl Canvases {
	/// Hands the window's wake to this process's hub's answers.
	pub fn set_wake(&mut self, wake: stencil_thread::Wake) {
		self.client.set_wake(wake);
	}
}

/// What a native dialog was asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ask {
	/// Open canvas file….
	Open,
	/// An image to insert into block `.0` at page point `.1`.
	Image(u64, DVec2),
	/// Where to export block `.0` as `.1`.
	#[cfg(native)]
	Export(u64, Export),
}

/// A canvas closed within its Undo.
#[derive(Clone, Debug)]
struct Closed {
	/// Its block's host.
	host:  HostId,
	/// What the block showed.
	block: CanvasBlock,
}

/// Where a block's canvas stands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
	/// Its host has not answered yet.
	Loading,
	/// It shows.
	Ready,
	/// It can't show: why.
	Failed(String),
}

impl Phase {
	/// Its name in `state` and reads.
	const fn code(&self) -> &'static str {
		match self {
			Self::Loading => "loading",
			Self::Ready => "ready",
			Self::Failed(_) => "failed",
		}
	}
}

/// One canvas block's mounted view.
pub struct CanvasBlockView {
	/// The block.
	pub id: u64,
	/// `.tn-canvas`.
	root:   NodeId,
	/// `.cb-state`, the card over a canvas that can't show.
	state:  NodeId,
	/// The canvas.
	view:   CanvasView,
	/// The block's host.
	host:   HostId,
	/// The canvas the document is about.
	canvas: String,
	/// The open document ([`Client::open`]).
	doc:    Option<u64>,
	/// Where the canvas stands.
	phase:  Phase,
	/// The phase the state card shows.
	shown:  Option<Phase>,
	/// The theme the canvas last drew in.
	dark:   Option<bool>,
	/// A save of the camera is due.
	saving: bool,
	/// Edits made before the document opened.
	outbox: Vec<Change>,
}

impl CanvasBlockView {
	/// Whether keyboard focus is inside the block.
	pub fn holds_focus(&self, ui: &Ui<Tern>) -> bool {
		self.view.holds_focus(ui)
	}

	/// Gives the canvas the keys.
	pub fn focus(&self, ui: &mut Ui<Tern>) {
		self.view.focus(ui);
	}
}

/// Canvas `key`'s view: canvas block `key`'s, or the image annotator's
/// ([`annotate::KEY`]), whose canvas the blocks' clipboard, menu and export
/// paths serve too.
fn view_of<'a>(stage: &'a Stage, annotator: &'a Annotator, key: u64) -> Option<&'a CanvasView> {
	if key == annotate::KEY {
		annotator.view()
	} else {
		stage.canvas(key).map(|v| &v.view)
	}
}

impl CanvasHost for Tern {
	fn canvas(&mut self, key: u64) -> Option<&mut CanvasView> {
		if key == annotate::KEY {
			return self.annotator.view_mut();
		}
		self.stage.canvas_mut(key).map(|v| &mut v.view)
	}

	fn canvas_event(&mut self, key: u64, event: CanvasEvent) {
		if key == annotate::KEY && annotate::canvas_event(self, &event) {
			return;
		}
		match event {
			CanvasEvent::Changed(changes) => push(self, key, changes),
			CanvasEvent::Menu { x, y, facts } => {
				let items = object_menu(key, stencil_canvas::view::menu_items(&facts));
				super::menus::open_at(self, x, y, items);
			},
			CanvasEvent::Copied(clip) => put_clip(self, key, clip, None),
			CanvasEvent::CopyAs(ImageFormat::Png) => copy_png(self, key),
			CanvasEvent::CopyAs(ImageFormat::Svg) => copy_svg(self, key),
			CanvasEvent::Paste { at } => {
				self.canvases.paste_at = Some((key, at, false));
				self.input.paste = Some(super::Paste::Pane);
			},
			CanvasEvent::PickImage { at } => pick_image(self, key, at),
			CanvasEvent::Export(what) => export_dialog(self, key, what),
			CanvasEvent::Focus(_) => {},
			CanvasEvent::Minimap(on) => {
				self.session.set_canvas_minimap(key, on);
				self.session.publish();
			},
			CanvasEvent::Styling(on) => style_sheet(self, key, on),
			CanvasEvent::Feel(feel) => touch::haptic(self, match feel {
				Feel::Selection => Haptic::Selection,
				Feel::Snap => Haptic::Light,
				Feel::Limit => Haptic::Rigid,
			}),
			CanvasEvent::More(facts) => more_sheet(self, key, facts),
		}
	}
}

/// The phone's Style sheet for canvas block `key`'s selection: raised when
/// something with a style is selected (again for a new selection), taken
/// away when nothing is. The tool dock rides above it, lifted over the
/// sheet ([`CanvasView::lift_tools`]).
fn style_sheet(app: &mut Tern, key: u64, on: bool) {
	if !on {
		if app.canvases.styling == Some(key) {
			phone_sheet::close(app);
		}
		return;
	}
	let sub = CanvasView::selection_name(app, key);
	let spec = Spec::new(tr!("blocks.canvas.style"))
		.sub(sub)
		.dismiss(Dismiss::Done)
		.at(Detent::Medium)
		.class("cb-style")
		.on_close(move |app: &mut Tern| {
			CanvasView::unmount_style(app, key);
			if app.canvases.styling == Some(key) {
				app.canvases.styling = None;
			}
			let Tern { stage, ui, .. } = app;
			if let Some(view) = stage.canvas(key) {
				view.view.lift_tools(ui, None);
			}
		});
	phone_sheet::open(app, spec, move |app, parts| {
		CanvasView::mount_style(app, key, parts.page);
	});
	app.canvases.styling = Some(key);
	let Tern { stage, ui, .. } = app;
	if let Some(view) = stage.canvas(key) {
		let body = ui.body();
		view.view.lift_tools(ui, Some(body));
	}
}

/// The looks the phone's "…" sheet offers: value, look, label.
fn looks() -> [(&'static str, Look, std::borrow::Cow<'static, str>); 3] {
	[
		("clean", Look::Clean, tr!("blocks.canvas.clean")),
		("mono", Look::Mono, tr!("blocks.canvas.mono")),
		("sketch", Look::Sketch, tr!("blocks.canvas.sketch")),
	]
}

/// The papers the phone's "…" sheet offers: value, paper, label.
fn papers() -> [(&'static str, Paper, std::borrow::Cow<'static, str>); 4] {
	[
		("dots", Paper::Dots, tr!("blocks.canvas.dots")),
		("grid", Paper::Grid, tr!("blocks.canvas.grid")),
		("lines", Paper::Lines, tr!("blocks.canvas.lines")),
		("none", Paper::None, tr!("blocks.canvas.blank")),
	]
}

/// The phone's "…" sheet for canvas block `key` (the desktop popover's
/// choices as 44 px rows and segments, no shortcuts): the tools the dock
/// leaves out, Look and Paper, Keep tool after drawing, then export and
/// copy as a picture. A tool, export or copy closes it; Look, Paper and
/// the switch apply in place.
fn more_sheet(app: &mut Tern, key: u64, facts: MoreFacts) {
	let spec = Spec::new(tr!("blocks.canvas.canvas"))
		.class("cb-more")
		.at(Detent::Medium);
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		if !facts.tools.is_empty() || facts.image {
			let group = phone_sheet::group(ui, parts.page, &tr!("blocks.canvas.tools"));
			for (tool, icon, label) in facts.tools {
				let row = Row::new(label)
					.icon(Icon::from(icon))
					.on_click(move |app| {
						phone_sheet::close(app);
						CanvasView::run(app, key, Command::Tool(tool));
					})
					.mount(ui, group);
				if tool == facts.tool {
					ui.add_class(row, "on");
					ui.set_attr(row, "aria-current", "true");
				}
			}
			if facts.image {
				Row::new(tr!("blocks.canvas.insert_image"))
					.icon(Icon::Image)
					.on_click(move |app| {
						phone_sheet::close(app);
						CanvasView::run(app, key, Command::InsertImage);
					})
					.mount(ui, group);
			}
		}
		let group = phone_sheet::group(ui, parts.page, &tr!("blocks.canvas.page"));
		let look_options = looks();
		let look = look_options
			.iter()
			.find(|l| l.1 == facts.look)
			.map_or("clean", |l| l.0);
		segment(
			ui,
			group,
			&tr!("blocks.canvas.look"),
			&look_options.map(|l| (l.0, l.2)),
			look,
			move |app, v| {
				if let Some(&(_, look, _)) = looks().iter().find(|l| l.0 == v) {
					CanvasView::run(app, key, Command::Look(look));
				}
			},
		);
		let paper_options = papers();
		let paper = paper_options
			.iter()
			.find(|p| p.1 == facts.paper)
			.map_or("dots", |p| p.0);
		segment(
			ui,
			group,
			&tr!("blocks.canvas.paper"),
			&paper_options.map(|p| (p.0, p.2)),
			paper,
			move |app, v| {
				if let Some(&(_, paper, _)) = papers().iter().find(|p| p.0 == v) {
					CanvasView::run(app, key, Command::Paper(paper));
				}
			},
		);
		Row::new(tr!("blocks.canvas.keep_tool_after_drawing"))
			.icon(Icon::Lock)
			.switch(facts.locked, move |app, _| {
				CanvasView::run(app, key, Command::ToggleToolLock);
			})
			.mount(ui, group);
		let group = phone_sheet::group(ui, parts.page, &tr!("blocks.canvas.share"));
		for (label, what) in [
			(tr!("blocks.canvas.export_as_png"), Export::Png),
			(tr!("blocks.canvas.export_as_svg"), Export::Svg),
			(tr!("blocks.canvas.export_canvas_file"), Export::Canvas),
		] {
			Row::new(label)
				.icon(Icon::Download)
				.on_click(move |app| {
					phone_sheet::close(app);
					export_dialog(app, key, what);
				})
				.mount(ui, group);
		}
		for (label, format) in [
			(tr!("blocks.canvas.copy_as_png"), ImageFormat::Png),
			(tr!("blocks.canvas.copy_as_svg"), ImageFormat::Svg),
		] {
			Row::new(label)
				.icon(Icon::Copy)
				.on_click(move |app| {
					phone_sheet::close(app);
					match format {
						ImageFormat::Png => copy_png(app, key),
						ImageFormat::Svg => copy_svg(app, key),
					}
				})
				.mount(ui, group);
		}
	});
}

/// A segmented control in a sheet row labelled `label` (`.cb-seg`, 44 px):
/// `options` (value, label), `value` selected; `f` runs with the new value
/// and a tick.
fn segment(
	ui: &mut Ui<Tern>,
	group: NodeId,
	label: &str,
	options: &[(&'static str, std::borrow::Cow<'static, str>)],
	value: &'static str,
	f: impl Fn(&mut Tern, &str) + 'static,
) {
	let row = phone_sheet::control_row(ui, group, label, None);
	let mut seg = stencil_kit::Segmented::default();
	for (v, l) in options {
		seg = seg.option(*v, l.as_ref());
	}
	let seg = seg
		.value(value)
		.on_change(move |app: &mut Tern, v| {
			touch::haptic(app, Haptic::Selection);
			f(app, v);
		})
		.mount(ui, row);
	ui.add_class(seg.root, "mode-seg");
	ui.add_class(seg.root, "cb-seg");
	ui.set_attr(seg.root, "aria-label", label.to_owned());
}

/// The editor's id seed for block `id`: random in a window, the block's
/// id in headless runs (which repeat).
pub const fn seed(app: &Tern, id: u64) -> u64 {
	if app.session.ephemeral() {
		id
	} else {
		app.canvases.salt ^ id.wrapping_mul(0x9e37_79b9_7f4a_7c15)
	}
}

/// Mounts canvas block `id`'s view into its pane `body`; the canvas opens
/// on the next sync. Where the view last looked comes back.
pub fn mount(
	ui: &mut Ui<Tern>,
	body: NodeId,
	id: u64,
	block: &CanvasBlock,
	seed: u64,
) -> CanvasBlockView {
	let r = ui!(ui, body => <div class="tn-canvas"/>);
	let mut editor = Editor::new(Snapshot::default(), seed);
	if let Some(c) = block.camera {
		editor.set_camera(Camera { origin: DVec2::new(c.x, c.y), zoom: c.zoom });
	}
	let view = CanvasView::mount(ui, r.root, id, editor, Options { keys: false, chrome: true });
	view.set_minimap(ui, block.minimap);
	let state = ui!(ui, r.root => <div class="cb-state" hidden/>).root;
	CanvasBlockView {
		id,
		root: r.root,
		state,
		view,
		host: hosts::host_of(id),
		canvas: block.canvas.clone(),
		doc: None,
		phase: Phase::Loading,
		shown: None,
		dark: None,
		saving: false,
		outbox: Vec::new(),
	}
}

/// The focused pane, when it is a canvas block.
pub fn focused(app: &Tern) -> Option<u64> {
	app.session
		.focused()
		.filter(|p| p.canvas().is_some())
		.map(|p| p.id)
}

/// The canvas holding the keys outside its text editor: the image
/// annotator's while it shows (over every block), else the focused canvas
/// block's (once it shows).
fn keys_in(app: &Tern) -> Option<u64> {
	if annotate::is_open(app) {
		return annotate::holds_keys(app).then_some(annotate::KEY);
	}
	let id = focused(app)?;
	let view = app.stage.canvas(id)?;
	let f = app.ui.focused()?;
	(view.phase == Phase::Ready
		&& view.holds_focus(&app.ui)
		&& app.ui.closest(f, "input,textarea").is_none())
	.then_some(id)
}

/// Links every attached host's canvases through its daemon connection
/// (again when another connection replaced it), and this machine's to
/// this process's hub once it settled without a daemon, as file blocks'
/// hubs link (`file::link_hosts`).
fn link_hosts(app: &mut Tern) {
	let Tern { session, canvases, .. } = app;
	let links = session.file_links();
	for (host, daemon) in &links {
		let linked = canvases.linked.iter().find(|(h, _)| h == host);
		if linked.is_some_and(|(_, c)| c.as_ref().is_none_or(|c| c.same(daemon))) {
			continue;
		}
		canvases.client.connect(*host, daemon);
		canvases.linked.retain(|(h, _)| h != host);
		canvases.linked.push((*host, Some(daemon.clone())));
	}
	#[cfg(native)]
	if !canvases.local && !canvases.client.is_linked(hosts::LOCAL) && session.files_in_process() {
		canvases.local = true;
		if let Some(hub) = crate::canvas::hub::local(session.is_ephemeral()) {
			canvases.client.in_process(hosts::LOCAL, &hub);
			canvases.linked.push((hosts::LOCAL, None));
		}
	}
	let alive: Vec<HostId> = links.iter().map(|(h, _)| *h).collect();
	let Canvases { client, linked, local, .. } = canvases;
	linked.retain(|(h, _)| {
		let keep = alive.contains(h) || (*h == hosts::LOCAL && *local);
		if !keep {
			client.disconnect(*h);
		}
		keep
	});
}

/// Opens each block's canvas (again when another window pointed the block
/// at another one) and closes the documents no block shows.
fn bind(app: &mut Tern) {
	let Tern { session, stage, canvases, .. } = app;
	let Canvases { client, open, .. } = canvases;
	open.retain(|&(block, doc)| {
		let shown = stage.canvas(block).is_some_and(|v| v.doc == Some(doc));
		if !shown {
			client.close(doc);
		}
		shown
	});
	for view in stage.canvas_views() {
		let name = session
			.pane(view.id)
			.and_then(Pane::canvas)
			.map(|b| b.canvas.as_str());
		if let Some(name) = name
			&& name != view.canvas
		{
			if let Some(doc) = view.doc.take() {
				client.close(doc);
				open.retain(|&(_, d)| d != doc);
			}
			view.canvas = name.to_owned();
			view.phase = Phase::Loading;
		}
		if view.doc.is_none() {
			let doc = client.open(view.host, &view.canvas);
			view.doc = Some(doc);
			open.push((view.id, doc));
			for change in std::mem::take(&mut view.outbox) {
				client.push(doc, &change);
			}
		}
	}
}

/// Links hosts, opens and closes canvases, and brings each block's theme
/// and state card up to date. Runs with every stage sync.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("canvas_sync").entered();
	link_hosts(app);
	bind(app);
	let dark = app.theme == Theme::Dark;
	let phone = super::phone::on(app);
	let ids: Vec<u64> = app.stage.canvas_views_ref().map(|v| v.id).collect();
	for id in ids {
		let Some(view) = app.stage.canvas_mut(id) else {
			continue;
		};
		view.view.set_phone(&mut app.ui, phone);
		let flip = view.dark.replace(dark).is_some_and(|d| d != dark);
		if view.shown.as_ref() != Some(&view.phase) {
			view.shown = Some(view.phase.clone());
			let (root, state, phase) = (view.root, view.state, view.phase.clone());
			show_state(&mut app.ui, id, root, state, &phase);
		}
		if flip {
			CanvasView::refresh(app, id);
		}
	}
}

/// The card over a canvas that can't show (none while it loads or shows).
fn show_state(ui: &mut Ui<Tern>, id: u64, root: NodeId, card: NodeId, phase: &Phase) {
	ui.clear_children(card);
	let failed = matches!(phase, Phase::Failed(_));
	ui.toggle_class(root, "noted", failed);
	ui.set_attr(card, "hidden", !failed);
	if let Phase::Failed(reason) = phase {
		let reason = reason.clone();
		ui!(ui, card =>
			<div class="cb-card" role="alert">
				<span class="cb-ring"><i:sketch/></span>
				<div class="cb-t">{tr!("blocks.canvas.couldn_t_open_this_canvas")}</div>
				<div class="cb-err">{reason}</div>
				<button class="btn" on:click={move |app: &mut Tern, _| retry(app, id)}>{tr!("blocks.canvas.try_again")}</button>
			</div>
		);
	}
}

/// Opens block `id`'s canvas afresh after it failed.
fn retry(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.canvas_mut(id) {
		view.doc = None;
		view.phase = Phase::Loading;
	}
	app.render();
}

/// The block showing document `doc`.
fn block_of(app: &Tern, doc: u64) -> Option<u64> {
	app.canvases
		.open
		.iter()
		.find(|&&(_, d)| d == doc)
		.map(|&(block, _)| block)
}

/// Applies what the hubs said: snapshots, other windows' edits, failures.
pub fn poll(app: &mut Tern) {
	let events: Vec<client::CanvasEvent> = app.canvases.client.poll().collect();
	if events.is_empty() {
		return;
	}
	let mut render = false;
	for event in events {
		render |= apply(app, event);
	}
	if render {
		app.render();
	}
}

/// Applies one hub event; whether the blocks need a render.
fn apply(app: &mut Tern, event: client::CanvasEvent) -> bool {
	use client::CanvasEvent as E;
	match event {
		E::Snapshot { doc, snapshot, replay, first, .. } => {
			let Some(id) = block_of(app, doc) else {
				return false;
			};
			CanvasView::reset(app, id, snapshot);
			for change in &replay {
				CanvasView::receive(app, id, change);
			}
			if first && let Some(at) = app.canvases.imports.iter().position(|(b, _)| *b == id) {
				let (_, snapshot) = app.canvases.imports.remove(at);
				land(app, id, doc, snapshot);
			}
			set_phase(app, id, Phase::Ready)
		},
		E::Changed { doc, change, replay, .. } => {
			if let Some(id) = block_of(app, doc) {
				CanvasView::receive(app, id, &change);
				for change in &replay {
					CanvasView::receive(app, id, change);
				}
			}
			false
		},
		E::Acked { .. } => false,
		E::Refused { doc, number, error, notify } => {
			tracing::warn!(doc, number, %error, "canvas change refused; resyncing");
			if notify
				&& matches!(error, crate::canvas::wire::Error::Malformed(_))
				&& let Some(id) = block_of(app, doc)
			{
				needs_newer_daemon(app, id);
			}
			false
		},
		E::Failed { doc, error } => {
			let Some(id) = block_of(app, doc) else {
				return false;
			};
			tracing::warn!(doc, %error, "canvas cannot show");
			app.canvases.open.retain(|&(_, d)| d != doc);
			set_phase(app, id, Phase::Failed(error.to_string()))
		},
	}
}

/// Tells the user block `id`'s change is gone: its host's hub could not
/// read it, its session daemon running an older Tern. On this machine
/// Restart session daemon brings it up to date, on a remote host an update
/// of its Tern.
fn needs_newer_daemon(app: &mut Tern, id: u64) {
	let Some(host) = app.stage.canvas(id).map(|v| v.host) else {
		return;
	};
	#[cfg(native)]
	if hosts::on_this_machine(host) {
		let text = &tr!("blocks.canvas.this_canvas_change_needs_a_newer_session_daemon");
		let sub = &tr!("blocks.canvas.run_restart_session_daemon");
		if super::daemon::restartable(app) {
			stencil_kit::toast_action(
				&mut app.ui,
				ToastLevel::Error,
				text,
				sub,
				&tr!("blocks.canvas.restart"),
				"",
				super::daemon::restart,
			);
		} else {
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, text, sub);
		}
		return;
	}
	let name = app.session.host(host).map_or_default(|h| h.name.clone());
	let old = super::hosts::too_old(&name, &tr!("blocks.canvas.keep_this_canvas_change"));
	#[cfg(desktop)]
	stencil_kit::toast_action(
		&mut app.ui,
		ToastLevel::Error,
		&old.title,
		&old.detail,
		&tr!("blocks.canvas.update"),
		"",
		move |app: &mut Tern| super::hosts::update::start(app, host),
	);
	#[cfg(not(desktop))]
	stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &old.title, &old.detail);
}

/// Moves block `id` to `phase`; whether it changed.
fn set_phase(app: &mut Tern, id: u64, phase: Phase) -> bool {
	let Some(view) = app.stage.canvas_mut(id) else {
		return false;
	};
	let changed = view.phase != phase;
	view.phase = phase;
	changed
}

/// Puts `snapshot`'s records on block `id`'s fresh canvas (document `doc`)
/// as one edit no undo takes back.
fn land(app: &mut Tern, id: u64, doc: u64, snapshot: Snapshot) {
	let ops = std::iter::once(Op::Meta(snapshot.meta))
		.chain(snapshot.assets.into_iter().map(Op::PutAsset))
		.chain(snapshot.shapes.into_iter().map(Op::Put))
		.collect();
	let change = Change { ops };
	CanvasView::receive(app, id, &change);
	app.canvases.client.push(doc, &change);
	CanvasView::run(app, id, Command::ZoomToFit);
}

/// Block `key`'s edits go to its host (or wait for its document).
fn push(app: &mut Tern, key: u64, changes: Vec<Change>) {
	let Tern { stage, canvases, .. } = app;
	let Some(view) = stage.canvas_mut(key) else {
		return;
	};
	match view.doc {
		Some(doc) => {
			for change in &changes {
				if canvases.client.push(doc, change).is_none() {
					tracing::debug!(doc, "canvas edit not pushed: the canvas is gone");
				}
			}
		},
		None => view.outbox.extend(changes),
	}
}

/// Arms a save after canvas input or whenever an app frame sees a new camera.
/// A flight may not have displaced its camera until the first paint.
pub fn tick(app: &mut Tern) {
	let Tern { stage, session, ui, .. } = app;
	for view in stage.canvas_views() {
		if view.saving {
			continue;
		}
		let editor = view.view.editor();
		let saved = session
			.pane(view.id)
			.and_then(Pane::canvas)
			.and_then(|b| b.camera);
		if editor.moving() || moved(saved, editor.camera()) {
			view.saving = true;
			let id = view.id;
			ui.after(CAMERA_MS, move |app: &mut Tern| save_camera(app, id));
		}
	}
}

/// Whether `camera` differs from where the session says the view looks
/// (the canvas's origin at 100% when it says nothing).
fn moved(saved: Option<model::Camera>, camera: Camera) -> bool {
	saved.unwrap_or_default() != stored(camera)
}

/// `camera` as the session keeps it.
const fn stored(camera: Camera) -> model::Camera {
	model::Camera { x: camera.origin.x, y: camera.origin.y, zoom: camera.zoom }
}

/// Saves where block `id`'s view looks, unless it still moves.
fn save_camera(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.canvas_mut(id) else {
		return;
	};
	let (camera, moving) = {
		let editor = view.view.editor();
		(editor.camera(), editor.moving())
	};
	if moving {
		app.ui
			.after(CAMERA_MS, move |app: &mut Tern| save_camera(app, id));
		return;
	}
	view.saving = false;
	// The structure keeps it (an unchanged one publishes nothing).
	app.session.set_canvas_camera(id, stored(camera));
	app.session.publish();
}

/// Whether `chord`'s keys run it now.
///
/// In the focused canvas block while its canvas holds the keys outside its
/// text editor. Undo and redo apply only when there is something to undo
/// or redo, and copy and cut with a selection, so the keys they share
/// reach what comes after them otherwise.
pub fn applies(app: &Tern, chord: CanvasChord) -> bool {
	let Some(view) = keys_in(app).and_then(|id| app.stage.canvas(id)) else {
		return false;
	};
	let editor = view.view.editor();
	if editor.editing().is_some() {
		return false;
	}
	match chord {
		CanvasChord::Run(c @ (Command::Undo | Command::Redo)) => editor.can(c),
		CanvasChord::Copy | CanvasChord::Cut => !editor.selection().is_empty(),
		_ => true,
	}
}

/// Runs `chord` in the focused canvas block (keys, the palette).
pub fn run_chord(app: &mut Tern, chord: CanvasChord) {
	let Some(id) = focused(app) else {
		return;
	};
	let _span = tracing::debug_span!("canvas_chord", id, chord = chord.id()).entered();
	match chord {
		CanvasChord::Run(command) => {
			CanvasView::run(app, id, command);
		},
		CanvasChord::Copy => {
			copy(app, id);
		},
		CanvasChord::Cut => {
			cut(app, id);
		},
		CanvasChord::Paste => ask_paste(app, id, false),
		CanvasChord::PasteInPlace => ask_paste(app, id, true),
		CanvasChord::CopyAsPng => copy_png(app, id),
	}
}

/// The chords the palette lists while a canvas block has focus.
pub fn palette_chords(app: &Tern) -> Vec<CanvasChord> {
	let ready = focused(app)
		.and_then(|id| app.stage.canvas(id))
		.is_some_and(|v| v.phase == Phase::Ready);
	if ready {
		CanvasChord::all()
	} else {
		Vec::new()
	}
}

/// Canvas block `id`'s editor once its canvas shows; why not otherwise
/// (no canvas block, still opening, failed).
pub fn editor(app: &Tern, id: u64) -> Result<Ref<'_, Editor>, String> {
	let view = app
		.stage
		.canvas(id)
		.ok_or_else(|| tr!("blocks.canvas.block_id_is_no_canvas_block", id = id))?;
	match &view.phase {
		Phase::Ready => Ok(view.view.editor()),
		Phase::Loading => Err(tr!("blocks.canvas.canvas_block_id_is_still_opening", id = id)),
		Phase::Failed(reason) => Err(tr!(
			"blocks.canvas.canvas_block_id_can_t_open_reason",
			id = id,
			reason = stencil_i18n::Arg::display(&reason)
		)),
	}
}

/// The selection (empty: nothing selected) of canvas `id`.
fn selection(app: &Tern, id: u64) -> Vec<stencil_canvas::model::Id> {
	view_of(&app.stage, &app.annotator, id).map_or_default(|v| v.editor().selection().to_vec())
}

/// Page area `area` of block `id` in the window's theme, at `scale` px per
/// page unit (the shapes on the page's color), drawn and handed to `then`
/// as PNG bytes.
///
/// # Errors
/// When block `id` is no canvas block.
pub fn shot(
	app: &mut Tern,
	id: u64,
	area: DRect,
	scale: f32,
	then: impl FnOnce(&mut Tern, Result<Vec<u8>, String>) + 'static,
) -> Result<(), String> {
	let dark = app.theme == Theme::Dark;
	let picture = {
		let Tern { stage, ui, .. } = app;
		let editor = stage
			.canvas(id)
			.ok_or_else(|| tr!("blocks.canvas.block_id_is_no_canvas_block", id = id))?
			.view
			.editor();
		let options = export::Options { frame: Some(area), ..export::Options::default() };
		export::picture(editor.doc(), None, dark, &options, &mut ui.fonts, scale)
			.map_err(|e| e.to_string())?
	};
	let size = picture.size;
	app.ui.picture(picture, move |app: &mut Tern, pixels| {
		then(app, export::png(size, pixels).map_err(|e| e.to_string()));
	});
	Ok(())
}

/// Shapes `ids` of canvas `id` as a picture to draw in the window's theme,
/// or the whole canvas when `ids` is `None`.
fn picture(app: &mut Tern, id: u64, ids: Option<&[stencil_canvas::model::Id]>) -> Option<Picture> {
	let dark = app.theme == Theme::Dark;
	let Tern { stage, annotator, ui, .. } = app;
	let editor = view_of(stage, annotator, id)?.editor();
	let options = export::Options::default();
	export::picture(editor.doc(), ids, dark, &options, &mut ui.fonts, export::SCALE)
		.inspect_err(|error| tracing::debug!(%error, "canvas not drawn as a picture"))
		.ok()
}

/// Says the canvas made no picture to copy.
fn nothing_to_copy(app: &mut Tern) {
	stencil_kit::toast_level(
		&mut app.ui,
		ToastLevel::Info,
		&tr!("blocks.canvas.nothing_to_copy"),
		&tr!("blocks.canvas.the_canvas_is_empty"),
	);
}

/// Puts `clip` on the pasteboard in one write: the canvas's own flavor, its
/// text and a picture (`picture`, else drawn from the clip's shapes while
/// they exist; [`pictures::copy`]): natively once the picture is drawn
/// (without it when it does not draw), in the browser at once, inside the
/// copy's gesture. The web's Clipboard API carries no custom flavor, so
/// there the clip also rides in the HTML flavor ([`Clip::html`]).
fn put_clip(app: &mut Tern, id: u64, clip: Clip, picture: Option<Picture>) {
	let picture = picture.or_else(|| self::picture(app, id, Some(&clip.ids)));
	let html = cfg!(wasm).then(|| clip.html());
	let data = ClipboardData {
		text: clip.text,
		html,
		custom: vec![(CLIP_TYPE.to_owned(), clip.data)],
		..ClipboardData::default()
	};
	let Some(picture) = picture else {
		app.system.set_clipboard(data);
		return;
	};
	#[cfg(native)]
	let plain = data.clone();
	let scale = f64::from(export::SCALE);
	pictures::copy(app, picture, scale, data, move |app: &mut Tern, data| {
		#[cfg(native)]
		let data = data.or(Some(plain));
		if let Some(data) = data {
			app.system.set_clipboard(data);
		}
	});
}

/// Copies canvas `id`'s selection; false when it doesn't hold the keys
/// ([`keys_in`]: its text editor has them, another canvas does, or it is
/// no canvas) or has nothing selected.
pub fn copy(app: &mut Tern, id: u64) -> bool {
	if keys_in(app) != Some(id) {
		return false;
	}
	let Some(clip) = CanvasView::copy(app, id) else {
		return false;
	};
	put_clip(app, id, clip, None);
	true
}

/// Cuts canvas `id`'s selection's unlocked shapes (their picture rendered
/// first); whether there were any.
fn cut(app: &mut Tern, id: u64) -> bool {
	let ids = view_of(&app.stage, &app.annotator, id).map_or_default(|v| {
		let editor = v.editor();
		let doc = editor.doc();
		editor
			.selection()
			.iter()
			.copied()
			.filter(|&s| doc.shape(s).is_some_and(|s| !s.locked))
			.collect::<Vec<_>>()
	});
	if ids.is_empty() {
		return false;
	}
	let picture = picture(app, id, Some(&ids));
	let Some(clip) = CanvasView::cut(app, id) else {
		return false;
	};
	put_clip(app, id, clip, picture);
	true
}

/// Edit › Copy (`cut`: Cut) while a canvas holds the keys; whether one
/// did.
pub fn edit_command(app: &mut Tern, cut_it: bool) -> bool {
	let Some(id) = keys_in(app) else {
		return false;
	};
	if cut_it { cut(app, id) } else { copy(app, id) }
}

/// Whether a paste waiting for the clipboard goes to a canvas: the object
/// menu's, or ⌘V while a canvas holds the keys.
pub fn takes_paste(app: &Tern) -> bool {
	app.canvases.paste_at.is_some() || keys_in(app).is_some()
}

/// Asks the window for the clipboard to paste into block `id`, in place
/// (where the shapes were copied) or where the editor puts it.
pub const fn ask_paste(app: &mut Tern, id: u64, in_place: bool) {
	app.canvases.paste_at = Some((id, None, in_place));
	app.input.paste = Some(super::Paste::Pane);
}

/// Pastes `clipboard` into the canvas [`takes_paste`] names.
///
/// In the order [`stencil_canvas::view::read`] gives every host: the canvas's
/// own shapes (its copies carry a picture too, which must not win), Apple
/// Freeform's, image files, an image, else text. Whether anything landed.
pub fn paste(app: &mut Tern, clipboard: &dyn Clipboard) -> bool {
	let Some((id, at, in_place)) = app
		.canvases
		.paste_at
		.take()
		.or_else(|| keys_in(app).map(|id| (id, None, false)))
	else {
		return false;
	};
	CanvasView::paste_board(app, id, clipboard, at, in_place)
}

/// The object menu `entries` of block `key` as the house popover's rows.
/// The web client saves no files, so it leaves Export As out.
fn object_menu(key: u64, mut entries: Vec<MenuData<MenuCommand>>) -> Vec<MenuItem<Tern>> {
	fn prepare(entries: &mut Vec<MenuData<MenuCommand>>) {
		let exports = |e: &MenuData<MenuCommand>| matches!(e.command, Some(MenuCommand::ExportAs(_)));
		entries.retain(|entry| !cfg!(wasm) || !(exports(entry) || entry.submenu.iter().any(exports)));
		for entry in entries {
			if let Some(command) = entry.command {
				entry.keys = Some(shortcut(command));
			}
			prepare(&mut entry.submenu);
		}
	}
	prepare(&mut entries);
	stencil_kit::menu_items(entries, move |app: &mut Tern, command| {
		menu_command(app, key, command);
	})
}

/// The keys the object menu shows for `command`: the first the keymap runs
/// its chord by, if any.
fn shortcut(command: MenuCommand) -> String {
	let chord = match command {
		MenuCommand::Cut => CanvasChord::Cut,
		MenuCommand::Copy => CanvasChord::Copy,
		MenuCommand::Paste => CanvasChord::Paste,
		MenuCommand::CopyAs(ImageFormat::Png) => CanvasChord::CopyAsPng,
		MenuCommand::CopyAs(ImageFormat::Svg) | MenuCommand::ExportAs(_) => return String::new(),
		MenuCommand::Run(c) => CanvasChord::Run(c),
	};
	super::keymap::shown_label(&super::keymap::Action::Canvas(chord))
}

/// Runs object menu command `command` on block `key`.
fn menu_command(app: &mut Tern, key: u64, command: MenuCommand) {
	match command {
		// The picture renders before the shapes go.
		MenuCommand::Cut => {
			cut(app, key);
		},
		MenuCommand::Copy => {
			if let Some(clip) = CanvasView::copy(app, key) {
				put_clip(app, key, clip, None);
			}
		},
		command => {
			CanvasView::menu_command(app, key, command);
		},
	}
}

/// Asks for an image to insert into block `id` at page point `at`.
fn pick_image(app: &mut Tern, id: u64, at: DVec2) {
	let dialog = OpenDialog {
		title: Some(tr!("blocks.canvas.insert_image_2").into_owned()),
		button: Some(tr!("blocks.canvas.insert").into_owned()),
		multiple: true,
		filters: vec![FileFilter {
			name:       tr!("blocks.canvas.images").into_owned(),
			extensions: stencil_image::Format::all_extensions()
				.chain(["svg"])
				.map(String::from)
				.collect(),
		}],
		..OpenDialog::default()
	};
	app.system
		.open_dialog_then(dialog, move |app: &mut Tern, result| {
			answer(app, Ask::Image(id, at), &result);
		});
}

/// New canvas block: an empty canvas beside the focused block, on the
/// current host.
pub fn open(app: &mut Tern) {
	tracing::debug!("canvas block opening");
	if app.session.new_canvas(Where::Beside).is_some() {
		app.render();
	}
}

/// Open canvas file…: asks which `.stx` file.
pub fn open_dialog(app: &mut Tern) {
	let dialog = OpenDialog {
		title: Some(tr!("blocks.canvas.open_canvas_file").into_owned()),
		button: Some(tr!("blocks.canvas.open").into_owned()),
		filters: vec![
			FileFilter {
				name:       tr!("blocks.canvas.canvas_files_stx").into_owned(),
				extensions: vec![String::from(export::EXTENSION), String::from("stencil")],
			},
			FileFilter {
				name:       tr!("blocks.canvas.all_files").into_owned(),
				extensions: vec![String::from("*")],
			},
		],
		..OpenDialog::default()
	};
	app.system
		.open_dialog_then(dialog, |app: &mut Tern, result| answer(app, Ask::Open, &result));
}

/// Opens canvas file `bytes` (named `name`) in a new canvas block beside
/// the focused one; a file that is no canvas says why.
pub fn import(app: &mut Tern, name: &str, bytes: &[u8]) {
	let mut ids = Ids::new(app.canvases.salt ^ app.ui.now.to_bits());
	let snapshot = match export::open(bytes, &mut ids) {
		Ok(snapshot) => snapshot,
		Err(error) => {
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("blocks.canvas.couldn_t_open_name", name = stencil_i18n::Arg::display(&name)),
				&error.to_string(),
			);
			return;
		},
	};
	if let Some(id) = app.session.new_canvas(Where::Beside) {
		app.canvases.imports.push((id, snapshot));
		app.render();
	}
}

/// The native dialog asked for `ask` answered `result`.
fn answer(app: &mut Tern, ask: Ask, result: &DialogResult) {
	match (ask, result) {
		(Ask::Open, DialogResult::Open { files, blobs }) => {
			#[cfg(native)]
			for path in files {
				let name = path
					.file_name()
					.map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
				match std::fs::read(path) {
					Ok(bytes) => import(app, &name, &bytes),
					Err(error) => stencil_kit::toast_level(
						&mut app.ui,
						ToastLevel::Error,
						&tr!(
							"blocks.canvas.couldn_t_open_name",
							name = stencil_i18n::Arg::display(&name)
						),
						&error.to_string(),
					),
				}
			}
			#[cfg(wasm)]
			let _ = files;
			for blob in blobs {
				import(app, &blob.name, &blob.bytes);
			}
		},
		(Ask::Image(block, at), DialogResult::Open { files, blobs }) => {
			#[cfg(native)]
			let read = files.iter().filter_map(|p| std::fs::read(p).ok());
			#[cfg(wasm)]
			let read = {
				let _ = files;
				std::iter::empty()
			};
			let bytes = read.chain(blobs.iter().map(|b| b.bytes.to_vec())).collect();
			CanvasView::paste_images(app, block, bytes, Some(at));
		},
		#[cfg(native)]
		(Ask::Export(block, what), DialogResult::Save(Some(path))) => {
			write_export(app, block, what, path);
		},
		_ => {},
	}
}

/// Asks where to export block `id` as `what`.
#[cfg(native)]
fn export_dialog(app: &mut Tern, id: u64, what: Export) {
	let (title, button, ext, kind) = match what {
		Export::Png => (
			tr!("blocks.canvas.export_as_png_2").into_owned(),
			tr!("blocks.canvas.export").into_owned(),
			"png",
			tr!("blocks.canvas.png_image").into_owned(),
		),
		Export::Svg => (
			tr!("blocks.canvas.export_as_svg_2").into_owned(),
			tr!("blocks.canvas.export").into_owned(),
			"svg",
			tr!("blocks.canvas.svg_image").into_owned(),
		),
		Export::Canvas => (
			tr!("blocks.canvas.save_as_canvas_file_2").into_owned(),
			tr!("blocks.canvas.save").into_owned(),
			export::EXTENSION,
			tr!("blocks.canvas.canvas_file").into_owned(),
		),
	};
	let dialog = stencil_system::SaveDialog {
		title:       Some(title),
		message:     None,
		button:      Some(button),
		directory:   Some(crate::session::home_dir()),
		name:        Some(format!("{}.{ext}", model::TITLE)),
		filters:     vec![FileFilter {
			name:       tr!(
				"blocks.canvas.kind_ext",
				kind = stencil_i18n::Arg::display(&kind),
				ext = stencil_i18n::Arg::display(&ext)
			),
			extensions: vec![String::from(ext)],
		}],
		show_hidden: false,
	};
	app.system
		.save_dialog_then(dialog, move |app: &mut Tern, result| {
			answer(app, Ask::Export(id, what), &result);
		});
}

/// The web client saves no files: nothing to ask.
#[cfg(wasm)]
const fn export_dialog(_: &mut Tern, _: u64, _: Export) {}

/// What an export writes: bytes, or a picture to draw first (PNG).
#[cfg(native)]
enum Exported {
	/// The file's bytes.
	Bytes(Vec<u8>),
	/// The picture whose pixels the PNG holds.
	Picture(Picture),
}

/// Canvas `id` as `what`: the selection (else the whole canvas) for the
/// pictures, the whole canvas for the canvas file.
#[cfg(native)]
fn exported(app: &mut Tern, id: u64, what: Export) -> Result<Exported, String> {
	let dark = app.theme == Theme::Dark;
	let Tern { stage, annotator, ui, .. } = app;
	let editor = view_of(stage, annotator, id)
		.ok_or_else(|| tr!("blocks.canvas.the_canvas_closed").into_owned())?
		.editor();
	let selection = editor.selection().to_vec();
	let ids = (!selection.is_empty()).then_some(selection.as_slice());
	let options = export::Options::default();
	match what {
		Export::Png => {
			export::picture(editor.doc(), ids, dark, &options, &mut ui.fonts, export::SCALE)
				.map(Exported::Picture)
		},
		Export::Svg => export::svg(editor.doc(), ids, dark, &options, &mut ui.fonts)
			.map(|svg| Exported::Bytes(svg.into_bytes())),
		Export::Canvas => Ok(Exported::Bytes(export::file(editor.doc()))),
	}
	.map_err(|error| error.to_string())
}

/// Writes block `id` as `what` to `path` (a PNG once it is drawn); a
/// failure says why.
#[cfg(native)]
fn write_export(app: &mut Tern, id: u64, what: Export, path: &std::path::Path) {
	match exported(app, id, what) {
		Ok(Exported::Bytes(bytes)) => {
			let written = save_export(path, &bytes);
			export_written(app, path, written);
		},
		Ok(Exported::Picture(picture)) => {
			let size = picture.size;
			let path = path.to_owned();
			app.ui.picture(picture, move |app: &mut Tern, pixels| {
				let written = export::png(size, pixels)
					.map_err(|error| error.to_string())
					.and_then(|bytes| save_export(&path, &bytes));
				export_written(app, &path, written);
			});
		},
		Err(error) => export_written(app, path, Err(error)),
	}
}

/// Saves `bytes` to `path`.
#[cfg(native)]
fn save_export(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
	crate::files::disk::save(path, [std::borrow::Cow::Borrowed(bytes)])
		.map(|_| ())
		.map_err(|error| error.to_string())
}

/// Says why writing an export to `path` failed, when it did.
#[cfg(native)]
fn export_written(app: &mut Tern, path: &std::path::Path, written: Result<(), String>) {
	if let Err(error) = written {
		let name = path
			.file_name()
			.map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("blocks.canvas.couldn_t_write_name", name = stencil_i18n::Arg::display(&name)),
			&error,
		);
	}
}

/// Copy as PNG: canvas `id`'s selection (else the whole canvas) as a
/// picture on the pasteboard.
fn copy_png(app: &mut Tern, id: u64) {
	let selection = selection(app, id);
	let ids = (!selection.is_empty()).then_some(selection.as_slice());
	let Some(picture) = picture(app, id, ids) else {
		nothing_to_copy(app);
		return;
	};
	let scale = f64::from(export::SCALE);
	pictures::copy(app, picture, scale, ClipboardData::default(), |app: &mut Tern, data| {
		if let Some(data) = data {
			app.system.set_clipboard(data);
		} else {
			nothing_to_copy(app);
		}
	});
}

/// The pane menu's canvas rows for block `id`: export and copy as a
/// picture.
pub fn pane_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	let Some(view) = app.stage.canvas(id) else {
		return Vec::new();
	};
	let empty = view.phase != Phase::Ready || view.view.editor().doc().paint_order().is_empty();
	let mut items = Vec::new();
	#[cfg(native)]
	{
		let export = |label: &str, icon: Icon, what: Export, disabled: bool| {
			MenuItem::new(label)
				.lead(icon)
				.disabled(disabled)
				.on_click(move |app: &mut Tern| export_dialog(app, id, what))
		};
		items.push(export(&tr!("blocks.canvas.export_as_png"), Icon::Image, Export::Png, empty));
		items.push(export(&tr!("blocks.canvas.export_as_svg"), Icon::Download, Export::Svg, empty));
		items.push(export(
			&tr!("blocks.canvas.save_as_canvas_file"),
			Icon::Save,
			Export::Canvas,
			view.phase != Phase::Ready,
		));
	}
	items.push(
		MenuItem::new(tr!("blocks.canvas.copy_as_png"))
			.lead(Icon::Copy)
			.disabled(empty)
			.on_click(move |app: &mut Tern| copy_png(app, id)),
	);
	items.push(
		MenuItem::new(tr!("blocks.canvas.copy_as_svg"))
			.lead(Icon::Copy)
			.disabled(empty)
			.on_click(move |app: &mut Tern| copy_svg(app, id)),
	);
	items.push(MenuItem::separator());
	items
}

/// Copy as SVG: canvas `id`'s selection (else the whole canvas) as SVG
/// markup on the pasteboard, as text (what design tools and code editors
/// paste) and as an SVG image.
fn copy_svg(app: &mut Tern, id: u64) {
	let dark = app.theme == Theme::Dark;
	let svg = {
		let Tern { stage, annotator, ui, .. } = app;
		let Some(view) = view_of(stage, annotator, id) else {
			return;
		};
		let editor = view.editor();
		let selection = editor.selection().to_vec();
		let ids = (!selection.is_empty()).then_some(selection.as_slice());
		export::svg(editor.doc(), ids, dark, &export::Options::default(), &mut ui.fonts)
	};
	let Ok(svg) = svg else {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&tr!("blocks.canvas.nothing_to_copy"),
			&tr!("blocks.canvas.the_canvas_is_empty"),
		);
		return;
	};
	app.system.set_clipboard(ClipboardData {
		custom: vec![(String::from("public.svg-image"), svg.clone().into_bytes())],
		text: Some(svg),
		..ClipboardData::default()
	});
}

/// Closes canvas block `id` as a note closes; false when `id` is no canvas
/// block.
///
/// An empty canvas goes at once, one with shapes hides with an Undo toast
/// and goes for good when the Undo runs out (another block on it keeps it).
pub fn close_block(app: &mut Tern, id: u64) -> bool {
	let Some(block) = app.session.pane(id).and_then(Pane::canvas).cloned() else {
		return false;
	};
	let host = hosts::host_of(id);
	let shared = app.session.canvas_blocks(host, &block.canvas).len() > 1;
	let empty = app
		.stage
		.canvas(id)
		.is_some_and(|v| v.phase == Phase::Ready && v.view.editor().doc().paint_order().is_empty());
	app.session.close_pane(id);
	app.render();
	if shared {
		return true;
	}
	if empty {
		app.canvases.client.delete(host, &block.canvas);
		return true;
	}
	let canvas = block.canvas.clone();
	app.canvases.closing.retain(|c| c.block.canvas != canvas);
	app.canvases.closing.push(Closed { host, block });
	let keys = super::keymap::label(&super::keymap::shown_caps(&super::keymap::Action::Run(
		super::commands::Command::ReopenNote,
	)));
	let undo = canvas.clone();
	stencil_kit::toast_action(
		&mut app.ui,
		ToastLevel::Info,
		&tr!("blocks.canvas.canvas_closed"),
		"",
		&tr!("blocks.canvas.undo"),
		&keys,
		move |app: &mut Tern| reopen(app, &undo),
	);
	app.ui.after(UNDO_MS, move |app: &mut Tern| {
		let Some(at) = app
			.canvases
			.closing
			.iter()
			.position(|c| c.block.canvas == canvas)
		else {
			return;
		};
		let Closed { host, block } = app.canvases.closing.remove(at);
		if app.session.canvas_blocks(host, &block.canvas).is_empty() {
			app.canvases.client.delete(host, &block.canvas);
		}
	});
	true
}

/// Whether a closed canvas can still come back (its Undo toast is up).
pub const fn undo_pending(app: &Tern) -> bool {
	!app.canvases.closing.is_empty()
}

/// ⌘Z while a closed canvas's Undo is up: the canvas closed last comes
/// back and the toasts go; whether one did.
pub fn reopen_last(app: &mut Tern) -> bool {
	let Some(canvas) = app.canvases.closing.last().map(|c| c.block.canvas.clone()) else {
		return false;
	};
	let body = app.ui.body();
	let toasts: Vec<NodeId> = app
		.ui
		.children(body)
		.iter()
		.copied()
		.filter(|&n| app.ui.has_class(n, "toast"))
		.collect();
	for toast in toasts {
		app.ui.remove(toast);
	}
	reopen(app, &canvas);
	true
}

/// Undo of closed canvas `canvas`: it comes back beside the focused block,
/// looking where it looked.
fn reopen(app: &mut Tern, canvas: &str) {
	let Some(at) = app
		.canvases
		.closing
		.iter()
		.position(|c| c.block.canvas == canvas)
	else {
		return;
	};
	let Closed { host, block } = app.canvases.closing.remove(at);
	if app
		.session
		.open_canvas(host, block, Where::Beside)
		.is_some()
	{
		app.render();
	}
}

/// The window closes or the app quits: canvases closed within their Undo
/// go for good, and this process's hub writes what is not on disk yet.
pub fn quit(app: &mut Tern) {
	for Closed { host, block } in std::mem::take(&mut app.canvases.closing) {
		if app.session.canvas_blocks(host, &block.canvas).is_empty() {
			app.canvases.client.delete(host, &block.canvas);
		}
	}
	#[cfg(native)]
	app.canvases.client.flush();
}

/// What one canvas block shows, for reads: the canvas, its state, how
/// many shapes, the tool, the look and the selection's size.
pub fn read(app: &Tern, id: u64) -> Value {
	let Some(view) = app.stage.canvas(id) else {
		return json!({ "phase": "loading" });
	};
	let editor = view.view.editor();
	let state = editor.state();
	let mut value = json!({
		"canvas": view.canvas,
		"phase": view.phase.code(),
		"shapes": state["shapes"],
		"selected": editor.selection().len(),
		"tool": state["tool"],
		"look": state["look"],
		"paper": state["paper"],
	});
	if let Phase::Failed(reason) = &view.phase {
		value["error"] = json!(reason);
	}
	value
}

/// Every canvas block's view for `state.canvas_blocks[]`: the canvas, its
/// state and sync, and the editor's state (tool, selection, camera, shape
/// count, editing, history flags, look).
pub fn state(app: &Tern) -> Value {
	let blocks: Vec<Value> = app
		.stage
		.canvas_views_ref()
		.map(|v| {
			let editor = v.view.editor();
			let mut value = editor.state();
			value["id"] = json!(v.id);
			value["canvas"] = json!(v.canvas);
			value["phase"] = json!(v.phase.code());
			if let Phase::Failed(reason) = &v.phase {
				value["error"] = json!(reason);
			}
			value["synced"] = json!(v.doc.is_some_and(|d| app.canvases.client.synced(d)));
			value["focused"] = json!(v.holds_focus(&app.ui));
			value["saved_camera"] = json!(
				app.session
					.pane(v.id)
					.and_then(Pane::canvas)
					.and_then(|b| b.camera)
					.map(|c| json!({ "x": c.x, "y": c.y, "zoom": c.zoom }))
			);
			value
		})
		.collect();
	Value::Array(blocks)
}
