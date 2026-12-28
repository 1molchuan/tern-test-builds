//! Files moved between this machine and a remote host.
//!
//! [`upload`] copies this machine's files and folders into a folder there,
//! [`download`] a host's files and folders into this machine's Downloads
//! folder ([`downloads_dir`]).
//!
//! The Files pane starts them (a drop from Finder or Explorer onto a remote
//! tree, the Upload Files… and Download rows, their palette commands), and
//! so does `tern upload` / `tern download` in a pane of the host, relayed
//! to this window (`crate::daemon::open::Transfer`), whose command hears
//! where the files went ([`Reply::Transferred`]) or why not.
//!
//! Neither overwrites anything: each file or folder picked takes a free
//! name where it lands, `name (1).ext` (as browsers name downloads), and
//! folders come over whole, hidden files too. Uploads run on a worker
//! thread over the host's daemon ([`Client::upload`]), keeping each file's
//! permission bits on daemons from
//! [`TRANSFER_LEVEL`](crate::daemon::wire::TRANSFER_LEVEL) (an older one
//! makes them the user's alone); a folder with no files arrives as nothing,
//! the daemon writing files only. Downloads list folders on a worker, then
//! stream each file from the host's file hub to its place one at a time
//! (`super::file::fetch_download`). An info toast follows the bytes, an
//! error toast names the file that failed and why, and a finished download
//! offers to show itself in Finder (the file manager).
//!
//! [`open_copy`] is a one-file download for a remote file's Open in Default
//! App: it lands in a folder of the host's in Tern's cache folder, mirroring
//! its path there ([`mirror`]) and replacing the copy opened before, and the
//! system opens it once complete. Nothing goes back to the host.

use std::{
	collections::{BTreeMap, HashMap, VecDeque},
	fs,
	io::{self, Write as _},
	path::{Component, Path, PathBuf},
	time::{Duration, Instant},
};

use bytes::Bytes;
use flume::{Receiver, Sender};
use stencil_i18n::tr;
use stencil_kit::ToastLevel;
use tempfile::NamedTempFile;

use super::{Tern, upload};
use crate::{
	daemon::{
		client::Client,
		open::{Remote, Replier, Reply},
	},
	files::wire::{EntryKind, Error},
	session::{file::FileRef, hosts::HostId},
};

/// How deep a transferred folder goes (a symlink loop stops here).
const MAX_DEPTH: usize = 64;
/// The most files one transfer takes.
const MAX_FILES: usize = 100_000;
/// How often progress shows, at most (ms).
const PROGRESS_MS: f64 = 100.0;
/// The largest file [`open_copy`] brings here to open (decimal, as sizes
/// show).
const OPEN_LIMIT: u64 = 2_000_000_000;

/// The window's transfers (on [`Tern::transfers`]).
pub struct Transfers {
	/// The workers' side.
	tx:                  Sender<News>,
	/// The window's side.
	rx:                  Receiver<News>,
	/// The last job id given out.
	last:                u64,
	/// The jobs under way, by id.
	jobs:                HashMap<u64, Job>,
	pub(super) activity: VecDeque<Activity>,
}

impl Default for Transfers {
	fn default() -> Self {
		let (tx, rx) = flume::unbounded();
		Self { tx, rx, last: 0, jobs: HashMap::new(), activity: VecDeque::new() }
	}
}

/// One user-initiated batch, kept across closing and reopening Files.
pub(super) struct Activity {
	pub id:          u64,
	pub host:        HostId,
	pub upload:      bool,
	pub name:        String,
	pub source:      Option<PathBuf>,
	pub destination: PathBuf,
	pub progress:    String,
	pub result:      Option<Result<(), String>>,
}

fn common_parent<'a>(mut paths: impl Iterator<Item = &'a Path>) -> Option<PathBuf> {
	let parent = paths.next()?.parent()?;
	paths
		.all(|p| p.parent() == Some(parent))
		.then(|| parent.to_owned())
}

fn track(
	app: &mut Tern,
	id: u64,
	host: HostId,
	upload: bool,
	names: &[String],
	source: Option<PathBuf>,
	destination: PathBuf,
) {
	let name = match names {
		[first, rest @ ..] if !rest.is_empty() => {
			tr!("files_carly.explorer.batch_name", name = first.as_str(), count = names.len())
		},
		_ => what(names),
	};
	let activity = &mut app.desktop.transfers.activity;
	activity.push_front(Activity {
		id,
		host,
		upload,
		name,
		source,
		destination,
		progress: String::new(),
		result: None,
	});
	super::explorer::transfers::sync_activity(app);
}

fn progress(app: &mut Tern, id: u64, text: String) {
	if let Some(row) = app
		.desktop
		.transfers
		.activity
		.iter_mut()
		.find(|row| row.id == id)
	{
		row.progress = text;
		super::explorer::transfers::sync_activity(app);
	}
}

fn ended(app: &mut Tern, id: u64, result: Result<(), String>) {
	let history = &mut app.desktop.transfers.activity;
	let Some(row) = history.iter_mut().find(|row| row.id == id) else {
		return;
	};
	row.result = Some(result);
	let mut completed = 0;
	history.retain(|row| {
		if row.result.is_none() {
			return true;
		}
		completed += 1;
		completed <= 50
	});
	super::explorer::transfers::sync_activity(app);
}

/// A transfer under way.
struct Job {
	/// Document time when the batch started.
	started: f64,
	/// What goes where ("notes.pdf to box", "3 items from box").
	label:   String,
	/// The host's name, as toasts say it.
	host:    String,
	/// The `tern upload` / `tern download` waiting on it.
	reply:   Option<Replier>,
	/// A download's files, once listed.
	fetch:   Option<Fetch>,
}

/// A download's files on their way here.
struct Fetch {
	/// The host they come from.
	host:            HostId,
	/// The files still to fetch: where they are there, where they go.
	queue:           VecDeque<(String, PathBuf)>,
	/// The file streaming now.
	current:         Option<Current>,
	/// Files in all.
	files:           usize,
	/// Bytes in already completed files.
	completed_bytes: u64,
	/// Files done.
	done:            usize,
	/// The picked files and folders, as they are called here.
	tops:            Vec<PathBuf>,
	/// When progress last showed (the document clock, ms).
	shown_at:        f64,
	/// A copy to open ([`open_copy`]): it replaces the one before, and
	/// opens in the default app once here.
	open:            bool,
}

/// The file a download streams now.
struct Current {
	source:    FileRef,
	path:      PathBuf,
	size:      Option<u64>,
	/// First offset not requested, and first offset not yet on disk.
	requested: u64,
	written:   u64,
	/// Each ticket accepts contiguous pieces within its own range.
	reads:     HashMap<u64, std::ops::Range<u64>>,
	ready:     BTreeMap<u64, Bytes>,
	output:    Option<NamedTempFile>,
	writing:   bool,
}

