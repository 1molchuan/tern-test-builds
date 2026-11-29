//! The in-app scanner (`#scandlg`, `styles/scan.css`).
//!
//! The camera's live picture in a square, read for a "Connect from mobile"
//! code ([`crate::daemon::remote::pair`]) that pairs with the host it names
//! ([`super::pair::open_url`]). Opening it mounts it the first time, asks for
//! the camera permission when the app lacks it, then starts the camera
//! ([`stencil_platform::camera`]). Each frame is read on the camera's thread
//! ([`read`]); the latest frame's pixels and the first pairing link found wait
//! in an [`Inbox`] for the next poll, which writes the pixels into the
//! preview's image in place, or closes the sheet and pairs. Codes that are not
//! pairing links say so under the picture. Closing stops the camera.
//!
//! On the phone it is a phone sheet ("Pair a computer",
//! `styles/phone-settings-pair.css`): the picture in a rounded frame under
//! corner brackets that breathe while searching, a status pill, how to show
//! the code, and "Add a host by address" in the foot. A code read does not
//! pair at once: the picture freezes, the brackets turn green and a card
//! names the computer, the account, its host key and the code's time left,
//! over Cancel (scan again) and Pair.

use std::sync::Arc;

use parking_lot::Mutex;
use stencil_encoding::base64::{Engine as _, URL_SAFE_NO_PAD};
use stencil_i18n::tr;
use stencil_platform::camera::{self, Camera, CameraConfig, CameraError, Crop, Frame};
use stencil_tern_icons::Icon;
use stencil_thread::Wake;
use stencil_ui::{
	ImageKey, NodeId, PaintCx, Painted,
	gfx::{self, Radii, Rect, Sampling},
	ui,
};

use super::{
	Tern,
	phone_sheet::{self, Spec},
	stage,
	touch::{self, Haptic},
};
use crate::daemon::remote::pair::{Link, SECRET_LEN, is_pair_link, sample_host};

/// How long "That's not a Tern code" stays after the last such frame (ms).
const OTHER_MS: f64 = 2500.0;
/// The Unix time a headless window's code countdown starts from.
const HEADLESS_NOW: i64 = 1_791_000_000;

/// The scanner's frames: the center square, as luma to read and RGBA to
/// show, at most 720 px (enough for a code across a third of the picture,
/// little enough to convert every frame).
const CAMERA: CameraConfig =
	CameraConfig { crop: Crop::CenterSquare, max_side: 720, luma: true, rgba: true };

/// The sheet's state.
#[derive(Default)]
pub struct Sheet {
	/// Its nodes, once mounted.
	nodes:  Option<Nodes>,
	/// Whether it is open.
	open:   bool,
	/// The registered dismissal layer.
	layer:  Option<stencil_kit::AttachedPopover>,
	/// What it shows.
	phase:  Phase,
	/// The camera, while it runs.
	camera: Option<Camera>,
	/// What the camera's thread hands over; a fresh one each opening, so
	/// nothing from an earlier one lands.
	inbox:  Arc<Mutex<Inbox>>,
	/// The preview's image and its side, once a frame came.
	image:  Option<(ImageKey, u32)>,
	/// The pending "not a Tern code" note's timer.
	other:  Option<stencil_ui::TimerId>,
	/// What had focus before it opened.
	prev:   Option<NodeId>,
	/// Wakes the window for the camera's frames and the permission's
	/// answer ([`Sheet::set_wake`]).
	wake:   Wake,
	/// The phone sheet's nodes, while it is open.
	phone:  Option<Phone>,
	/// The code read on the phone, waiting for Pair or Cancel.
	found:  Option<Found>,
	/// Seconds counted since a code was found (a headless window's clock).
	ticks:  i64,
}

impl Sheet {
	/// Takes the window's wake, which the camera's thread and the
	/// permission prompt call when they hand something over.
	pub fn set_wake(&mut self, wake: Wake) {
		self.wake = wake;
	}
}

