//! Complete a # word in the native chat editor. The grid retains focus and
//! owns the draft; the menu only handles navigation and token insertion.

use std::{borrow::Cow, ops::Range};

use stencil_hash::HashMap;
use stencil_i18n::{Arg, tr};
use stencil_kit::ToastLevel;
use stencil_term::surface::part;
use stencil_termview::GridHandle;
use stencil_ui::{
	Document, EventKind, InputEvent, Key, Modifiers, NodeId, ScrollBlock,
	css::Property,
	placement::Side,
	top_layer::{Anchor, AnchorPlacement, AnchorSizing, InputTrap, LayerTier},
	ui,
};
use tern_icons::Icon;
use tern_surface::kinds::mention;

use super::{Tern, agent_panel, composer, defer, keymap, reactive, stage};
use crate::{
	daemon::client::Client,
	plugins::ops::agents,
	program::Program,
	session::{
		Session, Toast,
		hosts::{HostId, HostState, LOCAL, host_of},
		orchestration::{Chat, Mentionable, Target, carries_history, exact_mentions},
	},
};

const MAX_SESSIONS: usize = 6;
const MAX_ROWS: usize = 24;
const REMOTE_REFRESH_COOLDOWN_MS: f64 = 5_000.0;
/// The role of a chat's own list at the caret: omp answers a `#` with its
/// prompt actions there.
const OWN_LIST: &str = "omp.autocomplete";
/// The class of a grid whose [`OWN_LIST`] gives way to the agents a `#`
/// lists (`delegate.css` hides it): from the menu opening until it is
/// dismissed or finds nobody, or, an agent picked, until the chat has taken
/// its list back.
const OVER_OWN_LIST: &str = "tn-hash-agents";

#[derive(Clone, PartialEq, Eq)]
struct Choice {
	/// What a mention calls it: an agent's token, a chat's title.
	name:     String,
	title:    String,
	host:     String,
	here:     bool,
	icon:     Icon,
	target:   Target,
	/// A chat owned by another agent can still be referenced.
	can_send: bool,
}

impl Choice {
	fn token(&self, delegate: bool) -> String {
		match &self.target {
			Target::Launch { .. } => format!("#{}", self.name),
			Target::Existing(_) => {
				let prefix = if delegate { '#' } else { '@' };
				let title = self.name.replace(['[', ']', '\n', '\r'], "");
				format!("{prefix}[{title} · {}]", self.host)
			},
		}
	}
}

struct Mention {
	token:     String,
	choice:    Choice,
	reference: bool,
}

impl Mention {
	/// A token edited into a different name or a URL fragment stops being
	/// a routing instruction. In particular, #code must not match #codex.
	fn spans<'a>(&'a self, text: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
		text
			.match_indices(self.token.as_str())
			.filter_map(|(at, token)| {
				let end = at + token.len();
				let prefix = text[..at].chars().next_back().is_none_or(boundary);
				let suffix = token.ends_with(']')
					|| text[end..]
						.chars()
						.next()
						.is_none_or(|c| !c.is_ascii_alphanumeric() && !"_-/.".contains(c));
				(prefix && suffix).then_some(at..end)
			})
	}
}

/// Belongs to the grid that owns the draft, not the window's current tab.
struct Mentions {
	origin: Chat,
	items:  Vec<Mention>,
}

fn remember(doc: &mut Document, grid: GridHandle, origin: Chat, text: &str, item: Mention) {
	let mut mentions = doc
		.take_state::<Mentions>(grid.root())
		.filter(|m| m.origin.is(&origin))
		.unwrap_or(Mentions { origin, items: Vec::new() });
	mentions
		.items
		.retain(|m| m.token != item.token && m.spans(text).next().is_some());
	mentions.items.push(item);
	doc.set_state(grid.root(), mentions);
}

pub(super) struct Picker {
	root:    NodeId,
	origin:  Chat,
	query:   String,
	choices: Vec<Choice>,
	cursor:  usize,
	word:    Range<usize>,
}

#[derive(Default)]
struct RefreshThrottle {
	last: HashMap<(HostId, u64), f64>,
}

struct PickerSync;

impl reactive::Reaction for PickerSync {
	type Props = ();

	const INPUTS: &'static [reactive::Input] = &[reactive::Input::Session];
	const PHASE: reactive::Phase = reactive::Phase::Overlays;

	fn react(app: &mut Tern, _owner: NodeId, (): &(), _: reactive::Change) {
		refresh_open(app);
	}
}

#[derive(Clone, Copy)]
struct Showing(bool);

/// What the keys look up to tell whether a draft mentions an agent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Lookup {
	/// External omp uses Enter to steer and Ctrl+Enter to queue.
	omp_running: bool,
	/// A new chat still waiting for the message that carries its history.
	handoff:     bool,
	waiting:     bool,
	/// What names each agent a draft may mean, those its chat may not call too
	/// ([`Session::mentions`]).
	tokens:      Vec<String>,
	/// Whether agents of the chat's own machine, and of others, may still be
	/// missing from [`Self::tokens`] ([`Session::finding_agents`]).
	finding:     [bool; 2],
	/// The draft of a chat that is not ready to have it edited here, as it
	/// shows it: the keys go to the chat itself meanwhile.
	unread:      Option<String>,
}

impl Lookup {
	/// Whether `text` names an agent not found yet, for all this knows.
	fn unsure(&self, text: &str) -> bool {
		self.finding.contains(&true)
			&& names(text).any(|name| self.finding[usize::from(name.contains('/'))])
	}
}

/// A draft sent before it could go with what its agent needs for the mentions
/// in it: it stays in the composer, and goes by itself once it can, unless it
/// is edited first.
struct Held {
	text:  String,
	via:   Via,
	/// When it stops waiting for agents to be found, and goes by those known.
	until: f64,
}

/// How long a draft waits for a machine to say which agents it has (ms).
const FINDING_MS: f64 = 5_000.0;

/// How the user sent a draft.
#[derive(Clone, Copy)]
enum Via {
	Enter,
	CtrlEnter,
	CtrlQ,
	/// By this button.
	Click(NodeId),
}

pub(super) fn control() -> Modifiers {
	let pc = keymap::keyboard().is_pc();
	Modifiers { primary: pc, secondary: !pc, ..Default::default() }
}

/// The draft's Enter or click goes the way it would without mentions.
struct HandedBack;

#[derive(Clone, Copy)]
enum Action {
	Move(isize),
	Hover(usize),
	Accept(Option<usize>, bool),
	Dismiss,
}

fn boundary(c: char) -> bool {
	!c.is_ascii_alphanumeric() && !"_/-.:@~\\#＃[".contains(c)
}

fn word(text: &str, caret: usize) -> Option<Range<usize>> {
	let left = text.get(..caret)?;
	let start = left.rfind(['#', '＃'])?;
	if left[..start]
		.chars()
		.next_back()
		.is_some_and(|c| !boundary(c))
	{
		return None;
	}
	let mut after = left[start..].chars().skip(1);
	if after.clone().next() == Some('/')
		|| after.any(|c| c.is_whitespace() || "[]()@#＃".contains(c))
	{
		return None;
	}
	let end = text[caret..]
		.find(|c: char| !c.is_ascii_alphanumeric() && !"_-/.".contains(c))
		.map_or(text.len(), |offset| caret + offset);
	Some(start..end)
}

fn choices(s: &Session, origin: u64, query: &str) -> Vec<Choice> {
	let local = host_of(origin);
	let matches = |label: &str| label.to_lowercase().contains(query);
	let mut rows: Vec<Choice> = s
		.mentionable(origin)
		.into_iter()
		.filter(|Mentionable { host, agent, title, .. }| {
			matches(&format!("{agent} {title} {}/{agent}", host.name))
				|| mention::agent(agent).is_some_and(|(name, _)| matches(name))
		})
		.map(|m| {
			let mark = mention::agent(m.agent);
			let title = match mark {
				Some((name, _)) if m.agent == "omp" => name,
				_ => m.title,
			};
			Choice {
				name:     m.token(),
				icon:     mark.map_or_else(|| Program::named(m.agent).mark(), |(_, icon)| icon),
				title:    title.to_owned(),
				host:     m.host.name.clone(),
				here:     m.host.is_local(),
				can_send: true,
				target:   Target::Launch {
					host:    m.host.id,
					address: m.host.address().to_owned(),
					agent:   m.agent.to_owned(),
				},
			}
		})
		.collect();
	let mut hosts: Vec<_> = s
		.hosts()
		.iter()
		.filter(|h| h.link.state == HostState::Connected)
		.collect();
	hosts.sort_by_key(|h| h.id != local);
	// Reserve space for existing chats even with a full catalog of agents.
	let mut chats = Vec::new();
	'hosts: for host in hosts {
		let mut panes: Vec<_> = s
			.panes
			.iter()
			.filter(|p| p.id != origin && host_of(p.id) == host.id && p.is_agent())
			.filter(|p| s.may_refer(origin, p.id))
			.collect();
		panes.sort_by_key(|p| std::cmp::Reverse(s.focus_recency(p.id)));
		for pane in panes {
			if chats.len() == MAX_SESSIONS {
				break 'hosts;
			}
			let Some(chat) = Chat::of(s, pane) else {
				continue;
			};
			let title = agent_panel::title(pane);
			let tab = agent_panel::tab_name(s, pane);
			let program = pane
				.with_screen_summary(|s| s.status_app.or(s.app).map(str::to_owned))
				.unwrap_or_else(|| pane.program_name());
			if !matches(&format!("{title} {program} {} {}", host.name, s.place(pane).label))
				&& !tab.is_some_and(matches)
			{
				continue;
			}
			let title = tab.map_or(title, str::to_owned);
			chats.push(Choice {
				name: title.clone(),
				title,
				host: host.name.clone(),
				here: host.is_local(),
				icon: Program::named(&program).mark(),
				can_send: s.may_delegate_to_chat(origin, pane),
				target: Target::Existing(chat),
			});
		}
	}
	rows.truncate(MAX_ROWS - chats.len());
	rows.extend(chats);
	rows
}

/// Every word of `text` after a `#` that may be an agent's name, known or not.
fn names(text: &str) -> impl Iterator<Item = &str> {
	text.match_indices(['#', '＃']).filter_map(|(at, mark)| {
		let name = &text[at + mark.len()..];
		let end = name.find(|c: char| !c.is_ascii_alphanumeric() && !"_-/.".contains(c));
		let name = &name[..end.unwrap_or(name.len())];
		(text[..at].chars().next_back().is_none_or(boundary)
			&& name.bytes().any(|b| b.is_ascii_alphabetic()))
		.then_some(name)
	})
}

/// The draft in `grid`'s composer.
fn draft(doc: &Document, grid: GridHandle) -> Option<&str> {
	let read = grid.get(doc).and_then(|g| doc.host_text(g.input()));
	read.map(|field| field.text.as_str()).or_else(|| {
		doc.state::<Lookup>(grid.root())
			.and_then(|lookup| lookup.unread.as_deref())
	})
}

fn has_mentions(doc: &Document, grid: GridHandle) -> bool {
	let Some(text) = draft(doc, grid) else {
		return false;
	};
	let picked = doc.state::<Mentions>(grid.root()).is_some_and(|mentions| {
		let mut items = mentions.items.iter();
		items.any(|m| m.spans(text).next().is_some())
	});
	picked
		|| doc.state::<Lookup>(grid.root()).is_some_and(|lookup| {
			(lookup.handoff && carries_history(text) && doc.state::<Showing>(grid.root()).is_none())
				|| !exact_mentions(text, &lookup.tokens).is_empty()
				|| lookup.unsure(text)
		})
}

/// Tern's own chats handle ordinary submissions themselves. Translate the
/// host shortcuts only for a running native omp prompt.
fn remap_omp(doc: &Document, grid: GridHandle) -> bool {
	doc.state::<Lookup>(grid.root())
		.is_some_and(|l| l.omp_running)
		&& doc.state::<Showing>(grid.root()).is_none()
		&& draft(doc, grid).is_some_and(|s| !s.trim_start().starts_with(['/', '!']))
}

/// On a legacy terminal Ctrl+Enter encodes as plain Return. omp also
/// accepts Ctrl+Q, which has a distinct byte in that mode.
fn omp_followup(app: &Tern, id: u64) -> Via {
	if app
		.session
		.pane(id)
		.and_then(|p| p.term.as_ref())
		.is_some_and(|term| term.screen().key_flags() != 0)
	{
		Via::CtrlEnter
	} else {
		Via::CtrlQ
	}
}

/// Whether drawn overlay `node` is the chat's own list, hidden under the
/// agents.
fn gives_way(doc: &Document, grid: GridHandle, node: NodeId) -> bool {
	doc.has_class(grid.root(), OVER_OWN_LIST)
		&& doc
			.attr(node, "data-role")
			.and_then(|v| v.text())
			.as_deref()
			== Some(OWN_LIST)
}

/// Whether the chat in `grid` draws its own list at the caret.
fn own_list_drawn(doc: &Document, grid: GridHandle) -> bool {
	doc.query_all_in(grid.root(), ".sf-overlay[data-role='omp.autocomplete']")
		.is_ok_and(|nodes| !nodes.is_empty())
}

