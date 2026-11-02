//! Views: TSP nodes derived from the model.
//!
//! The transcript becomes the `main` region through [`Main`], which caches
//! each entry's node per revision:
//!
//! ```text
//! let cx = Context { cwd: &cwd, now: now_ms(), terminal: &lookup, name, version, logo, fork };
//! let view = View::new().main(main.nodes(&transcript, &cx)).dock(…);
//! ```
//!
//! - `cx.terminal(id)` returns a client terminal's `(output, exit, running)`
//!   (`Client::terminal`); call `Transcript::terminal_changed(id)` on
//!   `Event::Terminal` so the tool showing it rebuilds.
//! - `cx.now` is wall-clock ms (`transcript::now_ms`); running tools and
//!   thoughts send their `age` from it, Tern clocks them after.
//! - `cx.logo` is the blob id of the welcome logo: upload
//!   [`welcome::logo_svg`]'s bytes as `image/svg+xml`.
//! - `cx.fork`: settled assistant turns whose text carries a `messageId` show
//!   'Fork from here' (`Action::Card(CardAction::ForkHere, index)`;
//!   `Transcript::fork_point(index)` names the fork point).
//! - Handlers send `Msg::Transcript(Action)`: a tool fold
//!   (`Transcript::toggle`), the user card's Copy (`Transcript::user_text`,
//!   then OSC 52) and card buttons.

pub mod dock;
pub mod tools;
pub mod transcript;
pub mod welcome;

use std::path::Path;

use rustc_hash::{FxHashMap, FxHashSet};
use tern_sdk::ui::{self, Node, Span};

use crate::{
	model::{Attachment, CardAction, Entry},
	msg::Msg,
	transcript::{Cost, Transcript},
};

/// What a transcript node asks of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
	/// The user folded or unfolded the tool node `key`.
	Toggle {
		/// The node's fold key (a `toolCallId`, `<toolCallId>/agent`,
		/// `plan-<entry id>`, `<compactionId>/compaction`, `<planId>/plan`).
		key:       String,
		/// The new fold.
		collapsed: bool,
	},
	/// The user card at this entry index asked to copy its prompt.
	Copy(usize),
	/// A button on a transcript card, with the index of the entry holding
	/// it (the turn 'Fork from here' forks at).
	Card(CardAction, usize),
}

/// A client terminal's `(output, exit code, running)`, by terminal id.
pub type TerminalLookup<'a> = &'a dyn Fn(&str) -> Option<(String, Option<i32>, bool)>;

/// What entry views need from the app.
pub struct Context<'a> {
	/// The session's working directory (tool paths show relative to it).
	pub cwd:      &'a Path,
	/// Wall-clock ms.
	pub now:      u64,
	/// Client terminal output, for `terminal` tool content.
	pub terminal: TerminalLookup<'a>,
	/// The agent's name.
	pub name:     &'a str,
	/// The agent's version (`agentInfo.version`), or empty.
	pub version:  &'a str,
	/// The welcome logo's blob id.
	pub logo:     Option<&'a str>,
	/// The session can fork: settled turns offer 'Fork from here'.
	pub fork:     bool,
}

/// The `main` region's nodes, cached per entry revision.
#[derive(Default)]
pub struct Main {
	/// Entry id → (rev, node).
	cache: FxHashMap<u64, (u64, Node<Msg>)>,
	/// The [`Context::fork`] the cached nodes were built with.
	fork:  bool,
}

impl Main {
	/// An empty cache.
	pub fn new() -> Self {
		Self::default()
	}

	/// The children of `main`: one node per entry, keyed `e<id>`. Entries
	/// whose revision didn't move reuse their last node; the welcome card is
	/// rebuilt every time (it reads the context).
	pub fn nodes(&mut self, transcript: &Transcript, cx: &Context<'_>) -> Vec<Node<Msg>> {
		if cx.fork != self.fork {
			// Every turn's footer changes.
			self.cache.clear();
			self.fork = cx.fork;
		}
		let items = transcript.items();
		let mut out = Vec::with_capacity(items.len());
		for (index, item) in items.iter().enumerate() {
			if matches!(item.entry, Entry::Welcome) {
				out.push(welcome::node(&format!("e{}", item.id), cx));
				continue;
			}
			if let Some((rev, node)) = self.cache.get(&item.id)
				&& *rev == item.rev
			{
				out.push(node.clone());
				continue;
			}
			let node = transcript::entry(transcript, index, item, &format!("e{}", item.id), cx);
			self.cache.insert(item.id, (item.rev, node.clone()));
			out.push(node);
		}
		if self.cache.len() > items.len() {
			let live: FxHashSet<u64> = items.iter().map(|i| i.id).collect();
			self.cache.retain(|id, _| live.contains(id));
		}
		out
	}
}

