//! Wire protocol for Tern's native prompt (`tbr;`).
//!
//! The shell keeps its own line editor (ZLE, Readline, fish's reader,
//! Reedline, `PSReadLine`, `prompt_toolkit`) with every plugin and key binding.
//! Tern draws the prompt's header row above the editor's input row, keeps the
//! submitted command under it, and decides how each accepted line runs:
//!
//! - Shell → Tern (APC `ESC _ tbr;<op>[;<payload>] ESC \`):
//!   - `tbr;s;<shell>` — startup files are loading (any shell
//!     [`ShellDialect::parse_name`] knows).
//!   - `tbr;r;<json>` — [`BridgeReady`]: a new prompt follows. Its header goes
//!     where that prompt starts (its primary `OSC 133;A`); the shell's prompt
//!     draws the input row's frame and ends with `OSC 133;B`.
//!   - `tbr;x;<json>` — [`BridgeAccept`]: the editor accepted a line. The shell
//!     reads exactly one answer frame before it runs anything; only an editor
//!     reading keys under its own prompt gets one.
//!   - `tbr;q` — the shell left the native prompt for its own.
//! - Tern → shell (input frames: RS (`0x1e`), TAB-separated fields, LF; RS CR
//!   behind a `ConPTY`, see [`crate::Screen::bridge_leave_frame`]):
//!   - `\x1eR\t<flags>\t<esc(history)>\t<esc(exec)>\n` — run `exec` and record
//!     `history` ([`encode_run`]).
//!   - `\x1eL\t<esc(line)>\n` — run nothing and keep editing `line`
//!     ([`encode_keep`]).
//!   - `\x1eE\n` — leave the native prompt
//!     ([`crate::Screen::bridge_leave_frame`]). The shell binds RS in its
//!     editor, so the frame reaches it as a key sequence; the same binding
//!     swallows an answer that arrives after the shell stopped waiting for it.
//!
//! The pseudoterminal's owner answers `tbr;x` ([`answer`]); a viewer only
//! watches it (a `?` question opens Tern's Ask). A report of another protocol
//! version (a shell an older Tern set up, still running after an update) is
//! answered with the leave frame: that shell goes back to its own prompt.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
	ShellDialect,
	command::{self, ResolveOptions, ShellDefs},
};

/// APC payload prefix identifying shell-bridge messages (`ESC _ tbr;… ESC \`).
pub const APC_PREFIX: &[u8] = b"tbr;";

/// Leading byte (ASCII Record Separator, `0x1e`) of every Tern → shell input
/// frame.
pub const FRAME_PREFIX: u8 = 0x1e;

/// Current bridge wire protocol version.
pub const PROTOCOL_VERSION: u8 = 2;

/// Prompt state reported by a shell before each new prompt (`tbr;r;<json>`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeReady {
	/// Protocol version (must be [`PROTOCOL_VERSION`]).
	pub v:           u8,
	/// Shell identifier (`"zsh"`, `"bash"`, `"fish"`, `"pwsh"`, `"nu"`,
	/// `"xonsh"`).
	pub shell:       String,
	/// Current working directory.
	pub cwd:         String,
	/// Exit status of the previous command.
	pub status:      i32,
	/// Per-stage exit statuses of the previous pipeline, when available.
	#[serde(default)]
	pub pipestatus:  Vec<i32>,
	/// Duration of the previous command in milliseconds.
	#[serde(default)]
	pub duration_ms: u64,
	/// Number of background jobs currently owned by the shell.
	#[serde(default)]
	pub jobs:        u32,
	/// Effective numeric user ID on Unix, when reported.
	#[serde(default)]
	pub uid:         Option<u32>,
	/// Selected environment variables exported by the shell.
	#[serde(default)]
	pub env:         BTreeMap<String, String>,
	/// Full alias table when changed since the previous ready report; `None`
	/// when unchanged.
	#[serde(default)]
	pub aliases:     Option<BTreeMap<String, String>>,
	/// Full single-command wrapper-function table when changed; `None` when
	/// unchanged.
	#[serde(default)]
	pub wrappers:    Option<BTreeMap<String, String>>,
}

/// A line the shell's editor accepted (`tbr;x;<json>`), waiting for its
/// [`answer`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeAccept {
	/// The editor's buffer as the user typed it.
	pub line: String,
}

