//! Hosts, the root page of the phone (`#tn-ph-hosts`).
//!
//! Every computer this
//! phone reaches, each row with its status in it (connected, reconnecting,
//! offline) and its sessions and tabs; a tap opens its Home (the drawer, on
//! its sessions), a swipe left offers Update and Disconnect (Disconnect
//! says its tabs keep running there), and a long press offers the same
//! and its notices switch. Then the saved hosts not connected now and the
//! hosts your hosts' machines saved and share, a tap connecting each.
//! Under them: Connect a computer (scan its code) and Add a host by
//! address; then New session and Settings. The drawer's host card and the
//! welcome's `‹ Hosts` open it; it covers the window until a host is
//! chosen (Esc or Android Back go to the current host's Home).

use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, Key, NodeId, PointerButton, Ui, ui};

use super::{
	Tern,
	commands::Command,
	hosts,
	phone_sheet::{self, Row, Spec},
	phone_swipe::{self, Act},
	touch::{self, Haptic},
};
use crate::session::hosts::{HostId, HostKind, HostState};

/// The Hosts page (a field of the phone shell).
#[derive(Default)]
pub struct Page {
	/// `#tn-ph-hosts`.
	root:      NodeId,
	/// Its list.
	list:      NodeId,
	/// The heading over New session and Settings (`On studio`).
	here_head: NodeId,
	/// It shows.
	open:      bool,
	/// What it lists.
	shown:     Option<Vec<Item>>,
	/// The saved hosts it offers, by address.
	saved:     Vec<String>,
}

/// A host as the page lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
	/// Its id.
	id:      HostId,
	/// Its name.
	name:    String,
	/// Where it is (`this computer`, its address).
	place:   String,
	/// Whom you act as there.
	user:    Option<String>,
	/// Its sessions and tabs.
	counts:  (usize, usize),
	/// Its status: words and tone.
	status:  (String, &'static str),
	/// The window shows it.
	current: bool,
	/// It is another machine (Update and Disconnect apply).
	remote:  bool,
	/// How many hosts its machine shares (the page lists those not saved
	/// here).
	shares:  usize,
	/// It was refused for presenting another key than the pinned one (Trust
	/// new key… applies).
	changed: bool,
}

/// A host the page offers to connect to: saved here, or saved and shared by
/// a host's machine.
#[cfg(native)]
enum Offer {
	/// Saved here, not in the window.
	Saved(crate::daemon::remote::SavedHost),
	/// Shared by a host's machine.
	Shared(crate::session::hosts::Offered),
}

/// Mounts the hidden page into `<body>`.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<section id="tn-ph-hosts" role="dialog" aria-modal="true" aria-labelledby="tn-ph-hosts-t"
			tabindex="-1" hidden on:keydown={key}>
			<header class="hp-top">
				<button class="icon-btn hp-gear tp-press tp-btn" aria-label={tr!("phone.hosts.settings")} title={tr!("phone.hosts.settings")}
					on:click={|app: &mut Tern, _| {
						close(app);
						super::prefs::open(app, None);
					}}><i:gear/></button>
			</header>
			<div class="hp-body">
				<h1 id="tn-ph-hosts-t" class="hp-t">{tr!("phone.hosts.hosts")}</h1>
				<div ref=list class="hp-list"/>
				<h3 class="ps-section">{tr!("phone.hosts.add")}</h3>
				<div class="ps-group hp-group" role="group" aria-label={tr!("phone.hosts.add")}>
					<button ref=scan class="ps-row hp-add tp-press" type="button"
						on:click={|app: &mut Tern, _| {
							close(app);
							#[cfg(native)]
							super::scan::open(app);
						}}>
						<i:scan-qr/><span class="ps-lbl">{tr!("phone.hosts.connect_a_computer")}</span><span class="ps-val">{tr!("phone.hosts.scan_its_code")}</span>
					</button>
					<button class="ps-row hp-add tp-press" type="button"
						on:click={|app: &mut Tern, _| {
							close(app);
							Command::AddRemoteHost.run(app);
						}}>
						<i:server/><span class="ps-lbl">{tr!("phone.hosts.add_a_host_by_address")}</span><span class="ps-val">{tr!("phone.hosts.ssh_tailnet")}</span>
					</button>
				</div>
				<h3 ref=here class="ps-section"/>
				<div class="ps-group hp-group" role="group" aria-label={tr!("phone.hosts.this_host")}>
					<button class="ps-row hp-add tp-press" type="button"
						on:click={|app: &mut Tern, _| {
							close(app);
							Command::NewSession.run(app);
							super::phone::open(app);
						}}>
						<i:plus/><span class="ps-lbl">{tr!("phone.hosts.new_session")}</span><span class="ps-chev"><i:chev-r/></span>
					</button>
					<button class="ps-row hp-add tp-press" type="button"
						on:click={|app: &mut Tern, _| {
							close(app);
							super::prefs::open(app, None);
						}}>
						<i:gear/><span class="ps-lbl">{tr!("phone.hosts.settings")}</span><span class="ps-chev"><i:chev-r/></span>
					</button>
				</div>
			</div>
		</section>
	);
	ui.set_attr(r.scan, "hidden", !stencil_platform::camera::SUPPORTED);
	app.phone_ui.bar.hosts.root = r.root;
	app.phone_ui.bar.hosts.list = r.list;
	app.phone_ui.bar.hosts.here_head = r.here;
}

