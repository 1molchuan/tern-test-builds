//! Light dismiss ([`Ui::light_dismiss`]): popups that close when the user
//! interacts anywhere else, as HTML `popover="auto"` ones do. The registered
//! popups form a stack; [`outside`] runs the pass that input starting at a
//! point makes over it, before the input reaches any handler.

use std::rc::Rc;

use crate::{Document, HasUi, NodeId, Ui};

/// What a popup's owner runs when the popup is dismissed.
type OnDismiss<A> = Rc<dyn Fn(&mut A)>;

/// One registered popup.
struct Popup<A: 'static> {
	/// The popup's root element.
	root:       NodeId,
	/// The control that toggles it, which presses do not dismiss it from.
	invoker:    Option<NodeId>,
	/// Closes it.
	on_dismiss: OnDismiss<A>,
}

/// The open light-dismiss popups of a [`Ui`], oldest first.
pub struct Popups<A: 'static>(Vec<Popup<A>>);

impl<A: 'static> Default for Popups<A> {
	fn default() -> Self {
		Self(Vec::new())
	}
}

impl<A: 'static> Ui<A> {
	/// Light-dismisses `popup` (HTML `popover="auto"`): input starting
	/// outside it and its `invoker` — a press of any button, finger or pen,
	/// a mouse wheel tick, the start of a trackpad scroll, pinch or rotation
	/// — runs `on_dismiss`, which closes it.
	///
	/// This happens before the input reaches any handler, so no
	/// [`Event::stop`], [`Event::prevent`] or [`Event::keep_focus`] on the
	/// way (a canvas starting a drag, a terminal keeping its focus) keeps the
	/// popup open; the input then goes on to its target as usual (a press on
	/// the canvas both closes the menu and starts drawing).
	///
	/// Open popups form a stack, newest on top: input dismisses every popup
	/// above the topmost one holding it (in its subtree or invoker), topmost
	/// first, and all of them when none does. A popup opened from inside
	/// another (a select's menu in a panel) closes on a press in that one,
	/// which stays open. `invoker` is the control that toggles the popup:
	/// input on it is no input outside, so its own toggle can close the
	/// popup instead of reopening it.
	///
	/// The registration lasts until `on_dismiss` runs or `popup` leaves the
	/// document, so register on every open; registering a popup again
	/// replaces its registration. A popup that hides rather than leaving the
	/// document stays registered until the next input outside it:
	/// `on_dismiss` must leave a closed popup alone.
	///
	/// [`Event::stop`]: super::Event::stop
	/// [`Event::prevent`]: super::Event::prevent
	/// [`Event::keep_focus`]: super::Event::keep_focus
	pub fn light_dismiss(
		&mut self,
		popup: NodeId,
		invoker: Option<NodeId>,
		on_dismiss: impl Fn(&mut A) + 'static,
	) {
		if !self.doc.contains(popup) {
			return;
		}
		let popups = &mut self.popups.0;
		popups.retain(|p| p.root != popup);
		popups.push(Popup { root: popup, invoker, on_dismiss: Rc::new(on_dismiss) });
	}

	/// Ends `popup`'s light dismiss without running its `on_dismiss`: it
	/// stays where it is, no longer closing on input outside it (a popup
	/// that became a lasting part of the page). Nothing when it has none.
	pub fn end_light_dismiss(&mut self, popup: NodeId) {
		self.popups.0.retain(|p| p.root != popup);
	}
}

/// Whether `target` lies in `popup` or its invoker.
fn holds<A: 'static>(doc: &Document, popup: &Popup<A>, target: NodeId) -> bool {
	doc.inclusive_ancestors(target)
		.any(|n| n == popup.root || Some(n) == popup.invoker)
}

/// Dismisses the popups that input at `target` (`None`: outside the
/// document) falls outside of; `target` is only asked for while a popup is
/// open. Returns whether a popup's `on_dismiss` ran, which may have changed
/// the DOM.
pub(super) fn outside<A: HasUi>(
	app: &mut A,
	target: impl FnOnce(&mut A) -> Option<NodeId>,
) -> bool {
	let ui = app.ui();
	let doc = &ui.doc;
	ui.popups.0.retain(|p| doc.contains(p.root));
	if ui.popups.0.is_empty() {
		return false;
	}
	let target = target(app);
	let ui = app.ui();
	let doc = &ui.doc;
	let keep = target
		.and_then(|t| ui.popups.0.iter().rposition(|p| holds(doc, p, t)))
		.map_or_default(|i| i + 1);
	let doomed = ui.popups.0.split_off(keep);
	let mut ran = false;
	for popup in doomed.into_iter().rev() {
		// A handler above may have taken this one down with its own.
		if app.ui().contains(popup.root) {
			(popup.on_dismiss)(app);
			ran = true;
		}
	}
	ran
}
