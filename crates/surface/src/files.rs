//! Links to files.
//!
//! A link whose target is a path (a Markdown link or an `href` span naming a
//! path or a `file://` URL, its `#L12` position aside; [`target`]) asks the
//! host what is there ([`Output::StatFile`], answered by
//! [`crate::View::file_stat`]). One to a file or a folder wears its icon
//! before its text, as the Files pane draws it: `.sf-file` or `.sf-dir` >
//! `i.sf-file-ic > svg.ico` first. Resting on a file's link previews its
//! lines in a hover card ([`crate::hovercard`]): the first [`LINES`], or
//! those around its line, read through the host ([`Output::ReadFile`], at
//! most [`HEAD_BYTES`]; [`head`]).
//!
//! Links reach the view that holds them as they are drawn: the `href` spans
//! [`crate::text`] draws and the links of `md` chunks are noted in their
//! document ([`note`], [`note_links`]), and each view takes its own after
//! its sync and fit ([`sweep`]). A view asks about each path once and keeps
//! the texts of its last [`KEEP`] previews.
//!
//! [`Output::StatFile`]: crate::Output::StatFile
//! [`Output::ReadFile`]: crate::Output::ReadFile

use std::{borrow::Cow, rc::Rc};

use stencil_hash::HashMap;
use stencil_icons::Entry;
use stencil_tern_icons::Icon;
use stencil_ui::{HasUi, NodeId, Tag, Ui};

use crate::{
	kinds::chips,
	view::{Cx, FileKind, ReadId, State},
};

/// Most bytes a preview reads of a file.
pub const HEAD_BYTES: u64 = 256 << 10;
/// Lines a preview shows.
pub const LINES: usize = 12;
/// Lines a preview shows before the linked one.
const BEFORE: u32 = 3;
/// Most characters of a line a preview keeps (the card clips long lines).
const LINE_CHARS: usize = 240;
/// Texts read for previews a view keeps.
const KEEP: usize = 8;

/// Links drawn since their views last swept ([`note`]).
#[derive(Default)]
struct Noted(Vec<NodeId>);

/// Notes link `el` for its view's next [`sweep`].
pub(crate) fn note<A: 'static>(ui: &mut Ui<A>, el: NodeId) {
	ui.ext::<Noted>().0.push(el);
}

/// Notes the Markdown links (`a[href]`) under `root`, a chunk just drawn.
pub(crate) fn note_links<A: 'static>(ui: &mut Ui<A>, root: NodeId) {
	let mut stack = vec![root];
	let mut links = Vec::new();
	while let Some(n) = stack.pop() {
		if ui.node(n).tag() == Some(Tag::A) && ui.attr(n, "href").is_some() {
			links.push(n);
		}
		stack.extend_from_slice(ui.children(n));
	}
	if !links.is_empty() {
		ui.ext::<Noted>().0.extend(links);
	}
}

/// The target of link `el`: an `a`'s `href`, an `href` span's
/// (`.sf-link`) `data-href`.
pub(crate) fn href<A: 'static>(ui: &Ui<A>, el: NodeId) -> Option<Cow<'_, str>> {
	let attr = if ui.node(el).tag() == Some(Tag::A) {
		"href"
	} else if ui.has_class(el, "sf-link") {
		"data-href"
	} else {
		return None;
	};
	ui.attr(el, attr)?.text()
}

/// Whether link target `href` names a path ([`target`]).
pub(crate) fn names_path(href: &str) -> bool {
	let path = href.split('#').next().unwrap_or(href);
	!path.is_empty() && (path.starts_with("file:") || !scheme(path))
}

/// Link target `href` as the host is asked about it: the path (a
/// `file://` URL as written, any other path percent-decoded) and the line
/// its `#L12` position names. `None` for an address (`https:`, `mailto:`),
/// an in-page `#anchor` or nothing.
pub(crate) fn target(href: &str) -> Option<(String, Option<u32>)> {
	if !names_path(href) {
		return None;
	}
	let (path, fragment) = href
		.split_once('#')
		.map_or((href, None), |(path, fragment)| (path, Some(fragment)));
	let path = if path.starts_with("file:") {
		path.to_owned()
	} else {
		stencil_encoding::percent::decode_str_lossy(path).into_owned()
	};
	let line = fragment
		.and_then(|f| f.strip_prefix('L'))
		.and_then(|f| {
			f[..f.find(|c: char| !c.is_ascii_digit()).unwrap_or(f.len())]
				.parse()
				.ok()
		})
		.filter(|&line| line > 0);
	Some((path, line))
}

