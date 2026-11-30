//! The Connect from mobile sheet (`#pairdlg`, `styles/pair.css`): this
//! machine's pairing code as a QR code the phone's camera scans.
//!
//! Opening it checks off the UI thread that this user's own remote service
//! runs ([`pair::remote_access_on`]); if not, the sheet explains and offers
//! one button that installs and starts it, as `tern remote install --user`
//! would ([`pair::allow_connections`]). One that runs a build an update
//! replaced since it started restarts as the installed build
//! ([`pair::restart_replaced_service`]). Then it mints an offer and shows
//! its link ([`Link`]) as a QR code: dark modules on a white card with a
//! quiet zone in both themes (phones read no inverted codes), drawn by a
//! painter on whole device pixels. Under it the host's name and a
//! countdown to the code's expiry; New code replaces it (the old one is
//! withdrawn), Close or Esc withdraws it. Every second while it shows, the
//! sheet looks at the offers file: once the phone used the code, the sheet
//! turns into "Connected" with a check and closes a beat later.
//!
//! Headless windows never touch the service or the files: their code is a
//! fixed one (a fixed host key, secret and expiry, the countdown counted in
//! the harness's time), so its screenshot is stable.

use std::{cell::Cell, path::PathBuf, rc::Rc, sync::Arc};

use flume::Receiver;
use stencil_encoding::base64::{Engine as _, URL_SAFE_NO_PAD};
use stencil_harness::{CommandError, Settle};
use stencil_kit::{Dialog, DialogHandle, DialogSize, Kbd};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, Key, NodeId, PaintCx, Painted, TimerId, color::Rgba, gfx, ui};
use stencil_window::grammar::Grammar;

use super::super::{Tern, palette};
use crate::daemon::remote::pair::{self, LIFETIME, Link, SECRET_LEN};

/// How often the countdown and the offers file are looked at (ms).
const TICK_MS: f64 = 1000.0;
/// How long "Connected" shows before the sheet closes (ms).
const DONE_MS: f64 = 1600.0;
/// The Unix time headless windows count their fixed code's expiry from.
const HEADLESS_NOW: i64 = 1_791_000_000;

/// The sheet's state.
#[derive(Default)]
pub struct Sheet {
	/// Its nodes, once mounted.
	nodes:  Nodes,
	/// Whether it is open.
	open:   bool,
	/// What it shows.
	phase:  Phase,
	/// The code shown (or last shown).
	code:   Option<Code>,
	/// The worker preparing a code, while one runs.
	job:    Option<Receiver<Prepared>>,
	/// The next tick.
	timer:  Option<TimerId>,
	/// Ticks since the code showed (a headless window's clock).
	ticks:  i64,
	/// The mounted dialog, while open.
	dialog: Option<DialogHandle>,
}

/// The sheet's nodes.
#[derive(Clone, Copy, Default)]
struct Nodes {
	/// The step explaining that remote access is off.
	off:     NodeId,
	/// Its error line.
	off_err: NodeId,
	/// Its button.
	allow:   NodeId,
	/// The step showing the code.
	code:    NodeId,
	/// The white card.
	card:    NodeId,
	/// The QR code's painted box.
	qr:      NodeId,
	/// The line inside the card while a code is on its way.
	busy:    NodeId,
	/// The host's name.
	host:    NodeId,
	/// The countdown.
	left:    NodeId,
	/// The error line.
	error:   NodeId,
	/// New code.
	renew:   NodeId,
	/// Close.
	close:   NodeId,
}

/// What the sheet shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Phase {
	/// Checking the service and minting a code.
	#[default]
	Preparing,
	/// Remote access is off: the explanation and its button.
	Off,
	/// Turning remote access on.
	Allowing,
	/// The code, waiting to be scanned.
	Showing,
	/// The code's time ran out.
	Expired,
	/// The phone used the code.
	Paired,
	/// Something failed, why.
	Failed(String),
}

