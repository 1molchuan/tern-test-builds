//! Event propagation: target → ancestors with the app borrowed mutably by
//! each handler, and the queue of events raised by default actions and
//! document-level calls (Focus, Blur, Input, Scroll).

use smallvec::SmallVec;

use super::{Event, EventKind, UiOf};
use crate::{Document, NodeId};

/// At most this many queued events are delivered per flush (handlers that
/// keep queueing events cannot loop forever).
const MAX_PENDING: usize = 256;

/// The element events about `node` target: text and generated pseudo-element
/// nodes map to their element.
pub(super) fn element_of(doc: &Document, mut node: NodeId) -> Option<NodeId> {
	loop {
		let n = doc.nodes.get(node)?;
		if !n.is_text() && n.pseudo.is_none() {
			return Some(node);
		}
		node = n.parent?;
	}
}

/// Whether events of `kind` bubble to ancestors.
pub(super) const fn bubbles(kind: EventKind) -> bool {
	!matches!(
		kind,
		EventKind::PointerEnter
			| EventKind::PointerLeave
			| EventKind::Focus
			| EventKind::Blur
			| EventKind::Scroll
	)
}

/// Runs the handlers of `event.kind` on the target, then (for bubbling kinds)
/// on each ancestor, until one stops propagation. All handlers of one node run
/// even when an earlier one stops (DOM `stopPropagation`). Nodes removed by an
/// earlier handler are skipped. Returns whether any handler ran.
pub fn dispatch<A: 'static>(app: &mut A, ui_of: UiOf<A>, event: &mut Event) -> bool {
	let _span = tracing::trace_span!("event_dispatch", kind = ?event.kind).entered();
	let path: SmallVec<[NodeId; 32]> = {
		let doc: &Document = ui_of(app);
		if !doc.contains(event.target) {
			tracing::debug!(id = ?event.target, kind = ?event.kind, "event target was removed");
			return false;
		}
		event.time = doc.input.time.unwrap_or(doc.now);
		if bubbles(event.kind) {
			doc.inclusive_ancestors(event.target).collect()
		} else {
			smallvec::smallvec![event.target]
		}
	};
	let mut ran = false;
	for node in path {
		let handlers = {
			let ui = ui_of(app);
			if !ui.contains(node) {
				continue;
			}
			ui.handlers(node, event.kind)
		};
		if handlers.is_empty() {
			continue;
		}
		ran = true;
		event.current = node;
		for handler in handlers {
			handler(app, event);
		}
		if event.is_stopped() {
			break;
		}
	}
	ran
}

/// Queues a detail-free event of `kind` at `target` for the next flush.
pub(super) fn queue(doc: &mut Document, kind: EventKind, target: NodeId) {
	doc.input.pending.push_back(Event::new(kind, target));
}

/// Delivers queued events in order (including ones their handlers queue).
/// Returns whether any handler ran.
pub(super) fn flush_pending<A: 'static>(app: &mut A, ui_of: UiOf<A>) -> bool {
	let mut ran = false;
	for _ in 0..MAX_PENDING {
		let Some(mut event) = ui_of(app).input.pending.pop_front() else {
			break;
		};
		ran |= dispatch(app, ui_of, &mut event);
	}
	ran
}
