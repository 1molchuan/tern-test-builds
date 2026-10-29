//! Functions registered at boot: filter functions ([`register_filter_fn`]),
//! image functions ([`register_image_fn`]) and the paint sources `paint()`
//! names ([`register_paint_name`]), parsed next to the built-ins without
//! patching this crate.
//!
//! A registered function parses to [`FilterFn::Registered`](crate::FilterFn)
//! or [`Image::Registered`](crate::Image) holding its id and the values its
//! grammar read; `paint(<name>[, <arg>]*)` parses to
//! [`Image::Paint`](crate::Image). The table freezes the first time a parse
//! looks a name up in it (a function no built-in grammar knows, or a
//! `paint()`): from then on names and ids are fixed and read without locks,
//! so no two parses ever meet different tables. Registering after that
//! panics.

use std::sync::LazyLock;

use cssparser::Parser;
use parking_lot::Mutex;

use crate::values::{PResult, Value};

/// Parses a registered function's arguments (what its parentheses hold;
/// the caller checks exhaustion) into the values it keeps. They serialize
/// back space-separated (`name(a b c)`), which the grammar must read.
pub type ParseArgs = fn(&mut Parser<'_>) -> PResult<Vec<Value>>;

/// How many functions of each kind can register.
pub const MAX_REGISTERED_FUNCTIONS: usize = 64;

/// The built-in filter functions (and `url()`), which no registration may
/// shadow.
const BUILTIN_FILTERS: &[&str] = &[
	"blur",
	"brightness",
	"contrast",
	"grayscale",
	"invert",
	"opacity",
	"saturate",
	"sepia",
	"hue-rotate",
	"drop-shadow",
	"url",
];

/// The built-in image functions (and `url()`, `paint()`), which no
/// registration may shadow.
const BUILTIN_IMAGES: &[&str] = &[
	"linear-gradient",
	"repeating-linear-gradient",
	"radial-gradient",
	"repeating-radial-gradient",
	"paint",
	"url",
];

/// A registered filter function ([`register_filter_fn`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FilterFnId(u16);

/// A registered image function ([`register_image_fn`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImageFnId(u16);

/// A paint source `paint()` names ([`register_paint_name`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PaintSourceId(u16);

impl FilterFnId {
	/// Registration index, from 0.
	#[must_use]
	pub const fn index(self) -> usize {
		self.0 as usize
	}

	/// The CSS name.
	#[must_use]
	pub fn name(self) -> &'static str {
		TABLE.filters[self.index()].name
	}
}

impl ImageFnId {
	/// Registration index, from 0.
	#[must_use]
	pub const fn index(self) -> usize {
		self.0 as usize
	}

	/// The CSS name.
	#[must_use]
	pub fn name(self) -> &'static str {
		TABLE.images[self.index()].name
	}
}

impl PaintSourceId {
	/// Registration index, from 0.
	#[must_use]
	pub const fn index(self) -> usize {
		self.0 as usize
	}

	/// The name `paint()` takes.
	#[must_use]
	pub fn name(self) -> &'static str {
		TABLE.paints[self.index()]
	}
}

/// A registered function's table row.
#[derive(Clone, Copy)]
struct Entry {
	name:  &'static str,
	parse: ParseArgs,
}

/// Every registered function, by kind, in registration order.
#[derive(Default)]
struct Table {
	filters: Vec<Entry>,
	images:  Vec<Entry>,
	paints:  Vec<&'static str>,
}

/// Registration state: serializes registrations against freezing.
static STATE: Mutex<State> = Mutex::new(State {
	frozen: false,
	table:  Table { filters: Vec::new(), images: Vec::new(), paints: Vec::new() },
});

/// The frozen table; building it freezes registration.
static TABLE: LazyLock<Table> = LazyLock::new(|| {
	let mut state = STATE.lock();
	state.frozen = true;
	std::mem::take(&mut state.table)
});

/// [`STATE`]'s contents.
struct State {
	/// No more registrations.
	frozen: bool,
	/// Registrations so far.
	table:  Table,
}

