//! What a started agent asks, in the chat that started it.
//!
//! When it is the user who has to answer ([`delegates::Raised`]), the sheet
//! the agent's own chat docks over its composer stands over the composer of
//! the chat that started it as well: a second view of the same node
//! ([`View::mount_excerpt`]), so the user reads and answers it there without
//! leaving that chat, whose composer goes on taking keys. A press in it goes
//! to the agent's program as one in its own chat does.
//!
//! It stands only in a chat in sight, and not while the agent's own chat is in
//! sight too. For as long as the agent that started it is the one to answer,
//! nothing calls the user for it ([`delegates::ByPane::left`]).

use stencil_term::SurfaceId;
use stencil_ui::{Document, EventKind, NodeId, Tag};
use tern_surface::{Output, View};

use super::{Ask, Cx, PaneCx, caption, cell, env};
use crate::{
	attention,
	session::Session,
	view::{
		Tern,
		agent_panel::delegates::{self, Raised},
		stage,
	},
};

/// How long a sheet takes no press after it comes (ms): one on its way was
/// meant for what stood there before.
const ARM_MS: f64 = 400.0;

/// The questions shown.
#[derive(Default)]
pub struct Raises {
	up:   Vec<Up>,
	/// The panes left to an agent's answer as the last frame was drawn.
	left: Vec<u64>,
}

/// A question shown.
struct Up {
	/// The chat it stands in.
	chat:   u64,
	raised: Raised,
	/// Its element, the first in that chat's dock.
	host:   NodeId,
	view:   View,
	/// The version of the agent's screen it was last found on.
	seen:   u64,
}

impl Up {
	fn mount(ui: &mut Document, dock: NodeId, chat: u64, raised: Raised) -> Self {
		let host = ui.create(Tag::Div);
		ui.add_class(host, "tn-raised");
		let first = ui.children(dock).first().copied();
		ui.insert_before(dock, host, first);
		let since = ui.now;
		for kind in [EventKind::PointerDown, EventKind::Click] {
			ui.on_capture_event(host, kind, move |ui, ev| {
				if ui.now - since < ARM_MS {
					ev.keep_focus();
					ev.stop();
				}
			});
		}
		let view = View::mount_excerpt(ui, host);
		Self { chat, raised, host, view, seen: 0 }
	}

	/// Whether it still asks what it was shown for, as its chat stands now.
	fn stands(&mut self, session: &Session) -> bool {
		let Some(term) = session.pane(self.raised.pane).and_then(|p| p.term.as_ref()) else {
			return false;
		};
		let screen = term.screen();
		if screen.version() == self.seen {
			return true;
		}
		let Some(now) = attention::asking(screen).filter(|now| now.is(&self.raised.asking)) else {
			return false;
		};
		self.raised.asking = now;
		self.seen = screen.version();
		true
	}

	const fn key(&self) -> SurfaceId {
		self.raised.asking.surface
	}
}

