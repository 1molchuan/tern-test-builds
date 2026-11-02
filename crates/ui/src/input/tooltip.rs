//! Tooltips: the hovered element's `title` (or an icon-only control's
//! `aria-label`) once the pointer rests on it, timed like AppKit's and
//! Chrome's.
//!
//! Only a real pointer move arms the rest timer, so content moving under a
//! still pointer shows nothing. Once one tooltip is visible the next element
//! shows its own at once ("warm"), and stays warm for
//! [`InputTuning::tooltip_warm_ms`](crate::InputTuning::tooltip_warm_ms) after
//! the pointer leaves tooltipped elements; the first waits
//! [`InputTuning::tooltip_delay_ms`](crate::InputTuning::tooltip_delay_ms). A
//! press, key, scroll, window
//! blur or drag hides it and silences that element until the pointer moves
//! onto another one; removing the element hides it.
//!
//! The document only decides *what* shows *when*
//! ([`super::InputState::tooltip`]); drivers draw it (`stencil-chrome`'s
//! `Chrome` with `stencil-kit`'s `TooltipLayer`) and wake for
//! [`super::InputState::tooltip_due`].

use std::borrow::Cow;

use crate::{Atom, AttrValue, Document, NodeId, Tag, gfx};

/// A tooltip the document wants shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Tooltip {
	/// Its text: the anchor's `title` or `aria-label`, verbatim (kit renders
	/// the house `"Label  ⌘B"` shortcut suffix as keycaps).
	pub text:    String,
	/// The element carrying the text.
	pub anchor:  NodeId,
	/// The anchor's border box in viewport CSS px when it showed.
	pub rect:    gfx::Rect,
	/// The pointer in viewport CSS px when it showed.
	pub pointer: [f32; 2],
}

/// Rest timer and warm/dismissed bookkeeping behind
/// [`super::InputState::tooltip`].
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TooltipTimer {
	/// The element the pointer rests on, waiting for `due`.
	pending:    Option<NodeId>,
	/// Document time `pending` shows at.
	due:        f64,
	/// Until this document time, a newly hovered element shows at once.
	warm_until: f64,
	/// The element whose tooltip was dismissed; silent until the pointer
	/// moves onto another one.
	dismissed:  Option<NodeId>,
}

impl TooltipTimer {
	/// Document time the pending tooltip shows at, while one is pending.
	pub(super) const fn due(&self) -> Option<f64> {
		match self.pending {
			Some(_) => Some(self.due),
			None => None,
		}
	}

	/// Until this document time, a newly hovered element shows at once.
	pub(super) const fn warm_until(&self) -> f64 {
		self.warm_until
	}
}

/// ARIA roles of controls whose `aria-label` doubles as their tooltip when
/// they show no text.
const CONTROL_ROLES: [&str; 11] = [
	"button",
	"link",
	"tab",
	"switch",
	"checkbox",
	"radio",
	"option",
	"menuitem",
	"menuitemcheckbox",
	"menuitemradio",
	"treeitem",
];

/// Whether `node` is a control: `button`, `a`, or a control ARIA role.
fn is_control(doc: &Document, node: NodeId) -> bool {
	matches!(doc.node(node).tag(), Some(Tag::Button | Tag::A))
		|| doc
			.attr(node, "role")
			.and_then(AttrValue::text)
			.is_some_and(|role| CONTROL_ROLES.contains(&role.trim()))
}

/// Whether any text node under `node` has non-whitespace text.
fn shows_text(doc: &Document, node: NodeId) -> bool {
	let mut stack = vec![node];
	while let Some(n) = stack.pop() {
		let n = doc.node(n);
		if let crate::NodeKind::Text(text) = &n.kind
			&& !text.trim().is_empty()
		{
			return true;
		}
		stack.extend_from_slice(&n.children);
	}
	false
}

/// The element whose tooltip `node` shows and its text: the nearest
/// non-empty `title` of `node` or an ancestor (an empty `title` silences
/// ancestors, like the DOM), else the `aria-label` of the nearest icon-only
/// control on the way.
pub(super) fn source(doc: &Document, node: NodeId) -> Option<(NodeId, Cow<'_, str>)> {
	let (title, label) = (Atom::new("title"), Atom::new("aria-label"));
	for n in doc.inclusive_ancestors(node) {
		let el = doc.node(n);
		if let Some(text) = el.attr(title).and_then(AttrValue::text) {
			return (!text.is_empty()).then_some((n, text));
		}
		if let Some(text) = el.attr(label).and_then(AttrValue::text)
			&& !text.trim().is_empty()
			&& is_control(doc, n)
			&& !shows_text(doc, n)
		{
			return Some((n, text));
		}
	}
	None
}

