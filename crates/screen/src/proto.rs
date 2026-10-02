//! What a viewer and a host's [`crate::Server`] say to each other.
//!
//! [`Request`]s in, [`Event`]s out. Both encode to compact little-endian
//! bytes ([`Request::encode`], [`Event::encode`]) for the Tern daemon's wire,
//! which carries them per session.
//!
//! Coordinates in requests and in [`Event::CursorAt`] and [`Cursor`] are the
//! shared display's own pixels ([`crate::Display::width`] ×
//! [`crate::Display::height`]); only frame tiles speak the frame's pixels,
//! which [`Event::Started`] sizes (smaller when the frame fits a viewer).

use stencil_color::Rgb8;

use crate::{Buttons, Display, Failure, FailureKind, Mods, Os, Rect, keys::Code};

/// Most frames a server keeps in flight without an [`Request::Ack`].
pub const WINDOW: u64 = 2;

/// What a session shares and how.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Open {
	/// The display ([`Display::id`]); `None`, or one the host no longer has:
	/// its main display.
	pub display: Option<String>,
	/// Frames fit within this many pixels, aspect kept (scaled down, never
	/// up); `None`: the display's own size.
	pub fit:     Option<[u32; 2]>,
	/// Photographic tiles may go as JPEG (a link where bandwidth counts);
	/// otherwise every tile is lossless.
	pub lossy:   bool,
}

/// Viewer → host.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
	/// Starts sharing (the first request), or starts over: another display,
	/// a retry after [`Event::Failed`]. Answered by [`Event::Host`], then
	/// [`Event::Started`] and frames, or [`Event::Failed`].
	Open(Open),
	/// Frames now fit within this size (`None`: the display's own); answered
	/// by [`Event::Started`] and a full frame.
	Fit(Option<[u32; 2]>),
	/// Frame `seq` and every one before it are shown: credit for more.
	Ack(u64),
	/// The pointer is at (`x`, `y`) with `buttons` held: the host moves its
	/// pointer there and presses or releases what changed.
	Pointer {
		/// Display px from the left.
		x:       f32,
		/// Display px from the top.
		y:       f32,
		/// Buttons held now.
		buttons: Buttons,
		/// Modifiers held now.
		mods:    Mods,
	},
	/// A scroll at (`x`, `y`): positive `dy` scrolls down (content moves
	/// up), positive `dx` right, as DOM wheel events.
	Wheel {
		/// Display px from the left.
		x:     f32,
		/// Display px from the top.
		y:     f32,
		/// Horizontal amount.
		dx:    f32,
		/// Vertical amount.
		dy:    f32,
		/// The amounts are lines (a notched wheel), else pixels.
		lines: bool,
		/// Modifiers held now.
		mods:  Mods,
	},
	/// Key `code` went down (again while held: a repeat) or up.
	Key {
		/// The physical key.
		code: Code,
		/// Pressed, else released.
		down: bool,
		/// Modifiers held now (after this event).
		mods: Mods,
	},
	/// Text typed as is, whatever the host's keyboard layout (an input
	/// method's commit, characters the host's layout lacks).
	Text(String),
	/// Puts text on the host's clipboard (before a paste chord).
	Clipboard(String),
	/// The viewer let go (lost focus): release every key and button held.
	Release,
	/// Ends the session (capture stops, everything held is released).
	Close,
}

/// How a tile's pixels travel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TileData {
	/// Every pixel this color.
	Solid(Rgb8),
	/// Lossless: the tile's pixels, LZ4-compressed.
	Lz4(Vec<u8>),
	/// Lossy: a JPEG of the tile.
	Jpeg(Vec<u8>),
}

/// One changed region of a frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
	/// Where, in frame px.
	pub rect: Rect,
	/// Its pixels.
	pub data: TileData,
}

/// The pointer's shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cursor {
	/// Width in display px.
	pub width:   u32,
	/// Height in display px.
	pub height:  u32,
	/// The point of the image at the pointer's position.
	pub hotspot: [u32; 2],
	/// Straight-alpha RGBA rows, `width × height × 4` bytes.
	pub rgba:    Vec<u8>,
}

