//! The host's cards in the tray: agents the chat started through its host
//! rather than in its own program ([`View::set_delegates`]).
//!
//! The program knows nothing of them, so they are no nodes of its document:
//! the tray builds their elements itself, in the shape of its own cards
//! (`omp.tray.card`), after them and in the same row. What tells them apart is
//! the third line, `span.sf-tray-origin`: the agent's mark, and the machine
//! when it is another. Hovering puts what can be done with one there
//! (`div.sf-tray-tools > button.sf-tray-act[data-act]`), as does its menu.
//! They answer with [`Output::Delegate`], never with an event.
//!
//! A program that docks no tray gets one for them ([`stand`]): a `col` of the
//! view's own right above the composer, under the program's status row, or an
//! empty one of its own where the program shows none, for the dots.

use std::rc::Rc;

use stencil_i18n::tr;
use stencil_term::{
	Kind,
	surface::{EpochId, InstanceUid},
};
use stencil_ui::{Document as UiDocument, Event, NodeId, Tag};
use tern_icons::Icon;

use super::{Card, HEAD, ROLE, Sent, Tray, build, card_at, menu_action, menu_item, show, tray_mut};
use crate::{
	clock::{Format, Timer},
	fleet::Status,
	kinds::{chips, motion::elapsed_paint},
	view::{Cx, MenuItem, MenuRow, Mounted, Output, State, View, composer},
};

/// The id of the tray the view makes itself: no document has such a node.
pub(super) const STAND_IN: &str = "tern.tray";
/// What a hosted card's `ref` starts with, its [`Delegate::id`] after it.
const REF: &str = "tern:";
/// What the menus' actions on one start with (`delegate.<verb>=<id>`).
const ACT: &str = "delegate.";

/// An agent the chat started through its host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Delegate {
	/// Its id, which [`Output::Delegate`] names.
	pub id:         String,
	/// Its name.
	pub name:       String,
	/// Its agent's display name.
	pub agent:      String,
	/// Its agent's mark.
	pub icon:       Icon,
	/// The machine it runs on, when that is not the chat's.
	pub machine:    Option<String>,
	/// Who started it, when that is another of these rather than the chat.
	pub under:      Option<String>,
	/// Where it stands.
	pub status:     Status,
	/// It works, but out of reach.
	pub waiting:    bool,
	/// What it does now, or why it failed.
	pub doing:      String,
	/// It waits for the user.
	pub asks:       bool,
	/// When its turn began, in Unix milliseconds.
	pub since:      Option<u64>,
	/// When its task began, across turns, in Unix milliseconds.
	pub created_ms: u64,
	/// When its task ended, in Unix milliseconds.
	pub ended_ms:   Option<u64>,
	/// Timed tool calls from its chat, collected while the Work Tape shows.
	pub steps:      Rc<[crate::tape::Step]>,
	/// How long its turn took (ms), once over.
	pub took:       Option<u64>,
	/// Its model.
	pub model:      String,
	/// Its tokens, cost and share of the context, ready to show.
	pub usage:      String,
	/// Its chat can be shown.
	pub open:       bool,
	/// It takes messages.
	pub message:    bool,
	/// Its turn can be stopped.
	pub stop:       bool,
	/// It can be put away.
	pub archive:    bool,
	/// How its model can be changed.
	pub switch:     Switch,
	/// A model chosen now is used from its next turn.
	pub later:      bool,
}

/// How an agent's model can be changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Switch {
	/// It cannot.
	#[default]
	No,
	/// In its own chat's picker, which alone knows the models.
	Pick,
	/// To one of these.
	To(Vec<Model>),
}

/// A model an agent can be changed to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
	/// Its id.
	pub id:   String,
	/// Its display name.
	pub name: String,
	/// It is the one in use.
	pub on:   bool,
}

/// What the user asked of an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DelegateAct {
	/// Show its chat.
	Open,
	/// Answer what it asks, here.
	Review,
	/// Write to it.
	Message,
	/// Stop its turn.
	Stop,
	/// Put it away.
	Archive,
	/// Change its model to this one.
	Model(String),
	/// Change its model in its chat's own picker.
	PickModel,
	/// Show all that can be done with it (the phone's list).
	Sheet,
}

