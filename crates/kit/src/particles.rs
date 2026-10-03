//! Optional trigger handles over the UI's shared particle backend.
//!
//! Plain documents author particles with `-stencil-particles` and animate
//! `-stencil-time`; no kit painter is required. These handles remain useful
//! for imperative bursts and interruptions, using the same retained math.

use std::{cell::RefCell, rc::Rc};

use stencil_ui::{
	Document, NodeId,
	particles::{ParticleConfig, ParticleSystem},
};

/// Cloneable trigger/cancel handle. Removing the node drops its frame requests
/// without a callback or timer needing cancellation.
#[derive(Clone)]
pub struct ParticleEmitter {
	node:  NodeId,
	state: Rc<RefCell<ParticleSystem>>,
}

impl ParticleEmitter {
	/// Installs an initially idle painter, replacing the node's previous
	/// painter.
	pub fn attach(doc: &mut Document, node: NodeId, config: ParticleConfig) -> Self {
		let state = Rc::new(RefCell::new(ParticleSystem::new(config)));
		let paint = state.clone();
		doc.set_painter(
			node,
			Some(Rc::new(move |cx| {
				if paint
					.borrow()
					.paint(cx.scene, cx.content, cx.now, cx.doc.reduced_motion)
				{
					cx.request_frame();
				}
			})),
		);
		let timeline = Rc::downgrade(&state);
		doc.set_painter_timeline(
			node,
			Some(Rc::new(move |now, elapsed| {
				if let Some(state) = timeline.upgrade() {
					state.borrow_mut().seek(now, elapsed);
				}
			})),
		);
		Self { node, state }
	}

	/// Replaces the current run with its seeded schedule at document time.
	pub fn trigger(&self, doc: &mut Document) {
		if !doc.contains(self.node) {
			return;
		}
		self.state.borrow_mut().trigger(doc.now);
		doc.mark_paint(self.node);
	}

	/// Adds a burst without restarting live particles, within retained capacity.
	pub fn burst(&self, doc: &mut Document, count: usize) {
		if !doc.contains(self.node) {
			return;
		}
		self
			.state
			.borrow_mut()
			.burst(doc.now, count, doc.reduced_motion);
		doc.mark_paint(self.node);
	}

	/// Stops future emission, letting already-born particles drain naturally.
	pub fn stop(&self, doc: &mut Document) {
		if !doc.contains(self.node) {
			return;
		}
		self.state.borrow_mut().stop(doc.now);
		doc.mark_paint(self.node);
	}

	/// Clears the run immediately; later triggers restart deterministically.
	pub fn cancel(&self, doc: &mut Document) {
		self.state.borrow_mut().cancel();
		if doc.contains(self.node) {
			doc.mark_paint(self.node);
		}
	}

	/// Seeks the run in milliseconds. Pair with a frozen clock for screenshots.
	pub fn seek(&self, doc: &mut Document, ms: f64) {
		if !doc.contains(self.node) || !ms.is_finite() {
			return;
		}
		self.state.borrow_mut().seek(doc.now, ms);
		doc.mark_paint(self.node);
	}

	/// Visible particles at document time (one acknowledgement in reduced
	/// motion).
	pub fn live_count(&self, doc: &Document) -> usize {
		if !doc.contains(self.node) {
			return 0;
		}
		self.state.borrow().live_count(doc.now, doc.reduced_motion)
	}

	/// Whether the run still requests document frames.
	pub fn is_active(&self, doc: &Document) -> bool {
		doc.contains(self.node) && self.state.borrow().active(doc.now, doc.reduced_motion)
	}
}
