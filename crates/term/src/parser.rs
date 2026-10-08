//! The VT escape-sequence parser, replacing the `vte` crate.
//!
//! [`Parser::advance`] is handed the raw bytes read from the pseudoterminal
//! and calls a [`Handler`] for every printable run, control byte and escape
//! sequence it recognizes. The framing (states, terminators, size limits,
//! handling of malformed input and of incomplete sequences at buffer
//! own one `Parser` and feed it everything read from the pty.
//!
//! Notable properties:
//!
//! * The parser is incremental: partial escape sequences and partial UTF-8
//!   sequences survive across `advance` calls, so the caller may hand over
//!   anything from one byte to a whole read buffer.
//! * Steady state is allocation free; the text run, string and parameter
//!   buffers are reused.
//! * Escape sequence bodies longer than [`MAX_ESCAPE_CODE_LENGTH`] are
//!   abandoned, except OSC 52, which is streamed in chunks ([`Osc::more`]).
//!   Because that limit is only applied once the bytes handed to `advance` have
//!   been consumed (kitty behaves the same way with respect to its input
//!   buffer), splitting the same bytes differently across calls can change
//!   *when* an oversized sequence is abandoned. Callers should hand over
//!   roughly the same sized chunks they read from the pty (kitty refills a 1
//!   MiB buffer).
//! * Text runs may be split across calls for the same reason; the handler sees
//!   the same text and the same non-text events in the same order whatever the
//!   split.

use std::fmt;

/// Maximum number of CSI parameter values (parameters plus sub-parameters)
/// is abandoned.
const MAX_CSI_PARAMS: usize = 256;

/// saturates at the first 16 digits.
const MAX_CSI_DIGITS: u8 = 16;

/// Maximum number of bytes of one escape sequence body before the sequence is
/// parser buffer. OSC 52 is streamed in chunks instead of being abandoned.
pub(crate) const MAX_ESCAPE_CODE_LENGTH: usize = 262_144;

/// Maximum number of intermediate bytes retained for one ESC or CSI sequence.
/// kitty accepts exactly one; longer runs are kept up to this length and
/// handed to the handler, which will not recognize them.
const MAX_INTERMEDIATES: usize = 4;

/// The character substituted for malformed UTF-8.
const REPLACEMENT: char = '\u{fffd}';

/// The character dropped by the parser: DEL is not printable text and not a
/// C0 control the handler is interested in.
const DEL: char = '\u{7f}';

/// Receives parsed input from [`Parser::advance`].
///
/// Every method may be called zero or more times per `advance` call; calls
/// arrive in input order. Text runs do not span another method.
pub(crate) trait Handler {
	/// A run of printable text (no C0 controls, no DEL). Malformed UTF-8
	/// becomes U+FFFD. A large `cat` produces few calls; a run may be split
	/// across calls (here and in [`Handler::print_ascii`]), at the end of a
	/// chunk or wherever the parser finds it cheaper.
	fn print(&mut self, text: &str);
	/// A run of printable ASCII (0x20..=0x7e) borrowed straight from the input:
	/// the common case of [`Handler::print`], without copying or decoding.
	fn print_ascii(&mut self, text: &[u8]);
	/// A C0 control byte (0x00..=0x1f except ESC; DEL 0x7f is ignored, never
	/// passed). The handler decides which of them it acts on: the parser
	/// applies no semantics of its own.
	fn execute(&mut self, byte: u8);
	/// A complete CSI sequence.
	fn csi(&mut self, csi: &Csi<'_>);
	/// An ESC sequence: intermediates (0x20..=0x2f, e.g. `ESC ( B` and
	/// `ESC SP F` arrive here) and the final byte, which may be any byte.
	fn esc(&mut self, intermediates: &[u8], final_byte: u8);
	/// An OSC string.
	fn osc(&mut self, osc: &Osc<'_>);
	/// A DCS string: every byte after `ESC P` up to (excluding) the terminator.
	fn dcs(&mut self, data: &[u8]);
	/// An APC string (`ESC _` …): every byte up to the terminator (kitty
	/// graphics: starts with `G`). Returns what it was to a direct kitty
	/// graphics upload, for the imageless copy of [`Parser::advance_tee`].
	fn apc(&mut self, data: &[u8]) -> Chunk;
	/// A PM string (`ESC ^`).
	fn pm(&mut self, data: &[u8]);
	/// A SOS string (`ESC X`).
	fn sos(&mut self, data: &[u8]);
}

/// A parsed CSI sequence (for example `CSI ? 1049 h`), borrowed from the
/// [`Parser`] that produced it and valid only for the duration of the call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Csi<'a> {
	/// Private marker right after `CSI`: one of `?` `>` `<` `=`.
	pub leader:        Option<u8>,
	/// The `;`-separated parameter groups.
	pub params:        &'a Params,
	/// Intermediate bytes (0x20..=0x2f, e.g. ` ` `$` `#` `*` `+` `!` `"` `'`)
	/// before the final byte. kitty allows exactly one; the parser keeps up to
	/// four and hands over a longer run verbatim.
	pub intermediates: &'a [u8],
	/// The final byte, which selects the operation.
	pub final_byte:    u8,
}

/// A parsed OSC string (for example `ESC ] 52 ; c ; aGk= ST`), borrowed from
/// the [`Parser`] that produced it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Osc<'a> {
	/// Payload between `ESC ]` and the terminator, command code included, e.g.
	/// `b"52;c;aGk="`. The handler splits off the code.
	pub data: &'a [u8],
	/// The string was terminated by BEL rather than ST (replies should mirror
	/// the terminator).
	pub bell: bool,
	/// More of this OSC follows. Only ever true for an oversized OSC 52,
	/// which kitty streams in chunks: `data` is then the payload accumulated
	/// so far bar its last byte, and the next chunk is re-prefixed with
	/// `52;;`, starting with that byte again (so the handler sees an empty
	/// where-field). No payload byte is lost: dropping `52;<where>;` from the
	/// first chunk and `52;;` from every later one and concatenating gives
	/// exactly the bytes the application sent. The last chunk of the stream
	/// has `more` false.
	pub more: bool,
}

/// The parameter groups of a CSI sequence: `;`-separated groups, each with
/// `:`-separated sub-parameters, e.g. `38:2::1:2:3` is one group of six
/// values. An empty value — two separators with nothing between them, or a
/// leading separator — counts as 0, while a trailing separator adds no value
/// (`CSI 1 ; m` is one group `[1]`, `CSI 1 ; ; 2 m` is three). A group is
/// never empty, and values are truncated to 32 bits.
#[derive(Clone, Copy)]
pub(crate) struct Params {
	/// Every value of every group, in order.
	values:  [u32; MAX_CSI_PARAMS],
	/// `starts[i]` is the index in `values` of the first value of group `i`;
	/// `starts[ngroups]` is the total number of values.
	starts:  [u16; MAX_CSI_PARAMS + 1],
	/// Number of complete groups.
	ngroups: u16,
	/// Number of values pushed so far, complete groups and the open one.
	nvalues: u16,
}

impl Default for Params {
	fn default() -> Self {
		Self {
			values:  [0; MAX_CSI_PARAMS],
			starts:  [0; MAX_CSI_PARAMS + 1],
			ngroups: 0,
			nvalues: 0,
		}
	}
}

impl Params {
	/// Number of `;` groups (0 for `CSI m`).
	#[must_use]
	pub(crate) fn len(&self) -> usize {
		usize::from(self.ngroups)
	}

	/// Whether the sequence had no parameter groups at all.
	#[must_use]
	pub(crate) const fn is_empty(&self) -> bool {
		self.ngroups == 0
	}

	/// The first value of group `i`, or 0 when the group or its value is absent.
	#[must_use]
	pub(crate) fn get(&self, i: usize) -> u32 {
		let group = self.group(i);
		group.first().copied().unwrap_or(0)
	}

	/// Group `i` including its sub-parameters, i.e. `38:2::1:2:3` gives
	/// `[38, 2, 0, 1, 2, 3]`; an empty slice when the group is absent.
	#[must_use]
	pub(crate) fn group(&self, i: usize) -> &[u32] {
		if i >= self.len() {
			return &[];
		}
		&self.values[usize::from(self.starts[i])..usize::from(self.starts[i + 1])]
	}

	/// Every group, in order.
	pub(crate) fn iter(&self) -> impl Iterator<Item = &[u32]> {
		(0..self.len()).map(|i| self.group(i))
	}

	/// Forgets every value, keeping the storage.
	const fn clear(&mut self) {
		self.ngroups = 0;
		self.nvalues = 0;
		self.starts[0] = 0;
	}

	/// Index at which the next value will be stored.
	fn end(&self) -> usize {
		usize::from(self.nvalues)
	}

	/// Appends a value to the group being built.
	fn push(&mut self, value: u32) {
		self.values[self.end()] = value;
		self.nvalues += 1;
	}

	/// Ends the group being built; the next pushed value starts a new one.
	fn close_group(&mut self) {
		self.starts[usize::from(self.ngroups) + 1] = self.nvalues;
		self.ngroups += 1;
	}

	/// Ends the group being built if it has any values.
	fn close_open_group(&mut self) {
		if self.end() > usize::from(self.starts[usize::from(self.ngroups)]) {
			self.close_group();
		}
	}
}

impl fmt::Debug for Params {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_list().entries(self.iter()).finish()
	}
}

impl PartialEq for Params {
	fn eq(&self, other: &Self) -> bool {
		self.iter().eq(other.iter())
	}
}

impl Eq for Params {}

/// One CSI sequence being accumulated.
#[derive(Clone, Copy, Default)]
struct CsiBuilder {
	/// Which part of the sequence the next byte belongs to.
	phase:           CsiPhase,
	/// Private marker right after `CSI`.
	leader:          Option<u8>,
	/// Parameters collected so far.
	params:          Params,
	/// Intermediate bytes collected so far.
	intermediates:   [u8; MAX_INTERMEDIATES],
	/// How many of `intermediates` are valid.
	n_intermediates: u8,
	/// Digits accumulated into the value being built.
	digits:          u8,
	/// The value being built.
	acc:             u64,
	/// Bytes consumed since `CSI`, for the length limit.
	len:             u32,
}

impl CsiBuilder {
	/// Starts a new, empty sequence.
	const fn reset(&mut self) {
		self.phase = CsiPhase::Start;
		self.leader = None;
		self.params.clear();
		self.n_intermediates = 0;
		self.digits = 0;
		self.acc = 0;
		self.len = 0;
	}

	/// Adds a digit to the value being built, ignoring it past the 16th.
	fn add_digit(&mut self, byte: u8) {
		if self.digits >= MAX_CSI_DIGITS {
			return;
		}
		self.digits += 1;
		self.acc = self.acc * 10 + u64::from(byte - b'0');
	}

	/// Commits the value being built to the current group, taking an empty
	/// value as 0 (the separator or the final byte closed it). Returns false
	/// when the sequence has too many values and must be abandoned.
	fn commit_with_zero(&mut self) -> bool {
		let value = if self.digits == 0 { 0 } else { self.acc as u32 };
		self.digits = 0;
		self.acc = 0;
		self.push_value(value)
	}

	/// Commits the value being built to the current group if it has digits.
	fn commit_digits(&mut self) -> bool {
		if self.digits == 0 {
			return true;
		}
		self.commit_with_zero()
	}

	/// Appends a value unless the sequence already holds the maximum.
	fn push_value(&mut self, value: u32) -> bool {
		if self.params.end() >= MAX_CSI_PARAMS {
			return false;
		}
		self.params.push(value);
		true
	}

	/// Records an intermediate byte, dropping it past the maximum.
	fn push_intermediate(&mut self, byte: u8) {
		if usize::from(self.n_intermediates) < MAX_INTERMEDIATES {
			self.intermediates[usize::from(self.n_intermediates)] = byte;
			self.n_intermediates += 1;
		}
	}

	/// The intermediate bytes collected.
	fn intermediate_bytes(&self) -> &[u8] {
		&self.intermediates[..usize::from(self.n_intermediates)]
	}
}

/// Which part of a CSI sequence is being parsed.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum CsiPhase {
	/// Nothing consumed yet: a leader or the first parameter may still come.
	#[default]
	Start,
	/// Parameter values, separated by `;` and `:`, are being collected.
	Body,
	/// An intermediate byte has been seen; only more intermediates (kitty
	/// allows none) and the final byte may follow.
	Post,
}

