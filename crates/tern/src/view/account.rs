//! The window's Stencil account ([`crate::account`]): who is signed in, and
//! the sign-in card.
//!
//! Signing in is optional: Tern works signed out, while updates, remote
//! host updates and Stencil Cloud need an account with Tern access. Only
//! desktop windows sign in ([`launch`] runs from their boot): headless
//! sessions, the web client and iOS never do, except when a scenario puts
//! the card in a state (`account …`, [`Script`]). Launch reads the saved
//! sign-in in the background ([`attach`], [`loaded`]); the first start
//! with none saved ([`first_start`]) offers signing in once, and the
//! palette's "Sign in to Stencil" ([`sign_in`]) any time after.
//!
//! While the card shows, it holds keyboard focus (Tab cycles its buttons,
//! the document's shortcuts stand down, the panes never take focus back)
//! and covers the panes against the pointer; its backdrop still moves the
//! window. Esc and the × on its corner close it ([`dismiss`]); waiting for
//! the browser, Esc cancels the sign-in ([`cancel`]).
//!
//! States ([`Phase`]): the welcome ("Sign in with Stencil"), waiting for
//! the browser (Cancel, open the page again),
//! waitlisted (who, "Join the waitlist", "Check again", "Use another
//! account") and failed (the message, "Try again"). The account worker
//! reads the saved sign-in and talks to the network on its own thread;
//! [`poll`] applies what it found, and a session the issuer dropped or
//! withdrew access from signs the window out with a toast. The palette's
//! "Sign out of Stencil" and the tab bar's account avatar (`view::hosts`,
//! [`signed_in_as`]; its picture: [`picture`]) sign out ([`sign_out`]).

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use std::{
	fs::{self, File},
	io,
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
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

/// The file in the state directory recording that the first start is past
/// ([`first_start`]).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
const WELCOMED: &str = "welcomed";

/// What the sign-in card shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Phase {
	/// Nothing: the card is closed, signed in or not.
	#[default]
	Off,
	/// Offering to sign in (the first start, or a canceled sign-in begun
	/// from it).
	Welcome,
	/// Waiting for the browser to come back.
	Waiting,
	/// The account has no Tern access yet.
	Waitlisted,
	/// Signing in failed: the message.
	Failed(String),
}

impl Phase {
	/// Its name in `state` and scenarios.
	const fn name(&self) -> &'static str {
		match self {
			Self::Off => "off",
			Self::Welcome => "welcome",
			Self::Waiting => "waiting",
			Self::Waitlisted => "waitlisted",
			Self::Failed(_) => "failed",
		}
	}
}

/// What the card last rendered: the phase, who and where.
type Shown = (Phase, Option<String>, Option<String>);

/// The account's state and the card's nodes.
#[derive(Default)]
pub struct View {
	/// `#signin`, the backdrop.
	root:      NodeId,
	/// The card whose content follows the phase.
	card:      NodeId,
	/// The window signs in (a desktop window, or a scenario said so).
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

/// Mounts the hidden sign-in card into `<body>`, after every other region.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div id="signin" class="tn-signin" hidden on:keydown={key}>
			<div ref=card class="tn-signin-card" role="dialog" aria-modal="true" aria-labelledby="signin-title"/>
		</div>
	);
	app.account.root = r.root;
	app.account.card = r.card;
}

/// Whether the sign-in card shows (the rest of the window is out of reach).
pub fn is_shown(app: &Tern) -> bool {
	app.account.phase != Phase::Off
}

/// Whether a window that signs in is signed in (the palette offers signing
/// out).
pub const fn signed_in(app: &Tern) -> bool {
	app.account.applies && app.account.signed_in
}

/// Whether a window that signs in is signed out (the palette offers
/// signing in).
pub const fn signed_out(app: &Tern) -> bool {
	app.account.applies && !app.account.signed_in
}

/// Who a signed-in window is signed in as (`@username`, else the email or
/// name, else "Stencil account"): the tab bar's own avatar.
pub fn signed_in_as(app: &Tern) -> Option<&str> {
	signed_in(app).then(|| app.account.handle.as_deref().unwrap_or("Stencil account"))
}

