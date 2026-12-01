//! Appearance: the theme gallery, appearance, text (fonts, line height,
//! cell width, snapping text to pixels, thickening), the cursor's motion,
//! interface style, panes (headers and the widget bar: what a pane says
//! about itself, the same in every layout) and the chat style.
//!
//! The gallery shows every omp theme (the current appearance's first) as a
//! tile: its background, text and swatch colors. Hovering or arrowing onto
//! a tile previews it on the whole window (as the theme picker does,
//! [`super::super::theme_picker::shown`]), the settings window's dim
//! lifting meanwhile; leaving the gallery restores the current theme; a
//! click or ⏎ keeps it as the current appearance's theme. A mouse press
//! held on a tile peeks instead ([`hold_down`]): the settings window goes
//! see-through until let go, the panes behind it whole in that theme, and
//! the release keeps nothing.
//! A finger previews nothing: its press may start a pan through the
//! gallery, so it moves no focus and the tap alone keeps the theme.
//! While Tern follows omp's choice the section says so, naming the omp
//! profile it reads; once a theme is kept here, a button goes back to
//! following omp.
//!
//! On the phone ([`super::super::phone`]) the page leads with a specimen
//! pinned on top as the page scrolls: a slice of the app (a prompt with
//! `git log`, an omp reply, the composer) in the kept theme's colors. Under
//! it the System / Light / Dark segment, with icons, and the themes of the
//! appearance it shows as full-width rows: Following omp, then the themes
//! kept lately this session (Recent, [`Look`]), then the rest. A tap keeps
//! a theme at once; a long press peeks at it: the sheet fades away to show
//! the window itself in that theme, scaled to a card, with Use and Copy
//! name under it, until a choice or a press elsewhere. Styles of the window
//! the phone shell doesn't have (layout, material, tabs, title bar, the
//! widget bar, the mouse pointer) are left out there.

use std::{borrow::Cow, collections::BTreeMap};

use serde_json::{Value, json};
use stencil_color::Rgba;
use stencil_i18n::tr;
use stencil_kit::{
	Menu, MenuItem,
	caret::{CaretShape, Pulse, Trail},
	cell::CellAdjust,
	focus,
	prefs::{
		Get, Set, Steps, actions, row, section, segmented, stack, stepper, stepper_input, switch,
		text,
	},
};
use stencil_math::Vec2;
use stencil_surface::{Chat, ChatWidth, view::TAB_WIDTH};
use stencil_termview::FONT_RANGE;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, InlineStyle, Key, NodeId, PointerButton, ScrollBlock, Ui, css::Property as P,
	ui,
};

use super::{
	super::{
		phone,
		touch::{self, Haptic},
	},
	Tern,
};
use crate::{
	profile::{Face, FontStyle},
	settings::{
		ComposerText, DEFAULT_BLUR, DEFAULT_PADDING, DEFAULT_WEIGHT, Density, DiffLayout, FIXED_BLUR,
		Headings, Layout, MAX_BLUR, MAX_CURSOR_GLIDE, MAX_DIM, MAX_PADDING, MarkdownColors, Material,
		PaneHeaders, PointerShape, ProgramSettings, TAB_WIDTH_RANGE, TabOrientation, ThemePref,
		WEIGHT_RANGE, WelcomeIntro,
	},
	view::{commands::Command, keymap},
	widgets,
};

/// The gallery's tiles per row as laid out (`prefs.css`: three, four in a
/// wide window), for ↑↓: the tiles sharing the first one's row.
fn columns(app: &mut Tern, tiles: &[NodeId]) -> usize {
	let Some(&first) = tiles.first() else {
		return 1;
	};
	let y = app.ui.rect(first).y;
	tiles
		.iter()
		.take_while(|&&t| (app.ui.rect(t).y - y).abs() < 0.5)
		.count()
		.max(1)
}

/// The font sizes beside the Font and UI font fields: whole px, the number
/// alone.
const SIZES: Steps = Steps::new(FONT_RANGE.0 as i64, FONT_RANGE.1 as i64, 1);

/// The strengths Thicken text steps through.
const THICKEN: Steps = Steps::new(0, u8::MAX as i64, 15);

/// Builds the page.
pub fn build(app: &mut Tern) {
	let phone = phone::on(app);
	let sec = if phone {
		phone_head(app)
	} else {
		// Light, dark or the system's sits with the themes; the fonts and the
		// text's rendering follow under Text (as on the phone), so no heading
		// repeats the page's.
		let sec = section(app, &stencil_i18n::tr!("prefs.appearance.theme"));
		appearance(app, sec);
		gallery(app, sec);
		follow(app, sec);
		section(app, &stencil_i18n::tr!("prefs.appearance.text"))
	};
	font(app, sec);
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.font_weight"),
		&stencil_i18n::tr!("prefs.appearance.the_terminal_grid_s_text_weight_bold"),
		|s| i64::from(s.font_weight),
		|s, v| s.font_weight = u16::try_from(v).unwrap_or(DEFAULT_WEIGHT),
		Steps::new(i64::from(WEIGHT_RANGE.0), i64::from(WEIGHT_RANGE.1), 100),
	);
	text(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.code_font"),
		&stencil_i18n::tr!("prefs.appearance.monospace_text_outside_the_grid_editors_and"),
		&stencil_i18n::tr!("prefs.appearance.ioskeley_mono_term"),
		|s| s.code_font.clone(),
		|s, v| s.code_font = v,
	);
	let ctl = text(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.ui_font"),
		&stencil_i18n::tr!("prefs.appearance.the_interface_s_family_or_several_in"),
		"Geist",
		|s| s.ui_font.clone(),
		|s, v| s.ui_font = v,
	);
	stepper_input(
		app,
		ctl,
		&stencil_i18n::tr!("prefs.appearance.ui_font_size"),
		|s| i64::from(s.ui_size()),
		|s, v| s.ui_font_size = Some(size(v)),
		SIZES,
	);
	line_height(app, sec);
	cell_width(app, sec);
	padding(app, sec);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.snap_text_to_pixels"),
		&stencil_i18n::tr!("prefs.appearance.draws_every_letter_on_whole_pixels_as"),
		|s| s.snap_text,
		|s, v| s.snap_text = v,
	);
	// CoreText's font smoothing is what thickens.
	if cfg!(target_os = "macos") {
		thicken(app, sec);
	}
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.bell_ripple"),
		&stencil_i18n::tr!("prefs.appearance.a_bell_also_sends_a_ripple_through"),
		|s| s.bell_ripple,
		|s, v| s.bell_ripple = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.crt_power_off"),
		&stencil_i18n::tr!("prefs.appearance.closing_the_window_s_session_switches_it"),
		|s| s.crt_power_off,
		|s, v| s.crt_power_off = v,
	);

	cursor(app, phone);

	let sec = section(app, &stencil_i18n::tr!("prefs.appearance.interface_style"));
	// The phone shell has no layout, window material, tab bar or title bar
	// of its own to style.
	if !phone {
		window_style(app, sec);
	}
	let labels =
		std::array::from_fn::<_, { Density::ALL.len() }, _>(|i| Density::ALL[i].localized_label());
	let densities = std::array::from_fn::<_, { Density::ALL.len() }, _>(|i| {
		(Density::ALL[i], labels[i].as_ref())
	});
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.density"),
		&stencil_i18n::tr!("prefs.appearance.blocks_flush_against_each_other_or_each"),
		&densities,
		|s| s.density,
		|s, v| s.density = v,
	);
	if !phone {
		window_tabs(app, sec);
	}
	text(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.program_icons"),
		&stencil_i18n::tr!("prefs.appearance.icons_in_place_of_programs_own_on"),
		&stencil_i18n::tr!("prefs.appearance.codex_provider_openai"),
		|s| icons_typed(&s.program_icons),
		|s, v| s.program_icons = icons_read(&v),
	);

	// What a pane says about itself, the same in every layout: its
	// directory and branch have one home — the widget bar while it holds the
	// Directory widget, else the pane headers.
	let sec = section(app, &stencil_i18n::tr!("prefs.appearance.panes"));
	let labels = std::array::from_fn::<_, { PaneHeaders::ALL.len() }, _>(|i| {
		PaneHeaders::ALL[i].localized_label()
	});
	let heads = std::array::from_fn::<_, { PaneHeaders::ALL.len() }, _>(|i| {
		(PaneHeaders::ALL[i], labels[i].as_ref())
	});
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.pane_headers"),
		&stencil_i18n::tr!("prefs.appearance.the_pane_s_title_with_its_split"),
		&heads,
		|s| s.pane_headers,
		|s, v| s.pane_headers = v,
	);
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.dim_unfocused_panes"),
		&stencil_i18n::tr!("prefs.appearance.how_far_panes_and_blocks_without_focus"),
		|s| i64::from(s.unfocused_dim),
		|s, v| s.unfocused_dim = u8::try_from(v).unwrap_or(MAX_DIM),
		Steps::new(0, i64::from(MAX_DIM), 5)
			.unit(stencil_i18n::tr!("prefs.units.percent"))
			.zero(stencil_i18n::tr!("prefs.zero.off")),
	);
	if crate::view::widgets::has_bar(app) {
		let ctl = actions(
			app,
			sec,
			&stencil_i18n::tr!("prefs.appearance.widgets"),
			&stencil_i18n::tr!("prefs.appearance.widgets_along_the_window_s_foot_the"),
		);
		let ui = &mut app.ui;
		ui!(ui, ctl =>
			<button class="btn sm" on:click={|app: &mut Tern, _| {
				super::close(app);
				crate::view::widgets::edit(app);
			}}><i:sliders/>{stencil_i18n::tr!("prefs.appearance.edit_widgets")}</button>
		);
		let looks: Vec<(widgets::Look, &str)> =
			widgets::Look::ALL.iter().map(|&l| (l, l.label())).collect();
		segmented(
			app,
			sec,
			&stencil_i18n::tr!("prefs.appearance.widget_bar_style"),
			&stencil_i18n::tr!("prefs.appearance.how_the_bar_sets_its_widgets_apart"),
			&looks,
			|s| s.widget_look,
			|s, v| s.widget_look = v,
		);
	}
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.tmux_status_line"),
		&stencil_i18n::tr!("prefs.appearance.draw_the_status_line_of_tmux_running"),
		|s| s.tmux_status,
		|s, v| s.tmux_status = v,
	);

	programs(app);
}

