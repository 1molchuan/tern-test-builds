//! The topbar.
//!
//! Sidebar toggle and mark, the tab switcher, the focused pane's directory
//! as crumbs (with its git part, [`super::place`], and the running command;
//! a lone pane's header; they give way by priority as the bar narrows,
//! [`follow`]), the pane tools (split right, split down, zoom),
//! find and new tab, the ⌘K trigger and the theme.

use stencil_icons::Icon;
use stencil_kit::{DotState, SearchTrigger, StatusDot};
use stencil_ui::{Component, Event, NodeId, Ui, ui};

use super::{Tern, commands::Command, menus, palette};
use crate::{
	gitinfo::Summary,
	session::{Pane, Tab, display_path},
	settings::{Layout, ThemePref},
};

/// Most directory crumbs shown before the middle collapses to `…`.
const CRUMBS_MAX: usize = 4;

/// A squeezed segment's least width (`#crumbs .seg.fit` in
/// `styles/shell.css`).
const SQUEEZED: f32 = 30.0;

/// The git part's width with its branch at its shortest (`#crumbs
/// .tb-git.fit`/`.min` in `styles/place.css`).
const GIT_SQUEEZED: f32 = 56.0;

/// The tab switcher's title at its shortest, before it hides.
const TITLE_MIN: f32 = 40.0;

/// Mounted topbar refs.
#[derive(Clone, Debug, Default)]
pub struct Topbar {
	/// The controls' `display:contents` root.
	root:    NodeId,
	/// The tab switcher.
	tab_btn: NodeId,
	/// Tab number disc.
	tab_av:  NodeId,
	/// Tab title.
	tab_nm:  NodeId,
	/// Open tab count.
	tabs_n:  NodeId,
	/// `#crumbs`.
	crumbs:  NodeId,
	/// The crumbs' parts, for fitting them to their width.
	parts:   Parts,
	/// Their natural widths; `None` until measured after a rebuild.
	widths:  Option<Widths>,
	/// How they last gave way.
	fit:     Option<Fit>,
	/// Zoom toggle.
	zoom:    NodeId,
	/// Theme button.
	theme:   NodeId,
	/// What the bar last showed.
	shown:   Option<Crumbs>,
}

/// What the topbar shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Crumbs {
	/// Active tab number (1-based), its name (empty when the crumbs already
	/// say it) and the tab count.
	tab:     (usize, String, usize),
	/// The focused pane's directory, `~`-abbreviated.
	path:    String,
	/// Its git summary.
	git:     Option<Summary>,
	/// The focused pane's running command.
	running: Option<String>,
	/// The focused pane is zoomed; the tab has several panes.
	zoom:    (bool, bool),
	/// Theme preference.
	theme:   ThemePref,
	/// The session's name (the session button's width, measured beside the
	/// crumbs).
	session: String,
}

/// The crumbs' nodes: each part a separator and its segment.
#[derive(Clone, Debug, Default)]
struct Parts {
	/// The `…` standing in for hidden parents.
	marker:  Option<[NodeId; 2]>,
	/// The parent directories, earliest first, each flagged when it is the
	/// `…` of a collapsed middle ([`segments`]).
	parents: Vec<([NodeId; 2], bool)>,
	/// The current directory.
	leaf:    Option<[NodeId; 2]>,
	/// The git part.
	git:     Option<NodeId>,
	/// The running command.
	run:     Option<[NodeId; 2]>,
}

/// The crumbs' natural widths in CSS px (each part with the separator or
/// margin before it), measured with every part shown.
#[derive(Clone, Debug, Default)]
struct Widths {
	/// The `…` marker.
	marker:  f32,
	/// The parent directories, earliest first.
	parents: Vec<Parent>,
	/// The leaf and the running command.
	rest:    f32,
	/// The git part whole, without its counters, and with its branch at its
	/// shortest.
	git:     [f32; 3],
	/// The tab switcher's title and the room it takes with the gap before it
	/// (none while it is hidden).
	title:   [f32; 2],
	/// The room the session button's name takes with the gap before it.
	session: f32,
}

/// A parent directory's widths.
#[derive(Clone, Copy, Debug)]
struct Parent {
	/// Whole.
	whole:    f32,
	/// Squeezed to an ellipsis.
	squeezed: f32,
	/// It is the `…` of a collapsed middle.
	gap:      bool,
}