impl Phase {
	/// Its name in `state`.
	const fn name(&self) -> &'static str {
		match self {
			Self::Preparing => "preparing",
			Self::Off => "off",
			Self::Allowing => "allowing",
			Self::Showing => "showing",
			Self::Expired => "expired",
			Self::Paired => "paired",
			Self::Failed(_) => "failed",
		}
	}
}

/// A code shown.
#[derive(Clone)]
struct Code {
	/// The link it encodes.
	link:    Link,
	/// Its offer's id.
	offer:   String,
	/// When it expires (Unix seconds).
	expires: i64,
	/// Where its offer is kept (`None`: a headless window's, kept nowhere).
	dir:     Option<PathBuf>,
	/// The QR code.
	qr:      Arc<Qr>,
}

/// A QR code's modules.
struct Qr {
	/// Modules a side.
	size: usize,
	/// Dark modules, row by row.
	dark: Vec<bool>,
}

impl Qr {
	/// `text` as a QR code (medium error correction).
	fn encode(text: &str) -> Result<Self, String> {
		let code =
			qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).map_err(|e| {
				stencil_i18n::tr!(
					"files_carly.pair_sheet.the_code_does_not_fit_a_qr_code_error",
					error = format!("{e:?}")
				)
			})?;
		let side = code.size();
		let size = usize::try_from(side).map_err(|e| e.to_string())?;
		let dark = (0..side)
			.flat_map(|y| (0..side).map(move |x| (x, y)))
			.map(|(x, y)| code.get_module(x, y))
			.collect();
		Ok(Self { size, dark })
	}

	/// Whether the module at column `x`, row `y` is dark.
	fn at(&self, x: usize, y: usize) -> bool {
		self.dark[y * self.size + x]
	}
}

/// What a worker made of a request.
enum Prepared {
	/// Remote access is off.
	Off,
	/// A fresh code.
	Code(Box<Code>),
	/// It failed, why.
	Failed(String),
}

/// What a worker is asked.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
	/// Check the service, then mint a code if it runs.
	Check,
	/// Turn remote access on, then mint a code.
	Allow,
	/// Mint a code (the service runs).
	Renew,
}

