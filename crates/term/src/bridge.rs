//! Wire protocol for Tern's 3-opcode shell bridge (`tbr;`).
//!
//! A bridged shell sits in a tiny read loop that reports prompt readiness and
//! completion candidates to Tern over APC (`ESC _ tbr;<op>;<json> ESC \`) and
//! reads single-line TAB-delimited frames prefixed with ASCII RS (`0x1e`) from
//! standard input:
//!
//! - Shell → Tern (APC):
//!   - `tbr;r;<json>` — [`BridgeReady`]: shell is idle at a prompt, with its
//!     current directory, last exit status, environment snapshot and (when
//!     changed) alias and wrapper-function tables.
//!   - `tbr;c;<json>` — [`BridgeCompletion`]: completion candidates answering a
//!     `C` request.
//! - Tern → Shell (stdin frames, `\x1e`-prefixed, `\t`-separated, `\n`-ended):
//!   - `\x1eR\t<flags>\t<esc(history)>\t<esc(exec)>\n` — execute `exec` while
//!     recording `history` verbatim ([`encode_run`]).
//!   - `\x1eC\t<id>\t<cursor>\t<esc(line)>\n` — compute completions for `line`
//!     at `cursor` ([`encode_complete`]).
//!   - `\x1eE\n` — exit the bridge loop cleanly into the shell's normal prompt
//!     ([`encode_raw`]).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// APC payload prefix identifying shell-bridge messages (`ESC _ tbr;… ESC \`).
pub const APC_PREFIX: &[u8] = b"tbr;";

/// Leading byte (ASCII Record Separator, `0x1e`) of every Tern → shell stdin
/// frame.
pub const FRAME_PREFIX: u8 = 0x1e;

/// Current bridge wire protocol version.
pub const PROTOCOL_VERSION: u8 = 1;

/// Prompt-ready state reported by a bridged shell (`tbr;r;<json>`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeReady {
	/// Protocol version (must be [`PROTOCOL_VERSION`], `1`).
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

/// A named group of completion candidates in [`BridgeCompletion`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeGroup {
	/// Group heading shown in the completion popup.
	pub name:   String,
	/// Whether items in this group should be sorted (`true` by default; `false`
	/// preserves shell order).
	#[serde(default = "default_true", alias = "o")]
	pub sorted: bool,
}

/// One completion candidate in [`BridgeCompletion`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeItem {
	/// Candidate text to insert.
	#[serde(alias = "w")]
	pub word:   String,
	/// Optional human-readable description.
	#[serde(default, alias = "d")]
	pub desc:   Option<String>,
	/// Optional index into [`BridgeCompletion::groups`].
	#[serde(default, alias = "g")]
	pub group:  Option<usize>,
	/// Optional kind tag (e.g. `"file"`, `"dir"`, `"command"`, `"option"`).
	#[serde(default, alias = "k")]
	pub kind:   Option<String>,
	/// Optional suffix appended after insertion (e.g. `"/"` or `" "`).
	#[serde(default, alias = "s")]
	pub suffix: Option<String>,
}

/// Completion candidates reported by a bridged shell (`tbr;c;<json>`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeCompletion {
	/// Request identifier echoed from [`encode_complete`].
	pub id:     u64,
	/// Candidate groups referenced by [`BridgeItem::group`].
	#[serde(default)]
	pub groups: Vec<BridgeGroup>,
	/// Completion items in shell order.
	#[serde(default)]
	pub items:  Vec<BridgeItem>,
	/// `true` if the shell truncated the candidate list.
	#[serde(default)]
	pub more:   bool,
}

/// A decoded shell → Tern bridge APC message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeMessage {
	/// Shell is idle at a prompt (`tbr;r;<json>`).
	Ready(BridgeReady),
	/// Shell answered a completion request (`tbr;c;<json>`).
	Completion(BridgeCompletion),
}

const fn default_true() -> bool {
	true
}

