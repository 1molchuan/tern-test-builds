//! Report performance issue and Report issue or feature request… (the
//! palette): the window's side of [`crate::report`].
//!
//! Report performance issue starts a profile of Tern
//! ([`stencil_trace::profile`]) for [`PROFILE_MS`]: a glass pill in the
//! window's top-right corner reads Profiling and counts the time down
//! beside a breathing red dot, with Finish now and Cancel, and a notice in
//! the middle of the window asks the user to do what felt slow, fading
//! after [`NOTICE_MS`] (it takes no input: the pointer goes through to the
//! window). When the time is up, or on Finish now (also the command again),
//! the profile stops and the pill reads Sending… (Saving… in a development
//! build) until the report is filed. Cancel deletes the profile.
//!
//! Report issue or feature request… opens a dialog: Issue or Feature
//! request in its header, a text box, and a Screenshot button (+) that
//! takes the window without the dialog and attaches it (a thumbnail with a
//! remove button in the box). Send files it; the dialog closes at once.
//!
//! Every report carries the window's size and scale, its glass and whether
//! the machine saves power ([`facts`]); a performance report also the frames
//! the windows drew while profiling ([`stencil_window::perf::profiled_frames`],
//! in the trace and summed up in its facts). The profile itself holds the
//! spans, each thread's stack samples and the frames' CPU and GPU times
//! ([`stencil_trace::profile`]).
//!
//! Filing runs on a worker ([`crate::report::file`]); a toast says where
//! the report went: sent, saved or kept for a later launch. In a development
//! build every performance report on disk offers Fix it, which starts an
//! agent on it in Tern's checkout.

use std::{
	borrow::Cow,
	iter,
	path::{Path, PathBuf},
	time::Duration,
};

use stencil_i18n::tr;
use stencil_image::{Bitmap, PremulBitmap};
use stencil_kit::{
	Checkbox, CheckboxHandle, Dialog, DialogHandle, DialogSize, SubmitPolicy, TextArea,
	TextAreaAction, TextAreaHandle, ToastAction, ToastLevel, ToastSpec,
};
use stencil_tern_icons::Icon;
use stencil_thread::{Builder, Qos};
use stencil_trace::profile::Stopping;
use stencil_ui::{
	Document, ImageKey, NodeId, PaintCx, Painted, RetainedComponent, TimerId,
	gfx::{self, ImageData, ImageFormat},
	ui,
};

use super::{Tern, stage};
use crate::{
	plugins::ops::agents,
	report::{self, Draft, Filed, Kind},
	settings::AgentPlacement,
};

/// How long a performance report profiles (ms).
const PROFILE_MS: f64 = 20_000.0;
/// How long the notice shows before it fades (ms).
const NOTICE_MS: f64 = 3_500.0;
/// How long the notice takes to fade (ms; report.css `tnPerfOut`).
const NOTICE_FADE_MS: f64 = 240.0;
/// The widest a screenshot's thumbnail is uploaded (device px).
const THUMB_MAX: u32 = 480;
/// The thumbnail's height in the dialog (CSS px; report.css `.tn-fb-img`).
const THUMB_HEIGHT: f32 = 72.0;

/// Report.css: the profiling pill and its notice (on their own roots), the
/// banners stack it pushes down, the kit dialog it opens and the toast
/// offering Fix it.
const REPORT: stencil_ui::Sheet =
	stencil_ui::sheet!("report.css", "../../styles/report.css", tokens = "styles/sheets.tokens");
/// The `data-component` identity of the profiling pill and the notice.
const PERF_HOST: &str = "tn-perf";

/// The window's reports: the performance profiling, the issue dialog and
/// the reports on their way.
#[derive(Default)]
pub struct View {
	/// Refresh rate reported by this window's host.
	pub(super) refresh_hz: Option<f64>,
	/// The performance profiling, until its report is filed.
	perf:                  Option<Perf>,
	/// The Report issue dialog, while it shows.
	dialog:                Option<Feedback>,
}

