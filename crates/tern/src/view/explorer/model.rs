//! Pure data model helpers for the Files (Explorer) block: entry records,
//! Finder-style kind classification, sorting, grouping, human formatting,
//! breadcrumbs, and Places sidebar discovery.

use std::{
	cmp::Ordering,
	path::{Component, Path, PathBuf},
};

use jiff::{Timestamp, tz::TimeZone};
use stencil_files::{
	kind::FileKind,
	listing::{Flags, Kind as EntryKind},
	model::{NodeIx, Tree},
	sort as natural_sort,
	status::Status as GitStatus,
};
use stencil_icons::Entry as IconEntry;
use stencil_tern_icons::Icon;

use crate::session::{
	explorer::{GroupBy, SortKey},
	hosts::{self, HostId},
};

/// One entry in a directory listing shown by the Files block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryItem {
	/// Full absolute path on the block's host.
	pub path:       PathBuf,
	/// Relative path inside the backend's active root (for tree/column lookups).
	pub rel:        Vec<u8>,
	/// Display name (lossy UTF-8).
	pub name:       String,
	/// Raw name bytes (for natural sorting).
	pub raw:        Vec<u8>,
	/// Folder, file, symlink, or other.
	pub kind:       EntryKind,
	/// Flags (`HIDDEN`, `IGNORED`, `EXEC`, `META`).
	pub flags:      Flags,
	/// File size in bytes (`0` for folders or when `!has_meta`).
	pub size:       u64,
	/// Modification timestamp in Unix seconds (`0` when `!has_meta`).
	pub mtime:      i64,
	/// POSIX permission mode bits (`0` when unavailable).
	pub mode:       u32,
	/// Git working-tree status (own for files, aggregate for folders).
	pub status:     GitStatus,
	/// Whether `size`/`mtime`/`mode` came from stat metadata.
	pub has_meta:   bool,
	/// Human-readable Finder-style kind label (e.g. `"Rust Source"`, `"PNG
	/// Image"`).
	pub kind_label: &'static str,
	/// Coarse kind category used for Group By Kind.
	pub kind_group: &'static str,
	/// Material file icon for this entry.
	pub icon:       Icon,
}

impl EntryItem {
	/// Builds an entry from a `Tree` node under `root`.
	pub fn from_tree(root: &Path, tree: &Tree, ix: NodeIx) -> Self {
		let rel = tree.rel(ix);
		let raw = tree.name(ix).to_vec();
		let name = String::from_utf8_lossy(&raw).into_owned();
		let kind = tree.kind(ix);
		let flags = tree.flags(ix);
		let has_meta = tree.has_meta(ix);
		let size = tree.size(ix);
		let mtime = tree.mtime(ix);
		let mode = tree.mode(ix);
		let status = if kind.is_dir() {
			tree.aggregate(ix)
		} else {
			tree.status(ix)
		};
		let path = stencil_files::proto::join(root, &rel);
		let exec = flags.has(Flags::EXEC);
		let (kind_label, kind_group) = classify_kind(&name, &raw, kind, exec);
		let icon = entry_icon(&name, kind.is_dir(), exec);
		Self {
			path,
			rel,
			name,
			raw,
			kind,
			flags,
			size,
			mtime,
			mode,
			status,
			has_meta,
			kind_label,
			kind_group,
			icon,
		}
	}

	/// Whether this entry is a folder (including symlinks to folders).
	pub const fn is_dir(&self) -> bool {
		self.kind.is_dir()
	}

	/// Whether this entry is a symlink.
	pub const fn is_link(&self) -> bool {
		self.kind.is_link()
	}

	/// Whether this entry is a dotfile.
	pub const fn is_hidden(&self) -> bool {
		self.flags.has(Flags::HIDDEN)
	}

	/// Whether this entry is git-ignored.
	pub const fn is_ignored(&self) -> bool {
		self.flags.has(Flags::IGNORED)
	}

	/// Whether this entry is a raster image that can be thumbnailed.
	pub fn is_thumbnailable(&self) -> bool {
		if self.is_dir() {
			return false;
		}
		let Some(ext) = self.path.extension().and_then(|e| e.to_str()) else {
			return false;
		};
		let lower = ext.to_ascii_lowercase();
		stencil_image::Format::from_extension(&lower).is_some()
	}
}

