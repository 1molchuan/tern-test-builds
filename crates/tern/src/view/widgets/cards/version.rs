//! The Version widget's card: the Tern this window runs and where its
//! updates stand, with what to do about them.
//!
//! - The hero is the version; beside it the commit it was built from (or
//!   Development build).
//! - Where the window updates itself (the desktop), a line says where the
//!   update stands as Settings › General › Updates does: up to date and when it
//!   checked, downloading, ready to install, failed.
//! - The foot opens the release notes, then Restart to Update while a build is
//!   ready, else Check for Updates.
//!
//! Styles: `styles/cards/version.css`.

use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{Component, EventKind, NodeId, Ui, ui};

use super::{
	super::draw::{Act, Glyph},
	Card, Cx, glyph_into,
};
use crate::{view::Tern, widgets::Builtin};

/// The Version widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(Version::default())
}

/// The version card: what it shows, and the nodes it shows it in.
#[derive(Default)]
struct Version {
	/// What it shows.
	model: Model,
	/// Its nodes, once mounted.
	nodes: Option<Nodes>,
}

/// What the card shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Model {
	/// The commit it was built from, else Development build.
	build:  String,
	/// Where the update stands: a tone class, an icon and the words; `None`
	/// where the window doesn't update itself.
	status: Option<(&'static str, Icon, String)>,
	/// The update button: Restart to Update while a build is ready, else Check
	/// for Updates; `None` where the window doesn't update itself.
	update: Option<Update>,
}

/// What the update button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(desktop), expect(dead_code, reason = "only desktop builds update themselves"))]
enum Update {
	/// Check for Updates.
	Check,
	/// Restart to Update.
	Restart,
}

impl Update {
	/// The command it runs, its icon and its label.
	fn parts(self) -> (&'static str, Icon, std::borrow::Cow<'static, str>) {
		match self {
			Self::Check => {
				("check_for_updates", Icon::Fetch, tr!("widgets.cards_version.check_for_updates"))
			},
			Self::Restart => {
				("restart_to_update", Icon::Download, tr!("widgets.cards_version.restart_to_update"))
			},
		}
	}
}

/// The nodes the card updates in place.
struct Nodes {
	/// The commit beside the version.
	build:  NodeId,
	/// The status section, and its line.
	status: (NodeId, NodeId),
	/// The update button.
	update: NodeId,
	/// What the update button showed.
	shown:  Option<Update>,
}

impl Model {
	/// What the card shows now.
	fn of(app: &Tern) -> Self {
		let build = crate::commit().map_or_else(
			|| tr!("widgets.cards_version.development_build").into_owned(),
			|commit| crate::short_commit(commit).to_owned(),
		);
		#[cfg(desktop)]
		{
			use crate::view::update;
			if update::applies(app) {
				let restart = update::pending(app).is_some();
				return Self {
					build,
					status: Some(update::describe(app)),
					update: Some(if restart {
						Update::Restart
					} else {
						Update::Check
					}),
				};
			}
		}
		#[cfg(not(desktop))]
		let _ = app;
		Self { build, status: None, update: None }
	}
}

impl Card for Version {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let model = Model::of(cx.app);
		let changed = self.nodes.is_none() || model != self.model;
		self.model = model;
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let nodes = self.nodes.get_or_insert_with(|| mount(ui, body));
		let m = &self.model;
		ui.set_text(nodes.build, &m.build);
		let (sec, line) = nodes.status;
		ui.set_attr(sec, "hidden", m.status.is_none());
		ui.clear_children(line);
		if let Some((tone, icon, words)) = &m.status {
			ui.set_attr(line, "data-tone", *tone);
			Component::<Tern>::mount(*icon, ui, line);
			ui!(ui, line => <span class="wgc-version-say">{words.clone()}</span>);
		}
		ui.set_attr(nodes.update, "hidden", m.update.is_none());
		if nodes.shown != m.update {
			nodes.shown = m.update;
			ui.clear_children(nodes.update);
			if let Some((_, icon, label)) = m.update.map(Update::parts) {
				Component::<Tern>::mount(icon, ui, nodes.update);
				ui.append_text(nodes.update, &label);
			}
		}
	}
}

/// Mounts the card's parts in `body`.
fn mount(ui: &mut Ui<Tern>, body: NodeId) -> Nodes {
	let head = ui!(ui, body =>
		<div class="wgc-head">
			<span ref=ico class="wgc-ico" aria-hidden="true"/>
			<span class="wgc-title">{tr!("widgets.cards_version.tern")}</span>
		</div>
	);
	glyph_into(ui, head.ico, &Glyph::Icon(Builtin::Version.icon()));
	let hero = ui!(ui, body =>
		<div class="wgc-hero">
			<span class="wgc-num">{crate::VERSION.to_owned()}</span>
			<span ref=build class="wgc-cap"/>
		</div>
	);
	let sec = ui!(ui, body =>
		<div class="wgc-sec wgc-version-up">
			<div ref=line class="wgc-version-line"/>
		</div>
	);
	let foot = ui!(ui, body =>
		<div class="wgc-foot">
			<span class="wgc-hint"/>
			<button ref=notes class="wgc-btn" title={tr!("widgets.cards_version.what_s_new_release_notes")}>
				<i:history/>"Release notes"
			</button>
			<button ref=update class="wgc-btn"/>
		</div>
	);
	ui.on(foot.notes, EventKind::Click, |app: &mut Tern, ev| {
		ev.stop();
		run(app, "release_notes");
	});
	ui.on(foot.update, EventKind::Click, |app: &mut Tern, ev| {
		ev.stop();
		if let Some(update) = Model::of(app).update {
			run(app, update.parts().0);
		}
	});
	Nodes { build: hero.build, status: (sec.root, sec.line), update: foot.update, shown: None }
}

/// Hides the card and runs command `command`, as the palette does.
fn run(app: &mut Tern, command: &str) {
	super::close(app);
	super::super::act(app, &Act::Command(command.to_owned()));
}