/// Panics unless `name` can register as a `kind` function: lowercase, not
/// built in, not taken, the table not frozen nor full.
fn check(state: &State, kind: &str, name: &str, builtin: &[&str], taken: usize, exists: bool) {
	assert!(
		!name.is_empty() && name == name.to_ascii_lowercase(),
		"registered {kind} `{name}` must be a lowercase name"
	);
	assert!(
		!state.frozen,
		"registering {kind} `{name}` after the CSS function table froze: register functions at \
		 boot, before any stylesheet uses one"
	);
	assert!(!builtin.contains(&name) && !exists, "{kind} `{name}` is already defined");
	assert!(
		taken < MAX_REGISTERED_FUNCTIONS,
		"cannot register {kind} `{name}`: all {MAX_REGISTERED_FUNCTIONS} ids are taken"
	);
}

/// Registers a filter function: `filter` and `backdrop-filter` accept
/// `name(…)`, its arguments read by `parse`, as
/// [`FilterFn::Registered`](crate::FilterFn). Apps call this at boot.
///
/// # Panics
/// After the function table froze, on a name that is built in, taken or not
/// lowercase, and when all [`MAX_REGISTERED_FUNCTIONS`] ids are taken.
pub fn register_filter_fn(name: &'static str, parse: ParseArgs) -> FilterFnId {
	let mut state = STATE.lock();
	let exists = state.table.filters.iter().any(|e| e.name == name);
	check(&state, "filter function", name, BUILTIN_FILTERS, state.table.filters.len(), exists);
	let id = FilterFnId(state.table.filters.len() as u16);
	state.table.filters.push(Entry { name, parse });
	id
}

/// Registers an image function: `<image>` values (`background-image`,
/// `mask-image`, …) accept `name(…)`, its arguments read by `parse`, as
/// [`Image::Registered`](crate::Image). Apps call this at boot.
///
/// # Panics
/// As [`register_filter_fn`].
pub fn register_image_fn(name: &'static str, parse: ParseArgs) -> ImageFnId {
	let mut state = STATE.lock();
	let exists = state.table.images.iter().any(|e| e.name == name);
	check(&state, "image function", name, BUILTIN_IMAGES, state.table.images.len(), exists);
	let id = ImageFnId(state.table.images.len() as u16);
	state.table.images.push(Entry { name, parse });
	id
}

/// Registers a paint source's name: `paint(name[, <arg>]*)` parses to
/// [`Image::Paint`](crate::Image), its arguments numbers, lengths, colors,
/// strings or URLs. Hosts that draw the image register it (`stencil_ui`'s
/// `register_paint_source`).
///
/// # Panics
/// As [`register_filter_fn`] (no name is built in).
pub fn register_paint_name(name: &'static str) -> PaintSourceId {
	let mut state = STATE.lock();
	let exists = state.table.paints.contains(&name);
	check(&state, "paint source", name, &[], state.table.paints.len(), exists);
	let id = PaintSourceId(state.table.paints.len() as u16);
	state.table.paints.push(name);
	id
}

/// The registered filter function `name` (lowercase) and its grammar;
/// freezes the table.
pub(crate) fn filter_fn(name: &str) -> Option<(FilterFnId, ParseArgs)> {
	let index = TABLE.filters.iter().position(|e| e.name == name)?;
	Some((FilterFnId(index as u16), TABLE.filters[index].parse))
}

/// The registered image function `name` (lowercase) and its grammar;
/// freezes the table.
pub(crate) fn image_fn(name: &str) -> Option<(ImageFnId, ParseArgs)> {
	let index = TABLE.images.iter().position(|e| e.name == name)?;
	Some((ImageFnId(index as u16), TABLE.images[index].parse))
}

/// The paint source `name` (lowercase); freezes the table.
pub(crate) fn paint_source(name: &str) -> Option<PaintSourceId> {
	let index = TABLE.paints.iter().position(|&n| n == name)?;
	Some(PaintSourceId(index as u16))
}
