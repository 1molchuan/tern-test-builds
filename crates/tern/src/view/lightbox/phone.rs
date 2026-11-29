//! The lightbox on the phone: a full-screen viewer over the chat, on the
//! always-dark page (`.tn-lb.phone`, `styles/overlays.css`).
//!
//! - The top bar: `‹ Chat` (closes it, as Esc and Android's Back do), the title
//!   (a diagram's kind, a figure's label, the image's name, a model's `obj ·
//!   <its first comment>`) over a sub-line (`1 of 2 · vector`, `PNG · 1170 ×
//!   2532`, `24 triangles · 18 vertices`) and, for a figure, a 44pt `Diagram |
//!   Source` switch: Source cross-fades to the fence's highlighted source (a
//!   mermaid source that does not draw opens there).
//! - A picture keeps the image view's gestures (pinch, pan with a fling,
//!   double-tap between fit and 100%) and gets their visible twins in a glass
//!   bar at the foot: Fit, 100% (pressed while they hold), Copy (the image, or
//!   the source while it shows) and Share… (the system share sheet with the
//!   picture as a file, or the source as text). Several images step with round
//!   ‹ › buttons at the sides. A fitted picture follows a finger down and
//!   closes past [`DISMISS_PX`] or on a flick; short of that it settles back.
//! - A 3D model turns under a drag, with inertia, and zooms with a pinch (the
//!   model view's stage, which only here takes a finger: the chat's figure
//!   leaves drags to the transcript); its bar holds Reset (the camera flies
//!   home), Spin (a turntable), Source and Copy (the source). A hint chip
//!   (`Drag to turn · pinch to zoom`) shows the first [`HINTS`] times.
//!
//! Haptics: a selection tick on Diagram | Source, Fit, 100%, Spin and the
//! model's Source; a light impact when a pinch reaches the end of the zoom
//! range; a rigid one on Reset.

use std::{path::PathBuf, sync::Arc};

use serde_json::{Value, json};
use stencil_code::work::{self, Budget, Handle, Task};
use stencil_editor::{EditorHost, ImageMut, ImageView, MediaFacts, Zoom, media::copy_image};
use stencil_highlight::Grammar;
use stencil_kit::{Segmented, SegmentedHandle, motion::fling::VelocityTracker};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, NodeId, PointerButton, PointerType, Tag, Ui, css::Property as P,
	gfx::Rect, ui,
};
use stencil_window::ShareData;

use super::{
	super::{
		Tern,
		touch::{self, Haptic},
	},
	BLOCK, Fence, Parts, Shown, close, image, key, step,
};

/// How many times the 3D viewer shows its hint chip.
pub const HINTS: u8 = 2;
/// How far a fitted picture follows a finger down before letting go closes
/// it (px).
const DISMISS_PX: f32 = 110.0;
/// A flick down at least this fast closes it (px/s).
const DISMISS_SPEED: f64 = 700.0;
/// How far a finger moves before a swipe down is told from a pan (px).
const SLOP: f32 = 10.0;
/// How long Copy reads "Copied" (ms).
const COPIED_MS: f64 = 1200.0;

/// The phone's parts of an open lightbox.
pub(super) struct Chrome {
	/// It shows a 3D model.
	model:    bool,
	/// The line under the title (`.tn-lb-sub`).
	sub:      NodeId,
	/// What the sub-line says now.
	sub_text: String,
	/// The slot of the Diagram | Source switch.
	seg_slot: NodeId,
	/// The switch, once a figure showed.
	seg:      Option<SegmentedHandle>,
	/// `.tn-lb-body`: the frame, the source and the side buttons.
	body:     NodeId,
	/// `code` in `pre.tn-lb-src`.
	code:     NodeId,
	/// The shot (index) whose source the code holds.
	built:    Option<usize>,
	/// The source shows in place of the drawing.
	source:   bool,
	/// Fit and 100% (pictures).
	zooms:    Option<(NodeId, NodeId)>,
	/// Fit and 100% shown pressed.
	pressed:  (bool, bool),
	/// Copy's label.
	copy:     NodeId,
	/// Share… (pictures).
	share:    Option<NodeId>,
	/// Spin and Source (models).
	tools:    Option<(NodeId, NodeId)>,
	/// A finger pulling a fitted picture down.
	swipe:    Option<Swipe>,
	/// The picture being written for the share sheet, its name and where
	/// the sheet points.
	sharing:  Option<Sharing>,
}

