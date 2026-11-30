//! Computers and hosts on the phone (Settings › Computers and hosts).
//!
//! - **The list** ([`build`] without a host): Your computer (this machine, when
//!   it runs sessions), Remote hosts (a status dot, the identity or why it
//!   failed, Verify on a host whose key waits; a tap pushes its page, a long
//!   press opens Disconnect / Forget…), saved hosts not connected with Connect,
//!   the hosts your hosts' machines saved and share (From your hosts, with
//!   Connect), the Connection notices switch, the hosts in `~/.ssh/config` not
//!   set up with Set up, and a thumb-zone bar: Scan code and the white Add host
//!   pill (the phone's Add host sheet, [`crate::view::hosts`]).
//! - **A host's page** (`app.prefs.host`, the kit's subpage): its connection in
//!   a status card (the whole error, selectable, with Copy error), a
//!   reconnecting link's countdown to its next try, Retry now (both at the
//!   screen's foot), who you are there, who else is attached, New session on
//!   it, Switch host…, Update Tern when offered, its Notices switch (off: it
//!   stays quiet, `quiet_hosts`), and set apart Disconnect… and Forget… Both
//!   confirm in a small sheet saying exactly what they do; Forget also drops
//!   the host's pinned key and leaves an Undo toast that pins it again and
//!   re-adds the host under its name.
//!
//! Either rebuilds as the hosts change ([`sync`]): a link's state, its next
//! try, who acts there.

use stencil_kit::{MenuItem, prefs::section};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, PointerButton, TimerId, ui};
use web_time::Instant;

use super::{Page, Tern};
use crate::{
	session::hosts::{HostId, HostState},
	view::{
		hosts::{self as hostview, Pick},
		menus,
		phone_sheet::{self, Detent, Dismiss, Row, Spec},
		touch::{self, Haptic},
	},
};

/// What a host's row and page show, read from the session.
#[derive(PartialEq)]
struct Item {
	/// Its slot.
	id:       HostId,
	/// Its name.
	name:     String,
	/// `user@host:port`, empty for this machine.
	address:  String,
	/// Its connection.
	state:    HostState,
	/// When its reconnecting link tries next.
	retry_at: Option<Instant>,
	/// Who acts there (the identity chain), once connected.
	identity: Option<String>,
	/// This machine.
	local:    bool,
	/// The hosts its machine shares, as its daemon said them.
	shared:   Vec<crate::daemon::wire::SharedHost>,
	/// The new key it presented when refused for a changed key, if so.
	changed:  Option<String>,
}

impl Item {
	/// Host `id`'s, if it is in the window.
	fn of(app: &Tern, id: HostId) -> Option<Self> {
		let h = app.session.host(id)?;
		Some(Self {
			id,
			name: h.name.clone(),
			address: h.address().to_owned(),
			state: h.link.state.clone(),
			retry_at: h.link.retry_at,
			identity: h.link.identity.as_ref().map(ToString::to_string),
			local: h.is_local(),
			shared: h.shared().to_vec(),
			changed: h.changed_key.clone(),
		})
	}

	/// The line under its name: why it failed, what it waits on, else who
	/// acts there (or its address).
	fn line(&self) -> String {
		match &self.state {
			HostState::Failed(_) if self.changed.is_some() => {
				stencil_i18n::tr!("prefs.host.its_key_changed_check_it_before_trusting").into_owned()
			},
			HostState::Failed(error) | HostState::Reconnecting { error, .. } if !error.is_empty() => {
				sentence(error)
			},
			HostState::Verify(_) => {
				stencil_i18n::tr!("prefs.host.new_key_check_it_before_connecting").into_owned()
			},
			HostState::Connected => self
				.identity
				.clone()
				.unwrap_or_else(|| self.address.clone()),
			state => state.describe(),
		}
	}
}

/// `text` with its first letter capitalized (an error as a row's line).
fn sentence(text: &str) -> String {
	let mut chars = text.chars();
	chars
		.next()
		.map_or_default(|c| c.to_uppercase().chain(chars).collect())
}

/// The hosts as the phone's Hosts page last showed them
/// ([`super::Prefs::hosts_seen`]).
#[derive(PartialEq)]
pub(super) struct Seen(Vec<Item>);