/// How far the crumbs and the labels beside them give way to a short width:
/// the parents first (earliest first, each squeezed to an ellipsis, then
/// hidden behind one `…`), then the tab title shortens, the git counters
/// go, the session name, the tab title, and last the branch and the leaf
/// shorten.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fit {
	/// Leading parents hidden behind the `…` marker.
	hidden:  usize,
	/// The first shown parent shrinks, to an ellipsis at the least.
	squeeze: bool,
	/// How far the labels beside the crumbs give way.
	bar:     Bar,
	/// How far the git part and the leaf give way.
	tail:    Tail,
}

/// The tab switcher's title and the session button's name giving way to
/// the crumbs, once every parent is hidden.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Bar {
	/// Both whole.
	Whole,
	/// The title shortens by this many whole CSS px, to [`TITLE_MIN`] at
	/// most.
	Title(f32),
	/// The title at [`TITLE_MIN`], the session name hidden.
	Session,
	/// The title hidden too (the tab's number stays).
	Hidden,
}

/// The git part and the leaf giving way, once every parent is hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tail {
	/// Both whole.
	Whole,
	/// The git part drops its counters.
	Bare,
	/// Its branch shortens too.
	Branch,
	/// The branch at its shortest, the leaf and running command ellipsize.
	Leaf,
}

impl Widths {
	/// The least giving way that fits the crumbs in `width` (their room
	/// beside the whole title and session name).
	fn fit(&self, width: f32) -> Fit {
		let n = self.parents.len();
		let all = Fit { hidden: n, squeeze: false, bar: Bar::Whole, tail: Tail::Whole };
		let parents = (0..n)
			.flat_map(|hidden| [false, true].map(|squeeze| Fit { hidden, squeeze, ..all }))
			// A collapsed middle's `…` never shows beside the marker.
			.filter(|f| f.hidden == 0 || !self.parents[f.hidden].gap);
		let slack = self.slack();
		let over = (self.need(all) - width).ceil().clamp(0.0, slack);
		let title = |px: f32| if px > 0.0 { Bar::Title(px) } else { Bar::Whole };
		let bar = [
			(title(over), Tail::Whole),
			(title(slack), Tail::Bare),
			(Bar::Session, Tail::Bare),
			(Bar::Hidden, Tail::Bare),
			(Bar::Hidden, Tail::Branch),
		]
		.map(|(bar, tail)| Fit { bar, tail, ..all });
		parents
			.chain(bar)
			.find(|&f| self.need(f) - self.gives(f.bar) <= width + 0.5)
			.unwrap_or(Fit { bar: Bar::Hidden, tail: Tail::Leaf, ..all })
	}

	/// The whole CSS px the title may shorten by, down to [`TITLE_MIN`].
	fn slack(&self) -> f32 {
		(self.title[0] - TITLE_MIN).max(0.0).floor()
	}

	/// How much the title shortens by under `bar` (its max-width short of
	/// its natural width).
	fn cut(&self, bar: Bar) -> f32 {
		match bar {
			Bar::Whole | Bar::Hidden => 0.0,
			Bar::Title(px) => px,
			Bar::Session => self.slack(),
		}
	}

	/// The room the title and the session name give the crumbs under `bar`.
	fn gives(&self, bar: Bar) -> f32 {
		match bar {
			Bar::Whole | Bar::Title(_) => self.cut(bar),
			Bar::Session => self.cut(bar) + self.session,
			Bar::Hidden => self.title[1] + self.session,
		}
	}

	/// The width the crumbs take given way to `fit`.
	fn need(&self, fit: Fit) -> f32 {
		let marker = if fit.hidden > 0 { self.marker } else { 0.0 };
		let parents: f32 = self
			.parents
			.iter()
			.enumerate()
			.skip(fit.hidden)
			.map(|(i, p)| {
				if fit.squeeze && i == fit.hidden {
					p.squeezed
				} else {
					p.whole
				}
			})
			.sum();
		let git = match fit.tail {
			Tail::Whole => self.git[0],
			Tail::Bare => self.git[1],
			Tail::Branch | Tail::Leaf => self.git[2],
		};
		marker + parents + self.rest + git
	}
}