/// Opens the page over the window (the drawer closing under it).
pub fn open(app: &mut Tern) {
	if !super::phone::on(app) || app.phone_ui.bar.hosts.open {
		return;
	}
	super::phone::close(app);
	app.phone_ui.bar.hosts.open = true;
	app.phone_ui.bar.hosts.shown = None;
	let root = app.phone_ui.bar.hosts.root;
	app.ui.remove_attr(root, "hidden");
	app.ui.add_class(root, "on");
	sync(app);
	app.ui.focus(root);
}

/// Closes the page.
pub fn close(app: &mut Tern) {
	if !app.phone_ui.bar.hosts.open {
		return;
	}
	app.phone_ui.bar.hosts.open = false;
	let root = app.phone_ui.bar.hosts.root;
	app.ui.set_attr(root, "hidden", true);
	app.ui.remove_class(root, "on");
}

/// Whether the page shows.
pub const fn is_open(app: &Tern) -> bool {
	app.phone_ui.bar.hosts.open
}

/// The hosts as the page lists them.
fn items(app: &Tern) -> Vec<Item> {
	let s = &app.session;
	let hostless = super::phone::hostless(app);
	s.hosts()
		.iter()
		.filter(|h| !(hostless && h.is_local()))
		.map(|h| {
			let sessions = s.host_spaces(h.id);
			let tabs = s
				.tabs
				.iter()
				.filter(|t| sessions.iter().any(|sp| sp.id == t.space))
				.count();
			Item {
				id:      h.id,
				name:    h.name.clone(),
				place:   match &h.kind {
					HostKind::Local => tr!("phone.hosts.this_computer").into_owned(),
					HostKind::Remote(address) => address.clone(),
				},
				user:    h
					.link
					.identity
					.as_ref()
					.map(|i| format!("@{}", i.acting().user)),
				counts:  (sessions.len(), tabs),
				status:  if h.changed_key.is_some() {
					(
						tr!("phone.hosts.its_key_changed").into_owned(),
						super::phone::link(&h.link.state).1,
					)
				} else {
					status(&h.link.state, h.is_local())
				},
				current: s.current_host() == h.id,
				remote:  !h.is_local(),
				shares:  h.shared().len(),
				changed: h.changed_key.is_some(),
			}
		})
		.collect()
}

/// A host's status line: its words and tone (`phone.css`).
fn status(state: &HostState, local: bool) -> (String, &'static str) {
	if local {
		return (tr!("phone.hosts.running_here").into_owned(), "ok");
	}
	let (words, tone) = super::phone::link(state);
	(words.into_owned(), tone)
}

