//! Binary patches: applies an [HDiffPatch](https://github.com/sisong/HDiffPatch)
//! single-stream patch, the bytes `hdiffz -SD` writes (format `HDIFFSF20`),
//! compressed with zstd (`-c-zstd-…`) or not at all.
//!
//! The patch core is `HDiffPatch` v5.1.3's C (MIT, `vendor/HDiffPatch`), built
//! single-threaded with its zstd decompress plugin over zstd-sys. [`apply`]
//! streams: the patch is read once in order, the old data where the patch
//! points, and the new data is written in order, so neither side is held in
//! memory (the core takes the patch's step memory plus up to 8 MiB of cache).
//!
//! The patch carries no checksum of its own: callers check the patch, the old
//! data and the result against digests they trust.

use std::{
	any::Any,
	ffi::{c_int, c_void},
	io::{self, Read, Seek, SeekFrom, Write},
	panic::{self, AssertUnwindSafe},
	slice,
};

// The C core calls libzstd; nothing in Rust does, so name the crate that links
// it.
use zstd_sys as _;

/// Why a patch did not apply.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// Reading the old data or the patch, or writing the new data, failed.
	#[error("patch I/O failed: {0}")]
	Io(#[from] io::Error),
	/// The patch is damaged, not a single-stream patch, or made for other old
	/// data.
	#[error("the patch is damaged or does not fit the old data")]
	Corrupt,
	/// The patch is compressed with something other than zstd.
	#[error("the patch is compressed with an unsupported method")]
	Unsupported,
	/// The patch's working memory could not be allocated.
	#[error("not enough memory to apply the patch")]
	NoMemory,
}

/// Applies the single-stream patch `patch` to `old`, writing the new data to
/// `new`; its size in bytes.
///
/// Both inputs are read from their start to their end (an input that is a
/// part of something larger needs a reader limited to that part). `new` gets
/// the bytes in order; on an error it holds a part of them.
///
/// # Errors
/// [`Error::Io`] when a stream fails, else what is wrong with the patch.
pub fn apply<O, P, W>(old: &mut O, patch: &mut P, new: &mut W) -> Result<u64, Error>
where
	O: Read + Seek,
	P: Read + Seek,
	W: Write,
{
	let mut old = Source::new(old)?;
	let mut patch = Source::new(patch)?;
	let mut sink = Sink { inner: new, written: 0, error: None, panic: None };
	let old_input = Input { ctx: (&raw mut old).cast(), size: old.size, read: Source::<O>::read };
	let patch_input =
		Input { ctx: (&raw mut patch).cast(), size: patch.size, read: Source::<P>::read };
	let output = Output { ctx: (&raw mut sink).cast(), write: Sink::<W>::write };
	let mut new_size = 0u64;
	// SAFETY: the three descriptors point at live locals of matching types
	// for the call's duration, the callbacks are the ones made for those types,
	// and `new_size` is a valid out pointer. The core calls back only on this
	// thread, during the call.
	let status = unsafe { stencil_hpatch_apply(&old_input, &patch_input, &output, &mut new_size) };
	if let Some(payload) = old.panic.or(patch.panic).or(sink.panic) {
		panic::resume_unwind(payload);
	}
	if let Some(error) = old.error.or(patch.error).or(sink.error) {
		return Err(Error::Io(error));
	}
	match status {
		0 if sink.written == new_size => {},
		0 | 1 => return Err(Error::Corrupt),
		2 => return Err(Error::Unsupported),
		_ => return Err(Error::NoMemory),
	}
	sink.inner.flush()?;
	Ok(new_size)
}

/// `stencil_hpatch_input` in `src/glue.c`.
#[repr(C)]
struct Input {
	ctx:  *mut c_void,
	size: u64,
	read: unsafe extern "C" fn(*mut c_void, u64, *mut u8, usize) -> c_int,
}

/// `stencil_hpatch_output` in `src/glue.c`.
#[repr(C)]
struct Output {
	ctx:   *mut c_void,
	write: unsafe extern "C" fn(*mut c_void, u64, *const u8, usize) -> c_int,
}

unsafe extern "C" {
	fn stencil_hpatch_apply(
		old: *const Input,
		diff: *const Input,
		out: *const Output,
		new_size: *mut u64,
	) -> c_int;
}

/// A seekable input the core reads at positions it chooses.
struct Source<'a, R> {
	inner: &'a mut R,
	size:  u64,
	/// Where `inner` stands, when known.
	pos:   Option<u64>,
	error: Option<io::Error>,
	panic: Option<Box<dyn Any + Send>>,
}

impl<'a, R: Read + Seek> Source<'a, R> {
	fn new(inner: &'a mut R) -> io::Result<Self> {
		let size = inner.seek(SeekFrom::End(0))?;
		Ok(Self { inner, size, pos: Some(size), error: None, panic: None })
	}

