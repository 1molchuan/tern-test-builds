//! The native prompt's design (Settings › Terminal › Prompt): the preset it
//! starts from, then a picker per part (colors, fill, shape, frame, line end,
//! gap, prompt character, separators, git, directory, icons, clock; see
//! [`Part`]), the blank-line and collapse switches, and the segment designer
//! ([`super::segments`]).
//!
//! Every option is a name over a sample drawn by the terminal's own
//! renderer ([`PromptSample`]) from a fixed prompt ([`model::sample`]): a
//! preset as it comes, a part's option as the current design with that
//! option (on a few segments that show the part; a part that only applies
//! with blocks, text or a frame is sampled with them). The preset's own
//! choice of each part says "preset"; the chosen preset says "Custom" while
//! parts differ from it, with "Reset to <preset>" beside it. "Your p10k
//! config" draws whatever the user's `~/.p10k.zsh` does: it shows Classic's
//! sample and every part dims, as do parts that do nothing in the current
//! design (the shape with text fill, separators with blocks, the line end
//! without a frame).
//!
//! Picking a preset clears every part ([`Session::set_prompt_style`]);
//! picking an option stores it over the preset (`None` when it is the
//! preset's own, [`Pick::apply`]). Either applies at once to every
//! terminal. Hovering or keyboard-focusing an option previews it on every
//! terminal ([`Session::preview_prompt`]; sent ~60 ms after the pointer
//! settles, so a sweep across a list sends one); leaving the list, tabbing
//! out of it, Esc or closing Settings ends the preview.
//!
//! Each list is one Tab stop (its chosen option): ↑↓ ←→ Home End move
//! between options, ⏎ or Space picks one; ↑ on the first and ↓ on the last
//! go on to the page's rows around it. Each sample lays out once its
//! element is laid out, again whenever that element changes size (the
//! sheet's width, a row the search shows; its size observer, [`resized`])
//! or draws another bar; a new font size or theme rebuilds the page.
//!
//! [`Session::set_prompt_style`]: crate::session::Session::set_prompt_style
//! [`Session::preview_prompt`]: crate::session::Session::preview_prompt

use stencil_kit::{
	focus,
	prefs::{self as kit, row, stack, switch},
};
use stencil_term::{
	Layout, PromptBar, PromptConfig, PromptStyle, ShellState, Values,
	prompt_bar::{
		design::{Fill, Frame, Parts, PromptChar, TermColors},
		model,
	},
};
use stencil_termview::PromptSample;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, Key, NodeId, Ui, css::Property as P, gfx::Size, ui};

use super::Tern;
use crate::{
	settings::{
		Settings, localized_prompt_style_label,
		prompt::{Part, Pick, with},
	},
	view::zoom,
};

/// Font size of the samples (px) at the default font: a little under the
/// grid's, so a prompt's usual width fits the sheet. Like the sheet they
/// scale with the font size ([`zoom::factor`]), drawn by the renderer at
/// that size under a counter-zoom (the grid sizes itself in window px).
pub(super) const FONT: u16 = 11;

/// The samples' row height as a multiple of [`FONT`]: a terminal row's
/// look (monospace faces' own line height is about 1.2 em), at a size of
/// their own like the font's.
const LINE_HEIGHT: f32 = 1.2;

/// How long the pointer rests on an option before every pane previews it
/// (ms): a sweep across a list sends one preview, not one per option.
const PREVIEW_DELAY: f64 = 60.0;

/// The mounted pickers.
#[derive(Default)]
pub struct Picker {
	/// The preset row (`.pf-row`).
	presets:  Option<NodeId>,
	/// The preset row's state line: "Custom" and the reset button.
	state:    Option<NodeId>,
	/// Each preset's option and sample, in [`PromptStyle::ALL`] order.
	styles:   Vec<(NodeId, Swatch)>,
	/// Each part's picker.
	parts:    Vec<PartRow>,
	/// The rows of the switches (blank line, collapse) and the prompt
	/// character's own field, dimmed with the rest.
	switches: Vec<NodeId>,
	/// The prompt character's own field.
	own_char: Option<NodeId>,
	/// The font zoom the samples were mounted at.
	zoom:     f32,
	/// The background the samples were drawn for (palettes have a light and
	/// a dark variant; the Tern palette tints from the colors).
	dark:     Look,
}

