//! Screen blocks' views: a pane's host's display, live and controllable.
//!
//! The pointer, the wheel, the keyboard, typed text and the clipboard go
//! back while control is on: screen sharing over Tern's own links,
//! `stencil_screen`'s protocol, the host's session daemon sharing.
//!
//! While the block shows (in the current tab, or as a picture in picture
//! that isn't stashed) its view holds a session with the daemon of the
//! pane's host ([`crate::daemon::client::ScreenSession`]; headless runs,
//! which attach no daemon, host it in this process on the synthetic test
//! pattern) and drops it when the block hides. A link lost and found again
//! carries the session over ([`ScreenSession::reattach`]). Frames decode
//! into the session's mirror off the UI thread; each poll takes the
//! regions that changed into the canvas's image and acknowledges them, so
//! the host sends the next.
//!
//! The toolbar picks the display (from what the host lists), fits the
//! frame to the block or shows it at actual size (one frame px per device
//! px, scrolling), switches between control and view only, and says what
//! is shown (`host · display · frame size`). The canvas letterboxes the
//! frame and draws the host's pointer: under the local pointer while that
//! drives it (the local one hidden), else where the host reports it. Cards
//! over it say it is connecting, the host is unreachable, or sharing
//! failed, with what fixes it (try again; on this Mac, the System Settings
//! pane that grants the permission); a banner says why input goes nowhere
//! while the host refuses it.
//!
//! Input with control on ([`input`]): presses, moves and releases of every
//! button (captured while dragging), the wheel (pixels from trackpads,
//! lines from notched wheels), keys by their physical position (macOS key
//! codes to USB HID) with the modifiers held, and text an input method or a
//! keyless input commits. Tern's own chords stay Tern's; every other key
//! (⌃ and ⌥ chords, unbound ⌘ ones) goes to the host. ⌘C and ⌘V copy and
//! paste there with the host's chord (⌘ on a Mac, else Ctrl), this
//! clipboard's text going first; text the host copies comes back to this
//! clipboard. Focus leaving the block, or the window, releases everything
//! held there.
//!
//! The release chord (`release_screen`: ⌃⌥⎋, PCs Ctrl+Alt+Esc, after
//! virtual machines' ⌃⌥ and Ctrl+Alt) switches the block to view only,
//! letting go of everything held on the host: the way out when the host is
//! this machine, whose pointer and keys come back to the block. Pressed
//! again right away (its key lifted in between), it turns control back on
//! and goes to the host instead, as tmux's prefix pressed twice does.

mod input;
mod paint;
#[cfg(native)]
pub mod world;

use std::{cell::RefCell, fmt::Write as _, rc::Rc};

use stencil_i18n::tr;
use stencil_kit::{MenuItem, Segmented, SegmentedHandle, SubmitPolicy, TextArea};
use stencil_math::Vec2;
use stencil_screen::{
	Display, Failure, FailureKind, Mirror, Os, Region,
	proto::{Cursor, Event, Open, Request, SessionEnv},
};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event as UiEvent, EventKind, ImageKey, NodeId, Ui,
	css::{Length, Property as P},
	gfx, ui,
};
use web_time::Instant;

use self::paint::{Scene, Shape};
use super::{
	Tern,
	commands::Command,
	keymap::{self, Action},
	menus,
};
use crate::{
	daemon::client::{Client, ScreenSession},
	session::{
		Pane, ScreenBlock,
		hosts::{self, HostId, HostState},
	},
};

/// The class of a screen block's hidden text input, which takes its keys
/// and input methods' text (`keys` counts it as no text field).
pub const INPUT_CLASS: &str = "sc-input";
/// How long a resize waits after the last fit asked before asking the host
/// to fit its frames again (ms).
const FIT_MS: f64 = 100.0;
/// System Settings' Screen Recording pane (macOS).
const SCREEN_RECORDING: &str =
	"x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
/// System Settings' Accessibility pane (macOS), which lets an app control the
/// computer.
const ACCESSIBILITY: &str =
	"x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

/// A session hosted in this process: the engine and the mirror its frames
/// decode into.
#[cfg(desktop)]
struct Local {
	/// The host's side.
	server: stencil_screen::Server,
	/// The viewer's copy.
	mirror: Mirror,
}

/// Where a block's frames come from.
enum Link {
	/// The pane's host's daemon.
	Daemon(ScreenSession),
	/// This process (headless runs, which attach no daemon).
	#[cfg(desktop)]
	Local(Box<Local>),
}

impl Link {
	/// Sends `request` to the host.
	fn send(&self, request: Request) {
		match self {
			Self::Daemon(session) => session.send(request),
			#[cfg(desktop)]
			Self::Local(local) => local.server.send(request),
		}
	}

	/// The next event but frames (those decode into the mirror).
	fn try_recv(&self) -> Option<Event> {
		match self {
			Self::Daemon(session) => session.try_recv(),
			#[cfg(desktop)]
			Self::Local(local) => loop {
				let event = local.server.try_recv()?;
				if let Some(event) = local.mirror.apply(event) {
					return Some(event);
				}
			},
		}
	}

	/// The frames received so far.
	fn mirror(&self) -> &Mirror {
		match self {
			Self::Daemon(session) => session.mirror(),
			#[cfg(desktop)]
			Self::Local(local) => &local.mirror,
		}
	}
}

/// Where a block's session stands.
#[derive(Clone, Debug, PartialEq)]
enum Phase {
	/// Waiting for the block to show, its host's daemon or the first frame.
	Connecting,
	/// Frames arrive.
	Live,
	/// Sharing stopped ([`Event::Failed`]); trying again opens it anew.
	Failed(Failure),
}

/// The card over the canvas.
#[derive(Clone, Debug, PartialEq)]
enum Note {
	/// None: frames show.
	None,
	/// Waiting for the first frame.
	Connecting {
		/// Who shares.
		host: String,
	},
	/// The host's daemon is out of reach.
	Lost {
		/// Who.
		host:   String,
		/// What its link is doing.
		detail: String,
	},
	/// Sharing failed.
	Failed {
		/// Why.
		failure: Failure,
		/// Who.
		host:    String,
		/// Its operating system, once it said.
		os:      Option<Os>,
		/// It is this machine (its settings open from here).
		here:    bool,
	},
}

