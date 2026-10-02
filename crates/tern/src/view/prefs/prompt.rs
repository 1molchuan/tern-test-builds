//! The prompt style picker (Settings › Terminal › Prompt): every
//! [`PromptStyle`] as an option with its name over a sample of its prompt,
//! drawn by the terminal's own renderer ([`PromptSample`]) from the
//! vendored previews (`assets/prompt-previews/<name>.json`, the shell
//! integration's sample mode run against a fixed set of facts; `just
//! tern-prompt-previews` regenerates them). "Your p10k config" draws
//! whatever the user's `~/.p10k.zsh` does, so it shows the classic sample.
//!
//! A click or ⏎/Space picks a style (new blocks start with it); ↑↓, Home
//! and End move between options. The samples lay out again when the sheet
//! changes width; the options dim while the native prompt is off.

use stencil_kit::{
	focus,
	prefs::{row, stack},
};
use stencil_term::PromptStyle;
use stencil_termview::PromptSample;
use stencil_ui::{Event, Key, NodeId, Ui, css::Property as P, ui};

use super::Tern;
use crate::{profile, settings::prompt_style_label, view::zoom};

/// Font size of the samples (px) at the default font: a little under the
/// grid's, so a prompt's usual width fits the sheet. Like the sheet they
/// scale with the font size ([`zoom::factor`]), drawn by the renderer at
/// that size under a counter-zoom (the grid sizes itself in window px).
const FONT: u16 = 11;

/// The mounted picker.
#[derive(Default)]
pub struct Picker {
	/// The row holding it (`.pf-row`, dimmed while the native prompt is
	/// off).
	row:     Option<NodeId>,
	/// Each option's sample.
	samples: Vec<PromptSample>,
	/// The sheet width the samples were laid out for.
	fitted:  Option<u16>,
	/// The font zoom the samples were mounted at.
	zoom:    f32,
}

/// The vendored sample of `style`.
const fn sample(style: PromptStyle) -> &'static str {
	match style {
		PromptStyle::Imported | PromptStyle::Classic => {
			include_str!("../../../assets/prompt-previews/classic.json")
		},
		PromptStyle::Tern => include_str!("../../../assets/prompt-previews/tern.json"),
		PromptStyle::Lean => include_str!("../../../assets/prompt-previews/lean.json"),
		PromptStyle::Rainbow => include_str!("../../../assets/prompt-previews/rainbow.json"),
		PromptStyle::Pure => include_str!("../../../assets/prompt-previews/pure.json"),
		PromptStyle::Starship => include_str!("../../../assets/prompt-previews/starship.json"),
		PromptStyle::Spaceship => include_str!("../../../assets/prompt-previews/spaceship.json"),
		PromptStyle::Robbyrussell => {
			include_str!("../../../assets/prompt-previews/robbyrussell.json")
		},
		PromptStyle::Agnoster => include_str!("../../../assets/prompt-previews/agnoster.json"),
	}
}

/// Builds the style row into section `sec`.
pub fn build(app: &mut Tern, sec: NodeId) {
	const HINT: &str = "Your p10k config takes over only where zsh runs powerlevel10k; the others \
	                    work in any zsh, with nothing to install. Applies to new blocks.";
	let ctl = row(app, sec, "Prompt style", HINT);
	stack(app, ctl);
	let chosen = app.session.settings.prompt_style;
	let zoom = zoom::factor(app);
	let ui = &mut app.ui;
	let holder = ui.parent(ctl);
	if let Some(holder) = holder {
		// Search finds the styles by name too.
		let names = PromptStyle::ALL.map(prompt_style_label).join(" ");
		ui.set_attr(holder, "data-q", format!("prompt style {HINT} {names}").to_lowercase());
	}
	let list = ui!(ui, ctl =>
		<div class="tn-ps" role="radiogroup" aria-label="Prompt style" on:keydown={keydown}/>
	)
	.root;
	let mut samples = Vec::with_capacity(PromptStyle::ALL.len());
	for style in PromptStyle::ALL {
		let on = style == chosen;
		let label = prompt_style_label(style);
		let r = ui!(ui, list =>
			<button class="tn-ps-o" class:on={on} role="radio" aria-checked={on.to_string()}
				aria-label={label} data-style={style.name()}
				on:click={move |app: &mut Tern, _| pick(app, style)}>
				<span ref=head class="tn-ps-h"><span class="nm">{label}</span></span>
				<span ref=sw class="tn-ps-sw"/>
			</button>
		);
		if style == PromptStyle::Imported {
			ui!(ui, r.head => <span class="cap">"as your ~/.p10k.zsh draws it"</span>);
		}
		ui!(ui, r.head => <i:check/>);
		samples.extend(mount_sample(ui, r.sw, style, zoom));
	}
	// One Tab stop: the chosen style.
	focus::rove(ui, list);
	app.prefs.prompt = Picker { row: holder, samples, fitted: None, zoom };
	sync(app);
}

