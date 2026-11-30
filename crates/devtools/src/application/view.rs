//! The Application panel.
//!
//! A sidebar of sections (App state, Menus, System,
//! Web views) beside the chosen one; JSON sections show in a [`JsonTree`].
//! The toolbar refreshes now (⌘R) and turns auto refresh on and off.

use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_kit::{Empty, EmptySize, JsonAction, JsonTree, Tab as KitTab, Tabs, TabsHandle};
use stencil_ui::{Component, EventKind, Key, NodeId, Tag, Ui, ui};

use super::{Request, WebView};
use crate::{
	link::{Highlight, Request as Top, Tab},
	view::{Front, Hosts},
};

/// The sidebar's sections.
const SECTIONS: [(&str, &str); 4] = [
	("application.app_state", "application.app_state_hint"),
	("application.menus", "application.menus_hint"),
	("application.system", "application.system_hint"),
	("application.web_views", "application.web_views_hint"),
];

/// The mounted Application panel.
pub struct Panel {
	/// Its root element.
	pub root: NodeId,
	/// One nav row per section.
	nav:      TabsHandle,
	/// One body per section.
	bodies:   Vec<NodeId>,
	/// The section shown.
	at:       usize,
	/// The section title in the toolbar.
	title:    NodeId,
	/// The auto refresh toggle.
	auto:     NodeId,
	/// App state, menus, system.
	trees:    [JsonTree; 3],
	/// The web views list.
	webviews: NodeId,
	/// The web views shown.
	shown:    Vec<WebView>,
	/// The model version rendered.
	seen:     u64,
}

impl Panel {
	/// Mounts the panel into its host.
	pub fn mount(ui: &mut Ui<Front>, hosts: &Hosts) -> Self {
		let host = hosts.panel(Tab::Application);
		let r = ui!(ui, host =>
			<div class="dt-app">
				<div ref=side/>
				<div class="dt-app-main">
					<div class="dt-toolbar">
						<span ref=title class="dt-app-title"/>
						<span class="dt-fill"/>
						<button ref=auto class="dt-tool sm on" aria-pressed="true"
							title={tr!("application.auto_refresh_title")} aria-label={tr!("application.auto_refresh")}
							on:click={|dt: &mut Front, _| {
								let on = !dt.model().application.auto;
								dt.send(Top::Application(Request::Auto(on)));
							}}><i:repeat/></button>
						<button class="dt-tool sm" title={tr!("application.refresh_shortcut")} aria-label={tr!("application.refresh")}
							on:click={|dt: &mut Front, _| dt.send(Top::Application(Request::Refresh))}>
							<i:refresh/></button>
					</div>
					<div ref=body class="dt-app-body"/>
				</div>
			</div>
		);
		let tabs = SECTIONS
			.iter()
			.enumerate()
			.map(|(i, (label, _))| KitTab::new(i.to_string(), tr!(*label)))
			.collect();
		let nav = Tabs::<Front>::default()
			.tabs(tabs)
			.selected("0")
			.label(tr!("application.sections"))
			.class("dt-app-nav")
			.tab_class("dt-app-row")
			.on_select(|dt, value| {
				if let Ok(at) = value.parse::<usize>() {
					show(dt, at);
				}
			})
			.mount(ui, r.root);
		ui.set_attr(nav.root, "aria-orientation", "vertical");
		ui.insert_before(r.root, nav.root, Some(r.side));
		ui.remove(r.side);
		for (row, (_, hint)) in nav.tabs.iter().zip(SECTIONS) {
			ui.set_attr(*row, "title", tr!(hint));
		}
		let mut bodies = Vec::new();
		for (label, _) in SECTIONS {
			let body = ui.create(Tag::Div);
			ui.add_class(body, "dt-app-sec");
			ui.set_attr(body, "role", "tabpanel");
			ui.set_attr(body, "aria-label", tr!(label));
			ui.append(r.body, body);
			bodies.push(body);
		}
		let trees = [
			JsonTree::mount(ui, bodies[0], &tr!("application.app_state")),
			JsonTree::mount(ui, bodies[1], &tr!("application.menus")),
			JsonTree::mount(ui, bodies[2], &tr!("application.system")),
		];
		let webviews = ui.create(Tag::Div);
		ui.add_class(webviews, "dt-app-web");
		ui.set_attr(webviews, "role", "list");
		ui.append(bodies[3], webviews);
		ui.on(r.body, EventKind::Click, |dt: &mut Front, ev| click(dt, ev.target));
		ui.on(r.body, EventKind::PointerMove, |dt: &mut Front, ev| {
			let node = web_link(dt, ev.target).map(Highlight::Node);
			dt.send(Top::Highlight(node));
		});
		ui.on(r.body, EventKind::PointerLeave, |dt: &mut Front, _| {
			dt.send(Top::Highlight(None));
		});
		ui.on(r.root, EventKind::KeyDown, |dt: &mut Front, ev| {
			// ⌘, or a PC's Ctrl: hosts report both as `primary`.
			let cmd = ev.mods.primary;
			let handled = match ev.key {
				Some(Key::Char(c)) if cmd && c.eq_ignore_ascii_case(&'r') => {
					dt.send(Top::Application(Request::Refresh));
					true
				},
				Some(Key::Up) if dt.ui.closest(ev.target, ".dt-app-nav").is_some() => {
					let at = dt.panels.application.at;
					show(dt, at.saturating_sub(1));
					true
				},
				Some(Key::Down) if dt.ui.closest(ev.target, ".dt-app-nav").is_some() => {
					let at = dt.panels.application.at;
					show(dt, (at + 1).min(SECTIONS.len() - 1));
					true
				},
				_ => false,
			};
			if handled {
				ev.prevent();
				ev.stop();
			}
		});
		let mut panel = Self {
			root: r.root,
			nav,
			bodies,
			at: usize::MAX,
			title: r.title,
			auto: r.auto,
			trees,
			webviews,
			shown: Vec::new(),
			seen: u64::MAX,
		};
		panel.select(ui, 0);
		panel
	}