/// A performance profiling: the profile, the pill counting down and the
/// notice.
struct Perf {
	/// The profile; `None` once stopped, while the report is filed.
	profile: Option<Profile>,
	/// When it started (document ms).
	started: f64,
	/// The pill ([`PerfPill`]).
	pill:    NodeId,
	/// The notice (`.tn-perf-notice-layer`) and the timer that fades it,
	/// until it fades.
	notice:  Option<(NodeId, TimerId)>,
}

/// The profiling's pill (`.tn-perf`): Profiling and the seconds left, then
/// what filing the report says. Its buttons and its time running out reach
/// the window as [`PillAction`]s.
struct PerfPill;

/// What the pill shows.
struct PillState {
	/// When the profiling started (document ms).
	started: f64,
	/// What filing says (Sending report…) once the profile stopped.
	filing:  Option<String>,
}

/// Finish now and Cancel, and the time running out (Finish).
#[derive(Clone, Copy)]
enum PillAction {
	Finish,
	Cancel,
}

impl RetainedComponent for PerfPill {
	type Action = std::convert::Infallible;
	type Props<'a> = f64;
	type State = PillState;

	const SHEET: Option<(&'static str, &'static stencil_ui::Sheet)> = Some((PERF_HOST, &REPORT));

	fn mount(doc: &mut Document, parent: NodeId, started: f64) -> (NodeId, PillState) {
		let root = doc.create(stencil_ui::Tag::Div);
		doc.append(parent, root);
		(root, PillState { started, filing: None })
	}

	fn patch(_: &mut Document, _: NodeId, state: &mut PillState, started: f64) {
		state.started = started;
	}

	fn render(doc: &mut Document, root: NodeId, state: &mut PillState) {
		let left = PROFILE_MS - (doc.now - state.started);
		let secs = (left / 1000.0).ceil().max(0.0);
		let time = state
			.filing
			.is_none()
			.then(|| super::record::clock(Duration::from_secs_f64(secs)));
		let label = state
			.filing
			.as_deref()
			.map_or_else(|| tr!("stage.report.profiling"), Cow::from);
		ui!(patch doc, root =>
			<div class="tn-perf" class:filing={state.filing.is_some()} role="status"
				aria-label={tr!("stage.report.profiling_tern")} on:pointerdown={|_, ev| ev.stop()}>
				<span class="tn-perf-dot" aria-hidden="true"/>
				<span class="tn-perf-label">{label}</span>
				<span class="tn-perf-time" role="timer">{time}</span>
				<button class="tn-perf-btn" type="button" title={tr!("stage.report.finish_now")}
					aria-label={tr!("stage.report.finish_profiling_now")}
					on:click={PillAction::Finish}><i:stop/></button>
				<button class="tn-perf-btn" type="button" title={tr!("stage.report.cancel_profiling")}
					aria-label={tr!("stage.report.cancel_profiling")}
					on:click={PillAction::Cancel}><i:x/></button>
			</div>
		);
		if state.filing.is_some() {
			return;
		}
		// Just past the moment the shown second changes.
		let wait = if left > 0.0 {
			left - (secs - 1.0) * 1000.0 + 1.0
		} else {
			0.0
		};
		let started = state.started;
		// The pill's next-second timer.
		doc.debounce(root, wait, move |doc| {
			if PROFILE_MS - (doc.now - started) <= 0.0 {
				doc.emit(root, PillAction::Finish);
			} else {
				doc.invalidate(root);
			}
		});
	}
}

/// A profile this window started. It stops when dropped, its trace file
/// deleted, unless [`Profile::stop`] stopped it first.
struct Profile(Option<PathBuf>);

impl Profile {
	/// Starts recording every span and event of Tern.
	fn start() -> Result<Self, String> {
		stencil_trace::profile::start(None).map(|path| Self(Some(path)))
	}

	/// Stops it, its writer finishing the trace file; `None` when something
	/// else stopped it first (the control protocol's `trace stop`).
	fn stop(mut self) -> Option<Stopping> {
		let path = self.0.take()?;
		stop_if_recording(&path)
	}
}

impl Drop for Profile {
	fn drop(&mut self) {
		if let Some(stopping) = self.0.take().and_then(|path| stop_if_recording(&path)) {
			stopping.discard();
		}
	}
}

