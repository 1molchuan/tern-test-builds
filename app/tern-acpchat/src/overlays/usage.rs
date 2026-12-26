//! `/usage`: what is left of the account's quotas, per window, in omp's usage
//! sheet (`omp.overlay.usage`). It opens on the last reading; Refresh asks
//! the agent again. An agent that only tells its usage as the answer to a
//! prompt (Copilot) is asked by a button, never by opening the sheet.

use jiff::Timestamp;
use stencil_acp::ext::{LimitStatus, QuotaMeter, QuotaStatus};
use tern_sdk::{Key, Node, ui};

use super::panel::{button, reset, sheet, updated};
use crate::{
	msg::Msg,
	overlay::{Action, Button, Effect, Feed, Overlay, Report, Step, actions_row},
	transcript::now_ms,
};

/// The sheet's key.
pub const KEY: &str = "usage";

/// What the sheet shows.
#[derive(Clone, Debug, Default)]
pub struct Data {
	/// The agent's name.
	pub agent:     String,
	/// The account's plan.
	pub plan:      Option<String>,
	/// The last quota reading and when it came (wall-clock ms).
	pub quota:     Option<(QuotaStatus, u64)>,
	/// Why the last reading failed.
	pub error:     Option<String>,
	/// Whether the agent can be asked for its quota without a prompt.
	pub refreshes: bool,
	/// A reading is on its way.
	pub loading:   bool,
	/// What the agent answered its own `/usage` with, and when.
	pub told:      Option<(Vec<(String, String)>, u64)>,
	/// The agent answers `/usage` as a prompt: `Err` says why it can't be
	/// asked now.
	pub ask:       Option<Result<(), String>>,
}

/// The usage sheet.
pub struct Usage {
	data: Data,
}

impl Usage {
	/// The sheet over `data`.
	pub const fn new(data: Data) -> Self {
		Self { data }
	}

	/// What Refresh does now.
	const fn refresh(&self) -> Step {
		if self.data.loading {
			Step::Stay
		} else if self.data.refreshes {
			Step::Run(Effect::RefreshUsage)
		} else if matches!(self.data.ask, Some(Ok(()))) {
			Step::Run(Effect::Ask(Report::Usage))
		} else {
			Step::Stay
		}
	}

	/// The toolbar: how old the reading is, and Refresh.
	fn head(&self, now: u64) -> Node<Msg> {
		let at = self.data.quota.as_ref().map(|(_, at)| *at);
		let at = at.max(self.data.told.as_ref().map(|(_, at)| *at));
		let mut row = ui::row()
			.key("head")
			.role("omp.usage.head")
			.gap("md")
			.align("center");
		if self.data.loading {
			row = row.child(
				ui::text(ui::span(stencil_i18n::tr!("overlays_panel.reading")).style("dim"))
					.key("state"),
			);
		} else if let Some(at) = at {
			row = row.child(updated(now.saturating_sub(at)));
		}
		row = row.child(ui::spacer().grow(1.0).key("fill"));
		if self.data.refreshes {
			row = row.child(button(KEY, "refresh", &stencil_i18n::tr!("overlays_panel.refresh"), "r"));
		} else if matches!(self.data.ask, Some(Ok(()))) {
			let label = stencil_i18n::tr!("overlays_panel.send", command = "/usage");
			row = row.child(button(KEY, "refresh", &label, "r"));
		}
		row.into()
	}

	/// A line of the body saying why nothing (more) shows.
	fn line(key: &str, text: impl Into<String>) -> Node<Msg> {
		ui::text(text.into())
			.key(key)
			.role("omp.usage.none")
			.wrap("word")
			.into()
	}
}

/// The name of a window of ISO 8601 length `iso`; the length itself when it
/// has none.
fn window_name(iso: &str) -> String {
	match iso {
		"PT5H" => stencil_i18n::tr!("overlays_usage.five_hours").into_owned(),
		"P1D" | "PT24H" => stencil_i18n::tr!("overlays_usage.day").into_owned(),
		"P7D" | "P1W" => stencil_i18n::tr!("overlays_usage.week").into_owned(),
		"P1M" | "P30D" => stencil_i18n::tr!("overlays_usage.month").into_owned(),
		_ => iso.trim_start_matches(['P', 'T']).to_lowercase(),
	}
}