/// Rebuilds the phone's Hosts page, or the host page over it, once what it
/// shows of the hosts changed (links come and go while it shows).
pub(super) fn sync(app: &mut Tern) {
	let k = &app.prefs.kit;
	let showing = crate::view::phone::on(app)
		&& super::is_open(app)
		&& !k.listing()
		&& k.query().is_empty()
		&& k.page() == Some(Page::Hosts);
	if !showing {
		app.prefs.hosts_seen = None;
		return;
	}
	let now = Seen(
		app.session
			.hosts()
			.iter()
			.filter_map(|h| Item::of(app, h.id))
			.collect(),
	);
	if app
		.prefs
		.hosts_seen
		.as_ref()
		.is_some_and(|seen| *seen != now)
	{
		stencil_kit::prefs::refresh(app);
	}
	app.prefs.hosts_seen = Some(now);
}

/// Builds the page: the list, or the host `app.prefs.host` names.
pub fn build(app: &mut Tern) {
	stop_countdown(app);
	match app.prefs.host.and_then(|id| Item::of(app, id)) {
		Some(item) => page(app, &item),
		None => list(app),
	}
}

// ------------------------------------------------------------------ the list

/// The list of computers and hosts, with the thumb-zone bar.
fn list(app: &mut Tern) {
	let items: Vec<Item> = app
		.session
		.hosts()
		.iter()
		.filter_map(|h| Item::of(app, h.id))
		.collect();
	let mut first = None;
	// iOS and Android only connect: no sessions of their own to list.
	if cfg!(hosts)
		&& let Some(local) = items.iter().find(|h| h.local)
	{
		let rows = section(app, &stencil_i18n::tr!("prefs.host.your_computer"));
		first = Some(rows);
		host_row(app, rows, local);
	}
	let rows = section(app, &stencil_i18n::tr!("prefs.host.remote_hosts"));
	let first = first.unwrap_or(rows);
	let mut any = false;
	for item in items.iter().filter(|h| !h.local) {
		host_row(app, rows, item);
		any = true;
	}
	#[cfg(native)]
	{
		any |= saved(app, rows);
	}
	if !any {
		let ui = &mut app.ui;
		ui!(ui, rows =>
			<div class="pf-row tn-hr-none">{stencil_i18n::tr!("prefs.host.no_remote_hosts_yet_add_one_by")}</div>
		);
	}
	#[cfg(native)]
	{
		shared(app);
		let rows = section(app, &stencil_i18n::tr!("prefs.host.notices"));
		let on = app.session.settings.host_notices;
		let ui = &mut app.ui;
		Row::new(stencil_i18n::tr!("prefs.host.connection_notices"))
			.icon(Icon::Bell)
			.title(stencil_i18n::tr!("prefs.host.say_when_a_remote_host_can_t"))
			.key("host-notices")
			.switch(on, |app, on| {
				app.session.settings.host_notices = on;
				app.session.save_settings();
				app.render();
			})
			.mount(ui, rows);
	}
	let ssh = hostview::ssh_suggestions(app);
	if !ssh.is_empty() {
		let rows = section(app, &stencil_i18n::tr!("prefs.host.in_your_ssh_config"));
		let ui = &mut app.ui;
		for alias in ssh {
			let picked = alias.clone();
			ui!(ui, rows =>
				<div class="pf-row tn-hr ssh">
					<i:terminal/>
					<span class="tn-hr-nm">{alias}</span>
					<button class="tn-hr-act tp-press tp-btn" on:click={move |app: &mut Tern, _| {
						hostview::open_setup(app, &picked);
					}}>{stencil_i18n::tr!("prefs.host.set_up")}</button>
				</div>
			);
		}
	}
	bar(app, first);
}

