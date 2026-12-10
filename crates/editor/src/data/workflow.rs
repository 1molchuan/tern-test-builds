//! A GitHub Actions workflow as a form: triggers, the job graph, steps with
//! their action versions, problems, secrets and the latest runs.
//!
//! The head names the workflow and its triggers (branch filters edit in
//! place, a schedule in words with a cron picker), the last ten runs as
//! squares that open them, and **Run workflow** when it can be dispatched.
//! The job graph lays the jobs out in columns by `needs`, each card with
//! its runner, matrix, `if` in words and the latest run's state. The
//! selected job's steps sit on the right: action versions with their
//! updates (Update, Pin to SHA from the tags the host fetches), scripts
//! that expand, each step's state in the latest run per matrix leg and a
//! failed step's log. Problems (the workflow's lint and its schema-catalog
//! schema) and the secrets, variables and permissions it uses close the
//! form. Runs and tags come from the host ([`super::Feed`]); edits are
//! YAML ops on the text.

mod model;

use std::{path::Path, sync::Arc};

use stencil_code::Feel;
use stencil_data::{
	NodeId as DataNode, Op, Tree,
	schema::Severity,
	workflow::{self as wf, Problem, Runs, Status, Tags, Workflow},
};
use stencil_hash::{HashMap, HashSet};
use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_kit::MenuItem;
use stencil_thread::Wake;
use stencil_ui::{Event, EventKind, Key, NodeId, SvgElement, Tag, Ui, css::Property as P, ui};

use self::model::{Grid, Version};
use super::{
	Feed, Show,
	form::{
		commit,
		view::{button, el, text},
	},
	outline::schema::SchemaState,
};
use crate::{EditorHost, EditorMut};

/// The graph's geometry (px).
const GRID: Grid = Grid { card_w: 158.0, card_h: 58.0, col_gap: 36.0, row_gap: 10.0 };

/// Which half has the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Area {
	/// The job graph.
	Jobs,
	/// The selected job's steps.
	Steps,
}

/// An open inline editor.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Edit {
	/// Trigger `i`'s branch filters.
	Branches(usize),
	/// Trigger `i`'s cron expression.
	Cron(usize),
	/// A new step of the selected job: `uses` or `run`.
	Step(&'static str),
	/// A new job.
	Job,
}

/// A workflow's form (see the module docs).
pub struct WorkflowView {
	/// The host's block id.
	id:      u64,
	/// `.ed-dw`.
	root:    NodeId,
	/// `.ed-dw-head`.
	head:    NodeId,
	/// `.ed-dw-main`.
	main:    NodeId,
	/// `.ed-dw-pane`.
	pane:    NodeId,
	/// The Run workflow sheet's layer.
	layer:   NodeId,
	/// The document version shown.
	seen:    Option<u64>,
	/// The file's path.
	path:    String,
	/// The tree shown.
	tree:    Option<Arc<Tree>>,
	/// Its text.
	text:    Arc<str>,
	/// The workflow read from it.
	wf:      Workflow,
	/// Its lint.
	lint:    Vec<Problem>,
	/// The catalog's workflow schema and its check.
	schema:  SchemaState,
	/// The runs the host pushed.
	runs:    Option<Runs>,
	/// Action tags the host pushed, by `owner/repo`.
	tags:    HashMap<String, Tags>,
	/// Repositories whose tags were asked for.
	asked:   HashSet<String>,
	/// The selected job (its id).
	job:     Option<String>,
	/// The selected step of the job.
	step:    Option<usize>,
	/// Which half has the keyboard.
	area:    Area,
	/// The matrix leg whose steps show (its job run's name).
	leg:     Option<String>,
	/// Steps opened or closed against their default (job id, index).
	toggled: HashSet<(String, usize)>,
	/// The inline editor.
	edit:    Option<Edit>,
	/// Its field.
	input:   Option<NodeId>,
	/// The Run workflow sheet's fields: the branch, then each input.
	sheet:   Option<Vec<NodeId>>,
	/// What the inline editor held when the form was last rebuilt.
	typed:   Option<String>,
}