fn other_overlay_open(doc: &Document, grid: GridHandle) -> bool {
	if doc.layer_owns_keys()
		|| doc
			.get_element_by_id("cmp")
			.is_some_and(|n| doc.attr(n, "hidden").is_none())
	{
		return true;
	}
	doc.query_all_in(grid.root(), ".sf-overlay, .sf-picker, .pk-inline")
		.is_ok_and(|nodes| {
			nodes.into_iter().any(|n| {
				!doc.has_class(n, "sf-hidden")
					&& doc.attr(n, "hidden").is_none()
					&& !gives_way(doc, grid, n)
			})
		})
}

/// Whether the chat shows something in its layer; `own_list`: its own list
/// at the caret counts.
fn layer_overlay_open(doc: &stencil_term::surface::Document, own_list: bool) -> bool {
	doc.get("layer").is_some_and(|layer| {
		doc.children(layer).any(|n| {
			n.kind() != stencil_term::surface::Kind::Toast
				&& (own_list || n.role() != Some(OWN_LIST))
				&& n.prop("hidden").and_then(serde_json::Value::as_bool) != Some(true)
		})
	})
}

/// Whether something of the window's own is open over `grid`'s composer.
fn covered(app: &Tern, grid: GridHandle) -> bool {
	super::complete::is_open(app)
		|| stage::overlay_holds_keys(app)
		|| super::surface::popover_open(app)
		|| other_overlay_open(&app.ui, grid)
}

fn composer_ready(app: &Tern, id: u64, grid: GridHandle) -> Option<Chat> {
	let pane = app.session.pane(id)?;
	let origin = Chat::of(&app.session, pane)?;
	let term = pane.term.as_ref()?;
	let surfaces = term.screen().surfaces();
	let surface = surfaces.live()?;
	let doc = surface.doc();
	if !surfaces.features().edit
		|| !surfaces.features().send
		|| !surface.listens()
		|| covered(app, grid)
		|| doc.has_blocking_overlay()
		|| layer_overlay_open(doc, !app.ui.has_class(grid.root(), OVER_OWN_LIST))
		|| tern_surface::View::viewing(surface).is_some()
		|| !doc
			.focus()
			.and_then(|n| doc.get(n))
			.is_some_and(|n| part::in_prompt_composer(doc, n))
	{
		return None;
	}
	Some(origin)
}

pub(super) fn bind(doc: &mut Document, grid: GridHandle, id: u64) {
	let root = grid.root();
	doc.on_capture_event(root, EventKind::FocusOut, move |doc, _| {
		if doc.state::<Showing>(root).is_some() {
			defer(doc, move |app| {
				if app
					.delegate
					.as_ref()
					.is_some_and(|menu| menu.origin.pane == id)
				{
					close(app);
				}
			});
		}
	});
	doc.on_capture_event(root, EventKind::KeyDown, move |doc, ev| {
		if doc.state::<HandedBack>(root).is_some() {
			return;
		}
		if !doc.has_class(ev.target, "tv-input") || doc.node(ev.target).input().preedit().is_some() {
			return;
		}
		if other_overlay_open(doc, grid) {
			if doc.state::<Showing>(root).is_some() {
				defer(doc, close);
			}
			return;
		}
		let via = match ev.key {
			Some(Key::Enter) if ev.mods == Modifiers::default() => Some(Via::Enter),
			Some(Key::Enter) if ev.mods == control() => Some(Via::CtrlEnter),
			Some(Key::Char('q' | 'Q')) if ev.mods == control() => Some(Via::CtrlQ),
			_ => None,
		};
		if let Some(via) = via
			&& (has_mentions(doc, grid) || remap_omp(doc, grid))
		{
			ev.prevent();
			ev.stop();
			defer(doc, move |app| submit(app, id, via));
			return;
		}
		if let Some(Showing(has_rows)) = doc.state::<Showing>(root) {
			if !has_rows && ev.key != Some(Key::Escape) {
				defer(doc, close);
				return;
			}
			let action = match ev.key {
				Some(Key::Up) => Action::Move(-1),
				Some(Key::Down) => Action::Move(1),
				Some(Key::Enter) => Action::Accept(None, ev.mods.shift),
				Some(Key::Tab) => Action::Accept(None, false),
				Some(Key::Escape) => Action::Dismiss,
				Some(Key::Left | Key::Right | Key::Home | Key::End) => {
					defer(doc, close);
					return;
				},
				_ => return,
			};
			ev.prevent();
			ev.stop();
			defer(doc, move |app| act(app, id, action));
		}
	});
	doc.on_capture_event(root, EventKind::Click, move |doc, ev| {
		if doc.state::<HandedBack>(root).is_none()
			&& !other_overlay_open(doc, grid)
			&& let Some(send) = doc.closest(ev.target, "[data-role='omp.composer.send']")
			&& (has_mentions(doc, grid) || remap_omp(doc, grid))
		{
			ev.prevent();
			ev.stop();
			defer(doc, move |app| submit(app, id, Via::Click(send)));
		}
	});
}

fn refresh_remote_agents(app: &mut Tern) {
	let now = app.ui.now;
	let body = app.ui.body();
	let mut throttle = app
		.ui
		.take_state::<RefreshThrottle>(body)
		.unwrap_or_default();
	let connected: Vec<_> = app
		.session
		.hosts()
		.iter()
		.filter(|h| !h.is_local() && h.link.state == HostState::Connected)
		.map(|h| (h.id, h.link.incarnation))
		.collect();
	throttle.last.retain(|key, _| connected.contains(key));
	for (host, incarnation) in connected {
		let due = throttle
			.last
			.get(&(host, incarnation))
			.is_none_or(|&prev| now < prev || now - prev >= REMOTE_REFRESH_COOLDOWN_MS);
		if due && app.session.refresh_remote_agents(host) {
			throttle.last.insert((host, incarnation), now);
		}
	}
	app.ui.set_state(body, throttle);
}

fn refresh_open(app: &mut Tern) {
	let Some((id, query, selected, old_choices, old_cursor, root)) =
		app.delegate.as_ref().map(|menu| {
			(
				menu.origin.pane,
				menu.query.clone(),
				menu.choices.get(menu.cursor).map(|c| c.target.clone()),
				menu.choices.clone(),
				menu.cursor,
				menu.root,
			)
		})
	else {
		return;
	};
	let next = choices(&app.session, id, &query);
	if next == old_choices {
		return;
	}
	if next.is_empty() && !query.is_empty() {
		yield_to_own_list(app, id);
		close(app);
		return;
	}
	let cursor = selected
		.as_ref()
		.and_then(|target| next.iter().position(|c| &c.target == target))
		.unwrap_or_else(|| old_cursor.min(next.len().saturating_sub(1)));
	if let Some(grid) = app.stage.grid_handle(id) {
		app.ui.set_state(grid.root(), Showing(!next.is_empty()));
	}
	if let Some(menu) = app.delegate.as_mut() {
		menu.choices = next;
		menu.cursor = cursor;
		menu.paint(&mut app.ui);
	}
	if let Some(&row) = app
		.ui
		.query_all_in(root, ".cursor")
		.expect("menu selector")
		.first()
	{
		app.ui
			.scroll_into_view_within(row, root, ScrollBlock::Nearest);
	}
}

pub(super) fn sync(app: &mut Tern) {
	if let Some(id) = app.session.focus_id()
		&& let Some(grid) = app.stage.grid_handle(id)
	{
		// Every keystroke comes by here, and the agents hardly ever change.
		let agents = app.session.mentions(id);
		let finding = [false, true].map(|away| app.session.finding_agents(id, away));
		let unread = unread(&app.session, id);
		let pane = app.session.pane(id);
		let omp_running = pane.is_some_and(|p| {
			p.state() == Some(stencil_term::status::State::Working)
				&& p.term.as_ref().is_some_and(|t| {
					let surfaces = t.screen().surfaces();
					surfaces.app() == Some("omp")
						&& surfaces.live().is_some_and(|s| {
							s.chat()
								&& s.listens()
								&& !s.doc().has_blocking_overlay()
								&& tern_surface::View::viewing(s).is_none()
						})
				})
		});
		let handoff = pane.is_some_and(|p| p.pending_handoff().is_some());
		let waiting = handoff
			&& pane
				.and_then(|p| p.term.as_ref())
				.is_some_and(|t| t.screen().surfaces().composer_unready());
		let same = app.ui.state::<Lookup>(grid.root()).is_some_and(|held| {
			held.finding == finding
				&& held.omp_running == omp_running
				&& held.handoff == handoff
				&& held.waiting == waiting
				&& held.unread == unread
				&& held.tokens.len() == agents.len()
				&& agents
					.iter()
					.zip(&held.tokens)
					.all(|(m, held)| m.is_token(held))
		});
		if !same {
			let tokens: Vec<_> = agents.iter().map(Mentionable::token).collect();
			app.ui
				.set_state(grid.root(), mention::Targets(tokens.clone()));
			app.ui.set_state(grid.root(), Lookup {
				tokens,
				finding,
				unread,
				handoff,
				waiting,
				omp_running,
			});
		}
		release(app, id, grid);
		if app.delegate.is_none()
			&& app.ui.has_class(grid.root(), OVER_OWN_LIST)
			&& !own_list_drawn(&app.ui, grid)
		{
			app.ui.remove_class(grid.root(), OVER_OWN_LIST);
		}
	}
	let Some(id) = app.delegate.as_ref().map(|menu| menu.origin.pane) else {
		return;
	};
	let keep = composer::focused_grid(app) == Some(id)
		&& app
			.stage
			.grid_handle(id)
			.and_then(|grid| composer_ready(app, id, grid))
			.is_some_and(|origin| {
				app.delegate
					.as_ref()
					.is_some_and(|menu| menu.origin.is(&origin))
			});
	if !keep {
		close(app);
		return;
	}
	refresh_open(app);
}

pub(super) fn typed(app: &mut Tern, id: u64) {
	if composer::focused_grid(app) != Some(id) {
		close(app);
		return;
	}
	let Some(grid) = app.stage.grid_handle(id) else {
		close(app);
		return;
	};
	let Some(field) = grid
		.get(&app.ui)
		.and_then(|g| app.ui.host_text(g.input()).cloned())
	else {
		close(app);
		return;
	};
	let (start, caret) = field.selection;
	let Some(range) = word(&field.text, caret).filter(|_| start == caret) else {
		// A fully typed #agent followed by a space is the same choice as
		// accepting that exact name. Never promote a partial search.
		if let Some(menu) = app.delegate.as_ref().filter(|m| m.origin.pane == id)
			&& field
				.text
				.get(menu.word.end..caret)
				.is_some_and(|after| after.starts_with(char::is_whitespace))
			&& let Some(token) = field.text.get(menu.word.clone())
			&& let Some(choice) = menu.choices.iter().find(|c| {
				matches!(c.target, Target::Launch { .. })
					&& c
						.token(false)
						.eq_ignore_ascii_case(&token.replace('＃', "#"))
			}) {
			let item =
				Mention { token: token.to_owned(), choice: choice.clone(), reference: false };
			let text = field.text.clone();
			remember(&mut app.ui, grid, menu.origin.clone(), &text, item);
		}
		close(app);
		return;
	};
	// The agents come before what the chat itself lists for a `#`.
	app.ui.add_class(grid.root(), OVER_OWN_LIST);
	let Some(origin) = composer_ready(app, id, grid) else {
		yield_to_own_list(app, id);
		close(app);
		return;
	};
	let query = field.text[range.start..caret]
		.chars()
		.skip(1)
		.collect::<String>()
		.to_lowercase();
	let frame = field.frame;
	let was_open = app.delegate.is_some();
	let selected = app
		.delegate
		.as_ref()
		.and_then(|menu| menu.choices.get(menu.cursor).map(|c| c.target.clone()));
	if !was_open {
		refresh_remote_agents(app);
	}
	let choices = choices(&app.session, id, &query);
	if choices.is_empty() && (!query.is_empty() || own_list_drawn(&app.ui, grid)) {
		yield_to_own_list(app, id);
		close(app);
		return;
	}
	let cursor = selected
		.as_ref()
		.and_then(|target| choices.iter().position(|c| &c.target == target))
		.unwrap_or(0);
	let anchor = Anchor::Point([frame.x + frame.w / 2.0, frame.y].into());
	close(app);
	let doc = &mut app.ui;
	let body = doc.body();
	let root = ui!(retain doc, body =>
		<div id="tn-delegate" role="group" aria-label={tr!("stage.delegate.choose")} data-preserve-focus=""/>
	);
	doc.style(root)
		.set(Property::Width, (frame.w + 24.0).clamp(320.0, 820.0));
	doc.set_state(grid.root(), Showing(!choices.is_empty()));
	doc.on_action::<Action>(root, move |doc, &action| {
		defer(doc, move |app| act(app, id, action));
		true
	});
	doc.show_top_layer(root, LayerTier::Popover, InputTrap::None);
	doc.set_layer_light_dismiss(root, None);
	doc.on_layer_dismiss(root, move |doc| defer(doc, close));
	doc.set_layer_anchor_sizing(
		root,
		Some(AnchorPlacement { anchor, prefer: Side::Above, gap: 24.0, margin: 8.0 }),
		AnchorSizing::CenterFit,
	);
	reactive::install::<PickerSync>(doc, root, ());
	let picker = Picker { root, origin, query, choices, cursor, word: range };
	picker.paint(doc);
	app.delegate = Some(picker);
}

