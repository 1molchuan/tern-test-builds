//! The file messages of the daemon protocol: what a window asks the file
//! hub of a host ([`Request`]) and what the hub tells it ([`Reply`]).
//!
//! They travel inside the daemon's frames as
//! [`daemon::wire::Request::File`](crate::daemon::wire::Request::File) and
//! [`daemon::wire::Reply::File`](crate::daemon::wire::Reply::File), in the
//! daemon's tag space (requests [`REQUEST_TAGS`], replies [`REPLY_TAGS`])
//! and encoding (see [`crate::daemon::wire`]); an in-process hub takes the
//! same values without encoding them.
//!
//! # The conversation
//!
//! - [`Request::Open`] → [`Reply::Meta`] (the hub's `handle` for the file, the
//!   window's `replica` id, the version, how to decode and save it), then
//!   [`Reply::Chunk`]s of 1 MiB of text, the last marked `last`, so a view
//!   paints before a large file has loaded. In-process windows get the hub's
//!   own rope pieces (the leaves are shared, so the process holds the text
//!   once); daemon frames carry the text. A file the hub already holds (another
//!   block, another window) comes from its buffer, with its unsaved edits. A
//!   binary file is refused with [`Error::Binary`]: it is read by range with
//!   [`Request::Bytes`] → [`Reply::Bytes`], and no buffer is kept.
//! - [`Request::Edit`] carries a window's change against the hub version it
//!   last saw (`base`) with its sequence number; the hub transforms it over the
//!   changes sequenced since, applies it and relays it to every window holding
//!   the file as [`Reply::Edited`] with the new version; its origin takes it as
//!   the acknowledgement of `seq`.
//! - [`Request::Save`] → [`Reply::Saved`] to every window, or
//!   [`Reply::SaveFailed`] to the one saving (with the disk as it is now when
//!   it changed since the buffer last matched it).
//! - The watcher reports outside changes as [`Reply::Changed`]: a clean buffer
//!   follows the disk as an [`Reply::Edited`] with origin [`DISK`] and then
//!   `Changed { kind: Reloaded }`; a dirty one gets `Modified` (the conflict
//!   bar); a removed file `Deleted`; a file that now holds binary content
//!   `Binary`, and the hub keeps no buffer for it any more.
//! - After a dropped link, [`Request::Resume`] asks for the changes since the
//!   version the window last saw ([`Reply::Edited`]s, then [`Reply::Resumed`]);
//!   a hub that no longer holds that history answers as it answers an open,
//!   with a new replica.
//!
//! - Once a file is loaded the hub reads its stored versions in its git
//!   checkout and sends [`Reply::Git`] (`None` outside one), then again
//!   whenever the repository's index or `HEAD` changes them: decoded like the
//!   buffer ([`GitBases`]), for the inline diff. [`Request::Stage`] applies one
//!   hunk of the window's text to the index.
//!
//! Offsets in text are UTF-8 byte offsets into the buffer; `Meta::text`
//! says how the file's bytes decode to it and encode back.

use std::{
	ops::{Range, RangeInclusive},
	sync::Arc,
};

use stencil_textbuf::{
	Rope,
	change::ChangeSet,
	encoding::{Encoding, Eol, Meta as TextMeta},
};

use crate::daemon::wire::{Dec, Enc, Malformed};

/// The daemon request tags the file requests use.
pub const REQUEST_TAGS: RangeInclusive<u8> = 28..=39;

/// The daemon reply tags the file replies use.
pub const REPLY_TAGS: RangeInclusive<u8> = 18..=29;

/// The origin of changes that came from the disk (reloads, reverts).
pub const DISK: u64 = 0;

/// Bytes of text per [`Reply::Chunk`] and of file per [`Reply::Bytes`].
pub const CHUNK: usize = 1 << 20;

/// The path prefix naming a note (`note:<id>`).
pub const NOTE_PREFIX: &str = "note:";

/// The id of note path `path` (`note:<id>`): 1–64 ASCII letters, digits,
/// `-` or `_` (so it is always a plain file name).
pub fn note_id(path: &str) -> Option<&str> {
	let id = path.strip_prefix(NOTE_PREFIX)?;
	let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
	(!id.is_empty() && id.len() <= 64 && id.chars().all(plain)).then_some(id)
}

/// A file's state on disk, as the hub last read or wrote it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Disk {
	/// Modification time, nanoseconds since the Unix epoch.
	pub mtime: i64,
	/// Size in bytes.
	pub size:  u64,
	/// The file's inode (0 where the platform has none).
	pub inode: u64,
	/// Content identity: `FxHash` over the bytes in 1 MiB blocks.
	pub hash:  u64,
}

