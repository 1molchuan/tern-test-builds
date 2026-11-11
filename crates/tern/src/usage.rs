//! The AI providers' usage limits as omp reports them (`omp usage --json`),
//! for the widget bar's `usage:<provider>` widgets ([`crate::widgets`]).
//!
//! omp pools each provider's accounts into `capacity` windows (how many
//! accounts' worth of a window is spent) and lists every account's limits in
//! `reports`. A [`Window`] is one pooled window, its reset taken from the
//! matching limits; a provider omp has no capacity for gets windows averaged
//! from its limits instead. `Fetcher` runs omp off the window's thread.

use std::time::Duration;

use jiff::Timestamp;
use serde_json::{Map, Value};

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub use self::fetcher::Fetcher;

/// Every provider omp reports usage limits for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
	/// The providers with a window, by display name.
	pub providers: Vec<Provider>,
}

impl Report {
	/// Provider `id`'s limits, when omp reports any.
	pub fn provider(&self, id: &str) -> Option<&Provider> {
		self.providers.iter().find(|p| p.id == id)
	}
}

/// One provider's usage windows.
#[derive(Clone, Debug, PartialEq)]
pub struct Provider {
	/// omp's id for it (`anthropic`), as in the widget id `usage:<id>`.
	pub id:      String,
	/// What the widget calls it (`Claude`).
	pub name:    String,
	/// Its windows: omp's capacity order, else shortest first.
	pub windows: Vec<Window>,
}

impl Provider {
	/// The windows a compact widget shows: those without a meter (all of
	/// them when every one has a meter); of them the timed ones (shortest
	/// first) when any, else all.
	pub fn headline(&self) -> Vec<&Window> {
		let unmetered = self.windows.iter().any(|w| w.meter.is_none());
		let mut shown: Vec<&Window> = self
			.windows
			.iter()
			.filter(|w| !unmetered || w.meter.is_none())
			.collect();
		if shown.iter().any(|w| w.duration.is_some()) {
			shown.retain(|w| w.duration.is_some());
			shown.sort_by_key(|w| w.duration);
		}
		shown
	}

	/// The fullest headline window's share (0 without one).
	pub fn peak(&self) -> f32 {
		self.headline().iter().map(|w| w.used).fold(0.0, f32::max)
	}
}

/// One usage window of a provider, pooled over its accounts.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
	/// Its compact name: `5h`, `7d`, `30d`, `Monthly`.
	pub label:    String,
	/// How long it runs, when it is timed.
	pub duration: Option<Duration>,
	/// The model- or product-specific meter it counts (`fable`, `chat`), if
	/// any.
	pub meter:    Option<String>,
	/// The share spent, 0–1, pooled over the accounts.
	pub used:     f32,
	/// The soonest future reset among the window's limits.
	pub resets:   Option<Timestamp>,
	/// How many accounts it pools.
	pub accounts: u32,
}

