//! `/context`: what fills the context window, in omp's report sheet
//! (`omp.context`). It opens on the used and total tokens the agent keeps
//! reporting; the breakdown by category comes from the agent's own
//! `/context`, which is a prompt in the session, so only a button sends it.

use tern_sdk::{Key, Node, ui};

use super::{
	panel::{button, grouped, sheet, updated},
	usage::close,
};
use crate::{
	msg::Msg,
	overlay::{Action, Effect, Feed, Overlay, Report, Step},
	report::{Breakdown, Part},
	transcript::{Compacts, Cost, now_ms},
	view::{compact, money},
};

/// The sheet's key.
pub const KEY: &str = "context";

/// The colors of the categories, in order (omp's).
const TOKENS: [&str; 6] =
	["accent", "warning", "customMessageLabel", "success", "userMessageText", "error"];

/// What the sheet shows.
#[derive(Clone, Debug, Default)]
pub struct Data {
	/// The active model.
	pub model:     Option<String>,
	/// Tokens used and the window, when reported.
	pub usage:     Option<(u64, u64)>,
	/// When the agent compacts by itself.
	pub compacts:  Option<Compacts>,
	/// The last breakdown and when it was read (wall-clock ms).
	pub breakdown: Option<(Breakdown, u64)>,
	/// The answer that couldn't be read as a breakdown, as it came.
	pub told:      Option<String>,
	/// What the session cost.
	pub cost:      Option<Cost>,
	/// Tokens each model spent this session.
	pub models:    Vec<(String, u64)>,
	/// The agent breaks its context down when asked: `Err` says why it can't
	/// be asked now.
	pub ask:       Option<Result<(), String>>,
	/// It was asked.
	pub loading:   bool,
}

/// The context sheet.
pub struct Context {
	data: Data,
}

/// `48%`, `<1%`, one decimal below 10.
fn share(tokens: u64, size: u64) -> String {
	let percent = tokens as f64 / size.max(1) as f64 * 100.0;
	if tokens > 0 && percent < 0.1 {
		"<0.1%".to_owned()
	} else {
		format!("{percent:.1}%")
	}
}

/// A category's row: swatch, name, tokens, share.
fn category(key: &str, role: &str, mark: (&str, &str), part: &Part, size: u64) -> Node<Msg> {
	let (glyph, token) = mark;
	ui::row()
		.key(key)
		.role(role)
		.align("center")
		.title(stencil_i18n::tr!(
			"overlays_context.tokens",
			name = part.name.as_str(),
			tokens = grouped(part.tokens)
		))
		.child(
			ui::text(ui::span(glyph).style(token))
				.key("swatch")
				.role("omp.context.swatch")
				.wrap("none"),
		)
		.child(
			ui::text(part.name.as_str())
				.key("name")
				.role("omp.context.label")
				.grow(1.0)
				.wrap("none")
				.truncate("end"),
		)
		.child(
			ui::text(compact(part.tokens))
				.key("tokens")
				.role("omp.context.tokens")
				.wrap("none"),
		)
		.child(
			ui::text(share(part.tokens, size))
				.key("share")
				.role("omp.context.share")
				.wrap("none"),
		)
		.into()
}

impl Context {
	/// The sheet over `data`.
	pub const fn new(data: Data) -> Self {
		Self { data }
	}

	const fn ask(&self) -> Step {
		if !self.data.loading && matches!(self.data.ask, Some(Ok(()))) {
			Step::Run(Effect::Ask(Report::Context))
		} else {
			Step::Stay
		}
	}

	/// Where the agent compacts a window of `size`, in tokens.
	fn compact_at(&self, size: u64) -> Option<u64> {
		let share = self.data.compacts?.share(size)?;
		Some((share * size as f64).round() as u64)
	}