/// The Appearance row: light, dark, or following the system; returns its
/// control slot.
fn appearance(app: &mut Tern, sec: NodeId) -> NodeId {
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.appearance"),
		&stencil_i18n::tr!("prefs.appearance.light_dark_or_following_the_system"),
		&[
			(ThemePref::System, &ThemePref::System.localized_label()),
			(ThemePref::Light, &ThemePref::Light.localized_label()),
			(ThemePref::Dark, &ThemePref::Dark.localized_label()),
		],
		|s| s.theme,
		|s, v| s.theme = v,
	)
}

/// The window's own style (not on the phone): the layout, the material,
/// its opacity and blur.
fn window_style(app: &mut Tern, sec: NodeId) {
	let labels =
		std::array::from_fn::<_, { Layout::ALL.len() }, _>(|i| Layout::ALL[i].localized_label());
	let layouts =
		std::array::from_fn::<_, { Layout::ALL.len() }, _>(|i| (Layout::ALL[i], labels[i].as_ref()));
	let ctl = segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.layout"),
		&format!(
			"How much chrome frames the terminals ({} cycles them).",
			keymap::command_label(Command::NextLayout, "ctrl+cmd+l")
		),
		&layouts,
		|s| s.layout,
		|s, v| s.layout = v,
	);
	stack(app, ctl);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.slide_between_tabs"),
		&stencil_i18n::tr!("prefs.appearance.in_tiles_tabs_sit_side_by_side"),
		|s| s.tab_slide,
		|s, v| s.tab_slide = v,
	);
	let labels =
		std::array::from_fn::<_, { Material::ALL.len() }, _>(|i| Material::ALL[i].localized_label());
	let materials = std::array::from_fn::<_, { Material::ALL.len() }, _>(|i| {
		(Material::ALL[i], labels[i].as_ref())
	});
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.material"),
		&stencil_i18n::tr!("prefs.appearance.what_the_window_s_surfaces_are_made"),
		&materials,
		|s| s.material,
		|s, v| {
			s.material = v;
		},
	);
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.opacity"),
		&stencil_i18n::tr!("prefs.appearance.how_much_the_terminal_s_background_hides"),
		|s| i64::from(s.opacity),
		|s, v| s.opacity = u8::try_from(v).unwrap_or(100),
		Steps::new(0, 100, 5).unit(stencil_i18n::tr!("prefs.units.percent")),
	);
	if FIXED_BLUR {
		switch(
			app,
			sec,
			&stencil_i18n::tr!("prefs.appearance.blur"),
			&stencil_i18n::tr!("prefs.appearance.whether_clear_blurs_the_desktop_behind_the"),
			|s| s.blur > 0,
			|s, v| s.blur = if v { DEFAULT_BLUR } else { 0 },
		);
	} else {
		stepper(
			app,
			sec,
			&stencil_i18n::tr!("prefs.appearance.blur"),
			&stencil_i18n::tr!("prefs.appearance.how_far_clear_blurs_the_desktop_behind"),
			|s| i64::from(s.blur),
			|s, v| s.blur = u8::try_from(v).unwrap_or(MAX_BLUR),
			Steps::new(0, i64::from(MAX_BLUR), 4)
				.unit(stencil_i18n::tr!("prefs.units.pt"))
				.zero(stencil_i18n::tr!("prefs.zero.off")),
		);
	}
}

/// The window's tabs and title bar (not on the phone): along the top or
/// the side, hiding side tabs, the system's title bar or traffic lights.
fn window_tabs(app: &mut Tern, sec: NodeId) {
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.tabs"),
		&format!(
			"Along the top, or down the side with every session's tabs ({}).",
			keymap::command_label(Command::ToggleTabOrientation, "cmd+shift+s")
		),
		&[
			(TabOrientation::Horizontal, &stencil_i18n::tr!("prefs.appearance.top")),
			(TabOrientation::Vertical, &stencil_i18n::tr!("prefs.appearance.side")),
		],
		|s| s.tabs,
		|s, v| s.tabs = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.hide_side_tabs"),
		&format!(
			"Side tabs tuck into a strip at the window's edge and slide out while the pointer rests \
			 there ({} hides or shows them).",
			keymap::command_label(Command::Sidebar, "cmd+b")
		),
		|s| s.tabs_autohide,
		|s, v| s.tabs_autohide = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.scroll_over_side_tabs_to_switch_tabs"),
		&stencil_i18n::tr!("prefs.appearance.a_mouse_wheel_or_trackpad_scroll_over"),
		|s| s.wheel_tabs,
		|s, v| s.wheel_tabs = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.number_side_tabs_across_sessions"),
		&stencil_i18n::tr!("prefs.appearance.tab_numbers_and_their_shortcuts_count_every"),
		|s| s.global_tab_numbers,
		|s, v| s.global_tab_numbers = v,
	);
	#[cfg(any(target_os = "linux", windows))]
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.system_title_bar"),
		&stencil_i18n::tr!("prefs.appearance.the_system_s_title_bar_and_window"),
		|s| s.system_title_bar,
		|s, v| s.system_title_bar = v,
	);
	#[cfg(target_os = "macos")]
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.system_traffic_lights"),
		&stencil_i18n::tr!("prefs.appearance.macos_s_own_close_minimize_and_full"),
		|s| s.system_traffic_lights,
		|s, v| s.system_traffic_lights = v,
	);
}

/// The Programs section: how omp's chat reads, its composer, edits and tab
/// width in code.
fn programs(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.appearance.programs"));
	let chats = Chat::ALL.map(|c| (c, c.label()));
	let chats = chats.each_ref().map(|(c, label)| (*c, label.as_ref()));
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.chat_style"),
		&stencil_i18n::tr!("prefs.appearance.how_omp_s_conversation_reads_reader_in"),
		&chats,
		|s| s.surface_chat,
		|s, v| s.surface_chat = v,
	);
	let widths = ChatWidth::ALL.map(|w| (w, w.label()));
	let widths = widths.each_ref().map(|(w, label)| (*w, label.as_ref()));
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.chat_width"),
		&stencil_i18n::tr!("prefs.appearance.how_wide_reader_s_and_spine_s"),
		&widths,
		|s| s.chat_width,
		|s, v| s.chat_width = v,
	);
	let labels = std::array::from_fn::<_, { WelcomeIntro::ALL.len() }, _>(|i| {
		WelcomeIntro::ALL[i].localized_label()
	});
	let intros = std::array::from_fn::<_, { WelcomeIntro::ALL.len() }, _>(|i| {
		(WelcomeIntro::ALL[i], labels[i].as_ref())
	});
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.welcome_intro"),
		&stencil_i18n::tr!("prefs.appearance.how_an_empty_reader_chat_opens_a"),
		&intros,
		|s| s.welcome_intro,
		|s, v| s.welcome_intro = v,
	);
	let labels = std::array::from_fn::<_, { ProgramSettings::ALL.len() }, _>(|i| {
		ProgramSettings::ALL[i].localized_label()
	});
	let windows = std::array::from_fn::<_, { ProgramSettings::ALL.len() }, _>(|i| {
		(ProgramSettings::ALL[i], labels[i].as_ref())
	});
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.omp_settings"),
		&stencil_i18n::tr!("prefs.appearance.how_omp_s_settings_opens_a_window"),
		&windows,
		|s| s.program_settings,
		|s, v| s.program_settings = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.fold_tool_calls"),
		&stencil_i18n::tr!("prefs.appearance.runs_of_tool_calls_and_thoughts_collapse"),
		|s| s.surface_fold,
		|s, v| s.surface_fold = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.fold_reasoning"),
		&stencil_i18n::tr!("prefs.appearance.fold_reasoning_detail"),
		|s| s.surface_fold_reasoning,
		|s, v| s.surface_fold_reasoning = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.expand_thoughts"),
		&stencil_i18n::tr!("prefs.appearance.omp_s_thoughts_stay_open_in_full"),
		|s| s.expand_thoughts,
		|s, v| s.expand_thoughts = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.context_line"),
		&stencil_i18n::tr!("prefs.appearance.the_line_along_the_top_of_omp"),
		|s| s.context_bar,
		|s, v| s.context_bar = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.keep_composer_open"),
		&stencil_i18n::tr!("prefs.appearance.omp_s_composer_stays_open_in_full"),
		|s| s.keep_composer_open,
		|s, v| s.keep_composer_open = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.agents_tray"),
		&stencil_i18n::tr!("prefs.appearance.omp_s_running_subagents_and_background_jobs"),
		|s| s.agents_tray,
		|s, v| s.agents_tray = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.composer"),
		&stencil_i18n::tr!("prefs.appearance.how_omp_s_composer_shows_your_draft"),
		&[
			(ComposerText::Plain, &ComposerText::Plain.localized_label()),
			(ComposerText::Markdown, &ComposerText::Markdown.localized_label()),
		],
		|s| s.composer_text,
		|s, v| s.composer_text = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.markdown_headings"),
		&stencil_i18n::tr!("prefs.appearance.annotated_keeps_headings_at_text_size_bold"),
		&[
			(None, "Automatic"),
			(Some(Headings::Annotated), &Headings::Annotated.localized_label()),
			(Some(Headings::Sized), &Headings::Sized.localized_label()),
		],
		|s| s.surface_headings,
		|s, v| s.surface_headings = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.markdown_colors"),
		&stencil_i18n::tr!("prefs.appearance.theme_draws_headings_inline_code_and_bullets"),
		&[
			(None, &stencil_i18n::tr!("prefs.pages.automatic")),
			(Some(MarkdownColors::Plain), &MarkdownColors::Plain.localized_label()),
			(Some(MarkdownColors::Theme), &MarkdownColors::Theme.localized_label()),
		],
		|s| s.surface_md_colors,
		|s, v| s.surface_md_colors = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.wrap_code"),
		&stencil_i18n::tr!("prefs.appearance.long_lines_in_code_blocks_and_code"),
		|s| s.surface_wrap,
		|s, v| s.surface_wrap = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.edits"),
		&stencil_i18n::tr!("prefs.appearance.how_native_surfaces_show_diffs_split_puts"),
		&[
			(DiffLayout::Inline, &DiffLayout::Inline.localized_label()),
			(DiffLayout::Split, &DiffLayout::Split.localized_label()),
		],
		|s| s.surface_diffs,
		|s, v| s.surface_diffs = v,
	);
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.tab_width"),
		&stencil_i18n::tr!("prefs.appearance.columns_per_tab_in_code_and_diffs"),
		|s| i64::from(s.surface_tab_width),
		|s, v| s.surface_tab_width = u8::try_from(v).unwrap_or(TAB_WIDTH),
		Steps::new(i64::from(TAB_WIDTH_RANGE.0), i64::from(TAB_WIDTH_RANGE.1), 1),
	);
}