/// A part's picker.
struct PartRow {
	/// The part.
	part:    Part,
	/// Its row (`.pf-row`, dimmed when the part does nothing).
	row:     NodeId,
	/// Its options: the pick, the option element and its sample.
	options: Vec<(Pick, NodeId, Swatch)>,
}

/// What the pickers preview on every terminal while an option is hovered or
/// focused; kept outside [`Picker`] so a rebuilt page keeps it.
#[derive(Default)]
pub struct Preview {
	/// The previewed design, if an option is hovered or focused.
	want:  Option<PromptConfig>,
	/// The design the panes were last told to preview (`None`: none, they
	/// show the saved one).
	sent:  Option<PromptConfig>,
	/// The pending send of `want` ([`PREVIEW_DELAY`]).
	timer: Option<stencil_ui::TimerId>,
}

/// A sample in its swatch.
pub(super) struct Swatch {
	/// The element it draws in (`.tn-ps-sw`).
	pub sw:     NodeId,
	/// The drawn sample.
	pub sample: PromptSample,
}

impl Swatch {
	/// Mounts `bar` into swatch `sw` for font zoom `zoom`: at [`FONT`] ×
	/// `zoom` px, its root zoomed by 1 / `zoom` so the grid lays out in
	/// window px under the zoomed sheet. `resized` lays it out as its
	/// element is laid out and changes size (its size observer).
	pub(super) fn mount(
		ui: &mut Ui<Tern>,
		sw: NodeId,
		bar: PromptBar,
		zoom: f32,
		resized: fn(&mut Tern, NodeId, Size),
	) -> Self {
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "a small positive font size"
		)]
		let font = (f32::from(FONT) * zoom).round().max(1.0) as u16;
		let sample = PromptSample::mount(ui, sw, bar, font, LINE_HEIGHT);
		if let Some(&root) = ui.children(sw).last() {
			ui.style(root).set(P::Zoom, 1.0 / zoom);
		}
		ui.observe_size(sample.el(), resized);
		Self { sw, sample }
	}

	/// Draws `bar` instead, mounted afresh at font zoom `zoom` and observed
	/// by `resized` ([`Swatch::mount`]).
	pub(super) fn remount(
		&mut self,
		ui: &mut Ui<Tern>,
		bar: PromptBar,
		zoom: f32,
		resized: fn(&mut Tern, NodeId, Size),
	) {
		ui.clear_children(self.sw);
		*self = Self::mount(ui, self.sw, bar, zoom, resized);
	}
}

// ------------------------------------------------------------- samples

/// `config`'s bar for `state` and `values`, in the values' directory, on
/// the terminal's background `look` (dark or not, and its colors, which
/// the Tern palette tints its blocks from).
pub(super) fn render(
	config: &PromptConfig,
	state: &ShellState,
	values: &Values,
	look: Look,
) -> PromptBar {
	config.render_on(state, values, &values.cwd, look.dark, Some(look.colors))
}

/// The terminals' background the samples draw on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Look {
	/// The background is dark (palettes draw their dark variant).
	pub dark:   bool,
	/// The terminals' colors.
	pub colors: TermColors,
}

/// The background the window's terminals draw on now.
pub(super) fn look(app: &Tern) -> Look {
	let theme = app.session.colors();
	let mut ansi = [[0; 3]; 16];
	for (color, rgb) in ansi.iter_mut().zip(&theme.palette) {
		*color = rgb.0;
	}
	let colors = TermColors { fg: theme.foreground.0, bg: theme.background.0, ansi };
	Look { dark: app.dark_slot(), colors }
}

/// The design the samples start from: "Your p10k config" has no look of its
/// own here, so Classic's with the user's parts.
fn drawn(config: &PromptConfig) -> PromptConfig {
	match config.style {
		PromptStyle::Imported => PromptConfig { style: PromptStyle::Classic, ..config.clone() },
		_ => config.clone(),
	}
}

