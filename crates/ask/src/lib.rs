//! `tern ask`: a question at the shell prompt, answered by omp in the pane.
//!
//! Tern's shell integration runs it for a line that starts with `?`
//! (`crates/term/shell`), as the command that line stands for: the rest of
//! the line is the question ([`Request::question`]), and a command the user
//! takes from the answer becomes the next prompt's line (written to
//! [`Request::out`], which the shell reads). An empty question (nushell's
//! `?` at an empty prompt) is asked for in the pane.
//!
//! omp runs in RPC mode (`omp`) on a fast model ([`MODEL`] with [`THINKING`]
//! thinking unless the request says otherwise), with read-only file tools and
//! one host tool, [`drive`], through which the model ends every turn: it asks
//! the user something, replies, or proposes a command. `transcript::Ask`
//! folds omp's frames and the user's answers into one transcript, which
//! `view` draws as a flow surface in Tern and `plain` prints anywhere else.
//!
//! ```text
//! ❯ ? find the biggest files here              the prompt line, as typed
//!   ✦ Thought for 1.2s ›                       italic while it streams
//!   ┌ ⌘ Lists the five largest files  [Use ⏎] ┐
//!   │ du -ah . | sort -rh | head -n 5          │
//!   └──────────────────────────────────────────┘
//!   [ Say what to change, or press Enter… ]    the dock, while it waits
//! ❯ du -ah . | sort -rh | head -n 5            the next prompt, once taken
//! ```

pub mod drive;
mod field;
mod i18n;
mod omp;
mod plain;
mod prompt;
mod transcript;
mod view;

use std::{io::Write as _, path::PathBuf, process::Command};

use serde_json::json;
use tern_sdk::{Font, Input, Options, Session, Surface, SurfaceOptions};

pub use self::transcript::End;
use self::{
	field::Field,
	omp::{Omp, Said},
	plain::Printer,
	transcript::{Ask, Phase},
	view::Msg,
};

/// The model omp answers with unless a request names another.
pub const MODEL: &str = "@smol";

/// The thinking level unless a request names another.
pub const THINKING: &str = "low";

/// The events omp streams (it drops the rest).
const EVENTS: &[&str] =
	&["message_start", "message_update", "tool_execution_start", "tool_execution_end"];

/// One question.
#[derive(Debug)]
pub struct Request {
	/// The question: the `?` line's text after the `?`. Empty asks for it in
	/// the pane.
	pub question: String,
	/// The omp command (Tern's or the user's); `None` when there is none.
	pub omp:      Option<Command>,
	/// The model ([`MODEL`] by default).
	pub model:    String,
	/// The thinking level ([`THINKING`] by default).
	pub thinking: String,
	/// The shell the line was typed in (`zsh`), which proposed commands are
	/// for.
	pub shell:    Option<String>,
	/// The last command run at that prompt.
	pub last:     Option<String>,
	/// The status the last command left.
	pub status:   Option<i32>,
	/// Where a command the user takes goes; `None` prints it.
	pub out:      Option<PathBuf>,
}

/// What can go wrong asking.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// The terminal failed under the surface.
	#[error("{0}")]
	Tsp(#[from] tern_sdk::Error),
	/// The command taken could not be handed over.
	#[error("cannot write the command to {path}: {source}")]
	Out {
		/// Where it was going.
		path:   PathBuf,
		/// Why it failed.
		source: std::io::Error,
	},
}

/// Asks `request`'s question: in a flow surface when the terminal speaks
/// TSP, as plain text otherwise, until the user takes a command, omp
/// replies, the user leaves or omp fails.
///
/// # Errors
/// The terminal failed, or the command taken could not be written to
/// [`Request::out`]. omp's own failures end the exchange as
/// [`End::Failed`], said in the pane.
pub fn run(mut request: Request) -> Result<End, Error> {
	let session = Session::<Msg>::connect(Options::new().app("tern-ask"))?;
	let waker = session.as_ref().and_then(Session::waker);
	let mut ask = Ask::new();
	let mut omp = start(&mut request, move || {
		if let Some(waker) = &waker {
			waker.wake();
		}
	})
	.map_err(|why| ask.fail(why))
	.ok();
	let question = request.question.trim();
	if !question.is_empty()
		&& let Some(omp) = &mut omp
	{
		omp.send(&ask.prompt(question, false));
	}
	let shell = request.shell.as_deref();
	match session {
		Some(session) => tsp(session, &mut ask, omp.as_mut(), shell, question)?,
		None => plain(&mut ask, omp.as_mut()),
	}
	drop(omp);
	let Phase::Over(end) = ask.phase else {
		return Ok(End::Dismissed);
	};
	if let End::Used(command) = &end {
		match &request.out {
			Some(path) => std::fs::write(path, command)
				.map_err(|source| Error::Out { path: path.clone(), source })?,
			None => {
				let _ = writeln!(std::io::stdout().lock(), "{command}");
			},
		}
	}
	Ok(end)
}