/// A picture being written for the share sheet: the write, its name and
/// where the sheet points.
type Sharing = (Handle<Result<PathBuf, String>>, String, Rect);

/// A finger pulling a fitted picture down to close it.
struct Swipe {
	/// Where it touched down.
	start:    stencil_math::Vec2,
	/// How far down it pulled (px).
	dy:       f32,
	/// It moved down far enough to be a swipe, not a pan.
	active:   bool,
	/// Its samples, for a flick.
	velocity: VelocityTracker,
}

/// Mounts the phone's lightbox into `host`: a picture's (Fit, 100%, Copy,
/// Share…) or, with `model`, a 3D model's (Reset, Spin, Source, Copy, and the
/// hint chip with `hint`).
pub(super) fn mount(ui: &mut Ui<Tern>, host: NodeId, model: bool, hint: bool) -> (Parts, Chrome) {
	let r = ui!(ui, host =>
		<div class="tn-lb phone" data-theme="dark" role="dialog" aria-label={stencil_i18n::tr!("files_carly.lightbox_phone.image")} tabindex="-1"
			on:keydown={key}>
			<div class="tn-lb-top">
				<button class="tn-lb-back tp-press tp-btn" aria-label={stencil_i18n::tr!("files_carly.lightbox_phone.back_to_the_chat")}
					on:click={|app: &mut Tern, _| { close(app); }}><i:back/><span>{stencil_i18n::tr!("files_carly.lightbox_phone.chat")}</span></button>
				<div class="tn-lb-title">
					<span ref=name class="tn-lb-name"/>
					<span ref=sub class="tn-lb-sub"/>
				</div>
				<span ref=seg class="tn-lb-seg" hidden/>
			</div>
			<div ref=body class="tn-lb-body">
				<div ref=frame class="tn-lb-frame"/>
				<pre class="tn-lb-src"><code ref=code/></pre>
				<button class="icon-btn tn-lb-nav prev tp-press" aria-label={stencil_i18n::tr!("files_carly.lightbox_phone.previous_image")}
					on:click={|app: &mut Tern, _| step(app, false)}><i:chev-r/></button>
				<button class="icon-btn tn-lb-nav next tp-press" aria-label={stencil_i18n::tr!("files_carly.lightbox_phone.next_image")}
					on:click={|app: &mut Tern, _| step(app, true)}><i:chev-r/></button>
			</div>
			<span ref=tools class="tn-lb-tools" hidden/>
		</div>
	);
	let mut chrome = Chrome {
		model,
		sub: r.sub,
		sub_text: String::new(),
		seg_slot: r.seg,
		seg: None,
		body: r.body,
		code: r.code,
		built: None,
		source: false,
		zooms: None,
		pressed: (true, false),
		copy: r.root,
		share: None,
		tools: None,
		swipe: None,
		sharing: None,
	};
	if model {
		ui.add_class(r.root, "model");
		ui.set_attr(r.root, "aria-label", stencil_i18n::tr!("files_carly.lightbox_phone.3d_model"));
		let f = ui!(ui, r.root =>
			<div class="tn-lb-foot tools">
				<button class="tn-lb-fb tp-press tp-btn" aria-label={stencil_i18n::tr!("files_carly.lightbox_phone.reset_view")}
					on:click={|app: &mut Tern, _| reset(app)}><i:home/><span>{stencil_i18n::tr!("files_carly.lightbox_phone.reset")}</span></button>
				<button ref=spin class="tn-lb-fb tp-press tp-btn" aria-pressed="false"
					on:click={|app: &mut Tern, _| spin(app)}><i:refresh/><span>{stencil_i18n::tr!("files_carly.lightbox_phone.spin")}</span></button>
				<button ref=src class="tn-lb-fb tp-press tp-btn" aria-pressed="false"
					on:click={|app: &mut Tern, _| toggle_source(app)}><i:code/><span>{stencil_i18n::tr!("files_carly.lightbox_phone.source")}</span></button>
				<button class="tn-lb-fb tp-press tp-btn"
					on:click={|app: &mut Tern, _| copy(app)}><i:copy/><span ref=copy>{stencil_i18n::tr!("files_carly.lightbox_phone.copy")}</span></button>
			</div>
		);
		chrome.copy = f.copy;
		chrome.tools = Some((f.spin, f.src));
		if hint {
			ui!(ui, r.body =>
				<span class="tn-lb-hint" role="status"><i:cube/>{stencil_i18n::tr!("files_carly.lightbox_phone.drag_to_turn_pinch_to_zoom")}</span>
			);
		}
	} else {
		let f = ui!(ui, r.root =>
			<div class="tn-lb-foot">
				<button ref=fit class="tn-lb-fb tp-press tp-btn" aria-pressed="true"
					on:click={|app: &mut Tern, _| zoom(app, Zoom::Fit)}>{stencil_i18n::tr!("files_carly.lightbox_phone.fit")}</button>
				<button ref=hundred class="tn-lb-fb tp-press tp-btn" aria-pressed="false"
					on:click={|app: &mut Tern, _| zoom(app, Zoom::Hundred)}>"100%"</button>
				<button class="tn-lb-fb tp-press tp-btn"
					on:click={|app: &mut Tern, _| copy(app)}><span ref=copy>{stencil_i18n::tr!("files_carly.lightbox_phone.copy")}</span></button>
				<button ref=share class="tn-lb-fb primary"
					on:click={|app: &mut Tern, _| share(app)}>{stencil_i18n::tr!("files_carly.lightbox_phone.share")}</button>
			</div>
		);
		chrome.zooms = Some((f.fit, f.hundred));
		chrome.copy = f.copy;
		chrome.share = Some(f.share);
		ui.on_capture(r.body, EventKind::PointerDown, swipe_down);
		ui.on_capture(r.body, EventKind::PointerMove, swipe_move);
		ui.on_capture(r.body, EventKind::PointerUp, swipe_up);
		ui.on_capture(r.body, EventKind::PointerCancel, swipe_cancel);
	}
	let parts = Parts {
		root:  r.root,
		frame: r.frame,
		tools: r.tools,
		name:  r.name,
		count: r.sub,
		open:  None,
	};
	(parts, chrome)
}

