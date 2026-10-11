//! SQLite sessions ([`Reply::Sqlite`] answers them): the engines the daemon
//! runs for windows' SQLite blocks on this host.
//!
//! A session's feed ([`Feed`]) holds one engine ([`Db`]: a connection on a
//! thread of its own) and numbers what it reports. Interrupts, cancels and
//! stale marks act on the engine at once; ops queue behind each other. When
//! its window's connection goes without the window closing for good, the
//! feed parks ([`Feeds::parked`]) under the window's actor, window key,
//! client nonce and block, unwritten changes included, its events kept in a
//! bounded backlog; the same window's next connection adopts it
//! ([`SqliteRequest::Resume`]) and hears what it missed. Only parked feeds
//! are adoptable, so a database someone holds is never shared. A parked
//! feed closes without writing after [`PARK_GRACE`], or when newer parked
//! feeds push it out ([`MAX_PARKED`], those without unwritten changes
//! first).

use std::{
	collections::{HashMap, VecDeque, hash_map},
	sync::Arc,
	time::{Duration, Instant},
};

use bytes::Bytes;
use crossbeam_channel::Sender;
use stencil_sqlite::{
	Db, Wake,
	conn::Entry,
	ops::{Engine as _, Event, Op, PageCaps, Reply as OpReply, Status, Ticket},
};

use super::{Daemon, Note, park, queue};
use crate::daemon::{
	identity::Actor,
	sqlite::{SqliteReply, SqliteRequest},
	wire::{self, Reply},
};

/// Most SQLite sessions one client may keep open.
const MAX_SQLITES: usize = 16;
/// Most ops one session's engine runs or holds; past it an op fails at once.
const MAX_QUEUED: usize = 256;
/// Most parked feeds per daemon: past it the oldest without unwritten
/// changes closes (else the oldest).
const MAX_PARKED: usize = 32;
/// How long a parked feed waits for its window.
pub(super) const PARK_GRACE: Duration = Duration::from_mins(10);
/// Most bytes of a feed's events kept for a resume.
const BACKLOG_BYTES: usize = 8 << 20;
/// The largest event sent: a larger one becomes its op's failure.
const EVENT_MAX: usize = wire::MAX_FRAME / 4;
/// How often a long op's statement log goes to its window at most.
const LOG_EVERY: Duration = Duration::from_millis(100);
/// Bytes of one logged statement sent at most (a longer one is cut).
const LOG_SQL_MAX: usize = 64 << 10;
/// Bytes of statements one [`SqliteReply::Log`] carries, roughly.
const LOG_BATCH: usize = 1 << 20;
/// Why an op whose event is past [`EVENT_MAX`] failed.
const TOO_LARGE: &str = "The result is too large to send from the host";
/// Why an op past [`MAX_QUEUED`] failed.
const QUEUE_FULL: &str = "Too many operations are waiting on the host";
/// Why a session past [`MAX_SQLITES`] was refused.
const TOO_MANY: &str = "Too many databases open";
/// Why an op without an engine was refused.
const NO_DATABASE: &str = "No database is open";

/// What a parked feed waits under: the acting hop's actor, the window key,
/// the client nonce and the block.
type ParkKey = (Actor, String, u128, u64);

/// An op a feed's engine runs or holds.
struct Pending {
	/// The window's ticket.
	ticket:   Ticket,
	/// The engine's.
	local:    Ticket,
	/// The op, to fail it with when its result can't go.
	op:       Op,
	/// Its failure went in place of one of its events: the rest is dropped.
	answered: bool,
}

/// A SQLite session's engine and what it reported.
pub(super) struct Feed {
	/// Its key in [`Feeds`].
	id:        u64,
	/// The engine.
	db:        Db,
	/// The client and session holding it (stale while parked).
	owner:     (u64, u64),
	/// What it parks under.
	key:       ParkKey,
	/// The ops its engine runs or holds, in order.
	pending:   VecDeque<Pending>,
	/// The last ticket the window gave.
	received:  Ticket,
	/// The last event numbered.
	seq:       u64,
	/// The connection's status after the last op that reported it.
	status:    Status,
	/// How many of its log's entries went to its window.
	logged:    usize,
	/// When they last went.
	logged_at: Instant,
	/// The events sent while it is live, for a resume after a drop.
	backlog:   park::Backlog,
}

impl Feed {
	/// Feed `id` of client `owner`'s session on engine `db`, parking under
	/// `key`.
	fn new(id: u64, owner: (u64, u64), key: ParkKey, db: Db) -> Self {
		Self {
			id,
			db,
			owner,
			key,
			pending: VecDeque::new(),
			received: 0,
			seq: 0,
			status: Status::default(),
			logged: 0,
			logged_at: Instant::now(),
			backlog: park::Backlog::new(BACKLOG_BYTES),
		}
	}