/// A decoded shell → Tern bridge APC message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeMessage {
	/// Startup files are loading (`tbr;s;<shell>`).
	Starting(ShellDialect),
	/// A new prompt follows (`tbr;r;<json>`).
	Ready(BridgeReady),
	/// A ready report of another protocol version (`"v"` other than
	/// [`PROTOCOL_VERSION`]), from the shell it names when it names one it
	/// knows. Its editor waits for a frame this Tern does not speak.
	Legacy(Option<ShellDialect>),
	/// The editor accepted a line (`tbr;x;<json>`).
	Accept(BridgeAccept),
	/// The shell left the native prompt (`tbr;q`).
	Quit,
}

/// The version and shell of a ready report, read before the rest.
#[derive(Deserialize)]
struct Version {
	v:     u8,
	#[serde(default)]
	shell: String,
}

/// Parses a shell → Tern bridge APC payload.
///
/// Accepts either the full APC payload starting with [`APC_PREFIX`] or the
/// inner slice with `tbr;` already stripped. Returns `None` on unknown
/// opcodes, unknown shells or malformed JSON; a report of another protocol
/// version is [`BridgeMessage::Legacy`].
pub fn parse_apc(payload: &[u8]) -> Option<BridgeMessage> {
	let inner = payload.strip_prefix(APC_PREFIX).unwrap_or(payload);
	if inner == b"q" {
		return Some(BridgeMessage::Quit);
	}
	if let Some(shell) = inner.strip_prefix(b"s;") {
		return std::str::from_utf8(shell)
			.ok()
			.and_then(ShellDialect::parse_name)
			.map(BridgeMessage::Starting);
	}
	if let Some(body) = inner.strip_prefix(b"r;") {
		let version: Version = serde_json::from_slice(body)
			.inspect_err(
				|err| tracing::debug!(error = %err, bytes = body.len(), "malformed bridge ready"),
			)
			.ok()?;
		if version.v != PROTOCOL_VERSION {
			tracing::debug!(version = version.v, "bridge report of another protocol version");
			return Some(BridgeMessage::Legacy(ShellDialect::parse_name(&version.shell)));
		}
		let ready: BridgeReady = serde_json::from_slice(body)
			.inspect_err(
				|err| tracing::debug!(error = %err, bytes = body.len(), "malformed bridge ready"),
			)
			.ok()?;
		Some(BridgeMessage::Ready(ready))
	} else if let Some(body) = inner.strip_prefix(b"x;") {
		serde_json::from_slice(body)
			.inspect_err(
				|err| tracing::debug!(error = %err, bytes = body.len(), "malformed bridge accept"),
			)
			.ok()
			.map(BridgeMessage::Accept)
	} else {
		None
	}
}

/// The question of a `?` line (leading whitespace allowed), trimmed; empty
/// for a bare `?`. Such a line asks Tern's Ask instead of running.
#[must_use]
pub fn ask(line: &str) -> Option<&str> {
	line.trim_start().strip_prefix('?').map(str::trim)
}

/// The frame answering an accepted `line` (`tbr;x`).
///
/// A `?` question leaves the editor empty for Tern's Ask (a bare `?` stays
/// as typed), an incomplete command runs as typed, anything else as
/// [`command::resolve`] rewrites it.
#[must_use]
pub fn answer(
	dialect: ShellDialect,
	line: &str,
	defs: &ShellDefs,
	opts: &ResolveOptions,
) -> Vec<u8> {
	if let Some(question) = ask(line) {
		return encode_keep(if question.is_empty() { line } else { "" });
	}
	if !command::is_complete(dialect, line) {
		return encode_run(line, line, false);
	}
	let resolved = command::resolve(dialect, line, defs, opts);
	encode_run(&resolved.history_line, &resolved.exec_line, resolved.no_aliases)
}

/// Escapes a string field for transmission in a single-line TAB-delimited
/// bridge frame.
///
/// Encodes `\` → `\\`, `\n` → `\n`, `\r` → `\r`, and `\t` → `\t`, guaranteeing
/// the output contains no literal TAB, CR, or LF bytes and can be decoded in
/// every shell with zero process forks.
pub fn escape_field(s: &str) -> String {
	let mut out = String::with_capacity(s.len());
	for ch in s.chars() {
		match ch {
			'\\' => out.push_str("\\\\"),
			'\n' => out.push_str("\\n"),
			'\r' => out.push_str("\\r"),
			'\t' => out.push_str("\\t"),
			other => out.push(other),
		}
	}
	out
}