/// What a block's chrome shows; rebuilt only when it changes.
#[derive(Clone, Debug, PartialEq)]
struct Face {
	/// The picker's label.
	display: String,
	/// Fit or actual size.
	actual:  bool,
	/// Control or view only.
	control: bool,
	/// `host · display · frame size`.
	status:  String,
	/// The card over the canvas.
	note:    Note,
	/// Why input goes nowhere (the host refuses it), and whether this
	/// machine's settings can fix it.
	banner:  Option<(String, bool)>,
	/// The frame's size at actual size (the canvas's size in the scroller).
	frame:   Option<[u32; 2]>,
	/// The release chord's keys (empty when unbound).
	release: String,
}

/// One screen block's mounted view and its session.
pub struct ScreenView {
	/// The block.
	id:       u64,
	/// `.tn-screen`.
	root:     NodeId,
	/// The display picker.
	pick:     NodeId,
	/// Its label.
	picked:   NodeId,
	/// Fit or actual size.
	mode:     SegmentedHandle,
	/// Control or view only.
	control:  NodeId,
	/// Its glyph.
	glyph:    NodeId,
	/// Its label.
	said:     NodeId,
	/// `host · display · frame size`.
	status:   NodeId,
	/// The canvas's box (a scroller at actual size).
	stage:    NodeId,
	/// The painted canvas.
	canvas:   NodeId,
	/// The hidden text input that takes the keys.
	input:    NodeId,
	/// Cards over the canvas.
	note:     NodeId,
	/// The view-only banner.
	banner:   NodeId,
	/// What the painter draws.
	scene:    Rc<RefCell<Scene>>,
	/// The session, while the block shows.
	link:     Option<Link>,
	/// [`Request::Open`] went out on `link`.
	opened:   bool,
	/// The block as the session was last opened or changed for.
	applied:  Option<ScreenBlock>,
	/// Where the session stands.
	phase:    Phase,
	/// The host's operating system, once it said.
	os:       Option<Os>,
	/// What the host can share.
	displays: Vec<Display>,
	/// What it shares.
	display:  Option<Display>,
	/// The frame's size.
	frame:    Option<[u32; 2]>,
	/// The frame's image and its size.
	image:    Option<(ImageKey, [u32; 2])>,
	/// Frames shown since the view mounted.
	frames:   u64,
	/// When the last frame showed (scripts wait for frames to stop).
	shown_at: Option<Instant>,
	/// Why the host refuses input, while it does.
	refused:  Option<Failure>,
	/// The frame size last asked for (`None`: the display's own).
	fit:      Option<[u32; 2]>,
	/// When it was asked (document ms).
	fit_at:   f64,
	/// Input state: buttons and keys held on the host, the last pointer.
	held:     input::Held,
	/// When the release chord last switched it to view only, while it may
	/// still be pressed again to go to the host.
	released: Option<input::Released>,
	/// The chrome as last shown.
	face:     Option<Face>,
}

impl ScreenView {
	/// Whether keyboard focus is inside the block.
	pub fn holds_focus(&self, ui: &Ui<Tern>) -> bool {
		ui.focused()
			.is_some_and(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root))
	}

	/// Gives the canvas's input keyboard focus.
	pub fn focus(&self, ui: &mut Ui<Tern>) {
		ui.focus(self.input);
	}

	/// Frees the images it uploaded (the block closed).
	pub fn release(&self, ui: &mut Ui<Tern>) {
		if let Some((key, _)) = self.image {
			ui.remove_image(key);
		}
		if let Some(shape) = self.scene.borrow().shape {
			ui.remove_image(shape.key);
		}
	}

	/// Whether its pointer and keys go to the host now: control is on and
	/// a session shares.
	fn live(&self, control: bool) -> bool {
		control && self.link.is_some() && self.phase == Phase::Live
	}
}

/// Mounts screen block `id`'s view into its pane body.
pub fn mount(ui: &mut Ui<Tern>, body: NodeId, id: u64, block: &ScreenBlock) -> ScreenView {
	let r = ui!(ui, body =>
		<div class="tn-screen" role="region" aria-label={tr!("widgets.screen.screen")}
			on:pointerdown={move |app: &mut Tern, ev| pressed(app, id, ev)}>
			<div class="sc-bar">
				<button ref=pick class="btn sm quiet sc-pick" aria-haspopup="menu" title={tr!("widgets.screen.display")}
					on:click={move |app: &mut Tern, ev| display_menu(app, id, ev.current)}>
					<i:monitor/><span ref=picked class="lbl"/><i:chev/>
				</button>
				<span ref=modes class="sc-modes"/>
				<button ref=control class="btn sm quiet sc-ctl" role="switch"
					on:click={move |app: &mut Tern, _| toggle_control(app, id)}>
					<span ref=glyph class="sc-ctl-i" aria-hidden="true"/><span ref=said class="lbl"/>
				</button>
				<span class="sc-sp"/>
				<span ref=status class="sc-status"/>
			</div>
			<div ref=stage class="sc-stage">
				<div ref=canvas class="sc-canvas" role="img" aria-label={tr!("widgets.screen.shared_screen")}
					on:pointerdown={move |app: &mut Tern, ev| input::pointer_down(app, id, ev)}
					on:pointermove={move |app: &mut Tern, ev| input::pointer_move(app, id, ev)}
					on:pointerup={move |app: &mut Tern, ev| input::pointer_up(app, id, ev)}
					on:pointerleave={move |app: &mut Tern, _| input::pointer_left(app, id)}
					on:lostpointercapture={move |app: &mut Tern, _| input::lost(app, id)}
					on:wheel={move |app: &mut Tern, ev| input::wheel(app, id, ev)}/>
			</div>
			<div ref=input_host class="sc-input-host"/>
			<div ref=banner class="sc-banner" role="status"/>
			<div ref=note class="sc-note"/>
		</div>
	);
	let input = TextArea::default()
		.label(tr!("widgets.screen.keyboard_input_for_the_shared_screen"))
		.spellcheck(false)
		.submit_policy(SubmitPolicy::Never)
		.mount(ui, r.input_host)
		.input;
	ui.add_class(input, INPUT_CLASS);
	ui.on(input, EventKind::KeyDown, move |app: &mut Tern, ev| input::key_down(app, id, ev));
	ui.on(input, EventKind::KeyUp, move |app: &mut Tern, ev| input::key_up(app, id, ev));
	ui.on(input, EventKind::Input, move |app: &mut Tern, ev| input::text(app, id, ev));
	ui.on(input, EventKind::Blur, move |app: &mut Tern, _| input::blurred(app, id));
	ui.on(r.canvas, EventKind::PointerCancel, move |app: &mut Tern, _| input::lost(app, id));
	let mode = Segmented::default()
		.option("fit", tr!("widgets.screen.fit"))
		.option("actual", tr!("widgets.screen.actual_size"))
		.value(if block.actual { "actual" } else { "fit" })
		.on_change(move |app: &mut Tern, value| {
			app.session.set_screen_actual(id, value == "actual");
			app.render();
		})
		.mount(ui, r.modes);
	ui.add_class(mode.root, "mode-seg");
	ui.set_attr(mode.root, "aria-label", tr!("widgets.screen.size"));
	let scene = Rc::new(RefCell::new(Scene { actual: block.actual, ..Scene::default() }));
	ui.set_painted(r.canvas, paint::Canvas(Rc::clone(&scene)));
	ScreenView {
		id,
		root: r.root,
		pick: r.pick,
		picked: r.picked,
		mode,
		control: r.control,
		glyph: r.glyph,
		said: r.said,
		status: r.status,
		stage: r.stage,
		canvas: r.canvas,
		input,
		note: r.note,
		banner: r.banner,
		scene,
		link: None,
		opened: false,
		applied: None,
		phase: Phase::Connecting,
		os: None,
		displays: Vec::new(),
		display: None,
		frame: None,
		image: None,
		frames: 0,
		shown_at: None,
		refused: None,
		fit: None,
		fit_at: f64::NEG_INFINITY,
		held: input::Held::default(),
		released: None,
		face: None,
	}
}