/// A string escape sequence being accumulated.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StrKind {
	/// `ESC ]`, terminated by BEL or ST.
	Osc,
	/// `ESC P`.
	Dcs,
	/// `ESC _`.
	Apc,
	/// `ESC ^`.
	Pm,
	/// `ESC X`.
	Sos,
}

/// The parser's state between bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
	/// Plain text and C0 controls.
	Normal,
	/// Just after an ESC.
	Esc,
	/// Inside a CSI sequence.
	Csi,
	/// Inside an OSC, DCS, APC, PM or SOS string.
	Str(StrKind),
}

/// What one input byte did to the UTF-8 decoder.
enum Step {
	/// The byte completed a character.
	Char(char),
	/// The byte continued a sequence that is not complete yet.
	Pending,
	/// The byte was invalid here; whatever was pending is replaced by U+FFFD
	/// and, if it was mid-sequence, the byte must be offered again as the
	/// start of a new sequence (kitty's maximal subpart substitution).
	Reject,
}

/// A character that is only partly decoded, kept across `advance` calls.
#[derive(Clone, Copy)]
struct Partial {
	/// Continuation bytes still needed.
	remaining: u8,
	/// Inclusive range the next byte must fall in.
	lo:        u8,
	hi:        u8,
	/// The code point accumulated so far.
	codep:     u32,
}

/// Incremental UTF-8 decoder.
///
/// Accepts exactly the well-formed byte sequences of RFC 3629 (no overlongs,
/// no surrogates, nothing above U+10FFFF, no 8-bit C1 controls: they are
/// UTF-8 continuation bytes here and so become U+FFFD).
#[derive(Clone, Copy, Default)]
struct Utf8 {
	/// The character being decoded, if any.
	partial: Option<Partial>,
}

impl Utf8 {
	/// Whether a character is partly decoded.
	const fn is_pending(&self) -> bool {
		self.partial.is_some()
	}

	/// Consumes one byte, starting a new sequence when not mid-character.
	fn step(&mut self, byte: u8) -> Step {
		let Some(part) = self.partial else {
			return match byte {
				0x00..=0x7f => Step::Char(char::from(byte)),
				0xc2..=0xdf => {
					self.partial = Some(Partial {
						remaining: 1,
						lo:        0x80,
						hi:        0xbf,
						codep:     u32::from(byte & 0x1f),
					});
					Step::Pending
				},
				0xe0..=0xef => {
					// The first continuation byte is restricted for E0
					// (overlongs) and ED (surrogates).
					let (lo, hi) = match byte {
						0xe0 => (0xa0, 0xbf),
						0xed => (0x80, 0x9f),
						_ => (0x80, 0xbf),
					};
					self.partial = Some(Partial { remaining: 2, lo, hi, codep: u32::from(byte & 0x0f) });
					Step::Pending
				},
				0xf0..=0xf4 => {
					// Likewise for F0 (overlongs) and F4 (above U+10FFFF).
					let (lo, hi) = match byte {
						0xf0 => (0x90, 0xbf),
						0xf4 => (0x80, 0x8f),
						_ => (0x80, 0xbf),
					};
					self.partial = Some(Partial { remaining: 3, lo, hi, codep: u32::from(byte & 0x07) });
					Step::Pending
				},
				_ => Step::Reject,
			};
		};
		if byte < part.lo || byte > part.hi {
			self.partial = None;
			return Step::Reject;
		}
		let codep = (part.codep << 6) | u32::from(byte & 0x3f);
		if part.remaining > 1 {
			self.partial = Some(Partial { remaining: part.remaining - 1, lo: 0x80, hi: 0xbf, codep });
			return Step::Pending;
		}
		self.partial = None;
		Step::Char(char::from_u32(codep).unwrap_or(REPLACEMENT))
	}
}

/// The VT parser. Owns all the state needed to resume mid-sequence, so callers
/// may feed arbitrary byte slices; one instance belongs to one screen.
pub(crate) struct Parser {
	/// Where in the grammar the next byte is.
	state:                State,
	/// Partial UTF-8 character.
	utf8:                 Utf8,
	/// CSI sequence being accumulated.
	csi:                  CsiBuilder,
	/// `ESC` intermediates collected so far.
	esc_intermediates:    [u8; MAX_INTERMEDIATES],
	/// How many of `esc_intermediates` are valid.
	n_esc_intermediates:  u8,
	/// Printable text accumulated since the last non-text event.
	print:                String,
	/// Payload of the string sequence being accumulated.
	string:               Vec<u8>,
	/// The last payload byte was an ESC, so a `\` now terminates the string.
	string_ends_with_esc: bool,
	/// Stream offset of the first byte of the current [`Parser::advance`]
	/// call: how many bytes every earlier call was handed.
	base:                 u64,
	/// Stream offset of the ESC that began the escape sequence in progress.
	esc_at:               u64,
	/// Stream offset of the ESC that began the string in progress.
	string_at:            u64,
	/// The APC strings that ended during the last [`Parser::advance`] call.
	apc_ends:             Vec<ApcEnd>,
	/// [`Parser::advance_tee`]'s copy without TSP `b` messages.
	blobless:             TeeCopy,
	/// [`Parser::advance_tee`]'s copy without TSP `b` messages or relayed
	/// image uploads.
	imageless:            TeeCopy,
	/// The serials of the images the last [`Parser::advance_tee`] put a
	/// reference to in the imageless copy.
	relayed:              Vec<u64>,
}

/// The start of a TSP `b` message's APC data, which
/// [`Parser::advance_tee`] leaves out of its copies of the output.
const TSP_BLOB: &[u8] = b"tsp;b;";

/// The start of the APC data of a reference to a relayed image
/// ([`crate::RelayedImage`]), `ESC _ tern;img;<serial> ESC \`, which the
/// imageless copy of [`Parser::advance_tee`] carries where the upload it
/// stands for ended. A screen takes in the image it names, if a host relayed
/// it one; a program writing one has it emptied in that copy.
pub(crate) const IMAGE_REF: &[u8] = b"tern;img;";

/// What an APC string was to a direct kitty graphics upload (the image data
/// in the escape codes), as the [`Handler`] reports it for the imageless
/// copy of [`Parser::advance_tee`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Chunk {
	/// Not a chunk of one, or not relaying.
	#[default]
	None,
	/// A chunk with more to come; `first` when it started the upload, which
	/// is expected to take about `size` bytes of escape codes (0: unknown).
	More {
		/// It started the upload.
		first: bool,
		/// The escape codes the whole upload is expected to take.
		size:  usize,
	},
	/// The last chunk: the screen relays the image as `serial`.
	Relayed {
		/// It also started the upload.
		first:  bool,
		/// The relayed image's serial.
		serial: u64,
	},
	/// The last chunk of an upload that is not relayed (it failed).
	Ended {
		/// It also started the upload.
		first: bool,
	},
}

/// An APC string the parser finished with, dispatched or abandoned at its
/// size limit, in stream offsets.
#[derive(Clone, Copy, Debug)]
struct ApcEnd {
	/// Where its `ESC _` began.
	begin: u64,
	/// Just past its terminator (dispatched), or past the last byte the
	/// parser took into it (abandoned).
	end:   u64,
	/// What the copies make of it.
	kind:  ApcKind,
}

/// What the copies of [`Parser::advance_tee`] make of an APC string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ApcKind {
	/// It passes on as it is.
	Other,
	/// A TSP `b` message ([`TSP_BLOB`]): left out of both copies.
	Blob,
	/// A dispatched [`IMAGE_REF`] the program wrote: an empty APC string in
	/// the imageless copy, which a mirror ignores just as this screen did.
	Forged,
	/// A chunk of a direct kitty graphics upload.
	Upload(Chunk),
}

impl ApcKind {
	/// The kind of an APC string with data `data`, which its handler
	/// reported as `chunk`.
	fn of(data: &[u8], chunk: Chunk) -> Self {
		if chunk != Chunk::None {
			Self::Upload(chunk)
		} else if data.starts_with(TSP_BLOB) {
			Self::Blob
		} else if data.starts_with(IMAGE_REF) {
			Self::Forged
		} else {
			Self::Other
		}
	}
}

/// What the imageless copy of [`Parser::advance_tee`] carries in place of a
/// program's own [`IMAGE_REF`]: an APC string that does nothing.
const EMPTY_APC: &[u8] = b"\x1b_\x1b\\";

/// Above this many bytes, the buffer that held back an upload is given back
/// once the upload is over.
const HELD_KEEP: usize = 1 << 20;

/// Appends the reference to relayed image `serial` ([`IMAGE_REF`]).
fn write_image_ref(serial: u64, out: &mut Vec<u8>) {
	use std::io::Write as _;
	out.extend_from_slice(b"\x1b_");
	out.extend_from_slice(IMAGE_REF);
	let _ = write!(out, "{serial}\x1b\\");
}

/// One copy of the output for mirrors ([`Parser::advance_tee`]).
#[derive(Clone, Debug, Default)]
struct TeeCopy {
	/// The output not copied yet.
	held:   Held,
	/// The direct kitty graphics upload the imageless copy holds back, from
	/// its first chunk's `ESC _` to the end of its last chunk so far, in
	/// stream offsets, while every chunk followed the one before at once:
	/// relayed, it gives way to a reference; otherwise it passes on.
	upload: Option<(u64, u64)>,
}

impl TeeCopy {
	/// Appends to `out` what this copy passes on of `input`, the bytes the
	/// last [`Parser::advance`] parsed from stream offset `base`, in which
	/// the APC strings `apcs` ended; `pending` is where an escape sequence or
	/// APC string still in progress began.
	///
	/// The blobless copy (`relayed` is `None`) leaves out TSP `b` messages.
	/// The imageless copy also holds back a direct upload whose chunks follow
	/// each other with nothing in between and, when its last chunk was
	/// relayed, puts a reference there instead (noting its serial in
	/// `relayed`); one that fails or is interrupted passes on as it is. It
	/// empties [`IMAGE_REF`]s the program wrote.
	fn extend(
		&mut self,
		input: &[u8],
		base: u64,
		apcs: &[ApcEnd],
		pending: Option<u64>,
		mut relayed: Option<&mut Vec<u64>>,
		out: &mut Vec<u8>,
	) {
		let end = base + input.len() as u64;
		let held = &mut self.held;
		if held.from + held.bytes.len() as u64 != base {
			// Output was parsed without this copy: what it held passes on,
			// an upload included.
			out.extend_from_slice(&held.bytes);
			held.bytes.clear();
			held.from = base;
			self.upload = None;
		}
		// Everything before `done` is copied or dropped.
		let mut done = held.from;
		// Whether this output held back an upload, and the escape codes one
		// that began in it is expected to take.
		let mut uploading = self.upload.is_some();
		let mut reserve = 0;
		for apc in apcs {
			if apc.begin < done {
				// Begun before this copy picked up.
				continue;
			}
			let Some(relayed) = relayed.as_deref_mut() else {
				if apc.kind == ApcKind::Blob {
					held.copy(input, base, done, apc.begin, out);
					done = apc.end;
				}
				continue;
			};
			let chunk = match apc.kind {
				ApcKind::Upload(chunk) => chunk,
				_ => Chunk::None,
			};
			if let Some((first, last)) = self.upload.take()
				&& apc.begin == last
			{
				match chunk {
					Chunk::More { first: false, .. } => {
						self.upload = Some((first, apc.end));
						continue;
					},
					Chunk::Relayed { first: false, serial } => {
						held.copy(input, base, done, first, out);
						write_image_ref(serial, out);
						relayed.push(serial);
						done = apc.end;
						continue;
					},
					// It failed: it passes on as it is.
					Chunk::Ended { first: false } => continue,
					_ => {},
				}
			}
			// Anything else interrupts an upload held back, which passes on.
			match apc.kind {
				ApcKind::Blob => {
					held.copy(input, base, done, apc.begin, out);
					done = apc.end;
				},
				ApcKind::Forged => {
					held.copy(input, base, done, apc.begin, out);
					out.extend_from_slice(EMPTY_APC);
					done = apc.end;
				},
				ApcKind::Upload(Chunk::More { first: true, size }) => {
					self.upload = Some((apc.begin, apc.end));
					uploading = true;
					reserve = size;
				},
				ApcKind::Upload(Chunk::Relayed { first: true, serial }) => {
					held.copy(input, base, done, apc.begin, out);
					write_image_ref(serial, out);
					relayed.push(serial);
					done = apc.end;
				},
				_ => {},
			}
		}
		if let Some((_, last)) = self.upload
			&& last != end
			&& pending != Some(last)
		{
			// Something other than its next chunk follows the upload.
			self.upload = None;
		}
		let keep = match self.upload {
			Some((first, _)) => first,
			None => pending.filter(|&from| from >= done).unwrap_or(end),
		};
		held.copy(input, base, done, keep, out);
		if keep < base {
			held.bytes.drain(..(keep - held.from) as usize);
		} else {
			held.bytes.clear();
		}
		if !uploading && held.bytes.capacity() > HELD_KEEP {
			// The uploads that needed the room are over.
			held.bytes.shrink_to(held.bytes.len() + input.len());
		}
		if self.upload.is_some() {
			let room = reserve.min(MAX_UPLOAD_RESERVE);
			held.bytes.reserve(room.saturating_sub(held.bytes.len()));
		}
		held
			.bytes
			.extend_from_slice(&input[(keep.max(base) - base) as usize..]);
		held.from = keep;
	}
}