/// The Cursor section: the caret's shape and blink, its glide, the trails
/// and pulses it draws where it has focus, and where all of it applies:
/// terminals, the chat composer, editors; then the mouse pointer over terminals
/// (not on the phone, a finger's).
fn cursor(app: &mut Tern, phone: bool) {
	let sec = section(app, &stencil_i18n::tr!("prefs.appearance.cursor"));
	let labels = CaretShape::ALL.map(CaretShape::label);
	let auto = stencil_i18n::tr!("core.settings_option_key_label.auto");
	let shapes: [_; CaretShape::ALL.len() + 1] = std::array::from_fn(|i| {
		if i == 0 {
			(None, auto.as_ref())
		} else {
			(Some(CaretShape::ALL[i - 1]), labels[i - 1].as_ref())
		}
	});
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.shape"),
		&stencil_i18n::tr!("prefs.appearance.auto_keeps_each_place_s_own_a"),
		&shapes,
		|s| s.cursor.shape,
		|s, v| s.cursor.shape = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.programs_change_it"),
		&stencil_i18n::tr!("prefs.appearance.shells_and_programs_like_vim_can_switch"),
		|s| s.cursor.programs,
		|s, v| s.cursor.programs = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.blink"),
		&stencil_i18n::tr!("prefs.appearance.the_cursor_blinks_in_terminals_when_the"),
		|s| s.cursor.blink,
		|s, v| s.cursor.blink = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.smooth_blink"),
		&stencil_i18n::tr!("prefs.appearance.the_cursor_fades_out_and_back_in"),
		|s| s.cursor.smooth_blink,
		|s, v| s.cursor.smooth_blink = v,
	);
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.glide"),
		&stencil_i18n::tr!("prefs.appearance.how_long_the_cursor_slides_to_where"),
		|s| i64::from(s.cursor.glide),
		|s, v| s.cursor.glide = u16::try_from(v).unwrap_or(MAX_CURSOR_GLIDE),
		Steps::new(0, i64::from(MAX_CURSOR_GLIDE), 40)
			.unit(stencil_i18n::tr!("prefs.units.ms"))
			.zero(stencil_i18n::tr!("prefs.zero.off")),
	);
	let trails = Trail::ALL.map(|t| (t, t.label()));
	let trails = trails.each_ref().map(|(t, label)| (*t, label.as_ref()));
	let ctl = segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.trail"),
		&stencil_i18n::tr!("prefs.appearance.what_the_cursor_leaves_behind_when_it"),
		&trails,
		|s| s.cursor.trail,
		|s, v| s.cursor.trail = v,
	);
	stack(app, ctl);
	let pulses = Pulse::ALL.map(|p| (p, p.label()));
	let pulses = pulses.each_ref().map(|(p, label)| (*p, label.as_ref()));
	let ctl = segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.pulse"),
		&stencil_i18n::tr!("prefs.appearance.what_the_cursor_sets_off_when_a"),
		&pulses,
		|s| s.cursor.pulse,
		|s, v| s.cursor.pulse = v,
	);
	stack(app, ctl);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.in_terminals"),
		&stencil_i18n::tr!("prefs.appearance.terminal_panes_take_this_cursor"),
		|s| s.cursor.terminals,
		|s, v| s.cursor.terminals = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.in_the_chat_composer"),
		&stencil_i18n::tr!("prefs.appearance.omp_s_composer_takes_it_too"),
		|s| s.cursor.composer,
		|s, v| s.cursor.composer = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.in_editors"),
		&stencil_i18n::tr!("prefs.appearance.file_blocks_take_it_while_editing_code"),
		|s| s.cursor.editors,
		|s, v| s.cursor.editors = v,
	);
	if phone {
		return;
	}
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.pointer"),
		&stencil_i18n::tr!("prefs.appearance.the_mouse_pointer_over_terminals_links_a"),
		&[
			(PointerShape::Text, &stencil_i18n::tr!("prefs.appearance.i_beam")),
			(PointerShape::Arrow, &stencil_i18n::tr!("prefs.appearance.arrow")),
		],
		|s| s.pointer_shape,
		|s, v| s.pointer_shape = v,
	);
}

/// The Padding row: the grid's room across, then down.
fn padding(app: &mut Tern, sec: NodeId) {
	let ctl = row(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.padding"),
		&stencil_i18n::tr!("prefs.appearance.room_between_a_terminal_s_text_and"),
	);
	app.ui.add_class(ctl, "pair");
	let steps = Steps::new(0, i64::from(MAX_PADDING), 2).unit(stencil_i18n::tr!("prefs.units.px"));
	stepper_input(
		app,
		ctl,
		&stencil_i18n::tr!("prefs.appearance.horizontal_padding"),
		|s| i64::from(s.padding_x),
		|s, v| s.padding_x = u8::try_from(v).unwrap_or(DEFAULT_PADDING),
		steps.clone(),
	);
	stepper_input(
		app,
		ctl,
		&stencil_i18n::tr!("prefs.appearance.vertical_padding"),
		|s| i64::from(s.padding_y),
		|s, v| s.padding_y = u8::try_from(v).unwrap_or(DEFAULT_PADDING),
		steps,
	);
}

/// The Line height row ([`adjust_row`]).
fn line_height(app: &mut Tern, sec: NodeId) {
	adjust_row(
		app,
		sec,
		(
			&stencil_i18n::tr!("prefs.appearance.line_height"),
			stencil_i18n::tr!("prefs.appearance.line_height_hint"),
		),
		|typed| stencil_i18n::tr!("prefs.appearance.line_height_invalid", typed = typed),
		|s| typed_adjust(s.adjust_cell_height),
		|s, v| {
			if let Some(adjust) = CellAdjust::parse(&v) {
				s.adjust_cell_height = adjust;
			}
		},
	);
}

/// The Cell width row ([`adjust_row`]).
fn cell_width(app: &mut Tern, sec: NodeId) {
	adjust_row(
		app,
		sec,
		(
			&stencil_i18n::tr!("prefs.appearance.cell_width"),
			stencil_i18n::tr!("prefs.appearance.cell_width_hint"),
		),
		|typed| stencil_i18n::tr!("prefs.appearance.cell_width_invalid", typed = typed),
		|s| typed_adjust(s.adjust_cell_width),
		|s, v| {
			if let Some(adjust) = CellAdjust::parse(&v) {
				s.adjust_cell_width = adjust;
			}
		},
	);
}

/// The `program_icons` setting as its field shows it: `key=icon` pairs
/// joined by `, `.
fn icons_typed(icons: &BTreeMap<String, String>) -> String {
	let pairs: Vec<String> = icons
		.iter()
		.map(|(key, icon)| format!("{key}={icon}"))
		.collect();
	pairs.join(", ")
}