/// A press anywhere in block `id` (the canvas, its toolbar, a card): its
/// input keeps the keys, so they go on to the host whatever was pressed
/// (the toolbar's buttons still click).
fn pressed(app: &mut Tern, id: u64, ev: &mut UiEvent) {
	if let Some(view) = app.stage.screen(id) {
		app.ui.focus(view.input);
		ev.keep_focus();
	}
}

/// Opens a screen block of the current host's display beside the focused
/// pane; it takes the keys.
pub fn open(app: &mut Tern) {
	tracing::debug!("screen block opening");
	app.session.new_screen();
	app.render();
}

/// Whether the focused pane is a screen block.
pub fn focused(app: &Tern) -> bool {
	app.session.focused().is_some_and(|p| p.screen().is_some())
}

/// Whether the focused pane is a screen block with control on.
pub fn controlled(app: &Tern) -> bool {
	app.session
		.focused()
		.and_then(Pane::screen)
		.is_some_and(|b| b.control)
}

/// The release chord: the focused screen block switches to view only and
/// lets go of everything it holds on its host. The chord pressed again
/// right away goes to the host instead ([`input::key_down`]).
pub fn release_control(app: &mut Tern) {
	let Some(id) = app.session.focus_id().filter(|_| controlled(app)) else {
		return;
	};
	tracing::debug!(id, "screen control released");
	app.session.set_screen_control(id, false);
	let at = app.ui.now;
	if let Some(view) = app.stage.screen_mut(id) {
		input::release(view);
		view.released = Some(input::Released { at, lifted: false });
	}
	app.render();
}

/// Screen block `id`'s display and modes (the defaults once it is gone).
fn block_of(app: &Tern, id: u64) -> ScreenBlock {
	app.session
		.pane(id)
		.and_then(Pane::screen)
		.cloned()
		.unwrap_or_default()
}

/// How far a block's host is: whether a session can open, else the card
/// that says why not.
#[derive(Clone, Debug, PartialEq)]
enum Reach {
	/// A session can open: through the host's daemon, or in this process.
	Ready,
	/// The host's daemon is out of reach.
	Lost(String),
}

/// What the views call host `host`: this machine, or its name.
fn host_name(app: &Tern, host: HostId) -> String {
	match app.session.host(host) {
		Some(h) if !h.is_local() => h.name.clone(),
		_ => String::from(hosts::THIS_MACHINE_LABEL),
	}
}

/// Whether host `host`'s daemon can take a session now.
fn reach(app: &Tern, host: HostId) -> Reach {
	if app.session.screen_client(host).is_some() || hosts_here(app, host) {
		return match app.session.host(host).map(|h| &h.link.state) {
			Some(state @ (HostState::Reconnecting { .. } | HostState::Failed(_))) => {
				Reach::Lost(state.describe())
			},
			_ => Reach::Ready,
		};
	}
	match app.session.host(host).map(|h| &h.link.state) {
		Some(state) if host != hosts::LOCAL => Reach::Lost(state.describe()),
		_ => Reach::Lost(tr!("widgets.screen.reconnecting_to_the_session_daemon").into_owned()),
	}
}

/// Whether host `host`'s screen is shared from this process: headless
/// runs attach no daemon (and share the synthetic pattern).
const fn hosts_here(app: &Tern, host: HostId) -> bool {
	host == hosts::LOCAL && app.session.is_ephemeral() && stencil_screen::SUPPORTED
}

/// Holds a session for every screen block that shows and drops the rest,
/// carries sessions over to a host's new connection, follows the blocks'
/// displays and modes, and brings their chrome up to date.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("screen_sync").entered();
	let visible = app.session.tab().map_or_default(|t| t.visible());
	let ids: Vec<u64> = app.stage.screen_views_ref().map(|v| v.id).collect();
	for id in ids {
		let shown = visible.contains(&id);
		let block = block_of(app, id);
		let host = hosts::host_of(id);
		let reach = reach(app, host);
		connect(app, id, shown, &block, &reach);
		let face = face(app, id, &block, &reach);
		let Tern { ui, stage, .. } = app;
		if let Some(view) = stage.screen_mut(id) {
			show(ui, view, face);
		}
	}
}