	/// Swaps in engine `db` parking under `key`: the old one closes
	/// without writing, the numbering goes on.
	fn reopen(&mut self, db: Db, key: ParkKey) {
		self.db = db;
		self.key = key;
		self.pending.clear();
		self.status = Status::default();
		self.logged = 0;
		self.logged_at = Instant::now();
	}

	/// Hands the engine `op` under the window's `ticket`; past
	/// [`MAX_QUEUED`] its failure instead, numbered and encoded.
	fn submit(&mut self, ticket: Ticket, op: Op) -> Option<(u64, String)> {
		self.received = self.received.max(ticket);
		if self.pending.len() >= MAX_QUEUED {
			let reply = op.failed(String::from(QUEUE_FULL), self.status.clone());
			let json = event_json(self.seq + 1, ticket, Event::Done(Box::new(reply)))?;
			self.seq += 1;
			return Some((self.seq, json));
		}
		let local = self.db.submit(op.clone());
		self.pending.push_back(Pending { ticket, local, op, answered: false });
		None
	}

	/// The events the engine queued, numbered and encoded (one past
	/// [`EVENT_MAX`] replaced by its op's failure), and whether an op
	/// finished.
	fn drain(&mut self) -> (Vec<(u64, String)>, bool) {
		let mut out = Vec::new();
		let mut finished = false;
		for (local, event) in self.db.drain() {
			let Some(at) = self.pending.iter().position(|p| p.local == local) else {
				continue;
			};
			let done = matches!(event, Event::Done(_));
			if let Event::Done(reply) = &event
				&& let Some(status) = status_of(reply)
			{
				self.status = status;
			}
			let ticket = self.pending[at].ticket;
			if !self.pending[at].answered
				&& let Some(json) = event_json(self.seq + 1, ticket, event)
			{
				let json = if json.len() <= EVENT_MAX {
					Some(json)
				} else {
					tracing::warn!(ticket, bytes = json.len(), "a SQLite result too large to send");
					self.pending[at].answered = true;
					let reply = self.pending[at]
						.op
						.failed(String::from(TOO_LARGE), self.status.clone());
					event_json(self.seq + 1, ticket, Event::Done(Box::new(reply)))
				};
				if let Some(json) = json {
					self.seq += 1;
					out.push((self.seq, json));
				}
			}
			if done {
				finished = true;
				self.pending.remove(at);
			}
		}
		(out, finished)
	}

	/// Keeps numbered event `(seq, json)` for a resume and sends it to the
	/// holding session on `tx`.
	fn emit(&mut self, tx: Option<&Sender<Bytes>>, (seq, json): (u64, String)) {
		self.backlog.push(seq, Bytes::from(json.clone()));
		if let Some(tx) = tx {
			queue(tx, &Reply::Sqlite { id: self.owner.1, json });
		}
	}

	/// The log entries its window lacks as [`SqliteReply::Log`] replies'
	/// JSON: once an op `finished`, else at most every [`LOG_EVERY`].
	fn logs(&mut self, finished: bool) -> Vec<String> {
		let now = Instant::now();
		if !finished && now.saturating_duration_since(self.logged_at) < LOG_EVERY {
			return Vec::new();
		}
		let entries = self.db.log().since(self.logged);
		if entries.is_empty() {
			return Vec::new();
		}
		self.logged += entries.len();
		self.logged_at = now;
		log_replies(entries)
	}
}

/// The status a reply reports, if any.
fn status_of(reply: &OpReply) -> Option<Status> {
	match reply {
		OpReply::Opened(Ok(opened)) => Some(opened.status.clone()),
		OpReply::Landed(landed) => Some(landed.status.clone()),
		OpReply::Paused(paused) => Some(paused.status.clone()),
		_ => None,
	}
}

/// Event `event` of the op under `ticket` as reply `seq`'s JSON.
fn event_json(seq: u64, ticket: Ticket, event: Event) -> Option<String> {
	serde_json::to_string(&SqliteReply::Event { seq, ticket, event })
		.inspect_err(|error| tracing::warn!(seq, ticket, %error, "cannot encode a SQLite event"))
		.ok()
}

/// `entries` as [`SqliteReply::Log`] replies' JSON of about [`LOG_BATCH`]
/// bytes each, statements past [`LOG_SQL_MAX`] cut.
fn log_replies(entries: Vec<Entry>) -> Vec<String> {
	let mut out = Vec::new();
	let mut batch = Vec::new();
	let mut bytes = 0;
	for mut entry in entries {
		cut(&mut entry.sql);
		if bytes + entry.sql.len() > LOG_BATCH && !batch.is_empty() {
			push_log(&mut out, std::mem::take(&mut batch));
			bytes = 0;
		}
		bytes += entry.sql.len();
		batch.push(entry);
	}
	if !batch.is_empty() {
		push_log(&mut out, batch);
	}
	out
}

