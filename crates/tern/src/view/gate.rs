//! The closed-beta gate: a full-window overlay over everything until the
//! window is signed in to a Stencil account with Tern access
//! ([`crate::account`]).
//!
//! Only desktop windows are gated ([`launch`] runs from their boot):
//! headless sessions, the web client and iOS never are, except when a
//! scenario puts the gate in a state (`account …`, [`Script`]). While it
//! shows, it holds keyboard focus (Tab cycles its buttons, the document's
//! shortcuts stand down, the panes never take focus back) and covers the
//! panes against the pointer; its backdrop still moves the window.
//!
//! States ([`Phase`]): reading the saved sign-in (its veil shows only when
//! that takes a while: the system asking to unlock its keyring), signed out
//! (the beta pitch, "Sign in with Stencil", "Request access"), waiting for
//! the browser (Cancel, open the page again), waitlisted (who, "Join the
//! waitlist", "Check again", "Use another account"), the saved sign-in
//! unreadable (a keyring left locked: "Try again", "Sign in again") and
//! failed (the message, "Try again"). The account worker reads the saved
//! sign-in and talks to the network on its own thread; [`poll`] applies
//! what it found. The palette's "Sign out of Stencil" and the tab bar's
//! account avatar (`view::hosts`, [`signed_in_as`]; its picture:
//! [`picture`]) sign out ([`sign_out`]), which shows the gate again.

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use std::sync::{
	Arc,
	atomic::{AtomicBool, Ordering},
};

use serde_json::{Value, json};
#[cfg(not(target_arch = "wasm32"))]
use stencil_harness::{CommandError, Settle};
use stencil_kit::{Button, DotState, Kbd, StatusDot, ToastLevel};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, Key, NodeId, ui};
use stencil_window::grammar::Grammar;

use super::{Tern, fixture::Fixture, menus, palette, picture::Source};
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use crate::account::{self, Check, Flow, SignIn, Stored, Worker};

/// The public beta's landing page ("Request access").
const LANDING_URL: &str = "https://stencil.so/tern";

/// Where the system keeps the saved sign-in, as the gate names it.
const STORE: &str = if cfg!(target_os = "macos") {
	"your keychain"
} else if cfg!(windows) {
	"Credential Manager"
} else {
	"your keyring"
};

/// What the gate shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Phase {
	/// Nothing: signed in, or not gated.
	#[default]
	Off,
	/// Reading the saved sign-in (the system may be asking to unlock the
	/// keyring holding it).
	Reading,
	/// Nobody signed in.
	SignedOut,
	/// Waiting for the browser to come back.
	Waiting,
	/// The account has no Tern access yet.
	Waitlisted,
	/// The saved sign-in could not be read (its keyring stayed locked): the
	/// message.
	Unreadable(String),
	/// Signing in failed: the message.
	Failed(String),
}

impl Phase {
	/// Its name in `state` and scenarios.
	const fn name(&self) -> &'static str {
		match self {
			Self::Off => "off",
			Self::Reading => "reading",
			Self::SignedOut => "signed-out",
			Self::Waiting => "waiting",
			Self::Waitlisted => "waitlisted",
			Self::Unreadable(_) => "unreadable",
			Self::Failed(_) => "failed",
		}
	}
}

/// What the gate last rendered: the phase, who and where.
type Shown = (Phase, Option<String>, Option<String>);

/// The gate's state and nodes.
#[derive(Default)]
pub struct Gate {
	/// `#gate`, the backdrop.
	root:      NodeId,
	/// The card whose content follows the phase.
	card:      NodeId,
	/// The window is gated (a desktop window, or a scenario said so).
	applies:   bool,
	/// What shows.
	phase:     Phase,
	/// Where Cancel goes back to from [`Phase::Waiting`].
	before:    Phase,
	/// Someone is signed in.
	signed_in: bool,
	/// Who (`@username`), when known: the signed-in or waitlisted account.
	handle:    Option<String>,
	/// That account's profile picture, when it has one.
	picture:   Option<Source>,
	/// The authorize URL of the sign-in being waited for.
	url:       Option<String>,
	/// The current sign-in's id (older sign-ins' results are ignored).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	flow:      u64,
	/// What was rendered last.
	shown:     Option<Shown>,
	/// Cancels the sign-in being waited for.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	cancel:    Option<Arc<AtomicBool>>,
	/// The account worker, once the window can be woken.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	worker:    Option<Worker>,
	/// The secret store, taken on the UI thread at launch.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	secrets:   Option<stencil_secrets::Secrets>,
}