/// The `program_icons` setting typed as `key=icon` pairs, split by commas:
/// keys lowercased, pairs without both sides left out (a later pair for a
/// key wins).
fn icons_read(typed: &str) -> BTreeMap<String, String> {
	typed
		.split(',')
		.filter_map(|pair| {
			let (key, icon) = pair.split_once('=')?;
			let (key, icon) = (key.trim(), icon.trim());
			(!key.is_empty() && !icon.is_empty()).then(|| (key.to_lowercase(), icon.to_owned()))
		})
		.collect()
}

/// `adjust` as its field shows it: empty for no change.
fn typed_adjust(adjust: CellAdjust) -> String {
	if adjust == CellAdjust::NONE {
		String::new()
	} else {
		adjust.to_string()
	}
}

/// A cell adjustment row, `label` with `hint`: the syntax as typed
/// (empty: no change) through `get` and `set`, applied whenever it reads;
/// while it does not, its hint says so and what still holds, `unread`.
fn adjust_row(
	app: &mut Tern,
	sec: NodeId,
	(label, hint): (&str, Cow<'static, str>),
	unread: fn(&str) -> String,
	get: Get<Tern, String>,
	set: Set<Tern, String>,
) {
	let ctl = text(app, sec, label, &hint, "0", get, set);
	let Some(&input) = app.ui.children(ctl).first() else {
		return;
	};
	app.ui
		.on(input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
			let typed = app.ui.input_value(ev.current).trim().to_owned();
			let hint = if CellAdjust::parse(&typed).is_some() {
				Cow::Borrowed(hint.as_ref())
			} else {
				Cow::Owned(unread(&typed))
			};
			if let Some(h) = app
				.ui
				.closest(ev.current, ".pf-row")
				.and_then(|row| find(&app.ui, row, "h"))
			{
				app.ui.set_text(h, &hint);
			}
		});
}

/// The Thicken text row: the switch, then the strength it
/// thickens by.
fn thicken(app: &mut Tern, sec: NodeId) {
	let ctl = switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.appearance.thicken_text"),
		&stencil_i18n::tr!("prefs.appearance.thickens_the_letters_of_terminals_code_and"),
		|s| s.font_thicken,
		|s, v| s.font_thicken = v,
	);
	stepper_input(
		app,
		ctl,
		&stencil_i18n::tr!("prefs.appearance.thickening_strength"),
		|s| i64::from(s.font_thicken_strength),
		|s, v| s.font_thicken_strength = u8::try_from(v).unwrap_or(u8::MAX),
		THICKEN,
	);
}

/// The Font row and under it the Bold, Italic and Bold italic font rows
/// ([`font_row`]).
fn font(app: &mut Tern, sec: NodeId) {
	for style in FontStyle::ALL {
		font_row(app, sec, style);
	}
}

/// The font row of `style`: its families as typed (the face that draws
/// the style while it is empty as the placeholder: the built-in face for
/// Font, Font's face for the others), applied once typing rests; its hint
/// says which face draws the style, or that it falls back when none typed
/// is installed.
fn font_row(app: &mut Tern, sec: NodeId, style: FontStyle) {
	let typed = style.typed(&app.session.settings).to_owned();
	let face = resolve_face(app, style, &typed);
	let hint = font_hint(style, &typed, &face);
	let placeholder = face.fallback.unwrap_or_default();
	let (get, set): (Get<Tern, String>, Set<Tern, String>) = match style {
		FontStyle::Regular => (|s| s.font_family.clone(), |s, v| s.font_family = v),
		FontStyle::Bold => (|s| s.font_family_bold.clone(), |s, v| s.font_family_bold = v),
		FontStyle::Italic => (|s| s.font_family_italic.clone(), |s, v| s.font_family_italic = v),
		FontStyle::BoldItalic => {
			(|s| s.font_family_bold_italic.clone(), |s, v| s.font_family_bold_italic = v)
		},
	};
	let ctl = text(app, sec, &tr!(font_keys(style).0), &hint, &placeholder, get, set);
	if let Some(&input) = app.ui.children(ctl).first() {
		app.ui
			.on(input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
				font_typed(app, ev.current, style);
			});
	}
	if style == FontStyle::Regular {
		stepper_input(
			app,
			ctl,
			&stencil_i18n::tr!("prefs.appearance.font_size"),
			|s| i64::from(s.font_size),
			|s, v| s.set_font_size(size(v)),
			SIZES,
		);
	}
}

/// A size stepper's value as px (within [`SIZES`]).
fn size(v: i64) -> u16 {
	u16::try_from(v).unwrap_or(FONT_RANGE.1)
}

/// What `typed`, `style`'s families, resolve to: for Font against the
/// built-in faces, for the others against the face Font draws in.
fn resolve_face(app: &mut Tern, style: FontStyle, typed: &str) -> Face {
	let fonts = &mut app.ui.fonts;
	if style == FontStyle::Regular {
		return Face::resolve(fonts, typed);
	}
	Face::styled(fonts, style, typed, &app.session.settings.font_family)
}

/// Says what a font field's families resolve to as they are typed.
fn font_typed(app: &mut Tern, input: NodeId, style: FontStyle) {
	let typed = app.ui.input_value(input).to_owned();
	let face = resolve_face(app, style, &typed);
	if let Some(hint) = app
		.ui
		.closest(input, ".pf-row")
		.and_then(|row| find(&app.ui, row, "h"))
	{
		app.ui.set_text(hint, &font_hint(style, &typed, &face));
	}
}

/// A font row's label and what its style's text is called, at a
/// sentence's start and within one.
const fn font_keys(style: FontStyle) -> (&'static str, &'static str, &'static str) {
	match style {
		FontStyle::Regular => {
			("prefs.appearance.font", "prefs.appearance.grid_subject", "prefs.appearance.grid_inline")
		},
		FontStyle::Bold => (
			"prefs.appearance.bold_font",
			"prefs.appearance.bold_subject",
			"prefs.appearance.bold_inline",
		),
		FontStyle::Italic => (
			"prefs.appearance.italic_font",
			"prefs.appearance.italic_subject",
			"prefs.appearance.italic_inline",
		),
		FontStyle::BoldItalic => (
			"prefs.appearance.bold_italic_font",
			"prefs.appearance.bold_italic_subject",
			"prefs.appearance.bold_italic_inline",
		),
	}
}

/// `style`'s font row's hint for `typed`, resolved to `face`; Font's also
/// says what the size beside it sets.
fn font_hint(style: FontStyle, typed: &str, face: &Face) -> String {
	let fallback = face
		.fallback
		.as_deref()
		.map_or_else(|| tr!("prefs.appearance.system_font"), Cow::Borrowed);
	let (_, subject, within) = font_keys(style);
	let family = match &face.chosen {
		Some(chosen) => {
			tr!("prefs.appearance.font_resolved", subject = tr!(subject), chosen = chosen)
		},
		None if typed.trim().trim_matches(',').trim().is_empty() => {
			if style == FontStyle::Regular {
				tr!("prefs.appearance.font_grid_default", fallback = fallback)
			} else {
				tr!("prefs.appearance.font_style_default", subject = tr!(subject), fallback = fallback,)
			}
		},
		None => {
			let guidance = if cfg!(target_os = "ios") {
				tr!("prefs.appearance.install_fonts_ios")
			} else {
				Cow::Borrowed("")
			};
			if typed.contains(',') {
				tr!(
					"prefs.appearance.fonts_missing",
					subject = tr!(within),
					fallback = fallback,
					guidance = guidance,
				)
			} else {
				tr!(
					"prefs.appearance.font_missing",
					name = typed.trim(),
					subject = tr!(within),
					fallback = fallback,
					guidance = guidance,
				)
			}
		},
	};
	if style != FontStyle::Regular {
		return family;
	}
	tr!(
		"prefs.appearance.grid_font_size_hint",
		family = family,
		up = keymap::command_label(Command::FontUp, "cmd+="),
		down = keymap::command_label(Command::FontDown, "cmd+-"),
	)
}

