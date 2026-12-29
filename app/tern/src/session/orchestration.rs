//! Agent relationships across the machines attached to a window.
//! Pane ids include a window-local host slot. Only the opaque thread keys
//! travel in the layout each daemon keeps, never another host's pane id.

pub(crate) mod api;
pub(crate) mod defaults;
pub(crate) mod delegated;
pub(crate) mod discover;
mod handoff;
pub(crate) use handoff::carries_history;
pub(crate) mod ledger;
mod mention;
pub(crate) use tern_mentions::exact_mentions;
pub(super) mod tasks;
#[cfg(all(test, desktop))]
mod tests_remote;
#[cfg(all(test, desktop))]
pub(crate) mod tests_tasks;

use serde::{Deserialize, Serialize};
use stencil_hash::HashMap;
use stencil_term::surface::SurfaceId;

use super::{Pane, Session, hosts, shell_events::SessionHandle, webdata};
use crate::plugins::ops::agents;

/// What keeps text whole on its way from Windows PowerShell 5 into a command:
/// its pipes carry ASCII unless told otherwise.
pub(crate) const PS5_PIPE: &str = "In Windows PowerShell 5, run $OutputEncoding = \
                                   [Text.Encoding]::UTF8 before piping non-English text.";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Thread {
	pub id:             String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub parent:         Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub title:          Option<String>,
	/// How many calls deep it is (0: nobody called it). It travels with the
	/// chat, whose machine does not know the ledger it was called from.
	#[serde(default, skip_serializing_if = "is_zero")]
	pub depth:          u8,
	/// The user keeps it at the top of the navigator.
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub pinned:         bool,
	/// A snapshot for the first message of an independent chat.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) handoff: Option<Box<handoff::Handoff>>,
	/// The session the chat is ([`Pane::chat_session`]), once something was
	/// said in it: with another one loaded, the pane shows another chat
	/// ([`Self::follow`]).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	session:            Option<String>,
	/// The chats of the sessions the pane showed before, the latest last.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	before:             Vec<Self>,
}

/// How many chats of a pane's earlier sessions are remembered.
const REMEMBERED: usize = 16;

