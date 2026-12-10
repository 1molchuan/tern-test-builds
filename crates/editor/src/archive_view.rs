//! [`ArchiveView`]: the file view's Archive mode (`Mode::Archive`).
//!
//! Opens an archive container on a background worker
//! (`stencil_archive::Archive` under [`stencil_archive::Limits::DEFAULT`]),
//! builds a collapsible folder tree ([`ArchiveTree`]) with per-entry and total
//! sizes/savings ratios, and extracts any clicked file entry on a worker to
//! open it directly as a file block via [`EditorHost::open_attachment`].
//! Encrypted archives and entries surface an inline password prompt that
//! re-opens or re-extracts using the entered password.

use std::sync::Arc;

use stencil_archive::{Archive, Entry, EntryKind, Error, Format, Limits, normalize_path};
use stencil_code::work;
use stencil_hash::HashSet;
use stencil_i18n::tr;
use stencil_icons::{Entry as IconEntry, Icon};
use stencil_thread::Wake;
use stencil_ui::{
	Component, EventKind, Key, NodeId, Ui,
	css::{Length, Property as P},
	ui,
};

use crate::{EditorHost, EditorMut, human_size};

/// Indentation per nesting level in the archive tree (CSS px).
const INDENT_PX: f32 = 16.0;
/// Base left padding for depth-0 rows in the archive tree (CSS px).
const BASE_PAD_PX: f32 = 14.0;

/// One node (directory, file, or symlink) in an [`ArchiveTree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveNode {
	/// Single path segment name (e.g. `"main.rs"` or `"src"`).
	pub name:        String,
	/// Full normalized archive-internal path (e.g. `"src/main.rs"` or `"src"`).
	pub path:        String,
	/// Entry kind (`Directory`, `File`, or `Symlink`).
	pub kind:        EntryKind,
	/// Uncompressed size in bytes (for directories, recursive sum of files).
	pub size:        u64,
	/// Compressed size in bytes when tracked per entry (recursive sum for
	/// directories).
	pub compressed:  Option<u64>,
	/// Number of non-directory entries represented (1 for a file/symlink,
	/// recursive count for a directory).
	pub file_count:  usize,
	/// Compression method display label for files (`None` for directories).
	pub method:      Option<String>,
	/// Whether the entry (or any descendant of a directory) is encrypted.
	pub encrypted:   bool,
	/// Symlink target path when [`EntryKind::Symlink`] and known.
	pub link_target: Option<String>,
	/// Child nodes (non-empty only for directories), sorted directories-first
	/// and ASCII case-insensitively by name.
	pub children:    Vec<Self>,
}

/// One flattened visible row produced by [`ArchiveTree::visible_rows`].
#[derive(Clone, Copy, Debug)]
pub struct VisibleRow<'a> {
	/// The tree node at this row.
	pub node:     &'a ArchiveNode,
	/// Nesting depth (`0` for top-level entries).
	pub depth:    usize,
	/// Whether a directory node is currently expanded.
	pub expanded: bool,
}

/// Hierarchical folder tree and summary statistics for an opened archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveTree {
	/// Short display label for the archive format (`"ZIP"`, `"gzip"`, …).
	pub format_label:     String,
	/// Top-level nodes in the archive.
	pub roots:            Vec<ArchiveNode>,
	/// Total number of non-directory entries (files and symlinks).
	pub file_count:       usize,
	/// Total number of directory nodes in the tree.
	pub dir_count:        usize,
	/// Total uncompressed size across all file entries (bytes).
	pub total_size:       u64,
	/// Total compressed size across all file entries when tracked per entry.
	pub total_compressed: Option<u64>,
	/// Raw byte length of the archive file itself.
	pub archive_bytes:    u64,
}

impl ArchiveTree {
	/// Builds a hierarchical [`ArchiveTree`] from `entries` of an archive
	/// labeled `format_label` whose raw container size is `archive_bytes`.
	///
	/// When a single-stream archive (such as gzip without an embedded `FNAME`)
	/// has an empty normalized entry path, `fallback_name` supplies the entry's
	/// displayed file name.
	pub fn build(
		format_label: impl Into<String>,
		entries: &[Entry],
		archive_bytes: u64,
		fallback_name: Option<&str>,
	) -> Self {
		let mut roots: Vec<ArchiveNode> = Vec::new();
		let single_stream = entries.len() == 1;
		for entry in entries {
			let mut norm = normalize_path(&entry.path);
			if norm.is_empty() {
				if single_stream && entry.kind != EntryKind::Directory {
					fallback_name
						.filter(|n| !n.is_empty())
						.unwrap_or("content")
						.clone_into(&mut norm);
				} else {
					continue;
				}
			}
			let segments: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
			if segments.is_empty() {
				continue;
			}
			insert_entry(&mut roots, &segments, 0, &norm, entry);
		}
		sort_and_rollup(&mut roots);
		let mut file_count = 0usize;
		let mut dir_count = 0usize;
		let mut total_size = 0u64;
		let mut compressed_sum = 0u64;
		let mut any_compressed = false;
		for node in &roots {
			collect_totals(
				node,
				&mut file_count,
				&mut dir_count,
				&mut total_size,
				&mut compressed_sum,
				&mut any_compressed,
			);
		}
		Self {
			format_label: format_label.into(),
			roots,
			file_count,
			dir_count,
			total_size,
			total_compressed: any_compressed.then_some(compressed_sum),
			archive_bytes,
		}
	}

	/// Effective compressed byte count used for summary display and savings
	/// ratio: the sum of per-entry compressed sizes when available, otherwise
	/// the container's raw size.
	#[must_use]
	pub fn effective_compressed(&self) -> u64 {
		self.total_compressed.unwrap_or(self.archive_bytes)
	}

	/// Overall space-savings percentage (`0..=100`), or `None` when the archive
	/// has zero uncompressed bytes.
	#[must_use]
	pub fn savings_percent(&self) -> Option<u32> {
		savings_percent(self.total_size, self.effective_compressed())
	}

	/// Initial set of expanded folder paths: auto-expands a lone top-level
	/// directory (common in source tarballs and bundled ZIPs).
	#[must_use]
	pub fn default_expanded(&self) -> HashSet<String> {
		let mut expanded = HashSet::default();
		if self.roots.len() == 1 && self.roots[0].kind == EntryKind::Directory {
			expanded.insert(self.roots[0].path.clone());
		}
		expanded
	}