/// The sheet's nodes.
#[derive(Clone, Copy)]
struct Nodes {
	/// `#scandlg`, the backdrop.
	root:   NodeId,
	/// The sheet card.
	dialog: NodeId,
	/// The preview.
	feed:   NodeId,
	/// The line over the preview while there is no picture.
	status: NodeId,
	/// The pill over the picture's foot, while it shows.
	tip:    NodeId,
	/// Its text.
	hint:   NodeId,
	/// Try again.
	retry:  NodeId,
	/// Cancel.
	close:  NodeId,
}

/// The phone sheet's nodes.
#[derive(Clone, Copy)]
struct Phone {
	/// Its first page.
	page:    NodeId,
	/// The preview.
	feed:    NodeId,
	/// The corner brackets.
	aim:     NodeId,
	/// What shows over the frame while there is no picture.
	status:  NodeId,
	/// Its text.
	why:     NodeId,
	/// Try again.
	retry:   NodeId,
	/// The pill under the brackets.
	pill:    NodeId,
	/// Its searching icon.
	seek:    NodeId,
	/// Its found check.
	tick:    NodeId,
	/// Its text.
	hint:    NodeId,
	/// How to show the code.
	steps:   NodeId,
	/// Add a host by address, in the foot.
	add:     NodeId,
	/// Cancel and Pair, in the foot while a code waits.
	confirm: NodeId,
	/// Pair.
	pair:    NodeId,
}

/// A code read on the phone, waiting for Pair or Cancel.
struct Found {
	/// The link as read.
	url:     String,
	/// When its code stops working (Unix seconds), when it says.
	expires: Option<i64>,
	/// The confirm card.
	card:    NodeId,
	/// The code row's value, when the link says when it expires.
	left:    Option<NodeId>,
	/// The countdown's next tick.
	timer:   Option<stencil_ui::TimerId>,
	/// The system opened it (no camera ran): Cancel closes the sheet.
	linked:  bool,
}

/// What the sheet shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Phase {
	/// Waiting for the user to answer the system's permission prompt.
	#[default]
	Asking,
	/// The camera is starting.
	Starting,
	/// Its picture shows.
	Live,
	/// The user did not let Tern use the camera.
	Denied,
	/// The camera failed, why.
	Failed(String),
}

/// What the camera's thread and the permission prompt hand to the UI.
#[derive(Default)]
struct Inbox {
	/// The latest frame's side and premultiplied RGBA.
	frame:  Option<(u32, Vec<u8>)>,
	/// The first pairing link read.
	link:   Option<String>,
	/// A code that is not a pairing link was read.
	other:  bool,
	/// The permission prompt's answer.
	access: Option<bool>,
}

/// What a frame holds.
#[derive(Debug, PartialEq, Eq)]
enum Read {
	/// A pairing link.
	Pair(String),
	/// Only codes that are not.
	Other,
}

/// Opens the scanner (mounting it the first time) and starts the camera,
/// asking for the permission first when the app lacks it.
pub fn open(app: &mut Tern) {
	if super::phone::on(app) {
		open_phone(app);
		return;
	}
	let nodes = mounted(app);
	if !app.scan.open {
		app.scan.prev = app.ui.focused();
	}
	app.scan.open = true;
	app.ui.remove_attr(nodes.root, "hidden");
	if app.scan.layer.is_none() {
		app.scan.layer = Some(
			stencil_kit::Popover::new()
				.dismiss(stencil_kit::PopoverDismiss::Light { invoker: None })
				.on_close(close)
				.attach(&mut app.ui, nodes.dialog),
		);
	}
	app.ui.focus(nodes.close);
	start(app);
}

/// Asks for the camera, or starts it once the app may use it.
fn start(app: &mut Tern) {
	let inbox = Arc::new(Mutex::new(Inbox::default()));
	app.scan.inbox = Arc::clone(&inbox);
	if !camera::SUPPORTED {
		app.scan.phase = Phase::Failed(CameraError::Unsupported.to_string());
	} else if camera::access() {
		run(app);
	} else {
		app.scan.phase = Phase::Asking;
		let wake = app.scan.wake.clone();
		camera::request_access(move |granted| {
			inbox.lock().access = Some(granted);
			wake.wake();
		});
	}
	sync(app);
}

