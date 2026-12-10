//! [`Front`]: the devtools window's document.
//!
//! The shell (toolbar with the picker, the device toggle, the panel tabs,
//! issue counts and settings; the panels; the Elements sidebar; the Esc
//! drawer) and the [`Hosts`] each domain's panel mounts into.
//!
//! ```text
//! ┌ .dt-bar ─ [⌖] [▭] │ Elements Console Sources … ─────── ⚠3 ✖1  ⚙ ┐
//! ├ .dt-device (device toolbar, when shown) ───────────────────────────┤
//! │ .dt-panels: one section per Tab; Elements is a split:              │
//! │   tree host │ .dt-side: Styles Computed Layout … + a host each     │
//! ├ .dt-drawer (Esc): Console Animations Rendering Changes ─────── ✕ ──┤
//! └────────────────────────────────────────────────────────────────────┘
//! ```
//!
//! Keys: ⇧⌘C picks an element, ⇧⌘M toggles the device toolbar, ⌘] / ⌘[
//! move between panels, Esc opens and closes the drawer, ⌥⌘I closes the
//! window (Ctrl on other platforms).

use std::{cell::Ref, path::PathBuf};

use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_kit::{
	Axis, Menu, MenuHandle, MenuItem, Split, SplitHandle, Tab as KitTab, Tabs, TabsHandle, Theme,
};
use stencil_thread::Wake;
use stencil_ui::{
	Component, Event, EventKind, HasUi, Key, NodeId, ScrollBlock, Sheet, Tag, Ui, sheet, ui,
};

#[cfg(feature = "sources")]
use crate::sources;
use crate::{
	a11y, animations, application, audits, console, device, elements, layers,
	link::{DrawerTab, Model, Request, Shared, SideTab, Tab, View},
	memory, perf, recorder, rendering, styles,
};

/// Every devtools stylesheet, in cascade order after kit's: the shell's,
/// then the panels'.
const SHEETS: &[Sheet] = &[
	sheet!("devtools.css", "../../styles/devtools.css"),
	sheet!("elements.css", "../../styles/elements.css"),
	sheet!("styles.css", "../../styles/styles.css"),
	sheet!("console.css", "../../styles/console.css"),
	sheet!("sources.css", "../../styles/sources.css"),
	sheet!("perf.css", "../../styles/perf.css"),
	sheet!("application.css", "../../styles/application.css"),
	sheet!("recorder.css", "../../styles/recorder.css"),
	sheet!("animations.css", "../../styles/animations.css"),
];

/// Something the devtools window asks of its host (applied by the window
/// driver after each event, through `Front::take_effects`). Copies go
/// through the document's own clipboard request ([`Front::copy`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
	/// Shows a file in Finder / Explorer.
	Reveal(PathBuf),
	/// Opens a URL in the default browser.
	Open(String),
}

/// The elements each panel mounts into.
#[derive(Clone, Debug)]
pub struct Hosts {
	/// One per [`Tab`] (Elements: its tree pane).
	panels:     Vec<NodeId>,
	/// One per [`SideTab`].
	side:       Vec<NodeId>,
	/// One per [`DrawerTab`].
	drawer:     Vec<NodeId>,
	/// The device toolbar strip under the toolbar.
	pub device: NodeId,
	/// The toolbar's issue counters.
	pub issues: NodeId,
}

impl Hosts {
	/// `tab`'s panel (the Elements panel's tree pane).
	pub fn panel(&self, tab: Tab) -> NodeId {
		self.panels[tab.index()]
	}

	/// The Elements sidebar's `side` pane.
	pub fn side(&self, side: SideTab) -> NodeId {
		self.side[side.index()]
	}

	/// The drawer's `tab` pane.
	pub fn drawer(&self, tab: DrawerTab) -> NodeId {
		self.drawer[tab.index()]
	}
}