/// How a file on disk changed ([`Reply::Changed`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskChange {
	/// It changed under a dirty buffer (the conflict bar).
	Modified,
	/// It was removed or renamed away.
	Deleted,
	/// The buffer was clean and now matches the disk again (after the
	/// [`Reply::Edited`] from [`DISK`] carrying the difference): an outside
	/// change, a revert, or a reopen in another encoding.
	Reloaded,
	/// A reload (an outside change to a clean buffer, a revert, a reopen)
	/// found binary content: the hub let go of the buffer, and the file is
	/// read by range ([`Request::Bytes`]) as a binary that opens.
	Binary,
}

/// What the hub tells a window about a file it opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meta {
	/// The file's canonical path on the hub's host (its identity there).
	pub path:      String,
	/// How its bytes decode and encode: encoding, BOM, line endings.
	pub text:      TextMeta,
	/// Decoding replaced invalid bytes (a fallback encoding).
	pub lossy:     bool,
	/// The window may not save it: no write permission there, or the host
	/// lets this client only view.
	pub read_only: bool,
	/// The buffer matches the disk.
	pub clean:     bool,
	/// The buffer's unsaved text came from a hot-exit journal.
	pub restored:  bool,
	/// The file on disk; `None` for a new file not saved yet (or removed).
	pub disk:      Option<Disk>,
}

/// A file's stored versions in its repository ([`Reply::Git`]), decoded
/// like its buffer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitBases {
	/// As staged in the index (`None`: untracked).
	pub index: Option<String>,
	/// As committed at `HEAD` (`None`: not committed).
	pub head:  Option<String>,
	/// A hunk can be staged ([`Request::Stage`]): the index holds the
	/// buffer's bytes as they are (UTF-8, no line-ending conversion).
	pub stage: bool,
}

/// Why a save failed ([`Reply::SaveFailed`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveFailure {
	/// The file changed on disk since the buffer last matched it; it now
	/// holds this. Save again with `over` its hash to overwrite it.
	Changed(Disk),
	/// Writing failed.
	Error(Error),
}

/// What a path is ([`Stat`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
	/// A regular file.
	File,
	/// A directory.
	Dir,
	/// Something else (a device, a socket, a pipe).
	Other,
}

/// A path's metadata ([`Request::Stat`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
	/// What it is.
	pub kind:      EntryKind,
	/// Size in bytes.
	pub size:      u64,
	/// Modification time, nanoseconds since the Unix epoch.
	pub mtime:     i64,
	/// This user may not write it.
	pub read_only: bool,
}

/// Why a request failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
	/// No such file (and the open did not ask to create it).
	NotFound,
	/// No permission to read it.
	Denied,
	/// It is a directory.
	Directory,
	/// It is neither a file nor a directory.
	NotFile,
	/// Too large to hold as text (its size in bytes).
	TooLarge(u64),
	/// Binary content: read it by range ([`Request::Bytes`]); its size.
	Binary(u64),
	/// The directory to save into does not exist (save again with
	/// `create_dirs` to create it).
	MissingParent,
	/// Any other failure, as the OS said it.
	Io(String),
}

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::NotFound => f.write_str("not found"),
			Self::Denied => f.write_str("permission denied"),
			Self::Directory => f.write_str("is a directory"),
			Self::NotFile => f.write_str("not a regular file"),
			Self::TooLarge(size) => write!(f, "too large to open as text ({size} bytes)"),
			Self::Binary(_) => f.write_str("binary file"),
			Self::MissingParent => f.write_str("the folder does not exist"),
			Self::Io(error) => f.write_str(error),
		}
	}
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
	fn from(error: std::io::Error) -> Self {
		match error.kind() {
			std::io::ErrorKind::NotFound => Self::NotFound,
			std::io::ErrorKind::PermissionDenied => Self::Denied,
			std::io::ErrorKind::IsADirectory => Self::Directory,
			_ => Self::Io(error.to_string()),
		}
	}
}

