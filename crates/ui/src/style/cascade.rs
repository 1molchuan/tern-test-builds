//! The cascade proper: declared values from matched rules and inline style,
//! custom properties, `var()` resolution, inheritance and computed values.

use std::{
	borrow::Cow,
	cell::{Cell, RefCell},
	rc::{Rc, Weak},
};

use smallvec::SmallVec;
use stencil_hash::HashMap;

use super::{
	ComputedStyle, InlineStyle, Longhands, Vars, for_each_longhand,
	groups::{Values, ValuesDraft},
	has_longhand, initial_style,
	resolve::{Expanded, resolve_picking},
	sheet::{Matched, SheetOrigin},
};
use crate::{
	css::{
		self, BgSize, Calc, CssWide, DeclValue, Declaration, FilterFn, Image, Keyword, Length,
		LengthContext, Property, PseudoElement, RadialSize, Scheme, Shadow, TrackSize, TransformFn,
		Value,
	},
	gfx,
};

/// Number of built-in longhands.
const LONGHANDS: usize = Property::BUILTIN_LONGHANDS.len();
/// Words of a per-longhand bitset (built-in and registered longhands).
pub(super) const WORDS: usize = Property::LONGHAND_CAPACITY / 64;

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
	pub viewport:    gfx::Size,
	/// The box is blockified (root, flex/grid item).
	pub blockify:    bool,
	/// SVG content (inside an outer `svg`): its lengths are user units the
	/// outer `svg` maps, so it is never zoomed.
	pub svg_content: bool,
	/// The element's previous custom properties, reused when unchanged.
	pub old_vars:    Option<&'a Rc<Vars>>,
	/// The element's previous values, whose unchanged groups are reused.
	pub old_values:  Option<&'a Values>,
	/// Set by [`cascade`] when a declaration took a reset longhand's value
	/// from the parent (`inherit`): the result then depends on more of the
	/// parent than its inherited values, custom properties and whether it
	/// blockifies (what [`super::Walk::shared_style`] compares).
	pub reads_reset: Cell<bool>,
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
	/// Per built-in longhand slot.
	slots:      [Slot<'a>; LONGHANDS],
	/// The declared registered longhands' slots.
	registered: SmallVec<[(Property, Slot<'a>); 2]>,
	/// The longhands whose slot is not [`Slot::None`].
	mask:       Longhands,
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
				self.put(p, Slot::Inline);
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
						self.put(longhand, Slot::Unresolved(index));
					}
				} else {
					self.put(property, Slot::Unresolved(index));
				}
			},
			DeclValue::Value(Value::Wide(wide)) if property == Property::All => {
				for &p in Property::all_longhands() {
					if p != Property::All {
						self.put(p, Slot::Wide(*wide));
					}
				}
			},
			DeclValue::Value(_) if property.is_shorthand() || property == Property::Custom => {},
			DeclValue::Value(Value::Wide(wide)) => self.put(property, Slot::Wide(*wide)),
			DeclValue::Value(value) => self.put(property, Slot::Value(value)),
		}
	}

	/// Declares longhand `p` as `slot`.
	fn put(&mut self, p: Property, slot: Slot<'a>) {
		let i = p.index();
		if let Some(own) = self.slots.get_mut(i) {
			*own = slot;
		} else if let Some((_, own)) = self.registered.iter_mut().find(|(q, _)| *q == p) {
			*own = slot;
		} else {
			self.registered.push((p, slot));
		}
		self.mask[i / 64] |= 1 << (i % 64);
	}

	/// The slot of the longhand with id `i`.
	fn slot(&self, i: usize) -> Slot<'a> {
		match self.slots.get(i) {
			Some(&slot) => slot,
			None => self
				.registered
				.iter()
				.find(|(q, _)| q.index() == i)
				.map_or(Slot::None, |&(_, slot)| slot),
		}
	}
}