/// Every domain's mounted panel.
pub struct Panels {
	/// [`elements`].
	pub elements:    elements::view::Panel,
	/// [`styles`].
	pub styles:      styles::view::Panel,
	/// [`console`].
	pub console:     console::view::Panel,
	/// [`sources`].
	#[cfg(feature = "sources")]
	pub sources:     sources::view::Panel,
	/// [`perf`].
	pub perf:        perf::view::Panel,
	/// [`memory`].
	pub memory:      memory::view::Panel,
	/// [`application`].
	pub application: application::view::Panel,
	/// [`layers`].
	pub layers:      layers::view::Panel,
	/// [`a11y`].
	pub a11y:        a11y::view::Panel,
	/// [`audits`].
	pub audits:      audits::view::Panel,
	/// [`recorder`].
	pub recorder:    recorder::view::Panel,
	/// [`animations`].
	pub animations:  animations::view::Panel,
	/// [`rendering`].
	pub rendering:   rendering::view::Panel,
	/// [`device`].
	pub device:      device::view::Panel,
}

impl Panels {
	fn mount(ui: &mut Ui<Front>, hosts: &Hosts) -> Self {
		Self {
			elements: elements::view::Panel::mount(ui, hosts),
			styles: styles::view::Panel::mount(ui, hosts),
			console: console::view::Panel::mount(ui, hosts),
			#[cfg(feature = "sources")]
			sources: sources::view::Panel::mount(ui, hosts),
			perf: perf::view::Panel::mount(ui, hosts),
			memory: memory::view::Panel::mount(ui, hosts),
			application: application::view::Panel::mount(ui, hosts),
			layers: layers::view::Panel::mount(ui, hosts),
			a11y: a11y::view::Panel::mount(ui, hosts),
			audits: audits::view::Panel::mount(ui, hosts),
			recorder: recorder::view::Panel::mount(ui, hosts),
			animations: animations::view::Panel::mount(ui, hosts),
			rendering: rendering::view::Panel::mount(ui, hosts),
			device: device::view::Panel::mount(ui, hosts),
		}
	}
}

/// The shell's elements.
struct Shell {
	/// `#dt`.
	root:     NodeId,
	/// The picker button.
	pick:     NodeId,
	/// The device toolbar toggle.
	device:   NodeId,
	/// One tab per [`Tab`].
	tabs:     TabsHandle,
	/// One section per [`Tab`].
	sections: Vec<NodeId>,
	/// One tab per [`SideTab`].
	side:     TabsHandle,
	/// One tab per [`DrawerTab`].
	drawer:   TabsHandle,
	/// Elements tree │ sidebar.
	sidebar:  SplitHandle,
	/// Panels │ drawer.
	body:     SplitHandle,
	/// The settings button.
	gear:     NodeId,
	/// The More panels button.
	more:     NodeId,
	/// The view last rendered.
	shown:    Option<View>,
	/// The drawer tab Esc reopens.
	last:     DrawerTab,
}

/// The devtools window's document and front-end state.
pub struct Front {
	/// The document.
	pub ui:          Ui<Self>,
	/// Shared with the inspected window's [`crate::Inspector`].
	pub(crate) link: Shared,
	/// The panels.
	pub panels:      Panels,
	/// The shell.
	shell:           Shell,
	/// Host requests not yet taken.
	effects:         Vec<Effect>,
	/// The system appearance is dark.
	system_dark:     bool,
	/// The theme setting: `None` follows the system.
	theme:           Option<bool>,
	/// The core model version last rendered.
	seen:            u64,
	/// The translation revision last mounted.
	locale:          u64,
	/// The open menu: one at a time, closed by input outside it (kit
	/// [`Menu`] light dismiss).
	menu:            Option<OpenMenu>,
}

/// A menu [`Front`] opened.
#[derive(Clone, Copy, Debug)]
struct OpenMenu {
	/// The mounted menu.
	handle: MenuHandle,
	/// The button it drops from, which toggles it; `None` for a context menu.
	anchor: Option<NodeId>,
}

