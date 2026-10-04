//! TSP framing: splitting an APC body into verb, parameters and body,
//! reassembling chunked messages, and encoding terminal → program messages.
//!
//! ```text
//! ESC _ tsp ; <verb> [; <key>=<value>]* ; <body> ESC \
//! ```
//!
//! A segment after the verb is a parameter only when it looks like one
//! (`[A-Za-z0-9_-]+=` followed by printable ASCII other than `;`) and another
//! `;` follows it; the body is the rest, exactly as omp's `splitTspMessage`.
//! A body larger than the sender's limit arrives in chunks tagged `c=<id>`,
//! with `m=1` on every chunk but the last; the bodies join byte-wise. Every
//! chunk is split like a whole message, so a sender must not cut a body where
//! the next piece would start with a parameter-shaped segment
//! ([`tsp_chunks`]).

use serde_json::Value;

/// The APC prefix of every TSP message (after `ESC _`).
pub(crate) const PREFIX: &[u8] = b"tsp;";
/// The largest body the terminal asks senders to emit before chunking.
pub(crate) const APC_LIMIT: usize = 65_536;
/// The largest joined message: a 16 MiB blob in base64, with room to spare.
pub(crate) const MAX_MESSAGE: usize = 24 << 20;
/// A chunk sequence idle this long (host clock, ms) is dropped.
pub(crate) const CHUNK_TIMEOUT_MS: u64 = 1_000;

/// One TSP message: verb, parameters and body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Message {
	/// The one-letter verb (longer ones are carried and ignored).
	pub(crate) verb:   String,
	/// `key=value` parameters, in order.
	pub(crate) params: Vec<(String, String)>,
	/// The raw body.
	pub(crate) body:   Vec<u8>,
}

impl Message {
	/// A parameter's value.
	pub(crate) fn param(&self, key: &str) -> Option<&str> {
		self
			.params
			.iter()
			.find(|(k, _)| k == key)
			.map(|(_, v)| v.as_str())
	}
}

/// Splits the APC data after `tsp;` into a message, `None` when it has no
/// verb.
pub(crate) fn split(inner: &[u8]) -> Option<Message> {
	let Some(semi) = inner.iter().position(|&b| b == b';') else {
		return (!inner.is_empty()).then(|| Message {
			verb:   String::from_utf8_lossy(inner).into_owned(),
			params: Vec::new(),
			body:   Vec::new(),
		});
	};
	if semi == 0 {
		return None;
	}
	let verb = String::from_utf8_lossy(&inner[..semi]).into_owned();
	let mut params = Vec::new();
	let mut pos = semi + 1;
	while let Some(len) = inner[pos..].iter().position(|&b| b == b';') {
		let segment = &inner[pos..pos + len];
		let Some((key, value)) = parameter(segment) else {
			break;
		};
		params.push((key, value));
		pos += len + 1;
	}
	Some(Message { verb, params, body: inner[pos..].to_vec() })
}

/// A `key=value` segment (`^[A-Za-z0-9_-]+=[\x21-\x3a\x3c-\x7e]*$`).
fn parameter(segment: &[u8]) -> Option<(String, String)> {
	let eq = segment.iter().position(|&b| b == b'=')?;
	let (key, value) = (&segment[..eq], &segment[eq + 1..]);
	let key_ok = !key.is_empty() && key.iter().copied().all(key_byte);
	let value_ok = value.iter().copied().all(value_byte);
	(key_ok && value_ok).then(|| {
		(String::from_utf8_lossy(key).into_owned(), String::from_utf8_lossy(value).into_owned())
	})
}

