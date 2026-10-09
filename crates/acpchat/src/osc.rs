//! The escape sequences the chat writes around TSP: the pane title, the
//! progress ring, the program status (OSC 7501) Tern's tabs and inbox read,
//! the user variable the daemon reopens sessions by, the working directory
//! (OSC 7) and the clipboard. (Kitty's clipboard-read mode for pastes is
//! `paste::Paste`'s.)

use std::{fmt::Write as _, path::Path};

use stencil_encoding::base64::{Engine as _, STANDARD};

/// OSC 9;4: the indeterminate progress ring while a turn runs.
pub const BUSY: &[u8] = b"\x1b]9;4;3\x07";
/// OSC 9;4: no progress.
pub const IDLE: &[u8] = b"\x1b]9;4;0\x07";

/// OSC 7501: removes the program status record.
pub const STATUS_CLEAR: &[u8] = b"\x1b]7501;state=clear\x1b\\";
/// The most bytes a status `msg` carries before base64 (the protocol's
/// decoded limit).
const STATUS_MSG_MAX: usize = 2048;

/// The user variable naming the open session (`<agent>:<session>`).
pub const SESSION_VAR: &str = "tern_acp_session";

/// A program status (OSC 7501) state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
	/// Waiting for an instruction (also after the user stopped a turn).
	Idle,
	/// A turn runs.
	Working,
	/// The turn waits on the user.
	Blocked,
	/// A turn finished.
	Done,
	/// A turn failed.
	Error,
}

impl State {
	/// The protocol's name.
	const fn name(self) -> &'static str {
		match self {
			Self::Idle => "idle",
			Self::Working => "working",
			Self::Blocked => "blocked",
			Self::Done => "done",
			Self::Error => "error",
		}
	}
}

/// What a blocked turn waits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
	/// A tool's permission.
	Permission,
	/// A question, a plan or a URL to visit.
	Question,
}

impl Kind {
	/// The protocol's name.
	const fn name(self) -> &'static str {
		match self {
			Self::Permission => "permission",
			Self::Question => "question",
		}
	}
}

/// OSC 7501: the program status report `state=<state>[:kind=<kind>]:app=<app>
/// [:msg=<base64>]`, terminated by ST. `kind` goes with [`State::Blocked`]
/// only and `msg` with blocked and error only, as one control-free line of at
/// most 2048 bytes (dropped when nothing printable remains).
pub fn status(state: State, kind: Option<Kind>, app: &str, msg: Option<&str>) -> Vec<u8> {
	let mut body = format!("state={}", state.name());
	if state == State::Blocked
		&& let Some(kind) = kind
	{
		body.push_str(":kind=");
		body.push_str(kind.name());
	}
	let app: String = app
		.chars()
		.filter(|c| !c.is_control() && !matches!(c, ':' | ';' | '='))
		.collect();
	body.push_str(":app=");
	body.push_str(&app);
	if matches!(state, State::Blocked | State::Error)
		&& let Some(line) = msg.and_then(status_line)
	{
		body.push_str(":msg=");
		body.push_str(&STANDARD.encode(line));
	}
	format!("\x1b]7501;{body}\x1b\\").into_bytes()
}

/// `text` as one line without control characters, whitespace runs collapsed,
/// cut to [`STATUS_MSG_MAX`] bytes on a character boundary; `None` when
/// empty.
fn status_line(text: &str) -> Option<String> {
	let mut line = String::with_capacity(text.len().min(STATUS_MSG_MAX));
	for word in text
		.split(|c: char| c.is_whitespace() || c.is_control())
		.filter(|w| !w.is_empty())
	{
		let sep = usize::from(!line.is_empty());
		if line.len() + sep + word.len() > STATUS_MSG_MAX {
			if sep == 1 && line.len() < STATUS_MSG_MAX {
				line.push(' ');
			}
			for c in word.chars() {
				if line.len() + c.len_utf8() > STATUS_MSG_MAX {
					break;
				}
				line.push(c);
			}
			break;
		}
		if sep == 1 {
			line.push(' ');
		}
		line.push_str(word);
	}
	let line = line.trim_end().to_owned();
	(!line.is_empty()).then_some(line)
}

/// OSC 2: the pane title, control characters blanked so it can't end early.
pub fn title(text: &str) -> Vec<u8> {
	let clean: String = text
		.chars()
		.map(|c| if c.is_control() { ' ' } else { c })
		.collect();
	format!("\x1b]2;{clean}\x07").into_bytes()
}

/// OSC 1337 `SetUserVar`: `name` set to `value` (base64 on the wire).
pub fn user_var(name: &str, value: &str) -> Vec<u8> {
	format!("\x1b]1337;SetUserVar={name}={}\x07", STANDARD.encode(value)).into_bytes()
}

/// The session variable for `agent`'s session `session`.
pub fn session(agent: &str, session: &str) -> Vec<u8> {
	user_var(SESSION_VAR, &format!("{agent}:{session}"))
}

