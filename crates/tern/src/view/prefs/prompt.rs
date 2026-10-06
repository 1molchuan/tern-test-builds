//! The native prompt's look (Settings › Terminal › Prompt): the style
//! picker and the shape picker, every option a name over a sample of its
//! prompt drawn by the terminal's own renderer ([`PromptSample`]) from a
//! fixed prompt ([`model::sample`]); the segment designer beside them is
//! [`super::segments`].
//!
//! Styles: every [`PromptStyle`], its sample in the user's segments
//! ([`Settings::prompt_segments`](crate::settings::Settings::prompt_segments))
//! and shape. "Your p10k config" draws whatever the user's `~/.p10k.zsh`
//! does, so it shows Classic's sample. Shapes: every [`PromptShape`], drawn
//! on the chosen style when its segments have backgrounds, else on Classic,
//! with a short bar whose both sides show how the ends and dividers look.
//!
//! Each picker is one Tab stop (its chosen option): ↑↓ (and ←→ among the
//! shapes), Home and End move between options, a click or ⏎/Space picks
//! one; ↑ on the first and ↓ on the last go on to the page's rows around it.
//! The samples lay out again when the sheet changes width and are drawn
//! again when the font size changes; the rows dim while the native prompt
//! is off.

use stencil_kit::{
	focus,
	prefs::{row, stack, switch},
};
use stencil_term::{
	Layout, PromptBar, PromptConfig, PromptStyle, ShellState, Values,
	prompt_bar::{BarLook, model},
};
use stencil_termview::{PromptSample, PromptShape};
use stencil_ui::{Event, Key, NodeId, Ui, css::Property as P, ui};

use super::Tern;
use crate::{profile, settings::prompt_style_label, view::zoom};

/// Font size of the samples (px) at the default font: a little under the
/// grid's, so a prompt's usual width fits the sheet. Like the sheet they
/// scale with the font size ([`zoom::factor`]), drawn by the renderer at
/// that size under a counter-zoom (the grid sizes itself in window px).
pub(super) const FONT: u16 = 11;

/// The mounted pickers.
#[derive(Default)]
pub struct Picker {
	/// The style row (`.pf-row`, dimmed while the native prompt is off).
	row:      Option<NodeId>,
	/// The shape row.
	shapes:   Option<NodeId>,
	/// The collapse switch's row (dimmed for "Your p10k config" too, whose
	/// own setting decides).
	collapse: Option<NodeId>,
	/// Each style's sample, in [`PromptStyle::ALL`] order.
	styles:   Vec<Swatch>,
	/// Each shape's sample, in [`PromptShape::ALL`] order.
	samples:  Vec<Swatch>,
	/// The sheet width the samples were laid out for.
	fitted:   Option<u16>,
	/// The font zoom the samples were mounted at.
	zoom:     f32,
}

/// A sample in its swatch.
pub(super) struct Swatch {
	/// The element it draws in (`.tn-ps-sw`).
	pub sw:     NodeId,
	/// The drawn sample.
	pub sample: PromptSample,
}

impl Swatch {
	/// Mounts `bar` in `shape` into swatch `sw` for font zoom `zoom`: at
	/// [`FONT`] × `zoom` px, its root zoomed by 1 / `zoom` so the grid lays
	/// out in window px under the zoomed sheet.
	pub(super) fn mount(
		ui: &mut Ui<Tern>,
		sw: NodeId,
		bar: PromptBar,
		shape: PromptShape,
		zoom: f32,
	) -> Self {
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "a small positive font size"
		)]
		let font = (f32::from(FONT) * zoom).round().max(1.0) as u16;
		let mut sample = PromptSample::mount(ui, sw, bar, font, profile::GRID.line_height);
		sample.set_shape(ui, shape);
		if let Some(&root) = ui.children(sw).last() {
			ui.style(root).set(P::Zoom, 1.0 / zoom);
		}
		Self { sw, sample }
	}

	/// Draws `bar` instead, in `shape`, mounted afresh at font zoom `zoom`.
	pub(super) fn remount(
		&mut self,
		ui: &mut Ui<Tern>,
		bar: PromptBar,
		shape: PromptShape,
		zoom: f32,
	) {
		ui.clear_children(self.sw);
		*self = Self::mount(ui, self.sw, bar, shape, zoom);
	}
}

/// The style a sample draws `style` as: "Your p10k config" has no look of
/// its own here, so Classic's.
const fn drawn(style: PromptStyle) -> PromptStyle {
	match style {
		PromptStyle::Imported => PromptStyle::Classic,
		style => style,
	}
}