/// Runs the cascade for an element or pseudo-element.
pub(super) fn cascade(input: &CascadeInput<'_>) -> ComputedStyle {
	let mut declared = Declared {
		slots:      [Slot::None; LONGHANDS],
		registered: SmallVec::new(),
		mask:       [0; WORDS],
		customs:    SmallVec::new(),
		unresolved: SmallVec::new(),
	};
	each_declaration::<false>(input, |d| declared.apply(d));
	let parent = &input.parent.unwrap_or(input.initial).vars;
	let vars = custom_properties(&declared.customs, parent, input.old_vars);
	compute(input, &declared, vars)
}

/// The custom properties [`cascade`] would compute, without computing the
/// longhands: an element keeping its values under changed inherited
/// variables takes these.
pub(super) fn custom_vars(input: &CascadeInput<'_>) -> Rc<Vars> {
	let mut customs: SmallVec<[(&str, &str); 4]> = SmallVec::new();
	each_declaration::<true>(input, |item| {
		if let Item::Decl(d) = item
			&& let DeclValue::Custom { name, value } = &d.value
		{
			customs.push((name.as_str(), value.as_str()));
		}
	});
	let parent = &input.parent.unwrap_or(input.initial).vars;
	custom_properties(&customs, parent, input.old_vars)
}

/// Calls `f` with every declaration that applies, in ascending cascade
/// priority. Normal declarations walk the rules in rank order
/// ([`SheetOrigin`]) with presentational hints before the first author rule,
/// then the inline ones (the typed slots after the text declarations).
/// `!important` ones walk the ranks in reverse, inline `!important` between
/// the override's and the user's. `CUSTOM_ONLY` skips rules that declare no
/// custom properties, without changing where hints or inline text enter.
fn each_declaration<'a, const CUSTOM_ONLY: bool>(
	input: &CascadeInput<'a>,
	mut f: impl FnMut(Item<'a>),
) {
	let mut decl = |d: &'a Declaration| f(Item::Decl(d));
	let mut hints = Some(input.hints);
	for m in input.matched.iter().filter(|m| m.pseudo == input.pseudo) {
		if m.rule.origin == SheetOrigin::Author
			&& let Some(hints) = hints.take()
		{
			hints.iter().for_each(&mut decl);
		}
		if CUSTOM_ONLY && !m.rule.has_custom() {
			continue;
		}
		m.rule
			.declarations()
			.iter()
			.filter(|d| !d.important)
			.for_each(&mut decl);
	}
	hints.unwrap_or_default().iter().for_each(&mut decl);
	if let Some(inline) = input.inline {
		inline
			.rest()
			.iter()
			.filter(|d| !d.important)
			.for_each(&mut decl);
		if !CUSTOM_ONLY {
			inline.slotted().for_each(|p| f(Item::Slot(p)));
		}
	}
	let mut decl = |d: &'a Declaration| f(Item::Decl(d));
	let mut inline = input.inline;
	let ranks = input
		.matched
		.chunk_by(|a, b| a.rule.rank.get() == b.rule.rank.get());
	for rank in ranks.rev() {
		if rank[0].rule.origin.above_inline()
			&& let Some(inline) = inline.take()
		{
			inline
				.rest()
				.iter()
				.filter(|d| d.important)
				.for_each(&mut decl);
		}
		for m in rank.iter().filter(|m| m.pseudo == input.pseudo) {
			if CUSTOM_ONLY && !m.rule.has_custom() {
				continue;
			}
			m.rule
				.declarations()
				.iter()
				.filter(|d| d.important)
				.for_each(&mut decl);
		}
	}
	if let Some(inline) = inline {
		inline
			.rest()
			.iter()
			.filter(|d| d.important)
			.for_each(&mut decl);
	}
}