/// What tells `session` from others, wherever it is kept: omp moves a session
/// to another folder under its file's name.
fn session_name(session: SessionHandle<&str>) -> &str {
	match session {
		SessionHandle::Omp(file) => file.rsplit(['/', '\\']).next().unwrap_or(file),
		SessionHandle::Acp(session) => session,
	}
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde passes a reference")]
const fn is_zero(depth: &u8) -> bool {
	*depth == 0
}

impl Thread {
	pub(super) fn new(parent: Option<String>, title: Option<String>) -> Self {
		Self::with_id(webdata::space_key(), parent, title)
	}

	pub(super) const fn with_id(id: String, parent: Option<String>, title: Option<String>) -> Self {
		Self {
			id,
			parent,
			title,
			depth: 0,
			pinned: false,
			session: None,
			before: Vec::new(),
			handoff: None,
		}
	}

	/// Becomes the chat of session `now`, which the pane shows: the one it was
	/// when the pane showed that before, else a new one, nobody's task. True
	/// when anything of it changed. Until something is `spoken` in it a chat
	/// is no session's, as an agent may open several before its first prompt.
	/// It stays the same chat where `now` took the place of one of the sessions
	/// `was`: its user went back in the conversation.
	fn follow(&mut self, now: &str, was: &[String], spoken: impl FnOnce() -> bool) -> bool {
		if self.session.as_deref() == Some(now) {
			return false;
		}
		if let Some(before) = &self.session
			&& was.contains(before)
		{
			self.session = Some(now.to_owned());
			return true;
		}
		let known = self
			.before
			.iter()
			.position(|t| t.session.as_deref() == Some(now));
		let mut next = if let Some(at) = known {
			self.before.remove(at)
		} else if let Some(was) = &self.session {
			// Every window that shows the chat has to come to the same one.
			let half = |salt: &str| {
				stencil_hash::stable_hash(format!("{salt}\0{}\0{was}\0{now}", self.id).as_bytes())
			};
			Self::with_id(format!("{:016x}{:016x}", half("a"), half("b")), None, None)
		} else {
			// Bind pending history to the first session, even before the
			// user speaks. Opening a different session must not inherit it.
			let spoken = self.handoff.is_some() || spoken();
			if spoken {
				self.session = Some(now.to_owned());
			}
			return spoken;
		};
		next.before = std::mem::take(&mut self.before);
		next.pinned = self.pinned;
		// Another session is no way around how deep agents may call agents.
		next.depth = next.depth.max(self.depth);
		let left = std::mem::replace(self, next);
		if left.session.is_some() {
			self.before.push(left);
			let over = self.before.len().saturating_sub(REMEMBERED);
			self.before.drain(..over);
		}
		true
	}
}

impl Pane {
	/// Has its chat's reference follow the session it shows; true when it
	/// changed.
	fn follow_session(&mut self) -> bool {
		if !self.is_agent() {
			return false;
		}
		let Some(mut thread) = self.agent.thread.take() else {
			return false;
		};
		let changed = self.chat_session().is_some_and(|session| {
			let now = session_name(session);
			// Only then is its chat asked: every look comes by here.
			let was = if thread.session.as_deref().is_none_or(|before| before == now) {
				Vec::new()
			} else if agents::tells_of(self).is_some_and(|told| told != now) {
				// What it says of this one is on its way.
				return false;
			} else {
				agents::took_place_of(self)
			};
			thread.follow(now, &was, || agents::spoken(self))
		});
		self.agent.thread = Some(thread);
		changed
	}
}

impl Session {
	/// Has every chat's reference follow the session its pane shows; true when
	/// one changed.
	fn follow_sessions(&mut self) -> bool {
		let mut changed = false;
		for pane in &mut self.panes {
			changed |= pane.follow_session();
		}
		if changed {
			self.touch();
		}
		changed
	}

	/// The reference of the chat in pane `pane`, given one if it has none
	/// yet; `None` when the pane is gone or runs no agent.
	fn refer(&mut self, pane: u64) -> Option<api::ChatRef> {
		if self.pane_mut(pane)?.follow_session() {
			self.touch();
		}
		let found = self.pane_mut(pane).filter(|p| p.is_agent())?;
		if let Some(thread) = &found.agent.thread {
			return Some(api::ChatRef(thread.id.clone()));
		}
		let thread = Thread::new(None, None);
		let chat = api::ChatRef(thread.id.clone());
		found.agent.thread = Some(thread);
		// Its machine keeps it with the window's structure.
		self.touch();
		Some(chat)
	}

	/// Whether a pane shows the chat `key`, or did before another session was
	/// loaded in it.
	#[cfg(native)]
	fn has_chat(&self, key: &str) -> bool {
		let threads = self.panes.iter().filter_map(|p| p.agent.thread.as_ref());
		threads
			.flat_map(|thread| thread.before.iter().chain([thread]))
			.any(|thread| thread.id == key)
	}

	/// Keeps the chat in pane `pane` at the top of the navigator, or no
	/// longer. Its machine remembers it with the chat.
	pub(crate) fn pin_chat(&mut self, pane: u64, pinned: bool) {
		if self.refer(pane).is_none() {
			return;
		}
		let thread = self
			.pane_mut(pane)
			.and_then(|pane| pane.agent.thread.as_mut());
		if let Some(thread) = thread.filter(|thread| thread.pinned != pinned) {
			thread.pinned = pinned;
			self.touch();
		}
	}

	/// Called only after a successful launch. Closing or disconnecting a
	/// parent never makes its children unreachable in their own workspaces.
	pub(crate) fn register_task(&mut self, pane: u64, parent: Option<u64>, title: Option<String>) {
		let host = parent.map(hosts::host_of);
		let parent = parent.filter(|&id| id != pane).and_then(|id| {
			let agent = &mut self.pane_mut(id)?.agent;
			let thread = agent.thread.get_or_insert_with(|| Thread::new(None, None));
			Some(thread.id.clone())
		});
		let depth = parent.as_ref().zip(host).map_or(0, |(p, host)| {
			self
				.depth_on(host, &api::ChatRef(p.clone()))
				.saturating_add(1)
		});
		if let Some(child) = self.pane_mut(pane) {
			child.agent.thread = Some(Thread { depth, ..Thread::new(parent, title) });
			self.touch();
		}
	}

	/// Makes the chat in pane `pane` nobody's task: it stands on its own.
	#[cfg(native)]
	fn release_chat(&mut self, pane: u64) {
		let thread = self
			.pane_mut(pane)
			.and_then(|pane| pane.agent.thread.as_mut());
		if let Some(thread) = thread {
			thread.parent = None;
			thread.depth = 0;
			self.touch();
		}
	}

	/// The chat that opened this pane, including after a reconnect. A
	/// different session in the same pane has a different thread.
	pub(super) fn launched_by(&self, child: &Pane) -> Option<&Pane> {
		let parent = child.agent.thread.as_ref()?.parent.as_ref()?;
		self.panes.iter().find(|pane| {
			pane.id != child.id
				&& pane.agent.thread.as_ref().is_some_and(|t| t.id == *parent)
				&& pane.is_agent()
		})
	}

	/// An existing chat also has a way back while it works for another chat.
	pub(crate) fn parent_chat(&self, child: &Pane) -> Option<&Pane> {
		let thread = child.agent.thread.as_ref()?;
		let parent = if thread.parent.is_some() {
			self.launched_by(child)?
		} else {
			let (host, task) = self.task_records().find(|(host, task)| {
				!task.launch
					&& !task.state.ended()
					&& task.chat.0 == thread.id
					&& self
						.task_pane(*host, task)
						.is_some_and(|p| p.id == child.id)
			})?;
			self
				.chat_on(host, &task.parent)
				.filter(|p| p.id != child.id && p.is_agent())?
		};
		self.pane_space(parent.id).map(|_| parent)
	}

	/// The chats each chat called, by pane: those opened for it, which name
	/// it as their thread's parent, and those working on a task of its.
	/// Direct links only, made from the chats the window has, so none points
	/// at a recycled host slot.
	pub(crate) fn delegations(&self) -> HashMap<u64, Vec<u64>> {
		let threads: Vec<_> = self
			.panes
			.iter()
			.filter_map(|pane| {
				let thread = pane.agent.thread.as_ref()?;
				pane.is_agent().then_some((pane.id, thread))
			})
			.collect();
		let owners: HashMap<_, _> = threads.iter().map(|(id, t)| (&t.id, *id)).collect();
		let mut children = HashMap::<u64, Vec<u64>>::default();
		for (id, t) in threads {
			if let Some(&owner) = t.parent.as_ref().and_then(|key| owners.get(key))
				&& id != owner
			{
				children.entry(owner).or_default().push(id);
			}
		}
		// A chat asked rather than opened keeps its own thread: it is linked
		// while the task lasts.
		for (_, task) in self.task_records().filter(|(_, t)| !t.state.ended()) {
			if let (Some(&owner), Some(&child)) =
				(owners.get(&task.parent.0), owners.get(&task.chat.0))
				&& owner != child
			{
				let links = children.entry(owner).or_default();
				if !links.contains(&child) {
					links.push(child);
				}
			}
		}
		children
	}
}

/// A pane can outlive a command, and a command can switch conversations.
/// Bind both ends before opening the picker, including the daemon instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chat {
	pub pane: u64,
	instance: u64,
	command:  u64,
	surface:  SurfaceId,
	session:  Option<String>,
	machine:  String,
	thread:   Option<String>,
}