/// Why `omp usage --json`'s output does not read as a [`Report`].
#[derive(Debug, thiserror::Error)]
pub enum UsageError {
	/// It is not JSON.
	#[error("not JSON: {0}")]
	Json(#[from] serde_json::Error),
	/// It is JSON but not an object.
	#[error("not a usage report: not a JSON object")]
	NotObject,
}

/// Reads `omp usage --json`'s output. Entries that don't read (a capacity
/// window without accounts, a limit that isn't an object) are left out one
/// by one, as are providers left without a window.
///
/// # Errors
/// When `json` is not JSON, or not an object.
pub fn parse(json: &[u8]) -> Result<Report, UsageError> {
	let doc: Value = serde_json::from_slice(json)?;
	let doc = doc.as_object().ok_or(UsageError::NotObject)?;
	let now = doc.get("generatedAt").and_then(timestamp);
	let limits = limits(doc);
	let capacity = doc.get("capacity").and_then(Value::as_object);

	let mut ids: Vec<&str> = capacity
		.into_iter()
		.flat_map(|c| c.keys().map(String::as_str))
		.chain(limits.iter().map(|l| l.provider))
		.filter(|id| !id.is_empty())
		.collect();
	ids.sort_unstable();
	ids.dedup();

	let mut providers: Vec<Provider> = ids
		.into_iter()
		.filter_map(|id| {
			let own: Vec<&Limit<'_>> = limits.iter().filter(|l| l.provider == id).collect();
			let windows = match capacity.and_then(|c| c.get(id)).and_then(Value::as_array) {
				Some(entries) => pooled(entries, &own, now),
				None => derived(&own, now),
			};
			(!windows.is_empty()).then(|| Provider {
				id: id.to_owned(),
				name: display_name(id),
				windows,
			})
		})
		.collect();
	providers.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
	Ok(Report { providers })
}

/// Time until `at` from `now`, as the widget says it: "4d 3h", "2h 5m",
/// "12m", "<1m" (past: "now"). Units are whole and rounded down; from a day
/// on the minutes are dropped.
pub fn left(at: Timestamp, now: Timestamp) -> String {
	let secs = at.duration_since(now).as_secs();
	if secs <= 0 {
		return String::from("now");
	}
	let (days, hours, minutes) = (secs / 86_400, secs % 86_400 / 3_600, secs % 3_600 / 60);
	if days > 0 {
		format!("{days}d {hours}h")
	} else if hours > 0 {
		format!("{hours}h {minutes}m")
	} else if minutes > 0 {
		format!("{minutes}m")
	} else {
		String::from("<1m")
	}
}

/// What the widget calls provider `id`: a known product name, else the id
/// title-cased on `-` (`acme-cloud`: `Acme Cloud`).
fn display_name(id: &str) -> String {
	let known = match id {
		"anthropic" => "Claude",
		"openai-codex" => "Codex",
		"github-copilot" => "Copilot",
		"google-antigravity" => "Antigravity",
		"google-gemini-cli" => "Gemini CLI",
		"xai-oauth" => "Grok",
		"zai" => "Z.ai",
		"cursor" => "Cursor",
		"devin" => "Devin",
		"ollama-cloud" => "Ollama Cloud",
		_ => {
			return id
				.split('-')
				.filter(|word| !word.is_empty())
				.map(|word| {
					let mut chars = word.chars();
					chars
						.next()
						.map_or_default(|first| first.to_uppercase().chain(chars).collect::<String>())
				})
				.collect::<Vec<_>>()
				.join(" ");
		},
	};
	String::from(known)
}

/// One account's limit from `reports`, as much of it as windows use.
struct Limit<'a> {
	provider: &'a str,
	/// `scope.tier`: the meter it counts, if any.
	tier:     Option<&'a str>,
	/// `window.id`.
	id:       Option<&'a str>,
	/// `window.label`.
	label:    Option<&'a str>,
	/// `window.durationMs`.
	duration: Option<u64>,
	resets:   Option<Timestamp>,
	/// The share spent: `amount.usedFraction`, else `used / limit`.
	used:     Option<f32>,
}

impl Limit<'_> {
	/// Whether the limit counts capacity window `word` lasting `duration`:
	/// the same duration when both have one, else the same name.
	fn counts(&self, duration: Option<u64>, word: &str) -> bool {
		match (duration, self.duration) {
			(Some(a), Some(b)) => a == b,
			_ => [self.label, self.id]
				.into_iter()
				.flatten()
				.any(|name| name.eq_ignore_ascii_case(word)),
		}
	}
}

/// Every account's limits from `reports`.
fn limits(doc: &Map<String, Value>) -> Vec<Limit<'_>> {
	let reports = doc.get("reports").and_then(Value::as_array);
	reports
		.into_iter()
		.flatten()
		.filter_map(Value::as_object)
		.flat_map(|report| {
			let provider = report.get("provider").and_then(Value::as_str);
			let limits = report.get("limits").and_then(Value::as_array);
			limits
				.into_iter()
				.flatten()
				.filter_map(move |limit| self::limit(provider, limit.as_object()?))
		})
		.collect()
}