/// Starts the camera, its frames read on its thread.
fn run(app: &mut Tern) {
	let inbox = Arc::clone(&app.scan.inbox);
	let wake = app.scan.wake.clone();
	let sink = move |frame: Frame| {
		let read = read(&frame.luma, frame.width as usize);
		let mut held = inbox.lock();
		held.frame = Some((frame.width, frame.rgba));
		match read {
			Some(Read::Pair(link)) => {
				held.link.get_or_insert(link);
			},
			Some(Read::Other) => held.other = true,
			None => {},
		}
		drop(held);
		wake.wake();
	};
	app.scan.phase = match camera::open(CAMERA, sink) {
		Ok(camera) => {
			app.scan.camera = Some(camera);
			Phase::Starting
		},
		Err(CameraError::Denied) => Phase::Denied,
		Err(error) => {
			tracing::warn!(%error, "the scanner's camera did not start");
			Phase::Failed(error.to_string())
		},
	};
}

/// The codes in a square `side`-pixel luma frame: the first pairing link,
/// else whether any other code was read.
fn read(luma: &[u8], side: usize) -> Option<Read> {
	if side == 0 || luma.len() < side * side {
		return None;
	}
	let mut image =
		rqrr::PreparedImage::prepare_from_greyscale(side, side, |x, y| luma[y * side + x]);
	let mut other = false;
	for grid in image.detect_grids() {
		match grid.decode() {
			Ok((_, text)) if is_pair_link(&text) => return Some(Read::Pair(text.trim().to_owned())),
			Ok(_) => other = true,
			Err(_) => {},
		}
	}
	other.then_some(Read::Other)
}

/// Applies what the camera's thread and the permission prompt handed over.
pub fn poll(app: &mut Tern) {
	if !app.scan.open {
		return;
	}
	let (feed, hint) = match (app.scan.phone, app.scan.nodes) {
		(Some(p), _) => (p.feed, p.hint),
		(None, Some(n)) => (n.feed, n.hint),
		(None, None) => return,
	};
	let mut inbox = app.scan.inbox.lock();
	let frame = inbox.frame.take();
	let link = inbox.link.take();
	let other = std::mem::take(&mut inbox.other);
	let access = inbox.access.take();
	drop(inbox);
	if let Some(link) = link {
		tracing::info!("the scanner read a pairing code");
		if app.scan.phone.is_some() {
			found(app, link);
			return;
		}
		close(app);
		super::pair::open_url(app, &link);
		return;
	}
	let answered = access.filter(|_| app.scan.phase == Phase::Asking);
	match answered {
		Some(true) => run(app),
		Some(false) => app.scan.phase = Phase::Denied,
		None => {},
	}
	let mut changed = answered.is_some();
	if let Some((side, rgba)) = frame {
		upload(app, feed, side, rgba);
		if app.scan.phase == Phase::Starting {
			app.scan.phase = Phase::Live;
			changed = true;
		}
	}
	if other {
		let text = if app.scan.phone.is_some() {
			tr!("stage.scan.that_s_not_a_tern_code")
		} else {
			tr!("stage.scan.that_s_not_a_tern_pairing_code")
		};
		app.ui.set_text(hint, &text);
		app.ui.add_class(hint, "other");
		if let Some(timer) = app.scan.other.take() {
			app.ui.cancel_timer(timer);
		}
		app.scan.other = Some(app.ui.after(OTHER_MS, |app: &mut Tern| {
			app.scan.other = None;
			sync(app);
		}));
	}
	if changed {
		sync(app);
	}
}