/// What a window asks a file hub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
	/// Open `path` as text: [`Reply::Meta`] then [`Reply::Chunk`]s, or
	/// [`Reply::Failed`] with the window's `id`.
	Open {
		/// The window's id for the answer.
		id:     u64,
		/// Absolute, or `~`/`~/…` for the hub user's home.
		path:   String,
		/// A missing file opens as a new, empty buffer (saving creates it).
		create: bool,
	},
	/// Pick up `handle` again after the link dropped, from `version` (the
	/// last the window saw): [`Reply::Edited`]s since, then
	/// [`Reply::Resumed`]; or, when the hub lost that history, the answer
	/// to an [`Request::Open`] of `path`.
	Resume {
		/// The window's id for the answer.
		id:      u64,
		/// The file's canonical path.
		path:    String,
		/// The handle the window had.
		handle:  u64,
		/// The replica id the window had.
		replica: u64,
		/// The hub version the window last saw.
		version: u64,
	},
	/// Bytes `offset..offset + len` of `path` (clamped to the file), as
	/// [`Reply::Bytes`] pieces of at most [`CHUNK`].
	Bytes {
		/// The window's id for the answer.
		id:     u64,
		/// The file.
		path:   String,
		/// First byte.
		offset: u64,
		/// How many bytes.
		len:    u64,
	},
	/// A change to `handle` made against hub version `base`.
	Edit {
		/// The file.
		handle:  u64,
		/// The hub version the change was made against.
		base:    u64,
		/// The window's sequence number for it (echoed in the
		/// acknowledgement; a re-sent `seq` is acknowledged once).
		seq:     u64,
		/// The change, in `base`'s byte offsets.
		changes: ChangeSet,
	},
	/// Save `handle` (at least `version`) to its file or to `to`.
	Save {
		/// The file.
		handle:      u64,
		/// The version the window saves (the hub writes its own version,
		/// which includes it).
		version:     u64,
		/// Save As: the new path.
		to:          Option<String>,
		/// Overwrite even though the disk changed, when the disk now has
		/// this content hash (the version the user chose to keep theirs
		/// over).
		over:        Option<u64>,
		/// Create missing parent directories.
		create_dirs: bool,
	},
	/// Drop `handle`'s unsaved changes: back to the disk's content.
	Revert {
		/// The file.
		handle: u64,
	},
	/// Read `handle`'s file again in another encoding (a label
	/// `encoding_rs` knows), dropping unsaved changes.
	Reopen {
		/// The file.
		handle:   u64,
		/// The encoding's label.
		encoding: String,
	},
	/// The window no longer shows `handle`; the last window closing it drops
	/// the buffer, saved or not (a dirty block asks before it closes).
	Close {
		/// The file.
		handle: u64,
	},
	/// What `path` is: [`Reply::Stat`].
	Stat {
		/// The window's id for the answer.
		id:   u64,
		/// The path.
		path: String,
	},
	/// Delete note `path` (`note:<id>`) for good: its buffer and its file
	/// (a closed note whose Undo expired).
	DeleteNote {
		/// The note's path.
		path: String,
	},
	/// Stage one hunk of `handle`'s text into its repository's index:
	/// `hunk` is the unified-diff hunk against the index (`@@ … @@` and its
	/// lines). The hub answers with fresh [`Reply::Git`] bases (unchanged
	/// ones when the hunk no longer applies).
	Stage {
		/// The file.
		handle: u64,
		/// The hunk.
		hunk:   String,
	},
}

/// What a file hub tells a window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
	/// A file opened (`id` is the request's), or its metadata changed
	/// (`id` 0: loading finished, Save As moved it, reopened in another
	/// encoding, its permissions changed).
	Meta {
		/// The request's id, 0 for an update.
		id:      u64,
		/// The hub's handle for the file (shared by every window).
		handle:  u64,
		/// The window's replica id: the origin of its edits.
		replica: u64,
		/// Everything about the file.
		meta:    Meta,
		/// The buffer's version.
		version: u64,
		/// The text's size in bytes (the file's size while it loads from
		/// disk), for progress.
		size:    u64,
	},
	/// A piece of `handle`'s text: it replaces the text from `offset` on (a
	/// load that had to start over in another encoding sends offset 0
	/// again).
	Chunk {
		/// The file.
		handle: u64,
		/// Where it goes in the text.
		offset: u64,
		/// The text: a piece of the hub's rope (cloning shares its leaves).
		text:   Rope,
		/// How much of `size` ([`Reply::Meta`]) is loaded.
		done:   u64,
		/// The last piece: the text is complete.
		last:   bool,
	},
	/// A piece of the bytes [`Request::Bytes`] `id` asked for.
	Bytes {
		/// The request.
		id:     u64,
		/// Where they sit in the file.
		offset: u64,
		/// The bytes.
		bytes:  Vec<u8>,
		/// The file's size.
		size:   u64,
		/// The last piece.
		last:   bool,
	},
	/// `handle` changed to `version`: `changes` against the previous
	/// version, from replica `origin` (its acknowledgement of `seq`) or
	/// the disk ([`DISK`]).
	Edited {
		/// The file.
		handle:  u64,
		/// The version it made.
		version: u64,
		/// Whose change it is.
		origin:  u64,
		/// The origin's sequence number (0 from the disk).
		seq:     u64,
		/// The change, in the previous version's byte offsets.
		changes: ChangeSet,
	},
	/// `handle` was written at `version`: it is clean if nothing changed
	/// since.
	Saved {
		/// The file.
		handle:  u64,
		/// The version written.
		version: u64,
		/// The file as written.
		disk:    Disk,
	},
	/// Saving `handle` failed.
	SaveFailed {
		/// The file.
		handle:  u64,
		/// Why.
		failure: SaveFailure,
	},
	/// `handle`'s file changed outside the hub.
	Changed {
		/// The file.
		handle:  u64,
		/// The buffer's version when it happened.
		version: u64,
		/// The file now (`None` when deleted or binary).
		disk:    Option<Disk>,
		/// What happened.
		kind:    DiskChange,
	},
	/// What [`Request::Stat`] `id` asked.
	Stat {
		/// The request.
		id:   u64,
		/// The path, canonical when it exists.
		path: String,
		/// Its metadata.
		stat: Result<Stat, Error>,
	},
	/// The hub will not take this window's changes to `handle` (the host
	/// lets it only view): the block goes read-only.
	Refused {
		/// The file.
		handle: u64,
		/// Why.
		reason: String,
	},
	/// Request `id` ([`Request::Open`], [`Request::Resume`],
	/// [`Request::Bytes`]) failed.
	Failed {
		/// The request.
		id:    u64,
		/// Why.
		error: Error,
	},
	/// The changes since the version [`Request::Resume`] `id` named came:
	/// the window is in sync at `version` and re-sends what it has not had
	/// acknowledged.
	Resumed {
		/// The request.
		id:      u64,
		/// The file.
		handle:  u64,
		/// The buffer's version.
		version: u64,
	},
	/// `handle`'s stored versions in its repository (first read, or the
	/// index or `HEAD` changed them); `None`: it is in no repository, is
	/// untracked or too large.
	Git {
		/// The file.
		handle: u64,
		/// Its stored versions.
		bases:  Option<GitBases>,
		/// This window's [`Request::Stage`] ran: staged, or why not.
		staged: Option<Result<(), String>>,
	},
}

