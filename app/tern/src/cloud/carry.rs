//! The chats of a sent tab that aren't omp's: how their conversations travel,
//! out and back alike.
//!
//! The running chat hands over what was said in it
//! ([`tern_acpchat::carry`]); Tern reads no agent's own session files. An
//! agent whose command moves a session itself (`opencode session export` and
//! `import`, [`Cli`]) keeps its session; for the others the chat opens a new
//! one there on the same model and mode, with the conversation as its
//! context, and says so. Coming back, a conversation that goes on from the
//! one still here resumes that session and brings only what was said since
//! ([`settle`]). No sign-in travels: where the agent isn't installed or
//! signed in, its chat shows the conversation and says what is missing.

use std::{
	collections::BTreeMap,
	ffi::OsStr,
	fs,
	path::{Path, PathBuf},
	process::Command,
	time::{Duration, Instant},
};

use tern_acpchat::carry::{Carried, digest};

use super::{
	job::{Answer, Busy, QUIET_MS},
	machines::SentChat,
	pack::ChatRequest,
};
use crate::session::shell_events::parse_acp_session;

/// How long an agent's command may take.
const CLI_LIMIT: Duration = Duration::from_mins(2);

/// The largest session an agent's command may print.
const EXPORT_LIMIT: usize = 256 << 20;

/// A round of asking in which every chat answered this soon found them all
/// awake.
const AT_ONCE: Duration = Duration::from_secs(2);

/// How often [`rest`] looks at the chats.
const LOOK: Duration = Duration::from_secs(1);

/// The composer action that has a chat write its conversation to the file
/// it names.
pub const HAND_OVER: &str = "session.hand_over";

/// The file name of chat `index`'s conversation in a job directory.
pub(super) fn chat_name(index: usize) -> String {
	format!("chat-{index}.json")
}

/// The file name of chat `index`'s session as its agent exported it.
pub(super) fn export_name(index: usize) -> String {
	format!("chat-{index}.session.json")
}

/// What the UI calls the agent of the chat that reported
/// `<agent>:<session>`.
pub(super) fn agent_of(session: &str) -> &str {
	let id = session.split_once(':').map_or(session, |(agent, _)| agent);
	name_of(id)
}

/// What the UI calls agent `id`.
fn name_of(id: &str) -> &str {
	stencil_acp::catalog::BUILTINS
		.iter()
		.find(|agent| agent.id == id)
		.map_or(id, |agent| agent.name)
}

/// An agent's own command that exports and imports sessions: `OpenCode`'s.
#[derive(Clone, Debug)]
pub(super) struct Cli(pub(super) PathBuf);

impl Cli {
	/// Whether `agent` has one.
	pub(super) fn offered(agent: &str) -> bool {
		agent == "opencode"
	}

	/// `agent`'s here, when it has one and is installed.
	pub(super) fn find(agent: &str) -> Option<Self> {
		if !Self::offered(agent) {
			return None;
		}
		stencil_os::path::which(agent, &crate::agents::login_path(), None).map(Self)
	}

	/// Writes `session` to `file`.
	pub(super) fn export(&self, session: &str, file: &Path) -> Result<(), String> {
		let json = self.run(&["session", "export", "--standalone", session], None)?;
		serde_json::from_slice::<serde::de::IgnoredAny>(&json).map_err(|e| e.to_string())?;
		stencil_os::fs::private_files()
			.write(true)
			.create(true)
			.truncate(true)
			.open(file)
			.and_then(|mut out| std::io::Write::write_all(&mut out, &json))
			.map_err(|e| e.to_string())
	}

	/// Writes a copy of `session` under an id of its own to `file`: an import
	/// leaves a session whose id is already there as it is.
	pub(super) fn export_copy(&self, session: &str, file: &Path) -> Result<(), String> {
		let path = format!("/api/session/{session}/fork");
		let out = self.run(&["api", "--standalone", "post", &path, "--data", "{}"], None)?;
		let answer: serde_json::Value = serde_json::from_slice(&out).map_err(|e| e.to_string())?;
		let copy = answer
			.pointer("/data/id")
			.and_then(serde_json::Value::as_str)
			.filter(|id| usable(id))
			.ok_or("the fork has no id")?;
		self.export(copy, file)
	}