// Two hub windows can be in flight per host. Allow one more on disk,
// bounding queued bytes even when the destination is a slow volume.
const WINDOW: u64 = crate::files::client::READ_WINDOW;

impl Current {
	fn new(host: HostId, from: String, to: PathBuf) -> Self {
		Self {
			source:    FileRef { host, path: PathBuf::from(from) },
			path:      to,
			size:      None,
			requested: 0,
			written:   0,
			reads:     HashMap::new(),
			ready:     BTreeMap::new(),
			output:    None,
			writing:   false,
		}
	}

	fn fill(&mut self, files: &mut super::file::Files, job: u64) {
		let limit = self
			.size
			.unwrap_or(WINDOW)
			.min(self.written.saturating_add(3 * WINDOW));
		while self.requested < limit {
			let end = self
				.requested
				.saturating_add(WINDOW)
				.min(self.size.unwrap_or(WINDOW));
			if end > limit {
				break;
			}
			let range = self.requested..end;
			let ticket = super::file::fetch_download(files, job, &self.source, range.clone());
			self.reads.insert(ticket, range);
			self.requested = end;
		}
	}

	fn accept(&mut self, ticket: u64, offset: u64, bytes: Bytes, size: u64, last: bool) -> bool {
		let Some(range) = self.reads.get_mut(&ticket) else {
			return false;
		};
		let Some(end) = offset.checked_add(bytes.len() as u64) else {
			return false;
		};
		let stop = range.end.min(size);
		if offset != range.start
			|| end > stop
			|| last != (end == stop)
			|| (bytes.is_empty() && size != 0)
			|| self.size.is_some_and(|old| old != size)
		{
			return false;
		}
		self.size = Some(size);
		range.start = end;
		if last {
			self.reads.remove(&ticket);
		}
		self.ready.insert(offset, bytes);
		true
	}
}

/// A worker's report.
enum News {
	/// Upload `job` sent `sent` of `total` bytes.
	Sent {
		host:  HostId,
		/// The job.
		job:   u64,
		/// Bytes sent so far.
		sent:  u64,
		/// Bytes of every file.
		total: u64,
	},
	/// Upload `job` put everything in place: the picked files and folders,
	/// as they are called on the host.
	Uploaded {
		/// Destination host and directory.
		host:  HostId,
		into:  String,
		/// The job.
		job:   u64,
		/// Their absolute paths there.
		paths: Vec<String>,
	},
	/// Download `job`'s files and folders, listed.
	Listed {
		/// Local destination selected by a drop or the Downloads folder.
		into: PathBuf,
		/// The job.
		job:  u64,
		/// The picked ones, each with what is inside.
		tops: Vec<Top>,
	},
	/// A contiguous batch reached disk. The final batch publishes the file.
	Written { job: u64, end: u64, output: Option<NamedTempFile> },
	/// The job failed.
	Failed {
		/// The job.
		job:     u64,
		/// The file or folder it failed on, and why.
		failure: Failure,
	},
}

/// A file or folder of a transfer that did not get there, and why.
#[derive(Debug)]
struct Failure {
	/// Its name.
	name:  String,
	/// Why.
	error: String,
}

impl Failure {
	/// `error` about the file named `name`.
	fn new(name: &str, error: impl ToString) -> Self {
		Self { name: name.to_owned(), error: error.to_string() }
	}
}

/// A file or folder picked for a download, and what is inside.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Top {
	/// Its name, as the copy starts out.
	name:   String,
	/// Its absolute path on the host.
	path:   String,
	/// A folder.
	dir:    bool,
	/// A folder's files and folders, breadth-first: `/`-separated paths
	/// below it, their absolute paths on the host, whether a folder.
	inside: Vec<(String, String, bool)>,
}

/// One thing a download does here.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
	/// Make this folder.
	Dir(PathBuf),
	/// Fetch the host's file at `from` into `to`.
	File {
		/// Its absolute path on the host.
		from: String,
		/// Where it goes.
		to:   PathBuf,
	},
}

/// A new job's id, with `label`, host name `host`, the command waiting
/// and, for a download, its files.
fn add(
	app: &mut Tern,
	label: String,
	host: String,
	reply: Option<Replier>,
	fetch: Option<Fetch>,
) -> u64 {
	let t = &mut app.desktop.transfers;
	t.last += 1;
	t.jobs
		.insert(t.last, Job { started: app.ui.now, label, host, reply, fetch });
	t.last
}

/// Tells `reply`, when a command waits, that the transfer failed: `error`.
fn refuse(reply: Option<Replier>, error: &str) {
	if let Some(mut reply) = reply {
		reply.send(&Reply::Failed { error: error.to_owned() });
	}
}

/// "notes.pdf" for one name, "3 items" for several.
fn what(names: &[String]) -> String {
	match names {
		[one] => one.clone(),
		many => tr!("files_carly.explorer.items_count", total = many.len()),
	}
}

/// Asks this machine's user for files and folders to upload into folder
/// `dir` (absolute) on host `host`; a cancel tells `reply` so.
pub fn pick_upload(app: &mut Tern, host: HostId, dir: String, reply: Option<Replier>) {
	let to = upload::host_name(app, host);
	let dialog = stencil_window::system::OpenDialog {
		title: Some(tr!("stage.transfer.upload_to", to = AsRef::<str>::as_ref(&to))),
		message: Some(tr!(
			"stage.transfer.pick_files_and_folders_to_upload_into",
			dir = AsRef::<str>::as_ref(&dir),
			to = AsRef::<str>::as_ref(&to),
		)),
		button: Some(tr!("stage.transfer.upload").into_owned()),
		pick: stencil_window::system::Pick::Both,
		multiple: true,
		..stencil_window::system::OpenDialog::default()
	};
	app.system
		.open_dialog_then(dialog, move |app: &mut Tern, result| match result {
			stencil_window::system::DialogResult::Open { files, .. } if !files.is_empty() => {
				upload(app, host, files, dir, reply);
			},
			_ => refuse(reply, &tr!("stage.transfer.no_files_were_picked")),
		});
}