impl Request {
	/// Writes the message (its tag first) into `e`.
	pub(crate) fn encode(&self, e: &mut Enc) {
		let _span = tracing::trace_span!("file_request_encode").entered();
		match self {
			Self::Open { id, path, create } => {
				e.u8(28);
				e.u64(*id);
				e.str(path);
				e.u8(u8::from(*create));
			},
			Self::Resume { id, path, handle, replica, version } => {
				e.u8(29);
				e.u64(*id);
				e.str(path);
				e.u64(*handle);
				e.u64(*replica);
				e.u64(*version);
			},
			Self::Bytes { id, path, offset, len } => {
				e.u8(30);
				e.u64(*id);
				e.str(path);
				e.u64(*offset);
				e.u64(*len);
			},
			Self::Edit { handle, base, seq, changes } => {
				e.u8(31);
				e.u64(*handle);
				e.u64(*base);
				e.u64(*seq);
				put_changes(e, changes);
			},
			Self::Save { handle, version, to, over, create_dirs } => {
				e.u8(32);
				e.u64(*handle);
				e.u64(*version);
				e.opt(to.as_deref(), Enc::str);
				e.opt(*over, Enc::u64);
				e.u8(u8::from(*create_dirs));
			},
			Self::Revert { handle } => {
				e.u8(33);
				e.u64(*handle);
			},
			Self::Reopen { handle, encoding } => {
				e.u8(34);
				e.u64(*handle);
				e.str(encoding);
			},
			Self::Close { handle } => {
				e.u8(35);
				e.u64(*handle);
			},
			Self::Stat { id, path } => {
				e.u8(36);
				e.u64(*id);
				e.str(path);
			},
			Self::DeleteNote { path } => {
				e.u8(37);
				e.str(path);
			},
			Self::Stage { handle, hunk } => {
				e.u8(38);
				e.u64(*handle);
				e.str(hunk);
			},
		}
	}

	/// Reads the message tagged `tag` (one of [`REQUEST_TAGS`]) from `d`.
	pub(crate) fn decode(tag: u8, d: &mut Dec<'_>) -> Result<Self, Malformed> {
		let _span = tracing::trace_span!("file_request_decode", kind = tag).entered();
		Ok(match tag {
			28 => Self::Open { id: d.u64()?, path: d.string()?, create: d.u8()? != 0 },
			29 => Self::Resume {
				id:      d.u64()?,
				path:    d.string()?,
				handle:  d.u64()?,
				replica: d.u64()?,
				version: d.u64()?,
			},
			30 => Self::Bytes {
				id:     d.u64()?,
				path:   d.string()?,
				offset: d.u64()?,
				len:    d.u64()?,
			},
			31 => Self::Edit {
				handle:  d.u64()?,
				base:    d.u64()?,
				seq:     d.u64()?,
				changes: get_changes(d)?,
			},
			32 => Self::Save {
				handle:      d.u64()?,
				version:     d.u64()?,
				to:          d.opt(Dec::string)?,
				over:        d.opt(Dec::u64)?,
				create_dirs: d.u8()? != 0,
			},
			33 => Self::Revert { handle: d.u64()? },
			34 => Self::Reopen { handle: d.u64()?, encoding: d.string()? },
			35 => Self::Close { handle: d.u64()? },
			36 => Self::Stat { id: d.u64()?, path: d.string()? },
			37 => Self::DeleteNote { path: d.string()? },
			38 => Self::Stage { handle: d.u64()?, hunk: d.string()? },
			_ => return Err(Malformed),
		})
	}
}

