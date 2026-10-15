//! The find bar of the code, hex and rendered Markdown views: floating
//! glass at the view's top-right that drops to the bottom-right when it
//! would cover the current match. It never reflows the view.
//!
//! - Query field, match count (`3 of 1,204`, `100,000+` past the cap), toggles
//!   Aa (case), `ab` (whole word), `.*` (regex), `⌶` (in selection); ⌥⌘F
//!   expands the replace row (Replace, Replace all ⌥⌘⏎, `$1` in regex
//!   replacements, one undo step for all).
//! - ⏎/⇧⏎ or ⌘G/⇧⌘G step; typing searches incrementally from the caret.
//! - Esc closes and keeps the marks for [`FADE_MS`], fading.
//! - ⌃G reuses the bar as a one-field "go to" (a line in code, an offset in
//!   hex).
//!
//! The bar owns the options, the matcher and the results ([`Hits`]: the
//! matches in the viewport, the current match, the streamed count and the
//! scrollbar ticks) and searches the text a view hands it
//! ([`FindBar::search`], [`FindBar::find_next`], [`FindBar::scan`],
//! counting on a worker: [`Count`]): the code view its document, rendered
//! Markdown the text it draws (`crate::markdown::find`). The hex view
//! searches its bytes itself.

use std::ops::Range;

use stencil_textbuf::{
	Rope, Selection, Selections, Transaction,
	search::{Matcher, Query},
};
use stencil_ui::{Event, Key, NodeId, Ui, ui};

use crate::{
	CodeMut, EditorHost, HexMut,
	code::{CodeView, edit},
	host::Waker,
	limits,
	markdown::find as markdown,
	work::{self, Budget, Handle, Task},
};

/// How long the marks stay, fading, after the bar closes (ms).
pub const FADE_MS: f64 = 1_000.0;

/// Which view a bar belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
	/// Code view `slot`.
	Code(u32),
	/// The hex view.
	Hex,
	/// The rendered Markdown editor.
	Markdown,
}

/// What the bar is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
	/// Find (and replace).
	Find,
	/// Go to a line or offset.
	Goto,
}

/// Search options.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
	/// Match case.
	pub case:   bool,
	/// Whole words.
	pub word:   bool,
	/// Regular expression.
	pub regex:  bool,
	/// Only inside the selection it was opened with.
	pub within: bool,
}

/// Search results the views fill and paint.
#[derive(Default)]
pub struct Hits {
	/// Matches intersecting the viewport, in order.
	pub visible: Vec<Range<usize>>,
	/// The current match.
	pub current: Option<Range<usize>>,
	/// Match starts counted so far (ticks and the current index).
	pub starts:  Vec<usize>,
	/// The count is complete.
	pub done:    bool,
	/// The count hit [`limits::FIND_CAP`].
	pub capped:  bool,
}

impl Hits {
	/// Forgets everything.
	fn clear(&mut self) {
		self.visible.clear();
		self.current = None;
		self.starts.clear();
		self.done = false;
		self.capped = false;
	}

	/// `3 of 1,204`, `1,204`, `100,000+`, `No results`.
	pub fn label(&self) -> String {
		let total = if self.capped {
			format!("{}+", thousands(limits::FIND_CAP))
		} else if self.done || !self.starts.is_empty() {
			thousands(self.starts.len())
		} else {
			return String::new();
		};
		if self.done && self.starts.is_empty() {
			return "No results".to_owned();
		}
		match &self.current {
			Some(c) => {
				let i = self.starts.partition_point(|&s| s < c.start);
				let more = if self.done { "" } else { "…" };
				format!("{} of {total}{more}", thousands(i + 1))
			},
			None => total,
		}
	}
}

/// `1204` → `1,204`.
pub fn thousands(n: usize) -> String {
	let digits = n.to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3);
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// Counts the matches of a query on a worker, streaming their starts.
struct Count {
	/// The text.
	text:    Rope,
	/// The query's matcher.
	matcher: Matcher,
	/// Where the next slice resumes.
	at:      usize,
	/// Where to stop.
	end:     usize,
	/// Matches found.
	found:   usize,
}

