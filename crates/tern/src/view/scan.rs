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

use std::sync::Arc;

use parking_lot::Mutex;
use stencil_platform::camera::{self, Camera, CameraConfig, CameraError, Crop, Frame};
use stencil_thread::Wake;
use stencil_ui::{
	ImageKey, NodeId, PaintCx, Painted,
	gfx::{self, Radii, Rect, Sampling},
	ui,
};

use super::{Tern, stage};
use crate::daemon::remote::pair::is_pair_link;

/// How long "That's not a Tern code" stays after the last such frame (ms).
const OTHER_MS: f64 = 2500.0;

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
		camera::request_access(Box::new(move |granted| {
			inbox.lock().access = Some(granted);
			wake.wake();
		}));
	}
	sync(app);
}

/// Starts the camera, its frames read on its thread.
fn run(app: &mut Tern) {
	let inbox = Arc::clone(&app.scan.inbox);
	let wake = app.scan.wake.clone();
	let sink = Box::new(move |frame: Frame| {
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
	});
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
	let Some(nodes) = app.scan.nodes else {
		return;
	};
	let mut inbox = app.scan.inbox.lock();
	let frame = inbox.frame.take();
	let link = inbox.link.take();
	let other = std::mem::take(&mut inbox.other);
	let access = inbox.access.take();
	drop(inbox);
	if let Some(link) = link {
		tracing::info!("the scanner read a pairing code");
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
		upload(app, nodes.feed, side, rgba);
		if app.scan.phase == Phase::Starting {
			app.scan.phase = Phase::Live;
			changed = true;
		}
	}
	if other {
		app.ui
			.set_text(nodes.hint, "That's not a Tern pairing code");
		app.ui.add_class(nodes.hint, "other");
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

/// Closes the sheet and stops the camera.
fn close(app: &mut Tern) {
	if !app.scan.open {
		return;
	}
	app.scan.open = false;
	if let Some(layer) = app.scan.layer.take() {
		layer.close(&mut app.ui);
	}
	app.scan.camera = None;
	app.scan.inbox = Arc::default();
	if let Some(timer) = app.scan.other.take() {
		app.ui.cancel_timer(timer);
	}
	if let Some((key, _)) = app.scan.image.take() {
		app.ui.remove_image(key);
	}
	if let Some(nodes) = app.scan.nodes {
		app.ui.update_painted(nodes.feed, |f: &mut Feed| f.0 = None);
		app.ui.set_attr(nodes.root, "hidden", true);
	}
	app.ui.blur();
	app.render();
	let prev = app.scan.prev.take();
	stage::return_focus(app, prev);
}

/// Brings the nodes in line with the phase.
fn sync(app: &mut Tern) {
	let Some(n) = app.scan.nodes else {
		return;
	};
	let phase = app.scan.phase.clone();
	let status = match &phase {
		Phase::Asking => "Allow Tern to use the camera to scan the code",
		Phase::Starting => "Starting the camera…",
		Phase::Live => "",
		Phase::Denied => {
			"Tern isn't allowed to use the camera. Turn it on for Tern in Settings, then try again."
		},
		Phase::Failed(why) => why.as_str(),
	};
	app.ui.set_text(n.status, status);
	app.ui.set_attr(n.status, "hidden", phase == Phase::Live);
	app.ui.toggle_class(n.feed, "live", phase == Phase::Live);
	app.ui.set_attr(n.tip, "hidden", phase != Phase::Live);
	app.ui
		.toggle_class(n.status, "bad", matches!(phase, Phase::Denied | Phase::Failed(_)));
	if app.scan.other.is_none() {
		app.ui.set_text(n.hint, "Hold the code inside the frame");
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
			<div ref=dialog class="tn-sc" role="dialog" aria-label="Scan a pairing code">
				<div class="tn-sc-view">
					<div ref=feed class="tn-sc-feed" role="img" aria-label="Camera"/>
					<span class="tn-sc-aim" aria-hidden="true"/>
					<div ref=status class="tn-sc-status" role="status"/>
					<div ref=tip class="tn-sc-tip"><span ref=hint class="tn-sc-hint" aria-live="polite"/></div>
				</div>
				<div class="tn-sc-body">
					<div class="tn-sc-t">"Scan a code"</div>
					<div class="tn-sc-s">"On your computer, choose "<b>"Connect from mobile…"</b>" in Tern's command palette."</div>
				</div>
				<div class="tn-sc-foot">
					<button ref=close class="btn" on:click={|app: &mut Tern, _| close(app)}>"Cancel"</button>
					<button ref=retry class="btn accent" hidden on:click={|app: &mut Tern, _| start(app)}>"Try again"</button>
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

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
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