/// Parses a shell → Tern bridge APC payload.
///
/// Accepts either the full APC payload starting with [`APC_PREFIX`]
/// (`tbr;r;<json>` / `tbr;c;<json>`) or the inner slice with `tbr;` already
/// stripped (`r;<json>` / `c;<json>`). Returns `None` on unknown opcodes,
/// unsupported protocol versions, or malformed JSON.
pub fn parse_apc(payload: &[u8]) -> Option<BridgeMessage> {
	let inner = payload.strip_prefix(APC_PREFIX).unwrap_or(payload);
	if let Some(body) = inner.strip_prefix(b"r;") {
		let ready: BridgeReady = match serde_json::from_slice(body) {
			Ok(msg) => msg,
			Err(err) => {
				tracing::debug!(error = %err, bytes = body.len(), "malformed bridge ready");
				return None;
			},
		};
		if ready.v != PROTOCOL_VERSION {
			tracing::debug!(version = ready.v, "unsupported bridge protocol version");
			return None;
		}
		Some(BridgeMessage::Ready(ready))
	} else if let Some(body) = inner.strip_prefix(b"c;") {
		let comp: BridgeCompletion = match serde_json::from_slice(body) {
			Ok(msg) => msg,
			Err(err) => {
				tracing::debug!(error = %err, bytes = body.len(), "malformed bridge completion");
				return None;
			},
		};
		Some(BridgeMessage::Completion(comp))
	} else {
		None
	}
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

/// Encodes an execute (`R`) frame for the shell bridge:
/// `\x1eR\t<flags>\t<esc(history_line)>\t<esc(exec_line)>\n`.
///
/// `<flags>` contains `'a'` when `no_aliases` is set and `'h'` when
/// `no_history` is set.
pub fn encode_run(
	history_line: &str,
	exec_line: &str,
	no_aliases: bool,
	no_history: bool,
) -> Vec<u8> {
	let mut flags = String::with_capacity(2);
	if no_aliases {
		flags.push('a');
	}
	if no_history {
		flags.push('h');
	}
	let hist = escape_field(history_line);
	let exec = escape_field(exec_line);
	let mut out = Vec::with_capacity(6 + flags.len() + hist.len() + exec.len());
	out.push(FRAME_PREFIX);
	out.extend_from_slice(b"R\t");
	out.extend_from_slice(flags.as_bytes());
	out.push(b'\t');
	out.extend_from_slice(hist.as_bytes());
	out.push(b'\t');
	out.extend_from_slice(exec.as_bytes());
	out.push(b'\n');
	out
}

/// Encodes a completion request (`C`) frame for the shell bridge:
/// `\x1eC\t<id>\t<cursor>\t<esc(line)>\n`.
pub fn encode_complete(id: u64, cursor: usize, line: &str) -> Vec<u8> {
	let esc_line = escape_field(line);
	format!("{}C\t{id}\t{cursor}\t{esc_line}\n", FRAME_PREFIX as char).into_bytes()
}

/// Encodes a raw-mode exit (`E`) frame that instructs the shell bridge loop to
/// exit cleanly into the shell's normal interactive prompt: `\x1eE\n`.
pub fn encode_raw() -> Vec<u8> {
	vec![FRAME_PREFIX, b'E', b'\n']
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
			encode_run("git status", "git status", false, false),
			b"\x1eR\t\tgit status\tgit status\n"
		);
		assert_eq!(
			encode_run("c hi", "API=1 command tern acp --typed=claude hi", true, false),
			b"\x1eR\ta\tc hi\tAPI=1 command tern acp --typed=claude hi\n"
		);
		assert_eq!(encode_run(" secret", " secret", false, true), b"\x1eR\th\t secret\t secret\n");
		assert_eq!(
			encode_run("a\tb\nc", "x\\y\rz", true, true),
			b"\x1eR\tah\ta\\tb\\nc\tx\\\\y\\rz\n"
		);
		assert_eq!(encode_complete(42, 7, "git ch\te"), b"\x1eC\t42\t7\tgit ch\\te\n");
		assert_eq!(encode_raw(), b"\x1eE\n");
	}

	#[test]
	fn parse_apc_ready_full_and_minimal() {
		let minimal = br#"tbr;r;{"v":1,"shell":"zsh","cwd":"/tmp","status":0}"#;
		let msg = parse_apc(minimal).expect("valid ready");
		assert_eq!(
			msg,
			BridgeMessage::Ready(BridgeReady {
				v:           1,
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
		let full = br#"tbr;r;{"v":1,"shell":"bash","cwd":"/work","status":1,"pipestatus":[0,1],"duration_ms":250,"jobs":2,"uid":501,"env":{"VIRTUAL_ENV":"/v"},"aliases":{"g":"git"},"wrappers":{"c":"claude \"$@\""}}"#;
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
	fn parse_apc_completion_canonical_and_compact_keys() {
		let canonical = br#"tbr;c;{"id":9,"groups":[{"name":"branches","sorted":false}],"items":[{"word":"main","desc":"default branch","group":0,"kind":"branch","suffix":" "}],"more":true}"#;
		let expected = BridgeMessage::Completion(BridgeCompletion {
			id:     9,
			groups: vec![BridgeGroup { name: "branches".to_owned(), sorted: false }],
			items:  vec![BridgeItem {
				word:   "main".to_owned(),
				desc:   Some("default branch".to_owned()),
				group:  Some(0),
				kind:   Some("branch".to_owned()),
				suffix: Some(" ".to_owned()),
			}],
			more:   true,
		});
		assert_eq!(parse_apc(canonical), Some(expected.clone()));

		let compact = br#"tbr;c;{"id":9,"groups":[{"name":"branches","o":false}],"items":[{"w":"main","d":"default branch","g":0,"k":"branch","s":" "}],"more":true}"#;
		assert_eq!(parse_apc(compact), Some(expected));
	}

	#[test]
	fn parse_apc_rejects_malformed_and_unknown() {
		for bad in [
			b"".as_slice(),
			b"tbr;",
			b"tbr;x;{}",
			b"other;r;{\"v\":1,\"shell\":\"zsh\",\"cwd\":\"/\",\"status\":0}",
			b"tbr;r;{\"v\":2,\"shell\":\"zsh\",\"cwd\":\"/\",\"status\":0}",
			b"tbr;r;{\"v\":1,\"shell\":\"zsh\"}",
			b"tbr;r;{not json",
			b"tbr;c;{\"groups\":[]}",
			b"tbr;c;{not json",
		] {
			assert_eq!(parse_apc(bad), None, "should reject: {:?}", String::from_utf8_lossy(bad));
		}
	}
}
