//! `var()` resolution of declarations, with the parse step memoized: the same
//! substituted text recurs across elements and restyles (a token read by
//! every card, a theme switch recomputing the document), and parsing it is
//! the costly part.

use std::{cell::RefCell, rc::Rc};

use rustc_hash::FxHashMap;

use super::Vars;
use crate::css::{self, Property, Scheme, Value};

/// Longhands and values a `var()` declaration expands to.
pub(super) type Expanded = Rc<[(Property, Value)]>;

/// Memo entries kept at most; the memo starts over past it (values that keep
/// changing, like an animated width token, would otherwise grow it forever).
const CAPACITY: usize = 4096;

/// Parse results by property and substituted text (`None`: invalid).
#[derive(Default)]
struct Memo {
	/// Entries per property.
	parsed:        FxHashMap<Property, FxHashMap<Box<str>, Option<Expanded>>>,
	/// Entries across properties.
	len:           usize,
	/// [`css::registrations`] when the entries were parsed.
	registrations: usize,
}

thread_local! {
	/// Parsing is a pure function of the property, the text and the
	/// registered longhands and functions, so the memo goes stale only when
	/// those grow: sheet, scheme and environment changes reach it as
	/// different text.
	static MEMO: RefCell<Memo> = RefCell::default();
}

/// Substitutes `var()` in declared value `raw` of `property` from `vars`,
/// picks its `light-dark()` branches for `scheme` and parses it (expanding
/// shorthands), as [`css::resolve_unresolved`] does. `None` when a variable
/// is missing without fallback or the result is invalid (invalid at
/// computed-value time).
pub(super) fn resolve(
	property: Property,
	raw: &str,
	vars: &Vars,
	scheme: Scheme,
) -> Option<Expanded> {
	let lookup = |name: &str| vars.get(name).map(|v| &**v);
	let substituted = css::substitute_vars(raw, &lookup)?;
	let text = css::pick_light_dark(&substituted, scheme);
	let registrations = css::registrations();
	MEMO.with_borrow_mut(|memo| {
		if memo.registrations != registrations {
			memo.parsed.clear();
			memo.len = 0;
			memo.registrations = registrations;
		}
		if let Some(hit) = memo
			.parsed
			.get(&property)
			.and_then(|texts| texts.get(&*text))
		{
			return hit.clone();
		}
		let parsed = css::parse_expanded(property, &text)
			.ok()
			.map(Expanded::from);
		if memo.len >= CAPACITY {
			memo.parsed.clear();
			memo.len = 0;
		}
		memo.len += 1;
		memo
			.parsed
			.entry(property)
			.or_default()
			.insert(text.into(), parsed.clone());
		parsed
	})
}
