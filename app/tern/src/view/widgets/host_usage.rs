//! Connected hosts' own omp usage reports, each asked of its daemon and
//! kept apart: the same account may be signed in on several hosts.

use jiff::Timestamp;
use web_time::Instant;

use super::{Feeds, STALE, Tern, hosts::HostId};
use crate::{
	daemon::{
		client::{Client, OmpSession},
		omp::OmpFailure,
	},
	usage::{HOLD, Report},
};

/// One host's omp, as its daemon reports it.
pub(in crate::view::widgets) struct HostUsage {
	/// The host.
	pub(super) host: HostId,
	/// Asks its daemon.
	session: OmpSession,
	/// The run asked for last.
	ticket: u64,
	/// Whether that run has not answered yet.
	pub(in crate::view::widgets) busy: bool,
	/// When the last run ended (`None`: ask at the next chance).
	fetched: Option<Instant>,
	/// Its last report, the providers named with the host.
	pub(in crate::view::widgets) report: Option<Report>,
	/// Why the last run brought no report.
	pub(in crate::view::widgets) failed: Option<String>,
}

/// Asks every connected remote host whose report is missing or [`STALE`]
/// (`fresh`: all of them, without omp's cached reports).
pub(super) fn ask(app: &mut Tern, fresh: bool) {
	// A run a dropped link lost is asked again.
	poll(app);
	let Tern { session, widgets, .. } = app;
	let hosts: Vec<_> = session
		.hosts()
		.iter()
		.filter(|h| !h.is_local())
		.map(|h| (h.id, h.link.client()))
		.collect();
	let now = stencil_time::clock::now();
	widgets.feeds.ask_hosts(&hosts, fresh, now);
}

/// Takes the hosts' answers; whether any came.
pub(super) fn poll(app: &mut Tern) -> bool {
	let Tern { session, widgets, .. } = app;
	let now = stencil_time::clock::now();
	let mut news = false;
	for usage in &mut widgets.feeds.hosts {
		if let Some(host) = session.host(usage.host) {
			news |= usage.take(&host.name, now);
		}
	}
	news
}

impl Feeds {
	/// Asks `hosts`, the remote hosts with their clients while attached. A
	/// host out of reach keeps its last reading, held; one that left or
	/// whose daemon is too old has none.
	fn ask_hosts(&mut self, hosts: &[(HostId, Option<&Client>)], fresh: bool, now: Timestamp) {
		self.hosts.retain(|usage| {
			hosts
				.iter()
				.any(|(id, client)| *id == usage.host && client.is_none_or(Client::runs_omp_usage))
		});
		for &(host, client) in hosts {
			let known = self.hosts.iter().position(|usage| usage.host == host);
			let Some(client) = client else {
				if let Some(at) = known {
					self.hosts[at].hold(now);
				}
				continue;
			};
			if !client.runs_omp_usage() {
				continue;
			}
			let at = known.unwrap_or_else(|| {
				self.hosts.push(HostUsage {
					host,
					session: client.usage_session(),
					ticket: 0,
					busy: false,
					fetched: None,
					report: None,
					failed: None,
				});
				self.hosts.len() - 1
			});
			self.hosts[at].ask(client, fresh);
		}
	}
}

impl HostUsage {
	/// Asks for a report over `client`, unless one is on its way or the last
	/// is recent enough.
	fn ask(&mut self, client: &Client, fresh: bool) {
		// On a new connection a run in flight answers as lost ([`Self::take`]).
		self.session.reattach(client);
		if self.busy || (!fresh && self.fetched.is_some_and(|at| at.elapsed() < STALE)) {
			return;
		}
		self.ticket += 1;
		self.busy = true;
		self.session.usage(self.ticket, fresh);
	}

