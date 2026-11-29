//! The prompt segment designer (Settings › Terminal › Prompt › Prompt
//! segments): what the native prompt bar shows, left and right, in order
//! (the `layout` part of
//! [`Settings::prompt_parts`](crate::settings::Settings::prompt_parts), one
//! layout for whichever preset; `None` shows the preset's own).
//!
//! On top a live preview: the current design with a
//! sample value for every chosen segment (each segment's
//! [`Segment::sample`]), as wide as it needs (it scrolls sideways inside the
//! sheet). Under it the Left and Right lists: each segment with its glyph,
//! name and sample value; drag one to reorder it or to move it to the other
//! side, × removes it. Under them the catalog of every segment Tern knows
//! ([`Engine::catalog`]), grouped by family with what each shows, a search
//! field over it and where a pick goes (Left or Right): a pick adds the
//! segment, a pick on one already shown removes it. "Reset to …'s
//! segments" goes back to the style's own. Every change applies at once to
//! every pane and every bar on screen.
//!
//! Keys: each list is one Tab stop; ↑↓ Home End move between its segments
//! (↑ on the first and ↓ on the last go on to the page's rows), ←→ to the
//! other list, ⌥↑↓ move the focused segment, ⌥←→ move it to the other side,
//! ⌫ or Delete removes it. In the search field ↓ enters the catalog, ⏎ picks
//! the first match, Esc clears it; in the catalog ↑↓ Home End move, ⏎ and
//! Space pick, ↑ on the first goes back to the field.
//!
//! On the phone it is one column: the preview and a `Left side (n) | Right
//! side (n)` choice stay pinned on top; the chosen side's list shows one
//! row per segment (name, id, what it shows) with a ≡ handle to drag it,
//! and a tap on a row opens its bar of tap twins (Up, Down, Move to the
//! other side, Remove). Catalog picks go to the side shown.

use std::borrow::Cow;

use stencil_kit::{
	SearchField,
	focus::{self, Axis},
	motion::{Frame, SpringAnimation, SpringCallbacks},
	prefs::{row, stack},
};
use stencil_math::{Rect, Vec2};
use stencil_prompt::{CoreFact, Engine, Family, Out, Segment};
use stencil_term::{
	Layout, PromptBar, PromptConfig, PromptStyle, ShellState, Values,
	prompt_bar::{icon_glyph, model},
};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, Key, NodeId, PointerButton, ScrollBlock, Ui,
	anim::Fill,
	css::{Length, Property as P, TransformFn},
	gfx::Size,
	ui,
};

use super::{
	Tern,
	prompt::{self, Swatch},
};
use crate::{
	settings::localized_prompt_style_label,
	view::{
		phone,
		touch::{self, Haptic},
		zoom,
	},
};

/// Pointer travel (px) before a press on a segment becomes a drag.
const DRAG_THRESHOLD: f32 = 4.0;

/// The row's element id, for [`super::open_prompt_segments`].
pub(super) const ROW_ID: &str = "tn-prompt-segments";

/// A side of the bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Side {
	/// The left side (`POWERLEVEL9K_LEFT_PROMPT_ELEMENTS`).
	#[default]
	Left,
	/// The right side.
	Right,
}

impl Side {
	/// Both, left first.
	const BOTH: [Self; 2] = [Self::Left, Self::Right];

	/// Its label.
	fn label(self) -> Cow<'static, str> {
		match self {
			Self::Left => stencil_i18n::tr!("prefs.segments.left"),
			Self::Right => stencil_i18n::tr!("prefs.segments.right"),
		}
	}

	/// Its `data-side` value.
	const fn key(self) -> &'static str {
		match self {
			Self::Left => "left",
			Self::Right => "right",
		}
	}

	/// The other side.
	const fn other(self) -> Self {
		match self {
			Self::Left => Self::Right,
			Self::Right => Self::Left,
		}
	}

	/// Its index in [`Side::BOTH`].
	const fn index(self) -> usize {
		match self {
			Self::Left => 0,
			Self::Right => 1,
		}
	}

	/// Its list in `layout`.
	const fn of(self, layout: &Layout) -> &Vec<String> {
		match self {
			Self::Left => &layout.left,
			Self::Right => &layout.right,
		}
	}

	/// Its list in `layout`, to change.
	const fn of_mut(self, layout: &mut Layout) -> &mut Vec<String> {
		match self {
			Self::Left => &mut layout.left,
			Self::Right => &mut layout.right,
		}
	}
}

// ------------------------------------------------------------- the layout

/// Where `name` is in `layout`: its side and index.
fn find(layout: &Layout, name: &str) -> Option<(Side, usize)> {
	Side::BOTH.into_iter().find_map(|side| {
		side
			.of(layout)
			.iter()
			.position(|n| n == name)
			.map(|at| (side, at))
	})
}

/// Moves `name` to `side` at index `to` (clamped), taking it from wherever
/// it was; a bar shows each segment once.
fn place(layout: &mut Layout, name: &str, side: Side, to: usize) {
	if let Some((from, at)) = find(layout, name) {
		from.of_mut(layout).remove(at);
	}
	let list = side.of_mut(layout);
	list.insert(to.min(list.len()), name.to_owned());
}

/// Moves `name` one slot up (`up`) or down its side; returns where it
/// lands, `None` when it is already at that end (or not shown).
fn step(layout: &mut Layout, name: &str, up: bool) -> Option<(Side, usize)> {
	let (side, at) = find(layout, name)?;
	let to = if up { at.checked_sub(1)? } else { at + 1 };
	if to >= side.of(layout).len() {
		return None;
	}
	side.of_mut(layout).swap(at, to);
	Some((side, to))
}

/// Removes `name` from `layout`.
fn remove(layout: &mut Layout, name: &str) {
	for side in Side::BOTH {
		side.of_mut(layout).retain(|n| n != name);
	}
}

/// What to store for `layout` under `style`: `None` when it is the style's
/// own, so the style's segments keep following the style.
fn stored(layout: Layout, style: PromptStyle) -> Option<Layout> {
	(layout != style.parts().layout).then_some(layout)
}

/// The layout the bars show: the user's, else the preset's.
fn current(app: &Tern) -> Layout {
	app.session.settings.prompt_config().resolve().layout
}

// ------------------------------------------------------------- the catalog

/// The catalog entry named `name`.
fn segment(name: &str) -> Option<&'static dyn Segment> {
	Engine::catalog().iter().copied().find(|s| s.name() == name)
}

/// What the designer shows for an element: its title, what it shows and
/// its family; an element this Tern doesn't know keeps its name.
fn describe(name: &str) -> (Cow<'static, str>, Cow<'static, str>, Option<Family>) {
	segment(name).map_or_else(
		|| {
			(
				Cow::Owned(name.to_owned()),
				stencil_i18n::tr!("prefs.segments.unknown_segment"),
				None,
			)
		},
		|s| (s.title(), s.about(), Some(s.family())),
	)
}