	/// The figure that leads: `96K of 200K tokens · 48%`, and what is left
	/// before the agent compacts.
	fn summary(&self, used: u64, size: u64) -> Node<Msg> {
		let percent = (used as f64 / size.max(1) as f64 * 100.0).round() as u64;
		let mut row = ui::row()
			.key("summary")
			.role("omp.context.summary")
			.align("baseline")
			.wrap(true)
			.child(
				ui::text(vec![
					ui::span(compact(used)).style("strong"),
					ui::span(format!(
						" {}",
						stencil_i18n::tr!("overlays_context.of", size = compact(size), percent = percent)
					))
					.style("dim"),
				])
				.key("used")
				.role("omp.context.used")
				.grow(1.0)
				.wrap("none"),
			);
		if let Some(at) = self.compact_at(size) {
			row = row.child(
				ui::text(stencil_i18n::tr!(
					"overlays_context.room",
					tokens = compact(at.saturating_sub(used))
				))
				.key("room")
				.role("omp.context.room")
				.wrap("none"),
			);
		}
		row.into()
	}

	/// The bar: the categories stacked, or the plain level, ticked where the
	/// agent compacts.
	fn bar(&self, used: u64, size: u64) -> Node<Msg> {
		let whole = size.max(1) as f64;
		let of = |tokens: u64| tokens as f64 / whole;
		// Its own node once stacked: a level turned into parts keeps room for
		// the labels it no longer has.
		let mut meter = ui::meter()
			.key(if self.data.breakdown.is_some() {
				"parts"
			} else {
				"level"
			})
			.style("bar")
			.size("lg")
			.value(of(used).min(1.0))
			.aria(stencil_i18n::tr!("overlays_context.aria").into_owned());
		if let Some((read, _)) = &self.data.breakdown {
			let label = |part: &Part| Some(format!("{} · {}", part.name, compact(part.tokens)));
			let mut parts: Vec<ui::Part> = read
				.parts
				.iter()
				.enumerate()
				.map(|(i, part)| ui::Part {
					value: of(part.tokens),
					token: Some(TOKENS[i % TOKENS.len()].to_owned()),
					label: label(part),
					hatch: None,
				})
				.collect();
			if let Some(free) = &read.free {
				parts.push(ui::Part {
					value: of(free.tokens),
					token: Some("track".to_owned()),
					label: label(free),
					hatch: None,
				});
			}
			if let Some(buffer) = &read.buffer {
				parts.push(ui::Part {
					value: of(buffer.tokens),
					token: Some("warning".to_owned()),
					label: label(buffer),
					hatch: Some(true),
				});
			}
			meter = meter.parts(parts);
		}
		if let Some(at) = self.compact_at(size) {
			meter = meter.marks(vec![ui::MeterMark {
				at:    of(at),
				tone:  Some("warning".into()),
				title: Some(stencil_i18n::tr!("overlays_context.compacts_at", tokens = compact(at))),
				icon:  None,
			}]);
		}
		meter.into()
	}
}