/// Mounts the topbar controls.
pub fn mount(app: &mut Tern) {
	let top = app.regions.topbar;
	let files = super::files::is_open(app);
	let ui = &mut app.ui;
	let r = ui!(ui, top =>
		<div class="tb-root" style="display:contents">
			<button class="icon-btn side-t" aria-label="Toggle sidebar" title={Command::Sidebar.title()}
				on:click={|app: &mut Tern, _| Command::Sidebar.run(app)}><i:sidebar/></button>
			<span class="logo" title="Tern"><i:tern/></span>
			<span class="slash">"/"</span>
			<button ref=tab_btn class="tb-btn tab-btn" title="Tabs" on:click={tab_menu}>
				<span ref=tab_av class="ws-av"/>
				<span ref=tab_nm class="nm"/>
				<span ref=tabs_n class="tabs-n"/>
				<i:chev/>
			</button>
			<nav ref=crumbs id="crumbs"/>
			<span class="spacer"/>
			<div class="tb-group" role="group" aria-label="Blocks">
				<button class="icon-btn tn-files-t" title={super::files::toggle_title(files)} aria-label="Files"
					aria-pressed={if files { "true" } else { "false" }}
					on:click={|app: &mut Tern, _| Command::Files.run(app)}><i:files/></button>
				<button class="icon-btn" title={Command::SplitRight.title()} aria-label="Split right"
					on:click={|app: &mut Tern, _| Command::SplitRight.run(app)}><i:split/></button>
				<button class="icon-btn" title={Command::SplitDown.title()} aria-label="Split down"
					on:click={|app: &mut Tern, _| Command::SplitDown.run(app)}><i:split-down/></button>
				<button ref=zoom class="icon-btn" title={Command::Zoom.title()} aria-label="Zoom block"
					on:click={|app: &mut Tern, _| Command::Zoom.run(app)}><i:expand/></button>
			</div>
			<div class="tb-group" role="group" aria-label="Tabs">
				<button class="icon-btn" title={Command::Find.title()} aria-label="Find"
					on:click={|app: &mut Tern, _| Command::Find.run(app)}><i:search/></button>
				<button class="icon-btn" title={Command::NewTab.title()} aria-label="New tab"
					on:click={|app: &mut Tern, _| Command::NewTab.run(app)}><i:plus/></button>
			</div>
			<SearchTrigger label="Run a command…" keys={&["⌃", "⇧", "P"]}
				on:click={|app: &mut Tern, _| palette::open(app)}/>
			<button ref=theme class="icon-btn tb-theme" aria-label="Theme"
				on:click={|app: &mut Tern, _| { app.session.cycle_theme(); app.render(); }}/>
		</div>
	);
	app.topbar = Topbar {
		root:    r.root,
		tab_btn: r.tab_btn,
		tab_av:  r.tab_av,
		tab_nm:  r.tab_nm,
		tabs_n:  r.tabs_n,
		crumbs:  r.crumbs,
		parts:   Parts::default(),
		widths:  None,
		fit:     None,
		zoom:    r.zoom,
		theme:   r.theme,
		shown:   None,
	};
	super::inbox::badge(app, super::inbox::Slot::Topbar, r.root, Some(r.theme));
}

/// The tab switcher (popovers about the tab open under it).
pub const fn anchor(app: &Tern) -> NodeId {
	app.topbar.tab_btn
}

/// What the topbar shows for the session.
fn crumbs(app: &Tern) -> Crumbs {
	let s = &app.session;
	let tab = s.tab();
	let pane = s.focused();
	let tabs = s.space_tabs(s.space);
	Crumbs {
		tab:     (
			tabs
				.iter()
				.position(|&i| i == s.active)
				.filter(|_| tab.is_some())
				.map_or(0, |at| at + 1),
			tab.map_or_else(|| String::from("No tabs"), |t| switcher_name(t, pane)),
			tabs.len(),
		),
		path:    pane.map(|p| display_path(&p.cwd)).unwrap_or_default(),
		git:     pane.and_then(|p| s.git_of(p.id)).cloned(),
		running: pane
			.and_then(|p| p.running.as_ref())
			.map(|r| r.line.clone())
			.filter(|l| !l.is_empty()),
		zoom:    (tab.is_some_and(|t| t.zoomed), tab.is_some_and(|t| t.root.leaves().len() > 1)),
		theme:   s.settings.theme,
		session: s.current_space().name.clone(),
	}
}