/// The element whose tooltip the hovered element shows.
fn hovered_source(doc: &Document) -> Option<NodeId> {
	doc.input
		.hovered
		.filter(|&n| doc.contains(n) && doc.is_attached(n))
		.and_then(|n| source(doc, n))
		.map(|(n, _)| n)
}

/// Hides the visible tooltip; the next one shows at once for
/// [`InputTuning::tooltip_warm_ms`](crate::InputTuning::tooltip_warm_ms).
fn hide_warm(doc: &mut Document) {
	if doc.input.tooltip.take().is_some() {
		doc.input.tip.warm_until = doc.now + doc.host.tuning.tooltip_warm_ms;
	}
}

/// The pointer moved (hover updated): (re)starts the rest timer for the
/// element under it, or switches at once while warm. Moves with a button
/// down arm nothing.
pub(super) fn moved(doc: &mut Document) {
	if doc.input.press.is_some() {
		return;
	}
	let owner = hovered_source(doc);
	let now = doc.now;
	let delay = doc.host.tuning.tooltip_delay_ms;
	let shown = doc.input.tooltip.as_ref().map(|tip| tip.anchor);
	let tip = &mut doc.input.tip;
	if tip.dismissed.is_some() && tip.dismissed != owner {
		tip.dismissed = None;
	}
	match owner {
		None => {
			tip.pending = None;
			hide_warm(doc);
		},
		Some(owner) if tip.dismissed == Some(owner) => {},
		Some(owner) if shown == Some(owner) => tip.pending = None,
		Some(owner) => {
			let warm = shown.is_some() || now < tip.warm_until;
			tip.pending = Some(owner);
			tip.due = if warm { now } else { now + delay };
		},
	}
}

/// A press, key, scroll, window blur or drag: hides the tooltip, cools the
/// warm state and silences the element under the pointer until the pointer
/// moves onto another one.
pub(super) fn dismiss(doc: &mut Document) {
	let owner = doc
		.input
		.tooltip
		.take()
		.map(|tip| tip.anchor)
		.or(doc.input.tip.pending)
		.or_else(|| hovered_source(doc));
	doc.input.tip = TooltipTimer { dismissed: owner, ..TooltipTimer::default() };
	doc.input.dismissals += 1;
}

/// The pointer left the window: nothing shows, nothing is warm.
pub(super) fn clear(doc: &mut Document) {
	doc.input.tooltip = None;
	doc.input.tip = TooltipTimer::default();
}

/// Per frame: shows the pending tooltip once due, follows the visible one's
/// text, and hides it when its element went away or is no longer under the
/// pointer.
pub(super) fn tick(doc: &mut Document) {
	if doc.input.tooltip.is_none() && doc.input.tip.pending.is_none() {
		return;
	}
	let owner = hovered_source(doc);
	if let Some(pending) = doc.input.tip.pending
		&& owner != Some(pending)
	{
		// Content moved under the still pointer: nothing new shows.
		doc.input.tip.pending = None;
	}
	if let Some(anchor) = doc.input.tooltip.as_ref().map(|tip| tip.anchor) {
		if owner == Some(anchor) {
			let changed = match (source(doc, anchor), &doc.input.tooltip) {
				(Some((_, text)), Some(tip)) if tip.text != text => Some(text.into_owned()),
				_ => None,
			};
			if let (Some(text), Some(tip)) = (changed, &mut doc.input.tooltip) {
				tip.text = text;
			}
		} else if doc.input.tip.pending.is_none() {
			hide_warm(doc);
		}
	}
	let Some(pending) = doc.input.tip.pending else {
		return;
	};
	if doc.now < doc.input.tip.due {
		return;
	}
	doc.input.tip.pending = None;
	let Some(text) = source(doc, pending).map(|(_, text)| text.into_owned()) else {
		return;
	};
	let rect = doc.rect(pending);
	let pointer = doc
		.input
		.pointer
		.unwrap_or([rect.x + rect.w / 2.0, rect.y + rect.h / 2.0]);
	doc.input.tooltip = Some(Tooltip { text, anchor: pending, rect, pointer });
}
