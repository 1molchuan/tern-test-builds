//! The needs-attention inbox: what panes did while nobody was looking,
//! across every tab and session, newest first.
//!
//! [`Session`](crate::session::Session) records an [`Entry`] whenever a
//! pane out of sight rings the bell, finishes a long command, exits with a
//! failure, or its program says it waits on you, finished or failed (OSC
//! 7501; a program that does not report its status waits on you when it
//! sends a notification), and drops a pane's entries once the pane is seen
//! or closed.
//! Repeats coalesce: a pane has at most one entry per kind, moved to the
//! top with a count, so a chatty program never floods the list. Order comes
//! from a sequence number, never the clock, so headless runs are
//! deterministic; the wall time is kept only to show "2m" beside live
//! entries.

use std::time::Duration;

use web_time::Instant;

use crate::session::{Alert, Session, Tab, duration};

/// The detail of a finished command: `cargo test · exit 1 · 12.3s` (the
/// line and duration when known).
pub fn done_detail(line: &str, status: i32, took: Option<Duration>) -> String {
	let mut detail = if line.is_empty() {
		format!("exit {status}")
	} else {
		format!("{line} · exit {status}")
	};
	if let Some(took) = took {
		detail.push_str(" · ");
		detail.push_str(&duration(took));
	}
	detail
}

/// The detail of a program that exited: `exit 130 · ~/src/app`.
pub fn exited_detail(status: i32, place: &str) -> String {
	format!("exit {status} · {place}")
}

/// What kind of thing happened, without its payload (entries coalesce per
/// pane and kind).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
	/// A bell.
	Bell,
	/// A long command finished.
	Done,
	/// The program exited with a failure.
	Exited,
	/// A program waits on the user.
	Waiting,
	/// A program finished a piece of work.
	Finished,
	/// A program failed.
	Failed,
}

impl Kind {
	/// The kind of `alert`.
	pub const fn of(alert: Alert) -> Self {
		match alert {
			Alert::Bell => Self::Bell,
			Alert::Done(_) => Self::Done,
			Alert::Exited(_) => Self::Exited,
			Alert::Waiting => Self::Waiting,
			Alert::Finished => Self::Finished,
			Alert::Failed => Self::Failed,
		}
	}
}

/// One thing a pane did out of sight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
	/// Order of arrival (higher is newer; unique).
	pub seq:    u64,
	/// The pane it happened in.
	pub pane:   u64,
	/// What happened.
	pub alert:  Alert,
	/// One line about it: the command with its status and duration, the
	/// program's title or its message.
	pub detail: String,
	/// How many times it happened since the pane was last seen.
	pub count:  u32,
	/// When it last happened; `None` in headless sessions (no clocks).
	pub at:     Option<Instant>,
}

/// The log, newest first.
#[derive(Debug, Default)]
pub struct Inbox {
	/// Entries, newest first.
	entries: Vec<Entry>,
	/// The next sequence number.
	next:    u64,
	/// Entries note the wall time (never in headless sessions).
	clock:   bool,
}

impl Inbox {
	/// An empty inbox; `clock`: note when entries arrive.
	pub const fn new(clock: bool) -> Self {
		Self { entries: Vec::new(), next: 0, clock }
	}

	/// Every entry, newest first.
	pub fn entries(&self) -> &[Entry] {
		&self.entries
	}

	/// How many entries wait.
	pub const fn len(&self) -> usize {
		self.entries.len()
	}

	/// Whether nothing waits.
	pub const fn is_empty(&self) -> bool {
		self.entries.is_empty()
	}

	/// The number the next entry gets: every entry so far is numbered below
	/// it.
	pub const fn next(&self) -> u64 {
		self.next
	}

	/// Records `alert` in pane `pane`: a repeat of the same kind there
	/// replaces its entry (counting it) and moves it to the top.
	pub fn push(&mut self, pane: u64, alert: Alert, detail: String) {
		let at = self.clock.then(Instant::now);
		let kind = Kind::of(alert);
		let count = self
			.entries
			.iter()
			.position(|e| e.pane == pane && Kind::of(e.alert) == kind)
			.map_or(1, |i| self.entries.remove(i).count.saturating_add(1));
		let seq = self.next;
		self.next += 1;
		self
			.entries
			.insert(0, Entry { seq, pane, alert, detail, count, at });
	}

	/// Drops pane `pane`'s entries; true when there were any.
	pub fn clear_pane(&mut self, pane: u64) -> bool {
		let before = self.entries.len();
		self.entries.retain(|e| e.pane != pane);
		self.entries.len() != before
	}

	/// Drops the entry numbered `seq`; true when it was there.
	pub fn dismiss(&mut self, seq: u64) -> bool {
		let before = self.entries.len();
		self.entries.retain(|e| e.seq != seq);
		self.entries.len() != before
	}

	/// Drops every entry.
	pub fn clear(&mut self) {
		self.entries.clear();
	}

	/// Keeps only the entries whose pane `alive` accepts.
	pub fn retain_panes(&mut self, alive: impl Fn(u64) -> bool) {
		self.entries.retain(|e| alive(e.pane));
	}

	/// The newest entry's alert in pane `pane`.
	pub fn latest(&self, pane: u64) -> Option<Alert> {
		self
			.entries
			.iter()
			.find(|e| e.pane == pane)
			.map(|e| e.alert)
	}
}