/// The tile grid: every theme, the current appearance's first; the other
/// appearance's dimmed (`.other`), their tooltip and description saying so.
fn gallery(app: &mut Tern, sec: NodeId) {
	let dark = app.dark_slot();
	let saved = app.session.theme(dark);
	let previewing = app.prefs.preview;
	let mut order: Vec<(usize, String, crate::themes::Variant, bool)> = app
		.session
		.themes
		.iter()
		.enumerate()
		.map(|(i, t)| (i, t.name.clone(), t.variant, t.dark != dark))
		.collect();
	order.sort_by_key(|&(i, _, _, other)| (other, i));
	let ui = &mut app.ui;
	let grid = ui!(ui, sec =>
		<div class="tn-pg" role="radiogroup" aria-label={stencil_i18n::tr!("prefs.appearance.themes")}
			on:pointerleave={|app: &mut Tern, _| preview_pointer(app, None)}
			on:pointerdown={|app: &mut Tern, ev: &mut Event| {
				// A finger's press may start a pan through the tiles:
				// focusing its tile would preview it on the whole window
				// and scroll it into view under the finger. The tap
				// (`Click`) keeps the theme.
				if app.ui.direct(ev.pointer) {
					ev.keep_focus();
				} else {
					hold_down(app, ev);
				}
			}}
			on:pointerup={hold_up}
			on:pointercancel={hold_up}
			on:focusout={|app: &mut Tern, ev: &mut Event| {
				// Tabbing out of the gallery ends an arrowed preview.
				let grid = ev.current;
				let inside = app.ui.focused().is_some_and(|f| app.ui.ancestors(f).any(|a| a == grid));
				if !inside {
					preview(app, None);
				}
			}}
			on:keydown={gallery_key}/>
	)
	.root;
	for (i, name, variant, other) in order {
		let on = i == saved;
		let title = match (other, dark) {
			(false, _) => name.clone(),
			(true, true) => format!("{name} · Light theme"),
			(true, false) => format!("{name} · Dark theme"),
		};
		let r = ui!(ui, grid =>
			<button class="tn-pg-t" class:on={on} class:sel={previewing == Some(i)} class:other={other} role="radio"
				aria-checked={on.to_string()} aria-label={name.clone()} title={title} data-i={i.to_string()}
				on:pointerenter={move |app: &mut Tern, _| preview_pointer(app, Some(i))}
				on:focus={move |app: &mut Tern, _| preview(app, Some(i))}
				on:click={move |app: &mut Tern, _| {
					// A held press peeked: its release keeps nothing.
					if !std::mem::take(&mut app.prefs.peek.held) {
						commit(app, i);
					}
				}}>
				<span ref=sw class="tn-pg-sw" aria-hidden="true">
					<span ref=fg class="tn-pg-fg">{stencil_i18n::tr!("prefs.appearance.aa")}</span>
					<span ref=dots class="tn-pg-dots"/>
				</span>
				<span class="tn-pg-n"><span class="nm">{name}</span><i:check/></span>
			</button>
		);
		ui.set_style(
			r.sw,
			InlineStyle::new().with(P::BackgroundColor, Rgba::from(variant.background)),
		);
		ui.set_style(r.fg, InlineStyle::new().with(P::Color, Rgba::from(variant.foreground)));
		for color in variant.swatch() {
			let dot = ui!(ui, r.dots => <i/>).root;
			ui.set_style(dot, InlineStyle::new().with(P::BackgroundColor, Rgba::from(color)));
		}
	}
	// One Tab stop: the kept theme's tile.
	focus::rove(ui, grid);
	ui!(ui, sec =>
		<p class="tn-pf-hint">{stencil_i18n::tr!("prefs.appearance.hover_a_theme_to_try_it_on")}</p>
	);
}

/// Where the themes come from: following omp's choice (what a running omp
/// shows, else its `config.yml`, else its defaults) from the omp profile
/// Tern reads, or Tern's own with a way back to omp's.
fn follow(app: &mut Tern, sec: NodeId) {
	let themes = &app.session.themes;
	let from = themes.source().map_or_default(|source| {
		let dir = crate::session::display_path(&source.dir);
		if let Some(name) = &source.profile {
			tr!("prefs.appearance.from_omp_profile", name = name, dir = dir)
		} else {
			tr!("prefs.appearance.from_omp_default_profile", dir = dir)
		}
	});
	let s = &app.session.settings;
	if s.theme_dark.is_none() && s.theme_light.is_none() {
		let omp = themes.omp();
		let named = |dark: bool| {
			themes
				.get(app.session.theme(dark))
				.map_or_default(|t| t.name.clone())
		};
		let key = if omp.dark.is_some() || omp.light.is_some() {
			"prefs.appearance.configured_omp_themes"
		} else {
			"prefs.appearance.default_omp_themes"
		};
		let detail = tr!(key, dark = named(true), light = named(false), from = from);
		actions(app, sec, &stencil_i18n::tr!("prefs.appearance.following_omp"), &detail);
		return;
	}
	let detail = tr!("prefs.appearance.use_omp_themes", from = from);
	let ctl = actions(app, sec, &stencil_i18n::tr!("prefs.appearance.follow_omp"), &detail);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Tern, _| {
			app.session.follow_omp_themes();
			app.render();
		}}><i:undo/>{stencil_i18n::tr!("prefs.appearance.follow_omp")}</button>
	);
}

/// A mouse press on a tile: resting [`super::HOLD_MS`], it peeks at the
/// tile's theme ([`super::peek`]) until [`hold_up`].
fn hold_down(app: &mut Tern, ev: &Event) {
	app.prefs.peek.seq += 1;
	app.prefs.peek.held = false;
	if ev.button != PointerButton::Primary {
		return;
	}
	let tile = std::iter::once(ev.target)
		.chain(app.ui.ancestors(ev.target))
		.find(|&n| app.ui.has_class(n, "tn-pg-t"));
	let Some(tile) = tile else {
		return;
	};
	let seq = app.prefs.peek.seq;
	app.ui.after(super::HOLD_MS, move |app: &mut Tern| {
		if app.prefs.peek.seq != seq || !app.ui.contains(tile) {
			return;
		}
		app.prefs.peek.held = true;
		// The release reaches the gallery wherever the pointer went.
		app.ui.set_pointer_capture(tile);
		if let Some(index) = index_of(app, tile) {
			show(app, Some(index), false);
		}
		super::peek(app, true);
	});
}

/// The press on a tile ended: a pending hold is dropped, a peek ends (the
/// preview with it once the pointer is off the gallery).
fn hold_up(app: &mut Tern, ev: &mut Event) {
	app.prefs.peek.seq += 1;
	if !app.prefs.peek.held {
		return;
	}
	super::peek(app, false);
	let r = app.ui.rect(ev.current);
	let inside = r.contains(Vec2::new(ev.x, ev.y));
	if !inside {
		preview_pointer(app, None);
	}
}

/// Shows theme `index` on the whole window (`None`: the saved one again)
/// and marks its tile, the chrome cross-fading to its colors.
pub fn preview(app: &mut Tern, index: Option<usize>) {
	show(app, index, true);
}

/// [`preview`], fading with `fade`. Only the window's theme changes
/// ([`Tern::show_theme`]): the views render again only when the theme
/// turns the appearance.
fn show(app: &mut Tern, index: Option<usize>, fade: bool) {
	if app.prefs.preview == index {
		return;
	}
	app.prefs.preview = index;
	for (tile, i) in tiles(app) {
		let sel = Some(i) == index;
		app.ui.toggle_class(tile, "sel", sel);
		// A tile out of view scrolls to the gallery's top edge, so the rows
		// shown are whole ones; aligned at the bottom, a sliver of the row
		// above stayed at the top edge.
		if sel {
			let (r, grid) = (app.ui.rect(tile), app.ui.parent(tile).map(|g| app.ui.rect(g)));
			let shown = grid.is_some_and(|g| r.y >= g.y && r.y + r.h <= g.y + g.h);
			if !shown {
				app.ui.scroll_into_view(tile, ScrollBlock::Start);
			}
		}
	}
	app.show_theme(fade);
	super::sync_look(app);
}

/// The gallery's tiles with their catalog indices.
fn tiles(app: &Tern) -> Vec<(NodeId, usize)> {
	let Some(grid) = find(&app.ui, app.prefs.kit.doc(), "tn-pg") else {
		return Vec::new();
	};
	app.ui
		.children(grid)
		.iter()
		.filter_map(|&tile| Some((tile, index_of(app, tile)?)))
		.collect()
}

/// Tile `tile`'s catalog index.
fn index_of(app: &Tern, tile: NodeId) -> Option<usize> {
	app.ui.attr(tile, "data-i")?.text()?.parse().ok()
}

/// The pointer's preview, shown at once (a sweep over the tiles fades
/// nothing). Leaving the gallery restores the saved theme unless the
/// current preview is the focused tile's own (arrowing keeps it).
fn preview_pointer(app: &mut Tern, index: Option<usize>) {
	// A peek keeps its theme while the pointer strays off the gallery.
	if index.is_none() && app.prefs.peek.held && app.prefs.peek.on {
		return;
	}
	if index.is_none() {
		let focused = app
			.ui
			.focused()
			.filter(|&n| app.ui.has_class(n, "tn-pg-t"))
			.and_then(|n| index_of(app, n));
		if focused.is_some() && focused == app.prefs.preview {
			return;
		}
	}
	show(app, index, false);
}

/// Keeps theme `index` and ends the preview; the tiles update in place, so
/// the gallery keeps its scroll and focus.
fn commit(app: &mut Tern, index: usize) {
	if app.session.themes.get(index).is_none() {
		return;
	}
	app.prefs.preview = None;
	for (tile, i) in tiles(app) {
		app.ui.toggle_class(tile, "on", i == index);
		app.ui.toggle_class(tile, "sel", false);
		app.ui
			.set_attr(tile, "aria-checked", (i == index).to_string());
	}
	let dark = app.dark_slot();
	app.session.set_theme(dark, index);
	super::seen(app);
	app.render();
}