impl HasUi for Front {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

impl Front {
	/// Mounts the devtools document over `link`.
	pub(crate) fn new(link: Shared) -> Self {
		let mut ui = Ui::<Self>::new();
		stencil_kit::install(&mut ui, &[&stencil_theme_geist::GEIST]);
		stencil_kit::add_sheets(&mut ui, &[stencil_highlight::SHEET]);
		<stencil_highlight::Highlight as stencil_ui::Plugin>::register();
		stencil_kit::add_sheets(&mut ui, SHEETS);
		let (shell, hosts) = mount_shell(&mut ui);
		let panels = Panels::mount(&mut ui, &hosts);
		// Listen on the document root so keys also work with nothing focused.
		let root = ui.root();
		ui.on(root, EventKind::KeyDown, |dt: &mut Self, ev| dt.key(ev));
		let mut dt = Self {
			ui,
			link,
			panels,
			shell,
			effects: Vec::new(),
			system_dark: false,
			theme: None,
			seen: u64::MAX,
			locale: stencil_i18n::revision(),
			menu: None,
		};
		dt.refresh();
		dt
	}

	/// The window title: `DevTools — <inspected window>`.
	pub fn title(&self) -> String {
		tr!("shell.title", title = self.link.borrow().model.title.as_str())
	}

	/// Sets how the agent wakes this window.
	pub fn set_waker(&mut self, wake: Wake) {
		let mut link = self.link.borrow_mut();
		#[cfg(any(target_os = "macos", target_os = "linux", windows))]
		if let Some(peer) = &link.peer {
			peer.waker(wake.clone());
		}
		link.wake_front = wake;
	}

	/// The system appearance is (now) dark or light.
	pub fn appearance(&mut self, dark: bool) {
		self.system_dark = dark;
		self.apply_theme();
	}

	/// Renders what the agent published since the last refresh (on every
	/// wake).
	pub fn refresh(&mut self) {
		#[cfg(any(target_os = "macos", target_os = "linux", windows))]
		crate::remote::receive(&mut self.link.borrow_mut());
		let revision = stencil_i18n::revision();
		if self.locale != revision {
			self.locale = revision;
			self.ui.sync_locale();
			self.close_menu();
			styles::view::close_for_locale(self);
			let drawer_fraction = self.shell.body.fraction(&self.ui);
			let sidebar_fraction = self.shell.sidebar.fraction(&self.ui);
			let (mut shell, hosts) = mount_shell(&mut self.ui);
			shell.body.set_fraction(&mut self.ui, drawer_fraction);
			shell.sidebar.set_fraction(&mut self.ui, sidebar_fraction);
			shell.last = self.shell.last;
			let mut panels = Panels::mount(&mut self.ui, &hosts);
			#[cfg(feature = "sources")]
			sources::view::preserve_for_locale(self, &mut panels.sources);
			console::view::preserve_for_locale(self, &mut panels.console);
			self.ui.remove(self.shell.root);
			self.shell = shell;
			self.panels = panels;
			self.seen = u64::MAX;
		}
		let version = self.link.borrow().model.version;
		if self.seen != version {
			self.seen = version;
			let (picking, title) = {
				let model = self.model();
				(model.picking, model.title.clone())
			};
			self.ui.toggle_class(self.shell.pick, "on", picking);
			let pressed = if picking { "true" } else { "false" };
			self.ui.set_attr(self.shell.pick, "aria-pressed", pressed);
			self.ui.set_attr(
				self.shell.root,
				"aria-label",
				tr!("shell.title", title = title.as_str()),
			);
		}
		self.render_view();
		elements::view::Panel::render(self);
		styles::view::Panel::render(self);
		console::view::Panel::render(self);
		#[cfg(feature = "sources")]
		sources::view::Panel::render(self);
		perf::view::Panel::render(self);
		memory::view::Panel::render(self);
		application::view::Panel::render(self);
		layers::view::Panel::render(self);
		a11y::view::Panel::render(self);
		audits::view::Panel::render(self);
		recorder::view::Panel::render(self);
		animations::view::Panel::render(self);
		rendering::view::Panel::render(self);
		device::view::Panel::render(self);
	}

