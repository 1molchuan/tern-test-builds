//! Links to agent chats: omp's, and Tern's own for the other agents.
//!
//! Copy link to chat (a chat's pane menu, its tab's menu, the palette,
//! ⌥⇧⌘C) puts `tern://omp?…` ([`Link`]) on the clipboard: as text,
//! and as a link named after the chat for notes that keep rich text. The
//! link names the session the chat reported (the file `omp --resume` takes,
//! or the `<agent>:<session>` `tern acp --resume` does, with the folder it
//! works in, where its agent finds it) and the pane it ran in, by its
//! daemon's id, with its host by name when that is not this machine. Every
//! chat's link starts with `tern://omp`, so an older Tern still finds the
//! pane of another agent's.
//!
//! The system hands Tern the link when it is opened later ([`open_url`]),
//! often as it launches Tern: the link then waits for what it names
//! ([`open_held`]), this machine's daemon and, for a session on another
//! host, that host's daemon attached with its panes listed, so the session
//! the launch restores there does not stay in front; a host that cannot be
//! reached says so. Tern comes forward on the pane running that session,
//! wherever its tab moved since: in this window, else (a session on this
//! machine) in the one the daemon says holds it, which a worker asks it to
//! show ([`Show::Pane`]). Once no pane runs the session any more, it resumes
//! in a new tab in a session on its host, once the user agrees: any page or
//! document can offer the link ([`super::ask::resume_session`]). A session
//! omp keeps on this machine (its file is in omp's own sessions folder,
//! where nothing from outside puts one) resumes without the question;
//! another agent's always asks, as Tern does not read where the agents keep
//! theirs. A link that names no session (a chat that never reported one)
//! finds the pane it ran in while that still shows a chat.
//!
//! Links to panes and tabs ([`super::jump`]) wait, find their host and look
//! through this machine's other windows the same way ([`open_place`]).

use std::{
	collections::BTreeSet,
	io,
	path::{Path, PathBuf},
};

use flume::{Receiver, TryRecvError};
use stencil_i18n::tr;
use stencil_kit::ToastLevel;
use stencil_window::ClipboardData;

use super::{Tern, jump, services::Capability};
use crate::{
	daemon::{
		client::Client,
		script::Script,
		wire::{ClientKind, PaneInfo, Show},
	},
	session::{
		Launch, Pane,
		hosts::{self, HostId, LOCAL},
		orchestration::api::{self, Kept},
		shell_events::SessionHandle,
	},
	themes,
};

/// What a link starts with: Tern's scheme and the `omp` host.
const PREFIX: &str = "tern://omp";
/// The link format's version (`v`).
const VERSION: &str = "1";
/// The longest link read.
const MAX_LINK: usize = 8 << 10;

/// A link to a chat: `tern://omp?v=1&pane=<id>[&session=<session>]`
/// `[&cwd=<folder>][&host=<name>]` (query values form-encoded).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
	/// The pane the session ran in, as its daemon numbers it.
	pub pane:    u64,
	/// The session, when the chat reported it.
	pub session: Option<SessionHandle>,
	/// The folder another agent's chat works in: its agent looks its session
	/// up there.
	pub cwd:     Option<String>,
	/// The host the session ran on, by name; `None`: this machine.
	pub host:    Option<String>,
}

impl Link {
	/// Reads a link; `None` for anything but a well-formed `tern://omp` link
	/// of [`VERSION`] (unknown fields are skipped, a malformed session and a
	/// folder that is no absolute path are dropped).
	pub fn parse(url: &str) -> Option<Self> {
		let url = url.trim();
		if url.len() > MAX_LINK || !is_link(url) {
			return None;
		}
		let parsed = url::Url::parse(url).ok()?;
		let (mut version, mut pane, mut session, mut cwd, mut host) = (None, None, None, None, None);
		for (key, value) in parsed.query_pairs() {
			match &*key {
				"v" => version = Some(value.into_owned()),
				"pane" => pane = value.parse::<u64>().ok().filter(|&p| hosts::native(p) == p),
				"session" => session = SessionHandle::parse(&value).map(SessionHandle::owned),
				"cwd" => cwd = Some(value.into_owned()).filter(|dir| is_folder(dir)),
				"host" => host = Some(value.trim().to_owned()).filter(|h| !h.is_empty()),
				_ => {},
			}
		}
		if version.as_deref() != Some(VERSION) {
			return None;
		}
		Some(Self { pane: pane?, session, cwd, host })
	}

	/// The link as text.
	pub fn to_url(&self) -> String {
		let mut query = url::form_urlencoded::Serializer::new(String::new());
		query
			.append_pair("v", VERSION)
			.append_pair("pane", &self.pane.to_string());
		if let Some(session) = &self.session {
			query.append_pair("session", session.borrowed().text());
		}
		if let Some(cwd) = &self.cwd {
			query.append_pair("cwd", cwd);
		}
		if let Some(host) = &self.host {
			query.append_pair("host", host);
		}
		format!("{PREFIX}?{}", query.finish())
	}
}