/// The p10k icon of an element whose value is a core fact or the shell's
/// state (their samples carry none).
const fn core_icon(name: &str) -> Option<&'static str> {
	Some(match name.as_bytes() {
		b"os_icon" => "APPLE_ICON",
		b"dir" => "HOME_SUB_ICON",
		b"vcs" => "VCS_GIT_ICON",
		b"direnv" => "DIRENV_ICON",
		b"virtualenv" | b"anaconda" => "PYTHON_ICON",
		b"node_version" => "NODE_ICON",
		b"go_version" => "GO_ICON",
		b"rust_version" => "RUST_ICON",
		b"context" => "SSH_ICON",
		b"time" => "TIME_ICON",
		b"status" => "OK_ICON",
		b"command_execution_time" => "EXECUTION_TIME_ICON",
		b"background_jobs" => "BACKGROUND_JOBS_ICON",
		_ => return None,
	})
}

/// The nerd-font glyph a segment draws with, if it has one.
fn glyph(name: &str) -> Option<String> {
	let icon = match segment(name).map(|s| s.sample()) {
		Some(Out::Segments(segments)) => segments
			.into_iter()
			.map(|s| s.icon)
			.find(|icon| !icon.is_empty()),
		_ => None,
	};
	icon
		.as_deref()
		.or_else(|| core_icon(name))
		.and_then(icon_glyph)
		.filter(|g| !g.trim().is_empty())
}

/// The icon standing for `family` (a segment without a glyph, the
/// catalog's headings).
const fn family_icon(family: Option<Family>) -> Icon {
	match family {
		Some(Family::Core) | None => Icon::Terminal,
		Some(Family::Languages) => Icon::Code,
		Some(Family::Cloud) => Icon::Globe,
		Some(Family::System) => Icon::Gauge,
		Some(Family::Environment) => Icon::Box,
	}
}

/// A segment's sample value as one line of text (the lists show it beside
/// its name).
fn sample_text(name: &str) -> String {
	let Some(out) = segment(name).map(|s| s.sample()) else {
		return String::new();
	};
	match out {
		Out::Segments(segments) => segments
			.iter()
			.map(|s| s.content.trim())
			.filter(|c| !c.is_empty())
			.collect::<Vec<_>>()
			.join(" "),
		Out::Core(fact) => match fact {
			CoreFact::Dir(dir) => {
				let mut text = dir.root;
				for part in &dir.parts {
					if !text.ends_with(dir.sep.as_str()) {
						text.push_str(&dir.sep);
					}
					text.push_str(part);
				}
				text
			},
			CoreFact::Vcs(vcs) => vcs.map_or_default(|v| v.branch),
			CoreFact::Direnv(on) => String::from(if on { "on" } else { "" }),
			CoreFact::Context(c) if c.host.is_empty() => c.user,
			CoreFact::Context(c) => format!("{}@{}", c.user, c.host),
			CoreFact::Os(v)
			| CoreFact::Venv(v)
			| CoreFact::Conda(v)
			| CoreFact::Node(v)
			| CoreFact::Go(v)
			| CoreFact::Rust(v)
			| CoreFact::Time(v) => v,
		},
		// The shell's own state: the preview's.
		Out::Hidden => String::from(match name {
			"status" => "1",
			"command_execution_time" => "2.3s",
			"background_jobs" => "1",
			"vi_mode" => "INSERT",
			_ => "",
		}),
	}
}

/// A prompt showing a sample value for every one of `elements`: the
/// picker's fixed prompt ([`model::sample`]) with each segment's
/// [`Segment::sample`] over it (in vi insert mode, so `vi_mode` shows).
fn sampled(elements: &[String]) -> (ShellState, Values) {
	let (mut state, mut values) = model::sample();
	for name in elements {
		if let Some(out) = segment(name).map(|s| s.sample()) {
			out.apply(name, &mut values);
		}
	}
	if elements.iter().any(|e| e == "vi_mode") {
		state.vi = String::from("insert");
	}
	(state, values)
}

/// The preview's bar: the design `config` (Classic's for "Your p10k
/// config") with `layout`, every segment sampled, on the terminals'
/// background `dark`.
fn preview_bar(config: &PromptConfig, layout: Layout, dark: prompt::Look) -> PromptBar {
	let elements: Vec<String> = layout.left.iter().chain(&layout.right).cloned().collect();
	let (state, values) = sampled(&elements);
	let mut config = config.clone();
	if config.style == PromptStyle::Imported {
		config.style = PromptStyle::Classic;
	}
	config.parts.layout = Some(layout);
	prompt::render(&config, &state, &values, dark)
}

/// Whether `entry` matches the search `query` (lowercase words, each in its
/// name, title, what it shows or its family).
fn matches(query: &str, name: &str, title: &str, about: &str, family: &str) -> bool {
	let hay = format!("{name} {title} {about} {family}").to_lowercase();
	query.split_whitespace().all(|word| hay.contains(word))
}

// ------------------------------------------------------------- the view

/// A press on a segment that may become a drag.
struct Press {
	/// The segment.
	name:   String,
	/// Its side and index when pressed.
	from:   (Side, usize),
	/// The pointer when pressed.
	start:  Vec2,
	/// Every segment's top in each list when pressed, then the bottom of
	/// the last (window px), to find where the pointer drops.
	slots:  [Vec<f32>; 2],
	/// Each list's box when pressed.
	boxes:  [Rect; 2],
	/// Lifted past [`DRAG_THRESHOLD`].
	lifted: bool,
	/// Where it would drop now.
	to:     (Side, usize),
	/// Drops stay in its own list (the phone shows one side at a time).
	own:    bool,
}

/// The mounted designer.
#[derive(Default)]
pub struct Designer {
	/// Its row (`.pf-row`).
	row:     Option<NodeId>,
	/// The preview.
	preview: Option<Swatch>,
	/// The Left and Right lists.
	lists:   [Option<NodeId>; 2],
	/// The lists' counts.
	counts:  [Option<NodeId>; 2],
	/// The catalog's list.
	catalog: Option<NodeId>,
	/// The search field.
	find:    Option<NodeId>,
	/// The foot: the reset button or what the lists show.
	foot:    Option<NodeId>,
	/// The search, lowercase.
	query:   String,
	/// Where a pick from the catalog goes.
	side:    Side,
	/// A press on a segment.
	press:   Option<Press>,
	/// The font zoom the preview was mounted at.
	zoom:    f32,
	/// The background the preview was drawn for.
	dark:    prompt::Look,
	/// The designer (`.tn-sd`), whose `data-show` picks the side the phone
	/// shows.
	root:    Option<NodeId>,
	/// The phone's Left side and Right side choices.
	tabs:    [Option<NodeId>; 2],
	/// The segment whose tap bar is open (phone).
	open:    Option<String>,
	/// Built for the phone shell.
	phone:   bool,
}

