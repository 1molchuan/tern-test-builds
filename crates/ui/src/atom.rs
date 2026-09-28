//! Interned strings for class names, attribute names and selector parts.

use std::{cell::RefCell, rc::Rc};

use rustc_hash::FxHashMap;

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

#[derive(Default)]
struct Interner {
	ids:     FxHashMap<Rc<str>, u32>,
	strings: Vec<Rc<str>>,
}

impl Atom {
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