/// One host's row: dot, name (this machine's tag), its line, Verify or a
/// chevron. A tap pushes its page; a long press (the secondary button)
/// opens its menu.
fn host_row(app: &mut Tern, rows: NodeId, item: &Item) {
	let id = item.id;
	let line = item.line();
	let verify = matches!(item.state, HostState::Verify(_));
	let label = format!("{}, {}", item.name, item.state.describe());
	let ui = &mut app.ui;
	let r = ui!(ui, rows =>
		<div class="pf-row tn-hr" role="button" tabindex="0" aria-label={label}
			on:click={move |app: &mut Tern, _| super::push_host(app, id)}>
			<span ref=dot aria-hidden="true"/>
			<div class="tn-hr-who">
				<div ref=head class="tn-hr-t">
					<span class="tn-hr-nm">{item.name.clone()}</span>
				</div>
				<div ref=line class="tn-hr-s">{line}</div>
			</div>
		</div>
	);
	if item.local {
		ui!(ui, r.head => <span class="tn-hr-tag">{crate::session::hosts::this_machine_label()}</span>);
	}
	crate::view::hosts::set_dot(ui, r.dot, &item.state);
	if verify {
		ui!(ui, r.root =>
			<button class="tn-hr-verify tp-press tp-btn" on:click={move |app: &mut Tern, ev: &mut Event| {
				ev.stop();
				touch::haptic(app, Haptic::Light);
				hostview::open_verify(app, id);
			}}>{stencil_i18n::tr!("prefs.host.verify")}</button>
		);
	} else if item.changed.is_some() {
		ui!(ui, r.root =>
			<button class="tn-hr-verify tp-press tp-btn" on:click={move |app: &mut Tern, ev: &mut Event| {
				ev.stop();
				touch::haptic(app, Haptic::Light);
				confirm_retrust(app, id);
			}}>{stencil_i18n::tr!("prefs.host.trust_new_key")}</button>
		);
	} else {
		ui!(ui, r.root => <span class="tn-hr-chev" aria-hidden="true"><i:chev-r/></span>);
	}
	if !item.local {
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.prevent();
			ev.stop();
			touch::haptic(app, Haptic::Medium);
			host_menu(app, id, ev.x, ev.y);
		});
	}
}

/// A remote host's long-press menu: Disconnect… and Forget… (the host
/// page's twins).
fn host_menu(app: &mut Tern, id: HostId, x: f32, y: f32) {
	let Some((name, changed)) = app
		.session
		.host(id)
		.map(|h| (h.name.clone(), h.changed_key.is_some()))
	else {
		return;
	};
	let mut items = Vec::new();
	if changed {
		items.push(
			MenuItem::new(stencil_i18n::tr!("prefs.host.trust_new_key"))
				.lead(Icon::Lock)
				.on_click(move |app: &mut Tern| confirm_retrust(app, id)),
		);
	}
	items.extend([
		MenuItem::new(stencil_i18n::tr!("prefs.host.move_up"))
			.lead(Icon::ArrowUp)
			.disabled(!app.session.can_move_host(id, true))
			.on_click(move |app: &mut Tern| move_host(app, id, true)),
		MenuItem::new(stencil_i18n::tr!("prefs.host.move_down"))
			.lead(Icon::ArrowDown)
			.disabled(!app.session.can_move_host(id, false))
			.on_click(move |app: &mut Tern| move_host(app, id, false)),
		MenuItem::new(stencil_i18n::tr!("prefs.host.disconnect_2"))
			.lead(Icon::Plug)
			.on_click(move |app: &mut Tern| confirm_disconnect(app, id)),
		MenuItem::new(stencil_i18n::tr!(
			"prefs.host.forget_name_ellipsis",
			name = stencil_i18n::Arg::display(&(name))
		))
		.lead(Icon::Trash)
		.on_click(move |app: &mut Tern| confirm_forget(app, id)),
	]);
	menus::open_at(app, x, y, items);
}

/// Saved hosts not in the window now, each with Connect; whether any.
#[cfg(native)]
fn saved(app: &mut Tern, rows: NodeId) -> bool {
	if app.session.is_ephemeral() {
		return false;
	}
	let shown: Vec<String> = app
		.session
		.hosts()
		.iter()
		.map(|h| h.address().to_owned())
		.collect();
	let mut any = false;
	for crate::daemon::remote::SavedHost { spec, name } in crate::daemon::remote::hosts() {
		let address = spec.to_string();
		if shown.contains(&address) {
			continue;
		}
		any = true;
		let name = name.unwrap_or_else(|| spec.name());
		let label = name.clone();
		let ui = &mut app.ui;
		let r = ui!(ui, rows =>
			<div class="pf-row tn-hr off">
				<span class="tn-hdot" aria-hidden="true"/>
				<div class="tn-hr-who">
					<div class="tn-hr-t"><span class="tn-hr-nm">{name}</span></div>
					<div class="tn-hr-s">{address.clone()}</div>
				</div>
				<button class="tn-hr-act tp-press tp-btn" on:click={move |app: &mut Tern, _| {
					if let Err(error) = app.session.add_host(&address) {
						stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Error, &stencil_i18n::tr!("prefs.host.could_not_connect"), &error);
					}
					app.render();
				}}>{stencil_i18n::tr!("prefs.host.connect")}</button>
			</div>
		);
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.prevent();
			ev.stop();
			touch::haptic(app, Haptic::Medium);
			let (spec, name) = (spec.clone(), label.clone());
			let items = vec![
				MenuItem::new(stencil_i18n::tr!(
					"prefs.host.forget_name_ellipsis",
					name = stencil_i18n::Arg::display(&(name))
				))
				.lead(Icon::Trash)
				.on_click(move |app: &mut Tern| {
					confirm_forget_saved(app, spec.clone(), name.clone());
				}),
			];
			menus::open_at(app, ev.x, ev.y, items);
		});
	}
	any
}