	/// Produces the visible flattened rows of the tree given the set of
	/// `expanded` directory paths and an optional case-insensitive substring
	/// `filter`.
	///
	/// When `filter` is non-empty, only entries whose path matches (and their
	/// ancestor directories, automatically expanded) are returned.
	#[must_use]
	pub fn visible_rows<'a>(
		&'a self,
		expanded: &HashSet<String>,
		filter: &str,
	) -> Vec<VisibleRow<'a>> {
		let needle = filter.trim().to_ascii_lowercase();
		let mut rows = Vec::new();
		if needle.is_empty() {
			flatten_unfiltered(&self.roots, 0, expanded, &mut rows);
		} else {
			flatten_filtered(&self.roots, 0, &needle, &mut rows);
		}
		rows
	}
}

/// Inserts `entry` (whose normalized path is `full_path`) into `siblings` at
/// `segments[depth]`, synthesizing intermediate directory nodes as needed.
fn insert_entry(
	siblings: &mut Vec<ArchiveNode>,
	segments: &[&str],
	depth: usize,
	full_path: &str,
	entry: &Entry,
) {
	let seg = segments[depth];
	let is_last = depth + 1 == segments.len();
	let prefix = if is_last {
		full_path.to_owned()
	} else {
		segments[..=depth].join("/")
	};
	if !is_last {
		let idx = if let Some(idx) = siblings
			.iter()
			.position(|n| n.kind == EntryKind::Directory && n.name == seg)
		{
			idx
		} else {
			siblings.push(ArchiveNode {
				name:        seg.to_owned(),
				path:        prefix,
				kind:        EntryKind::Directory,
				size:        0,
				compressed:  None,
				file_count:  0,
				method:      None,
				encrypted:   false,
				link_target: None,
				children:    Vec::new(),
			});
			siblings.len() - 1
		};
		insert_entry(&mut siblings[idx].children, segments, depth + 1, full_path, entry);
		return;
	}
	if entry.kind == EntryKind::Directory {
		if let Some(existing) = siblings
			.iter_mut()
			.find(|n| n.kind == EntryKind::Directory && n.name == seg)
		{
			existing.encrypted |= entry.encrypted;
		} else {
			siblings.push(ArchiveNode {
				name:        seg.to_owned(),
				path:        prefix,
				kind:        EntryKind::Directory,
				size:        0,
				compressed:  None,
				file_count:  0,
				method:      None,
				encrypted:   entry.encrypted,
				link_target: None,
				children:    Vec::new(),
			});
		}
		return;
	}
	let node = ArchiveNode {
		name:        seg.to_owned(),
		path:        prefix,
		kind:        entry.kind,
		size:        entry.size,
		compressed:  entry.compressed,
		file_count:  1,
		method:      Some(entry.method.label().into_owned()),
		encrypted:   entry.encrypted,
		link_target: entry.link_target.clone(),
		children:    Vec::new(),
	};
	if let Some(existing) = siblings
		.iter_mut()
		.find(|n| n.kind != EntryKind::Directory && n.name == seg)
	{
		*existing = node;
	} else {
		siblings.push(node);
	}
}

/// Recursively sorts children (directories before files, ASCII
/// case-insensitive) and aggregates directory sizes, counts, and encryption.
fn sort_and_rollup(nodes: &mut [ArchiveNode]) {
	for node in nodes.iter_mut() {
		if node.kind == EntryKind::Directory {
			sort_and_rollup(&mut node.children);
			let mut size = 0u64;
			let mut compressed = 0u64;
			let mut any_compressed = false;
			let mut files = 0usize;
			let mut encrypted = node.encrypted;
			for child in &node.children {
				size = size.saturating_add(child.size);
				if let Some(c) = child.compressed {
					compressed = compressed.saturating_add(c);
					any_compressed = true;
				}
				files = files.saturating_add(child.file_count);
				encrypted |= child.encrypted;
			}
			node.size = size;
			node.compressed = any_compressed.then_some(compressed);
			node.file_count = files;
			node.encrypted = encrypted;
		}
	}
	nodes.sort_by(|a, b| {
		let a_dir = a.kind != EntryKind::Directory;
		let b_dir = b.kind != EntryKind::Directory;
		a_dir
			.cmp(&b_dir)
			.then_with(|| {
				a.name
					.to_ascii_lowercase()
					.cmp(&b.name.to_ascii_lowercase())
			})
			.then_with(|| a.name.cmp(&b.name))
	});
}

/// Accumulates top-level totals across the built tree.
fn collect_totals(
	node: &ArchiveNode,
	file_count: &mut usize,
	dir_count: &mut usize,
	total_size: &mut u64,
	compressed_sum: &mut u64,
	any_compressed: &mut bool,
) {
	if node.kind == EntryKind::Directory {
		*dir_count += 1;
		for child in &node.children {
			collect_totals(child, file_count, dir_count, total_size, compressed_sum, any_compressed);
		}
	} else {
		*file_count += 1;
		*total_size = total_size.saturating_add(node.size);
		if let Some(c) = node.compressed {
			*compressed_sum = compressed_sum.saturating_add(c);
			*any_compressed = true;
		}
	}
}

/// Appends visible rows when no filter is active.
fn flatten_unfiltered<'a>(
	nodes: &'a [ArchiveNode],
	depth: usize,
	expanded: &HashSet<String>,
	out: &mut Vec<VisibleRow<'a>>,
) {
	for node in nodes {
		let is_dir = node.kind == EntryKind::Directory;
		let open = is_dir && expanded.contains(&node.path);
		out.push(VisibleRow { node, depth, expanded: open });
		if open {
			flatten_unfiltered(&node.children, depth + 1, expanded, out);
		}
	}
}

/// Appends visible rows matching `needle` (already lowercased), auto-expanding
/// ancestor directories of matching entries. Returns whether any node in
/// `nodes` matched.
fn flatten_filtered<'a>(
	nodes: &'a [ArchiveNode],
	depth: usize,
	needle: &str,
	out: &mut Vec<VisibleRow<'a>>,
) -> bool {
	let mut matched_any = false;
	for node in nodes {
		let self_match = node.path.to_ascii_lowercase().contains(needle);
		if node.kind == EntryKind::Directory {
			let start = out.len();
			out.push(VisibleRow { node, depth, expanded: true });
			let child_match = flatten_filtered(&node.children, depth + 1, needle, out);
			if self_match || child_match {
				matched_any = true;
			} else {
				out.truncate(start);
			}
		} else if self_match {
			out.push(VisibleRow { node, depth, expanded: false });
			matched_any = true;
		}
	}
	matched_any
}