/// Whether `dir` is an absolute path on some host, POSIX's or Windows'.
fn is_folder(dir: &str) -> bool {
	(dir.starts_with('/') || crate::pathlink::windows_absolute(dir).is_some())
		&& !dir.chars().any(char::is_control)
}

/// Whether `url` is meant as a session link (whatever is wrong with it):
/// `tern://omp` in any case, with or without a query.
fn is_link(url: &str) -> bool {
	let url = url.trim();
	url.get(..PREFIX.len())
		.is_some_and(|head| head.eq_ignore_ascii_case(PREFIX))
		&& matches!(url.as_bytes().get(PREFIX.len()), None | Some(b'?' | b'/'))
}

/// What a followed link leads to.
#[derive(Debug)]
enum Goal {
	/// A chat, by its session.
	Chat(Link),
	/// A pane or tab.
	Place(jump::Link),
}

impl Goal {
	/// The host it is on, by name; `None`: this machine.
	fn host(&self) -> Option<&str> {
		match self {
			Self::Chat(link) => link.host.as_deref(),
			Self::Place(link) => link.host.as_deref(),
		}
	}
}

/// The daemon lookups under way ([`open_url`] of a session, pane or tab not
/// in this window).
#[derive(Default)]
pub struct Lookups {
	/// Each worker's answer, with what it looked up.
	asks:  Vec<Receiver<(Goal, Found)>>,
	/// Links that came before what they name could show ([`open_held`]):
	/// while this machine's daemon could still replace the launch's tabs,
	/// or their host was on its way.
	held:  Vec<Goal>,
	/// The references of chats asked for as early (`tern://chat/REF`).
	chats: Vec<String>,
}

pub(in crate::view) fn install(app: &mut Tern) {
	app.subscribe(app.stage.root(), &[Capability::SessionLink], poll);
}

/// What the daemon said of a link's session, pane or tab.
enum Found {
	/// A window on this machine holds its pane and was asked to show it.
	Shown,
	/// No pane runs it any more, or nothing has its id.
	Gone,
	/// The daemon could not be asked, or no window took the ask.
	Failed(String),
}

/// Whether pane `pane` runs a chat a link can name: its program runs,
/// showing omp's chat or Tern's own, or having reported a session.
fn runs_chat(pane: &Pane) -> bool {
	pane.term.is_some() && (pane.shows_omp() || pane.chat_session().is_some())
}

/// The pane of the active tab a link names: the focused one when it runs
/// a chat, else the tab's first that does (Copy link to chat's from the tab
/// menu, the palette and its keys).
pub fn tab_pane(app: &Tern) -> Option<u64> {
	let tab = app.session.tab()?;
	std::iter::once(tab.focus)
		.chain(tab.root.leaves())
		.find(|&id| shows(app, id))
}

/// Whether pane `id` runs a chat a link can name (the pane menu offers
/// Copy link to chat).
pub fn shows(app: &Tern, id: u64) -> bool {
	app.session.pane(id).is_some_and(runs_chat)
}

/// Whether tab `id` has a pane running a chat (its tab menu offers
/// Copy link to chat).
pub fn tab_shows(app: &Tern, id: u64) -> bool {
	app.session
		.tab_by_id(id)
		.is_some_and(|tab| tab.root.leaves().into_iter().any(|pane| shows(app, pane)))
}

/// The link to pane `id`'s chat; `None` when it runs none.
fn link_of(app: &Tern, id: u64) -> Option<Link> {
	let pane = app.session.pane(id).filter(|p| runs_chat(p))?;
	let host = hosts::host_of(id);
	let session = pane.chat_session();
	Some(Link {
		pane:    hosts::native(id),
		session: session.map(SessionHandle::owned),
		cwd:     matches!(session, Some(SessionHandle::Acp(_)))
			.then(|| pane.dir.path.to_string_lossy().into_owned())
			.filter(|dir| is_folder(dir)),
		host:    (host != LOCAL)
			.then(|| app.session.host(host).map(|h| h.name.clone()))
			.flatten(),
	})
}

/// Copies the link to the active tab's chat ([`tab_pane`]): the
/// link as text, and a link named after the chat as HTML; a toast says so.
pub fn copy(app: &mut Tern) {
	let Some(id) = tab_pane(app) else {
		return;
	};
	let Some(link) = link_of(app, id) else {
		return;
	};
	let url = link.to_url();
	let name = app.session.pane(id).map_or_default(Pane::label);
	let html = format!("<a href=\"{}\">{}</a>", escape_html(&url), escape_html(&name));
	app.system.set_clipboard(ClipboardData {
		text: Some(url),
		html: Some(html),
		..ClipboardData::default()
	});
	let sub = if link.session.is_some() {
		name
	} else {
		tr!("stage.session_link.omp_has_not_named_its_session_yet").into_owned()
	};
	stencil_kit::toast(&mut app.ui, &tr!("stage.session_link.copied_link_to_session"), &sub);
}