/// `12.5 credits`, `$4.20`.
fn amount(value: f64, unit: Option<&str>) -> String {
	match unit {
		Some(code) if code.len() == 3 && code.chars().all(|c| c.is_ascii_uppercase()) => {
			crate::view::money(&crate::transcript::Cost { amount: value, currency: code.to_owned() })
		},
		Some(unit) => format!("{} {unit}", (value * 100.0).round() / 100.0),
		None => ((value * 100.0).round() / 100.0).to_string(),
	}
}

/// How much of `meter` is used, `0..`, when it says.
fn used(meter: &QuotaMeter) -> Option<f64> {
	meter.used_percent.map(|p| p / 100.0).or_else(|| {
		let limit = meter.limit.filter(|l| *l > 0.0)?;
		meter
			.used
			.or_else(|| Some(limit - meter.remaining?))
			.map(|used| used / limit)
	})
}

/// The tone of a meter: quiet, near its cap, or used up.
fn tone(meter: &QuotaMeter, used: f64) -> &'static str {
	if meter.status == Some(LimitStatus::Rejected) || used >= 1.0 {
		"error"
	} else if meter.status == Some(LimitStatus::Warning) || used >= 0.8 {
		"warning"
	} else {
		"accent"
	}
}

/// One window's line: its name, meter, what is left and when it resets.
fn window(i: usize, meter: &QuotaMeter, now: Timestamp) -> Node<Msg> {
	let name = meter
		.window
		.as_deref()
		.map(window_name)
		.or_else(|| meter.label.clone())
		.or_else(|| meter.id.clone())
		.unwrap_or_default();
	let row = ui::row()
		.key(format!("w{i}"))
		.role("omp.usage.window")
		.gap("md")
		.align("center")
		.child(
			ui::text(name)
				.key("label")
				.role("omp.usage.label")
				.truncate("end"),
		);
	let quiet = |text: String| {
		ui::text(ui::span(text).style("muted"))
			.key("amount")
			.role("omp.usage.amount")
			.truncate("end")
	};
	let Some(used) = used(meter) else {
		let text = match meter.remaining {
			Some(left) => stencil_i18n::tr!(
				"overlays_usage.left_amount",
				amount = amount(left, meter.unit.as_deref())
			),
			None => stencil_i18n::tr!("overlays_usage.no_data").into_owned(),
		};
		return row.child(quiet(text)).into();
	};
	let tone = tone(meter, used);
	let left = ((1.0 - used) * 100.0).clamp(0.0, 100.0).floor();
	let style = if tone == "accent" {
		"strong".to_owned()
	} else {
		tone.to_owned()
	};
	let mut row = row
		.child(
			ui::meter()
				.key("meter")
				.style("bar")
				.size("md")
				.tone(tone)
				.value(used.clamp(0.0, 1.0)),
		)
		.child(
			ui::text(
				ui::span(stencil_i18n::tr!("overlays_usage.left", percent = left as u64)).style(style),
			)
			.key("pct")
			.role("omp.usage.pct"),
		);
	if let Some((short, full)) = meter.resets_at.and_then(|at| reset(at, now)) {
		row = row.child(
			ui::text(ui::span(stencil_i18n::tr!("overlays_usage.resets", time = short)).style("dim"))
				.key("reset")
				.role("omp.usage.reset")
				.title(stencil_i18n::tr!("view_dock.resets_at", time = full)),
		);
	}
	row.into()
}

/// The pools with something to show, one row each: its name, then its
/// windows.
fn pools(data: &Data, status: &QuotaStatus, now: Timestamp) -> Vec<Node<Msg>> {
	status
		.pools
		.iter()
		.enumerate()
		.filter(|(_, pool)| !pool.meters.is_empty())
		.map(|(i, pool)| {
			let worst = pool
				.meters
				.iter()
				.filter_map(|m| used(m).map(|used| tone(m, used)))
				.max_by_key(|tone| {
					["accent", "warning", "error"]
						.iter()
						.position(|t| t == tone)
				});
			let (dot, state) = match worst {
				Some("error") => ("error", stencil_i18n::tr!("overlays_usage.used_up")),
				Some("warning") => ("warning", stencil_i18n::tr!("overlays_usage.nearly_used_up")),
				_ => ("success", stencil_i18n::tr!("overlays_usage.ok")),
			};
			let own = pool.label.as_ref().or(pool.id.as_ref());
			let name = if i == 0 { Some(&data.agent) } else { own }.unwrap_or(&data.agent);
			let mut who = ui::col()
				.key("who")
				.role("omp.usage.provider.head")
				.gap("xs")
				.child(
					ui::row()
						.key("name")
						.gap("sm")
						.align("center")
						.child(
							ui::text(ui::span("●").style(dot))
								.key("dot")
								.role("omp.usage.dot")
								.aria(state.into_owned()),
						)
						.child(
							ui::text(name.as_str())
								.key("text")
								.role("omp.usage.provider.name")
								.truncate("end"),
						),
				);
			if i == 0
				&& let Some(plan) = data.plan.as_ref().filter(|plan| *plan != name)
			{
				who = who.child(
					ui::text(ui::span(plan.as_str()).style("dim"))
						.key("plan")
						.role("omp.usage.provider.meta"),
				);
			}
			ui::row()
				.key(format!("p{i}"))
				.role("omp.usage.provider")
				.gap("lg")
				.align("start")
				.child(who)
				.child(
					ui::col()
						.key("windows")
						.role("omp.usage.windows")
						.grow(1.0)
						.children(
							pool
								.meters
								.iter()
								.enumerate()
								.map(|(i, meter)| window(i, meter, now)),
						),
				)
				.into()
		})
		.collect()
}