/// Builds the designer's row into section `sec`.
pub fn build(app: &mut Tern, sec: NodeId) {
	let hint = stencil_i18n::tr!("prefs.segments.hint");
	let ctl = row(app, sec, &stencil_i18n::tr!("prefs.segments.prompt_segments"), &hint);
	stack(app, ctl);
	let side = app.prefs.segments.side;
	let query = app.prefs.segments.query.clone();
	let (zoom, dark) = (zoom::factor(app), prompt::look(app));
	let on_phone = phone::on(app);
	let open = app.prefs.segments.open.clone();
	let settings = &app.session.settings;
	let bar = preview_bar(&settings.prompt_config(), current(app), dark);
	let ui = &mut app.ui;
	let holder = ui.parent(ctl);
	if let Some(holder) = holder {
		// Search finds the segments by name too.
		let names: Vec<_> = Engine::catalog().iter().map(|s| s.title()).collect();
		let q = format!("prompt segments {hint} {}", names.join(" ")).to_lowercase();
		ui.set_attr(holder, "data-q", q);
		ui.set_attr(holder, "id", ROW_ID);
	}
	let r = ui!(ui, ctl =>
		<div class="tn-sd">
			<div ref=pv class="tn-sd-pv" role="img" aria-label={stencil_i18n::tr!("prefs.segments.preview_of_the_prompt_bar")}>
				<span ref=sw class="tn-ps-sw tn-sd-sw"/>
			</div>
			<div ref=cols class="tn-sd-cols"/>
			<div class="tn-sd-cat">
				<div class="tn-sd-find">
					<span ref=find_slot class="tn-sd-q"/>
					<div ref=to class="pf-seg tn-sd-to" role="radiogroup" aria-label={stencil_i18n::tr!("prefs.segments.add_to")}/>
				</div>
				<div ref=catalog class="tn-sd-catlist" role="listbox" aria-label={stencil_i18n::tr!("prefs.segments.segments_to_add")}
					aria-multiselectable="true" on:keydown={catalog_key}/>
			</div>
			<div ref=foot class="tn-sd-foot"/>
		</div>
	);
	let find = SearchField::default()
		.label(stencil_i18n::tr!("prefs.segments.find_segments"))
		.placeholder(stencil_i18n::tr!("prefs.segments.find_segments"))
		.value(&query)
		.on_input(find_input)
		.mount(ui, r.find_slot);
	ui.on(find.input, EventKind::KeyDown, find_key);
	let mut lists = [None; 2];
	let mut counts = [None; 2];
	for each in Side::BOTH {
		let label = stencil_i18n::tr!(
			"prefs.segments.side_segments",
			side = stencil_i18n::Arg::display(&(each.label()))
		);
		let c = ui!(ui, r.cols =>
			<div class="tn-sd-side" data-side={each.key()}>
				<div class="tn-sd-sh"><span>{each.label()}</span><span ref=n class="n"/></div>
				<div ref=list class="tn-sd-list" role="listbox" aria-label={label}
					data-side={each.key()} on:keydown={list_key} on:pointerdown={press}
					on:pointermove={follow} on:pointerup={release}/>
			</div>
		);
		lists[each.index()] = Some(c.list);
		counts[each.index()] = Some(c.n);
		let on = each == side;
		ui!(ui, r.to =>
			<button class:on={on} role="radio" aria-checked={on.to_string()}
				title={stencil_i18n::tr!("prefs.segments.picks_go_to_the_side_side", side = stencil_i18n::Arg::display(&(each.label().to_lowercase())))}
				on:click={move |app: &mut Tern, ev: &mut Event| choose_side(app, each, ev.current)}>
				{each.label()}
			</button>
		);
	}
	stencil_kit::slide_thumb(ui, r.to);
	focus::roving(ui, r.to, Axis::Row);
	let tabs = if on_phone {
		phone_top(ui, r.root, r.pv, r.cols, side)
	} else {
		[None; 2]
	};
	let preview = Swatch::mount(ui, r.sw, bar, zoom, resized);
	app.prefs.segments = Designer {
		row: holder,
		preview: Some(preview),
		lists,
		counts,
		catalog: Some(r.catalog),
		find: Some(find.input),
		foot: Some(r.foot),
		query,
		side,
		press: None,
		zoom,
		dark,
		root: Some(r.root),
		tabs,
		open,
		phone: on_phone,
	};
	fill_catalog(app);
	refresh(app, None);
}

/// The phone's pinned top (the preview over the Left side | Right side
/// choice) and the hint over the list with its Add segment button, put
/// into designer `root` around preview `pv` and before the lists `cols`.
/// Returns the two side choices.
fn phone_top(
	ui: &mut Ui<Tern>,
	root: NodeId,
	pv: NodeId,
	cols: NodeId,
	side: Side,
) -> [Option<NodeId>; 2] {
	ui.set_attr(root, "data-show", side.key());
	let t = ui!(ui, root =>
		<div class="tn-sd-top">
			<div ref=tabs class="tn-sd-tabs" role="radiogroup" aria-label={stencil_i18n::tr!("prefs.segments.side_shown")}/>
		</div>
	);
	ui.insert_before(root, t.root, Some(cols));
	ui.insert_before(t.root, pv, Some(t.tabs));
	let mut out = [None; 2];
	for each in Side::BOTH {
		let on = each == side;
		let b = ui!(ui, t.tabs =>
			<button class="tp-press" class:on={on} role="radio" aria-checked={on.to_string()}
				data-side={each.key()}
				on:click={move |app: &mut Tern, _| show_side(app, each)}/>
		);
		out[each.index()] = Some(b.root);
	}
	focus::roving(ui, t.tabs, Axis::Row);
	let h = ui!(ui, root =>
		<div class="tn-sd-hint">
			<span>{stencil_i18n::tr!("prefs.segments.drag_or_tap_a_row_to_move")}</span>
			<button class="tp-press tp-btn" on:click={|app: &mut Tern, _| add_segment(app)}>
				"+ Add segment"
			</button>
		</div>
	);
	ui.insert_before(root, h.root, Some(cols));
	out
}

/// Shows `side`'s list on the phone; catalog picks go there too.
fn show_side(app: &mut Tern, side: Side) {
	let d = &mut app.prefs.segments;
	if d.side == side {
		return;
	}
	d.side = side;
	d.open = None;
	let (root, tabs) = (d.root, d.tabs);
	let ui = &mut app.ui;
	if let Some(root) = root {
		ui.set_attr(root, "data-show", side.key());
	}
	for each in Side::BOTH {
		if let Some(tab) = tabs[each.index()] {
			ui.toggle_class(tab, "on", each == side);
			ui.set_attr(tab, "aria-checked", (each == side).to_string());
		}
	}
	touch::haptic(app, Haptic::Selection);
	refresh(app, None);
	app.render();
}

/// Brings the catalog's search into view and focuses it (the phone's
/// Add segment).
fn add_segment(app: &mut Tern) {
	let Some(find) = app.prefs.segments.find else {
		return;
	};
	app.ui.scroll_into_view(find, ScrollBlock::Start);
	focus::focus(&mut app.ui, find);
	app.render();
}

/// Fills the catalog: every segment by family, those already shown checked.
fn fill_catalog(app: &mut Tern) {
	let Some(catalog) = app.prefs.segments.catalog else {
		return;
	};
	let ui = &mut app.ui;
	ui.clear_children(catalog);
	for family in Family::ALL {
		let title = family.title();
		let group = ui!(ui, catalog =>
			<div class="tn-sd-fam" role="group" aria-label={title.clone()} data-family={title.clone()}>
				<div ref=head class="tn-sd-fh" aria-hidden="true"><span>{title}</span></div>
			</div>
		);
		let icon = Component::<Tern>::mount(family_icon(Some(family)), ui, group.head).root;
		ui.set_attr(icon, "aria-hidden", "true");
		let first = ui.children(group.head).first().copied();
		ui.insert_before(group.head, icon, first);
		for seg in Engine::catalog().iter().filter(|s| s.family() == family) {
			let name = seg.name();
			let (title, about) = (seg.title(), seg.about());
			let r = ui!(ui, group.root =>
				<div class="tn-sd-c" role="option" aria-selected="false" tabindex="-1"
					aria-label={title.clone()} title={about.clone()} data-name={name}
					on:click={move |app: &mut Tern, _| toggle(app, name)}>
					<span ref=gl class="gl" aria-hidden="true"/>
					<span class="tx">
						<span class="t">{title}<span class="nm">{name}</span></span>
						<span class="a">{about}</span>
					</span>
					<span class="at"/>
				</div>
			);
			mount_glyph(ui, r.gl, name, Some(family));
		}
	}
	ui!(ui, catalog => <div class="tn-sd-nomatch">{stencil_i18n::tr!("prefs.segments.no_segment_matches")}</div>);
	filter(app);
}