/// Mounts the hidden gate into `<body>`, after every other region.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div id="gate" class="tn-gate" hidden on:keydown={key}>
			<div ref=card class="tn-gate-card" role="dialog" aria-modal="true" aria-labelledby="gate-title"/>
		</div>
	);
	app.gate.root = r.root;
	app.gate.card = r.card;
}

/// Whether the gate shows (the rest of the window is out of reach).
pub fn is_shown(app: &Tern) -> bool {
	app.gate.phase != Phase::Off
}

/// Whether a gated window is signed in (the palette offers signing out).
pub const fn signed_in(app: &Tern) -> bool {
	app.gate.applies && app.gate.signed_in
}

/// Who a signed-in gated window is signed in as (`@username`, else the
/// email or name, else "Stencil account"): the tab bar's own avatar.
pub fn signed_in_as(app: &Tern) -> Option<&str> {
	signed_in(app).then(|| app.gate.handle.as_deref().unwrap_or("Stencil account"))
}

/// The profile picture of the account a signed-in gated window is signed in
/// as, when it has one: the tab bar's own avatar shows it.
pub fn picture(app: &Tern) -> Option<&Source> {
	app.gate.picture.as_ref().filter(|_| signed_in(app))
}

/// The picture of `account`, when it has one.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn picture_of(account: &account::Account) -> Option<Source> {
	(!account.picture.is_empty()).then(|| Source::Url(account.picture.clone()))
}

/// The issuer host (`auth.stencil.so`) and the account's page there, which
/// "Go to Stencil" opens.
pub fn profile() -> (String, String) {
	let origin = origin();
	let host = origin
		.split_once("://")
		.map_or(origin.as_str(), |(_, rest)| rest)
		.to_owned();
	(host, format!("{origin}/settings"))
}

/// Shows the gate for the phase, rebuilding its card when what it shows
/// changed; takes focus when it appears and gives it back when it goes.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("gate_sync").entered();
	let key = (app.gate.phase.clone(), app.gate.handle.clone(), app.gate.url.clone());
	if app.gate.shown.as_ref() == Some(&key) {
		return;
	}
	let was = app
		.gate
		.shown
		.as_ref()
		.is_some_and(|(p, ..)| *p != Phase::Off);
	app.gate.shown = Some(key);
	let (root, html) = (app.gate.root, app.ui.root());
	if app.gate.phase == Phase::Off {
		app.ui.set_attr(root, "hidden", "");
		app.ui.remove_class(root, "late");
		app.ui.remove_class(html, "gated");
		if was {
			super::stage::focus_grid(app);
		}
		return;
	}
	if !was {
		palette::close(app);
		menus::close(app);
		// Appearing to read the saved sign-in, the veil covers the window at
		// once but fades in late: a quick read never flashes it.
		let late = app.gate.phase == Phase::Reading;
		app.ui.toggle_class(root, "late", late);
	}
	app.ui.remove_attr(root, "hidden");
	app.ui.add_class(html, "gated");
	let primary = build(app);
	app.ui.focus(primary);
}

/// The issuer host the sign-in goes through (`auth.stencil.so`).
fn issuer(app: &Tern) -> String {
	let url = app.gate.url.clone().unwrap_or_else(origin);
	let rest = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
	rest.split(['/', '?']).next().unwrap_or(rest).to_owned()
}

/// The issuer origin sign-ins go to.
fn origin() -> String {
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	{
		account::origin()
	}
	#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
	{
		String::from("https://auth.stencil.so")
	}
}