/// Builds the custom property map: inherited from the parent, with this
/// element's declarations (their own `var()` references substituted).
fn custom_properties(
	customs: &[(&str, &str)],
	parent: &Rc<Vars>,
	old: Option<&Rc<Vars>>,
) -> Rc<Vars> {
	if customs.is_empty() {
		return Rc::clone(parent);
	}
	let mut own: SmallVec<[(&str, &str); 4]> = SmallVec::new();
	for &(name, raw) in customs {
		match own.iter_mut().find(|(n, _)| *n == name) {
			Some(entry) => entry.1 = raw,
			None => own.push((name, raw)),
		}
	}
	let get = |name: &str| parent.get(name).map(Rc::as_ref);
	let lookup = |name: &str| match own.iter().find(|(n, _)| *n == name) {
		Some(&(_, raw)) => match raw.trim() {
			"initial" => None,
			"inherit" | "unset" => get(name),
			raw => Some(raw),
		},
		None => get(name),
	};
	// The values stay borrowed until they go into a new map.
	let values: SmallVec<[Own<'_>; 4]> = own
		.iter()
		.map(|&(name, raw)| {
			let value = match raw.trim() {
				"initial" => None,
				"inherit" | "unset" => get(name).map(Cow::Borrowed),
				raw if css::contains_var(raw) => css::substitute_vars(raw, &lookup).map(Cow::Owned),
				raw => Some(Cow::Borrowed(raw)),
			};
			(name, value)
		})
		.collect();
	let values = values.iter().map(|(name, value)| (*name, value.as_deref()));
	if let Some(old) = old
		&& !Rc::ptr_eq(old, parent)
		&& old.is_with(parent, values.clone())
	{
		return Rc::clone(old);
	}
	if values.clone().all(|(name, value)| get(name) == value) {
		return Rc::clone(parent);
	}
	Rc::new(parent.with(values, old.map(Rc::as_ref)))
}

/// A custom property an element declares and its substituted value (`None`:
/// guaranteed-invalid), borrowed until it goes into a new map.
type Own<'a> = (&'a str, Option<Cow<'a, str>>);

/// Turns declared values into computed values.
#[expect(
	clippy::iter_with_drain,
	reason = "the declared values' Vec goes back to `DECLARED_VALUES` with its capacity"
)]
fn compute(input: &CascadeInput<'_>, declared: &Declared<'_>, vars: Rc<Vars>) -> ComputedStyle {
	let initial = input.initial;
	let parent = input.parent.unwrap_or(initial);
	// Per pending `var()` declaration: `None` until resolved, then its
	// longhands (`None`: invalid at computed-value time).
	let mut resolved: SmallVec<[Option<Option<Expanded>>; 4]> =
		SmallVec::from_elem(None, declared.unresolved.len());
	// Whether a declared value picked a `light-dark()` branch.
	let mut reads_scheme = false;
	// `light-dark()` anywhere on the element picks by its own `color-scheme`,
	// so that computes first (inherited unless declared; `initial` is light).
	let scheme = match declared.slots[Property::ColorScheme.index()] {
		Slot::Value(v) => Scheme::of(v),
		Slot::Wide(CssWide::Initial) => Scheme::Light,
		// `color-scheme` has no inline slot.
		Slot::None | Slot::Wide(_) | Slot::Inline => parent.scheme(),
		Slot::Unresolved(k) => {
			let (property, raw) = declared.unresolved[usize::from(k)];
			let (list, picked) = resolve_kept(property, raw, &vars, parent.scheme());
			reads_scheme |= picked;
			list
				.and_then(|list| {
					list
						.iter()
						.find(|(p, _)| *p == Property::ColorScheme)
						.map(|(_, v)| Scheme::of(v))
				})
				.unwrap_or_else(|| parent.scheme())
		},
	};
	// Undeclared longhands keep the groups they start from: the parent's
	// values for inherited ones, the undeclared style's for reset ones.
	let (undeclared, inherits) = undeclared();
	let mut values = ValuesDraft::new(&parent.values, &undeclared.values);
	// Declared values but `zoom` and `font-size`, made absolute once those
	// are known and stored only where they differ: one equal to the parent's
	// or the undeclared style's leaves its group shared.
	let mut declared_values = DECLARED_VALUES.take();
	let mut declared_zoom = None;
	let mut declared_size = None;
	let mut fresh: Longhands = [0; WORDS];
	// Longhands whose value is the parent's.
	let mut inherited: Longhands = std::array::from_fn(|w| inherits[w] & !declared.mask[w]);
	for (word, &bits) in declared.mask.iter().enumerate() {
		let mut rest = bits;
		while rest != 0 {
			let i = word * 64 + rest.trailing_zeros() as usize;
			let bit = rest.isolate_lowest_one();
			rest &= rest - 1;
			let p = Property::from_index(i);
			// The declared value, or the CSS-wide keyword it amounts to.
			let cascaded = match declared.slot(i) {
				Slot::None => Err(CssWide::Unset),
				Slot::Wide(w) => Err(w),
				// No unit conversion touches it: it goes in as it is, copied
				// only where it differs from the value the group starts with.
				Slot::Value(v) if plain(p, v) => {
					fresh[word] |= bit;
					values.copy(p, v);
					continue;
				},
				Slot::Value(v) => Ok(v.clone()),
				Slot::Inline => match input.inline.and_then(|inline| inline.value(p)) {
					Some(Value::Wide(w)) => Err(w),
					Some(v) => Ok(v),
					None => Err(CssWide::Unset),
				},
				Slot::Unresolved(k) => {
					let k = usize::from(k);
					let list = resolved[k].get_or_insert_with(|| {
						let (property, raw) = declared.unresolved[k];
						let (list, picked) = resolve_kept(property, raw, &vars, scheme);
						reads_scheme |= picked;
						list
					});
					match list
						.as_deref()
						.and_then(|list| list.iter().find(|(q, _)| *q == p))
					{
						Some((_, Value::Wide(w))) => Err(*w),
						// No unit conversion touches it: it goes in as it is,
						// without a copy to convert.
						Some((_, v)) if plain(p, v) => {
							fresh[word] |= bit;
							values.copy(p, v);
							continue;
						},
						Some((_, v)) => Ok(v.clone()),
						None => Err(CssWide::Unset),
					}
				},
			};
			match cascaded {
				Ok(value) => {
					fresh[word] |= bit;
					match p {
						Property::Zoom => declared_zoom = Some(value),
						Property::FontSize => declared_size = Some(value),
						_ => declared_values.push((p, value)),
					}
				},
				Err(w)
					if matches!(w, CssWide::Inherit)
						|| (matches!(w, CssWide::Unset) && inherits[word] & bit != 0) =>
				{
					if inherits[word] & bit == 0 {
						input.reads_reset.set(true);
					}
					inherited[word] |= bit;
					values.copy(p, parent.get(p));
				},
				Err(_) => values.copy(p, initial.get(p)),
			}
		}
	}
	let is_fresh = |p: Property| has_longhand(&fresh, p);
	// `zoom` computes to the effective zoom: the declared factor times the
	// parent's. Lengths the parent computed are at its zoom, so they are
	// rescaled to this element's; px this element declares are multiplied by
	// its zoom, `em` follows the zoomed font size.
	let parent_zoom = parent.zoom();
	let zoom = match declared_zoom {
		_ if input.svg_content => 1.0,
		Some(Value::Number(n)) => parent_zoom * n,
		_ => parent_zoom,
	};
	values.set(Property::Zoom, Value::Number(zoom));
	let rezoom = zoom / parent_zoom;
	if rezoom != 1.0 {
		let mut units = Units::rescale(rezoom);
		for_each_longhand(&inherited, |p| {
			if p != Property::Zoom && !unitless(values.get(p)) {
				absolutize(values.get_mut(p), &mut units);
			}
		});
	}
	let parent_size = parent.font_size() * rezoom;
	let mut units = Units::new(parent_size, input.viewport, zoom);
	// Stored once absolute: a size equal to the parent's keeps the font group
	// shared.
	if let Some(mut size) = declared_size {
		if let Value::Length(l) = &mut size {
			// Percentages of the parent's size are left for `resolve`.
			units.cx.percent_base = parent_size;
			length(l, &mut units);
			*l = Length::Px(l.resolve(&units.cx));
			units.cx.percent_base = 0.0;
		} else if let Value::Keyword(keyword) = size
			&& let Some(px) = font_size_keyword(keyword, parent_size, zoom)
		{
			size = Value::Length(Length::Px(px));
		}
		values.set(Property::FontSize, size);
	}
	units.cx.em = match values.get(Property::FontSize) {
		Value::Length(Length::Px(px)) => *px,
		_ => 16.0,
	};
	for (p, mut value) in declared_values.drain(..) {
		absolutize(&mut value, &mut units);
		values.set(p, value);
	}
	DECLARED_VALUES.set(declared_values);
	if is_fresh(Property::Color)
		&& *values.get(Property::Color) == Value::Keyword(Keyword::CurrentColor)
	{
		values.copy(Property::Color, parent.get(Property::Color));
	}
	if is_fresh(Property::LineHeight)
		&& let Value::Length(Length::Percent(pc)) = *values.get(Property::LineHeight)
	{
		values.set(Property::LineHeight, Value::Length(Length::Px(pc / 100.0 * units.cx.em)));
	}
	if let Value::Keyword(k @ (Keyword::Bolder | Keyword::Lighter)) =
		*values.get(Property::FontWeight)
	{
		let base = parent.number(Property::FontWeight).unwrap_or(400.0);
		values.set(Property::FontWeight, Value::Number(relative_weight(base, k == Keyword::Bolder)));
	}
	for (style, width) in STYLED_WIDTHS {
		if matches!(values.get(style), Value::Keyword(Keyword::None | Keyword::Hidden)) {
			values.set(width, Value::Length(Length::Px(0.0)));
		} else if !has_longhand(&declared.mask, width) {
			// The undeclared style's width is the 0 of its `none` style.
			values.copy(width, initial.get(width));
		}
	}
	let out_of_flow =
		matches!(values.get(Property::Position), Value::Keyword(Keyword::Absolute | Keyword::Fixed));
	// An absolutely positioned box does not float; a floated one is
	// blockified (CSS 2.1 §9.7).
	if out_of_flow && !matches!(values.get(Property::Float), Value::Keyword(Keyword::None)) {
		values.set(Property::Float, Value::Keyword(Keyword::None));
	}
	let floated = !matches!(values.get(Property::Float), Value::Keyword(Keyword::None));
	if (input.blockify || out_of_flow || floated)
		&& let Value::Keyword(k) = *values.get(Property::Display)
	{
		values.set(Property::Display, Value::Keyword(blockified(k)));
	}
	let values = values.finish(input.old_values);
	ComputedStyle { values, vars, reads_viewport: units.read_viewport, reads_scheme }
}