/// A material icon for an entry name.
pub fn entry_icon(name: &str, dir: bool, exec: bool) -> Icon {
	let entry = if dir {
		IconEntry::Folder { open: false }
	} else {
		IconEntry::File { exec }
	};
	Icon::from(stencil_icons::Icon::for_entry(name, entry))
}

/// Classifies an entry into `(kind_label, group_label)` in Finder style.
pub fn classify_kind(
	name: &str,
	raw: &[u8],
	kind: EntryKind,
	exec: bool,
) -> (&'static str, &'static str) {
	if kind.is_dir() {
		return if kind == EntryKind::SymlinkDir {
			("Folder Alias", "Folders")
		} else {
			("Folder", "Folders")
		};
	}
	if kind == EntryKind::Other {
		return ("Special File", "Other");
	}
	let ext = Path::new(name)
		.extension()
		.and_then(|e| e.to_str())
		.map(str::to_ascii_lowercase);
	if let Some(ext) = ext.as_deref() {
		match ext {
			// Images
			"png" => return ("PNG Image", "Images"),
			"jpg" | "jpeg" => return ("JPEG Image", "Images"),
			"gif" => return ("GIF Image", "Images"),
			"webp" => return ("WebP Image", "Images"),
			"svg" => return ("SVG Vector", "Images"),
			"avif" => return ("AVIF Image", "Images"),
			"heic" | "heif" => return ("HEIF Image", "Images"),
			"tif" | "tiff" => return ("TIFF Image", "Images"),
			"bmp" => return ("BMP Image", "Images"),
			"ico" | "icns" => return ("Icon Image", "Images"),
			"psd" => return ("Photoshop Document", "Images"),
			"exr" | "hdr" => return ("HDR Image", "Images"),
			// Audio & Video
			"mp4" | "m4v" => return ("MP4 Video", "Video"),
			"mov" => return ("QuickTime Movie", "Video"),
			"mkv" => return ("Matroska Video", "Video"),
			"webm" => return ("WebM Video", "Video"),
			"avi" => return ("AVI Video", "Video"),
			"mp3" => return ("MP3 Audio", "Audio"),
			"wav" => return ("WAV Audio", "Audio"),
			"flac" => return ("FLAC Audio", "Audio"),
			"ogg" | "opus" => return ("Ogg Audio", "Audio"),
			"m4a" | "aac" => return ("AAC Audio", "Audio"),
			"mid" | "midi" => return ("MIDI Audio", "Audio"),
			// Documents & Books & Slides
			"pdf" => return ("PDF Document", "Documents"),
			"docx" | "doc" => return ("Word Document", "Documents"),
			"odt" => return ("OpenDocument Text", "Documents"),
			"rtf" => return ("Rich Text Document", "Documents"),
			"epub" => return ("EPUB Book", "Documents"),
			"pptx" | "ppt" | "key" => return ("Presentation", "Documents"),
			"xlsx" | "xls" | "ods" => return ("Spreadsheet", "Data"),
			"eml" | "mbox" => return ("Mail Message", "Documents"),
			// Databases & Data
			"db" | "sqlite" | "sqlite3" => return ("SQLite Database", "Data"),
			"csv" | "tsv" => return ("Delimited Table", "Data"),
			"parquet" | "arrow" => return ("Columnar Data", "Data"),
			"json" | "jsonc" | "jsonl" => return ("JSON", "Data"),
			"yaml" | "yml" => return ("YAML", "Data"),
			"toml" => return ("TOML", "Data"),
			"xml" => return ("XML", "Data"),
			"proto" => return ("Protocol Buffers", "Source Code"),
			"sql" => return ("SQL Query", "Source Code"),
			"ipynb" => return ("Jupyter Notebook", "Documents"),
			// Source languages
			"rs" => return ("Rust Source", "Source Code"),
			"ts" | "tsx" => return ("TypeScript", "Source Code"),
			"js" | "jsx" | "mjs" | "cjs" => return ("JavaScript", "Source Code"),
			"py" | "pyi" => return ("Python Script", "Source Code"),
			"go" => return ("Go Source", "Source Code"),
			"c" | "h" => return ("C Source", "Source Code"),
			"cc" | "cpp" | "cxx" | "hpp" => return ("C++ Source", "Source Code"),
			"swift" => return ("Swift Source", "Source Code"),
			"kt" | "kts" => return ("Kotlin Source", "Source Code"),
			"java" => return ("Java Source", "Source Code"),
			"rb" => return ("Ruby Script", "Source Code"),
			"lua" | "luau" => return ("Luau / Lua", "Source Code"),
			"zig" => return ("Zig Source", "Source Code"),
			"css" | "scss" => return ("Stylesheet", "Source Code"),
			"html" | "htm" => return ("HTML Document", "Source Code"),
			"wgsl" | "glsl" | "hlsl" | "metal" => return ("Shader", "Source Code"),
			"sh" | "bash" | "zsh" | "fish" => return ("Shell Script", "Scripts"),
			// Archives
			"zip" => return ("ZIP Archive", "Archives"),
			"tar" | "tgz" | "gz" | "xz" | "bz2" | "zst" => return ("Compressed Archive", "Archives"),
			"7z" | "rar" => return ("Archive", "Archives"),
			"dmg" | "iso" => return ("Disk Image", "Archives"),
			// Models & ML
			"gguf" | "safetensors" | "onnx" => return ("ML Model", "Data"),
			"mmd" | "mermaid" => return ("Mermaid Diagram", "Documents"),
			_ => {},
		}
	}
	match FileKind::of(raw, false, exec) {
		FileKind::Folder => ("Folder", "Folders"),
		FileKind::Code => ("Source Code", "Source Code"),
		FileKind::Markdown => ("Markdown", "Documents"),
		FileKind::Data => ("Config / Data", "Data"),
		FileKind::Lock => ("Lockfile", "Data"),
		FileKind::Image => ("Image", "Images"),
		FileKind::Model => ("3D Model", "3D Models"),
		FileKind::Archive => ("Archive", "Archives"),
		FileKind::Script => ("Executable", "Scripts"),
		FileKind::Docker => ("Docker File", "Config"),
		FileKind::Build => ("Build File", "Config"),
		FileKind::Node => ("Package Manifest", "Config"),
		FileKind::Git => ("Git Config", "Config"),
		FileKind::Text => ("Plain Text", "Documents"),
		FileKind::Font => ("Font", "Fonts"),
		FileKind::Other => {
			if kind == EntryKind::SymlinkFile {
				("Symbolic Link", "Other")
			} else {
				("Document", "Other")
			}
		},
	}
}