	/// Advances frame-driven front-end work to `now_ms` (the Sources
	/// editor's caret, highlighting and layout). Returns whether a frame is
	/// needed on every refresh.
	#[cfg(feature = "sources")]
	pub fn tick(&mut self, now_ms: f64) -> bool {
		sources::view::tick(self, now_ms)
	}

	/// Advances frame-driven front-end work to `now_ms`: none without the
	/// Sources panel, so no frame is needed.
	#[cfg(not(feature = "sources"))]
	pub const fn tick(&mut self, _now_ms: f64) -> bool {
		false
	}

	/// Host requests queued since the last call.
	pub fn take_effects(&mut self) -> Vec<Effect> {
		std::mem::take(&mut self.effects)
	}

	/// Whether the window should close (its close button, ⌥⌘I, or the
	/// inspected window going away).
	pub fn closed(&self) -> bool {
		self.link.borrow().closed
	}

	/// Closes the devtools: the inspected window detaches the agent.
	pub fn close(&mut self) {
		let mut link = self.link.borrow_mut();
		link.closed = true;
		link.wake_target();
	}

	/// What the agent published.
	pub fn model(&self) -> Ref<'_, Model> {
		Ref::map(self.link.borrow(), |link| &link.model)
	}

	/// What the window shows.
	pub fn view(&self) -> View {
		self.link.borrow().view
	}

	/// Queues `request` for the agent.
	pub fn send(&mut self, request: Request) {
		self.link.borrow_mut().send(request);
	}

	/// Queues a host request.
	pub fn effect(&mut self, effect: Effect) {
		self.effects.push(effect);
	}

	/// Copies `text` to the clipboard the way a text copy does: every driver
	/// takes the document's copy request after the event (a window's
	/// pasteboard, a session's headless clipboard).
	pub fn copy(&mut self, text: String) {
		self.ui.copy(text);
	}

	/// Shows panel `tab`.
	pub fn show(&mut self, tab: Tab) {
		self.set_view(|v| v.tab = tab);
	}

	/// Shows the Elements panel with sidebar pane `side`.
	pub fn show_side(&mut self, side: SideTab) {
		self.set_view(|v| {
			v.tab = Tab::Elements;
			v.side = side;
		});
	}

	/// Opens the drawer at `tab`, or closes it.
	pub fn show_drawer(&mut self, tab: Option<DrawerTab>) {
		if let Some(tab) = tab {
			self.shell.last = tab;
		}
		self.set_view(|v| v.drawer = tab);
	}

	/// Shows or hides the device toolbar.
	pub fn show_device(&mut self, on: bool) {
		self.set_view(|v| v.device = on);
	}

	/// Selects `node` and shows it in the Elements panel (a console link,
	/// an audit issue, a layer).
	pub fn reveal_node(&mut self, node: NodeId) {
		self.send(Request::Select(Some(node)));
		self.show(Tab::Elements);
	}

	/// Opens stylesheet `sheet` in the Sources panel at `line` and `column`
	/// (1-based; a Styles rule's source link).
	#[cfg(feature = "sources")]
	pub fn reveal_source(&mut self, sheet: &str, line: u32, column: u32) {
		self.show(Tab::Sources);
		sources::view::reveal(self, sheet, line, column);
	}

	/// A Styles rule's or audit's source link: without the Sources panel
	/// there is nowhere to open it, so nothing happens.
	#[cfg(not(feature = "sources"))]
	pub const fn reveal_source(&mut self, _sheet: &str, _line: u32, _column: u32) {}

	/// Changes the view, tells the agent (it computes what shows) and
	/// renders the shell.
	fn set_view(&mut self, change: impl FnOnce(&mut View)) {
		let view = {
			let mut link = self.link.borrow_mut();
			change(&mut link.view);
			link.wake_target();
			link.view
		};
		if self.shell.shown != Some(view) {
			self.refresh();
		}
	}