impl Overlay for Context {
	fn key(&self) -> &str {
		KEY
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let data = &self.data;
		let mut inside: Vec<Node<Msg>> = Vec::new();
		let read = data.breakdown.as_ref().map(|(read, _)| read);
		// A breakdown's figures belong together, so it leads with its own.
		if let Some((used, size)) = read.map(|r| (r.used, r.size)).or(data.usage) {
			inside.push(self.summary(used, size));
			inside.push(self.bar(used, size));
		} else {
			inside.push(
				ui::text(stencil_i18n::tr!("overlays_context.unknown").into_owned())
					.key("unknown")
					.role("omp.context.room")
					.wrap("word")
					.into(),
			);
		}
		if let Some(read) = read {
			let mut cats: Vec<_> = read
				.parts
				.iter()
				.enumerate()
				.map(|(i, part)| {
					let mark = ("■", TOKENS[i % TOKENS.len()]);
					category(&format!("c{i}"), "omp.context.cat", mark, part, read.size)
				})
				.collect();
			if let Some(free) = &read.free {
				cats.push(category("free", "omp.context.cat.free", ("□", "dim"), free, read.size));
			}
			if let Some(buffer) = &read.buffer {
				let mark = ("▨", "warning");
				cats.push(category("buffer", "omp.context.cat.buffer", mark, buffer, read.size));
			}
			inside.push(
				ui::col()
					.key("cats")
					.role("omp.context.cats")
					.children(cats)
					.into(),
			);
		}
		if !data.models.is_empty() || data.cost.is_some() {
			let mut spent = ui::col().key("spent").role("omp.context.snap").child(
				ui::text(ui::span(stencil_i18n::tr!("overlays_context.session")).style("strong"))
					.key("head")
					.role("omp.context.snap.head"),
			);
			let row = |key: String, name: &str, value: String| {
				ui::row()
					.key(key)
					.role("omp.context.snap.row")
					.align("baseline")
					.child(
						ui::text(name)
							.key("name")
							.role("omp.context.label")
							.grow(1.0)
							.wrap("none")
							.truncate("end"),
					)
					.child(
						ui::text(value)
							.key("value")
							.role("omp.context.tokens")
							.wrap("none"),
					)
			};
			for (i, (model, tokens)) in data.models.iter().enumerate() {
				let tokens = stencil_i18n::tr!("overlays_context.count", tokens = compact(*tokens));
				spent = spent.child(row(format!("m{i}"), model, tokens));
			}
			if let Some(cost) = &data.cost {
				let name = stencil_i18n::tr!("overlays_info.cost");
				spent = spent.child(row("cost".to_owned(), &name, money(cost)));
			}
			inside.push(spent.into());
		}
		if let Some(text) = &data.told {
			inside.push(ui::md(text.as_str()).key("told").into());
		}
		let mut body: Vec<Node<Msg>> = vec![
			ui::col()
				.key("report")
				.role("omp.report.body")
				.child(
					ui::col()
						.key("context")
						.role("omp.context")
						.children(inside),
				)
				.into(),
		];
		if let Some(ask) = &data.ask {
			let mut row = ui::row()
				.key("ask")
				.role("omp.usage.head")
				.gap("md")
				.align("center");
			if data.loading {
				row = row.child(
					ui::text(ui::span(stencil_i18n::tr!("overlays_panel.reading")).style("dim"))
						.key("state"),
				);
			} else if let Err(why) = ask {
				row = row.child(
					ui::text(ui::span(why.as_str()).style("dim"))
						.key("why")
						.wrap("word"),
				);
			} else {
				row = match &data.breakdown {
					Some((_, at)) => row.child(updated(now_ms().saturating_sub(*at))),
					None => row.child(
						ui::text(ui::span(stencil_i18n::tr!("overlays_context.asks")).style("dim"))
							.key("note")
							.shrink(1.0)
							.wrap("word"),
					),
				};
				let label = stencil_i18n::tr!("overlays_panel.send", command = "/context");
				row = row
					.child(ui::spacer().grow(1.0).key("fill"))
					.child(button(KEY, "ask", &label, "r"));
			}
			body.push(row.into());
		}
		body.push(close(KEY));
		let mut head = vec![ui::span(stencil_i18n::tr!("overlays_context.title")).style("strong")];
		if let Some(model) = &data.model {
			head.push(ui::span(format!(" · {model}")).style("muted"));
		}
		sheet(KEY, "omp.overlay.report", "lg", head, body)
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("escape") || key.is("enter") || key.is("q") {
			Step::Close
		} else if key.is("r") {
			self.ask()
		} else {
			Step::Stay
		}
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Act(act) if act == "close" => Step::Close,
			Action::Act(act) if act == "ask" => self.ask(),
			_ => Step::Stay,
		}
	}

	fn feed(&mut self, feed: Feed) {
		if let Feed::Context(data) = feed {
			self.data = *data;
		}
	}
}
