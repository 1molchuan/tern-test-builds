//! Pastes the composer can't take natively: images and copied files, read
//! through kitty's OSC 5522 paste events (omp's `enhanced-paste.ts`).
//!
//! # Wiring
//!
//! Once the chat's surface is open, the app writes [`Paste::start`]'s bytes
//! with `Session::write_raw`: `CSI ? 5522 h` turns on paste events. From then
//! on Tern no longer types a paste into the pane (not even as a bracketed
//! paste) unless it lands natively in the focused `editor` (plain clipboard
//! text does). Everything else — a screenshot, copied files, a paste while
//! the editor isn't focused — is announced as OSC 5522 packets: `status=OK`,
//! one `DATA` with `mime=.` listing the MIME types (`text/plain`,
//! `image/png`, `text/uri-list`), `DONE`, each a one-time password attached.
//! They arrive as `Input::Clipboard(payload)`; every one goes to
//! [`Paste::feed`], whose [`PasteStep::Write`] answers go back through
//! `write_raw` (the read request for the chosen type), and whose
//! [`PasteStep::Image`] / [`PasteStep::Text`] are the pasted content. Before
//! quitting, the app writes [`Paste::stop`]'s bytes (`CSI ? 5522 l`).

use std::fmt::Write as _;

use stencil_encoding::base64::{self, Engine as _, STANDARD};

use crate::composer::Attachment;

/// The image types read, most preferred first.
const IMAGES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];
/// The text type read when there is no image.
const TEXT: &str = "text/plain";
/// The `mime` of kitty's type listing.
const LISTING: &str = ".";
/// `name=` of a read answering a paste event: base64 "Paste event".
const EVENT_NAME: &str = "UGFzdGUgZXZlbnQ=";

/// What feeding a packet asks the app to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasteStep {
	/// Write these bytes to the terminal (`Session::write_raw`).
	Write(Vec<u8>),
	/// A pasted image: attach it to the composer.
	Image(Attachment),
	/// Pasted text (newlines normalized to `\n`): insert it at the caret.
	Text(String),
}

/// Where a paste is.
#[derive(Debug, Default)]
enum State {
	/// No paste in progress.
	#[default]
	Idle,
	/// Collecting the MIME types a paste offers.
	Listing {
		mimes:   Vec<String>,
		/// The types came in one `mime=.` packet (kitty's form), so the read
		/// names its type in the payload.
		dot:     bool,
		/// The one-time password, base64 as received.
		pw:      Option<String>,
		/// The paste came from the primary selection.
		primary: bool,
	},
	/// Reading the chosen type.
	Reading { mime: String, data: Vec<u8> },
}

/// The OSC 5522 paste-event state machine.
#[derive(Debug, Default)]
pub struct Paste {
	state: State,
}

impl Paste {
	/// A paste reader with nothing in progress.
	pub fn new() -> Self {
		Self::default()
	}

	/// The bytes that turn paste events on (`CSI ? 5522 h`); write them once
	/// the surface is open.
	pub fn start(&mut self) -> Vec<u8> {
		self.state = State::Idle;
		b"\x1b[?5522h".to_vec()
	}

	/// The bytes that turn paste events off (`CSI ? 5522 l`), for quitting.
	pub fn stop(&mut self) -> Vec<u8> {
		self.state = State::Idle;
		b"\x1b[?5522l".to_vec()
	}

	/// Handles one OSC 5522 packet (`Input::Clipboard`: the bytes after
	/// `5522;`).
	pub fn feed(&mut self, payload: &[u8]) -> Vec<PasteStep> {
		let (head, body) = match payload.iter().position(|&b| b == b';') {
			Some(at) => (&payload[..at], &payload[at + 1..]),
			None => (payload, &[][..]),
		};
		let head = String::from_utf8_lossy(head);
		let field = |key: &str| {
			head
				.split(':')
				.filter_map(|part| part.split_once('='))
				.find_map(|(k, v)| (k == key).then_some(v))
		};
		if field("type") != Some("read") {
			return Vec::new();
		}
		match field("status") {
			Some("OK") => {
				if !matches!(self.state, State::Reading { .. }) {
					self.state = State::Listing {
						mimes:   Vec::new(),
						dot:     false,
						pw:      field("pw").map(str::to_owned),
						primary: field("loc") == Some("primary"),
					};
				}
				Vec::new()
			},
			Some("DATA") => {
				if let Some(mime) = field("mime").and_then(decode_text) {
					self.data(&mime, body);
				}
				Vec::new()
			},
			Some("DONE") => self.done(),
			Some(status) => {
				tracing::warn!(status, "a paste failed");
				self.state = State::Idle;
				Vec::new()
			},
			None => Vec::new(),
		}
	}