/// Whether `text` starts with a URL scheme (`https:`, `mailto:`), which a
/// Windows drive (`C:`) or a path does not.
fn scheme(text: &str) -> bool {
	text.split_once(':').is_some_and(|(scheme, _)| {
		scheme.len() > 1
			&& scheme.starts_with(|c: char| c.is_ascii_alphabetic())
			&& scheme
				.chars()
				.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-'))
	})
}

/// Path `path` (a [`target`]) as a person reads it: a `file://` URL's path
/// decoded, without the URL's host.
pub(crate) fn readable(path: &str) -> Cow<'_, str> {
	let Some(rest) = path.strip_prefix("file://") else {
		return Cow::Borrowed(path);
	};
	// `file://host/path` names `/path` on that host.
	let rest = if rest.starts_with('/') {
		rest
	} else {
		rest.find('/').map_or("", |i| &rest[i..])
	};
	stencil_encoding::percent::decode_str_lossy(rest)
}

/// The icon of what is at `path` (a [`target`]), as the Files pane draws
/// it; `None` for nothing there.
pub(crate) fn icon(path: &str, kind: FileKind) -> Option<Icon> {
	let entry = match kind {
		FileKind::File => Entry::File { exec: false },
		FileKind::Dir => Entry::Folder { open: false },
		FileKind::Missing => return None,
	};
	let path = readable(path);
	let path = path.trim_end_matches(['/', '\\']);
	let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
	Some(Icon::from(stencil_icons::Icon::for_entry(name, entry)))
}

/// What a view knows of the paths its links name (see the module docs).
#[derive(Default)]
pub(crate) struct Files {
	/// Each path asked about: what it is, `None` until the host answers.
	kinds:    HashMap<String, Option<FileKind>>,
	/// Stats under way: the path each asks about.
	stats:    HashMap<ReadId, String>,
	/// Links waiting for their path's answer.
	waiting:  Vec<(NodeId, String)>,
	/// Answers came since the waiting links were looked at.
	answered: bool,
	/// The texts read for previews, by path, the newest last.
	heads:    Vec<(String, Head)>,
}

/// A preview's text ([`head`]).
#[derive(Clone)]
pub(crate) enum Head {
	/// The host reads it.
	Reading(ReadId),
	/// What it read.
	Text(Rc<str>),
	/// The file could not be read.
	Unreadable,
}

impl Files {
	/// Takes stat `id`'s answer ([`crate::View::file_stat`]).
	pub(crate) fn answer(&mut self, id: ReadId, kind: FileKind) {
		if let Some(path) = self.stats.remove(&id) {
			self.kinds.insert(path, Some(kind));
			self.answered = true;
		}
	}
}

/// Asks about the links noted in this view since the last sweep and gives
/// those whose answers came their icon; true when the DOM changed.
pub(crate) fn sweep<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let mut changed = false;
	// Looked at before it is taken: taking it marks the document changed.
	if cx.ui.ext_ref::<Noted>().is_some_and(|n| !n.0.is_empty()) {
		let noted = std::mem::take(&mut cx.ui.ext::<Noted>().0);
		let mut others = Vec::new();
		for el in noted {
			if !cx.ui.contains(el) {
				continue;
			}
			if cx
				.ui
				.inclusive_ancestors(el)
				.any(|a| cx.st.regions.contains(&a))
			{
				changed |= link(cx.ui, cx.st, el);
			} else if cx.ui.is_attached(el) {
				// Another view's: its own sweep takes it.
				others.push(el);
			}
		}
		if !others.is_empty() {
			cx.ui.ext::<Noted>().0.extend(others);
		}
	}
	let files = &mut cx.st.resources.files;
	if std::mem::take(&mut files.answered) {
		for (el, path) in std::mem::take(&mut files.waiting) {
			if !cx.ui.contains(el) {
				continue;
			}
			match files.kinds.get(&path) {
				Some(Some(kind)) => changed |= decorate(cx.ui, el, &path, *kind),
				Some(None) => files.waiting.push((el, path)),
				None => {},
			}
		}
	}
	changed
}

/// Gives link `el` the icon of what its target is, asking the host when
/// that is not known yet; true when it drew one.
fn link<A: 'static>(ui: &mut Ui<A>, st: &mut State, el: NodeId) -> bool {
	let Some((path, _)) = href(ui, el).and_then(|href| target(&href)) else {
		return false;
	};
	match st.resources.files.kinds.get(&path) {
		Some(Some(kind)) => return decorate(ui, el, &path, *kind),
		Some(None) => {},
		None => {
			let id = st.stat_file(&path);
			let files = &mut st.resources.files;
			files.stats.insert(id, path.clone());
			files.kinds.insert(path.clone(), None);
		},
	}
	st.resources.files.waiting.push((el, path));
	false
}

