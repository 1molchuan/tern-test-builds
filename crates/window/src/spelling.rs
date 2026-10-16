//! Spell checking of a document's text fields on every driver, and the
//! Electron-style text-field context menu.
//!
//! [`stencil_ui`] marks misspelled words and queues the fields to check
//! ([`Document::take_spell_requests`]); the drivers check them:
//!
//! - A window installs the platform's checker (`NSSpellChecker`,
//!   `ISpellChecker`; see [`stencil_platform::spelling`]) when it attaches and
//!   checks on a worker thread: debounced, latest text only per field, results
//!   applied on the UI thread through the driver's wake (dropped when the
//!   field's text changed meanwhile). A [`Doc`] turns it off from
//!   [`Doc::attached`] with
//!   [`set_spell_checker(None)`](Document::set_spell_checker). The web has no
//!   spelling service a canvas can reach, so web windows check nothing.
//! - A headless session checks synchronously after every update against a
//!   deterministic dictionary that scenarios set, so shots are stable: every
//!   word is spelled right until `spelling WORD…` marks `WORD`s as misspelled
//!   (`WORD=GUESS,GUESS` also gives its replacement guesses), and `spelling
//!   off` turns checking off. Over `--control`, the same command swaps a live
//!   window's checker for such a dictionary.
//!
//! The control protocol's `tree` shows the misspelled words a field marks as
//! its `misspelled` list.
//!
//! [`text_field_menu`] opens the text-field context menu Electron apps build
//! from `context-menu` params: up to five spelling guesses, `Learn Spelling`
//! and `Ignore Spelling` when the pointer is over a misspelled word, then
//! Cut, Copy, Paste and Select All. Its rows come back through
//! [`Doc::menu_action`], where [`text_field_action`] handles them (choosing a
//! guess replaces the word as one undoable edit that fires `Input`):
//!
//! ```ignore
//! // A secondary-button `PointerDown` handler on a text field:
//! ui.on(field, EventKind::PointerDown, move |notes: &mut Notes, event| {
//! 	if event.button == PointerButton::Secondary {
//! 		stencil_window::text_field_menu(notes, field, event.x, event.y);
//! 	}
//! });
//!
//! impl Doc for Notes {
//! 	fn menu_action(&mut self, id: &str) {
//! 		if stencil_window::text_field_action(self, id) {
//! 			return;
//! 		}
//! 		// The app's own actions.
//! 	}
//! }
//! ```

#[cfg(not(target_arch = "wasm32"))]
use std::{collections::BTreeMap, ops::Range, sync::Arc};

use stencil_platform::{Action, Menu, Role};
#[cfg(not(target_arch = "wasm32"))]
use stencil_ui::SpellChecker;
use stencil_ui::{Document, Misspelling, NodeId, Tag, Ui};

use crate::Doc;

/// Prefix of the text-field menu's guess action ids (`…guess.0` to `…guess.4`).
const GUESS: &str = "stencil.spelling.guess.";
/// Action id of `Learn Spelling`.
const LEARN: &str = "stencil.spelling.learn";
/// Action id of `Ignore Spelling`.
const IGNORE: &str = "stencil.spelling.ignore";
/// Action id of the disabled `No Guesses Found` row.
const NO_GUESSES: &str = "stencil.spelling.none";
/// Most guesses the text-field menu offers.
const MAX_GUESSES: usize = 5;

/// The misspelled word a text-field menu was opened over, kept in the
/// document's [`Menus`](crate::Menus) until one of its rows is chosen.
#[derive(Clone, Debug)]
pub struct FieldMenu {
	/// The text field.
	field:       NodeId,
	/// The word.
	misspelling: Misspelling,
	/// The guesses offered, in row order.
	guesses:     Vec<String>,
}

