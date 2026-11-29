//! A lost connection on the phone shell ([`super::phone`]): what the pane in
//! sight says while its host's link is down, and the screen a relaunch
//! shows while the host it showed last comes back.
//!
//! While the focused pane's remote host is stalled or reconnecting:
//! - **The pane dims** (`#panel.lk-lost`) and keeps what it showed; the top bar
//!   and Back still work.
//! - **The title's second line says so** (`.ph-link` in the top bar's line
//!   under the title): "reconnecting · 4s", counting up, over a warn hairline
//!   under the bar that fills while it connects.
//! - **A pill under the top bar** (`.lk-pill`) names the host and the try, and
//!   offers Retry, which goes busy in place.
//! - **Typing is held and counted** ([`crate::session::Session::held_keys`]): a
//!   chip over the key row says how many keys wait for the host; a press offers
//!   Send when back (what happens anyway) or Drop.
//!
//! Once the host failed, or [`FAIL_MS`] passed without it, a **failure
//! banner** borrows the top bar in the pill's place and stays (an error
//! haptic once): the host, the tool's own reason, Details (the host's page)
//! and Retry. A swipe up hides it; the title's line, now red ("devbox ·
//! offline"), stays its twin. When the link is back everything goes: the
//! held keys type out, and a retry that brought it back plays a success
//! haptic.
//!
//! **Reconnecting at launch** ([`mount_cold`], [`cold_host`]): the phone's
//! welcome, while the host it showed last is on its way back (or failed to
//! come back), shows that host instead of how to connect a computer: its
//! mark in a ring, what Tern is doing, the host's address, state and who
//! you are there, then Switch host… and Retry now in the thumb zone.

use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, NodeId, PointerButton, TimerId, css::Property as P, ui};

use super::{
	Tern,
	commands::Command,
	hosts, menus, phone,
	touch::{self, Haptic},
};
use crate::session::{
	Session,
	hosts::{Host, HostId, HostState},
};

/// How long a link may stay lost before it reads as failed (ms).
pub const FAIL_MS: f64 = 30_000.0;
/// How often the elapsed time ticks while a link is lost (ms).
const TICK_MS: f64 = 1_000.0;
/// How long Retry stays busy at least, and at most without news (ms).
const BUSY_MS: (f64, f64) = (400.0, 2_400.0);
/// How far up a press drags the failure banner before it hides (px).
const HIDE: f32 = 28.0;

/// The phone's word on a lost connection (a field of the app).
#[derive(Debug, Default)]
pub struct Link {
	/// The mounted parts.
	nodes:   Nodes,
	/// The host whose link is lost in sight, and when (document ms) it was
	/// first seen lost.
	since:   Option<(HostId, f64)>,
	/// What shows.
	shown:   Option<Shown>,
	/// The tick while a link is lost.
	tick:    Option<TimerId>,
	/// Retry was pressed (document ms) and the link is not back yet.
	retried: Option<f64>,
	/// The failure banner was swiped away for this failure.
	hid:     bool,
	/// A press on the failure banner: where it started.
	press:   Option<f32>,
	/// The welcome's reconnecting card last showed this.
	cold:    Option<Cold>,
}

/// The mounted parts.
#[derive(Clone, Copy, Debug, Default)]
struct Nodes {
	/// `.lk-pill`, under the top bar.
	pill:    NodeId,
	/// Its words.
	say:     NodeId,
	/// Its try and time.
	meta:    NodeId,
	/// Its Retry.
	retry:   NodeId,
	/// Its Retry's words.
	retry_l: NodeId,
	/// `.lk-fail`, the failure banner.
	fail:    NodeId,
	/// Its host.
	host:    NodeId,
	/// How long ago.
	ago:     NodeId,
	/// The reason.
	why:     NodeId,
	/// Its Retry.
	again:   NodeId,
	/// Its Retry's words.
	again_l: NodeId,
	/// `.lk-keys`, the held keys' chip.
	keys:    NodeId,
	/// Its words.
	count:   NodeId,
	/// `.ph-link` in the title's line (none before the shell mounted).
	line:    Option<NodeId>,
	/// Its words.
	word:    NodeId,
	/// The time.
	time:    NodeId,
	/// `.lk-fill`, the hairline under the top bar.
	fill:    Option<NodeId>,
	/// The welcome's reconnecting card's parts.
	cold:    ColdNodes,
}