/// Builds the dialog and its phase-specific content.
fn mount_dialog(app: &mut Tern) {
	let device = if cfg!(target_os = "macos") {
		stencil_i18n::tr!("files_carly.pair_sheet.this_mac")
	} else {
		stencil_i18n::tr!("files_carly.pair_sheet.this_computer")
	};
	// Windows has no service manager: the service starts at sign-in.
	let starts = if cfg!(windows) {
		stencil_i18n::tr!("files_carly.pair_sheet.it_starts_whenever_you_sign_in")
	} else {
		std::borrow::Cow::Borrowed("")
	};
	let off_text = stencil_i18n::tr!(
		"files_carly.pair_sheet.your_iphone_reaches_device_through_tern_s_remote_servic",
		device = device,
		starts = starts
	);
	let nodes = Rc::new(Cell::new(Nodes::default()));
	let built = Rc::clone(&nodes);
	let scope = app.ui.body();
	let dialog = Dialog::<Tern>::new(stencil_i18n::tr!("files_carly.pair_sheet.connect_from_mobile"))
		.icon(Icon::Smartphone)
		.size(DialogSize::Sm)
		.no_cancel()
		.dismiss_on_backdrop()
		.on_close(dismissed)
		.body(move |ui, body| {
	let r = ui!(ui, body =>
			<div class="tn-pq" on:keydown={key}>
				<div ref=off class="tn-hd-step" hidden>
					<div class="tn-hd-s">{off_text}</div>
					<div ref=off_err class="tn-hd-err" role="alert" hidden/>
					<div class="tn-hd-foot">
						<span class="grow"/>
						<button class="btn sm quiet" on:click={|app: &mut Tern, _| close(app)}>{stencil_i18n::tr!("files_carly.pair_sheet.cancel")}<Kbd key="esc"/></button>
						<button ref=allow class="btn sm" on:click={|app: &mut Tern, _| allow(app)}>{stencil_i18n::tr!("files_carly.pair_sheet.allow_connections_from_your_devices")}<Kbd key="↵"/></button>
					</div>
				</div>
				<div ref=code class="tn-hd-step">
					<div class="tn-hd-s">{stencil_i18n::tr!("files_carly.pair_sheet.scan_with_your_phone_s_camera")}</div>
					<div ref=card class="tn-pq-card busy">
						<div ref=qr class="tn-pq-qr" role="img" aria-label={stencil_i18n::tr!("files_carly.pair_sheet.pairing_code")}/>
						<div ref=busy class="tn-pq-busy">{stencil_i18n::tr!("files_carly.pair_sheet.preparing_a_code")}</div>
						<div class="tn-pq-gone">{stencil_i18n::tr!("files_carly.pair_sheet.expired")}</div>
						<div class="tn-pq-done"><span class="tn-pq-ok" aria-hidden="true"><i:check/></span>{stencil_i18n::tr!("files_carly.pair_sheet.connected")}</div>
					</div>
					<div class="tn-pq-meta">
						<span class="tn-pq-host"><i:laptop/><span ref=host/></span>
						<span class="grow"/>
						<span ref=left class="tn-pq-left"/>
					</div>
					<div class="tn-pq-note">{stencil_i18n::tr!("files_carly.pair_sheet.no_tern_on_your_phone_yet_get_it_at_build_stencil_so_te")}</div>
					<div ref=error class="tn-hd-err" role="alert" hidden/>
					<div class="tn-hd-foot">
						<span class="tn-pq-note">{stencil_i18n::tr!("files_carly.pair_sheet.works_once_for_10_minutes")}</span>
						<span class="grow"/>
						<button ref=close class="btn sm quiet" on:click={|app: &mut Tern, _| close(app)}>{stencil_i18n::tr!("files_carly.pair_sheet.close")}<Kbd key="esc"/></button>
						<button ref=renew class="btn sm" on:click={|app: &mut Tern, _| renew(app)}>{stencil_i18n::tr!("files_carly.pair_sheet.new_code")}</button>
					</div>
				</div>
			</div>
	);
	built.set(Nodes {
		off:     r.off,
		off_err: r.off_err,
		allow:   r.allow,
		code:    r.code,
		card:    r.card,
		qr:      r.qr,
		busy:    r.busy,
		host:    r.host,
		left:    r.left,
		error:   r.error,
		renew:   r.renew,
		close:   r.close,
	});
		})
		.open(&mut app.ui, scope);
	app.ui.set_attr(dialog.layer, "id", "pairdlg");
	app.ui.add_class(dialog.card, "tn-pq-dialog");
	app.desktop.pair.nodes = nodes.get();
	app.desktop.pair.dialog = Some(dialog);
}

/// Whether the sheet shows.
pub const fn is_open(app: &Tern) -> bool {
	app.desktop.pair.open
}

/// Opens the sheet: a code for this machine, or first the offer to turn
/// remote access on.
pub fn open(app: &mut Tern) {
	palette::close(app);
	if !app.desktop.pair.open {
		mount_dialog(app);
	}
	app.desktop.pair.open = true;
	if app.session.is_ephemeral() {
		show(app, headless_code());
	} else {
		app.desktop.pair.phase = Phase::Preparing;
		start(app, Job::Check);
	}
	sync(app);
	let focus = if app.desktop.pair.phase == Phase::Off {
		app.desktop.pair.nodes.allow
	} else {
		app.desktop.pair.nodes.close
	};
	app.ui.focus(focus);
}

/// Closes the sheet, withdrawing a code not used yet.
fn close(app: &mut Tern) {
	if let Some(dialog) = app.desktop.pair.dialog.take() {
		dialog.close(&mut app.ui);
	}
	dismissed(app);
}