/// Computes integer space-savings percentage (`0..=100`), or `None` when
/// `uncompressed == 0`.
#[must_use]
pub fn savings_percent(uncompressed: u64, compressed: u64) -> Option<u32> {
	if uncompressed == 0 {
		return None;
	}
	if compressed >= uncompressed {
		return Some(0);
	}
	let saved = uncompressed - compressed;
	let pct = (u128::from(saved) * 100 + u128::from(uncompressed) / 2) / u128::from(uncompressed);
	Some(u32::try_from(pct.min(100)).unwrap_or(100))
}

/// Formats a single file entry's ratio and compression method (e.g.
/// `"64% · Deflate"` or `"Stored"`).
#[must_use]
pub fn format_entry_method(
	uncompressed: u64,
	compressed: Option<u64>,
	method: Option<&str>,
) -> String {
	let ratio = compressed.and_then(|c| savings_percent(uncompressed, c));
	match (ratio, method) {
		(Some(pct), Some(m)) if pct > 0 => format!("{pct}% · {m}"),
		(_, Some(m)) => m.to_owned(),
		(Some(pct), None) if pct > 0 => format!("{pct}%"),
		_ => String::new(),
	}
}

/// Derives a fallback inner filename for single-file compressed streams
/// (e.g. `"notes.txt.gz"` -> `"notes.txt"`).
fn fallback_stream_name(archive_name: &str) -> Option<String> {
	let file = archive_name
		.rsplit(['/', '\\'])
		.next()
		.unwrap_or(archive_name);
	let (stem, ext) = file.rsplit_once('.')?;
	if stem.is_empty() {
		return None;
	}
	let lower = ext.to_ascii_lowercase();
	matches!(lower.as_str(), "gz" | "gzip" | "bz2" | "xz" | "zst" | "z" | "lzma")
		.then(|| stem.to_owned())
}

/// Formats a localized file count string (`"1 file"` / `"{count} files"`).
fn format_file_count(count: usize) -> String {
	if count == 1 {
		tr!("data_archive.file_one").into_owned()
	} else {
		tr!("data_archive.files_count", count = count)
	}
}

/// Why opening an archive or extracting an entry failed.
#[derive(Clone, Debug)]
enum ArchiveFailure {
	/// Archive or entry requires a password (with an optional error detail when
	/// a password was already attempted).
	PasswordRequired(Option<String>),
	/// Any other open/extraction failure.
	Error(String),
}

/// What the password prompt is currently unlocking.
#[derive(Clone, Debug)]
enum PasswordTarget {
	/// Unlocking the entire archive container (e.g. encrypted central
	/// directory / headers).
	Archive,
	/// Unlocking a specific entry the user clicked to open.
	Entry { path: String, display_name: String },
}

/// State of the inline password prompt bar/card.
#[derive(Clone, Debug)]
struct PasswordPrompt {
	/// What submitting the password will retry.
	target: PasswordTarget,
	/// Error detail from a previous failed unlock attempt, if any.
	error:  Option<String>,
}

/// Result returned by [`ExtractTask`].
struct ExtractResult {
	/// Archive-internal path requested.
	path:         String,
	/// File name passed to [`EditorHost::open_attachment`].
	display_name: String,
	/// Extracted bytes or failure reason.
	outcome:      Result<Arc<[u8]>, ArchiveFailure>,
}

/// Interactive archive explorer shown in [`stencil_code::Mode::Archive`].
pub struct ArchiveView {
	/// Block id for host callbacks ([`EditorHost::editor`],
	/// [`EditorHost::open_attachment`]).
	id:           u64,
	/// `div.ed-arch`: focusable root.
	root:         NodeId,
	/// `.ed-arch-head`: summary bar (format badge, stats, filter input).
	head:         NodeId,
	/// `.ed-arch-fmt`: format badge node.
	fmt_el:       NodeId,
	/// `.ed-arch-stats`: summary stats container.
	stats_el:     NodeId,
	/// `input.ed-arch-filter`: substring filter input.
	filter_in:    NodeId,
	/// Container for the password prompt bar/card.
	pw_host:      NodeId,
	/// Container for extraction error banners.
	banner_host:  NodeId,
	/// Column header row (`.ed-arch-cols`).
	cols:         NodeId,
	/// Scrollable entry tree container (`.ed-arch-tree`).
	tree_el:      NodeId,
	/// Waker handed to background workers.
	waker:        Wake,
	/// Archive bytes currently loaded.
	bytes:        Option<Arc<[u8]>>,
	/// Archive file path/name used for format detection.
	name:         String,
	/// Last password entered by the user for this archive.
	password:     Option<String>,
	/// Active password prompt, when an encrypted archive/entry needs one.
	pw_prompt:    Option<PasswordPrompt>,
	/// Password `<input>` node while [`Self::pw_prompt`] is shown.
	pw_input:     Option<NodeId>,
	/// Parsed archive tree once loaded.
	tree:         Option<ArchiveTree>,
	/// Expanded directory paths.
	expanded:     HashSet<String>,
	/// Active filter substring.
	filter:       String,
	/// Open/list worker in flight.
	reading:      Option<work::Handle<Result<ArchiveTree, ArchiveFailure>>>,
	/// Entry extraction worker in flight (`(entry_path, handle)`).
	extracting:   Option<(String, work::Handle<ExtractResult>)>,
	/// Non-password extraction error shown in [`Self::banner_host`].
	banner_error: Option<String>,
}