/// Uploads `files` (files and folders on this machine) into folder `into`
/// (absolute) on host `host`, each under a name free there, on a worker
/// thread; `reply` hears where they went.
pub fn upload(
	app: &mut Tern,
	host: HostId,
	files: Vec<PathBuf>,
	into: String,
	reply: Option<Replier>,
) {
	if files.is_empty() {
		refuse(reply, &tr!("stage.transfer.no_files_to_upload"));
		return;
	}
	let name = upload::host_name(app, host);
	let client = match upload::client(app, host, "upload") {
		Ok(client) => client,
		Err(why) => {
			let what =
				tr!("stage.transfer.couldn_t_upload_files_to", name = AsRef::<str>::as_ref(&name),);
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &what, &why);
			refuse(reply, &why);
			return;
		},
	};
	let names: Vec<String> = files.iter().map(|p| upload::name_of(p)).collect();
	let label = tr!(
		"stage.transfer.to",
		what_names = stencil_i18n::Arg::display(&(what(&names))),
		name = AsRef::<str>::as_ref(&name),
	);
	if !super::explorer::transfers::showing(app, host) {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&tr!("stage.transfer.uploading", label = AsRef::<str>::as_ref(&label),),
			"",
		);
	}
	let job = add(app, label, name, reply, None);
	let source = common_parent(files.iter().map(PathBuf::as_path));
	track(app, job, host, true, &names, source, PathBuf::from(&into));
	let tx = app.desktop.transfers.tx.clone();
	let wake = app.service_wake(super::services::Capability::Upload);
	let spawned =
		stencil_thread::Builder::new("tern-transfer", stencil_thread::Qos::User).spawn(move || {
			let tell = |news: News| {
				let _ = tx.send(news);
				wake.wake();
			};
			let mut last = Instant::now();
			let sent = send(&client, &files, &into, &mut |sent, total| {
				// Progress at most every 100 ms, and the last.
				if sent == total || last.elapsed() >= Duration::from_millis(100) {
					last = Instant::now();
					tell(News::Sent { job, host, sent, total });
				}
			});
			tell(match sent {
				Ok(paths) => News::Uploaded { job, host, into, paths },
				Err(failure) => News::Failed { job, failure },
			});
		});
	if let Err(error) = spawned {
		tracing::warn!(%error, "cannot start the transfer worker");
		failed(app, job, Failure::new(&tr!("stage.transfer.file_upload"), error));
	}
}

/// Ask once per interactive download, before listing or writing any files.
pub(super) fn pick_download(
	app: &mut Tern,
	host: HostId,
	files: Vec<Remote>,
	directory: Option<PathBuf>,
) {
	if !files.is_empty() {
		choose_download(app, directory.unwrap_or_else(downloads_dir), move |app, into| {
			download_into(app, host, files, into, None);
		});
	}
}

pub(super) fn choose_download(
	app: &mut Tern,
	directory: PathBuf,
	picked: impl FnOnce(&mut Tern, PathBuf) + 'static,
) {
	use stencil_window::system::{DialogResult, OpenDialog, Pick};
	let dialog = OpenDialog {
		title: Some(tr!("files_carly.explorer.choose_download").into_owned()),
		button: Some(tr!("files_carly.files_menu.download").into_owned()),
		directory: Some(directory),
		pick: Pick::Directories,
		..OpenDialog::default()
	};
	app.system
		.open_dialog_then(dialog, move |app: &mut Tern, result| {
			if let DialogResult::Open { files: destinations, .. } = result
				&& let Some(into) = destinations.into_iter().next()
			{
				picked(app, into);
			}
		});
}

/// Downloads files (files and folders on host `host`) into this
/// machine's Downloads folder, each under a name free there; `reply` hears
/// where they went.
pub fn download(app: &mut Tern, host: HostId, files: Vec<Remote>, reply: Option<Replier>) {
	download_into(app, host, files, downloads_dir(), reply);
}

/// Download to the local directory that received a drop.
pub(super) fn download_into(
	app: &mut Tern,
	host: HostId,
	files: Vec<Remote>,
	into: PathBuf,
	reply: Option<Replier>,
) {
	if files.is_empty() {
		refuse(reply, &tr!("stage.transfer.no_files_to_download"));
		return;
	}
	let name = upload::host_name(app, host);
	let Some(client) = app.session.files_client(host) else {
		let why = tr!("stage.transfer.isn_t_connected", name = AsRef::<str>::as_ref(&name));
		let what =
			tr!("stage.transfer.couldn_t_download_files_from", name = AsRef::<str>::as_ref(&name),);
		stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &what, &why);
		refuse(reply, &why);
		return;
	};
	let names: Vec<String> = files.iter().map(|f| remote_name(&f.path)).collect();
	let label = tr!(
		"stage.transfer.from",
		what_names = stencil_i18n::Arg::display(&(what(&names))),
		name = AsRef::<str>::as_ref(&name),
	);
	if !super::explorer::transfers::showing(app, host) {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&tr!("stage.transfer.downloading", label = AsRef::<str>::as_ref(&label),),
			"",
		);
	}
	let fetch = Fetch {
		host,
		queue: VecDeque::new(),
		current: None,
		files: 0,
		completed_bytes: 0,
		done: 0,
		tops: Vec::new(),
		shown_at: 0.0,
		open: false,
	};
	let job = add(app, label, name, reply, Some(fetch));
	let source = common_parent(files.iter().map(|file| Path::new(&file.path)));
	track(app, job, host, false, &names, source, into.clone());
	let tx = app.desktop.transfers.tx.clone();
	let wake = app.service_wake(super::services::Capability::Upload);
	let spawned =
		stencil_thread::Builder::new("tern-transfer", stencil_thread::Qos::User).spawn(move || {
			let news = match list(&client, &files) {
				Ok(tops) => News::Listed { job, tops, into },
				Err(failure) => News::Failed { job, failure },
			};
			let _ = tx.send(news);
			wake.wake();
		});
	if let Err(error) = spawned {
		tracing::warn!(%error, "cannot start the transfer worker");
		failed(app, job, Failure::new(&tr!("stage.transfer.file_upload"), error));
	}
}