/// What the lost link shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown {
	/// The host.
	host:    HostId,
	/// Its name.
	name:    String,
	/// The pane in sight.
	pane:    u64,
	/// Why it failed, once it did (or waited too long).
	failed:  Option<String>,
	/// The try under way.
	attempt: Option<u32>,
	/// Keys held for the pane.
	held:    u32,
	/// Seconds lost.
	secs:    u64,
	/// Retry is busy.
	busy:    bool,
	/// The failure banner was swiped away.
	hid:     bool,
}

/// Mounts the pill, the failure banner and the held keys' chip into the
/// phone's window card, and the title's line and the hairline into its top
/// bar.
pub fn mount(app: &mut Tern) {
	// In the phone's window card, which slides aside for the drawer.
	let body = first(app, "#tn-ph-win").unwrap_or_else(|| app.ui.body());
	let ui = &mut app.ui;
	let p = ui!(ui, body =>
		<div class="lk-pill" role="status" hidden>
			<span class="lk-ring" aria-hidden="true"/>
			<span class="lk-tx">
				<span ref=say class="lk-say"/>
				<span ref=meta class="lk-meta"/>
			</span>
			<button ref=retry class="lk-retry tp-press tp-btn" type="button"
				on:click={|app: &mut Tern, _| retry(app)}>
				<span class="lk-busy" aria-hidden="true"/><span ref=retry_l class="lk-rl">{tr!("stage.link.retry")}</span>
			</button>
		</div>
	);
	let f = ui!(ui, body =>
		<div class="lk-fail" role="alert" hidden on:pointerdown={fail_down}
			on:pointermove={fail_move} on:pointerup={fail_up} on:pointercancel={fail_cancel}>
			<div class="lk-fail-row">
				<span class="lk-fail-ic" aria-hidden="true"><i:server/><span class="lk-fail-k"><i:warn/></span></span>
				<div class="lk-fail-tx">
					<div class="lk-fail-hd">
						<span ref=host class="lk-fail-t"/>
						<span class="lk-fail-s">{tr!("stage.link.disconnected")}</span>
						<span ref=ago class="lk-fail-ago"/>
					</div>
					<div ref=why class="lk-fail-b"/>
				</div>
			</div>
			<div class="lk-fail-acts">
				<button class="lk-q tp-press tp-btn" type="button"
					on:click={|app: &mut Tern, _| details(app)}>{tr!("stage.link.details")}</button>
				<button ref=again class="lk-p tp-press tp-btn" type="button"
					on:click={|app: &mut Tern, _| retry(app)}>
					<span class="lk-busy" aria-hidden="true"/><span ref=again_l class="lk-rl">{tr!("stage.link.retry")}</span>
				</button>
			</div>
		</div>
	);
	let k = ui!(ui, body =>
		<button class="lk-keys tp-press" type="button" hidden aria-haspopup="menu"
			on:click={keys_menu}>
			<i:pause/><span ref=count class="lk-keys-t"/>
		</button>
	);
	// The welcome's card came with the phone shell, before.
	let cold = app.phone_ui.link.nodes.cold;
	app.phone_ui.link.nodes = Nodes {
		pill: p.root,
		say: p.say,
		meta: p.meta,
		retry: p.retry,
		retry_l: p.retry_l,
		fail: f.root,
		host: f.host,
		ago: f.ago,
		why: f.why,
		again: f.again,
		again_l: f.again_l,
		keys: k.root,
		count: k.count,
		line: None,
		word: NodeId::default(),
		time: NodeId::default(),
		fill: None,
		cold,
	};
	mount_top(app);
}

/// The first of `selector`'s matches.
fn first(app: &Tern, selector: &str) -> Option<NodeId> {
	app.ui.query_all(selector).ok()?.first().copied()
}

/// Mounts the title's line and the hairline into the phone's top bar.
fn mount_top(app: &mut Tern) {
	let (Some(sub), Some(top)) = (first(app, "#tn-ph-top .ph-sub"), first(app, "#tn-ph-top")) else {
		return;
	};
	let ui = &mut app.ui;
	let l = ui!(ui, sub =>
		<span class="ph-link" aria-live="polite">
			<span ref=word class="ph-lw"/><span class="ph-ld" aria-hidden="true">" · "</span><span ref=time class="ph-lt"/>
		</span>
	);
	let fill = ui!(ui, top => <span class="lk-fill" aria-hidden="true"/>).root;
	let n = &mut app.phone_ui.link.nodes;
	n.line = Some(l.root);
	n.word = l.word;
	n.time = l.time;
	n.fill = Some(fill);
}