/// `text` with HTML's markup characters escaped, for an element's text or a
/// quoted attribute.
fn escape_html(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	for c in text.chars() {
		match c {
			'&' => out.push_str("&amp;"),
			'<' => out.push_str("&lt;"),
			'>' => out.push_str("&gt;"),
			'"' => out.push_str("&quot;"),
			_ => out.push(c),
		}
	}
	out
}

/// Comes back to the chat, pane or tab a link names, which the system
/// opened; `false` for any other link.
pub fn open_url(app: &mut Tern, url: &str) -> bool {
	if jump::is_link(url) {
		match jump::Link::parse(url) {
			Some(link) => open_place(app, link),
			None => jump::malformed(app, url),
		}
		app.render();
		return true;
	}
	if !is_link(url) {
		return false;
	}
	if let Some(link) = Link::parse(url) {
		open(app, Goal::Chat(link));
	} else {
		tracing::warn!(url, "not a session link Tern takes");
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("stage.session_link.tern_can_t_open_this_link"),
			&tr!("stage.session_link.it_is_not_a_link_to_an"),
		);
	}
	app.render();
	true
}

/// Whether chats of some machine may still show by themselves.
fn arriving(app: &Tern) -> bool {
	let mut hosts = app.session.hosts().iter();
	!app.session.local_settled() || hosts.any(|host| app.session.host_arriving(host.id))
}

/// Opens the chat of an archived task again by its reference or the task's
/// ([`Kept`]), as a link to its session does; false when no such task was put
/// away. One asked for as Tern opens waits for the machines to list theirs.
pub(super) fn open_chat(app: &mut Tern, spec: &str) -> bool {
	if !spec.is_empty() && arriving(app) {
		app.desktop.session_links.chats.push(spec.to_owned());
		return true;
	}
	let Some(kept) = Kept::named(&app.session, spec) else {
		return false;
	};
	let session = kept.session.as_deref().and_then(SessionHandle::parse);
	let host = app
		.session
		.hosts()
		.iter()
		.find(|host| host.address() == kept.at);
	let host = host.map_or_else(|| kept.at.clone(), |host| host.name.clone());
	let Some(session) = session else {
		super::chat_link::gone(app, &tr!("stage.session_link.its_block_closed_and_omp_never_said"));
		return true;
	};
	let link = Link {
		// No pane has it any more; the session is what is looked for.
		pane:    0,
		session: Some(session.owned()),
		cwd:     Some(kept.cwd.to_string_lossy().into_owned()).filter(|dir| is_folder(dir)),
		host:    (!kept.at.is_empty()).then_some(host),
	};
	open(app, Goal::Chat(link));
	true
}

/// Brings Tern forward on the pane or tab `link` names, in this window or
/// another on this machine; a toast says when none has it.
pub(super) fn open_place(app: &mut Tern, link: jump::Link) {
	open(app, Goal::Place(link));
}

/// Brings Tern forward on the pane or tab `goal` leads to, asks the
/// daemon for it when this window holds none, else resumes the session it
/// names. A goal that cannot show yet waits ([`open_held`]).
fn open(app: &mut Tern, goal: Goal) {
	// A launch's link comes before the window attached: neither the daemon,
	// the tabs it keeps nor the hosts it reconnects were asked yet.
	if !app.session.local_settled() {
		app.desktop.session_links.held.push(goal);
		return;
	}
	let host = match goal.host() {
		None => LOCAL,
		Some(name) => {
			let Some(host) = app.session.hosts().iter().find(|h| h.name == name) else {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					&tr!("stage.session_link.not_connected_to", name = AsRef::<str>::as_ref(&name)),
					&tr!("stage.session_link.connect_to_it_in_this_window_then"),
				);
				return;
			};
			// Its sessions, the one the link names among them, show once its
			// daemon attached and listed its panes: the session a relaunch
			// shows there first must not stay in front.
			if app.session.host_arriving(host.id) {
				app.desktop.session_links.held.push(goal);
				return;
			}
			if host.link.client().is_none() {
				let why = host.link.state.describe();
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					&tr!("stage.session_link.couldn_t_reach", name = AsRef::<str>::as_ref(&name)),
					&why,
				);
				return;
			}
			host.id
		},
	};
	if go(app, host, &goal) {
		return;
	}
	// Another window may hold it, or this one before it heard of it.
	if host == LOCAL && app.session.attached() {
		ask_daemon(app, goal);
		return;
	}
	give_up(app, host, goal);
}