	/// Brings tabs, sections, sidebar, drawer and device strip in line with
	/// the view.
	fn render_view(&mut self) {
		let view = self.view();
		if self.shell.shown == Some(view) {
			return;
		}
		self.shell.shown = Some(view);
		let ui = &mut self.ui;
		self.shell.tabs.set_selected(ui, view.tab.index());
		self.shell.side.set_selected(ui, view.side.index());
		for (i, tab) in Tab::ALL.iter().enumerate() {
			ui.toggle_class(self.shell.sections[i], "on", *tab == view.tab);
		}
		// A narrow window scrolls the strip: keep the shown panel's tab in it.
		ui.scroll_into_view(self.shell.tabs.tabs[view.tab.index()], ScrollBlock::Nearest);
		let root = self.shell.root;
		ui.set_attr(root, "data-side", side_key(view.side));
		if let Some(tab) = view.drawer {
			self.shell.drawer.set_selected(ui, tab.index());
		}
		ui.set_attr(root, "data-drawer", view.drawer.map_or_default(drawer_key));
		self.shell.body.set_second_shown(ui, view.drawer.is_some());
		ui.toggle_class(root, "device", view.device);
		ui.toggle_class(self.shell.device, "on", view.device);
	}

	/// Opens `menu` under toolbar button `anchor`, closing any open menu;
	/// when the open one is `anchor`'s own, only closes it (the button
	/// toggles its menu).
	pub(crate) fn open_menu_below(&mut self, menu: Menu<Self>, anchor: NodeId) {
		if self.close_menu().is_some_and(|m| m.anchor == Some(anchor)) {
			return;
		}
		let handle = menu.open_below(&mut self.ui, anchor);
		self.menu = Some(OpenMenu { handle, anchor: Some(anchor) });
	}

	/// Opens `menu` as a context menu at viewport (`x`, `y`), kept on
	/// screen, closing any open menu.
	pub(crate) fn open_menu_at(&mut self, menu: Menu<Self>, x: f32, y: f32) {
		self.close_menu();
		let handle = menu.open_at(&mut self.ui, x, y);
		self.menu = Some(OpenMenu { handle, anchor: None });
	}

	/// Closes the open menu; returns it when one was still open.
	fn close_menu(&mut self) -> Option<OpenMenu> {
		let open = self.menu.take().filter(|m| m.handle.is_open(&self.ui))?;
		open.handle.close(&mut self.ui);
		Some(open)
	}

	/// Applies the theme setting over the system appearance.
	fn apply_theme(&mut self) {
		let dark = self.theme.unwrap_or(self.system_dark);
		if dark { Theme::Dark } else { Theme::Light }.apply(&mut self.ui);
	}