/// Computes CSS absolute sizes against the default 16px medium size, and
/// relative sizes against the rezoomed parent.
fn font_size_keyword(keyword: Keyword, parent: f32, zoom: f32) -> Option<f32> {
	let absolute = match keyword {
		Keyword::XxSmall => 9.0,
		Keyword::XSmall => 10.0,
		Keyword::Small => 13.0,
		Keyword::Medium => 16.0,
		Keyword::Large => 18.0,
		Keyword::XLarge => 24.0,
		Keyword::XxLarge => 32.0,
		Keyword::XxxLarge => 48.0,
		Keyword::Smaller => return Some(parent / 1.2),
		Keyword::Larger => return Some(parent * 1.2),
		_ => return None,
	};
	Some(absolute * zoom)
}

/// Whether a cascaded value goes in as it is: no unit conversion touches it
/// ([`unitless`]) and it is neither `zoom` nor `font-size`, whose lengths
/// compute against the parent ([`compute`]).
const fn plain(p: Property, value: &Value) -> bool {
	unitless(value) && !matches!(p, Property::Zoom | Property::FontSize)
}

/// Whether [`absolutize`] leaves `value` as it is under any units: it holds
/// no length, so the cascade stores it without a copy to convert.
const fn unitless(value: &Value) -> bool {
	matches!(
		value,
		Value::Keyword(_)
			| Value::Color(_)
			| Value::Number(_)
			| Value::Integer(_)
			| Value::Percentage(_)
			| Value::Time(_)
			| Value::Keywords(_)
			| Value::FontFamilies(_)
			| Value::Timings(_)
			| Value::Times(_)
			| Value::TransitionProperties(_)
			| Value::AnimationNames(_)
			| Value::IterationCounts(_)
			| Value::Timelines(_)
			| Value::Ident(_)
	)
}