/// What the view keeps of its host's agents.
#[derive(Default)]
pub(crate) struct Hosted {
	pub(crate) list: Rc<[Delegate]>,
	/// Moves with [`Self::list`].
	pub(crate) rev:  u64,
	/// Unix time less document time (ms).
	pub(crate) skew: f64,
	/// The clocks that run, by timer key, with their elements.
	clocks:          Vec<(String, NodeId)>,
	/// The status row the view made for its own tray's dots.
	head:            Option<NodeId>,
}

impl View {
	/// The agents this chat started through its host, in order, each followed
	/// by those it started itself: the tray shows them after the program's
	/// own. `unix_ms` is the wall clock now. The same ones again change
	/// nothing.
	pub fn set_delegates(&mut self, ui: &UiDocument, list: &Rc<[Delegate]>, unix_ms: f64) {
		let mut st = self.st.borrow_mut();
		let hosted = &mut st.chrome.hosted;
		if Rc::ptr_eq(&hosted.list, list) {
			return;
		}
		let same = hosted.list == *list;
		hosted.list = Rc::clone(list);
		if !same {
			hosted.rev += 1;
			hosted.skew = unix_ms - ui.now;
			st.dirty = true;
		}
	}
}

/// A hosted card as drawn.
pub(super) struct Drawn {
	id:     String,
	el:     NodeId,
	nest:   NodeId,
	name:   NodeId,
	time:   NodeId,
	doing:  NodeId,
	origin: NodeId,
	place:  NodeId,
	model:  NodeId,
	stats:  NodeId,
	tools:  NodeId,
	shown:  Option<Delegate>,
	format: Format,
}

impl Drawn {
	fn build(ui: &mut UiDocument, id: &str) -> Self {
		let part = |ui: &mut UiDocument, parent: NodeId, tag: Tag, class: &str, role: &str| {
			let el = ui.create(tag);
			for class in class.split(' ') {
				ui.add_class(el, class);
			}
			if !role.is_empty() {
				ui.set_attr(el, "data-role", role.to_owned());
			}
			ui.append(parent, el);
			el
		};
		let el = ui.create(Tag::Div);
		for class in ["sf", "sf-col", "sf-tray-hosted"] {
			ui.add_class(el, class);
		}
		ui.set_attr(el, "data-role", super::CARD);
		let head = part(ui, el, Tag::Div, "sf sf-row", "omp.tray.head");
		let nest = part(ui, head, Tag::Span, "sf-tray-nest", "");
		chips::append_icon(ui, nest, Icon::CornerDownRight);
		let name = part(ui, head, Tag::Span, "sf sf-text", "omp.tray.name");
		let time = part(ui, head, Tag::Span, "sf sf-elapsed", "omp.tray.time");
		ui.set_attr(time, "role", "timer");
		let doing = part(ui, el, Tag::Div, "sf sf-text", "omp.tray.doing");
		let meta = part(ui, el, Tag::Div, "sf sf-row", "omp.tray.meta");
		let origin = part(ui, meta, Tag::Span, "sf-tray-origin", "");
		let place = part(ui, meta, Tag::Span, "sf-tray-place", "");
		let model = part(ui, meta, Tag::Span, "sf sf-text", "omp.tray.model");
		let stats = part(ui, meta, Tag::Span, "sf sf-text", "omp.tray.stats");
		let tools = part(ui, meta, Tag::Div, "sf-tray-tools", "");
		Self {
			id: id.to_owned(),
			el,
			nest,
			name,
			time,
			doing,
			origin,
			place,
			model,
			stats,
			tools,
			shown: None,
			format: Format::Short,
		}
	}