/// Adds `batch` as a [`SqliteReply::Log`]'s JSON to `out`, unless it is
/// past [`EVENT_MAX`].
fn push_log(out: &mut Vec<String>, batch: Vec<Entry>) {
	match serde_json::to_string(&SqliteReply::Log(batch)) {
		Ok(json) if json.len() <= EVENT_MAX => out.push(json),
		Ok(json) => tracing::warn!(bytes = json.len(), "SQLite log entries too large to send"),
		Err(error) => tracing::warn!(%error, "cannot encode SQLite log entries"),
	}
}

/// Cuts `sql` to [`LOG_SQL_MAX`] bytes (at a character), marking the cut.
fn cut(sql: &mut String) {
	if sql.len() <= LOG_SQL_MAX {
		return;
	}
	let mut end = LOG_SQL_MAX;
	while !sql.is_char_boundary(end) {
		end -= 1;
	}
	sql.truncate(end);
	sql.push('…');
}

/// The daemon's SQLite feeds: live and parked.
pub(super) struct Feeds {
	/// Feeds someone holds, by id.
	live:   HashMap<u64, Feed>,
	/// Feeds whose window went, for its reconnect to adopt.
	parked: park::Parked<ParkKey, Feed>,
	/// The parked feeds' keys, by id.
	ids:    HashMap<u64, ParkKey>,
	/// The last id given out.
	last:   u64,
}

impl Default for Feeds {
	fn default() -> Self {
		Self {
			live:   HashMap::new(),
			parked: park::Parked::new(PARK_GRACE, MAX_PARKED),
			ids:    HashMap::new(),
			last:   0,
		}
	}
}

impl Feeds {
	/// Parks `feed`, closing what that pushes out (without writing).
	fn park(&mut self, mut feed: Feed) {
		let backlog = std::mem::replace(&mut feed.backlog, park::Backlog::new(0));
		self.ids.insert(feed.id, feed.key.clone());
		let key = feed.key.clone();
		if let Some(old) = self
			.parked
			.park_sparing(key, feed, backlog, |f| f.status.dirty)
		{
			tracing::info!(feed = old.id, dirty = old.status.dirty, "a parked SQLite engine pushed out");
			self.ids.remove(&old.id);
		}
	}
}

/// Sends SQLite session `id` `reply`.
fn send_sqlite(tx: &Sender<Bytes>, id: u64, reply: &SqliteReply) {
	match serde_json::to_string(reply) {
		Ok(json) => {
			queue(tx, &Reply::Sqlite { id, json });
		},
		Err(error) => tracing::warn!(id, %error, "cannot encode a SQLite reply"),
	}
}

impl Daemon {
	/// Hands client `from`'s SQLite session `id` a request (see the module
	/// docs); sessions past [`MAX_SQLITES`] are refused.
	pub(super) fn sqlite_request(&mut self, from: u64, id: u64, json: &str) {
		let Some(client) = self.clients.get(&from) else {
			return;
		};
		let tx = client.tx.clone();
		let held = client.sqlites.get(&id).copied();
		let sessions = client.sqlites.len();
		let request = match serde_json::from_str::<SqliteRequest>(json) {
			Ok(request) => request,
			Err(error) => {
				tracing::warn!(from, id, %error, "dropping a SQLite request");
				let why = format!("The host can't read this request: {error}");
				send_sqlite(&tx, id, &SqliteReply::Failed(why));
				return;
			},
		};
		let starts = matches!(request, SqliteRequest::Open { .. } | SqliteRequest::Resume { .. });
		if starts && held.is_none() && sessions >= MAX_SQLITES {
			send_sqlite(&tx, id, &SqliteReply::Failed(String::from(TOO_MANY)));
			return;
		}
		match request {
			SqliteRequest::Open { ticket, op, caps, nonce, block } => {
				self.sqlite_open(from, id, (ticket, *op), caps, (nonce, block));
			},
			SqliteRequest::Resume { nonce, block, seen } => {
				self.sqlite_resume(from, id, (nonce, block), seen);
			},
			SqliteRequest::Close => self.sqlite_close(from, id),
			SqliteRequest::Op { ticket, op } => {
				let Some(feed) = held.and_then(|feed| self.sqlites.live.get_mut(&feed)) else {
					send_sqlite(&tx, id, &SqliteReply::Failed(String::from(NO_DATABASE)));
					return;
				};
				if let Some(numbered) = feed.submit(ticket, *op) {
					feed.emit(Some(&tx), numbered);
				}
			},
			SqliteRequest::Interrupt => {
				if let Some(feed) = held.and_then(|feed| self.sqlites.live.get(&feed)) {
					feed.db.interrupt();
				}
			},
			SqliteRequest::Cancel { ticket } => {
				if let Some(feed) = held.and_then(|feed| self.sqlites.live.get(&feed))
					&& let Some(pending) = feed.pending.iter().find(|p| p.ticket == ticket)
				{
					feed.db.cancel(pending.local);
				}
			},
			SqliteRequest::Stale { model, generation } => {
				if let Some(feed) = held.and_then(|feed| self.sqlites.live.get(&feed)) {
					feed.db.stale(model, generation);
				}
			},
		}
	}

