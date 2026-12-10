//! An ignore or attributes file as its rules: what each matches in the
//! worktree, why a path is ignored, which attributes it gets.
//!
//! DOM: `.ed-dr`, two panes. The left (`.ed-dr-main`) holds the "check a
//! path" field (ignore files; attributes files keep it atop the right pane)
//! with its verdict line, the filter, the rule rows (`.ed-dr-list`: section
//! titles, line numbers, pattern tokens, attribute chips, the census facts
//! or a lint on the right), the "Add a pattern…" field and the suggestions
//! (untracked paths to ignore, templates, large files to store in Git LFS).
//! The right (`.ed-dr-side`) explains the selection: an ignore rule's
//! largest matches and the rules files in effect; a path's resolved
//! attributes, its LFS state and the selected rule's attributes.
//!
//! The worktree facts are the host's ([`crate::data::Feed::Rules`],
//! [`crate::data::Feed::Verdict`]); edits are [`stencil_data::rules::RuleOp`]s
//! applied with [`crate::host::apply_edit`].

mod handlers;
pub mod model;

use std::path::Path;

use stencil_data::{
	rules::{Facts, Flavor, Lint, Rule, Rules, State, Verdict},
	schema::Severity,
};
use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_thread::Wake;
use stencil_ui::{Component, NodeId, ScrollBlock, Tag, Ui, ui};

use self::model::{Fact, Row, Tok};
use super::Show;
use crate::{EditorHost, human_size};

/// An inline edit of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Edit {
	/// Rule `i`'s pattern.
	Pattern(usize),
	/// A new rule before rule `i` (the count appends).
	Insert(usize),
	/// The comment above rule `i`.
	Comment(usize),
	/// The value of attribute `name` of rule `i`.
	AttrValue(usize, String),
	/// A new attribute (`name`, `-name`, `name=value`) on rule `i`.
	AttrNew(usize),
}

/// A rules file's view (see the module docs).
pub struct RulesView {
	id:        u64,
	root:      NodeId,
	main:      NodeId,
	/// The "check a path" field and its input.
	check:     NodeId,
	check_in:  NodeId,
	verdict:   NodeId,
	find:      NodeId,
	find_in:   NodeId,
	list:      NodeId,
	add_in:    NodeId,
	status:    NodeId,
	foot:      NodeId,
	/// The right pane's top (the attributes flavor's check field) and its
	/// content.
	side_top:  NodeId,
	pane:      NodeId,
	flavor:    Flavor,
	path:      String,
	version:   Option<u64>,
	text:      String,
	rules:     Option<Rules>,
	lints:     Vec<Lint>,
	facts:     Option<Facts>,
	verdict_v: Option<Verdict>,
	rows:      Vec<Row>,
	/// Rule rows shown, with their elements.
	row_els:   Vec<(usize, NodeId)>,
	sel:       Option<usize>,
	/// The rule to select once the next version shows (after an edit).
	pending:   Option<usize>,
	query:     String,
	editing:   Option<(Edit, NodeId)>,
	/// The selected LFS rule lists its four attributes.
	show_quad: bool,
	read_only: bool,
}