/// Writes a frame into the preview's image, making the image when the
/// frame's size changed.
fn upload(app: &mut Tern, feed: NodeId, side: u32, rgba: Vec<u8>) {
	if let Some((key, at)) = app.scan.image
		&& at == side
	{
		let region = gfx::ImageRegion { x: 0, y: 0, width: side, height: side };
		app.ui.update_image(key, region, &rgba, side as usize * 4);
		return;
	}
	if let Some((old, _)) = app.scan.image.take() {
		app.ui.remove_image(old);
	}
	let key = app.ui.add_image(gfx::ImageData {
		width:  side,
		height: side,
		format: gfx::ImageFormat::Rgba8Premul,
		bytes:  rgba,
	});
	app.scan.image = Some((key, side));
	app.ui.update_painted(feed, |f: &mut Feed| f.0 = Some(key));
}

/// Stops the camera and lets go of its picture and pending notes.
fn stop(app: &mut Tern) {
	app.scan.open = false;
	app.scan.camera = None;
	app.scan.inbox = Arc::default();
	if let Some(timer) = app.scan.other.take() {
		app.ui.cancel_timer(timer);
	}
	if let Some((key, _)) = app.scan.image.take() {
		app.ui.remove_image(key);
	}
}

/// Closes the sheet and stops the camera.
fn close(app: &mut Tern) {
	if !app.scan.open {
		return;
	}
	if let Some(layer) = app.scan.layer.take() {
		layer.close(&mut app.ui);
	}
	stop(app);
	if let Some(nodes) = app.scan.nodes {
		app.ui.update_painted(nodes.feed, |f: &mut Feed| f.0 = None);
		app.ui.set_attr(nodes.root, "hidden", true);
	}
	app.ui.blur();
	app.render();
	let prev = app.scan.prev.take();
	stage::return_focus(app, prev);
}

/// What the phase says over the frame while there is no picture.
fn status(phase: &Phase) -> std::borrow::Cow<'_, str> {
	match phase {
		Phase::Asking => tr!("stage.scan.ask_for_camera"),
		Phase::Starting => tr!("stage.scan.starting_camera"),
		Phase::Live => "".into(),
		Phase::Denied => {
			tr!("stage.scan.camera_denied")
		},
		Phase::Failed(why) => why.as_str().into(),
	}
}

/// Brings the nodes in line with the phase.
fn sync(app: &mut Tern) {
	if app.scan.phone.is_some() {
		sync_phone(app);
		return;
	}
	let Some(n) = app.scan.nodes else {
		return;
	};
	let phase = app.scan.phase.clone();
	app.ui.set_text(n.status, &status(&phase));
	app.ui.set_attr(n.status, "hidden", phase == Phase::Live);
	app.ui.toggle_class(n.feed, "live", phase == Phase::Live);
	app.ui.set_attr(n.tip, "hidden", phase != Phase::Live);
	app.ui
		.toggle_class(n.status, "bad", matches!(phase, Phase::Denied | Phase::Failed(_)));
	if app.scan.other.is_none() {
		app.ui
			.set_text(n.hint, &tr!("stage.scan.hold_the_code_inside_the_frame"));
		app.ui.remove_class(n.hint, "other");
	}
	let retry = matches!(phase, Phase::Denied | Phase::Failed(_)) && camera::SUPPORTED;
	app.ui.set_attr(n.retry, "hidden", !retry);
}

