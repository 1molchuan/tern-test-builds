//! Diagram file view (`Kind::Diagram` in `Mode::Diagram`, and live preview
//! beside `Mode::Source` on desktop).
//!
//! Renders Mermaid (`.mmd`, `.mermaid`) directly and translates Graphviz DOT
//! (`.dot`, `.gv`) into Mermaid flowcharts, mounting
//! [`stencil_diagram_view::DiagramView`] so diagrams follow the host's
//! `--fig-*` theme tokens and retain crisp vector geometry.

use std::{borrow::Cow, path::Path};

use stencil_code::Document;
use stencil_diagram::DiagramKind;
use stencil_diagram_view::{DiagramFit, DiagramHandle, DiagramView};
use stencil_icons::Icon;
use stencil_ui::{Component, NodeId, Ui, ui};

/// Native diagram view for `.mmd`, `.mermaid`, `.dot`, and `.gv` files.
pub struct DiagramFileView {
	/// `div.ed-diagram`: focusable stage holding the diagram or error card.
	root:   NodeId,
	/// Mounted [`DiagramView`] handle when rendering Mermaid or translated DOT.
	handle: Option<DiagramHandle>,
	/// Document version and path last rendered, so repeated `show` calls are
	/// no-ops while unchanged.
	seen:   Option<(u64, String)>,
}

impl DiagramFileView {
	/// Mounts an empty diagram view into `parent`.
	pub fn mount<A: 'static>(ui: &mut Ui<A>, parent: NodeId) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-diagram" tabindex="0" role="document" aria-label={stencil_i18n::tr!("data_diagram.document")}/>
		);
		Self { root: r.root, handle: None, seen: None }
	}

	/// `.ed-diagram`.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Whether `doc` at `name` differs from what was last rendered.
	pub fn needs_update(&self, doc: &Document, name: &str) -> bool {
		!matches!(&self.seen, Some((ver, prev)) if *ver == doc.version && prev == name)
	}

	/// Renders `doc` (named `name`), re-rendering automatically whenever
	/// `doc.version` or `name` changes.
	pub fn show<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, name: &str) {
		if !self.needs_update(doc, name) {
			return;
		}
		self.seen = Some((doc.version, name.to_owned()));
		let text = doc.text.text(0..doc.text.len());
		let kind = DiagramKind::from_path(Path::new(name)).unwrap_or(DiagramKind::Mermaid);
		let mermaid: Cow<'_, str> = match kind {
			DiagramKind::Mermaid => Cow::Borrowed(&text),
			DiagramKind::Dot => match stencil_diagram::dot_to_mermaid(&text) {
				Ok(mmd) => Cow::Owned(mmd),
				Err(error) => {
					self.show_error(ui, &error);
					return;
				},
			},
		};
		ui.remove_class(self.root, "failed");
		if let Some(handle) = self.handle.as_mut() {
			handle.set_source(ui, &mermaid);
		} else {
			ui.clear_children(self.root);
			let label = Path::new(name)
				.file_name()
				.and_then(|n| n.to_str())
				.unwrap_or(name)
				.to_owned();
			let handle = DiagramView::default()
				.source(mermaid.into_owned())
				.fit(DiagramFit::Contain)
				.label(label)
				.mount(ui, self.root);
			self.handle = Some(handle);
		}
	}

	/// Releases the mounted diagram before the view is removed.
	pub fn release<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.handle = None;
		self.seen = None;
		ui.clear_children(self.root);
	}

	/// Shows a parse error card when Graphviz DOT translation fails.
	fn show_error<A: 'static>(&mut self, ui: &mut Ui<A>, detail: &str) {
		tracing::debug!(error = detail, "cannot parse DOT diagram");
		self.handle = None;
		ui.clear_children(self.root);
		ui.add_class(self.root, "failed");
		ui!(ui, self.root =>
			<div class="ed-err" role="status">
				<span class="ed-err-ic"><i:diagram/></span>
				<div class="ed-err-t">{stencil_i18n::tr!("data_diagram.parse_failed")}</div>
				<div class="ed-err-s">{detail.to_owned()}</div>
			</div>
		);
	}
}

#[cfg(test)]
mod tests {
	use stencil_code::{FileMeta, Kind};
	use stencil_textbuf::{Rope, encoding};
	use stencil_thread::Wake;

	use super::*;

	struct TestApp;

	#[test]
	fn diagram_file_view_renders_mermaid_and_dot_and_handles_errors() {
		let mut ui = Ui::<TestApp>::new();
		let root = ui.root();
		let mut view = DiagramFileView::mount(&mut ui, root);
		assert!(ui.has_class(view.root(), "ed-diagram"));

		let meta = FileMeta::new("flow.mmd", Kind::Diagram, 28, encoding::Meta::default(), false);
		let doc = Document::new(Rope::from("flowchart LR\n  A --> B\n"), meta, &Wake::Noop);
		assert!(view.needs_update(&doc, "flow.mmd"));
		view.show(&mut ui, &doc, "flow.mmd");
		assert!(!view.needs_update(&doc, "flow.mmd"));
		assert!(!ui.has_class(view.root(), "failed"));
		assert!(view.handle.is_some());

		let dot_meta = FileMeta::new("deps.dot", Kind::Diagram, 30, encoding::Meta::default(), false);
		let dot_doc = Document::new(Rope::from("digraph G { a -> b -> c; }"), dot_meta, &Wake::Noop);
		view.show(&mut ui, &dot_doc, "deps.dot");
		assert!(!ui.has_class(view.root(), "failed"));
		assert!(view.handle.is_some());

		let bad_meta = FileMeta::new("bad.gv", Kind::Diagram, 12, encoding::Meta::default(), false);
		let bad_doc = Document::new(Rope::from("not a graph"), bad_meta, &Wake::Noop);
		view.show(&mut ui, &bad_doc, "bad.gv");
		assert!(ui.has_class(view.root(), "failed"));
		assert!(view.handle.is_none());

		// Recovering with valid DOT clears the error state.
		view.show(&mut ui, &dot_doc, "deps.dot");
		assert!(!ui.has_class(view.root(), "failed"));
		assert!(view.handle.is_some());

		view.release(&mut ui);
		assert!(view.handle.is_none());
		assert!(ui.children(view.root()).is_empty());
	}
}