/// Cleans up the pairing offer after the dialog has closed.
fn dismissed(app: &mut Tern) {
	app.desktop.pair.dialog = None;
	let sheet = &mut app.desktop.pair;
	if !sheet.open {
		return;
	}
	sheet.open = false;
	sheet.job = None;
	if let Some(timer) = sheet.timer.take() {
		app.ui.cancel_timer(timer);
	}
	if let Some(code) = app.desktop.pair.code.take() {
		withdraw(&code);
	}
	app.render();
}

/// Withdraws `code`'s offer off the UI thread (a headless code has none).
fn withdraw(code: &Code) {
	let Some(dir) = code.dir.clone() else {
		return;
	};
	let offer = code.offer.clone();
	let spawned = stencil_thread::Builder::new("tern-pair-revoke", stencil_thread::Qos::Background)
		.spawn(move || {
			let now = jiff::Timestamp::now().as_second();
			if let Err(error) = pair::revoke(&dir, &offer, now) {
				tracing::warn!(error = %error, "cannot withdraw the pairing code");
			}
		});
	if let Err(error) = spawned {
		tracing::warn!(error = %error, "cannot withdraw the pairing code");
	}
}

/// Allow connections from your devices: sharing on, the service installed
/// and started, then a code.
fn allow(app: &mut Tern) {
	if app.desktop.pair.phase != Phase::Off {
		return;
	}
	if !app.session.settings.share_sessions {
		app.session.settings.share_sessions = true;
		app.session.save_settings();
	}
	app.desktop.pair.phase = Phase::Allowing;
	start(app, Job::Allow);
	sync(app);
}

/// New code: the shown one is withdrawn, a fresh one replaces it.
fn renew(app: &mut Tern) {
	if !matches!(app.desktop.pair.phase, Phase::Showing | Phase::Expired | Phase::Failed(_)) {
		return;
	}
	if let Some(code) = app.desktop.pair.code.take() {
		withdraw(&code);
	}
	if app.session.is_ephemeral() {
		show(app, headless_code());
	} else {
		app.desktop.pair.phase = Phase::Preparing;
		start(app, Job::Renew);
	}
	sync(app);
}

/// Starts a worker on `job`; [`poll`] takes its answer.
fn start(app: &mut Tern, job: Job) {
	let (tx, rx) = flume::bounded(1);
	app.desktop.pair.job = Some(rx);
	let wake = app.source_wake(crate::view::woken::Source::Pair);
	let spawned =
		stencil_thread::Builder::new("tern-pair", stencil_thread::Qos::User).spawn(move || {
			let _span = tracing::debug_span!("pair_prepare").entered();
			let _ = tx.send(prepare(job));
			wake.wake();
		});
	if let Err(error) = spawned {
		app.desktop.pair.job = None;
		app.desktop.pair.phase = Phase::Failed(error.to_string());
	}
}

/// What a worker makes of `job`. Blocks.
fn prepare(job: Job) -> Prepared {
	if job == Job::Allow {
		// The service refuses to start while the setting it reads is off:
		// the window's save lands on its own thread.
		for _ in 0..30 {
			if crate::settings::Settings::load().share_sessions {
				break;
			}
			std::thread::sleep(std::time::Duration::from_millis(100));
		}
		if let Err(error) = pair::allow_connections() {
			return Prepared::Failed(error);
		}
	} else if job == Job::Check && !pair::remote_access_on() {
		return Prepared::Off;
	}
	if job != Job::Renew {
		pair::restart_replaced_service();
	}
	let Some(dir) = pair::service_dir() else {
		return Prepared::Failed(
			stencil_i18n::tr!("files_carly.pair_sheet.there_is_no_config_directory_for_tern_s_state")
				.into_owned(),
		);
	};
	match mint(dir) {
		Ok(code) => Prepared::Code(Box::new(code)),
		Err(error) => Prepared::Failed(error),
	}
}