/// The hosts your hosts' machines saved and share, not saved here, each
/// with Connect ([`crate::session::Session::shared_hosts`]); nothing when
/// there are none.
#[cfg(native)]
fn shared(app: &mut Tern) {
	let offered = app.session.shared_hosts();
	if offered.is_empty() {
		return;
	}
	let rows = section(app, &stencil_i18n::tr!("prefs.host.from_your_hosts"));
	for offer in offered {
		let from = app
			.session
			.host(offer.from)
			.map_or_default(|h| h.name.clone());
		let (name, line) = (offer.name.clone(), format!("Saved on {from} · {}", offer.address));
		let ui = &mut app.ui;
		ui!(ui, rows =>
			<div class="pf-row tn-hr off">
				<span class="tn-hdot" aria-hidden="true"/>
				<div class="tn-hr-who">
					<div class="tn-hr-t"><span class="tn-hr-nm">{name}</span></div>
					<div class="tn-hr-s">{line}</div>
				</div>
				<button class="tn-hr-act tp-press tp-btn" on:click={move |app: &mut Tern, _| {
					if let Err(error) = app.session.add_shared_host(&offer) {
						stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Error, &stencil_i18n::tr!("prefs.host.could_not_connect"), &error);
					}
					app.render();
				}}>{stencil_i18n::tr!("prefs.host.connect")}</button>
			</div>
		);
	}
}

/// The thumb-zone bar after the page's sections (`first` is one's rows),
/// at the screen's foot: Scan code (as Settings' Pair a computer, the
/// scanner says so where there is no camera; none in a browser tab) and the
/// white Add host pill.
fn bar(app: &mut Tern, first: NodeId) {
	let ui = &mut app.ui;
	let Some(page) = ui.parent(first).and_then(|sec| ui.parent(sec)) else {
		return;
	};
	let r = ui!(ui, page =>
		<div class="tn-hl-bar">
			<button ref=scan class="tn-hs-pill tp-press" on:click={|app: &mut Tern, _| scan(app)}><i:scan-qr/>{stencil_i18n::tr!("prefs.host.scan_code")}</button>
			<button class="ps-primary tp-press" on:click={|app: &mut Tern, _| hostview::open_dialog(app, "")}><i:plus/>{stencil_i18n::tr!("prefs.host.add_host")}</button>
		</div>
	);
	ui.set_attr(r.scan, "hidden", cfg!(wasm));
}

/// Scan code: the scanner, which pairs with the computer whose code it
/// reads.
#[cfg_attr(
	wasm,
	expect(
		clippy::needless_pass_by_ref_mut,
		clippy::missing_const_for_fn,
		reason = "an action's signature; native opens the scanner"
	)
)]
fn scan(app: &mut Tern) {
	#[cfg(native)]
	crate::view::scan::open(app);
	#[cfg(wasm)]
	let _ = app;
}

// ------------------------------------------------------------------ a host's
// page