/// Preset `style`'s sample: the preset as it comes (picking it clears the
/// parts), past bars collapsing or not as the user has it.
fn preset_bar(style: PromptStyle, collapse: bool, dark: Look) -> PromptBar {
	let config = drawn(&PromptConfig { style, parts: Parts { collapse, ..Parts::default() } });
	let (state, values) = model::sample();
	render(&config, &state, &values, dark)
}

/// The segments a part's samples show: a few that show what it changes.
fn sample_layout(part: Part) -> Layout {
	let names = |list: &[&str]| list.iter().map(|&e| e.to_owned()).collect();
	let (left, right): (&[&str], &[&str]) = match part {
		Part::Git => (&["vcs"], &[]),
		Part::Dir => (&["dir"], &[]),
		Part::Clock => (&["dir"], &["time"]),
		Part::Char => (&["dir"], &[]),
		Part::Separator => (&["dir", "vcs", "node_version"], &["command_execution_time", "time"]),
		Part::Frame | Part::LineEnd | Part::Gap => (&["os_icon", "dir"], &["time"]),
		Part::Palette | Part::Fill | Part::Shape | Part::Icons => (&["os_icon", "dir", "vcs"], &[]),
	};
	Layout { left: names(left), right: names(right) }
}

/// `pick`'s sample: the current design `config` with the pick, on the
/// part's segments; a part that only shows with blocks, text or a frame is
/// sampled with them.
fn pick_bar(config: &PromptConfig, pick: &Pick, dark: Look) -> PromptBar {
	let mut config = drawn(&with(config, pick));
	let part = pick.part();
	match part {
		Part::Shape => config.parts.fill = Some(Fill::Blocks),
		Part::Separator => config.parts.fill = Some(Fill::Text),
		Part::LineEnd | Part::Gap if config.resolve().frame == Frame::None => {
			config.parts.frame = Some(Frame::Rounded);
		},
		_ => {},
	}
	config.parts.layout = Some(sample_layout(part));
	let (mut state, mut values) = model::sample();
	if part == Part::Char {
		// The character as it usually is, after a command that went well.
		state.status = 0;
		state.pipestatus.clear();
	}
	// A short directory leaves room for the part to show.
	if part != Part::Dir
		&& let Some(dir) = &mut values.core.dir
	{
		dir.parts.truncate(1);
		dir.anchors.clear();
		dir.repo = None;
	}
	render(&config, &state, &values, dark)
}

// ------------------------------------------------------------- building

/// Builds the preset and part rows and the blank-line switch into section
/// `sec` (the segment designer and [`build_collapse`] go after them).
pub fn build(app: &mut Tern, sec: NodeId) {
	let (zoom, dark) = (zoom::factor(app), look(app));
	app.prefs.prompt = Picker { zoom, dark, ..Picker::default() };
	build_presets(app, sec);
	for part in Part::ALL {
		build_part(app, sec, part);
		if part == Part::Char {
			build_own_char(app);
		}
	}
	let spaced = switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.prompt.blank_line"),
		&stencil_i18n::tr!("prefs.prompt.a_blank_line_above_each_prompt_between"),
		|s| s.prompt_config().resolve().spaced,
		set_spaced,
	);
	if let Some(row) = app.ui.parent(spaced) {
		app.prefs.prompt.switches.push(row);
	}
}

/// Builds the collapse switch into section `sec`, last in the section, and
/// shows the saved design on the page.
pub fn build_collapse(app: &mut Tern, sec: NodeId) {
	let collapse = switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.prompt.collapse_past_prompts"),
		&stencil_i18n::tr!("prefs.prompt.earlier_prompts_shrink_to_their_prompt_character"),
		|s| s.prompt_parts.collapse,
		|s, v| s.prompt_parts.collapse = v,
	);
	if let Some(row) = app.ui.parent(collapse) {
		app.prefs.prompt.switches.push(row);
	}
	// The samples were just drawn with the saved design.
	mark(app);
}

/// Stores the blank-line switch over the preset (`None` when it is the
/// preset's).
fn set_spaced(settings: &mut Settings, on: bool) {
	let preset = settings.prompt_style.parts();
	settings.prompt_parts.spaced = (on != preset.spaced).then_some(on);
}

