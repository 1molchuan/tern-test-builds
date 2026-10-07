//! The Audits panel.
//!
//! Run (⌘⏎ or the button), then one gauge per category
//! with its 0–100 score and, under it, the category's failed audits worst
//! first: title, how many places fail, the fix hint and links to each place
//! (elements highlight on hover and reveal in Elements on click; stylesheet
//! places open in Sources).

use stencil_ui::{EventKind, Key, NodeId, Tag, Ui, ui};

use super::{Category, Request, Target};
use crate::{
	link::{Highlight, Request as Top, Tab},
	view::{Devtools, Hosts},
};

/// The mounted Audits panel.
pub struct Panel {
	/// Its root element.
	pub root: NodeId,
	/// The gauges and categories.
	body:     NodeId,
	/// The status line beside Run.
	status:   NodeId,
	/// Every link's place, by `data-at`.
	targets:  Vec<Target>,
	/// The model version rendered.
	seen:     u64,
}

impl Panel {
	/// Mounts the panel into its host.
	pub fn mount(ui: &mut Ui<Devtools>, hosts: &Hosts) -> Self {
		let host = hosts.panel(Tab::Audits);
		let r = ui!(ui, host =>
			<div class="dt-au">
				<div class="dt-toolbar">
					<button class="dt-au-run" title="Analyze the document  ⌘⏎"
						on:click={|dt: &mut Devtools, _| dt.send(Top::Audits(Request::Run))}>
						<i:play/>"Run audits"</button>
					<span ref=status class="dt-au-status"/>
				</div>
				<div ref=body class="dt-au-body"/>
			</div>
		);
		ui.on(r.root, EventKind::KeyDown, |dt: &mut Devtools, ev| {
			let cmd = if cfg!(target_os = "macos") {
				ev.mods.meta
			} else {
				ev.mods.ctrl
			};
			if cmd && ev.key == Some(Key::Enter) {
				dt.send(Top::Audits(Request::Run));
				ev.prevent();
				ev.stop();
			}
		});
		ui.on(r.body, EventKind::Click, |dt: &mut Devtools, ev| {
			let Some(at) = target_at(dt, ev.target) else {
				return;
			};
			match dt.panels.audits.targets.get(at).cloned() {
				Some(Target::Node { node, .. }) => dt.reveal_node(node),
				Some(Target::Source { sheet, line, column, .. }) => {
					dt.reveal_source(&sheet, line, column);
				},
				_ => {},
			}
		});
		ui.on(r.body, EventKind::PointerMove, |dt: &mut Devtools, ev| {
			let node =
				target_at(dt, ev.target).and_then(|at| match dt.panels.audits.targets.get(at) {
					Some(Target::Node { node, .. }) => Some(*node),
					_ => None,
				});
			dt.send(Top::Highlight(node.map(Highlight::Node)));
		});
		ui.on(r.body, EventKind::PointerLeave, |dt: &mut Devtools, _| dt.send(Top::Highlight(None)));
		let panel = Self {
			root:    r.root,
			body:    r.body,
			status:  r.status,
			targets: Vec::new(),
			seen:    u64::MAX,
		};
		panel.empty(ui);
		panel
	}

	/// The state before the first run.
	fn empty(&self, ui: &mut Ui<Devtools>) {
		ui.clear_children(self.body);
		let empty = ui.create(Tag::Div);
		ui.add_class(empty, "dt-empty");
		ui.append_text(
			empty,
			"Run audits to check accessibility, contrast, DOM performance and CSS best practices.",
		);
		ui.append(self.body, empty);
		ui.set_text(self.status, "Not run yet");
	}

	/// Renders what the agent published (after each run).
	pub fn render(dt: &mut Devtools) {
		if dt.view().tab != Tab::Audits {
			return;
		}
		let version = dt.model().audits.version;
		if dt.panels.audits.seen == version {
			return;
		}
		dt.panels.audits.seen = version;
		let (categories, runs, elements) = {
			let m = dt.model();
			(m.audits.categories.clone(), m.audits.runs, m.audits.elements)
		};
		let p = &mut dt.panels.audits;
		if runs == 0 {
			p.empty(&mut dt.ui);
			return;
		}
		let issues: usize = categories.iter().map(|c| c.issues.len()).sum();
		let status = format!(
			"{elements} elements · {issues} {} · run {runs}",
			if issues == 1 { "issue" } else { "issues" }
		);
		dt.ui.set_text(p.status, &status);
		p.targets.clear();
		render_body(&mut dt.ui, p.body, &categories, &mut p.targets);
	}
}