/// Stops the profile recording into `path` (none other).
fn stop_if_recording(path: &PathBuf) -> Option<Stopping> {
	(stencil_trace::profile::recording().as_ref() == Some(path))
		.then(stencil_trace::profile::stop)
		.flatten()
}

/// The Report issue or feature request… dialog.
struct Feedback {
	/// The dialog.
	handle: DialogHandle,
	/// The text box.
	area:   TextAreaHandle,
	/// Issue or feature request.
	kind:   Kind,
	/// The Screenshot button.
	add:    NodeId,
	/// The screenshot attached.
	shot:   Option<Shot>,
	/// Include Tern's recent log (on until the user leaves it out).
	log:    CheckboxHandle,
}

/// A screenshot attached to a report.
struct Shot {
	/// The window as it showed.
	image: Bitmap,
	/// Its chip in the text box (`.tn-fb-shot`).
	chip:  NodeId,
}

/// Whether a performance profiling runs (Report performance issue reads
/// Finish profiling).
pub fn profiling(app: &Tern) -> bool {
	app.desktop
		.report
		.perf
		.as_ref()
		.is_some_and(|perf| perf.profile.is_some())
}

/// Whether Report performance issue runs: none is being filed.
pub fn performance_available(app: &Tern) -> bool {
	app.desktop.report.perf.is_none() || profiling(app)
}

/// Report performance issue: starts profiling, or finishes the profiling
/// under way.
pub fn performance(app: &mut Tern) {
	if profiling(app) {
		finish(app);
		return;
	}
	if app.desktop.report.perf.is_some() {
		return;
	}
	let profile = match Profile::start() {
		Ok(profile) => profile,
		Err(error) => {
			tracing::warn!(%error, "cannot start profiling");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("stage.report.can_t_profile_tern"),
				&error,
			);
			return;
		},
	};
	tracing::info!("profiling started");
	let ui = &mut app.ui;
	let body = ui.body();
	let started = ui.now;
	let pill = ui.mount_component::<PerfPill>(body, started);
	ui.on_action::<PillAction>(pill, |doc, action| {
		let action = *action;
		super::defer(doc, move |app| match action {
			PillAction::Finish => finish(app),
			PillAction::Cancel => cancel(app),
		});
		true
	});
	let lead =
		tr!("stage.report.tern_is_profiling_itself_for_seconds", seconds = PROFILE_MS / 1000.0,);
	let notice = ui!(retain ui, body =>
		<div class="tn-perf-notice-layer">
			<div class="tn-perf-notice" role="status" aria-live="polite">
				<span class="tn-perf-notice-ic" aria-hidden="true"><i:activity/></span>
				<div class="tn-perf-notice-t">{tr!("stage.report.reproduce_the_slowness_now")}</div>
				<div class="tn-perf-notice-s">{lead}</div>
			</div>
		</div>
	);
	ui.attach_component_sheets(notice, PERF_HOST, &[REPORT]);
	sheets(ui);
	ui.add_class(body, "tn-perf-on");
	let fade = ui.after_for(notice, NOTICE_MS, |doc| super::defer(doc, fade_notice));
	app.desktop.report.perf =
		Some(Perf { profile: Some(profile), started, pill, notice: Some((notice, fade)) });
	app.render();
}

/// Fades the notice away.
fn fade_notice(app: &mut Tern) {
	let Some((notice, fade)) = app
		.desktop
		.report
		.perf
		.as_mut()
		.and_then(|perf| perf.notice.take())
	else {
		return;
	};
	app.ui.cancel_timer_for(notice, fade);
	app.ui.add_class(notice, "out");
	app.ui.after_for(notice, NOTICE_FADE_MS, move |doc| {
		if doc.contains(notice) {
			doc.remove(notice);
		}
	});
}