/// Sorts `items` according to `sort`, `descending`, and `folders_first`.
pub fn sort_entries(items: &mut [EntryItem], sort: SortKey, descending: bool, folders_first: bool) {
	items.sort_by(|a, b| {
		if folders_first {
			match (a.is_dir(), b.is_dir()) {
				(true, false) => return Ordering::Less,
				(false, true) => return Ordering::Greater,
				_ => {},
			}
		}
		let primary = match sort {
			SortKey::Name => natural_sort::order(false, &a.raw, false, &b.raw),
			SortKey::Modified => a.mtime.cmp(&b.mtime),
			SortKey::Size => a.size.cmp(&b.size),
			SortKey::Kind => a.kind_label.cmp(b.kind_label),
			SortKey::Status => status_rank(a.status).cmp(&status_rank(b.status)),
		};
		let ord = if descending {
			primary.reverse()
		} else {
			primary
		};
		if ord != Ordering::Equal {
			ord
		} else {
			natural_sort::order(a.is_dir(), &a.raw, b.is_dir(), &b.raw)
		}
	});
}

/// Sort rank for git statuses (most urgent first when ascending).
const fn status_rank(s: GitStatus) -> u8 {
	match s {
		GitStatus::Conflicted => 0,
		GitStatus::Modified => 1,
		GitStatus::Staged => 2,
		GitStatus::Untracked => 3,
		GitStatus::Clean => 4,
	}
}

/// A grouped slice of indices into the sorted entries list.
#[derive(Clone, Debug)]
pub struct EntryGroup {
	/// Section header title (empty when `GroupBy::None`).
	pub title:   String,
	/// Indices into `entries`.
	pub indices: Vec<usize>,
}