/// A picture came up ([`super::show`]): the switch shows for a figure, the
/// drawing first; the sub-line counts it until its facts land.
pub(super) fn shown(app: &mut Tern) {
	let Tern { ui, lightbox, .. } = app;
	let Some(lb) = lightbox.open.as_mut() else {
		return;
	};
	let figure = lb.shots.get(lb.at).is_some_and(|s| s.source.is_some());
	let Some(ch) = lb.phone.as_mut() else {
		return;
	};
	if figure && ch.seg.is_none() {
		let seg = Segmented::<Tern>::default()
			.options(vec![
				(
					String::from("diagram"),
					stencil_i18n::tr!("files_carly.lightbox_phone.diagram").into_owned(),
				),
				(
					String::from("source"),
					stencil_i18n::tr!("files_carly.lightbox_phone.source").into_owned(),
				),
			])
			.value("diagram")
			.on_change(|app: &mut Tern, v: &str| set_source(app, v == "source", true))
			.mount(ui, ch.seg_slot);
		ui.add_class(seg.root, "mode-seg");
		ui.set_attr(
			seg.root,
			"aria-label",
			stencil_i18n::tr!("files_carly.lightbox_phone.show_the_drawing_or_its_source"),
		);
		ch.seg = Some(seg);
	}
	if figure {
		ui.remove_attr(ch.seg_slot, "hidden");
	} else {
		ui.set_attr(ch.seg_slot, "hidden", "");
	}
	if ch.source {
		ch.source = false;
		ui.remove_class(lb.root, "source");
		if let Some(seg) = ch.seg {
			seg.set_value(ui, "diagram");
		}
	}
	ch.swipe = None;
	ch.pressed = (false, false);
	let text = sub_line(&lb.shots, lb.at, None);
	ui.set_text(ch.sub, &text);
	ch.sub_text = text;
}