/// Brings Tern forward on what this window holds of `goal` on host `host`;
/// `false` when it holds none.
fn go(app: &mut Tern, host: HostId, goal: &Goal) -> bool {
	match goal {
		Goal::Chat(link) => {
			let Some(id) = find(app, host, link) else {
				return false;
			};
			super::notices::bring_forward(app, Some(id));
		},
		Goal::Place(link) => {
			let Some(place) = link.target.live(&app.session, host) else {
				return false;
			};
			place.go(app);
			super::notices::bring_forward(app, None);
		},
	}
	true
}

/// No window holds `goal`, which is on host `host`: a session resumes, a
/// pane or tab is gone.
fn give_up(app: &mut Tern, host: HostId, goal: Goal) {
	match goal {
		Goal::Chat(link) => resume(app, host, link),
		Goal::Place(link) => jump::gone(app, link.target),
	}
}

/// Follows the links [`open`] held back once this machine's daemon settled;
/// a link to another host's session waits on until that host attached and
/// listed its panes, or failed.
pub(in crate::view) fn open_held(app: &mut Tern) {
	if !app.desktop.session_links.chats.is_empty() {
		let more = arriving(app);
		let waits = |spec: &String| more && api::pane_called(&app.session, spec).is_err();
		let chats = std::mem::take(&mut app.desktop.session_links.chats);
		let (waiting, due): (Vec<_>, Vec<_>) = chats.into_iter().partition(waits);
		app.desktop.session_links.chats = waiting;
		for spec in due {
			super::chat_link::open_url(app, &super::chat_link::to(&spec));
		}
	}
	if app.desktop.session_links.held.is_empty() || !app.session.local_settled() {
		return;
	}
	let held = std::mem::take(&mut app.desktop.session_links.held);
	let count = held.len();
	for goal in held {
		open(app, goal);
	}
	// Only a link that went somewhere changed what shows; one still waiting
	// asks for no frame.
	if app.desktop.session_links.held.len() < count {
		app.render();
	}
}

/// The pane of this window on host `host` whose running chat has `link`'s
/// session (the pane it ran in first), else, for a link naming none, that
/// pane while it shows a chat.
fn find(app: &Tern, host: HostId, link: &Link) -> Option<u64> {
	let ran_in = hosts::tagged(host, link.pane);
	let mut panes = app
		.session
		.panes
		.iter()
		.filter(|p| hosts::host_of(p.id) == host && p.term.is_some());
	match &link.session {
		Some(session) => panes
			.filter(|p| p.chat_session() == Some(session.borrowed()))
			.min_by_key(|p| p.id != ran_in)
			.map(|p| p.id),
		None => panes
			.find(|p| p.id == ran_in && p.shows_omp())
			.map(|p| p.id),
	}
}

/// Asks this machine's daemon on a worker for the pane `goal` leads to and
/// has the window holding it show it; [`poll`] takes the answer.
fn ask_daemon(app: &mut Tern, goal: Goal) {
	let (tx, rx) = flume::bounded(1);
	let wake = app.service_wake(Capability::SessionLink);
	let spawned = stencil_thread::Builder::new("tern-session-link", stencil_thread::Qos::User)
		.spawn(move || {
			let _span = tracing::debug_span!("session_link_lookup").entered();
			let found = look_up(&goal);
			if tx.send((goal, found)).is_ok() {
				wake.wake();
			}
		});
	match spawned {
		Ok(_) => app.desktop.session_links.asks.push(rx),
		Err(error) => {
			tracing::warn!(%error, "cannot start the session link lookup");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("stage.session_link.couldn_t_find_the_session"),
				&error.to_string(),
			);
		},
	}
}

/// What this machine's daemon says of `goal`, having the window holding its
/// pane show it ([`Show::Pane`]: only command lines and the tray may ask, so
/// the worker connects as one). Blocks.
fn look_up(goal: &Goal) -> Found {
	let Some(socket) = crate::daemon::socket_path() else {
		return Found::Failed(
			tr!("stage.session_link.no_directory_for_the_daemon_s_socket").into_owned(),
		);
	};
	let client = match Client::connect_as(&socket, ClientKind::Cli, "") {
		Ok((client, _)) => client,
		Err(error) => return Found::Failed(error.to_string()),
	};
	let inspect = match client.inspect() {
		Ok(inspect) => inspect,
		Err(error) => return Found::Failed(error.to_string()),
	};
	let pane = match goal {
		Goal::Chat(link) => running(&inspect.panes, link),
		Goal::Place(link) => {
			let windows = inspect.clients.iter().filter_map(|c| c.window.as_deref());
			match pane_in(&socket, windows.collect(), link.target) {
				Ok(pane) => pane,
				Err(error) => return Found::Failed(error.to_string()),
			}
		},
	};
	let Some(pane) = pane else {
		return Found::Gone;
	};
	match client.show(Show::Pane(pane)) {
		Ok(true) => Found::Shown,
		Ok(false) => {
			Found::Failed(tr!("stage.session_link.no_tern_window_took_the_session").into_owned())
		},
		Err(error) => Found::Failed(error),
	}
}