/// Groups already-sorted `entries` according to `group`.
pub fn group_entries(entries: &[EntryItem], group: GroupBy, now_secs: i64) -> Vec<EntryGroup> {
	if group == GroupBy::None {
		return vec![EntryGroup { title: String::new(), indices: (0..entries.len()).collect() }];
	}
	let mut groups: Vec<(u8, String, Vec<usize>)> = Vec::new();
	for (i, item) in entries.iter().enumerate() {
		let (rank, label) = match group {
			GroupBy::None => (0, ""),
			GroupBy::Kind => (if item.is_dir() { 0 } else { 1 }, item.kind_group),
			GroupBy::Date => date_bucket(item.mtime, item.has_meta, now_secs),
			GroupBy::Status => match item.status {
				GitStatus::Conflicted => (0, "Conflicted"),
				GitStatus::Modified => (1, "Modified"),
				GitStatus::Staged => (2, "Staged"),
				GitStatus::Untracked => (3, "Untracked"),
				GitStatus::Clean => (4, "Clean"),
			},
		};
		if let Some(slot) = groups.iter_mut().find(|(_, l, _)| l == label) {
			slot.2.push(i);
		} else {
			groups.push((rank, label.to_owned(), vec![i]));
		}
	}
	groups.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
	groups
		.into_iter()
		.map(|(_, title, indices)| EntryGroup { title, indices })
		.collect()
}

/// Relative date section bucket for Group By Date.
fn date_bucket(mtime: i64, has_meta: bool, now_secs: i64) -> (u8, &'static str) {
	if !has_meta || mtime == 0 {
		return (6, "Unknown Date");
	}
	let age = now_secs.saturating_sub(mtime);
	if age < 86_400 {
		(0, "Today")
	} else if age < 2 * 86_400 {
		(1, "Yesterday")
	} else if age < 7 * 86_400 {
		(2, "Previous 7 Days")
	} else if age < 30 * 86_400 {
		(3, "Previous 30 Days")
	} else if age < 365 * 86_400 {
		(4, "This Year")
	} else {
		(5, "Earlier")
	}
}

/// Formats a byte count cleanly for Finder/Explorer columns (`14.2 KB`, `3.1
/// MB`).
pub fn format_size(bytes: u64) -> String {
	stencil_editor::human_size(bytes)
}

/// Formats a Unix-second modification timestamp in Finder style (relative for
/// recent times, concise date for older ones).
pub fn format_mtime(mtime: i64, has_meta: bool, now_secs: i64) -> String {
	if !has_meta || mtime == 0 {
		return String::from("—");
	}
	let Ok(ts) = Timestamp::from_second(mtime) else {
		return String::from("—");
	};
	let zdt = ts.to_zoned(TimeZone::system());
	let age = now_secs.saturating_sub(mtime);
	if age >= 0 && age < 86_400 {
		let now_zdt = Timestamp::from_second(now_secs)
			.ok()
			.map(|t| t.to_zoned(TimeZone::system()));
		if now_zdt.as_ref().is_some_and(|n| n.date() == zdt.date()) {
			return format!("Today, {:02}:{:02}", zdt.hour(), zdt.minute());
		}
		return format!("Yesterday, {:02}:{:02}", zdt.hour(), zdt.minute());
	}
	if age >= 0 && age < 2 * 86_400 {
		return format!("Yesterday, {:02}:{:02}", zdt.hour(), zdt.minute());
	}
	let month = match zdt.month() {
		1 => "Jan",
		2 => "Feb",
		3 => "Mar",
		4 => "Apr",
		5 => "May",
		6 => "Jun",
		7 => "Jul",
		8 => "Aug",
		9 => "Sep",
		10 => "Oct",
		11 => "Nov",
		12 => "Dec",
		_ => "?",
	};
	format!("{month} {}, {}", zdt.day(), zdt.year())
}

/// Formats POSIX mode bits into `rwxr-xr-x` (empty if `mode == 0`).
pub fn format_mode(mode: u32, is_dir: bool, is_link: bool) -> String {
	if mode == 0 {
		return String::new();
	}
	let prefix = if is_link {
		'l'
	} else if is_dir {
		'd'
	} else {
		'-'
	};
	let mut out = String::with_capacity(10);
	out.push(prefix);
	for shift in [6, 3, 0] {
		let bits = (mode >> shift) & 0o7;
		out.push(if bits & 4 != 0 { 'r' } else { '-' });
		out.push(if bits & 2 != 0 { 'w' } else { '-' });
		out.push(if bits & 1 != 0 { 'x' } else { '-' });
	}
	out
}