/// `style`'s sample bar in the user's segments `layout` (none for "Your
/// p10k config", whose own configuration picks them).
fn style_bar(style: PromptStyle, layout: Option<&Layout>) -> PromptBar {
	let layout = layout.filter(|_| style != PromptStyle::Imported).cloned();
	let (state, values) = model::sample();
	render(&PromptConfig { style: drawn(style), layout, ..PromptConfig::default() }, &state, &values)
}

/// `config`'s bar for `state` and `values`, in the values' directory.
pub(super) fn render(config: &PromptConfig, state: &ShellState, values: &Values) -> PromptBar {
	config.render(state, values, &values.cwd)
}

/// Whether `style` draws segment backgrounds, which the prompt shape
/// shapes.
pub(super) fn shaped(style: PromptStyle) -> bool {
	let (state, values) = model::sample();
	let config = PromptConfig { style: drawn(style), ..PromptConfig::default() };
	matches!(render(&config, &state, &values).look, BarLook::Shaped(_))
}

/// The shape samples' bar: `style` when it draws backgrounds, else Classic,
/// with the OS, a short directory and the branch on the left and the status
/// and the time on the right, short enough for both sides to show.
fn shape_bar(style: PromptStyle) -> PromptBar {
	let style = if shaped(style) {
		drawn(style)
	} else {
		PromptStyle::Classic
	};
	let names = |list: &[&str]| list.iter().map(|&e| e.to_owned()).collect();
	let layout =
		Layout { left: names(&["os_icon", "dir", "vcs"]), right: names(&["status", "time"]) };
	let (state, mut values) = model::sample();
	let dir = &mut values.core.dir;
	dir.parts.truncate(1);
	dir.anchors.clear();
	dir.repo = None;
	if let Some(vcs) = &mut values.core.vcs {
		*vcs = model::Vcs {
			branch: vcs.branch.clone(),
			commit: vcs.commit.clone(),
			..Default::default()
		};
	}
	let config = PromptConfig { style, layout: Some(layout), ..PromptConfig::default() };
	render(&config, &state, &values)
}

/// Builds the style and shape rows into section `sec`.
pub fn build(app: &mut Tern, sec: NodeId) {
	build_styles(app, sec);
	build_shapes(app, sec);
	let ctl = switch(
		app,
		sec,
		"Collapse past prompts",
		"Earlier prompts shrink to their prompt character, like powerlevel10k's transient prompt. \
		 Off keeps a dim copy of each bar.",
		|s| s.prompt_collapse,
		|s, v| s.prompt_collapse = v,
	);
	app.prefs.prompt.collapse = app.ui.parent(ctl);
	sync(app);
}

/// The style row.
fn build_styles(app: &mut Tern, sec: NodeId) {
	const HINT: &str = "Your p10k config takes over only where zsh runs powerlevel10k; the others \
	                    work in zsh, bash, fish and PowerShell, with nothing to install. Running \
	                    shells switch at once unless the new prompt is wider; new blocks always \
	                    start in it.";
	let ctl = row(app, sec, "Prompt style", HINT);
	stack(app, ctl);
	let settings = &app.session.settings;
	let (chosen, shape, layout) =
		(settings.prompt_style, settings.prompt_shape, settings.prompt_segments.clone());
	let zoom = zoom::factor(app);
	let ui = &mut app.ui;
	let holder = ui.parent(ctl);
	if let Some(holder) = holder {
		// Search finds the styles by name too.
		let names = PromptStyle::ALL.map(prompt_style_label).join(" ");
		ui.set_attr(holder, "data-q", format!("prompt style {HINT} {names}").to_lowercase());
	}
	let list = ui!(ui, ctl =>
		<div class="tn-ps" role="radiogroup" aria-label="Prompt style" on:keydown={style_key}/>
	)
	.root;
	let mut styles = Vec::with_capacity(PromptStyle::ALL.len());
	for style in PromptStyle::ALL {
		let on = style == chosen;
		let label = prompt_style_label(style);
		let r = ui!(ui, list =>
			<button class="tn-ps-o" class:on={on} role="radio" aria-checked={on.to_string()}
				aria-label={label} data-style={style.name()}
				on:click={move |app: &mut Tern, _| pick_style(app, style)}>
				<span ref=head class="tn-ps-h"><span class="nm">{label}</span></span>
				<span ref=sw class="tn-ps-sw"/>
			</button>
		);
		if style == PromptStyle::Imported {
			ui!(ui, r.head => <span class="cap">"as your ~/.p10k.zsh draws it"</span>);
		}
		ui!(ui, r.head => <i:check/>);
		styles.push(Swatch::mount(ui, r.sw, style_bar(style, layout.as_ref()), shape, zoom));
	}
	// One Tab stop: the chosen style.
	focus::rove(ui, list);
	app.prefs.prompt = Picker { row: holder, styles, zoom, ..Picker::default() };
}

