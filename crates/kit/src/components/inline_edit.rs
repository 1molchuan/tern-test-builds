//! Single-line edit-in-place field with host-owned positioning and validation.

use std::rc::Rc;

use stencil_ui::{Component, Event, EventKind, Handle, HasUi, Key, NodeId, Tag, Ui};

type OnText<A> = Rc<dyn Fn(&mut A, &str)>;
type OnEvent<A> = Rc<dyn Fn(&mut A)>;
type Validate<A> = Rc<dyn Fn(&mut A, &str) -> bool>;
type OnMove<A> = Rc<dyn Fn(&mut A, &str, InlineEditDirection)>;

/// A key handler that reports whether it handled the event.
type OnKey<A> = Rc<dyn Fn(&mut A, &mut Event) -> bool>;

/// Initial selection in an inline editor.
#[derive(Clone, Copy, Default)]
pub enum InlineSelection {
	/// Select the entire value.
	#[default]
	All,
	/// Select the part before the first non-leading dot.
	Stem,
	/// Select a caller-provided character range.
	Range(usize, usize),
}

/// Direction of a Tab move between inline fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineEditDirection {
	/// Move to the next field.
	Next,
	/// Move to the previous field.
	Previous,
}

/// A mounted inline editor; callers may position or style its input.
#[derive(Clone, Copy)]
pub struct InlineEditHandle {
	/// The editable input node.
	pub input: NodeId,
}

impl Handle for InlineEditHandle {
	fn root(&self) -> NodeId {
		self.input
	}
}

/// Edit a row or span in place; the host controls positioning and lifetime.
pub struct InlineEdit<A: 'static> {
	value:          String,
	label:          String,
	class:          String,
	selection:      InlineSelection,
	focus_on_mount: bool,
	on_input:       Option<OnText<A>>,
	on_commit:      Option<OnText<A>>,
	on_cancel:      Option<OnEvent<A>>,
	on_move:        Option<OnMove<A>>,
	on_key:         Option<OnKey<A>>,
	validate:       Option<Validate<A>>,
}

impl<A: 'static> Default for InlineEdit<A> {
	fn default() -> Self {
		Self {
			value:          String::new(),
			label:          String::new(),
			class:          String::new(),
			selection:      InlineSelection::All,
			focus_on_mount: true,
			on_input:       None,
			on_commit:      None,
			on_cancel:      None,
			on_move:        None,
			on_key:         None,
			validate:       None,
		}
	}
}

impl<A: 'static> InlineEdit<A> {
	/// Sets the initial value.
	#[must_use]
	pub fn value(mut self, value: impl Into<String>) -> Self {
		self.value = value.into();
		self
	}

	/// Names the field for assistive technology.
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = label.into();
		self
	}

	/// Adds host-owned styling classes to the input.
	#[must_use]
	pub fn class(mut self, class: impl Into<String>) -> Self {
		self.class = class.into();
		self
	}

	/// Chooses the initial selection.
	#[must_use]
	pub const fn selection(mut self, selection: InlineSelection) -> Self {
		self.selection = selection;
		self
	}

	/// Controls whether mounting focuses the input and applies its initial
	/// selection.
	#[must_use]
	pub const fn focus_on_mount(mut self, focus: bool) -> Self {
		self.focus_on_mount = focus;
		self
	}

	/// Called after each edit.
	#[must_use]
	pub fn on_input(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_input = Some(Rc::new(f));
		self
	}

	/// Rejects a commit when the callback returns false.
	#[must_use]
	pub fn validate(mut self, f: impl Fn(&mut A, &str) -> bool + 'static) -> Self {
		self.validate = Some(Rc::new(f));
		self
	}

	/// Called on Enter or blur with the validated text.
	#[must_use]
	pub fn on_commit(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_commit = Some(Rc::new(f));
		self
	}

	/// Called on Escape.
	#[must_use]
	pub fn on_cancel(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_cancel = Some(Rc::new(f));
		self
	}

	/// Handles a key before the standard edit keys; return true when consumed.
	#[must_use]
	pub fn on_key(mut self, f: impl Fn(&mut A, &mut Event) -> bool + 'static) -> Self {
		self.on_key = Some(Rc::new(f));
		self
	}

	/// Called on Tab with the current value and field-walking direction.
	#[must_use]
	pub fn on_move(mut self, f: impl Fn(&mut A, &str, InlineEditDirection) + 'static) -> Self {
		self.on_move = Some(Rc::new(f));
		self
	}
}