/// The sheet's nodes, mounting it into `<body>` the first time.
fn mounted(app: &mut Tern) -> Nodes {
	if let Some(nodes) = app.scan.nodes {
		return nodes;
	}
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div id="scandlg" class="tn-sc-back" hidden>
			<div ref=dialog class="tn-sc" role="dialog" aria-label={tr!("stage.scan.scan_a_pairing_code")}>
				<div class="tn-sc-view">
					<div ref=feed class="tn-sc-feed" role="img" aria-label={tr!("stage.scan.camera")}/>
					<span class="tn-sc-aim" aria-hidden="true"/>
					<div ref=status class="tn-sc-status" role="status"/>
					<div ref=tip class="tn-sc-tip"><span ref=hint class="tn-sc-hint" aria-live="polite"/></div>
				</div>
				<div class="tn-sc-body">
					<div class="tn-sc-t">{tr!("stage.scan.scan_a_code")}</div>
					<div class="tn-sc-s">{tr!("stage.scan.on_your_computer_choose")}<b>{tr!("stage.scan.connect_from_mobile")}</b>{tr!("stage.scan.in_tern_s_command_palette")}</div>
				</div>
				<div class="tn-sc-foot">
					<button ref=close class="btn" on:click={|app: &mut Tern, _| close(app)}>{tr!("stage.scan.cancel")}</button>
					<button ref=retry class="btn accent" hidden on:click={|app: &mut Tern, _| start(app)}>{tr!("stage.scan.try_again")}</button>
				</div>
			</div>
		</div>
	);
	stencil_kit::focus::contain(ui, r.dialog);
	let shown = app.scan.image.map(|(key, _)| key);
	app.ui.set_painted(r.feed, Feed(shown));
	let nodes = Nodes {
		root:   r.root,
		dialog: r.dialog,
		feed:   r.feed,
		status: r.status,
		tip:    r.tip,
		hint:   r.hint,
		retry:  r.retry,
		close:  r.close,
	};
	app.scan.nodes = Some(nodes);
	nodes
}

// ------------------------------------------------------------------ phone

/// Opens the phone's "Pair a computer" sheet and starts the camera.
fn open_phone(app: &mut Tern) {
	if mount_phone(app) {
		start(app);
	}
}

/// Opens the phone's "Pair a computer" sheet; `false` when it was open
/// already or did not open (off the phone shell).
fn mount_phone(app: &mut Tern) -> bool {
	if app.scan.phone.is_some() {
		return false;
	}
	let spec = Spec::new(tr!("stage.scan.pair_a_computer"))
		.large_only()
		.class("tn-pp")
		.on_close(closed_phone);
	phone_sheet::open(app, spec, build_phone);
	if app.scan.phone.is_none() {
		return false;
	}
	app.scan.open = true;
	true
}

/// Asks on the phone whether to pair with the host pairing link `url` names.
///
/// The system opened the link (the camera app read it, a page linked to
/// it): the sheet shows its confirm card, no camera running. Pair pairs
/// ([`super::pair::confirmed`]); Cancel closes the sheet. Phone shell only.
pub fn confirm(app: &mut Tern, url: String) {
	mount_phone(app);
	found(app, url);
	if let Some(f) = app.scan.found.as_mut() {
		f.linked = true;
	}
}

/// Fills the sheet: the frame, its status and pill, the steps, the foot.
fn build_phone(app: &mut Tern, parts: phone_sheet::Parts) {
	let ui = &mut app.ui;
	let (page, foot) = (parts.page, parts.foot);
	let v = ui!(ui, page =>
		<div class="tn-pp-view">
			<div ref=feed class="tn-pp-feed" role="img" aria-label={tr!("stage.scan.camera")}/>
			<span ref=aim class="tn-pp-aim" aria-hidden="true"/>
			<div ref=status class="tn-pp-status" role="status">
				<p ref=why class="tn-pp-why"/>
				<button ref=retry class="tn-pp-retry tp-press tp-btn" type="button" hidden
					on:click={|app: &mut Tern, _| start(app)}>{tr!("stage.scan.try_again")}</button>
			</div>
			<div ref=pill class="tn-pp-pill" hidden>
				<span ref=seek class="tn-pp-pi" aria-hidden="true"><i:scan-qr/></span>
				<span ref=tick class="tn-pp-pi ok" aria-hidden="true" hidden><i:check/></span>
				<span ref=hint aria-live="polite"/>
			</div>
		</div>
	);
	let s = ui!(ui, page =>
		<div class="tn-pp-steps">
			<div class="tn-pp-step"><span class="tn-pp-n">"1"</span><span>{tr!("stage.scan.on_your_computer_open_tern_and_choose")}<b>{tr!("stage.scan.connect_from_mobile")}</b>{tr!("stage.scan.settings_hosts_or_the_palette")}</span></div>
			<div class="tn-pp-step"><span class="tn-pp-n">"2"</span><span>{tr!("stage.scan.point_this_phone_at_the_code_it")}</span></div>
		</div>
	);
	let f = ui!(ui, foot =>
		<button class="tn-pp-alt tp-press" type="button" on:click={|app: &mut Tern, _| by_address(app)}>
			<i:server/>{tr!("stage.scan.add_host")}
		</button>
	);
	let c = ui!(ui, foot =>
		<div class="tn-pp-confirm" hidden>
			<button class="tn-pp-alt tp-press" type="button" on:click={|app: &mut Tern, _| cancel(app)}>{tr!("stage.scan.cancel")}</button>
			<button ref=pair class="ps-primary tn-pp-pair" type="button" on:click={|app: &mut Tern, _| pair(app)}>
				<i:link/>{tr!("stage.scan.pair_action")}
			</button>
		</div>
	);
	ui.set_painted(v.feed, Feed(None));
	app.scan.phone = Some(Phone {
		page,
		feed: v.feed,
		aim: v.aim,
		status: v.status,
		why: v.why,
		retry: v.retry,
		pill: v.pill,
		seek: v.seek,
		tick: v.tick,
		hint: v.hint,
		steps: s.root,
		add: f.root,
		confirm: c.root,
		pair: c.pair,
	});
}