/// The line under a picture's title: its place among several, else its
/// fence's language; then what it is once known (`vector`, `PNG · 1170 ×
/// 2532`).
fn sub_line(shots: &[super::Shot], at: usize, view: Option<&ImageView>) -> String {
	let mut parts = Vec::new();
	if shots.len() > 1 {
		parts.push(stencil_i18n::tr!(
			"files_carly.lightbox_phone.position_of_total",
			position = at + 1,
			total = shots.len()
		));
	} else if let Some(fence) = shots.get(at).and_then(|s| s.source.as_ref()) {
		parts.push(fence.lang.clone());
	}
	if let Some(facts) = view.map(ImageView::facts) {
		if facts.format == "SVG" {
			parts.push(String::from("vector"));
		} else if facts.width > 0 {
			parts.push(format!("{} · {} × {}", facts.format, facts.width, facts.height));
		}
	}
	parts.join(" · ")
}

/// The title of mermaid diagram `source`: its kind in words (`Sequence
/// diagram`), else `Mermaid diagram`.
pub(super) fn diagram_title(source: &str) -> String {
	let kind = stencil_markdown::mermaid_kind(source);
	let title = match kind {
		"flowchart" | "graph" => stencil_i18n::tr!("files_carly.lightbox_phone.flowchart"),
		"sequenceDiagram" => stencil_i18n::tr!("files_carly.lightbox_phone.sequence_diagram"),
		"classDiagram" | "classDiagram-v2" => {
			stencil_i18n::tr!("files_carly.lightbox_phone.class_diagram")
		},
		"stateDiagram" | "stateDiagram-v2" => {
			stencil_i18n::tr!("files_carly.lightbox_phone.state_diagram")
		},
		"erDiagram" => stencil_i18n::tr!("files_carly.lightbox_phone.entity_relationships"),
		"gantt" => stencil_i18n::tr!("files_carly.lightbox_phone.gantt_chart"),
		"pie" => stencil_i18n::tr!("files_carly.lightbox_phone.pie_chart"),
		"mindmap" => stencil_i18n::tr!("files_carly.lightbox_phone.mind_map"),
		"gitGraph" => stencil_i18n::tr!("files_carly.lightbox_phone.git_graph"),
		"journey" => stencil_i18n::tr!("files_carly.lightbox_phone.user_journey"),
		"timeline" => stencil_i18n::tr!("files_carly.lightbox_phone.timeline"),
		"quadrantChart" => stencil_i18n::tr!("files_carly.lightbox_phone.quadrant_chart"),
		"xychart-beta" => stencil_i18n::tr!("files_carly.lightbox_phone.xy_chart"),
		_ => stencil_i18n::tr!("files_carly.lightbox_phone.mermaid_diagram"),
	};
	title.into_owned()
}

/// The title of model fence `source` in `lang`: the language and what its
/// first comment calls it (`obj · a small house on a grass slab`).
pub(super) fn model_title(lang: &str, source: &str) -> String {
	let named = source.lines().map(str::trim).find_map(|line| {
		let text = line
			.strip_prefix('#')
			.or_else(|| line.strip_prefix("comment "))?
			.trim();
		// VRML's and X3D's headers name the encoding, not the model.
		let header = text.starts_with("VRML") || text.starts_with("X3D");
		(!text.is_empty() && !header).then_some(text)
	});
	match named {
		Some(name) => format!("{lang} · {name}"),
		None => lang.to_owned(),
	}
}