impl ArchiveView {
	/// Mounts an empty archive view for block `id` into `parent`.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, waker: Wake) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-arch" tabindex="0" role="region" aria-label={tr!("data_archive.region")}>
				<div ref=head class="ed-arch-head ed-off">
					<span ref=fmt_el class="ed-arch-fmt"/>
					<div ref=stats_el class="ed-arch-stats"/>
					<input ref=filter_in class="ed-arch-filter" type="search" autocomplete="off"
						spellcheck="false"
						placeholder={tr!("data_archive.filter_placeholder")}
						aria-label={tr!("data_archive.filter_label")}/>
				</div>
				<div ref=pw_host class="ed-off"/>
				<div ref=banner_host class="ed-off"/>
				<div ref=cols class="ed-arch-cols ed-off" aria-hidden="true">
					<span class="ed-arch-col-name">{tr!("data_archive.col_name")}</span>
					<span class="ed-arch-col-size">{tr!("data_archive.col_size")}</span>
					<span class="ed-arch-col-packed">{tr!("data_archive.col_packed")}</span>
					<span class="ed-arch-col-method">{tr!("data_archive.col_method")}</span>
				</div>
				<div ref=tree_el class="ed-arch-tree" role="tree" aria-label={tr!("data_archive.region")}/>
			</div>
		);
		let filter_node = r.filter_in;
		ui.on(filter_node, EventKind::Input, move |app: &mut A, _| {
			let Some(EditorMut { ui, view, .. }) = app.editor(id) else {
				return;
			};
			let query = ui.input_value(filter_node).to_owned();
			if let Some(archive) = view.archive_mut() {
				archive.set_filter(ui, query);
			}
		});
		Self {
			id,
			root: r.root,
			head: r.head,
			fmt_el: r.fmt_el,
			stats_el: r.stats_el,
			filter_in: r.filter_in,
			pw_host: r.pw_host,
			banner_host: r.banner_host,
			cols: r.cols,
			tree_el: r.tree_el,
			waker,
			bytes: None,
			name: String::new(),
			password: None,
			pw_prompt: None,
			pw_input: None,
			tree: None,
			expanded: HashSet::default(),
			filter: String::new(),
			reading: None,
			extracting: None,
			banner_error: None,
		}
	}

	/// `.ed-arch`.
	#[must_use]
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Whether no listing or extraction worker is currently running.
	#[must_use]
	pub const fn settled(&self) -> bool {
		self.reading.is_none() && self.extracting.is_none()
	}

	/// Parsed archive tree once loaded.
	#[must_use]
	pub const fn tree(&self) -> Option<&ArchiveTree> {
		self.tree.as_ref()
	}

	/// Whether a password unlock prompt is currently shown.
	#[must_use]
	pub const fn password_prompt_visible(&self) -> bool {
		self.pw_prompt.is_some()
	}

	/// One-line summary for the file toolbar's facts slot.
	#[must_use]
	pub fn summary(&self) -> String {
		let Some(tree) = &self.tree else {
			return String::new();
		};
		let count = format_file_count(tree.file_count);
		let size = human_size(tree.total_size);
		format!("{} · {count} · {size}", tree.format_label)
	}

	/// Loads archive `bytes` named `name` on a background worker. No-op when
	/// the same bytes and name are already shown.
	pub fn show<A: EditorHost>(&mut self, ui: &mut Ui<A>, bytes: &Arc<[u8]>, name: &str) {
		if self.bytes.as_ref().is_some_and(|b| Arc::ptr_eq(b, bytes)) && self.name == name {
			return;
		}
		self.clear(ui);
		self.bytes = Some(Arc::clone(bytes));
		name.clone_into(&mut self.name);
		self.spawn_open(ui);
	}

	/// Per frame: polls listing and extraction workers and updates the DOM when
	/// results land. Returns whether more frames are needed.
	pub fn tick<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> bool {
		let mut busy = false;
		if let Some(reading) = &self.reading {
			let mut out = None;
			let done = reading.drain(|res| out = Some(res));
			match out {
				Some(Ok(tree)) => {
					self.reading = None;
					ui.remove_class(self.root, "loading");
					self.pw_prompt = None;
					self.pw_input = None;
					self.expanded = tree.default_expanded();
					self.tree = Some(tree);
					self.render_all(ui);
				},
				Some(Err(ArchiveFailure::PasswordRequired(detail))) => {
					self.reading = None;
					ui.remove_class(self.root, "loading");
					self.pw_prompt =
						Some(PasswordPrompt { target: PasswordTarget::Archive, error: detail });
					self.render_all(ui);
				},
				Some(Err(ArchiveFailure::Error(message))) => {
					self.reading = None;
					self.fail(ui, &message);
				},
				None if done => {
					self.reading = None;
					self.fail(ui, &tr!("data_archive.read_stopped"));
				},
				None => busy = true,
			}
		}
		if let Some((_, extracting)) = &self.extracting {
			let mut out = None;
			let done = extracting.drain(|res| out = Some(res));
			match out {
				Some(result) => {
					self.extracting = None;
					match result.outcome {
						Ok(bytes) => {
							self.banner_error = None;
							if matches!(
								self.pw_prompt.as_ref().map(|p| &p.target),
								Some(PasswordTarget::Entry { path, .. }) if *path == result.path
							) {
								self.pw_prompt = None;
								self.pw_input = None;
							}
							self.render_pw_prompt(ui);
							self.render_banner(ui);
							self.render_rows(ui);
							let id = self.id;
							let name = result.display_name;
							ui.after(0.0, move |app: &mut A| {
								app.open_attachment(id, &name, bytes);
							});
						},
						Err(ArchiveFailure::PasswordRequired(detail)) => {
							self.banner_error = None;
							self.pw_prompt = Some(PasswordPrompt {
								target: PasswordTarget::Entry {
									path:         result.path,
									display_name: result.display_name,
								},
								error:  detail,
							});
							self.render_pw_prompt(ui);
							self.render_banner(ui);
							self.render_rows(ui);
						},
						Err(ArchiveFailure::Error(detail)) => {
							let title =
								tr!("data_archive.extract_failed", name = result.display_name.as_str());
							self.banner_error = Some(format!("{title}: {detail}"));
							self.render_banner(ui);
							self.render_rows(ui);
						},
					}
				},
				None if done => {
					self.extracting = None;
					self.render_rows(ui);
				},
				None => busy = true,
			}
		}
		busy
	}

	/// Toggles expansion of the directory at `path` and re-renders the visible
	/// tree rows.
	pub fn toggle_dir<A: EditorHost>(&mut self, ui: &mut Ui<A>, path: &str) {
		if !self.expanded.remove(path) {
			self.expanded.insert(path.to_owned());
		}
		self.render_rows(ui);
	}

	/// Updates the substring filter and re-renders the visible tree rows.
	pub fn set_filter<A: EditorHost>(&mut self, ui: &mut Ui<A>, query: String) {
		if self.filter == query {
			return;
		}
		self.filter = query;
		self.render_rows(ui);
	}

	/// Starts extracting the file entry at `path` (display name `display_name`)
	/// on a background worker so [`Self::tick`] can pass its bytes to
	/// [`EditorHost::open_attachment`].
	pub fn open_entry<A: EditorHost>(&mut self, ui: &mut Ui<A>, path: &str, display_name: &str) {
		if self.extracting.is_some() {
			return;
		}
		let Some(bytes) = self.bytes.clone() else {
			return;
		};
		self.banner_error = None;
		self.render_banner(ui);
		let handle = work::spawn(
			ExtractTask {
				bytes,
				archive_name: self.name.clone(),
				entry_path: path.to_owned(),
				display_name: display_name.to_owned(),
				password: self.password.clone(),
				locale: stencil_i18n::active_locale(),
				done: false,
			},
			self.waker.clone(),
		);
		self.extracting = Some((path.to_owned(), handle));
		self.render_rows(ui);
	}

	/// Stores `password` and retries unlocking the archive or pending entry.
	pub fn submit_password<A: EditorHost>(&mut self, ui: &mut Ui<A>, password: String) {
		if password.is_empty() {
			return;
		}
		self.password = Some(password);
		let target = self
			.pw_prompt
			.as_ref()
			.map_or(PasswordTarget::Archive, |p| p.target.clone());
		match target {
			PasswordTarget::Archive => self.spawn_open(ui),
			PasswordTarget::Entry { path, display_name } => {
				self.open_entry(ui, &path, &display_name);
			},
		}
	}

	/// Dismisses any visible extraction error banner.
	fn dismiss_banner<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		self.banner_error = None;
		self.render_banner(ui);
	}

	/// Spawns the archive listing worker with the current bytes and password.
	fn spawn_open<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let Some(bytes) = self.bytes.clone() else {
			return;
		};
		self.reading = Some(work::spawn(
			OpenTask {
				bytes,
				name: self.name.clone(),
				password: self.password.clone(),
				locale: stencil_i18n::active_locale(),
				done: false,
			},
			self.waker.clone(),
		));
		ui.add_class(self.root, "loading");
		ui.remove_class(self.root, "failed");
	}

	/// Resets view state before showing a different archive.
	fn clear<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.reading = None;
		self.extracting = None;
		self.tree = None;
		self.password = None;
		self.pw_prompt = None;
		self.pw_input = None;
		self.banner_error = None;
		self.expanded.clear();
		self.filter.clear();
		ui.set_input_value(self.filter_in, "");
		ui.clear_children(self.fmt_el);
		ui.clear_children(self.stats_el);
		ui.clear_children(self.pw_host);
		ui.clear_children(self.banner_host);
		ui.clear_children(self.tree_el);
		ui.add_class(self.head, "ed-off");
		ui.add_class(self.pw_host, "ed-off");
		ui.add_class(self.banner_host, "ed-off");
		ui.add_class(self.cols, "ed-off");
		ui.remove_class(self.root, "loading");
		ui.remove_class(self.root, "failed");
	}

	/// Re-renders header, password prompt, banner, columns, and tree rows.
	fn render_all<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let has_tree = self.tree.is_some();
		ui.toggle_class(self.head, "ed-off", !has_tree);
		ui.toggle_class(self.cols, "ed-off", !has_tree);
		ui.toggle_class(self.tree_el, "ed-off", !has_tree);
		self.render_header(ui);
		self.render_pw_prompt(ui);
		self.render_banner(ui);
		self.render_rows(ui);
	}

	/// Populates the summary header bar from [`Self::tree`].
	fn render_header<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.clear_children(self.fmt_el);
		ui.clear_children(self.stats_el);
		let Some(tree) = &self.tree else {
			return;
		};
		ui!(ui, self.fmt_el => <i:box/>);
		ui.append_text(self.fmt_el, &tree.format_label);

		let count_text = format_file_count(tree.file_count);
		let size_text = human_size(tree.total_size);
		let packed_text = human_size(tree.effective_compressed());
		let size_pair = format!("{size_text} → {packed_text}");
		ui!(ui, self.stats_el => <span class="ed-arch-stat">{count_text}</span>);
		ui!(ui, self.stats_el => <span class="ed-arch-stat">{size_pair}</span>);
		if let Some(pct) = tree.savings_percent() {
			let ratio = tr!("data_archive.saved_ratio", pct = pct);
			ui!(ui, self.stats_el => <span class="ed-arch-stat ratio">{ratio}</span>);
		}
	}

	/// Populates the password prompt card (whole archive) or bar (single entry).
	fn render_pw_prompt<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		ui.clear_children(self.pw_host);
		self.pw_input = None;
		let Some(prompt) = &self.pw_prompt else {
			ui.add_class(self.pw_host, "ed-off");
			return;
		};
		ui.remove_class(self.pw_host, "ed-off");
		let is_card = self.tree.is_none();
		let subtitle = match &prompt.target {
			PasswordTarget::Archive => tr!("data_archive.password_prompt").into_owned(),
			PasswordTarget::Entry { display_name, .. } => {
				tr!("data_archive.password_entry_prompt", name = display_name.as_str())
			},
		};
		let error = prompt.error.clone();
		let id = self.id;
		let r = ui!(ui, self.pw_host =>
			<div class="ed-arch-pw" class:card={is_card} role="dialog" aria-label={tr!("data_archive.password_title")}>
				<span class="ed-arch-pw-ic"><i:lock/></span>
				<div ref=copy class="ed-arch-pw-copy">
					<div class="ed-arch-pw-t">{tr!("data_archive.password_title")}</div>
					<div class="ed-arch-pw-s">{subtitle}</div>
				</div>
				<div class="ed-arch-pw-form">
					<input ref=pw class="ed-arch-pw-in" type="password" autocomplete="off"
						placeholder={tr!("data_archive.password_placeholder")}
						aria-label={tr!("data_archive.password_placeholder")}
						on:keydown={move |app: &mut A, ev| {
							if ev.key == Some(Key::Enter) {
								ev.prevent();
								ev.stop();
								submit_password_input(app, id);
							}
						}}/>
					<button class="btn sm" type="button"
						on:click={move |app: &mut A, _| submit_password_input(app, id)}>
						{tr!("data_archive.unlock")}
					</button>
				</div>
			</div>
		);
		if let Some(err) = error {
			ui!(ui, r.copy => <div class="ed-arch-pw-s err" role="alert">{err}</div>);
		}
		self.pw_input = Some(r.pw);
		ui.focus(r.pw);
	}

	/// Populates the inline extraction-error banner when present.
	fn render_banner<A: EditorHost>(&self, ui: &mut Ui<A>) {
		ui.clear_children(self.banner_host);
		let Some(message) = &self.banner_error else {
			ui.add_class(self.banner_host, "ed-off");
			return;
		};
		ui.remove_class(self.banner_host, "ed-off");
		let id = self.id;
		ui!(ui, self.banner_host =>
			<div class="ed-arch-banner" role="alert">
				<i:warn/>
				<span class="ed-arch-banner-t">{message.clone()}</span>
				<button class="icon-btn" type="button" aria-label={tr!("file_actions.close")}
					on:click={move |app: &mut A, _| {
						if let Some(EditorMut { ui, view, .. }) = app.editor(id)
							&& let Some(archive) = view.archive_mut()
						{
							archive.dismiss_banner(ui);
						}
					}}>
					<i:x/>
				</button>
			</div>
		);
	}

	/// Rebuilds the visible rows inside [`Self::tree_el`].
	fn render_rows<A: EditorHost>(&self, ui: &mut Ui<A>) {
		ui.clear_children(self.tree_el);
		let Some(tree) = &self.tree else {
			return;
		};
		let rows = tree.visible_rows(&self.expanded, &self.filter);
		if rows.is_empty() {
			let msg = if self.filter.trim().is_empty() {
				tr!("data_archive.empty")
			} else {
				tr!("data_archive.no_matches")
			};
			ui!(ui, self.tree_el => <div class="ed-arch-empty">{msg}</div>);
			return;
		}
		let id = self.id;
		let busy_path = self.extracting.as_ref().map(|(p, _)| p.as_str());
		for row in rows {
			let node = row.node;
			let is_dir = node.kind == EntryKind::Directory;
			let is_busy = busy_path == Some(node.path.as_str());
			let size_text = human_size(node.size);
			let packed_text = node.compressed.map_or_else(String::new, human_size);
			let method_text = if is_dir {
				format_file_count(node.file_count)
			} else {
				format_entry_method(node.size, node.compressed, node.method.as_deref())
			};
			let path = node.path.clone();
			let display_name = node.name.clone();
			let name_label = node.name.clone();
			let link_label = node
				.link_target
				.as_ref()
				.map(|target| format!("→ {target}"));
			let encrypted = node.encrypted;
			let r = ui!(ui, self.tree_el =>
				<button class="ed-arch-row"
					class:dir={is_dir}
					class:file={!is_dir}
					class:encrypted={encrypted}
					class:busy={is_busy}
					type="button"
					role="treeitem"
					on:click={move |app: &mut A, _| {
						if let Some(EditorMut { ui, view, .. }) = app.editor(id)
							&& let Some(archive) = view.archive_mut()
						{
							if is_dir {
								archive.toggle_dir(ui, &path);
							} else {
								archive.open_entry(ui, &path, &display_name);
							}
						}
					}}>
					<span ref=lead class="ed-arch-lead">
						<span ref=chev class="ed-arch-chev" aria-hidden="true"/>
						<span ref=ic class="ed-arch-ic" aria-hidden="true"/>
						<span class="ed-arch-name">{name_label}</span>
					</span>
					<span class="ed-arch-size">{size_text}</span>
					<span class="ed-arch-packed">{packed_text}</span>
					<span class="ed-arch-method">{method_text}</span>
				</button>
			);
			#[expect(clippy::cast_precision_loss, reason = "tree depth in CSS px")]
			let indent = BASE_PAD_PX + row.depth as f32 * INDENT_PX;
			ui.style(r.root).set(P::PaddingLeft, Length::Px(indent));
			if is_dir {
				ui.set_attr(r.root, "aria-expanded", if row.expanded { "true" } else { "false" });
				let chevron = if row.expanded {
					Icon::Chev
				} else {
					Icon::ChevR
				};
				Component::<A>::mount(chevron, ui, r.chev);
				let folder_icon = Icon::for_entry(&node.name, IconEntry::Folder { open: row.expanded });
				Component::<A>::mount(folder_icon, ui, r.ic);
			} else {
				let file_icon = Icon::for_entry(&node.name, IconEntry::File { exec: false });
				Component::<A>::mount(file_icon, ui, r.ic);
			}
			if let Some(link) = link_label {
				ui!(ui, r.lead => <span class="ed-arch-link">{link}</span>);
			}
			if encrypted {
				let lock = ui!(ui, r.lead =>
					<span class="ed-arch-lock" title={tr!("data_archive.encrypted")} aria-label={tr!("data_archive.encrypted")}>
						<i:lock/>
					</span>
				)
				.root;
				let _ = lock;
			}
		}
	}

	/// Shows why the archive could not be opened.
	fn fail<A: 'static>(&self, ui: &mut Ui<A>, why: &str) {
		tracing::warn!(error = why, "cannot open archive");
		ui.remove_class(self.root, "loading");
		ui.add_class(self.root, "failed");
		ui.add_class(self.head, "ed-off");
		ui.add_class(self.pw_host, "ed-off");
		ui.add_class(self.banner_host, "ed-off");
		ui.add_class(self.cols, "ed-off");
		ui.remove_class(self.tree_el, "ed-off");
		ui.clear_children(self.tree_el);
		ui!(ui, self.tree_el =>
			<div class="ed-err" role="status">
				<span class="ed-err-ic"><i:box/></span>
				<div class="ed-err-t">{tr!("data_archive.read_failed")}</div>
				<div class="ed-err-s">{why.to_owned()}</div>
			</div>
		);
	}
}