/// The sheet closed, however: the camera stops and a waiting code goes.
fn closed_phone(app: &mut Tern) {
	if let Some(timer) = app.scan.found.take().and_then(|f| f.timer) {
		app.ui.cancel_timer(timer);
	}
	app.scan.phone = None;
	stop(app);
}

/// Brings the phone sheet in line with the phase and a waiting code.
fn sync_phone(app: &mut Tern) {
	let Some(p) = app.scan.phone else {
		return;
	};
	let phase = app.scan.phase.clone();
	let found = app.scan.found.as_ref().map(|f| f.card);
	let live = phase == Phase::Live || found.is_some();
	let ui = &mut app.ui;
	ui.set_text(p.why, &status(&phase));
	ui.set_attr(p.status, "hidden", live);
	ui.toggle_class(p.status, "bad", matches!(phase, Phase::Denied | Phase::Failed(_)));
	let retry = matches!(phase, Phase::Denied | Phase::Failed(_)) && camera::SUPPORTED;
	ui.set_attr(p.retry, "hidden", !retry);
	ui.toggle_class(p.feed, "live", live);
	ui.toggle_class(p.aim, "live", phase == Phase::Live && found.is_none());
	ui.toggle_class(p.aim, "found", found.is_some());
	ui.set_attr(p.pill, "hidden", !live);
	ui.set_attr(p.seek, "hidden", found.is_some());
	ui.set_attr(p.tick, "hidden", found.is_none());
	ui.toggle_class(p.pill, "found", found.is_some());
	ui.set_attr(p.steps, "hidden", found.is_some());
	ui.set_attr(p.add, "hidden", found.is_some());
	ui.set_attr(p.confirm, "hidden", found.is_none());
	if found.is_none() && app.scan.other.is_none() {
		ui.set_text(p.hint, &tr!("stage.scan.looking_for_a_tern_code"));
		ui.remove_class(p.hint, "other");
	}
}

