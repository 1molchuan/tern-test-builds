//! What the pet hears of one window's agent panes: omp (and Hermes)
//! sessions, read from what Tern already knows of them, with no hooks.
//!
//! Each sync after the window rendered while the pet is out, [`Watch::look`]
//! compares every agent pane ([`Pane::is_agent`]) with what it saw last:
//!
//! - working: its program says it works (OSC 7501, or OSC 9;4 standing in),
//!   with the model its chat's dock shows (its composer's model part, or omp's
//!   status bar segment: [`part::model`]);
//! - finished: it said it finished more often ([`Pane::turns`]), with the
//!   session's title;
//! - waiting: an ask, plan review or permission overlay opened in its chat's
//!   `layer` region, else its status report says it is blocked on a question, a
//!   permission or a login ([`Blocker`]);
//! - edits: a tool card in its chat ([`part::omp_tool`]) turned `done` with a
//!   `+a −r` stat and a file path, while the session works (a resumed session's
//!   replayed history never counts).
//!
//! A pane seen for the first time, or a chat replaced by a new one, only
//! sets the baseline. The walk for tool cards visits only the subtrees that
//! changed since the last look ([`Node::subtree`] stamps).

use std::collections::{HashSet, hash_map::Entry};

use stencil_clawdi::agents::{AgentNews, Ask, FileEdit};
use stencil_term::{
	status::{Blocker, State},
	surface::{Document, Node, SurfaceId, part},
};

use crate::{
	plugins::ops::agents::{chat, content, find, role},
	program::Program,
	session::{Pane, Session},
};

/// What a window watches of its agent panes for the pet.
#[derive(Default)]
pub struct Watch {
	/// The agent panes, by id.
	panes:   stencil_hash::HashMap<u64, Watched>,
	/// The models of its working sessions, as last reported.
	working: Vec<String>,
}

/// What [`Watch::look`] last saw of one agent pane.
struct Watched {
	/// Its program said it works.
	working: bool,
	/// Its finished turns.
	turns:   u32,
	/// What it asks of the user: its chat's overlays', else its blocked
	/// status report's.
	waiting: Option<Ask>,
	/// What its chat's overlays asked of the user.
	overlay: Option<Ask>,
	/// The chat looked at, and its document version then.
	doc:     Option<(SurfaceId, u64)>,
	/// The model its chat showed then.
	model:   String,
	/// Tool calls already reported, or done before the watch began, by key.
	tools:   HashSet<String>,
}

impl Watch {
	/// The news of `session`'s agent panes since the last look, and the
	/// models of its working sessions when they changed.
	pub fn look(&mut self, session: &Session) -> (Vec<AgentNews>, Option<Vec<String>>) {
		let mut news = Vec::new();
		let mut working = Vec::new();
		let mut agents = Vec::new();
		for pane in session.panes.iter().filter(|pane| pane.is_agent()) {
			agents.push(pane.id);
			let busy = pane.state() == Some(State::Working);
			let watched = match self.panes.entry(pane.id) {
				Entry::Vacant(entry) => entry.insert(Watched::baseline(pane, busy)),
				Entry::Occupied(entry) => {
					let watched = entry.into_mut();
					watched.look(pane, busy, &mut news);
					watched
				},
			};
			if busy {
				working.push(watched.model.clone());
			}
		}
		self.panes.retain(|id, _| agents.contains(id));
		let changed = (working != self.working).then(|| {
			self.working.clone_from(&working);
			working
		});
		(news, changed)
	}
}

impl Watched {
	/// The baseline of `pane`: what it shows now is no news.
	fn baseline(pane: &Pane, busy: bool) -> Self {
		let mut watched = Self {
			working: busy,
			turns:   pane.signals.turns,
			waiting: None,
			overlay: None,
			doc:     None,
			model:   String::new(),
			tools:   HashSet::new(),
		};
		watched.read(pane, busy, None);
		watched
	}

	/// Adds what changed in `pane` since the last look to `news`.
	fn look(&mut self, pane: &Pane, busy: bool, news: &mut Vec<AgentNews>) {
		if pane.signals.turns > self.turns {
			news.push(AgentNews::Finished { agent: name(pane), title: title(pane) });
		}
		self.turns = pane.signals.turns;
		let was = self.waiting;
		self.read(pane, busy || self.working, Some(&mut *news));
		if let Some(ask) = self.waiting
			&& was != Some(ask)
		{
			news.push(AgentNews::Waiting { agent: name(pane), ask, title: title(pane) });
		}
		self.working = busy;
	}

	/// Reads what `pane` asks of the user, and its chat
	/// ([`Watched::read_chat`]).
	fn read(&mut self, pane: &Pane, busy: bool, news: Option<&mut Vec<AgentNews>>) {
		self.read_chat(pane, busy, news);
		self.waiting = self.overlay.or_else(|| blocked(pane));
	}