impl WorkflowView {
	/// Mounts block `id`'s workflow form under `parent`.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, waker: &Wake) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-dw" tabindex="0" role="form" aria-label={tr!("data_workflow.region")}
				on:keydown={move |app: &mut A, ev| key(app, id, ev)}>
				<div ref=head class="ed-dw-head"/>
				<div class="ed-dw-body">
					<div ref=main class="ed-dw-main"/>
					<div ref=pane class="ed-dw-pane"/>
				</div>
				<div ref=layer class="ed-dw-layer" hidden/>
			</div>
		);
		ui.observe_size(r.root, move |app: &mut A, _, size| {
			with(app, id, |ui, v| ui.toggle_class(v.root, "narrow", size.w < 600.0));
		});
		Self {
			id,
			root: r.root,
			head: r.head,
			main: r.main,
			pane: r.pane,
			layer: r.layer,
			seen: None,
			path: String::new(),
			tree: None,
			text: Arc::from(""),
			wf: Workflow::default(),
			lint: Vec::new(),
			schema: SchemaState::new(waker.clone()),
			runs: None,
			tags: HashMap::default(),
			asked: HashSet::default(),
			job: None,
			step: None,
			area: Area::Jobs,
			leg: None,
			toggled: HashSet::default(),
			edit: None,
			input: None,
			sheet: None,
			typed: None,
		}
	}

	/// The root element.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Shows the workflow `tree`, parsed from `text` at document `version`;
	/// cheap when `version` is the one shown.
	pub fn show<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		text: &str,
		tree: &Tree,
		version: u64,
		show: &Show<'_>,
	) {
		if self.seen == Some(version) && self.path == show.path {
			return;
		}
		let _span = tracing::debug_span!("workflow_show", bytes = text.len()).entered();
		self.seen = Some(version);
		show.path.clone_into(&mut self.path);
		let tree = Arc::new(tree.clone());
		self.text = Arc::from(text);
		self.wf = Workflow::read(&tree);
		self.lint = if tree.errors.is_empty() {
			wf::lint(&self.wf, &tree, text)
		} else {
			Vec::new()
		};
		if tree.errors.is_empty() {
			self.schema.update(&tree, text, show.path, show.net);
		}
		self.tree = Some(tree);
		if self
			.job
			.as_ref()
			.is_none_or(|j| !self.wf.jobs.iter().any(|x| x.id == *j))
		{
			self.job = self.default_job();
			self.step = None;
		}
		tracing::debug!(jobs = self.wf.jobs.len(), problems = self.lint.len(), "workflow read");
		self.render(ui);
	}

	/// The job to show first: a failed one, else the first.
	fn default_job(&self) -> Option<String> {
		let failed = self.runs.as_ref().and_then(|runs| {
			self.wf.jobs.iter().find(|j| {
				model::summary(&model::job_runs(runs, j)).is_some_and(|(s, _)| s == Status::Failure)
			})
		});
		failed
			.or_else(|| self.wf.jobs.first())
			.map(|j| j.id.clone())
	}

	/// Applies runs or tags the host pushed.
	pub fn feed<A: EditorHost>(&mut self, ui: &mut Ui<A>, feed: &Feed) {
		match feed {
			Feed::Runs(runs) => {
				let first = self.runs.is_none();
				self.runs = Some(runs.clone());
				self.leg = None;
				if first {
					let kept = self.job.take();
					self.job = self.default_job().or(kept);
				}
			},
			Feed::Tags(tags) => {
				self.tags.insert(tags.repo.clone(), tags.clone());
			},
			_ => return,
		}
		self.render(ui);
	}

	/// Applies finished background work (schema problems); true when
	/// anything changed.
	pub fn refresh<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> bool {
		let changed = self.schema.poll();
		if changed {
			self.render(ui);
		}
		changed
	}

	/// Whether no background work is out.
	pub const fn settled(&self) -> bool {
		self.schema.settled()
	}

	/// Gives the form the keyboard.
	pub fn focus<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.focus(self.input.unwrap_or(self.root));
	}

	/// The selected job (and step): the toolbar's crumbs (`jobs`, `build`).
	pub fn crumbs(&self) -> Vec<String> {
		let Some(job) = &self.job else {
			return Vec::new();
		};
		let mut out = vec![String::from("jobs"), job.clone()];
		if let (Some(i), Some(j)) = (self.step, self.current_job()) {
			let step = j.steps.get(i);
			let label = step.and_then(|s| s.name.clone()).or_else(|| {
				step.and_then(|s| {
					s.uses
						.as_ref()
						.map(|a| a.repo.clone())
						.or_else(|| s.id.clone())
				})
			});
			out.push(label.unwrap_or_else(|| (i + 1).to_string()));
		}
		out
	}

	/// The selected job's or step's node (⌘E to Source maps it to bytes).
	pub fn selected(&self) -> Option<DataNode> {
		let job = self.current_job()?;
		Some(
			self
				.step
				.and_then(|i| job.steps.get(i))
				.map_or(job.node, |s| s.node),
		)
	}

	/// Selects the job or step holding node `node` (⌘E from Source).
	pub fn select<A: EditorHost>(&mut self, ui: &mut Ui<A>, node: DataNode) {
		let Some(tree) = self.tree.clone() else {
			return;
		};
		let mut at = Some(node);
		while let Some(n) = at {
			for job in &self.wf.jobs {
				if let Some(i) = job.steps.iter().position(|s| s.node == n) {
					self.job = Some(job.id.clone());
					self.step = Some(i);
					self.area = Area::Steps;
					self.render(ui);
					return;
				}
				if job.node == n {
					self.job = Some(job.id.clone());
					self.step = None;
					self.area = Area::Jobs;
					self.render(ui);
					return;
				}
			}
			at = tree.get(n).and_then(|x| x.parent);
		}
	}

	/// The newest major of action repository `repo`, from its tags.
	fn newest_major(&self, repo: &str) -> Option<String> {
		model::newest_major(&self.tags.get(repo)?.tags)
	}

	/// The selected job.
	fn current_job(&self) -> Option<&wf::Job> {
		let id = self.job.as_ref()?;
		self.wf.jobs.iter().find(|j| j.id == *id)
	}

	/// The jobs in graph order (columns left to right, top to bottom).
	fn order(&self) -> Vec<usize> {
		self.wf.columns().into_iter().flatten().collect()
	}

	/// The run legs of the selected job, and the one whose steps show.
	fn legs(&self) -> (Vec<&wf::JobRun>, Option<&wf::JobRun>) {
		let (Some(runs), Some(job)) = (&self.runs, self.current_job()) else {
			return (Vec::new(), None);
		};
		let legs = model::job_runs(runs, job);
		let shown = self
			.leg
			.as_ref()
			.and_then(|l| legs.iter().copied().find(|r| r.name == *l))
			.or_else(|| legs.iter().copied().find(|r| r.status == Status::Failure))
			.or_else(|| legs.first().copied());
		(legs, shown)
	}
}

/// The workflow form of block `id` with its UI, if it shows one.
fn with<A: EditorHost, R>(
	app: &mut A,
	id: u64,
	f: impl FnOnce(&mut Ui<A>, &mut WorkflowView) -> R,
) -> Option<R> {
	let EditorMut { ui, view, .. } = app.editor(id)?;
	let v = view.data_mut()?.workflow_mut()?;
	Some(f(ui, v))
}

/// A status's class and icon.
const fn status_class(status: Status) -> &'static str {
	match status {
		Status::Success => "ok",
		Status::Failure => "bad",
		Status::Running | Status::Queued => "run",
		Status::Cancelled => "cancel",
		Status::Skipped => "skip",
	}
}

/// A status glyph under `parent`.
fn status_icon<A: 'static>(ui: &mut Ui<A>, parent: NodeId, status: Status) -> NodeId {
	let s = el(ui, parent, Tag::Span, &format!("ed-dw-st {}", status_class(status)));
	match status {
		Status::Success => {
			ui!(ui, s => <i:check/>);
		},
		Status::Failure => {
			ui!(ui, s => <i:x/>);
		},
		Status::Running | Status::Queued => {
			ui!(ui, s => <i:clock/>);
		},
		Status::Cancelled | Status::Skipped => {
			ui!(ui, s => <i:minus/>);
		},
	}
	s
}

/// A status in a word (`failed`, `passed`).
fn status_word(status: Status) -> String {
	match status {
		Status::Success => tr!("data_workflow.passed"),
		Status::Failure => tr!("data_workflow.failed"),
		Status::Running => tr!("data_workflow.running"),
		Status::Queued => tr!("data_workflow.queued"),
		Status::Cancelled => tr!("data_workflow.cancelled"),
		Status::Skipped => tr!("data_workflow.skipped"),
	}
	.into_owned()
}

/// Seconds since the Unix epoch, now.
fn now_secs() -> i64 {
	web_time::SystemTime::now()
		.duration_since(web_time::UNIX_EPOCH)
		.map_or(0, |d| d.as_secs() as i64)
}

/// How long ago `then` was (`now`, `12m ago`, `3h ago`, `2d ago`).
fn ago(then: i64) -> String {
	let s = (now_secs() - then).max(0);
	match s {
		0..60 => tr!("data_workflow.just_now").into_owned(),
		60..3600 => tr!("data_workflow.mins_ago", n = s / 60),
		3600..86_400 => tr!("data_workflow.hours_ago", n = s / 3600),
		_ => tr!("data_workflow.days_ago", n = s / 86_400),
	}
}

/// Text with `` `code` `` spans in mono.
fn rich<A: 'static>(ui: &mut Ui<A>, parent: NodeId, message: &str) {
	for (i, part) in message.split('`').enumerate() {
		if !part.is_empty() {
			text(ui, parent, if i % 2 == 1 { "mono" } else { "" }, part);
		}
	}
}