/// Rebuilds the list when the hosts changed.
pub fn sync(app: &mut Tern) {
	if !app.phone_ui.bar.hosts.open {
		return;
	}
	let next = items(app);
	#[cfg(native)]
	let saved: Vec<String> = saved(app).iter().map(|h| h.spec.to_string()).collect();
	#[cfg(wasm)]
	let saved: Vec<String> = Vec::new();
	if app.phone_ui.bar.hosts.shown.as_ref() == Some(&next) && app.phone_ui.bar.hosts.saved == saved
	{
		return;
	}
	let here = next.iter().find(|h| h.current).map_or_else(
		|| tr!("phone.hosts.this_host").into_owned(),
		|h| tr!("phone.hosts.on_host", host = &h.name),
	);
	let (list, head) = (app.phone_ui.bar.hosts.list, app.phone_ui.bar.hosts.here_head);
	let ui = &mut app.ui;
	ui.set_text(head, &here);
	ui.clear_children(list);
	if !next.is_empty() {
		ui!(ui, list => <h3 class="ps-section">{tr!("phone.hosts.your_computers")}</h3>);
		let group =
			ui!(ui, list => <div class="ps-group hp-group" role="list" aria-label={tr!("phone.hosts.your_computers")}/>)
				.root;
		for item in &next {
			row(ui, group, item);
		}
	}
	#[cfg(native)]
	offers(app, list);
	app.phone_ui.bar.hosts.shown = Some(next);
	app.phone_ui.bar.hosts.saved = saved;
}

/// The saved hosts not in the window now (none in a session that saves no
/// hosts).
#[cfg(native)]
fn saved(app: &Tern) -> Vec<crate::daemon::remote::SavedHost> {
	if app.session.is_ephemeral() {
		return Vec::new();
	}
	crate::daemon::remote::hosts()
		.into_iter()
		.filter(|h| {
			let address = h.spec.to_string();
			!app.session.hosts().iter().any(|w| w.address() == address)
		})
		.collect()
}

/// The saved hosts not in the window now, then the hosts your hosts'
/// machines saved and share, under their headings in `list`; a tap
/// connects one. No saved ones in a session that saves no hosts.
#[cfg(native)]
fn offers(app: &mut Tern, list: NodeId) {
	let saved: Vec<Offer> = saved(app).into_iter().map(Offer::Saved).collect();
	let shared: Vec<Offer> = app
		.session
		.shared_hosts()
		.into_iter()
		.map(Offer::Shared)
		.collect();
	for (head, offers) in
		[(tr!("phone.hosts.saved"), saved), (tr!("phone.hosts.from_your_hosts"), shared)]
	{
		if offers.is_empty() {
			continue;
		}
		let ui = &mut app.ui;
		ui!(ui, list => <h3 class="ps-section">{head.as_ref()}</h3>);
		let group =
			ui!(ui, list => <div class="ps-group hp-group" role="list" aria-label={head}/>).root;
		for offer in offers {
			offer_row(app, group, offer);
		}
	}
}

/// Mounts `offer`'s row into `group`: its name, address and where it is
/// saved; a tap connects to it.
#[cfg(native)]
fn offer_row(app: &mut Tern, group: NodeId, offer: Offer) {
	let (name, address, status) = match &offer {
		Offer::Saved(h) => (
			h.name.clone().unwrap_or_else(|| h.spec.name()),
			h.spec.to_string(),
			tr!("phone.hosts.saved_tap_to_connect").into_owned(),
		),
		Offer::Shared(o) => {
			let from = app.session.host(o.from).map_or_default(|h| h.name.clone());
			(o.name.clone(), o.address.clone(), tr!("phone.hosts.saved_on_host", host = &from))
		},
	};
	let forget = match &offer {
		Offer::Saved(h) => Some((h.spec.clone(), name.clone())),
		Offer::Shared(_) => None,
	};
	let ui = &mut app.ui;
	let parent = if forget.is_some() {
		phone_swipe::wrap(ui, group)
	} else {
		group
	};
	let r = ui!(ui, parent =>
		<button class="hp-host tp-press" role="listitem"
			aria-label={tr!(
				"phone.hosts.saved_host_description",
				name = &name,
				status = &status,
				address = &address,
			)}>
			<span ref=av class="hp-av" aria-hidden="true">{hosts::initial(&name)}</span>
			<span class="hp-tx">
				<span class="hp-nm"><span class="hp-name">{name.clone()}</span></span>
				<span class="hp-line">{address}</span>
				<span class="hp-st">{status}</span>
			</span>
		</button>
	);
	ui.style(r.av)
		.text(stencil_ui::css::Property::Background, &stencil_kit::avatar_background(&name));
	if let Some((spec, name)) = forget {
		let (held, held_name) = (spec.clone(), name.clone());
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
			if ev.button == PointerButton::Secondary {
				ev.prevent();
				touch::haptic(app, Haptic::Medium);
				saved_menu(app, held.clone(), held_name.clone());
			}
		});
		let acts = vec![Act::new(tr!("phone.hosts.forget"), "close", move |app| {
			super::prefs::host::confirm_forget_saved(app, spec.clone(), name.clone());
		})];
		phone_swipe::actions(ui, parent, r.root, acts);
	}
	ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
		if phone_swipe::swallow(app) {
			return;
		}
		touch::haptic(app, Haptic::Light);
		let added = match &offer {
			Offer::Saved(h) => app.session.add_host(&h.spec.to_string()),
			Offer::Shared(o) => app.session.add_shared_host(o),
		};
		if let Err(error) = added {
			stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Error,
				&tr!("phone.hosts.could_not_connect"),
				&error,
			);
		}
		app.render();
	});
}