/// The pane to show for `target` among the windows of keys `windows`, each
/// of which the daemon on `socket` answers for alone: a tab's focused pane,
/// else another whose program the daemon runs. Blocks.
///
/// # Errors
/// When the daemon stops answering.
fn pane_in(
	socket: &Path,
	windows: BTreeSet<&str>,
	target: jump::Target,
) -> io::Result<Option<u64>> {
	for key in windows {
		let window = Script::connect_in(socket, key)?.inspect();
		let found = match target {
			jump::Target::Pane(id) => window.panes.iter().any(|p| p.pane == id).then_some(id),
			jump::Target::Tab(id) => window
				.tree
				.sessions
				.iter()
				.flat_map(|s| &s.tabs)
				.find(|t| t.id == id)
				.and_then(|t| t.blocks.iter().filter(|b| b.live).max_by_key(|b| b.focused))
				.map(|b| b.id),
		};
		if found.is_some() {
			return Ok(found);
		}
	}
	Ok(None)
}

/// The pane among a daemon's `panes` whose program still runs `link`'s
/// session (the pane it ran in first), else, for a link naming none, that
/// pane while its program runs.
fn running(panes: &[PaneInfo], link: &Link) -> Option<u64> {
	let mut live = panes.iter().filter(|p| p.exited.is_none());
	match &link.session {
		Some(session) => live
			.filter(|p| p.chat_session() == Some(session.borrowed()))
			.min_by_key(|p| p.pane != link.pane)
			.map(|p| p.pane),
		None => live.find(|p| p.pane == link.pane).map(|p| p.pane),
	}
}

/// Takes the daemon's answers ([`ask_daemon`]): a session no pane runs any
/// more resumes here.
fn poll(app: &mut Tern) {
	let mut answers = Vec::new();
	app.desktop
		.session_links
		.asks
		.retain(|rx| match rx.try_recv() {
			Ok(answer) => {
				answers.push(answer);
				false
			},
			Err(TryRecvError::Empty) => true,
			Err(TryRecvError::Disconnected) => false,
		});
	for (goal, found) in answers {
		match found {
			Found::Shown => {},
			Found::Gone => give_up(app, LOCAL, goal),
			Found::Failed(error) => {
				tracing::warn!(%error, ?goal, "cannot look up a link in the daemon");
				let title = match goal {
					Goal::Chat(_) => tr!("stage.session_link.couldn_t_find_the_session"),
					Goal::Place(_) => tr!("stage.jump.couldn_t_find_it"),
				};
				stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &title, &error);
			},
		}
		app.render();
	}
}

/// Resumes `link`'s session in a new tab on host `host`
/// ([`resume_confirmed`]): at once when omp keeps its file on this machine
/// ([`kept_by_omp`]), else once the user agrees
/// ([`super::ask::resume_session`]). A toast says why when there is nothing
/// to resume.
fn resume(app: &mut Tern, host: HostId, link: Link) {
	let Some(session) = link.session else {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("stage.session_link.the_chat_is_gone"),
			&tr!("stage.session_link.its_block_closed_and_omp_never_said"),
		);
		return;
	};
	let handle = session.borrowed();
	if host == LOCAL && matches!(handle, SessionHandle::Omp(file) if kept_by_omp(app, file)) {
		resume_confirmed(app, host, handle, None);
	} else if resumable(app, host, handle, link.cwd.as_deref()).is_some() {
		let on = host_label(app, host);
		super::ask::resume_session(app, host, session, link.cwd, &on);
	}
}

/// Whether omp keeps session file `file` of this machine: it lies in the
/// sessions folder of omp's agent directory (the omp folder setting's, else
/// the environment's: [`themes::Source::find`]) or of the named profile
/// whose folder its path is in.
///
/// Only this user's programs write there, never a page or a download, so a
/// link to such a file needs no question.
fn kept_by_omp(app: &Tern, file: &str) -> bool {
	let profile = Path::new(file)
		.components()
		.skip_while(|c| c.as_os_str() != "profiles")
		.nth(1)
		.and_then(|c| c.as_os_str().to_str())
		.and_then(themes::Source::named);
	let agents = [themes::Source::find(&app.session.settings.omp_dir), profile];
	in_sessions(Path::new(file), agents.into_iter().flatten().map(|omp| omp.dir))
}

/// Whether `file` exists inside the `sessions` folder of one of the omp
/// agent directories `agents`, symbolic links and `..` resolved.
fn in_sessions(file: &Path, agents: impl IntoIterator<Item = PathBuf>) -> bool {
	let Ok(file) = file.canonicalize() else {
		return false;
	};
	agents.into_iter().any(|agent| {
		agent
			.join("sessions")
			.canonicalize()
			.is_ok_and(|sessions| file.starts_with(sessions))
	})
}