/// The host of the pane in sight on the phone, when its link is lost: the
/// host and the pane.
fn lost(app: &Tern) -> Option<(&Host, u64)> {
	if !phone::on(app) {
		return None;
	}
	let s = &app.session;
	let pane = s.focus_id()?;
	let host = s.remote_host_of(pane)?;
	host.link.state.retryable().then_some((host, pane))
}

/// Brings the lost link's word up to date (each render, and each second
/// while a link is lost).
pub fn sync(app: &mut Tern) {
	sync_cold(app);
	let now = app.ui.now;
	let found = lost(app).map(|(h, pane)| (h.id, h.name.clone(), h.link.state.clone(), pane));
	let Some((host, name, state, pane)) = found else {
		if app.phone_ui.link.since.take().is_some() {
			// Back: a retry that brought it back says so.
			if app.phone_ui.link.retried.take().is_some() && phone::on(app) {
				touch::haptic(app, Haptic::Success);
			}
			app.phone_ui.link.hid = false;
		}
		if let Some(t) = app.phone_ui.link.tick.take() {
			app.ui.cancel_timer(t);
		}
		show(app, None);
		return;
	};
	let since = match app.phone_ui.link.since {
		Some((h, at)) if h == host => at,
		_ => {
			app.phone_ui.link.since = Some((host, now));
			app.phone_ui.link.hid = false;
			now
		},
	};
	let lost_ms = (now - since).max(0.0);
	let failed = match &state {
		HostState::Failed(error) => Some(error.clone()),
		HostState::Reconnecting { error, .. } if lost_ms >= FAIL_MS => Some(error.clone()),
		_ if lost_ms >= FAIL_MS => Some(tr!(
			"stage.link.no_answer_for",
			elapsed_lost_ms = elapsed(lost_ms),
		)),
		_ => None,
	};
	let attempt = match state {
		HostState::Reconnecting { attempt, .. } => Some(attempt),
		_ => None,
	};
	if app.phone_ui.link.tick.is_none() {
		app.phone_ui.link.tick = Some(app.ui.after(TICK_MS, |app: &mut Tern| {
			app.phone_ui.link.tick = None;
			sync(app);
		}));
	}
	let busy = app
		.phone_ui
		.link
		.retried
		.is_some_and(|at| now - at < BUSY_MS.1);
	let want = Shown {
		host,
		name,
		pane,
		failed,
		attempt,
		#[cfg(native)]
		held: app.session.held_keys(pane),
		#[cfg(wasm)]
		held: 0,
		secs: (lost_ms / 1000.0) as u64,
		busy,
		hid: app.phone_ui.link.hid,
	};
	show(app, Some(want));
}

/// `ms` as the title's line says it: `4s`, `1m 05s`.
fn elapsed(ms: f64) -> String {
	let secs = (ms / 1000.0) as u64;
	if secs < 60 {
		format!("{secs}s")
	} else {
		tr!("stage.link.m_s", secs_60 = secs / 60, secs_60_2 = format!("{:02}", secs % 60))
	}
}