	/// The settings menu under the gear.
	fn settings(&mut self) {
		let theme = self.theme;
		let pick = |label: std::borrow::Cow<'static, str>, value: Option<bool>| {
			MenuItem::new(label)
				.radio(theme == value)
				.on_click(move |dt: &mut Self| {
					dt.theme = value;
					dt.apply_theme();
				})
		};
		let menu = Menu::<Self>::default()
			.item(MenuItem::section(tr!("shell.theme")))
			.item(pick(tr!("shell.theme_system"), None))
			.item(pick(tr!("shell.theme_light"), Some(false)))
			.item(pick(tr!("shell.theme_dark"), Some(true)))
			.item(MenuItem::separator())
			.item(
				MenuItem::new(tr!("shell.close"))
					.keys("⌥⌘I")
					.on_click(Self::close),
			);
		self.open_menu_below(menu, self.shell.gear);
	}

	/// The More panels menu: every panel and drawer tab, wherever the strip
	/// cut them off.
	fn more(&mut self) {
		let view = self.view();
		let mut menu = Menu::<Self>::default().item(MenuItem::section(tr!("shell.panels")));
		for &tab in Tab::ALL {
			menu = menu.item(
				MenuItem::new(tab.label())
					.radio(view.tab == tab)
					.on_click(move |dt: &mut Self| dt.show(tab)),
			);
		}
		menu = menu
			.item(MenuItem::separator())
			.item(MenuItem::section(tr!("shell.drawer")));
		for &tab in DrawerTab::ALL {
			menu = menu.item(
				MenuItem::new(tab.label())
					.checked(view.drawer == Some(tab))
					.on_click(move |dt: &mut Self| dt.show_drawer(Some(tab))),
			);
		}
		self.open_menu_below(menu, self.shell.more);
	}

	/// The shell's keys (panels see theirs first).
	fn key(&mut self, event: &mut Event) {
		let Some(key) = event.key else {
			return;
		};
		let mods = event.mods;
		let cmd = mods.primary;
		let target = event.target;
		let typing = self
			.ui
			.closest(target, "input,textarea,[contenteditable]")
			.is_some();
		let handled = match key {
			Key::Char(c) if cmd && mods.shift && c.eq_ignore_ascii_case(&'c') => {
				let picking = self.model().picking;
				self.send(Request::Pick(!picking));
				true
			},
			Key::Char(c) if cmd && mods.shift && c.eq_ignore_ascii_case(&'m') => {
				let on = !self.view().device;
				self.show_device(on);
				true
			},
			// ⌥⌘I on macOS, Ctrl+Shift+I elsewhere: the inspected window's
			// toggle, here too.
			Key::Char(c)
				if cmd
					&& c.eq_ignore_ascii_case(&'i')
					&& if cfg!(target_os = "macos") {
						mods.alt
					} else {
						mods.shift
					} =>
			{
				self.close();
				true
			},
			Key::Char(']') if cmd => {
				self.step_tab(1);
				true
			},
			Key::Char('[') if cmd => {
				self.step_tab(Tab::ALL.len() - 1);
				true
			},
			Key::Escape if !typing => {
				let drawer = self.view().drawer;
				let last = self.shell.last;
				self.show_drawer(if drawer.is_some() { None } else { Some(last) });
				true
			},
			_ => false,
		};
		if handled {
			event.prevent();
			event.stop();
		}
	}

	/// Moves `by` panels along the tab strip, wrapping.
	fn step_tab(&mut self, by: usize) {
		let at = self.view().tab.index();
		self.show(Tab::ALL[(at + by) % Tab::ALL.len()]);
	}
}

/// `data-side` value for `side`.
const fn side_key(side: SideTab) -> &'static str {
	match side {
		SideTab::Styles => "styles",
		SideTab::Computed => "computed",
		SideTab::Layout => "layout",
		SideTab::Listeners => "listeners",
		SideTab::Properties => "properties",
		SideTab::Accessibility => "accessibility",
	}
}

/// `data-drawer` value for `tab`.
const fn drawer_key(tab: DrawerTab) -> &'static str {
	match tab {
		DrawerTab::Console => "console",
		DrawerTab::Animations => "animations",
		DrawerTab::Rendering => "rendering",
		#[cfg(feature = "sources")]
		DrawerTab::Changes => "changes",
	}
}

/// A section (`div.<class>`) under `parent`.
fn section(ui: &mut Ui<Front>, parent: NodeId, class: &str) -> NodeId {
	let node = ui.create(Tag::Div);
	ui.add_class(node, class);
	ui.append(parent, node);
	node
}

