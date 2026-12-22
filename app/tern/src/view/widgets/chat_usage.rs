//! Observe the ACP chat's retained dock, including the copy a remote
//! daemon already mirrors. Older chats simply have no quota property.

use std::time::Duration;

use jiff::Timestamp;
use serde::Deserialize as _;
use serde_json::Value;
use tern_acpchat::quota::{PROP, Snapshot};

use super::{ChatReading, Feeds, Tern, hosts};
use crate::usage::{Account, Cell, HOLD, Provider, Window};

pub(in crate::view::widgets) fn observe(app: &mut Tern) {
	let feeds = &mut app.widgets.feeds;
	if feeds.fixture {
		return;
	}
	let now = stencil_time::clock::now();
	let session = &app.session;
	let live = session.panes.iter().filter_map(|pane| {
		let surface = pane.term.as_ref()?.screen().surfaces().active_inline()?;
		if surface.id() != "acp" || surface.state() != stencil_term::SurfaceState::Live {
			return None;
		}
		let host = hosts::host_of(pane.id);
		let name = if hosts::on_this_machine(host) {
			None
		} else {
			session.screen_client(host)?;
			Some(session.host(host)?.name.as_str())
		};
		let prop = surface.doc().get("dock")?.prop(PROP);
		Some((pane.id, name, prop))
	});
	feeds.observe_chats(live, now);
}

impl Feeds {
	fn observe_chats<'a>(
		&mut self,
		live: impl Iterator<Item = (u64, Option<&'a str>, Option<&'a Value>)>,
		now: Timestamp,
	) {
		// Mark everything absent first. Only the original timestamp is ever
		// used for ageing, so a reconnect cannot renew a reading.
		for chat in &mut self.chats {
			chat.provider.held = Some(chat.read);
		}
		for (pane, host, prop) in live {
			let Some(prop) = prop else {
				// A live dock dropping its reading (e.g. on sign-out) is different
				// from a chat going away. Don't retain a previous identity there.
				self.chats.retain(|c| c.pane != pane);
				continue;
			};
			let Some(read) = prop
				.get("at")
				.and_then(Value::as_i64)
				.and_then(|ms| Timestamp::from_millisecond(ms).ok())
			else {
				continue;
			};
			if let Some(chat) = self.chats.iter_mut().find(|c| c.pane == pane) {
				if chat.read == read
					&& chat.provider.accounts[0].who.as_deref()
						== prop.get("account").and_then(Value::as_str)
					&& chat.provider.id
						== prop
							.get("provider")
							.and_then(Value::as_str)
							.unwrap_or_default()
				{
					chat.provider.held = None;
					continue;
				}
				self.chats.retain(|c| c.pane != pane);
			}
			if let Ok(snapshot) = Snapshot::deserialize(prop)
				&& let Some(provider) = provider(snapshot, host, read)
			{
				self.chats.push(ChatReading { pane, read, provider });
			}
		}
		self
			.chats
			.retain(|c| c.provider.held.is_none() || now.duration_since(c.read) <= HOLD);
	}
}