	/// Imports the session in `file` into folder `dir`; its id here.
	pub(super) fn import(&self, file: &Path, dir: &Path) -> Result<String, String> {
		// The session opens only in the folder it names, as a chat there sees it.
		let dir = &dir.canonicalize().map_err(|e| e.to_string())?;
		let args = [
			OsStr::new("session"),
			OsStr::new("import"),
			OsStr::new("--standalone"),
			OsStr::new("--directory"),
			dir.as_os_str(),
			file.as_os_str(),
		];
		let out = self.run(&args, Some(dir))?;
		let out = String::from_utf8_lossy(&out);
		// It exits 0 for a session it already had, too.
		out.lines()
			.find_map(|line| line.trim().strip_prefix("Imported session: "))
			.filter(|id| usable(id))
			.map(str::to_owned)
			.ok_or_else(|| out.trim().to_owned())
	}

	fn run(&self, args: &[impl AsRef<OsStr>], dir: Option<&Path>) -> Result<Vec<u8>, String> {
		let mut command = Command::new(&self.0);
		command.args(args).env_remove("OSC7577_TOKEN");
		if let Some(dir) = dir {
			command.current_dir(dir);
		}
		stencil_os::console::windowless(&mut command);
		stencil_os::bounded::output(command, None, Instant::now() + CLI_LIMIT, EXPORT_LIMIT)
			.map_err(|e| format!("{e:?}"))
	}
}

/// Whether an `OpenCode` session id can go in a command and a path.
fn usable(id: &str) -> bool {
	!id.is_empty()
		&& id
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A chat's files in a job directory.
#[derive(Debug)]
pub(super) struct Packed {
	/// Its conversation's file name.
	pub(super) carried: String,
	/// Its exported session's, when its agent exports them.
	pub(super) export:  Option<String>,
}

/// Packs `handed`, the `index`-th chat, into `dir`, once it ended.
pub(super) fn pack(
	dir: &Path,
	index: usize,
	handed: &Carried,
	cli: impl Fn(&str) -> Option<Cli>,
) -> Result<Packed, String> {
	let carried = chat_name(index);
	handed.write(&dir.join(&carried)).map_err(|e| {
		stencil_i18n::tr!(
			"daemon.cloud_carry.write",
			agent = name_of(&handed.agent),
			error = stencil_i18n::Arg::display(&e),
		)
	})?;
	let name = export_name(index);
	let export = (!handed.said.is_empty())
		.then(|| handed.session.as_deref().zip(cli(&handed.agent)))
		.flatten()
		.and_then(|(session, cli)| match cli.export(session, &dir.join(&name)) {
			Ok(()) => Some(name),
			Err(error) => {
				tracing::warn!(agent = %handed.agent, %error, "the agent exported no session");
				None
			},
		});
	Ok(Packed { carried, export })
}

/// Where conversations land: this computer's chats, or the machine's.
pub(super) struct Here<'a> {
	/// The chats' state directory.
	pub(super) state_dir: Option<PathBuf>,
	/// The login shell the panes run (empty: this user's).
	pub(super) shell:     &'a str,
	/// An agent's command that imports sessions.
	pub(super) cli:       &'a dyn Fn(&str) -> Option<Cli>,
}

