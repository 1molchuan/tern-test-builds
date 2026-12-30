//! A delegated chat's track. Tool timestamps come from the child surface,
//! while the task ledger supplies the bounds even when its chat is asleep.

use std::rc::Rc;

use stencil_term::{Document, Kind, Node, surface::part};
use tern_icons::Icon;

use super::{Lane, Span, SpanState, Status};
use crate::{props::Props, text, tray::Delegate};

/// A timed call in the child chat's transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
	at:    u64,
	took:  Option<u64>,
	state: SpanState,
	tool:  String,
	label: String,
}

/// The steps of the visible conversation, without the bodies of tool calls.
#[must_use]
pub fn steps(doc: &Document) -> Rc<[Step]> {
	fn visit(doc: &Document, node: &Node, out: &mut Vec<Step>) {
		if node.kind() == Kind::Tool || part::omp_tool(node).is_some() {
			if let Some(step) = Step::read(node) {
				out.push(step);
			}
			return;
		}
		for child in doc.children(node) {
			visit(doc, child, out);
		}
	}
	let mut out = Vec::new();
	if let Some(main) = doc.get("main") {
		visit(doc, main, &mut out);
	}
	out.sort_by_key(|s| s.at);
	out.into()
}

impl Step {
	fn read(node: &Node) -> Option<Self> {
		let p = Props(node.props());
		let at = p.get("at")?.as_u64()?;
		let tool = p.str("name").or_else(|| part::omp_tool(node))?;
		let title = p.str("title").unwrap_or(tool);
		let target = text::plain(&p.text("target"));
		let subject = p
			.str("command")
			.unwrap_or(&target)
			.lines()
			.next()
			.unwrap_or_default();
		let label = format!("{title} {}", &subject[..subject.floor_char_boundary(240)]);
		let took = p.get("took").and_then(serde_json::Value::as_u64);
		let state = match p.str("status") {
			Some("error" | "failed" | "cancelled") => SpanState::Err,
			_ if p.tone() == Some("error") => SpanState::Err,
			Some("done") => SpanState::Ok,
			_ if took.is_some() => SpanState::Ok,
			_ => SpanState::Run,
		};
		Some(Self { at, took, state, tool: tool.to_owned(), label: label.trim_end().to_owned() })
	}
}

/// Only a host-supplied lane can open another chat.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Origin {
	pub id:    String,
	pub icon:  Icon,
	pub agent: String,
	pub open:  bool,
}

pub(super) fn lane(agent: &Delegate, now: f64) -> Lane {
	let start = agent.created_ms as f64;
	let end = agent.ended_ms.map(|ms| (ms as f64).max(start));
	let state = match agent.status {
		Status::Failed | Status::Stopped => SpanState::Err,
		Status::Done => SpanState::Ok,
		Status::Running | Status::Queued => SpanState::Run,
	};
	// A task may have been sent to an existing conversation. Earlier calls
	// and later, independent turns belong to that chat alone.
	let mut spans = Vec::new();
	for step in agent.steps.iter() {
		let t0 = step.at as f64;
		if t0 < start || t0 > end.unwrap_or(now) {
			continue;
		}
		let running = step.state == SpanState::Run;
		let t1 = if running {
			end
		} else {
			Some((t0 + step.took.unwrap_or_default() as f64).min(end.unwrap_or(now)))
		};
		spans.push(Span {
			t0,
			t1,
			state: if running && end.is_some() {
				state
			} else {
				step.state
			},
			label: step.label.clone(),
			tool: Some(step.tool.clone()),
			target: None,
			cmds: Vec::new(),
		});
	}
	if spans.is_empty() {
		spans.push(Span {
			t0: start,
			t1: end,
			state,
			label: agent.doing.clone(),
			tool: Some("task".into()),
			target: None,
			cmds: Vec::new(),
		});
	}
	Lane {
		r#ref: format!("tern:{}", agent.id),
		name: agent.name.clone(),
		status: agent.status,
		delegate: Some(Origin {
			id:    agent.id.clone(),
			icon:  agent.icon,
			agent: agent.agent.clone(),
			open:  agent.open,
		}),
		lifetime: Some((start, end)),
		spans,
		..Lane::default()
	}
}
