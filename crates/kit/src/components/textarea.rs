//! Multiline native text fields with submit, history, decoration and slots.

use std::rc::Rc;

use stencil_ui::{
	Component, Event, EventKind, FieldHighlight, Handle, HasUi, Key, NodeId, Tag, Ui, gfx::Rect,
};

use super::field::Atoms;

/// Which Enter chord submits a multiline field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SubmitPolicy {
	/// Enter submits; Shift+Enter inserts a newline.
	#[default]
	Enter,
	/// Command or Control+Enter submits; Enter inserts a newline.
	PrimaryEnter,
	/// Enter always edits the text.
	Never,
}

/// Direction in which a history provider should recall a draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryDirection {
	/// Recall an older entry.
	Older,
	/// Recall a newer entry or the saved draft.
	Newer,
}

/// Whether a pre-key handler consumed an editor key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyHandled {
	/// Continue with submit, history and native editing.
	Continue,
	/// Stop the field from handling this key.
	Handled,
}

/// Callback invoked before the field handles a key.
type KeyCallback<A> = Rc<dyn Fn(&mut A, &Event) -> KeyHandled>;
type TextCallback<A> = Rc<dyn Fn(&mut A, &str)>;
type HistoryCallback<A> = Rc<dyn Fn(&mut A, HistoryDirection, &str) -> Option<String>>;
type HighlightCallback = Rc<dyn Fn(&str) -> Vec<FieldHighlight>>;

struct AreaState {
	highlight: Option<HighlightCallback>,
}

/// A multiline field with native editing and optional submit and history hooks.
pub struct TextArea<A: 'static> {
	value:       String,
	placeholder: String,
	label:       String,
	min_rows:    usize,
	max_rows:    usize,
	spellcheck:  bool,
	policy:      SubmitPolicy,
	on_input:    Option<TextCallback<A>>,
	on_submit:   Option<TextCallback<A>>,
	history:     Option<HistoryCallback<A>>,
	highlight:   Option<HighlightCallback>,
	on_key:      Option<KeyCallback<A>>,
}

impl<A: 'static> Default for TextArea<A> {
	fn default() -> Self {
		Self {
			value:       String::new(),
			placeholder: String::new(),
			label:       String::new(),
			min_rows:    1,
			max_rows:    8,
			spellcheck:  true,
			policy:      SubmitPolicy::Enter,
			on_input:    None,
			on_submit:   None,
			history:     None,
			highlight:   None,
			on_key:      None,
		}
	}
}

impl<A: 'static> TextArea<A> {
	/// Sets the initial text.
	#[must_use]
	pub fn value(mut self, value: impl Into<String>) -> Self {
		self.value = value.into();
		self
	}

	/// Sets the placeholder.
	#[must_use]
	pub fn placeholder(mut self, value: impl Into<String>) -> Self {
		self.placeholder = value.into();
		self
	}

	/// Names the text field for assistive technologies.
	#[must_use]
	pub fn label(mut self, value: impl Into<String>) -> Self {
		self.label = value.into();
		self
	}

	/// Sets the minimum number of visible rows.
	#[must_use]
	pub fn min_rows(mut self, rows: usize) -> Self {
		self.min_rows = rows.max(1);
		self
	}

	/// Fixes the field at `rows` visible rows (`--fld-rows`): it neither
	/// grows nor shrinks with its text, and scrolls past them.
	#[must_use]
	pub fn rows(mut self, rows: usize) -> Self {
		self.min_rows = rows.max(1);
		self.max_rows = self.min_rows;
		self
	}

	/// Sets the maximum number of visible rows before scrolling.
	#[must_use]
	pub fn max_rows(mut self, rows: usize) -> Self {
		self.max_rows = rows.max(1);
		self
	}

	/// Enables or disables spell checking.
	#[must_use]
	pub const fn spellcheck(mut self, enabled: bool) -> Self {
		self.spellcheck = enabled;
		self
	}

	/// Selects the Enter chord that submits.
	#[must_use]
	pub const fn submit_policy(mut self, policy: SubmitPolicy) -> Self {
		self.policy = policy;
		self
	}

	/// Receives the value after user edits and history recall.
	#[must_use]
	pub fn on_input(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_input = Some(Rc::new(f));
		self
	}

	/// Receives the current value when the submit chord is pressed.
	#[must_use]
	pub fn on_submit(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_submit = Some(Rc::new(f));
		self
	}

	/// Asks the host for an older or newer value at the corresponding line edge.
	#[must_use]
	pub fn history(
		mut self,
		f: impl Fn(&mut A, HistoryDirection, &str) -> Option<String> + 'static,
	) -> Self {
		self.history = Some(Rc::new(f));
		self
	}

	/// Runs before submit and history; return `Handled` to consume the key.
	#[must_use]
	pub fn on_key(mut self, f: impl Fn(&mut A, &Event) -> KeyHandled + 'static) -> Self {
		self.on_key = Some(Rc::new(f));
		self
	}

	/// Supplies named highlight ranges without making them atomic.
	#[must_use]
	pub fn highlight(mut self, f: impl Fn(&str) -> Vec<FieldHighlight> + 'static) -> Self {
		self.highlight = Some(Rc::new(f));
		self
	}
}