/// Arrows move between tiles (previewing each; the tile focus is on is the
/// gallery's Tab stop), ⏎ keeps the focused one. ↑ on the first row and ↓
/// on the last go on to the page's rows around the gallery.
fn gallery_key(app: &mut Tern, ev: &mut Event) {
	if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
		return;
	}
	let Some(tile) = app.ui.focused().filter(|&n| app.ui.has_class(n, "tn-pg-t")) else {
		return;
	};
	let Some(grid) = app.ui.parent(tile) else {
		return;
	};
	let tiles = app.ui.children(grid).to_vec();
	let Some(at) = tiles.iter().position(|&t| t == tile) else {
		return;
	};
	let to = match ev.key {
		Some(Key::Left) => at.checked_sub(1),
		Some(Key::Right) => Some(at + 1),
		Some(Key::Up) => at.checked_sub(columns(app, &tiles)),
		Some(Key::Down) => Some(at + columns(app, &tiles)),
		Some(Key::Home) => Some(0),
		Some(Key::End) => tiles.len().checked_sub(1),
		Some(Key::Enter) => {
			ev.prevent();
			ev.stop();
			if let Some(index) = index_of(app, tile) {
				commit(app, index);
			}
			return;
		},
		_ => return,
	};
	let next = to.and_then(|i| tiles.get(i)).copied();
	if next.is_none() && matches!(ev.key, Some(Key::Up | Key::Down)) {
		return;
	}
	ev.prevent();
	ev.stop();
	if let Some(next) = next {
		focus::rove_to(&mut app.ui, grid, next);
		focus::focus(&mut app.ui, next);
	}
}

/// The first descendant of `root` with `class`.
pub(super) fn find(ui: &Ui<Tern>, root: NodeId, class: &str) -> Option<NodeId> {
	ui.children(root).iter().find_map(|&n| {
		if ui.has_class(n, class) {
			Some(n)
		} else {
			find(ui, n, class)
		}
	})
}

/// How many kept themes the phone's list marks Recent and lists first.
const RECENT: usize = 3;

/// The window's scale while a long press peeks at a theme on it.
const PEEK_SCALE: f32 = 0.72;

/// Room between the peeked window and its menu (px).
const PEEK_GAP: f32 = 12.0;

/// The peek menu's height (two rows and the menu's padding, px): the window
/// and the menu center together on the screen.
const PEEK_MENU: f32 = 104.0;

/// What the phone's Appearance page keeps for the session (`Prefs::look`;
/// Settings keeps no list of themes used).
#[derive(Default)]
pub struct Look {
	/// The themes kept lately, newest first (at most [`RECENT`]): the list
	/// marks them Recent and lists them first.
	recent: Vec<String>,
	/// The theme (catalog index) a long press peeks at while its menu shows.
	peek:   Option<usize>,
}

/// The phone page's automation state: the Recent themes and the one peeked
/// at.
pub(super) fn state(app: &Tern) -> Value {
	let look = &app.prefs.look;
	json!({
		"recent": look.recent,
		"peek": look.peek.and_then(|i| app.session.themes.get(i)).map(|t| t.name.clone()),
	})
}

/// The phone's head of the page: the specimen pinned on top, the System /
/// Light / Dark segment, then the themes of the appearance it shows; returns
/// the section the text rows go on in.
fn phone_head(app: &mut Tern) -> NodeId {
	let sec = section(app, &stencil_i18n::tr!("prefs.appearance.appearance"));
	let ctl = appearance(app, sec);
	segment_icons(app, ctl);
	// Search lists rows: no specimen among them.
	if app.prefs.kit.query().is_empty() {
		specimen(app, sec);
	}
	let sec = section(app, &stencil_i18n::tr!("prefs.appearance.theme"));
	theme_list(app, sec);
	section(app, &stencil_i18n::tr!("prefs.appearance.text"))
}

/// Leads the Appearance segment's choices (System, Light, Dark, in that
/// order) with their icons.
fn segment_icons(app: &mut Tern, ctl: NodeId) {
	let ui = &mut app.ui;
	let Some(seg) = find(ui, ctl, "pf-seg") else {
		return;
	};
	ui.add_class(seg, "ph-ap-seg");
	let buttons: Vec<NodeId> = ui
		.children(seg)
		.iter()
		.copied()
		.filter(|&child| !ui.has_class(child, "mthumb"))
		.collect();
	for (i, button) in buttons.into_iter().enumerate() {
		let icon = match i {
			0 => ui!(ui, button => <i:monitor/>).root,
			1 => ui!(ui, button => <i:sun/>).root,
			_ => ui!(ui, button => <i:moon/>).root,
		};
		ui.set_attr(icon, "aria-hidden", "true");
		let first = ui.children(button).first().copied();
		ui.insert_before(button, icon, first);
	}
}

/// The specimen pinned over the page as it scrolls: a slice of the app in
/// the theme shown (the root's colors): a prompt and `git log` in the
/// theme's ANSI colors, an omp reply with a code chip and the composer; the
/// kept theme's name under it. Placed before the Appearance section `sec`.
fn specimen(app: &mut Tern, sec: NodeId) {
	let Some(section) = app.ui.parent(sec) else {
		return;
	};
	let Some(into) = app.ui.parent(section) else {
		return;
	};
	let name = kept_name(app);
	let ui = &mut app.ui;
	let pv = ui!(ui, into =>
		<div class="ph-ap-pv">
			<div class="ph-ap-card" aria-hidden="true">
				<div class="ph-ap-bar">
					<span class="ph-ap-mark"><i:terminal/></span>
					<b>"stencil"</b>
					<i:search/>
				</div>
				<div class="ph-ap-term">
					<div class="ph-ap-pr"><span class="dir">"~/work/stencil"</span><span class="br">{stencil_i18n::tr!("prefs.appearance.main_1")}</span></div>
					<div class="ph-ap-ln"><span class="go">"› "</span>{stencil_i18n::tr!("prefs.appearance.git_log_oneline_3")}</div>
					<div class="ph-ap-ln"><span class="sha">"a3b457c13"</span>{stencil_i18n::tr!("prefs.appearance.refactor_restructured_core_ui")}</div>
					<div class="ph-ap-ln"><span class="sha">"10c160319"</span>{stencil_i18n::tr!("prefs.appearance.feat_added_touch_based_access")}</div>
					<div class="ph-ap-ln"><span class="sha">"83d219fd2"</span>{stencil_i18n::tr!("prefs.appearance.feat_unified_interface_components")}</div>
				</div>
				<div class="ph-ap-omp">
					"Shipped. The fix is in "<code>"composer.rs"</code>", "<span class="ok">"+12"</span>" "<span class="bad">"−3"</span>"."
				</div>
				<div class="ph-ap-cmp">
					<span class="ph">{stencil_i18n::tr!("prefs.appearance.ask_omp")}</span>
					<span class="chip">"opus"</span>
					<span class="chip">"high"</span>
					<span class="send"/>
				</div>
			</div>
			<div class="ph-ap-cap"><span>{stencil_i18n::tr!("prefs.appearance.preview")}</span><span ref=name class="ph-ap-name">{name}</span></div>
		</div>
	)
	.root;
	ui.insert_before(into, pv, Some(section));
}

/// The kept theme's name for the appearance shown.
fn kept_name(app: &Tern) -> String {
	let themes = &app.session.themes;
	themes
		.get(app.session.theme(app.dark_slot()))
		.map_or_default(|t| t.name.clone())
}

/// Whether Tern keeps a theme of its own for appearance `dark` (else it
/// follows omp's choice).
const fn pinned(app: &Tern, dark: bool) -> bool {
	let s = &app.session.settings;
	if dark {
		s.theme_dark.is_some()
	} else {
		s.theme_light.is_some()
	}
}