impl Here<'_> {
	/// Imports `export` into `cwd` with `agent`'s command: the session's id
	/// here, `None` when that doesn't work out.
	pub(super) fn import(&self, agent: &str, export: Option<&Path>, cwd: &Path) -> Option<String> {
		let export = export?;
		let cli = (self.cli)(agent)?;
		cli.import(export, cwd)
			.inspect_err(|error| tracing::warn!(agent, %error, "the agent imported no session"))
			.ok()
	}

	/// Leaves `carried` for its chat; what the pane's shell is typed to open
	/// it.
	pub(super) fn leave(&self, carried: &Carried) -> Result<String, String> {
		let fail = |error: &dyn std::fmt::Display| {
			stencil_i18n::tr!(
				"daemon.cloud_carry.leave",
				agent = name_of(&carried.agent),
				error = stencil_i18n::Arg::display(&error),
			)
		};
		if parse_acp_session(&format!("{}:-", carried.agent)).is_none() {
			return Err(fail(&"no agent id"));
		}
		let state = self
			.state_dir
			.as_deref()
			.ok_or_else(|| fail(&"no state directory"))?;
		let token = carried.leave(state).map_err(|e| fail(&e))?;
		crate::daemon::typed_acp(self.shell, &[&carried.agent, "--carried", &token])
			.ok_or_else(|| fail(&"the shell can't be typed to"))
	}
}

/// Lands the conversation in `file`, and the session in `export`, on a fresh
/// machine: what the pane in `cwd` is typed.
pub(super) fn land(
	file: &Path,
	export: Option<&Path>,
	cwd: &Path,
	here: &Here<'_>,
) -> Result<String, String> {
	let mut carried = Carried::read(file).map_err(|e| {
		stencil_i18n::tr!(
			"daemon.cloud_carry.read",
			file = stencil_i18n::Arg::display(&file.display()),
			error = stencil_i18n::Arg::display(&e),
		)
	})?;
	carried.session = here.import(&carried.agent, export, cwd);
	carried.known = if carried.session.is_some() {
		carried.said.len()
	} else {
		0
	};
	here.leave(&carried)
}

/// A chat's conversation as it travels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Word {
	/// An omp's session file, which omp packs itself.
	Omp(String),
	/// What another agent's chat handed over.
	Carried(Carried),
}

impl Word {
	/// Whether it is the conversation of the chat that reported
	/// `<agent>:<session>`.
	pub(super) fn is_of(&self, session: &str) -> bool {
		let Self::Carried(carried) = self else {
			return false;
		};
		session.split_once(':').is_some_and(|(agent, id)| {
			agent == carried.agent && carried.session.as_deref() == Some(id)
		})
	}

	/// Whether both are of one conversation.
	fn same(&self, other: &Self) -> bool {
		match (self, other) {
			(Self::Omp(a), Self::Omp(b)) => a == b,
			(Self::Carried(a), Self::Carried(b)) => {
				a.agent == b.agent && a.session.is_some() && a.session == b.session
			},
			_ => false,
		}
	}
}

/// The conversations of a tab's chats, by pane.
pub(super) type Words<K> = BTreeMap<K, Word>;

/// Asks the chats for their conversations until what they hand over is their
/// last word: one that answered while another still woke may have gone on
/// since. Returns the last round's chats and every chat's last word: one that
/// is gone keeps the word it gave, unless its pane or its conversation has a
/// newer one.
///
/// `ask` asks every chat there is and returns them with their words once all
/// answered (it gets the earlier rounds'), `spoke` says whether one works or
/// wrote anything since it was asked, `rest` waits until none is mid-turn
/// ([`rest`]); each gets `cx`. With `now`, and once `rest` says so, turns are
/// cut where they stand, so a round that found everyone awake is the last.
pub(super) fn last_word<C, T, K: Ord, E>(
	cx: &mut C,
	mut now: bool,
	ask: impl Fn(&mut C, usize, &Words<K>) -> Result<(T, Words<K>), E>,
	spoke: impl Fn(&mut C, &T, Instant) -> Result<bool, E>,
	rest: impl Fn(&mut C) -> Result<bool, E>,
) -> Result<(T, Words<K>), E> {
	let mut words = Words::new();
	let mut round = 0;
	loop {
		let asked = Instant::now();
		let (chats, said) = ask(cx, round, &words)?;
		// A conversation that went on in another pane is there once.
		words.retain(|_, old| !said.values().any(|new| new.same(old)));
		words.extend(said);
		let last = if now {
			round > 0 || asked.elapsed() < AT_ONCE
		} else {
			!spoke(cx, &chats, asked)?
		};
		if last {
			return Ok((chats, words));
		}
		if !now {
			now = rest(cx)?;
		}
		round += 1;
	}
}