	/// Draws `d` where it differs from what shows.
	fn patch(&mut self, st: &mut State, ui: &mut UiDocument, d: &Delegate) {
		if self.shown.as_ref() == Some(d) {
			return;
		}
		let was = self.shown.replace(d.clone());
		let was = was.as_ref();
		ui.set_text(self.name, &d.name);
		ui.toggle_class(self.nest, "sf-hidden", d.under.is_none());
		if let Some(under) = &d.under {
			ui.set_attr(self.nest, "title", tr!("tray.delegate_under", name = under));
		}
		let failed = d.status == Status::Failed;
		let role = if failed {
			"omp.tray.why"
		} else {
			"omp.tray.doing"
		};
		ui.set_attr(self.doing, "data-role", role);
		ui.set_text(self.doing, &d.doing);
		if d.asks {
			ui.set_attr(self.doing, "data-tone", "warning");
		} else {
			ui.remove_attr(self.doing, "data-tone");
		}
		if was.is_none_or(|w| w.icon != d.icon) {
			while let Some(&old) = ui.children(self.origin).last() {
				ui.remove(old);
			}
			chips::append_icon(ui, self.origin, d.icon);
		}
		ui.set_attr(self.origin, "title", d.agent.clone());
		ui.set_text(self.place, d.machine.as_deref().unwrap_or_default());
		ui.toggle_class(self.place, "sf-hidden", d.machine.is_none());
		ui.set_text(self.model, &d.model);
		ui.set_text(self.stats, &d.usage);
		let word = d.status.word();
		let place = d.machine.as_deref().unwrap_or_default();
		let said = [&*d.name, &*d.agent, place, &*word, &*d.doing];
		let said: Vec<&str> = said.into_iter().filter(|s| !s.is_empty()).collect();
		ui.set_attr(self.el, "aria-label", said.join(", "));
		self.tool_row(ui, d);
		if was.is_none_or(|w| (w.since, w.took) != (d.since, d.took)) {
			self.clock(st, ui);
		}
	}

	/// The buttons for what can be done with `d`.
	fn tool_row(&self, ui: &mut UiDocument, d: &Delegate) {
		let rows: Vec<_> = tools(d)
			.into_iter()
			.map(|(verb, icon, label)| (self.tools, verb, (icon, label)))
			.collect();
		ui.reconcile_children(
			self.tools,
			rows,
			|ui, parent, verb, (icon, _)| {
				let button = ui.create(Tag::Button);
				ui.add_class(button, "sf-tray-act");
				ui.set_attr(button, "tabindex", "-1");
				ui.set_attr(button, "data-act", *verb);
				chips::append_icon(ui, button, *icon);
				ui.append(parent, button);
				button
			},
			|ui, button, _, (_, label)| {
				ui.set_attr(button, "title", label.clone());
				ui.set_attr(button, "aria-label", label.clone());
			},
		);
	}

	/// Shows how long the turn runs or took, in [`Self::format`].
	fn clock(&self, st: &mut State, ui: &mut UiDocument) {
		let Some(d) = &self.shown else { return };
		let now = ui.now;
		#[expect(clippy::cast_precision_loss, reason = "Unix milliseconds, below 2^53")]
		let timer = match (d.took, d.since) {
			(Some(took), _) => Some(Timer::new(now, 0.0, Some(took as f64), self.format)),
			(None, Some(since)) => {
				let age = (now + st.chrome.hosted.skew - since as f64).max(0.0);
				Some(Timer::new(now, age, None, self.format))
			},
			(None, None) => None,
		};
		let key = format!("{REF}{}", self.id);
		let clocks = &mut st.chrome.hosted.clocks;
		if clocks.iter().any(|(k, _)| *k == key) {
			clocks.retain(|(k, _)| *k != key);
			st.clocks.timers.remove(&key);
		}
		let Some(timer) = timer else {
			ui.commit_text(self.time, "");
			return;
		};
		elapsed_paint(ui, self.time, &timer, now);
		ui.commit_text(self.time, &timer.text(now));
		if timer.stopped.is_none() {
			st.chrome.hosted.clocks.push((key.clone(), self.time));
			st.clocks.timers.insert(key, (self.time, timer));
			ui.wake_at(now);
		}
	}
}

/// What the buttons of `d` do, in order: verb, icon and label.
fn tools(d: &Delegate) -> Vec<(&'static str, Icon, String)> {
	let mut out = Vec::with_capacity(3);
	if d.message {
		out.push(("message", Icon::Message, tr!("tray.delegate_message").into_owned()));
	}
	if d.switch != Switch::No {
		out.push(("model", Icon::Asterisk, switch_label(d)));
	}
	if d.stop {
		out.push(("stop", Icon::Stop, tr!("tray.delegate_stop").into_owned()));
	}
	if d.archive {
		out.push(("archive", Icon::Stash, tr!("tray.delegate_archive").into_owned()));
	}
	out
}

fn switch_label(d: &Delegate) -> String {
	if d.later {
		tr!("tray.delegate_model_later").into_owned()
	} else {
		tr!("tray.switch_model").into_owned()
	}
}