/// The most [`TeeCopy`] reserves up front for an upload it holds back.
const MAX_UPLOAD_RESERVE: usize = 64 << 20;

/// Output [`Parser::advance_tee`] has not copied yet: the stream from the
/// start of an escape sequence that is, or may still become, an APC string
/// to the end of the input so far.
#[derive(Clone, Debug, Default)]
struct Held {
	/// The bytes.
	bytes: Vec<u8>,
	/// Stream offset of the first of them.
	from:  u64,
}

impl Held {
	/// Copies stream bytes `start..end` to `out`, from the held bytes and
	/// `input`, the call's input starting at stream offset `base` right
	/// after them.
	fn copy(&self, input: &[u8], base: u64, start: u64, end: u64, out: &mut Vec<u8>) {
		if start >= end {
			return;
		}
		if start < base {
			let held = (start - self.from) as usize..(end.min(base) - self.from) as usize;
			out.extend_from_slice(&self.bytes[held]);
		}
		if end > base {
			out.extend_from_slice(&input[(start.max(base) - base) as usize..(end - base) as usize]);
		}
	}
}

impl Default for Parser {
	fn default() -> Self {
		Self::new()
	}
}

impl Parser {
	/// A fresh parser, ready for the first byte from the pty.
	pub(crate) fn new() -> Self {
		let mut parser = Self {
			state:                State::Normal,
			utf8:                 Utf8::default(),
			csi:                  CsiBuilder::default(),
			esc_intermediates:    [0; MAX_INTERMEDIATES],
			n_esc_intermediates:  0,
			print:                String::new(),
			string:               Vec::new(),
			string_ends_with_esc: false,
			base:                 0,
			esc_at:               0,
			string_at:            0,
			apc_ends:             Vec::new(),
			blobless:             TeeCopy::default(),
			imageless:            TeeCopy::default(),
			relayed:              Vec::new(),
		};
		parser.csi.reset();
		parser
	}

	/// Whether the output so far stopped inside an escape sequence or a
	/// character: more of it must follow before the program can wait for
	/// input (a prompt never ends mid-sequence).
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) fn mid_sequence(&self) -> bool {
		self.state != State::Normal || self.utf8.is_pending()
	}

	/// Parses `bytes`, keeping partial sequences and partial UTF-8 for the
	/// next call: the same bytes split differently across calls produce the
	/// same text and the same non-text events in the same order (text runs may
	/// be split), except that an oversized escape sequence is abandoned as
	/// soon as the bytes of one call run out.
	pub(crate) fn advance<H: Handler>(&mut self, handler: &mut H, bytes: &[u8]) {
		self.apc_ends.clear();
		let mut at = 0;
		while at < bytes.len() {
			at = match self.state {
				State::Normal => self.consume_normal(handler, bytes, at),
				State::Esc => self.consume_esc(handler, bytes, at),
				State::Csi => self.consume_csi(handler, bytes, at),
				State::Str(kind) => self.consume_string(handler, kind, bytes, at),
			};
		}
		self.base += bytes.len() as u64;
		self.finish(handler);
		self.flush_print(handler);
	}

	/// [`Parser::advance`], also appending the output parsed so far to the
	/// copies given, for mirrors of the screen: `blobless` without its TSP
	/// `b` messages (`ESC _ tsp;b;… ST`), which a mirror parses next to the
	/// blobs relayed to it; `imageless` also with a reference
	/// ([`IMAGE_REF`]) in place of each direct kitty graphics upload whose
	/// image the screen relays ([`Chunk::Relayed`]), where its last chunk
	/// ended, and the references the program wrote itself emptied. The
	/// serials referenced are [`Parser::relayed`]'s until the next call.
	///
	/// The copies follow this parser's own view of where each APC string
	/// begins and ends, so they never disagree with the screen. Output that
	/// may still belong to an APC string (an escape sequence or string in
	/// progress at the end of the call) is held back until the string ends
	/// (then copied, or dropped when it is a `b` message) or the sequence
	/// turns out to be something else; the imageless copy holds back a direct
	/// upload too while its chunks follow each other with nothing in between,
	/// passing it on as it is when it fails or anything else comes first. A
	/// `b` message abandoned at the size limit is dropped up to where it was
	/// abandoned; the rest is text to both screens. Output parsed without a
	/// copy is not copied: it picks up after it, passing on whatever it held
	/// and, whole, a string that began before it.
	pub(crate) fn advance_tee<H: Handler>(
		&mut self,
		handler: &mut H,
		bytes: &[u8],
		blobless: Option<&mut Vec<u8>>,
		imageless: Option<&mut Vec<u8>>,
	) {
		let base = self.base;
		self.advance(handler, bytes);
		self.relayed.clear();
		let pending = match self.state {
			State::Esc => Some(self.esc_at),
			State::Str(StrKind::Apc) => Some(self.string_at),
			_ => None,
		};
		let apcs = &self.apc_ends;
		if let Some(out) = blobless {
			self.blobless.extend(bytes, base, apcs, pending, None, out);
		}
		if let Some(out) = imageless {
			let relayed = Some(&mut self.relayed);
			self
				.imageless
				.extend(bytes, base, apcs, pending, relayed, out);
		}
	}

	/// The serials of the relayed images the last [`Parser::advance_tee`]
	/// referenced in its imageless copy.
	pub(crate) fn relayed(&self) -> &[u64] {
		&self.relayed
	}

	/// Plain text, C0 controls and the ESC that starts everything else.
	fn consume_normal<H: Handler>(&mut self, handler: &mut H, bytes: &[u8], mut at: usize) -> usize {
		while at < bytes.len() {
			if bytes[at] == 0x1b {
				// An incomplete sequence is replaced before the escape starts.
				self.flush_pending_utf8();
				self.esc_at = self.base + at as u64;
				at += 1;
				if bytes.get(at) == Some(&b'[')
					&& let Some(end) = self.csi_whole(handler, bytes, at + 1)
				{
					at = end;
					continue;
				}
				self.state = State::Esc;
				self.n_esc_intermediates = 0;
				return at;
			}
			if !self.utf8.is_pending() {
				// Printable ASCII is the bulk of terminal traffic; take it in
				// one slice. A run that is all the text there is (it ends at a
				// control or the chunk's end) goes out borrowed; one that runs
				// into other characters joins them.
				let start = at;
				let ascii_end = at + printable_ascii_prefix(&bytes[at..]);
				let next = bytes.get(ascii_end);
				if ascii_end > start && next.is_none_or(|&next| next < 0x80) {
					at = ascii_end;
					let run = &bytes[start..at];
					if self.print.is_empty() {
						handler.print_ascii(run);
					} else {
						self.print.extend(run.iter().map(|&byte| char::from(byte)));
					}
					continue;
				}
				// Other text up to the next control: its valid UTF-8 decodes
				// exactly as byte by byte, so it is taken whole, borrowed by
				// the same rule; the decoder below handles what is invalid or
				// incomplete.
				if next.is_some_and(|&next| next >= 0x80) {
					let valid =
						valid_utf8_prefix(&bytes[start..ascii_end + text_prefix(&bytes[ascii_end..])]);
					if !valid.is_empty() {
						at += valid.len();
						if self.print.is_empty() && bytes.get(at).is_none_or(|&next| next < 0x80) {
							handler.print(valid);
						} else {
							self.print.push_str(valid);
						}
						continue;
					}
				}
			}
			let byte = bytes[at];
			at += 1;
			loop {
				let was_pending = self.utf8.is_pending();
				match self.utf8.step(byte) {
					Step::Char(character) => {
						if character == DEL {
							// Dropped: neither text nor a control.
						} else if (character as u32) < 0x20 {
							self.execute(handler, character as u8);
						} else {
							self.print.push(character);
						}
						break;
					},
					Step::Pending => break,
					Step::Reject => {
						self.print.push(REPLACEMENT);
						if !was_pending {
							break;
						}
						// The byte could not continue the sequence, so kitty
						// offers it again as the start of a new one.
					},
				}
			}
		}
		at
	}

	/// The byte after an ESC: an intermediate, a string introducer, or the
	/// final byte of a plain escape sequence.
	fn consume_esc<H: Handler>(&mut self, handler: &mut H, bytes: &[u8], mut at: usize) -> usize {
		while at < bytes.len() {
			let byte = bytes[at];
			at += 1;
			if matches!(byte, 0x20..=0x2f) {
				// Intermediates past the maximum are dropped, as in a CSI, so
				// the sequence still ends at its final byte.
				if usize::from(self.n_esc_intermediates) < MAX_INTERMEDIATES {
					self.esc_intermediates[usize::from(self.n_esc_intermediates)] = byte;
					self.n_esc_intermediates += 1;
				}
				continue;
			}
			if self.n_esc_intermediates == 0 {
				let kind = match byte {
					0x50 => Some(StrKind::Dcs),
					0x58 => Some(StrKind::Sos),
					0x5b => {
						self.csi.reset();
						self.state = State::Csi;
						return at;
					},
					0x5d => Some(StrKind::Osc),
					0x5e => Some(StrKind::Pm),
					0x5f => Some(StrKind::Apc),
					_ => None,
				};
				if let Some(kind) = kind {
					self.begin_string(kind);
					return at;
				}
			}
			// Everything else, including C0 controls and a second ESC, ends
			// the sequence as its final byte; a C0 byte is not executed here.
			self.flush_print(handler);
			handler.esc(self.esc_intermediate_bytes(), byte);
			self.n_esc_intermediates = 0;
			self.state = State::Normal;
			return at;
		}
		at
	}

	/// A CSI sequence: parameters, intermediates and the final byte.
	fn consume_csi<H: Handler>(&mut self, handler: &mut H, bytes: &[u8], mut at: usize) -> usize {
		while at < bytes.len() {
			let byte = bytes[at];
			at += 1;
			self.csi.len += 1;
			if is_csi_embedded_control(byte) {
				// Executed without disturbing the sequence being collected.
				self.execute(handler, byte);
				continue;
			}
			if byte == 0x1b {
				// ESC abandons the sequence and starts a new one.
				self.esc_at = self.base + at as u64 - 1;
				self.abort_csi();
				self.state = State::Esc;
				self.n_esc_intermediates = 0;
				return at;
			}
			let phase = self.csi.phase;
			let committed = match phase {
				CsiPhase::Start => match byte {
					b'0'..=b'9' => {
						self.csi.add_digit(byte);
						self.csi.phase = CsiPhase::Body;
						true
					},
					b';' => {
						// The leading empty group is a 0, as kitty has it.
						let ok = self.csi.commit_with_zero();
						if ok {
							self.csi.params.close_group();
							self.csi.phase = CsiPhase::Body;
						}
						ok
					},
					b'?' | b'>' | b'<' | b'=' => {
						self.csi.leader = Some(byte);
						self.csi.phase = CsiPhase::Body;
						true
					},
					0x20..=0x2f => {
						self.csi.push_intermediate(byte);
						self.csi.phase = CsiPhase::Post;
						true
					},
					_ if is_csi_trailer(byte) => {
						self.dispatch_csi(handler, byte);
						return at;
					},
					_ => {
						self.abort_csi();
						return at;
					},
				},
				CsiPhase::Body => match byte {
					b'0'..=b'9' => {
						self.csi.add_digit(byte);
						true
					},
					b';' => {
						let ok = self.csi.commit_with_zero();
						if ok {
							self.csi.params.close_group();
						}
						ok
					},
					b':' => self.csi.commit_with_zero(),
					0x20..=0x2f => {
						let ok = self.csi.commit_digits();
						if ok {
							self.csi.push_intermediate(byte);
							self.csi.phase = CsiPhase::Post;
						}
						ok
					},
					_ if is_csi_trailer(byte) => {
						let ok = self.csi.commit_digits();
						if ok {
							self.dispatch_csi(handler, byte);
						} else {
							self.abort_csi();
						}
						return at;
					},
					_ => {
						self.abort_csi();
						return at;
					},
				},
				CsiPhase::Post => match byte {
					0x20..=0x2f => {
						self.csi.push_intermediate(byte);
						true
					},
					_ if is_csi_trailer(byte) => {
						self.dispatch_csi(handler, byte);
						return at;
					},
					_ => {
						self.abort_csi();
						return at;
					},
				},
			};
			if !committed {
				// Too many parameters: the sequence is abandoned, and the
				// rest of the input is parsed as ordinary text.
				self.abort_csi();
				return at;
			}
		}
		at
	}

	/// A CSI sequence that lies whole in `bytes` from `at` (just past
	/// `ESC [`) and holds nothing but a leader, parameters, intermediates and
	/// its final byte, the common shape: collected in one pass without
	/// [`Self::consume_csi`]'s per-byte bookkeeping, and dispatched. Returns
	/// the index past the final byte, or `None` when the sequence holds
	/// anything else (a control, an ESC, a misplaced byte, too many values)
	/// or the chunk ends first; nothing is dispatched then, and the state
	/// machine parses the sequence from its `[`, settling it exactly as if this
	/// had never run.
	fn csi_whole<H: Handler>(
		&mut self,
		handler: &mut H,
		bytes: &[u8],
		mut at: usize,
	) -> Option<usize> {
		let csi = &mut self.csi;
		csi.reset();
		match *bytes.get(at)? {
			leader @ (b'?' | b'>' | b'<' | b'=') => {
				csi.leader = Some(leader);
				at += 1;
			},
			// A leading `:` aborts the sequence, which the state machine does.
			b':' => return None,
			_ => {},
		}
		let mut byte = loop {
			let byte = *bytes.get(at)?;
			at += 1;
			match byte {
				b'0'..=b'9' => csi.add_digit(byte),
				b';' => {
					if !csi.commit_with_zero() {
						return None;
					}
					csi.params.close_group();
				},
				b':' => {
					if !csi.commit_with_zero() {
						return None;
					}
				},
				_ => {
					if !csi.commit_digits() {
						return None;
					}
					break byte;
				},
			}
		};
		while matches!(byte, 0x20..=0x2f) {
			csi.push_intermediate(byte);
			byte = *bytes.get(at)?;
			at += 1;
		}
		if !is_csi_trailer(byte) {
			return None;
		}
		self.dispatch_csi(handler, byte);
		Some(at)
	}

	/// An OSC, DCS, APC, PM or SOS payload, up to BEL or ST.
	fn consume_string<H: Handler>(
		&mut self,
		handler: &mut H,
		kind: StrKind,
		bytes: &[u8],
		mut at: usize,
	) -> usize {
		while at < bytes.len() {
			if self.string_ends_with_esc && bytes[at] == b'\\' {
				// ST: the ESC that introduced it is not part of the payload.
				self.string.pop();
				self.dispatch_string(handler, kind, false, at + 1);
				return at + 1;
			}
			// Only BEL and ESC mean anything inside a string: the run before
			// the next of them is payload whole. An ESC not followed by `\` is
			// payload too, like a stray `\`.
			let rest = &bytes[at..];
			let Some(stop) = memchr::memchr2(0x07, 0x1b, rest) else {
				self.string.extend_from_slice(rest);
				self.string_ends_with_esc = false;
				return bytes.len();
			};
			self.string.extend_from_slice(&rest[..stop]);
			at += stop + 1;
			if rest[stop] == 0x07 {
				// BEL terminates any string sequence, as in kitty.
				self.dispatch_string(handler, kind, true, at);
				return at;
			}
			self.string.push(0x1b);
			self.string_ends_with_esc = true;
		}
		at
	}

	/// Applies the size limits that kitty checks once a chunk of input has
	/// been consumed.
	fn finish<H: Handler>(&mut self, handler: &mut H) {
		match self.state {
			State::Csi if self.csi.len as usize > MAX_ESCAPE_CODE_LENGTH => {
				self.abort_csi();
			},
			State::Str(kind) if self.string.len() > MAX_ESCAPE_CODE_LENGTH => {
				if kind == StrKind::Osc && self.string.starts_with(b"52;") {
					self.flush_osc_52_chunk(handler);
				} else {
					if kind == StrKind::Apc {
						self.apc_ends.push(ApcEnd {
							begin: self.string_at,
							end:   self.base,
							kind:  if self.string.starts_with(TSP_BLOB) {
								ApcKind::Blob
							} else {
								ApcKind::Other
							},
						});
					}
					// Silently dropped, like kitty: the terminator, if it
					// ever comes, is ordinary text by then.
					self.string.clear();
					self.string_ends_with_esc = false;
					self.state = State::Normal;
				}
			},
			_ => {},
		}
	}

	/// Starts accumulating a string sequence of the given kind.
	fn begin_string(&mut self, kind: StrKind) {
		self.string.clear();
		self.string_ends_with_esc = false;
		self.string_at = self.esc_at;
		self.state = State::Str(kind);
	}

	/// Hands the accumulated string, whose terminator ends before index `end`
	/// of the call's input, to the handler and returns to normal mode.
	fn dispatch_string<H: Handler>(
		&mut self,
		handler: &mut H,
		kind: StrKind,
		bell: bool,
		end: usize,
	) {
		self.flush_print(handler);
		let data: &[u8] = &self.string;
		match kind {
			StrKind::Osc => handler.osc(&Osc { data, bell, more: false }),
			StrKind::Dcs => handler.dcs(data),
			StrKind::Apc => {
				let chunk = handler.apc(data);
				self.apc_ends.push(ApcEnd {
					begin: self.string_at,
					end:   self.base + end as u64,
					kind:  ApcKind::of(data, chunk),
				});
			},
			StrKind::Pm => handler.pm(data),
			StrKind::Sos => handler.sos(data),
		}
		self.string.clear();
		self.string_ends_with_esc = false;
		self.state = State::Normal;
	}

	/// Streams one chunk of an oversized OSC 52, as kitty does: everything
	/// accumulated bar its last byte is delivered, and the stream continues
	/// re-prefixed with `52;;` from that byte on, so nothing is dropped.
	fn flush_osc_52_chunk<H: Handler>(&mut self, handler: &mut H) {
		self.flush_print(handler);
		let last = self.string.len() - 1;
		handler.osc(&Osc { data: &self.string[..last], bell: false, more: true });
		// kitty rewinds its reader to the byte the chunk stopped at (having
		// overwritten only bytes the chunk already delivered), so it is parsed
		// again as the first byte after the new prefix.
		let tail = self.string.split_off(last);
		self.string.clear();
		self.string.extend_from_slice(b"52;;");
		self.string.extend_from_slice(&tail);
		self.string_ends_with_esc = tail.last() == Some(&0x1b);
	}

	/// Hands the CSI sequence to the handler and returns to normal mode.
	fn dispatch_csi<H: Handler>(&mut self, handler: &mut H, final_byte: u8) {
		self.csi.params.close_open_group();
		self.flush_print(handler);
		let csi = Csi {
			leader: self.csi.leader,
			params: &self.csi.params,
			intermediates: self.csi.intermediate_bytes(),
			final_byte,
		};
		handler.csi(&csi);
		self.csi.reset();
		self.state = State::Normal;
	}

	/// Abandons the CSI sequence being accumulated, without dispatching it.
	const fn abort_csi(&mut self) {
		self.csi.reset();
		self.state = State::Normal;
	}

	/// The intermediate bytes of the escape sequence being parsed.
	fn esc_intermediate_bytes(&self) -> &[u8] {
		&self.esc_intermediates[..usize::from(self.n_esc_intermediates)]
	}

	/// Executes a C0 control byte, sending any text collected first.
	fn execute<H: Handler>(&mut self, handler: &mut H, byte: u8) {
		self.flush_print(handler);
		handler.execute(byte);
	}

	/// Replaces an incomplete UTF-8 sequence with U+FFFD.
	fn flush_pending_utf8(&mut self) {
		if self.utf8.is_pending() {
			self.print.push(REPLACEMENT);
			self.utf8.partial = None;
		}
	}

	/// Sends the text collected so far, if any, as one run.
	fn flush_print<H: Handler>(&mut self, handler: &mut H) {
		if self.print.is_empty() {
			return;
		}
		handler.print(&self.print);
		self.print.clear();
	}
}

