//! The form's DOM: built again from the form's state whenever it changes
//! (a manifest holds tens of rows, not thousands); the selection alone only
//! moves a class.

use stencil_deps::{
	cargo, npm,
	semver::{self, Jump, Style, Version},
};
use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_ui::{EventKind, NodeId, Tag, Ui, ui};

use super::{
	Chip, Editing, FormView, Sel, Target, activate, add_dep, bump_latest, dep_menu, edit,
	editor_input, editor_key, enable_menu, install, model,
	model::{Group, Manifest, Origin, Preview, Recipe, Row},
	run_script, set_range, short, submit, version_menu, with,
};
use crate::{EditorHost, data::ScriptState};

/// An element of `tag` with `class` (space-separated) appended to `parent`.
pub(in crate::data) fn el<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	tag: Tag,
	class: &str,
) -> NodeId {
	let node = ui.create(tag);
	for c in class.split_whitespace() {
		ui.add_class(node, c);
	}
	ui.append(parent, node);
	node
}

/// A `span` of `class` reading `text`.
pub(in crate::data) fn text<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	class: &str,
	text: &str,
) -> NodeId {
	let node = el(ui, parent, Tag::Span, class);
	ui.set_text(node, text);
	node
}

/// A button of `class` reading `label` that runs `f` on a click (the click
/// goes no further).
pub(in crate::data) fn button<A: EditorHost>(
	ui: &mut Ui<A>,
	parent: NodeId,
	class: &str,
	label: &str,
	f: impl Fn(&mut A, NodeId) + 'static,
) -> NodeId {
	let node = el(ui, parent, Tag::Button, class);
	ui.add_class(node, "tp-press");
	ui.set_attr(node, "type", "button");
	if !label.is_empty() {
		ui.set_text(node, label);
	}
	ui.on(node, EventKind::Click, move |app: &mut A, ev| {
		ev.stop();
		f(app, ev.current);
	});
	node
}

/// A tab's label.
pub(super) fn group_label(group: &Group) -> String {
	match group {
		Group::Npm(npm::Group::Prod) => tr!("data_form.group_prod").into_owned(),
		Group::Npm(npm::Group::Dev) => tr!("data_form.group_dev").into_owned(),
		Group::Npm(npm::Group::Peer) => tr!("data_form.group_peer").into_owned(),
		Group::Npm(npm::Group::Optional) => tr!("data_form.group_optional").into_owned(),
		Group::Cargo(kind, None) => kind_label(*kind),
		Group::Cargo(kind, Some(target)) => {
			let target = cargo::target_label(target);
			if *kind == cargo::DepKind::Normal {
				target
			} else {
				tr!("data_form.group_target_kind", target = target, kind = kind_label(*kind))
			}
		},
	}
}

/// A Cargo table's tab label.
fn kind_label(kind: cargo::DepKind) -> String {
	match kind {
		cargo::DepKind::Normal => tr!("data_form.group_normal"),
		cargo::DepKind::Dev => tr!("data_form.group_dev"),
		cargo::DepKind::Build => tr!("data_form.group_build"),
	}
	.into_owned()
}

/// A jump's chip label.
fn jump_label(jump: Jump) -> Option<String> {
	Some(
		match jump {
			Jump::None => return None,
			Jump::Patch => tr!("data_form.jump_patch"),
			Jump::Minor => tr!("data_form.jump_minor"),
			Jump::Major => tr!("data_form.jump_major"),
		}
		.into_owned(),
	)
}

