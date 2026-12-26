//! AI usage in the navigator, under its button. First what the window's
//! chats spent, as their agents tell it: the tokens and the cost of them all,
//! then of each folder's where there are several. Then each provider's limits
//! as the widget bar's feed reads them ([`feeds`](super::super::widgets)), a
//! line per window with the share spent and the time to its reset. The feed
//! runs while this shows, whether or not the bar holds a usage widget.

use jiff::Timestamp;
use stencil_i18n::tr;
use stencil_ui::{Document, NodeId, css::Length, ui};

use super::{super::Tern, Folder, Workspace};
use crate::usage::Provider;

/// The share past which a window warns.
const WARN: f32 = 0.75;

/// What chats spent over their sessions, as far as their agents tell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Spent {
	pub chats:  usize,
	/// Zero where none tells its tokens.
	pub tokens: u64,
	/// Cents of a dollar, zero where none tells a cost in dollars.
	pub cents:  u64,
}

impl Spent {
	pub const fn add(&mut self, more: Self) {
		self.chats += more.chats;
		self.tokens += more.tokens;
		self.cents += more.cents;
	}

	/// Whether any of the chats told a figure.
	const fn told(self) -> bool {
		self.tokens > 0 || self.cents > 0
	}

	fn tokens(self) -> String {
		if self.tokens > 0 {
			tokens(self.tokens)
		} else {
			String::new()
		}
	}

	fn cost(self) -> String {
		if self.cents > 0 {
			format!("${}.{:02}", self.cents / 100, self.cents % 100)
		} else {
			String::new()
		}
	}
}

/// What one folder's chats spent.
pub(super) struct Project {
	key:   Folder,
	name:  String,
	/// The folder it is in, when another shown has its name.
	hint:  String,
	spent: Spent,
}

impl Project {
	pub fn of(folder: &Workspace) -> Self {
		let mut spent = Spent::default();
		for row in &folder.rows {
			spent.add(row.spent);
		}
		Self { key: folder.key.clone(), name: folder.name.clone(), hint: folder.hint.clone(), spent }
	}
}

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
	let projects = &app.agent_panel.spending;
	let mut all = Spent::default();
	for project in projects {
		all.add(project.spent);
	}
	// The chats' spending stands for the limits no account reports, and
	// for an omp that isn't there to ask: only one that failed is told then.
	let note = if !shown || !limits.is_empty() || (all.told() && feeds.missing()) {
		String::new()
	} else {
		match feeds.failure(None) {
			Some(why) => why,
			None if feeds.reported() => tr!("stage.agent_panel.no_usage").into_owned(),
			None => tr!("widgets.face.reading_usage_from_omp").into_owned(),
		}
	};
	let total = if all.told() {
		let chats = tr!("stage.agent_panel.chats", count = all.chats);
		let tokens = Some(all.tokens())
			.filter(|told| !told.is_empty())
			.map(|count| tr!("stage.agent_panel.tokens", count = count));
		let parts = [Some(chats), tokens, Some(all.cost()).filter(|told| !told.is_empty())];
		parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
	} else {
		String::new()
	};
	// One folder's is the total again.
	let split: &[Project] = if projects.len() > 1 { projects } else { &[] };
	paint(&mut app.ui, slot, shown, &total, split, &limits, &note);
}

fn paint(
	doc: &mut Document,
	slot: NodeId,
	shown: bool,
	total: &str,
	projects: &[Project],
	limits: &[Limits],
	note: &str,
) {
	ui!(patch doc, slot =>
		<div class="ap-usage" hidden={!shown}>
			if !total.is_empty() {
				<div class="ap-spend">
					<div class="ap-spend-total">{total}</div>
					for p in projects.iter().filter(|p| p.spent.told()), key = p.key.clone() {
						<div class="ap-spend-row">
							<span class="ap-spend-name">{p.name.as_str()}</span>
							if !p.hint.is_empty() {
								<span class="ap-spend-hint">{p.hint.as_str()}</span>
							}
							<span class="ap-spend-tokens">{p.spent.tokens()}</span>
							<span class="ap-spend-cost">{p.spent.cost()}</span>
						</div>
					}
				</div>
			}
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