/// Mounted textarea and its in-frame adornment slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextAreaHandle {
	/// Field frame.
	pub root:    NodeId,
	/// Native textarea.
	pub input:   NodeId,
	/// Row above the editor, for attachment chips.
	pub leading: NodeId,
	/// Leading adornments beside the editor.
	pub prefix:  NodeId,
	/// Trailing adornments beside the editor.
	pub suffix:  NodeId,
	/// Bottom bar for controls.
	pub bottom:  NodeId,
}
impl Handle for TextAreaHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}
impl TextAreaHandle {
	/// Returns the current value.
	pub fn value<A: 'static>(self, ui: &Ui<A>) -> String {
		ui.input_value(self.input).to_owned()
	}

	/// Replaces the value without invoking callbacks.
	pub fn set_value<A: 'static>(self, ui: &mut Ui<A>, value: &str) {
		ui.set_input_value(self.input, value);
		let Some(state) = ui.state::<AreaState>(self.root) else {
			return;
		};
		if let Some(f) = state.highlight.clone() {
			Atoms::decorate(ui, self.input, f(value));
		}
	}

	/// Gives the field keyboard focus.
	pub fn focus<A: 'static>(self, ui: &mut Ui<A>) {
		ui.focus(self.input);
	}

	/// Returns the laid-out caret rectangle in viewport coordinates, if
	/// available.
	pub fn caret_rect<A: 'static>(self, ui: &Ui<A>) -> Option<Rect> {
		let caret = ui.node(self.input).input().caret();
		ui.field_lines(self.input).into_iter().find_map(|line| {
			line
				.stops
				.iter()
				.find(|(at, _)| *at == caret)
				.map(|(_, x)| Rect::new(*x, line.rect.y, 1.0, line.rect.h))
		})
	}
}

impl<A: HasUi> Component<A> for TextArea<A> {
	type Handle = TextAreaHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> TextAreaHandle {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "fld");
		ui.add_class(root, "fld-area");
		let leading = ui.create(Tag::Div);
		ui.add_class(leading, "fld-area-leading");
		ui.append(root, leading);
		let row = ui.create(Tag::Div);
		ui.add_class(row, "fld-area-row");
		ui.append(root, row);
		let prefix = ui.create(Tag::Div);
		ui.add_class(prefix, "fld-area-prefix");
		ui.append(row, prefix);
		let input = ui.create(Tag::Textarea);
		ui.add_class(input, "fld-in");
		ui.add_class(input, "fld-area-input");
		ui.set_attr(input, "placeholder", self.placeholder);
		if !self.label.is_empty() {
			ui.set_attr(input, "aria-label", self.label);
		}
		ui.set_attr(input, "spellcheck", if self.spellcheck { "true" } else { "false" });
		ui.set_attr(input, "autocomplete", "off");
		ui.append(row, input);
		let suffix = ui.create(Tag::Div);
		ui.add_class(suffix, "fld-area-suffix");
		ui.append(row, suffix);
		let bottom = ui.create(Tag::Div);
		ui.add_class(bottom, "fld-area-bottom");
		ui.append(root, bottom);
		ui.append(parent, root);
		ui.set_input_value(input, &self.value);
		let handle = TextAreaHandle { root, input, leading, prefix, suffix, bottom };
		let min = self.min_rows;
		let max = self.max_rows.max(min);
		ui.set_state(root, AreaState { highlight: self.highlight.clone() });
		// The field sizes to its text between the two (`field-sizing: content`,
		// controls.css); equal ones fix it (`--fld-rows`, a caller's CSS knob).
		if min == max {
			ui.style(input).var("--fld-rows", min);
		} else {
			ui.style(input).var("--fld-min-rows", min);
			ui.style(input).var("--fld-max-rows", max);
		}
		if let Some(f) = &self.highlight {
			Atoms::decorate(ui, input, f(&self.value));
		}
		let on_input = self.on_input.clone();
		let highlight = self.highlight.clone();
		ui.on(input, EventKind::Input, move |app: &mut A, _| {
			let ui = app.ui();
			let value = ui.input_value(input).to_owned();
			if let Some(f) = &highlight {
				Atoms::decorate(ui, input, f(&value));
			}
			if let Some(f) = &on_input {
				f(app, &value);
			}
		});
		let policy = self.policy;
		let on_input = self.on_input;
		let history = self.history;
		let submit = self.on_submit;
		let on_key = self.on_key;
		ui.on(input, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if on_key
				.as_ref()
				.is_some_and(|f| f(app, ev) == KeyHandled::Handled)
			{
				ev.prevent();
				ev.stop();
				return;
			}
			let submit_key = ev.key == Some(Key::Enter)
				&& !ev.mods.alt
				&& match policy {
					SubmitPolicy::Enter => !ev.mods.shift && !ev.mods.primary && !ev.mods.secondary,
					SubmitPolicy::PrimaryEnter => {
						(ev.mods.primary || ev.mods.secondary) && !ev.mods.shift
					},
					SubmitPolicy::Never => false,
				};
			if submit_key && let Some(f) = &submit {
				let value = app.ui().input_value(input).to_owned();
				ev.prevent();
				ev.stop();
				f(app, &value);
				return;
			}
			if ev.mods.primary || ev.mods.secondary || ev.mods.alt || ev.mods.shift {
				return;
			}
			let Some(history) = &history else {
				return;
			};
			let ui = app.ui();
			let state = ui.node(input).input();
			let caret = state.caret();
			if caret != state.anchor() {
				return;
			}
			let value = state.value().to_owned();
			let direction = match ev.key {
				Some(Key::Up) if !value[..caret].contains('\n') => HistoryDirection::Older,
				Some(Key::Down) if !value[caret..].contains('\n') => HistoryDirection::Newer,
				_ => return,
			};
			if let Some(value) = history(app, direction, &value) {
				let ui = app.ui();
				handle.set_value(ui, &value);
				let end = value.chars().count();
				ui.select_input_range(input, end, end);
				ev.prevent();
				ev.stop();
				if let Some(f) = &on_input {
					f(app, &value);
				}
			}
		});
		handle
	}
}