/// A [`resolve`] result kept with what it was computed from.
struct Resolution {
	/// The custom properties, held weakly: their allocation stays reserved,
	/// so their address in the key cannot come back as another map, yet the
	/// map itself goes with its last element.
	vars:     Weak<Vars>,
	/// The declared text: its address in the key can come back as other
	/// text (an inline declaration rewritten in place, a dropped sheet).
	raw:      Box<str>,
	/// What it resolved to.
	expanded: Option<Expanded>,
	/// Whether it picked a `light-dark()` branch.
	picked:   bool,
}

/// The property, whether the scheme is dark, and the addresses of the custom
/// properties and of the declared text, with its length.
type ResolutionKey = (Property, bool, usize, usize, usize);

/// [`Resolution`]s kept at most; the memo starts over past it.
const RESOLUTIONS: usize = 2048;

/// [`resolve`] results by declaration, custom properties and scheme.
#[derive(Default)]
struct Resolutions {
	/// The results.
	entries:       HashMap<ResolutionKey, Resolution>,
	/// [`css::registrations`] when they were computed.
	registrations: usize,
}

thread_local! {
	/// A declaration under the same custom properties and scheme resolves
	/// to the same values until longhands or functions register
	/// ([`resolve_kept`]).
	static RESOLVED: RefCell<Resolutions> = RefCell::default();
}