/// The themes of the appearance shown as full-width rows: Following omp,
/// then the Recent ones, then the rest. A tap keeps one; a long press peeks
/// at it on the whole window ([`peek`]). The section's title counts the
/// themes of each appearance.
fn theme_list(app: &mut Tern, sec: NodeId) {
	let dark = app.dark_slot();
	let themes = &app.session.themes;
	let kept = pinned(app, dark).then(|| app.session.theme(dark));
	let rows =
		listed(themes.iter().map(|t| (t.name.as_str(), t.dark)), dark, &app.prefs.look.recent);
	let darks = themes.iter().filter(|t| t.dark).count();
	let (yours, lights) =
		(themes.iter().filter(|t| t.path.is_some()).count(), themes.iter().len() - darks);
	let mut counts = vec![(format!("Dark {darks}"), dark), (format!("Light {lights}"), !dark)];
	if yours > 0 {
		counts.push((format!("yours {yours}"), false));
	}
	// omp's choice for this appearance: what Following omp shows.
	let omp = |dark| themes.get(themes.chosen(dark, None));
	let follow = format!(
		"{} when dark, {} when light",
		omp(true).map_or("", |t| t.name.as_str()),
		omp(false).map_or("", |t| t.name.as_str())
	);
	let entries: Vec<(Option<usize>, String, Option<String>, crate::themes::Variant)> =
		std::iter::once(omp(dark).map(|t| {
			(
				None,
				stencil_i18n::tr!("prefs.appearance.following_omp").into_owned(),
				Some(follow),
				t.variant,
			)
		}))
		.flatten()
		.chain(rows.into_iter().filter_map(|(i, recent)| {
			let t = themes.get(i)?;
			Some((
				Some(i),
				t.name.clone(),
				recent.then(|| stencil_i18n::tr!("prefs.appearance.recent").into_owned()),
				t.variant,
			))
		}))
		.collect();

	let ui = &mut app.ui;
	if let Some(head) = ui.parent(sec).and_then(|s| ui.children(s).first().copied()) {
		ui.add_class(head, "ph-ap-head");
		let cnt = ui!(ui, head => <span class="ph-ap-cnt"/>).root;
		for (n, (text, on)) in counts.into_iter().enumerate() {
			if n > 0 {
				ui!(ui, cnt => <span class="sep">" · "</span>);
			}
			ui!(ui, cnt => <span class:on={on}>{text}</span>);
		}
	}
	let list = ui!(ui, sec => <div class="ph-ap-list" role="radiogroup" aria-label={stencil_i18n::tr!("prefs.appearance.themes")}/>).root;
	for (index, name, sub, variant) in entries {
		let on = index == kept;
		let r = ui!(ui, list =>
			<button class="ph-ap-r tp-press" class:on={on} role="radio" aria-checked={on.to_string()}
				aria-label={name.clone()}
				on:click={move |app: &mut Tern, _| keep(app, index, Haptic::Selection)}>
				<span ref=sw class="ph-ap-sw" aria-hidden="true">
					<span ref=fg class="ph-ap-fg">{stencil_i18n::tr!("prefs.appearance.aa")}</span>
					<span ref=dots class="ph-ap-dots"/>
				</span>
				<span ref=tx class="ph-ap-tx"><span class="ph-ap-n">{name}</span></span>
				<i:check/>
			</button>
		);
		if let Some(sub) = sub {
			ui!(ui, r.tx => <span class="ph-ap-s">{sub}</span>);
		}
		if let Some(i) = index {
			ui.set_attr(r.root, "data-i", i.to_string());
			ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
				// A long press arrives as a secondary press.
				if ev.button == PointerButton::Secondary {
					ev.prevent();
					ev.stop();
					peek(app, i);
				}
			});
		}
		ui.set_style(
			r.sw,
			InlineStyle::new().with(P::BackgroundColor, Rgba::from(variant.background)),
		);
		ui.set_style(r.fg, InlineStyle::new().with(P::Color, Rgba::from(variant.foreground)));
		for color in variant.swatch().into_iter().take(5) {
			let dot = ui!(ui, r.dots => <i/>).root;
			ui.set_style(dot, InlineStyle::new().with(P::BackgroundColor, Rgba::from(color)));
		}
	}
}

/// The phone list's order for appearance `dark` out of the catalog's
/// `(name, dark)` themes: the catalog indices of that appearance's themes,
/// the `recent` ones first (newest first), then the rest in catalog order;
/// each with whether it is recent.
fn listed<'a>(
	themes: impl Iterator<Item = (&'a str, bool)>,
	dark: bool,
	recent: &[String],
) -> Vec<(usize, bool)> {
	let mut rows: Vec<(usize, Option<usize>)> = themes
		.enumerate()
		.filter(|&(_, (_, d))| d == dark)
		.map(|(i, (name, _))| (i, recent.iter().position(|r| r == name)))
		.collect();
	rows.sort_by_key(|&(i, at)| (at.unwrap_or(usize::MAX), i));
	rows.into_iter().map(|(i, at)| (i, at.is_some())).collect()
}

/// Puts theme `name` first among the `recent` ones, keeping [`RECENT`].
fn remember(recent: &mut Vec<String>, name: &str) {
	recent.retain(|r| r != name);
	recent.insert(0, name.to_owned());
	recent.truncate(RECENT);
}

/// Keeps theme `index` for the appearance shown (`None`: follows omp's
/// choice again) and ends any preview: the whole window retints, the rows'
/// check and the specimen's name update in place (the list keeps its order
/// until the page is built again). `feel` plays when the kept theme changed
/// (a success always: Use from the peek).
fn keep(app: &mut Tern, index: Option<usize>, feel: Haptic) {
	let dark = app.dark_slot();
	let was = pinned(app, dark).then(|| app.session.theme(dark));
	match index {
		Some(i) => {
			let Some(name) = app.session.themes.get(i).map(|t| t.name.clone()) else {
				return;
			};
			app.session.set_theme(dark, i);
			remember(&mut app.prefs.look.recent, &name);
		},
		None => app.session.follow_omp_themes(),
	}
	app.prefs.preview = None;
	super::seen(app);
	let kept = pinned(app, dark).then(|| app.session.theme(dark));
	let doc = app.prefs.kit.doc();
	if let Some(list) = find(&app.ui, doc, "ph-ap-list") {
		for row in app.ui.children(list).to_vec() {
			let on = index_of(app, row) == kept;
			app.ui.toggle_class(row, "on", on);
			app.ui.set_attr(row, "aria-checked", on.to_string());
		}
	}
	if let Some(label) = find(&app.ui, doc, "ph-ap-name") {
		let name = kept_name(app);
		app.ui.set_text(label, &name);
	}
	if was != kept || feel != Haptic::Selection {
		touch::haptic(app, feel);
	}
	app.render();
}

/// A long press on theme `index`'s row: the sheet fades away to show the
/// window itself in that theme, scaled down to a card, with a menu under it
/// to use the theme or copy its name. Choosing, or a tap anywhere else,
/// ends the peek ([`end_peek`]).
fn peek(app: &mut Tern, index: usize) {
	let Some(name) = app.session.themes.get(index).map(|t| t.name.clone()) else {
		return;
	};
	let (w, h) = (app.ui.viewport.w, app.ui.viewport.h);
	let card = h * PEEK_SCALE;
	let top = ((h - card - PEEK_GAP - PEEK_MENU) / 2.0).max(PEEK_GAP);
	let html = app.ui.root();
	app.ui
		.style(html)
		.var("--ph-ap-y", format!("{top}px").as_str())
		.var("--ph-ap-s", PEEK_SCALE.to_string().as_str());
	app.ui.add_class(html, "ph-ap-peek");
	app.prefs.look.peek = Some(index);
	app.prefs.preview = Some(index);
	touch::haptic(app, Haptic::Medium);
	let copied = name.clone();
	Menu::default()
		.class("ph-ap-menu")
		.label(format!("Peek at {name}"))
		.item(
			MenuItem::new(format!("Use {name}"))
				.lead(Icon::Check)
				.on_click(move |app: &mut Tern| keep(app, Some(index), Haptic::Success)),
		)
		.item(
			MenuItem::new(stencil_i18n::tr!("prefs.appearance.copy_name"))
				.lead(Icon::Copy)
				.on_click(move |app: &mut Tern| {
					app.ui.copy(copied.clone());
					stencil_kit::toast(
						&mut app.ui,
						&stencil_i18n::tr!("prefs.appearance.copied"),
						&copied,
					);
				}),
		)
		.on_close(end_peek)
		.open_at(&mut app.ui, w * (1.0 - PEEK_SCALE) / 2.0, top + card + PEEK_GAP);
	app.render();
}

/// Ends the peek: the window shows the kept theme at full size again under
/// the sheet. The menu gave focus back to what had it (the page's Back):
/// after a touch no focus ring shows, so nothing keeps it.
fn end_peek(app: &mut Tern) {
	let Some(index) = app.prefs.look.peek.take() else {
		return;
	};
	app.ui.blur();
	if app.prefs.preview == Some(index) {
		app.prefs.preview = None;
	}
	let html = app.ui.root();
	app.ui.remove_class(html, "ph-ap-peek");
	app.render();
}

#[cfg(all(test, native))]
mod tests {
	use std::path::PathBuf;

	use stencil_math::Vec2;
	use stencil_ui::{InputEvent, Modifiers, Pointer, PointerButton, PointerType};

	use super::*;
	use crate::{session::Session, settings::Settings, view::prefs};

	/// The gallery's tiles wholly in its scrollport, with their catalog
	/// indices.
	fn shown(app: &mut Tern) -> Vec<(NodeId, usize)> {
		let tiles = tiles(app);
		let grid = tiles
			.first()
			.and_then(|&(tile, _)| app.ui.parent(tile))
			.expect("the gallery");
		let g = app.ui.rect(grid);
		tiles
			.into_iter()
			.filter(|&(tile, _)| {
				let r = app.ui.rect(tile);
				r.y >= g.y && r.max().y <= g.max().y
			})
			.collect()
	}

	/// Catalog-like `(name, dark)` themes.
	const THEMES: [(&str, bool); 5] =
		[("a", true), ("b", false), ("c", true), ("d", true), ("e", false)];

	#[test]
	fn the_phone_list_shows_one_appearance_with_recent_themes_first() {
		let recent = vec![String::from("d"), String::from("b")];
		assert_eq!(listed(THEMES.into_iter(), true, &recent), [(3, true), (0, false), (2, false)]);
		assert_eq!(listed(THEMES.into_iter(), false, &recent), [(1, true), (4, false)]);
		assert_eq!(listed(THEMES.into_iter(), true, &[]), [(0, false), (2, false), (3, false)]);
	}

	#[test]
	fn keeping_a_theme_puts_it_first_among_a_few_recent_ones() {
		let mut recent = Vec::new();
		for name in ["a", "b", "a", "c", "d"] {
			remember(&mut recent, name);
		}
		assert_eq!(recent, ["d", "c", "a"]);
	}