impl Task for Count {
	type Out = (Vec<usize>, bool);

	fn run(&mut self, budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		let span = tracing::trace_span!("find_count", from = self.at, found = tracing::field::Empty)
			.entered();
		let done = self.pass(budget, out);
		span.record("found", self.found);
		done
	}
}

/// Counts `matcher`'s matches in `range` of `text` on a worker (find, the
/// selection's occurrences), streaming their starts: batches and whether
/// the count stopped at [`limits::FIND_CAP`].
pub(crate) fn count(
	text: &Rope,
	matcher: Matcher,
	range: Range<usize>,
	wake: Waker,
) -> Handle<(Vec<usize>, bool)> {
	let task = Count { text: text.snapshot(), matcher, at: range.start, end: range.end, found: 0 };
	work::spawn(task, wake)
}

impl Count {
	/// One slice of the count; whether the text is done.
	fn pass(&mut self, budget: &Budget, out: &mut Vec<<Self as Task>::Out>) -> bool {
		let mut batch = Vec::with_capacity(1_000);
		let mut done = true;
		for r in self.matcher.matches(&self.text, self.at..self.end) {
			self.at = r.end.max(r.start + 1);
			batch.push(r.start);
			self.found += 1;
			if self.found >= limits::FIND_CAP {
				out.push((batch, true));
				return true;
			}
			if batch.len() == 1_000 {
				if budget.over() {
					done = false;
					break;
				}
				out.push((std::mem::take(&mut batch), false));
			}
		}
		out.push((batch, false));
		done
	}
}

/// The find bar (see the module docs).
pub struct FindBar {
	/// The bar.
	root:      NodeId,
	/// The query field.
	query:     NodeId,
	/// The count label.
	count:     NodeId,
	/// Toggles: case, word, regex, within.
	toggles:   [NodeId; 4],
	/// The replace field.
	replace:   NodeId,
	/// Open.
	open:      bool,
	/// Mode.
	mode:      Mode,
	/// The replace row is shown.
	replacing: bool,
	/// Options.
	pub opts:  Options,
	/// The selection "in selection" searches.
	within:    Option<Range<usize>>,
	/// The matcher of the current query.
	matcher:   Option<Matcher>,
	/// The results.
	pub hits:  Hits,
	/// The count running.
	counting:  Option<Handle<(Vec<usize>, bool)>>,
	/// The marks fade out until this time (ms; 0: not fading).
	fade:      f64,
	/// The count label shown.
	shown:     String,
	/// The text changed since the count started.
	stale:     bool,
	/// The host marks matches without the bar ([`CodeView::mark_matches`]).
	marking:   bool,
}