/// Puts `name`'s glyph (else its family's icon) into `el`.
fn mount_glyph(ui: &mut Ui<Tern>, el: NodeId, name: &str, family: Option<Family>) {
	if let Some(g) = glyph(name) {
		ui.set_text(el, &g);
	} else {
		ui.add_class(el, "ico-gl");
		Component::<Tern>::mount(family_icon(family), ui, el);
	}
}

/// Shows the catalog entries matching the search, and the families with
/// any.
fn filter(app: &mut Tern) {
	let d = &app.prefs.segments;
	let Some(catalog) = d.catalog else {
		return;
	};
	let query = d.query.clone();
	let ui = &mut app.ui;
	let groups: Vec<NodeId> = ui
		.children(catalog)
		.iter()
		.copied()
		.filter(|&g| ui.has_class(g, "tn-sd-fam"))
		.collect();
	for group in groups {
		let family = attr(ui, group, "data-family").unwrap_or_default();
		let mut any = false;
		for row in ui.children(group).to_vec() {
			let Some(name) = attr(ui, row, "data-name") else {
				continue;
			};
			let (title, about, _) = describe(&name);
			let hit = matches(&query, &name, &title, &about, &family);
			ui.toggle_class(row, "gone", !hit);
			any |= hit;
		}
		ui.toggle_class(group, "gone", !any);
	}
	let none = catalog_rows(ui, catalog).is_empty();
	ui.toggle_class(catalog, "none", none);
}

/// The catalog's rows the search shows, in order.
fn catalog_rows(ui: &Ui<Tern>, catalog: NodeId) -> Vec<NodeId> {
	ui.children(catalog)
		.iter()
		.filter(|&&g| !ui.has_class(g, "gone"))
		.flat_map(|&g| ui.children(g).to_vec())
		.filter(|&r| ui.has_class(r, "tn-sd-c") && !ui.has_class(r, "gone"))
		.collect()
}

/// Shows the layout: refills the lists, marks the catalog, redraws the
/// preview and sets the foot; then focuses `focus` (a side and index) in
/// its list.
fn refresh(app: &mut Tern, focus_at: Option<(Side, usize)>) {
	let layout = current(app);
	let settings = &app.session.settings;
	let (style, custom) = (settings.prompt_style, settings.prompt_parts.layout.is_some());
	let off = !settings.native_prompt || style == PromptStyle::Imported;
	let d = &app.prefs.segments;
	let (lists, counts, catalog, foot, row) = (d.lists, d.counts, d.catalog, d.foot, d.row);
	let (tabs, on_phone) = (d.tabs, d.phone);
	// The open tap bar's segment, while it is still shown.
	let open = d.open.clone().filter(|name| find(&layout, name).is_some());
	app.prefs.segments.open.clone_from(&open);
	let ui = &mut app.ui;
	if let Some(row) = row {
		ui.toggle_class(row, "off", off);
	}
	for side in Side::BOTH {
		let (Some(list), Some(count)) = (lists[side.index()], counts[side.index()]) else {
			continue;
		};
		let names = side.of(&layout);
		ui.set_text(count, names.len().format_into(&mut std::fmt::NumBuffer::new()));
		if let Some(tab) = tabs[side.index()] {
			ui.set_text(
				tab,
				&stencil_i18n::tr!(
					"prefs.segments.side_side_count",
					side = stencil_i18n::Arg::display(&(side.label())),
					count = stencil_i18n::Arg::display(&(names.len()))
				),
			);
		}
		ui.clear_children(list);
		for (at, name) in names.iter().enumerate() {
			if on_phone {
				let bar = open.as_deref() == Some(name.as_str());
				phone_item(ui, list, side, at, names.len(), name, bar);
			} else {
				item(ui, list, side, at, name);
			}
		}
		if names.is_empty() {
			let none = stencil_i18n::tr!(
				"prefs.segments.nothing_on_the_side",
				side = stencil_i18n::Arg::display(&(side.label().to_lowercase()))
			);
			ui!(ui, list => <div class="tn-sd-none" aria-hidden="true">{none}</div>);
		}
		focus::rove(ui, list);
	}
	if let Some(catalog) = catalog {
		for group in ui.children(catalog).to_vec() {
			for r in ui.children(group).to_vec() {
				let Some(name) = attr(ui, r, "data-name") else {
					continue;
				};
				let at = find(&layout, &name).map(|(side, _)| side);
				ui.toggle_class(r, "on", at.is_some());
				ui.set_attr(r, "aria-selected", at.is_some().to_string());
				if let Some(&mark) = ui.children(r).last() {
					ui.set_text(mark, &at.map_or_default(Side::label));
				}
			}
		}
		if ui.attr(catalog, "data-roved").is_none() {
			ui.set_attr(catalog, "data-roved", "1");
			let first = catalog_rows(ui, catalog).first().copied();
			if let Some(first) = first {
				ui.set_attr(first, "tabindex", "0");
			}
		}
	}
	if let Some(foot) = foot {
		ui.clear_children(foot);
		let label = localized_prompt_style_label(style);
		if style == PromptStyle::Imported {
			ui!(ui, foot =>
				<span class="cap">{stencil_i18n::tr!("prefs.segments.your_p10k_config_picks_its_own_segments")}</span>
			);
		} else if custom {
			let reset = stencil_i18n::tr!(
				"prefs.segments.reset_to_label_s_segments",
				label = stencil_i18n::Arg::display(&(label))
			);
			ui!(ui, foot =>
				<button class="btn sm" title={reset.clone()} on:click={|app: &mut Tern, _| reset_layout(app)}>
					<i:undo/>{reset}
				</button>
			);
		} else {
			ui!(ui, foot => <span class="cap">{stencil_i18n::tr!("prefs.segments.showing_label_s_own_segments", label = stencil_i18n::Arg::display(&(label)))}</span>);
		}
	}
	let (zoom, dark) = (zoom::factor(app), prompt::look(app));
	let bar = preview_bar(&app.session.settings.prompt_config(), layout, dark);
	let d = &mut app.prefs.segments;
	if let Some(preview) = &mut d.preview {
		if (d.zoom - zoom).abs() > f32::EPSILON || d.dark != dark {
			preview.remount(&mut app.ui, bar, zoom, resized);
			d.zoom = zoom;
			d.dark = dark;
		} else {
			preview.sample.set_bar(&mut app.ui, bar);
		}
	}
	if let Some((side, at)) = focus_at {
		focus_item(app, side, at);
	}
}