/// Waits until no chat is mid-turn, as `look` finds them, or the user says to
/// send now; whether they did.
///
/// Chats still at it after [`QUIET_MS`], so not ones that merely drew
/// something, have `ask` put the question. The transfer doesn't hang on it:
/// turns that end first go on without an answer. The question then stays
/// `open` into the next wait, where its answer still counts and no second
/// one is put beside it.
pub(super) fn rest<E>(
	answers: &flume::Receiver<Answer>,
	open: &mut bool,
	mut look: impl FnMut() -> Result<Option<Busy>, E>,
	mut ask: impl FnMut(Busy),
) -> Result<bool, E> {
	// Answers given since the last wait: "Wait" was about turns that ended.
	for answer in answers.try_iter() {
		*open = false;
		if answer == Answer::SendNow {
			return Ok(true);
		}
	}
	let since = Instant::now();
	let mut asked = false;
	loop {
		let settled = since.elapsed() >= Duration::from_millis(QUIET_MS);
		let Some(busy) = look()? else {
			return Ok(false);
		};
		if settled && !asked {
			asked = true;
			if !std::mem::replace(open, true) {
				ask(busy);
			}
		}
		// A window that is gone canceled the job, which `look` reports.
		if let Ok(answer) = answers.recv_timeout(LOOK) {
			*open = false;
			asked = true;
			if answer == Answer::SendNow {
				return Ok(true);
			}
		}
	}
}

/// Takes from the session a machine exported to `file` what it may do without
/// asking and the agent it runs as: that was decided for the machine, not
/// for this computer.
pub(super) fn disarm(file: &Path) -> Result<(), String> {
	let bytes = fs::read(file).map_err(|e| e.to_string())?;
	let mut session: serde_json::Value =
		serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
	let info = session
		.get_mut("info")
		.and_then(serde_json::Value::as_object_mut)
		.ok_or("the session has no info")?;
	for key in ["permissions", "agent"] {
		info.remove(key);
	}
	fs::write(file, session.to_string()).map_err(|e| e.to_string())
}

/// What the machines' file remembers of a conversation sent.
pub(super) fn sent(handed: &Carried) -> SentChat {
	SentChat {
		agent:   handed.agent.clone(),
		session: handed.session.clone(),
		mode:    handed.mode.clone(),
		said:    handed.said.len(),
		digest:  digest(&handed.said),
	}
}

/// The sessions of the conversations `handed` over (by pane) that their
/// agents can export.
pub(super) fn exports(handed: &[(usize, Carried)]) -> Vec<ChatRequest> {
	handed
		.iter()
		.filter(|(_, handed)| Cli::offered(&handed.agent) && !handed.said.is_empty())
		.filter_map(|(pane, handed)| {
			let session = handed.session.clone().filter(|id| usable(id))?;
			Some(ChatRequest { pane: *pane, agent: handed.agent.clone(), session })
		})
		.collect()
}