impl FindBar {
	/// Mounts a (closed) bar for `target` of block `id` into `parent`.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, target: Target) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-find" role="search" aria-label="Find"
				on:pointerdown={|_app: &mut A, ev| ev.stop()}
				on:keydown={move |app: &mut A, ev| bar_key(app, id, target, ev)}>
				<div class="ed-find-row">
					<input ref=query class="ed-find-q" placeholder="Find" aria-label="Find" spellcheck="false"
						autocomplete="off"
						on:input={move |app: &mut A, _| changed(app, id, target)}
						on:keydown={move |app: &mut A, ev| field_key(app, id, target, ev, false)}/>
					<span ref=count class="ed-find-count" aria-live="polite"/>
					<button ref=case class="ed-tg" aria-pressed="false" title="Match case"
						on:click={move |app: &mut A, _| toggle(app, id, target, 0)}>"Aa"</button>
					<button ref=word class="ed-tg word" aria-pressed="false" title="Whole word"
						on:click={move |app: &mut A, _| toggle(app, id, target, 1)}>"ab"</button>
					<button ref=regex class="ed-tg" aria-pressed="false" title="Regular expression"
						on:click={move |app: &mut A, _| toggle(app, id, target, 2)}>".*"</button>
					<button ref=within class="ed-tg" aria-pressed="false" title="In selection"
						on:click={move |app: &mut A, _| toggle(app, id, target, 3)}>"⌶"</button>
					<button class="ed-fb" title="Previous match  ⇧⌘G" aria-label="Previous match"
						on:click={move |app: &mut A, _| step(app, id, target, true)}><i:chev-up/></button>
					<button class="ed-fb down" title="Next match  ⌘G" aria-label="Next match"
						on:click={move |app: &mut A, _| step(app, id, target, false)}><i:chev-up/></button>
					<button class="ed-fb" title="Close  Esc" aria-label="Close"
						on:click={move |app: &mut A, _| close(app, id, target)}><i:x/></button>
				</div>
				<div class="ed-find-row ed-rep">
					<input ref=replace class="ed-find-q" placeholder="Replace" aria-label="Replace" spellcheck="false"
						autocomplete="off"
						on:keydown={move |app: &mut A, ev| field_key(app, id, target, ev, true)}/>
					<button class="ed-rb" title="Replace  ⏎"
						on:click={move |app: &mut A, _| replace(app, id, target, false)}>"Replace"</button>
					<button class="ed-rb" title="Replace all  ⌥⌘⏎"
						on:click={move |app: &mut A, _| replace(app, id, target, true)}>"All"</button>
				</div>
			</div>
		);
		Self {
			root:      r.root,
			query:     r.query,
			count:     r.count,
			toggles:   [r.case, r.word, r.regex, r.within],
			replace:   r.replace,
			open:      false,
			mode:      Mode::Find,
			replacing: false,
			opts:      Options::default(),
			within:    None,
			matcher:   None,
			hits:      Hits::default(),
			counting:  None,
			fade:      0.0,
			shown:     String::new(),
			stale:     false,
			marking:   false,
		}
	}

	/// Whether the bar is open.
	pub const fn is_open(&self) -> bool {
		self.open
	}

	/// The bar's mode.
	pub const fn mode(&self) -> Mode {
		self.mode
	}

	/// Matches in the viewport (while open or fading).
	pub fn visible(&self) -> &[Range<usize>] {
		if self.open || self.fade > 0.0 || self.marking {
			&self.hits.visible
		} else {
			&[]
		}
	}

	/// Whether a query's matches are marked (the bar open with one, fading,
	/// or the host marking): the selection's occurrences step aside.
	pub const fn marks_shown(&self) -> bool {
		(self.open || self.fade > 0.0 || self.marking) && self.matcher.is_some()
	}

	/// The current match.
	pub fn current(&self) -> Option<Range<usize>> {
		self.hits.current.clone()
	}

	/// When the fading marks disappear (ms; 0: not fading).
	pub const fn fade(&self) -> f64 {
		self.fade
	}

	/// The query text.
	pub fn query<'a, A: 'static>(&self, ui: &'a Ui<A>) -> &'a str {
		ui.input_value(self.query)
	}

	/// The replacement text.
	pub fn replacement<'a, A: 'static>(&self, ui: &'a Ui<A>) -> &'a str {
		ui.input_value(self.replace)
	}

	/// Opens in `mode` (with the replace row), focusing the query with its
	/// text selected; `seed`: text to search for (the selection).
	pub fn show<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		mode: Mode,
		replacing: bool,
		seed: Option<&str>,
	) {
		let was = self.mode;
		self.open = true;
		self.marking = false;
		self.mode = mode;
		self.replacing = replacing || (self.replacing && mode == Mode::Find && was == Mode::Find);
		self.fade = 0.0;
		ui.add_class(self.root, "on");
		ui.toggle_class(self.root, "goto", mode == Mode::Goto);
		ui.toggle_class(self.root, "rep", self.replacing && mode == Mode::Find);
		let placeholder = match mode {
			Mode::Find => "Find",
			Mode::Goto => "Go to line",
		};
		ui.set_attr(self.query, "placeholder", placeholder);
		ui.set_attr(self.query, "aria-label", placeholder);
		if mode == Mode::Goto && was != Mode::Goto {
			ui.set_input_value(self.query, "");
		}
		if let Some(seed) = seed.filter(|s| !s.is_empty() && !s.contains('\n')) {
			ui.set_input_value(self.query, seed);
		}
		ui.focus(self.query);
		ui.select_input(self.query);
	}

	/// Sets the go-to placeholder (the hex view asks for an offset).
	pub fn set_goto_hint<A: 'static>(&self, ui: &mut Ui<A>, hint: &'static str) {
		if self.mode == Mode::Goto {
			ui.set_attr(self.query, "placeholder", hint);
			ui.set_attr(self.query, "aria-label", hint);
		}
	}

	/// Closes; the marks fade for [`FADE_MS`].
	pub fn hide<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if !self.open {
			return;
		}
		self.open = false;
		self.counting = None;
		ui.remove_class(self.root, "on");
		ui.remove_class(self.root, "low");
		if self.mode == Mode::Find && !self.hits.visible.is_empty() {
			self.fade = ui.now + FADE_MS;
			ui.wake_at(self.fade);
		} else {
			self.hits.clear();
		}
	}

	/// Flips toggle `i` (case, word, regex, within).
	pub(crate) fn flip<A: 'static>(&mut self, ui: &mut Ui<A>, i: usize) {
		let o = &mut self.opts;
		let on = match i {
			0 => {
				o.case = !o.case;
				o.case
			},
			1 => {
				o.word = !o.word;
				o.word
			},
			2 => {
				o.regex = !o.regex;
				o.regex
			},
			_ => {
				o.within = !o.within;
				o.within
			},
		};
		ui.set_attr(self.toggles[i], "aria-pressed", if on { "true" } else { "false" });
		ui.toggle_class(self.toggles[i], "on", on);
	}

	/// Ends the fade when due, updates the count label.
	pub fn tick<A: 'static>(&mut self, ui: &mut Ui<A>, now: f64) -> bool {
		let faded = self.fade > 0.0 && now >= self.fade;
		if faded {
			self.fade = 0.0;
			self.hits.clear();
		}
		if self.open && self.mode == Mode::Find {
			let label = self.hits.label();
			if label != self.shown {
				ui.set_text(self.count, &label);
				ui.toggle_class(self.count, "none", self.hits.done && self.hits.starts.is_empty());
				self.shown = label;
			}
		}
		faded
	}

	/// The document changed: the count restarts on the next search.
	pub const fn edited(&mut self) {
		if self.open {
			self.stale = true;
		}
	}

	/// Pulls counted matches; true when any landed.
	pub fn pull(&mut self) -> bool {
		let Some(handle) = &self.counting else {
			return false;
		};
		let mut any = false;
		let hits = &mut self.hits;
		let done = handle.drain(|(batch, capped)| {
			any |= !batch.is_empty();
			hits.starts.extend_from_slice(&batch);
			hits.capped |= capped;
		});
		if done {
			self.hits.done = true;
			self.counting = None;
			any = true;
		}
		any
	}

	/// Match starts for scrollbar ticks, sampled evenly to at most `n`
	/// (none while closed).
	pub fn tick_starts(&self, n: usize) -> impl Iterator<Item = usize> + '_ {
		let starts: &[usize] = if self.open || self.fade > 0.0 {
			&self.hits.starts
		} else {
			&[]
		};
		let step = starts.len().div_ceil(n.max(1)).max(1);
		starts.iter().step_by(step).copied()
	}

	/// Drops to the bottom-right when the current match sits under the bar
	/// (`y`: the match row's top and bottom in viewport px).
	pub fn avoid<A: 'static>(&self, ui: &mut Ui<A>, y: Option<(f32, f32)>) {
		let bar = ui.rect(self.root);
		let covers = y.is_some_and(|(top, bottom)| top < bar.y + bar.h + 8.0 && bottom > bar.y - 8.0);
		if covers {
			ui.add_class(self.root, "low");
		} else if y.is_some() {
			ui.remove_class(self.root, "low");
		}
	}

	/// Sets the range "in selection" searches (offsets in the searched
	/// text).
	pub(crate) const fn set_within(&mut self, within: Option<Range<usize>>) {
		self.within = within;
	}

	/// The text changed since the last search: step searches again first.
	pub(crate) const fn is_stale(&self) -> bool {
		self.stale
	}

	/// Searches `text` (the view's searched text) for the query with the
	/// options: a new matcher and count (`wake`: the count's landings), and
	/// the first match at or after `from` becomes current (incremental
	/// search). `None`: no query, a bad one, or no match.
	pub(crate) fn search<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		text: &Rope,
		from: usize,
		wake: Waker,
	) -> Option<Range<usize>> {
		self.hits.clear();
		self.counting = None;
		self.stale = false;
		let pattern = self.query(ui).to_owned();
		let _span =
			tracing::trace_span!("find_changed", query_len = pattern.len(), regex = self.opts.regex)
				.entered();
		let o = self.opts;
		let within = if o.within { self.within.clone() } else { None };
		let query = Query { pattern, case: o.case, word: o.word, regex: o.regex, within };
		self.matcher = if query.pattern.is_empty() {
			None
		} else {
			Matcher::new(&query).ok()
		};
		ui.toggle_class(self.query, "bad", !query.pattern.is_empty() && self.matcher.is_none());
		let matcher = self.matcher.as_ref()?;
		let r = matcher.find_next(text, from.min(text.len()), false);
		if let Ok(count_matcher) = Matcher::new(&query) {
			let end = query.within.as_ref().map_or(text.len(), |r| r.end);
			let start = query.within.as_ref().map_or(0, |r| r.start);
			self.counting = Some(count(text, count_matcher, start..end, wake));
		}
		self.hits.current.clone_from(&r);
		r
	}

	/// The next match from `from` in `text` (`back`: the previous one before
	/// it), wrapping, becomes current.
	pub(crate) fn find_next(
		&mut self,
		text: &Rope,
		from: usize,
		back: bool,
	) -> Option<Range<usize>> {
		let r = self
			.matcher
			.as_ref()?
			.find_next(text, from.min(text.len()), back)?;
		self.hits.current = Some(r.clone());
		Some(r)
	}

	/// Scans `range` of `text` (what the viewport shows) for the marks
	/// while the bar is open or fading, or the host marks.
	pub(crate) fn scan(&mut self, text: &Rope, range: Range<usize>) {
		self.hits.visible.clear();
		if !(self.open || self.fade > 0.0 || self.marking) {
			return;
		}
		let Some(matcher) = &self.matcher else {
			return;
		};
		for r in matcher.matches(text, range) {
			if self.hits.visible.len() >= 4_096 {
				break;
			}
			self.hits.visible.push(r);
		}
	}
}

