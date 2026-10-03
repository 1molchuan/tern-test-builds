//! The JSON script protocol: how a program that does not link Tern (omp's
//! `browser` tool) drives browser blocks over the daemon's socket (see the
//! [module docs](super#browser-automation)), without Tern's protobuf schema.
//!
//! Frames are delimited as on the wire ([`read_frame`]: a
//! little-endian `u32` length), each payload one UTF-8 JSON object. The
//! script greets with `{"hello":{}}` and hears `{"welcome":{}}`, then each
//! `{"id":N,"browser":OP}` (`OP` a browser op, `{"op":…}`) is answered,
//! in any order, by `{"id":N,"browser":ANSWER}` (`{"ok":…}` or
//! `{"error":{"kind","message"}}`). Members and message kinds a side does
//! not know are skipped; a frame that is no such object ends the connection.
//! A JSON script is a [`ClientKind::Cli`] client of the first window's key.
//!
//! A connection's first frame picks its protocol ([`opens`]): a JSON object
//! starts with `{`, which no protobuf `Request` does (0x7B would be field 15
//! opening a group, which proto3 never writes). The network service and
//! `tern web serve` open every connection with the protobuf hello they
//! stamp, so a remote client never speaks this protocol and never passes for
//! a local script.
//!
//! # Example
//! ```text
//! → {"hello":{}}
//! ← {"welcome":{}}
//! → {"id":1,"browser":{"op":"open","owner":3,"url":"https://example.com"}}
//! ← {"id":1,"browser":{"ok":{"block":12,"url":"https://example.com/"}}}
//! ```
//!
//! [`ClientKind::Cli`]: super::wire::ClientKind::Cli
//! [`read_frame`]: super::wire::read_frame

use serde::Deserialize;
use serde_json::value::RawValue;

use super::wire::{DecodeError, Reply};

/// Whether `payload`, a connection's first frame, opens a JSON script's
/// conversation rather than a protobuf one.
pub(super) fn opens(payload: &[u8]) -> bool {
	payload.first() == Some(&b'{')
}

/// What a JSON script says.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Message {
	/// `{"hello":…}`: greet it.
	Hello,
	/// `{"id":…,"browser":…}`: the browser op `json` under the script's `id`.
	Browser {
		/// The script's id for the answer.
		id:   u64,
		/// The op, verbatim.
		json: String,
	},
}

/// A frame's members this build reads.
#[derive(Deserialize)]
struct Frame<'a> {
	/// The id a browser op's answer repeats.
	id:      Option<u64>,
	/// A hello.
	#[serde(borrow)]
	hello:   Option<&'a RawValue>,
	/// A browser op.
	#[serde(borrow)]
	browser: Option<&'a RawValue>,
}

/// A JSON script's frame `payload`.
///
/// # Errors
/// [`DecodeError::Malformed`] when it is not a JSON object, or carries a
/// browser op without an id; [`DecodeError::Unknown`] when it says nothing
/// this build knows.
pub(super) fn decode(payload: &[u8]) -> Result<Message, DecodeError> {
	if !opens(payload) {
		return Err(DecodeError::Malformed);
	}
	let frame: Frame<'_> = serde_json::from_slice(payload).map_err(|_| DecodeError::Malformed)?;
	match frame {
		Frame { hello: Some(_), .. } => Ok(Message::Hello),
		Frame { browser: Some(op), id: Some(id), .. } => {
			Ok(Message::Browser { id, json: op.get().to_owned() })
		},
		Frame { browser: Some(_), id: None, .. } => Err(DecodeError::Malformed),
		Frame { .. } => Err(DecodeError::Unknown),
	}
}

/// `reply` as a JSON script's frame payload: its welcome and its browser
/// answers, the only replies to what a JSON script can say (`None` for any
/// other).
pub(super) fn encode(reply: &Reply) -> Option<Vec<u8>> {
	match reply {
		Reply::Welcome { .. } => Some(br#"{"welcome":{}}"#.to_vec()),
		// Every answer the relay hands on is JSON (`Relay::answer`).
		Reply::Browser { id, json } => {
			Some(format!(r#"{{"id":{id},"browser":{json}}}"#).into_bytes())
		},
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn frames_decode_to_what_they_say_and_only_objects_with_an_op_id_pass() {
		assert_eq!(decode(br#"{"hello":{},"from":"omp"}"#), Ok(Message::Hello));
		assert_eq!(
			decode(br#"{"id":7,"browser":{"op":"state", "block":3}}"#),
			Ok(Message::Browser { id: 7, json: String::from(r#"{"op":"state", "block":3}"#) }),
			"the op passes verbatim"
		);
		// A newer script's message kind is skipped.
		assert_eq!(decode(br#"{"id":8,"capture":{}}"#), Err(DecodeError::Unknown));
		for broken in [
			&br#"{"browser":{"op":"state"}}"#[..],
			br#"{"id":-1,"browser":{}}"#,
			br#"{"id":1,"browser":"#,
			b"[7,null,{}]",
			b"",
		] {
			assert_eq!(
				decode(broken),
				Err(DecodeError::Malformed),
				"{}",
				String::from_utf8_lossy(broken)
			);
		}
	}
}
