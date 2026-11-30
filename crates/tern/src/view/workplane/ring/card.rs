//! A subagent's card on its sheet's ring: a sheet in small, worn like the
//! sheets on the plane ([`super::super::chrome`]'s classes): its kind and
//! task on top, what it was asked, what it runs now and its latest tool
//! events in the body, its activity and tool count at the foot, and the fog,
//! glint and scan lines its place on the ring and its run play on.

use stencil_i18n::tr;
use stencil_ui::{NodeId, Tag, Ui};

use super::{Tern, discover::Found};

/// The nodes of a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Card {
	/// `section.wp-card`, a child of the stage beside the panes.
	pub root: NodeId,
	/// `.wp-head .title`.
	title:    NodeId,
	/// `.wp-head .time`.
	time:     NodeId,
	/// `.wp-ask`: what it was asked.
	ask:      NodeId,
	/// `.wp-now`: the tool it runs now.
	now:      NodeId,
	/// `.wp-evs`: its latest tool events.
	events:   NodeId,
	/// `.wp-foot .act`.
	act:      NodeId,
	/// `.wp-foot .n`.
	n:        NodeId,
}

/// `tag.class` appended to `parent`, holding `text`.
fn put(ui: &mut Ui<Tern>, parent: NodeId, tag: Tag, class: &str, text: &str) -> NodeId {
	let el = ui.create(tag);
	for c in class.split_ascii_whitespace() {
		ui.add_class(el, c);
	}
	if !text.is_empty() {
		ui.append_text(el, text);
	}
	ui.append(parent, el);
	el
}

impl Card {
	/// Builds a card in `stage`, for now out of sight until its ring places
	/// it.
	pub fn mount(ui: &mut Ui<Tern>, stage: NodeId) -> Self {
		let root = ui.create(Tag::Section);
		ui.add_class(root, "wp-card");
		ui.set_attr(root, "aria-hidden", "true");
		put(ui, root, Tag::Div, "wp-scan t", "");
		let head = put(ui, root, Tag::Div, "wp-head", "");
		put(ui, head, Tag::I, "dot", "");
		put(ui, head, Tag::Span, "kind", &tr!("stage.workplane_ring.subagent"));
		let title = put(ui, head, Tag::Span, "title", "");
		put(ui, head, Tag::Span, "grow", "");
		let time = put(ui, head, Tag::Span, "time", "");
		let body = put(ui, root, Tag::Div, "wp-body", "");
		let ask = put(ui, body, Tag::Div, "wp-ask", "");
		let now = put(ui, body, Tag::Div, "wp-now", "");
		let events = put(ui, body, Tag::Div, "wp-evs", "");
		let foot = put(ui, root, Tag::Div, "wp-foot", "");
		put(ui, foot, Tag::I, "spin", "");
		let act = put(ui, foot, Tag::Span, "act", "");
		let n = put(ui, foot, Tag::Span, "n", "");
		put(ui, root, Tag::Div, "wp-fog", "");
		put(ui, root, Tag::Div, "wp-glint", "");
		put(ui, root, Tag::Div, "wp-scan b", "");
		ui.append(stage, root);
		Self { root, title, time, ask, now, events, act, n }
	}

	/// Shows what `found` says of its subagent.
	pub fn fill(&self, ui: &mut Ui<Tern>, found: &Found) {
		let live = found.live();
		ui.toggle_class(self.root, "live", live);
		ui.toggle_class(self.root, "failed", found.status == "failed");
		let title = if found.task.is_empty() {
			&found.name
		} else {
			&found.task
		};
		ui.set_text(self.title, title);
		ui.set_text(self.time, &found.ms.map_or_default(secs));
		ui.set_text(self.ask, found.assignment.as_deref().unwrap_or(&found.task));
		ui.clear_children(self.now);
		if let Some((tool, intent)) = found.tool.as_ref().filter(|_| live) {
			put(ui, self.now, Tag::Span, "tool", tool);
			put(ui, self.now, Tag::Span, "intent", intent);
		}
		ui.clear_children(self.events);
		for (state, tool, target) in &found.events {
			let row = put(ui, self.events, Tag::Div, "wp-ev", "");
			ui.add_class(row, state);
			put(ui, row, Tag::I, "mark", "");
			put(ui, row, Tag::Span, "tool", tool);
			put(ui, row, Tag::Span, "target", target);
		}
		ui.set_text(self.act, &activity(found));
		let n = found
			.tools
			.map_or_default(|count| tr!("stage.workplane_ring.tools", count = count));
		ui.set_text(self.n, &n);
	}
}

/// What a card's foot says its subagent does: the tool it runs and what
/// for, or how its run ended and how long it took.
fn activity(found: &Found) -> String {
	let took = found.ms.map_or_default(secs);
	match found.status.as_str() {
		"running" => found.tool.as_ref().map_or_else(
			|| tr!("stage.workplane_ring.working").into_owned(),
			|(tool, intent)| {
				if intent.is_empty() {
					tool.clone()
				} else {
					intent.clone()
				}
			},
		),
		"pending" => tr!("stage.workplane_ring.starting").into_owned(),
		"done" => tr!("stage.workplane_ring.done", time = took),
		"failed" => tr!("stage.workplane_ring.failed", time = took),
		_ => tr!("stage.workplane_ring.stopped").into_owned(),
	}
}

/// `ms` as seconds with a tenth (`4.1s`).
fn secs(ms: f64) -> String {
	tr!("stage.workplane_ring.seconds", value = format!("{:.1}", ms.max(0.0) / 1000.0))
}