/// Host → viewer.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
	/// The host and its displays: first answer to every [`Request::Open`],
	/// again when displays come, go or change mode.
	Host {
		/// Its operating system.
		os:       Os,
		/// What it can share.
		displays: Vec<Display>,
	},
	/// Sharing `display` as frames of `width` × `height`: the next frame
	/// covers all of it. Again after [`Request::Fit`] or a mode change.
	Started {
		/// The display shared.
		display: Display,
		/// Frame width.
		width:   u32,
		/// Frame height.
		height:  u32,
	},
	/// What changed; acknowledge with [`Request::Ack`].
	Frame {
		/// Its number (from 1, per session).
		seq:   u64,
		/// The changed tiles.
		tiles: Vec<Tile>,
	},
	/// The pointer's new shape; `None`: frames draw the pointer themselves
	/// (or it is hidden), so viewers draw none.
	Cursor(Option<Cursor>),
	/// The host's pointer moved (display px).
	CursorAt {
		/// From the left.
		x: f32,
		/// From the top.
		y: f32,
	},
	/// The host's clipboard now holds this text.
	Clipboard(String),
	/// `Some`: the host refuses injected input (the session is view only
	/// until it accepts again); `None`: input works again.
	Input(Option<Failure>),
	/// Sharing stopped; [`Request::Open`] tries again.
	Failed(Failure),
}

/// Bytes that are not a message: truncated, trailing or unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Malformed;

impl Request {
	/// Appends the encoded request to `out`.
	pub fn encode(&self, out: &mut Vec<u8>) {
		let mut e = Enc(out);
		match self {
			Self::Open(open) => {
				e.u8(0);
				e.opt(open.display.as_deref(), Enc::str);
				e.opt(open.fit.as_ref(), |e, &fit| e.size(fit));
				e.bool(open.lossy);
			},
			Self::Fit(fit) => {
				e.u8(1);
				e.opt(fit.as_ref(), |e, &fit| e.size(fit));
			},
			Self::Ack(seq) => {
				e.u8(2);
				e.u64(*seq);
			},
			Self::Pointer { x, y, buttons, mods } => {
				e.u8(3);
				e.f32(*x);
				e.f32(*y);
				e.u8(buttons.0);
				e.u8(mods.0);
			},
			Self::Wheel { x, y, dx, dy, lines, mods } => {
				e.u8(4);
				e.f32(*x);
				e.f32(*y);
				e.f32(*dx);
				e.f32(*dy);
				e.bool(*lines);
				e.u8(mods.0);
			},
			Self::Key { code, down, mods } => {
				e.u8(5);
				e.u16(code.0);
				e.bool(*down);
				e.u8(mods.0);
			},
			Self::Text(text) => {
				e.u8(6);
				e.str(text);
			},
			Self::Clipboard(text) => {
				e.u8(7);
				e.str(text);
			},
			Self::Release => e.u8(8),
			Self::Close => e.u8(9),
		}
	}

	/// The request `bytes` encode.
	///
	/// # Errors
	///
	/// [`Malformed`] for truncated, trailing or unknown bytes.
	pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
		let mut d = Dec(bytes);
		let request = match d.u8()? {
			0 => Self::Open(Open {
				display: d.opt(Dec::string)?,
				fit:     d.opt(Dec::size)?,
				lossy:   d.bool()?,
			}),
			1 => Self::Fit(d.opt(Dec::size)?),
			2 => Self::Ack(d.u64()?),
			3 => Self::Pointer {
				x:       d.f32()?,
				y:       d.f32()?,
				buttons: d.buttons()?,
				mods:    d.mods()?,
			},
			4 => Self::Wheel {
				x:     d.f32()?,
				y:     d.f32()?,
				dx:    d.f32()?,
				dy:    d.f32()?,
				lines: d.bool()?,
				mods:  d.mods()?,
			},
			5 => Self::Key { code: Code(d.u16()?), down: d.bool()?, mods: d.mods()? },
			6 => Self::Text(d.string()?),
			7 => Self::Clipboard(d.string()?),
			8 => Self::Release,
			9 => Self::Close,
			_ => return Err(Malformed),
		};
		d.end()?;
		Ok(request)
	}
}