/// The rows to choose a model of `d` from; none when its chat has to ask.
fn models(d: &Delegate) -> Vec<MenuItem> {
	let Switch::To(models) = &d.switch else {
		return Vec::new();
	};
	models
		.iter()
		.map(|m| MenuItem {
			checked: Some(m.on),
			radio: Some("model".into()),
			..MenuItem::new(format!("{ACT}model={}\n{}", d.id, m.id), m.name.clone())
		})
		.collect()
}

/// The menu of `d`'s card.
fn menu(d: &Delegate) -> Vec<MenuItem> {
	let act = |verb: &str| format!("{ACT}{verb}={}", d.id);
	let mut items = Vec::new();
	if d.open {
		items.push(menu_item(act("open"), tr!("tray.delegate_open"), "open"));
	}
	if d.message {
		items.push(menu_item(act("message"), tr!("tray.delegate_message"), "message"));
	}
	if d.switch != Switch::No {
		items.push(MenuItem {
			items: models(d),
			..menu_item(act("pick"), switch_label(d), "asterisk")
		});
	}
	if !items.is_empty() && (d.stop || d.archive) {
		items.push(MenuItem { row: MenuRow::Separator, ..MenuItem::default() });
	}
	if d.stop {
		items.push(menu_action(act("stop"), tr!("tray.delegate_stop"), "stop", true));
	}
	if d.archive {
		items.push(menu_item(act("archive"), tr!("tray.delegate_archive"), "stash"));
	}
	items
}

/// The menu of card `card` when it is one of the host's.
pub(super) fn card_menu(st: &mut State, tray: &str, card: NodeId) -> Option<Vec<MenuItem>> {
	let t = tray_mut(st, tray)?;
	let drawn = t.hosted.iter().find(|c| c.el == card)?;
	drawn.shown.as_ref().map(menu)
}

/// The rows of the phone's list of agents for the host's ones.
pub(crate) fn list(st: &State) -> Vec<MenuItem> {
	let row = |d: &Delegate| {
		let word = d.status.word();
		let what = if d.doing.is_empty() { &*word } else { &d.doing };
		let detail = [Some(&*d.agent), d.machine.as_deref(), Some(what)];
		let detail: Vec<&str> = detail.into_iter().flatten().collect();
		let icon = match d.status {
			Status::Running => "activity",
			Status::Queued => "pause",
			Status::Done => "check",
			Status::Failed => "x",
			Status::Stopped => "slash",
		};
		MenuItem {
			detail: Some(detail.join(" · ")),
			..menu_item(format!("{ACT}sheet={}", d.id), d.name.clone(), icon)
		}
	};
	st.chrome.hosted.list.iter().map(row).collect()
}

/// Whether the host has any.
pub(crate) fn any(st: &State) -> bool {
	!st.chrome.hosted.list.is_empty()
}

/// Runs a menu's action on one of the host's agents; whether `act` was one.
pub(crate) fn chosen(st: &mut State, act: &str) -> bool {
	let Some((verb, rest)) = act.strip_prefix(ACT).and_then(|act| act.split_once('=')) else {
		return false;
	};
	let (id, model) = rest.split_once('\n').unwrap_or((rest, ""));
	let act = match verb {
		"open" => DelegateAct::Open,
		"message" => DelegateAct::Message,
		"stop" => DelegateAct::Stop,
		"archive" => DelegateAct::Archive,
		"pick" => DelegateAct::PickModel,
		"sheet" => DelegateAct::Sheet,
		"model" => DelegateAct::Model(model.to_owned()),
		_ => return false,
	};
	// What it opens stands over the card.
	let tray = st.chrome.tray.clone();
	let at = tray
		.and_then(|tray| tray_mut(st, &tray))
		.and_then(|t| t.hosted.iter().find(|c| c.id == id))
		.map(|c| c.el);
	ask(st, id, act, at);
	true
}

fn ask(st: &mut State, id: &str, act: DelegateAct, at: Option<NodeId>) {
	st.out.push(Output::Delegate { id: id.to_owned(), act, at });
}