/// OSC 7: the working directory as a [`file_url`], so Tern shows the folder
/// and splits start there.
pub fn place(dir: &Path) -> Vec<u8> {
	format!("\x1b]7;{}\x07", file_url(dir)).into_bytes()
}

/// The `file://` URL of absolute `path`: `file:///work/app` on Unix,
/// `file:///C:/work/app` for a Windows drive path and `file://server/share/…`
/// for a UNC one, percent-encoding the bytes a URL path can't hold.
pub fn file_url(path: &Path) -> String {
	let path = path.to_string_lossy();
	#[cfg(windows)]
	let path = path.replace('\\', "/");
	url_of(&path)
}

/// [`file_url`] of `path` with `/` separators.
fn url_of(path: &str) -> String {
	let path = path.strip_prefix("//?/UNC/").map_or_else(
		|| path.strip_prefix("//?/").unwrap_or(path).to_owned(),
		|share| format!("//{share}"),
	);
	let mut url = String::from("file://");
	if let Some(share) = path.strip_prefix("//") {
		// UNC: the server is the URL's host.
		encode(&mut url, share);
	} else {
		if !path.starts_with('/') {
			url.push('/');
		}
		encode(&mut url, &path);
	}
	url
}

/// Appends `path` to `url`, percent-encoding all but a URL path's own bytes.
fn encode(url: &mut String, path: &str) {
	for byte in path.bytes() {
		if byte.is_ascii_alphanumeric() || b"/-._~!$&'()*+,=:@".contains(&byte) {
			url.push(char::from(byte));
		} else {
			let _ = write!(url, "%{byte:02X}");
		}
	}
}

/// OSC 52: `text` onto the system clipboard.
pub fn copy(text: &str) -> Vec<u8> {
	format!("\x1b]52;c;{}\x07", STANDARD.encode(text)).into_bytes()
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The decoded `msg` of report `bytes`.
	fn msg_of(bytes: &[u8]) -> Option<String> {
		let text = std::str::from_utf8(bytes).expect("utf-8");
		let body = text.strip_prefix("\x1b]7501;")?.strip_suffix("\x1b\\")?;
		let encoded = body.split(':').find_map(|f| f.strip_prefix("msg="))?;
		let decoded = STANDARD.decode(encoded).expect("base64");
		Some(String::from_utf8(decoded).expect("utf-8"))
	}

	#[test]
	fn reports_carry_kind_and_msg_only_where_the_protocol_reads_them() {
		assert_eq!(
			status(State::Working, None, "claude", Some("x")),
			b"\x1b]7501;state=working:app=claude\x1b\\"
		);
		assert_eq!(
			status(State::Done, Some(Kind::Question), "claude", None),
			b"\x1b]7501;state=done:app=claude\x1b\\"
		);
		let blocked = status(State::Blocked, Some(Kind::Permission), "codex", Some("Run npm test"));
		assert!(blocked.starts_with(b"\x1b]7501;state=blocked:kind=permission:app=codex:msg="));
		assert_eq!(msg_of(&blocked).as_deref(), Some("Run npm test"));
		let error = status(State::Error, None, "gemini", Some("  quota\n\texceeded \x07 "));
		assert_eq!(msg_of(&error).as_deref(), Some("quota exceeded"));
		assert_eq!(
			status(State::Error, None, "gemini", Some(" \n ")),
			b"\x1b]7501;state=error:app=gemini\x1b\\"
		);
		assert_eq!(STATUS_CLEAR, b"\x1b]7501;state=clear\x1b\\");
	}

	#[test]
	fn a_status_msg_is_one_line_within_the_limit() {
		let long = format!("{} {}", "a".repeat(2000), "é".repeat(100));
		let line = status_line(&long).expect("a line");
		assert!(line.len() <= STATUS_MSG_MAX);
		assert!(line.starts_with(&"a".repeat(2000)));
		assert!(line.ends_with('é'));
		assert_eq!(status_line("one\r\ntwo"), Some("one two".to_owned()));
		let app = status(State::Idle, None, "my:app;x", None);
		assert_eq!(app, b"\x1b]7501;state=idle:app=myappx\x1b\\");
	}

	#[test]
	fn file_urls_name_unix_drive_and_share_paths() {
		assert_eq!(url_of("/work/my app"), "file:///work/my%20app");
		assert_eq!(url_of("C:/work/project"), "file:///C:/work/project");
		assert_eq!(url_of("C:/a b/#1"), "file:///C:/a%20b/%231");
		assert_eq!(url_of("//server/share/my dir"), "file://server/share/my%20dir");
		assert_eq!(url_of("//?/C:/work"), "file:///C:/work");
		assert_eq!(url_of("//?/UNC/server/share/x"), "file://server/share/x");
	}

	#[test]
	fn the_place_is_a_file_url() {
		assert_eq!(place(Path::new("/work/my app")), b"\x1b]7;file:///work/my%20app\x07");
	}
}