impl Reply {
	/// Writes the message (its tag first) into `e`.
	pub(crate) fn encode(&self, e: &mut Enc) {
		let _span = tracing::trace_span!("file_reply_encode").entered();
		match self {
			Self::Meta { id, handle, replica, meta, version, size } => {
				e.u8(18);
				e.u64(*id);
				e.u64(*handle);
				e.u64(*replica);
				put_meta(e, meta);
				e.u64(*version);
				e.u64(*size);
			},
			Self::Chunk { handle, offset, text, done, last } => {
				e.u8(19);
				e.u64(*handle);
				e.u64(*offset);
				e.u32(u32::try_from(text.len()).unwrap_or(u32::MAX));
				for piece in text.chunks() {
					e.0.extend_from_slice(piece.as_bytes());
				}
				e.u64(*done);
				e.u8(u8::from(*last));
			},
			Self::Bytes { id, offset, bytes, size, last } => {
				e.u8(20);
				e.u64(*id);
				e.u64(*offset);
				e.bytes(bytes);
				e.u64(*size);
				e.u8(u8::from(*last));
			},
			Self::Edited { handle, version, origin, seq, changes } => {
				e.u8(21);
				e.u64(*handle);
				e.u64(*version);
				e.u64(*origin);
				e.u64(*seq);
				put_changes(e, changes);
			},
			Self::Saved { handle, version, disk } => {
				e.u8(22);
				e.u64(*handle);
				e.u64(*version);
				put_disk(e, disk);
			},
			Self::SaveFailed { handle, failure } => {
				e.u8(23);
				e.u64(*handle);
				match failure {
					SaveFailure::Changed(disk) => {
						e.u8(0);
						put_disk(e, disk);
					},
					SaveFailure::Error(error) => {
						e.u8(1);
						put_error(e, error);
					},
				}
			},
			Self::Changed { handle, version, disk, kind } => {
				e.u8(24);
				e.u64(*handle);
				e.u64(*version);
				e.opt(disk.as_ref(), put_disk);
				e.u8(match kind {
					DiskChange::Modified => 0,
					DiskChange::Deleted => 1,
					DiskChange::Reloaded => 2,
					DiskChange::Binary => 3,
				});
			},
			Self::Stat { id, path, stat } => {
				e.u8(25);
				e.u64(*id);
				e.str(path);
				match stat {
					Ok(stat) => {
						e.u8(1);
						e.u8(match stat.kind {
							EntryKind::File => 0,
							EntryKind::Dir => 1,
							EntryKind::Other => 2,
						});
						e.u64(stat.size);
						e.u64(stat.mtime.cast_unsigned());
						e.u8(u8::from(stat.read_only));
					},
					Err(error) => {
						e.u8(0);
						put_error(e, error);
					},
				}
			},
			Self::Refused { handle, reason } => {
				e.u8(26);
				e.u64(*handle);
				e.str(reason);
			},
			Self::Failed { id, error } => {
				e.u8(27);
				e.u64(*id);
				put_error(e, error);
			},
			Self::Resumed { id, handle, version } => {
				e.u8(28);
				e.u64(*id);
				e.u64(*handle);
				e.u64(*version);
			},
			Self::Git { handle, bases, staged } => {
				e.u8(29);
				e.u64(*handle);
				e.opt(bases.as_ref(), |e, b| {
					e.opt(b.index.as_deref(), Enc::str);
					e.opt(b.head.as_deref(), Enc::str);
					e.u8(u8::from(b.stage));
				});
				match staged {
					None => e.u8(0),
					Some(Ok(())) => e.u8(1),
					Some(Err(why)) => {
						e.u8(2);
						e.str(why);
					},
				}
			},
		}
	}

