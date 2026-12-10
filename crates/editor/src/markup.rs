//! Markup documents (`Kind::Markup`): table-driven conversion to Markdown and
//! [`MarkupView`], a read-only rendered view backed by `stencil-markdown-view`.
//!
//! Formats such as Org-mode, `reStructuredText`, `AsciiDoc` and man pages
//! register a [`MarkupConverter`] row in [`CONVERTERS`]. In `Mode::Rendered`,
//! [`FileView`](crate::FileView) mounts [`MarkupView`] (which converts the
//! source on a worker and renders it read-only), while `Mode::Source` edits
//! the original text in [`CodeView`](stencil_code::CodeView). Binary/gzipped
//! markup (e.g. `ls.1.gz`) can also be shown through
//! [`MarkupView::show_bytes`].

use std::{
	path::{Path, PathBuf},
	sync::Arc,
};

use stencil_code::{Document, OpenTarget, work};
use stencil_highlight::Fill;
use stencil_icons::Icon;
use stencil_markdown_view::{Builder, Hooks};
use stencil_thread::Wake;
use stencil_ui::{EventKind, HasUi, Modifiers, NodeId, ScrollBlock, Ui, ui};

use crate::EditorHost;

/// One row of [`CONVERTERS`]: recognizes a markup format and converts its
/// bytes into Markdown for read-only rendering.
#[derive(Clone, Copy)]
pub struct MarkupConverter {
	/// Short format name for diagnostics and tests (e.g. `"org"`, `"rst"`,
	/// `"asciidoc"`, `"man"`).
	pub name:        &'static str,
	/// Whether `head` at `path` is handled by this converter.
	pub matches:     fn(&Path, &[u8]) -> bool,
	/// Converts full file `bytes` at `path` into Markdown.
	pub to_markdown: fn(&Path, &[u8]) -> Result<String, String>,
}

/// Registered markup-to-Markdown converters, tried in order.
///
/// Phase 1 slots (Org-mode, `reStructuredText`, `AsciiDoc`, man pages) register
/// rows here.
pub const CONVERTERS: &[MarkupConverter] = &[
	crate::markup_org_rst::ORG_CONVERTER,
	crate::markup_org_rst::RST_CONVERTER,
	crate::markup_adoc::ASCIIDOC_CONVERTER,
	crate::markup_man::MAN_CONVERTER,
	crate::markup_mediawiki::MEDIAWIKI_CONVERTER,
];

/// Whether any registered markup converter accepts `head` at `path`.
pub fn matches(path: &Path, head: &[u8]) -> bool {
	matches_with(CONVERTERS, path, head)
}

/// Whether any converter in `converters` accepts `head` at `path`.
fn matches_with(converters: &[MarkupConverter], path: &Path, head: &[u8]) -> bool {
	converters.iter().any(|c| (c.matches)(path, head))
}

/// Converts markup `bytes` at `path` into Markdown using the first matching
/// converter in [`CONVERTERS`].
///
/// # Errors
///
/// Returns an error string if no converter matches or conversion fails.
pub fn convert(path: &Path, bytes: &[u8]) -> Result<String, String> {
	convert_with(CONVERTERS, path, bytes)
}

/// Converts markup `bytes` using an explicit converter slice (used by
/// [`convert`] and unit tests).
fn convert_with(
	converters: &[MarkupConverter],
	path: &Path,
	bytes: &[u8],
) -> Result<String, String> {
	let head = &bytes[..bytes.len().min(crate::SNIFF_LEN)];
	for converter in converters {
		if (converter.matches)(path, head) {
			return (converter.to_markdown)(path, bytes);
		}
	}
	Err(stencil_i18n::tr!("data_markup.no_converter").into_owned())
}

/// What [`MarkupView`] last converted, so repeated `show_*` calls are no-ops.
enum MarkupSource {
	/// Nothing shown yet.
	None,
	/// Text document version and path.
	Text { version: u64, name: String },
	/// Raw bytes (e.g. gzipped man page) and path.
	Bytes { bytes: Arc<[u8]>, name: String },
}

/// Read-only rendered view for `Kind::Markup` documents (see the module docs).
pub struct MarkupView {
	/// `div.ed-docx.ed-markup`: the scroller, focusable.
	root:       NodeId,
	/// `.ed-docx-col`: the reading column.
	col:        NodeId,
	/// Source currently shown or converting.
	source:     MarkupSource,
	/// Conversion task under way.
	reading:    Option<work::Handle<Result<String, String>>>,
	/// Code-block syntax highlighting cache.
	highlights: Vec<Fill>,
}