/// Resumes chat session `session` (another agent's in `cwd`) in a new tab
/// of a session on host `host`, the user having agreed to the link's
/// question or the link needing none.
///
/// The session is the current one when it is that host's; Tern is brought
/// forward. A toast says why when it no longer can.
pub fn resume_confirmed(
	app: &mut Tern,
	host: HostId,
	session: SessionHandle<&str>,
	cwd: Option<&str>,
) {
	let Some((space, launch)) = resumable(app, host, session, cwd) else {
		return;
	};
	if let Some(space) = space {
		app.session.switch_space(space);
	}
	app.session.new_tab_with(launch);
	stencil_kit::toast(
		&mut app.ui,
		&tr!("stage.session_link.resumed_the_session"),
		&tr!("stage.session_link.its_block_had_closed"),
	);
	super::notices::bring_forward(app, None);
}

/// How chat session `session` (another agent's in `cwd`) resumes on host
/// `host`: the session to switch to first (`None`: the current one) and
/// what its tab runs. `None`, a toast saying why, when the file or folder is
/// gone, the host has no session open in this window or Tern can't quote
/// for its shell.
fn resumable(
	app: &mut Tern,
	host: HostId,
	session: SessionHandle<&str>,
	cwd: Option<&str>,
) -> Option<(Option<u64>, Launch)> {
	let on = host_label(app, host);
	let fail = |app: &mut Tern, title: &str, why: &str| {
		stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, title, why);
	};
	let gone = match session {
		SessionHandle::Omp(file) => (!Path::new(file).is_file()).then_some(file),
		SessionHandle::Acp(_) => cwd.filter(|dir| !Path::new(dir).is_dir()),
	};
	if let Some(file) = gone.filter(|_| host == LOCAL) {
		fail(
			app,
			&tr!("stage.session_link.the_session_is_gone"),
			&tr!(
				"stage.session_link.is_no_longer_on",
				file = stencil_i18n::Arg::display(&file),
				on = AsRef::<str>::as_ref(&on),
			),
		);
		return None;
	}
	let space = if hosts::host_of(app.session.space) == host {
		None
	} else {
		let Some(space) = app.session.host_spaces(host).first().map(|s| s.id) else {
			let why = &tr!("stage.session_link.host_no_session");
			fail(app, &tr!("stage.session_link.couldn_t_resume_the_session"), why);
			return None;
		};
		Some(space)
	};
	let file = match session {
		SessionHandle::Omp(file) => file,
		// A session's id needs no quotes in any shell, and the host runs its
		// own Tern for `tern acp`.
		SessionHandle::Acp(id) => {
			return Some((space, Launch {
				cwd: cwd.map(PathBuf::from),
				command: Some(format!("tern acp --resume {id}")),
				..Launch::default()
			}));
		},
	};
	let shell = shell_on(app, host);
	let Some(line) = crate::cloud::resume_line(shell.as_deref(), file) else {
		let why = tr!(
			"stage.session_link.tern_doesn_t_know_how_s_shell",
			on = AsRef::<str>::as_ref(&on),
			file = stencil_i18n::Arg::display(&file),
		);
		fail(app, &tr!("stage.session_link.couldn_t_resume_the_session"), &why);
		return None;
	};
	Some((space, Launch { command: Some(line), ..Launch::default() }))
}

/// The login shell a new block on host `host` runs, as its setting names
/// it: this window's for this machine (empty: the baked one), a remote
/// host's as its daemon said. `None`, a shell Tern doesn't know, while a
/// remote host's is unknown, which its own default (an empty setting) is
/// too.
fn shell_on(app: &Tern, host: HostId) -> Option<String> {
	if host == LOCAL {
		return Some(app.session.settings.shell.clone());
	}
	let prefs = app.session.host(host)?.prefs.as_ref()?;
	let shell = &prefs.settings.as_ref()?.shell;
	(!shell.is_empty()).then(|| shell.clone())
}

