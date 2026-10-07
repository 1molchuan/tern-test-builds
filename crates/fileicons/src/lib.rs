//! Tern's file icons: VS Code's Material Icon Theme as Celestial Icons sets it
//! up, one icon per language, tool and well-known file or folder name.
//!
//! [`FileIcon::of`] resolves a name as VS Code resolves an icon theme: the
//! exact name (`fileNames`, `folderNames`), then the longest extension
//! (`fileExtensions`: `test.ts` before `ts`), then the language VS Code's
//! built-in extensions give the name (`languageIds`: `foo.gitignore`), then
//! the theme's default (`file`, `folder`). An executable nothing names gets
//! the console icon. Names match lowercased.
//!
//! Mounted as a `stencil-ui` component, an icon is an `<svg class="ico">`
//! painted in the icon's own colors: the theme's light variant where it has
//! one when the element's `color-scheme` is light.
//!
//! `icons/` and `src/table.rs` are vendored by `tools/tern/file-icons.ts`
//! (`just tern-file-icons`); `LICENSE` is the icons' license.
//!
//! ```ignore
//! use stencil_fileicons::{Entry, FileIcon};
//! let icon = Component::mount(FileIcon::of("main.rs", Entry::File { exec: false }), ui, parent);
//! icon.show(ui, FileIcon::of("src", Entry::Folder { open: true }));
//! ```

#[rustfmt::skip]
mod table;

use std::{cell::OnceCell, fmt, rc::Rc, sync::Arc};

use stencil_ui::{Component, Handle, NodeId, PaintCx, Tag, Ui, css::Scheme, gfx};
use table::Pair;

/// What a name belongs to, for [`FileIcon::of`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
	/// A file; `exec` when it is executable.
	File {
		/// Executable: the console icon when nothing names it.
		exec: bool,
	},
	/// A folder.
	Folder {
		/// Expanded: the theme's open folder icons.
		open: bool,
	},
}

/// A file or folder's icon in both color schemes; mount it as a component
/// ([`FileIconHandle`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIcon {
	/// Index into the table under a dark `color-scheme`.
	dark:  u16,
	/// Index under a light one.
	light: u16,
}

/// The icon of a file nothing names.
impl Default for FileIcon {
	fn default() -> Self {
		Self::from(table::FILE)
	}
}

impl From<Pair> for FileIcon {
	fn from((dark, light): Pair) -> Self {
		Self { dark, light }
	}
}

impl fmt::Debug for FileIcon {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let [dark, light] = [self.dark, self.light].map(|i| table::NAMES[usize::from(i)]);
		if dark == light {
			write!(f, "FileIcon({dark})")
		} else {
			write!(f, "FileIcon({dark}, light {light})")
		}
	}
}

impl FileIcon {
	/// The icon of the file or folder named `name` (its last path segment, in
	/// any case).
	pub fn of(name: &str, entry: Entry) -> Self {
		let lower;
		let name = if name.chars().any(char::is_uppercase) {
			lower = name.to_lowercase();
			&lower
		} else {
			name
		};
		let pair = match entry {
			Entry::Folder { open } => {
				let (closed, expanded) =
					find(&table::FOLDERS, name).unwrap_or((table::FOLDER, table::FOLDER_OPEN));
				if open { expanded } else { closed }
			},
			Entry::File { exec } => find(&table::FILE_NAMES, name)
				.or_else(|| extensions(name).find_map(|ext| find(&table::FILE_EXTS, ext)))
				.or_else(|| find(&table::LANG_NAMES, name))
				.or_else(|| extensions(name).find_map(|ext| find(&table::LANG_EXTS, ext)))
				.unwrap_or(if exec { table::EXEC } else { table::FILE }),
		};
		Self::from(pair)
	}

	/// Draws the icon for the element's color scheme into its content box.
	fn paint(self, cx: &mut PaintCx<'_>) {
		let index = match cx.style.scheme() {
			Scheme::Light => self.light,
			Scheme::Dark => self.dark,
		};
		DRAWINGS.with(|drawings| {
			if let Some(svg) = drawings[usize::from(index)].get_or_init(|| parse(index)) {
				svg.draw(cx.scene, cx.content, None);
			}
		});
	}
}

/// The value for `key` in sorted `table`.
fn find<T: Copy>(table: &[(&str, T)], key: &str) -> Option<T> {
	table
		.binary_search_by(|(k, _)| k.cmp(&key))
		.ok()
		.map(|at| table[at].1)
}

/// `name`'s extensions as VS Code takes them, longest first: the text after
/// each of its dots (`a.tar.gz`: `tar.gz`, `gz`; `.env`: `env`).
fn extensions(name: &str) -> impl Iterator<Item = &str> {
	name
		.match_indices('.')
		.map(|(at, _)| &name[at + 1..])
		.filter(|ext| !ext.is_empty())
}