/// A pairing code was read on the phone: the picture freezes, the brackets
/// close in green and the confirm card names what Pair would do. A link
/// Tern can't use says why on the toast pairing gives.
fn found(app: &mut Tern, url: String) {
	let Some(p) = app.scan.phone else {
		return;
	};
	let Ok(link) = Link::parse(&url) else {
		touch::haptic(app, Haptic::Error);
		phone_sheet::close(app);
		super::pair::open_url(app, &url);
		return;
	};
	// The last frame stays: nothing updates it until Cancel.
	app.scan.camera = None;
	app.scan.inbox = Arc::default();
	if let Some(timer) = app.scan.other.take() {
		app.ui.cancel_timer(timer);
	}
	if let Some(old) = app.scan.found.take() {
		if let Some(timer) = old.timer {
			app.ui.cancel_timer(timer);
		}
		app.ui.remove(old.card);
	}
	touch::haptic(app, Haptic::Medium);
	let Link { name, user, fingerprint, expires, .. } = link;
	let ui = &mut app.ui;
	ui.set_text(p.hint, &tr!("stage.scan.s_code", name = AsRef::<str>::as_ref(&name)));
	ui.remove_class(p.hint, "other");
	let r = ui!(ui, p.page =>
		<div class="tn-pp-card" role="group" aria-label={tr!(
			"stage.scan.pair_with",
			name = AsRef::<str>::as_ref(&name),
		)}>
			<div class="tn-pp-who">
				<span class="tn-pp-ic" aria-hidden="true"><i:laptop/></span>
				<div class="tn-pp-id">
					<div class="tn-pp-t">{tr!("stage.scan.pair_with", name = &name)}</div>
					<div class="tn-pp-m">{format!("{user}@{name}")}</div>
				</div>
			</div>
			<div ref=rows class="ps-group tn-pp-rows">
				<div class="ps-row"><span class="ps-lbl">{tr!("stage.scan.acts_as")}</span><span class="ps-val">{user}</span></div>
				<div class="ps-row"><span class="ps-lbl">{tr!("stage.scan.host_key")}</span><span class="ps-val">{short_key(&fingerprint)}</span></div>
			</div>
			<p class="tn-pp-note">{tr!("stage.scan.phone_access", name = &name)}</p>
		</div>
	);
	let left = expires.map(|_| {
		ui!(ui, r.rows =>
			<div class="ps-row"><span class="ps-lbl">{tr!("stage.scan.code")}</span><span ref=left class="ps-val tn-pp-left"/></div>
		)
		.left
	});
	ui.remove_attr(p.pair, "disabled");
	app.scan.found = Some(Found { url, expires, card: r.root, left, timer: None, linked: false });
	countdown(app);
	sync_phone(app);
}

/// A fingerprint shortened to its head and tail: `SHA256:q3Yk…Q2wM`.
fn short_key(fingerprint: &str) -> String {
	let (kind, hash) = fingerprint.split_once(':').unwrap_or(("", fingerprint));
	let chars: Vec<char> = hash.chars().collect();
	if chars.len() <= 10 {
		return fingerprint.to_owned();
	}
	let head: String = chars[..4].iter().collect();
	let tail: String = chars[chars.len() - 4..].iter().collect();
	if kind.is_empty() {
		format!("{head}…{tail}")
	} else {
		format!("{kind}:{head}…{tail}")
	}
}

/// The time a code's countdown counts from: the clock, or in a headless
/// window a fixed start and the seconds counted since.
fn now(app: &Tern) -> i64 {
	if app.session.is_ephemeral() {
		HEADLESS_NOW + app.scan.ticks
	} else {
		jiff::Timestamp::now().as_second()
	}
}

/// Shows the waiting code's time left, again each second; once it is out,
/// Pair can't run.
fn countdown(app: &mut Tern) {
	let now = now(app);
	let Some(f) = app.scan.found.as_ref() else {
		return;
	};
	let (Some(expires), Some(left)) = (f.expires, f.left) else {
		return;
	};
	let Some(p) = app.scan.phone else {
		return;
	};
	let rest = expires - now;
	if rest <= 0 {
		app.ui.set_text(left, &tr!("stage.scan.expired"));
		app.ui.add_class(left, "out");
		app.ui.set_attr(p.pair, "disabled", true);
		return;
	}
	app.ui
		.set_text(left, &format!("{}:{:02} left", rest / 60, rest % 60));
	let timer = app.ui.after(1000.0, |app: &mut Tern| {
		app.scan.ticks += 1;
		if let Some(f) = app.scan.found.as_mut() {
			f.timer = None;
		}
		countdown(app);
	});
	if let Some(f) = app.scan.found.as_mut() {
		f.timer = Some(timer);
	}
}

/// Cancel: the waiting code goes and the camera looks again, or for a code
/// the system opened the sheet closes.
fn cancel(app: &mut Tern) {
	let Some(f) = app.scan.found.take() else {
		return;
	};
	if let Some(timer) = f.timer {
		app.ui.cancel_timer(timer);
	}
	app.ui.remove(f.card);
	if f.linked {
		phone_sheet::close(app);
	} else {
		start(app);
	}
}