/// The preset row: every [`PromptStyle`] as it comes.
fn build_presets(app: &mut Tern, sec: NodeId) {
	let hint = stencil_i18n::tr!("prefs.prompt.hint");
	let ctl = row(app, sec, &stencil_i18n::tr!("prefs.prompt.start_from"), &hint);
	stack(app, ctl);
	let settings = &app.session.settings;
	let (chosen, collapse) = (settings.prompt_style, settings.prompt_parts.collapse);
	let Picker { zoom, dark, .. } = app.prefs.prompt;
	let ui = &mut app.ui;
	let holder = ui.parent(ctl);
	if let Some(holder) = holder {
		// Search finds the presets by name too.
		let names = PromptStyle::ALL.map(localized_prompt_style_label).join(" ");
		let q = format!("prompt preset style {hint} {names}").to_lowercase();
		ui.set_attr(holder, "data-q", q);
	}
	let state = ui!(ui, ctl => <div class="tn-pp-state"/>).root;
	let list = ui!(ui, ctl =>
		<div class="tn-ps" role="radiogroup" aria-label={stencil_i18n::tr!("prefs.prompt.start_from")} on:keydown={key}
			on:pointerleave={leave} on:focusout={focus_out}/>
	)
	.root;
	let mut styles = Vec::with_capacity(PromptStyle::ALL.len());
	for style in PromptStyle::ALL {
		let on = style == chosen;
		let label = localized_prompt_style_label(style);
		let r = ui!(ui, list =>
			<button class="tn-ps-o" class:on={on} role="radio" aria-checked={on.to_string()}
				aria-label={label.clone()} data-style={style.name()}
				on:pointerenter={move |app: &mut Tern, _| hover_preset(app, style, false)}
				on:focus={move |app: &mut Tern, _| hover_preset(app, style, true)}
				on:click={move |app: &mut Tern, _| pick_preset(app, style)}>
				<span ref=head class="tn-ps-h"><span class="nm">{label}</span></span>
				<span ref=sw class="tn-ps-sw"/>
			</button>
		);
		if style == PromptStyle::Imported {
			ui!(ui, r.head => <span class="cap">{stencil_i18n::tr!("prefs.prompt.as_your_p10k_zsh_draws_it")}</span>);
		}
		ui!(ui, r.head => <span class="tag">{stencil_i18n::tr!("prefs.prompt.custom")}</span>);
		ui!(ui, r.head => <i:check/>);
		let swatch = Swatch::mount(ui, r.sw, preset_bar(style, collapse, dark), zoom, resized);
		styles.push((r.root, swatch));
	}
	// One Tab stop: the chosen preset.
	focus::rove(ui, list);
	let picker = &mut app.prefs.prompt;
	picker.presets = holder;
	picker.state = Some(state);
	picker.styles = styles;
}

/// `part`'s row.
fn build_part(app: &mut Tern, sec: NodeId, part: Part) {
	let title = part.localized_title();
	let hint = part.localized_hint();
	let ctl = row(app, sec, &title, &hint);
	stack(app, ctl);
	let config = app.session.settings.prompt_config();
	let design = config.resolve();
	let Picker { zoom, dark, .. } = app.prefs.prompt;
	let picks: Vec<Pick> = part
		.picks(&design)
		.into_iter()
		// The user's own prompt character is its field, not an option.
		.filter(|p| !matches!(p, Pick::Char(PromptChar::Custom(_))))
		.collect();
	let ui = &mut app.ui;
	let holder = ui.parent(ctl);
	if let Some(holder) = holder {
		let names: Vec<_> = picks.iter().map(Pick::title).collect();
		let q = format!("prompt {title} {hint} {}", names.join(" "));
		ui.set_attr(holder, "data-q", q.to_lowercase());
		ui.set_attr(holder, "data-part", part.name());
	}
	let list = ui!(ui, ctl =>
		<div class="tn-ps tn-psh" role="radiogroup" aria-label={title} data-part={part.name()}
			on:keydown={key} on:pointerleave={leave} on:focusout={focus_out}/>
	)
	.root;
	let mut options = Vec::with_capacity(picks.len());
	for pick in picks {
		let label = pick.title();
		let (hover, focus, click) = (pick.clone(), pick.clone(), pick.clone());
		let r = ui!(ui, list =>
			<button class="tn-ps-o" role="radio" aria-checked="false" aria-label={label.to_string()}
				data-pick={pick.name()}
				on:pointerenter={move |app: &mut Tern, _| hover_pick(app, &hover, false)}
				on:focus={move |app: &mut Tern, _| hover_pick(app, &focus, true)}
				on:click={move |app: &mut Tern, _| pick_part(app, &click)}>
				<span class="tn-ps-h">
					<span class="nm">{label.as_ref()}</span><span class="own">"preset"</span><i:check/>
				</span>
				<span ref=sw class="tn-ps-sw"/>
			</button>
		);
		let swatch = Swatch::mount(ui, r.sw, pick_bar(&config, &pick, dark), zoom, resized);
		options.push((pick, r.root, swatch));
	}
	if let Some(row) = holder {
		app.prefs.prompt.parts.push(PartRow { part, row, options });
	}
}