	/// The phone list's theme rows wholly on screen, with their catalog
	/// indices.
	fn phone_rows(app: &mut Tern) -> Vec<(NodeId, usize)> {
		let list = find(&app.ui, app.prefs.kit.doc(), "ph-ap-list").expect("the theme list");
		let h = app.ui.viewport.h;
		let rows: Vec<(NodeId, usize)> = app
			.ui
			.children(list)
			.iter()
			.filter_map(|&row| Some((row, index_of(app, row)?)))
			.collect();
		rows
			.into_iter()
			.filter(|&(row, _)| {
				let r = app.ui.rect(row);
				r.y >= 0.0 && r.max().y <= h
			})
			.collect()
	}

	/// On the phone a tap on a theme's row keeps it at once (checked, and
	/// Recent the next time the list is built); a long press peeks at
	/// another on the whole window, keeping nothing, until a press outside
	/// its menu ends the peek.
	#[test]
	fn a_phone_tap_keeps_a_theme_and_a_long_press_only_peeks() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		app.ui.set_viewport(390.0, 844.0, 3.0);
		crate::view::phone::Script::Phone(None)
			.run(&mut app)
			.expect("the phone shell");
		prefs::open(&mut app, Some(prefs::Page::Appearance));
		app.render();
		app.ui.update(1000.0);
		app.ui.update(2000.0);
		let dark = app.dark_slot();
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);
		let mods = Modifiers::default();

		let finger = Pointer {
			kind: PointerType::Touch,
			id: 1,
			pressure: 0.5,
			primary: true,
			..Pointer::MOUSE
		};
		let (row, index) = phone_rows(&mut app)
			.into_iter()
			.find(|&(_, i)| i != app.session.theme(dark))
			.expect("another theme's row shows");
		let r = app.ui.rect(row);
		let Vec2 { x, y } = r.center();
		let button = PointerButton::Primary;
		input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer: finger, mods });
		input(&mut app, InputEvent::PointerUp { x, y, button, pointer: finger, mods });
		app.render();
		assert_eq!(app.session.theme(dark), index, "the tap kept the row's theme");
		assert!(app.ui.has_class(row, "on"), "the row is checked");
		let name = app.session.themes.get(index).map(|t| t.name.clone());
		assert_eq!(app.prefs.look.recent.first(), name.as_ref(), "the theme is recent");

		let (row, other) = phone_rows(&mut app)
			.into_iter()
			.find(|&(_, i)| i != index)
			.expect("a third theme's row shows");
		let r = app.ui.rect(row);
		let Vec2 { x, y } = r.center();
		let button = PointerButton::Secondary;
		let pointer = Pointer::MOUSE;
		input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		input(&mut app, InputEvent::PointerUp { x, y, button, pointer, mods });
		app.render();
		assert_eq!(prefs::preview(&app), Some(other), "the window shows the peeked theme");
		assert_eq!(app.prefs.look.peek, Some(other));
		assert_eq!(app.session.theme(dark), index, "the peek kept nothing");

		let button = PointerButton::Primary;
		input(&mut app, InputEvent::PointerDown { x: 6.0, y: 6.0, button, clicks: 1, pointer, mods });
		input(&mut app, InputEvent::PointerUp { x: 6.0, y: 6.0, button, pointer, mods });
		app.render();
		assert_eq!(prefs::preview(&app), None, "the press outside ended the peek");
		assert_eq!(app.prefs.look.peek, None);
		assert_eq!(app.session.theme(dark), index, "the window keeps the tapped theme");
	}

	/// A finger dragged up from a tile pans the gallery and previews
	/// nothing, the window keeping its theme; a tap on a tile keeps that
	/// tile's theme.
	#[test]
	fn a_finger_pans_the_gallery_and_a_tap_keeps_a_theme() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		prefs::open(&mut app, Some(prefs::Page::Appearance));
		app.render();
		app.ui.update(1000.0);
		app.ui.update(2000.0);
		let dark = app.dark_slot();
		let saved = app.session.theme(dark);
		let grid = tiles(&app)
			.first()
			.and_then(|&(tile, _)| app.ui.parent(tile))
			.expect("the gallery");
		assert!(app.ui.max_scroll(grid)[1] > 0.0, "the tiles overflow the gallery");

		let pointer = Pointer {
			kind: PointerType::Touch,
			id: 1,
			pressure: 0.5,
			primary: true,
			..Pointer::MOUSE
		};
		let (button, mods) = (PointerButton::Primary, Modifiers::default());
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);

		let (tile, _) = shown(&mut app)
			.into_iter()
			.rfind(|&(_, i)| i != saved)
			.expect("a tile shows");
		let r = app.ui.rect(tile);
		let Vec2 { x, y } = r.center();
		input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		assert_eq!(prefs::preview(&app), None, "the press previews nothing");
		input(&mut app, InputEvent::PointerMove { x, y: y - 60.0, pointer, mods });
		input(&mut app, InputEvent::PointerMove { x, y: y - 120.0, pointer, mods });
		assert!(app.ui.node(grid).scroll[1] > 0.0, "the finger panned the gallery");
		input(&mut app, InputEvent::PointerUp { x, y: y - 120.0, button, pointer, mods });
		app.render();
		assert_eq!(prefs::preview(&app), None, "the pan previewed nothing");
		assert_eq!(app.session.theme(dark), saved, "the pan kept no theme");

		app.ui.update(6000.0);
		let (tile, index) = shown(&mut app)
			.into_iter()
			.find(|&(_, i)| i != saved)
			.expect("another tile shows");
		let r = app.ui.rect(tile);
		let Vec2 { x, y } = r.center();
		input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		input(&mut app, InputEvent::PointerUp { x, y, button, pointer, mods });
		app.render();
		assert_eq!(app.session.theme(dark), index, "the tap kept the tile's theme");
		assert_eq!(prefs::preview(&app), None);
	}

	/// A mouse sweeping the gallery previews each tile's theme on the window
	/// at once: no view renders again (a render clears `screens_stale`) and
	/// the chrome doesn't fade.
	#[test]
	fn a_pointer_sweep_previews_themes_without_a_render() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		prefs::open(&mut app, Some(prefs::Page::Appearance));
		app.render();
		app.ui.update(1000.0);
		app.ui.update(2000.0);
		let saved = app.session.theme(app.dark_slot());
		let sweep: Vec<(NodeId, usize)> = shown(&mut app)
			.into_iter()
			.filter(|&(tile, i)| i != saved && !app.ui.has_class(tile, "other"))
			.take(3)
			.collect();
		assert!(sweep.len() > 1, "tiles of the window's appearance show");
		let (pointer, mods) = (Pointer::MOUSE, Modifiers::default());
		for (tile, index) in sweep {
			app.wakes.screens_stale = true;
			let r = app.ui.rect(tile);
			let Vec2 { x, y } = r.center();
			Ui::handle_input(&mut app, InputEvent::PointerMove { x, y, pointer, mods });
			assert_eq!(prefs::preview(&app), Some(index), "the hovered tile previews");
			let variant = app.session.themes.get(index).map(|t| t.variant);
			assert_eq!(app.tint, variant, "the window shows the tile's colors");
			assert!(app.wakes.screens_stale, "the preview rendered no view");
			assert!(
				!stencil_effects::screen::capture_pending(&app.ui)
					&& stencil_effects::screen::playing(&app.ui).is_none(),
				"the sweep fades nothing"
			);
		}
	}

	/// A mouse press resting on a tile peeks: the settings window goes
	/// see-through with the tile's theme on the whole window, and letting go
	/// brings it back keeping nothing. A plain click keeps the theme.
	#[test]
	fn a_held_press_on_a_tile_peeks_and_keeps_nothing() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		prefs::open(&mut app, Some(prefs::Page::Appearance));
		app.render();
		stencil_window::update(&mut app, 1000.0);
		stencil_window::update(&mut app, 2000.0);
		let dark = app.dark_slot();
		let saved = app.session.theme(dark);
		let (tile, index) = shown(&mut app)
			.into_iter()
			.find(|&(tile, i)| i != saved && !app.ui.has_class(tile, "other"))
			.expect("another tile shows");
		let r = app.ui.rect(tile);
		let Vec2 { x, y } = r.center();
		let (pointer, mods, button) = (Pointer::MOUSE, Modifiers::default(), PointerButton::Primary);
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);
		let root = app.ui.root();

		input(&mut app, InputEvent::PointerMove { x, y, pointer, mods });
		input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		assert!(!app.ui.has_class(root, "tn-pf-peek"), "a press alone hides nothing");
		stencil_window::update(&mut app, 2000.0 + super::super::HOLD_MS + 50.0);
		assert!(app.ui.has_class(root, "tn-pf-peek"), "held, the settings window is see-through");
		assert_eq!(prefs::preview(&app), Some(index), "and the window wears the tile's theme");
		input(&mut app, InputEvent::PointerUp { x, y, button, pointer, mods });
		app.render();
		assert!(!app.ui.has_class(root, "tn-pf-peek"), "letting go shows the window again");
		assert_eq!(app.session.theme(dark), saved, "the peek kept nothing");

		input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		input(&mut app, InputEvent::PointerUp { x, y, button, pointer, mods });
		app.render();
		assert_eq!(app.session.theme(dark), index, "a click keeps the theme");
	}
}