/// A byte of a parameter key.
const fn key_byte(b: u8) -> bool {
	b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// A byte of a parameter value: printable ASCII other than `;`.
fn value_byte(b: u8) -> bool {
	(0x21..=0x7e).contains(&b) && b != b';'
}

/// Whether [`split`] would take the start of `rest`, placed right after a
/// message's parameters, as one more parameter: a `key=value` segment with
/// a `;` after it.
fn leads_with_parameter(rest: &[u8]) -> bool {
	let key = rest.iter().take_while(|&&b| key_byte(b)).count();
	if key == 0 || rest.get(key) != Some(&b'=') {
		return false;
	}
	rest[key + 1..].iter().find(|&&b| !value_byte(b)) == Some(&b';')
}

/// Splits a TSP message body into chunk bodies that a receiver's parser reads
/// back whole.
///
/// A sender writes them as `c=<id>` messages with `m=1` on all but the last.
/// Each chunk is `limit` bytes or shorter, cut at the nearest point before
/// (when there is none before, after) where a cut is safe: on a UTF-8
/// character boundary, and where the next piece doesn't lead with a
/// parameter-shaped segment (`key=value;`), which the parser would read as a
/// parameter of that chunk and drop from its body. The cut before a `;` is
/// always safe, so a body with a `;` in every `limit` bytes chunks within
/// `limit`. A body of at most `limit` bytes is one chunk; an empty one has
/// none.
pub fn tsp_chunks(body: &[u8], limit: usize) -> impl Iterator<Item = &[u8]> {
	let mut start = 0;
	std::iter::from_fn(move || {
		(start < body.len()).then(|| {
			let end = chunk_end(body, start, limit);
			let piece = &body[start..end];
			start = end;
			piece
		})
	})
}

/// Where the chunk of `body` starting at `start` ends ([`tsp_chunks`]).
fn chunk_end(body: &[u8], start: usize, limit: usize) -> usize {
	let target = start.saturating_add(limit.max(1));
	if target >= body.len() {
		return body.len();
	}
	let safe = |at: usize| body[at] & 0xc0 != 0x80 && !leads_with_parameter(&body[at..]);
	(start + 1..=target)
		.rev()
		.find(|&at| safe(at))
		.or_else(|| (target + 1..body.len()).find(|&at| safe(at)))
		.unwrap_or(body.len())
}

/// A chunk sequence being joined.
#[derive(Clone, Debug)]
pub(crate) struct Pending {
	/// The verb every chunk carries.
	verb:   String,
	/// The sender's chunk id (`c=`).
	chunk:  String,
	/// The first chunk's parameters (bar `c` and `m`).
	params: Vec<(String, String)>,
	/// The bodies so far.
	body:   Vec<u8>,
	/// Host clock (ms) at the last chunk.
	last:   u64,
}

/// What feeding one message to the reassembler gave.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Joined {
	/// A whole message to handle.
	Whole(Message),
	/// A chunk was stored; nothing to handle yet.
	Partial,
}

/// Reassembles chunked messages. One sequence is joined at a time: senders
/// write a chunked message's chunks back to back, so any other TSP message
/// in between interrupts (and drops) it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Reassembler {
	/// The sequence in progress.
	pending: Option<Pending>,
}

impl Reassembler {
	/// Feeds one message at host time `now`. Returns what to handle, plus
	/// the error message of a sequence it dropped on the way.
	pub(crate) fn feed(&mut self, message: Message, now: u64) -> (Option<Joined>, Option<String>) {
		let mut dropped = self.expire(now);
		let chunk = message.param("c").map(str::to_owned);
		let more = message.param("m") == Some("1");
		if let Some(pending) = &self.pending
			&& (chunk.as_deref() != Some(pending.chunk.as_str()) || message.verb != pending.verb)
		{
			let pending = self.pending.take().expect("checked");
			dropped = Some(format!(
				"chunked {} message c={} dropped: interrupted",
				pending.verb, pending.chunk
			));
		}
		let Some(chunk) = chunk else {
			return (Some(Joined::Whole(message)), dropped);
		};
		let pending = self.pending.get_or_insert_with(|| Pending {
			verb:   message.verb.clone(),
			chunk:  chunk.clone(),
			params: message
				.params
				.iter()
				.filter(|(k, _)| k != "c" && k != "m")
				.cloned()
				.collect(),
			body:   Vec::new(),
			last:   now,
		});
		if pending.body.len() + message.body.len() > MAX_MESSAGE {
			self.pending = None;
			return (
				None,
				Some(format!(
					"chunked {} message c={chunk} dropped: over {MAX_MESSAGE} bytes",
					message.verb
				)),
			);
		}
		pending.body.extend_from_slice(&message.body);
		pending.last = now;
		if more {
			return (Some(Joined::Partial), dropped);
		}
		let Pending { verb, params, body, .. } = self.pending.take().expect("just stored");
		(Some(Joined::Whole(Message { verb, params, body })), dropped)
	}