/// `limit` of `provider`'s report; `None` when it names no provider.
fn limit<'a>(provider: Option<&'a str>, limit: &'a Map<String, Value>) -> Option<Limit<'a>> {
	let scope = limit.get("scope").and_then(Value::as_object);
	let field = |object: Option<&'a Map<String, Value>>, key: &str| {
		object.and_then(|o| o.get(key)).and_then(Value::as_str)
	};
	let window = limit.get("window").and_then(Value::as_object);
	let amount = limit.get("amount").and_then(Value::as_object);
	let number = |key: &str| amount.and_then(|a| a.get(key)).and_then(Value::as_f64);
	let used = number("usedFraction").or_else(|| {
		let cap = number("limit").filter(|cap| *cap > 0.0)?;
		Some(number("used")? / cap)
	});
	Some(Limit {
		provider: provider.or_else(|| field(scope, "provider"))?,
		tier:     field(scope, "tier").filter(|t| !t.is_empty()),
		id:       field(window, "id"),
		label:    field(window, "label"),
		duration: window.and_then(|w| w.get("durationMs")).and_then(millis),
		resets:   window.and_then(|w| w.get("resetsAt")).and_then(timestamp),
		used:     used.filter(|u| u.is_finite()).map(|u| u as f32),
	})
}

/// The windows of a provider's `capacity` entries, their resets from its
/// limits `own`.
fn pooled(entries: &[Value], own: &[&Limit<'_>], now: Option<Timestamp>) -> Vec<Window> {
	entries
		.iter()
		.filter_map(Value::as_object)
		.filter_map(|entry| {
			let word = entry
				.get("window")
				.and_then(Value::as_str)
				.filter(|w| !w.is_empty())?;
			let accounts = entry
				.get("accounts")
				.and_then(Value::as_u64)
				.filter(|n| *n > 0)?;
			let spent = entry
				.get("usedAccounts")
				.and_then(Value::as_f64)
				.filter(|n| n.is_finite())?;
			let duration = entry.get("durationMs").and_then(millis);
			let meter = entry
				.get("meter")
				.and_then(Value::as_str)
				.filter(|m| !m.is_empty());
			let counted: Vec<&Limit<'_>> = own
				.iter()
				.copied()
				.filter(|l| l.counts(duration, word))
				.collect();
			let metered = counted.iter().any(|l| l.tier == meter);
			let resets = soonest(counted.into_iter().filter(|l| !metered || l.tier == meter), now);
			Some(Window {
				label: compact(duration, word),
				duration: duration.map(Duration::from_millis),
				meter: meter.map(str::to_owned),
				used: share(spent / accounts as f64),
				resets,
				accounts: u32::try_from(accounts).unwrap_or(u32::MAX),
			})
		})
		.collect()
}

/// A provider's windows from its limits `own` alone: those without a tier,
/// grouped by window (its duration, else its id), shortest first and the
/// untimed after.
fn derived<'a>(own: &[&'a Limit<'a>], now: Option<Timestamp>) -> Vec<Window> {
	/// What sets a limit's window apart: its duration, else its id.
	#[derive(PartialEq)]
	enum Key<'a> {
		Timed(u64),
		Named(&'a str),
	}
	let mut groups: Vec<(Key<'a>, &'a str, Vec<&'a Limit<'a>>)> = Vec::new();
	for &limit in own {
		let key = match (limit.duration, limit.id) {
			(Some(ms), _) => Key::Timed(ms),
			(None, Some(id)) => Key::Named(id),
			(None, None) => continue,
		};
		if limit.tier.is_some() || limit.used.is_none() {
			continue;
		}
		match groups.iter_mut().find(|(k, ..)| *k == key) {
			Some((.., members)) => members.push(limit),
			None => groups.push((key, limit.label.or(limit.id).unwrap_or_default(), vec![limit])),
		}
	}
	groups.sort_by_key(|(key, ..)| match key {
		Key::Timed(ms) => (false, *ms),
		Key::Named(_) => (true, 0),
	});
	groups
		.into_iter()
		.map(|(key, name, members)| {
			let duration = match key {
				Key::Timed(ms) => Some(ms),
				Key::Named(_) => None,
			};
			let total: f64 = members.iter().filter_map(|l| l.used).map(f64::from).sum();
			Window {
				label:    compact(duration, name),
				duration: duration.map(Duration::from_millis),
				meter:    None,
				used:     share(total / members.len() as f64),
				resets:   soonest(members.iter().copied(), now),
				accounts: u32::try_from(members.len()).unwrap_or(u32::MAX),
			}
		})
		.collect()
}