impl MarkupView {
	/// Mounts an empty view of block `id` into `parent`.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-docx ed-markup" tabindex="0" role="document" aria-label={stencil_i18n::tr!("data_markup.document")}>
				<div ref=col class="ed-docx-col"/>
			</div>
		);
		let scroller = r.root;
		let col = r.col;
		ui.on(r.root, EventKind::Click, move |app: &mut A, ev| {
			let ui = app.ui();
			let Some(href) = ui
				.closest(ev.target, "a[href]")
				.and_then(|a| ui.attr(a, "href")?.text().map(|t| t.into_owned()))
			else {
				return;
			};
			if let Some(slug) = href.strip_prefix('#') {
				ev.stop();
				scroll_to_anchor(ui, scroller, col, slug);
			} else if crate::file::has_scheme(&href) {
				ev.stop();
				app.open(id, &OpenTarget::Url(href), Modifiers::default());
			}
		});
		Self {
			root:       r.root,
			col:        r.col,
			source:     MarkupSource::None,
			reading:    None,
			highlights: Vec::new(),
		}
	}

	/// `.ed-docx.ed-markup`.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Converts and renders text document `doc` (at `name`), tracking
	/// `doc.version` so edits trigger re-conversion automatically.
	pub fn show_text<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		name: &str,
		waker: &Wake,
	) {
		if let MarkupSource::Text { version, name: prev } = &self.source
			&& *version == doc.version
			&& prev == name
		{
			return;
		}
		self.clear(ui);
		self.source = MarkupSource::Text { version: doc.version, name: name.to_owned() };
		let bytes: Arc<[u8]> = Arc::from(doc.text.text(0..doc.text.len()).as_bytes());
		self.spawn(ui, bytes, name, waker);
	}

	/// Converts and renders raw `bytes` (at `name`, e.g. gzipped man pages).
	pub fn show_bytes<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		bytes: &Arc<[u8]>,
		name: &str,
		waker: &Wake,
	) {
		if let MarkupSource::Bytes { bytes: prev_bytes, name: prev_name } = &self.source
			&& Arc::ptr_eq(prev_bytes, bytes)
			&& prev_name == name
		{
			return;
		}
		self.clear(ui);
		self.source = MarkupSource::Bytes { bytes: Arc::clone(bytes), name: name.to_owned() };
		self.spawn(ui, Arc::clone(bytes), name, waker);
	}

	/// Whether conversion has finished and the rendered content is in place.
	pub const fn settled(&self) -> bool {
		self.reading.is_none()
	}

	/// Per frame: draws the converted Markdown once the worker completes.
	/// Returns whether conversion is still running.
	pub fn tick<A: HasUi>(&mut self, ui: &mut Ui<A>) -> bool {
		let mut busy = false;
		if let Some(reading) = &self.reading {
			let mut out = None;
			let done = reading.drain(|res| out = Some(res));
			match out {
				Some(Ok(markdown)) => {
					self.reading = None;
					self.draw(ui, &markdown);
				},
				Some(Err(error)) => {
					self.reading = None;
					self.fail(ui, &error);
				},
				None if done => {
					self.reading = None;
					self.fail(ui, &stencil_i18n::tr!("data_markup.read_stopped"));
				},
				None => busy = true,
			}
		}
		#[cfg(wasm)]
		if busy {
			work::drive(ui);
		}
		busy
	}

	/// Releases resources before the view is removed.
	pub fn release<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.reading = None;
		self.source = MarkupSource::None;
		self.highlights.clear();
		ui.clear_children(self.col);
	}

	/// Spawns the background conversion task.
	fn spawn<A: 'static>(&mut self, ui: &mut Ui<A>, bytes: Arc<[u8]>, name: &str, waker: &Wake) {
		self.reading = Some(work::spawn(
			ConvertTask {
				path: PathBuf::from(name),
				bytes,
				locale: stencil_i18n::active_locale(),
				done: false,
			},
			waker.clone(),
		));
		ui.add_class(self.root, "loading");
	}

	/// Drops what shows before starting a new conversion.
	fn clear<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.reading = None;
		ui.clear_children(self.col);
		ui.remove_class(self.root, "loading");
		ui.remove_class(self.root, "failed");
	}

	/// Draws the converted Markdown into `.ed-docx-col`.
	fn draw<A: HasUi>(&mut self, ui: &mut Ui<A>, markdown: &str) {
		let _span = tracing::debug_span!("markup_draw", bytes = markdown.len()).entered();
		ui.remove_class(self.root, "loading");
		let md = ui.create(stencil_ui::Tag::Div);
		ui.add_class(md, "md");
		ui.append(self.col, md);
		let opts = stencil_markdown::Options::default();
		let doc = stencil_markdown::parse(markdown, &opts);
		let hooks = Hooks::default();
		let _ = Builder::new(ui, &hooks, &mut self.highlights)
			.lazy(true)
			.build(md, &doc);
	}

	/// Shows why the markup document could not be rendered.
	#[expect(
		clippy::needless_pass_by_ref_mut,
		reason = "`ui!` builds the error children through `ui` mutably; clippy does not see into \
		          the macro"
	)]
	fn fail<A: 'static>(&mut self, ui: &mut Ui<A>, why: &str) {
		tracing::warn!(error = why, "cannot render markup document");
		ui.remove_class(self.root, "loading");
		ui.add_class(self.root, "failed");
		ui!(ui, self.col =>
			<div class="ed-err" role="status">
				<span class="ed-err-ic"><i:doc/></span>
				<div class="ed-err-t">{stencil_i18n::tr!("data_markup.read_failed")}</div>
				<div class="ed-err-s">{why.to_owned()}</div>
			</div>
		);
	}
}