/// The waitlist page at the issuer.
fn waitlist_url() -> String {
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	{
		account::waitlist_url(&origin())
	}
	#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
	{
		format!("{}/waitlist?app=tern", origin())
	}
}

/// Fills the card for the phase; the node that takes focus.
fn build(app: &mut Tern) -> NodeId {
	let phase = app.gate.phase.clone();
	let handle = app.gate.handle.clone();
	let issuer = issuer(app);
	let ui = &mut app.ui;
	let card = app.gate.card;
	ui.clear_children(card);
	let head = |ui: &mut stencil_ui::Ui<Tern>, tone: &str, icon: Icon, pill: &str| {
		let r = ui!(ui, card =>
			<div class="tn-gate-head">
				<span ref=mark class="tn-gate-mark" aria-hidden="true"/>
				<span class="tn-gate-pill">{pill.to_owned()}</span>
			</div>
		);
		for tone in tone.split(' ') {
			ui.add_class(r.mark, tone);
		}
		Component::<Tern>::mount(icon, ui, r.mark);
	};
	let body = |ui: &mut stencil_ui::Ui<Tern>, title: &str, lead: String| {
		ui!(ui, card =>
			<h1 id="gate-title" class="tn-gate-t">{title.to_owned()}</h1>
		);
		ui!(ui, card => <p class="tn-gate-s">{lead}</p>);
	};
	let by = |ui: &mut stencil_ui::Ui<Tern>| {
		ui!(ui, card =>
			<div class="tn-gate-by">
				"Stencil account"<span class="sep" aria-hidden="true">"·"</span><span class="host">{issuer.clone()}</span>
			</div>
		);
	};
	match phase {
		Phase::Off => card,
		Phase::Reading => {
			head(ui, "brand live", Icon::Lock, "Signing in");
			body(
				ui,
				&format!("Opening {STORE}"),
				format!(
					"Tern keeps your Stencil sign-in in {STORE}. If your system asks for its password, \
					 enter it to go on."
				),
			);
			ui!(ui, card =>
				<div class="tn-gate-wait" role="status">
					<StatusDot state={DotState::Live}/>{format!("Waiting for {STORE}…")}
				</div>
			);
			by(ui);
			card
		},
		Phase::SignedOut => {
			head(ui, "brand", Icon::Tern, "Closed beta");
			body(
				ui,
				"Tern is in closed beta",
				String::from(
					"Sign in with a Stencil account that has beta access. Tern opens your browser to \
					 sign in.",
				),
			);
			let r = ui!(ui, card =>
				<div class="tn-gate-acts">
					<Button ref=go accent icon={Some(Icon::LogIn)} label="Sign in with Stencil"
						on:click={|app: &mut Tern, _| sign_in(app, false)}/>
				</div>
			);
			ui!(ui, card =>
				<div class="tn-gate-alt">
					"No access yet?"
					<button class="tn-gate-link" title="Opens stencil.so/tern" on:click={|app: &mut Tern, _| app.system.open_url(LANDING_URL)}>
						"Request access"<i:open/>
					</button>
				</div>
			);
			by(ui);
			r.go.root
		},
		Phase::Waiting => {
			head(ui, "brand live", Icon::Tern, "Signing in");
			body(
				ui,
				"Finish signing in in your browser",
				format!(
					"Tern opened {issuer} in your browser. Approve Tern there, then come back to this \
					 window."
				),
			);
			ui!(ui, card =>
				<div class="tn-gate-wait" role="status">
					<StatusDot state={DotState::Live}/>"Waiting for your browser…"
				</div>
			);
			let r = ui!(ui, card =>
				<div class="tn-gate-acts">
					<button ref=cancel class="btn" on:click={|app: &mut Tern, _| cancel(app)}>"Cancel"<Kbd key="esc"/></button>
				</div>
			);
			ui!(ui, card =>
				<div class="tn-gate-alt">
					"Browser didn't open?"
					<button class="tn-gate-link" title="Open the sign-in page again" on:click={|app: &mut Tern, _| reopen(app)}>
						"Open the page again"<i:open/>
					</button>
				</div>
			);
			by(ui);
			r.cancel
		},
		Phase::Waitlisted => {
			head(ui, "wait", Icon::Clock, "On the waitlist");
			ui!(ui, card => <h1 id="gate-title" class="tn-gate-t">"You're on the waitlist"</h1>);
			let lead = ui!(ui, card => <p class="tn-gate-s"/>).root;
			match handle {
				Some(h) => {
					ui!(ui, lead => <span class="who">{h}</span>);
					ui.append_text(lead, " doesn't have access to Tern yet.");
				},
				None => {
					ui.append_text(lead, "This Stencil account doesn't have access to Tern yet.");
				},
			}
			ui.append_text(
				lead,
				" We're letting people in as the beta grows: join the waitlist, then check again once \
				 you're in.",
			);
			let r = ui!(ui, card =>
				<div class="tn-gate-acts">
					<Button ref=join accent icon={Some(Icon::Open)} label="Join the waitlist"
						on:click={|app: &mut Tern, _| {
							let url = waitlist_url();
							app.system.open_url(url);
						}}/>
					<Button icon={Some(Icon::Repeat)} label="Check again"
						on:click={|app: &mut Tern, _| sign_in(app, false)}/>
				</div>
			);
			ui!(ui, card =>
				<div class="tn-gate-alt">
					"Access on another account?"
					<button class="tn-gate-link" title="Sign in with another Stencil account" on:click={|app: &mut Tern, _| sign_in(app, true)}>
						"Use another account"
					</button>
				</div>
			);
			by(ui);
			r.join.root
		},
		Phase::Unreadable(message) => {
			head(ui, "bad", Icon::Lock, "Not signed in");
			body(
				ui,
				"Couldn't read your sign-in",
				format!(
					"Tern keeps your Stencil sign-in in {STORE}, and couldn't open it. Unlock it when \
					 your system asks, then try again."
				),
			);
			ui!(ui, card => <div class="tn-gate-err">{message}</div>);
			let r = ui!(ui, card =>
				<div class="tn-gate-acts">
					<Button ref=retry accent icon={Some(Icon::Repeat)} label="Try again"
						on:click={|app: &mut Tern, _| read_again(app)}/>
				</div>
			);
			ui!(ui, card =>
				<div class="tn-gate-alt">
					"Can't unlock it?"
					<button class="tn-gate-link" title="Sign in with Stencil again" on:click={|app: &mut Tern, _| sign_in(app, false)}>
						"Sign in again"
					</button>
				</div>
			);
			by(ui);
			r.retry.root
		},
		Phase::Failed(message) => {
			head(ui, "bad", Icon::Warn, "Not signed in");
			body(
				ui,
				"Couldn't sign in",
				String::from("Tern couldn't finish signing you in to Stencil."),
			);
			ui!(ui, card => <div class="tn-gate-err">{message}</div>);
			let r = ui!(ui, card =>
				<div class="tn-gate-acts">
					<Button ref=retry accent icon={Some(Icon::LogIn)} label="Try again"
						on:click={|app: &mut Tern, _| sign_in(app, false)}/>
				</div>
			);
			ui!(ui, card =>
				<div class="tn-gate-alt">
					"No access yet?"
					<button class="tn-gate-link" title="Opens stencil.so/tern" on:click={|app: &mut Tern, _| app.system.open_url(LANDING_URL)}>
						"Request access"<i:open/>
					</button>
				</div>
			);
			by(ui);
			r.retry.root
		},
	}
}