/// What the tab switcher calls tab `tab`: its name, else the title its
/// focused `pane`'s program set; empty when the tab is only known by its
/// directory or running command, which the crumbs show beside it.
fn switcher_name(tab: &Tab, pane: Option<&Pane>) -> String {
	tab.name
		.clone()
		.or_else(|| pane.and_then(Pane::title).map(str::to_owned))
		.unwrap_or_default()
}

/// Syncs the tab switcher, crumbs and tool states.
pub fn sync(app: &mut Tern) {
	let next = crumbs(app);
	let prev = app.topbar.shown.replace(next.clone());
	if prev.as_ref() != Some(&next) {
		render(app, &next, prev.as_ref());
		follow(app);
	}
}

/// Fits the crumbs to the room they have ([`Widths::fit`]), measuring them
/// first after a rebuild; every frame, as the window resizes.
pub fn follow(app: &mut Tern) {
	if app.session.settings.layout != Layout::Classic {
		return;
	}
	let session = super::sessions::top(app);
	if app.topbar.widths.is_none() {
		// The labels whole to measure them (the crumbs are, rebuilt).
		labels(&mut app.ui, &app.topbar, session, Bar::Whole, None);
		app.ui.flush();
		app.topbar.widths = measure(&mut app.ui, &app.topbar, session);
	}
	let Some(widths) = &app.topbar.widths else {
		return;
	};
	// What the labels give up under the fit applied (and laid out) last is
	// in the room already.
	let given = app.topbar.fit.map_or(0.0, |f| widths.gives(f.bar));
	let fit = widths.fit(room(&app.ui, &app.topbar, app.regions.topbar) - given);
	if app.topbar.fit != Some(fit) {
		let cut = widths.cut(fit.bar);
		let max = (cut > 0.0).then(|| widths.title[0] - cut);
		app.topbar.fit = Some(fit);
		labels(&mut app.ui, &app.topbar, session, fit.bar, max);
		apply(&mut app.ui, &app.topbar.parts, fit);
	}
}

/// The width the crumbs may take in the last layout: their box and the
/// free space trailing the bar's last control (the spacer, an empty inline
/// in a flex row, takes none). Only the crumbs shrink (`styles/shell.css`),
/// so while the bar overflows their box is all the room there is.
fn room(ui: &Ui<Tern>, t: &Topbar, bar: NodeId) -> f32 {
	let has_box = |node: NodeId| ui.node(node).layout.has_box;
	let Some(last) = ui
		.children(t.root)
		.iter()
		.rev()
		.copied()
		.find(|&n| has_box(n))
	else {
		return ui.box_size(t.crumbs)[0];
	};
	let l = &ui.node(bar).layout;
	let end = l.width - l.border[1] - l.padding[1];
	let trailing = end - ui.offset_in(last, bar)[0] - ui.box_size(last)[0];
	ui.box_size(t.crumbs)[0] + trailing
}