/// Reads the password input of block `id`'s archive view and submits it.
fn submit_password_input<A: EditorHost>(app: &mut A, id: u64) {
	let Some(EditorMut { ui, view, .. }) = app.editor(id) else {
		return;
	};
	let Some(archive) = view.archive_mut() else {
		return;
	};
	let Some(input) = archive.pw_input else {
		return;
	};
	let password = ui.input_value(input).to_owned();
	archive.submit_password(ui, password);
}

/// Resolves the [`Format`] of `bytes` named `name`.
fn resolve_format(name: &str, bytes: &[u8]) -> Option<Format> {
	Format::from_name(name).or_else(|| Format::sniff(bytes))
}

/// Opens an archive from `bytes` (with an optional `password` when supported).
fn open_archive<'a>(
	bytes: &'a [u8],
	format: Format,
	limits: Limits,
	password: Option<&str>,
) -> Result<Archive<'a>, Error> {
	Archive::open_with_password(bytes, format, limits, password)
}

/// Reads `entry` from `archive` under `limits` (with an optional `password`
/// when supported).
fn read_archive_entry<'a>(
	archive: &Archive<'a>,
	entry: &Entry,
	limits: Limits,
	password: Option<&str>,
) -> Result<std::borrow::Cow<'a, [u8]>, Error> {
	archive.read_entry_with_password(entry, limits, password)
}