/// The gate's keys: Tab and ⇧Tab cycle its buttons, Esc cancels a
/// sign-in being waited for; nothing reaches the document's shortcuts.
fn key(app: &mut Tern, ev: &mut Event) {
	match ev.key {
		Some(Key::Tab) => {
			let root = app.gate.root;
			stencil_kit::focus::cycle(&mut app.ui, root, !ev.mods.shift);
			ev.prevent();
		},
		Some(Key::Escape) => {
			if app.gate.phase == Phase::Waiting {
				cancel(app);
			}
			ev.prevent();
		},
		// A button's own Enter and Space activate it.
		Some(Key::Enter | Key::Space) => return,
		_ => {},
	}
	ev.stop();
}

/// Starts a sign-in: listens on the loopback, opens the authorize page in
/// the browser and waits there; `prompt_login` asks for another account.
pub fn sign_in(app: &mut Tern, prompt_login: bool) {
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	start(app, prompt_login);
	#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
	{
		let _ = prompt_login;
		app.gate.phase = Phase::Failed(String::from("Signing in needs Tern for the desktop."));
	}
	app.render();
}

/// [`sign_in`] on the desktop.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn start(app: &mut Tern, prompt_login: bool) {
	let _span = tracing::debug_span!("sign_in").entered();
	tracing::debug!("account sign in starting");
	stop_waiting(app);
	if prompt_login {
		app.gate.handle = None;
		app.gate.picture = None;
	}
	let Some(worker) = &app.gate.worker else {
		app.gate.phase =
			Phase::Failed(String::from("Tern isn't ready to sign in yet. Try again in a moment."));
		return;
	};
	app.gate.flow += 1;
	match Flow::start(app.gate.flow, &account::origin(), prompt_login) {
		Ok(flow) => {
			let url = flow.url().to_owned();
			app.gate.cancel = Some(flow.canceller());
			worker.sign_in(flow);
			app.system.open_url(url.clone());
			app.gate.url = Some(url);
			app.gate.before = match &app.gate.phase {
				Phase::Waitlisted | Phase::Unreadable(_) => app.gate.phase.clone(),
				_ => Phase::SignedOut,
			};
			app.gate.phase = Phase::Waiting;
		},
		Err(e) => {
			tracing::warn!(error = %e, "cannot listen for account sign in");
			app.gate.phase =
				Phase::Failed(format!("Tern couldn't listen for the browser on 127.0.0.1: {e}"));
		},
	}
}