	/// Reads `pane`'s chat where it changed: its model, what its overlays
	/// ask, and (into `news`, while `busy`) the files its tool calls edited.
	/// Without `news`, or in a chat it did not see before, it takes in the
	/// history without telling.
	fn read_chat(&mut self, pane: &Pane, busy: bool, news: Option<&mut Vec<AgentNews>>) {
		let Some(surface) = chat(pane) else {
			self.overlay = None;
			return;
		};
		let doc = surface.doc();
		let key = surface.key();
		let since = match self.doc {
			Some((seen, version)) if seen == key => {
				if version == doc.version() {
					return;
				}
				Some(version)
			},
			_ => None,
		};
		self.doc = Some((key, doc.version()));
		self.model = doc
			.get("dock")
			.and_then(|dock| find(doc, dock, &part::model))
			.map_or_default(|node| content(doc, node));
		self.overlay = doc.get("layer").and_then(|layer| asks(doc, layer));
		let Some(main) = doc.get("main") else {
			return;
		};
		let mut edits = Vec::new();
		tools(doc, main, since.unwrap_or(0), &mut self.tools, &mut edits);
		if let (Some(news), Some(_), true, false) = (news, since, busy, edits.is_empty()) {
			news.push(AgentNews::Edited {
				cwd: Some(pane.dir.path.to_string_lossy().into_owned()),
				edits,
			});
		}
	}
}

/// What the overlays at or below `node` ask of the user, if anything.
fn asks(doc: &Document, node: &Node) -> Option<Ask> {
	let ask = match role(node) {
		r if r.starts_with("omp.overlay.ask") => Some(Ask::Question),
		r if r.starts_with("omp.overlay.planReview") => Some(Ask::Plan),
		r if r.starts_with("omp.overlay.permission") => Some(Ask::Permission),
		_ => None,
	};
	ask.or_else(|| doc.children(node).find_map(|child| asks(doc, child)))
}

/// What `pane`'s status report is blocked on, as the pet tells it: a login
/// is a permission it needs.
fn blocked(pane: &Pane) -> Option<Ask> {
	Some(match pane.status()?.blocker? {
		Blocker::Question => Ask::Question,
		Blocker::Permission | Blocker::Auth => Ask::Permission,
	})
}

/// Collects into `edits` the file edits of the tool cards at or below
/// `node` changed after stamp `since` that turned `done` and are not in
/// `seen` (which takes them in).
fn tools(
	doc: &Document,
	node: &Node,
	since: u64,
	seen: &mut HashSet<String>,
	edits: &mut Vec<FileEdit>,
) {
	if node.subtree() <= since {
		return;
	}
	if part::omp_tool(node).is_some()
		&& node.version() > since
		&& node.props().get("status").and_then(|s| s.as_str()) == Some("done")
		&& let Some(key) = node.props().get("key").and_then(|k| k.as_str())
		&& seen.insert(key.to_owned())
		&& let Some(edit) = edit(node)
	{
		edits.push(edit);
	}
	for child in doc.children(node) {
		tools(doc, child, since, seen, edits);
	}
}

/// The file and line counts a done tool card shows: its target path (its
/// `file://` link when it has one) and a `+a −r` stat among its `meta`.
fn edit(node: &Node) -> Option<FileEdit> {
	let props = node.props();
	let path = props
		.get("href")
		.and_then(|href| href.as_str()?.strip_prefix("file://"))
		.map(str::to_owned)
		.or_else(|| {
			let target = props.get("target")?.as_str()?;
			// `path:line` points into the file.
			let path = target
				.rsplit_once(':')
				.filter(|(_, line)| line.bytes().all(|b| b.is_ascii_digit()))
				.map_or(target, |(path, _)| path);
			Some(path.to_owned())
		})?;
	let (added, removed) = props
		.get("meta")?
		.as_array()?
		.iter()
		.find_map(|meta| stat(meta.as_str()?))?;
	Some(FileEdit { path, added, removed })
}

/// A `+2 −1` line stat (a typographic or ASCII minus).
fn stat(meta: &str) -> Option<(u32, u32)> {
	let mut parts = meta.split_whitespace();
	let added = parts.next()?.strip_prefix('+')?.parse().ok()?;
	let removed = parts.next()?.strip_prefix(['−', '-'])?.parse().ok()?;
	parts.next().is_none().then_some((added, removed))
}

/// The agent's name on the pet's bubbles.
fn name(pane: &Pane) -> String {
	match Program::of(pane) {
		Program::Hermes => "Hermes",
		Program::Omp => "omp",
		program @ (Program::Claude | Program::Codex) => program.label(),
		_ => "Your agent",
	}
	.to_owned()
}

/// The session's title.
fn title(pane: &Pane) -> Option<String> {
	pane.title().map(str::to_owned)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reads_line_stats() {
		assert_eq!(stat("+2 −1"), Some((2, 1)));
		assert_eq!(stat("+34 -0"), Some((34, 0)));
		assert_eq!(stat("4 steps"), None);
		assert_eq!(stat("+2 −1 lines"), None);
	}
}