/// Host `item`'s page.
fn page(app: &mut Tern, item: &Item) {
	let id = item.id;
	let card = status(app, item);
	if let Some(identity) = &item.identity {
		let rows = section(app, &stencil_i18n::tr!("prefs.host.signed_in_as"));
		let ui = &mut app.ui;
		ui!(ui, rows => <div class="pf-row tn-hp-who">{identity.clone()}</div>);
	}
	let here = hostview::attached_here(app, id);
	if !here.is_empty() {
		let rows = section(app, &stencil_i18n::tr!("prefs.host.also_attached_here"));
		let ui = &mut app.ui;
		for (name, chain, since) in here {
			let initial = name
				.chars()
				.next()
				.map_or_default(|c| c.to_uppercase().collect::<String>());
			ui!(ui, rows =>
				<div class="pf-row tn-hp-peer">
					<span class="tn-hp-av" aria-hidden="true">{initial}</span>
					<div class="tn-hr-who">
						<div class="tn-hr-t"><span class="tn-hr-nm">{name}</span></div>
						<div class="tn-hr-s">{chain}</div>
					</div>
					<span class="tn-hp-since">{since}</span>
				</div>
			);
		}
	}
	let rows = section(app, &item.name);
	let connected = item.state == HostState::Connected;
	let ui = &mut app.ui;
	Row::new(stencil_i18n::tr!(
		"prefs.host.new_session_on_name",
		name = stencil_i18n::Arg::display(&(item.name))
	))
	.icon(Icon::Plus)
	.tall()
	.disabled(!connected)
	.on_click(move |app| {
		app.session.new_space_on(id, None);
		super::close(app);
		app.render();
	})
	.mount(ui, rows);
	Row::new(stencil_i18n::tr!("prefs.host.switch_host"))
		.icon(Icon::Swap)
		.tall()
		.chevron()
		.on_click(|app| {
			super::close(app);
			hostview::open_pick(app, Pick::Switch);
		})
		.mount(ui, rows);
	#[cfg(desktop)]
	if hostview::update::offered(app, id).is_some() {
		let ui = &mut app.ui;
		Row::new(stencil_i18n::tr!("prefs.host.update_tern"))
			.icon(Icon::Download)
			.tall()
			.on_click(move |app| hostview::update::start(app, id))
			.mount(ui, rows);
	}
	if !item.local {
		let rows = section(app, "");
		let (up, down) = (app.session.can_move_host(id, true), app.session.can_move_host(id, false));
		let ui = &mut app.ui;
		Row::new(stencil_i18n::tr!("prefs.host.move_up"))
			.icon(Icon::ArrowUp)
			.disabled(!up)
			.key("move-up")
			.on_click(move |app| move_host(app, id, true))
			.mount(ui, rows);
		Row::new(stencil_i18n::tr!("prefs.host.move_down"))
			.icon(Icon::ArrowDown)
			.disabled(!down)
			.key("move-down")
			.on_click(move |app| move_host(app, id, false))
			.mount(ui, rows);
		let address = item.address.clone();
		Row::new(stencil_i18n::tr!("prefs.host.notices"))
			.icon(Icon::Bell)
			.title(format!(
				"Say when {} can't be reached or its connection drops; off, only its status shows it",
				item.name
			))
			.key("notices")
			.switch(!app.session.host_quiet(&item.address), move |app, on| {
				app.session.set_host_quiet(&address, !on);
				app.render();
			})
			.mount(ui, rows);
		if item.changed.is_some() {
			Row::new(stencil_i18n::tr!("prefs.host.trust_new_key"))
				.icon(Icon::Lock)
				.tall()
				.key("retrust")
				.on_click(move |app| confirm_retrust(app, id))
				.mount(ui, rows);
		}
		Row::new(stencil_i18n::tr!("prefs.host.disconnect_2"))
			.icon(Icon::Plug)
			.tall()
			.key("disconnect")
			.on_click(move |app| confirm_disconnect(app, id))
			.mount(ui, rows);
		Row::new(stencil_i18n::tr!(
			"prefs.host.forget_name",
			name = stencil_i18n::Arg::display(&(item.name))
		))
		.icon(Icon::Trash)
		.tall()
		.destructive()
		.key("forget")
		.on_click(move |app| confirm_forget(app, id))
		.mount(ui, rows);
	}
	if item.state.retryable() {
		let ui = &mut app.ui;
		let Some(page) = ui.parent(card).and_then(|sec| ui.parent(sec)) else {
			return;
		};
		ui!(ui, page =>
			<div class="tn-hl-bar">
				<button class="ps-primary tp-press" data-key="retry" on:click={move |app: &mut Tern, _| {
					touch::haptic(app, Haptic::Light);
					#[cfg(native)]
					app.session.retry_host(id);
					app.render();
				}}><i:refresh/>{stencil_i18n::tr!("prefs.host.retry_now")}</button>
			</div>
		);
	}
}