/// Moves every screen session on `host` to its new connection `client`
/// ([`crate::view::reconnect`]).
pub(crate) fn reattach(app: &mut Tern, host: hosts::HostId, client: &Client) {
	for view in app.stage.screen_views() {
		if hosts::host_of(view.id) == host
			&& let Some(Link::Daemon(link)) = &mut view.link
		{
			link.reattach(client);
		}
	}
}

/// Starts, keeps, moves or drops block `id`'s session as it shows or hides
/// and its host's link comes and goes; sends what changed in its block.
fn connect(app: &mut Tern, id: u64, shown: bool, block: &ScreenBlock, reach: &Reach) {
	let host = hosts::host_of(id);
	let here = hosts_here(app, host);
	let Tern { ui, session, stage, .. } = app;
	let Some(view) = stage.screen_mut(id) else {
		return;
	};
	if !shown {
		if view.link.take().is_some() {
			tracing::debug!(id, "screen session closed: hidden");
			input::forget(ui, view);
			view.opened = false;
			view.applied = None;
			view.phase = Phase::Connecting;
		}
		return;
	}
	match (&mut view.link, session.screen_client(host)) {
		(Some(Link::Daemon(_)), Some(_)) => {},
		(None, Some(client)) if *reach == Reach::Ready => {
			tracing::debug!(id, host, "screen session opening");
			view.link = Some(Link::Daemon(client.screen_session()));
		},
		#[cfg(desktop)]
		(None, None) if here => {
			let wake = session.waker_for(super::woken::Source::Screen);
			tracing::debug!(id, "screen session opening in this process");
			match stencil_screen::Server::start(wake) {
				Ok(server) => {
					view.link = Some(Link::Local(Box::new(Local { server, mirror: Mirror::new() })));
				},
				Err(error) => {
					view.phase = Phase::Failed(Failure::new(
						FailureKind::Other,
						tr!("widgets.screen.cannot_start", error = stencil_i18n::Arg::display(&error),),
					));
					return;
				},
			}
		},
		_ => {},
	}
	#[cfg(not(desktop))]
	let _ = here;
	let Some(applied) = view
		.applied
		.clone()
		.filter(|_| view.opened && view.link.is_some())
	else {
		return;
	};
	if applied.display != block.display
		&& let Some(link) = &view.link
	{
		// Another display: the session starts over on it, fitted as now.
		link.send(Request::Open(open_request(id, block, view.fit)));
		view.phase = Phase::Connecting;
	}
	if applied.control && !block.control {
		input::release(view);
	}
	if applied.actual != block.actual {
		view.scene.borrow_mut().actual = block.actual;
		ui.mark_paint(view.canvas);
	}
	view.applied = Some(block.clone());
}

/// The [`Open`] block `id` sends, its frames fitting `fit` (device px;
/// `None`: the display's own size). Frames from another machine may come
/// lossy (photographic tiles as JPEG); a Linux host on this machine shares
/// the graphical session this window is in, which a session daemon started
/// before the compositor does not know.
fn open_request(id: u64, block: &ScreenBlock, fit: Option<[u32; 2]>) -> Open {
	let here = hosts::on_this_machine(hosts::host_of(id));
	Open {
		display: block.display.clone(),
		fit:     if block.actual { None } else { fit },
		lossy:   !here,
		session: (here && cfg!(target_os = "linux")).then(SessionEnv::current),
	}
}

/// The canvas's box in device px (`None` before layout).
fn canvas_px(ui: &Ui<Tern>, view: &ScreenView) -> Option<[u32; 2]> {
	let gfx::Size { w, h } = ui.box_size(view.stage);
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "a box's device px, rounded and positive"
	)]
	let px = |v: f32| (v * ui.scale).round().max(0.0) as u32;
	let size = [px(w), px(h)];
	(size[0] > 0 && size[1] > 0).then_some(size)
}

/// Opens each shown block's session once layout sizes its canvas, then asks
/// the host to fit frames again as the canvas resizes (at most every
/// [`FIT_MS`]); whether a fit still waits (frames needed).
pub fn fit(app: &mut Tern) -> bool {
	let now = app.ui.now;
	let blocks: Vec<(u64, ScreenBlock)> = app
		.stage
		.screen_views_ref()
		.filter(|v| v.link.is_some())
		.map(|v| (v.id, block_of(app, v.id)))
		.collect();
	let Tern { ui, stage, .. } = app;
	let mut waiting = false;
	for (id, block) in blocks {
		let Some(view) = stage.screen_mut(id) else {
			continue;
		};
		let canvas = canvas_px(ui, view);
		let Some(link) = &view.link else {
			continue;
		};
		if !view.opened {
			// Fitted frames want the canvas's size first.
			if block.actual || canvas.is_some() {
				let fit = canvas.filter(|_| !block.actual);
				link.send(Request::Open(open_request(id, &block, fit)));
				view.opened = true;
				view.fit = fit;
				view.fit_at = now;
				view.applied = Some(block);
			}
			continue;
		}
		let want = if block.actual {
			None
		} else {
			canvas.or(view.fit)
		};
		if want == view.fit {
			continue;
		}
		if now - view.fit_at < FIT_MS {
			waiting = true;
			continue;
		}
		link.send(Request::Fit(want));
		view.fit = want;
		view.fit_at = now;
	}
	waiting
}

/// Applies what the hosts sent since the last poll: events, then the
/// frames' changed regions into each canvas's image (acknowledged, so the
/// next frames come).
pub fn poll(app: &mut Tern) {
	let ids: Vec<(u64, bool)> = app
		.stage
		.screen_views_ref()
		.filter(|v| v.link.is_some())
		.map(|v| (v.id, block_of(app, v.id).control))
		.collect();
	let mut changed = false;
	for (id, control) in ids {
		let Tern { ui, stage, system, .. } = app;
		if let Some(view) = stage.screen_mut(id) {
			changed |= receive(ui, system, view, control);
		}
	}
	if changed {
		sync(app);
	}
}