	/// Starts client `from`'s session `id`'s engine with `caps` (any it held
	/// closes without writing, its numbering going on) and runs `op` under
	/// `ticket`; it parks under the client's actor and window key, `nonce`
	/// and `block`.
	fn sqlite_open(
		&mut self,
		from: u64,
		id: u64,
		(ticket, op): (Ticket, Op),
		caps: PageCaps,
		(nonce, block): (u128, u64),
	) {
		let Some(client) = self.clients.get_mut(&from) else {
			return;
		};
		let key = (client.identity.actor(), client.window.clone(), nonce, block);
		let feed_id = *client.sqlites.entry(id).or_insert_with(|| {
			self.sqlites.last += 1;
			self.sqlites.last
		});
		let tx = client.tx.clone();
		let notes = Arc::clone(&self.notes);
		let wake: Wake = Arc::new(move || {
			notes.send(Note::Sqlite { feed: feed_id });
		});
		let db = Db::spawn_with(wake, caps);
		tracing::info!(client = from, id, feed = feed_id, "SQLite engine started");
		let feed = match self.sqlites.live.entry(feed_id) {
			hash_map::Entry::Occupied(entry) => {
				let feed = entry.into_mut();
				feed.reopen(db, key);
				feed
			},
			hash_map::Entry::Vacant(entry) => entry.insert(Feed::new(feed_id, (from, id), key, db)),
		};
		if let Some(numbered) = feed.submit(ticket, op) {
			feed.emit(Some(&tx), numbered);
		}
	}

	/// Ends client `from`'s session `id`: its engine closes without writing.
	fn sqlite_close(&mut self, from: u64, id: u64) {
		let Some(feed) = self
			.clients
			.get_mut(&from)
			.and_then(|c| c.sqlites.remove(&id))
		else {
			return;
		};
		if self.sqlites.live.remove(&feed).is_some() {
			tracing::info!(client = from, id, feed, "SQLite engine closed");
		}
	}

	/// Client `from`'s session `id` adopts the feed parked under its actor,
	/// window key and `(nonce, block)`: the events after `seen`, then
	/// [`SqliteReply::Resumed`]; [`SqliteReply::Lost`] when none waits there
	/// or what the window missed is gone.
	fn sqlite_resume(&mut self, from: u64, id: u64, (nonce, block): (u128, u64), seen: u64) {
		self.sqlite_close(from, id);
		let Some(client) = self.clients.get(&from) else {
			return;
		};
		let tx = client.tx.clone();
		let key = (client.identity.actor(), client.window.clone(), nonce, block);
		let Some((mut feed, backlog)) = self.sqlites.parked.adopt(&key) else {
			let why = String::from("The host has no database waiting for this block");
			send_sqlite(&tx, id, &SqliteReply::Lost(why));
			return;
		};
		self.sqlites.ids.remove(&feed.id);
		let missed = seen < feed.seq
			&& backlog
				.after(seen)
				.next()
				.is_none_or(|(at, _)| *at != seen + 1);
		if missed {
			tracing::info!(
				client = from,
				id,
				feed = feed.id,
				seen,
				"a parked SQLite engine lost what its window missed"
			);
			let why =
				String::from("The host dropped what the database reported while the connection was down");
			send_sqlite(&tx, id, &SqliteReply::Lost(why));
			return;
		}
		tracing::info!(client = from, id, feed = feed.id, "SQLite engine adopted");
		for (_, bytes) in backlog.after(seen) {
			let json = String::from_utf8_lossy(bytes).into_owned();
			queue(&tx, &Reply::Sqlite { id, json });
		}
		send_sqlite(&tx, id, &SqliteReply::Resumed { ticket: feed.received });
		feed.backlog = backlog;
		feed.owner = (from, id);
		for json in feed.logs(true) {
			queue(&tx, &Reply::Sqlite { id, json });
		}
		let feed_id = feed.id;
		self.sqlites.live.insert(feed_id, feed);
		if let Some(client) = self.clients.get_mut(&from) {
			client.sqlites.insert(id, feed_id);
		}
		self.sqlite_events(feed_id);
	}