thread_local! {
	/// Parsed icons by index, each on its first paint (`None`: it does not
	/// parse).
	static DRAWINGS: Box<[OnceCell<Option<gfx::Svg>>]> =
		table::SOURCES.iter().map(|_| OnceCell::new()).collect();
}

/// Icon `index`'s retained drawing.
fn parse(index: u16) -> Option<gfx::Svg> {
	usvg::Tree::from_str(table::SOURCES[usize::from(index)], &usvg::Options::default())
		.ok()
		.map(|tree| gfx::Svg::new(Arc::new(tree)))
}

/// A mounted [`FileIcon`]: an `<svg>` with kit's `ico` class (16 px unless
/// its context sizes it; icon theme sheets hide `.ft-ic > svg.ico`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileIconHandle {
	/// The `<svg>` element.
	pub root: NodeId,
}

impl Handle for FileIconHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl<A: 'static> Component<A> for FileIcon {
	type Handle = FileIconHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> FileIconHandle {
		let handle = FileIconHandle { root: ui.create(Tag::Svg) };
		ui.add_class(handle.root, "ico");
		handle.show(ui, self);
		ui.append(parent, handle.root);
		handle
	}
}

impl FileIconHandle {
	/// Shows `icon`: a repaint, no element replaced (pooled rows swap icons
	/// as they scroll).
	pub fn show<A: 'static>(self, ui: &mut Ui<A>, icon: FileIcon) {
		ui.set_painter(self.root, Some(Rc::new(move |cx: &mut PaintCx<'_>| icon.paint(cx))));
	}
}

#[cfg(test)]
mod tests {
	use super::{Entry, FileIcon, parse, table};

	const FILE: Entry = Entry::File { exec: false };

	/// The icon ids `icon` shows: dark, light.
	fn ids(icon: FileIcon) -> (&'static str, &'static str) {
		(table::NAMES[usize::from(icon.dark)], table::NAMES[usize::from(icon.light)])
	}

	/// The icon id `name` shows in the dark.
	fn dark(name: &str, entry: Entry) -> &'static str {
		ids(FileIcon::of(name, entry)).0
	}

	#[test]
	fn every_icon_parses() {
		let broken: Vec<&str> = (0..table::SOURCES.len())
			.filter(|&i| parse(u16::try_from(i).expect("u16 indexes")).is_none())
			.map(|i| table::NAMES[i])
			.collect();
		assert!(broken.is_empty(), "icons that do not parse: {broken:?}");
	}

	#[test]
	fn names_resolve_as_vs_code_resolves_them() {
		// The exact name before its extension, in any case.
		assert_eq!(dark("Cargo.toml", FILE), "rocket");
		assert_eq!(dark("Makefile", FILE), "makefile");
		// The longest extension first; a dotfile's name after the dot is one.
		assert_eq!(dark("rows.rs", FILE), "rust");
		assert_eq!(dark("app.test.ts", FILE), "test-ts");
		assert_eq!(dark("app.ts", FILE), "typescript");
		assert_eq!(dark("backup.tar.gz", FILE), "zip");
		assert_eq!(dark(".env", FILE), "tune");
		// A language VS Code gives the name, after the theme's own names.
		assert_eq!(dark("site.gitignore", FILE), "git");
		// Nothing: the default, or the console for an executable.
		assert_eq!(dark("notes.zzz", FILE), "file");
		assert_eq!(dark("deploy", Entry::File { exec: true }), "console");
		assert_eq!(dark("deploy.rs", Entry::File { exec: true }), "rust");
	}

	#[test]
	fn folders_resolve_by_name_and_open_state() {
		assert_eq!(dark("src", Entry::Folder { open: false }), "folder-src");
		assert_eq!(dark("SRC", Entry::Folder { open: true }), "folder-src-open");
		assert_eq!(dark("crates", Entry::Folder { open: false }), "folder-packages");
		assert_eq!(dark("zzz", Entry::Folder { open: false }), "folder");
		assert_eq!(dark("zzz", Entry::Folder { open: true }), "folder-open");
		// A file named like a folder is still a file.
		assert_eq!(dark("src", FILE), "file");
	}

	#[test]
	fn light_variants_replace_only_their_own_association() {
		assert_eq!(ids(FileIcon::of("zzz.toml", FILE)), ("toml", "toml_light"));
		assert_eq!(ids(FileIcon::of("vercel.json", FILE)), ("vercel", "vercel_light"));
		// The name decides, and the name has no light variant: the `toml`
		// extension's does not apply.
		assert_eq!(ids(FileIcon::of("taplo.toml", FILE)), ("toml", "toml"));
		assert_eq!(ids(FileIcon::of("main.rs", FILE)), ("rust", "rust"));
	}
}