/// The status card: dot, the connection in words, the whole error
/// (selectable) with Copy error, and what it is doing about it; returns its
/// section's rows.
fn status(app: &mut Tern, item: &Item) -> NodeId {
	let (title, error, meta) = match &item.state {
		HostState::Connected => (
			stencil_i18n::tr!("prefs.host.connected"),
			None,
			Some(if item.local {
				crate::session::hosts::this_machine_label().into_owned()
			} else {
				item.address.clone()
			}),
		),
		HostState::Connecting | HostState::Resuming => {
			(stencil_i18n::tr!("prefs.host.connecting"), None, None)
		},
		HostState::Stalled => {
			(stencil_i18n::tr!("prefs.host.connected"), None, Some(item.state.describe()))
		},
		HostState::Verify(_) => {
			(stencil_i18n::tr!("prefs.host.waiting_for_you"), None, Some(item.state.describe()))
		},
		HostState::Reconnecting { error, .. } => (
			stencil_i18n::tr!("prefs.host.reconnecting"),
			(!error.is_empty()).then(|| error.clone()),
			Some(String::new()),
		),
		HostState::Failed(error) => (
			stencil_i18n::tr!("prefs.host.disconnected"),
			Some(error.clone()),
			Some(
				stencil_i18n::tr!("prefs.host.tern_stopped_retrying_retry_now_tries_again")
					.into_owned(),
			),
		),
	};
	let rows = section(app, &stencil_i18n::tr!("prefs.host.connection"));
	let ui = &mut app.ui;
	let r = ui!(ui, rows =>
		<div class="pf-row tn-hp-card">
			<div class="tn-hp-st"><span ref=dot aria-hidden="true"/><span class="tn-hp-stt">{title}</span></div>
		</div>
	);
	crate::view::hosts::set_dot(ui, r.dot, &item.state);
	if let Some(error) = &error {
		ui!(ui, r.root => <div class="tn-hp-err">{error.clone()}</div>);
	}
	if let Some(meta) = meta {
		let m =
			ui!(ui, r.root => <div class="tn-hp-meta"><i:clock/><span ref=text>{meta}</span></div>);
		if let HostState::Reconnecting { attempt, .. } = item.state {
			ui.add_class(m.text, "tn-hp-retry");
			start_countdown(app, m.text, attempt, item.retry_at);
		}
	}
	let ui = &mut app.ui;
	if let Some(error) = error {
		ui!(ui, rows =>
			<button class="pf-row tn-hp-copy" on:click={move |app: &mut Tern, _| {
				app.ui.copy(error.clone());
				stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Info, &stencil_i18n::tr!("prefs.host.copied"), "");
			}}><i:copy/>{stencil_i18n::tr!("prefs.host.copy_error")}</button>
		);
	}
	rows
}

// ------------------------------------------------------------------ the
// countdown

/// A host page's countdown to its reconnecting link's next try
/// ([`super::Prefs::countdown`]).
#[derive(Default)]
pub(super) struct Countdown {
	/// The status card's line it rewrites (`.tn-hp-retry`).
	text:    Option<NodeId>,
	/// The attempt the link reported.
	attempt: u32,
	/// When the next try starts, on the window's clock (ms); `None`: one
	/// is under way.
	due:     Option<f64>,
	/// Its next tick.
	timer:   Option<TimerId>,
}

/// What the countdown says with `left` ms to the next try (none or not
/// more: under way) of a link at attempt `attempt`: "Retrying in 12s · try
/// 2", the seconds rounded up.
fn retrying(attempt: u32, left: Option<f64>) -> String {
	match left.filter(|&ms| ms > 0.0) {
		Some(ms) => format!("Retrying in {}s · try {attempt}", (ms / 1000.0).ceil()),
		None => format!("Retrying now · try {attempt}"),
	}
}

/// Counts down on `text` to the next try at `retry_at` of a link at
/// attempt `attempt`, on the window's clock (which a headless window
/// advances itself).
fn start_countdown(app: &mut Tern, text: NodeId, attempt: u32, retry_at: Option<Instant>) {
	stop_countdown(app);
	let now = app.ui.now;
	let due = retry_at.map(|at| {
		let left = at.saturating_duration_since(Instant::now());
		now + left.as_secs_f64() * 1000.0
	});
	app.prefs.countdown = Countdown { text: Some(text), attempt, due, timer: None };
	tick(app);
}

/// Stops the countdown (the page rebuilds or goes).
fn stop_countdown(app: &mut Tern) {
	if let Some(timer) = std::mem::take(&mut app.prefs.countdown).timer {
		app.ui.cancel_timer(timer);
	}
}