impl Chat {
	pub(crate) fn of(session: &Session, p: &Pane) -> Option<Self> {
		let host = session.host(hosts::host_of(p.id))?;
		let live = p.term.as_ref()?.screen().surfaces().live()?;
		if host.link.state != hosts::HostState::Connected || !live.chat() || !p.alive() {
			return None;
		}
		Some(Self {
			pane:     p.id,
			instance: p.instance,
			command:  p.commands.generation,
			surface:  live.key(),
			session:  p.chat_session().map(|s| session_name(s).to_owned()),
			machine:  host.address().to_owned(),
			thread:   p.agent.thread.as_ref().map(|t| t.id.clone()),
		})
	}

	pub(crate) fn current<'a>(&self, session: &'a Session) -> Option<&'a Pane> {
		let p = session.pane(self.pane)?;
		self.is(&Self::of(session, p)?).then_some(p)
	}

	/// Whether `now`, the pane's chat as it is, is still this one. A chat
	/// gets its thread when it is first referred to; that alone makes it no
	/// other.
	pub(crate) fn is(&self, now: &Self) -> bool {
		let thread = self.thread.as_ref().or(now.thread.as_ref());
		thread == now.thread.as_ref() && Self { thread: now.thread.clone(), ..self.clone() } == *now
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
	Existing(Chat),
	Launch { host: hosts::HostId, address: String, agent: String },
}