/// A line with its `${{ }}` expressions picked out.
fn script_line<A: 'static>(ui: &mut Ui<A>, parent: NodeId, line: &str) {
	for (expr, part) in model::expressions(line) {
		text(ui, parent, if expr { "expr" } else { "" }, part);
	}
}

impl WorkflowView {
	/// Builds the form again from its state.
	fn render<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let keep = self.input.map(|n| ui.input_value(n).to_owned());
		self.typed.clone_from(&keep);
		self.input = None;
		for region in [self.head, self.main, self.pane] {
			ui.clear_children(region);
		}
		ui.toggle_class(
			self.root,
			"broken",
			self.tree.as_ref().is_some_and(|t| !t.errors.is_empty()),
		);
		self.render_head(ui);
		self.render_jobs(ui);
		self.render_problems(ui);
		self.render_secrets(ui);
		self.render_pane(ui);
		if let Some(input) = self.input {
			if let Some(k) = keep {
				ui.set_input_value(input, &k);
			}
			ui.focus(input);
		}
	}

	/// The head: name, triggers, runs, Run workflow.
	fn render_head<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let id = self.id;
		let head = self.head;
		let icon = el(ui, head, Tag::Div, "ed-dw-icon");
		ui!(ui, icon => <i:play/>);
		let ident = el(ui, head, Tag::Div, "ed-dw-id");
		let name = self.wf.name.clone().unwrap_or_else(|| {
			Path::new(&self.path)
				.file_stem()
				.and_then(|s| s.to_str())
				.unwrap_or_default()
				.to_owned()
		});
		text(ui, ident, "ed-dw-name", &name);
		let chips = el(ui, ident, Tag::Div, "ed-dw-triggers");
		for (i, t) in self.wf.triggers.clone().iter().enumerate() {
			if self.edit == Some(Edit::Branches(i)) {
				let c = el(ui, chips, Tag::Span, "ed-dw-trig editing");
				text(ui, c, "", &t.event);
				self.field(
					ui,
					c,
					&model::branches_text(&t.branches),
					&tr!("data_workflow.branches_hint"),
				);
				continue;
			}
			let c = button(ui, chips, "ed-dw-trig", "", move |app: &mut A, node| {
				trigger_click(app, id, i, node);
			});
			ui.on(c, EventKind::PointerDown, move |app: &mut A, ev| {
				if ev.button == stencil_ui::PointerButton::Secondary {
					ev.prevent();
					ev.stop();
					trigger_menu(app, id, i, ev.current);
				}
			});
			if let Some(cron) = t.cron.as_deref() {
				ui!(ui, c => <i:clock/>);
				text(ui, c, "", &wf::cron_words(cron).unwrap_or_else(|| cron.to_owned()));
			} else {
				text(ui, c, "", &t.event);
				let filters: Vec<&str> = t
					.branches
					.iter()
					.chain(&t.tags)
					.map(String::as_str)
					.collect();
				if !filters.is_empty() {
					text(ui, c, "ed-dw-filter", &format!(" · {}", filters.join(", ")));
				}
			}
			if self.edit == Some(Edit::Cron(i)) {
				self.render_cron(ui, chips, t.cron.as_deref().unwrap_or_default());
			}
		}
		let add = button(ui, chips, "ed-dw-trig add", "", move |app: &mut A, node| {
			add_trigger_menu(app, id, node);
		});
		ui.set_attr(add, "aria-label", tr!("data_workflow.add_trigger"));
		ui!(ui, add => <i:plus/>);
		el(ui, head, Tag::Span, "ed-dw-gap");
		// Runs and Run workflow.
		let side = el(ui, head, Tag::Div, "ed-dw-side");
		let top = el(ui, side, Tag::Div, "ed-dw-top");
		if let Some(runs) = &self.runs {
			let strip = el(ui, top, Tag::Div, "ed-dw-strip");
			for run in runs.runs.iter().rev() {
				let url = run.url.clone();
				let sq = button(
					ui,
					strip,
					&format!("ed-dw-sq {}", status_class(run.status)),
					"",
					move |app: &mut A, _| {
						app.open_url(&url);
					},
				);
				let label = tr!(
					"data_workflow.run_title",
					number = run.number,
					branch = run.branch.as_str(),
					status = status_word(run.status)
				);
				ui.set_attr(sq, "title", label.clone());
				ui.set_attr(sq, "aria-label", label);
			}
		}
		if self
			.wf
			.triggers
			.iter()
			.any(|t| t.event == "workflow_dispatch")
		{
			button(
				ui,
				top,
				"ed-dw-runbtn",
				&tr!("data_workflow.run_workflow"),
				move |app: &mut A, _| {
					with(app, id, |ui, v| v.open_sheet(ui));
				},
			);
		}
		if let Some(run) = self.runs.as_ref().and_then(|r| r.runs.first()) {
			let line = el(ui, side, Tag::Div, "ed-dw-latest");
			let state = text(
				ui,
				line,
				&format!("st {}", status_class(run.status)),
				&format!("{} {}", run.branch, status_word(run.status)),
			);
			let _ = state;
			let mut rest = String::new();
			if let Some(t) = run.started {
				rest.push(' ');
				rest.push_str(&ago(t.as_second()));
			}
			if let Some(s) = run.seconds {
				rest.push_str(" · ");
				rest.push_str(&model::duration(s));
			}
			text(ui, line, "", &rest);
		}
	}

	/// The cron picker under the schedule chips: the expression, its words
	/// and the next runs in local time.
	fn render_cron<A: EditorHost>(&mut self, ui: &mut Ui<A>, parent: NodeId, cron: &str) {
		let pop = el(ui, parent, Tag::Div, "ed-dw-pop");
		ui.on(pop, EventKind::Click, |_: &mut A, ev| ev.stop());
		let typed = self.typed.clone().unwrap_or_else(|| cron.to_owned());
		self.field(ui, pop, cron, &tr!("data_workflow.cron_hint"));
		let words = wf::cron_words(&typed);
		let w = text(
			ui,
			pop,
			"ed-dw-words",
			&words
				.clone()
				.unwrap_or_else(|| tr!("data_workflow.cron_bad").into_owned()),
		);
		ui.toggle_class(w, "bad", words.is_none());
		if words.is_some() {
			let tz = jiff::tz::TimeZone::system();
			for at in wf::cron_next(&typed, jiff::Timestamp::now(), 3) {
				let local = at
					.to_zoned(tz.clone())
					.strftime("%a %d %b · %H:%M")
					.to_string();
				text(ui, pop, "ed-dw-next mono", &local);
			}
		}
		text(ui, pop, "ed-dw-hint", &tr!("data_workflow.cron_keys"));
	}

	/// The inline editor's field holding `value`.
	fn field<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		parent: NodeId,
		value: &str,
		hint: &str,
	) -> NodeId {
		let id = self.id;
		let n = el(ui, parent, Tag::Input, "ed-dw-in mono");
		ui.set_attr(n, "type", "text");
		ui.set_attr(n, "spellcheck", "false");
		ui.set_attr(n, "autocomplete", "off");
		ui.set_attr(n, "placeholder", hint.to_owned());
		ui.set_attr(n, "aria-label", hint.to_owned());
		ui.set_input_value(n, value);
		ui.on(n, EventKind::KeyDown, move |app: &mut A, ev| field_key(app, id, ev));
		ui.on(n, EventKind::Input, move |app: &mut A, _| {
			with(app, id, |ui, v| {
				if matches!(v.edit, Some(Edit::Cron(_))) {
					v.render(ui);
				}
			});
		});
		ui.on(n, EventKind::Click, |_: &mut A, ev| ev.stop());
		self.input = Some(n);
		n
	}

	/// What the inline editor holds.
	fn input_text<A: 'static>(&self, ui: &Ui<A>) -> Option<String> {
		self.input.map(|n| ui.input_value(n).to_owned())
	}

	/// The job graph.
	fn render_jobs<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let id = self.id;
		let (sec, shead) = section(ui, self.main, &tr!("data_workflow.jobs"));
		let aside = tr!(
			"data_workflow.jobs_count",
			jobs = self.wf.jobs.len(),
			runs = self.wf.runs_per_event()
		);
		text(ui, shead, "aside", &aside);
		let columns = self.wf.columns();
		let (places, w, h) = model::layout(self.wf.jobs.len(), &columns, GRID);
		let scroll = el(ui, sec, Tag::Div, "ed-dw-graphs");
		let graph = el(ui, scroll, Tag::Div, "ed-dw-graph");
		ui.style(graph).set(P::Width, w);
		ui.style(graph).set(P::Height, h);
		let svg = ui.create(Tag::Svg);
		ui.add_class(svg, "ed-dw-wires");
		ui.set_attr(svg, "width", w.to_string());
		ui.set_attr(svg, "height", h.to_string());
		ui.set_attr(svg, "viewBox", format!("0 0 {w} {h}"));
		ui.append(graph, svg);
		for d in model::edges(&self.wf, &places, GRID) {
			let path = ui.create(Tag::SvgElement(SvgElement::Path));
			ui.set_attr(path, "d", d);
			ui.set_attr(path, "fill", "none");
			ui.set_attr(path, "stroke", "currentColor");
			ui.set_attr(path, "stroke-width", "1.25");
			ui.append(svg, path);
		}
		let runs = self.runs.clone();
		for (j, job) in self.wf.jobs.clone().iter().enumerate() {
			let Some(place) = places.get(j).copied().flatten() else {
				continue;
			};
			let summary = runs
				.as_ref()
				.and_then(|r| model::summary(&model::job_runs(r, job)));
			let card = el(ui, graph, Tag::Div, "ed-dw-card tp-press");
			ui.set_attr(card, "role", "button");
			ui.style(card).set(P::Left, place.x);
			ui.style(card).set(P::Top, place.y);
			ui.style(card).set(P::Width, GRID.card_w);
			ui.style(card).set(P::Height, GRID.card_h);
			ui.toggle_class(card, "sel", self.job.as_deref() == Some(job.id.as_str()));
			ui.toggle_class(card, "skipped", summary.is_some_and(|(s, _)| s == Status::Skipped));
			let title = el(ui, card, Tag::Div, "ed-dw-ctitle");
			if let Some((status, _)) = summary {
				status_icon(ui, title, status);
			}
			text(ui, title, "", job.name.as_deref().unwrap_or(&job.id));
			let runner = match &job.uses {
				Some(a) => a.text.clone(),
				None => model::runs_on(job),
			};
			text(ui, card, "ed-dw-cline", &runner);
			let mut line = String::new();
			let legs = job
				.matrix
				.as_ref()
				.filter(|m| !m.dynamic)
				.map_or(1, |m| m.legs);
			if legs > 1 {
				line.push('×');
				line.push_str(&legs.to_string());
			}
			let mut bad = false;
			let words = job.condition.as_deref().and_then(wf::if_words);
			let state = match summary {
				Some((Status::Failure, s)) => {
					bad = true;
					Some(s.map_or_else(
						|| tr!("data_workflow.failed").into_owned(),
						|s| tr!("data_workflow.failed_after", time = model::duration(s)),
					))
				},
				Some((Status::Skipped, _)) => Some(match &words {
					Some(w) => format!("{w} · {}", tr!("data_workflow.skipped")),
					None => tr!("data_workflow.skipped").into_owned(),
				}),
				Some((Status::Success, Some(s))) => Some(model::duration(s)),
				Some((status, _)) => Some(status_word(status)),
				None => words,
			};
			if let Some(state) = state {
				if !line.is_empty() {
					line.push_str(" · ");
				}
				line.push_str(&state);
			}
			let l = text(ui, card, "ed-dw-cline", &line);
			ui.toggle_class(l, "bad", bad);
			let jid = job.id.clone();
			ui.on(card, EventKind::Click, move |app: &mut A, _| {
				with(app, id, |ui, v| {
					v.job = Some(jid.clone());
					v.step = None;
					v.area = Area::Jobs;
					v.leg = None;
					v.render(ui);
					ui.focus(v.root);
				});
				app.feel(Feel::Selection);
			});
		}
		// Add job.
		if self.edit == Some(Edit::Job) {
			let row = el(ui, sec, Tag::Div, "ed-dw-addline open");
			self.field(ui, row, "", &tr!("data_workflow.job_hint"));
		} else {
			let row = button(ui, sec, "ed-dw-addline", "", move |app: &mut A, _| {
				with(app, id, |ui, v| {
					v.edit = Some(Edit::Job);
					v.render(ui);
				});
			});
			ui!(ui, row => <i:plus/>);
			text(ui, row, "", &tr!("data_workflow.add_job"));
		}
	}

	/// Problems: the lint, then the schema's.
	fn render_problems<A: EditorHost>(&self, ui: &mut Ui<A>) {
		let id = self.id;
		let Some(tree) = &self.tree else { return };
		let mut all: Vec<Listed> = self
			.lint
			.iter()
			.map(|p| (p.span.clone(), p.message.clone(), p.severity, p.fix.clone()))
			.collect();
		if let Some(checked) = self.schema.checked() {
			for p in &checked.problems {
				let span = tree.find(&p.path).map_or(0..0, |n| {
					let node = tree.node(n);
					if p.key {
						node
							.key
							.as_ref()
							.map_or_else(|| node.span.clone(), |k| k.span.clone())
					} else {
						node.span.clone()
					}
				});
				all.push((span, p.message.clone(), p.severity, None));
			}
		}
		all.sort_by_key(|p| p.0.start);
		if all.is_empty() {
			return;
		}
		let (sec, shead) = section(ui, self.main, &tr!("data_workflow.problems"));
		text(ui, shead, "count", &all.len().to_string());
		for (span, message, severity, fix) in all {
			let row = el(ui, sec, Tag::Div, "ed-dw-prob tp-press");
			let icon = el(ui, row, Tag::Span, "ed-dw-sev");
			if severity == Severity::Error {
				ui.add_class(icon, "bad");
				ui!(ui, icon => <i:warn-x/>);
			} else {
				ui.add_class(icon, "warn");
				ui!(ui, icon => <i:warn/>);
			}
			let msg = el(ui, row, Tag::Span, "ed-dw-msg");
			rich(ui, msg, &message);
			if let Some((replacement, label)) = fix {
				let range = span.clone();
				button(ui, row, "ed-dw-fix", &label, move |app: &mut A, _| {
					let (range, replacement) = (range.clone(), replacement.clone());
					commit(app, id, move |_, _| {
						Ok(vec![stencil_data::Splice { range, text: replacement }])
					});
				});
			}
			let line = model::line_of(&self.text, span.start);
			text(ui, row, "ed-dw-line", &tr!("data_workflow.line", n = line));
			let at = span.start;
			ui.on(row, EventKind::Click, move |app: &mut A, _| {
				with(app, id, |ui, v| {
					if let Some(t) = v.tree.clone() {
						v.select(ui, t.at(at));
					}
				});
			});
		}
	}

	/// Secrets, variables and permissions.
	fn render_secrets<A: EditorHost>(&self, ui: &mut Ui<A>) {
		let w = &self.wf;
		if w.secrets.is_empty() && w.vars.is_empty() && w.permissions.is_empty() {
			return;
		}
		let (sec, _) = section(ui, self.main, &tr!("data_workflow.secrets"));
		let grid = el(ui, sec, Tag::Div, "ed-dw-facts");
		for (label, names) in [
			(tr!("data_workflow.secrets_label"), &w.secrets),
			(tr!("data_workflow.vars_label"), &w.vars),
		] {
			if names.is_empty() {
				continue;
			}
			text(ui, grid, "k", &label);
			let v = el(ui, grid, Tag::Div, "v chips");
			for n in names {
				text(ui, v, "ed-dw-chip mono", n);
			}
		}
		if !w.permissions.is_empty() {
			text(ui, grid, "k", &tr!("data_workflow.permissions_label"));
			let line: Vec<String> = w
				.permissions
				.iter()
				.map(|(scope, level)| {
					if scope.is_empty() {
						level.clone()
					} else {
						format!("{scope}: {level}")
					}
				})
				.collect();
			text(ui, grid, "v mono", &line.join(" · "));
		}
	}

	/// The selected job's steps.
	fn render_pane<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let id = self.id;
		let pane = self.pane;
		let Some(job) = self.current_job().cloned() else {
			text(ui, pane, "ed-dw-empty", &tr!("data_workflow.no_jobs"));
			return;
		};
		let head = el(ui, pane, Tag::Div, "ed-dw-phead");
		text(ui, head, "ed-dw-ptitle", job.name.as_deref().unwrap_or(&job.id));
		if !job.needs.is_empty() {
			text(ui, head, "aside", &tr!("data_workflow.needs", jobs = job.needs.join(", ")));
		}
		let (legs, shown) = self.legs();
		let shown_name = shown.map(|r| r.name.clone());
		let legs: Vec<(String, Status)> = legs.iter().map(|r| (r.name.clone(), r.status)).collect();
		let shown = shown.cloned();
		// Matrix axes: a value picks the leg that ran it.
		if let Some(m) = job.matrix.as_ref().filter(|m| !m.axes.is_empty()) {
			for (axis, values) in &m.axes {
				let row = el(ui, pane, Tag::Div, "ed-dw-axis");
				text(ui, row, "k", axis);
				for value in values {
					let leg = legs
						.iter()
						.find(|(n, _)| n.contains(value.as_str()))
						.map(|(n, _)| n.clone());
					let on = leg.is_some() && leg == shown_name;
					let chip = button(ui, row, "ed-dw-chip mono", value, move |app: &mut A, _| {
						if let Some(leg) = leg.clone() {
							with(app, id, |ui, v| {
								v.leg = Some(leg);
								v.render(ui);
							});
						}
					});
					ui.toggle_class(chip, "on", on);
				}
			}
		} else if legs.len() > 1 {
			let row = el(ui, pane, Tag::Div, "ed-dw-axis");
			for (name, _) in &legs {
				let leg = name.clone();
				let chip = button(ui, row, "ed-dw-chip", name, move |app: &mut A, _| {
					with(app, id, |ui, v| {
						v.leg = Some(leg.clone());
						v.render(ui);
					});
				});
				ui.toggle_class(chip, "on", Some(name) == shown_name.as_ref());
			}
		}
		if let Some(uses) = &job.uses {
			let row = el(ui, pane, Tag::Div, "ed-dw-calls");
			text(ui, row, "", &tr!("data_workflow.calls"));
			text(ui, row, "mono", &uses.text);
			return;
		}
		let list = el(ui, pane, Tag::Div, "ed-dw-steps");
		ui.set_attr(list, "role", "list");
		for (i, step) in job.steps.iter().enumerate() {
			let run = shown
				.as_ref()
				.and_then(|r| model::step_run(&job.steps, i, &r.steps));
			let failed = run.is_some_and(|r| r.status == Status::Failure);
			let open = failed != self.toggled.contains(&(job.id.clone(), i));
			let item = el(ui, list, Tag::Div, "ed-dw-stepbox");
			ui.toggle_class(item, "failed", failed);
			let row = el(ui, item, Tag::Div, "ed-dw-step tp-press");
			ui.toggle_class(row, "sel", self.step == Some(i));
			text(ui, row, "ed-dw-num", &(i + 1).to_string());
			let icon = el(ui, row, Tag::Span, "ed-dw-kind");
			if let Some(action) = &step.uses {
				ui!(ui, icon => <i:cube/>);
				let label = match &action.path {
					Some(p) => format!("{}/{p}", action.repo),
					None if action.repo.is_empty() => action.text.clone(),
					None => action.repo.clone(),
				};
				let l = text(ui, row, "ed-dw-slabel", step.name.as_deref().unwrap_or(&label));
				ui.set_attr(l, "title", action.text.clone());
				if !action.at.is_empty() && !action.local {
					let kind = model::version(action);
					let shown_at = if model::is_sha(&action.at) {
						action.at[..7].to_owned()
					} else {
						action.at.clone()
					};
					let a = action.clone();
					let chip = button(ui, row, "ed-dw-ver mono", &shown_at, move |app: &mut A, node| {
						version_menu(app, id, a.clone(), node);
					});
					ui.toggle_class(chip, "warn", kind != Version::Current);
					if kind != Version::Current
						&& !action.repo.is_empty()
						&& self.asked.insert(action.repo.clone())
					{
						// Outdated: the newest major comes from its tags.
						let repo = action.repo.clone();
						ui.after(0.0, move |app: &mut A| app.action_tags(id, &repo));
					}
					if let Version::Deprecated(floor) = kind {
						let major = self
							.newest_major(&action.repo)
							.unwrap_or_else(|| floor.to_owned());
						let a = action.clone();
						let label = format!("→ {major}");
						button(ui, row, "ed-dw-bump", &label, move |app: &mut A, _| {
							retarget(app, id, &a, &major, None);
						});
					}
				}
			} else {
				ui!(ui, icon => <i:terminal/>);
				let script = step.run.clone().unwrap_or_default();
				let l = el(ui, row, Tag::Span, "ed-dw-slabel mono");
				match &step.name {
					Some(n) => {
						ui.remove_class(l, "mono");
						ui.set_text(l, n);
					},
					None => script_line(ui, l, model::first_line(&script)),
				}
			}
			el(ui, row, Tag::Span, "ed-dw-gap");
			if let Some(r) = run {
				let st = status_icon(ui, row, r.status);
				if let Some(s) = r.seconds {
					ui.set_attr(st, "title", model::duration(s));
				}
			}
			let jid = job.id.clone();
			ui.on(row, EventKind::Click, move |app: &mut A, _| {
				with(app, id, |ui, v| {
					if v.step == Some(i) {
						let key = (jid.clone(), i);
						if !v.toggled.remove(&key) {
							v.toggled.insert(key);
						}
					}
					v.step = Some(i);
					v.area = Area::Steps;
					v.render(ui);
					ui.focus(v.root);
				});
			});
			if open {
				let body = el(ui, item, Tag::Div, "ed-dw-sbody");
				if let Some(script) = &step.run {
					let pre = el(ui, body, Tag::Div, "ed-dw-script mono");
					if let Some(shell) = &step.shell {
						text(ui, pre, "ed-dw-shell", &format!("{shell}\n"));
					}
					for line in script.trim_end().lines() {
						let l = el(ui, pre, Tag::Div, "ed-dw-sl");
						script_line(ui, l, line);
					}
				}
				if failed && let Some(r) = &shown {
					if let Some(log) = &r.log {
						let pre = el(ui, body, Tag::Div, "ed-dw-log mono");
						for line in log.trim_end().lines() {
							let l = el(ui, pre, Tag::Div, "ed-dw-ll");
							match line.split_once(':') {
								Some((head, rest)) if head.trim().eq_ignore_ascii_case("error") => {
									text(ui, l, "err", head);
									text(ui, l, "", &format!(":{rest}"));
								},
								_ => ui.set_text(l, line),
							}
						}
					}
					let foot = el(ui, body, Tag::Div, "ed-dw-lfoot");
					let url = r.url.clone();
					let open_log =
						button(ui, foot, "ed-dw-link", "", move |app: &mut A, _| app.open_url(&url));
					text(
						ui,
						open_log,
						"",
						&if r.log.is_some() || self.runs.as_ref().is_some_and(|x| x.signed_in) {
							tr!("data_workflow.open_log").into_owned()
						} else {
							tr!("data_workflow.open_github").into_owned()
						},
					);
					ui!(ui, open_log => <i:arrow-diag/>);
					el(ui, foot, Tag::Span, "ed-dw-gap");
					let leg = r
						.name
						.split_once(" (")
						.map_or(r.name.as_str(), |(_, l)| l.trim_end_matches(')'));
					let mut facts = leg.to_owned();
					if let Some(s) = run.and_then(|x| x.seconds).or(r.seconds) {
						facts.push_str(" · ");
						facts.push_str(&model::duration(s));
					}
					text(ui, foot, "aside", &facts);
				}
			}
		}
		// Add step.
		if let Some(Edit::Step(kind)) = self.edit {
			let row = el(ui, pane, Tag::Div, "ed-dw-addline open");
			let hint = if kind == "uses" {
				tr!("data_workflow.action_hint")
			} else {
				tr!("data_workflow.script_hint")
			};
			self.field(ui, row, "", &hint);
		} else {
			let row = button(ui, pane, "ed-dw-addline", "", move |app: &mut A, node| {
				add_step_menu(app, id, node);
			});
			ui!(ui, row => <i:plus/>);
			text(ui, row, "ed-dw-gap", &tr!("data_workflow.add_step"));
			text(ui, row, "aside", &tr!("data_workflow.add_step_kinds"));
		}
	}

	/// Opens the Run workflow sheet: the branch, then each input.
	fn open_sheet<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let id = self.id;
		let layer = self.layer;
		ui.clear_children(layer);
		ui.remove_attr(layer, "hidden");
		let sheet = el(ui, layer, Tag::Div, "ed-dw-sheet");
		ui.set_attr(sheet, "role", "dialog");
		ui.on(sheet, EventKind::Click, |_: &mut A, ev| ev.stop());
		ui.on(layer, EventKind::Click, move |app: &mut A, _| close_sheet(app, id));
		text(ui, sheet, "ed-dw-stitle", &tr!("data_workflow.run_workflow"));
		let branch = self
			.runs
			.as_ref()
			.and_then(|r| r.runs.first())
			.map_or("main", |r| r.branch.as_str())
			.to_owned();
		let mut fields = Vec::new();
		let row = |ui: &mut Ui<A>, label: &str, value: &str, hint: &str| {
			let r = el(ui, sheet, Tag::Label, "ed-dw-srow");
			text(ui, r, "k", label);
			let n = el(ui, r, Tag::Input, "ed-dw-in");
			ui.set_attr(n, "type", "text");
			ui.set_attr(n, "spellcheck", "false");
			ui.set_attr(n, "placeholder", hint.to_owned());
			ui.set_input_value(n, value);
			ui.on(n, EventKind::KeyDown, move |app: &mut A, ev| match ev.key {
				Some(Key::Enter) => {
					ev.prevent();
					ev.stop();
					dispatch(app, id);
				},
				Some(Key::Escape) => {
					ev.prevent();
					ev.stop();
					close_sheet(app, id);
				},
				_ => ev.stop(),
			});
			n
		};
		fields.push(row(ui, &tr!("data_workflow.branch"), &branch, "main"));
		let inputs: Vec<wf::Input> = self
			.wf
			.triggers
			.iter()
			.filter(|t| t.event == "workflow_dispatch")
			.flat_map(|t| t.inputs.clone())
			.collect();
		for input in &inputs {
			let hint = if input.options.is_empty() {
				input
					.description
					.clone()
					.unwrap_or_else(|| input.kind.clone())
			} else {
				input.options.join(" · ")
			};
			let label = if input.required {
				format!("{} *", input.name)
			} else {
				input.name.clone()
			};
			fields.push(row(ui, &label, input.default.as_deref().unwrap_or_default(), &hint));
		}
		let bar = el(ui, sheet, Tag::Div, "ed-dw-sbar");
		button(ui, bar, "ed-dw-cancel", &tr!("data_workflow.cancel"), move |app: &mut A, _| {
			close_sheet(app, id);
		});
		button(ui, bar, "ed-dw-runbtn primary", &tr!("data_workflow.run"), move |app: &mut A, _| {
			dispatch(app, id);
		});
		ui.focus(fields[0]);
		self.sheet = Some(fields);
	}
}