impl Session {
	/// Records `alert` in pane `pane` (its inbox entry and the unseen mark
	/// its tab shows), with one line of `detail`. A parked pane that alert
	/// calls for attention moves to its deck's calling stack
	/// ([`crate::session::park`]).
	pub fn record(&mut self, pane: u64, alert: Alert, detail: String) {
		let Some(p) = self.pane_mut(pane) else {
			return;
		};
		p.alert = Some(alert);
		self.inbox.push(pane, alert, detail);
		self.call_parked(pane, alert);
		self.version += 1;
	}

	/// Drops the inbox entry numbered `seq` (its pane keeps any other).
	pub fn dismiss_entry(&mut self, seq: u64) {
		let Some(pane) = self
			.inbox
			.entries()
			.iter()
			.find(|e| e.seq == seq)
			.map(|e| e.pane)
		else {
			return;
		};
		self.inbox.dismiss(seq);
		let latest = self.inbox.latest(pane);
		if let Some(p) = self.pane_mut(pane) {
			p.alert = latest;
		}
		self.version += 1;
	}

	/// Clears the inbox and every pane's unseen mark (Clear all).
	pub fn clear_inbox(&mut self) {
		self.inbox.clear();
		for pane in &mut self.panes {
			pane.alert = None;
		}
		self.version += 1;
	}

	/// The tab holding pane `pane`.
	pub fn pane_tab(&self, pane: u64) -> Option<&Tab> {
		self.tabs.iter().find(|t| t.holds(pane))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn seqs(inbox: &Inbox) -> Vec<(u64, Alert, u32)> {
		inbox
			.entries()
			.iter()
			.map(|e| (e.pane, e.alert, e.count))
			.collect()
	}

	#[test]
	fn newest_first_and_repeats_coalesce_to_the_top() {
		let mut inbox = Inbox::default();
		inbox.push(1, Alert::Bell, String::from("vim"));
		inbox.push(2, Alert::Done(0), String::from("make"));
		inbox.push(1, Alert::Done(1), String::from("cargo test"));
		assert_eq!(seqs(&inbox), [
			(1, Alert::Done(1), 1),
			(2, Alert::Done(0), 1),
			(1, Alert::Bell, 1)
		]);
		// A second bell in pane 1 replaces the first and rises to the top.
		inbox.push(1, Alert::Bell, String::from("vim"));
		assert_eq!(seqs(&inbox), [
			(1, Alert::Bell, 2),
			(1, Alert::Done(1), 1),
			(2, Alert::Done(0), 1)
		]);
		// A later finish replaces the earlier one's status.
		inbox.push(2, Alert::Done(2), String::from("make check"));
		assert_eq!(inbox.entries()[0].alert, Alert::Done(2));
		assert_eq!(inbox.entries()[0].count, 2);
		let order: Vec<u64> = inbox.entries().iter().map(|e| e.seq).collect();
		assert!(order.windows(2).all(|w| w[0] > w[1]), "{order:?}");
		assert_eq!(inbox.latest(1), Some(Alert::Bell));
	}

	/// A session whose shells never start (no wake).
	fn session() -> Session {
		Session::new(crate::settings::Settings::default(), std::path::PathBuf::from("/tmp"), true)
	}

	#[test]
	fn entries_across_sessions_clear_when_their_pane_is_seen() {
		let mut s = session();
		let first = s.focus_id().expect("a pane");
		s.record(first, Alert::Bell, String::from("vim"));
		let space = s.new_space(Some(String::from("api")));
		let second = s.focus_id().expect("a pane");
		s.record(second, Alert::Waiting, String::from("Allow edit?"));
		assert_eq!(s.inbox.len(), 2);
		assert_eq!(s.pane_tab(second).map(|t| t.space), Some(space));
		// The first tab still shows its mark; jumping there clears it.
		assert_eq!(s.tabs.first().and_then(|t| s.tab_alert(t)), Some(Alert::Bell));
		s.focus(first);
		assert_eq!(s.space, 1);
		assert_eq!(s.pane(first).and_then(|p| p.alert), None);
		assert_eq!(s.inbox.entries().iter().map(|e| e.pane).collect::<Vec<_>>(), [second]);
		// Clear all drops the rest and every mark.
		s.clear_inbox();
		assert!(s.inbox.is_empty());
		assert_eq!(s.pane(second).and_then(|p| p.alert), None);
	}

	#[test]
	fn dismissing_keeps_the_panes_other_entries_and_closing_drops_them() {
		let mut s = session();
		let id = s.focus_id().expect("a pane");
		s.new_tab();
		s.record(id, Alert::Bell, String::new());
		s.record(id, Alert::Done(1), String::from("cargo test · exit 1"));
		let top = s.inbox.entries()[0].seq;
		s.dismiss_entry(top);
		assert_eq!(s.pane(id).and_then(|p| p.alert), Some(Alert::Bell));
		s.close_pane(id);
		assert!(s.inbox.is_empty());
	}

	#[test]
	fn clearing_a_pane_dismissing_and_clearing_all() {
		let mut inbox = Inbox::default();
		inbox.push(1, Alert::Bell, String::new());
		inbox.push(2, Alert::Waiting, String::new());
		inbox.push(1, Alert::Exited(130), String::new());
		assert!(inbox.clear_pane(1));
		assert!(!inbox.clear_pane(1));
		assert_eq!(seqs(&inbox), [(2, Alert::Waiting, 1)]);
		let seq = inbox.entries()[0].seq;
		assert!(inbox.dismiss(seq));
		assert!(inbox.is_empty());
		inbox.push(3, Alert::Bell, String::new());
		inbox.push(4, Alert::Bell, String::new());
		inbox.clear();
		assert_eq!(inbox.len(), 0);
	}
}