/// How many of `bytes` lead with printable ASCII (0x20..=0x7e), sixteen at a
/// time with NEON, the rest eight at a time.
#[cfg(target_arch = "aarch64")]
pub(crate) fn printable_ascii_prefix(bytes: &[u8]) -> usize {
	use std::arch::aarch64::{
		vcltq_u8, vdupq_n_u8, vget_lane_u64, vld1q_u8, vreinterpret_u64_u8, vreinterpretq_u16_u8,
		vshrn_n_u16, vsubq_u8,
	};
	let (chunks, _) = bytes.as_chunks::<16>();
	for (i, chunk) in chunks.iter().enumerate() {
		// SAFETY: NEON is part of the aarch64 baseline, and the load reads
		// the 16 bytes of `chunk`.
		let printable = unsafe {
			let v = vld1q_u8(chunk.as_ptr());
			// Printable is `byte - 0x20 < 0x5f`, wrapping; each lane becomes
			// all ones or zeros, narrowed to four bits a byte.
			let ok = vcltq_u8(vsubq_u8(v, vdupq_n_u8(0x20)), vdupq_n_u8(0x5f));
			vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(vreinterpretq_u16_u8(ok))))
		};
		if printable != u64::MAX {
			return i * 16 + (!printable).trailing_zeros() as usize / 4;
		}
	}
	let at = chunks.len() * 16;
	at + printable_ascii_prefix_words(&bytes[at..])
}

/// [`printable_ascii_prefix`] without NEON.
#[cfg(not(target_arch = "aarch64"))]
pub(crate) fn printable_ascii_prefix(bytes: &[u8]) -> usize {
	printable_ascii_prefix_words(bytes)
}

/// How many of `bytes` lead with printable ASCII (0x20..=0x7e), eight at a
/// time.
fn printable_ascii_prefix_words(bytes: &[u8]) -> usize {
	const ONES: u64 = u64::from_ne_bytes([0x01; 8]);
	const HIGH: u64 = u64::from_ne_bytes([0x80; 8]);
	let (chunks, remainder) = bytes.as_chunks::<8>();
	let mut at = 0;
	for chunk in chunks {
		let x = u64::from_le_bytes(*chunk);
		// A byte below 0x20 borrows into its high bit; one at 0x7f or above
		// has it set after adding one. The lowest flagged byte is exact.
		let flagged = ((x.wrapping_sub(ONES * 0x20) & !x) | (x.wrapping_add(ONES) | x)) & HIGH;
		if flagged != 0 {
			return at + (flagged.trailing_zeros() / 8) as usize;
		}
		at += 8;
	}
	at + remainder
		.iter()
		.take_while(|&&byte| matches!(byte, 0x20..=0x7e))
		.count()
}

/// How many of `bytes` come before the first C0 control or DEL, eight at a
/// time.
fn text_prefix(bytes: &[u8]) -> usize {
	const ONES: u64 = u64::from_ne_bytes([0x01; 8]);
	const HIGH: u64 = u64::from_ne_bytes([0x80; 8]);
	let (chunks, remainder) = bytes.as_chunks::<8>();
	let mut at = 0;
	for chunk in chunks {
		let x = u64::from_le_bytes(*chunk);
		// Bytes below 0x20, and DEL as the zero byte of `x ^ 0x7f…`.
		let del = x ^ (ONES * 0x7f);
		let flagged = ((x.wrapping_sub(ONES * 0x20) & !x) | (del.wrapping_sub(ONES) & !del)) & HIGH;
		if flagged != 0 {
			return at + (flagged.trailing_zeros() / 8) as usize;
		}
		at += 8;
	}
	at + remainder
		.iter()
		.take_while(|&&byte| byte >= 0x20 && byte != 0x7f)
		.count()
}