/// A problem as the list shows it: where, what, how bad, its fix.
type Listed = (std::ops::Range<usize>, String, Severity, Option<(String, String)>);

/// A main-column section headed `title`: the section and its head.
fn section<A: 'static>(ui: &mut Ui<A>, parent: NodeId, title: &str) -> (NodeId, NodeId) {
	let sec = el(ui, parent, Tag::Section, "ed-dw-sec");
	let head = el(ui, sec, Tag::Div, "ed-dw-shead");
	text(ui, head, "ed-dw-stitle", title);
	(sec, head)
}

/// Closes the Run workflow sheet.
fn close_sheet<A: EditorHost>(app: &mut A, id: u64) {
	with(app, id, |ui, v| {
		v.sheet = None;
		ui.clear_children(v.layer);
		ui.set_attr(v.layer, "hidden", true);
		ui.focus(v.root);
	});
}

/// Run workflow: `gh workflow run` with the sheet's branch and inputs, in a
/// pane beside, from the repository's root.
fn dispatch<A: EditorHost>(app: &mut A, id: u64) {
	let Some((cmd, root)) = with(app, id, |ui, v| {
		let fields = v.sheet.as_ref()?;
		let mut values = fields.iter().map(|&n| ui.input_value(n).trim().to_owned());
		let branch = values
			.next()
			.filter(|b| !b.is_empty())
			.unwrap_or_else(|| String::from("main"));
		let inputs: Vec<(String, String)> = v
			.wf
			.triggers
			.iter()
			.filter(|t| t.event == "workflow_dispatch")
			.flat_map(|t| t.inputs.iter().map(|i| i.name.clone()))
			.zip(values)
			.collect();
		let path = Path::new(&v.path);
		let file = path.file_name()?.to_str()?;
		let root = model::repo_root(path)?;
		Some((model::gh_command(file, &branch, &inputs), root))
	})
	.flatten() else {
		return;
	};
	close_sheet(app, id);
	tracing::debug!(command = cmd.as_str(), "workflow dispatched");
	app.run_command(id, &cmd, &root);
	app.feel(Feel::Light);
}