/// Mounts `style`'s sample into its swatch `sw` for font zoom `zoom`: at
/// [`FONT`] × `zoom` px, its root zoomed by 1 / `zoom` so the grid lays out
/// in window px under the zoomed sheet.
fn mount_sample(
	ui: &mut Ui<Tern>,
	sw: NodeId,
	style: PromptStyle,
	zoom: f32,
) -> Option<PromptSample> {
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "a small positive font size"
	)]
	let font = (f32::from(FONT) * zoom).round().max(1.0) as u16;
	let sample = PromptSample::mount(ui, sw, sample(style), font, profile::GRID.line_height)?;
	if let Some(&root) = ui.children(sw).last() {
		ui.style(root).set(P::Zoom, 1.0 / zoom);
	}
	Some(sample)
}

/// Lays the samples out for the sheet's width and dims the options while
/// the native prompt is off.
pub fn sync(app: &mut Tern) {
	let zoom = zoom::factor(app);
	let options = options(app);
	let picker = &mut app.prefs.prompt;
	let Some(row) = picker.row else { return };
	let ui = &mut app.ui;
	ui.toggle_class(row, "off", !app.session.settings.native_prompt);
	if (picker.zoom - zoom).abs() > f32::EPSILON {
		// The font size changed under the open sheet: draw the samples at the new
		// size.
		let sws: Vec<NodeId> = options
			.iter()
			.filter_map(|&o| {
				ui.children(o)
					.iter()
					.copied()
					.find(|&n| ui.has_class(n, "tn-ps-sw"))
			})
			.collect();
		picker.samples.clear();
		for (sw, style) in sws.into_iter().zip(PromptStyle::ALL) {
			ui.clear_children(sw);
			picker.samples.extend(mount_sample(ui, sw, style, zoom));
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
	for sample in &mut picker.samples {
		laid &= sample.fit(ui);
	}
	if laid {
		picker.fitted = app.prefs.width;
	}
}

/// Keeps `style` for new blocks; the options update in place, so the list
/// keeps its scroll and focus.
fn pick(app: &mut Tern, style: PromptStyle) {
	app.session.set_prompt_style(style);
	super::seen(app);
	for (option, each) in options(app).into_iter().zip(PromptStyle::ALL) {
		let on = each == style;
		app.ui.toggle_class(option, "on", on);
		app.ui.set_attr(option, "aria-checked", on.to_string());
	}
	app.render();
}

/// The option elements, in order.
fn options(app: &Tern) -> Vec<NodeId> {
	let Some(row) = app.prefs.prompt.row else {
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

/// ↑↓ Home End move between options (the focused one is the list's Tab
/// stop); ⏎ and Space pick it. ↑ on the first and ↓ on the last go on to
/// the page's rows around the list.
fn keydown(app: &mut Tern, ev: &mut Event) {
	if ev.mods.meta || ev.mods.ctrl || ev.mods.alt {
		return;
	}
	let options = options(app);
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
		Some(Key::Home) => Some(0),
		Some(Key::End) => options.len().checked_sub(1),
		Some(Key::Enter | Key::Space) => {
			ev.prevent();
			ev.stop();
			if let Some(&style) = PromptStyle::ALL.get(at) {
				pick(app, style);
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
		if let Some(list) = app.ui.parent(next) {
			focus::rove_to(&mut app.ui, list, next);
		}
		focus::focus(&mut app.ui, next);
	}
}