/// Stops the profile and files its report; the pill says so meanwhile.
fn finish(app: &mut Tern) {
	let now = app.ui.now;
	let Some(perf) = app.desktop.report.perf.as_mut() else {
		return;
	};
	let Some(profile) = perf.profile.take() else {
		return;
	};
	let took =
		Duration::from_secs_f64(((now - perf.started) / 1000.0).clamp(0.0, PROFILE_MS / 1000.0));
	let pill = perf.pill;
	fade_notice(app);
	let mut facts = facts(app);
	// Before the profile stops: the summary goes into it too.
	if let Some(frames) = stencil_window::perf::profiled_frames() {
		tracing::info!(%frames, "frames drawn while profiling");
		facts.extend(frame_facts(&frames));
	}
	let Some(trace) = profile.stop() else {
		clear_perf(app);
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("stage.report.profiling_stopped_early"),
			&tr!("stage.report.something_else_stopped_tern_s_profile"),
		);
		return;
	};
	tracing::info!(trace = %trace.path().display(), secs = took.as_secs_f64(), "profiling finished");
	let saying = if report::sends() {
		tr!("stage.report.sending_report")
	} else {
		tr!("stage.report.saving_report")
	};
	app.ui
		.update_component::<PerfPill, _>(pill, |_, pill| pill.filing = Some(saying.into_owned()));
	let draft = Draft {
		kind: Kind::Performance,
		message: String::new(),
		trace: None,
		screenshot: None,
		facts,
		log: true,
	};
	file(app, draft, Some((trace, took)));
	app.render();
}

/// What every report says of the window: its size (CSS px) and scale, its
/// glass, how many panes it shows and whether the machine saves power.
fn facts(app: &Tern) -> Vec<(&'static str, String)> {
	let viewport = app.ui.viewport;
	let settings = &app.session.settings;
	let mut facts = vec![
		("window", format!("{}x{} @{}x", viewport.w, viewport.h, app.ui.scale)),
		("material", format!("{:?}", settings.material).to_lowercase()),
		("opacity", settings.opacity.to_string()),
		("blur", settings.blur.to_string()),
		("panes", app.session.panes.len().to_string()),
		("saving_power", stencil_platform::saving_power().to_string()),
	];
	if let Some(hz) = app.desktop.report.refresh_hz {
		facts.push(("display_refresh_hz", hz.to_string()));
	}
	facts
}

/// The headline numbers of the frames' summary
/// ([`stencil_window::perf::profiled_frames`]): how many, their CPU time
/// (p50, p95) and GPU time (p95), and how many missed a refresh.
fn frame_facts(frames: &serde_json::Value) -> Vec<(&'static str, String)> {
	[
		("frames", &frames["frames"]),
		("frame_cpu_p50_ms", &frames["cpu"]["p50"]),
		("frame_cpu_p95_ms", &frames["cpu"]["p95"]),
		("frame_gpu_p95_ms", &frames["gpu"]["p95"]),
		("frames_dropped", &frames["dropped"]),
		("display_pacing", &frames["displays"]),
	]
	.into_iter()
	.filter(|(_, value)| !value.is_null())
	.map(|(key, value)| (key, value.to_string()))
	.collect()
}

/// Cancels the profiling: the profile and its trace go.
fn cancel(app: &mut Tern) {
	if profiling(app) {
		tracing::info!("profiling canceled");
		clear_perf(app);
		app.render();
	}
}

/// Takes the profiling's pill and notice down; its profile, if still
/// recording, stops and goes ([`Profile`]'s drop).
fn clear_perf(app: &mut Tern) {
	let Some(perf) = app.desktop.report.perf.take() else {
		return;
	};
	if let Some((notice, fade)) = perf.notice {
		app.ui.cancel_timer_for(notice, fade);
	}
	for node in [Some(perf.pill), perf.notice.map(|(notice, _)| notice)]
		.into_iter()
		.flatten()
	{
		if app.ui.contains(node) {
			app.ui.remove(node);
		}
	}
	let body = app.ui.body();
	app.ui.remove_class(body, "tn-perf-on");
}

/// Registers [`REPORT`] for the hosts it styles beyond its own pill and
/// notice: the banners stack it pushes down, the kit dialog it opens and
/// the dialog's field text box.
fn sheets(ui: &mut Document) {
	ui.add_component_sheet(stencil_kit::components::banners::BANNERS_HOST, &REPORT);
	ui.add_component_sheet(stencil_kit::DIALOG_HOST, &REPORT);
	ui.add_component_sheet("field", &REPORT);
}