/// Puts the icon of what `path` is ([`icon`]) first in link `el`, once;
/// true when it drew one.
fn decorate<A: 'static>(ui: &mut Ui<A>, el: NodeId, path: &str, kind: FileKind) -> bool {
	let Some(glyph) = icon(path, kind) else {
		return false;
	};
	let first = ui.children(el).first().copied();
	if first.is_some_and(|c| ui.has_class(c, "sf-file-ic")) {
		return false;
	}
	ui.add_class(
		el,
		if kind == FileKind::Dir {
			"sf-dir"
		} else {
			"sf-file"
		},
	);
	let ic = ui.create(Tag::I);
	ui.add_class(ic, "sf-file-ic");
	ui.insert_before(el, ic, first);
	chips::append_icon(ui, ic, glyph);
	true
}

/// The text a preview of `path` shows, asked of the host the first time
/// ([`HEAD_BYTES`] of it).
pub(crate) fn head(st: &mut State, path: &str) -> Head {
	let at = st.resources.files.heads.iter().position(|(p, _)| p == path);
	let head = match at {
		Some(at) => st.resources.files.heads.remove(at).1,
		None => Head::Reading(st.read_file(path, Some(HEAD_BYTES))),
	};
	let head = match head {
		Head::Reading(id) => match st.take_read(id) {
			Some(Ok(text)) => Head::Text(Rc::from(text)),
			Some(Err(_)) => Head::Unreadable,
			None => Head::Reading(id),
		},
		known => known,
	};
	let shown = head.clone();
	let heads = &mut st.resources.files.heads;
	heads.push((path.to_owned(), head));
	if heads.len() > KEEP
		&& let (_, Head::Reading(id)) = heads.remove(0)
	{
		// Its text, if it came, is nobody's now.
		st.take_read(id);
	}
	shown
}

/// The lines a preview of `text` shows: [`LINES`] from a few before `line`,
/// else from the first, and the first one's number. `None` for binary text
/// or no lines there.
pub(crate) fn excerpt(text: &str, line: Option<u32>) -> Option<(u32, Vec<String>)> {
	if text.contains('\0') {
		return None;
	}
	let first = line.map_or(1, |line| line.saturating_sub(BEFORE).max(1));
	let lines: Vec<String> = text
		.lines()
		.skip(first as usize - 1)
		.take(LINES)
		.map(|line| line.chars().take(LINE_CHARS).collect())
		.collect();
	(!lines.is_empty()).then_some((first, lines))
}

#[cfg(test)]
mod tests {
	use std::fmt::Write as _;

	use super::*;

	#[test]
	fn targets_are_paths_and_file_urls_with_their_line() {
		assert_eq!(target("src/a.rs#L12C4"), Some(("src/a.rs".into(), Some(12))));
		assert_eq!(target("src/100%25.md#L10-L20"), Some(("src/100%.md".into(), Some(10))));
		assert_eq!(
			target("file:///tmp/a%20b.rs"),
			Some(("file:///tmp/a%20b.rs".into(), None)),
			"a URL as written: the host reads it"
		);
		assert_eq!(target(r"C:\x\a.rs"), Some((r"C:\x\a.rs".into(), None)), "a drive is no scheme");
		assert_eq!(target("https://x.dev/a.rs"), None);
		assert_eq!(target("mailto:me@x.dev"), None);
		assert_eq!(target("#usage"), None);
		assert_eq!(target("a.rs#L0"), Some(("a.rs".into(), None)));
	}

	#[test]
	fn a_file_url_reads_as_its_decoded_path_without_its_host() {
		assert_eq!(readable("file:///tmp/a%20b.rs"), "/tmp/a b.rs");
		assert_eq!(readable("file://mac/Users/me/a.rs"), "/Users/me/a.rs");
		assert_eq!(readable("src/a.rs"), "src/a.rs");
	}

	#[test]
	fn an_excerpt_starts_a_few_lines_before_the_linked_one() {
		let text = (1..=40).fold(String::new(), |mut text, n| {
			let _ = write!(text, "line {n}\r\n");
			text
		});
		let (first, lines) = excerpt(&text, Some(20)).expect("lines");
		assert_eq!(first, 17);
		assert_eq!(lines.len(), LINES);
		assert_eq!(lines[3], "line 20");
		assert_eq!(excerpt(&text, Some(2)).map(|(first, _)| first), Some(1));
		let (first, lines) = excerpt(&text, Some(39)).expect("the end");
		assert_eq!((first, lines.len()), (36, 5));
		assert_eq!(excerpt(&text, Some(60)), None, "past its end");
		assert_eq!(excerpt("a\0b", None), None, "binary");
	}
}
