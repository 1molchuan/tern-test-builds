//! `/session`: the open session in omp's session sheet
//! (`omp.overlay.sessionInfo`): its id and folder with copy buttons, the
//! context window, the agent, and what the session took.

use std::path::PathBuf;

use tern_sdk::{Key, Node, ui};

use super::{
	panel::{grouped, sheet, short},
	usage::close,
};
use crate::{
	model::Tokens,
	msg::Msg,
	overlay::{Action, Effect, Feed, Overlay, Step, msg},
	transcript::Cost,
	view::{compact, money},
};

/// The sheet's key.
pub const KEY: &str = "session";

/// What the sheet shows.
#[derive(Clone, Debug, Default)]
pub struct Data {
	/// The session's id.
	pub id:     Option<String>,
	/// Its folder.
	pub cwd:    PathBuf,
	/// Tokens used and the window.
	pub usage:  Option<(u64, u64)>,
	/// The agent and what runs in it: `(name, value)`.
	pub agent:  Vec<(String, String)>,
	/// Prompts sent, answers and tool calls.
	pub turns:  [usize; 3],
	/// The tokens of the turns that told them.
	pub tokens: Option<Tokens>,
	/// What the session cost.
	pub cost:   Option<Cost>,
}

/// The session sheet.
pub struct Info {
	data: Data,
}

impl Info {
	/// The sheet over `data`.
	pub const fn new(data: Data) -> Self {
		Self { data }
	}

	fn copy(&self, act: &str) -> Step {
		match act {
			"id" => self
				.data
				.id
				.clone()
				.map_or(Step::Stay, |id| Step::Run(Effect::Copy(id))),
			"folder" => Step::Run(Effect::Copy(self.data.cwd.display().to_string())),
			_ => Step::Stay,
		}
	}
}

/// A value a click copies.
fn field(act: &str, label: &str, value: &str, style: &str, copies: &str) -> Node<Msg> {
	ui::row()
		.key(act)
		.role("omp.info.field")
		.gap("md")
		.align("center")
		.child(
			ui::text(label)
				.key("k")
				.role("omp.info.label")
				.wrap("none")
				.shrink(0.0),
		)
		.child(
			ui::row()
				.key("value")
				.role("omp.info.copy")
				.gap("sm")
				.align("center")
				.grow(1.0)
				.shrink(1.0)
				.title(copies)
				.on_click(msg(KEY, Action::Act(act.to_owned())))
				.child(
					ui::text(ui::span(value).style(style))
						.key("v")
						.truncate("middle")
						.grow(1.0)
						.shrink(1.0),
				)
				.child(
					ui::icon("copy")
						.key("copy")
						.role("omp.info.copy.ic")
						.aria(copies),
				),
		)
		.into()
}

/// A titled group of figures with their total.
fn figures(key: &str, head: &str, rows: &[(String, String)], total: Option<String>) -> Node<Msg> {
	let mut kv = ui::kv().key("nums").layout("grid").role("omp.info.nums");
	for (k, v) in rows {
		kv = kv.item(k.as_str(), ui::span(v.as_str()).style("mono"));
	}
	let mut group = ui::section()
		.head(head)
		.key(key)
		.role("omp.info.group")
		.child(kv);
	if let Some(total) = total {
		group = group.child(
			ui::kv()
				.key("total")
				.layout("grid")
				.role("omp.info.total")
				.item(
					stencil_i18n::tr!("overlays_info.total").into_owned(),
					ui::span(total).style("mono"),
				),
		);
	}
	group.into()
}

