//! A multiline composer with trigger and decoration hooks.
//!
//! Mount a `Composer`, put model and send controls in its `area.bottom` slot,
//! and mount `Completion` at `handle.caret_rect(ui)` when `on_trigger` fires.
//! On acceptance, call `handle.accept(ui, &trigger, replacement)`; the host
//! owns the completion rows and popup lifetime.
//!
//! ```ignore
//! let composer = Composer::<App>::default()
//!     .placeholder("Message omp…")
//!     .trigger("/", TriggerPosition::LineStart)
//!     .trigger("@", TriggerPosition::WordStart)
//!     .on_trigger(|app, trigger| app.show_completion(trigger))
//!     .on_key(|app, event| app.route_completion_key(event))
//!     .on_submit(|app, text| app.send(text))
//!     .mount(ui, dock);
//! model_selector.mount(ui, composer.area.bottom);
//! send_button.mount(ui, composer.area.bottom);
//! // Completion::mount(ui, "mentions", "Mentions", &rows,
//! //     composer.caret_rect(ui).unwrap(), on_accept, on_select);
//! ```

use std::{ops::Range, rc::Rc};

use stencil_textbuf::trigger::{self, Start};
use stencil_ui::{
	Component, Event, EventKind, FieldHighlight, Handle, HasUi, Key, NodeId, Ui, css::HighlightName,
	gfx::Rect,
};

use super::textarea::{HistoryDirection, KeyHandled, SubmitPolicy, TextArea, TextAreaHandle};

/// Where a trigger is allowed to start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerPosition {
	/// At the beginning of a logical line.
	LineStart,
	/// At the beginning of a whitespace-delimited word.
	WordStart,
}

/// A trigger and the byte range to replace when a completion is accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
	/// Trigger text.
	pub text:  String,
	/// Trigger and typed query, in bytes.
	pub range: Range<usize>,
	/// Text after the trigger up to the caret.
	pub query: String,
}

type TriggerCallback<A> = Rc<dyn Fn(&mut A, &Trigger)>;
type EndCallback<A> = Rc<dyn Fn(&mut A)>;
/// Callback that can consume a key before the composer edits or submits.
type KeyCallback<A> = Rc<dyn Fn(&mut A, &Event) -> KeyHandled>;

#[derive(Default)]
struct TriggerState {
	active:    Option<Trigger>,
	dismissed: bool,
}

