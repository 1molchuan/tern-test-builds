//! Floating panels in the `layer` region (← Hermes `overlay.ts`): a stack
//! whose top overlay sees keys first, every overlay drawn into `layer`,
//! modal ones covering the transcript and taking every key. The questions
//! the agent waits on are docked instead: drawn over the composer in the
//! dock (`omp.dock.dialog`), which stays and folds under them while they
//! hold the keys, and lends it the keys back on a click on its folded row.
//!
//! What the user opens ([`Stack::open`]) has the keys at once. What the agent
//! raises ([`Stack::raise`]) comes up under hands busy with something else, so
//! nothing meant for that answers it: it takes no answer for its first [`ARM`]
//! on screen, it stays under what the user has open, and the composer keeps
//! the keys while something is being written there ([`Stack::settle`]).
//!
//! An overlay never touches the app: keys and node events return a
//! [`Step`], and the [`Effect`] a step carries is what the app does (answer
//! the agent, switch a setting, open a session, open another overlay).

use std::{
	path::PathBuf,
	sync::atomic::{AtomicU64, Ordering},
	time::{Duration, Instant},
};

use serde_json::Value;
use stencil_acp::{acp, traffic};
use stencil_hash::HashMap;
use tern_sdk::{
	Key, Node, spans, ui,
	wire::{Comment, Edit},
};

use crate::{
	Target,
	msg::Msg,
	overlays::{picker::Known, plan_review},
	sessions::marks,
};

/// What a node of an overlay reported, routed to the overlay by its key.
#[derive(Clone, Debug)]
pub enum Action {
	/// A list or picker row was selected (its item id).
	Select(String),
	/// A list or picker row was activated (its item id).
	Activate(String),
	/// A settings row and the value chosen on its control.
	Setting(String, Value),
	/// A button or picker action, by name.
	Act(String),
	/// The picker's level slider was released on a step (its id).
	Level(String),
	/// One of the switches beside it was pressed (its id).
	Toggle(String),
	/// One of the picker's scopes was pressed (its id).
	Scope(String),
	/// Native editing in the overlay's field.
	Edit(Edit),
	/// Undo in the overlay's field.
	Undo,
	/// A click asked for the keys in field `id`.
	Focus(String),
	/// The overlay's document reads this now, after the user's edits.
	Change(String),
	/// A comment on the overlay's document: a new one, or the edited note of
	/// one it has.
	Comment(Comment),
	/// The document's comment with this id was deleted.
	Uncomment(String),
	/// Every question answered at once, from outside the chat: for each in
	/// turn the labels picked, or the answer in other words.
	Answer(Vec<Vec<String>>),
	/// The request turned down from outside the chat, and why.
	Refuse(String),
}

/// What an overlay asks the app to do.
pub enum Effect {
	/// Answer `session/request_permission` `id`.
	Permission {
		/// The request id.
		id:      Value,
		/// The answer.
		outcome: acp::RequestPermissionOutcome,
	},
	/// Answer `elicitation/create` `id`.
	Elicitation {
		/// The request id.
		id:       Value,
		/// The answer.
		response: acp::CreateElicitationResponse,
		/// The questions and what the user said to them, for the conversation
		/// ([`Transcript::asked`](crate::transcript::Transcript::asked)).
		asked:    Option<Value>,
	},
	/// Turn `session/request_permission` `id` down and tell the agent why: no
	/// answer to it carries words, so they follow as a message.
	Refuse {
		/// The request id.
		id:      Value,
		/// The rejection.
		outcome: acp::RequestPermissionOutcome,
		/// The message.
		say:     String,
	},
	/// What the user decided about a plan.
	Plan(Box<plan_review::Decision>),
	/// Sign in with this method.
	Authenticate(crate::overlays::auth::Method),
	/// The sign-in sheet was dismissed.
	NotSignedIn,
	/// Set a session config option.
	SetConfig {
		/// The option.
		id:    acp::SessionConfigId,
		/// Its new value.
		value: acp::SessionConfigOptionValue,
	},
	/// Switch the session mode.
	SetMode(acp::SessionModeId),
	/// Switch Antigravity into Tern's synthetic Bypass mode (Auto +
	/// auto-approve).
	SetBypass,
	/// Open a stored session in place of this one.
	Load {
		/// The session.
		id:       acp::SessionId,
		/// The folder it runs in (`SessionInfo.cwd`), when known.
		cwd:      Option<PathBuf>,
		/// Its additional workspace roots (`SessionInfo.additionalDirectories`).
		add_dirs: Vec<PathBuf>,
		/// Its title, when it has one.
		title:    Option<String>,
	},
	/// Fetch the next page of sessions from this cursor.
	MoreSessions(String),
	/// Start a new session (the startup session picker was dismissed).
	NewSession,
	/// Leave this chat for another agent.
	Switch(Target),
	/// Open another overlay on top.
	Open(Box<dyn Overlay>),
	/// Open the command reference.
	Reference,
	/// Open the model switcher.
	PickModel,
	/// Open the mode picker.
	PickMode,
	/// Open the picker for a session setting.
	PickSetting(String),
	/// Edit one of the current agent's configuration files in Tern.
	EditSettings(PathBuf),
	/// Update the agent's CLI.
	UpdateAgent,
	/// Start the agent anew, reading its files again.
	Restart,
	/// Have this model look at replies in precise mode; `None`: the agent's
	/// cheapest.
	Judge(Option<String>),
	/// Delete a stored session (`session/delete`).
	DeleteSession(acp::SessionId),
	/// Name a stored session `title`, at the agent when it can, else in
	/// Tern's list.
	RenameSession {
		/// The session.
		id:    acp::SessionId,
		/// Its new name; empty gives one kept here back for the agent's.
		title: String,
	},
	/// Change what the user marked on a stored session.
	MarkSession {
		/// The session.
		id:     acp::SessionId,
		/// The change.
		change: marks::Change,
	},
	/// Sign out of the agent (`logout`).
	Logout,
	/// Switch to the read-only transcript of this launch.
	ViewChild(String),
	/// Answer agent request `id` (Cursor sheets) with `result`.
	Respond {
		/// The request id.
		id:     Value,
		/// The JSON-RPC result.
		result: Value,
	},
	/// Switch the model (the model switcher), then, once the agent agreed,
	/// the thought level: the levels may be the new model's.
	SwitchModel {
		/// The model.
		model:  ModelChoice,
		/// The thought level's value, when the switcher's slider left the
		/// session's.
		effort: Option<acp::SessionConfigValueId>,
	},
	/// Stop the subagent running in this child session (`session/cancel`).
	StopSubagent(String),
	/// Put the finished subagent of this call away.
	DismissSubagent(String),
	/// List the sessions of this scope: the sessions picker cleared its rows
	/// and waits for the scope's first page ([`Feed::Sessions`]).
	SessionScope(Scope),
	/// Export the ACP traffic log to a file.
	ExportLog,
	/// Put this text on the clipboard.
	Copy(String),
	/// Put this text in the composer in place of the draft.
	Draft(String),
	/// What the user chose for the pasted secret asked about.
	Secret(crate::overlays::secret::Answer),
	/// Read the account's quota again.
	RefreshUsage,
	/// Send the agent its own command for a panel.
	Ask(Report),
	/// Show this call where it was made.
	Reveal(String),
	/// Stop the background command of this call.
	StopJob(String),
	/// Take this folder from the session.
	RemoveDir(PathBuf),
	/// Delete the open session and start a new one.
	DeleteOpen,
}