/// Opens the text-field context menu of text field `field` at viewport
/// point `(x, y)` (a secondary press).
///
/// Its rows: spelling guesses (at most five, or a disabled `No Guesses
/// Found`), `Learn Spelling` and `Ignore Spelling` when the point is over a
/// misspelled word, then Cut, Copy, Paste and Select All. Focuses the field
/// first (the edit roles act on the focused field). Returns `false`,
/// showing nothing, when `field` is not a text field or the document has no
/// [`Menus`](crate::Menus).
pub fn text_field_menu<D: Doc>(doc: &mut D, field: NodeId, x: f32, y: f32) -> bool {
	let ui = doc.ui();
	if !ui.contains(field) || !ui.node(field).tag().is_some_and(Tag::is_text_field) {
		return false;
	}
	if ui.focused() != Some(field) {
		ui.focus(field);
	}
	let misspelling = ui.misspelling_at(field, x, y);
	let context = misspelling.map(|misspelling| {
		let mut guesses = ui.spelling_guesses(field, &misspelling);
		guesses.truncate(MAX_GUESSES);
		FieldMenu { field, misspelling, guesses }
	});
	let mut menu = Menu::default();
	if let Some(context) = &context {
		if context.guesses.is_empty() {
			menu = menu.item(Action { enabled: false, ..Action::new(NO_GUESSES, "No Guesses Found") });
		}
		for (i, guess) in context.guesses.iter().enumerate() {
			menu = menu.item(Action::new(format!("{GUESS}{i}"), guess.clone()));
		}
		menu = menu
			.separator()
			.item(Action::new(LEARN, "Learn Spelling"))
			.item(Action::new(IGNORE, "Ignore Spelling"))
			.separator();
	}
	let menu = menu
		.role(Role::Cut)
		.role(Role::Copy)
		.role(Role::Paste)
		.separator()
		.role(Role::SelectAll);
	let Some(menus) = doc.menus() else {
		return false;
	};
	menus.text_field = context;
	menus.popup(menu, x, y);
	true
}

/// Handles a row of the menu [`text_field_menu`] opened, chosen as the
/// action `id`; call it first thing in [`Doc::menu_action`].
///
/// A guess replaces the misspelled word (one undo step, `Input` fires),
/// `Learn Spelling` and `Ignore Spelling` go to the checker. Returns whether
/// `id` was one of those rows.
pub fn text_field_action<D: Doc>(doc: &mut D, id: &str) -> bool {
	if !id.starts_with("stencil.spelling.") {
		return false;
	}
	let Some(context) = doc.menus().and_then(|menus| menus.text_field.take()) else {
		return true;
	};
	let FieldMenu { field, misspelling, guesses } = context;
	let ui = doc.ui();
	match id {
		LEARN => ui.learn_spelling(&misspelling.word),
		IGNORE => ui.ignore_spelling(&misspelling.word),
		_ => {
			let guess = id
				.strip_prefix(GUESS)
				.and_then(|i| i.parse::<usize>().ok())
				.and_then(|i| guesses.get(i));
			let current = ui.contains(field)
				&& ui.input_value(field).get(misspelling.range.clone())
					== Some(misspelling.word.as_str());
			if let Some(guess) = guess
				&& current
				&& ui.replace_misspelling(field, misspelling.range, guess)
			{
				Ui::dispatch_pending(doc, D::ui);
			}
		},
	}
	true
}

/// Whether `c` belongs to a word (apostrophes join contractions).
#[cfg(not(target_arch = "wasm32"))]
fn is_word_char(c: char) -> bool {
	c.is_alphanumeric() || matches!(c, '\'' | '\u{2019}')
}

/// The words of `text` as byte ranges: runs of word characters.
#[cfg(not(target_arch = "wasm32"))]
fn words(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
	let mut start = None;
	text
		.char_indices()
		.chain([(text.len(), ' ')])
		.filter_map(move |(i, c)| match (is_word_char(c), start) {
			(true, None) => {
				start = Some(i);
				None
			},
			(false, Some(s)) => {
				start = None;
				Some(s..i)
			},
			_ => None,
		})
}