/// The soonest reset of `limits` after `now`.
fn soonest<'a, 'b: 'a>(
	limits: impl Iterator<Item = &'a Limit<'b>>,
	now: Option<Timestamp>,
) -> Option<Timestamp> {
	limits
		.filter_map(|l| l.resets)
		.filter(|at| now.is_none_or(|now| *at > now))
		.min()
}

/// A window's compact name: its whole days or hours (`7d`, `5h`), else
/// `word` as omp gives it.
fn compact(duration_ms: Option<u64>, word: &str) -> String {
	const HOUR: u64 = 3_600_000;
	const DAY: u64 = 24 * HOUR;
	match duration_ms {
		Some(ms) if ms % DAY == 0 => format!("{}d", ms / DAY),
		Some(ms) if ms % HOUR == 0 => format!("{}h", ms / HOUR),
		_ => word.to_owned(),
	}
}

/// `share` as a 0–1 fraction.
const fn share(share: f64) -> f32 {
	if share.is_finite() {
		share.clamp(0.0, 1.0) as f32
	} else {
		0.0
	}
}

/// A positive whole number of milliseconds.
fn millis(value: &Value) -> Option<u64> {
	value.as_u64().filter(|ms| *ms > 0)
}

/// A time omp gives as Unix milliseconds (or, leniently, an RFC 3339
/// string).
fn timestamp(value: &Value) -> Option<Timestamp> {
	match value {
		Value::Number(n) => {
			let ms = n.as_i64().or_else(|| {
				n.as_f64()
					.filter(|f| f.is_finite() && f.abs() < 9.0e15)
					.map(|f| f as i64)
			})?;
			Timestamp::from_millisecond(ms).ok()
		},
		Value::String(s) => s.parse().ok(),
		_ => None,
	}
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod fetcher {
	use std::{
		io::{ErrorKind, Read},
		process::Stdio,
		thread::JoinHandle,
		time::{Duration, Instant},
	};

	use flume::{Receiver, TryRecvError};
	use stencil_thread::{Builder, Qos, Wake};

	use super::{Report, parse};

	/// How long one omp run may take before it is killed.
	const LIMIT: Duration = Duration::from_secs(60);
	/// How often a run is checked for having ended.
	const POLL: Duration = Duration::from_millis(50);
	/// What the widget says when there is no omp to run.
	const NOT_INSTALLED: &str = "omp isn't installed";

	/// A run's outcome: the report, or what the widget says instead.
	type Outcome = Result<Report, String>;

	/// Runs `omp usage --json` off the window's thread, one run at a time.
	pub struct Fetcher {
		/// Wakes the window when a run ends.
		wake: Wake,
		/// The run started last, until its outcome is taken.
		run:  Option<Receiver<Outcome>>,
	}

	impl Fetcher {
		/// A fetcher that wakes `wake` when a run ends.
		pub const fn new(wake: Wake) -> Self {
			Self { wake, run: None }
		}

		/// Starts a run unless one runs; `fresh` drops omp's cached reports
		/// first (`omp usage invalidate`).
		pub fn fetch(&mut self, fresh: bool) {
			if self.busy() {
				return;
			}
			let (tx, rx) = flume::bounded(1);
			let failed = tx.clone();
			let wake = self.wake.clone();
			let started = Builder::new("tern-usage", Qos::Utility).spawn(move || {
				let _ = tx.send(run(fresh));
				wake.wake();
			});
			if let Err(error) = started {
				tracing::warn!(%error, "cannot start a thread for omp usage");
				let _ = failed.send(Err(String::from("can't run omp")));
				self.wake.wake();
			}
			self.run = Some(rx);
		}

		/// Whether a run is under way.
		pub fn busy(&self) -> bool {
			self
				.run
				.as_ref()
				.is_some_and(|rx| rx.is_empty() && !rx.is_disconnected())
		}

		/// The last finished run's outcome, once (`Err`: what the widget
		/// says, e.g. "omp isn't installed", omp's first stderr line).
		pub fn take(&mut self) -> Option<Result<Report, String>> {
			let outcome = match self.run.as_ref()?.try_recv() {
				Ok(outcome) => outcome,
				Err(TryRecvError::Empty) => return None,
				Err(TryRecvError::Disconnected) => Err(String::from("omp usage stopped")),
			};
			self.run = None;
			Some(outcome)
		}
	}

	/// One run: `omp usage invalidate` first when `fresh`, then `omp usage
	/// --json`, read.
	fn run(fresh: bool) -> Outcome {
		if fresh {
			// A stale report still beats none.
			let _ = output(&["usage", "invalidate"]);
		}
		let json = output(&["usage", "--json"])?;
		parse(&json).map_err(|error| {
			tracing::warn!(%error, "omp's usage report does not read");
			String::from("omp's usage report didn't read")
		})
	}

	/// What omp run with `args` prints, within [`LIMIT`].
	fn output(args: &[&str]) -> Result<Vec<u8>, String> {
		let Some(mut command) = crate::omp::command() else {
			tracing::warn!(?args, "omp isn't installed");
			return Err(String::from(NOT_INSTALLED));
		};
		command
			.args(args)
			.stdin(Stdio::null())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped());
		let mut child = command.spawn().map_err(|error| {
			tracing::warn!(%error, ?args, "cannot start omp");
			match error.kind() {
				ErrorKind::NotFound => String::from(NOT_INSTALLED),
				_ => format!("can't run omp: {error}"),
			}
		})?;
		// Read while it runs: a report outgrows the pipe's buffer.
		let stdout = drain(child.stdout.take());
		let stderr = drain(child.stderr.take());
		let deadline = Instant::now() + LIMIT;
		let status = loop {
			match child.try_wait() {
				Ok(Some(status)) => break status,
				Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
				ended => {
					let _ = child.kill();
					let _ = child.wait();
					return Err(if let Err(error) = ended {
						tracing::warn!(%error, ?args, "lost track of omp");
						format!("can't run omp: {error}")
					} else {
						tracing::warn!(?args, "omp took over {LIMIT:?}; stopped it");
						String::from("omp didn't answer")
					});
				},
			}
		};
		let joined =
			|pipe: Option<JoinHandle<Vec<u8>>>| pipe.and_then(|p| p.join().ok()).unwrap_or_default();
		let (out, err) = (joined(stdout), joined(stderr));
		if !status.success() {
			tracing::warn!(%status, ?args, "omp failed");
			let err = String::from_utf8_lossy(&err);
			return Err(
				err.lines()
					.map(str::trim)
					.find(|line| !line.is_empty())
					.map_or_else(|| format!("omp failed ({status})"), str::to_owned),
			);
		}
		Ok(out)
	}

	/// Reads `pipe` to its end on a thread of its own.
	fn drain(pipe: Option<impl Read + Send + 'static>) -> Option<JoinHandle<Vec<u8>>> {
		let mut pipe = pipe?;
		Builder::new("tern-usage-pipe", Qos::Utility)
			.spawn(move || {
				let mut read = Vec::new();
				let _ = pipe.read_to_end(&mut read);
				read
			})
			.ok()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const HOUR: i64 = 3_600_000;
	const NOW: i64 = 1_800_000_000_000;

	/// A trimmed `omp usage --json`: two Claude accounts, a Copilot and a
	/// Codex account, and a provider omp has no capacity for.
	const SAMPLE: &str = r#"{
		"generatedAt": 1800000000000,
		"capacity": {
			"anthropic": [
				{"window": "5h", "durationMs": 18000000, "accounts": 2, "usedAccounts": 0.5},
				{"window": "7d", "durationMs": 604800000, "accounts": 2, "usedAccounts": 2.4},
				{"window": "7d", "durationMs": 604800000, "meter": "fable", "accounts": 2, "usedAccounts": 1},
				{"window": "extra", "accounts": 1, "usedAccounts": 0.1},
				"bogus",
				{"window": "1d", "durationMs": 86400000, "usedAccounts": 1}
			],
			"github-copilot": [{"window": "Monthly", "accounts": 1, "usedAccounts": 0.25}],
			"openai-codex": [
				{"window": "7d", "durationMs": 604800000, "meter": "chat", "accounts": 1, "usedAccounts": 0.4}
			]
		},
		"reports": [
			{"provider": "anthropic", "limits": [
				{"id": "anthropic:5h", "scope": {"provider": "anthropic", "windowId": "5h"},
				 "window": {"id": "5h", "label": "5 Hour", "durationMs": 18000000, "resetsAt": 1800010800000},
				 "amount": {"usedFraction": 0.5}},
				{"id": "anthropic:7d", "scope": {"provider": "anthropic", "windowId": "7d"},
				 "window": {"id": "7d", "label": "7 Day", "durationMs": 604800000, "resetsAt": 1799996400000},
				 "amount": {"usedFraction": 1}},
				{"id": "anthropic:7d:fable", "scope": {"provider": "anthropic", "windowId": "7d", "tier": "fable"},
				 "window": {"id": "7d", "label": "7 Day", "durationMs": 604800000, "resetsAt": 1800007200000},
				 "amount": {"usedFraction": 0.6}},
				null
			]},
			{"provider": "anthropic", "limits": [
				{"id": "anthropic:5h", "scope": {"provider": "anthropic", "windowId": "5h"},
				 "window": {"id": "5h", "label": "5 Hour", "durationMs": 18000000, "resetsAt": 1800007200000},
				 "amount": {"usedFraction": 0}},
				{"id": "anthropic:7d", "scope": {"provider": "anthropic", "windowId": "7d"},
				 "window": {"id": "7d", "label": "7 Day", "durationMs": 604800000, "resetsAt": 1800036000000},
				 "amount": {"usedFraction": 1}},
				{"id": "anthropic:7d:fable", "scope": {"provider": "anthropic", "windowId": "7d", "tier": "fable"},
				 "window": {"id": "7d", "label": "7 Day", "durationMs": 604800000, "resetsAt": 1800018000000},
				 "amount": {"usedFraction": 0.4}},
				{"id": "anthropic:extra", "scope": {"provider": "anthropic"}, "amount": {"usedFraction": 0.1}}
			]},
			{"provider": "github-copilot", "limits": [
				{"id": "copilot:premium", "scope": {"provider": "github-copilot", "tier": "individual"},
				 "window": {"id": "monthly", "label": "Monthly", "resetsAt": 1800360000000},
				 "amount": {"used": 5, "limit": 20}}
			]},
			{"provider": "openai-codex", "limits": [
				{"id": "openai-codex:primary", "scope": {"provider": "openai-codex", "windowId": "7d"},
				 "window": {"id": "7d", "label": "7 days", "durationMs": 604800000, "resetsAt": 1800028800000},
				 "amount": {"usedFraction": 0.4}}
			]},
			{"provider": "acme-cloud", "limits": [
				{"id": "acme:5h", "scope": {"provider": "acme-cloud"},
				 "window": {"id": "5h", "label": "5 Hours", "durationMs": 18000000, "resetsAt": 1800014400000},
				 "amount": {"usedFraction": 0.2}},
				{"id": "acme:month", "scope": {"provider": "acme-cloud"},
				 "window": {"id": "monthly", "label": "Monthly"},
				 "amount": {"used": 50, "limit": 200}},
				{"id": "acme:5h:pro", "scope": {"provider": "acme-cloud", "tier": "pro"},
				 "window": {"id": "5h", "label": "5 Hours", "durationMs": 18000000, "resetsAt": 1800003600000},
				 "amount": {"usedFraction": 0.9}},
				{"id": "acme:loose", "scope": {"provider": "acme-cloud"}, "amount": {"usedFraction": 0.9}}
			]},
			{"provider": "acme-cloud", "limits": [
				{"id": "acme:5h", "scope": {"provider": "acme-cloud"},
				 "window": {"id": "5h", "label": "5 Hours", "durationMs": 18000000, "resetsAt": 1800010800000},
				 "amount": {"usedFraction": 0.4}}
			]},
			{"provider": "ollama-cloud", "limits": []},
			42
		]
	}"#;

	fn at(hours: i64) -> Option<Timestamp> {
		Some(Timestamp::from_millisecond(NOW + hours * HOUR).expect("a valid time"))
	}

	fn report() -> Report {
		parse(SAMPLE.as_bytes()).expect("the sample reads")
	}

	fn labels(windows: &[&Window]) -> Vec<String> {
		windows.iter().map(|w| w.label.clone()).collect()
	}

	#[test]
	fn providers_without_windows_are_left_out_and_the_rest_sorted_by_name() {
		let report = report();
		let names: Vec<&str> = report.providers.iter().map(|p| p.name.as_str()).collect();
		assert_eq!(names, ["Acme Cloud", "Claude", "Codex", "Copilot"]);
	}

	#[test]
	fn capacity_pools_accounts_and_skips_entries_that_dont_read() {
		let report = report();
		let claude = report.provider("anthropic").expect("claude");
		let pooled: Vec<(&str, Option<&str>, f32, u32)> = claude
			.windows
			.iter()
			.map(|w| (w.label.as_str(), w.meter.as_deref(), w.used, w.accounts))
			.collect();
		assert_eq!(pooled, [
			("5h", None, 0.25, 2),
			("7d", None, 1.0, 2),
			("7d", Some("fable"), 0.5, 2),
			("extra", None, 0.1, 1),
		]);
		assert_eq!(claude.windows[1].duration, Some(Duration::from_hours(7 * 24)));
		assert_eq!(claude.windows[3].duration, None);
	}

	#[test]
	fn resets_are_the_soonest_future_one_of_the_matching_tier() {
		let report = report();
		let claude = report.provider("anthropic").expect("claude");
		let resets: Vec<_> = claude.windows.iter().map(|w| w.resets).collect();
		// 5h: the sooner account; 7d: the past reset ignored, fable's sooner
		// one not counted; fable: its own; extra: no limit has its window.
		assert_eq!(resets, [at(2), at(10), at(2), None]);
		// By label when untimed; a meter no limit has counts all its limits.
		let copilot = report.provider("github-copilot").expect("copilot");
		assert_eq!(copilot.windows[0].resets, at(100));
		let codex = report.provider("openai-codex").expect("codex");
		assert_eq!(codex.windows[0].resets, at(8));
	}

	#[test]
	fn headlines_skip_meters_and_prefer_timed_windows() {
		let report = report();
		let claude = report.provider("anthropic").expect("claude");
		assert_eq!(labels(&claude.headline()), ["5h", "7d"]);
		assert!((claude.peak() - 1.0).abs() < f32::EPSILON);
		let copilot = report.provider("github-copilot").expect("copilot");
		assert_eq!(labels(&copilot.headline()), ["Monthly"]);
		// Every window metered: they all head.
		let codex = report.provider("openai-codex").expect("codex");
		assert_eq!(labels(&codex.headline()), ["7d"]);
		assert!((codex.peak() - 0.4).abs() < 1e-6);
	}

	#[test]
	fn without_capacity_windows_average_untiered_limits() {
		let report = report();
		let acme = report.provider("acme-cloud").expect("acme");
		let derived: Vec<(&str, f32, u32, Option<Timestamp>)> = acme
			.windows
			.iter()
			.map(|w| (w.label.as_str(), w.used, w.accounts, w.resets))
			.collect();
		assert_eq!(derived.len(), 2);
		assert_eq!((derived[0].0, derived[0].2, derived[0].3), ("5h", 2, at(3)));
		assert!((derived[0].1 - 0.3).abs() < 1e-6);
		assert_eq!(derived[1], ("Monthly", 0.25, 1, None));
		assert_eq!(labels(&acme.headline()), ["5h"]);
	}

	#[test]
	fn only_json_objects_read() {
		assert!(matches!(parse(b"[]"), Err(UsageError::NotObject)));
		assert!(matches!(parse(b"omp: command failed"), Err(UsageError::Json(_))));
		assert_eq!(parse(b"{}").expect("empty"), Report::default());
	}

	#[test]
	fn time_left_rounds_down_and_drops_minutes_from_a_day() {
		let now = Timestamp::from_millisecond(NOW).expect("a valid time");
		let left = |secs: i64| left(now + jiff::SignedDuration::from_secs(secs), now);
		assert_eq!(left(-5), "now");
		assert_eq!(left(0), "now");
		assert_eq!(left(59), "<1m");
		assert_eq!(left(60), "1m");
		assert_eq!(left(3_599), "59m");
		assert_eq!(left(3_600), "1h 0m");
		assert_eq!(left(2 * 3_600 + 5 * 60 + 59), "2h 5m");
		assert_eq!(left(86_399), "23h 59m");
		assert_eq!(left(86_400), "1d 0h");
		assert_eq!(left(4 * 86_400 + 3 * 3_600 + 59 * 60), "4d 3h");
	}
}