impl Overlay for Info {
	fn key(&self) -> &str {
		KEY
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let data = &self.data;
		let mut identity = ui::col().key("identity").role("omp.info.identity");
		if let Some(id) = &data.id {
			identity = identity.child(field(
				"id",
				&stencil_i18n::tr!("overlays_info.id"),
				id,
				"mono",
				&stencil_i18n::tr!("overlays_info.copy_id"),
			));
		}
		identity = identity.child(field(
			"folder",
			&stencil_i18n::tr!("overlays_info.folder"),
			&short(&data.cwd),
			"path",
			&stencil_i18n::tr!("overlays_info.copy_folder"),
		));
		let mut body: Vec<Node<Msg>> = vec![identity.into()];
		if let Some((used, size)) = data.usage.filter(|(_, size)| *size > 0) {
			let level = used as f64 / size as f64;
			body.push(
				ui::col()
					.key("context")
					.role("omp.info.context")
					.child(
						ui::row()
							.key("head")
							.role("omp.info.contextHead")
							.align("baseline")
							.child(
								ui::text(stencil_i18n::tr!("overlays_info.context").into_owned())
									.key("k")
									.grow(1.0)
									.shrink(1.0)
									.truncate("end"),
							)
							.child(
								ui::text(vec![
									ui::span(format!("{} / {}", compact(used), compact(size)))
										.style("mono muted"),
									ui::span("  "),
									ui::span(format!("{}%", (level * 100.0).round())).style("mono strong"),
								])
								.key("v")
								.wrap("none")
								.shrink(0.0),
							),
					)
					.child(
						ui::meter()
							.key("meter")
							.style("bar")
							.size("md")
							.value(level.min(1.0))
							.thresholds(ui::Thresholds { warn: Some(0.7), bad: Some(0.9) }),
					)
					.into(),
			);
		}
		let mut agent = ui::kv().key("kv").layout("grid").role("omp.info.kv");
		for (k, v) in &data.agent {
			agent = agent.item(k.as_str(), ui::span(v.as_str()).style("mono"));
		}
		body.push(
			ui::section()
				.head(stencil_i18n::tr!("overlays_info.agent").into_owned())
				.key("agent")
				.role("omp.info.group")
				.child(agent)
				.into(),
		);
		let row = |key: &str, n: String| (stencil_i18n::tr!(key).into_owned(), n);
		let [prompts, answers, calls] = data.turns;
		let mut spent = ui::col().key("spent").role("omp.info.column");
		if let Some(t) = data.tokens {
			spent = spent.child(figures(
				"tokens",
				&stencil_i18n::tr!("overlays_info.tokens"),
				&[
					row("overlays_info.input", grouped(t.input)),
					row("overlays_info.output", grouped(t.output)),
					row("overlays_info.cache_read", grouped(t.cache_read)),
					row("overlays_info.cache_write", grouped(t.cache_write)),
				],
				Some(grouped(t.total)),
			));
		}
		if let Some(cost) = &data.cost {
			let total = row("overlays_info.total", money(cost));
			spent =
				spent.child(figures("cost", &stencil_i18n::tr!("overlays_info.cost"), &[total], None));
		}
		let mut stats = ui::row()
			.key("stats")
			.role("omp.info.stats")
			.align("start")
			.wrap(true)
			.child(
				ui::col()
					.key("turns")
					.role("omp.info.column")
					.child(figures(
						"messages",
						&stencil_i18n::tr!("overlays_info.messages"),
						&[
							row("overlays_info.prompts", prompts.to_string()),
							row("overlays_info.turns", answers.to_string()),
							row("overlays_info.calls", calls.to_string()),
						],
						None,
					)),
			);
		if data.tokens.is_some() || data.cost.is_some() {
			stats = stats.child(spent);
		}
		body.push(stats.into());
		body.push(close(KEY));
		sheet(
			KEY,
			"omp.overlay.sessionInfo",
			"md",
			stencil_i18n::tr!("overlays_info.title").into_owned(),
			body,
		)
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("escape") || key.is("enter") || key.is("q") {
			Step::Close
		} else {
			Step::Stay
		}
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Act(act) if act == "close" => Step::Close,
			Action::Act(act) => self.copy(&act),
			_ => Step::Stay,
		}
	}

	fn feed(&mut self, feed: Feed) {
		if let Feed::Session(data) = feed {
			self.data = *data;
		}
	}
}