/// Shows what the agent card `r` stands for asks, else its chat, if it has
/// one; whether it is one of the host's.
pub(super) fn open(st: &mut State, r: &str) -> bool {
	let Some(id) = r.strip_prefix(REF) else {
		return false;
	};
	let found = st.chrome.hosted.list.iter().find(|d| d.id == id && d.open);
	if let Some(d) = found {
		let act = if d.asks {
			DelegateAct::Review
		} else {
			DelegateAct::Open
		};
		ask(st, id, act, None);
	}
	true
}

/// A click on a button of one of the host's cards in tray `tray`; whether it
/// was one.
pub(super) fn press(st: &mut State, ui: &mut UiDocument, tray: &str, ev: &Event) -> bool {
	let Some(button) = ui.closest(ev.target, ".sf-tray-act") else {
		return false;
	};
	let Some(verb) = ui
		.attr(button, "data-act")
		.and_then(|v| v.text())
		.map(|v| v.into_owned())
	else {
		return false;
	};
	let card = card_at(ui, button);
	let shown = tray_mut(st, tray)
		.and_then(|t| t.hosted.iter().find(|c| Some(c.el) == card))
		.and_then(|c| c.shown.clone());
	let Some(d) = shown else { return true };
	let act = match verb.as_str() {
		"message" => DelegateAct::Message,
		"stop" => DelegateAct::Stop,
		"archive" => DelegateAct::Archive,
		_ => {
			let items = models(&d);
			if !items.is_empty() {
				let r = ui.rect(button).raw();
				st.out.push(Output::Menu {
					node: tray.to_owned(),
					item: None,
					x: r.x,
					y: r.y,
					items,
					from: None,
				});
				return true;
			}
			DelegateAct::PickModel
		},
	};
	// Over the card: the button goes with the pointer.
	ask(st, &d.id, act, card);
	true
}

/// Draws the host's cards for tray `t`, in order.
pub(super) fn draw(cx: &mut Cx<'_>, t: &mut Tray) -> Vec<Card> {
	let list = Rc::clone(&cx.st.chrome.hosted.list);
	t.hosted_rev = cx.st.chrome.hosted.rev;
	let mut old = std::mem::take(&mut t.hosted);
	let mut cards = Vec::with_capacity(list.len());
	for d in list.iter() {
		let mut drawn = match old.iter().position(|c| c.id == d.id) {
			Some(i) => old.swap_remove(i),
			None => Drawn::build(cx.ui, &d.id),
		};
		drawn.patch(cx.st, cx.ui, d);
		let id = format!("{REF}{}", d.id);
		cards.push(Card {
			r#ref: id.clone(),
			id,
			status: d.status,
			waiting: d.waiting,
			name: d.name.clone(),
			el: drawn.el,
			agent: false,
			job: true,
			item: "agent".to_owned(),
			menu: Vec::new(),
			switch_model: false,
			kill_only: false,
			look: false,
			count: 1,
		});
		t.hosted.push(drawn);
	}
	for gone in old {
		cx.ui.remove(gone.el);
	}
	sweep(cx);
	cards
}

/// Drops the clocks whose cards went, with the tray that held them or alone.
fn sweep(cx: &mut Cx<'_>) {
	let Cx { ui, st, .. } = cx;
	if st
		.chrome
		.hosted
		.clocks
		.iter()
		.all(|(_, el)| ui.contains(*el))
	{
		return;
	}
	let clocks = std::mem::take(&mut st.chrome.hosted.clocks);
	for (key, el) in clocks {
		if ui.contains(el) {
			st.chrome.hosted.clocks.push((key, el));
		} else if st
			.clocks
			.timers
			.get(&key)
			.is_some_and(|(timer, _)| *timer == el)
		{
			st.clocks.timers.remove(&key);
		}
	}
}

/// The cards' clocks in the form the row has room for.
pub(super) fn clocks(cx: &mut Cx<'_>, t: &mut Tray, brief: bool) {
	let format = if brief { Format::Brief } else { Format::Short };
	for card in t.hosted.iter_mut().filter(|c| c.format != format) {
		card.format = format;
		card.clock(cx.st, cx.ui);
	}
}

/// Whether program tray `id` shows other agents of the host's than it has.
pub(super) fn moved(st: &mut State, id: &str) -> bool {
	let rev = st.chrome.hosted.rev;
	tray_mut(st, id).is_some_and(|t| t.hosted_rev != rev)
}