/// Pair: the sheet closes and the phone pairs with the waiting code's host.
fn pair(app: &mut Tern) {
	let Some(url) = app.scan.found.as_ref().map(|f| f.url.clone()) else {
		return;
	};
	touch::haptic(app, Haptic::Success);
	phone_sheet::close(app);
	super::pair::confirmed(app, &url);
}

/// Add a host by address: the Add host flow instead.
fn by_address(app: &mut Tern) {
	phone_sheet::close(app);
	super::hosts::open_dialog(app, "");
}

/// Shows the phone scanner as having read a code for `address`
/// (`user@name`, the sample host key), without a camera.
///
/// Its code expires `left` seconds from now (`0`: the link does not say);
/// scenarios
/// stage the confirm card with it.
///
/// # Errors
/// Off the phone shell, or when `address` is not `user@name`.
pub fn stage_code(app: &mut Tern, address: &str, left: u64) -> Result<(), String> {
	if !super::phone::on(app) {
		return Err(tr!("stage.scan.phone_scanner_only").into_owned());
	}
	let (user, name) = address
		.split_once('@')
		.ok_or_else(|| format!("{address} is not user@name"))?;
	open_phone(app);
	let (id, fingerprint) = sample_host();
	let link = Link {
		id,
		fingerprint,
		name: name.to_owned(),
		user: user.to_owned(),
		secret: URL_SAFE_NO_PAD.encode([42; SECRET_LEN]),
		expires: (left > 0).then(|| now(app) + left as i64),
		addrs: Vec::new(),
	};
	found(app, link.to_url());
	Ok(())
}

/// The preview's painter: the latest frame covering the content box (the
/// sheet rounds its corners).
struct Feed(Option<ImageKey>);

impl Painted for Feed {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let Some(image) = self.0.and_then(|key| cx.image(key)) else {
			return;
		};
		let side = cx.content.w.max(cx.content.h);
		let rect = Rect::new(
			cx.content.x + (cx.content.w - side) / 2.0,
			cx.content.y + (cx.content.h - side) / 2.0,
			side,
			side,
		);
		cx.scene
			.image(rect, Radii::ZERO, image, 1.0, Sampling::Linear);
	}

	/// The square frame overflows the box on its longer side.
	fn ink(&self, _border_box: Rect) -> Option<Rect> {
		None
	}
}

#[cfg(all(test, hosts))]
mod tests {
	use super::*;

	/// `text` as a QR code in a square luma frame: `scale` pixels a module,
	/// four modules of quiet zone, black on white.
	fn frame(text: &str, scale: usize) -> (Vec<u8>, usize) {
		let code = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).expect("fits");
		let modules = usize::try_from(code.size()).expect("positive");
		let side = (modules + 8) * scale;
		let mut luma = vec![255; side * side];
		for (i, px) in luma.iter_mut().enumerate() {
			let (x, y) = ((i % side) / scale, (i / side) / scale);
			let (Some(x), Some(y)) = (x.checked_sub(4), y.checked_sub(4)) else {
				continue;
			};
			if x < modules && y < modules && code.get_module(x as i32, y as i32) {
				*px = 0;
			}
		}
		(luma, side)
	}

	/// A pairing link in the frame is read back whole; another code is
	/// told apart from none.
	#[test]
	fn the_scanner_reads_pairing_links_and_tells_other_codes_apart() {
		let link = "tern://pair?v=1&id=abc&fp=SHA256:x&name=Studio&user=you&s=c2VjcmV0";
		let (luma, side) = frame(link, 4);
		assert_eq!(read(&luma, side), Some(Read::Pair(link.to_owned())));
		let (luma, side) = frame("https://example.com", 4);
		assert_eq!(read(&luma, side), Some(Read::Other));
		assert_eq!(read(&vec![255; 64 * 64], 64), None);
		assert_eq!(read(&[], 8), None, "a short frame reads nothing");
	}
}