/// A trigger chip's click: branch filters or the cron picker.
fn trigger_click<A: EditorHost>(app: &mut A, id: u64, i: usize, invoker: NodeId) {
	let Some(edit) = with(app, id, |_, v| {
		let t = v.wf.triggers.get(i)?;
		match t.event.as_str() {
			"schedule" => Some(Edit::Cron(i)),
			"push" | "pull_request" | "pull_request_target" => Some(Edit::Branches(i)),
			_ => None,
		}
	})
	.flatten() else {
		trigger_menu(app, id, i, invoker);
		return;
	};
	with(app, id, |ui, v| {
		v.edit = Some(edit);
		v.render(ui);
	});
}

/// A trigger's menu: remove it.
fn trigger_menu<A: EditorHost>(app: &mut A, id: u64, i: usize, invoker: NodeId) {
	let Some(node) = with(app, id, |_, v| v.wf.triggers.get(i).map(|t| t.node)).flatten() else {
		return;
	};
	let items = vec![
		MenuItem::new(tr!("data_workflow.remove_trigger"))
			.danger()
			.on_click(move |app: &mut A| {
				commit(app, id, |tree, text| stencil_data::edit(tree, text, &Op::Remove { node }));
			}),
	];
	popup(app, id, invoker, items);
}

/// The menu of triggers to add.
fn add_trigger_menu<A: EditorHost>(app: &mut A, id: u64, invoker: NodeId) {
	let Some(have) = with(app, id, |_, v| {
		v.wf
			.triggers
			.iter()
			.map(|t| t.event.clone())
			.collect::<Vec<_>>()
	}) else {
		return;
	};
	let items = ["push", "pull_request", "workflow_dispatch", "release", "merge_group"]
		.into_iter()
		.filter(|e| !have.iter().any(|h| h == e))
		.map(|e| {
			MenuItem::new(e).on_click(move |app: &mut A| {
				commit(app, id, |tree, text| model::add_trigger(tree, text, e));
			})
		})
		.collect();
	popup(app, id, invoker, items);
}

