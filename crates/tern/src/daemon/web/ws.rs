//! WebSocket (RFC 6455), the server's side over a blocking TCP stream: the
//! handshake's accept key, messages in ([`Reader`]: masked, possibly
//! fragmented, pings answered, a close echoed) and out ([`Writer`]: one
//! unmasked frame each, shared by threads). The handshake offers no
//! extensions or subprotocols, so none apply.

use std::{
	io::{self, IoSlice, Read, Write as _},
	net::{Shutdown, TcpStream},
	sync::Arc,
};

use base64::Engine as _;
use parking_lot::Mutex;
use sha1::{Digest as _, Sha1};

/// What the accept key hashes after the client's key.
const GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// A continuation frame.
const CONTINUATION: u8 = 0x0;
/// A text frame.
const TEXT: u8 = 0x1;
/// A binary frame.
const BINARY: u8 = 0x2;
/// A close frame.
const CLOSE: u8 = 0x8;
/// A ping.
const PING: u8 = 0x9;
/// A pong.
const PONG: u8 = 0xa;

/// Close code: done.
pub(super) const NORMAL: u16 = 1000;
/// Close code: this end is going away (the daemon stopped).
pub(super) const GOING_AWAY: u16 = 1001;
/// Close code: the peer broke the framing.
const PROTOCOL_ERROR: u16 = 1002;
/// Close code: a message of a kind this endpoint does not take.
pub(super) const UNSUPPORTED: u16 = 1003;
/// Close code: a text message that is not UTF-8.
const INVALID_TEXT: u16 = 1007;
/// Close code: a message breaking this endpoint's rules.
pub(super) const POLICY: u16 = 1008;
/// Close code: a message larger than this endpoint takes.
const TOO_BIG: u16 = 1009;

/// The `Sec-WebSocket-Accept` answering a `Sec-WebSocket-Key`.
pub(super) fn accept(key: &str) -> String {
	let mut sha = Sha1::new();
	sha.update(key.trim().as_bytes());
	sha.update(GUID);
	base64::engine::general_purpose::STANDARD.encode(sha.finalize())
}

/// A whole message from the peer.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Message {
	/// A text message.
	Text(String),
	/// A binary message.
	Binary(Vec<u8>),
}

/// The sending half: each message one frame, written whole under a lock
/// so threads can share it.
pub(super) struct Writer {
	/// Where frames go.
	out:     Mutex<Out>,
	/// The same connection, to shut it down while a write holds the lock.
	control: TcpStream,
}

/// The stream and whether a close went out on it.
struct Out {
	/// The connection.
	stream: TcpStream,
	/// A close frame was sent: nothing may follow it.
	closed: bool,
}

impl Writer {
	/// Frames sent on `stream`.
	///
	/// # Errors
	/// When the stream cannot be cloned.
	pub(super) fn new(stream: TcpStream) -> io::Result<Self> {
		let control = stream.try_clone()?;
		Ok(Self { out: Mutex::new(Out { stream, closed: false }), control })
	}

	/// Sends a text message.
	///
	/// # Errors
	/// When the connection is closed or fails.
	pub(super) fn text(&self, text: &str) -> io::Result<()> {
		self.send(TEXT, &[], text.as_bytes())
	}

	/// Sends one daemon wire frame as a binary message: its little-endian
	/// `u32` length, then `payload` (the bytes the daemon's socket carries).
	///
	/// # Errors
	/// When the connection is closed or fails.
	pub(super) fn frame(&self, payload: &[u8]) -> io::Result<()> {
		let len = u32::try_from(payload.len()).map_err(|_| io::Error::other("frame too large"))?;
		self.send(BINARY, &len.to_le_bytes(), payload)
	}

	/// Sends a close with `code` and `reason` (cut to fit a control frame);
	/// nothing more goes out after it. A second close is a no-op.
	pub(super) fn close(&self, code: u16, reason: &str) {
		let mut end = reason.len().min(123);
		while !reason.is_char_boundary(end) {
			end -= 1;
		}
		let _ = self.send(CLOSE, &code.to_be_bytes(), &reason.as_bytes()[..end]);
	}

	/// Ends the connection both ways, unblocking threads reading or
	/// writing it.
	pub(super) fn shutdown(&self) {
		let _ = self.control.shutdown(Shutdown::Both);
	}