/// The deterministic checker of headless sessions (and of live windows
/// driven by the `spelling` command): exactly the words it lists are
/// misspelled (case-insensitively), each with its listed guesses; learning
/// or ignoring a word takes it off the list.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Default)]
pub struct Dictionary {
	/// Misspelled words (lowercase) and their guesses.
	words: parking_lot::Mutex<BTreeMap<String, Vec<String>>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Dictionary {
	/// A dictionary marking the `spelling` command's words: `WORD` or
	/// `WORD=GUESS,GUESS`.
	pub fn of(entries: &[String]) -> Self {
		let words = entries
			.iter()
			.map(|entry| {
				let (word, guesses) = entry.split_once('=').unwrap_or((entry, ""));
				let guesses = guesses
					.split(',')
					.filter(|g| !g.is_empty())
					.map(str::to_owned)
					.collect();
				(word.to_lowercase(), guesses)
			})
			.collect();
		Self { words: parking_lot::Mutex::new(words) }
	}

	/// Takes `word` off the list.
	fn forget(&self, word: &str) {
		self.words.lock().remove(&word.to_lowercase());
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl SpellChecker for Dictionary {
	fn check(&self, text: &str) -> Vec<Range<usize>> {
		let listed = self.words.lock();
		if listed.is_empty() {
			return Vec::new();
		}
		words(text)
			.filter(|r| listed.contains_key(&text[r.clone()].to_lowercase()))
			.collect()
	}

	fn guesses(&self, text: &str, word: Range<usize>) -> Vec<String> {
		text
			.get(word)
			.and_then(|w| self.words.lock().get(&w.to_lowercase()).cloned())
			.unwrap_or_default()
	}

	fn learn(&self, word: &str) {
		self.forget(word);
	}

	fn ignore(&self, word: &str) {
		self.forget(word);
	}
}

/// Installs the `spelling` command's checker on `doc`: a [`Dictionary`] of
/// `words`, or none (`spelling off`).
#[cfg(not(target_arch = "wasm32"))]
pub fn command(doc: &mut Document, words: Option<&[String]>) {
	let checker = words.map(|words| Arc::new(Dictionary::of(words)) as Arc<dyn SpellChecker>);
	doc.set_spell_checker(checker);
}

/// A window's spell checking: the platform checker on a worker thread.
#[derive(Default)]
pub struct WindowSpelling {
	/// The worker, started on the first check.
	#[cfg(not(target_arch = "wasm32"))]
	worker: Option<worker::Worker>,
	/// How the worker wakes the window.
	#[cfg(not(target_arch = "wasm32"))]
	wake:   Option<crate::Wake>,
}

impl WindowSpelling {
	/// The window attached: installs the platform checker on `doc`, and
	/// remembers how to wake the window with results.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn attach(&mut self, doc: &mut Document, wake: crate::Wake) {
		self.wake = Some(wake);
		doc.set_spell_checker(Some(Arc::new(Platform)));
	}

	/// Sends the document's queued checks to the worker and applies the
	/// results it finished.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn pump(&mut self, doc: &mut Document) {
		let requests = doc.take_spell_requests();
		if let Some(checker) = doc.spell_checker()
			&& !requests.is_empty()
			&& let Some(wake) = &self.wake
		{
			let worker = self
				.worker
				.get_or_insert_with(|| worker::Worker::start(Arc::clone(wake)));
			for request in requests {
				worker.submit(request, Arc::clone(checker));
			}
		}
		if let Some(worker) = &self.worker {
			for done in worker.take_done() {
				doc.apply_spelling(done.field, done.generation, done.ranges);
			}
		}
	}

	/// Runs the document's queued checks (the web has no threads, and no
	/// checker unless the app installs one).
	#[cfg(target_arch = "wasm32")]
	#[expect(
		clippy::unused_self,
		clippy::needless_pass_by_ref_mut,
		reason = "the native pump's signature"
	)]
	pub fn pump(&mut self, doc: &mut Document) {
		doc.check_spelling_now();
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

/// The worker thread of window spell checking.
#[cfg(not(target_arch = "wasm32"))]
mod worker {
	use std::{
		ops::Range,
		sync::Arc,
		time::{Duration, Instant},
	};

	use parking_lot::{Condvar, Mutex, MutexGuard};
	use stencil_thread::{Builder, Qos};
	use stencil_ui::{NodeId, SpellChecker, SpellRequest};

	use crate::Wake;

	/// How long a field's text must stay unchanged before it is checked.
	const DEBOUNCE: Duration = Duration::from_millis(150);

	/// A finished check.
	pub(super) struct Done {
		/// The text field.
		pub(super) field:      NodeId,
		/// The text generation checked.
		pub(super) generation: u64,
		/// Its misspelled ranges.
		pub(super) ranges:     Vec<Range<usize>>,
	}

	/// A queued check.
	struct Job {
		/// What to check.
		request: SpellRequest,
		/// With what.
		checker: Arc<dyn SpellChecker>,
		/// Not before.
		due:     Instant,
	}

	/// State shared with the thread.
	#[derive(Default)]
	struct Queue {
		/// Queued checks, at most one per field.
		jobs: Vec<Job>,
		/// Finished checks, awaiting the UI thread.
		done: Vec<Done>,
		/// The window went away.
		stop: bool,
	}

	/// The queue and its signal.
	#[derive(Default)]
	struct Shared {
		/// The queue.
		queue:  Mutex<Queue>,
		/// Signals new jobs and `stop`.
		signal: Condvar,
	}

	/// A spell-checking thread for one window; it ends when this drops.
	pub(super) struct Worker {
		/// State shared with the thread.
		shared: Arc<Shared>,
	}

	impl Worker {
		/// Starts the thread, which calls `wake` after every finished check.
		pub(super) fn start(wake: Wake) -> Self {
			let shared = Arc::new(Shared::default());
			let thread = Arc::clone(&shared);
			let spawned =
				Builder::new("stencil-spelling", Qos::User).spawn(move || run(&thread, &*wake));
			if let Err(err) = spawned {
				tracing::error!(error = %err, "cannot start the spelling thread");
			}
			Self { shared }
		}

		/// Queues `request`, replacing the field's queued one, due after the
		/// debounce.
		pub(super) fn submit(&self, request: SpellRequest, checker: Arc<dyn SpellChecker>) {
			let due = Instant::now() + DEBOUNCE;
			let mut queue = self.shared.queue.lock();
			let job = Job { request, checker, due };
			match queue
				.jobs
				.iter_mut()
				.find(|j| j.request.field == job.request.field)
			{
				Some(queued) => *queued = job,
				None => queue.jobs.push(job),
			}
			drop(queue);
			self.shared.signal.notify_one();
		}

		/// The checks finished since the last call.
		pub(super) fn take_done(&self) -> Vec<Done> {
			std::mem::take(&mut self.shared.queue.lock().done)
		}
	}

	impl Drop for Worker {
		fn drop(&mut self) {
			self.shared.queue.lock().stop = true;
			self.shared.signal.notify_one();
		}
	}

	/// The thread: runs due jobs, earliest first, until stopped.
	fn run(shared: &Shared, wake: &(dyn Fn() + Send + Sync)) {
		let mut queue = shared.queue.lock();
		loop {
			if queue.stop {
				return;
			}
			let next = queue
				.jobs
				.iter()
				.enumerate()
				.min_by_key(|(_, job)| job.due)
				.map(|(i, job)| (i, job.due));
			match next {
				None => shared.signal.wait(&mut queue),
				Some((_, due)) if due > Instant::now() => {
					shared.signal.wait_until(&mut queue, due);
				},
				Some((i, _)) => {
					let job = queue.jobs.swap_remove(i);
					let ranges = MutexGuard::unlocked(&mut queue, || {
						let _span =
							tracing::trace_span!("spell_check", bytes = job.request.text.len()).entered();
						job.checker.check(&job.request.text)
					});
					queue.done.push(Done {
						field: job.request.field,
						generation: job.request.generation,
						ranges,
					});
					MutexGuard::unlocked(&mut queue, wake);
				},
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use std::{fmt, path::PathBuf};

	use serde_json::{Value, json};
	use stencil_platform::WindowOptions;
	use stencil_ui::{EventKind, HasUi, PointerButton};

	use super::*;
	use crate::{
		App, CommandError, Menus, Mode, Session, Settle, Viewport,
		grammar::{Form, Grammar, Token},
		scenario::World,
	};

	/// A document with one textarea whose secondary presses open the
	/// text-field menu, logging the other menu actions.
	struct Memo {
		/// The UI.
		ui:    Ui<Self>,
		/// Its menus.
		menus: Menus,
		/// Menu actions not handled by [`text_field_action`].
		log:   Vec<String>,
	}

	impl HasUi for Memo {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Memo {
		fn menus(&mut self) -> Option<&mut Menus> {
			Some(&mut self.menus)
		}

		fn menu_action(&mut self, id: &str) {
			if !text_field_action(self, id) {
				self.log.push(id.to_owned());
			}
		}
	}

	/// No world commands.
	struct NoWorld;

	impl fmt::Display for NoWorld {
		fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
			Ok(())
		}
	}

	impl Grammar for NoWorld {
		const FORMS: &'static [Form] = &[];

		fn claim(_: &[Token]) -> Option<Result<Self, String>> {
			None
		}
	}

	impl World for NoWorld {
		type App = Memo;

		fn run(&self, _: &mut Memo) -> Result<Settle<Memo>, CommandError> {
			Ok(Settle::NONE)
		}
	}

	impl App for Memo {
		type World = NoWorld;

		const NAME: &'static str = "memo";

		fn window() -> WindowOptions {
			WindowOptions::default()
		}

		fn boot(_: &[String], _: Mode) -> Result<Self, String> {
			let mut ui = Ui::new();
			let area = ui.create(Tag::Textarea);
			let body = ui.body();
			ui.append(body, area);
			ui.on(area, EventKind::PointerDown, move |memo: &mut Self, event| {
				if event.button == PointerButton::Secondary {
					text_field_menu(memo, area, event.x, event.y);
				}
			});
			Ok(Self { ui, menus: Menus::default(), log: Vec::new() })
		}
	}

	#[test]
	fn headless_dictionary_marks_words_and_the_menu_replaces_them() {
		let mut session = Session::<Memo>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("spelling", PathBuf::new(), viewport, false, "")
			.expect("boots");
		let mut run = |line: &str| session.control(line).0.expect(line);
		let field = |tree: Option<Value>| tree.expect("json")["tree"][0].clone();

		run("click textarea");
		run("type \"helo wrld \"");
		assert_eq!(field(run("tree"))["misspelled"], Value::Null, "nothing is misspelled yet");
		run("spelling helo=hello,halo wrld");
		let area = field(run("tree"));
		assert_eq!(area["misspelled"], json!(["helo", "wrld"]));

		// Right-click the first word: its top-left is inside the border and
		// padding (3 px) at the first line.
		let [x, y] =
			[area["rect"][0].as_f64().unwrap() + 8.0, area["rect"][1].as_f64().unwrap() + 8.0];
		run(&format!("click {x} {y} right"));
		let popup = run("menus").expect("json")["popup"]["items"].clone();
		let ids: Vec<&str> = popup
			.as_array()
			.expect("rows")
			.iter()
			.map(|row| {
				row["id"]
					.as_str()
					.or_else(|| row["role"].as_str())
					.unwrap_or("-")
			})
			.collect();
		assert_eq!(&ids[..5], [
			"stencil.spelling.guess.0",
			"stencil.spelling.guess.1",
			"-",
			"stencil.spelling.learn",
			"stencil.spelling.ignore"
		]);
		assert_eq!(popup[0]["label"], "hello");

		run("menu stencil.spelling.guess.0");
		let area = field(run("tree"));
		assert_eq!(area["value"], "hello wrld ");
		assert_eq!(area["misspelled"], json!(["wrld"]));
		run("key Meta+z");
		assert_eq!(field(run("tree"))["value"], "helo wrld ", "one undo step");

		run("spelling off");
		assert_eq!(field(run("tree"))["misspelled"], Value::Null);
		drop(run);
		assert!(session.app().log.is_empty());
	}

	#[test]
	fn dictionary_marks_listed_words_with_their_guesses_until_learned() {
		let dictionary = Dictionary::of(&["helo=hello,halo".to_owned(), "wrld".to_owned()]);
		let text = "Helo, wrld! don't helo-world";
		let marked: Vec<&str> = dictionary
			.check(text)
			.into_iter()
			.map(|r| &text[r])
			.collect();
		assert_eq!(marked, ["Helo", "wrld", "helo"]);
		assert_eq!(dictionary.guesses(text, 0..4), ["hello", "halo"]);
		assert!(dictionary.guesses(text, 6..10).is_empty());
		dictionary.learn("HELO");
		let wrld = 6..10;
		assert_eq!(dictionary.check(text), [wrld]);
	}
}
