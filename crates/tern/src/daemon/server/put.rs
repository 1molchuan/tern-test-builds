//! Files written onto the daemon's host ([`Request::Put`]): Send to cloud's
//! bundle, manifest and credentials, and the files a window attaches from
//! its own machine ([`wire::ATTACHMENTS`]). One thread takes every client's
//! chunks in order (so a file's pieces land as sent) and keeps disk I/O
//! off the loop; each chunk is answered through its client's writer as a
//! listing's batches are.

#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt as _;
use std::{
	fs::{self, OpenOptions},
	io::{self, Write as _},
	path::{Path, PathBuf},
	thread,
};

use bytes::Bytes;
use crossbeam_channel::Sender;

use super::{Daemon, Reply, expand_home};
use crate::daemon::wire;

/// One chunk for the writer thread.
pub(super) struct PutJob {
	/// The client's writer.
	tx:     Sender<Bytes>,
	/// The request to answer.
	id:     u64,
	/// The file, home expanded.
	target: PathBuf,
	/// Where the chunk goes.
	offset: u64,
	/// The chunk.
	bytes:  Bytes,
	/// The file is complete: move it into place.
	done:   bool,
}

impl Daemon {
	/// Queues a chunk of `path` for the writer thread, starting it on the
	/// first; the thread answers client `from`.
	pub(super) fn put(
		&mut self,
		from: u64,
		id: u64,
		path: &str,
		offset: u64,
		bytes: Bytes,
		done: bool,
	) {
		let Some(client) = self.clients.get(&from) else {
			return;
		};
		let tx = client.tx.clone();
		let job = PutJob { tx, id, target: expand_home(path), offset, bytes, done };
		if self.puts.is_none() {
			let (jobs, rx) = crossbeam_channel::unbounded::<PutJob>();
			match thread::Builder::new()
				.name("tern-daemon-put".into())
				.spawn(move || {
					while let Ok(job) = rx.recv() {
						job.run();
					}
				}) {
				Ok(_) => self.puts = Some(jobs),
				Err(error) => {
					tracing::error!(id, error = %error, "cannot start daemon put thread");
					answer(&job.tx, Reply::Error { id, error: error.to_string() });
					return;
				},
			}
		}
		if let Some(puts) = &self.puts
			&& puts.send(job).is_err()
		{
			// The thread is gone; the next put starts another.
			self.puts = None;
			let error = String::from("the daemon's put thread stopped");
			answer(&self.clients[&from].tx, Reply::Error { id, error });
		}
	}
}

impl PutJob {
	/// Writes the chunk and answers.
	fn run(self) {
		let reply = match self.write() {
			Ok(()) => Reply::Put { id: self.id },
			Err(error) => Reply::Error { id: self.id, error: error.to_string() },
		};
		answer(&self.tx, reply);
	}

	/// Appends the chunk to `<target>.part`, started afresh at offset 0,
	/// and with `done` moves the part into place.
	fn write(&self) -> io::Result<()> {
		let mut part = self.target.clone().into_os_string();
		part.push(".part");
		let part = PathBuf::from(part);
		let mut file = if self.offset == 0 {
			attachments(&self.target);
			if let Some(parent) = self.target.parent()
				&& !parent.as_os_str().is_empty()
			{
				fs::create_dir_all(parent)?;
			}
			let mut options = OpenOptions::new();
			options.write(true).create(true).truncate(true);
			#[cfg(unix)]
			std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
			options.open(&part)?
		} else {
			let file = OpenOptions::new().append(true).open(&part)?;
			let have = file.metadata()?.len();
			if have != self.offset {
				return Err(io::Error::other(format!(
					"out of order: have {have} bytes, got offset {}",
					self.offset
				)));
			}
			file
		};
		file.write_all(&self.bytes)?;
		if self.done {
			file.sync_all()?;
			drop(file);
			fs::rename(&part, &self.target)?;
		}
		Ok(())
	}
}

/// Before an attachment's first chunk (`target` in a folder of
/// [`wire::ATTACHMENTS`]): makes that folder, private to the user, and
/// removes the attachments over a week old, as pasted images are.
fn attachments(target: &Path) {
	let dir = expand_home(wire::ATTACHMENTS);
	if target.parent().and_then(Path::parent) != Some(dir.as_path()) {
		return;
	}
	let mut builder = fs::DirBuilder::new();
	builder.recursive(true);
	#[cfg(unix)]
	builder.mode(0o700);
	match builder.create(&dir) {
		Ok(()) => super::paste::prune(&dir),
		Err(error) => tracing::warn!(%error, "cannot make the attachments folder"),
	}
}

/// Sends `reply` to a client's writer.
fn answer(tx: &Sender<Bytes>, reply: Reply) {
	super::queue(tx, &reply);
}