/// A command of the agent whose answer a panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
	/// `/context`.
	Context,
	/// `/usage`.
	Usage,
}

impl Report {
	/// The command's name.
	pub const fn command(self) -> &'static str {
		match self {
			Self::Context => "context",
			Self::Usage => "usage",
		}
	}
}

/// A model the model switcher picked.
#[derive(Clone, Debug)]
pub enum ModelChoice {
	/// Value `.1` of the `category: model` select option `.0`.
	Config(acp::SessionConfigId, acp::SessionConfigValueId),
	/// A model of the legacy `models` state, set through `session/set_model`.
	Legacy(String),
}

/// Which stored sessions the sessions picker lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
	/// The chat's folder (`session/list` with its cwd).
	Here,
	/// Every folder (`session/list` without a cwd).
	All,
}

impl Scope {
	/// The other scope.
	pub const fn other(self) -> Self {
		match self {
			Self::Here => Self::All,
			Self::All => Self::Here,
		}
	}
}

/// What a key or event did to an overlay (the top overlay takes every
/// key).
pub enum Step {
	/// Handled; the overlay stays.
	Stay,
	/// Handled; the overlay closes.
	Close,
	/// Handled; the overlay stays and the app runs the effect.
	Run(Effect),
	/// Handled; the overlay closes and the app runs the effect.
	Finish(Effect),
}

/// Data an overlay waits for, from the app.
pub enum Feed {
	/// What the session offers now.
	Settings {
		/// Its options.
		rows:   Vec<ui::PrefsRow>,
		/// Its models, by id and name.
		models: Vec<(String, String)>,
	},
	/// The agent's version, and how its update goes.
	Update(crate::overlays::settings::Update),
	/// Live account, plan, quota and version snapshot for `/settings`.
	Snapshot(Box<crate::overlays::settings::Snapshot>),
	/// A page of `session/list`.
	Sessions {
		/// The sessions.
		list: Vec<acp::SessionInfo>,
		/// The next page's cursor.
		next: Option<String>,
	},
	/// What the overlay waited for failed.
	Failed(String),
	/// What the overlay asked for was refused; what it shows stays.
	Refused(String),
	/// The agent deleted this session.
	Deleted(acp::SessionId),
	/// The agent named this session.
	Renamed {
		/// The session.
		id:    acp::SessionId,
		/// Its title now.
		title: String,
	},
	/// What the user marked on the agent's sessions changed.
	Marks(marks::Map),
	/// The agent's sessions open in Tern's panes; whether each works.
	Open(HashMap<String, bool>),
	/// More is known about the agent's models.
	Models(Known),
	/// The session's options as they stand now, for the sheets that stay open
	/// over a change of one.
	Config(Vec<acp::SessionConfigOption>),
	/// The subagent roster changed.
	Agents(Vec<crate::overlays::roster::Row>),
	/// ACP traffic recorded since the last feed, oldest first.
	TrafficAppend(Vec<traffic::Message>),
	/// What `/usage` shows changed.
	Usage(Box<crate::overlays::usage::Data>),
	/// What `/context` shows changed.
	Context(Box<crate::overlays::context::Data>),
	/// What `/session` shows changed.
	Session(Box<crate::overlays::info::Data>),
	/// The running commands and subagents changed.
	Jobs(Vec<crate::overlays::jobs::Job>),
	/// The Work Tape's lanes changed.
	Tape(crate::overlays::tape::Tape),
}

/// One floating panel in the `layer` region, or a question docked over the
/// composer.
pub trait Overlay {
	/// Unique among open overlays: the node's key.
	fn key(&self) -> &str;

	/// Whether it covers the transcript and takes every key.
	fn modal(&self) -> bool {
		true
	}

	/// Whether it is a question the agent waits on, drawn over the composer
	/// in the dock rather than floating in `layer`; it takes every key
	/// until the composer is given them ([`Stack::lend`]).
	fn docked(&self) -> bool {
		false
	}

	/// The field or row holding the keys, given the overlay's node id
	/// (`layer.<key>`, or under the dock's dialog when
	/// [`docked`](Self::docked)).
	fn focus(&self, _id: &str) -> Option<String> {
		None
	}

	/// The overlay's node, keyed by [`key`](Self::key); `id` is its node id.
	fn node(&self, id: &str) -> Node<Msg>;