/// Classifies a `stencil_archive::Error` into password-required vs general
/// failure.
fn classify_error(err: Error, had_password: bool) -> ArchiveFailure {
	match err {
		Error::Encrypted(_) | Error::PasswordRequired => {
			ArchiveFailure::PasswordRequired(had_password.then(|| err.to_string()))
		},
		Error::WrongPassword => ArchiveFailure::PasswordRequired(Some(err.to_string())),
		other => ArchiveFailure::Error(other.to_string()),
	}
}

/// Background task that opens an archive and builds its [`ArchiveTree`].
struct OpenTask {
	/// Raw archive bytes.
	bytes:    Arc<[u8]>,
	/// Archive file name/path for format detection.
	name:     String,
	/// Optional password supplied by the user.
	password: Option<String>,
	/// Active locale of the view that spawned this task.
	locale:   stencil_i18n::Locale,
	/// Published flag.
	done:     bool,
}

impl work::Task for OpenTask {
	type Out = Result<ArchiveTree, ArchiveFailure>;

	fn run(&mut self, _budget: &work::Budget, out: &mut Vec<Self::Out>) -> bool {
		if !self.done {
			self.done = true;
			let res = stencil_i18n::with_locale(self.locale.clone(), || {
				let Some(format) = resolve_format(&self.name, &self.bytes) else {
					return Err(ArchiveFailure::Error(
						tr!("data_archive.unsupported_format").into_owned(),
					));
				};
				let had_pw = self.password.is_some();
				let archive =
					open_archive(&self.bytes, format, Limits::DEFAULT, self.password.as_deref())
						.map_err(|err| classify_error(err, had_pw))?;
				let fallback = fallback_stream_name(&self.name);
				Ok(ArchiveTree::build(
					archive.format().label(),
					archive.entries(),
					self.bytes.len() as u64,
					fallback.as_deref(),
				))
			});
			out.push(res);
		}
		true
	}
}