/// Mounts the item for segment `name` at index `at` of `side`'s `list`.
fn item(ui: &mut Ui<Tern>, list: NodeId, side: Side, at: usize, name: &str) {
	let (title, about, family) = describe(name);
	let remove_label = stencil_i18n::tr!(
		"prefs.segments.remove_title",
		title = stencil_i18n::Arg::display(&(title))
	);
	let other = format!("{}  ⌥{}", side.other().label(), if side == Side::Left { "→" } else { "←" });
	let r = ui!(ui, list =>
		<div class="tn-sd-it" role="option" aria-selected="false" tabindex="-1"
			aria-label={title.clone()} title={format!("{about}  ⌥↑ · ⌥↓")} data-name={name.to_owned()}
			data-at={at.to_string()}>
			<span ref=gl class="gl" aria-hidden="true"/>
			<span class="tx">
				<span class="t">{title.clone()}</span>
				<span class="v">{sample_text(name)}</span>
			</span>
			<button class="mv" tabindex="-1" aria-label={stencil_i18n::tr!("prefs.segments.move_title_to_the_side_side", title = stencil_i18n::Arg::display(&(title)), side = stencil_i18n::Arg::display(&(side.other().label().to_lowercase())))}
				title={other}
				on:click={move |app: &mut Tern, ev: &mut Event| {
					ev.stop();
					let name = item_name(app, ev.current);
					if let Some(name) = name {
						move_side(app, &name);
					}
				}}>
				if side == Side::Left { <i:arrow-right/> } else { <i:arrow-left/> }
			</button>
			<button class="x" tabindex="-1" aria-label={remove_label.clone()} title={format!("{remove_label}  ⌫")}
				on:click={move |app: &mut Tern, ev: &mut Event| {
					ev.stop();
					let name = item_name(app, ev.current);
					if let Some(name) = name {
						drop_segment(app, &name);
					}
				}}><i:x/></button>
		</div>
	);
	mount_glyph(ui, r.gl, name, family);
}

/// Mounts the phone's row for segment `name` at index `at` of `side`'s
/// `list` (`len` long): its name, id and what it shows, the ≡ handle, and
/// with `bar` its tap twins.
fn phone_item(
	ui: &mut Ui<Tern>,
	list: NodeId,
	side: Side,
	at: usize,
	len: usize,
	name: &str,
	bar: bool,
) {
	let (title, about, _) = describe(name);
	let r = ui!(ui, list =>
		<div class="tn-sd-it tp-press" class:open={bar} role="option" aria-selected="false"
			tabindex="-1" aria-label={title.clone()} aria-expanded={bar.to_string()}
			data-name={name.to_owned()} data-at={at.to_string()} on:click={tap_item}>
			<span class="tx">
				<span class="t">{title.clone()}<span class="id">{name.to_owned()}</span></span>
				<span class="d">{about}</span>
			</span>
			<span class="hd" aria-hidden="true"><i:align-justify/></span>
		</div>
	);
	if !bar {
		return;
	}
	let other = side.other();
	let b = ui!(ui, r.root =>
		<div class="tn-sd-bar" role="toolbar" aria-label={stencil_i18n::tr!("prefs.segments.move_title", title = stencil_i18n::Arg::display(&(title)))}>
			<button ref=up class="tp-press tp-btn"
				on:click={|app: &mut Tern, ev: &mut Event| bar_action(app, ev, Some(true))}>{stencil_i18n::tr!("prefs.segments.up")}</button>
			<button ref=down class="tp-press tp-btn"
				on:click={|app: &mut Tern, ev: &mut Event| bar_action(app, ev, Some(false))}>{stencil_i18n::tr!("prefs.segments.down")}</button>
			<button class="tp-press tp-btn"
				on:click={|app: &mut Tern, ev: &mut Event| bar_action(app, ev, None)}>
				{if other == Side::Right { stencil_i18n::tr!("prefs.segments.move_right") } else { stencil_i18n::tr!("prefs.segments.move_left") }}</button>
			<button class="tp-press tp-btn x"
				on:click={|app: &mut Tern, ev: &mut Event| {
					ev.stop();
					if let Some(name) = item_name(app, ev.current) {
						app.prefs.segments.open = None;
						touch::haptic(app, Haptic::Selection);
						drop_segment(app, &name);
					}
				}}>{stencil_i18n::tr!("prefs.segments.remove")}</button>
		</div>
	);
	ui.set_attr(b.up, "disabled", at == 0);
	ui.set_attr(b.down, "disabled", at + 1 >= len);
}

/// A tap on a phone row opens its tap bar, or closes it when open.
fn tap_item(app: &mut Tern, ev: &mut Event) {
	if app.ui.closest(ev.target, "button").is_some() {
		return;
	}
	let Some(name) = item_name(app, ev.current) else {
		return;
	};
	let d = &mut app.prefs.segments;
	d.open = if d.open.as_deref() == Some(name.as_str()) {
		None
	} else {
		Some(name)
	};
	refresh(app, None);
	app.render();
}

/// A tap bar's move: one slot up (`Some(true)`), down (`Some(false)`) or to
/// the other side (`None`). The row slides from where it was.
fn bar_action(app: &mut Tern, ev: &mut Event, up: Option<bool>) {
	ev.stop();
	let Some(name) = item_name(app, ev.current) else {
		return;
	};
	let mut layout = current(app);
	let at = match up {
		Some(up) => step(&mut layout, &name, up),
		None => find(&layout, &name).map(|(side, _)| {
			let to = side.other();
			let end = to.of(&layout).len();
			place(&mut layout, &name, to, end);
			(to, end)
		}),
	};
	let Some(at) = at else {
		return;
	};
	let before = app
		.ui
		.closest(ev.current, ".tn-sd-it")
		.map(|it| app.ui.rect(it).y);
	touch::haptic(app, Haptic::Selection);
	commit(app, layout, Some(at));
	if up.is_some()
		&& let Some(y) = before
	{
		flip(app, at, y);
	}
}

/// Slides item `at` from window top `from` to where it now sits (a spring).
fn flip(app: &mut Tern, (side, at): (Side, usize), from: f32) {
	let Some(list) = app.prefs.segments.lists[side.index()] else {
		return;
	};
	let ui = &mut app.ui;
	ui.flush();
	let Some(&item) = items(ui, list).get(at) else {
		return;
	};
	let dy = ui
		.zoom_of(item)
		.at_least(f32::EPSILON)
		.local(from - ui.rect(item).y);
	if dy.abs() < 0.5 {
		return;
	}
	SpringAnimation::snappy().run(
		ui,
		item,
		Fill::None,
		move |x, _, _| {
			Frame::new().set(P::Transform, format!("translateY({:.2}px)", f64::from(dy) * (1.0 - x)))
		},
		SpringCallbacks::default(),
	);
}

/// The segment name of the item holding `node`.
fn item_name(app: &Tern, node: NodeId) -> Option<String> {
	let item = app.ui.closest(node, ".tn-sd-it")?;
	attr(&app.ui, item, "data-name")
}

/// Attribute `name` of `node` as text.
fn attr(ui: &Ui<Tern>, node: NodeId, name: &str) -> Option<String> {
	ui.attr(node, name)
		.and_then(|v| v.text())
		.map(std::borrow::Cow::into_owned)
}