	/// A key while this overlay is on top.
	fn key_press(&mut self, key: &Key) -> Step;

	/// An event from one of the overlay's nodes.
	fn action(&mut self, action: Action) -> Step;

	/// Pasted text while this overlay is on top: whether a field of its own
	/// took it (else the composer does).
	fn paste(&mut self, _text: &str) -> bool {
		false
	}

	/// Whether the user put it aside to answer later: one line in the dock
	/// that takes no keys.
	fn parked(&self) -> bool {
		false
	}

	/// Puts it aside, where it would cover the composer the user is writing in.
	fn park(&mut self) {}

	/// Brings it back after it was put aside.
	fn resume(&mut self) {}

	/// Whether it asks about what is being written itself, which must not be
	/// sent before it is answered: it takes the keys all the same.
	fn holds_draft(&self) -> bool {
		false
	}

	/// Whether the user went back to the composer under it, to write a message
	/// in place of an answer.
	fn lent(&mut self, _lent: bool) {}

	/// Answers it unanswered, as the user writes a message instead; `None`
	/// when a message leaves it open.
	fn skip(&self) -> Option<Effect> {
		None
	}

	/// Data the overlay waited for.
	fn feed(&mut self, _feed: Feed) {}
}

/// Lets [`Stack::open`] take a concrete overlay or one already boxed
/// ([`Effect::Open`]) without boxing it twice.
impl<T: Overlay + 'static> From<T> for Box<dyn Overlay> {
	fn from(overlay: T) -> Self {
		Box::new(overlay)
	}
}

/// What the stack did with a key.
pub enum Outcome {
	/// Nobody took it: completion and the composer get it.
	Pass,
	/// Taken, maybe with an effect for the app.
	Taken(Option<Effect>),
}

/// How long what the agent raised takes no answer once it is on screen, as a
/// "needs you" card does (`ARM_MS` in `tern::view::needs`).
pub const ARM: Duration = Duration::from_millis(400);

/// Whose the keys are while an overlay is on top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keys {
	/// Its own, unless the composer is being written in as it comes up
	/// ([`Stack::settle`]).
	Fresh,
	/// Its own: the user opened it or turned to it.
	Own,
	/// The composer's, which the user went back to (a click on its folded
	/// row), to write a message in place of an answer.
	Lent,
	/// The composer's, which the user was writing in as the question came up.
	/// They may not have seen that: a message leaves it open.
	Kept,
}

/// An open overlay.
struct Open {
	/// The overlay.
	overlay: Box<dyn Overlay>,
	/// The agent raised it; what the user opened never waits.
	raised:  bool,
	/// Since when it waits [`ARM`]: when it was first drawn after it came up,
	/// or dropped a key since. `None` until it is drawn.
	since:   Option<Instant>,
	/// Whose the keys are.
	keys:    Keys,
}

impl Open {
	/// Whether it takes no answer yet at `now`.
	fn waits(&self, now: Instant) -> bool {
		let shown = |since| now.saturating_duration_since(since);
		self.raised && self.since.is_none_or(|since| shown(since) < ARM)
	}

	/// Whether the composer holds the keys under it, or beside it once it was
	/// put aside.
	fn lent(&self) -> bool {
		let held = matches!(self.keys, Keys::Lent | Keys::Kept);
		self.overlay.parked() || (held && self.overlay.docked())
	}

	/// Gives a docked question the keys, as the user turned to it; whether the
	/// composer held them. One that made way for the draft comes up for the
	/// first time.
	fn hand_over(&mut self) -> bool {
		let was = std::mem::replace(&mut self.keys, Keys::Own);
		self.overlay.lent(false);
		if was == Keys::Kept && self.overlay.parked() {
			self.overlay.resume();
			self.since = None;
		}
		matches!(was, Keys::Lent | Keys::Kept)
	}
}

/// The open overlays, bottom to top.
#[derive(Default)]
pub struct Stack {
	/// Bottom to top.
	list:  Vec<Open>,
	/// The time a test says it is ([`Self::pass`]).
	clock: Option<Instant>,
}

impl Stack {
	/// The time now.
	fn now(&self) -> Instant {
		self.clock.unwrap_or_else(Instant::now)
	}

	/// Moves the time on by `time`; from then on it stands still.
	#[cfg(test)]
	pub fn pass(&mut self, time: Duration) {
		self.clock = Some(self.now() + time);
	}

	/// Pushes `overlay`, which the user opened, on top, replacing an open one
	/// with the same key; it takes the keys at once.
	pub fn open(&mut self, overlay: impl Into<Box<dyn Overlay>>) {
		self.push(overlay.into(), false);
	}

	/// Pushes `overlay`, which the agent raised, replacing an open one with the
	/// same key: on top, but under what the user has open, which keeps the
	/// keys. It takes no answer yet ([`ARM`]), and [`Self::settle`] says whose
	/// the keys are.
	pub fn raise(&mut self, overlay: impl Into<Box<dyn Overlay>>) {
		self.push(overlay.into(), true);
	}

	/// Puts `overlay` over the others, but for what the user has open when the
	/// agent `raised` it.
	fn push(&mut self, overlay: Box<dyn Overlay>, raised: bool) {
		self.close(overlay.key());
		let below = |open: &Open| !raised || open.raised || open.overlay.parked();
		let at = self.list.iter().rposition(below).map_or(0, |at| at + 1);
		// The question it covers has the keys again once it closes.
		if at == self.list.len()
			&& let Some(top) = self.list.last_mut()
			&& top.keys == Keys::Lent
		{
			top.overlay.lent(false);
			top.keys = Keys::Fresh;
		}
		let keys = if raised { Keys::Fresh } else { Keys::Own };
		self
			.list
			.insert(at, Open { overlay, raised, since: None, keys });
	}