/// Saved host `spec`'s long-press menu, shown as `name`: Connect, Forget.
#[cfg(native)]
fn saved_menu(app: &mut Tern, spec: crate::daemon::remote::HostSpec, name: String) {
	let sheet = Spec::new(name.clone())
		.at(phone_sheet::Detent::Medium)
		.class("hp-menu");
	phone_sheet::open(app, sheet, move |app, parts| {
		let ui = &mut app.ui;
		let group = phone_sheet::group(ui, parts.page, &tr!("phone.hosts.host"));
		let address = spec.to_string();
		Row::new(tr!("phone.hosts.connect"))
			.icon(Icon::Plug)
			.key("connect")
			.on_click(move |app| {
				phone_sheet::close(app);
				if let Err(error) = app.session.add_host(&address) {
					stencil_kit::toast_level(
						&mut app.ui,
						stencil_kit::ToastLevel::Error,
						&tr!("phone.hosts.could_not_connect"),
						&error,
					);
				}
				app.render();
			})
			.mount(ui, group);
		let spec = spec.clone();
		Row::new(tr!("phone.hosts.forget_2"))
			.icon(Icon::Trash)
			.destructive()
			.key("forget")
			.on_click(move |app| {
				phone_sheet::close(app);
				super::prefs::host::confirm_forget_saved(app, spec.clone(), name.clone());
			})
			.mount(ui, group);
	});
}

/// Mounts host `item`'s row into `group`.
fn row(ui: &mut Ui<Tern>, group: NodeId, item: &Item) {
	let id = item.id;
	let wrap = phone_swipe::wrap(ui, group);
	let (sessions, tabs) = item.counts;
	let mut line = vec![item.place.clone()];
	if let Some(user) = &item.user {
		line.push(user.clone());
	}
	line.push(tr!("phone.hosts.session_count", count = sessions));
	line.push(tr!("phone.hosts.tab_count", count = tabs));
	let line = line.join(" · ");
	let r = ui!(ui, wrap =>
		<button class="hp-host tp-press" role="listitem" class:on={item.current}
			aria-current={if item.current { "true" } else { "false" }}
			aria-label={tr!(
				"phone.hosts.host_status",
				host = &item.name,
				status = &item.status.0,
				line = &line,
			)}>
			<span ref=av class="hp-av" aria-hidden="true">{hosts::initial(&item.name)}</span>
			<span class="hp-tx">
				<span class="hp-nm"><span class="hp-name">{item.name.clone()}</span><span ref=cur class="hp-cur">{tr!("phone.hosts.current")}</span></span>
				<span class="hp-line">{line}</span>
				<span class="hp-st" data-tone={item.status.1}>{item.status.0.clone()}</span>
			</span>
			<span class="hp-chev" aria-hidden="true"><i:chev-r/></span>
		</button>
	);
	ui.set_attr(r.cur, "hidden", !item.current);
	ui.style(r.av)
		.text(stencil_ui::css::Property::Background, &stencil_kit::avatar_background(&item.name));
	ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
		if !phone_swipe::swallow(app) {
			choose(app, id);
		}
	});
	ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		if ev.button == PointerButton::Secondary {
			ev.prevent();
			touch::haptic(app, Haptic::Medium);
			menu(app, id);
		}
	});
	if item.remote {
		let mut acts = Vec::new();
		if UPDATES {
			acts.push(Act::new(tr!("phone.hosts.update"), "park", move |app| update(app, id)));
		}
		if item.changed {
			acts.push(Act::new(tr!("phone.hosts.trust_key"), "park", move |app| {
				super::prefs::host::confirm_retrust(app, id);
			}));
		}
		acts.push(Act::new(tr!("phone.hosts.disconnect"), "park", move |app| disconnect(app, id)));
		acts.push(Act::new(tr!("phone.hosts.forget"), "close", move |app| forget(app, id)));
		phone_swipe::actions(ui, wrap, r.root, acts);
	}
}