/// A fresh offer in `dir` and the code showing it. Blocks.
fn mint(dir: PathBuf) -> Result<Code, String> {
	let now = jiff::Timestamp::now().as_second();
	let (id, fingerprint) = pair::host_key(&dir).map_err(|e| {
		stencil_i18n::tr!("files_carly.pair_sheet.the_host_key_e", e = stencil_i18n::Arg::display(&e))
	})?;
	let offer = pair::mint(&dir, now).map_err(|e| {
		stencil_i18n::tr!(
			"files_carly.pair_sheet.the_pairing_code_e",
			e = stencil_i18n::Arg::display(&e)
		)
	})?;
	let unknown = if cfg!(windows) {
		stencil_i18n::tr!("files_carly.pair_sheet.this_user_s_name_is_unknown_username_is_not_set")
	} else {
		stencil_i18n::tr!("files_carly.pair_sheet.this_user_has_no_password_database_entry")
	};
	let user = stencil_sys::user::Account::current()
		.map(|a| a.name)
		.ok_or(unknown)?;
	let link = Link {
		id,
		fingerprint,
		name: crate::daemon::identity::hostname(),
		user,
		secret: offer.secret,
		expires: Some(offer.expires),
		addrs: pair::network_addrs(),
	};
	let qr = Arc::new(Qr::encode(&link.to_url())?);
	Ok(Code { link, offer: offer.id, expires: offer.expires, dir: Some(dir), qr })
}

/// A headless window's code: a fixed host, user, secret and expiry.
fn headless_code() -> Code {
	let (id, fingerprint) = pair::sample_host();
	let link = Link {
		id,
		fingerprint,
		name: String::from("studio"),
		user: String::from("you"),
		secret: URL_SAFE_NO_PAD.encode([42; SECRET_LEN]),
		expires: None,
		addrs: vec![std::net::SocketAddr::from(([100, 101, 102, 103], 8376))],
	};
	let qr = Arc::new(Qr::encode(&link.to_url()).unwrap_or(Qr { size: 0, dark: Vec::new() }));
	Code { link, offer: String::from("00000000"), expires: HEADLESS_NOW + LIFETIME, dir: None, qr }
}

/// Applies a worker's answer.
pub fn poll(app: &mut Tern) {
	let Some(prepared) = app
		.desktop
		.pair
		.job
		.as_ref()
		.and_then(|rx| rx.try_recv().ok())
	else {
		return;
	};
	app.desktop.pair.job = None;
	if !app.desktop.pair.open {
		if let Prepared::Code(code) = prepared {
			withdraw(&code);
		}
		return;
	}
	match prepared {
		Prepared::Off => {
			app.desktop.pair.phase = Phase::Off;
			app.ui.focus(app.desktop.pair.nodes.allow);
		},
		Prepared::Code(code) => show(app, *code),
		Prepared::Failed(why) => {
			tracing::warn!(error = %why, "no pairing code");
			app.desktop.pair.phase = if app.desktop.pair.phase == Phase::Allowing {
				Phase::Off
			} else {
				Phase::Failed(why.clone())
			};
			app.ui.set_text(app.desktop.pair.nodes.off_err, &why);
			app.ui.set_attr(
				app.desktop.pair.nodes.off_err,
				"hidden",
				app.desktop.pair.phase != Phase::Off,
			);
		},
	}
	sync(app);
}

/// Shows `code`, its QR code painted, the countdown ticking.
fn show(app: &mut Tern, code: Code) {
	app.ui
		.set_painted(app.desktop.pair.nodes.qr, QrPaint(Arc::clone(&code.qr)));
	app.ui
		.set_text(app.desktop.pair.nodes.host, &code.link.name);
	app.ui
		.set_attr(app.desktop.pair.nodes.off_err, "hidden", true);
	app.desktop.pair.code = Some(code);
	app.desktop.pair.phase = Phase::Showing;
	app.desktop.pair.ticks = 0;
	schedule(app);
}

/// The pairing code drawn in its box.
struct QrPaint(Arc<Qr>);

impl Painted for QrPaint {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		paint(cx, &self.0);
	}
}

