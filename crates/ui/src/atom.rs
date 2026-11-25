//! Interned strings for class names, attribute names and selector parts.

use std::{cell::RefCell, rc::Rc};

use stencil_hash::HashMap;

/// An interned string; equality and hashing are integer compares.
///
/// Keeps selector matching cheap. The interner is per thread (the UI is
/// single-threaded) and holds the bounded set of class, attribute and keyframe
/// names used by stylesheets and markup.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Atom(u32);

thread_local! {
	static INTERNER: RefCell<Interner> = RefCell::new(Interner::default());
}

struct Interner {
	ids:     HashMap<Rc<str>, u32>,
	strings: Vec<Rc<str>>,
}

/// Names interned at fixed indices, so hot paths compare against a constant
/// instead of interning the name each time (index `i` is `Atom(i)`).
const PRESET: [&str; 1] = ["id"];

impl Default for Interner {
	fn default() -> Self {
		let strings: Vec<Rc<str>> = PRESET.iter().map(|&s| Rc::from(s)).collect();
		let ids = (0..)
			.zip(&strings)
			.map(|(i, s)| (Rc::clone(s), i))
			.collect();
		Self { ids, strings }
	}
}

impl Atom {
	/// The `id` attribute name.
	pub const ID: Self = Self(0);

	/// Interns `s`, returning the same atom for equal strings.
	pub fn new(s: &str) -> Self {
		INTERNER.with_borrow_mut(|interner| {
			if let Some(&id) = interner.ids.get(s) {
				return Self(id);
			}
			let text: Rc<str> = Rc::from(s);
			let id = u32::try_from(interner.strings.len()).expect("fewer than 2^32 atoms");
			interner.strings.push(Rc::clone(&text));
			interner.ids.insert(text, id);
			Self(id)
		})
	}

	/// The atom of `s` if it is interned, without interning it.
	pub fn lookup(s: &str) -> Option<Self> {
		INTERNER.with_borrow(|interner| interner.ids.get(s).map(|&id| Self(id)))
	}

	/// A conservative membership bit for small sets of selector names.
	pub(crate) const fn bit(self) -> u64 {
		1 << (self.0 & 63)
	}

	/// The interned text.
	pub fn text(self) -> Rc<str> {
		INTERNER.with_borrow(|interner| Rc::clone(&interner.strings[self.0 as usize]))
	}

	/// Whether the interned text equals `s` (no allocation).
	pub fn is(self, s: &str) -> bool {
		INTERNER.with_borrow(|interner| &*interner.strings[self.0 as usize] == s)
	}
}

impl std::fmt::Debug for Atom {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{:?}", &*self.text())
	}
}

impl From<&str> for Atom {
	fn from(s: &str) -> Self {
		Self::new(s)
	}
}