/// The add-step menu: an action or a script.
fn add_step_menu<A: EditorHost>(app: &mut A, id: u64, invoker: NodeId) {
	let start = move |kind: &'static str| {
		move |app: &mut A| {
			with(app, id, |ui, v| {
				v.edit = Some(Edit::Step(kind));
				v.render(ui);
			});
		}
	};
	let items = vec![
		MenuItem::new(tr!("data_workflow.add_action")).on_click(start("uses")),
		MenuItem::new(tr!("data_workflow.add_script")).on_click(start("run")),
	];
	popup(app, id, invoker, items);
}

/// Opens `items` as a menu under `invoker`.
fn popup<A: EditorHost>(app: &mut A, id: u64, invoker: NodeId, items: Vec<MenuItem<A>>) {
	if items.is_empty() {
		return;
	}
	let rect = app.ui().rect(invoker);
	app.feel(Feel::Medium);
	app.popup(id, rect.x, rect.y + rect.h + 4.0, invoker, items);
}

/// An action version chip's menu: Update and Pin to SHA from the
/// repository's tags (asked for on first use).
fn version_menu<A: EditorHost>(app: &mut A, id: u64, action: wf::Action, invoker: NodeId) {
	let Some((tags, ask)) = with(app, id, |_, v| {
		let ask = v.asked.insert(action.repo.clone());
		(v.tags.get(&action.repo).cloned(), ask)
	}) else {
		return;
	};
	if ask && tags.is_none() && !action.repo.is_empty() {
		app.action_tags(id, &action.repo);
	}
	let mut items = Vec::new();
	if let Version::Deprecated(floor) = model::version(&action) {
		let major = tags
			.as_ref()
			.and_then(|t| model::newest_major(&t.tags))
			.unwrap_or_else(|| floor.to_owned());
		let a = action.clone();
		items.push(
			MenuItem::new(tr!("data_workflow.update_to", version = major.as_str()))
				.on_click(move |app: &mut A| retarget(app, id, &a, &major, None)),
		);
	}
	match tags.as_ref().and_then(|t| t.tags.first().cloned()) {
		Some((tag, sha)) => {
			if tag != action.at {
				let (a, t) = (action.clone(), tag.clone());
				items.push(
					MenuItem::new(tr!("data_workflow.update_to", version = tag.as_str()))
						.on_click(move |app: &mut A| retarget(app, id, &a, &t, None)),
				);
			}
			if sha != action.at {
				let a = action.clone();
				items.push(
					MenuItem::new(tr!("data_workflow.pin", version = tag.as_str()))
						.detail(sha[..7.min(sha.len())].to_owned())
						.on_click(move |app: &mut A| retarget(app, id, &a, &sha, Some(&tag))),
				);
			}
		},
		None if !action.repo.is_empty() => {
			items.push(MenuItem::new(tr!("data_workflow.looking_up")).disabled(true));
		},
		None => {},
	}
	if !action.repo.is_empty() {
		let url = format!("https://github.com/{}/releases", action.repo);
		items.push(MenuItem::separator());
		items.push(
			MenuItem::new(tr!("data_workflow.releases"))
				.on_click(move |app: &mut A| app.open_url(&url)),
		);
	}
	popup(app, id, invoker, items);
}