/// Paints `qr`'s dark modules centered in the content box, each module a
/// whole number of device pixels and every edge on one, so the code stays
/// crisp at any scale.
fn paint(cx: &mut PaintCx<'_>, qr: &Qr) {
	if qr.size == 0 {
		return;
	}
	let scale = cx.scale.max(1.0);
	let modules = f32::from(u16::try_from(qr.size).unwrap_or(u16::MAX));
	let side = cx.content.w.min(cx.content.h);
	let module = ((side * scale / modules).floor().max(1.0)) / scale;
	let total = module * modules;
	let snap = |v: f32| (v * scale).round() / scale;
	let x0 = snap(cx.content.x + (cx.content.w - total) / 2.0);
	let y0 = snap(cx.content.y + (cx.content.h - total) / 2.0);
	let ink = gfx::Paint::Solid(Rgba::new(0.035, 0.035, 0.04, 1.0));
	let at = |i: usize| f32::from(u16::try_from(i).unwrap_or(u16::MAX)) * module;
	for y in 0..qr.size {
		let mut x = 0;
		while x < qr.size {
			if !qr.at(x, y) {
				x += 1;
				continue;
			}
			let run = x;
			while x < qr.size && qr.at(x, y) {
				x += 1;
			}
			let rect = gfx::Rect { x: x0 + at(run), y: y0 + at(y), w: at(x - run), h: module };
			cx.scene.fill(rect, gfx::Radii::ZERO, &ink);
		}
	}
}

/// Schedules the next tick.
fn schedule(app: &mut Tern) {
	if let Some(timer) = app.desktop.pair.timer.take() {
		app.ui.cancel_timer(timer);
	}
	app.desktop.pair.timer = Some(app.ui.after(TICK_MS, tick));
}

/// A second passed: the countdown, and whether the phone used the code.
fn tick(app: &mut Tern) {
	app.desktop.pair.timer = None;
	if !app.desktop.pair.open || app.desktop.pair.phase != Phase::Showing {
		return;
	}
	app.desktop.pair.ticks += 1;
	let Some(code) = &app.desktop.pair.code else {
		return;
	};
	let now = now(app);
	if now >= code.expires {
		app.desktop.pair.phase = Phase::Expired;
	} else if let Some(dir) = &code.dir
		&& !pair::pending(dir, &code.offer, now)
	{
		paired(app);
		return;
	} else {
		schedule(app);
	}
	sync(app);
}

/// The phone used the code: "Connected", then the sheet closes.
fn paired(app: &mut Tern) {
	tracing::info!("a device paired with this machine's code");
	app.desktop.pair.code = None;
	app.desktop.pair.phase = Phase::Paired;
	sync(app);
	app.ui.after(DONE_MS, |app: &mut Tern| {
		if app.desktop.pair.phase == Phase::Paired {
			close(app);
		}
	});
}

/// The time the countdown counts from: the clock, or in a headless window
/// the fixed start and the ticks since.
fn now(app: &Tern) -> i64 {
	if app.session.is_ephemeral() {
		HEADLESS_NOW + app.desktop.pair.ticks
	} else {
		jiff::Timestamp::now().as_second()
	}
}

/// What is left of `code`'s time at `now`, as `m:ss`.
fn left(code: &Code, now: i64) -> String {
	let left = (code.expires - now).max(0);
	format!("{}:{:02}", left / 60, left % 60)
}