/// Gives up the sign-in being waited for, if any.
fn stop_waiting(app: &mut Tern) {
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	if let Some(cancel) = app.gate.cancel.take() {
		cancel.store(true, Ordering::Relaxed);
	}
	app.gate.url = None;
}

/// Cancels the sign-in being waited for: back to where it started.
pub fn cancel(app: &mut Tern) {
	stop_waiting(app);
	app.gate.phase = std::mem::take(&mut app.gate.before);
	if app.gate.phase == Phase::Off {
		app.gate.phase = Phase::SignedOut;
	}
	app.render();
}

/// Opens the authorize page of the sign-in being waited for again.
fn reopen(app: &mut Tern) {
	if let Some(url) = app.gate.url.clone() {
		app.system.open_url(url);
	}
}

/// Signs out: the worker deletes the stored session and revokes its token
/// (best effort), and the gate shows.
pub fn sign_out(app: &mut Tern) {
	tracing::debug!("account sign out requested");
	if !signed_in(app) {
		return;
	}
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	if let Some(worker) = &app.gate.worker {
		worker.sign_out();
	}
	app.gate.signed_in = false;
	app.gate.handle = None;
	app.gate.picture = None;
	app.gate.phase = Phase::SignedOut;
	stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, "Signed out of Stencil", "");
	app.render();
}

/// A desktop window's launch: gates it until the account worker read the
/// stored session ([`attach`], [`loaded`]); the store may first ask to
/// unlock its keyring, which must not hold up the window.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn launch(app: &mut Tern) {
	let gate = &mut app.gate;
	gate.applies = true;
	gate.phase = Phase::Reading;
	gate.secrets = Some(stencil_secrets::secrets());
	app.render();
}