	/// Settles whose the keys are as something the agent raised comes to the
	/// top: the composer keeps them while the user is `writing` in it, and a
	/// message they send leaves the question open. They hand them over as after
	/// [`Self::lend`]: by a click in the question, or Esc ([`Self::reclaim`]).
	pub fn settle(&mut self, writing: bool) {
		let now = self.now();
		if writing
			&& let Some(top) = self.list.last_mut()
			&& top.keys == Keys::Fresh
			&& top.waits(now)
			&& !top.overlay.parked()
			&& !top.overlay.holds_draft()
		{
			top.overlay.park();
			top.keys = Keys::Kept;
		}
	}

	/// The view was drawn, with no page over it: what the agent raised that
	/// shows for the first time since it came up waits from now on. A key
	/// pressed while a long transcript was drawing is read only after that.
	pub fn drawn(&mut self) {
		let now = self.now();
		let docked = self.list.iter().rposition(|open| open.overlay.docked());
		for (at, open) in self.list.iter_mut().enumerate() {
			if docked == Some(at) || !open.overlay.docked() {
				open.since.get_or_insert(now);
			}
		}
	}

	/// Closes the overlay `key`; whether one was open.
	pub fn close(&mut self, key: &str) -> bool {
		let at = self.at(key);
		at.map(|at| self.remove(at)).is_some()
	}

	/// Takes the overlay at `at` out. What it uncovers comes up anew: a key
	/// meant for the one that closed must not answer it.
	fn remove(&mut self, at: usize) -> Open {
		let gone = self.list.remove(at);
		if at == self.list.len()
			&& let Some(top) = self.list.last_mut()
		{
			top.since = None;
		}
		gone
	}

	/// Where the overlay `key` is.
	fn at(&self, key: &str) -> Option<usize> {
		self.list.iter().position(|open| open.overlay.key() == key)
	}

	/// Whether overlay `key` is open.
	pub fn contains(&self, key: &str) -> bool {
		self.at(key).is_some()
	}

	/// Whether the top overlay takes every key: a modal one, unless the
	/// composer holds the keys under it.
	pub fn modal(&self) -> bool {
		let top = self.list.last();
		top.is_some_and(|top| top.overlay.modal() && !top.lent())
	}

	/// Whether the composer holds the keys: under the docked question on top,
	/// or beside one put aside.
	fn lent(&self) -> bool {
		self.list.last().is_some_and(Open::lent)
	}

	/// Whether the question on top came up while the user was writing, and the
	/// composer kept the keys.
	fn kept(&self) -> bool {
		let top = self.list.last();
		top.is_some_and(|top| top.keys == Keys::Kept)
	}

	/// Gives the composer the keys under the docked question on top (a click
	/// on its folded row); whether it took them.
	pub fn lend(&mut self) -> bool {
		let top = self.list.last_mut();
		let Some(top) = top.filter(|top| top.overlay.docked() && !top.lent()) else {
			return false;
		};
		top.overlay.lent(true);
		top.keys = Keys::Lent;
		true
	}

	/// Gives the keys back to the docked question the composer held them
	/// under; whether it had them.
	pub fn reclaim(&mut self) -> bool {
		let top = self.list.last_mut().filter(|top| top.overlay.docked());
		top.is_some_and(Open::hand_over)
	}

	/// Whether the composer folds under a docked question that holds the
	/// keys.
	pub fn folded(&self) -> bool {
		let shows = |open: &Open| open.overlay.docked() && !open.overlay.parked();
		self.list.iter().any(shows) && !self.lent()
	}

	/// Whether a message written under the question on top skips it.
	pub fn skips(&self) -> bool {
		let top = self.list.last().filter(|top| top.overlay.docked());
		!self.kept() && top.is_some_and(|top| top.overlay.skip().is_some())
	}

	/// Closes the question the user wrote a message in place of answering; what
	/// answers it. `None` when the question holds the keys, as the message came
	/// from elsewhere, and when it came up over what was being written, which is
	/// no answer to it.
	pub fn skip(&mut self) -> Option<Effect> {
		if !self.lent() || self.kept() {
			return None;
		}
		let effect = self.list.last()?.overlay.skip()?;
		self.remove(self.list.len() - 1);
		Some(effect)
	}

	/// Whether what is written in the composer is about a question the agent
	/// waits on, docked over it: not what was being written as that came up.
	pub fn asks(&self) -> bool {
		!self.kept() && self.list.iter().any(|open| open.overlay.docked())
	}

	/// Hands `feed` to overlay `key`, when open.
	pub fn feed(&mut self, key: &str, feed: Feed) {
		if let Some(at) = self.at(key) {
			self.list[at].overlay.feed(feed);
		}
	}

	/// A key for the top overlay, unless the composer holds the keys. ⌥H
	/// brings back a question put aside. What the agent raised drops all but
	/// Esc while it waits.
	pub fn key_press(&mut self, key: &Key) -> Outcome {
		let now = self.now();
		let Some(top) = self.list.last_mut() else {
			return Outcome::Pass;
		};
		if top.overlay.parked() && key.is("alt+h") {
			top.hand_over();
			top.overlay.resume();
			return Outcome::Taken(None);
		}
		if top.lent() {
			return Outcome::Pass;
		}
		if top.waits(now) && !key.is("escape") {
			// A paste answers nothing: it goes to the composer.
			if key.name == "paste" {
				return Outcome::Pass;
			}
			// Pressed again and again, or held down where Tern still repeats it,
			// it goes on waiting, as an open "needs you" card does.
			top.since = top.since.map(|_| now);
			return Outcome::Taken(None);
		}
		let step = top.overlay.key_press(key);
		Outcome::Taken(self.apply(self.list.len() - 1, step))
	}

	/// Pasted text for the top overlay's field, unless the composer holds the
	/// keys or the overlay takes none yet; whether it took it.
	pub fn paste(&mut self, text: &str) -> bool {
		let now = self.now();
		let top = self.list.last_mut();
		let top = top.filter(|top| !top.lent() && !top.waits(now));
		top.is_some_and(|top| top.overlay.paste(text))
	}