	/// Takes the answer, if it came, for the host called `name`.
	fn take(&mut self, name: &str, now: Timestamp) -> bool {
		let mut news = false;
		for (ticket, result) in self.session.drain() {
			if ticket != self.ticket {
				continue;
			}
			news = true;
			self.busy = false;
			if result == Err(OmpFailure::Lost) {
				self.fetched = None;
				continue;
			}
			self.fetched = Some(Instant::now());
			let report = result
				.map_err(|why| why.to_string())
				.and_then(|doc| crate::usage::read(&doc).map_err(|why| why.to_string()));
			match report {
				Ok(mut report) => {
					// The host's clock may run ahead of this one.
					report.generated = Some(report.generated.map_or(now, |at| at.min(now)));
					for provider in &mut report.providers {
						provider.name.push_str(" · ");
						provider.name.push_str(name);
					}
					if let Some(last) = &self.report {
						report.hold(last, now);
					}
					self.report = Some(report);
					self.failed = None;
				},
				Err(why) => self.failed = Some(why),
			}
		}
		news
	}

	/// The host is out of reach: its reading is held up to [`HOLD`], and
	/// asked for again once it is back.
	fn hold(&mut self, now: Timestamp) {
		self.fetched = None;
		let Some(report) = &mut self.report else {
			return;
		};
		let read = report.generated;
		for provider in &mut report.providers {
			provider.held = provider.held.or(read);
		}
		report
			.providers
			.retain(|p| p.held.is_some_and(|at| now.duration_since(at) <= HOLD));
	}
}

#[cfg(test)]
mod tests {
	use serde_json::{Value, json};

	use super::*;
	use crate::{
		daemon::{
			client::recording,
			omp::{OmpReply, OmpRequest},
			wire::{OMP_USAGE_LEVEL, Reply, Request},
		},
		view::widgets::feeds::Source,
	};

	const NOW: Timestamp = Timestamp::UNIX_EPOCH;

	fn doc(provider: &str, used: f64) -> Value {
		json!({ "generatedAt": 0, "reports": [{ "provider": provider, "limits": [{
			"id": "5h", "label": "5 Hour",
			"scope": { "provider": provider, "windowId": "5h" },
			"window": { "id": "5h", "label": "5 Hour", "durationMs": 18_000_000 },
			"amount": { "usedFraction": used, "unit": "percent" },
		}] }] })
	}

	/// The usage runs `sent` asked for: (session, ticket, fresh).
	fn asked(sent: &parking_lot::Mutex<Vec<Request>>) -> Vec<(u64, u64, bool)> {
		sent
			.lock()
			.iter()
			.filter_map(|request| match request {
				Request::Omp { id, json } => match serde_json::from_str(json).unwrap() {
					OmpRequest::Usage { ticket, fresh } => Some((*id, ticket, fresh)),
					_ => None,
				},
				_ => None,
			})
			.collect()
	}

	fn answer(client: &Client, id: u64, ticket: u64, result: Result<Value, OmpFailure>) {
		let json = serde_json::to_string(&OmpReply::Posted { ticket, result }).unwrap();
		client.hear(Reply::Omp { id, json });
	}

	fn take(feeds: &mut Feeds) {
		for usage in &mut feeds.hosts {
			let name = if usage.host == 1 { "Loft" } else { "Studio" };
			usage.take(name, NOW);
		}
	}