// ------------------------------------------------------------- handlers

/// The query or an option changed.
fn changed<A: EditorHost>(app: &mut A, id: u64, target: Target) {
	match target {
		Target::Code(slot) => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				view.find_changed(ui, &doc);
			}
		},
		Target::Hex => {
			if let Some(HexMut { ui, view, .. }) = app.hex(id) {
				view.find_changed(ui);
			}
		},
		Target::Markdown => markdown::changed(app, id),
	}
}

/// A toggle was clicked.
fn toggle<A: EditorHost>(app: &mut A, id: u64, target: Target, i: usize) {
	match target {
		Target::Code(slot) => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				view.find.flip(ui, i);
				if i == 3 {
					let p = view.selections().primary();
					view.find.within = (!p.is_empty()).then(|| p.range());
				}
				view.find_changed(ui, &doc);
			}
		},
		Target::Hex => {
			if let Some(HexMut { ui, view, .. }) = app.hex(id) {
				view.find_mut().flip(ui, i);
				view.find_changed(ui);
			}
		},
		Target::Markdown => markdown::toggle(app, id, i),
	}
}

/// Steps to the next (`back`: previous) match.
fn step<A: EditorHost>(app: &mut A, id: u64, target: Target, back: bool) {
	match target {
		Target::Code(slot) => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				view.find_step(ui, &doc, back);
			}
			app.selection_changed(id);
		},
		Target::Hex => {
			if let Some(HexMut { ui, view, .. }) = app.hex(id) {
				view.find_step(ui, back);
			}
		},
		Target::Markdown => markdown::step(app, id, back),
	}
}