/// Opens host `file.host`'s file `file` in this machine's default app.
///
/// A copy is downloaded (with progress) into its host's folder in Tern's
/// cache folder ([`copy_path`]) over the copy before, then opened; a toast
/// says it is a copy whose changes stay here. Anything but a file, and
/// files over [`OPEN_LIMIT`], are refused with an error toast.
pub fn open_copy(app: &mut Tern, file: &FileRef) {
	let host = upload::host_name(app, file.host);
	let from = file.path.to_string_lossy().into_owned();
	let name = remote_name(&from);
	let to = copy_path(app, file.host, &from);
	let busy = |j: &Job| {
		j.fetch
			.as_ref()
			.is_some_and(|f| f.open && to.as_ref().is_some_and(|to| f.tops.contains(to)))
	};
	if app.desktop.transfers.jobs.values().any(busy) {
		// Under way: it opens once here.
		return;
	}
	let fetch = Fetch {
		host:            file.host,
		queue:           VecDeque::new(),
		current:         None,
		files:           1,
		completed_bytes: 0,
		done:            0,
		tops:            to.iter().cloned().collect(),
		shown_at:        0.0,
		open:            true,
	};
	let job = add(
		app,
		tr!(
			"stage.transfer.from_2",
			name = AsRef::<str>::as_ref(&name),
			host = AsRef::<str>::as_ref(&host),
		),
		host,
		None,
		Some(fetch),
	);
	let Some(to) = to else {
		failed(app, job, Failure::new(&name, tr!("stage.transfer.cache_missing")));
		return;
	};
	super::file::stat(app, file, move |app, stat| {
		let human = stencil_editor::file::human_size;
		let error = match stat {
			Ok(stat) if stat.kind == EntryKind::File && stat.size <= OPEN_LIMIT => {
				let made = to.parent().map_or(Ok(()), fs::create_dir_all);
				if let Err(error) = made {
					failed(app, job, Failure::new(&name, error));
					return;
				}
				if let Some(fetch) = app
					.desktop
					.transfers
					.jobs
					.get_mut(&job)
					.and_then(|j| j.fetch.as_mut())
				{
					fetch.queue.push_back((from, to));
				}
				next(app, job);
				return;
			},
			Ok(stat) if stat.kind == EntryKind::Dir => {
				tr!("stage.transfer.it_is_a_folder").into_owned()
			},
			Ok(stat) if stat.kind == EntryKind::Other => {
				tr!("stage.transfer.it_is_not_a_file").into_owned()
			},
			Ok(stat) => format!(
				"it is {}, over the {} a copy to open may be: download it instead",
				human(stat.size),
				human(OPEN_LIMIT)
			),
			Err(error) => error.to_string(),
		};
		failed(app, job, Failure::new(&name, error));
	});
}

/// Where [`open_copy`] keeps host `host`'s file at `path` there: under
/// `remote` in Tern's cache folder ([`mirror`]); `None` without one.
fn copy_path(app: &Tern, host: HostId, path: &str) -> Option<PathBuf> {
	let address = app
		.session
		.host(host)
		.map_or_else(|| format!("host-{host}"), |h| h.address().to_owned());
	let cache = stencil_os::user::Env::current().cache_dir("Tern")?;
	Some(mirror(&cache.join("remote"), &address, path))
}

/// Host path `path` (`/` or `\` separated) under folder `root`, in a folder
/// named for the host's `address`, each part a plain file name here
/// ([`sanitized`]).
fn mirror(root: &Path, address: &str, path: &str) -> PathBuf {
	let host: String = address
		.chars()
		.map(|c| {
			if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '@') {
				c
			} else {
				'_'
			}
		})
		.collect();
	path
		.split(['/', '\\'])
		.filter(|part| !part.is_empty() && *part != ".")
		.fold(root.join(sanitized(&host)), |at, part| at.join(sanitized(part)))
}

/// Average throughput for the whole batch. Short copies finish before a
/// useful sample is available.
fn progress_label(sub: String, bytes: u64, elapsed_ms: f64) -> String {
	if elapsed_ms < 500.0 {
		return sub;
	}
	let elapsed = Duration::from_secs_f64(elapsed_ms / 1000.0);
	let per_second = (u128::from(bytes) * 1000) / elapsed.as_millis();
	let speed = stencil_editor::file::human_size(u64::try_from(per_second).unwrap_or(u64::MAX));
	tr!("stage.transfer.rate", progress = sub.as_str(), speed = speed.as_str())
}

/// Shows what the workers report and goes on with the downloads they
/// listed.
pub fn poll(app: &mut Tern) {
	while let Ok(news) = app.desktop.transfers.rx.try_recv() {
		match news {
			News::Sent { job, host, sent, total } => {
				let Some(j) = app.desktop.transfers.jobs.get(&job) else {
					continue;
				};
				let text = tr!("stage.transfer.uploading_2", j_label = j.label.as_str());
				let human = stencil_editor::file::human_size;
				let sub = tr!(
					"stage.transfer.of",
					human_sent = stencil_i18n::Arg::display(&(human(sent))),
					human_total = stencil_i18n::Arg::display(&(human(total))),
				);
				let sub = progress_label(sub, sent, app.ui.now - j.started);
				if !super::explorer::transfers::showing(app, host) {
					stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, &text, &sub);
				}
				progress(app, job, if sent == total { human(total) } else { sub });
			},
			News::Uploaded { job, host, into, paths } => {
				let Some(mut j) = app.desktop.transfers.jobs.remove(&job) else {
					continue;
				};
				ended(app, job, Ok(()));
				super::explorer::transferred_into(app, host, Path::new(&into));
				if !super::explorer::transfers::showing(app, host) {
					stencil_kit::toast(
						&mut app.ui,
						&tr!("stage.transfer.uploaded", j_label = j.label.as_str(),),
						&into,
					);
				}
				if let Some(reply) = j.reply.as_mut() {
					reply.send(&Reply::Transferred { paths });
				}
			},
			News::Written { job, end, output } => written(app, job, end, output),
			News::Listed { job, tops, into } => planned(app, job, &tops, into),
			News::Failed { job, failure } => failed(app, job, failure),
		}
	}
}

/// Download `job`'s files and folders are listed: picks their names in the
/// Downloads folder, makes its folders and starts on the first file.
fn planned(app: &mut Tern, job: u64, tops: &[Top], downloads: PathBuf) {
	if let Err(error) = fs::create_dir_all(&downloads) {
		failed(app, job, Failure::new(&tr!("stage.transfer.download_folder"), error));
		return;
	}
	let jobs = &app.desktop.transfers.jobs;
	let steps = plan(&downloads, tops, |p| {
		p.symlink_metadata().is_ok()
			|| jobs
				.values()
				.filter_map(|j| j.fetch.as_ref())
				.any(|f| f.tops.iter().any(|path| path == p))
	});
	let Some(fetch) = app
		.desktop
		.transfers
		.jobs
		.get_mut(&job)
		.and_then(|j| j.fetch.as_mut())
	else {
		return;
	};
	for step in steps {
		match step {
			Step::Dir(dir) => {
				if dir.parent() == Some(downloads.as_path()) {
					fetch.tops.push(dir.clone());
				}
				if let Err(error) = fs::create_dir(&dir) {
					let name = upload::name_of(&dir);
					failed(app, job, Failure::new(&name, error));
					return;
				}
			},
			Step::File { from, to } => {
				if to.parent() == Some(downloads.as_path()) {
					fetch.tops.push(to.clone());
				}
				fetch.queue.push_back((from, to));
			},
		}
	}
	fetch.files = fetch.queue.len();
	next(app, job);
}