impl Event {
	/// Appends the encoded event to `out`.
	pub fn encode(&self, out: &mut Vec<u8>) {
		let mut e = Enc(out);
		match self {
			Self::Host { os, displays } => {
				e.u8(0);
				e.u8(match os {
					Os::Mac => 0,
					Os::Windows => 1,
					Os::Linux => 2,
				});
				e.len(displays.len());
				for display in displays {
					e.display(display);
				}
			},
			Self::Started { display, width, height } => {
				e.u8(1);
				e.display(display);
				e.u32(*width);
				e.u32(*height);
			},
			Self::Frame { seq, tiles } => {
				// Reserved up front: each payload is appended once.
				let payloads: usize = tiles
					.iter()
					.map(|tile| match &tile.data {
						TileData::Solid(_) => 3,
						TileData::Lz4(bytes) | TileData::Jpeg(bytes) => 4 + bytes.len(),
					})
					.sum();
				e.0.reserve(1 + 8 + 4 + tiles.len() * (16 + 1) + payloads);
				e.u8(2);
				e.u64(*seq);
				e.len(tiles.len());
				for tile in tiles {
					e.rect(tile.rect);
					match &tile.data {
						TileData::Solid(color) => {
							e.u8(0);
							e.0.extend_from_slice(&color.0);
						},
						TileData::Lz4(bytes) => {
							e.u8(1);
							e.bytes(bytes);
						},
						TileData::Jpeg(bytes) => {
							e.u8(2);
							e.bytes(bytes);
						},
					}
				}
			},
			Self::Cursor(cursor) => {
				e.u8(3);
				e.opt(cursor.as_ref(), |e, cursor| {
					e.u32(cursor.width);
					e.u32(cursor.height);
					e.size(cursor.hotspot);
					e.bytes(&cursor.rgba);
				});
			},
			Self::CursorAt { x, y } => {
				e.u8(4);
				e.f32(*x);
				e.f32(*y);
			},
			Self::Clipboard(text) => {
				e.u8(5);
				e.str(text);
			},
			Self::Input(failure) => {
				e.u8(6);
				e.opt(failure.as_ref(), Enc::failure);
			},
			Self::Failed(failure) => {
				e.u8(7);
				e.failure(failure);
			},
		}
	}

	/// The event `bytes` encode.
	///
	/// # Errors
	///
	/// [`Malformed`] for truncated, trailing or unknown bytes.
	pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
		let mut d = Dec(bytes);
		let event = match d.u8()? {
			0 => {
				let os = match d.u8()? {
					0 => Os::Mac,
					1 => Os::Windows,
					2 => Os::Linux,
					_ => return Err(Malformed),
				};
				let n = d.len()?;
				let displays = (0..n).map(|_| d.display()).collect::<Result<_, _>>()?;
				Self::Host { os, displays }
			},
			1 => Self::Started { display: d.display()?, width: d.u32()?, height: d.u32()? },
			2 => {
				let seq = d.u64()?;
				let n = d.len()?;
				let mut tiles = Vec::with_capacity(n);
				for _ in 0..n {
					let rect = d.rect()?;
					let data = match d.u8()? {
						0 => {
							let rgb = d.take(3)?;
							TileData::Solid(Rgb8([rgb[0], rgb[1], rgb[2]]))
						},
						1 => TileData::Lz4(d.bytes()?),
						2 => TileData::Jpeg(d.bytes()?),
						_ => return Err(Malformed),
					};
					tiles.push(Tile { rect, data });
				}
				Self::Frame { seq, tiles }
			},
			3 => Self::Cursor(d.opt(|d| {
				let (width, height) = (d.u32()?, d.u32()?);
				let hotspot = d.size()?;
				let rgba = d.bytes()?;
				if rgba.len() as u64 != u64::from(width) * u64::from(height) * 4 {
					return Err(Malformed);
				}
				Ok(Cursor { width, height, hotspot, rgba })
			})?),
			4 => Self::CursorAt { x: d.f32()?, y: d.f32()? },
			5 => Self::Clipboard(d.string()?),
			6 => Self::Input(d.opt(Dec::failure)?),
			7 => Self::Failed(d.failure()?),
			_ => return Err(Malformed),
		};
		d.end()?;
		Ok(event)
	}
}

/// The encoder: appends to a buffer.
struct Enc<'a>(&'a mut Vec<u8>);