/// Shows the source in place of the drawing (`on`), or the drawing again;
/// a selection tick with `haptic` (a press, not a mermaid source opening
/// there).
pub(super) fn set_source(app: &mut Tern, on: bool, haptic: bool) {
	{
		let Tern { ui, lightbox, .. } = app;
		let Some(lb) = lightbox.open.as_mut() else {
			return;
		};
		let Shown { root, phone, shots, at, fence, .. } = lb;
		let Some(ch) = phone.as_mut() else {
			return;
		};
		let fence = if ch.model {
			fence.as_ref()
		} else {
			shots.get(*at).and_then(|s| s.source.as_ref())
		};
		if ch.source == on || (on && fence.is_none()) {
			return;
		}
		if on
			&& ch.built != Some(*at)
			&& let Some(fence) = fence
		{
			fill_source(ui, ch.code, fence);
			ch.built = Some(*at);
		}
		ch.source = on;
		ui.toggle_class(*root, "source", on);
		if let Some(seg) = ch.seg {
			seg.set_value(ui, if on { "source" } else { "diagram" });
		}
		if let Some((_, src)) = ch.tools {
			ui.set_attr(src, "aria-pressed", if on { "true" } else { "false" });
		}
	}
	if haptic {
		touch::haptic(app, Haptic::Selection);
	}
	app.render();
}

/// Fills `code` with `fence`'s source, one span per line, highlighted as
/// its language in the background.
fn fill_source(ui: &mut Ui<Tern>, code: NodeId, fence: &Fence) {
	ui.clear_children(code);
	let text = fence.text.strip_suffix('\n').unwrap_or(&fence.text);
	let mut lines = Vec::new();
	for (row, line) in text.split('\n').enumerate() {
		if row > 0 {
			ui.append_text(code, &stencil_i18n::tr!("files_carly.lightbox_phone.label"));
		}
		let span = ui.create(Tag::Span);
		ui.append(code, span);
		ui.append_text(span, line);
		lines.push((span, line.to_owned()));
	}
	stencil_highlight::fill(ui, Grammar::Name(fence.lang.clone()), lines);
}

/// The model's Source.
fn toggle_source(app: &mut Tern) {
	let on = app
		.lightbox
		.open
		.as_ref()
		.and_then(|lb| lb.phone.as_ref())
		.is_some_and(|ch| ch.source);
	set_source(app, !on, true);
}

/// Fit or 100%, with a selection tick.
fn zoom(app: &mut Tern, to: Zoom) {
	if let Some(ImageMut { ui, view }) = image(app) {
		view.zoom(ui, to, None);
	}
	touch::haptic(app, Haptic::Selection);
	sync_zooms(app);
}

/// Presses Fit while the picture is fitted and 100% while it shows at
/// 100%.
fn sync_zooms(app: &mut Tern) {
	let Tern { ui, lightbox, .. } = app;
	let Some(lb) = lightbox.open.as_mut() else {
		return;
	};
	let Some(ch) = lb.phone.as_mut() else {
		return;
	};
	let Some((fit, hundred)) = ch.zooms else {
		return;
	};
	let pressed = lb.view.as_ref().map_or((false, false), |v| {
		let fitted = v.fitted();
		(fitted, !fitted && (v.facts().zoom - 100.0).abs() < 0.5)
	});
	if pressed == ch.pressed {
		return;
	}
	ch.pressed = pressed;
	let flag = |on: bool| if on { "true" } else { "false" };
	ui.set_attr(fit, "aria-pressed", flag(pressed.0));
	ui.set_attr(hundred, "aria-pressed", flag(pressed.1));
}

/// The source on show (a model's always), what Copy and Share… take as text.
fn source_text(lb: &Shown) -> Option<String> {
	let ch = lb.phone.as_ref()?;
	if ch.model {
		return lb.fence.as_ref().map(|f| f.text.clone());
	}
	if !ch.source {
		return None;
	}
	lb.shots
		.get(lb.at)
		.and_then(|s| s.source.as_ref())
		.map(|f| f.text.clone())
}

/// Copy: the source when it shows (a model's always), else the picture;
/// the label reads "Copied" a moment.
fn copy(app: &mut Tern) {
	let Some(lb) = app.lightbox.open.as_ref() else {
		return;
	};
	let Some(label) = lb.phone.as_ref().map(|ch| ch.copy) else {
		return;
	};
	match source_text(lb) {
		Some(text) => app.ui.copy(text),
		None => copy_image(app, BLOCK),
	}
	app.ui
		.set_text(label, &stencil_i18n::tr!("files_carly.lightbox_phone.copied"));
	app.ui.after(COPIED_MS, move |app: &mut Tern| {
		if app.ui.contains(label) {
			app.ui
				.set_text(label, &stencil_i18n::tr!("files_carly.lightbox_phone.copy"));
		}
	});
}