	fn read_at(&mut self, pos: u64, buf: &mut [u8]) -> io::Result<()> {
		if self.pos != Some(pos) {
			self.pos = None;
			self.inner.seek(SeekFrom::Start(pos))?;
		}
		self.inner.read_exact(buf)?;
		self.pos = Some(pos + buf.len() as u64);
		Ok(())
	}

	/// The core's read callback.
	unsafe extern "C" fn read(ctx: *mut c_void, pos: u64, out: *mut u8, len: usize) -> c_int {
		// SAFETY: `ctx` is the `Source<R>` `apply` passed, alive and not
		// otherwise borrowed while the core runs.
		let this = unsafe { &mut *ctx.cast::<Self>() };
		if len == 0 {
			return 1;
		}
		// SAFETY: the core passes a writable buffer of `len` bytes.
		let buf = unsafe { slice::from_raw_parts_mut(out, len) };
		match panic::catch_unwind(AssertUnwindSafe(|| this.read_at(pos, buf))) {
			Ok(Ok(())) => 1,
			Ok(Err(error)) => {
				this.error.get_or_insert(error);
				0
			},
			Err(payload) => {
				this.panic = Some(payload);
				0
			},
		}
	}
}

/// The output, taking the new data in order.
struct Sink<'a, W> {
	inner:   &'a mut W,
	written: u64,
	error:   Option<io::Error>,
	panic:   Option<Box<dyn Any + Send>>,
}

impl<W: Write> Sink<'_, W> {
	/// The core's write callback.
	unsafe extern "C" fn write(ctx: *mut c_void, pos: u64, data: *const u8, len: usize) -> c_int {
		// SAFETY: `ctx` is the `Sink<W>` `apply` passed, alive and not
		// otherwise borrowed while the core runs.
		let this = unsafe { &mut *ctx.cast::<Self>() };
		if pos != this.written {
			return 0;
		}
		if len == 0 {
			return 1;
		}
		// SAFETY: the core passes `len` readable bytes.
		let data = unsafe { slice::from_raw_parts(data, len) };
		match panic::catch_unwind(AssertUnwindSafe(|| this.inner.write_all(data))) {
			Ok(Ok(())) => {
				this.written += len as u64;
				1
			},
			Ok(Err(error)) => {
				this.error.get_or_insert(error);
				0
			},
			Err(payload) => {
				this.panic = Some(payload);
				0
			},
		}
	}
}

#[cfg(test)]
mod tests {
	use std::io::Cursor;

	use super::*;

	/// `old.bin` → `new.bin` by `hdiffz -m-6 -SD -c-zstd-21-24` (v5.1.3).
	const OLD: &[u8] = include_bytes!("../tests/fixtures/old.bin");
	const NEW: &[u8] = include_bytes!("../tests/fixtures/new.bin");
	const PATCH: &[u8] = include_bytes!("../tests/fixtures/old-new.hdiff");
	/// The empty file → `new.bin`, same flags.
	const FROM_EMPTY: &[u8] = include_bytes!("../tests/fixtures/empty-new.hdiff");

	fn run(old: &[u8], patch: &[u8]) -> Result<Vec<u8>, Error> {
		let mut new = Vec::new();
		let size = apply(&mut Cursor::new(old), &mut Cursor::new(patch), &mut new)?;
		assert_eq!(size, new.len() as u64);
		Ok(new)
	}

	#[test]
	fn applies_an_hdiffz_patch() {
		assert_eq!(run(OLD, PATCH).expect("apply"), NEW);
		assert_eq!(run(&[], FROM_EMPTY).expect("apply"), NEW);
	}

	#[test]
	fn refuses_other_old_data_and_damaged_patches() {
		let mut other = OLD.to_vec();
		other.pop();
		assert!(matches!(run(&other, PATCH), Err(Error::Corrupt)));
		assert!(matches!(run(OLD, &PATCH[..PATCH.len() - 9]), Err(Error::Corrupt)));
		assert!(matches!(run(OLD, b"not a patch"), Err(Error::Corrupt)));
	}

	#[test]
	fn passes_on_stream_errors() {
		struct Broken;
		impl Write for Broken {
			fn write(&mut self, _: &[u8]) -> io::Result<usize> {
				Err(io::Error::other("disk full"))
			}

			fn flush(&mut self) -> io::Result<()> {
				Ok(())
			}
		}
		let result = apply(&mut Cursor::new(OLD), &mut Cursor::new(PATCH), &mut Broken);
		assert!(matches!(result, Err(Error::Io(e)) if e.to_string() == "disk full"));
	}
}