impl Enc<'_> {
	fn u8(&mut self, v: u8) {
		self.0.push(v);
	}

	fn bool(&mut self, v: bool) {
		self.u8(u8::from(v));
	}

	fn u16(&mut self, v: u16) {
		self.0.extend_from_slice(&v.to_le_bytes());
	}

	fn u32(&mut self, v: u32) {
		self.0.extend_from_slice(&v.to_le_bytes());
	}

	fn u64(&mut self, v: u64) {
		self.0.extend_from_slice(&v.to_le_bytes());
	}

	fn f32(&mut self, v: f32) {
		self.u32(v.to_bits());
	}

	/// A count of what follows.
	fn len(&mut self, n: usize) {
		self.u32(n as u32);
	}

	fn bytes(&mut self, v: &[u8]) {
		self.len(v.len());
		self.0.extend_from_slice(v);
	}

	fn str(&mut self, v: &str) {
		self.bytes(v.as_bytes());
	}

	fn size(&mut self, v: [u32; 2]) {
		self.u32(v[0]);
		self.u32(v[1]);
	}

	fn rect(&mut self, r: Rect) {
		self.u32(r.x);
		self.u32(r.y);
		self.u32(r.width);
		self.u32(r.height);
	}

	fn opt<T: ?Sized>(&mut self, v: Option<&T>, f: impl FnOnce(&mut Self, &T)) {
		match v {
			Some(v) => {
				self.u8(1);
				f(self, v);
			},
			None => self.u8(0),
		}
	}

	fn display(&mut self, d: &Display) {
		self.str(&d.id);
		self.str(&d.name);
		self.u32(d.width);
		self.u32(d.height);
		self.f32(d.scale);
		self.bool(d.primary);
	}

	fn failure(&mut self, f: &Failure) {
		self.u8(match f.kind {
			FailureKind::CapturePermission => 0,
			FailureKind::InputPermission => 1,
			FailureKind::Unsupported => 2,
			FailureKind::DisplayGone => 3,
			FailureKind::Other => 4,
		});
		self.str(&f.message);
	}
}

/// The decoder: consumes a message's bytes front to back.
struct Dec<'a>(&'a [u8]);

