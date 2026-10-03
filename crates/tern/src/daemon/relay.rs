//! The browser automation relay (see the [module docs](super)): scripts'
//! [`Request::Browser`] ops go to one local window as
//! [`Reply::BrowserCall`]s under daemon-allocated call ids, and the
//! window's [`Request::BrowserAnswer`] goes back to the script as
//! [`Reply::Browser`] under the script's own id.
//!
//! Pages live in the windows, so each block an `open` made is pinned to the
//! window that made it (its answer's `ok.block`) until a `close` of it
//! succeeds or the window leaves; later ops on it go there. The relay reads
//! nothing of an op but its `op` and `block`, nor of an answer but an
//! `open`'s `ok.block` and whether a `close` succeeded; an answer that is
//! not JSON reaches the script as a `failed` error, so every answer is JSON
//! (a JSON script's frame embeds it as it is). It never times out: callers
//! do.
//!
//! [`Request::Browser`]: super::wire::Request::Browser
//! [`Request::BrowserAnswer`]: super::wire::Request::BrowserAnswer

use std::collections::HashMap;

use serde_json::Value as Json;

use super::{browser_error, wire::Reply};

/// What a relayed op's successful answer does to the pins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pin {
	/// An `open`: pin the block it answers with to its window.
	Open,
	/// A `close` of this block: unpin it.
	Close(u64),
	/// Nothing.
	Keep,
}

/// An op relayed to a window and not answered yet.
#[derive(Debug)]
struct Relayed {
	/// The script's connection.
	script: u64,
	/// The script's id for the answer.
	id:     u64,
	/// The window it went to.
	window: u64,
	/// What its answer does to the pins.
	pin:    Pin,
}

/// The relay's state: ops in flight and pinned blocks.
#[derive(Debug, Default)]
pub(super) struct Relay {
	/// Ops relayed and not answered, by call id.
	calls: HashMap<u64, Relayed>,
	/// The last call id given out.
	last:  u64,
	/// The window each automated block lives in, by block.
	pins:  HashMap<u64, u64>,
}

/// A frame for a client: its connection and the reply.
pub(super) type Frame = (u64, Reply);

impl Relay {
	/// Script `script`'s op `id` (`json`): the frame to send, a
	/// [`Reply::BrowserCall`] to the window `choose` picks, given the window
	/// the op's `block` is pinned to (it checks that one is still a local
	/// window, else falls back to the focused or newest one), or at once a
	/// [`Reply::Browser`] error to the script when the op is no JSON object
	/// or no window is open.
	pub(super) fn ask(
		&mut self,
		script: u64,
		id: u64,
		json: String,
		choose: impl FnOnce(Option<u64>) -> Option<u64>,
	) -> Frame {
		let _span = tracing::trace_span!("browser_relay", id, bytes = json.len()).entered();
		let Ok(Json::Object(op)) = serde_json::from_str::<Json>(&json) else {
			tracing::warn!(id, "malformed browser operation");
			let error = browser_error("invalid", "a browser op is a JSON object");
			return (script, Reply::Browser { id, json: error });
		};
		let block = op.get("block").and_then(Json::as_u64);
		let Some(window) = choose(block.and_then(|b| self.pins.get(&b).copied())) else {
			let error = browser_error("no_window", "no Tern window is open to show the browser");
			return (script, Reply::Browser { id, json: error });
		};
		let pin = match (op.get("op").and_then(Json::as_str), block) {
			(Some("open"), _) => Pin::Open,
			(Some("close"), Some(block)) => Pin::Close(block),
			_ => Pin::Keep,
		};
		self.last += 1;
		let call = self.last;
		self.calls.insert(call, Relayed { script, id, window, pin });
		(window, Reply::BrowserCall { call, json })
	}

	/// Client `from`'s answer `json` to call `call`: the frame for the
	/// script that asked, once, and only from the window the call went to
	/// (anything else is dropped). A successful `open` pins its block to
	/// that window; a successful `close` unpins its block. An answer that is
	/// not JSON becomes a `failed` error.
	pub(super) fn answer(&mut self, from: u64, call: u64, json: String) -> Option<Frame> {
		let _span = tracing::trace_span!("browser_reply", id = call, bytes = json.len()).entered();
		if self.calls.get(&call)?.window != from {
			return None;
		}
		let relayed = self.calls.remove(&call)?;
		let answer = match serde_json::from_str::<Json>(&json) {
			Ok(answer) => answer,
			Err(error) => {
				tracing::warn!(
					id = call,
					line = error.line(),
					column = error.column(),
					"malformed browser reply"
				);
				let error = browser_error("failed", "the Tern window's answer is not JSON");
				return Some((relayed.script, Reply::Browser { id: relayed.id, json: error }));
			},
		};
		match (relayed.pin, answer.get("ok")) {
			(Pin::Open, Some(ok)) => {
				if let Some(block) = ok.get("block").and_then(Json::as_u64) {
					self.pins.insert(block, from);
				}
			},
			(Pin::Close(block), Some(_)) => {
				self.pins.remove(&block);
			},
			_ => {},
		}
		Some((relayed.script, Reply::Browser { id: relayed.id, json }))
	}