/// Takes `view`'s events and frames; whether its chrome may have changed.
fn receive(
	ui: &mut Ui<Tern>,
	system: &mut stencil_system::System,
	view: &mut ScreenView,
	control: bool,
) -> bool {
	let _span = tracing::trace_span!("screen_receive", id = view.id).entered();
	let Some(link) = &view.link else {
		return false;
	};
	let mut changed = false;
	let mut failed = false;
	while let Some(event) = link.try_recv() {
		// The pointer's moves change only the canvas.
		changed |= !matches!(event, Event::CursorAt { .. });
		match event {
			Event::Host { os, displays } => {
				view.os = Some(os);
				view.displays = displays;
			},
			Event::Started { display, width, height } => {
				tracing::debug!(id = view.id, width, height, "screen sharing started");
				let mut scene = view.scene.borrow_mut();
				scene.display = [display.width, display.height];
				drop(scene);
				view.display = Some(display);
				view.frame = Some([width, height]);
				if matches!(view.phase, Phase::Failed(_)) {
					view.phase = Phase::Connecting;
				}
			},
			// Frames decode into the mirror; none come here.
			Event::Frame { .. } => {},
			Event::Cursor(shape) => {
				set_shape(ui, view, shape);
				ui.mark_paint(view.canvas);
			},
			Event::CursorAt { x, y } => {
				view.scene.borrow_mut().at = Some(Vec2::new(x, y));
				ui.mark_paint(view.canvas);
			},
			Event::Clipboard(text) => {
				// Only a session the user drives brings the host's
				// clipboard here.
				if control {
					system.set_clipboard(stencil_window::ClipboardData {
						text: Some(text),
						..stencil_window::ClipboardData::default()
					});
				}
			},
			Event::Input(refusal) => view.refused = refusal,
			Event::Failed(failure) => {
				tracing::debug!(id = view.id, kind = ?failure.kind, "screen sharing failed");
				view.phase = Phase::Failed(failure);
				failed = true;
			},
		}
	}
	if failed {
		// The session released everything it held.
		input::forget(ui, view);
	}
	let ScreenView { link, image, scene, canvas, .. } = view;
	let Some(link) = link.as_ref() else {
		return changed;
	};
	let shown = link
		.mirror()
		.drain(|size, region| upload(ui, image, scene, *canvas, size, region));
	if let Some(seq) = shown {
		link.send(Request::Ack(seq));
		view.frames += 1;
		view.shown_at = Some(Instant::now());
		if view.phase == Phase::Connecting {
			view.phase = Phase::Live;
			changed = true;
		}
	}
	changed
}

/// Writes `region` of a `size` frame into the canvas's image, making a new
/// image when the frame's size changed.
fn upload(
	ui: &mut Ui<Tern>,
	image: &mut Option<(ImageKey, [u32; 2])>,
	scene: &RefCell<Scene>,
	canvas: NodeId,
	size: [u32; 2],
	region: Region<'_>,
) {
	let rect = region.rect;
	let key = match *image {
		Some((key, at)) if at == size => key,
		_ => {
			if let Some((old, _)) = image.take() {
				ui.remove_image(old);
			}
			let whole = rect.x == 0 && rect.y == 0 && [rect.width, rect.height] == size;
			let pixels = if whole {
				tight(region)
			} else {
				// Opaque black until the rest arrives.
				[0, 0, 0, 255].repeat(size[0] as usize * size[1] as usize)
			};
			let key = ui.add_image(gfx::ImageData {
				width:  size[0],
				height: size[1],
				format: gfx::ImageFormat::Rgba8Premul,
				bytes:  pixels,
			});
			*image = Some((key, size));
			let mut s = scene.borrow_mut();
			s.image = Some(key);
			s.frame = size;
			drop(s);
			ui.mark_paint(canvas);
			if whole {
				return;
			}
			key
		},
	};
	let at =
		gfx::ImageRegion { x: rect.x, y: rect.y, width: rect.width, height: rect.height };
	ui.update_image(key, at, region.pixels, region.stride);
}

/// `region`'s rows packed tightly.
fn tight(region: Region<'_>) -> Vec<u8> {
	let row = region.rect.width as usize * 4;
	let rows = region.rect.height as usize;
	if region.stride == row {
		return region.pixels[..row * rows].to_vec();
	}
	let mut out = Vec::with_capacity(row * rows);
	for y in 0..rows {
		let at = y * region.stride;
		out.extend_from_slice(&region.pixels[at..at + row]);
	}
	out
}

/// Uploads the host's pointer shape (`None`: the frames draw it).
fn set_shape(ui: &mut Ui<Tern>, view: &ScreenView, cursor: Option<Cursor>) {
	let mut scene = view.scene.borrow_mut();
	if let Some(old) = scene.shape.take() {
		ui.remove_image(old.key);
	}
	let Some(cursor) = cursor.filter(|c| c.width > 0 && c.height > 0) else {
		return;
	};
	let mut rgba = cursor.rgba;
	// Straight alpha to premultiplied.
	for px in rgba.as_chunks_mut::<4>().0 {
		let a = u16::from(px[3]);
		for c in &mut px[..3] {
			#[expect(clippy::cast_possible_truncation, reason = "a channel times alpha over 255")]
			let premul = ((u16::from(*c) * a + 127) / 255) as u8;
			*c = premul;
		}
	}
	let key = ui.add_image(gfx::ImageData {
		width:  cursor.width,
		height: cursor.height,
		format: gfx::ImageFormat::Rgba8Premul,
		bytes:  rgba,
	});
	scene.shape = Some(Shape { key, size: [cursor.width, cursor.height], hotspot: cursor.hotspot });
}