/// Starts the account worker once the window can be woken, reading the
/// stored session first.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn attach(app: &mut Tern, wake: stencil_thread::Wake) {
	let gate = &mut app.gate;
	if !gate.applies || gate.worker.is_some() {
		return;
	}
	let Some(secrets) = gate.secrets.clone() else {
		return;
	};
	match Worker::start(secrets, wake) {
		Ok(worker) => {
			worker.load();
			gate.worker = Some(worker);
		},
		Err(e) => {
			tracing::error!(error = %e, "cannot start account worker");
			gate.phase = Phase::Unreadable(format!("Tern couldn't start its account worker: {e}"));
			app.render();
		},
	}
}

/// Applies the stored session the worker read: none asks to sign in, one
/// without a token (access was withdrawn) shows who is waitlisted, and one
/// with a token makes the window usable (refreshed in the background once
/// a day old). A store that would not hand it over (a keyring left locked)
/// says so, offering to try again.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn loaded(app: &mut Tern, read: Result<Option<Stored>, String>) {
	let gate = &mut app.gate;
	gate.phase = match read {
		Ok(None) => Phase::SignedOut,
		Ok(Some(stored)) => {
			gate.handle = stored.account.handle();
			gate.picture = picture_of(&stored.account);
			if stored.refresh_token.is_none() {
				Phase::Waitlisted
			} else {
				gate.signed_in = true;
				if stored.is_stale(account::now())
					&& let Some(worker) = &gate.worker
				{
					worker.check();
				}
				Phase::Off
			}
		},
		Err(e) => {
			tracing::warn!(error = %e, "cannot read saved sign in");
			Phase::Unreadable(e)
		},
	};
}

/// Reads the stored session again: the system asks to unlock its keyring
/// once more.
fn read_again(app: &mut Tern) {
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	if let Some(worker) = &app.gate.worker {
		app.gate.phase = Phase::Reading;
		worker.load();
	}
	app.render();
}

/// How other threads (the updater) get access tokens for Stencil services:
/// `None` until the account worker runs, and in ungated windows.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn access(app: &Tern) -> Option<account::Access> {
	app.gate.worker.as_ref().map(Worker::access)
}

/// Applies what the account worker found.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn poll(app: &mut Tern) {
	let events = app.gate.worker.as_ref().map_or_default(Worker::poll);
	if events.is_empty() {
		return;
	}
	for event in events {
		match event {
			// A check only speaks for the session it checked: one signed
			// out meanwhile stays so.
			account::Event::Checked(check) if app.gate.signed_in => match check {
				Check::Refreshed(account) => {
					app.gate.handle = account.handle();
					app.gate.picture = picture_of(&account);
				},
				Check::Denied => {
					app.gate.signed_in = false;
					app.gate.phase = Phase::Waitlisted;
				},
				Check::SignedOut => {
					app.gate.signed_in = false;
					app.gate.handle = None;
					app.gate.picture = None;
					app.gate.phase = Phase::SignedOut;
				},
				Check::Unreachable(_) => {
					tracing::warn!("cannot check account session; kept");
				},
			},
			account::Event::Loaded(read) if app.gate.phase == Phase::Reading => loaded(app, read),
			account::Event::SignIn { flow, outcome } if flow == app.gate.flow => {
				finished(app, outcome);
			},
			account::Event::Loaded(_) | account::Event::Checked(_) | account::Event::SignIn { .. } => {
			},
		}
	}
	app.render();
}

/// Applies how the current sign-in ended.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn finished(app: &mut Tern, outcome: SignIn) {
	tracing::debug!(
		kind = match &outcome {
			SignIn::Canceled => "canceled",
			SignIn::SignedIn { .. } => "signed_in",
			SignIn::Waitlisted => "waitlisted",
			SignIn::Failed(_) => "failed",
			SignIn::TimedOut => "timed_out",
		},
		"account sign in finished"
	);
	let phase = match outcome {
		// Canceling already went back.
		SignIn::Canceled => return,
		SignIn::SignedIn { account, saved } => {
			app.gate.signed_in = true;
			app.gate.handle = account.handle();
			app.gate.picture = picture_of(&account);
			let who = app.gate.handle.clone().unwrap_or_default();
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, "Signed in to Stencil", &who);
			if let Some(error) = saved {
				tracing::warn!(error = %error, "cannot store account sign in");
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"Tern couldn't keep you signed in",
					&error,
				);
			}
			Phase::Off
		},
		SignIn::Waitlisted => Phase::Waitlisted,
		SignIn::Failed(message) => Phase::Failed(message),
		SignIn::TimedOut => {
			Phase::Failed(String::from("The browser didn't come back within 10 minutes."))
		},
	};
	app.gate.cancel = None;
	app.gate.url = None;
	app.gate.phase = phase;
}