/// Writes a picture for the share sheet (off the UI thread).
struct Keep {
	/// Where.
	path:  PathBuf,
	/// Its bytes.
	bytes: Arc<[u8]>,
}

impl Task for Keep {
	type Out = Result<PathBuf, String>;

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		let written = self
			.path
			.parent()
			.map_or(Ok(()), std::fs::create_dir_all)
			.and_then(|()| std::fs::write(&self.path, &self.bytes))
			.map(|()| self.path.clone())
			.map_err(|e| e.to_string());
		out.push(written);
		true
	}
}

/// Share…: the system share sheet, pointing at the button, with the
/// source as text while it shows, else the picture as a file (written to
/// the temporary folder first).
fn share(app: &mut Tern) {
	let waker = EditorHost::waker(app);
	let Some(lb) = app.lightbox.open.as_ref() else {
		return;
	};
	let Some(button) = lb.phone.as_ref().and_then(|ch| ch.share) else {
		return;
	};
	let Some(shot) = lb.shots.get(lb.at) else {
		return;
	};
	let title = shot.name.clone();
	if let Some(text) = source_text(lb) {
		let anchor = app.ui.rect(button);
		let data =
			ShareData { title: Some(title), text: Some(text), urls: Vec::new(), files: Vec::new() };
		app.system.share(data, anchor);
		return;
	}
	let format = lb.view.as_ref().map_or("", |v| v.facts().format);
	let file = share_name(&title, format);
	let bytes = Arc::clone(&shot.bytes);
	let path = crate::session::scratch_dir().join("tern-share").join(file);
	let anchor = app.ui.rect(button);
	let handle = work::spawn(Keep { path, bytes }, waker);
	if let Some(ch) = app.lightbox.open.as_mut().and_then(|lb| lb.phone.as_mut()) {
		ch.sharing = Some((handle, title, anchor));
	}
}

/// A file name for picture `name` in `format` (`PNG`, `SVG`): the name
/// without path separators, its extension added when it lacks one.
fn share_name(name: &str, format: &str) -> String {
	let ext = match format {
		"JPEG" => "jpg",
		"" => "png",
		other => other,
	}
	.to_ascii_lowercase();
	let base: String = name
		.chars()
		.map(|c| {
			if matches!(c, '/' | '\\' | ':') {
				'-'
			} else {
				c
			}
		})
		.collect();
	let base = base.trim();
	let base = if base.is_empty() { "Image" } else { base };
	if base
		.rsplit_once('.')
		.is_some_and(|(_, e)| e.eq_ignore_ascii_case(&ext))
	{
		base.to_owned()
	} else {
		format!("{base}.{ext}")
	}
}

/// A model's Reset: the camera flies home (the turntable stops) with a
/// rigid tap.
fn reset(app: &mut Tern) {
	{
		let Tern { ui, lightbox, .. } = app;
		let Some(lb) = lightbox.open.as_mut() else {
			return;
		};
		if let Some(model) = lb.model.as_ref().and_then(|m| m.model()) {
			model.reset(ui);
		}
		if let Some((spin, _)) = lb.phone.as_ref().and_then(|ch| ch.tools) {
			ui.set_attr(spin, "aria-pressed", "false");
		}
	}
	touch::haptic(app, Haptic::Rigid);
	app.render();
}

/// A model's Spin: the turntable on or off, with a selection tick.
fn spin(app: &mut Tern) {
	{
		let Tern { ui, lightbox, .. } = app;
		let Some(lb) = lightbox.open.as_mut() else {
			return;
		};
		let Some(model) = lb.model.as_ref().and_then(|m| m.model()) else {
			return;
		};
		let on = !model.spinning();
		model.set_spin(ui, on);
		if let Some((spin, _)) = lb.phone.as_ref().and_then(|ch| ch.tools) {
			ui.set_attr(spin, "aria-pressed", if on { "true" } else { "false" });
		}
	}
	touch::haptic(app, Haptic::Selection);
	app.render();
}