/// What block `id`'s chrome shows now.
fn face(app: &Tern, id: u64, block: &ScreenBlock, reach: &Reach) -> Option<Face> {
	let view = app.stage.screen(id)?;
	let host = hosts::host_of(id);
	let name = host_name(app, host);
	let display = view
		.display
		.as_ref()
		.or_else(|| {
			view.displays.iter().find(|d| match &block.display {
				Some(wanted) => d.id == *wanted,
				None => d.primary,
			})
		})
		.map_or_else(|| tr!("widgets.screen.display").into_owned(), |d| d.name.clone());
	let mut status = name.clone();
	if let Some(d) = &view.display {
		status.push_str(" · ");
		status.push_str(&d.name);
	}
	if let Some([w, h]) = view.frame.filter(|_| view.phase == Phase::Live) {
		let _ = write!(status, " · {w}×{h}");
	}
	let here = hosts::on_this_machine(host) || hosts_here(app, host);
	let note = match (reach, &view.phase) {
		(Reach::Lost(detail), _) if !hosts_here(app, host) => {
			Note::Lost { host: name, detail: detail.clone() }
		},
		(_, Phase::Failed(failure)) => {
			Note::Failed { failure: failure.clone(), host: name, os: view.os, here }
		},
		// A frame from before stays while the session comes back.
		(_, Phase::Connecting) if view.image.is_none() => Note::Connecting { host: name },
		_ => Note::None,
	};
	let banner = view
		.refused
		.as_ref()
		.filter(|_| block.control && view.phase == Phase::Live)
		.map(|refusal| {
			let fixable =
				here && cfg!(target_os = "macos") && refusal.kind == FailureKind::InputPermission;
			(refusal.message.clone(), fixable)
		});
	Some(Face {
		display,
		actual: block.actual,
		control: block.control,
		status,
		note,
		banner,
		frame: view.frame.filter(|_| block.actual),
		release: keymap::shown_label(&Action::Run(Command::ReleaseScreen)),
	})
}

/// Brings `view`'s chrome to `face`.
fn show(ui: &mut Ui<Tern>, view: &mut ScreenView, face: Option<Face>) {
	let Some(face) = face else {
		return;
	};
	if view.face.as_ref() == Some(&face) {
		return;
	}
	let before = view.face.take();
	let was = |f: fn(&Face) -> bool| before.as_ref().map(f);
	ui.set_text(view.picked, &face.display);
	ui.set_attr(
		view.pick,
		"title",
		tr!("widgets.screen.display_2", value = stencil_i18n::Arg::display(&face.display),),
	);
	ui.set_attr(
		view.pick,
		"aria-label",
		tr!("widgets.screen.display_2", value = stencil_i18n::Arg::display(&face.display),),
	);
	ui.set_text(view.status, &face.status);
	ui.set_attr(view.status, "title", face.status.clone());
	if was(|f| f.actual) != Some(face.actual) {
		view
			.mode
			.set_value(ui, if face.actual { "actual" } else { "fit" });
		ui.toggle_class(view.root, "actual", face.actual);
	}
	if was(|f| f.control) != Some(face.control)
		|| before.as_ref().map(|f| &f.release) != Some(&face.release)
	{
		let (icon, label, title) = if face.control {
			let title = if face.release.is_empty() {
				tr!("widgets.screen.control_the_pointer_and_keys_go_to_the_screen").into_owned()
			} else {
				tr!(
					"widgets.screen.control_the_pointer_and_keys_go_to_the_screen_for_view",
					value = stencil_i18n::Arg::display(&face.release),
				)
			};
			(Icon::Cursor, tr!("widgets.screen.control"), title)
		} else {
			(
				Icon::Eye,
				tr!("widgets.screen.view_only"),
				tr!("widgets.screen.view_only_the_pointer_and_keys_stay_here").into_owned(),
			)
		};
		ui.clear_children(view.glyph);
		Component::<Tern>::mount(icon, ui, view.glyph);
		ui.set_text(view.said, &label);
		ui.set_attr(view.control, "title", title);
		ui.set_attr(view.control, "aria-checked", if face.control { "true" } else { "false" });
		ui.set_attr(view.control, "aria-label", tr!("widgets.screen.control"));
		ui.toggle_class(view.root, "ctl", face.control);
	}
	if let Some([w, h]) = face.frame {
		// One frame px per device px.
		let scale = ui.scale.max(f32::EPSILON);
		#[expect(clippy::cast_precision_loss, reason = "display sizes are far below 2^24")]
		let (w, h) = (w as f32 / scale, h as f32 / scale);
		ui.style(view.canvas).set(P::Width, w).set(P::Height, h);
	} else {
		ui.style(view.canvas)
			.set(P::Width, Length::Percent(100.0))
			.set(P::Height, Length::Percent(100.0));
	}
	if before.as_ref().map(|f| &f.note) != Some(&face.note) {
		show_note(ui, view, &face.note);
	}
	if before.as_ref().map(|f| &f.banner) != Some(&face.banner) {
		show_banner(ui, view, face.banner.as_ref());
	}
	view.face = Some(face);
}

/// The card over `view`'s canvas.
fn show_note(ui: &mut Ui<Tern>, view: &ScreenView, note: &Note) {
	let id = view.id;
	ui.clear_children(view.note);
	ui.toggle_class(view.root, "noted", *note != Note::None);
	let (icon, bad, title, sub) = match note {
		Note::None => return,
		Note::Connecting { host } => (
			Icon::Monitor,
			false,
			tr!("widgets.screen.connecting_to", host = stencil_i18n::Arg::display(&host)),
			tr!("widgets.screen.the_screen_shows_once_its_first_frame_arrives").into_owned(),
		),
		Note::Lost { host, detail } => (
			Icon::Plug,
			false,
			if host == hosts::THIS_MACHINE_LABEL {
				tr!("widgets.screen.lost_the_session_daemon").into_owned()
			} else {
				tr!("widgets.screen.lost_the_connection_to", host = stencil_i18n::Arg::display(&host))
			},
			detail.clone(),
		),
		Note::Failed { failure, host, os, here } => {
			let (title, sub) = failure_text(failure, host, *os, *here);
			let icon = match failure.kind {
				FailureKind::CapturePermission | FailureKind::InputPermission => Icon::Shield,
				FailureKind::Unsupported => Icon::SlashCircle,
				FailureKind::DisplayGone => Icon::Monitor,
				FailureKind::Other => Icon::Warn,
			};
			(icon, true, title, sub)
		},
	};
	let card = stencil_kit::Empty::default()
		.title(title)
		.body(sub)
		.kind(if bad {
			stencil_kit::EmptyKind::Error
		} else {
			stencil_kit::EmptyKind::Loading
		})
		.skin(stencil_kit::EmptySkin {
			root: "sc-card",
			title: "sc-card-t",
			body: "sc-card-s",
			actions: "sc-card-acts",
			..Default::default()
		})
		.mount(ui, view.note);
	let ring = ui.create(stencil_ui::Tag::Span);
	ui.add_class(ring, "sc-ring");
	let first = ui.children(card.root).first().copied();
	ui.insert_before(card.root, ring, first);
	ui.toggle_class(ring, "bad", bad);
	Component::<Tern>::mount(icon, ui, ring);
	if matches!(note, Note::Connecting { .. }) {
		ui.add_class(ring, "wait");
	}
	let Note::Failed { failure, os, here, .. } = note else {
		return;
	};
	// The host's own words, where they say more than the card.
	if !matches!(failure.kind, FailureKind::CapturePermission | FailureKind::InputPermission)
		&& !failure.message.is_empty()
	{
		ui!(ui, card.root => <div class="sc-card-err">{failure.message.clone()}</div>);
	}
	let acts = card.actions;
	let settings = match failure.kind {
		FailureKind::CapturePermission => {
			Some((tr!("widgets.screen.open_screen_recording_settings"), SCREEN_RECORDING))
		},
		FailureKind::InputPermission => {
			Some((tr!("widgets.screen.open_accessibility_settings"), ACCESSIBILITY))
		},
		_ => None,
	}
	.filter(|_| *here && cfg!(target_os = "macos") && os.is_none_or(|os| os == Os::Mac));
	if let Some((label, url)) = settings {
		ui!(ui, acts =>
			<button class="btn sm" on:click={move |app: &mut Tern, _| app.system.open_url(url)}>{label}</button>
		);
	}
	if failure.kind == FailureKind::DisplayGone {
		ui!(ui, acts =>
			<button class="btn sm quiet" on:click={move |app: &mut Tern, _| main_display(app, id)}>{tr!("widgets.screen.show_the_main_display")}</button>
		);
	}
	ui!(ui, acts =>
		<button class="btn sm quiet" on:click={move |app: &mut Tern, _| retry(app, id)}>{tr!("widgets.screen.try_again")}</button>
	);
}

