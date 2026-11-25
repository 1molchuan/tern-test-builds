//! Syntax highlighting for code views.
//!
//! Syntect grammars (bat's curated set of 220 through `two-face`, plus the
//! `syntaxes/` this crate patches or writes itself, such as Rust, TypeScript,
//! Markdown, Astro, Gleam, LLVM IR, PTX, sklang and x86 and ARM64 assembly;
//! one there overrides bat's of the same name, and so does one of the user's
//! folder, [`user_syntaxes`]) run on the Oniguruma regex engine, with every
//! scope folded into one of nineteen [`Token`] categories styled by the `.tk-*`
//! classes of the crate's sheet ([`SHEET`], which apps add after
//! `stencil_kit::install`; its `--tk-*` palette is what painters read).
//! Oniguruma does not build for wasm32: there the engine is absent, [`fill`]
//! leaves code plain and a [`Job`] publishes no spans (the same types, so
//! every view compiles unchanged).
//!
//! - [`fill`] highlights lines already shown in DOM elements: a background
//!   [`Job`] parses them and each element's text is swapped for `span.tk-*`
//!   runs as its line lands. Views with plain code blocks use this.
//! - [`Fill`] retains those spans across code-block edits and remounts, so
//!   streaming Markdown keeps its colors between background batches.
//! - A [`Job`] highlights streams of lines on a background thread for views
//!   that manage their own rows (the git block's diff surface); a
//!   [`Job::resumable`] one saves [`Checkpoints`] so a text that keeps
//!   changing is lexed again from its first changed line only.
//! - [`language`] resolves a path (and [`lookup`] a language name) to a
//!   [`Lang`]; a [`HighlightStream`] carries parser state across
//!   [`HighlightStream::push`]es, so highlighting a text in chunks of whole
//!   lines gives exactly the spans of highlighting it at once.
//! - syntect compiles each grammar regex lazily on first use, which costs
//!   hundreds of milliseconds for the big grammars; [`warm`] pays that on a
//!   background thread at startup.
//! - [`settle`] blocks until every job of this thread is done and
//!   [`settle_trackers`] until every [`Tracker`]'s viewport is exact, so
//!   offscreen captures show highlighted code; the [`Highlight`] plugin
//!   registers both with [`stencil_ui::headless`].

use std::sync::Once;

use stencil_ui::{
	Plugin, Sheet,
	headless::{self as capture, Phase},
	sheet,
};

mod comments;
mod fill;
mod isa;
#[cfg(native)]
mod job;
#[cfg(wasm)]
mod plain;
#[cfg(native)]
mod syntax;
mod tags;
mod token;
#[cfg(native)]
mod tracker;

#[cfg(wasm)]
pub use self::plain::{Checkpoint, Checkpoints, Job, Tracker};
pub use self::{
	comments::{Comments, comments},
	fill::{Fill, fill, settle, settle_trackers},
	tags::{Tags, tags},
	token::{Exact, Lines, Run, Spans, Token},
};
#[cfg(native)]
pub use self::{
	job::{Checkpoint, Checkpoints, Job},
	syntax::{HighlightStream, Lang, language, lookup, user_syntaxes, warm},
	tracker::Tracker,
};

/// The `.tk-*` classes and their `--tk-*` palette on `:root`, light and
/// dark: added after kit's widget sheets, before the app's.
pub const SHEET: Sheet = sheet!("highlight.css", "../styles/highlight.css");

/// Highlighting as a [`Plugin`] (`#[app(plugins = [..])]`): registers
/// [`settle_trackers`] ([`Phase::Tick`]) and [`settle`] ([`Phase::Update`])
/// with offscreen capture, so captures show highlighted code.
pub struct Highlight;

impl Plugin for Highlight {
	fn register() {
		static ONCE: Once = Once::new();
		ONCE.call_once(|| {
			capture::register(Phase::Tick, settle_trackers);
			capture::register(Phase::Update, settle);
		});
	}
}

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
	#[cfg(native)]
	fn resolve(&self) -> Option<Lang> {
		match self {
			Self::Path(path) => language(path),
			Self::Name(name) => lookup(name),
		}
	}
}