	/// Shows section `at`.
	fn select(&mut self, ui: &mut Ui<Front>, at: usize) {
		if self.at == at {
			return;
		}
		self.at = at;
		self.nav.set_selected(ui, at);
		for (i, body) in self.bodies.iter().enumerate() {
			ui.toggle_class(*body, "on", i == at);
		}
		ui.set_text(self.title, &tr!(SECTIONS[at].0));
	}

	/// Renders what the agent published.
	pub fn render(dt: &mut Front) {
		if dt.view().tab != Tab::Application {
			return;
		}
		let version = dt.model().application.version;
		if dt.panels.application.seen == version {
			return;
		}
		dt.panels.application.seen = version;
		let (state, menus, system, webviews, auto) = {
			let m = dt.model();
			let a = &m.application;
			(a.state.clone(), a.menus.clone(), a.system.clone(), a.webviews.clone(), a.auto)
		};
		let p = &mut dt.panels.application;
		let ui = &mut dt.ui;
		ui.toggle_class(p.auto, "on", auto);
		ui.set_attr(p.auto, "aria-pressed", if auto { "true" } else { "false" });
		for (tree, value) in p.trees.iter_mut().zip([&state, &menus, &system]) {
			tree.set(ui, value);
		}
		if p.shown != webviews {
			render_webviews(ui, p.webviews, &webviews);
			p.shown = webviews;
		}
	}
}

/// Shows section `at` and focuses its nav row.
fn show(dt: &mut Front, at: usize) {
	let p = &mut dt.panels.application;
	p.select(&mut dt.ui, at);
	dt.ui.focus(p.nav.tabs[at]);
}

/// A click in the section bodies: JSON trees and web view links.
fn click(dt: &mut Front, target: NodeId) {
	if let Some(node) = web_link(dt, target) {
		dt.reveal_node(node);
		return;
	}
	let p = &mut dt.panels.application;
	let Some(tree) = p
		.trees
		.iter_mut()
		.find(|t| dt.ui.inclusive_ancestors(target).any(|a| a == t.root))
	else {
		return;
	};
	match tree.click(&dt.ui, target) {
		Some(JsonAction::Copy(text)) => dt.copy(text),
		Some(JsonAction::Render | JsonAction::Expand(_)) => tree.render(&mut dt.ui),
		None => {},
	}
}

/// The web view element a link under `target` points at.
fn web_link(dt: &Front, target: NodeId) -> Option<NodeId> {
	let link = dt.ui.closest(target, "[data-wv]")?;
	let at: usize = dt
		.ui
		.attr(link, "data-wv")
		.and_then(|v| v.text())?
		.parse()
		.ok()?;
	dt.panels.application.shown.get(at).map(|w| w.node)
}

/// Rebuilds the web views list.
fn render_webviews(ui: &mut Ui<Front>, list: NodeId, webviews: &[WebView]) {
	ui.clear_children(list);
	if webviews.is_empty() {
		Empty::<Front>::default()
			.body(tr!("application.no_web_views"))
			.size(EmptySize::Inline)
			.skin(stencil_kit::EmptySkin { root: "dt-empty", ..Default::default() })
			.mount(ui, list);
		return;
	}
	for (i, w) in webviews.iter().enumerate() {
		let row = ui.create(Tag::Div);
		ui.add_class(row, "dt-app-wv");
		ui.set_attr(row, "role", "listitem");
		let head = ui.create(Tag::Div);
		ui.add_class(head, "dt-app-wv-head");
		let title = ui.create(Tag::Span);
		ui.add_class(title, "dt-app-wv-title");
		if w.title.is_empty() {
			ui.append_text(title, &tr!("application.untitled_page"));
		} else {
			ui.append_text(title, &w.title);
		}
		ui.append(head, title);
		for (on, flag) in [(w.hidden, "application.hidden"), (w.focused, "application.focused")] {
			if on {
				let chip = ui.create(Tag::Span);
				ui.add_class(chip, "dt-chip");
				ui.append_text(chip, &tr!(flag));
				ui.append(head, chip);
			}
		}
		ui.append(row, head);
		let url = ui.create(Tag::Div);
		ui.add_class(url, "dt-app-wv-url");
		ui.add_class(url, "dt-code");
		if w.url.is_empty() {
			ui.append_text(url, &tr!("application.nothing_loaded"));
		} else {
			ui.append_text(url, &w.url);
		}
		ui.append(row, url);
		let meta = ui.create(Tag::Div);
		ui.add_class(meta, "dt-app-wv-meta");
		ui.add_class(meta, "dt-code");
		let link = ui.create(Tag::Button);
		ui.add_class(link, "dt-link");
		ui.add_class(link, "dt-tag");
		ui.set_attr(link, "data-wv", i.to_string());
		ui.set_attr(link, "title", tr!("application.reveal_in_elements"));
		ui.append_text(link, &w.label);
		ui.append(meta, link);
		let r = w.rect;
		let geo = ui.create(Tag::Span);
		ui.append_text(
			geo,
			&tr!(
				"application.geometry",
				width = format!("{:.0}", r.w),
				height = format!("{:.0}", r.h),
				x = format!("{:.0}", r.x),
				y = format!("{:.0}", r.y)
			),
		);
		ui.append(meta, geo);
		ui.append(row, meta);
		ui.append(list, row);
	}
}