	/// Client `client` left: the calls a window held fail as
	/// `window_closed` (frames for their scripts) and its pins go; a
	/// script's calls are forgotten (late answers are dropped).
	pub(super) fn left(&mut self, client: u64) -> Vec<Frame> {
		self.pins.retain(|_, window| *window != client);
		let mut frames = Vec::new();
		self.calls.retain(|_, relayed| {
			if relayed.window == client {
				let error =
					browser_error("window_closed", "the Tern window showing the browser closed");
				frames.push((relayed.script, Reply::Browser { id: relayed.id, json: error }));
				return false;
			}
			relayed.script != client
		});
		frames
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The JSON of a [`Reply::Browser`] to `to`, else a panic.
	fn browser(frame: Frame, to: u64) -> (u64, Json) {
		match frame {
			(conn, Reply::Browser { id, json }) if conn == to => {
				(id, serde_json::from_str(&json).expect("answers are JSON"))
			},
			other => panic!("not a browser answer to {to}: {other:?}"),
		}
	}

	/// The call id of a [`Reply::BrowserCall`] to `to`, else a panic.
	fn call(frame: Frame, to: u64) -> u64 {
		match frame {
			(conn, Reply::BrowserCall { call, .. }) if conn == to => call,
			other => panic!("not a call to {to}: {other:?}"),
		}
	}

	#[test]
	fn opens_pin_their_block_until_it_closes_and_answers_come_from_the_callee_only() {
		let mut relay = Relay::default();
		let (script, window, other) = (1, 2, 3);
		let open = call(
			relay.ask(script, 7, String::from(r#"{"op":"open","owner":5}"#), |_| Some(window)),
			window,
		);
		assert_eq!(
			relay.answer(other, open, String::from(r#"{"ok":{"block":9}}"#)),
			None,
			"not its call"
		);
		let (id, answer) = browser(
			relay
				.answer(window, open, String::from(r#"{"ok":{"block":9}}"#))
				.expect("answered"),
			script,
		);
		assert_eq!((id, answer["ok"]["block"].as_u64()), (7, Some(9)));
		assert_eq!(relay.answer(window, open, String::from("{}")), None, "answered once");
		// The pinned window is offered for the block; another op is not.
		let state = call(
			relay.ask(script, 8, String::from(r#"{"op":"state","block":9}"#), |pinned| {
				assert_eq!(pinned, Some(window));
				pinned
			}),
			window,
		);
		relay.answer(window, state, String::from(r#"{"ok":{}}"#));
		relay.ask(script, 9, String::from(r#"{"op":"blocks"}"#), |pinned| {
			assert_eq!(pinned, None);
			Some(other)
		});
		// A failed close keeps the pin; a successful one drops it.
		let close =
			call(relay.ask(script, 10, String::from(r#"{"op":"close","block":9}"#), |p| p), window);
		relay.answer(window, close, browser_error("failed", "no"));
		let close =
			call(relay.ask(script, 11, String::from(r#"{"op":"close","block":9}"#), |p| p), window);
		relay.answer(window, close, String::from(r#"{"ok":{}}"#));
		relay.ask(script, 12, String::from(r#"{"op":"state","block":9}"#), |pinned| {
			assert_eq!(pinned, None);
			Some(window)
		});
	}

	#[test]
	fn a_window_leaving_fails_its_calls_and_a_script_leaving_forgets_its_own() {
		let mut relay = Relay::default();
		let (script, window) = (1, 2);
		let (_, bad) = browser(relay.ask(script, 1, String::from("[1]"), |_| Some(window)), script);
		assert_eq!(bad["error"]["kind"], "invalid");
		let (_, none) =
			browser(relay.ask(script, 2, String::from(r#"{"op":"blocks"}"#), |_| None), script);
		assert_eq!(none["error"]["kind"], "no_window");
		let open = call(
			relay.ask(script, 3, String::from(r#"{"op":"open","owner":1}"#), |_| Some(window)),
			window,
		);
		relay.answer(window, open, String::from(r#"{"ok":{"block":4}}"#));
		let broken =
			call(relay.ask(script, 7, String::from(r#"{"op":"blocks"}"#), |_| Some(window)), window);
		let (_, failed) = browser(
			relay
				.answer(window, broken, String::from(r#"{"ok":"#))
				.expect("answered"),
			script,
		);
		assert_eq!(failed["error"]["kind"], "failed", "an answer that is not JSON");
		call(relay.ask(script, 4, String::from(r#"{"op":"state","block":4}"#), |p| p), window);
		let frames = relay.left(window);
		assert_eq!(frames.len(), 1);
		let (id, closed) = browser(frames.into_iter().next().expect("one"), script);
		assert_eq!((id, closed["error"]["kind"].as_str()), (4, Some("window_closed")));
		relay.ask(script, 5, String::from(r#"{"op":"state","block":4}"#), |pinned| {
			assert_eq!(pinned, None, "its pins went with it");
			None
		});
		let late = call(relay.ask(script, 6, String::from(r#"{"op":"blocks"}"#), |_| Some(3)), 3);
		assert!(relay.left(script).is_empty());
		assert_eq!(relay.answer(3, late, String::from(r#"{"ok":{}}"#)), None, "its script is gone");
	}
}