/// Starts download `job`'s next file, or finishes it.
fn next(app: &mut Tern, job: u64) {
	let Some(fetch) = app
		.desktop
		.transfers
		.jobs
		.get_mut(&job)
		.and_then(|j| j.fetch.as_mut())
	else {
		return;
	};
	let Some((from, to)) = fetch.queue.pop_front() else {
		finished(app, job);
		return;
	};
	let mut current = Current::new(fetch.host, from, to);
	current.fill(&mut app.files, job);
	fetch.current = Some(current);
}

/// Accept each piece in its ticket's order. Different ranges can arrive in
/// either order.
pub fn piece(
	app: &mut Tern,
	job: u64,
	ticket: u64,
	offset: u64,
	bytes: Bytes,
	size: u64,
	last: bool,
) -> bool {
	let Some(fetch) = app
		.desktop
		.transfers
		.jobs
		.get_mut(&job)
		.and_then(|j| j.fetch.as_mut())
	else {
		return false;
	};
	let Some(current) = fetch.current.as_mut() else {
		return false;
	};
	if (fetch.open && size > OPEN_LIMIT) || !current.accept(ticket, offset, bytes, size, last) {
		let name = upload::name_of(&current.path);
		failed(app, job, Failure::new(&name, tr!("stage.transfer.invalid_range")));
		return true;
	}
	current.fill(&mut app.files, job);
	write_ready(app, job);
	false
}

/// Move contiguous pieces to a single writer, without copying the hub's
/// buffers.
fn write_ready(app: &mut Tern, job: u64) {
	let Some(fetch) = app
		.desktop
		.transfers
		.jobs
		.get_mut(&job)
		.and_then(|j| j.fetch.as_mut())
	else {
		return;
	};
	let Some(current) = fetch.current.as_mut() else {
		return;
	};
	if current.writing || !current.ready.contains_key(&current.written) {
		return;
	}
	let mut end = current.written;
	let mut pieces = Vec::new();
	while let Some(bytes) = current.ready.remove(&end) {
		end += bytes.len() as u64;
		pieces.push(bytes);
	}
	current.writing = true;
	let output = current.output.take();
	let path = current.path.clone();
	let complete = Some(end) == current.size;
	let replace = fetch.open;
	let tx = app.desktop.transfers.tx.clone();
	let wake = app.service_wake(super::services::Capability::Upload);
	stencil_thread::pool(stencil_thread::Qos::User).spawn(move || {
		let news = match write_batch(output, &path, pieces, complete, replace) {
			Ok(output) => News::Written { job, end, output },
			Err(error) => News::Failed { job, failure: Failure::new(&upload::name_of(&path), error) },
		};
		if tx.send(news).is_ok() {
			wake.wake();
		}
	});
}

fn write_batch(
	output: Option<NamedTempFile>,
	path: &Path,
	pieces: Vec<Bytes>,
	complete: bool,
	replace: bool,
) -> io::Result<Option<NamedTempFile>> {
	let mut file = match output {
		Some(file) => file,
		None => NamedTempFile::new_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?,
	};
	for bytes in pieces {
		file.write_all(&bytes)?;
	}
	if !complete {
		return Ok(Some(file));
	}
	if replace {
		file.persist(path)?;
	} else {
		file.persist_noclobber(path)?;
	}
	Ok(None)
}

fn written(app: &mut Tern, job: u64, done: u64, output: Option<NamedTempFile>) {
	let Some(j) = app.desktop.transfers.jobs.get_mut(&job) else {
		return;
	};
	let Some(fetch) = j.fetch.as_mut() else {
		return;
	};
	let Some(current) = fetch.current.as_mut() else {
		return;
	};
	if output.is_none() {
		fetch.current = None;
		fetch.completed_bytes = fetch.completed_bytes.saturating_add(done);
		fetch.done += 1;
		next(app, job);
		return;
	}
	current.written = done;
	current.output = output;
	current.writing = false;
	current.fill(&mut app.files, job);
	let now = app.ui.now;
	let size = current.size.expect("received a file size before writing");
	if now - fetch.shown_at < PROGRESS_MS {
		write_ready(app, job);
		return;
	}
	fetch.shown_at = now;
	let human = stencil_editor::file::human_size;
	let (at, of) = (human(done), human(size));
	let sub = if fetch.files > 1 {
		tr!(
			"stage.transfer.of_files_of",
			fetch_done_1 = fetch.done + 1,
			fetch_files = fetch.files,
			at = stencil_i18n::Arg::display(&at),
			of = stencil_i18n::Arg::display(&of),
		)
	} else {
		tr!(
			"stage.transfer.of_2",
			at = stencil_i18n::Arg::display(&at),
			of = stencil_i18n::Arg::display(&of),
		)
	};
	let sub = progress_label(sub, fetch.completed_bytes.saturating_add(done), now - j.started);
	let text = tr!("stage.transfer.downloading_2", j_label = j.label.as_str());
	let host = fetch.host;
	if !super::explorer::transfers::showing(app, host) {
		stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, &text, &sub);
	}
	progress(app, job, sub);
	write_ready(app, job);
}

/// Download `job`'s file (the hub's ticket `ticket`) could not be read.
pub fn unread(app: &mut Tern, job: u64, ticket: u64, error: &Error) {
	let current = app
		.desktop
		.transfers
		.jobs
		.get(&job)
		.and_then(|j| j.fetch.as_ref())
		.and_then(|f| f.current.as_ref())
		.filter(|c| c.reads.contains_key(&ticket))
		.map(|c| upload::name_of(&c.path));
	if let Some(name) = current {
		failed(app, job, Failure::new(&name, error));
	}
}