/// The longest prefix of `bytes` that is well-formed UTF-8, what
/// [`std::str::from_utf8`] calls the valid part, found with [`UTF8_DFA`]:
/// mixed-length text costs the standard library a mispredicted branch every
/// few characters, the automaton one shift per byte and none.
fn valid_utf8_prefix(bytes: &[u8]) -> &str {
	const HIGH: u64 = u64::from_ne_bytes([0x80; 8]);
	// The state is a bit offset into the rows of `UTF8_DFA`; a shift only
	// reads its low six bits, so the bits above them are never cleared.
	let mut state = 0u64;
	let (chunks, remainder) = bytes.as_chunks::<8>();
	let mut rejected = false;
	for chunk in chunks {
		if state & 63 == UTF8_ACCEPT && u64::from_ne_bytes(*chunk) & HIGH == 0 {
			continue;
		}
		for &byte in chunk {
			state = UTF8_DFA[usize::from(byte)].wrapping_shr(state as u32);
		}
		if state & 63 == UTF8_REJECT {
			rejected = true;
			break;
		}
	}
	if !rejected {
		for &byte in remainder {
			state = UTF8_DFA[usize::from(byte)].wrapping_shr(state as u32);
		}
	}
	let valid = match state & 63 {
		UTF8_ACCEPT => bytes.len(),
		// The standard library finds where the error is.
		UTF8_REJECT => std::str::from_utf8(bytes).map_or_else(|error| error.valid_up_to(), str::len),
		// Valid but for a character the bytes end in the middle of: it starts
		// at the last byte that is not a continuation byte.
		_ => bytes
			.iter()
			.rposition(|&byte| byte & 0xc0 != 0x80)
			.unwrap_or_default(),
	};
	// SAFETY: the automaton accepts exactly the well-formed UTF-8 of RFC 3629,
	// as the standard library does (the tests compare the two): `bytes` up
	// to `valid` ends in its accepting state, having never rejected, or the
	// standard library measured it.
	unsafe { std::str::from_utf8_unchecked(&bytes[..valid]) }
}

/// [`UTF8_DFA`]'s accepting state: between characters.
const UTF8_ACCEPT: u64 = 0;
/// [`UTF8_DFA`]'s rejecting state, which it never leaves.
const UTF8_REJECT: u64 = 6;

/// A UTF-8 validating automaton as one row per byte value: the next state
/// from state `s` (a multiple of six) is bits `s..s + 6` of the byte's row.
/// Nine states: accept, reject, and seven mid-character ones that say which
/// continuation bytes may follow (RFC 3629's table: no overlongs, no
/// surrogates, nothing above U+10FFFF).
const UTF8_DFA: [u64; 256] = {
	/// One more continuation byte, any.
	const ONE: u64 = 2;
	/// Two more, any.
	const TWO: u64 = 3;
	/// After E0: A0..=BF, then one more.
	const E0: u64 = 4;
	/// After ED: 80..=9F, then one more.
	const ED: u64 = 5;
	/// After F0: 90..=BF, then two more.
	const F0: u64 = 6;
	/// Three more, any.
	const THREE: u64 = 7;
	/// After F4: 80..=8F, then two more.
	const F4: u64 = 8;
	const ACCEPT: u64 = UTF8_ACCEPT / 6;
	const REJECT: u64 = UTF8_REJECT / 6;
	let mut table = [0u64; 256];
	let mut byte = 0;
	while byte < 256 {
		let b = byte as u8;
		let any = matches!(b, 0x80..=0xbf);
		let mut row = 0;
		let mut state = 0;
		while state < 9 {
			let next = match state {
				ACCEPT => match b {
					0x00..=0x7f => ACCEPT,
					0xc2..=0xdf => ONE,
					0xe0 => E0,
					0xed => ED,
					0xe1..=0xef => TWO,
					0xf0 => F0,
					0xf1..=0xf3 => THREE,
					0xf4 => F4,
					_ => REJECT,
				},
				ONE if any => ACCEPT,
				TWO if any => ONE,
				E0 if matches!(b, 0xa0..=0xbf) => ONE,
				ED if matches!(b, 0x80..=0x9f) => ONE,
				F0 if matches!(b, 0x90..=0xbf) => TWO,
				THREE if any => TWO,
				F4 if matches!(b, 0x80..=0x8f) => TWO,
				_ => REJECT,
			};
			row |= (next * 6) << (state * 6);
			state += 1;
		}
		table[byte] = row;
		byte += 1;
	}
	table
};

/// Whether `byte` is a CSI final byte: 0x40..=0x7e except `[` `\` `]` `^` `_`,
const fn is_csi_trailer(byte: u8) -> bool {
	matches!(byte, 0x40..=0x5a | 0x60..=0x7e)
}