/// Shows the list the chat in pane `id` draws at the caret again.
fn yield_to_own_list(app: &mut Tern, id: u64) {
	if let Some(grid) = app.stage.grid_handle(id) {
		app.ui.remove_class(grid.root(), OVER_OWN_LIST);
	}
}

pub(super) fn close(app: &mut Tern) {
	if let Some(picker) = app.delegate.take() {
		if let Some(grid) = app.stage.grid_handle(picker.origin.pane) {
			app.ui.take_state::<Showing>(grid.root());
		}
		app.ui.hide_top_layer(picker.root);
		app.ui.remove(picker.root);
	}
}

impl Picker {
	fn paint(&self, doc: &mut Document) {
		let split = self
			.choices
			.partition_point(|row| matches!(row.target, Target::Launch { .. }));
		let (agents, chats) = self.choices.split_at(split);
		let shift = stencil_ui::Modifiers { shift: true, ..Default::default() };
		let shortcut =
			keymap::label(&keymap::caps(&[stencil_ui::Shortcut { key: Key::Enter, mods: shift }]));
		ui!(patch doc, self.root =>
			<div id="tn-delegate" role="group" aria-label={tr!("stage.delegate.choose")} data-preserve-focus="">
				<div class="dg-options">
					if !agents.is_empty() {
						<div class="dg-title">
							<span>{tr!("stage.delegate.new")}</span>
							<span class="dg-shortcut">{tr!("stage.delegate.handoff_shortcut", keys = shortcut.as_str())}</span>
						</div>
						for (i, row) in agents.iter().enumerate(), key = i {
							<div class="dg-chat" class:cursor={i == self.cursor} on:pointermove={Action::Hover(i)}>
								<button class="dg-row" tabindex="-1"
									aria-current={if i == self.cursor { "true" } else { "false" }}
									on:click={Action::Accept(Some(i), false)}>
									<Icon props={row.icon}/>
									<span class="dg-name">{row.title.as_str()}</span>
									if !row.here { <i:server/> }
									<span class="dg-hint">{if row.here {tr!("stage.delegate.local").into_owned()} else {row.host.clone()}}</span>
								</button>
								<span class="dg-divider" aria-hidden="true"/>
								<button class="dg-handoff" tabindex="-1" aria-keyshortcuts={(i == self.cursor).then_some("Shift+Enter")}
									aria-label={tr!("stage.delegate.hand_to", title = row.title.as_str())}
									on:click={Action::Accept(Some(i), true)}>
									{tr!("stage.delegate.handoff")}
								</button>
							</div>
						}
					}
					if !chats.is_empty() || self.query.is_empty() {
						<div class="dg-title" class:separated={!agents.is_empty()}>
							<span>{tr!("stage.delegate.existing")}</span>
							if chats.iter().any(|row| row.can_send) {
								<span class="dg-shortcut">{tr!("stage.delegate.shortcut", keys = shortcut.as_str())}</span>
							}
						</div>
						if chats.is_empty() {
							<div class="dg-none">{if host_of(self.origin.pane) == LOCAL {
								tr!("stage.delegate.no_chats")
							} else {
								tr!("stage.delegate.remote_chats")
							}}</div>
						}
						for (i, row) in self.choices.iter().enumerate().skip(split), key = i {
							<div class="dg-chat" class:cursor={i == self.cursor} on:pointermove={Action::Hover(i)}>
								<button class="dg-row" tabindex="-1"
									aria-current={if i == self.cursor { "true" } else { "false" }}
									on:click={Action::Accept(Some(i), false)}>
									<Icon props={row.icon}/>
									<span class="dg-name">{row.title.as_str()}</span>
									if !row.here {
										<i:server/>
										<span class="dg-hint">{row.host.as_str()}</span>
									}
									<span class="dg-reference">{tr!("stage.delegate.reference")}</span>
								</button>
								if row.can_send {
									<span class="dg-divider" aria-hidden="true"/>
									<button class="dg-send" tabindex="-1" aria-keyshortcuts={(i == self.cursor).then_some("Shift+Enter")}
										aria-label={tr!("stage.delegate.to_chat", title = row.title.as_str())}
										on:click={Action::Accept(Some(i), true)}>
										{tr!("stage.delegate.send")}
									</button>
								}
							</div>
						}
					}
				</div>
			</div>
		);
		// A mark off the 16-unit grid mounts at its viewBox size: the row's
		// rule sizes it as it does the others.
		let marks = doc.query_all_in(self.root, ".dg-row > svg:not(.ico)");
		for mark in marks.unwrap_or_default() {
			doc.style(mark)
				.clear(Property::Width)
				.clear(Property::Height);
		}
	}
}

fn replace(app: &mut Tern, id: u64, text: &str, cursor: usize) -> bool {
	let Some(term) = app.session.pane_mut(id).and_then(|p| p.term.as_mut()) else {
		return false;
	};
	let Some(editor) = term
		.screen()
		.surfaces()
		.live()
		.and_then(|s| s.doc().focus())
		.map(str::to_owned)
	else {
		return false;
	};
	let Some(views) = app.stage.surfaces_only_mut(id) else {
		return false;
	};
	// What follows the caret is the draft's own, with the pictures and pasted
	// texts it has there.
	let kept = text.len() - cursor;
	if !views.redraft(&mut app.ui, term, &editor, text, kept, cursor) {
		return false;
	}
	composer::publish(app);
	super::keys::publish(app);
	true
}

fn act(app: &mut Tern, id: u64, action: Action) {
	let Some(menu) = app.delegate.as_mut().filter(|m| m.origin.pane == id) else {
		return;
	};
	let n = menu.choices.len();
	if matches!(action, Action::Dismiss) || n == 0 || menu.origin.current(&app.session).is_none() {
		yield_to_own_list(app, id);
		close(app);
		return;
	}
	let (choice, delegate) = match action {
		Action::Accept(index, shift) => (menu.choices[index.unwrap_or(menu.cursor)].clone(), shift),
		Action::Dismiss => return,
		Action::Move(_) | Action::Hover(_) => {
			let next = match action {
				Action::Hover(index) => index,
				Action::Move(delta) if delta < 0 => menu.cursor.checked_sub(1).unwrap_or(n - 1),
				_ => (menu.cursor + 1) % n,
			};
			if menu.cursor != next {
				menu.cursor = next;
				menu.paint(&mut app.ui);
				if let Some(&row) = app
					.ui
					.query_all_in(menu.root, ".cursor")
					.expect("menu selector")
					.first()
				{
					app.ui
						.scroll_into_view_within(row, menu.root, ScrollBlock::Nearest);
				}
			}
			return;
		},
	};
	let range = menu.word.clone();
	let origin = menu.origin.clone();
	if delegate && !choice.can_send {
		keep(app, id, tr!("stage.delegate.reference_only"));
		return;
	}
	close(app);
	stage::focus_grid(app);
	let Some(grid) = app.stage.grid_handle(id) else {
		return;
	};
	let Some(field) = grid.get(&app.ui).and_then(|g| app.ui.host_text(g.input())) else {
		return;
	};
	if delegate && matches!(choice.target, Target::Launch { .. }) {
		let mut draft = field.text.clone();
		if draft
			.get(range.clone())
			.is_some_and(|s| s.starts_with(['#', '＃']))
		{
			draft.replace_range(range.clone(), "");
			hand_off(app, &origin, &choice.target, None, Some((draft, range.start)));
		}
		return;
	}
	let mut token = choice.token(delegate);
	if let Some(bound) = app.ui.state::<Mentions>(grid.root()) {
		let base = token.clone();
		let mut number = 2;
		while bound.items.iter().any(|m| {
			m.token == token
				&& m.choice.target != choice.target
				&& m.spans(&field.text).next().is_some()
		}) {
			token = if let Some(prefix) = base.strip_suffix(']') {
				format!("{prefix} · {number}]")
			} else {
				format!("{base}-{number}")
			};
			number += 1;
		}
	}
	let mut text = field.text.clone();
	if text
		.get(range.clone())
		.is_none_or(|s| !s.starts_with(['#', '＃']))
	{
		return;
	}
	let end = range.end + usize::from(text[range.end..].starts_with(' '));
	text.replace_range(range.start..end, &format!("{token} "));
	if !replace(app, id, &text, range.start + token.len() + 1) {
		return;
	}
	let reference = matches!(choice.target, Target::Existing(_)) && !delegate;
	remember(&mut app.ui, grid, origin, &text, Mention { token, choice, reference });
	app.render();
}

/// An action in the turn menu is bound to the original surface, even if
/// another session comes up before the user chooses a destination.
pub(super) fn handoff_menu(app: &Tern, id: u64, node: &str) -> Option<stencil_kit::MenuItem> {
	use stencil_kit::{MenuChild, MenuItem};
	let pane = app.session.pane(id)?;
	let origin = Chat::of(&app.session, pane)?;
	let surface = agents::chat(pane)?;
	if tern_surface::View::viewing(surface).is_some() {
		return None;
	}
	let items: Vec<_> = choices(&app.session, id, "")
		.into_iter()
		.filter(|row| matches!(row.target, Target::Launch { .. }))
		.map(|row| {
			let origin = origin.clone();
			let node = node.to_owned();
			let mut item = MenuItem::new(format!("{} · {}", row.title, row.host));
			item.lead = Some(MenuChild::new(move |doc, parent| {
				let mark = ui!(retain doc, parent => <i:{row.icon}/>);
				doc.style(mark)
					.clear(Property::Width)
					.clear(Property::Height);
				doc.add_class(mark, "ico");
			}));
			item.on_click(move |doc| {
				let origin = origin.clone();
				let target = row.target.clone();
				let node = node.clone();
				// The menu restores focus to the old grid when it closes.
				// Let that grid claim its pane before switching machines.
				super::defer_tracked(doc, move |app| {
					defer(&mut app.ui, move |app| hand_off(app, &origin, &target, Some(&node), None));
				});
			})
		})
		.collect();
	(!items.is_empty())
		.then(|| MenuItem::submenu(tr!("stage.delegate.through_turn"), items).lead(Icon::ArrowRight))
}

fn hand_off(
	app: &mut Tern,
	origin: &Chat,
	target: &Target,
	cutoff: Option<&str>,
	draft: Option<(String, usize)>,
) {
	let Some(pane) = origin.current(&app.session) else {
		return keep(app, origin.pane, tr!("stage.delegate.changed"));
	};
	let title = agent_panel::parent_title(&app.session, pane);
	match app.session.hand_off_chat(origin, target, cutoff, &title) {
		Ok(_) => {
			if let Some((text, caret)) = draft {
				replace(app, origin.pane, &text, caret);
			}
			app.render();
			stage::focus_grid(app);
		},
		Err(why) => keep(app, origin.pane, why),
	}
}

/// The draft of pane `id`'s chat while the chat takes no edits
/// ([`Lookup::unread`]).
fn unread(session: &Session, id: u64) -> Option<String> {
	let surface = session
		.pane(id)?
		.term
		.as_ref()?
		.screen()
		.surfaces()
		.live()?;
	let doc = surface.doc();
	let field = doc.focus().and_then(|n| doc.get(n))?;
	(surface.chat()
		&& field.prop("readonly").and_then(serde_json::Value::as_bool) == Some(true)
		&& part::in_prompt_composer(doc, field))
	.then(|| field.text().to_owned())
}

/// Whether sending the way of `via` reaches the prompt composer of pane
/// `id`'s chat, rather than what is open over it.
fn reaches_composer(app: &Tern, id: u64, grid: GridHandle, via: Via) -> bool {
	let term = app.session.pane(id).and_then(|p| p.term.as_ref());
	let Some(surface) = term.and_then(|term| term.screen().surfaces().live()) else {
		return false;
	};
	let doc = surface.doc();
	if !surface.chat() {
		return false;
	}
	match via {
		Via::Click(_) => true,
		// A question docked over the composer may have lent it the keys.
		Via::Enter | Via::CtrlEnter | Via::CtrlQ => {
			app.session.focus_id() == Some(id)
				&& !covered(app, grid)
				&& !layer_overlay_open(doc, !app.ui.has_class(grid.root(), OVER_OWN_LIST))
				&& doc
					.focus()
					.and_then(|n| doc.get(n))
					.is_some_and(|n| part::in_prompt_composer(doc, n))
		},
	}
}