/// Closes the bar, focus back to the text.
fn close<A: EditorHost>(app: &mut A, id: u64, target: Target) {
	match target {
		Target::Code(slot) => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				view.close_find(ui, &doc);
			}
		},
		Target::Hex => {
			if let Some(HexMut { ui, view, .. }) = app.hex(id) {
				view.close_find(ui);
			}
		},
		Target::Markdown => markdown::close(app, id),
	}
}

/// Replace the current match (`all`: every match, one undo step; code views
/// only).
fn replace<A: EditorHost>(app: &mut A, id: u64, target: Target, all: bool) {
	let Target::Code(slot) = target else {
		return;
	};
	let tx = {
		let Some(CodeMut { ui, view, mut doc }) = app.code(id, slot) else {
			return;
		};
		if doc.read_only() {
			None
		} else {
			view.find_replace(ui, &mut doc, all)
		}
	};
	match tx {
		Some(tx) => {
			app.edited(id, &tx);
			app.selection_changed(id);
		},
		None => {
			if app.code(id, slot).is_some_and(|c| c.doc.read_only()) {
				app.refused(id);
			}
		},
	}
}

/// Keys in the query and replace fields: ⏎/⇧⏎ step (in go-to: jump),
/// ⌥⌘⏎ replaces all, ⌘G/⇧⌘G step, Esc closes.
fn field_key<A: EditorHost>(
	app: &mut A,
	id: u64,
	target: Target,
	ev: &mut Event,
	in_replace: bool,
) {
	// ⌘G / ⌥⌘F on any layout: a non-Latin letter reads as its US key.
	let Some(key) = ev.key_press().map(|press| press.latin_key()) else {
		return;
	};
	let m = ev.mods;
	match key {
		Key::Enter if m.alt && m.meta => {
			ev.prevent();
			replace(app, id, target, true);
		},
		Key::Enter if in_replace => {
			ev.prevent();
			replace(app, id, target, false);
		},
		Key::Enter => {
			ev.prevent();
			let goto = match target {
				Target::Code(slot) => app
					.code(id, slot)
					.is_some_and(|c| c.view.find.mode() == Mode::Goto),
				Target::Hex => app
					.hex(id)
					.is_some_and(|h| h.view.find_mut().mode() == Mode::Goto),
				// Rendered Markdown has no go-to.
				Target::Markdown => false,
			};
			if goto {
				submit_goto(app, id, target);
			} else {
				step(app, id, target, m.shift);
			}
		},
		Key::Char('g') if m.meta => {
			ev.prevent();
			step(app, id, target, m.shift);
		},
		Key::Char('f') if m.meta && m.alt => {
			ev.prevent();
			if let Target::Code(slot) = target
				&& let Some(CodeMut { ui, view, doc }) = app.code(id, slot)
			{
				view.open_find(ui, &doc, Mode::Find, true);
			}
		},
		Key::Escape => {
			ev.prevent();
			ev.stop();
			close(app, id, target);
		},
		_ => {},
	}
}

