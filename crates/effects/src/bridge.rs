//! Paints an opaque bridge between facing CSS border boxes, without changing
//! either box's layout or hit area. The host paints in its own stacking and
//! clipping context; partners may be in separate retained fragments.
//!
//! ```css
//! .dock { -stencil-bridge: bridge(--dock top 22px 16px); }
//! .popup { -stencil-bridge-name: --dock; }
//! ```
//!
//! The last two lengths are the concave fillet radius and maximum edge gap.
//! Both boxes should use the same opaque fill. Only translation-relative
//! boxes participate; a bridge is not a backdrop-filter or shadow extension.

use std::{
	fmt::{self, Display, Formatter},
	sync::LazyLock,
};

use smallvec::SmallVec;
use stencil_hash::{HashMap, HashSet};
use stencil_math::{Vec2, Vec4};
use stencil_ui::{
	ComputedStyle, Document, ElementExtension, ExtensionDesc, ExtensionId, Interest, NodeId,
	PaintCx,
	css::{
		self, Absolutize, Invalidation, Keyword, Length, Native, NativeValue, PResult, Parser,
		Property, PropertyDesc, Syntax, Value, invalid,
	},
	gfx::{self, BoxBridge, BridgeAxis, Radii, Rect},
	paint, register_extension,
};

use crate::grammar;

static NAME: LazyLock<Property> = LazyLock::new(|| property("-stencil-bridge-name", parse_name));
static BRIDGE: LazyLock<Property> = LazyLock::new(|| property("-stencil-bridge", parse_bridge));
static EXTENSION: LazyLock<ExtensionId> = LazyLock::new(|| {
	register_extension(ExtensionDesc {
		name:       "box-bridge",
		properties: vec![*NAME, *BRIDGE],
		paints:     Some(|style| spec(style).is_some()),
		transforms: None,
		prepare:    None,
		finish:     None,
		create:     |_| Box::<Bridges>::default(),
	})
});

fn property(name: &'static str, parse: fn(&mut Parser<'_>) -> PResult<Value>) -> Property {
	css::register_property(PropertyDesc {
		name,
		syntax: Syntax::Native { parse, interpolate: None },
		initial: "none",
		inherited: false,
		animatable: false,
		invalidation: Invalidation::Paint,
	})
}

pub(crate) fn register() {
	LazyLock::force(&EXTENSION);
}

/// Whether `host` has a painted CSS bridge after the last layout flush.
pub fn is_joined(doc: &Document, host: NodeId) -> bool {
	LazyLock::get(&EXTENSION)
		.and_then(|&id| doc.extension::<Bridges>(id))
		.and_then(|bridges| bridges.hosts.get(&host))
		.is_some_and(|host| host.bridges().next().is_some())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
	Top,
	Right,
	Bottom,
	Left,
}

impl Side {
	const fn name(self) -> &'static str {
		match self {
			Self::Top => "top",
			Self::Right => "right",
			Self::Bottom => "bottom",
			Self::Left => "left",
		}
	}
}

#[derive(Clone, Debug, PartialEq)]
struct Spec {
	name:   String,
	side:   Side,
	fillet: Length,
	reach:  Length,
}

impl Display for Spec {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "bridge({} {} {} {})", self.name, self.side.name(), self.fillet, self.reach)
	}
}

impl Native for Spec {
	fn absolutize(&mut self, cx: &mut dyn Absolutize) {
		cx.length(&mut self.fillet);
		cx.length(&mut self.reach);
	}
}

fn name(input: &mut Parser<'_>) -> PResult<String> {
	let name = input.expect_ident_cloned()?;
	if !name.starts_with("--") || name.len() <= 2 {
		return invalid("bridge names start with --");
	}
	Ok(name.to_string())
}

fn parse_name(input: &mut Parser<'_>) -> PResult<Value> {
	if grammar::none(input) {
		Ok(Value::Keyword(Keyword::None))
	} else {
		Ok(Value::Str(name(input)?))
	}
}

fn parse_bridge(input: &mut Parser<'_>) -> PResult<Value> {
	if grammar::none(input) {
		return Ok(Value::Keyword(Keyword::None));
	}
	input.expect_function_matching("bridge")?;
	let spec = input.parse_nested_block(|i| {
		let name = name(i)?;
		let word = i.expect_ident()?;
		let side = [Side::Top, Side::Right, Side::Bottom, Side::Left]
			.into_iter()
			.find(|side| word.eq_ignore_ascii_case(side.name()));
		let Some(side) = side else {
			return invalid("expected a bridge side");
		};
		let fillet = grammar::positive_length(i, false)?;
		let reach = grammar::positive_length(i, false)?;
		Ok(Spec { name, side, fillet, reach })
	})?;
	Ok(Value::Native(NativeValue::new(spec)))
}

fn spec(style: &ComputedStyle) -> Option<&Spec> {
	style.get(*BRIDGE).native()
}

fn partner(style: &ComputedStyle) -> Option<&str> {
	match style.get(*NAME) {
		Value::Str(name) => Some(name),
		_ => None,
	}
}

#[derive(Default)]
struct Bridges {
	hosts:      HashMap<NodeId, Host>,
	partners:   HashSet<NodeId>,
	generation: Option<u64>,
}

