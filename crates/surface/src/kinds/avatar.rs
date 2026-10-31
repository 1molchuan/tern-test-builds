//! Avatars (`docs/src/elements/data.md`): `avatar`, a person's, bot's or
//! provider's mark, and `avatars`, an overlapping stack of them.
//!
//! An `avatar` is a `circle` (the default: initials on the gradient its
//! `seed` picks, exactly the picker's marks) or a `square` (a squircle tile
//! tinted from the seed, initials in its ink). It shows its `icon` (any Tern
//! icon or `provider:<id>` logo) instead of the initials, and a `status` tone
//! dot ringed in the surface color.
//!
//! DOM: `span.sf-avatar.<variant>.s-<size>(role=img, aria-label, title) >
//! [span.av-face(--av-h) > (svg | initials), span.av-dot[data-tone]]`;
//! `div.sf-avatars.s-<size>(role=group) > [div.av-stack > span.av*,
//! span.av.more(title), span.av-label]`, each `span.av` built like an avatar.

use serde_json::{Map, Value};
use stencil_term::{Kind, Node};
use stencil_tern_icons::Icon;
use stencil_ui::{HasUi, NodeId, Tag, Ui};

use crate::{
	icons,
	kinds::{chips, media, picker},
	props::Props,
	view::{Cx, Mounted, Pass, State},
};

/// The props drawn, to skip identical redraws, and how many pictures (keys
/// `<id>#av<i>`) it may hold.
#[derive(Default)]
struct Drawn {
	props:  Option<Map<String, Value>>,
	thumbs: usize,
}

/// Builds or patches an `avatar` or `avatars` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let props = node.props();
	let drawn = m.state::<Drawn>();
	if !pass.first && drawn.props.as_ref() == Some(props) {
		return;
	}
	drawn.props = Some(props.clone());
	let had = drawn.thumbs;
	cx.ui.clear_children(m.el);
	let p = Props(props);
	// Each face that may show a picture, with its blob and corner radius.
	let faces = if node.kind() == Kind::Avatars {
		stack(cx.ui, m.el, p)
	} else {
		cx.ui.set_attr(m.el, "role", "img");
		let size = size(p.str("size"));
		vec![(draw(cx.ui, m.el, p, size), p.str("blob"), radius(p, size))]
	};
	for (i, &(face, blob, radius)) in faces.iter().enumerate() {
		media::thumb(cx, &thumb_key(node.id(), i), face, blob, radius);
	}
	for i in faces.len()..had {
		media::thumb_release(cx.ui, cx.st, &thumb_key(node.id(), i));
	}
	m.state::<Drawn>().thumbs = faces.len();
}

/// Lets go of the node's pictures.
pub fn unmount<A: 'static>(ui: &mut Ui<A>, st: &mut State, id: Option<&str>, m: &Mounted) {
	let (Some(drawn), Some(id)) = (m.get::<Drawn>(), id) else {
		return;
	};
	for i in 0..drawn.thumbs {
		media::thumb_release(ui, st, &thumb_key(id, i));
	}
}

/// The picture key of face `i` of node `id`.
fn thumb_key(id: &str, i: usize) -> String {
	format!("{id}#av{i}")
}

/// The corner radius (px) of a face of avatar `p` at `size`.
fn radius(p: Props<'_>, size: &str) -> f32 {
	let side = match size {
		"s-xs" => 16.0,
		"s-sm" => 20.0,
		"s-lg" => 36.0,
		_ => 28.0,
	};
	if p.str("variant") == Some("square") {
		side * 0.3
	} else {
		side / 2.0
	}
}

/// The size class of `s` (default `md`).
fn size(s: Option<&str>) -> &'static str {
	match s {
		Some("xs") => "s-xs",
		Some("sm") => "s-sm",
		Some("lg") => "s-lg",
		_ => "s-md",
	}
}

/// Sets `class` on `el`, removing the other classes of `all`.
fn one_of<A: 'static>(ui: &mut Ui<A>, el: NodeId, all: &[&str], class: &str) {
	for c in all {
		ui.toggle_class(el, c, *c == class);
	}
}

