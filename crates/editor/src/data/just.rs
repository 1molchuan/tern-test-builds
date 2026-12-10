//! A justfile as a list of runnable recipes.
//!
//! The head names the file, counts its recipes and shows the settings
//! people check (`shell`, `dotenv-load`, `positional-arguments`), with a
//! filter (⌘F) by name, alias or doc. Recipes list by `[group]`, ungrouped
//! first, private ones folded under one row: each with its run button,
//! parameters, dependencies (chips that select them), attributes, aliases,
//! a quiet one-line body preview, its doc and its last run's state; ⏎ or a
//! click shows the whole body. ▶ or ⌘⏎ runs a recipe in a pane beside;
//! one with required parameters asks for them in a popover (prefilled with
//! literal defaults), a `[confirm]` one asks first. Variables (folded) and
//! imports and modules (opened beside) follow; lines the parser could not
//! read show as quiet error lines while the rest still lists.
//!
//! The text parses on the UI thread once per document version
//! ([`stencil_deps::just`] is cheap): nothing runs in the background.

mod model;

use std::path::{Path, PathBuf};

use stencil_code::Feel;
use stencil_deps::just::{self, Justfile, Recipe};
use stencil_hash::{HashMap, HashSet};
use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_thread::Wake;
use stencil_ui::{Event, Key, NodeId, ScrollBlock, Ui, ui};

use self::model::{Asks, Layout};
use super::{ScriptState, Show};
use crate::{EditorHost, EditorMut};

/// How often a running recipe's elapsed time ticks once past a minute
/// (ms); every second before.
const TICK: f64 = 15_000.0;

/// A row ↑↓ visit.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Sel {
	/// A recipe, by name.
	Recipe(String),
	/// The "N private" row.
	Fold,
	/// The variables' head.
	Vars,
	/// An import or module, by index.
	Import(usize),
}

/// The popover asking before a run.
struct Ask {
	/// The popover.
	el:      NodeId,
	/// One field per parameter (none when it only confirms).
	inputs:  Vec<NodeId>,
	/// The command line it runs.
	preview: NodeId,
}

/// A recipe row's run state element.
struct StateEl {
	name:  String,
	item:  NodeId,
	state: NodeId,
}

/// A justfile's recipe list (see the module docs).
pub struct JustView {
	id:           u64,
	root:         NodeId,
	/// The head's file name, count and setting chips.
	info:         NodeId,
	/// The filter field.
	filter:       NodeId,
	/// The scrolling list.
	list:         NodeId,
	/// The document version shown, and the path it was shown for.
	version:      Option<u64>,
	path:         String,
	/// The folder recipes run in.
	dir:          PathBuf,
	/// The file's name (`justfile`, `tasks.just`).
	name:         String,
	/// The justfile as read.
	file:         Justfile,
	/// Where each line of its text starts.
	lines:        Vec<usize>,
	/// The filter's text.
	query:        String,
	/// What the filter lets through.
	layout:       Layout,
	sel:          Option<Sel>,
	/// Recipes whose whole body shows.
	open:         HashSet<String>,
	/// Private recipes unfolded.
	private_open: bool,
	/// Variables unfolded.
	vars_open:    bool,
	/// Every selectable row in order (a recipe in several groups more
	/// than once).
	marks:        Vec<(Sel, NodeId)>,
	/// Recipe rows' state elements.
	states:       Vec<StateEl>,
	/// Recipe runs by name.
	scripts:      HashMap<String, ScriptState>,
	/// A tick timer is set.
	ticking:      bool,
	/// The recipe whose run asks first, and its popover once shown.
	asking:       Option<String>,
	ask:          Option<Ask>,
}