/// How prose names host `host` mid-sentence: [`hosts::THIS_MACHINE`] or its
/// name.
fn host_label(app: &Tern, host: HostId) -> String {
	match app.session.host(host) {
		Some(h) if host != LOCAL => h.name.clone(),
		_ => hosts::this_machine().into_owned(),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A pane or tab another window of this machine holds is found by the
	/// daemon that numbered it, under that window's key.
	#[cfg(unix)]
	#[test]
	fn a_place_is_found_in_whichever_window_holds_it() {
		use std::{
			thread,
			time::{Duration, Instant},
		};

		use crate::settings::Settings;

		let dir = tempfile::tempdir().expect("tmp");
		let socket = crate::daemon::private_socket(dir.path());
		let path = socket.clone();
		stencil_thread::Builder::new("tern-daemon", stencil_thread::Qos::User)
			.spawn(move || crate::daemon::serve(&path))
			.expect("spawn");
		let deadline = Instant::now() + Duration::from_secs(5);
		let (client, welcome) = loop {
			match Client::connect_as(&socket, ClientKind::Window, "second") {
				Ok(attached) => break attached,
				Err(error) => assert!(Instant::now() < deadline, "no daemon: {error}"),
			}
			thread::sleep(Duration::from_millis(5));
		};
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(crate::session::Session::new(settings, dir.path().into(), true));
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		let host = app
			.session
			.attach_client("box", client, welcome)
			.expect("the window attaches");
		app.session.switch_host(host);
		app.render();
		let pane = hosts::native(app.session.focus_id().expect("a pane"));
		let tab = hosts::native(app.session.tab().expect("a tab").id);

		let find = |target| pane_in(&socket, BTreeSet::from(["", "second"]), target);
		while find(jump::Target::Tab(tab)).expect("the daemon answers") != Some(pane) {
			assert!(Instant::now() < deadline, "the window's tab never showed up");
			app.poll();
			app.session.publish();
			thread::sleep(Duration::from_millis(5));
		}
		assert_eq!(find(jump::Target::Pane(pane)).unwrap(), Some(pane));
		assert_eq!(find(jump::Target::Pane(tab)).unwrap(), None);
	}

	/// A link reads back as it was written, whatever its session and host
	/// hold; a link of another version, without a pane or not Tern's reads as
	/// none, and a session or folder that is not well formed is dropped.
	#[test]
	fn links_round_trip_and_reject_what_they_cannot_find() {
		let link = Link {
			pane:    42,
			session: Some(SessionHandle::Omp(String::from(
				"/Users/me/.omp/agent/sessions/a b&c/1_x.jsonl",
			))),
			cwd:     None,
			host:    Some(String::from("build box")),
		};
		assert_eq!(Link::parse(&link.to_url()), Some(link));
		let claude = Link {
			pane:    42,
			session: Some(SessionHandle::Acp(String::from("claude:0b9e-4f"))),
			cwd:     Some(String::from("/w/a b&c")),
			host:    None,
		};
		assert_eq!(Link::parse(&claude.to_url()), Some(claude));
		let injected = "tern://omp?v=1&pane=7&session=claude%3Aa%3Brm&cwd=..%2Fx";
		assert_eq!(Link::parse(injected).map(|l| (l.session, l.cwd)), Some((None, None)));
		let local = Link { pane: 7, session: None, cwd: None, host: None };
		assert_eq!(local.to_url(), "tern://omp?v=1&pane=7");
		assert_eq!(Link::parse("TERN://OMP?v=1&pane=7"), Some(local));
		assert_eq!(Link::parse("tern://omp?v=2&pane=7"), None);
		assert_eq!(Link::parse("tern://omp?v=1"), None);
		assert_eq!(Link::parse("tern://pair?v=1&pane=7"), None);
		assert!(!is_link("tern://ompx?v=1"));
		assert_eq!(
			Link::parse("tern://omp?v=1&pane=7&session=relative.jsonl").map(|l| l.session),
			Some(None)
		);
	}

	/// A link copied from another agent's chat names its session and folder:
	/// opened with the pane there it finds it, and once the pane is gone it
	/// runs that session again in that folder.
	#[test]
	fn another_agents_chat_comes_back_from_its_link() {
		let folder = tempfile::tempdir().expect("tmp");
		let mut app = Tern::new(crate::session::Session::new(
			crate::settings::Settings::default(),
			PathBuf::from("/tmp"),
			true,
		));
		let id =
			app.session
				.new_agent(folder.path().to_path_buf(), String::from("tern acp claude"), None);
		let mut screen = stencil_term::Screen::new(80, 24);
		// `claude:abc`.
		screen.feed(b"\x1b]1337;SetUserVar=tern_acp_session=Y2xhdWRlOmFiYw==\x07");
		let pane = app.session.pane_mut(id).expect("the chat");
		pane.term = Some(stencil_term::Terminal::remote(
			screen,
			crate::session::tests::Played,
			&stencil_term::Inbox::new(),
		));
		let link = Link::parse(&link_of(&app, id).expect("a link").to_url()).expect("reads back");
		assert_eq!(find(&app, LOCAL, &link), Some(id));

		app.session.close_pane(id);
		assert_eq!(find(&app, LOCAL, &link), None);
		let session = link.session.as_ref().expect("its session").borrowed();
		resume_confirmed(&mut app, LOCAL, session, link.cwd.as_deref());
		let pane = app.session.focus_id().and_then(|id| app.session.pane(id));
		let pane = pane.expect("a new tab");
		assert_ne!(pane.id, id);
		assert_eq!(pane.agent.command.as_deref(), Some("tern acp --resume claude:abc"));
		assert_eq!(pane.dir.path, folder.path());
	}

	/// A link to an archived task's chat runs its session again in the folder
	/// it worked in, once the user agrees; one there is none of says so.
	#[test]
	fn an_archived_tasks_chat_comes_back_from_its_link() {
		use crate::session::orchestration::{
			api::{By, Start},
			tests_tasks::{add_chat, prompt, reply, status},
		};
		let folder = tempfile::tempdir().expect("tmp");
		let mut s = crate::session::Session::new(
			crate::settings::Settings::default(),
			folder.path().to_path_buf(),
			true,
		);
		s.set_test_clock_ms(0);
		s.agents.offer(&["claude"]);
		let main = s.focus_id().expect("a pane");
		add_chat(&mut s, main, true);
		let parent = api::chat_ref(&mut s, main).expect("a chat");
		let by = By { home: LOCAL, me: Some(&parent) };
		let new = Start { agent: "claude".into(), prompt: "look".into(), ..Start::default() };
		let task = api::start(&mut s, by, new).expect("a task");
		let pane = api::pane_called(&s, task.chat.as_str()).expect("its chat");
		add_chat(&mut s, pane, true);
		let screen = s
			.pane_mut(pane)
			.unwrap()
			.term
			.as_mut()
			.unwrap()
			.screen_mut();
		// `claude:abc`.
		screen.feed(b"\x1b]1337;SetUserVar=tern_acp_session=Y2xhdWRlOmFiYw==\x07");
		s.poll();
		prompt(&mut s, pane, "p1", "look");
		status(&mut s, pane, "working");
		s.poll();
		reply(&mut s, pane, "r1", "seen");
		status(&mut s, pane, "done");
		s.poll();
		api::archive(&mut s, by, &task.id).expect("it ended");
		assert!(api::pane_called(&s, task.chat.as_str()).is_err());
		let kept = Kept::named(&s, task.chat.as_str()).expect("kept");
		assert_eq!(kept.session.as_deref(), Some("claude:abc"));

		let mut app = Tern::new(s);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		let panes = app.session.panes.len();
		assert!(!open_chat(&mut app, "zzzz"));
		assert_eq!(app.system.dialogs().count(), 0);
		assert!(open_chat(&mut app, task.chat.as_str()));
		assert_eq!(app.system.dialogs().count(), 1, "it asks before it runs anything");
		assert_eq!(app.session.panes.len(), panes);
	}

	/// Only a file that really lies in an agent directory's sessions folder
	/// is omp's: not one beside the folder, one reached through `..`, or one
	/// a symbolic link inside it points to.
	#[cfg(unix)]
	#[test]
	fn only_files_inside_a_sessions_folder_are_omps() {
		let tmp = tempfile::tempdir().expect("tmp");
		let agent = tmp.path().join("agent");
		let project = agent.join("sessions/project");
		std::fs::create_dir_all(&project).expect("a sessions folder");
		let outside = tmp.path().join("planted.jsonl");
		let kept = project.join("1_a.jsonl");
		for file in [&outside, &kept] {
			std::fs::write(file, "{}\n").expect("a session file");
		}
		let linked = project.join("2_link.jsonl");
		std::os::unix::fs::symlink(&outside, &linked).expect("a link");
		let omps = |file: &Path| in_sessions(file, [agent.clone()]);
		assert!(omps(&kept));
		assert!(!omps(&outside));
		assert!(!omps(&agent.join("sessions/../../planted.jsonl")), "`..` leaves the folder");
		assert!(!omps(&linked), "a link out of the folder");
		assert!(!omps(&project.join("gone.jsonl")), "no such file");
	}

	/// The daemon's pane running the session is found wherever it moved
	/// (the pane it ran in first); an ended one is not.
	#[test]
	fn the_running_pane_is_the_one_with_the_session() {
		let info = |pane, file: Option<&str>, exited| PaneInfo {
			pane,
			program: String::from("/bin/zsh"),
			args: Vec::new(),
			cwd: String::from("/tmp"),
			cols: 80,
			rows: 24,
			width: 0,
			height: 0,
			exited,
			identity: crate::daemon::identity::Identity::local(),
			keep_open: false,
			title: String::new(),
			followed: false,
			omp_session_file: file.filter(|f| f.starts_with('/')).map(str::to_owned),
			acp_session: file.filter(|f| !f.starts_with('/')).map(str::to_owned),
			quiet_ms: 0,
			working: false,
			hibernated: false,
			can_sleep: false,
			keep_awake: false,
			settled: false,
		};
		let file = "/s/1.jsonl";
		let omp = Some(SessionHandle::Omp(file.to_owned()));
		let link = Link { pane: 3, session: omp, cwd: None, host: None };
		let panes = [
			info(5, Some(file), None),
			info(3, Some("/s/2.jsonl"), None),
			info(8, Some("claude:abc"), None),
		];
		assert_eq!(running(&panes, &link), Some(5));
		let claude = Some(SessionHandle::Acp(String::from("claude:abc")));
		assert_eq!(running(&panes, &Link { session: claude, ..link.clone() }), Some(8));
		assert_eq!(running(&[info(5, Some(file), Some(0))], &link), None);
		let unnamed = Link { session: None, ..link };
		assert_eq!(running(&panes, &unnamed), Some(3));
	}
}