/// Draws avatar `p` into `el` (an `.sf-avatar` or a stack's `.av`) and
/// returns its face.
fn draw<A: 'static>(ui: &mut Ui<A>, el: NodeId, p: Props<'_>, size: &str) -> NodeId {
	let square = p.str("variant") == Some("square");
	one_of(ui, el, &["circle", "square"], if square { "square" } else { "circle" });
	one_of(ui, el, &["s-xs", "s-sm", "s-md", "s-lg"], size);
	let text = p.str("text").unwrap_or_default();
	let seed = p.str("seed").filter(|s| !s.is_empty()).unwrap_or(text);
	let icon = p.str("icon").and_then(icons::named);
	let name = p.str("title").filter(|t| !t.is_empty()).unwrap_or(text);
	match name {
		"" => {
			ui.remove_attr(el, "aria-label");
			ui.remove_attr(el, "title");
		},
		name => {
			ui.set_attr(el, "aria-label", name.to_owned());
			ui.set_attr(el, "title", name.to_owned());
		},
	}
	let face = ui.create(Tag::Span);
	ui.add_class(face, "av-face");
	ui.set_attr(face, "aria-hidden", "true");
	ui.append(el, face);
	let blank = text.trim().is_empty() && icon.is_none();
	ui.toggle_class(el, "blank", blank);
	ui.toggle_class(el, "logo", icon.is_some() && !square);
	if blank {
		// No name and no icon: a quiet person glyph.
		picker::fill_mark(ui, face, "", "", Some(Icon::User));
		ui.remove_class(face, "logo");
	} else if square {
		ui.style(face).var("--av-h", hue(seed));
		match icon {
			Some(icon) => {
				chips::append_icon(ui, face, icon);
			},
			None => {
				ui.append_text(face, &picker::mark_initials(text));
			},
		}
	} else {
		picker::fill_mark(ui, face, text, seed, icon);
		ui.remove_class(face, "logo");
	}
	if let Some(tone) = p.str("status").filter(|t| crate::tokens::TONES.contains(t)) {
		let dot = ui.create(Tag::Span);
		ui.add_class(dot, "av-dot");
		ui.set_attr(dot, "data-tone", tone.to_owned());
		ui.set_attr(dot, "aria-hidden", "true");
		ui.append(el, dot);
	}
	face
}

/// Draws an `avatars` stack into `el`; returns the shown faces with their
/// blobs and radii.
fn stack<'p, A: 'static>(
	ui: &mut Ui<A>,
	el: NodeId,
	p: Props<'p>,
) -> Vec<(NodeId, Option<&'p str>, f32)> {
	let size = size(p.str("size"));
	one_of(ui, el, &["s-xs", "s-sm", "s-md", "s-lg"], size);
	ui.set_attr(el, "role", "group");
	let items: Vec<Props<'_>> = p
		.arr("items")
		.iter()
		.filter_map(|v| v.as_object().map(Props))
		.collect();
	let shown = p
		.num("max")
		.filter(|n| *n >= 1.0)
		.map_or(items.len(), |n| (n as usize).min(items.len()));
	// A lone hidden avatar shows itself rather than a "+1".
	let shown = if items.len() == shown + 1 {
		items.len()
	} else {
		shown
	};
	let label = p.str("label").filter(|l| !l.is_empty());
	let names: Vec<&str> = items
		.iter()
		.map(|i| {
			i.str("title")
				.filter(|t| !t.is_empty())
				.or_else(|| i.str("text"))
				.unwrap_or_default()
		})
		.filter(|n| !n.is_empty())
		.collect();
	match label {
		Some(l) => ui.set_attr(el, "aria-label", l.to_owned()),
		None => ui.set_attr(el, "aria-label", names.join(", ")),
	}
	let row = ui.create(Tag::Div);
	ui.add_class(row, "av-stack");
	ui.append(el, row);
	let mut faces = Vec::with_capacity(shown);
	for &item in &items[..shown] {
		let av = ui.create(Tag::Span);
		ui.add_class(av, "av");
		ui.set_attr(av, "role", "img");
		ui.append(row, av);
		faces.push((draw(ui, av, item, size), item.str("blob"), radius(item, size)));
	}
	if shown < items.len() {
		let rest = &items[shown..];
		let more = ui.create(Tag::Span);
		ui.add_class(more, "av");
		ui.add_class(more, "more");
		ui.add_class(more, size);
		let names: Vec<&str> = rest
			.iter()
			.filter_map(|i| {
				i.str("title")
					.filter(|t| !t.is_empty())
					.or_else(|| i.str("text"))
			})
			.filter(|n| !n.is_empty())
			.collect();
		let title = if names.is_empty() {
			format!("{} more", rest.len())
		} else {
			names.join("\n")
		};
		ui.set_attr(more, "title", title.clone());
		ui.set_attr(
			more,
			"aria-label",
			format!("{} more: {}", rest.len(), title.replace('\n', ", ")),
		);
		let face = ui.create(Tag::Span);
		ui.add_class(face, "av-face");
		ui.set_attr(face, "aria-hidden", "true");
		ui.append_text(face, &format!("+{}", rest.len()));
		ui.append(more, face);
		ui.append(row, more);
	}
	if let Some(l) = label {
		let t = ui.create(Tag::Span);
		ui.add_class(t, "av-label");
		ui.set_attr(t, "aria-hidden", "true");
		ui.append_text(t, l);
		ui.append(el, t);
	}
	faces
}

/// The hue (`0..360`) a seed tints a square tile with: the same FNV-1a hash
/// as kit's avatar gradient, so a seed's square and circle agree.
fn hue(seed: &str) -> u32 {
	seed
		.bytes()
		.fold(2_166_136_261_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(16_777_619))
		% 360
}