impl JustView {
	/// Mounts block `id`'s recipe list under `parent`.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, waker: &Wake) -> Self {
		let _ = waker;
		let r = ui!(ui, parent =>
			<div class="ed-dj" tabindex="0" role="region" aria-label={tr!("data_just.region")}
				on:keydown={move |app: &mut A, ev| key(app, id, ev)}>
				<div class="ed-dj-head">
					<div ref=info class="ed-dj-info"/>
					<div class="ed-dj-find">
						<i:search/>
						<input ref=filter class="ed-dj-filter" type="search" autocomplete="off" spellcheck="false"
							placeholder={tr!("data_just.filter")} aria-label={tr!("data_just.filter")}
							on:input={move |app: &mut A, _| filtered(app, id)}
							on:keydown={move |app: &mut A, ev| filter_key(app, id, ev)}/>
					</div>
				</div>
				<div ref=list class="ed-dj-list" role="list"/>
			</div>
		);
		Self {
			id,
			root: r.root,
			info: r.info,
			filter: r.filter,
			list: r.list,
			version: None,
			path: String::new(),
			dir: PathBuf::new(),
			name: String::new(),
			file: Justfile::default(),
			lines: Vec::new(),
			query: String::new(),
			layout: Layout::default(),
			sel: None,
			open: HashSet::default(),
			private_open: false,
			vars_open: false,
			marks: Vec::new(),
			states: Vec::new(),
			scripts: HashMap::default(),
			ticking: false,
			asking: None,
			ask: None,
		}
	}

	/// The root element.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Shows the justfile `text` at document `version`; cheap when `version`
	/// is the one shown.
	pub fn show<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		text: &str,
		version: u64,
		show: &Show<'_>,
	) {
		if self.version == Some(version) && self.path == show.path {
			return;
		}
		let _span = tracing::debug_span!("just_parse", bytes = text.len()).entered();
		self.version = Some(version);
		if self.path != show.path {
			show.path.clone_into(&mut self.path);
			let path = Path::new(show.path);
			self.dir = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
			self.name = path
				.file_name()
				.map_or_else(String::new, |n| n.to_string_lossy().into_owned());
			self.open.clear();
			self.sel = None;
		}
		self.file = Justfile::parse(text);
		self.lines.clear();
		self.lines.push(0);
		self
			.lines
			.extend(text.match_indices('\n').map(|(i, _)| i + 1));
		self.layout = Layout::of(&self.file, &self.query);
		let gone = match &self.sel {
			Some(Sel::Recipe(name)) => self.recipe(name).is_none(),
			Some(Sel::Import(i)) => *i >= self.file.imports.len(),
			Some(Sel::Vars) => self.file.variables.is_empty(),
			Some(Sel::Fold) => self.layout.private.is_empty(),
			None => false,
		};
		if gone {
			self.sel = None;
		}
		if self
			.asking
			.as_ref()
			.is_some_and(|name| self.recipe(name).is_none())
		{
			self.asking = None;
		}
		self.render(ui);
	}

	/// Applies finished background work; true when anything changed.
	pub const fn refresh<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> bool {
		let _ = ui;
		false
	}

	/// Whether no background work is out.
	pub const fn settled(&self) -> bool {
		true
	}

	/// Gives the list the keyboard.
	pub fn focus<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.focus(self.root);
	}

	/// The selected recipe's name: the toolbar's crumb.
	pub fn crumbs(&self) -> Vec<String> {
		match &self.sel {
			Some(Sel::Recipe(name)) => vec![name.clone()],
			_ => Vec::new(),
		}
	}

	/// The selected recipe's byte offset in the text (⌘E to Source).
	pub fn offset(&self) -> Option<usize> {
		match self.sel.as_ref()? {
			Sel::Recipe(name) => self.recipe(name).map(|r| r.span.start),
			Sel::Import(i) => self.file.imports.get(*i).map(|i| i.span.start),
			Sel::Vars => self.file.variables.first().map(|v| v.span.start),
			Sel::Fold => None,
		}
	}

	/// Selects the recipe holding byte `offset` (⌘E from Source).
	pub fn reveal<A: EditorHost>(&mut self, ui: &mut Ui<A>, offset: usize) {
		let Some(r) = self
			.file
			.recipes
			.iter()
			.find(|r| r.span.start <= offset && offset <= r.span.end)
		else {
			return;
		};
		let name = r.name.clone();
		let private = r.private();
		let listed = self
			.layout
			.order(true)
			.iter()
			.any(|&i| self.file.recipes[i].name == name);
		if !listed {
			self.query.clear();
			ui.set_input_value(self.filter, "");
			self.layout = Layout::of(&self.file, "");
		}
		self.private_open |= private;
		self.sel = Some(Sel::Recipe(name));
		self.render(ui);
		self.reveal_sel(ui);
	}

	/// Opens the recipe filter (⌘F).
	pub fn open_find<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		ui.focus(self.filter);
		ui.select_input(self.filter);
	}

	/// Shows recipe `name`'s run state.
	pub fn set_script<A: EditorHost>(&mut self, ui: &mut Ui<A>, name: &str, state: ScriptState) {
		if self.scripts.get(name) == Some(&state) {
			return;
		}
		self.scripts.insert(name.to_owned(), state);
		self.paint_states(ui);
		self.tick(ui);
	}

	/// Recipe `name`.
	fn recipe(&self, name: &str) -> Option<&Recipe> {
		self.file.recipes.iter().find(|r| r.name == name)
	}

	/// Keeps running recipes' elapsed time ticking while the list shows.
	fn tick<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let since = self
			.scripts
			.values()
			.filter_map(|s| match s {
				ScriptState::Running { since } => Some(*since),
				_ => None,
			})
			.reduce(f64::max);
		let Some(since) = since else { return };
		if self.ticking {
			return;
		}
		self.ticking = true;
		let every = if ui.now - since < 60_000.0 {
			1000.0
		} else {
			TICK
		};
		let id = self.id;
		ui.after(every, move |app: &mut A| {
			with(app, id, |ui, j| {
				j.ticking = false;
				if ui.rect(j.root).w > 0.0 {
					j.paint_states(ui);
					j.tick(ui);
				}
			});
		});
	}

	/// Rebuilds the head and the list (an open popover keeps what was
	/// typed).
	fn render<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let typed = self.ask.take().map(|a| {
			a.inputs
				.iter()
				.map(|&n| ui.input_value(n).to_owned())
				.collect()
		});
		self.render_head(ui);
		ui.clear_children(self.list);
		self.marks.clear();
		self.states.clear();
		let list = self.list;
		self.render_errors(ui);
		if self.file.recipes.is_empty() {
			ui!(ui, list => <div class="ed-dj-empty">{tr!("data_just.empty")}</div>);
		} else if self.layout.is_empty() {
			ui!(ui, list => <div class="ed-dj-empty">{tr!("data_just.no_match")}</div>);
		}
		let groups = self.layout.groups.clone();
		for (group, recipes) in &groups {
			let sec = ui!(ui, list => <div class="ed-dj-group" role="group"/>).root;
			if let Some(g) = group {
				let count = recipes.len().to_string();
				ui!(ui, sec =>
					<div class="ed-dj-gh"><span class="ed-dj-gt">{g.clone()}</span><span class="ed-dj-gn">{count}</span></div>
				);
				ui.set_attr(sec, "aria-label", g.clone());
			}
			for &i in recipes {
				self.render_recipe(ui, sec, i);
			}
		}
		if !self.layout.private.is_empty() {
			self.render_private(ui);
		}
		if !self.file.variables.is_empty() {
			self.render_vars(ui);
		}
		if !self.file.imports.is_empty() {
			self.render_imports(ui);
		}
		self.paint_sel(ui);
		self.paint_states(ui);
		self.render_ask(ui, typed);
	}

	/// The head: file name, recipe count, setting chips.
	fn render_head<A: EditorHost>(&self, ui: &mut Ui<A>) {
		let info = self.info;
		ui.clear_children(info);
		let count = tr!("data_just.count", count = self.file.recipes.len());
		ui!(ui, info =>
			<span class="ed-dj-file"><i:terminal/><span class="ed-dj-fname">{self.name.clone()}</span></span>
		);
		ui!(ui, info => <span class="ed-dj-count">{count}</span>);
		let settings = &self.file.settings;
		for (i, s) in settings.iter().enumerate() {
			// The last `set` of a name wins.
			if settings[i + 1..].iter().any(|t| t.name == s.name) {
				continue;
			}
			if let Some(label) = s.label() {
				let full = Self::text_of_setting(s);
				ui!(ui, info => <span class="ed-dj-chip mono" title={full}>{label}</span>);
			}
		}
	}

	/// A setting as written, for its chip's tooltip.
	fn text_of_setting(s: &just::Setting) -> String {
		match &s.value {
			Some(v) => format!("set {} := {v}", s.name),
			None => format!("set {}", s.name),
		}
	}

	/// The lines the parser could not read.
	fn render_errors<A: EditorHost>(&self, ui: &mut Ui<A>) {
		if self.file.errors.is_empty() {
			return;
		}
		let list = self.list;
		let box_ = ui!(ui, list => <div class="ed-dj-errs" role="note"/>).root;
		for (range, why) in &self.file.errors {
			let line = self.line_of(range.start);
			let text = tr!("data_just.error_line", line = line, why = why.as_str());
			ui!(ui, box_ => <div class="ed-dj-err"><i:warn-x/><span>{text}</span></div>);
		}
	}

	/// The 1-based line number of byte `offset`.
	fn line_of(&self, offset: usize) -> usize {
		self.lines.partition_point(|&start| start <= offset)
	}

	/// One recipe's row under `parent`.
	fn render_recipe<A: EditorHost>(&mut self, ui: &mut Ui<A>, parent: NodeId, i: usize) {
		let id = self.id;
		let r = &self.file.recipes[i];
		let name = r.name.clone();
		let open = self.open.contains(&name);
		let has_body = !r.body.is_empty();
		let preview = r.preview().unwrap_or_default();
		let run_label = tr!("data_just.run", name = name.as_str());
		let (n1, n2) = (name.clone(), name.clone());
		let row = ui!(ui, parent =>
			<div class="ed-dj-item" class:open={open} class:priv={r.private()} class:documented={r.doc.is_some()} role="listitem">
				<div ref=line class="ed-dj-row" on:click={move |app: &mut A, _| clicked(app, id, &n1)}>
					<button class="ed-dj-run" type="button" aria-label={run_label.clone()} title={run_label}
						on:click={move |app: &mut A, ev| {
							ev.stop();
							run(app, id, &n2);
						}}>
						<i:play/>
					</button>
					<span class="ed-dj-name mono">{name.clone()}</span>
					<span ref=params class="ed-dj-params"/>
					<span class="ed-dj-prev mono">{preview}</span>
					<span ref=tags class="ed-dj-tags"/>
					<span ref=state class="ed-dj-state"/>
				</div>
			</div>
		);
		for p in &r.params {
			let label = p.label();
			ui!(ui, row.params => <span class="ed-dj-param mono" class:req={p.required()}>{label}</span>);
		}
		for (deps, label) in [(&r.deps, tr!("data_just.needs")), (&r.after, tr!("data_just.then"))] {
			if deps.is_empty() {
				continue;
			}
			let group = ui!(ui, row.tags => <span class="ed-dj-deps"><span class="ed-dj-lbl">{label}</span></span>).root;
			for d in deps {
				let target = d.name.clone();
				let text = if d.args.is_empty() {
					d.name.clone()
				} else {
					format!("{} {}", d.name, d.args.join(" "))
				};
				let title = tr!("data_just.go", name = d.name.as_str());
				ui!(ui, group =>
					<button class="ed-dj-dep mono" type="button" title={title}
						on:click={move |app: &mut A, ev| {
							ev.stop();
							go_to(app, id, &target);
						}}>{text}</button>
				);
			}
		}
		if let Some(q) = r.confirm() {
			let title =
				q.map_or_else(|| tr!("data_just.confirm_default", name = name.as_str()), str::to_owned);
			ui!(ui, row.tags => <span class="ed-dj-attr warn" title={title}>{tr!("data_just.confirm")}</span>);
		}
		for os in r.os() {
			ui!(ui, row.tags => <span class="ed-dj-attr">{os_label(os)}</span>);
		}
		for a in &r.attributes {
			if matches!(a.name.as_str(), "group" | "private" | "doc" | "confirm")
				|| r.os().contains(&a.name.as_str())
			{
				continue;
			}
			let text = if a.args.is_empty() {
				a.name.clone()
			} else {
				format!("{}({})", a.name, a.args.join(", "))
			};
			ui!(ui, row.tags => <span class="ed-dj-attr">{text}</span>);
		}
		for alias in &r.aliases {
			let text = tr!("data_just.alias", name = alias.as_str());
			ui!(ui, row.tags => <span class="ed-dj-alias mono">{text}</span>);
		}
		if let Some(doc) = &r.doc {
			ui!(ui, row.root => <div class="ed-dj-doc">{doc.clone()}</div>);
		}
		if open && has_body {
			let body = ui!(ui, row.root => <div class="ed-dj-body mono"/>).root;
			for l in &r.body {
				let l = if l.is_empty() {
					" ".to_owned()
				} else {
					l.clone()
				};
				ui!(ui, body => <div class="ed-dj-bl">{l}</div>);
			}
		}
		if has_body {
			ui.set_attr(row.line, "aria-expanded", if open { "true" } else { "false" });
		}
		self.marks.push((Sel::Recipe(name.clone()), row.root));
		self
			.states
			.push(StateEl { name, item: row.root, state: row.state });
	}

	/// The "N private" row and, unfolded, the private recipes.
	fn render_private<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let id = self.id;
		let list = self.list;
		let open = self.private_open || !self.query.is_empty();
		let label = tr!("data_just.private", count = self.layout.private.len());
		let sec = ui!(ui, list => <div class="ed-dj-group ed-dj-privs" role="group"/>).root;
		let head = ui!(ui, sec =>
			<div class="ed-dj-fold" class:open={open} role="button"
				on:click={move |app: &mut A, _| {
					fold(app, id, Sel::Fold, None);
				}}>
				<span class="ed-dj-chev"><i:chev-r/></span>
				<span>{label}</span>
			</div>
		)
		.root;
		ui.set_attr(head, "aria-expanded", if open { "true" } else { "false" });
		self.marks.push((Sel::Fold, head));
		if open {
			for i in self.layout.private.clone() {
				self.render_recipe(ui, sec, i);
			}
		}
	}

	/// The variables: a head, unfolded `name := value` rows.
	fn render_vars<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let id = self.id;
		let list = self.list;
		let open = self.vars_open;
		let count = self.file.variables.len().to_string();
		let sec = ui!(ui, list => <div class="ed-dj-sec"/>).root;
		let head = ui!(ui, sec =>
			<div class="ed-dj-sh ed-dj-fold" class:open={open} role="button"
				on:click={move |app: &mut A, _| {
					fold(app, id, Sel::Vars, None);
				}}>
				<span class="ed-dj-chev"><i:chev-r/></span>
				<span class="ed-dj-st">{tr!("data_just.variables")}</span>
				<span class="ed-dj-gn">{count}</span>
			</div>
		)
		.root;
		ui.set_attr(head, "aria-expanded", if open { "true" } else { "false" });
		self.marks.push((Sel::Vars, head));
		if !open {
			return;
		}
		for v in &self.file.variables {
			let row = ui!(ui, sec =>
				<div class="ed-dj-var mono">
					<span class="ed-dj-vn">{v.name.clone()}</span>
					<span class="ed-dj-op">{":="}</span>
					<span class="ed-dj-vv" title={v.value.clone()}>{one_line(&v.value)}</span>
				</div>
			)
			.root;
			if v.export {
				ui!(ui, row => <span class="ed-dj-attr">{tr!("data_just.export")}</span>);
			}
		}
	}

	/// The imports and modules, each opening beside.
	fn render_imports<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let id = self.id;
		let list = self.list;
		let sec = ui!(ui, list => <div class="ed-dj-sec"/>).root;
		ui!(ui, sec => <div class="ed-dj-sh"><span class="ed-dj-st">{tr!("data_just.imports")}</span></div>);
		for (i, imp) in self.file.imports.iter().enumerate() {
			let q = if imp.optional { "?" } else { "" };
			let text = match (&imp.module, &imp.path) {
				(Some(m), Some(p)) => format!("mod{q} {m} '{p}'"),
				(Some(m), None) => format!("mod{q} {m}"),
				(None, p) => format!("import{q} '{}'", p.as_deref().unwrap_or("")),
			};
			let open_label = tr!("data_just.open_beside");
			let row = ui!(ui, sec =>
				<div class="ed-dj-imp" role="button" on:click={move |app: &mut A, _| open_import(app, id, i)}>
					<i:file-code/>
					<span class="ed-dj-it mono">{text}</span>
					<span ref=extra class="ed-dj-tags"/>
					<span class="ed-dj-open" title={open_label.clone()} aria-label={open_label}><i:split/></span>
				</div>
			);
			if imp.optional {
				ui!(ui, row.extra => <span class="ed-dj-attr">{tr!("data_just.optional")}</span>);
			}
			if let Some(doc) = &imp.doc {
				ui!(ui, row.extra => <span class="ed-dj-idoc">{doc.clone()}</span>);
			}
			self.marks.push((Sel::Import(i), row.root));
		}
	}

	/// Marks the selected row.
	fn paint_sel<A: 'static>(&self, ui: &mut Ui<A>) {
		for (sel, node) in &self.marks {
			ui.toggle_class(*node, "sel", Some(sel) == self.sel.as_ref());
		}
	}

	/// Writes every recipe row's run state.
	fn paint_states<A: 'static>(&self, ui: &mut Ui<A>) {
		let now = ui.now;
		for s in &self.states {
			let state = self
				.scripts
				.get(&s.name)
				.copied()
				.unwrap_or(ScriptState::Idle);
			ui.toggle_class(s.item, "running", matches!(state, ScriptState::Running { .. }));
			ui.toggle_class(s.state, "ok", matches!(state, ScriptState::Passed { .. }));
			ui.toggle_class(s.state, "bad", matches!(state, ScriptState::Failed { .. }));
			ui.toggle_class(s.state, "live", matches!(state, ScriptState::Running { .. }));
			let text = match state {
				ScriptState::Idle => String::new(),
				ScriptState::Running { since } => tr!("data_just.running", time = short(now - since)),
				ScriptState::Passed { at } => tr!("data_just.passed", time = short(now - at)),
				ScriptState::Failed { at } => tr!("data_just.failed", time = short(now - at)),
			};
			ui.set_text(s.state, &text);
		}
	}

	/// Scrolls the selected row into view.
	fn reveal_sel<A: 'static>(&self, ui: &mut Ui<A>) {
		if let Some((_, node)) = self
			.marks
			.iter()
			.find(|(s, _)| Some(s) == self.sel.as_ref())
		{
			ui.scroll_into_view(*node, ScrollBlock::Nearest);
		}
	}

	/// Moves the selection to `sel`.
	fn set_sel<A: 'static>(&mut self, ui: &mut Ui<A>, sel: Option<Sel>) {
		if self.sel != sel {
			self.sel = sel;
			self.paint_sel(ui);
		}
	}

	/// The popover asking before a run, under its recipe's row; `typed`:
	/// what its fields held before the list was rebuilt.
	fn render_ask<A: EditorHost>(&mut self, ui: &mut Ui<A>, typed: Option<Vec<String>>) {
		let Some(name) = self.asking.clone() else {
			return;
		};
		let sel = Sel::Recipe(name.clone());
		let (Some(item), Some(r)) =
			(self.marks.iter().find(|(s, _)| *s == sel).map(|(_, n)| *n), self.recipe(&name).cloned())
		else {
			// Its row went (filtered out, private folded): so does the ask.
			self.asking = None;
			return;
		};
		let id = self.id;
		let asks = Asks::of(&r);
		let pop = ui!(ui, item =>
			<div class="ed-dj-ask" role="dialog" aria-label={tr!("data_just.run", name = name.as_str())}
				on:keydown={move |app: &mut A, ev| ask_key(app, id, ev)}
				on:click={|_app: &mut A, ev| ev.stop()}>
				<div ref=fields class="ed-dj-fields"/>
				<div class="ed-dj-ask-foot">
					<span ref=preview class="ed-dj-cmd mono"/>
					<button class="btn sm" type="button" on:click={move |app: &mut A, _| cancel(app, id)}>
						{tr!("data_just.cancel")}
					</button>
					<button ref=go class="btn sm accent" type="button" on:click={move |app: &mut A, _| submit(app, id)}>
						{tr!("data_just.ask_run")}
					</button>
				</div>
			</div>
		);
		if let Some(q) = r.confirm() {
			let q =
				q.map_or_else(|| tr!("data_just.confirm_default", name = name.as_str()), str::to_owned);
			ui!(ui, pop.fields => <div class="ed-dj-q">{q}</div>);
		}
		let mut inputs = Vec::new();
		if asks.args {
			for p in &r.params {
				let label = p.label();
				let placeholder = match (&p.default, p.default_value()) {
					(Some(d), None) => d.clone(),
					_ if p.variadic.is_some() => tr!("data_just.values").into_owned(),
					_ => String::new(),
				};
				let f = ui!(ui, pop.fields =>
					<label class="ed-dj-field">
						<span class="ed-dj-fl mono">{label.clone()}</span>
						<input ref=input class="ed-dj-in mono" type="text" autocomplete="off" spellcheck="false"
							placeholder={placeholder} aria-label={label}
							on:input={move |app: &mut A, _| asked(app, id)}/>
					</label>
				);
				let value = typed
					.as_ref()
					.and_then(|t| t.get(inputs.len()).cloned())
					.unwrap_or_else(|| model::prefill(p));
				ui.set_input_value(f.input, &value);
				inputs.push(f.input);
			}
		}
		let first = inputs.first().copied().unwrap_or(pop.go);
		self.ask = Some(Ask { el: pop.root, inputs, preview: pop.preview });
		self.paint_ask(ui);
		if typed.is_none() {
			ui.focus(first);
			ui.scroll_into_view(pop.root, ScrollBlock::Nearest);
		}
	}

	/// The fields' values.
	fn ask_values<A: 'static>(&self, ui: &Ui<A>) -> Vec<String> {
		self.ask.as_ref().map_or_else(Vec::new, |a| {
			a.inputs
				.iter()
				.map(|&n| ui.input_value(n).to_owned())
				.collect()
		})
	}

	/// What the popover would run: the command, or the field missing.
	fn ask_command<A: 'static>(&self, ui: &Ui<A>) -> Option<Result<String, usize>> {
		let a = self.ask.as_ref()?;
		let r = self.recipe(self.asking.as_deref()?)?;
		let args = if a.inputs.is_empty() {
			Ok(Vec::new())
		} else {
			model::args_for(&r.params, &self.ask_values(ui))
		};
		Some(args.map(|args| just::command_in(&self.name, &r.name, &args)))
	}

	/// Writes the popover's command line and marks no field.
	fn paint_ask<A: 'static>(&self, ui: &mut Ui<A>) {
		let (Some(a), Some(name)) = (&self.ask, &self.asking) else {
			return;
		};
		let text = match self.ask_command(ui) {
			Some(Ok(cmd)) => cmd,
			_ => format!("{} …", just::command_in(&self.name, name, &[])),
		};
		ui.set_text(a.preview, &text);
		for &n in &a.inputs {
			ui.remove_class(n, "bad");
		}
	}

	/// Closes the popover.
	fn close_ask<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.asking = None;
		if let Some(a) = self.ask.take() {
			ui.remove(a.el);
		}
	}
}