impl RulesView {
	/// Mounts block `id`'s rules view under `parent`.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, waker: &Wake) -> Self {
		let _ = waker;
		let r = ui!(ui, parent =>
			<div class="ed-dr" tabindex="0" role="region" aria-label={tr!("data_rules.region")}>
				<div ref=main class="ed-dr-main">
					<div ref=top class="ed-dr-top">
						<label ref=check class="ed-dr-check">
							<i:search/>
							<input ref=check_in class="ed-dr-check-in" type="text" autocomplete="off" spellcheck="false"
								aria-label={tr!("data_rules.check_label")}/>
							<span class="ed-dr-check-h">{tr!("data_rules.check_hint")}</span>
						</label>
						<div ref=verdict class="ed-dr-verdict" hidden/>
					</div>
					<div ref=find class="ed-dr-find" hidden>
						<i:funnel/>
						<input ref=find_in class="ed-dr-find-in" type="search" autocomplete="off" spellcheck="false"
							placeholder={tr!("data_rules.filter")} aria-label={tr!("data_rules.filter")}/>
					</div>
					<div ref=list class="ed-dr-list" role="listbox" aria-label={tr!("data_rules.region")}/>
					<label ref=add class="ed-dr-add">
						<i:plus/>
						<input ref=add_in class="ed-dr-add-in" type="text" autocomplete="off" spellcheck="false"
							placeholder={tr!("data_rules.add_pattern")} aria-label={tr!("data_rules.add_pattern")}/>
					</label>
					<div ref=status class="ed-dr-status" hidden/>
					<div ref=foot class="ed-dr-foot"/>
				</div>
				<div ref=side class="ed-dr-side">
					<div ref=side_top class="ed-dr-side-top"/>
					<div ref=pane class="ed-dr-pane"/>
				</div>
			</div>
		);
		let _ = (r.top, r.side, r.add);
		handlers::wire(ui, id, &handlers::Nodes {
			root:     r.root,
			list:     r.list,
			check_in: r.check_in,
			verdict:  r.verdict,
			find_in:  r.find_in,
			add_in:   r.add_in,
			foot:     r.foot,
			pane:     r.pane,
		});
		Self {
			id,
			root: r.root,
			main: r.main,
			check: r.check,
			check_in: r.check_in,
			verdict: r.verdict,
			find: r.find,
			find_in: r.find_in,
			list: r.list,
			add_in: r.add_in,
			status: r.status,
			foot: r.foot,
			side_top: r.side_top,
			pane: r.pane,
			flavor: Flavor::Ignore,
			path: String::new(),
			version: None,
			text: String::new(),
			rules: None,
			lints: Vec::new(),
			facts: None,
			verdict_v: None,
			rows: Vec::new(),
			row_els: Vec::new(),
			sel: None,
			pending: None,
			query: String::new(),
			editing: None,
			show_quad: false,
			read_only: false,
		}
	}

	/// The root element.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Shows the rules `text` at document `version` (its flavor by
	/// `show.path`); cheap when `version` is the one shown.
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
		let _span = tracing::debug_span!("rules_show", bytes = text.len()).entered();
		if self.path != show.path {
			show.path.clone_into(&mut self.path);
			self.flavor = Flavor::from_path(Path::new(show.path)).unwrap_or(Flavor::Ignore);
			self.facts = None;
			self.verdict_v = None;
			self.sel = None;
			// Attributes files check a path atop the right pane.
			if model::has_attrs(self.flavor) {
				ui.append(self.side_top, self.check);
			} else if let Some(&top) = ui.children(self.main).first()
				&& ui.parent(self.check) != Some(top)
			{
				let first = ui.children(top).first().copied();
				ui.insert_before(top, self.check, first);
			}
			ui.toggle_class(self.root, "attrs", model::has_attrs(self.flavor));
		}
		self.version = Some(version);
		text.clone_into(&mut self.text);
		let rules = stencil_data::rules::parse(text, self.flavor);
		self.lints = stencil_data::rules::lint(&rules);
		let n = rules.rules.len();
		self.rules = Some(rules);
		self.editing = None;
		self.sel = self
			.pending
			.take()
			.or(self.sel)
			.map(|s| s.min(n.saturating_sub(1)))
			.or_else(|| (n > 0).then_some(0))
			.filter(|&s| s < n);
		self.render(ui);
	}

	/// Whether nothing may be edited.
	pub(crate) fn set_read_only<A: EditorHost>(&mut self, ui: &mut Ui<A>, read_only: bool) {
		self.read_only = read_only;
		ui.toggle_class(self.root, "ro", read_only);
	}

	/// Applies a census or a verdict the host pushed.
	pub fn feed<A: EditorHost>(&mut self, ui: &mut Ui<A>, feed: &super::Feed) {
		match feed {
			super::Feed::Rules(facts) => {
				if self
					.facts
					.as_ref()
					.is_some_and(|f| f.generation > facts.generation)
				{
					return;
				}
				self.facts = Some(facts.clone());
				if self.rules.is_some() {
					self.render(ui);
				}
			},
			super::Feed::Verdict(v) => {
				self.verdict_v = Some(v.clone());
				self.render_verdict(ui);
				self.render_pane(ui);
			},
			super::Feed::Runs(_) | super::Feed::Tags(_) => {},
		}
	}

	/// Gives the view the keyboard.
	pub fn focus<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.focus(self.root);
	}

	/// The selected rule's pattern: the toolbar's crumb.
	pub fn crumbs(&self) -> Vec<String> {
		self
			.selected()
			.map_or_default(|r| vec![self.written(r).to_owned()])
	}

	/// The selected rule's byte offset in the text (⌘E to Source).
	pub fn offset(&self) -> Option<usize> {
		self.selected().map(|r| r.span.start)
	}

	/// Selects the rule on the line holding byte `offset` (⌘E from Source).
	pub fn reveal<A: EditorHost>(&mut self, ui: &mut Ui<A>, offset: usize) {
		let at = self.rules.as_ref().and_then(|r| model::rule_at(r, offset));
		self.select(ui, at, true);
	}

	/// Gives the "check a path" field the keyboard (⌘L in Rules mode).
	pub fn focus_check<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.focus(self.check_in);
		ui.select_input(self.check_in);
	}

	/// Opens the rule filter (⌘F).
	pub fn open_find<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		ui.remove_attr(self.find, "hidden");
		ui.focus(self.find_in);
		ui.select_input(self.find_in);
	}

	/// The selected rule.
	fn selected(&self) -> Option<&Rule> {
		self.rules.as_ref()?.rules.get(self.sel?)
	}

	/// Rule `r`'s pattern as written.
	fn written<'a>(&'a self, r: &'a Rule) -> &'a str {
		self.text.get(r.pattern_span.clone()).unwrap_or(&r.pattern)
	}

	/// The census, when it measured this text's rules.
	fn facts(&self) -> Option<&Facts> {
		let n = self.rules.as_ref()?.rules.len();
		self.facts.as_ref().filter(|f| f.rules.len() == n)
	}

	/// Shows an edit's error under the list (`None` clears it).
	fn set_status<A: EditorHost>(&self, ui: &mut Ui<A>, status: Option<&str>) {
		ui.set_attr(self.status, "hidden", status.is_none());
		ui.set_text(self.status, status.unwrap_or(""));
	}

	/// Rebuilds the rows, the verdict, the foot and the pane.
	fn render<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		self.render_rows(ui);
		self.render_verdict(ui);
		self.render_foot(ui);
		self.render_pane(ui);
	}

	/// The rule rows and section titles.
	fn render_rows<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		ui.clear_children(self.list);
		self.row_els.clear();
		let Some(rules) = &self.rules else {
			return;
		};
		self.rows = model::rows(rules, &self.text, &self.query);
		let facts = self.facts().map(|f| f.rules.clone());
		let attrs = model::has_attrs(self.flavor);
		for &row in &self.rows.clone() {
			match row {
				Row::Section(s) => {
					let title = rules.sections.get(s).map_or("", |s| s.title.as_str());
					let el = div(ui, self.list, "ed-dr-sec");
					let m = span(ui, el, "m");
					ui.set_text(m, "#");
					let t = span(ui, el, "t");
					ui.set_text(t, title);
				},
				Row::Rule(i) => {
					let rule = &rules.rules[i];
					let el = div(ui, self.list, "ed-dr-row");
					self.row_els.push((i, el));
					ui.set_attr(el, "role", "option");
					ui.set_attr(el, "data-rule", i as f64);
					ui.toggle_class(el, "on", self.sel == Some(i));
					ui.set_attr(el, "aria-selected", if self.sel == Some(i) { "true" } else { "false" });
					let n = span(ui, el, "ed-dr-n");
					ui.set_text(n, &rule.line.to_string());
					let p = span(ui, el, "ed-dr-p");
					let written = self
						.text
						.get(rule.pattern_span.clone())
						.unwrap_or(&rule.pattern);
					let lint = self.lints.iter().find(|l| l.rule == i);
					// A lint not about one of the rule's attributes is about its
					// pattern (a re-include's span is the excluding rule's, which
					// its fix rewrites).
					let on_pattern = lint.is_some_and(|l| {
						!rule
							.attrs
							.iter()
							.any(|a| l.span.start < a.span.end && a.span.start < l.span.end)
					});
					ui.toggle_class(p, "bad", on_pattern);
					for (r, tok) in model::tokens(written) {
						let class = match tok {
							Tok::Neg => "neg",
							Tok::Glob => "glob",
							Tok::Slash => "sl",
							Tok::Text => "",
						};
						let s = span(ui, p, class);
						ui.set_text(s, &written[r]);
					}
					if attrs {
						let a = span(ui, el, "ed-dr-a");
						self.chips(ui, a, i, rule, lint, false);
					}
					let f = span(ui, el, "ed-dr-f");
					self.fact_into(ui, f, i, rule, facts.as_ref().and_then(|v| v.get(i)), lint);
				},
			}
		}
		if self.rows.is_empty() {
			let e = div(ui, self.list, "ed-dr-empty");
			ui.set_text(
				e,
				&if self.query.is_empty() {
					tr!("data_rules.empty")
				} else {
					tr!("data_rules.no_hits")
				},
			);
		}
		if let Some(sel) = self.sel
			&& let Some(&(_, el)) = self.row_els.iter().find(|(i, _)| *i == sel)
		{
			ui.scroll_into_view(el, ScrollBlock::Nearest);
		}
	}

	/// A rule's attribute chips (`detail`: the right pane's editable ones).
	fn chips<A: EditorHost>(
		&self,
		ui: &mut Ui<A>,
		parent: NodeId,
		i: usize,
		rule: &Rule,
		lint: Option<&Lint>,
		detail: bool,
	) {
		let lfs = stencil_data::rules::is_lfs(rule);
		if lfs && !(detail && self.show_quad) {
			let c = span(ui, parent, "chip lfs");
			Component::<A>::mount(Icon::Database, ui, c);
			let t = span(ui, c, "");
			ui.set_text(t, &tr!("data_rules.lfs_chip"));
		}
		for (k, a) in rule.attrs.iter().enumerate() {
			if lfs
				&& !(detail && self.show_quad)
				&& matches!(a.name.as_str(), "filter" | "diff" | "merge" | "text")
			{
				continue;
			}
			let bad = lint.is_some_and(|l| l.span.start < a.span.end && a.span.start < l.span.end);
			let c = span(ui, parent, if bad { "chip bad" } else { "chip" });
			if detail {
				ui.set_attr(c, "data-act", "attr");
				ui.set_attr(c, "data-n", k as f64);
				ui.set_attr(c, "data-rule", i as f64);
			}
			match &a.state {
				State::Set => ui.set_text(c, &a.name),
				State::Unset => {
					let m = span(ui, c, "dim");
					ui.set_text(m, "-");
					ui.append_text(c, &a.name);
				},
				State::Unspecified => {
					let m = span(ui, c, "dim");
					ui.set_text(m, "!");
					ui.append_text(c, &a.name);
				},
				State::Value(v) => {
					let m = span(ui, c, "dim");
					ui.set_text(m, &format!("{}=", a.name));
					ui.append_text(c, v);
				},
			}
		}
	}

	/// A rule's right column: a lint, the tracked files, or what it matches.
	fn fact_into<A: EditorHost>(
		&self,
		ui: &mut Ui<A>,
		f: NodeId,
		i: usize,
		rule: &Rule,
		facts: Option<&stencil_data::rules::RuleFacts>,
		lint: Option<&Lint>,
	) {
		if let Some(l) = lint {
			let attr_fix = model::has_attrs(self.flavor) && l.fix.is_some();
			if attr_fix {
				let t = span(ui, f, "lintw");
				ui.set_text(
					t,
					&l.fix
						.as_ref()
						.map_or_else(String::new, |(_, label)| label.clone()),
				);
				ui.set_attr(t, "title", l.message.clone());
			} else {
				let c = span(
					ui,
					f,
					if l.severity == Severity::Error {
						"lint"
					} else {
						"lint warn"
					},
				);
				ui.set_text(c, &l.message);
			}
			if l.fix.is_some() {
				let k = span(ui, f, "fixk");
				ui.set_attr(k, "data-act", "fix");
				ui.set_attr(k, "data-rule", i as f64);
				ui.set_text(k, &tr!("data_rules.fixes"));
			}
			return;
		}
		if let Some(facts) = facts
			&& !facts.tracked.is_empty()
			&& !rule.negated
			&& !model::has_attrs(self.flavor)
		{
			let c = span(ui, f, "tracked");
			ui.set_text(c, &tr!("data_rules.tracked", count = facts.tracked.len()));
			ui.set_attr(c, "title", facts.tracked.join("\n"));
			let u = span(ui, f, "act");
			ui.set_attr(u, "data-act", "untrack");
			ui.set_attr(u, "data-rule", i as f64);
			ui.set_attr(u, "role", "button");
			ui.set_text(u, &tr!("data_rules.untrack"));
			return;
		}
		let (text, class) = match model::fact(rule, facts) {
			Fact::Unknown => return,
			Fact::NoMatches => (tr!("data_rules.no_matches").into_owned(), "none"),
			Fact::Keeps(n) => (tr!("data_rules.keeps", count = n), "keeps"),
			Fact::KeepsFolders(n) => (tr!("data_rules.keeps_folders", count = n), "keeps"),
			Fact::Count { folders, files, bytes, partial, all } => {
				(count_text(folders, files, bytes, partial, all, false), "")
			},
		};
		let s = span(ui, f, class);
		ui.set_text(s, &text);
	}

	/// The verdict line under the check field (ignore files).
	fn render_verdict<A: EditorHost>(&self, ui: &mut Ui<A>) {
		let el = self.verdict;
		ui.clear_children(el);
		let shown = !model::has_attrs(self.flavor)
			&& self
				.verdict_v
				.as_ref()
				.is_some_and(|v| !v.path.is_empty() && v.path == ui.input_value(self.check_in));
		ui.set_attr(el, "hidden", !shown);
		let Some(v) = self.verdict_v.as_ref().filter(|_| shown) else {
			return;
		};
		if let Some(d) = &v.ignore {
			ui.toggle_class(el, "kept", d.negated);
			Component::<A>::mount(if d.negated { Icon::Eye } else { Icon::EyeOff }, ui, el);
			let t = span(ui, el, "vt");
			ui.set_text(
				t,
				&if d.negated {
					tr!("data_rules.verdict_kept")
				} else {
					tr!("data_rules.verdict_ignored")
				},
			);
			let code = span(ui, el, "code");
			ui.set_attr(code, "data-act", "decider");
			ui.set_text(code, &d.pattern);
			let w = span(ui, el, "where");
			let line = match &d.source {
				None => tr!("data_rules.line_here", line = d.line),
				Some(file) => tr!("data_rules.line_other", line = d.line, file = file.as_str()),
			};
			ui.set_text(w, &format!("· {line}"));
			if d.source.is_some() {
				ui.set_attr(w, "data-act", "decider");
				ui.add_class(w, "link");
			}
		} else {
			ui.remove_class(el, "kept");
			Component::<A>::mount(Icon::Eye, ui, el);
			let t = span(ui, el, "vt");
			ui.set_text(t, &tr!("data_rules.verdict_none"));
		}
		if !v.exists {
			let m = span(ui, el, "where");
			ui.set_text(m, &format!("· {}", tr!("data_rules.missing")));
		}
	}

	/// The suggestions under the list: untracked paths and templates
	/// (ignore files), large files outside Git LFS (attributes files).
	fn render_foot<A: EditorHost>(&self, ui: &mut Ui<A>) {
		let foot = self.foot;
		ui.clear_children(foot);
		if self.read_only {
			return;
		}
		if model::has_attrs(self.flavor) {
			let Some(facts) = self.facts().filter(|f| !f.large.is_empty()) else {
				return;
			};
			let card = div(ui, foot, "ed-dr-large");
			Component::<A>::mount(Icon::Warn, ui, card);
			let body = div(ui, card, "b");
			let files: u64 = facts.large.iter().map(|l| l.files).sum();
			let t = div(ui, body, "t");
			ui.set_text(t, &tr!("data_rules.large_title", count = files));
			let d = div(ui, body, "d");
			for (k, l) in facts.large.iter().enumerate() {
				if k > 0 {
					ui.append_text(d, " · ");
				}
				let c = span(ui, d, "code");
				ui.set_text(c, &l.pattern);
				ui.append_text(
					d,
					&format!(" {} · {}", tr!("data_rules.files", count = l.files), human_size(l.bytes)),
				);
			}
			let b = ui.create(Tag::Button);
			ui.set_attr(b, "type", "button");
			ui.add_class(b, "btn");
			ui.set_attr(b, "data-act", "track");
			ui.set_text(b, &tr!(model::track_label(facts.large.len())));
			ui.append(card, b);
			return;
		}
		let row = div(ui, foot, "ed-dr-sugg");
		let suggestions = self.facts().map_or_default(|f| f.untracked.clone());
		if !suggestions.is_empty() {
			let l = span(ui, row, "l");
			ui.set_text(l, &tr!("data_rules.untracked"));
			for (k, s) in suggestions.iter().take(3).enumerate() {
				let c = span(ui, row, "chip sugg");
				ui.set_attr(c, "data-act", "suggest");
				ui.set_attr(c, "data-n", k as f64);
				ui.set_attr(c, "title", tr!("data_rules.suggest_tip", pattern = s.pattern.as_str()));
				let p = span(ui, c, "code");
				ui.set_text(p, &s.pattern);
				if s.count > 1 {
					let n = span(ui, c, "n");
					ui.set_text(n, &s.count.to_string());
				}
			}
		}
		let t = span(ui, row, "chip tmpl");
		ui.set_attr(t, "data-act", "template");
		Component::<A>::mount(Icon::Plus, ui, t);
		let s = span(ui, t, "");
		ui.set_text(s, &tr!("data_rules.add_template"));
	}

	/// The right pane for the selection and the checked path.
	fn render_pane<A: EditorHost>(&self, ui: &mut Ui<A>) {
		let pane = self.pane;
		ui.clear_children(pane);
		if model::has_attrs(self.flavor) {
			self.pane_attrs(ui, pane);
		} else {
			self.pane_ignore(ui, pane);
		}
	}

	/// Ignore files: the selected rule's matches, the rules files in effect.
	fn pane_ignore<A: EditorHost>(&self, ui: &mut Ui<A>, pane: NodeId) {
		let sec = div(ui, pane, "ed-dr-sect");
		if let Some(rule) = self.selected() {
			let head = div(ui, sec, "ed-dr-h");
			let p = span(ui, head, "code big");
			ui.set_text(p, self.written(rule));
			let l = span(ui, head, "meta");
			ui.set_text(l, &tr!("data_rules.line", line = rule.line));
			let facts = self
				.facts()
				.and_then(|f| f.rules.get(self.sel.unwrap_or_default()));
			// Tracked files an ignore rule can't reach until untracked.
			if let Some(f) = facts.filter(|f| !f.tracked.is_empty() && !rule.negated) {
				let n = div(ui, sec, "ed-dr-note warn");
				ui.set_text(n, &tr!("data_rules.tracked_note", count = f.tracked.len()));
				let list = div(ui, sec, "ed-dr-top");
				for path in f.tracked.iter().take(8) {
					let r = div(ui, list, "ed-dr-m");
					Component::<A>::mount(Icon::File, ui, r);
					let p = span(ui, r, "nm code");
					ui.set_text(p, path);
					ui.set_attr(p, "title", path.clone());
				}
			}
			match facts {
				Some(f) if f.files > 0 || f.folders > 0 => {
					let s = div(ui, sec, "ed-dr-sum");
					ui.set_text(s, &count_text(f.folders, f.files, f.bytes, f.partial, false, true));
					let max = f.top.iter().map(|t| t.1).max().unwrap_or(0);
					let list = div(ui, sec, "ed-dr-top");
					for (path, bytes, folder) in &f.top {
						let r = div(ui, list, "ed-dr-m");
						Component::<A>::mount(if *folder { Icon::Folder } else { Icon::File }, ui, r);
						let n = span(ui, r, "nm");
						ui.set_text(n, path);
						ui.set_attr(n, "title", path.clone());
						let bar = span(ui, r, "bar");
						let fill = span(ui, bar, "fill");
						ui.style(fill).var("--f", model::bar(*bytes, max));
						let sz = span(ui, r, "sz");
						ui.set_text(sz, &human_size(*bytes));
					}
					let more = f.files + f.folders;
					if more > f.top.len() as u64 && !f.top.is_empty() {
						let m = div(ui, list, "ed-dr-more");
						ui.set_text(m, &tr!("data_rules.more", count = more - f.top.len() as u64));
					}
				},
				Some(f) if f.tracked.is_empty() || rule.negated => {
					let s = div(ui, sec, "ed-dr-sum");
					ui.set_text(s, &tr!("data_rules.no_matches"));
				},
				None if self.facts.is_none() => {
					let s = div(ui, sec, "ed-dr-sum");
					ui.set_text(s, &tr!("data_rules.counting"));
				},
				Some(_) | None => {},
			}
		} else {
			let s = div(ui, sec, "ed-dr-sum");
			ui.set_text(s, &tr!("data_rules.no_selection"));
		}
		let Some(facts) = &self.facts else {
			return;
		};
		let sec = div(ui, pane, "ed-dr-sect");
		if facts.standalone {
			let h = div(ui, sec, "ed-dr-title");
			ui.set_text(h, &tr!("data_rules.standalone_title"));
			let s = div(ui, sec, "ed-dr-note");
			ui.set_text(s, &tr!("data_rules.standalone"));
			return;
		}
		if facts.sources.is_empty() {
			return;
		}
		let h = div(ui, sec, "ed-dr-title");
		ui.set_text(h, &tr!("data_rules.rules_here"));
		for (k, s) in facts.sources.iter().enumerate() {
			let r = div(ui, sec, "ed-dr-src");
			if !s.this {
				ui.set_attr(r, "data-act", "source");
				ui.set_attr(r, "data-n", k as f64);
				ui.set_attr(r, "title", s.path.clone());
			}
			let l = span(ui, r, "code");
			ui.set_text(l, &s.label);
			let m = span(ui, r, "meta");
			let count = tr!("data_rules.rule_count", count = s.rules);
			let meta = if s.this {
				format!("{} · {count}", tr!("data_rules.this_file"))
			} else if s.global {
				format!("{} · {count}", tr!("data_rules.global"))
			} else {
				count
			};
			ui.set_text(m, &meta);
		}
		let n = div(ui, sec, "ed-dr-note");
		ui.set_text(n, &tr!("data_rules.strongest"));
	}

	/// Attributes files: the checked path's attributes, its LFS state, the
	/// selected rule's attributes.
	fn pane_attrs<A: EditorHost>(&self, ui: &mut Ui<A>, pane: NodeId) {
		let sec = div(ui, pane, "ed-dr-sect");
		let h = div(ui, sec, "ed-dr-title");
		ui.set_text(h, &tr!("data_rules.attrs_title"));
		let v = self
			.verdict_v
			.as_ref()
			.filter(|v| !v.path.is_empty() && v.path == ui.input_value(self.check_in));
		match v {
			Some(v) if v.attrs.is_empty() => {
				let n = div(ui, sec, "ed-dr-note");
				ui.set_text(n, &tr!("data_rules.attrs_none"));
			},
			Some(v) => {
				let grid = div(ui, sec, "ed-dr-attrs");
				for a in &v.attrs {
					let r = div(
						ui,
						grid,
						if a.no_effect {
							"ed-dr-at dim"
						} else {
							"ed-dr-at"
						},
					);
					let n = span(ui, r, "code an");
					ui.set_text(n, &a.name);
					let val = span(ui, r, "code av");
					ui.set_text(val, &state_text(&a.state));
					let w = span(ui, r, "meta");
					let line = match (&a.source, a.overrides) {
						(None, Some(over)) => tr!("data_rules.over", line = a.line, over = over),
						(None, None) => tr!("data_rules.line", line = a.line),
						(Some(src), _) => format!("{src}:{}", a.line),
					};
					ui.set_text(w, &line);
					if a.no_effect {
						let ne = div(ui, grid, "ed-dr-ne");
						let why = if a.name == "eol" {
							tr!("data_rules.no_effect_eol")
						} else {
							tr!("data_rules.no_effect")
						};
						ui.set_text(ne, &why);
					}
				}
			},
			None => {
				let n = div(ui, sec, "ed-dr-note");
				ui.set_text(n, &tr!("data_rules.attrs_hint"));
			},
		}
		// LFS state.
		let sec = div(ui, pane, "ed-dr-sect");
		if let Some(v) = v {
			let r = div(
				ui,
				sec,
				if v.pointer {
					"ed-dr-ok"
				} else {
					"ed-dr-ok off"
				},
			);
			Component::<A>::mount(if v.pointer { Icon::Check } else { Icon::X }, ui, r);
			let t = span(ui, r, "");
			ui.set_text(
				t,
				&if v.pointer {
					tr!("data_rules.pointer")
				} else {
					tr!("data_rules.not_pointer")
				},
			);
		}
		if let Some(facts) = &self.facts {
			let r = div(
				ui,
				sec,
				if facts.lfs {
					"ed-dr-ok"
				} else {
					"ed-dr-ok off"
				},
			);
			Component::<A>::mount(if facts.lfs { Icon::Check } else { Icon::X }, ui, r);
			let t = span(ui, r, "");
			if facts.lfs {
				let (files, bytes) = self
					.rules
					.as_ref()
					.zip(self.facts())
					.map_or((0, 0), |(r, f)| {
						model::lfs_totals(r, &f.rules, &stencil_data::rules::is_lfs)
					});
				ui.set_text(
					t,
					&tr!(
						"data_rules.lfs_installed",
						files = tr!("data_rules.files", count = files),
						size = human_size(bytes)
					),
				);
			} else {
				ui.set_text(t, &tr!("data_rules.lfs_missing"));
			}
		}
		// The selected rule.
		let Some(rule) = self.selected() else {
			return;
		};
		let i = self.sel.unwrap_or_default();
		let sec = div(ui, pane, "ed-dr-sect");
		let head = div(ui, sec, "ed-dr-h");
		let l = span(ui, head, "ed-dr-title");
		ui.set_text(l, &tr!("data_rules.rule_line", line = rule.line));
		let p = span(ui, head, "code meta");
		ui.set_text(p, self.written(rule));
		let lfs = stencil_data::rules::is_lfs(rule);
		let sw = div(ui, sec, "ed-dr-switch");
		let label = span(ui, sw, "l");
		ui.set_text(label, &tr!("data_rules.store_lfs"));
		let toggle = span(ui, sw, if lfs { "sw on" } else { "sw" });
		ui.set_attr(toggle, "role", "switch");
		ui.set_attr(toggle, "aria-checked", if lfs { "true" } else { "false" });
		ui.set_attr(toggle, "data-act", "lfs");
		span(ui, toggle, "knob");
		let files = self
			.facts()
			.and_then(|f| f.rules.get(i))
			.map_or(0, |f| f.files);
		let pattern = self.written(rule).to_owned();
		let what = div(ui, sec, "ed-dr-note");
		ui.set_text(
			what,
			&if lfs {
				tr!("data_rules.lfs_off", pattern = pattern.as_str(), count = files)
			} else {
				tr!("data_rules.lfs_on", pattern = pattern.as_str(), count = files)
			},
		);
		let chips = div(ui, sec, "ed-dr-chips");
		let lint = self.lints.iter().find(|l| l.rule == i);
		self.chips(ui, chips, i, rule, lint, true);
		if !self.read_only {
			let add = span(ui, chips, "chip add");
			ui.set_attr(add, "data-act", "attr-add");
			ui.set_attr(add, "title", tr!("data_rules.add_attr"));
			Component::<A>::mount(Icon::Plus, ui, add);
		}
		if lfs {
			let a = div(ui, sec, "ed-dr-link");
			ui.set_attr(a, "data-act", "quad");
			ui.set_attr(a, "role", "button");
			ui.set_text(
				a,
				&if self.show_quad {
					tr!("data_rules.hide_four")
				} else {
					tr!("data_rules.show_four")
				},
			);
		}
	}

	/// Moves the selection to rule `i`.
	fn select<A: EditorHost>(&mut self, ui: &mut Ui<A>, i: Option<usize>, reveal: bool) {
		let n = self.rules.as_ref().map_or(0, |r| r.rules.len());
		let i = i.filter(|&i| i < n);
		if self.sel != i {
			for &(k, el) in &self.row_els {
				ui.toggle_class(el, "on", Some(k) == i);
				ui.set_attr(el, "aria-selected", if Some(k) == i { "true" } else { "false" });
			}
			self.sel = i;
			self.show_quad = false;
			self.set_status(ui, None);
			self.render_pane(ui);
		}
		if reveal
			&& let Some(i) = i
			&& let Some(&(_, el)) = self.row_els.iter().find(|(k, _)| *k == i)
		{
			ui.scroll_into_view(el, ScrollBlock::Nearest);
		}
	}
}

