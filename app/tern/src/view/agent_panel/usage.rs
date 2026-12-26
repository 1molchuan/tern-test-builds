//! AI usage in the navigator: under its button, each provider's limits as
//! the widget bar's feed reads them ([`feeds`](super::super::widgets)), a
//! line per window with the share spent and the time to its reset. The feed
//! runs while this shows, whether or not the bar holds a usage widget.

use jiff::Timestamp;
use stencil_i18n::tr;
use stencil_ui::{Document, NodeId, css::Length, ui};

use super::super::Tern;
use crate::usage::Provider;

/// The share past which a window warns.
const WARN: f32 = 0.75;

/// A provider's lines.
struct Limits {
	id:      String,
	name:    String,
	/// Its numbers are old: no newer report tells them.
	held:    bool,
	windows: Vec<Line>,
}

/// One window of a provider.
struct Line {
	name:  String,
	used:  f32,
	level: &'static str,
	/// Time to its reset, empty without one.
	reset: String,
}

impl Limits {
	fn of(p: &Provider, now: Timestamp) -> Self {
		Self {
			id:      p.id.clone(),
			name:    p.name.clone(),
			held:    p.held.is_some(),
			windows: p
				.headline()
				.into_iter()
				.map(|w| Line {
					name:  p.window_name(w, true),
					used:  w.used.clamp(0.0, 1.0),
					level: if w.used >= 1.0 {
						"spent"
					} else if w.used >= WARN {
						"high"
					} else {
						"ok"
					},
					reset: w
						.resets
						.map_or_else(String::new, |at| crate::usage::left(at, now)),
				})
				.collect(),
		}
	}
}

/// Draws the section into `slot`, away while the button is off.
pub(super) fn sync(app: &mut Tern, slot: NodeId) {
	let shown = app.agent_panel.usage;
	let feeds = &app.widgets.feeds;
	let now = stencil_time::clock::now();
	let limits: Vec<Limits> = if shown {
		feeds.providers().map(|p| Limits::of(p, now)).collect()
	} else {
		Vec::new()
	};
	let note = if limits.is_empty() && shown {
		match feeds.failure(None) {
			Some(why) => why.into_owned(),
			None if feeds.reported() => tr!("stage.agent_panel.no_usage").into_owned(),
			None => tr!("widgets.face.reading_usage_from_omp").into_owned(),
		}
	} else {
		String::new()
	};
	paint(&mut app.ui, slot, shown, &limits, &note);
}

fn paint(doc: &mut Document, slot: NodeId, shown: bool, limits: &[Limits], note: &str) {
	ui!(patch doc, slot =>
		<div class="ap-usage" hidden={!shown}>
			if !note.is_empty() {
				<div class="ap-usage-note">{note}</div>
			}
			for p in limits, key = p.id.clone() {
				<div class="ap-prov" class:held={p.held}>
					<div class="ap-prov-name">{p.name.as_str()}</div>
					for w in &p.windows, key = w.name.clone() {
						<div class="ap-win" data-level={w.level}>
							<span class="ap-win-name">{w.name.as_str()}</span>
							<span class="ap-win-bar"><i style:width={Length::Percent(w.used * 100.0)}/></span>
							<span class="ap-win-pct">{format!("{:.0}%", w.used * 100.0)}</span>
							<span class="ap-win-reset">{w.reset.as_str()}</span>
						</div>
					}
				</div>
			}
		</div>
	);
}

/// `n` tokens as a row tells them: `940`, `41K`, `1.2M`.
pub(super) fn tokens(n: u64) -> String {
	#[expect(clippy::cast_precision_loss, reason = "rounded to two digits")]
	let millions = n as f64 / 1e6;
	match n {
		0..1_000 => n.to_string(),
		1_000..999_500 => format!("{}K", (n + 500) / 1_000),
		_ => format!("{millions:.1}M"),
	}
}

#[cfg(test)]
mod tests {
	use super::tokens;

	#[test]
	fn tokens_round_to_the_unit_they_read_in() {
		let read = [0, 999, 1_000, 41_499, 199_500, 999_499, 999_500, 1_240_000].map(tokens);
		assert_eq!(read, ["0", "999", "1K", "41K", "200K", "999K", "1.0M", "1.2M"]);
	}
}