/// Short git status badge text and CSS tone class.
pub const fn git_badge(status: GitStatus) -> Option<(&'static str, &'static str)> {
	match status {
		GitStatus::Clean => None,
		GitStatus::Modified => Some(("M", "st-mod")),
		GitStatus::Staged => Some(("A", "st-stg")),
		GitStatus::Untracked => Some(("U", "st-unt")),
		GitStatus::Conflicted => Some(("!", "st-con")),
	}
}

/// One segment of the breadcrumb bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
	/// Display label.
	pub label: String,
	/// Full path this crumb navigates to.
	pub path:  PathBuf,
}

/// Splits `dir` into clickable breadcrumb segments (collapsing the home prefix
/// to `~` when on this machine).
pub fn breadcrumbs(dir: &Path, home: Option<&Path>) -> Vec<Crumb> {
	let mut out = Vec::new();
	if let Some(home) = home
		&& let Ok(rest) = dir.strip_prefix(home)
	{
		out.push(Crumb { label: String::from("~"), path: home.to_path_buf() });
		let mut acc = home.to_path_buf();
		for comp in rest.components() {
			if let Component::Normal(seg) = comp {
				acc.push(seg);
				out.push(Crumb { label: seg.to_string_lossy().into_owned(), path: acc.clone() });
			}
		}
		return out;
	}
	let mut acc = PathBuf::new();
	for comp in dir.components() {
		match comp {
			Component::Prefix(p) => {
				acc.push(p.as_os_str());
				out.push(Crumb {
					label: p.as_os_str().to_string_lossy().into_owned(),
					path:  acc.clone(),
				});
			},
			Component::RootDir => {
				acc.push(comp.as_os_str());
				if out.is_empty() {
					out.push(Crumb { label: String::from("/"), path: acc.clone() });
				}
			},
			Component::Normal(seg) => {
				acc.push(seg);
				out.push(Crumb { label: seg.to_string_lossy().into_owned(), path: acc.clone() });
			},
			Component::CurDir | Component::ParentDir => {},
		}
	}
	if out.is_empty() {
		out.push(Crumb { label: dir.display().to_string(), path: dir.to_path_buf() });
	}
	out
}

/// One destination in the Places sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaceItem {
	/// Display label.
	pub label:  String,
	/// Target directory path.
	pub path:   PathBuf,
	/// Host for this destination.
	pub host:   HostId,
	/// Sidebar icon.
	pub icon:   Icon,
	/// Whether this is a user-pinned favorite (removable).
	pub pinned: bool,
}

/// Standard Favorites for the local machine (Home, Desktop, Documents,
/// Downloads, plus any user-pinned paths).
pub fn standard_favorites(host: HostId, pinned: &[PathBuf]) -> Vec<PlaceItem> {
	let mut items = Vec::new();
	if hosts::on_this_machine(host) {
		let home = crate::session::home_dir();
		items.push(PlaceItem {
			label: String::from("Home"),
			path: home.clone(),
			host,
			icon: Icon::Home,
			pinned: false,
		});
		for (name, icon) in
			[("Desktop", Icon::Monitor), ("Documents", Icon::Doc), ("Downloads", Icon::Download)]
		{
			let p = home.join(name);
			if p.is_dir() {
				items.push(PlaceItem { label: String::from(name), path: p, host, icon, pinned: false });
			}
		}
	} else {
		items.push(PlaceItem {
			label: String::from("Home"),
			path: PathBuf::from("~"),
			host,
			icon: Icon::Home,
			pinned: false,
		});
		items.push(PlaceItem {
			label: String::from("Root"),
			path: PathBuf::from("/"),
			host,
			icon: Icon::Server,
			pinned: false,
		});
	}
	for p in pinned {
		let label = p
			.file_name()
			.and_then(|n| n.to_str())
			.filter(|s| !s.is_empty())
			.map_or_else(|| p.display().to_string(), str::to_owned);
		items.push(PlaceItem { label, path: p.clone(), host, icon: Icon::Pin, pinned: true });
	}
	items
}

