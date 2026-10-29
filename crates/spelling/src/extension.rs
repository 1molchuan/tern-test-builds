//! [`Spelling`]: the extension that checks a document's text fields (the
//! platform checker on a worker thread in a window, the `spelling` word's
//! dictionary headless) and runs the `spelling` word.

#[cfg(not(target_arch = "wasm32"))]
use std::{ops::Range, sync::Arc};

#[cfg(not(target_arch = "wasm32"))]
use serde_json::Value as Json;
#[cfg(not(target_arch = "wasm32"))]
use stencil_platform::Host;
#[cfg(not(target_arch = "wasm32"))]
use stencil_thread::Wake;
use stencil_ui::Document;
#[cfg(not(target_arch = "wasm32"))]
use stencil_ui::SpellChecker;
use stencil_window::{Extension, Synced};
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::{
	Driver, Lent,
	commands::CommandSet,
	grammar::{Form, Token},
	scenario::Args,
};

#[cfg(not(target_arch = "wasm32"))]
use crate::{dictionary::Dictionary, worker::Worker};

/// The extension's command word.
#[cfg(not(target_arch = "wasm32"))]
const COMMANDS: CommandSet = CommandSet::new("spelling", &[Form::text(
	"spelling",
	"[WORD[=GUESS,…]…] | off",
	"spell-check the target document's text fields against a dictionary in which exactly the \
	 WORDs are misspelled (GUESSes: their suggestions; off: no spell checking)",
)]);

/// Spell checking of every document a driver shows, as an extension the app
/// registers (`#[app(extensions = [..., stencil_spelling::Spelling])]`): see
/// the [crate docs](crate).
#[derive(Default)]
pub struct Spelling {
	/// The window's checking, once it attached; `None` headless.
	#[cfg(not(target_arch = "wasm32"))]
	window:    Option<Window>,
	/// The headless document has its dictionary.
	#[cfg(not(target_arch = "wasm32"))]
	installed: bool,
}

impl<A: 'static> Extension<A> for Spelling {
	#[cfg(not(target_arch = "wasm32"))]
	fn updated(&mut self, doc: &mut Document) -> bool {
		match &mut self.window {
			Some(window) => {
				window.pump(doc);
			},
			None => {
				// Every word is spelled right until a `spelling` word says
				// not.
				if !self.installed {
					self.installed = true;
					install(doc, Some(&[]));
				}
				doc.check_spelling_now();
			},
		}
		false
	}

	/// The web has no threads, and no checker unless the app installs one.
	#[cfg(target_arch = "wasm32")]
	fn updated(&mut self, doc: &mut Document) -> bool {
		doc.check_spelling_now();
		false
	}

	#[cfg(not(target_arch = "wasm32"))]
	fn attached(&mut self, host: &mut Host, mut doc: Lent<'_>) {
		let proxy = host.proxy();
		let wake = Wake::new(move || proxy.wake());
		self.window = Some(Window { worker: None, wake });
		doc.ui().set_spell_checker(Some(Arc::new(Platform)));
	}

	#[cfg(not(target_arch = "wasm32"))]
	fn synced(&mut self, cx: &mut Synced<'_>) -> bool {
		self
			.window
			.as_mut()
			.is_some_and(|window| window.pump(cx.doc.ui()))
	}

	#[cfg(target_arch = "wasm32")]
	fn synced(&mut self, cx: &mut Synced<'_>) -> bool {
		cx.doc.ui().check_spelling_now();
		false
	}

	#[cfg(not(target_arch = "wasm32"))]
	fn commands(&self) -> Option<CommandSet> {
		Some(COMMANDS)
	}

	#[cfg(not(target_arch = "wasm32"))]
	fn command(
		&mut self,
		driver: &mut dyn Driver,
		_line: &str,
		words: &[Token],
	) -> Result<Option<Json>, String> {
		let entries = parse(words)?;
		install(driver.synced().doc.ui(), entries.as_deref());
		driver.changed();
		Ok(None)
	}
}

/// Reads a `spelling` line: its dictionary entries, or `None` for `spelling
/// off`.
///
/// # Errors
/// The line is empty or not a `spelling` line.
#[cfg(not(target_arch = "wasm32"))]
fn parse(words: &[Token]) -> Result<Option<Vec<String>>, String> {
	let a = Args::new(words).ok_or_else(|| String::from("an empty line"))?;
	if a.head != "spelling" {
		return Err(format!("{}: not a command of stencil-spelling", a.head));
	}
	Ok(match a.args {
		[token] if token.text == "off" => None,
		entries => Some(entries.iter().map(|t| t.text.clone()).collect()),
	})
}

/// Installs the `spelling` word's checker on `doc`: a [`Dictionary`] of
/// `entries`, or none (`spelling off`).
#[cfg(not(target_arch = "wasm32"))]
fn install(doc: &mut Document, entries: Option<&[String]>) {
	let checker = entries.map(|entries| Arc::new(Dictionary::of(entries)) as Arc<dyn SpellChecker>);
	doc.set_spell_checker(checker);
}

/// A window's spell checking: the platform checker on a worker thread.
#[cfg(not(target_arch = "wasm32"))]
struct Window {
	/// The worker, started on the first check.
	worker: Option<Worker>,
	/// How the worker wakes the window.
	wake:   Wake,
}

#[cfg(not(target_arch = "wasm32"))]
impl Window {
	/// Sends the document's queued checks to the worker and applies the
	/// results it finished: whether any applied.
	fn pump(&mut self, doc: &mut Document) -> bool {
		let requests = doc.take_spell_requests();
		if let Some(checker) = doc.spell_checker()
			&& !requests.is_empty()
		{
			let worker = self
				.worker
				.get_or_insert_with(|| Worker::start(self.wake.clone()));
			for request in requests {
				worker.submit(request, Arc::clone(checker));
			}
		}
		let mut applied = false;
		if let Some(worker) = &self.worker {
			for done in worker.take_done() {
				applied |= doc.apply_spelling(done.field, done.generation, done.ranges);
			}
		}
		applied
	}
}

/// The platform's spelling service, in the user's language.
#[cfg(not(target_arch = "wasm32"))]
struct Platform;

#[cfg(not(target_arch = "wasm32"))]
impl SpellChecker for Platform {
	fn check(&self, text: &str) -> Vec<Range<usize>> {
		stencil_platform::spelling::check(text, None)
	}

	fn guesses(&self, text: &str, word: Range<usize>) -> Vec<String> {
		stencil_platform::spelling::guesses(text, word, None)
	}

	fn learn(&self, word: &str) {
		stencil_platform::spelling::learn(word);
	}

	fn ignore(&self, word: &str) {
		stencil_platform::spelling::ignore(word);
	}
}

#[cfg(test)]
mod tests {
	use stencil_window::grammar::{Token, tokenize};

	use super::parse;

	/// The tokens of `line`.
	fn tokens(line: &str) -> Vec<Token> {
		tokenize(line).expect("tokens")
	}

	#[test]
	fn spelling_lines_read_their_entries_or_off() {
		assert_eq!(
			parse(&tokens("spelling helo=hello,halo \"wrld\"")),
			Ok(Some(vec!["helo=hello,halo".to_owned(), "wrld".to_owned()]))
		);
		assert_eq!(parse(&tokens("spelling")), Ok(Some(Vec::new())));
		assert_eq!(parse(&tokens("spelling off")), Ok(None));
	}
}