/// Shows `want` (nothing: the link is fine) where it changed.
fn show(app: &mut Tern, want: Option<Shown>) {
	if app.phone_ui.link.shown == want {
		return;
	}
	let was = app.phone_ui.link.shown.take();
	let n = app.phone_ui.link.nodes;
	let panel = app.regions.panel;
	let top = first(app, "#tn-ph-top");
	let ui = &mut app.ui;
	ui.toggle_class(panel, "lk-lost", want.is_some());
	if let Some(top) = top {
		ui.toggle_class(top, "lk-on", want.is_some());
		ui.toggle_class(top, "lk-bad", want.as_ref().is_some_and(|w| w.failed.is_some()));
	}
	let Some(w) = &want else {
		ui.set_attr(n.pill, "hidden", true);
		ui.set_attr(n.fail, "hidden", true);
		ui.set_attr(n.keys, "hidden", true);
		return;
	};
	// The title's line.
	if n.line.is_some() {
		let (word, time) = match &w.failed {
			Some(_) => (w.name.clone(), String::from("offline")),
			None => (String::from("reconnecting"), elapsed(w.secs as f64 * 1000.0)),
		};
		ui.set_text(n.word, &word);
		ui.set_text(n.time, &time);
	}
	// The pill, while it reconnects.
	let failing = w.failed.is_some();
	ui.set_attr(n.pill, "hidden", failing);
	if !failing {
		ui.set_text(n.say, &tr!("stage.link.reconnecting_to", w_name = w.name.as_str()));
		let meta = w.attempt.map_or_else(
			|| elapsed(w.secs as f64 * 1000.0),
			|a| tr!("stage.link.try", a = a, value_2 = elapsed(w.secs as f64 * 1000.0),),
		);
		ui.set_text(n.meta, &meta);
		ui.set_attr(
			n.pill,
			"aria-label",
			tr!(
				"stage.link.reconnecting_to_2",
				w_name = w.name.as_str(),
				meta = AsRef::<str>::as_ref(&meta),
			),
		);
	}
	// The failure banner, until swiped away.
	ui.set_attr(n.fail, "hidden", !failing || w.hid);
	if let Some(why) = &w.failed {
		ui.set_text(n.host, &w.name);
		ui.set_text(n.ago, &elapsed(w.secs as f64 * 1000.0));
		ui.set_text(n.why, why);
		ui.set_attr(
			n.fail,
			"aria-label",
			tr!(
				"stage.link.disconnected_2",
				w_name = w.name.as_str(),
				why = AsRef::<str>::as_ref(&why),
			),
		);
	}
	for (b, l) in [(n.retry, n.retry_l), (n.again, n.again_l)] {
		ui.toggle_class(b, "busy", w.busy);
		ui.set_attr(b, "aria-busy", if w.busy { "true" } else { "false" });
		ui.set_text(
			l,
			&if w.busy {
				tr!("stage.link.retrying")
			} else {
				tr!("stage.link.retry")
			},
		);
	}
	// The held keys.
	ui.set_attr(n.keys, "hidden", w.held == 0);
	if w.held > 0 {
		let keys = tr!("stage.link.held_keys", count = w.held);
		ui.set_text(
			n.count,
			&tr!("stage.link.typing_waits_for", w_name = w.name.as_str(), keys = &keys,),
		);
		ui.set_attr(
			n.keys,
			"aria-label",
			tr!("stage.link.wait_for_send_or_drop_them", keys = &keys, w_name = w.name.as_str(),),
		);
	}
	let fails_now = failing && was.as_ref().is_none_or(|v| v.failed.is_none());
	app.phone_ui.link.shown = want;
	place_keys(app);
	if fails_now {
		touch::haptic(app, Haptic::Error);
	}
}

/// Keeps the held keys' chip over the key row (or the window's foot).
fn place_keys(app: &mut Tern) {
	let keys = app.phone_ui.link.nodes.keys;
	if app.ui.attr(keys, "hidden").is_some() {
		return;
	}
	let vh = app.ui.viewport.h;
	let row = first(app, "#tn-ph-keys:not([hidden])")
		.map(|n| app.ui.rect(n))
		.filter(|r| r.h > 0.0 && r.y < vh);
	match row {
		Some(r) => {
			app.ui
				.style(keys)
				.text(P::Bottom, &format!("{:.0}px", vh - r.y + 10.0));
		},
		None => {
			app.ui.style(keys).clear(P::Bottom);
		},
	}
}

/// Retry: the host connects again now; the button goes busy in place.
fn retry(app: &mut Tern) {
	let Some((host, _)) = lost(app).map(|(h, p)| (h.id, p)) else {
		return;
	};
	touch::haptic(app, Haptic::Light);
	app.phone_ui.link.retried = Some(app.ui.now);
	#[cfg(native)]
	app.session.retry_host(host);
	#[cfg(wasm)]
	let _ = host;
	// Busy at least a moment, and no longer than its news takes.
	app.ui.after(BUSY_MS.0, |app: &mut Tern| sync(app));
	app.ui.after(BUSY_MS.1, |app: &mut Tern| sync(app));
	app.render();
}

/// Details: the host's page.
fn details(app: &mut Tern) {
	let Some(host) = lost(app).map(|(h, _)| h.id) else {
		return;
	};
	open_host(app, host);
}

/// Opens host `host`'s page in Settings (its connection, the full error to
/// copy, Retry now, New session, Switch host, Disconnect…).
fn open_host(app: &mut Tern, host: HostId) {
	super::prefs::open_host(app, host);
}