/// `12s`, `3m 05s`, `1h 02m`: a duration as omp's turn footers write it.
pub fn duration(ms: u64) -> String {
	if ms < 1000 {
		return format!("{ms}ms");
	}
	let tenths = (ms + 50) / 100;
	if tenths < 600 {
		return if tenths < 100 {
			format!("{}.{}s", tenths / 10, tenths % 10)
		} else {
			format!("{}s", (tenths + 5) / 10)
		};
	}
	let s = (ms + 500) / 1000;
	let m = s / 60;
	if m < 60 {
		return format!("{m}m {:02}s", s % 60);
	}
	format!("{}h {:02}m", m / 60, m % 60)
}

/// `1.2K`, `34K`, `1.1M`.
pub fn compact(n: u64) -> String {
	/// `n / unit` with one decimal below 10 (`.0` dropped), else rounded.
	fn scaled(n: u64, unit: u64, suffix: char) -> String {
		let tenths = (n * 10 + unit / 2) / unit;
		if tenths < 100 {
			if tenths.is_multiple_of(10) {
				format!("{}{suffix}", tenths / 10)
			} else {
				format!("{}.{}{suffix}", tenths / 10, tenths % 10)
			}
		} else {
			format!("{}{suffix}", (n + unit / 2) / unit)
		}
	}
	match n {
		0..1000 => n.to_string(),
		1000..1_000_000 => scaled(n, 1000, 'K'),
		_ => scaled(n, 1_000_000, 'M'),
	}
}

/// An amount of money with its currency: `$0.42`, `€0.42`, `£0.42`; other
/// currencies after the amount (`0.42 CHF`). An empty currency is dollars.
pub fn money(cost: &Cost) -> String {
	let amount = cost.amount;
	let code = cost.currency.trim();
	let symbol = match code.to_ascii_uppercase().as_str() {
		"" | "USD" => Some('$'),
		"EUR" => Some('€'),
		"GBP" => Some('£'),
		_ => None,
	};
	match symbol {
		Some(symbol) => format!("{symbol}{amount:.2}"),
		None => format!("{amount:.2} {code}"),
	}
}

/// `512 B`, `1.2 KB`, `34 MB`: a byte count.
pub fn bytes(n: u64) -> String {
	match n {
		0..1024 => format!("{n} B"),
		1024..1_048_576 => scaled_bytes(n, 1024, "KB"),
		1_048_576..1_073_741_824 => scaled_bytes(n, 1_048_576, "MB"),
		_ => scaled_bytes(n, 1_073_741_824, "GB"),
	}
}

/// `n / unit` with one decimal below 10, else rounded, then `suffix`.
fn scaled_bytes(n: u64, unit: u64, suffix: &str) -> String {
	let tenths = (n * 10 + unit / 2) / unit;
	if tenths < 100 {
		format!("{}.{} {suffix}", tenths / 10, tenths % 10)
	} else {
		format!("{} {suffix}", (n + unit / 2) / unit)
	}
}

/// An attachment chip (role `omp.attachment`, key `key`): a file icon, the
/// name linking to its URI, its type and size muted after it.
pub fn attachment(a: &Attachment, key: String) -> Node<Msg> {
	let mut detail = Vec::with_capacity(2);
	if let Some(mime) = a.mime.as_deref().filter(|m| !m.is_empty()) {
		detail.push(mime.to_owned());
	}
	if let Some(size) = a.size {
		detail.push(bytes(size));
	}
	let mut row = ui::row()
		.key(key)
		.role("omp.attachment")
		.gap("xs")
		.align("center")
		.title(a.uri.as_str())
		.child(ui::icon("file").key("icon"))
		.child(
			ui::text(Span::new(a.name.as_str()).href(a.uri.as_str()))
				.key("name")
				.truncate("end"),
		);
	if !detail.is_empty() {
		row = row.child(ui::text(Span::new(detail.join(" · ")).style("muted")).key("detail"));
	}
	row.into()
}

/// `1,234,567`.
pub fn grouped(n: u64) -> String {
	let digits = n.to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3);
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}