/// Report issue or feature request…: opens the dialog, or focuses it.
pub fn feedback(app: &mut Tern) {
	if let Some(dialog) = &app.desktop.report.dialog
		&& dialog.handle.is_open(&app.ui)
	{
		dialog.area.focus(&mut app.ui);
		return;
	}
	let kind = Kind::Issue;
	let (subtitle, send) = if report::sends() {
		(tr!("stage.report.to_the_tern_team"), tr!("stage.report.send"))
	} else {
		(tr!("stage.report.saved_in_the_logs_folder"), tr!("stage.report.save"))
	};
	let ui = &mut app.ui;
	sheets(ui);
	let scope = ui.body();
	let handle = Dialog::new(title(kind))
		.subtitle(subtitle)
		.icon(Icon::Message)
		.size(DialogSize::Md)
		.tabs(
			vec![
				(Kind::Issue.id().to_owned(), tr!("stage.report.issue").into_owned()),
				(Kind::Feature.id().to_owned(), tr!("stage.report.feature_request").into_owned()),
			],
			kind.id(),
			|doc, value| {
				let value = value.to_owned();
				super::defer(doc, move |app| set_kind(app, &value));
			},
		)
		.primary(send, |doc| super::defer(doc, submit))
		.on_close(|doc| super::defer(doc, closed))
		.open(ui, scope);
	ui.add_class(handle.card, "tn-fb");
	let area_node = ui.mount_component::<TextArea>(
		handle.body,
		TextArea::default()
			.placeholder(placeholder(kind))
			.label(tr!("stage.report.report"))
			.min_rows(6)
			.max_rows(14)
			.submit_policy(SubmitPolicy::Never),
	);
	let area = ui
		.component_state::<TextArea>(area_node)
		.expect("mounted TextArea")
		.area();
	ui.on_action::<TextAreaAction>(area.root, |doc, action| {
		let TextAreaAction::Input(text) = action;
		let enabled = !text.trim().is_empty();
		super::defer(doc, move |app| {
			if let Some(dialog) = &app.desktop.report.dialog {
				dialog.handle.set_primary_enabled(&mut app.ui, enabled);
			}
		});
		true
	});
	let add = ui!(retain ui, area.bottom =>
		<button class="btn sm quiet tn-fb-add" type="button"
			title={tr!("stage.report.attach_a_screenshot_of_this_window")}
			on:click={|doc, _| super::defer(doc, shoot)}><i:plus/>{tr!("stage.report.screenshot")}</button>
	);
	let log = Checkbox::<()>::default()
		.label(tr!("stage.report.include_tern_s_recent_log"))
		.checked(true)
		.render(ui, handle.body);
	ui.add_class(log.root, "tn-fb-log");
	ui!(retain ui, handle.body =>
		<p class="tn-fb-note">{tr!("stage.report.tern_adds_its_version_and_your_system")}</p>
	);
	handle.set_primary_enabled(ui, false);
	area.focus(ui);
	app.desktop.report.dialog = Some(Feedback { handle, area, kind, add, shot: None, log });
}

/// The dialog's title for `kind`.
fn title(kind: Kind) -> std::borrow::Cow<'static, str> {
	if kind == Kind::Feature {
		tr!("stage.report.request_feature")
	} else {
		tr!("stage.report.report_issue")
	}
}

/// The text box's placeholder for `kind`.
fn placeholder(kind: Kind) -> std::borrow::Cow<'static, str> {
	if kind == Kind::Feature {
		tr!("stage.report.feature_prompt")
	} else {
		tr!("stage.report.issue_prompt")
	}
}

/// The header switched between Issue and Feature request.
fn set_kind(app: &mut Tern, value: &str) {
	let Some(dialog) = app.desktop.report.dialog.as_mut() else {
		return;
	};
	dialog.kind = if value == Kind::Feature.id() {
		Kind::Feature
	} else {
		Kind::Issue
	};
	dialog.handle.set_title(&mut app.ui, &title(dialog.kind));
	app.ui
		.set_attr(dialog.area.input, "placeholder", placeholder(dialog.kind));
	dialog.area.focus(&mut app.ui);
}