/// What a draft becomes for the agent it goes to.
enum Told {
	/// It mentions nobody: it goes as it is.
	Plain,
	/// The draft with what the agent needs.
	Prompt(String),
	/// It cannot go, and why.
	Kept(Cow<'static, str>),
}

/// What the agent of pane `id`'s chat is to be told for draft `text`.
fn told(app: &mut Tern, id: u64, grid: GridHandle, text: &str, via: Via) -> Told {
	// Back from the queue of a chat that was not ready, it has it all already.
	let own = text.rsplit_once(tern_mentions::INSTRUCTIONS);
	if own
		.is_some_and(|(own, _)| matches!(told(app, id, grid, own, via), Told::Prompt(p) if p == text))
	{
		return Told::Plain;
	}
	let withheld = app
		.session
		.mentions(id)
		.into_iter()
		.filter(|m| !m.may)
		.find(|m| !exact_mentions(text, &[m.token()]).is_empty())
		.map(|m| m.host.name.clone());
	if let Some(node) = withheld {
		// The switch is on: that host is one kept from other devices.
		let why = if app.session.may_leave(host_of(id)) {
			tr!("stage.tasks.private", machine = Arg::display(&node))
		} else {
			tr!("stage.delegate.withheld", machine = Arg::display(&home_name(app, id)))
		};
		return Told::Kept(why.into());
	}
	let selected = app
		.ui
		.state::<Mentions>(grid.root())
		.into_iter()
		.flat_map(|m| &m.items)
		.flat_map(|item| {
			item
				.spans(text)
				.map(move |span| (span, &item.choice.target, item.reference))
		});
	let Some(prompt) =
		app.session
			.annotate_mentions(id, text, selected, matches!(via, Via::CtrlEnter))
	else {
		return Told::Kept(tr!("stage.delegate.changed"));
	};
	if prompt == text {
		return Told::Plain;
	}
	// Its agent asks this window over its daemon, which must know how.
	let relays = app
		.session
		.host(host_of(id))
		.and_then(|h| h.link.client())
		.is_some_and(Client::relays_delegates);
	if host_of(id) != LOCAL && !relays {
		let why = tr!("stage.delegate.remote_old", machine = Arg::display(&home_name(app, id)));
		return Told::Kept(why.into());
	}
	Told::Prompt(prompt)
}

/// What sleeping pane `id` is to be sent once it wakes for its draft `text`;
/// `None` when that stays, the user told why.
pub(super) fn sending_asleep(app: &mut Tern, id: u64, text: String) -> Option<String> {
	let Some(grid) = app.stage.grid_handle(id) else {
		return Some(text);
	};
	if hold(app, id, grid, &text, Via::Enter) {
		return None;
	}
	match told(app, id, grid, &text, Via::Enter) {
		Told::Plain => Some(text),
		Told::Prompt(prompt) => {
			app.ui.take_state::<Mentions>(grid.root());
			Some(prompt)
		},
		Told::Kept(why) => {
			keep(app, id, why);
			None
		},
	}
}

/// Keeps draft `text` for later when it may call agents and cannot go with
/// what that takes yet ([`Held`]); whether it did.
fn hold(app: &mut Tern, id: u64, grid: GridHandle, text: &str, via: Via) -> bool {
	let root = grid.root();
	let now = app.ui.now;
	let Some(lookup) = app.ui.state::<Lookup>(root) else {
		return false;
	};
	let held = app.ui.state::<Held>(root).filter(|held| held.text == text);
	let again = held.is_some();
	let until = held.map_or(now + FINDING_MS, |held| held.until);
	let finding = lookup.unsure(text) && now < until;
	if !finding && lookup.unread.is_none() && !(lookup.waiting && carries_history(text)) {
		app.ui.take_state::<Held>(root);
		return false;
	}
	app.ui
		.set_state(root, Held { text: text.to_owned(), via, until });
	if !again {
		keep(app, id, tr!("stage.delegate.held"));
	}
	true
}

/// Sends pane `id`'s held draft once nothing keeps it any more; one edited
/// since is the user's to send again.
fn release(app: &mut Tern, id: u64, grid: GridHandle) {
	let root = grid.root();
	let Some(held) = app.ui.state::<Held>(root) else {
		return;
	};
	// Its field may show only in the next frame.
	let Some(text) = draft(&app.ui, grid) else {
		return;
	};
	if text != held.text {
		app.ui.take_state::<Held>(root);
		return;
	}
	let waits = app.ui.state::<Lookup>(root).is_some_and(|lookup| {
		lookup.unread.is_some()
			|| lookup.waiting && carries_history(text)
			|| lookup.unsure(text) && app.ui.now < held.until
	});
	let via = held.via;
	if !waits {
		defer(&mut app.ui, move |app| {
			// Once, however many frames asked.
			if app.ui.state::<Held>(root).is_some() {
				submit(app, id, via);
			}
		});
	}
}

/// Sends pane `id`'s draft with what its agent needs for the mentions in it.
/// A draft that turns out to mention nothing goes the way it always did, and
/// one that cannot go stays, saying why.
fn submit(app: &mut Tern, id: u64, via: Via) {
	close(app);
	let Some(grid) = app.stage.grid_handle(id) else {
		return;
	};
	if app.session.pane(id).is_some_and(|p| p.hibernated) {
		if composer::send_asleep(app, id).is_none() {
			hand_back(app, id, grid, via);
		}
		return;
	}
	if !reaches_composer(app, id, grid, via) {
		return hand_back(app, id, grid, via);
	}
	let origin = app
		.session
		.pane(id)
		.and_then(|pane| Chat::of(&app.session, pane));
	// Picked in another conversation: its names count as typed.
	if let Some(origin) = &origin
		&& app
			.ui
			.state::<Mentions>(grid.root())
			.is_some_and(|m| !m.origin.is(origin))
	{
		app.ui.take_state::<Mentions>(grid.root());
	}
	let Some(text) = draft(&app.ui, grid).map(str::to_owned) else {
		return hand_back(app, id, grid, via);
	};
	if hold(app, id, grid, &text, via) {
		return;
	}
	// From here on it goes with what its mentions need, or not at all.
	let omp = remap_omp(&app.ui, grid);
	let prompt = match told(app, id, grid, &text, via) {
		Told::Plain
			if carries_history(&text)
				&& app
					.session
					.pane(id)
					.is_some_and(|p| p.pending_handoff().is_some()) =>
		{
			text.clone()
		},
		Told::Plain if omp => {
			let key = if matches!(via, Via::CtrlEnter) {
				Via::Enter
			} else {
				omp_followup(app, id)
			};
			return hand_back(app, id, grid, key);
		},
		Told::Plain => return hand_back(app, id, grid, via),
		Told::Kept(why) => return keep(app, id, why),
		Told::Prompt(prompt) => prompt,
	};
	let pane = app.session.pane_mut(id).expect("origin");
	let surfaces = pane.term.as_ref().map(|term| term.screen().surfaces());
	let Some((surfaces, surface)) = surfaces.and_then(|s| Some((s, s.live()?))) else {
		return keep(app, id, tr!("stage.delegate.changed"));
	};
	if pane.agent.pending || surface.doc().has_blocking_overlay() {
		return keep(app, id, tr!("stage.delegate.busy"));
	}
	if origin.is_none() || !surface.listens() || tern_surface::View::viewing(surface).is_some() {
		return keep(app, id, tr!("stage.delegate.changed"));
	}
	let history = pane.pending_handoff().filter(|_| carries_history(&text));
	// Its session is still opening, or never does: the chat keeps what is sent
	// until then in its own queue, as it does any message.
	if surfaces.composer_unready() || !surfaces.features().send {
		if history.is_some() {
			return keep(app, id, tr!("stage.delegate.busy"));
		}
		if !there(app, id, via) || !replace(app, id, &prompt, prompt.len()) {
			return keep(app, id, tr!("stage.delegate.changed"));
		}
		app.ui.take_state::<Mentions>(grid.root());
		return hand_back(app, id, grid, via);
	}
	if history.is_none()
		&& surface
			.composer_draft()
			.is_some_and(|draft| draft.has_attachments)
	{
		return keep(app, id, tr!("stage.delegate.attachments"));
	}
	let carrying = history.is_some();
	let prompt = if let Some(history) = history {
		tern_mentions::with_handoff(&prompt, &history.context)
	} else {
		prompt
	};
	let Some(mut event) = agents::user_message(pane, &prompt) else {
		return keep(app, id, tr!("stage.delegate.changed"));
	};
	if !matches!(via, Via::CtrlEnter) {
		if omp {
			// omp takes its follow-up through the editor's own key binding.
			let key = omp_followup(app, id);
			if !there(app, id, key) || !replace(app, id, &prompt, prompt.len()) {
				return keep(app, id, tr!("stage.delegate.changed"));
			}
			app.ui.take_state::<Mentions>(grid.root());
			hand_back(app, id, grid, key);
			if carrying {
				app.session.consume_handoff(id);
			}
			return;
		}
		event["queue"] = true.into();
	}
	agents::deliver_chat(pane, event);
	if carrying {
		app.session.consume_handoff(id);
	}
	app.ui.take_state::<Mentions>(grid.root());
	replace(app, id, "", 0);
	stage::focus_grid(app);
	app.render();
}

/// What pane `id`'s machine is called.
fn home_name(app: &Tern, id: u64) -> String {
	app.session
		.host(host_of(id))
		.map_or_default(|h| h.name.clone())
}

/// Whether pane `id`'s composer can still be given the Enter or click.
fn there(app: &Tern, id: u64, via: Via) -> bool {
	match via {
		Via::Enter | Via::CtrlEnter | Via::CtrlQ => composer::focused_grid(app) == Some(id),
		Via::Click(button) => app.ui.contains(button),
	}
}

/// Gives the Enter or click [`bind`] held back to the composer, which takes
/// it as though it had never been looked at.
fn hand_back(app: &mut Tern, id: u64, grid: GridHandle, via: Via) {
	if !there(app, id, via) {
		return;
	}
	app.ui.set_state(grid.root(), HandedBack);
	app.stage.lend_terms(&mut app.session);
	match via {
		Via::Enter | Via::CtrlEnter | Via::CtrlQ => app.ui.handle_input(InputEvent::KeyDown {
			key:      if matches!(via, Via::CtrlQ) {
				Key::Char('q')
			} else {
				Key::Enter
			},
			mods:     if matches!(via, Via::Enter) {
				Modifiers::default()
			} else {
				control()
			},
			repeat:   false,
			physical: Default::default(),
		}),
		Via::Click(button) => app.ui.click(button),
	};
	app.stage.reclaim_terms(&mut app.session);
	app.ui.take_state::<HandedBack>(grid.root());
}

/// Leaves pane `id`'s draft as it is and says `why` it was not sent.
fn keep(app: &mut Tern, id: u64, why: Cow<'static, str>) {
	app.session.out.toast(Toast {
		level: ToastLevel::Warning,
		text:  why.into_owned(),
		sub:   String::new(),
		pane:  Some(id),
	});
	app.render();
}

#[cfg(all(test, desktop))]
mod tests {
	use serde_json::json;

	use super::*;
	use crate::{
		session::{
			Session,
			tests::{Heard, heard},
		},
		settings::Settings,
	};

	fn type_text(app: &mut Tern, text: &str) {
		app.stage.lend_terms(&mut app.session);
		app.ui.handle_input(InputEvent::Text(text.to_owned()));
		app.stage.reclaim_terms(&mut app.session);
		app.drain_deferred();
	}

	fn key(app: &mut Tern, key: Key, shift: bool) {
		modified(app, key, Modifiers { shift, ..Default::default() });
	}

	fn modified(app: &mut Tern, key: Key, mods: Modifiers) {
		app.stage.lend_terms(&mut app.session);
		app.ui.handle_input(InputEvent::KeyDown {
			key,
			mods,
			repeat: false,
			physical: Default::default(),
		});
		app.stage.reclaim_terms(&mut app.session);
		app.drain_deferred();
	}

	#[test]
	fn inline_hash_supports_chinese_and_preserves_the_following_sentence() {
		let line = "请让＃codex看一下";
		let at = word(line, "请让＃co".len()).unwrap();
		assert_eq!(&line[at], "＃codex");
		for literal in [
			"repo#42",
			"https://example.org/#tag",
			"##",
			"# 标题",
			"[#claude]",
			"@#file",
			"#@file",
			"#/cmd",
			"foo-#bar",
		] {
			assert!(word(literal, literal.len()).is_none(), "{literal}");
		}
	}

	fn output(s: &mut Session, id: u64, bytes: &[u8]) {
		s.pane_mut(id)
			.unwrap()
			.term
			.as_mut()
			.unwrap()
			.screen_mut()
			.feed(bytes);
		s.poll();
	}

	fn finish(s: &mut Session, id: u64, answer: &str) {
		let surface = agents::chat(s.pane(id).unwrap()).unwrap();
		let frame = json!({
			"sf": surface.id(), "s": surface.seq()+1,
			"ops":[["add", "response", "main", null, {
				"id":"response", "k":"card", "p":{"role":"omp.assistant"},
				"c":[{"id":"answer","k":"md","p":{"text":answer}}]
			}]]
		});
		output(s, id, format!("\x1b_tsp;f;{frame}\x1b\\\x1b]7501;state=done:app=omp\x07").as_bytes());
	}

	type Log = std::sync::Arc<parking_lot::Mutex<Vec<u8>>>;