/// A press on the held keys' chip: Send when back or Drop.
fn keys_menu(app: &mut Tern, ev: &mut Event) {
	ev.stop();
	let Some(w) = app.phone_ui.link.shown.clone() else {
		return;
	};
	touch::haptic(app, Haptic::Selection);
	let r = app.ui.rect(app.phone_ui.link.nodes.keys);
	let pane = w.pane;
	let drop = tr!("stage.link.drop_held_keys", count = w.held);
	let items = vec![
		stencil_kit::MenuItem::new(tr!("stage.link.send_when_back"))
			.lead(Icon::Send)
			.on_click(|_: &mut Tern| {}),
		stencil_kit::MenuItem::new(drop)
			.lead(Icon::Trash)
			.danger()
			.on_click(move |app: &mut Tern| {
				#[cfg(native)]
				app.session.drop_held(pane);
				#[cfg(wasm)]
				let _ = pane;
				touch::haptic(app, Haptic::Rigid);
				app.render();
			}),
	];
	menus::open_at(app, r.x, r.y - 8.0, items);
}

/// A press on the failure banner may become a swipe up that hides it.
fn fail_down(app: &mut Tern, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	app.phone_ui.link.press = Some(ev.y);
}

/// The banner follows a finger going up, resisting a little going down.
fn fail_move(app: &mut Tern, ev: &mut Event) {
	let Some(y0) = app.phone_ui.link.press else {
		return;
	};
	let dy = ev.y - y0;
	let y = if dy > 0.0 { dy * 0.2 } else { dy };
	let fail = app.phone_ui.link.nodes.fail;
	app.ui.add_class(fail, "held");
	app.ui
		.style(fail)
		.text(P::Transform, &format!("translateY({y:.1}px)"));
}

/// Let go: past [`HIDE`] up it hides, short of that it springs back.
fn fail_up(app: &mut Tern, ev: &mut Event) {
	let Some(y0) = app.phone_ui.link.press.take() else {
		return;
	};
	let fail = app.phone_ui.link.nodes.fail;
	app.ui.remove_class(fail, "held");
	app.ui.style(fail).clear(P::Transform);
	if y0 - ev.y >= HIDE {
		ev.prevent();
		app.phone_ui.link.hid = true;
		sync(app);
	}
}

/// The press went away: the banner springs back.
fn fail_cancel(app: &mut Tern, _: &mut Event) {
	app.phone_ui.link.press = None;
	let fail = app.phone_ui.link.nodes.fail;
	app.ui.remove_class(fail, "held");
	app.ui.style(fail).clear(P::Transform);
}

/// The link for `state`: the host lost in sight, its words, the time and the
/// held keys.
pub fn state(app: &Tern) -> serde_json::Value {
	app.phone_ui
		.link
		.shown
		.as_ref()
		.map_or(serde_json::Value::Null, |w| {
			serde_json::json!({
				"host": w.name,
				"failed": w.failed,
				"attempt": w.attempt,
				"seconds": w.secs,
				"held": w.held,
				"hidden": w.hid,
			})
		})
}

// ------------------------------------------------------------------ the
// reconnecting welcome

/// The welcome's reconnecting card's parts.
#[derive(Clone, Copy, Debug, Default)]
struct ColdNodes {
	/// `.lk-cold`.
	root:    NodeId,
	/// The host's mark.
	mark:    NodeId,
	/// The lead under the title.
	lead:    NodeId,
	/// The host's address.
	addr:    NodeId,
	/// Its state.
	state:   NodeId,
	/// Who you are there.
	who:     NodeId,
	/// Its row.
	who_r:   NodeId,
	/// Retry now.
	retry:   NodeId,
	/// Its words.
	retry_l: NodeId,
}

/// What the reconnecting card shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Cold {
	/// The host.
	id:      HostId,
	/// Its name.
	name:    String,
	/// Its address.
	address: String,
	/// Its state, in words.
	state:   String,
	/// It failed: Retry now connects again.
	failed:  bool,
	/// `@user` there.
	who:     Option<String>,
}

/// The host a relaunch reconnects to, for the phone's welcome
/// ([`Session::returning`]).
pub fn cold_host(s: &Session) -> Option<&Host> {
	s.returning()
}