/// The prompt character's own field, under its options: one or two
/// columns, used as soon as it is valid.
fn build_own_char(app: &mut Tern) {
	let Some(list) = app.prefs.prompt.parts.last().and_then(|r| {
		app.ui
			.children(r.row)
			.iter()
			.copied()
			.find(|&n| app.ui.has_class(n, "pf-ctl"))
	}) else {
		return;
	};
	let own = match app.session.settings.prompt_config().resolve().char {
		PromptChar::Custom(text) => text,
		_ => String::new(),
	};
	let ui = &mut app.ui;
	let r = ui!(ui, list =>
		<label class="tn-pp-own">
			<span class="t">{stencil_i18n::tr!("prefs.prompt.your_own")}</span>
			<input ref=input class="pf-in mono" placeholder={stencil_i18n::tr!("prefs.prompt.one_or_two_columns")} autocomplete="off"
				spellcheck="false" aria-label={stencil_i18n::tr!("prefs.prompt.your_own_prompt_character")} on:input={own_char}/>
			<span class="err">{stencil_i18n::tr!("prefs.prompt.use_one_or_two_columns_such_as")}</span>
		</label>
	);
	ui.set_input_value(r.input, &own);
	app.prefs.prompt.own_char = Some(r.root);
}

// ------------------------------------------------------------- state

/// Shows the saved design everywhere on the page ([`mark`]) and redraws
/// every part's samples with it.
fn refresh(app: &mut Tern) {
	mark(app);
	let config = app.session.settings.prompt_config();
	let Picker { dark, .. } = app.prefs.prompt;
	let ui = &mut app.ui;
	for row in &mut app.prefs.prompt.parts {
		for (pick, _, swatch) in &mut row.options {
			swatch.sample.set_bar(ui, pick_bar(&config, pick, dark));
		}
	}
}

/// Shows the saved design everywhere on the page but in the samples:
/// checks each list's chosen option, marks the preset's own choices, dims
/// what does nothing, and sets the "Custom" marker and reset button.
fn mark(app: &mut Tern) {
	let settings = &app.session.settings;
	let config = settings.prompt_config();
	let design = config.resolve();
	let preset = drawn(&PromptConfig { style: config.style, parts: Parts::default() }).resolve();
	let imported = config.style == PromptStyle::Imported;
	let off = !settings.native_prompt;
	let custom = !config.parts.is_preset();
	let label = localized_prompt_style_label(config.style);
	let ui = &mut app.ui;
	let picker = &mut app.prefs.prompt;
	if let Some(row) = picker.presets {
		ui.toggle_class(row, "off", off);
	}
	for (i, (option, _)) in picker.styles.iter().enumerate() {
		let on = PromptStyle::ALL.get(i) == Some(&config.style);
		ui.toggle_class(*option, "on", on);
		ui.toggle_class(*option, "custom", on && custom && !imported);
		ui.set_attr(*option, "aria-checked", on.to_string());
	}
	if let Some(state) = picker.state {
		ui.clear_children(state);
		if custom && !imported {
			let reset = stencil_i18n::tr!(
				"prefs.prompt.reset_to_label",
				label = stencil_i18n::Arg::display(&(label))
			);
			ui!(ui, state =>
				<span class="cap">{stencil_i18n::tr!("prefs.prompt.your_parts_over_label", label = stencil_i18n::Arg::display(&(label)))}</span>
			);
			ui!(ui, state =>
				<button class="btn sm" title={reset.clone()} on:click={reset_parts}><i:undo/>{reset}</button>
			);
		}
	}
	for row in &picker.parts {
		let part = row.part;
		ui.toggle_class(row.row, "off", off || imported || !part.applies(&design));
		let current = part.current(&design);
		let own = part.current(&preset);
		for (pick, option, _) in &row.options {
			let on = *pick == current;
			ui.toggle_class(*option, "on", on);
			ui.toggle_class(*option, "pre", *pick == own);
			ui.set_attr(*option, "aria-checked", on.to_string());
		}
		if let Some(list) = row
			.options
			.first()
			.and_then(|(_, option, _)| ui.parent(*option))
		{
			focus::rove(ui, list);
		}
	}
	for &row in &picker.switches {
		ui.toggle_class(row, "off", off || imported);
	}
	if let Some(own) = picker.own_char {
		ui.toggle_class(own, "on", matches!(design.char, PromptChar::Custom(_)));
	}
}