/// Shows the seconds left, and again when the whole seconds change, until
/// the try starts; stops once the line is gone.
fn tick(app: &mut Tern) {
	let c = &mut app.prefs.countdown;
	c.timer = None;
	let Some(text) = c.text else {
		return;
	};
	let (attempt, due) = (c.attempt, c.due);
	let live = app
		.ui
		.query_all(".tn-hp-retry")
		.unwrap_or_default()
		.contains(&text);
	if !live {
		app.prefs.countdown = Countdown::default();
		return;
	}
	let left = due.map(|due| due - app.ui.now);
	app.ui.set_text(text, &retrying(attempt, left));
	let Some(left) = left.filter(|&ms| ms > 0.0) else {
		return;
	};
	let next = match left % 1000.0 {
		ms if ms > 0.0 => ms,
		_ => 1000.0,
	};
	app.prefs.countdown.timer = Some(app.ui.after(next, tick));
}

// ------------------------------------------------------------------
// confirmations

/// A small sheet confirming a destructive action titled `title`, saying
/// exactly what it does (`sentence`): Cancel (bold) leads, `action` is the
/// one row. A warning tap as it rises; a rigid one on confirming.
fn confirm(
	app: &mut Tern,
	title: &str,
	sentence: &str,
	action: String,
	f: impl Fn(&mut Tern) + 'static,
) {
	touch::haptic(app, Haptic::Warning);
	let spec = Spec::new(title)
		.sub(sentence)
		.dismiss(Dismiss::Cancel)
		.at(Detent::Medium)
		.class("tn-hc");
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		let group = phone_sheet::group(ui, parts.page, &action);
		Row::new(action)
			.destructive()
			.key("confirm")
			.on_click(move |app| {
				touch::haptic(app, Haptic::Rigid);
				phone_sheet::close(app);
				f(app);
			})
			.mount(ui, group);
	});
}

/// The number of tabs host `id`'s sessions have open on this phone.
fn tabs_of(app: &Tern, id: HostId) -> usize {
	let spaces: Vec<u64> = app.session.host_spaces(id).iter().map(|s| s.id).collect();
	app.session
		.tabs
		.iter()
		.filter(|t| spaces.contains(&t.space))
		.count()
}

/// Disconnect…: confirms, then detaches host `id` (it stays saved, with
/// Connect) and goes back to the list.
fn confirm_disconnect(app: &mut Tern, id: HostId) {
	let Some(name) = app.session.host(id).map(|h| h.name.clone()) else {
		return;
	};
	let tabs = tabs_of(app, id);
	confirm(
		app,
		&stencil_i18n::tr!(
			"prefs.host.disconnect_from_name_question",
			name = stencil_i18n::Arg::display(&(name))
		),
		&stencil_i18n::tr!("prefs.host.disconnect_description", tabs = tabs, name = name.as_str()),
		stencil_i18n::tr!("prefs.host.disconnect").into_owned(),
		move |app| {
			#[cfg(native)]
			app.session.detach_host(id);
			app.prefs.host = None;
			app.render();
		},
	);
}

/// Moves host `id` one place up (`up`) or down in every host list.
pub fn move_host(app: &mut Tern, id: HostId, up: bool) {
	#[cfg(native)]
	app.session.move_host(id, up);
	#[cfg(wasm)]
	let _ = (id, up);
	touch::haptic(app, Haptic::Selection);
	app.render();
}

/// Trust new key…: shows the key host `id` presented instead of its pinned
/// one, and once confirmed pins it and connects again.
pub fn confirm_retrust(app: &mut Tern, id: HostId) {
	let Some((name, key)) = app
		.session
		.host(id)
		.and_then(|h| Some((h.name.clone(), h.changed_key.clone()?)))
	else {
		return;
	};
	confirm(
		app,
		&stencil_i18n::tr!(
			"prefs.host.trust_name_s_new_key_question",
			name = stencil_i18n::Arg::display(&(name))
		),
		&stencil_i18n::tr!(
			"prefs.host.name_presented_another_key_than_the_one",
			name = stencil_i18n::Arg::display(&name),
			key = stencil_i18n::Arg::display(&key)
		),
		stencil_i18n::tr!("prefs.host.trust_and_connect").into_owned(),
		move |app| {
			#[cfg(native)]
			app.session.retrust_host(id);
			app.render();
		},
	);
}