	/// Feed `feed`'s engine has news: its events, numbered, kept in its
	/// backlog and sent to its holder with the statement log.
	pub(super) fn sqlite_events(&mut self, feed: u64) {
		if let Some(live) = self.sqlites.live.get_mut(&feed) {
			let (drained, finished) = live.drain();
			let tx = self.clients.get(&live.owner.0).map(|c| c.tx.clone());
			for numbered in drained {
				live.emit(tx.as_ref(), numbered);
			}
			if let Some(tx) = &tx {
				for json in live.logs(finished) {
					queue(tx, &Reply::Sqlite { id: live.owner.1, json });
				}
			}
			return;
		}
		let Some(key) = self.sqlites.ids.get(&feed).cloned() else {
			return;
		};
		if let Some((parked, backlog)) = self.sqlites.parked.get_mut(&key) {
			for (seq, json) in parked.drain().0 {
				backlog.push(seq, Bytes::from(json));
			}
		}
	}

	/// Client `client` went: its feeds park for its reconnect, or close
	/// without writing when its window closed for good (`closed`).
	pub(super) fn sqlites_gone(&mut self, client: u64, closed: bool) {
		let held: Vec<u64> = self
			.sqlites
			.live
			.values()
			.filter(|f| f.owner.0 == client)
			.map(|f| f.id)
			.collect();
		for feed in held {
			let Some(live) = self.sqlites.live.remove(&feed) else {
				continue;
			};
			if closed {
				tracing::info!(client, feed, "SQLite engine closed with its window");
			} else {
				tracing::info!(client, feed, dirty = live.status.dirty, "SQLite engine parked");
				self.sqlites.park(live);
			}
		}
	}

	/// Closes, without writing, the feeds parked past [`PARK_GRACE`] at
	/// `now`.
	pub(super) fn sweep_sqlites(&mut self, now: Instant) {
		if self.sqlites.parked.is_empty() {
			return;
		}
		for feed in self.sqlites.parked.sweep(now) {
			tracing::info!(feed = feed.id, dirty = feed.status.dirty, "a parked SQLite engine expired");
			self.sqlites.ids.remove(&feed.id);
		}
	}
}

#[cfg(test)]
mod tests {
	use std::{
		path::Path,
		sync::Arc,
		time::{Duration, Instant},
	};

	use bytes::Bytes;
	use crossbeam_channel::Receiver;
	use stencil_sqlite::{
		Db, Value,
		conn::{OpenOptions, Source, Target},
		ident::Quotes,
		ops::{Engine as _, Event, Failed, Op, PageCaps, Points, Reply as OpReply, Ticket},
	};

	use super::{MAX_SQLITES, PARK_GRACE, TOO_MANY};
	use crate::daemon::{
		identity::{Hop, Identity, Method},
		server::{Daemon, Note, Store, Wakeup, channel},
		sqlite::{SqliteReply, SqliteRequest},
		wire::{self, ClientKind, Reply, Request},
	};

	/// How long an op may take.
	const TIMEOUT: Duration = Duration::from_secs(30);

	/// A daemon and its note channel's loop side.
	fn daemon() -> (Wakeup, Daemon) {
		let (wakeup, notes) = channel().expect("channel");
		(wakeup, Daemon::new(Path::new("daemon.sock"), Store::new(None), notes))
	}