/// Keys anywhere in the bar (the fields' own run first): Tab and ⇧Tab
/// cycle through its controls, never into the text under it; Esc on a
/// toggle or button closes, as in the fields.
fn bar_key<A: EditorHost>(app: &mut A, id: u64, target: Target, ev: &mut Event) {
	let Some(bar) = app.ui().closest(ev.target, ".ed-find") else {
		return;
	};
	if stencil_kit::focus::trap(app.ui(), bar, ev) {
		return;
	}
	if ev.key == Some(Key::Escape) {
		ev.prevent();
		ev.stop();
		close(app, id, target);
	}
}

/// ⏎ in go-to: jumps to the typed line (or offset) and closes.
fn submit_goto<A: EditorHost>(app: &mut A, id: u64, target: Target) {
	match target {
		Target::Code(slot) => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				let input = view.find.query(ui).to_owned();
				let (line, ..) = view.caret_point(&doc);
				if let Some((line, col)) = parse_goto(&input, line + 1) {
					view.close_find(ui, &doc);
					view.goto(ui, &doc, line, col);
				}
			}
			app.selection_changed(id);
		},
		Target::Hex => {
			if let Some(HexMut { ui, view, .. }) = app.hex(id) {
				let input = view.find_mut().query(ui).to_owned();
				if let Some(offset) = parse_offset(&input) {
					view.close_find(ui);
					view.goto(ui, offset);
				}
			}
		},
		Target::Markdown => {},
	}
}