	/// A window whose machine offers `agents`, typing into its main chat on
	/// this machine, or on one of its hosts (which offers them then).
	fn main_chat(agents: &[&str], remote: bool) -> (Tern, u64, Log) {
		let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
		if remote {
			let host = s.stage_host("tester@devbox").unwrap();
			s.set_host_state(host, HostState::Connected);
			s.new_space_on(host, None);
			let list: Vec<_> = agents.iter().map(|id| [id, id]).collect();
			s.test_hear_host_prefs(
				host,
				&json!({"available_agents": list}).to_string(),
				String::new(),
			);
		}
		let id = s.focus_id().unwrap();
		let log = Log::default();
		s.pane_mut(id).unwrap().term =
			Some(super::super::surface::omp_chat(json!({"sendable": true}), Heard(log.clone())));
		let mut app = Tern::new(s);
		app.session.set_wake(stencil_thread::Wake::Noop);
		if !remote {
			app.session.agents.offer(agents);
		}
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		settle(&mut app);
		(app, id, log)
	}

	fn settle(app: &mut Tern) {
		app.render();
		let now = app.ui.now + 100.0;
		stencil_window::Doc::tick(app, now);
		stencil_window::update(app, now);
		stage::focus_grid(app);
		composer::publish(app);
		super::super::keys::publish(app);
	}

	fn draft(app: &Tern) -> String {
		app.ui
			.host_text(app.ui.focused().unwrap())
			.unwrap()
			.text
			.clone()
	}

	fn toasts(app: &Tern) -> Vec<String> {
		app.ui
			.query_all(".toast")
			.unwrap()
			.into_iter()
			.map(|n| app.ui.text_content(n))
			.collect()
	}

	/// The composer's Send button.
	fn send_button(app: &Tern) -> NodeId {
		let grid = app
			.stage
			.grid_handle(app.session.focus_id().unwrap())
			.unwrap();
		app.ui
			.query_all_in(grid.root(), "[data-role='omp.composer.send']")
			.unwrap()[0]
	}

	/// What sending the draft writes to the agent.
	fn sending(app: &mut Tern, log: &Log, click: bool) -> String {
		log.lock().clear();
		if click {
			let button = send_button(app);
			app.stage.lend_terms(&mut app.session);
			app.ui.click(button);
			app.stage.reclaim_terms(&mut app.session);
			app.drain_deferred();
			// A surface's clicks leave with the next frame.
			settle(app);
		} else {
			key(app, Key::Enter, false);
		}
		String::from_utf8(log.lock().clone()).unwrap()
	}

	/// Sends the draft `write` leaves in a chat with a Claude to call, twice:
	/// as the window does, and with this module out of the way. Both must
	/// write the same.
	fn sent_as_ever(name: &str, click: bool, write: impl Fn(&mut Tern, u64)) {
		let [seen, plain] = [false, true].map(|plain| {
			let (mut app, id, log) = main_chat(&["claude"], false);
			write(&mut app, id);
			let grid = app.stage.grid_handle(id).unwrap().root();
			if plain {
				close(&mut app);
				app.ui.set_state(grid, HandedBack);
			}
			let sent = sending(&mut app, &log, click);
			assert!(app.ui.state::<HandedBack>(grid).is_some() == plain, "{name}");
			(sent, toasts(&app))
		});
		assert_eq!(seen, plain, "{name}");
		let (plain, _) = plain;
		assert!(!plain.is_empty(), "{name}: the chat hears of an ordinary message");
		assert!(!plain.contains("[tern orchestration]"), "{name}");
	}

	fn attach(s: &mut Session, id: u64) {
		let surface = agents::chat(s.pane(id).unwrap()).unwrap();
		let frame = json!({"sf": surface.id(), "s": surface.seq() + 1, "ops": [
			["add", "att", "dock", null, {"id": "att", "k": "attachment", "p": {"name": "a.png"}}]
		]});
		output(s, id, format!("\x1b_tsp;f;{frame}\x1b\\").as_bytes());
	}

	const WORKING: &[u8] = b"\x1b]7501;state=working:app=omp\x07";

	#[test]
	fn a_draft_that_calls_nobody_is_sent_as_ever() {
		for click in [false, true] {
			for text in ["/review #abc", "#标题 第一节", "#fix", "see #42", "https://x/#claude"] {
				sent_as_ever(text, click, |app, _| type_text(app, text));
			}
			sent_as_ever("with an attachment", click, |app, id| {
				attach(&mut app.session, id);
				settle(app);
				type_text(app, "看看 #abc");
			});
		}
	}

	#[test]
	fn a_name_left_unfinished_is_sent_as_ever_once_the_menu_is_dismissed() {
		let (mut app, id, log) = main_chat(&["claude"], false);
		type_text(&mut app, "#c");
		assert!(app.delegate.is_some());
		key(&mut app, Key::Escape, false);
		assert!(app.delegate.is_none());
		assert_eq!(draft(&app), "#c");
		let sent = sending(&mut app, &log, false);
		let (mut app, other, log) = main_chat(&["claude"], false);
		assert_eq!(id, other);
		type_text(&mut app, "#c");
		close(&mut app);
		let grid = app.stage.grid_handle(id).unwrap().root();
		app.ui.set_state(grid, HandedBack);
		assert_eq!(sent, sending(&mut app, &log, false));
		assert!(!sent.is_empty());
	}

	#[test]
	fn an_agent_gone_before_the_draft_is_sent_leaves_an_ordinary_message() {
		for click in [false, true] {
			for picked in [false, true] {
				sent_as_ever("uninstalled", click, |app, id| {
					if picked {
						type_text(app, "#");
						key(app, Key::Enter, false);
						type_text(app, "go");
					} else {
						type_text(app, "#claude go");
					}
					assert_eq!(draft(app), "#claude go");
					// The keys still know it: only sending finds out.
					app.session.agents.offer(&[]);
					let grid = app.stage.grid_handle(id).unwrap();
					assert!(has_mentions(&app.ui, grid), "it is held back first");
				});
			}
		}
	}

	#[test]
	fn the_turn_menu_hands_off_through_that_reply_and_focuses_the_new_host() {
		let (mut app, source, _) = main_chat(&[], false);
		let host = app.session.stage_host("tester@devbox").unwrap();
		app.session.set_host_state(host, HostState::Connected);
		app.session.test_hear_host_prefs(
			host,
			&json!({
				"available_agents":[["claude","Claude"]]
			})
			.to_string(),
			String::new(),
		);
		finish(&mut app.session, source, "only through here");
		settle(&mut app);
		let menu = handoff_menu(&app, source, "response").unwrap();
		super::super::menus::open_at(&mut app, 500.0, 250.0, vec![menu]);
		for k in [Key::Down, Key::Right, Key::Enter] {
			key(&mut app, k, false);
		}
		settle(&mut app);
		assert_eq!(app.session.current_host(), host, "{:?}", toasts(&app));
		let chat = app.session.focused().unwrap();
		assert_eq!(chat.agent.command.as_deref(), Some("tern acp claude"));
		assert!(
			chat
				.pending_handoff()
				.unwrap()
				.context
				.contains("only through here")
		);
	}

	#[test]
	fn handing_off_opens_an_independent_chat_and_only_its_first_message_carries_history() {
		for click in [false, true] {
			let (mut app, source, old) = main_chat(&["claude"], false);
			finish(&mut app.session, source, "已知结论 #codex");
			settle(&mut app);
			type_text(&mut app, "#");
			if click {
				let button = app.ui.query_all(".dg-handoff").unwrap()[0];
				assert!(app.ui.click(button));
				app.drain_deferred();
			} else {
				key(&mut app, Key::Enter, true);
			}
			let id = app.session.focus_id().unwrap();
			assert_ne!(id, source, "{:?}", toasts(&app));
			assert!(heard(&old, "send").is_empty());
			let pane = app.session.pane(id).unwrap();
			assert!(app.session.parent_chat(pane).is_none());
			assert_eq!(pane.agent.command.as_deref(), Some("tern acp claude"));
			assert_eq!(pane.dir.path, app.session.pane(source).unwrap().dir.path);
			let log = Log::default();
			app.session.pane_mut(id).unwrap().term =
				Some(super::super::surface::omp_chat(json!({"sendable": true}), Heard(log.clone())));
			settle(&mut app);
			assert_eq!(app.ui.query_all(".sf-handoff").unwrap().len(), 1);
			type_text(&mut app, "/model");
			assert!(!sending(&mut app, &log, click).contains("handoff_context"));
			assert!(app.session.pane(id).unwrap().pending_handoff().is_some());
			assert!(replace(&mut app, id, "继续", "继续".len()));
			let written = sending(&mut app, &log, click);
			let events = heard(&log, "send");
			assert_eq!(events.len(), 1, "click={click} written={written:?} {:?}", toasts(&app));
			let text = events[0]["text"].as_str().unwrap();
			let (draft, history) = tern_mentions::split_handoff(text);
			assert_eq!(draft, "继续");
			assert!(history.unwrap().contains("已知结论 #codex"));
			assert_eq!(tern_mentions::visible(text), "继续");
			assert!(app.session.pane(id).unwrap().pending_handoff().is_none());
			settle(&mut app);
			assert!(app.ui.query_all(".sf-handoff").unwrap().is_empty());
			type_text(&mut app, "第二条");
			let sent = sending(&mut app, &log, click);
			assert!(!sent.is_empty() && !sent.contains("handoff_context"));
		}
	}

	#[test]
	fn omp_is_displayed_by_name_and_sent_by_id() {
		let (mut app, id, log) = main_chat(&["omp"], false);
		type_text(&mut app, "#oh-my");
		assert_eq!(row_names(&app), ["oh-my-pi"]);
		key(&mut app, Key::Enter, false);
		assert_eq!(draft(&app), "#omp ");
		// The program echoes the plain draft back, as omp does.
		set_editor(&mut app, id, &json!({"text":"#omp ", "cursor":5}));
		let marks = app.ui.query_all(".sf-ed-text .sf-agent-mention").unwrap();
		assert_eq!(marks.len(), 1);
		assert_eq!(app.ui.text_content(marks[0]), "oh-my-pi");
		key(&mut app, Key::Enter, false);
		let (own, call) = one_sent(&log);
		assert_eq!(own, "#omp ");
		assert!(call.contains("agent=omp"));
	}

	#[test]
	fn a_typed_or_pasted_name_calls_its_agent_and_keeps_the_draft_as_written() {
		for (text, paste) in [
			("＃claude看看", false),
			("请让 #claude 看看", false),
			("请让 #Claude 检查这段\n第二行 #abc", true),
		] {
			for click in [false, true] {
				let (mut app, id, log) = main_chat(&["claude"], false);
				if paste {
					type_text(&mut app, "x");
					assert!(composer::select(&mut app, id, 0, 1));
					let data = stencil_window::ClipboardData {
						text: Some(text.to_owned()),
						..Default::default()
					};
					super::super::window::paste_pane(&mut app, id, data);
					app.drain_deferred();
				} else {
					type_text(&mut app, text);
				}
				assert_eq!(draft(&app), text);
				sending(&mut app, &log, click);
				let sent = heard(&log, "send");
				assert_eq!(sent.len(), 1, "{text}");
				let (own, added) = sent[0]["text"]
					.as_str()
					.unwrap()
					.split_once("\n\n[tern orchestration]")
					.unwrap();
				assert_eq!(own, text);
				assert_eq!(added.matches("agent=claude").count(), 1);
				assert_eq!(draft(&app), "");
			}
		}
	}

	#[test]
	fn omp_uses_its_follow_up_key_for_an_ordinary_send_and_enter_to_steer() {
		for click in [false, true] {
			let (mut app, id, log) = main_chat(&["claude"], false);
			output(&mut app.session, id, WORKING);
			settle(&mut app);
			type_text(&mut app, "#fix");
			let sent = sending(&mut app, &log, click);
			assert!(
				sent.contains('\x11') && !sent.contains('\r') && !sent.contains("orchestration"),
				"{sent:?}"
			);
			let (mut app, id, log) = main_chat(&["claude"], false);
			output(&mut app.session, id, b"\x1b[>1u");
			output(&mut app.session, id, WORKING);
			settle(&mut app);
			type_text(&mut app, "continue later");
			let sent = sending(&mut app, &log, click);
			assert!(sent.contains("\x1b[13;5u"), "{sent:?}");
			log.lock().clear();
			modified(&mut app, Key::Enter, control());
			assert_eq!(&*log.lock(), b"\r");
		}
	}

	#[test]
	fn an_acp_mention_keeps_the_keyboard_or_button_delivery() {
		for via in [Via::Enter, Via::CtrlEnter, Via::CtrlQ] {
			let (mut app, id, log) = main_chat(&["claude"], false);
			app.session.pane_mut(id).unwrap().term = Some(super::super::surface::chat_of(
				"codex",
				json!({"sendable":true}),
				Heard(log.clone()),
			));
			output(&mut app.session, id, WORKING);
			settle(&mut app);
			type_text(&mut app, "#claude 检查");
			match via {
				Via::Enter => key(&mut app, Key::Enter, false),
				Via::CtrlEnter => modified(&mut app, Key::Enter, control()),
				Via::CtrlQ => modified(&mut app, Key::Char('q'), control()),
				Via::Click(_) => unreachable!(),
			}
			let sent = heard(&log, "send");
			assert_eq!(sent.len(), 1);
			assert_eq!(sent[0]["queue"] == true, !matches!(via, Via::CtrlEnter));
			assert!(sent[0]["text"].as_str().unwrap().contains("agent=claude"));
		}
	}