/// Points `action` at `at` (with a version comment).
fn retarget<A: EditorHost>(
	app: &mut A,
	id: u64,
	action: &wf::Action,
	at: &str,
	comment: Option<&str>,
) {
	let action = action.clone();
	commit(app, id, |tree, text| Ok(model::retarget(tree, text, &action, at, comment)));
}

/// The form's keys.
fn key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(k) = ev.key else { return };
	let mods = ev.mods;
	let handled = match k.lowercase() {
		Key::Up | Key::Down if mods.primary => reorder(app, id, k == Key::Up),
		Key::Up | Key::Down => {
			with(app, id, |ui, v| v.step_sel(ui, if k == Key::Up { -1 } else { 1 })).is_some()
		},
		Key::Right | Key::Enter if !mods.primary => with(app, id, |ui, v| v.enter(ui)).is_some(),
		Key::Left | Key::Escape => with(app, id, |ui, v| {
			if v.area == Area::Steps {
				v.area = Area::Jobs;
				v.step = None;
				v.render(ui);
				true
			} else {
				false
			}
		})
		.unwrap_or(false),
		Key::Backspace | Key::Delete if mods.primary => remove_selected(app, id),
		Key::Char('n') if mods.primary => with(app, id, |ui, v| {
			v.edit = Some(Edit::Step("run"));
			v.render(ui);
		})
		.is_some(),
		_ => false,
	};
	if handled {
		ev.prevent();
		ev.stop();
		app.feel(Feel::Selection);
	}
}