impl Dec<'_> {
	const fn take(&mut self, n: usize) -> Result<&[u8], Malformed> {
		if self.0.len() < n {
			return Err(Malformed);
		}
		let (head, rest) = self.0.split_at(n);
		self.0 = rest;
		Ok(head)
	}

	fn array<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
		let mut out = [0; N];
		out.copy_from_slice(self.take(N)?);
		Ok(out)
	}

	fn u8(&mut self) -> Result<u8, Malformed> {
		Ok(self.take(1)?[0])
	}

	fn bool(&mut self) -> Result<bool, Malformed> {
		match self.u8()? {
			0 => Ok(false),
			1 => Ok(true),
			_ => Err(Malformed),
		}
	}

	fn u16(&mut self) -> Result<u16, Malformed> {
		self.array().map(u16::from_le_bytes)
	}

	fn u32(&mut self) -> Result<u32, Malformed> {
		self.array().map(u32::from_le_bytes)
	}

	fn u64(&mut self) -> Result<u64, Malformed> {
		self.array().map(u64::from_le_bytes)
	}

	fn f32(&mut self) -> Result<f32, Malformed> {
		self.u32().map(f32::from_bits)
	}

	/// A count, bounded by the bytes left (each item takes at least one).
	fn len(&mut self) -> Result<usize, Malformed> {
		let n = self.u32()? as usize;
		if n > self.0.len() {
			return Err(Malformed);
		}
		Ok(n)
	}

	fn bytes(&mut self) -> Result<Vec<u8>, Malformed> {
		let n = self.u32()? as usize;
		Ok(self.take(n)?.to_vec())
	}

	fn string(&mut self) -> Result<String, Malformed> {
		String::from_utf8(self.bytes()?).map_err(|_| Malformed)
	}

	fn size(&mut self) -> Result<[u32; 2], Malformed> {
		Ok([self.u32()?, self.u32()?])
	}

	fn rect(&mut self) -> Result<Rect, Malformed> {
		Ok(Rect {
			x:      self.u32()?,
			y:      self.u32()?,
			width:  self.u32()?,
			height: self.u32()?,
		})
	}

	/// Modifiers: no bits beyond the four [`Mods`] knows.
	fn mods(&mut self) -> Result<Mods, Malformed> {
		match self.u8()? {
			bits @ 0..=0x0f => Ok(Mods(bits)),
			_ => Err(Malformed),
		}
	}

	/// Buttons: no bits beyond [`crate::Button::ALL`].
	fn buttons(&mut self) -> Result<Buttons, Malformed> {
		match self.u8()? {
			bits @ 0..=0x1f => Ok(Buttons(bits)),
			_ => Err(Malformed),
		}
	}

	fn opt<T>(
		&mut self,
		f: impl FnOnce(&mut Self) -> Result<T, Malformed>,
	) -> Result<Option<T>, Malformed> {
		match self.u8()? {
			0 => Ok(None),
			1 => f(self).map(Some),
			_ => Err(Malformed),
		}
	}

	fn display(&mut self) -> Result<Display, Malformed> {
		Ok(Display {
			id:      self.string()?,
			name:    self.string()?,
			width:   self.u32()?,
			height:  self.u32()?,
			scale:   self.f32()?,
			primary: self.bool()?,
		})
	}

	fn failure(&mut self) -> Result<Failure, Malformed> {
		let kind = match self.u8()? {
			0 => FailureKind::CapturePermission,
			1 => FailureKind::InputPermission,
			2 => FailureKind::Unsupported,
			3 => FailureKind::DisplayGone,
			4 => FailureKind::Other,
			_ => return Err(Malformed),
		};
		Ok(Failure { kind, message: self.string()? })
	}

	const fn end(&self) -> Result<(), Malformed> {
		if self.0.is_empty() {
			Ok(())
		} else {
			Err(Malformed)
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{Button, keys::Code};

	fn display() -> Display {
		Display {
			id:      "DP-1".into(),
			name:    "DELL U2720Q".into(),
			width:   3840,
			height:  2160,
			scale:   1.5,
			primary: true,
		}
	}

	fn requests() -> Vec<Request> {
		vec![
			Request::Open(Open::default()),
			Request::Open(Open {
				display: Some("é 1".into()),
				fit:     Some([1280, 720]),
				lossy:   true,
			}),
			Request::Fit(None),
			Request::Fit(Some([640, 400])),
			Request::Ack(u64::MAX - 3),
			Request::Pointer {
				x:       12.5,
				y:       -0.25,
				buttons: Buttons(Button::Left.bit().0 | Button::Forward.bit().0),
				mods:    Mods::SHIFT | Mods::META,
			},
			Request::Wheel {
				x:     1.0,
				y:     2.0,
				dx:    -3.5,
				dy:    120.0,
				lines: true,
				mods:  Mods::CONTROL,
			},
			Request::Key { code: Code::RIGHT_ALT, down: true, mods: Mods::ALT },
			Request::Key { code: Code(0x04), down: false, mods: Mods::NONE },
			Request::Text("héllo 🌍".into()),
			Request::Text(String::new()),
			Request::Clipboard("line\nline".into()),
			Request::Release,
			Request::Close,
		]
	}

	fn events() -> Vec<Event> {
		vec![
			Event::Host { os: Os::Linux, displays: vec![display(), Display::default()] },
			Event::Host { os: Os::Windows, displays: vec![] },
			Event::Started { display: display(), width: 1920, height: 1080 },
			Event::Frame { seq: 7, tiles: vec![] },
			Event::Frame {
				seq:   8,
				tiles: vec![
					Tile {
						rect: Rect { x: 0, y: 64, width: 64, height: 16 },
						data: TileData::Solid(Rgb8([1, 2, 3])),
					},
					Tile {
						rect: Rect { x: 64, y: 0, width: 64, height: 64 },
						data: TileData::Lz4(vec![9; 40]),
					},
					Tile {
						rect: Rect { x: 128, y: 0, width: 3, height: 5 },
						data: TileData::Jpeg(vec![0xff, 0xd8, 0, 0xff, 0xd9]),
					},
				],
			},
			Event::Cursor(None),
			Event::Cursor(Some(Cursor {
				width:   2,
				height:  1,
				hotspot: [1, 0],
				rgba:    vec![0, 0, 0, 255, 255, 255, 255, 128],
			})),
			Event::CursorAt { x: 100.5, y: 3.0 },
			Event::Clipboard("copied ✂".into()),
			Event::Input(None),
			Event::Input(Some(Failure::new(FailureKind::InputPermission, "Allow Accessibility"))),
			Event::Failed(Failure::new(FailureKind::DisplayGone, "unplugged")),
			Event::Failed(Failure::new(FailureKind::CapturePermission, "")),
			Event::Failed(Failure::new(FailureKind::Unsupported, "no session")),
			Event::Failed(Failure::new(FailureKind::Other, "?")),
		]
	}

	fn encoded<T>(value: &T, encode: impl Fn(&T, &mut Vec<u8>)) -> Vec<u8> {
		let mut out = vec![];
		encode(value, &mut out);
		out
	}

	#[test]
	fn requests_round_trip() {
		for request in requests() {
			let bytes = encoded(&request, Request::encode);
			assert_eq!(Request::decode(&bytes), Ok(request));
		}
	}

	#[test]
	fn events_round_trip() {
		for event in events() {
			let bytes = encoded(&event, Event::encode);
			assert_eq!(Event::decode(&bytes), Ok(event));
		}
	}

	#[test]
	fn encode_appends() {
		let mut out = vec![0xaa];
		Request::Ack(1).encode(&mut out);
		assert_eq!(out[0], 0xaa);
		assert_eq!(Request::decode(&out[1..]), Ok(Request::Ack(1)));
	}

	#[test]
	fn truncated_and_trailing_bytes_are_malformed() {
		for request in requests() {
			let mut bytes = encoded(&request, Request::encode);
			for n in 0..bytes.len() {
				assert_eq!(Request::decode(&bytes[..n]), Err(Malformed), "{request:?} cut at {n}");
			}
			bytes.push(0);
			assert_eq!(Request::decode(&bytes), Err(Malformed), "{request:?} with a trailing byte");
		}
		for event in events() {
			let mut bytes = encoded(&event, Event::encode);
			for n in 0..bytes.len() {
				assert_eq!(Event::decode(&bytes[..n]), Err(Malformed), "{event:?} cut at {n}");
			}
			bytes.push(0);
			assert_eq!(Event::decode(&bytes), Err(Malformed), "{event:?} with a trailing byte");
		}
	}

	#[test]
	fn unknown_values_are_malformed() {
		// Unknown message tags.
		assert_eq!(Request::decode(&[10]), Err(Malformed));
		assert_eq!(Event::decode(&[8]), Err(Malformed));
		// A bool that is neither 0 nor 1 (`Open.lossy`).
		assert_eq!(Request::decode(&[0, 0, 0, 2]), Err(Malformed));
		// An option tag that is neither 0 nor 1.
		assert_eq!(Request::decode(&[1, 2]), Err(Malformed));
		// Modifier and button bits nobody defined.
		let pointer = |buttons: u8, mods: u8| {
			let mut bytes = vec![3];
			bytes.extend_from_slice(&[0; 8]);
			bytes.extend_from_slice(&[buttons, mods]);
			Request::decode(&bytes)
		};
		assert!(pointer(0x1f, 0x0f).is_ok());
		assert_eq!(pointer(0x20, 0), Err(Malformed));
		assert_eq!(pointer(0, 0x10), Err(Malformed));
		// Text that is not UTF-8.
		assert_eq!(Request::decode(&[6, 1, 0, 0, 0, 0xff]), Err(Malformed));
		// An unknown OS, tile encoding and failure kind.
		assert_eq!(Event::decode(&[0, 3, 0, 0, 0, 0]), Err(Malformed));
		let mut frame = vec![2];
		frame.extend_from_slice(&1u64.to_le_bytes());
		frame.extend_from_slice(&1u32.to_le_bytes());
		frame.extend_from_slice(&[0; 16]);
		frame.extend_from_slice(&[3, 0, 0, 0, 0]);
		assert_eq!(Event::decode(&frame), Err(Malformed));
		assert_eq!(Event::decode(&[7, 5, 0, 0, 0, 0]), Err(Malformed));
		// A count larger than the bytes left.
		assert_eq!(Event::decode(&[0, 0, 0xff, 0xff, 0xff, 0xff]), Err(Malformed));
		// A cursor whose pixels do not fill it.
		let mut cursor = vec![3, 1];
		for v in [2u32, 2, 0, 0, 4] {
			cursor.extend_from_slice(&v.to_le_bytes());
		}
		cursor.extend_from_slice(&[0; 4]);
		assert_eq!(Event::decode(&cursor), Err(Malformed));
	}
}