	#[test]
	fn the_focused_hosts_omp_wins_then_this_machines_then_another_hosts() {
		let (loft, loft_sent) = recording(OMP_USAGE_LEVEL, None);
		let (studio, studio_sent) = recording(OMP_USAGE_LEVEL, None);
		let mut feeds = Feeds::default();
		feeds.ask_hosts(&[(1, Some(&loft)), (2, Some(&studio))], false, NOW);
		let (id, ticket, _) = asked(&loft_sent)[0];
		answer(&loft, id, ticket, Ok(doc("anthropic", 0.25)));
		let (id, ticket, _) = asked(&studio_sent)[0];
		answer(&studio, id, ticket, Ok(doc("anthropic", 0.5)));
		take(&mut feeds);

		// Nothing here: another host's, named, and never a sum.
		let (p, source) = feeds.provider("anthropic").unwrap();
		assert!(p.name.ends_with(" · Loft"), "{}", p.name);
		assert!(matches!(source, Source::Host(_)));
		assert_eq!((p.peak(), p.accounts.len()), (0.25, 1));
		assert_eq!(feeds.providers().count(), 1);
		feeds.host = 2;
		assert_eq!(feeds.provider("anthropic").unwrap().0.peak(), 0.5);

		feeds.usage = Some(crate::usage::read(&doc("anthropic", 0.75)).unwrap());
		assert_eq!(feeds.provider("anthropic").unwrap().0.peak(), 0.5);
		for host in [0, 3] {
			feeds.host = host;
			let (p, source) = feeds.provider("anthropic").unwrap();
			assert_eq!(p.peak(), 0.75);
			assert!(matches!(source, Source::Here));
		}
	}

	#[test]
	fn a_host_is_asked_once_until_stale_and_an_older_daemon_never() {
		let (old, old_sent) = recording(OMP_USAGE_LEVEL - 1, None);
		let (client, sent) = recording(OMP_USAGE_LEVEL, None);
		let hosts = [(1, Some(&client)), (2, Some(&old))];
		let mut feeds = Feeds::default();
		feeds.ask_hosts(&hosts, false, NOW);
		feeds.ask_hosts(&hosts, true, NOW);
		assert_eq!(asked(&sent).len(), 1, "one run at a time");
		let (id, ticket, fresh) = asked(&sent)[0];
		assert!(!fresh);
		answer(&client, id, ticket, Ok(doc("anthropic", 0.25)));
		take(&mut feeds);
		feeds.ask_hosts(&hosts, false, NOW);
		assert_eq!(asked(&sent).len(), 1, "recent enough");
		feeds.ask_hosts(&hosts, true, NOW);
		assert_eq!(asked(&sent).last(), Some(&(id, ticket + 1, true)));
		assert!(old_sent.lock().is_empty());

		// A failed run keeps the last reading and says why.
		answer(&client, id, ticket + 1, Err(OmpFailure::Exited("no login".into())));
		take(&mut feeds);
		let (p, source) = feeds.provider("anthropic").unwrap();
		assert_eq!(p.peak(), 0.25);
		assert_eq!(feeds.failure(Some(source)), Some("no login"));
	}

	#[test]
	fn a_lost_host_holds_its_reading_for_a_day_and_is_asked_again_when_back() {
		let (client, sent) = recording(OMP_USAGE_LEVEL, None);
		let mut feeds = Feeds::default();
		feeds.ask_hosts(&[(1, Some(&client))], false, NOW);
		let (id, ticket, _) = asked(&sent)[0];
		answer(&client, id, ticket, Ok(doc("anthropic", 0.25)));
		take(&mut feeds);
		// A refresh is under way as the link drops.
		feeds.ask_hosts(&[(1, Some(&client))], true, NOW);
		feeds.ask_hosts(&[(1, None)], false, NOW);
		assert_eq!(feeds.provider("anthropic").unwrap().0.held, Some(NOW));

		let (back, sent) = recording(OMP_USAGE_LEVEL, None);
		feeds.ask_hosts(&[(1, Some(&back))], false, NOW);
		take(&mut feeds);
		feeds.ask_hosts(&[(1, Some(&back))], false, NOW);
		let (id, ticket, _) = asked(&sent)[0];
		answer(&back, id, ticket, Ok(doc("anthropic", 0.5)));
		take(&mut feeds);
		let (p, _) = feeds.provider("anthropic").unwrap();
		assert_eq!((p.peak(), p.held), (0.5, None));

		let late = NOW + jiff::SignedDuration::from_hours(25);
		feeds.ask_hosts(&[(1, None)], false, late);
		assert!(feeds.provider("anthropic").is_none());
		feeds.ask_hosts(&[], false, late);
		assert!(feeds.hosts.is_empty());
	}
}