/// Scrolls `scroller` to the first descendant of `root` whose `data-anchor`
/// matches `slug` (normalized via [`stencil_markdown::anchor::fragment`]).
pub(crate) fn scroll_to_anchor<A: 'static>(
	ui: &mut Ui<A>,
	scroller: NodeId,
	root: NodeId,
	slug: &str,
) {
	let raw = slug.trim_start_matches('#');
	let want = stencil_markdown::anchor::fragment(raw);
	let mut stack = vec![root];
	while let Some(node) = stack.pop() {
		if let Some(attr) = ui.attr(node, "data-anchor")
			&& let Some(text) = attr.text()
			&& (text == want || text == raw)
		{
			ui.scroll_into_view_within(node, scroller, ScrollBlock::Start);
			return;
		}
		for &child in ui.children(node).iter().rev() {
			stack.push(child);
		}
	}
}

/// Converts markup bytes to Markdown on a worker.
struct ConvertTask {
	/// File path for format dispatch.
	path:   PathBuf,
	/// Source bytes.
	bytes:  Arc<[u8]>,
	/// Locale of the view that started this conversion.
	locale: stencil_i18n::Locale,
	/// Published.
	done:   bool,
}

impl work::Task for ConvertTask {
	type Out = Result<String, String>;

	fn run(&mut self, _budget: &work::Budget, out: &mut Vec<Self::Out>) -> bool {
		if !self.done {
			self.done = true;
			out.push(stencil_i18n::with_locale(self.locale.clone(), || {
				convert(&self.path, &self.bytes)
			}));
		}
		true
	}
}

#[cfg(test)]
mod tests {
	use stencil_code::{CodeHost, CodeMut, FileMeta, Kind};
	use stencil_textbuf::{Rope, Transaction, encoding};

	use super::*;
	use crate::{EditorMut, FileAction, SaveRequest};

	struct TestApp {
		ui: Ui<Self>,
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

		fn open(&mut self, _id: u64, _target: &OpenTarget, _mods: Modifiers) {}

		fn set_font_size(&mut self, _id: u64, _px: u16) {}
	}

	impl EditorHost for TestApp {
		fn editor(&mut self, _id: u64) -> Option<EditorMut<'_, Self>> {
			None
		}

		fn save(&mut self, _id: u64, _req: SaveRequest) {}

		fn mode(&mut self, _id: u64, _mode: stencil_code::Mode) {}

		fn action(&mut self, _id: u64, _action: FileAction) {}

		fn waker(&self) -> Wake {
			Wake::Noop
		}
	}

	#[test]
	fn convert_dispatches_first_matching_converter() {
		assert!(!matches(Path::new("notes.unknown"), b"* Heading\n"));
		assert!(convert(Path::new("notes.unknown"), b"* Heading\n").is_err());

		let converters = [MarkupConverter {
			name:        "org",
			matches:     |path, _head| path.extension().is_some_and(|e| e == "org"),
			to_markdown: |_path, bytes| {
				let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
				Ok(text.replace("* ", "# "))
			},
		}];
		assert!(matches_with(&converters, Path::new("notes.org"), b"* Heading\n"));
		assert!(!matches_with(&converters, Path::new("notes.txt"), b"* Heading\n"));
		let md =
			convert_with(&converters, Path::new("notes.org"), b"* Heading\n").expect("org converts");
		assert_eq!(md, "# Heading\n");
	}

	#[test]
	fn markup_view_lifecycle() {
		let mut ui = Ui::<TestApp>::new();
		let root = ui.root();
		let mut view = MarkupView::mount(&mut ui, root, 1);
		assert!(view.settled());
		assert!(ui.has_class(view.root(), "ed-markup"));

		let meta = FileMeta::new("notes.org", Kind::Markup, 10, encoding::Meta::default(), false);
		let doc = Document::new(Rope::from("* Heading\n"), meta, &Wake::Noop);
		view.show_text(&mut ui, &doc, "notes.org", &Wake::Noop);
		assert!(!view.settled());

		// Draw directly to verify Markdown rendering into `.ed-docx-col` and
		// release cleanup.
		view.draw(&mut ui, "# Heading\n\nBody text.\n");
		assert!(!ui.children(view.col).is_empty());

		let bytes: Arc<[u8]> = Arc::from(b"raw".as_slice());
		view.show_bytes(&mut ui, &bytes, "ls.1.gz", &Wake::Noop);
		assert!(!view.settled());

		view.release(&mut ui);
		assert!(view.settled());
		assert!(ui.children(view.col).is_empty());
	}
}