impl WorkflowView {
	/// Moves the selection by `by` in the area with the keyboard.
	fn step_sel<A: EditorHost>(&mut self, ui: &mut Ui<A>, by: isize) {
		match self.area {
			Area::Jobs => {
				let order = self.order();
				if order.is_empty() {
					return;
				}
				let at = self
					.job
					.as_ref()
					.and_then(|j| order.iter().position(|&i| self.wf.jobs[i].id == *j));
				let next =
					at.map_or(0, |a| (a as isize + by).clamp(0, order.len() as isize - 1) as usize);
				self.job = Some(self.wf.jobs[order[next]].id.clone());
				self.leg = None;
			},
			Area::Steps => {
				let n = self.current_job().map_or(0, |j| j.steps.len());
				if n == 0 {
					return;
				}
				let next = self
					.step
					.map_or(0, |s| (s as isize + by).clamp(0, n as isize - 1) as usize);
				self.step = Some(next);
			},
		}
		self.render(ui);
	}

	/// ⏎/→: into the steps, or a step opens (or closes).
	fn enter<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		match (self.area, self.step, self.job.clone()) {
			(Area::Jobs, _, Some(_)) => {
				self.area = Area::Steps;
				self.step = Some(0);
			},
			(Area::Steps, Some(i), Some(job)) => {
				let key = (job, i);
				if !self.toggled.remove(&key) {
					self.toggled.insert(key);
				}
			},
			_ => return,
		}
		self.render(ui);
	}
}

/// ⌘↑/⌘↓: moves the selected step (or job) up or down.
fn reorder<A: EditorHost>(app: &mut A, id: u64, up: bool) -> bool {
	let Some((node, index, follow)) = with(app, id, |_, v| {
		let job = v.current_job()?;
		if let (Area::Steps, Some(i)) = (v.area, v.step) {
			let to = if up {
				i.checked_sub(1)?
			} else {
				(i + 1 < job.steps.len()).then_some(i + 1)?
			};
			// Move counts the index before the move.
			Some((job.steps[i].node, if up { to } else { to + 1 }, Some(to)))
		} else {
			let i = v.wf.jobs.iter().position(|j| j.id == job.id)?;
			let to = if up {
				i.checked_sub(1)?
			} else {
				(i + 1 < v.wf.jobs.len()).then_some(i + 1)?
			};
			Some((job.node, if up { to } else { to + 1 }, None))
		}
	})
	.flatten() else {
		return false;
	};
	let moved =
		commit(app, id, |tree, text| stencil_data::edit(tree, text, &Op::Move { node, index }));
	if moved && let Some(to) = follow {
		with(app, id, |_, v| v.step = Some(to));
	}
	moved
}

/// ⌘⌫: removes the selected step (or job).
fn remove_selected<A: EditorHost>(app: &mut A, id: u64) -> bool {
	let Some(node) = with(app, id, |_, v| v.selected()).flatten() else {
		return false;
	};
	let removed = commit(app, id, |tree, text| stencil_data::edit(tree, text, &Op::Remove { node }));
	if removed {
		with(app, id, |_, v| v.step = None);
	}
	removed
}

/// Keys of the inline editor: ⏎ writes, Esc cancels.
fn field_key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	match ev.key {
		Some(Key::Enter) => {
			ev.prevent();
			submit(app, id);
		},
		Some(Key::Escape) => {
			ev.prevent();
			with(app, id, |ui, v| {
				v.edit = None;
				v.render(ui);
				ui.focus(v.root);
			});
		},
		_ => {},
	}
	ev.stop();
}

/// Writes the inline editor's text.
fn submit<A: EditorHost>(app: &mut A, id: u64) {
	let Some((edit, value, trigger, job)) = with(app, id, |ui, v| {
		let edit = v.edit.clone()?;
		let value = v.input_text(ui)?.trim().to_owned();
		let trigger = match &edit {
			Edit::Branches(i) | Edit::Cron(i) => v.wf.triggers.get(*i).cloned(),
			_ => None,
		};
		Some((edit, value, trigger, v.current_job().cloned()))
	})
	.flatten() else {
		return;
	};
	let done = match (&edit, trigger, job) {
		(Edit::Branches(_), Some(t), _) => {
			let branches = model::parse_branches(&value);
			commit(app, id, |tree, text| model::set_branches(tree, text, &t, &branches))
		},
		(Edit::Cron(_), Some(t), _) => {
			wf::cron_words(&value).is_some()
				&& commit(app, id, |tree, text| model::set_cron(tree, text, &t, &value))
		},
		(Edit::Step(kind), _, Some(job)) if !value.is_empty() => {
			commit(app, id, |tree, text| model::add_step(tree, text, &job, kind, &value))
		},
		(Edit::Job, ..) if !value.is_empty() => {
			commit(app, id, |tree, text| model::add_job(tree, text, &value))
		},
		_ => false,
	};
	with(app, id, |ui, v| {
		if done && edit == Edit::Job {
			v.job = Some(value.clone());
		}
		v.edit = None;
		v.render(ui);
		ui.focus(v.root);
	});
	if !done {
		tracing::debug!(?edit, "workflow edit not written");
	}
}