/// Focuses item `at` of `side`'s list (the last one when past it; the list
/// when empty) and makes it the list's Tab stop.
fn focus_item(app: &mut Tern, side: Side, at: usize) {
	let Some(list) = app.prefs.segments.lists[side.index()] else {
		return;
	};
	let items = items(&app.ui, list);
	let target = items.get(at.min(items.len().saturating_sub(1))).copied();
	let ui = &mut app.ui;
	match target {
		Some(item) => {
			focus::rove_to(ui, list, item);
			for &each in &items {
				ui.set_attr(each, "aria-selected", (each == item).to_string());
			}
			focus::focus(ui, item);
		},
		None => {
			// An empty list keeps a stop: the other one, else the catalog.
			if let Some(other) = app.prefs.segments.lists[side.other().index()]
				&& let Some(&first) = self::items(ui, other).first()
			{
				focus::rove_to(ui, other, first);
				focus::focus(ui, first);
			} else if let Some(find) = app.prefs.segments.find {
				focus::focus(ui, find);
			}
		},
	}
}

/// The items of `list`, in order.
fn items(ui: &Ui<Tern>, list: NodeId) -> Vec<NodeId> {
	ui.children(list)
		.iter()
		.copied()
		.filter(|&n| ui.has_class(n, "tn-sd-it"))
		.collect()
}

/// Draws the preview again at a new font size or theme.
pub fn sync(app: &mut Tern) {
	if app.prefs.segments.row.is_none() {
		return;
	}
	let (zoom, dark) = (zoom::factor(app), prompt::look(app));
	let d = &app.prefs.segments;
	if (d.zoom - zoom).abs() > f32::EPSILON || d.dark != dark {
		refresh(app, None);
	}
}

/// The preview's element `el` was laid out at a new size, or draws another
/// bar (its size observer, [`Swatch::mount`]): it lays out for its width,
/// as wide as its bar needs, scrolling sideways when that is wider. Without
/// a box (a search result section far from view) it draws once a layout
/// gives it one, which changes its size.
fn resized(app: &mut Tern, el: NodeId, _: Size) {
	let Some(preview) = &mut app.prefs.segments.preview else {
		return;
	};
	if preview.sample.el() != el {
		return;
	}
	let ui = &mut app.ui;
	if !preview.sample.fit(ui) {
		return;
	}
	// As wide as the bar needs: the swatch grows past the sheet and its
	// frame scrolls.
	let need = preview.sample.natural_width(ui);
	if let (Some(need), Some(&root)) = (need, ui.children(preview.sw).last()) {
		let width = ui.zoom_of(root).at_least(f32::EPSILON).local(need.ceil());
		ui.style(root).set(P::MinWidth, Length::Px(width));
		ui.flush();
		preview.sample.fit(ui);
	}
}

/// The style changed (the style picker): the lists show its segments when
/// the user has none of their own, and the preview draws it.
pub(super) fn restyle(app: &mut Tern) {
	refresh(app, None);
}

/// Focuses the designer's Left list (the palette's Prompt segments…).
pub(super) fn focus_designer(app: &mut Tern) {
	let Some(row) = app.prefs.segments.row else {
		return;
	};
	app.ui.scroll_into_view(row, ScrollBlock::Start);
	focus_item(app, Side::Left, 0);
}

/// Stores `layout`, applies it everywhere, and shows it with `focus_at`
/// focused.
fn commit(app: &mut Tern, layout: Layout, focus_at: Option<(Side, usize)>) {
	let style = app.session.settings.prompt_style;
	let mut parts = app.session.settings.prompt_parts.clone();
	parts.layout = stored(layout, style);
	app.session.set_prompt_parts(parts);
	super::seen(app);
	refresh(app, focus_at);
	prompt::relayout(app);
	app.render();
}

/// Adds `name` to the chosen side, or removes it when shown (a catalog
/// pick).
fn toggle(app: &mut Tern, name: &str) {
	let mut layout = current(app);
	if find(&layout, name).is_some() {
		remove(&mut layout, name);
	} else {
		let side = app.prefs.segments.side;
		let end = side.of(&layout).len();
		place(&mut layout, name, side, end);
	}
	commit(app, layout, None);
}

/// Removes `name` (its ×, or ⌫ on it), focusing its neighbor.
fn drop_segment(app: &mut Tern, name: &str) {
	let mut layout = current(app);
	let at = find(&layout, name);
	remove(&mut layout, name);
	commit(app, layout, at);
}

/// Moves `name` to the end of the other side (its arrow button).
fn move_side(app: &mut Tern, name: &str) {
	let mut layout = current(app);
	let Some((side, _)) = find(&layout, name) else {
		return;
	};
	let to = side.other();
	let end = to.of(&layout).len();
	place(&mut layout, name, to, end);
	let at = find(&layout, name);
	commit(app, layout, at);
}

/// Goes back to the style's own segments.
fn reset_layout(app: &mut Tern) {
	let style = app.session.settings.prompt_style;
	commit(app, style.parts().layout, None);
	if let Some(find) = app.prefs.segments.find {
		focus::focus(&mut app.ui, find);
	}
}

/// Sends catalog picks to `side` (the Add to choice `button`).
fn choose_side(app: &mut Tern, side: Side, button: NodeId) {
	app.prefs.segments.side = side;
	let ui = &mut app.ui;
	if let Some(group) = ui.parent(button) {
		for b in ui.children(group).to_vec() {
			if ui.has_class(b, "mthumb") {
				continue;
			}
			ui.toggle_class(b, "on", b == button);
			ui.set_attr(b, "aria-checked", (b == button).to_string());
		}
		stencil_kit::slide_thumb(ui, group);
	}
}

// ------------------------------------------------------------- keys

/// The list keys (see the module docs).
fn list_key(app: &mut Tern, ev: &mut Event) {
	if ev.mods.primary || ev.mods.secondary {
		return;
	}
	let Some(item) = app.ui.closest(ev.target, ".tn-sd-it") else {
		return;
	};
	let Some(name) = attr(&app.ui, item, "data-name") else {
		return;
	};
	let layout = current(app);
	let Some((side, at)) = find(&layout, &name) else {
		return;
	};
	let n = side.of(&layout).len();
	let alt = ev.mods.alt;
	let done = match ev.key {
		Some(Key::Up) if alt => {
			if at > 0 {
				let mut layout = layout;
				place(&mut layout, &name, side, at - 1);
				commit(app, layout, Some((side, at - 1)));
			}
			true
		},
		Some(Key::Down) if alt => {
			if at + 1 < n {
				let mut layout = layout;
				place(&mut layout, &name, side, at + 1);
				commit(app, layout, Some((side, at + 1)));
			}
			true
		},
		Some(Key::Left | Key::Right) if alt => {
			let to = if ev.key == Some(Key::Left) {
				Side::Left
			} else {
				Side::Right
			};
			if to != side {
				let mut layout = layout;
				let index = at.min(to.of(&layout).len());
				place(&mut layout, &name, to, index);
				commit(app, layout, Some((to, index)));
			}
			true
		},
		Some(Key::Left | Key::Right) => {
			let to = if ev.key == Some(Key::Left) {
				Side::Left
			} else {
				Side::Right
			};
			if to != side && !to.of(&layout).is_empty() {
				focus_item(app, to, at);
			}
			true
		},
		Some(Key::Up) if at > 0 => {
			focus_item(app, side, at - 1);
			true
		},
		Some(Key::Down) if at + 1 < n => {
			focus_item(app, side, at + 1);
			true
		},
		Some(Key::Home) => {
			focus_item(app, side, 0);
			true
		},
		Some(Key::End) => {
			focus_item(app, side, n.saturating_sub(1));
			true
		},
		Some(Key::Backspace | Key::Delete) => {
			drop_segment(app, &name);
			true
		},
		_ => false,
	};
	if done {
		ev.prevent();
		ev.stop();
	}
}