	/// Reads the message tagged `tag` (one of [`REPLY_TAGS`]) from `d`.
	pub(crate) fn decode(tag: u8, d: &mut Dec<'_>) -> Result<Self, Malformed> {
		let _span = tracing::trace_span!("file_reply_decode", kind = tag).entered();
		Ok(match tag {
			18 => Self::Meta {
				id:      d.u64()?,
				handle:  d.u64()?,
				replica: d.u64()?,
				meta:    get_meta(d)?,
				version: d.u64()?,
				size:    d.u64()?,
			},
			19 => Self::Chunk {
				handle: d.u64()?,
				offset: d.u64()?,
				text:   {
					let len = usize::try_from(d.u32()?).map_err(|_| Malformed)?;
					Rope::from(std::str::from_utf8(d.take(len)?).map_err(|_| Malformed)?)
				},
				done:   d.u64()?,
				last:   d.u8()? != 0,
			},
			20 => Self::Bytes {
				id:     d.u64()?,
				offset: d.u64()?,
				bytes:  d.bytes()?,
				size:   d.u64()?,
				last:   d.u8()? != 0,
			},
			21 => Self::Edited {
				handle:  d.u64()?,
				version: d.u64()?,
				origin:  d.u64()?,
				seq:     d.u64()?,
				changes: get_changes(d)?,
			},
			22 => Self::Saved { handle: d.u64()?, version: d.u64()?, disk: get_disk(d)? },
			23 => Self::SaveFailed {
				handle:  d.u64()?,
				failure: match d.u8()? {
					0 => SaveFailure::Changed(get_disk(d)?),
					1 => SaveFailure::Error(get_error(d)?),
					_ => return Err(Malformed),
				},
			},
			24 => Self::Changed {
				handle:  d.u64()?,
				version: d.u64()?,
				disk:    d.opt(get_disk)?,
				kind:    match d.u8()? {
					0 => DiskChange::Modified,
					1 => DiskChange::Deleted,
					2 => DiskChange::Reloaded,
					3 => DiskChange::Binary,
					_ => return Err(Malformed),
				},
			},
			25 => Self::Stat {
				id:   d.u64()?,
				path: d.string()?,
				stat: match d.u8()? {
					0 => Err(get_error(d)?),
					_ => Ok(Stat {
						kind:      match d.u8()? {
							0 => EntryKind::File,
							1 => EntryKind::Dir,
							2 => EntryKind::Other,
							_ => return Err(Malformed),
						},
						size:      d.u64()?,
						mtime:     d.u64()?.cast_signed(),
						read_only: d.u8()? != 0,
					}),
				},
			},
			26 => Self::Refused { handle: d.u64()?, reason: d.string()? },
			27 => Self::Failed { id: d.u64()?, error: get_error(d)? },
			28 => Self::Resumed { id: d.u64()?, handle: d.u64()?, version: d.u64()? },
			29 => Self::Git {
				handle: d.u64()?,
				bases:  d.opt(|d| {
					Ok(GitBases {
						index: d.opt(Dec::string)?,
						head:  d.opt(Dec::string)?,
						stage: d.u8()? != 0,
					})
				})?,
				staged: match d.u8()? {
					0 => None,
					1 => Some(Ok(())),
					2 => Some(Err(d.string()?)),
					_ => return Err(Malformed),
				},
			},
			_ => return Err(Malformed),
		})
	}
}

/// A change set: its base length, then each replaced range and its text.
fn put_changes(e: &mut Enc, changes: &ChangeSet) {
	e.u64(changes.base_len() as u64);
	let edits = changes.edits();
	e.u32(u32::try_from(edits.len()).unwrap_or(u32::MAX));
	for edit in edits {
		e.u64(edit.range.start as u64);
		e.u64(edit.range.end as u64);
		e.str(&edit.text);
	}
}

/// A change set [`put_changes`] wrote; one that is not sorted, overlaps or
/// reaches past its base is malformed.
fn get_changes(d: &mut Dec<'_>) -> Result<ChangeSet, Malformed> {
	let base = offset(d.u64()?)?;
	let count = d.u32()? as usize;
	// A count the payload cannot hold is malformed before anything is
	// allocated for it (each edit takes at least 20 bytes).
	let mut edits: Vec<(Range<usize>, Arc<str>)> = Vec::with_capacity(count.min(4096));
	for _ in 0..count {
		let range = offset(d.u64()?)?..offset(d.u64()?)?;
		let len = d.u32()? as usize;
		let text = std::str::from_utf8(d.take(len)?).map_err(|_| Malformed)?;
		edits.push((range, Arc::from(text)));
	}
	ChangeSet::from_edits(base, edits).map_err(|_| Malformed)
}

/// A wire offset as a buffer offset.
fn offset(v: u64) -> Result<usize, Malformed> {
	usize::try_from(v).map_err(|_| Malformed)
}

/// A [`Disk`].
fn put_disk(e: &mut Enc, disk: &Disk) {
	e.u64(disk.mtime.cast_unsigned());
	e.u64(disk.size);
	e.u64(disk.inode);
	e.u64(disk.hash);
}