	#[test]
	fn a_call_that_cannot_go_now_keeps_the_draft_and_says_why() {
		let text = "#claude 检查";
		let kept = |app: &mut Tern, log: &Log, why: &str| {
			for click in [false, true] {
				let sent = sending(app, log, click);
				assert!(sent.is_empty(), "{sent}");
				assert_eq!(draft(app), text);
				let shown = toasts(app);
				assert!(shown.iter().any(|t| t.contains(why)), "{shown:?}");
			}
		};
		let (mut app, id, log) = main_chat(&["claude"], false);
		output(&mut app.session, id, WORKING);
		settle(&mut app);
		type_text(&mut app, text);
		let sent = sending(&mut app, &log, true);
		let edits = heard_in(&sent, "edit");
		assert_eq!(edits.len(), 1, "{sent:?}");
		assert!(edits[0]["text"].as_str().unwrap().contains("agent=claude"));
		assert!(!app.session.pane(id).unwrap().agent.pending);

		let (mut app, id, log) = main_chat(&["claude"], false);
		attach(&mut app.session, id);
		settle(&mut app);
		type_text(&mut app, text);
		kept(&mut app, &log, &tr!("stage.delegate.attachments"));

		// Its commands could not reach this window.
		let (mut app, id, log) = main_chat(&["claude"], true);
		assert_ne!(host_of(id), LOCAL);
		type_text(&mut app, text);
		let old = tr!("stage.delegate.remote_old", machine = "devbox");
		kept(&mut app, &log, &old);
		app.session
			.test_attach_recording_client(host_of(id), crate::daemon::wire::VERSION - 1);
		settle(&mut app);
		kept(&mut app, &log, &old);
	}

	/// Sets `props` on the composer's editor, as its program does.
	fn set_editor(app: &mut Tern, id: u64, props: &serde_json::Value) {
		let surface = agents::chat(app.session.pane(id).unwrap()).unwrap();
		let frame = json!({"sf": surface.id(), "s": surface.seq() + 1,
			"ops": [["set", "k.line/input", props]]});
		output(&mut app.session, id, format!("\x1b_tsp;f;{frame}\x1b\\").as_bytes());
		settle(app);
	}

	/// The one message `log` holds, split where what Tern adds begins.
	fn one_sent(log: &Log) -> (String, String) {
		let sent = heard(log, "send");
		assert_eq!(sent.len(), 1, "{sent:?}");
		let text = sent[0]["text"].as_str().unwrap();
		let (own, added) = text.split_once("\n\n[tern orchestration]").expect(text);
		(own.to_owned(), added.to_owned())
	}

	#[test]
	fn a_call_sent_before_the_session_opens_waits_in_the_chat_with_its_instructions() {
		let text = "让 #claude 检查";
		for click in [false, true] {
			let (mut app, id, log) = main_chat(&["claude"], false);
			set_editor(&mut app, id, &json!({"sendable": false}));
			type_text(&mut app, text);
			let written = sending(&mut app, &log, click);
			// The chat takes the draft with all of it, then the Enter or click
			// that has it queue what it holds: once, and nothing else is sent.
			let edits = heard_in(&written, "edit");
			assert_eq!(edits.len(), 1, "{written:?}");
			let told = edits[0]["text"].as_str().unwrap();
			let (own, added) = told.split_once("\n\n[tern orchestration]").expect(told);
			assert_eq!(own, text);
			assert_eq!(added.matches("agent=claude").count(), 1);
			assert!(heard_in(&written, "send").is_empty());
			let submits = if click {
				heard_in(&written, "action").len()
			} else {
				let (_, after) = written.rsplit_once("\x1b\\").unwrap();
				assert!(!after.is_empty(), "the Enter comes after the draft");
				after
					.matches('\r')
					.count()
					.max(after.matches("\x1b[13").count())
			};
			assert_eq!(submits, 1, "{written:?}");
			let kept = [tr!("stage.delegate.held"), tr!("stage.delegate.busy")];
			let shown = toasts(&app);
			assert!(!shown.iter().any(|t| kept.iter().any(|k| t.contains(&**k))), "{shown:?}");
		}

		// An ordinary one is left to the chat as it is.
		sent_as_ever("before the session", false, |app, id| {
			set_editor(app, id, &json!({"sendable": false}));
			type_text(app, "修一下 #42");
		});

		// Taken back from the queue, it says so only once.
		let (mut app, id, log) = main_chat(&["claude"], false);
		let grid = app.stage.grid_handle(id).unwrap();
		let Told::Prompt(prompt) = told(&mut app, id, grid, text, Via::Enter) else {
			panic!("it calls Claude");
		};
		assert!(matches!(told(&mut app, id, grid, &prompt, Via::Enter), Told::Plain));
		set_editor(&mut app, id, &json!({"sendable": false}));
		type_text(&mut app, "x");
		assert!(replace(&mut app, id, &prompt, prompt.len()));
		let written = sending(&mut app, &log, false);
		assert!(heard_in(&written, "edit").is_empty() && !written.is_empty(), "{written:?}");
	}

	/// The events of kind `kind` in `written`.
	fn heard_in(written: &str, kind: &str) -> Vec<serde_json::Value> {
		let log = Log::default();
		log.lock().extend_from_slice(written.as_bytes());
		heard(&log, kind)
	}

	#[test]
	fn a_call_sent_before_the_agents_are_found_goes_by_itself_once_they_are() {
		let text = "让 #claude 检查";
		for click in [false, true] {
			let (mut app, _, log) = main_chat(&[], false);
			app.session.agents.look();
			settle(&mut app);
			type_text(&mut app, text);
			for _ in 0..2 {
				assert!(sending(&mut app, &log, click).is_empty(), "nothing goes without");
				assert_eq!(draft(&app), text);
			}
			let held = tr!("stage.delegate.held");
			assert!(toasts(&app).iter().any(|t| t.contains(&*held)), "{:?}", toasts(&app));
			app.session.agents.offer(&["claude"]);
			for _ in 0..3 {
				settle(&mut app);
				app.drain_deferred();
			}
			let (own, added) = one_sent(&log);
			assert_eq!(own, text);
			assert!(added.contains("agent=claude"));
			assert_eq!(draft(&app), "");
		}

		// One edited since is the user's to send.
		let (mut app, _, log) = main_chat(&[], false);
		app.session.agents.look();
		settle(&mut app);
		type_text(&mut app, text);
		assert!(sending(&mut app, &log, false).is_empty());
		type_text(&mut app, "!");
		app.session.agents.offer(&["claude"]);
		settle(&mut app);
		app.drain_deferred();
		assert!(heard(&log, "send").is_empty());
		assert_eq!(draft(&app), format!("{text}!"));

		// What is no agent's name is not held up, nor for ever.
		let (mut app, _, log) = main_chat(&[], false);
		app.session.agents.look();
		settle(&mut app);
		type_text(&mut app, "看 #42 和 #标题");
		assert!(!sending(&mut app, &log, false).is_empty());
		let (mut app, _, log) = main_chat(&[], false);
		app.session.agents.look();
		settle(&mut app);
		type_text(&mut app, "#fix");
		assert!(sending(&mut app, &log, false).is_empty());
		app.ui.now += FINDING_MS;
		assert!(!sending(&mut app, &log, false).is_empty());
	}

	#[test]
	fn a_chat_that_takes_no_edits_yet_is_sent_the_call_once_it_does() {
		// As the chat of an older Tern on another machine starts.
		let text = "让 #claude 检查";
		let (mut app, id, log) = main_chat(&["claude"], false);
		set_editor(&mut app, id, &json!({"sendable": false, "readonly": true, "text": text}));
		assert!(sending(&mut app, &log, false).is_empty(), "not without what it needs");
		// Its agent never starts: the draft stays with it.
		set_editor(&mut app, id, &json!({"startError": "no such program"}));
		app.drain_deferred();
		assert!(heard(&log, "send").is_empty());
		assert_eq!(
			app.ui
				.state::<Lookup>(app.stage.grid_handle(id).unwrap().root())
				.unwrap()
				.unread
				.as_deref(),
			Some(text)
		);
		// It does after all.
		set_editor(&mut app, id, &json!({"startError": null, "sendable": true, "readonly": false}));
		for _ in 0..3 {
			settle(&mut app);
			app.drain_deferred();
		}
		let (own, added) = one_sent(&log);
		assert_eq!(own, text);
		assert!(added.contains("agent=claude"));
	}

	#[test]
	fn no_way_past_the_composer_sends_a_call_without_its_instructions() {
		let text = "#claude 检查";
		let overlay = |app: &mut Tern, id: u64, region: &str, node: serde_json::Value| {
			let surface = agents::chat(app.session.pane(id).unwrap()).unwrap();
			let frame = json!({"sf": surface.id(), "s": surface.seq() + 1,
				"ops": [["add", node["id"], region, null, node]]});
			output(&mut app.session, id, format!("\x1b_tsp;f;{frame}\x1b\\").as_bytes());
			settle(app);
		};
		// A question over the composer that lent it the keys.
		for click in [false, true] {
			let (mut app, id, log) = main_chat(&["claude"], false);
			type_text(&mut app, text);
			let sheet = json!({"id": "perm", "k": "col", "p": {"role": "omp.overlay.permission"}});
			overlay(&mut app, id, "dock", sheet);
			let sent = sending(&mut app, &log, click);
			assert!(heard_in(&sent, "action").is_empty() && !sent.contains('\r'), "{sent:?}");
			assert_eq!(draft(&app), text);
			let busy = tr!("stage.delegate.busy");
			assert!(toasts(&app).iter().any(|t| t.contains(&*busy)), "{:?}", toasts(&app));
		}
		// The Send button beside a list the chat has open.
		let (mut app, id, log) = main_chat(&["claude"], false);
		type_text(&mut app, text);
		let list = json!({"id": "menu", "k": "list", "p": {}});
		overlay(&mut app, id, "layer", list);
		sending(&mut app, &log, true);
		assert_eq!(one_sent(&log).0, text);

		// Asleep, it is told before it is queued for the wake.
		let (mut app, id, _) = main_chat(&["claude"], false);
		let asleep = sending_asleep(&mut app, id, text.into()).unwrap();
		assert!(asleep.starts_with(text) && asleep.contains("agent=claude"));
		assert_eq!(sending_asleep(&mut app, id, "#fix".into()).as_deref(), Some("#fix"));
		app.session.agents.look();
		settle(&mut app);
		assert_eq!(sending_asleep(&mut app, id, text.into()), None, "it waits for them to be found");
	}

	/// A chat on devbox, whose Tern passes on what its agents ask, beside a
	/// Claude there and one on this machine, whose name comes last.
	fn remote_main() -> (Tern, u64, Log, String) {
		let (mut app, id, log) = main_chat(&["claude"], true);
		app.session
			.test_attach_recording_client(host_of(id), crate::daemon::wire::VERSION);
		app.session.agents.offer(&["claude"]);
		settle(&mut app);
		let own = app.session.host(LOCAL).unwrap().name.replace(' ', "_");
		(app, id, log, own)
	}

