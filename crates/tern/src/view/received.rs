//! Pictures another app shared with Tern: Tern in the share sheet of
//! Photos, a screenshot or Files (iOS's share extension, Android's
//! `ACTION_SEND`).
//!
//! The system hands over copies
//! ([`SystemEvent::Received`](stencil_system::SystemEvent::Received)) and
//! Tern asks which chat they go to ([`received`]): every pane whose program
//! takes attachments ([`super::surface::attaches`]), by session, the chat on
//! screen first and ticked. The phone shell asks in a [`phone_sheet`] of
//! switcher rows; a wider window (an iPad) in a dialog over the same list,
//! ↑ ↓ and ↵ choosing. Choosing shows that chat and attaches the pictures to
//! its prompt as + › Photo Library would ([`super::attach::shared`]).
//!
//! Tern launched for the share lists nothing until its hosts connect: the
//! list fills in as their sessions arrive ([`sync`]), saying meanwhile
//! which host it waits for. Cancel drops the pictures; their copies stay
//! where the system put them, which a share a day later clears. Another
//! share while the chooser shows joins the pictures waiting.
//!
//! On iOS the share extension brings Tern forward by opening
//! [`SHARE_URL`], which asks for nothing more ([`open_url`]): its pictures
//! arrive as their own event.

use std::path::PathBuf;

use stencil_i18n::tr;
use stencil_kit::{DialogHandle, Listbox, ListboxHandle, ListboxQuery, ListboxRow};
use stencil_ui::{Component, Event, EventKind, NodeId, ui};

use super::{
	Tern,
	deck::{self, Card, Deck},
	phone,
	phone_sheet::{self, Detent, Dismiss, Spec},
	phone_switch,
};
use crate::session::{Session, hosts::host_of};

/// What Tern's iOS share extension opens to bring Tern forward once it
/// saved the pictures for it.
pub const SHARE_URL: &str = "tern://share";

/// Shared pictures waiting for a chat, and the chooser asking for one (a
/// field of the app).
#[derive(Default)]
pub struct Received {
	/// The pictures, in the order they were shared.
	files:  Vec<PathBuf>,
	/// The chooser on screen.
	shown:  Option<Shown>,
	/// Choosers opened so far: a chooser's close drops the pictures only
	/// while it is the latest (another share reopens it).
	opened: u64,
}

/// A chooser on screen.
struct Shown {
	/// Where it lists the chats.
	how:   How,
	/// The chats it lists.
	chats: Vec<Chat>,
}

/// The surface a chooser lists the chats on.
enum How {
	/// The phone sheet's page.
	Sheet(NodeId),
	/// A dialog, and its list while it has chats.
	Dialog(DialogHandle, Option<ListboxHandle<Tern>>),
}

/// A chat the pictures can go to.
#[derive(Clone, Debug, PartialEq)]
struct Chat {
	/// Its pane.
	pane:    u64,
	/// Its program's icon.
	card:    Card,
	/// What it is called.
	title:   String,
	/// Where it works.
	place:   String,
	/// Its session's name (and host's, while several hosts have sessions).
	session: String,
	/// It is on screen.
	on:      bool,
}

/// Another app shared `paths` with Tern: asks which chat they go to.
pub fn received(app: &mut Tern, paths: &[PathBuf]) {
	if paths.is_empty() {
		return;
	}
	tracing::info!(files = paths.len(), "pictures shared with Tern");
	app.received.files.extend_from_slice(paths);
	// A phone client takes the shell its width calls for first, which no
	// render may have applied yet (Tern launched for the share).
	if phone::client(app) {
		phone::apply(app);
	}
	app.received.opened += 1;
	let opened = app.received.opened;
	dismiss(app);
	let chats = chats(&app.session);
	let (title, sub) = heading(&app.received.files);
	if phone::on(app) {
		let spec = Spec::new(title)
			.sub(sub)
			.dismiss(Dismiss::Cancel)
			.at(Detent::Medium)
			.class("rc-sheet")
			.on_close(move |app| dropped(app, opened));
		phone_sheet::open(app, spec, |app, parts| {
			app.received.shown = Some(Shown { how: How::Sheet(parts.page), chats: Vec::new() });
			fill(app, chats);
		});
	} else {
		let body = app.ui.body();
		let dialog = stencil_kit::Dialog::new(title)
			.subtitle(sub)
			.dismiss_on_backdrop()
			.on_close(move |app: &mut Tern| dropped(app, opened))
			.open(&mut app.ui, body);
		app.ui.add_class(dialog.card, "rc-dialog");
		app.ui.on(dialog.card, EventKind::KeyDown, key);
		app.received.shown = Some(Shown { how: How::Dialog(dialog, None), chats: Vec::new() });
		fill(app, chats);
	}
	app.render();
}

/// Whether `url` is [`SHARE_URL`]: the pictures it stands for arrive as
/// [`received`]'s event, so it asks for nothing.
pub fn open_url(url: &str) -> bool {
	url == SHARE_URL
}

/// Relists the chats while the chooser shows: hosts connect, chats open,
/// close and are renamed (each render and screen update).
pub fn sync(app: &mut Tern) {
	let Some(shown) = app.received.shown.as_ref() else {
		return;
	};
	let chats = chats(&app.session);
	if chats != shown.chats {
		fill(app, chats);
	}
}

/// The chooser's title and the line under it: one picture's name, else how
/// many.
fn heading(files: &[PathBuf]) -> (String, String) {
	let sub = if let [one] = files {
		super::upload::name_of(one)
	} else {
		tr!("stage.received.pictures", count = files.len())
	};
	(tr!("stage.received.attach_to_a_chat").into_owned(), sub)
}