/// A failure's title and explanation for people, as host `host` (this
/// machine when `here`, on `os` once known) can fix it.
fn failure_text(failure: &Failure, host: &str, os: Option<Os>, here: bool) -> (String, String) {
	// "On box, allow …" there; "Allow …" here.
	let fix = |what: &str| {
		if here {
			let mut chars = what.chars();
			chars
				.next()
				.map_or_default(|c| c.to_uppercase().chain(chars).collect())
		} else {
			tr!(
				"widgets.screen.on",
				host = stencil_i18n::Arg::display(&host),
				what = stencil_i18n::Arg::display(&what),
			)
		}
	};
	let mac = os.is_none_or(|os| os == Os::Mac) && (!here || cfg!(target_os = "macos"));
	match failure.kind {
		FailureKind::CapturePermission if mac => (
			tr!("widgets.screen.screen_recording_is_off_for_tern").into_owned(),
			fix(&tr!("widgets.screen.allow_tern_in_system_settings_privacy_security_screen_s")),
		),
		FailureKind::CapturePermission => (
			tr!(
				"widgets.screen.declined_to_share_its_screen",
				host = stencil_i18n::Arg::display(&host)
			),
			fix(&tr!("widgets.screen.accept_the_screen_sharing_request_or_allow_screen_captu")),
		),
		FailureKind::InputPermission if mac => (
			tr!("widgets.screen.tern_can_t_control_this_screen").into_owned(),
			fix(&tr!("widgets.screen.allow_tern_in_system_settings_privacy_security_accessib")),
		),
		FailureKind::InputPermission => (
			tr!("widgets.screen.tern_can_t_control_this_screen").into_owned(),
			fix(&tr!("widgets.screen.allow_remote_control_in_the_screen_sharing_request_then")),
		),
		FailureKind::Unsupported => (
			tr!("widgets.screen.can_t_share_its_screen", host = stencil_i18n::Arg::display(&host)),
			tr!("widgets.screen.it_has_no_graphical_session_tern_can_capture").into_owned(),
		),
		FailureKind::DisplayGone => (
			tr!("widgets.screen.the_display_went_away").into_owned(),
			tr!("widgets.screen.it_was_unplugged_or_the_session_on_it_locked_or_ended").into_owned(),
		),
		FailureKind::Other => {
			(tr!("widgets.screen.screen_sharing_stopped").into_owned(), String::new())
		},
	}
}

/// The view-only banner: why the host refuses input, and the settings that
/// fix it when they are this machine's.
fn show_banner(ui: &mut Ui<Tern>, view: &ScreenView, banner: Option<&(String, bool)>) {
	ui.clear_children(view.banner);
	ui.toggle_class(view.banner, "on", banner.is_some());
	let Some((reason, fixable)) = banner else {
		return;
	};
	let pill = ui!(ui, view.banner =>
		<div class="sc-pill" title={reason.clone()}>
			<i:eye-off/>
			<span class="sc-pill-t">{tr!("widgets.screen.view_only")}</span>
			<span class="sc-pill-s">{reason.clone()}</span>
		</div>
	)
	.root;
	if *fixable {
		ui!(ui, pill =>
			<button class="btn sm quiet" on:click={|app: &mut Tern, _| app.system.open_url(ACCESSIBILITY)}>{tr!("widgets.screen.open_accessibility_settings")}</button>
		);
	}
}

/// Tries block `id`'s session again: the same display and fit.
fn retry(app: &mut Tern, id: u64) {
	let block = block_of(app, id);
	if let Some(view) = app.stage.screen_mut(id) {
		view.phase = Phase::Connecting;
		if let Some(link) = view.link.as_ref().filter(|_| view.opened) {
			link.send(Request::Open(open_request(id, &block, view.fit)));
		}
	}
	app.render();
}

/// Ends block `id`'s session and opens a fresh one (the pane menu's
/// Reconnect).
fn reconnect(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.screen_mut(id)
		&& view.link.take().is_some()
	{
		tracing::debug!(id, "screen session reconnecting");
		input::forget(&mut app.ui, view);
		view.opened = false;
		view.applied = None;
		view.phase = Phase::Connecting;
	}
	app.render();
}

/// Shows the host's main display in block `id`.
fn main_display(app: &mut Tern, id: u64) {
	let block = block_of(app, id);
	app.session.set_screen_display(id, None);
	if block.display.is_none() {
		retry(app, id);
	}
	app.render();
}

/// Switches block `id` between control and view only.
fn toggle_control(app: &mut Tern, id: u64) {
	let on = block_of(app, id).control;
	app.session.set_screen_control(id, !on);
	app.render();
}