/// Takes the window without the dialog and attaches it.
fn shoot(app: &mut Tern) {
	let Some(dialog) = &app.desktop.report.dialog else {
		return;
	};
	let layer = dialog.handle.layer;
	app.ui.add_class(layer, "tn-fb-shooting");
	app.ui.screenshot(
		|capture| capture.plain(),
		move |doc, image| {
			if doc.contains(layer) {
				doc.remove_class(layer, "tn-fb-shooting");
			}
			super::defer(doc, move |app| attach(app, image));
		},
	);
	app.render();
}

/// Attaches `image` to the open dialog: its thumbnail shows in the text
/// box, and the Screenshot button steps aside.
fn attach(app: &mut Tern, image: gfx::Image) {
	let Some(dialog) = app
		.desktop
		.report
		.dialog
		.as_mut()
		.filter(|dialog| dialog.handle.is_open(&app.ui))
	else {
		return;
	};
	let image = Bitmap { width: image.width, height: image.height, pixels: image.pixels };
	if image.width == 0 || image.height == 0 {
		return;
	}
	let small = thumbnail(&image);
	let ui = &mut app.ui;
	let mut img = NodeId::default();
	let chip = ui!(retain ui, dialog.area.leading =>
		<div class="tn-fb-shot">
			<span ref={&mut img} class="tn-fb-img" role="img" aria-label={tr!("stage.report.screenshot_of_this_window")}/>
			<button class="tn-fb-x" type="button" title={tr!("stage.report.remove_screenshot")}
				aria-label={tr!("stage.report.remove_screenshot")}
				on:click={|doc, _| super::defer(doc, detach)}><i:x/></button>
		</div>
	);
	let width = THUMB_HEIGHT * image.width as f32 / image.height as f32;
	ui.set_style(img, format!("width:{width:.1}px"));
	let thumb = ui.add_image_for(img, ImageData {
		width:  small.width,
		height: small.height,
		format: ImageFormat::Rgba8Premul,
		bytes:  small.pixels.iter().flat_map(|px| px.0).collect(),
	});
	ui.set_painted(img, Thumb(thumb));
	ui.set_attr(dialog.add, "hidden", true);
	dialog.shot = Some(Shot { image, chip });
	dialog.area.focus(ui);
	app.render();
}

/// Removes the attached screenshot.
fn detach(app: &mut Tern) {
	let Some(dialog) = app.desktop.report.dialog.as_mut() else {
		return;
	};
	let Some(shot) = dialog.shot.take() else {
		return;
	};
	app.ui.remove(shot.chip);
	app.ui.remove_attr(dialog.add, "hidden");
	dialog.area.focus(&mut app.ui);
	app.render();
}

/// `image` halved until at most [`THUMB_MAX`] wide, premultiplied.
fn thumbnail(image: &Bitmap) -> PremulBitmap {
	let mut small = stencil_image::halve_premul(image);
	while small.width > THUMB_MAX {
		small = stencil_image::halve(&small);
	}
	small
}

/// A thumbnail filling its element, its corners rounded.
struct Thumb(ImageKey);

impl Painted for Thumb {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let Some(image) = cx.image(self.0) else {
			return;
		};
		cx.scene
			.image(cx.content.raw(), gfx::Radii::all(6.0), image, 1.0, gfx::Sampling::Linear);
	}
}

/// Send: files the report and closes the dialog (a blank one shakes).
fn submit(app: &mut Tern) {
	let Some(dialog) = &app.desktop.report.dialog else {
		return;
	};
	let message = dialog.area.value(&app.ui);
	if message.trim().is_empty() {
		dialog.handle.shake(&mut app.ui);
		return;
	}
	let Some(dialog) = app.desktop.report.dialog.take() else {
		return;
	};
	let log = dialog.log.checked(&app.ui);
	dialog.handle.close(&mut app.ui);
	let screenshot = dialog.shot.map(|shot| shot.image);
	let facts = facts(app);
	file(app, Draft { kind: dialog.kind, message, trace: None, screenshot, facts, log }, None);
	app.render();
}

