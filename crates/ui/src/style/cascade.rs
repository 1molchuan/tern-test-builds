//! The cascade proper: declared values from matched rules and inline style,
//! custom properties, `var()` resolution, inheritance and computed values.

use std::rc::Rc;

use smallvec::SmallVec;

use super::{
	ComputedStyle, Vars,
	sheet::{Matched, Origin},
};
use crate::css::{
	self, BgSize, Calc, CssWide, DeclValue, Declaration, FilterFn, Image, Keyword, Length,
	LengthContext, Property, PseudoElement, RadialSize, Shadow, TrackSize, TransformFn, Value,
};

/// Number of longhands.
const LONGHANDS: usize = Property::LONGHANDS.len();
/// Words of a per-longhand bitset.
pub(super) const WORDS: usize = LONGHANDS.div_ceil(64);

/// Everything one cascade run reads.
pub(super) struct CascadeInput<'a> {
	/// Rules that matched the element, in ascending cascade priority.
	pub matched:  &'a [Matched],
	/// Which rules apply: the element's (`None`) or a pseudo-element's.
	pub pseudo:   Option<PseudoElement>,
	/// Inline declarations (elements only).
	pub inline:   &'a [Declaration],
	/// Presentational hints (SVG presentation attributes): author-level
	/// declarations ordered before every author rule.
	pub hints:    &'a [Declaration],
	/// The parent's (or, for pseudo-elements, the host's) computed style.
	pub parent:   Option<&'a ComputedStyle>,
	/// Every longhand at its initial value.
	pub initial:  &'a ComputedStyle,
	/// Viewport size in CSS px.
	pub viewport: [f32; 2],
	/// The box is blockified (root, flex/grid item).
	pub blockify: bool,
	/// The element's previous custom properties, reused when unchanged.
	pub old_vars: Option<&'a Rc<Vars>>,
}

/// A longhand's cascaded (declared) value.
#[derive(Clone, Copy)]
enum Slot<'a> {
	/// Not declared.
	None,
	/// A CSS-wide keyword.
	Wide(CssWide),
	/// A typed value.
	Value(&'a Value),
	/// Index into the pending `var()` declarations.
	Unresolved(u16),
}