/// Brings the nodes in line with the phase.
fn sync(app: &mut Tern) {
	let n = app.desktop.pair.nodes;
	let phase = app.desktop.pair.phase.clone();
	let off = matches!(phase, Phase::Off | Phase::Allowing);
	app.ui.set_attr(n.off, "hidden", !off);
	app.ui.set_attr(n.code, "hidden", off);
	app.ui
		.toggle_class(n.allow, "busy", phase == Phase::Allowing);
	app.ui
		.set_attr(n.allow, "aria-busy", phase == Phase::Allowing);
	let shown = app.desktop.pair.code.is_some() && matches!(phase, Phase::Showing | Phase::Expired);
	app.ui
		.toggle_class(n.card, "busy", matches!(phase, Phase::Preparing | Phase::Failed(_)));
	app.ui
		.toggle_class(n.card, "expired", phase == Phase::Expired);
	app.ui.toggle_class(n.card, "done", phase == Phase::Paired);
	app.ui.set_attr(n.qr, "hidden", !shown);
	let busy = if let Phase::Failed(_) = &phase {
		stencil_i18n::tr!("files_carly.pair_sheet.no_code")
	} else {
		stencil_i18n::tr!("files_carly.pair_sheet.preparing_a_code")
	};
	app.ui.set_text(n.busy, &busy);
	let left_text = match (&phase, &app.desktop.pair.code) {
		(Phase::Showing, Some(code)) => {
			stencil_i18n::tr!("files_carly.pair_sheet.expires_in_time", time = left(code, now(app)))
		},
		(Phase::Expired, _) => stencil_i18n::tr!("files_carly.pair_sheet.expired").into_owned(),
		(Phase::Paired, _) => stencil_i18n::tr!("files_carly.pair_sheet.paired").into_owned(),
		_ => String::new(),
	};
	app.ui.set_text(n.left, &left_text);
	app.ui.toggle_class(n.left, "gone", phase == Phase::Expired);
	match &phase {
		Phase::Failed(why) => {
			app.ui.set_text(n.error, why);
			app.ui.set_attr(n.error, "hidden", false);
		},
		_ => app.ui.set_attr(n.error, "hidden", true),
	}
	let can_renew = matches!(phase, Phase::Showing | Phase::Expired | Phase::Failed(_));
	app.ui.set_attr(n.renew, "disabled", !can_renew);
	app.ui
		.toggle_class(n.renew, "quiet", phase == Phase::Showing);
}

/// ↵ allows connections (remote access off) or makes a new code
/// (expired or failed). The dialog handles Esc.
fn key(app: &mut Tern, ev: &mut Event) {
	let on_button = app.ui.closest(ev.target, "button") == Some(ev.target);
	match ev.key {
		Some(Key::Enter) if on_button => return,
		Some(Key::Enter) if app.desktop.pair.phase == Phase::Off => allow(app),
		Some(Key::Enter) if matches!(app.desktop.pair.phase, Phase::Expired | Phase::Failed(_)) => {
			renew(app);
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// The sheet for `state`: whether it is open, its phase, the host and the
/// countdown (never the code).
pub fn state(app: &Tern) -> serde_json::Value {
	let sheet = &app.desktop.pair;
	serde_json::json!({
		"open": sheet.open,
		"phase": sheet.phase.name(),
		"host": sheet.code.as_ref().map(|c| c.link.name.clone()),
		"left": sheet.code.as_ref().map(|c| left(c, now(app))),
		"modules": sheet.code.as_ref().map(|c| c.qr.size),
	})
}

/// What `connect-mobile` shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Step {
	/// Remote access is off: the explanation and its button.
	#[op("off")]
	Off,
	/// The phone used the code.
	#[op("paired")]
	Paired,
	/// The code's time ran out.
	#[op("expired")]
	Expired,
}

/// The sheet's world commands.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Opens Connect from mobile (headless: a fixed code), or shows it in
	/// a step.
	///
	/// `off`: remote access is off; `paired`: the phone used the code (the
	/// sheet closes 1.6 s later); `expired`: its time ran out.
	#[op("connect-mobile [{step}]")]
	Open(Option<Step>),
}

impl Script {
	/// Runs it and settles.
	///
	/// # Errors
	/// Never; the signature is the world's.
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let Self::Open(step) = self;
		if !app.desktop.pair.open || step.is_none() {
			open(app);
		}
		match step {
			None => {},
			Some(Step::Off) => {
				app.desktop.pair.phase = Phase::Off;
				sync(app);
				app.ui.focus(app.desktop.pair.nodes.allow);
			},
			Some(Step::Paired) => paired(app),
			Some(Step::Expired) => {
				app.desktop.pair.phase = Phase::Expired;
				sync(app);
			},
		}
		Ok(Settle::After(450.0))
	}
}