	/// A `DATA` packet of type `mime`.
	fn data(&mut self, mime: &str, body: &[u8]) {
		match &mut self.state {
			State::Idle => {},
			State::Listing { mimes, dot, .. } => {
				// Kitty (and Tern) list the types in one `mime=.` packet's
				// payload; the mode-5522 spec sends one empty packet per type.
				if mime != LISTING {
					mimes.push(mime.to_owned());
				} else if let Some(listing) = decode_text(body) {
					*dot = true;
					mimes.extend(
						listing
							.split_whitespace()
							.filter(|m| *m != LISTING)
							.map(str::to_owned),
					);
				}
			},
			State::Reading { mime: want, data } => {
				if want != mime || body.is_empty() {
					return;
				}
				match base64::decode_forgiving(body) {
					Ok(chunk) => data.extend_from_slice(&chunk),
					Err(error) => {
						tracing::warn!(%error, "a pasted chunk is not base64");
						self.state = State::Idle;
					},
				}
			},
		}
	}

	/// A `DONE` packet: the listing's read request, or the pasted content.
	fn done(&mut self) -> Vec<PasteStep> {
		match std::mem::take(&mut self.state) {
			State::Idle => Vec::new(),
			State::Listing { mimes, dot, pw, primary } => {
				let Some(mime) = choose(&mimes) else {
					tracing::debug!(?mimes, "the paste holds no text or image");
					return Vec::new();
				};
				let mut head = String::from("type=read");
				if primary {
					head.push_str(":loc=primary");
				}
				if let Some(pw) = pw {
					let _ = write!(head, ":pw={pw}:name={EVENT_NAME}");
				}
				let encoded = STANDARD.encode(mime);
				let packet = if dot {
					format!("\x1b]5522;{head};{encoded}\x07")
				} else {
					format!("\x1b]5522;{head}:mime={encoded}\x07")
				};
				self.state = State::Reading { mime: mime.to_owned(), data: Vec::new() };
				vec![PasteStep::Write(packet.into_bytes())]
			},
			State::Reading { mime, data } => {
				if data.is_empty() {
					tracing::debug!(mime, "the paste was empty");
					return Vec::new();
				}
				if mime.starts_with(TEXT) {
					let text = String::from_utf8_lossy(&data)
						.replace("\r\n", "\n")
						.replace('\r', "\n");
					return vec![PasteStep::Text(text)];
				}
				vec![PasteStep::Image(Attachment { data, mime })]
			},
		}
	}
}

/// The type to read: an image by preference, else plain text.
fn choose(mimes: &[String]) -> Option<&str> {
	IMAGES
		.iter()
		.find(|image| mimes.iter().any(|m| m == *image))
		.copied()
		.or_else(|| {
			let text = mimes.iter().find(|m| *m == TEXT);
			text
				.or_else(|| mimes.iter().find(|m| m.starts_with("text/plain;")))
				.map(String::as_str)
		})
}

/// Base64 text (a `mime` field, a listing) decoded to UTF-8.
fn decode_text(encoded: impl AsRef<[u8]>) -> Option<String> {
	let bytes = base64::decode_python(encoded.as_ref())?;
	String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The packets Tern sends for a paste offering text and a PNG.
	const ANNOUNCE: [&str; 3] = [
		"type=read:status=OK:pw=c2VjcmV0",
		// base64 "text/plain image/png\n"
		"type=read:status=DATA:mime=Lg==:pw=c2VjcmV0;dGV4dC9wbGFpbiBpbWFnZS9wbmcK",
		"type=read:status=DONE:pw=c2VjcmV0",
	];

	#[test]
	fn a_paste_event_reads_the_image_it_offers() {
		let mut paste = Paste::new();
		assert_eq!(paste.start(), b"\x1b[?5522h");
		let mut steps = Vec::new();
		for packet in ANNOUNCE {
			steps.extend(paste.feed(packet.as_bytes()));
		}
		// The read names the PNG (base64 "image/png") in kitty's dot form.
		assert_eq!(steps, [PasteStep::Write(
			b"\x1b]5522;type=read:pw=c2VjcmV0:name=UGFzdGUgZXZlbnQ=;aW1hZ2UvcG5n\x07".to_vec()
		)]);
		let reply = [
			"type=read:status=OK",
			// Two chunks, each encoded on its own: "\x89PN" and "G".
			"type=read:status=DATA:mime=aW1hZ2UvcG5n;iVBO",
			"type=read:status=DATA:mime=aW1hZ2UvcG5n;Rw==",
			"type=read:status=DONE",
		];
		let steps: Vec<_> = reply
			.iter()
			.flat_map(|p| paste.feed(p.as_bytes()))
			.collect();
		assert_eq!(steps, [PasteStep::Image(Attachment {
			data: b"\x89PNG".to_vec(),
			mime: "image/png".into(),
		})]);
	}
}