impl FormView {
	/// Builds the whole form again from its state.
	pub(super) fn render<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		// Keep what the inline editor holds across the rebuild.
		let focused = ui.focused();
		if let Some(e) = &mut self.editing
			&& !e.inputs.is_empty()
		{
			e.texts = e
				.inputs
				.iter()
				.map(|&n| ui.input_value(n).to_owned())
				.collect();
			if let Some(i) = e.inputs.iter().position(|&n| Some(n) == focused) {
				e.at = i;
			}
			e.inputs.clear();
		}
		if let Some(pop) = &mut self.pop {
			pop.el = None;
		}
		for region in [self.head, self.side, self.main] {
			ui.clear_children(region);
		}
		self.marks.clear();
		let recipe = self.recipe;
		ui.toggle_class(self.root, "npm", recipe == Some(Recipe::Npm));
		ui.toggle_class(self.root, "cargo", recipe == Some(Recipe::Cargo));
		ui.toggle_class(self.root, "broken", self.manifest.is_none());
		if self.manifest.is_none() {
			let note = el(ui, self.main, Tag::Div, "ed-df-broken");
			ui!(ui, note => <i:warn/>);
			text(ui, note, "", &tr!("data_form.broken"));
			return;
		}
		self.render_head(ui);
		match recipe {
			Some(Recipe::Npm) => self.render_scripts(ui),
			Some(Recipe::Cargo) => self.render_features(ui),
			None => {},
		}
		self.render_members(ui);
		self.render_more(ui);
		self.render_deps(ui);
		self.paint_sel(ui);
		if let Some(e) = &self.editing {
			for (i, &n) in e.inputs.iter().enumerate() {
				if let Some(t) = e.texts.get(i) {
					ui.set_input_value(n, t);
				}
			}
			if let Some(&n) = e.inputs.get(e.at).or_else(|| e.inputs.first()) {
				ui.focus(n);
			}
		}
		if self.pop.is_some() {
			self.render_pop(ui);
		}
	}

	/// Registers `node` as the row of `sel`: a click selects it, a double
	/// click (or ⌘-click) does what ⏎ does.
	fn mark<A: EditorHost>(&mut self, ui: &mut Ui<A>, node: NodeId, sel: Sel) {
		let id = self.id;
		let on = sel.clone();
		ui.on(node, EventKind::Click, move |app: &mut A, ev| {
			with(app, id, |ui, f| {
				// A click elsewhere leaves an open editor unwritten.
				if f.editing.take().is_some() {
					f.pop = None;
					f.sel = Some(on.clone());
					f.render(ui);
				} else {
					f.set_sel(ui, Some(on.clone()));
				}
				ui.focus(f.root);
			});
			if ev.mods.primary {
				activate(app, id, &on);
			}
		});
		let on = sel.clone();
		ui.on(node, EventKind::DblClick, move |app: &mut A, _| activate(app, id, &on));
		self.marks.push((sel, node));
	}

	/// An inline editor's field holding `value`.
	fn input<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		parent: NodeId,
		class: &str,
		value: &str,
		hint: &str,
	) -> NodeId {
		let id = self.id;
		let node = el(ui, parent, Tag::Input, "ed-df-in");
		for c in class.split_whitespace() {
			ui.add_class(node, c);
		}
		ui.set_attr(node, "type", "text");
		ui.set_attr(node, "spellcheck", "false");
		ui.set_attr(node, "autocomplete", "off");
		ui.set_attr(node, "placeholder", hint.to_owned());
		ui.set_attr(node, "aria-label", hint.to_owned());
		ui.set_input_value(node, value);
		let e = self.editing.get_or_insert_with(|| Editing {
			target: Target::Dep,
			inputs: Vec::new(),
			texts:  Vec::new(),
			at:     0,
		});
		let field = e.inputs.len();
		e.inputs.push(node);
		ui.on(node, EventKind::KeyDown, move |app: &mut A, ev| editor_key(app, id, field, ev));
		ui.on(node, EventKind::Input, move |app: &mut A, _| editor_input(app, id));
		ui.on(node, EventKind::Click, |_: &mut A, ev| ev.stop());
		node
	}

	/// Whether the inline editor writes `target`.
	fn editing(&self, target: &Target) -> bool {
		self.editing.as_ref().is_some_and(|e| e.target == *target)
	}

	/// The head: icon, name, version, description and chips.
	fn render_head<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let id = self.id;
		let head = self.head;
		let icon = el(ui, head, Tag::Div, "ed-df-icon");
		ui!(ui, icon => <i:cube/>);
		let ident = el(ui, head, Tag::Div, "ed-df-id");
		let line = el(ui, ident, Tag::Div, "ed-df-line");
		let (name, version, description) = match &self.manifest {
			Some(Manifest::Npm(m)) => (
				m.name.clone(),
				m.version.clone().map(|v| (v, false)),
				m.description.clone().map(|d| (d, false)),
			),
			Some(Manifest::Cargo(m)) => {
				let pkg = m.package.as_ref();
				let field = |f: Option<&cargo::Field<String>>, key: &str| match f {
					Some(cargo::Field::Set(v)) => Some((v.clone(), false)),
					Some(cargo::Field::Inherited) => {
						Some((self.inherited(key).unwrap_or_default().to_owned(), true))
					},
					_ => None,
				};
				(
					pkg.and_then(|p| p.name.clone()),
					field(pkg.map(|p| &p.version), "version"),
					field(pkg.map(|p| &p.description), "description"),
				)
			},
			None => (None, None, None),
		};
		// Name.
		if self.editing(&Target::Field(Sel::Name)) {
			let hint = tr!("data_form.name_hint");
			self.input(ui, line, "ed-df-name-in", name.as_deref().unwrap_or_default(), &hint);
		} else {
			let shown = name
				.clone()
				.unwrap_or_else(|| tr!("data_form.unnamed").into_owned());
			let n = text(ui, line, "ed-df-name", &shown);
			ui.toggle_class(n, "none", name.is_none());
			self.mark(ui, n, Sel::Name);
		}
		// Version.
		if self.editing(&Target::Field(Sel::Version)) {
			let hint = tr!("data_form.version_hint");
			let v = version.as_ref().map_or("", |(v, _)| v.as_str());
			self.input(ui, line, "ed-df-ver-in mono", v, &hint);
		} else if let Some((v, linked)) = &version {
			let pill = button(ui, line, "ed-df-ver", "", move |app: &mut A, node| {
				let inherited = with(app, id, |ui, f| {
					f.set_sel(ui, Some(Sel::Version));
					f.beside(&Sel::Version)
				})
				.flatten();
				match inherited {
					Some((path, key)) => app.open_beside(id, &path, &key),
					None => version_menu(app, id, node),
				}
			});
			text(ui, pill, "mono", v);
			if *linked {
				ui!(ui, pill => <i:link/>);
				text(ui, pill, "ed-df-ws", &tr!("data_form.workspace"));
			} else {
				ui!(ui, pill => <i:chev/>);
			}
			self.marks.push((Sel::Version, pill));
		}
		// Description.
		if self.editing(&Target::Field(Sel::Description)) {
			let hint = tr!("data_form.description_hint");
			let d = description.as_ref().map_or("", |(d, _)| d.as_str());
			self.input(ui, ident, "ed-df-desc-in", d, &hint);
		} else {
			let row = el(ui, ident, Tag::Div, "ed-df-desc");
			if let Some((d, linked)) = &description {
				text(ui, row, "", d);
				if *linked {
					ui!(ui, row => <i:link/>);
				}
			} else {
				ui.add_class(row, "none");
				text(ui, row, "", &tr!("data_form.description_hint"));
			}
			self.mark(ui, row, Sel::Description);
		}
		// Chips.
		let chips = el(ui, head, Tag::Div, "ed-df-chips");
		match self.manifest.clone() {
			Some(Manifest::Npm(m)) => {
				let private = if m.private {
					tr!("data_form.private")
				} else {
					tr!("data_form.public")
				};
				let c = self.chip(ui, chips, Chip::Private, &private, false);
				ui.toggle_class(c, "off", !m.private);
				if m.private {
					let lock = ui!(ui, c => <i:lock/>).root;
					let first = ui.children(c).first().copied();
					ui.insert_before(c, lock, first);
				}
				let module = if m.module.as_deref() == Some("module") {
					tr!("data_form.esm")
				} else {
					tr!("data_form.commonjs")
				};
				self.chip(ui, chips, Chip::Module, &module, false);
				if let Some(pm) = &m.package_manager {
					self.chip(ui, chips, Chip::Manager, &super::manager_label(pm), false);
				}
				for (name, range) in &m.engines {
					self.chip(ui, chips, Chip::Engines, &super::engine_label(name, range), false);
				}
			},
			Some(Manifest::Cargo(m)) => {
				let pkg = m.package.as_ref();
				let resolve = |f: Option<&cargo::Field<String>>, key: &str| match f {
					Some(cargo::Field::Set(v)) => Some((v.clone(), false)),
					Some(cargo::Field::Inherited) => {
						Some((self.inherited(key).unwrap_or("…").to_owned(), true))
					},
					_ => None,
				};
				let edition = resolve(pkg.map(|p| &p.edition), "edition");
				let rust = resolve(pkg.map(|p| &p.rust_version), "rust-version");
				let license = resolve(pkg.map(|p| &p.license), "license");
				if let Some((e, linked)) = edition {
					self.chip(
						ui,
						chips,
						Chip::Edition,
						&tr!("data_form.edition", edition = e.as_str()),
						linked,
					);
				}
				if self.editing(&Target::Field(Sel::Chip(Chip::Rust))) {
					let v = rust.as_ref().map_or("", |(v, _)| v.as_str());
					self.input(ui, chips, "ed-df-chip-in mono", v, &tr!("data_form.rust_hint"));
				} else if let Some((v, linked)) = rust {
					self.chip(
						ui,
						chips,
						Chip::Rust,
						&tr!("data_form.rust", version = v.as_str()),
						linked,
					);
				}
				if self.editing(&Target::Field(Sel::Chip(Chip::License))) {
					let v = license.as_ref().map_or("", |(v, _)| v.as_str());
					self.input(ui, chips, "ed-df-chip-in", v, &tr!("data_form.license_hint"));
				} else if let Some((v, linked)) = license {
					self.chip(ui, chips, Chip::License, &v, linked);
				}
			},
			None => {},
		}
		// The workspace a member belongs to, named by its root package or
		// folder.
		let root = self.ws_member().map(|ws| {
			ws.members
				.iter()
				.find(|m| m.dir.is_empty())
				.and_then(|m| m.name.clone())
				.or_else(|| {
					ws.root
						.file_name()
						.map(|n| n.to_string_lossy().into_owned())
				})
				.unwrap_or_default()
		});
		if let Some(name) = root {
			let label = tr!("data_form.member_of", name = name.as_str());
			let c = self.chip(ui, chips, Chip::Root, &label, true);
			ui.add_class(c, "root");
		}
	}

	/// A head chip; `linked`: the workspace sets it.
	fn chip<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		parent: NodeId,
		chip: Chip,
		label: &str,
		linked: bool,
	) -> NodeId {
		let id = self.id;
		let sel = Sel::Chip(chip);
		let on = sel.clone();
		let node = button(ui, parent, "ed-df-chip", "", move |app: &mut A, _| {
			with(app, id, |ui, f| f.set_sel(ui, Some(on.clone())));
			activate(app, id, &on);
		});
		text(ui, node, "", label);
		if linked {
			ui!(ui, node => <i:link/>);
			ui.add_class(node, "linked");
		}
		self.marks.push((sel, node));
		node
	}

	/// npm scripts.
	fn render_scripts<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let Some(Manifest::Npm(m)) = self.manifest.clone() else {
			return;
		};
		let id = self.id;
		let sec = self.section(ui, &tr!("data_form.scripts"), Some(Sel::AddScript));
		let now = ui.now;
		for (name, command) in &m.scripts {
			let row = el(ui, sec, Tag::Div, "ed-df-script");
			let state = self.scripts.get(name).copied().unwrap_or(ScriptState::Idle);
			let run_name = name.clone();
			let run =
				button(ui, row, "ed-df-run", "", move |app: &mut A, _| run_script(app, id, &run_name));
			ui.set_attr(run, "aria-label", tr!("data_form.run", name = name.as_str()));
			match state {
				ScriptState::Running { .. } => {
					ui.add_class(row, "running");
					ui!(ui, run => <i:stop/>);
				},
				_ => {
					ui!(ui, run => <i:play/>);
				},
			}
			text(ui, row, "ed-df-sname", name);
			let editing = self.editing(&Target::Field(Sel::Script(name.clone())));
			if editing {
				self.input(ui, row, "ed-df-cmd-in mono", command, &tr!("data_form.command_hint"));
			} else {
				let c = text(ui, row, "ed-df-cmd mono", command);
				ui.set_attr(c, "title", command.clone());
			}
			let (class, label) = match state {
				ScriptState::Idle => ("", String::new()),
				ScriptState::Running { since } => {
					("ok", tr!("data_form.running", time = short(now - since)))
				},
				ScriptState::Passed { at } => ("", tr!("data_form.passed", time = short(now - at))),
				ScriptState::Failed { at } => ("bad", tr!("data_form.failed", time = short(now - at))),
			};
			if !editing && !label.is_empty() {
				text(ui, row, &format!("ed-df-state {class}"), &label);
			}
			self.mark(ui, row, Sel::Script(name.clone()));
		}
		if self.editing(&Target::Script) {
			let row = el(ui, sec, Tag::Div, "ed-df-script new");
			el(ui, row, Tag::Span, "ed-df-run-gap");
			self.input(ui, row, "ed-df-sname-in", "", &tr!("data_form.name_hint"));
			self.input(ui, row, "ed-df-cmd-in mono", "", &tr!("data_form.command_hint"));
		}
	}

	/// A workspace root's members: name, version and folder, each opening
	/// its manifest beside.
	fn render_members<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let Some(ws) = self.ws_root() else { return };
		let members: Vec<_> = ws
			.members
			.iter()
			.filter(|m| !m.dir.is_empty())
			.cloned()
			.collect();
		let sec = self.section(ui, &tr!("data_form.members"), None);
		if let Some(&head) = ui.children(sec).first() {
			text(ui, head, "ed-df-sec-n", &members.len().to_string());
		}
		if members.is_empty() {
			text(ui, sec, "ed-df-nomember", &tr!("data_form.no_members"));
			return;
		}
		for m in members {
			let row = el(ui, sec, Tag::Div, "ed-df-member");
			ui!(ui, row => <i:cube/>);
			let shown = m
				.name
				.clone()
				.unwrap_or_else(|| tr!("data_form.unnamed").into_owned());
			let n = text(ui, row, "ed-df-mname", &shown);
			ui.toggle_class(n, "none", m.name.is_none());
			if let Some(v) = &m.version {
				text(ui, row, "ed-df-mver mono", v);
			}
			let d = text(ui, row, "ed-df-mdir mono", &m.dir);
			ui.set_attr(d, "title", m.dir.clone());
			ui!(ui, row => <i:chev-r/>);
			self.mark(ui, row, Sel::Member(m.dir));
		}
	}

	/// A left-column section headed `title`, with a `+` adding `add`.
	fn section<A: EditorHost>(&mut self, ui: &mut Ui<A>, title: &str, add: Option<Sel>) -> NodeId {
		let id = self.id;
		let sec = el(ui, self.side, Tag::Section, "ed-df-sec");
		let head = el(ui, sec, Tag::Div, "ed-df-sec-head");
		text(ui, head, "ed-df-sec-title", title);
		if let Some(add) = add {
			let on = add.clone();
			let b = button(ui, head, "ed-df-plus", "", move |app: &mut A, _| {
				with(app, id, |ui, f| f.set_sel(ui, Some(on.clone())));
				activate(app, id, &on);
			});
			ui.set_attr(b, "aria-label", title.to_owned());
			ui!(ui, b => <i:plus/>);
			self.marks.push((add, b));
		}
		sec
	}

	/// Cargo features: what each turns on, and what the selected one pulls
	/// in.
	fn render_features<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let Some(Manifest::Cargo(m)) = self.manifest.clone() else {
			return;
		};
		let id = self.id;
		let sec = self.section(ui, &tr!("data_form.features"), Some(Sel::AddFeature));
		let selected = match &self.sel {
			Some(Sel::Feature(f)) => Some(f.clone()),
			_ => None,
		};
		for feature in &m.features {
			let row = el(ui, sec, Tag::Div, "ed-df-feat");
			text(ui, row, "ed-df-fname mono", &feature.name);
			let chips = el(ui, row, Tag::Div, "ed-df-enables");
			if feature.enables.is_empty() && selected.as_ref() != Some(&feature.name) {
				text(ui, chips, "ed-df-nothing", &tr!("data_form.nothing_else"));
			}
			for (i, e) in feature.enables.iter().enumerate() {
				let class = match e {
					cargo::Enable::Feature(_) => "feature",
					cargo::Enable::Dep(_) => "dep",
					cargo::Enable::DepFeature { .. } => "depf",
				};
				let label = model::enable_text(e);
				let (name, l) = (feature.name.clone(), label.clone());
				button(
					ui,
					chips,
					&format!("ed-df-en mono {class}"),
					&label,
					move |app: &mut A, node| {
						enable_menu(app, id, name.clone(), i, l.clone(), node);
					},
				);
			}
			if self.editing(&Target::Enable(feature.name.clone())) {
				self.input(ui, chips, "ed-df-en-in mono", "", &tr!("data_form.enable_hint"));
			} else if selected.as_ref() == Some(&feature.name) {
				let name = feature.name.clone();
				let b = button(ui, chips, "ed-df-en-add", "", move |app: &mut A, _| {
					edit(app, id, Target::Enable(name.clone()));
				});
				ui.set_attr(b, "aria-label", tr!("data_form.enable_hint"));
				ui!(ui, b => <i:plus/>);
			}
			self.mark(ui, row, Sel::Feature(feature.name.clone()));
		}
		if self.editing(&Target::Feature) {
			let row = el(ui, sec, Tag::Div, "ed-df-feat new");
			self.input(ui, row, "ed-df-fname-in mono", "", &tr!("data_form.feature_hint"));
		}
		if let Some(f) = &selected {
			self.render_pulls(ui, sec, &m, f);
		}
	}

	/// "Pulls in a, b and N crates under them" for feature `name`.
	fn render_pulls<A: EditorHost>(
		&self,
		ui: &mut Ui<A>,
		parent: NodeId,
		m: &cargo::Manifest,
		name: &str,
	) {
		let deps = model::enabled_deps(&m.features, name);
		let line = el(ui, parent, Tag::P, "ed-df-pulls");
		if deps.is_empty() {
			text(ui, line, "", &tr!("data_form.pulls_nothing"));
			return;
		}
		let under = self.lock.as_ref().map_or(0, |lock| {
			let direct: Vec<usize> = deps
				.iter()
				.filter_map(|d| self.rows.iter().find(|r| &r.name == d))
				.filter_map(|r| self.locked(r))
				.filter_map(|p| lock.find(&p.name, &p.version))
				.collect();
			lock
				.closure(&direct)
				.iter()
				.filter(|i| !direct.contains(i))
				.count()
		});
		// The names stand out: split the sentence around them.
		let sentence = tr!("data_form.pulls", deps = "\u{1}", n = under);
		let mut parts = sentence.splitn(2, '\u{1}');
		text(ui, line, "", parts.next().unwrap_or_default());
		for (i, d) in deps.iter().enumerate() {
			if i > 0 {
				text(ui, line, "", ", ");
			}
			text(ui, line, "ed-df-pull", d);
		}
		text(ui, line, "", parts.next().unwrap_or_default());
	}

	/// "More fields": what the form doesn't show, opening the outline.
	fn render_more<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let npm = self.recipe == Some(Recipe::Npm);
		if self.more.is_empty() && !npm {
			return;
		}
		let title = if npm {
			tr!("data_form.more_fields")
		} else {
			tr!("data_form.more")
		};
		let sec = self.section(ui, &title, None);
		ui.add_class(sec, "ed-df-moresec");
		for (i, (_, label, preview)) in self.more.clone().iter().enumerate() {
			let row = el(ui, sec, Tag::Div, "ed-df-more");
			ui!(ui, row => <i:chev-r/>);
			text(ui, row, "ed-df-mkey", label);
			match preview {
				Preview::Text(t) => {
					text(ui, row, "ed-df-mval mono", t);
				},
				Preview::Workspace => {
					let v = el(ui, row, Tag::Span, "ed-df-mval ws");
					ui!(ui, v => <i:link/>);
					text(ui, v, "", &tr!("data_form.workspace"));
				},
			}
			self.mark(ui, row, Sel::More(i));
		}
		if npm {
			if self.editing(&Target::NewField) {
				let row = el(ui, sec, Tag::Div, "ed-df-more new");
				self.input(ui, row, "ed-df-mkey-in", "", &tr!("data_form.field_hint"));
			} else {
				let row = el(ui, sec, Tag::Div, "ed-df-addline");
				ui!(ui, row => <i:plus/>);
				text(ui, row, "", &tr!("data_form.add_field"));
				self.mark(ui, row, Sel::AddField);
			}
		}
	}

	/// The dependency tables: tabs, lock state, rows, "Add package…".
	fn render_deps<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let Some(recipe) = self.recipe else { return };
		let id = self.id;
		let bar = el(ui, self.main, Tag::Div, "ed-df-bar");
		let tabs = el(ui, bar, Tag::Div, "ed-df-tabs");
		ui.set_attr(tabs, "role", "tablist");
		for (group, n) in self.groups.clone() {
			let g = group.clone();
			let tab = button(ui, tabs, "ed-df-tab", "", move |app: &mut A, _| {
				with(app, id, |ui, f| f.show_group(ui, g.clone()));
			});
			ui.set_attr(tab, "role", "tab");
			let on = self.group.as_ref() == Some(&group);
			ui.toggle_class(tab, "on", on);
			ui.set_attr(tab, "aria-selected", on);
			text(ui, tab, "", &group_label(&group));
			text(ui, tab, "n", &n.to_string());
		}
		el(ui, bar, Tag::Span, "ed-df-gap");
		self.render_lock_state(ui, bar, recipe);
		let online = self.net.cache.is_some() && recipe == Recipe::Npm;
		let table = el(ui, self.main, Tag::Div, "ed-df-table");
		ui.toggle_class(table, "latest", online);
		ui.set_attr(table, "role", "table");
		let thead = el(ui, table, Tag::Div, "ed-df-thead");
		ui.set_attr(thead, "role", "row");
		let cols: &[&str] = match (recipe, online) {
			(Recipe::Npm, true) => &[
				"data_form.col_package",
				"data_form.col_range",
				"data_form.col_locked",
				"data_form.col_latest",
			],
			(Recipe::Npm, false) => {
				&["data_form.col_package", "data_form.col_range", "data_form.col_locked"]
			},
			(Recipe::Cargo, _) => &[
				"data_form.col_crate",
				"data_form.col_requires",
				"data_form.col_locked",
				"data_form.col_features",
			],
		};
		for &c in cols {
			let h = text(ui, thead, "ed-df-c", &tr!(c));
			ui.set_attr(h, "role", "columnheader");
		}
		el(ui, thead, Tag::Span, "ed-df-c acts");
		let Some(group) = self.group.clone() else {
			return;
		};
		let highlight = match (&self.sel, &self.manifest) {
			(Some(Sel::Feature(f)), Some(Manifest::Cargo(m))) => {
				Some((f.clone(), model::enabled_deps(&m.features, f)))
			},
			_ => None,
		};
		for row in self.rows.clone().iter().filter(|r| r.group == group) {
			let lit = highlight
				.as_ref()
				.filter(|(_, deps)| deps.contains(&row.name))
				.map(|(f, _)| f.as_str());
			self.render_row(ui, table, recipe, row, online, lit);
		}
		// Add package….
		if self.editing(&Target::Dep) {
			let add = el(ui, table, Tag::Div, "ed-df-addrow open");
			let hint = match recipe {
				Recipe::Npm => tr!("data_form.package_hint"),
				Recipe::Cargo => tr!("data_form.crate_hint"),
			};
			ui!(ui, add => <i:search/>);
			self.input(ui, add, "ed-df-add-in", "", &hint);
			if !self.hits.is_empty() {
				let list = el(ui, add, Tag::Div, "ed-df-hits");
				for (i, hit) in self.hits.clone().iter().enumerate() {
					let h = el(ui, list, Tag::Div, "ed-df-hit tp-press");
					ui.toggle_class(h, "on", self.hit == Some(i));
					text(ui, h, "ed-df-hname", &hit.name);
					text(ui, h, "ed-df-hver mono", &hit.version);
					if let Some(d) = &hit.description {
						text(ui, h, "ed-df-hdesc", d);
					}
					ui.on(h, EventKind::Click, move |app: &mut A, ev| {
						ev.stop();
						with(app, id, |_, f| f.hit = Some(i));
						submit(app, id);
					});
				}
			}
		} else {
			let add = el(ui, table, Tag::Div, "ed-df-addrow");
			ui!(ui, add => <i:plus/>);
			let label = match recipe {
				Recipe::Npm => tr!("data_form.add_package"),
				Recipe::Cargo => tr!("data_form.add_crate"),
			};
			text(ui, add, "ed-df-add-label", &label);
			text(ui, add, "ed-df-kbd", "⌘N");
			ui.on(add, EventKind::Click, move |app: &mut A, _| add_dep(app, id));
			self.marks.push((Sel::AddDep, add));
		}
	}

	/// The lockfile's state beside the tabs, with Install when npm's is
	/// behind.
	fn render_lock_state<A: EditorHost>(&self, ui: &mut Ui<A>, bar: NodeId, recipe: Recipe) {
		if self.lock_job.is_some() && self.lock.is_none() {
			return;
		}
		let id = self.id;
		let name = self
			.lock_path
			.as_deref()
			.and_then(|p| p.file_name())
			.and_then(|n| n.to_str())
			.map(str::to_owned)
			.or_else(|| match &self.manifest {
				Some(Manifest::Npm(m)) => {
					Some(npm::Manager::detect(m, &self.dir).lockfile().to_owned())
				},
				Some(Manifest::Cargo(_)) => Some(String::from("Cargo.lock")),
				None => None,
			})
			.unwrap_or_default();
		let (state, label) = match &self.lock {
			None if self.rows.is_empty() => return,
			None => ("warn", tr!("data_form.lock_missing", lock = name.as_str())),
			Some(lock) if !model::stale(recipe, &self.rows, lock, self.owner).is_empty() => {
				("warn", tr!("data_form.lock_stale", lock = name.as_str()))
			},
			Some(_) => ("ok", tr!("data_form.lock_sync", lock = name.as_str())),
		};
		let s = el(ui, bar, Tag::Span, &format!("ed-df-lock {state}"));
		if state == "ok" {
			ui!(ui, s => <i:check/>);
		} else {
			el(ui, s, Tag::Span, "dot");
		}
		text(ui, s, "", &label);
		if state == "warn" && recipe == Recipe::Npm {
			button(ui, bar, "ed-df-install", &tr!("data_form.install"), move |app: &mut A, _| {
				install(app, id);
			});
		}
	}

	/// A dependency row; `lit`: the selected feature turns it on.
	fn render_row<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		table: NodeId,
		recipe: Recipe,
		row: &Row,
		online: bool,
		lit: Option<&str>,
	) {
		let id = self.id;
		let flavor = recipe.flavor();
		let sel = Sel::Dep(row.group.clone(), row.name.clone());
		let tr_ = el(ui, table, Tag::Div, "ed-df-row");
		ui.set_attr(tr_, "role", "row");
		let edited = self.edited.contains(&(row.group.clone(), row.name.clone()));
		ui.toggle_class(tr_, "edited", edited);
		ui.toggle_class(tr_, "hl", lit.is_some());
		let name = text(ui, tr_, "ed-df-c ed-df-pkg", &row.name);
		if row.package != row.name {
			ui.set_attr(name, "title", row.package.clone());
		}
		let locked = self.locked(row).map(|p| p.version.clone());
		let locked_v = locked.as_deref().and_then(Version::parse);
		let info = self.info(&row.package).cloned();
		let latest = info
			.as_ref()
			.and_then(|i| i.latest())
			.map(|r| r.version.clone());
		// Range or requirement.
		let editing = self.editing(&Target::Field(sel.clone()));
		match &row.origin {
			origin if !origin.registry() => self.render_origin(ui, tr_, row, origin, &sel),
			_ if editing => {
				let c = el(ui, tr_, Tag::Span, "ed-df-c ed-df-req open");
				let value = row.req.clone().unwrap_or_default();
				self.input(ui, c, "ed-df-range-in mono", &value, &tr!("data_form.range_hint"));
				if let Some(pop) = &mut self.pop {
					let p = el(ui, c, Tag::Div, "ed-df-pop");
					ui.on(p, EventKind::Click, |_: &mut A, ev| ev.stop());
					pop.el = Some(p);
				}
			},
			_ => {
				let req = row.req.clone().unwrap_or_else(|| String::from("*"));
				let c = text(ui, tr_, "ed-df-c ed-df-req mono", &req);
				ui.toggle_class(c, "edited", edited);
				let on = sel.clone();
				ui.on(c, EventKind::Click, move |app: &mut A, ev| {
					ev.stop();
					with(app, id, |ui, f| f.set_sel(ui, Some(on.clone())));
					edit(app, id, Target::Field(on.clone()));
				});
			},
		}
		// Locked.
		let lc = text(ui, tr_, "ed-df-c ed-df-locked mono", locked.as_deref().unwrap_or("—"));
		let behind = locked
			.as_deref()
			.is_some_and(|v| model::outside(row, flavor, v));
		ui.toggle_class(lc, "warn", behind);
		ui.toggle_class(lc, "none", locked.is_none());
		// Latest (npm) or features (Cargo).
		let mut update = false;
		match recipe {
			Recipe::Npm if online => {
				let c = el(ui, tr_, Tag::Span, "ed-df-c ed-df-latest mono");
				if let Some(l) = latest.as_ref().filter(|_| row.origin.registry()) {
					// A dist-tag follows its tag: nothing to bump.
					let allowed = model::tag(row.req.as_deref().unwrap_or_default()).is_some()
						|| row
							.range
							.as_deref()
							.and_then(|r| semver::Range::parse(r, flavor))
							.is_some_and(|r| r.matches(l));
					if locked_v.as_ref() == Some(l) {
						ui!(ui, c => <i:check/>);
					} else if allowed {
						ui.add_class(c, "newer");
						text(ui, c, "", &l.to_string());
						ui!(ui, c => <i:arrow-up/>);
					} else {
						text(ui, c, "", &l.to_string());
						let from = locked_v.or_else(|| row.range.as_deref().and_then(model::floor));
						if let Some(j) = from.and_then(|f| jump_label(semver::jump(&f, l))) {
							text(ui, c, "ed-df-jump", &j);
						}
					}
					update = !allowed;
				}
			},
			Recipe::Npm => {},
			Recipe::Cargo => {
				let c = el(ui, tr_, Tag::Span, "ed-df-c ed-df-feats");
				for f in &row.features {
					text(ui, c, "ed-df-fchip mono", f);
				}
				el(ui, c, Tag::Span, "ed-df-gap");
				let also = self
					.lock
					.as_ref()
					.zip(locked.as_deref())
					.map_or_else(Vec::new, |(lock, v)| model::also(lock, &row.package, v));
				let unify = also
					.first()
					.and_then(|other| model::unify(row.range.as_deref()?, flavor, other));
				if let Some(feature) = lit {
					text(ui, c, "ed-df-lit", feature);
				} else if let (Some(other), Some(req)) = (also.first(), unify) {
					let label = tr!("data_form.also", versions = *other, req = req.as_str());
					let (g, n) = (row.group.clone(), row.name.clone());
					button(ui, c, "ed-df-also", &label, move |app: &mut A, _| {
						set_range(app, id, &g, &n, &req);
					});
				} else if row.optional {
					text(ui, c, "ed-df-note", &tr!("data_form.optional"));
				} else if !row.defaults {
					text(ui, c, "ed-df-note", &tr!("data_form.no_defaults"));
				}
				update = latest.as_ref().is_some_and(|l| {
					row.range
						.as_deref()
						.and_then(|r| semver::Range::parse(r, flavor))
						.is_some_and(|r| !r.matches(l))
				});
			},
		}
		// Actions.
		let acts = el(ui, tr_, Tag::Span, "ed-df-c acts");
		if update && row.origin.registry() && row.range.is_some() {
			let (g, n) = (row.group.clone(), row.name.clone());
			let b = button(ui, acts, "ed-df-act up", "", move |app: &mut A, _| {
				bump_latest(app, id, &g, &n);
			});
			let label = tr!(
				"data_form.bump_latest",
				version = latest
					.as_ref()
					.map_or_else(String::new, ToString::to_string)
			);
			ui.set_attr(b, "aria-label", label.clone());
			ui.set_attr(b, "title", label);
			ui!(ui, b => <i:arrow-up/>);
		}
		let (g, n) = (row.group.clone(), row.name.clone());
		let b = button(ui, acts, "ed-df-act", "", move |app: &mut A, node| {
			dep_menu(app, id, g.clone(), n.clone(), node);
		});
		ui.set_attr(b, "aria-label", tr!("data_form.actions"));
		ui!(ui, b => <i:more/>);
		self.mark(ui, tr_, sel);
	}

	/// The read-only cell of a dependency no registry range governs: where
	/// it comes from. Workspace and catalog cells open the manifest setting
	/// them beside; the rest are edited in the outline.
	fn render_origin<A: EditorHost>(
		&self,
		ui: &mut Ui<A>,
		tr_: NodeId,
		row: &Row,
		origin: &Origin,
		sel: &Sel,
	) {
		let id = self.id;
		let written = row.req.as_deref().unwrap_or_default();
		let (class, label, detail) = match origin {
			Origin::Workspace => {
				// What a `workspace:` value or a linked range asks of the
				// member, unless it takes any version.
				let asks = match npm::Spec::parse(written) {
					npm::Spec::Workspace { range, .. } => range,
					npm::Spec::Range(range) => range,
					_ => String::new(),
				};
				let asks = (self.recipe == Some(Recipe::Npm) && !matches!(asks.as_str(), "" | "*"))
					.then_some(asks);
				("ws link", Some(tr!("data_form.workspace").into_owned()), asks)
			},
			Origin::Catalog(name) => {
				let label = if name == "default" {
					tr!("data_form.catalog").into_owned()
				} else {
					tr!("data_form.catalog_named", name = name.as_str())
				};
				let range = row.range.clone().unwrap_or_else(|| String::from("?"));
				("catalog link", Some(label), Some(range))
			},
			Origin::Path(path) => ("path", None, Some(path.clone())),
			Origin::Git { repo, at } => ("git", None, Some(model::git_label(repo, at.as_deref()))),
			Origin::Url(url) => {
				let file = url.trim_end_matches('/').rsplit('/').next().unwrap_or(url);
				("url", None, Some(file.to_owned()))
			},
			Origin::Jsr => ("jsr", Some(String::from("jsr")), row.range.clone()),
			Origin::Registry | Origin::Other => ("other", None, Some(written.to_owned())),
		};
		let c = el(ui, tr_, Tag::Span, &format!("ed-df-c ed-df-req chip {class}"));
		match origin {
			Origin::Workspace => {
				ui!(ui, c => <i:link/>);
			},
			Origin::Catalog(_) => {
				ui!(ui, c => <i:layers/>);
			},
			Origin::Path(_) => {
				ui!(ui, c => <i:folder/>);
			},
			Origin::Git { .. } => {
				ui!(ui, c => <i:branch/>);
			},
			Origin::Url(_) => {
				ui!(ui, c => <i:download/>);
			},
			Origin::Jsr => {
				ui!(ui, c => <i:package/>);
			},
			Origin::Registry | Origin::Other => {
				ui!(ui, c => <i:help/>);
			},
		}
		if let Some(label) = &label {
			text(ui, c, "lbl", label);
		}
		if let Some(detail) = &detail {
			text(ui, c, if label.is_some() { "mono dim" } else { "mono" }, detail);
		}
		let title = match origin {
			Origin::Git { repo, at: Some(at) } => format!("{repo}#{at}"),
			Origin::Git { repo, at: None } => repo.clone(),
			_ if !written.is_empty() => written.to_owned(),
			_ => label.or(detail).unwrap_or_default(),
		};
		ui.set_attr(c, "title", title);
		if class.ends_with("link") {
			let on = sel.clone();
			ui.on(c, EventKind::Click, move |app: &mut A, ev| {
				ev.stop();
				with(app, id, |ui, f| f.set_sel(ui, Some(on.clone())));
				activate(app, id, &on);
			});
		}
	}

	/// Fills the version popover: style segments, releases, the line ⏎
	/// writes.
	pub(super) fn render_pop<A: EditorHost>(&self, ui: &mut Ui<A>) {
		let id = self.id;
		let Some(recipe) = self.recipe else { return };
		let Some(name) = self.editing.as_ref().and_then(|e| match &e.target {
			Target::Field(Sel::Dep(_, n)) => Some(n.clone()),
			_ => None,
		}) else {
			return;
		};
		let typed = self.editing_text(ui, 0).unwrap_or_default();
		let writes = self.pop_writes(&typed).unwrap_or_default();
		let Some(pop) = &self.pop else { return };
		let Some(root) = pop.el else { return };
		ui.clear_children(root);
		let top = el(ui, root, Tag::Div, "ed-df-pop-top");
		let seg = el(ui, top, Tag::Div, "ed-df-seg");
		for (style, mark) in [(Style::Caret, "^"), (Style::Tilde, "~"), (Style::Exact, "=")] {
			let b = button(ui, seg, "ed-df-segb mono", mark, move |app: &mut A, _| {
				with(app, id, |ui, f| {
					if let Some(pop) = &mut f.pop {
						pop.style = style;
						pop.typed = false;
					}
					f.render_pop(ui);
					if let Some(&n) = f.editing.as_ref().and_then(|e| e.inputs.first()) {
						ui.focus(n);
					}
				});
			});
			ui.toggle_class(b, "on", pop.style == style && !pop.typed);
		}
		text(ui, top, "ed-df-pop-hint", &tr!("data_form.cycles"));
		let locked = pop
			.choices
			.iter()
			.find(|c| c.locked)
			.map(|c| c.version.clone());
		for (i, c) in pop.choices.iter().enumerate() {
			let row = el(ui, root, Tag::Div, "ed-df-choice tp-press");
			ui.toggle_class(row, "on", pop.pick == Some(i));
			text(ui, row, "mono", &c.version.to_string());
			let tags = el(ui, row, Tag::Span, "ed-df-ctags");
			if let Some(tag) = &c.tag {
				text(ui, tags, "ed-df-tag", tag);
			}
			if c.latest {
				text(ui, tags, "ed-df-tag latest", &tr!("data_form.latest"));
			}
			if c.locked {
				let l = el(ui, tags, Tag::Span, "ed-df-lockd");
				ui!(ui, l => <i:check/>);
				text(ui, l, "", &tr!("data_form.locked"));
			}
			let right = el(ui, row, Tag::Span, "ed-df-cright");
			let base = locked
				.as_ref()
				.or_else(|| pop.choices.iter().find(|x| x.latest).map(|x| &x.version));
			match (c.tag.is_some(), base) {
				(true, Some(b)) => {
					if let Some(j) = jump_label(semver::jump(b, &c.version)) {
						text(ui, right, "ed-df-jumpt", &j);
					}
				},
				_ => {
					if let Some(w) = c.when {
						text(ui, right, "", &super::age(w));
					}
				},
			}
			ui.on(row, EventKind::Click, move |app: &mut A, ev| {
				ev.stop();
				with(app, id, |_, f| {
					if let Some(pop) = &mut f.pop {
						pop.pick = Some(i);
						pop.typed = false;
					}
				});
				submit(app, id);
			});
		}
		if !pop.older.is_empty() {
			let line = el(ui, root, Tag::Div, "ed-df-older mono");
			for (i, v) in pop.older.iter().enumerate() {
				if i > 0 {
					text(ui, line, "sep", " · ");
				}
				let version = v.clone();
				button(ui, line, "ed-df-oldv", &v.to_string(), move |app: &mut A, _| {
					let version = version.clone();
					with(app, id, |_, f| {
						if let Some(pop) = &mut f.pop {
							pop.choices.push(super::Choice {
								version,
								tag: None,
								latest: false,
								locked: false,
								when: None,
							});
							pop.pick = Some(pop.choices.len() - 1);
							pop.typed = false;
						}
					});
					submit(app, id);
				});
			}
			text(ui, line, "sep", " …");
		}
		let foot = el(ui, root, Tag::Div, "ed-df-pop-foot");
		text(ui, foot, "", &tr!("data_form.writes"));
		text(ui, foot, "mono", &model::writes(recipe, &name, &writes));
	}
}