#[derive(Default)]
struct Host(SmallVec<[Cached; 1]>);

impl Host {
	fn bridges(&self) -> impl Iterator<Item = &BoxBridge> {
		self.0.iter().filter_map(|entry| entry.bridge.as_ref())
	}
}

struct Cached {
	input:  Input,
	bridge: Option<BoxBridge>,
}

#[derive(Clone, Copy, PartialEq)]
struct Input {
	boxes:  [(Rect, Radii); 2],
	axis:   BridgeAxis,
	fillet: f32,
	reach:  f32,
}

impl Input {
	fn build(self) -> Option<BoxBridge> {
		let [first, second] = self.boxes;
		BoxBridge::new(first, second, self.axis, self.fillet, self.reach)
	}
}

impl ElementExtension for Bridges {
	fn style_changed(&mut self, _: &mut Document, node: NodeId, style: &ComputedStyle) -> Interest {
		let host = spec(style).is_some();
		let named = partner(style).is_some();
		if host {
			self.hosts.entry(node).or_default();
		} else {
			self.hosts.remove(&node);
		}
		if named {
			self.partners.insert(node);
		} else {
			self.partners.remove(&node);
		}
		self.generation = None;
		if host || named {
			Interest::Track
		} else {
			Interest::Ignore
		}
	}

	fn removed(&mut self, _: &mut Document, node: NodeId) {
		self.hosts.remove(&node);
		self.partners.remove(&node);
		self.generation = None;
	}

	fn laid_out(&mut self, _: &mut Document) {
		self.generation = None;
	}

	fn flushed(&mut self, doc: &mut Document) {
		if self.hosts.is_empty() || self.generation == Some(doc.generation()) {
			return;
		}
		self.generation = Some(doc.generation());
		for (&id, host) in &mut self.hosts {
			let style = &doc.node(id).style().computed;
			let mut taken = 0;
			let mut changed = false;
			if let Some(spec) = spec(style)
				&& style.color(Property::BackgroundColor).a() == 1.0
				&& let Some((rect, radii)) = visible_box(doc, id)
			{
				let body = (Rect::from_origin_size(Vec2::ZERO, rect.size()), radii);
				let horizontal = matches!(spec.side, Side::Left | Side::Right);
				let axis = if horizontal {
					BridgeAxis::Horizontal
				} else {
					BridgeAxis::Vertical
				};
				let cx = style.length_context(if horizontal { body.0.w } else { body.0.h });
				let fillet = spec.fillet.resolve(&cx);
				let reach = spec.reach.resolve(&cx);
				for &peer in &self.partners {
					if peer == id || partner(&doc.node(peer).style().computed) != Some(&spec.name) {
						continue;
					}
					let Some((peer, radii)) = visible_box(doc, peer) else {
						continue;
					};
					let other = (peer.translate(-rect.x, -rect.y), radii);
					let boxes = match spec.side {
						Side::Top | Side::Left => [other, body],
						Side::Bottom | Side::Right => [body, other],
					};
					let input = Input { boxes, axis, fillet, reach };
					if let Some(entry) = host.0.get_mut(taken) {
						if input != entry.input {
							let bridge = input.build();
							changed |= entry.bridge.is_some() || bridge.is_some();
							*entry = Cached { input, bridge };
						}
					} else {
						let bridge = input.build();
						changed |= bridge.is_some();
						host.0.push(Cached { input, bridge });
					}
					taken += 1;
				}
			}
			changed |= host.0[taken..].iter().any(|entry| entry.bridge.is_some());
			host.0.truncate(taken);
			if changed && doc.is_attached(id) {
				doc.mark_repaint(id);
			}
		}
	}

	fn paint(&self, cx: &mut PaintCx<'_>) {
		if let Some(host) = self.hosts.get(&cx.node) {
			let fill = gfx::Paint::Solid(cx.style.color(Property::BackgroundColor));
			for bridge in host.bridges() {
				bridge.draw(cx.scene, cx.origin, &fill);
			}
		}
	}

	fn ink(&self, _: &Document, node: NodeId, _: &ComputedStyle, _: Rect) -> Option<Rect> {
		self
			.hosts
			.get(&node)?
			.bridges()
			.map(BoxBridge::bounds)
			.reduce(|a, b| a.union(&b))
	}
}

fn visible_box(doc: &Document, id: NodeId) -> Option<(Rect, Radii)> {
	let node = doc.node(id);
	let l = node.layout();
	let style = &node.style().computed;
	if !l.has_box
		|| !doc.is_attached(id)
		|| matches!(style.keyword(Property::Visibility), Some(Keyword::Hidden | Keyword::Collapse))
	{
		return None;
	}
	let m = paint::to_viewport(doc, id);
	if m.x_axis != Vec4::X || m.y_axis != Vec4::Y || m.z_axis != Vec4::Z || m.w_axis.w != 1.0 {
		return None;
	}
	let origin = Vec2::new(m.w_axis.x, m.w_axis.y);
	Some((
		Rect::from_origin_size(origin, gfx::Size::new(l.width, l.height)),
		paint::radii(style, l.width, l.height),
	))
}
