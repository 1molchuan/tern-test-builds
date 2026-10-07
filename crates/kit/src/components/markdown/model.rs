//! ```` ```obj ```` / ```` ```ply ```` / ```` ```wrl ```` / ```` ```x3dv ````
//! (VRML) / ```` ```stl ```` / ```` ```gltf ```` / ```` ```usda ```` /
//! ```` ```usd ```` fences as 3D figures ([`crate::model`]): `figure.mfig.m3d`
//! with the mermaid figure's
//! header (a cube icon, the language, `span.m3d-facts` counting what has
//! arrived and a Reset view button) over `div.mfig-body.m3d-body[role=img]`
//! holding the model's stage, the same size from the first byte to the end.
//!
//! A fence still being written draws what has arrived; a finished one that
//! holds no model shows as its code block. A mapped render (an editor) shows
//! every model fence as the code block it edits as.

use stencil_mesh::Format;

use super::*;
use crate::{IconButton, model::fence};

impl<A: HasUi> Builder<'_, A> {
	/// Draws model fence `source` in language `lang` (`closed` once its
	/// fence ended), the source map's block `index`; a complete fence's head
	/// gets the Source toggle and Copy ([`Builder::figure_tools`]) before
	/// Reset view.
	pub(super) fn model(
		&mut self,
		parent: NodeId,
		index: Option<u32>,
		lang: &str,
		source: &str,
		closed: bool,
	) -> NodeId {
		let format = match Format::from_name(lang) {
			Some(format) if self.sink.is_none() => format,
			_ => {
				let block = CodeBlock { block: index, lang, text: source };
				let hooked = self
					.hooks
					.on_code
					.clone()
					.and_then(|f| f(self.ui, &block, parent));
				return hooked.unwrap_or_else(|| self.code(parent, lang, source, true));
			},
		};
		let root = self.ui.closest(parent, ".md").unwrap_or(parent);
		let at = self.fence_at(source, root);
		let partial = self.streaming && !closed;
		let state = match fence::fence(self.ui, root, at, format, source, partial) {
			fence::Fence::Model(state) => state,
			fence::Fence::Code => return self.code(parent, lang, source, true),
		};
		let fig = self.el(parent, Tag::Figure, &["mfig", "m3d"]);
		let head = self.el(fig, Tag::Div, &["mfig-head"]);
		self.icon(head, Icon::Cube, &[]);
		let kind = self.el(head, Tag::Span, &[]);
		self.text(kind, &lang.to_ascii_lowercase());
		let facts = self.el(head, Tag::Span, &["m3d-facts"]);
		self.el(head, Tag::Span, &["grow"]);
		if !partial {
			self.figure_tools(fig, head, lang, source);
		}
		let reset = Component::<A>::mount(
			IconButton::default()
				.icon(Icon::Home)
				.label("Reset view")
				.title("Reset view  Double-click"),
			self.ui,
			head,
		);
		self.ui.add_class(reset, "m3d-reset");
		let stage = fence::stage(&state);
		self
			.ui
			.on(reset, EventKind::Click, move |app: &mut A, _| stage.reset(app.ui()));
		let body = self.el(fig, Tag::Div, &["mfig-body", "m3d-body"]);
		self.ui.set_attr(body, "role", "img");
		self.ui.set_attr(body, "aria-label", "3D model");
		let stage = self.el(body, Tag::Div, &[]);
		fence::mount(self.ui, &state, stage, facts);
		fig
	}
}