	/// Drops a sequence idle for [`CHUNK_TIMEOUT_MS`] at host time `now`,
	/// returning its error message.
	pub(crate) fn expire(&mut self, now: u64) -> Option<String> {
		let pending = self.pending.as_ref()?;
		if now.saturating_sub(pending.last) < CHUNK_TIMEOUT_MS {
			return None;
		}
		let pending = self.pending.take()?;
		Some(format!("chunked {} message c={} dropped: timed out", pending.verb, pending.chunk))
	}

	/// Forgets the sequence in progress (RIS).
	pub(crate) fn reset(&mut self) {
		self.pending = None;
	}
}

/// `ESC _ tsp;<verb>;<json> ESC \`.
pub(crate) fn encode(verb: &str, value: &Value) -> Vec<u8> {
	let body = value.to_string();
	let mut out = Vec::with_capacity(body.len() + verb.len() + 8);
	out.extend_from_slice(b"\x1b_tsp;");
	out.extend_from_slice(verb.as_bytes());
	out.push(b';');
	out.extend_from_slice(body.as_bytes());
	out.extend_from_slice(b"\x1b\\");
	out
}

/// `ESC _ tsp;<verb>;<params>;<json> ESC \` with `params` already joined
/// (`k=v;k=v`).
pub(crate) fn encode_with(verb: &str, params: &str, value: &Value) -> Vec<u8> {
	let body = value.to_string();
	let mut out = Vec::with_capacity(body.len() + verb.len() + params.len() + 9);
	out.extend_from_slice(b"\x1b_tsp;");
	out.extend_from_slice(verb.as_bytes());
	out.push(b';');
	out.extend_from_slice(params.as_bytes());
	out.push(b';');
	out.extend_from_slice(body.as_bytes());
	out.extend_from_slice(b"\x1b\\");
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	fn msg(s: &str) -> Message {
		split(s.as_bytes()).expect("a message")
	}

	#[test]
	fn parameters_stop_at_the_first_segment_that_is_not_one() {
		let m = msg("b;id=ab;mime=image/png;QUJD");
		assert_eq!(m.verb, "b");
		assert_eq!(m.param("id"), Some("ab"));
		assert_eq!(m.param("mime"), Some("image/png"));
		assert_eq!(m.body, b"QUJD");
		// A JSON body with `;` and `=` inside stays whole.
		let m = msg(r#"f;{"a":"x=1;y"}"#);
		assert!(m.params.is_empty());
		assert_eq!(m.body, br#"{"a":"x=1;y"}"#);
		assert_eq!(msg("q").body, b"");
		assert!(split(b";x").is_none());
	}

	#[test]
	fn tsp_chunks_never_leave_a_parameter_shaped_piece() {
		let body = r#"{"t":"...abc=def;ghi é"}"#.as_bytes();
		let pieces: Vec<&[u8]> = tsp_chunks(body, 9).collect();
		// The naive cut at 9 would start the next piece with `abc=def;`.
		assert_eq!(pieces[0].len(), 8);
		for piece in &pieces {
			assert!(!piece.is_empty());
			assert!(std::str::from_utf8(piece).is_ok(), "{piece:?}");
			let m = split(&[b"f;c=1;m=1;".as_slice(), piece].concat()).expect("a message");
			assert_eq!(&m.body, piece);
		}
		assert_eq!(pieces.concat(), body);
	}

	#[test]
	fn chunks_join_and_interruptions_drop_them() {
		let mut r = Reassembler::default();
		assert_eq!(r.feed(msg("f;c=1;m=1;ab"), 0), (Some(Joined::Partial), None));
		let (whole, dropped) = r.feed(msg("f;c=1;cd"), 10);
		assert_eq!(
			whole,
			Some(Joined::Whole(Message {
				verb:   "f".into(),
				params: vec![],
				body:   b"abcd".to_vec(),
			}))
		);
		assert!(dropped.is_none());
		r.feed(msg("f;c=2;m=1;ab"), 0);
		let (whole, dropped) = r.feed(msg("o;{}"), 0);
		assert!(matches!(whole, Some(Joined::Whole(m)) if m.verb == "o"));
		assert!(dropped.is_some_and(|d| d.contains("interrupted")));
		r.feed(msg("f;c=3;m=1;ab"), 0);
		assert!(r.expire(999).is_none());
		assert!(r.expire(1_000).is_some_and(|d| d.contains("timed out")));
	}
}