/// A new font size or theme rebuilds the page: every sample draws at the
/// new size, in the palettes' variant for the new background.
pub fn sync(app: &mut Tern) {
	let (zoom, dark) = (zoom::factor(app), look(app));
	let picker = &app.prefs.prompt;
	if picker.presets.is_some() && ((picker.zoom - zoom).abs() > f32::EPSILON || picker.dark != dark)
	{
		kit::refresh(app);
	}
}

/// Sample element `el` was laid out at a new size, or draws another bar
/// (its size observer, [`Swatch::mount`]): it lays out for its width. A
/// sample without a box (in a search result section far from view, or a
/// row the search hides) draws once a layout gives it one, which changes
/// its size.
fn resized(app: &mut Tern, el: NodeId, _: Size) {
	let picker = &mut app.prefs.prompt;
	let swatch = picker
		.styles
		.iter_mut()
		.map(|(_, s)| s)
		.chain(
			picker
				.parts
				.iter_mut()
				.flat_map(|r| r.options.iter_mut().map(|(_, _, s)| s)),
		)
		.find(|s| s.sample.el() == el);
	if let Some(swatch) = swatch {
		swatch.sample.fit(&mut app.ui);
	}
}

/// The segments changed (the designer): the page shows the new design.
pub(super) fn relayout(app: &mut Tern) {
	refresh(app);
}

// ------------------------------------------------------------- picking

/// Starts from preset `style`: every part goes back to the preset's.
fn pick_preset(app: &mut Tern, style: PromptStyle) {
	settle(app);
	app.session.set_prompt_style(style);
	super::seen(app);
	refresh(app);
	super::segments::restyle(app);
	app.render();
}

/// Uses `pick` over the preset.
fn pick_part(app: &mut Tern, pick: &Pick) {
	let config = app.session.settings.prompt_config();
	commit(app, with(&config, pick).parts);
}

/// Saves `parts`: every terminal draws them at once (ending any preview),
/// and the page shows them.
fn commit(app: &mut Tern, parts: Parts) {
	settle(app);
	app.session.set_prompt_parts(parts);
	super::seen(app);
	refresh(app);
	super::segments::restyle(app);
	app.render();
}

/// Goes back to the preset as it comes.
fn reset_parts(app: &mut Tern, _: &mut Event) {
	pick_preset(app, app.session.settings.prompt_style);
}

/// The prompt character's own field changed: a valid one is used at once;
/// otherwise the field says what it takes.
fn own_char(app: &mut Tern, ev: &mut Event) {
	let text = app.ui.input_value(ev.current).trim().to_owned();
	let valid = PromptChar::custom(&text);
	if let Some(own) = app.prefs.prompt.own_char {
		app.ui
			.toggle_class(own, "bad", !text.is_empty() && valid.is_none());
	}
	if let Some(char) = valid {
		pick_part(app, &Pick::Char(char));
	}
}