/// The profile picture of the account a signed-in window is signed in as,
/// when it has one: the tab bar's own avatar shows it.
pub fn picture(app: &Tern) -> Option<&Source> {
	app.account.picture.as_ref().filter(|_| signed_in(app))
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

/// Shows the card for the phase, rebuilding it when what it shows changed;
/// takes focus when it appears and gives it back when it goes.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("signin_sync").entered();
	let key = (app.account.phase.clone(), app.account.handle.clone(), app.account.url.clone());
	if app.account.shown.as_ref() == Some(&key) {
		return;
	}
	let was = app
		.account
		.shown
		.as_ref()
		.is_some_and(|(p, ..)| *p != Phase::Off);
	app.account.shown = Some(key);
	let (root, html) = (app.account.root, app.ui.root());
	if app.account.phase == Phase::Off {
		app.ui.set_attr(root, "hidden", "");
		app.ui.remove_class(html, "tn-signin-open");
		if was {
			super::stage::focus_grid(app);
		}
		return;
	}
	if !was {
		palette::close(app);
		menus::close(app);
	}
	app.ui.remove_attr(root, "hidden");
	app.ui.add_class(html, "tn-signin-open");
	let primary = build(app);
	app.ui.focus(primary);
}

/// The issuer host the sign-in goes through (`auth.stencil.so`).
fn issuer(app: &Tern) -> String {
	let url = app.account.url.clone().unwrap_or_else(origin);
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
	let phase = app.account.phase.clone();
	let handle = app.account.handle.clone();
	let issuer = issuer(app);
	let ui = &mut app.ui;
	let card = app.account.card;
	ui.clear_children(card);
	let head = |ui: &mut stencil_ui::Ui<Tern>, tone: &str, icon: Icon, pill: &str| {
		let r = ui!(ui, card =>
			<div class="tn-signin-head">
				<span ref=mark class="tn-signin-mark" aria-hidden="true"/>
				<span class="tn-signin-pill">{pill.to_owned()}</span>
			</div>
		);
		for tone in tone.split(' ') {
			ui.add_class(r.mark, tone);
		}
		Component::<Tern>::mount(icon, ui, r.mark);
	};
	let body = |ui: &mut stencil_ui::Ui<Tern>, title: &str, lead: String| {
		ui!(ui, card =>
			<h1 id="signin-title" class="tn-signin-t">{title.to_owned()}</h1>
		);
		ui!(ui, card => <p class="tn-signin-s">{lead}</p>);
	};
	let close = |ui: &mut stencil_ui::Ui<Tern>| {
		ui!(ui, card =>
			<button class="tn-signin-x" aria-label="Close" title="Close" on:click={|app: &mut Tern, _| dismiss(app)}><i:x/></button>
		);
	};
	let by = |ui: &mut stencil_ui::Ui<Tern>| {
		ui!(ui, card =>
			<div class="tn-signin-by">
				"Stencil account"<span class="sep" aria-hidden="true">"·"</span><span class="host">{issuer.clone()}</span>
			</div>
		);
	};
	match phase {
		Phase::Off => card,
		Phase::Welcome => {
			head(ui, "brand", Icon::Tern, "Welcome");
			body(
				ui,
				"Sign in to Stencil",
				String::from(
					"Tern works without an account. Signed in, it keeps itself up to date and sends \
					 work to Stencil Cloud. You can sign in later from the palette.",
				),
			);
			let r = ui!(ui, card =>
				<div class="tn-signin-acts">
					<Button ref=go accent icon={Some(Icon::LogIn)} label="Sign in with Stencil"
						on:click={|app: &mut Tern, _| sign_in(app, false)}/>
				</div>
			);
			by(ui);
			close(ui);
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
				<div class="tn-signin-wait" role="status">
					<StatusDot state={DotState::Live}/>"Waiting for your browser…"
				</div>
			);
			let r = ui!(ui, card =>
				<div class="tn-signin-acts">
					<button ref=cancel class="btn" on:click={|app: &mut Tern, _| cancel(app)}>"Cancel"<Kbd key="esc"/></button>
				</div>
			);
			ui!(ui, card =>
				<div class="tn-signin-alt">
					"Browser didn't open?"
					<button class="tn-signin-link" title="Open the sign-in page again" on:click={|app: &mut Tern, _| reopen(app)}>
						"Open the page again"<i:open/>
					</button>
				</div>
			);
			by(ui);
			r.cancel
		},
		Phase::Waitlisted => {
			head(ui, "wait", Icon::Clock, "On the waitlist");
			ui!(ui, card => <h1 id="signin-title" class="tn-signin-t">"You're on the waitlist"</h1>);
			let lead = ui!(ui, card => <p class="tn-signin-s"/>).root;
			match handle {
				Some(h) => {
					ui!(ui, lead => <span class="who">{h}</span>);
					ui.append_text(lead, " doesn't have beta access yet.");
				},
				None => {
					ui.append_text(lead, "This Stencil account doesn't have beta access yet.");
				},
			}
			ui.append_text(
				lead,
				" Tern works without it, but updates and Stencil Cloud wait until you're in.",
			);
			let r = ui!(ui, card =>
				<div class="tn-signin-acts">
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
				<div class="tn-signin-alt">
					"Access on another account?"
					<button class="tn-signin-link" title="Sign in with another Stencil account" on:click={|app: &mut Tern, _| sign_in(app, true)}>
						"Use another account"
					</button>
				</div>
			);
			by(ui);
			close(ui);
			r.join.root
		},
		Phase::Failed(message) => {
			head(ui, "bad", Icon::Warn, "Not signed in");
			body(
				ui,
				"Couldn't sign in",
				String::from("Tern couldn't finish signing you in to Stencil."),
			);
			ui!(ui, card => <div class="tn-signin-err">{message}</div>);
			let r = ui!(ui, card =>
				<div class="tn-signin-acts">
					<Button ref=retry accent icon={Some(Icon::LogIn)} label="Try again"
						on:click={|app: &mut Tern, _| sign_in(app, false)}/>
				</div>
			);
			by(ui);
			close(ui);
			r.retry.root
		},
	}
}