	/// An event the user caused on overlay `key`'s nodes in this chat; a docked
	/// question used takes the keys back from the composer. What the agent
	/// raised drops a press that would answer it while it waits: it may be the
	/// second one on what was there before.
	pub fn action(&mut self, key: &str, action: Action) -> Option<Effect> {
		// Nothing in the chat sends these.
		if matches!(action, Action::Answer(_) | Action::Refuse(_)) {
			return self.answer(key, action);
		}
		let (at, now) = (self.at(key)?, self.now());
		let open = &mut self.list[at];
		if open.waits(now) && answers(&action) {
			return None;
		}
		if open.overlay.docked() {
			open.hand_over();
		}
		let step = open.overlay.action(action);
		self.apply(at, step)
	}

	/// An answer to overlay `key` from outside this chat: a "needs you" card, a
	/// notification, the agent that delegated the task. Whoever gave it read
	/// the request there, so it counts at once, and the composer keeps the keys
	/// it holds.
	pub fn answer(&mut self, key: &str, action: Action) -> Option<Effect> {
		let at = self.at(key)?;
		let step = self.list[at].overlay.action(action);
		self.apply(at, step)
	}

	/// Applies `step` of the overlay at `at`.
	fn apply(&mut self, at: usize, step: Step) -> Option<Effect> {
		let (closes, effect) = match step {
			Step::Stay => (false, None),
			Step::Run(effect) => (false, Some(effect)),
			Step::Close => (true, None),
			Step::Finish(effect) => (true, Some(effect)),
		};
		// What the user opened and put aside covers nothing the agent asks.
		let aside = !self.list[at].raised && self.list[at].overlay.parked();
		if closes || aside {
			let open = self.remove(at);
			if !closes {
				self.list.insert(0, open);
			}
		}
		effect
	}

	/// The node of the overlay at `at`, under `dialog` (the dock's dialog id)
	/// when docked. A question without the keys tells none.
	fn node(&self, at: usize, dialog: &str) -> Node<Msg> {
		let open = &self.list[at];
		let node = open.overlay.node(&Self::id(open.overlay.as_ref(), dialog));
		let asks = open.raised || open.overlay.docked();
		if asks && (at + 1 < self.list.len() || open.lent()) {
			without_keys(node)
		} else {
			node
		}
	}

	/// The node id of overlay `o`: under `layer`, or under `dialog` (the
	/// dock's dialog id) when docked.
	fn id(o: &dyn Overlay, dialog: &str) -> String {
		let parent = if o.docked() { dialog } else { "layer" };
		format!("{parent}.{}", o.key())
	}

	/// The floating overlays' nodes, bottom to top, for `layer`.
	pub fn nodes(&self) -> Vec<Node<Msg>> {
		(0..self.list.len())
			.filter(|&at| !self.list[at].overlay.docked())
			.map(|at| self.node(at, "layer"))
			.collect()
	}

	/// The topmost docked question's node, for the dock's dialog `dialog`
	/// (its id); one shows at a time.
	pub fn dialog(&self, dialog: &str) -> Option<Node<Msg>> {
		let at = self.list.iter().rposition(|open| open.overlay.docked())?;
		Some(self.node(at, dialog))
	}

	/// Focus follows the top overlay, falling back to the composer outside a
	/// modal and while it holds the keys under a docked question; `dialog` is
	/// the dock's dialog id.
	pub fn focus(&self, input: &str, dialog: &str) -> Option<String> {
		match self.list.last() {
			None => Some(input.to_owned()),
			Some(top) if top.lent() => Some(input.to_owned()),
			Some(Open { overlay, .. }) => {
				let field = overlay.focus(&Self::id(overlay.as_ref(), dialog));
				if field.is_some() || overlay.modal() {
					field
				} else {
					Some(input.to_owned())
				}
			},
		}
	}
}

/// Whether `action` would answer what the agent asks: a press on a row or a
/// button, but for the buttons that turn it down, and for what a menu tells of
/// itself: the view has opened it already.
fn answers(action: &Action) -> bool {
	const NOT: [&str; 6] = ["deny", "decline", "skip", "cancel", "menu-open", "menu-closed"];
	match action {
		Action::Select(_) | Action::Activate(_) => true,
		Action::Act(act) => !NOT.contains(&act.as_str()),
		_ => false,
	}
}

/// `node` without the keys its buttons tell: no keycaps, and none in their
/// tooltips (`Allow  enter`).
fn without_keys(mut node: Node<Msg>) -> Node<Msg> {
	let (caps, children): (Vec<_>, Vec<_>) = std::mem::take(node.child_nodes_mut())
		.into_iter()
		.partition(|child| child.kind() == "kbd");
	let title = node.props().get("title").and_then(Value::as_str);
	if !caps.is_empty()
		&& let Some((says, _)) = title.and_then(|title| title.split_once("  "))
	{
		// One that says no more than the label says nothing.
		let label = |child: &Node<Msg>| child.props().get("text").is_some_and(|text| text == says);
		let more = (!children.iter().any(label)).then(|| says.to_owned());
		node = node.prop("title", more);
	}
	if node.kind() == "button" {
		node = node.prop("keys", Value::Null);
	}
	*node.child_nodes_mut() = children.into_iter().map(without_keys).collect();
	node
}

/// A key for the sheet of one request, never given again: what is clicked on
/// a sheet that closed meanwhile names no node of the one after it, so it
/// cannot answer that one.
pub fn key_once(kind: &str) -> String {
	static NEXT: AtomicU64 = AtomicU64::new(0);
	format!("{kind}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// The message overlay `key`'s node sends for `action`.
pub fn msg(key: &str, action: Action) -> Msg {
	Msg::Overlay(key.to_owned(), action)
}

/// One button of an overlay's action row.
pub struct Button<'a> {
	/// The button's key, sent as [`Action::Act`].
	pub act:     &'a str,
	/// Its label.
	pub label:   &'a str,
	/// The keycaps shown.
	pub keys:    &'a [&'a str],
	/// The tooltip's key hint.
	pub hint:    &'a str,
	/// The accent button.
	pub primary: bool,
}