/// Whether this build updates a remote host's Tern (the phone apps can't).
const UPDATES: bool = !cfg!(not(desktop));

/// Updates host `id`'s Tern.
fn update(app: &mut Tern, id: HostId) {
	app.hosts.pick = hosts::Pick::Update;
	hosts::pick(app, id);
}

/// Disconnects from host `id` and says so; it stays saved, with Connect. A
/// cloud machine's host asks first, since disconnecting releases the
/// machine.
fn disconnect(app: &mut Tern, id: HostId) {
	let Some(name) = app
		.session
		.host(id)
		.filter(|h| !h.is_local())
		.map(|h| h.name.clone())
	else {
		return;
	};
	#[cfg(desktop)]
	if let Some(machine) = super::cloud::machine_of(app, id).map(|m| m.sandbox.clone()) {
		super::ask::discard(app, id, machine, &name);
		return;
	}
	#[cfg(native)]
	app.session.detach_host(id);
	stencil_kit::toast(
		&mut app.ui,
		&tr!("phone.hosts.disconnected_from", name = &name),
		&tr!("phone.hosts.its_sessions_keep_running_there_settings_hosts_can"),
	);
	app.render();
}

/// Forgets host `id` once the user confirms: it disconnects and leaves the
/// saved hosts.
fn forget(app: &mut Tern, id: HostId) {
	super::prefs::host::confirm_forget(app, id);
}