/// Forget… on saved host `spec`, not in the window, shown as `name`:
/// confirms, then removes it and its pinned keys, offering Undo.
#[cfg(native)]
pub fn confirm_forget_saved(app: &mut Tern, spec: crate::daemon::remote::HostSpec, name: String) {
	confirm(
		app,
		&format!("Forget {name}?"),
		&stencil_i18n::tr!(
			"prefs.host.removes_name_and_its_pinned_host_key",
			name = stencil_i18n::Arg::display(&name)
		),
		stencil_i18n::tr!(
			"prefs.host.forget_name_action",
			name = stencil_i18n::Arg::display(&(name))
		),
		move |app| hostview::forget_now(app, &spec, &name),
	);
}

/// Forget…: confirms its exact scope, then removes host `id` and its
/// pinned key, goes back to the list and offers Undo.
pub fn confirm_forget(app: &mut Tern, id: HostId) {
	let Some(name) = app.session.host(id).map(|h| h.name.clone()) else {
		return;
	};
	let sessions = app.session.host_spaces(id).len();
	confirm(
		app,
		&stencil_i18n::tr!(
			"prefs.host.forget_name_question",
			name = stencil_i18n::Arg::display(&(name))
		),
		&stencil_i18n::tr!(
			"prefs.host.forget_connected_host_description_plural",
			sessions = sessions,
			name = name.as_str()
		),
		stencil_i18n::tr!(
			"prefs.host.forget_name_action",
			name = stencil_i18n::Arg::display(&(name))
		),
		move |app| forget(app, id),
	);
}

/// Forgets host `id`: disconnects and un-saves it, un-pins its key(s), and
/// leaves an Undo toast that pins them again and re-adds it under its name.
fn forget(app: &mut Tern, id: HostId) {
	let Some(item) = Item::of(app, id) else {
		return;
	};
	#[cfg(native)]
	let pins = unpin(app, &item);
	#[cfg(native)]
	app.session.disconnect_host(id);
	app.prefs.host = None;
	touch::haptic(app, Haptic::Success);
	app.render();
	#[cfg(native)]
	let address = item.address;
	let name = item.name;
	phone_sheet::undo_toast(
		app,
		&stencil_i18n::tr!("prefs.host.forgot_name", name = stencil_i18n::Arg::display(&(name))),
		move |app| {
			#[cfg(native)]
			if let Some(known) = known(app) {
				for (authority, fingerprint) in &pins {
					if let Err(error) = known.trust(authority, fingerprint) {
						tracing::warn!(error = %error, "cannot pin host key again");
					}
				}
			}
			#[cfg(native)]
			match app.session.add_host(&address) {
				Ok(id) => app.session.rename_host(id, &name),
				Err(error) => stencil_kit::toast_level(
					&mut app.ui,
					stencil_kit::ToastLevel::Error,
					&stencil_i18n::tr!(
						"prefs.host.could_not_add_name_again",
						name = stencil_i18n::Arg::display(&(name))
					),
					&error,
				),
			}
			app.render();
		},
	);
}

/// The pinned host keys, where Tern keeps them: the automation's fixture,
/// else Tern's `known_hosts` (none for headless runs).
#[cfg(native)]
fn known(app: &Tern) -> Option<stencil_net::pins::KnownHosts> {
	app.prefs
		.known
		.clone()
		.or_else(|| {
			(!app.session.is_ephemeral())
				.then(crate::daemon::remote::known_hosts_path)
				.flatten()
		})
		.map(stencil_net::pins::KnownHosts::at)
}

/// Un-pins `item`'s keys (those pinned for its host name or its address's
/// host, any port); the pins removed, as `(authority, fingerprint)`.
#[cfg(native)]
fn unpin(app: &mut Tern, item: &Item) -> Vec<(String, String)> {
	let Some(known) = known(app) else {
		return Vec::new();
	};
	let host = item
		.address
		.rsplit_once('@')
		.map_or(item.address.as_str(), |(_, host)| host);
	let host = host.rsplit_once(':').map_or(host, |(host, _)| host);
	let pins = hostview::pins_of(&known, &[host, item.name.as_str()]);
	for (authority, _) in &pins {
		if let Err(error) = known.forget(authority) {
			stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Error,
				&stencil_i18n::tr!("prefs.host.could_not_forget_the_key"),
				&error.to_string(),
			);
		}
	}
	pins
}