/// The `data-at` index of the link under `target`.
fn target_at(dt: &Devtools, target: NodeId) -> Option<usize> {
	let link = dt.ui.closest(target, "[data-at]")?;
	dt.ui
		.attr(link, "data-at")
		.and_then(|v| v.text())?
		.parse()
		.ok()
}

/// `good`, `ok` or `bad` for a score.
const fn grade(score: u8) -> &'static str {
	match score {
		90..=100 => "good",
		50..=89 => "ok",
		_ => "bad",
	}
}

/// Appends a `tag` with the space-separated `classes` and `text` to
/// `parent`.
fn el(ui: &mut Ui<Devtools>, parent: NodeId, tag: Tag, classes: &str, text: &str) -> NodeId {
	let n = ui.create(tag);
	for class in classes.split_whitespace() {
		ui.add_class(n, class);
	}
	if !text.is_empty() {
		ui.append_text(n, text);
	}
	ui.append(parent, n);
	n
}

/// Rebuilds the gauges and the categories.
fn render_body(
	ui: &mut Ui<Devtools>,
	body: NodeId,
	categories: &[Category],
	targets: &mut Vec<Target>,
) {
	ui.clear_children(body);
	let gauges = el(ui, body, Tag::Div, "dt-au-gauges", "");
	for c in categories {
		let g = el(ui, gauges, Tag::Div, "dt-au-gauge", "");
		ui.add_class(g, grade(c.score));
		ui.set_attr(g, "role", "img");
		ui.set_attr(g, "aria-label", format!("{}: {} of 100", c.name, c.score));
		el(ui, g, Tag::Span, "dt-au-score", &c.score.to_string());
		el(ui, g, Tag::Span, "dt-au-name", c.name);
	}
	for c in categories {
		let sec = el(ui, body, Tag::Section, "dt-au-cat", "");
		ui.set_attr(sec, "aria-label", c.name);
		let head = el(ui, sec, Tag::H3, "dt-au-head", "");
		let dot = el(ui, head, Tag::Span, "dt-au-dot", "");
		ui.add_class(dot, grade(c.score));
		el(ui, head, Tag::Span, "dt-au-title", c.name);
		el(ui, head, Tag::Span, "dt-au-num", &c.score.to_string());
		let passed = c.audits - c.issues.len();
		el(ui, head, Tag::Span, "dt-au-meta", &format!("{passed} of {} audits pass", c.audits));
		if c.issues.is_empty() {
			el(ui, sec, Tag::Div, "dt-au-pass", "No issues found.");
			continue;
		}
		for issue in &c.issues {
			let row = el(ui, sec, Tag::Div, "dt-au-issue", "");
			let line = el(ui, row, Tag::Div, "dt-au-line", "");
			let mark = el(ui, line, Tag::Span, "dt-au-mark", "");
			ui.add_class(mark, if issue.score < 0.5 { "bad" } else { "ok" });
			el(ui, line, Tag::Span, "dt-au-text", &issue.title);
			el(ui, line, Tag::Span, "dt-au-count", &issue.count.to_string());
			el(ui, row, Tag::Div, "dt-au-hint", &issue.hint);
			let list = el(ui, row, Tag::Ul, "dt-au-links", "");
			for t in &issue.targets {
				let item = el(ui, list, Tag::Li, "dt-code", "");
				match t {
					Target::Node { label, detail, .. } => {
						let b = el(ui, item, Tag::Button, "dt-link dt-tag", label);
						ui.set_attr(b, "data-at", targets.len().to_string());
						ui.set_attr(b, "title", "Reveal in Elements");
						if !detail.is_empty() {
							el(ui, item, Tag::Span, "dt-au-detail", detail);
						}
					},
					Target::Source { sheet, line, label, .. } => {
						el(ui, item, Tag::Span, "dt-au-sel", label);
						let b = el(ui, item, Tag::Button, "dt-link", &format!("{sheet}:{line}"));
						ui.set_attr(b, "data-at", targets.len().to_string());
						ui.set_attr(b, "title", "Open in Sources");
					},
					Target::Note(text) => {
						el(ui, item, Tag::Span, "dt-au-detail", text);
					},
				}
				targets.push(t.clone());
			}
			if issue.count > issue.targets.len() {
				let more = issue.count - issue.targets.len();
				el(ui, list, Tag::Li, "dt-au-more", &format!("and {more} more"));
			}
		}
	}
}