/// A native multiline composer with host-owned completion and toolbar slots.
pub struct Composer<A: 'static> {
	area:           TextArea<A>,
	triggers:       Vec<(String, TriggerPosition)>,
	on_trigger:     Option<TriggerCallback<A>>,
	on_trigger_end: Option<EndCallback<A>>,
	on_key:         Option<KeyCallback<A>>,
}
impl<A: 'static> Default for Composer<A> {
	fn default() -> Self {
		Self {
			area:           TextArea::default(),
			triggers:       Vec::new(),
			on_trigger:     None,
			on_trigger_end: None,
			on_key:         None,
		}
	}
}
impl<A: 'static> Composer<A> {
	/// Sets the initial draft.
	#[must_use]
	pub fn value(mut self, value: impl Into<String>) -> Self {
		self.area = self.area.value(value);
		self
	}

	/// Sets the placeholder.
	#[must_use]
	pub fn placeholder(mut self, value: impl Into<String>) -> Self {
		self.area = self.area.placeholder(value);
		self
	}

	/// Names the native textarea.
	#[must_use]
	pub fn label(mut self, value: impl Into<String>) -> Self {
		self.area = self.area.label(value);
		self
	}

	/// Sets the minimum visible rows.
	#[must_use]
	pub fn min_rows(mut self, rows: usize) -> Self {
		self.area = self.area.min_rows(rows);
		self
	}

	/// Sets the maximum visible rows.
	#[must_use]
	pub fn max_rows(mut self, rows: usize) -> Self {
		self.area = self.area.max_rows(rows);
		self
	}

	/// Enables or disables spell checking.
	#[must_use]
	pub fn spellcheck(mut self, enabled: bool) -> Self {
		self.area = self.area.spellcheck(enabled);
		self
	}

	/// Selects the submit chord.
	#[must_use]
	pub fn submit_policy(mut self, policy: SubmitPolicy) -> Self {
		self.area = self.area.submit_policy(policy);
		self
	}

	/// Receives each edited draft.
	#[must_use]
	pub fn on_input(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.area = self.area.on_input(f);
		self
	}

	/// Receives the draft when submitted.
	#[must_use]
	pub fn on_submit(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.area = self.area.on_submit(f);
		self
	}

	/// Supplies conversation-scoped history at line boundaries.
	#[must_use]
	pub fn history(
		mut self,
		f: impl Fn(&mut A, HistoryDirection, &str) -> Option<String> + 'static,
	) -> Self {
		self.area = self.area.history(f);
		self
	}

	/// Adds a completion trigger at the specified boundary.
	#[must_use]
	pub fn trigger(mut self, text: impl Into<String>, position: TriggerPosition) -> Self {
		let text = text.into();
		if !text.is_empty() {
			self.triggers.push((text, position));
		}
		self
	}

	/// Lets a completion popup consume keys before submit and history.
	#[must_use]
	pub fn on_key(mut self, f: impl Fn(&mut A, &Event) -> KeyHandled + 'static) -> Self {
		self.on_key = Some(Rc::new(f));
		self
	}

	/// Receives the active trigger whenever the query changes.
	#[must_use]
	pub fn on_trigger(mut self, f: impl Fn(&mut A, &Trigger) + 'static) -> Self {
		self.on_trigger = Some(Rc::new(f));
		self
	}

	/// Called when the active trigger disappears.
	#[must_use]
	pub fn on_trigger_end(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_trigger_end = Some(Rc::new(f));
		self
	}

	/// Supplies highlight ranges for mentions and magic words.
	#[must_use]
	pub fn decorate(
		mut self,
		f: impl Fn(&str) -> Vec<(Range<usize>, HighlightName)> + 'static,
	) -> Self {
		self.area = self.area.highlight(move |text| {
			f(text)
				.into_iter()
				.map(|(range, highlight)| FieldHighlight { range, highlight })
				.collect()
		});
		self
	}
}

/// Mounted composer and its field slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComposerHandle {
	/// The underlying native field and slots.
	pub area: TextAreaHandle,
}
impl Handle for ComposerHandle {
	fn root(&self) -> NodeId {
		self.area.root
	}
}
impl ComposerHandle {
	/// Returns the current draft.
	pub fn value<A: 'static>(self, ui: &Ui<A>) -> String {
		self.area.value(ui)
	}

	/// Replaces the draft without running callbacks.
	pub fn set_value<A: 'static>(self, ui: &mut Ui<A>, value: &str) {
		self.area.set_value(ui, value);
	}

	/// Focuses the editor.
	pub fn focus<A: 'static>(self, ui: &mut Ui<A>) {
		self.area.focus(ui);
	}

	/// Returns the caret rectangle for a completion popup.
	pub fn caret_rect<A: 'static>(self, ui: &Ui<A>) -> Option<Rect> {
		self.area.caret_rect(ui)
	}

	/// Replaces a still-valid trigger range with an accepted completion.
	pub fn accept<A: 'static>(self, ui: &mut Ui<A>, trigger: &Trigger, replacement: &str) {
		let text = ui.input_value(self.area.input);
		if trigger.range.start > trigger.range.end
			|| trigger.range.end > text.len()
			|| !text.is_char_boundary(trigger.range.start)
			|| !text.is_char_boundary(trigger.range.end)
			|| text.get(trigger.range.clone())
				!= Some(format!("{}{}", trigger.text, trigger.query).as_str())
		{
			return;
		}
		let start = text[..trigger.range.start].chars().count();
		let end = text[..trigger.range.end].chars().count();
		ui.select_input_range(self.area.input, start, end);
		ui.insert_input_text(self.area.input, replacement);
	}
}