/// The shape row.
fn build_shapes(app: &mut Tern, sec: NodeId) {
	const HINT: &str = "How Classic, Rainbow and Agnoster draw their segments' backgrounds: the \
	                    ends of the bar and the dividers between segments. Applies at once.";
	let ctl = row(app, sec, "Prompt shape", HINT);
	stack(app, ctl);
	let settings = &app.session.settings;
	let (chosen, style) = (settings.prompt_shape, settings.prompt_style);
	let zoom = zoom::factor(app);
	let ui = &mut app.ui;
	let holder = ui.parent(ctl);
	if let Some(holder) = holder {
		let names = PromptShape::ALL.map(PromptShape::title).join(" ");
		ui.set_attr(holder, "data-q", format!("prompt shape {HINT} {names}").to_lowercase());
	}
	let list = ui!(ui, ctl =>
		<div class="tn-ps tn-psh" role="radiogroup" aria-label="Prompt shape" on:keydown={shape_key}/>
	)
	.root;
	let bar = shape_bar(style);
	let mut samples = Vec::with_capacity(PromptShape::ALL.len());
	for shape in PromptShape::ALL {
		let on = shape == chosen;
		let label = shape.title();
		let r = ui!(ui, list =>
			<button class="tn-ps-o" class:on={on} role="radio" aria-checked={on.to_string()}
				aria-label={label} data-shape={shape.name()}
				on:click={move |app: &mut Tern, _| pick_shape(app, shape)}>
				<span class="tn-ps-h"><span class="nm">{label}</span><i:check/></span>
				<span ref=sw class="tn-ps-sw"/>
			</button>
		);
		samples.push(Swatch::mount(ui, r.sw, bar.clone(), shape, zoom));
	}
	focus::rove(ui, list);
	let picker = &mut app.prefs.prompt;
	picker.shapes = holder;
	picker.samples = samples;
}

/// Lays the samples out for the sheet's width, draws them again at a new
/// font size, and dims the rows while the native prompt is off.
pub fn sync(app: &mut Tern) {
	let zoom = zoom::factor(app);
	let settings = &app.session.settings;
	let off = !settings.native_prompt;
	let (style, shape, layout) =
		(settings.prompt_style, settings.prompt_shape, settings.prompt_segments.clone());
	let picker = &mut app.prefs.prompt;
	let ui = &mut app.ui;
	for row in [picker.row, picker.shapes].into_iter().flatten() {
		ui.toggle_class(row, "off", off);
	}
	if let Some(row) = picker.collapse {
		ui.toggle_class(row, "off", off || style == PromptStyle::Imported);
	}
	if picker.row.is_none() {
		return;
	}
	if (picker.zoom - zoom).abs() > f32::EPSILON {
		// The font size changed under the open sheet: draw the samples at the new
		// size.
		for (swatch, each) in picker.styles.iter_mut().zip(PromptStyle::ALL) {
			swatch.remount(ui, style_bar(each, layout.as_ref()), shape, zoom);
		}
		let bar = shape_bar(style);
		for (swatch, each) in picker.samples.iter_mut().zip(PromptShape::ALL) {
			swatch.remount(ui, bar.clone(), each, zoom);
		}
		picker.zoom = zoom;
		picker.fitted = None;
	}
	if picker.fitted.is_some() && picker.fitted == app.prefs.width {
		return;
	}
	// One layout for every sample: fitting one doesn't resize the others.
	ui.flush();
	let mut laid = true;
	for swatch in picker.styles.iter_mut().chain(&mut picker.samples) {
		laid &= swatch.sample.fit(ui);
	}
	if laid {
		picker.fitted = app.prefs.width;
	}
}

/// The user's segments changed (the designer): the style samples draw them.
pub(super) fn relayout(app: &mut Tern) {
	let settings = &app.session.settings;
	let layout = settings.prompt_segments.clone();
	let picker = &mut app.prefs.prompt;
	for (swatch, style) in picker.styles.iter_mut().zip(PromptStyle::ALL) {
		swatch
			.sample
			.set_bar(&mut app.ui, style_bar(style, layout.as_ref()));
	}
	picker.fitted = None;
}

