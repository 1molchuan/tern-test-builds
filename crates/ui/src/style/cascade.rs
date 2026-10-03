//! The cascade proper: declared values from matched rules and inline style,
//! custom properties, `var()` resolution, inheritance and computed values.

use std::rc::Rc;

use smallvec::SmallVec;

use super::{
	ComputedStyle, InlineStyle, Vars,
	sheet::{Matched, Origin},
};
use crate::css::{
	self, BgSize, Calc, CssWide, DeclValue, Declaration, FilterFn, Image, Keyword, Length,
	LengthContext, Property, PseudoElement, RadialSize, Scheme, Shadow, TrackSize, TransformFn,
	Value,
};

/// Number of longhands.
const LONGHANDS: usize = Property::LONGHANDS.len();
/// Words of a per-longhand bitset.
pub(super) const WORDS: usize = LONGHANDS.div_ceil(64);

/// Everything one cascade run reads.
pub(super) struct CascadeInput<'a> {
	/// Rules that matched the element, in ascending cascade priority.
	pub matched:     &'a [Matched],
	/// Which rules apply: the element's (`None`) or a pseudo-element's.
	pub pseudo:      Option<PseudoElement>,
	/// Inline style (elements only).
	pub inline:      Option<&'a InlineStyle>,
	/// Presentational hints (SVG presentation attributes): author-level
	/// declarations ordered before every author rule.
	pub hints:       &'a [Declaration],
	/// The parent's (or, for pseudo-elements, the host's) computed style.
	pub parent:      Option<&'a ComputedStyle>,
	/// Every longhand at its initial value.
	pub initial:     &'a ComputedStyle,
	/// Viewport size in CSS px.
	pub viewport:    [f32; 2],
	/// The box is blockified (root, flex/grid item).
	pub blockify:    bool,
	/// SVG content (inside an outer `svg`): its lengths are user units the
	/// outer `svg` maps, so it is never zoomed.
	pub svg_content: bool,
	/// The element's previous custom properties, reused when unchanged.
	pub old_vars:    Option<&'a Rc<Vars>>,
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
	/// The element's inline slot for this longhand; [`InlineStyle::value`]
	/// resolves it.
	Inline,
}