/// Reverses [`escape_field`], restoring `\\`, `\n`, `\r`, and `\t` to their
/// literal characters.
pub fn unescape_field(s: &str) -> String {
	let mut out = String::with_capacity(s.len());
	let mut chars = s.chars();
	while let Some(ch) = chars.next() {
		if ch == '\\' {
			match chars.next() {
				Some('\\') => out.push('\\'),
				Some('n') => out.push('\n'),
				Some('r') => out.push('\r'),
				Some('t') => out.push('\t'),
				Some(other) => {
					out.push('\\');
					out.push(other);
				},
				None => out.push('\\'),
			}
		} else {
			out.push(ch);
		}
	}
	out
}

/// Encodes a run (`R`) frame: `\x1eR\t<flags>\t<esc(history)>\t<esc(exec)>\n`.
///
/// `<flags>` holds `a` when `no_aliases` is set: the shell runs `exec`
/// without expanding aliases again. A frame whose `exec` equals the
/// accepted line runs it unchanged, recorded by the shell's own history.
pub fn encode_run(history_line: &str, exec_line: &str, no_aliases: bool) -> Vec<u8> {
	let hist = escape_field(history_line);
	let exec = escape_field(exec_line);
	let mut out = Vec::with_capacity(6 + hist.len() + exec.len());
	out.push(FRAME_PREFIX);
	out.extend_from_slice(b"R\t");
	if no_aliases {
		out.push(b'a');
	}
	out.push(b'\t');
	out.extend_from_slice(hist.as_bytes());
	out.push(b'\t');
	out.extend_from_slice(exec.as_bytes());
	out.push(b'\n');
	out
}