	/// Window `id` joined as `identity` with window key `w`; its frames
	/// arrive on the receiver.
	fn window(daemon: &mut Daemon, id: u64, identity: Option<Identity>) -> Receiver<Bytes> {
		let (tx, rx) = crossbeam_channel::unbounded();
		daemon.note(Note::Joined(id, tx));
		daemon.note(Note::Request(id, Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::from("w"),
			fresh:    false,
		}));
		if let Some(identity) = identity {
			daemon.clients.get_mut(&id).expect("joined").identity = identity;
		}
		replies(&rx);
		rx
	}

	/// Someone at `from`.
	fn person(principal: &str, from: &str, user: &str) -> Identity {
		Identity { hops: vec![Hop::new(principal, Method::Tailscale, from, "box", user)] }
	}

	/// Sends client `from`'s SQLite session `id` `request`.
	fn send(daemon: &mut Daemon, from: u64, id: u64, request: &SqliteRequest) {
		let json = serde_json::to_string(request).expect("encodes");
		daemon.note(Note::Request(from, Request::Sqlite { id, json }));
	}

	/// The SQLite replies waiting on `rx`.
	fn replies(rx: &Receiver<Bytes>) -> Vec<SqliteReply> {
		let mut out = Vec::new();
		while let Ok(frame) = rx.try_recv() {
			let mut stream = frame.as_ref();
			let payload = wire::read_frame(&mut stream).expect("a frame");
			if let Ok(Reply::Sqlite { json, .. }) = Reply::decode(Bytes::from(payload)) {
				out.push(serde_json::from_str(&json).expect("a reply"));
			}
		}
		out
	}

	/// Pumps the daemon's notes until `done` holds of what `rx` heard
	/// (kept in `log`).
	fn until(
		wakeup: &Wakeup,
		daemon: &mut Daemon,
		rx: &Receiver<Bytes>,
		log: &mut Vec<SqliteReply>,
		done: impl Fn(&[SqliteReply]) -> bool,
	) {
		let deadline = Instant::now() + TIMEOUT;
		loop {
			log.extend(replies(rx));
			if done(log) {
				return;
			}
			assert!(Instant::now() < deadline, "timed out; heard {log:?}");
			if let Ok(note) = wakeup.rx.recv_timeout(Duration::from_millis(50)) {
				daemon.note(note);
			}
		}
	}

	/// The reply the op under `ticket` finished with in `log`, and its
	/// event's number.
	fn done(log: &[SqliteReply], ticket: Ticket) -> Option<(&OpReply, u64)> {
		log.iter().find_map(|reply| match reply {
			SqliteReply::Event { seq, ticket: t, event: Event::Done(reply) } if *t == ticket => {
				Some((&**reply, *seq))
			},
			_ => None,
		})
	}

	/// Whether `log` says the session's engine is lost.
	fn lost(log: &[SqliteReply]) -> bool {
		log.iter().any(|reply| matches!(reply, SqliteReply::Lost(_)))
	}

	/// A test's daemon and one window on it.
	struct Rig<'a> {
		/// The note channel.
		wakeup: &'a Wakeup,
		/// The daemon.
		daemon: &'a mut Daemon,
	}

	impl Rig<'_> {
		/// Runs `op` under `ticket` on client `from`'s session 1 (frames on
		/// `rx`): its reply and that event's number.
		fn run(&mut self, from: u64, rx: &Receiver<Bytes>, ticket: Ticket, op: Op) -> (OpReply, u64) {
			send(self.daemon, from, 1, &SqliteRequest::Op { ticket, op: Box::new(op) });
			let mut log = Vec::new();
			until(self.wakeup, self.daemon, rx, &mut log, |log| done(log, ticket).is_some());
			done(&log, ticket)
				.map(|(reply, seq)| (reply.clone(), seq))
				.expect("answered")
		}

		/// Opens `target` with `caps` on client `from`'s session 1 (block 7,
		/// nonce `nonce`, ticket 1) and waits for it.
		fn open(&mut self, from: u64, rx: &Receiver<Bytes>, target: Target, caps: PageCaps, nonce: u128) {
			send(self.daemon, from, 1, &SqliteRequest::Open {
				ticket: 1,
				op: Box::new(open_op(target)),
				caps,
				nonce,
				block: 7,
			});
			let mut log = Vec::new();
			until(self.wakeup, self.daemon, rx, &mut log, |log| done(log, 1).is_some());
			let (reply, _) = done(&log, 1).expect("answered");
			assert!(matches!(reply, OpReply::Opened(Ok(_))), "{reply:?}");
		}
	}

	/// Opening `target` with the default preferences.
	fn open_op(target: Target) -> Op {
		Op::Open { target, options: OpenOptions::default(), quotes: Quotes::Double, project: None }
	}

	/// Running the user's `sql` after `points`.
	fn exec(sql: &str, points: Points) -> Op {
		Op::Exec { sql: sql.to_owned(), source: Source::User, points, detail: String::new() }
	}

	/// Whether `reply` landed, and with unwritten changes.
	fn landed(reply: &OpReply) -> Option<bool> {
		match reply {
			OpReply::Landed(landed) if landed.result.is_ok() => Some(landed.status.dirty),
			_ => None,
		}
	}

	/// Opens the database at `path` on a connection of its own and runs
	/// `ops` there: each one's reply, the open's first.
	fn on_disk(path: &Path, read_only: bool, ops: Vec<Op>) -> Vec<OpReply> {
		let db = Db::spawn(Arc::new(|| {}));
		db.submit(open_op(Target::File { path: path.to_owned(), read_only }));
		for op in ops {
			db.submit(op);
		}
		db.settle();
		db.drain()
			.into_iter()
			.filter_map(|(_, event)| match event {
				Event::Done(reply) => Some(*reply),
				_ => None,
			})
			.collect()
	}

	/// The first value of `sql` on a connection of its own to `path`.
	fn value(path: &Path, sql: &str) -> Value {
		let replies = on_disk(path, true, vec![Op::Value { sql: sql.to_owned() }]);
		match replies.as_slice() {
			[OpReply::Opened(Ok(_)), OpReply::Value(Ok(value))] => value.clone(),
			other => panic!("{other:?}"),
		}
	}

	#[test]
	fn pages_end_early_at_the_byte_cap() {
		let (wakeup, mut daemon) = daemon();
		let rx = window(&mut daemon, 1, None);
		let mut rig = Rig { wakeup: &wakeup, daemon: &mut daemon };
		let caps = PageCaps { bytes: Some(64 << 10), cell_bytes: None };
		rig.open(1, &rx, Target::Memory, caps, 5);
		let (made, _) = rig.run(
			1,
			&rx,
			2,
			exec(
				"CREATE TABLE t(x TEXT); WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM \
				 c WHERE i < 10000) INSERT INTO t SELECT printf('%0100d', i) FROM c",
				Points::None,
			),
		);
		assert!(landed(&made).is_some(), "{made:?}");
		let (mut start, mut pages, mut ticket) = (0_u64, 0, 3);
		loop {
			let (reply, _) = rig.run(1, &rx, ticket, Op::Page {
				model: 0,
				generation: 0,
				sql: String::from("SELECT x FROM t"),
				start,
				asked: 20_000,
				lead: 0,
				encoding: None,
				thumbs: false,
			});
			ticket += 1;
			let OpReply::Paged(Ok(page)) = reply else {
				panic!("{reply:?}");
			};
			assert!(!page.rows.is_empty(), "every page carries rows");
			pages += 1;
			start += u64::try_from(page.rows.len()).expect("fits");
			if page.end {
				break;
			}
			assert!(start < 10_000, "the last page ends the data");
		}
		assert_eq!(start, 10_000);
		assert!(pages > 2, "{pages} pages");
		send(&mut daemon, 1, 1, &SqliteRequest::Close);
		assert!(daemon.sqlites.live.is_empty());
	}

	#[test]
	fn an_interrupt_stops_the_running_statement() {
		let (wakeup, mut daemon) = daemon();
		let rx = window(&mut daemon, 1, None);
		let mut rig = Rig { wakeup: &wakeup, daemon: &mut daemon };
		rig.open(1, &rx, Target::Memory, PageCaps::default(), 5);
		send(rig.daemon, 1, 1, &SqliteRequest::Op {
			ticket: 2,
			op:     Box::new(Op::Count {
				model:      0,
				generation: 0,
				sql:        String::from(
					"WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c) SELECT i FROM c",
				),
				count_sql:  None,
			}),
		});
		// An interrupt before the statement starts is lost: repeat until one
		// lands while it runs.
		let deadline = Instant::now() + TIMEOUT;
		let mut log = Vec::new();
		let stopped = loop {
			send(rig.daemon, 1, 1, &SqliteRequest::Interrupt);
			log.extend(replies(&rx));
			if let Some((reply, _)) = done(&log, 2) {
				break reply.clone();
			}
			assert!(Instant::now() < deadline, "the count never stopped");
			if let Ok(note) = wakeup.rx.recv_timeout(Duration::from_millis(10)) {
				rig.daemon.note(note);
			}
		};
		assert!(
			matches!(&stopped, OpReply::Counted(Err(Failed::Sql(why))) if why.contains("interrupted")),
			"{stopped:?}"
		);
		let (value, _) = rig.run(1, &rx, 3, Op::Value { sql: String::from("SELECT 1") });
		assert!(matches!(value, OpReply::Value(Ok(Value::Integer(1)))), "{value:?}");
	}

	#[test]
	fn a_parked_database_keeps_its_changes_for_its_window_only() {
		let dir = tempfile::tempdir().expect("a temporary directory");
		let path = dir.path().join("parked.db");
		let (wakeup, mut daemon) = daemon();
		let alice = person("alice@github", "100.64.0.1", "alice");
		let first = window(&mut daemon, 1, Some(alice.clone()));
		let mut rig = Rig { wakeup: &wakeup, daemon: &mut daemon };
		rig.open(1, &first, Target::Create(path.clone()), PageCaps::default(), 5);
		let (made, seen) = rig.run(1, &first, 2, exec("CREATE TABLE t(x INTEGER)", Points::None));
		assert!(landed(&made).is_some(), "{made:?}");
		let (written, _) = rig.run(1, &first, 3, Op::Write);
		assert_eq!(landed(&written), Some(false), "{written:?}");
		let (edited, _) = rig.run(1, &first, 4, exec("INSERT INTO t VALUES (1)", Points::Undo));
		assert_eq!(landed(&edited), Some(true), "{edited:?}");
		assert_eq!(value(&path, "SELECT count(*) FROM t"), Value::Integer(0), "not written yet");

		// A live database is never adopted, not even under its own key.
		let twin = window(rig.daemon, 2, Some(alice.clone()));
		send(rig.daemon, 2, 1, &SqliteRequest::Resume { nonce: 5, block: 7, seen });
		assert!(lost(&replies(&twin)));
		assert_eq!(rig.daemon.sqlites.live.len(), 1);

		// Its window goes: it parks with its changes.
		rig.daemon.note(Note::Gone(1));
		assert_eq!((rig.daemon.sqlites.live.len(), rig.daemon.sqlites.parked.len()), (0, 1));

		// Another principal, another user or another nonce gets nothing.
		for (id, who, nonce) in [
			(3, person("eve@github", "100.64.0.1", "alice"), 5),
			(4, person("alice@github", "100.64.0.1", "root"), 5),
			(5, alice.clone(), 6),
		] {
			let rx = window(rig.daemon, id, Some(who));
			send(rig.daemon, id, 1, &SqliteRequest::Resume { nonce, block: 7, seen });
			assert!(lost(&replies(&rx)), "client {id}");
		}
		assert_eq!(rig.daemon.sqlites.parked.len(), 1);

		// The same actor from another address adopts it: what it missed,
		// then the last ticket it received.
		let back = window(rig.daemon, 6, Some(person("alice@github", "192.0.2.9", "alice")));
		send(rig.daemon, 6, 1, &SqliteRequest::Resume { nonce: 5, block: 7, seen });
		let log = replies(&back);
		let resumed = log
			.iter()
			.position(|r| matches!(r, SqliteReply::Resumed { ticket: 4 }))
			.unwrap_or_else(|| panic!("resumed after ticket 4: {log:?}"));
		let replayed = &log[..resumed];
		assert!(done(replayed, 3).is_some() && done(replayed, 4).is_some(), "{replayed:?}");
		assert!(
			replayed
				.iter()
				.all(|r| !matches!(r, SqliteReply::Event { seq, .. } if *seq <= seen)),
			"only what it missed: {replayed:?}"
		);
		assert!(rig.daemon.sqlites.parked.is_empty());
		let (refreshed, _) = rig.run(6, &back, 5, Op::Refresh { schema: false });
		assert_eq!(landed(&refreshed), Some(true), "{refreshed:?}");
		let (written, _) = rig.run(6, &back, 6, Op::Write);
		assert_eq!(landed(&written), Some(false), "{written:?}");
		assert_eq!(value(&path, "SELECT count(*) FROM t"), Value::Integer(1), "written");

		// Edited again and parked past its grace: it closes without writing.
		let (edited, _) = rig.run(6, &back, 7, exec("INSERT INTO t VALUES (2)", Points::Undo));
		assert_eq!(landed(&edited), Some(true), "{edited:?}");
		rig.daemon.note(Note::Gone(6));
		assert_eq!(rig.daemon.sqlites.parked.len(), 1);
		rig.daemon.sweep_sqlites(Instant::now() + PARK_GRACE);
		assert!(rig.daemon.sqlites.parked.is_empty());
		// Its connection lets go of the file once its thread winds down:
		// another one writes then, and the edit is gone.
		let deadline = Instant::now() + TIMEOUT;
		loop {
			let replies = on_disk(&path, false, vec![
				exec("INSERT INTO t VALUES (3)", Points::None),
				Op::Write,
			]);
			if let [OpReply::Opened(Ok(_)), ran @ ..] = replies.as_slice()
				&& ran.iter().all(|reply| landed(reply).is_some())
			{
				break;
			}
			assert!(Instant::now() < deadline, "the file stayed locked: {replies:?}");
			std::thread::sleep(Duration::from_millis(20));
		}
		assert_eq!(value(&path, "SELECT count(*) FROM t WHERE x = 2"), Value::Integer(0));
		assert_eq!(value(&path, "SELECT count(*) FROM t"), Value::Integer(2));
	}

	#[test]
	fn opens_past_the_cap_are_refused() {
		let (_wakeup, mut daemon) = daemon();
		let rx = window(&mut daemon, 1, None);
		let open = |block| SqliteRequest::Open {
			ticket: 1,
			op: Box::new(open_op(Target::Memory)),
			caps: PageCaps::default(),
			nonce: 5,
			block,
		};
		for id in 0..=u64::try_from(MAX_SQLITES).expect("fits") {
			send(&mut daemon, 1, id, &open(id));
		}
		let refused: Vec<_> = replies(&rx)
			.into_iter()
			.filter_map(|r| match r {
				SqliteReply::Failed(why) => Some(why),
				_ => None,
			})
			.collect();
		assert_eq!(refused, [TOO_MANY], "only the 17th session is refused");
		assert_eq!(daemon.clients[&1].sqlites.len(), MAX_SQLITES);
		// One closes: another opens.
		send(&mut daemon, 1, 0, &SqliteRequest::Close);
		send(&mut daemon, 1, 99, &open(99));
		assert!(
			!replies(&rx)
				.iter()
				.any(|r| matches!(r, SqliteReply::Failed(_)))
		);
		assert_eq!(daemon.sqlites.live.len(), MAX_SQLITES);
	}
}