/// A go-to line: `120`, `120:8`, `-10`/`+5` (relative to `current`,
/// 1-based) → (1-based line, 1-based column).
pub fn parse_goto(input: &str, current: usize) -> Option<(usize, Option<u32>)> {
	let input = input.trim().trim_start_matches(':');
	let (line, col) = match input.split_once(':') {
		Some((l, c)) => (l, Some(c.trim().parse::<u32>().ok()?)),
		None => (input, None),
	};
	let line = line.trim();
	let n = if let Some(rel) = line.strip_prefix('-') {
		current.saturating_sub(rel.parse::<usize>().ok()?).max(1)
	} else if let Some(rel) = line.strip_prefix('+') {
		current + rel.parse::<usize>().ok()?
	} else {
		line.parse::<usize>().ok()?
	};
	Some((n.max(1), col))
}

/// A go-to offset: `0x1f00`, `1f00h`, or decimal `4096`.
pub fn parse_offset(input: &str) -> Option<u64> {
	let s = input.trim().replace(['_', ' '], "");
	if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
		return u64::from_str_radix(hex, 16).ok();
	}
	if let Some(hex) = s.strip_suffix('h') {
		return u64::from_str_radix(hex, 16).ok();
	}
	s.parse().ok()
}

// ------------------------------------------------------------ code view