/// The natural widths of the crumbs' parts, all shown, and of the labels
/// beside them (the tab title, the `session` button's name); `None` while
/// the crumbs are not laid out.
fn measure(ui: &mut Ui<Tern>, t: &Topbar, session: NodeId) -> Option<Widths> {
	let (parts, host) = (&t.parts, t.crumbs);
	if !ui.node(host).layout.has_box {
		return None;
	}
	let title = label(ui, t.tab_btn, t.tab_av, t.tab_nm);
	let kids = ui.children(session);
	let class = |c: &str| kids.iter().copied().find(|&n| ui.has_class(n, c));
	let session = match (class("ws-av"), class("nm")) {
		(Some(disc), Some(name)) => label(ui, session, disc, name)[1],
		_ => 0.0,
	};
	// A part spans from the previous part's box to its own (the separator
	// between them is inline, without a box of its own).
	let boxes: Vec<NodeId> = parts
		.marker
		.map(|m| m[1])
		.into_iter()
		.chain(parts.parents.iter().map(|(p, _)| p[1]))
		.chain(parts.leaf.map(|l| l[1]))
		.chain(parts.git)
		.chain(parts.run.map(|r| r[1]))
		.collect();
	let right = |node: NodeId| ui.offset_in(node, host)[0] + ui.box_size(node)[0];
	let edges: Vec<f32> = std::iter::once(0.0)
		.chain(boxes.iter().map(|&n| right(n)))
		.collect();
	let mut part = edges.windows(2).map(|e| e[1] - e[0]);
	let marker = parts
		.marker
		.map_or(0.0, |_| part.next().unwrap_or_default());
	let parents = parts
		.parents
		.iter()
		.map(|&([_, seg], gap)| {
			let whole = part.next().unwrap_or_default();
			let seg = ui.box_size(seg)[0];
			Parent { whole, squeezed: whole - seg + seg.min(SQUEEZED), gap }
		})
		.collect();
	let leaf = parts.leaf.map_or(0.0, |_| part.next().unwrap_or_default());
	let git_whole = parts.git.map(|_| part.next().unwrap_or_default());
	let run = parts.run.map_or(0.0, |_| part.next().unwrap_or_default());
	let git = parts.git.zip(git_whole).map_or([0.0; 3], |(git, whole)| {
		let kids = ui.children(git);
		let br = kids.iter().copied().find(|&n| ui.has_class(n, "br"));
		let (Some(br), Some(&end)) = (br, kids.last()) else {
			return [whole; 3];
		};
		// The counters and upstream distance after the branch (inline
		// spans: their client rects).
		let (br, end) = (ui.rect(br), ui.rect(end));
		let counters = (end.x + end.w) - (br.x + br.w);
		let size = ui.box_size(git)[0];
		let (margin, bare) = (whole - size, size - counters);
		[whole, margin + bare, margin + bare.min(GIT_SQUEEZED)]
	});
	Some(Widths { marker, parents, rest: leaf + run, git, title, session })
}

/// The width of `button`'s label `name` and its room: from the right of
/// the `disc` before it to its own right (the gap between them goes with
/// it); none while it is hidden (its box is stale then).
fn label(ui: &Ui<Tern>, button: NodeId, disc: NodeId, name: NodeId) -> [f32; 2] {
	if !ui.node(name).layout.has_box {
		return [0.0; 2];
	}
	let right = |node: NodeId| ui.offset_in(node, button)[0] + ui.box_size(node)[0];
	[ui.box_size(name)[0], right(name) - right(disc)]
}

/// Shows the tab title (`max`: its max-width) and the `session` button's
/// name given way to `bar`.
fn labels(ui: &mut Ui<Tern>, t: &Topbar, session: NodeId, bar: Bar, max: Option<f32>) {
	ui.set_style_prop(t.tab_nm, "max-width", &max.map_or_else(String::new, |w| format!("{w}px")));
	ui.toggle_class(t.tab_nm, "gone", matches!(bar, Bar::Hidden));
	ui.toggle_class(session, "fold", matches!(bar, Bar::Session | Bar::Hidden));
}

/// Shows `parts` given way to `fit`.
fn apply(ui: &mut Ui<Tern>, parts: &Parts, fit: Fit) {
	let show = |ui: &mut Ui<Tern>, nodes: [NodeId; 2], on: bool| {
		for node in nodes {
			ui.set_style_prop(node, "display", if on { "" } else { "none" });
		}
	};
	if let Some(marker) = parts.marker {
		show(ui, marker, fit.hidden > 0);
	}
	for (i, &(nodes, _)) in parts.parents.iter().enumerate() {
		show(ui, nodes, i >= fit.hidden);
		ui.toggle_class(nodes[1], "fit", fit.squeeze && i == fit.hidden);
	}
	let last = fit.tail == Tail::Leaf;
	for [_, seg] in parts.leaf.into_iter().chain(parts.run) {
		ui.toggle_class(seg, "fit", last);
	}
	if let Some(git) = parts.git {
		ui.toggle_class(git, "bare", fit.tail != Tail::Whole);
		ui.toggle_class(git, "fit", fit.tail == Tail::Branch);
		ui.toggle_class(git, "min", last);
	}
}

/// Appends a separator and a segment saying `text` (titled with the whole
/// `path`) to `host`.
fn crumb(ui: &mut Ui<Tern>, host: NodeId, text: String, path: &str) -> [NodeId; 2] {
	let sep = ui!(ui, host => <span class="sep">"/"</span>).root;
	let seg = ui!(ui, host => <span class="seg"><span>{text}</span></span>).root;
	ui.set_attr(seg, "title", path.to_owned());
	[sep, seg]
}