/// The card's keys: nothing reaches the document's shortcuts.
///
/// Tab and ⇧Tab cycle its buttons; Esc cancels a sign-in being waited for
/// and closes the card otherwise. The document's listener (`keys`) hands
/// them over when nothing in the card has focus.
pub fn key(app: &mut Tern, ev: &mut Event) {
	match ev.key {
		Some(Key::Tab) => {
			let root = app.account.root;
			stencil_kit::focus::cycle(&mut app.ui, root, !ev.mods.shift);
			ev.prevent();
		},
		Some(Key::Escape) => {
			if app.account.phase == Phase::Waiting {
				cancel(app);
			} else {
				dismiss(app);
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
		app.account.phase = Phase::Failed(String::from("Signing in needs Tern for the desktop."));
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
		app.account.handle = None;
		app.account.picture = None;
	}
	let Some(worker) = &app.account.worker else {
		app.account.phase =
			Phase::Failed(String::from("Tern isn't ready to sign in yet. Try again in a moment."));
		return;
	};
	app.account.flow += 1;
	match Flow::start(app.account.flow, &account::origin(), prompt_login) {
		Ok(flow) => {
			let url = flow.url().to_owned();
			app.account.cancel = Some(flow.canceller());
			worker.sign_in(flow);
			app.system.open_url(url.clone());
			app.account.url = Some(url);
			// Trying again after a failure goes back where that sign-in began.
			if !matches!(app.account.phase, Phase::Failed(_) | Phase::Waiting) {
				app.account.before = app.account.phase.clone();
			}
			app.account.phase = Phase::Waiting;
		},
		Err(e) => {
			tracing::warn!(error = %e, "cannot listen for account sign in");
			app.account.phase =
				Phase::Failed(format!("Tern couldn't listen for the browser on 127.0.0.1: {e}"));
		},
	}
}

/// Gives up the sign-in being waited for, if any.
fn stop_waiting(app: &mut Tern) {
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	if let Some(cancel) = app.account.cancel.take() {
		cancel.store(true, Ordering::Relaxed);
	}
	app.account.url = None;
}

/// Cancels the sign-in being waited for: back to where it started (the
/// card closes when that was the palette).
pub fn cancel(app: &mut Tern) {
	stop_waiting(app);
	app.account.phase = std::mem::take(&mut app.account.before);
	app.render();
}

/// Closes the card (its ×, Esc), signed out.
fn dismiss(app: &mut Tern) {
	app.account.before = Phase::Off;
	app.account.phase = Phase::Off;
	app.render();
}

/// Opens the authorize page of the sign-in being waited for again.
fn reopen(app: &mut Tern) {
	if let Some(url) = app.account.url.clone() {
		app.system.open_url(url);
	}
}

/// Asks the worker to sign out. The account remains visible until its
/// stored session was deleted; revocation afterward is best effort.
pub fn sign_out(app: &mut Tern) {
	tracing::debug!("account sign out requested");
	if !signed_in(app) {
		return;
	}
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	if let Some(worker) = &app.account.worker {
		if let Err(error) = worker.sign_out() {
			sign_out_finished(app, Err(error));
			app.render();
		}
		return;
	}
	sign_out_finished(app, Err(String::from("The account worker is not running.")));
	app.render();
}

/// Applies an explicit sign-out's deletion result, not a network check.
fn sign_out_finished(app: &mut Tern, outcome: Result<(), String>) {
	match outcome {
		Ok(()) => {
			app.account.signed_in = false;
			app.account.handle = None;
			app.account.picture = None;
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, "Signed out of Stencil", "");
		},
		Err(error) => {
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				"Couldn't sign out of Stencil",
				&error,
			);
		},
	}
}