/// Download `job` has every file: says so, offering to show them.
fn finished(app: &mut Tern, job: u64) {
	let Some(mut j) = app.desktop.transfers.jobs.remove(&job) else {
		return;
	};
	let in_panel = j
		.fetch
		.as_ref()
		.is_some_and(|f| !f.open && super::explorer::transfers::showing(app, f.host));
	if let Some(fetch) = &j.fetch
		&& !fetch.open
	{
		progress(app, job, stencil_editor::file::human_size(fetch.completed_bytes));
		ended(app, job, Ok(()));
	}
	let (tops, open) = j.fetch.take().map_or_default(|f| (f.tops, f.open));
	if open && let Some(copy) = tops.first().cloned() {
		app.system.open_path(&copy);
		stencil_kit::toast_action(
			&mut app.ui,
			ToastLevel::Info,
			&tr!("stage.transfer.opened_a_copy_of", j_label = j.label.as_str()),
			&tr!("stage.transfer.changes_stay_on_this_device"),
			&stencil_platform::in_file_manager_label(&tr!("stage.transfer.show")),
			"",
			move |doc| {
				let copy = copy.clone();
				super::defer(doc, move |app| app.system.reveal_path(copy));
			},
		);
		return;
	}
	let destination = tops
		.first()
		.and_then(|path| path.parent())
		.map_or_else(downloads_dir, Path::to_owned);
	super::explorer::transferred_into(app, crate::session::hosts::LOCAL, &destination);
	let text = tr!("stage.transfer.downloaded", j_label = j.label.as_str());
	let sub = match tops.as_slice() {
		[one] => crate::session::display_path(one),
		_ => crate::session::display_path(&destination),
	};
	if let Some(reply) = j.reply.as_mut() {
		let paths = tops
			.iter()
			.map(|p| p.to_string_lossy().into_owned())
			.collect();
		reply.send(&Reply::Transferred { paths });
	}
	if in_panel {
		return;
	}
	let Some(first) = tops.first().cloned() else {
		stencil_kit::toast(&mut app.ui, &text, &sub);
		return;
	};
	stencil_kit::toast_action(
		&mut app.ui,
		ToastLevel::Success,
		&text,
		&sub,
		&stencil_platform::in_file_manager_label(&tr!("stage.transfer.show")),
		"",
		move |doc| {
			let first = first.clone();
			super::defer(doc, move |app| app.system.reveal_path(first));
		},
	);
}

/// Job `job` failed on `failure`: an error toast says so, its command
/// hears why, and a download's half-written file goes.
fn failed(app: &mut Tern, job: u64, failure: Failure) {
	let Some(mut j) = app.desktop.transfers.jobs.remove(&job) else {
		return;
	};
	let Failure { name, error } = failure;
	ended(app, job, Err(format!("{name} · {error}")));
	let text = match &j.fetch {
		Some(f) if f.open => tr!(
			"stage.transfer.couldn_t_open_a_copy_of_from",
			name = AsRef::<str>::as_ref(&name),
			j_host = j.host.as_str(),
		),
		Some(_) => tr!(
			"stage.transfer.couldn_t_download_from",
			name = AsRef::<str>::as_ref(&name),
			j_host = j.host.as_str(),
		),
		None => tr!(
			"stage.transfer.couldn_t_upload_to",
			name = AsRef::<str>::as_ref(&name),
			j_host = j.host.as_str(),
		),
	};
	if j.fetch.is_some() {
		super::file::cancel_download(&mut app.files, job);
	}
	stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &text, &error);
	if let Some(reply) = j.reply.as_mut() {
		reply.send(&Reply::Failed { error: format!("{name}: {error}") });
	}
}

/// Copies `files` into folder `into` on `client`'s host, each picked file
/// or folder under a name free there, folders with everything in them,
/// telling `progress` the bytes sent of all; the picked ones' absolute
/// paths there.
fn send(
	client: &Client,
	files: &[PathBuf],
	into: &str,
	progress: &mut dyn FnMut(u64, u64),
) -> Result<Vec<String>, Failure> {
	let folder = remote_name(into);
	let (root, there) = upload::listed(client, into).map_err(|e| Failure::new(&folder, e))?;
	let tops: Vec<(String, bool)> = files
		.iter()
		.map(|p| (upload::name_of(p), p.is_dir()))
		.collect();
	let names = free_names(&tops, |n| there.iter().any(|e| e.rel.eq_ignore_ascii_case(n)));
	let mut local = Vec::new();
	for (path, name) in files.iter().zip(&names) {
		walk(path, name, 0, &mut local).map_err(|(at, e)| Failure::new(&upload::name_of(&at), e))?;
		if local.len() > MAX_FILES {
			return Err(Failure::new(&upload::name_of(path), tr!("stage.transfer.too_many_files")));
		}
	}
	let total = local.iter().map(|l| l.size).sum();
	let mut done = 0;
	for item in local {
		let name = upload::name_of(&item.path);
		let mut file = fs::File::open(&item.path).map_err(|e| Failure::new(&name, e))?;
		let target = upload::remote_path(&root, &item.rel);
		client
			.upload(&target.to_string_lossy(), item.mode, &mut file, &mut |sent| {
				progress(done + sent, total);
			})
			.map_err(|e| Failure::new(&name, e))?;
		done += item.size;
		progress(done, total);
	}
	Ok(names
		.iter()
		.map(|n| upload::remote_path(&root, n).to_string_lossy().into_owned())
		.collect())
}

/// A file of this machine to upload.
#[derive(Debug)]
struct Local {
	/// Where it is.
	path: PathBuf,
	/// Where it goes, `/`-separated below the folder it goes into.
	rel:  String,
	/// Its size.
	size: u64,
	/// Its permission bits.
	mode: Option<u32>,
}

/// Adds the file at `path`, or every file in the folder there (`depth`
/// folders down), to `out` as `rel`'s; the path that failed and why.
fn walk(
	path: &Path,
	rel: &str,
	depth: usize,
	out: &mut Vec<Local>,
) -> Result<(), (PathBuf, io::Error)> {
	let fail = |e| (path.to_path_buf(), e);
	let meta = fs::metadata(path).map_err(fail)?;
	if !meta.is_dir() {
		let (size, mode) = (meta.len(), Some(mode(&meta)));
		out.push(Local { path: path.to_path_buf(), rel: rel.to_owned(), size, mode });
		return Ok(());
	}
	if depth >= MAX_DEPTH || out.len() > MAX_FILES {
		return Err(fail(io::Error::other(tr!("stage.transfer.deep_or_many").into_owned())));
	}
	let mut entries: Vec<_> = fs::read_dir(path)
		.and_then(|d| {
			d.map(|e| e.map(|e| e.file_name()))
				.collect::<io::Result<_>>()
		})
		.map_err(fail)?;
	entries.sort();
	for name in entries {
		let child = format!("{rel}/{}", name.to_string_lossy());
		walk(&path.join(&name), &child, depth + 1, out)?;
	}
	Ok(())
}

/// A file's permission bits to keep on the host.
#[cfg(unix)]
fn mode(meta: &fs::Metadata) -> u32 {
	use std::os::unix::fs::PermissionsExt as _;
	meta.permissions().mode() & 0o777
}

/// A file's permission bits to keep on the host: read-only or not.
#[cfg(not(unix))]
fn mode(meta: &fs::Metadata) -> u32 {
	if meta.permissions().readonly() {
		0o444
	} else {
		0o644
	}
}