/// Uses `style` for the prompt; the options update in place, so the list
/// keeps its scroll and focus. The shape samples and the designer follow
/// it.
fn pick_style(app: &mut Tern, style: PromptStyle) {
	app.session.set_prompt_style(style);
	super::seen(app);
	mark(app, app.prefs.prompt.row, |i| PromptStyle::ALL.get(i) == Some(&style));
	let bar = shape_bar(style);
	let picker = &mut app.prefs.prompt;
	for swatch in &mut picker.samples {
		swatch.sample.set_bar(&mut app.ui, bar.clone());
	}
	picker.fitted = None;
	super::segments::restyle(app);
	app.render();
}

/// Draws segment backgrounds in `shape`: every sample on the page and
/// every bar on screen take it at once.
fn pick_shape(app: &mut Tern, shape: PromptShape) {
	app.session.set_prompt_shape(shape);
	super::seen(app);
	mark(app, app.prefs.prompt.shapes, |i| PromptShape::ALL.get(i) == Some(&shape));
	// The shapes' own samples keep their shapes.
	let picker = &mut app.prefs.prompt;
	for swatch in &mut picker.styles {
		swatch.sample.set_shape(&mut app.ui, shape);
	}
	picker.fitted = None;
	super::segments::reshape(app, shape);
	app.render();
}

/// Checks the options of the picker in `row` for which `on(index)` holds.
fn mark(app: &mut Tern, row: Option<NodeId>, on: impl Fn(usize) -> bool) {
	for (i, option) in options(app, row).into_iter().enumerate() {
		app.ui.toggle_class(option, "on", on(i));
		app.ui.set_attr(option, "aria-checked", on(i).to_string());
	}
}

/// The option elements of the picker in `row`, in order.
fn options(app: &Tern, row: Option<NodeId>) -> Vec<NodeId> {
	let Some(row) = row else {
		return Vec::new();
	};
	let ui = &app.ui;
	ui.children(row)
		.iter()
		.filter(|&&n| ui.has_class(n, "pf-ctl"))
		.flat_map(|&ctl| ui.children(ctl).to_vec())
		.filter(|&n| ui.has_class(n, "tn-ps"))
		.flat_map(|list| ui.children(list).to_vec())
		.collect()
}

/// The style list's keys ([`keydown`]).
fn style_key(app: &mut Tern, ev: &mut Event) {
	let row = app.prefs.prompt.row;
	keydown(app, ev, row, false, |app, at| {
		if let Some(&style) = PromptStyle::ALL.get(at) {
			pick_style(app, style);
		}
	});
}

/// The shape list's keys ([`keydown`]; ←→ move too).
fn shape_key(app: &mut Tern, ev: &mut Event) {
	let row = app.prefs.prompt.shapes;
	keydown(app, ev, row, true, |app, at| {
		if let Some(&shape) = PromptShape::ALL.get(at) {
			pick_shape(app, shape);
		}
	});
}

/// ↑↓ (and ←→ when `across`) Home End move between the options of the
/// picker in `row` (the focused one is the list's Tab stop); ⏎ and Space
/// `pick` it. ↑ on the first and ↓ on the last go on to the page's rows
/// around the list.
fn keydown(
	app: &mut Tern,
	ev: &mut Event,
	row: Option<NodeId>,
	across: bool,
	pick: impl FnOnce(&mut Tern, usize),
) {
	if ev.mods.meta || ev.mods.ctrl || ev.mods.alt {
		return;
	}
	let options = options(app, row);
	let Some(at) = app
		.ui
		.focused()
		.and_then(|f| options.iter().position(|&o| o == f))
	else {
		return;
	};
	let to = match ev.key {
		Some(Key::Up) => at.checked_sub(1),
		Some(Key::Down) => Some(at + 1),
		Some(Key::Left) if across => Some(at.saturating_sub(1)),
		Some(Key::Right) if across => Some((at + 1).min(options.len().saturating_sub(1))),
		Some(Key::Home) => Some(0),
		Some(Key::End) => options.len().checked_sub(1),
		Some(Key::Enter | Key::Space) => {
			ev.prevent();
			ev.stop();
			pick(app, at);
			return;
		},
		_ => return,
	};
	let next = to.and_then(|i| options.get(i)).copied();
	if next.is_none() && matches!(ev.key, Some(Key::Up | Key::Down)) {
		return;
	}
	ev.prevent();
	ev.stop();
	if let Some(next) = next {
		if let Some(list) = app.ui.parent(next) {
			focus::rove_to(&mut app.ui, list, next);
		}
		focus::focus(&mut app.ui, next);
	}
}