/// Keeps the view's own tray while the program docks none and the host has
/// agents to show, right above the composer; its id while there is one.
pub(super) fn stand(cx: &mut Cx<'_>) -> Option<&'static str> {
	let dock = cx.st.regions[1];
	let floor = composer(cx).and_then(|el| {
		cx.ui
			.inclusive_ancestors(el)
			.find(|&a| cx.ui.parent(a) == Some(dock))
	});
	let Some(floor) = floor.filter(|_| any(cx.st)) else {
		leave(cx);
		return None;
	};
	let (key, mut m, first) = if let Some((key, m)) = cx.st.nodes.remove_entry(STAND_IN) {
		(key, m, false)
	} else {
		let el = cx.ui.create(Tag::Div);
		for class in ["sf", "sf-col", "sf-deco"] {
			cx.ui.add_class(el, class);
		}
		cx.ui.set_attr(el, "data-role", ROLE);
		// No node of the program's is born with it.
		let born = EpochId::new(InstanceUid::fresh(), 0);
		(STAND_IN.to_owned().into(), Mounted::made(Kind::Col, el, born), true)
	};
	seat(cx, m.el, dock, floor);
	if first {
		let dom = build(cx, m.el, STAND_IN);
		*m.state::<Tray>() = Tray { dom: Some(dom), ..Tray::default() };
	}
	if first || m.state::<Tray>().hosted_rev != cx.st.chrome.hosted.rev {
		show(cx, &mut m, Sent::default(), first);
	}
	cx.st.nodes.insert(key, m);
	Some(STAND_IN)
}

/// Puts the view's own tray `el` in the dock: right under the program's
/// status row, else under one of its own above the composer's child `floor`.
fn seat(cx: &mut Cx<'_>, el: NodeId, dock: NodeId, floor: NodeId) {
	let own = cx.st.chrome.hosted.head.filter(|&h| cx.ui.contains(h));
	let sent = cx
		.ui
		.children(dock)
		.iter()
		.copied()
		.find(|&k| Some(k) != own && super::role_is(cx.ui, k, HEAD));
	let head = if let Some(head) = sent {
		if let Some(own) = own {
			cx.ui.remove(own);
		}
		cx.st.chrome.hosted.head = None;
		head
	} else {
		let own = own.unwrap_or_else(|| {
			let row = cx.ui.create(Tag::Div);
			for class in ["sf", "sf-row", "sf-void", "sf-deco"] {
				cx.ui.add_class(row, class);
			}
			cx.ui.set_attr(row, "data-role", HEAD);
			row
		});
		cx.st.chrome.hosted.head = Some(own);
		let kids = cx.ui.children(dock);
		let at = kids.iter().position(|&k| k == own);
		let next = |at: usize| {
			let rest = kids[at + 1..].iter().copied();
			rest.into_iter().find(|&k| k != el)
		};
		if at.and_then(next) != Some(floor) {
			cx.ui.lift(own);
			cx.ui.insert_before(dock, own, Some(floor));
		}
		own
	};
	let kids = cx.ui.children(dock);
	let at = kids.iter().position(|&k| k == head);
	let next = at.and_then(|at| kids.get(at + 1).copied());
	if next != Some(el) {
		cx.ui.lift(el);
		cx.ui.insert_before(dock, el, next);
	}
}

/// Takes the view's own tray away.
pub(super) fn leave(cx: &mut Cx<'_>) {
	if let Some(own) = cx.st.chrome.hosted.head.take()
		&& cx.ui.contains(own)
	{
		cx.ui.remove(own);
	}
	let Some((_, m)) = cx.st.nodes.remove_entry(STAND_IN) else {
		return;
	};
	let held = m.get::<Tray>().is_some_and(|t| t.focused(cx.ui));
	if cx.ui.contains(m.el) {
		cx.ui.remove(m.el);
	}
	if held {
		cx.st.out.push(Output::Compose);
	}
	sweep(cx);
}

/// Fits the view's own tray, which no document walk reaches.
pub(crate) fn fit(cx: &mut Cx<'_>) {
	if cx.st.chrome.tray.as_deref() != Some(STAND_IN) {
		return;
	}
	let Some((key, mut m)) = cx.st.nodes.remove_entry(STAND_IN) else {
		return;
	};
	super::size(cx, &mut m);
	super::clocks(cx, &mut m);
	cx.st.nodes.insert(key, m);
}