/// Lists `files` on `client`'s host: each with, for a folder, everything
/// in it.
fn list(client: &Client, files: &[Remote]) -> Result<Vec<Top>, Failure> {
	let mut tops = Vec::with_capacity(files.len());
	let mut count = 0;
	for file in files {
		let name = remote_name(&file.path);
		let mut top = Top { name, path: file.path.clone(), dir: file.dir, inside: Vec::new() };
		let mut folders = VecDeque::from([(file.path.clone(), String::new(), 0)]);
		while file.dir
			&& let Some((path, rel, depth)) = folders.pop_front()
		{
			let (root, entries) =
				upload::listed(client, &path).map_err(|e| Failure::new(&top.name, e))?;
			for entry in entries {
				let below = if rel.is_empty() {
					entry.rel.clone()
				} else {
					format!("{rel}/{}", entry.rel)
				};
				let at = upload::remote_path(&root, &entry.rel)
					.to_string_lossy()
					.into_owned();
				if entry.dir {
					if depth + 1 >= MAX_DEPTH {
						return Err(Failure::new(&top.name, tr!("stage.transfer.folders_too_deep")));
					}
					folders.push_back((at.clone(), below.clone(), depth + 1));
				}
				count += 1;
				if count > MAX_FILES {
					return Err(Failure::new(&top.name, tr!("stage.transfer.too_many_files")));
				}
				top.inside.push((below, at, entry.dir));
			}
		}
		tops.push(top);
	}
	Ok(tops)
}

/// What downloading `tops` into folder `into` does, in order: each top
/// under a name `taken` says is free (and no earlier top took; one that
/// can't be a file's name here is [`sanitized`]), a folder's folders
/// before the files in them. Entries inside whose names can't be a file's
/// here (`..`, a separator) are left out.
fn plan(into: &Path, tops: &[Top], taken: impl Fn(&Path) -> bool) -> Vec<Step> {
	let wanted: Vec<(String, bool)> = tops.iter().map(|t| (sanitized(&t.name), t.dir)).collect();
	let names = free_names(&wanted, |n| taken(&into.join(n)));
	let mut steps = Vec::new();
	for (top, name) in tops.iter().zip(names) {
		let here = into.join(name);
		if !top.dir {
			steps.push(Step::File { from: top.path.clone(), to: here });
			continue;
		}
		steps.push(Step::Dir(here.clone()));
		for (rel, from, dir) in &top.inside {
			if !rel.split('/').all(plain) {
				continue;
			}
			let to = rel.split('/').fold(here.clone(), |p, part| p.join(part));
			steps.push(if *dir {
				Step::Dir(to)
			} else {
				Step::File { from: from.clone(), to }
			});
		}
	}
	steps
}

/// Whether `name` is one plain file name here (not empty, `.` or `..`, no
/// separator or drive).
fn plain(name: &str) -> bool {
	let mut parts = Path::new(name).components();
	matches!(parts.next(), Some(Component::Normal(n)) if n == name) && parts.next().is_none()
}

/// `name` as a plain file name here: separators and drive colons become
/// `_`, and a name that is still none (empty, `.`, `..`) becomes
/// `download`. Free names made from a plain one stay plain.
fn sanitized(name: &str) -> String {
	if plain(name) {
		return name.to_owned();
	}
	let name: String = name
		.chars()
		.map(|c| {
			if matches!(c, '/' | '\\' | ':') {
				'_'
			} else {
				c
			}
		})
		.collect();
	if plain(&name) {
		name
	} else {
		String::from("download")
	}
}

/// A name for each of `wanted` (a name, a folder or not) that `taken` says
/// is free and no name before it took: the name itself, else
/// `stem (1).ext`, `stem (2).ext`, … (a folder's dots are its name's).
fn free_names(wanted: &[(String, bool)], taken: impl Fn(&str) -> bool) -> Vec<String> {
	let mut names: Vec<String> = Vec::with_capacity(wanted.len());
	for (name, dir) in wanted {
		let busy = |n: &str| taken(n) || names.iter().any(|p| p.eq_ignore_ascii_case(n));
		let free = if busy(name) {
			let (stem, ext) = match name.rsplit_once('.') {
				Some((stem, ext)) if !dir && !stem.is_empty() => (stem, format!(".{ext}")),
				_ => (name.as_str(), String::new()),
			};
			(1..u32::MAX)
				.map(|n| format!("{stem} ({n}){ext}"))
				.find(|n| !busy(n))
				.unwrap_or_else(|| name.clone())
		} else {
			name.clone()
		};
		names.push(free);
	}
	names
}

/// The last part of host path `path` (`/` or `\` separated).
fn remote_name(path: &str) -> String {
	let trimmed = path.trim_end_matches(['/', '\\']);
	trimmed
		.rsplit(['/', '\\'])
		.next()
		.filter(|n| !n.is_empty())
		.unwrap_or(trimmed)
		.to_owned()
}

/// This machine's Downloads folder: on Linux the one `user-dirs.dirs`
/// names, else `Downloads` in the home folder.
pub fn downloads_dir() -> PathBuf {
	let home = crate::session::home_dir();
	#[cfg(target_os = "linux")]
	{
		let config = std::env::var_os("XDG_CONFIG_HOME")
			.filter(|v| !v.is_empty())
			.map_or_else(|| home.join(".config"), PathBuf::from);
		if let Ok(text) = fs::read_to_string(config.join("user-dirs.dirs"))
			&& let Some(dir) = xdg_download(&text, &home)
		{
			return dir;
		}
	}
	home.join("Downloads")
}