/// A desktop window's launch: it signs in, once the account worker read
/// the stored session ([`attach`], [`loaded`]); the store may first ask to
/// unlock its keyring, which must not hold up the window.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn launch(app: &mut Tern) {
	app.account.applies = true;
	app.account.secrets = Some(stencil_secrets::secrets());
}

/// Starts the account worker once the window can be woken, reading the
/// stored session first.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn attach(app: &mut Tern, wake: stencil_thread::Wake) {
	let acct = &mut app.account;
	if !acct.applies || acct.worker.is_some() {
		return;
	}
	let Some(secrets) = acct.secrets.clone() else {
		return;
	};
	match Worker::start(secrets, wake) {
		Ok(worker) => {
			worker.load();
			acct.worker = Some(worker);
		},
		Err(e) => tracing::error!(error = %e, "cannot start account worker"),
	}
}

/// Applies the stored session the worker read: one with a token signs the
/// window in (refreshed in the background once a day old), one without
/// (access was withdrawn) only remembers who it was. None on the first
/// start offers signing in, unless a sign-in already began. A store that
/// would not hand it over (a keyring left locked) leaves the window signed
/// out, and the first start for a later launch.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn loaded(app: &mut Tern, read: Result<Option<Stored>, String>) {
	// A saved sign-in, or none, puts the first start behind.
	let first = read.is_ok() && first_start();
	let acct = &mut app.account;
	match read {
		Ok(None) => {
			if first && acct.phase == Phase::Off {
				acct.phase = Phase::Welcome;
			}
		},
		Ok(Some(stored)) => {
			acct.handle = stored.account.handle();
			acct.picture = picture_of(&stored.account);
			if stored.refresh_token.is_some() {
				acct.signed_in = true;
				if stored.is_stale(account::now())
					&& let Some(worker) = &acct.worker
				{
					worker.check();
				}
			}
		},
		Err(e) => tracing::warn!(error = %e, "cannot read saved sign in"),
	}
}

/// Records Tern's first start (`welcomed` in the state directory): whether
/// this is it. Concurrent launches agree on one; a state directory Tern
/// can't write counts as past it, so the card never offers itself at every
/// launch.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn first_start() -> bool {
	let Some(dir) = crate::daemon::state_dir() else {
		return false;
	};
	let path = dir.join(WELCOMED);
	match fs::create_dir_all(&dir).and_then(|()| File::create_new(&path)) {
		Ok(_) => true,
		Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
		Err(e) => {
			tracing::warn!(path = %path.display(), error = %e, "cannot record first start");
			false
		},
	}
}

/// How other threads (the updater) get access tokens for Stencil services:
/// `None` until the account worker runs, and in windows that never sign in.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn access(app: &Tern) -> Option<account::Access> {
	app.account.worker.as_ref().map(Worker::access)
}