/// [`resolve`], computed once per declaration, custom properties in scope
/// and scheme: every element reading a token under one theme root, and each
/// restyle of it, substitutes and looks up the same text.
///
/// The result is a pure function of the property, the declared text, the
/// values in `vars` (a map is never changed once shared), the scheme and
/// the registered longhands and functions. An entry is used only for the
/// same `vars` allocation and equal text, and all go when something
/// registers. Also returns whether it picked a `light-dark()` branch
/// ([`resolve_picking`]).
fn resolve_kept(
	property: Property,
	raw: &str,
	vars: &Rc<Vars>,
	scheme: Scheme,
) -> (Option<Expanded>, bool) {
	let dark = scheme == Scheme::Dark;
	let key = (property, dark, Rc::as_ptr(vars).addr(), raw.as_ptr().addr(), raw.len());
	let registrations = css::registrations();
	let kept = RESOLVED.with_borrow_mut(|memo| {
		if memo.registrations != registrations {
			memo.entries.clear();
			memo.registrations = registrations;
		}
		memo
			.entries
			.get(&key)
			.filter(|hit| std::ptr::eq(hit.vars.as_ptr(), Rc::as_ptr(vars)) && *hit.raw == *raw)
			.map(|hit| (hit.expanded.clone(), hit.picked))
	});
	if let Some(kept) = kept {
		return kept;
	}
	let (expanded, picked) = resolve_picking(property, raw, vars, scheme);
	RESOLVED.with_borrow_mut(|memo| {
		if memo.entries.len() >= RESOLUTIONS {
			memo.entries.clear();
		}
		let resolution = Resolution {
			vars: Rc::downgrade(vars),
			raw: raw.into(),
			expanded: expanded.clone(),
			picked,
		};
		memo.entries.insert(key, resolution);
	});
	(expanded, picked)
}

/// Border and outline styles with the width that computes to 0 under them
/// when they are `none` or `hidden`.
const STYLED_WIDTHS: [(Property, Property); 5] = [
	(Property::BorderTopStyle, Property::BorderTopWidth),
	(Property::BorderRightStyle, Property::BorderRightWidth),
	(Property::BorderBottomStyle, Property::BorderBottomWidth),
	(Property::BorderLeftStyle, Property::BorderLeftWidth),
	(Property::OutlineStyle, Property::OutlineWidth),
];

/// [`UNDECLARED`]'s contents, for the longhands registered when built.
struct Undeclared {
	/// What an element declaring nothing computes for every reset longhand:
	/// the initial values, border and outline widths 0 under their initial
	/// `none` styles. The cascade shares its reset groups.
	style:     Rc<ComputedStyle>,
	/// Inherited longhands, built-in and registered.
	inherited: Longhands,
}

impl Undeclared {
	/// For the longhands registered so far.
	fn now() -> Self {
		let mut style = (*initial_style()).clone();
		for (_, width) in STYLED_WIDTHS {
			style.values.set(width, Value::Length(Length::Px(0.0)));
		}
		let mut inherited = [0; WORDS];
		for &p in Property::all_longhands() {
			if p.inherited() {
				let i = p.index();
				inherited[i / 64] |= 1 << (i % 64);
			}
		}
		Self { style: Rc::new(style), inherited }
	}
}