/// The session `handed` goes on in back here: the one it was `sent` from
/// (unless it is in another folder now, not `here`) if nothing was said
/// since, else the one its agent brought back, if any (`import`), else the
/// one it was sent from with what was said since as context, else a new one
/// with all of it.
///
/// `handed` is the machine's word. Its permission mode stays there: the chat
/// gets back the one it had here, else the agent's default.
pub(super) fn settle(
	handed: &Carried,
	sent: Option<&SentChat>,
	here: bool,
	import: impl FnOnce() -> Option<String>,
) -> Carried {
	let sent = sent.filter(|sent| sent.agent == handed.agent);
	let before = sent
		.filter(|sent| {
			here
				&& handed
					.said
					.get(..sent.said)
					.is_some_and(|said| digest(said) == sent.digest)
		})
		.and_then(|sent| Some((sent.session.clone()?, sent.said)))
		.filter(|(_, said)| *said > 0);
	let all = handed.said.len();
	let (session, known) = match before {
		Some((session, said)) if said == all => (Some(session), all),
		before => match (import(), before) {
			(Some(session), _) => (Some(session), all),
			(None, Some((session, said))) => (Some(session), said),
			(None, None) => (None, 0),
		},
	};
	let id = |id: &Option<String>| id.clone().filter(|id| plain_id(id));
	Carried {
		agent: handed.agent.clone(),
		session,
		cwd: None,
		model: id(&handed.model),
		effort: id(&handed.effort),
		mode: sent.and_then(|sent| sent.mode.clone()),
		said: handed.said.clone(),
		known,
	}
}

/// Whether `id` can be a model's or a thinking level's.
fn plain_id(id: &str) -> bool {
	(1..=256).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_graphic())
}

/// Removes a folder of conversations when dropped.
pub(super) struct Folder(pub(super) PathBuf);

impl Folder {
	/// A private temporary one.
	pub(super) fn temp() -> Result<Self, String> {
		super::capture::temp_dir().map(Self)
	}
}

impl Drop for Folder {
	fn drop(&mut self) {
		if let Err(error) = fs::remove_dir_all(&self.0) {
			tracing::debug!(dir = %self.0.display(), %error, "cannot remove handed over conversations");
		}
	}
}

/// A daemon whose panes run stand-ins for chats, which end or start a turn
/// when typed to.
#[cfg(all(test, unix))]
pub(super) mod lab {
	use stencil_encoding::base64::{Engine as _, STANDARD};
	use tern_acpchat::carry::{Said, Speaker};

	use super::*;
	use crate::daemon::{
		client::Client,
		wire::{ClientKind, Spawn},
	};

	/// What a stand-in does once typed a line: it quits, back to its shell.
	pub(in crate::cloud) const QUIT: &str =
		r"printf '\033]1337;SetUserVar=tern_acp_session=\007'; exec cat >/dev/null";

	/// What it does then: a turn that never ends.
	pub(in crate::cloud) const WORK: &str = "while :; do printf .; sleep 0.1; done";

	pub(in crate::cloud) struct Lab {
		pub(in crate::cloud) client: Client,
		pub(in crate::cloud) dir:    tempfile::TempDir,
	}

	impl Lab {
		/// With `chats` (session and what it does) in panes 1, 2, …, all at
		/// rest.
		pub(in crate::cloud) fn new(chats: &[(&str, &str)]) -> Self {
			let dir = tempfile::tempdir().unwrap();
			let socket = crate::daemon::private_socket(dir.path());
			let served = socket.clone();
			stencil_thread::Builder::new("tern-test-daemon", stencil_thread::Qos::User)
				.spawn(move || crate::daemon::serve(&served))
				.unwrap();
			let deadline = Instant::now() + Duration::from_secs(20);
			let pause = || {
				assert!(Instant::now() < deadline, "the daemon or its chats aren't ready");
				std::thread::sleep(Duration::from_millis(20));
			};
			let client = loop {
				match Client::connect_as(&socket, ClientKind::Window, "2") {
					Ok((client, _)) => break client,
					Err(_) => pause(),
				}
			};
			for (pane, (session, then)) in (1..).zip(chats) {
				let var = STANDARD.encode(session);
				client.start(Spawn {
					pane,
					cwd: dir.path().to_string_lossy().into_owned(),
					program: String::from("/bin/sh"),
					args: vec![
						String::from("-c"),
						format!(
							r"printf '\033]1337;SetUserVar=tern_acp_session={var}\007'; read -r _; {then}"
						),
					],
					cols: 80,
					rows: 24,
					theme: None,
					keep_open: false,
					prompt: None,
					plugin: None,
					limits: None,
					reopens: None,
					folder_of: None,
				});
			}
			let rests = |info: &crate::daemon::wire::PaneInfo| {
				info.chat_session().is_some() && info.quiet_ms >= QUIET_MS
			};
			loop {
				let panes = client.inspect().unwrap().panes;
				if panes.len() == chats.len() && panes.iter().all(rests) {
					break Self { client, dir };
				}
				pause();
			}
		}