/// Runs `f` on block `id`'s recipe list.
fn with<A: EditorHost, R>(
	app: &mut A,
	id: u64,
	f: impl FnOnce(&mut Ui<A>, &mut JustView) -> R,
) -> Option<R> {
	let EditorMut { ui, view, .. } = app.editor(id)?;
	let j = view.data_mut()?.just_mut()?;
	Some(f(ui, j))
}

/// The list's keys (the filter and the popover handle their own).
fn key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(key) = ev.key else { return };
	let mods = ev.mods;
	let handled = match key.lowercase() {
		Key::Up | Key::Down if !mods.primary && !mods.alt => {
			step(app, id, if key == Key::Up { -1 } else { 1 });
			true
		},
		Key::Home | Key::End => {
			step(
				app,
				id,
				if key == Key::Home {
					isize::MIN
				} else {
					isize::MAX
				},
			);
			true
		},
		Key::Right | Key::Left if !mods.primary => {
			let sel = with(app, id, |_, j| j.sel.clone()).flatten();
			sel.is_some_and(|sel| fold(app, id, sel, Some(key == Key::Right)))
		},
		Key::Enter if mods.primary => {
			let sel = with(app, id, |_, j| j.sel.clone()).flatten();
			match sel {
				Some(Sel::Recipe(name)) => {
					run(app, id, &name);
					true
				},
				_ => false,
			}
		},
		Key::Enter => {
			let sel = with(app, id, |_, j| j.sel.clone()).flatten();
			match sel {
				Some(Sel::Import(i)) => {
					open_import(app, id, i);
					true
				},
				Some(sel) => fold(app, id, sel, None),
				None => false,
			}
		},
		Key::Escape => with(app, id, |ui, j| {
			if j.query.is_empty() {
				let had = j.sel.is_some();
				j.set_sel(ui, None);
				had
			} else {
				ui.set_input_value(j.filter, "");
				j.query.clear();
				j.layout = Layout::of(&j.file, "");
				j.render(ui);
				true
			}
		})
		.unwrap_or(false),
		_ => false,
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// Moves the selection by `by` rows (`isize::MIN`/`MAX`: to the ends).
fn step<A: EditorHost>(app: &mut A, id: u64, by: isize) {
	let moved = with(app, id, |ui, j| {
		let mut order: Vec<Sel> = Vec::new();
		for (s, _) in &j.marks {
			if !order.contains(s) {
				order.push(s.clone());
			}
		}
		if order.is_empty() {
			return false;
		}
		let at = j
			.sel
			.as_ref()
			.and_then(|s| order.iter().position(|o| o == s));
		let last = order.len() as isize - 1;
		let next = match (at, by) {
			(_, isize::MIN) => 0,
			(_, isize::MAX) => last,
			(None, b) if b > 0 => 0,
			(None, _) => last,
			(Some(i), b) => (i as isize + b).clamp(0, last),
		};
		let sel = order[next as usize].clone();
		let moved = j.sel.as_ref() != Some(&sel);
		j.set_sel(ui, Some(sel));
		j.reveal_sel(ui);
		moved
	});
	if moved == Some(true) {
		app.feel(Feel::Selection);
	}
}

/// Unfolds (`Some(true)`), folds (`Some(false)`) or toggles (`None`)
/// `sel`: a recipe's body, the private recipes, the variables. False when
/// there is nothing to fold.
fn fold<A: EditorHost>(app: &mut A, id: u64, sel: Sel, to: Option<bool>) -> bool {
	with(app, id, |ui, j| {
		let was = match &sel {
			Sel::Recipe(name) => {
				if j.recipe(name).is_none_or(|r| r.body.is_empty()) {
					return false;
				}
				j.open.contains(name)
			},
			Sel::Fold => j.private_open,
			Sel::Vars => j.vars_open,
			Sel::Import(_) => return false,
		};
		let now = to.unwrap_or(!was);
		if now == was {
			return false;
		}
		match &sel {
			Sel::Recipe(name) if now => {
				j.open.insert(name.clone());
			},
			Sel::Recipe(name) => {
				j.open.remove(name);
			},
			Sel::Fold => j.private_open = now,
			Sel::Vars => j.vars_open = now,
			Sel::Import(_) => {},
		}
		j.sel = Some(sel);
		j.render(ui);
		j.reveal_sel(ui);
		true
	})
	.unwrap_or(false)
}

/// A click on a recipe's row: selects it and shows or hides its body.
fn clicked<A: EditorHost>(app: &mut A, id: u64, name: &str) {
	let sel = Sel::Recipe(name.to_owned());
	if !fold(app, id, sel.clone(), None) {
		with(app, id, |ui, j| j.set_sel(ui, Some(sel)));
	}
	with(app, id, |ui, j| j.focus(ui));
}

/// A dependency chip: selects recipe `name` (unfolding the private ones
/// when it is one, clearing a filter that hides it).
fn go_to<A: EditorHost>(app: &mut A, id: u64, name: &str) {
	let found = with(app, id, |ui, j| {
		let Some(r) = j.file.recipe(name) else {
			return false;
		};
		let offset = r.span.start;
		j.reveal(ui, offset);
		j.focus(ui);
		true
	});
	if found == Some(true) {
		app.feel(Feel::Selection);
	}
}

/// Runs recipe `name`: at once, or through the popover when it asks for
/// arguments or confirmation.
fn run<A: EditorHost>(app: &mut A, id: u64, name: &str) {
	let Some(asks) = with(app, id, |_, j| j.recipe(name).map(Asks::of)).flatten() else {
		return;
	};
	if asks.nothing() {
		start(app, id, name, &[]);
		return;
	}
	with(app, id, |ui, j| {
		j.close_ask(ui);
		j.sel = Some(Sel::Recipe(name.to_owned()));
		j.paint_sel(ui);
		j.asking = Some(name.to_owned());
		j.render_ask(ui, None);
	});
}

/// Starts recipe `name` with `args` in a pane beside.
fn start<A: EditorHost>(app: &mut A, id: u64, name: &str, args: &[String]) {
	let Some((command, dir)) =
		with(app, id, |_, j| (just::command_in(&j.name, name, args), j.dir.clone()))
	else {
		return;
	};
	tracing::debug!(recipe = name, command = command.as_str(), "recipe run");
	app.run_script(id, name, &command, &dir);
	app.feel(Feel::Light);
}

/// The popover's ⏎: runs with the fields' arguments, or points at the
/// field still missing one.
fn submit<A: EditorHost>(app: &mut A, id: u64) {
	let Some(out) = with(app, id, |ui, j| {
		let name = j.asking.clone()?;
		match j.ask_command(ui)? {
			Ok(_) => {
				let r = j.recipe(&name)?;
				let inputs = !j.ask.as_ref()?.inputs.is_empty();
				let args = if inputs {
					model::args_for(&r.params, &j.ask_values(ui)).ok()?
				} else {
					Vec::new()
				};
				j.close_ask(ui);
				j.focus(ui);
				Some(Ok((name, args)))
			},
			Err(i) => {
				let input = *j.ask.as_ref()?.inputs.get(i)?;
				ui.add_class(input, "bad");
				ui.focus(input);
				Some(Err(()))
			},
		}
	})
	.flatten() else {
		return;
	};
	match out {
		Ok((name, args)) => start(app, id, &name, &args),
		Err(()) => app.feel(Feel::Error),
	}
}

/// Closes the popover without running.
fn cancel<A: EditorHost>(app: &mut A, id: u64) {
	with(app, id, |ui, j| {
		j.close_ask(ui);
		j.focus(ui);
	});
}

/// The popover's keys: ⏎ runs, Esc closes.
fn ask_key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	match ev.key {
		Some(Key::Enter) => submit(app, id),
		Some(Key::Escape) => cancel(app, id),
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// A field of the popover changed.
fn asked<A: EditorHost>(app: &mut A, id: u64) {
	with(app, id, |ui, j| j.paint_ask(ui));
}

/// The filter changed.
fn filtered<A: EditorHost>(app: &mut A, id: u64) {
	with(app, id, |ui, j| {
		let query = ui.input_value(j.filter).to_owned();
		if query == j.query {
			return;
		}
		j.query = query;
		j.layout = Layout::of(&j.file, &j.query);
		let order = j.layout.order(true);
		let keep = matches!(&j.sel, Some(Sel::Recipe(n)) if order.iter().any(|&i| j.file.recipes[i].name == *n));
		if !keep {
			j.sel = order
				.first()
				.map(|&i| Sel::Recipe(j.file.recipes[i].name.clone()));
		}
		j.render(ui);
	});
}

/// The filter's keys: ↓ and ⏎ go to the list, ⌘⏎ runs the first hit, Esc
/// clears it.
fn filter_key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let handled = match ev.key {
		Some(Key::Enter) if ev.mods.primary => {
			let sel = with(app, id, |_, j| j.sel.clone()).flatten();
			if let Some(Sel::Recipe(name)) = sel {
				run(app, id, &name);
			}
			true
		},
		Some(Key::Down | Key::Enter) => with(app, id, |ui, j| {
			j.focus(ui);
			j.reveal_sel(ui);
		})
		.is_some(),
		Some(Key::Escape) => with(app, id, |ui, j| {
			ui.set_input_value(j.filter, "");
			j.query.clear();
			j.layout = Layout::of(&j.file, "");
			j.render(ui);
			j.focus(ui);
		})
		.is_some(),
		_ => false,
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// Opens import `i` beside.
fn open_import<A: EditorHost>(app: &mut A, id: u64, i: usize) {
	let Some(path) = with(app, id, |ui, j| {
		j.set_sel(ui, Some(Sel::Import(i)));
		j.file
			.imports
			.get(i)
			.and_then(|imp| model::resolve(&j.dir, imp))
	})
	.flatten() else {
		app.feel(Feel::Error);
		return;
	};
	app.open_beside(id, &path, &[]);
}

/// A value on one line: line breaks as `⏎`.
fn one_line(s: &str) -> String {
	s.split('\n').map(str::trim).collect::<Vec<_>>().join(" ⏎ ")
}

/// The system an OS attribute names.
fn os_label(os: &str) -> String {
	match os {
		"linux" => "Linux",
		"macos" => "macOS",
		"windows" => "Windows",
		"unix" => "Unix",
		"openbsd" => "OpenBSD",
		"freebsd" => "FreeBSD",
		other => other,
	}
	.to_owned()
}

/// Elapsed time as a row shows it: `12s`, `4m`, `2h`, `3d`.
fn short(ms: f64) -> String {
	let s = (ms.max(0.0) / 1000.0) as u64;
	if s < 60 {
		tr!("data_just.secs", n = s)
	} else if s < 3600 {
		tr!("data_just.mins", n = s / 60)
	} else if s < 86_400 {
		tr!("data_just.hours", n = s / 3600)
	} else {
		tr!("data_just.days", n = s / 86_400)
	}
}