/// The download folder `user-dirs.dirs` text `text` names
/// (`XDG_DOWNLOAD_DIR="$HOME/Downloads"`), `$HOME` being `home`.
#[cfg(any(target_os = "linux", test))]
fn xdg_download(text: &str, home: &Path) -> Option<PathBuf> {
	let value = text
		.lines()
		.map(str::trim)
		.find_map(|l| l.strip_prefix("XDG_DOWNLOAD_DIR="))?
		.trim()
		.trim_matches('"');
	let dir = match value.strip_prefix("$HOME") {
		Some(rest) => home.join(rest.trim_start_matches('/')),
		None => PathBuf::from(value),
	};
	dir.is_absolute().then_some(dir)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn download_rejects_gaps_truncation_and_changes_between_ranges() {
		let mut current = Current::new(1, "data".into(), PathBuf::from("copy"));
		current.reads.insert(10, 0..4);
		current.reads.insert(11, 4..8);
		let pair = Bytes::from_static(b"ab");
		assert!(current.accept(11, 4, pair.clone(), 8, false));
		assert!(!current.accept(10, 2, pair.clone(), 8, true));
		assert!(!current.accept(10, 0, pair.clone(), 8, true));
		assert!(!current.accept(10, 0, pair.clone(), 2, true));
		assert!(current.accept(10, 0, pair.clone(), 8, false));
		assert!(!current.accept(10, 0, pair, 8, false));
	}

	#[test]
	fn download_publishes_only_on_completion_and_preserves_competing_files() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("report");
		let first =
			|| write_batch(None, &path, vec![Bytes::from_static(b"abc")], false, false).unwrap();
		let partial = first();
		assert!(!path.exists());
		drop(partial);
		assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

		let partial = first();
		fs::write(&path, b"other").unwrap();
		let tail = || vec![Bytes::from_static(b"def")];
		let err = write_batch(partial, &path, tail(), true, false).unwrap_err();
		assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
		assert_eq!(fs::read(&path).unwrap(), b"other");
		let partial = first();
		assert_eq!(fs::read(&path).unwrap(), b"other");
		write_batch(partial, &path, tail(), true, true).unwrap();
		assert_eq!(fs::read(&path).unwrap(), b"abcdef");
	}

	/// (name, folder) pairs.
	fn wanted(names: &[(&str, bool)]) -> Vec<(String, bool)> {
		names.iter().map(|&(n, d)| (n.to_owned(), d)).collect()
	}

	#[test]
	fn taken_names_count_up_before_the_extension_and_never_twice() {
		let taken = ["a.txt", "a (1).txt", "v1.2", "Notes"];
		let busy = |n: &str| taken.contains(&n);
		let names = free_names(
			&wanted(&[
				("a.txt", false),
				("v1.2", true),
				("b.txt", false),
				("b.txt", false),
				(".env", false),
				("notes", false),
			]),
			busy,
		);
		assert_eq!(names, ["a (2).txt", "v1.2 (1)", "b.txt", "b (1).txt", ".env", "notes"]);
		// A name its own transfer took first is taken whatever its case.
		let names = free_names(&wanted(&[("Read.me", false), ("read.me", false)]), |_| false);
		assert_eq!(names, ["Read.me", "read (1).me"]);
	}

	#[test]
	fn a_download_makes_folders_before_their_files_under_free_names() {
		let into = Path::new("/home/me/Downloads");
		let tops = vec![
			Top {
				name:   String::from("logs"),
				path:   String::from("/srv/logs"),
				dir:    true,
				inside: vec![
					(String::from("a.log"), String::from("/srv/logs/a.log"), false),
					(String::from("old"), String::from("/srv/logs/old"), true),
					(String::from("old/b.log"), String::from("/srv/logs/old/b.log"), false),
					(String::from("../evil"), String::from("/srv/evil"), false),
				],
			},
			Top {
				name:   String::from("x.bin"),
				path:   String::from("/srv/x.bin"),
				dir:    false,
				inside: Vec::new(),
			},
		];
		let steps = plan(into, &tops, |p| p == into.join("logs"));
		let here = into.join("logs (1)");
		assert_eq!(steps, [
			Step::Dir(here.clone()),
			Step::File { from: String::from("/srv/logs/a.log"), to: here.join("a.log") },
			Step::Dir(here.join("old")),
			Step::File {
				from: String::from("/srv/logs/old/b.log"),
				to:   here.join("old").join("b.log"),
			},
			Step::File { from: String::from("/srv/x.bin"), to: into.join("x.bin") },
		]);
	}

	#[test]
	fn a_copy_to_open_mirrors_its_host_path_in_a_folder_per_host() {
		let root = Path::new("/cache/remote");
		assert_eq!(
			mirror(root, "me@box:22", "/srv/./docs/a b.pdf"),
			root
				.join("me@box_22")
				.join("srv")
				.join("docs")
				.join("a b.pdf"),
		);
		assert_eq!(
			mirror(root, "me@win:22", r"\Users\me\..\x.pdf"),
			root
				.join("me@win_22")
				.join("Users")
				.join("me")
				.join("download")
				.join("x.pdf"),
		);
	}

	#[test]
	fn a_name_that_is_no_plain_file_name_here_is_never_one_to_write() {
		assert!(plain("a.txt") && plain(".env"));
		assert!(!plain("") && !plain(".") && !plain("..") && !plain("a/b"));
		assert_eq!(sanitized("a/b"), "a_b");
		assert_eq!(sanitized(".."), "download");
		let top = |name: &str| Top {
			name:   name.to_owned(),
			path:   format!("/srv/{name}"),
			dir:    false,
			inside: Vec::new(),
		};
		let steps = plan(Path::new("/d"), &[top(".."), top("..")], |_| false);
		let to: Vec<PathBuf> = steps
			.into_iter()
			.map(|s| match s {
				Step::File { to, .. } => to,
				Step::Dir(to) => to,
			})
			.collect();
		assert_eq!(to, [Path::new("/d/download"), Path::new("/d/download (1)")]);
	}

	#[test]
	fn an_upload_walks_folders_in_order_with_their_bits() {
		let dir = tempfile::tempdir().expect("a temporary directory");
		let top = dir.path().join("proj");
		fs::create_dir_all(top.join("src/empty")).unwrap();
		fs::write(top.join("b.txt"), b"bb").unwrap();
		fs::write(top.join("src/a.rs"), b"a").unwrap();
		fs::write(top.join(".hidden"), b"").unwrap();
		let mut out = Vec::new();
		walk(&top, "proj (1)", 0, &mut out).expect("walked");
		let rels: Vec<(&str, u64)> = out.iter().map(|l| (l.rel.as_str(), l.size)).collect();
		assert_eq!(rels, [("proj (1)/.hidden", 0), ("proj (1)/b.txt", 2), ("proj (1)/src/a.rs", 1)]);
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt as _;
			fs::set_permissions(top.join("b.txt"), fs::Permissions::from_mode(0o751)).unwrap();
			let mut out = Vec::new();
			walk(&top.join("b.txt"), "b.txt", 0, &mut out).expect("walked");
			assert_eq!(out[0].mode, Some(0o751));
		}
	}

	#[test]
	fn the_name_of_a_host_path_is_its_last_part_in_either_separator() {
		assert_eq!(remote_name("/srv/logs/"), "logs");
		assert_eq!(remote_name(r"C:\Users\me\a b.txt"), "a b.txt");
		assert_eq!(remote_name("/"), "");
	}

	#[test]
	fn the_download_folder_is_the_one_user_dirs_names() {
		let home = Path::new("/home/me");
		let text = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_DOWNLOAD_DIR=\"$HOME/\
		            Téléchargements\"\n";
		assert_eq!(xdg_download(text, home), Some(home.join("Téléchargements")));
		assert_eq!(
			xdg_download("XDG_DOWNLOAD_DIR=\"/data/dl\"", home),
			Some(PathBuf::from("/data/dl"))
		);
		assert_eq!(xdg_download("XDG_DOWNLOAD_DIR=\"dl\"", home), None);
		assert_eq!(xdg_download("XDG_MUSIC_DIR=\"$HOME/Music\"", home), None);
	}
}