impl Overlay for Usage {
	fn key(&self) -> &str {
		KEY
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let data = &self.data;
		let mut rows = data
			.quota
			.as_ref()
			.map_or_default(|(status, _)| pools(data, status, Timestamp::now()));
		if let Some((facts, _)) = &data.told {
			for (i, (name, value)) in facts.iter().enumerate() {
				rows.push(
					ui::row()
						.key(format!("fact{i}"))
						.role("omp.usage.footnote")
						.align("baseline")
						.child(
							ui::text(ui::span(name.as_str()).style("dim"))
								.key("k")
								.role("omp.usage.footnote.k"),
						)
						.child(ui::text(value.as_str()).key("v").wrap("word"))
						.into(),
				);
			}
		}
		if let Some(error) = &data.error {
			rows.push(Self::line("error", error));
		} else if rows.is_empty() && !data.loading {
			rows.push(match &data.ask {
				Some(Err(why)) => Self::line("why", why),
				Some(Ok(())) => Self::line(
					"ask",
					stencil_i18n::tr!("overlays_usage.asks", agent = data.agent.as_str()),
				),
				None => Self::line(
					"none",
					stencil_i18n::tr!("overlays_usage.none", agent = data.agent.as_str()),
				),
			});
		}
		let body = vec![
			self.head(now_ms()),
			ui::col()
				.key("quotas")
				.role("omp.usage.body")
				.child(
					ui::col()
						.key("rows")
						.role("omp.usage.quotas")
						.children(rows),
				)
				.into(),
			close(KEY),
		];
		sheet(
			KEY,
			"omp.overlay.usage",
			"lg",
			stencil_i18n::tr!("overlays_usage.title").into_owned(),
			body,
		)
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("escape") || key.is("enter") || key.is("q") {
			Step::Close
		} else if key.is("r") {
			self.refresh()
		} else {
			Step::Stay
		}
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Act(act) if act == "close" => Step::Close,
			Action::Act(act) if act == "refresh" => self.refresh(),
			_ => Step::Stay,
		}
	}

	fn feed(&mut self, feed: Feed) {
		if let Feed::Usage(data) = feed {
			self.data = *data;
		}
	}
}

/// A panel's footer: Close alone.
pub fn close(key: &str) -> Node<Msg> {
	actions_row(key, &[Button {
		act:     "close",
		label:   &stencil_i18n::tr!("overlays_help.close"),
		keys:    &["escape"],
		hint:    "escape",
		primary: false,
	}])
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_window_shows_what_is_left_and_a_balance_only_its_amount() {
		let text = |meter: &QuotaMeter| {
			window(0, meter, Timestamp::UNIX_EPOCH)
				.to_json()
				.to_string()
		};
		let week = QuotaMeter {
			used_percent: Some(82.0),
			window: Some("P7D".to_owned()),
			..QuotaMeter::default()
		};
		let shown = text(&week);
		assert!(shown.contains("18%") && shown.contains("warning"), "{shown}");
		let counted =
			QuotaMeter { limit: Some(300.0), remaining: Some(0.0), ..QuotaMeter::default() };
		let shown = text(&counted);
		assert!(shown.contains("0%") && shown.contains("error"), "{shown}");
		let credits = QuotaMeter {
			remaining: Some(12.5),
			unit: Some("credits".to_owned()),
			..QuotaMeter::default()
		};
		let shown = text(&credits);
		assert!(shown.contains("12.5 credits") && !shown.contains("meter"), "{shown}");
	}
}