/// Host `id`'s long-press menu: Open, Windows… (which of its windows the
/// phone shows), Update, Move up / down, Disconnect, Forget.
fn menu(app: &mut Tern, id: HostId) {
	let Some(host) = app.session.host(id) else {
		return;
	};
	let (name, remote) = (host.name.clone(), !host.is_local());
	let changed = host.changed_key.is_some();
	// A host showing every window here has no other one to switch to.
	#[cfg(native)]
	let windows = host.link.state == HostState::Connected
		&& !host
			.link
			.client()
			.is_some_and(crate::daemon::client::Client::shows_every);
	phone_sheet::open(
		app,
		Spec::new(name)
			.at(phone_sheet::Detent::Medium)
			.class("hp-menu"),
		move |app, parts| {
			let ui = &mut app.ui;
			let group = phone_sheet::group(ui, parts.page, &tr!("phone.hosts.host"));
			Row::new(tr!("phone.hosts.open"))
				.icon(Icon::Home)
				.on_click(move |app| {
					phone_sheet::close(app);
					choose(app, id);
				})
				.mount(ui, group);
			#[cfg(native)]
			if remote && windows {
				Row::new(tr!("phone.hosts.windows"))
					.icon(Icon::Monitor)
					.title(tr!("phone.hosts.show_another_of_its_windows"))
					.key("windows")
					.on_click(move |app| {
						phone_sheet::close(app);
						super::picker::open_host_windows(app, id);
					})
					.mount(ui, group);
			}
			if changed {
				Row::new(tr!("phone.hosts.trust_new_key"))
					.icon(Icon::Lock)
					.title(tr!("phone.hosts.it_presented_another_key_than_the_pinned_one"))
					.key("retrust")
					.on_click(move |app| {
						phone_sheet::close(app);
						super::prefs::host::confirm_retrust(app, id);
					})
					.mount(ui, group);
			}
			if remote && UPDATES {
				Row::new(tr!("phone.hosts.update_tern_there"))
					.icon(Icon::Download)
					.on_click(move |app| {
						phone_sheet::close(app);
						update(app, id);
					})
					.mount(ui, group);
			}
			if remote {
				let (up, down) =
					(app.session.can_move_host(id, true), app.session.can_move_host(id, false));
				let ui = &mut app.ui;
				Row::new(tr!("phone.hosts.move_up"))
					.icon(Icon::ArrowUp)
					.disabled(!up)
					.key("move-up")
					.on_click(move |app| super::prefs::host::move_host(app, id, true))
					.mount(ui, group);
				Row::new(tr!("phone.hosts.move_down"))
					.icon(Icon::ArrowDown)
					.disabled(!down)
					.key("move-down")
					.on_click(move |app| super::prefs::host::move_host(app, id, false))
					.mount(ui, group);
				let address = app
					.session
					.host(id)
					.map_or_default(|h| h.address().to_owned());
				let quiet = app.session.host_quiet(&address);
				let ui = &mut app.ui;
				Row::new(tr!("phone.hosts.notices"))
					.icon(Icon::Bell)
					.title(tr!("phone.hosts.say_when_it_can_t_be_reached_or"))
					.key("notices")
					.switch(!quiet, move |app, on| {
						app.session.set_host_quiet(&address, !on);
						app.render();
					})
					.mount(ui, group);
				Row::new(tr!("phone.hosts.disconnect"))
					.icon(Icon::Plug)
					.title(tr!("phone.hosts.it_stays_saved_its_tabs_keep_running_there"))
					.key("disconnect")
					.on_click(move |app| {
						phone_sheet::close(app);
						disconnect(app, id);
					})
					.mount(ui, group);
				Row::new(tr!("phone.hosts.forget_2"))
					.icon(Icon::Trash)
					.destructive()
					.key("forget")
					.on_click(move |app| {
						phone_sheet::close(app);
						forget(app, id);
					})
					.mount(ui, group);
			}
		},
	);
}

/// Opens host `id`'s Home: the window switches to it and the drawer shows
/// its sessions.
fn choose(app: &mut Tern, id: HostId) {
	close(app);
	if app.session.current_host() != id {
		touch::haptic(app, Haptic::Selection);
		app.hosts.pick = hosts::Pick::Switch;
		hosts::pick(app, id);
	}
	if !super::phone::hostless(app) || app.session.current_host() != crate::session::hosts::LOCAL {
		super::phone::open(app);
	}
}

/// The page's keys: Esc goes to the current host's Home.
fn key(app: &mut Tern, ev: &mut Event) {
	if ev.key == Some(Key::Escape) {
		ev.prevent();
		ev.stop();
		let id = app.session.current_host();
		choose(app, id);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Disconnect on a phone host row takes it out of the window and keeps it
	/// saved, for Settings › Hosts to connect again.
	#[test]
	#[cfg(native)]
	fn disconnecting_a_host_row_keeps_it_saved() {
		use crate::{daemon::remote, session::Session, settings};

		let dir = tempfile::tempdir().expect("a config directory");
		// SAFETY: nextest runs each test in a process of its own; nothing
		// else reads the environment here.
		unsafe { std::env::set_var(settings::CONFIG_DIR_ENV, dir.path()) };
		std::fs::write(dir.path().join("hosts"), "me@devbox\n").expect("a hosts file");
		let session = Session::new(settings::Settings::default(), dir.path().to_path_buf(), false);
		let mut app = Tern::new(session);
		let host = app.session.stage_host("me@devbox").expect("a host");
		app.render();

		disconnect(&mut app, host);
		assert!(app.session.host(host).is_none(), "it left the window");
		let saved: Vec<String> = remote::hosts().iter().map(|h| h.spec.to_string()).collect();
		assert_eq!(saved, ["me@devbox"], "it stays saved");
	}
}