/// A finger lands on a fitted picture: it may pull it down.
fn swipe_down(app: &mut Tern, ev: &mut Event) {
	if ev.pointer.kind != PointerType::Touch || ev.button != PointerButton::Primary {
		return;
	}
	let in_frame = app.ui.closest(ev.target, ".tn-lb-frame").is_some();
	let Some(lb) = app.lightbox.open.as_mut() else {
		return;
	};
	let fitted = lb.view.as_ref().is_some_and(ImageView::fitted);
	let Some(ch) = lb.phone.as_mut() else {
		return;
	};
	ch.swipe = None;
	if !in_frame || !fitted || ch.source {
		return;
	}
	let mut velocity = VelocityTracker::default();
	velocity.add(ev.time, f64::from(ev.x), f64::from(ev.y));
	ch.swipe =
		Some(Swipe { start: stencil_math::Vec2::new(ev.x, ev.y), dy: 0.0, active: false, velocity });
}

/// The finger moves: once it goes down more than sideways it pulls the
/// picture 1:1, shrinking it a little as the page fades; the image view
/// sees no more of it. A pan or a turn up lets it go.
fn swipe_move(app: &mut Tern, ev: &mut Event) {
	let Tern { ui, lightbox, .. } = app;
	let Some(lb) = lightbox.open.as_mut() else {
		return;
	};
	let Some(ch) = lb.phone.as_mut() else {
		return;
	};
	let Some(sw) = ch.swipe.as_mut() else {
		return;
	};
	sw.velocity.add(ev.time, f64::from(ev.x), f64::from(ev.y));
	let (dx, dy) = (ev.x - sw.start.x, ev.y - sw.start.y);
	if !sw.active {
		if dy > SLOP && dy > dx.abs() {
			sw.active = true;
			ui.add_class(lb.root, "swiping");
		} else {
			if dx.abs() > SLOP || dy < -SLOP {
				ch.swipe = None;
			}
			return;
		}
	}
	sw.dy = dy.max(0.0);
	let height = ui.box_size(ch.body).h.max(1.0);
	let pulled = (sw.dy / height).min(1.0);
	let scale = 1.0 - 0.15 * pulled;
	ui.style(lb.frame)
		.text(P::Transform, &format!("translateY({:.1}px) scale({scale:.3})", sw.dy));
	ui.style(lb.root).text(
		P::BackgroundColor,
		&format!("rgb(from var(--page) r g b / {:.3})", 1.0 - 0.7 * pulled),
	);
	ev.stop();
}

/// The finger lifts: far enough or flicked, the viewer closes; else the
/// picture settles back.
fn swipe_up(app: &mut Tern, ev: &mut Event) {
	let Some(ch) = app.lightbox.open.as_mut().and_then(|lb| lb.phone.as_mut()) else {
		return;
	};
	let Some(mut sw) = ch.swipe.take() else {
		return;
	};
	if !sw.active {
		return;
	}
	sw.velocity.add(ev.time, f64::from(ev.x), f64::from(ev.y));
	let vy = sw.velocity.velocity(ev.time).y;
	if sw.dy > DISMISS_PX || vy > DISMISS_SPEED {
		// After the release finishes its dispatch through the closing view.
		app.ui.after(0.0, |app: &mut Tern| {
			close(app);
		});
	} else {
		settle(app);
	}
}

/// The press ended without a release (a second finger came for a pinch):
/// the picture settles back.
fn swipe_cancel(app: &mut Tern, _ev: &mut Event) {
	let pulled = app
		.lightbox
		.open
		.as_mut()
		.and_then(|lb| lb.phone.as_mut())
		.and_then(|ch| ch.swipe.take())
		.is_some_and(|sw| sw.active);
	if pulled {
		settle(app);
	}
}