/// Every chat that takes attachments, by session (the one on screen first,
/// then the switcher's order), each session's in its tabs' order with the
/// chat on screen leading.
fn chats(s: &Session) -> Vec<Chat> {
	let focus = s.focus_id();
	let front = focus.and_then(|id| s.pane_tab(id)).map(|t| t.space);
	let mut spaces: Vec<_> = s.spaces.iter().collect();
	spaces.sort_by_key(|space| Some(space.id) != front);
	let hosts = spaces
		.first()
		.is_some_and(|first| spaces.iter().any(|sp| host_of(sp.id) != host_of(first.id)));
	let mut chats = Vec::new();
	for space in spaces {
		let session = match s.host(host_of(space.id)).filter(|_| hosts) {
			Some(host) => {
				tr!("stage.received.session_on_host", session = &space.name, host = &host.name)
			},
			None => space.name.clone(),
		};
		for tab in s.tabs.iter().filter(|t| t.space == space.id) {
			for id in tab.root.leaves() {
				let Some(p) = s.pane(id).filter(|p| super::surface::attaches(p)) else {
					continue;
				};
				chats.push(Chat {
					pane:    id,
					card:    Card { mark: None, ..Card::of(s, p) },
					title:   p.label(),
					place:   s.place(p).label,
					session: session.clone(),
					on:      focus == Some(id),
				});
			}
		}
	}
	// Its session is first: leading the list, the chat on screen leads it.
	if let Some(at) = chats.iter().position(|c| c.on) {
		let on = chats.remove(at);
		chats.insert(0, on);
	}
	chats
}

/// Lists `chats` in the chooser, in place of what it listed.
fn fill(app: &mut Tern, chats: Vec<Chat>) {
	let Some(shown) = app.received.shown.as_mut() else {
		return;
	};
	let ui = &mut app.ui;
	let waiting = chats.is_empty().then(|| match app.session.arriving() {
		Some(host) => tr!("stage.received.connecting_to", host = &host.name),
		None => tr!("stage.received.no_chats").into_owned(),
	});
	// Headings only where there is a choice of sessions.
	let headed = chats.iter().any(|c| c.session != chats[0].session);
	match &mut shown.how {
		How::Sheet(page) => {
			let page = *page;
			ui.clear_children(page);
			if let Some(text) = waiting {
				ui!(ui, page => <p class="pw-none">{text}</p>);
			}
			let mut current = None;
			for (i, chat) in chats.iter().enumerate() {
				let new = i == 0 || chats[i - 1].session != chat.session;
				let group = match current {
					Some(group) if !new => group,
					_ => {
						if headed {
							phone_sheet::section(ui, page, &chat.session);
						}
						*current.insert(phone_sheet::group(ui, page, &chat.session))
					},
				};
				let deck = Deck { cards: vec![chat.card], ..Deck::default() };
				let row =
					phone_switch::item(ui, group, &deck, &chat.title, &chat.place, chat.on, false);
				let pane = chat.pane;
				ui.on(row, EventKind::Click, move |app: &mut Tern, _| choose(app, pane));
			}
		},
		How::Dialog(dialog, list) => {
			let body = dialog.body;
			ui.clear_children(body);
			*list = None;
			if let Some(text) = waiting {
				ui!(ui, body => <p class="rc-none">{text}</p>);
			} else {
				let rows = chats
					.iter()
					.map(|c| ListboxRow {
						group: if headed {
							c.session.clone()
						} else {
							String::new()
						},
						label: c.title.clone(),
						detail: c.place.clone(),
						selected: c.on,
						..ListboxRow::default()
					})
					.collect();
				let cards: Vec<Card> = chats.iter().map(|c| c.card).collect();
				let panes: Vec<u64> = chats.iter().map(|c| c.pane).collect();
				let listbox = Listbox::new(rows)
					.class("rc-list")
					.initial_selection(true)
					.row_slot(move |ui, row, i| {
						// The program's icon in the row's lead.
						if let Some(lead) = ui.children(row).first().copied() {
							ui.remove_attr(lead, "hidden");
							deck::mount(
								ui,
								lead,
								&Deck { cards: vec![cards[i]], ..Deck::default() },
								None,
							);
						}
					})
					.on_activate(move |app: &mut Tern, &i, _| choose(app, panes[i]));
				*list = Some(Component::mount(listbox, ui, body));
			}
		},
	}
	shown.chats = chats;
}

/// ↑ ↓ and ↵ in the dialog move through its list and choose.
fn key(app: &mut Tern, ev: &mut Event) {
	let Some(&How::Dialog(_, Some(list))) = app.received.shown.as_ref().map(|s| &s.how) else {
		return;
	};
	if list.key(app, ev, ListboxQuery::Empty) {
		ev.prevent();
	}
}

/// Shows the chat in pane `pane` and attaches the pictures to its prompt.
fn choose(app: &mut Tern, pane: u64) {
	if app.session.pane(pane).is_none() {
		return;
	}
	let files = std::mem::take(&mut app.received.files);
	dismiss(app);
	tracing::debug!(pane, files = files.len(), "shared pictures go to a chat");
	app.session.focus(pane);
	app.render();
	super::attach::shared(app, pane, &files);
}

/// Closes the chooser on screen, if any.
fn dismiss(app: &mut Tern) {
	match app.received.shown.take().map(|s| s.how) {
		Some(How::Sheet(_)) => phone_sheet::close(app),
		Some(How::Dialog(dialog, _)) => dialog.close(&mut app.ui),
		None => {},
	}
}

/// Chooser `opened` was dismissed (Cancel, Esc, the scrim): the pictures go
/// with it, unless a later share reopened it.
fn dropped(app: &mut Tern, opened: u64) {
	if app.received.opened == opened {
		app.received.files.clear();
		app.received.shown = None;
	}
}