/// Declared values of one element.
struct Declared<'a> {
	/// Per-longhand slot.
	slots:      Vec<Slot<'a>>,
	/// Custom property declarations in cascade order.
	customs:    SmallVec<[(&'a str, &'a str); 4]>,
	/// `var()`-containing declarations: property (maybe a shorthand) and raw
	/// text.
	unresolved: SmallVec<[(Property, &'a str); 4]>,
}

impl<'a> Declared<'a> {
	/// Applies one declaration on top of what is declared so far.
	fn apply(&mut self, declaration: &'a Declaration) {
		let property = declaration.property;
		match &declaration.value {
			DeclValue::Custom { name, value } => self.customs.push((name.as_str(), value.as_str())),
			DeclValue::Unresolved(raw) => {
				let index = u16::try_from(self.unresolved.len()).unwrap_or(u16::MAX);
				self.unresolved.push((property, raw.as_str()));
				if property.is_shorthand() {
					for &longhand in property.longhands() {
						self.slots[longhand as usize] = Slot::Unresolved(index);
					}
				} else {
					self.slots[property as usize] = Slot::Unresolved(index);
				}
			},
			DeclValue::Value(Value::Wide(wide)) if property == Property::All => {
				for (slot, &p) in self.slots.iter_mut().zip(Property::LONGHANDS) {
					if p != Property::All {
						*slot = Slot::Wide(*wide);
					}
				}
			},
			DeclValue::Value(_) if property.is_shorthand() || property == Property::Custom => {},
			DeclValue::Value(Value::Wide(wide)) => self.slots[property as usize] = Slot::Wide(*wide),
			DeclValue::Value(value) => self.slots[property as usize] = Slot::Value(value),
		}
	}
}

/// Longhands and values a `var()` declaration expands to.
type Expanded = Vec<(Property, Value)>;

/// Runs the cascade for an element or pseudo-element.
pub(super) fn cascade(input: &CascadeInput<'_>) -> ComputedStyle {
	let mut declared = Declared {
		slots:      vec![Slot::None; LONGHANDS],
		customs:    SmallVec::new(),
		unresolved: SmallVec::new(),
	};
	for important in [false, true] {
		let mut hints = (!important).then_some(input.hints);
		for m in input.matched.iter().filter(|m| m.pseudo == input.pseudo) {
			if m.rule.origin == Origin::Author
				&& let Some(hints) = hints.take()
			{
				for d in hints {
					declared.apply(d);
				}
			}
			for d in m
				.rule
				.declarations
				.iter()
				.filter(|d| d.important == important)
			{
				declared.apply(d);
			}
		}
		for d in hints.unwrap_or_default() {
			declared.apply(d);
		}
		for d in input.inline.iter().filter(|d| d.important == important) {
			declared.apply(d);
		}
	}
	let vars = custom_properties(&declared.customs, input.parent.map(|p| &p.vars), input.old_vars);
	compute(input, &declared, vars)
}

/// Builds the custom property map: inherited from the parent, with this
/// element's declarations (their own `var()` references substituted).
fn custom_properties(
	customs: &[(&str, &str)],
	parent: Option<&Rc<Vars>>,
	old: Option<&Rc<Vars>>,
) -> Rc<Vars> {
	let inherited = || parent.cloned().unwrap_or_default();
	if customs.is_empty() {
		return inherited();
	}
	let empty = Vars::default();
	let parent_map: &Vars = parent.map_or(&empty, |p| &**p);
	let mut own: Vec<(&str, &str)> = Vec::with_capacity(customs.len());
	for &(name, raw) in customs {
		match own.iter_mut().find(|(n, _)| *n == name) {
			Some(entry) => entry.1 = raw,
			None => own.push((name, raw)),
		}
	}
	let lookup = |name: &str| -> Option<String> {
		match own.iter().find(|(n, _)| *n == name) {
			Some((_, raw)) => match raw.trim() {
				"initial" => None,
				"inherit" | "unset" => parent_map.get(name).map(|v| v.to_string()),
				raw => Some(raw.to_owned()),
			},
			None => parent_map.get(name).map(|v| v.to_string()),
		}
	};
	let mut map = parent_map.clone();
	for &(name, raw) in &own {
		let value = match raw.trim() {
			"initial" => None,
			"inherit" | "unset" => parent_map.get(name).cloned(),
			raw if css::contains_var(raw) => css::substitute_vars(raw, &lookup).map(Rc::from),
			raw => Some(Rc::from(raw)),
		};
		match value {
			Some(v) => {
				map.insert(Rc::from(name), v);
			},
			None => {
				map.remove(name);
			},
		}
	}
	if let Some(old) = old
		&& **old == map
	{
		return Rc::clone(old);
	}
	if let Some(parent) = parent
		&& **parent == map
	{
		return Rc::clone(parent);
	}
	Rc::new(map)
}

/// Turns declared values into computed values.
fn compute(input: &CascadeInput<'_>, declared: &Declared<'_>, vars: Rc<Vars>) -> ComputedStyle {
	let initial = input.initial;
	let parent = input.parent.unwrap_or(initial);
	let lookup = |name: &str| vars.get(name).map(|v| v.to_string());
	let mut resolved: SmallVec<[Option<Expanded>; 4]> =
		SmallVec::from_elem(None, declared.unresolved.len());
	let mut failed: SmallVec<[bool; 4]> = SmallVec::from_elem(false, declared.unresolved.len());
	let mut fresh = [0_u64; WORDS];
	let mut values: Vec<Value> = Vec::with_capacity(LONGHANDS);
	for (i, &p) in Property::LONGHANDS.iter().enumerate() {
		let inherit = || parent.values[i].clone();
		let reset = || initial.values[i].clone();
		let unset = || if p.inherited() { inherit() } else { reset() };
		let wide = |w: CssWide| match w {
			CssWide::Inherit => inherit(),
			CssWide::Initial => reset(),
			CssWide::Unset => unset(),
		};
		let value = match declared.slots[i] {
			Slot::None => unset(),
			Slot::Wide(w) => wide(w),
			Slot::Value(v) => {
				fresh[i / 64] |= 1 << (i % 64);
				v.clone()
			},
			Slot::Unresolved(k) => {
				let k = usize::from(k);
				if resolved[k].is_none() && !failed[k] {
					let (property, raw) = declared.unresolved[k];
					match css::resolve_unresolved(property, raw, &lookup) {
						Ok(list) => resolved[k] = Some(list),
						Err(_) => failed[k] = true,
					}
				}
				match resolved[k]
					.as_ref()
					.and_then(|list| list.iter().find(|(q, _)| *q == p))
				{
					Some((_, Value::Wide(w))) => wide(*w),
					Some((_, v)) => {
						fresh[i / 64] |= 1 << (i % 64);
						v.clone()
					},
					None => unset(),
				}
			},
		};
		values.push(value);
	}
	let is_fresh = |p: Property| fresh[p as usize / 64] & (1 << (p as usize % 64)) != 0;
	let [vw, vh] = input.viewport;
	let parent_size = parent.font_size();
	if is_fresh(Property::FontSize) {
		let cx = LengthContext {
			em:              parent_size,
			percent_base:    parent_size,
			viewport_width:  vw,
			viewport_height: vh,
		};
		if let Value::Length(l) = &values[Property::FontSize as usize] {
			let px = l.resolve(&cx);
			values[Property::FontSize as usize] = Value::Length(Length::Px(px));
		}
	}
	let em = match &values[Property::FontSize as usize] {
		Value::Length(Length::Px(px)) => *px,
		_ => 16.0,
	};
	let cx = LengthContext { em, percent_base: 0.0, viewport_width: vw, viewport_height: vh };
	for (i, &p) in Property::LONGHANDS.iter().enumerate() {
		if p != Property::FontSize && is_fresh(p) {
			absolutize(&mut values[i], &cx);
		}
	}
	if is_fresh(Property::Color)
		&& values[Property::Color as usize] == Value::Keyword(Keyword::CurrentColor)
	{
		values[Property::Color as usize] = parent.values[Property::Color as usize].clone();
	}
	if is_fresh(Property::LineHeight)
		&& let Value::Length(Length::Percent(pc)) = values[Property::LineHeight as usize]
	{
		values[Property::LineHeight as usize] = Value::Length(Length::Px(pc / 100.0 * em));
	}
	if let Value::Keyword(k @ (Keyword::Bolder | Keyword::Lighter)) =
		values[Property::FontWeight as usize]
	{
		let base = parent.number(Property::FontWeight).unwrap_or(400.0);
		values[Property::FontWeight as usize] =
			Value::Number(relative_weight(base, k == Keyword::Bolder));
	}
	for (style, width) in [
		(Property::BorderTopStyle, Property::BorderTopWidth),
		(Property::BorderRightStyle, Property::BorderRightWidth),
		(Property::BorderBottomStyle, Property::BorderBottomWidth),
		(Property::BorderLeftStyle, Property::BorderLeftWidth),
		(Property::OutlineStyle, Property::OutlineWidth),
	] {
		if matches!(values[style as usize], Value::Keyword(Keyword::None | Keyword::Hidden)) {
			values[width as usize] = Value::Length(Length::Px(0.0));
		}
	}
	let out_of_flow = matches!(
		values[Property::Position as usize],
		Value::Keyword(Keyword::Absolute | Keyword::Fixed)
	);
	if input.blockify || out_of_flow {
		let display = &mut values[Property::Display as usize];
		if let Value::Keyword(k) = display {
			*k = blockified(*k);
		}
	}
	ComputedStyle { values: values.into_boxed_slice(), vars, viewport: input.viewport }
}

/// The blockified `display` of a flex/grid item or out-of-flow box.
pub(super) const fn blockified(display: Keyword) -> Keyword {
	match display {
		Keyword::Inline
		| Keyword::InlineBlock
		| Keyword::TableRow
		| Keyword::TableCell
		| Keyword::TableRowGroup
		| Keyword::TableHeaderGroup => Keyword::Block,
		Keyword::InlineFlex => Keyword::Flex,
		Keyword::InlineGrid => Keyword::Grid,
		Keyword::WebkitInlineBox => Keyword::WebkitBox,
		other => other,
	}
}

/// `bolder` / `lighter` relative to the parent's weight (CSS Fonts 4 table).
fn relative_weight(parent: f32, bolder: bool) -> f32 {
	if bolder {
		if parent < 350.0 {
			400.0
		} else if parent < 550.0 {
			700.0
		} else {
			parent.max(900.0)
		}
	} else if parent < 550.0 {
		100.0_f32.min(parent)
	} else if parent < 750.0 {
		400.0
	} else {
		700.0
	}
}

/// Converts `em`, `vw` and `vh` (also inside `calc()`) to px throughout a
/// value; percentages stay.
pub(super) fn absolutize(value: &mut Value, cx: &LengthContext) {
	match value {
		Value::Length(l) => length(l, cx),
		Value::Radius(h, v) => {
			length(h, cx);
			length(v, cx);
		},
		Value::Position(p) => {
			length(&mut p.x, cx);
			length(&mut p.y, cx);
		},
		Value::Positions(list) => {
			for p in list {
				length(&mut p.x, cx);
				length(&mut p.y, cx);
			}
		},
		Value::Sizes(list) => {
			for size in list {
				if let BgSize::Explicit(w, h) = size {
					w.iter_mut().chain(h.iter_mut()).for_each(|l| length(l, cx));
				}
			}
		},
		Value::Shadows(list) => list.iter_mut().for_each(|s| shadow(s, cx)),
		Value::Transforms(list) => list.iter_mut().for_each(|t| transform(t, cx)),
		Value::Filters(list) => {
			for f in list {
				match f {
					FilterFn::Blur(l) => length(l, cx),
					FilterFn::DropShadow(s) => shadow(s, cx),
					_ => {},
				}
			}
		},
		Value::GridTracks(list) => list.iter_mut().for_each(|t| track(t, cx)),
		Value::Dashes(list) => list.iter_mut().for_each(|l| length(l, cx)),
		Value::ClipInset(rect) => {
			for l in [&mut rect.top, &mut rect.right, &mut rect.bottom, &mut rect.left] {
				length(l, cx);
			}
			for (h, v) in &mut rect.radii {
				length(h, cx);
				length(v, cx);
			}
		},
		Value::Images(list) => list.iter_mut().for_each(|image| self::image(image, cx)),
		_ => {},
	}
}

/// Absolutizes one length.
fn length(l: &mut Length, cx: &LengthContext) {
	match l {
		Length::Em(e) => *l = Length::Px(*e * cx.em),
		Length::Vw(v) => *l = Length::Px(*v / 100.0 * cx.viewport_width),
		Length::Vh(v) => *l = Length::Px(*v / 100.0 * cx.viewport_height),
		Length::Calc(_) => {
			let Length::Calc(boxed) = std::mem::replace(l, Length::ZERO) else {
				return;
			};
			let mut tree = *boxed;
			calc(&mut tree, cx);
			*l = match tree.simplify() {
				Calc::Leaf(leaf) => leaf,
				Calc::Number(n) => Length::Px(n),
				other => Length::Calc(Box::new(other)),
			};
		},
		Length::Px(_) | Length::Percent(_) => {},
	}
}

/// Absolutizes the leaves of a calc tree.
fn calc(tree: &mut Calc, cx: &LengthContext) {
	match tree {
		Calc::Leaf(l) => length(l, cx),
		Calc::Number(_) => {},
		Calc::Sum(a, b) | Calc::Difference(a, b) | Calc::Product(a, b) | Calc::Quotient(a, b) => {
			calc(a, cx);
			calc(b, cx);
		},
		Calc::Min(items) | Calc::Max(items) => items.iter_mut().for_each(|c| calc(c, cx)),
	}
}

/// Absolutizes a shadow.
fn shadow(s: &mut Shadow, cx: &LengthContext) {
	for l in [&mut s.x, &mut s.y, &mut s.blur, &mut s.spread] {
		length(l, cx);
	}
}

/// Absolutizes a transform function.
fn transform(t: &mut TransformFn, cx: &LengthContext) {
	match t {
		TransformFn::Translate(x, y, z) => {
			length(x, cx);
			length(y, cx);
			length(z, cx);
		},
		TransformFn::Perspective(Some(l)) => length(l, cx),
		TransformFn::Interpolated { from, to, .. } => {
			from
				.iter_mut()
				.chain(to.iter_mut())
				.for_each(|t| transform(t, cx));
		},
		_ => {},
	}
}

/// Absolutizes a grid track size.
fn track(t: &mut TrackSize, cx: &LengthContext) {
	match t {
		TrackSize::Length(l) => length(l, cx),
		TrackSize::MinMax(a, b) => {
			track(a, cx);
			track(b, cx);
		},
		_ => {},
	}
}

/// Absolutizes gradient geometry.
fn image(image: &mut Image, cx: &LengthContext) {
	match image {
		Image::Linear(g) => g
			.stops
			.iter_mut()
			.filter_map(|s| s.position.as_mut())
			.for_each(|l| length(l, cx)),
		Image::Radial(g) => {
			match &mut g.size {
				RadialSize::Circle(r) => length(r, cx),
				RadialSize::Ellipse(a, b) => {
					length(a, cx);
					length(b, cx);
				},
				_ => {},
			}
			length(&mut g.position.x, cx);
			length(&mut g.position.y, cx);
			g.stops
				.iter_mut()
				.filter_map(|s| s.position.as_mut())
				.for_each(|l| length(l, cx));
		},
		Image::None | Image::Url(_) => {},
	}
}