/// Background task that extracts a single entry from an archive.
struct ExtractTask {
	/// Raw archive bytes.
	bytes:        Arc<[u8]>,
	/// Archive file name/path for format detection.
	archive_name: String,
	/// Normalized entry path inside the archive.
	entry_path:   String,
	/// File name passed to [`EditorHost::open_attachment`].
	display_name: String,
	/// Optional password supplied by the user.
	password:     Option<String>,
	/// Active locale of the view that spawned this task.
	locale:       stencil_i18n::Locale,
	/// Published flag.
	done:         bool,
}

impl work::Task for ExtractTask {
	type Out = ExtractResult;

	fn run(&mut self, _budget: &work::Budget, out: &mut Vec<Self::Out>) -> bool {
		if !self.done {
			self.done = true;
			let outcome = stencil_i18n::with_locale(self.locale.clone(), || {
				let Some(format) = resolve_format(&self.archive_name, &self.bytes) else {
					return Err(ArchiveFailure::Error(
						tr!("data_archive.unsupported_format").into_owned(),
					));
				};
				let had_pw = self.password.is_some();
				let archive =
					open_archive(&self.bytes, format, Limits::DEFAULT, self.password.as_deref())
						.map_err(|err| classify_error(err, had_pw))?;
				let entry = archive
					.find(&self.entry_path)
					.or_else(|| {
						(archive.entries().len() == 1)
							.then(|| archive.first())
							.flatten()
					})
					.ok_or_else(|| {
						ArchiveFailure::Error(Error::NotFound(self.entry_path.clone()).to_string())
					})?;
				let raw =
					read_archive_entry(&archive, entry, Limits::DEFAULT, self.password.as_deref())
						.map_err(|err| classify_error(err, had_pw))?;
				Ok(Arc::from(raw.as_ref()))
			});
			out.push(ExtractResult {
				path: self.entry_path.clone(),
				display_name: self.display_name.clone(),
				outcome,
			});
		}
		true
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use stencil_archive::{Method, zip::Builder};
	use stencil_code::{CodeHost, CodeMut, Kind, MenuContext, Mode};
	use stencil_textbuf::Transaction;
	use stencil_ui::{HasUi, css::Keyword as K};

	use super::*;
	use crate::{FileAction, FileView, SaveRequest, Status};

	struct TestApp {
		ui:          Ui<Self>,
		file:        Option<FileView>,
		attachments: Vec<(u64, String, Arc<[u8]>)>,
	}

	impl HasUi for TestApp {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl CodeHost for TestApp {
		fn code(&mut self, _id: u64, _slot: u32) -> Option<CodeMut<'_, Self>> {
			None
		}

		fn edited(&mut self, _id: u64, _tx: &Transaction) {}

		fn set_font_size(&mut self, _id: u64, _px: u16) {}

		fn menu(&mut self, _id: u64, _x: f32, _y: f32, _at: MenuContext) {}
	}

	impl EditorHost for TestApp {
		fn editor(&mut self, _id: u64) -> Option<EditorMut<'_, Self>> {
			Some(EditorMut { ui: &mut self.ui, view: self.file.as_mut()?, doc: None })
		}

		fn save(&mut self, _id: u64, _req: SaveRequest) {}

		fn mode(&mut self, _id: u64, _mode: Mode) {}

		fn action(&mut self, _id: u64, _action: FileAction) {}

		fn waker(&self) -> Wake {
			Wake::Noop
		}

		fn open_attachment(&mut self, id: u64, name: &str, bytes: Arc<[u8]>) {
			self.attachments.push((id, name.to_owned(), bytes));
		}
	}

	fn sample_zip() -> Vec<u8> {
		let repeated = b"hello archive world! ".repeat(64);
		Builder::new()
			.stored("z_readme.md", b"# Hello\n")
			.deflated("src/main.rs", &repeated)
			.stored("src/nested/util.rs", b"pub fn answer() -> u32 { 42 }\n")
			.stored("assets/logo.txt", b"LOGO")
			.stored("a_top.txt", b"top")
			.finish(b"")
	}