impl CodeView {
	/// Opens the find bar (⌘F, ⌥⌘F with replace) or go-to (⌃G).
	pub fn open_find<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		mode: Mode,
		replacing: bool,
	) {
		let p = self.selections().primary();
		let seed = (mode == Mode::Find && !p.is_empty() && p.range().len() < 256)
			.then(|| doc.text.text(p.range()).into_owned());
		self.find.within = (self.find.opts.within && !p.is_empty()).then(|| p.range());
		self.find.show(ui, mode, replacing, seed.as_deref());
		if mode == Mode::Find {
			self.find_changed(ui, doc);
		}
	}

	/// Opens the find bar searching for `query` with `case` and `regex`
	/// set (scripts; the user types into the bar instead).
	pub fn search<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		query: &str,
		case: bool,
		regex: bool,
	) {
		self.find.show(ui, Mode::Find, false, None);
		ui.set_input_value(self.find.query, query);
		for (i, want) in [(0, case), (2, regex)] {
			let on = if i == 0 {
				self.find.opts.case
			} else {
				self.find.opts.regex
			};
			if on != want {
				self.find.flip(ui, i);
			}
		}
		self.find_changed(ui, doc);
	}

	/// Marks `query`'s matches the way the bar does, with `current` as the
	/// current match, while the bar stays closed: a host searching across
	/// several views (a notebook's cells) runs one bar of its own and has
	/// each view paint its matches. `None` clears the marks.
	pub fn mark_matches<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		query: Option<&Query>,
		current: Option<Range<usize>>,
	) {
		if self.find.is_open() {
			return;
		}
		self.find.counting = None;
		self.find.fade = 0.0;
		self.find.hits.clear();
		self.find.matcher = query.and_then(|q| Matcher::new(q).ok());
		self.find.marking = self.find.matcher.is_some();
		self.find.hits.current = current.filter(|_| self.find.marking);
		self.layout(ui, doc);
	}

	/// Closes the find bar; focus returns to the text.
	pub fn close_find<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &crate::Document) {
		self.find.hide(ui);
		self.focus(ui);
		self.layout(ui, doc);
	}

	/// ⌘E: the selection (or the word at the caret) becomes the query.
	pub fn use_selection_for_find<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &crate::Document) {
		let sel = crate::code::select::word_of(&doc.text, self.selections().primary());
		if sel.is_empty() {
			return;
		}
		let text = doc.text.text(sel.range()).into_owned();
		self.find.show(ui, Mode::Find, false, Some(&text));
		self.focus(ui);
		self.find_changed(ui, doc);
	}

	/// The query or options changed: a new matcher, a new count, and the
	/// first match at or after the caret becomes current (incremental
	/// search).
	pub fn find_changed<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &crate::Document) {
		if self.find.mode() != Mode::Find {
			return;
		}
		let from = self.selections().primary().start();
		if let Some(r) = self.find.search(ui, &doc.text, from, waker(doc)) {
			self.set_selections(ui, doc, Selections::single(Selection::new(r.start, r.end)));
			self.avoid_bar(ui, doc);
		} else {
			self.layout(ui, doc);
		}
	}

	/// ⌘G / ⇧⌘G: the next or previous match (wrapping) becomes current and
	/// selected.
	pub fn find_step<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &crate::Document, back: bool) {
		if self.find.stale {
			self.find_changed(ui, doc);
		}
		let p = self.selections().primary();
		let from = if back {
			p.start()
		} else {
			p.end().max(p.start() + usize::from(p.is_empty()))
		};
		if let Some(r) = self.find.find_next(&doc.text, from, back) {
			self.set_selections(ui, doc, Selections::single(Selection::new(r.start, r.end)));
			self.avoid_bar(ui, doc);
		}
	}

	/// Replaces the current match (then steps) or every match (one undo
	/// step); returns the transaction for the host.
	pub fn find_replace<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut crate::Document,
		all: bool,
	) -> Option<Transaction> {
		if self.find.stale {
			self.find_changed(ui, doc);
		}
		let template = self.find.replacement(ui).to_owned();
		let matcher = self.find.matcher.as_ref()?;
		let changes = if all {
			let cancel = std::sync::atomic::AtomicBool::new(false);
			matcher.replace_all(&doc.text, &template, &cancel)?
		} else {
			let current = self.find.hits.current.clone()?;
			let mut with = String::new();
			matcher.expand(&doc.text, current.clone(), &template, &mut with);
			stencil_textbuf::ChangeSet::replace(doc.text.len(), current, with)
		};
		let tx = {
			let quoted = |_: usize| false;
			let cx = self.ctx(doc, &quoted, ui.now);
			match edit::replace_all(&cx, changes) {
				edit::Outcome::Edit(tx) => tx,
				_ => return None,
			}
		};
		self.apply(ui, doc, &tx);
		self.find_changed(ui, doc);
		if !all {
			self.find_step(ui, doc, false);
		}
		Some(tx)
	}

	/// Moves the bar out of the way of the current match.
	fn avoid_bar<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &crate::Document) {
		let start = self.find.hits.current.as_ref().map(|c| c.start);
		let y = start.and_then(|at| self.row_viewport(ui, doc, at));
		self.find.avoid(ui, y);
	}
}

/// The document's waker.
fn waker(doc: &crate::Document) -> Waker {
	std::sync::Arc::clone(doc.waker())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn goto_accepts_absolute_relative_and_columns() {
		assert_eq!(parse_goto("120", 50), Some((120, None)));
		assert_eq!(parse_goto("120:8", 50), Some((120, Some(8))));
		assert_eq!(parse_goto(":7", 50), Some((7, None)));
		assert_eq!(parse_goto("-10", 50), Some((40, None)));
		assert_eq!(parse_goto("-99", 50), Some((1, None)));
		assert_eq!(parse_goto("+5", 50), Some((55, None)));
		assert_eq!(parse_goto("x", 50), None);
		assert_eq!(parse_offset("0x1f00"), Some(0x1f00));
		assert_eq!(parse_offset("1F00h"), Some(0x1f00));
		assert_eq!(parse_offset("4096"), Some(4096));
		assert_eq!(parse_offset("zz"), None);
	}

	#[test]
	fn count_labels() {
		let mut h = Hits { starts: (0..1_204).collect(), done: true, ..Hits::default() };
		assert_eq!(h.label(), "1,204");
		h.current = Some(2..3);
		assert_eq!(h.label(), "3 of 1,204");
		h.capped = true;
		assert_eq!(h.label(), "3 of 100,000+");
		let none = Hits { done: true, ..Hits::default() };
		assert_eq!(none.label(), "No results");
	}
}