thread_local! {
	/// The undeclared style and the inherited longhands, rebuilt when
	/// longhands register ([`undeclared`]).
	static UNDECLARED: RefCell<Undeclared> = RefCell::new(Undeclared::now());
	/// [`compute`]'s list of declared values, kept for its allocation.
	static DECLARED_VALUES: Cell<Vec<(Property, Value)>> = const { Cell::new(Vec::new()) };
}

/// The shared undeclared style and the inherited longhands ([`UNDECLARED`]),
/// rebuilt first when longhands registered since; otherwise one atomic load.
fn undeclared() -> (Rc<ComputedStyle>, Longhands) {
	UNDECLARED.with_borrow_mut(|undeclared| {
		if !undeclared.style.values.covers_registered() {
			*undeclared = Undeclared::now();
		}
		(Rc::clone(&undeclared.style), undeclared.inherited)
	})
}

/// The shared undeclared style ([`UNDECLARED`]).
pub fn undeclared_style() -> Rc<ComputedStyle> {
	undeclared().0
}

/// Sets animated values over `style` with their `em` (against `style`'s font
/// size, as used-value resolution reads it), `vw` and `vh` in px, as the
/// cascade leaves every computed length; keyframes carry declared values,
/// their px already zoomed by the sampler ([`zoom_lengths`]).
pub(super) fn apply_overlay(
	style: &mut ComputedStyle,
	overlay: &[(Property, Value)],
	viewport: gfx::Size,
) {
	for (property, value) in overlay {
		style.values.copy(*property, value);
	}
	let mut units = Units::new(style.em(), viewport, 1.0);
	for (property, _) in overlay {
		if !unitless(style.values.get(*property)) {
			absolutize(style.values.get_mut(*property), &mut units);
		}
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

impl css::Absolutize for Units {
	fn length(&mut self, l: &mut Length) {
		length(l, self);
	}

	fn image(&mut self, i: &mut Image) {
		image(i, self);
	}

	fn zoom(&self) -> f32 {
		self.zoom
	}
}

impl Units {
	const fn new(em: f32, viewport: gfx::Size, zoom: f32) -> Self {
		Self {
			cx: LengthContext {
				em,
				percent_base: 0.0,
				viewport_width: viewport.w,
				viewport_height: viewport.h,
			},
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
		Value::Length(l) | Value::Remembered(Some(l)) => length(l, cx),
		Value::LengthPair(list) => list.iter_mut().for_each(|l| length(l, cx)),
		Value::Native(native) => native.absolutize(cx),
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
					FilterFn::Registered { args, .. } => self::args(args, cx),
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
		Value::Ranges(list) => Rc::make_mut(list)
			.iter_mut()
			.flatten()
			.flatten()
			.for_each(|l| length(l, cx)),
		_ => {},
	}
}

/// Absolutizes one length.
fn length(l: &mut Length, cx: &mut Units) {
	match l {
		Length::Px(v) => *v *= cx.zoom,
		Length::Em(_) | Length::Ch(_) | Length::Vw(_) | Length::Vh(_) if !cx.relative => {},
		Length::Em(e) => *l = Length::Px(*e * cx.cx.em),
		Length::Ch(c) => *l = Length::Px(*c * css::CH_EM * cx.cx.em),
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
		TrackSize::Length(l) | TrackSize::FitContent(l) => length(l, cx),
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
		Image::Conic(g) => {
			length(&mut g.position.x, cx);
			length(&mut g.position.y, cx);
		},
		Image::Registered { args, .. } | Image::Paint { args, .. } => self::args(args, cx),
		Image::None | Image::Url(_) => {},
	}
}

/// Absolutizes a registered function's arguments, copying them only when
/// one has a length.
fn args(args: &mut Rc<[Value]>, cx: &mut Units) {
	let plain = |a: &Value| matches!(a, Value::Number(_) | Value::Color(_) | Value::Keyword(_));
	if !args.iter().all(plain) {
		for a in Rc::make_mut(args).iter_mut() {
			absolutize(a, cx);
		}
	}
}