/// Applies what the account worker found.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn poll(app: &mut Tern) {
	let events = app.account.worker.as_ref().map_or_default(Worker::poll);
	if events.is_empty() {
		return;
	}
	for event in events {
		match event {
			// A check only speaks for the session it checked: one signed
			// out meanwhile stays so.
			account::Event::Checked(check) if app.account.signed_in => match check {
				Check::Refreshed(account) => {
					app.account.handle = account.handle();
					app.account.picture = picture_of(&account);
				},
				Check::Denied => {
					app.account.signed_in = false;
					let who = app.account.handle.as_deref().unwrap_or("This account");
					let why = format!("{who} no longer has Tern access");
					stencil_kit::toast_level(
						&mut app.ui,
						ToastLevel::Info,
						"Signed out of Stencil",
						&why,
					);
				},
				Check::SignedOut => {
					app.account.signed_in = false;
					app.account.handle = None;
					app.account.picture = None;
					stencil_kit::toast_level(
						&mut app.ui,
						ToastLevel::Info,
						"Signed out of Stencil",
						"Sign in again from the palette",
					);
				},
				Check::Unreachable(_) => {
					tracing::warn!("cannot check account session; kept");
				},
			},
			account::Event::Loaded(read) => loaded(app, read),
			account::Event::SignedOut(outcome) => sign_out_finished(app, outcome),
			account::Event::SignIn { flow, outcome } if flow == app.account.flow => {
				finished(app, outcome);
			},
			account::Event::Checked(_) | account::Event::SignIn { .. } => {},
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
			app.account.signed_in = true;
			app.account.handle = account.handle();
			app.account.picture = picture_of(&account);
			let who = app.account.handle.clone().unwrap_or_default();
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
	app.account.cancel = None;
	app.account.url = None;
	app.account.phase = phase;
}

/// The account and its card for `state`.
pub fn state(app: &Tern) -> Value {
	let error = match &app.account.phase {
		Phase::Failed(message) => Some(message.clone()),
		_ => None,
	};
	json!({
		"applies": app.account.applies,
		"phase": app.account.phase.name(),
		"signed_in": app.account.signed_in,
		"handle": app.account.handle,
		"error": error,
	})
}

/// The `account` world command: puts the account and its sign-in card in
/// a state (as if this were a desktop window), without the network.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Shows the first start's sign-in card, signed out.
	#[op("account welcome")]
	Welcome,
	/// Signs out with the card closed: the palette offers signing in.
	#[op("account signed-out")]
	SignedOut,
	/// Shows the sign-in card waiting for the browser's sign-in.
	#[op("account waiting")]
	Waiting,
	/// Shows the sign-in card's waitlist for the username, if given.
	#[op("account waitlisted [{name}]")]
	Waitlisted(Option<String>),
	/// Shows the sign-in card failed with the message.
	#[op("account failed {message}")]
	Failed(String),
	/// Signs in as the username (`ada` when not given), with the picture
	/// file as its avatar.
	///
	/// The card closes; the palette offers signing out and the tab bar's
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
	/// Puts the account in the state and settles.
	///
	/// # Errors
	/// None: every state applies.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		stop_waiting(app);
		let acct = &mut app.account;
		acct.applies = true;
		let handle = |name: &Option<String>| {
			name
				.as_ref()
				.map(|n| format!("@{}", n.trim_start_matches('@')))
		};
		match self {
			Self::Welcome | Self::SignedOut => {
				acct.signed_in = false;
				acct.handle = None;
				acct.picture = None;
				acct.before = Phase::Off;
				acct.phase = if *self == Self::Welcome {
					Phase::Welcome
				} else {
					Phase::Off
				};
			},
			Self::Waiting => {
				acct.signed_in = false;
				acct.url = Some(format!("{}/oauth/authorize?client_id=tern", origin()));
				acct.before = Phase::Welcome;
				acct.phase = Phase::Waiting;
			},
			Self::Waitlisted(name) => {
				acct.signed_in = false;
				acct.handle = handle(name);
				acct.picture = None;
				acct.phase = Phase::Waitlisted;
			},
			Self::Failed(message) => {
				acct.signed_in = false;
				acct.phase = Phase::Failed(message.clone());
			},
			Self::SignedIn { name, picture } => {
				acct.signed_in = true;
				acct.handle = handle(name).or_else(|| Some(String::from("@ada")));
				acct.picture = picture
					.as_ref()
					.map(|file| Source::File(file.path().to_owned()));
				acct.phase = Phase::Off;
			},
		}
		app.render();
		Ok(Settle::After(450.0))
	}
}