/// Character offset ending the filename stem.
fn stem_end(value: &str) -> usize {
	let len = value.chars().count();
	if value.starts_with('.') {
		len
	} else {
		value.chars().position(|c| c == '.').unwrap_or(len)
	}
}

impl<A: HasUi> Component<A> for InlineEdit<A> {
	type Handle = InlineEditHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> InlineEditHandle {
		let input = ui.create(Tag::Input);
		for class in self.class.split_whitespace() {
			ui.add_class(input, class);
		}
		ui.set_attr(input, "type", "text");
		ui.set_attr(input, "spellcheck", "false");
		ui.set_attr(input, "aria-label", self.label);
		ui.append(parent, input);
		ui.set_input_value(input, &self.value);
		if let Some(on_input) = self.on_input {
			ui.on(input, EventKind::Input, move |app: &mut A, _| {
				let value = app.ui().input_value(input).to_owned();
				on_input(app, &value);
			});
		}
		let commit = self.on_commit;
		let validate = self.validate;
		let on_blur = commit.clone();
		let validate_blur = validate.clone();
		ui.on(input, EventKind::Blur, move |app: &mut A, _| {
			let value = app.ui().input_value(input).to_owned();
			if validate_blur.as_ref().is_none_or(|f| f(app, &value))
				&& let Some(f) = &on_blur
			{
				f(app, &value);
			}
		});
		ui.on(input, EventKind::KeyDown, move |app: &mut A, ev| {
			if self.on_key.as_ref().is_some_and(|f| f(app, ev)) {
				return;
			}
			match ev.key {
				Some(Key::Enter) => {
					ev.prevent();
					ev.stop();
					let value = app.ui().input_value(input).to_owned();
					if validate.as_ref().is_none_or(|f| f(app, &value))
						&& let Some(f) = &commit
					{
						f(app, &value);
					}
				},
				Some(Key::Escape) => {
					ev.prevent();
					ev.stop();
					if let Some(f) = &self.on_cancel {
						f(app);
					}
				},
				Some(Key::Tab) if self.on_move.is_some() => {
					ev.prevent();
					ev.stop();
					let value = app.ui().input_value(input).to_owned();
					if validate.as_ref().is_none_or(|f| f(app, &value))
						&& let Some(f) = &self.on_move
					{
						let direction = if ev.mods.shift {
							InlineEditDirection::Previous
						} else {
							InlineEditDirection::Next
						};
						f(app, &value, direction);
					}
				},
				_ => ev.stop(),
			}
		});
		if self.focus_on_mount {
			let len = self.value.chars().count();
			let selection = match self.selection {
				InlineSelection::All => (0, len),
				InlineSelection::Stem => (0, stem_end(&self.value)),
				InlineSelection::Range(a, b) => (a.min(len), b.min(len)),
			};
			ui.focus(input);
			ui.select_input_range(input, selection.0, selection.1);
		}
		InlineEditHandle { input }
	}
}

#[cfg(test)]
mod tests {
	use super::stem_end;

	#[test]
	fn stem_selection_stops_at_the_first_dot_except_for_dotfiles() {
		assert_eq!(stem_end("files.rs"), 5);
		assert_eq!(stem_end("a.tar.gz"), 1);
		assert_eq!(stem_end(".env"), 4);
		assert_eq!(stem_end("Makefile"), 8);
		assert_eq!(stem_end("é.txt"), 1);
	}
}
