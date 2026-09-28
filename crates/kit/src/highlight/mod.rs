//! Syntax highlighting for code views.
//!
//! Syntect's grammars (its defaults plus vendored TypeScript, TSX, Astro,
//! Julia, Nix and Mermaid syntaxes) run on the Oniguruma regex engine, with
//! every scope folded into one of eleven [`Token`] categories styled by the
//! `.tk-*` classes of kit's `highlight.css` (loaded by [`crate::install`]).
//! Oniguruma does not build for wasm32: there the engine is absent and
//! [`fill`] leaves code plain.
//!
//! - [`fill`] highlights lines already shown in DOM elements: a background
//!   [`Job`] parses them and each element's text is swapped for `span.tk-*`
//!   runs as its line lands. Views with plain code blocks use this.
//! - A [`Job`] highlights streams of lines on a background thread for views
//!   that manage their own rows (Kraken's diff surface).
//! - [`language`] resolves a path (and [`lookup`] a language name) to a
//!   [`Lang`]; a [`HighlightStream`] carries parser state across
//!   [`HighlightStream::push`]es, so highlighting a text in chunks of whole
//!   lines gives exactly the spans of highlighting it at once.
//! - syntect compiles each grammar regex lazily on first use, which costs
//!   hundreds of milliseconds for the big grammars; [`warm`] pays that on a
//!   background thread at startup.
//! - [`settle`] blocks until every job of this thread is done, so offscreen
//!   captures show highlighted code.

mod fill;
#[cfg(not(target_arch = "wasm32"))]
mod job;
#[cfg(not(target_arch = "wasm32"))]
mod syntax;

pub use self::fill::{fill, settle};
#[cfg(not(target_arch = "wasm32"))]
pub use self::{
	job::Job,
	syntax::{HighlightStream, Lang, Spans, Token, language, lookup, warm},
};

/// Which grammar highlights a text; resolved on the highlighting thread,
/// since the first resolution builds every grammar.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Grammar {
	/// The grammar of a file path (special names, else the extension; see
	/// [`language`]).
	Path(String),
	/// The grammar of a language name, token or extension (`rust`, `tsx`,
	/// `Makefile`; see [`lookup`]).
	Name(String),
}

impl Grammar {
	/// The resolved grammar (`None`: the text stays plain).
	#[cfg(not(target_arch = "wasm32"))]
	fn resolve(&self) -> Option<Lang> {
		match self {
			Self::Path(path) => language(path),
			Self::Name(name) => lookup(name),
		}
	}
}