/// Encodes a keep (`L`) frame: `\x1eL\t<esc(line)>\n`.
pub fn encode_keep(line: &str) -> Vec<u8> {
	let line = escape_field(line);
	let mut out = Vec::with_capacity(4 + line.len());
	out.push(FRAME_PREFIX);
	out.extend_from_slice(b"L\t");
	out.extend_from_slice(line.as_bytes());
	out.push(b'\n');
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn escape_and_unescape_round_trip_all_chars() {
		let cases = [
			"",
			"plain command --flag",
			"line1\nline2\r\nline3\tindented",
			r"back\slash\\double\nliteral\tliteral\r",
			"echo '$HOME' \"quoted \\\"value\\\"\" $(uname)",
			"héllo 🦀 世界\t\n\\\r",
		];
		for sample in cases {
			let escaped = escape_field(sample);
			assert!(
				!escaped.contains(['\t', '\r', '\n']),
				"escaped field must be single-line and tab-free: {escaped:?}"
			);
			assert_eq!(unescape_field(&escaped), sample);
		}

		// Every ASCII byte 0..=127 round-trips cleanly.
		let all_ascii: String = (0u8..=127).map(char::from).collect();
		let escaped = escape_field(&all_ascii);
		assert!(!escaped.contains(['\t', '\r', '\n']));
		assert_eq!(unescape_field(&escaped), all_ascii);
	}

	#[test]
	fn unescape_preserves_unknown_escapes() {
		assert_eq!(unescape_field(r"\x\a\"), r"\x\a\");
	}

	#[test]
	fn encode_frames_format_and_flags() {
		assert_eq!(
			encode_run("git status", "git status", false),
			b"\x1eR\t\tgit status\tgit status\n"
		);
		assert_eq!(
			encode_run("c hi", "API=1 command tern acp --typed=claude hi", true),
			b"\x1eR\ta\tc hi\tAPI=1 command tern acp --typed=claude hi\n"
		);
		assert_eq!(encode_run("a\tb\nc", "x\\y\rz", true), b"\x1eR\ta\ta\\tb\\nc\tx\\\\y\\rz\n");
		assert_eq!(encode_keep(""), b"\x1eL\t\n");
		assert_eq!(encode_keep("? \tx"), b"\x1eL\t? \\tx\n");
	}

	#[test]
	fn answers_questions_incomplete_lines_and_rewrites() {
		let defs = ShellDefs::default();
		let plain = ResolveOptions::default();
		assert_eq!(answer(ShellDialect::Zsh, "  ? why", &defs, &plain), encode_keep(""));
		assert_eq!(answer(ShellDialect::Zsh, " ? ", &defs, &plain), encode_keep(" ? "));
		assert_eq!(
			answer(ShellDialect::Zsh, "echo 'open", &defs, &plain),
			encode_run("echo 'open", "echo 'open", false)
		);
		let lenses = ResolveOptions { lenses: true, ..ResolveOptions::default() };
		let run = answer(ShellDialect::Zsh, "git log", &defs, &lenses);
		let resolved = command::resolve(ShellDialect::Zsh, "git log", &defs, &lenses);
		assert!(resolved.rewritten, "lenses rewrite git log");
		assert_eq!(run, encode_run("git log", &resolved.exec_line, resolved.no_aliases));
	}

	#[test]
	fn parse_apc_ready_full_and_minimal() {
		let minimal = br#"tbr;r;{"v":2,"shell":"zsh","cwd":"/tmp","status":0}"#;
		let msg = parse_apc(minimal).expect("valid ready");
		assert_eq!(
			msg,
			BridgeMessage::Ready(BridgeReady {
				v:           2,
				shell:       "zsh".to_owned(),
				cwd:         "/tmp".to_owned(),
				status:      0,
				pipestatus:  Vec::new(),
				duration_ms: 0,
				jobs:        0,
				uid:         None,
				env:         BTreeMap::new(),
				aliases:     None,
				wrappers:    None,
			})
		);

		// Also works with `tbr;` already stripped (dispatch.rs convention).
		let stripped = &minimal[APC_PREFIX.len()..];
		assert_eq!(parse_apc(stripped), Some(msg));

		// Full payload with optional fields populated.
		let full = br#"tbr;r;{"v":2,"shell":"bash","cwd":"/work","status":1,"pipestatus":[0,1],"duration_ms":250,"jobs":2,"uid":501,"env":{"VIRTUAL_ENV":"/v"},"aliases":{"g":"git"},"wrappers":{"c":"claude \"$@\""}}"#;
		let BridgeMessage::Ready(r) = parse_apc(full).expect("valid full ready") else {
			panic!("expected Ready");
		};
		assert_eq!(r.pipestatus, vec![0, 1]);
		assert_eq!(r.duration_ms, 250);
		assert_eq!(r.jobs, 2);
		assert_eq!(r.uid, Some(501));
		assert_eq!(r.env.get("VIRTUAL_ENV").map(String::as_str), Some("/v"));
		assert_eq!(
			r.aliases
				.as_ref()
				.and_then(|m| m.get("g"))
				.map(String::as_str),
			Some("git")
		);
		assert_eq!(
			r.wrappers
				.as_ref()
				.and_then(|m| m.get("c"))
				.map(String::as_str),
			Some(r#"claude "$@""#)
		);
	}

	#[test]
	fn parse_apc_accept_quit_and_startup() {
		assert_eq!(
			parse_apc(br#"tbr;x;{"line":"ls\n-la"}"#),
			Some(BridgeMessage::Accept(BridgeAccept { line: "ls\n-la".to_owned() }))
		);
		assert_eq!(parse_apc(b"tbr;q"), Some(BridgeMessage::Quit));
		for (name, shell) in [
			("zsh", ShellDialect::Zsh),
			("bash", ShellDialect::Bash),
			("fish", ShellDialect::Fish),
			("nu", ShellDialect::Nu),
			("pwsh", ShellDialect::PowerShell),
			("xonsh", ShellDialect::Xonsh),
		] {
			assert_eq!(
				parse_apc(format!("tbr;s;{name}").as_bytes()),
				Some(BridgeMessage::Starting(shell))
			);
		}
		assert_eq!(parse_apc(b"s;bash"), Some(BridgeMessage::Starting(ShellDialect::Bash)));
		assert_eq!(parse_apc(b"tbr;s;tcsh"), None);
	}

	#[test]
	fn parse_apc_reads_reports_of_other_versions_as_legacy() {
		// A read-loop shell an older Tern set up reports version 1.
		assert_eq!(
			parse_apc(br#"tbr;r;{"v":1,"shell":"zsh","cwd":"/","status":0,"jobs":0}"#),
			Some(BridgeMessage::Legacy(Some(ShellDialect::Zsh)))
		);
		assert_eq!(parse_apc(br#"tbr;r;{"v":3}"#), Some(BridgeMessage::Legacy(None)));
	}

	#[test]
	fn parse_apc_rejects_malformed_and_unknown() {
		for bad in [
			b"".as_slice(),
			b"tbr;",
			b"tbr;n",
			b"tbr;c;{\"id\":1,\"items\":[]}",
			b"other;r;{\"v\":2,\"shell\":\"zsh\",\"cwd\":\"/\",\"status\":0}",
			b"tbr;r;{\"shell\":\"zsh\",\"cwd\":\"/\",\"status\":0}",
			b"tbr;r;{\"v\":2,\"shell\":\"zsh\"}",
			b"tbr;r;{not json",
			b"tbr;x;{\"lines\":\"ls\"}",
			b"tbr;x;{not json",
		] {
			assert_eq!(parse_apc(bad), None, "should reject: {:?}", String::from_utf8_lossy(bad));
		}
	}
}