/// The search field's keys: ↓ enters the catalog, ⏎ picks the first
/// match, Esc clears the search.
fn find_key(app: &mut Tern, ev: &mut Event) {
	let Some(catalog) = app.prefs.segments.catalog else {
		return;
	};
	let first = catalog_rows(&app.ui, catalog).first().copied();
	match ev.key {
		Some(Key::Down) => {
			if let Some(first) = first {
				focus_row(app, catalog, first);
			}
		},
		Some(Key::Enter) => {
			if let Some(name) = first.and_then(|r| attr(&app.ui, r, "data-name")) {
				toggle(app, &name);
			}
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// The search changed: the catalog shows what matches.
fn find_input(app: &mut Tern, text: &str) {
	app.prefs.segments.query = text.trim().to_lowercase();
	filter(app);
}

/// Focuses catalog row `row` and makes it the catalog's Tab stop.
fn focus_row(app: &mut Tern, catalog: NodeId, row: NodeId) {
	let ui = &mut app.ui;
	for group in ui.children(catalog).to_vec() {
		for r in ui.children(group).to_vec() {
			if ui.has_class(r, "tn-sd-c") {
				ui.set_attr(r, "tabindex", if r == row { "0" } else { "-1" });
			}
		}
	}
	focus::focus(ui, row);
}

/// The catalog's keys: ↑↓ Home End move, ⏎ and Space pick, ↑ on the first
/// goes back to the search field.
fn catalog_key(app: &mut Tern, ev: &mut Event) {
	if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
		return;
	}
	let Some(catalog) = app.prefs.segments.catalog else {
		return;
	};
	let rows = catalog_rows(&app.ui, catalog);
	let Some(at) = app
		.ui
		.closest(ev.target, ".tn-sd-c")
		.and_then(|r| rows.iter().position(|&x| x == r))
	else {
		return;
	};
	let to = match ev.key {
		Some(Key::Up) if at == 0 => {
			if let Some(find) = app.prefs.segments.find {
				focus::focus(&mut app.ui, find);
			}
			None
		},
		Some(Key::Up) => Some(at - 1),
		Some(Key::Down) if at + 1 < rows.len() => Some(at + 1),
		Some(Key::Down) => return,
		Some(Key::Home) => Some(0),
		Some(Key::End) => Some(rows.len() - 1),
		Some(Key::Enter | Key::Space) => {
			if let Some(name) = attr(&app.ui, rows[at], "data-name") {
				toggle(app, &name);
				// The catalog was marked again; focus stays on the row.
				focus_row(app, catalog, rows[at]);
			}
			None
		},
		_ => return,
	};
	ev.prevent();
	ev.stop();
	if let Some(&row) = to.and_then(|i| rows.get(i)) {
		focus_row(app, catalog, row);
	}
}

// ------------------------------------------------------------- dragging

/// A primary press on a segment (not its buttons): a drag may start.
fn press(app: &mut Tern, ev: &mut Event) {
	if ev.button != PointerButton::Primary || app.ui.closest(ev.target, "button").is_some() {
		return;
	}
	// On the phone only the ≡ handle drags; a tap on the row opens its bar.
	let own = app.prefs.segments.phone;
	if own && app.ui.closest(ev.target, ".hd").is_none() {
		return;
	}
	let Some(item) = app.ui.closest(ev.target, ".tn-sd-it") else {
		return;
	};
	let Some(name) = attr(&app.ui, item, "data-name") else {
		return;
	};
	let Some(from) = find(&current(app), &name) else {
		return;
	};
	let lists = app.prefs.segments.lists;
	let ui = &mut app.ui;
	let mut slots = [Vec::new(), Vec::new()];
	let mut boxes = [Rect::ZERO; 2];
	for side in Side::BOTH {
		let Some(list) = lists[side.index()] else {
			continue;
		};
		let r = ui.rect(list);
		boxes[side.index()] = r;
		let mut tops: Vec<f32> = items(ui, list).into_iter().map(|i| ui.rect(i).y).collect();
		let end = items(ui, list)
			.last()
			.map_or(r.y, |&last| ui.rect(last).y + ui.rect(last).h);
		tops.push(end);
		slots[side.index()] = tops;
	}
	ui.set_pointer_capture(item);
	// Focus without scrolling: the slots were just measured.
	if let Some(list) = lists[from.0.index()] {
		focus::rove_to(ui, list, item);
	}
	ui.focus(item);
	app.prefs.segments.press = Some(Press {
		name,
		from,
		start: Vec2::new(ev.x, ev.y),
		slots,
		boxes,
		lifted: false,
		to: from,
		own,
	});
}

/// Where a segment held at window point (`x`, `y`) drops: the list under
/// it (else the nearer one) and the slot whose middle it passed.
fn drop_at(press: &Press, x: f32, y: f32) -> (Side, usize) {
	let side = if press.own { Some(press.from.0) } else { None };
	let side = side
		.or_else(|| {
			Side::BOTH.into_iter().find(|s| {
				let Rect { x: l, w, .. } = press.boxes[s.index()];
				(l..=l + w).contains(&x)
			})
		})
		.unwrap_or_else(|| {
			let mid = |s: Side| {
				let Rect { x: l, w, .. } = press.boxes[s.index()];
				f32::midpoint(l, l + w)
			};
			if (x - mid(Side::Left)).abs() <= (x - mid(Side::Right)).abs() {
				Side::Left
			} else {
				Side::Right
			}
		});
	let slots = &press.slots[side.index()];
	// The held one leaves its own list's slot.
	let own = (press.from.0 == side).then_some(press.from.1);
	let mut to = 0;
	for (i, &[a, b]) in slots.array_windows().enumerate() {
		if Some(i) == own {
			continue;
		}
		if y > f32::midpoint(a, b) {
			to += 1;
		}
	}
	(side, to)
}

/// Moves the held segment with the pointer (lifting it past the threshold)
/// and slides the others out of its way.
fn follow(app: &mut Tern, ev: &mut Event) {
	let lists = app.prefs.segments.lists;
	let Some(press) = &mut app.prefs.segments.press else {
		return;
	};
	let d = Vec2::new(ev.x, ev.y) - press.start;
	let ui = &mut app.ui;
	let picked = if press.lifted {
		false
	} else {
		if d.length() < DRAG_THRESHOLD {
			return;
		}
		press.lifted = true;
		// A drag, so the release is no click.
		ui.deny_click();
		for list in lists.into_iter().flatten() {
			ui.add_class(list, "dragging");
		}
		true
	};
	ev.prevent();
	let to = drop_at(press, ev.x, ev.y);
	let crossed = picked || to != press.to;
	press.to = to;
	// The room the held segment takes: what the others slide by.
	let (side, at) = press.from;
	let own = &press.slots[side.index()];
	let gap = own
		.get(at + 1)
		.zip(own.get(at))
		.map_or_default(|(b, a)| b - a);
	for side in Side::BOTH {
		let Some(list) = lists[side.index()] else {
			continue;
		};
		let held = (press.from.0 == side).then_some(press.from.1);
		let mut slot = 0;
		for (i, item) in items(ui, list).into_iter().enumerate() {
			let scale = ui.zoom_of(item).at_least(f32::EPSILON);
			if Some(i) == held {
				ui.add_class(item, "lifted");
				ui.style(item)
					.set(P::Transform, TransformFn::translate(scale.local(d.x), scale.local(d.y)));
				continue;
			}
			// Where it sits among the others, and whether the held one goes
			// before it.
			let before = press.to.0 == side && press.to.1 <= slot;
			let shift = match held {
				Some(h) if i > h && !before => -gap,
				Some(h) if i < h && before => gap,
				None if before => gap,
				_ => 0.0,
			};
			if shift == 0.0 {
				ui.style(item).clear(P::Transform);
			} else {
				ui.style(item)
					.set(P::Transform, TransformFn::translate_y(scale.local(shift)));
			}
			slot += 1;
		}
	}
	if crossed {
		touch::haptic(app, Haptic::Light);
	}
}

/// Ends a press: a drag drops the segment where it is held.
fn release(app: &mut Tern, _: &mut Event) {
	let Some(press) = app.prefs.segments.press.take() else {
		return;
	};
	for list in app.prefs.segments.lists.into_iter().flatten() {
		app.ui.remove_class(list, "dragging");
		for item in items(&app.ui, list) {
			app.ui.remove_class(item, "lifted");
			app.ui.style(item).clear(P::Transform);
		}
	}
	if !press.lifted || press.to == press.from {
		return;
	}
	let mut layout = current(app);
	let (side, to) = press.to;
	place(&mut layout, &press.name, side, to);
	commit(app, layout, Some((side, to)));
}

#[cfg(test)]
mod tests {
	use super::*;

	fn layout(left: &[&str], right: &[&str]) -> Layout {
		let names = |l: &[&str]| l.iter().map(|&n| n.to_owned()).collect();
		Layout { left: names(left), right: names(right) }
	}

	#[test]
	fn placing_a_segment_moves_it_and_keeps_it_once() {
		let mut l = layout(&["os_icon", "dir", "vcs"], &["time"]);
		place(&mut l, "vcs", Side::Left, 0);
		assert_eq!(l, layout(&["vcs", "os_icon", "dir"], &["time"]));
		place(&mut l, "dir", Side::Right, 9);
		assert_eq!(l, layout(&["vcs", "os_icon"], &["time", "dir"]));
		place(&mut l, "kubecontext", Side::Right, 0);
		assert_eq!(l, layout(&["vcs", "os_icon"], &["kubecontext", "time", "dir"]));
		remove(&mut l, "time");
		assert_eq!(find(&l, "dir"), Some((Side::Right, 1)));
		assert_eq!(find(&l, "time"), None);
	}

	#[test]
	fn the_styles_own_segments_are_stored_as_none() {
		let style = PromptStyle::Classic;
		assert_eq!(stored(style.parts().layout, style), None);
		let mut mine = style.parts().layout;
		mine.left.reverse();
		mine.left.push(String::from("kubecontext"));
		assert_eq!(stored(mine.clone(), style), Some(mine));
	}

	#[test]
	fn a_drop_lands_on_the_slot_whose_middle_the_pointer_passed() {
		let press = Press {
			name:   String::from("b"),
			from:   (Side::Left, 1),
			start:  Vec2::new(10.0, 30.0),
			slots:  [vec![0.0, 20.0, 40.0, 60.0], vec![0.0, 20.0, 40.0]],
			boxes:  [Rect { x: 0.0, y: 0.0, w: 100.0, h: 60.0 }, Rect {
				x: 110.0,
				y: 0.0,
				w: 100.0,
				h: 40.0,
			}],
			lifted: true,
			to:     (Side::Left, 1),
			own:    false,
		};
		// Over its own slot: stays.
		assert_eq!(drop_at(&press, 10.0, 30.0), (Side::Left, 1));
		// Above the first one's middle: first.
		assert_eq!(drop_at(&press, 10.0, 5.0), (Side::Left, 0));
		// Past the last one's middle: last.
		assert_eq!(drop_at(&press, 10.0, 55.0), (Side::Left, 2));
		// Over the other list, between its two.
		assert_eq!(drop_at(&press, 150.0, 25.0), (Side::Right, 1));
		// Beside both: the nearer.
		assert_eq!(drop_at(&press, 300.0, 100.0), (Side::Right, 2));
		// Kept to its own list (the phone): the other list's box is ignored.
		let own = Press { own: true, ..press };
		assert_eq!(drop_at(&own, 150.0, 25.0), (Side::Left, 1));
		assert_eq!(drop_at(&own, 300.0, 55.0), (Side::Left, 2));
	}

	#[test]
	fn a_step_swaps_with_the_neighbor_and_stops_at_the_ends() {
		let mut l = layout(&["os_icon", "dir", "vcs"], &["time"]);
		assert_eq!(step(&mut l, "vcs", true), Some((Side::Left, 1)));
		assert_eq!(l, layout(&["os_icon", "vcs", "dir"], &["time"]));
		assert_eq!(step(&mut l, "os_icon", false), Some((Side::Left, 1)));
		assert_eq!(l, layout(&["vcs", "os_icon", "dir"], &["time"]));
		assert_eq!(step(&mut l, "vcs", true), None);
		assert_eq!(step(&mut l, "dir", false), None);
		assert_eq!(step(&mut l, "time", false), None);
		assert_eq!(step(&mut l, "kubecontext", true), None);
		assert_eq!(l, layout(&["vcs", "os_icon", "dir"], &["time"]));
	}

	#[test]
	fn every_segment_has_a_sample_for_the_preview_and_the_search_finds_it() {
		for seg in Engine::catalog() {
			let (title, about, family) = describe(seg.name());
			assert!(!title.is_empty() && !about.is_empty(), "{}", seg.name());
			assert_eq!(family, Some(seg.family()));
			assert!(matches(&seg.name().to_lowercase(), seg.name(), &title, &about, ""));
		}
		let names = [String::from("kubecontext"), String::from("vi_mode")];
		let (state, values) = sampled(&names);
		assert_eq!(state.vi, "insert");
		if segment("kubecontext").is_some_and(|s| matches!(s.sample(), Out::Segments(_))) {
			assert!(values.extra.contains_key("kubecontext"));
		}
		assert!(matches("kube ctx", "kubecontext", "Kubernetes ctx", "", "Cloud"));
		assert!(!matches("aws", "kubecontext", "Kubernetes context", "", "Cloud"));
	}

	#[test]
	fn core_and_state_icons_are_in_p10ks_table() {
		for name in [
			"os_icon",
			"dir",
			"vcs",
			"direnv",
			"virtualenv",
			"node_version",
			"go_version",
			"rust_version",
			"context",
			"time",
			"status",
			"command_execution_time",
			"background_jobs",
		] {
			assert!(core_icon(name).and_then(icon_glyph).is_some(), "{name}");
		}
	}
}