/// The row of buttons at the bottom of an ask sheet (`omp.actions`, keyed
/// `actions`): the sheet's (or its body's) last child.
pub fn actions_row(key: &str, buttons: &[Button<'_>]) -> Node<Msg> {
	actions_after(None, key, buttons)
}

/// [`actions_row`] with `lead` at its start, apart from the answers.
pub fn actions_after(lead: Option<Node<Msg>>, key: &str, buttons: &[Button<'_>]) -> Node<Msg> {
	ui::row()
		.align("center")
		.gap("sm")
		.key("actions")
		.role("omp.actions")
		.children(lead)
		.child(ui::spacer().grow(1.0).key("fill"))
		.children(buttons.iter().map(|b| {
			let row = ui::row()
				.align("center")
				.gap("xs")
				.key(b.act)
				.role("omp.btn")
				.title(format!("{}  {}", b.label, b.hint))
				.on_click(msg(key, Action::Act(b.act.to_owned())))
				.child(ui::text(b.label).key("label"))
				.child(ui::kbd(b.keys.iter().copied()).key("keys"));
			if b.primary { row.tone("accent") } else { row }
		}))
		.into()
}

/// A button that puts a question aside (⌥H), for the start of its actions.
pub fn hide_button(key: &str) -> Node<Msg> {
	let label = stencil_i18n::tr!("overlay.hide");
	ui::row()
		.align("center")
		.gap("xs")
		.key("hide")
		.role("omp.btn")
		.title(stencil_i18n::tr!("overlay.hide_until_ready").into_owned())
		.actions(ui::Actions::new().click("hide"))
		.on_click(msg(key, Action::Act("hide".to_owned())))
		.child(ui::text(label.into_owned()).key("label"))
		.child(ui::kbd(["alt", "h"]).key("keys"))
		.into()
}

/// A question put aside: one line of what it asks with the button `leave`
/// that ends it and Show, as omp's hidden ask. `role` names what it is, so
/// Tern still files it as one; omp's own `omp.editor.ask.hidden` would read
/// as the composer, which stays under this one.
pub fn parked_node(
	key: &str,
	role: &str,
	kind: &str,
	summary: &str,
	leave: &Button<'_>,
) -> ui::Col<Msg> {
	let show = stencil_i18n::tr!("overlay.show");
	let button = |act: &str, label: &str, title: String| {
		ui::row()
			.align("center")
			.gap("xs")
			.key(act)
			.role("omp.btn")
			.title(title)
			.on_click(msg(key, Action::Act(act.to_owned())))
			.child(ui::text(label).key("label"))
	};
	let summary = ui::text(vec![
		ui::span(format!("{kind}  ")).style("muted"),
		ui::span(summary.trim().lines().next().unwrap_or_default()),
	])
	.key("summary")
	.role("omp.ask.summary")
	.truncate("end");
	let actions = ui::row()
		.align("center")
		.gap("sm")
		.key("actions")
		.role("omp.actions")
		.child(summary)
		.child(button(leave.act, leave.label, leave.label.to_owned()))
		.child(
			button("show", &show, stencil_i18n::tr!("overlay.show_the_question").into_owned())
				.tone("accent"),
		);
	ui::col().key(key).role(role).child(actions)
}

/// One row of an ask sheet's option list.
pub struct Choice {
	/// The row's key (unique in the list, no `.`).
	pub id:          String,
	/// Its label.
	pub label:       String,
	/// A second line.
	pub detail:      Option<String>,
	/// The user's note on it, after the second line.
	pub note:        Option<String>,
	/// An icon before the label.
	pub icon:        Option<&'static str>,
	/// A checked checkbox row.
	pub checked:     bool,
	/// `omp.ask.option` (radio), `omp.ask.check` or `omp.ask.other`.
	pub role:        &'static str,
	/// Marked as the recommended answer.
	pub recommended: bool,
}

impl Choice {
	/// A radio row.
	pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
		Self {
			id:          id.into(),
			label:       label.into(),
			detail:      None,
			note:        None,
			icon:        None,
			checked:     false,
			role:        "omp.ask.option",
			recommended: false,
		}
	}
}

/// An ask sheet's choices. Only the list holding the keys highlights a row.
/// `list_key` is its own key.
pub fn option_list(
	key: &str,
	list_key: &str,
	choices: &[Choice],
	selected: Option<String>,
) -> Node<Msg> {
	let (select, activate) = (key.to_owned(), key.to_owned());
	let mut list = ui::list()
		.key(list_key)
		.role("omp.ask.options")
		.on_select(move |item| msg(&select, Action::Select(item.to_owned())))
		.on_activate(move |item| msg(&activate, Action::Activate(item.to_owned())));
	if let Some(row) = selected {
		list = list.selected(row);
	}
	list
		.children(choices.iter().map(|c| {
			let mut item = ui::item(spans![c.label.as_str()])
				.key(c.id.as_str())
				.role(c.role);
			let mut detail = Vec::new();
			if let Some(text) = &c.detail {
				let span = ui::span(text.as_str());
				detail.push(if c.role == "omp.ask.other" {
					span.style("dim")
				} else {
					span
				});
			}
			if let Some(note) = &c.note {
				detail.push(ui::span("  ✎ ").style("dim"));
				detail.push(ui::span(note.replace('\n', " ")).style("em"));
			}
			if !detail.is_empty() {
				item = item.detail(detail);
			}
			// chosen: a radio fills with its dot, a checkbox with a check (as
			// omp's ask)
			if c.checked {
				item = item.tone("success");
				if c.role == "omp.ask.check" {
					item = item.icon("check");
				}
			} else if let Some(icon) = c.icon {
				item = item.icon(icon);
			}
			if c.recommended {
				item = item.value(ui::span(stencil_i18n::tr!("overlay.recommended")).style("accent"));
			}
			item
		}))
		.into()
}

/// The last component of a derived item id: the row's key.
pub fn item_key(item: &str) -> &str {
	item.rsplit('.').next().unwrap_or(item)
}

/// ↑/↓ (⌃P/⌃N) through `count` rows, wrapping; `None` when `key` isn't a
/// move.
pub fn moved(key: &Key, at: usize, count: usize) -> Option<usize> {
	if count == 0 {
		return None;
	}
	if key.is("up") || key.is("ctrl+p") {
		Some((at + count - 1) % count)
	} else if key.is("down") || key.is("ctrl+n") {
		Some((at + 1) % count)
	} else {
		None
	}
}

/// The row a digit key 1–9 picks among `count`, 0-based.
pub fn digit(key: &Key, count: usize) -> Option<usize> {
	if key.ctrl || key.alt || key.meta {
		return None;
	}
	let n = key.name.parse::<usize>().ok()?;
	(1..=count.min(9)).contains(&n).then(|| n - 1)
}

#[cfg(test)]
mod tests {
	use std::{cell::RefCell, rc::Rc};

	use super::*;

	/// What the [`Sheet`]s of a stack were asked, in order.
	type Heard = Rc<RefCell<Vec<String>>>;

	/// An overlay with one field and one button, docked or floating. It closes
	/// on Enter and is put aside by H.
	struct Sheet {
		key:    &'static str,
		docked: bool,
		aside:  bool,
		heard:  Heard,
	}

	impl Sheet {
		fn new(key: &'static str, docked: bool) -> Self {
			Self { key, docked, aside: false, heard: Rc::default() }
		}

		fn hear(&self, what: &str) {
			self.heard.borrow_mut().push(format!("{} {what}", self.key));
		}
	}

	impl Overlay for Sheet {
		fn key(&self) -> &str {
			self.key
		}

		fn docked(&self) -> bool {
			self.docked || self.aside
		}

		fn focus(&self, id: &str) -> Option<String> {
			Some(format!("{id}.field"))
		}

		fn node(&self, _id: &str) -> Node<Msg> {
			let button = Button {
				act:     "allow",
				label:   "Allow",
				keys:    &["enter"],
				hint:    "enter",
				primary: true,
			};
			let sheet = ui::col().key(self.key);
			sheet.child(actions_row(self.key, &[button])).into()
		}

		fn key_press(&mut self, key: &Key) -> Step {
			self.hear(&key.name);
			match key.name.as_str() {
				"enter" => Step::Close,
				"h" => {
					self.aside = true;
					Step::Stay
				},
				_ => Step::Stay,
			}
		}

		fn action(&mut self, action: Action) -> Step {
			if let Action::Act(act) = &action {
				self.hear(act);
			}
			Step::Stay
		}

		fn paste(&mut self, _text: &str) -> bool {
			true
		}

		fn parked(&self) -> bool {
			self.aside
		}

		fn park(&mut self) {
			self.aside = !self.docked;
		}

		fn resume(&mut self) {
			self.aside = false;
		}

		fn skip(&self) -> Option<Effect> {
			Some(Effect::NewSession)
		}
	}

	fn taken(outcome: Outcome) -> bool {
		matches!(outcome, Outcome::Taken(_))
	}

	/// A stack whose time stands still, and what its [`Sheet`]s hear.
	fn stack() -> (Stack, impl Fn(&'static str, bool) -> Sheet, Heard) {
		let mut stack = Stack::default();
		stack.pass(Duration::ZERO);
		let heard = Heard::default();
		let log = Rc::clone(&heard);
		let sheet = move |key, docked| Sheet { heard: Rc::clone(&log), ..Sheet::new(key, docked) };
		(stack, sheet, heard)
	}

	fn press(stack: &mut Stack, keys: &[&str]) {
		for key in keys {
			stack.key_press(&Key::named(*key));
		}
	}

	fn act(name: &str) -> Action {
		Action::Act(name.to_owned())
	}

	#[test]
	fn a_docked_question_holds_the_keys_until_it_lends_them_to_the_composer() {
		let mut stack = Stack::default();
		stack.open(Sheet::new("ask", true));
		assert!(stack.nodes().is_empty(), "nothing floats in the layer");
		assert!(stack.dialog("dialog").is_some());
		assert!(stack.folded());
		assert_eq!(stack.focus("input", "dialog").as_deref(), Some("dialog.ask.field"));
		assert!(taken(stack.key_press(&Key::named("x"))));

		assert!(stack.lend(), "a click on the folded composer");
		assert!(!stack.lend(), "lent once");
		assert!(!stack.modal() && !stack.folded());
		assert_eq!(stack.focus("input", "dialog").as_deref(), Some("input"));
		assert!(!taken(stack.key_press(&Key::named("x"))), "the composer types");

		assert!(stack.reclaim(), "Esc in the composer");
		assert!(!stack.reclaim());
		assert_eq!(stack.focus("input", "dialog").as_deref(), Some("dialog.ask.field"));

		stack.lend();
		stack.action("ask", Action::Focus("field".into()));
		assert!(stack.folded(), "a click in the question takes the keys back");

		stack.lend();
		stack.open(Sheet::new("picker", false));
		assert_eq!(stack.nodes().len(), 1);
		assert_eq!(stack.focus("input", "dialog").as_deref(), Some("layer.picker.field"));
		stack.close("picker");
		assert_eq!(
			stack.focus("input", "dialog").as_deref(),
			Some("dialog.ask.field"),
			"the question has the keys again once the picker over it closes"
		);
	}

	#[test]
	fn what_the_agent_raised_drops_what_would_answer_it_for_a_moment() {
		let (mut stack, sheet, heard) = stack();
		stack.raise(sheet("ask", true));
		// Nobody has seen it before it is drawn, however long that takes.
		stack.pass(ARM);
		press(&mut stack, &["x"]);
		stack.action("ask", act("allow"));
		stack.drawn();
		press(&mut stack, &["x"]);
		stack.action("ask", act("allow"));
		assert!(!stack.paste("text"), "the composer's");
		assert!(heard.borrow().is_empty());
		// Turning it down needs no reading.
		stack.action("ask", act("deny"));
		press(&mut stack, &["escape"]);
		assert_eq!(heard.take(), ["ask deny", "ask escape"]);
		// A click counts from when it was drawn, a key from the last one too.
		stack.pass(ARM / 2);
		press(&mut stack, &["x"]);
		stack.pass(ARM / 2);
		press(&mut stack, &["x"]);
		assert!(heard.borrow().is_empty(), "still the same burst of keys");
		stack.pass(ARM);
		press(&mut stack, &["x"]);
		stack.action("ask", act("allow"));
		assert!(stack.paste("text"));
		assert_eq!(heard.take(), ["ask x", "ask allow"]);
	}

	#[test]
	fn what_the_user_opened_takes_keys_and_clicks_at_once() {
		let (mut stack, sheet, heard) = stack();
		for docked in [false, true] {
			stack.open(sheet("mine", docked));
			press(&mut stack, &["x"]);
			stack.action("mine", act("allow"));
			assert!(stack.paste("text"));
			assert_eq!(heard.take(), ["mine x", "mine allow"]);
		}
	}

	#[test]
	fn what_the_agent_raises_goes_under_what_the_user_has_open_and_waits_there() {
		let (mut stack, sheet, heard) = stack();
		stack.open(sheet("mine", false));
		stack.raise(sheet("ask", true));
		stack.settle(true);
		press(&mut stack, &["x"]);
		assert_eq!(stack.focus("input", "dialog").as_deref(), Some("layer.mine.field"));
		stack.drawn();
		stack.pass(ARM);
		// Enter closes it; the second one is for nobody.
		press(&mut stack, &["enter", "enter"]);
		assert_eq!(heard.take(), ["mine x", "mine enter"]);
		stack.drawn();
		stack.pass(ARM);
		press(&mut stack, &["enter"]);
		assert_eq!(heard.take(), ["ask enter"]);

		// Put aside, what the user opened is no longer in the way.
		stack.open(sheet("mine", false));
		stack.raise(sheet("ask", true));
		press(&mut stack, &["h"]);
		assert_eq!(stack.focus("input", "dialog").as_deref(), Some("dialog.ask.field"));
		let shown = stack.dialog("dialog").expect("a sheet");
		assert_eq!(shown.props()["key"], "ask");
	}

	#[test]
	fn the_composer_keeps_the_keys_while_something_is_written_there() {
		for docked in [true, false] {
			let (mut stack, sheet, heard) = stack();
			stack.raise(sheet("ask", docked));
			stack.settle(true);
			stack.drawn();
			stack.pass(ARM);
			assert!(!taken(stack.key_press(&Key::named("enter"))));
			assert!(!stack.folded() && !stack.asks() && !stack.skips());
			assert!(stack.skip().is_none(), "a message leaves it open");
			assert!(stack.nodes().is_empty(), "it covers nothing");
			// Whatever the user opens over it and closes changes nothing.
			stack.open(sheet("mine", false));
			press(&mut stack, &["enter"]);
			stack.settle(false);
			assert_eq!(stack.focus("input", "dialog").as_deref(), Some("input"));
			assert!(stack.skip().is_none());
			assert_eq!(heard.take(), ["mine enter"]);
			// An answer from outside does not take them either.
			stack.answer("ask", act("copy"));
			assert_eq!(stack.focus("input", "dialog").as_deref(), Some("input"));

			assert!(stack.reclaim(), "Esc in the composer");
			stack.settle(true);
			assert_ne!(stack.focus("input", "dialog").as_deref(), Some("input"));
			assert_eq!(heard.take(), ["ask copy"]);
		}
	}

	#[test]
	fn a_sheet_without_the_keys_tells_none() {
		fn told(node: &Node<Msg>) -> bool {
			let title = node.props().get("title").and_then(Value::as_str);
			node.kind() == "kbd"
				|| title.is_some_and(|title| title.contains("enter"))
				|| node.child_nodes().iter().any(told)
		}
		let (mut stack, sheet, _) = stack();
		let tells = |stack: &Stack| told(&stack.dialog("dialog").expect("a sheet"));
		stack.raise(sheet("ask", true));
		stack.settle(true);
		assert!(!tells(&stack), "the composer kept them");
		stack.reclaim();
		assert!(tells(&stack));
		stack.lend();
		assert!(!tells(&stack), "the composer was given them");
		stack.reclaim();
		stack.open(sheet("mine", false));
		assert!(!tells(&stack), "the picker over it has them");
		stack.close("mine");
		assert!(tells(&stack));
	}

	#[test]
	fn the_buttons_of_a_sheet_without_the_keys_still_answer() {
		let button = Button {
			act:     "allow",
			label:   "Allow",
			keys:    &["enter"],
			hint:    "enter",
			primary: true,
		};
		let sheet: Node<Msg> = ui::col()
			.child(hide_button("ask"))
			.child(actions_row("ask", &[button]))
			.child(ui::button("Copy").key("copy").keys(["c"]))
			.into();
		let bare = without_keys(sheet);
		let [hide, actions, copy] = bare.child_nodes() else {
			panic!("{bare:?}");
		};
		let title = stencil_i18n::tr!("overlay.hide_until_ready");
		let (says, _) = title.split_once("  ").expect("its keys");
		assert_eq!(hide.props()["title"], says, "what it is for is still told");
		let allow = &actions.child_nodes()[1];
		assert_eq!(allow.props().get("title"), None, "its label alone is no tooltip");
		assert!(format!("{allow:?}").contains("handlers: [Click]"), "{allow:?}");
		assert_eq!(copy.props().get("keys"), None);
	}
}