/// A [`Disk`] [`put_disk`] wrote.
fn get_disk(d: &mut Dec<'_>) -> Result<Disk, Malformed> {
	Ok(Disk { mtime: d.u64()?.cast_signed(), size: d.u64()?, inode: d.u64()?, hash: d.u64()? })
}

/// A [`Meta`]: the path, the text encoding by name, BOM, line endings and
/// final newline, then the flags and the disk.
pub(crate) fn put_meta(e: &mut Enc, meta: &Meta) {
	e.str(&meta.path);
	e.str(meta.text.encoding.name());
	e.u8(u8::from(meta.text.bom));
	e.u8(eol_code(meta.text.eol));
	e.u8(eol_code(meta.text.newline));
	e.u8(u8::from(meta.text.final_newline));
	e.u8(
		u8::from(meta.lossy)
			| u8::from(meta.read_only) << 1
			| u8::from(meta.clean) << 2
			| u8::from(meta.restored) << 3,
	);
	e.opt(meta.disk.as_ref(), put_disk);
}

/// A [`Meta`] [`put_meta`] wrote; an encoding `encoding_rs` does not know
/// is malformed.
pub(crate) fn get_meta(d: &mut Dec<'_>) -> Result<Meta, Malformed> {
	let path = d.string()?;
	let encoding = Encoding::for_label(d.string()?.as_bytes()).ok_or(Malformed)?;
	let bom = d.u8()? != 0;
	let eol = eol_of(d.u8()?)?;
	let newline = eol_of(d.u8()?)?;
	let final_newline = d.u8()? != 0;
	let flags = d.u8()?;
	Ok(Meta {
		path,
		text: TextMeta { encoding, bom, eol, newline, final_newline },
		lossy: flags & 1 != 0,
		read_only: flags & 2 != 0,
		clean: flags & 4 != 0,
		restored: flags & 8 != 0,
		disk: d.opt(get_disk)?,
	})
}

/// The wire code of line endings.
const fn eol_code(eol: Eol) -> u8 {
	match eol {
		Eol::Lf => 0,
		Eol::CrLf => 1,
		Eol::Cr => 2,
		Eol::Mixed => 3,
	}
}

/// The line endings of wire code `code`.
const fn eol_of(code: u8) -> Result<Eol, Malformed> {
	Ok(match code {
		0 => Eol::Lf,
		1 => Eol::CrLf,
		2 => Eol::Cr,
		3 => Eol::Mixed,
		_ => return Err(Malformed),
	})
}

/// An [`Error`]: a kind byte, then its size or message.
fn put_error(e: &mut Enc, error: &Error) {
	match error {
		Error::NotFound => e.u8(0),
		Error::Denied => e.u8(1),
		Error::Directory => e.u8(2),
		Error::NotFile => e.u8(3),
		Error::TooLarge(size) => {
			e.u8(4);
			e.u64(*size);
		},
		Error::Binary(size) => {
			e.u8(5);
			e.u64(*size);
		},
		Error::Io(message) => {
			e.u8(6);
			e.str(message);
		},
		Error::MissingParent => e.u8(7),
	}
}

/// An [`Error`] [`put_error`] wrote.
fn get_error(d: &mut Dec<'_>) -> Result<Error, Malformed> {
	Ok(match d.u8()? {
		0 => Error::NotFound,
		1 => Error::Denied,
		2 => Error::Directory,
		3 => Error::NotFile,
		4 => Error::TooLarge(d.u64()?),
		5 => Error::Binary(d.u64()?),
		6 => Error::Io(d.string()?),
		7 => Error::MissingParent,
		_ => return Err(Malformed),
	})
}

#[cfg(test)]
mod tests {
	use stencil_textbuf::encoding::{UTF_16LE, WINDOWS_1252};

	use super::*;
	use crate::daemon::wire::{Reply as DaemonReply, Request as DaemonRequest};

	/// A change set replacing `range` of `base` bytes with `text`.
	fn change(base: usize, range: Range<usize>, text: &str) -> ChangeSet {
		ChangeSet::replace(base, range, text)
	}