/// Saving ends the panes' preview: forget it.
fn settle(app: &mut Tern) {
	let preview = &mut app.prefs.prompt_preview;
	if let Some(timer) = preview.timer.take() {
		app.ui.cancel_timer(timer);
	}
	preview.want = None;
	preview.sent = None;
}

// ------------------------------------------------------------- preview

/// Previews preset `style` (as it comes) on every terminal; `now` for
/// keyboard focus, else once the pointer rests.
fn hover_preset(app: &mut Tern, style: PromptStyle, now: bool) {
	let collapse = app.session.settings.prompt_parts.collapse;
	let config = PromptConfig { style, parts: Parts { collapse, ..Parts::default() } };
	preview(app, Some(config), now);
}

/// Previews the current design with `pick` on every terminal; `now` for
/// keyboard focus, else once the pointer rests.
fn hover_pick(app: &mut Tern, pick: &Pick, now: bool) {
	let config = app.session.settings.prompt_config();
	preview(app, Some(with(&config, pick)), now);
}

/// Previews `config` on every terminal once the pointer rests
/// ([`PREVIEW_DELAY`]), or at once when `now`; `None` goes back to the
/// saved design.
fn preview(app: &mut Tern, config: Option<PromptConfig>, now: bool) {
	let preview = &mut app.prefs.prompt_preview;
	preview.want = config;
	if let Some(timer) = preview.timer.take() {
		app.ui.cancel_timer(timer);
	}
	if now || preview.want.is_none() {
		send(app);
	} else {
		let timer = app.ui.after(PREVIEW_DELAY, |app: &mut Tern| {
			app.prefs.prompt_preview.timer = None;
			send(app);
		});
		app.prefs.prompt_preview.timer = Some(timer);
	}
}

/// Tells every pane the previewed design, or that the preview ended;
/// nothing when that is what they show.
fn send(app: &mut Tern) {
	let saved = app.session.settings.prompt_config();
	let preview = &mut app.prefs.prompt_preview;
	let want = preview.want.clone().filter(|c| *c != saved);
	if want == preview.sent {
		return;
	}
	preview.sent.clone_from(&want);
	app.session.preview_prompt(want);
	app.render();
}

/// What the pickers preview (automation state): the previewed preset and
/// whether parts differ from the saved ones, `null` when none.
pub fn state(app: &Tern) -> serde_json::Value {
	let preview = &app.prefs.prompt_preview;
	preview
		.sent
		.as_ref()
		.map_or(serde_json::Value::Null, |config| {
			serde_json::json!({
				"style": config.style.name(),
				"parts": config.parts,
			})
		})
}

/// Ends any preview: every terminal shows the saved design again (the
/// pointer left, focus left the lists, Esc, Settings closed).
pub fn end_preview(app: &mut Tern) {
	preview(app, None, true);
}

/// The pointer left a list: its preview ends unless keyboard focus is on
/// one of its options, which keeps previewing that.
fn leave(app: &mut Tern, ev: &mut Event) {
	let list = ev.current;
	let focused = app.ui.focused().filter(|&f| app.ui.parent(f) == Some(list));
	match focused {
		Some(option) => {
			// Previewing what the focused option shows, at once.
			if let Some(pick) = pick_of(app, option) {
				hover_pick(app, &pick, true);
			} else if let Some(style) = style_of(app, option) {
				hover_preset(app, style, true);
			}
		},
		None => end_preview(app),
	}
}

/// Focus left a list (Tab, a click elsewhere, the window): its preview
/// ends.
fn focus_out(app: &mut Tern, ev: &mut Event) {
	let list = ev.current;
	let inside = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.ancestors(f).any(|a| a == list));
	if !inside {
		end_preview(app);
	}
}

/// The part option `option` is, if it is one.
fn pick_of(app: &Tern, option: NodeId) -> Option<Pick> {
	app.prefs
		.prompt
		.parts
		.iter()
		.flat_map(|r| &r.options)
		.find(|(_, o, _)| *o == option)
		.map(|(pick, ..)| pick.clone())
}

