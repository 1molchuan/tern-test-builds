//! The Application panel.
//!
//! A sidebar of sections (App state, Menus, System,
//! Web views) beside the chosen one; JSON sections show in a [`JsonTree`].
//! The toolbar refreshes now (⌘R) and turns auto refresh on and off.

use stencil_ui::{EventKind, Key, NodeId, Tag, Ui, ui};

use super::{
	Request, WebView,
	json::{JsonAction, JsonTree},
};
use crate::{
	link::{Highlight, Request as Top, Tab},
	view::{Devtools, Effect, Hosts},
};

/// The sidebar's sections.
const SECTIONS: [(&str, &str); 4] = [
	("App state", "What the app reports as its state (the state control command)"),
	("Menus", "The document's native menus"),
	("System", "Notifications, dialogs, badge, global shortcuts and keychain accounts"),
	("Web views", "Elements showing web pages"),
];

/// The mounted Application panel.
pub struct Panel {
	/// Its root element.
	pub root: NodeId,
	/// One nav row per section.
	nav:      Vec<NodeId>,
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
	pub fn mount(ui: &mut Ui<Devtools>, hosts: &Hosts) -> Self {
		let host = hosts.panel(Tab::Application);
		let r = ui!(ui, host =>
			<div class="dt-app">
				<nav ref=side class="dt-app-nav" role="tablist" aria-orientation="vertical"
					aria-label="Application sections"/>
				<div class="dt-app-main">
					<div class="dt-toolbar">
						<span ref=title class="dt-app-title"/>
						<span class="dt-fill"/>
						<button ref=auto class="dt-tool sm on" aria-pressed="true"
							title="Auto refresh every second" aria-label="Auto refresh"
							on:click={|dt: &mut Devtools, _| {
								let on = !dt.model().application.auto;
								dt.send(Top::Application(Request::Auto(on)));
							}}><i:repeat/></button>
						<button class="dt-tool sm" title="Refresh  ⌘R" aria-label="Refresh"
							on:click={|dt: &mut Devtools, _| dt.send(Top::Application(Request::Refresh))}>
							<i:refresh/></button>
					</div>
					<div ref=body class="dt-app-body"/>
				</div>
			</div>
		);
		let mut nav = Vec::new();
		let mut bodies = Vec::new();
		for (i, (label, hint)) in SECTIONS.iter().enumerate() {
			let row = ui.create(Tag::Button);
			ui.add_class(row, "dt-app-row");
			ui.set_attr(row, "role", "tab");
			ui.set_attr(row, "title", *hint);
			ui.set_attr(row, "aria-selected", "false");
			ui.append_text(row, label);
			ui.append(r.side, row);
			ui.on(row, EventKind::Click, move |dt: &mut Devtools, _| show(dt, i));
			nav.push(row);
			let body = ui.create(Tag::Div);
			ui.add_class(body, "dt-app-sec");
			ui.set_attr(body, "role", "tabpanel");
			ui.set_attr(body, "aria-label", *label);
			ui.append(r.body, body);
			bodies.push(body);
		}
		let trees = [
			JsonTree::mount(ui, bodies[0], "App state"),
			JsonTree::mount(ui, bodies[1], "Menus"),
			JsonTree::mount(ui, bodies[2], "System"),
		];
		let webviews = ui.create(Tag::Div);
		ui.add_class(webviews, "dt-app-web");
		ui.set_attr(webviews, "role", "list");
		ui.append(bodies[3], webviews);
		ui.on(r.body, EventKind::Click, |dt: &mut Devtools, ev| click(dt, ev.target));
		ui.on(r.body, EventKind::PointerMove, |dt: &mut Devtools, ev| {
			let node = web_link(dt, ev.target).map(Highlight::Node);
			dt.send(Top::Highlight(node));
		});
		ui.on(r.body, EventKind::PointerLeave, |dt: &mut Devtools, _| {
			dt.send(Top::Highlight(None));
		});
		ui.on(r.root, EventKind::KeyDown, |dt: &mut Devtools, ev| {
			let cmd = if cfg!(target_os = "macos") {
				ev.mods.meta
			} else {
				ev.mods.ctrl
			};
			let handled = match ev.key.clone() {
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
	fn select(&mut self, ui: &mut Ui<Devtools>, at: usize) {
		if self.at == at {
			return;
		}
		self.at = at;
		for (i, (row, body)) in self.nav.iter().zip(&self.bodies).enumerate() {
			ui.toggle_class(*row, "on", i == at);
			ui.set_attr(*row, "aria-selected", if i == at { "true" } else { "false" });
			ui.set_attr(*row, "tabindex", if i == at { "0" } else { "-1" });
			ui.toggle_class(*body, "on", i == at);
		}
		ui.set_text(self.title, SECTIONS[at].0);
	}

	/// Renders what the agent published.
	pub fn render(dt: &mut Devtools) {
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
fn show(dt: &mut Devtools, at: usize) {
	let p = &mut dt.panels.application;
	p.select(&mut dt.ui, at);
	dt.ui.focus(p.nav[at]);
}

/// A click in the section bodies: JSON trees and web view links.
fn click(dt: &mut Devtools, target: NodeId) {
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
		Some(JsonAction::Copy(text)) => dt.effect(Effect::Copy(text)),
		Some(JsonAction::Render) => tree.render(&mut dt.ui),
		None => {},
	}
}

/// The web view element a link under `target` points at.
fn web_link(dt: &Devtools, target: NodeId) -> Option<NodeId> {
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
fn render_webviews(ui: &mut Ui<Devtools>, list: NodeId, webviews: &[WebView]) {
	ui.clear_children(list);
	if webviews.is_empty() {
		let empty = ui.create(Tag::Div);
		ui.add_class(empty, "dt-empty");
		ui.append_text(empty, "This document shows no web pages.");
		ui.append(list, empty);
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
		ui.append_text(
			title,
			if w.title.is_empty() {
				"Untitled page"
			} else {
				&w.title
			},
		);
		ui.append(head, title);
		for (on, flag) in [(w.hidden, "hidden"), (w.focused, "focused")] {
			if on {
				let chip = ui.create(Tag::Span);
				ui.add_class(chip, "dt-chip");
				ui.append_text(chip, flag);
				ui.append(head, chip);
			}
		}
		ui.append(row, head);
		let url = ui.create(Tag::Div);
		ui.add_class(url, "dt-app-wv-url");
		ui.add_class(url, "dt-code");
		ui.append_text(
			url,
			if w.url.is_empty() {
				"(nothing loaded)"
			} else {
				&w.url
			},
		);
		ui.append(row, url);
		let meta = ui.create(Tag::Div);
		ui.add_class(meta, "dt-app-wv-meta");
		ui.add_class(meta, "dt-code");
		let link = ui.create(Tag::Button);
		ui.add_class(link, "dt-link");
		ui.add_class(link, "dt-tag");
		ui.set_attr(link, "data-wv", i.to_string());
		ui.set_attr(link, "title", "Reveal in Elements");
		ui.append_text(link, &w.label);
		ui.append(meta, link);
		let [x, y, wd, h] = w.rect;
		let geo = ui.create(Tag::Span);
		ui.append_text(geo, &format!("{wd:.0} × {h:.0} at {x:.0}, {y:.0}"));
		ui.append(meta, geo);
		ui.append(row, meta);
		ui.append(list, row);
	}
}
