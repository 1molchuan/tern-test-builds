//! Longhands registered at boot ([`register_property`]): typed properties
//! apps and effect crates add next to the built-ins without patching this
//! crate.
//!
//! Registered longhands take the ids after the built-in ones, so per-longhand
//! tables and bitsets index them like built-ins. The table freezes at the
//! first parse or style computation ([`Property::all_longhands`]); from then
//! on ids, names and metadata are fixed and read without locks.

use std::sync::{LazyLock, OnceLock};

use cssparser::Parser;
use parking_lot::Mutex;

use crate::{
	keywords::Keyword,
	properties::{ALIASES, BUILTIN_LONGHAND_COUNT, IGNORED_PROPERTIES, Invalidation, Meta, Property},
	values::{self, Length, PResult, Value, invalid},
};

/// A registered longhand's value grammar and the [`Value`] it parses to.
#[derive(Clone, Copy, Debug)]
pub enum Syntax {
	/// `<number>`: [`Value::Number`].
	Number,
	/// `<length>` (a bare percentage is invalid): [`Value::Length`].
	Length,
	/// `<length-percentage>`: [`Value::Length`].
	LengthPercentage,
	/// `<time>`: [`Value::Time`] in seconds.
	Time,
	/// `<angle>`: [`Value::Number`] in degrees.
	Angle,
	/// `<color>`: [`Value::Color`], `currentcolor` as
	/// [`Keyword::CurrentColor`].
	Color,
	/// One of these (lowercase) identifiers: [`Value::Ident`].
	Ident(&'static [&'static str]),
	/// Two space-separated numbers ([`Value::NumberPair`]) or lengths
	/// ([`Value::LengthPair`]): `Pair(&Syntax::Number)`,
	/// `Pair(&Syntax::Length)` or `Pair(&Syntax::LengthPercentage)`.
	Pair(&'static Self),
	/// A comma-separated list of times ([`Value::Times`]) or identifiers
	/// ([`Value::Idents`]): `List(&Syntax::Time)` or `List(&Syntax::Ident(..))`.
	List(&'static Self),
	/// The registrant's own grammar, for values the other syntaxes cannot
	/// express.
	Native {
		/// Parses the whole value (CSS-wide keywords are handled before).
		parse:       fn(&mut Parser<'_>) -> PResult<Value>,
		/// Interpolates two parsed values at progress `t`; `None` interpolates
		/// by value kind ([`crate::interpolate`]).
		interpolate: Option<fn(&Value, &Value, f32) -> Value>,
	},
}

impl Syntax {
	/// Parses a value of this syntax (the caller checks exhaustion).
	pub(crate) fn parse(&self, input: &mut Parser<'_>) -> PResult<Value> {
		Ok(match self {
			Self::Number => Value::Number(values::number(input)?),
			Self::Length => Value::Length(length(input)?),
			Self::LengthPercentage => Value::Length(values::length(input, false)?),
			Self::Time => Value::Time(values::time(input)?),
			Self::Angle => Value::Number(values::angle(input)?),
			Self::Color => values::color_or_current(input)?
				.map_or(Value::Keyword(Keyword::CurrentColor), Value::Color),
			Self::Ident(names) => Value::Ident(ident(input, *names)?),
			Self::Pair(Self::Number) => {
				Value::NumberPair([values::number(input)?, values::number(input)?])
			},
			Self::Pair(Self::Length) => Value::LengthPair([length(input)?, length(input)?]),
			Self::Pair(Self::LengthPercentage) => {
				Value::LengthPair([values::length(input, false)?, values::length(input, false)?])
			},
			Self::List(Self::Time) => {
				Value::Times(input.parse_comma_separated(values::time)?.into())
			},
			Self::List(Self::Ident(names)) => {
				let names: &'static [&'static str] = *names;
				Value::Idents(input.parse_comma_separated(|i| ident(i, names).map(str::to_owned))?)
			},
			Self::Pair(_) | Self::List(_) => return invalid("unsupported registered syntax"),
			Self::Native { parse, .. } => parse(input)?,
		})
	}

	/// Panics unless this syntax is one [`Self::parse`] reads.
	fn check(&self, name: &str) {
		let supported = match self {
			Self::Ident(names) => {
				!names.is_empty()
					&& names
						.iter()
						.all(|n| !n.is_empty() && *n == n.to_ascii_lowercase())
			},
			Self::Pair(inner) => matches!(inner, Self::Number | Self::Length | Self::LengthPercentage),
			Self::List(inner) => match inner {
				Self::Time => true,
				Self::Ident(_) => {
					inner.check(name);
					true
				},
				_ => false,
			},
			_ => true,
		};
		assert!(supported, "registered property `{name}`: unsupported syntax {self:?}");
	}
}

/// Parses a `<length>`: a `<length-percentage>` but a bare percentage.
fn length(input: &mut Parser<'_>) -> PResult<Length> {
	match values::length(input, false)? {
		Length::Percent(_) => invalid("expected a length, not a percentage"),
		l => Ok(l),
	}
}

/// Parses one of `names`, returning its static spelling.
fn ident(input: &mut Parser<'_>, names: &'static [&'static str]) -> PResult<&'static str> {
	let name = values::ident_lower(input)?;
	match names.iter().find(|&&n| n == name) {
		Some(&n) => Ok(n),
		None => invalid(format!("unexpected identifier `{name}`")),
	}
}

/// What [`register_property`] adds.
#[derive(Clone, Copy, Debug)]
pub struct PropertyDesc {
	/// The CSS name: lowercase, unique, not a custom property (`--*`); a
	/// vendor prefix (`-tern-`, `-stencil-`) keeps it apart from standard
	/// names.
	pub name:         &'static str,
	/// The value grammar.
	pub syntax:       Syntax,
	/// CSS text of the initial value, in [`Self::syntax`].
	pub initial:      &'static str,
	/// Whether the property inherits by default.
	pub inherited:    bool,
	/// Whether transitions and animations interpolate it (otherwise it flips
	/// discretely).
	pub animatable:   bool,
	/// What a change to it invalidates.
	pub invalidation: Invalidation,
}

/// A registered longhand's table row.
pub struct Registered {
	/// Its metadata.
	pub meta:   Meta,
	/// Its value grammar.
	pub syntax: Syntax,
}

/// How many longhands can register: the id space left after the built-ins.
const MAX_REGISTERED: usize = Property::LONGHAND_CAPACITY - BUILTIN_LONGHAND_COUNT;

/// Registered longhands by id minus [`BUILTIN_LONGHAND_COUNT`], each set
/// once by [`register_property`].
static REGISTERED: [OnceLock<Registered>; MAX_REGISTERED] =
	[const { OnceLock::new() }; MAX_REGISTERED];

/// Registration state: serializes [`register_property`] against freezing.
static STATE: Mutex<State> = Mutex::new(State { frozen: false, count: 0 });

/// Every longhand, built-in then registered; building it freezes the table.
static ALL_LONGHANDS: LazyLock<Box<[Property]>> = LazyLock::new(|| {
	let mut state = STATE.lock();
	state.frozen = true;
	(0..BUILTIN_LONGHAND_COUNT + state.count)
		.map(Property::from_index)
		.collect()
});

/// [`STATE`]'s contents.
struct State {
	/// No more registrations.
	frozen: bool,
	/// Registered longhands so far.
	count:  usize,
}

/// Registers a typed longhand, returning its id. Cascade, inheritance,
/// `var()`, transitions, animations and computed values treat it like a
/// built-in of the same syntax. Apps and effect crates call this at boot.
///
/// # Panics
/// After the property table froze (the first stylesheet parse or computed
/// style), on a name that is taken or malformed, on an unsupported
/// [`Syntax`], on an initial value that does not parse, and when the id
/// space is full.
pub fn register_property(desc: PropertyDesc) -> Property {
	let PropertyDesc { name, syntax, initial, inherited, animatable, invalidation } = desc;
	assert!(
		!name.is_empty() && !name.starts_with("--") && name == name.to_ascii_lowercase(),
		"registered property name `{name}` must be lowercase and not a custom property"
	);
	syntax.check(name);
	let mut parsed = Parser::new(initial);
	if let Err(error) = parsed.parse_entirely(|i| syntax.parse(i)) {
		panic!("initial value `{initial}` of registered property `{name}` does not parse: {error:?}");
	}
	let mut state = STATE.lock();
	assert!(
		!state.frozen,
		"`register_property` for `{name}` after the property table froze: register properties at \
		 boot, before any stylesheet parses or style computes"
	);
	let taken = Property::lookup(name).is_some()
		|| ALIASES.iter().any(|(n, _)| *n == name)
		|| IGNORED_PROPERTIES.contains(&name)
		|| REGISTERED[..state.count]
			.iter()
			.filter_map(OnceLock::get)
			.any(|r| r.meta.name == name);
	assert!(!taken, "property `{name}` is already defined");
	assert!(
		state.count < MAX_REGISTERED,
		"cannot register `{name}`: all {MAX_REGISTERED} registered property ids are taken"
	);
	let index = state.count;
	let meta = Meta {
		name,
		ident: name,
		initial: Some(initial),
		inherited,
		animatable,
		invalidation,
		longhands: &[],
	};
	if REGISTERED[index].set(Registered { meta, syntax }).is_err() {
		unreachable!("registered ids are handed out once, under the lock");
	}
	state.count += 1;
	Property::from_index(BUILTIN_LONGHAND_COUNT + index)
}

/// Freezes the property table: registrations panic from here on. Hosts
/// (`stencil_ui`'s `Document`) call this before computing styles; parsing
/// freezes it too.
pub fn freeze_properties() {
	all_longhands();
}

/// Every longhand, built-in then registered; freezes the table.
pub fn all_longhands() -> &'static [Property] {
	&ALL_LONGHANDS
}

/// The table row of registered longhand `p`.
pub fn entry(p: Property) -> &'static Registered {
	match REGISTERED[p.index() - BUILTIN_LONGHAND_COUNT].get() {
		Some(registered) => registered,
		None => unreachable!("registered ids come from `register_property`"),
	}
}