/// The user dismissed the dialog (Esc, Cancel, ×).
fn closed(app: &mut Tern) {
	app.desktop.report.dialog = None;
	app.render();
}

/// Files `draft` on a worker, with `profile`'s trace (and how long it
/// recorded) once its writer has finished it; [`filed`] says where it went.
/// The window's body owns the worker's channel, so a closed window drops
/// the answer.
/// A session that leaves no files behind (headless) files nothing.
fn file(app: &mut Tern, mut draft: Draft, profile: Option<(Stopping, Duration)>) {
	let kind = draft.kind;
	if app.session.ephemeral() {
		if let Some((trace, _)) = profile {
			trace.discard();
		}
		filed(app, kind, &Filed::Lost(tr!("stage.report.this_session_keeps_no_files").into_owned()));
		return;
	}
	let access = super::account::access(app);
	let (tx, rx) = flume::bounded(1);
	let owner = app.ui.body();
	let wake = app.ui.receive(owner, rx, move |doc, report| {
		super::defer(doc, move |app| {
			filed(app, kind, &report);
			app.render();
		});
	});
	let spawned = Builder::new("tern-report", Qos::Utility).spawn(move || {
		draft.trace = profile.and_then(|(trace, took)| Some((trace.wait()?.path, took)));
		let filed = report::file(draft, || access.and_then(|a| a.token(report::TOKEN_WAIT).ok()));
		if tx.send(filed).is_ok() {
			wake.wake();
		}
	});
	if let Err(error) = spawned {
		filed(app, kind, &Filed::Lost(error.to_string()));
	}
}

/// A toast saying where a report of `kind` went; a performance report's
/// pill goes. A report saved here offers to show its folder and, a
/// performance report in a development build, Fix it ([`fix_it`]).
fn filed(app: &mut Tern, kind: Kind, filed: &Filed) {
	if kind == Kind::Performance {
		clear_perf(app);
	}
	// The updater's build identity, independent of where the app was
	// launched and whether TERN_REPORTS overrides delivery.
	let fix = kind == Kind::Performance && crate::commit().is_none();
	let (level, text, sub, dir) = match filed {
		Filed::Sent(dir) => (
			ToastLevel::Success,
			tr!("stage.report.report_sent"),
			tr!("stage.report.thanks_for_helping_make_tern_better"),
			fix.then_some(dir),
		),
		Filed::Saved(dir) => (
			ToastLevel::Info,
			tr!("stage.report.report_saved"),
			Cow::Owned(dir.display().to_string()),
			Some(dir),
		),
		Filed::Later(dir, why) => (
			ToastLevel::Info,
			tr!("stage.report.report_not_sent_yet"),
			Cow::Owned(tr!("stage.report.tern_sends_it_at_a_later_launch", why = why)),
			fix.then_some(dir),
		),
		Filed::Refused(dir, status) => (
			ToastLevel::Error,
			tr!("stage.report.the_report_was_not_accepted"),
			Cow::Owned(tr!("stage.report.the_build_service_answered_it_is_saved", status = *status)),
			Some(dir),
		),
		Filed::Lost(why) => (
			ToastLevel::Error,
			tr!("stage.report.couldn_t_save_the_report"),
			Cow::Borrowed(why.as_str()),
			None,
		),
	};
	let toast = ToastSpec { level, text: &text, sub: &sub, ..ToastSpec::default() };
	let Some(dir) = dir else {
		toast.show(&mut app.ui);
		return;
	};
	let reveal_label = stencil_platform::reveal_label();
	let fix_label = tr!("stage.report.fix_it");
	let action = fix.then(|| {
		let dir = dir.clone();
		ToastAction {
			label:    &fix_label,
			keys:     "",
			primary:  true,
			on_click: Box::new(move |doc| {
				let dir = dir.clone();
				super::defer(doc, move |app| fix_report(app, dir));
			}),
		}
	});
	let dir = dir.clone();
	let reveal = ToastAction {
		label:    &reveal_label,
		keys:     "",
		primary:  false,
		on_click: Box::new(move |doc| {
			let dir = dir.clone();
			super::defer(doc, move |app| app.system.reveal_path(dir));
		}),
	};
	if let Some(toast) = toast.actions(&mut app.ui, iter::once(reveal).chain(action))
		&& fix
	{
		app.ui
			.attach_component_sheets(toast, stencil_kit::TOAST_HOST, &[REPORT]);
		app.ui.add_class(toast, "tn-fix");
	}
}

