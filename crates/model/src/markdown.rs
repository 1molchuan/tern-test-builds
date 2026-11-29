//! ```` ```obj ```` / ```` ```ply ```` / ```` ```wrl ```` / ```` ```x3dv ````
//! (VRML) / ```` ```stl ```` / ```` ```gltf ```` / ```` ```usda ```` /
//! ```` ```usd ```` fences of kit markdown as 3D figures, through kit's embed
//! registry ([`stencil_markdown_view::register_embed`]): `figure.mfig.m3d`
//! with the mermaid figure's header (a cube icon, the language,
//! `span.m3d-facts` counting what has arrived and a Reset view button) over
//! `div.mfig-body.m3d-body[role=img]` holding the model's stage, the same
//! size from the first byte to the end.
//!
//! A fence still being written draws what has arrived; a finished one that
//! holds no model shows as its code block. A mapped render (an editor) shows
//! every model fence as the code block it edits as.

use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_kit::IconButton;
use stencil_markdown_view::{Builder, Embed, EmbedFence};
use stencil_mesh::Format;
use stencil_ui::{Component, EventKind, HasUi, NodeId, Tag};

use crate::fence;

/// The fence languages drawn as models (any case).
const LANGS: &[&str] = &["obj", "ply", "wrl", "vrml", "x3dv", "stl", "gltf", "usda", "usd"];

/// Kit markdown's renderer of model fences for app type `A`.
pub fn embed<A: HasUi>() -> Embed<A> {
	Embed { langs: LANGS, class: "m3d", render: render::<A>, height }
}

/// The extent of a model figure's body: its stage's fixed height, unless
/// the fence shows as its code.
fn height(fence: &EmbedFence<'_>) -> Option<f32> {
	let format = Format::from_name(fence.lang)?;
	(!fence::is_code(format, fence.source, fence.partial)).then_some(fence::HEIGHT)
}

/// Draws model fence `fence` under `parent`; a complete fence's head gets
/// the Source toggle and Copy ([`Builder::figure_tools`]) before Reset view.
/// None: the fence shows as its code block.
fn render<A: HasUi>(
	b: &mut Builder<'_, A>,
	parent: NodeId,
	fence: &EmbedFence<'_>,
) -> Option<NodeId> {
	let &EmbedFence { lang, source, partial, .. } = fence;
	let format = Format::from_name(lang)?;
	crate::adopt_fonts(&b.ui().fonts);
	let root = b.ui().closest(parent, ".md").unwrap_or(parent);
	let at = b.fence_at(source, root);
	let state = match fence::fence(b.ui(), root, at, format, source, partial) {
		fence::Fence::Model(state) => state,
		fence::Fence::Code => return None,
	};
	let fig = b.el(parent, Tag::Figure, &["mfig", "m3d"]);
	b.ui().set_attr(fig, "data-lang", lang.to_ascii_lowercase());
	let head = b.el(fig, Tag::Div, &["mfig-head"]);
	b.icon(head, Icon::Cube, &[]);
	let kind = b.el(head, Tag::Span, &[]);
	b.text(kind, &lang.to_ascii_lowercase());
	let facts = b.el(head, Tag::Span, &["m3d-facts"]);
	b.el(head, Tag::Span, &["grow"]);
	if !partial {
		b.figure_tools(fig, head, lang, source);
	}
	let ui = b.ui();
	let reset = Component::<A>::mount(
		IconButton::default()
			.icon(Icon::Home)
			.label(tr!("fence.reset_view"))
			.title(tr!("fence.reset_view_hint")),
		ui,
		head,
	);
	ui.add_class(reset, "m3d-reset");
	let stage = fence::stage(&state);
	ui.on(reset, EventKind::Click, move |app: &mut A, _| stage.reset(app.ui()));
	let body = b.el(fig, Tag::Div, &["mfig-body", "m3d-body"]);
	let ui = b.ui();
	ui.set_attr(body, "role", "img");
	ui.set_attr(body, "aria-label", tr!("fence.model"));
	let stage = b.el(body, Tag::Div, &[]);
	fence::mount(b.ui(), &state, stage, facts);
	Some(fig)
}