fn active(text: &str, caret: usize, rules: &[(String, TriggerPosition)]) -> Option<Trigger> {
	rules
		.iter()
		.filter_map(|(prefix, position)| {
			let start = match position {
				TriggerPosition::LineStart => Start::Line,
				TriggerPosition::WordStart => Start::Token,
			};
			trigger::find(text, caret, prefix, start, None).map(|found| (prefix, found))
		})
		.max_by_key(|(prefix, found)| (found.range.start, prefix.len()))
		.map(|(prefix, found)| Trigger {
			text:  prefix.clone(),
			range: found.range,
			query: found.query.to_owned(),
		})
}

impl<A: HasUi> Component<A> for Composer<A> {
	type Handle = ComposerHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> ComposerHandle {
		let on_end = self.on_trigger_end;
		let key_end = on_end.clone();
		let on_key = self.on_key;
		let area = self
			.area
			.on_key(move |app, ev| {
				let handled = on_key.as_ref().map_or(KeyHandled::Continue, |f| f(app, ev));
				if ev.key == Some(Key::Escape) {
					end_trigger(app, ev.target, key_end.as_ref());
				}
				handled
			})
			.mount(ui, parent);
		let input = area.input;
		ui.set_state(input, TriggerState::default());
		let rules = self.triggers;
		let on_trigger = self.on_trigger;
		let update_end = on_end.clone();
		let update = Rc::new(move |app: &mut A, kind: EventKind| {
			let ui = app.ui();
			let state = ui.node(input).input();
			let next = if state.caret() == state.anchor() {
				active(state.value(), state.caret(), &rules)
			} else {
				None
			};
			let Some(state) = ui.state_mut::<TriggerState>(input) else {
				return;
			};
			if kind == EventKind::Input {
				state.dismissed = false;
			}
			let next = if state.dismissed { None } else { next };
			let old = state.active.clone();
			if old == next {
				return;
			}
			state.active.clone_from(&next);
			if let Some(trigger) = next {
				if let Some(f) = &on_trigger {
					f(app, &trigger);
				}
			} else if old.is_some()
				&& let Some(f) = &update_end
			{
				f(app);
			}
		});
		for kind in [EventKind::Input, EventKind::KeyUp, EventKind::PointerUp] {
			let update = Rc::clone(&update);
			ui.on(input, kind, move |app: &mut A, _| update(app, kind));
		}
		ui.on(input, EventKind::Blur, move |app: &mut A, _| end_trigger(app, input, on_end.as_ref()));
		ComposerHandle { area }
	}
}

fn end_trigger<A: HasUi>(app: &mut A, input: NodeId, callback: Option<&EndCallback<A>>) {
	let Some(state) = app.ui().state_mut::<TriggerState>(input) else {
		return;
	};
	state.dismissed = true;
	let had_trigger = state.active.take().is_some();
	if had_trigger && let Some(callback) = callback {
		callback(app);
	}
}

#[cfg(test)]
mod tests {
	use super::{TriggerPosition, active};

	#[test]
	fn trigger_respects_line_and_unicode_word_boundaries() {
		let rules = [
			("/".into(), TriggerPosition::LineStart),
			("@".into(), TriggerPosition::WordStart),
			("[".into(), TriggerPosition::WordStart),
			("[[".into(), TriggerPosition::WordStart),
		];
		let text = "éclair @日本";
		let trigger = active(text, text.len(), &rules).unwrap();
		assert_eq!(&text[trigger.range], "@日本");
		assert_eq!(trigger.query, "日本");
		assert!(active("word /new", 9, &rules).is_none());
		assert!(active("word\n/new", 9, &rules).is_some());
		assert_eq!(active("[[abc", 5, &rules).unwrap().text, "[[");
	}
}