	/// Writes one final frame of `opcode` whose payload is `prefix` then
	/// `payload`.
	fn send(&self, opcode: u8, prefix: &[u8], payload: &[u8]) -> io::Result<()> {
		let _span =
			tracing::trace_span!("websocket_write", kind = opcode, bytes = payload.len()).entered();
		let len = prefix.len() + payload.len();
		let mut head = [0; 10];
		head[0] = 0x80 | opcode;
		let head_len = if len < 126 {
			head[1] = len as u8;
			2
		} else if let Ok(len) = u16::try_from(len) {
			head[1] = 126;
			head[2..4].copy_from_slice(&len.to_be_bytes());
			4
		} else {
			head[1] = 127;
			head[2..].copy_from_slice(&(len as u64).to_be_bytes());
			10
		};
		let mut out = self.out.lock();
		if out.closed {
			return Err(io::Error::new(io::ErrorKind::BrokenPipe, "the WebSocket is closed"));
		}
		out.closed = opcode == CLOSE;
		let mut parts =
			[IoSlice::new(&head[..head_len]), IoSlice::new(prefix), IoSlice::new(payload)];
		let mut parts = &mut parts[..];
		while !parts.is_empty() {
			match out.stream.write_vectored(parts) {
				Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
				Ok(n) => IoSlice::advance_slices(&mut parts, n),
				Err(e) if e.kind() == io::ErrorKind::Interrupted => {},
				Err(e) => return Err(e),
			}
		}
		Ok(())
	}
}

/// The receiving half: whole messages of at most `limit` bytes; pings are
/// answered and a close echoed through the [`Writer`].
pub(super) struct Reader<R> {
	/// The connection.
	stream: R,
	/// Where pongs and closes go.
	writer: Arc<Writer>,
	/// The largest message taken.
	limit:  usize,
}

impl<R: Read> Reader<R> {
	/// Messages from `stream` of at most `limit` bytes, answering on
	/// `writer`.
	pub(super) const fn new(stream: R, writer: Arc<Writer>, limit: usize) -> Self {
		Self { stream, writer, limit }
	}

	/// The next message; `None` once the peer closed (its close echoed).
	///
	/// # Errors
	/// When the stream fails or ends, or the peer breaks the protocol or
	/// sends more than the limit (closed with the matching code first).
	pub(super) fn receive(&mut self) -> io::Result<Option<Message>> {
		let _span = tracing::trace_span!("websocket_read").entered();
		// The data message being assembled: its opcode and payload so far.
		let mut message: Option<(u8, Vec<u8>)> = None;
		loop {
			let mut head = [0; 2];
			self.stream.read_exact(&mut head)?;
			let fin = head[0] & 0x80 != 0;
			let opcode = head[0] & 0x0f;
			if head[0] & 0x70 != 0 {
				return self.fail(PROTOCOL_ERROR, "reserved bits are set");
			}
			if head[1] & 0x80 == 0 {
				return self.fail(PROTOCOL_ERROR, "a client frame must be masked");
			}
			let len = match head[1] & 0x7f {
				126 => {
					let mut len = [0; 2];
					self.stream.read_exact(&mut len)?;
					u64::from(u16::from_be_bytes(len))
				},
				127 => {
					let mut len = [0; 8];
					self.stream.read_exact(&mut len)?;
					u64::from_be_bytes(len)
				},
				len => u64::from(len),
			};
			let mut mask = [0; 4];
			self.stream.read_exact(&mut mask)?;
			if opcode & 0x08 != 0 {
				if !fin || len > 125 {
					return self.fail(PROTOCOL_ERROR, "a control frame is short and whole");
				}
				let mut payload = [0; 125];
				let payload = &mut payload[..len as usize];
				self.stream.read_exact(payload)?;
				unmask(payload, mask);
				match opcode {
					CLOSE => {
						let code = payload
							.get(..2)
							.map_or(NORMAL, |c| u16::from_be_bytes([c[0], c[1]]));
						self.writer.close(code, "");
						return Ok(None);
					},
					PING => self.writer.send(PONG, &[], payload)?,
					PONG => {},
					_ => return self.fail(PROTOCOL_ERROR, "an unknown control frame"),
				}
				continue;
			}
			let (kind, mut payload) = match (opcode, message.take()) {
				(CONTINUATION, Some(started)) => started,
				(TEXT | BINARY, None) => (opcode, Vec::new()),
				(CONTINUATION, None) => {
					return self.fail(PROTOCOL_ERROR, "a continuation without a message");
				},
				(TEXT | BINARY, Some(_)) => {
					return self.fail(PROTOCOL_ERROR, "a message inside another");
				},
				_ => return self.fail(PROTOCOL_ERROR, "an unknown data frame"),
			};
			let start = payload.len();
			if len > (self.limit - start) as u64 {
				return self.fail(TOO_BIG, "the message is too large");
			}
			// Grows as bytes arrive, not as the header claims.
			let read = (&mut self.stream).take(len).read_to_end(&mut payload)?;
			if read as u64 != len {
				return Err(io::ErrorKind::UnexpectedEof.into());
			}
			unmask(&mut payload[start..], mask);
			if !fin {
				message = Some((kind, payload));
				continue;
			}
			return match kind {
				TEXT => match String::from_utf8(payload) {
					Ok(text) => Ok(Some(Message::Text(text))),
					Err(_) => self.fail(INVALID_TEXT, "a text message must be UTF-8"),
				},
				_ => Ok(Some(Message::Binary(payload))),
			};
		}
	}