		/// Types a line to `pane`.
		pub(in crate::cloud) fn poke(&self, pane: u64) {
			self.client.input(pane, b"\n");
		}
	}

	/// The conversation of `<agent>:<session>` after `turns` messages.
	pub(in crate::cloud) fn talk(session: &str, turns: usize) -> Carried {
		let (agent, id) = session.split_once(':').unwrap();
		Carried {
			agent: agent.to_owned(),
			session: Some(id.to_owned()),
			said: (0..turns)
				.map(|n| Said { by: Speaker::User, text: format!("{session} {n}") })
				.collect(),
			..Carried::default()
		}
	}

	/// The round of asking a file to hand over to is of.
	pub(in crate::cloud) fn round_of(file: &str) -> usize {
		let name = Path::new(file).file_name().unwrap().to_str().unwrap();
		name.split_once('-').unwrap().0.parse().unwrap()
	}
}

#[cfg(all(test, unix))]
mod tests {
	use std::cell::Cell;

	use super::{lab::talk, *};

	#[test]
	fn a_conversation_is_kept_once_wherever_it_went_on() {
		let said = |session, turns| Word::Carried(talk(session, turns));
		let omp = |file: &str| Word::Omp(file.to_owned());
		let rounds: [Words<u64>; 2] = [
			[
				(1, said("claude:a", 1)),
				(2, omp("/s/b.jsonl")),
				(3, said("codex:c", 1)),
				(4, omp("/s/d.jsonl")),
				(5, said("claude:e", 1)),
			]
			.into(),
			// The first's went on in pane 6, 2 and 3 run other chats by now, 4
			// and 5 quit.
			[(2, said("claude:f", 1)), (3, omp("/s/g.jsonl")), (6, said("claude:a", 2))].into(),
		];
		let (_, words) = last_word(
			&mut (),
			false,
			|(), round, _| Ok::<_, String>((round, rounds[round].clone())),
			|(), round, _| Ok(*round == 0),
			|()| Ok(false),
		)
		.unwrap();
		let kept: Words<u64> = [
			(2, said("claude:f", 1)),
			(3, omp("/s/g.jsonl")),
			(4, omp("/s/d.jsonl")),
			(5, said("claude:e", 1)),
			(6, said("claude:a", 2)),
		]
		.into();
		assert_eq!(words, kept);
	}

	#[test]
	fn only_a_chat_still_at_it_is_asked_about_and_its_question_once() {
		let (tx, answers) = flume::unbounded();
		let asked = Cell::new(0);
		let mut open = false;
		// Waits while the chats are busy for `ms`.
		let mut wait = |ms| {
			let since = Instant::now();
			rest(
				&answers,
				&mut open,
				|| {
					let busy = since.elapsed() < Duration::from_millis(ms);
					Ok::<_, String>(busy.then_some(Busy { count: 1, omp: false }))
				},
				|_| asked.set(asked.get() + 1),
			)
		};
		assert_eq!((wait(500), asked.get()), (Ok(false), 0), "it only drew something");
		assert_eq!((wait(2_500), asked.get()), (Ok(false), 1), "the turn ended by itself");
		assert_eq!((wait(2_500), asked.get()), (Ok(false), 1), "it is still on screen");
		tx.send(Answer::Wait).unwrap();
		assert_eq!((wait(2_500), asked.get()), (Ok(false), 2), "another turn");
		tx.send(Answer::SendNow).unwrap();
		assert_eq!((wait(60_000), asked.get()), (Ok(true), 2));
	}
}