/// The gate for `state`.
pub fn state(app: &Tern) -> Value {
	let error = match &app.gate.phase {
		Phase::Failed(message) | Phase::Unreadable(message) => Some(message.clone()),
		_ => None,
	};
	json!({
		"applies": app.gate.applies,
		"phase": app.gate.phase.name(),
		"signed_in": app.gate.signed_in,
		"handle": app.gate.handle,
		"error": error,
	})
}

/// The `account` world command: puts the gate in a state (as if this
/// window were gated), without the network.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Shows the closed-beta gate reading the saved sign-in, as while the
	/// system asks to unlock its keyring (its veil fades in after a moment).
	#[op("account reading")]
	Reading,
	/// Shows the closed-beta gate signed out.
	#[op("account signed-out")]
	SignedOut,
	/// Shows the closed-beta gate waiting for the browser's sign-in.
	#[op("account waiting")]
	Waiting,
	/// Shows the closed-beta gate's waitlist for the username, if given.
	#[op("account waitlisted [{name}]")]
	Waitlisted(Option<String>),
	/// Shows the closed-beta gate unable to read the saved sign-in, with
	/// the store's message.
	#[op("account unreadable {message}")]
	Unreadable(String),
	/// Shows the closed-beta gate failed with the message.
	#[op("account failed {message}")]
	Failed(String),
	/// Signs in as the username (`ada` when not given), with the picture
	/// file as its avatar.
	///
	/// The gate goes; the palette offers signing out and the tab bar's
	/// avatar shows the picture.
	#[op("account signed-in [{name}] [picture {picture}]")]
	SignedIn {
		/// Who (`ada` when not given).
		name:    Option<String>,
		/// The account's picture: a local image.
		picture: Option<Fixture>,
	},
}

impl Script {
	/// Puts the gate in the state and settles.
	///
	/// # Errors
	/// None: every state applies.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		stop_waiting(app);
		let gate = &mut app.gate;
		gate.applies = true;
		let handle = |name: &Option<String>| {
			name
				.as_ref()
				.map(|n| format!("@{}", n.trim_start_matches('@')))
		};
		match self {
			Self::Reading => {
				gate.signed_in = false;
				gate.phase = Phase::Reading;
			},
			Self::SignedOut => {
				gate.signed_in = false;
				gate.handle = None;
				gate.picture = None;
				gate.phase = Phase::SignedOut;
			},
			Self::Waiting => {
				gate.signed_in = false;
				gate.url = Some(format!("{}/oauth/authorize?client_id=tern", origin()));
				gate.before = Phase::SignedOut;
				gate.phase = Phase::Waiting;
			},
			Self::Waitlisted(name) => {
				gate.signed_in = false;
				gate.handle = handle(name);
				gate.picture = None;
				gate.phase = Phase::Waitlisted;
			},
			Self::Unreadable(message) => {
				gate.signed_in = false;
				gate.phase = Phase::Unreadable(message.clone());
			},
			Self::Failed(message) => {
				gate.signed_in = false;
				gate.phase = Phase::Failed(message.clone());
			},
			Self::SignedIn { name, picture } => {
				gate.signed_in = true;
				gate.handle = handle(name).or_else(|| Some(String::from("@ada")));
				gate.picture = picture
					.as_ref()
					.map(|file| Source::File(file.path().to_owned()));
				gate.phase = Phase::Off;
			},
		}
		app.render();
		Ok(Settle::After(450.0))
	}
}