/// One item of [`each_declaration`].
#[derive(Clone, Copy)]
enum Item<'a> {
	/// A declaration.
	Decl(&'a Declaration),
	/// A longhand held typed in the element's inline style.
	Slot(Property),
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
	fn apply(&mut self, item: Item<'a>) {
		let declaration = match item {
			Item::Decl(d) => d,
			Item::Slot(p) => {
				self.slots[p as usize] = Slot::Inline;
				return;
			},
		};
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
	each_declaration(input, |d| declared.apply(d));
	let vars = custom_properties(&declared.customs, input.parent.map(|p| &p.vars), input.old_vars);
	compute(input, &declared, vars)
}

/// The custom properties [`cascade`] would compute, without computing the
/// longhands: an element keeping its values under changed inherited
/// variables takes these.
pub(super) fn custom_vars(input: &CascadeInput<'_>) -> Rc<Vars> {
	let mut customs: SmallVec<[(&str, &str); 4]> = SmallVec::new();
	each_declaration(input, |item| {
		if let Item::Decl(d) = item
			&& let DeclValue::Custom { name, value } = &d.value
		{
			customs.push((name.as_str(), value.as_str()));
		}
	});
	custom_properties(&customs, input.parent.map(|p| &p.vars), input.old_vars)
}

/// Calls `f` with every declaration that applies, in ascending cascade
/// priority: normal then `!important`, each with presentational hints
/// before the first author rule and inline declarations last (the inline
/// typed slots, normal priority, after the inline text declarations).
fn each_declaration<'a>(input: &CascadeInput<'a>, mut f: impl FnMut(Item<'a>)) {
	for important in [false, true] {
		let mut decl = |d: &'a Declaration| f(Item::Decl(d));
		let mut hints = (!important).then_some(input.hints);
		for m in input.matched.iter().filter(|m| m.pseudo == input.pseudo) {
			if m.rule.origin == Origin::Author
				&& let Some(hints) = hints.take()
			{
				hints.iter().for_each(&mut decl);
			}
			m.rule
				.declarations
				.iter()
				.filter(|d| d.important == important)
				.for_each(&mut decl);
		}
		hints.unwrap_or_default().iter().for_each(&mut decl);
		let Some(inline) = input.inline else { continue };
		inline
			.rest()
			.iter()
			.filter(|d| d.important == important)
			.for_each(&mut decl);
		if !important {
			inline.slotted().for_each(|p| f(Item::Slot(p)));
		}
	}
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
	let values: SmallVec<[_; 4]> = own
		.iter()
		.map(|&(name, raw)| {
			let value = match raw.trim() {
				"initial" => None,
				"inherit" | "unset" => parent_map.get(name).cloned(),
				raw if css::contains_var(raw) => css::substitute_vars(raw, &lookup).map(Rc::from),
				raw => Some(Rc::from(raw)),
			};
			(name, value)
		})
		.collect();
	if let Some(old) = old
		&& applies(old, parent_map, &values)
	{
		return Rc::clone(old);
	}
	if let Some(parent) = parent
		&& values
			.iter()
			.all(|(name, value)| parent.get(*name) == value.as_ref())
	{
		return Rc::clone(parent);
	}
	let mut map = parent_map.clone();
	for (name, value) in values {
		match value {
			Some(v) => {
				map.insert(Rc::from(name), v);
			},
			None => {
				map.remove(name);
			},
		}
	}
	Rc::new(map)
}

/// Whether `map` is `parent` with `own` set (`None` removes the name),
/// checked without building that map.
fn applies(map: &Vars, parent: &Vars, own: &[(&str, Option<Rc<str>>)]) -> bool {
	let added = own
		.iter()
		.filter(|(name, value)| value.is_some() && !parent.contains_key(*name))
		.count();
	let removed = own
		.iter()
		.filter(|(name, value)| value.is_none() && parent.contains_key(*name))
		.count();
	map.len() + removed == parent.len() + added
		&& own
			.iter()
			.all(|(name, value)| map.get(*name) == value.as_ref())
		&& parent.iter().all(|(name, value)| {
			own.iter().any(|(n, _)| **n == **name) || map.get(name) == Some(value)
		})
}

/// Turns declared values into computed values.
fn compute(input: &CascadeInput<'_>, declared: &Declared<'_>, vars: Rc<Vars>) -> ComputedStyle {
	let initial = input.initial;
	let parent = input.parent.unwrap_or(initial);
	let lookup = |name: &str| vars.get(name).map(|v| v.to_string());
	let mut resolved: SmallVec<[Option<Expanded>; 4]> =
		SmallVec::from_elem(None, declared.unresolved.len());
	let mut failed: SmallVec<[bool; 4]> = SmallVec::from_elem(false, declared.unresolved.len());
	// `light-dark()` anywhere on the element picks by its own `color-scheme`,
	// so that computes first (inherited unless declared; `initial` is light).
	let scheme = match declared.slots[Property::ColorScheme as usize] {
		Slot::Value(v) => Scheme::of(v),
		Slot::Wide(CssWide::Initial) => Scheme::Light,
		// `color-scheme` has no inline slot.
		Slot::None | Slot::Wide(_) | Slot::Inline => parent.scheme(),
		Slot::Unresolved(k) => {
			let (property, raw) = declared.unresolved[usize::from(k)];
			css::resolve_unresolved(property, raw, &lookup, parent.scheme())
				.ok()
				.and_then(|list| {
					list
						.into_iter()
						.find(|(p, _)| *p == Property::ColorScheme)
						.map(|(_, v)| Scheme::of(&v))
				})
				.unwrap_or_else(|| parent.scheme())
		},
	};
	let mut fresh = [0_u64; WORDS];
	// Longhands whose value is the parent's.
	let mut inherited = [0_u64; WORDS];
	// One allocation, written in place: the iterator is `TrustedLen`.
	let mut shared: Rc<[Value]> = Property::LONGHANDS
		.iter()
		.enumerate()
		.map(|(i, &p)| {
			let mut wide = |w: CssWide| {
				if matches!(w, CssWide::Inherit) || (matches!(w, CssWide::Unset) && p.inherited()) {
					inherited[i / 64] |= 1 << (i % 64);
					parent.values[i].clone()
				} else {
					initial.values[i].clone()
				}
			};
			let value = match declared.slots[i] {
				Slot::None => wide(CssWide::Unset),
				Slot::Wide(w) => wide(w),
				Slot::Value(v) => {
					fresh[i / 64] |= 1 << (i % 64);
					v.clone()
				},
				Slot::Inline => match input.inline.and_then(|inline| inline.value(p)) {
					Some(Value::Wide(w)) => wide(w),
					Some(v) => {
						fresh[i / 64] |= 1 << (i % 64);
						v
					},
					None => wide(CssWide::Unset),
				},
				Slot::Unresolved(k) => {
					let k = usize::from(k);
					if resolved[k].is_none() && !failed[k] {
						let (property, raw) = declared.unresolved[k];
						match css::resolve_unresolved(property, raw, &lookup, scheme) {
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
						None => wide(CssWide::Unset),
					}
				},
			};
			value
		})
		.collect();
	let Some(values) = Rc::get_mut(&mut shared) else {
		unreachable!("a freshly collected Rc is unique");
	};
	let is_fresh = |p: Property| fresh[p as usize / 64] & (1 << (p as usize % 64)) != 0;
	// `zoom` computes to the effective zoom: the declared factor times the
	// parent's. Lengths the parent computed are at its zoom, so they are
	// rescaled to this element's; px this element declares are multiplied by
	// its zoom, `em` follows the zoomed font size.
	let parent_zoom = parent.zoom();
	let zoom = if input.svg_content {
		1.0
	} else {
		match values[Property::Zoom as usize] {
			Value::Number(n) if is_fresh(Property::Zoom) => parent_zoom * n,
			_ => parent_zoom,
		}
	};
	values[Property::Zoom as usize] = Value::Number(zoom);
	let rezoom = zoom / parent_zoom;
	if rezoom != 1.0 {
		let mut units = Units::rescale(rezoom);
		for (i, &p) in Property::LONGHANDS.iter().enumerate() {
			if p != Property::Zoom && inherited[i / 64] & (1 << (i % 64)) != 0 {
				absolutize(&mut values[i], &mut units);
			}
		}
	}
	let parent_size = parent.font_size() * rezoom;
	let mut units = Units::new(parent_size, input.viewport, zoom);
	if is_fresh(Property::FontSize)
		&& let Value::Length(l) = &mut values[Property::FontSize as usize]
	{
		// Percentages of the parent's size are left for `resolve`.
		units.cx.percent_base = parent_size;
		length(l, &mut units);
		*l = Length::Px(l.resolve(&units.cx));
		units.cx.percent_base = 0.0;
	}
	units.cx.em = match &values[Property::FontSize as usize] {
		Value::Length(Length::Px(px)) => *px,
		_ => 16.0,
	};
	for (i, &p) in Property::LONGHANDS.iter().enumerate() {
		if p != Property::FontSize && is_fresh(p) {
			absolutize(&mut values[i], &mut units);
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
		values[Property::LineHeight as usize] = Value::Length(Length::Px(pc / 100.0 * units.cx.em));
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
	ComputedStyle { values: shared, vars, reads_viewport: units.read_viewport }
}

/// Sets animated values over `style` with their `em` (against `style`'s font
/// size, as used-value resolution reads it), `vw` and `vh` in px, as the
/// cascade leaves every computed length; keyframes carry declared values,
/// their px already zoomed by the sampler ([`zoom_lengths`]).
pub(super) fn apply_overlay(
	style: &mut ComputedStyle,
	overlay: &[(Property, Value)],
	viewport: [f32; 2],
) {
	let values = Rc::make_mut(&mut style.values);
	for (property, value) in overlay {
		values[*property as usize] = value.clone();
	}
	let mut units = Units::new(style.em(), viewport, 1.0);
	let values = Rc::make_mut(&mut style.values);
	for (property, _) in overlay {
		absolutize(&mut values[*property as usize], &mut units);
	}
	style.reads_viewport |= units.read_viewport;
}

/// What [`absolutize`] converts lengths with, and whether it read the viewport.
struct Units {
	/// `em` and the viewport (`percent_base` unused: percentages stay).
	cx:            LengthContext,
	/// Factor px lengths are multiplied by (the element's effective zoom).
	zoom:          f32,
	/// `em`, `vw` and `vh` convert to px; otherwise only px are zoomed.
	relative:      bool,
	/// Some `vw` / `vh` was converted.
	read_viewport: bool,
}

impl Units {
	const fn new(em: f32, [viewport_width, viewport_height]: [f32; 2], zoom: f32) -> Self {
		Self {
			cx: LengthContext { em, percent_base: 0.0, viewport_width, viewport_height },
			zoom,
			relative: true,
			read_viewport: false,
		}
	}

	/// Multiplies px by `zoom`, leaving relative units as they are.
	const fn rescale(zoom: f32) -> Self {
		Self {
			cx: LengthContext {
				em:              0.0,
				percent_base:    0.0,
				viewport_width:  0.0,
				viewport_height: 0.0,
			},
			zoom,
			relative: false,
			read_viewport: false,
		}
	}
}

/// Multiplies the px lengths throughout `value` by `zoom` (relative units
/// stay): the animation sampler zooms declared keyframes with it.
pub fn zoom_lengths(value: &mut Value, zoom: f32) {
	if zoom != 1.0 {
		absolutize(value, &mut Units::rescale(zoom));
	}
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
fn absolutize(value: &mut Value, cx: &mut Units) {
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
			for p in Rc::make_mut(list).iter_mut() {
				length(&mut p.x, cx);
				length(&mut p.y, cx);
			}
		},
		Value::Sizes(list) => {
			for size in Rc::make_mut(list).iter_mut() {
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
		Value::Images(list) => Rc::make_mut(list)
			.iter_mut()
			.for_each(|image| self::image(image, cx)),
		_ => {},
	}
}

/// Absolutizes one length.
fn length(l: &mut Length, cx: &mut Units) {
	match l {
		Length::Px(v) => *v *= cx.zoom,
		Length::Em(_) | Length::Vw(_) | Length::Vh(_) if !cx.relative => {},
		Length::Em(e) => *l = Length::Px(*e * cx.cx.em),
		Length::Vw(v) => {
			cx.read_viewport = true;
			*l = Length::Px(*v / 100.0 * cx.cx.viewport_width);
		},
		Length::Vh(v) => {
			cx.read_viewport = true;
			*l = Length::Px(*v / 100.0 * cx.cx.viewport_height);
		},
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
		Length::Percent(_) => {},
	}
}

/// Absolutizes the leaves of a calc tree.
fn calc(tree: &mut Calc, cx: &mut Units) {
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
fn shadow(s: &mut Shadow, cx: &mut Units) {
	for l in [&mut s.x, &mut s.y, &mut s.blur, &mut s.spread] {
		length(l, cx);
	}
}

/// Absolutizes a transform function.
fn transform(t: &mut TransformFn, cx: &mut Units) {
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
fn track(t: &mut TrackSize, cx: &mut Units) {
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
fn image(image: &mut Image, cx: &mut Units) {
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