/// Starts omp for `request` (taking its command) and hands it the `drive`
/// tool.
fn start(request: &mut Request, wake: impl Fn() + Send + 'static) -> Result<Omp, String> {
	let Some(mut command) = request.omp.take() else {
		return Err(stencil_i18n::tr!("error.missing").into_owned());
	};
	let cwd = std::env::current_dir().unwrap_or_default();
	let system = prompt::system(&prompt::Context {
		shell:  request.shell.as_deref(),
		cwd:    &cwd,
		last:   request.last.as_deref(),
		status: request.status,
	});
	let args: Vec<String> = [
		"--mode",
		"rpc",
		"--no-session",
		"--no-title",
		"--no-skills",
		"--no-rules",
		"--no-extensions",
		"--no-lsp",
		"--no-context-files",
		"--no-tools",
		"--tools",
		"read,grep,glob",
		"--model",
		&request.model,
		"--thinking",
		&request.thinking,
		"--system-prompt",
		&system,
	]
	.map(String::from)
	.to_vec();
	command.current_dir(&cwd);
	let mut omp = Omp::start(command, &args, wake)
		.map_err(|e| stencil_i18n::tr!("error.start", error = e.to_string()))?;
	omp.send(&json!({ "type": "set_host_tools", "tools": [drive::definition()] }));
	omp.send(&json!({ "type": "set_event_filter", "events": EVENTS, "messageUpdates": "delta" }));
	Ok(omp)
}

/// Applies what omp said.
fn hear(ask: &mut Ask, omp: &mut Omp, said: Said) {
	match said {
		Said::Frame(frame) => {
			if let Some(answer) = ask.frame(&frame) {
				omp.send(&answer);
			}
		},
		Said::Ended(why) => ask.fail(why),
	}
}

/// Hides the grid's cursor, which would blink on the row under the surface.
const HIDE_CURSOR: &[u8] = b"\x1b[?25l";
/// Shows it again for the shell.
const SHOW_CURSOR: &[u8] = b"\x1b[?25h";

/// The exchange in a flow surface, until it is over.
fn tsp(
	mut session: Session<Msg>,
	ask: &mut Ask,
	omp: Option<&mut Omp>,
	shell: Option<&str>,
	question: &str,
) -> Result<(), Error> {
	let title = if question.is_empty() {
		String::from("?")
	} else {
		format!("? {question}")
	};
	let sf = session.open(
		SurfaceOptions::flow()
			.role("ask")
			.title(title)
			.font(Font::Sans),
	)?;
	session.write_raw(HIDE_CURSOR)?;
	let exchanged = exchange(&mut session, sf, ask, omp, shell);
	let shown = session.write_raw(SHOW_CURSOR);
	exchanged?;
	shown?;
	session.close()?;
	Ok(())
}

/// Runs the exchange in surface `sf` until it is over.
fn exchange(
	session: &mut Session<Msg>,
	sf: Surface,
	ask: &mut Ask,
	mut omp: Option<&mut Omp>,
	shell: Option<&str>,
) -> Result<(), Error> {
	session.stylesheet(sf, "ask", Some(view::CSS))?;
	let mut field = Field::default();
	let mut focused = false;
	loop {
		if let Some(omp) = omp.as_deref_mut() {
			while let Ok(said) = omp.said().try_recv() {
				hear(ask, omp, said);
			}
		}
		let typing =
			matches!(ask.phase, Phase::Prompting | Phase::Answering { .. } | Phase::Deciding { .. });
		if session.is_open(sf) {
			session.render(sf, view::view(ask, &field, shell))?;
			if typing != focused {
				session.focus(sf, typing.then_some(view::FIELD))?;
				focused = typing;
			}
		}
		if ask.over() {
			break;
		}
		let Some(input) = session.next(None)? else {
			continue;
		};
		let frame = match input {
			Input::Key(key) => {
				if key.is("ctrl+c") || (key.is("ctrl+d") && field.text.is_empty()) {
					ask.dismiss();
					None
				} else if key.is("escape") {
					if field.text.is_empty() || ask.phase == Phase::Working {
						ask.dismiss();
					} else {
						field.take();
					}
					None
				} else if !typing {
					None
				} else if key.is("enter") {
					ask.submit(&field.take())
				} else {
					field.key(&key);
					None
				}
			},
			Input::Msg(Msg::Use, _) if matches!(ask.phase, Phase::Deciding { .. }) => ask.submit(""),
			Input::Msg(Msg::Focus, _) => {
				focused = false;
				None
			},
			// The surface went (`clear`, the scrollback cleared): nothing is
			// left to answer in.
			Input::Event(_) if !session.is_open(sf) => {
				ask.dismiss();
				None
			},
			Input::Msg(..) | Input::Event(_) | Input::Clipboard(_) => None,
		};
		if let (Some(frame), Some(omp)) = (frame, omp.as_deref_mut()) {
			omp.send(&frame);
		}
	}
	Ok(())
}

/// The exchange as plain text, until it is over.
fn plain(ask: &mut Ask, mut omp: Option<&mut Omp>) {
	let mut printer = Printer::new();
	loop {
		printer.print(ask);
		match &ask.phase {
			Phase::Over(_) => break,
			Phase::Working => match omp.as_deref_mut().map(|omp| (omp.said().recv(), omp)) {
				Some((Ok(said), omp)) => hear(ask, omp, said),
				Some((Err(_), _)) | None => ask.fail(stencil_i18n::tr!("error.stopped")),
			},
			phase => match printer.read(phase) {
				None => ask.dismiss(),
				Some(line) => {
					if let (Some(frame), Some(omp)) = (ask.submit(&line), omp.as_deref_mut()) {
						omp.send(&frame);
					}
				},
			},
		}
	}
}