/// Discovers mounted volumes / drives on the local machine.
pub fn local_volumes(host: HostId) -> Vec<PlaceItem> {
	if !hosts::on_this_machine(host) {
		return Vec::new();
	}
	let mut out = Vec::new();
	#[cfg(target_os = "macos")]
	{
		out.push(PlaceItem {
			label: String::from("Macintosh HD"),
			path: PathBuf::from("/"),
			host,
			icon: Icon::Laptop,
			pinned: false,
		});
		if let Ok(entries) = std::fs::read_dir("/Volumes") {
			let mut vols: Vec<(String, PathBuf)> = entries
				.flatten()
				.filter_map(|e| {
					let path = e.path();
					let name = e.file_name().to_string_lossy().into_owned();
					if name.starts_with('.') {
						return None;
					}
					// Skip the symlink to `/` itself.
					if std::fs::canonicalize(&path).ok().as_deref() == Some(Path::new("/")) {
						return None;
					}
					path.is_dir().then_some((name, path))
				})
				.collect();
			vols.sort_by(|a, b| a.0.cmp(&b.0));
			for (label, path) in vols {
				out.push(PlaceItem { label, path, host, icon: Icon::Server, pinned: false });
			}
		}
	}
	#[cfg(target_os = "linux")]
	{
		out.push(PlaceItem {
			label: String::from("Filesystem"),
			path: PathBuf::from("/"),
			host,
			icon: Icon::Laptop,
			pinned: false,
		});
		for base in ["/mnt", "/media"] {
			if let Ok(entries) = std::fs::read_dir(base) {
				for e in entries.flatten() {
					let path = e.path();
					if path.is_dir() {
						let label = e.file_name().to_string_lossy().into_owned();
						out.push(PlaceItem { label, path, host, icon: Icon::Server, pinned: false });
					}
				}
			}
		}
	}
	#[cfg(target_os = "windows")]
	{
		for letter in b'A'..=b'Z' {
			let root = PathBuf::from(format!("{}:\\", letter as char));
			if root.exists() {
				out.push(PlaceItem {
					label: format!("Drive ({}:)", letter as char),
					path: root,
					host,
					icon: Icon::Laptop,
					pinned: false,
				});
			}
		}
	}
	out
}

/// Computes the ancestor base root for Miller Columns mode: uses `repo` if
/// `dir` lies inside it, else `home` if inside it, else the filesystem root.
pub fn columns_base(dir: &Path, repo: Option<&Path>, home: Option<&Path>) -> PathBuf {
	if let Some(repo) = repo
		&& dir.starts_with(repo)
	{
		return repo.to_path_buf();
	}
	if let Some(home) = home
		&& dir.starts_with(home)
	{
		return home.to_path_buf();
	}
	dir.ancestors()
		.last()
		.map_or_else(|| dir.to_path_buf(), Path::to_path_buf)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn breadcrumbs_collapse_home_prefix() {
		let home = Path::new("/Users/alice");
		let crumbs = breadcrumbs(Path::new("/Users/alice/work/tern"), Some(home));
		let labels: Vec<_> = crumbs.iter().map(|c| c.label.as_str()).collect();
		assert_eq!(labels, ["~", "work", "tern"]);
		assert_eq!(crumbs[0].path, PathBuf::from("/Users/alice"));
		assert_eq!(crumbs[2].path, PathBuf::from("/Users/alice/work/tern"));
	}

	#[test]
	fn sort_and_group_respect_folders_first_and_descending() {
		let mk = |name: &str, dir: bool, size: u64, mtime: i64| EntryItem {
			path: PathBuf::from(format!("/{name}")),
			rel: name.as_bytes().to_vec(),
			name: name.to_owned(),
			raw: name.as_bytes().to_vec(),
			kind: if dir { EntryKind::Dir } else { EntryKind::File },
			flags: Flags(Flags::META),
			size,
			mtime,
			mode: 0o644,
			status: GitStatus::Clean,
			has_meta: true,
			kind_label: if dir { "Folder" } else { "Rust Source" },
			kind_group: if dir { "Folders" } else { "Source Code" },
			icon: Icon::File,
		};
		let mut items =
			vec![mk("b.rs", false, 100, 10), mk("alpha", true, 0, 5), mk("a.rs", false, 500, 20)];
		sort_entries(&mut items, SortKey::Size, true, true);
		let names: Vec<_> = items.iter().map(|i| i.name.as_str()).collect();
		assert_eq!(names, ["alpha", "a.rs", "b.rs"]);

		let groups = group_entries(&items, GroupBy::Kind, 1_000_000);
		assert_eq!(groups.len(), 2);
		assert_eq!(groups[0].title, "Folders");
		assert_eq!(groups[1].title, "Source Code");
	}
}