/// Prefer the checkout being run. An installed developer bundle can be
/// outside every checkout, with Finder's working directory.
fn checkout() -> Option<PathBuf> {
	let source = stencil_harness::SourceCrate { package: env!("CARGO_PKG_NAME"), source: file!() };
	let workspace = |tern: &Path| {
		tern
			.ancestors()
			.find(|dir| dir.join("Cargo.lock").is_file() && dir.join(source.source).is_file())
			.map(Path::to_owned)
	};
	let root = source.dir().as_deref().and_then(workspace);
	// Never embed a build machine's source path in a shipping binary.
	#[cfg(not(stencil_shipping))]
	let root = root.or_else(|| workspace(Path::new(env!("CARGO_MANIFEST_DIR"))));
	root
}

/// Resolve the agent's working directory only on click. If the checkout
/// moved, let the developer choose it rather than using the active project.
fn fix_report(app: &mut Tern, dir: PathBuf) {
	if let Some(root) = checkout() {
		fix_it(app, root, &dir);
		return;
	}
	let dialog = stencil_system::OpenDialog {
		title: Some(format!("Tern — {}", tr!("git.dialog.choose_a_folder"))),
		button: Some(tr!("stage.report.fix_it").into_owned()),
		pick: stencil_system::Pick::Directories,
		..stencil_system::OpenDialog::default()
	};
	app.system
		.open_dialog_then(dialog, move |app: &mut Tern, result| {
			if let stencil_system::DialogResult::Open { files, .. } = result
				&& let Some(root) = files.into_iter().next()
			{
				let source = root.join(file!());
				if source.is_file() {
					fix_it(app, root, &dir);
				} else {
					stencil_kit::toast_level(
						&mut app.ui,
						ToastLevel::Error,
						&tr!("stage.report.couldn_t_start_the_agent"),
						&tr!("git.folders.value_does_not_exist", value = source.display().to_string()),
					);
				}
			}
		});
}

/// Fix it: starts Settings' agent in checkout `root`, in a tab of its own,
/// on the performance report saved in `dir` ([`report::fix_prompt`]); the
/// agent takes focus.
fn fix_it(app: &mut Tern, root: PathBuf, dir: &Path) {
	let prompt = report::fix_prompt(dir);
	match agents::start(app, root, None, prompt, Some(AgentPlacement::NewTab), false) {
		Ok(pane) => {
			tracing::info!(pane, report = %dir.display(), "agent started on a performance report");
			app.render();
			stage::focus_grid(app);
		},
		Err(error) => {
			tracing::warn!(%error, "cannot start an agent on a performance report");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("stage.report.couldn_t_start_the_agent"),
				&error,
			);
		},
	}
}

#[cfg(test)]
#[test]
fn saved_profile_starts_the_agent_in_tern_not_the_profiled_project() {
	use crate::{session::Session, settings::Settings};

	let project = tempfile::tempdir().unwrap();
	let settings = Settings { agent_command: String::from("cat"), ..Settings::default() };
	let mut app = Tern::new(Session::new(settings, project.path().to_owned(), true));
	let dir = project.path().join("reports/performance");
	filed(&mut app, Kind::Performance, &Filed::Saved(dir.clone()));
	let buttons = app.ui.query_all(".toast-act.primary").unwrap();
	if crate::commit().is_some() {
		assert!(buttons.is_empty());
		return;
	}
	let [fix] = buttons[..] else {
		panic!("a saved development profile should offer Fix it");
	};
	assert!(app.ui.click(fix));
	app.drain_deferred();
	let pane = app.session.focused().unwrap();
	assert!(pane.dir.path.join(file!()).is_file(), "{}", pane.dir.path.display());
	assert!(
		pane
			.agent
			.prompt
			.as_deref()
			.is_some_and(|p| p.contains(&dir.display().to_string()))
	);
}