/// Puts a pulled picture back where it rests (CSS eases it there).
fn settle(app: &mut Tern) {
	let Tern { ui, lightbox, .. } = app;
	let Some(lb) = lightbox.open.as_ref() else {
		return;
	};
	ui.style(lb.frame).clear(P::Transform);
	ui.style(lb.root).clear(P::BackgroundColor);
	ui.remove_class(lb.root, "swiping");
}

/// Keeps the chrome in step with the view each frame: the sub-line once its
/// facts land, Fit and 100% pressed as they hold, a light tap when a pinch
/// meets the end of the zoom range, the share sheet once its file is
/// written. True while a share waits.
pub(super) fn tick(app: &mut Tern) -> bool {
	let Some(lb) = app.lightbox.open.as_mut() else {
		return false;
	};
	let Some(ch) = lb.phone.as_mut() else {
		return false;
	};
	let text = if ch.model {
		match lb.model.as_ref().and_then(|m| m.facts()) {
			Some(MediaFacts::Model(f)) if f.vertices > 0 => {
				let drawn = f.primitives();
				if drawn.is_empty() {
					f.vertex_count()
				} else {
					format!("{drawn} · {}", f.vertex_count())
				}
			},
			_ => String::new(),
		}
	} else {
		sub_line(&lb.shots, lb.at, lb.view.as_ref())
	};
	if text != ch.sub_text {
		app.ui.set_text(ch.sub, &text);
		ch.sub_text = text;
	}
	let limit = lb.view.as_mut().is_some_and(ImageView::take_zoom_limit);
	let mut shared = None;
	if let Some((handle, ..)) = &ch.sharing {
		let mut got = None;
		let done = handle.drain(|r| got = Some(r));
		if done || got.is_some() {
			let (_, title, anchor) = ch.sharing.take().expect("checked above");
			shared = got.map(|r| (r, title, anchor));
		}
	}
	let waiting = ch.sharing.is_some();
	sync_zooms(app);
	if limit {
		touch::haptic(app, Haptic::Light);
	}
	match shared {
		Some((Ok(path), title, anchor)) => {
			let data =
				ShareData { title: Some(title), text: None, urls: Vec::new(), files: vec![path] };
			app.system.share(data, anchor);
		},
		Some((Err(why), ..)) => {
			stencil_kit::toast(
				&mut app.ui,
				&stencil_i18n::tr!("files_carly.lightbox_phone.can_t_share_this_image"),
				&why,
			);
		},
		None => {},
	}
	waiting
}

/// The phone's part of the lightbox's `state`.
pub(super) fn state(ch: &Chrome, lb: &Shown) -> Value {
	json!({
		"kind": if ch.model { "model" } else { "picture" },
		"source": ch.source,
		"sub": ch.sub_text,
		"fitted": lb.view.as_ref().map(ImageView::fitted),
		"spinning": lb.model.as_ref().and_then(|m| m.model()).map(|m| m.spinning()),
		"facts": lb.model.as_ref().and_then(|m| m.facts()).map(|f| format!("{f:?}")),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn titles_name_the_diagram_and_the_model() {
		assert_eq!(diagram_title("sequenceDiagram\n  a->>b: hi"), "Sequence diagram");
		assert_eq!(diagram_title("flowchart LR\n a-->b"), "Flowchart");
		assert_eq!(diagram_title("nonsense"), "Mermaid diagram");
		assert_eq!(
			model_title("obj", "# a small house on a grass slab\nv 0 0 0\n"),
			"obj · a small house on a grass slab"
		);
		assert_eq!(
			model_title("wrl", "#VRML V2.0 utf8\n# a little rocket\nShape {}\n"),
			"wrl · a little rocket"
		);
		assert_eq!(model_title("ply", "ply\ncomment an octahedron\n"), "ply · an octahedron");
		assert_eq!(model_title("stl", "solid x\n"), "stl");
	}

	#[test]
	fn shared_pictures_get_a_file_name() {
		assert_eq!(share_name("phone.png", "PNG"), "phone.png");
		assert_eq!(share_name("Sequence diagram", "SVG"), "Sequence diagram.svg");
		assert_eq!(share_name("a/b", "JPEG"), "a-b.jpg");
		assert_eq!(share_name("", ""), "Image.png");
	}
}