/// Whether `byte` is a C0 control that a CSI sequence executes on the spot
/// abort the sequence.
const fn is_csi_embedded_control(byte: u8) -> bool {
	matches!(byte, 0x07..=0x0f)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// One handler call, with owned data so it can be compared.
	#[derive(Clone, Debug, PartialEq, Eq)]
	enum Event {
		Print(String),
		Execute(u8),
		Csi {
			leader:        Option<u8>,
			params:        Vec<Vec<u32>>,
			intermediates: Vec<u8>,
			final_byte:    u8,
		},
		Esc {
			intermediates: Vec<u8>,
			final_byte:    u8,
		},
		Osc {
			data: Vec<u8>,
			bell: bool,
			more: bool,
		},
		Dcs(Vec<u8>),
		Apc(Vec<u8>),
		Pm(Vec<u8>),
		Sos(Vec<u8>),
	}

	impl Event {
		/// A CSI event without a leader or intermediates.
		fn csi(groups: &[&[u32]], final_byte: u8) -> Self {
			Self::Csi {
				leader: None,
				params: groups.iter().map(|group| group.to_vec()).collect(),
				intermediates: Vec::new(),
				final_byte,
			}
		}

		/// A CSI event with a leader and/or intermediates.
		fn csi_full(
			leader: Option<u8>,
			intermediates: &[u8],
			groups: &[&[u32]],
			final_byte: u8,
		) -> Self {
			Self::Csi {
				leader,
				params: groups.iter().map(|group| group.to_vec()).collect(),
				intermediates: intermediates.to_vec(),
				final_byte,
			}
		}

		/// An ESC event.
		fn esc(intermediates: &[u8], final_byte: u8) -> Self {
			Self::Esc { intermediates: intermediates.to_vec(), final_byte }
		}

		/// An OSC event, complete by construction.
		fn osc(data: &[u8]) -> Self {
			Self::Osc { data: data.to_vec(), bell: false, more: false }
		}
	}

	/// A [`Handler`] that records calls, reporting each APC string as the
	/// next of `chunks` (none once they ran out).
	#[derive(Default)]
	struct Recorder {
		events: Vec<Event>,
		chunks: std::collections::VecDeque<Chunk>,
	}

	impl Handler for Recorder {
		fn print(&mut self, text: &str) {
			// Runs may be split anywhere: record them joined.
			if let Some(Event::Print(run)) = self.events.last_mut() {
				run.push_str(text);
			} else {
				self.events.push(Event::Print(text.to_owned()));
			}
		}

		fn print_ascii(&mut self, text: &[u8]) {
			self.print(&String::from_utf8_lossy(text));
		}

		fn execute(&mut self, byte: u8) {
			self.events.push(Event::Execute(byte));
		}

		fn csi(&mut self, csi: &Csi<'_>) {
			self.events.push(Event::Csi {
				leader:        csi.leader,
				params:        csi.params.iter().map(<[u32]>::to_vec).collect(),
				intermediates: csi.intermediates.to_vec(),
				final_byte:    csi.final_byte,
			});
		}

		fn esc(&mut self, intermediates: &[u8], final_byte: u8) {
			self.events.push(Event::esc(intermediates, final_byte));
		}

		fn osc(&mut self, osc: &Osc<'_>) {
			self
				.events
				.push(Event::Osc { data: osc.data.to_vec(), bell: osc.bell, more: osc.more });
		}

		fn dcs(&mut self, data: &[u8]) {
			self.events.push(Event::Dcs(data.to_vec()));
		}

		fn apc(&mut self, data: &[u8]) -> Chunk {
			self.events.push(Event::Apc(data.to_vec()));
			self.chunks.pop_front().unwrap_or_default()
		}

		fn pm(&mut self, data: &[u8]) {
			self.events.push(Event::Pm(data.to_vec()));
		}

		fn sos(&mut self, data: &[u8]) {
			self.events.push(Event::Sos(data.to_vec()));
		}
	}

	/// Merges neighboring text runs, so logs can be compared across different
	/// splits of the same input.
	fn merged(events: &[Event]) -> Vec<Event> {
		let mut out: Vec<Event> = Vec::with_capacity(events.len());
		for event in events {
			match (out.last_mut(), event) {
				(Some(Event::Print(previous)), Event::Print(text)) => previous.push_str(text),
				_ => out.push(event.clone()),
			}
		}
		out
	}

	/// Feeds `chunks` to a fresh parser and returns its merged log.
	fn parse(chunks: &[&[u8]]) -> Vec<Event> {
		let mut parser = Parser::new();
		let mut recorder = Recorder::default();
		for chunk in chunks {
			parser.advance(&mut recorder, chunk);
		}
		merged(&recorder.events)
	}

	/// Feeds one buffer to a fresh parser and returns its merged log.
	fn parse_one(input: &[u8]) -> Vec<Event> {
		parse(&[input])
	}

	#[test]
	fn printable_ascii_prefix_stops_at_the_first_other_byte() {
		for len in 0..48 {
			for at in 0..=len {
				for byte in 0..=255u8 {
					let mut buffer = vec![b'a'; len];
					if at < len {
						buffer[at] = byte;
					}
					let expected = buffer
						.iter()
						.take_while(|&&byte| matches!(byte, 0x20..=0x7e))
						.count();
					assert_eq!(printable_ascii_prefix(&buffer), expected, "{len} {at} {byte:#x}");
				}
			}
		}
	}

	/// The standard library's valid prefix of `bytes`.
	fn std_valid(bytes: &[u8]) -> usize {
		std::str::from_utf8(bytes).map_or_else(|error| error.valid_up_to(), str::len)
	}

	#[test]
	fn utf8_automaton_agrees_with_the_standard_library() {
		for a in 0..=255u8 {
			for b in 0..=255u8 {
				assert_eq!(valid_utf8_prefix(&[a, b]).len(), std_valid(&[a, b]), "{a:02x} {b:02x}");
			}
		}
		// Every boundary byte, in sequences up to four long, at every offset
		// of an ASCII buffer (the automaton skips eight ASCII bytes at a time)
		// and followed by more text.
		let edges = [
			0x00, 0x41, 0x7f, 0x80, 0x8f, 0x90, 0x9f, 0xa0, 0xbf, 0xc0, 0xc1, 0xc2, 0xdf, 0xe0, 0xe1,
			0xec, 0xed, 0xee, 0xef, 0xf0, 0xf1, 0xf3, 0xf4, 0xf5, 0xff,
		];
		let mut buffer = Vec::new();
		for &a in &edges {
			for &b in &edges {
				for &c in &edges {
					for &d in &edges {
						for (offset, tail) in [(0, ""), (5, "é"), (8, "x"), (13, "中🙂")] {
							buffer.clear();
							buffer.resize(offset, b'a');
							buffer.extend_from_slice(&[a, b, c, d]);
							buffer.extend_from_slice(tail.as_bytes());
							assert_eq!(
								valid_utf8_prefix(&buffer).len(),
								std_valid(&buffer),
								"{buffer:02x?}"
							);
							let cut = &buffer[..offset + 3];
							assert_eq!(valid_utf8_prefix(cut).len(), std_valid(cut), "{cut:02x?}");
						}
					}
				}
			}
		}
		let text = "plain ascii, then 中文, émoji 🙂 and \u{10ffff} \u{e000}".repeat(5);
		for end in 0..=text.len() {
			let bytes = &text.as_bytes()[..end];
			assert_eq!(valid_utf8_prefix(bytes).len(), std_valid(bytes));
		}
	}

	/// The `print` text of a log, with control and escape events dropped.
	fn text_of(events: &[Event]) -> String {
		let mut out = String::new();
		for event in events {
			if let Event::Print(text) = event {
				out.push_str(text);
			}
		}
		out
	}

	/// The single expected text run of a log.
	fn only_text(text: &str) -> Vec<Event> {
		vec![Event::Print(text.to_owned())]
	}

	#[test]
	fn parser_moves_between_threads() {
		// The screen may own the parser on the thread that reads the pty.
		fn assert_send_sync<T: Send + Sync>() {}
		assert_send_sync::<Parser>();
	}

	#[test]
	fn text_and_controls() {
		assert_eq!(parse_one(b"hello"), only_text("hello"));
		assert_eq!(parse_one(b"a\x07b\x08c"), vec![
			Event::Print("a".to_owned()),
			Event::Execute(0x07),
			Event::Print("b".to_owned()),
			Event::Execute(0x08),
			Event::Print("c".to_owned()),
		]);
		// NUL and the other C0 bytes arrive as controls, DEL never does.
		assert_eq!(parse_one(b"\x00"), vec![Event::Execute(0)]);
		assert_eq!(parse_one(b"\x7f"), Vec::new());
		assert_eq!(parse_one(b"a\x7fb"), only_text("ab"));
		// A run is delivered in one call per chunk.
		assert_eq!(parse_one(b"one two three"), only_text("one two three"));
	}

	#[test]
	fn events_keep_their_order() {
		assert_eq!(parse_one(b"a\x1b[31mb\x1b]0;t\x1b\\c\x1bPq\x1b\\d\x07e"), vec![
			Event::Print("a".to_owned()),
			Event::csi(&[&[31]], b'm'),
			Event::Print("b".to_owned()),
			Event::osc(b"0;t"),
			Event::Print("c".to_owned()),
			Event::Dcs(b"q".to_vec()),
			Event::Print("d".to_owned()),
			Event::Execute(0x07),
			Event::Print("e".to_owned()),
		]);
	}

	#[test]
	fn text_runs_span_chunks() {
		let log = parse(&[b"hel", b"lo"]);
		assert_eq!(log, only_text("hello"));
		// Nothing is emitted for an empty chunk.
		assert_eq!(parse(&[b"", b"x", b"", b"y", b""]), only_text("xy"));
	}

	#[test]
	fn utf8_across_chunks() {
		assert_eq!(parse(&[b"\xc3", b"\xa1"]), only_text("á"));
		assert_eq!(parse(&[b"\xf0\x9f", b"\x98", b"\xb8"]), only_text("😸"));
		// A chunk that ends mid-character emits nothing for it yet.
		assert_eq!(parse(&[b"a\xf0\x9f", b"b"]), only_text("a\u{fffd}b"));
	}

	#[test]
	fn utf8_malformed() {
		// becomes U+FFFD and a byte that cannot continue a sequence is offered
		// again as the start of a new one.
		let cases: &[(&[u8], &str)] = &[
			(b"\x84\x85", "\u{fffd}\u{fffd}"),
			(b"\xbf", "\u{fffd}"),
			(b"\x80\xbf\x80", "\u{fffd}\u{fffd}\u{fffd}"),
			(b"\xc0 ", "\u{fffd} "),
			(b"\xfe", "\u{fffd}"),
			(b"\xff\xfe", "\u{fffd}\u{fffd}"),
			(b"\xfe\xfe\xff\xff", "\u{fffd}\u{fffd}\u{fffd}\u{fffd}"),
			// Truncated at the end of the input: nothing is emitted until
			// another byte resolves the sequence.
			(b"\xef\xbf", ""),
			(b"\xe0\xa0", ""),
			(b"\xf0\x9f\x98", ""),
			(b"\xef\x93\x94\x95", "\u{f4d4}\u{fffd}"),
			(b"\xe1\x28\xa1", "\u{fffd}(\u{fffd}"),
			(b"\xc0\x80", "\u{fffd}\u{fffd}"),
			(b"\xe0\x80\x80", "\u{fffd}\u{fffd}\u{fffd}"),
			(b"\xf0\x80\x80\x80", "\u{fffd}\u{fffd}\u{fffd}\u{fffd}"),
			(b"\xed\xa0\x80", "\u{fffd}\u{fffd}\u{fffd}"),
			(b"\xed\xb0\x80", "\u{fffd}\u{fffd}\u{fffd}"),
			(b"\xff\x80\x80\x80", "\u{fffd}\u{fffd}\u{fffd}\u{fffd}"),
			// DEL is dropped by the parser rather than emitted as text.
			(b"\xc1\x7f", "\u{fffd}"),
			(b"\xc1\x80", "\u{fffd}\u{fffd}"),
			(b"\xc1\xc0", "\u{fffd}\u{fffd}"),
			(b"\xc2\x7f", "\u{fffd}"),
			(b"\xc2\x80", "\u{80}"),
			(b"\xc2\xbf", "\u{bf}"),
			(b"\xc2\xc0", "\u{fffd}\u{fffd}"),
			(b"\xdf\x7f", "\u{fffd}"),
			(b"\xdf\x80", "\u{7c0}"),
			(b"\xdf\xbf", "\u{7ff}"),
			(b"\xe0\x9f\x80", "\u{fffd}\u{fffd}\u{fffd}"),
			(b"\xe0\xa0\x7f", "\u{fffd}"),
			(b"\xe0\xa0\x80", "\u{800}"),
			(b"\xe0\xbf\xbf", "\u{fff}"),
			(b"\xe0\xc0\x80", "\u{fffd}\u{fffd}\u{fffd}"),
			(b"\xe0\xc2\x80", "\u{fffd}\u{80}"),
			(b"\xe1\x7f\x80", "\u{fffd}\u{fffd}"),
			(b"\xe1\x80\x7f", "\u{fffd}"),
			(b"\xe1\x80\x80", "\u{1000}"),
			(b"\xe1\xbf\xbf", "\u{1fff}"),
			(b"\xe1\xc2\x80", "\u{fffd}\u{80}"),
			(b"\xec\x80\x80", "\u{c000}"),
			(b"\xed\x80\x80", "\u{d000}"),
			(b"\xed\x9f\xbf", "\u{d7ff}"),
			(b"\xf0\x90\xc2\x80", "\u{fffd}\u{80}"),
			(b"\xf4\x8f\xbf\xbf", "\u{10ffff}"),
			(b"\xf5\x31\x32\x33\x34", "\u{fffd}1234"),
			// 8-bit C1 controls are not controls: they are invalid UTF-8.
			(b"\x9b", "\u{fffd}"),
			(b"\x84\x85\x9c", "\u{fffd}\u{fffd}\u{fffd}"),
			// Valid multi-byte sequences, including the C1 code points.
			(b"\xc2\x84\xc2\x85", "\u{84}\u{85}"),
			("ニチ".as_bytes(), "ニチ"),
		];
		for (input, expected) in cases {
			assert_eq!(text_of(&parse_one(input)), *expected, "input {input:02x?}");
		}
	}

	#[test]
	fn utf8_interrupted_by_escape() {
		// the escape is parsed, and the second ESC ends a two-byte sequence.
		let log = parse(&["😀".as_bytes()[..3].to_vec().as_slice(), b"\x1b\x1b%a"]);
		assert_eq!(log, vec![
			Event::Print("\u{fffd}".to_owned()),
			Event::esc(&[], 0x1b),
			Event::Print("%a".to_owned()),
		]);
	}

	#[test]
	fn esc_forms() {
		assert_eq!(parse_one(b"\x1b(B"), vec![Event::esc(b"(", b'B')]);
		assert_eq!(parse_one(b"\x1b)0"), vec![Event::esc(b")", b'0')]);
		assert_eq!(parse_one(b"\x1b#8"), vec![Event::esc(b"#", b'8')]);
		assert_eq!(parse_one(b"\x1b F"), vec![Event::esc(b" ", b'F')]);
		assert_eq!(parse_one(b"\x1b%G"), vec![Event::esc(b"%", b'G')]);
		assert_eq!(parse_one(b"\x1bc"), vec![Event::esc(&[], b'c')]);
		assert_eq!(parse_one(b"\x1b7"), vec![Event::esc(&[], b'7')]);
		// An ESC after an ESC is the final byte of a two-byte escape, so what
		// follows is ordinary text.
		assert_eq!(parse_one(b"\x1b\x1b%a"), vec![
			Event::esc(&[], 0x1b),
			Event::Print("%a".to_owned())
		]);
		// A C0 byte after ESC is not executed, it just ends the escape.
		assert_eq!(parse_one(b"\x1b\x07"), vec![Event::esc(&[], 0x07)]);
		// An ESC at the end of a chunk resumes in the next one.
		assert_eq!(parse(&[b"\x1b", b"(B"]), vec![Event::esc(b"(", b'B')]);
		assert_eq!(parse(&[b"\x1b(", b"B"]), vec![Event::esc(b"(", b'B')]);
		// Intermediate bytes past the maximum are dropped, and the sequence
		// still ends at the next byte that is not an intermediate.
		assert_eq!(parse_one(b"\x1b$$$$$B"), vec![Event::esc(b"$$$$", b'B')]);
		assert_eq!(parse_one(b"\x1b\x20\x20\x20\x20\x20F"), vec![Event::esc(b"    ", b'F')]);
	}

	#[test]
	fn csi_basics() {
		assert_eq!(parse_one(b"\x1b[?1049h"), vec![Event::csi_full(
			Some(b'?'),
			&[],
			&[&[1049]],
			b'h'
		)]);
		assert_eq!(parse_one(b"\x1b[>4;1m"), vec![Event::csi_full(
			Some(b'>'),
			&[],
			&[&[4], &[1]],
			b'm'
		)]);
		assert_eq!(parse_one(b"\x1b[?$p"), vec![Event::csi_full(Some(b'?'), b"$", &[], b'p')]);
		assert_eq!(parse_one(b"\x1b[?2026$p"), vec![Event::csi_full(
			Some(b'?'),
			b"$",
			&[&[2026]],
			b'p'
		)]);
		assert_eq!(parse_one(b"\x1b[5 q"), vec![Event::csi_full(None, b" ", &[&[5]], b'q')]);
		assert_eq!(parse_one(b"\x1b[1 q"), vec![Event::csi_full(None, b" ", &[&[1]], b'q')]);
		assert_eq!(parse_one(b"\x1b[=1;2u"), vec![Event::csi_full(
			Some(b'='),
			&[],
			&[&[1], &[2]],
			b'u'
		)]);
		assert_eq!(parse_one(b"\x1b[<u"), vec![Event::csi_full(Some(b'<'), &[], &[], b'u')]);
		// No parameters at all.
		assert_eq!(parse_one(b"\x1b[m"), vec![Event::csi(&[], b'm')]);
		assert_eq!(parse_one(b"\x1b[?p"), vec![Event::csi_full(Some(b'?'), &[], &[], b'p')]);
		// Parameters, with the empty ones counting as 0.
		assert_eq!(parse_one(b"\x1b[1;2;3;4:5;7m"), vec![Event::csi(
			&[&[1], &[2], &[3], &[4, 5], &[7]],
			b'm'
		)]);
		assert_eq!(parse_one(b"\x1b[;m"), vec![Event::csi(&[&[0]], b'm')]);
		assert_eq!(parse_one(b"\x1b[;;m"), vec![Event::csi(&[&[0], &[0]], b'm')]);
		assert_eq!(parse_one(b"\x1b[1;;2m"), vec![Event::csi(&[&[1], &[0], &[2]], b'm')]);
		// A trailing empty value is no group at all.
		assert_eq!(parse_one(b"\x1b[1;m"), vec![Event::csi(&[&[1]], b'm')]);
		// Sub-parameters, including the empty color space.
		assert_eq!(parse_one(b"\x1b[38:2::1:2:3m"), vec![Event::csi(&[&[38, 2, 0, 1, 2, 3]], b'm')]);
		assert_eq!(parse_one(b"\x1b[38:2:1:2:3;48:5:9m"), vec![Event::csi(
			&[&[38, 2, 1, 2, 3], &[48, 5, 9]],
			b'm'
		)]);
		// A sub-parameter with nothing after it is dropped, like a trailing
		// parameter: `4:` is plain underline.
		assert_eq!(parse_one(b"\x1b[4:m"), vec![Event::csi(&[&[4]], b'm')]);
		// A CSI can be split anywhere.
		assert_eq!(parse(&[b"\x1b[", b"?10", b"49", b"h"]), vec![Event::csi_full(
			Some(b'?'),
			&[],
			&[&[1049]],
			b'h'
		)]);
	}

	#[test]
	fn csi_parameter_limits() {
		// Only the first 16 digits of a value are kept, and the value is then
		// truncated to 32 bits.
		let truncated = 1_234_567_890_123_456u64 as u32;
		let sixteen = parse_one(b"\x1b[1234567890123456m");
		assert_eq!(sixteen, vec![Event::csi(&[&[truncated]], b'm')]);
		assert_eq!(parse_one(b"\x1b[12345678901234567m"), sixteen);
		// Leading zeros count towards the 16 digits.
		assert_eq!(parse_one(b"\x1b[000000000000000001m"), vec![Event::csi(&[&[0]], b'm')]);
		// Exactly 256 values fit; one more abandons the sequence.
		let mut full = b"\x1b[".to_vec();
		for _ in 0..MAX_CSI_PARAMS {
			full.push(b'1');
			full.push(b';');
		}
		full.push(b'm');
		let log = parse_one(&full);
		match &log[0] {
			Event::Csi { params, .. } => assert_eq!(params.len(), MAX_CSI_PARAMS),
			other => panic!("expected a CSI event, got {other:?}"),
		}
		let mut too_many = b"\x1b[".to_vec();
		for _ in 0..=MAX_CSI_PARAMS {
			too_many.extend_from_slice(b"1;");
		}
		too_many.push(b'm');
		let log = parse_one(&too_many);
		assert!(
			!log.iter().any(|event| matches!(event, Event::Csi { .. })),
			"the sequence must be abandoned: {log:?}"
		);
		assert!(text_of(&log).ends_with('m'));
		// How the input is chunked does not move the point of abandonment.
		assert_eq!(parse(&[&too_many[..7], &too_many[7..]]), log);
	}

	#[test]
	fn csi_embedded_controls_and_aborts() {
		// The nine embedded controls are executed inside the sequence.
		assert_eq!(parse_one(b"\x1b[1\x07;2m"), vec![
			Event::Execute(0x07),
			Event::csi(&[&[1], &[2]], b'm'),
		]);
		for control in [0x08u8, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f] {
			assert_eq!(
				parse_one(&[0x1b, b'[', 0x31, control, b'm']),
				vec![Event::Execute(control), Event::csi(&[&[1]], b'm')],
				"control {control:#04x}"
			);
		}
		// CAN and SUB abandon the sequence; the rest is plain text.
		assert_eq!(parse_one(b"\x1b[1\x18;2m"), vec![Event::Print(";2m".to_owned())]);
		assert_eq!(parse_one(b"\x1b[1\x1a;2m"), vec![Event::Print(";2m".to_owned())]);
		// ESC abandons the sequence and starts a fresh one.
		assert_eq!(parse_one(b"\x1b[1\x1b[2m"), vec![Event::csi(&[&[2]], b'm')]);
		// Other bytes that mean nothing here abandon it too, and are consumed.
		assert_eq!(parse_one(b"\x1b[1\x7f2m"), vec![Event::Print("2m".to_owned())]);
		assert_eq!(parse_one(b"\x1b[1?2m"), vec![Event::Print("2m".to_owned())]);
	}

	#[test]
	fn csi_intermediates() {
		// An intermediate commits the value being built.
		assert_eq!(parse_one(b"\x1b[1;2$p"), vec![Event::csi_full(None, b"$", &[&[1], &[2]], b'p')]);
		assert_eq!(parse_one(b"\x1b[3;4 t"), vec![Event::csi_full(None, b" ", &[&[3], &[4]], b't')]);
		// More than one intermediate is kept verbatim (kitty would abort);
		// handlers compare the slice exactly, so they ignore it.
		assert_eq!(parse_one(b"\x1b[1$#p"), vec![Event::csi_full(None, b"$#", &[&[1]], b'p')]);
		// Past the maximum they are dropped rather than ending the sequence.
		assert_eq!(parse_one(b"\x1b[1$$$$$$p"), vec![Event::csi_full(None, b"$$$$", &[&[1]], b'p')]);
		// Nothing but the final byte may follow an intermediate; the offending
		// byte is consumed with the rest of the sequence.
		assert_eq!(parse_one(b"\x1b[$1p"), vec![Event::Print("p".to_owned())]);
	}

	#[test]
	fn osc_terminators() {
		assert_eq!(parse_one(b"\x1b]2;title\x1b\\"), vec![Event::osc(b"2;title")]);
		assert_eq!(parse_one(b"\x1b]2;title\x07"), vec![Event::Osc {
			data: b"2;title".to_vec(),
			bell: true,
			more: false,
		}]);
		// A lone backslash is payload, not a terminator.
		assert_eq!(parse_one(b"a\x1b]2;x\\ryz\x1b\\bcde"), vec![
			Event::Print("a".to_owned()),
			Event::osc(b"2;x\\ryz"),
			Event::Print("bcde".to_owned()),
		]);
		// An ESC not followed by a backslash is payload.
		assert_eq!(parse_one(b"\x1b]2;a\x1bb\x1b\\"), vec![Event::osc(b"2;a\x1bb")]);
		assert_eq!(parse_one(b"\x1b]2;a\x1b"), vec![]);
		assert_eq!(parse(&[b"\x1b]2;a\x1b", b"b\x1b\\"]), vec![Event::osc(b"2;a\x1bb")]);
		// Empty payload, and one split across chunks.
		assert_eq!(parse_one(b"\x1b]\x07"), vec![Event::Osc {
			data: Vec::new(),
			bell: true,
			more: false,
		}]);
		assert_eq!(parse(&[b"\x1b]2;x", b"y\x1b", b"\\"]), vec![Event::osc(b"2;xy")]);
		// 8-bit ST is not a terminator: it is just an invalid byte, and the
		// string runs on until a real terminator.
		assert_eq!(parse_one(b"\x1b]2;a\x9cb"), Vec::new());
		assert_eq!(parse_one(b"\x1b]2;a\x9cb\x07"), vec![Event::Osc {
			data: b"2;a\x9cb".to_vec(),
			bell: true,
			more: false,
		}]);
	}

	#[test]
	fn string_payloads() {
		assert_eq!(parse_one(b"\x1bP+qkind\x1b\\"), vec![Event::Dcs(b"+qkind".to_vec())]);
		assert_eq!(parse_one(b"\x1bP+qkind\x07"), vec![Event::Dcs(b"+qkind".to_vec())]);
		assert_eq!(parse_one(b"\x1bP\x1b\\"), vec![Event::Dcs(Vec::new())]);
		assert_eq!(parse_one(b"\x1b_Gf=32;AAAA\x1b\\"), vec![Event::Apc(b"Gf=32;AAAA".to_vec())]);
		assert_eq!(parse_one(b"\x1b^payload\x1b\\"), vec![Event::Pm(b"payload".to_vec())]);
		assert_eq!(parse_one(b"\x1bXpayload\x1b\\"), vec![Event::Sos(b"payload".to_vec())]);
		// Split across chunks, and text around them keeps its order.
		assert_eq!(parse(&[b"a\x1b_G", b"f=32\x1b", b"\\b"]), vec![
			Event::Print("a".to_owned()),
			Event::Apc(b"Gf=32".to_vec()),
			Event::Print("b".to_owned()),
		]);
		// An APC is not an OSC: only the terminator ends it.
		assert_eq!(parse_one(b"\x1b_52;c;x\x1b\\"), vec![Event::Apc(b"52;c;x".to_vec())]);
	}

	#[test]
	fn oversized_osc_52_is_chunked() {
		let mut input = b"\x1b]52;p;".to_vec();
		input.extend(std::iter::repeat_n(b'A', MAX_ESCAPE_CODE_LENGTH + 1));
		let mut second = vec![0x07];
		second.extend_from_slice(b"tail");
		let log = parse(&[&input, &second]);
		let mut expected_first = b"52;p;".to_vec();
		expected_first.extend(std::iter::repeat_n(b'A', MAX_ESCAPE_CODE_LENGTH + 1 - 1));
		assert_eq!(log, vec![
			Event::Osc { data: expected_first, bell: false, more: true },
			// The byte the first chunk stopped at starts the next one.
			Event::Osc { data: b"52;;A".to_vec(), bell: true, more: false },
			Event::Print("tail".to_owned()),
		]);
	}

	#[test]
	fn oversized_osc_52_streams_across_chunks() {
		// The payload arrives in several calls before it passes the limit: the
		// chunk is cut at the end of the call that crossed it, and the stream
		// continues re-prefixed.
		let mut first = b"\x1b]52;p;".to_vec();
		first.extend(std::iter::repeat_n(b'A', 100_000));
		let second = vec![b'B'; 100_000];
		let third = vec![b'C'; 100_000];
		let log = parse(&[&first, &second, &third, b"A\x07"]);
		let mut expected = b"52;p;".to_vec();
		expected.extend(std::iter::repeat_n(b'A', 100_000));
		expected.extend(std::iter::repeat_n(b'B', 100_000));
		// The chunk stops before the last byte of the accumulated payload; that
		// byte starts the next chunk.
		expected.extend(std::iter::repeat_n(b'C', 100_000 - 1));
		assert_eq!(log, vec![Event::Osc { data: expected, bell: false, more: true }, Event::Osc {
			data: b"52;;CA".to_vec(),
			bell: true,
			more: false,
		},]);
	}

	#[test]
	fn osc_52_chunking_delivers_every_byte() {
		// original payload must come back whole, however the input was split
		// across calls.
		let data: Vec<u8> = (0..600_000)
			.map(|i| b'A' + u8::try_from(i % 26).expect("small"))
			.collect();
		let mut input = b"\x1b]52;p;".to_vec();
		input.extend_from_slice(&data);
		input.push(0x07);
		let log = parse(&input.chunks(100_000).collect::<Vec<_>>());
		let mut reassembled = Vec::with_capacity(data.len());
		let mut chunks = 0;
		for event in &log {
			let Event::Osc { data, more, bell } = event else {
				panic!("unexpected event {event:?}");
			};
			if chunks == 0 {
				assert!(data.starts_with(b"52;p;"), "first chunk {data:02x?}");
				reassembled.extend_from_slice(&data[5..]);
			} else {
				assert!(data.starts_with(b"52;;"), "chunk {chunks} {data:02x?}");
				reassembled.extend_from_slice(&data[4..]);
			}
			if !more {
				assert!(bell, "the final chunk comes from the BEL terminator");
			}
			chunks += 1;
		}
		assert!(chunks >= 3, "expected several chunks, got {chunks}");
		assert!(matches!(log.last(), Some(Event::Osc { more: false, .. })));
		assert_eq!(reassembled, data);
	}

	#[test]
	fn oversized_sequences_are_abandoned() {
		// OSC, DCS and CSI bodies past the limit are dropped, and whatever
		// follows is ordinary text.
		let mut osc = b"\x1b]0;".to_vec();
		osc.extend(std::iter::repeat_n(b'A', MAX_ESCAPE_CODE_LENGTH + 1));
		let log = parse(&[&osc, b"\x07xyz"]);
		assert_eq!(log, vec![Event::Execute(0x07), Event::Print("xyz".to_owned())]);

		let mut dcs = b"\x1bP".to_vec();
		dcs.extend(std::iter::repeat_n(b'A', MAX_ESCAPE_CODE_LENGTH + 1));
		let log = parse(&[&dcs, b"xyz"]);
		assert_eq!(log, only_text("xyz"));

		let mut csi = b"\x1b[".to_vec();
		csi.extend(std::iter::repeat_n(b'0', MAX_ESCAPE_CODE_LENGTH + 1));
		let log = parse(&[&csi, b"m"]);
		assert_eq!(log, only_text("m"));

		// A terminator in the same chunk still gets through, limits or not.
		let mut whole = b"\x1b]0;".to_vec();
		whole.extend(std::iter::repeat_n(b'A', MAX_ESCAPE_CODE_LENGTH + 1));
		whole.push(0x07);
		let log = parse_one(&whole);
		assert_eq!(log.len(), 1);
		match &log[0] {
			Event::Osc { data, more, .. } => {
				// `0;` plus the oversized payload.
				assert_eq!(data.len(), MAX_ESCAPE_CODE_LENGTH + 3);
				assert!(!more);
			},
			other => panic!("expected an OSC event, got {other:?}"),
		}
	}

	#[test]
	fn tee_drops_blob_messages_and_holds_back_what_may_become_one() {
		let mut parser = Parser::new();
		let mut recorder = Recorder::default();
		let mut tee = |bytes: &[u8]| {
			let mut out = Vec::new();
			parser.advance_tee(&mut recorder, bytes, Some(&mut out), None);
			String::from_utf8(out).expect("ascii")
		};
		// A trailing ESC may begin an APC; the APC is held until it ends, and
		// a blob message ends up dropped whole, its ST split too.
		assert_eq!(tee(b"a\x1b"), "a");
		assert_eq!(tee(b"_tsp;b;xy"), "");
		assert_eq!(tee(b"z\x1b"), "");
		assert_eq!(tee(b"\\b\x1b_Gq\x07c\x1b_tsp;b;q\x07d\x1b"), "b\x1b_Gq\x07cd");
		// The held ESC turns out to start a CSI.
		assert_eq!(tee(b"[m"), "\x1b[m");
		// Other strings pass through, `tsp;b;` in them or not.
		assert_eq!(
			tee(b"\x1b]2;\x1b_tsp;b;x\x07\x1b_tsp;o;{}\x1b\\"),
			"\x1b]2;\x1b_tsp;b;x\x07\x1b_tsp;o;{}\x1b\\"
		);
		// A blob message abandoned at the size limit is dropped up to there;
		// the rest is text to the screen and the copy alike.
		let mut big = b"\x1b_tsp;b;".to_vec();
		big.resize(MAX_ESCAPE_CODE_LENGTH + 10, b'A');
		assert_eq!(tee(&big), "");
		assert_eq!(tee(b"AA\x1b\\e"), "AA\x1b\\e");
		// Output parsed without the tee is not copied; a string begun before
		// it passes on whole.
		assert_eq!(tee(b"\x1b_tsp;b;"), "");
		parser.advance(&mut recorder, b"x");
		let mut out = Vec::new();
		parser.advance_tee(&mut recorder, b"y\x1b\\f", Some(&mut out), None);
		assert_eq!(out, b"\x1b_tsp;b;y\x1b\\f");
	}

	#[test]
	fn the_imageless_copy_puts_a_reference_where_a_relayed_upload_ended() {
		/// The imageless copy of `bytes`, and the serials it referenced.
		fn tee(parser: &mut Parser, recorder: &mut Recorder, bytes: &[u8]) -> (String, Vec<u64>) {
			let mut out = Vec::new();
			parser.advance_tee(recorder, bytes, None, Some(&mut out));
			(String::from_utf8(out).expect("ascii"), parser.relayed().to_vec())
		}
		let mut parser = Parser::new();
		let mut recorder = Recorder::default();
		let more = |first| Chunk::More { first, size: 0 };
		let mut copy = |recorder: &mut Recorder, bytes: &[u8]| tee(&mut parser, recorder, bytes);
		// Chunks back to back are held back, across calls and split anywhere,
		// and give way to one reference where the last one ended.
		recorder.chunks.extend([more(true), more(false)]);
		assert_eq!(copy(&mut recorder, b"a\x1b_Gm=1;A\x1b\\\x1b_Gm=1;B\x1b"), ("a".into(), vec![]));
		recorder
			.chunks
			.push_back(Chunk::Relayed { first: false, serial: 7 });
		assert_eq!(
			copy(&mut recorder, b"\\\x1b_Gm=0;C\x1b\\b"),
			("\x1b_tern;img;7\x1b\\b".into(), vec![7])
		);
		// A one-chunk upload, and a TSP blob, a program's own reference and
		// an upload that is not relayed around it.
		recorder.chunks.extend([
			Chunk::None,
			Chunk::Relayed { first: true, serial: 8 },
			Chunk::None,
			Chunk::Ended { first: true },
		]);
		assert_eq!(
			copy(&mut recorder, b"\x1b_tsp;b;x\x07\x1b_Gq\x1b\\\x1b_tern;img;9\x1b\\\x1b_Gx\x1b\\"),
			("\x1b_tern;img;8\x1b\\\x1b_\x1b\\\x1b_Gx\x1b\\".into(), vec![8])
		);
		// Something between two chunks, or a failed last chunk, passes the
		// whole upload on as it is.
		recorder.chunks.extend([more(true), more(false)]);
		assert_eq!(copy(&mut recorder, b"\x1b_Gm=1;A\x1b\\"), (String::new(), vec![]));
		assert_eq!(
			copy(&mut recorder, b"c\x1b_Gm=1;B\x1b\\"),
			("\x1b_Gm=1;A\x1b\\c\x1b_Gm=1;B\x1b\\".into(), vec![])
		);
		recorder
			.chunks
			.extend([more(true), Chunk::Ended { first: false }]);
		assert_eq!(copy(&mut recorder, b"\x1b_Gm=1;A\x1b\\\x1b_G"), (String::new(), vec![]));
		assert_eq!(
			copy(&mut recorder, b"m=0;B\x1b\\d"),
			("\x1b_Gm=1;A\x1b\\\x1b_Gm=0;B\x1b\\d".into(), vec![])
		);
		// A relayed last chunk after an interruption is not referenced.
		recorder
			.chunks
			.extend([more(true), Chunk::Relayed { first: false, serial: 10 }]);
		assert_eq!(
			copy(&mut recorder, b"\x1b_Gm=1;A\x1b\\\x1b[m\x1b_Gm=0;B\x1b\\"),
			("\x1b_Gm=1;A\x1b\\\x1b[m\x1b_Gm=0;B\x1b\\".into(), vec![])
		);
		// Output parsed without the copy passes on what it held back.
		recorder.chunks.push_back(more(true));
		let mut parser = Parser::new();
		assert_eq!(tee(&mut parser, &mut recorder, b"\x1b_Gm=1;A\x1b\\"), (String::new(), vec![]));
		parser.advance(&mut recorder, b"e");
		assert_eq!(tee(&mut parser, &mut recorder, b"f"), ("\x1b_Gm=1;A\x1b\\f".into(), vec![]));
	}

	/// A deterministic xorshift generator, so the fuzzing below is repeatable.
	struct Rng(u64);

	impl Rng {
		fn next(&mut self) -> u64 {
			let mut x = self.0;
			x ^= x << 13;
			x ^= x >> 7;
			x ^= x << 17;
			self.0 = x;
			x
		}

		fn below(&mut self, limit: usize) -> usize {
			usize::try_from(self.next() % limit as u64).expect("fits")
		}
	}

	#[test]
	fn split_invariance_fuzz() {
		// Bytes whose meaning differs most: escapes, introducers, separators,
		// terminators, digits, controls and invalid UTF-8.
		const ALPHABET: &[u8] = b"\x1b[]P_^X\\;:0123456789?><=$#%!,azm q\x07\x08\x09\x0a\x18\x1a\x1d\x7f\x80\x9b\xc2\xc3\xa1\xe0\xa0\xf0\x9f\x98\xb8\xff";
		let mut rng = Rng(0x1234_5678_9abc_def0);
		for case in 0..2_000 {
			let len = rng.below(64);
			let mut input = Vec::with_capacity(len);
			for _ in 0..len {
				// Frequent CSI introducers, so `csi_whole` meets every byte
				// right after one.
				if rng.below(6) == 0 {
					input.extend_from_slice(b"\x1b[");
				} else {
					input.push(ALPHABET[rng.below(ALPHABET.len())]);
				}
			}
			let whole = parse_one(&input);
			// The same bytes in random chunks.
			let mut chunks: Vec<&[u8]> = Vec::new();
			let mut at = 0;
			while at < input.len() {
				let take = 1 + rng.below(input.len() - at);
				chunks.push(&input[at..at + take]);
				at += take;
			}
			let split = parse(&chunks);
			assert_eq!(whole, split, "case {case} input {input:02x?} chunks {chunks:?}");
			// One byte at a time, no sequence is whole in a chunk: the state
			// machine alone parses what `csi_whole` took above.
			let bytewise: Vec<&[u8]> = input.chunks(1).collect();
			assert_eq!(whole, parse(&bytewise), "case {case} input {input:02x?} byte by byte");
		}
	}

	#[test]
	fn long_input_split_invariance() {
		// A large mixed buffer, still far below the sequence limit, must parse
		// identically whatever the chunking.
		let mut rng = Rng(0xdead_beef_1234_5678);
		let mut input = Vec::with_capacity(20_000);
		while input.len() < 20_000 {
			match rng.below(7) {
				0 => input.extend_from_slice(b"\x1b["),
				1 => input.extend_from_slice(b"\x1b]0;"),
				2 => input.push(0x07),
				3 => input.push(if rng.below(2) == 0 { 0x1b } else { b'\\' }),
				4 => input.extend_from_slice(b"\x1b_Gf=32;AAAA\x1b\\"),
				5 => {
					let text =
						format!("{};{}:{}m", rng.next() % 1000, rng.next() % 100, rng.next() % 10);
					input.extend_from_slice(text.as_bytes());
				},
				_ => input.push(b'a' + u8::try_from(rng.next() % 26).expect("small")),
			}
		}
		let whole = parse_one(&input);
		let byte_by_byte: Vec<&[u8]> = input.chunks(1).collect();
		assert_eq!(whole, parse(&byte_by_byte));
		let sevens: Vec<&[u8]> = input.chunks(7).collect();
		assert_eq!(whole, parse(&sevens));
		let mut random: Vec<&[u8]> = Vec::new();
		let mut at = 0;
		while at < input.len() {
			let take = (1 + rng.below(4096)).min(input.len() - at);
			random.push(&input[at..at + take]);
			at += take;
		}
		assert_eq!(whole, parse(&random));
	}

	#[test]
	fn arbitrary_bytes_never_panic() {
		// Every byte value, in long random runs, with random chunking; the
		// parser must neither panic nor lose text.
		let mut rng = Rng(0x0fed_cba9_8765_4321);
		for _ in 0..200 {
			let len = rng.below(512);
			let input: Vec<u8> = (0..len).map(|_| (rng.next() & 0xff) as u8).collect();
			let mut parser = Parser::new();
			let mut recorder = Recorder::default();
			let mut at = 0;
			while at < input.len() {
				let take = 1 + rng.below(input.len() - at);
				parser.advance(&mut recorder, &input[at..at + take]);
				at += take;
			}
			parser.advance(&mut recorder, &[]);
			let events = merged(&recorder.events);
			let text = text_of(&events);
			// Text is only ever produced from printable input, so it can never
			// be longer than the input plus one replacement per byte.
			assert!(text.len() <= 4 * (input.len() + 1));
		}
	}

	#[test]
	fn params_accessors() {
		// `Params` is only reachable through a handler, so drive it with one.
		struct ParamsProbe {
			checked: bool,
		}
		impl Handler for ParamsProbe {
			fn print(&mut self, _text: &str) {}

			fn print_ascii(&mut self, _text: &[u8]) {}

			fn execute(&mut self, _byte: u8) {}

			fn csi(&mut self, csi: &Csi<'_>) {
				let params = csi.params;
				assert_eq!(params.len(), 2);
				assert!(!params.is_empty());
				assert_eq!(params.get(0), 38);
				assert_eq!(params.get(1), 0);
				assert_eq!(params.get(2), 0);
				assert_eq!(params.group(0), &[38, 2, 0, 1, 2, 3]);
				assert_eq!(params.group(1), &[0]);
				assert_eq!(params.group(2), &[] as &[u32]);
				let groups: Vec<&[u32]> = params.iter().collect();
				assert_eq!(groups, vec![&[38, 2, 0, 1, 2, 3][..], &[0][..]]);
				assert_eq!(format!("{params:?}"), "[[38, 2, 0, 1, 2, 3], [0]]");
				self.checked = true;
			}

			fn esc(&mut self, _intermediates: &[u8], _final_byte: u8) {}

			fn osc(&mut self, _osc: &Osc<'_>) {}

			fn dcs(&mut self, _data: &[u8]) {}

			fn apc(&mut self, _data: &[u8]) -> Chunk {
				Chunk::None
			}

			fn pm(&mut self, _data: &[u8]) {}

			fn sos(&mut self, _data: &[u8]) {}
		}
		let mut probe = ParamsProbe { checked: false };
		let mut parser = Parser::new();
		parser.advance(&mut probe, b"\x1b[38:2::1:2:3;0m");
		assert!(probe.checked);
	}
}