	fn mount_archive(name: &str, bytes: Vec<u8>) -> TestApp {
		let mut ui = Ui::new();
		stencil_kit::install(&mut ui, &[&stencil_theme_geist::GEIST]);
		stencil_kit::add_sheets(&mut ui, crate::SHEETS);
		ui.set_viewport(800.0, 600.0, 1.0);
		let body = ui.body();
		ui.style(body)
			.set(P::Display, K::Flex)
			.set(P::Height, 600.0);
		let mut file =
			FileView::mount(&mut ui, body, 7, Kind::Archive, Mode::Archive, false, Wake::Noop);
		let status = Status { path: name.to_owned(), ..Status::default() };
		file.status(&mut ui, &status, 0.0);
		let bytes = Arc::<[u8]>::from(bytes);
		file.show_bytes(&mut ui, &bytes);
		let mut app = TestApp { ui, file: Some(file), attachments: Vec::new() };
		settle(&mut app);
		app
	}

	fn settle(app: &mut TestApp) {
		let base = app.ui.now;
		for step in 0..400 {
			let now = base + f64::from(step) * 16.0;
			app.ui.update(now);
			let busy = {
				let file = app.file.as_mut().expect("mounted");
				let b = file.tick(&mut app.ui, None, now, true);
				file.fit(&mut app.ui, None);
				b
			};
			stencil_ui::run_callbacks(app);
			app.ui.update(now);
			let settled = app.file.as_ref().expect("mounted").media_settled();
			if settled && !busy && !app.ui.frame_callbacks_pending() {
				return;
			}
			std::thread::sleep(Duration::from_millis(5));
		}
		panic!("ArchiveView did not settle within timeout");
	}

	#[test]
	fn tree_builder_nests_sorts_dirs_first_computes_totals_and_filters() {
		let bytes = sample_zip();
		let archive = Archive::open_zip(&bytes, Limits::DEFAULT).unwrap();
		let tree =
			ArchiveTree::build(archive.format().label(), archive.entries(), bytes.len() as u64, None);

		assert_eq!(tree.format_label, "ZIP");
		assert_eq!(tree.file_count, 5);
		assert_eq!(tree.dir_count, 3); // assets, src, src/nested

		// Directories are sorted before files, then case-insensitively by name.
		let root_names: Vec<&str> = tree.roots.iter().map(|n| n.name.as_str()).collect();
		assert_eq!(root_names, vec!["assets", "src", "a_top.txt", "z_readme.md"]);
		assert_eq!(tree.roots[0].kind, EntryKind::Directory);
		assert_eq!(tree.roots[1].kind, EntryKind::Directory);
		assert_eq!(tree.roots[2].kind, EntryKind::File);

		// Nested folder inside `src` sorts before `main.rs`.
		let src = &tree.roots[1];
		let src_names: Vec<&str> = src.children.iter().map(|n| n.name.as_str()).collect();
		assert_eq!(src_names, vec!["nested", "main.rs"]);
		assert_eq!(src.file_count, 2);
		assert_eq!(src.children[0].children[0].path, "src/nested/util.rs");

		// Totals and compression savings ratio.
		let expected_uncompressed = 8 + (21 * 64) + 30 + 4 + 3;
		assert_eq!(tree.total_size, expected_uncompressed as u64);
		let compressed = tree.total_compressed.expect("zip tracks compressed size");
		assert!(compressed < tree.total_size);
		let pct = tree.savings_percent().expect("non-zero uncompressed");
		assert!(pct > 50 && pct <= 100, "unexpected savings: {pct}%");

		// Expanding folders reveals children; collapsed folders hide them.
		let mut expanded = HashSet::default();
		let collapsed_rows: Vec<&str> = tree
			.visible_rows(&expanded, "")
			.into_iter()
			.map(|r| r.node.path.as_str())
			.collect();
		assert_eq!(collapsed_rows, vec!["assets", "src", "a_top.txt", "z_readme.md"]);

		expanded.insert(String::from("src"));
		let open_src: Vec<(&str, usize)> = tree
			.visible_rows(&expanded, "")
			.into_iter()
			.map(|r| (r.node.path.as_str(), r.depth))
			.collect();
		assert_eq!(open_src, vec![
			("assets", 0),
			("src", 0),
			("src/nested", 1),
			("src/main.rs", 1),
			("a_top.txt", 0),
			("z_readme.md", 0),
		]);

		// Filtering auto-expands ancestor folders and matches case-insensitively.
		let filtered: Vec<&str> = tree
			.visible_rows(&HashSet::default(), "UTIL")
			.into_iter()
			.map(|r| r.node.path.as_str())
			.collect();
		assert_eq!(filtered, vec!["src", "src/nested", "src/nested/util.rs"]);
	}

	#[test]
	fn savings_and_entry_method_formatting() {
		assert_eq!(savings_percent(0, 0), None);
		assert_eq!(savings_percent(100, 100), Some(0));
		assert_eq!(savings_percent(100, 120), Some(0));
		assert_eq!(savings_percent(1000, 250), Some(75));
		assert_eq!(format_entry_method(1000, Some(250), Some("Deflate")), "75% · Deflate");
		assert_eq!(format_entry_method(100, Some(100), Some("Stored")), "Stored");
		assert_eq!(format_entry_method(0, Some(0), Some("Stored")), "Stored");
	}

	#[test]
	fn opening_entry_extracts_bytes_and_calls_open_attachment() {
		let mut app = mount_archive("bundle.zip", sample_zip());
		let file = app.file.as_ref().expect("file");
		assert!(file.media_settled());
		assert!(file.summary().contains("ZIP"));
		assert!(file.summary().contains("5 files"));

		{
			let archive = app.file.as_mut().unwrap().archive_mut().unwrap();
			archive.open_entry(&mut app.ui, "src/nested/util.rs", "util.rs");
		}
		settle(&mut app);

		assert_eq!(app.attachments.len(), 1);
		let (block_id, name, payload) = &app.attachments[0];
		assert_eq!(*block_id, 7);
		assert_eq!(name, "util.rs");
		assert_eq!(payload.as_ref(), b"pub fn answer() -> u32 { 42 }\n");
	}

	#[test]
	fn encrypted_entry_surfaces_password_prompt() {
		let encrypted_zip = Builder::new()
			.entry(b"secret.txt", b"classified", Method::Stored, 1)
			.finish(b"");
		let mut app = mount_archive("locked.zip", encrypted_zip);
		{
			let archive = app.file.as_mut().unwrap().archive_mut().unwrap();
			assert!(!archive.password_prompt_visible());
			archive.open_entry(&mut app.ui, "secret.txt", "secret.txt");
		}
		settle(&mut app);

		let archive = app.file.as_ref().unwrap().archive().unwrap();
		assert!(archive.password_prompt_visible());
		assert!(app.attachments.is_empty());
	}
}