/// Rebuilds the topbar from `next` (`prev`: what it showed, for arrivals).
fn render(app: &mut Tern, next: &Crumbs, prev: Option<&Crumbs>) {
	let t = app.topbar.clone();
	let ui = &mut app.ui;
	let (number, title, count) = &next.tab;
	ui.set_text(
		t.tab_av,
		&if *number > 0 {
			number.to_string()
		} else {
			String::from("–")
		},
	);
	ui.set_text(t.tab_nm, title);
	ui.set_style_prop(t.tab_nm, "display", if title.is_empty() { "none" } else { "" });
	ui.set_text(t.tabs_n, &count.to_string());
	ui.set_style_prop(t.tabs_n, "display", if *count < 2 { "none" } else { "inline" });
	ui.clear_children(t.crumbs);
	if next.path.is_empty() {
		ui.remove_attr(t.crumbs, "aria-label");
	} else {
		ui.set_attr(t.crumbs, "aria-label", next.path.clone());
	}
	let mut segments = segments(&next.path);
	let leaf = segments.pop();
	let mut parts = Parts::default();
	if !segments.is_empty() {
		parts.marker = Some(crumb(ui, t.crumbs, String::from("…"), &next.path));
	}
	for seg in segments {
		let gap = seg == "…";
		parts
			.parents
			.push((crumb(ui, t.crumbs, seg, &next.path), gap));
	}
	if let Some(seg) = leaf {
		let nodes = crumb(ui, t.crumbs, seg, &next.path);
		ui.add_class(nodes[1], "leaf");
		ui.toggle_class(nodes[1], "cur", next.running.is_none());
		if prev.is_none_or(|p| p.path != next.path) {
			ui.add_class(nodes[1], "arrive");
		}
		parts.leaf = Some(nodes);
	}
	if next.git.is_some() {
		let git = ui!(ui, t.crumbs => <span class="tn-git tb-git"/>).root;
		super::place::git(ui, git, next.git.as_ref());
		parts.git = Some(git);
	}
	if let Some(line) = &next.running {
		let sep = ui!(ui, t.crumbs => <span class="sep">"/"</span>).root;
		let seg = ui!(ui, t.crumbs => <span class="seg cur run"><span ref=dot/><span class="cmd">{line.clone()}</span></span>);
		StatusDot::new(DotState::Live)
			.title("Running")
			.mount(ui, seg.dot);
		ui.set_attr(seg.root, "title", line.clone());
		if prev.is_none_or(|p| p.running != next.running) {
			ui.add_class(seg.root, "arrive");
		}
		parts.run = Some([sep, seg.root]);
	}
	app.topbar.parts = parts;
	app.topbar.widths = None;
	app.topbar.fit = None;
	let (zoomed, multi) = next.zoom;
	ui.toggle_class(t.zoom, "on", zoomed);
	ui.set_attr(t.zoom, "disabled", !multi);
	let zoom = if zoomed {
		format!("Restore pane  {}", Command::Zoom.shortcut())
	} else {
		Command::Zoom.title()
	};
	ui.set_attr(t.zoom, "title", zoom);
	ui.clear_children(t.theme);
	let icon = match next.theme {
		ThemePref::System => Icon::Laptop,
		ThemePref::Light => Icon::Sun,
		ThemePref::Dark => Icon::Moon,
	};
	Component::<Tern>::mount(icon, ui, t.theme);
	ui.set_attr(t.theme, "title", format!("Appearance: {} (click to change)", next.theme.label()));
}

/// `~/a/b/c/d/e` → `~`, `…`, `d`, `e` past [`CRUMBS_MAX`] segments.
fn segments(path: &str) -> Vec<String> {
	let parts: Vec<&str> = if path == "/" {
		vec!["/"]
	} else {
		path.split('/').filter(|s| !s.is_empty()).collect()
	};
	if parts.len() <= CRUMBS_MAX {
		return parts.into_iter().map(str::to_owned).collect();
	}
	let tail = &parts[parts.len() - (CRUMBS_MAX - 2)..];
	std::iter::once(parts[0])
		.chain(std::iter::once("…"))
		.chain(tail.iter().copied())
		.map(str::to_owned)
		.collect()
}