	#[test]
	fn every_file_message_round_trips_through_a_daemon_frame() {
		let disk = Disk { mtime: -5, size: 1 << 40, inode: 99, hash: u64::MAX };
		let meta = Meta {
			path:      String::from("/tmp/ünïcode path.rs"),
			text:      TextMeta {
				encoding:      UTF_16LE,
				bom:           true,
				eol:           Eol::Mixed,
				newline:       Eol::CrLf,
				final_newline: false,
			},
			lossy:     true,
			read_only: false,
			clean:     true,
			restored:  true,
			disk:      Some(disk),
		};
		let requests = [
			Request::Open { id: 1, path: String::from("~/a"), create: true },
			Request::Resume {
				id:      2,
				path:    String::from("/a"),
				handle:  3,
				replica: 4,
				version: 5,
			},
			Request::Bytes { id: 6, path: String::from("/b"), offset: 7, len: 8 },
			Request::Edit { handle: 9, base: 10, seq: 11, changes: change(20, 3..7, "✓ new") },
			Request::Save {
				handle:      12,
				version:     13,
				to:          Some(String::from("/c")),
				over:        Some(14),
				create_dirs: true,
			},
			Request::Save {
				handle:      12,
				version:     13,
				to:          None,
				over:        None,
				create_dirs: false,
			},
			Request::Revert { handle: 15 },
			Request::Reopen { handle: 16, encoding: String::from("windows-1252") },
			Request::Close { handle: 17 },
			Request::Stat { id: 18, path: String::from("/d") },
			Request::DeleteNote { path: String::from("note:0123abcd") },
			Request::Stage { handle: 19, hunk: String::from("@@ -1,1 +1,1 @@\n-a\n+b\n") },
		];
		for request in requests {
			let framed = DaemonRequest::File(request);
			assert_eq!(DaemonRequest::decode(&framed.encode()), Ok(framed));
		}
		let replies = [
			Reply::Meta {
				id:      1,
				handle:  2,
				replica: 3,
				meta:    meta.clone(),
				version: 4,
				size:    5,
			},
			Reply::Meta {
				id:      0,
				handle:  2,
				replica: 3,
				meta:    Meta {
					text: TextMeta { encoding: WINDOWS_1252, ..meta.text },
					disk: None,
					..meta
				},
				version: 4,
				size:    5,
			},
			Reply::Chunk {
				handle: 6,
				offset: 7,
				text:   Rope::from("héllo"),
				done:   8,
				last:   true,
			},
			Reply::Bytes { id: 9, offset: 10, bytes: vec![0, 255, 1], size: 11, last: false },
			Reply::Edited {
				handle:  12,
				version: 13,
				origin:  DISK,
				seq:     0,
				changes: change(3, 0..3, ""),
			},
			Reply::Saved { handle: 14, version: 15, disk },
			Reply::SaveFailed { handle: 16, failure: SaveFailure::Changed(disk) },
			Reply::SaveFailed { handle: 16, failure: SaveFailure::Error(Error::MissingParent) },
			Reply::Changed { handle: 17, version: 18, disk: None, kind: DiskChange::Deleted },
			Reply::Changed { handle: 17, version: 18, disk: None, kind: DiskChange::Binary },
			Reply::Changed {
				handle:  17,
				version: 18,
				disk:    Some(disk),
				kind:    DiskChange::Reloaded,
			},
			Reply::Stat {
				id:   19,
				path: String::from("/e"),
				stat: Ok(Stat {
					kind:      EntryKind::Dir,
					size:      20,
					mtime:     21,
					read_only: true,
				}),
			},
			Reply::Stat {
				id:   19,
				path: String::from("/e"),
				stat: Err(Error::Io(String::from("boom"))),
			},
			Reply::Refused { handle: 22, reason: String::from("view only") },
			Reply::Failed { id: 23, error: Error::Binary(24) },
			Reply::Failed { id: 23, error: Error::TooLarge(25) },
			Reply::Resumed { id: 26, handle: 27, version: 28 },
			Reply::Git { handle: 29, bases: None, staged: None },
			Reply::Git {
				handle: 30,
				bases:  Some(GitBases {
					index: Some(String::from("staged\n")),
					head:  None,
					stage: true,
				}),
				staged: Some(Ok(())),
			},
			Reply::Git {
				handle: 31,
				bases:  None,
				staged: Some(Err(String::from("hunk does not apply"))),
			},
		];
		for reply in replies {
			let framed = DaemonReply::File(reply);
			assert_eq!(DaemonReply::decode(&framed.encode()), Ok(framed));
		}
	}

	#[test]
	fn a_change_set_that_is_unsorted_or_past_its_base_is_malformed() {
		let edit = |changes: &[(u64, u64, &str)], base: u64| {
			let mut e = Enc::default();
			e.u8(31);
			e.u64(1);
			e.u64(2);
			e.u64(3);
			e.u64(base);
			e.u32(changes.len() as u32);
			for &(start, end, text) in changes {
				e.u64(start);
				e.u64(end);
				e.str(text);
			}
			DaemonRequest::decode(&e.0)
		};
		assert!(edit(&[(0, 1, "x"), (3, 4, "y")], 10).is_ok());
		assert!(edit(&[(3, 4, "y"), (0, 1, "x")], 10).is_err());
		assert!(edit(&[(0, 11, "x")], 10).is_err());
		assert!(edit(&[(4, 2, "x")], 10).is_err());
	}
}