/// Mounts the welcome's reconnecting card into `hello` (before `before`);
/// returns it and its title, which the shell names
/// ([`super::phone`]'s welcome toggles them).
pub fn mount_cold(app: &mut Tern, hello: NodeId, before: NodeId) -> (NodeId, NodeId) {
	let ui = &mut app.ui;
	let c = ui!(ui, hello =>
		<div class="hl-card hl-wait lk-cold" role="status" hidden>
			<span class="lk-cold-ring" aria-hidden="true"><span ref=mark class="lk-cold-mark"/></span>
			<h1 ref=title id="tn-hello-w" class="hl-t">{tr!("stage.link.connecting")}</h1>
			<p ref=lead class="hl-lead">{tr!("stage.link.your_sessions_show_here_as_soon_as")}</p>
			<dl class="lk-facts">
				<div class="lk-fact"><dt>{tr!("stage.link.host")}</dt><dd ref=addr/></div>
				<div class="lk-fact"><dt>{tr!("stage.link.status")}</dt><dd ref=state/></div>
				<div ref=who_r class="lk-fact"><dt>{tr!("stage.link.signed_in_as")}</dt><dd ref=who/></div>
			</dl>
			<div class="lk-cold-acts">
				<button class="lk-q tp-press tp-btn" type="button"
					on:click={|app: &mut Tern, _| Command::SwitchHost.run(app)}>{tr!("stage.link.switch_host")}</button>
				<button ref=retry class="lk-p tp-press tp-btn" type="button"
					on:click={|app: &mut Tern, _| cold_retry(app)}>
					<span class="lk-busy" aria-hidden="true"/><span ref=retry_l class="lk-rl">{tr!("stage.link.retry_now")}</span>
				</button>
			</div>
		</div>
	);
	ui.insert_before(hello, c.root, Some(before));
	app.phone_ui.link.nodes.cold = ColdNodes {
		root:    c.root,
		mark:    c.mark,
		lead:    c.lead,
		addr:    c.addr,
		state:   c.state,
		who:     c.who,
		who_r:   c.who_r,
		retry:   c.retry,
		retry_l: c.retry_l,
	};
	(c.root, c.title)
}

/// Fills the reconnecting card for the host on its way back.
fn sync_cold(app: &mut Tern) {
	let n = app.phone_ui.link.nodes.cold;
	if n.root == NodeId::default() {
		return;
	}
	let want = cold_host(&app.session).map(|h| Cold {
		id:      h.id,
		name:    h.name.clone(),
		address: h.address().to_owned(),
		state:   match &h.link.state {
			HostState::Failed(error) => error.clone(),
			state => state.describe(),
		},
		failed:  matches!(h.link.state, HostState::Failed(_)),
		who:     h
			.link
			.identity
			.as_ref()
			.map(|i| format!("@{}", i.acting().user)),
	});
	if app.phone_ui.link.cold == want {
		return;
	}
	if let Some(c) = &want {
		let ui = &mut app.ui;
		ui.set_text(n.mark, &hosts::initial(&c.name));
		ui.style(n.mark)
			.text(P::Background, &stencil_kit::avatar_background(&c.name));
		let lead = if c.failed {
			tr!("stage.link.host_no_answer", host = &c.name)
		} else {
			tr!(
				"stage.link.your_sessions_resume_as_soon_as_answers",
				c_name = AsRef::<str>::as_ref(&c.name),
			)
		};
		ui.set_text(n.lead, &lead);
		ui.set_text(n.addr, &c.address);
		ui.set_text(n.state, &c.state);
		ui.toggle_class(n.state, "bad", c.failed);
		ui.set_attr(n.who_r, "hidden", c.who.is_none());
		ui.set_text(n.who, c.who.as_deref().unwrap_or_default());
		ui.toggle_class(n.retry, "busy", !c.failed);
		ui.set_attr(n.retry, "aria-busy", if c.failed { "false" } else { "true" });
		ui.set_text(
			n.retry_l,
			&if c.failed {
				tr!("stage.link.retry_now")
			} else {
				tr!("stage.link.connecting")
			},
		);
		ui.toggle_class(n.root, "failed", c.failed);
	}
	app.phone_ui.link.cold = want;
}

/// Retry now: a host that failed to come back connects again.
fn cold_retry(app: &mut Tern) {
	let Some(host) = cold_host(&app.session)
		.filter(|h| matches!(h.link.state, HostState::Failed(_)))
		.map(|h| h.id)
	else {
		return;
	};
	touch::haptic(app, Haptic::Light);
	#[cfg(native)]
	app.session.retry_host(host);
	#[cfg(wasm)]
	let _ = host;
	app.render();
}