	#[test]
	fn a_remote_main_agent_is_told_how_to_call_the_agents_beside_it() {
		let (mut app, _, log, own) = remote_main();
		type_text(&mut app, "#");
		assert_eq!(row_names(&app), ["claude"], "this machine's is not offered");
		type_text(&mut app, "claude 检查");
		sending(&mut app, &log, false);
		let sent = heard(&log, "send");
		let sent = sent[0]["text"].as_str().unwrap();
		assert!(sent.contains("agent=claude") && !sent.contains("--host"), "{sent}");
		// Its machine's system is not known: neither shell is left out.
		assert!(sent.contains(r#"In PowerShell use & "$env:TERN_EXE" agents."#), "{sent}");

		// By hand it is told where to allow the other.
		let text = format!("#{own}/claude 检查");
		type_text(&mut app, &text);
		assert!(sending(&mut app, &log, false).is_empty());
		assert_eq!(draft(&app), text);
		let why = tr!("stage.delegate.withheld", machine = "devbox");
		assert!(toasts(&app).iter().any(|t| t.contains(why.as_str())), "{:?}", toasts(&app));
	}

	#[test]
	fn the_switch_offers_a_remote_main_agent_the_other_machines() {
		let (mut app, _, log, own) = remote_main();
		app.session.set_host_delegates("tester@devbox", true);
		settle(&mut app);
		type_text(&mut app, "#");
		assert_eq!(row_names(&app), ["claude", "claude"]);
		type_text(&mut app, &format!("{own}/claude 检查"));
		sending(&mut app, &log, false);
		let sent = heard(&log, "send");
		let sent = sent[0]["text"].as_str().unwrap();
		// By a name that means this machine there, where `local` does not.
		let (_, call) = sent.split_once("agent=claude --host ").expect(sent);
		let host = call.split_whitespace().next().unwrap();
		assert!(host != "local" && host.ends_with(&own), "{sent}");
	}

	#[test]
	fn a_host_kept_from_other_devices_is_not_offered_and_the_user_told_why() {
		let (mut app, id, log, _) = remote_main();
		app.session.set_host_delegates("tester@devbox", true);
		let host = app.session.stage_host("me@vault").unwrap();
		app.session.set_host_state(host, HostState::Connected);
		app.session.test_hear_host_prefs(
			host,
			r#"{"available_agents":[["codex","Codex"]]}"#,
			String::new(),
		);
		app.session.set_host_private("me@vault", true);
		app.session.focus(id);
		settle(&mut app);
		type_text(&mut app, "#");
		assert_eq!(row_names(&app), ["claude", "claude"]);
		type_text(&mut app, "vault/codex 检查");
		assert!(sending(&mut app, &log, false).is_empty());
		let why = tr!("stage.tasks.private", machine = "vault");
		assert!(toasts(&app).iter().any(|t| t.contains(why.as_str())), "{:?}", toasts(&app));
	}

	#[test]
	fn a_remote_main_agent_is_offered_its_own_machines_chats() {
		let (mut app, id, ..) = remote_main();
		app.session.new_tab();
		let beside = app.session.focus_id().unwrap();
		assert_eq!(host_of(beside), host_of(id));
		let here = app
			.session
			.panes
			.iter()
			.find(|p| host_of(p.id) == LOCAL)
			.unwrap()
			.id;
		for pane in [beside, here] {
			app.session.pane_mut(pane).unwrap().term =
				Some(super::super::surface::omp_chat(json!({"sendable": true}), Heard(Log::default())));
			assert_eq!(app.session.may_refer(id, pane), pane == beside);
			assert!(app.session.may_refer(here, pane), "this machine's may read any");
		}
		for (pane, name) in [(beside, "Beside"), (here, "Here")] {
			app.session.register_task(pane, None, Some(name.into()));
		}
		app.session.focus(id);
		settle(&mut app);
		type_text(&mut app, "#");
		assert_eq!(row_names(&app), ["claude", "Beside"]);
	}

	#[test]
	fn an_agent_past_the_menus_last_row_is_called_by_its_name() {
		let ids: Vec<_> = (1..=MAX_ROWS + 6)
			.map(|n| format!("agent-{n:02}"))
			.collect();
		let ids: Vec<_> = ids.iter().map(String::as_str).collect();
		let (mut app, _, log) = main_chat(&ids, false);
		type_text(&mut app, "#");
		assert_eq!(app.ui.query_all(".dg-row").unwrap().len(), MAX_ROWS);
		let last = ids.last().unwrap();
		type_text(&mut app, &format!("{last} go"));
		sending(&mut app, &log, false);
		let sent = heard(&log, "send");
		assert_eq!(sent.len(), 1);
		assert!(
			sent[0]["text"]
				.as_str()
				.unwrap()
				.contains(&format!("agent={last} "))
		);
	}

	#[test]
	fn a_referenced_chat_named_after_an_agent_calls_nobody_during_a_busy_turn() {
		let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
		let origin = s.focus_id().unwrap();
		s.new_tab();
		let other = s.focus_id().unwrap();
		let [log, _] = [origin, other].map(|id| {
			let log = Log::default();
			s.pane_mut(id).unwrap().term =
				Some(super::super::surface::omp_chat(json!({"sendable": true}), Heard(log.clone())));
			log
		});
		s.register_task(other, None, Some("ask #claude first".into()));
		s.focus(origin);
		let mut app = Tern::new(s);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.session.agents.offer(&["claude"]);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		settle(&mut app);
		type_text(&mut app, "#ask");
		key(&mut app, Key::Enter, false);
		assert!(draft(&app).starts_with("@[ask #claude first · "));
		type_text(&mut app, "summarize");
		let text = draft(&app);
		output(&mut app.session, origin, WORKING);
		// Either chat may have got its reference meanwhile: both are still
		// the ones picked.
		crate::session::orchestration::api::chat_ref(&mut app.session, origin).unwrap();
		settle(&mut app);
		modified(&mut app, Key::Enter, control());
		let sent = heard(&log, "send");
		assert_eq!(sent.len(), 1);
		let sent = sent[0]["text"].as_str().unwrap();
		assert!(sent.starts_with(&text) && sent.contains("agents read <ref>"));
		assert!(!sent.contains("agent=claude"));
	}

	#[test]
	fn manual_and_pasted_mentions_reach_the_origin_without_picker_selection() {
		for paste in [false, true] {
			let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
			let host = s.stage_host("tester@devbox").unwrap();
			s.set_host_state(host, HostState::Connected);
			s.rename_host(host, "devbox");
			let origin = s.focus_id().unwrap();
			let log = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
			s.pane_mut(origin).unwrap().term =
				Some(super::super::surface::omp_chat(json!({"sendable":true}), Heard(log.clone())));
			s.test_hear_host_prefs(
				host,
				r#"{"available_agents":[["claude","Claude"]]}"#,
				String::new(),
			);
			let mut app = Tern::new(s);
			app.session.set_wake(stencil_thread::Wake::Noop);
			app.ui.set_viewport(1280.0, 800.0, 1.0);
			app.render();
			stencil_window::Doc::tick(&mut app, 100.0);
			stencil_window::update(&mut app, 100.0);
			stage::focus_grid(&mut app);
			composer::publish(&mut app);
			super::super::keys::publish(&mut app);
			let draft = "请＃devbox/claude 检查";
			if paste {
				type_text(&mut app, "x");
				assert!(composer::select(&mut app, origin, 0, 1));
				let data =
					stencil_window::ClipboardData { text: Some(draft.to_owned()), ..Default::default() };
				super::super::window::paste_pane(&mut app, origin, data);
				app.drain_deferred();
			} else {
				type_text(&mut app, draft);
			}
			let input = app.ui.focused().unwrap();
			assert_eq!(app.ui.host_text(input).unwrap().text, draft);
			key(&mut app, Key::Enter, false);
			let sent = heard(&log, "send");
			assert_eq!(sent.len(), 1, "paste={paste}");
			let text = sent[0]["text"].as_str().unwrap();
			assert_eq!(text.split_once("\n\n[tern orchestration]").unwrap().0, draft);
			assert!(text.contains("agent=claude"));
		}
	}

	#[test]
	fn a_session_mention_supplies_context_only_to_the_origin() {
		let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
		let origin = s.focus_id().unwrap();
		s.new_tab();
		let other = s.focus_id().unwrap();
		let [source, peer] = [origin, other].map(|id| {
			let buf = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
			s.pane_mut(id).unwrap().term =
				Some(super::super::surface::omp_chat(json!({}), Heard(buf.clone())));
			buf
		});
		s.focus(origin);
		finish(&mut s, other, "worker's last answer");
		let mut app = Tern::new(s);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		stencil_window::Doc::tick(&mut app, 100.0);
		stencil_window::update(&mut app, 100.0);
		stage::focus_grid(&mut app);
		composer::publish(&mut app);
		super::super::keys::publish(&mut app);
		type_text(&mut app, "请参考＃");
		key(&mut app, Key::Tab, false);
		let input = app.ui.focused().unwrap();
		assert!(
			app.ui
				.host_text(input)
				.unwrap()
				.text
				.starts_with("请参考@[")
		);
		assert!(heard(&source, "send").is_empty());
		type_text(&mut app, "总结");
		key(&mut app, Key::Enter, false);
		assert!(heard(&peer, "send").is_empty());
		let sent = heard(&source, "send");
		assert_eq!(sent.len(), 1);
		let text = sent[0]["text"].as_str().unwrap();
		assert!(text.starts_with("请参考@[") && text.contains("总结\n\n[tern orchestration]"));
		assert!(text.contains("agents read") && !text.contains("worker's last answer"));
	}

	#[test]
	fn delegate_button_addresses_the_renamed_chat_even_with_a_full_agent_list() {
		let ids: Vec<_> = (0..MAX_ROWS).map(|i| format!("agent-{i}")).collect();
		let names: Vec<_> = ids.iter().map(String::as_str).collect();
		let (mut app, origin, source) = main_chat(&names, false);
		app.session.new_tab();
		let other = app.session.focus_id().unwrap();
		let peer = Log::default();
		app.session.pane_mut(other).unwrap().term =
			Some(super::super::surface::omp_chat(json!({"sendable": true}), Heard(peer.clone())));
		app.session.rename_tab(Some("检查动画"));
		app.session.focus(origin);
		settle(&mut app);
		type_text(&mut app, "#");
		assert_eq!(row_names(&app).last().unwrap(), "检查动画");
		type_text(&mut app, "动画");
		assert_eq!(row_names(&app), ["检查动画"]);
		let button = app.ui.query_all(".dg-send").unwrap()[0];
		assert!(app.ui.click(button));
		app.drain_deferred();
		assert!(draft(&app).starts_with("#[检查动画 · "));
		assert!(heard(&source, "send").is_empty());
		type_text(&mut app, "check the slide");
		key(&mut app, Key::Enter, false);
		let (text, instructions) = one_sent(&source);
		assert!(text.ends_with("check the slide"));
		let target = crate::session::orchestration::api::chat_ref(&mut app.session, other).unwrap();
		assert!(instructions.contains(&format!("agents send {target} --queue")));
		assert!(heard(&peer, "send").is_empty());
	}

	#[test]
	fn another_agents_chat_can_be_referred_to_and_asked() {
		let (mut app, origin, _) = main_chat(&[], false);
		app.session.new_tab();
		let owner = app.session.focus_id().unwrap();
		app.session.new_tab();
		let other = app.session.focus_id().unwrap();
		for pane in [owner, other] {
			app.session.pane_mut(pane).unwrap().term =
				Some(super::super::surface::omp_chat(json!({"sendable": true}), Heard(Log::default())));
		}
		app.session
			.register_task(other, Some(owner), Some("Worker".into()));
		app.session.focus(origin);
		settle(&mut app);
		type_text(&mut app, "#Worker");
		assert_eq!(app.ui.query_all(".dg-reference").unwrap().len(), 1);
		assert_eq!(app.ui.query_all(".dg-send").unwrap().len(), 1);
		key(&mut app, Key::Tab, false);
		assert!(draft(&app).starts_with("@["));
	}

	#[test]
	fn hash_picker_only_instructs_the_origin_to_send_to_both_chats() {
		let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
		let origin = s.focus_id().unwrap();
		s.new_tab();
		let a = s.focus_id().unwrap();
		s.new_tab();
		let b = s.focus_id().unwrap();
		let [source, first, second] = [origin, a, b].map(|id| {
			let buf = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
			let term = super::super::surface::omp_chat(json!({"sendable":true}), Heard(buf.clone()));
			s.pane_mut(id).unwrap().term = Some(term);
			buf
		});
		s.focus(origin);
		s.register_task(a, None, Some("API".into()));
		s.register_task(b, None, Some("Tests".into()));
		let mut app = Tern::new(s);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		stencil_window::Doc::tick(&mut app, 100.0);
		stencil_window::update(&mut app, 100.0);
		stage::focus_grid(&mut app);
		composer::publish(&mut app);
		super::super::keys::publish(&mut app);
		assert_eq!(composer::focused_grid(&app), Some(origin));
		assert!(composer::published(&app, origin));
		type_text(&mut app, "#");
		assert!(app.delegate.is_some(), "a hash opens the picker");
		assert_eq!(app.ui.query_all(".dg-row").unwrap().len(), 2);
		key(&mut app, Key::Enter, true);
		type_text(&mut app, "#");
		key(&mut app, Key::Down, false);
		key(&mut app, Key::Enter, true);
		type_text(&mut app, "review");
		modified(&mut app, Key::Enter, control());
		assert_eq!(app.session.focus_id(), Some(origin));
		assert!(heard(&first, "send").is_empty());
		assert!(heard(&second, "send").is_empty());
		let sent = heard(&source, "send");
		assert_eq!(sent.len(), 1);
		let text = sent[0]["text"].as_str().unwrap();
		assert_eq!(text.matches("#[").count(), 2);
		assert!(text.contains("review\n\n[tern orchestration]"));
		assert_eq!(text.matches("agents send ").count(), 2);
		assert_eq!(text.matches(" --steer").count(), 2);
	}

	#[test]
	fn dismissing_an_empty_picker_types_a_literal_hash_and_keeps_typing_in_the_chat() {
		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		let id = app.session.focus_id().unwrap();
		let buf = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
		let term = super::super::surface::omp_chat(json!({"sendable": true}), Heard(buf.clone()));
		app.session.pane_mut(id).unwrap().term = Some(term);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		stencil_window::Doc::tick(&mut app, 100.0);
		stencil_window::update(&mut app, 100.0);
		stage::focus_grid(&mut app);
		composer::publish(&mut app);
		super::super::keys::publish(&mut app);
		type_text(&mut app, "#");
		assert!(app.ui.dismiss_top_layer());
		app.drain_deferred();
		type_text(&mut app, "issue");
		type_text(&mut app, "#");
		let field = app.ui.focused().unwrap();
		assert_eq!(app.ui.host_text(field).unwrap().text, "#issue#");
		assert!(heard(&buf, "send").is_empty());
	}

	#[test]
	fn touch_tap_on_phone_keeps_composer_focused_after_picking_agent() {
		use stencil_ui::{Modifiers, Pointer, PointerButton, PointerType};

		let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
		let origin = s.focus_id().unwrap();
		s.new_tab();
		let other = s.focus_id().unwrap();
		for id in [origin, other] {
			let buf = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
			s.pane_mut(id).unwrap().term =
				Some(super::super::surface::omp_chat(json!({"sendable": true}), Heard(buf)));
		}
		s.focus(origin);
		s.register_task(other, None, Some("Worker".into()));

		let mut app = Tern::new(s);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(390.0, 844.0, 1.0);
		super::super::phone::Script::Phone(None)
			.run(&mut app)
			.expect("phone shell");
		app.render();
		stencil_window::Doc::tick(&mut app, 100.0);
		stencil_window::update(&mut app, 100.0);
		super::super::softkeys::resume(&mut app, true);
		stage::focus_grid(&mut app);
		composer::publish(&mut app);
		super::super::keys::publish(&mut app);
		let input = app.ui.focused().expect("composer input focused");

		type_text(&mut app, "#");
		assert!(app.delegate.is_some(), "hash picker opened");
		app.ui.update(app.ui.now + 16.0);
		let row = app.ui.query_all("#tn-delegate .dg-row").unwrap()[0];
		let center = app.ui.rect(row).raw().center();
		let pointer = Pointer {
			kind: PointerType::Touch,
			id: 1,
			pressure: 0.5,
			primary: true,
			..Pointer::MOUSE
		};
		let mods = Modifiers::default();
		app.ui.handle_input(InputEvent::PointerDown {
			x: center.x,
			y: center.y,
			button: PointerButton::Primary,
			clicks: 1,
			pointer,
			mods,
		});
		app.drain_deferred();
		app.ui.handle_input(InputEvent::PointerUp {
			x: center.x,
			y: center.y,
			button: PointerButton::Primary,
			pointer,
			mods,
		});
		app.drain_deferred();

		assert!(app.delegate.is_none(), "picker closed after choosing");
		assert!(super::super::softkeys::engaged(&app), "touch typing stays engaged");
		assert_eq!(app.ui.focused(), Some(input), "composer input kept focus");
		assert!(app.ui.host_text(input).unwrap().text.starts_with("@["), "tapped agent was inserted");
	}

	#[test]
	fn the_agents_come_before_the_list_omp_opens_for_a_hash() {
		let (mut app, origin, _) = main_chat(&["codex"], false);
		type_text(&mut app, "#");
		assert!(app.delegate.is_some());
		let surface = agents::chat(app.session.pane(origin).unwrap()).unwrap();
		let open = json!({
			"sf": surface.id(), "s": surface.seq() + 1,
			"ops": [["add", "own", "layer", null, {
				"id": "own", "k": "overlay",
				"p": {"role": OWN_LIST, "anchor": {"caret": "ed"}}
			}]]
		});
		output(&mut app.session, origin, format!("\x1b_tsp;f;{open}\x1b\\").as_bytes());
		app.render();
		let next = app.ui.now + 16.0;
		stencil_window::update(&mut app, next);
		let grid = app.stage.grid_handle(origin).unwrap();
		assert!(own_list_drawn(&app.ui, grid), "omp's list came");
		assert!(app.delegate.is_some(), "the agents stay");
		type_text(&mut app, "co");
		assert!(row_names(&app).iter().any(|name| name.contains("odex")));

		// Words no agent goes by are omp's, and so is the list once the agents
		// are dismissed.
		type_text(&mut app, "py");
		assert!(app.delegate.is_none());
		assert!(!app.ui.has_class(grid.root(), OVER_OWN_LIST));
		type_text(&mut app, " #");
		assert!(app.delegate.is_some());
		key(&mut app, Key::Escape, false);
		assert!(app.delegate.is_none());
		assert!(!app.ui.has_class(grid.root(), OVER_OWN_LIST));
	}

	#[test]
	fn hash_picker_yields_to_surface_completion_and_enter_does_not_steal_it() {
		let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
		let origin = s.focus_id().unwrap();
		s.new_tab();
		let other = s.focus_id().unwrap();
		let [source, peer] = [origin, other].map(|id| {
			let buf = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
			s.pane_mut(id).unwrap().term =
				Some(super::super::surface::omp_chat(json!({"sendable": true}), Heard(buf.clone())));
			buf
		});
		s.focus(origin);
		s.register_task(other, None, Some("Worker".into()));

		let mut app = Tern::new(s);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		stencil_window::Doc::tick(&mut app, 100.0);
		stencil_window::update(&mut app, 100.0);
		stage::focus_grid(&mut app);
		composer::publish(&mut app);
		super::super::keys::publish(&mut app);

		// Open # picker, then have the surface open its own caret completion.
		type_text(&mut app, "#");
		assert!(app.delegate.is_some());
		let surface = agents::chat(app.session.pane(origin).unwrap()).unwrap();
		let sf = surface.id().to_owned();
		let seq = surface.seq() + 1;
		let open_overlay = json!({
			"sf": sf, "s": seq,
			"ops": [["add", "cmp-menu", "layer", null, {
				"id": "cmp-menu", "k": "overlay", "p": {"anchor": {"caret": "ed"}}
			}]]
		});
		output(&mut app.session, origin, format!("\x1b_tsp;f;{open_overlay}\x1b\\").as_bytes());
		app.render();
		let next = app.ui.now + 16.0;
		stencil_window::update(&mut app, next);
		assert!(app.delegate.is_none(), "surface completion closes # picker");

		// Typing # while a surface completion is open must not open # picker.
		type_text(&mut app, " #");
		assert!(app.delegate.is_none(), "# stays closed while surface completion is open");

		// Close the surface completion, insert a mention, then reopen a surface
		// completion: Enter must not hijack the completion into delegate::submit.
		let close_overlay = json!({"sf": sf, "s": seq + 1, "ops": [["del", "cmp-menu"]]});
		output(&mut app.session, origin, format!("\x1b_tsp;f;{close_overlay}\x1b\\").as_bytes());
		app.render();
		let next = app.ui.now + 16.0;
		stencil_window::update(&mut app, next);
		type_text(&mut app, " #");
		assert!(app.delegate.is_some());
		key(&mut app, Key::Enter, true);
		type_text(&mut app, "check @file");

		let reopen_overlay = json!({
			"sf": sf, "s": seq + 2,
			"ops": [["add", "cmp-menu", "layer", null, {
				"id": "cmp-menu", "k": "overlay", "p": {"anchor": {"caret": "ed"}}
			}]]
		});
		output(&mut app.session, origin, format!("\x1b_tsp;f;{reopen_overlay}\x1b\\").as_bytes());
		app.render();
		let next = app.ui.now + 16.0;
		stencil_window::update(&mut app, next);
		key(&mut app, Key::Enter, false);
		assert!(heard(&peer, "send").is_empty(), "Enter did not submit delegation over @ completion");
		assert!(heard(&source, "send").is_empty());
	}

	fn remote_picker_app(
		level: u32,
	) -> (Tern, HostId, std::sync::Arc<parking_lot::Mutex<Vec<crate::daemon::wire::Request>>>) {
		let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
		let origin = s.focus_id().unwrap();
		let buf = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
		s.pane_mut(origin).unwrap().term =
			Some(super::super::surface::omp_chat(json!({"sendable": true}), Heard(buf)));
		let host = s.stage_host("tester@devbox").expect("remote host");
		let sent = s.test_attach_recording_client(host, level);

		let mut app = Tern::new(s);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		stencil_window::Doc::tick(&mut app, 100.0);
		stencil_window::update(&mut app, 100.0);
		stage::focus_grid(&mut app);
		composer::publish(&mut app);
		super::super::keys::publish(&mut app);
		(app, host, sent)
	}

	fn row_names(app: &Tern) -> Vec<String> {
		app.ui
			.query_all("#tn-delegate .dg-name")
			.unwrap()
			.into_iter()
			.map(|n| app.ui.text_content(n))
			.collect()
	}

	fn host_settings_requests(
		sent: &parking_lot::Mutex<Vec<crate::daemon::wire::Request>>,
	) -> usize {
		sent
			.lock()
			.iter()
			.filter(|r| matches!(r, crate::daemon::wire::Request::HostSettings { .. }))
			.count()
	}

	#[test]
	fn opening_hash_refreshes_remote_agents_throttled_and_updates_open_menu_preserving_selection() {
		let (mut app, host, sent) = remote_picker_app(crate::daemon::wire::VERSION);
		assert!(app.session.ask_host_prefs(host));
		app.session.test_hear_host_prefs(
			host,
			r#"{"shell":"/bin/bash","available_agents":[["codex","Codex"],["omp","omp"]]}"#,
			String::new(),
		);
		let rev_before = app.session.host(host).unwrap().prefs.as_ref().unwrap().rev;
		// Simulate an unsaved remote edit in Settings.
		app.session.host_prefs_mut(host).unwrap().shell = "/bin/fish".into();
		assert_eq!(host_settings_requests(&sent), 1);

		// Opening # queries the remote host while showing the cached list
		// immediately.
		type_text(&mut app, "#");
		assert!(app.delegate.is_some());
		assert_eq!(host_settings_requests(&sent), 2, "opening # refreshes connected remote hosts");
		let initial = row_names(&app);
		assert!(
			initial.contains(&String::from("Codex")) && initial.contains(&String::from("oh-my-pi"))
		);

		// Move selection to remote "omp".
		let omp_idx = app
			.delegate
			.as_ref()
			.unwrap()
			.choices
			.iter()
			.position(
				|c| matches!(&c.target, Target::Launch { host: h, agent, .. } if *h == host && agent == "omp"),
			)
			.expect("remote omp choice");
		while app.delegate.as_ref().unwrap().cursor != omp_idx {
			key(&mut app, Key::Down, false);
		}
		let selected_before = app.delegate.as_ref().unwrap().choices[omp_idx]
			.target
			.clone();

		// Remote host answers with a newly installed agent ahead of existing
		// ones.
		app.session.test_hear_host_prefs(
			host,
			r#"{"shell":"/bin/bash","available_agents":[["claude","Claude Code"],["codex","Codex"],["omp","omp"]]}"#,
			String::new(),
		);
		app.render();
		let updated = row_names(&app);
		assert!(
			updated.contains(&String::from("Claude Code")),
			"open menu shows newly installed remote agent"
		);
		let menu = app.delegate.as_ref().unwrap();
		assert_eq!(
			menu.choices[menu.cursor].target, selected_before,
			"current selection stays on the same target after list grows"
		);
		let prefs = app.session.host(host).unwrap().prefs.as_ref().unwrap();
		assert_eq!(prefs.rev, rev_before, "refresh does not bump Settings rev");
		assert_eq!(
			prefs.settings.as_ref().unwrap().shell,
			"/bin/fish",
			"refresh does not overwrite in-progress remote Settings edit"
		);

		// Closing and reopening within cooldown is throttled.
		key(&mut app, Key::Escape, false);
		assert!(app.delegate.is_none());
		type_text(&mut app, " #");
		assert!(app.delegate.is_some());
		assert_eq!(host_settings_requests(&sent), 2, "reopen within cooldown is throttled");

		// Advancing ui.now past cooldown allows a fresh query.
		key(&mut app, Key::Escape, false);
		app.ui.now += REMOTE_REFRESH_COOLDOWN_MS + 100.0;
		type_text(&mut app, " #");
		assert!(app.delegate.is_some());
		assert_eq!(
			host_settings_requests(&sent),
			3,
			"reopen after cooldown queries remote host again"
		);
	}

	#[test]
	fn remote_agent_removal_updates_open_menu_and_clamps_selection() {
		let (mut app, host, _sent) = remote_picker_app(crate::daemon::wire::VERSION);
		assert!(app.session.ask_host_prefs(host));
		app.session.test_hear_host_prefs(
			host,
			r#"{"available_agents":[["claude","Claude Code"],["codex","Codex"]]}"#,
			String::new(),
		);
		type_text(&mut app, "#");
		let codex_idx = app
			.delegate
			.as_ref()
			.unwrap()
			.choices
			.iter()
			.position(|c| matches!(&c.target, Target::Launch { host: h, agent, .. } if *h == host && agent == "codex"))
			.expect("remote codex choice");
		while app.delegate.as_ref().unwrap().cursor != codex_idx {
			key(&mut app, Key::Down, false);
		}

		// Remote deletes codex while the menu is open on it.
		app.session.test_hear_host_prefs(
			host,
			r#"{"available_agents":[["claude","Claude Code"]]}"#,
			String::new(),
		);
		app.render();
		let names = row_names(&app);
		assert!(names.contains(&String::from("Claude Code")));
		assert!(
			!app.delegate.as_ref().unwrap().choices.iter().any(
				|c| matches!(&c.target, Target::Launch { host: h, agent, .. } if *h == host && agent == "codex")
			),
			"removed remote agent disappears from open menu"
		);
		let menu = app.delegate.as_ref().unwrap();
		assert!(menu.cursor < menu.choices.len(), "cursor stays in bounds after removal");
	}

	#[test]
	fn old_remote_daemon_without_host_settings_keeps_picker_working_quietly() {
		let (mut app, host, sent) = remote_picker_app(crate::daemon::wire::HOST_SETTINGS_LEVEL - 1);
		type_text(&mut app, "#");
		assert!(app.delegate.is_some(), "picker still opens when remote daemon is old");
		assert_eq!(host_settings_requests(&sent), 0, "old daemon is not sent HostSettings");
		assert!(app.session.host(host).unwrap().prefs.is_none());
	}
}