/// The display menu under `anchor`: the host's displays, the shared one
/// checked.
fn display_menu(app: &mut Tern, id: u64, anchor: NodeId) {
	let Some(view) = app.stage.screen(id) else {
		return;
	};
	let current = view.display.as_ref().map(|d| d.id.clone());
	let mut items: Vec<MenuItem<Tern>> = view
		.displays
		.iter()
		.map(|d| {
			let label = format!("{}  {}×{}", d.name, d.width, d.height);
			let display = d.id.clone();
			let item = MenuItem::new(label).on_click(move |app: &mut Tern| {
				app.session.set_screen_display(id, Some(display.clone()));
				app.render();
			});
			if current.as_deref() == Some(d.id.as_str()) {
				item.lead(Icon::Check)
			} else {
				item
			}
		})
		.collect();
	if items.is_empty() {
		items.push(MenuItem::new(tr!("widgets.screen.waiting_for_the_host_s_displays")));
	}
	menus::toggle_below(app, anchor, items);
}

/// The pane menu's screen items for block `id`: fit or actual size,
/// control or view only, reconnect; none for other blocks.
pub fn pane_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	let Some(block) = app.session.pane(id).and_then(Pane::screen) else {
		return Vec::new();
	};
	let (size, actual) = if block.actual {
		(tr!("widgets.screen.fit_to_block"), false)
	} else {
		(tr!("widgets.screen.actual_size"), true)
	};
	let (mode, control) = if block.control {
		(tr!("widgets.screen.view_only"), false)
	} else {
		(tr!("widgets.screen.control"), true)
	};
	let mut toggle = MenuItem::new(mode)
		.lead(if control { Icon::Cursor } else { Icon::Eye })
		.on_click(move |app: &mut Tern| {
			app.session.set_screen_control(id, control);
			app.render();
		});
	// The release chord switches to view only from the keyboard.
	if !control {
		let keys = keymap::shown_caps(&Action::Run(Command::ReleaseScreen));
		if !keys.is_empty() {
			toggle = toggle.sub(crate::view::menus::chord(&keys));
		}
	}
	vec![
		MenuItem::new(size)
			.lead(if actual { Icon::Expand } else { Icon::Shrink })
			.on_click(move |app: &mut Tern| {
				app.session.set_screen_actual(id, actual);
				app.render();
			}),
		toggle,
		MenuItem::new(tr!("widgets.screen.reconnect"))
			.lead(Icon::Repeat)
			.on_click(move |app: &mut Tern| reconnect(app, id)),
		MenuItem::separator(),
	]
}

/// Copy with screen block `id` focused: the host's copy chord (what it
/// copies comes back to this clipboard); false for other blocks and while
/// the host isn't driven.
pub fn copy(app: &mut Tern, id: u64) -> bool {
	let control = block_of(app, id).control;
	let Some(view) = app.stage.screen_mut(id).filter(|v| v.live(control)) else {
		return false;
	};
	input::chord(view, stencil_screen::keys::Code(input::HID_C));
	true
}

/// Paste with a screen block focused: `text` (unless empty) onto the
/// host's clipboard, then its paste chord; false when no driven screen
/// block has focus.
pub fn paste(app: &mut Tern, text: &str) -> bool {
	let Some(id) = app.session.focus_id().filter(|_| focused(app)) else {
		return false;
	};
	let control = block_of(app, id).control;
	let Some(view) = app.stage.screen_mut(id).filter(|v| v.live(control)) else {
		return false;
	};
	if let Some(link) = &view.link
		&& !text.is_empty()
	{
		link.send(Request::Clipboard(text.to_owned()));
	}
	input::chord(view, stencil_screen::keys::Code(input::HID_V));
	true
}

/// The window lost focus: every block lets go of what it holds on its
/// host.
pub fn window_blurred(app: &mut Tern) {
	for view in app.stage.screen_views() {
		input::release(view);
	}
}

/// Reads connection and frame facts; the shared picture itself is not text.
pub fn read(app: &Tern, id: u64, caps: &super::read::Caps) -> serde_json::Value {
	use serde_json::json;
	let Some(v) = app.stage.screen(id) else {
		return json!({ "phase": "connecting", "host": host_name(app, hosts::host_of(id)) });
	};
	let block = block_of(app, id);
	json!({
		"host": host_name(app, hosts::host_of(id)),
		"display": v.display.as_ref().map(|d| &d.id),
		"phase": match &v.phase {
			Phase::Connecting => "connecting", Phase::Live => "live", Phase::Failed(_) => "failed",
		},
		"failure": match &v.phase {
			Phase::Failed(f) => Some(json!({
				"kind": format!("{:?}", f.kind),
				"message": super::read::prefix(&f.message, caps.chars),
			})),
			_ => None,
		},
		"control": block.control,
		"frame": v.frame.map(|[w, h]| json!({ "w": w, "h": h })),
	})
}

/// Every screen block's view for `state.screen_blocks`.
pub fn state(app: &Tern) -> serde_json::Value {
	let blocks: Vec<serde_json::Value> = app
		.stage
		.screen_views_ref()
		.map(|v| {
			let block = block_of(app, v.id);
			let failure = match &v.phase {
				Phase::Failed(f) => {
					serde_json::json!({ "kind": format!("{:?}", f.kind), "message": f.message })
				},
				_ => serde_json::Value::Null,
			};
			serde_json::json!({
				"id": v.id,
				"host": host_name(app, hosts::host_of(v.id)),
				"display": v.display.as_ref().map(|d| d.id.clone()),
				"display_name": v.display.as_ref().map(|d| d.name.clone()),
				"displays": v.displays.iter().map(|d| d.id.clone()).collect::<Vec<_>>(),
				"chosen": block.display,
				"actual": block.actual,
				"control": block.control,
				"frame": v.frame,
				"fit": v.fit,
				"frames": v.frames,
				"connected": v.link.is_some() && v.phase == Phase::Live,
				"failure": failure,
				"input_refused": v.refused.as_ref().map(|r| r.message.clone()),
				"cursor": v.scene.borrow().shape.is_some(),
			})
		})
		.collect();
	serde_json::json!(blocks)
}