/// The preset option `option` is, if it is one.
fn style_of(app: &Tern, option: NodeId) -> Option<PromptStyle> {
	let at = app
		.prefs
		.prompt
		.styles
		.iter()
		.position(|(o, _)| *o == option)?;
	PromptStyle::ALL.get(at).copied()
}

// ------------------------------------------------------------- keys

/// A list's keys: ↑↓ ←→ Home End move between its options (the focused one
/// is the list's Tab stop), ⏎ and Space pick it. ↑ on the first and ↓ on
/// the last go on to the page's rows around the list.
fn key(app: &mut Tern, ev: &mut Event) {
	if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
		return;
	}
	let list = ev.current;
	let options = app.ui.children(list).to_vec();
	let Some(at) = app
		.ui
		.focused()
		.and_then(|f| options.iter().position(|&o| o == f))
	else {
		return;
	};
	let last = options.len().saturating_sub(1);
	let to = match ev.key {
		Some(Key::Up) => at.checked_sub(1),
		Some(Key::Down) => Some(at + 1),
		Some(Key::Left) => Some(at.saturating_sub(1)),
		Some(Key::Right) => Some((at + 1).min(last)),
		Some(Key::Home) => Some(0),
		Some(Key::End) => Some(last),
		Some(Key::Enter | Key::Space) => {
			ev.prevent();
			ev.stop();
			let option = options[at];
			if let Some(pick) = pick_of(app, option) {
				pick_part(app, &pick);
			} else if let Some(style) = style_of(app, option) {
				pick_preset(app, style);
			}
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
		focus::rove_to(&mut app.ui, list, next);
		focus::focus(&mut app.ui, next);
	}
}

#[cfg(test)]
mod tests {
	use stencil_term::prompt_bar::design::Palette;

	use super::*;
	use crate::{session::Session, view::prefs};

	fn app() -> Tern {
		Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true))
	}

	#[test]
	fn a_hovered_option_previews_unsaved_and_ends_when_left() {
		let mut app = app();
		let saved = app.session.settings.clone();
		hover_pick(&mut app, &Pick::Palette(Palette::Dracula), true);
		assert!(app.session.prompt_previewing());
		assert_eq!(app.session.settings, saved, "nothing saved");
		end_preview(&mut app);
		assert!(!app.session.prompt_previewing());
		// The saved design previews nothing.
		let current = Part::Palette.current(&app.session.settings.prompt_config().resolve());
		hover_pick(&mut app, &current, true);
		assert!(!app.session.prompt_previewing());
	}

	#[test]
	fn picking_saves_over_the_preset_and_a_preset_clears_the_parts() {
		let mut app = app();
		hover_pick(&mut app, &Pick::Palette(Palette::Nord), true);
		pick_part(&mut app, &Pick::Palette(Palette::Nord));
		assert!(!app.session.prompt_previewing());
		assert_eq!(app.session.settings.prompt_parts.palette, Some(Palette::Nord));
		app.session.settings.prompt_parts.collapse = false;
		pick_preset(&mut app, PromptStyle::Lean);
		assert_eq!(app.session.settings.prompt_style, PromptStyle::Lean);
		assert!(app.session.settings.prompt_parts.is_preset());
		assert!(!app.session.settings.prompt_parts.collapse, "collapse is kept");
	}

	#[test]
	fn search_results_draw_the_preset_samples() {
		let mut app = app();
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		prefs::open(&mut app, Some(prefs::Page::Terminal));
		// The results build every page; those after Terminal keep its pickers.
		kit::set_query(&mut app, "lean");
		stencil_window::update(&mut app, 0.0);
		let rows = app
			.ui
			.query_all(".tn-ps-o[data-style] .tv-mini-rows")
			.unwrap();
		assert_eq!(rows.len(), PromptStyle::ALL.len());
		for row in rows {
			assert!(app.ui.box_size(row).h > 0.0, "every preset's sample drew");
		}
	}

	#[test]
	fn every_option_has_a_sample() {
		let config = Settings::default().prompt_config();
		for part in Part::ALL {
			for pick in part.picks(&config.resolve()) {
				let bar = pick_bar(&config, &pick, Look::default());
				assert!(!bar.prefix.plain().is_empty(), "{part:?} {pick:?}");
			}
		}
	}
}