/// Runs `f` with what `up`'s view draws from: the agent's surface, and the
/// window around it with the metrics of the grid it stands in.
fn drawn_from<R>(
	ui: &mut Document,
	session: &Session,
	stage: &stage::Stage,
	cx: &Cx,
	up: &mut Up,
	f: impl FnOnce(&mut Document, &mut View, &stencil_term::Surface, &tern_surface::Env<'_>) -> R,
) -> Option<R> {
	let pane = session.pane(up.raised.pane)?;
	let screen = pane.term.as_ref()?.screen();
	let surface = screen.surfaces().get(up.key())?;
	let cell = cell(stage.grid_handle(up.chat)?.get(ui)?, screen, cx.cell);
	let label = pane.label();
	let me = PaneCx {
		id:       up.raised.pane,
		dir:      pane.dir.path.clone(),
		focused:  true,
		caption:  caption(pane, &label),
		place:    None,
		run_code: false,
		profile:  "",
		pull:     None,
		git:      None,
		checkout: false,
		attach:   false,
	};
	let env = env(screen.surfaces(), cx, &me, cell, false, ui.now);
	Some(f(ui, &mut up.view, surface, &env))
}

/// The panes of the agents whose question stands in another chat in sight or
/// waits its turn there, or is left to the agent that started them.
pub(in crate::view) fn due(app: &mut Tern) -> Vec<u64> {
	let shown = delegates::all(app);
	app.raises.left.clone_from(&shown.left);
	if shown.raised.is_empty() {
		return shown.left.clone();
	}
	let visible = stage::drawn(app);
	let mut panes: Vec<u64> = shown
		.raised
		.iter()
		.filter(|(chat, raised)| stands_in(&visible, **chat, raised.pane))
		.flat_map(|(_, raised)| raised.others.iter().copied().chain([raised.pane]))
		.chain(shown.left.iter().copied())
		.collect();
	panes.sort_unstable();
	panes
}

/// Whether what the agent in `pane` asks stands in `chat` while the panes
/// `visible` are in sight.
fn stands_in(visible: &[u64], chat: u64, pane: u64) -> bool {
	visible.contains(&chat) && !visible.contains(&pane)
}

/// Shows what is to be answered in the chats in sight and lets go of what is
/// over; whether frames are needed.
pub(in crate::view) fn tick(app: &mut Tern) -> bool {
	let all = delegates::all(app);
	// Its time to answer over, the user is called.
	let mut frames = all.left != app.raises.left;
	if frames {
		app.render();
	}
	if app.raises.up.is_empty() && all.raised.is_empty() {
		return frames;
	}
	let cx = Cx::of(app, true);
	let raised = &cx.delegates.raised;
	let visible = stage::drawn(app);
	let shows = |chat: u64, pane: u64| stands_in(&visible, chat, pane);
	let old = std::mem::take(&mut app.raises.up);
	let before: Vec<u64> = old.iter().map(|up| up.raised.pane).collect();
	let held = old.iter().find(|up| holds_keys(&app.ui, up.host));
	let held = held.map(|up| (up.chat, up.host));
	let mut over = false;
	let mut shown = Vec::new();
	for mut up in old {
		let due = raised
			.get(&up.chat)
			.is_some_and(|r| r.task == up.raised.task);
		if due && shows(up.chat, up.raised.pane) && app.ui.contains(up.host) {
			if up.stands(&app.session) {
				shown.push(up);
				continue;
			}
			over = true;
		}
		drop(up.view.unmount(&mut app.ui));
		if app.ui.contains(up.host) {
			app.ui.remove(up.host);
		}
	}
	let Tern { ui, session, stage, .. } = app;
	for (&chat, raised) in raised.iter().filter(|(chat, r)| shows(**chat, r.pane)) {
		let dock = stage
			.grid_handle(chat)
			.and_then(|grid| Some(grid.get(ui)?.dock()));
		let Some(dock) = dock else {
			continue;
		};
		let at = shown.iter().position(|up| up.chat == chat);
		let at = at.unwrap_or_else(|| {
			shown.push(Up::mount(ui, dock, chat, raised.clone()));
			shown.len() - 1
		});
		let up = &mut shown[at];
		if !up.stands(session) {
			// The next look at the agents finds what it asks now.
			continue;
		}
		up.raised.asker.clone_from(&raised.asker);
		if ui.children(dock).first() != Some(&up.host) {
			ui.lift(up.host);
			let first = ui.children(dock).first().copied();
			ui.insert_before(dock, up.host, first);
		}
		up.view
			.set_excerpt(&up.raised.asking.node, &up.raised.asker);
		let now = ui.now;
		drawn_from(ui, session, stage, &cx, up, |ui, view, surface, env| {
			view.sync(ui, surface, env);
		});
		match up.view.tick(ui, now) {
			Some(due) if due <= now => frames = true,
			Some(due) => ui.wake_at(due),
			None => {},
		}
	}
	let after: Vec<u64> = shown.iter().map(|up| up.raised.pane).collect();
	app.raises.up = shown;
	if let Some((chat, host)) = held
		&& !holds_keys(&app.ui, host)
		&& app.ui.focused().is_none()
		&& app.session.focus_id() == Some(chat)
	{
		stage::focus_grid(app);
	}
	if over {
		delegates::look_again(app);
		frames = true;
	}
	if before != after {
		app.render();
		frames = true;
	}
	frames
}

/// Whether a field in `host` has the keyboard.
fn holds_keys(ui: &Document, host: NodeId) -> bool {
	ui.focused()
		.is_some_and(|field| ui.inclusive_ancestors(field).any(|a| a == host))
}

/// Fits the questions shown and passes on what was done in them.
pub(in crate::view) fn fit(app: &mut Tern, cx: &Cx, asks: &mut Vec<Ask>) {
	if app.raises.up.is_empty() {
		return;
	}
	let mut shown = std::mem::take(&mut app.raises.up);
	let mut heads = Vec::new();
	let mut sent = Vec::new();
	let Tern { ui, session, stage, .. } = app;
	for up in &mut shown {
		drawn_from(ui, session, stage, cx, up, |ui, view, surface, env| {
			view.fit(ui, surface, env);
		});
		let (chat, pane) = (up.chat, up.raised.pane);
		let mut events = Vec::new();
		for out in up.view.take() {
			match out {
				Output::Event(event) => events.push(event),
				Output::Excerpt(act) => heads.push((chat, up.raised.task.clone(), act)),
				Output::Compose => asks.push(Ask::Compose { pane: chat }),
				Output::Copy { text, .. } => asks.push(Ask::Copy(text)),
				Output::Open { target, mods } => asks.push(Ask::Open { pane, target, mods }),
				Output::Haptic(haptic) => asks.push(Ask::Haptic(haptic)),
				Output::Diagram(source) => asks.push(Ask::Diagram(source)),
				Output::Figure { svg, source } => asks.push(Ask::Figure { svg, source }),
				Output::Image { src, name } => {
					let dir = session.pane(pane).map(|p| p.dir.path.clone());
					let shot = dir.and_then(|dir| cx.images.shot(pane, &dir, None, &src, &name));
					if let Some(shot) = shot {
						asks.push(Ask::Zoom { shots: vec![shot], at: 0 });
					}
				},
				// What only a chat does.
				_ => {},
			}
		}
		let pressed = events.iter().any(|event| event["ev"] == "action");
		let term = session.pane_mut(pane).and_then(|p| p.term.as_mut());
		// As in its own chat: on a lost link a press acts on what may be over.
		let Some(term) = term.filter(|term| !events.is_empty() && !term.input_held()) else {
			continue;
		};
		term.respond(|screen| {
			for event in &events {
				screen.surface_event(event);
			}
		});
		if pressed {
			sent.push((chat, up.raised.task.clone()));
		}
	}
	app.raises.up = shown;
	for (chat, task) in sent {
		delegates::answered(app, chat, &task);
	}
	for (chat, task, act) in heads {
		delegates::on_raised(app, chat, &task, act);
	}
}