fn provider(snapshot: Snapshot, host: Option<&str>, read: Timestamp) -> Option<Provider> {
	if snapshot.meters.is_empty() || snapshot.provider.is_empty() {
		return None;
	}
	let mut windows = Vec::with_capacity(snapshot.meters.len());
	let mut cells = Vec::with_capacity(snapshot.meters.len());
	for m in snapshot.meters {
		let duration = m
			.window
			.as_deref()
			.and_then(|s| s.parse::<jiff::Span>().ok())
			.and_then(|s| {
				s.to_duration(jiff::SpanRelativeTo::days_are_24_hours())
					.ok()
			})
			.and_then(|d| Duration::try_from(d).ok())
			.filter(|d| !d.is_zero());
		let label = match duration.map(|d| d.as_secs()) {
			Some(s) if s % 86400 == 0 => format!("{}d", s / 86400),
			Some(s) if s % 3600 == 0 => format!("{}h", s / 3600),
			_ => m
				.label
				.or(m.window)
				.or_else(|| m.pool.clone())
				.unwrap_or_else(|| snapshot.name.clone()),
		};
		let used = m.used.clamp(0., 1.) as f32;
		let resets = m
			.reset
			.and_then(|s| Timestamp::from_second(s).ok())
			.filter(|at| *at > read);
		windows.push(Window {
			label,
			duration,
			meter: m.pool,
			model: None,
			used,
			resets,
			accounts: 1,
		});
		cells.push(Some(Cell { used, resets, exhausted: m.exhausted, amount: None, pace: None }));
	}
	let mut name = snapshot.name;
	if let Some(host) = host {
		name.push_str(" · ");
		name.push_str(host);
	}
	Some(Provider {
		id: snapshot.provider,
		name,
		windows,
		accounts: vec![Account {
			who: snapshot.account,
			plan: snapshot.plan,
			fetched: Some(read),
			cells,
		}],
		quiet: Vec::new(),
		held: None,
	})
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;
	use crate::{usage::Report, view::widgets::feeds::Source};

	fn snapshot(provider: &str, at: i64, account: Option<&str>, used: f64) -> Value {
		json!({"provider":provider,"name":"Agent","at":at,"account":account,"meters":[
 {"window":"PT5H","used":used,"reset":2_100_000_000,"exhausted":false},
 {"window":"P7D","used":0.12,"exhausted":false}]})
	}

	#[test]
	fn quota_without_omp_shows_each_agent_and_holds_from_receipt_not_close() {
		let mut f = Feeds::default();
		let now = Timestamp::UNIX_EPOCH;
		let one = snapshot("anthropic", 0, Some("sun@example.org"), 0.41);
		let two = snapshot("openai-codex", 0, None, 0.27);
		f.observe_chats(
			[(1, None, Some(&one)), (2, Some("Loft"), Some(&two)), (3, None, None)].into_iter(),
			now,
		);
		assert_eq!(f.providers().count(), 2);
		let (claude, source) = f.provider("anthropic").unwrap();
		assert!(matches!(source, Source::Chat));
		assert_eq!(claude.windows[0].label, "5h");
		assert_eq!(claude.windows[1].duration, Some(Duration::from_hours(168)));
		assert_eq!(claude.peak(), 0.41);
		let (codex, _) = f.provider("openai-codex").unwrap();
		assert_eq!(codex.name, "Agent · Loft");
		assert_eq!(codex.accounts[0].who, None);
		assert_eq!(codex.windows[0].resets.unwrap().as_second(), 2_100_000_000);
		f.observe_chats(std::iter::empty(), now + Duration::from_hours(18));
		assert_eq!(f.provider("anthropic").unwrap().0.held, Some(now));
		f.observe_chats(std::iter::empty(), now + Duration::from_hours(25));
		assert!(f.provider("anthropic").is_none());
	}

	#[test]
	fn quota_never_combines_accounts_or_hosts_and_an_older_dock_has_no_reading() {
		let mut f = Feeds::default();
		let now = Timestamp::UNIX_EPOCH;
		let first = snapshot("anthropic", 0, Some("sun@example.org"), 0.41);
		let second = snapshot("anthropic", 1, Some("moon@example.org"), 0.72);
		let live = [(1, Some("Loft"), Some(&first)), (2, Some("Studio"), Some(&second))];
		f.observe_chats(live.into_iter(), now);
		let p = f.providers().next().unwrap();
		assert_eq!((&*p.name, p.peak(), p.accounts.len()), ("Agent · Studio", 0.72, 1));
		f.observe_chats([live[0]].into_iter(), now);
		assert_eq!(f.provider("anthropic").unwrap().0.name, "Agent · Loft");
		f.observe_chats([(1, Some("Loft"), Some(&second))].into_iter(), now);
		let p = f.provider("anthropic").unwrap().0;
		assert_eq!(p.accounts[0].who.as_deref(), Some("moon@example.org"));
		assert_eq!(p.peak(), 0.72);
		f.observe_chats([(1, None, None), (2, None, None)].into_iter(), now);
		assert!(f.providers().next().is_none());
	}

	#[test]
	fn quota_fills_only_missing_or_held_providers_without_double_counting() {
		let now = Timestamp::UNIX_EPOCH;
		for email in [Some("sun@example.org"), Some("moon@example.org"), None] {
			let chat = snapshot("anthropic", 1, email, 0.72);
			let omp = snapshot("anthropic", 0, Some("sun@example.org"), 0.41);
			let p = provider(Snapshot::deserialize(&omp).unwrap(), None, now).unwrap();
			let mut f = Feeds::default();
			f.usage = Some(Report { providers: vec![p], ..Report::default() });
			f.observe_chats([(1, None, Some(&chat))].into_iter(), now);
			assert_eq!(f.providers().count(), 1);
			let (p, source) = f.provider("anthropic").unwrap();
			assert!(matches!(source, Source::Here));
			assert_eq!((p.accounts.len(), p.peak()), (1, 0.41));
			f.usage.as_mut().unwrap().providers[0].held = Some(now);
			assert_eq!(f.provider("anthropic").unwrap().0.peak(), 0.72);
		}
	}
}