/// The tab menu: every tab (⌘1…9), then new, rename and close.
fn tab_menu(app: &mut Tern, ev: &mut Event) {
	let r = app.ui.rect(ev.current);
	menus::tab_menu(app, r.x, r.y + r.h + 6.0);
}

#[cfg(test)]
mod tests {
	use super::{Bar, Fit, Parent, Tail, Widths, segments};

	/// Widths with `parents` as `(whole, squeezed, gap)`, a 30px marker, a
	/// 60px leaf, a 100px git part (60 without counters, 50 at its
	/// shortest) and no labels beside them.
	fn widths(parents: &[(f32, f32, bool)]) -> Widths {
		Widths {
			marker:  30.0,
			parents: parents
				.iter()
				.map(|&(whole, squeezed, gap)| Parent { whole, squeezed, gap })
				.collect(),
			rest:    60.0,
			git:     [100.0, 60.0, 50.0],
			title:   [0.0; 2],
			session: 0.0,
		}
	}

	const fn fit(hidden: usize, squeeze: bool, bar: Bar, tail: Tail) -> Fit {
		Fit { hidden, squeeze, bar, tail }
	}

	#[test]
	fn parents_give_way_before_the_git_part_and_the_leaf() {
		let w = widths(&[(60.0, 40.0, false), (50.0, 40.0, false)]);
		assert_eq!(w.fit(270.0), fit(0, false, Bar::Whole, Tail::Whole));
		assert_eq!(w.fit(250.0), fit(0, true, Bar::Whole, Tail::Whole));
		assert_eq!(w.fit(240.0), fit(1, false, Bar::Whole, Tail::Whole));
		assert_eq!(w.fit(230.0), fit(1, true, Bar::Whole, Tail::Whole));
		assert_eq!(w.fit(190.0), fit(2, false, Bar::Whole, Tail::Whole));
		assert_eq!(w.fit(150.0), fit(2, false, Bar::Whole, Tail::Bare));
		assert_eq!(w.fit(140.0), fit(2, false, Bar::Hidden, Tail::Branch));
		assert_eq!(w.fit(100.0), fit(2, false, Bar::Hidden, Tail::Leaf));
	}

	#[test]
	fn the_labels_give_way_between_the_parents_and_the_branch() {
		// A 100px title (107 with its gap, 60 to give before its 40px
		// floor) and a session name taking 54.
		let w = Widths {
			title: [100.0, 107.0],
			session: 54.0,
			..widths(&[(60.0, 40.0, false), (50.0, 40.0, false)])
		};
		assert_eq!(w.fit(250.0), fit(0, true, Bar::Whole, Tail::Whole));
		assert_eq!(w.fit(190.0), fit(2, false, Bar::Whole, Tail::Whole));
		assert_eq!(w.fit(170.0), fit(2, false, Bar::Title(20.0), Tail::Whole));
		assert_eq!(w.fit(130.0), fit(2, false, Bar::Title(60.0), Tail::Whole));
		assert_eq!(w.fit(129.0), fit(2, false, Bar::Title(60.0), Tail::Bare));
		assert_eq!(w.fit(89.0), fit(2, false, Bar::Session, Tail::Bare));
		assert_eq!(w.fit(35.0), fit(2, false, Bar::Hidden, Tail::Bare));
		assert_eq!(w.fit(-15.0), fit(2, false, Bar::Hidden, Tail::Branch));
		assert_eq!(w.fit(-30.0), fit(2, false, Bar::Hidden, Tail::Leaf));
	}

	#[test]
	fn the_collapsed_middle_never_shows_beside_the_marker() {
		// `tmp / … / d`: hiding `tmp` alone would fit but leave `… / … / d`.
		let w = widths(&[(60.0, 60.0, false), (30.0, 30.0, true), (50.0, 40.0, false)]);
		assert_eq!(w.fit(300.0), fit(0, false, Bar::Whole, Tail::Whole));
		assert_eq!(w.fit(299.0), fit(2, false, Bar::Whole, Tail::Whole));
	}

	#[test]
	fn long_paths_collapse_in_the_middle() {
		assert_eq!(segments("~"), ["~"]);
		assert_eq!(segments("/"), ["/"]);
		assert_eq!(segments("~/work/stencil"), ["~", "work", "stencil"]);
		assert_eq!(segments("/usr/local/share/man/man1"), ["usr", "…", "man", "man1"]);
	}
}