/// Mounts the shell; returns it and the panels' hosts.
fn mount_shell(ui: &mut Ui<Front>) -> (Shell, Hosts) {
	let body = ui.body();
	let r = ui!(ui, body =>
		<div id="dt" class="dt" role="application">
			<header class="dt-bar" role="toolbar" aria-label={tr!("shell.name")}>
				<button ref=pick class="dt-tool" title={tr!("shell.inspection_hint")}
					aria-label={tr!("shell.inspection")} aria-pressed="false"
					on:click={|dt: &mut Front, _| {
						let picking = dt.model().picking;
						dt.send(Request::Pick(!picking));
					}}><i:cursor/></button>
				<button ref=device class="dt-tool" title={tr!("shell.device_hint")}
					aria-label={tr!("shell.device")}
					on:click={|dt: &mut Front, _| {
						let on = !dt.view().device;
						dt.show_device(on);
					}}><i:monitor/></button>
				<span class="dt-sep" aria-hidden="true"/>
				<span ref=tabs class="dt-tabs-host"/>
				<button ref=more class="dt-tool" title={tr!("shell.more")} aria-label={tr!("shell.more")}
					on:click={|dt: &mut Front, _| dt.more()}><i:more/></button>
				<span class="dt-fill"/>
				<span ref=issues class="dt-issues"/>
				<button ref=gear class="dt-tool"
					title={tr!("shell.settings")} aria-label={tr!("shell.settings")}
					on:click={|dt: &mut Front, _| dt.settings()}><i:gear/></button>
			</header>
			<div ref=device_bar class="dt-device"/>
			<div ref=main class="dt-main"/>
		</div>
	);
	let split = Component::mount(
		Split::<Front>::default()
			.axis(Axis::Column)
			.fraction(0.64)
			.min(120.0, 96.0)
			.label(tr!("shell.resize_drawer")),
		ui,
		r.main,
	);
	let panels_root = section(ui, split.first, "dt-panels");
	let tabs = Tabs::<Front>::default()
		.tabs(
			Tab::ALL
				.iter()
				.map(|tab| {
					KitTab::new(tab.key(), tab.label()).controls(format!("dt-panel-{}", tab.index()))
				})
				.collect(),
		)
		.label(tr!("shell.panels"))
		.class("dt-tabs")
		.tab_class("dt-tab")
		.on_select(|dt, value| {
			if let Some(&tab) = Tab::ALL.iter().find(|tab| tab.key() == value) {
				dt.show(tab);
			}
		})
		.mount(ui, r.tabs);
	let mut sections = Vec::new();
	let mut panels = Vec::new();
	let mut side_tabs = None;
	let mut sidebar = None;
	let mut side = Vec::new();
	for &tab in Tab::ALL {
		let sec = section(ui, panels_root, "dt-panel");
		ui.set_attr(sec, "id", format!("dt-panel-{}", tab.index()));
		ui.set_attr(sec, "role", "tabpanel");
		ui.set_attr(sec, "data-tab", tab.key());
		sections.push(sec);
		if tab == Tab::Elements {
			let split = Component::mount(
				Split::<Front>::default()
					.fraction(0.6)
					.min(240.0, 220.0)
					.label(tr!("shell.resize_sidebar")),
				ui,
				sec,
			);
			sidebar = Some(split);
			panels.push(section(ui, split.first, "dt-el-main"));
			let aside = section(ui, split.second, "dt-side");
			side_tabs = Some(
				Tabs::<Front>::default()
					.tabs(
						SideTab::ALL
							.iter()
							.map(|pane| {
								KitTab::new(pane.key(), pane.label())
									.controls(format!("dt-side-{}", side_key(*pane)))
							})
							.collect(),
					)
					.label(tr!("shell.element_details"))
					.class("dt-subtabs")
					.tab_class("dt-subtab")
					.on_select(|dt, value| {
						if let Some(&pane) = SideTab::ALL.iter().find(|pane| pane.key() == value) {
							dt.show_side(pane);
						}
					})
					.mount(ui, aside),
			);
			let panes = section(ui, aside, "dt-side-body");
			for &pane in SideTab::ALL {
				let host = section(ui, panes, "dt-side-pane");
				ui.set_attr(host, "id", format!("dt-side-{}", side_key(pane)));
				ui.set_attr(host, "role", "tabpanel");
				ui.set_attr(host, "data-side", side_key(pane));
				side.push(host);
			}
		} else {
			panels.push(sec);
		}
	}
	let drawer_root = section(ui, split.second, "dt-drawer");
	let drawer_tabs = Tabs::<Front>::default()
		.tabs(
			DrawerTab::ALL
				.iter()
				.map(|tab| {
					KitTab::new(tab.key(), tab.label())
						.controls(format!("dt-drawer-{}", drawer_key(*tab)))
				})
				.collect(),
		)
		.label(tr!("shell.drawer"))
		.class("dt-subtabs")
		.tab_class("dt-subtab")
		.on_select(|dt, value| {
			if let Some(&tab) = DrawerTab::ALL.iter().find(|tab| tab.key() == value) {
				dt.show_drawer(Some(tab));
			}
		})
		.mount(ui, drawer_root);
	let strip = drawer_tabs.root;
	let mut drawer = Vec::new();
	let panes = section(ui, drawer_root, "dt-drawer-body");
	for &tab in DrawerTab::ALL {
		let host = section(ui, panes, "dt-drawer-pane");
		ui.set_attr(host, "id", format!("dt-drawer-{}", drawer_key(tab)));
		ui.set_attr(host, "role", "tabpanel");
		ui.set_attr(host, "data-drawer", drawer_key(tab));
		drawer.push(host);
	}
	section(ui, strip, "dt-fill");
	ui!(ui, strip =>
		<button class="dt-tool sm"
			title={tr!("shell.close_drawer_hint")} aria-label={tr!("shell.close_drawer")}
			on:click={|dt: &mut Front, _| dt.show_drawer(None)}><i:x/></button>
	);
	let shell = Shell {
		root: r.root,
		pick: r.pick,
		device: r.device,
		tabs,
		sections,
		side: side_tabs.expect("Elements panel provides sidebar tabs"),
		drawer: drawer_tabs,
		sidebar: sidebar.expect("Elements panel provides sidebar split"),
		body: split,
		gear: r.gear,
		more: r.more,
		shown: None,
		last: DrawerTab::Console,
	};
	let hosts = Hosts { panels, side, drawer, device: r.device_bar, issues: r.issues };
	(shell, hosts)
}