	/// Closes with `code` for `why` and fails with it.
	fn fail<T>(&self, code: u16, why: &str) -> io::Result<T> {
		self.writer.close(code, why);
		Err(io::Error::new(io::ErrorKind::InvalidData, why.to_owned()))
	}
}

/// Undoes the client's masking of `bytes`.
fn unmask(bytes: &mut [u8], mask: [u8; 4]) {
	for (byte, m) in bytes.iter_mut().zip(mask.iter().cycle()) {
		*byte ^= m;
	}
}

#[cfg(test)]
mod tests {
	use std::net::TcpListener;

	use super::*;

	#[test]
	fn the_accept_key_is_the_rfc_example() {
		assert_eq!(accept("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
	}

	/// A masked client frame.
	fn client_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
		let mask = [0x12, 0x34, 0x56, 0x78];
		let mut frame = vec![(u8::from(fin) << 7) | opcode];
		match payload.len() {
			n if n < 126 => frame.push(0b1000_0000 | n as u8),
			n => {
				frame.push(0b1000_0000 | 0x7e);
				frame.extend_from_slice(&(n as u16).to_be_bytes());
			},
		}
		frame.extend_from_slice(&mask);
		frame.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
		frame
	}

	/// A writer on a connected socket whose other end is returned.
	fn writer() -> (Arc<Writer>, TcpStream) {
		let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
		let peer = TcpStream::connect(listener.local_addr().expect("an address")).expect("connects");
		let (ours, _) = listener.accept().expect("accepts");
		(Arc::new(Writer::new(ours).expect("a writer")), peer)
	}

	#[test]
	fn fragments_join_around_an_answered_ping_and_a_close_ends_the_stream() {
		let (writer, mut peer) = writer();
		let mut bytes = client_frame(false, TEXT, b"hel");
		bytes.extend(client_frame(true, PING, b"hi"));
		bytes.extend(client_frame(true, CONTINUATION, "lo, wörld".as_bytes()));
		bytes.extend(client_frame(true, BINARY, &[7; 300]));
		bytes.extend(client_frame(true, CLOSE, &NORMAL.to_be_bytes()));
		let mut reader = Reader::new(&bytes[..], Arc::clone(&writer), 1 << 20);
		assert_eq!(reader.receive().expect("a message"), Some(Message::Text("hello, wörld".into())));
		assert_eq!(reader.receive().expect("a message"), Some(Message::Binary(vec![7; 300])));
		assert_eq!(reader.receive().expect("the close"), None);
		let mut answered = [0; 8];
		peer
			.read_exact(&mut answered)
			.expect("the pong and the close");
		assert_eq!(answered, [0x80 | PONG, 2, b'h', b'i', 0x80 | CLOSE, 2, 0x03, 0xe8]);
	}

	#[test]
	fn unmasked_oversized_and_interleaved_messages_are_refused() {
		let (writer, _peer) = writer();
		let mut unmasked = client_frame(true, TEXT, b"x");
		unmasked[1] &= 0x7f;
		let oversized = client_frame(true, BINARY, &[0; 200]);
		let mut interleaved = client_frame(false, TEXT, b"a");
		interleaved.extend(client_frame(true, TEXT, b"b"));
		for bytes in [unmasked, oversized, interleaved] {
			let mut reader = Reader::new(&bytes[..], Arc::clone(&writer), 100);
			assert!(reader.receive().is_err());
		}
	}
}