/// What a count of matches reads as: `1 folder · 38.2 GB`, `214 files ·
/// 3.1 MB`, `all 18,204 files`, `≥ …` when partial (`full`: the files
/// inside matched folders too).
fn count_text(
	folders: u64,
	files: u64,
	bytes: u64,
	partial: bool,
	all: bool,
	full: bool,
) -> String {
	let mut parts = Vec::with_capacity(3);
	if all {
		parts.push(tr!("data_rules.all_files", count = files));
	} else {
		if folders > 0 {
			parts.push(tr!("data_rules.folders", count = folders));
		}
		// A row names the folders a rule matches; the pane adds the files
		// inside them.
		if files > 0 && (full || folders == 0) {
			parts.push(tr!("data_rules.files", count = files));
		}
		if bytes > 0 {
			parts.push(human_size(bytes));
		}
	}
	let text = parts.join(" · ");
	if partial {
		tr!("data_rules.at_least", value = text)
	} else {
		text
	}
}

/// An attribute state's value: `set`, `unset`, `unspecified`, the value.
fn state_text(state: &State) -> String {
	match state {
		State::Set => tr!("data_rules.state_set").into_owned(),
		State::Unset => tr!("data_rules.state_unset").into_owned(),
		State::Unspecified => tr!("data_rules.state_unspecified").into_owned(),
		State::Value(v) => v.clone(),
	}
}

/// Appends a `<div>` with `class` to `parent`.
fn div<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let d = ui.create(Tag::Div);
	for c in class.split(' ').filter(|c| !c.is_empty()) {
		ui.add_class(d, c);
	}
	ui.append(parent, d);
	d
}

/// Appends a `<span>` with `class` to `parent`.
fn span<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let s = ui.create(Tag::Span);
	for c in class.split(' ').filter(|c| !c.is_empty()) {
		ui.add_class(s, c);
	}
	ui.append(parent, s);
	s
}
