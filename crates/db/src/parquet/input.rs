//! The open Parquet file, read by position.
//!
//! `parquet`'s own reader for [`File`] clones the handle and seeks it, so
//! readers on several threads (a sort decodes its key columns in parallel)
//! would move each other's offset. [`Input`] reads at explicit offsets
//! (`pread`, `ReadFile` with an offset) through one shared handle instead.

use std::{
	fs::File,
	io::{self, BufReader, Read},
	path::Path,
	sync::Arc,
};

use parquet::{
	errors::Result,
	file::reader::{ChunkReader, Length},
};

/// A file every reader of one table shares.
#[derive(Clone, Debug)]
pub struct Input {
	file: Arc<File>,
	/// The length when opened (the footer was read from its end).
	len:  u64,
}

impl Input {
	/// Opens `path` for reading.
	pub fn open(path: &Path) -> io::Result<Self> {
		let file = File::open(path)?;
		let len = file.metadata()?.len();
		Ok(Self { file: Arc::new(file), len })
	}
}

impl Length for Input {
	fn len(&self) -> u64 {
		self.len
	}
}

impl ChunkReader for Input {
	type T = BufReader<At>;

	fn get_read(&self, start: u64) -> Result<Self::T> {
		Ok(BufReader::new(At { file: Arc::clone(&self.file), pos: start }))
	}

	fn get_bytes(&self, start: u64, length: usize) -> Result<bytes::Bytes> {
		let mut buf = vec![0; length];
		read_exact_at(&self.file, &mut buf, start)?;
		Ok(buf.into())
	}
}

/// A [`Read`] from `pos` on, for page headers (`parquet` buffers it).
#[derive(Debug)]
pub struct At {
	file: Arc<File>,
	pos:  u64,
}

impl Read for At {
	fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
		let n = read_at(&self.file, buf, self.pos)?;
		self.pos += n as u64;
		Ok(n)
	}
}

fn read_exact_at(file: &File, mut buf: &mut [u8], mut pos: u64) -> io::Result<()> {
	while !buf.is_empty() {
		match read_at(file, buf, pos) {
			Ok(0) => {
				return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the file ended early"));
			},
			Ok(n) => {
				buf = &mut buf[n..];
				pos += n as u64;
			},
			Err(e) if e.kind() == io::ErrorKind::Interrupted => {},
			Err(e) => return Err(e),
		}
	}
	Ok(())
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], pos: u64) -> io::Result<usize> {
	std::os::unix::fs::FileExt::read_at(file, buf, pos)
}

#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], pos: u64) -> io::Result<usize> {
	std::os::windows::fs::FileExt::seek_read(file, buf, pos)
}