/// An agent a `#` mention can start.
#[derive(Clone, Copy)]
pub(crate) struct Mentionable<'a> {
	/// Where it runs.
	pub host:  &'a hosts::Host,
	/// Whether that is the machine of the chat it is mentioned in.
	pub here:  bool,
	/// Its id.
	pub agent: &'a str,
	/// Its display name.
	pub title: &'a str,
	/// Whether the chat's agent may call it ([`Session::may_reach`]).
	pub may:   bool,
}

impl Mentionable<'_> {
	/// What names it after the `#`: its id, on another machine after that
	/// machine's name.
	pub(crate) fn token(&self) -> String {
		if self.here {
			self.agent.to_owned()
		} else {
			format!("{}/{}", self.host.name.replace(' ', "_"), self.agent)
		}
	}

	/// Whether [`Self::token`] is `token`, without making it.
	pub(crate) fn is_token(&self, token: &str) -> bool {
		if self.here {
			return token == self.agent;
		}
		token
			.strip_suffix(self.agent)
			.and_then(|t| t.strip_suffix('/'))
			.is_some_and(|name| {
				name.chars().eq(
					self
						.host
						.name
						.chars()
						.map(|c| if c == ' ' { '_' } else { c }),
				)
			})
	}
}

impl Session {
	/// The agents `host` can run, by id and display name; none while it is
	/// not connected.
	fn agents_on<'a>(&'a self, host: &'a hosts::Host) -> impl Iterator<Item = (&'a str, &'a str)> {
		let connected = host.link.state == hosts::HostState::Connected;
		#[cfg(desktop)]
		let (own, omp) = if connected && host.is_local() {
			(self.agents.list(), self.agents.omp())
		} else {
			(&[][..], false)
		};
		// This machine's agents come from its own list where it keeps one.
		let told = connected && !(cfg!(desktop) && host.is_local());
		let told = host
			.prefs
			.as_ref()
			.filter(|_| told)
			.map_or(&[][..], |prefs| &prefs.available_agents)
			.iter()
			.map(|(id, name)| (id.as_str(), name.as_str()));
		#[cfg(desktop)]
		let told = own
			.iter()
			.filter(|a| a.available)
			.map(|a| (a.id.as_str(), a.name.as_str()))
			.chain(omp.then_some(("omp", "omp")))
			.chain(told);
		told
	}

	#[cfg(native)]
	pub(crate) fn available_agents(&self, host: &hosts::Host) -> Vec<(String, String)> {
		self
			.agents_on(host)
			.map(|(id, name)| (id.to_owned(), name.to_owned()))
			.collect()
	}

	/// Every agent a mention in pane `origin`'s chat can start, those of its
	/// own machine first: what the picker lists and what the sent prompt
	/// names come from here.
	pub(crate) fn mentionable(&self, origin: u64) -> Vec<Mentionable<'_>> {
		let mut agents = self.mentions(origin);
		agents.retain(|m| m.may);
		agents
	}

	/// [`Self::mentionable`] and the agents that chat may not call, which
	/// Enter looks for too, to say so. An id of digits alone reads as an
	/// issue's number, so it is never one.
	pub(crate) fn mentions(&self, origin: u64) -> Vec<Mentionable<'_>> {
		let home = hosts::host_of(origin);
		let mut hosts: Vec<_> = self.hosts().iter().collect();
		hosts.sort_by_key(|h| h.id != home);
		let mut found: Vec<Mentionable<'_>> = Vec::new();
		for host in hosts {
			let first = found.len();
			let may = self.may_reach(home, host.id);
			for (agent, title) in self.agents_on(host) {
				if crate::settings::agents::valid_id(agent)
					&& !agent.bytes().all(|b| b.is_ascii_digit())
					&& found[first..].iter().all(|m| m.agent != agent)
				{
					found.push(Mentionable { host, here: host.id == home, agent, title, may });
				}
			}
		}
		found
	}

	/// Whether the window still finds out which agents run where a mention in
	/// pane `origin`'s chat looks for them: on its own machine, or `away` from
	/// it. Until it knows, a name that means one may look like none.
	pub(crate) fn finding_agents(&self, origin: u64, away: bool) -> bool {
		let home = hosts::host_of(origin);
		self
			.hosts()
			.iter()
			.filter(|h| h.link.state == hosts::HostState::Connected && (h.id != home) == away)
			.any(|h| {
				#[cfg(desktop)]
				if h.is_local() {
					return self.agents.detecting();
				}
				// One too old to tell is not waited for.
				h.prefs.is_none()
					&& h
						.link
						.client()
						.is_some_and(|c| c.level() >= crate::daemon::wire::HOST_SETTINGS_LEVEL)
			})
	}

	/// Whether the agent of pane `origin`'s chat may read and write to the
	/// chat in pane `pane`: any on a machine it may use, and those at work for
	/// it wherever they are.
	pub(crate) fn may_refer(&self, origin: u64, pane: u64) -> bool {
		let home = hosts::host_of(origin);
		if self.may_reach(home, hosts::host_of(pane)) {
			return true;
		}
		let me = self
			.pane(origin)
			.and_then(|p| p.agent.thread.as_ref())
			.map(|t| t.id.as_str());
		self.task_records().any(|(host, task)| {
			host == home
				&& Some(task.parent.0.as_str()) == me
				&& self.task_pane(host, task).is_some_and(|p| p.id == pane)
		})
	}

	/// Whether a chat listed by `may_refer` can also take a task from this
	/// caller. The operation checks ownership again when the agent sends.
	pub(crate) fn may_delegate_to_chat(&self, origin: u64, pane: &Pane) -> bool {
		let home = hosts::host_of(origin);
		if !self.may_reach(home, hosts::host_of(pane.id))
			|| !pane
				.term
				.as_ref()
				.is_some_and(|term| term.screen().surfaces().features().send)
		{
			return false;
		}
		// Asking the ones it works for would go round in a circle.
		#[cfg(native)]
		if let Some(target) = &pane.agent.thread
			&& let Some(caller) = self.pane(origin).and_then(|p| p.agent.thread.as_ref())
		{
			return !self
				.works_for(&api::ChatRef(caller.id.clone()), &api::ChatRef(target.id.clone()));
		}
		true
	}

	/// Whether timers or a claim run for tasks, which need the window to
	/// look again though nothing reaches it.
	pub(crate) fn waiting_for_reply_frame(&self) -> bool {
		self.tasks_active()
	}
}