#[cfg(test)]
mod tests {
	use stencil_ui::PointerButton::Primary;

	use crate::testing::Pair;

	#[test]
	fn locale_refresh_rebuilds_shell_without_changing_panel_selection() {
		use stencil_i18n::{Locale, with_locale};

		let mut p = with_locale(Locale::EN, Pair::default);
		p.front.show(super::Tab::Memory);
		let panel = p.front.shell.sections[super::Tab::Memory.index()];

		with_locale(Locale::EN_XA, || {
			// Scoped locales do not advance the process-wide revision.
			p.front.locale = stencil_i18n::revision().wrapping_add(1);
			p.front.refresh();

			let front = &p.front;
			assert!(!front.ui.contains(panel));
			assert_eq!(front.view().tab, super::Tab::Memory);
			let panel = front.shell.sections[super::Tab::Memory.index()];
			assert_eq!(
				front
					.ui
					.attr(panel, "data-tab")
					.and_then(stencil_ui::AttrValue::text)
					.as_deref(),
				Some("Memory"),
			);
			assert_eq!(
				front
					.ui
					.attr(front.shell.gear, "aria-label")
					.and_then(stencil_ui::AttrValue::text)
					.as_deref(),
				Some(stencil_i18n::tr!("shell.settings").as_ref()),
			);
		});
	}

	#[test]
	fn a_second_press_on_a_toolbar_button_closes_its_menu() {
		let mut p = Pair::default();
		p.settle();
		let r = p.front.ui.rect(p.front.shell.gear);
		let (x, y) = r.center().into();
		p.press(x, y, Primary);
		assert_eq!(p.menus().len(), 1);
		p.press(x, y, Primary);
		assert!(p.menus().is_empty());
		p.press(x, y, Primary);
		assert_eq!(p.menus().len(), 1, "and a third opens it again");
	}
}
